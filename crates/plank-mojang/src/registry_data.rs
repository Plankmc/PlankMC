//! The data-driven registry data of the official server jar, read at startup.
//!
//! One pass over the inner server jar collects, per registry folder under
//! `data/minecraft/` (the built-in data pack only; the shipped experimental packs under
//! `data/minecraft/datapacks/` are ignored, as they are not part of the built-in pack),
//! the entry identifiers in vanilla registry order. For every synchronized registry (the
//! send order is hand-kept code in `plank_data::registry`) the entry JSON is read as well,
//! with the biome entries reduced to the fields the network codec sends. The dimension
//! types' kept fields are read from the same files. Everything else (recipes, loot, tags,
//! world generation, ...) is another loader's concern and is not read here beyond listing
//! its folder's entry identifiers.
//!
//! Vanilla orders the files of a registry by identifier with the `.json` suffix included
//! (path first, then namespace), and assigns network ids in that order; the loader sorts
//! the same way.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use crate::cache::Assets;

/// The folder of the built-in data pack in the inner server jar.
const DATA_DIR: &str = "data/minecraft/";

/// Folders of the built-in data pack that are not registries.
const NON_REGISTRY_DIRS: &[&str] = &[
    "advancement",
    "datapacks",
    "function",
    "item_modifier",
    "loot_table",
    "predicate",
    "recipe",
    "structure",
    "tags",
];

/// Fields of a biome that the network codec sends (generation settings such as features
/// and spawners stay on the server); the remaining fields of the jar's biome files are
/// dropped from the synchronized copy.
const BIOME_NETWORK_FIELDS: &[&str] = &[
    "has_precipitation",
    "temperature",
    "temperature_modifier",
    "downfall",
    "attributes",
    "effects",
];

/// What one pass over a release's server jar yields for the registry data.
#[derive(Debug)]
pub struct LoadedRegistries {
    /// Every data-driven registry of the release, `(registry, entry ids in vanilla
    /// registry order)`, registries sorted by name.
    pub dynamic: Vec<(String, Vec<String>)>,
    /// The synchronized registries in send order: `(registry, [(entry, JSON)])` with the
    /// JSON minified and the biome entries reduced to their network fields.
    pub synced: Vec<(String, Vec<(String, String)>)>,
    /// The dimension types' kept fields, in registry order.
    pub dimension_types: Vec<plank_data::dimension::DimensionTypeData>,
}

impl Assets {
    /// Reads the registry data of this release from the inner server jar in one pass.
    pub fn registry_data(&self) -> Result<LoadedRegistries> {
        let version = plank_data::GameVersion::parse(self.version().id)
            .with_context(|| format!("{} is not a supported release", self.version().id))?;
        let synced_names: Vec<&'static str> =
            plank_data::registry::synced_registry_names(version).collect();
        let synced_set: std::collections::HashSet<&'static str> =
            synced_names.iter().copied().collect();

        let file = fs::File::open(self.server_jar())
            .with_context(|| format!("opening {}", self.server_jar().display()))?;
        let mut archive = zip::ZipArchive::new(file)
            .with_context(|| format!("reading {}", self.server_jar().display()))?;

        let mut dynamic: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut synced: HashMap<String, Vec<(String, String)>> = HashMap::new();
        let mut dimension_types: Vec<plank_data::dimension::DimensionTypeData> = Vec::new();

        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).with_context(|| {
                format!("reading entry {index} of {}", self.server_jar().display())
            })?;
            let name = entry.name()?.into_owned();
            let Some((registry, id)) = classify(&name) else {
                continue;
            };
            dynamic
                .entry(registry.clone())
                .or_default()
                .push(id.clone());
            if !synced_set.contains(registry.as_str()) {
                continue;
            }
            let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or_default());
            entry
                .read_to_end(&mut bytes)
                .with_context(|| format!("reading {name}"))?;
            drop(entry);
            let mut value: Value =
                serde_json::from_slice(&bytes).with_context(|| format!("parsing {name}"))?;
            if registry == "minecraft:worldgen/biome" {
                retain_biome_fields(&mut value);
            }
            if registry == "minecraft:dimension_type" {
                dimension_types.push(dimension_fields(&id, &value)?);
            }
            let json = serde_json::to_string(&value).with_context(|| format!("writing {name}"))?;
            synced.entry(registry).or_default().push((id, json));
        }

        for entries in dynamic.values_mut() {
            entries.sort_by(|a, b| vanilla_order(&format!("{a}.json"), &format!("{b}.json")));
        }
        dimension_types.sort_by_key(|data| format!("{}.json", data.name));

        let mut synced_out: Vec<(String, Vec<(String, String)>)> =
            Vec::with_capacity(synced_names.len());
        for name in synced_names {
            let mut entries = synced.remove(name).with_context(|| {
                format!("synchronized registry {name} is not in the server jar")
            })?;
            entries
                .sort_by(|a, b| vanilla_order(&format!("{}.json", a.0), &format!("{}.json", b.0)));
            ensure!(
                dynamic
                    .get(name)
                    .is_some_and(|ids| ids.len() == entries.len()),
                "{name}: the synchronized entries differ from the registry listing"
            );
            synced_out.push((name.to_owned(), entries));
        }

        Ok(LoadedRegistries {
            dynamic: dynamic.into_iter().collect(),
            synced: synced_out,
            dimension_types,
        })
    }
}

/// The registry and entry identifier of one jar entry of the built-in data pack, or `None`
/// when the entry belongs to no data-driven registry (another pack, a non-registry folder,
/// or not a JSON file).
fn classify(entry_name: &str) -> Option<(String, String)> {
    let rest = entry_name.strip_prefix(DATA_DIR)?;
    let (first, remainder) = rest.split_once('/')?;
    if NON_REGISTRY_DIRS.contains(&first) {
        return None;
    }
    let (registry, path) = if first == "worldgen" {
        let (sub, path) = remainder.split_once('/')?;
        (format!("minecraft:worldgen/{sub}"), path)
    } else {
        (format!("minecraft:{first}"), remainder)
    };
    let id_path = path.strip_suffix(".json")?;
    Some((registry, format!("minecraft:{id_path}")))
}

/// Vanilla's identifier order: path first, then namespace.
fn vanilla_order(a: &str, b: &str) -> Ordering {
    let (ns_a, path_a) = a.split_once(':').unwrap_or(("minecraft", a));
    let (ns_b, path_b) = b.split_once(':').unwrap_or(("minecraft", b));
    path_a.cmp(path_b).then_with(|| ns_a.cmp(ns_b))
}

/// Keeps only the biome fields the network codec sends.
fn retain_biome_fields(value: &mut Value) {
    if let Value::Object(map) = value {
        map.retain(|key, _| BIOME_NETWORK_FIELDS.contains(&key.as_str()));
    }
}

/// The kept fields of one dimension type from its jar JSON.
fn dimension_fields(name: &str, value: &Value) -> Result<plank_data::dimension::DimensionTypeData> {
    let int = |key: &str| -> Result<i32> {
        let raw = value[key]
            .as_i64()
            .with_context(|| format!("{name}.{key}"))?;
        i32::try_from(raw).with_context(|| format!("{name}.{key}"))
    };
    let bool_ = |key: &str| -> Result<bool> {
        value[key]
            .as_bool()
            .with_context(|| format!("{name}.{key}"))
    };
    // A boolean environment attribute set by the dimension type; absent means the
    // attribute's default, false for both fluid attributes.
    let attribute = |key: &str| -> Result<bool> {
        match &value["attributes"][key] {
            Value::Null => Ok(false),
            Value::Bool(flag) => Ok(*flag),
            other => bail!("{name}: attribute {key} is not a boolean: {other}"),
        }
    };
    Ok(plank_data::dimension::DimensionTypeData {
        name: name.to_owned(),
        min_y: int("min_y")?,
        height: int("height")?,
        logical_height: int("logical_height")?,
        has_skylight: bool_("has_skylight")?,
        has_ceiling: bool_("has_ceiling")?,
        coordinate_scale: value["coordinate_scale"]
            .as_f64()
            .with_context(|| format!("{name}.coordinate_scale"))?,
        fast_lava: attribute("minecraft:gameplay/fast_lava")?,
        water_evaporates: attribute("minecraft:gameplay/water_evaporates")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jar_entries_map_to_registries() {
        assert_eq!(
            classify("data/minecraft/damage_type/fell_out_of_world.json"),
            Some((
                "minecraft:damage_type".to_owned(),
                "minecraft:fell_out_of_world".to_owned()
            ))
        );
        assert_eq!(
            classify("data/minecraft/worldgen/biome/plains.json"),
            Some((
                "minecraft:worldgen/biome".to_owned(),
                "minecraft:plains".to_owned()
            ))
        );
        assert_eq!(
            classify("data/minecraft/villager_trade/armorer/1/emerald.json"),
            Some((
                "minecraft:villager_trade".to_owned(),
                "minecraft:armorer/1/emerald".to_owned()
            ))
        );
        // The built-in pack only: the shipped experimental packs and the non-registry
        // folders (tags, recipes, structures, loot, ...) are not registries here.
        assert_eq!(
            classify("data/minecraft/datapacks/trade_rebalance/data/minecraft/damage_type/x.json"),
            None
        );
        assert_eq!(
            classify("data/minecraft/tags/block/mineable/pickaxe.json"),
            None
        );
        assert_eq!(classify("data/minecraft/recipe/stick.json"), None);
        assert_eq!(
            classify("data/minecraft/structure/village/plains/houses/a.nbt"),
            None
        );
        assert_eq!(classify("data/other/damage_type/x.json"), None);
        assert_eq!(classify("assets/minecraft/lang/en_us.json"), None);
        assert_eq!(classify("data/minecraft/damage_type/x.txt"), None);
    }

    #[test]
    fn vanilla_order_uses_the_json_suffix() {
        // `a-b.json` sorts before `a.json` because `-` precedes `.`.
        let mut ids = vec!["minecraft:a", "minecraft:a-b", "minecraft:b"];
        ids.sort_by(|a, b| vanilla_order(&format!("{a}.json"), &format!("{b}.json")));
        assert_eq!(ids, ["minecraft:a-b", "minecraft:a", "minecraft:b"]);
    }

    #[test]
    fn biome_entries_keep_only_network_fields() {
        let mut value = serde_json::json!({
            "temperature": 0.8,
            "features": ["minecraft:trees_plains"],
            "carvers": "minecraft:cave",
            "effects": {"water_color": "#3f76e4"},
            "has_precipitation": true,
            "downfall": 0.4,
            "temperature_modifier": "frozen",
            "attributes": {},
            "spawners": {},
        });
        retain_biome_fields(&mut value);
        assert_eq!(
            value,
            serde_json::json!({
                "temperature": 0.8,
                "effects": {"water_color": "#3f76e4"},
                "has_precipitation": true,
                "downfall": 0.4,
                "temperature_modifier": "frozen",
                "attributes": {},
            })
        );
    }

    #[test]
    fn dimension_fields_come_from_the_jar_json() {
        let value = serde_json::json!({
            "min_y": -64,
            "height": 256,
            "logical_height": 128,
            "has_skylight": false,
            "has_ceiling": true,
            "coordinate_scale": 8.0,
            "attributes": {
                "minecraft:gameplay/fast_lava": true,
                "minecraft:gameplay/water_evaporates": true,
                "minecraft:visual/fog_color": "#000000"
            }
        });
        let data = dimension_fields("minecraft:the_nether", &value).unwrap();
        assert_eq!(data.name, "minecraft:the_nether");
        assert_eq!(
            (data.min_y, data.height, data.logical_height),
            (-64, 256, 128)
        );
        assert!(!data.has_skylight && data.has_ceiling);
        assert_eq!(data.coordinate_scale, 8.0);
        assert!(data.fast_lava && data.water_evaporates);

        // Absent attributes take their default, false.
        let value = serde_json::json!({
            "min_y": 0, "height": 256, "logical_height": 256,
            "has_skylight": true, "has_ceiling": false, "coordinate_scale": 1.0,
            "attributes": {}
        });
        let data = dimension_fields("minecraft:the_end", &value).unwrap();
        assert!(!data.fast_lava && !data.water_evaporates);
        assert!(dimension_fields("minecraft:bad", &serde_json::json!({})).is_err());
    }

    /// The loader reads both releases from their jars: every dynamic registry's listing
    /// (counts and spot order), every synchronized registry in send order with its entry
    /// count, the canonical dimension fields, and the computed translations of the
    /// synchronized registries -- all through the installed tables the accessors serve.
    #[test]
    fn the_loader_reads_both_releases_from_the_jar() {
        crate::testing::install_registries().expect("official server jars");
        for version in plank_data::game_version::ALL {
            let release = crate::version::game_version(version.name()).unwrap();
            let loaded = crate::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            assert_counts(version, &loaded);
            assert_spot_values(version, &loaded);
        }
        assert_installed_accessors();
        assert_computed_translations();
    }

    fn assert_counts(version: plank_data::GameVersion, loaded: &LoadedRegistries) {
        let (dynamic, synced, entries) = match version {
            plank_data::GameVersion::V26_3 => (53, 32, 432),
            plank_data::GameVersion::V26_4 => (55, 34, 601),
        };
        assert_eq!(
            loaded.dynamic.len(),
            dynamic,
            "{version} dynamic registries"
        );
        assert_eq!(
            loaded.synced.len(),
            synced,
            "{version} synchronized registries"
        );
        assert_eq!(
            loaded
                .synced
                .iter()
                .map(|(_, entries)| entries.len())
                .sum::<usize>(),
            entries,
            "{version} synchronized entries"
        );
        let names: Vec<&str> = loaded
            .synced
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        let expected: Vec<&str> = plank_data::registry::synced_registry_names(version).collect();
        assert_eq!(names, expected, "{version} send order");
    }

    fn assert_spot_values(version: plank_data::GameVersion, loaded: &LoadedRegistries) {
        let plains = match version {
            plank_data::GameVersion::V26_3 => 41,
            plank_data::GameVersion::V26_4 => 42,
        };
        let biomes = loaded
            .dynamic
            .iter()
            .find(|(name, _)| name == "minecraft:worldgen/biome")
            .map(|(_, ids)| ids)
            .unwrap();
        assert_eq!(
            biomes.first().map(String::as_str),
            Some("minecraft:badlands")
        );
        assert_eq!(
            biomes.get(plains).map(String::as_str),
            Some("minecraft:plains")
        );
        let trades = loaded
            .dynamic
            .iter()
            .find(|(name, _)| name == "minecraft:villager_trade")
            .map(|(_, ids)| ids.len())
            .unwrap();
        assert_eq!(
            trades,
            match version {
                plank_data::GameVersion::V26_3 => 391,
                plank_data::GameVersion::V26_4 => 393,
            }
        );
        // The biome network form keeps only the network fields, in the jar's order.
        let (_, biome_entries) = loaded
            .synced
            .iter()
            .find(|(name, _)| name == "minecraft:worldgen/biome")
            .unwrap();
        let plains_json: Value = serde_json::from_str(&biome_entries[plains].1).unwrap();
        let keys: Vec<&str> = plains_json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert!(
            keys.iter().all(|key| BIOME_NETWORK_FIELDS.contains(key)),
            "{keys:?}"
        );
        assert!(plains_json.get("features").is_none());
        let dimensions: Vec<&str> = loaded
            .synced
            .iter()
            .find(|(name, _)| name == "minecraft:dimension_type")
            .map(|(_, entries)| entries.iter().map(|(id, _)| id.as_str()).collect())
            .unwrap();
        assert_eq!(
            dimensions,
            [
                "minecraft:overworld",
                "minecraft:overworld_caves",
                "minecraft:the_end",
                "minecraft:the_nether"
            ]
        );
        assert_eq!(loaded.dimension_types.len(), 4);
    }

    fn assert_installed_accessors() {
        let biomes = plank_data::registry::synced_registry("minecraft:worldgen/biome").unwrap();
        assert_eq!(biomes.id_of("minecraft:plains"), Some(42));
        let dims = plank_data::registry::registry_data("minecraft:dimension_type").unwrap();
        assert_eq!(dims.len(), 4);
        let nether = plank_data::dimension::dimension_type("minecraft:the_nether").unwrap();
        assert_eq!(
            (nether.min_y, nether.height, nether.logical_height),
            (0, 256, 128)
        );
        assert!(nether.fast_lava && nether.water_evaporates);
        let overworld = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        assert!(overworld.has_skylight && !overworld.fast_lava);
    }

    fn assert_computed_translations() {
        let dynamic =
            plank_data::translation::dynamic_translations().expect("both releases installed");
        let names: Vec<&str> = dynamic.iter().map(|table| table.registry).collect();
        let expected: Vec<&str> = plank_data::registry::synced_registry_names(
            plank_data::translation::canonical_version(),
        )
        .collect();
        assert_eq!(names, expected);
        let biome = plank_data::translation::registry("minecraft:worldgen/biome").unwrap();
        assert_eq!(biome.to_26_3(42), Some(41));
        assert!(biome.only_26_4.contains(&"minecraft:ice_caves"));
        let sounds = plank_data::translation::registry("minecraft:block_sound_set").unwrap();
        assert_eq!(sounds.only_26_4.len(), 138);
        assert!(sounds.only_26_3.is_empty());
    }

    #[test]
    fn an_empty_cache_fails_naming_the_expected_jar() {
        let dir = tempfile::tempdir().unwrap();
        let version = crate::version::game_version("26.4").unwrap();
        let error = Assets::cached(version, dir.path()).unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(version.server_sha1), "{message}");
        assert!(
            message.contains(&format!("mojang_{}.jar", version.id)),
            "{message}"
        );
    }
}
