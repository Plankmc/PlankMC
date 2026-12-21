//! The trade table data (M11e TR): the registered trade sets and their entries.
//!
//! 26.3 makes trades data-driven. The 391 default `minecraft:villager_trade` entries, their 68
//! `minecraft:trade_set` pools and the `minecraft:villager_trade` tags are embedded from the
//! 26.3 data pack (`VANILLA`) and decoded once. A `Trade` is the template of one offer:
//! its costs, the result and the modifiers applied to it. A [`TradeSet`] is a pool with the
//! number of offers to generate, the random sequence it draws from and whether duplicates are
//! allowed (never, in the shipped data).
//!
//! `TagSet` resolves a holder set (`#tag`, one id or a list) against the registry tags Plank
//! already ships (`plank_data::tags`) or, for `minecraft:villager_trade`, the embedded tag map.
//! `minecraft:structure` tags are not shipped, so a structure set resolves to nothing: the
//! exploration-map function is a hook (see `super::functions`).

use std::collections::HashMap;
use std::sync::OnceLock;

use plank_items::ComponentPatch;
use plank_items::codec::Codec;
use plank_items::ops::JsonOps;
use plank_items::{ItemId, ItemStackTemplate};
use serde_json::{Map, Value};

use super::int_provider::{ContextFloatProvider, ContextIntProvider, check_keys};

/// The embedded 26.3 data: `{tags, trade_sets, trades}`.
const VANILLA: &str = include_str!("vanilla_trades.json");

/// A registry whose tags a holder set may name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagRegistry {
    /// `minecraft:enchantment` (shipped by `plank_data`).
    Enchantment,
    /// `minecraft:item` (shipped by `plank_data`).
    Item,
    /// `minecraft:potion` (shipped by `plank_data`).
    Potion,
    /// `minecraft:villager_type` (shipped by `plank_data`).
    VillagerType,
    /// `minecraft:villager_trade` (embedded with the trade data).
    VillagerTrade,
    /// `minecraft:structure` (not shipped: resolves to nothing).
    Structure,
}

impl TagRegistry {
    /// The registry identifier.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Enchantment => "minecraft:enchantment",
            Self::Item => "minecraft:item",
            Self::Potion => "minecraft:potion",
            Self::VillagerType => "minecraft:villager_type",
            Self::VillagerTrade => "minecraft:villager_trade",
            Self::Structure => "minecraft:structure",
        }
    }
}

/// A holder set value: a tag name (without `#`) or explicit entries in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagSetValue {
    /// `#tag`.
    Tag(String),
    /// One id or a list of ids.
    Entries(Vec<String>),
}

/// A holder set of `registry`: the contents keep the source order (tag file order for a tag).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagSet {
    /// The registry the entries belong to.
    pub registry: TagRegistry,
    /// The tag or entries.
    pub value: TagSetValue,
}

impl TagSet {
    /// Decodes `"#tag"`, `"id"` or `["id", ...]`.
    pub fn decode(value: &Value, registry: TagRegistry) -> Result<Self, String> {
        match value {
            Value::String(name) => Ok(Self {
                registry,
                value: match name.strip_prefix('#') {
                    Some(tag) => TagSetValue::Tag(tag.to_owned()),
                    None => TagSetValue::Entries(vec![name.clone()]),
                },
            }),
            Value::Array(list) => Ok(Self {
                registry,
                value: TagSetValue::Entries(
                    list.iter()
                        .map(|entry| {
                            entry.as_str().map(str::to_owned).ok_or_else(|| {
                                format!("a holder set entry is not a string: {entry}")
                            })
                        })
                        .collect::<Result<_, _>>()?,
                ),
            }),
            other => Err(format!("expected a holder set, got {other}")),
        }
    }

    /// The contents in source order (an unknown tag is empty).
    pub fn names(&self) -> Vec<&str> {
        self.names_in(trade_data())
    }

    /// [`Self::names`] resolving `minecraft:villager_trade` tags against `data` (the tables
    /// the caller is generating from).
    pub fn names_in<'a>(&'a self, data: &'a TradeData) -> Vec<&'a str> {
        match &self.value {
            TagSetValue::Entries(entries) => entries.iter().map(String::as_str).collect(),
            TagSetValue::Tag(tag) => match self.registry {
                TagRegistry::VillagerTrade => data.tag_contents(tag),
                TagRegistry::Structure => {
                    let version = plank_data::game_data::current();
                    plank_data::tags::structure_tag(version, tag).map_or_default(|found| {
                        found
                            .ids
                            .iter()
                            .filter_map(|id| {
                                plank_data::worldgen::current_tables()
                                    .structures
                                    .get(usize::try_from(*id).ok()?)
                                    .map(|(name, _)| *name)
                            })
                            .collect()
                    })
                }
                registry => {
                    // The running version's tag, in canonical ids: 26.3 mode draws from
                    // 26.3's pool, as the oracle did.
                    let version = plank_data::game_data::current();
                    plank_data::tags::canonical_tag_ids(version, registry.name(), tag)
                        .map_or_default(|ids| {
                            ids.iter()
                                .filter_map(|id| {
                                    plank_items::registry::entry_of(registry.name(), *id)
                                })
                                .collect()
                        })
                }
            },
        }
    }

    /// Whether `name` is one of the contents.
    pub fn contains(&self, name: &str) -> bool {
        self.names().contains(&name)
    }
}

/// One `villager_trade` entry: the template of one offer.
#[derive(Debug, Clone)]
pub struct Trade {
    /// The first cost.
    pub wants: TradeCost,
    /// The second cost, if any.
    pub additional_wants: Option<TradeCost>,
    /// The result.
    pub gives: ItemStackTemplate,
    /// `max_uses`, default 4.
    pub max_uses: ContextIntProvider,
    /// `xp`, default 1.
    pub xp: ContextIntProvider,
    /// `reputation_discount`, default 0.
    pub reputation_discount: ContextFloatProvider,
    /// `merchant_predicate`: when present and false, no offer.
    pub merchant_predicate: Option<MerchantPredicate>,
    /// `given_item_modifier`, in order.
    pub modifiers: Vec<ItemModifier>,
    /// `double_trade_price_enchantments`: doubles the added cost when the result
    /// carries one of these enchantments.
    pub double_trade_price_enchantments: Option<TagSet>,
}

/// One `wants`/`additional_wants`: an item, a count provider and exact components.
#[derive(Debug, Clone)]
pub struct TradeCost {
    /// The item.
    pub item: ItemId,
    /// `count`, default exactly 1.
    pub count: ContextIntProvider,
    /// `components`: the exact predicate, as a patch with added entries only.
    pub components: ComponentPatch,
}

/// The merchant predicate of a trade: an entity predicate that (in the shipped data) only
/// tests the villager's variant.
#[derive(Debug, Clone, Default)]
pub struct MerchantPredicate {
    /// `minecraft:predicates/minecraft:villager/variant`: the accepted villager types.
    pub villager_types: Option<TagSet>,
}

impl MerchantPredicate {
    /// Whether the predicate holds for a villager of type `villager_type`.
    pub fn matches(&self, villager_type: &str) -> bool {
        self.villager_types
            .as_ref()
            .is_none_or(|types| types.contains(villager_type))
    }
}

/// One loot function of `given_item_modifier`.
#[derive(Debug, Clone)]
pub enum ItemModifier {
    /// `minecraft:enchant_randomly`.
    EnchantRandomly {
        /// `options`: the enchantment pool (every enchantment when absent).
        options: Option<TagSet>,
        /// `only_compatible`, default true.
        only_compatible: bool,
        /// `include_additional_cost_component`, default false.
        include_additional_cost_component: bool,
    },
    /// `minecraft:enchant_with_levels`.
    EnchantWithLevels {
        /// `levels`.
        levels: ContextIntProvider,
        /// `options`.
        options: Option<TagSet>,
        /// `include_additional_cost_component`, default false.
        include_additional_cost_component: bool,
    },
    /// `minecraft:exploration_map`: the structure search and the map, made by the app's
    /// [`crate::exploration::ExplorationMaps`] seam.
    ExplorationMap {
        /// `destination`: the structure pool.
        destination: TagSet,
        /// `decoration`, default the woodland mansion.
        decoration: Option<String>,
        /// `zoom`, default 2.
        zoom: i8,
        /// `search_radius`, default 50.
        search_radius: i32,
        /// `skip_existing_chunks`, default true.
        skip_existing_chunks: bool,
    },
    /// `minecraft:filtered`.
    Filtered {
        /// `item_filter`.
        filter: ItemFilter,
        /// `on_pass`.
        on_pass: Option<Box<Self>>,
        /// `on_fail`.
        on_fail: Option<Box<Self>>,
    },
    /// `minecraft:set_potion`.
    SetPotion {
        /// The potion id.
        potion: String,
    },
    /// `minecraft:set_random_dyes`.
    SetRandomDyes {
        /// `number_of_dyes`.
        number_of_dyes: ContextIntProvider,
    },
    /// `minecraft:set_random_potion`.
    SetRandomPotion {
        /// `options`: the potion pool (every potion when absent).
        options: Option<TagSet>,
    },
    /// `minecraft:set_stew_effect`.
    SetStewEffect {
        /// `effects`: the effect and its duration provider.
        effects: Vec<(String, ContextIntProvider)>,
    },
    /// `minecraft:discard`: the offer is dropped (`on_fail` of a filtered trade).
    Discard,
}

/// An `ItemPredicate`: items, count bounds and component matchers.
#[derive(Debug, Clone, Default)]
pub struct ItemFilter {
    /// `items`.
    pub items: Option<TagSet>,
    /// `count`.
    pub count: IntBounds,
    /// `components`: exact component values.
    pub exact: ComponentPatch,
    /// `predicates`: component predicates.
    pub predicates: Vec<ComponentPredicate>,
}

/// One entry of a `predicates` map.
#[derive(Debug, Clone)]
pub enum ComponentPredicate {
    /// `minecraft:enchantments`: each enchantment predicate must be contained.
    Enchantments(Vec<EnchantmentPredicate>),
    /// `minecraft:stored_enchantments`.
    StoredEnchantments(Vec<EnchantmentPredicate>),
    /// Any other component type: the component must be present.
    Present(plank_items::ComponentType),
}

/// One `EnchantmentPredicate`: `enchantments` and/or a level range.
#[derive(Debug, Clone, Default)]
pub struct EnchantmentPredicate {
    /// `enchantments`: the enchantment set.
    pub enchantments: Option<TagSet>,
    /// `levels`.
    pub levels: IntBounds,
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
    /// Whether `value` is inside.
    pub fn matches(self, value: i32) -> bool {
        self.min.is_none_or(|min| min <= value) && self.max.is_none_or(|max| value <= max)
    }

    /// Whether any bound is set (`ANY` otherwise).
    pub const fn is_any(self) -> bool {
        self.min.is_none() && self.max.is_none()
    }
}

/// One `trade_set` pool.
#[derive(Debug, Clone)]
pub struct TradeSet {
    /// `amount`: how many offers to generate.
    pub amount: ContextIntProvider,
    /// `trades`: the pool.
    pub trades: TagSet,
    /// `allow_duplicates`, default false.
    pub allow_duplicates: bool,
    /// `random_sequence`: the keyed random the generation draws from.
    pub random_sequence: Option<String>,
}

/// The decoded trade data.
#[derive(Debug, Default)]
pub struct TradeData {
    trades: HashMap<String, Trade>,
    sets: HashMap<String, TradeSet>,
    tags: HashMap<String, Vec<String>>,
}

impl TradeData {
    /// The trade `id` (`minecraft:armorer/1/emerald_iron_boots`).
    pub fn trade(&self, id: &str) -> Option<&Trade> {
        self.trades.get(id)
    }

    /// The trade set `id` (`minecraft:armorer/level_1`).
    pub fn trade_set(&self, id: &str) -> Option<&TradeSet> {
        self.sets.get(id)
    }

    /// The number of trades.
    pub fn trades(&self) -> usize {
        self.trades.len()
    }

    /// The number of trade sets.
    pub fn sets(&self) -> usize {
        self.sets.len()
    }

    /// The `minecraft:villager_trade` tag `tag`, nested tags expanded in file order.
    pub fn tag_contents(&self, tag: &str) -> Vec<&str> {
        fn walk<'a>(
            data: &'a TradeData,
            tag: &str,
            out: &mut Vec<&'a str>,
            stack: &mut Vec<String>,
        ) {
            if stack.iter().any(|seen| seen == tag) {
                return;
            }
            let Some(values) = data.tags.get(tag) else {
                return;
            };
            stack.push(tag.to_owned());
            for value in values {
                match value.strip_prefix('#') {
                    Some(child) => walk(data, child, out, stack),
                    None => out.push(value),
                }
            }
            stack.pop();
        }
        let mut out = Vec::new();
        walk(self, tag, &mut out, &mut Vec::new());
        out
    }

    /// The trade set of a profession at a level (`minecraft:<profession>/level_<n>`), `None`
    /// for `none` and `nitwit` (which have no trades).
    pub fn profession_trade_set(&self, profession: &str, level: i32) -> Option<&str> {
        let path = profession.strip_prefix("minecraft:").unwrap_or(profession);
        let id = format!("minecraft:{path}/level_{level}");
        self.sets.get_key_value(&id).map(|(key, _)| key.as_str())
    }

    /// The wandering trader's trade sets, in generation order (`buying`, `uncommon`,
    /// `common`).
    pub fn wandering_trader_trade_sets(&self) -> [&str; 3] {
        [
            "minecraft:wandering_trader/buying",
            "minecraft:wandering_trader/uncommon",
            "minecraft:wandering_trader/common",
        ]
    }
}

/// The shipped trade data, decoded on first use.
///
/// # Panics
///
/// When the embedded data does not decode: the data and the decoder disagree, which the tests
/// catch first.
pub fn trade_data() -> &'static TradeData {
    // One cache per version: the 26.4 registrations patch the embedded 26.3 document.
    static DATA: [OnceLock<TradeData>; 2] = [OnceLock::new(), OnceLock::new()];
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let index = usize::from(plank_data::game_data::current() == plank_data::GameVersion::V26_4);
    let version = if index == 1 {
        plank_data::GameVersion::V26_4
    } else {
        plank_data::GameVersion::V26_3
    };
    DATA[index].get_or_init(|| {
        plank_data::game_data::with_version(version, || {
            let mut data = decode(VANILLA).unwrap_or_else(|error| panic!("trade data: {error}"));
            if index == 1 {
                patch_26_4(&mut data);
            }
            data
        })
    })
}

/// The 26.4 registrations on top of the embedded 26.3 data: the farmer's cake costs one
/// emerald, the weaponsmith's iron sword has three uses, and the wandering trader gains the
/// icicle and ice crystal trades (one emerald for two icicles, two for an ice crystal) at
/// their 26.4 tag positions (the icicle after the sulfur spike, the ice crystal last).
fn patch_26_4(data: &mut TradeData) {
    if let Some(cake) = data.trades.get_mut("minecraft:farmer/4/emerald_cake") {
        cake.wants.count = ContextIntProvider::exactly(1);
    }
    if let Some(sword) = data
        .trades
        .get_mut("minecraft:weaponsmith/1/emerald_enchanted_iron_sword")
    {
        sword.max_uses = ContextIntProvider::exactly(3);
    }
    for (name, trade) in [
        (
            "minecraft:wandering_trader/emerald_icicle",
            serde_json::json!({
                "wants": {"id": "minecraft:emerald"},
                "gives": {"id": "minecraft:icicle", "count": 2},
                "max_uses": 5,
                "reputation_discount": 0.05
            }),
        ),
        (
            "minecraft:wandering_trader/emerald_ice_crystal",
            serde_json::json!({
                "wants": {"id": "minecraft:emerald", "count": 2},
                "gives": {"id": "minecraft:ice_crystal"},
                "max_uses": 5,
                "reputation_discount": 0.05
            }),
        ),
    ] {
        let trade = decode_trade(&trade).unwrap_or_else(|error| panic!("trade {name}: {error}"));
        data.trades.insert(name.to_owned(), trade);
    }
    let tag = data
        .tags
        .get_mut("minecraft:wandering_trader/common")
        .unwrap_or_else(|| panic!("no wandering trader common tag"));
    let index = tag
        .iter()
        .position(|entry| entry == "minecraft:wandering_trader/emerald_sulfur_spike")
        .unwrap_or_else(|| panic!("no sulfur spike trade in the wandering trader common tag"));
    tag.insert(
        index + 1,
        "minecraft:wandering_trader/emerald_icicle".to_owned(),
    );
    tag.push("minecraft:wandering_trader/emerald_ice_crystal".to_owned());
}

/// Decodes the embedded document.
pub fn decode(json: &str) -> Result<TradeData, String> {
    let document: Value = serde_json::from_str(json).map_err(|error| error.to_string())?;
    let document = document
        .as_object()
        .ok_or("the trade data is not an object")?;
    let mut data = TradeData::default();
    let tags = document
        .get("tags")
        .and_then(Value::as_object)
        .ok_or("no tags")?;
    for (name, values) in tags {
        let values = values
            .as_array()
            .ok_or_else(|| format!("tag {name} is not a list"))?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("tag {name} has a non-string value"))
            })
            .collect::<Result<_, _>>()?;
        data.tags.insert(name.clone(), values);
    }
    let sets = document
        .get("trade_sets")
        .and_then(Value::as_object)
        .ok_or("no trade sets")?;
    for (name, value) in sets {
        let set = decode_trade_set(value).map_err(|error| format!("trade set {name}: {error}"))?;
        data.sets.insert(name.clone(), set);
    }
    let trades = document
        .get("trades")
        .and_then(Value::as_object)
        .ok_or("no trades")?;
    for (name, value) in trades {
        let trade = decode_trade(value).map_err(|error| format!("trade {name}: {error}"))?;
        data.trades.insert(name.clone(), trade);
    }
    Ok(data)
}

/// Decodes one version's trades from the tables installed from its server jar: the
/// installed trade and trade set entries, with the resolved `minecraft:villager_trade`
/// tags of the same version, assembled into the document [`decode`] reads. The tags come
/// already resolved from the tag store, so no tag is resolved a second way here. Fails
/// when the tables or the tags are not installed, or an entry does not parse or decode.
pub fn decode_installed(version: plank_data::GameVersion) -> Result<TradeData, String> {
    let tables = plank_data::trades::installed_trades(version).ok_or_else(|| {
        format!(
            "the villager trade tables of {} are not installed",
            version.name()
        )
    })?;
    let registry = plank_data::tags::installed_tags(version)
        .and_then(|tags| {
            tags.other
                .iter()
                .find(|registry| registry.registry == "minecraft:villager_trade")
        })
        .ok_or_else(|| {
            format!(
                "the villager_trade tags of {} are not installed",
                version.name()
            )
        })?;
    plank_data::game_data::with_version(version, || {
        let entries = |table: &'static [(&'static str, &'static str)], what: &str| {
            let mut object = Map::new();
            for (id, json) in table {
                let value: Value =
                    serde_json::from_str(json).map_err(|error| format!("{what} {id}: {error}"))?;
                object.insert((*id).to_owned(), value);
            }
            Ok::<_, String>(Value::Object(object))
        };
        let mut tags = Map::new();
        for tag in registry.tags {
            let values = tag
                .entries
                .iter()
                .map(|entry| Value::String((*entry).to_owned()))
                .collect();
            tags.insert(tag.name.to_owned(), Value::Array(values));
        }
        let mut document = Map::new();
        document.insert("tags".to_owned(), Value::Object(tags));
        document.insert(
            "trade_sets".to_owned(),
            entries(tables.trade_sets, "trade set")?,
        );
        document.insert("trades".to_owned(), entries(tables.trades, "trade")?);
        decode(&Value::Object(document).to_string())
    })
}

fn decode_trade_set(value: &Value) -> Result<TradeSet, String> {
    let object = as_object(value, "trade set")?;
    check_keys(
        object,
        &["amount", "trades", "allow_duplicates", "random_sequence"],
    )?;
    Ok(TradeSet {
        amount: ContextIntProvider::decode(object.get("amount").ok_or("no amount")?)?,
        trades: TagSet::decode(
            object.get("trades").ok_or("no trades")?,
            TagRegistry::VillagerTrade,
        )?,
        allow_duplicates: match object.get("allow_duplicates") {
            None => false,
            Some(value) => value.as_bool().ok_or("allow_duplicates is not a bool")?,
        },
        random_sequence: match object.get("random_sequence") {
            None => None,
            Some(value) => Some(
                value
                    .as_str()
                    .ok_or("random_sequence is not a string")?
                    .to_owned(),
            ),
        },
    })
}

fn decode_trade(value: &Value) -> Result<Trade, String> {
    let object = as_object(value, "trade")?;
    check_keys(
        object,
        &[
            "wants",
            "additional_wants",
            "gives",
            "max_uses",
            "xp",
            "reputation_discount",
            "merchant_predicate",
            "given_item_modifier",
            "double_trade_price_enchantments",
        ],
    )?;
    let modifiers = match object.get("given_item_modifier") {
        None => Vec::new(),
        Some(Value::Array(list)) => list.iter().map(decode_modifier).collect::<Result<_, _>>()?,
        Some(one) => vec![decode_modifier(one)?],
    };
    Ok(Trade {
        wants: decode_trade_cost(object.get("wants").ok_or("no wants")?)?,
        additional_wants: object
            .get("additional_wants")
            .map(decode_trade_cost)
            .transpose()?,
        gives: ItemStackTemplate::decode(&JsonOps, object.get("gives").ok_or("no gives")?)
            .map_err(|error| format!("gives: {error}"))?,
        max_uses: match object.get("max_uses") {
            None => ContextIntProvider::exactly(4),
            Some(value) => ContextIntProvider::decode(value)?,
        },
        xp: match object.get("xp") {
            None => ContextIntProvider::exactly(1),
            Some(value) => ContextIntProvider::decode(value)?,
        },
        reputation_discount: match object.get("reputation_discount") {
            None => ContextFloatProvider::Constant(0.0),
            Some(value) => ContextFloatProvider::decode(value)?,
        },
        merchant_predicate: object
            .get("merchant_predicate")
            .map(decode_merchant_predicate)
            .transpose()?,
        modifiers,
        double_trade_price_enchantments: object
            .get("double_trade_price_enchantments")
            .map(|value| TagSet::decode(value, TagRegistry::Enchantment))
            .transpose()?,
    })
}

fn decode_trade_cost(value: &Value) -> Result<TradeCost, String> {
    let object = as_object(value, "trade cost")?;
    check_keys(object, &["id", "count", "components"])?;
    let id = string(object.get("id"), "id")?;
    let item = ItemId::from_name(id).ok_or_else(|| format!("unknown item {id}"))?;
    let components = match object.get("components") {
        None => ComponentPatch::EMPTY,
        Some(value) => {
            let patch = ComponentPatch::decode(&JsonOps, value)
                .map_err(|error| format!("components: {error}"))?;
            if patch.removed().next().is_some() {
                return Err("a trade cost component cannot be removed".to_owned());
            }
            patch
        }
    };
    Ok(TradeCost {
        item,
        count: match object.get("count") {
            None => ContextIntProvider::exactly(1),
            Some(value) => ContextIntProvider::decode(value)?,
        },
        components,
    })
}

fn decode_merchant_predicate(value: &Value) -> Result<MerchantPredicate, String> {
    let object = as_object(value, "merchant predicate")?;
    check_keys(object, &["type", "entity", "predicate"])?;
    if string(object.get("type"), "type")? != "minecraft:entity_properties" {
        return Err("the merchant predicate is not entity_properties".to_owned());
    }
    if string(object.get("entity"), "entity")? != "this" {
        return Err("the merchant predicate does not target this".to_owned());
    }
    let mut out = MerchantPredicate::default();
    if let Some(predicate) = object.get("predicate") {
        let predicate = as_object(predicate, "predicate")?;
        check_keys(predicate, &["minecraft:predicates"])?;
        if let Some(parts) = predicate.get("minecraft:predicates") {
            let parts = as_object(parts, "predicates")?;
            for (name, value) in parts {
                match name.as_str() {
                    "minecraft:villager/variant" => {
                        out.villager_types =
                            Some(TagSet::decode(value, TagRegistry::VillagerType)?);
                    }
                    other => return Err(format!("unsupported entity sub-predicate {other}")),
                }
            }
        }
    }
    Ok(out)
}

pub(crate) fn decode_item_modifier(value: &Value) -> Result<ItemModifier, String> {
    decode_modifier(value)
}

#[allow(
    clippy::too_many_lines,
    reason = "one arm per modifier type, as the vanilla registry"
)]
fn decode_modifier(value: &Value) -> Result<ItemModifier, String> {
    let object = as_object(value, "item modifier")?;
    let kind = string(object.get("type"), "type")?;
    let flag = |key: &str| -> Result<bool, String> {
        match object.get(key) {
            None => Ok(false),
            Some(value) => value
                .as_bool()
                .ok_or_else(|| format!("{key} is not a bool")),
        }
    };
    Ok(match kind {
        "minecraft:enchant_randomly" => {
            check_keys(
                object,
                &[
                    "type",
                    "options",
                    "only_compatible",
                    "include_additional_cost_component",
                ],
            )?;
            ItemModifier::EnchantRandomly {
                options: object
                    .get("options")
                    .map(|value| TagSet::decode(value, TagRegistry::Enchantment))
                    .transpose()?,
                only_compatible: match object.get("only_compatible") {
                    None => true,
                    Some(value) => value.as_bool().ok_or("only_compatible is not a bool")?,
                },
                include_additional_cost_component: flag("include_additional_cost_component")?,
            }
        }
        "minecraft:enchant_with_levels" => {
            check_keys(
                object,
                &[
                    "type",
                    "levels",
                    "options",
                    "include_additional_cost_component",
                ],
            )?;
            ItemModifier::EnchantWithLevels {
                levels: ContextIntProvider::decode(object.get("levels").ok_or("no levels")?)?,
                options: object
                    .get("options")
                    .map(|value| TagSet::decode(value, TagRegistry::Enchantment))
                    .transpose()?,
                include_additional_cost_component: flag("include_additional_cost_component")?,
            }
        }
        "minecraft:exploration_map" => {
            check_keys(
                object,
                &[
                    "type",
                    "destination",
                    "decoration",
                    "zoom",
                    "search_radius",
                    "skip_existing_chunks",
                ],
            )?;
            ItemModifier::ExplorationMap {
                destination: TagSet::decode(
                    object.get("destination").ok_or("no destination")?,
                    TagRegistry::Structure,
                )?,
                decoration: object
                    .get("decoration")
                    .map(|value| {
                        value
                            .as_str()
                            .map(str::to_owned)
                            .ok_or("decoration is not a string")
                    })
                    .transpose()?,
                zoom: match object.get("zoom") {
                    None => 2,
                    Some(value) => value
                        .as_i64()
                        .and_then(|n| i8::try_from(n).ok())
                        .ok_or("zoom is not a byte")?,
                },
                search_radius: match object.get("search_radius") {
                    None => 50,
                    Some(value) => value
                        .as_i64()
                        .and_then(|n| i32::try_from(n).ok())
                        .ok_or("search_radius is not an int")?,
                },
                skip_existing_chunks: match object.get("skip_existing_chunks") {
                    None => true,
                    Some(value) => value
                        .as_bool()
                        .ok_or("skip_existing_chunks is not a bool")?,
                },
            }
        }
        "minecraft:filtered" => {
            check_keys(object, &["type", "item_filter", "on_pass", "on_fail"])?;
            ItemModifier::Filtered {
                filter: decode_item_filter(object.get("item_filter").ok_or("no item_filter")?)?,
                on_pass: object
                    .get("on_pass")
                    .map(|value| decode_modifier(value).map(Box::new))
                    .transpose()?,
                on_fail: object
                    .get("on_fail")
                    .map(|value| decode_modifier(value).map(Box::new))
                    .transpose()?,
            }
        }
        "minecraft:set_potion" => {
            check_keys(object, &["type", "id"])?;
            ItemModifier::SetPotion {
                potion: string(object.get("id"), "id")?.to_owned(),
            }
        }
        "minecraft:set_random_dyes" => {
            check_keys(object, &["type", "number_of_dyes"])?;
            ItemModifier::SetRandomDyes {
                number_of_dyes: ContextIntProvider::decode(
                    object.get("number_of_dyes").ok_or("no number_of_dyes")?,
                )?,
            }
        }
        "minecraft:set_random_potion" => {
            check_keys(object, &["type", "options"])?;
            ItemModifier::SetRandomPotion {
                options: object
                    .get("options")
                    .map(|value| TagSet::decode(value, TagRegistry::Potion))
                    .transpose()?,
            }
        }
        "minecraft:set_stew_effect" => {
            check_keys(object, &["type", "effects"])?;
            let effects = object
                .get("effects")
                .and_then(Value::as_array)
                .ok_or("effects is not a list")?
                .iter()
                .map(|entry| {
                    let entry = as_object(entry, "stew effect")?;
                    check_keys(entry, &["type", "duration"])?;
                    Ok((
                        string(entry.get("type"), "type")?.to_owned(),
                        ContextIntProvider::decode(entry.get("duration").ok_or("no duration")?)?,
                    ))
                })
                .collect::<Result<_, String>>()?;
            ItemModifier::SetStewEffect { effects }
        }
        "minecraft:discard" => {
            check_keys(object, &["type"])?;
            ItemModifier::Discard
        }
        other => return Err(format!("unsupported item modifier {other}")),
    })
}

fn decode_item_filter(value: &Value) -> Result<ItemFilter, String> {
    let object = as_object(value, "item filter")?;
    check_keys(object, &["items", "count", "components", "predicates"])?;
    let mut predicates = Vec::new();
    if let Some(entries) = object.get("predicates") {
        for (name, value) in as_object(entries, "predicates")? {
            let predicate = match name.as_str() {
                "minecraft:enchantments" => {
                    ComponentPredicate::Enchantments(decode_enchantment_predicates(value)?)
                }
                "minecraft:stored_enchantments" => {
                    ComponentPredicate::StoredEnchantments(decode_enchantment_predicates(value)?)
                }
                other => {
                    let ty = plank_items::ComponentType::from_name_in_version(other)
                        .ok_or_else(|| format!("no component with type {other}"))?;
                    ComponentPredicate::Present(ty)
                }
            };
            predicates.push(predicate);
        }
    }
    Ok(ItemFilter {
        items: object
            .get("items")
            .map(|value| TagSet::decode(value, TagRegistry::Item))
            .transpose()?,
        count: match object.get("count") {
            None => IntBounds::default(),
            Some(value) => decode_int_bounds(value)?,
        },
        exact: match object.get("components") {
            None => ComponentPatch::EMPTY,
            Some(value) => {
                let patch = ComponentPatch::decode(&JsonOps, value)
                    .map_err(|error| format!("components: {error}"))?;
                if patch.removed().next().is_some() {
                    return Err("an item filter component cannot be removed".to_owned());
                }
                patch
            }
        },
        predicates,
    })
}

fn decode_enchantment_predicates(value: &Value) -> Result<Vec<EnchantmentPredicate>, String> {
    value
        .as_array()
        .ok_or("expected an enchantment predicate list")?
        .iter()
        .map(|entry| {
            let entry = as_object(entry, "enchantment predicate")?;
            check_keys(entry, &["enchantments", "levels"])?;
            Ok(EnchantmentPredicate {
                enchantments: entry
                    .get("enchantments")
                    .map(|value| TagSet::decode(value, TagRegistry::Enchantment))
                    .transpose()?,
                levels: match entry.get("levels") {
                    None => IntBounds::default(),
                    Some(value) => decode_int_bounds(value)?,
                },
            })
        })
        .collect()
}

fn decode_int_bounds(value: &Value) -> Result<IntBounds, String> {
    if let Some(number) = value.as_i64() {
        let number = i32::try_from(number).map_err(|_| format!("bound out of range: {number}"))?;
        return Ok(IntBounds {
            min: Some(number),
            max: Some(number),
        });
    }
    let object = as_object(value, "int bounds")?;
    check_keys(object, &["min", "max"])?;
    let bound = |key: &str| -> Result<Option<i32>, String> {
        match object.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .map(Some)
                .ok_or_else(|| format!("{key} is not an int")),
        }
    };
    Ok(IntBounds {
        min: bound("min")?,
        max: bound("max")?,
    })
}

fn as_object<'v>(value: &'v Value, what: &str) -> Result<&'v Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{what}: expected an object"))
}

fn string<'v>(value: Option<&'v Value>, what: &str) -> Result<&'v str, String> {
    value
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{what}: expected a string"))
}
