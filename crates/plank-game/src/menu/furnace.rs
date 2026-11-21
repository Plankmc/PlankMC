//! The furnace menu (`AbstractFurnaceMenu`; M9b design D30; layout and data package BE, logic
//! package FU): `minecraft:furnace` (14), `minecraft:smoker` (22) and
//! `minecraft:blast_furnace` (10).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | input (the furnace's slot 0) |
//! | 1 | fuel (slot 1) |
//! | 2 | result (slot 2) |
//! | 3 .. 30 | main inventory (inventory 9–35) |
//! | 30 .. 39 | hotbar (inventory 0–8) |
//!
//! Data slots ([`SharedData`], the furnace's live keys, refreshed by the application before
//! each operation and broadcast): 0 lit time remaining, 1 lit total, 2 cooking timer, 3
//! cooking total (spike S2). The container slots are the furnace's kind-aware storage
//! (`block_entity::furnace::FurnaceSlots`), so menu writes to slot 0 apply the slot-0 rule; the
//! menu's slot listener reads the lent storage's keys ([`Storage::data_slots`]), so the rule's
//! new timer and total go out with the click's own broadcast.
//!
//! W1 (package BE) gives the layout, the menu types and the data slots; the slot rules (fuel
//! and bucket limits, the take-only result with its awards) and GR §1.12's quick moves are
//! package FU's: until then the slots are plain and quick moves chest-like.

use std::sync::Arc;

use plank_items::{ItemSlot, ItemStack};

use super::chest::{menu_type_id, storage_slots};
use super::quick_move::chest_like_quick_move;
use super::slot::SlotKind;
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState, SharedData, Storage};

/// Number of container slots.
pub const SLOTS: usize = 3;
/// Number of data slots.
pub const DATA_SLOTS: usize = 4;
/// Data slot: the lit time remaining.
pub const DATA_LIT_TIME_REMAINING: usize = 0;
/// Data slot: the lit total.
pub const DATA_LIT_TOTAL_TIME: usize = 1;
/// Data slot: the cooking timer.
pub const DATA_COOKING_TIMER: usize = 2;
/// Data slot: the cooking total.
pub const DATA_COOKING_TOTAL_TIME: usize = 3;

/// The furnace menu's rules.
#[derive(Debug)]
pub struct FurnaceMenu {
    menu_type: i32,
    data: Arc<SharedData>,
}

impl MenuLogic for FurnaceMenu {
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

    /// The slot listener: the data slots follow the lent furnace's keys (a click's slot-0
    /// rule goes out with the click's broadcast).
    fn update_derived_slots(&mut self, access: &mut Access<'_>) {
        if let Some(values) = access.external.as_deref().and_then(Storage::data_slots) {
            self.data.set(&values);
        }
    }
}

/// A furnace menu of `menu_type` (`minecraft:furnace`, `minecraft:smoker` or
/// `minecraft:blast_furnace`) with window id `container_id`, its data slots showing `data`.
pub fn new_menu(container_id: i32, menu_type: &str, data: Arc<SharedData>) -> Menu {
    Menu::new(
        MenuCore::new(container_id, storage_slots(SLOTS, SlotKind::Plain)),
        Vec::<ItemSlot>::new(),
        Box::new(FurnaceMenu {
            menu_type: menu_type_id(menu_type).unwrap_or(-1),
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
    use crate::menu::slot::Source;

    #[test]
    fn layout_types_and_data_slots() {
        for (name, id) in [
            ("minecraft:furnace", 14),
            ("minecraft:smoker", 22),
            ("minecraft:blast_furnace", 10),
        ] {
            let data = SharedData::new(&[1600, 1600, 1, 200]);
            let menu = new_menu(3, name, Arc::clone(&data));
            assert_eq!(menu.logic.menu_type(), Some(id), "{name}");
            assert_eq!(menu.core.slots.len(), 39);
            for (i, slot) in menu.core.slots.iter().take(SLOTS).enumerate() {
                assert_eq!((slot.source, slot.index), (Source::External, i));
            }
            assert_eq!(
                (menu.core.slots[3].source, menu.core.slots[3].index),
                (Source::Inventory, 9)
            );
            assert_eq!(menu.logic.data_slots(), vec![1600, 1600, 1, 200]);
            data.set(&[0, 1600, 2, 200]);
            assert_eq!(menu.logic.data_slots(), vec![0, 1600, 2, 200]);
        }
        assert_eq!(empty_data().values(), vec![0; DATA_SLOTS]);
    }
}
