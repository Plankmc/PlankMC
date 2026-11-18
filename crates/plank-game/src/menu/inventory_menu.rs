//! Window 0, the player inventory menu (vanilla `InventoryMenu`), creative included.
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | 2x2 crafting result (local slot 4) |
//! | 1–4 | 2x2 crafting grid (local slots 0–3) |
//! | 5–8 | head, chest, legs, feet (inventory 39–36) |
//! | 9–35 | main inventory (inventory 9–35) |
//! | 36–44 | hotbar (inventory 0–8) |
//! | 45 | off-hand (inventory 40) |
//!
//! The result slot stays empty until the recipe work (W4-N) fills it through
//! [`MenuLogic::slots_changed`].

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ItemSlot, ItemStack};

use super::quick_move::move_item_stack_to;
use super::slot::{Slot, SlotKind, Source, equipment_slot_for_item};
use super::{
    Access, INVENTORY_CONTAINER_ID, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState,
    drop_or_place_in_inventory,
};
use crate::inventory::player::{ItemDrop, SLOT_OFFHAND};

/// Window 0's slot count.
pub const SLOT_COUNT: usize = 46;
/// The result slot.
pub const RESULT_SLOT: usize = 0;
/// Local index of the result.
pub const LOCAL_RESULT: usize = 4;

/// Window 0's slots.
pub fn slots() -> Vec<Slot> {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(Source::Local, LOCAL_RESULT, SlotKind::Result));
    for i in 0..4 {
        slots.push(Slot::new(Source::Local, i, SlotKind::Plain));
    }
    for (i, armor) in [
        EquipmentSlot::Head,
        EquipmentSlot::Chest,
        EquipmentSlot::Legs,
        EquipmentSlot::Feet,
    ]
    .into_iter()
    .enumerate()
    {
        slots.push(Slot::new(Source::Inventory, 39 - i, SlotKind::Armor(armor)));
    }
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    slots.push(Slot::new(
        Source::Inventory,
        SLOT_OFFHAND,
        SlotKind::Offhand,
    ));
    slots
}

/// A new window 0.
pub fn new_menu() -> Menu {
    Menu::new(
        MenuCore::new(INVENTORY_CONTAINER_ID, slots()),
        vec![ItemSlot::Empty; 5],
        Box::new(InventoryMenu),
    )
}

/// The window-0 menu slot of an inventory index (`findSlot`), if it has one.
pub const fn menu_slot_of(inventory_index: usize) -> Option<usize> {
    match inventory_index {
        0..=8 => Some(inventory_index + 36),
        9..=35 => Some(inventory_index),
        36..=39 => Some(44 - inventory_index),
        SLOT_OFFHAND => Some(45),
        _ => None,
    }
}

/// Takes the 2x2 grid's items (and clears the result).
pub fn take_grid(menu: &mut Menu) -> Vec<ItemStack> {
    let mut items = Vec::new();
    for (i, slot) in menu.local.iter_mut().enumerate() {
        let taken = std::mem::take(slot);
        if i < LOCAL_RESULT
            && let ItemSlot::Stack(stack) = taken
        {
            items.push(stack);
        }
    }
    items
}

/// Window 0's rules.
#[derive(Debug, Default)]
pub struct InventoryMenu;

impl MenuLogic for InventoryMenu {
    fn menu_type(&self) -> Option<i32> {
        None
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        _player: &PlayerState,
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
        let equipment = equipment_slot_for_item(&clicked);
        let free = |access: &Access<'_>, menu_slot: usize| {
            access
                .stack(&core.slots[menu_slot])
                .is_some_and(|s| s.is_empty())
        };
        let armor_target = match equipment {
            EquipmentSlot::Feet => Some(8),
            EquipmentSlot::Legs => Some(7),
            EquipmentSlot::Chest => Some(6),
            EquipmentSlot::Head => Some(5),
            _ => None,
        };
        let moved = if index == RESULT_SLOT {
            move_item_stack_to(core, access, out, &mut stack, 9, 45, true)
        } else if (1..9).contains(&index) {
            move_item_stack_to(core, access, out, &mut stack, 9, 45, false)
        } else if let Some(target) = armor_target.filter(|&t| free(access, t)) {
            move_item_stack_to(core, access, out, &mut stack, target, target + 1, false)
        } else if equipment == EquipmentSlot::Offhand && free(access, 45) {
            move_item_stack_to(core, access, out, &mut stack, 45, 46, false)
        } else if (9..36).contains(&index) {
            move_item_stack_to(core, access, out, &mut stack, 36, 45, false)
        } else if (36..45).contains(&index) {
            move_item_stack_to(core, access, out, &mut stack, 9, 36, false)
        } else {
            move_item_stack_to(core, access, out, &mut stack, 9, 45, false)
        };
        if !moved {
            return ItemStack::EMPTY;
        }
        if stack.is_empty() {
            access.put_by_player(&slot, ItemStack::EMPTY, out);
        } else {
            access.put(&slot, stack.clone());
        }
        if stack.count() == clicked.count() {
            return ItemStack::EMPTY;
        }
        self.on_take(core, access, index, &stack, out);
        if index == RESULT_SLOT && !stack.is_empty() {
            // The part of the result that did not fit is thrown; the grid recomputes the
            // result afterwards.
            access.put(&slot, ItemStack::EMPTY);
            out.drops.push(ItemDrop {
                stack,
                thrown_from_hand: false,
                predicted: true,
            });
        }
        clicked
    }

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, slot: usize) -> bool {
        slot != RESULT_SLOT
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        // `resultSlots.clearContent()`, then `clearContainer(craftSlots)`.
        if let Some(result) = access.local.get_mut(LOCAL_RESULT) {
            *result = ItemSlot::Empty;
        }
        for i in 0..LOCAL_RESULT {
            let taken = std::mem::take(&mut access.local[i]);
            if let ItemSlot::Stack(stack) = taken {
                drop_or_place_in_inventory(access.inventory, stack, player, out);
            }
        }
    }

    fn is_crafting(&self) -> bool {
        true
    }
}

impl super::PlayerMenus {
    /// `set_creative_mode_slot` with a valid slot (1..=45) and valid data: window 0's slot is
    /// set by the player, recorded as the client's (no echo) and window 0 broadcasts its
    /// changes. A locked slot is left alone and resent instead (D19); returns `false` then.
    pub fn set_creative_slot(
        &mut self,
        inventory: &mut crate::inventory::player::PlayerInventory,
        slot: usize,
        stack: ItemStack,
        out: &mut MenuOutput,
    ) -> bool {
        let Some(target) = self.inventory.core.slots.get(slot).copied() else {
            return false;
        };
        self.inventory.core.set_remote_slot(slot, &stack);
        let accepted = {
            let (core, logic, mut access) = super::split!(&mut self.inventory, inventory, None);
            let accepted = !access.slot(&target).is_locked();
            if accepted {
                access.put_by_player(&target, stack, out);
                if access.local_changed {
                    access.local_changed = false;
                    logic.slots_changed(core, &mut access, out);
                }
            }
            accepted
        };
        self.broadcast_inventory_changes(inventory, out);
        accepted
    }
}
