//! The player inventory (vanilla `Inventory` with the player's `EntityEquipment`): 36 item
//! slots (0–8 the hotbar), the armor slots 36–39 (feet, legs, chest, head), the off-hand 40,
//! the unused body and saddle slots 41 and 42, and the selected hotbar slot.
//!
//! Slots hold [`ItemSlot`]s: a locked slot (an undecodable stack kept verbatim, D19) counts as
//! occupied and is never moved, merged or replaced by anything in this module; operations
//! that would touch one are refused (`false`/`None`), and the caller resynchronises the client.

use plank_items::components::equippable::EquipmentSlot;
use plank_items::{ComponentType, ItemSlot, ItemStack};

use crate::menu::slot::{CONTAINER_MAX_STACK, is_enchanted};

/// Number of item slots (`Inventory.INVENTORY_SIZE`).
pub const INVENTORY_SIZE: usize = 36;
/// Number of hotbar slots (`Inventory.SELECTION_SIZE`).
pub const SELECTION_SIZE: usize = 9;
/// Inventory index of the feet armor slot.
pub const SLOT_FEET: usize = 36;
/// Inventory index of the legs armor slot.
pub const SLOT_LEGS: usize = 37;
/// Inventory index of the chest armor slot.
pub const SLOT_CHEST: usize = 38;
/// Inventory index of the head armor slot.
pub const SLOT_HEAD: usize = 39;
/// Inventory index of the off-hand (`Inventory.SLOT_OFFHAND`).
pub const SLOT_OFFHAND: usize = 40;
/// Inventory index of the body armor slot (unused by players).
pub const SLOT_BODY: usize = 41;
/// Inventory index of the saddle slot (unused by players).
pub const SLOT_SADDLE: usize = 42;
/// `getContainerSize`.
pub const CONTAINER_SIZE: usize = 43;

static EMPTY_SLOT: ItemSlot = ItemSlot::Empty;

/// A stack to throw out of the player's hands (vanilla `Player.drop(stack, thrownFromHand,
/// prediction)`). The application spawns the item entity in front of the player's eyes, with
/// a pickup delay of 40 ticks.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemDrop {
    /// The stack (never empty).
    pub stack: ItemStack,
    /// Whether the player threw it (the item entity records the player as its thrower).
    pub thrown_from_hand: bool,
    /// Whether the client predicted the drop (`Prediction.PREDICTED`): the arm swing is then
    /// sent to the other players only.
    pub predicted: bool,
}

/// The index in `plank_items::slot::EQUIPMENT_SLOTS` of an equipment-backed inventory index.
const fn equipment_index(slot: usize) -> Option<usize> {
    match slot {
        SLOT_FEET => Some(2),
        SLOT_LEGS => Some(3),
        SLOT_CHEST => Some(4),
        SLOT_HEAD => Some(5),
        SLOT_OFFHAND => Some(1),
        SLOT_BODY => Some(6),
        SLOT_SADDLE => Some(7),
        _ => None,
    }
}

/// The inventory index of an equipment slot (`EquipmentSlot.getIndex(36)`); `None` for the
/// main hand, which is the selected hotbar slot.
pub const fn inventory_index(slot: EquipmentSlot) -> Option<usize> {
    match slot {
        EquipmentSlot::Mainhand => None,
        EquipmentSlot::Offhand => Some(SLOT_OFFHAND),
        EquipmentSlot::Feet => Some(SLOT_FEET),
        EquipmentSlot::Legs => Some(SLOT_LEGS),
        EquipmentSlot::Chest => Some(SLOT_CHEST),
        EquipmentSlot::Head => Some(SLOT_HEAD),
        EquipmentSlot::Body => Some(SLOT_BODY),
        EquipmentSlot::Saddle => Some(SLOT_SADDLE),
    }
}

/// `ItemStack.isDamaged`: a damageable item with damage above zero.
pub fn is_damaged(stack: &ItemStack) -> bool {
    stack.max_damage().is_some()
        && !stack.has(ComponentType::UNBREAKABLE)
        && stack.has(ComponentType::DAMAGE)
        && stack.damage() > 0
}

/// What a right-click swap with an equipment slot did
/// (`Equippable.swapWithEquipmentSlot`).
#[derive(Debug, Clone, PartialEq)]
pub enum EquipSwap {
    /// The stack is no swappable equippable the player can wear (vanilla `PASS`).
    Pass,
    /// The worn stack cannot change (a binding curse, or the same stack; vanilla `FAIL`).
    Fail,
    /// The equipment slot took the stack.
    Swapped {
        /// The slot that changed.
        slot: EquipmentSlot,
        /// The stack now worn.
        equipped: ItemStack,
        /// The old stack that did not fit the inventory (thrown from the player).
        dropped: Option<ItemStack>,
    },
}

/// A player's items.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerInventory {
    items: Vec<ItemSlot>,
    /// `EntityEquipment`, in `plank_items::slot::EQUIPMENT_SLOTS` order. The `mainhand` entry is never used by
    /// players (the main hand is the selected slot) but is kept for the save.
    equipment: [ItemSlot; 8],
    selected: u8,
}

impl Default for PlayerInventory {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerInventory {
    /// An empty inventory with slot 0 selected.
    pub fn new() -> Self {
        Self {
            items: vec![ItemSlot::Empty; INVENTORY_SIZE],
            equipment: Default::default(),
            selected: 0,
        }
    }

    /// An inventory from stored slots; `items` is padded or cut to 36 slots and `selected` is
    /// clamped to the hotbar.
    pub fn from_parts(mut items: Vec<ItemSlot>, equipment: [ItemSlot; 8], selected: u8) -> Self {
        items.resize(INVENTORY_SIZE, ItemSlot::Empty);
        Self {
            items,
            equipment,
            selected: selected.min(8),
        }
    }

    /// The 36 item slots.
    pub fn items(&self) -> &[ItemSlot] {
        &self.items
    }

    /// The equipment slots in `plank_items::slot::EQUIPMENT_SLOTS` order.
    pub fn equipment(&self) -> &[ItemSlot; 8] {
        &self.equipment
    }

    /// The selected hotbar slot, 0..=8.
    pub const fn selected(&self) -> u8 {
        self.selected
    }

    /// Selects a hotbar slot (values above 8 are ignored, like `setSelectedSlot`'s check).
    pub fn set_selected(&mut self, slot: u8) {
        if usize::from(slot) < SELECTION_SIZE {
            self.selected = slot;
        }
    }

    /// The slot at an inventory index (0..43; anything else reads as empty).
    pub fn get(&self, index: usize) -> &ItemSlot {
        if index < INVENTORY_SIZE {
            return &self.items[index];
        }
        equipment_index(index).map_or(&EMPTY_SLOT, |i| &self.equipment[i])
    }

    /// Replaces the slot at an inventory index (out-of-range indices are ignored).
    pub fn set(&mut self, index: usize, slot: ItemSlot) {
        if index < INVENTORY_SIZE {
            self.items[index] = slot;
        } else if let Some(i) = equipment_index(index) {
            self.equipment[i] = slot;
        }
    }

    /// Sets a decoded stack (empty stacks clear the slot).
    pub fn set_stack(&mut self, index: usize, stack: ItemStack) {
        self.set(index, ItemSlot::from_stack(stack));
    }

    /// The decoded stack at an index: the empty stack for an empty slot, `None` when the slot
    /// is locked.
    pub fn stack(&self, index: usize) -> Option<ItemStack> {
        match self.get(index) {
            ItemSlot::Empty => Some(ItemStack::EMPTY),
            ItemSlot::Stack(stack) => Some(stack.clone()),
            ItemSlot::Locked(_) => None,
        }
    }

    /// What the client is shown at an index.
    pub fn client_view(&self, index: usize) -> ItemStack {
        self.get(index).client_view()
    }

    /// Whether the slot at an index is locked.
    pub fn is_locked(&self, index: usize) -> bool {
        self.get(index).is_locked()
    }

    /// The equipment slot `slot` (the main hand is the selected hotbar slot).
    pub fn equipment_slot(&self, slot: EquipmentSlot) -> &ItemSlot {
        match inventory_index(slot) {
            Some(index) => self.get(index),
            None => &self.items[usize::from(self.selected)],
        }
    }

    /// The selected hotbar slot's content.
    pub fn main_hand(&self) -> &ItemSlot {
        &self.items[usize::from(self.selected)]
    }

    /// The off-hand's content.
    pub fn off_hand(&self) -> &ItemSlot {
        &self.equipment[1]
    }

    /// The decoded main-hand stack for game rules (digging speed, placement); a locked stack
    /// counts as empty so that nothing ever rewrites it.
    pub fn main_hand_stack(&self) -> ItemStack {
        self.main_hand().stack().cloned().unwrap_or_default()
    }

    /// The decoded off-hand stack for game rules (locked counts as empty).
    pub fn off_hand_stack(&self) -> ItemStack {
        self.off_hand().stack().cloned().unwrap_or_default()
    }

    /// Replaces the main-hand stack (refused when the slot is locked).
    pub fn set_main_hand(&mut self, stack: ItemStack) -> bool {
        let index = usize::from(self.selected);
        if self.items[index].is_locked() {
            return false;
        }
        self.items[index] = ItemSlot::from_stack(stack);
        true
    }

    /// Whether any slot is locked (for the once-per-load log line).
    pub fn locked_count(&self) -> usize {
        self.items
            .iter()
            .chain(self.equipment.iter())
            .filter(|slot| slot.is_locked())
            .count()
    }

    // -----------------------------------------------------------------------------------------
    // Vanilla `Inventory` operations
    // -----------------------------------------------------------------------------------------

    /// `getMaxStackSize(stack)` of the inventory container.
    fn limit(stack: &ItemStack) -> i32 {
        CONTAINER_MAX_STACK.min(stack.max_stack_size())
    }

    /// `hasRemainingSpaceForItem`.
    fn has_remaining_space_for(&self, index: usize, stack: &ItemStack) -> bool {
        match self.get(index) {
            ItemSlot::Stack(existing) => {
                existing.is_same_item_same_components(stack)
                    && existing.is_stackable()
                    && existing.count() < Self::limit(existing)
            }
            _ => false,
        }
    }

    /// `getSlotWithRemainingSpace`: the selected slot, the off-hand, then 0..36.
    pub fn slot_with_remaining_space(&self, stack: &ItemStack) -> Option<usize> {
        let selected = usize::from(self.selected);
        if self.has_remaining_space_for(selected, stack) {
            return Some(selected);
        }
        if self.has_remaining_space_for(SLOT_OFFHAND, stack) {
            return Some(SLOT_OFFHAND);
        }
        (0..INVENTORY_SIZE).find(|&i| self.has_remaining_space_for(i, stack))
    }

    /// `getFreeSlot`: the first empty item slot.
    pub fn free_slot(&self) -> Option<usize> {
        self.items.iter().position(ItemSlot::is_empty)
    }

    /// `addResource(slot, stack)`: moves what fits into `index`; returns the count left.
    fn add_resource_at(&mut self, index: usize, stack: &ItemStack) -> i32 {
        let count = stack.count();
        let existing = match self.get(index) {
            ItemSlot::Empty => ItemStack::EMPTY,
            ItemSlot::Stack(existing) => existing.clone(),
            ItemSlot::Locked(_) => return count,
        };
        let limit = if existing.is_empty() {
            Self::limit(stack)
        } else {
            Self::limit(&existing)
        };
        let to_add = count.min(limit - existing.count());
        if to_add <= 0 {
            return count;
        }
        let updated = if existing.is_empty() {
            stack.copy_with_count(to_add)
        } else {
            existing.copy_with_count(existing.count() + to_add)
        };
        self.set_stack(index, updated);
        count - to_add
    }

    /// `addResource(stack)`: into the first slot with room, else the first free slot.
    fn add_resource(&mut self, stack: &ItemStack) -> i32 {
        match self
            .slot_with_remaining_space(stack)
            .or_else(|| self.free_slot())
        {
            Some(index) => self.add_resource_at(index, stack),
            None => stack.count(),
        }
    }

    /// `Inventory.add(stack)`: merges into existing stacks and free slots; `stack` keeps what
    /// did not fit. With infinite materials (creative) whatever does not fit is destroyed and
    /// the add counts as a success. Returns whether anything was added.
    pub fn add(&mut self, stack: &mut ItemStack, infinite_materials: bool) -> bool {
        self.add_at(None, stack, infinite_materials)
    }

    /// `Inventory.add(slot, stack)`.
    fn add_at(
        &mut self,
        slot: Option<usize>,
        stack: &mut ItemStack,
        infinite_materials: bool,
    ) -> bool {
        if stack.is_empty() {
            return false;
        }
        if is_damaged(stack) {
            let slot = slot.or_else(|| self.free_slot());
            if let Some(index) = slot
                && !self.is_locked(index)
            {
                self.set_stack(index, std::mem::take(stack));
                return true;
            }
            if infinite_materials {
                *stack = ItemStack::EMPTY;
                return true;
            }
            return false;
        }
        // Like vanilla, the result only reflects the last round: a stack that partly fits
        // returns `false` (the stack still shrank).
        let mut last;
        loop {
            last = stack.count();
            let left = match slot {
                None => self.add_resource(stack),
                Some(index) => self.add_resource_at(index, stack),
            };
            stack.set_count(left);
            if stack.is_empty() || left >= last {
                break;
            }
        }
        if stack.count() == last && infinite_materials {
            *stack = ItemStack::EMPTY;
            return true;
        }
        stack.count() < last
    }

    /// `placeItemBackInInventory(stack, sendPacket = true)`: fills slots with room, then free
    /// slots, recording each filled inventory index (the caller sends `set_player_inventory`
    /// for them, in order); what does not fit is returned (vanilla drops it).
    pub fn place_back(
        &mut self,
        mut stack: ItemStack,
        infinite_materials: bool,
        filled: &mut Vec<usize>,
    ) -> ItemStack {
        while !stack.is_empty() {
            let Some(index) = self
                .slot_with_remaining_space(&stack)
                .or_else(|| self.free_slot())
            else {
                return stack;
            };
            let present = self.get(index).stack().map_or(0, ItemStack::count);
            let mut part = stack.split(stack.max_stack_size() - present);
            if self.add_at(Some(index), &mut part, infinite_materials) {
                filled.push(index);
            }
        }
        ItemStack::EMPTY
    }

    /// `removeFromSelected(all)`: one item or the whole selected stack (nothing from a locked
    /// slot).
    pub fn remove_from_selected(&mut self, all: bool) -> ItemStack {
        let index = usize::from(self.selected);
        let ItemSlot::Stack(mut stack) = self.items[index].clone() else {
            return ItemStack::EMPTY;
        };
        let amount = if all { stack.count() } else { 1 };
        let removed = stack.split(amount);
        self.items[index] = ItemSlot::from_stack(stack);
        removed
    }

    /// `SWAP_ITEM_WITH_OFFHAND`: exchanges the main hand and the off-hand. Refused (`false`)
    /// when either slot is locked.
    pub fn swap_hands(&mut self) -> bool {
        let index = usize::from(self.selected);
        if self.items[index].is_locked() || self.equipment[1].is_locked() {
            return false;
        }
        std::mem::swap(&mut self.items[index], &mut self.equipment[1]);
        true
    }

    /// `Equippable.swapWithEquipmentSlot`'s inventory part of a player's item use: the
    /// swappable equippable in `stack` moves into its equipment slot and the worn stack comes
    /// back to the hand (a stack of one) or the inventory. A creative player keeps the used
    /// item. The caller counts the item use, plays the equip sound, posts the game event and
    /// throws `dropped`; it writes `stack` back (it is the hand after the swap).
    pub fn swap_with_equipment_slot(&mut self, stack: &mut ItemStack, creative: bool) -> EquipSwap {
        use crate::menu::slot::{equippable, is_equippable_in};

        let Some(item) = equippable(stack) else {
            return EquipSwap::Pass;
        };
        let slot = item.slot;
        if !item.swappable || !is_equippable_in(stack, slot) {
            return EquipSwap::Pass;
        }
        if self.equipment_slot(slot).is_locked() {
            return EquipSwap::Fail;
        }
        let worn = self
            .equipment_slot(slot)
            .stack()
            .cloned()
            .unwrap_or_default();
        if (!creative && crate::enchant::prevents_armor_change(&worn))
            || worn.is_same_item_same_components(stack)
        {
            return EquipSwap::Fail;
        }
        if stack.count() > 1 {
            let equipped = stack.split(1);
            self.set_equipment_stack(slot, equipped.clone());
            let mut back = worn;
            let dropped = if back.is_empty() || self.add(&mut back, creative) {
                None
            } else {
                Some(back)
            };
            return EquipSwap::Swapped {
                slot,
                equipped,
                dropped,
            };
        }
        // A stack of one: the hand gets the worn stack (or stays, in creative with an empty
        // slot) and the slot the used item (a copy in creative).
        let held = if !worn.is_empty() {
            worn
        } else if creative {
            stack.clone()
        } else {
            ItemStack::EMPTY
        };
        let equipped = if creative {
            stack.clone()
        } else {
            std::mem::take(stack)
        };
        self.set_equipment_stack(slot, equipped.clone());
        *stack = held;
        EquipSwap::Swapped {
            slot,
            equipped,
            dropped: None,
        }
    }

    /// Writes an equipment slot (the main hand is the selected hotbar slot).
    fn set_equipment_stack(&mut self, slot: EquipmentSlot, stack: ItemStack) {
        match inventory_index(slot) {
            Some(index) => self.set_stack(index, stack),
            None => self.set_stack(usize::from(self.selected), stack),
        }
    }

    /// `findSlotMatchingItem`: the first item slot holding the same item and components.
    pub fn find_slot_matching(&self, stack: &ItemStack) -> Option<usize> {
        self.items.iter().position(|slot| {
            slot.stack()
                .is_some_and(|existing| existing.is_same_item_same_components(stack))
        })
    }

    /// `getSuitableHotbarSlot`: the first empty hotbar slot from the selection (wrapping), else
    /// the first one that is not enchanted, else the selection. Locked slots count as
    /// enchanted (they are never chosen while another slot is suitable).
    pub fn suitable_hotbar_slot(&self) -> usize {
        let selected = usize::from(self.selected);
        let order = (0..SELECTION_SIZE).map(|i| (selected + i) % SELECTION_SIZE);
        if let Some(index) = order.clone().find(|&i| self.items[i].is_empty()) {
            return index;
        }
        order
            .clone()
            .find(|&i| self.items[i].stack().is_some_and(|s| !is_enchanted(s)))
            .unwrap_or(selected)
    }

    /// `pickSlot(slot)`: selects a suitable hotbar slot and swaps it with `slot`. Refused when
    /// either slot is locked (the selection does not change then either).
    pub fn pick_slot(&mut self, slot: usize) -> bool {
        let target = self.suitable_hotbar_slot();
        if slot >= INVENTORY_SIZE || self.items[target].is_locked() || self.items[slot].is_locked()
        {
            return false;
        }
        self.set_selected(u8::try_from(target).unwrap_or(0));
        self.items.swap(target, slot);
        true
    }

    /// `addAndPickItem(stack)`: selects a suitable hotbar slot, moves what is there to the first
    /// free slot (overwriting it when there is none) and puts `stack` there. Refused when the
    /// chosen slot is locked.
    pub fn add_and_pick(&mut self, stack: ItemStack) -> bool {
        let target = self.suitable_hotbar_slot();
        if self.items[target].is_locked() {
            return false;
        }
        self.set_selected(u8::try_from(target).unwrap_or(0));
        if !self.items[target].is_empty()
            && let Some(free) = self.free_slot()
        {
            self.items[free] = self.items[target].clone();
        }
        self.items[target] = ItemSlot::from_stack(stack);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_items::ItemId;

    fn stack(name: &str, count: i32) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).expect(name), count)
    }

    #[test]
    fn add_fills_selected_then_offhand_then_free_slots() {
        let mut inv = PlayerInventory::new();
        inv.set_selected(2);
        inv.set_stack(2, stack("minecraft:stone", 60));
        inv.set_stack(SLOT_OFFHAND, stack("minecraft:stone", 62));
        inv.set_stack(0, stack("minecraft:dirt", 1));
        let mut incoming = stack("minecraft:stone", 10);
        assert!(inv.add(&mut incoming, false));
        assert!(incoming.is_empty());
        assert_eq!(inv.stack(2).unwrap().count(), 64);
        assert_eq!(inv.stack(SLOT_OFFHAND).unwrap().count(), 64);
        assert_eq!(inv.stack(1).unwrap(), stack("minecraft:stone", 4));
    }

    #[test]
    fn add_partial_returns_false_and_creative_destroys_the_rest() {
        let mut inv = PlayerInventory::new();
        for i in 0..INVENTORY_SIZE {
            inv.set_stack(i, stack("minecraft:dirt", 64));
        }
        inv.set_stack(5, stack("minecraft:stone", 60));
        let mut incoming = stack("minecraft:stone", 10);
        assert!(!inv.add(&mut incoming, false));
        assert_eq!(incoming.count(), 6);
        assert!(inv.add(&mut incoming, true));
        assert!(incoming.is_empty());
    }

    #[test]
    fn place_back_records_filled_slots_and_returns_overflow() {
        let mut inv = PlayerInventory::new();
        for i in 1..INVENTORY_SIZE {
            inv.set_stack(i, stack("minecraft:dirt", 64));
        }
        inv.set_stack(0, stack("minecraft:stone", 40));
        let mut filled = Vec::new();
        let rest = inv.place_back(stack("minecraft:stone", 30), false, &mut filled);
        assert_eq!(filled, vec![0]);
        assert_eq!(rest, stack("minecraft:stone", 6));
    }

    #[test]
    fn pick_prefers_empty_then_unenchanted_hotbar_slot() {
        let mut inv = PlayerInventory::new();
        for i in 0..SELECTION_SIZE {
            inv.set_stack(i, stack("minecraft:dirt", 1));
        }
        inv.set_selected(4);
        inv.set_stack(20, stack("minecraft:stone", 3));
        assert!(inv.pick_slot(20));
        assert_eq!(inv.selected(), 4);
        assert_eq!(inv.stack(4).unwrap(), stack("minecraft:stone", 3));
        assert_eq!(inv.stack(20).unwrap(), stack("minecraft:dirt", 1));
        inv.set(6, ItemSlot::Empty);
        assert!(inv.add_and_pick(stack("minecraft:glass", 1)));
        assert_eq!(inv.selected(), 6);
    }
}
