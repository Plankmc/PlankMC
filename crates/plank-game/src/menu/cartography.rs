//! The cartography table menu (`CartographyTableMenu`, menu type
//! `minecraft:cartography_table`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | map (local 0) |
//! | 1 | paper, map or glass pane (local 1) |
//! | 2 | result (local 2) |
//! | 3 .. 30 | main inventory (9-35) |
//! | 30 .. 39 | hotbar (0-8) |
//!
//! Plank has no maps (no saved map data), so the table only has its slot behaviour: the
//! placement rules, the quick moves and returning the inputs on close. Vanilla's result needs
//! the map's saved data (zoom out, lock and copy all read it), so the result slot stays empty
//! here, exactly as it does in vanilla for a map without data.

use plank_items::{ItemSlot, ItemStack};

use super::chest::menu_type_id;
use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source, WsRule};
use super::workstation::{WorkContext, clear_container, may_place, set_local};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};

/// The map slot.
pub const SLOT_MAP: usize = 0;
/// The additional slot.
pub const SLOT_ADDITIONAL: usize = 1;
/// The result slot.
pub const SLOT_RESULT: usize = 2;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 39;

/// The `minecraft:cartography_table` menu id.
pub fn cartography_menu_type() -> Option<i32> {
    menu_type_id("minecraft:cartography_table")
}

/// The cartography table's rules.
#[derive(Debug, Default)]
pub struct CartographyMenu;

impl MenuLogic for CartographyMenu {
    fn menu_type(&self) -> Option<i32> {
        cartography_menu_type()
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
        let moved = if index == SLOT_RESULT {
            move_item_stack_to(core, access, out, &mut stack, 3, 39, true)
        } else if index < SLOT_RESULT {
            move_item_stack_to(core, access, out, &mut stack, 3, 39, false)
        } else if may_place(WsRule::Map, &stack) {
            move_item_stack_to(core, access, out, &mut stack, 0, 1, false)
        } else if may_place(WsRule::MapExtra, &stack) {
            move_item_stack_to(core, access, out, &mut stack, 1, 2, false)
        } else if (3..30).contains(&index) {
            move_item_stack_to(core, access, out, &mut stack, 30, 39, false)
        } else {
            move_item_stack_to(core, access, out, &mut stack, 3, 30, false)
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

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, slot: usize) -> bool {
        slot != SLOT_RESULT
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        set_local(access, SLOT_RESULT, ItemStack::EMPTY);
        clear_container(access, player, out, 2);
    }
}

/// `CartographyTableMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, _ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(
        Source::Local,
        SLOT_MAP,
        SlotKind::Ws(WsRule::Map),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_ADDITIONAL,
        SlotKind::Ws(WsRule::MapExtra),
    ));
    slots.push(Slot::new(Source::Local, SLOT_RESULT, SlotKind::Result));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 3],
        Box::new(CartographyMenu),
    )
}

#[cfg(test)]
mod tests;
