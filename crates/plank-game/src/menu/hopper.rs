//! Hopper menu (`HopperMenu`, storage only: item transfer is M9): five container slots, then
//! the player's inventory, with chest-like quick moves.

use super::Menu;
use super::chest::storage_menu;
use super::slot::SlotKind;

/// Number of container slots.
pub const SLOTS: usize = 5;

/// A hopper menu with window id `container_id`.
pub fn new_menu(container_id: i32) -> Menu {
    storage_menu(container_id, "minecraft:hopper", SLOTS, SlotKind::Plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        let menu = new_menu(4);
        assert_eq!(menu.core.slots.len(), 41);
        assert_eq!(
            menu.logic.menu_type(),
            super::super::chest::menu_type_id("minecraft:hopper")
        );
        // 26.3's menu ids, from the 26.3 registry.
        let menu_26_3 = plank_data::registry::static_registry_for(
            plank_data::GameVersion::V26_3,
            "minecraft:menu",
        )
        .unwrap();
        assert_eq!(menu_26_3.id_of("minecraft:hopper"), Some(16));
    }
}
