//! The trial chamber reward and equipment loot tables (`chests/trial_chambers/reward*`,
//! `equipment/`), for the vaults that eject from them and the trial spawners that equip
//! their mobs.
//!
//! They are held with the entity tables (a chest table has no entity parameters) and
//! looked up by id, both by the vault and by [`super::eval`] when a table entry rolls another
//! table.

use super::entity::entity_tables;
use super::table::LootTable;

/// The ids of the trial chamber tables.
pub fn ids() -> Vec<String> {
    entity_tables().trial_chamber_ids()
}

/// The trial chamber reward or equipment table `id`.
pub fn table(id: &str) -> Option<&'static LootTable> {
    entity_tables().trial_chamber(id)
}
