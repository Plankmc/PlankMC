//! The beacon menu (`BeaconMenu`, menu type `minecraft:beacon`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | payment (local 0, one item of `#minecraft:beacon_payment_items`) |
//! | 1 .. 28 | main inventory (9-35) |
//! | 28 .. 37 | hotbar (0-8) |
//!
//! Three data slots show the beacon's pyramid level and its primary and secondary effect
//! (registry id + 1, 0 for none); the application refreshes them from the block entity. The
//! `set_beacon` packet picks the powers ([`MenuLogic::set_beacon_effects`]): with a payment in
//! place and powers [`crate::block_entity::beacon::validate_effects`] accepts at the beacon's level,
//! the data slots change, one payment item is consumed and the application stores the powers in
//! the block entity ([`WorkEffect::BeaconEffects`]). Closing the menu drops the payment (it
//! does not go back to the inventory).

use plank_items::{ItemSlot, ItemStack};

use super::chest::menu_type_id;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source, WsRule};
use super::workstation::{WorkContext, WorkEffect, local_stack, may_place, set_local};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};
use crate::block_entity::beacon::validate_effects;
use crate::inventory::player::ItemDrop;

/// The payment slot.
pub const SLOT_PAYMENT: usize = 0;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 37;

/// The `minecraft:beacon` menu id.
pub fn beacon_menu_type() -> Option<i32> {
    menu_type_id("minecraft:beacon")
}

/// `encodeEffect`: the registry id + 1, 0 for none.
pub fn encode_effect(effect: Option<u32>) -> i32 {
    effect.map_or(0, |id| i32::try_from(id).unwrap_or(i32::MAX - 1) + 1)
}

/// `decodeEffect` of a data value.
pub fn decode_effect(value: i32) -> Option<u32> {
    u32::try_from(value - 1).ok().filter(|_| value > 0)
}

/// The beacon menu's rules.
#[derive(Debug)]
pub struct BeaconMenu {
    ctx: WorkContext,
}

impl BeaconMenu {
    /// A beacon menu's rules.
    pub const fn new(ctx: WorkContext) -> Self {
        Self { ctx }
    }
}

impl MenuLogic for BeaconMenu {
    fn menu_type(&self) -> Option<i32> {
        beacon_menu_type()
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        let Some(slot) = core.slots.get(index).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut stack) = access.stack(&slot) else {
            out.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let clicked = stack.clone();
        let payment_free = local_stack(access, SLOT_PAYMENT).is_empty();
        let moved = if index == SLOT_PAYMENT {
            move_item_stack_to(core, access, out, &mut stack, 1, 37, true)
        } else if payment_free && may_place(WsRule::BeaconPayment, &stack) && stack.count() == 1 {
            move_item_stack_to(core, access, out, &mut stack, 0, 1, false)
        } else if (1..28).contains(&index) {
            move_item_stack_to(core, access, out, &mut stack, 28, 37, false)
        } else if (28..37).contains(&index) {
            move_item_stack_to(core, access, out, &mut stack, 1, 28, false)
        } else {
            move_item_stack_to(core, access, out, &mut stack, 1, 37, false)
        };
        if !moved {
            return ItemStack::EMPTY;
        }
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put_in_place(&slot, stack.clone());
        }
        if stack.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(core, access, index, &stack, out);
        clicked
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        let payment = local_stack(access, SLOT_PAYMENT);
        set_local(access, SLOT_PAYMENT, ItemStack::EMPTY);
        if !payment.is_empty() {
            out.push_drop(ItemDrop {
                stack: payment,
                thrown_from_hand: false,
                predicted: false,
            });
        }
    }

    fn set_beacon_effects(
        &mut self,
        access: &mut Access<'_>,
        primary: Option<i32>,
        secondary: Option<i32>,
    ) -> Option<bool> {
        let mut payment = local_stack(access, SLOT_PAYMENT);
        if payment.is_empty() {
            return Some(false);
        }
        let to_id = |effect: Option<i32>| effect.and_then(|id| u32::try_from(id).ok());
        // A negative id is no effect the registry holds: the packet fails to decode in
        // vanilla; here it is refused.
        if primary.is_some_and(|id| id < 0) || secondary.is_some_and(|id| id < 0) {
            return Some(false);
        }
        let (primary, secondary) = (to_id(primary), to_id(secondary));
        let levels = self.ctx.lock().beacon[0];
        if !validate_effects(primary, secondary, levels) {
            return Some(false);
        }
        {
            let mut shared = self.ctx.lock();
            shared.beacon[1] = encode_effect(primary);
            shared.beacon[2] = encode_effect(secondary);
        }
        payment.shrink(1);
        set_local(access, SLOT_PAYMENT, payment);
        self.ctx
            .push(WorkEffect::BeaconEffects { primary, secondary });
        Some(true)
    }

    fn data_slots(&self) -> Vec<i32> {
        self.ctx.lock().beacon.to_vec()
    }
}

/// `BeaconMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(
        Source::Local,
        SLOT_PAYMENT,
        SlotKind::Ws(WsRule::BeaconPayment),
    ));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 1],
        Box::new(BeaconMenu::new(ctx)),
    )
}

#[cfg(test)]
mod tests;
