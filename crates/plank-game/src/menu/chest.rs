//! Chest, barrel, ender chest and double chest menus (`ChestMenu`), and the storage menu rules
//! shared with the dispenser, hopper and shulker box menus.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 .. n | the container (external storage slots 0 .. n) |
//! | n .. n + 27 | main inventory (inventory 9–35) |
//! | n + 27 .. n + 36 | hotbar (inventory 0–8) |
//!
//! A double chest's storage lists the `right` half's 27 slots first. Opening and closing a
//! container (viewer counts, lids, sounds) is the application's: these menus only move items.

use plank_items::{ItemSlot, ItemStack};

use super::quick_move::chest_like_quick_move;
use super::slot::{Slot, SlotKind, Source};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};

/// The `minecraft:menu` id of a menu type name.
pub fn menu_type_id(name: &str) -> Option<i32> {
    plank_data::registry::static_registry("minecraft:menu")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
}

/// The slots of a storage menu: `container_slots` slots of `kind` over the external storage,
/// then the player's main inventory and hotbar (`addStandardInventorySlots`).
pub fn storage_slots(container_slots: usize, kind: SlotKind) -> Vec<Slot> {
    let mut slots = Vec::with_capacity(container_slots + 36);
    for i in 0..container_slots {
        slots.push(Slot::new(Source::External, i, kind));
    }
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    slots
}

/// The rules of a menu over a container's storage: chest-like quick moves (container slots to
/// the player backwards, player slots into the container forwards), nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageMenu {
    /// Number of container slots (the first slots of the menu).
    pub container_slots: usize,
    /// The `minecraft:menu` id.
    pub menu_type: i32,
}

impl MenuLogic for StorageMenu {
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
        chest_like_quick_move(core, access, index, self.container_slots, out)
    }
}

/// A storage menu with window id `container_id` over `container_slots` slots of `kind`.
pub fn storage_menu(
    container_id: i32,
    menu_type: &str,
    container_slots: usize,
    kind: SlotKind,
) -> Menu {
    Menu::new(
        MenuCore::new(container_id, storage_slots(container_slots, kind)),
        Vec::<ItemSlot>::new(),
        Box::new(StorageMenu {
            container_slots,
            menu_type: menu_type_id(menu_type).unwrap_or(-1),
        }),
    )
}

/// `ChestMenu` with `rows` rows (3: `generic_9x3`, 6: `generic_9x6`).
pub fn new_menu(container_id: i32, rows: usize) -> Menu {
    let name = match rows {
        1 => "minecraft:generic_9x1",
        2 => "minecraft:generic_9x2",
        3 => "minecraft:generic_9x3",
        4 => "minecraft:generic_9x4",
        5 => "minecraft:generic_9x5",
        _ => "minecraft:generic_9x6",
    };
    storage_menu(container_id, name, rows.clamp(1, 6) * 9, SlotKind::Plain)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::container::block_entity::{ContainerContents, DoubleStorage};
    use crate::inventory::player::PlayerInventory;
    use crate::menu::click::{Click, ClickInput};
    use crate::menu::{MenuPacket, PlayerMenus, Storage};
    use plank_items::ItemId;
    use plank_items::hash::HashedStackRef;

    pub(crate) fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn player() -> PlayerState {
        PlayerState {
            creative: false,
            spectator: false,
            present: true,
            immobile: false,
            levels: 0,
        }
    }

    /// A quick-move click on `slot` with the client's prediction left empty (the server's
    /// result is sent back as slot updates).
    pub(crate) fn shift_click(container_id: i32, state_id: i32, slot: i32) -> Click {
        Click {
            container_id,
            state_id,
            slot,
            button: 0,
            input: ClickInput::QuickMove,
            changed: Vec::new(),
            carried: HashedStackRef::default(),
        }
    }

    #[test]
    fn layouts_and_menu_types() {
        let menu = new_menu(1, 3);
        assert_eq!(menu.core.slots.len(), 63);
        assert_eq!(
            menu.logic.menu_type(),
            menu_type_id("minecraft:generic_9x3")
        );
        assert_eq!(
            menu.core.slots[27],
            Slot::new(Source::Inventory, 9, SlotKind::Plain)
        );
        assert_eq!(
            menu.core.slots[54],
            Slot::new(Source::Inventory, 0, SlotKind::Plain)
        );
        let double = new_menu(2, 6);
        assert_eq!(double.core.slots.len(), 90);
        assert_eq!(double.logic.menu_type(), Some(5));
        assert_eq!(menu_type_id("minecraft:generic_9x3"), Some(2));
    }

    #[test]
    fn quick_move_chest_to_inventory_and_back() {
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        let mut chest = ContainerContents::empty(27);
        chest.set(0, ItemSlot::from_stack(stack("minecraft:dirt", 10)));
        let mut out = MenuOutput::default();
        menus.set_open(new_menu(1, 3), &mut inventory, None, &player(), &mut out);
        menus.send_all_data(&mut inventory, Some(&mut chest), &mut out);
        // Chest slot 0 goes to the hotbar, rightmost first (menu slot 62 = inventory 8).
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
        assert!(chest.is_changed());
        assert_eq!(inventory.stack(8).unwrap(), stack("minecraft:dirt", 10));
        assert!(out.packets.iter().any(|p| matches!(
            p,
            MenuPacket::SetSlot { container_id: 1, slot: 0, stack, .. } if stack.is_empty()
        )));
        assert!(out.packets.iter().any(|p| matches!(
            p,
            MenuPacket::SetSlot {
                container_id: 1,
                slot: 62,
                ..
            }
        )));
        // And back into the first chest slot.
        let state_id = menus.open_menu().unwrap().core.state_id();
        let mut out = MenuOutput::default();
        menus.handle_click(
            &shift_click(1, state_id, 62),
            &mut inventory,
            Some(&mut chest),
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert_eq!(chest.get(0).stack().unwrap(), &stack("minecraft:dirt", 10));
        assert!(inventory.stack(8).unwrap().is_empty());
    }

    #[test]
    fn quick_move_into_a_double_chest_fills_the_first_half_first() {
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(0, stack("minecraft:stone", 64));
        let mut first = ContainerContents::empty(27);
        let mut second = ContainerContents::empty(27);
        for i in 0..27 {
            first.set(i, ItemSlot::from_stack(stack("minecraft:dirt", 64)));
        }
        let mut out = MenuOutput::default();
        menus.set_open(new_menu(3, 6), &mut inventory, None, &player(), &mut out);
        {
            let mut double = DoubleStorage {
                first: &mut first,
                second: &mut second,
            };
            menus.send_all_data(&mut inventory, Some(&mut double), &mut out);
            // Hotbar slot 0 is menu slot 54 + 27 = 81.
            menus.handle_click(
                &shift_click(3, 1, 81),
                &mut inventory,
                Some(&mut double),
                &player(),
                true,
                &mut crate::loot::random::LegacyRandom::new(0),
                &mut out,
            );
        }
        assert_eq!(
            second.get(0).stack().unwrap(),
            &stack("minecraft:stone", 64)
        );
        assert!(second.is_changed());
        assert!(inventory.stack(0).unwrap().is_empty());
    }
}
