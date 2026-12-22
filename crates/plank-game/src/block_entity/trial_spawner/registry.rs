//! The `minecraft:trial_spawner` configs, read from the official server jar.
//!
//! Each file is turned into the compound a spawner saves inline and decoded by
//! [`TrialConfig::decode`], which fills the defaults. The number types and the key
//! order inside the spawn data are kept as a saved spawner writes them: whole
//! numbers in the entity data as the narrowest integer that holds them, the entity
//! id first, drop chances as floats.

use std::sync::OnceLock;

use plank_data::GameVersion;
use plank_data::loot::TRIAL_SPAWNERS;
use plank_nbt::{Compound, Tag};
use serde_json::{Map, Value};

use super::TrialConfig;

/// The keys a config file may hold.
const KEYS: [&str; 9] = [
    "spawn_range",
    "total_mobs",
    "simultaneous_mobs",
    "total_mobs_added_per_player",
    "simultaneous_mobs_added_per_player",
    "ticks_between_spawn",
    "spawn_potentials",
    "loot_tables_to_eject",
    "items_to_drop_when_ominous",
];

/// The registry, `(id, config)`.
pub(crate) type Configs = Vec<(String, TrialConfig)>;

pub(crate) fn slot(version: GameVersion) -> &'static OnceLock<Configs> {
    static CONFIGS: [OnceLock<Configs>; 2] = [OnceLock::new(), OnceLock::new()];
    match version {
        GameVersion::V26_3 => &CONFIGS[0],
        GameVersion::V26_4 => &CONFIGS[1],
    }
}

/// Whether the registry of `version` is built.
pub(crate) fn is_built(version: GameVersion) -> bool {
    slot(version).get().is_some()
}

/// Why the build of the registry of `version` failed, once it has.
pub(crate) fn failure(version: GameVersion) -> &'static OnceLock<String> {
    static FAILURES: [OnceLock<String>; 2] = [OnceLock::new(), OnceLock::new()];
    match version {
        GameVersion::V26_3 => &FAILURES[0],
        GameVersion::V26_4 => &FAILURES[1],
    }
}

/// The registry of `version`, built on first use from the installed block, which is
/// freed with the build. A failed build is kept and returned to every later caller;
/// a block that was never installed is not.
pub(crate) fn try_configs(version: GameVersion) -> Result<&'static Configs, String> {
    let slot = slot(version);
    if let Some(configs) = slot.get() {
        return Ok(configs);
    }
    let _guard = crate::loot::installed::build_lock(version);
    if let Some(configs) = slot.get() {
        return Ok(configs);
    }
    if let Some(error) = failure(version).get() {
        return Err(error.clone());
    }
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let block = TRIAL_SPAWNERS
        .take(version)
        .ok_or_else(|| crate::loot::installed::not_installed(version))?;
    let built = build(&block).map_err(|error| failure(version).get_or_init(|| error).clone())?;
    Ok(slot.get_or_init(|| built))
}

/// [`try_configs`] for the lookups, which have no way to report a failure.
pub(crate) fn configs(version: GameVersion) -> &'static Configs {
    try_configs(version).unwrap_or_else(|error| panic!("{error}"))
}

/// Decodes one packed block of configs.
pub(crate) fn build(block: &[u8]) -> Result<Configs, String> {
    plank_data::packed::unpack_entries(block)
        .map(|entry| {
            let (id, text) = entry?;
            let config = config_from_json(&text).map_err(|e| format!("trial spawner {id}: {e}"))?;
            Ok((id, config))
        })
        .collect()
}

/// Decodes one config file.
pub(crate) fn config_from_json(text: &str) -> Result<TrialConfig, String> {
    let value: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let object = object(&value, "config")?;
    let mut nbt = Compound::new();
    let mut potentials = 0;
    for (key, value) in object {
        if !KEYS.contains(&key.as_str()) {
            return Err(format!("unknown key {key}"));
        }
        let tag = match key.as_str() {
            "spawn_potentials" => {
                let list = list(value, key)?;
                potentials = list.len();
                Tag::List(list.iter().map(potential).collect::<Result<_, _>>()?)
            }
            "loot_tables_to_eject" => Tag::List(
                list(value, key)?
                    .iter()
                    .map(eject_entry)
                    .collect::<Result<_, _>>()?,
            ),
            "items_to_drop_when_ominous" => Tag::String(string(value, key)?.into()),
            "spawn_range" | "ticks_between_spawn" => Tag::Int(int(value, key)?),
            _ => Tag::Float(float(value, key)?),
        };
        nbt.insert(key.as_str(), tag);
    }
    let config = TrialConfig::decode(&nbt).ok_or("a field is out of range")?;
    if config.spawn_potentials.len() != potentials {
        return Err("a spawn potential does not decode".to_owned());
    }
    Ok(config)
}

fn object<'v>(value: &'v Value, what: &str) -> Result<&'v Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{what}: expected an object"))
}

fn list<'v>(value: &'v Value, what: &str) -> Result<&'v Vec<Value>, String> {
    value
        .as_array()
        .ok_or_else(|| format!("{what}: expected a list"))
}

fn string<'v>(value: &'v Value, what: &str) -> Result<&'v str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("{what}: expected a string"))
}

fn int(value: &Value, what: &str) -> Result<i32, String> {
    value
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| format!("{what}: expected an integer"))
}

#[allow(clippy::cast_possible_truncation, reason = "a float field")]
fn float(value: &Value, what: &str) -> Result<f32, String> {
    value
        .as_f64()
        .map(|n| n as f32)
        .ok_or_else(|| format!("{what}: expected a number"))
}

/// The value of `key` in an entry object.
fn field<'v>(object: &'v Map<String, Value>, key: &str) -> Result<&'v Value, String> {
    object.get(key).ok_or_else(|| format!("missing {key}"))
}

/// One `loot_tables_to_eject` entry.
fn eject_entry(value: &Value) -> Result<Tag, String> {
    let entry = object(value, "loot_tables_to_eject")?;
    Ok(Tag::Compound(
        Compound::new()
            .with("data", string(field(entry, "data")?, "data")?)
            .with("weight", int(field(entry, "weight")?, "weight")?),
    ))
}

/// One `spawn_potentials` entry.
fn potential(value: &Value) -> Result<Tag, String> {
    let entry = object(value, "spawn_potentials")?;
    let mut data = Compound::new();
    for (key, value) in object(field(entry, "data")?, "data")? {
        let tag = match key.as_str() {
            "entity" => Tag::Compound(entity_data(value)?),
            "equipment" => Tag::Compound(equipment(value)?),
            _ => generic(value)?,
        };
        data.insert(key.as_str(), tag);
    }
    Ok(Tag::Compound(
        Compound::new()
            .with("data", data)
            .with("weight", int(field(entry, "weight")?, "weight")?),
    ))
}

/// The entity compound of a spawn data, its `id` first.
fn entity_data(value: &Value) -> Result<Compound, String> {
    let entity = object(value, "entity")?;
    let mut out = Compound::new();
    if let Some(id) = entity.get("id") {
        out.insert("id", generic(id)?);
    }
    for (key, value) in entity {
        if key != "id" {
            out.insert(key.as_str(), generic(value)?);
        }
    }
    Ok(out)
}

/// The equipment of a spawn data: the drop chances are floats, one for every slot or
/// one per slot.
fn equipment(value: &Value) -> Result<Compound, String> {
    let mut out = Compound::new();
    for (key, value) in object(value, "equipment")? {
        let tag = match (key.as_str(), value) {
            ("slot_drop_chances", Value::Object(slots)) => {
                let mut chances = Compound::new();
                for (slot, chance) in slots {
                    chances.insert(slot.as_str(), Tag::Float(float(chance, slot)?));
                }
                Tag::Compound(chances)
            }
            ("slot_drop_chances", value) => Tag::Float(float(value, key)?),
            _ => generic(value)?,
        };
        out.insert(key.as_str(), tag);
    }
    Ok(out)
}

/// A value of free-form entity data.
#[allow(
    clippy::cast_possible_truncation,
    reason = "a float only when it holds the value exactly"
)]
fn generic(value: &Value) -> Result<Tag, String> {
    Ok(match value {
        Value::Bool(flag) => Tag::Byte(i8::from(*flag)),
        Value::Number(number) => {
            if let Some(n) = number.as_i64() {
                if let Ok(n) = i8::try_from(n) {
                    Tag::Byte(n)
                } else if let Ok(n) = i16::try_from(n) {
                    Tag::Short(n)
                } else if let Ok(n) = i32::try_from(n) {
                    Tag::Int(n)
                } else {
                    Tag::Long(n)
                }
            } else {
                let n = number.as_f64().ok_or("number out of range")?;
                if f64::from(n as f32).to_bits() == n.to_bits() {
                    Tag::Float(n as f32)
                } else {
                    Tag::Double(n)
                }
            }
        }
        Value::String(text) => Tag::String(text.as_str().into()),
        Value::Array(list) => Tag::List(list.iter().map(generic).collect::<Result<_, _>>()?),
        Value::Object(object) => {
            let mut out = Compound::new();
            for (key, value) in object {
                out.insert(key.as_str(), generic(value)?);
            }
            Tag::Compound(out)
        }
        Value::Null => return Err("null in entity data".to_owned()),
    })
}
