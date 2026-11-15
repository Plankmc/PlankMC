//! Importing a vanilla-layout world into Paper's layout at open (R52).
//!
//! Vanilla 26.3 keeps `world_gen_settings`, `world_clocks`, `game_rules`, `weather`,
//! `scheduled_events` and `wandering_trader` in the root `data/minecraft/` folder; Paper keeps
//! them per dimension and adds `paper/metadata` and `paper/level_overrides`. When the
//! overworld lacks Paper's data, Paper's `VanillaWorldMigration` copies the files over and
//! creates the two Paper files, and Plank does the same so that a Paper server opening the
//! world afterwards finds a complete Paper layout and never regenerates its settings.
//!
//! Unlike Paper, the import deletes nothing (root copies and `uid.dat` stay where they are) and
//! every file is created with create-new semantics: a target that already exists in any state
//! (readable, refused, corrupt, even a folder) is skipped, as Paper skips it.

use std::fs;
use std::path::Path;

use plank_nbt::Compound;
use tracing::info;
use uuid::Uuid;

use crate::error::OpenError;
use crate::layout::WorldPaths;
use crate::nbt_file;

use super::level_dat;
use super::random_uuid;
use super::saved_data::{
    self, GAME_RULES, LEVEL_OVERRIDES, METADATA, SCHEDULED_EVENTS, WANDERING_TRADER, WEATHER,
    WORLD_CLOCKS, WORLD_GEN_SETTINGS,
};

/// The saved data copied byte for byte from the root folder (Paper copies the first two
/// groups for every dimension and the last two for the overworld only).
const COPIED: [&str; 6] = [
    WORLD_GEN_SETTINGS,
    GAME_RULES,
    WEATHER,
    WORLD_CLOCKS,
    SCHEDULED_EVENTS,
    WANDERING_TRADER,
];

/// What the import created that the level needs right away.
#[derive(Debug, Default)]
pub(super) struct Imported {
    /// The `paper/level_overrides` document it created (`None` when one existed).
    pub(super) level_overrides: Option<Compound>,
    /// The world UUID of the `paper/metadata` it created (`None` when one existed).
    pub(super) world_uuid: Option<Uuid>,
}

/// Imports the root saved data and creates Paper's files from `level_data` (`level.dat`'s
/// `Data`). Runs only once every read and gate of the level has passed.
pub(super) fn run(paths: &WorldPaths, level_data: &Compound) -> Result<Imported, OpenError> {
    info!(
        "Importing vanilla world data into dimensions/minecraft/overworld/data (root files are \
         left untouched)"
    );
    for id in COPIED {
        let target = saved_data::overworld_file(paths, id)?;
        let source = saved_data::root_file(paths, id)?;
        if exists(&target) || !saved_data::is_regular_file(&source) {
            continue;
        }
        let bytes = fs::read(&source).map_err(|e| failed(paths, &source, &e))?;
        create(paths, &target, &bytes)?;
    }

    let mut imported = Imported::default();
    let metadata = saved_data::overworld_file(paths, METADATA)?;
    if !exists(&metadata) {
        let uuid = legacy_uuid(paths).unwrap_or_else(random_uuid);
        let document = saved_data::wrap(saved_data::metadata_for(uuid));
        create(paths, &metadata, &encode(paths, &metadata, &document)?)?;
        imported.world_uuid = Some(uuid);
    }
    let overrides = saved_data::overworld_file(paths, LEVEL_OVERRIDES)?;
    if !exists(&overrides) {
        let document = saved_data::wrap(level_overrides_from(level_data));
        create(paths, &overrides, &encode(paths, &overrides, &document)?)?;
        imported.level_overrides = Some(document);
    }
    Ok(imported)
}

/// Paper's `PaperLevelOverrides.createFromRawLevelData`: the spawn (vanilla's codec, else the
/// origin), `Time`, `initialized` (default true), `GameType` (vanilla `GameType.byId`, so an
/// unknown id is survival) and the difficulty settings (else vanilla's default).
///
/// As Paper does for a level that is not the respawn dimension, `initialized` is false when
/// `level.dat` names no `paperSpawnDimension` and its spawn is in another dimension.
pub(super) fn level_overrides_from(level_data: &Compound) -> Compound {
    let spawn_tag = level_data.compound("spawn");
    let spawn = spawn_tag
        .and_then(|spawn| saved_data::read_spawn(spawn, true))
        .unwrap_or_default();
    let spawn_dimension = spawn_tag
        .and_then(saved_data::spawn_dimension)
        .unwrap_or_else(|| "minecraft:overworld".to_owned());
    let explicit_dimension = level_data
        .string("paperSpawnDimension")
        .is_some_and(|d| plank_types::Identifier::parse(d).is_ok());
    let initialized = level_data.boolean("initialized").unwrap_or(true)
        && (explicit_dimension || spawn_dimension == "minecraft:overworld");
    let game_type = level_data
        .int("GameType")
        .filter(|id| (0..=3).contains(id))
        .unwrap_or(0);
    Compound::new()
        .with("spawn", saved_data::spawn_compound(spawn))
        .with("game_time", level_data.long("Time").unwrap_or(0))
        .with("initialized", initialized)
        .with("game_type", game_type)
        .with(
            "difficulty_settings",
            level_dat::difficulty(level_data).to_compound(),
        )
}

/// The UUID of a legacy `uid.dat` (two big-endian longs, Paper's `readLegacyUuid`), only when
/// the file is exactly 16 bytes.
fn legacy_uuid(paths: &WorldPaths) -> Option<Uuid> {
    let bytes = fs::read(paths.uid_dat()).ok()?;
    let bytes = <[u8; 16]>::try_from(bytes).ok()?;
    Some(Uuid::from_bytes(bytes))
}

/// Whether anything (a file, a folder, a broken link) exists at `path`.
fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Creates `path` with `bytes` unless something appeared there meanwhile (then it is left
/// alone, like any existing target).
fn create(paths: &WorldPaths, path: &Path, bytes: &[u8]) -> Result<(), OpenError> {
    nbt_file::write_new(path, bytes)
        .map(|_| ())
        .map_err(|e| failed(paths, path, &e))
}

fn encode(paths: &WorldPaths, path: &Path, document: &Compound) -> Result<Vec<u8>, OpenError> {
    nbt_file::encode_gzip_nbt(document).map_err(|e| failed(paths, path, &e))
}

fn failed(paths: &WorldPaths, path: &Path, error: &dyn std::fmt::Display) -> OpenError {
    OpenError::LevelUnreadable {
        dir: paths.root().to_path_buf(),
        reason: format!("cannot import {}: {error}", path.display()),
    }
}

#[cfg(test)]
mod tests {
    use plank_nbt::Tag;

    use super::super::saved_data::DifficultySettings;
    use super::*;

    fn level_data() -> Compound {
        Compound::new()
            .with(
                "spawn",
                Compound::new()
                    .with("dimension", "minecraft:overworld")
                    .with("pos", vec![3, 70, -4])
                    .with("yaw", 45.0f32)
                    .with("pitch", 5.0f32),
            )
            .with("Time", 1234i64)
            .with("GameType", 1i32)
            .with(
                "difficulty_settings",
                Compound::new()
                    .with("difficulty", "hard")
                    .with("hardcore", false)
                    .with("locked", true),
            )
    }

    #[test]
    fn overrides_take_level_dat_values() {
        let overrides = level_overrides_from(&level_data());
        assert_eq!(
            overrides,
            Compound::new()
                .with(
                    "spawn",
                    Compound::new()
                        .with("pos", vec![3, 70, -4])
                        .with("yaw", 45.0f32)
                        .with("pitch", 5.0f32)
                )
                .with("game_time", 1234i64)
                .with("initialized", true)
                .with("game_type", 1i32)
                .with(
                    "difficulty_settings",
                    Compound::new()
                        .with("difficulty", "hard")
                        .with("hardcore", false)
                        .with("locked", true)
                )
        );
    }

    #[test]
    fn overrides_fall_back_to_vanillas_defaults() {
        let overrides = level_overrides_from(&Compound::new().with("GameType", 9i32));
        assert_eq!(
            overrides.get("spawn"),
            Some(&Tag::Compound(
                Compound::new()
                    .with("pos", vec![0, 0, 0])
                    .with("yaw", 0.0f32)
                    .with("pitch", 0.0f32)
            ))
        );
        assert_eq!(overrides.get("game_time"), Some(&Tag::Long(0)));
        assert_eq!(overrides.get("initialized"), Some(&Tag::Byte(1)));
        assert_eq!(overrides.get("game_type"), Some(&Tag::Int(0)));
        assert_eq!(
            DifficultySettings::read(&overrides),
            Some(DifficultySettings::DEFAULT)
        );
    }

    #[test]
    fn a_spawn_in_another_dimension_is_not_initialized_here() {
        let mut data = level_data();
        data.compound_entry("spawn")
            .insert("dimension", "minecraft:the_nether");
        assert_eq!(
            level_overrides_from(&data).get("initialized"),
            Some(&Tag::Byte(0))
        );
        let explicit = data.with("paperSpawnDimension", "minecraft:the_nether");
        assert_eq!(
            level_overrides_from(&explicit).get("initialized"),
            Some(&Tag::Byte(1))
        );
        let uninitialized = level_data().with("initialized", false);
        assert_eq!(
            level_overrides_from(&uninitialized).get("initialized"),
            Some(&Tag::Byte(0))
        );
    }

    #[test]
    fn legacy_uuid_needs_exactly_sixteen_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let paths = WorldPaths::new(dir.path());
        assert_eq!(legacy_uuid(&paths), None);
        let uuid = Uuid::parse_str("01234567-89ab-cdef-0123-456789abcdef").unwrap();
        fs::write(paths.uid_dat(), uuid.as_bytes()).unwrap();
        assert_eq!(legacy_uuid(&paths), Some(uuid));
        fs::write(paths.uid_dat(), &uuid.as_bytes()[..15]).unwrap();
        assert_eq!(legacy_uuid(&paths), None);
        let mut long = uuid.as_bytes().to_vec();
        long.push(0);
        fs::write(paths.uid_dat(), long).unwrap();
        assert_eq!(legacy_uuid(&paths), None);
    }
}
