//! Dispenser and dropper menus (`DispenserMenu`, `generic_3x3`): nine container slots, then
//! the player's inventory. Quick moves go from the grid to the player backwards and from the
//! player into the grid forwards.

use super::Menu;
use super::chest::storage_menu;
use super::slot::SlotKind;

/// Number of container slots.
pub const SLOTS: usize = 9;

/// A dispenser or dropper menu with window id `container_id`.
pub fn new_menu(container_id: i32) -> Menu {
    storage_menu(
        container_id,
        "minecraft:generic_3x3",
        SLOTS,
        SlotKind::Plain,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        let menu = new_menu(4);
        assert_eq!(menu.core.slots.len(), 45);
        assert_eq!(
            menu.logic.menu_type(),
            super::super::chest::menu_type_id("minecraft:generic_3x3")
        );
    }
}
