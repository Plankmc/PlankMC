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

    /// What the loader yields must reproduce the committed tables exactly: every dynamic
    /// registry's id list in vanilla order, every synchronized entry in network order
    /// (parsed JSON compared, biomes keeping only their network fields), the canonical
    /// dimension type fields, and every synchronized registry's id translation.
    #[test]
    fn the_loader_matches_the_committed_tables() {
        crate::testing::install_registries().expect("official server jars");
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        for version in plank_data::game_version::ALL {
            let release = crate::version::game_version(version.name()).unwrap();
            let loaded = crate::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            assert_dynamic_matches(&root, version, &loaded);
            assert_synced_matches(version, &loaded);
            if version == plank_data::translation::canonical_version() {
                assert_dimension_matches(&loaded);
            }
        }
        assert_translations_match();
    }

    fn assert_dynamic_matches(
        root: &std::path::Path,
        version: plank_data::GameVersion,
        loaded: &LoadedRegistries,
    ) {
        let text = std::fs::read_to_string(
            root.join("data")
                .join(version.name())
                .join("dynamic_registries.json"),
        )
        .expect("committed dynamic registries");
        let value: Value = serde_json::from_str(&text).unwrap();
        let committed: BTreeMap<String, Vec<String>> = value
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, entries)| {
                (
                    name.clone(),
                    entries
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|entry| entry.as_str().unwrap().to_owned())
                        .collect(),
                )
            })
            .collect();
        let loaded_dynamic: BTreeMap<String, Vec<String>> =
            loaded.dynamic.iter().cloned().collect();
        assert_eq!(
            loaded_dynamic,
            committed,
            "{} dynamic registries",
            version.name()
        );
    }

    fn assert_synced_matches(version: plank_data::GameVersion, loaded: &LoadedRegistries) {
        let committed_synced = plank_data::registry::synced_registries(version);
        assert_eq!(loaded.synced.len(), committed_synced.len(), "{version}");
        let committed_data = plank_data::registry::registry_data_tables(version);
        assert_eq!(loaded.synced.len(), committed_data.len(), "{version}");
        for (((registry, entries), committed_registry), committed_entries) in loaded
            .synced
            .iter()
            .zip(committed_synced)
            .zip(committed_data)
        {
            assert_eq!(registry.as_str(), committed_registry.name, "{version}");
            assert_eq!(registry.as_str(), committed_entries.0, "{version}");
            assert_eq!(
                entries
                    .iter()
                    .map(|(id, _)| id.as_str())
                    .collect::<Vec<_>>(),
                committed_registry.entries,
                "{version} {registry}"
            );
            assert_eq!(
                entries.len(),
                committed_entries.1.len(),
                "{version} {registry}"
            );
            for ((id, json), (committed_id, committed_json)) in
                entries.iter().zip(committed_entries.1)
            {
                assert_eq!(id.as_str(), *committed_id);
                let parsed: Value = serde_json::from_str(json).unwrap();
                let committed_parsed: Value = serde_json::from_str(committed_json).unwrap();
                assert_eq!(parsed, committed_parsed, "{version} {registry} {id}");
            }
        }
    }

    fn assert_dimension_matches(loaded: &LoadedRegistries) {
        let committed = plank_data::dimension::DIMENSION_TYPES;
        assert_eq!(loaded.dimension_types.len(), committed.len());
        for (data, expected) in loaded.dimension_types.iter().zip(committed) {
            assert_eq!(data.name, expected.name);
            assert_eq!(data.min_y, expected.min_y, "{}", data.name);
            assert_eq!(data.height, expected.height, "{}", data.name);
            assert_eq!(
                data.logical_height, expected.logical_height,
                "{}",
                data.name
            );
            assert_eq!(data.has_skylight, expected.has_skylight, "{}", data.name);
            assert_eq!(data.has_ceiling, expected.has_ceiling, "{}", data.name);
            assert_eq!(
                data.coordinate_scale, expected.coordinate_scale,
                "{}",
                data.name
            );
            assert_eq!(data.fast_lava, expected.fast_lava, "{}", data.name);
            assert_eq!(
                data.water_evaporates, expected.water_evaporates,
                "{}",
                data.name
            );
        }
    }

    fn assert_translations_match() {
        let dynamic =
            plank_data::translation::dynamic_translations().expect("both releases installed");
        for name in plank_data::registry::synced_registry_names(
            plank_data::translation::canonical_version(),
        ) {
            let committed = plank_data::translation::registry(name)
                .unwrap_or_else(|| panic!("{name} has a committed translation"));
            let computed = dynamic
                .iter()
                .find(|table| table.registry == name)
                .unwrap_or_else(|| panic!("{name} has a computed translation"));
            assert_eq!(computed.to_26_3, committed.to_26_3, "{name}");
            assert_eq!(computed.from_26_3, committed.from_26_3, "{name}");
            assert_eq!(computed.only_26_4, committed.only_26_4, "{name}");
            assert_eq!(computed.only_26_3, committed.only_26_3, "{name}");
        }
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
