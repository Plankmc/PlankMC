//! Tests of the cartography table menu: slot rules, quick moves and closing.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use super::*;
use crate::menu::click::ClickInput;
use crate::menu::workstation::harness::{Harness, stack};
use plank_items::components::scalar::MapPostProcessing;

fn harness() -> Harness {
    let ctx = WorkContext::default();
    Harness::new(new_menu(1, ctx.clone()), ctx, 0)
}

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), cartography_menu_type());
    assert!(cartography_menu_type().is_some());
    assert_eq!(menu.core.slots[SLOT_RESULT].kind, SlotKind::Result);
}

#[test]
fn the_additional_slot_takes_paper_maps_and_glass_panes() {
    let menu = new_menu(1, WorkContext::default());
    let slot = &menu.core.slots[SLOT_ADDITIONAL];
    assert!(slot.may_place(&stack("minecraft:paper", 1)));
    assert!(slot.may_place(&stack("minecraft:map", 1)));
    assert!(!slot.may_place(&stack("minecraft:filled_map", 1)));
    assert!(slot.may_place(&stack("minecraft:glass_pane", 1)));
    assert!(!slot.may_place(&stack("minecraft:stick", 1)));
    // The map slot wants a map id component: a stick has none.
    assert!(!menu.core.slots[SLOT_MAP].may_place(&stack("minecraft:stick", 1)));
}

#[test]
fn there_is_no_result_without_map_data() {
    let mut h = harness();
    h.put(SLOT_ADDITIONAL, stack("minecraft:paper", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn quick_move_sends_paper_to_the_additional_slot_and_others_across() {
    let mut h = harness();
    h.give(0, stack("minecraft:paper", 4));
    h.give(1, stack("minecraft:dirt", 4));
    // Hotbar slots 0 and 1 are menu slots 30 and 31.
    h.click(30, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_ADDITIONAL).count(), 4);
    h.click(31, 0, ClickInput::QuickMove);
    assert!(h.slot(31).is_empty());
}

#[test]
fn closing_returns_the_inputs() {
    let mut h = harness();
    h.put(SLOT_ADDITIONAL, stack("minecraft:glass_pane", 2));
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    let total: i32 = (0..36)
        .filter_map(|i| h.inventory.get(i).stack().map(ItemStack::count))
        .sum();
    assert_eq!(total, 2);
}

fn map_stack(id: i32) -> ItemStack {
    let mut map = stack("minecraft:filled_map", 1);
    map.set(ComponentType::MAP_ID, ComponentValue::Int(id));
    map
}

fn harness_with_map(id: i32, scale: i8, locked: bool) -> Harness {
    let h = harness();
    h.ctx.lock().maps.insert(id, (scale, locked));
    h
}

#[test]
fn paper_scales_a_map_up_through_post_processing() {
    let mut h = harness_with_map(3, 1, false);
    h.put(SLOT_MAP, map_stack(3));
    h.put(SLOT_ADDITIONAL, stack("minecraft:paper", 1));
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.count(), 1);
    assert_eq!(
        result.get(ComponentType::MAP_POST_PROCESSING),
        Some(&ComponentValue::Enum(MapPostProcessing::Scale as u8))
    );
}

#[test]
fn no_scaling_at_the_largest_scale_or_when_locked() {
    let mut h = harness_with_map(3, 4, false);
    h.put(SLOT_MAP, map_stack(3));
    h.put(SLOT_ADDITIONAL, stack("minecraft:paper", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
    let mut h = harness_with_map(3, 1, true);
    h.put(SLOT_MAP, map_stack(3));
    h.put(SLOT_ADDITIONAL, stack("minecraft:paper", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn a_glass_pane_locks_an_unlocked_map_only() {
    let mut h = harness_with_map(3, 0, false);
    h.put(SLOT_MAP, map_stack(3));
    h.put(SLOT_ADDITIONAL, stack("minecraft:glass_pane", 1));
    assert_eq!(
        h.local(SLOT_RESULT).get(ComponentType::MAP_POST_PROCESSING),
        Some(&ComponentValue::Enum(MapPostProcessing::Lock as u8))
    );
    let mut h = harness_with_map(3, 0, true);
    h.put(SLOT_MAP, map_stack(3));
    h.put(SLOT_ADDITIONAL, stack("minecraft:glass_pane", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn an_empty_map_copies_the_map_and_taking_uses_one_of_each() {
    let mut h = harness_with_map(3, 0, true);
    h.put(SLOT_MAP, map_stack(3));
    h.put(SLOT_ADDITIONAL, stack("minecraft:map", 2));
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.count(), 2);
    assert_eq!(
        result.get(ComponentType::MAP_ID),
        Some(&ComponentValue::Int(3))
    );
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert_eq!(h.carried().count(), 2);
    assert!(h.local(SLOT_MAP).is_empty());
    assert_eq!(h.local(SLOT_ADDITIONAL).count(), 1);
    assert!(h.local(SLOT_RESULT).is_empty());
}

/// The cartography result's `onTake` calls the item's craft post-processing (the map's new
/// id), not the stack's crafted award: taking a result notes no `crafted` count.
#[test]
fn taking_the_result_notes_no_crafted_count() {
    let book = crate::menu::crafting::CraftingContext::new(crate::recipe::book::RecipeBook::new(
        crate::recipe::manager(),
    ));
    let mut h = harness_with_map(3, 0, true);
    h.ctx.set_book(book.clone());
    h.put(SLOT_MAP, map_stack(3));
    h.put(SLOT_ADDITIONAL, stack("minecraft:map", 2));
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert_eq!(h.carried().count(), 2);
    assert!(book.lock().book.take_pending_results().is_empty());
}

#[test]
fn a_map_without_saved_data_gives_no_result() {
    let mut h = harness();
    h.put(SLOT_MAP, map_stack(9));
    h.put(SLOT_ADDITIONAL, stack("minecraft:glass_pane", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
}
