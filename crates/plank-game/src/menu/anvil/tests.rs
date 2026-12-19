//! Tests of the anvil menu: the price table, the too-expensive rules, renaming and taking the
//! result.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use plank_items::registry::{Enchantments, Ref};
use plank_items::{ComponentType, ComponentValue, ItemStack};

use super::*;
use crate::menu::click::ClickInput;
use crate::menu::workstation::harness::{Harness, stack};

fn harness(levels: i32) -> Harness {
    let ctx = WorkContext::new(levels, false, 0, 0);
    Harness::new(new_menu(1, ctx.clone()), ctx, levels)
}

fn enchant_id(name: &str) -> u32 {
    plank_mojang::testing::install_registries().expect("official server jar");
    Ref::<Enchantments>::from_name(name).expect(name).id()
}

fn damaged(name: &str, damage: i32) -> ItemStack {
    let mut stack = stack(name, 1);
    stack.set(ComponentType::DAMAGE, ComponentValue::Int(damage));
    stack
}

fn enchanted(name: &str, list: &[(&str, i32)]) -> ItemStack {
    let mut stack = stack(name, 1);
    let levels: Levels = list.iter().map(|(n, l)| (enchant_id(n), *l)).collect();
    set_enchantments(&mut stack, &levels);
    stack
}

fn levels_of(stack: &ItemStack) -> Vec<(u32, i32)> {
    enchantment_levels(stack, enchantment_component(stack))
}

fn name_of(stack: &ItemStack) -> Option<String> {
    match stack.get(ComponentType::CUSTOM_NAME) {
        Some(ComponentValue::Text(text)) => text
            .component()
            .map(plank_types::TextComponent::to_plain_string),
        _ => None,
    }
}

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), anvil_menu_type());
    assert!(anvil_menu_type().is_some());
    assert_eq!(
        menu.core.slots[SLOT_RESULT].kind,
        SlotKind::LevelResult { cost: 0 }
    );
    assert_eq!(
        menu.core.slots[3],
        Slot::new(Source::Inventory, 9, SlotKind::Plain)
    );
    assert_eq!(
        menu.core.slots[38],
        Slot::new(Source::Inventory, 8, SlotKind::Plain)
    );
}

/// Vanilla never overrides `canTakeItemForPickAll` for the anvil: a double-click elsewhere
/// collects the result when its level cost is payable (`mayPickup`), and not when it is not.
#[test]
fn double_click_collects_the_result_when_the_cost_is_payable() {
    let renamed = |h: &mut Harness| {
        h.put(SLOT_INPUT, stack("minecraft:stone", 1));
        assert!(h.with_logic(|core, logic, access| logic.rename_item(
            core,
            access,
            "Excalibur",
            &mut MenuOutput::default()
        )));
        h.local(SLOT_RESULT)
    };
    let mut h = harness(10);
    let result = renamed(&mut h);
    assert!(!result.is_empty(), "a rename result exists");
    h.menu().core.carried = result.copy_with_count(3);
    // Menu slot 3 is the first main-inventory slot (empty): double-click there.
    h.click(3, 0, ClickInput::PickupAll);
    assert_eq!(h.carried(), result.copy_with_count(4));
    assert!(h.local(SLOT_INPUT).is_empty());
    assert!(h.local(SLOT_RESULT).is_empty());

    let mut h = harness(0);
    let result = renamed(&mut h);
    h.menu().core.carried = result.copy_with_count(3);
    h.click(3, 0, ClickInput::PickupAll);
    assert_eq!(h.carried(), result.copy_with_count(3));
    assert_eq!(h.local(SLOT_RESULT), result);
}

#[test]
fn increased_repair_cost_doubles_and_adds_one() {
    assert_eq!(increased_repair_cost(0), 1);
    assert_eq!(increased_repair_cost(1), 3);
    assert_eq!(increased_repair_cost(3), 7);
    assert_eq!(increased_repair_cost(i32::MAX), i32::MAX);
}

#[test]
fn names_are_filtered_and_limited() {
    assert_eq!(validate_name("Hi\u{7}\u{a7}x").as_deref(), Some("Hix"));
    assert_eq!(validate_name(&"a".repeat(50)).map(|n| n.len()), Some(50));
    assert_eq!(validate_name(&"a".repeat(51)), None);
}

#[test]
fn renaming_costs_one_level_and_keeps_the_prior_work() {
    let mut h = harness(5);
    h.put(SLOT_INPUT, stack("minecraft:diamond_sword", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.data(), vec![0]);
    assert!(h.with_logic(|core, logic, access| logic.rename_item(
        core,
        access,
        "Excalibur",
        &mut MenuOutput::default()
    )));
    let result = h.local(SLOT_RESULT);
    assert_eq!(name_of(&result).as_deref(), Some("Excalibur"));
    assert_eq!(h.data(), vec![1]);
    // A rename alone does not raise the repair cost.
    assert_eq!(repair_cost(&result), 0);
    // The same name again changes nothing.
    assert!(!h.with_logic(|core, logic, access| logic.rename_item(
        core,
        access,
        "Excalibur",
        &mut MenuOutput::default()
    )));
}

#[test]
fn removing_a_custom_name_costs_one_level() {
    let mut h = harness(5);
    let mut sword = stack("minecraft:diamond_sword", 1);
    sword.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(Text::literal("Old"))),
    );
    h.put(SLOT_INPUT, sword);
    assert_eq!(h.data(), vec![1]);
    let result = h.local(SLOT_RESULT);
    assert!(!result.is_empty());
    assert_eq!(name_of(&result), None);
}

#[test]
fn repair_with_material_restores_a_quarter_per_item() {
    let mut h = harness(30);
    // Max damage 1561: a quarter is 390.
    h.put(SLOT_INPUT, damaged("minecraft:diamond_sword", 500));
    h.put(SLOT_ADDITION, stack("minecraft:diamond", 3));
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.damage(), 0);
    assert_eq!(h.data(), vec![2]);
    assert_eq!(repair_cost(&result), 1);
    // Two diamonds are used; the third stays.
    let slot = h.menu().core.slots[SLOT_RESULT];
    assert_eq!(slot.kind, SlotKind::LevelResult { cost: 2 });
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert_eq!(h.carried().item().name(), "minecraft:diamond_sword");
    assert_eq!(h.local(SLOT_ADDITION).count(), 1);
    assert!(h.local(SLOT_INPUT).is_empty());
    let effects = h.ctx.take_effects();
    assert_eq!(
        effects,
        vec![WorkEffect::ChargeLevels(2), WorkEffect::AnvilUsed]
    );
}

#[test]
fn combining_two_tools_adds_the_remaining_durability_and_twelve_percent() {
    let mut h = harness(30);
    h.put(SLOT_INPUT, damaged("minecraft:diamond_sword", 1000));
    h.put(SLOT_ADDITION, damaged("minecraft:diamond_sword", 1000));
    let result = h.local(SLOT_RESULT);
    // 561 + (561 + 187) = 1309 remaining of 1561.
    assert_eq!(result.damage(), 252);
    assert_eq!(h.data(), vec![2]);
}

#[test]
fn a_book_merges_enchantments_and_prices_them() {
    let mut h = harness(30);
    h.put(
        SLOT_INPUT,
        enchanted("minecraft:diamond_sword", &[("minecraft:sharpness", 2)]),
    );
    h.put(
        SLOT_ADDITION,
        enchanted("minecraft:enchanted_book", &[("minecraft:sharpness", 2)]),
    );
    let result = h.local(SLOT_RESULT);
    assert_eq!(
        levels_of(&result),
        vec![(enchant_id("minecraft:sharpness"), 3)]
    );
    // Sharpness costs 1 (half of 1 is clamped to 1) per level: 3 levels.
    assert_eq!(h.data(), vec![3]);
    assert_eq!(repair_cost(&result), 1);
}

#[test]
fn incompatible_enchantments_cost_a_level_and_are_dropped() {
    let mut h = harness(30);
    h.put(
        SLOT_INPUT,
        enchanted("minecraft:diamond_sword", &[("minecraft:sharpness", 2)]),
    );
    h.put(
        SLOT_ADDITION,
        enchanted("minecraft:enchanted_book", &[("minecraft:smite", 2)]),
    );
    // Smite conflicts with sharpness and nothing else is compatible: no result.
    assert!(h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.data(), vec![-1]);
    // With a second, compatible enchantment the conflict only adds a level to the price.
    h.put(
        SLOT_ADDITION,
        enchanted(
            "minecraft:enchanted_book",
            &[("minecraft:smite", 2), ("minecraft:unbreaking", 1)],
        ),
    );
    let result = h.local(SLOT_RESULT);
    assert_eq!(
        levels_of(&result),
        vec![
            (enchant_id("minecraft:sharpness"), 2),
            (enchant_id("minecraft:unbreaking"), 1)
        ]
    );
}

#[test]
fn a_book_cannot_go_on_an_item_that_does_not_support_it() {
    let mut h = harness(30);
    h.put(SLOT_INPUT, stack("minecraft:stick", 1));
    h.put(
        SLOT_ADDITION,
        enchanted("minecraft:enchanted_book", &[("minecraft:sharpness", 1)]),
    );
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn forty_levels_is_too_expensive_but_a_rename_is_capped_at_39() {
    let mut h = harness(50);
    let mut sword = damaged("minecraft:diamond_sword", 500);
    sword.set(ComponentType::REPAIR_COST, ComponentValue::Int(63));
    h.put(SLOT_INPUT, sword.clone());
    h.put(SLOT_ADDITION, stack("minecraft:diamond", 1));
    // 63 + 1 >= 40: too expensive.
    assert!(h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.data(), vec![64]);
    // A rename of a heavily worked item stays possible at 39.
    h.put(SLOT_ADDITION, ItemStack::EMPTY);
    h.with_logic(|core, logic, access| {
        logic.rename_item(core, access, "Name", &mut MenuOutput::default())
    });
    assert!(!h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.data(), vec![39]);
}

#[test]
fn taking_needs_the_levels() {
    let mut h = harness(1);
    h.put(SLOT_INPUT, damaged("minecraft:diamond_sword", 500));
    h.put(SLOT_ADDITION, stack("minecraft:diamond", 2));
    assert_eq!(h.data(), vec![2]);
    // One level is not enough for two.
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(h.carried().is_empty());
    assert!(!h.local(SLOT_RESULT).is_empty());
    assert!(h.ctx.take_effects().is_empty());
    h.player.levels = 2;
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(!h.carried().is_empty());
}

#[test]
fn a_rename_only_keeps_the_addition() {
    let mut h = harness(5);
    h.put(SLOT_INPUT, stack("minecraft:diamond_sword", 1));
    h.put(SLOT_ADDITION, stack("minecraft:stick", 1));
    // Nothing to do with a stick: no result.
    assert!(h.local(SLOT_RESULT).is_empty());
    h.put(SLOT_ADDITION, ItemStack::EMPTY);
    h.with_logic(|core, logic, access| {
        logic.rename_item(core, access, "A", &mut MenuOutput::default())
    });
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(!h.carried().is_empty());
}

#[test]
fn closing_returns_the_inputs() {
    let mut h = harness(5);
    h.put(SLOT_INPUT, stack("minecraft:diamond_sword", 1));
    h.put(SLOT_ADDITION, stack("minecraft:diamond", 3));
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    assert_eq!(h.inventory.get(0).stack().map(ItemStack::count), Some(1));
    let total: i32 = (0..36)
        .filter_map(|i| h.inventory.get(i).stack().cloned())
        .filter(|s| s.item().name() == "minecraft:diamond")
        .map(|s| s.count())
        .sum();
    assert_eq!(total, 3);
}

#[test]
fn quick_move_from_the_inventory_fills_the_inputs() {
    let mut h = harness(5);
    h.give(0, stack("minecraft:diamond_sword", 1));
    // Hotbar slot 0 is menu slot 30.
    h.click(30, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_INPUT).item().name(), "minecraft:diamond_sword");
}

/// How many `container_set_content` packets an output holds.
fn full_sends(out: &MenuOutput) -> usize {
    out.packets
        .iter()
        .filter(|p| matches!(p, MenuPacket::SetContent { .. }))
        .count()
}

#[test]
fn a_quick_move_into_an_empty_input_sends_everything_three_times() {
    // Paper repeats the full send once per container notification: `setItem`, `Slot.set`'s
    // `setChanged` and the empty-slot pass's own `setChanged`.
    let mut h = harness(5);
    h.give(0, stack("minecraft:diamond_sword", 1));
    let out = h.click(30, 0, ClickInput::QuickMove);
    assert_eq!(full_sends(&out), 3);
    let off_hands = out
        .packets
        .iter()
        .filter(|p| {
            matches!(
                p,
                MenuPacket::SetSlot {
                    container_id: 0,
                    ..
                }
            )
        })
        .count();
    assert_eq!(off_hands, 3);
}

#[test]
fn renaming_sends_the_changes_then_everything() {
    let mut h = harness(5);
    h.put(SLOT_INPUT, stack("minecraft:diamond_sword", 1));
    let mut out = MenuOutput::default();
    assert!(h.with_logic(|core, logic, access| logic.rename_item(
        core,
        access,
        "Excalibur",
        &mut out
    )));
    let kinds: Vec<&str> = out
        .packets
        .iter()
        .map(|p| match p {
            MenuPacket::SetSlot { .. } => "slot",
            MenuPacket::SetData { .. } => "data",
            MenuPacket::SetContent { .. } => "content",
            MenuPacket::OffHand => "off-hand",
            _ => "other",
        })
        .collect();
    // The result slot and the cost, then the full send.
    assert_eq!(kinds, ["slot", "data", "content", "data", "off-hand"]);
}

#[test]
fn a_denied_combination_shows_the_denied_cost_and_sends_nothing() {
    let mut h = harness(5);
    h.put(
        SLOT_INPUT,
        enchanted("minecraft:diamond_sword", &[("minecraft:sharpness", 2)]),
    );
    let mut out = MenuOutput::default();
    h.with_logic(|core, logic, access| {
        access.local[SLOT_ADDITION] = ItemSlot::from_stack(stack("minecraft:stick", 1));
        logic.slots_changed(core, access, &mut out);
    });
    // A stick neither repairs nor combines: Paper returns before its full send.
    assert_eq!(h.data(), vec![-1]);
    assert_eq!(full_sends(&out), 0);
}
