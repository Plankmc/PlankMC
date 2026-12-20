//! The jukebox menu (26.4, `JukeboxMenu`): a three-row chest menu over the container
//! above a jukebox, with one data slot (`DATA_PLAYLIST_POS`) showing the jukebox's saved
//! playlist position (`-1` when there is none). The application refreshes the shared cell
//! from the live jukebox before each menu operation ([`SharedData`]).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0..27 | the container above the jukebox (external storage slots 0..27) |
//! | 27..54 | main inventory (inventory 9–35) |
//! | 54..63 | hotbar (inventory 0–8) |

use std::sync::Arc;

use plank_items::{ItemSlot, ItemStack};

use super::chest::{menu_type_id, storage_slots};
use super::quick_move::chest_like_quick_move;
use super::slot::SlotKind;
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState, SharedData};

/// Number of container slots (the chest above the jukebox).
pub const CONTAINER_SLOTS: usize = 27;

/// Data slots showing no playlist position.
pub fn empty_data() -> Arc<SharedData> {
    SharedData::new(&[-1])
}

/// The jukebox menu's rules: chest-like quick moves and the playlist position data slot.
#[derive(Debug)]
struct JukeboxMenu {
    data: Arc<SharedData>,
}

impl MenuLogic for JukeboxMenu {
    fn menu_type(&self) -> Option<i32> {
        menu_type_id("minecraft:jukebox")
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        chest_like_quick_move(core, access, index, CONTAINER_SLOTS, out)
    }

    fn data_slots(&self) -> Vec<i32> {
        self.data.values()
    }
}

/// A jukebox menu with window id `container_id`, its one data slot showing `data`.
pub fn new_menu(container_id: i32, data: Arc<SharedData>) -> Menu {
    Menu::new(
        MenuCore::new(
            container_id,
            storage_slots(CONTAINER_SLOTS, SlotKind::Plain),
        ),
        Vec::<ItemSlot>::new(),
        Box::new(JukeboxMenu { data }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::block_entity::ContainerContents;
    use crate::inventory::player::PlayerInventory;
    use crate::menu::chest::tests::{shift_click, stack};

    fn player() -> PlayerState {
        PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        }
    }
    use crate::menu::{MenuOutput, PlayerMenus, Storage};

    #[test]
    fn layout_menu_type_and_data_slot() {
        let data = SharedData::new(&[2]);
        let menu = new_menu(1, Arc::clone(&data));
        assert_eq!(menu.core.slots.len(), 63);
        assert_eq!(
            menu.logic.menu_type(),
            menu_type_id("minecraft:jukebox"),
            "the 26.4 jukebox menu type"
        );
        assert_eq!(menu.logic.data_slots(), vec![2]);
        data.set(&[5]);
        assert_eq!(
            menu.logic.data_slots(),
            vec![5],
            "the shared cell shows through"
        );
        assert_eq!(empty_data().values(), vec![-1]);
    }

    #[test]
    fn quick_move_behaves_like_a_chest() {
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        let mut chest = ContainerContents::empty(27);
        chest.set(0, ItemSlot::from_stack(stack("minecraft:music_disc_11", 1)));
        let mut out = MenuOutput::default();
        menus.set_open(
            new_menu(1, empty_data()),
            &mut inventory,
            None,
            &player(),
            &mut out,
        );
        menus.send_all_data(&mut inventory, Some(&mut chest), &mut out);
        let mut out = MenuOutput::default();
        menus.handle_click(
            &shift_click(1, 1, 0),
            &mut inventory,
            Some(&mut chest),
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert!(chest.get(0).is_empty());
        assert_eq!(
            inventory.stack(8).unwrap(),
            stack("minecraft:music_disc_11", 1),
            "the disc quick-moves to the hotbar like a chest slot"
        );
    }
}
