//! The loot table model and its decoder from the loot table JSON (26.x keys: a single
//! `condition` per element, given inline or by predicate id; `modifier` as one function or a
//! list; `term`/`terms` inside `inverted`/`any_of`/`all_of`).
//!
//! Only what block tables use is modelled (BI §5.2: 18 condition and function types plus
//! the number providers `uniform` and `binomial`). Anything else fails decoding, and the
//! `every_block_table_decodes` test decodes all 1201 tables, so a new version that starts
//! using another type is caught by the tests instead of silently dropping loot.
//!
//! The requirements of enchantment effects (M10 design D34) have their own model at the end
//! ([`EffectCondition`]: `entity_properties` with entity predicates, `damage_source_properties`,
//! `random_chance` with `enchantment_level`, `enchantment_active_check`, `match_tool`,
//! `location_check`, `weather_check`), evaluated by `crate::enchant::condition`.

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
    /// `loot_table`: the stacks another table (by id) produces, rolled with the same random.
    Table(String),
    /// `loot_table` with an inline table value: its stacks, rolled with the same random.
    InlineTable(Box<LootTable>),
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
        /// The biome there (`biomes`: a tag, one biome or a list).
        biomes: Option<IdSet>,
    },
    /// `entity_properties` with an empty predicate: true when the entity exists.
    EntityPresent,
    /// `killed_by_player`: the roll has a `LAST_DAMAGE_PLAYER`.
    KilledByPlayer,
    /// `random_chance_with_enchanted_bonus`: the chance is `unenchanted` unless the attacker
    /// has the enchantment, then `enchanted` at its level.
    RandomChanceWithEnchantedBonus {
        /// `minecraft:enchantment` id.
        enchantment: u32,
        /// The chance without the enchantment.
        unenchanted: f32,
        /// The chance by level.
        enchanted: crate::enchant::value::LevelBasedValue,
    },
    /// `entity_properties` of a roll's entity.
    EntityProperties {
        /// Which entity of the roll.
        entity: EntityTarget,
        /// The predicate.
        predicate: Box<EntityPredicate>,
    },
    /// `damage_source_properties`.
    DamageSource(Box<DamageSourcePredicate>),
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
#[allow(
    clippy::large_enum_variant,
    reason = "decoded once per table; boxing would add an indirection per roll"
)]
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
    /// `enchanted_count_increase`: `round(level × count)` more items, with the attacker's
    /// level of the enchantment (no draw at level 0).
    EnchantedCountIncrease {
        /// `minecraft:enchantment` id.
        enchantment: u32,
        /// The count per level.
        count: FloatProvider,
        /// The most the stack may reach (0 for no limit).
        limit: i32,
    },
    /// `furnace_smelt`: the stack becomes its smelting recipe's result.
    FurnaceSmelt,
    /// `set_potion`: the base potion of `potion_contents`.
    SetPotion {
        /// `minecraft:potion` id.
        potion: u32,
    },
    /// `enchant_randomly` (M11c1 PG: the bartering table's soul speed book and boots): one of
    /// the options (every enchantment when absent) that can enchant the stack (a book takes
    /// any; `only_compatible`), at a random level up to its maximum.
    EnchantRandomly {
        /// `options` (`minecraft:enchantment` ids), `None` for the whole registry.
        options: Option<Vec<u32>>,
        /// `only_compatible`.
        only_compatible: bool,
        /// `include_additional_cost_component`: needs a parameter only trades offer, so a
        /// loot roll never adds the cost (26.4's table check refuses it).
        additional_cost: bool,
    },
    /// `set_ominous_bottle_amplifier`.
    SetOminousBottleAmplifier {
        /// The amplifier.
        amplifier: IntProvider,
    },
    /// `set_damage`: the damage of a damageable stack as a fraction of its durability.
    SetDamage {
        /// The remaining durability fraction to set (`1 - damage` is the damage fraction).
        damage: FloatProvider,
        /// Add to the current damage fraction instead of replacing it.
        add: bool,
    },
    /// `set_name`: the `custom_name` or `item_name` component.
    SetName {
        /// The name.
        name: Option<plank_items::components::text::Text>,
        /// Whether the target is `item_name` (else `custom_name`).
        item_name: bool,
        /// `entity`: who resolves the name's selectors (26.4's table check needs it).
        resolver: Option<EntityTarget>,
    },
    /// `set_instrument`: one of the instruments, at random.
    SetInstrument {
        /// `minecraft:instrument` ids, in the order of the options.
        options: Vec<u32>,
    },
    /// `set_enchantments`: sets (or adds to) the levels of the stack's enchantments.
    SetEnchantments {
        /// `minecraft:enchantment` ids and their level providers.
        enchantments: Vec<(u32, IntProvider)>,
        /// Add to the current level instead of replacing it.
        add: bool,
    },
    /// `set_components`: the component patch merged into the stack's.
    SetComponents(plank_items::ComponentPatch),
    /// A function the trade data's item modifiers model too (`enchant_with_levels`,
    /// `set_stew_effect`, `exploration_map`, `filtered`, `discard`), applied by
    /// [`crate::village::trade_tables::functions::apply`].
    Item(ItemModifierRef),
}

/// A shared item modifier of the trade engine, compared by identity.
#[derive(Debug, Clone)]
pub struct ItemModifierRef(pub std::sync::Arc<crate::village::trade_tables::data::ItemModifier>);

impl PartialEq for ItemModifierRef {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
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
    decode_table_of(value, predicates, "minecraft:block")
}

/// Decodes an inline table value (the `loot_table` argument's SNBT form): the whole table
/// codec with no `type` to match, as vanilla's direct codec reads it. A condition given by
/// id is the built-in predicate.
pub fn decode_inline_table(value: &Value) -> Result<LootTable> {
    let predicates = Map::new();
    decode_table_with(
        value,
        &Decoder {
            predicates: &predicates,
            builtin: true,
            lenient: true,
            inline: true,
        },
        None,
    )
}

/// Decodes a table that is not a block table (`type` `minecraft:entity` or
/// `minecraft:gift`). Entity sub-predicates of species the game does not simulate decode
/// to a predicate that never matches.
pub fn decode_entity_table(value: &Value, predicates: &Map<String, Value>) -> Result<LootTable> {
    let ty = value.get("type").and_then(Value::as_str).unwrap_or("");
    decode_table_of(value, predicates, ty)
}

/// Decodes one standalone loot function: the body of an item modifier (`/item ... with` and
/// `/item ... modifier`, or a file of the `minecraft:item_modifier` registry).
///
/// # Errors
///
/// When the value is not a function this engine knows.
pub fn decode_function(value: &Value) -> Result<Function> {
    let predicates = Map::new();
    Decoder {
        predicates: &predicates,
        builtin: true,
        lenient: true,
        inline: false,
    }
    .function(value)
}

/// Decodes one standalone loot condition: a `LootItemCondition`, as the `predicate`
/// argument of `/execute if|unless` takes it. It is the table decoder's condition rule with
/// entity sub-predicates enabled; a condition given by id is the built-in predicate.
///
/// # Errors
///
/// When the value is not a condition this engine knows.
pub fn decode_condition(value: &Value) -> Result<Condition> {
    let predicates = Map::new();
    Decoder {
        predicates: &predicates,
        builtin: true,
        lenient: true,
        inline: false,
    }
    .condition(value)
}

fn decode_table_of(
    value: &Value,
    predicates: &Map<String, Value>,
    expected: &str,
) -> Result<LootTable> {
    let decoder = Decoder {
        predicates,
        builtin: false,
        lenient: expected != "minecraft:block",
        inline: false,
    };
    decode_table_with(value, &decoder, Some(expected))
}

/// [`decode_table_of`] with an optional `type` to check (`None` for an inline table value,
/// which has no param set).
fn decode_table_with(value: &Value, d: &Decoder<'_>, expected: Option<&str>) -> Result<LootTable> {
    let object = obj(value, "table")?;
    if let Some(expected) = expected {
        expect_type(object, expected, "table")?;
    }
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
    /// Whether an id missing from `predicates` is looked up among the built-in ones.
    builtin: bool,
    /// Entity tables and the like: the conditions, functions and entries beyond the block
    /// tables' are decoded.
    lenient: bool,
    /// An inline table value: a table it names by id must be loaded (its registry lookup),
    /// and an entity sub-predicate the game does not model fails the parse, as the official
    /// codec reads or refuses it; elsewhere such a predicate never matches.
    inline: bool,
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
                EntryKind::Item(item_id(name).ok_or_else(|| format!("no item {name}"))?)
            }
            "minecraft:dynamic" => {
                EntryKind::Dynamic(string(object.get("name"), "dynamic name")?.to_owned())
            }
            "minecraft:empty" => EntryKind::Empty,
            "minecraft:alternatives" => EntryKind::Alternatives(children("children")?),
            "minecraft:group" => EntryKind::Group(children("children")?),
            "minecraft:sequence" => EntryKind::Sequence(children("children")?),
            "minecraft:loot_table" if self.lenient => match object.get("value") {
                Some(Value::String(id)) => {
                    if self.inline && super::table_by_id(id).is_none() {
                        return Err(format!("no loot table {id}"));
                    }
                    EntryKind::Table(id.clone())
                }
                Some(value) => {
                    EntryKind::InlineTable(Box::new(decode_table_with(value, self, None)?))
                }
                None => return Err("loot_table entry without a table id".to_owned()),
            },
            "minecraft:tag" if self.lenient => {
                let IdSet::Tag(tag) = id_set(
                    object.get("items").ok_or("tag entry without items")?,
                    "minecraft:item",
                )?
                else {
                    return Err("tag entry: not a tag".to_owned());
                };
                // Every item of the tag is its own candidate (`expand`), with the entry's
                // weight, quality and functions.
                let (weight, quality) = (
                    opt_i32(object.get("weight"), 1)?,
                    opt_i32(object.get("quality"), 0)?,
                );
                let modifier = self.modifiers(object)?;
                let items = tag
                    .ids
                    .iter()
                    .filter_map(|id| ItemId::from_raw(*id))
                    .map(|item| Entry {
                        kind: EntryKind::Item(item),
                        condition: None,
                        modifier: modifier.clone(),
                        weight,
                        quality,
                    })
                    .collect();
                return Ok(Entry {
                    kind: EntryKind::Group(items),
                    condition: self.condition_of(object)?,
                    modifier: Vec::new(),
                    weight,
                    quality,
                });
            }
            other => return Err(format!("unsupported entry type {other}")),
        };
        check_keys(
            object,
            &[
                "type",
                "name",
                "value",
                "items",
                "expand",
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

    #[allow(clippy::too_many_lines, reason = "one arm per vanilla condition")]
    fn condition(&self, value: &Value) -> Result<Condition> {
        if let Some(reference) = value.as_str() {
            if let Some(predicate) = self.predicates.get(reference) {
                return self.condition(predicate);
            }
            let predicate = self
                .builtin
                .then(|| super::builtin_predicate(reference))
                .flatten()
                .ok_or_else(|| format!("unknown predicate {reference}"))?;
            return self.condition(&predicate);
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
                let (block, biomes) = match object.get("predicate") {
                    Some(predicate) => {
                        let predicate = obj(predicate, "location predicate")?;
                        check_keys(predicate, &["block", "biomes"], "location predicate")?;
                        (
                            predicate.get("block").map(block_matcher).transpose()?,
                            predicate
                                .get("biomes")
                                .map(|b| id_set(b, "minecraft:worldgen/biome"))
                                .transpose()?,
                        )
                    }
                    None => (None, None),
                };
                (
                    Condition::LocationCheck {
                        offset,
                        block,
                        biomes,
                    },
                    &["offsetX", "offsetY", "offsetZ", "predicate"],
                )
            }
            "minecraft:entity_properties" => {
                let entity = entity_target(string(object.get("entity"), "entity")?)?;
                let empty =
                    matches!(object.get("predicate"), Some(Value::Object(p)) if p.is_empty());
                if empty && entity == EntityTarget::This {
                    (Condition::EntityPresent, &["entity", "predicate"])
                } else if !self.lenient {
                    return Err("entity_properties with a non-empty predicate".to_owned());
                } else {
                    let predicate = match object.get("predicate") {
                        Some(p) => entity_predicate_with(p, !self.inline)?,
                        None => EntityPredicate::default(),
                    };
                    (
                        Condition::EntityProperties {
                            entity,
                            predicate: Box::new(predicate),
                        },
                        &["entity", "predicate"],
                    )
                }
            }
            "minecraft:killed_by_player" if self.lenient => (Condition::KilledByPlayer, &[]),
            "minecraft:random_chance_with_enchanted_bonus" if self.lenient => (
                Condition::RandomChanceWithEnchantedBonus {
                    enchantment: registry_id(
                        "minecraft:enchantment",
                        string(object.get("enchantment"), "enchantment")?,
                    )?,
                    unenchanted: f32_of(
                        object
                            .get("unenchanted_chance")
                            .ok_or("no unenchanted_chance")?,
                        "unenchanted_chance",
                    )?,
                    enchanted: crate::enchant::value::LevelBasedValue::decode(
                        object
                            .get("enchanted_chance")
                            .ok_or("no enchanted_chance")?,
                    )?,
                },
                &["enchantment", "unenchanted_chance", "enchanted_chance"],
            ),
            "minecraft:damage_source_properties" if self.lenient => (
                Condition::DamageSource(Box::new(match object.get("predicate") {
                    Some(p) => damage_source_predicate_with(p, !self.inline)?,
                    None => DamageSourcePredicate::default(),
                })),
                &["predicate"],
            ),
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

    #[allow(clippy::too_many_lines, reason = "one arm per vanilla function")]
    fn function(&self, value: &Value) -> Result<Function> {
        let object = obj(value, "function")?;
        if matches!(
            type_of(object)?,
            "minecraft:enchant_with_levels"
                | "minecraft:set_stew_effect"
                | "minecraft:exploration_map"
                | "minecraft:filtered"
                | "minecraft:discard"
        ) {
            // The trade data's modifiers: the same decoder and the same draws.
            let modifier = crate::village::trade_tables::data::decode_item_modifier(value)?;
            return Ok(Function {
                kind: FunctionKind::Item(ItemModifierRef(std::sync::Arc::new(modifier))),
                condition: None,
            });
        }
        let (kind, keys): (FunctionKind, &[&str]) = match type_of(object)? {
            "minecraft:set_count" => (
                FunctionKind::SetCount {
                    count: int_provider(object.get("count").ok_or("set_count without count")?)?,
                    add: bool_of(object.get("add")).unwrap_or(false),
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
                                    ComponentType::from_name_in_version(name)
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
            "minecraft:enchanted_count_increase" if self.lenient => (
                FunctionKind::EnchantedCountIncrease {
                    enchantment: registry_id(
                        "minecraft:enchantment",
                        string(object.get("enchantment"), "enchantment")?,
                    )?,
                    count: float_provider(object.get("count").ok_or("no count")?)?,
                    limit: opt_i32(object.get("limit"), 0)?,
                },
                &["enchantment", "count", "limit"],
            ),
            "minecraft:furnace_smelt" if self.lenient => (FunctionKind::FurnaceSmelt, &[]),
            "minecraft:set_potion" if self.lenient => (
                FunctionKind::SetPotion {
                    potion: registry_id("minecraft:potion", string(object.get("id"), "id")?)?,
                },
                &["id"],
            ),
            "minecraft:enchant_randomly" if self.lenient => (
                FunctionKind::EnchantRandomly {
                    options: match object.get("options") {
                        None => None,
                        Some(value) => Some(match id_set(value, "minecraft:enchantment")? {
                            IdSet::Tag(tag) => tag.ids.to_vec(),
                            IdSet::Ids(ids) => ids,
                        }),
                    },
                    only_compatible: bool_of(object.get("only_compatible")).unwrap_or(true),
                    additional_cost: bool_of(object.get("include_additional_cost_component"))
                        .unwrap_or(false),
                },
                &[
                    "options",
                    "only_compatible",
                    "include_additional_cost_component",
                ],
            ),
            "minecraft:set_ominous_bottle_amplifier" if self.lenient => (
                FunctionKind::SetOminousBottleAmplifier {
                    amplifier: int_provider(object.get("amplifier").ok_or("no amplifier")?)?,
                },
                &["amplifier"],
            ),
            "minecraft:set_damage" => (
                FunctionKind::SetDamage {
                    damage: float_provider(
                        object.get("damage").ok_or("set_damage without damage")?,
                    )?,
                    add: bool_of(object.get("add")).unwrap_or(false),
                },
                &["damage", "add"],
            ),
            "minecraft:set_name" => {
                let item_name = match object.get("target").and_then(Value::as_str) {
                    None | Some("custom_name") => false,
                    Some("item_name") => true,
                    Some(other) => return Err(format!("set_name target {other}")),
                };
                (
                    FunctionKind::SetName {
                        name: object.get("name").map(text_of).transpose()?,
                        item_name,
                        resolver: object
                            .get("entity")
                            .map(|value| entity_target(string(Some(value), "entity")?))
                            .transpose()?,
                    },
                    &["name", "target", "entity"],
                )
            }
            "minecraft:set_instrument" => {
                let options = match id_set(
                    object
                        .get("options")
                        .ok_or("set_instrument without options")?,
                    "minecraft:instrument",
                )? {
                    IdSet::Tag(tag) => tag.ids.to_vec(),
                    IdSet::Ids(ids) => ids,
                };
                (FunctionKind::SetInstrument { options }, &["options"])
            }
            "minecraft:set_enchantments" => {
                let mut enchantments = Vec::new();
                if let Some(map) = object.get("enchantments") {
                    for (name, level) in obj(map, "enchantments")? {
                        enchantments.push((
                            registry_id("minecraft:enchantment", name)?,
                            int_provider(level)?,
                        ));
                    }
                }
                (
                    FunctionKind::SetEnchantments {
                        enchantments,
                        add: bool_of(object.get("add")).unwrap_or(false),
                    },
                    &["enchantments", "add"],
                )
            }
            "minecraft:set_components" => {
                let patch = plank_items::ComponentPatch::decode(
                    &plank_items::ops::JsonOps,
                    object
                        .get("components")
                        .ok_or("set_components without components")?,
                )
                .map_err(|error| format!("components: {error}"))?;
                (FunctionKind::SetComponents(patch), &["components"])
            }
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

/// A text component given as a string or as `{"translate": key}` (what `set_name` uses).
fn text_of(value: &Value) -> Result<plank_items::components::text::Text> {
    use plank_items::components::text::Text;
    use plank_types::TextComponent;
    match value {
        Value::String(text) => Ok(Text::literal(text.clone())),
        Value::Object(object) => {
            check_keys(object, &["translate"], "text component")?;
            let key = string(object.get("translate"), "translate")?;
            Ok(Text::Component(TextComponent::translatable(
                key,
                Vec::new(),
            )))
        }
        other => Err(format!("unsupported text component {other}")),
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

/// A boolean field: JSON `true`/`false`, or a number that is non-zero (SNBT bytes decode as
/// numbers, so an inline modifier's `add:1b` reads as a boolean too).
fn bool_of(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(value) => Some(*value),
        Value::Number(number) => number.as_i64().map(|value| value != 0),
        _ => None,
    }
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
    // The content gate: a name only the other version has is unknown here.
    plank_data::registry::id_in_version(registry, name)
        .ok_or_else(|| format!("no {registry} entry {name}"))
}

/// The item named `name` when the running version knows it.
fn item_id(name: &str) -> Option<ItemId> {
    let id = plank_types::Identifier::parse(name).ok()?;
    let raw = plank_data::registry::id_in_version("minecraft:item", id.as_str())?;
    ItemId::from_raw(raw)
}

/// A holder set: `#tag`, one id, or a list of ids.
fn id_set(value: &Value, registry: &str) -> Result<IdSet> {
    let lookup = |name: &str| -> Result<u32> {
        if registry == "minecraft:block" {
            plank_data::blocks::block_in_version(name)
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

pub(crate) fn state_matchers(value: Option<&Value>) -> Result<BTreeMap<String, PropertyMatcher>> {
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

// =============================================================================================
// Enchantment conditions (M10 design D34)
// =============================================================================================
//
// Enchantment effects are gated by loot conditions evaluated against the enchanted-damage,
// item, location and entity contexts (`LootContextParamSets.ENCHANTED_*`). They are modelled
// apart from the block-table [`Condition`] (whose evaluator belongs to the block drops) and
// evaluated by `crate::enchant::condition`.

/// A loot condition of an enchantment effect's `requirements`.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectCondition {
    /// `any_of`.
    AnyOf(Vec<EffectCondition>),
    /// `all_of`.
    AllOf(Vec<EffectCondition>),
    /// `inverted`.
    Inverted(Box<EffectCondition>),
    /// `random_chance`: `nextFloat() < chance` (the context's random).
    RandomChance(EffectNumber),
    /// `match_tool`: the context's tool (the enchanted item).
    MatchTool(ItemMatcher),
    /// `entity_properties`: the predicate holds for the context's entity `entity`.
    EntityProperties {
        /// Which entity of the context.
        entity: EntityTarget,
        /// The predicate (an empty one holds for any present entity).
        predicate: Box<EntityPredicate>,
    },
    /// `damage_source_properties`.
    DamageSource(Box<DamageSourcePredicate>),
    /// `enchantment_active_check`: the location context's "was active" flag.
    EnchantmentActive(bool),
    /// `location_check` at the context's origin plus an offset.
    LocationCheck {
        /// Offset from the origin.
        offset: [i32; 3],
        /// The location predicate.
        predicate: LocationPredicate,
    },
    /// `weather_check`.
    WeatherCheck {
        /// Required raining state.
        raining: Option<bool>,
        /// Required thundering state.
        thundering: Option<bool>,
    },
}

/// A float number provider of an enchantment condition.
#[derive(Debug, Clone, PartialEq)]
pub enum EffectNumber {
    /// A loot float provider (constant, uniform).
    Loot(FloatProvider),
    /// `enchantment_level`: a level-based value at the context's enchantment level.
    EnchantmentLevel(crate::enchant::value::LevelBasedValue),
}

/// `LootContext.EntityTarget`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityTarget {
    /// `this`.
    This,
    /// `attacker` (the damage source's causing entity).
    Attacker,
    /// `direct_attacker` (the damage source's direct entity).
    DirectAttacker,
    /// `attacking_player`.
    AttackingPlayer,
}

/// `MinMaxBounds.Doubles`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DoubleBounds {
    /// Lower bound (inclusive).
    pub min: Option<f64>,
    /// Upper bound (inclusive).
    pub max: Option<f64>,
}

impl DoubleBounds {
    /// `matches(value)`.
    pub fn matches(&self, value: f64) -> bool {
        self.min.is_none_or(|min| min <= value) && self.max.is_none_or(|max| value <= max)
    }

    /// `matchesSqr(squared)`: the bounds compared with a squared length.
    pub fn matches_sqr(&self, squared: f64) -> bool {
        self.min.is_none_or(|min| min * min <= squared)
            && self.max.is_none_or(|max| squared <= max * max)
    }
}

/// `MinMaxBounds.Ints`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IntBounds {
    /// Lower bound (inclusive).
    pub min: Option<i32>,
    /// Upper bound (inclusive).
    pub max: Option<i32>,
}

impl IntBounds {
    /// `matches(value)`.
    pub fn matches(&self, value: i32) -> bool {
        self.min.is_none_or(|min| min <= value) && self.max.is_none_or(|max| value <= max)
    }
}

/// `EntityFlagsPredicate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct FlagsPredicate {
    /// `is_on_ground`.
    pub on_ground: Option<bool>,
    /// `is_on_fire`.
    pub on_fire: Option<bool>,
    /// `is_sneaking`.
    pub sneaking: Option<bool>,
    /// `is_sprinting`.
    pub sprinting: Option<bool>,
    /// `is_swimming`.
    pub swimming: Option<bool>,
    /// `is_flying`: fall flying, or a player's `abilities.flying`.
    pub flying: Option<bool>,
    /// `is_baby`.
    pub baby: Option<bool>,
    /// `is_in_water`.
    pub in_water: Option<bool>,
    /// `is_fall_flying`.
    pub fall_flying: Option<bool>,
}

/// `MovementPredicate` (the entity's known movement and fall distance).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MovementPredicate {
    /// `x`.
    pub x: DoubleBounds,
    /// `y`.
    pub y: DoubleBounds,
    /// `z`.
    pub z: DoubleBounds,
    /// `speed` (compared squared).
    pub speed: DoubleBounds,
    /// `horizontal_speed` (compared squared).
    pub horizontal_speed: DoubleBounds,
    /// `vertical_speed` (the absolute vertical motion).
    pub vertical_speed: DoubleBounds,
    /// `fall_distance`.
    pub fall_distance: DoubleBounds,
}

/// `LocationPredicate`: the parts enchantments use.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocationPredicate {
    /// `block`.
    pub block: Option<BlockMatcher>,
    /// `can_see_sky`.
    pub can_see_sky: Option<bool>,
}

/// The key names of `InputPredicate`, in the order of [`PlayerPredicate::input`].
const INPUT_KEYS: [&str; 7] = [
    "forward", "backward", "left", "right", "jump", "sneak", "sprint",
];

/// `PlayerPredicate`: experience level, food, game mode and input.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerPredicate {
    /// `level` (experience level).
    pub level: IntBounds,
    /// `food.level`.
    pub food_level: IntBounds,
    /// `food.saturation`.
    pub food_saturation: DoubleBounds,
    /// `gamemode`: any of these (any when absent).
    pub game_modes: Option<Vec<plank_types::GameMode>>,
    /// `input`: each key that must be held or not, in the order of `INPUT_KEYS`.
    pub input: [Option<bool>; 7],
}

/// `EntityPredicate` (26.x: a map of sub-predicates; every present one must hold).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EntityPredicate {
    /// `minecraft:entity_type`.
    pub entity_type: Option<IdSet>,
    /// `minecraft:flags`.
    pub flags: Option<FlagsPredicate>,
    /// `minecraft:movement`.
    pub movement: Option<MovementPredicate>,
    /// `minecraft:location`: at the entity's position.
    pub location: Option<LocationPredicate>,
    /// `minecraft:stepping_on`: at the block the entity stands on.
    pub stepping_on: Option<LocationPredicate>,
    /// `minecraft:movement_affected_by`: at the block below that affects its movement.
    pub movement_affected_by: Option<LocationPredicate>,
    /// `minecraft:periodic_tick`: `tickCount % n == 0`.
    pub periodic_tick: Option<i32>,
    /// `minecraft:vehicle`: the entity's vehicle matches.
    pub vehicle: Option<Box<EntityPredicate>>,
    /// `minecraft:equipment`: the stack in each named slot matches.
    pub equipment: Vec<(
        plank_items::components::equippable::EquipmentSlot,
        ItemMatcher,
    )>,
    /// `minecraft:type_specific/player`.
    pub player: Option<PlayerPredicate>,
    /// `minecraft:components` with `minecraft:sheep/color`: the wool's dye id (M11b WPS).
    pub sheep_color: Option<u8>,
    /// `minecraft:type_specific/sheep`'s `sheared` (M11b WPS).
    pub sheep_sheared: Option<bool>,
    /// `minecraft:type_specific/cube_mob`'s `size`: the inclusive `(min, max)` bounds (M11c1 CU).
    pub cube_size: Option<(Option<i32>, Option<i32>)>,
    /// `minecraft:components` with `minecraft:frog/variant`: the variant registry key
    /// (M11d FR: the magma cube's froglight loot).
    pub frog_variant: Option<String>,
    /// `minecraft:components` with `minecraft:chicken/variant`: the variant registry key
    /// (the chicken's egg loot).
    pub chicken_variant: Option<String>,
    /// `minecraft:components` with `minecraft:mooshroom/variant`: `red` or `brown`.
    pub mooshroom_variant: Option<String>,
    /// `minecraft:type_specific/fishing_hook`'s `in_open_water`.
    pub fishing_in_open_water: Option<bool>,
    /// `minecraft:type_specific/raider`: `(has_raid, is_captain)`, each defaulting to false.
    pub raider: Option<(bool, bool)>,
    /// A sub-predicate of a species or component the game does not simulate yet: the
    /// predicate never matches.
    pub unsupported: bool,
}

/// One `tags` entry of a damage source predicate (`TagPredicate`).
#[derive(Debug, Clone, PartialEq)]
pub struct DamageTagMatcher {
    /// The `minecraft:damage_type` tag.
    pub tag: IdSet,
    /// Whether the source must be in it.
    pub expected: bool,
}

/// `DamageSourcePredicate`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DamageSourcePredicate {
    /// Tag checks, all of which must hold.
    pub tags: Vec<DamageTagMatcher>,
    /// `direct_entity`.
    pub direct_entity: Option<EntityPredicate>,
    /// `source_entity`.
    pub source_entity: Option<EntityPredicate>,
    /// `is_direct`: the causing entity is the direct entity.
    pub is_direct: Option<bool>,
}

/// Decodes an enchantment effect's `requirements`.
pub fn decode_effect_condition(value: &Value) -> Result<EffectCondition> {
    let object = obj(value, "condition")?;
    let terms = |key: &str| -> Result<Vec<EffectCondition>> {
        arr(object.get(key).ok_or("missing terms")?, key)?
            .iter()
            .map(decode_effect_condition)
            .collect()
    };
    let (condition, keys): (EffectCondition, &[&str]) = match type_of(object)? {
        "minecraft:any_of" => (EffectCondition::AnyOf(terms("terms")?), &["terms"]),
        "minecraft:all_of" => (EffectCondition::AllOf(terms("terms")?), &["terms"]),
        "minecraft:inverted" => (
            EffectCondition::Inverted(Box::new(decode_effect_condition(
                object.get("term").ok_or("inverted without term")?,
            )?)),
            &["term"],
        ),
        "minecraft:random_chance" => (
            EffectCondition::RandomChance(effect_number(
                object.get("chance").ok_or("random_chance without chance")?,
            )?),
            &["chance"],
        ),
        "minecraft:match_tool" => (
            EffectCondition::MatchTool(match object.get("predicate") {
                Some(p) => item_matcher(p)?,
                None => ItemMatcher {
                    items: None,
                    enchantments: Vec::new(),
                },
            }),
            &["predicate"],
        ),
        "minecraft:entity_properties" => {
            let entity = match string(object.get("entity"), "entity")? {
                "this" => EntityTarget::This,
                "attacker" => EntityTarget::Attacker,
                "direct_attacker" => EntityTarget::DirectAttacker,
                "attacking_player" => EntityTarget::AttackingPlayer,
                other => return Err(format!("entity_properties of {other}")),
            };
            let predicate = Box::new(match object.get("predicate") {
                Some(p) => entity_predicate(p)?,
                None => EntityPredicate::default(),
            });
            (
                EffectCondition::EntityProperties { entity, predicate },
                &["entity", "predicate"],
            )
        }
        "minecraft:damage_source_properties" => (
            EffectCondition::DamageSource(Box::new(match object.get("predicate") {
                Some(p) => damage_source_predicate(p)?,
                None => DamageSourcePredicate::default(),
            })),
            &["predicate"],
        ),
        "minecraft:enchantment_active_check" => (
            EffectCondition::EnchantmentActive(
                bool_of(object.get("active")).ok_or("enchantment_active_check without active")?,
            ),
            &["active"],
        ),
        "minecraft:location_check" => (
            EffectCondition::LocationCheck {
                offset: [
                    opt_i32(object.get("offsetX"), 0)?,
                    opt_i32(object.get("offsetY"), 0)?,
                    opt_i32(object.get("offsetZ"), 0)?,
                ],
                predicate: match object.get("predicate") {
                    Some(p) => location_predicate(p)?,
                    None => LocationPredicate::default(),
                },
            },
            &["offsetX", "offsetY", "offsetZ", "predicate"],
        ),
        "minecraft:weather_check" => (
            EffectCondition::WeatherCheck {
                raining: bool_of(object.get("raining")),
                thundering: bool_of(object.get("thundering")),
            },
            &["raining", "thundering"],
        ),
        other => return Err(format!("unsupported enchantment condition {other}")),
    };
    let mut allowed = vec!["type"];
    allowed.extend_from_slice(keys);
    check_keys(object, &allowed, "condition")?;
    Ok(condition)
}

fn effect_number(value: &Value) -> Result<EffectNumber> {
    if let Some(object) = value.as_object()
        && object.get("type").and_then(Value::as_str) == Some("minecraft:enchantment_level")
    {
        check_keys(object, &["type", "amount"], "enchantment_level")?;
        return crate::enchant::value::LevelBasedValue::decode(
            object
                .get("amount")
                .ok_or("enchantment_level without amount")?,
        )
        .map(EffectNumber::EnchantmentLevel);
    }
    float_provider(value).map(EffectNumber::Loot)
}

fn double_bounds(value: Option<&Value>) -> Result<DoubleBounds> {
    match value {
        None => Ok(DoubleBounds::default()),
        Some(Value::Object(range)) => {
            check_keys(range, &["min", "max"], "bounds")?;
            let bound = |key: &str| -> Result<Option<f64>> {
                range
                    .get(key)
                    .map(|v| v.as_f64().ok_or_else(|| format!("bound {key}: {v}")))
                    .transpose()
            };
            Ok(DoubleBounds {
                min: bound("min")?,
                max: bound("max")?,
            })
        }
        Some(exact) => {
            let v = exact
                .as_f64()
                .ok_or_else(|| format!("expected bounds, got {exact}"))?;
            Ok(DoubleBounds {
                min: Some(v),
                max: Some(v),
            })
        }
    }
}

fn int_bounds(value: Option<&Value>) -> Result<IntBounds> {
    match value {
        None => Ok(IntBounds::default()),
        Some(Value::Object(range)) => {
            check_keys(range, &["min", "max"], "bounds")?;
            Ok(IntBounds {
                min: range.get("min").map(|v| opt_i32(Some(v), 0)).transpose()?,
                max: range.get("max").map(|v| opt_i32(Some(v), 0)).transpose()?,
            })
        }
        Some(exact) => {
            let v = opt_i32(Some(exact), 0)?;
            Ok(IntBounds {
                min: Some(v),
                max: Some(v),
            })
        }
    }
}

fn location_predicate(value: &Value) -> Result<LocationPredicate> {
    let object = obj(value, "location predicate")?;
    check_keys(object, &["block", "can_see_sky"], "location predicate")?;
    Ok(LocationPredicate {
        block: object.get("block").map(block_matcher).transpose()?,
        can_see_sky: bool_of(object.get("can_see_sky")),
    })
}

fn flags_predicate(value: &Value) -> Result<FlagsPredicate> {
    let object = obj(value, "flags")?;
    let keys = [
        "is_on_ground",
        "is_on_fire",
        "is_sneaking",
        "is_sprinting",
        "is_swimming",
        "is_flying",
        "is_baby",
        "is_in_water",
        "is_fall_flying",
    ];
    check_keys(object, &keys, "flags")?;
    let flag = |key: &str| bool_of(object.get(key));
    Ok(FlagsPredicate {
        on_ground: flag("is_on_ground"),
        on_fire: flag("is_on_fire"),
        sneaking: flag("is_sneaking"),
        sprinting: flag("is_sprinting"),
        swimming: flag("is_swimming"),
        flying: flag("is_flying"),
        baby: flag("is_baby"),
        in_water: flag("is_in_water"),
        fall_flying: flag("is_fall_flying"),
    })
}

fn movement_predicate(value: &Value) -> Result<MovementPredicate> {
    let object = obj(value, "movement")?;
    let keys = [
        "x",
        "y",
        "z",
        "speed",
        "horizontal_speed",
        "vertical_speed",
        "fall_distance",
    ];
    check_keys(object, &keys, "movement")?;
    Ok(MovementPredicate {
        x: double_bounds(object.get("x"))?,
        y: double_bounds(object.get("y"))?,
        z: double_bounds(object.get("z"))?,
        speed: double_bounds(object.get("speed"))?,
        horizontal_speed: double_bounds(object.get("horizontal_speed"))?,
        vertical_speed: double_bounds(object.get("vertical_speed"))?,
        fall_distance: double_bounds(object.get("fall_distance"))?,
    })
}

fn game_mode(name: &Value) -> Result<plank_types::GameMode> {
    match name.as_str() {
        Some("survival") => Ok(plank_types::GameMode::Survival),
        Some("creative") => Ok(plank_types::GameMode::Creative),
        Some("adventure") => Ok(plank_types::GameMode::Adventure),
        Some("spectator") => Ok(plank_types::GameMode::Spectator),
        _ => Err(format!("game mode {name}")),
    }
}

fn player_predicate(value: &Value) -> Result<PlayerPredicate> {
    let object = obj(value, "player predicate")?;
    check_keys(
        object,
        &["level", "food", "gamemode", "input"],
        "player predicate",
    )?;
    let mut input = [None; 7];
    if let Some(keys) = object.get("input") {
        let keys = obj(keys, "input")?;
        check_keys(keys, &INPUT_KEYS, "input")?;
        for (slot, key) in input.iter_mut().zip(INPUT_KEYS) {
            // An SNBT `true` arrives as a byte, which `bool_of` takes.
            let value = keys.get(key);
            *slot = bool_of(value);
            if value.is_some() && slot.is_none() {
                return Err(format!("input predicate: {key}"));
            }
        }
    }
    let (food_level, food_saturation) = match object.get("food") {
        None => (IntBounds::default(), DoubleBounds::default()),
        Some(food) => {
            let food = obj(food, "food")?;
            check_keys(food, &["level", "saturation"], "food")?;
            (
                int_bounds(food.get("level"))?,
                double_bounds(food.get("saturation"))?,
            )
        }
    };
    let game_modes = match object.get("gamemode") {
        None => None,
        Some(Value::Array(list)) => Some(list.iter().map(game_mode).collect::<Result<_>>()?),
        Some(single) => Some(vec![game_mode(single)?]),
    };
    Ok(PlayerPredicate {
        level: int_bounds(object.get("level"))?,
        food_level,
        food_saturation,
        game_modes,
        input,
    })
}

fn equipment_slot(name: &str) -> Result<plank_items::components::equippable::EquipmentSlot> {
    use plank_items::components::equippable::EquipmentSlot;
    Ok(match name {
        "mainhand" => EquipmentSlot::Mainhand,
        "offhand" => EquipmentSlot::Offhand,
        "head" => EquipmentSlot::Head,
        "chest" => EquipmentSlot::Chest,
        "legs" => EquipmentSlot::Legs,
        "feet" => EquipmentSlot::Feet,
        "body" => EquipmentSlot::Body,
        "saddle" => EquipmentSlot::Saddle,
        other => return Err(format!("equipment slot {other}")),
    })
}

fn entity_target(name: &str) -> Result<EntityTarget> {
    Ok(match name {
        "this" => EntityTarget::This,
        "attacker" | "killer" => EntityTarget::Attacker,
        "direct_attacker" | "direct_killer" => EntityTarget::DirectAttacker,
        "attacking_player" | "killer_player" => EntityTarget::AttackingPlayer,
        other => return Err(format!("entity_properties of {other}")),
    })
}

fn entity_predicate(value: &Value) -> Result<EntityPredicate> {
    entity_predicate_with(value, false)
}

/// [`entity_predicate`]; with `lenient`, a sub-predicate or component the game does not
/// simulate makes the predicate never match, without it the decode fails. A key that the
/// official codec of a sub-predicate does not read is ignored.
fn entity_predicate_with(value: &Value, lenient: bool) -> Result<EntityPredicate> {
    let object = obj(value, "entity predicate")?;
    let mut predicate = EntityPredicate::default();
    for (key, part) in object {
        match key.strip_prefix("minecraft:").unwrap_or(key) {
            "entity_type" => predicate.entity_type = Some(id_set(part, "minecraft:entity_type")?),
            "flags" => predicate.flags = Some(flags_predicate(part)?),
            "movement" => predicate.movement = Some(movement_predicate(part)?),
            "location" => predicate.location = Some(location_predicate(part)?),
            "stepping_on" => predicate.stepping_on = Some(location_predicate(part)?),
            "movement_affected_by" => {
                predicate.movement_affected_by = Some(location_predicate(part)?);
            }
            "periodic_tick" => predicate.periodic_tick = Some(opt_i32(Some(part), 1)?),
            "vehicle" => {
                predicate.vehicle = Some(Box::new(entity_predicate_with(part, lenient)?));
            }
            "equipment" => {
                for (slot, matcher) in obj(part, "equipment")? {
                    predicate
                        .equipment
                        .push((equipment_slot(slot)?, item_matcher(matcher)?));
                }
            }
            "type_specific/player" => predicate.player = Some(player_predicate(part)?),
            "type_specific/sheep" => {
                let object = obj(part, "sheep predicate")?;
                if let Some(sheared) = object.get("sheared") {
                    predicate.sheep_sheared = Some(
                        bool_of(Some(sheared))
                            .ok_or_else(|| "sheep predicate: sheared".to_owned())?,
                    );
                }
            }
            "type_specific/cube_mob" => {
                let object = obj(part, "cube mob predicate")?;
                if let Some(size) = object.get("size") {
                    let bound = |key: &str| {
                        size.get(key)
                            .and_then(Value::as_i64)
                            .and_then(|n| i32::try_from(n).ok())
                    };
                    predicate.cube_size =
                        Some(match size.as_i64().and_then(|n| i32::try_from(n).ok()) {
                            Some(exact) => (Some(exact), Some(exact)),
                            None => (bound("min"), bound("max")),
                        });
                }
            }
            "type_specific/fishing_hook" => {
                let object = obj(part, "fishing hook predicate")?;
                if let Some(open) = object.get("in_open_water") {
                    predicate.fishing_in_open_water = Some(
                        bool_of(Some(open))
                            .ok_or_else(|| "in_open_water: expected a boolean".to_owned())?,
                    );
                }
            }
            "type_specific/raider" => {
                predicate.raider = Some(raider_flags(part)?);
            }
            "components" => component_predicates(part, &mut predicate)?,
            _ if lenient => predicate.unsupported = true,
            other => return Err(format!("unsupported entity sub-predicate {other}")),
        }
    }
    if predicate.unsupported && !lenient {
        return Err("entity predicate the game cannot evaluate".to_owned());
    }
    Ok(predicate)
}

/// `minecraft:components` of an entity predicate: the variant and colour components the
/// game has facts for. Another component, or a value its codec does not know, leaves the
/// predicate unsupported.
fn component_predicates(part: &Value, predicate: &mut EntityPredicate) -> Result<()> {
    // An identifier without a namespace is a `minecraft:` one.
    let full = |id: &str| {
        if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        }
    };
    for (component, value) in obj(part, "components")? {
        let name = value.as_str().unwrap_or("");
        match full(component).as_str() {
            "minecraft:sheep/color" => {
                let color = plank_items::components::scalar::DyeColor::ALL
                    .iter()
                    .position(|color| color.name() == name)
                    .and_then(|id| u8::try_from(id).ok());
                match color {
                    Some(color) => predicate.sheep_color = Some(color),
                    None => predicate.unsupported = true,
                }
            }
            // The mooshroom's variant is an enum name, the two others registry ids.
            "minecraft:mooshroom/variant" if matches!(name, "red" | "brown") => {
                predicate.mooshroom_variant = Some(name.to_owned());
            }
            "minecraft:frog/variant" if is_climate_variant(&full(name)) => {
                predicate.frog_variant = Some(full(name));
            }
            "minecraft:chicken/variant" if is_climate_variant(&full(name)) => {
                predicate.chicken_variant = Some(full(name));
            }
            _ => predicate.unsupported = true,
        }
    }
    Ok(())
}

/// The entries of the built-in frog and chicken variant registries.
fn is_climate_variant(id: &str) -> bool {
    crate::entity::mob::species::CHICKEN_VARIANTS.contains(&id)
}

/// `minecraft:type_specific/raider`: `(has_raid, is_captain)` with their false defaults.
fn raider_flags(part: &Value) -> Result<(bool, bool)> {
    let object = obj(part, "raider predicate")?;
    let flag = |key: &str| -> Result<bool> {
        match object.get(key) {
            None => Ok(false),
            value => bool_of(value).ok_or_else(|| format!("raider predicate: {key}")),
        }
    };
    Ok((flag("has_raid")?, flag("is_captain")?))
}

fn damage_tag_matcher(entry: &Value) -> Result<DamageTagMatcher> {
    let entry = obj(entry, "tag predicate")?;
    check_keys(entry, &["id", "expected"], "tag predicate")?;
    let id = string(entry.get("id"), "id")?;
    let name = id.strip_prefix('#').unwrap_or(id);
    Ok(DamageTagMatcher {
        tag: registry_tag("minecraft:damage_type", name)
            .map(IdSet::Tag)
            .ok_or_else(|| format!("no damage type tag #{name}"))?,
        expected: bool_of(entry.get("expected")).ok_or("tag predicate without expected")?,
    })
}

fn damage_source_predicate(value: &Value) -> Result<DamageSourcePredicate> {
    damage_source_predicate_with(value, false)
}

fn damage_source_predicate_with(value: &Value, lenient: bool) -> Result<DamageSourcePredicate> {
    let object = obj(value, "damage source predicate")?;
    check_keys(
        object,
        &["tags", "direct_entity", "source_entity", "is_direct"],
        "damage source predicate",
    )?;
    let tags = match object.get("tags") {
        None => Vec::new(),
        Some(list) => arr(list, "tags")?
            .iter()
            .map(damage_tag_matcher)
            .collect::<Result<_>>()?,
    };
    Ok(DamageSourcePredicate {
        tags,
        direct_entity: object
            .get("direct_entity")
            .map(|p| entity_predicate_with(p, lenient))
            .transpose()?,
        source_entity: object
            .get("source_entity")
            .map(|p| entity_predicate_with(p, lenient))
            .transpose()?,
        is_direct: bool_of(object.get("is_direct")),
    })
}

/// Decodes a holder set of `registry` (`#tag`, one id or a list).
pub fn decode_id_set(value: &Value, registry: &str) -> Result<IdSet> {
    id_set(value, registry)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `PlayerPredicate.input`: the named keys must be held or not, the others are free.
    #[test]
    fn a_player_predicate_reads_the_input_keys() {
        let value = serde_json::json!({"input": {"forward": true, "sneak": 0}});
        let predicate = player_predicate(&value).unwrap();
        let wanted = [Some(true), None, None, None, None, Some(false), None];
        assert_eq!(predicate.input, wanted);
        assert!(player_predicate(&serde_json::json!({"input": {"fly": true}})).is_err());
    }

    /// An inline predicate of a command writes booleans as SNBT bytes.
    #[test]
    fn sheep_and_raider_flags_read_command_booleans() {
        let sheep = |sheared: Value| {
            entity_predicate(&serde_json::json!({"type_specific/sheep": {"sheared": sheared}}))
                .map(|predicate| predicate.sheep_sheared)
        };
        assert_eq!(sheep(serde_json::json!(1)), Ok(Some(true)));
        assert_eq!(sheep(serde_json::json!(0)), Ok(Some(false)));
        assert_eq!(sheep(serde_json::json!(false)), Ok(Some(false)));
        assert!(sheep(serde_json::json!("yes")).is_err());
        let raider = |part: Value| raider_flags(&part);
        assert_eq!(
            raider(serde_json::json!({"has_raid": 1, "is_captain": 0})),
            Ok((true, false))
        );
        assert_eq!(
            raider(serde_json::json!({"is_captain": true})),
            Ok((false, true))
        );
        assert!(raider(serde_json::json!({"has_raid": "yes"})).is_err());
    }

    #[test]
    fn standalone_functions_decode_like_table_modifiers() {
        let value = serde_json::json!({
            "type": "minecraft:set_count",
            "count": {"type": "minecraft:uniform", "min": 1, "max": 3},
            "add": 1,
        });
        let function = decode_function(&value).unwrap();
        assert!(matches!(
            function.kind,
            FunctionKind::SetCount { add: true, .. }
        ));
        assert!(decode_function(&serde_json::json!({"type": "minecraft:nope"})).is_err());
    }
}
