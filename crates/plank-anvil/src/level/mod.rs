//! `level.dat`, the saved data Plank reads and writes, and new worlds (R51-R56).
//!
//! Plank uses Paper 26.x's layout (D11): `level.dat` at the root, and the overworld's
//! `world_gen_settings`, `world_clocks`, `game_rules`, `weather`, `paper/metadata` and
//! `paper/level_overrides` in `dimensions/minecraft/overworld/data/`. The nether and the end
//! keep their own `paper/metadata` (their world UUID), `paper/level_overrides`, `weather`
//! and `world_clocks` in their own `data/` folders, as Paper does for each of its worlds.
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
//! rules R51-R56; vanilla and Paper behaviour is followed, not copied (ADR 0006).

mod import;
mod level_dat;
mod new_world;
mod saved_data;
mod world_gen;

#[cfg(test)]
mod tests;

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use plank_nbt::{Compound, Tag};
use plank_ports::{
    BorderSettings, LevelData, LevelId, LevelSave, MapsSave, SpawnPoint, StoredGenerator,
    StoredPortalTicket, WorldInfo,
};
use plank_types::ChunkPos;
use tracing::warn;
use uuid::Uuid;

use crate::error::{NbtFileError, OpenError};
use crate::gate;
use crate::layout::{DataScope, WorldPaths};
use crate::nbt_file;

use saved_data::{
    CHUNK_TICKETS, CUSTOM_BOSS_EVENTS, DifficultySettings, ENDER_DRAGON_FIGHT, GAME_RULES,
    LEVEL_OVERRIDES, MAPS, MAPS_INDEX, METADATA, RAIDS, RANDOM_SEQUENCES, SCOREBOARD, STOPWATCHES,
    SavedDoc, WANDERING_TRADER, WEATHER, WORLD_BORDER, WORLD_CLOCKS, WORLD_GEN_SETTINGS,
};

pub(crate) use new_world::create_world;
pub use world_gen::{
    WorldPreset, parse_flat_settings_json, parse_world_gen_settings,
    world_gen_settings_for_new_normal_world, world_gen_settings_for_new_world,
    world_gen_settings_for_preset,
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
    /// The world spawn as read, then as the last save carried it: tells a changed spawn
    /// from one that only comes back with the autosave.
    spawn: SpawnPoint,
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
    /// The overworld's `chunk_tickets` document (M12 Q3).
    chunk_tickets: TicketsDocument,
    /// The overworld's `world_border` document.
    border: BorderDocument,
    /// The overworld's `raids` document (M11e).
    raids: RaidsDocument,
    /// The overworld's `wandering_trader` document.
    wandering_trader: GlobalDocument,
    /// The root `scoreboard` document.
    scoreboard: GlobalDocument,
    /// The root `custom_boss_events` document (the custom boss bars).
    custom_boss_events: GlobalDocument,
    /// The root `stopwatches` document.
    stopwatches: GlobalDocument,
    /// The root `random_sequences` document.
    random_sequences: GlobalDocument,
    /// The command storage documents at the world root, by namespace.
    command_storage: CommandStorageDocuments,
    /// The overworld's map documents and the map id counter.
    maps: MapsDocument,
    /// The documents of every level other than the overworld, in level order.
    others: Vec<OtherLevelDocuments>,
}

/// The command storage: one `command_storage_<namespace>.dat` saved-data document per
/// namespace, each holding `{contents: {path: compound}}`.
#[derive(Debug, Clone, PartialEq)]
struct CommandStorageDocuments {
    documents: BTreeMap<String, GlobalDocument>,
}

/// The saved-data id the command storage documents are gated and logged as.
const COMMAND_STORAGE: &str = "command_storage";

impl CommandStorageDocuments {
    /// Reads every `command_storage_*.dat` of the world's root `data` folder.
    fn read(paths: &WorldPaths) -> Result<Self, OpenError> {
        let dir = paths.root().join("data");
        let mut documents = BTreeMap::new();
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self { documents });
            }
            Err(source) => {
                return Err(OpenError::Io { path: dir, source });
            }
        };
        for entry in entries {
            let entry = entry.map_err(|source| OpenError::Io {
                path: dir.clone(),
                source,
            })?;
            // Each namespace is a folder: `data/<namespace>/command_storage.dat`.
            let Some(namespace) = entry
                .file_type()
                .map_err(|source| OpenError::Io {
                    path: dir.clone(),
                    source,
                })?
                .is_dir()
                .then(|| entry.file_name().to_str().map(str::to_owned))
                .flatten()
            else {
                continue;
            };
            let path = entry.path().join("command_storage.dat");
            if !path.exists() {
                continue;
            }
            let (document, _) = GlobalDocument::read_at(path, COMMAND_STORAGE)?;
            documents.insert(namespace, document);
        }
        Ok(Self { documents })
    }

    /// The stored contents of every namespace (`namespace -> {path: compound}`).
    fn contents(&self) -> Vec<(String, Compound)> {
        self.documents
            .iter()
            .filter_map(|(namespace, document)| {
                let data = document.document.as_ref()?.compound("data")?;
                Some((
                    namespace.clone(),
                    data.compound("contents").cloned().unwrap_or_default(),
                ))
            })
            .collect()
    }

    /// Merges the save's changed namespaces; a namespace with no file yet gets one.
    fn apply_save(&mut self, paths: &WorldPaths, changes: &[(String, Compound)]) {
        for (namespace, contents) in changes {
            let Ok(path) = saved_data::data_file(
                paths,
                DataScope::Root,
                &format!("{namespace}:command_storage"),
            ) else {
                continue;
            };
            let document =
                self.documents
                    .entry(namespace.clone())
                    .or_insert_with(|| GlobalDocument {
                        document: Some(saved_data::wrap(Compound::new())),
                        path,
                        saved: false,
                    });
            if let Some(data) = &mut document.document {
                data.insert("DataVersion", gate::current_data_version());
                data.compound_entry("data")
                    .insert("contents", contents.clone());
                document.saved = true;
            }
        }
    }

    fn write(&self) -> Result<(), NbtFileError> {
        let mut first_error = None;
        for document in self.documents.values() {
            if let Err(error) = document.write() {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}

/// A level's `chunk_tickets` document and where it lives (M12 Q3): written once a save carried
/// the level's `portal` tickets (`None` inside: refused or unreadable, never written).
#[derive(Debug, Clone, PartialEq)]
struct TicketsDocument {
    document: Option<Compound>,
    path: PathBuf,
    /// Whether a save has carried the tickets this session.
    saved: bool,
}

/// A level's `raids` document and where it lives (M11e): written once a save carried the
/// raids (`None` inside: refused or unreadable, never written). The `data` compound is the raids
/// store's, kept whole, so the keys Plank does not own survive.
#[derive(Debug, Clone, PartialEq)]
struct RaidsDocument {
    document: Option<Compound>,
    path: PathBuf,
    /// Whether a save has carried the raids this session.
    saved: bool,
}

/// A saved-data document the overworld's save carries (`scoreboard.dat`): written once a
/// save carried its `data` compound (`None` inside: refused or unreadable, never written).
#[derive(Debug, Clone, PartialEq)]
struct GlobalDocument {
    document: Option<Compound>,
    path: PathBuf,
    saved: bool,
}

impl GlobalDocument {
    /// Reads the root saved data `id` into a document and returns the stored `data`.
    fn read(paths: &WorldPaths, id: &'static str) -> Result<(Self, Option<Compound>), OpenError> {
        let path = saved_data::data_file(paths, DataScope::Root, id)?;
        Self::read_at(path, id)
    }

    /// Reads the saved data at `path`, gated and logged as `id`.
    fn read_at(path: PathBuf, id: &'static str) -> Result<(Self, Option<Compound>), OpenError> {
        let found = SavedDoc::load(&path, id)?;
        let stored = found.data().cloned();
        let document = Self {
            document: writable(found),
            path,
            saved: false,
        };
        Ok((document, stored))
    }

    /// Merges a save's compound, when it carries one.
    fn apply_save(&mut self, data: Option<&Compound>) {
        if let (Some(data), Some(document)) = (data, &mut self.document) {
            document.insert("DataVersion", gate::current_data_version());
            document.insert("data", data.clone());
            self.saved = true;
        }
    }

    /// Writes the document once a save carried its data.
    fn write(&self) -> Result<(), NbtFileError> {
        match &self.document {
            Some(document) if self.saved => write_saved_data(&self.path, document),
            _ => Ok(()),
        }
    }
}

impl RaidsDocument {
    /// Reads `level`'s `raids` and the `data` compound it holds (`None` when the file does not
    /// exist or cannot be used).
    ///
    /// Paper keeps a level's raids in its dimension's `data` folder. Vanilla (and a world
    /// saved by it) puts the overworld's at the world root `data/raids.dat`: that file is
    /// accepted when the dimension's does not exist, and the save goes back to the file the
    /// world already had.
    fn read(paths: &WorldPaths, level: LevelId) -> Result<(Self, Option<Compound>), OpenError> {
        let dimension = saved_data::data_file(paths, DataScope::Dimension(level), RAIDS)?;
        let path = if dimension.exists() || level != LevelId::OVERWORLD {
            dimension
        } else {
            // Vanilla saved the overworld's raids at the world root as `data/raids.dat`;
            // a namespaced root file is accepted too. The save goes back to the file the
            // world had (or the dimension's when neither exists).
            let plain = paths.root().join("data").join("raids.dat");
            let namespaced = saved_data::data_file(paths, DataScope::Root, RAIDS)?;
            if plain.exists() {
                plain
            } else if namespaced.exists() {
                namespaced
            } else {
                dimension
            }
        };
        let found = SavedDoc::load(&path, RAIDS)?;
        let stored = found.data().cloned();
        let document = Self {
            document: writable(found),
            path,
            saved: false,
        };
        Ok((document, stored))
    }

    /// Merges the save's raids, when it carries them.
    fn apply_save(&mut self, save: &LevelSave) {
        if let (Some(raids), Some(document)) = (&save.raids, &mut self.document) {
            document.insert("DataVersion", gate::current_data_version());
            document.insert("data", (**raids).clone());
            self.saved = true;
        }
    }

    /// Writes the document once a save carried the raids.
    fn write(&self) -> Result<(), NbtFileError> {
        match &self.document {
            Some(document) if self.saved => write_saved_data(&self.path, document),
            _ => Ok(()),
        }
    }
}

/// A level's `weather` document and where it lives: written once a save carried the weather
/// (`None` inside: refused or unreadable, never written). Paper keeps one `WeatherData` per
/// level in that level's data folder, so every level has its own document.
#[derive(Debug, Clone, PartialEq)]
struct WeatherDocument {
    document: Option<Compound>,
    path: PathBuf,
    /// Whether a save has carried the weather this session.
    saved: bool,
}

impl WeatherDocument {
    /// Keeps the document read at `path` (`found`) and its weather values.
    fn read(path: PathBuf, found: SavedDoc) -> (Self, plank_ports::WeatherSnapshot) {
        let weather = saved_data::read_weather(found.data());
        (
            Self {
                document: writable(found),
                path,
                saved: false,
            },
            weather,
        )
    }

    /// Merges the save's weather, when it carries it.
    fn apply_save(&mut self, save: &LevelSave) {
        if let (Some(weather), Some(document)) = (&save.weather, &mut self.document) {
            document.insert("DataVersion", gate::current_data_version());
            saved_data::write_weather(document.compound_entry("data"), weather);
            self.saved = true;
        }
    }

    /// Writes the document once a save carried the weather.
    fn write(&self) -> Result<(), NbtFileError> {
        match &self.document {
            Some(document) if self.saved => write_saved_data(&self.path, document),
            _ => Ok(()),
        }
    }
}

/// A level's `world_clocks` document and where it lives: written once a save carried the
/// level's clocks (`None` inside: refused or unreadable, never written). Paper keeps one
/// clock manager per level in that level's data folder.
#[derive(Debug, Clone, PartialEq)]
struct ClocksDocument {
    document: Option<Compound>,
    path: PathBuf,
    /// Whether a save has carried the clocks this session.
    saved: bool,
}

impl ClocksDocument {
    /// Keeps the document read at `path` (`found`) and its clock values.
    fn read(path: PathBuf, found: SavedDoc) -> (Self, Vec<plank_ports::ClockSnapshot>) {
        let clocks = saved_data::read_clocks(found.data());
        (
            Self {
                document: writable(found),
                path,
                saved: false,
            },
            clocks,
        )
    }

    /// Merges the save's clocks, when it carries them (an empty list carries none: a save
    /// that does not own the clocks leaves the stored ones untouched).
    fn apply_save(&mut self, save: &LevelSave) {
        if !save.clocks.is_empty()
            && let Some(document) = &mut self.document
        {
            document.insert("DataVersion", gate::current_data_version());
            saved_data::write_clocks(document.compound_entry("data"), &save.clocks);
            self.saved = true;
        }
    }

    /// Writes the document once a save carried the clocks.
    fn write(&self) -> Result<(), NbtFileError> {
        match &self.document {
            Some(document) if self.saved => write_saved_data(&self.path, document),
            _ => Ok(()),
        }
    }
}

/// A level's `world_border` document and where it lives: written once a save carried the
/// border (`None` inside: refused or unreadable, never written).
#[derive(Debug, Clone, PartialEq)]
struct BorderDocument {
    document: Option<Compound>,
    path: PathBuf,
    /// The border as stored (or as last written), so an unchanged border writes nothing
    /// (vanilla saves its `SavedData` only when dirty).
    stored: BorderSettings,
    /// Whether a save has carried the border this session.
    saved: bool,
}

impl BorderDocument {
    /// Keeps the document read at `path` (`found`) and its border values.
    fn read(path: PathBuf, found: SavedDoc) -> (Self, BorderSettings) {
        let border = saved_data::read_border(found.data());
        (
            Self {
                document: writable(found),
                path,
                stored: border,
                saved: false,
            },
            border,
        )
    }

    /// Merges the save's border, when it carries it and changed.
    fn apply_save(&mut self, save: &LevelSave) {
        if let (Some(border), Some(document)) = (save.border, &mut self.document)
            && border != self.stored
        {
            document.insert("DataVersion", gate::current_data_version());
            saved_data::write_border(document.compound_entry("data"), &border);
            self.stored = border;
            self.saved = true;
        }
    }

    /// Writes the document once a save carried the border.
    fn write(&self) -> Result<(), NbtFileError> {
        match &self.document {
            Some(document) if self.saved => write_saved_data(&self.path, document),
            _ => Ok(()),
        }
    }
}

/// The readable server-wide map payloads: map id and the document's `data` compound.
type StoredMaps = Vec<(i32, Compound)>;

/// The server-wide map saved data (vanilla `MapItemSavedData` per map and `MapIndex` for
/// the id counter): one document per `maps/<id>.dat` file in the root data folder, the
/// folder the official server's server-wide `SavedDataStorage` uses (Paper keeps the same
/// folder for its server storage), plus `maps/last_id.dat` there.
///
/// Every document is kept whole so keys Plank does not own survive; only the documents a save
/// carried are written, each until one write of it succeeds. A refused or unreadable document
/// is kept as `None` and never written (D9). The maps are read at open (vanilla reads them on
/// demand), so a world with many maps pays for them at startup. Maps an older build wrote into
/// a level's own folder are read as a fallback (the root copy wins) so those worlds keep their
/// maps; new saves go to the root.
#[derive(Debug, Clone, PartialEq)]
struct MapsDocument {
    /// The root folder holding the map documents (where saves are written).
    dir: PathBuf,
    /// Every map document by id (`None`: refused or unreadable, never written).
    documents: BTreeMap<i32, Option<Compound>>,
    /// The ids a save carried that are not on disk yet.
    unwritten: BTreeSet<i32>,
    /// The `maps/last_id` document (`None` for a refused or unreadable file).
    last_id: Option<Compound>,
    /// Where `maps/last_id` is written (the root counter file).
    last_id_path: PathBuf,
    /// Whether the id counter changed and is not on disk yet.
    last_id_unwritten: bool,
}

impl MapsDocument {
    /// Reads the server-wide maps of the `levels` the world has and the id counter. Returns
    /// the documents, the readable map payloads and the last map id.
    fn read(paths: &WorldPaths, levels: &[LevelId]) -> Result<(Self, StoredMaps, i32), OpenError> {
        let dir = saved_data::data_file(paths, DataScope::Root, "minecraft:maps/0")?
            .parent()
            .map_or_else(PathBuf::new, Path::to_path_buf);
        let mut documents = BTreeMap::new();
        let mut stored = Vec::new();
        // The highest id any map file has, readable or not: a new id must never be one a
        // refused file already uses (that file is never overwritten, so the map would be lost).
        let mut highest = -1;
        Self::read_into(&dir, &mut documents, &mut stored, &mut highest, false)?;
        // Legacy per-level folders of older builds: read what the root does not have.
        for level in levels {
            let legacy =
                saved_data::data_file(paths, DataScope::Dimension(*level), "minecraft:maps/0")?
                    .parent()
                    .map_or_else(PathBuf::new, Path::to_path_buf);
            Self::read_into(&legacy, &mut documents, &mut stored, &mut highest, true)?;
        }
        stored.sort_by_key(|(id, _)| *id);
        let last_id_path = saved_data::data_file(paths, DataScope::Root, MAPS_INDEX)?;
        let found = SavedDoc::load(&last_id_path, MAPS_INDEX)?;
        let (last_id, last_map_id) = if found == SavedDoc::Absent {
            // An older build kept the counter in the overworld's own folder.
            let legacy_path =
                saved_data::data_file(paths, DataScope::Dimension(LevelId::OVERWORLD), MAPS_INDEX)?;
            let legacy = SavedDoc::load(&legacy_path, MAPS_INDEX)?;
            let last = legacy
                .data()
                .and_then(|data| data.int("map"))
                .unwrap_or(highest);
            (writable(legacy), last)
        } else {
            // An unusable counter falls back to the highest stored map id so a new map never
            // overwrites an existing file.
            let last = found
                .data()
                .and_then(|data| data.int("map"))
                .unwrap_or(highest);
            (writable(found), last)
        };
        Ok((
            Self {
                dir,
                documents,
                unwritten: BTreeSet::new(),
                last_id,
                last_id_path,
                last_id_unwritten: false,
            },
            stored,
            last_map_id,
        ))
    }

    /// Reads one folder of map documents into `documents` and `stored`. With `skip_existing`
    /// an id the root (or an earlier folder) already has is left alone.
    fn read_into(
        dir: &Path,
        documents: &mut BTreeMap<i32, Option<Compound>>,
        stored: &mut StoredMaps,
        highest: &mut i32,
        skip_existing: bool,
    ) -> Result<(), OpenError> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(OpenError::UnreadableSavedData {
                    path: dir.to_path_buf(),
                    reason: error.to_string(),
                });
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("dat") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<i32>().ok())
            else {
                continue;
            };
            *highest = (*highest).max(id);
            if skip_existing && documents.contains_key(&id) {
                continue;
            }
            let found = SavedDoc::load(&path, MAPS)?;
            if let Some(data) = found.data() {
                stored.push((id, data.clone()));
            }
            documents.insert(id, writable(found));
        }
        Ok(())
    }

    /// Merges a save: changed map payloads and the id counter.
    fn apply_save(&mut self, save: &MapsSave) {
        for (id, data) in &save.maps {
            let document = self
                .documents
                .entry(*id)
                .or_insert_with(|| Some(saved_data::wrap(Compound::new())));
            if let Some(document) = document {
                document.insert("DataVersion", gate::current_data_version());
                document.insert("data", data.clone());
                self.unwritten.insert(*id);
            }
        }
        if let (Some(last), Some(document)) = (save.last_map_id, &mut self.last_id) {
            let mut data = document.compound("data").cloned().unwrap_or_default();
            // An absent `map` reads as -1 (the fresh counter), so carrying -1 changes
            // nothing and writes no file — a new world gains no root `data/` folder (D11).
            if data.int("map").unwrap_or(-1) != last {
                data.insert("map", Tag::Int(last));
                document.insert("DataVersion", gate::current_data_version());
                document.insert("data", data);
                self.last_id_unwritten = true;
            }
        }
    }

    /// Writes the map documents and the id counter that are not on disk yet. What fails stays
    /// for the next call.
    fn write(&mut self) -> Result<(), NbtFileError> {
        if self.unwritten.is_empty() && !self.last_id_unwritten {
            return Ok(());
        }
        fs::create_dir_all(&self.dir).map_err(|source| NbtFileError::Io {
            path: self.dir.clone(),
            source,
        })?;
        // An I/O error wins over one that no retry mends: the caller retries only the former.
        let mut worst = None;
        self.unwritten.retain(|id| {
            let Some(Some(document)) = self.documents.get(id) else {
                return false;
            };
            let path = self.dir.join(format!("{id}.dat"));
            match write_saved_data(&path, document) {
                Ok(()) => false,
                Err(error) => {
                    keep_worst(&mut worst, error);
                    true
                }
            }
        });
        if self.last_id_unwritten
            && let Some(document) = &self.last_id
        {
            match write_saved_data(&self.last_id_path, document) {
                Ok(()) => self.last_id_unwritten = false,
                Err(error) => {
                    keep_worst(&mut worst, error);
                }
            }
        }
        worst.map_or(Ok(()), Err)
    }
}

/// Keeps the first error, unless a later one is an I/O error and the kept one is not.
fn keep_worst(kept: &mut Option<NbtFileError>, error: NbtFileError) {
    let io = |e: &NbtFileError| matches!(e, NbtFileError::Io { .. });
    if kept.as_ref().is_none_or(|old| io(&error) && !io(old)) {
        *kept = Some(error);
    }
}

impl TicketsDocument {
    /// Reads `level`'s `chunk_tickets` and the `portal` and `forced` tickets it holds.
    fn read(
        paths: &WorldPaths,
        level: LevelId,
    ) -> Result<(Self, Vec<StoredPortalTicket>, Vec<ChunkPos>), OpenError> {
        let path = saved_data::data_file(paths, DataScope::Dimension(level), CHUNK_TICKETS)?;
        let found = SavedDoc::load(&path, CHUNK_TICKETS)?;
        let (stored, forced) = found.data().map_or_else(
            || (Vec::new(), Vec::new()),
            |data| {
                (
                    saved_data::read_portal_tickets(data),
                    saved_data::read_forced_chunks(data),
                )
            },
        );
        let document = Self {
            document: writable(found),
            path,
            saved: false,
        };
        Ok((document, stored, forced))
    }

    /// Merges the save's `portal` and `forced` tickets, when it carries them.
    fn apply_save(&mut self, save: &LevelSave) {
        let Some(document) = &mut self.document else {
            return;
        };
        // Vanilla saves a `chunk_tickets` document only once its tickets changed, so a
        // level that never held a ticket gets no file.
        let before = document.compound("data").cloned().unwrap_or_default();
        if let Some(tickets) = &save.portal_tickets {
            saved_data::write_portal_tickets(document.compound_entry("data"), tickets);
        }
        if let Some(forced) = &save.forced_chunks {
            saved_data::write_forced_chunks(document.compound_entry("data"), forced);
        }
        if *document.compound_entry("data") != before {
            document.insert("DataVersion", gate::current_data_version());
            self.saved = true;
        }
    }

    /// Writes the document once a save carried the tickets.
    fn write(&self) -> Result<(), NbtFileError> {
        match &self.document {
            Some(document) if self.saved => write_saved_data(&self.path, document),
            _ => Ok(()),
        }
    }
}

/// The documents a level other than the overworld keeps in its own `data/` folder.
#[derive(Debug, Clone, PartialEq)]
struct OtherLevelDocuments {
    level: LevelId,
    /// The level's `paper/level_overrides` document (`None`: refused or unreadable).
    level_overrides: Option<Compound>,
    level_overrides_path: PathBuf,
    /// The level's `paper/metadata` document when Plank created it this session (the level
    /// had none); it is written with each save of the level. An existing file is never
    /// rewritten.
    new_metadata: Option<Compound>,
    metadata_path: PathBuf,
    /// Whether a save of the level has been applied this session (only then are its files
    /// written).
    saved: bool,
    /// The end's `ender_dragon_fight` document and where it lives (the end only; `None`
    /// inside: refused or unreadable, never written).
    end_fight: Option<EndFightDocument>,
    /// The level's `chunk_tickets` document (M12 Q3).
    chunk_tickets: TicketsDocument,
    /// The level's `weather` document.
    weather: WeatherDocument,
    /// The level's `world_clocks` document.
    world_clocks: ClocksDocument,
    /// The level's `world_border` document.
    border: BorderDocument,
    /// The level's `raids` document (M11e).
    raids: RaidsDocument,
}

/// The end's `ender_dragon_fight` as read: written once a save carried the fight's values.
#[derive(Debug, Clone, PartialEq)]
struct EndFightDocument {
    document: Option<Compound>,
    path: PathBuf,
    /// Whether a save has carried the values this session.
    saved: bool,
}

impl LevelDocuments {
    /// The world spawn of an overworld save in `level.dat`.
    fn apply_spawn(&mut self, spawn: Option<SpawnPoint>) {
        if let Some(spawn) = spawn {
            let changed = spawn != self.spawn;
            level_dat::apply_spawn(self.level_dat.compound_entry("Data"), spawn, changed);
            self.spawn = spawn;
            // Paper searches a new spawn in an overworld that is not initialised, and
            // would lose one just set there. An unchanged spawn may be another level's.
            if changed
                && spawn.level == LevelId::OVERWORLD
                && let Some(overrides) = &mut self.level_overrides
            {
                overrides.compound_entry("data").insert("initialized", true);
            }
        }
    }

    /// The overworld's `paper/level_overrides` with all the fields Paper requires.
    fn complete_overworld_overrides(&mut self) {
        let empty = Compound::new();
        let level_data = self.level_dat.compound("Data").unwrap_or(&empty);
        if let Some(overrides) = &mut self.level_overrides {
            let data = overrides.compound_entry("data");
            OtherLevelDocuments::complete_level_overrides(data, LevelId::OVERWORLD, level_data);
        }
    }

    /// The stopwatches and the loot random sequences: server-wide root documents a save carries whole.
    fn apply_global_saves(&mut self, save: &LevelSave) {
        self.stopwatches.apply_save(save.stopwatches.as_deref());
        self.random_sequences
            .apply_save(save.random_sequences.as_deref());
    }

    /// Merges a level save into the documents (R54): `level.dat`'s owned keys; every clock of
    /// the per-dimension `world_clocks` (the root copy is never written);
    /// `level_overrides.game_time`; and, when the save carries them, the game rules, the
    /// weather, the difficulty settings and the spawn. `now_ms` becomes `LastPlayed`.
    ///
    /// Like Paper for the overworld, the difficulty settings go to both `level_overrides` and
    /// `level.dat` (hardcore stays as stored); the spawn goes to `level_overrides` and to
    /// `level.dat` with its dimension.
    ///
    /// A save of another level merges `game_time`, the difficulty settings and the spawn into
    /// that level's `paper/level_overrides` only; a save of a level the world does not have
    /// is ignored.
    ///
    /// The spawn of a save of the overworld may name another level (`/setworldspawn` there).
    /// As Paper keeps it, that level's own `level_overrides` hold the spawn, the overworld's
    /// stay as stored, and `level.dat`'s `spawn` and `paperSpawnDimension` name the level.
    /// A save that did not change the spawn keeps a stored dimension this server does not
    /// use.
    pub(crate) fn apply_save(&mut self, save: &LevelSave, now_ms: i64) {
        // The one-time POI repair record lives in the root `level.dat`, whatever level
        // noticed the repair ran; the write below flushes it with the next save.
        if save.poi_ticket_repair_done == Some(true) {
            level_dat::set_poi_repair_done(&mut self.level_dat);
        }
        let spawn = save.spawn.filter(|_| save.level == LevelId::OVERWORLD);
        let elsewhere = save
            .spawn
            .filter(|spawn| spawn.level != LevelId::OVERWORLD)
            .filter(|spawn| self.others.iter().any(|o| o.level == spawn.level));
        let local;
        let save = if elsewhere.is_some() {
            local = LevelSave {
                spawn: None,
                ..save.clone()
            };
            &local
        } else {
            save
        };
        if let Some(spawn) = elsewhere
            && save.level == LevelId::OVERWORLD
            && let Some(other) = self.others.iter_mut().find(|o| o.level == spawn.level)
        {
            let empty = Compound::new();
            let level_data = self.level_dat.compound("Data").unwrap_or(&empty);
            other.set_spawn(spawn, level_data);
        }
        if save.level != LevelId::OVERWORLD {
            let level_data = self.level_dat.compound("Data").cloned().unwrap_or_default();
            if let Some(other) = self.others.iter_mut().find(|o| o.level == save.level) {
                other.apply_save(save, &level_data);
            }
            return;
        }
        level_dat::apply_save(&mut self.level_dat, save, &self.level_name, now_ms);
        self.chunk_tickets.apply_save(save);
        self.border.apply_save(save);
        self.raids.apply_save(save);
        self.wandering_trader
            .apply_save(save.wandering_trader.as_deref());
        self.scoreboard.apply_save(save.scoreboard.as_deref());
        self.apply_global_saves(save);
        if let Some(changes) = &save.command_storage {
            self.command_storage.apply_save(&self.paths, changes);
        }
        if let Some(events) = save.custom_boss_events.as_deref() {
            let legacy = self
                .level_dat
                .compound("Data")
                .is_some_and(|data| data.contains_key("CustomBossEvents"));
            // Vanilla's saved data is created lazily: a world that never had a boss bar must
            // not get an empty file (and a `data` folder). Once the file exists, an empty save
            // still clears the last bar.
            if !events.is_empty() || legacy || self.custom_boss_events.path.exists() {
                self.custom_boss_events.apply_save(Some(events));
                // Older worlds kept the bars in `level.dat`; vanilla's datafixer moves them,
                // so the stale copy goes once the saved data is written.
                let _ = self
                    .level_dat
                    .compound_entry("Data")
                    .remove("CustomBossEvents");
            }
        }
        if let Some(clocks) = &mut self.world_clocks {
            clocks.insert("DataVersion", gate::current_data_version());
            saved_data::write_clocks(clocks.compound_entry("data"), &save.clocks);
        }
        let empty = Compound::new();
        let stored_difficulty = difficulty(
            self.level_overrides
                .as_ref()
                .and_then(|o| o.compound("data")),
            self.level_dat.compound("Data").unwrap_or(&empty),
        );
        self.apply_overworld_overrides(save, stored_difficulty);
        level_dat::apply_world_values(
            self.level_dat.compound_entry("Data"),
            save,
            stored_difficulty,
        );
        self.apply_spawn(spawn);
        self.complete_overworld_overrides();
        if let (Some(rules), Some(document)) = (&save.game_rules, &mut self.game_rules) {
            document.insert("DataVersion", gate::current_data_version());
            saved_data::write_game_rules(document.compound_entry("data"), rules);
            self.game_rules_saved = true;
        }
        if let (Some(weather), Some(document)) = (&save.weather, &mut self.weather) {
            document.insert("DataVersion", gate::current_data_version());
            saved_data::write_weather(document.compound_entry("data"), weather);
            self.weather_saved = true;
        }
    }

    /// The overworld's part of a save in its `paper/level_overrides`, and the `initialized`
    /// flag in `level.dat` too.
    fn apply_overworld_overrides(&mut self, save: &LevelSave, stored: DifficultySettings) {
        if let Some(initialized) = save.initialized {
            self.level_dat
                .compound_entry("Data")
                .insert("initialized", initialized);
        }
        let Some(overrides) = &mut self.level_overrides else {
            return;
        };
        overrides.insert("DataVersion", gate::current_data_version());
        let data = overrides.compound_entry("data");
        data.insert("game_time", save.game_time);
        if let Some(setting) = save.difficulty {
            let settings = DifficultySettings {
                difficulty: setting.difficulty,
                locked: setting.locked,
                ..stored
            };
            data.insert("difficulty_settings", settings.to_compound());
        }
        if let Some(spawn) = save.spawn {
            data.insert("spawn", saved_data::spawn_compound(spawn));
        }
        if let Some(initialized) = save.initialized {
            data.insert("initialized", initialized);
        }
        // A process that died between the two files of the search's save left `level.dat`
        // false: the next save repairs it, so no other level copies the stale value.
        if data.boolean("initialized") == Some(true) {
            let level = self.level_dat.compound_entry("Data");
            if level.boolean("initialized") == Some(false) {
                level.insert("initialized", true);
            }
        }
    }

    /// Writes the documents in the order `level_overrides`, `world_clocks`, `game_rules`,
    /// `weather`, `level.dat` (R54, R56); `game_rules` and `weather` only once a save carried
    /// their values. Saved data is replaced atomically; `level.dat` with vanilla's
    /// `safeReplaceFile`, which keeps the previous file as `level.dat_old`.
    ///
    /// Every file is attempted even if an earlier one fails (one unwritable file must not stop
    /// the others from being saved); the first error is returned. The other levels' files
    /// follow, for each level saved this session.
    // The shutdown retry writes per level (`write_level`); this all-levels form is the
    // unit tests' entry point.
    #[allow(dead_code)]
    pub(crate) fn write(&self) -> Result<(), NbtFileError> {
        let overworld = self.write_overworld();
        let mut first_error = overworld.err();
        for other in &self.others {
            if let Err(error) = other.write() {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Writes the files of `level` only: [`Self::write`]'s overworld files, or another
    /// level's `paper/level_overrides` and new `paper/metadata`.
    pub(crate) fn write_level(&self, level: LevelId) -> Result<(), NbtFileError> {
        if level == LevelId::OVERWORLD {
            return self.write_overworld();
        }
        self.others
            .iter()
            .find(|other| other.level == level)
            .map_or(Ok(()), OtherLevelDocuments::write)
    }

    /// Merges a (server-wide) map save into the map documents.
    pub(crate) fn apply_maps_save(&mut self, save: &MapsSave) {
        self.maps.apply_save(save);
    }

    /// Writes the map documents that are not on disk yet (not part of a level's files).
    pub(crate) fn write_maps(&mut self) -> Result<(), NbtFileError> {
        self.maps.write()
    }

    fn write_overworld(&self) -> Result<(), NbtFileError> {
        let mut first_error = None;
        let mut record = |result: Result<(), NbtFileError>| {
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        };
        if let Some(overrides) = &self.level_overrides {
            record(write_saved_data(&self.level_overrides_path, overrides));
        }
        // The level holding the world spawn goes before `level.dat` names it: a process
        // that dies in between must not leave the key pointing at that level's old spawn.
        if let Some(holder) = self.others.iter().find(|o| o.level == self.spawn.level) {
            record(holder.write());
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
        record(self.chunk_tickets.write());
        record(self.border.write());
        record(self.raids.write());
        record(self.wandering_trader.write());
        record(self.scoreboard.write());
        record(self.custom_boss_events.write());
        record(self.stopwatches.write());
        record(self.random_sequences.write());
        record(self.command_storage.write());
        record(write_level_dat(&self.paths, &self.level_dat));
        first_error.map_or(Ok(()), Err)
    }
}

impl OtherLevelDocuments {
    /// Reads the Paper data of `level` (a level other than the overworld). A level without
    /// `paper/metadata` gets a new random UUID, written with its first save; a refused or
    /// unreadable one (or one without a UUID) also gets a random UUID for this session, but
    /// the file is never written.
    fn read(
        paths: &WorldPaths,
        level: LevelId,
        fallback_difficulty: DifficultySettings,
        fallback_game_time: i64,
    ) -> Result<(Self, LevelData), OpenError> {
        let scope = DataScope::Dimension(level);
        let metadata_path = saved_data::data_file(paths, scope, METADATA)?;
        let metadata = SavedDoc::load(&metadata_path, METADATA)?;
        let stored_uuid = metadata.data().and_then(saved_data::metadata_uuid);
        let world_uuid = stored_uuid.unwrap_or_else(random_uuid);
        let new_metadata = (metadata == SavedDoc::Absent)
            .then(|| saved_data::wrap(saved_data::metadata_for(world_uuid)));
        if stored_uuid.is_none() && new_metadata.is_none() {
            warn!(
                "{} holds no usable world UUID; players saved in that level this session get a \
                 temporary one",
                metadata_path.display()
            );
        }
        let border_path = saved_data::data_file(paths, scope, WORLD_BORDER)?;
        let border = SavedDoc::load(&border_path, WORLD_BORDER)?;
        let (border, stored_border) = BorderDocument::read(border_path, border);
        let weather_path = saved_data::data_file(paths, scope, WEATHER)?;
        let weather_doc = SavedDoc::load(&weather_path, WEATHER)?;
        let (weather, stored_weather) = WeatherDocument::read(weather_path, weather_doc);
        let clocks_path = saved_data::data_file(paths, scope, WORLD_CLOCKS)?;
        let clocks_doc = SavedDoc::load(&clocks_path, WORLD_CLOCKS)?;
        let (world_clocks, stored_clocks) = ClocksDocument::read(clocks_path, clocks_doc);
        let level_overrides_path = saved_data::data_file(paths, scope, LEVEL_OVERRIDES)?;
        let overrides = SavedDoc::load(&level_overrides_path, LEVEL_OVERRIDES)?;
        // Paper's per-level difficulty: this level's overrides, else the overworld's.
        let settings = overrides
            .data()
            .and_then(DifficultySettings::read)
            .unwrap_or(fallback_difficulty);
        // Paper's per-level game time: this level's overrides, else the overworld's
        // (a level Paper created from the live level data starts at the root time).
        let stored_game_time = overrides
            .data()
            .and_then(|data| data.long("game_time"))
            .unwrap_or(fallback_game_time);
        let (end_fight, stored_fight) = if level == LevelId::END {
            let path = saved_data::data_file(paths, scope, ENDER_DRAGON_FIGHT)?;
            let found = SavedDoc::load(&path, ENDER_DRAGON_FIGHT)?;
            let stored = found.data().map(saved_data::read_end_fight);
            let document = EndFightDocument {
                document: writable(found),
                path,
                saved: false,
            };
            (Some(document), stored)
        } else {
            (None, None)
        };
        let (chunk_tickets, portal_tickets, forced_chunks) = TicketsDocument::read(paths, level)?;
        let (raids, stored_raids) = RaidsDocument::read(paths, level)?;
        let documents = Self {
            level,
            level_overrides: writable(overrides),
            level_overrides_path,
            new_metadata,
            metadata_path,
            saved: false,
            end_fight,
            chunk_tickets,
            weather,
            world_clocks,
            border,
            raids,
        };
        Ok((
            documents,
            LevelData {
                level,
                world_uuid,
                end_fight: stored_fight,
                raids: stored_raids,
                border: stored_border,
                portal_tickets,
                forced_chunks,
                weather: stored_weather,
                clocks: stored_clocks,
                game_time: stored_game_time,
                difficulty: settings.difficulty,
                difficulty_locked: settings.locked,
            },
        ))
    }

    /// Stores the world spawn in this level's `paper/level_overrides`, initialised: Paper
    /// would search a new spawn in a level that is not, and lose this one.
    fn set_spawn(&mut self, spawn: SpawnPoint, level_data: &Compound) {
        self.saved = true;
        let Some(overrides) = &mut self.level_overrides else {
            return;
        };
        overrides.insert("DataVersion", gate::current_data_version());
        let data = overrides.compound_entry("data");
        data.insert("spawn", saved_data::spawn_compound(spawn));
        data.insert("initialized", true);
        Self::complete_level_overrides(data, self.level, level_data);
    }

    /// Merges a save into `paper/level_overrides`: `game_time`, and the difficulty settings
    /// (hardcore as stored, falling back to `level.dat`'s `Data`) and the spawn when the save
    /// carries them.
    fn apply_save(&mut self, save: &LevelSave, level_data: &Compound) {
        self.saved = true;
        self.chunk_tickets.apply_save(save);
        self.weather.apply_save(save);
        self.world_clocks.apply_save(save);
        self.border.apply_save(save);
        self.raids.apply_save(save);
        if let (Some(state), Some(fight)) = (&save.end_fight, &mut self.end_fight)
            && let Some(document) = &mut fight.document
        {
            document.insert("DataVersion", gate::current_data_version());
            saved_data::write_end_fight(document.compound_entry("data"), state);
            fight.saved = true;
        }
        let Some(overrides) = &mut self.level_overrides else {
            return;
        };
        let stored_difficulty = difficulty(overrides.compound("data"), level_data);
        overrides.insert("DataVersion", gate::current_data_version());
        let data = overrides.compound_entry("data");
        Self::complete_level_overrides(data, self.level, level_data);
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

    /// Fills the fields a level's `paper/level_overrides` lacks with what Paper's import of
    /// this world puts there: Paper (26.3 and 26.4) rejects a document without all of them.
    /// Only the level the world spawn is in is initialised, and only when `level.dat`'s spawn,
    /// the filler for a missing one, is in it too; Paper searches a spawn in the others.
    /// Fields already there stay.
    fn complete_level_overrides(data: &mut Compound, level: LevelId, level_data: &Compound) {
        let respawn = respawn_dimension(level_data);
        let respawn = respawn.as_deref().or(LevelId::OVERWORLD.name());
        let mut imported = import::level_overrides_from(level_data);
        let initialized = level_data.boolean("initialized").unwrap_or(true);
        let elsewhere = level_data
            .compound("spawn")
            .and_then(saved_data::spawn_dimension)
            .is_some_and(|dimension| Some(dimension.as_str()) != level.name());
        let initialized = initialized && level.name() == respawn && !elsewhere;
        imported.insert("initialized", initialized);
        for (key, value) in imported.iter() {
            if !data.contains_key(key) {
                data.insert(key, value.clone());
            }
        }
    }

    /// Writes `paper/level_overrides` and a new `paper/metadata` once a save was applied.
    fn write(&self) -> Result<(), NbtFileError> {
        if !self.saved {
            return Ok(());
        }
        let mut first_error = None;
        if let Some(overrides) = &self.level_overrides
            && let Err(error) = write_saved_data(&self.level_overrides_path, overrides)
        {
            first_error = Some(error);
        }
        if let Some(metadata) = &self.new_metadata
            && let Err(error) = write_saved_data(&self.metadata_path, metadata)
        {
            first_error.get_or_insert(error);
        }
        if let Some(fight) = &self.end_fight
            && fight.saved
            && let Some(document) = &fight.document
            && let Err(error) = write_saved_data(&fight.path, document)
        {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.chunk_tickets.write() {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.weather.write() {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.world_clocks.write() {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.border.write() {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.raids.write() {
            first_error.get_or_insert(error);
        }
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
/// exists (Paper would regenerate it and change the seed), when it is refused, unreadable or
/// names no seed or overworld, or when any saved data would need a conversion. Other unreadable
/// or versionless saved data falls back to defaults (R52's table) and is never rewritten.
#[allow(
    clippy::too_many_lines,
    reason = "one read per saved-data document, in level.dat order"
)]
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

    let (seed, dimensions) = read_world_gen_settings(paths, level_name, fallback)?;
    // The clocks may come from the root copy (which the import then copies into the
    // overworld); they are always saved per dimension, never to the root (R54).
    let (_, clocks) = lookup(paths, WORLD_CLOCKS, fallback)?;
    let (_, game_rules) = lookup(paths, GAME_RULES, fallback)?;
    let (_, weather) = lookup(paths, WEATHER, fallback)?;
    let (border_path, border) = lookup(paths, WORLD_BORDER, fallback)?;
    let (mut border, stored_border) = BorderDocument::read(border_path, border);
    // A vanilla-layout root copy is read for its values, but the border is saved per
    // dimension (R54), like the clocks: the import leaves the root files untouched.
    border.path = saved_data::overworld_file(paths, WORLD_BORDER)?;
    let overrides_path = saved_data::overworld_file(paths, LEVEL_OVERRIDES)?;
    let mut overrides = SavedDoc::load(&overrides_path, LEVEL_OVERRIDES)?;
    let metadata_path = saved_data::overworld_file(paths, METADATA)?;
    let metadata = SavedDoc::load(&metadata_path, METADATA)?;
    for id in [WORLD_GEN_SETTINGS, WORLD_CLOCKS, GAME_RULES, WEATHER] {
        if copies_differ(paths, id)? {
            warn!(
                "Both data/minecraft/{}.dat and the overworld copy exist and differ; using the \
                 overworld copy (Paper behaviour)",
                id.trim_start_matches("minecraft:")
            );
        }
    }

    if level_dat::redstone_experiments(level_data) {
        warn!(
            "The world enables the redstone_experiments feature; Plank ignores it and runs \
             vanilla redstone"
        );
    }

    let mut others = Vec::new();
    let mut levels = Vec::new();
    // The overworld's difficulty settings: a level without its own overrides keeps them.
    let fallback_difficulty = difficulty(overrides.data(), level_data);
    // The overworld's game time likewise (its overrides', else `level.dat`'s `Time`).
    let fallback_game_time = overrides
        .data()
        .and_then(|data| data.long("game_time"))
        .or_else(|| level_data.long("Time"))
        .unwrap_or(0);
    for &(level, _) in &dimensions {
        if level != LevelId::OVERWORLD {
            let (documents, data) =
                OtherLevelDocuments::read(paths, level, fallback_difficulty, fallback_game_time)?;
            others.push(documents);
            levels.push(data);
        }
    }

    let (chunk_tickets, portal_tickets, forced_chunks) =
        TicketsDocument::read(paths, LevelId::OVERWORLD)?;
    let (raids, stored_raids) = RaidsDocument::read(paths, LevelId::OVERWORLD)?;
    // A vanilla-layout root copy is read for its values, saved per dimension.
    let (_, trader) = lookup(paths, WANDERING_TRADER, fallback)?;
    let stored_trader = trader.data().cloned();
    let wandering_trader = GlobalDocument {
        document: writable(trader),
        path: saved_data::overworld_file(paths, WANDERING_TRADER)?,
        saved: false,
    };
    let (scoreboard, stored_scoreboard) = GlobalDocument::read(paths, SCOREBOARD)?;
    let (custom_boss_events, stored_boss_events) = GlobalDocument::read(paths, CUSTOM_BOSS_EVENTS)?;
    let (stopwatches, stored_stopwatches) = GlobalDocument::read(paths, STOPWATCHES)?;
    let (random_sequences, stored_sequences) = GlobalDocument::read(paths, RANDOM_SEQUENCES)?;
    // 26.x keeps the boss bars as saved data; an older world still has them in level.dat.
    let stored_boss_events =
        stored_boss_events.or_else(|| level_data.compound("CustomBossEvents").cloned());
    let command_storage = CommandStorageDocuments::read(paths)?;
    let level_ids: Vec<LevelId> = dimensions.iter().map(|(level, _)| *level).collect();
    let (maps, stored_maps, last_map_id) = MapsDocument::read(paths, &level_ids)?;
    // The import writes files, so it runs once every saved-data file has been accepted.
    let mut world_uuid = metadata.data().and_then(saved_data::metadata_uuid);
    if !has_paper_data {
        let imported = import::run(paths, level_data)?;
        if let Some(document) = imported.level_overrides {
            overrides = SavedDoc::Accepted(document);
        }
        world_uuid = world_uuid.or(imported.world_uuid);
    }
    let override_data = overrides.data();
    let settings = difficulty(override_data, level_data);
    let (written_by_plank, poi_ticket_repair_done) = level_dat::poi_repair_flags(level_data);
    let info = WorldInfo {
        level_name: level_name.to_owned(),
        created: false,
        seed,
        dimensions,
        levels,
        spawn: spawn(override_data, level_data, &others),
        // As Paper, the overworld's overrides decide; `level.dat` only without them. A
        // world whose `level.dat` puts the spawn in another level counts as initialised:
        // its import left the overrides false with that level's coordinates in them.
        initialized: spawn_is_elsewhere(level_data)
            || override_data
                .and_then(|o| o.boolean("initialized"))
                .or_else(|| level_data.boolean("initialized"))
                .unwrap_or(true),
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
        border: stored_border,
        portal_tickets,
        forced_chunks,
        raids: stored_raids,
        wandering_trader: stored_trader,
        scoreboard: stored_scoreboard,
        command_storage: command_storage.contents(),
        maps: stored_maps,
        last_map_id,
        custom_boss_events: stored_boss_events,
        stopwatches: stored_stopwatches,
        random_sequences: stored_sequences,
        written_by_plank,
        poi_ticket_repair_done,
    };
    let documents = LevelDocuments {
        paths: paths.clone(),
        level_name: level_name.to_owned(),
        level_dat,
        spawn: info.spawn,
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
        chunk_tickets,
        border,
        raids,
        wandering_trader,
        scoreboard,
        custom_boss_events,
        stopwatches,
        random_sequences,
        command_storage,
        maps,
        others,
    };
    Ok(Some((documents, info)))
}

/// Reads `world_gen_settings` (R52, R53): its absence, refusal or unreadability stops the
/// server, since guessing would change the seed or the generator.
fn read_world_gen_settings(
    paths: &WorldPaths,
    level_name: &str,
    fallback: bool,
) -> Result<(i64, Vec<(LevelId, StoredGenerator)>), OpenError> {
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
        SavedDoc::Refused(Some(found)) if found > gate::current_data_version() => {
            Err(OpenError::TooNew {
                level: level_name.to_owned(),
                file: path,
                found,
            })
        }
        SavedDoc::Refused(Some(found)) => Err(saved_data::refusal(&path, found)),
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
    // `world_gen_settings` has its own refusals.
    let read = |path: &Path| {
        if id == WORLD_GEN_SETTINGS {
            Ok(SavedDoc::read(path, id))
        } else {
            SavedDoc::load(path, id)
        }
    };
    let mut found = (overworld.clone(), read(&overworld)?);
    if fallback && found.1 == SavedDoc::Absent {
        let root = saved_data::root_file(paths, id)?;
        found = (root.clone(), read(&root)?);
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

/// Whether `level.dat`'s `spawn` names a level other than the overworld.
fn spawn_is_elsewhere(level_data: &Compound) -> bool {
    level_data
        .compound("spawn")
        .and_then(saved_data::spawn_dimension)
        .is_some_and(|dimension| Some(dimension.as_str()) != LevelId::OVERWORLD.name())
}

/// Paper's respawn dimension: `level.dat`'s `paperSpawnDimension`, else the dimension of its
/// `spawn`.
fn respawn_dimension(level_data: &Compound) -> Option<String> {
    level_data
        .string("paperSpawnDimension")
        .map(str::to_owned)
        .or_else(|| {
            level_data
                .compound("spawn")
                .and_then(saved_data::spawn_dimension)
        })
}

/// The spawn (R53): `level_overrides.spawn`, else `level.dat`'s `spawn`, else the origin.
///
/// Paper's respawn dimension (`level.dat`'s `paperSpawnDimension`, else the dimension of its
/// `spawn`) picks the level whose own `level_overrides` hold the spawn, else (a vanilla
/// world) `level.dat`'s `spawn` when it names that level. A respawn dimension that is not a
/// loaded level, or without either spawn, leaves the overworld's.
fn spawn(
    overrides: Option<&Compound>,
    level_data: &Compound,
    others: &[OtherLevelDocuments],
) -> SpawnPoint {
    let respawn_level = respawn_dimension(level_data)
        .and_then(|name| LevelId::from_name(&name))
        .filter(|level| *level != LevelId::OVERWORLD);
    if let Some(level) = respawn_level
        && let Some(other) = others.iter().find(|o| o.level == level)
    {
        let own = other
            .level_overrides
            .as_ref()
            .and_then(|o| o.compound("data"))
            .and_then(|d| d.compound("spawn"))
            .and_then(|s| saved_data::read_spawn(s, false));
        let root = || {
            level_data
                .compound("spawn")
                .filter(|s| saved_data::spawn_dimension(s).as_deref() == level.name())
                .and_then(|s| saved_data::read_spawn(s, true))
        };
        if let Some(spawn) = own.or_else(root) {
            return SpawnPoint { level, ..spawn };
        }
    }
    overworld_spawn(overrides, level_data)
}

/// The overworld's own spawn.
fn overworld_spawn(overrides: Option<&Compound>, level_data: &Compound) -> SpawnPoint {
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
