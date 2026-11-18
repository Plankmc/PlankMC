//! The loot table model and its decoder from `loot_blocks.json` (26.x keys: a single
//! `condition` per element, given inline or by predicate id; `modifier` as one function or a
//! list; `term`/`terms` inside `inverted`/`any_of`/`all_of`).
//!
//! Only what block tables use is modelled (BI §5.2: 18 condition and function types plus
//! the number providers `uniform` and `binomial`). Anything else fails decoding, and the
//! `every_block_table_decodes` test decodes all 1201 tables, so a new version that starts
//! using another type is caught by the tests instead of silently dropping loot.

use std::collections::BTreeMap;

use plank_data::tags::{Tag, registry_tag};
use plank_items::{ComponentType, ItemId};
use serde_json::{Map, Value};

/// A decoding failure, with the path of the offending element.
pub type DecodeError = String;

type Result<T> = std::result::Result<T, DecodeError>;

/// A loot table (`LootTable`).
#[derive(Debug, Clone, PartialEq)]
pub struct LootTable {
    /// Pools, evaluated in order.
    pub pools: Vec<Pool>,
    /// Functions applied to every stack the table produces.
    pub modifier: Vec<Function>,
    /// The `random_sequence` id the table draws from.
    pub random_sequence: Option<String>,
}

/// A pool (`LootPool`).
#[derive(Debug, Clone, PartialEq)]
pub struct Pool {
    /// The pool runs only when this holds.
    pub condition: Option<Condition>,
    /// Number of rolls.
    pub rolls: IntProvider,
    /// Extra rolls per point of luck.
    pub bonus_rolls: FloatProvider,
    /// The entries.
    pub entries: Vec<Entry>,
    /// Functions applied to every stack of the pool.
    pub modifier: Vec<Function>,
}

/// A pool entry (`LootPoolEntryContainer`).
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    /// What the entry is.
    pub kind: EntryKind,
    /// The entry is used only when this holds.
    pub condition: Option<Condition>,
    /// Functions applied to the entry's stacks (singleton entries only).
    pub modifier: Vec<Function>,
    /// Weight among the pool's expanded entries.
    pub weight: i32,
    /// Weight added per point of luck.
    pub quality: i32,
}

/// The kinds of entries block tables use.
#[derive(Debug, Clone, PartialEq)]
pub enum EntryKind {
    /// `item`: one stack of the item.
    Item(ItemId),
    /// `dynamic`: stacks the block provides itself (`minecraft:sherds`).
    Dynamic(String),
    /// `empty`: nothing.
    Empty,
    /// `alternatives`: the first child that expands.
    Alternatives(Vec<Entry>),
    /// `group`: every child.
    Group(Vec<Entry>),
    /// `sequence`: children until one does not expand.
    Sequence(Vec<Entry>),
}

/// A set of blocks or items: a tag or explicit registry ids.
#[derive(Debug, Clone)]
pub enum IdSet {
    /// A tag of the registry.
    Tag(&'static Tag),
    /// Explicit ids.
    Ids(Vec<u32>),
}

impl PartialEq for IdSet {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Tag(a), Self::Tag(b)) => a.name == b.name,
            (Self::Ids(a), Self::Ids(b)) => a == b,
            _ => false,
        }
    }
}

impl IdSet {
    /// Whether `id` is in the set.
    pub fn contains(&self, id: u32) -> bool {
        match self {
            Self::Tag(tag) => tag.contains(id),
            Self::Ids(ids) => ids.contains(&id),
        }
    }
}

/// How one block state property is matched (`StatePropertiesPredicate`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PropertyMatcher {
    /// Exactly this value.
    Exact(String),
    /// Within these bounds (by the property's value order).
    Range {
        /// Lower bound.
        min: Option<String>,
        /// Upper bound.
        max: Option<String>,
    },
}

/// A block predicate (`BlockPredicate` of location checks, `match_block`).
#[derive(Debug, Clone, PartialEq)]
pub struct BlockMatcher {
    /// The blocks (any when absent).
    pub blocks: Option<IdSet>,
    /// Property matchers.
    pub state: BTreeMap<String, PropertyMatcher>,
}

/// An enchantment level requirement of a tool predicate.
#[derive(Debug, Clone, PartialEq)]
pub struct EnchantmentMatcher {
    /// The enchantments (any enchantment when absent).
    pub enchantments: Option<IdSet>,
    /// Minimum level.
    pub min: Option<i32>,
    /// Maximum level.
    pub max: Option<i32>,
}

/// An item predicate (`ItemPredicate` of `match_tool`): the parts block tables use.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemMatcher {
    /// The items (any when absent).
    pub items: Option<IdSet>,
    /// `minecraft:enchantments` sub-predicates.
    pub enchantments: Vec<EnchantmentMatcher>,
}

/// A loot condition (`LootItemCondition`).
#[derive(Debug, Clone, PartialEq)]
pub enum Condition {
    /// `survives_explosion`: always true without an explosion.
    SurvivesExplosion,
    /// `match_block` (`block_state_property`): the broken state.
    MatchBlock(BlockMatcher),
    /// `any_of`.
    AnyOf(Vec<Condition>),
    /// `all_of`.
    AllOf(Vec<Condition>),
    /// `inverted`.
    Inverted(Box<Condition>),
    /// `table_bonus`: a chance per level of an enchantment on the tool.
    TableBonus {
        /// `minecraft:enchantment` id.
        enchantment: u32,
        /// Chance per level (the last one for higher levels).
        chances: Vec<f32>,
    },
    /// `random_chance`.
    RandomChance(FloatProvider),
    /// `match_tool`.
    MatchTool(ItemMatcher),
    /// `location_check` with a block predicate at an offset from the origin.
    LocationCheck {
        /// Offset from the block.
        offset: [i32; 3],
        /// The block there.
        block: Option<BlockMatcher>,
    },
    /// `entity_properties` with an empty predicate: true when the entity exists.
    EntityPresent,
}

/// An `apply_bonus` formula.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BonusFormula {
    /// `ore_drops`.
    OreDrops,
    /// `uniform_bonus_count`.
    UniformBonusCount {
        /// `bonusMultiplier`.
        multiplier: i32,
    },
    /// `binomial_with_bonus_count`.
    BinomialWithBonusCount {
        /// `extra`.
        extra: i32,
        /// `probability`.
        probability: f32,
    },
}

/// A loot function (`LootItemFunction`) with its optional condition.
#[derive(Debug, Clone, PartialEq)]
pub struct Function {
    /// What it does.
    pub kind: FunctionKind,
    /// It runs only when this holds.
    pub condition: Option<Condition>,
}

/// The kinds of functions block tables use.
#[derive(Debug, Clone, PartialEq)]
pub enum FunctionKind {
    /// `set_count`.
    SetCount {
        /// The count (or the amount added).
        count: IntProvider,
        /// Add to the current count instead of replacing it.
        add: bool,
    },
    /// `explosion_decay`: nothing without an explosion.
    ExplosionDecay,
    /// `apply_bonus`.
    ApplyBonus {
        /// `minecraft:enchantment` id.
        enchantment: u32,
        /// The formula.
        formula: BonusFormula,
    },
    /// `limit_count`.
    LimitCount {
        /// Lower bound.
        min: Option<IntProvider>,
        /// Upper bound.
        max: Option<IntProvider>,
    },
    /// `copy_components` from the block entity.
    CopyComponents {
        /// Types to copy (all when absent).
        include: Option<Vec<ComponentType>>,
        /// Types not to copy.
        exclude: Vec<ComponentType>,
    },
    /// `copy_state`: properties of the broken state into `block_state`.
    CopyState {
        /// Property names.
        properties: Vec<String>,
    },
}

/// An int number provider.
#[derive(Debug, Clone, PartialEq)]
pub enum IntProvider {
    /// A constant.
    Constant(i32),
    /// `uniform`: `Mth.nextInt(min, max)`.
    Uniform(Box<IntProvider>, Box<IntProvider>),
    /// `binomial`: `n` trials with probability `p`.
    Binomial(Box<IntProvider>, FloatProvider),
}

/// A float number provider.
#[derive(Debug, Clone, PartialEq)]
pub enum FloatProvider {
    /// A constant.
    Constant(f32),
    /// `uniform`: `Mth.nextFloat(min, max)`.
    Uniform(Box<FloatProvider>, Box<FloatProvider>),
}

// =============================================================================================
// Decoding
// =============================================================================================

/// Decodes a table; `predicates` resolves conditions given by id.
pub fn decode_table(value: &Value, predicates: &Map<String, Value>) -> Result<LootTable> {
    let d = Decoder { predicates };
    let object = obj(value, "table")?;
    expect_type(object, "minecraft:block", "table")?;
    let pools = match object.get("pools") {
        Some(pools) => arr(pools, "pools")?
            .iter()
            .enumerate()
            .map(|(i, p)| d.pool(p).map_err(|e| format!("pools[{i}]: {e}")))
            .collect::<Result<_>>()?,
        None => Vec::new(),
    };
    check_keys(
        object,
        &["type", "pools", "modifier", "random_sequence"],
        "table",
    )?;
    Ok(LootTable {
        pools,
        modifier: d.modifiers(object)?,
        random_sequence: object
            .get("random_sequence")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

struct Decoder<'a> {
    predicates: &'a Map<String, Value>,
}

impl Decoder<'_> {
    fn pool(&self, value: &Value) -> Result<Pool> {
        let object = obj(value, "pool")?;
        check_keys(
            object,
            &["condition", "rolls", "bonus_rolls", "entries", "modifier"],
            "pool",
        )?;
        let entries = arr(
            object.get("entries").ok_or("pool without entries")?,
            "entries",
        )?
        .iter()
        .enumerate()
        .map(|(i, e)| self.entry(e).map_err(|err| format!("entries[{i}]: {err}")))
        .collect::<Result<_>>()?;
        Ok(Pool {
            condition: self.condition_of(object)?,
            rolls: int_provider(object.get("rolls").ok_or("pool without rolls")?)?,
            bonus_rolls: object
                .get("bonus_rolls")
                .map_or(Ok(FloatProvider::Constant(0.0)), float_provider)?,
            entries,
            modifier: self.modifiers(object)?,
        })
    }

    fn entry(&self, value: &Value) -> Result<Entry> {
        let object = obj(value, "entry")?;
        let ty = type_of(object)?;
        let children = |key: &str| -> Result<Vec<Entry>> {
            arr(object.get(key).ok_or("entry without children")?, key)?
                .iter()
                .enumerate()
                .map(|(i, e)| self.entry(e).map_err(|err| format!("children[{i}]: {err}")))
                .collect()
        };
        let kind = match ty {
            "minecraft:item" => {
                let name = string(object.get("name"), "item name")?;
                EntryKind::Item(ItemId::from_name(name).ok_or_else(|| format!("no item {name}"))?)
            }
            "minecraft:dynamic" => {
                EntryKind::Dynamic(string(object.get("name"), "dynamic name")?.to_owned())
            }
            "minecraft:empty" => EntryKind::Empty,
            "minecraft:alternatives" => EntryKind::Alternatives(children("children")?),
            "minecraft:group" => EntryKind::Group(children("children")?),
            "minecraft:sequence" => EntryKind::Sequence(children("children")?),
            other => return Err(format!("unsupported entry type {other}")),
        };
        check_keys(
            object,
            &[
                "type",
                "name",
                "children",
                "condition",
                "modifier",
                "weight",
                "quality",
            ],
            "entry",
        )?;
        Ok(Entry {
            kind,
            condition: self.condition_of(object)?,
            modifier: self.modifiers(object)?,
            weight: opt_i32(object.get("weight"), 1)?,
            quality: opt_i32(object.get("quality"), 0)?,
        })
    }

    fn condition_of(&self, object: &Map<String, Value>) -> Result<Option<Condition>> {
        object
            .get("condition")
            .map(|c| self.condition(c).map_err(|e| format!("condition: {e}")))
            .transpose()
    }

    fn condition(&self, value: &Value) -> Result<Condition> {
        if let Some(reference) = value.as_str() {
            let predicate = self
                .predicates
                .get(reference)
                .ok_or_else(|| format!("unknown predicate {reference}"))?;
            return self.condition(predicate);
        }
        let object = obj(value, "condition")?;
        let terms = |key: &str| -> Result<Vec<Condition>> {
            arr(object.get(key).ok_or("missing terms")?, key)?
                .iter()
                .map(|t| self.condition(t))
                .collect()
        };
        let (condition, keys): (Condition, &[&str]) = match type_of(object)? {
            "minecraft:survives_explosion" => (Condition::SurvivesExplosion, &[]),
            "minecraft:block_state_property" | "minecraft:match_block" => {
                let blocks = object.get("block").or_else(|| object.get("blocks"));
                (
                    Condition::MatchBlock(BlockMatcher {
                        blocks: blocks.map(|b| id_set(b, "minecraft:block")).transpose()?,
                        state: state_matchers(object.get("properties").or(object.get("state")))?,
                    }),
                    &["block", "blocks", "properties", "state"],
                )
            }
            "minecraft:any_of" => (Condition::AnyOf(terms("terms")?), &["terms"]),
            "minecraft:all_of" => (Condition::AllOf(terms("terms")?), &["terms"]),
            "minecraft:inverted" => (
                Condition::Inverted(Box::new(
                    self.condition(object.get("term").ok_or("inverted without term")?)?,
                )),
                &["term"],
            ),
            "minecraft:table_bonus" => (
                Condition::TableBonus {
                    enchantment: registry_id(
                        "minecraft:enchantment",
                        string(object.get("enchantment"), "enchantment")?,
                    )?,
                    chances: arr(object.get("chances").ok_or("no chances")?, "chances")?
                        .iter()
                        .map(|c| f32_of(c, "chance"))
                        .collect::<Result<_>>()?,
                },
                &["enchantment", "chances"],
            ),
            "minecraft:random_chance" => (
                Condition::RandomChance(float_provider(
                    object.get("chance").ok_or("random_chance without chance")?,
                )?),
                &["chance"],
            ),
            "minecraft:match_tool" => (
                Condition::MatchTool(match object.get("predicate") {
                    Some(p) => item_matcher(p)?,
                    None => ItemMatcher {
                        items: None,
                        enchantments: Vec::new(),
                    },
                }),
                &["predicate"],
            ),
            "minecraft:location_check" => {
                let offset = [
                    opt_i32(object.get("offsetX"), 0)?,
                    opt_i32(object.get("offsetY"), 0)?,
                    opt_i32(object.get("offsetZ"), 0)?,
                ];
                let block = match object.get("predicate") {
                    Some(predicate) => {
                        let predicate = obj(predicate, "location predicate")?;
                        check_keys(predicate, &["block"], "location predicate")?;
                        predicate.get("block").map(block_matcher).transpose()?
                    }
                    None => None,
                };
                (
                    Condition::LocationCheck { offset, block },
                    &["offsetX", "offsetY", "offsetZ", "predicate"],
                )
            }
            "minecraft:entity_properties" => {
                let entity = string(object.get("entity"), "entity")?;
                if entity != "this" {
                    return Err(format!("entity_properties of {entity}"));
                }
                match object.get("predicate") {
                    Some(Value::Object(p)) if p.is_empty() => {}
                    _ => return Err("entity_properties with a non-empty predicate".to_owned()),
                }
                (Condition::EntityPresent, &["entity", "predicate"])
            }
            other => return Err(format!("unsupported condition {other}")),
        };
        let mut allowed = vec!["type"];
        allowed.extend_from_slice(keys);
        check_keys(object, &allowed, "condition")?;
        Ok(condition)
    }

    fn modifiers(&self, object: &Map<String, Value>) -> Result<Vec<Function>> {
        match object.get("modifier") {
            None => Ok(Vec::new()),
            Some(Value::Array(list)) => list
                .iter()
                .enumerate()
                .map(|(i, f)| self.function(f).map_err(|e| format!("modifier[{i}]: {e}")))
                .collect(),
            Some(single) => Ok(vec![
                self.function(single)
                    .map_err(|e| format!("modifier: {e}"))?,
            ]),
        }
    }

    fn function(&self, value: &Value) -> Result<Function> {
        let object = obj(value, "function")?;
        let (kind, keys): (FunctionKind, &[&str]) = match type_of(object)? {
            "minecraft:set_count" => (
                FunctionKind::SetCount {
                    count: int_provider(object.get("count").ok_or("set_count without count")?)?,
                    add: object.get("add").and_then(Value::as_bool).unwrap_or(false),
                },
                &["count", "add"],
            ),
            "minecraft:explosion_decay" => (FunctionKind::ExplosionDecay, &[]),
            "minecraft:apply_bonus" => {
                let parameters = object.get("parameters");
                let param = |key: &str| parameters.and_then(|p| p.get(key));
                let formula = match string(object.get("formula"), "formula")? {
                    "minecraft:ore_drops" => BonusFormula::OreDrops,
                    "minecraft:uniform_bonus_count" => BonusFormula::UniformBonusCount {
                        multiplier: opt_i32(param("bonusMultiplier"), 1)?,
                    },
                    "minecraft:binomial_with_bonus_count" => BonusFormula::BinomialWithBonusCount {
                        extra: opt_i32(param("extra"), 0)?,
                        probability: f32_of(param("probability").ok_or("no probability")?, "p")?,
                    },
                    other => return Err(format!("unsupported bonus formula {other}")),
                };
                (
                    FunctionKind::ApplyBonus {
                        enchantment: registry_id(
                            "minecraft:enchantment",
                            string(object.get("enchantment"), "enchantment")?,
                        )?,
                        formula,
                    },
                    &["enchantment", "formula", "parameters"],
                )
            }
            "minecraft:limit_count" => {
                let limit = obj(
                    object.get("limit").ok_or("limit_count without limit")?,
                    "limit",
                )?;
                check_keys(limit, &["min", "max"], "limit")?;
                (
                    FunctionKind::LimitCount {
                        min: limit.get("min").map(int_provider).transpose()?,
                        max: limit.get("max").map(int_provider).transpose()?,
                    },
                    &["limit"],
                )
            }
            "minecraft:copy_components" => {
                let source = string(object.get("source"), "source")?;
                if source != "block_entity" {
                    return Err(format!("copy_components from {source}"));
                }
                let types = |key: &str| -> Result<Option<Vec<ComponentType>>> {
                    object
                        .get(key)
                        .map(|list| {
                            arr(list, key)?
                                .iter()
                                .map(|t| {
                                    let name = string(Some(t), "component type")?;
                                    ComponentType::from_name(name)
                                        .ok_or_else(|| format!("no component type {name}"))
                                })
                                .collect()
                        })
                        .transpose()
                };
                (
                    FunctionKind::CopyComponents {
                        include: types("include")?,
                        exclude: types("exclude")?.unwrap_or_default(),
                    },
                    &["source", "include", "exclude"],
                )
            }
            "minecraft:copy_state" => (
                FunctionKind::CopyState {
                    properties: arr(object.get("properties").ok_or("no properties")?, "props")?
                        .iter()
                        .map(|p| string(Some(p), "property").map(str::to_owned))
                        .collect::<Result<_>>()?,
                },
                &["block", "properties"],
            ),
            other => return Err(format!("unsupported function {other}")),
        };
        let mut allowed = vec!["type", "condition"];
        allowed.extend_from_slice(keys);
        check_keys(object, &allowed, "function")?;
        Ok(Function {
            kind,
            condition: self.condition_of(object)?,
        })
    }
}

fn obj<'v>(value: &'v Value, what: &str) -> Result<&'v Map<String, Value>> {
    value
        .as_object()
        .ok_or_else(|| format!("{what}: expected an object"))
}

fn arr<'v>(value: &'v Value, what: &str) -> Result<&'v Vec<Value>> {
    value
        .as_array()
        .ok_or_else(|| format!("{what}: expected a list"))
}

fn string<'v>(value: Option<&'v Value>, what: &str) -> Result<&'v str> {
    value
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what}: expected a string"))
}

fn type_of(object: &Map<String, Value>) -> Result<&str> {
    string(object.get("type"), "type")
}

fn expect_type(object: &Map<String, Value>, expected: &str, what: &str) -> Result<()> {
    let ty = type_of(object)?;
    if ty == expected {
        Ok(())
    } else {
        Err(format!("{what}: type {ty}, expected {expected}"))
    }
}

/// Fails on a key the model does not read, so nothing is silently ignored.
fn check_keys(object: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<()> {
    match object.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(key) => Err(format!("{what}: unsupported key {key}")),
        None => Ok(()),
    }
}

fn opt_i32(value: Option<&Value>, default: i32) -> Result<i32> {
    match value {
        None => Ok(default),
        Some(v) => v
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| format!("expected an int, got {v}")),
    }
}

fn f32_of(value: &Value, what: &str) -> Result<f32> {
    // Loot JSON floats are Java floats written in decimal: narrowing is the intent.
    #[allow(clippy::cast_possible_truncation)]
    value
        .as_f64()
        .map(|v| v as f32)
        .ok_or_else(|| format!("{what}: expected a number"))
}

fn int_provider(value: &Value) -> Result<IntProvider> {
    if let Some(n) = value.as_i64() {
        return i32::try_from(n)
            .map(IntProvider::Constant)
            .map_err(|_| format!("int out of range: {n}"));
    }
    if value.is_f64() {
        // `ContextIntProvider` accepts only ints.
        return Err(format!("expected an int provider, got {value}"));
    }
    let object = obj(value, "int provider")?;
    match type_of(object)? {
        "minecraft:constant" => {
            check_keys(object, &["type", "value"], "constant")?;
            int_provider(object.get("value").ok_or("constant without value")?)
        }
        "minecraft:uniform" => {
            check_keys(object, &["type", "min", "max"], "uniform")?;
            Ok(IntProvider::Uniform(
                Box::new(int_provider(
                    object.get("min").ok_or("uniform without min")?,
                )?),
                Box::new(int_provider(
                    object.get("max").ok_or("uniform without max")?,
                )?),
            ))
        }
        "minecraft:binomial" => {
            check_keys(object, &["type", "n", "p"], "binomial")?;
            Ok(IntProvider::Binomial(
                Box::new(int_provider(object.get("n").ok_or("binomial without n")?)?),
                float_provider(object.get("p").ok_or("binomial without p")?)?,
            ))
        }
        other => Err(format!("unsupported int provider {other}")),
    }
}

fn float_provider(value: &Value) -> Result<FloatProvider> {
    if value.is_number() {
        return f32_of(value, "float").map(FloatProvider::Constant);
    }
    let object = obj(value, "float provider")?;
    match type_of(object)? {
        "minecraft:constant" => {
            check_keys(object, &["type", "value"], "constant")?;
            float_provider(object.get("value").ok_or("constant without value")?)
        }
        "minecraft:uniform" => {
            check_keys(object, &["type", "min", "max"], "uniform")?;
            Ok(FloatProvider::Uniform(
                Box::new(float_provider(
                    object.get("min").ok_or("uniform without min")?,
                )?),
                Box::new(float_provider(
                    object.get("max").ok_or("uniform without max")?,
                )?),
            ))
        }
        other => Err(format!("unsupported float provider {other}")),
    }
}

fn registry_id(registry: &str, name: &str) -> Result<u32> {
    plank_items::registry::id_of(registry, name)
        .ok_or_else(|| format!("no {registry} entry {name}"))
}

/// A holder set: `#tag`, one id, or a list of ids.
fn id_set(value: &Value, registry: &str) -> Result<IdSet> {
    let lookup = |name: &str| -> Result<u32> {
        if registry == "minecraft:block" {
            plank_data::blocks::block(name)
                .and_then(|b| plank_data::blocks::block_index(b.default_state))
                .and_then(|i| u32::try_from(i).ok())
                .ok_or_else(|| format!("no block {name}"))
        } else {
            registry_id(registry, name)
        }
    };
    match value {
        Value::String(name) => match name.strip_prefix('#') {
            Some(tag) => registry_tag(registry, tag)
                .map(IdSet::Tag)
                .ok_or_else(|| format!("no {registry} tag #{tag}")),
            None => Ok(IdSet::Ids(vec![lookup(name)?])),
        },
        Value::Array(list) => Ok(IdSet::Ids(
            list.iter()
                .map(|v| lookup(string(Some(v), "id")?))
                .collect::<Result<_>>()?,
        )),
        other => Err(format!("expected a holder set, got {other}")),
    }
}

fn state_matchers(value: Option<&Value>) -> Result<BTreeMap<String, PropertyMatcher>> {
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    obj(value, "state")?
        .iter()
        .map(|(name, matcher)| {
            let matcher = match matcher {
                Value::String(s) => PropertyMatcher::Exact(s.clone()),
                Value::Number(n) => PropertyMatcher::Exact(n.to_string()),
                Value::Bool(b) => PropertyMatcher::Exact(b.to_string()),
                Value::Object(range) => {
                    let bound = |key: &str| {
                        range.get(key).map(|v| match v {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        })
                    };
                    PropertyMatcher::Range {
                        min: bound("min"),
                        max: bound("max"),
                    }
                }
                other => return Err(format!("property {name}: unexpected {other}")),
            };
            Ok((name.clone(), matcher))
        })
        .collect()
}

fn block_matcher(value: &Value) -> Result<BlockMatcher> {
    let object = obj(value, "block predicate")?;
    check_keys(object, &["blocks", "state"], "block predicate")?;
    Ok(BlockMatcher {
        blocks: object
            .get("blocks")
            .map(|b| id_set(b, "minecraft:block"))
            .transpose()?,
        state: state_matchers(object.get("state"))?,
    })
}

fn item_matcher(value: &Value) -> Result<ItemMatcher> {
    let object = obj(value, "item predicate")?;
    check_keys(object, &["items", "predicates"], "item predicate")?;
    let mut enchantments = Vec::new();
    if let Some(predicates) = object.get("predicates") {
        let predicates = obj(predicates, "predicates")?;
        check_keys(predicates, &["minecraft:enchantments"], "predicates")?;
        if let Some(list) = predicates.get("minecraft:enchantments") {
            for entry in arr(list, "enchantments")? {
                let entry = obj(entry, "enchantment predicate")?;
                check_keys(entry, &["enchantments", "levels"], "enchantment predicate")?;
                let (min, max) = match entry.get("levels") {
                    None => (None, None),
                    Some(Value::Object(range)) => (
                        range.get("min").map(|v| opt_i32(Some(v), 0)).transpose()?,
                        range.get("max").map(|v| opt_i32(Some(v), 0)).transpose()?,
                    ),
                    Some(exact) => {
                        let level = opt_i32(Some(exact), 0)?;
                        (Some(level), Some(level))
                    }
                };
                enchantments.push(EnchantmentMatcher {
                    enchantments: entry
                        .get("enchantments")
                        .map(|e| id_set(e, "minecraft:enchantment"))
                        .transpose()?,
                    min,
                    max,
                });
            }
        }
    }
    Ok(ItemMatcher {
        items: object
            .get("items")
            .map(|i| id_set(i, "minecraft:item"))
            .transpose()?,
        enchantments,
    })
}
