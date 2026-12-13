//! Game data embedded in the binary, copied from `data/<version>/` by `cargo xtask codegen`.
//!
//! The shapes are described in `xtask/src/extract_game.rs`.

/// Every vanilla recipe keyed by id, in registry order (`recipes.json`).
pub const RECIPES_JSON: &str = include_str!("generated/recipes.json");

/// Recipe id to the criteria that unlock it, in recipe registry order (`recipe_unlocks.json`).
pub const RECIPE_UNLOCKS_JSON: &str = include_str!("generated/recipe_unlocks.json");

/// Every vanilla advancement keyed by id (`advancements.json`).
pub const ADVANCEMENTS_JSON: &str = include_str!("generated/advancements.json");

/// Block loot tables and the predicates they reference by id (`loot_blocks.json`).
pub const LOOT_BLOCKS_JSON: &str = include_str!("generated/loot_blocks.json");

/// Entity loot tables (`loot_table/entities/`, ids `minecraft:entities/...`) and the predicates
/// they reference by id (`loot_entities.json`), in the shape of [`LOOT_BLOCKS_JSON`].
pub const LOOT_ENTITIES_JSON: &str = include_str!("generated/loot_entities.json");

/// Container loot tables (`loot_table/chests/`, `barrels/`, `dispensers/` and `pots/`, ids
/// `minecraft:chests/...`) and the predicates they reference by id (`loot_chests.json`), in the
/// shape of [`LOOT_BLOCKS_JSON`].
pub const LOOT_CHESTS_JSON: &str = include_str!("generated/loot_chests.json");

#[cfg(test)]
mod tests {
    use super::LOOT_ENTITIES_JSON;

    #[test]
    fn entity_loot_tables_are_well_formed() {
        let document: serde_json::Value = serde_json::from_str(LOOT_ENTITIES_JSON).unwrap();
        let tables = document["tables"].as_object().unwrap();
        assert!(document["predicates"].is_object());
        for (id, table) in tables {
            assert!(id.starts_with("minecraft:entities/"), "{id}");
            assert_eq!(table["type"], "minecraft:entity", "{id}");
            assert_eq!(table["random_sequence"], id.as_str(), "{id}");
        }
        for id in [
            "minecraft:entities/zombie",
            "minecraft:entities/skeleton",
            "minecraft:entities/creeper",
            "minecraft:entities/cow",
            "minecraft:entities/sheep/white",
        ] {
            assert!(tables.contains_key(id), "{id}");
        }
    }
}
