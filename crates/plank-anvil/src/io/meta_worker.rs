//! The meta worker (`Plank Meta IO`, §3.4): player files and the level documents.
//!
//! Jobs run strictly in submission order, which gives per-player FIFO (a rejoin's load
//! observes the quit save, G2) and a single writer for the level files (G3). The worker owns
//! the level documents read at open, so each level save merges the owned values into them and
//! every other key survives (R54).
//!
//! A save that fails with an I/O error (of a player: for any reason) is kept and retried at each
//! flush and once at shutdown, like chunk saves; until then a load of that player is served from it, so the player never sees older data than
//! what they left with.

use std::collections::{BTreeSet, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::SystemTime;

use plank_ports::{
    IoCompletion, LevelId, LevelSave, MapsSave, PlayerData, PlayerLoadRequest, PlayerLoadResult,
    PlayerSave, StorageError, StorageErrorKind,
};
use tracing::error;
use uuid::Uuid;

use super::{Exit, MetaJob, WorkerEnv, drain_dead, now_ms, panic_message, saturating_dec};
use crate::error::NbtFileError;
use crate::fault::{self, FaultPoint};
use crate::layout::WorldPaths;
use crate::level::LevelDocuments;
use crate::player;

/// The text of a player load that never reached the disk because the worker stopped.
const STOPPED: &str = "storage worker stopped";

/// The meta worker's state.
pub(crate) struct MetaWorker {
    env: WorkerEnv,
    paths: WorldPaths,
    documents: LevelDocuments,
    /// The latest save of each player whose write failed.
    failed_players: HashMap<Uuid, PlayerSave>,
    /// The levels whose level documents failed with an I/O error (the documents hold their
    /// values). Tracked per level data file: a successful save of another level never
    /// cancels the shutdown retry of this one.
    failed_levels: BTreeSet<LevelId>,
    /// Whether the last server-wide map save failed with an I/O error, retried separately.
    maps_failed: bool,
}

impl MetaWorker {
    pub(crate) fn new(env: WorkerEnv, paths: WorldPaths, documents: LevelDocuments) -> Self {
        Self {
            env,
            paths,
            documents,
            failed_players: HashMap::new(),
            failed_levels: BTreeSet::new(),
            maps_failed: false,
        }
    }

    /// The thread body: the loop, then the drop-guard duties if it ended other than through
    /// `Shutdown`.
    pub(crate) fn run_thread(self, rx: &Receiver<MetaJob>) {
        let mut worker = self;
        let exit = match catch_unwind(AssertUnwindSafe(|| worker.run(rx))) {
            Ok(exit) => exit,
            Err(payload) => {
                worker.env.log_panic("running its loop", payload.as_ref());
                Exit::Died
            }
        };
        if exit == Exit::Died {
            // Failed writes kept for the shutdown retry are lost with the worker (G11).
            worker.env.die(worker.held());
            let sink = Arc::clone(&worker.env.sink);
            drain_dead(rx, |job| match job {
                MetaJob::LoadPlayer(request) => sink.complete(IoCompletion::PlayerLoaded {
                    uuid: request.uuid,
                    result: PlayerLoadResult::Unavailable {
                        error: STOPPED.to_owned(),
                    },
                    at_ms: now_ms(),
                }),
                MetaJob::Flush(barrier) => barrier.arrive(),
                MetaJob::SavePlayer(..)
                | MetaJob::SaveLevel(_)
                | MetaJob::SaveMaps(_)
                | MetaJob::Shutdown
                | MetaJob::Die => {}
            });
        }
    }

    fn run(&mut self, rx: &Receiver<MetaJob>) -> Exit {
        loop {
            let Ok(job) = rx.recv() else {
                return Exit::Died;
            };
            match job {
                MetaJob::LoadPlayer(request) => self.load_player(&request),
                MetaJob::SavePlayer(uuid, save) => self.save_player(uuid, *save),
                MetaJob::SaveLevel(save) => self.save_level(&save),
                MetaJob::SaveMaps(save) => self.save_maps(&save),
                // Jobs run in order and each write is synced as it completes, so everything
                // submitted before the flush is already on disk.
                MetaJob::Flush(barrier) => {
                    // One more try for what failed before; what still fails stays held.
                    self.retry_held();
                    self.env.me().held.store(self.held(), Ordering::SeqCst);
                    barrier.arrive();
                }
                MetaJob::Shutdown => {
                    let given_up = self.retry_held();
                    let held = u64::try_from(self.held()).unwrap_or(u64::MAX);
                    for uuid in self.failed_players.keys() {
                        error!(
                            "The last save of player {uuid} could not be written; {} stays as it \
                             was saved before",
                            self.player_file(*uuid).display()
                        );
                    }
                    self.env
                        .counters
                        .failures
                        .fetch_add(given_up.saturating_add(held), Ordering::SeqCst);
                    return Exit::Shutdown;
                }
                MetaJob::Die => return Exit::Died,
            }
        }
    }

    fn load_player(&mut self, request: &PlayerLoadRequest) {
        let result = match catch_unwind(AssertUnwindSafe(|| self.read_player(request))) {
            Ok(result) => result,
            Err(payload) => {
                let job = format!("loading player data of {}", request.uuid);
                self.env.log_panic(&job, payload.as_ref());
                PlayerLoadResult::Unavailable {
                    error: format!("panic while loading: {}", panic_message(payload.as_ref())),
                }
            }
        };
        self.env.sink.complete(IoCompletion::PlayerLoaded {
            uuid: request.uuid,
            result,
            at_ms: now_ms(),
        });
    }

    /// R60, plus the failed-save rule: a save that could not be written stands for the file.
    fn read_player(&self, request: &PlayerLoadRequest) -> PlayerLoadResult {
        let uuid = request.uuid;
        if let Err(e) = fault::check(self.env.fault(), FaultPoint::Meta) {
            error!(
                "Failed to read player data for {} ({uuid}) from {}: {e}; the player was \
                 disconnected and nothing was written",
                request.name,
                self.player_file(uuid).display()
            );
            return PlayerLoadResult::Unavailable {
                error: e.to_string(),
            };
        }
        if let Some(save) = self.failed_players.get(&uuid) {
            let raw = player::merge_player(save, uuid, now_ms());
            // The side files stand as the failed save left them: they load on their own,
            // whatever the `.dat` said.
            let mut stored = player::extract_stored(&raw);
            stored.stats_json.clone_from(&save.fields.stats_json);
            stored.time_since_rest = stored
                .stats_json
                .as_deref()
                .and_then(crate::stats::parse_time_since_rest);
            stored
                .advancements_json
                .clone_from(&save.fields.advancements_json);
            return PlayerLoadResult::Loaded(Box::new(PlayerData {
                stored,
                raw: Arc::new(raw),
            }));
        }
        // `load_player` logs every outcome other than Loaded and NotFound itself.
        player::load_player(&self.paths, request, SystemTime::now())
    }

    fn save_player(&mut self, uuid: Uuid, save: PlayerSave) {
        let outcome = catch_unwind(AssertUnwindSafe(|| self.write_player(uuid, &save)));
        saturating_dec(&self.env.me().writes);
        let error = match outcome {
            Ok(Ok(())) => {
                self.env
                    .counters
                    .players_written
                    .fetch_add(1, Ordering::SeqCst);
                self.failed_players.remove(&uuid);
                return;
            }
            Ok(Err(error)) => error,
            Err(payload) => {
                let job = format!("saving player data of {uuid}");
                self.env.log_panic(&job, payload.as_ref());
                StorageError::new(
                    StorageErrorKind::Encode,
                    format!("panic while saving: {}", panic_message(payload.as_ref())),
                )
            }
        };
        // Whatever the reason: the file is older than what the player left with.
        self.failed_players.insert(uuid, save);
        self.env
            .sink
            .complete(IoCompletion::PlayerSaveFailed { uuid, error });
    }

    /// Writes a player's file (R64, R65), logging a failure (`save_player` does not log).
    fn write_player(&self, uuid: Uuid, save: &PlayerSave) -> Result<(), StorageError> {
        if let Err(e) = fault::check(self.env.fault(), FaultPoint::Meta) {
            let file = self.player_file(uuid);
            error!(
                "Failed to save player data of {uuid} to {}: {e}",
                file.display()
            );
            return Err(StorageError::new(
                StorageErrorKind::Io,
                format!("failed to save player data to {}: {e}", file.display()),
            ));
        }
        player::save_player(&self.paths, uuid, save, now_ms()).map_err(|e| {
            error!(
                "Failed to save player data of {uuid} to {}: {e}",
                e.path().display()
            );
            file_error(&e, "player data")
        })
    }

    fn save_level(&mut self, save: &LevelSave) {
        let outcome = catch_unwind(AssertUnwindSafe(|| self.write_level(save)));
        saturating_dec(&self.env.me().writes);
        let error = match outcome {
            Ok(Ok(())) => {
                self.env
                    .counters
                    .level_writes
                    .fetch_add(1, Ordering::SeqCst);
                self.failed_levels.remove(&save.level);
                self.env.check_disk_space(self.paths.root());
                return;
            }
            Ok(Err(error)) => {
                if error.kind == StorageErrorKind::Io {
                    self.failed_levels.insert(save.level);
                }
                error
            }
            Err(payload) => {
                self.env.log_panic("saving the level", payload.as_ref());
                StorageError::new(
                    StorageErrorKind::Encode,
                    format!("panic while saving: {}", panic_message(payload.as_ref())),
                )
            }
        };
        self.env.count_failure(error.kind);
        self.env.check_disk_space(self.paths.root());
        self.env
            .sink
            .complete(IoCompletion::LevelSaveFailed { error });
    }

    /// Merges a level save into the documents and writes them (R54, R56).
    fn write_level(&mut self, save: &LevelSave) -> Result<(), StorageError> {
        if let Err(e) = fault::check(self.env.fault(), FaultPoint::Meta) {
            let file = self.paths.level_dat();
            error!("Failed to save level data to {}: {e}", file.display());
            return Err(StorageError::new(
                StorageErrorKind::Io,
                format!("failed to save level data to {}: {e}", file.display()),
            ));
        }
        self.documents.apply_save(save, now_ms());
        self.documents.write_level(save.level).map_err(|e| {
            error!("Failed to save level data to {}: {e}", e.path().display());
            file_error(&e, "level data")
        })
    }

    /// The fault hook's say on a write of `what`.
    fn injected(&self, what: &str) -> Result<(), StorageError> {
        fault::check(self.env.fault(), FaultPoint::Meta).map_err(|e| {
            error!("Failed to save {what}: {e}");
            StorageError::new(StorageErrorKind::Io, format!("failed to save {what}: {e}"))
        })
    }

    /// Writes changed map documents (and the id counter).
    fn save_maps(&mut self, save: &MapsSave) {
        let outcome = catch_unwind(AssertUnwindSafe(|| self.write_maps(save)));
        saturating_dec(&self.env.me().writes);
        match outcome {
            Ok(Ok(())) => self.maps_failed = false,
            Ok(Err(error)) => {
                error!("Failed to save map data: {error}");
                self.env.count_failure(error.kind);
                self.maps_failed = error.kind == StorageErrorKind::Io;
            }
            Err(payload) => {
                self.env.log_panic("saving map data", payload.as_ref());
                self.env.count_failure(StorageErrorKind::Encode);
            }
        }
    }

    fn write_maps(&mut self, save: &MapsSave) -> Result<(), StorageError> {
        self.documents.apply_maps_save(save);
        self.injected("map data")?;
        self.documents.write_maps().map_err(|e| {
            error!("Failed to save map data: {e}");
            file_error(&e, "map data")
        })
    }

    /// Writes the documents of one level at shutdown (no new values are merged).
    fn write_level_documents(&self, level: LevelId) -> Result<(), StorageError> {
        self.injected("level data")?;
        self.documents.write_level(level).map_err(|e| {
            error!("Failed to save level data to {}: {e}", e.path().display());
            file_error(&e, "level data")
        })
    }

    /// Writes the server-wide map documents at shutdown.
    fn write_map_documents(&mut self) -> Result<(), StorageError> {
        self.injected("map data")?;
        self.documents.write_maps().map_err(|e| {
            error!("Failed to save map data to {}: {e}", e.path().display());
            file_error(&e, "map data")
        })
    }

    /// How many failed writes are kept for another try.
    fn held(&self) -> usize {
        self.failed_players.len() + self.failed_levels.len() + usize::from(self.maps_failed)
    }

    /// Tries each held write once more (at a flush and at shutdown, G6). One that fails with
    /// an I/O error again stays held; the number of those given up for good is returned. A
    /// level file is retried only when its own last write failed, whatever the other levels
    /// did since; the server-wide map documents retry when their last write failed.
    fn retry_held(&mut self) -> u64 {
        let counters = Arc::clone(&self.env.counters);
        let mut given_up = Vec::new();
        let failed: Vec<(Uuid, PlayerSave)> = self.failed_players.drain().collect();
        for (uuid, save) in failed {
            match catch_unwind(AssertUnwindSafe(|| self.write_player(uuid, &save))) {
                Ok(Ok(())) => {
                    counters.players_written.fetch_add(1, Ordering::SeqCst);
                }
                Ok(Err(_)) => {
                    self.failed_players.insert(uuid, save);
                }
                Err(payload) => {
                    let job = format!("saving player data of {uuid}");
                    self.env.log_panic(&job, payload.as_ref());
                    self.failed_players.insert(uuid, save);
                }
            }
        }
        for level in std::mem::take(&mut self.failed_levels) {
            match catch_unwind(AssertUnwindSafe(|| self.write_level_documents(level))) {
                Ok(Ok(())) => {
                    counters.level_writes.fetch_add(1, Ordering::SeqCst);
                }
                Ok(Err(error)) if error.kind == StorageErrorKind::Io => {
                    self.failed_levels.insert(level);
                }
                Ok(Err(error)) => given_up.push(error.kind),
                Err(payload) => {
                    self.env.log_panic("saving the level", payload.as_ref());
                    given_up.push(StorageErrorKind::Encode);
                }
            }
        }
        if std::mem::take(&mut self.maps_failed) {
            match catch_unwind(AssertUnwindSafe(|| self.write_map_documents())) {
                Ok(Ok(())) => {
                    counters.level_writes.fetch_add(1, Ordering::SeqCst);
                }
                Ok(Err(error)) if error.kind == StorageErrorKind::Io => self.maps_failed = true,
                Ok(Err(error)) => given_up.push(error.kind),
                Err(payload) => {
                    self.env.log_panic("saving map data", payload.as_ref());
                    given_up.push(StorageErrorKind::Encode);
                }
            }
        }
        for kind in &given_up {
            self.env.count_failure(*kind);
        }
        u64::try_from(given_up.len()).unwrap_or(u64::MAX)
    }

    fn player_file(&self, uuid: Uuid) -> std::path::PathBuf {
        self.paths.players_dir().join(format!("{uuid}.dat"))
    }
}

/// The storage error for a failed whole-file write: unencodable data is permanent, anything
/// else is an I/O failure worth retrying.
fn file_error(error: &NbtFileError, what: &str) -> StorageError {
    let kind = if matches!(error, NbtFileError::Encode { .. }) {
        StorageErrorKind::Encode
    } else {
        StorageErrorKind::Io
    };
    StorageError::new(kind, format!("failed to save {what}: {error}"))
}
