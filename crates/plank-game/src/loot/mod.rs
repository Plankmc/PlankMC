//! Loot tables: conditions, functions and Plank's own random sequences (D16).
//!
//! The loot tables are read from the official server jar at start-up ([`installed`]). The
//! block tables are decoded at the first use ([`block_table`]) into the model of [`table`]
//! and rolled by [`eval`] with vanilla's random algorithms ([`random`]).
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
pub mod installed;
pub mod interact;
pub mod random;
pub mod table;
pub mod trial_chamber;
pub mod validate;

use std::collections::HashMap;

use serde_json::{Map, Value};

pub use drops::{Breaker, DropRandom, drop_resources, pop_resource, resolve_drop_resources};
pub use installed::validate_installed;
pub use table::LootTable;

use crate::world::BlockWorld;

/// Rolls with the sequence `id` of the server's store: its generator is copied out while `roll`
/// draws from it and written back after. `roll` only reads the world, so nothing else can draw
/// meanwhile, and the store itself never leaves the context.
pub(crate) fn with_sequence<R>(
    world: &mut dyn BlockWorld,
    id: &str,
    roll: impl FnOnce(&dyn BlockWorld, &mut dyn random::RandomSource) -> R,
) -> R {
    let mut generator = world.context().loot_sequences.get(id).clone();
    let out = roll(world.as_dyn(), &mut generator);
    *world.context().loot_sequences.get(id) = generator;
    out
}

/// The decoded block tables, by block registry id, and the decoding failures.
#[derive(Debug, Default)]
pub struct BlockTables {
    by_block: HashMap<u32, LootTable>,
    /// The blocks that drop the table of another block, with that block
    /// ([`standing_block_name`]).
    borrowed: HashMap<u32, u32>,
    /// The built-in predicates these tables name, which an inline table may name too.
    predicates: Map<String, Value>,
    errors: Vec<String>,
}

impl BlockTables {
    /// The table of block `block` (registry id).
    pub fn get(&self, block: u32) -> Option<&LootTable> {
        self.by_block.get(&block)
    }

    /// The block whose table block `block` drops: itself, or the standing block of a wall
    /// block. `None` for a block without loot.
    pub fn source(&self, block: u32) -> Option<u32> {
        if self.by_block.contains_key(&block) {
            return Some(block);
        }
        self.borrowed.get(&block).copied()
    }

    /// Number of decoded tables.
    pub fn len(&self) -> usize {
        self.by_block.len()
    }

    /// Whether no table decoded.
    pub fn is_empty(&self) -> bool {
        self.by_block.is_empty()
    }

    /// Tables that failed to decode (`id: reason`); empty after a successful start.
    pub fn errors(&self) -> &[String] {
        &self.errors
    }

    /// The block registry ids that have a decoded table.
    pub fn blocks(&self) -> Vec<u32> {
        self.by_block.keys().copied().collect()
    }
}

/// The built-in `minecraft:predicate` entry `id`, from those the loot tables and the
/// context providers name (every predicate the built-in pack has is one of them).
fn builtin_predicate(id: &str) -> Option<Value> {
    plank_data::providers::predicate(id)
        .and_then(|text| serde_json::from_str(text).ok())
        .or_else(|| block_tables().predicates.get(id).cloned())
        .or_else(|| entity::entity_tables().predicates.get(id).cloned())
}

/// The loot table `id` (`minecraft:loot_table` registry): an entity, gift, fishing or
/// container table, a trial chamber table, or a block table (`minecraft:blocks/<name>`).
/// `None` for an id Plank does not load (including `minecraft:empty`, which is no registered
/// table: a `DeathLootTable` naming it rolls nothing through the load path instead).
pub fn table_by_id(id: &str) -> Option<&'static LootTable> {
    let id = &*plank_data::registry::full_name(id);
    if let Some(table) = entity::entity_tables().registered(id) {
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

/// Every loot table id Plank loads, sorted (the `/loot` argument's suggestions).
pub fn table_ids() -> Vec<String> {
    let mut out = entity::entity_tables().ids();
    out.extend(trial_chamber::ids());
    out.extend(entity::entity_tables().reward_ids().cloned());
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
    installed::block_tables(version)
}

/// The standing block of a wall block, by name: `minecraft:wall_torch` is `minecraft:torch` on
/// a wall, `minecraft:oak_wall_sign` is `minecraft:oak_sign`. The game gives a wall block the
/// loot table of its standing block in code (`Blocks.wallVariant`), so the data has no table
/// under the wall block's own name. `None` for a name without `wall_`.
fn standing_block_name(name: &str) -> Option<String> {
    name.contains("wall_")
        .then(|| name.replacen("wall_", "", 1))
}

/// The block whose loot table the block of `state` drops, by registry id: itself, or the
/// standing block of a wall block. `None` for blocks without loot.
pub fn block_table_source(state: u16) -> Option<u32> {
    let block = plank_data::blocks::block_index(state).and_then(|i| u32::try_from(i).ok())?;
    block_tables().source(block)
}

/// The state whose loot a broken block of `state` gives: a moving piston gives that of the
/// block it carries, rolled as that block (`MovingPistonBlock.getDrops`); every other block its
/// own. `/loot ... mine` does not ask this: it takes the block's own table, and a moving piston
/// has none.
pub fn dropping_state(state: u16, block_entity: Option<&plank_world::BlockEntity>) -> u16 {
    if crate::blocks::families::state::name(state) != "minecraft:moving_piston" {
        return state;
    }
    block_entity
        .and_then(|entity| crate::piston::moving::MovingPiston::decode(&entity.nbt))
        .map_or(state, |moving| moving.moved_state)
}

/// The loot table of the block of `state` (`Block.getLootTable`): `minecraft:blocks/<name>`,
/// the standing block's for a wall block, absent for blocks without one (air, fluids,
/// bedrock, ...).
pub fn block_table(state: u16) -> Option<&'static LootTable> {
    block_tables().get(block_table_source(state)?)
}

#[cfg(test)]
mod jar_tests;
#[cfg(test)]
mod plant_drop_tests;
#[cfg(test)]
pub(crate) mod tests;
