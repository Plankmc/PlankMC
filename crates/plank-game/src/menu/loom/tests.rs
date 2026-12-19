//! Tests of the loom menu: pattern lists, selection, layers and taking.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use super::*;
use crate::menu::click::ClickInput;
use crate::menu::workstation::harness::{Harness, stack};

fn harness() -> Harness {
    let ctx = WorkContext::new(0, false, 0, 1);
    Harness::new(new_menu(1, ctx.clone()), ctx, 0)
}

fn press(h: &mut Harness, button: i32) -> bool {
    h.with_logic(|core, logic, access| {
        let player = PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        };
        logic.click_button(core, access, &player, button, &mut MenuOutput::default())
    })
}

fn layer_count(stack: &ItemStack) -> usize {
    layers_of(stack).len()
}

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), loom_menu_type());
    assert!(loom_menu_type().is_some());
    assert_eq!(menu.logic.data_slots(), vec![0]);
}

#[test]
fn slots_take_banners_dyes_and_pattern_items() {
    let menu = new_menu(1, WorkContext::default());
    assert!(menu.core.slots[SLOT_BANNER].may_place(&stack("minecraft:white_banner", 1)));
    assert!(!menu.core.slots[SLOT_BANNER].may_place(&stack("minecraft:red_dye", 1)));
    assert!(menu.core.slots[SLOT_DYE].may_place(&stack("minecraft:red_dye", 1)));
    assert!(!menu.core.slots[SLOT_DYE].may_place(&stack("minecraft:white_banner", 1)));
    assert!(menu.core.slots[SLOT_PATTERN].may_place(&stack("minecraft:creeper_banner_pattern", 1)));
    assert!(!menu.core.slots[SLOT_PATTERN].may_place(&stack("minecraft:red_dye", 1)));
}

#[test]
fn without_a_pattern_item_the_free_patterns_are_listed() {
    let mut h = harness();
    h.put(SLOT_BANNER, stack("minecraft:white_banner", 1));
    h.put(SLOT_DYE, stack("minecraft:red_dye", 1));
    assert_eq!(h.data(), vec![-1]);
    assert!(h.local(SLOT_RESULT).is_empty());
    assert!(press(&mut h, 0));
    assert_eq!(h.data(), vec![0]);
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.item().name(), "minecraft:white_banner");
    assert_eq!(layer_count(&result), 1);
    // An invalid button is refused.
    assert!(!press(&mut h, 1000));
    assert!(!press(&mut h, -1));
}

#[test]
fn a_pattern_item_with_one_pattern_selects_it() {
    let mut h = harness();
    h.put(SLOT_BANNER, stack("minecraft:white_banner", 1));
    h.put(SLOT_DYE, stack("minecraft:black_dye", 1));
    h.put(SLOT_PATTERN, stack("minecraft:creeper_banner_pattern", 1));
    assert_eq!(h.data(), vec![0]);
    assert_eq!(layer_count(&h.local(SLOT_RESULT)), 1);
}

/// Vanilla never overrides `canTakeItemForPickAll` for the loom: a double-click elsewhere
/// collects matching stacks including the result (consuming one banner and one dye).
#[test]
fn double_click_collects_the_result() {
    let mut h = harness();
    h.put(SLOT_BANNER, stack("minecraft:white_banner", 1));
    h.put(SLOT_DYE, stack("minecraft:red_dye", 1));
    assert!(press(&mut h, 0));
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.count(), 1);
    h.menu().core.carried = result;
    // Menu slot 4 is the first main-inventory slot (empty): double-click there.
    h.click(4, 0, ClickInput::PickupAll);
    assert_eq!(h.carried().count(), 2);
    assert!(h.local(SLOT_BANNER).is_empty());
    assert!(h.local(SLOT_DYE).is_empty());
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn six_layers_is_the_limit() {
    let mut h = harness();
    let mut banner = stack("minecraft:white_banner", 1);
    let layers: Vec<BannerLayer> = (0..6)
        .map(|_| BannerLayer {
            pattern: Holder::Reference(Ref::<BannerPatterns>::from_id(0).unwrap()),
            color: DyeColor::Red,
        })
        .collect();
    banner.set(
        ComponentType::BANNER_PATTERNS,
        ComponentValue::BannerPatterns(Arc::new(layers)),
    );
    h.put(SLOT_BANNER, banner);
    h.put(SLOT_DYE, stack("minecraft:black_dye", 1));
    h.put(SLOT_PATTERN, stack("minecraft:creeper_banner_pattern", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.data(), vec![-1]);
}

#[test]
fn taking_uses_a_banner_and_a_dye_and_plays_the_sound_once_per_tick() {
    let mut h = harness();
    h.put(SLOT_BANNER, stack("minecraft:white_banner", 2));
    h.put(SLOT_DYE, stack("minecraft:red_dye", 1));
    assert!(press(&mut h, 0));
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(!h.carried().is_empty());
    assert_eq!(h.local(SLOT_BANNER).count(), 1);
    assert!(h.local(SLOT_DYE).is_empty());
    assert_eq!(h.data(), vec![-1]);
    assert!(h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.ctx.take_effects().len(), 1);
}

#[test]
fn quick_move_routes_each_item_to_its_slot() {
    let mut h = harness();
    h.give(0, stack("minecraft:white_banner", 1));
    h.give(1, stack("minecraft:red_dye", 5));
    h.give(2, stack("minecraft:creeper_banner_pattern", 1));
    // Hotbar slots 0-2 are menu slots 31-33.
    h.click(31, 0, ClickInput::QuickMove);
    h.click(32, 0, ClickInput::QuickMove);
    h.click(33, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_BANNER).item().name(), "minecraft:white_banner");
    assert_eq!(h.local(SLOT_DYE).count(), 5);
    assert_eq!(
        h.local(SLOT_PATTERN).item().name(),
        "minecraft:creeper_banner_pattern"
    );
}

#[test]
fn closing_returns_the_inputs() {
    let mut h = harness();
    h.put(SLOT_BANNER, stack("minecraft:white_banner", 1));
    h.put(SLOT_DYE, stack("minecraft:red_dye", 3));
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    let total: i32 = (0..36)
        .filter_map(|i| h.inventory.get(i).stack().map(ItemStack::count))
        .sum();
    assert_eq!(total, 4);
}
