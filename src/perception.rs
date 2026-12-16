use azalea::{
    Client, Vec3,
    ecs::{entity::Entity, query::With},
    entity::{
        Dead, EntityKindComponent, Position,
        dimensions::EntityDimensions,
        metadata::{AbstractMonster, Ghast, Health, MagmaCube, Phantom, Player, Slime, SulfurCube},
    },
    player::GameProfileComponent,
    registry::builtin::EntityKind,
};

#[derive(Debug, Clone)]
pub struct HostileTarget {
    pub entity: Entity,
    pub kind: EntityKind,
    pub position: Vec3,
    pub eye_position: Vec3,
    pub distance: f64,
    pub is_creeper: bool,
    pub score: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct VitalStatus {
    pub health: f32,
    pub food: u32,
    pub saturation: f32,
    pub position: Vec3,
}

pub fn find_player_by_name(bot: &Client, username: &str) -> Option<(Entity, Vec3)> {
    let target_lower = username.to_ascii_lowercase();
    if let Ok(ids) = bot.nearest_entity_ids_by::<&GameProfileComponent, With<Player>>(
        |profile: &GameProfileComponent| profile.name.to_ascii_lowercase() == target_lower,
    ) {
        for entity in ids {
            if entity != bot.entity
                && let Ok(pos) = bot.entity_component::<Position>(entity)
            {
                return Some((entity, **pos));
            }
        }
    }

    // Fallback via tab_list UUID lookup
    if let Ok(tab_list) = bot.tab_list() {
        for player in tab_list.values() {
            if player.profile.name.to_ascii_lowercase() == target_lower
                && let Some(entity) = bot.entity_id_by_uuid(player.profile.uuid)
                && entity != bot.entity
                && let Ok(pos) = bot.entity_component::<Position>(entity)
            {
                return Some((entity, **pos));
            }
        }
    }

    None
}

pub fn vital_status(bot: &Client) -> Option<VitalStatus> {
    let position = bot.position().ok()?;
    let health = bot
        .component::<Health>()
        .map(|h| **h)
        .unwrap_or(20.0);
    let hunger = bot.hunger().ok()?;
    Some(VitalStatus {
        health,
        food: hunger.food,
        saturation: hunger.saturation,
        position,
    })
}

pub fn is_hostile_kind(kind: EntityKind) -> bool {
    // Exclude neutral-until-provoked Enderman/Piglin/ZombifiedPiglin and Warden
    !matches!(
        kind,
        EntityKind::Enderman
            | EntityKind::ZombifiedPiglin
            | EntityKind::Piglin
            | EntityKind::Warden
    )
}

pub fn threat_score(kind: EntityKind, distance: f64) -> f64 {
    let base_priority = match kind {
        EntityKind::Creeper => 2.5,
        EntityKind::Skeleton | EntityKind::Bogged | EntityKind::Stray | EntityKind::Parched => 1.8,
        EntityKind::Witch | EntityKind::Pillager | EntityKind::Breeze => 1.7,
        EntityKind::Phantom | EntityKind::Ghast => 1.4,
        _ => 1.0,
    };
    base_priority / (distance + 0.5)
}

pub fn find_hostile_mobs(bot: &Client, origin: Vec3, max_dist: f64) -> Vec<HostileTarget> {
    let mut targets = Vec::new();

    // Query AbstractMonster + cube/flying hostiles using ECS
    let mut ecs = bot.ecs.write();
    let mut monster_query = ecs.query_filtered::<(
        Entity,
        &EntityKindComponent,
        &Position,
        Option<&EntityDimensions>,
        Option<&Health>,
        Option<&Dead>,
    ), With<AbstractMonster>>();

    for (entity, kind, pos, dims, health, dead) in monster_query.iter(&ecs) {
        if dead.is_some() || health.is_some_and(|h| **h <= 0.0) {
            continue;
        }
        let kind = **kind;
        if !is_hostile_kind(kind) {
            continue;
        }
        let dist = origin.distance_to(**pos);
        if dist <= max_dist {
            let eye_h = dims.map_or(1.4, |d| d.eye_height as f64 * 0.75);
            targets.push(HostileTarget {
                entity,
                kind,
                position: **pos,
                eye_position: Vec3::new(pos.x, pos.y + eye_h, pos.z),
                distance: dist,
                is_creeper: kind == EntityKind::Creeper,
                score: threat_score(kind, dist),
            });
        }
    }

    // Also include non-AbstractMonster hostiles (Slime, MagmaCube, Phantom, Ghast, SulfurCube)
    let mut other_query = ecs.query_filtered::<(
        Entity,
        &EntityKindComponent,
        &Position,
        Option<&EntityDimensions>,
        Option<&Health>,
        Option<&Dead>,
    ), (
        azalea::ecs::query::Or<(
            With<Slime>,
            With<MagmaCube>,
            With<Phantom>,
            With<Ghast>,
            With<SulfurCube>,
        )>,
    )>();

    for (entity, kind, pos, dims, health, dead) in other_query.iter(&ecs) {
        if dead.is_some() || health.is_some_and(|h| **h <= 0.0) {
            continue;
        }
        let dist = origin.distance_to(**pos);
        if dist <= max_dist {
            let eye_h = dims.map_or(0.6, |d| d.eye_height as f64 * 0.75);
            let kind = **kind;
            targets.push(HostileTarget {
                entity,
                kind,
                position: **pos,
                eye_position: Vec3::new(pos.x, pos.y + eye_h, pos.z),
                distance: dist,
                is_creeper: false,
                score: threat_score(kind, dist),
            });
        }
    }

    targets.sort_by(|a, b| b.score.total_cmp(&a.score));
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_classification_and_scoring() {
        assert!(is_hostile_kind(EntityKind::Zombie));
        assert!(is_hostile_kind(EntityKind::Creeper));
        assert!(!is_hostile_kind(EntityKind::Enderman));
        assert!(!is_hostile_kind(EntityKind::Warden));
        assert!(
            threat_score(EntityKind::Creeper, 3.0) > threat_score(EntityKind::Zombie, 3.0)
        );
        assert!(
            threat_score(EntityKind::Zombie, 2.0) > threat_score(EntityKind::Zombie, 10.0)
        );
    }
}
