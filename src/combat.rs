use azalea::{
    BlockPos, Client, Vec3, WalkDirection,
    attack::AttackStrengthScale,
    pathfinder::{PathfinderClientExt, goals::RadiusGoal},
};
use tokio::sync::broadcast::error::RecvError;

use crate::{
    config::BehaviorConfig,
    equipment, movement, perception,
    state::{BotMode, State},
};

pub fn should_retreat_with_thresholds(
    health: f32,
    has_food: bool,
    has_totem: bool,
    nearby_threat_score: f64,
    retreat_health: f32,
) -> bool {
    if retreat_health <= 0.0 || nearby_threat_score <= 0.0 {
        return false;
    }
    let mut threshold = retreat_health;
    if !has_food {
        threshold += 2.0;
    }
    if has_totem {
        threshold = (threshold - 2.0).max(2.0);
    }
    if nearby_threat_score >= 1.5 {
        threshold += 2.0;
    }
    health <= threshold
}

pub fn should_retreat(
    health: f32,
    has_food: bool,
    has_totem: bool,
    nearby_threat_score: f64,
    cfg: &BehaviorConfig,
) -> bool {
    should_retreat_with_thresholds(
        health,
        has_food,
        has_totem,
        nearby_threat_score,
        cfg.retreat_health,
    )
}

pub fn should_resume_after_retreat(health: f32, recover_health: f32) -> bool {
    health >= recover_health
}

pub fn select_retreat_destination(
    owner_pos: Option<Vec3>,
    trusted_pos: Option<Vec3>,
    bed_pos: Option<BlockPos>,
    dropoff_pos: Option<BlockPos>,
) -> Option<Vec3> {
    owner_pos
        .or(trusted_pos)
        .or_else(|| bed_pos.map(|p| p.center()))
        .or_else(|| dropoff_pos.map(|p| p.center()))
}

pub fn fallback_flee_destination(bot_pos: Vec3, threat_pos: Vec3, distance: f64) -> Vec3 {
    let dx = bot_pos.x - threat_pos.x;
    let dz = bot_pos.z - threat_pos.z;
    let horiz_len = (dx * dx + dz * dz).sqrt();
    if horiz_len > 1e-4 {
        Vec3::new(
            bot_pos.x + (dx / horiz_len) * distance,
            bot_pos.y,
            bot_pos.z + (dz / horiz_len) * distance,
        )
    } else {
        Vec3::new(bot_pos.x + distance, bot_pos.y, bot_pos.z)
    }
}

/// Pure decision: should the bot swing at an adjacent hostile without moving?
/// Creepers are excluded (attacking them point-blank risks an explosion).
pub fn should_defend_in_place(
    distance: f64,
    is_creeper: bool,
    attack_scale: f32,
    cooldown_thresh: f32,
) -> bool {
    !is_creeper && distance <= 3.3 && attack_scale >= cooldown_thresh
}

/// Swings at the nearest adjacent hostile without pathing. Used while paused or
/// waiting out a retreat so the bot is never completely defenseless.
/// Returns `true` if it attacked.
pub fn defend_in_place(bot: &Client, state: &State) -> bool {
    let cooldown_thresh = state.0.lock().config.behavior.attack_cooldown_threshold;
    let Ok(pos) = bot.position() else {
        return false;
    };
    let Some(target) = perception::find_hostile_mobs(bot, pos, 3.5)
        .into_iter()
        .find(|t| !t.is_creeper)
    else {
        return false;
    };
    let attack_scale = bot
        .component::<AttackStrengthScale>()
        .map(|s| **s)
        .unwrap_or(1.0);
    if !should_defend_in_place(
        target.distance,
        target.is_creeper,
        attack_scale,
        cooldown_thresh,
    ) {
        return false;
    }
    equipment::select_best_weapon(bot);
    bot.look_at(target.eye_position);
    bot.attack(target.entity);
    true
}

async fn eat_if_hungry(bot: &Client, state: &State, expected_gen: u64) -> bool {
    if !equipment::has_food_in_inventory(bot) {
        return false;
    }
    let Some(vitals) = perception::vital_status(bot) else {
        return false;
    };
    if vitals.food >= 20 {
        return false;
    }
    maybe_eat(bot, state, expected_gen, true).await
}

pub async fn retreat_to_safety(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    recover_health: f32,
) -> bool {
    bot.stop_pathfinding();
    if std::mem::take(&mut state.0.lock().combat_walking) {
        bot.walk(WalkDirection::None);
    }

    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }

    let _ = eat_if_hungry(bot, state, expected_gen).await;
    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }

    let (active_owner, trusted, bed_pos, dropoff_pos) = {
        let rt = state.0.lock();
        let owner = match &rt.mode {
            BotMode::Follow { owner } => Some(owner.clone()),
            BotMode::Guard { owner, .. } => owner.clone(),
            _ => None,
        };
        (
            owner,
            rt.config.owners.trusted.clone(),
            rt.bed_pos,
            rt.effective_dropoff_chest(),
        )
    };

    let owner_pos = active_owner
        .as_deref()
        .and_then(|name| perception::find_player_by_name(bot, name).map(|(_, p)| p));
    let trusted_pos = trusted
        .iter()
        .find_map(|name| perception::find_player_by_name(bot, name).map(|(_, p)| p));

    let target =
        select_retreat_destination(owner_pos, trusted_pos, bed_pos, dropoff_pos).or_else(|| {
            let bot_pos = bot.position().ok()?;
            let hostiles = perception::find_hostile_mobs(bot, bot_pos, 32.0);
            hostiles
                .first()
                .map(|h| fallback_flee_destination(bot_pos, h.position, 16.0))
        });

    // Announce once per retreat; the flag is cleared on recovery or when a new job starts.
    let first_entry = !std::mem::replace(&mut state.0.lock().retreating, true);
    tracing::warn!("Health low; retreating toward safe target {target:?}.");
    if first_entry {
        bot.chat("Health low! Retreating to safety.");
    }

    if let Some(dest) = target {
        let reached =
            movement::goto_goal_cancellable(bot, state, expected_gen, RadiusGoal::new(dest, 2.5))
                .await;
        if !reached && state.is_paused_or_cancelled(expected_gen) {
            return false;
        }
    }

    let mut ticks = bot.get_tick_broadcaster();
    for waited in 0..1200_u32 {
        if state.is_paused_or_cancelled(expected_gen) {
            return false;
        }
        // Fight back if something reaches us while we recover.
        defend_in_place(bot, state);
        if let Some(vitals) = perception::vital_status(bot) {
            if should_resume_after_retreat(vitals.health, recover_health) {
                state.0.lock().retreating = false;
                return true;
            }
            if vitals.food < 20 && equipment::has_food_in_inventory(bot) {
                let _ = maybe_eat(bot, state, expected_gen, true).await;
                if state.is_paused_or_cancelled(expected_gen) {
                    return false;
                }
            } else if waited >= 600 && vitals.food < 18 && !equipment::has_food_in_inventory(bot) {
                // No food and cannot naturally regenerate; avoid softlocking indefinitely.
                return false;
            }
        }
        match ticks.recv().await {
            Ok(()) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return false,
        }
    }

    let recovered = perception::vital_status(bot)
        .is_some_and(|v| should_resume_after_retreat(v.health, recover_health));
    if recovered {
        state.0.lock().retreating = false;
    }
    recovered
}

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
        if state.is_paused_or_cancelled(expected_gen) {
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
    if targets.is_empty() {
        // Only clear the walk direction if combat set it; otherwise this would
        // fight the pathfinder every tick while following/mining.
        if std::mem::take(&mut state.0.lock().combat_walking) {
            bot.walk(WalkDirection::None);
        }
        return false;
    }

    let nearby_threat_score: f64 = match bot.position() {
        Ok(bot_pos) => targets
            .iter()
            .map(|t| perception::threat_score(t.kind, bot_pos.distance_to(t.position)))
            .sum(),
        Err(_) => targets.iter().map(|t| t.score).sum(),
    };
    if let Some(vitals) = perception::vital_status(bot) {
        let has_food = equipment::has_food_in_inventory(bot);
        let has_totem = equipment::has_totem(bot);
        let cfg = state.0.lock().config.behavior.clone();
        if should_retreat(
            vitals.health,
            has_food,
            has_totem,
            nearby_threat_score,
            &cfg,
        ) {
            let _ = retreat_to_safety(bot, state, expected_gen, cfg.recover_health).await;
            return !state.is_paused_or_cancelled(expected_gen);
        }
    }

    let target = targets.into_iter().next().expect("checked non-empty");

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
                if state.is_paused_or_cancelled(expected_gen) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retreat_thresholds_factor_food_totem_and_threat() {
        let cfg = BehaviorConfig::default();

        // No nearby threat -> never retreat
        assert!(!should_retreat(2.0, false, false, 0.0, &cfg));

        // Normal threat with food and no totem: threshold = 8.0
        assert!(should_retreat(8.0, true, false, 0.5, &cfg));
        assert!(!should_retreat(9.0, true, false, 0.5, &cfg));

        // No food raises effective retreat threshold by 2.0 (to 10.0)
        assert!(should_retreat(10.0, false, false, 0.5, &cfg));
        assert!(!should_retreat(11.0, false, false, 0.5, &cfg));

        // Totem lowers effective retreat threshold by 2.0 (to 6.0)
        assert!(!should_retreat(7.5, true, true, 0.5, &cfg));
        assert!(should_retreat(6.0, true, true, 0.5, &cfg));

        // High threat (>= 1.5) raises threshold by 2.0
        assert!(should_retreat(10.0, true, false, 1.8, &cfg));

        // Disabled when threshold <= 0
        assert!(!should_retreat_with_thresholds(2.0, false, false, 2.0, 0.0));

        // Custom BehaviorConfig thresholds are honored directly
        let custom = BehaviorConfig {
            retreat_health: 12.0,
            recover_health: 18.0,
            ..BehaviorConfig::default()
        };
        assert!(should_retreat(11.5, true, false, 0.5, &custom));
        assert!(!should_retreat(12.5, true, false, 0.5, &custom));
        assert!(!should_resume_after_retreat(16.0, custom.recover_health));
        assert!(should_resume_after_retreat(18.0, custom.recover_health));
    }

    #[test]
    fn defend_in_place_skips_creepers_far_targets_and_cooldown() {
        assert!(should_defend_in_place(2.0, false, 1.0, 0.95));
        assert!(!should_defend_in_place(2.0, true, 1.0, 0.95));
        assert!(!should_defend_in_place(4.0, false, 1.0, 0.95));
        assert!(!should_defend_in_place(2.0, false, 0.5, 0.95));
    }

    #[test]
    fn resume_after_retreat_requires_recover_health() {
        assert!(!should_resume_after_retreat(8.0, 14.0));
        assert!(!should_resume_after_retreat(13.9, 14.0));
        assert!(should_resume_after_retreat(14.0, 14.0));
        assert!(should_resume_after_retreat(20.0, 14.0));
    }

    #[test]
    fn retreat_target_priority_is_owner_then_trusted_then_bed_then_dropoff() {
        let owner = Vec3::new(10.0, 64.0, 10.0);
        let trusted = Vec3::new(20.0, 64.0, 20.0);
        let bed = BlockPos::new(30, 64, 30);
        let dropoff = BlockPos::new(40, 64, 40);

        assert_eq!(
            select_retreat_destination(Some(owner), Some(trusted), Some(bed), Some(dropoff)),
            Some(owner)
        );
        assert_eq!(
            select_retreat_destination(None, Some(trusted), Some(bed), Some(dropoff)),
            Some(trusted)
        );
        assert_eq!(
            select_retreat_destination(None, None, Some(bed), Some(dropoff)),
            Some(bed.center())
        );
        assert_eq!(
            select_retreat_destination(None, None, None, Some(dropoff)),
            Some(dropoff.center())
        );
        assert_eq!(select_retreat_destination(None, None, None, None), None);

        let flee =
            fallback_flee_destination(Vec3::new(0.0, 64.0, 0.0), Vec3::new(3.0, 64.0, 4.0), 10.0);
        assert!(flee.x < 0.0 && flee.z < 0.0);
        assert!((flee.y - 64.0).abs() < 1e-6);
    }
}
