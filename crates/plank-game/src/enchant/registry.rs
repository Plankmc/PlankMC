//! Every enchantment of `minecraft:enchantment`, decoded once from the registry data the
//! server sends (`D/registry_data.json`): its slots and its effect components.
//!
//! Components are decoded by shape: the conditional value effects (`damage`, `knockback`,
//! `item_damage`, `repair_with_xp`, `projectile_*`, ...), the unconditional value effects
//! (`crossbow_charge_time`, `trident_spin_attack_strength`), `damage_immunity`, `attributes`,
//! the targeted entity effects (`post_attack`) and value effects (`equipment_drops`), the
//! conditional entity effects (`tick`, `hit_block`, `projectile_spawned`,
//! `post_piercing_attack`), `location_changed`, the unit flags (`prevent_equipment_drop`,
//! `prevent_armor_change`) and the client-only lists (`trident_sound`,
//! `crossbow_charging_sounds`). A component outside these fails decoding, so a new version that
//! adds one is caught by `every_enchantment_parses`.

use std::sync::OnceLock;

use plank_items::components::equippable::EquipmentSlot;
use serde_json::{Map, Value};

use super::effects::{AttributeEffect, EntityEffect, LocationEffect, PostAttackTarget};
use super::value::{DecodeError, ValueEffect};
use crate::loot::table::{EffectCondition, decode_effect_condition};

/// The registry the enchantments live in.
pub const REGISTRY: &str = "minecraft:enchantment";

/// `EquipmentSlotGroup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotGroup {
    /// `any`.
    Any,
    /// `mainhand`.
    Mainhand,
    /// `offhand`.
    Offhand,
    /// `hand`.
    Hand,
    /// `feet`.
    Feet,
    /// `legs`.
    Legs,
    /// `chest`.
    Chest,
    /// `head`.
    Head,
    /// `armor`: the humanoid armor slots and the body.
    Armor,
    /// `body`.
    Body,
    /// `saddle`.
    Saddle,
}

impl SlotGroup {
    fn decode(name: &str) -> Result<Self, DecodeError> {
        Ok(match name {
            "any" => Self::Any,
            "mainhand" => Self::Mainhand,
            "offhand" => Self::Offhand,
            "hand" => Self::Hand,
            "feet" => Self::Feet,
            "legs" => Self::Legs,
            "chest" => Self::Chest,
            "head" => Self::Head,
            "armor" => Self::Armor,
            "body" => Self::Body,
            "saddle" => Self::Saddle,
            other => return Err(format!("slot group {other}")),
        })
    }

    /// `EquipmentSlotGroup.test(slot)`.
    pub fn test(self, slot: EquipmentSlot) -> bool {
        use EquipmentSlot as S;
        match self {
            Self::Any => true,
            Self::Mainhand => slot == S::Mainhand,
            Self::Offhand => slot == S::Offhand,
            Self::Hand => matches!(slot, S::Mainhand | S::Offhand),
            Self::Feet => slot == S::Feet,
            Self::Legs => slot == S::Legs,
            Self::Chest => slot == S::Chest,
            Self::Head => slot == S::Head,
            Self::Armor => matches!(slot, S::Feet | S::Legs | S::Chest | S::Head | S::Body),
            Self::Body => slot == S::Body,
            Self::Saddle => slot == S::Saddle,
        }
    }
}

/// `ConditionalEffect`: an effect and its optional requirements.
#[derive(Debug, Clone, PartialEq)]
pub struct Conditional<T> {
    /// The effect.
    pub effect: T,
    /// The requirements (always met when absent).
    pub requirements: Option<EffectCondition>,
}

/// `TargetedConditionalEffect`.
#[derive(Debug, Clone, PartialEq)]
pub struct Targeted<T> {
    /// Whose enchanted item runs it.
    pub enchanted: PostAttackTarget,
    /// Who it is applied to.
    pub affected: PostAttackTarget,
    /// The effect.
    pub effect: T,
    /// The requirements (always met when absent).
    pub requirements: Option<EffectCondition>,
}

/// The conditional value-effect components.
pub const VALUE_COMPONENTS: &[&str] = &[
    "damage_protection",
    "item_damage",
    "ammo_use",
    "projectile_piercing",
    "block_experience",
    "mob_experience",
    "repair_with_xp",
    "trident_return_acceleration",
    "fishing_time_reduction",
    "fishing_luck_bonus",
    "damage",
    "smash_damage_per_fallen_block",
    "knockback",
    "armor_effectiveness",
    "projectile_count",
    "projectile_spread",
];

/// The unconditional value-effect components.
const UNFILTERED_COMPONENTS: &[&str] = &["crossbow_charge_time", "trident_spin_attack_strength"];

/// The conditional entity-effect components.
pub const ENTITY_COMPONENTS: &[&str] = &[
    "tick",
    "hit_block",
    "projectile_spawned",
    "post_piercing_attack",
];

/// Client-side lists the server never evaluates.
const OPAQUE_COMPONENTS: &[&str] = &["trident_sound", "crossbow_charging_sounds"];

/// The item registry.
const ITEM_REGISTRY: &str = "minecraft:item";
/// The enchantment registry.
const ENCHANTMENT_REGISTRY: &str = "minecraft:enchantment";

/// A registry holder set as the enchantment definition writes it: a tag (`#minecraft:...`)
/// or a list of entry names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameSet {
    /// A tag, with its leading `#`.
    Tag(String),
    /// Direct entry names.
    Names(Vec<String>),
}

impl NameSet {
    /// Decodes a holder set JSON value.
    fn decode(value: &Value) -> Result<Self, DecodeError> {
        match value {
            Value::String(tag) => Ok(Self::Tag(tag.clone())),
            Value::Array(names) => Ok(Self::Names(
                names
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect(),
            )),
            other => Err(format!("holder set {other}")),
        }
    }

    /// Whether registry entry `id` is in this set; `named` resolves a direct name.
    fn contains(&self, registry: &str, id: u32, named: impl Fn(&str) -> Option<u32>) -> bool {
        match self {
            Self::Tag(tag) => {
                let tag = tag.strip_prefix('#').unwrap_or(tag);
                plank_data::tags::registry_tag(registry, tag).is_some_and(|tag| tag.contains(id))
            }
            Self::Names(names) => names.iter().any(|name| named(name) == Some(id)),
        }
    }
}

/// `Enchantment.Cost`: the base cost plus a per-level step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cost {
    /// `base`.
    pub base: i32,
    /// `per_level_above_first`.
    pub per_level: i32,
}

impl Cost {
    /// `calculate(level)`: `base + per_level × (level − 1)`.
    pub const fn calculate(self, level: i32) -> i32 {
        self.base + self.per_level * (level - 1)
    }

    /// Decodes `{"base": n, "per_level_above_first": m}`.
    fn decode(value: &Value) -> Result<Self, DecodeError> {
        let object = value.as_object().ok_or_else(|| format!("cost {value}"))?;
        let int = |key: &str| {
            object
                .get(key)
                .and_then(Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(|| format!("cost without {key}"))
        };
        Ok(Self {
            base: int("base")?,
            per_level: int("per_level_above_first")?,
        })
    }
}

/// One enchantment.
#[derive(Debug, Clone, PartialEq)]
pub struct Enchantment {
    /// The registry id.
    pub id: u32,
    /// The key (`minecraft:sharpness`).
    pub key: &'static str,
    /// `max_level`.
    pub max_level: i32,
    /// `weight` (the weighted pick of the enchantment selection).
    pub weight: i32,
    /// `min_cost`.
    pub min_cost: Cost,
    /// `max_cost`.
    pub max_cost: Cost,
    /// `supported_items` (an item tag or names).
    supported_items: NameSet,
    /// `primary_items`, when the definition has them.
    primary_items: Option<NameSet>,
    /// `exclusive_set` (an enchantment tag or names).
    exclusive_set: NameSet,
    /// `slots`.
    pub slots: Vec<SlotGroup>,
    /// Conditional value effects by component (short name, e.g. `damage`).
    pub values: Vec<(&'static str, Vec<Conditional<ValueEffect>>)>,
    /// Unconditional value effects by component.
    pub unfiltered: Vec<(&'static str, ValueEffect)>,
    /// `damage_immunity` requirements, one per entry.
    pub damage_immunity: Vec<Option<EffectCondition>>,
    /// `attributes`.
    pub attributes: Vec<AttributeEffect>,
    /// `post_attack`.
    pub post_attack: Vec<Targeted<EntityEffect>>,
    /// `equipment_drops` (the affected entity is always the victim).
    pub equipment_drops: Vec<Targeted<ValueEffect>>,
    /// Conditional entity effects by component (`tick`, `hit_block`, ...).
    pub entity_effects: Vec<(&'static str, Vec<Conditional<EntityEffect>>)>,
    /// `location_changed`.
    pub location_changed: Vec<Conditional<LocationEffect>>,
    /// `prevent_equipment_drop` (Curse of Vanishing).
    pub prevent_equipment_drop: bool,
    /// `prevent_armor_change` (Curse of Binding).
    pub prevent_armor_change: bool,
}

impl Enchantment {
    /// `matchingSlot(slot)`: one of the enchantment's slot groups holds `slot`.
    pub fn matching_slot(&self, slot: EquipmentSlot) -> bool {
        self.slots.iter().any(|group| group.test(slot))
    }

    /// `isPrimaryItem(stack)`: the item is a supported one and, when the definition names
    /// primary items, one of them.
    pub fn is_primary_item(&self, stack: &plank_items::ItemStack) -> bool {
        let id = u32::from(stack.item().raw());
        let named = |name: &str| plank_items::ItemId::from_name(name).map(|id| u32::from(id.raw()));
        self.supported_items.contains(ITEM_REGISTRY, id, named)
            && self
                .primary_items
                .as_ref()
                .is_none_or(|set| set.contains(ITEM_REGISTRY, id, named))
    }

    /// `Enchantment.areCompatible`: not the same enchantment, and neither one's exclusive set
    /// holds the other.
    pub fn compatible_with(&self, other: &Self) -> bool {
        let named = |name: &str| enchantments().by_key(name).map(|e| e.id);
        self.id != other.id
            && !self
                .exclusive_set
                .contains(ENCHANTMENT_REGISTRY, other.id, named)
            && !other
                .exclusive_set
                .contains(ENCHANTMENT_REGISTRY, self.id, named)
    }

    /// The conditional value effects of component `name` (empty when absent).
    pub fn values(&self, name: &str) -> &[Conditional<ValueEffect>] {
        self.values
            .iter()
            .find(|(component, _)| *component == name)
            .map_or(&[], |(_, effects)| effects.as_slice())
    }

    /// The unconditional value effect of component `name`.
    pub fn unfiltered(&self, name: &str) -> Option<&ValueEffect> {
        self.unfiltered
            .iter()
            .find(|(component, _)| *component == name)
            .map(|(_, effect)| effect)
    }

    /// The conditional entity effects of component `name` (empty when absent).
    pub fn entity_effects(&self, name: &str) -> &[Conditional<EntityEffect>] {
        self.entity_effects
            .iter()
            .find(|(component, _)| *component == name)
            .map_or(&[], |(_, effects)| effects.as_slice())
    }

    /// Decodes one enchantment's JSON.
    pub fn decode(id: u32, key: &'static str, json: &str) -> Result<Self, DecodeError> {
        let value: Value = serde_json::from_str(json).map_err(|e| format!("{key}: {e}"))?;
        let object = value
            .as_object()
            .ok_or_else(|| format!("{key}: expected an object"))?;
        let max_level = object
            .get("max_level")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| format!("{key}: no max_level"))?;
        let weight = object
            .get("weight")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| format!("{key}: no weight"))?;
        let min_cost = Cost::decode(
            object
                .get("min_cost")
                .ok_or_else(|| format!("{key}: no min_cost"))?,
        )
        .map_err(|e| format!("{key}: {e}"))?;
        let max_cost = Cost::decode(
            object
                .get("max_cost")
                .ok_or_else(|| format!("{key}: no max_cost"))?,
        )
        .map_err(|e| format!("{key}: {e}"))?;
        let supported_items = NameSet::decode(
            object
                .get("supported_items")
                .ok_or_else(|| format!("{key}: no supported_items"))?,
        )
        .map_err(|e| format!("{key}: {e}"))?;
        let primary_items = object
            .get("primary_items")
            .map(NameSet::decode)
            .transpose()
            .map_err(|e| format!("{key}: {e}"))?;
        let exclusive_set = match object.get("exclusive_set") {
            Some(value) => NameSet::decode(value).map_err(|e| format!("{key}: {e}"))?,
            None => NameSet::Names(Vec::new()),
        };
        let slots = object
            .get("slots")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{key}: no slots"))?
            .iter()
            .map(|s| SlotGroup::decode(s.as_str().unwrap_or_default()))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("{key}: {e}"))?;
        let mut enchantment = Self {
            id,
            key,
            max_level,
            weight,
            min_cost,
            max_cost,
            supported_items,
            primary_items,
            exclusive_set,
            slots,
            values: Vec::new(),
            unfiltered: Vec::new(),
            damage_immunity: Vec::new(),
            attributes: Vec::new(),
            post_attack: Vec::new(),
            equipment_drops: Vec::new(),
            entity_effects: Vec::new(),
            location_changed: Vec::new(),
            prevent_equipment_drop: false,
            prevent_armor_change: false,
        };
        if let Some(effects) = object.get("effects") {
            let effects = effects
                .as_object()
                .ok_or_else(|| format!("{key}: effects: expected an object"))?;
            for (component, body) in effects {
                enchantment
                    .decode_component(component, body)
                    .map_err(|e| format!("{key}: {component}: {e}"))?;
            }
        }
        Ok(enchantment)
    }

    fn decode_component(&mut self, component: &str, body: &Value) -> Result<(), DecodeError> {
        let name = component.strip_prefix("minecraft:").unwrap_or(component);
        if let Some(name) = VALUE_COMPONENTS.iter().find(|c| **c == name) {
            let effects = list(body)?
                .iter()
                .map(|entry| conditional(entry, ValueEffect::decode))
                .collect::<Result<_, _>>()?;
            self.values.push((name, effects));
        } else if let Some(name) = UNFILTERED_COMPONENTS.iter().find(|c| **c == name) {
            self.unfiltered.push((name, ValueEffect::decode(body)?));
        } else if let Some(name) = ENTITY_COMPONENTS.iter().find(|c| **c == name) {
            let effects = list(body)?
                .iter()
                .map(|entry| conditional(entry, EntityEffect::decode))
                .collect::<Result<_, _>>()?;
            self.entity_effects.push((name, effects));
        } else if OPAQUE_COMPONENTS.contains(&name) {
            // Read by the client only.
        } else {
            match name {
                "damage_immunity" => {
                    self.damage_immunity = list(body)?
                        .iter()
                        .map(|entry| conditional(entry, |_| Ok(())).map(|c| c.requirements))
                        .collect::<Result<_, _>>()?;
                }
                "attributes" => {
                    self.attributes = list(body)?
                        .iter()
                        .map(AttributeEffect::decode)
                        .collect::<Result<_, _>>()?;
                }
                "post_attack" => {
                    self.post_attack = list(body)?
                        .iter()
                        .map(|entry| targeted(entry, EntityEffect::decode))
                        .collect::<Result<_, _>>()?;
                }
                "equipment_drops" => {
                    self.equipment_drops = list(body)?
                        .iter()
                        .map(|entry| targeted(entry, ValueEffect::decode))
                        .collect::<Result<_, _>>()?;
                }
                "location_changed" => {
                    self.location_changed = list(body)?
                        .iter()
                        .map(|entry| conditional(entry, LocationEffect::decode))
                        .collect::<Result<_, _>>()?;
                }
                "prevent_equipment_drop" => self.prevent_equipment_drop = true,
                "prevent_armor_change" => self.prevent_armor_change = true,
                other => return Err(format!("unsupported component {other}")),
            }
        }
        Ok(())
    }
}

fn list(body: &Value) -> Result<&Vec<Value>, DecodeError> {
    body.as_array().ok_or_else(|| "expected a list".to_owned())
}

fn entry_object(entry: &Value) -> Result<&Map<String, Value>, DecodeError> {
    entry
        .as_object()
        .ok_or_else(|| format!("effect entry {entry}"))
}

fn requirements(object: &Map<String, Value>) -> Result<Option<EffectCondition>, DecodeError> {
    object
        .get("requirements")
        .map(|r| decode_effect_condition(r).map_err(|e| format!("requirements: {e}")))
        .transpose()
}

fn conditional<T>(
    entry: &Value,
    decode: impl Fn(&Value) -> Result<T, DecodeError>,
) -> Result<Conditional<T>, DecodeError> {
    let object = entry_object(entry)?;
    Ok(Conditional {
        effect: decode(object.get("effect").ok_or("entry without effect")?)?,
        requirements: requirements(object)?,
    })
}

fn targeted<T>(
    entry: &Value,
    decode: impl Fn(&Value) -> Result<T, DecodeError>,
) -> Result<Targeted<T>, DecodeError> {
    let object = entry_object(entry)?;
    let enchanted = PostAttackTarget::decode(object.get("enchanted"))?;
    Ok(Targeted {
        enchanted,
        // `equipment_drops` has no `affected`: always the victim.
        affected: match object.get("affected") {
            Some(affected) => PostAttackTarget::decode(Some(affected))?,
            None => PostAttackTarget::Victim,
        },
        effect: decode(object.get("effect").ok_or("entry without effect")?)?,
        requirements: requirements(object)?,
    })
}

/// The decoded enchantments in registry order, and the decoding failures.
#[derive(Debug, Default)]
pub struct Enchantments {
    by_id: Vec<Option<Enchantment>>,
    errors: Vec<String>,
}

impl Enchantments {
    /// Decodes `entries` (key, JSON) in registry id order.
    pub fn decode(entries: &'static [(&'static str, &'static str)]) -> Self {
        let mut out = Self::default();
        for (index, (key, json)) in entries.iter().enumerate() {
            let id = u32::try_from(index).unwrap_or(u32::MAX);
            match Enchantment::decode(id, key, json) {
                Ok(enchantment) => out.by_id.push(Some(enchantment)),
                Err(error) => {
                    out.by_id.push(None);
                    out.errors.push(error);
                }
            }
        }
        out
    }

    /// The enchantment with registry id `id`.
    pub fn get(&self, id: u32) -> Option<&Enchantment> {
        self.by_id.get(usize::try_from(id).ok()?)?.as_ref()
    }

    /// The enchantment `key` (`minecraft:sharpness`).
    pub fn by_key(&self, key: &str) -> Option<&Enchantment> {
        self.by_id.iter().flatten().find(|e| e.key == key)
    }

    /// Every decoded enchantment, in registry order.
    pub fn iter(&self) -> impl Iterator<Item = &Enchantment> {
        self.by_id.iter().flatten()
    }

    /// Number of registry entries.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Whether the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Entries that failed to decode (`key: reason`); empty for the shipped data.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }
}

/// Every enchantment, decoded on first use.
pub fn enchantments() -> &'static Enchantments {
    static ENCHANTMENTS: OnceLock<Enchantments> = OnceLock::new();
    ENCHANTMENTS.get_or_init(|| {
        Enchantments::decode(plank_data::registry::registry_data(REGISTRY).unwrap_or(&[]))
    })
}
