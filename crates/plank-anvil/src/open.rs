//! Opening a world (§3.4 `open_world`): lock it, read or create its level, then start the
//! storage engine.
//!
//! Opening runs synchronously in the composition root, before the game thread starts, so the
//! game thread never waits on disk (G10). Every reason to refuse a world (a held lock, a
//! refused or unreadable `level.dat`, orphaned data in a folder without one) is reported here,
//! before the server accepts anyone.

use std::fs;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use plank_ports::{IoCompletionSink, WorldInfo};
use plank_types::{Difficulty, GameMode};
use tracing::info;

use crate::compression::RegionCompression;
use crate::error::OpenError;
use crate::fault::FaultHook;
use crate::io::{AnvilStorage, EngineConfig};
use crate::layout::WorldPaths;
use crate::level::{self, LevelDocuments, WorldPreset};
use crate::session_lock::SessionLock;

/// How to open a world.
#[derive(Debug, Clone)]
pub struct AnvilOptions {
    /// The world folder (created if missing).
    pub world_dir: PathBuf,
    /// The world's name (`level-name`), written as `LevelName` and used in messages.
    pub level_name: String,
    /// The compression of written chunk records (`region-file-compression`).
    pub compression: RegionCompression,
    /// Chunk worker threads.
    pub io_threads: usize,
    /// Region files each chunk worker keeps open.
    pub region_cache_per_worker: usize,
    /// The settings of a world created by this start.
    pub new_world: NewWorldOptions,
    /// Fault injection for tests; `None` in production.
    #[doc(hidden)]
    pub fault_hook: Option<Arc<dyn FaultHook>>,
}

impl AnvilOptions {
    /// Options with the defaults: deflate, `clamp(cpus / 2, 1, 4)` chunk workers and
    /// `max(8, 256 / workers)` open regions per worker (enough for every region a
    /// view-distance-32 player touches, without exhausting file handles).
    pub fn new(world_dir: PathBuf, level_name: String, new_world: NewWorldOptions) -> Self {
        let cpus = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
        let io_threads = (cpus / 2).clamp(1, 4);
        Self {
            world_dir,
            level_name,
            compression: RegionCompression::default(),
            io_threads,
            region_cache_per_worker: (256 / io_threads).max(8),
            new_world,
            fault_hook: None,
        }
    }
}

/// The settings of a world created by this start (R55).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWorldOptions {
    /// The seed (`level-seed`).
    pub seed: i64,
    /// The default game mode (`gamemode`).
    pub game_mode: GameMode,
    /// The difficulty (`difficulty`).
    pub difficulty: Difficulty,
    /// Whether the world is hardcore (`hardcore`).
    pub hardcore: bool,
    /// The world preset whose level stems are stored (`level-type`, with
    /// `generator-settings` for `flat`).
    pub preset: WorldPreset,
    /// Store `generate_structures` on (`generate-structures`). A superflat world always
    /// stores it off (decision 17).
    pub generate_structures: bool,
    /// The Y of the spawn block.
    pub spawn_y: i32,
}

/// Opens (or creates) the world described by `options`. Blocking: it runs in the composition
/// root before the game thread starts.
///
/// 1. Creates the folder and takes `session.lock` (R50), failing fast if another server holds
///    it.
/// 2. Reads the level (R51-R53, importing a vanilla layout when needed).
/// 3. A folder without `level.dat` (or `level.dat_old`) gets a new world of the configured
///    preset (R55), unless it holds orphaned world data, and is then read back through the
///    same path, with [`WorldInfo::created`] set.
///
/// The lock is held by the returned [`OpenedWorld`] and then by its storage; any error
/// releases it.
pub fn open_world(options: AnvilOptions) -> Result<OpenedWorld, OpenError> {
    let dir = &options.world_dir;
    fs::create_dir_all(dir).map_err(|source| OpenError::Io {
        path: dir.clone(),
        source,
    })?;
    let lock = SessionLock::acquire(dir)?;
    let paths = WorldPaths::new(dir.clone());
    let name = &options.level_name;
    info!("Preparing level \"{name}\"");

    let (documents, info) = if let Some(level) = level::read_level(&paths, name)? {
        level
    } else {
        level::create_world(&paths, name, &options.new_world)?;
        let (documents, mut info) =
            level::read_level(&paths, name)?.ok_or_else(|| OpenError::LevelUnreadable {
                dir: dir.clone(),
                reason: "the new world's level.dat cannot be found after creating it".to_owned(),
            })?;
        info.created = true;
        info!(
            "Created a new world \"{name}\" (seed {}, {})",
            info.seed,
            describe(&options.new_world.preset)
        );
        (documents, info)
    };
    Ok(OpenedWorld {
        options,
        paths,
        info,
        documents,
        lock,
    })
}

/// How the log names a new world's preset.
fn describe(preset: &WorldPreset) -> &'static str {
    match preset {
        WorldPreset::Normal => "noise overworld",
        WorldPreset::Flat(_) => "superflat",
        other => other.id(),
    }
}

/// A world that is open and locked, whose storage engine is not running yet.
#[derive(Debug)]
pub struct OpenedWorld {
    options: AnvilOptions,
    paths: WorldPaths,
    info: WorldInfo,
    documents: LevelDocuments,
    lock: SessionLock,
}

impl OpenedWorld {
    /// What the application needs to know about the world.
    pub fn info(&self) -> &WorldInfo {
        &self.info
    }

    /// Starts the storage engine, which reports to `sink`. The storage takes over the lock and
    /// releases it at the end of [`plank_ports::WorldStorage::shutdown`].
    pub fn start(self, sink: Arc<dyn IoCompletionSink>) -> AnvilStorage {
        let config = EngineConfig {
            paths: self.paths,
            compression: self.options.compression,
            io_threads: self.options.io_threads,
            region_cache_per_worker: self.options.region_cache_per_worker,
            fault_hook: self.options.fault_hook,
            documents: self.documents,
            lock: self.lock,
        };
        AnvilStorage::start(config, sink)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_world() -> NewWorldOptions {
        NewWorldOptions {
            seed: 1,
            game_mode: GameMode::Creative,
            difficulty: Difficulty::Easy,
            hardcore: false,
            preset: WorldPreset::Flat(plank_ports::FlatSettings::classic()),
            generate_structures: false,
            spawn_y: -60,
        }
    }

    #[test]
    fn default_options() {
        let new_world = new_world();
        let options = AnvilOptions::new(PathBuf::from("world"), "world".into(), new_world.clone());
        assert_eq!(options.compression, RegionCompression::Zlib);
        assert!((1..=4).contains(&options.io_threads));
        assert_eq!(
            options.region_cache_per_worker,
            (256 / options.io_threads).max(8)
        );
        assert!(options.fault_hook.is_none());
        assert_eq!(options.new_world, new_world);
    }

    #[test]
    fn a_failed_open_releases_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        // Orphaned player data: refused, and the lock must not stay held.
        let players = dir.path().join("players").join("data");
        fs::create_dir_all(&players).unwrap();
        fs::write(players.join("x.dat"), b"x").unwrap();
        let options = AnvilOptions::new(dir.path().to_path_buf(), "world".into(), new_world());
        assert!(matches!(
            open_world(options),
            Err(OpenError::OrphanWorldData { .. })
        ));
        drop(SessionLock::acquire(dir.path()).unwrap());
    }
}
