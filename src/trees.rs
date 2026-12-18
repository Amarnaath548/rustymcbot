//! Tells natural trees apart from logs that belong to buildings (villages, player houses).

use std::collections::{HashMap, HashSet, VecDeque};

use azalea::{
    BlockPos, Vec3,
    registry::builtin::{BlockKind, ItemKind},
};

/// Horizontal/vertical half-size of the box searched for man-made blocks around a log.
const STRUCTURE_RADIUS: i32 = 2;
/// Leaves must appear within this horizontal distance of a trunk log...
const LEAF_RADIUS: i32 = 3;
/// ...and between 1 block below and this many blocks above it.
const LEAF_UP: i32 = 6;
/// Maximum horizontal reach from seed log when grouping a single tree's logs.
const MAX_TREE_HORIZ_RADIUS: i32 = 7;
/// Maximum vertical search above seed log (tall spruce/jungle trees reach ~30 blocks).
const MAX_TREE_UP: i32 = 36;
const MAX_TREE_DOWN: i32 = 8;
const MAX_TREE_LOGS: usize = 256;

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

pub fn is_trunk_log_kind(kind: BlockKind) -> bool {
    is_trunk_log_name(&block_name(kind))
}

fn is_man_made_name(name: &str) -> bool {
    name.ends_with("Bed") || MAN_MADE_MARKERS.iter().any(|m| name.contains(m))
}

fn is_leaves_name(name: &str) -> bool {
    name.ends_with("Leaves") || name.ends_with("WartBlock")
}

pub fn is_leaves_kind(kind: BlockKind) -> bool {
    is_leaves_name(&block_name(kind))
}

fn has_nearby_man_made(get_block: &impl Fn(BlockPos) -> Option<BlockKind>, pos: BlockPos) -> bool {
    let r = STRUCTURE_RADIUS;
    for dx in -r..=r {
        for dy in -r..=r {
            for dz in -r..=r {
                if let Some(k) = get_block(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz))
                    && is_man_made_name(&block_name(k))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn has_nearby_leaves(get_block: &impl Fn(BlockPos) -> Option<BlockKind>, pos: BlockPos) -> bool {
    for dx in -LEAF_RADIUS..=LEAF_RADIUS {
        for dz in -LEAF_RADIUS..=LEAF_RADIUS {
            for dy in -1..=LEAF_UP {
                if let Some(k) = get_block(BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz))
                    && is_leaves_kind(k)
                {
                    return true;
                }
            }
        }
    }
    false
}

/// True if `pos` looks like part of a natural tree: it is a raw log, no man-made blocks
/// are nearby, and leaves are close by. Unloaded blocks count as "nothing".
#[cfg(test)]
pub fn is_natural_tree_log(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    pos: BlockPos,
) -> bool {
    let Some(kind) = get_block(pos) else {
        return false;
    };
    if !is_trunk_log_kind(kind) {
        return false;
    }
    !has_nearby_man_made(&get_block, pos) && has_nearby_leaves(&get_block, pos)
}

/// Collects all 26-connected trunk logs of the same `BlockKind` belonging to the tree at `seed`.
pub fn collect_tree_logs(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    seed: BlockPos,
) -> Vec<BlockPos> {
    let Some(seed_kind) = get_block(seed) else {
        return Vec::new();
    };
    if !is_trunk_log_kind(seed_kind) {
        return Vec::new();
    }

    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    let mut out = Vec::new();
    visited.insert(seed);
    queue.push_back(seed);

    while let Some(pos) = queue.pop_front() {
        out.push(pos);
        if out.len() >= MAX_TREE_LOGS {
            break;
        }
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    let next = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                    if (next.x - seed.x).abs() > MAX_TREE_HORIZ_RADIUS
                        || (next.z - seed.z).abs() > MAX_TREE_HORIZ_RADIUS
                        || next.y - seed.y > MAX_TREE_UP
                        || seed.y - next.y > MAX_TREE_DOWN
                    {
                        continue;
                    }
                    if visited.contains(&next) {
                        continue;
                    }
                    if get_block(next) == Some(seed_kind) {
                        visited.insert(next);
                        queue.push_back(next);
                    }
                }
            }
        }
    }
    out
}

/// True if a connected log cluster looks like a natural tree rather than a building:
/// none of its logs have man-made blocks nearby, and at least one log has leaves nearby.
/// Checking the cluster allows tall spruce/jungle base logs (whose canopy starts > 6 blocks up)
/// to be recognized as natural.
pub fn is_natural_tree_cluster(
    get_block: impl Fn(BlockPos) -> Option<BlockKind>,
    logs: &[BlockPos],
) -> bool {
    if logs.is_empty() {
        return false;
    }
    let mut found_leaves = false;
    for &pos in logs {
        let Some(kind) = get_block(pos) else {
            return false;
        };
        if !is_trunk_log_kind(kind) || has_nearby_man_made(&get_block, pos) {
            return false;
        }
        if !found_leaves && has_nearby_leaves(&get_block, pos) {
            found_leaves = true;
        }
    }
    found_leaves
}

/// Picks the trunk base position at the lowest Y of the tree, preferring the column with
/// the most vertical logs (for 2x2 trunks / branchy trees) and breaking ties by closeness to `bot_pos`.
pub fn choose_trunk_base(logs: &[BlockPos], bot_pos: Vec3) -> Option<BlockPos> {
    let min_y = logs.iter().map(|p| p.y).min()?;
    let mut col_counts: HashMap<(i32, i32), usize> = HashMap::new();
    for p in logs {
        *col_counts.entry((p.x, p.z)).or_insert(0) += 1;
    }
    logs.iter()
        .filter(|p| p.y == min_y)
        .copied()
        .max_by(|a, b| {
            let ca = col_counts.get(&(a.x, a.z)).copied().unwrap_or(0);
            let cb = col_counts.get(&(b.x, b.z)).copied().unwrap_or(0);
            ca.cmp(&cb).then_with(|| {
                let da = a.center().distance_to(bot_pos);
                let db = b.center().distance_to(bot_pos);
                db.total_cmp(&da)
            })
        })
}

/// Sorts tree logs bottom-up (`y` ascending) and closest horizontally to `(stand_x, stand_z)` first.
pub fn sort_logs_bottom_up(logs: &mut [BlockPos], stand_x: i32, stand_z: i32) {
    logs.sort_by_key(|p| {
        let dx = i64::from(p.x - stand_x);
        let dz = i64::from(p.z - stand_z);
        (p.y, dx * dx + dz * dz, p.x, p.z)
    });
}

pub fn sapling_for_log(kind: BlockKind) -> Option<ItemKind> {
    match kind {
        BlockKind::OakLog => Some(ItemKind::OakSapling),
        BlockKind::SpruceLog => Some(ItemKind::SpruceSapling),
        BlockKind::BirchLog => Some(ItemKind::BirchSapling),
        BlockKind::JungleLog => Some(ItemKind::JungleSapling),
        BlockKind::AcaciaLog => Some(ItemKind::AcaciaSapling),
        BlockKind::DarkOakLog => Some(ItemKind::DarkOakSapling),
        BlockKind::CherryLog => Some(ItemKind::CherrySapling),
        _ => None,
    }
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

    #[test]
    fn tall_spruce_cluster_with_high_leaves_is_natural() {
        let mut blocks = Vec::new();
        for y in 64..=78 {
            blocks.push(((0, y, 0), BlockKind::SpruceLog));
        }
        // Lowest leaves start 12 blocks above base (beyond single-log LEAF_UP=6)
        blocks.push(((1, 76, 0), BlockKind::SpruceLeaves));
        let w = world(&blocks);

        assert!(!is_natural_tree_log(&w, BlockPos::new(0, 64, 0)));
        let cluster = collect_tree_logs(&w, BlockPos::new(0, 64, 0));
        assert_eq!(cluster.len(), 15);
        assert!(is_natural_tree_cluster(&w, &cluster));

        let base = choose_trunk_base(&cluster, Vec3::new(3.0, 64.0, 0.0));
        assert_eq!(base, Some(BlockPos::new(0, 64, 0)));
    }

    #[test]
    fn collect_tree_logs_includes_diagonal_branches_and_sorts_bottom_up() {
        let w = world(&[
            ((0, 64, 0), BlockKind::OakLog),
            ((0, 65, 0), BlockKind::OakLog),
            ((0, 66, 0), BlockKind::OakLog),
            ((1, 67, 0), BlockKind::OakLog),
            ((2, 68, 0), BlockKind::OakLog),
            ((2, 69, 0), BlockKind::OakLeaves),
            // Separate nearby birch tree should not merge
            ((1, 64, 1), BlockKind::BirchLog),
        ]);
        let mut cluster = collect_tree_logs(&w, BlockPos::new(0, 66, 0));
        assert_eq!(cluster.len(), 5);
        assert!(is_natural_tree_cluster(&w, &cluster));

        sort_logs_bottom_up(&mut cluster, 0, 0);
        assert_eq!(cluster[0], BlockPos::new(0, 64, 0));
        assert_eq!(cluster[4], BlockPos::new(2, 68, 0));
    }

    #[test]
    fn village_house_cluster_is_rejected() {
        let w = world(&[
            ((0, 64, 0), BlockKind::OakLog),
            ((0, 65, 0), BlockKind::OakLog),
            ((0, 66, 0), BlockKind::OakLog),
            ((1, 64, 0), BlockKind::OakPlanks),
            ((1, 67, 0), BlockKind::OakLeaves),
        ]);
        let cluster = collect_tree_logs(&w, BlockPos::new(0, 66, 0));
        assert!(!is_natural_tree_cluster(&w, &cluster));
    }
}
