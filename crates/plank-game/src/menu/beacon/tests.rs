//! Tests of the beacon menu: the payment slot, the power selection and closing.

use super::*;
use crate::menu::click::ClickInput;
use crate::menu::workstation::harness::{Harness, stack};

fn effect(name: &str) -> Option<i32> {
    plank_data::registry::static_registry("minecraft:mob_effect")
        .and_then(|r| r.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
}

fn harness(levels: i32) -> Harness {
    let ctx = WorkContext::default();
    ctx.lock().beacon[0] = levels;
    Harness::new(new_menu(1, ctx.clone()), ctx, 0)
}

fn select(h: &mut Harness, primary: Option<i32>, secondary: Option<i32>) -> Option<bool> {
    h.with_logic(|_, logic, access| logic.set_beacon_effects(access, primary, secondary))
}

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), beacon_menu_type());
    assert!(beacon_menu_type().is_some());
    assert_eq!(menu.logic.data_slots(), vec![0, 0, 0]);
}

#[test]
fn the_payment_slot_takes_one_payment_item() {
    let menu = new_menu(1, WorkContext::default());
    let slot = &menu.core.slots[SLOT_PAYMENT];
    assert!(slot.may_place(&stack("minecraft:iron_ingot", 1)));
    assert!(slot.may_place(&stack("minecraft:netherite_ingot", 1)));
    assert!(!slot.may_place(&stack("minecraft:iron_nugget", 1)));
    assert_eq!(slot.max_stack_size(), 1);
}

#[test]
fn encoding_is_the_registry_id_plus_one() {
    assert_eq!(encode_effect(None), 0);
    assert_eq!(encode_effect(Some(0)), 1);
    assert_eq!(decode_effect(0), None);
    assert_eq!(decode_effect(5), Some(4));
}

#[test]
fn selecting_needs_a_payment_and_a_valid_pair() {
    let mut h = harness(1);
    let speed = effect("minecraft:speed");
    // No payment.
    assert_eq!(select(&mut h, speed, None), Some(false));
    h.put(SLOT_PAYMENT, stack("minecraft:iron_ingot", 1));
    // Haste is level 1 too, but strength needs level 3.
    assert_eq!(
        select(&mut h, effect("minecraft:strength"), None),
        Some(false)
    );
    assert_eq!(select(&mut h, speed, speed), Some(false));
    assert_eq!(select(&mut h, Some(-1), None), Some(false));
    assert!(!h.local(SLOT_PAYMENT).is_empty());
    assert_eq!(select(&mut h, speed, None), Some(true));
    assert!(h.local(SLOT_PAYMENT).is_empty());
    let data = h.data();
    assert_eq!(data[0], 1);
    assert_eq!(data[1], speed.unwrap() + 1);
    assert_eq!(data[2], 0);
    let effects = h.ctx.take_effects();
    assert_eq!(
        effects,
        vec![WorkEffect::BeaconEffects {
            primary: speed.and_then(|id| u32::try_from(id).ok()),
            secondary: None,
        }]
    );
}

#[test]
fn a_full_pyramid_allows_regeneration_as_secondary() {
    let mut h = harness(4);
    h.put(SLOT_PAYMENT, stack("minecraft:diamond", 1));
    let speed = effect("minecraft:speed");
    let regeneration = effect("minecraft:regeneration");
    assert_eq!(select(&mut h, speed, regeneration), Some(true));
    assert_eq!(h.data()[2], regeneration.unwrap() + 1);
}

#[test]
fn other_menus_ignore_the_packet() {
    let ctx = WorkContext::default();
    let mut h = Harness::new(crate::menu::anvil::new_menu(1, ctx.clone()), ctx, 0);
    assert_eq!(select(&mut h, None, None), None);
}

#[test]
fn closing_drops_the_payment() {
    let mut h = harness(1);
    h.put(SLOT_PAYMENT, stack("minecraft:gold_ingot", 1));
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    assert_eq!(out.drops.len(), 1);
    assert_eq!(out.drops[0].stack.item().name(), "minecraft:gold_ingot");
    assert!((0..36).all(|i| h.inventory.get(i).stack().is_none()));
}

#[test]
fn quick_move_puts_one_payment_item_in_the_slot() {
    let mut h = harness(1);
    h.give(0, stack("minecraft:iron_ingot", 1));
    h.give(1, stack("minecraft:iron_ingot", 5));
    h.give(2, stack("minecraft:dirt", 3));
    // Hotbar slots 0-2 are menu slots 28-30.
    h.click(28, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_PAYMENT).item().name(), "minecraft:iron_ingot");
    // The payment slot is full (and a stack of five never goes in): the stack moves to the
    // main inventory.
    h.click(29, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_PAYMENT).count(), 1);
    assert!(h.slot(29).is_empty());
    h.click(30, 0, ClickInput::QuickMove);
    assert!(h.slot(30).is_empty());
}
