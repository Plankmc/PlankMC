//! Equipment attribute modifiers (M10 design D21): the item's `attribute_modifiers` per slot
//! group, applied on `detectEquipmentUpdates` (and at packet time after actions, Paper's
//! `update-equipment-on-player-actions`), plus the enchantments' `attributes` effects per
//! slot (D34).
//!
//! W0 stub: no modifiers. AT (W1) fills it.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

use super::AttributeModifier;

/// The modifiers `stack` gives in `slot`, as `(attribute key, modifier)` pairs in the
/// component's order.
pub fn modifiers(stack: &ItemStack, slot: EquipmentSlot) -> Vec<(String, AttributeModifier)> {
    let _ = (stack, slot);
    Vec::new()
}
