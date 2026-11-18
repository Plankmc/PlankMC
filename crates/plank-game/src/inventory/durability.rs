//! Item durability: vanilla `ItemStack.hurtAndBreak` and the Unbreaking enchantment's
//! `item_damage` effect.

use plank_items::{ComponentType, ComponentValue, ItemStack};

use crate::loot::eval::enchantment_level;
use crate::loot::random::RandomSource;

/// `ItemStack.isDamageableItem`: has `max_damage` and `damage`, and no `unbreakable`.
pub fn is_damageable(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && stack.max_damage().is_some()
        && !stack.has(ComponentType::UNBREAKABLE)
        && stack.has(ComponentType::DAMAGE)
}

/// Whether `stack` is in `#minecraft:enchantable/armor` (Unbreaking's armor branch).
fn is_enchantable_armor(stack: &ItemStack) -> bool {
    plank_data::tags::registry_tag("minecraft:item", "minecraft:enchantable/armor")
        .is_some_and(|tag| tag.contains(u32::from(stack.item().raw())))
}

/// `EnchantmentHelper.processDurabilityChange` for a positive `amount`: Unbreaking's
/// `remove_binomial` (`2l / (5l + 5)` for armor, `l / (l + 1)` otherwise) removes each point
/// of damage with that chance, one `nextFloat` per point.
fn process_durability_change(stack: &ItemStack, amount: i32, random: &mut dyn RandomSource) -> i32 {
    let level = plank_items::registry::id_of("minecraft:enchantment", "minecraft:unbreaking")
        .map_or(0, |id| enchantment_level(stack, id));
    if level <= 0 {
        return amount;
    }
    // Levels are at most 255.
    #[allow(clippy::cast_precision_loss)]
    let level = level as f32;
    let chance = if is_enchantable_armor(stack) {
        (2.0 + 2.0 * (level - 1.0)) / (10.0 + 5.0 * (level - 1.0))
    } else {
        (1.0 + (level - 1.0)) / (2.0 + (level - 1.0))
    };
    let mut removed = 0;
    for _ in 0..amount {
        if random.next_float() < chance {
            removed += 1;
        }
    }
    amount - removed
}

/// What [`hurt_and_break`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durability {
    /// The stack is not damageable, the holder has infinite materials or every point was
    /// absorbed: nothing changed.
    Unchanged,
    /// The `damage` component changed.
    Damaged,
    /// The stack reached `max_damage` and shrank by one (`onBreak`: the holder broadcasts the
    /// slot's break entity event).
    Broke,
}

/// `ItemStack.hurtAndBreak(amount, level, player, onBreak)`: a holder with infinite materials
/// (creative) is spared; a positive `amount` goes through Unbreaking; the new damage is
/// clamped to `0..=max_damage`; a broken stack shrinks by one.
pub fn hurt_and_break(
    stack: &mut ItemStack,
    amount: i32,
    infinite_materials: bool,
    random: &mut dyn RandomSource,
) -> Durability {
    if !is_damageable(stack) || infinite_materials {
        return Durability::Unchanged;
    }
    let change = if amount > 0 {
        process_durability_change(stack, amount, random)
    } else {
        amount
    };
    if change == 0 {
        return Durability::Unchanged;
    }
    let max = stack.max_damage().unwrap_or(0);
    let damage = stack.damage().saturating_add(change).clamp(0, max);
    stack.set(ComponentType::DAMAGE, ComponentValue::Int(damage));
    if damage >= max {
        stack.shrink(1);
        Durability::Broke
    } else {
        Durability::Damaged
    }
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;

    use super::*;
    use crate::loot::random::LegacyRandom;

    fn pickaxe() -> ItemStack {
        ItemStack::of(ItemId::from_name("minecraft:wooden_pickaxe").unwrap(), 1)
    }

    #[test]
    fn damage_grows_and_the_tool_breaks_at_max_damage() {
        let mut random = LegacyRandom::new(1);
        let mut tool = pickaxe();
        let max = tool.max_damage().unwrap();
        assert_eq!(
            hurt_and_break(&mut tool, 1, false, &mut random),
            Durability::Damaged
        );
        assert_eq!(tool.damage(), 1);
        tool.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
        assert_eq!(
            hurt_and_break(&mut tool, 1, false, &mut random),
            Durability::Broke
        );
        assert!(tool.is_empty());
    }

    #[test]
    fn creative_and_unbreakable_are_spared() {
        let mut random = LegacyRandom::new(1);
        let mut tool = pickaxe();
        assert_eq!(
            hurt_and_break(&mut tool, 1, true, &mut random),
            Durability::Unchanged
        );
        let stick = &mut ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
        assert_eq!(
            hurt_and_break(stick, 1, false, &mut random),
            Durability::Unchanged
        );
    }

    #[test]
    fn unbreaking_absorbs_about_its_share() {
        let mut random = LegacyRandom::new(7);
        // Unbreaking III on a tool: each point is absorbed with chance 3/4.
        let mut tool = crate::loot::tests::tool("minecraft:diamond_pickaxe", &[("unbreaking", 3)]);
        for _ in 0..1000 {
            hurt_and_break(&mut tool, 1, false, &mut random);
        }
        let damage = tool.damage();
        assert!((180..=320).contains(&damage), "{damage}");
        // Armor uses 2l / (5l + 5): 0.3 at level III.
        let mut helmet = crate::loot::tests::tool("minecraft:diamond_helmet", &[("unbreaking", 3)]);
        for _ in 0..300 {
            hurt_and_break(&mut helmet, 1, false, &mut random);
        }
        let damage = helmet.damage();
        assert!((170..=250).contains(&damage), "{damage}");
    }
}
