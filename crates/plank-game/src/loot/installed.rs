//! The loot tables installed from the official server jar: the start-up validation
//! and the build of the maps at first use.
//!
//! The installed form is packed blocks per version (see `plank_data::loot`).
//! Starting the server only validates them ([`validate_installed`]): every table and
//! trial spawner config is streamed out, decoded on its own and dropped, so an idle
//! server carries no decoded loot. The first lookup takes its block out and builds
//! the map; once it stands, every lookup is a lock-free read.

use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use plank_data::GameVersion;
use plank_data::loot::{BLOCK_TABLES, OTHER_TABLES, PackedTables, Slot, TRIAL_SPAWNERS};
use plank_data::packed::unpack_entries;
use serde_json::{Map, Value};

use super::BlockTables;
use super::entity::EntityTables;
use super::table::{LootTable, decode_entity_table, decode_table};
use crate::block_entity::trial_spawner::registry;

/// The index of `version` in the per-version slots.
fn index(version: GameVersion) -> usize {
    match version {
        GameVersion::V26_3 => 0,
        GameVersion::V26_4 => 1,
    }
}

/// The lock that serializes the first builds of `version`: threads that arrive while
/// one is running wait here, so none of them can find a hand-over slot already
/// emptied by a build it cannot see yet. Taken only on the way into a build and by
/// the start-up validation.
pub(crate) fn build_lock(version: GameVersion) -> MutexGuard<'static, ()> {
    static LOCKS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
    LOCKS[index(version)]
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// The block table map of `version`, once built.
pub(super) fn block_slot(version: GameVersion) -> &'static OnceLock<BlockTables> {
    static TABLES: [OnceLock<BlockTables>; 2] = [OnceLock::new(), OnceLock::new()];
    &TABLES[index(version)]
}

/// The map of every other table of `version`, once built.
pub(super) fn entity_slot(version: GameVersion) -> &'static OnceLock<EntityTables> {
    static TABLES: [OnceLock<EntityTables>; 2] = [OnceLock::new(), OnceLock::new()];
    &TABLES[index(version)]
}

/// The message of loot asked for before it was handed over.
pub(crate) fn not_installed(version: GameVersion) -> String {
    format!(
        "the loot of {} was read before it was installed: server start-up loads it from the \
         official server jar; tests call plank_mojang::testing::install_registries()",
        version.family()
    )
}

/// Why the build of one group of tables of `version` failed, once it has: the block
/// is gone then, and every later caller is told the first cause.
fn block_failure(version: GameVersion) -> &'static OnceLock<String> {
    static FAILURES: [OnceLock<String>; 2] = [OnceLock::new(), OnceLock::new()];
    &FAILURES[index(version)]
}

/// [`block_failure`] of the other tables.
fn entity_failure(version: GameVersion) -> &'static OnceLock<String> {
    static FAILURES: [OnceLock<String>; 2] = [OnceLock::new(), OnceLock::new()];
    &FAILURES[index(version)]
}

/// The map in `slot`, built under `version`'s build lock from the installed block on
/// first use; the block is freed with the build. A failed build is kept in `failure`
/// and returned to this and every later caller. A block that was never installed is
/// an error too, but is not kept.
fn first_use<B, T>(
    version: GameVersion,
    slot: &'static OnceLock<T>,
    failure: &'static OnceLock<String>,
    installed: &Slot<B>,
    build: impl FnOnce(&B) -> Result<T, String>,
) -> Result<&'static T, String> {
    if let Some(built) = slot.get() {
        return Ok(built);
    }
    let _guard = build_lock(version);
    if let Some(built) = slot.get() {
        return Ok(built);
    }
    if let Some(error) = failure.get() {
        return Err(error.clone());
    }
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let block = installed
        .take(version)
        .ok_or_else(|| not_installed(version))?;
    let built = plank_data::game_data::with_version(version, || build(&block))
        .map_err(|error| failure.get_or_init(|| error).clone())?;
    Ok(slot.get_or_init(|| built))
}

/// The block tables of `version`, built on first use, with the failure returned.
///
/// # Errors
///
/// Naming the first table that does not decode, or when nothing was installed.
pub fn try_block_tables(version: GameVersion) -> Result<&'static BlockTables, String> {
    first_use(
        version,
        block_slot(version),
        block_failure(version),
        &BLOCK_TABLES,
        |packed| {
            let built = build_block_tables(packed);
            built.errors.first().cloned().map_or(Ok(built), Err)
        },
    )
}

/// Every other table of `version`, built on first use, with the failure returned.
///
/// # Errors
///
/// As [`try_block_tables`].
pub fn try_entity_tables(version: GameVersion) -> Result<&'static EntityTables, String> {
    first_use(
        version,
        entity_slot(version),
        entity_failure(version),
        &OTHER_TABLES,
        |packed| {
            let built = build_entity_tables(packed);
            built.errors.first().cloned().map_or(Ok(built), Err)
        },
    )
}

/// [`try_block_tables`] for the lookups, which have no way to report a failure.
pub(super) fn block_tables(version: GameVersion) -> &'static BlockTables {
    try_block_tables(version).unwrap_or_else(|error| panic!("{error}"))
}

/// [`try_entity_tables`] for the lookups.
pub(super) fn entity_tables(version: GameVersion) -> &'static EntityTables {
    try_entity_tables(version).unwrap_or_else(|error| panic!("{error}"))
}

/// The predicates of one packed block, by id.
fn predicates_of(block: &[u8]) -> Result<Map<String, Value>, String> {
    unpack_entries(block).map(parse_entry).collect()
}

/// Parses one streamed entry, naming it in a failure.
fn parse_entry(entry: Result<(String, String), String>) -> Result<(String, Value), String> {
    let (id, text) = entry?;
    let value = serde_json::from_str(&text).map_err(|e| format!("{id}: invalid JSON: {e}"))?;
    Ok((id, value))
}

/// Decodes one block table: the block's registry id and its table.
pub(super) fn decode_block(
    id: &str,
    value: &Value,
    predicates: &Map<String, Value>,
) -> Result<(u32, LootTable), String> {
    let block = id
        .strip_prefix("minecraft:blocks/")
        .map(|path| format!("minecraft:{path}"))
        .and_then(|name| plank_data::blocks::block_in_version(&name))
        .and_then(|b| plank_data::blocks::block_index(b.default_state))
        .and_then(|i| u32::try_from(i).ok())
        .ok_or_else(|| format!("{id}: no such block"))?;
    let table = decode_table(value, predicates).map_err(|e| format!("{id}: {e}"))?;
    Ok((block, table))
}

/// Builds the block table map of one packed group; failures are collected.
pub(super) fn build_block_tables(packed: &PackedTables) -> BlockTables {
    let mut out = BlockTables::default();
    let predicates = match predicates_of(&packed.predicates) {
        Ok(predicates) => predicates,
        Err(error) => {
            out.errors.push(error);
            return out;
        }
    };
    for entry in unpack_entries(&packed.tables) {
        match parse_entry(entry).and_then(|(id, value)| decode_block(&id, &value, &predicates)) {
            Ok((block, table)) => {
                out.by_block.insert(block, table);
            }
            Err(error) => out.errors.push(error),
        }
    }
    for block in plank_data::blocks::BLOCKS {
        let index = |name: &str| {
            plank_data::blocks::block_in_version(name)
                .and_then(|b| plank_data::blocks::block_index(b.default_state))
                .and_then(|i| u32::try_from(i).ok())
        };
        if let Some(standing) = super::standing_block_name(block.name)
            && let (Some(wall), Some(standing)) = (index(block.name), index(&standing))
            && !out.by_block.contains_key(&wall)
            && out.by_block.contains_key(&standing)
        {
            out.borrowed.insert(wall, standing);
        }
    }
    out.predicates = predicates;
    out
}

/// Builds the map of every other table of one packed group; failures are collected.
pub(super) fn build_entity_tables(packed: &PackedTables) -> EntityTables {
    let mut out = EntityTables::default();
    let predicates = match predicates_of(&packed.predicates) {
        Ok(predicates) => predicates,
        Err(error) => {
            out.errors.push(error);
            return out;
        }
    };
    for entry in unpack_entries(&packed.tables) {
        match parse_entry(entry) {
            Ok((id, value)) => out.add(&id, &value, &predicates),
            Err(error) => out.errors.push(error),
        }
    }
    out.predicates = predicates;
    out
}

/// Decodes every table of one packed group on its own, keeping nothing.
fn validate_group(
    packed: &PackedTables,
    decode: impl Fn(&str, &Value, &Map<String, Value>) -> Result<(), String>,
) -> Result<(), String> {
    let predicates = predicates_of(&packed.predicates)?;
    for entry in unpack_entries(&packed.tables) {
        let (id, value) = parse_entry(entry)?;
        decode(&id, &value, &predicates)?;
    }
    Ok(())
}

/// Validates every installed loot table and trial spawner config of `version`
/// without building or keeping a map: each is streamed out of its block, decoded and
/// dropped. The server start proves that everything decodes (before the world
/// opens) while an idle server carries no decoded loot.
///
/// # Errors
///
/// Naming the first table or config that does not decode, or when nothing was
/// installed.
pub fn validate_installed(version: GameVersion) -> Result<(), String> {
    // Under the build lock, so a first build running for another server of this
    // process is waited for.
    let _guard = build_lock(version);
    let missing = || Err(not_installed(version));
    plank_data::game_data::with_version(version, || {
        if block_slot(version).get().is_none() {
            if let Some(error) = block_failure(version).get() {
                return Err(error.clone());
            }
            BLOCK_TABLES
                .with(version, |packed| {
                    validate_group(packed, |id, value, predicates| {
                        decode_block(id, value, predicates).map(drop)
                    })
                })
                .unwrap_or_else(missing)?;
        }
        if entity_slot(version).get().is_none() {
            if let Some(error) = entity_failure(version).get() {
                return Err(error.clone());
            }
            OTHER_TABLES
                .with(version, |packed| {
                    validate_group(packed, |id, value, predicates| {
                        decode_entity_table(value, predicates)
                            .map(drop)
                            .map_err(|e| format!("{id}: {e}"))
                    })
                })
                .unwrap_or_else(missing)?;
        }
        if registry::is_built(version) {
            return Ok(());
        }
        if let Some(error) = registry::failure(version).get() {
            return Err(error.clone());
        }
        TRIAL_SPAWNERS
            .with(version, |block| registry::build(block).map(drop))
            .unwrap_or_else(missing)
    })
}
