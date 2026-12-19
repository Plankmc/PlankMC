//! Item durability: vanilla `ItemStack.hurtAndBreak`, with the `item_damage` enchantment
//! effects (Unbreaking) evaluated by the enchantment engine (M10 design D34).

use plank_items::{ComponentType, ComponentValue, ItemStack};

use crate::enchant::value::SourceRandom;
use crate::loot::random::RandomSource;

/// `ItemStack.isDamageableItem`: has `max_damage` and `damage`, and no `unbreakable`.
pub fn is_damageable(stack: &ItemStack) -> bool {
    !stack.is_empty()
        && stack.max_damage().is_some()
        && !stack.has(ComponentType::UNBREAKABLE)
        && stack.has(ComponentType::DAMAGE)
}

/// `EnchantmentHelper.processDurabilityChange` for a positive `amount`: the `item_damage`
/// effects of the stack's enchantments on the enchantment engine (Unbreaking's
/// `remove_binomial`: each point is removed with chance `2l / (5l + 5)` on
/// `#minecraft:enchantable/armor`, `l / (l + 1)` otherwise, one `nextFloat` per point).
fn process_durability_change(stack: &ItemStack, amount: i32, random: &mut dyn RandomSource) -> i32 {
    crate::enchant::process_item_value(
        "item_damage",
        stack,
        stack,
        amount,
        &mut SourceRandom(random),
    )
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
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name("minecraft:wooden_pickaxe").unwrap(), 1)
    }

    #[test]
    fn damage_grows_and_the_tool_breaks_at_max_damage() {
        plank_mojang::testing::install_registries().expect("official server jar");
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
