use azalea::{
    Client, Vec3,
    pathfinder::{
        PathfinderClientExt, PathfinderOpts,
        goals::{Goal, RadiusGoal},
    },
};
use tokio::sync::broadcast::error::RecvError;

use crate::{perception, state::State};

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
    if state.is_cancelled(expected_gen) {
        bot.stop_pathfinding();
        crate::mining::stop_mining(bot);
        return false;
    }
    let mut ticks = bot.get_tick_broadcaster();
    while !bot.is_goto_target_reached() {
        if state.is_cancelled(expected_gen) {
            bot.stop_pathfinding();
            crate::mining::stop_mining(bot);
            return false;
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return false,
        }
    }
    !state.is_cancelled(expected_gen)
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
