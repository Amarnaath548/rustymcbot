use std::{collections::HashSet, time::Duration};

use azalea::{
    BlockPos, Client, Vec3,
    ecs::entity::Entity,
    entity::{Dead, EntityKindComponent, Position, metadata::ItemItem},
    pathfinder::{
        PathfinderClientExt, PathfinderOpts, astar::PathfinderTimeout, goals::RadiusGoal,
    },
    registry::builtin::{BlockKind, EntityKind},
};
use tracing::debug;

use crate::{
    config::{DEFAULT_PICKUP_RADIUS, PICKUP_RADIUS_MAX, PICKUP_RADIUS_MIN},
    equipment, movement,
    state::State,
};

const PER_DROP_PATH_TIMEOUT: Duration = Duration::from_secs(6);
const PICKUP_GOAL_RADIUS: f32 = 1.2;
/// Drops higher than this above the bot's feet (e.g. resting on leaves) can't be walked to.
const MAX_PICKUP_RISE: f64 = 2.5;

/// Pure check: is a drop at `drop_y` low enough to reach from `bot_y` without climbing?
pub fn is_reachable_height(bot_y: f64, drop_y: f64) -> bool {
    drop_y - bot_y <= MAX_PICKUP_RISE
}
const MAX_SAFE_DROP_DEPTH: usize = 4;
const AUTO_PICKUP_BREAK_BATCH: usize = 3;
const AUTO_PICKUP_INTERVAL_TICKS: u64 = 80;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropCandidate {
    pub entity: Entity,
    pub position: Vec3,
    pub distance: f64,
}

/// Clamps a drop-collection radius to the supported `1.0..=24.0` range.
pub fn clamp_pickup_radius(radius: f64) -> f64 {
    if radius.is_finite() {
        radius.clamp(PICKUP_RADIUS_MIN, PICKUP_RADIUS_MAX)
    } else {
        DEFAULT_PICKUP_RADIUS
    }
}

/// Returns `true` when automatic pickup should wait until `interval_ticks` have elapsed.
pub fn should_throttle_pickup(
    tick_counter: u64,
    last_pickup_tick: u64,
    interval_ticks: u64,
) -> bool {
    if interval_ticks == 0 {
        return false;
    }
    tick_counter.saturating_sub(last_pickup_tick) < interval_ticks
}

/// Sorts drop candidates in-place from nearest to farthest.
pub fn sort_drop_candidates(candidates: &mut [DropCandidate]) {
    candidates.sort_by(|a, b| a.distance.total_cmp(&b.distance));
}

pub fn is_drop_hazard_block(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Lava
            | BlockKind::Water
            | BlockKind::BubbleColumn
            | BlockKind::Fire
            | BlockKind::SoulFire
            | BlockKind::MagmaBlock
            | BlockKind::Cactus
            | BlockKind::SweetBerryBush
            | BlockKind::Campfire
            | BlockKind::SoulCampfire
            | BlockKind::PowderSnow
    )
}

fn is_non_supporting_block(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Air
            | BlockKind::CaveAir
            | BlockKind::VoidAir
            | BlockKind::ShortGrass
            | BlockKind::TallGrass
            | BlockKind::Fern
            | BlockKind::LargeFern
            | BlockKind::DeadBush
            | BlockKind::Snow
            | BlockKind::Vine
    )
}

/// Evaluates whether a drop's location is safe to walk onto using sampled block kinds.
///
/// `below_column` is ordered top-down starting at `drop_block.down(1)`.
pub fn is_drop_spot_safe_from_kinds(
    at_drop: Option<BlockKind>,
    below_column: &[Option<BlockKind>],
    adjacent: &[Option<BlockKind>],
) -> bool {
    let Some(at_kind) = at_drop else {
        return false;
    };
    if is_drop_hazard_block(at_kind) {
        return false;
    }

    for neighbor in adjacent.iter().flatten() {
        if matches!(
            neighbor,
            BlockKind::Lava | BlockKind::Fire | BlockKind::SoulFire | BlockKind::Cactus
        ) {
            return false;
        }
    }

    for maybe_kind in below_column.iter().take(MAX_SAFE_DROP_DEPTH) {
        let Some(kind) = *maybe_kind else {
            return false;
        };
        if is_drop_hazard_block(kind) {
            return false;
        }
        if !is_non_supporting_block(kind) {
            return true;
        }
    }

    false
}

pub fn is_drop_spot_safe(bot: &Client, drop_pos: Vec3) -> bool {
    let Ok(world) = bot.world() else {
        return false;
    };
    let w = world.read();
    let drop_block: BlockPos = drop_pos.into();
    let kind_at = |pos: BlockPos| w.get_block_state(pos).map(|s| s.to_trait().as_block_kind());

    let at_drop = kind_at(drop_block);
    let below_column = [
        kind_at(drop_block.down(1)),
        kind_at(drop_block.down(2)),
        kind_at(drop_block.down(3)),
        kind_at(drop_block.down(4)),
    ];
    let adjacent = [
        kind_at(drop_block.north(1)),
        kind_at(drop_block.south(1)),
        kind_at(drop_block.east(1)),
        kind_at(drop_block.west(1)),
        kind_at(drop_block.up(1)),
    ];

    is_drop_spot_safe_from_kinds(at_drop, &below_column, &adjacent)
}

/// Finds live `minecraft:item` entities within `radius` (clamped to `1.0..=24.0`) of `origin`,
/// sorted nearest first relative to the bot's current position (or `origin`).
pub fn find_nearby_drop_candidates(bot: &Client, origin: Vec3, radius: f64) -> Vec<DropCandidate> {
    let effective_radius = clamp_pickup_radius(radius);
    let sort_from = bot.position().unwrap_or(origin);

    let mut ecs = bot.ecs.write();
    let mut query = ecs.query::<(
        Entity,
        &EntityKindComponent,
        &Position,
        Option<&Dead>,
        Option<&ItemItem>,
    )>();

    let mut candidates = Vec::new();
    for (entity, kind, pos, dead, item_stack) in query.iter(&ecs) {
        if dead.is_some() || **kind != EntityKind::Item {
            continue;
        }
        if item_stack.is_some_and(|stack| stack.is_empty()) {
            continue;
        }
        let drop_pos = **pos;
        if origin.distance_to(drop_pos) <= effective_radius {
            candidates.push(DropCandidate {
                entity,
                position: drop_pos,
                distance: sort_from.distance_to(drop_pos),
            });
        }
    }

    sort_drop_candidates(&mut candidates);
    candidates
}

fn is_drop_entity_alive(bot: &Client, entity: Entity) -> bool {
    let ecs = bot.ecs.read();
    let Ok(entity_ref) = ecs.get_entity(entity) else {
        return false;
    };
    if entity_ref.get::<Dead>().is_some() {
        return false;
    }
    entity_ref
        .get::<EntityKindComponent>()
        .is_some_and(|k| **k == EntityKind::Item)
}

fn is_safe_pickup_target(bot: &Client, drop_pos: Vec3) -> bool {
    let reachable = bot
        .position()
        .map(|p| is_reachable_height(p.y, drop_pos.y))
        .unwrap_or(true);
    reachable
        && is_drop_spot_safe(bot, drop_pos)
        && movement::is_target_safe(bot, BlockPos::from(drop_pos))
}

/// Walks to nearby safe item drops within `radius` of `origin`, returning the number collected.
pub async fn collect_nearby_drops(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    origin: Vec3,
    radius: f64,
) -> usize {
    let effective_radius = clamp_pickup_radius(radius);
    let mut attempted: HashSet<Entity> = HashSet::new();
    let mut collected = 0usize;

    loop {
        if state.is_paused_or_cancelled(expected_gen)
            || equipment::empty_main_inventory_slots(bot) == 0
        {
            break;
        }

        let next_drop = find_nearby_drop_candidates(bot, origin, effective_radius)
            .into_iter()
            .find(|c| !attempted.contains(&c.entity) && is_safe_pickup_target(bot, c.position));

        let Some(candidate) = next_drop else {
            break;
        };
        attempted.insert(candidate.entity);

        let opts = PathfinderOpts::new()
            .allow_mining(false)
            .retry_on_no_path(false)
            .max_timeout(PathfinderTimeout::Time(Duration::from_secs(3)));

        let move_fut = movement::goto_goal_with_opts_cancellable(
            bot,
            state,
            expected_gen,
            RadiusGoal::new(candidate.position, PICKUP_GOAL_RADIUS),
            opts,
        );

        let reached = match tokio::time::timeout(PER_DROP_PATH_TIMEOUT, move_fut).await {
            Ok(ok) => ok,
            Err(_) => {
                debug!("Timed out pathing to drop at {:?}", candidate.position);
                bot.stop_pathfinding();
                false
            }
        };

        if state.is_paused_or_cancelled(expected_gen) {
            break;
        }

        if reached {
            // Allow a few ticks for server-side pickup delay/despawn to sync.
            for _ in 0..6 {
                if !is_drop_entity_alive(bot, candidate.entity)
                    || state.is_paused_or_cancelled(expected_gen)
                {
                    break;
                }
                bot.wait_ticks(1).await;
            }
            if !is_drop_entity_alive(bot, candidate.entity) {
                collected += 1;
            }
        }
    }

    collected
}

/// Throttled auto-pickup hook for mining and work loops after a block breaks.
pub async fn maybe_auto_pickup_after_break(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    origin: Vec3,
    force_final_sweep: bool,
) -> usize {
    if state.is_paused_or_cancelled(expected_gen) || equipment::empty_main_inventory_slots(bot) == 0
    {
        return 0;
    }

    let (auto_pickup, radius, tick_counter, should_wait) = {
        let mut rt = state.0.lock();
        if !rt.config.behavior.auto_pickup {
            return 0;
        }
        let tick = rt.tick_counter;
        let radius = rt.config.behavior.clamped_pickup_radius();
        if !force_final_sweep {
            let next_breaks = rt.breaks_since_pickup + 1;
            if next_breaks < AUTO_PICKUP_BREAK_BATCH
                && should_throttle_pickup(tick, rt.last_pickup_tick, AUTO_PICKUP_INTERVAL_TICKS)
            {
                rt.breaks_since_pickup = next_breaks;
                return 0;
            }
        }
        (true, radius, tick, force_final_sweep)
    };
    if !auto_pickup {
        return 0;
    }

    if should_wait {
        // Give the final broken block 2 ticks to spawn its item entity.
        for _ in 0..2 {
            if state.is_paused_or_cancelled(expected_gen) {
                return 0;
            }
            bot.wait_ticks(1).await;
        }
    }

    let has_safe_drops = find_nearby_drop_candidates(bot, origin, radius)
        .into_iter()
        .any(|c| is_safe_pickup_target(bot, c.position));
    if !has_safe_drops {
        return 0;
    }

    {
        let mut rt = state.0.lock();
        if rt.cancel_generation != expected_gen || rt.paused {
            return 0;
        }
        rt.breaks_since_pickup = 0;
        rt.last_pickup_tick = tick_counter;
    }

    collect_nearby_drops(bot, state, expected_gen, origin, radius).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamp_pickup_radius_bounds_and_non_finite() {
        assert_eq!(clamp_pickup_radius(-5.0), 1.0);
        assert_eq!(clamp_pickup_radius(0.5), 1.0);
        assert_eq!(clamp_pickup_radius(8.0), 8.0);
        assert_eq!(clamp_pickup_radius(24.0), 24.0);
        assert_eq!(clamp_pickup_radius(99.0), 24.0);
        assert_eq!(clamp_pickup_radius(f64::NAN), 8.0);
        assert_eq!(clamp_pickup_radius(f64::INFINITY), 8.0);
    }

    #[test]
    fn should_throttle_pickup_respects_interval() {
        assert!(!should_throttle_pickup(10, 10, 0));
        assert!(should_throttle_pickup(25, 20, 10));
        assert!(!should_throttle_pickup(30, 20, 10));
        assert!(!should_throttle_pickup(35, 20, 10));
        // Saturating subtraction handles tick counter < last_pickup_tick safely
        assert!(should_throttle_pickup(5, 20, 10));
    }

    #[test]
    fn sort_drop_candidates_orders_nearest_first() {
        let mut items = vec![
            DropCandidate {
                entity: Entity::from_raw_u32(3).unwrap(),
                position: Vec3::new(10.0, 64.0, 0.0),
                distance: 10.0,
            },
            DropCandidate {
                entity: Entity::from_raw_u32(1).unwrap(),
                position: Vec3::new(1.5, 64.0, 0.0),
                distance: 1.5,
            },
            DropCandidate {
                entity: Entity::from_raw_u32(2).unwrap(),
                position: Vec3::new(4.0, 64.0, 0.0),
                distance: 4.0,
            },
        ];
        sort_drop_candidates(&mut items);
        let distances: Vec<f64> = items.iter().map(|c| c.distance).collect();
        assert_eq!(distances, vec![1.5, 4.0, 10.0]);
    }

    #[test]
    fn drop_spot_safety_rejects_fluids_hazards_and_deep_drops() {
        let safe_adj = [Some(BlockKind::Air); 5];

        // Normal drop on stone
        assert!(is_drop_spot_safe_from_kinds(
            Some(BlockKind::Air),
            &[
                Some(BlockKind::Stone),
                Some(BlockKind::Stone),
                Some(BlockKind::Stone),
                Some(BlockKind::Stone),
            ],
            &safe_adj,
        ));

        // 3-block drop (3 air blocks, stone on 4th) is safe
        assert!(is_drop_spot_safe_from_kinds(
            Some(BlockKind::Air),
            &[
                Some(BlockKind::Air),
                Some(BlockKind::Air),
                Some(BlockKind::Air),
                Some(BlockKind::Stone),
            ],
            &safe_adj,
        ));

        // >3-block drop (4 air blocks below) is unsafe
        assert!(!is_drop_spot_safe_from_kinds(
            Some(BlockKind::Air),
            &[
                Some(BlockKind::Air),
                Some(BlockKind::Air),
                Some(BlockKind::Air),
                Some(BlockKind::Air),
            ],
            &safe_adj,
        ));

        // Drop in water or lava is unsafe
        assert!(!is_drop_spot_safe_from_kinds(
            Some(BlockKind::Water),
            &[Some(BlockKind::Stone)],
            &safe_adj,
        ));
        assert!(!is_drop_spot_safe_from_kinds(
            Some(BlockKind::Lava),
            &[Some(BlockKind::Stone)],
            &safe_adj,
        ));

        // Drop hovering above water or lava is unsafe
        assert!(!is_drop_spot_safe_from_kinds(
            Some(BlockKind::Air),
            &[Some(BlockKind::Water), Some(BlockKind::Stone)],
            &safe_adj,
        ));
        assert!(!is_drop_spot_safe_from_kinds(
            Some(BlockKind::Air),
            &[Some(BlockKind::Air), Some(BlockKind::Lava)],
            &safe_adj,
        ));

        // Adjacent lava is unsafe, adjacent water on dry ground is allowed
        assert!(!is_drop_spot_safe_from_kinds(
            Some(BlockKind::Air),
            &[Some(BlockKind::Stone)],
            &[Some(BlockKind::Lava), Some(BlockKind::Air)],
        ));
        assert!(is_drop_spot_safe_from_kinds(
            Some(BlockKind::Air),
            &[Some(BlockKind::Stone)],
            &[Some(BlockKind::Water), Some(BlockKind::Air)],
        ));

        // Unloaded chunk (None) is unsafe
        assert!(!is_drop_spot_safe_from_kinds(
            None,
            &[Some(BlockKind::Stone)],
            &safe_adj,
        ));
    }
}

#[cfg(test)]
mod height_tests {
    use super::*;

    #[test]
    fn drops_far_above_the_bot_are_skipped() {
        assert!(is_reachable_height(64.0, 64.1));
        assert!(is_reachable_height(64.0, 66.5));
        assert!(!is_reachable_height(64.0, 67.7));
        assert!(!is_reachable_height(64.0, 69.0));
        // Drops below are handled by the existing depth/hazard checks.
        assert!(is_reachable_height(64.0, 60.0));
    }
}
