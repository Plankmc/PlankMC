//! Location-based enchantment effects (M10 design D34): `location_changed` with
//! `replace_disk` (Frost Walker's frosted ice) and attribute location effects (Soul Speed
//! with its boot damage), and the per-tick `tick` effects.
//!
//! W0 stub: nothing happens. EN (W1) fills it.

use plank_items::ItemStack;

use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// `EnchantmentHelper.runLocationChangedEffects` for `entity` wearing `equipment`.
pub fn location_changed(world: &mut dyn BlockWorld, entity: EntityRef, equipment: &[ItemStack]) {
    let _ = (world, entity, equipment);
}

/// `EnchantmentHelper.tickEffects` for `entity` wearing `equipment`.
pub fn tick_effects(world: &mut dyn BlockWorld, entity: EntityRef, equipment: &[ItemStack]) {
    let _ = (world, entity, equipment);
}
