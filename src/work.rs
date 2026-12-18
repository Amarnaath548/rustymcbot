use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use azalea::{
    BlockPos, Client, Vec3, WalkDirection,
    block::{
        BlockState, BlockStates,
        blocks::{Beetroots, Carrots, Potatoes, Wheat},
        properties::{BeetrootsAge, CarrotsAge, PotatoesAge, WheatAge},
    },
    entity::{Physics, metadata::SleepingPos},
    pathfinder::{
        PathfinderClientExt,
        goals::{BlockPosGoal, RadiusGoal},
    },
    registry::{
        builtin::{BlockKind, ItemKind},
        tags::blocks::{BEDS, CROPS, LOGS},
    },
};
use tokio::sync::broadcast::error::RecvError;
use tracing::{info, warn};

use crate::{
    building, combat,
    commands::BotCommand,
    equipment::{self, SupplyNeed, ToolCategory},
    mining, movement, perception, pickup,
    state::{BotMode, BuildTask, State, WorkJob},
    trees,
};

pub fn can_sleep_now(time_ticks: Option<u64>, is_raining: bool, is_thundering: bool) -> bool {
    if is_thundering {
        return true;
    }
    let Some(ticks) = time_ticks else {
        return false;
    };
    let tod = ticks % 24_000;
    if is_raining {
        (12_010..=23_992).contains(&tod)
    } else {
        (12_542..=23_460).contains(&tod)
    }
}

fn is_sleeping(bot: &Client) -> bool {
    bot.component::<SleepingPos>()
        .ok()
        .and_then(|sp| sp.0)
        .is_some()
}

pub async fn run_bot_brain(bot: Client, state: State) {
    let mut tick_counter: u64 = 0;
    let mut last_follow_goal = None;

    let mut ticks = bot.get_tick_broadcaster();
    loop {
        match ticks.recv().await {
            Ok(()) => {}
            Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => {
                warn!("Tick broadcaster closed; stopping bot brain.");
                break;
            }
        }
        tick_counter += 1;

        let (
            expected_gen,
            mode,
            paused,
            self_defense,
            auto_equip,
            auto_sleep,
            bed_pos,
            sleep_requested,
            last_sleep_attempt,
            can_auto_sleep,
            aggro_range,
            force_equip,
            force_eat,
            should_restock,
            supply_chest,
        ) = {
            let mut rt = state.0.lock();
            rt.tick_counter = tick_counter;
            if let Some(t) = &mut rt.world_time_ticks {
                *t = t.wrapping_add(1);
            }
            let feq = std::mem::take(&mut rt.force_equip_requested);
            let fea = std::mem::take(&mut rt.force_eat_requested);
            // Keep a sleep request queued while paused instead of dropping it.
            let sreq = !rt.paused && std::mem::take(&mut rt.sleep_requested);
            let can_sleep = can_sleep_now(rt.world_time_ticks, rt.is_raining, rt.is_thundering);
            let do_restock = !rt.paused
                && rt.config.stations.auto_restock
                && rt.supply_chest.is_some()
                && rt.restocked_for_gen != Some(rt.cancel_generation);
            (
                rt.cancel_generation,
                rt.mode.clone(),
                rt.paused,
                rt.self_defense,
                rt.auto_equip,
                rt.auto_sleep,
                rt.bed_pos,
                sreq,
                rt.last_sleep_attempt_tick,
                can_sleep,
                rt.config.behavior.aggro_range,
                feq,
                fea,
                do_restock,
                rt.supply_chest,
            )
        };

        // 1. Survival: eat if needed or requested
        if combat::maybe_eat(&bot, &state, expected_gen, force_eat).await {
            continue;
        }

        // 2. Equip requested or periodic sync
        if force_equip || (!paused && auto_equip && tick_counter % 60 == 1) {
            let _ = equipment::sync_gear(&bot).await;
        }

        if paused {
            // Frozen, but not helpless: swing at anything that reaches us.
            if self_defense {
                combat::defend_in_place(&bot, &state);
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
            continue;
        }

        // 3. Self-defense interrupt (except when already in Hunt/Guard which run combat directly)
        if self_defense
            && !matches!(mode, BotMode::Hunt | BotMode::Guard { .. })
            && let Ok(pos) = bot.position()
            && combat::engage_hostiles_once(&bot, &state, expected_gen, pos, aggro_range).await
        {
            continue;
        }

        // 4. Sleep in designated bed when requested or at night / thunderstorm
        if sleep_requested
            || (auto_sleep
                && can_auto_sleep
                && bed_pos.is_some()
                && !is_sleeping(&bot)
                && tick_counter.saturating_sub(last_sleep_attempt) >= 100)
        {
            state.0.lock().last_sleep_attempt_tick = tick_counter;
            if let Some(target_bed) = bed_pos.or_else(|| find_nearest_bed(&bot)) {
                let _ = sleep_in_bed(&bot, &state, expected_gen, target_bed).await;
                continue;
            } else if sleep_requested {
                bot.chat("No bed set or found nearby. Use !setbed near a bed.");
            }
        }

        if is_sleeping(&bot) {
            continue;
        }

        // 5. Auto-restock missing items needed for the current task from supply_chest
        if should_restock && let Some(supply_pos) = supply_chest {
            state.0.lock().restocked_for_gen = Some(expected_gen);
            let needs = compute_needs_for_mode(&bot, &mode);
            if !needs.is_empty() {
                match equipment::restock_from_chest(&bot, supply_pos, &needs, &state, expected_gen)
                    .await
                {
                    Ok(moved) if moved > 0 => {
                        info!("Restocked {moved} stack(s) from supply chest {supply_pos:?}.");
                        bot.chat(format!("Took {moved} needed item(s) from supply chest."));
                    }
                    Ok(_) => {}
                    Err(err) => warn!("Supply restock failed: {err:?}"),
                }
            }
        }

        // 6. Execute active mode
        match mode {
            BotMode::Idle => {
                last_follow_goal = None;
            }
            BotMode::Follow { owner } => {
                if tick_counter % 4 == 0 {
                    movement::follow_step(&bot, &state, &owner, &mut last_follow_goal);
                }
            }
            BotMode::Goto { target } => {
                last_follow_goal = None;
                let reached = movement::goto_goal_cancellable(
                    &bot,
                    &state,
                    expected_gen,
                    RadiusGoal::new(target.center(), 2.0),
                )
                .await;
                let next_cmd = {
                    let mut rt = state.0.lock();
                    if rt.cancel_generation == expected_gen && !rt.paused {
                        rt.mode = BotMode::Idle;
                        if reached {
                            rt.active_status = "arrived".to_owned();
                            bot.chat(format!(
                                "Arrived at ({}, {}, {}).",
                                target.x, target.y, target.z
                            ));
                        } else {
                            rt.active_status = "goto failed".to_owned();
                            bot.chat(format!(
                                "Could not reach ({}, {}, {}).",
                                target.x, target.y, target.z
                            ));
                        }
                        if rt.suppress_queue_after_finish {
                            rt.suppress_queue_after_finish = false;
                            None
                        } else {
                            rt.pop_queued_command()
                        }
                    } else {
                        None
                    }
                };
                if let Some(cmd) = next_cmd {
                    crate::apply_command(&bot, &state, None, cmd, true);
                }
            }
            BotMode::Mine(mut task) => {
                last_follow_goal = None;
                let exact_was_solid =
                    task.exact_pos.and_then(|pos| {
                        bot.world().ok()?.read().get_block_state(pos).map(|bs| {
                            !mining::is_fluid_or_unbreakable(bs.to_trait().as_block_kind())
                        })
                    });
                let before_remaining = task.remaining;
                let before_skipped = task.skipped_positions.len();

                let keep_going = mining::mine_step(&bot, &state, expected_gen, &mut task).await;
                let next_cmd = {
                    let mut rt = state.0.lock();
                    if rt.cancel_generation == expected_gen && !rt.paused {
                        let mined_one = if let Some(pos) = task.exact_pos {
                            exact_was_solid.unwrap_or(false)
                                && bot
                                    .world()
                                    .ok()
                                    .and_then(|w| w.read().get_block_state(pos))
                                    .is_some_and(|bs| {
                                        mining::is_fluid_or_unbreakable(
                                            bs.to_trait().as_block_kind(),
                                        )
                                    })
                        } else if let Some(before) = before_remaining {
                            task.remaining == Some(before.saturating_sub(1))
                        } else {
                            keep_going && task.skipped_positions.len() == before_skipped
                        };
                        if mined_one {
                            rt.job_blocks_mined += 1;
                        }
                        if keep_going {
                            rt.mode = BotMode::Mine(task);
                            None
                        } else {
                            finish_or_dropoff(&bot, &mut rt, "Mining finished")
                        }
                    } else {
                        None
                    }
                };
                if let Some(cmd) = next_cmd {
                    crate::apply_command(&bot, &state, None, cmd, true);
                }
            }
            BotMode::Build(mut task) => {
                last_follow_goal = None;
                if task.index >= task.placements.len() {
                    let next_cmd = {
                        let mut rt = state.0.lock();
                        if rt.cancel_generation == expected_gen && !rt.paused {
                            let msg = build_done_message(&task);
                            finish_or_dropoff(&bot, &mut rt, &msg)
                        } else {
                            None
                        }
                    };
                    if let Some(cmd) = next_cmd {
                        crate::apply_command(&bot, &state, None, cmd, true);
                    }
                    continue;
                }
                let (pos, block, item) = task.placements[task.index];
                let mut placed =
                    building::place_block_at(&bot, &state, expected_gen, pos, block, item).await;
                if !placed && !state.is_paused_or_cancelled(expected_gen) {
                    // One retry: the block update from the first attempt may have been in flight.
                    placed = building::place_block_at(&bot, &state, expected_gen, pos, block, item)
                        .await;
                }
                if state.is_paused_or_cancelled(expected_gen) {
                    continue;
                }
                if !placed {
                    warn!("Could not place {block:?} at {pos:?}; skipping.");
                    task.failed += 1;
                }
                task.index += 1;

                let next_cmd = {
                    let mut rt = state.0.lock();
                    if rt.cancel_generation == expected_gen && !rt.paused {
                        if placed {
                            rt.job_blocks_placed += 1;
                        } else {
                            rt.job_blocks_failed += 1;
                        }
                        if task.index >= task.placements.len() {
                            let msg = build_done_message(&task);
                            finish_or_dropoff(&bot, &mut rt, &msg)
                        } else {
                            rt.active_status =
                                format!("build({}/{})", task.index, task.placements.len());
                            rt.mode = BotMode::Build(task);
                            None
                        }
                    } else {
                        None
                    }
                };
                if let Some(cmd) = next_cmd {
                    crate::apply_command(&bot, &state, None, cmd, true);
                }
            }
            BotMode::Work(job) => {
                last_follow_goal = None;
                let is_deposit = matches!(job, WorkJob::Deposit);
                let keep_going = match job {
                    WorkJob::Woodcut { replant } => {
                        woodcut_step(&bot, &state, expected_gen, replant).await
                    }
                    WorkJob::Quarry { min, max } => {
                        quarry_step(&bot, &state, expected_gen, min, max).await
                    }
                    WorkJob::Farm => farm_step(&bot, &state, expected_gen).await,
                    WorkJob::Deposit => {
                        let _ = deposit_to_home_chest(&bot, &state, expected_gen).await;
                        false
                    }
                };
                if !keep_going {
                    let next_cmd = {
                        let mut rt = state.0.lock();
                        if rt.cancel_generation == expected_gen && !rt.paused {
                            if is_deposit {
                                rt.mode = BotMode::Idle;
                                rt.active_status = "deposit complete".to_owned();
                                let summary = format_job_summary(
                                    rt.job_blocks_mined,
                                    rt.job_blocks_placed,
                                    rt.job_blocks_failed,
                                    rt.job_items_deposited,
                                );
                                let msg = match summary {
                                    Some(s) => {
                                        format!("Deposited items into drop-off chest ({s}).")
                                    }
                                    None => "Deposited items into drop-off chest.".to_owned(),
                                };
                                bot.chat(&msg);
                                if rt.suppress_queue_after_finish {
                                    rt.suppress_queue_after_finish = false;
                                    None
                                } else {
                                    rt.pop_queued_command()
                                }
                            } else {
                                finish_or_dropoff(&bot, &mut rt, "Work finished")
                            }
                        } else {
                            None
                        }
                    };
                    if let Some(cmd) = next_cmd {
                        crate::apply_command(&bot, &state, None, cmd, true);
                    }
                }
            }
            BotMode::Guard {
                anchor,
                owner,
                radius,
            } => {
                let guard_origin = owner
                    .as_deref()
                    .and_then(|name| perception::find_player_by_name(&bot, name).map(|(_, p)| p))
                    .or_else(|| anchor.map(|a| a.center()))
                    .or_else(|| bot.position().ok());

                if let Some(origin) = guard_origin {
                    let fighting =
                        combat::engage_hostiles_once(&bot, &state, expected_gen, origin, radius)
                            .await;
                    if !fighting
                        && let Ok(pos) = bot.position()
                        && pos.distance_to(origin) > 3.5
                    {
                        bot.start_goto(RadiusGoal::new(origin, 2.5));
                    }
                }
            }
            BotMode::Hunt => {
                last_follow_goal = None;
                if let Ok(pos) = bot.position() {
                    let _ =
                        combat::engage_hostiles_once(&bot, &state, expected_gen, pos, 32.0).await;
                }
            }
            BotMode::Pickup { radius } => {
                last_follow_goal = None;
                let collected = match bot.position() {
                    Ok(origin) => {
                        pickup::collect_nearby_drops(&bot, &state, expected_gen, origin, radius)
                            .await
                    }
                    Err(_) => 0,
                };
                let next_cmd = {
                    let mut rt = state.0.lock();
                    if rt.cancel_generation == expected_gen && !rt.paused {
                        let reason = if collected == 0 {
                            "No reachable item drops nearby".to_owned()
                        } else {
                            format!("Collected {collected} item drop(s)")
                        };
                        finish_or_dropoff(&bot, &mut rt, &reason)
                    } else {
                        None
                    }
                };
                if let Some(cmd) = next_cmd {
                    crate::apply_command(&bot, &state, None, cmd, true);
                }
            }
        }

        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn build_done_message(task: &BuildTask) -> String {
    if task.failed == 0 {
        "Build complete".to_owned()
    } else {
        format!(
            "Build complete; {} of {} block(s) could not be placed",
            task.failed,
            task.placements.len()
        )
    }
}

/// Handles a failed mine attempt inside a work job. Unreachable targets are
/// remembered and skipped so the job moves on to the next one (returns true);
/// anything else (missing tool, cancellation) ends the job (returns false).
fn note_work_failure(
    state: &State,
    expected_gen: u64,
    target: BlockPos,
    outcome: mining::MineOutcome,
) -> bool {
    if outcome == mining::MineOutcome::Unreachable && !state.is_cancelled(expected_gen) {
        warn!("Could not reach {target:?}; skipping it.");
        state.0.lock().work_skipped.push(target);
        return true;
    }
    false
}

const MAX_WOODCUT_CLIMB_BLOCKS: usize = 32;
const DIRECT_REACH_EYE_DIST: f64 = 4.35;
const MAX_COLUMN_HORIZ_REACH_SQ: i32 = 18;

fn block_kind_at(bot: &Client, pos: BlockPos) -> Option<BlockKind> {
    bot.world()
        .ok()?
        .read()
        .get_block_state(pos)
        .map(|s| s.to_trait().as_block_kind())
}

fn is_soil_block(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Dirt | BlockKind::GrassBlock | BlockKind::Podzol | BlockKind::RootedDirt
    )
}

fn is_on_ground(bot: &Client) -> bool {
    bot.ecs
        .read()
        .get::<Physics>(bot.entity)
        .is_some_and(|p| p.on_ground())
}

async fn wait_until_on_ground(bot: &Client, state: &State, expected_gen: u64, max_ticks: usize) {
    if is_on_ground(bot) {
        return;
    }
    let mut ticks = bot.get_tick_broadcaster();
    for _ in 0..max_ticks {
        if state.is_paused_or_cancelled(expected_gen) || is_on_ground(bot) {
            break;
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }
    }
}

fn horiz_dist_to_col(pos: Vec3, col_x: i32, col_z: i32) -> f64 {
    let tx = f64::from(col_x) + 0.5;
    let tz = f64::from(col_z) + 0.5;
    (pos.x - tx).hypot(pos.z - tz)
}

/// Gently centers the bot inside `(col_x, col_z)` while crouching so pillaring straight up
/// and mining down do not clip adjacent blocks or slip off the 1x1 column.
async fn center_on_column(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    col_x: i32,
    col_z: i32,
) -> bool {
    let Ok(start) = bot.position() else {
        return false;
    };
    let mut prev_dist = horiz_dist_to_col(start, col_x, col_z);
    if prev_dist <= 0.18 {
        return true;
    }
    let tx = f64::from(col_x) + 0.5;
    let tz = f64::from(col_z) + 0.5;

    let _ = bot.set_crouching(true);
    bot.look_at(Vec3::new(tx, start.y + 1.62, tz));
    bot.wait_updates(1).await;
    bot.walk(WalkDirection::Forward);

    let mut ticks = bot.get_tick_broadcaster();
    for _ in 0..18 {
        if state.is_paused_or_cancelled(expected_gen) {
            break;
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }
        let Ok(pos) = bot.position() else {
            break;
        };
        let dist = horiz_dist_to_col(pos, col_x, col_z);
        if dist <= 0.18 || dist > prev_dist + 0.03 {
            break;
        }
        prev_dist = dist;
        bot.look_at(Vec3::new(tx, pos.y + 1.62, tz));
    }

    bot.walk(WalkDirection::None);
    let _ = bot.set_crouching(false);
    bot.wait_ticks(1).await;

    bot.position()
        .is_ok_and(|p| horiz_dist_to_col(p, col_x, col_z) <= 0.45)
}

async fn move_to_stand_base(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    stand_base: BlockPos,
) -> bool {
    if !movement::goto_goal_cancellable(bot, state, expected_gen, BlockPosGoal(stand_base)).await {
        if state.is_paused_or_cancelled(expected_gen) {
            return false;
        }
        let _ = movement::goto_goal_cancellable(
            bot,
            state,
            expected_gen,
            RadiusGoal::new(stand_base.center(), 1.2),
        )
        .await;
    }
    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }
    let Ok(pos) = bot.position() else {
        return false;
    };
    if horiz_dist_to_col(pos, stand_base.x, stand_base.z) > 1.2
        || (pos.y - f64::from(stand_base.y)).abs() > 1.2
    {
        return false;
    }
    center_on_column(bot, state, expected_gen, stand_base.x, stand_base.z).await
}

fn find_stand_base_under(bot: &Client, pos: BlockPos) -> BlockPos {
    let mut cur = pos;
    for _ in 0..32 {
        let below = cur.down(1);
        let Some(kind) = block_kind_at(bot, below) else {
            break;
        };
        if movement::is_empty_for_fall(kind) {
            cur = below;
        } else {
            break;
        }
    }
    cur
}

/// Clears logs, leaves, or vines directly above `feet_block` so the bot can jump and stand
/// 1 block higher without bonking its head.
async fn clear_headroom_for_climb(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    feet_block: BlockPos,
) -> bool {
    for dy in [1, 2, 3] {
        if state.is_paused_or_cancelled(expected_gen) {
            return false;
        }
        let check_pos = feet_block.up(dy);
        let Some(kind) = block_kind_at(bot, check_pos) else {
            return false;
        };
        let must_clear = dy <= 2 && (!building::is_replaceable(kind) || kind == BlockKind::Vine);
        let optional_canopy = dy == 3
            && (trees::is_trunk_log_kind(kind)
                || trees::is_leaves_kind(kind)
                || kind == BlockKind::Vine);
        if !must_clear && !optional_canopy {
            continue;
        }
        if mining::is_fluid_or_unbreakable(kind) {
            return false;
        }
        match mining::mine_block_in_place(bot, state, expected_gen, check_pos, true, false).await {
            mining::MineOutcome::Mined => {
                if trees::is_trunk_log_kind(kind) {
                    state.0.lock().job_blocks_mined += 1;
                }
            }
            _ if must_clear => return false,
            _ => {}
        }
    }
    true
}

/// Jumps and places a dirt block at `target` (directly beneath the bot's feet).
async fn jump_and_place_dirt(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    target: BlockPos,
) -> bool {
    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }
    let support_pos = target.down(1);
    let Some(target_kind) = block_kind_at(bot, target) else {
        return false;
    };
    if !building::is_replaceable(target_kind) {
        return false;
    }
    let Some(support_kind) = block_kind_at(bot, support_pos) else {
        return false;
    };
    if building::is_replaceable(support_kind) || mining::is_fluid_or_unbreakable(support_kind) {
        return false;
    }
    if !equipment::select_item_in_hotbar(bot, ItemKind::Dirt).await {
        return false;
    }

    wait_until_on_ground(bot, state, expected_gen, 10).await;
    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }

    bot.look_at(support_pos.center().up(0.5));
    bot.wait_updates(2).await;
    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }

    bot.jump();
    let mut ticks = bot.get_tick_broadcaster();
    let mut placed_sent = false;
    for _ in 0..16 {
        if state.is_paused_or_cancelled(expected_gen) {
            return false;
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return false,
        }
        bot.look_at(support_pos.center().up(0.5));

        if !placed_sent
            && let Ok(pos) = bot.position()
            && pos.y >= f64::from(target.y) + 1.001
        {
            bot.block_interact(support_pos);
            placed_sent = true;
        }
        if placed_sent && block_kind_at(bot, target).is_some_and(|k| !building::is_replaceable(k)) {
            wait_until_on_ground(bot, state, expected_gen, 8).await;
            return true;
        }
    }

    if block_kind_at(bot, target).is_some_and(|k| !building::is_replaceable(k))
        && bot
            .position()
            .is_ok_and(|p| p.y >= f64::from(target.y) + 0.85)
    {
        wait_until_on_ground(bot, state, expected_gen, 6).await;
        return true;
    }
    false
}

/// Mines all dirt blocks in `state.woodcut_pillar` from top to bottom using fist.
async fn teardown_dirt_pillar(bot: &Client, state: &State, expected_gen: u64) -> bool {
    loop {
        if state.is_paused_or_cancelled(expected_gen) {
            return false;
        }
        let Some(dirt_pos) = state.0.lock().woodcut_pillar.last().copied() else {
            return true;
        };
        if block_kind_at(bot, dirt_pos).is_none_or(building::is_replaceable) {
            state.0.lock().woodcut_pillar.pop();
            continue;
        }

        if let Ok(pos) = bot.position()
            && pos.y >= f64::from(dirt_pos.y) + 0.5
            && horiz_dist_to_col(pos, dirt_pos.x, dirt_pos.z) <= 0.85
        {
            let _ = center_on_column(bot, state, expected_gen, dirt_pos.x, dirt_pos.z).await;
            wait_until_on_ground(bot, state, expected_gen, 15).await;
        }

        let outcome = if mining::eye_distance_to_block(bot, dirt_pos).is_some_and(|d| d <= 4.5) {
            mining::mine_block_in_place(bot, state, expected_gen, dirt_pos, true, true).await
        } else {
            mining::mine_block_at_with_fist(bot, state, expected_gen, dirt_pos, true).await
        };

        match outcome {
            mining::MineOutcome::Mined => {
                state.0.lock().woodcut_pillar.pop();
                wait_until_on_ground(bot, state, expected_gen, 15).await;
            }
            mining::MineOutcome::SkippedOrCancelled => return false,
            mining::MineOutcome::Unreachable | mining::MineOutcome::BlockedNeedsTool(_) => {
                warn!("Could not mine woodcut pillar dirt at {dirt_pos:?}; dropping from list.");
                state.0.lock().woodcut_pillar.pop();
            }
        }
    }
}

fn refresh_remaining_logs(
    bot: &Client,
    state: &State,
    tree_logs: &[BlockPos],
    stand_x: i32,
    stand_z: i32,
) -> Vec<BlockPos> {
    let skipped = state.0.lock().work_skipped.clone();
    let mut remaining: Vec<BlockPos> = tree_logs
        .iter()
        .copied()
        .filter(|pos| !skipped.contains(pos))
        .filter(|&pos| block_kind_at(bot, pos).is_some_and(trees::is_trunk_log_kind))
        .collect();
    trees::sort_logs_bottom_up(&mut remaining, stand_x, stand_z);
    remaining
}

fn mark_column_logs_skipped(state: &State, remaining: &[BlockPos], stand_x: i32, stand_z: i32) {
    let mut rt = state.0.lock();
    for &p in remaining {
        let dx = p.x - stand_x;
        let dz = p.z - stand_z;
        if dx * dx + dz * dz <= MAX_COLUMN_HORIZ_REACH_SQ && !rt.work_skipped.contains(&p) {
            rt.work_skipped.push(p);
        }
    }
}

/// Stands at `stand_base` and cuts all reachable logs of `tree_logs` upwards, jumping and
/// placing dirt below when higher logs are out of reach.
async fn fell_column(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    tree_logs: &[BlockPos],
    stand_base: BlockPos,
) -> Result<(), &'static str> {
    if state.0.lock().woodcut_pillar.is_empty()
        && !move_to_stand_base(bot, state, expected_gen, stand_base).await
    {
        return Ok(());
    }

    loop {
        if state.is_paused_or_cancelled(expected_gen) {
            return Ok(());
        }
        let remaining = refresh_remaining_logs(bot, state, tree_logs, stand_base.x, stand_base.z);
        if remaining.is_empty() {
            return Ok(());
        }

        let direct_target = remaining.iter().copied().find(|&pos| {
            mining::eye_distance_to_block(bot, pos).is_some_and(|d| d <= DIRECT_REACH_EYE_DIST)
                && mining::is_safe_to_mine_mode(bot, pos, true)
        });

        if let Some(target) = direct_target {
            match mining::mine_block_in_place(bot, state, expected_gen, target, true, false).await {
                mining::MineOutcome::Mined => {
                    state.0.lock().job_blocks_mined += 1;
                    continue;
                }
                mining::MineOutcome::SkippedOrCancelled => return Ok(()),
                mining::MineOutcome::BlockedNeedsTool(hint) => return Err(hint),
                mining::MineOutcome::Unreachable => {
                    state.0.lock().work_skipped.push(target);
                    continue;
                }
            }
        }

        let Ok(bot_pos) = bot.position() else {
            return Ok(());
        };
        let bot_eye_y = bot_pos.y + 1.62;
        let has_high_column_logs = remaining.iter().any(|p| {
            let dx = p.x - stand_base.x;
            let dz = p.z - stand_base.z;
            dx * dx + dz * dz <= MAX_COLUMN_HORIZ_REACH_SQ && f64::from(p.y) > bot_eye_y - 0.5
        });
        if !has_high_column_logs {
            return Ok(());
        }

        let pillar_len = state.0.lock().woodcut_pillar.len();
        if pillar_len >= MAX_WOODCUT_CLIMB_BLOCKS {
            warn!(
                "Reached max woodcut climb height ({MAX_WOODCUT_CLIMB_BLOCKS}); skipping upper logs."
            );
            mark_column_logs_skipped(state, &remaining, stand_base.x, stand_base.z);
            return Ok(());
        }

        if horiz_dist_to_col(bot_pos, stand_base.x, stand_base.z) > 0.85 {
            if pillar_len == 0 && move_to_stand_base(bot, state, expected_gen, stand_base).await {
                continue;
            }
            return Ok(());
        }

        if !center_on_column(bot, state, expected_gen, stand_base.x, stand_base.z).await {
            return Ok(());
        }
        let Ok(centered_pos) = bot.position() else {
            return Ok(());
        };
        let feet_block = BlockPos::new(
            stand_base.x,
            (centered_pos.y + 0.1).floor() as i32,
            stand_base.z,
        );

        if !clear_headroom_for_climb(bot, state, expected_gen, feet_block).await {
            mark_column_logs_skipped(state, &remaining, stand_base.x, stand_base.z);
            return Ok(());
        }

        if equipment::count_item_in_inventory(bot, ItemKind::Dirt) == 0 {
            info!("Out of dirt to climb taller tree; skipping remaining upper logs.");
            mark_column_logs_skipped(state, &remaining, stand_base.x, stand_base.z);
            return Ok(());
        }

        let mut placed = jump_and_place_dirt(bot, state, expected_gen, feet_block).await;
        if !placed && !state.is_paused_or_cancelled(expected_gen) {
            let _ = center_on_column(bot, state, expected_gen, stand_base.x, stand_base.z).await;
            placed = jump_and_place_dirt(bot, state, expected_gen, feet_block).await;
        }
        if placed {
            let mut rt = state.0.lock();
            rt.woodcut_pillar.push(feet_block);
            rt.job_blocks_placed += 1;
        } else {
            warn!("Could not pillar dirt at {feet_block:?}; skipping remaining upper logs.");
            mark_column_logs_skipped(state, &remaining, stand_base.x, stand_base.z);
            return Ok(());
        }
    }
}

fn find_next_tree(
    bot: &Client,
    state: &State,
    bot_vec: Vec3,
) -> Option<(Vec<BlockPos>, BlockPos, BlockKind)> {
    let (skipped, natural_only) = {
        let rt = state.0.lock();
        (
            rt.work_skipped.clone(),
            rt.config.behavior.woodcut_natural_only,
        )
    };
    let center: BlockPos = bot_vec.into();
    let world = bot.world().ok()?;
    let log_states = BlockStates::from(&*LOGS);
    let w = world.read();
    let get = |p: BlockPos| w.get_block_state(p).map(|s| s.to_trait().as_block_kind());

    let seeds: Vec<BlockPos> = w
        .find_blocks(center, &log_states)
        .filter(|pos| !skipped.contains(pos))
        .take(256)
        .filter(|pos| pos.center().distance_to(bot_vec) <= 40.0)
        .collect();

    let mut visited = HashSet::new();
    for seed in seeds {
        if visited.contains(&seed) {
            continue;
        }
        let mut cluster = trees::collect_tree_logs(get, seed);
        for &p in &cluster {
            visited.insert(p);
        }
        cluster.retain(|p| !skipped.contains(p));
        if cluster.is_empty() {
            continue;
        }
        if natural_only && !trees::is_natural_tree_cluster(get, &cluster) {
            continue;
        }
        let Some(base) = trees::choose_trunk_base(&cluster, bot_vec) else {
            continue;
        };
        if !cluster
            .iter()
            .any(|&p| mining::is_safe_to_mine_with(get, Some(center), p, true))
        {
            continue;
        }
        let seed_kind = get(base).or_else(|| get(seed))?;
        return Some((cluster, base, seed_kind));
    }
    None
}

async fn woodcut_step(bot: &Client, state: &State, expected_gen: u64, replant: bool) -> bool {
    let Ok(bot_vec) = bot.position() else {
        return false;
    };

    // Resume an unfinished dirt pillar (e.g. after !pause / !resume).
    let pillar_base = state.0.lock().woodcut_pillar.first().copied();
    if let Some(pillar_base) = pillar_base {
        let seed_above = (pillar_base.y..=pillar_base.y + MAX_WOODCUT_CLIMB_BLOCKS as i32)
            .find_map(|y| {
                let p = BlockPos::new(pillar_base.x, y, pillar_base.z);
                block_kind_at(bot, p)
                    .filter(|&k| trees::is_trunk_log_kind(k))
                    .map(|_| p)
            });
        if let Some(seed) = seed_above
            && let Ok(world) = bot.world()
        {
            let tree_logs = {
                let w = world.read();
                let get = |p: BlockPos| w.get_block_state(p).map(|s| s.to_trait().as_block_kind());
                trees::collect_tree_logs(get, seed)
            };
            if let Err(hint) = fell_column(bot, state, expected_gen, &tree_logs, pillar_base).await
            {
                bot.chat(format!("Woodcut stopped: I need {hint}."));
                return false;
            }
        }
        if !teardown_dirt_pillar(bot, state, expected_gen).await {
            return true;
        }
        return true;
    }

    let Some((tree_logs, base, seed_kind)) = find_next_tree(bot, state, bot_vec) else {
        if state.0.lock().job_blocks_mined > 0 {
            pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, bot_vec, true).await;
        }
        return false;
    };

    let mined_before = state.0.lock().job_blocks_mined;
    let ground_stand = find_stand_base_under(bot, base);
    let soil_pos = (replant
        && ground_stand == base
        && block_kind_at(bot, base.down(1)).is_some_and(is_soil_block))
    .then(|| base.down(1));

    // Cut the bottom 2 logs first so the bot can stand directly below the trunk.
    // If the bottom-most log cannot be reached yet, leave it and cut the 2 logs above it,
    // standing on top of the left log and cutting it after climbing back down.
    let mut left_bottom: Option<BlockPos> = None;
    let mut stand_base = ground_stand;
    if ground_stand == base {
        let mut cut_bottom_count = 0usize;
        if block_kind_at(bot, base).is_some_and(trees::is_trunk_log_kind) {
            match mining::mine_block_at_mode(bot, state, expected_gen, base, true).await {
                mining::MineOutcome::Mined => {
                    state.0.lock().job_blocks_mined += 1;
                    cut_bottom_count += 1;
                }
                mining::MineOutcome::Unreachable => {
                    left_bottom = Some(base);
                }
                outcome => return note_work_failure(state, expected_gen, base, outcome),
            }
        }
        for dy in 1..=2 {
            if cut_bottom_count >= 2 {
                break;
            }
            let pos = base.up(dy);
            if block_kind_at(bot, pos).is_some_and(trees::is_trunk_log_kind) {
                match mining::mine_block_at_mode(bot, state, expected_gen, pos, true).await {
                    mining::MineOutcome::Mined => {
                        state.0.lock().job_blocks_mined += 1;
                        cut_bottom_count += 1;
                    }
                    mining::MineOutcome::Unreachable => {
                        state.0.lock().work_skipped.push(pos);
                    }
                    outcome => return note_work_failure(state, expected_gen, pos, outcome),
                }
            }
        }
        if left_bottom.is_some() {
            stand_base = base.up(1);
        }
    }

    if let Err(hint) = fell_column(bot, state, expected_gen, &tree_logs, stand_base).await {
        let _ = teardown_dirt_pillar(bot, state, expected_gen).await;
        bot.chat(format!("Woodcut stopped: I need {hint}."));
        return false;
    }

    if !teardown_dirt_pillar(bot, state, expected_gen).await {
        return true;
    }

    // Cut any bottom 1 log that was left before (or remained at base).
    let bottom_check = left_bottom.unwrap_or(base);
    if !state.is_paused_or_cancelled(expected_gen)
        && !state.0.lock().work_skipped.contains(&bottom_check)
        && block_kind_at(bot, bottom_check).is_some_and(trees::is_trunk_log_kind)
    {
        match mining::mine_block_at_mode(bot, state, expected_gen, bottom_check, true).await {
            mining::MineOutcome::Mined => {
                state.0.lock().job_blocks_mined += 1;
            }
            mining::MineOutcome::Unreachable => {
                state.0.lock().work_skipped.push(bottom_check);
            }
            outcome => return note_work_failure(state, expected_gen, bottom_check, outcome),
        }
    }

    // Clean up any wide horizontal branch columns of the same tree (e.g. tall oak).
    for _ in 0..2 {
        if state.is_paused_or_cancelled(expected_gen) {
            return true;
        }
        let remaining = refresh_remaining_logs(bot, state, &tree_logs, stand_base.x, stand_base.z);
        let Some(next_branch) = remaining.first().copied() else {
            break;
        };
        let branch_stand = find_stand_base_under(bot, next_branch);
        if let Err(hint) = fell_column(bot, state, expected_gen, &tree_logs, branch_stand).await {
            let _ = teardown_dirt_pillar(bot, state, expected_gen).await;
            bot.chat(format!("Woodcut stopped: I need {hint}."));
            return false;
        }
        if !teardown_dirt_pillar(bot, state, expected_gen).await {
            return true;
        }
        // Avoid infinite loop if a branch couldn't be reached from its column either.
        let still_left =
            refresh_remaining_logs(bot, state, &tree_logs, branch_stand.x, branch_stand.z);
        if !still_left.is_empty() {
            mark_column_logs_skipped(state, &still_left, branch_stand.x, branch_stand.z);
        }
    }

    if replant
        && let Some(soil) = soil_pos
        && block_kind_at(bot, soil.up(1)).is_some_and(building::is_replaceable)
    {
        let mut sapling_order = Vec::with_capacity(8);
        if let Some(preferred) = trees::sapling_for_log(seed_kind) {
            sapling_order.push(preferred);
        }
        for s in [
            ItemKind::OakSapling,
            ItemKind::SpruceSapling,
            ItemKind::BirchSapling,
            ItemKind::JungleSapling,
            ItemKind::AcaciaSapling,
            ItemKind::DarkOakSapling,
            ItemKind::CherrySapling,
        ] {
            if !sapling_order.contains(&s) {
                sapling_order.push(s);
            }
        }
        for sapling in sapling_order {
            if equipment::select_item_in_hotbar(bot, sapling).await {
                bot.look_at(soil.center().up(0.5));
                bot.block_interact(soil);
                bot.wait_ticks(1).await;
                break;
            }
        }
    }

    // Logs fall to the ground and the normal throttle can leave them lying there, so force
    // a sweep every few logs (and after felling a tall tree).
    let mined_now = state.0.lock().job_blocks_mined;
    let mined_this_tree = mined_now.saturating_sub(mined_before);
    let force = mined_this_tree >= 3 || (mined_now > 0 && mined_now % 3 == 0);
    let got =
        pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, base.center(), force).await;
    if force {
        info!("Woodcut pickup sweep collected {got} item(s)");
    }

    true
}

async fn quarry_step(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    min: BlockPos,
    max: BlockPos,
) -> bool {
    if equipment::empty_main_inventory_slots(bot) <= 2 {
        let has_home = state.0.lock().home_chest.is_some();
        if has_home {
            let _ = deposit_to_home_chest(bot, state, expected_gen).await;
        }
    }

    let Ok(world) = bot.world() else {
        return false;
    };

    // Top-down layer excavation
    let skipped = state.0.lock().work_skipped.clone();
    let mut next_block = None;
    {
        let w = world.read();
        'outer: for y in (min.y..=max.y).rev() {
            for x in min.x..=max.x {
                for z in min.z..=max.z {
                    let pos = BlockPos::new(x, y, z);
                    if skipped.contains(&pos) {
                        continue;
                    }
                    if let Some(bs) = w.get_block_state(pos) {
                        let kind = bs.to_trait().as_block_kind();
                        if !mining::is_fluid_or_unbreakable(kind)
                            && equipment::has_correct_tool_anywhere(bot, bs)
                        {
                            next_block = Some(pos);
                            break 'outer;
                        }
                    }
                }
            }
        }
    }

    let Some(target) = next_block else {
        if state.0.lock().job_blocks_mined > 0
            && let Ok(bot_vec) = bot.position()
        {
            pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, bot_vec, true).await;
        }
        return false;
    };

    match mining::mine_block_at(bot, state, expected_gen, target).await {
        mining::MineOutcome::Mined => {
            state.0.lock().job_blocks_mined += 1;
            pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, target.center(), false)
                .await;
            true
        }
        outcome => note_work_failure(state, expected_gen, target, outcome),
    }
}

fn is_mature_crop(state: BlockState) -> Option<ItemKind> {
    let trait_block = state.to_trait();
    if let Some(wheat) = trait_block.downcast_ref::<Wheat>()
        && wheat.age == WheatAge::_7
    {
        return Some(ItemKind::WheatSeeds);
    }
    if let Some(carrots) = trait_block.downcast_ref::<Carrots>()
        && carrots.age == CarrotsAge::_7
    {
        return Some(ItemKind::Carrot);
    }
    if let Some(potatoes) = trait_block.downcast_ref::<Potatoes>()
        && potatoes.age == PotatoesAge::_7
    {
        return Some(ItemKind::Potato);
    }
    if let Some(beet) = trait_block.downcast_ref::<Beetroots>()
        && beet.age == BeetrootsAge::_3
    {
        return Some(ItemKind::BeetrootSeeds);
    }
    None
}

async fn farm_step(bot: &Client, state: &State, expected_gen: u64) -> bool {
    let Ok(bot_vec) = bot.position() else {
        return false;
    };
    let center: BlockPos = bot_vec.into();

    let skipped = state.0.lock().work_skipped.clone();
    let mature_crop = {
        let Ok(world) = bot.world() else {
            return false;
        };
        let crop_states = BlockStates::from(&*CROPS);
        let w = world.read();
        w.find_blocks(center, &crop_states)
            .filter(|pos| !skipped.contains(pos))
            .take(64)
            .filter(|pos| pos.center().distance_to(bot_vec) <= 32.0)
            .find_map(|pos| {
                w.get_block_state(pos)
                    .and_then(is_mature_crop)
                    .map(|replant_item| (pos, replant_item))
            })
    };

    let Some((pos, replant_item)) = mature_crop else {
        if state.0.lock().job_blocks_mined > 0 {
            pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, bot_vec, true).await;
        }
        return false;
    };

    match mining::mine_block_at(bot, state, expected_gen, pos).await {
        mining::MineOutcome::Mined => {
            state.0.lock().job_blocks_mined += 1;
        }
        outcome => return note_work_failure(state, expected_gen, pos, outcome),
    }

    if equipment::select_item_in_hotbar(bot, replant_item).await {
        let farmland = pos.down(1);
        bot.look_at(farmland.center().up(0.5));
        bot.block_interact(farmland);
        let mut ticks = bot.get_tick_broadcaster();
        let _ = ticks.recv().await;
    }

    pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, pos.center(), false).await;

    true
}

fn count_depositable_items(bot: &Client) -> usize {
    let Ok(menu) = bot.menu() else {
        return 0;
    };
    let slots = menu.slots();
    (equipment::PLAYER_MAIN_START..=equipment::PLAYER_HOTBAR_END)
        .filter_map(|idx| {
            let stack = slots.get(idx)?;
            (stack.is_present() && !equipment::is_keep_item(stack))
                .then_some(stack.count().max(0) as usize)
        })
        .sum()
}

pub async fn deposit_to_home_chest(
    bot: &Client,
    state: &State,
    expected_gen: u64,
) -> eyre::Result<bool> {
    let chest_pos = state.0.lock().effective_dropoff_chest();
    let chest_pos = if let Some(pos) = chest_pos {
        pos
    } else if let Ok(bot_vec) = bot.position()
        && let Ok(world) = bot.world()
    {
        let found = world.read().find_block(bot_vec, &BlockKind::Chest.into());
        match found {
            Some(p) => p,
            None => return Ok(false),
        }
    } else {
        return Ok(false);
    };

    let before = count_depositable_items(bot);
    let res = equipment::deposit_to_chest(bot, chest_pos, state, expected_gen).await;
    if matches!(res, Ok(true)) {
        let after = count_depositable_items(bot);
        let deposited = before.saturating_sub(after);
        state.0.lock().job_items_deposited += deposited;
    }
    res
}

pub fn format_job_summary(
    mined: usize,
    placed: usize,
    failed: usize,
    deposited: usize,
) -> Option<String> {
    let mut parts = Vec::new();
    if mined > 0 {
        parts.push(format!("mined {mined}"));
    }
    if placed > 0 {
        parts.push(format!("placed {placed}"));
    }
    if failed > 0 {
        parts.push(format!("failed {failed}"));
    }
    if deposited > 0 {
        parts.push(format!("deposited {deposited}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(", "))
    }
}

fn finish_or_dropoff(
    bot: &Client,
    rt: &mut crate::state::BotRuntime,
    reason: &str,
) -> Option<BotCommand> {
    let summary = format_job_summary(
        rt.job_blocks_mined,
        rt.job_blocks_placed,
        rt.job_blocks_failed,
        rt.job_items_deposited,
    );
    let summary_suffix = summary
        .as_deref()
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();

    if rt.config.stations.auto_dropoff
        && rt.effective_dropoff_chest().is_some()
        && equipment::has_depositable_items(bot)
    {
        rt.transition_to_auto_dropoff(false);
        bot.chat(format!(
            "{reason}{summary_suffix}; placing items into drop-off chest."
        ));
        None
    } else {
        rt.mode = BotMode::Idle;
        rt.active_status = reason.to_ascii_lowercase();
        bot.chat(format!("{reason}{summary_suffix}."));
        if rt.suppress_queue_after_finish {
            rt.suppress_queue_after_finish = false;
            None
        } else {
            rt.pop_queued_command()
        }
    }
}

pub fn compute_needs_for_mode(bot: &Client, mode: &BotMode) -> Vec<SupplyNeed> {
    let mut needs = Vec::new();
    match mode {
        BotMode::Mine(task) => {
            if equipment::has_correct_tool_for_kind(bot, task.block).is_err() {
                needs.push(SupplyNeed::ToolForBlock(task.block));
            }
            if !equipment::has_food_in_inventory(bot) {
                needs.push(SupplyNeed::Food);
            }
        }
        BotMode::Build(task) => {
            let mut counts: HashMap<ItemKind, usize> = HashMap::new();
            for &(_, _, item) in &task.placements[task.index..] {
                *counts.entry(item).or_insert(0) += 1;
            }
            for (item, needed) in counts {
                if equipment::count_item_in_inventory(bot, item) < needed {
                    needs.push(SupplyNeed::ItemCount {
                        item,
                        count: needed,
                    });
                }
            }
        }
        BotMode::Work(WorkJob::Woodcut { .. }) => {
            if !equipment::has_tool_category(bot, ToolCategory::Axe) {
                needs.push(SupplyNeed::ToolCategory(ToolCategory::Axe));
            }
            if equipment::count_item_in_inventory(bot, ItemKind::Dirt) < 16 {
                needs.push(SupplyNeed::ItemCount {
                    item: ItemKind::Dirt,
                    count: 32,
                });
            }
            if !equipment::has_food_in_inventory(bot) {
                needs.push(SupplyNeed::Food);
            }
        }
        BotMode::Work(WorkJob::Farm) => {
            if !equipment::has_tool_category(bot, ToolCategory::Hoe) {
                needs.push(SupplyNeed::ToolCategory(ToolCategory::Hoe));
            }
            if equipment::count_item_in_inventory(bot, ItemKind::WheatSeeds) == 0
                && equipment::count_item_in_inventory(bot, ItemKind::Carrot) == 0
                && equipment::count_item_in_inventory(bot, ItemKind::Potato) == 0
            {
                needs.push(SupplyNeed::ItemCount {
                    item: ItemKind::WheatSeeds,
                    count: 16,
                });
            }
        }
        BotMode::Work(WorkJob::Quarry { .. }) => {
            if equipment::has_correct_tool_for_kind(bot, BlockKind::Stone).is_err() {
                needs.push(SupplyNeed::ToolForBlock(BlockKind::Stone));
            }
            if !equipment::has_food_in_inventory(bot) {
                needs.push(SupplyNeed::Food);
            }
        }
        BotMode::Hunt | BotMode::Guard { .. } => {
            if !equipment::has_weapon_in_inventory(bot) {
                needs.push(SupplyNeed::Weapon);
            }
            if !equipment::has_food_in_inventory(bot) {
                needs.push(SupplyNeed::Food);
            }
            needs.push(SupplyNeed::Shield);
        }
        BotMode::Idle
        | BotMode::Follow { .. }
        | BotMode::Goto { .. }
        | BotMode::Pickup { .. }
        | BotMode::Work(WorkJob::Deposit) => {}
    }
    needs
}

pub fn find_nearest_bed(bot: &Client) -> Option<BlockPos> {
    let pos = bot.position().ok()?;
    let world = bot.world().ok()?;
    let bed_states = BlockStates::from(&*BEDS);
    world.read().find_block(pos, &bed_states)
}

pub async fn sleep_in_bed(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    bed_pos: BlockPos,
) -> bool {
    let is_bed = bot
        .world()
        .ok()
        .and_then(|w| w.read().get_block_state(bed_pos))
        .is_some_and(|bs| BEDS.contains(&bs.to_trait().as_block_kind()));
    if !is_bed {
        warn!("Designated bed at {bed_pos:?} is missing.");
        return false;
    }

    if !movement::goto_goal_cancellable(
        bot,
        state,
        expected_gen,
        RadiusGoal::new(bed_pos.center(), 2.8),
    )
    .await
    {
        return false;
    }

    bot.stop_pathfinding();
    bot.look_at(bed_pos.center());
    bot.block_interact(bed_pos);
    info!("Interacted with bed at {bed_pos:?} to sleep.");

    let mut ticks = bot.get_tick_broadcaster();
    let mut saw_sleeping = false;
    for _ in 0..220 {
        if state.is_cancelled(expected_gen) {
            break;
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }
        let sleeping_now = is_sleeping(bot);
        if sleeping_now {
            saw_sleeping = true;
        } else if saw_sleeping {
            info!("Woke up from bed.");
            break;
        }
    }
    saw_sleeping
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_window_checks() {
        assert!(!can_sleep_now(None, false, false));
        assert!(!can_sleep_now(Some(6000), false, false)); // noon clear
        assert!(can_sleep_now(Some(13000), false, false)); // night clear
        assert!(can_sleep_now(Some(12100), true, false)); // dusk rain
        assert!(can_sleep_now(Some(6000), true, true)); // thunderstorm at noon
    }

    #[test]
    fn job_summary_formats_nonzero_counters() {
        assert_eq!(format_job_summary(0, 0, 0, 0), None);
        assert_eq!(
            format_job_summary(12, 0, 0, 24),
            Some("mined 12, deposited 24".to_owned())
        );
        assert_eq!(
            format_job_summary(0, 15, 2, 0),
            Some("placed 15, failed 2".to_owned())
        );
    }
}
