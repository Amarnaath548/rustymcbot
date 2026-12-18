use std::time::Duration;

use azalea::{
    BlockPos, Client,
    block::BlockStates,
    entity::{Physics, dimensions::EntityDimensions, inventory::Inventory},
    interact::pick::HitResultComponent,
    mining::{MineBlockPos, MineDelay, MineProgress, Mining, MiningQueued, StopMiningBlockEvent},
    pathfinder::{PathfinderOpts, astar::PathfinderTimeout, goals::RadiusGoal},
    registry::builtin::BlockKind,
};
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, info, warn};

use crate::{
    equipment, movement,
    state::{MineTask, State},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MineOutcome {
    Mined,
    BlockedNeedsTool(&'static str),
    Unreachable,
    SkippedOrCancelled,
}

pub fn ore_block_variants(kind: BlockKind) -> Vec<BlockKind> {
    match kind {
        BlockKind::CoalOre => vec![BlockKind::CoalOre, BlockKind::DeepslateCoalOre],
        BlockKind::IronOre => vec![BlockKind::IronOre, BlockKind::DeepslateIronOre],
        BlockKind::CopperOre => vec![BlockKind::CopperOre, BlockKind::DeepslateCopperOre],
        BlockKind::GoldOre => vec![BlockKind::GoldOre, BlockKind::DeepslateGoldOre],
        BlockKind::RedstoneOre => vec![BlockKind::RedstoneOre, BlockKind::DeepslateRedstoneOre],
        BlockKind::EmeraldOre => vec![BlockKind::EmeraldOre, BlockKind::DeepslateEmeraldOre],
        BlockKind::LapisOre => vec![BlockKind::LapisOre, BlockKind::DeepslateLapisOre],
        BlockKind::DiamondOre => vec![BlockKind::DiamondOre, BlockKind::DeepslateDiamondOre],
        other => vec![other],
    }
}

pub fn is_fluid_or_unbreakable(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Air
            | BlockKind::CaveAir
            | BlockKind::VoidAir
            | BlockKind::Water
            | BlockKind::Lava
            | BlockKind::Bedrock
            | BlockKind::Barrier
            | BlockKind::EndPortalFrame
            | BlockKind::EndPortal
            | BlockKind::NetherPortal
    )
}

pub fn is_gravity_hazard_block(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Sand
            | BlockKind::RedSand
            | BlockKind::Gravel
            | BlockKind::SuspiciousSand
            | BlockKind::SuspiciousGravel
            | BlockKind::Anvil
            | BlockKind::ChippedAnvil
            | BlockKind::DamagedAnvil
            | BlockKind::PointedDripstone
            | BlockKind::DragonEgg
            | BlockKind::WhiteConcretePowder
            | BlockKind::OrangeConcretePowder
            | BlockKind::MagentaConcretePowder
            | BlockKind::LightBlueConcretePowder
            | BlockKind::YellowConcretePowder
            | BlockKind::LimeConcretePowder
            | BlockKind::PinkConcretePowder
            | BlockKind::GrayConcretePowder
            | BlockKind::LightGrayConcretePowder
            | BlockKind::CyanConcretePowder
            | BlockKind::PurpleConcretePowder
            | BlockKind::BlueConcretePowder
            | BlockKind::BrownConcretePowder
            | BlockKind::GreenConcretePowder
            | BlockKind::RedConcretePowder
            | BlockKind::BlackConcretePowder
    )
}

#[cfg(test)]
pub fn is_safe_to_mine_at(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    bot_block: Option<BlockPos>,
    pos: BlockPos,
) -> bool {
    is_safe_to_mine_with(get_block, bot_block, pos, false)
}

/// Same as [`is_safe_to_mine_at`], but with `tree_mode` the "target sits over a fall drop"
/// rules are skipped. A trunk log naturally has air below it once the lower logs are cut,
/// and the bot stands on the ground, so those rules would wrongly reject the upper logs.
/// Lava, water and cave-in checks still apply.
pub fn is_safe_to_mine_with(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    bot_block: Option<BlockPos>,
    pos: BlockPos,
    tree_mode: bool,
) -> bool {
    let Some(kind) = get_block(pos) else {
        return false;
    };
    if is_fluid_or_unbreakable(kind) {
        return false;
    }

    // Check immediate neighbors for water/lava leaks
    let neighbors = [
        pos.up(1),
        pos.down(1),
        pos.north(1),
        pos.south(1),
        pos.east(1),
        pos.west(1),
    ];
    for n in neighbors {
        if let Some(n_kind) = get_block(n)
            && matches!(n_kind, BlockKind::Lava | BlockKind::Water)
        {
            return false;
        }
    }

    // Reject cave-in hazards directly above target
    if get_block(pos.up(1)).is_some_and(is_gravity_hazard_block) {
        return false;
    }

    // Reject targets adjacent to lava or over/next to > 3-block fall drops
    if tree_mode {
        if movement::is_adjacent_to_lava(&get_block, pos) {
            return false;
        }
    } else if !movement::is_target_safe_at(&get_block, pos) {
        return false;
    }

    // Prevent digging directly under our own feet into a drop/air gap
    if bot_block.is_some_and(|bb| pos == bb.down(1))
        && get_block(pos.down(1)).is_none_or(movement::is_empty_for_fall)
    {
        return false;
    }

    // Prevent breaking a walkable block that exposes a > 3-block pit from an adjacent ledge
    if !tree_mode
        && get_block(pos.up(1)).is_some_and(movement::is_empty_for_fall)
        && movement::air_column_depth_below(&get_block, pos, 3) >= 3
        && [pos.north(1), pos.south(1), pos.east(1), pos.west(1)]
            .into_iter()
            .any(|adj| get_block(adj).is_some_and(|k| !movement::is_empty_for_fall(k)))
    {
        return false;
    }

    true
}

pub fn is_safe_to_mine(bot: &Client, pos: BlockPos) -> bool {
    is_safe_to_mine_mode(bot, pos, false)
}

pub fn is_safe_to_mine_mode(bot: &Client, pos: BlockPos, tree_mode: bool) -> bool {
    let Ok(world) = bot.world() else {
        return false;
    };
    let bot_block = bot.position().ok().map(BlockPos::from);
    let w = world.read();
    is_safe_to_mine_with(
        |p| w.get_block_state(p).map(|s| s.to_trait().as_block_kind()),
        bot_block,
        pos,
        tree_mode,
    )
}

/// Immediately halts any active or queued block mining on the bot.
pub fn stop_mining(bot: &Client) {
    let mut ecs = bot.ecs.write();
    let entity = bot.entity;
    let has_mine_pos = ecs.get::<MineBlockPos>(entity).and_then(|p| p.0).is_some();
    let has_mining = ecs.get::<Mining>(entity).is_some();
    let has_queued = ecs.get::<MiningQueued>(entity).is_some();

    if has_queued {
        ecs.entity_mut(entity).remove::<MiningQueued>();
    }
    if has_mine_pos && has_mining {
        ecs.write_message(StopMiningBlockEvent { entity });
    } else if has_mining {
        // Avoid triggering StopMiningBlockEvent when MineBlockPos is None,
        // since Azalea's handler expects MineBlockPos to be Some.
        ecs.entity_mut(entity).remove::<Mining>();
    }
    if let Some(mut progress) = ecs.get_mut::<MineProgress>(entity) {
        progress.0 = 0.0;
    }
}

fn log_mining_diagnostics(bot: &Client, pos: BlockPos, reason: &str) {
    let gamemode = bot
        .tab_list()
        .ok()
        .and_then(|tl| tl.get(&bot.uuid()).map(|p| p.gamemode));
    let world_block = bot.world().ok().and_then(|w| w.read().get_block_state(pos));
    let ecs = bot.ecs.read();
    let e = bot.entity;
    let progress = ecs.get::<MineProgress>(e).map(|p| p.0);
    let delay = ecs.get::<MineDelay>(e).map(|d| d.0);
    let mine_pos = ecs.get::<MineBlockPos>(e).and_then(|p| p.0);
    let mining = ecs.get::<Mining>(e).cloned();
    let on_ground = ecs.get::<Physics>(e).map(|p| p.on_ground());
    let hit = ecs
        .get::<HitResultComponent>(e)
        .map(|h| format!("{:?}", **h));
    let held = ecs
        .get::<Inventory>(e)
        .map(|inv| format!("slot={} {:?}", inv.selected_hotbar_slot, inv.held_item()));

    warn!(
        "Mining {reason} at {pos:?}: block={world_block:?}, gamemode={gamemode:?}, progress={progress:?}, delay={delay:?}, mine_pos={mine_pos:?}, mining={mining:?}, on_ground={on_ground:?}, held={held:?}, hit={hit:?}"
    );
}

pub fn eye_distance_to_block(bot: &Client, pos: BlockPos) -> Option<f64> {
    let feet = bot.position().ok()?;
    let eye_height = bot
        .ecs
        .read()
        .get::<EntityDimensions>(bot.entity)
        .map(|d| f64::from(d.eye_height))
        .unwrap_or(1.62);
    Some(feet.up(eye_height).distance_to(pos.center()))
}

pub async fn mine_block_at(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    pos: BlockPos,
) -> MineOutcome {
    mine_block_at_impl(bot, state, expected_gen, pos, false, true, false).await
}

/// `tree_mode` relaxes the fall-drop safety rules (see [`is_safe_to_mine_with`]).
pub async fn mine_block_at_mode(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    pos: BlockPos,
    tree_mode: bool,
) -> MineOutcome {
    mine_block_at_impl(bot, state, expected_gen, pos, tree_mode, true, false).await
}

/// Mines `pos` without pathfinding (requires the bot's eyes to already be within 4.5 blocks).
/// When `use_fist` is true, selects an empty/non-tool slot instead of equipping a tool.
pub async fn mine_block_in_place(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    pos: BlockPos,
    tree_mode: bool,
    use_fist: bool,
) -> MineOutcome {
    mine_block_at_impl(bot, state, expected_gen, pos, tree_mode, false, use_fist).await
}

/// Pathfinds if needed and mines `pos` using fist/non-tool slot.
pub async fn mine_block_at_with_fist(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    pos: BlockPos,
    tree_mode: bool,
) -> MineOutcome {
    mine_block_at_impl(bot, state, expected_gen, pos, tree_mode, true, true).await
}

async fn mine_block_at_impl(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    pos: BlockPos,
    tree_mode: bool,
    allow_pathfind: bool,
    use_fist: bool,
) -> MineOutcome {
    if state.is_paused_or_cancelled(expected_gen) {
        return MineOutcome::SkippedOrCancelled;
    }
    if !is_safe_to_mine_mode(bot, pos, tree_mode) {
        return MineOutcome::Unreachable;
    }

    let Ok(world) = bot.world() else {
        return MineOutcome::SkippedOrCancelled;
    };
    let Some(block_state) = world.read().get_block_state(pos) else {
        return MineOutcome::Unreachable;
    };
    if !use_fist
        && let Err(hint) = equipment::ensure_correct_tool_in_hotbar(bot, block_state).await
    {
        return MineOutcome::BlockedNeedsTool(hint);
    }

    if allow_pathfind {
        // Allow up to 3 pathing legs if A* returns partial paths while digging toward an ore.
        for _leg in 0..3 {
            if state.is_paused_or_cancelled(expected_gen) {
                stop_mining(bot);
                return MineOutcome::SkippedOrCancelled;
            }
            let Ok(start_pos) = bot.position() else {
                return MineOutcome::SkippedOrCancelled;
            };
            let start_dist = start_pos.distance_to(pos.center());
            let eye_dist = eye_distance_to_block(bot, pos).unwrap_or(start_dist);
            if eye_dist <= 4.1 {
                break;
            }

            let opts = PathfinderOpts::new()
                .allow_mining(true)
                .retry_on_no_path(true)
                .max_timeout(PathfinderTimeout::Time(Duration::from_secs(8)));

            let ok = movement::goto_goal_with_opts_cancellable(
                bot,
                state,
                expected_gen,
                RadiusGoal::new(pos.center(), 2.8),
                opts,
            )
            .await;
            // Clear any leftover pathfinder mining state before we mine the target ourselves.
            stop_mining(bot);
            if !ok || state.is_paused_or_cancelled(expected_gen) {
                return MineOutcome::SkippedOrCancelled;
            }

            let Ok(after_pos) = bot.position() else {
                return MineOutcome::SkippedOrCancelled;
            };
            let after_dist = after_pos.distance_to(pos.center());
            let after_eye = eye_distance_to_block(bot, pos).unwrap_or(after_dist);
            if after_eye <= 4.3 {
                break;
            }
            // Stop retrying this block if we didn't make meaningful progress.
            if after_dist + 1.5 >= start_dist {
                return MineOutcome::Unreachable;
            }
        }
    }

    if eye_distance_to_block(bot, pos).is_none_or(|d| d > 4.5) {
        return MineOutcome::Unreachable;
    }

    if !is_safe_to_mine_mode(bot, pos, tree_mode) {
        return MineOutcome::Unreachable;
    }

    let Some(current_state) = world.read().get_block_state(pos) else {
        return MineOutcome::Unreachable;
    };
    if is_fluid_or_unbreakable(BlockKind::from(current_state)) {
        return MineOutcome::Unreachable;
    }
    if use_fist {
        equipment::select_fist_slot(bot).await;
    } else if let Err(hint) = equipment::select_best_tool_for_block(bot, current_state).await {
        return MineOutcome::BlockedNeedsTool(hint);
    }
    if state.is_paused_or_cancelled(expected_gen) {
        return MineOutcome::SkippedOrCancelled;
    }

    // Look at the block and let Update recalculate LookDirection + HitResultComponent
    // before initiating mining so StartDestroyBlock uses a valid face direction.
    bot.look_at(pos.center());
    bot.wait_updates(2).await;
    if state.is_paused_or_cancelled(expected_gen) {
        return MineOutcome::SkippedOrCancelled;
    }

    bot.start_mining(pos);
    // Let Update handle StartMiningBlockEvent and GameTick process MiningQueued.
    bot.wait_updates(1).await;
    bot.wait_ticks(1).await;

    let mut ticks = bot.get_tick_broadcaster();
    let mut last_progress = -1.0_f32;
    let mut stall_ticks = 0_u32;
    let mut inactive_ticks = 0_u32;

    for total_ticks in 0..400_u32 {
        if state.is_paused_or_cancelled(expected_gen) {
            stop_mining(bot);
            return MineOutcome::SkippedOrCancelled;
        }

        if let Some(latest) = world.read().get_block_state(pos)
            && is_fluid_or_unbreakable(BlockKind::from(latest))
        {
            stop_mining(bot);
            return MineOutcome::Mined;
        }

        if eye_distance_to_block(bot, pos).is_some_and(|d| d > 5.0) {
            log_mining_diagnostics(bot, pos, "aborted (out of reach)");
            stop_mining(bot);
            return MineOutcome::Unreachable;
        }

        let (still_mining, progress) = {
            let ecs = bot.ecs.read();
            let active = ecs.get::<Mining>(bot.entity).is_some()
                || ecs.get::<MiningQueued>(bot.entity).is_some();
            let prog = ecs.get::<MineProgress>(bot.entity).map_or(0.0, |p| p.0);
            (active, prog)
        };

        if !still_mining {
            inactive_ticks += 1;
            // Client finished (or dropped) Mining; give the server up to 12 ticks
            // to send the BlockUpdate confirming the block broke.
            if inactive_ticks >= 12 {
                log_mining_diagnostics(bot, pos, "ended without block breaking");
                return MineOutcome::Unreachable;
            }
        } else {
            inactive_ticks = 0;
            if (progress - last_progress).abs() > f32::EPSILON {
                last_progress = progress;
                stall_ticks = 0;
            } else {
                stall_ticks += 1;
                if stall_ticks >= 60 {
                    log_mining_diagnostics(bot, pos, "stalled with no progress");
                    stop_mining(bot);
                    return MineOutcome::Unreachable;
                }
            }
        }

        if total_ticks == 0 {
            debug!("Started mining {current_state:?} at {pos:?}");
        }

        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => {
                stop_mining(bot);
                return MineOutcome::SkippedOrCancelled;
            }
        }
    }

    log_mining_diagnostics(bot, pos, "timed out after 20s");
    stop_mining(bot);
    MineOutcome::Unreachable
}

pub async fn mine_step(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    task: &mut MineTask,
) -> bool {
    if let Some(exact) = task.exact_pos {
        match mine_block_at(bot, state, expected_gen, exact).await {
            MineOutcome::Mined => {
                crate::pickup::maybe_auto_pickup_after_break(
                    bot,
                    state,
                    expected_gen,
                    exact.center(),
                    true,
                )
                .await;
            }
            MineOutcome::BlockedNeedsTool(hint) => {
                let msg = format!("Cannot mine block at {exact:?}: I need {hint}.");
                warn!("{msg}");
                bot.chat(&msg);
            }
            MineOutcome::Unreachable | MineOutcome::SkippedOrCancelled => {}
        }
        return false;
    }

    if task.remaining == Some(0) {
        return false;
    }

    if let Err(hint) = equipment::has_correct_tool_for_kind(bot, task.block) {
        let msg = format!("Cannot mine {:?}: I need {hint}.", task.block);
        warn!("{msg}");
        bot.chat(&msg);
        return false;
    }

    let Ok(bot_vec) = bot.position() else {
        return false;
    };
    let center: BlockPos = bot_vec.into();

    let mut candidates: Vec<BlockPos> = {
        let Ok(world) = bot.world() else {
            return false;
        };
        let variants = ore_block_variants(task.block);
        let block_states = BlockStates::from(variants.as_slice());
        let w = world.read();
        w.find_blocks(center, &block_states)
            .take(96)
            .filter(|pos| {
                pos.center().distance_to(bot_vec) <= 48.0
                    && !task.skipped_positions.contains(pos)
                    && is_safe_to_mine(bot, *pos)
            })
            .collect()
    };
    candidates.sort_by(|a, b| {
        a.center()
            .distance_to(bot_vec)
            .total_cmp(&b.center().distance_to(bot_vec))
    });

    let Some(target) = candidates.into_iter().next() else {
        let msg = format!("No reachable {:?} found nearby.", task.block);
        info!("{msg}");
        bot.chat(&msg);
        return false;
    };

    match mine_block_at(bot, state, expected_gen, target).await {
        MineOutcome::Mined => {
            let final_block = if let Some(rem) = &mut task.remaining {
                *rem = rem.saturating_sub(1);
                *rem == 0
            } else {
                false
            };
            crate::pickup::maybe_auto_pickup_after_break(
                bot,
                state,
                expected_gen,
                target.center(),
                final_block,
            )
            .await;
            if final_block {
                bot.chat(format!("Finished mining {:?}.", task.block));
                return false;
            }
            true
        }
        MineOutcome::Unreachable => {
            warn!(
                "Could not reach {:?} at {target:?}; skipping to next.",
                task.block
            );
            task.skipped_positions.push(target);
            true
        }
        MineOutcome::BlockedNeedsTool(hint) => {
            let msg = format!("Cannot mine {:?}: I need {hint}.", task.block);
            warn!("{msg}");
            bot.chat(&msg);
            false
        }
        MineOutcome::SkippedOrCancelled => false,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn lookup_with_floor(
        overrides: &HashMap<BlockPos, BlockKind>,
        floor_y: i32,
        p: BlockPos,
    ) -> Option<BlockKind> {
        if let Some(&k) = overrides.get(&p) {
            return Some(k);
        }
        if p.y <= floor_y {
            Some(BlockKind::Stone)
        } else {
            Some(BlockKind::Air)
        }
    }

    #[test]
    fn tree_mode_allows_upper_trunk_logs_over_air() {
        // Ground at y=63; trunk logs at y=64..=69 with the lower ones already cut.
        let mut world = HashMap::new();
        for y in 68..=69 {
            world.insert(BlockPos::new(0, y, 0), BlockKind::OakLog);
        }
        let pos = BlockPos::new(0, 68, 0);
        let get = |p| lookup_with_floor(&world, 63, p);
        let bot = Some(BlockPos::new(2, 64, 0));

        // Normal rules treat it as a fall-drop hazard (4 air blocks below).
        assert!(!is_safe_to_mine_with(get, bot, pos, false));
        // Tree mode accepts it.
        assert!(is_safe_to_mine_with(get, bot, pos, true));

        // Lava next to a log still blocks it in tree mode.
        let mut lava = world.clone();
        lava.insert(pos.east(1), BlockKind::Lava);
        assert!(!is_safe_to_mine_with(
            |p| lookup_with_floor(&lava, 63, p),
            bot,
            pos,
            true
        ));
    }

    #[test]
    fn safe_to_mine_rejects_lava_water_cave_ins_and_drops() {
        let pos = BlockPos::new(0, 64, 0);
        let mut world = HashMap::new();
        world.insert(pos, BlockKind::IronOre);

        // Safe iron ore on stone floor
        assert!(is_safe_to_mine_at(
            |p| lookup_with_floor(&world, 63, p),
            Some(BlockPos::new(2, 64, 0)),
            pos
        ));

        // Adjacent lava -> unsafe
        let mut lava = world.clone();
        lava.insert(pos.north(1), BlockKind::Lava);
        assert!(!is_safe_to_mine_at(
            |p| lookup_with_floor(&lava, 63, p),
            None,
            pos
        ));

        // Adjacent water -> unsafe
        let mut water = world.clone();
        water.insert(pos.west(1), BlockKind::Water);
        assert!(!is_safe_to_mine_at(
            |p| lookup_with_floor(&water, 63, p),
            None,
            pos
        ));

        // Cave-in hazards directly above -> unsafe
        for hazard in [
            BlockKind::Sand,
            BlockKind::RedSand,
            BlockKind::Gravel,
            BlockKind::WhiteConcretePowder,
            BlockKind::Anvil,
            BlockKind::PointedDripstone,
        ] {
            let mut cave_in = world.clone();
            cave_in.insert(pos.up(1), hazard);
            assert!(
                !is_safe_to_mine_at(|p| lookup_with_floor(&cave_in, 63, p), None, pos),
                "expected cave-in rejection for {hazard:?}"
            );
        }

        // Digging directly under own feet into air gap -> unsafe
        let mut under_feet = HashMap::new();
        under_feet.insert(pos, BlockKind::Stone);
        under_feet.insert(pos.down(1), BlockKind::Air);
        assert!(!is_safe_to_mine_at(
            |p| lookup_with_floor(&under_feet, 62, p),
            Some(pos.up(1)),
            pos
        ));

        // Breaking floor with 3 air blocks below next to solid ledge exposes a 4-block drop -> unsafe
        let mut pit_floor = HashMap::new();
        pit_floor.insert(pos, BlockKind::Stone);
        pit_floor.insert(pos.east(1), BlockKind::Stone);
        for dy in 1..=3 {
            pit_floor.insert(pos.down(dy), BlockKind::Air);
        }
        assert!(!is_safe_to_mine_at(
            |p| lookup_with_floor(&pit_floor, 60, p),
            Some(pos.east(1).up(1)),
            pos
        ));

        // Block over a 4-block air column -> unsafe
        let mut chasm_block = HashMap::new();
        let high = BlockPos::new(0, 68, 0);
        chasm_block.insert(high, BlockKind::Stone);
        assert!(!is_safe_to_mine_at(
            |p| lookup_with_floor(&chasm_block, 63, p),
            None,
            high
        ));
    }
}
