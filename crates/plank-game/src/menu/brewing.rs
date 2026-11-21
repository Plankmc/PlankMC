//! The brewing stand menu (`BrewingStandMenu`, `minecraft:brewing_stand` (11); M9b design D30;
//! layout and data package BE, logic package BR).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 .. 3 | the three bottles (the stand's slots 0–2) |
//! | 3 | reagent (slot 3) |
//! | 4 | fuel (slot 4) |
//! | 5 .. 32 | main inventory (inventory 9–35) |
//! | 32 .. 41 | hotbar (inventory 0–8) |
//!
//! Data slots ([`SharedData`], the stand's live keys, refreshed by the application before each
//! operation and broadcast): 0 brew time, 1 fuel, 2 total brew time, 3 total fuel (spike S4).
//!
//! W1 (package BE) gives the layout, the menu type and the data slots; the slot rules (one
//! bottle per slot, reagents, fuel) and GR §1.12's quick moves are package BR's: until then
//! the slots are plain and quick moves chest-like.

use std::sync::Arc;

use plank_items::{ItemSlot, ItemStack};

use super::chest::{menu_type_id, storage_slots};
use super::quick_move::chest_like_quick_move;
use super::slot::SlotKind;
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState, SharedData};

/// Number of container slots.
pub const SLOTS: usize = 5;
/// Number of data slots.
pub const DATA_SLOTS: usize = 4;
/// Data slot: the brew time.
pub const DATA_BREW_TIME: usize = 0;
/// Data slot: the fuel.
pub const DATA_FUEL: usize = 1;
/// Data slot: the total brew time.
pub const DATA_TOTAL_BREW_TIME: usize = 2;
/// Data slot: the total fuel.
pub const DATA_TOTAL_FUEL: usize = 3;

/// The brewing stand menu's rules.
#[derive(Debug)]
pub struct BrewingMenu {
    menu_type: i32,
    data: Arc<SharedData>,
}

impl MenuLogic for BrewingMenu {
    fn menu_type(&self) -> Option<i32> {
        Some(self.menu_type)
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        chest_like_quick_move(core, access, index, SLOTS, out)
    }

    fn data_slots(&self) -> Vec<i32> {
        self.data.values()
    }
}

/// A brewing stand menu with window id `container_id`, its data slots showing `data`.
pub fn new_menu(container_id: i32, data: Arc<SharedData>) -> Menu {
    Menu::new(
        MenuCore::new(container_id, storage_slots(SLOTS, SlotKind::Plain)),
        Vec::<ItemSlot>::new(),
        Box::new(BrewingMenu {
            menu_type: menu_type_id("minecraft:brewing_stand").unwrap_or(-1),
            data,
        }),
    )
}

/// Data slots showing zeros (a menu opened without its block entity's keys).
pub fn empty_data() -> Arc<SharedData> {
    SharedData::new(&[0; DATA_SLOTS])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_type_and_data_slots() {
        let data = SharedData::new(&[400, 19, 400, 20]);
        let menu = new_menu(2, Arc::clone(&data));
        assert_eq!(menu.logic.menu_type(), Some(11));
        assert_eq!(menu.core.slots.len(), 41);
        assert_eq!(menu.logic.data_slots(), vec![400, 19, 400, 20]);
        data.set(&[399, 19, 400, 20]);
        assert_eq!(menu.logic.data_slots(), vec![399, 19, 400, 20]);
    }
}
