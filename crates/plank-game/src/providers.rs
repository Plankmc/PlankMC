//! Context number providers (M9b design D37, GR §0.11).
//!
//! 26.3 computes compost chances, furnace fuel (burn time and speed multiplier) and brewing fuel
//! (uses and speed multiplier) with entries of the `minecraft:context_int_provider` and
//! `minecraft:context_float_provider` registries, which item components name
//! (`plank_data::providers` holds them). A provider reads its loot context: here the block state
//! of the composter, furnace or brewing stand, and a random (the level random: the containers
//! build their loot contexts without a random sequence).
//!
//! The types 26.3 uses are implemented: a number constant (inline or `minecraft:constant`), a
//! reference to another entry by id, `minecraft:div` (int division truncates toward zero as
//! Java's does), `minecraft:conditional` (a predicate, `on_true`, `on_false` defaulting to 0),
//! `minecraft:number_dispatcher` (the first case whose predicate holds, else `default`, 0 when
//! absent) and `minecraft:weighted_list` (`nextInt(total weight)` over the entries in order). The
//! one predicate type, `minecraft:match_block` (one block, a list or a tag, optional state
//! properties), may be inline or a predicate id. Decoding fails loudly on anything else:
//! [`providers`] panics with the reason on first use, and the tests decode every entry.
//!
//! Evaluation follows vanilla's guards: an int division by zero anywhere makes the whole result
//! 0, a float result that is not finite becomes 0, and a reference to an id that no entry has
//! gives the caller's default ([`resolve_int`], [`resolve_float`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use plank_data::providers::current_tables;
use plank_data::tags::registry_tag;
use plank_items::components::records::{ResolvableFloat, ResolvableInt};
use plank_items::{ComponentType, ComponentValue, ItemStack};
use serde_json::{Map, Value};

use crate::loot::eval::block_matches;
use crate::loot::random::RandomSource;
use crate::loot::table::{BlockMatcher, IdSet, PropertyMatcher};

/// A decoding failure: what was wrong, with the entry it was found in.
pub type DecodeError = String;

/// The number type of a provider registry: `i32` for `context_int_provider`, `f32` for
/// `context_float_provider`.
pub trait Number: Copy + PartialEq + std::fmt::Debug + 'static {
    /// The value of a failed evaluation and of a missing `on_false` or `default`.
    const ZERO: Self;

    /// A JSON number as this type (`None` when it is not one).
    fn from_json(value: &Value) -> Option<Self>;

    /// `left / right`; `None` where vanilla throws (an int division by zero).
    fn div(left: Self, right: Self) -> Option<Self>;

    /// The final guard of an evaluation (floats: a value that is not finite becomes 0).
    #[must_use]
    fn finish(self) -> Self;
}

impl Number for i32 {
    const ZERO: Self = 0;

    fn from_json(value: &Value) -> Option<Self> {
        value.as_i64().and_then(|v| i32::try_from(v).ok())
    }

    fn div(left: Self, right: Self) -> Option<Self> {
        // Java's int division: truncates toward zero, and MIN / -1 wraps to MIN.
        (right != 0).then(|| left.wrapping_div(right))
    }

    fn finish(self) -> Self {
        self
    }
}

impl Number for f32 {
    const ZERO: Self = 0.0;

    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java reads the number as a float"
    )]
    fn from_json(value: &Value) -> Option<Self> {
        value.as_f64().map(|v| v as f32)
    }

    fn div(left: Self, right: Self) -> Option<Self> {
        Some(left / right)
    }

    fn finish(self) -> Self {
        if self.is_finite() { self } else { 0.0 }
    }
}

/// One decoded provider.
#[derive(Debug, Clone, PartialEq)]
pub enum Provider<N> {
    /// A constant.
    Constant(N),
    /// Another entry of the same registry, by id.
    Reference(String),
    /// `minecraft:div`: `left / right`.
    Div(Box<Provider<N>>, Box<Provider<N>>),
    /// `minecraft:conditional`.
    Conditional {
        /// The predicate.
        condition: BlockMatcher,
        /// The value when it holds.
        on_true: Box<Provider<N>>,
        /// The value otherwise.
        on_false: Box<Provider<N>>,
    },
    /// `minecraft:number_dispatcher`: the value of the first case whose predicate holds.
    Dispatcher {
        /// `(predicate, value)` in order.
        cases: Vec<(BlockMatcher, Provider<N>)>,
        /// The value when no case holds.
        default: Box<Provider<N>>,
    },
    /// `minecraft:weighted_list`: one entry drawn by weight.
    WeightedList {
        /// `(weight, value)` in order; every weight is positive.
        entries: Vec<(i32, Provider<N>)>,
        /// The sum of the weights.
        total: i32,
    },
}

/// The decoded provider registries.
#[derive(Debug, Default)]
pub struct Providers {
    ints: HashMap<String, Provider<i32>>,
    floats: HashMap<String, Provider<f32>>,
}

impl Providers {
    /// Decodes the tables of `plank_data::providers`.
    pub fn load() -> Result<Self, DecodeError> {
        let tables = current_tables();
        Self::decode(
            tables.int_providers,
            tables.float_providers,
            tables.predicates,
        )
    }

    /// Decodes provider entries given as `(id, JSON)`, with the predicates they may name.
    pub fn decode(
        ints: &[(&str, &str)],
        floats: &[(&str, &str)],
        predicates: &[(&str, &str)],
    ) -> Result<Self, DecodeError> {
        let mut named = HashMap::new();
        for (id, json) in predicates {
            let value: Value = serde_json::from_str(json).map_err(|e| format!("{id}: {e}"))?;
            named.insert((*id).to_owned(), value);
        }
        let decoder = Decoder { predicates: &named };
        let providers = Self {
            ints: decoder.registry(ints)?,
            floats: decoder.registry(floats)?,
        };
        check_references(&providers.ints)?;
        check_references(&providers.floats)?;
        Ok(providers)
    }

    /// The ids of the int providers, sorted.
    pub fn int_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.ints.keys().map(String::as_str).collect();
        ids.sort_unstable();
        ids
    }

    /// The ids of the float providers, sorted.
    pub fn float_ids(&self) -> Vec<&str> {
        let mut ids: Vec<&str> = self.floats.keys().map(String::as_str).collect();
        ids.sort_unstable();
        ids
    }

    /// The int provider `id` evaluated with `state` (`getInt`); `None` when no entry has the id.
    pub fn int(&self, id: &str, state: u16, random: &mut dyn RandomSource) -> Option<i32> {
        let provider = self.ints.get(id)?;
        Some(evaluate_guarded(provider, &self.ints, state, random))
    }

    /// The float provider `id` evaluated with `state` (`getFloat`); `None` when no entry has
    /// the id.
    pub fn float(&self, id: &str, state: u16, random: &mut dyn RandomSource) -> Option<f32> {
        let provider = self.floats.get(id)?;
        Some(evaluate_guarded(provider, &self.floats, state, random))
    }
}

/// The shipped provider registries, decoded on first use.
///
/// # Panics
///
/// When an entry does not decode (an unknown provider or predicate type, a missing reference):
/// the data and the evaluator disagree, which `every_provider_evaluates` catches first.
pub fn providers() -> &'static Providers {
    static PROVIDERS: OnceLock<Providers> = OnceLock::new();
    PROVIDERS.get_or_init(|| {
        Providers::load().unwrap_or_else(|error| panic!("context providers: {error}"))
    })
}

/// The int provider `id` of the shipped registry evaluated with `state`.
pub fn int(id: &str, state: u16, random: &mut dyn RandomSource) -> Option<i32> {
    providers().int(id, state, random)
}

/// The float provider `id` of the shipped registry evaluated with `state`.
pub fn float(id: &str, state: u16, random: &mut dyn RandomSource) -> Option<f32> {
    providers().float(id, state, random)
}

/// `ResolvableInt.get(context, default)`: a constant, or the named provider evaluated with
/// `state` (`default` when no entry has the id).
pub fn resolve_int(
    value: &ResolvableInt,
    default: i32,
    state: u16,
    random: &mut dyn RandomSource,
) -> i32 {
    match value {
        ResolvableInt::Constant(v) => *v,
        ResolvableInt::Reference(id) => int(id.as_str(), state, random).unwrap_or(default),
    }
}

/// `ResolvableFloat.get(context, default)`; see [`resolve_int`].
pub fn resolve_float(
    value: &ResolvableFloat,
    default: f32,
    state: u16,
    random: &mut dyn RandomSource,
) -> f32 {
    match value {
        ResolvableFloat::Constant(v) => *v,
        ResolvableFloat::Reference(id) => float(id.as_str(), state, random).unwrap_or(default),
    }
}

/// A fuel's burn time and speed multiplier in the furnace, smoker or blast furnace `state`
/// (the `cooking_fuel` component, defaults 0 and 1); `None` when the item is not fuel.
pub fn cooking_fuel(
    stack: &ItemStack,
    state: u16,
    random: &mut dyn RandomSource,
) -> Option<(i32, f32)> {
    let Some(ComponentValue::CookingFuel(fuel)) = stack.get(ComponentType::COOKING_FUEL) else {
        return None;
    };
    let burn_time = resolve_int(&fuel.burn_time, 0, state, random);
    let speed = resolve_float(&fuel.speed_multiplier, 1.0, state, random);
    Some((burn_time, speed))
}

/// The layers an item adds to the composter `state` (the `compostable` component, default 0);
/// `None` when the item is not compostable.
pub fn compost_layers(stack: &ItemStack, state: u16, random: &mut dyn RandomSource) -> Option<i32> {
    let Some(ComponentValue::Compostable(compostable)) = stack.get(ComponentType::COMPOSTABLE)
    else {
        return None;
    };
    Some(resolve_int(&compostable.layers, 0, state, random))
}

/// A brewing fuel's uses and speed multiplier in the brewing stand `state` (the `brewing_fuel`
/// component, defaults 0 and 1); `None` when the item is not brewing fuel.
pub fn brewing_fuel(
    stack: &ItemStack,
    state: u16,
    random: &mut dyn RandomSource,
) -> Option<(i32, f32)> {
    let Some(ComponentValue::BrewingFuel(fuel)) = stack.get(ComponentType::BREWING_FUEL) else {
        return None;
    };
    let uses = resolve_int(&fuel.uses, 0, state, random);
    let speed = resolve_float(&fuel.speed_multiplier, 1.0, state, random);
    Some((uses, speed))
}

// ---------------------------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------------------------

/// `getInt` / `getFloat`: the evaluation with vanilla's guards.
fn evaluate_guarded<N: Number>(
    provider: &Provider<N>,
    registry: &HashMap<String, Provider<N>>,
    state: u16,
    random: &mut dyn RandomSource,
) -> N {
    evaluate(provider, registry, state, random).map_or(N::ZERO, N::finish)
}

/// `getIntUnsafe` / `getFloatUnsafe`: `None` where vanilla throws.
fn evaluate<N: Number>(
    provider: &Provider<N>,
    registry: &HashMap<String, Provider<N>>,
    state: u16,
    random: &mut dyn RandomSource,
) -> Option<N> {
    match provider {
        Provider::Constant(value) => Some(*value),
        // References are checked when decoding.
        Provider::Reference(id) => evaluate(registry.get(id)?, registry, state, random),
        Provider::Div(left, right) => {
            let left = evaluate(left, registry, state, random)?;
            let right = evaluate(right, registry, state, random)?;
            N::div(left, right)
        }
        Provider::Conditional {
            condition,
            on_true,
            on_false,
        } => {
            let chosen = if block_matches(condition, state) {
                on_true
            } else {
                on_false
            };
            evaluate(chosen, registry, state, random)
        }
        Provider::Dispatcher { cases, default } => {
            let chosen = cases
                .iter()
                .find(|(condition, _)| block_matches(condition, state))
                .map_or(&**default, |(_, value)| value);
            evaluate(chosen, registry, state, random)
        }
        Provider::WeightedList { entries, total } => {
            let mut selection = random.next_int_bounded(*total);
            for (weight, value) in entries {
                selection -= weight;
                if selection < 0 {
                    return evaluate(value, registry, state, random);
                }
            }
            unreachable!("the selection is below the total weight")
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------------------------

struct Decoder<'a> {
    predicates: &'a HashMap<String, Value>,
}

impl Decoder<'_> {
    fn registry<N: Number>(
        &self,
        entries: &[(&str, &str)],
    ) -> Result<HashMap<String, Provider<N>>, DecodeError> {
        let mut out = HashMap::new();
        for (id, json) in entries {
            let value: Value = serde_json::from_str(json).map_err(|e| format!("{id}: {e}"))?;
            let provider = self.provider(&value).map_err(|e| format!("{id}: {e}"))?;
            out.insert((*id).to_owned(), provider);
        }
        Ok(out)
    }

    #[allow(clippy::too_many_lines, reason = "one arm per provider type")]
    fn provider<N: Number>(&self, value: &Value) -> Result<Provider<N>, DecodeError> {
        let object = match value {
            Value::Number(_) => {
                return N::from_json(value)
                    .map(Provider::Constant)
                    .ok_or_else(|| format!("{value} is not a valid constant"));
            }
            Value::String(id) => return Ok(Provider::Reference(id.clone())),
            Value::Object(object) => object,
            other => return Err(format!("unexpected provider {other}")),
        };
        let kind = object
            .get("type")
            .and_then(Value::as_str)
            .ok_or("provider without a type")?;
        let field = |key: &str| -> Result<&Value, DecodeError> {
            object
                .get(key)
                .ok_or_else(|| format!("{kind} without {key}"))
        };
        let optional = |key: &str| -> Result<Box<Provider<N>>, DecodeError> {
            Ok(Box::new(match object.get(key) {
                Some(value) => self.provider(value)?,
                None => Provider::Constant(N::ZERO),
            }))
        };
        let provider = match kind {
            "minecraft:constant" => {
                check_keys(object, &["type", "value"])?;
                let value = field("value")?;
                Provider::Constant(
                    N::from_json(value)
                        .ok_or_else(|| format!("{value} is not a valid constant"))?,
                )
            }
            "minecraft:div" => {
                check_keys(object, &["type", "left", "right"])?;
                Provider::Div(
                    Box::new(self.provider(field("left")?)?),
                    Box::new(self.provider(field("right")?)?),
                )
            }
            "minecraft:conditional" => {
                check_keys(object, &["type", "condition", "on_true", "on_false"])?;
                Provider::Conditional {
                    condition: self.condition(field("condition")?)?,
                    on_true: Box::new(self.provider(field("on_true")?)?),
                    on_false: optional("on_false")?,
                }
            }
            "minecraft:number_dispatcher" => {
                check_keys(object, &["type", "cases", "default"])?;
                let cases = field("cases")?
                    .as_array()
                    .ok_or("cases is not a list")?
                    .iter()
                    .map(|case| {
                        let case = case.as_object().ok_or("a case is not an object")?;
                        check_keys(case, &["condition", "value"])?;
                        let condition = case.get("condition").ok_or("a case without condition")?;
                        let value = case.get("value").ok_or("a case without value")?;
                        Ok((self.condition(condition)?, self.provider(value)?))
                    })
                    .collect::<Result<_, DecodeError>>()?;
                Provider::Dispatcher {
                    cases,
                    default: optional("default")?,
                }
            }
            "minecraft:weighted_list" => {
                check_keys(object, &["type", "distribution"])?;
                let mut total = 0i32;
                let entries = field("distribution")?
                    .as_array()
                    .ok_or("distribution is not a list")?
                    .iter()
                    .map(|entry| {
                        let entry = entry.as_object().ok_or("an entry is not an object")?;
                        check_keys(entry, &["data", "weight"])?;
                        let weight = entry
                            .get("weight")
                            .and_then(Value::as_i64)
                            .and_then(|w| i32::try_from(w).ok())
                            .filter(|w| *w > 0)
                            .ok_or("a weight is not a positive int")?;
                        total = total.checked_add(weight).ok_or("the weights overflow")?;
                        let data = entry.get("data").ok_or("an entry without data")?;
                        Ok((weight, self.provider(data)?))
                    })
                    .collect::<Result<Vec<_>, DecodeError>>()?;
                if entries.is_empty() {
                    return Err("an empty weighted list".to_owned());
                }
                Provider::WeightedList { entries, total }
            }
            other => return Err(format!("unknown provider type {other}")),
        };
        Ok(provider)
    }

    /// A condition: a predicate id or an inline predicate.
    fn condition(&self, value: &Value) -> Result<BlockMatcher, DecodeError> {
        match value {
            Value::String(id) => {
                let predicate = self
                    .predicates
                    .get(id)
                    .ok_or_else(|| format!("unknown predicate {id}"))?;
                predicate_matcher(predicate).map_err(|e| format!("predicate {id}: {e}"))
            }
            inline => predicate_matcher(inline),
        }
    }
}

/// `minecraft:match_block`: `blocks` (an id, a list or a `#tag`; any block when absent) and
/// `state` (exact values or `{min, max}` ranges).
fn predicate_matcher(value: &Value) -> Result<BlockMatcher, DecodeError> {
    let object = value.as_object().ok_or("a predicate is not an object")?;
    match object.get("type").and_then(Value::as_str) {
        Some("minecraft:match_block") => {}
        Some(other) => return Err(format!("unknown predicate type {other}")),
        None => return Err("predicate without a type".to_owned()),
    }
    check_keys(object, &["type", "blocks", "state"])?;
    let blocks = object.get("blocks").map(block_set).transpose()?;
    let mut state = BTreeMap::new();
    if let Some(properties) = object.get("state") {
        let properties = properties.as_object().ok_or("state is not an object")?;
        for (name, matcher) in properties {
            let text = |v: &Value| match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let matcher = match matcher {
                Value::Object(range) => {
                    check_keys(range, &["min", "max"])?;
                    PropertyMatcher::Range {
                        min: range.get("min").map(text),
                        max: range.get("max").map(text),
                    }
                }
                exact => PropertyMatcher::Exact(text(exact)),
            };
            state.insert(name.clone(), matcher);
        }
    }
    Ok(BlockMatcher { blocks, state })
}

fn block_set(value: &Value) -> Result<IdSet, DecodeError> {
    let block_id = |name: &str| -> Result<u32, DecodeError> {
        plank_data::blocks::block(name)
            .and_then(|b| plank_data::blocks::block_index(b.default_state))
            .and_then(|index| u32::try_from(index).ok())
            .ok_or_else(|| format!("unknown block {name}"))
    };
    match value {
        Value::String(name) => match name.strip_prefix('#') {
            Some(tag) => registry_tag("minecraft:block", tag)
                .map(IdSet::Tag)
                .ok_or_else(|| format!("unknown block tag #{tag}")),
            None => Ok(IdSet::Ids(vec![block_id(name)?])),
        },
        Value::Array(names) => names
            .iter()
            .map(|name| block_id(name.as_str().ok_or("a block id is not a string")?))
            .collect::<Result<_, _>>()
            .map(IdSet::Ids),
        other => Err(format!("unexpected block set {other}")),
    }
}

fn check_keys(object: &Map<String, Value>, allowed: &[&str]) -> Result<(), DecodeError> {
    match object.keys().find(|key| !allowed.contains(&key.as_str())) {
        Some(key) => Err(format!("unsupported field {key}")),
        None => Ok(()),
    }
}

/// Every reference names an entry, and no entry reaches itself through references.
fn check_references<N: Number>(registry: &HashMap<String, Provider<N>>) -> Result<(), DecodeError> {
    fn walk<N: Number>(
        provider: &Provider<N>,
        registry: &HashMap<String, Provider<N>>,
        path: &mut Vec<String>,
        done: &mut HashSet<String>,
    ) -> Result<(), DecodeError> {
        match provider {
            Provider::Constant(_) => Ok(()),
            Provider::Reference(id) => {
                if path.contains(id) {
                    return Err(format!("reference cycle through {id}"));
                }
                if done.contains(id) {
                    return Ok(());
                }
                let target = registry
                    .get(id)
                    .ok_or_else(|| format!("unknown provider {id}"))?;
                path.push(id.clone());
                walk(target, registry, path, done)?;
                path.pop();
                done.insert(id.clone());
                Ok(())
            }
            Provider::Div(left, right) => {
                walk(left, registry, path, done)?;
                walk(right, registry, path, done)
            }
            Provider::Conditional {
                on_true, on_false, ..
            } => {
                walk(on_true, registry, path, done)?;
                walk(on_false, registry, path, done)
            }
            Provider::Dispatcher { cases, default } => {
                for (_, value) in cases {
                    walk(value, registry, path, done)?;
                }
                walk(default, registry, path, done)
            }
            Provider::WeightedList { entries, .. } => {
                for (_, value) in entries {
                    walk(value, registry, path, done)?;
                }
                Ok(())
            }
        }
    }
    let mut done = HashSet::new();
    let mut ids: Vec<&String> = registry.keys().collect();
    ids.sort_unstable();
    for id in ids {
        let mut path = vec![id.clone()];
        walk(&registry[id], registry, &mut path, &mut done).map_err(|e| format!("{id}: {e}"))?;
        done.insert(id.clone());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_items::ItemId;

    use super::*;
    use crate::loot::random::LegacyRandom;

    fn stack(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).unwrap(), 1)
    }

    fn composter(level: u8) -> u16 {
        block("minecraft:composter")
            .unwrap()
            .state_with(&[("level", &level.to_string())])
            .unwrap()
    }

    fn state(name: &str) -> u16 {
        default_state(name).unwrap()
    }

    /// Every item of the registry.
    fn all_items() -> impl Iterator<Item = ItemStack> {
        let count = plank_items::registry::registry("minecraft:item")
            .unwrap()
            .len();
        (0..u32::try_from(count).unwrap()).map(|id| ItemStack::of(ItemId::from_raw(id).unwrap(), 1))
    }

    #[test]
    fn every_provider_evaluates() {
        plank_mojang::testing::install_providers().expect("official server jar");
        let providers = Providers::load().unwrap();
        assert_eq!(
            providers.int_ids().len(),
            current_tables().int_providers.len()
        );
        assert_eq!(
            providers.float_ids().len(),
            current_tables().float_providers.len()
        );
        let mut states: Vec<u16> = (0..=8).map(composter).collect();
        for name in [
            "minecraft:furnace",
            "minecraft:smoker",
            "minecraft:blast_furnace",
            "minecraft:brewing_stand",
            "minecraft:stone",
            "minecraft:air",
        ] {
            states.push(state(name));
        }
        let mut random = LegacyRandom::new(7);
        for &s in &states {
            for id in providers.int_ids() {
                let value = providers.int(id, s, &mut random).unwrap();
                assert!((0..=20_000).contains(&value), "{id} in state {s}: {value}");
            }
            for id in providers.float_ids() {
                let value = providers.float(id, s, &mut random).unwrap();
                let near = |expected: f32| (value - expected).abs() < f32::EPSILON;
                assert!(near(1.0) || near(2.0), "{id} in state {s}: {value}");
            }
        }
        assert!(providers.int("minecraft:nothing", 0, &mut random).is_none());
        assert!(
            providers
                .float("minecraft:brewing/uses_default", 0, &mut random)
                .is_none()
        );
        // The shared instance decodes too.
        assert_eq!(super::providers().int_ids(), providers.int_ids());
    }

    #[test]
    fn fuel_table_furnace_and_smoker() {
        let furnace = state("minecraft:furnace");
        let smoker = state("minecraft:smoker");
        let blast = state("minecraft:blast_furnace");
        let mut random = LegacyRandom::new(1);
        // GR §1.12: the furnace's burn time per item.
        for (name, ticks) in [
            ("minecraft:lava_bucket", 20_000),
            ("minecraft:coal_block", 16_000),
            ("minecraft:dried_kelp_block", 4001),
            ("minecraft:blaze_rod", 2400),
            ("minecraft:coal", 1600),
            ("minecraft:charcoal", 1600),
            ("minecraft:oak_boat", 1200),
            ("minecraft:bamboo_raft", 1200),
            ("minecraft:oak_chest_boat", 1200),
            ("minecraft:oak_hanging_sign", 800),
            ("minecraft:oak_planks", 300),
            ("minecraft:crafting_table", 300),
            ("minecraft:bow", 300),
            ("minecraft:fishing_rod", 300),
            ("minecraft:crossbow", 300),
            ("minecraft:mangrove_roots", 300),
            ("minecraft:oak_door", 200),
            ("minecraft:oak_sign", 200),
            ("minecraft:wooden_pickaxe", 200),
            ("minecraft:oak_slab", 150),
            ("minecraft:white_wool", 100),
            ("minecraft:white_wool_stairs", 100),
            ("minecraft:oak_button", 100),
            ("minecraft:bowl", 100),
            ("minecraft:stick", 100),
            ("minecraft:oak_sapling", 100),
            ("minecraft:dead_bush", 100),
            ("minecraft:white_carpet", 67),
            ("minecraft:bamboo", 50),
            ("minecraft:scaffolding", 50),
            ("minecraft:white_wool_slab", 50),
            ("minecraft:white_cushion", 50),
        ] {
            let item = stack(name);
            assert_eq!(
                cooking_fuel(&item, furnace, &mut random),
                Some((ticks, 1.0)),
                "{name} in a furnace"
            );
            // The smoker and the blast furnace burn it half as long (int division: carpets
            // 33) and cook twice as fast.
            for fast in [smoker, blast] {
                assert_eq!(
                    cooking_fuel(&item, fast, &mut random),
                    Some((ticks / 2, 2.0)),
                    "{name} in state {fast}"
                );
            }
        }
        assert_eq!(
            cooking_fuel(&stack("minecraft:white_carpet"), smoker, &mut random),
            Some((33, 2.0))
        );
        assert_eq!(
            cooking_fuel(&stack("minecraft:stone"), furnace, &mut random),
            None
        );
        // Every fuel item: positive, halved in the fast furnaces.
        let mut fuels = 0;
        for item in all_items() {
            let Some((ticks, speed)) = cooking_fuel(&item, furnace, &mut random) else {
                continue;
            };
            fuels += 1;
            assert!(
                ticks >= 50 && (speed - 1.0).abs() < f32::EPSILON,
                "{}",
                item.item().name()
            );
            assert_eq!(
                cooking_fuel(&item, smoker, &mut random),
                Some((ticks / 2, 2.0)),
                "{}",
                item.item().name()
            );
        }
        assert_eq!(fuels, 347);
    }

    #[test]
    fn compost_low_is_30_percent_and_one_when_empty() {
        let seeds = stack("minecraft:oak_sapling");
        let mut random = LegacyRandom::new(42);
        // An empty composter always takes a layer.
        for _ in 0..200 {
            assert_eq!(compost_layers(&seeds, composter(0), &mut random), Some(1));
        }
        // Otherwise one draw of nextInt(100): below 30 adds the layer.
        for level in 1..=6 {
            let mut random = LegacyRandom::new(i64::from(level));
            let mut mirror = random.clone();
            let mut added = 0;
            for _ in 0..10_000 {
                let layers = compost_layers(&seeds, composter(level), &mut random).unwrap();
                assert_eq!(layers, i32::from(mirror.next_int_bounded(100) < 30));
                added += layers;
            }
            assert!((2800..=3200).contains(&added), "level {level}: {added}");
        }
        // The other chances and the always-one entry.
        let chance = |name: &str| {
            let item = stack(name);
            let mut random = LegacyRandom::new(9);
            (0..10_000)
                .map(|_| compost_layers(&item, composter(3), &mut random).unwrap())
                .sum::<i32>()
        };
        assert!((4800..=5200).contains(&chance("minecraft:cactus")));
        assert!((6300..=6700).contains(&chance("minecraft:pumpkin")));
        assert!((8300..=8700).contains(&chance("minecraft:baked_potato")));
        assert_eq!(chance("minecraft:cake"), 10_000);
        assert_eq!(
            compost_layers(&stack("minecraft:stone"), composter(0), &mut random),
            None
        );
    }

    #[test]
    fn brewing_fuel_uses_20_speed_1() {
        let stand = state("minecraft:brewing_stand");
        let mut random = LegacyRandom::new(3);
        assert_eq!(
            brewing_fuel(&stack("minecraft:blaze_powder"), stand, &mut random),
            Some((20, 1.0))
        );
        assert_eq!(
            brewing_fuel(&stack("minecraft:blaze_rod"), stand, &mut random),
            None
        );
        let fuels: Vec<&str> = all_items()
            .filter(|item| brewing_fuel(item, stand, &mut random).is_some())
            .map(|item| item.item().name())
            .collect();
        assert_eq!(fuels, ["minecraft:blaze_powder"]);
    }

    fn decode_ints(entries: &[(&str, &str)]) -> Result<Providers, DecodeError> {
        plank_mojang::testing::install_providers().expect("official server jar");
        Providers::decode(entries, &[], current_tables().predicates)
    }

    #[test]
    fn arithmetic_follows_java() {
        let providers = decode_ints(&[
            ("t:neg", r#"{"type":"minecraft:div","left":-7,"right":2}"#),
            ("t:zero", r#"{"type":"minecraft:div","left":5,"right":0}"#),
            (
                "t:nested_zero",
                r#"{"type":"minecraft:div","left":{"type":"minecraft:div","left":1,"right":0},"right":1}"#,
            ),
            ("t:min", r#"{"type":"minecraft:div","left":-2147483648,"right":-1}"#),
            ("t:constant", r#"{"type":"minecraft:constant","value":12}"#),
            ("t:ref", r#""t:constant""#),
        ])
        .unwrap();
        let mut random = LegacyRandom::new(0);
        let int = |id: &str, random: &mut LegacyRandom| providers.int(id, 0, random).unwrap();
        assert_eq!(int("t:neg", &mut random), -3);
        assert_eq!(int("t:zero", &mut random), 0);
        assert_eq!(int("t:nested_zero", &mut random), 0);
        assert_eq!(int("t:min", &mut random), i32::MIN);
        assert_eq!(int("t:ref", &mut random), 12);

        let floats = Providers::decode(
            &[],
            &[
                ("t:inf", r#"{"type":"minecraft:div","left":1,"right":0}"#),
                ("t:half", r#"{"type":"minecraft:div","left":1,"right":2}"#),
            ],
            current_tables().predicates,
        )
        .unwrap();
        assert!(floats.float("t:inf", 0, &mut random).unwrap().abs() < f32::EPSILON);
        assert!((floats.float("t:half", 0, &mut random).unwrap() - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn conditions_and_defaults() {
        let providers = decode_ints(&[
            (
                "t:cond",
                r#"{"type":"minecraft:conditional","condition":"minecraft:block/fast_cooking","on_true":7}"#,
            ),
            (
                "t:dispatch",
                r##"{"type":"minecraft:number_dispatcher","cases":[
                    {"condition":{"type":"minecraft:match_block","blocks":"minecraft:composter","state":{"level":{"min":"2","max":"4"}}},"value":2},
                    {"condition":{"type":"minecraft:match_block","blocks":"#minecraft:logs"},"value":3}]}"##,
            ),
        ])
        .unwrap();
        let mut random = LegacyRandom::new(0);
        let mut int = |id: &str, s: u16| providers.int(id, s, &mut random).unwrap();
        assert_eq!(int("t:cond", state("minecraft:smoker")), 7);
        // `on_false` and `default` default to 0.
        assert_eq!(int("t:cond", state("minecraft:furnace")), 0);
        assert_eq!(int("t:dispatch", composter(3)), 2);
        assert_eq!(int("t:dispatch", composter(5)), 0);
        assert_eq!(int("t:dispatch", state("minecraft:oak_log")), 3);
        assert_eq!(int("t:dispatch", state("minecraft:stone")), 0);

        // A reference to a missing entry gives the caller's default; a constant is itself.
        let missing = ResolvableInt::Reference(plank_types::Identifier::parse("t:none").unwrap());
        assert_eq!(resolve_int(&missing, 5, 0, &mut random), 5);
        assert_eq!(
            resolve_int(&ResolvableInt::Constant(9), 5, 0, &mut random),
            9
        );
        let missing = ResolvableFloat::Reference(plank_types::Identifier::parse("t:none").unwrap());
        assert!((resolve_float(&missing, 1.5, 0, &mut random) - 1.5).abs() < f32::EPSILON);
    }

    #[test]
    fn decoding_fails_loudly() {
        for (json, reason) in [
            (
                r#"{"type":"minecraft:uniform","min":1,"max":2}"#,
                "unknown provider type",
            ),
            (r#"{"type":"minecraft:div","left":1}"#, "without right"),
            (r#""t:nowhere""#, "unknown provider t:nowhere"),
            (
                r#"{"type":"minecraft:conditional","condition":"minecraft:tool/can_shear","on_true":1}"#,
                "unknown predicate",
            ),
            (
                r#"{"type":"minecraft:conditional","condition":{"type":"minecraft:match_tool"},"on_true":1}"#,
                "unknown predicate type",
            ),
            (
                r#"{"type":"minecraft:weighted_list","distribution":[{"data":1,"weight":0}]}"#,
                "positive",
            ),
            (
                r#"{"type":"minecraft:weighted_list","distribution":[]}"#,
                "empty",
            ),
            (r#"{"type":"minecraft:constant","value":1.5}"#, "constant"),
            (
                r#"{"type":"minecraft:div","left":1,"right":2,"extra":3}"#,
                "unsupported field",
            ),
        ] {
            let error = decode_ints(&[("t:bad", json)]).unwrap_err();
            assert!(error.contains(reason), "{json}: {error}");
        }
        let error = decode_ints(&[("t:a", r#""t:b""#), ("t:b", r#""t:a""#)]).unwrap_err();
        assert!(error.contains("cycle"), "{error}");
    }
}
