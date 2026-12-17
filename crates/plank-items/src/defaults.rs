//! Default components of every item, decoded once per version from
//! [`crate::embedded::item_components_json`].
//!
//! The file holds `{"common": {type: value}, "items": {item: {type: value}}}`: an item's
//! defaults are `common` overlaid with its own entry. Every value is decoded with the
//! component's JSON codec on first use; values from `common` are decoded once and shared
//! (`Arc`) by every item. Decoding every default is itself the round-trip test of the codecs
//! (`defaults_decode_and_round_trip_json`).
//!
//! Types not modelled yet (wave W2-E) decode to [`ComponentValue::Raw`] here, and only here.

use std::sync::OnceLock;

use serde_json::Value;

use crate::codec::{Error, Result};
use crate::components::{ComponentType, ComponentValue};
use crate::ops::JsonOps;
use crate::stack::ItemId;

/// The default components of one item, sorted by type.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ItemDefaults {
    components: Vec<(ComponentType, ComponentValue)>,
}

impl ItemDefaults {
    /// The default value of `ty`, if the item has one.
    pub fn get(&self, ty: ComponentType) -> Option<&ComponentValue> {
        self.components
            .binary_search_by_key(&ty, |(t, _)| *t)
            .ok()
            .map(|i| &self.components[i].1)
    }

    /// Every default component in type order.
    pub fn iter(&self) -> impl Iterator<Item = (ComponentType, &ComponentValue)> {
        self.components.iter().map(|(t, v)| (*t, v))
    }

    /// Number of default components.
    pub fn len(&self) -> usize {
        self.components.len()
    }

    /// Whether the item has no default components (only an unknown item).
    pub fn is_empty(&self) -> bool {
        self.components.is_empty()
    }
}

/// The defaults of every item, indexed by item network id.
#[derive(Debug)]
pub struct Defaults {
    items: Vec<ItemDefaults>,
}

impl Defaults {
    /// The defaults of `item`.
    pub fn of(&self, item: ItemId) -> &ItemDefaults {
        self.items.get(usize::from(item.raw())).unwrap_or(&EMPTY)
    }
}

static EMPTY: ItemDefaults = ItemDefaults {
    components: Vec::new(),
};

/// The parsed component file of `version`.
fn document(version: plank_data::GameVersion) -> Result<Value> {
    serde_json::from_str(crate::embedded::item_components_json(version))
        .map_err(|e| Error::invalid(format!("item_components.json: {e}")))
}

fn decode_map(
    map: &serde_json::Map<String, Value>,
) -> Result<Vec<(ComponentType, ComponentValue)>> {
    map.iter()
        .map(|(key, value)| {
            let ty = ComponentType::from_name_in_version(key)
                .ok_or_else(|| Error::invalid(format!("unknown component type {key}")))?;
            let decoded = ComponentValue::decode(ty, &JsonOps, value).map_err(|e| e.at(ty))?;
            Ok((ty, decoded))
        })
        .collect()
}

fn build(version: plank_data::GameVersion) -> Result<Defaults> {
    // The document is this version's, so its names are read against this version's tables
    // (the content gate in the decoders), whichever version the process runs.
    plank_data::game_data::with_version(version, || build_in(version))
}

fn build_in(version: plank_data::GameVersion) -> Result<Defaults> {
    let document = document(version)?;
    let common = document
        .get("common")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::invalid("item_components.json: no common map"))?;
    let common = decode_map(common).map_err(|e| e.at("common"))?;
    let items = document
        .get("items")
        .and_then(Value::as_object)
        .ok_or_else(|| Error::invalid("item_components.json: no items map"))?;
    // The document is the version's, but a stack's `ItemId` is canonical: read the version's
    // item order and place each entry at its canonical id by name (ADR 0030 amendment A1).
    let version_registry = plank_data::registry::static_registry_for(version, "minecraft:item")
        .ok_or_else(|| Error::invalid(format!("no item registry for {version}")))?;
    let canonical = crate::registry::registry("minecraft:item")
        .ok_or_else(|| Error::invalid("no item registry"))?;
    let mut out = vec![ItemDefaults::default(); canonical.len()];
    for name in version_registry.entries {
        let Some(own) = items.get(*name).and_then(Value::as_object) else {
            return Err(Error::invalid(format!(
                "item_components.json: no entry for {name}"
            )));
        };
        // An entry the canonical tables lack (a newer release's item) has no stack id yet.
        let Some(canonical_id) = canonical.id_of(name) else {
            continue;
        };
        let mut components = common.clone();
        for (ty, value) in decode_map(own).map_err(|e| e.at(name))? {
            match components.iter_mut().find(|(t, _)| *t == ty) {
                Some(entry) => entry.1 = value,
                None => components.push((ty, value)),
            }
        }
        components.sort_by_key(|(t, _)| *t);
        if let Some(slot) = out.get_mut(usize::try_from(canonical_id).unwrap_or(usize::MAX)) {
            *slot = ItemDefaults { components };
        }
    }
    Ok(Defaults { items: out })
}

/// The defaults of every item (decoded on first use) of `version`. An error means the embedded
/// data does not match the codecs: a build problem the tests catch.
pub fn load_for(
    version: plank_data::GameVersion,
) -> std::result::Result<&'static Defaults, &'static Error> {
    static DEFAULTS: [OnceLock<Result<Defaults>>; 2] = [OnceLock::new(), OnceLock::new()];
    let slot = match version {
        plank_data::GameVersion::V26_3 => &DEFAULTS[0],
        plank_data::GameVersion::V26_4 => &DEFAULTS[1],
    };
    slot.get_or_init(|| build(version)).as_ref()
}

/// The defaults of every item of the version this server runs (decoded on first use).
pub fn load() -> std::result::Result<&'static Defaults, &'static Error> {
    load_for(plank_data::game_data::current())
}

/// The defaults of `item`; empty if the embedded data failed to decode.
pub fn of(item: ItemId) -> &'static ItemDefaults {
    load().map_or(&EMPTY, |defaults| defaults.of(item))
}

/// The raw JSON defaults of every item of `version` (common overlaid with the item's own
/// entry), in that version's item registry order. Used by tests that compare re-encoded values
/// with the file.
pub fn raw_json_for(
    version: plank_data::GameVersion,
) -> Result<Vec<(String, serde_json::Map<String, Value>)>> {
    let document = document(version)?;
    let common = document
        .get("common")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let items = document
        .get("items")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let registry = plank_data::registry::static_registry_for(version, "minecraft:item")
        .ok_or_else(|| Error::invalid("no item registry"))?;
    Ok(registry
        .entries
        .iter()
        .map(|name| {
            let mut merged = common.clone();
            if let Some(own) = items.get(*name).and_then(Value::as_object) {
                for (k, v) in own {
                    merged.insert(k.clone(), v.clone());
                }
            }
            ((*name).to_owned(), merged)
        })
        .collect())
}

/// The raw JSON defaults of every item of the running version (see [`raw_json_for`]).
pub fn raw_json() -> Result<Vec<(String, serde_json::Map<String, Value>)>> {
    raw_json_for(plank_data::game_data::current())
}
