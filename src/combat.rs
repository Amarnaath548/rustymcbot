use azalea::{
    Client, Vec3, WalkDirection,
    attack::AttackStrengthScale,
    pathfinder::{PathfinderClientExt, goals::RadiusGoal},
};
use tokio::sync::broadcast::error::RecvError;

use crate::{equipment, perception, state::State};

pub async fn maybe_eat(bot: &Client, state: &State, expected_gen: u64, force: bool) -> bool {
    let Some(vitals) = perception::vital_status(bot) else {
        return false;
    };
    let (health_thresh, hunger_thresh) = {
        let rt = state.0.lock();
        (
            rt.config.behavior.eat_health_threshold,
            rt.config.behavior.eat_hunger_threshold,
        )
    };

    if !force && vitals.health >= health_thresh && vitals.food >= hunger_thresh {
        return false;
    }
    if vitals.food >= 20 && !force {
        return false;
    }

    if !equipment::select_food(bot) {
        let _ = equipment::sync_gear(bot).await;
        if !equipment::select_food(bot) {
            return false;
        }
    }

    bot.stop_pathfinding();
    bot.start_use_item();

    let mut ticks = bot.get_tick_broadcaster();
    for _ in 0..36 {
        if state.is_cancelled(expected_gen) {
            break;
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => break,
        }
        if let Some(now) = perception::vital_status(bot)
            && now.food > vitals.food
        {
            break;
        }
    }
    true
}

pub async fn engage_hostiles_once(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    origin: Vec3,
    max_dist: f64,
) -> bool {
    let (kite_dist, cooldown_thresh) = {
        let rt = state.0.lock();
        (
            rt.config.behavior.creeper_kite_distance,
            rt.config.behavior.attack_cooldown_threshold,
        )
    };

    let targets = perception::find_hostile_mobs(bot, origin, max_dist);
    let Some(target) = targets.into_iter().next() else {
        // Only clear the walk direction if combat set it; otherwise this would
        // fight the pathfinder every tick while following/mining.
        if std::mem::take(&mut state.0.lock().combat_walking) {
            bot.walk(WalkDirection::None);
        }
        return false;
    };

    equipment::select_best_weapon(bot);
    bot.look_at(target.eye_position);
    tracing::debug!(
        "Engaging {:?} at {:.1}m (creeper={})",
        target.kind,
        target.distance,
        target.is_creeper
    );

    let attack_scale = bot
        .component::<AttackStrengthScale>()
        .map(|s| **s)
        .unwrap_or(1.0);

    if target.is_creeper {
        if target.distance <= 3.3 && attack_scale >= cooldown_thresh {
            bot.stop_pathfinding();
            bot.attack(target.entity);
            state.0.lock().combat_walking = true;
            bot.walk(WalkDirection::Backward);
            let mut ticks = bot.get_tick_broadcaster();
            for _ in 0..10 {
                if state.is_cancelled(expected_gen) {
                    break;
                }
                let _ = ticks.recv().await;
            }
            state.0.lock().combat_walking = false;
            bot.walk(WalkDirection::None);
        } else if target.distance < kite_dist {
            bot.stop_pathfinding();
            state.0.lock().combat_walking = true;
            bot.walk(WalkDirection::Backward);
        } else {
            state.0.lock().combat_walking = false;
            bot.walk(WalkDirection::None);
            bot.start_goto(RadiusGoal::new(target.position, 2.7));
        }
        return true;
    }

    state.0.lock().combat_walking = false;
    bot.walk(WalkDirection::None);
    if target.distance > 2.8 {
        bot.start_goto(RadiusGoal::new(target.position, 2.4));
    } else {
        bot.stop_pathfinding();
        if attack_scale >= cooldown_thresh {
            bot.attack(target.entity);
        }
    }

    true
}
