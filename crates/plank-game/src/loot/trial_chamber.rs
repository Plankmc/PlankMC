//! The trial chamber reward loot tables (`chests/trial_chambers/reward*`), shipped as data for
//! the vaults that eject from them.
//!
//! They are decoded with the entity-table decoder (a chest table has no entity parameters) and
//! looked up by id, both by the vault and by [`super::eval`] when a table entry rolls another
//! table. A table whose functions Plank's loot engine does not support is skipped: the two
//! `rare` tables use `set_damage`, `enchant_with_levels` and `set_enchantments`, so a vault
//! rolling the rare branch of a reward table gets nothing from it.

use std::sync::OnceLock;

use super::table::{LootTable, decode_entity_table};

/// The shipped tables, in the shape of `loot_blocks.json`.
const TABLES_JSON: &str = include_str!("trial_chamber.json");

/// The trial chamber reward table `id`.
pub fn table(id: &str) -> Option<&'static LootTable> {
    tables()
        .iter()
        .find(|(key, _)| key == id)
        .map(|(_, table)| table)
}

fn tables() -> &'static Vec<(String, LootTable)> {
    static TABLES: OnceLock<Vec<(String, LootTable)>> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut out = Vec::new();
        let Ok(document) = serde_json::from_str::<serde_json::Value>(TABLES_JSON) else {
            return out;
        };
        let predicates = document
            .get("predicates")
            .and_then(serde_json::Value::as_object)
            .cloned()
            .unwrap_or_default();
        let Some(tables) = document
            .get("tables")
            .and_then(serde_json::Value::as_object)
        else {
            return out;
        };
        for (id, value) in tables {
            if let Ok(table) = decode_entity_table(value, &predicates) {
                out.push((id.clone(), table));
            }
        }
        out
    })
}
