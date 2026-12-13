//! Tests of the cartography table menu: slot rules, quick moves and closing.

use super::*;
use crate::menu::click::ClickInput;
use crate::menu::workstation::harness::{Harness, stack};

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
    assert!(slot.may_place(&stack("minecraft:filled_map", 1)));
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
