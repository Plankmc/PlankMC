//! Game data embedded in the binary, copied from `data/<version>/` by `cargo xtask codegen`.
//!
//! The shapes are described in `xtask/src/extract_game.rs`. Every data set exists once per
//! supported version and is selected by [`plank_data::GameVersion`].

use plank_data::GameVersion;

/// Every vanilla recipe keyed by id, in registry order (`recipes.json`).
pub const RECIPES_JSON_26_3: &str = include_str!("generated/recipes_26_3.json");
/// The 26.4 counterpart of [`RECIPES_JSON_26_3`].
pub const RECIPES_JSON_26_4: &str = include_str!("generated/recipes_26_4.json");

/// Recipe id to the criteria that unlock it, in recipe registry order (`recipe_unlocks.json`).
pub const RECIPE_UNLOCKS_JSON_26_3: &str = include_str!("generated/recipe_unlocks_26_3.json");
/// The 26.4 counterpart of [`RECIPE_UNLOCKS_JSON_26_3`].
pub const RECIPE_UNLOCKS_JSON_26_4: &str = include_str!("generated/recipe_unlocks_26_4.json");

/// Every vanilla advancement keyed by id (`advancements.json`).
pub const ADVANCEMENTS_JSON_26_3: &str = include_str!("generated/advancements_26_3.json");
/// The 26.4 counterpart of [`ADVANCEMENTS_JSON_26_3`].
pub const ADVANCEMENTS_JSON_26_4: &str = include_str!("generated/advancements_26_4.json");

/// Block loot tables and the predicates they reference by id (`loot_blocks.json`).
pub const LOOT_BLOCKS_JSON_26_3: &str = include_str!("generated/loot_blocks_26_3.json");
/// The 26.4 counterpart of [`LOOT_BLOCKS_JSON_26_3`].
pub const LOOT_BLOCKS_JSON_26_4: &str = include_str!("generated/loot_blocks_26_4.json");

/// Entity loot tables (`loot_table/entities/`, ids `minecraft:entities/...`) and the predicates
/// they reference by id (`loot_entities.json`), in the shape of [`LOOT_BLOCKS_JSON_26_3`].
pub const LOOT_ENTITIES_JSON_26_3: &str = include_str!("generated/loot_entities_26_3.json");
/// The 26.4 counterpart of [`LOOT_ENTITIES_JSON_26_3`].
pub const LOOT_ENTITIES_JSON_26_4: &str = include_str!("generated/loot_entities_26_4.json");

/// Container loot tables (`loot_table/chests/`, `barrels/`, `dispensers/` and `pots/`, ids
/// `minecraft:chests/...`) and the predicates they reference by id (`loot_chests.json`), in the
/// shape of [`LOOT_BLOCKS_JSON_26_3`].
pub const LOOT_CHESTS_JSON_26_3: &str = include_str!("generated/loot_chests_26_3.json");
/// The 26.4 counterpart of [`LOOT_CHESTS_JSON_26_3`].
pub const LOOT_CHESTS_JSON_26_4: &str = include_str!("generated/loot_chests_26_4.json");

/// The recipes document of `version`.
pub fn recipes_json(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => RECIPES_JSON_26_3,
        GameVersion::V26_4 => RECIPES_JSON_26_4,
    }
}

/// The recipe unlock document of `version`.
pub fn recipe_unlocks_json(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => RECIPE_UNLOCKS_JSON_26_3,
        GameVersion::V26_4 => RECIPE_UNLOCKS_JSON_26_4,
    }
}

/// The advancements document of `version`.
pub fn advancements_json(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => ADVANCEMENTS_JSON_26_3,
        GameVersion::V26_4 => ADVANCEMENTS_JSON_26_4,
    }
}

/// The block loot document of `version`.
pub fn loot_blocks_json(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => LOOT_BLOCKS_JSON_26_3,
        GameVersion::V26_4 => LOOT_BLOCKS_JSON_26_4,
    }
}

/// The entity loot document of `version`.
pub fn loot_entities_json(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => LOOT_ENTITIES_JSON_26_3,
        GameVersion::V26_4 => LOOT_ENTITIES_JSON_26_4,
    }
}

/// The container loot document of `version`.
pub fn loot_chests_json(version: GameVersion) -> &'static str {
    match version {
        GameVersion::V26_3 => LOOT_CHESTS_JSON_26_3,
        GameVersion::V26_4 => LOOT_CHESTS_JSON_26_4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entity_loot_tables_are_well_formed() {
        for version in plank_data::game_version::ALL {
            let document: serde_json::Value =
                serde_json::from_str(loot_entities_json(version)).unwrap();
            let tables = document["tables"].as_object().unwrap();
            assert!(document["predicates"].is_object());
            for (id, table) in tables {
                assert!(id.starts_with("minecraft:entities/"), "{version}: {id}");
                assert_eq!(table["type"], "minecraft:entity", "{version}: {id}");
                assert_eq!(table["random_sequence"], id.as_str(), "{version}: {id}");
            }
            for id in [
                "minecraft:entities/zombie",
                "minecraft:entities/skeleton",
                "minecraft:entities/creeper",
                "minecraft:entities/cow",
                "minecraft:entities/sheep/white",
            ] {
                assert!(tables.contains_key(id), "{version}: {id}");
            }
        }
    }
}
