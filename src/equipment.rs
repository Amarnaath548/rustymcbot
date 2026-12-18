use std::collections::HashMap;

use azalea::{
    BlockPos, Client,
    block::{BlockState, BlockTrait},
    core::identifier::Identifier,
    entity::{ActiveEffects, Attributes, FluidOnEyes, Physics},
    inventory::{Menu, operations::SwapClick},
    pathfinder::goals::RadiusGoal,
    registry::{
        HolderSet,
        builtin::{BlockKind, ItemKind, MobEffect},
        item::{
            ItemStack,
            components::{self, Tool},
            default_components::get_default_component,
        },
        tags::blocks::{
            INCORRECT_FOR_COPPER_TOOL, INCORRECT_FOR_DIAMOND_TOOL, INCORRECT_FOR_GOLD_TOOL,
            INCORRECT_FOR_IRON_TOOL, INCORRECT_FOR_NETHERITE_TOOL, INCORRECT_FOR_STONE_TOOL,
            INCORRECT_FOR_WOODEN_TOOL, MINEABLE_AXE, MINEABLE_HOE, MINEABLE_PICKAXE,
            MINEABLE_SHOVEL, NEEDS_DIAMOND_TOOL, NEEDS_IRON_TOOL, NEEDS_STONE_TOOL,
            SHEARS_EXTREME_BREAKING_SPEED, SHEARS_MAJOR_BREAKING_SPEED,
            SHEARS_MINOR_BREAKING_SPEED, SWORD_EFFICIENT, SWORD_INSTANTLY_MINES,
        },
    },
};

use crate::{movement, state::State};

pub const PLAYER_ARMOR_HELMET: usize = 5;
pub const PLAYER_ARMOR_CHESTPLATE: usize = 6;
pub const PLAYER_ARMOR_LEGGINGS: usize = 7;
pub const PLAYER_ARMOR_BOOTS: usize = 8;
pub const PLAYER_MAIN_START: usize = 9;
pub const PLAYER_MAIN_END: usize = 35;
pub const PLAYER_HOTBAR_START: usize = 36;
pub const PLAYER_HOTBAR_END: usize = 44;
pub const PLAYER_OFFHAND: usize = 45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmorSlot {
    Helmet,
    Chestplate,
    Leggings,
    Boots,
}

impl ArmorSlot {
    pub fn menu_index(self) -> usize {
        match self {
            ArmorSlot::Helmet => PLAYER_ARMOR_HELMET,
            ArmorSlot::Chestplate => PLAYER_ARMOR_CHESTPLATE,
            ArmorSlot::Leggings => PLAYER_ARMOR_LEGGINGS,
            ArmorSlot::Boots => PLAYER_ARMOR_BOOTS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCategory {
    Pickaxe,
    Axe,
    Shovel,
    Hoe,
}

pub fn armor_score(stack: &ItemStack, slot: ArmorSlot) -> Option<i32> {
    let ItemStack::Present(data) = stack else {
        return None;
    };
    let kind = data.kind;
    let base = match slot {
        ArmorSlot::Helmet => match kind {
            ItemKind::NetheriteHelmet => 60,
            ItemKind::DiamondHelmet => 50,
            ItemKind::IronHelmet => 40,
            ItemKind::ChainmailHelmet => 30,
            ItemKind::CopperHelmet => 25,
            ItemKind::TurtleHelmet => 22,
            ItemKind::GoldenHelmet => 20,
            ItemKind::LeatherHelmet => 10,
            _ => return None,
        },
        ArmorSlot::Chestplate => match kind {
            ItemKind::NetheriteChestplate => 60,
            ItemKind::DiamondChestplate => 50,
            ItemKind::IronChestplate => 40,
            ItemKind::ChainmailChestplate => 30,
            ItemKind::CopperChestplate => 25,
            ItemKind::GoldenChestplate => 20,
            ItemKind::LeatherChestplate => 10,
            _ => return None,
        },
        ArmorSlot::Leggings => match kind {
            ItemKind::NetheriteLeggings => 60,
            ItemKind::DiamondLeggings => 50,
            ItemKind::IronLeggings => 40,
            ItemKind::ChainmailLeggings => 30,
            ItemKind::CopperLeggings => 25,
            ItemKind::GoldenLeggings => 20,
            ItemKind::LeatherLeggings => 10,
            _ => return None,
        },
        ArmorSlot::Boots => match kind {
            ItemKind::NetheriteBoots => 60,
            ItemKind::DiamondBoots => 50,
            ItemKind::IronBoots => 40,
            ItemKind::ChainmailBoots => 30,
            ItemKind::CopperBoots => 25,
            ItemKind::GoldenBoots => 20,
            ItemKind::LeatherBoots => 10,
            _ => return None,
        },
    };
    Some(base + enchantment_bonus(stack))
}

pub fn weapon_score(stack: &ItemStack) -> Option<i32> {
    let ItemStack::Present(data) = stack else {
        return None;
    };
    let base = match data.kind {
        ItemKind::NetheriteSword => 80,
        ItemKind::DiamondSword => 75,
        ItemKind::Mace => 73,
        ItemKind::Trident => 70,
        ItemKind::IronSword => 65,
        ItemKind::CopperSword => 58,
        ItemKind::StoneSword => 52,
        ItemKind::NetheriteSpear => 68,
        ItemKind::DiamondSpear => 63,
        ItemKind::IronSpear => 54,
        ItemKind::CopperSpear => 48,
        ItemKind::StoneSpear => 44,
        ItemKind::NetheriteAxe => 64,
        ItemKind::DiamondAxe => 59,
        ItemKind::IronAxe => 50,
        ItemKind::CopperAxe => 45,
        ItemKind::StoneAxe => 42,
        ItemKind::GoldenSword | ItemKind::WoodenSword => 40,
        ItemKind::GoldenSpear | ItemKind::WoodenSpear => 35,
        ItemKind::GoldenAxe | ItemKind::WoodenAxe => 30,
        _ => return None,
    };
    Some(base + enchantment_bonus(stack))
}

pub fn tool_score(stack: &ItemStack, category: ToolCategory) -> Option<i32> {
    let ItemStack::Present(data) = stack else {
        return None;
    };
    let base = match category {
        ToolCategory::Pickaxe => match data.kind {
            ItemKind::NetheritePickaxe => 60,
            ItemKind::DiamondPickaxe => 50,
            ItemKind::IronPickaxe => 40,
            ItemKind::CopperPickaxe => 32,
            ItemKind::StonePickaxe => 25,
            ItemKind::GoldenPickaxe => 18,
            ItemKind::WoodenPickaxe => 10,
            _ => return None,
        },
        ToolCategory::Axe => match data.kind {
            ItemKind::NetheriteAxe => 60,
            ItemKind::DiamondAxe => 50,
            ItemKind::IronAxe => 40,
            ItemKind::CopperAxe => 32,
            ItemKind::StoneAxe => 25,
            ItemKind::GoldenAxe => 18,
            ItemKind::WoodenAxe => 10,
            _ => return None,
        },
        ToolCategory::Shovel => match data.kind {
            ItemKind::NetheriteShovel => 60,
            ItemKind::DiamondShovel => 50,
            ItemKind::IronShovel => 40,
            ItemKind::CopperShovel => 32,
            ItemKind::StoneShovel => 25,
            ItemKind::GoldenShovel => 18,
            ItemKind::WoodenShovel => 10,
            _ => return None,
        },
        ToolCategory::Hoe => match data.kind {
            ItemKind::NetheriteHoe => 60,
            ItemKind::DiamondHoe => 50,
            ItemKind::IronHoe => 40,
            ItemKind::CopperHoe => 32,
            ItemKind::StoneHoe => 25,
            ItemKind::GoldenHoe => 18,
            ItemKind::WoodenHoe => 10,
            _ => return None,
        },
    };
    Some(base + enchantment_bonus(stack))
}

pub fn food_score(stack: &ItemStack) -> Option<i32> {
    let ItemStack::Present(data) = stack else {
        return None;
    };
    // Avoid harmful / undesirable foods for automated healing
    if matches!(
        data.kind,
        ItemKind::RottenFlesh
            | ItemKind::SpiderEye
            | ItemKind::PoisonousPotato
            | ItemKind::Pufferfish
            | ItemKind::ChorusFruit
            | ItemKind::SuspiciousStew
            | ItemKind::GoldenApple
            | ItemKind::EnchantedGoldenApple
    ) {
        return None;
    }
    let food = get_default_component::<components::Food>(data.kind)?;
    Some(food.nutrition * 10 + food.saturation as i32)
}

fn enchantment_bonus(stack: &ItemStack) -> i32 {
    let ItemStack::Present(data) = stack else {
        return 0;
    };
    if data.component_patch.has::<components::Enchantments>() {
        3
    } else {
        0
    }
}

pub fn is_keep_item(stack: &ItemStack) -> bool {
    let ItemStack::Present(data) = stack else {
        return false;
    };
    weapon_score(stack).is_some()
        || tool_score(stack, ToolCategory::Pickaxe).is_some()
        || tool_score(stack, ToolCategory::Axe).is_some()
        || tool_score(stack, ToolCategory::Shovel).is_some()
        || tool_score(stack, ToolCategory::Hoe).is_some()
        || armor_score(stack, ArmorSlot::Helmet).is_some()
        || armor_score(stack, ArmorSlot::Chestplate).is_some()
        || armor_score(stack, ArmorSlot::Leggings).is_some()
        || armor_score(stack, ArmorSlot::Boots).is_some()
        || food_score(stack).is_some()
        || data.kind == ItemKind::Shield
        || data.kind == ItemKind::TotemOfUndying
        || data.kind == ItemKind::Torch
}

pub fn slots_have_totem(slots: &[ItemStack]) -> bool {
    (PLAYER_MAIN_START..=PLAYER_OFFHAND)
        .filter_map(|idx| slots.get(idx))
        .any(|stack| stack.kind() == ItemKind::TotemOfUndying)
}

pub fn has_totem(bot: &Client) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    slots_have_totem(&menu.slots())
}

/// Returns the inventory slot index to swap into `PLAYER_OFFHAND` (`SwapClick` target 40).
/// Prioritizes `TotemOfUndying` (even swapping out a `Shield`), falling back to `Shield`
/// only when no totem is available and offhand is currently empty.
pub fn desired_offhand_swap_slot(slots: &[ItemStack]) -> Option<usize> {
    let offhand = slots.get(PLAYER_OFFHAND)?;
    if offhand.kind() == ItemKind::TotemOfUndying {
        return None;
    }

    let totem_idx = (PLAYER_MAIN_START..=PLAYER_HOTBAR_END).find(|&idx| {
        slots
            .get(idx)
            .is_some_and(|s| s.kind() == ItemKind::TotemOfUndying)
    });
    if let Some(idx) = totem_idx
        && (offhand.is_empty() || offhand.kind() == ItemKind::Shield)
    {
        return Some(idx);
    }

    if offhand.is_empty() {
        return (PLAYER_MAIN_START..=PLAYER_HOTBAR_END)
            .find(|&idx| slots.get(idx).is_some_and(|s| s.kind() == ItemKind::Shield));
    }

    None
}

pub fn block_to_item_kind(block: BlockKind) -> Option<ItemKind> {
    let ident: Identifier = block.into();
    ItemKind::try_from(ident).ok()
}

pub async fn sync_gear(bot: &Client) -> eyre::Result<usize> {
    let Ok(Some(handle)) = bot.open_inventory() else {
        return Ok(0);
    };
    let Some(Menu::Player(_)) = handle.menu()? else {
        return Ok(0);
    };

    let mut actions = 0usize;

    // 1. Equip best armor in slots 5..=8
    for armor_slot in [
        ArmorSlot::Helmet,
        ArmorSlot::Chestplate,
        ArmorSlot::Leggings,
        ArmorSlot::Boots,
    ] {
        let Some(slots) = handle.slots() else {
            break;
        };
        let target_idx = armor_slot.menu_index();
        let current_score = armor_score(&slots[target_idx], armor_slot).unwrap_or(0);
        let best = (PLAYER_MAIN_START..=PLAYER_HOTBAR_END)
            .filter_map(|idx| armor_score(&slots[idx], armor_slot).map(|s| (idx, s)))
            .max_by_key(|&(_, s)| s);

        if let Some((best_idx, best_score)) = best
            && best_score > current_score
        {
            let had_armor = slots[target_idx].is_present();
            handle.left_click(best_idx);
            handle.left_click(target_idx);
            if had_armor {
                handle.left_click(best_idx);
            }
            actions += 1;
        }
    }

    // 2. Equip TotemOfUndying (preferred) or Shield in offhand
    if let Some(slots) = handle.slots()
        && let Some(source_idx) = desired_offhand_swap_slot(&slots)
    {
        handle.click(SwapClick {
            source_slot: source_idx as u16,
            target_slot: 40,
        });
        actions += 1;
    }

    // 3. Organize hotbar slots 0..=4: [Weapon, Pickaxe, Axe, Shovel, Food]
    actions += ensure_hotbar_best(&handle, 0, weapon_score);
    actions += ensure_hotbar_best(&handle, 1, |s| tool_score(s, ToolCategory::Pickaxe));
    actions += ensure_hotbar_best(&handle, 2, |s| tool_score(s, ToolCategory::Axe));
    actions += ensure_hotbar_best(&handle, 3, |s| tool_score(s, ToolCategory::Shovel));
    actions += ensure_hotbar_best(&handle, 4, food_score);

    drop(handle);
    if actions > 0 {
        // Give Azalea a tick to apply inventory events
        let mut ticks = bot.get_tick_broadcaster();
        let _ = ticks.recv().await;
    }
    Ok(actions)
}

fn ensure_hotbar_best(
    handle: &azalea::container::ContainerHandle,
    hotbar_idx: u8,
    scorer: impl Fn(&ItemStack) -> Option<i32>,
) -> usize {
    let Some(slots) = handle.slots() else {
        return 0;
    };
    let target_menu_idx = PLAYER_HOTBAR_START + hotbar_idx as usize;
    let current_score = scorer(&slots[target_menu_idx]).unwrap_or(0);
    let best = (PLAYER_MAIN_START..=PLAYER_HOTBAR_END)
        .filter(|&idx| idx != target_menu_idx)
        .filter_map(|idx| scorer(&slots[idx]).map(|s| (idx, s)))
        .max_by_key(|&(_, s)| s);

    if let Some((best_idx, best_score)) = best
        && best_score > current_score
    {
        handle.click(SwapClick {
            source_slot: best_idx as u16,
            target_slot: hotbar_idx,
        });
        return 1;
    }
    0
}

pub fn select_best_weapon(bot: &Client) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    let best = (0..9usize)
        .filter_map(|hb| {
            weapon_score(&slots[PLAYER_HOTBAR_START + hb]).map(|score| (hb as u8, score))
        })
        .max_by_key(|&(_, score)| score);

    if let Some((hb, _)) = best {
        bot.set_selected_hotbar_slot(hb);
        true
    } else {
        false
    }
}

pub fn select_food(bot: &Client) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    let best = (0..9usize)
        .filter_map(|hb| {
            food_score(&slots[PLAYER_HOTBAR_START + hb]).map(|score| (hb as u8, score))
        })
        .max_by_key(|&(_, score)| score);

    if let Some((hb, _)) = best {
        bot.set_selected_hotbar_slot(hb);
        true
    } else {
        false
    }
}

pub async fn select_item_in_hotbar(bot: &Client, item_kind: ItemKind) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    if let Some(hb) = (0..9usize).find(|&hb| slots[PLAYER_HOTBAR_START + hb].kind() == item_kind) {
        bot.set_selected_hotbar_slot(hb as u8);
        return true;
    }

    // Look in main inventory and swap into hotbar slot 5 (building slot)
    let Some(main_idx) =
        (PLAYER_MAIN_START..=PLAYER_MAIN_END).find(|&idx| slots[idx].kind() == item_kind)
    else {
        return false;
    };

    if let Ok(Some(handle)) = bot.open_inventory() {
        let target_hb: u8 = 5;
        handle.click(SwapClick {
            source_slot: main_idx as u16,
            target_slot: target_hb,
        });
        drop(handle);
        let mut ticks = bot.get_tick_broadcaster();
        let _ = ticks.recv().await;
        bot.set_selected_hotbar_slot(target_hb);
        return true;
    }
    false
}

pub fn empty_main_inventory_slots(bot: &Client) -> usize {
    let Ok(menu) = bot.menu() else {
        return 0;
    };
    let slots = menu.slots();
    (PLAYER_MAIN_START..=PLAYER_HOTBAR_END)
        .filter(|&idx| slots[idx].is_empty())
        .count()
}

pub fn count_item_in_inventory(bot: &Client, item: ItemKind) -> usize {
    let Ok(menu) = bot.menu() else {
        return 0;
    };
    let slots = menu.slots();
    (PLAYER_MAIN_START..=PLAYER_HOTBAR_END)
        .filter_map(|idx| {
            let stack = &slots[idx];
            (stack.kind() == item).then_some(stack.count().max(0) as usize)
        })
        .sum()
}

pub fn has_depositable_items(bot: &Client) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    (PLAYER_MAIN_START..=PLAYER_HOTBAR_END)
        .any(|idx| slots[idx].is_present() && !is_keep_item(&slots[idx]))
}

pub fn has_food_in_inventory(bot: &Client) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    (PLAYER_MAIN_START..=PLAYER_HOTBAR_END).any(|idx| food_score(&slots[idx]).is_some())
}

pub fn has_weapon_in_inventory(bot: &Client) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    (PLAYER_MAIN_START..=PLAYER_HOTBAR_END).any(|idx| weapon_score(&slots[idx]).is_some())
}

pub fn has_tool_category(bot: &Client, category: ToolCategory) -> bool {
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    (PLAYER_MAIN_START..=PLAYER_HOTBAR_END).any(|idx| tool_score(&slots[idx], category).is_some())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupplyNeed {
    ToolForBlock(BlockKind),
    ToolCategory(ToolCategory),
    ItemCount { item: ItemKind, count: usize },
    Food,
    Weapon,
    Shield,
}

pub async fn restock_from_chest(
    bot: &Client,
    chest_pos: BlockPos,
    needs: &[SupplyNeed],
    state: &State,
    expected_gen: u64,
) -> eyre::Result<usize> {
    if needs.is_empty() {
        return Ok(0);
    }

    if !movement::goto_goal_cancellable(
        bot,
        state,
        expected_gen,
        RadiusGoal::new(chest_pos.center(), 3.2),
    )
    .await
    {
        return Ok(0);
    }

    let Some(chest) = bot.open_container_at(chest_pos).await? else {
        return Ok(0);
    };
    let Some(contents) = chest.contents() else {
        return Ok(0);
    };

    let mut taken_slots: Vec<usize> = Vec::new();
    let mut item_counts_needed: HashMap<ItemKind, usize> = HashMap::new();

    for need in needs {
        match *need {
            SupplyNeed::ItemCount { item, count } => {
                let have = count_item_in_inventory(bot, item);
                if count > have {
                    *item_counts_needed.entry(item).or_insert(0) += count - have;
                }
            }
            SupplyNeed::ToolForBlock(block_kind) => {
                let block_state = BlockState::from(block_kind);
                let best = contents
                    .iter()
                    .enumerate()
                    .filter(|(idx, stack)| {
                        !taken_slots.contains(idx) && item_is_correct_for_drops(block_state, stack)
                    })
                    .max_by_key(|(_, stack)| {
                        tool_score(stack, ToolCategory::Pickaxe)
                            .or_else(|| tool_score(stack, ToolCategory::Axe))
                            .or_else(|| tool_score(stack, ToolCategory::Shovel))
                            .or_else(|| tool_score(stack, ToolCategory::Hoe))
                            .unwrap_or(1)
                    });
                if let Some((idx, _)) = best {
                    chest.shift_click(idx);
                    taken_slots.push(idx);
                }
            }
            SupplyNeed::ToolCategory(category) => {
                let best = contents
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| !taken_slots.contains(idx))
                    .filter_map(|(idx, stack)| tool_score(stack, category).map(|s| (idx, s)))
                    .max_by_key(|&(_, s)| s);
                if let Some((idx, _)) = best {
                    chest.shift_click(idx);
                    taken_slots.push(idx);
                }
            }
            SupplyNeed::Weapon => {
                let best = contents
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| !taken_slots.contains(idx))
                    .filter_map(|(idx, stack)| weapon_score(stack).map(|s| (idx, s)))
                    .max_by_key(|&(_, s)| s);
                if let Some((idx, _)) = best {
                    chest.shift_click(idx);
                    taken_slots.push(idx);
                }
            }
            SupplyNeed::Food => {
                let best = contents
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| !taken_slots.contains(idx))
                    .filter_map(|(idx, stack)| food_score(stack).map(|s| (idx, s)))
                    .max_by_key(|&(_, s)| s);
                if let Some((idx, _)) = best {
                    chest.shift_click(idx);
                    taken_slots.push(idx);
                }
            }
            SupplyNeed::Shield => {
                if let Some((idx, _)) = contents.iter().enumerate().find(|(idx, stack)| {
                    !taken_slots.contains(idx) && stack.kind() == ItemKind::Shield
                }) {
                    chest.shift_click(idx);
                    taken_slots.push(idx);
                }
            }
        }
    }

    for (item, mut remaining) in item_counts_needed {
        for (idx, stack) in contents.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            if taken_slots.contains(&idx) || stack.kind() != item {
                continue;
            }
            chest.shift_click(idx);
            taken_slots.push(idx);
            remaining = remaining.saturating_sub(stack.count().max(0) as usize);
        }
    }

    let moved = taken_slots.len();
    chest.close();
    if moved > 0 {
        let mut ticks = bot.get_tick_broadcaster();
        let _ = ticks.recv().await;
        let _ = sync_gear(bot).await;
    }
    Ok(moved)
}

pub async fn deposit_to_chest(
    bot: &Client,
    chest_pos: BlockPos,
    state: &State,
    expected_gen: u64,
) -> eyre::Result<bool> {
    if !movement::goto_goal_cancellable(
        bot,
        state,
        expected_gen,
        RadiusGoal::new(chest_pos.center(), 3.2),
    )
    .await
    {
        return Ok(false);
    }

    let Some(chest) = bot.open_container_at(chest_pos).await? else {
        return Ok(false);
    };

    let container_len = chest.contents().map_or(0, |c| c.len());
    if let Some(all_slots) = chest.slots() {
        for (idx, stack) in all_slots.iter().enumerate().skip(container_len) {
            if stack.is_present() && !is_keep_item(stack) {
                chest.shift_click(idx);
            }
        }
    }
    chest.close();
    let mut ticks = bot.get_tick_broadcaster();
    let _ = ticks.recv().await;
    Ok(true)
}

pub fn item_is_correct_for_drops(block: BlockState, item: &ItemStack) -> bool {
    let trait_block = block.to_trait();
    if !trait_block.behavior().requires_correct_tool_for_drops {
        return true;
    }
    let ItemStack::Present(data) = item else {
        return false;
    };
    let kind = trait_block.as_block_kind();

    // Check explicit/resolved Tool component rules first (handles custom server tools)
    if let Some(tool) = item.get_component::<Tool>() {
        for rule in &tool.rules {
            if let Some(correct) = rule.correct_for_drops
                && rule.blocks.contains(kind)
            {
                return correct;
            }
        }
    }

    // Fallback to static Minecraft 26.3 block tags for vanilla tools
    if let Some((mineable, incorrect)) = vanilla_tool_tags(data.kind) {
        return mineable.contains(&kind) && !incorrect.contains(&kind);
    }

    if data.kind == ItemKind::Shears {
        return matches!(
            kind,
            BlockKind::Cobweb
                | BlockKind::Vine
                | BlockKind::GlowLichen
                | BlockKind::ShortGrass
                | BlockKind::TallGrass
                | BlockKind::Fern
                | BlockKind::LargeFern
                | BlockKind::DeadBush
        );
    }

    false
}

fn vanilla_tool_tags(
    item: ItemKind,
) -> Option<(
    &'static azalea::registry::tags::RegistryTag<BlockKind>,
    &'static azalea::registry::tags::RegistryTag<BlockKind>,
)> {
    let incorrect = match item {
        ItemKind::WoodenPickaxe
        | ItemKind::WoodenAxe
        | ItemKind::WoodenShovel
        | ItemKind::WoodenHoe => &*INCORRECT_FOR_WOODEN_TOOL,
        ItemKind::GoldenPickaxe
        | ItemKind::GoldenAxe
        | ItemKind::GoldenShovel
        | ItemKind::GoldenHoe => &*INCORRECT_FOR_GOLD_TOOL,
        ItemKind::StonePickaxe
        | ItemKind::StoneAxe
        | ItemKind::StoneShovel
        | ItemKind::StoneHoe => &*INCORRECT_FOR_STONE_TOOL,
        ItemKind::CopperPickaxe
        | ItemKind::CopperAxe
        | ItemKind::CopperShovel
        | ItemKind::CopperHoe => &*INCORRECT_FOR_COPPER_TOOL,
        ItemKind::IronPickaxe | ItemKind::IronAxe | ItemKind::IronShovel | ItemKind::IronHoe => {
            &*INCORRECT_FOR_IRON_TOOL
        }
        ItemKind::DiamondPickaxe
        | ItemKind::DiamondAxe
        | ItemKind::DiamondShovel
        | ItemKind::DiamondHoe => &*INCORRECT_FOR_DIAMOND_TOOL,
        ItemKind::NetheritePickaxe
        | ItemKind::NetheriteAxe
        | ItemKind::NetheriteShovel
        | ItemKind::NetheriteHoe => &*INCORRECT_FOR_NETHERITE_TOOL,
        _ => return None,
    };

    let mineable = match item {
        ItemKind::WoodenPickaxe
        | ItemKind::GoldenPickaxe
        | ItemKind::StonePickaxe
        | ItemKind::CopperPickaxe
        | ItemKind::IronPickaxe
        | ItemKind::DiamondPickaxe
        | ItemKind::NetheritePickaxe => &*MINEABLE_PICKAXE,
        ItemKind::WoodenAxe
        | ItemKind::GoldenAxe
        | ItemKind::StoneAxe
        | ItemKind::CopperAxe
        | ItemKind::IronAxe
        | ItemKind::DiamondAxe
        | ItemKind::NetheriteAxe => &*MINEABLE_AXE,
        ItemKind::WoodenShovel
        | ItemKind::GoldenShovel
        | ItemKind::StoneShovel
        | ItemKind::CopperShovel
        | ItemKind::IronShovel
        | ItemKind::DiamondShovel
        | ItemKind::NetheriteShovel => &*MINEABLE_SHOVEL,
        ItemKind::WoodenHoe
        | ItemKind::GoldenHoe
        | ItemKind::StoneHoe
        | ItemKind::CopperHoe
        | ItemKind::IronHoe
        | ItemKind::DiamondHoe
        | ItemKind::NetheriteHoe => &*MINEABLE_HOE,
        _ => return None,
    };

    Some((mineable, incorrect))
}

fn holder_set_contains_block(set: &HolderSet<BlockKind>, block: BlockKind) -> bool {
    if set.contains(block) {
        return true;
    }
    let HolderSet::Named { key, .. } = set else {
        return false;
    };
    match key.path() {
        "mineable/pickaxe" => MINEABLE_PICKAXE.contains(&block),
        "mineable/axe" => MINEABLE_AXE.contains(&block),
        "mineable/shovel" => MINEABLE_SHOVEL.contains(&block),
        "mineable/hoe" => MINEABLE_HOE.contains(&block),
        "incorrect_for_wooden_tool" => INCORRECT_FOR_WOODEN_TOOL.contains(&block),
        "incorrect_for_gold_tool" | "incorrect_for_golden_tool" => {
            INCORRECT_FOR_GOLD_TOOL.contains(&block)
        }
        "incorrect_for_stone_tool" => INCORRECT_FOR_STONE_TOOL.contains(&block),
        "incorrect_for_copper_tool" => INCORRECT_FOR_COPPER_TOOL.contains(&block),
        "incorrect_for_iron_tool" => INCORRECT_FOR_IRON_TOOL.contains(&block),
        "incorrect_for_diamond_tool" => INCORRECT_FOR_DIAMOND_TOOL.contains(&block),
        "incorrect_for_netherite_tool" => INCORRECT_FOR_NETHERITE_TOOL.contains(&block),
        "shears_extreme_breaking_speed" => SHEARS_EXTREME_BREAKING_SPEED.contains(&block),
        "shears_major_breaking_speed" => SHEARS_MAJOR_BREAKING_SPEED.contains(&block),
        "shears_minor_breaking_speed" => SHEARS_MINOR_BREAKING_SPEED.contains(&block),
        "sword_efficient" => SWORD_EFFICIENT.contains(&block),
        "sword_instantly_mines" => SWORD_INSTANTLY_MINES.contains(&block),
        _ => false,
    }
}

fn vanilla_has_correct_tool_for_drops(block: &dyn BlockTrait, item: &ItemStack) -> bool {
    if !block.behavior().requires_correct_tool_for_drops {
        return true;
    }
    let kind = block.as_block_kind();
    if let Some(tool) = item.get_component::<Tool>() {
        for rule in &tool.rules {
            if let Some(correct) = rule.correct_for_drops
                && holder_set_contains_block(&rule.blocks, kind)
            {
                return correct;
            }
        }
    }
    item_is_correct_for_drops(BlockState::from(kind), item)
}

fn vanilla_base_destroy_speed(block: BlockKind, item: &ItemStack) -> f32 {
    let Some(tool) = item.get_component::<Tool>() else {
        return 1.0;
    };
    for rule in &tool.rules {
        if let Some(speed) = rule.speed
            && holder_set_contains_block(&rule.blocks, block)
        {
            return speed;
        }
    }
    // Azalea's Tool::default_mining_speed uses Codec optional default 0.0 when omitted;
    // vanilla's default is 1.0.
    if tool.default_mining_speed > 0.0 {
        tool.default_mining_speed
    } else {
        1.0
    }
}

/// Computes vanilla per-tick block mining progress while resolving Azalea's
/// empty `HolderSet::Named` block tags and omitted `default_mining_speed`.
pub fn vanilla_mine_progress(
    block: &dyn BlockTrait,
    held_item: &ItemStack,
    _fluid_on_eyes: &FluidOnEyes,
    physics: &Physics,
    attributes: &Attributes,
    active_effects: &ActiveEffects,
) -> f32 {
    vanilla_mine_progress_raw(
        block,
        held_item,
        physics.on_ground(),
        attributes,
        active_effects,
    )
}

pub fn vanilla_mine_progress_raw(
    block: &dyn BlockTrait,
    held_item: &ItemStack,
    on_ground: bool,
    attributes: &Attributes,
    active_effects: &ActiveEffects,
) -> f32 {
    let destroy_time = block.behavior().destroy_time;
    if destroy_time < 0.0 {
        return 0.0;
    }

    let mut speed = vanilla_base_destroy_speed(block.as_block_kind(), held_item);
    if speed > 1.0 {
        speed += attributes.mining_efficiency.calculate() as f32;
    }
    if let Some(haste) = active_effects.get_dig_speed_amplifier() {
        speed *= 1.0 + (haste + 1) as f32 * 0.2;
    }
    if let Some(fatigue) = active_effects.get_level(MobEffect::MiningFatigue) {
        let mult = match fatigue {
            0 => 0.3,
            1 => 0.09,
            2 => 0.0027,
            _ => 8.1E-4,
        };
        speed *= mult;
    }
    speed *= attributes.block_break_speed.calculate() as f32;
    if !on_ground {
        speed /= 5.0;
    }

    let divisor = if vanilla_has_correct_tool_for_drops(block, held_item) {
        30.0
    } else {
        100.0
    };
    if destroy_time == 0.0 {
        return if speed > 0.0 { 1.0 } else { 0.0 };
    }
    (speed / destroy_time) / divisor
}

pub fn required_tool_hint(kind: BlockKind) -> &'static str {
    if NEEDS_DIAMOND_TOOL.contains(&kind) {
        "a diamond (or netherite) pickaxe"
    } else if NEEDS_IRON_TOOL.contains(&kind) {
        "an iron (or better) pickaxe"
    } else if NEEDS_STONE_TOOL.contains(&kind) {
        "a stone (or better) pickaxe"
    } else if MINEABLE_PICKAXE.contains(&kind) {
        "a pickaxe"
    } else if MINEABLE_AXE.contains(&kind) {
        "an axe"
    } else if MINEABLE_SHOVEL.contains(&kind) {
        "a shovel"
    } else {
        "the required tool"
    }
}

pub fn best_hotbar_tool_slot(menu: &Menu, block: BlockState, current_slot: u8) -> u8 {
    let trait_block = block.to_trait();
    let kind = trait_block.as_block_kind();
    let slots = menu.slots();

    let category = if MINEABLE_PICKAXE.contains(&kind) {
        Some(ToolCategory::Pickaxe)
    } else if MINEABLE_AXE.contains(&kind) {
        Some(ToolCategory::Axe)
    } else if MINEABLE_SHOVEL.contains(&kind) {
        Some(ToolCategory::Shovel)
    } else if MINEABLE_HOE.contains(&kind) {
        Some(ToolCategory::Hoe)
    } else {
        None
    };

    if let Some(cat) = category {
        let best = (0..9usize)
            .filter_map(|hb| {
                let stack = &slots[PLAYER_HOTBAR_START + hb];
                let score = tool_score(stack, cat)?;
                let drop_bonus = if item_is_correct_for_drops(block, stack) {
                    1000
                } else {
                    0
                };
                Some((hb as u8, score + drop_bonus))
            })
            .max_by_key(|&(_, score)| score);
        if let Some((hb, _)) = best {
            return hb;
        }
    }

    // No specialized tool in hotbar for this block; keep current slot if it's empty/non-tool,
    // or pick first empty/non-durability slot so we don't waste pickaxe/sword durability on dirt.
    if !is_tool_or_weapon(&slots[PLAYER_HOTBAR_START + current_slot as usize]) {
        return current_slot;
    }
    (0..9usize)
        .find(|&hb| !is_tool_or_weapon(&slots[PLAYER_HOTBAR_START + hb]))
        .map_or(current_slot, |hb| hb as u8)
}

pub fn is_tool_or_weapon(stack: &ItemStack) -> bool {
    weapon_score(stack).is_some()
        || tool_score(stack, ToolCategory::Pickaxe).is_some()
        || tool_score(stack, ToolCategory::Axe).is_some()
        || tool_score(stack, ToolCategory::Shovel).is_some()
        || tool_score(stack, ToolCategory::Hoe).is_some()
}

/// Picks a hotbar slot suitable for mining with fist: prefers an empty slot,
/// falling back to any non-tool/non-weapon slot so tools do not take durability.
pub fn best_fist_hotbar_slot(menu: &Menu, current_slot: u8) -> u8 {
    let slots = menu.slots();
    if let Some(empty_hb) = (0..9usize).find(|&hb| slots[PLAYER_HOTBAR_START + hb].is_empty()) {
        return empty_hb as u8;
    }
    if !is_tool_or_weapon(&slots[PLAYER_HOTBAR_START + current_slot as usize]) {
        return current_slot;
    }
    (0..9usize)
        .find(|&hb| !is_tool_or_weapon(&slots[PLAYER_HOTBAR_START + hb]))
        .map_or(current_slot, |hb| hb as u8)
}

pub async fn select_fist_slot(bot: &Client) {
    if let Ok(menu) = bot.menu()
        && let Ok(current) = bot.selected_hotbar_slot()
    {
        let target_hb = best_fist_hotbar_slot(&menu, current);
        if target_hb != current {
            bot.set_selected_hotbar_slot(target_hb);
            let mut ticks = bot.get_tick_broadcaster();
            let _ = ticks.recv().await;
        }
    }
}

pub async fn select_best_tool_for_block(
    bot: &Client,
    block: BlockState,
) -> Result<(), &'static str> {
    ensure_correct_tool_in_hotbar(bot, block).await?;
    if let Ok(menu) = bot.menu()
        && let Ok(current) = bot.selected_hotbar_slot()
    {
        let best_hb = best_hotbar_tool_slot(&menu, block, current);
        if best_hb != current {
            bot.set_selected_hotbar_slot(best_hb);
            let mut ticks = bot.get_tick_broadcaster();
            let _ = ticks.recv().await;
        }
    }
    Ok(())
}

pub fn has_correct_tool_for_kind(bot: &Client, kind: BlockKind) -> Result<(), &'static str> {
    let block = BlockState::from(kind);
    if has_correct_tool_anywhere(bot, block) {
        Ok(())
    } else {
        Err(required_tool_hint(kind))
    }
}

pub fn has_correct_tool_anywhere(bot: &Client, block: BlockState) -> bool {
    if !block.to_trait().behavior().requires_correct_tool_for_drops {
        return true;
    }
    let Ok(menu) = bot.menu() else {
        return false;
    };
    let slots = menu.slots();
    (PLAYER_MAIN_START..=PLAYER_HOTBAR_END).any(|idx| item_is_correct_for_drops(block, &slots[idx]))
}

pub async fn ensure_correct_tool_in_hotbar(
    bot: &Client,
    block: BlockState,
) -> Result<(), &'static str> {
    let trait_block = block.to_trait();
    if !trait_block.behavior().requires_correct_tool_for_drops {
        return Ok(());
    }
    let hint = required_tool_hint(trait_block.as_block_kind());
    let Ok(menu) = bot.menu() else {
        return Err(hint);
    };
    let slots = menu.slots();

    if (PLAYER_HOTBAR_START..=PLAYER_HOTBAR_END)
        .any(|idx| item_is_correct_for_drops(block, &slots[idx]))
    {
        return Ok(());
    }

    let Some(main_idx) = (PLAYER_MAIN_START..=PLAYER_MAIN_END)
        .find(|&idx| item_is_correct_for_drops(block, &slots[idx]))
    else {
        return Err(hint);
    };

    if let Ok(Some(handle)) = bot.open_inventory() {
        handle.click(SwapClick {
            source_slot: main_idx as u16,
            target_slot: 1,
        });
        drop(handle);
        let mut ticks = bot.get_tick_broadcaster();
        let _ = ticks.recv().await;
        return Ok(());
    }

    Err(hint)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn armor_tier_ordering() {
        let leather = ItemStack::new(ItemKind::LeatherChestplate, 1);
        let copper = ItemStack::new(ItemKind::CopperChestplate, 1);
        let iron = ItemStack::new(ItemKind::IronChestplate, 1);
        let diamond = ItemStack::new(ItemKind::DiamondChestplate, 1);
        let netherite = ItemStack::new(ItemKind::NetheriteChestplate, 1);

        assert!(
            armor_score(&netherite, ArmorSlot::Chestplate)
                > armor_score(&diamond, ArmorSlot::Chestplate)
        );
        assert!(
            armor_score(&diamond, ArmorSlot::Chestplate)
                > armor_score(&iron, ArmorSlot::Chestplate)
        );
        assert!(
            armor_score(&iron, ArmorSlot::Chestplate) > armor_score(&copper, ArmorSlot::Chestplate)
        );
        assert!(
            armor_score(&copper, ArmorSlot::Chestplate)
                > armor_score(&leather, ArmorSlot::Chestplate)
        );
        assert_eq!(armor_score(&iron, ArmorSlot::Helmet), None);
    }

    #[test]
    fn weapon_and_food_scoring() {
        let wood = ItemStack::new(ItemKind::WoodenSword, 1);
        let diamond = ItemStack::new(ItemKind::DiamondSword, 1);
        let steak = ItemStack::new(ItemKind::CookedBeef, 8);
        let rotten = ItemStack::new(ItemKind::RottenFlesh, 8);

        assert!(weapon_score(&diamond) > weapon_score(&wood));
        assert!(food_score(&steak).is_some());
        assert_eq!(food_score(&rotten), None);
    }

    #[test]
    fn ore_tool_tier_requirements() {
        let wood_pick = ItemStack::new(ItemKind::WoodenPickaxe, 1);
        let stone_pick = ItemStack::new(ItemKind::StonePickaxe, 1);
        let iron_pick = ItemStack::new(ItemKind::IronPickaxe, 1);
        let diamond_pick = ItemStack::new(ItemKind::DiamondPickaxe, 1);

        let iron_ore = BlockState::from(BlockKind::IronOre);
        let diamond_ore = BlockState::from(BlockKind::DiamondOre);
        let obsidian = BlockState::from(BlockKind::Obsidian);
        let oak_log = BlockState::from(BlockKind::OakLog);

        assert!(item_is_correct_for_drops(oak_log, &ItemStack::Empty));
        assert!(!item_is_correct_for_drops(iron_ore, &ItemStack::Empty));
        assert!(!item_is_correct_for_drops(iron_ore, &wood_pick));
        assert!(item_is_correct_for_drops(iron_ore, &stone_pick));

        assert!(!item_is_correct_for_drops(diamond_ore, &stone_pick));
        assert!(item_is_correct_for_drops(diamond_ore, &iron_pick));

        assert!(!item_is_correct_for_drops(obsidian, &iron_pick));
        assert!(item_is_correct_for_drops(obsidian, &diamond_pick));
    }

    #[test]
    fn best_hotbar_tool_picks_stone_pickaxe_for_stone_and_iron() {
        let mut menu = Menu::Player(azalea::inventory::Player::default());
        *menu.slot_mut(PLAYER_HOTBAR_START).unwrap() = ItemStack::Empty;
        *menu.slot_mut(PLAYER_HOTBAR_START + 1).unwrap() =
            ItemStack::new(ItemKind::StonePickaxe, 1);

        assert_eq!(
            best_hotbar_tool_slot(&menu, BlockState::from(BlockKind::Stone), 0),
            1
        );
        assert_eq!(
            best_hotbar_tool_slot(&menu, BlockState::from(BlockKind::IronOre), 0),
            1
        );
        assert_eq!(
            best_hotbar_tool_slot(&menu, BlockState::from(BlockKind::Dirt), 0),
            0
        );
    }

    #[test]
    fn best_fist_hotbar_slot_prefers_empty_then_non_tool() {
        let mut menu = Menu::Player(azalea::inventory::Player::default());
        *menu.slot_mut(PLAYER_HOTBAR_START).unwrap() = ItemStack::new(ItemKind::IronShovel, 1);
        *menu.slot_mut(PLAYER_HOTBAR_START + 1).unwrap() = ItemStack::new(ItemKind::Dirt, 16);
        *menu.slot_mut(PLAYER_HOTBAR_START + 2).unwrap() = ItemStack::Empty;

        assert_eq!(best_fist_hotbar_slot(&menu, 0), 2);
        assert_eq!(best_fist_hotbar_slot(&menu, 1), 2);

        // When no empty slot exists, picks non-tool over tools/weapons.
        for hb in 2..9usize {
            *menu.slot_mut(PLAYER_HOTBAR_START + hb).unwrap() =
                ItemStack::new(ItemKind::WoodenSword, 1);
        }
        assert_eq!(best_fist_hotbar_slot(&menu, 0), 1);
        assert_eq!(best_fist_hotbar_slot(&menu, 1), 1);
    }

    #[test]
    fn vanilla_mine_progress_works_with_tools_and_logs() {
        let attrs = Attributes::new(azalea::registry::builtin::EntityKind::Player);
        let effects = ActiveEffects::default();

        let cobble = BlockState::from(BlockKind::Cobblestone);
        let stone = BlockState::from(BlockKind::Stone);
        let oak_log = BlockState::from(BlockKind::OakLog);

        let wood_pick = ItemStack::new(ItemKind::WoodenPickaxe, 1);
        let stone_pick = ItemStack::new(ItemKind::StonePickaxe, 1);
        let wood_axe = ItemStack::new(ItemKind::WoodenAxe, 1);

        let p_cobble =
            vanilla_mine_progress_raw(cobble.to_trait(), &wood_pick, true, &attrs, &effects);
        assert!(
            (p_cobble - (1.0 / 30.0)).abs() < 1e-5,
            "expected ~1/30 per tick for cobble+wood_pick, got {p_cobble}"
        );

        let p_stone =
            vanilla_mine_progress_raw(stone.to_trait(), &stone_pick, true, &attrs, &effects);
        assert!(
            (p_stone - ((4.0 / 1.5) / 30.0)).abs() < 1e-5,
            "expected ~0.0889 per tick for stone+stone_pick, got {p_stone}"
        );

        let p_log_axe =
            vanilla_mine_progress_raw(oak_log.to_trait(), &wood_axe, true, &attrs, &effects);
        assert!(
            (p_log_axe - (1.0 / 30.0)).abs() < 1e-5,
            "expected ~1/30 per tick for oak_log+wood_axe, got {p_log_axe}"
        );

        let p_log_hand = vanilla_mine_progress_raw(
            oak_log.to_trait(),
            &ItemStack::Empty,
            true,
            &attrs,
            &effects,
        );
        assert!(
            (p_log_hand - (1.0 / 60.0)).abs() < 1e-5,
            "expected ~1/60 per tick for oak_log+hand, got {p_log_hand}"
        );
    }

    #[test]
    fn totem_is_kept_and_prioritized_over_shield_in_offhand() {
        let totem = ItemStack::new(ItemKind::TotemOfUndying, 1);
        let shield = ItemStack::new(ItemKind::Shield, 1);
        assert!(is_keep_item(&totem));
        assert!(is_keep_item(&shield));

        // 1. Empty offhand with only shield -> equips shield
        let mut menu = Menu::Player(azalea::inventory::Player::default());
        *menu.slot_mut(PLAYER_MAIN_START).unwrap() = shield.clone();
        assert_eq!(
            desired_offhand_swap_slot(&menu.slots()),
            Some(PLAYER_MAIN_START)
        );
        assert!(!slots_have_totem(&menu.slots()));

        // 2. Empty offhand with both shield and totem -> equips totem
        *menu.slot_mut(PLAYER_HOTBAR_START).unwrap() = totem.clone();
        assert_eq!(
            desired_offhand_swap_slot(&menu.slots()),
            Some(PLAYER_HOTBAR_START)
        );
        assert!(slots_have_totem(&menu.slots()));

        // 3. Shield in offhand and totem obtained in inventory -> swaps out shield for totem
        *menu.slot_mut(PLAYER_OFFHAND).unwrap() = shield.clone();
        *menu.slot_mut(PLAYER_MAIN_START).unwrap() = ItemStack::Empty;
        assert_eq!(
            desired_offhand_swap_slot(&menu.slots()),
            Some(PLAYER_HOTBAR_START)
        );

        // 4. Totem already in offhand -> no swap even if shield is in inventory
        *menu.slot_mut(PLAYER_OFFHAND).unwrap() = totem.clone();
        *menu.slot_mut(PLAYER_HOTBAR_START).unwrap() = shield;
        assert_eq!(desired_offhand_swap_slot(&menu.slots()), None);
        assert!(slots_have_totem(&menu.slots()));

        // 5. Shield in offhand with no totem -> no swap
        *menu.slot_mut(PLAYER_OFFHAND).unwrap() = ItemStack::new(ItemKind::Shield, 1);
        *menu.slot_mut(PLAYER_HOTBAR_START).unwrap() = ItemStack::Empty;
        assert_eq!(desired_offhand_swap_slot(&menu.slots()), None);
        assert!(!slots_have_totem(&menu.slots()));
    }
}
