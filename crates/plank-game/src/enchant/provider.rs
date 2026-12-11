//! Enchantment providers (M11e): applying a `minecraft:enchantment_provider` entry to an item
//! (`EnchantmentHelper.enchantItemFromProvider`).
//!
//! The entries are `plank_data::enchantment_providers` (minified data-pack JSON). Only the
//! types the wired call sites use are decoded: `single` (one enchantment at a fixed level,
//! which draws nothing from the random) is exact. `by_cost_with_difficulty` (mob spawn
//! equipment) is a documented hook: no call site applies it yet, and it needs the vanilla
//! enchantment-cost algorithm over the difficulty.

use std::collections::BTreeMap;
use std::sync::Arc;

use plank_items::components::ComponentValue;
use plank_items::components::records::Enchantments;
use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};
use plank_items::{ComponentType, ItemStack};

use crate::loot::random::RandomSource;

/// One decoded provider entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Provider {
    /// `minecraft:single`: `enchantment` at `level`.
    Single {
        /// The enchantment registry name.
        enchantment: String,
        /// The level applied.
        level: i32,
    },
    /// A type not decoded yet.
    Unsupported(String),
}

/// Decodes the JSON of a provider entry.
pub fn decode(json: &str) -> Option<Provider> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let object = value.as_object()?;
    let kind = object.get("type")?.as_str()?;
    Some(match kind {
        "minecraft:single" => Provider::Single {
            enchantment: object.get("enchantment")?.as_str()?.to_owned(),
            level: i32::try_from(object.get("level")?.as_i64()?).ok()?,
        },
        other => Provider::Unsupported(other.to_owned()),
    })
}

/// The component a stack's enchantments go to (`EnchantmentHelper.getComponentType`):
/// `stored_enchantments` for an enchanted book, `enchantments` otherwise.
fn component_type(stack: &ItemStack) -> ComponentType {
    if stack.item().name() == "minecraft:enchanted_book" {
        ComponentType::STORED_ENCHANTMENTS
    } else {
        ComponentType::ENCHANTMENTS
    }
}

/// Applies the provider `id` to `stack` (`enchantItemFromProvider`). Returns the number of
/// draws taken from `random` (0 for `single`, which draws nothing).
pub fn apply(stack: &mut ItemStack, id: &str, _random: &mut dyn RandomSource) -> i32 {
    let Some(json) = plank_data::enchantment_providers::provider(id) else {
        return 0;
    };
    let Some(provider) = decode(json) else {
        return 0;
    };
    match provider {
        Provider::Single { enchantment, level } => {
            let Some(enchantment) = Ref::<EnchantmentRegistry>::from_name(&enchantment) else {
                return 0;
            };
            let ty = component_type(stack);
            let mut levels: BTreeMap<Ref<EnchantmentRegistry>, i32> = match stack.get(ty) {
                Some(ComponentValue::Enchantments(existing)) => existing.levels.clone(),
                _ => BTreeMap::new(),
            };
            let current = levels.get(&enchantment).copied().unwrap_or(0);
            levels.insert(enchantment, current.max(level));
            stack.set(
                ty,
                ComponentValue::Enchantments(Arc::new(Enchantments { levels })),
            );
            0
        }
        Provider::Unsupported(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::util::java_random::JavaRandom;

    #[test]
    fn m11e_a_single_provider_enchantments_without_draws() {
        let mut stack = ItemStack::of(
            plank_items::ItemId::from_name("minecraft:iron_axe").unwrap(),
            1,
        );
        let mut random = JavaRandom::new(0);
        assert_eq!(
            apply(&mut stack, "minecraft:raid/vindicator", &mut random),
            0
        );
        let sharpness = Ref::<EnchantmentRegistry>::from_name("minecraft:sharpness").unwrap();
        let Some(ComponentValue::Enchantments(levels)) = stack.get(ComponentType::ENCHANTMENTS)
        else {
            panic!("no enchantments on {stack:?}");
        };
        assert_eq!(levels.levels.get(&sharpness), Some(&1));

        // The post-wave-5 provider is level 2 and keeps the higher level.
        assert_eq!(
            apply(
                &mut stack,
                "minecraft:raid/vindicator_post_wave_5",
                &mut random
            ),
            0
        );
        let Some(ComponentValue::Enchantments(levels)) = stack.get(ComponentType::ENCHANTMENTS)
        else {
            panic!("no enchantments on {stack:?}");
        };
        assert_eq!(levels.levels.get(&sharpness), Some(&2));

        // An unknown provider changes nothing.
        assert_eq!(apply(&mut stack, "minecraft:unknown", &mut random), 0);
    }
}
