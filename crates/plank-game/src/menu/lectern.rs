//! The lectern menu (M9b design D35; package ST): the book slot and the page data slot, with
//! the `container_button_click` buttons previous, next, take and jump.
//!
//! W0 stub: a plain storage menu of one slot with the menu type.

use super::Menu;
use super::chest::storage_menu;
use super::slot::SlotKind;

/// Number of container slots.
pub const SLOTS: usize = 1;

/// A lectern menu with window id `container_id`.
pub fn new_menu(container_id: i32) -> Menu {
    storage_menu(container_id, "minecraft:lectern", SLOTS, SlotKind::Plain)
}
