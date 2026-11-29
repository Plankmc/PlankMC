//! A mob's equipment and drop chances (M11a design §3.1, MB).
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: MB fills the bodies and drops this allow"
)]

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

/// The default drop chance of an equipment slot (`Mob.DEFAULT_EQUIPMENT_DROP_CHANCE`).
pub const DEFAULT_DROP_CHANCE: f32 = 0.085;

/// The eight equipment slots of a mob, in `EquipmentSlot` declaration order.
#[derive(Debug, Clone, PartialEq)]
pub struct Equipment(pub [ItemStack; 8]);

impl Default for Equipment {
    fn default() -> Self {
        Self(std::array::from_fn(|_| ItemStack::EMPTY))
    }
}

impl Equipment {
    /// The stack in `slot`.
    pub fn get(&self, slot: EquipmentSlot) -> &ItemStack {
        &self.0[slot as usize]
    }

    /// Replaces the stack in `slot`, returning the old one.
    pub fn set(&mut self, slot: EquipmentSlot, stack: ItemStack) -> ItemStack {
        std::mem::replace(&mut self.0[slot as usize], stack)
    }
}

/// The drop chance of each equipment slot, in `EquipmentSlot` declaration order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropChances(pub [f32; 8]);

impl Default for DropChances {
    fn default() -> Self {
        Self([DEFAULT_DROP_CHANCE; 8])
    }
}
