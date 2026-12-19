//! Tests of the stonecutter menu: the recipe list, the selection, taking and quick moves.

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

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), stonecutter_menu_type());
    assert!(stonecutter_menu_type().is_some());
    assert_eq!(menu.logic.data_slots(), vec![0]);
}

#[test]
fn stone_lists_its_recipes_in_registry_order() {
    let list = recipes_for(&stack("minecraft:stone", 1));
    let names: Vec<_> = list.iter().map(|s| s.item().name()).collect();
    assert!(names.contains(&"minecraft:stone_bricks"));
    assert!(names.contains(&"minecraft:stone_slab"));
    assert!(names.contains(&"minecraft:stone_stairs"));
    assert!(recipes_for(&stack("minecraft:dirt", 1)).is_empty());
    assert!(recipes_for(&ItemStack::EMPTY).is_empty());
    assert!(accepts_input(&stack("minecraft:stone", 1)));
    assert!(!accepts_input(&stack("minecraft:dirt", 1)));
}

#[test]
fn a_button_selects_a_recipe_and_fills_the_result() {
    let mut h = harness();
    h.put(SLOT_INPUT, stack("minecraft:stone", 5));
    assert_eq!(h.data(), vec![-1]);
    assert!(h.local(SLOT_RESULT).is_empty());
    let expected = recipes_for(&stack("minecraft:stone", 1));
    assert!(press(&mut h, 1));
    assert_eq!(h.data(), vec![1]);
    assert_eq!(h.local(SLOT_RESULT).item(), expected[1].item());
    assert_eq!(h.local(SLOT_RESULT).count(), expected[1].count());
    // The same button again is refused; an invalid one is accepted without effect.
    assert!(!press(&mut h, 1));
    assert!(press(&mut h, 99));
    assert_eq!(h.data(), vec![1]);
    assert!(press(&mut h, -1));
    assert_eq!(h.data(), vec![1]);
}

#[test]
fn changing_the_input_item_resets_the_selection_but_the_count_does_not() {
    let mut h = harness();
    h.put(SLOT_INPUT, stack("minecraft:stone", 5));
    assert!(press(&mut h, 0));
    h.put(SLOT_INPUT, stack("minecraft:stone", 3));
    assert_eq!(h.data(), vec![0]);
    assert!(!h.local(SLOT_RESULT).is_empty());
    h.put(SLOT_INPUT, stack("minecraft:cobblestone", 3));
    assert_eq!(h.data(), vec![-1]);
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn taking_the_result_uses_one_input_and_plays_the_sound_once_per_tick() {
    let mut h = harness();
    h.put(SLOT_INPUT, stack("minecraft:stone", 2));
    assert!(press(&mut h, 0));
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(!h.carried().is_empty());
    assert_eq!(h.local(SLOT_INPUT).count(), 1);
    // The result is refilled while input remains.
    assert!(!h.local(SLOT_RESULT).is_empty());
    assert_eq!(h.ctx.take_effects().len(), 1);
    // Taking again in the same tick: no second sound.
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert!(h.local(SLOT_INPUT).is_empty());
    assert!(h.local(SLOT_RESULT).is_empty());
    assert!(h.ctx.take_effects().is_empty());
    assert_eq!(h.data(), vec![-1]);
}

#[test]
fn quick_move_sends_cuttable_items_to_the_input_and_others_across() {
    let mut h = harness();
    h.give(0, stack("minecraft:stone", 10));
    h.give(1, stack("minecraft:dirt", 10));
    // Hotbar slot 0 is menu slot 29.
    h.click(29, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_INPUT).count(), 10);
    // Dirt goes from the hotbar to the main inventory.
    h.click(30, 0, ClickInput::QuickMove);
    assert!(h.slot(30).is_empty());
}

/// Vanilla's `quickMoveStack` for the result: after `onTake`, the part that did not fit is
/// dropped at the player's feet (`player.drop(stack, false, PREDICTED)`), never overwritten
/// when the result slot is refilled.
#[test]
fn shift_clicking_the_result_drops_what_does_not_fit() {
    let mut h = harness();
    h.put(SLOT_INPUT, stack("minecraft:stone", 10));
    let recipes = recipes_for(&stack("minecraft:stone", 1));
    let slab = recipes
        .iter()
        .position(|r| r.item() == stack("minecraft:stone_slab", 1).item())
        .expect("the slab recipe");
    assert!(press(&mut h, slab as i32));
    assert_eq!(h.local(SLOT_RESULT), stack("minecraft:stone_slab", 2));
    // A full inventory with room for exactly one more slab.
    for index in 0..36 {
        h.give(index, stack("minecraft:dirt", 64));
    }
    h.give(8, stack("minecraft:stone_slab", 63));
    let out = h.click(SLOT_RESULT as i32, 0, ClickInput::QuickMove);
    assert_eq!(
        h.inventory.stack(8),
        Some(stack("minecraft:stone_slab", 64))
    );
    assert_eq!(h.local(SLOT_INPUT), stack("minecraft:stone", 9));
    assert_eq!(h.local(SLOT_RESULT), stack("minecraft:stone_slab", 2));
    assert_eq!(out.drops.len(), 1, "{:?}", out.drops);
    assert_eq!(out.drops[0].stack, stack("minecraft:stone_slab", 1));
    assert!(!out.drops[0].thrown_from_hand);
    assert!(out.drops[0].predicted);
}

/// The result slot's `onTake` awards `crafted` by the stack it is handed: the whole result
/// for a pickup, the remainder for a quick move (which then drops that remainder).
#[test]
fn taking_the_result_notes_the_crafted_count() {
    let book = crate::menu::crafting::CraftingContext::new(crate::recipe::book::RecipeBook::new(
        crate::recipe::manager(),
    ));
    let ctx = WorkContext::new(0, false, 0, 1);
    ctx.set_book(book.clone());
    let mut h = Harness::new(new_menu(1, ctx.clone()), ctx, 0);
    h.put(SLOT_INPUT, stack("minecraft:stone", 10));
    let recipes = recipes_for(&stack("minecraft:stone", 1));
    let slab = recipes
        .iter()
        .position(|r| r.item() == stack("minecraft:stone_slab", 1).item())
        .expect("the slab recipe");
    assert!(press(&mut h, slab as i32));
    h.click(SLOT_RESULT as i32, 0, ClickInput::Pickup);
    assert_eq!(
        book.lock().book.take_pending_results(),
        [stack("minecraft:stone_slab", 2)]
    );
    // A shift-click that moves one of the two slabs: `onTake` gets the remainder.
    for index in 0..36 {
        h.give(index, stack("minecraft:dirt", 64));
    }
    h.give(8, stack("minecraft:stone_slab", 63));
    h.click(SLOT_RESULT as i32, 0, ClickInput::QuickMove);
    assert_eq!(
        book.lock().book.take_pending_results(),
        [stack("minecraft:stone_slab", 1)]
    );
}

#[test]
fn closing_returns_the_input() {
    let mut h = harness();
    h.put(SLOT_INPUT, stack("minecraft:stone", 4));
    assert!(press(&mut h, 0));
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    let total: i32 = (0..36)
        .filter_map(|i| h.inventory.get(i).stack().map(ItemStack::count))
        .sum();
    assert_eq!(total, 4);
}

#[test]
fn selecting_sends_everything_before_the_result_is_filled() {
    // Paper: the index is stored, `sendAllDataToRemote` runs (with the off-hand resend), then
    // the result slot is filled and reaches the client with the next broadcast.
    let mut h = harness();
    h.put(SLOT_INPUT, stack("minecraft:stone", 3));
    let mut out = MenuOutput::default();
    let accepted = h.with_logic(|core, logic, access| {
        let player = PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        };
        logic.click_button(core, access, &player, 1, &mut out)
    });
    assert!(accepted);
    match &out.packets[..] {
        [
            MenuPacket::SetContent { items, .. },
            MenuPacket::SetData { value: 1, .. },
            MenuPacket::OffHand,
        ] => {
            assert!(items[SLOT_RESULT].is_empty());
        }
        other => panic!("unexpected packets {other:?}"),
    }
    assert!(!h.local(SLOT_RESULT).is_empty());
}
