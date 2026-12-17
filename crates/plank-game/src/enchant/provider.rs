//! Enchantment providers (M11e): applying a `minecraft:enchantment_provider` entry to an item
//! (`EnchantmentHelper.enchantItemFromProvider`).
//!
//! The entries are `plank_data::enchantment_providers` (minified data-pack JSON). Decoded:
//! `single` (one enchantment at a fixed level, which draws nothing from the random) and
//! `by_cost_with_difficulty` (the mob spawn equipment), with vanilla's enchantment selection
//! (`EnchantmentHelper.selectEnchantment`): the cost jitter, the weighted pick and its
//! compatibility loop. Every draw it takes comes from the caller's random, in the source's
//! order.

use std::collections::BTreeMap;
use std::sync::Arc;

use plank_items::components::ComponentValue;
use plank_items::components::records::Enchantments;
use plank_items::registry::{Enchantments as EnchantmentRegistry, Ref};
use plank_items::{ComponentType, ItemStack};

use super::registry::enchantments;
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
    /// `minecraft:by_cost_with_difficulty`: the enchantments of a holder set (a tag or
    /// names), a minimum cost and the span the difficulty multiplier opens.
    ByCostWithDifficulty {
        /// The enchantments' holder set JSON, e.g. `#minecraft:on_mob_spawn_equipment`.
        enchantments: String,
        /// `min_cost`.
        min_cost: i32,
        /// `max_cost_span`.
        max_cost_span: i32,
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
        "minecraft:by_cost_with_difficulty" => Provider::ByCostWithDifficulty {
            enchantments: holder_set(object.get("enchantments")?)?,
            min_cost: i32::try_from(object.get("min_cost")?.as_i64()?).ok()?,
            max_cost_span: i32::try_from(object.get("max_cost_span")?.as_i64()?).ok()?,
        },
        other => Provider::Unsupported(other.to_owned()),
    })
}

/// A holder set as its JSON writes it: a tag string or a list of names, kept as one string
/// (`#tag` or the names joined by `,`).
fn holder_set(value: &serde_json::Value) -> Option<String> {
    match value {
        serde_json::Value::String(tag) => Some(tag.clone()),
        serde_json::Value::Array(names) => Some(
            names
                .iter()
                .filter_map(serde_json::Value::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ),
        _ => None,
    }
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

/// Applies the provider `id` to `stack` (`enchantItemFromProvider`), with the difficulty's
/// special multiplier for the providers that read it. Returns the number of draws taken from
/// `random`.
pub fn apply(stack: &mut ItemStack, id: &str, random: &mut dyn RandomSource) -> i32 {
    apply_with_difficulty(stack, id, random, 1.0)
}

/// [`apply`] with the difficulty multiplier (the spawn equipment cost opens by it).
pub fn apply_with_difficulty(
    stack: &mut ItemStack,
    id: &str,
    random: &mut dyn RandomSource,
    special_multiplier: f32,
) -> i32 {
    let Some(json) = plank_data::enchantment_providers::provider(id) else {
        return 0;
    };
    let Some(provider) = decode(json) else {
        return 0;
    };
    let mut counted = CountingRandom {
        inner: random,
        draws: 0,
    };
    match provider {
        Provider::Single { enchantment, level } => {
            if let Some(enchantment) = Ref::<EnchantmentRegistry>::from_name(&enchantment) {
                upgrade(stack, enchantment, level);
            }
        }
        Provider::ByCostWithDifficulty {
            enchantments: set,
            min_cost,
            max_cost_span,
        } => {
            // EnchantmentsByCostWithDifficulty.enchant: one inclusive draw over the
            // difficulty-opened span, then the selection.
            #[allow(clippy::cast_precision_loss, reason = "the source's int-to-float cast")]
            #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
            let span = max_cost_span.max(0) as f32 * special_multiplier;
            #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
            let max_cost = min_cost + span as i32;
            let cost = min_cost + counted.next_int_bounded(max_cost - min_cost + 1);
            for (enchantment, level) in select_enchantment(&mut counted, stack, cost, &set) {
                if let Some(enchantment) = Ref::from_id(enchantment) {
                    upgrade(stack, enchantment, level);
                }
            }
        }
        Provider::Unsupported(_) => {}
    }
    counted.draws
}

/// Counts the draws a provider takes.
struct CountingRandom<'a> {
    inner: &'a mut dyn RandomSource,
    draws: i32,
}

impl RandomSource for CountingRandom<'_> {
    fn next_long(&mut self) -> i64 {
        self.draws += 1;
        self.inner.next_long()
    }

    fn next_int(&mut self) -> i32 {
        self.draws += 1;
        self.inner.next_int()
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.draws += 1;
        self.inner.next_int_bounded(bound)
    }

    fn next_float(&mut self) -> f32 {
        self.draws += 1;
        self.inner.next_float()
    }

    fn next_double(&mut self) -> f64 {
        self.draws += 1;
        self.inner.next_double()
    }

    fn next_boolean(&mut self) -> bool {
        self.draws += 1;
        self.inner.next_boolean()
    }
}

/// `EnchantmentHelper.selectEnchantment`: the enchantable jitter (four draws), the weighted
/// pick and the compatibility loop. Returns the chosen `(enchantment id, level)` in order.
fn select_enchantment(
    random: &mut dyn RandomSource,
    stack: &ItemStack,
    cost: i32,
    set: &str,
) -> Vec<(u32, i32)> {
    let mut results = Vec::new();
    let Some(enchantable) = enchantable_value(stack) else {
        return results;
    };
    let mut cost = cost;
    cost += 1
        + random.next_int_bounded(enchantable / 4 + 1)
        + random.next_int_bounded(enchantable / 4 + 1);
    #[allow(clippy::cast_precision_loss, reason = "the source's float cost")]
    let span = (random.next_float() + random.next_float() - 1.0) * 0.15;
    #[allow(clippy::cast_precision_loss, reason = "the source's float cost")]
    let jittered = (cost as f32 + cost as f32 * span).round();
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's Math.round")]
    let mut cost = (jittered as i32).clamp(1, i32::MAX);
    let mut available = available_enchantments(cost, stack, set);
    if !available.is_empty() {
        if let Some(pick) = weighted_pick(random, &available) {
            results.push(pick);
        }
        while random.next_int_bounded(50) <= cost {
            if let Some(last) = results.last() {
                let last = *last;
                available.retain(|(id, level, _)| compatible(last, (*id, *level)));
            }
            if available.is_empty() {
                break;
            }
            if let Some(pick) = weighted_pick(random, &available) {
                results.push(pick);
            }
            cost /= 2;
        }
    }
    results
}

/// `EnchantmentHelper.getAvailableEnchantmentResults`: every level of every enchantment of
/// the set that `item` supports, whose cost range holds `value`, as
/// `(enchantment id, level, weight)`.
fn available_enchantments(value: i32, item: &ItemStack, set: &str) -> Vec<(u32, i32, i32)> {
    let mut results = Vec::new();
    for enchantment in holder_set_entries(set) {
        let Some(enchantment) = enchantments().get(enchantment) else {
            continue;
        };
        if !enchantment.is_primary_item(item) {
            continue;
        }
        for level in (1..=enchantment.max_level).rev() {
            if value >= enchantment.min_cost.calculate(level)
                && value <= enchantment.max_cost.calculate(level)
            {
                results.push((enchantment.id, level, enchantment.weight));
            }
        }
    }
    results
}

/// The enchantment ids of a holder set string (`#tag` or names joined by `,`), in the tag's
/// order.
fn holder_set_entries(set: &str) -> Vec<u32> {
    if let Some(tag) = set.strip_prefix('#') {
        return plank_data::tags::registry_tag("minecraft:enchantment", tag)
            .map_or_else(Vec::new, |tag| tag.ids.to_vec());
    }
    set.split(',')
        .filter_map(|name| enchantments().by_key(name).map(|e| e.id))
        .collect()
}

/// `WeightedRandom.getRandomItem(random, items, weight)`: one bounded draw over the total
/// weight, then the walk (`None` without a draw when the total is 0).
fn weighted_pick(random: &mut dyn RandomSource, items: &[(u32, i32, i32)]) -> Option<(u32, i32)> {
    let total: i32 = items.iter().map(|(_, _, weight)| *weight).sum();
    if total <= 0 {
        return None;
    }
    let mut index = random.next_int_bounded(total);
    for (id, level, weight) in items {
        index -= weight;
        if index < 0 {
            return Some((*id, *level));
        }
    }
    None
}

/// `Enchantment.areCompatible` of two chosen enchantment levels.
fn compatible(first: (u32, i32), second: (u32, i32)) -> bool {
    match (enchantments().get(first.0), enchantments().get(second.0)) {
        (Some(first), Some(second)) => first.compatible_with(second),
        _ => false,
    }
}

/// `ItemStack.set` after `itemEnchantments.upgrade(enchantment, level)`: the higher level
/// stays.
fn upgrade(stack: &mut ItemStack, enchantment: Ref<EnchantmentRegistry>, level: i32) {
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
}

/// The `enchantable` value of the stack, if it has one.
fn enchantable_value(stack: &ItemStack) -> Option<i32> {
    match stack.get(ComponentType::ENCHANTABLE) {
        Some(ComponentValue::Enchantable(enchantable)) => Some(enchantable.value),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loot::random::LegacyRandom;

    /// A call recorded by [`Recording`].
    #[derive(Debug, PartialEq)]
    enum Call {
        Long,
        Int,
        Bounded(i32),
        Float,
        Double,
        Boolean,
    }

    /// A random that records every call it gets.
    struct Recording {
        inner: LegacyRandom,
        calls: Vec<Call>,
    }

    impl Recording {
        fn new(seed: i64) -> Self {
            Self {
                inner: LegacyRandom::new(seed),
                calls: Vec::new(),
            }
        }
    }

    impl RandomSource for Recording {
        fn next_long(&mut self) -> i64 {
            self.calls.push(Call::Long);
            self.inner.next_long()
        }
        fn next_int(&mut self) -> i32 {
            self.calls.push(Call::Int);
            self.inner.next_int()
        }
        fn next_int_bounded(&mut self, bound: i32) -> i32 {
            self.calls.push(Call::Bounded(bound));
            self.inner.next_int_bounded(bound)
        }
        fn next_float(&mut self) -> f32 {
            self.calls.push(Call::Float);
            self.inner.next_float()
        }
        fn next_double(&mut self) -> f64 {
            self.calls.push(Call::Double);
            self.inner.next_double()
        }
        fn next_boolean(&mut self) -> bool {
            self.calls.push(Call::Boolean);
            self.inner.next_boolean()
        }
    }

    /// The mob spawn equipment provider draws the official selection order: the cost over
    /// the difficulty-opened span, the two enchantable jitters, the two floats, then the
    /// weighted pick and the compatibility loop; the hit enchants the item.
    #[test]
    fn mob_spawn_equipment_draws_and_enchants() {
        let mut sword = ItemStack::of(
            plank_items::ItemId::from_name("minecraft:diamond_sword").unwrap(),
            1,
        );
        let enchantable = enchantable_value(&sword).unwrap();
        let quarter = enchantable / 4 + 1;
        let mut random = Recording::new(7);
        let draws = apply_with_difficulty(
            &mut sword,
            "minecraft:mob_spawn_equipment",
            &mut random,
            1.0,
        );
        assert_eq!(draws, i32::try_from(random.calls.len()).unwrap());
        // min_cost 5, max_cost_span 17, multiplier 1.0: nextInt(18); then two jitters and
        // two floats (EnchantmentHelper.selectEnchantment 558-559).
        assert_eq!(
            &random.calls[..5],
            [
                Call::Bounded(18),
                Call::Bounded(quarter),
                Call::Bounded(quarter),
                Call::Float,
                Call::Float,
            ]
        );
        let levels = match sword.get(ComponentType::ENCHANTMENTS) {
            Some(ComponentValue::Enchantments(enchanted)) => enchanted.levels.len(),
            _ => 0,
        };
        assert!(levels > 0, "the hit enchanted the sword");
        // The difficulty opens the cost span.
        let mut harder = Recording::new(7);
        apply_with_difficulty(
            &mut sword,
            "minecraft:mob_spawn_equipment",
            &mut harder,
            1.5,
        );
        assert_eq!(harder.calls[0], Call::Bounded(26));
    }
}
