//! Tests of the enchanting table menu: the bookshelf count, the offers, the button click and
//! the quick move.

use plank_items::{ComponentType, ComponentValue};

use super::*;
use crate::blocks::families::state;
use crate::menu::click::ClickInput;
use crate::menu::workstation::enchantment_levels;
use crate::menu::workstation::harness::{Harness, stack};

fn harness(levels: i32, seed: i32, bookshelves: i32) -> Harness {
    let ctx = WorkContext::new(levels, false, 0, 99);
    ctx.lock().bookshelves = bookshelves;
    Harness::new(new_menu(1, ctx.clone(), seed), ctx, levels)
}

fn costs(h: &mut Harness) -> Vec<i32> {
    h.data()[0..3].to_vec()
}

#[test]
fn layout_and_type() {
    let menu = new_menu(1, WorkContext::default(), 5);
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), enchanting_menu_type());
    assert!(enchanting_menu_type().is_some());
    assert_eq!(menu.logic.data_slots().len(), 10);
    assert_eq!(menu.logic.data_slots()[3], 5);
    assert_eq!(
        menu.core.slots[2],
        Slot::new(Source::Inventory, 9, SlotKind::Plain)
    );
}

#[test]
fn bookshelf_offsets_are_the_ring_at_distance_two() {
    let offsets: Vec<_> = bookshelf_offsets().collect();
    assert_eq!(offsets.len(), 32);
    assert!(offsets.iter().all(|&(dx, dy, dz)| {
        (0..=1).contains(&dy) && dx.abs().max(dz.abs()) == 2 && dx.abs() <= 2 && dz.abs() <= 2
    }));
}

#[test]
fn a_bookshelf_needs_a_clear_block_between() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let shelf = state::default_of("minecraft:bookshelf").unwrap();
    let air = state::default_of("minecraft:air").unwrap();
    let stone = state::default_of("minecraft:stone").unwrap();
    // One shelf at (2, 0, 0) with air at (1, 0, 0), one at (-2, 1, 2) with stone at (-1, 1, 1).
    let world = |dx: i32, dy: i32, dz: i32| match (dx, dy, dz) {
        (2, 0, 0) | (-2, 1, 2) => shelf,
        (-1, 1, 1) => stone,
        _ => air,
    };
    assert_eq!(count_bookshelves(&world), 1);
    let blocked = |dx: i32, dy: i32, dz: i32| match (dx, dy, dz) {
        (2, 0, 0) => shelf,
        (1, 0, 0) => stone,
        _ => air,
    };
    assert_eq!(count_bookshelves(&blocked), 0);
}

#[test]
fn costs_follow_the_slot_and_the_bookshelves() {
    for seed in 0..50 {
        let mut random = JavaRandom::new(seed);
        let one = enchantment_cost(&mut random, 0, 15, true);
        let two = enchantment_cost(&mut random, 1, 15, true);
        let three = enchantment_cost(&mut random, 2, 15, true);
        // 8 + 1 + 7 + 15 = 31 at most for the roll; the third button is at least 30.
        assert!((1..=10).contains(&one), "{one}");
        assert!((1..=21).contains(&two), "{two}");
        assert!((30..=31).contains(&three), "{three}");
    }
    let mut random = JavaRandom::new(1);
    assert_eq!(enchantment_cost(&mut random, 0, 15, false), 0);
}

#[test]
fn cost_draws_are_capped_before_the_second_draw_in_order() {
    // Draw order matters: the first draw (bound 8), then the shelves part, then the
    // second draw bounded by the capped shelf count plus one. Replaying those draws
    // independently pins both the bounds and the cap placement.
    for (seed, shelves) in [(7_i64, 15_i32), (12345, 3), (99, 40), (-5, 0)] {
        let capped = shelves.min(15);
        let mut replay = JavaRandom::new(seed);
        let mut expected = [0; 3];
        for (button, slot_cost) in expected.iter_mut().enumerate() {
            let roll = replay.next_int(8) + 1 + (capped >> 1) + replay.next_int(capped + 1);
            *slot_cost = match button {
                0 => (roll / 3).max(1),
                1 => roll * 2 / 3 + 1,
                _ => roll.max(capped * 2),
            };
        }
        let mut random = JavaRandom::new(seed);
        let actual = [
            enchantment_cost(&mut random, 0, shelves, true),
            enchantment_cost(&mut random, 1, shelves, true),
            enchantment_cost(&mut random, 2, shelves, true),
        ];
        assert_eq!(actual, expected, "seed {seed} shelves {shelves}");
    }
    // Over the cap behaves exactly like the cap value for the same seed.
    let mut capped = JavaRandom::new(7);
    let mut over = JavaRandom::new(7);
    assert_eq!(
        enchantment_cost(&mut over, 2, 40, true),
        enchantment_cost(&mut capped, 2, 15, true)
    );
}

#[test]
fn a_button_past_the_third_uses_the_third_cost_case() {
    let mut third = JavaRandom::new(42);
    let mut past_third = JavaRandom::new(42);
    assert_eq!(
        enchantment_cost(&mut past_third, 7, 15, true),
        enchantment_cost(&mut third, 2, 15, true)
    );
}

#[test]
fn offers_need_an_enchantable_item() {
    let mut h = harness(30, 1234, 15);
    assert_eq!(costs(&mut h), vec![0, 0, 0]);
    h.put(SLOT_ITEM, stack("minecraft:diamond_sword", 1));
    let offered = costs(&mut h);
    assert!(
        offered[0] >= 1 && offered[1] >= 2 && offered[2] >= 3,
        "{offered:?}"
    );
    assert!(offered[2] >= 30);
    let data = h.data();
    // At least the last button has a clue; every clue is a registry id and a level.
    assert!(data[6] >= 0 && data[9] >= 1, "{data:?}");
    // The same item and seed give the same offers.
    let mut other = harness(30, 1234, 15);
    other.put(SLOT_ITEM, stack("minecraft:diamond_sword", 1));
    assert_eq!(other.data(), data);
    // A stick has no enchantability.
    h.put(SLOT_ITEM, stack("minecraft:stick", 1));
    assert_eq!(costs(&mut h), vec![0, 0, 0]);
    assert_eq!(&h.data()[4..], &[-1, -1, -1, -1, -1, -1]);
}

#[test]
fn a_button_enchants_and_spends_levels_and_lapis() {
    let mut h = harness(30, 777, 15);
    h.put(SLOT_ITEM, stack("minecraft:diamond_sword", 1));
    h.put(SLOT_LAPIS, stack("minecraft:lapis_lazuli", 5));
    let before = h.data();
    let clue_id = before[6];
    let clue_level = before[9];
    assert!(clue_id >= 0);
    assert!(h.with_logic(|core, logic, access| {
        let player = PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 30,
        };
        logic.click_button(core, access, &player, 2, &mut MenuOutput::default())
    }));
    let item = h.local(SLOT_ITEM);
    let enchantments = enchantment_levels(&item, ComponentType::ENCHANTMENTS);
    assert!(!enchantments.is_empty());
    assert!(
        enchantments
            .iter()
            .any(|&(id, level)| i64::from(id) == i64::from(clue_id) && level >= clue_level),
        "{enchantments:?} must hold the clue {clue_id} {clue_level}"
    );
    assert_eq!(h.local(SLOT_LAPIS).count(), 2);
    let effects = h.ctx.take_effects();
    assert!(matches!(
        effects[0],
        WorkEffect::EnchantPerformed { levels: 3, .. }
    ));
    assert!(matches!(effects[1], WorkEffect::Sound { .. }));
    // The item is enchanted now: no offers.
    assert_eq!(costs(&mut h), vec![0, 0, 0]);
    // The new seed is the one the effect carries.
    if let WorkEffect::EnchantPerformed { seed, .. } = effects[0] {
        assert_eq!(h.data()[3], seed);
    }
}

/// A performed enchantment records the enchanted-item award (item and levels paid) for
/// the menu output.
#[test]
fn a_button_records_the_enchanted_award() {
    let mut h = harness(30, 777, 15);
    h.put(SLOT_ITEM, stack("minecraft:diamond_sword", 1));
    h.put(SLOT_LAPIS, stack("minecraft:lapis_lazuli", 5));
    let mut out = crate::menu::MenuOutput::default();
    assert!(h.with_logic(|core, logic, access| {
        let player = PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 30,
        };
        logic.click_button(core, access, &player, 2, &mut out)
    }));
    assert_eq!(out.awards.len(), 1, "{:?}", out.awards);
    match &out.awards[0] {
        crate::menu::MenuAward::EnchantedItem { item, levels, .. } => {
            assert_eq!(item.item().name(), "minecraft:diamond_sword");
            assert_eq!(*levels, 3);
        }
        other @ crate::menu::MenuAward::BrewedPotion { .. } => {
            panic!("not an enchanted award: {other:?}")
        }
    }
}

#[test]
fn a_button_needs_levels_and_lapis() {
    let mut h = harness(30, 777, 15);
    h.put(SLOT_ITEM, stack("minecraft:diamond_sword", 1));
    let press = |h: &mut Harness, levels: i32, button: i32| {
        h.ctx.refresh(levels, false);
        h.with_logic(|core, logic, access| {
            let player = PlayerState {
                creative: false,
                spectator: false,
                present: true,
                immobile: false,
                levels,
            };
            logic.click_button(core, access, &player, button, &mut MenuOutput::default())
        })
    };
    // No lapis.
    assert!(!press(&mut h, 30, 0));
    h.put(SLOT_LAPIS, stack("minecraft:lapis_lazuli", 1));
    // Not enough lapis for the third button.
    assert!(!press(&mut h, 30, 2));
    // Not enough levels.
    assert!(!press(&mut h, 0, 0));
    // A button that does not exist.
    assert!(!press(&mut h, 30, 3));
    assert!(!press(&mut h, 30, -1));
    assert!(press(&mut h, 30, 0));
    assert!(h.local(SLOT_LAPIS).is_empty());
}

#[test]
fn a_book_becomes_an_enchanted_book() {
    let mut h = harness(30, 31, 15);
    h.put(SLOT_ITEM, stack("minecraft:book", 1));
    h.put(SLOT_LAPIS, stack("minecraft:lapis_lazuli", 3));
    assert!(costs(&mut h)[2] > 0);
    assert!(h.with_logic(|core, logic, access| {
        let player = PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 30,
        };
        logic.click_button(core, access, &player, 2, &mut MenuOutput::default())
    }));
    let item = h.local(SLOT_ITEM);
    assert_eq!(item.item().name(), "minecraft:enchanted_book");
    assert!(!enchantment_levels(&item, ComponentType::STORED_ENCHANTMENTS).is_empty());
    assert!(matches!(
        item.get(ComponentType::ENCHANTMENTS),
        None | Some(ComponentValue::Enchantments(_))
    ));
}

#[test]
fn quick_move_sends_lapis_to_its_slot_and_one_item_to_the_table() {
    let mut h = harness(30, 1, 0);
    h.give(0, stack("minecraft:lapis_lazuli", 10));
    h.give(1, stack("minecraft:diamond_sword", 1));
    h.give(2, stack("minecraft:iron_sword", 1));
    // Hotbar slots 0-2 are menu slots 29-31.
    h.click(29, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_LAPIS).count(), 10);
    h.click(30, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_ITEM).item().name(), "minecraft:diamond_sword");
    // The item slot is taken: the second sword stays.
    h.click(31, 0, ClickInput::QuickMove);
    assert_eq!(h.local(SLOT_ITEM).item().name(), "minecraft:diamond_sword");
    assert!(!h.slot(31).is_empty());
    // Only lapis goes in the lapis slot.
    assert!(!h.menu().core.slots[SLOT_LAPIS].may_place(&stack("minecraft:stone", 1)));
}

#[test]
fn closing_returns_the_item_and_the_lapis() {
    let mut h = harness(30, 1, 0);
    h.put(SLOT_ITEM, stack("minecraft:diamond_sword", 1));
    h.put(SLOT_LAPIS, stack("minecraft:lapis_lazuli", 4));
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &h.player, &mut out);
    let held: Vec<_> = (0..36)
        .filter_map(|i| {
            h.inventory
                .get(i)
                .stack()
                .map(|s| (s.item().name(), s.count()))
        })
        .collect();
    assert!(held.contains(&("minecraft:diamond_sword", 1)));
    assert!(held.contains(&("minecraft:lapis_lazuli", 4)));
}
