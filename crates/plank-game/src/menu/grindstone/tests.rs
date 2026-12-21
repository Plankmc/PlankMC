//! Tests of the grindstone menu: disenchanting, curses, merging and the experience.

#![allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]

use super::*;
use crate::menu::click::ClickInput;
use crate::menu::workstation::harness::{Harness, stack};
use plank_items::registry::{Enchantments, Ref};

fn harness() -> Harness {
    let ctx = WorkContext::new(0, false, 0, 5);
    Harness::new(new_menu(1, ctx.clone()), ctx, 0)
}

fn id(name: &str) -> u32 {
    plank_mojang::testing::install_registries().expect("official server jar");
    Ref::<Enchantments>::from_name(name).expect(name).id()
}

fn enchanted(name: &str, list: &[(&str, i32)]) -> ItemStack {
    let mut stack = stack(name, 1);
    let levels: Vec<(u32, i32)> = list.iter().map(|(n, l)| (id(n), *l)).collect();
    set_enchantments(&mut stack, &levels);
    stack
}

fn levels(stack: &ItemStack) -> Vec<(u32, i32)> {
    enchantment_levels(stack, enchantment_component(stack))
}

fn repair_cost(stack: &ItemStack) -> i32 {
    stack
        .get(ComponentType::REPAIR_COST)
        .and_then(ComponentValue::as_int)
        .unwrap_or(0)
}

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), grindstone_menu_type());
    assert!(grindstone_menu_type().is_some());
    assert_eq!(menu.core.slots[SLOT_RESULT].kind, SlotKind::Result);
    assert!(!menu.core.slots[0].may_place(&stack("minecraft:stone", 1)));
    assert!(menu.core.slots[0].may_place(&stack("minecraft:diamond_sword", 1)));
    assert!(
        menu.core.slots[1].may_place(&enchanted("minecraft:stick", &[("minecraft:sharpness", 1)]))
    );
}

#[test]
fn one_item_loses_its_enchantments_but_keeps_curses() {
    let mut h = harness();
    h.put(
        SLOT_INPUT,
        enchanted(
            "minecraft:diamond_sword",
            &[
                ("minecraft:sharpness", 3),
                ("minecraft:vanishing_curse", 1),
                ("minecraft:unbreaking", 2),
            ],
        ),
    );
    let result = h.local(SLOT_RESULT);
    assert_eq!(levels(&result), vec![(id("minecraft:vanishing_curse"), 1)]);
    // One curse: the penalty is 2 * 0 + 1.
    assert_eq!(repair_cost(&result), 1);
}

/// Vanilla never overrides `canTakeItemForPickAll` for the grindstone: a double-click
/// elsewhere collects matching stacks including the result.
#[test]
fn double_click_collects_the_result() {
    let mut h = harness();
    h.put(
        SLOT_INPUT,
        enchanted("minecraft:enchanted_book", &[("minecraft:sharpness", 1)]),
    );
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.item().name(), "minecraft:book");
    h.menu().core.carried = result.copy_with_count(3);
    // Menu slot 3 is the first main-inventory slot (empty): double-click there.
    h.click(3, 0, ClickInput::PickupAll);
    assert_eq!(h.carried(), result.copy_with_count(4));
    assert!(h.local(SLOT_INPUT).is_empty());
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn an_item_without_enchantments_gives_nothing_alone() {
    let mut h = harness();
    h.put(SLOT_INPUT, stack("minecraft:diamond_sword", 1));
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn a_stack_of_two_gives_nothing() {
    let mut h = harness();
    let mut books = enchanted("minecraft:enchanted_book", &[("minecraft:sharpness", 1)]);
    books.set_count(2);
    h.put(SLOT_INPUT, books);
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn an_enchanted_book_becomes_a_plain_book() {
    let mut h = harness();
    h.put(
        SLOT_INPUT,
        enchanted("minecraft:enchanted_book", &[("minecraft:sharpness", 1)]),
    );
    let result = h.local(SLOT_RESULT);
    assert_eq!(result.item().name(), "minecraft:book");
    assert!(levels(&result).is_empty());
}

#[test]
fn two_tools_merge_durability_with_a_five_percent_bonus() {
    let mut h = harness();
    let mut a = stack("minecraft:diamond_sword", 1);
    a.set(ComponentType::DAMAGE, ComponentValue::Int(1000));
    let mut b = stack("minecraft:diamond_sword", 1);
    b.set(ComponentType::DAMAGE, ComponentValue::Int(1000));
    h.put(SLOT_INPUT, a);
    h.put(SLOT_ADDITIONAL, b);
    let result = h.local(SLOT_RESULT);
    // 561 + 561 + 78 (5 % of 1561) = 1200 remaining: damage 361.
    assert_eq!(result.damage(), 361);
    // Different items do not merge.
    let mut c = stack("minecraft:iron_sword", 1);
    c.set(ComponentType::DAMAGE, ComponentValue::Int(10));
    h.put(SLOT_ADDITIONAL, c);
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn merging_keeps_the_better_level_and_curses_of_both() {
    let mut h = harness();
    h.put(
        SLOT_INPUT,
        enchanted("minecraft:diamond_pickaxe", &[("minecraft:efficiency", 2)]),
    );
    h.put(
        SLOT_ADDITIONAL,
        enchanted(
            "minecraft:diamond_pickaxe",
            &[
                ("minecraft:efficiency", 4),
                ("minecraft:vanishing_curse", 1),
            ],
        ),
    );
    let result = h.local(SLOT_RESULT);
    // The non-curse enchantments are stripped after the merge; the curse stays.
    assert_eq!(levels(&result), vec![(id("minecraft:vanishing_curse"), 1)]);
}

#[test]
fn two_equal_stackable_items_stack() {
    let mut h = harness();
    let a = enchanted(
        "minecraft:enchanted_book",
        &[("minecraft:vanishing_curse", 1)],
    );
    h.put(SLOT_INPUT, a.clone());
    h.put(SLOT_ADDITIONAL, a);
    // Enchanted books stack to 1: they do not.
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn two_plain_books_merge_into_a_stack_of_two() {
    // The non-damageable branch: a stackable matching pair merges to a count of two.
    let result = compute_result(&stack("minecraft:book", 1), &stack("minecraft:book", 1));
    assert_eq!(result.item().name(), "minecraft:book");
    assert_eq!(result.count(), 2);
    // Unequal counts do not match, so the pair gives nothing.
    let mut two = stack("minecraft:book", 1);
    two.set_count(2);
    assert!(compute_result(&stack("minecraft:book", 1), &two).is_empty());
}

#[test]
fn oversized_single_item_gives_no_result() {
    // Case precedence: an oversized stack is refused before a lone item would be
    // disenchanted, and a lone unenchanted item gives nothing either.
    let lone = enchanted("minecraft:diamond_sword", &[("minecraft:sharpness", 1)]);
    assert!(compute_result(&lone.copy_with_count(2), &ItemStack::EMPTY).is_empty());
    assert!(compute_result(&ItemStack::EMPTY, &lone.copy_with_count(2)).is_empty());
    assert!(compute_result(&stack("minecraft:diamond_sword", 1), &ItemStack::EMPTY).is_empty());
    assert!(compute_result(&ItemStack::EMPTY, &ItemStack::EMPTY).is_empty());
}

#[test]
fn merging_two_intact_tools_clamps_the_damage_at_zero() {
    // The bonus can push the combined remaining use past the cap: damage clamps to 0.
    let result = compute_result(
        &stack("minecraft:diamond_sword", 1),
        &stack("minecraft:diamond_sword", 1),
    );
    assert_eq!(result.damage(), 0);
    assert_eq!(result.max_damage(), Some(1561));
}

#[test]
fn taking_drops_experience_plays_the_event_and_empties_the_inputs() {
    let mut h = harness();
    h.put(
        SLOT_INPUT,
        enchanted("minecraft:diamond_sword", &[("minecraft:sharpness", 5)]),
    );
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(!h.carried().is_empty());
    assert!(h.local(SLOT_INPUT).is_empty());
    let effects = h.ctx.take_effects();
    // Sharpness 5 costs 1 + 11 * 4 = 45 at the minimum: 23 + [0, 23).
    match effects.as_slice() {
        [
            WorkEffect::ExperienceOrbs(amount),
            WorkEffect::LevelEvent(1042),
        ] => {
            assert!((23..46).contains(amount), "{amount}");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn curses_give_no_experience() {
    let mut h = harness();
    h.put(
        SLOT_INPUT,
        enchanted(
            "minecraft:diamond_sword",
            &[("minecraft:vanishing_curse", 1)],
        ),
    );
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert_eq!(h.ctx.take_effects(), vec![WorkEffect::LevelEvent(1042)]);
}

#[test]
fn quick_move_fills_the_inputs_then_the_other_inventory_half() {
    let mut h = harness();
    h.give(
        0,
        enchanted("minecraft:diamond_sword", &[("minecraft:sharpness", 1)]),
    );
    // Hotbar slot 0 is menu slot 30.
    h.click(30, 0, ClickInput::QuickMove);
    assert!(!h.local(SLOT_INPUT).is_empty());
    // Closing gives the item back.
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    assert!(h.inventory.get(0).stack().is_some());
}
