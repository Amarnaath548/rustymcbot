use std::path::Path;

use azalea::{
    BlockPos, Client, Vec3,
    pathfinder::goals::RadiusGoal,
    registry::builtin::{BlockKind, ItemKind},
};
use serde::Deserialize;

use crate::{
    commands::{BuildSpec, parse_block_kind},
    equipment, movement,
    state::State,
};

const MAX_BLUEPRINT_BLOCKS: usize = 4096;

#[derive(Debug, Deserialize)]
pub struct BlueprintEntry {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub block: String,
}

pub fn is_replaceable(kind: BlockKind) -> bool {
    matches!(
        kind,
        BlockKind::Air
            | BlockKind::CaveAir
            | BlockKind::VoidAir
            | BlockKind::Water
            | BlockKind::ShortGrass
            | BlockKind::TallGrass
            | BlockKind::Fern
            | BlockKind::Snow
            | BlockKind::Vine
    )
}

pub fn generate_placements(
    spec: &BuildSpec,
    bot_block: BlockPos,
) -> eyre::Result<Vec<(BlockPos, BlockKind, ItemKind)>> {
    let mut raw: Vec<(BlockPos, BlockKind)> = Vec::new();
    match spec {
        BuildSpec::Single { pos, block } => {
            raw.push((*pos, *block));
        }
        BuildSpec::Pillar { block, height } => {
            let base = bot_block.east(2);
            for dy in 0..*height {
                raw.push((base.up(dy), *block));
            }
        }
        BuildSpec::Wall {
            block,
            width,
            height,
        } => {
            let base = bot_block.east(2);
            for dy in 0..*height {
                for dz in 0..*width {
                    raw.push((base.up(dy).south(dz), *block));
                }
            }
        }
        BuildSpec::Floor {
            block,
            width,
            depth,
        } => {
            let base = bot_block.east(2).down(1);
            for dx in 0..*width {
                for dz in 0..*depth {
                    raw.push((base.east(dx).south(dz), *block));
                }
            }
        }
        BuildSpec::Shelter { block } => {
            // 5x5 shelter, 3 high walls + roof, doorway on west face
            let center = bot_block.east(4);
            for dy in 0..3 {
                for dx in -2..=2 {
                    for dz in -2..=2 {
                        let is_perimeter = dx == -2 || dx == 2 || dz == -2 || dz == 2;
                        if !is_perimeter {
                            continue;
                        }
                        if dx == -2 && dz == 0 && dy < 2 {
                            // 1x2 doorway
                            continue;
                        }
                        raw.push((
                            BlockPos::new(center.x + dx, center.y + dy, center.z + dz),
                            *block,
                        ));
                    }
                }
            }
            for dx in -2..=2 {
                for dz in -2..=2 {
                    raw.push((
                        BlockPos::new(center.x + dx, center.y + 3, center.z + dz),
                        *block,
                    ));
                }
            }
        }
        BuildSpec::BlueprintFile { path } => {
            raw = load_blueprint_file(path, bot_block.east(2))?;
        }
    }

    // Bottom-up deterministic ordering for neighbor support
    raw.sort_by_key(|(pos, _)| (pos.y, pos.x, pos.z));

    let mut out = Vec::with_capacity(raw.len());
    for (pos, block) in raw {
        let item = equipment::block_to_item_kind(block)
            .ok_or_else(|| eyre::eyre!("No matching inventory ItemKind for block {block:?}"))?;
        out.push((pos, block, item));
    }
    Ok(out)
}

pub fn load_blueprint_file(
    path: &Path,
    anchor: BlockPos,
) -> eyre::Result<Vec<(BlockPos, BlockKind)>> {
    let text = std::fs::read_to_string(path)?;
    let entries: Vec<BlueprintEntry> = serde_json::from_str(&text)?;
    if entries.len() > MAX_BLUEPRINT_BLOCKS {
        eyre::bail!(
            "Blueprint has {} blocks (max {MAX_BLUEPRINT_BLOCKS})",
            entries.len()
        );
    }
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let block = parse_block_kind(&entry.block).map_err(|e| eyre::eyre!(e))?;
        out.push((
            BlockPos::new(anchor.x + entry.x, anchor.y + entry.y, anchor.z + entry.z),
            block,
        ));
    }
    Ok(out)
}

pub fn find_support_face(bot: &Client, target: BlockPos) -> Option<(BlockPos, Vec3)> {
    let world = bot.world().ok()?;
    let w = world.read();
    let candidates = [
        (target.down(1), Vec3::new(0.0, 0.5, 0.0)),
        (target.north(1), Vec3::new(0.0, 0.0, 0.5)),
        (target.south(1), Vec3::new(0.0, 0.0, -0.5)),
        (target.west(1), Vec3::new(0.5, 0.0, 0.0)),
        (target.east(1), Vec3::new(-0.5, 0.0, 0.0)),
        (target.up(1), Vec3::new(0.0, -0.5, 0.0)),
    ];
    for (neighbor, offset) in candidates {
        if let Some(state) = w.get_block_state(neighbor) {
            let kind = state.to_trait().as_block_kind();
            if !is_replaceable(kind) && !matches!(kind, BlockKind::Lava) {
                let c = neighbor.center();
                return Some((
                    neighbor,
                    Vec3::new(c.x + offset.x, c.y + offset.y, c.z + offset.z),
                ));
            }
        }
    }
    None
}

pub async fn place_block_at(
    bot: &Client,
    state: &State,
    expected_gen: u64,
    target: BlockPos,
    block_kind: BlockKind,
    item_kind: ItemKind,
) -> bool {
    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }

    if let Ok(world) = bot.world()
        && let Some(existing) = world.read().get_block_state(target)
    {
        let existing_kind = existing.to_trait().as_block_kind();
        if existing_kind == block_kind {
            return true;
        }
        if !is_replaceable(existing_kind) {
            return false;
        }
    }

    if !movement::is_target_safe(bot, target) {
        return false;
    }

    let Some((support_pos, face_vec)) = find_support_face(bot, target) else {
        return false;
    };

    // Move near target without standing inside the target block itself
    if let Ok(bot_vec) = bot.position() {
        let bot_block: BlockPos = bot_vec.into();
        if bot_block == target || bot_block.up(1) == target {
            let escape = target.west(2);
            let _ = movement::goto_goal_cancellable(
                bot,
                state,
                expected_gen,
                RadiusGoal::new(escape.center(), 1.5),
            )
            .await;
        }
    }

    if !movement::goto_goal_cancellable(
        bot,
        state,
        expected_gen,
        RadiusGoal::new(support_pos.center(), 3.8),
    )
    .await
    {
        return false;
    }

    if !equipment::select_item_in_hotbar(bot, item_kind).await {
        return false;
    }
    if state.is_paused_or_cancelled(expected_gen) {
        return false;
    }

    let _ = bot.set_crouching(true);
    bot.look_at(face_vec);
    bot.block_interact(support_pos);

    let mut ticks = bot.get_tick_broadcaster();
    let _ = ticks.recv().await;
    let _ = ticks.recv().await;
    let _ = bot.set_crouching(false);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wall_and_shelter_are_bottom_up() {
        let wall = generate_placements(
            &BuildSpec::Wall {
                block: BlockKind::Cobblestone,
                width: 3,
                height: 2,
            },
            BlockPos::new(0, 64, 0),
        )
        .unwrap();
        assert_eq!(wall.len(), 6);
        assert!(wall[0].0.y <= wall[5].0.y);

        let shelter = generate_placements(
            &BuildSpec::Shelter {
                block: BlockKind::OakPlanks,
            },
            BlockPos::new(0, 64, 0),
        )
        .unwrap();
        assert!(!shelter.is_empty());
        assert!(shelter.windows(2).all(|w| w[0].0.y <= w[1].0.y));
    }

    #[test]
    fn shelter_placements_on_flat_ground_pass_target_safety() {
        let shelter = generate_placements(
            &BuildSpec::Shelter {
                block: BlockKind::Cobblestone,
            },
            BlockPos::new(0, 64, 0),
        )
        .unwrap();
        let flat_lookup = |p: BlockPos| {
            if p.y <= 63 {
                Some(BlockKind::GrassBlock)
            } else {
                Some(BlockKind::Air)
            }
        };
        assert!(
            shelter
                .iter()
                .all(|&(pos, _, _)| movement::is_target_safe_at(flat_lookup, pos))
        );

        // Placement over a 4-block pit or next to lava is rejected by target safety
        let lava_lookup = |p: BlockPos| {
            if p == BlockPos::new(2, 64, 0) {
                Some(BlockKind::Lava)
            } else {
                flat_lookup(p)
            }
        };
        assert!(!movement::is_target_safe_at(
            lava_lookup,
            BlockPos::new(1, 64, 0)
        ));
    }
}
