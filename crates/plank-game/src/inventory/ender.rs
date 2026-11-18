//! The ender chest inventory (`PlayerEnderChestContainer`): 27 slots per player, saved in
//! `EnderItems`. Ender chest blocks only count viewers; each player sees their own items.

use plank_items::ItemSlot;

use crate::menu::Storage;

/// Number of ender chest slots.
pub const ENDER_SIZE: usize = 27;

/// A player's ender chest items.
#[derive(Debug, Clone, PartialEq)]
pub struct EnderItems {
    slots: Vec<ItemSlot>,
}

impl Default for EnderItems {
    fn default() -> Self {
        Self::new()
    }
}

impl EnderItems {
    /// An empty ender chest.
    pub fn new() -> Self {
        Self {
            slots: vec![ItemSlot::Empty; ENDER_SIZE],
        }
    }

    /// From stored slots (padded or cut to 27).
    pub fn from_slots(mut slots: Vec<ItemSlot>) -> Self {
        slots.resize(ENDER_SIZE, ItemSlot::Empty);
        Self { slots }
    }

    /// The slots.
    pub fn slots(&self) -> &[ItemSlot] {
        &self.slots
    }

    /// Number of locked slots.
    pub fn locked_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_locked()).count()
    }
}

impl Storage for EnderItems {
    fn size(&self) -> usize {
        ENDER_SIZE
    }

    fn get(&self, index: usize) -> &ItemSlot {
        self.slots.as_slice().get(index).unwrap_or(&ItemSlot::Empty)
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        if let Some(target) = self.slots.get_mut(index) {
            *target = slot;
        }
    }
}
