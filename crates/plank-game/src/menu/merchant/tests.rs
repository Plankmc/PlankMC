//! Tests for the merchant menu (M11e ME): the layout, the result computation, the pending
//! trades and the quick move.

use plank_items::{ItemId, ItemSlot, ItemStack};

use super::*;
use crate::inventory::player::PlayerInventory;
use crate::menu::click::{Click, ClickInput};
use crate::menu::{MenuOutput, MenuPacket, PlayerMenus, PlayerState};
use plank_items::hash::HashedStackRef;

fn stack(name: &str, count: i32) -> ItemStack {
    plank_mojang::testing::install_registries().expect("official server jar");
    ItemStack::of(ItemId::from_name(name).unwrap(), count)
}

fn player() -> PlayerState {
    PlayerState {
        creative: false,
        spectator: false,
        present: true,
        immobile: false,
        levels: 0,
    }
}

fn offer(buy: (&str, i32), sell: (&str, i32), max_uses: i32, xp: i32) -> Offer {
    plank_mojang::testing::install_registries().expect("official server jar");
    Offer::new(
        crate::village::offers::ItemCost::simple(ItemId::from_name(buy.0).unwrap(), buy.1),
        None,
        stack(sell.0, sell.1),
        max_uses,
        xp,
        0.0,
    )
}

fn data(offers: Vec<Offer>) -> MerchantData {
    let mut list = MerchantOffers::new();
    for offer in offers {
        list.push(offer);
    }
    MerchantData {
        offers: list,
        level: 2,
        xp: 15,
        can_restock: true,
        show_progress: true,
    }
}

fn click(container_id: i32, state_id: i32, slot: i32, input: ClickInput) -> Click {
    Click {
        container_id,
        state_id,
        slot,
        button: 0,
        input,
        changed: Vec::new(),
        carried: HashedStackRef::default(),
    }
}

struct Harness {
    menus: PlayerMenus,
    inventory: PlayerInventory,
}

impl Harness {
    fn new(data: MerchantData) -> Self {
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        let mut out = MenuOutput::default();
        menus.set_open(new_menu(1, data), &mut inventory, None, &player(), &mut out);
        menus.send_all_data(&mut inventory, None, &mut out);
        Self { menus, inventory }
    }

    fn menu(&mut self) -> &mut MerchantMenu {
        self.menus
            .open_menu_mut()
            .unwrap()
            .logic
            .as_merchant()
            .unwrap()
    }

    fn local(&mut self, index: usize) -> ItemSlot {
        self.menus.open_menu().unwrap().local[index].clone()
    }

    fn set_local(&mut self, index: usize, slot: ItemSlot) {
        self.menus.open_menu_mut().unwrap().local[index] = slot;
    }

    fn click(&mut self, slot: i32, input: ClickInput) -> MenuOutput {
        self.click_button(slot, 0, input)
    }

    fn click_button(&mut self, slot: i32, button: i32, input: ClickInput) -> MenuOutput {
        let state_id = self.menus.open_menu().unwrap().core.state_id();
        let mut out = MenuOutput::default();
        self.menus.handle_click(
            &Click {
                button,
                ..click(1, state_id, slot, input)
            },
            &mut self.inventory,
            None,
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        out
    }
}

#[test]
fn m11e_me_layout_and_type() {
    let menu = new_menu(1, MerchantData::default());
    assert_eq!(menu.core.slots.len(), SLOT_COUNT);
    assert_eq!(menu.logic.menu_type(), menu_type_id());
    assert_eq!(
        menu.core.slots[SLOT_INPUT_1],
        Slot::new(Source::Local, SLOT_INPUT_1, SlotKind::Plain)
    );
    assert_eq!(
        menu.core.slots[SLOT_RESULT],
        Slot::new(Source::Local, SLOT_RESULT, SlotKind::Result)
    );
    assert_eq!(
        menu.core.slots[PLAYER_START],
        Slot::new(Source::Inventory, 9, SlotKind::Plain)
    );
    assert_eq!(
        menu.core.slots[SLOT_COUNT - 1],
        Slot::new(Source::Inventory, 8, SlotKind::Plain)
    );
}

#[test]
fn m11e_me_result_follows_the_payment() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut h = Harness::new(data(vec![offer(
        ("minecraft:emerald", 2),
        ("minecraft:bread", 3),
        4,
        2,
    )]));
    assert!(h.local(SLOT_RESULT).is_empty(), "nothing paid, no result");
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 2)),
    );
    let mut out = MenuOutput::default();
    h.menus
        .broadcast_full_state(&mut h.inventory, None, &mut out);
    assert_eq!(
        h.local(SLOT_RESULT).stack(),
        Some(&stack("minecraft:bread", 3))
    );
    assert_eq!(h.menu().future_xp(), 2);
    // One emerald short: no result.
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 1)),
    );
    let mut out = MenuOutput::default();
    h.menus
        .broadcast_full_state(&mut h.inventory, None, &mut out);
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn m11e_me_result_accepts_the_reversed_costs() {
    let mut h = Harness::new(data(vec![offer(
        ("minecraft:emerald", 2),
        ("minecraft:bread", 3),
        4,
        2,
    )]));
    // Slot 0 empty: slot 1 is read as cost A.
    h.set_local(
        SLOT_INPUT_2,
        ItemSlot::from_stack(stack("minecraft:emerald", 2)),
    );
    let mut out = MenuOutput::default();
    h.menus
        .broadcast_full_state(&mut h.inventory, None, &mut out);
    assert_eq!(
        h.local(SLOT_RESULT).stack(),
        Some(&stack("minecraft:bread", 3))
    );
}

#[test]
fn m11e_me_out_of_stock_offer_has_no_result() {
    let mut exhausted = offer(("minecraft:emerald", 1), ("minecraft:bread", 1), 4, 1);
    exhausted.uses = 4;
    let mut h = Harness::new(data(vec![exhausted]));
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 1)),
    );
    let mut out = MenuOutput::default();
    h.menus
        .broadcast_full_state(&mut h.inventory, None, &mut out);
    assert!(h.local(SLOT_RESULT).is_empty());
}

#[test]
fn m11e_me_selection_hint_prefers_its_offer() {
    let mut h = Harness::new(data(vec![
        offer(("minecraft:emerald", 1), ("minecraft:bread", 1), 4, 1),
        offer(("minecraft:emerald", 1), ("minecraft:wheat", 2), 4, 1),
    ]));
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 1)),
    );
    let mut out = MenuOutput::default();
    h.menus
        .broadcast_full_state(&mut h.inventory, None, &mut out);
    assert_eq!(
        h.local(SLOT_RESULT).stack(),
        Some(&stack("minecraft:bread", 1)),
        "the first matching offer"
    );
    // Selecting the second offer through the packet path moves the hint.
    {
        let menu = h.menus.open_menu_mut().unwrap();
        let mut access = crate::menu::Access {
            inventory: &mut h.inventory,
            local: &mut menu.local,
            external: None,
            local_changed: false,
            local_notifications: 0,
            equipment_sets: 0,
            take_craft: crate::menu::TakeCraft::Removed,
            random: None,
        };
        menu.logic
            .as_merchant()
            .unwrap()
            .set_selection_hint(&mut access, 1);
    }
    assert_eq!(
        h.local(SLOT_RESULT).stack(),
        Some(&stack("minecraft:wheat", 2))
    );
}

#[test]
fn m11e_me_take_records_a_pending_trade_and_completion_pays() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut h = Harness::new(data(vec![offer(
        ("minecraft:emerald", 2),
        ("minecraft:bread", 3),
        4,
        2,
    )]));
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 5)),
    );
    let mut out = MenuOutput::default();
    h.menus
        .broadcast_full_state(&mut h.inventory, None, &mut out);
    let out = h.click(
        i32::try_from(SLOT_RESULT).expect("the result slot fits an i32"),
        ClickInput::Pickup,
    );
    assert!(
        out.packets
            .iter()
            .any(|p| matches!(p, MenuPacket::SetCursor(s) if *s == stack("minecraft:bread", 3)))
    );
    let pending = h.menu().pending().cloned().expect("a pending trade");
    assert_eq!(pending.offer, 0);
    assert!(!pending.quick_move);
    // The payment is untouched until the application completes the trade.
    assert_eq!(
        h.local(SLOT_INPUT_1).stack(),
        Some(&stack("minecraft:emerald", 5))
    );
    let done = {
        let menu = h.menus.open_menu_mut().unwrap();
        let mut access = crate::menu::Access {
            inventory: &mut h.inventory,
            local: &mut menu.local,
            external: None,
            local_changed: false,
            local_notifications: 0,
            equipment_sets: 0,
            take_craft: crate::menu::TakeCraft::Removed,
            random: None,
        };
        menu.logic
            .as_merchant()
            .unwrap()
            .complete_trade(&menu.core, &mut access, None, true, true)
    };
    let done = done.expect("the trade completes");
    assert_eq!(done.xp, 2);
    assert_eq!(
        h.local(SLOT_INPUT_1).stack(),
        Some(&stack("minecraft:emerald", 3))
    );
    assert_eq!(h.menu().offers().offers().next().unwrap().uses, 1);
}

#[test]
fn m11e_me_quick_move_result_checks_capacity_then_defers() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut h = Harness::new(data(vec![offer(
        ("minecraft:emerald", 1),
        ("minecraft:bread", 3),
        4,
        1,
    )]));
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 1)),
    );
    let mut out = MenuOutput::default();
    h.menus
        .broadcast_full_state(&mut h.inventory, None, &mut out);
    let _ = h.click(
        i32::try_from(SLOT_RESULT).expect("the result slot fits an i32"),
        ClickInput::QuickMove,
    );
    let pending = h.menu().pending().cloned().expect("a pending quick trade");
    assert!(pending.quick_move);
    assert_eq!(
        h.local(SLOT_RESULT).stack(),
        Some(&stack("minecraft:bread", 3)),
        "nothing moved yet"
    );
    let done = {
        let menu = h.menus.open_menu_mut().unwrap();
        let mut access = crate::menu::Access {
            inventory: &mut h.inventory,
            local: &mut menu.local,
            external: None,
            local_changed: false,
            local_notifications: 0,
            equipment_sets: 0,
            take_craft: crate::menu::TakeCraft::Removed,
            random: None,
        };
        menu.logic
            .as_merchant()
            .unwrap()
            .complete_trade(&menu.core, &mut access, None, true, true)
    };
    assert!(done.is_some());
    assert_eq!(
        h.inventory.stack(8).unwrap(),
        stack("minecraft:bread", 3),
        "the hotbar from the right"
    );
}

#[test]
fn m11e_me_close_returns_the_payments() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut h = Harness::new(data(vec![offer(
        ("minecraft:emerald", 1),
        ("minecraft:bread", 1),
        4,
        1,
    )]));
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 4)),
    );
    h.set_local(
        SLOT_INPUT_2,
        ItemSlot::from_stack(stack("minecraft:paper", 2)),
    );
    let mut out = MenuOutput::default();
    h.menus.close(&mut h.inventory, None, &player(), &mut out);
    let items: Vec<ItemStack> = (0..36)
        .filter_map(|index| h.inventory.stack(index))
        .collect();
    assert!(items.contains(&stack("minecraft:emerald", 4)));
    assert!(items.contains(&stack("minecraft:paper", 2)));
}

#[test]
fn m11e_me_removed_drops_when_the_player_is_gone() {
    let mut h = Harness::new(data(vec![offer(
        ("minecraft:emerald", 1),
        ("minecraft:bread", 1),
        4,
        1,
    )]));
    h.set_local(
        SLOT_INPUT_1,
        ItemSlot::from_stack(stack("minecraft:emerald", 4)),
    );
    let mut out = MenuOutput::default();
    let gone = PlayerState {
        present: false,
        immobile: false,
        ..player()
    };
    h.menus.close(&mut h.inventory, None, &gone, &mut out);
    assert!(
        out.drops
            .iter()
            .any(|d| d.stack == stack("minecraft:emerald", 4))
    );
}

#[test]
fn m11e_me_dry_run_move_sees_the_capacity() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut h = Harness::new(data(Vec::new()));
    let mut inventory = PlayerInventory::default();
    let mut local = Vec::new();
    let menu = h.menus.open_menu_mut().unwrap();
    let access = crate::menu::Access {
        inventory: &mut inventory,
        local: &mut local,
        external: None,
        local_changed: false,
        local_notifications: 0,
        equipment_sets: 0,
        take_craft: crate::menu::TakeCraft::Removed,
        random: None,
    };
    assert!(can_move_item_stack_to(
        &menu.core,
        &access,
        &stack("minecraft:dirt", 64),
        PLAYER_START,
        SLOT_COUNT,
        true
    ));
}

/// The clicks that take from a result slot: label, button, input.
const TAKES: [(&str, i32, ClickInput); 7] = [
    ("left click", 0, ClickInput::Pickup),
    ("right click", 1, ClickInput::Pickup),
    ("shift click", 0, ClickInput::QuickMove),
    ("number key", 0, ClickInput::Swap),
    ("off-hand key", 40, ClickInput::Swap),
    ("drop key", 0, ClickInput::Throw),
    ("ctrl drop key", 1, ClickInput::Throw),
];

/// `MerchantResultSlot.mayPickup`: the result leaves its slot only for an active offer the
/// payment satisfies. A merchant without offers has none, though its result still shows.
#[test]
fn a_result_without_an_active_offer_stays_in_its_slot() {
    let result = i32::try_from(SLOT_RESULT).unwrap();
    for (label, button, input) in TAKES {
        let mut h = Harness::new(data(vec![offer(
            ("minecraft:emerald", 2),
            ("minecraft:bread", 3),
            4,
            2,
        )]));
        h.set_local(
            SLOT_INPUT_1,
            ItemSlot::from_stack(stack("minecraft:emerald", 2)),
        );
        let mut out = MenuOutput::default();
        h.menus
            .broadcast_full_state(&mut h.inventory, None, &mut out);
        h.menu().set_data(data(Vec::new()));
        let mut out = MenuOutput::default();
        h.menus
            .broadcast_full_state(&mut h.inventory, None, &mut out);
        assert_eq!(h.menu().active_offer(), None, "{label}");

        let out = h.click_button(result, button, input);
        assert!(
            h.menus.open_menu().unwrap().core.carried.is_empty(),
            "{label}: cursor"
        );
        assert!(
            (0..crate::inventory::player::CONTAINER_SIZE)
                .filter_map(|slot| h.inventory.stack(slot))
                .all(|stack| stack.is_empty()),
            "{label}: inventory"
        );
        assert!(out.drops.is_empty(), "{label}: ground");
        assert!(h.menu().pending().is_none(), "{label}: no trade");
        assert_eq!(
            h.local(SLOT_INPUT_1).stack(),
            Some(&stack("minecraft:emerald", 2)),
            "{label}: payment"
        );
        assert_eq!(
            h.local(SLOT_RESULT).stack(),
            Some(&stack("minecraft:bread", 3)),
            "{label}: result"
        );
    }
}

/// With the offers back, the same clicks trade again.
#[test]
fn a_result_with_an_active_offer_can_be_taken_again() {
    let result = i32::try_from(SLOT_RESULT).unwrap();
    for (label, button, input) in TAKES {
        let offers = || {
            data(vec![offer(
                ("minecraft:emerald", 2),
                ("minecraft:bread", 3),
                4,
                2,
            )])
        };
        // The payment in the second slot counts as well.
        let mut h = Harness::new(offers());
        h.set_local(
            SLOT_INPUT_2,
            ItemSlot::from_stack(stack("minecraft:emerald", 2)),
        );
        for data in [data(Vec::new()), offers()] {
            h.menu().set_data(data);
            let mut out = MenuOutput::default();
            h.menus
                .broadcast_full_state(&mut h.inventory, None, &mut out);
            let _ = h.click(result, ClickInput::Clone);
        }
        let _ = h.click_button(result, button, input);
        assert!(h.menu().pending().is_some(), "{label}");
    }
}
