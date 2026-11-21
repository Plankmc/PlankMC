//! The furnace menu (M9b design D30; layout and data package BE, logic package FU): slots 0
//! input, 1 fuel, 2 result, then the player's inventory; data slots for the lit time and the
//! cooking timer. Smokers and blast furnaces share it with their own menu types.
//!
//! W0 stub: a plain storage menu of three slots with the menu type.

use super::Menu;
use super::chest::storage_menu;
use super::slot::SlotKind;

/// Number of container slots.
pub const SLOTS: usize = 3;

/// A furnace menu of `menu_type` (`minecraft:furnace`, `minecraft:smoker` or
/// `minecraft:blast_furnace`) with window id `container_id`.
pub fn new_menu(container_id: i32, menu_type: &str) -> Menu {
    storage_menu(container_id, menu_type, SLOTS, SlotKind::Plain)
}
