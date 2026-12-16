use azalea::{
    Client, Vec3,
    ecs::{entity::Entity, query::With, world::World},
    entity::{
        Dead, EntityKindComponent, Position,
        dimensions::EntityDimensions,
        metadata::{
            AbstractMonster, CustomName, Ghast, Health, MagmaCube, Owneruuid, Phantom, Player,
            Slime, SulfurCube, Tame, Tamed, TrustedId0, TrustedId1,
        },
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
    let health = bot.component::<Health>().map(|h| **h).unwrap_or(20.0);
    let hunger = bot.hunger().ok()?;
    Some(VitalStatus {
        health,
        food: hunger.food,
        saturation: hunger.saturation,
        position,
    })
}

pub fn is_hostile_kind(kind: EntityKind) -> bool {
    // Exclude neutral-until-provoked mobs, boss-like Warden, villagers/traders, and golems.
    !matches!(
        kind,
        EntityKind::Enderman
            | EntityKind::ZombifiedPiglin
            | EntityKind::Piglin
            | EntityKind::Warden
            | EntityKind::Villager
            | EntityKind::WanderingTrader
            | EntityKind::IronGolem
    )
}

pub fn is_protected_entity_metadata(has_custom_name: bool, is_tame: bool, has_owner: bool) -> bool {
    has_custom_name || is_tame || has_owner
}

pub fn should_target_entity(
    kind: EntityKind,
    dead: bool,
    health: Option<f32>,
    has_custom_name: bool,
    is_tame: bool,
    has_owner: bool,
) -> bool {
    if dead || health.is_some_and(|h| h <= 0.0) {
        return false;
    }
    if !is_hostile_kind(kind) {
        return false;
    }
    !is_protected_entity_metadata(has_custom_name, is_tame, has_owner)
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

type HostileQueryItem<'a> = (
    Entity,
    &'a EntityKindComponent,
    &'a Position,
    Option<&'a EntityDimensions>,
    Option<&'a Health>,
    Option<&'a Dead>,
    Option<&'a CustomName>,
    Option<&'a Tame>,
    Option<&'a Owneruuid>,
    Option<&'a Tamed>,
    Option<&'a TrustedId0>,
    Option<&'a TrustedId1>,
);

#[allow(clippy::too_many_arguments)]
fn try_push_hostile_target(
    targets: &mut Vec<HostileTarget>,
    origin: Vec3,
    max_dist: f64,
    default_eye_height: f64,
    entity: Entity,
    kind: EntityKind,
    pos: Vec3,
    dims: Option<&EntityDimensions>,
    health: Option<&Health>,
    dead: Option<&Dead>,
    custom_name: Option<&CustomName>,
    tame: Option<&Tame>,
    owner: Option<&Owneruuid>,
    tamed: Option<&Tamed>,
    trusted0: Option<&TrustedId0>,
    trusted1: Option<&TrustedId1>,
) {
    let has_custom_name = custom_name.is_some_and(|c| c.0.is_some());
    let is_tame = tame.is_some_and(|t| t.0) || tamed.is_some_and(|t| t.0);
    let has_owner = owner.is_some_and(|o| o.0.is_some())
        || trusted0.is_some_and(|t| t.0.is_some())
        || trusted1.is_some_and(|t| t.0.is_some());

    if !should_target_entity(
        kind,
        dead.is_some(),
        health.map(|h| **h),
        has_custom_name,
        is_tame,
        has_owner,
    ) {
        return;
    }

    let dist = origin.distance_to(pos);
    if dist <= max_dist {
        let eye_h = dims.map_or(default_eye_height, |d| d.eye_height as f64 * 0.75);
        targets.push(HostileTarget {
            entity,
            kind,
            position: pos,
            eye_position: Vec3::new(pos.x, pos.y + eye_h, pos.z),
            distance: dist,
            is_creeper: kind == EntityKind::Creeper,
            score: threat_score(kind, dist),
        });
    }
}

pub fn find_hostile_mobs(bot: &Client, origin: Vec3, max_dist: f64) -> Vec<HostileTarget> {
    let mut ecs = bot.ecs.write();
    find_hostile_mobs_in_ecs(&mut ecs, origin, max_dist)
}

pub fn find_hostile_mobs_in_ecs(
    ecs: &mut World,
    origin: Vec3,
    max_dist: f64,
) -> Vec<HostileTarget> {
    let mut targets = Vec::new();

    // Query AbstractMonster + cube/flying hostiles using ECS
    let mut monster_query = ecs.query_filtered::<HostileQueryItem, With<AbstractMonster>>();

    for (entity, kind, pos, dims, health, dead, custom_name, tame, owner, tamed, t0, t1) in
        monster_query.iter(ecs)
    {
        try_push_hostile_target(
            &mut targets,
            origin,
            max_dist,
            1.4,
            entity,
            **kind,
            **pos,
            dims,
            health,
            dead,
            custom_name,
            tame,
            owner,
            tamed,
            t0,
            t1,
        );
    }

    // Also include non-AbstractMonster hostiles (Slime, MagmaCube, Phantom, Ghast, SulfurCube)
    let mut other_query = ecs.query_filtered::<HostileQueryItem, (
        azalea::ecs::query::Or<(
            With<Slime>,
            With<MagmaCube>,
            With<Phantom>,
            With<Ghast>,
            With<SulfurCube>,
        )>,
    )>();

    for (entity, kind, pos, dims, health, dead, custom_name, tame, owner, tamed, t0, t1) in
        other_query.iter(ecs)
    {
        try_push_hostile_target(
            &mut targets,
            origin,
            max_dist,
            0.6,
            entity,
            **kind,
            **pos,
            dims,
            health,
            dead,
            custom_name,
            tame,
            owner,
            tamed,
            t0,
            t1,
        );
    }

    targets.sort_by(|a, b| b.score.total_cmp(&a.score));
    targets
}

#[cfg(test)]
mod tests {
    use azalea::{FormattedText, core::entity_id::MinecraftEntityId};

    use super::*;

    #[test]
    fn hostile_classification_and_scoring() {
        assert!(is_hostile_kind(EntityKind::Zombie));
        assert!(is_hostile_kind(EntityKind::ZombieVillager));
        assert!(is_hostile_kind(EntityKind::Creeper));
        assert!(!is_hostile_kind(EntityKind::Enderman));
        assert!(!is_hostile_kind(EntityKind::Warden));
        assert!(!is_hostile_kind(EntityKind::Villager));
        assert!(!is_hostile_kind(EntityKind::WanderingTrader));
        assert!(!is_hostile_kind(EntityKind::IronGolem));
        assert!(threat_score(EntityKind::Creeper, 3.0) > threat_score(EntityKind::Zombie, 3.0));
        assert!(threat_score(EntityKind::Zombie, 2.0) > threat_score(EntityKind::Zombie, 10.0));
    }

    #[test]
    fn deny_list_excludes_named_tamed_and_owned_entities() {
        assert!(should_target_entity(
            EntityKind::Zombie,
            false,
            Some(20.0),
            false,
            false,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::Zombie,
            true,
            Some(20.0),
            false,
            false,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::Zombie,
            false,
            Some(0.0),
            false,
            false,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::Zombie,
            false,
            Some(20.0),
            true,
            false,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::Zombie,
            false,
            Some(20.0),
            false,
            true,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::Zombie,
            false,
            Some(20.0),
            false,
            false,
            true
        ));
        assert!(!should_target_entity(
            EntityKind::Villager,
            false,
            Some(20.0),
            false,
            false,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::WanderingTrader,
            false,
            Some(20.0),
            false,
            false,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::IronGolem,
            false,
            Some(20.0),
            false,
            false,
            false
        ));
        assert!(!should_target_entity(
            EntityKind::Warden,
            false,
            Some(20.0),
            false,
            false,
            false
        ));
    }

    #[test]
    fn ecs_hostile_query_respects_deny_list_and_metadata() {
        let mut world = World::new();
        let origin = Vec3::ZERO;

        // Valid zombie
        let valid_zombie = world
            .spawn((
                MinecraftEntityId(1),
                EntityKindComponent(EntityKind::Zombie),
                Position::new(Vec3::new(3.0, 0.0, 0.0)),
                Health(20.0),
                AbstractMonster,
                CustomName(None),
            ))
            .id();

        // Named zombie -> excluded
        world.spawn((
            MinecraftEntityId(2),
            EntityKindComponent(EntityKind::Zombie),
            Position::new(Vec3::new(2.0, 0.0, 0.0)),
            Health(20.0),
            AbstractMonster,
            CustomName(Some(Box::new(FormattedText::from("Bob")))),
        ));

        // Tamed/owned mob (even if somehow marked AbstractMonster) -> excluded
        world.spawn((
            MinecraftEntityId(3),
            EntityKindComponent(EntityKind::Zombie),
            Position::new(Vec3::new(2.0, 0.0, 0.0)),
            Health(20.0),
            AbstractMonster,
            Tame(true),
            Owneruuid(Some(Default::default())),
        ));

        // Horse-style tamed mob -> excluded
        world.spawn((
            MinecraftEntityId(4),
            EntityKindComponent(EntityKind::Zombie),
            Position::new(Vec3::new(2.0, 0.0, 0.0)),
            Health(20.0),
            AbstractMonster,
            Tamed(true),
        ));

        // Warden -> excluded
        world.spawn((
            MinecraftEntityId(5),
            EntityKindComponent(EntityKind::Warden),
            Position::new(Vec3::new(2.0, 0.0, 0.0)),
            Health(500.0),
            AbstractMonster,
        ));

        // Villager, WanderingTrader, IronGolem -> excluded
        world.spawn((
            MinecraftEntityId(6),
            EntityKindComponent(EntityKind::Villager),
            Position::new(Vec3::new(2.0, 0.0, 0.0)),
            Health(20.0),
            AbstractMonster,
        ));
        world.spawn((
            MinecraftEntityId(7),
            EntityKindComponent(EntityKind::WanderingTrader),
            Position::new(Vec3::new(2.0, 0.0, 0.0)),
            Health(20.0),
            AbstractMonster,
        ));
        world.spawn((
            MinecraftEntityId(8),
            EntityKindComponent(EntityKind::IronGolem),
            Position::new(Vec3::new(2.0, 0.0, 0.0)),
            Health(100.0),
            AbstractMonster,
        ));

        // Named Phantom -> excluded; unnamed Phantom -> included
        world.spawn((
            MinecraftEntityId(9),
            EntityKindComponent(EntityKind::Phantom),
            Position::new(Vec3::new(4.0, 0.0, 0.0)),
            Health(20.0),
            Phantom,
            CustomName(Some(Box::new(FormattedText::from("Pet")))),
        ));
        let valid_phantom = world
            .spawn((
                MinecraftEntityId(10),
                EntityKindComponent(EntityKind::Phantom),
                Position::new(Vec3::new(5.0, 0.0, 0.0)),
                Health(20.0),
                Phantom,
            ))
            .id();

        let found = find_hostile_mobs_in_ecs(&mut world, origin, 16.0);
        let found_ids: Vec<Entity> = found.iter().map(|t| t.entity).collect();
        assert_eq!(found_ids.len(), 2);
        assert!(found_ids.contains(&valid_zombie));
        assert!(found_ids.contains(&valid_phantom));
    }
}
