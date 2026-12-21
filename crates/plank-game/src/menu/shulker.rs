//! Shulker box menu (`ShulkerBoxMenu`): 27 shulker box slots (`ShulkerBoxSlot` refuses items
//! that cannot go inside container items, i.e. other shulker boxes), then the player's
//! inventory, with chest-like quick moves.

use super::Menu;
use super::chest::storage_menu;
use super::slot::SlotKind;

/// Number of container slots.
pub const SLOTS: usize = 27;

/// A shulker box menu with window id `container_id`.
pub fn new_menu(container_id: i32) -> Menu {
    storage_menu(
        container_id,
        "minecraft:shulker_box",
        SLOTS,
        SlotKind::Shulker,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::block_entity::ContainerContents;
    use crate::inventory::player::PlayerInventory;
    use crate::menu::chest::tests::{shift_click, stack};
    use crate::menu::{MenuOutput, PlayerMenus, PlayerState, Storage};

    #[test]
    fn quick_move_skips_shulker_boxes() {
        let menu = new_menu(2);
        assert_eq!(menu.core.slots.len(), 63);
        assert_eq!(
            menu.logic.menu_type(),
            crate::menu::chest::menu_type_id("minecraft:shulker_box")
        );
        // 26.3's menu ids, from the 26.3 registry.
        let menu_26_3 = plank_data::registry::static_registry_for(
            plank_data::GameVersion::V26_3,
            "minecraft:menu",
        )
        .unwrap();
        assert_eq!(menu_26_3.id_of("minecraft:shulker_box"), Some(20));
        let player = PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        };
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(0, stack("minecraft:red_shulker_box", 1));
        inventory.set_stack(1, stack("minecraft:stone", 3));
        let mut contents = ContainerContents::empty(SLOTS);
        let mut out = MenuOutput::default();
        menus.set_open(menu, &mut inventory, None, &player, &mut out);
        menus.send_all_data(&mut inventory, Some(&mut contents), &mut out);
        // Hotbar 0 and 1 are menu slots 54 and 55.
        menus.handle_click(
            &shift_click(2, 1, 54),
            &mut inventory,
            Some(&mut contents),
            &player,
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert!(contents.is_empty());
        let state_id = menus.open_menu().unwrap().core.state_id();
        menus.handle_click(
            &shift_click(2, state_id, 55),
            &mut inventory,
            Some(&mut contents),
            &player,
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert_eq!(
            contents.get(0).stack().unwrap(),
            &stack("minecraft:stone", 3)
        );
    }
}
