//! Tests of the smithing table menu: transform and trim recipes, slots and taking.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use super::*;
use crate::menu::click::ClickInput;
use crate::menu::workstation::harness::{Harness, stack};

fn harness() -> Harness {
    let ctx = WorkContext::new(0, false, 0, 1);
    Harness::new(new_menu(1, ctx.clone()), ctx, 0)
}

fn netherite_inputs(h: &mut Harness) {
    h.put(
        SLOT_TEMPLATE,
        stack("minecraft:netherite_upgrade_smithing_template", 2),
    );
    h.put(SLOT_BASE, stack("minecraft:diamond_sword", 1));
    h.put(SLOT_ADDITION, stack("minecraft:netherite_ingot", 2));
}

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), smithing_menu_type());
    assert!(smithing_menu_type().is_some());
    assert_eq!(menu.logic.data_slots(), vec![0]);
}

#[test]
fn slots_accept_the_recipe_property_sets() {
    let upgrade = stack("minecraft:netherite_upgrade_smithing_template", 1);
    let sword = stack("minecraft:diamond_sword", 1);
    let ingot = stack("minecraft:netherite_ingot", 1);
    assert!(may_place(WsRule::SmithTemplate, &upgrade));
    assert!(!may_place(WsRule::SmithTemplate, &sword));
    assert!(may_place(WsRule::SmithBase, &sword));
    assert!(!may_place(WsRule::SmithBase, &ingot));
    assert!(may_place(WsRule::SmithAddition, &ingot));
    assert!(!may_place(WsRule::SmithAddition, &upgrade));
    // A trim template and any trimmable armour.
    assert!(may_place(
        WsRule::SmithTemplate,
        &stack("minecraft:bolt_armor_trim_smithing_template", 1)
    ));
    assert!(may_place(
        WsRule::SmithBase,
        &stack("minecraft:iron_chestplate", 1)
    ));
    assert!(may_place(
        WsRule::SmithAddition,
        &stack("minecraft:copper_ingot", 1)
    ));
}

#[test]
fn a_transform_recipe_keeps_the_base_components() {
    let mut h = harness();
    let mut sword = stack("minecraft:diamond_sword", 1);
    sword.set(ComponentType::DAMAGE, ComponentValue::Int(7));
    h.put(
        SLOT_TEMPLATE,
        stack("minecraft:netherite_upgrade_smithing_template", 2),
    );
    h.put(SLOT_BASE, sword);
    h.put(SLOT_ADDITION, stack("minecraft:netherite_ingot", 2));
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.item().name(), "minecraft:netherite_sword");
    assert_eq!(result.damage(), 7);
    assert_eq!(h.data(), vec![0]);
}

#[test]
fn a_trim_recipe_sets_the_trim() {
    let mut h = harness();
    h.put(
        SLOT_TEMPLATE,
        stack("minecraft:bolt_armor_trim_smithing_template", 1),
    );
    h.put(SLOT_BASE, stack("minecraft:iron_chestplate", 1));
    h.put(SLOT_ADDITION, stack("minecraft:copper_ingot", 1));
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.item().name(), "minecraft:iron_chestplate");
    assert!(result.has(ComponentType::TRIM));
    assert_eq!(result.count(), 1);
    // Trimming the result again with the same pair gives nothing.
    h.put(SLOT_BASE, result);
    assert!(h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.data(), vec![1]);
}

#[test]
fn a_mismatch_flags_the_recipe_error() {
    let mut h = harness();
    h.put(
        SLOT_TEMPLATE,
        stack("minecraft:netherite_upgrade_smithing_template", 1),
    );
    h.put(SLOT_BASE, stack("minecraft:iron_chestplate", 1));
    h.put(SLOT_ADDITION, stack("minecraft:netherite_ingot", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.data(), vec![1]);
}

/// `SmithingMenu.onTake` awards `crafted` by the stack it is handed: the result for a
/// pickup, the remainder (empty) for a quick move.
#[test]
fn taking_the_result_notes_the_crafted_count() {
    let book = crate::menu::crafting::CraftingContext::new(crate::recipe::book::RecipeBook::new(
        crate::recipe::manager(),
    ));
    let ctx = WorkContext::new(0, false, 0, 1);
    ctx.set_book(book.clone());
    let mut h = Harness::new(new_menu(1, ctx.clone()), ctx, 0);
    netherite_inputs(&mut h);
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    let noted = book.lock().book.take_pending_results();
    assert_eq!(noted.len(), 1);
    assert_eq!(noted[0].item().name(), "minecraft:netherite_sword");
    assert_eq!(noted[0].count(), 1);
    // A shift-click of the whole result hands `onTake` the empty remainder: no count.
    h.put(SLOT_BASE, stack("minecraft:diamond_sword", 1));
    assert!(!h.local(SLOT_RESULT).is_empty());
    h.click(SLOT_RESULT as i32, 0, ClickInput::QuickMove);
    assert!(h.local(SLOT_RESULT).is_empty());
    assert!(book.lock().book.take_pending_results().is_empty());
}

/// Paper sends the full menu content after a click on the smithing result while a result
/// exists (`SmithItemEvent`, like crafting's), and not when there is none.
#[test]
fn clicking_the_result_sends_everything() {
    let mut h = harness();
    netherite_inputs(&mut h);
    let out = h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(
        out.packets
            .iter()
            .any(|p| matches!(p, crate::menu::MenuPacket::SetContent { .. })),
        "{:?}",
        out.packets
    );
    let mut h = harness();
    let out = h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(
        !out.packets
            .iter()
            .any(|p| matches!(p, crate::menu::MenuPacket::SetContent { .. })),
        "{:?}",
        out.packets
    );
}

#[test]
fn taking_uses_one_of_each_and_plays_the_event() {
    let mut h = harness();
    netherite_inputs(&mut h);
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert_eq!(h.carried().item().name(), "minecraft:netherite_sword");
    assert_eq!(h.local(SLOT_TEMPLATE).count(), 1);
    assert!(h.local(SLOT_BASE).is_empty());
    assert_eq!(h.local(SLOT_ADDITION).count(), 1);
    assert_eq!(h.ctx.take_effects(), vec![WorkEffect::LevelEvent(1044)]);
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn quick_move_fills_the_matching_free_input() {
    let mut h = harness();
    h.give(0, stack("minecraft:diamond_sword", 1));
    h.give(1, stack("minecraft:netherite_ingot", 3));
    h.give(2, stack("minecraft:dirt", 3));
    // Hotbar slots 0-2 are menu slots 31-33.
    h.click(31, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_BASE).item().name(), "minecraft:diamond_sword");
    h.click(32, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_ADDITION).count(), 3);
    // Dirt goes to the other half of the inventory.
    h.click(33, 0, ClickInput::QuickMove);
    assert!(h.slot(33).is_empty());
}

#[test]
fn closing_returns_the_inputs() {
    let mut h = harness();
    netherite_inputs(&mut h);
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    let total: i32 = (0..36)
        .filter_map(|i| h.inventory.get(i).stack().map(ItemStack::count))
        .sum();
    assert_eq!(total, 5);
}
