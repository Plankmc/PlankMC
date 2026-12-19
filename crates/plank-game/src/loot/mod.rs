//! Loot tables: conditions, functions and Plank's own random sequences (D16).
//!
//! The 1201 block tables of `loot_blocks.json` are decoded once ([`block_table`]) into the
//! model of [`table`] and rolled by [`eval`] with vanilla's random algorithms ([`random`]).
//! [`drops`] turns the results into [`WorldEvent::SpawnItem`](crate::world::events::WorldEvent)
//! records the application spawns as item entities, and handles the drops that do not come
//! from loot tables (container contents, the creative shulker box).
//!
//! Entity and gift tables (M11a): [`entity`]. Container tables (`chests/`, `barrels/`,
//! `dispensers/`, `pots/`) live in the same registry and fill containers through [`container`].
//!
//! No explosions exist yet, so `survives_explosion` and `explosion_decay` always pass.
//! Experience orbs and infested blocks' silverfish are not spawned (M10/M11).

pub mod components;
pub mod container;
pub mod drops;
pub mod entity;
pub mod eval;
pub mod fishing;
pub mod random;
pub mod table;
pub mod trial_chamber;

use std::collections::HashMap;
use std::sync::OnceLock;

pub use drops::{Breaker, DropRandom, drop_resources, pop_resource, resolve_drop_resources};
pub use table::LootTable;

/// The decoded block tables, by block registry id, and the decoding failures.
#[derive(Debug, Default)]
pub struct BlockTables {
    by_block: HashMap<u32, LootTable>,
    errors: Vec<String>,
}

impl BlockTables {
    /// The table of block `block` (registry id).
    pub fn get(&self, block: u32) -> Option<&LootTable> {
        self.by_block.get(&block)
    }

    /// Number of decoded tables.
    pub fn len(&self) -> usize {
        self.by_block.len()
    }

    /// Whether no table decoded.
    pub fn is_empty(&self) -> bool {
        self.by_block.is_empty()
    }

    /// Tables that failed to decode (`id: reason`); empty for the shipped data.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// The block registry ids that have a decoded table.
    pub fn blocks(&self) -> Vec<u32> {
        self.by_block.keys().copied().collect()
    }
}

/// The empty loot table (`minecraft:empty`): no pools, no drops.
static EMPTY_TABLE: LootTable = LootTable {
    pools: Vec::new(),
    modifier: Vec::new(),
    random_sequence: None,
};

/// The loot table `id` (`minecraft:loot_table` registry): an entity, gift, fishing or
/// container table, a trial chamber table, a block table (`minecraft:blocks/<name>`), or the
/// empty table. `None` for an id Plank does not ship.
pub fn table_by_id(id: &str) -> Option<&'static LootTable> {
    if id == "minecraft:empty" {
        return Some(&EMPTY_TABLE);
    }
    if let Some(table) = entity::entity_tables().get(id) {
        return Some(table);
    }
    if let Some(table) = trial_chamber::table(id) {
        return Some(table);
    }
    let path = id.strip_prefix("minecraft:blocks/")?;
    let block = plank_data::blocks::block_in_version(&format!("minecraft:{path}"))?;
    let index = plank_data::blocks::block_index(block.default_state)?;
    block_tables().get(u32::try_from(index).ok()?)
}

/// Every loot table id Plank ships, sorted (the `/loot` argument's suggestions).
pub fn table_ids() -> Vec<String> {
    let mut out = entity::entity_tables().ids();
    out.push("minecraft:empty".to_owned());
    out.extend(trial_chamber::ids());
    let blocks = plank_data::registry::static_registry("minecraft:block");
    for block in block_tables().blocks() {
        if let Some(name) = blocks.and_then(|registry| registry.entry(block)) {
            out.push(format!(
                "minecraft:blocks/{}",
                name.strip_prefix("minecraft:").unwrap_or(name)
            ));
        }
    }
    out.sort();
    out
}

/// Every block table, decoded on first use.
pub fn block_tables() -> &'static BlockTables {
    block_tables_of(plank_data::game_data::current())
}

/// Every block table of `version`, decoded on first use.
pub fn block_tables_of(version: plank_data::GameVersion) -> &'static BlockTables {
    static TABLES: [OnceLock<BlockTables>; 2] = [OnceLock::new(), OnceLock::new()];
    let slot = match version {
        plank_data::GameVersion::V26_3 => &TABLES[0],
        plank_data::GameVersion::V26_4 => &TABLES[1],
    };
    slot.get_or_init(|| {
        plank_data::game_data::with_version(version, || {
            decode_block_tables(crate::embedded::loot_blocks_json(version))
        })
    })
}

/// Decodes a `loot_blocks.json` document.
pub fn decode_block_tables(json: &str) -> BlockTables {
    let mut out = BlockTables::default();
    let document: serde_json::Value = match serde_json::from_str(json) {
        Ok(document) => document,
        Err(e) => {
            out.errors.push(format!("loot_blocks.json: {e}"));
            return out;
        }
    };
    let empty = serde_json::Map::new();
    let predicates = document
        .get("predicates")
        .and_then(serde_json::Value::as_object)
        .unwrap_or(&empty);
    let Some(tables) = document
        .get("tables")
        .and_then(serde_json::Value::as_object)
    else {
        out.errors.push("loot_blocks.json: no tables".to_owned());
        return out;
    };
    for (id, value) in tables {
        let block = id
            .strip_prefix("minecraft:blocks/")
            .map(|path| format!("minecraft:{path}"))
            .and_then(|name| plank_data::blocks::block_in_version(&name))
            .and_then(|b| plank_data::blocks::block_index(b.default_state))
            .and_then(|i| u32::try_from(i).ok());
        let Some(block) = block else {
            out.errors.push(format!("{id}: no such block"));
            continue;
        };
        match table::decode_table(value, predicates) {
            Ok(table) => {
                out.by_block.insert(block, table);
            }
            Err(e) => out.errors.push(format!("{id}: {e}")),
        }
    }
    out
}

/// The loot table of the block of `state` (`Block.getLootTable`): `minecraft:blocks/<name>`,
/// absent for blocks without one (air, fluids, bedrock, ...).
pub fn block_table(state: u16) -> Option<&'static LootTable> {
    let block = plank_data::blocks::block_index(state).and_then(|i| u32::try_from(i).ok())?;
    block_tables().get(block)
}

#[cfg(test)]
pub(crate) mod tests;
