//! Worldgen data (M12, layer 1): the data-driven world generation registries.
//!
//! `cargo xtask extract-data` copies every entry of these registries out of the vanilla data
//! pack (`data/minecraft/worldgen/**`) into `data/<version>/worldgen/*.json`; the tables here
//! hold each entry as minified JSON, as the data pack writes it. They are data, not behaviour:
//! the noise primitives, density functions, biome source, surface rules, carvers, features and
//! structures of the later M12 layers decode and interpret them. This module only stores and
//! looks them up.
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
//! * [`biome_generation_settings`]: bootstrap-only ordered carver and placed-feature lists.

#[rustfmt::skip]
#[path = "generated/worldgen.rs"]
mod generated;

use std::collections::HashMap;
use std::sync::OnceLock;

pub use generated::{
    BIOME_GENERATION_SETTINGS, CARVERS, DENSITY_FUNCTIONS, FEATURES, MATERIAL_CONDITIONS,
    MATERIAL_RULES, MULTI_NOISE_BIOME_SOURCE_PARAMETER_LISTS, NOISE_SETTINGS, NOISES,
    PLACED_FEATURES, PROCESSOR_LISTS, STRUCTURE_SETS, STRUCTURES, TEMPLATE_POOLS,
};

/// Finds the minified JSON of `id` in a `(id, json)` table sorted by id (byte order).
fn find(table: &'static [(&'static str, &'static str)], id: &str) -> Option<&'static str> {
    table
        .binary_search_by(|(entry, _)| entry.cmp(&id))
        .ok()
        .map(|index| table[index].1)
}

/// The JSON of the `minecraft:worldgen/noise_settings` entry `id` (e.g. `minecraft:overworld`).
pub fn noise_settings(id: &str) -> Option<&'static str> {
    find(NOISE_SETTINGS, id)
}

/// The JSON of the `minecraft:worldgen/density_function` entry `id`
/// (e.g. `minecraft:overworld/factor`).
pub fn density_function(id: &str) -> Option<&'static str> {
    find(DENSITY_FUNCTIONS, id)
}

/// The JSON of the `minecraft:worldgen/noise` entry `id` (e.g. `minecraft:temperature`).
pub fn noise(id: &str) -> Option<&'static str> {
    find(NOISES, id)
}

/// The JSON of the `minecraft:worldgen/multi_noise_biome_source_parameter_list` entry `id`
/// (e.g. `minecraft:overworld`).
pub fn multi_noise_biome_source_parameter_list(id: &str) -> Option<&'static str> {
    find(MULTI_NOISE_BIOME_SOURCE_PARAMETER_LISTS, id)
}

/// The JSON of the `minecraft:worldgen/material_rule` entry `id` (a surface rule, e.g.
/// `minecraft:overworld`).
pub fn material_rule(id: &str) -> Option<&'static str> {
    find(MATERIAL_RULES, id)
}

/// The JSON of the `minecraft:worldgen/material_condition` entry `id` (a surface rule condition,
/// e.g. `minecraft:on_floor`).
pub fn material_condition(id: &str) -> Option<&'static str> {
    find(MATERIAL_CONDITIONS, id)
}

/// The JSON of the `minecraft:worldgen/carver` entry `id` (e.g. `minecraft:cave`).
pub fn carver(id: &str) -> Option<&'static str> {
    find(CARVERS, id)
}

/// The JSON of the `minecraft:worldgen/feature` entry `id` (a configured feature, e.g.
/// `minecraft:oak`).
pub fn feature(id: &str) -> Option<&'static str> {
    find(FEATURES, id)
}

/// The JSON of the `minecraft:worldgen/placed_feature` entry `id` (e.g. `minecraft:ore_diamond`).
pub fn placed_feature(id: &str) -> Option<&'static str> {
    find(PLACED_FEATURES, id)
}

/// The ordered carver and placed-feature lists of the biome `id`.
pub fn biome_generation_settings(id: &str) -> Option<&'static str> {
    find(BIOME_GENERATION_SETTINGS, id)
}

/// The JSON of the `minecraft:worldgen/structure` entry `id` (e.g. `minecraft:ancient_city`).
pub fn structure(id: &str) -> Option<&'static str> {
    find(STRUCTURES, id)
}

/// The JSON of the `minecraft:worldgen/structure_set` entry `id` (e.g. `minecraft:villages`).
pub fn structure_set(id: &str) -> Option<&'static str> {
    find(STRUCTURE_SETS, id)
}

/// The JSON of the `minecraft:worldgen/template_pool` entry `id`
/// (e.g. `minecraft:village/plains/town_centers`).
pub fn template_pool(id: &str) -> Option<&'static str> {
    find(TEMPLATE_POOLS, id)
}

/// The JSON of the `minecraft:worldgen/processor_list` entry `id` (e.g.
/// `minecraft:fossil_rot`).
pub fn processor_list(id: &str) -> Option<&'static str> {
    find(PROCESSOR_LISTS, id)
}

/// The installed structure templates, by id.
static STRUCTURE_TEMPLATES: OnceLock<HashMap<String, String>> = OnceLock::new();

/// The dense-grid JSON of the structure template `id` (e.g. `minecraft:fossil/skull_1`), or
/// `{"missing":true}` for an id vanilla pools name that the jar does not hold.
///
/// The templates are installed at startup from the official server jar
/// ([`install_structure_templates`]).
pub fn structure_template(id: &str) -> Option<&'static str> {
    STRUCTURE_TEMPLATES.get()?.get(id).map(String::as_str)
}

/// The number of structure templates (missing ones included).
pub fn structure_template_count() -> usize {
    STRUCTURE_TEMPLATES.get().map_or(0, HashMap::len)
}

/// Every structure template id, in no particular order.
pub fn structure_template_ids() -> impl Iterator<Item = &'static str> {
    STRUCTURE_TEMPLATES
        .get()
        .into_iter()
        .flat_map(|index| index.keys().map(String::as_str))
}

/// Installs the structure templates read from the official server jar (idempotent: later calls
/// are ignored). Returns whether this call installed them.
pub fn install_structure_templates(entries: impl IntoIterator<Item = (String, String)>) -> bool {
    let index: HashMap<String, String> = entries.into_iter().collect();
    STRUCTURE_TEMPLATES.set(index).is_ok()
}

/// Whether the structure templates have been installed.
pub fn structure_templates_installed() -> bool {
    STRUCTURE_TEMPLATES.get().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every table, with the number of entries the vanilla data pack holds for 26.3.
    fn tables() -> [(&'static [(&'static str, &'static str)], usize); 13] {
        [
            (NOISE_SETTINGS, 7),
            (DENSITY_FUNCTIONS, 55),
            (NOISES, 64),
            (MULTI_NOISE_BIOME_SOURCE_PARAMETER_LISTS, 2),
            (MATERIAL_RULES, 42),
            (MATERIAL_CONDITIONS, 8),
            (CARVERS, 4),
            (FEATURES, 240),
            (PLACED_FEATURES, 273),
            (STRUCTURES, 52),
            (STRUCTURE_SETS, 21),
            (TEMPLATE_POOLS, 245),
            (PROCESSOR_LISTS, 40),
        ]
    }

    #[test]
    fn tables_are_sorted_and_complete() {
        for (table, len) in tables() {
            assert_eq!(table.len(), len);
            assert!(table.windows(2).all(|w| w[0].0 < w[1].0));
            for (id, json) in table {
                assert!(id.starts_with("minecraft:"), "{id}");
                assert!(!json.is_empty(), "{id}");
                assert_eq!(find(table, id), Some(*json));
            }
        }
    }

    #[test]
    fn structure_templates_are_complete() {
        // See `lang::tests::install`: this copy of the crate is not the one plank-mojang
        // depends on, so install locally.
        let assets = plank_mojang::testing::assets().expect("official server jar");
        let templates = assets
            .templates(&plank_mojang::TemplateSelection {
                features: FEATURES,
                template_pools: TEMPLATE_POOLS,
                structures: STRUCTURES,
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
        let temperature = noise("minecraft:temperature").unwrap();
        assert!(temperature.contains(r#""octave_count":6"#));
        assert!(temperature.contains(r#""base_amplitude":1.2453007926713473"#));
        assert!(noise("minecraft:not_a_noise").is_none());
    }

    #[test]
    fn biome_source_spot_values() {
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
        assert_eq!(BIOME_GENERATION_SETTINGS.len(), 67);
        assert!(
            BIOME_GENERATION_SETTINGS
                .windows(2)
                .all(|window| window[0].0 < window[1].0)
        );
        for (biome, json) in BIOME_GENERATION_SETTINGS {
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
    }
}
