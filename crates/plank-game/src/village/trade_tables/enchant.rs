//! Enchantment data and the enchanting algorithm (M11e TR).
//!
//! The trade data's `enchant_randomly` and `enchant_with_levels` functions need more of an
//! enchantment than the effect registry ([`crate::enchant::registry`]) decodes: its weight, its
//! level cost range, the items it supports and its exclusive set. They are read from the same
//! registry data here, without touching the effect model.
//!
//! The algorithm is `EnchantmentHelper.enchantItem` as the trade functions call it: the
//! enchantability-modified cost, the list of affordable enchantments in holder-set order, the
//! weighted pick and the compatible follow-up loop. Draw order is part of the result.

use plank_data::game_data::PerVersion;

use crate::loot::random::RandomSource;

use super::data::{TagRegistry, TagSet};

/// `Enchantment.Cost`: `base + per_level_above_first * (level - 1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    /// The first level's cost.
    pub base: i32,
    /// Added per level above the first.
    pub per_level_above_first: i32,
}

impl Cost {
    /// `calculate(level)`.
    pub const fn calculate(self, level: i32) -> i32 {
        self.base + self.per_level_above_first * (level - 1)
    }
}

/// The parts of one enchantment that trading reads.
#[derive(Debug, Clone)]
pub struct Enchantment {
    /// The registry id.
    pub id: u32,
    /// The identifier.
    pub name: &'static str,
    /// `weight`.
    pub weight: i32,
    /// `max_level`.
    pub max_level: i32,
    /// `anvil_cost`.
    pub anvil_cost: i32,
    /// `min_cost`.
    pub min_cost: Cost,
    /// `max_cost`.
    pub max_cost: Cost,
    /// `supported_items`.
    pub supported_items: TagSet,
    /// `primary_items`.
    pub primary_items: Option<TagSet>,
    /// `exclusive_set` (empty when absent).
    pub exclusive_set: Option<TagSet>,
}

impl Enchantment {
    /// `canEnchant(stack)`: the item is a supported item.
    pub fn can_enchant(&self, item: &str) -> bool {
        self.supported_items.contains(item)
    }

    /// `isPrimaryItem(stack)`: supported, and in `primary_items` when it has one.
    pub fn is_primary_item(&self, item: &str) -> bool {
        self.can_enchant(item)
            && self
                .primary_items
                .as_ref()
                .is_none_or(|primary| primary.contains(item))
    }

    /// `Enchantment.areCompatible(a, b)`.
    pub fn compatible(&self, other: &Self) -> bool {
        self.id != other.id
            && !self
                .exclusive_set
                .as_ref()
                .is_some_and(|set| set.contains(other.name))
            && !other
                .exclusive_set
                .as_ref()
                .is_some_and(|set| set.contains(self.name))
    }
}

/// The decoded enchantments in registry order.
#[derive(Debug)]
pub struct Enchantments {
    by_id: Vec<Option<Enchantment>>,
}

impl Enchantments {
    /// The enchantment with registry id `id`.
    pub fn get(&self, id: u32) -> Option<&Enchantment> {
        self.by_id.get(usize::try_from(id).ok()?)?.as_ref()
    }

    /// The enchantment named `name`.
    pub fn by_name(&self, name: &str) -> Option<&Enchantment> {
        self.by_id.iter().flatten().find(|e| e.name == name)
    }

    /// Every enchantment in registry order.
    pub fn iter(&self) -> impl Iterator<Item = &Enchantment> {
        self.by_id.iter().flatten()
    }
}

/// Every enchantment, decoded on first use.
///
/// # Panics
///
/// When a registry entry does not decode, which the tests catch first.
pub fn enchantments() -> &'static Enchantments {
    static ENCHANTMENTS: PerVersion<Enchantments> = PerVersion::new();
    ENCHANTMENTS.get_or_init(|| {
        let entries =
            plank_data::registry::registry_data("minecraft:enchantment").unwrap_or_default();
        decode(entries).unwrap_or_else(|error| panic!("enchantment data: {error}"))
    })
}

/// Decodes `(name, JSON)` entries in registry order.
pub fn decode(entries: &[(&'static str, &'static str)]) -> Result<Enchantments, String> {
    let mut by_id = Vec::with_capacity(entries.len());
    for (index, (name, json)) in entries.iter().enumerate() {
        let id = u32::try_from(index).map_err(|_| "too many enchantments")?;
        by_id.push(Some(decode_one(id, name, json)?));
    }
    Ok(Enchantments { by_id })
}

fn decode_one(id: u32, name: &'static str, json: &str) -> Result<Enchantment, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("{name}: {e}"))?;
    let object = value
        .as_object()
        .ok_or_else(|| format!("{name}: not an object"))?;
    let int = |key: &str| {
        object
            .get(key)
            .and_then(serde_json::Value::as_i64)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| format!("{name}: no int {key}"))
    };
    let cost = |key: &str| -> Result<Cost, String> {
        let value = object.get(key).ok_or_else(|| format!("{name}: no {key}"))?;
        let value = value
            .as_object()
            .ok_or_else(|| format!("{name}: {key} is not an object"))?;
        let field = |field: &str| {
            value
                .get(field)
                .and_then(serde_json::Value::as_i64)
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| format!("{name}: {key} without {field}"))
        };
        Ok(Cost {
            base: field("base")?,
            per_level_above_first: field("per_level_above_first")?,
        })
    };
    Ok(Enchantment {
        id,
        name,
        weight: int("weight")?,
        max_level: int("max_level")?,
        anvil_cost: int("anvil_cost")?,
        min_cost: cost("min_cost")?,
        max_cost: cost("max_cost")?,
        supported_items: TagSet::decode(
            object
                .get("supported_items")
                .ok_or_else(|| format!("{name}: no supported_items"))?,
            TagRegistry::Item,
        )
        .map_err(|e| format!("{name}: supported_items: {e}"))?,
        primary_items: object
            .get("primary_items")
            .map(|value| TagSet::decode(value, TagRegistry::Item))
            .transpose()
            .map_err(|e| format!("{name}: primary_items: {e}"))?,
        exclusive_set: object
            .get("exclusive_set")
            .map(|value| TagSet::decode(value, TagRegistry::Enchantment))
            .transpose()
            .map_err(|e| format!("{name}: exclusive_set: {e}"))?,
    })
}

/// `WeightedRandom.getRandomItem`: one `nextInt(total)` draw, then the entries in order.
pub(super) fn weighted_pick<'a, T>(
    random: &mut dyn RandomSource,
    items: &'a [T],
    weight: impl Fn(&T) -> i32,
) -> Option<&'a T> {
    let total: i64 = items.iter().map(|item| i64::from(weight(item))).sum();
    if total <= 0 {
        return None;
    }
    let total = i32::try_from(total).ok()?;
    let mut selection = random.next_int_bounded(total);
    for item in items {
        selection -= weight(item);
        if selection < 0 {
            return Some(item);
        }
    }
    None
}

/// One chosen enchantment: registry id and level.
pub type EnchantmentInstance = (u32, i32);

/// `EnchantmentHelper.selectEnchantment`: the enchantments `cost` levels give `item`.
///
/// `item` is the item id and `enchantable` its `enchantable` component value.
pub fn select_enchantment(
    random: &mut dyn RandomSource,
    item: &str,
    enchantable: i32,
    mut cost: i32,
    options: Option<&TagSet>,
) -> Vec<EnchantmentInstance> {
    let mut results: Vec<EnchantmentInstance> = Vec::new();
    let quarter = enchantable / 4 + 1;
    cost += 1 + random.next_int_bounded(quarter) + random.next_int_bounded(quarter);
    let span = (random.next_float() + random.next_float() - 1.0) * 0.15;
    // `Math.round(enchantmentCost + enchantmentCost * randomSpan)` in Java's float
    // arithmetic: floor(x + 0.5).
    #[allow(clippy::cast_precision_loss, reason = "Java's int to float")]
    let scaled_float = cost as f32 + cost as f32 * span;
    #[allow(clippy::cast_possible_truncation, reason = "Java round returns an int")]
    let scaled = (f64::from(scaled_float) + 0.5).floor() as i32;
    cost = scaled.clamp(1, i32::MAX);
    let registry = enchantments();
    let is_book = item == "minecraft:book";
    let source: Vec<&Enchantment> = match options {
        Some(options) => options
            .names()
            .into_iter()
            .filter_map(|name| registry.by_name(name))
            .collect(),
        None => registry.iter().collect(),
    };
    let mut candidates: Vec<EnchantmentInstance> = Vec::new();
    for enchantment in source {
        if enchantment.is_primary_item(item) || is_book {
            for level in (1..=enchantment.max_level).rev() {
                if cost >= enchantment.min_cost.calculate(level)
                    && cost <= enchantment.max_cost.calculate(level)
                {
                    candidates.push((enchantment.id, level));
                    break;
                }
            }
        }
    }
    if !candidates.is_empty() {
        let weight = |(id, _): &EnchantmentInstance| {
            registry
                .get(*id)
                .map_or(0, |enchantment| enchantment.weight)
        };
        if let Some(pick) = weighted_pick(random, &candidates, weight) {
            results.push(*pick);
        }
        while random.next_int_bounded(50) <= cost {
            if let Some(last) = results.last() {
                let last = registry.get(last.0).cloned();
                if let Some(last) = last {
                    candidates.retain(|(id, _)| {
                        registry
                            .get(*id)
                            .is_some_and(|candidate| candidate.compatible(&last))
                    });
                }
            }
            if candidates.is_empty() {
                break;
            }
            if let Some(pick) = weighted_pick(random, &candidates, weight) {
                results.push(*pick);
            }
            cost /= 2;
        }
    }
    results
}
