//! `level.dat`, the saved data Plank reads and writes, and new worlds (R51-R56).
//!
//! Plank uses Paper 26.x's layout (D11): `level.dat` at the root, and the overworld's
//! `world_gen_settings`, `world_clocks`, `game_rules`, `weather`, `paper/metadata` and
//! `paper/level_overrides` in `dimensions/minecraft/overworld/data/`.
//!
//! * **Reading** (`read_level`) loads `level.dat` with vanilla's `level.dat_old` fallback and
//!   gate, then the overworld's saved data, preferring the per-dimension copies as Paper does
//!   (a8): the root copies are read only while the overworld lacks Paper's data, and that
//!   case also imports them into Paper's layout without deleting anything.
//! * **Saving** (`LevelDocuments`) merges the few values the application owns into the
//!   documents that were read, so every other key survives; files that were refused or could
//!   not be read are never rewritten.
//! * **Creating** (`create_world`) writes a classic-superflat world exactly as Paper would
//!   lay it out, refusing to create one over orphaned world data.
//!
//! Every decision about which copy to trust and what never to overwrite follows the M3 design
//! rules R51-R56; vanilla and Paper behaviour is ported, not copied (ADR 0006).

mod import;
mod level_dat;
mod new_world;
mod saved_data;
mod world_gen;

#[cfg(test)]
mod tests;

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use plank_nbt::Compound;
use plank_ports::{LevelSave, SpawnPoint, StoredGenerator, WorldInfo};
use tracing::warn;
use uuid::Uuid;

use crate::error::{NbtFileError, OpenError};
use crate::gate::DATA_VERSION;
use crate::layout::WorldPaths;
use crate::nbt_file;

use saved_data::{
    DifficultySettings, GAME_RULES, LEVEL_OVERRIDES, METADATA, SavedDoc, WEATHER, WORLD_CLOCKS,
    WORLD_GEN_SETTINGS,
};

pub(crate) use new_world::create_world;
pub use world_gen::{
    parse_world_gen_settings, world_gen_settings_for_new_normal_world,
    world_gen_settings_for_new_world,
};

/// The level documents Plank rewrites, as read at open, kept by the meta worker so that each
/// level save merges the owned values into them (R54).
///
/// `None` means the file was refused or could not be read: it is never written this session.
/// A file that did not exist is held as an empty document, so the first save creates it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LevelDocuments {
    paths: WorldPaths,
    level_name: String,
    /// The whole `level.dat` root (`{Data: {...}}`).
    level_dat: Compound,
    /// The overworld's `world_clocks` document and where it lives.
    world_clocks: Option<Compound>,
    world_clocks_path: PathBuf,
    /// The overworld's `paper/level_overrides` document and where it lives.
    level_overrides: Option<Compound>,
    level_overrides_path: PathBuf,
    /// The overworld's `game_rules` document, where it lives, and whether a save has carried
    /// rules this session (only then is the file written).
    game_rules: Option<Compound>,
    game_rules_path: PathBuf,
    game_rules_saved: bool,
    /// The overworld's `weather` document, where it lives, and whether a save has carried the
    /// weather this session.
    weather: Option<Compound>,
    weather_path: PathBuf,
    weather_saved: bool,
}

impl LevelDocuments {
    /// Merges a level save into the documents (R54): `level.dat`'s owned keys; every clock of
    /// the per-dimension `world_clocks` (the root copy is never written);
    /// `level_overrides.game_time`; and, when the save carries them, the game rules, the
    /// weather, the difficulty settings and the spawn. `now_ms` becomes `LastPlayed`.
    ///
    /// Like Paper for the overworld, the difficulty settings go to both `level_overrides` and
    /// `level.dat` (hardcore stays as stored); the spawn goes to `level_overrides` and, while
    /// `level.dat`'s spawn is in the overworld (or does not decode), to `level.dat` too.
    pub(crate) fn apply_save(&mut self, save: &LevelSave, now_ms: i64) {
        level_dat::apply_save(&mut self.level_dat, save, &self.level_name, now_ms);
        if let Some(clocks) = &mut self.world_clocks {
            clocks.insert("DataVersion", DATA_VERSION);
            saved_data::write_clocks(clocks.compound_entry("data"), &save.clocks);
        }
        let empty = Compound::new();
        let stored_difficulty = difficulty(
            self.level_overrides
                .as_ref()
                .and_then(|o| o.compound("data")),
            self.level_dat.compound("Data").unwrap_or(&empty),
        );
        if let Some(overrides) = &mut self.level_overrides {
            overrides.insert("DataVersion", DATA_VERSION);
            let data = overrides.compound_entry("data");
            data.insert("game_time", save.game_time);
            if let Some(setting) = save.difficulty {
                let settings = DifficultySettings {
                    difficulty: setting.difficulty,
                    locked: setting.locked,
                    ..stored_difficulty
                };
                data.insert("difficulty_settings", settings.to_compound());
            }
            if let Some(spawn) = save.spawn {
                data.insert("spawn", saved_data::spawn_compound(spawn));
            }
        }
        level_dat::apply_world_values(
            self.level_dat.compound_entry("Data"),
            save,
            stored_difficulty,
        );
        if let (Some(rules), Some(document)) = (&save.game_rules, &mut self.game_rules) {
            document.insert("DataVersion", DATA_VERSION);
            saved_data::write_game_rules(document.compound_entry("data"), rules);
            self.game_rules_saved = true;
        }
        if let (Some(weather), Some(document)) = (&save.weather, &mut self.weather) {
            document.insert("DataVersion", DATA_VERSION);
            saved_data::write_weather(document.compound_entry("data"), weather);
            self.weather_saved = true;
        }
    }

    /// Writes the documents in the order `level_overrides`, `world_clocks`, `game_rules`,
    /// `weather`, `level.dat` (R54, R56); `game_rules` and `weather` only once a save carried
    /// their values. Saved data is replaced atomically; `level.dat` with vanilla's
    /// `safeReplaceFile`, which keeps the previous file as `level.dat_old`.
    ///
    /// Every file is attempted even if an earlier one fails (one unwritable file must not stop
    /// the others from being saved); the first error is returned.
    pub(crate) fn write(&self) -> Result<(), NbtFileError> {
        let mut first_error = None;
        let mut record = |result: Result<(), NbtFileError>| {
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        };
        if let Some(overrides) = &self.level_overrides {
            record(write_saved_data(&self.level_overrides_path, overrides));
        }
        if let Some(clocks) = &self.world_clocks {
            record(write_saved_data(&self.world_clocks_path, clocks));
        }
        if let Some(rules) = self.game_rules.as_ref().filter(|_| self.game_rules_saved) {
            record(write_saved_data(&self.game_rules_path, rules));
        }
        if let Some(weather) = self.weather.as_ref().filter(|_| self.weather_saved) {
            record(write_saved_data(&self.weather_path, weather));
        }
        record(write_level_dat(&self.paths, &self.level_dat));
        first_error.map_or(Ok(()), Err)
    }
}

/// Encodes and atomically replaces a saved-data file.
fn write_saved_data(path: &Path, document: &Compound) -> Result<(), NbtFileError> {
    let bytes = nbt_file::encode_gzip_nbt(document).map_err(|source| NbtFileError::Encode {
        path: path.to_path_buf(),
        source,
    })?;
    nbt_file::write_atomic(path, &bytes).map_err(|source| NbtFileError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// Encodes `level.dat` and replaces it with vanilla's rotation (temporary files `level*.dat`).
fn write_level_dat(paths: &WorldPaths, root: &Compound) -> Result<(), NbtFileError> {
    let path = paths.level_dat();
    let bytes = nbt_file::encode_gzip_nbt(root).map_err(|source| NbtFileError::Encode {
        path: path.clone(),
        source,
    })?;
    nbt_file::safe_replace(&path, &bytes, &paths.level_dat_old(), "level")
        .map_err(|source| NbtFileError::Io { path, source })
}

/// Reads the level of the world in `paths` (R51-R53, plus the import of R52). `Ok(None)` when
/// the folder has no world yet (neither `level.dat` nor `level.dat_old`).
///
/// `level_name` is the configured `level-name`: it is written as `LevelName` (Paper overwrites
/// it the same way) and names the world in messages. The returned [`WorldInfo`] has
/// `created: false`; the caller sets it after creating the world.
///
/// Refuses to start when `level.dat` is unusable or refused, when no `world_gen_settings`
/// exists (Paper would regenerate it and change the seed), or when it is refused, unreadable
/// or names no seed or overworld. Other refused or unreadable saved data only falls back to
/// defaults (R52's table) and is never rewritten.
pub(crate) fn read_level(
    paths: &WorldPaths,
    level_name: &str,
) -> Result<Option<(LevelDocuments, WorldInfo)>, OpenError> {
    let Some(level_dat) = level_dat::load(paths, level_name)? else {
        return Ok(None);
    };
    let empty = Compound::new();
    let level_data = level_dat.compound("Data").unwrap_or(&empty);
    let has_paper_data = saved_data::has_paper_data(paths)?;
    // Paper never looks at the root copies once the overworld has its data (a8).
    let fallback = !has_paper_data;

    let (seed, generator) = read_world_gen_settings(paths, level_name, fallback)?;
    // The clocks may come from the root copy (which the import then copies into the
    // overworld); they are always saved per dimension, never to the root (R54).
    let (_, clocks) = lookup(paths, WORLD_CLOCKS, fallback)?;
    let (_, game_rules) = lookup(paths, GAME_RULES, fallback)?;
    let (_, weather) = lookup(paths, WEATHER, fallback)?;
    let overrides_path = saved_data::overworld_file(paths, LEVEL_OVERRIDES)?;
    let mut overrides = SavedDoc::read(&overrides_path, LEVEL_OVERRIDES);
    overrides.warn_if_ignored(&overrides_path);
    let metadata_path = saved_data::overworld_file(paths, METADATA)?;
    let metadata = SavedDoc::read(&metadata_path, METADATA);
    metadata.warn_if_ignored(&metadata_path);
    for id in [WORLD_GEN_SETTINGS, WORLD_CLOCKS, GAME_RULES, WEATHER] {
        if copies_differ(paths, id)? {
            warn!(
                "Both data/minecraft/{}.dat and the overworld copy exist and differ; using the \
                 overworld copy (Paper behaviour)",
                id.trim_start_matches("minecraft:")
            );
        }
    }

    let mut world_uuid = metadata.data().and_then(saved_data::metadata_uuid);
    if !has_paper_data {
        let imported = import::run(paths, level_data)?;
        if let Some(document) = imported.level_overrides {
            overrides = SavedDoc::Accepted(document);
        }
        world_uuid = world_uuid.or(imported.world_uuid);
    }

    if level_dat::redstone_experiments(level_data) {
        warn!(
            "The world enables the redstone_experiments feature; Plank ignores it and runs \
             vanilla redstone"
        );
    }

    let override_data = overrides.data();
    let settings = difficulty(override_data, level_data);
    let info = WorldInfo {
        level_name: level_name.to_owned(),
        created: false,
        seed,
        generator,
        spawn: spawn(override_data, level_data),
        game_time: override_data
            .and_then(|o| o.long("game_time"))
            .or_else(|| level_data.long("Time"))
            .unwrap_or(0),
        clocks: saved_data::read_clocks(clocks.data()),
        game_rules: saved_data::read_game_rules(game_rules.data()),
        weather: saved_data::read_weather(weather.data()),
        difficulty: settings.difficulty,
        difficulty_locked: settings.locked,
        hardcore: settings.hardcore,
        world_uuid,
    };
    let documents = LevelDocuments {
        paths: paths.clone(),
        level_name: level_name.to_owned(),
        level_dat,
        world_clocks: writable(clocks),
        world_clocks_path: saved_data::overworld_file(paths, WORLD_CLOCKS)?,
        level_overrides: writable(overrides),
        level_overrides_path: overrides_path,
        game_rules: writable(game_rules),
        game_rules_path: saved_data::overworld_file(paths, GAME_RULES)?,
        game_rules_saved: false,
        weather: writable(weather),
        weather_path: saved_data::overworld_file(paths, WEATHER)?,
        weather_saved: false,
    };
    Ok(Some((documents, info)))
}

/// Reads `world_gen_settings` (R52, R53): its absence, refusal or unreadability stops the
/// server, since guessing would change the seed or the generator.
fn read_world_gen_settings(
    paths: &WorldPaths,
    level_name: &str,
    fallback: bool,
) -> Result<(i64, StoredGenerator), OpenError> {
    let (path, found) = lookup(paths, WORLD_GEN_SETTINGS, fallback)?;
    match found {
        SavedDoc::Accepted(root) => {
            let empty = Compound::new();
            parse_world_gen_settings(root.compound("data").unwrap_or(&empty))
                .map_err(|reason| OpenError::UnreadableSavedData { path, reason })
        }
        SavedDoc::Absent => {
            let mut searched = vec![saved_data::overworld_file(paths, WORLD_GEN_SETTINGS)?];
            if fallback {
                searched.push(saved_data::root_file(paths, WORLD_GEN_SETTINGS)?);
            }
            Err(OpenError::MissingWorldGenSettings {
                level: level_name.to_owned(),
                searched,
            })
        }
        SavedDoc::Refused(Some(found)) if found > DATA_VERSION => Err(OpenError::TooNew {
            level: level_name.to_owned(),
            file: path,
            found,
        }),
        SavedDoc::Refused(found) => Err(OpenError::TooOld {
            level: level_name.to_owned(),
            file: path,
            found: saved_data::version_text(found),
        }),
        SavedDoc::Unreadable(reason) => Err(OpenError::UnreadableSavedData { path, reason }),
    }
}

/// Reads the saved data `id`: the overworld copy, or, when `fallback` allows it and the
/// overworld copy does not exist at all, the root copy. Warns about a copy that is ignored.
fn lookup(
    paths: &WorldPaths,
    id: &'static str,
    fallback: bool,
) -> Result<(PathBuf, SavedDoc), OpenError> {
    let overworld = saved_data::overworld_file(paths, id)?;
    let mut found = (overworld.clone(), SavedDoc::read(&overworld, id));
    if fallback && found.1 == SavedDoc::Absent {
        let root = saved_data::root_file(paths, id)?;
        found = (root.clone(), SavedDoc::read(&root, id));
    }
    if id != WORLD_GEN_SETTINGS {
        found.1.warn_if_ignored(&found.0);
    }
    Ok(found)
}

/// Whether both the root and the overworld copy of `id` are readable documents with different
/// content (a vanilla session, or Paper's stale root `world_clocks`).
fn copies_differ(paths: &WorldPaths, id: &str) -> Result<bool, OpenError> {
    let root = saved_data::root_file(paths, id)?;
    let overworld = saved_data::overworld_file(paths, id)?;
    if !saved_data::is_regular_file(&root) || !saved_data::is_regular_file(&overworld) {
        return Ok(false);
    }
    Ok(
        match (
            nbt_file::read_nbt_any(&root),
            nbt_file::read_nbt_any(&overworld),
        ) {
            (Ok(Some(a)), Ok(Some(b))) => a != b,
            _ => false,
        },
    )
}

/// The document to keep for saving: an accepted one, an empty one for a file that does not
/// exist yet, nothing for a refused or unreadable one.
fn writable(found: SavedDoc) -> Option<Compound> {
    match found {
        SavedDoc::Accepted(root) => Some(root),
        SavedDoc::Absent => Some(saved_data::wrap(Compound::new())),
        SavedDoc::Refused(_) | SavedDoc::Unreadable(_) => None,
    }
}

/// The spawn (R53): `level_overrides.spawn`, else `level.dat`'s `spawn`, else the origin.
fn spawn(overrides: Option<&Compound>, level_data: &Compound) -> SpawnPoint {
    overrides
        .and_then(|o| o.compound("spawn"))
        .and_then(|s| saved_data::read_spawn(s, false))
        .or_else(|| {
            level_data
                .compound("spawn")
                .and_then(|s| saved_data::read_spawn(s, true))
        })
        .unwrap_or_default()
}

/// The difficulty settings (R53, r2 P3): `level_overrides`', else `level.dat`'s, else
/// vanilla's default.
fn difficulty(overrides: Option<&Compound>, level_data: &Compound) -> DifficultySettings {
    overrides
        .and_then(DifficultySettings::read)
        .unwrap_or_else(|| level_dat::difficulty(level_data))
}

/// A random (version 4) UUID for a new world.
///
/// The bytes come from std's per-process random hasher keys mixed with the time, the process
/// id and a counter: unique enough for a world id, which needs no cryptographic strength, and
/// without an extra dependency.
pub(crate) fn random_uuid() -> Uuid {
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let half = || {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        hasher.write_u32(std::process::id());
        if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
            hasher.write_u128(now.as_nanos());
        }
        u128::from(hasher.finish())
    };
    let bits = (half() << 64) | half();
    uuid::Builder::from_random_bytes(bits.to_le_bytes()).into_uuid()
}
