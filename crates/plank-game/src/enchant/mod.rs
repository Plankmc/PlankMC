//! The enchantment-effect evaluator (M10 design D34): every enchantment from the registry
//! data, value effects with level-based values ([`value`]), effect components
//! ([`effects`]) and location effects ([`location`]), conditions through the loot-condition
//! engine. These are the entry points the damage pipeline, melee, durability, Mending and the
//! living tick call (vanilla's `EnchantmentHelper`).
//!
//! W0 stub: no enchantment has an effect; every entry point passes its input through. EN
//! (W1) fills them.

pub mod effects;
pub mod location;
pub mod value;

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;

use crate::attribute::AttributeModifier;
use crate::entity::EntityRef;
use crate::living::damage::DamageSource;
use crate::util::java_random::JavaRandom;
use effects::PostAttackEffect;

/// `EnchantmentHelper.modifyDamage`: the melee damage of `weapon` against `target`.
pub fn modify_damage(
    weapon: &ItemStack,
    target: Option<EntityRef>,
    source: &DamageSource,
    damage: f32,
    random: &mut JavaRandom,
) -> f32 {
    let _ = (weapon, target, source, random);
    damage
}

/// `EnchantmentHelper.getDamageProtection`: the summed protection of `equipment` against
/// `source` (the pipeline caps it at 20).
pub fn damage_protection(
    equipment: &[ItemStack],
    source: &DamageSource,
    random: &mut JavaRandom,
) -> f32 {
    let _ = (equipment, source, random);
    0.0
}

/// `EnchantmentHelper.isImmuneToDamage`: a `damage_immunity` effect of `equipment` matches.
pub fn is_immune_to_damage(equipment: &[ItemStack], source: &DamageSource) -> bool {
    let _ = (equipment, source);
    false
}

/// `EnchantmentHelper.modifyKnockback`.
pub fn modify_knockback(
    weapon: &ItemStack,
    target: Option<EntityRef>,
    source: &DamageSource,
    knockback: f32,
    random: &mut JavaRandom,
) -> f32 {
    let _ = (weapon, target, source, random);
    knockback
}

/// `EnchantmentHelper.modifyArmorEffectiveness` (Breach).
pub fn modify_armor_effectiveness(
    weapon: &ItemStack,
    target: Option<EntityRef>,
    source: &DamageSource,
    effectiveness: f32,
    random: &mut JavaRandom,
) -> f32 {
    let _ = (weapon, target, source, random);
    effectiveness
}

/// `EnchantmentHelper.doPostAttackEffects`: what Fire Aspect, Thorns and friends do after a
/// hit, in the components' order.
pub fn post_attack(
    weapon: &ItemStack,
    victim_equipment: &[ItemStack],
    source: &DamageSource,
    random: &mut JavaRandom,
) -> Vec<PostAttackEffect> {
    let _ = (weapon, victim_equipment, source, random);
    Vec::new()
}

/// `EnchantmentHelper.processDurabilityChange` (Unbreaking's `remove_binomial` on the
/// engine): the damage `stack` actually takes.
pub fn process_durability_change(stack: &ItemStack, damage: i32, random: &mut JavaRandom) -> i32 {
    let _ = (stack, random);
    damage
}

/// `EnchantmentHelper.modifyDurabilityToRepairFromXp` (Mending): the durability `xp` points
/// repair on `stack`.
pub fn repair_with_xp(stack: &ItemStack, xp: i32, random: &mut JavaRandom) -> i32 {
    let _ = (stack, xp, random);
    0
}

/// The `attributes` effects of `stack`'s enchantments in `slot` (D21 applies them).
pub fn attribute_modifiers(
    stack: &ItemStack,
    slot: EquipmentSlot,
) -> Vec<(String, AttributeModifier)> {
    let _ = (stack, slot);
    Vec::new()
}

/// `prevent_equipment_drop` (Curse of Vanishing).
pub fn prevents_equipment_drop(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}

/// `prevent_armor_change` (Curse of Binding).
pub fn prevents_armor_change(stack: &ItemStack) -> bool {
    let _ = stack;
    false
}
