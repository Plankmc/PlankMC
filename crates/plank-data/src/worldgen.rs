//! Worldgen data (M12, layer 1): the data-driven world generation registries.
//!
//! The entries of these registries are read from the official server jar at startup
//! (`plank_mojang`) and installed with [`install_worldgen`]; the tables here hold each
//! entry as minified JSON, as the data pack writes it, and the biome generation
//! settings are derived from the biome files in the same pass. They are data, not
//! behaviour: the noise primitives, density functions, biome source, surface rules,
//! carvers, features and structures of the later M12 layers decode and interpret them.
//! This module only stores and looks them up.
//!
//! Every table exists once per supported version (ADR 0030 amendment A1, stage D1) and is
//! selected by [`crate::GameVersion`]: [`tables`] returns one version's set, and the free
//! functions used across the workspace read the version installed for the running server (see
//! [`crate::game_data`]).
//!
//! The registries are:
//!
//! * [`noise_settings`] (`minecraft:worldgen/noise_settings`): the settings of each noise
//!   generator (aquifer noise, the noise router, surface rule reference, spawn target).
//! * [`density_function`] (`minecraft:worldgen/density_function`): the density-function trees
//!   (splines, caches, shifted noises) the noise router names.
//! * [`noise`] (`minecraft:worldgen/noise`): the parameters of every named noise.
//! * [`multi_noise_biome_source_parameter_list`]
//!   (`minecraft:worldgen/multi_noise_biome_source_parameter_list`): the biome source preset.
//! * [`material_rule`] and [`material_condition`] (`minecraft:worldgen/material_rule` /
//!   `material_condition`): surface rules and the conditions they use (condition trees).
//! * [`carver`] (`minecraft:worldgen/carver`): configured carvers.
//! * [`feature`] and [`placed_feature`] (`minecraft:worldgen/feature` /
//!   `placed_feature`): configured and placed features.
//! * [`structure`] and [`structure_set`] (`minecraft:worldgen/structure` /
//!   `structure_set`): structures and their placement sets.
//! * [`template_pool`] (`minecraft:worldgen/template_pool`): jigsaw template pools.
//! * [`processor_list`] (`minecraft:worldgen/processor_list`): structure processor lists.
//! * [`structure_template`]: the structure templates the structures and configured features
//!   place, installed at startup from the official server jar (`plank_mojang`) because they are
//!   Mojang's creative content. Each entry is a dense grid: `size`, `palettes`, `grid` (one
//!   character per cell, two for palettes over 92 states, the first alphabet character, a
//!   space, meaning "no block"), `block_entities`, `entities`; NBT keeps its types through
//!   `{"@b": ..}` style wrappers. An id the jar lacks is `{"missing":true}`. See
//!   `plank-mojang`'s `templates` module for the exact format.
//! * [`biome_generation_settings`]: bootstrap-only ordered carver and placed-feature
//!   lists, derived from the biome files (see the module-level note above).

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::GameVersion;

/// One version's worldgen tables, each sorted by id (byte order).
#[derive(Debug)]
pub struct Tables {
    /// `minecraft:worldgen/noise_settings` entries.
    pub noise_settings: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/density_function` entries.
    pub density_functions: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/noise` entries.
    pub noises: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/multi_noise_biome_source_parameter_list` entries.
    pub multi_noise_biome_source_parameter_lists: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/material_rule` entries.
    pub material_rules: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/material_condition` entries.
    pub material_conditions: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/carver` entries.
    pub carvers: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/feature` entries.
    pub features: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/placed_feature` entries.
    pub placed_features: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/processor_list` entries.
    pub processor_lists: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/structure` entries.
    pub structures: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/structure_set` entries.
    pub structure_sets: &'static [(&'static str, &'static str)],
    /// `minecraft:worldgen/template_pool` entries.
    pub template_pools: &'static [(&'static str, &'static str)],
    /// Bootstrap biome generation settings.
    pub biome_generation_settings: &'static [(&'static str, &'static str)],
}

/// The worldgen tables of `version`, read from the official server jar and installed
/// at startup.
///
/// # Panics
/// Panics when `version`'s worldgen data has not been installed yet.
pub fn tables(version: GameVersion) -> &'static Tables {
    installed_worldgen(version).unwrap_or_else(|| {
        crate::registry::panic_not_installed(&format!(
            "the worldgen tables of {}",
            version.family()
        ))
    })
}

/// The worldgen tables of the version this server runs.
pub fn current_tables() -> &'static Tables {
    tables(crate::game_data::current())
}

/// One release's worldgen tables as read from its official server jar, before
/// installation: each registry's `(id, minified JSON)` entries, sorted by id (byte
/// order). The biome generation settings are the derived carver and placed-feature
/// lists of the biomes, in the same shape.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorldgenData {
    /// `minecraft:worldgen/noise_settings` entries.
    pub noise_settings: Vec<(String, String)>,
    /// `minecraft:worldgen/density_function` entries.
    pub density_functions: Vec<(String, String)>,
    /// `minecraft:worldgen/noise` entries.
    pub noises: Vec<(String, String)>,
    /// `minecraft:worldgen/multi_noise_biome_source_parameter_list` entries.
    pub multi_noise_biome_source_parameter_lists: Vec<(String, String)>,
    /// `minecraft:worldgen/material_rule` entries.
    pub material_rules: Vec<(String, String)>,
    /// `minecraft:worldgen/material_condition` entries.
    pub material_conditions: Vec<(String, String)>,
    /// `minecraft:worldgen/carver` entries.
    pub carvers: Vec<(String, String)>,
    /// `minecraft:worldgen/feature` entries.
    pub features: Vec<(String, String)>,
    /// `minecraft:worldgen/placed_feature` entries.
    pub placed_features: Vec<(String, String)>,
    /// `minecraft:worldgen/processor_list` entries.
    pub processor_lists: Vec<(String, String)>,
    /// `minecraft:worldgen/structure` entries.
    pub structures: Vec<(String, String)>,
    /// `minecraft:worldgen/structure_set` entries.
    pub structure_sets: Vec<(String, String)>,
    /// `minecraft:worldgen/template_pool` entries.
    pub template_pools: Vec<(String, String)>,
    /// Bootstrap biome generation settings.
    pub biome_generation_settings: Vec<(String, String)>,
}

/// The worldgen tables read from the official server jar, one slot per version.
static INSTALLED: [OnceLock<Tables>; 2] = [OnceLock::new(), OnceLock::new()];

fn installed_slot(version: GameVersion) -> &'static OnceLock<Tables> {
    match version {
        GameVersion::V26_3 => &INSTALLED[0],
        GameVersion::V26_4 => &INSTALLED[1],
    }
}

fn leak_entries(entries: Vec<(String, String)>) -> &'static [(&'static str, &'static str)] {
    let mut entries: Vec<(&'static str, &'static str)> = entries
        .into_iter()
        .map(|(id, json)| {
            (
                Box::leak(id.into_boxed_str()) as &'static str,
                Box::leak(json.into_boxed_str()) as &'static str,
            )
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    Box::leak(entries.into_boxed_slice())
}

/// Installs the worldgen tables of `version` read from its official server jar: the
/// thirteen worldgen registries and the biome generation settings, each `(id, JSON)`
/// sorted by id. Idempotent: the first install wins. Returns whether this call
/// installed them.
pub fn install_worldgen(version: GameVersion, data: WorldgenData) -> bool {
    let tables = Tables {
        noise_settings: leak_entries(data.noise_settings),
        density_functions: leak_entries(data.density_functions),
        noises: leak_entries(data.noises),
        multi_noise_biome_source_parameter_lists: leak_entries(
            data.multi_noise_biome_source_parameter_lists,
        ),
        material_rules: leak_entries(data.material_rules),
        material_conditions: leak_entries(data.material_conditions),
        carvers: leak_entries(data.carvers),
        features: leak_entries(data.features),
        placed_features: leak_entries(data.placed_features),
        processor_lists: leak_entries(data.processor_lists),
        structures: leak_entries(data.structures),
        structure_sets: leak_entries(data.structure_sets),
        template_pools: leak_entries(data.template_pools),
        biome_generation_settings: leak_entries(data.biome_generation_settings),
    };
    installed_slot(version).set(tables).is_ok()
}

/// The worldgen tables installed for `version`, if the jar data has been installed.
pub fn installed_worldgen(version: GameVersion) -> Option<&'static Tables> {
    installed_slot(version).get()
}

/// Finds the minified JSON of `id` in a `(id, json)` table sorted by id (byte order).
pub fn find(table: &'static [(&'static str, &'static str)], id: &str) -> Option<&'static str> {
    table
        .binary_search_by(|(entry, _)| entry.cmp(&id))
        .ok()
        .map(|index| table[index].1)
}

/// The JSON of the `minecraft:worldgen/noise_settings` entry `id` (e.g. `minecraft:overworld`).
pub fn noise_settings(id: &str) -> Option<&'static str> {
    find(current_tables().noise_settings, id)
}

/// The JSON of the `minecraft:worldgen/density_function` entry `id`
/// (e.g. `minecraft:overworld/factor`).
pub fn density_function(id: &str) -> Option<&'static str> {
    find(current_tables().density_functions, id)
}

/// The JSON of the `minecraft:worldgen/noise` entry `id` (e.g. `minecraft:temperature`).
pub fn noise(id: &str) -> Option<&'static str> {
    find(current_tables().noises, id)
}

/// The JSON of the `minecraft:worldgen/multi_noise_biome_source_parameter_list` entry `id`
/// (e.g. `minecraft:overworld`).
pub fn multi_noise_biome_source_parameter_list(id: &str) -> Option<&'static str> {
    find(
        current_tables().multi_noise_biome_source_parameter_lists,
        id,
    )
}

/// The JSON of the `minecraft:worldgen/material_rule` entry `id` (a surface rule, e.g.
/// `minecraft:overworld`).
pub fn material_rule(id: &str) -> Option<&'static str> {
    find(current_tables().material_rules, id)
}

/// The JSON of the `minecraft:worldgen/material_condition` entry `id` (a surface rule condition,
/// e.g. `minecraft:on_floor`).
pub fn material_condition(id: &str) -> Option<&'static str> {
    find(current_tables().material_conditions, id)
}

/// The JSON of the `minecraft:worldgen/carver` entry `id` (e.g. `minecraft:cave`).
pub fn carver(id: &str) -> Option<&'static str> {
    find(current_tables().carvers, id)
}

/// The JSON of the `minecraft:worldgen/feature` entry `id` (a configured feature, e.g.
/// `minecraft:oak`).
pub fn feature(id: &str) -> Option<&'static str> {
    find(current_tables().features, id)
}

/// The JSON of the `minecraft:worldgen/placed_feature` entry `id` (e.g. `minecraft:ore_diamond`).
pub fn placed_feature(id: &str) -> Option<&'static str> {
    find(current_tables().placed_features, id)
}

/// The ordered carver and placed-feature lists of the biome `id`.
pub fn biome_generation_settings(id: &str) -> Option<&'static str> {
    find(current_tables().biome_generation_settings, id)
}

/// The JSON of the `minecraft:worldgen/structure` entry `id` (e.g. `minecraft:ancient_city`).
pub fn structure(id: &str) -> Option<&'static str> {
    find(current_tables().structures, id)
}

/// The ids of the `minecraft:worldgen/structure` entries.
pub fn structure_ids() -> impl Iterator<Item = &'static str> {
    current_tables().structures.iter().map(|(id, _)| *id)
}

/// The JSON of the `minecraft:worldgen/structure_set` entry `id` (e.g. `minecraft:villages`).
pub fn structure_set(id: &str) -> Option<&'static str> {
    find(current_tables().structure_sets, id)
}

/// The JSON of the `minecraft:worldgen/template_pool` entry `id`
/// (e.g. `minecraft:village/plains/town_centers`).
pub fn template_pool(id: &str) -> Option<&'static str> {
    find(current_tables().template_pools, id)
}

/// The JSON of the `minecraft:worldgen/processor_list` entry `id` (e.g.
/// `minecraft:fossil_rot`).
pub fn processor_list(id: &str) -> Option<&'static str> {
    find(current_tables().processor_lists, id)
}

/// The installed structure templates, by id, separately for each version: the two releases
/// have different templates (16 of the built-in ones differ), and a process may serve or test
/// either one.
static STRUCTURE_TEMPLATES: [OnceLock<HashMap<String, String>>; 2] =
    [OnceLock::new(), OnceLock::new()];

/// The template slot of `version`.
fn template_slot(version: GameVersion) -> &'static OnceLock<HashMap<String, String>> {
    match version {
        GameVersion::V26_3 => &STRUCTURE_TEMPLATES[0],
        GameVersion::V26_4 => &STRUCTURE_TEMPLATES[1],
    }
}

/// The dense-grid JSON of the structure template `id` (e.g. `minecraft:fossil/skull_1`) of
/// the version this thread reads, or `{"missing":true}` for an id vanilla pools name that the
/// jar does not hold.
///
/// The templates are installed at startup from the official server jar
/// ([`install_structure_templates_for`]).
pub fn structure_template(id: &str) -> Option<&'static str> {
    structure_template_for(crate::game_data::current(), id)
}

/// [`structure_template`] for an explicit version.
pub fn structure_template_for(version: GameVersion, id: &str) -> Option<&'static str> {
    template_slot(version).get()?.get(id).map(String::as_str)
}

/// The number of structure templates (missing ones included) of the current version.
pub fn structure_template_count() -> usize {
    template_slot(crate::game_data::current())
        .get()
        .map_or(0, HashMap::len)
}

/// Every structure template id of the current version, in no particular order.
pub fn structure_template_ids() -> impl Iterator<Item = &'static str> {
    template_slot(crate::game_data::current())
        .get()
        .into_iter()
        .flat_map(|index| index.keys().map(String::as_str))
}

/// Installs the structure templates of the current version.
pub fn install_structure_templates(entries: impl IntoIterator<Item = (String, String)>) -> bool {
    install_structure_templates_for(crate::game_data::current(), entries)
}

/// Installs the structure templates of `version` read from its official server jar
/// (idempotent: later calls for the same version are ignored). Returns whether this call
/// installed them.
pub fn install_structure_templates_for(
    version: GameVersion,
    entries: impl IntoIterator<Item = (String, String)>,
) -> bool {
    let index: HashMap<String, String> = entries.into_iter().collect();
    template_slot(version).set(index).is_ok()
}

/// Whether the structure templates of the current version have been installed.
pub fn structure_templates_installed() -> bool {
    template_slot(crate::game_data::current()).get().is_some()
}

/// Whether the structure templates of `version` have been installed.
pub fn structure_templates_installed_for(version: GameVersion) -> bool {
    template_slot(version).get().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Installs both releases' worldgen tables read from the official server jars into
    /// this copy of the crate (in this crate's tests the copy plank-mojang installs into
    /// is a different one, as in the provider tests). The read tables are of the other
    /// copy's type; take them field by field.
    fn install() {
        for version in crate::game_version::ALL {
            let release =
                plank_mojang::game_version(version.release_name()).expect("a listed release");
            let loaded = plank_mojang::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            let read = loaded.worldgen;
            install_worldgen(
                version,
                WorldgenData {
                    noise_settings: read.noise_settings,
                    density_functions: read.density_functions,
                    noises: read.noises,
                    multi_noise_biome_source_parameter_lists: read
                        .multi_noise_biome_source_parameter_lists,
                    material_rules: read.material_rules,
                    material_conditions: read.material_conditions,
                    carvers: read.carvers,
                    features: read.features,
                    placed_features: read.placed_features,
                    processor_lists: read.processor_lists,
                    structures: read.structures,
                    structure_sets: read.structure_sets,
                    template_pools: read.template_pools,
                    biome_generation_settings: read.biome_generation_settings,
                },
            );
        }
    }

    /// Every table of `version`, with the number of entries the vanilla data pack holds.
    fn tables_of(
        version: GameVersion,
    ) -> Vec<(&'static [(&'static str, &'static str)], &'static str)> {
        let tables = tables(version);
        vec![
            (tables.noise_settings, "noise_settings"),
            (tables.density_functions, "density_function"),
            (tables.noises, "noise"),
            (
                tables.multi_noise_biome_source_parameter_lists,
                "multi_noise_biome_source_parameter_list",
            ),
            (tables.material_rules, "material_rule"),
            (tables.material_conditions, "material_condition"),
            (tables.carvers, "carver"),
            (tables.features, "feature"),
            (tables.placed_features, "placed_feature"),
            (tables.structures, "structure"),
            (tables.structure_sets, "structure_set"),
            (tables.template_pools, "template_pool"),
            (tables.processor_lists, "processor_list"),
        ]
    }

    #[test]
    fn tables_are_sorted_and_complete() {
        install();
        for version in crate::game_version::ALL {
            for (table, name) in tables_of(version) {
                assert!(!table.is_empty(), "{version}: {name}");
                assert!(
                    table.windows(2).all(|w| w[0].0 < w[1].0),
                    "{version}: {name} is not sorted"
                );
                for (id, json) in table {
                    assert!(id.starts_with("minecraft:"), "{version}: {id}");
                    assert!(!json.is_empty(), "{version}: {id}");
                    assert_eq!(find(table, id), Some(*json), "{version}: {id}");
                }
            }
        }
    }

    #[test]
    fn structure_templates_are_complete() {
        install();
        // See `lang::tests::install`: this copy of the crate is not the one plank-mojang
        // depends on, so install locally.
        let assets = plank_mojang::testing::assets().expect("official server jar");
        let tables = current_tables();
        let templates = assets
            .templates(&plank_mojang::TemplateSelection {
                features: tables.features,
                template_pools: tables.template_pools,
                structures: tables.structures,
            })
            .expect("structure templates");
        install_structure_templates(templates);
        // 1,477 structure templates (one missing from the jar) plus the 28 feature templates.
        assert_eq!(structure_template_count(), 1505);
        let missing = structure_template_ids()
            .filter(|id| structure_template(id) == Some(r#"{"missing":true}"#))
            .count();
        assert_eq!(missing, 1);
        let well = structure_template("minecraft:desert_well/well").unwrap();
        assert!(well.starts_with(r#"{"size":[5,7,5],"palettes":[["#));
        let village =
            structure_template("minecraft:village/plains/town_centers/plains_fountain_01").unwrap();
        assert!(village.contains(r#""grid":""#));
        assert!(structure_template("minecraft:nope").is_none());
    }

    #[test]
    fn noise_settings_spot_values() {
        install();
        let overworld = noise_settings("minecraft:overworld").unwrap();
        assert!(overworld.contains(r#""sea_level":63"#));
        assert!(overworld.contains(r#""default_block":"minecraft:stone""#));
        assert!(overworld.contains(r#""material_rule":"minecraft:overworld""#));
        assert!(overworld.contains(r#""height":384"#) && overworld.contains(r#""min_y":-64"#));
        assert_eq!(noise_settings("minecraft:overworld_caves"), None);
        assert!(noise_settings("minecraft:not_a_noise_settings").is_none());
    }

    #[test]
    fn density_function_spot_values() {
        install();
        let factor = density_function("minecraft:overworld/factor").unwrap();
        assert!(factor.contains(r#""type":"minecraft:cache""#));
        assert!(factor.contains(r#""coordinate":"minecraft:overworld/continents""#));
        let shift = density_function("minecraft:shift_x").unwrap();
        assert!(
            shift.contains(r#""type":"minecraft:shift_a""#)
                && shift.contains(r#""noise":"minecraft:offset""#)
        );
        assert!(density_function("minecraft:overworld/nonexistent").is_none());
    }

    #[test]
    fn noise_spot_values() {
        install();
        let temperature = noise("minecraft:temperature").unwrap();
        assert!(temperature.contains(r#""octave_count":6"#));
        assert!(temperature.contains(r#""base_amplitude":1.2453007926713473"#));
        assert!(noise("minecraft:not_a_noise").is_none());
    }

    #[test]
    fn biome_source_spot_values() {
        install();
        assert_eq!(
            multi_noise_biome_source_parameter_list("minecraft:overworld"),
            Some(r#"{"preset":"minecraft:overworld"}"#)
        );
        assert_eq!(
            multi_noise_biome_source_parameter_list("minecraft:nether"),
            Some(r#"{"preset":"minecraft:nether"}"#)
        );
    }

    #[test]
    fn surface_rules_spot_values() {
        install();
        let overworld = material_rule("minecraft:overworld").unwrap();
        assert!(overworld.contains(r#""type":"minecraft:sequence""#));
        assert!(overworld.contains("minecraft:bedrock_floor"));
        let on_floor = material_condition("minecraft:on_floor").unwrap();
        assert!(on_floor.contains(r#""type":"minecraft:stone_depth""#));
        let biome_default = material_rule("minecraft:overworld/biome_surface/default").unwrap();
        assert!(biome_default.contains(r#""result_state":"minecraft:grass_block""#));
    }

    #[test]
    fn carver_and_feature_spot_values() {
        install();
        let cave = carver("minecraft:cave").unwrap();
        assert!(
            cave.contains(r#""type":"minecraft:cave""#) && cave.contains(r#""probability":0.15"#)
        );
        let oak = feature("minecraft:oak").unwrap();
        assert!(
            oak.contains(r#""type":"minecraft:tree""#)
                && oak.contains(r#""id":"minecraft:oak_log""#)
        );
        let diamond = placed_feature("minecraft:ore_diamond").unwrap();
        assert!(diamond.contains(r#""feature":"minecraft:ore_diamond_small""#));
    }

    #[test]
    fn structure_spot_values() {
        install();
        let city = structure("minecraft:ancient_city").unwrap();
        assert!(city.contains(r#""type":"minecraft:jigsaw""#));
        assert!(city.contains(r#""start_pool":"minecraft:ancient_city/city_center""#));
        let villages = structure_set("minecraft:villages").unwrap();
        assert!(villages.contains(r#""spacing":34"#) && villages.contains(r#""separation":8"#));
        let pool = template_pool("minecraft:village/plains/town_centers").unwrap();
        assert!(pool.contains(r#""element_type":"minecraft:legacy_single_pool_element""#));
        assert_eq!(
            template_pool("minecraft:empty"),
            Some(r#"{"elements":[],"fallback":"minecraft:empty"}"#)
        );
    }

    #[test]
    fn biome_generation_settings_are_sorted_and_complete() {
        install();
        let settings_table = current_tables().biome_generation_settings;
        assert_eq!(settings_table.len(), 67);
        assert!(
            settings_table
                .windows(2)
                .all(|window| window[0].0 < window[1].0)
        );
        for (biome, json) in settings_table {
            let settings: serde_json::Value = serde_json::from_str(json).unwrap();
            let carvers = settings["carvers"].as_array().unwrap();
            let feature_steps = settings["features"].as_array().unwrap();
            for id in carvers.iter().map(|value| value.as_str().unwrap()) {
                assert!(carver(id).is_some(), "{biome} references missing {id}");
            }
            for id in feature_steps
                .iter()
                .flat_map(|step| step.as_array().unwrap())
                .map(|value| value.as_str().unwrap())
            {
                assert!(
                    placed_feature(id).is_some(),
                    "{biome} references missing {id}"
                );
            }
            assert_eq!(biome_generation_settings(biome), Some(*json));
        }
    }

    /// Every 26.3 table with the number of entries the vanilla 26.3 data pack holds.
    #[test]
    fn the_26_3_tables_have_their_vanilla_sizes() {
        install();
        let tables = tables(GameVersion::V26_3);
        for (table, len) in [
            (tables.noise_settings, 7),
            (tables.density_functions, 55),
            (tables.noises, 64),
            (tables.multi_noise_biome_source_parameter_lists, 2),
            (tables.material_rules, 42),
            (tables.material_conditions, 8),
            (tables.carvers, 4),
            (tables.features, 240),
            (tables.placed_features, 273),
            (tables.structures, 52),
            (tables.structure_sets, 21),
            (tables.template_pools, 245),
            (tables.processor_lists, 40),
        ] {
            assert_eq!(table.len(), len);
        }
    }

    const OVERWORLD_CARVERS: &[&str] = &[
        "minecraft:cave",
        "minecraft:cave_extra_underground",
        "minecraft:canyon",
    ];
    const BIOME_VEGETATION: &[(&str, &[&str])] = &[
        (
            "minecraft:plains",
            &[
                "minecraft:glow_lichen",
                "minecraft:patch_tall_grass_2",
                "minecraft:patch_bush",
                "minecraft:trees_plains",
                "minecraft:flower_plains",
                "minecraft:patch_grass_plain",
                "minecraft:brown_mushroom_normal",
                "minecraft:red_mushroom_normal",
                "minecraft:patch_pumpkin",
                "minecraft:patch_sugar_cane",
                "minecraft:patch_firefly_bush_near_water",
            ],
        ),
        (
            "minecraft:forest",
            &[
                "minecraft:glow_lichen",
                "minecraft:forest_flowers",
                "minecraft:trees_birch_and_oak_leaf_litter",
                "minecraft:patch_bush",
                "minecraft:flower_default",
                "minecraft:patch_grass_forest",
                "minecraft:brown_mushroom_normal",
                "minecraft:red_mushroom_normal",
                "minecraft:patch_pumpkin",
                "minecraft:patch_sugar_cane",
                "minecraft:patch_firefly_bush_near_water",
            ],
        ),
        (
            "minecraft:ocean",
            &[
                "minecraft:glow_lichen",
                "minecraft:trees_water",
                "minecraft:flower_default",
                "minecraft:patch_grass_badlands",
                "minecraft:brown_mushroom_normal",
                "minecraft:red_mushroom_normal",
                "minecraft:patch_pumpkin",
                "minecraft:patch_sugar_cane",
                "minecraft:patch_firefly_bush_near_water",
                "minecraft:seagrass_normal",
                "minecraft:kelp_cold",
            ],
        ),
        (
            "minecraft:deep_dark",
            &[
                "minecraft:glow_lichen",
                "minecraft:patch_tall_grass_2",
                "minecraft:trees_plains",
                "minecraft:flower_plains",
                "minecraft:patch_grass_plain",
                "minecraft:brown_mushroom_normal",
                "minecraft:red_mushroom_normal",
                "minecraft:patch_pumpkin",
            ],
        ),
        (
            "minecraft:lush_caves",
            &[
                "minecraft:glow_lichen",
                "minecraft:patch_tall_grass_2",
                "minecraft:lush_caves_ceiling_vegetation",
                "minecraft:cave_vines",
                "minecraft:lush_caves_clay",
                "minecraft:lush_caves_vegetation",
                "minecraft:rooted_azalea_tree",
                "minecraft:spore_blossom",
                "minecraft:classic_vines_cave_feature",
            ],
        ),
    ];

    #[test]
    fn overworld_biome_feature_order_matches_26_3() {
        install();
        crate::game_data::with_version(GameVersion::V26_3, || {
            for &(biome, vegetation) in BIOME_VEGETATION {
                let settings: serde_json::Value =
                    serde_json::from_str(biome_generation_settings(biome).unwrap()).unwrap();
                assert_eq!(
                    settings["carvers"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|value| value.as_str().unwrap())
                        .collect::<Vec<_>>(),
                    OVERWORLD_CARVERS
                );
                assert_eq!(
                    settings["features"][9]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|value| value.as_str().unwrap())
                        .collect::<Vec<_>>(),
                    vegetation
                );
            }
        });
    }
}
