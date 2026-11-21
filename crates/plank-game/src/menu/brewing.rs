//! The brewing stand menu (M9b design D30; layout and data package BE, logic package BR):
//! bottles 0–2, the reagent 3, the fuel 4, then the player's inventory; data slots for the brew
//! time and the fuel.
//!
//! W0 stub: a plain storage menu of five slots with the menu type.

use super::Menu;
use super::chest::storage_menu;
use super::slot::SlotKind;

/// Number of container slots.
pub const SLOTS: usize = 5;

/// A brewing stand menu with window id `container_id`.
pub fn new_menu(container_id: i32) -> Menu {
    storage_menu(
        container_id,
        "minecraft:brewing_stand",
        SLOTS,
        SlotKind::Plain,
    )
}
