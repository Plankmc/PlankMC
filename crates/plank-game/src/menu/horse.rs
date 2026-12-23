//! The horse inventory menu (`HorseInventoryMenu`, M11d HA): the saddle and body-armour
//! slots over the mount's equipment, the chest slots of a chested horse or llama over
//! the lent `MobInventory`, and the player's inventory.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | saddle (`Armor` slot of `EquipmentSlot::Saddle`) |
//! | 1 | body armour (`Armor` slot of `EquipmentSlot::Body`) |
//! | 2 .. 2 + columns × 3 | the chest inventory (`AbstractMountInventoryMenu.getInventorySize`) |
//! | then | main inventory (inventory 9–35) |
//! | then | hotbar (inventory 0–8) |
//!
//! The saddle and armour belong to the mob's equipment. The menu's local slots only show it:
//! before each operation the caller puts the worn stacks in them, and after it gives the mob
//! the slots that the operation changed. The quick move is vanilla's: container slots to the player
//! backwards, then armour, then saddle, then the chest, then the player's main inventory and
//! hotbar.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemSlot, ItemStack};

use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput};

/// `AbstractMountInventoryMenu.SLOT_SADDLE`.
pub const SLOT_SADDLE: usize = 0;
/// `AbstractMountInventoryMenu.SLOT_BODY_ARMOR`.
pub const SLOT_BODY_ARMOR: usize = 1;
/// `AbstractMountInventoryMenu.SLOT_INVENTORY_START`.
pub const SLOT_INVENTORY_START: usize = 2;

/// The `minecraft:horse` menu id: there is none in 26.3 (the mount screen packet opens the
/// horse screen), kept for symmetry with the other menus.
pub fn menu_type_id() -> Option<i32> {
    super::chest::menu_type_id("minecraft:horse")
}

/// The horse menu's rules.
///
/// The horse screen is not a registered menu type: the server opens it with the mount
/// screen packet naming the horse and its chest columns, so [`MenuLogic::menu_type`] is
/// `None` (like window 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HorseMenu {
    /// The chest inventory columns (0 for a plain horse, 5 for a chested horse or llama).
    pub inventory_columns: usize,
}

impl HorseMenu {
    /// The first player slot: after the saddle, the armour and the chest.
    const fn player_start(self) -> usize {
        SLOT_INVENTORY_START + self.inventory_columns * 3
    }
}

impl MenuLogic for HorseMenu {
    fn menu_type(&self) -> Option<i32> {
        None
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &super::PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        let Some(slot) = core.slots.get(index).copied() else {
            return ItemStack::EMPTY;
        };
        let Some(mut stack) = access.stack(&slot) else {
            out.refused_locked = true;
            return ItemStack::EMPTY;
        };
        if stack.is_empty() {
            return ItemStack::EMPTY;
        }
        let clicked = stack.clone();
        let player_start = self.player_start();
        // The one destination a first match names: out of the mount (from the right of the
        // hotbar), else into an armour slot and only then the saddle slot that takes it.
        let direct = if index < player_start {
            Some((player_start, core.slots.len(), true))
        } else if can_place(core, access, SLOT_BODY_ARMOR, &stack) {
            Some((SLOT_BODY_ARMOR, SLOT_BODY_ARMOR + 1, false))
        } else if can_place(core, access, SLOT_SADDLE, &stack) {
            Some((SLOT_SADDLE, SLOT_SADDLE + 1, false))
        } else {
            None
        };
        let mut shift = |(first, past_last, backwards): (usize, usize, bool),
                         held: &mut ItemStack| {
            move_item_stack_to(core, access, out, held, first, past_last, backwards)
        };
        let returned = if let Some(destination) = direct {
            if !shift(destination, &mut stack) {
                return ItemStack::EMPTY;
            }
            clicked
        } else if self.inventory_columns > 0
            && shift((SLOT_INVENTORY_START, player_start, false), &mut stack)
        {
            clicked
        } else {
            let (first, past_last) = player_swap_range(index, player_start);
            if !shift((first, past_last, false), &mut stack) {
                return ItemStack::EMPTY;
            }
            // A swap inside the player's inventory reports nothing to repeat.
            ItemStack::EMPTY
        };
        // Vanilla shrinks the slot's own stack; here the copy is written back.
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put_in_place(&slot, stack);
        }
        returned
    }
}

/// The bounds of the slots a player's stack swaps into: hotbar to main inventory, main
/// inventory to hotbar, any later slot to the 27 from the hotbar on.
fn player_swap_range(index: usize, player_start: usize) -> (usize, usize) {
    let main_end = player_start + 27;
    let hotbar_end = main_end + 9;
    if (main_end..hotbar_end).contains(&index) {
        (player_start, main_end)
    } else if (player_start..main_end).contains(&index) {
        (main_end, hotbar_end)
    } else {
        (main_end, main_end + 27)
    }
}

/// Whether menu slot `index` accepts `stack`: it holds nothing and its rules allow it.
fn can_place(core: &MenuCore, access: &Access<'_>, index: usize, stack: &ItemStack) -> bool {
    let Some(slot) = core.slots.get(index) else {
        return false;
    };
    access
        .stack(slot)
        .is_some_and(|current| current.is_empty() && slot.may_place(stack))
}

/// `HorseInventoryMenu` with window id `container_id` over `inventory_columns` chest columns
/// (0 for a plain horse, 5 for a chested horse or llama) for a mount of entity type
/// `mount_type`.
pub fn new_menu(container_id: i32, inventory_columns: usize, mount_type: i32) -> Menu {
    let chest_slots = inventory_columns * 3;
    let mut slots = Vec::with_capacity(SLOT_INVENTORY_START + chest_slots + 36);
    slots.push(Slot::new(
        Source::Local,
        SLOT_SADDLE,
        SlotKind::MountArmor(EquipmentSlot::Saddle, mount_type),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_BODY_ARMOR,
        SlotKind::MountArmor(EquipmentSlot::Body, mount_type),
    ));
    for i in 0..chest_slots {
        slots.push(Slot::new(Source::External, i, SlotKind::Plain));
    }
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        // The saddle and armour slots the caller fills from the mob's equipment.
        vec![ItemSlot::Empty; 2],
        Box::new(HorseMenu { inventory_columns }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::player::PlayerInventory;
    use crate::menu::click::{Click, ClickInput};
    use crate::menu::{MenuPacket, PlayerMenus, PlayerState};
    use plank_items::ItemId;
    use plank_items::hash::HashedStackRef;

    fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), count)
    }

    fn horse() -> i32 {
        plank_mojang::testing::install_registries().expect("official server jar");
        crate::entity::types::type_id("minecraft:horse").unwrap()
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

    fn shift_click(container_id: i32, state_id: i32, slot: i32) -> Click {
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
    fn m11d_ha_horse_menu_layout_and_type() {
        let menu = new_menu(1, 0, horse());
        assert_eq!(menu.core.slots.len(), 2 + 36);
        assert_eq!(
            menu.logic.menu_type(),
            None,
            "the mount screen names the horse"
        );
        assert_eq!(
            menu.core.slots[SLOT_SADDLE],
            Slot::new(
                Source::Local,
                SLOT_SADDLE,
                SlotKind::MountArmor(EquipmentSlot::Saddle, horse())
            )
        );
        assert_eq!(
            menu.core.slots[SLOT_BODY_ARMOR],
            Slot::new(
                Source::Local,
                SLOT_BODY_ARMOR,
                SlotKind::MountArmor(EquipmentSlot::Body, horse())
            )
        );
        assert_eq!(
            menu.core.slots[2],
            Slot::new(Source::Inventory, 9, SlotKind::Plain)
        );
        let chested = new_menu(2, 5, horse());
        assert_eq!(chested.core.slots.len(), 2 + 15 + 36);
        assert_eq!(
            chested.core.slots[2],
            Slot::new(Source::External, 0, SlotKind::Plain)
        );
    }

    #[test]
    fn m11d_ha_horse_menu_takes_a_saddle_then_armour_from_the_player() {
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(9, stack("minecraft:saddle", 1));
        inventory.set_stack(10, stack("minecraft:iron_horse_armor", 1));
        let mut out = MenuOutput::default();
        menus.set_open(
            new_menu(1, 0, horse()),
            &mut inventory,
            None,
            &player(),
            &mut out,
        );
        menus.send_all_data(&mut inventory, None, &mut out);
        // Menu slot 2 is the main inventory's first slot (inventory 9).
        let state_id = menus.open_menu().unwrap().core.state_id();
        menus.handle_click(
            &shift_click(1, state_id, 2),
            &mut inventory,
            None,
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert_eq!(
            menus.open_menu().unwrap().local[SLOT_SADDLE].stack(),
            Some(&stack("minecraft:saddle", 1))
        );
        assert!(inventory.stack(9).unwrap().is_empty());
        // The armour goes to slot 1 (menu slot 3 is the next main-inventory stack).
        let state_id = menus.open_menu().unwrap().core.state_id();
        menus.handle_click(
            &shift_click(1, state_id, 3),
            &mut inventory,
            None,
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert_eq!(
            menus.open_menu().unwrap().local[SLOT_BODY_ARMOR].stack(),
            Some(&stack("minecraft:iron_horse_armor", 1))
        );
    }

    /// The mount screen's slots take what the mount's type is allowed to wear: a shift click
    /// puts anything else in the hotbar.
    #[test]
    fn horse_menu_refuses_what_the_mount_cannot_wear() {
        for (mount, item) in [
            ("minecraft:horse", "minecraft:red_carpet"),
            ("minecraft:donkey", "minecraft:iron_horse_armor"),
            ("minecraft:llama", "minecraft:iron_horse_armor"),
            ("minecraft:llama", "minecraft:saddle"),
        ] {
            let mut menus = PlayerMenus::new();
            let mut inventory = PlayerInventory::default();
            inventory.set_stack(9, stack(item, 1));
            let mut out = MenuOutput::default();
            let type_id = crate::entity::types::type_id(mount).unwrap();
            menus.set_open(
                new_menu(1, 0, type_id),
                &mut inventory,
                None,
                &player(),
                &mut out,
            );
            menus.send_all_data(&mut inventory, None, &mut out);
            let state_id = menus.open_menu().unwrap().core.state_id();
            menus.handle_click(
                &shift_click(1, state_id, 2),
                &mut inventory,
                None,
                &player(),
                true,
                &mut crate::loot::random::LegacyRandom::new(0),
                &mut out,
            );
            let local = &menus.open_menu().unwrap().local;
            assert!(local.iter().all(ItemSlot::is_empty), "{mount} {item}");
            assert_eq!(
                inventory.stack(0).unwrap(),
                stack(item, 1),
                "{mount} {item}"
            );
        }
    }

    #[test]
    fn m11d_ha_horse_menu_chest_slot_goes_to_the_player() {
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        let mut chest = vec![ItemSlot::Empty; 15];
        chest[0] = ItemSlot::from_stack(stack("minecraft:dirt", 10));
        let mut out = MenuOutput::default();
        menus.set_open(
            new_menu(3, 5, horse()),
            &mut inventory,
            None,
            &player(),
            &mut out,
        );
        menus.send_all_data(&mut inventory, Some(&mut chest), &mut out);
        menus.handle_click(
            &shift_click(3, 1, i32::try_from(SLOT_INVENTORY_START).unwrap()),
            &mut inventory,
            Some(&mut chest),
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert!(chest[0].is_empty());
        // The hotbar from the right: inventory 8.
        assert_eq!(inventory.stack(8).unwrap(), stack("minecraft:dirt", 10));
        assert!(out.packets.iter().any(|packet| matches!(
            packet,
            MenuPacket::SetSlot {
                container_id: 3,
                slot: 2,
                stack,
                ..
            } if stack.is_empty()
        )));
    }

    #[test]
    fn m11d_ha_horse_menu_hotbar_moves_to_main_directly() {
        let mut menu = new_menu(4, 0, horse());
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(0, stack("minecraft:stone", 5));
        let mut out = MenuOutput::default();
        let hotbar = SLOT_INVENTORY_START + 27;
        let clicked = {
            let Menu { core, local, logic } = &mut menu;
            let mut access = Access {
                inventory: &mut inventory,
                local,
                external: None,
                local_changed: false,
                local_notifications: 0,
                equipment_sets: 0,
                take_craft: crate::menu::TakeCraft::Removed,
                random: None,
            };
            logic.quick_move_stack(core, &mut access, &player(), hotbar, &mut out)
        };
        assert!(
            clicked.is_empty(),
            "the player-inventory branch returns EMPTY like vanilla"
        );
        assert_eq!(
            inventory.stack(9).unwrap(),
            stack("minecraft:stone", 5),
            "the stone reached the main inventory"
        );
        assert!(
            inventory.stack(0).unwrap().is_empty(),
            "the hotbar slot emptied"
        );
    }

    #[test]
    fn m11d_ha_horse_menu_player_slots_swap_between_main_and_hotbar() {
        let mut menus = PlayerMenus::new();
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(0, stack("minecraft:stone", 5));
        let mut out = MenuOutput::default();
        menus.set_open(
            new_menu(4, 0, horse()),
            &mut inventory,
            None,
            &player(),
            &mut out,
        );
        menus.send_all_data(&mut inventory, None, &mut out);
        // Hotbar slot 0 is menu slot 2 + 27.
        let hotbar = SLOT_INVENTORY_START + 27;
        menus.handle_click(
            &shift_click(4, 1, i32::try_from(hotbar).unwrap()),
            &mut inventory,
            None,
            &player(),
            true,
            &mut crate::loot::random::LegacyRandom::new(0),
            &mut out,
        );
        assert!(inventory.stack(0).unwrap().is_empty());
        assert_eq!(inventory.stack(9).unwrap(), stack("minecraft:stone", 5));
    }

    /// A player's item goes into the chest when it fits (the clicked stack is returned); with a
    /// full chest it swaps between main inventory and hotbar instead (EMPTY is returned).
    #[test]
    fn a_player_stack_prefers_the_chest_and_falls_back_to_the_player_swap() {
        let mut inventory = PlayerInventory::default();
        inventory.set_stack(9, stack("minecraft:dirt", 7));
        let mut chest = vec![ItemSlot::Empty; 15];
        let mut out = MenuOutput::default();
        let mut menu = new_menu(5, 5, horse());
        let main = SLOT_INVENTORY_START + 15;
        let shift = |menu: &mut Menu,
                     inventory: &mut PlayerInventory,
                     chest: &mut Vec<ItemSlot>,
                     out: &mut MenuOutput| {
            let Menu { core, local, logic } = menu;
            let mut access = Access {
                inventory,
                local,
                external: Some(chest),
                local_changed: false,
                local_notifications: 0,
                equipment_sets: 0,
                take_craft: crate::menu::TakeCraft::Removed,
                random: None,
            };
            logic.quick_move_stack(core, &mut access, &player(), main, out)
        };
        let clicked = shift(&mut menu, &mut inventory, &mut chest, &mut out);
        assert_eq!(clicked, stack("minecraft:dirt", 7));
        assert_eq!(chest[0].stack(), Some(&stack("minecraft:dirt", 7)));
        assert!(inventory.stack(9).unwrap().is_empty());

        chest.fill(ItemSlot::from_stack(stack("minecraft:stone", 64)));
        inventory.set_stack(9, stack("minecraft:dirt", 7));
        let clicked = shift(&mut menu, &mut inventory, &mut chest, &mut out);
        assert!(clicked.is_empty());
        assert!(inventory.stack(9).unwrap().is_empty());
        assert_eq!(inventory.stack(0).unwrap(), stack("minecraft:dirt", 7));
    }
}
