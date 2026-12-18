//! Tells natural trees apart from logs that belong to buildings (villages, player houses).

use azalea::{BlockPos, registry::builtin::BlockKind};

/// Horizontal/vertical half-size of the box searched for man-made blocks around a log.
const STRUCTURE_RADIUS: i32 = 2;
/// Leaves must appear within this horizontal distance of a trunk log...
const LEAF_RADIUS: i32 = 3;
/// ...and between 1 block below and this many blocks above it.
const LEAF_UP: i32 = 6;

/// Name fragments (from the `BlockKind` variant name) that mean a block was placed by a
/// player or generated as part of a structure.
const MAN_MADE_MARKERS: &[&str] = &[
    "Planks",
    "Stairs",
    "Slab",
    "Door",
    "Fence",
    "Wall",
    "Glass",
    "Pane",
    "Brick",
    "Cobblestone",
    "Torch",
    "Lantern",
    "Ladder",
    "Chest",
    "Barrel",
    "CraftingTable",
    "Furnace",
    "Smoker",
    "BlastFurnace",
    "Bookshelf",
    "Campfire",
    "Carpet",
    "Wool",
    "Sign",
    "Trapdoor",
    "Anvil",
    "Cauldron",
    "Lectern",
    "Loom",
    "Grindstone",
    "Composter",
    "Stonecutter",
    "SmithingTable",
    "FletchingTable",
    "CartographyTable",
    "BrewingStand",
    "FlowerPot",
    "Terracotta",
    "Concrete",
    "Hay",
    "Stripped",
];

fn block_name(kind: BlockKind) -> String {
    format!("{kind:?}")
}

/// A raw trunk log (any wood type), not stripped, not "wood"/"hyphae" (all-bark) blocks.
pub fn is_trunk_log_name(name: &str) -> bool {
    !name.starts_with("Stripped") && (name.ends_with("Log") || name.ends_with("Stem"))
}

fn is_man_made_name(name: &str) -> bool {
    name.ends_with("Bed") || MAN_MADE_MARKERS.iter().any(|m| name.contains(m))
}

fn is_leaves_name(name: &str) -> bool {
    name.ends_with("Leaves") || name.ends_with("WartBlock")
}

/// True if `pos` looks like part of a natural tree: it is a raw log, no man-made blocks
/// are nearby, and leaves are close by. Unloaded blocks count as "nothing".
pub fn is_natural_tree_log(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    pos: BlockPos,
) -> bool {
    let Some(kind) = get_block(pos) else {
        return false;
    };
    if !is_trunk_log_name(&block_name(kind)) {
        return false;
    }

    let r = STRUCTURE_RADIUS;
    for dx in -r..=r {
        for dy in -r..=r {
            for dz in -r..=r {
                if let Some(k) = get_block(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz))
                    && is_man_made_name(&block_name(k))
                {
                    return false;
                }
            }
        }
    }

    for dx in -LEAF_RADIUS..=LEAF_RADIUS {
        for dz in -LEAF_RADIUS..=LEAF_RADIUS {
            for dy in -1..=LEAF_UP {
                if let Some(k) = get_block(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz))
                    && is_leaves_name(&block_name(k))
                {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn world(blocks: &[((i32, i32, i32), BlockKind)]) -> impl Fn(BlockPos) -> Option<BlockKind> {
        let map: HashMap<(i32, i32, i32), BlockKind> = blocks.iter().copied().collect();
        move |p| Some(*map.get(&(p.x, p.y, p.z)).unwrap_or(&BlockKind::Air))
    }

    #[test]
    fn trunk_names() {
        assert!(is_trunk_log_name("OakLog"));
        assert!(is_trunk_log_name("CrimsonStem"));
        assert!(!is_trunk_log_name("StrippedOakLog"));
        assert!(!is_trunk_log_name("OakWood"));
        assert!(!is_trunk_log_name("OakPlanks"));
    }

    #[test]
    fn tree_with_leaves_is_natural() {
        let w = world(&[
            ((0, 64, 0), BlockKind::OakLog),
            ((0, 65, 0), BlockKind::OakLog),
            ((0, 66, 0), BlockKind::OakLog),
            ((1, 66, 0), BlockKind::OakLeaves),
        ]);
        assert!(is_natural_tree_log(&w, BlockPos::new(0, 64, 0)));
        assert!(is_natural_tree_log(&w, BlockPos::new(0, 66, 0)));
    }

    #[test]
    fn house_log_without_leaves_is_rejected() {
        let w = world(&[
            ((0, 64, 0), BlockKind::OakLog),
            ((1, 64, 0), BlockKind::OakPlanks),
        ]);
        assert!(!is_natural_tree_log(&w, BlockPos::new(0, 64, 0)));
    }

    #[test]
    fn tree_next_to_building_is_rejected() {
        let w = world(&[
            ((0, 64, 0), BlockKind::OakLog),
            ((0, 66, 0), BlockKind::OakLeaves),
            ((2, 65, 0), BlockKind::Cobblestone),
        ]);
        assert!(!is_natural_tree_log(&w, BlockPos::new(0, 64, 0)));
    }

    #[test]
    fn stripped_and_non_logs_are_rejected() {
        let w = world(&[
            ((0, 64, 0), BlockKind::StrippedOakLog),
            ((0, 66, 0), BlockKind::OakLeaves),
        ]);
        assert!(!is_natural_tree_log(&w, BlockPos::new(0, 64, 0)));
        assert!(!is_natural_tree_log(&w, BlockPos::new(5, 64, 5)));
    }
}
