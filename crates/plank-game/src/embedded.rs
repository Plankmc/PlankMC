//! Game data embedded in the binary, copied from `data/<version>/` by `cargo xtask codegen`.
//!
//! The shapes are described in `xtask/src/extract_game.rs`.

/// Every vanilla recipe keyed by id, in registry order (`recipes.json`).
pub const RECIPES_JSON: &str = include_str!("generated/recipes.json");

/// Recipe id to the criteria that unlock it, in recipe registry order (`recipe_unlocks.json`).
pub const RECIPE_UNLOCKS_JSON: &str = include_str!("generated/recipe_unlocks.json");

/// Block loot tables and the predicates they reference by id (`loot_blocks.json`).
pub const LOOT_BLOCKS_JSON: &str = include_str!("generated/loot_blocks.json");
