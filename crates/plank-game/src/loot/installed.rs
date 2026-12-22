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
use plank_data::loot::{BLOCK_TABLES, OTHER_TABLES, PackedTables, TRIAL_SPAWNERS};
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
        version.name()
    )
}

/// The block tables of `version`, built on first use from the installed block,
/// which is freed once the map stands.
pub(super) fn block_tables(version: GameVersion) -> &'static BlockTables {
    let slot = block_slot(version);
    if let Some(tables) = slot.get() {
        return tables;
    }
    let _guard = build_lock(version);
    if let Some(tables) = slot.get() {
        return tables;
    }
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let packed = BLOCK_TABLES
        .take(version)
        .unwrap_or_else(|| panic!("{}", not_installed(version)));
    let built = plank_data::game_data::with_version(version, || build_block_tables(&packed));
    slot.get_or_init(|| built)
}

/// Every other table of `version`, built on first use as [`block_tables`] is.
pub(super) fn entity_tables(version: GameVersion) -> &'static EntityTables {
    let slot = entity_slot(version);
    if let Some(tables) = slot.get() {
        return tables;
    }
    let _guard = build_lock(version);
    if let Some(tables) = slot.get() {
        return tables;
    }
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    let packed = OTHER_TABLES
        .take(version)
        .unwrap_or_else(|| panic!("{}", not_installed(version)));
    let built = plank_data::game_data::with_version(version, || build_entity_tables(&packed));
    slot.get_or_init(|| built)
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

/// The first failure of an already built map.
fn built_result(errors: &[String]) -> Result<(), String> {
    errors.first().map_or(Ok(()), |error| Err(error.clone()))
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
        match block_slot(version).get() {
            Some(tables) => built_result(&tables.errors)?,
            None => BLOCK_TABLES
                .with(version, |packed| {
                    validate_group(packed, |id, value, predicates| {
                        decode_block(id, value, predicates).map(drop)
                    })
                })
                .unwrap_or_else(missing)?,
        }
        match entity_slot(version).get() {
            Some(tables) => built_result(&tables.errors)?,
            None => OTHER_TABLES
                .with(version, |packed| {
                    validate_group(packed, |id, value, predicates| {
                        decode_entity_table(value, predicates)
                            .map(drop)
                            .map_err(|e| format!("{id}: {e}"))
                    })
                })
                .unwrap_or_else(missing)?,
        }
        if registry::is_built(version) {
            return Ok(());
        }
        TRIAL_SPAWNERS
            .with(version, |block| registry::build(block).map(drop))
            .unwrap_or_else(missing)
    })
}
