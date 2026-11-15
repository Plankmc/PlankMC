//! Opening a world (§3.4 `open_world`): lock, read or create the level, then start the
//! storage engine.
//!
//! The options are final; opening arrives with the storage engine work (M3). Until then
//! [`open_world`] always fails, so a server cannot run on a world it would not persist.

use std::convert::Infallible;
use std::io;
use std::num::NonZeroUsize;
use std::path::PathBuf;
use std::sync::Arc;

use plank_ports::{FlatSettings, IoCompletionSink, WorldInfo};
use plank_types::{Difficulty, GameMode};

use crate::compression::RegionCompression;
use crate::error::OpenError;
use crate::fault::FaultHook;
use crate::io::AnvilStorage;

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
    /// The superflat settings to store.
    pub flat: FlatSettings,
    /// The Y of the spawn block.
    pub spawn_y: i32,
}

/// Opens (or creates) the world described by `options`. Blocking: it runs in the composition
/// root before the game thread starts.
pub fn open_world(options: AnvilOptions) -> Result<OpenedWorld, OpenError> {
    Err(OpenError::Io {
        path: options.world_dir,
        source: io::Error::new(
            io::ErrorKind::Unsupported,
            "Anvil worlds are not implemented yet",
        ),
    })
}

/// A world that is open and locked, whose storage engine is not running yet.
#[derive(Debug)]
pub struct OpenedWorld {
    never: Infallible,
}

impl OpenedWorld {
    /// What the application needs to know about the world.
    pub fn info(&self) -> &WorldInfo {
        match self.never {}
    }

    /// Starts the storage engine, which reports to `sink`.
    pub fn start(self, _sink: Arc<dyn IoCompletionSink>) -> AnvilStorage {
        match self.never {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options() {
        let new_world = NewWorldOptions {
            seed: 1,
            game_mode: GameMode::Creative,
            difficulty: Difficulty::Easy,
            hardcore: false,
            flat: FlatSettings::classic(),
            spawn_y: -60,
        };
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
}
