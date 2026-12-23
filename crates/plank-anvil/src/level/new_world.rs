//! Creating a new world (R55): the four overworld saved-data files, then `level.dat`.
//!
//! The files are written in Paper's layout only (no root `data/minecraft` copies, D11), each
//! wrapped as `{DataVersion: 5023, data}` and created with create-new semantics, with
//! `level.dat` last: a world counts as existing once `level.dat` exists, so a creation
//! interrupted before that point is simply resumed by the next start, which reuses whatever
//! of the four files it finds (after reading and gating them) instead of choosing a new seed
//! or UUID.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use plank_nbt::Compound;
use plank_ports::SpawnPoint;
use plank_types::BlockPos;
use tracing::info;

use crate::NewWorldOptions;
use crate::error::OpenError;
use crate::layout::WorldPaths;
use crate::nbt_file;

use super::level_dat;
use super::random_uuid;
use super::saved_data::{
    self, GAME_RULES, LEVEL_OVERRIDES, METADATA, SavedDoc, WORLD_CLOCKS, WORLD_GEN_SETTINGS,
};
use super::world_gen::{WorldPreset, parse_world_gen_settings, world_gen_settings_for_preset};

/// How many offending files an [`OpenError::OrphanWorldData`] lists.
const ORPHAN_EXAMPLES: usize = 8;

/// Creates a new world in `paths` (R55), whose folder exists and is locked, and which has
/// neither `level.dat` nor `level.dat_old`.
///
/// Refuses with [`OpenError::OrphanWorldData`] when the folder already holds world data that a
/// new world would shadow ([`WorldPaths::orphan_data`]), or when one of the four files an
/// interrupted creation may have left is unreadable or refused: in both cases the folder is
/// not Plank's to initialise. The caller reads the world back through the normal path.
pub(crate) fn create_world(
    paths: &WorldPaths,
    level_name: &str,
    options: &NewWorldOptions,
) -> Result<(), OpenError> {
    let orphans = paths.orphan_data(ORPHAN_EXAMPLES);
    if !orphans.is_empty() {
        return Err(orphan(paths, orphans));
    }

    let settings = saved_data::overworld_file(paths, WORLD_GEN_SETTINGS)?;
    ensure(paths, &settings, WORLD_GEN_SETTINGS, valid_settings, || {
        world_gen_settings_for_preset(options.seed, &options.preset, options.generate_structures)
    })?;
    let clocks = saved_data::overworld_file(paths, WORLD_CLOCKS)?;
    ensure(
        paths,
        &clocks,
        WORLD_CLOCKS,
        |_| true,
        || saved_data::new_world_clocks(options.preset == WorldPreset::Debug),
    )?;
    let metadata = saved_data::overworld_file(paths, METADATA)?;
    ensure(
        paths,
        &metadata,
        METADATA,
        |data| saved_data::metadata_uuid(data).is_some(),
        || saved_data::metadata_for(random_uuid()),
    )?;
    if let Some(rules) = saved_data::new_world_game_rules(options) {
        let game_rules = saved_data::overworld_file(paths, GAME_RULES)?;
        ensure(paths, &game_rules, GAME_RULES, |_| true, || rules)?;
    }
    let overrides = saved_data::overworld_file(paths, LEVEL_OVERRIDES)?;
    ensure(
        paths,
        &overrides,
        LEVEL_OVERRIDES,
        |_| true,
        || new_world_overrides(options),
    )?;

    let level = level_dat::new_world(level_name, options, now_ms());
    let level_dat = paths.level_dat();
    let bytes = nbt_file::encode_gzip_nbt(&level).map_err(|e| failed(paths, &level_dat, &e))?;
    match nbt_file::write_new(&level_dat, &bytes) {
        Ok(true) => Ok(()),
        Ok(false) => Err(orphan(paths, vec![level_dat])),
        Err(error) => Err(failed(paths, &level_dat, &error)),
    }
}

/// Makes sure the saved data `id` exists at `path`: an accepted file whose `data` passes
/// `usable` (left over by an interrupted creation) is reused untouched; an absent one is
/// created with `make()`; anything else refuses the creation.
fn ensure(
    paths: &WorldPaths,
    path: &Path,
    id: &'static str,
    usable: impl Fn(&Compound) -> bool,
    make: impl FnOnce() -> Compound,
) -> Result<(), OpenError> {
    let found = SavedDoc::read(path, id);
    if found.data().is_some_and(usable) {
        info!(
            "Reusing {} left by an interrupted world creation",
            path.display()
        );
        return Ok(());
    }
    if found != SavedDoc::Absent {
        found.warn_if_ignored(path);
        return Err(orphan(paths, vec![path.to_path_buf()]));
    }
    let bytes = nbt_file::encode_gzip_nbt(&saved_data::wrap(make()))
        .map_err(|e| failed(paths, path, &e))?;
    match nbt_file::write_new(path, &bytes) {
        Ok(true) => Ok(()),
        // Something appeared at the path after it was read: not Plank's to reuse unseen.
        Ok(false) => Err(orphan(paths, vec![path.to_path_buf()])),
        Err(error) => Err(failed(paths, path, &error)),
    }
}

/// Whether a leftover `world_gen_settings` names a seed and an overworld.
fn valid_settings(data: &Compound) -> bool {
    parse_world_gen_settings(data).is_ok()
}

/// The `paper/level_overrides` `data` of a new world: the spawn at `(0, spawn_y, 0)` facing
/// south, game time 0, not yet initialized (the spawn search that sets the real spawn has
/// not run), and the configured game type and difficulty (unlocked).
fn new_world_overrides(options: &NewWorldOptions) -> Compound {
    let spawn = SpawnPoint {
        pos: BlockPos::new(0, options.spawn_y, 0),
        yaw: 0.0,
        pitch: 0.0,
        ..Default::default()
    };
    let difficulty = saved_data::new_world_difficulty(options);
    Compound::new()
        .with("spawn", saved_data::spawn_compound(spawn))
        .with("game_time", 0i64)
        .with("initialized", false)
        .with(
            "game_type",
            i32::from(saved_data::new_world_game_mode(options).id()),
        )
        .with("difficulty_settings", difficulty.to_compound())
}

/// The current time in milliseconds since the epoch (`level.dat`'s `LastPlayed`).
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn orphan(paths: &WorldPaths, examples: Vec<PathBuf>) -> OpenError {
    OpenError::OrphanWorldData {
        dir: paths.root().to_path_buf(),
        examples,
    }
}

fn failed(paths: &WorldPaths, path: &Path, error: &dyn std::fmt::Display) -> OpenError {
    OpenError::LevelUnreadable {
        dir: paths.root().to_path_buf(),
        reason: format!("cannot create {}: {error}", path.display()),
    }
}
