use azalea::{
    BlockPos, Client, Vec3,
    pathfinder::{
        PathfinderClientExt, PathfinderOpts,
        goals::{Goal, RadiusGoal},
    },
    registry::builtin::BlockKind,
};
use tokio::sync::broadcast::error::RecvError;

use crate::{perception, state::State};

pub fn is_empty_for_fall(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Air
            | BlockKind::CaveAir
            | BlockKind::VoidAir
            | BlockKind::Lava
            | BlockKind::ShortGrass
            | BlockKind::TallGrass
            | BlockKind::Fern
            | BlockKind::LargeFern
            | BlockKind::DeadBush
            | BlockKind::Vine
            | BlockKind::Torch
            | BlockKind::WallTorch
            | BlockKind::SoulTorch
            | BlockKind::SoulWallTorch
            | BlockKind::Snow
            | BlockKind::Wheat
            | BlockKind::Carrots
            | BlockKind::Potatoes
            | BlockKind::Beetroots
    )
}

pub fn air_column_depth_below(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    pos: BlockPos,
    max_check: i32,
) -> i32 {
    let mut depth = 0;
    for dy in 1..=max_check {
        let Some(kind) = get_block(pos.down(dy)) else {
            break;
        };
        if is_empty_for_fall(kind) {
            depth += 1;
        } else {
            break;
        }
    }
    depth
}

pub fn is_adjacent_to_lava(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    pos: BlockPos,
) -> bool {
    [
        pos,
        pos.up(1),
        pos.down(1),
        pos.north(1),
        pos.south(1),
        pos.east(1),
        pos.west(1),
    ]
    .into_iter()
    .any(|p| get_block(p) == Some(BlockKind::Lava))
}

/// Pure hazard check for target blocks (`mine`, `build`, `quarry`, `woodcut`, `farm`):
/// rejects targets adjacent to lava or exposing/sitting over a fall drop > 3 blocks.
pub fn is_target_safe_at(get_block: impl Fn(BlockPos) -> Option<BlockKind>, pos: BlockPos) -> bool {
    if is_adjacent_to_lava(&get_block, pos) {
        return false;
    }
    if air_column_depth_below(&get_block, pos, 4) >= 4 {
        return false;
    }
    for adj in [pos.north(1), pos.south(1), pos.east(1), pos.west(1)] {
        if get_block(adj).is_some_and(is_empty_for_fall)
            && air_column_depth_below(&get_block, adj, 4) >= 4
        {
            return false;
        }
    }
    true
}

pub fn is_target_safe(bot: &Client, pos: BlockPos) -> bool {
    let Ok(world) = bot.world() else {
        return false;
    };
    let w = world.read();
    is_target_safe_at(
        |p| w.get_block_state(p).map(|s| s.to_trait().as_block_kind()),
        pos,
    )
}

/// Ticks without meaningful progress before a goto gives up (15 seconds).
const GOTO_STALL_TICKS: u32 = 300;
/// Minimum distance (blocks) the bot must move to count as progress.
const GOTO_PROGRESS_BLOCKS: f64 = 1.0;

/// Tracks progress toward a goal. Returns the updated stalled-tick count: it resets
/// (and the anchor moves) once the bot is `GOTO_PROGRESS_BLOCKS` away from the anchor.
fn next_stall_count(anchor: &mut Option<Vec3>, pos: Vec3, stalled: u32) -> u32 {
    match *anchor {
        Some(a) if a.distance_to(pos) < GOTO_PROGRESS_BLOCKS => stalled + 1,
        _ => {
            *anchor = Some(pos);
            0
        }
    }
}

pub async fn goto_goal_cancellable(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    goal: impl Goal + 'static,
) -> bool {
    goto_goal_with_opts_cancellable(bot, state, expected_gen, goal, PathfinderOpts::new()).await
}

pub async fn goto_goal_with_opts_cancellable(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    goal: impl Goal + 'static,
    opts: PathfinderOpts,
) -> bool {
    bot.start_goto_with_opts(goal, opts);
    // Let Azalea's Update system process GotoEvent and populate Pathfinder.goal
    // before checking is_goto_target_reached().
    bot.wait_updates(1).await;
    if state.is_paused_or_cancelled(expected_gen) {
        bot.stop_pathfinding();
        crate::mining::stop_mining(bot);
        return false;
    }
    let mut ticks = bot.get_tick_broadcaster();
    let mut anchor: Option<Vec3> = None;
    let mut stalled = 0u32;
    while !bot.is_goto_target_reached() {
        if state.is_paused_or_cancelled(expected_gen) {
            bot.stop_pathfinding();
            crate::mining::stop_mining(bot);
            return false;
        }
        // Give up if the bot makes no progress (unreachable target, stuck pathing)
        // so callers can report failure or move on instead of hanging forever.
        if let Ok(pos) = bot.position() {
            stalled = next_stall_count(&mut anchor, pos, stalled);
            if stalled >= GOTO_STALL_TICKS {
                tracing::debug!("Goto made no progress for {GOTO_STALL_TICKS} ticks; giving up.");
                bot.stop_pathfinding();
                return false;
            }
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return false,
        }
    }
    !state.is_paused_or_cancelled(expected_gen)
}

pub fn follow_step(
    bot: &Client,
    state: &State,
    owner_name: &str,
    last_goal_pos: &mut Option<Vec3>,
) {
    let (start_dist, stop_dist) = {
        let rt = state.0.lock();
        (
            rt.config.behavior.follow_start_distance,
            rt.config.behavior.follow_stop_distance,
        )
    };

    let Some((_, owner_pos)) = perception::find_player_by_name(bot, owner_name) else {
        return;
    };
    let Ok(bot_pos) = bot.position() else {
        return;
    };

    let dist = bot_pos.distance_to(owner_pos);
    if dist <= stop_dist {
        if bot.is_executing_path() || bot.is_calculating_path() {
            bot.stop_pathfinding();
        }
        *last_goal_pos = None;
        bot.look_at(owner_pos.up(1.62));
        return;
    }

    let owner_moved_enough = last_goal_pos
        .map(|prev| prev.distance_to(owner_pos) > 1.5)
        .unwrap_or(true);

    if dist >= start_dist
        || (!bot.is_executing_path() && !bot.is_calculating_path())
        || owner_moved_enough
    {
        *last_goal_pos = Some(owner_pos);
        bot.start_goto(RadiusGoal::new(owner_pos, stop_dist as f32));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn flat_world_lookup(
        overrides: &HashMap<BlockPos, BlockKind>,
        p: BlockPos,
    ) -> Option<BlockKind> {
        if let Some(&k) = overrides.get(&p) {
            return Some(k);
        }
        if p.y <= 63 {
            Some(BlockKind::Stone)
        } else {
            Some(BlockKind::Air)
        }
    }

    #[test]
    fn target_safety_rejects_lava_and_drops_over_three_blocks() {
        let mut world = HashMap::new();
        let safe_pos = BlockPos::new(0, 64, 0);
        world.insert(safe_pos, BlockKind::Stone);
        assert!(is_target_safe_at(
            |p| flat_world_lookup(&world, p),
            safe_pos
        ));

        // Adjacent lava -> unsafe
        let mut lava_world = world.clone();
        lava_world.insert(safe_pos.east(1), BlockKind::Lava);
        assert!(!is_target_safe_at(
            |p| flat_world_lookup(&lava_world, p),
            safe_pos
        ));

        // 3-block air column beneath target -> still safe (<= 3 drop)
        let mut drop3 = HashMap::new();
        let high_pos = BlockPos::new(0, 67, 0);
        drop3.insert(high_pos, BlockKind::OakPlanks);
        assert!(is_target_safe_at(
            |p| flat_world_lookup(&drop3, p),
            high_pos
        ));

        // 4-block air column beneath target -> unsafe (> 3 drop)
        let mut drop4 = HashMap::new();
        let higher_pos = BlockPos::new(0, 68, 0);
        drop4.insert(higher_pos, BlockKind::OakPlanks);
        assert!(!is_target_safe_at(
            |p| flat_world_lookup(&drop4, p),
            higher_pos
        ));

        // Target on solid ground next to a 4-block cliff pit -> unsafe
        let mut cliff = HashMap::new();
        cliff.insert(safe_pos, BlockKind::Stone);
        for dy in 1..=4 {
            cliff.insert(safe_pos.north(1).down(dy), BlockKind::Air);
        }
        assert!(!is_target_safe_at(
            |p| flat_world_lookup(&cliff, p),
            safe_pos
        ));

        // Water pool at bottom of 3-block drop cushions fall (not empty) -> safe
        let mut water_drop = HashMap::new();
        water_drop.insert(higher_pos, BlockKind::OakPlanks);
        for dx in -1..=1 {
            for dz in -1..=1 {
                water_drop.insert(BlockPos::new(dx, 64, dz), BlockKind::Water);
            }
        }
        assert!(is_target_safe_at(
            |p| flat_world_lookup(&water_drop, p),
            higher_pos
        ));
    }
}

#[cfg(test)]
mod stall_tests {
    use super::*;

    #[test]
    fn stall_counter_resets_on_progress() {
        let mut anchor = None;
        assert_eq!(
            next_stall_count(&mut anchor, Vec3::new(0.0, 64.0, 0.0), 5),
            0
        );
        assert_eq!(
            next_stall_count(&mut anchor, Vec3::new(0.2, 64.0, 0.0), 0),
            1
        );
        assert_eq!(
            next_stall_count(&mut anchor, Vec3::new(0.4, 64.0, 0.0), 1),
            2
        );
        assert_eq!(
            next_stall_count(&mut anchor, Vec3::new(3.0, 64.0, 0.0), 9),
            0
        );
        assert_eq!(anchor, Some(Vec3::new(3.0, 64.0, 0.0)));
    }
}
