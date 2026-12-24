//! One test per click row and quick-move rule, with the exact packets the player receives.
//!
//! Every harness starts with window 0 synchronised the way a join leaves it:
//! `container_set_content` with state id 1, then Paper's off-hand slot with state id 2.
//! "Blind" clicks report no changed slots and an empty cursor, so the server answers with
//! every slot it changed (in slot order, one state id each) and the cursor.

use plank_items::hash::{HashedStackRef, hash_stack};
use plank_items::slot::RawStack;
use plank_items::{Error, ItemId, ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};

use super::super::slot::{Slot, SlotKind, Source};
use super::super::{
    Access, Menu, MenuCore, MenuLogic, MenuOutput, MenuPacket, MenuSoundPos, PlayerMenus,
    PlayerState, Storage,
};
use super::{Click, ClickInput, SLOT_CLICKED_OUTSIDE};
use crate::inventory::player::{ItemDrop, PlayerInventory, SLOT_HEAD, SLOT_OFFHAND};
use crate::menu::quick_move::chest_like_quick_move;

fn item(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(
        ItemId::from_name(&format!("minecraft:{name}")).expect(name),
        count,
    )
}

fn hashed(stack: &ItemStack) -> HashedStackRef<'static> {
    hash_stack(stack).expect("hashable")
}

fn set_slot(container_id: i32, state_id: i32, slot: i16, stack: ItemStack) -> MenuPacket {
    MenuPacket::SetSlot {
        container_id,
        state_id,
        slot,
        stack,
    }
}

struct Harness {
    menus: PlayerMenus,
    inv: PlayerInventory,
    player: PlayerState,
    chest: Vec<ItemSlot>,
    /// The level random of a click.
    random: crate::loot::random::LegacyRandom,
}

impl Harness {
    fn new() -> Self {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut h = Self {
            menus: PlayerMenus::new(),
            inv: PlayerInventory::new(),
            player: PlayerState {
                creative: false,
                spectator: false,
                present: true,
                immobile: false,
                levels: 0,
            },
            chest: vec![ItemSlot::Empty; 27],
            random: crate::loot::random::LegacyRandom::new(0),
        };
        h.join();
        h
    }

    /// Sets an inventory index, then joins again (fresh full send).
    fn with(mut self, index: usize, stack: ItemStack) -> Self {
        self.inv.set_stack(index, stack);
        self.join();
        self
    }

    fn join(&mut self) {
        self.menus = PlayerMenus::new();
        let mut out = MenuOutput::default();
        self.menus.send_all_data(&mut self.inv, None, &mut out);
    }

    fn state(&self) -> i32 {
        self.menus.container_menu().core.state_id()
    }

    fn carried(&self) -> &ItemStack {
        &self.menus.container_menu().core.carried
    }

    fn click_full(
        &mut self,
        state_id: i32,
        slot: i32,
        button: i32,
        input: ClickInput,
        changed: &[(i32, ItemStack)],
        carried: &ItemStack,
    ) -> MenuOutput {
        let click = Click {
            container_id: self.menus.container_menu().container_id(),
            state_id,
            slot,
            button,
            input,
            changed: changed.iter().map(|(s, st)| (*s, hashed(st))).collect(),
            carried: hashed(carried),
        };
        let mut out = MenuOutput::default();
        let external: Option<&mut dyn Storage> = if self.menus.open_menu().is_some() {
            Some(&mut self.chest)
        } else {
            None
        };
        self.menus.handle_click(
            &click,
            &mut self.inv,
            external,
            &self.player,
            true,
            &mut self.random,
            &mut out,
        );
        out
    }

    /// A click whose prediction is `changed` and `carried`.
    fn click(
        &mut self,
        slot: i32,
        button: i32,
        input: ClickInput,
        changed: &[(i32, ItemStack)],
        carried: &ItemStack,
    ) -> MenuOutput {
        let state = self.state();
        self.click_full(state, slot, button, input, changed, carried)
    }

    /// A click without predictions.
    fn blind(&mut self, slot: i32, button: i32, input: ClickInput) -> MenuOutput {
        self.click(slot, button, input, &[], &ItemStack::EMPTY)
    }

    fn open_chest(&mut self) -> MenuOutput {
        let id = self.menus.next_container_id();
        let mut slots: Vec<Slot> = (0..27)
            .map(|i| Slot::new(Source::External, i, SlotKind::Plain))
            .collect();
        slots.extend((9..36).map(|i| Slot::new(Source::Inventory, i, SlotKind::Plain)));
        slots.extend((0..9).map(|i| Slot::new(Source::Inventory, i, SlotKind::Plain)));
        let menu = Menu::new(MenuCore::new(id, slots), Vec::new(), Box::new(TestChest));
        let mut out = MenuOutput::default();
        self.menus
            .set_open(menu, &mut self.inv, None, &self.player, &mut out);
        self.menus
            .send_all_data(&mut self.inv, Some(&mut self.chest), &mut out);
        out
    }
}

/// A chest-like menu for the tests (W4-M provides the real ones).
#[derive(Debug)]
struct TestChest;

impl MenuLogic for TestChest {
    fn menu_type(&self) -> Option<i32> {
        Some(2)
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        chest_like_quick_move(core, access, index, 27, out)
    }
}

fn locked(name: &str, count: i32, slot: i8) -> ItemSlot {
    let mut nbt = Compound::new();
    nbt.insert("Slot", Tag::Byte(slot));
    nbt.insert("id", Tag::String(format!("minecraft:{name}")));
    nbt.insert("count", Tag::Int(count));
    ItemSlot::Locked(RawStack::new(nbt, &Error::invalid("test")))
}

// ---------------------------------------------------------------------------------------------
// Synchronisation
// ---------------------------------------------------------------------------------------------

#[test]
fn join_sends_content_then_off_hand() {
    let mut inv = PlayerInventory::new();
    inv.set_stack(SLOT_OFFHAND, item("shield", 1));
    inv.set_stack(0, item("stone", 3));
    let mut menus = PlayerMenus::new();
    let mut out = MenuOutput::default();
    menus.send_all_data(&mut inv, None, &mut out);
    let MenuPacket::SetContent {
        container_id,
        state_id,
        items,
        carried,
    } = &out.packets[0]
    else {
        panic!("{:?}", out.packets);
    };
    assert_eq!((*container_id, *state_id, items.len()), (0, 1, 46));
    assert_eq!(items[36], item("stone", 3));
    assert_eq!(items[45], item("shield", 1));
    assert!(carried.is_empty());
    assert_eq!(out.packets[1], set_slot(0, 2, 45, item("shield", 1)));
    assert_eq!(out.packets.len(), 2);
}

#[test]
fn correct_prediction_sends_nothing() {
    let mut h = Harness::new().with(9, item("stone", 10));
    let out = h.click(
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("stone", 10),
    );
    assert!(out.packets.is_empty(), "{:?}", out.packets);
    assert_eq!(h.carried(), &item("stone", 10));
    assert!(h.inv.stack(9).unwrap().is_empty());
    assert_eq!(h.state(), 2);
}

#[test]
fn wrong_carried_prediction_gets_cursor_only() {
    let mut h = Harness::new().with(9, item("stone", 10));
    let out = h.click(
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("stone", 9),
    );
    assert_eq!(out.packets, vec![MenuPacket::SetCursor(item("stone", 10))]);
}

#[test]
fn stale_state_id_forces_full_send() {
    let mut h = Harness::new().with(9, item("stone", 10));
    let out = h.click_full(
        77,
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("stone", 10),
    );
    assert!(matches!(
        &out.packets[0],
        MenuPacket::SetContent { state_id: 3, carried, .. } if *carried == item("stone", 10)
    ));
    assert_eq!(out.packets[1], set_slot(0, 4, 45, ItemStack::EMPTY));
    assert_eq!(out.packets.len(), 2);
}

#[test]
fn wrong_container_id_is_ignored() {
    let mut h = Harness::new().with(9, item("stone", 10));
    let click = Click {
        container_id: 5,
        state_id: 2,
        slot: 9,
        button: 0,
        input: ClickInput::Pickup,
        changed: Vec::new(),
        carried: HashedStackRef::default(),
    };
    let mut out = MenuOutput::default();
    h.menus.handle_click(
        &click,
        &mut h.inv,
        None,
        &h.player,
        true,
        &mut h.random,
        &mut out,
    );
    assert!(out.packets.is_empty());
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 10));
}

#[test]
fn negative_slot_is_ignored_and_updates_stay_suppressed() {
    let mut h = Harness::new().with(9, item("stone", 10));
    let out = h.blind(-5, 0, ClickInput::Swap);
    assert!(out.packets.is_empty());
    // Paper leaves remote updates suppressed: a tick broadcast sends nothing.
    h.inv.set_stack(10, item("dirt", 1));
    let mut out = MenuOutput::default();
    h.menus.tick(&mut h.inv, None, &mut out);
    assert!(out.packets.is_empty());
    // The next accepted click resumes them.
    let out = h.blind(-999, 0, ClickInput::Pickup);
    assert_eq!(out.packets, vec![set_slot(0, 3, 10, item("dirt", 1))]);
}

#[test]
fn spectator_click_is_skipped_and_resynced() {
    let mut h = Harness::new().with(9, item("stone", 10));
    h.player.spectator = true;
    let out = h.click(
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("stone", 10),
    );
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, 3, 9, item("stone", 10)),
            MenuPacket::SetCursor(ItemStack::EMPTY)
        ]
    );
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 10));
}

/// Paper's `isImmobile` guard: a dead, dying or sleeping player's clicks are ignored
/// outright (no click, no resync), unlike a spectator's skipped clicks above.
#[test]
fn immobile_click_is_ignored_entirely() {
    let mut h = Harness::new().with(9, item("stone", 10));
    h.player.immobile = true;
    for input in [ClickInput::Pickup, ClickInput::QuickMove, ClickInput::Throw] {
        let out = h.blind(9, 0, input);
        assert!(
            out.packets.is_empty() && out.drops.is_empty(),
            "{input:?}: {out:?}"
        );
        assert_eq!(h.inv.stack(9).unwrap(), item("stone", 10));
        assert!(h.carried().is_empty());
    }
}

#[test]
fn locked_slot_refuses_and_resyncs() {
    let mut h = Harness::new();
    h.inv.set(9, locked("stone", 5, 9));
    h.join();
    let out = h.click(
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("stone", 5),
    );
    assert!(h.inv.is_locked(9));
    assert!(h.carried().is_empty());
    let MenuPacket::SetContent {
        state_id, items, ..
    } = &out.packets[0]
    else {
        panic!("{:?}", out.packets);
    };
    assert_eq!((*state_id, items[9].clone()), (3, item("stone", 5)));
    assert_eq!(out.packets[1], set_slot(0, 4, 45, ItemStack::EMPTY));
    assert!(out.refused_locked);
    // Swapping with a locked hotbar slot is refused as well.
    h.inv.set(0, locked("dirt", 1, 0));
    h.inv.set_stack(10, item("stone", 1));
    let out = h.blind(10, 0, ClickInput::Swap);
    assert!(out.refused_locked);
    assert!(h.inv.is_locked(0));
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 1));
}

#[test]
fn locked_slot_is_occupied_for_quick_moves() {
    let mut h = Harness::new();
    for i in 0..9 {
        h.inv.set(i, locked("stone", 5, i8::try_from(i).unwrap()));
    }
    h.inv.set_stack(9, item("stone", 5));
    h.join();
    let out = h.blind(9, 0, ClickInput::QuickMove);
    assert!(out.packets.is_empty());
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 5));
}

// ---------------------------------------------------------------------------------------------
// PICKUP
// ---------------------------------------------------------------------------------------------

#[test]
fn pickup_half_rounds_up() {
    let mut h = Harness::new().with(9, item("stone", 7));
    let out = h.blind(9, 1, ClickInput::Pickup);
    assert_eq!(h.carried(), &item("stone", 4));
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, 3, 9, item("stone", 3)),
            MenuPacket::SetCursor(item("stone", 4))
        ]
    );
}

#[test]
fn place_one_then_all_into_empty_slot() {
    let mut h = Harness::new().with(9, item("stone", 5));
    h.blind(9, 0, ClickInput::Pickup);
    h.click(
        10,
        1,
        ClickInput::Pickup,
        &[(10, item("stone", 1))],
        &item("stone", 4),
    );
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 1));
    h.click(
        10,
        0,
        ClickInput::Pickup,
        &[(10, item("stone", 5))],
        &ItemStack::EMPTY,
    );
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 5));
    assert!(h.carried().is_empty());
}

#[test]
fn pickup_merges_up_to_the_stack_limit() {
    let mut h = Harness::new()
        .with(9, item("ender_pearl", 10))
        .with(10, item("ender_pearl", 10));
    h.blind(9, 0, ClickInput::Pickup);
    h.blind(10, 0, ClickInput::Pickup);
    assert_eq!(h.inv.stack(10).unwrap(), item("ender_pearl", 16));
    assert_eq!(h.carried(), &item("ender_pearl", 4));
}

#[test]
fn pickup_swaps_different_items() {
    let mut h = Harness::new()
        .with(9, item("stone", 5))
        .with(10, item("dirt", 3));
    h.blind(9, 0, ClickInput::Pickup);
    let out = h.blind(10, 0, ClickInput::Pickup);
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 5));
    assert_eq!(h.carried(), &item("dirt", 3));
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, 4, 10, item("stone", 5)),
            MenuPacket::SetCursor(item("dirt", 3))
        ]
    );
}

#[test]
fn armor_slot_pickup_resends_slot_and_result() {
    let mut h = Harness::new().with(9, item("iron_helmet", 1));
    h.click(
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("iron_helmet", 1),
    );
    let out = h.click(
        5,
        0,
        ClickInput::Pickup,
        &[(5, item("iron_helmet", 1))],
        &ItemStack::EMPTY,
    );
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, 3, 5, item("iron_helmet", 1)),
            set_slot(0, 4, 0, ItemStack::EMPTY),
        ]
    );
    assert_eq!(h.inv.stack(SLOT_HEAD).unwrap(), item("iron_helmet", 1));
    assert_eq!(out.sounds.len(), 1);
    assert_eq!(out.sounds[0].pos, MenuSoundPos::Player);
    assert_eq!(out.sounds[0].volume, 1.0);
}

#[test]
fn armor_slot_refuses_wrong_items() {
    let mut h = Harness::new().with(9, item("iron_boots", 1));
    h.blind(9, 0, ClickInput::Pickup);
    h.blind(5, 0, ClickInput::Pickup);
    assert!(h.inv.stack(SLOT_HEAD).unwrap().is_empty());
    assert_eq!(h.carried(), &item("iron_boots", 1));
}

// ---------------------------------------------------------------------------------------------
// Outside, THROW, CLONE
// ---------------------------------------------------------------------------------------------

#[test]
fn click_outside_drops_all_or_one() {
    let mut h = Harness::new().with(9, item("stone", 5));
    h.blind(9, 0, ClickInput::Pickup);
    let out = h.blind(SLOT_CLICKED_OUTSIDE, 1, ClickInput::Pickup);
    assert_eq!(
        out.drops,
        vec![ItemDrop {
            stack: item("stone", 1),
            thrown_from_hand: true,
            predicted: true
        }]
    );
    let out = h.blind(SLOT_CLICKED_OUTSIDE, 0, ClickInput::Pickup);
    assert_eq!(out.drops[0].stack, item("stone", 4));
    assert!(h.carried().is_empty());
    // Other buttons do nothing.
    h.inv.set_stack(9, item("stone", 5));
    h.blind(9, 0, ClickInput::Pickup);
    let out = h.blind(SLOT_CLICKED_OUTSIDE, 2, ClickInput::Pickup);
    assert!(out.drops.is_empty());
}

#[test]
fn throw_one_or_whole_stack() {
    let mut h = Harness::new().with(9, item("stone", 5));
    let out = h.blind(9, 0, ClickInput::Throw);
    assert_eq!(out.drops[0].stack, item("stone", 1));
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 4));
    let out = h.blind(9, 1, ClickInput::Throw);
    assert_eq!(out.drops.len(), 1);
    assert_eq!(out.drops[0].stack, item("stone", 4));
    assert!(h.inv.stack(9).unwrap().is_empty());
}

#[test]
fn clone_needs_creative_and_empty_cursor() {
    let mut h = Harness::new().with(9, item("stone", 5));
    h.blind(9, 2, ClickInput::Clone);
    assert!(h.carried().is_empty());
    h.player.creative = true;
    h.blind(9, 2, ClickInput::Clone);
    assert_eq!(h.carried(), &item("stone", 64));
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 5));
}

// ---------------------------------------------------------------------------------------------
// SWAP
// ---------------------------------------------------------------------------------------------

#[test]
fn swap_with_number_key() {
    let mut h = Harness::new()
        .with(9, item("stone", 5))
        .with(2, item("dirt", 1));
    let out = h.blind(9, 2, ClickInput::Swap);
    assert_eq!(h.inv.stack(9).unwrap(), item("dirt", 1));
    assert_eq!(h.inv.stack(2).unwrap(), item("stone", 5));
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, 3, 9, item("dirt", 1)),
            set_slot(0, 4, 38, item("stone", 5)),
        ]
    );
}

#[test]
fn swap_with_offhand_button_40() {
    let mut h = Harness::new().with(0, item("shield", 1));
    let out = h.blind(36, 40, ClickInput::Swap);
    assert_eq!(h.inv.stack(SLOT_OFFHAND).unwrap(), item("shield", 1));
    assert!(h.inv.stack(0).unwrap().is_empty());
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, 3, 36, ItemStack::EMPTY),
            set_slot(0, 4, 45, item("shield", 1)),
        ]
    );
    // Window 0 gets no extra off-hand resend.
    assert_eq!(h.state(), 4);
}

#[test]
fn swap_into_armor_slot_splits_and_returns_old_item() {
    let mut h = Harness::new()
        .with(0, item("carved_pumpkin", 3))
        .with(SLOT_HEAD, item("iron_helmet", 1));
    h.blind(5, 0, ClickInput::Swap);
    assert_eq!(h.inv.stack(SLOT_HEAD).unwrap(), item("carved_pumpkin", 1));
    assert_eq!(h.inv.stack(0).unwrap(), item("carved_pumpkin", 2));
    assert_eq!(h.inv.stack(1).unwrap(), item("iron_helmet", 1));
}

// ---------------------------------------------------------------------------------------------
// QUICK_CRAFT (drag)
// ---------------------------------------------------------------------------------------------

fn drag(h: &mut Harness, kind: i32, slots: &[i32]) -> MenuOutput {
    h.blind(SLOT_CLICKED_OUTSIDE, kind << 2, ClickInput::QuickCraft);
    for &slot in slots {
        h.blind(slot, 1 | (kind << 2), ClickInput::QuickCraft);
    }
    h.blind(
        SLOT_CLICKED_OUTSIDE,
        2 | (kind << 2),
        ClickInput::QuickCraft,
    )
}

#[test]
fn drag_split_evenly_remainder_stays_carried() {
    let mut h = Harness::new().with(9, item("stone", 10));
    h.click(
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("stone", 10),
    );
    let start = h.state();
    let out = drag(&mut h, 0, &[10, 11, 12]);
    for slot in 10..13 {
        assert_eq!(h.inv.stack(slot).unwrap(), item("stone", 3));
    }
    assert_eq!(h.carried(), &item("stone", 1));
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, start + 1, 10, item("stone", 3)),
            set_slot(0, start + 2, 11, item("stone", 3)),
            set_slot(0, start + 3, 12, item("stone", 3)),
            MenuPacket::SetCursor(item("stone", 1)),
        ]
    );
}

#[test]
fn drag_one_each_and_existing_stacks() {
    let mut h = Harness::new()
        .with(9, item("stone", 5))
        .with(11, item("stone", 2));
    h.click(
        9,
        0,
        ClickInput::Pickup,
        &[(9, ItemStack::EMPTY)],
        &item("stone", 5),
    );
    drag(&mut h, 1, &[10, 11, 12]);
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 1));
    assert_eq!(h.inv.stack(11).unwrap(), item("stone", 3));
    assert_eq!(h.inv.stack(12).unwrap(), item("stone", 1));
    assert_eq!(h.carried(), &item("stone", 2));
}

#[test]
fn drag_needs_more_items_than_slots() {
    let mut h = Harness::new().with(9, item("stone", 2));
    h.blind(9, 0, ClickInput::Pickup);
    drag(&mut h, 0, &[10, 11, 12]);
    // Only two slots joined the drag (a third would need a third item).
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 1));
    assert_eq!(h.inv.stack(11).unwrap(), item("stone", 1));
    assert!(h.inv.stack(12).unwrap().is_empty());
    assert!(h.carried().is_empty());
}

#[test]
fn drag_single_slot_replays_as_pickup() {
    let mut h = Harness::new().with(9, item("stone", 6));
    h.blind(9, 0, ClickInput::Pickup);
    drag(&mut h, 1, &[10]);
    // Type 1 replays as a right click: one item.
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 1));
    assert_eq!(h.carried(), &item("stone", 5));
}

#[test]
fn drag_full_stacks_needs_creative() {
    let mut h = Harness::new().with(9, item("stone", 2));
    h.blind(9, 0, ClickInput::Pickup);
    drag(&mut h, 2, &[10, 11]);
    assert!(h.inv.stack(10).unwrap().is_empty());
    h.player.creative = true;
    drag(&mut h, 2, &[10, 11]);
    assert_eq!(h.inv.stack(10).unwrap(), item("stone", 64));
    assert_eq!(h.inv.stack(11).unwrap(), item("stone", 64));
}

#[test]
fn other_click_aborts_a_drag() {
    let mut h = Harness::new().with(9, item("stone", 4));
    h.blind(9, 0, ClickInput::Pickup);
    h.blind(SLOT_CLICKED_OUTSIDE, 0, ClickInput::QuickCraft);
    h.blind(10, 1, ClickInput::QuickCraft);
    // A pickup during the drag only resets it.
    h.blind(11, 0, ClickInput::Pickup);
    assert!(h.inv.stack(11).unwrap().is_empty());
    h.blind(SLOT_CLICKED_OUTSIDE, 2, ClickInput::QuickCraft);
    assert!(h.inv.stack(10).unwrap().is_empty());
    assert_eq!(h.carried(), &item("stone", 4));
}

// ---------------------------------------------------------------------------------------------
// PICKUP_ALL
// ---------------------------------------------------------------------------------------------

#[test]
fn pickup_all_skips_full_stacks_first_pass() {
    let mut h = Harness::new()
        .with(9, item("stone", 64))
        .with(10, item("stone", 20))
        .with(11, item("stone", 30))
        .with(12, item("stone", 1));
    h.blind(12, 0, ClickInput::Pickup);
    h.blind(12, 0, ClickInput::PickupAll);
    assert_eq!(h.carried(), &item("stone", 64));
    assert!(h.inv.stack(10).unwrap().is_empty());
    assert!(h.inv.stack(11).unwrap().is_empty());
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 51));
}

#[test]
fn pickup_all_backwards_with_button_1() {
    let mut h = Harness::new()
        .with(9, item("stone", 40))
        .with(0, item("stone", 40))
        .with(12, item("stone", 1));
    h.blind(12, 0, ClickInput::Pickup);
    h.blind(12, 1, ClickInput::PickupAll);
    // Backwards: the hotbar (menu 36) is emptied first.
    assert!(h.inv.stack(0).unwrap().is_empty());
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 17));
}

#[test]
fn pickup_all_over_a_worn_item_records_the_unequip() {
    use plank_items::components::equippable::EquipmentSlot;

    let pumpkin = item("carved_pumpkin", 1);
    let mut h = Harness::new()
        .with(SLOT_HEAD, pumpkin.clone())
        .with(12, pumpkin.clone());
    h.blind(12, 0, ClickInput::Pickup);
    let out = h.blind(13, 0, ClickInput::PickupAll);
    assert_eq!(h.carried(), &item("carved_pumpkin", 2));
    let equips: Vec<_> = out
        .equips
        .iter()
        .map(|equip| (equip.slot, equip.previous.clone(), equip.new.clone()))
        .collect();
    assert_eq!(equips, [(EquipmentSlot::Head, pumpkin, ItemStack::EMPTY)]);
}

// ---------------------------------------------------------------------------------------------
// QUICK_MOVE rules of window 0
// ---------------------------------------------------------------------------------------------

#[test]
fn quick_move_main_inventory_to_hotbar() {
    let mut h = Harness::new()
        .with(9, item("stone", 10))
        .with(1, item("stone", 60));
    let out = h.blind(9, 0, ClickInput::QuickMove);
    assert_eq!(h.inv.stack(1).unwrap(), item("stone", 64));
    assert_eq!(h.inv.stack(0).unwrap(), item("stone", 6));
    assert!(h.inv.stack(9).unwrap().is_empty());
    assert_eq!(
        out.packets,
        vec![
            set_slot(0, 3, 9, ItemStack::EMPTY),
            set_slot(0, 4, 36, item("stone", 6)),
            set_slot(0, 5, 37, item("stone", 64)),
        ]
    );
}

#[test]
fn quick_move_hotbar_to_main_inventory() {
    let mut h = Harness::new().with(0, item("stone", 10));
    h.blind(36, 0, ClickInput::QuickMove);
    assert_eq!(h.inv.stack(9).unwrap(), item("stone", 10));
}

#[test]
fn quick_move_armor_goes_to_its_slot() {
    let mut h = Harness::new().with(9, item("iron_helmet", 1));
    let out = h.blind(9, 0, ClickInput::QuickMove);
    assert_eq!(h.inv.stack(SLOT_HEAD).unwrap(), item("iron_helmet", 1));
    assert_eq!(out.sounds.len(), 1);
    // With the head slot taken, it moves to the hotbar instead.
    h.inv.set_stack(9, item("iron_helmet", 1));
    h.blind(9, 0, ClickInput::QuickMove);
    assert_eq!(h.inv.stack(0).unwrap(), item("iron_helmet", 1));
}

#[test]
fn quick_move_shield_to_offhand() {
    let mut h = Harness::new().with(9, item("shield", 1));
    h.blind(9, 0, ClickInput::QuickMove);
    assert_eq!(h.inv.stack(SLOT_OFFHAND).unwrap(), item("shield", 1));
}

#[test]
fn quick_move_armor_slot_to_inventory_forwards() {
    let mut h = Harness::new().with(SLOT_HEAD, item("iron_helmet", 1));
    h.blind(5, 0, ClickInput::QuickMove);
    assert_eq!(h.inv.stack(9).unwrap(), item("iron_helmet", 1));
}

#[test]
fn binding_curse_keeps_armor_unless_creative() {
    let mut helmet = item("iron_helmet", 1);
    let mut levels = std::collections::BTreeMap::new();
    levels.insert(
        plank_items::registry::Ref::from_name("minecraft:binding_curse").unwrap(),
        1,
    );
    helmet.set(
        plank_items::ComponentType::ENCHANTMENTS,
        plank_items::ComponentValue::Enchantments(std::sync::Arc::new(
            plank_items::components::records::Enchantments { levels },
        )),
    );
    let mut h = Harness::new().with(SLOT_HEAD, helmet.clone());
    h.blind(5, 0, ClickInput::Pickup);
    assert!(h.carried().is_empty());
    h.blind(5, 0, ClickInput::QuickMove);
    assert_eq!(h.inv.stack(SLOT_HEAD).unwrap(), helmet);
    h.player.creative = true;
    h.blind(5, 0, ClickInput::Pickup);
    assert_eq!(h.carried(), &helmet);
}

// ---------------------------------------------------------------------------------------------
// Other menus, closing, creative slots
// ---------------------------------------------------------------------------------------------

#[test]
fn opening_a_menu_sends_content_and_window0_off_hand() {
    let mut h = Harness::new().with(SLOT_OFFHAND, item("shield", 1));
    let out = h.open_chest();
    let MenuPacket::SetContent {
        container_id,
        state_id,
        items,
        ..
    } = &out.packets[0]
    else {
        panic!("{:?}", out.packets);
    };
    assert_eq!((*container_id, *state_id, items.len()), (1, 1, 63));
    assert_eq!(out.packets[1], set_slot(0, 3, 45, item("shield", 1)));
}

#[test]
fn chest_quick_move_both_ways_and_offhand_swap_resend() {
    let mut h = Harness::new().with(0, item("stone", 10));
    h.open_chest();
    // Hotbar 0 is menu slot 54 in a 27-slot chest.
    h.blind(54, 0, ClickInput::QuickMove);
    assert_eq!(h.chest[0], ItemSlot::Stack(item("stone", 10)));
    h.blind(0, 0, ClickInput::QuickMove);
    // Back to the player's slots, backwards: hotbar 8 first.
    assert_eq!(h.inv.stack(8).unwrap(), item("stone", 10));
    // F (button 40) inside the chest: the off-hand changes and window 0 resends it.
    let out = h.blind(62, 40, ClickInput::Swap);
    assert_eq!(h.inv.stack(SLOT_OFFHAND).unwrap(), item("stone", 10));
    let last = out.packets.last().cloned();
    assert!(matches!(
        last,
        Some(MenuPacket::SetSlot { container_id: 0, slot: 45, stack, .. }) if stack == item("stone", 10)
    ));
}

#[test]
fn open_menu_tick_broadcasts_window0_armor_and_offhand() {
    let mut h = Harness::new();
    h.open_chest();
    h.inv.set_stack(SLOT_HEAD, item("iron_helmet", 1));
    h.inv.set_stack(20, item("dirt", 1));
    let mut out = MenuOutput::default();
    h.menus.tick(&mut h.inv, Some(&mut h.chest), &mut out);
    // The chest menu sends its copy of inventory slot 20 (menu slot 38); window 0 sends the
    // helmet (MC-297508), not slot 20.
    assert_eq!(
        out.packets,
        vec![
            set_slot(1, 2, 38, item("dirt", 1)),
            set_slot(0, 4, 5, item("iron_helmet", 1)),
        ]
    );
}

#[test]
fn closing_returns_carried_and_transfers_state() {
    let mut h = Harness::new().with(9, item("stone", 10));
    h.open_chest();
    // Inventory slot 9 is menu slot 27 of the chest menu.
    h.click(
        27,
        0,
        ClickInput::Pickup,
        &[(27, ItemStack::EMPTY)],
        &item("stone", 10),
    );
    let mut out = MenuOutput::default();
    h.menus
        .close_open(&mut h.inv, Some(&mut h.chest), &h.player, &mut out);
    assert_eq!(
        out.packets,
        vec![
            MenuPacket::Close { container_id: 1 },
            MenuPacket::SetPlayerInventory {
                slot: 0,
                stack: item("stone", 10)
            },
        ]
    );
    assert!(h.menus.open_menu().is_none());
    // Window 0 took over the chest menu's view: slot 9 (now empty, as the client predicted)
    // is not resent; hotbar 0 (filled by the server) is.
    let mut out = MenuOutput::default();
    h.menus.tick(&mut h.inv, None, &mut out);
    assert_eq!(out.packets, vec![set_slot(0, 4, 36, item("stone", 10))]);
}

#[test]
fn closing_window0_empties_the_grid() {
    let mut h = Harness::new().with(9, item("dirt", 2));
    h.blind(9, 0, ClickInput::Pickup);
    h.blind(1, 0, ClickInput::Pickup);
    h.inv.set_stack(10, item("stone", 3));
    h.blind(10, 0, ClickInput::Pickup);
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inv, None, &h.player, &mut out);
    assert_eq!(
        out.packets,
        vec![
            MenuPacket::SetPlayerInventory {
                slot: 0,
                stack: item("stone", 3)
            },
            MenuPacket::SetPlayerInventory {
                slot: 1,
                stack: item("dirt", 2)
            },
        ]
    );
    assert!(h.menus.inventory.local.iter().all(ItemSlot::is_empty));
}

#[test]
fn closing_while_gone_drops_the_carried_stack() {
    let mut h = Harness::new().with(9, item("stone", 10));
    h.blind(9, 0, ClickInput::Pickup);
    h.player.present = false;
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inv, None, &h.player, &mut out);
    assert_eq!(
        out.drops,
        vec![ItemDrop {
            stack: item("stone", 10),
            thrown_from_hand: false,
            predicted: false
        }]
    );
}

#[test]
fn creative_slot_is_not_echoed() {
    let mut h = Harness::new();
    let mut out = MenuOutput::default();
    assert!(
        h.menus
            .set_creative_slot(&mut h.inv, 36, item("stone", 64), &mut out)
    );
    assert!(out.packets.is_empty());
    assert_eq!(h.inv.stack(0).unwrap(), item("stone", 64));
    // A locked slot is resent instead.
    h.inv.set(1, locked("dirt", 2, 1));
    let mut out = MenuOutput::default();
    assert!(
        !h.menus
            .set_creative_slot(&mut h.inv, 37, item("stone", 1), &mut out)
    );
    assert_eq!(out.packets, vec![set_slot(0, 3, 37, item("dirt", 2))]);
}

// ---------------------------------------------------------------------------------------------
// `setChanged` counts (each one is a comparator update through the block-entity store)
// ---------------------------------------------------------------------------------------------

/// A chest menu's core: 27 external slots, then the player's.
fn chest_core() -> MenuCore {
    let mut slots: Vec<Slot> = (0..27)
        .map(|i| Slot::new(Source::External, i, SlotKind::Plain))
        .collect();
    slots.extend((9..36).map(|i| Slot::new(Source::Inventory, i, SlotKind::Plain)));
    slots.extend((0..9).map(|i| Slot::new(Source::Inventory, i, SlotKind::Plain)));
    MenuCore::new(1, slots)
}

/// Runs one click on `core` over `contents` and returns the `setChanged` count it left.
fn changes_of(
    core: &mut MenuCore,
    inv: &mut PlayerInventory,
    contents: &mut crate::container::block_entity::ContainerContents,
    slot: i32,
    button: i32,
    input: ClickInput,
) -> u32 {
    let player = PlayerState {
        creative: false,
        spectator: false,
        present: true,
        immobile: false,
        levels: 0,
    };
    let mut local = Vec::new();
    let mut out = MenuOutput::default();
    {
        let mut access = Access {
            inventory: inv,
            local: &mut local,
            external: Some(&mut *contents),
            local_changed: false,
            local_notifications: 0,
            equipment_sets: 0,
            take_craft: crate::menu::TakeCraft::Removed,
            random: None,
        };
        super::do_click(
            core,
            &mut TestChest,
            &mut access,
            &player,
            &mut out,
            slot,
            button,
            input,
        );
    }
    contents.take_changes()
}

/// Vanilla's counts for a chest: a whole stack taken (`removeItem`, `setByPlayer(EMPTY)`'s
/// `setItem` and `Slot.setChanged`, `onTake`, `doClick`'s final `Slot.setChanged`) is 5; half a
/// stack (no `setByPlayer`) 3; a stack put into an empty slot or merged 3 (S9: Paper 5 and 3).
#[test]
fn pickup_counts_set_changed_like_vanilla() {
    use crate::container::block_entity::ContainerContents;
    let mut contents = ContainerContents::empty(27);
    contents.set(0, ItemSlot::from_stack(item("stone", 64)));
    contents.take_changes();
    let mut inv = PlayerInventory::new();
    let mut core = chest_core();
    // The whole stack out.
    let n = changes_of(&mut core, &mut inv, &mut contents, 0, 0, ClickInput::Pickup);
    assert_eq!(n, 5);
    assert_eq!(core.carried, item("stone", 64));
    assert!(contents.get(0).is_empty());
    // Back into the empty slot.
    let n = changes_of(&mut core, &mut inv, &mut contents, 0, 0, ClickInput::Pickup);
    assert_eq!(n, 3);
    assert!(core.carried.is_empty());
    // Half of it out.
    let n = changes_of(&mut core, &mut inv, &mut contents, 0, 1, ClickInput::Pickup);
    assert_eq!(n, 3);
    assert_eq!(core.carried, item("stone", 32));
    assert_eq!(contents.get(0).stack().map(ItemStack::count), Some(32));
    // Merged back.
    let n = changes_of(&mut core, &mut inv, &mut contents, 0, 0, ClickInput::Pickup);
    assert_eq!(n, 3);
    assert_eq!(contents.get(0).stack().map(ItemStack::count), Some(64));
}

/// `moveItemStackTo` into a chest: a stack put into an empty slot is `setByPlayer`'s `setItem`
/// and `Slot.set`'s `setChanged` plus the pass's own (3); a merge grows the stack in place and
/// calls the slot's `setChanged` once (1). The player's slot counts nothing.
#[test]
fn quick_move_counts_set_changed_like_vanilla() {
    use crate::container::block_entity::ContainerContents;
    let mut contents = ContainerContents::empty(27);
    let mut inv = PlayerInventory::new();
    let mut core = chest_core();
    // Hotbar slot 0 is menu slot 54.
    inv.set(0, ItemSlot::from_stack(item("stone", 64)));
    let n = changes_of(
        &mut core,
        &mut inv,
        &mut contents,
        54,
        0,
        ClickInput::QuickMove,
    );
    assert_eq!(n, 3);
    assert_eq!(contents.get(0).stack().map(ItemStack::count), Some(64));
    // 4 merge into a stack of 60, the other 6 go into the empty slot 1.
    contents.set(0, ItemSlot::from_stack(item("stone", 60)));
    contents.take_changes();
    inv.set(0, ItemSlot::from_stack(item("stone", 10)));
    let n = changes_of(
        &mut core,
        &mut inv,
        &mut contents,
        54,
        0,
        ClickInput::QuickMove,
    );
    assert_eq!(n, 4);
    assert_eq!(contents.get(0).stack().map(ItemStack::count), Some(64));
    assert_eq!(contents.get(1).stack().map(ItemStack::count), Some(6));
    // A merge alone.
    inv.set(0, ItemSlot::from_stack(item("stone", 5)));
    let n = changes_of(
        &mut core,
        &mut inv,
        &mut contents,
        54,
        0,
        ClickInput::QuickMove,
    );
    assert_eq!(n, 1);
    assert_eq!(contents.get(1).stack().map(ItemStack::count), Some(11));
    assert!(inv.get(0).is_empty());
}

/// A hopper's `removeItem` and `setItem` count nothing: a whole stack taken is 3.
#[test]
fn pickup_from_a_hopper_counts_slot_set_changed_only() {
    use crate::container::block_entity::ContainerContents;
    let mut contents = ContainerContents::empty(27).without_set_counts();
    contents.set(0, ItemSlot::from_stack(item("stone", 64)));
    let mut inv = PlayerInventory::new();
    let mut core = chest_core();
    let n = changes_of(&mut core, &mut inv, &mut contents, 0, 0, ClickInput::Pickup);
    assert_eq!(n, 3);
    let n = changes_of(&mut core, &mut inv, &mut contents, 0, 0, ClickInput::Pickup);
    assert_eq!(
        n, 2,
        "put back: `Slot.set`'s `setChanged` and the final one"
    );
}

/// A swap out of a chest slot (`setByPlayer(EMPTY)`, then `onTake`) is 3; a whole stack
/// thrown (`safeTake`: `tryRemove` and `onTake`) is 4.
#[test]
fn swap_and_throw_count_set_changed_like_vanilla() {
    use crate::container::block_entity::ContainerContents;
    let mut contents = ContainerContents::empty(27);
    contents.set(0, ItemSlot::from_stack(item("stone", 64)));
    contents.set(1, ItemSlot::from_stack(item("dirt", 10)));
    contents.take_changes();
    let mut inv = PlayerInventory::new();
    let mut core = chest_core();
    let n = changes_of(&mut core, &mut inv, &mut contents, 0, 0, ClickInput::Swap);
    assert_eq!(n, 3);
    assert_eq!(inv.stack(0).unwrap(), item("stone", 64));
    let n = changes_of(&mut core, &mut inv, &mut contents, 1, 1, ClickInput::Throw);
    assert_eq!(n, 4);
    assert!(contents.get(1).is_empty());
}

#[test]
fn container_counter_cycles_1_to_100() {
    let mut menus = PlayerMenus::new();
    let ids: Vec<i32> = (0..101).map(|_| menus.next_container_id()).collect();
    assert_eq!(ids[0], 1);
    assert_eq!(ids[99], 100);
    assert_eq!(ids[100], 1);
}

// ---------------------------------------------------------------------------------------------
// Bundles
// ---------------------------------------------------------------------------------------------

/// A bundle holding `items` (as stacks), with nothing selected.
fn bundle_with(items: &[ItemStack]) -> ItemStack {
    use plank_items::components::container::BundleContents;
    use plank_items::{ComponentType, ComponentValue, ItemStackTemplate};
    let templates: Vec<ItemStackTemplate> = items
        .iter()
        .filter_map(ItemStackTemplate::from_stack)
        .collect();
    let mut bundle = item("bundle", 1);
    bundle.set(
        ComponentType::BUNDLE_CONTENTS,
        ComponentValue::BundleContents(std::sync::Arc::new(BundleContents::new(templates))),
    );
    bundle
}

/// `bundle` with entry `selected` selected (as the `bundle_item_selected` packet does).
fn bundle_selected(bundle: &ItemStack, selected: i32) -> ItemStack {
    use plank_items::components::container::MutableBundle;
    use plank_items::{ComponentType, ComponentValue};
    let mut bundle = bundle.clone();
    let Some(ComponentValue::BundleContents(contents)) = bundle.get(ComponentType::BUNDLE_CONTENTS)
    else {
        panic!("not a bundle");
    };
    let mut contents = MutableBundle::from_contents(contents);
    contents.toggle_selected(selected);
    bundle.set(
        ComponentType::BUNDLE_CONTENTS,
        ComponentValue::BundleContents(std::sync::Arc::new(contents.to_contents())),
    );
    bundle
}

/// The stacks inside a bundle, in order.
fn bundle_items(stack: &ItemStack) -> Vec<ItemStack> {
    use plank_items::{ComponentType, ComponentValue};
    match stack.get(ComponentType::BUNDLE_CONTENTS) {
        Some(ComponentValue::BundleContents(contents)) => contents
            .items()
            .iter()
            .map(plank_items::ItemStackTemplate::create)
            .collect(),
        _ => Vec::new(),
    }
}

/// The selected entry index of a bundle (−1 for none).
fn bundle_selection(stack: &ItemStack) -> i32 {
    use plank_items::{ComponentType, ComponentValue};
    match stack.get(ComponentType::BUNDLE_CONTENTS) {
        Some(ComponentValue::BundleContents(contents)) => contents.selected(),
        _ => -1,
    }
}

/// The hotbar 0 slot of a chest menu.
const HOTBAR_0: i32 = 54;

#[test]
fn carried_bundle_takes_from_the_clicked_slot() {
    let mut h = Harness::new().with(0, bundle_with(&[]));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(item("stone", 64));
    // Pick the bundle up, then click the stone with it.
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    assert!(bundle_items(h.carried()).is_empty());
    h.blind(0, 0, ClickInput::Pickup);
    assert_eq!(h.chest[0], ItemSlot::Empty);
    assert_eq!(bundle_items(h.carried()), [item("stone", 64)]);
}

#[test]
fn bundle_in_a_slot_gives_a_stack() {
    let mut h = Harness::new();
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[item("dirt", 10)]));
    // Secondary with an empty cursor removes the first stack.
    h.blind(0, 1, ClickInput::Pickup);
    assert_eq!(*h.carried(), item("dirt", 10));
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert!(bundle_items(contents).is_empty());
}

#[test]
fn bundle_in_a_slot_takes_a_carried_stack() {
    let mut h = Harness::new().with(0, item("stone", 32));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[]));
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    h.blind(0, 0, ClickInput::Pickup);
    assert!(h.carried().is_empty());
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert_eq!(bundle_items(contents), [item("stone", 32)]);
}

#[test]
fn bundle_weight_limits_what_goes_in() {
    // A bundle half full of stone (32 � 1/64) takes only 32 more.
    let mut h = Harness::new().with(0, item("stone", 64));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[item("stone", 32)]));
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    h.blind(0, 0, ClickInput::Pickup);
    assert_eq!(*h.carried(), item("stone", 32));
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert_eq!(bundle_items(contents), [item("stone", 64)]);
}

/// The bundle sounds of an operation, in order: their registry names.
fn bundle_sounds(out: &MenuOutput) -> Vec<&'static str> {
    out.sounds
        .iter()
        .filter_map(|sound| match &sound.sound {
            plank_items::registry::Holder::Reference(sound) => Some(sound.name()),
            plank_items::registry::Holder::Direct(_) => None,
        })
        .collect()
}

/// The sound of a named registry entry, as the menu records it.
fn sound(name: &str) -> plank_items::components::records::SoundHolder {
    plank_items::registry::Holder::Reference(
        plank_items::registry::Ref::<plank_items::registry::SoundEvents>::from_name(name).unwrap(),
    )
}

#[test]
fn bundle_insert_and_remove_play_their_sounds() {
    // Inserting into the slot's bundle: the insert sound at the player, not to them.
    let mut h = Harness::new().with(0, item("stone", 32));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[]));
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    let out = h.blind(0, 0, ClickInput::Pickup);
    assert_eq!(bundle_sounds(&out), ["minecraft:item.bundle.insert"]);
    assert_eq!(out.sounds[0].sound, sound("minecraft:item.bundle.insert"));
    assert_eq!(out.sounds[0].volume, 0.8);
    assert_eq!(out.sounds[0].pos, MenuSoundPos::Player);
    assert!(out.sounds[0].except_player);
    assert!(matches!(
        out.sounds[0].pitch,
        super::super::MenuPitch::Fixed(pitch) if (0.8..1.2).contains(&pitch)
    ));

    // A full bundle refuses the rest: the insert-fail sound at 1.0, fixed.
    let mut h = Harness::new().with(0, item("stone", 32));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[item("stone", 64)]));
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    let out = h.blind(0, 0, ClickInput::Pickup);
    assert_eq!(bundle_sounds(&out), ["minecraft:item.bundle.insert_fail"]);
    assert_eq!(out.sounds[0].volume, 1.0);
    assert_eq!(out.sounds[0].pitch, super::super::MenuPitch::Fixed(1.0));

    // Taking one out with an empty cursor: the remove sound.
    let mut h = Harness::new();
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[item("dirt", 10)]));
    let out = h.blind(0, 1, ClickInput::Pickup);
    assert_eq!(bundle_sounds(&out), ["minecraft:item.bundle.remove_one"]);
    assert_eq!(out.sounds[0].volume, 0.8);
    assert!(out.sounds[0].except_player);
}

#[test]
fn bundle_sounds_draw_their_pitch_from_the_level_random_at_the_click() {
    use crate::loot::random::RandomSource as _;

    let mut h = Harness::new().with(0, item("stone", 32));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[]));
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    let mut expected = h.random.clone();
    let pitch = 0.8 + expected.next_float() * 0.4;
    let out = h.blind(0, 0, ClickInput::Pickup);
    assert_eq!(
        out.sounds[0].pitch,
        super::super::MenuPitch::Fixed(pitch),
        "the pitch is 0.8 + nextFloat * 0.4 from the level random"
    );
    // Exactly one draw, and it happened during the click: the harness random is that far on.
    assert_eq!(h.random, expected);
    // The fail sound is fixed and draws nothing.
    let mut h = Harness::new().with(0, item("stone", 32));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[item("stone", 64)]));
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    let before = h.random.clone();
    let out = h.blind(0, 0, ClickInput::Pickup);
    assert_eq!(out.sounds[0].pitch, super::super::MenuPitch::Fixed(1.0));
    assert_eq!(h.random, before, "the fail sound draws nothing");
}

#[test]
fn bundle_secondary_takes_the_selected_item() {
    let mut h = Harness::new();
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_selected(
        &bundle_with(&[item("dirt", 10), item("stone", 5)]),
        1,
    ));
    h.blind(0, 1, ClickInput::Pickup);
    assert_eq!(*h.carried(), item("stone", 5));
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert_eq!(bundle_items(contents), [item("dirt", 10)]);
    assert_eq!(bundle_selection(contents), -1);
}

#[test]
fn bundle_clicks_reset_the_selection_like_vanilla() {
    // A primary click on the bundle with an empty cursor resets the selection, then the
    // normal pickup runs (the bundle goes to the cursor).
    let mut h = Harness::new();
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_selected(&bundle_with(&[item("dirt", 10)]), 0));
    h.blind(0, 0, ClickInput::Pickup);
    assert_eq!(bundle_selection(h.carried()), -1);

    // A secondary click with a non-empty cursor resets it too, then the normal pickup runs.
    let mut h = Harness::new().with(0, item("stone", 1));
    h.open_chest();
    h.chest[0] = ItemSlot::from_stack(bundle_selected(&bundle_with(&[item("dirt", 10)]), 0));
    h.blind(HOTBAR_0, 0, ClickInput::Pickup);
    h.blind(0, 1, ClickInput::Pickup);
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert_eq!(bundle_selection(contents), -1);
}

#[test]
fn bundle_selection_toggles_through_the_packet_handler() {
    let mut h = Harness::new();
    h.chest[0] = ItemSlot::from_stack(bundle_with(&[item("dirt", 10), item("stone", 5)]));
    h.open_chest();
    h.menus
        .set_selected_bundle_item_index(&mut h.inv, Some(&mut h.chest), 0, 1);
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert_eq!(bundle_selection(contents), 1);
    // The same index toggles it off again.
    h.menus
        .set_selected_bundle_item_index(&mut h.inv, Some(&mut h.chest), 0, 1);
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert_eq!(bundle_selection(contents), -1);
    // An index out of the bundle's bounds leaves nothing selected.
    h.menus
        .set_selected_bundle_item_index(&mut h.inv, Some(&mut h.chest), 0, 7);
    let ItemSlot::Stack(contents) = &h.chest[0] else {
        panic!("the bundle stays");
    };
    assert_eq!(bundle_selection(contents), -1);
    // A slot that holds no bundle, or no slot at all, changes nothing.
    h.menus
        .set_selected_bundle_item_index(&mut h.inv, Some(&mut h.chest), 99, 0);
}

/// `try_remove`'s guards and what it leaves in the slot, per kind of slot.
#[test]
fn try_remove_guards_and_leftovers() {
    let mut h = Harness::new();
    let take = |h: &mut Harness, kind: SlotKind, held: i32, amount: i32, max: i32| {
        h.chest[0] = ItemSlot::from_stack(item("stone", held));
        let slot = Slot::new(Source::External, 0, kind);
        let mut out = MenuOutput::default();
        let mut local = Vec::new();
        let mut access = Access {
            inventory: &mut h.inv,
            local: &mut local,
            external: Some(&mut h.chest),
            local_changed: false,
            local_notifications: 0,
            equipment_sets: 0,
            take_craft: super::super::TakeCraft::Removed,
            random: None,
        };
        let got = super::try_remove(&mut access, &slot, &h.player, amount, max, &mut out);
        let asked = access.take_craft;
        let left = access.stack(&slot).map(|s| s.count());
        (got.map(|s| s.count()), left, asked)
    };
    let removed = super::super::TakeCraft::Removed;
    let asked = super::super::TakeCraft::Asked;
    let plain = SlotKind::Plain;
    let result = SlotKind::Result;
    assert_eq!(take(&mut h, plain, 4, 3, 99), (Some(3), Some(1), removed));
    assert_eq!(take(&mut h, plain, 4, 9, 2), (Some(2), Some(2), removed));
    assert_eq!(take(&mut h, plain, 4, 9, 99), (Some(4), Some(0), removed));
    assert_eq!(take(&mut h, plain, 4, 0, 99), (None, Some(4), removed));
    assert_eq!(take(&mut h, plain, 4, -1, 99), (None, Some(4), removed));
    assert_eq!(take(&mut h, plain, 0, 3, 99), (None, Some(0), removed));
    // A result slot gives the whole stack and remembers the amount asked for.
    assert_eq!(take(&mut h, result, 4, 1, 99), (Some(4), Some(0), asked(1)));
    assert_eq!(take(&mut h, result, 4, 9, 99), (Some(4), Some(0), asked(4)));
    // Nothing can be placed there, so it cannot be taken in part.
    assert_eq!(take(&mut h, result, 4, 9, 3), (None, Some(4), removed));
    let display = SlotKind::NonInteractive;
    assert_eq!(take(&mut h, display, 4, 9, 99), (None, Some(4), removed));
}
