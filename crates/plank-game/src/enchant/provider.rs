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
        /// The enchantments' holder set, e.g. `#minecraft:on_mob_spawn_equipment`.
        enchantments: HolderNames,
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
            enchantments: HolderNames::decode(object.get("enchantments")?)?,
            min_cost: i32::try_from(object.get("min_cost")?.as_i64()?).ok()?,
            max_cost_span: i32::try_from(object.get("max_cost_span")?.as_i64()?).ok()?,
        },
        other => Provider::Unsupported(other.to_owned()),
    })
}

/// A holder set as its JSON writes it: a tag (`#minecraft:...`) or a list of entry names,
/// kept as the JSON so it reaches `TagSet::decode` unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HolderNames {
    /// A tag, with its leading `#`.
    Tag(String),
    /// Direct entry names.
    Names(Vec<String>),
}

impl HolderNames {
    /// Decodes a holder set JSON value.
    fn decode(value: &serde_json::Value) -> Option<Self> {
        match value {
            serde_json::Value::String(tag) => Some(Self::Tag(tag.clone())),
            serde_json::Value::Array(names) => Some(Self::Names(
                names
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            )),
            _ => None,
        }
    }

    /// The JSON value `TagSet::decode` reads.
    fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Tag(tag) => serde_json::Value::String(tag.clone()),
            Self::Names(names) => serde_json::Value::Array(
                names
                    .iter()
                    .map(|name| serde_json::Value::String(name.clone()))
                    .collect(),
            ),
        }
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
    apply_provider(stack, &provider, &mut counted, special_multiplier);
    counted.draws
}

/// [`apply_provider`]'s draws happen inside; the caller counts them.
fn apply_provider(
    stack: &mut ItemStack,
    provider: &Provider,
    counted: &mut dyn RandomSource,
    special_multiplier: f32,
) {
    match provider {
        Provider::Single { enchantment, level } => {
            if let Some(enchantment) = Ref::<EnchantmentRegistry>::from_name(enchantment) {
                upgrade(stack, enchantment, *level);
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
            let span = (*max_cost_span).max(0) as f32 * special_multiplier;
            #[allow(clippy::cast_possible_truncation, reason = "vanilla's (int) cast")]
            let max_cost = *min_cost + span as i32;
            let cost = *min_cost + counted.next_int_bounded(max_cost - *min_cost + 1);
            // The enchanting table's selection, the same function the trades use
            // (`EnchantmentHelper.selectEnchantment`).
            let options = crate::village::trade_tables::data::TagSet::decode(
                &set.to_json(),
                crate::village::trade_tables::data::TagRegistry::Enchantment,
            );
            if let (Ok(options), Some(enchantable)) = (options, enchantable_value(stack)) {
                for (enchantment, level) in
                    crate::village::trade_tables::enchant::select_enchantment(
                        counted,
                        stack.item().name(),
                        enchantable,
                        cost,
                        Some(&options),
                    )
                {
                    if let Some(enchantment) = Ref::from_id(enchantment) {
                        upgrade(stack, enchantment, level);
                    }
                }
            }
        }
        Provider::Unsupported(_) => {}
    }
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
    use plank_items::ItemId;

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

    /// The enchantments the stack carries, as `(registry id, level)` in id order.
    fn levels(stack: &ItemStack) -> Vec<(u32, i32)> {
        match stack.get(ComponentType::ENCHANTMENTS) {
            Some(ComponentValue::Enchantments(enchanted)) => enchanted
                .levels
                .iter()
                .map(|(enchantment, level)| (enchantment.id(), *level))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// The mob spawn equipment selection, pinned from the trade oracle
    /// (`trade_tables::enchant::select_enchantment`, the source's
    /// `EnchantmentHelper.selectEnchantment`) with the items' real enchantable values:
    /// `(item, seed, multiplier)` gives the enchantments in id order and the draws. The cost
    /// is `min_cost + nextInt((int)(17 x multiplier) + 1)`.
    /// One pinned case: item, seed, multiplier, the enchantments in id order, the draws.
    type Case = (&'static str, i64, f32, &'static [(u32, i32)], i32);

    const CASES: [Case; 27] = [
        ("minecraft:diamond_sword", 1, 0.0, &[(33, 1)], 7),
        ("minecraft:diamond_sword", 1, 0.5, &[(17, 1)], 7),
        ("minecraft:diamond_sword", 1, 1.0, &[(33, 2)], 7),
        ("minecraft:diamond_sword", 7, 0.0, &[(1, 1)], 7),
        ("minecraft:diamond_sword", 7, 0.5, &[(10, 1)], 7),
        (
            "minecraft:diamond_sword",
            7,
            1.0,
            &[(10, 1), (35, 3), (37, 2), (40, 3)],
            13,
        ),
        ("minecraft:diamond_sword", 42, 0.0, &[(17, 1), (40, 1)], 9),
        ("minecraft:diamond_sword", 42, 0.5, &[(33, 2), (40, 2)], 9),
        ("minecraft:diamond_sword", 42, 1.0, &[(33, 2), (40, 2)], 9),
        ("minecraft:diamond_chestplate", 1, 0.0, &[(28, 1)], 7),
        ("minecraft:diamond_chestplate", 1, 0.5, &[(27, 2)], 7),
        ("minecraft:diamond_chestplate", 1, 1.0, &[(27, 4)], 7),
        ("minecraft:diamond_chestplate", 7, 0.0, &[(28, 1)], 7),
        ("minecraft:diamond_chestplate", 7, 0.5, &[(28, 2)], 7),
        (
            "minecraft:diamond_chestplate",
            7,
            1.0,
            &[(28, 2), (39, 1), (40, 3)],
            11,
        ),
        (
            "minecraft:diamond_chestplate",
            42,
            0.0,
            &[(27, 1), (40, 1)],
            9,
        ),
        (
            "minecraft:diamond_chestplate",
            42,
            0.5,
            &[(27, 2), (40, 2)],
            9,
        ),
        (
            "minecraft:diamond_chestplate",
            42,
            1.0,
            &[(27, 2), (40, 2)],
            9,
        ),
        ("minecraft:bow", 1, 0.0, &[(40, 1)], 7),
        ("minecraft:bow", 1, 0.5, &[(40, 1)], 7),
        ("minecraft:bow", 1, 1.0, &[(40, 2)], 7),
        ("minecraft:bow", 7, 0.0, &[(40, 1)], 7),
        ("minecraft:bow", 7, 0.5, &[(26, 2)], 7),
        (
            "minecraft:bow",
            7,
            1.0,
            &[(12, 1), (16, 1), (26, 2), (29, 1)],
            13,
        ),
        ("minecraft:bow", 42, 0.0, &[(26, 1), (40, 1)], 9),
        ("minecraft:bow", 42, 0.5, &[(26, 2), (40, 2)], 9),
        ("minecraft:bow", 42, 1.0, &[(26, 2), (40, 2)], 9),
    ];

    #[test]
    fn m11e_a_single_provider_enchantments_without_draws() {
        use crate::util::java_random::JavaRandom;
        plank_mojang::testing::install_registries().expect("official server jar");

        let mut stack = ItemStack::of(ItemId::from_name("minecraft:iron_axe").unwrap(), 1);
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

    /// A provider whose enchantments are a list of names still enchants: the holder set
    /// reaches `TagSet::decode` as its JSON, not as one joined string.
    #[test]
    fn a_list_holder_set_enchants() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let provider = decode(
            r#"{"type":"minecraft:by_cost_with_difficulty","enchantments":["minecraft:sharpness","minecraft:unbreaking"],"min_cost":5,"max_cost_span":17}"#,
        )
        .unwrap();
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:diamond_sword").unwrap(), 1);
        let mut random = Recording::new(7);
        apply_provider(&mut stack, &provider, &mut random, 1.0);
        assert!(!levels(&stack).is_empty(), "a list holder set enchants");
    }

    #[test]
    fn spawn_equipment_selection_pins_the_official_choices() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for (item, seed, multiplier, expected, expected_draws) in CASES {
            let mut stack = ItemStack::of(ItemId::from_name(item).unwrap(), 1);
            let mut random = Recording::new(seed);
            let draws = apply_with_difficulty(
                &mut stack,
                "minecraft:mob_spawn_equipment",
                &mut random,
                multiplier,
            );
            assert_eq!(levels(&stack), expected, "{item} {seed} {multiplier}");
            assert_eq!(draws, expected_draws, "{item} {seed} {multiplier}");
        }
    }
}
