use std::{collections::HashMap, time::Duration};

use azalea::{
    BlockPos, Client,
    block::{
        BlockState, BlockStates,
        blocks::{Beetroots, Carrots, Potatoes, Wheat},
        properties::{BeetrootsAge, CarrotsAge, PotatoesAge, WheatAge},
    },
    entity::metadata::SleepingPos,
    pathfinder::{PathfinderClientExt, goals::RadiusGoal},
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

async fn woodcut_step(bot: &Client, state: &State, expected_gen: u64, replant: bool) -> bool {
    let Ok(bot_vec) = bot.position() else {
        return false;
    };
    let center: BlockPos = bot_vec.into();

    let (skipped, natural_only) = {
        let rt = state.0.lock();
        (
            rt.work_skipped.clone(),
            rt.config.behavior.woodcut_natural_only,
        )
    };
    let logs: Vec<BlockPos> = {
        let Ok(world) = bot.world() else {
            return false;
        };
        let log_states = BlockStates::from(&*LOGS);
        let w = world.read();
        let get = |p: BlockPos| w.get_block_state(p).map(|s| s.to_trait().as_block_kind());
        w.find_blocks(center, &log_states)
            .filter(|pos| !skipped.contains(pos))
            .take(256)
            .filter(|pos| pos.center().distance_to(bot_vec) <= 40.0)
            .filter(|&pos| !natural_only || trees::is_natural_tree_log(get, pos))
            .take(32)
            .collect()
    };

    // Tree mode: upper trunk logs hang over air once the lower ones are cut, which the
    // normal fall-drop rule would reject, leaving trees half cut.
    let Some(target) = logs
        .into_iter()
        .find(|&pos| mining::is_safe_to_mine_mode(bot, pos, true))
    else {
        if state.0.lock().job_blocks_mined > 0 {
            pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, bot_vec, true).await;
        }
        return false;
    };

    let below_pos = target.down(1);
    let was_on_soil = if replant {
        bot.world()
            .ok()
            .and_then(|w| w.read().get_block_state(below_pos))
            .is_some_and(|s| {
                matches!(
                    s.to_trait().as_block_kind(),
                    BlockKind::Dirt
                        | BlockKind::GrassBlock
                        | BlockKind::Podzol
                        | BlockKind::RootedDirt
                )
            })
    } else {
        false
    };

    match mining::mine_block_at_mode(bot, state, expected_gen, target, true).await {
        mining::MineOutcome::Mined => {
            state.0.lock().job_blocks_mined += 1;
        }
        outcome => return note_work_failure(state, expected_gen, target, outcome),
    }

    if replant && was_on_soil {
        for sapling in [
            ItemKind::OakSapling,
            ItemKind::SpruceSapling,
            ItemKind::BirchSapling,
            ItemKind::JungleSapling,
            ItemKind::AcaciaSapling,
            ItemKind::DarkOakSapling,
            ItemKind::CherrySapling,
        ] {
            if equipment::select_item_in_hotbar(bot, sapling).await {
                bot.look_at(below_pos.center().up(0.5));
                bot.block_interact(below_pos);
                break;
            }
        }
    }

    // Logs fall to the ground and the normal throttle can leave them lying there, so force
    // a sweep every few logs.
    let force = state.0.lock().job_blocks_mined % 3 == 0;
    let got =
        pickup::maybe_auto_pickup_after_break(bot, state, expected_gen, target.center(), force)
            .await;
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
