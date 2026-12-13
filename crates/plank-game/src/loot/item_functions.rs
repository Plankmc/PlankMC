//! Loot functions that work on a whole stack: `set_damage` and `enchant_with_levels`.
//!
//! The evaluator keeps a stack in progress as item, count and patch ([`super::eval`]); these
//! helpers take it as a real stack, change it and hand it back. They mirror vanilla's
//! `SetItemDamageFunction` and `EnchantWithLevelsFunction`, including when the random is
//! drawn.

use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

use super::random::RandomSource;
use crate::inventory::durability::is_damageable;
use crate::village::trade_tables::data::TagSet;
use crate::village::trade_tables::enchant::select_enchantment;

/// `SetItemDamageFunction.run`'s arithmetic: a damageable `stack` gets `damage` set so that
/// the fraction of durability left is `1 - clamp(roll + base)`, where `base` is the stack's
/// own fraction left with `add` and 0 otherwise. Nothing changes (and `roll` is not called) for
/// a stack that cannot be damaged.
pub fn set_damage(stack: &mut ItemStack, add: bool, roll: impl FnOnce() -> f32) {
    if !is_damageable(stack) {
        return;
    }
    let max_damage = stack.max_damage().unwrap_or(0);
    #[allow(
        clippy::cast_precision_loss,
        reason = "vanilla's (float) of the durability"
    )]
    let (max, used) = (max_damage as f32, stack.damage() as f32);
    let base = if add { 1.0 - used / max } else { 0.0 };
    let pct = 1.0 - (roll() + base).clamp(0.0, 1.0);
    // `Mth.floor` of a float.
    #[allow(clippy::cast_possible_truncation, reason = "Mth.floor to an int")]
    let damage = (pct * max).floor() as i32;
    stack.set(ComponentType::DAMAGE, ComponentValue::Int(damage));
}

/// `EnchantWithLevelsFunction.run`: the enchantments `cost` levels give `stack` (nothing for
/// a stack without the `enchantable` component, which draws nothing), a book becoming an
/// enchanted book first.
pub fn enchant_with_levels(
    stack: &mut ItemStack,
    random: &mut dyn RandomSource,
    cost: i32,
    options: Option<&TagSet>,
) {
    let entries = match enchantable(stack) {
        Some(enchantable) => {
            select_enchantment(random, stack.item().name(), enchantable, cost, options)
        }
        None => Vec::new(),
    };
    if stack.item() == item("minecraft:book") {
        *stack = ItemStack::of(item("minecraft:enchanted_book"), 1);
    }
    if entries.is_empty() {
        return;
    }
    let ty = if stack.item() == item("minecraft:enchanted_book") {
        ComponentType::STORED_ENCHANTMENTS
    } else {
        ComponentType::ENCHANTMENTS
    };
    crate::village::offers::merge_enchantments(stack, ty, &entries);
}

/// The `enchantable` component value.
fn enchantable(stack: &ItemStack) -> Option<i32> {
    match stack.get(ComponentType::ENCHANTABLE) {
        Some(ComponentValue::Enchantable(enchantable)) => Some(enchantable.value),
        _ => None,
    }
}

/// The item with the identifier `name` (air when unknown).
fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap_or(ItemId::AIR)
}
