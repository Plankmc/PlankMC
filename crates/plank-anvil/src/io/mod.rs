//! The storage engine behind the [`WorldStorage`] port (§3.4 of the M3 design).
//!
//! * **Chunk workers** (`Plank Chunk IO #i`): each owns the region files of the regions routed
//!   to it ([`route`]), in the `region`, `entities` and `poi` folders, so files need no locks. A worker coalesces saves per chunk, serves
//!   loads from pending and failed saves (read-your-writes), and does the decompression, NBT
//!   decoding and domain building off the game thread ([`chunk_worker`]).
//! * **The meta worker** (`Plank Meta IO`): one FIFO for player files and the level documents,
//!   so a player's load after their save observes it ([`meta_worker`]).
//!
//! Every call is a non-blocking hand-off over a channel; results come back through the
//! [`IoCompletionSink`]. If a worker is gone, the call completes synchronously instead, so no
//! completion is ever lost (G11). Worker threads get an explicit 8 MiB stack: stored NBT may
//! nest 512 levels and deep clones of it recurse.
//!
//! [`AnvilStorage::shutdown`] drains every accepted write, retries failed writes once, pads
//! and syncs the regions that were written and only then releases the world's lock (G6).

mod chunk_worker;
mod meta_worker;
mod region_cache;
mod route;

use std::any::Any;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use plank_data::dimension::{DimensionType, dimension_type};
use plank_ports::{
    ChunkKey, ChunkLoadResult, ChunkSave, EntityLoadResult, EntitySave, IoCompletion,
    IoCompletionSink, LevelId, LevelSave, MapsSave, PlayerLoadRequest, PlayerLoadResult,
    PlayerSave, PoiInvalidation, PoiLoadResult, PoiSave, ShutdownReport, StorageBacklog,
    StorageError, StorageErrorKind, WorldStorage,
};
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::compression::RegionCompression;
use crate::fault::FaultHook;
use crate::layout::WorldPaths;
use crate::level::LevelDocuments;
use crate::session_lock::SessionLock;

pub(crate) use chunk_worker::load_from_region;

/// The stack of every storage worker thread (lead amendment 3).
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// How often `shutdown` checks whether the workers are done.
const SHUTDOWN_POLL: Duration = Duration::from_millis(100);

/// How often `shutdown` reports the writes it is still waiting for.
const SHUTDOWN_REPORT: Duration = Duration::from_secs(5);

/// The reason given for loads that reach a worker that is gone.
const WORKER_STOPPED: &str = "storage worker stopped";

/// Anvil world storage, started from an opened world ([`crate::OpenedWorld::start`]).
///
/// Implements [`WorldStorage`]: every method takes `&self`, never blocks (except
/// [`WorldStorage::shutdown`]) and may be called from any thread. Dropping it without calling
/// `shutdown` shuts it down, so written regions are always padded and the lock released.
pub struct AnvilStorage {
    chunk_senders: Vec<Sender<ChunkJob>>,
    meta_sender: Sender<MetaJob>,
    counters: Arc<Counters>,
    sink: Arc<dyn IoCompletionSink>,
    shut_down: AtomicBool,
    next_save_request: AtomicU64,
    running: Mutex<Option<Running>>,
    /// The world folder (the structure template files live in its `generated` folder and
    /// are read and written synchronously, as vanilla's template manager does).
    paths: WorldPaths,
}

impl fmt::Debug for AnvilStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AnvilStorage")
            .field("chunk_workers", &self.chunk_senders.len())
            .field("backlog", &self.counters.backlog())
            .field("shut_down", &self.shut_down.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

/// What `shutdown` takes down: the worker threads, then the lock.
#[derive(Debug)]
struct Running {
    handles: Vec<JoinHandle<()>>,
    lock: SessionLock,
}

/// Everything a started engine needs from the opened world.
pub(crate) struct EngineConfig {
    pub(crate) paths: WorldPaths,
    pub(crate) compression: RegionCompression,
    pub(crate) io_threads: usize,
    pub(crate) region_cache_per_worker: usize,
    pub(crate) fault_hook: Option<Arc<dyn FaultHook>>,
    pub(crate) documents: LevelDocuments,
    pub(crate) lock: SessionLock,
}

impl AnvilStorage {
    /// Spawns the workers. A worker whose thread cannot be spawned counts as dead from the
    /// start: its requests complete synchronously, so the server still runs (and reports it
    /// through [`StorageBacklog::dead_workers`]).
    pub(crate) fn start(config: EngineConfig, sink: Arc<dyn IoCompletionSink>) -> Self {
        let paths = config.paths.clone();
        let workers = config.io_threads.max(1);
        let counters = Arc::new(Counters::new(workers + 1));
        let mut handles = Vec::with_capacity(workers + 1);
        let mut chunk_senders = Vec::with_capacity(workers);
        for index in 0..workers {
            let (tx, rx) = mpsc::channel();
            chunk_senders.push(tx);
            let env = WorkerEnv {
                index,
                sink: Arc::clone(&sink),
                counters: Arc::clone(&counters),
                fault: config.fault_hook.clone(),
            };
            let worker = chunk_worker::ChunkWorker::new(
                env.clone(),
                config.paths.clone(),
                config.compression,
                config.region_cache_per_worker,
            );
            let name = format!("Plank Chunk IO #{index}");
            if let Some(handle) = spawn(&name, &env, move || worker.run_thread(&rx)) {
                handles.push(handle);
            }
        }
        let (meta_sender, meta_rx) = mpsc::channel();
        let env = WorkerEnv {
            index: workers,
            sink: Arc::clone(&sink),
            counters: Arc::clone(&counters),
            fault: config.fault_hook,
        };
        let worker = meta_worker::MetaWorker::new(env.clone(), config.paths, config.documents);
        if let Some(handle) = spawn("Plank Meta IO", &env, move || worker.run_thread(&meta_rx)) {
            handles.push(handle);
        }
        Self {
            chunk_senders,
            meta_sender,
            counters,
            sink,
            shut_down: AtomicBool::new(false),
            next_save_request: AtomicU64::new(0),
            paths,
            running: Mutex::new(Some(Running {
                handles,
                lock: config.lock,
            })),
        }
    }

    /// Makes chunk worker `worker` (or the meta worker, for `worker == io_threads`) stop as
    /// if it had crashed: it exits without draining, so its pending writes are lost. Tests
    /// only (the dead-worker paths of G11).
    #[doc(hidden)]
    pub fn simulate_worker_death(&self, worker: usize) {
        if let Some(sender) = self.chunk_senders.get(worker) {
            let _ = sender.send(ChunkJob::Die);
        } else if worker == self.chunk_senders.len() {
            let _ = self.meta_sender.send(MetaJob::Die);
        }
    }

    fn is_shut_down(&self) -> bool {
        self.shut_down.load(Ordering::SeqCst)
    }

    fn meta_index(&self) -> usize {
        self.chunk_senders.len()
    }

    /// The number of the next save request; every failure completion carries the number of
    /// the save it belongs to.
    fn next_save_request(&self) -> u64 {
        self.next_save_request.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Sends a write to worker `index`, counting it first so the worker can never see its
    /// counter below zero. `false` when the worker is gone: the write is counted as lost
    /// (G11), so the shutdown report shows it even though the caller ignores the `Shutdown`
    /// error it gets.
    fn send_write<J>(&self, index: usize, sender: &Sender<J>, job: J) -> bool {
        let worker = &self.counters.workers[index];
        let sent = self.counters.submit(index, || {
            worker.writes.fetch_add(1, Ordering::SeqCst);
            if sender.send(job).is_ok() {
                return true;
            }
            saturating_dec(&worker.writes);
            false
        });
        if !sent {
            self.counters.lost_writes.fetch_add(1, Ordering::SeqCst);
        }
        sent
    }

    fn running(&self) -> MutexGuard<'_, Option<Running>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Writes a structure template file (`NbtIo.writeCompressed`: the file NBT gzipped, its
/// parent folders created). Whether it was written.
fn write_structure_file(path: &std::path::Path, template: &plank_nbt::Compound) -> bool {
    let Ok(raw) = plank_nbt::to_file_bytes("", template) else {
        return false;
    };
    let Ok(bytes) = RegionCompression::Gzip.compress(&raw) else {
        return false;
    };
    if let Some(parent) = path.parent()
        && let Err(error) = std::fs::create_dir_all(parent)
    {
        error!("Failed to save structure file {}: {error}", path.display());
        return false;
    }
    match std::fs::write(path, bytes) {
        Ok(()) => true,
        Err(error) => {
            error!("Failed to save structure file {}: {error}", path.display());
            false
        }
    }
}

/// The ids of the template files under `generated/<namespace>/structure/`, recursively
/// and sorted (the template manager's directory listing).
fn list_structure_templates(generated: &std::path::Path) -> Vec<String> {
    let mut ids = Vec::new();
    let Ok(namespaces) = std::fs::read_dir(generated) else {
        return ids;
    };
    for namespace in namespaces.flatten() {
        let namespace_name = namespace.file_name().to_string_lossy().into_owned();
        let structure_dir = namespace.path().join("structure");
        let mut stack = vec![structure_dir];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "nbt")
                    && let Ok(relative) = path.strip_prefix(namespace.path().join("structure"))
                {
                    let id_path = relative
                        .with_extension("")
                        .components()
                        .map(|part| part.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    if !id_path.is_empty() {
                        ids.push(format!("{namespace_name}:{id_path}"));
                    }
                }
            }
        }
    }
    ids.sort();
    ids.dedup();
    ids
}

/// Reads a structure template file back (gzip NBT, decompressed up to the same limit
/// the region records use), gated by its `DataVersion` like every other saved object: a
/// template saved by a version Plank does not read directly is refused (and named in
/// the log), so the manager falls through to its next source instead of decoding it as
/// current. A file decompressing past the limit is refused the same way.
fn read_structure_file(path: &std::path::Path) -> Option<plank_nbt::Compound> {
    read_structure_file_capped(path, crate::region::MAX_DECOMPRESSED_BYTES)
}

/// [`read_structure_file`] with an explicit decompressed-size cap (the tests pass a
/// small one).
fn read_structure_file_capped(path: &std::path::Path, limit: usize) -> Option<plank_nbt::Compound> {
    let bytes = std::fs::read(path).ok()?;
    let (raw, error) = RegionCompression::Gzip.decompress_prefix(&bytes, limit);
    if let Some(error) = error {
        warn!(
            "Structure template {} decompresses past {limit} bytes ({error}); refusing \
             to load it",
            path.display()
        );
        return None;
    }
    let (_, tag) = plank_nbt::from_file_bytes(&raw).ok()?;
    let found = crate::gate::data_version(&tag);
    if let crate::gate::Gate::Refuse { found } =
        crate::gate::gate(crate::gate::DataKind::StructureTemplate, found)
    {
        let (min, max) = crate::gate::supported_range(crate::gate::DataKind::StructureTemplate);
        warn!(
            "Structure template {} holds DataVersion {found:?}, outside the supported \
             range {min}..={max}; refusing to load it",
            path.display()
        );
        return None;
    }
    Some(tag)
}

impl WorldStorage for AnvilStorage {
    fn load_chunk(&self, key: ChunkKey) {
        if self.is_shut_down() {
            return;
        }
        let index = route::worker_for(key, self.chunk_senders.len());
        let worker = &self.counters.workers[index];
        let sent = self.counters.submit(index, || {
            worker.reads.fetch_add(1, Ordering::SeqCst);
            if self.chunk_senders[index].send(ChunkJob::Load(key)).is_ok() {
                return true;
            }
            saturating_dec(&worker.reads);
            false
        });
        if !sent {
            self.sink.complete(stopped_load(key));
        }
    }

    fn load_chunk_blocking(
        &self,
        key: ChunkKey,
    ) -> (ChunkLoadResult, EntityLoadResult, PoiLoadResult) {
        let stopped = || {
            (
                ChunkLoadResult::Corrupt {
                    reason: WORKER_STOPPED.to_owned(),
                },
                EntityLoadResult::Corrupt {
                    reason: WORKER_STOPPED.to_owned(),
                },
                PoiLoadResult::Corrupt {
                    reason: WORKER_STOPPED.to_owned(),
                },
            )
        };
        if self.is_shut_down() {
            return stopped();
        }
        let (reply, answer) = mpsc::channel();
        let index = route::worker_for(key, self.chunk_senders.len());
        let worker = &self.counters.workers[index];
        let sent = self.counters.submit(index, || {
            worker.reads.fetch_add(1, Ordering::SeqCst);
            if self.chunk_senders[index]
                .send(ChunkJob::LoadBlocking(key, reply))
                .is_ok()
            {
                return true;
            }
            saturating_dec(&worker.reads);
            false
        });
        if !sent {
            return stopped();
        }
        answer.recv().unwrap_or_else(|_| stopped())
    }

    fn save_chunk(&self, key: ChunkKey, save: ChunkSave) -> u64 {
        let request = self.next_save_request();
        if self.is_shut_down() {
            return request;
        }
        let index = route::worker_for(key, self.chunk_senders.len());
        let job = ChunkJob::Save(key, save, request);
        if !self.send_write(index, &self.chunk_senders[index], job) {
            self.sink.complete(IoCompletion::ChunkSaveFailed {
                key,
                request,
                error: stopped_error(),
            });
        }
        request
    }

    fn save_entities(&self, key: ChunkKey, save: EntitySave) -> u64 {
        let request = self.next_save_request();
        if self.is_shut_down() {
            return request;
        }
        let index = route::worker_for(key, self.chunk_senders.len());
        let job = ChunkJob::SaveEntities(key, save, request);
        if !self.send_write(index, &self.chunk_senders[index], job) {
            self.sink.complete(IoCompletion::EntitySaveFailed {
                key,
                request,
                error: stopped_error(),
            });
        }
        request
    }

    fn invalidate_poi(&self, key: ChunkKey, changed: PoiInvalidation) -> u64 {
        let request = self.next_save_request();
        if self.is_shut_down() {
            return request;
        }
        let index = route::worker_for(key, self.chunk_senders.len());
        let job = ChunkJob::InvalidatePoi(key, changed, request);
        if !self.send_write(index, &self.chunk_senders[index], job) {
            self.sink.complete(IoCompletion::PoiSaveFailed {
                key,
                request,
                error: stopped_error(),
            });
        }
        request
    }

    fn save_poi(&self, key: ChunkKey, save: PoiSave) -> u64 {
        let request = self.next_save_request();
        if self.is_shut_down() {
            return request;
        }
        let index = route::worker_for(key, self.chunk_senders.len());
        let job = ChunkJob::SavePoi(key, save, request);
        if !self.send_write(index, &self.chunk_senders[index], job) {
            self.sink.complete(IoCompletion::PoiSaveFailed {
                key,
                request,
                error: stopped_error(),
            });
        }
        request
    }

    fn load_player(&self, request: PlayerLoadRequest) {
        if self.is_shut_down() {
            return;
        }
        let uuid = request.uuid;
        let sent = self.counters.submit(self.meta_index(), || {
            self.meta_sender.send(MetaJob::LoadPlayer(request)).is_ok()
        });
        if sent {
            return;
        }
        self.sink.complete(IoCompletion::PlayerLoaded {
            uuid,
            result: PlayerLoadResult::Unavailable {
                error: WORKER_STOPPED.to_owned(),
            },
            at_ms: now_ms(),
        });
    }

    fn save_player(&self, uuid: Uuid, save: PlayerSave) {
        if self.is_shut_down() {
            return;
        }
        let job = MetaJob::SavePlayer(uuid, Box::new(save));
        if !self.send_write(self.meta_index(), &self.meta_sender, job) {
            self.sink.complete(IoCompletion::PlayerSaveFailed {
                uuid,
                error: stopped_error(),
            });
        }
    }

    fn save_level(&self, save: LevelSave) {
        if self.is_shut_down() {
            return;
        }
        if !self.send_write(
            self.meta_index(),
            &self.meta_sender,
            MetaJob::SaveLevel(Box::new(save)),
        ) {
            self.sink.complete(IoCompletion::LevelSaveFailed {
                error: stopped_error(),
            });
        }
    }

    fn save_maps(&self, save: MapsSave) {
        if self.is_shut_down() {
            return;
        }
        // A map write that cannot be queued is lost like a level save: the next autosave
        // sends the still-dirty maps again.
        self.send_write(
            self.meta_index(),
            &self.meta_sender,
            MetaJob::SaveMaps(Box::new(save)),
        );
    }

    fn save_structure_template(&self, id: &str, template: &plank_nbt::Compound) -> bool {
        if self.is_shut_down() {
            return false;
        }
        let Some(path) = self.paths.structure_file(id) else {
            return false;
        };
        write_structure_file(&path, template)
    }

    fn load_structure_template(&self, id: &str) -> Option<plank_nbt::Compound> {
        let path = self.paths.structure_file(id)?;
        read_structure_file(&path)
    }

    fn list_structure_templates(&self) -> Vec<String> {
        list_structure_templates(self.paths.root().join("generated").as_path())
    }

    fn flush(&self, token: u64) {
        if self.is_shut_down() {
            return;
        }
        let barrier = Arc::new(FlushBarrier {
            token,
            remaining: AtomicUsize::new(self.chunk_senders.len() + 1),
            sink: Arc::clone(&self.sink),
        });
        for (index, sender) in self.chunk_senders.iter().enumerate() {
            let sent = self.counters.submit(index, || {
                sender.send(ChunkJob::Flush(Arc::clone(&barrier))).is_ok()
            });
            if !sent {
                barrier.arrive();
            }
        }
        let sent = self.counters.submit(self.meta_index(), || {
            self.meta_sender
                .send(MetaJob::Flush(Arc::clone(&barrier)))
                .is_ok()
        });
        if !sent {
            barrier.arrive();
        }
    }

    fn backlog(&self) -> StorageBacklog {
        self.counters.backlog()
    }

    fn write_failures(&self) -> u64 {
        self.counters.write_failures.load(Ordering::SeqCst)
    }

    fn held_writes(&self) -> u64 {
        let held: usize = self
            .counters
            .workers
            .iter()
            .map(|worker| worker.held.load(Ordering::SeqCst))
            .sum();
        u64::try_from(held).unwrap_or(u64::MAX) + self.counters.lost_writes.load(Ordering::SeqCst)
    }

    fn shutdown(&self) -> ShutdownReport {
        let Some(running) = self.running().take() else {
            return ShutdownReport::default();
        };
        self.shut_down.store(true, Ordering::SeqCst);
        for sender in &self.chunk_senders {
            let _ = sender.send(ChunkJob::Shutdown);
        }
        let _ = self.meta_sender.send(MetaJob::Shutdown);

        let started = Instant::now();
        let mut last_report = started;
        while !running.handles.iter().all(JoinHandle::is_finished) {
            thread::sleep(SHUTDOWN_POLL);
            if last_report.elapsed() >= SHUTDOWN_REPORT {
                last_report = Instant::now();
                info!(
                    "Waiting for {} pending chunk/player writes...",
                    self.counters.backlog().writes
                );
            }
        }
        for handle in running.handles {
            // A worker body never unwinds out of its thread (it catches panics), so a join
            // error can only mean the drop guard itself failed; the counters say what is lost.
            let _ = handle.join();
        }
        // The lock goes last: until here another server could still see half-written data.
        drop(running.lock);
        self.counters.report()
    }
}

impl Drop for AnvilStorage {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

/// Spawns a worker thread with the large stack; on failure marks the worker dead.
fn spawn(
    name: &str,
    env: &WorkerEnv,
    body: impl FnOnce() + Send + 'static,
) -> Option<JoinHandle<()>> {
    // The worker keeps the version of the server that opened the storage: one process may
    // host several in-process servers of different versions (tests), and the codec here
    // reads version-selected data.
    let version = plank_data::game_data::current();
    match thread::Builder::new()
        .name(name.to_owned())
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || plank_data::game_data::with_version(version, body))
    {
        Ok(handle) => Some(handle),
        Err(e) => {
            error!("Cannot start storage thread {name}: {e}");
            env.counters.mark_dead(env.index);
            None
        }
    }
}

/// A job for a chunk worker.
pub(crate) enum ChunkJob {
    Load(ChunkKey),
    /// A load answered on the caller's channel instead of the completion sink
    /// (the synchronous read of `/spreadplayers`' chunk, through the same queue,
    /// so queued saves stay ahead of it).
    LoadBlocking(ChunkKey, chunk_worker::BlockingReply),
    Save(ChunkKey, ChunkSave, u64),
    SaveEntities(ChunkKey, EntitySave, u64),
    InvalidatePoi(ChunkKey, PoiInvalidation, u64),
    SavePoi(ChunkKey, PoiSave, u64),
    Flush(Arc<FlushBarrier>),
    Shutdown,
    /// Stop as if crashed (tests only).
    Die,
}

/// A job for the meta worker.
#[allow(
    clippy::large_enum_variant,
    reason = "the worker queues whole level saves as the port receives them"
)]
pub(crate) enum MetaJob {
    LoadPlayer(PlayerLoadRequest),
    SavePlayer(Uuid, Box<PlayerSave>),
    SaveLevel(Box<LevelSave>),
    SaveMaps(Box<MapsSave>),
    Flush(Arc<FlushBarrier>),
    Shutdown,
    /// Stop as if crashed (tests only).
    Die,
}

/// How a worker's loop ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Exit {
    /// Through `Shutdown`, after draining.
    Shutdown,
    /// Any other way: the worker died and its pending writes are lost.
    Died,
}

/// One flush, shared by every worker: the last one to pass it reports `Flushed`.
pub(crate) struct FlushBarrier {
    token: u64,
    remaining: AtomicUsize,
    sink: Arc<dyn IoCompletionSink>,
}

impl FlushBarrier {
    /// One worker has nothing older than the flush left; the last one completes it.
    pub(crate) fn arrive(&self) {
        if self.remaining.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.sink
                .complete(IoCompletion::Flushed { token: self.token });
        }
    }
}

/// Below this many free bytes the disk is nearly full (`checkForLowDiskSpace`).
const LOW_SPACE_BYTES: u64 = 64 << 20;

/// How long a low disk space line holds back the next one.
const LOW_SPACE_REPEAT: Duration = Duration::from_mins(5);

/// What every worker shares with the storage front end.
#[derive(Clone)]
pub(crate) struct WorkerEnv {
    pub(crate) index: usize,
    pub(crate) sink: Arc<dyn IoCompletionSink>,
    pub(crate) counters: Arc<Counters>,
    pub(crate) fault: Option<Arc<dyn FaultHook>>,
}

impl WorkerEnv {
    pub(crate) fn me(&self) -> &WorkerCounters {
        &self.counters.workers[self.index]
    }

    pub(crate) fn fault(&self) -> Option<&dyn FaultHook> {
        self.fault.as_deref()
    }

    /// Counts a failed write for [`WorldStorage::write_failures`] when nothing will try it
    /// again. An I/O failure is held instead ([`WorldStorage::held_writes`]), and a refusal
    /// to overwrite protected data is not counted: it repeats at every save and says so
    /// itself.
    pub(crate) fn count_failure(&self, kind: StorageErrorKind) {
        if matches!(kind, StorageErrorKind::Encode | StorageErrorKind::TooLarge) {
            self.count_unheld();
        }
    }

    /// Counts data that may not be on disk and that nothing holds.
    pub(crate) fn count_unheld(&self) {
        self.counters.write_failures.fetch_add(1, Ordering::SeqCst);
    }

    /// Logs that the disk of `world` is nearly full (the official limit), at most once in
    /// [`LOW_SPACE_REPEAT`]. Called where the writes happen: asking a network disk for its
    /// free space can block.
    pub(crate) fn check_disk_space(&self, world: &std::path::Path) {
        let free = self
            .fault()
            .and_then(FaultHook::free_space)
            .or_else(|| crate::world_copy::available_space(world).ok().flatten());
        let Some(free) = free.filter(|free| *free < LOW_SPACE_BYTES) else {
            return;
        };
        let mut logged = self
            .counters
            .low_space_logged
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if logged.is_some_and(|at| at.elapsed() < LOW_SPACE_REPEAT) {
            return;
        }
        *logged = Some(Instant::now());
        warn!(
            "Low disk space! Might not be able to save the world. ({} MiB free in {})",
            free >> 20,
            world.display()
        );
    }

    /// Marks this worker dead after its loop ended other than through `Shutdown`: its pending
    /// writes, plus `held` failed writes it kept for the shutdown retry, move to
    /// `lost_writes`, so the backlog no longer counts them and the report shows them.
    ///
    /// Once this returns no submitter can hand the worker another job (see
    /// [`Counters::submit`]), so a final drain of its channel answers everything (G11).
    pub(crate) fn die(&self, held: usize) {
        let held = u64::try_from(held).unwrap_or(u64::MAX);
        let lost = self.counters.mark_dead(self.index).saturating_add(held);
        // What it held is counted as lost from here on.
        self.me().held.store(0, Ordering::SeqCst);
        if held > 0 {
            self.counters.lost_writes.fetch_add(held, Ordering::SeqCst);
        }
        error!(
            "IO worker {} stopped unexpectedly; {lost} pending writes are lost",
            self.index
        );
    }

    /// Logs a panic caught in a job.
    pub(crate) fn log_panic(&self, job: &str, payload: &(dyn Any + Send)) {
        error!(
            "IO worker {} panicked while {job}: {}",
            self.index,
            panic_message(payload)
        );
    }
}

/// Per-worker counters.
#[derive(Debug)]
pub(crate) struct WorkerCounters {
    /// Chunk loads submitted and not completed.
    pub(crate) reads: AtomicUsize,
    /// Writes submitted and not executed (a coalesced save counts once).
    pub(crate) writes: AtomicUsize,
    /// Failed writes the worker still held after the last flush barrier.
    pub(crate) held: AtomicUsize,
    pub(crate) alive: AtomicBool,
    /// Makes "the worker died" and "no more jobs reach it" one step: submitters check
    /// `alive` and send under the read lock, the drop guard marks the worker dead under the
    /// write lock, so no job can slip into the channel after the guard's final drain (G11).
    gate: RwLock<()>,
}

/// The engine's counters: the backlog and the shutdown report.
#[derive(Debug)]
pub(crate) struct Counters {
    pub(crate) workers: Vec<WorkerCounters>,
    pub(crate) dead_workers: AtomicUsize,
    pub(crate) lost_writes: AtomicU64,
    pub(crate) chunks_written: AtomicU64,
    pub(crate) players_written: AtomicU64,
    pub(crate) level_writes: AtomicU64,
    pub(crate) failures: AtomicU64,
    /// Writes that failed for good while running: nothing holds them for another try.
    write_failures: AtomicU64,
    /// When low disk space was last logged.
    low_space_logged: Mutex<Option<Instant>>,
}

impl Counters {
    fn new(workers: usize) -> Self {
        Self {
            workers: (0..workers)
                .map(|_| WorkerCounters {
                    reads: AtomicUsize::new(0),
                    writes: AtomicUsize::new(0),
                    held: AtomicUsize::new(0),
                    alive: AtomicBool::new(true),
                    gate: RwLock::new(()),
                })
                .collect(),
            dead_workers: AtomicUsize::new(0),
            lost_writes: AtomicU64::new(0),
            chunks_written: AtomicU64::new(0),
            players_written: AtomicU64::new(0),
            level_writes: AtomicU64::new(0),
            failures: AtomicU64::new(0),
            write_failures: AtomicU64::new(0),
            low_space_logged: Mutex::new(None),
        }
    }

    fn backlog(&self) -> StorageBacklog {
        let mut backlog = StorageBacklog {
            dead_workers: self.dead_workers.load(Ordering::SeqCst),
            ..StorageBacklog::default()
        };
        for worker in &self.workers {
            backlog.chunk_reads += worker.reads.load(Ordering::SeqCst);
            backlog.writes += worker.writes.load(Ordering::SeqCst);
        }
        backlog
    }

    fn report(&self) -> ShutdownReport {
        ShutdownReport {
            chunks_written: self.chunks_written.load(Ordering::SeqCst),
            players_written: self.players_written.load(Ordering::SeqCst),
            level_writes: self.level_writes.load(Ordering::SeqCst),
            failures: self.failures.load(Ordering::SeqCst),
            lost_writes: self.lost_writes.load(Ordering::SeqCst),
        }
    }

    /// Runs `send` (which hands worker `index` a job and says whether it did) only while the
    /// worker is alive, and atomically with respect to [`Counters::mark_dead`]. `false` when
    /// the worker is dead or the send failed: the caller completes the job itself.
    fn submit(&self, index: usize, send: impl FnOnce() -> bool) -> bool {
        let worker = &self.workers[index];
        let _gate = worker.gate.read().unwrap_or_else(PoisonError::into_inner);
        worker.alive.load(Ordering::SeqCst) && send()
    }

    /// Marks worker `index` dead (once) and returns the writes it loses.
    fn mark_dead(&self, index: usize) -> u64 {
        let worker = &self.workers[index];
        let _gate = worker.gate.write().unwrap_or_else(PoisonError::into_inner);
        if !worker.alive.swap(false, Ordering::SeqCst) {
            return 0;
        }
        self.dead_workers.fetch_add(1, Ordering::SeqCst);
        worker.reads.store(0, Ordering::SeqCst);
        let lost = u64::try_from(worker.writes.swap(0, Ordering::SeqCst)).unwrap_or(u64::MAX);
        self.lost_writes.fetch_add(lost, Ordering::SeqCst);
        lost
    }
}

/// Decrements a counter without wrapping below zero (a dead worker's counter was reset while
/// a submitter was undoing its increment).
pub(crate) fn saturating_dec(counter: &AtomicUsize) {
    let _ = counter.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
}

/// The completion of a load that reached a worker that is gone.
pub(crate) fn stopped_load(key: ChunkKey) -> IoCompletion {
    IoCompletion::ChunkLoaded {
        key,
        result: ChunkLoadResult::Corrupt {
            reason: WORKER_STOPPED.to_owned(),
        },
        entities: EntityLoadResult::Corrupt {
            reason: WORKER_STOPPED.to_owned(),
        },
        poi: PoiLoadResult::Corrupt {
            reason: WORKER_STOPPED.to_owned(),
        },
    }
}

fn stopped_error() -> StorageError {
    StorageError::new(StorageErrorKind::Shutdown, WORKER_STOPPED)
}

/// The dimension type of a level: the overworld's, the nether's or the end's (each vanilla
/// level stem uses the dimension type of the same name). An id that names no vanilla level has
/// none, so its chunks are reported unreadable and never written.
pub(crate) fn dimension_of(level: LevelId) -> Option<&'static DimensionType> {
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    level.name().and_then(dimension_type)
}

/// The text of a panic payload.
pub(crate) fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_owned())
}

/// Milliseconds since the Unix epoch.
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Seconds since the Unix epoch, as region timestamps store them.
pub(crate) fn now_secs() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u32::try_from(d.as_secs()).unwrap_or(u32::MAX))
}

/// Receives the jobs of a dead worker and answers what must be answered: every load gets its
/// completion (G11), every flush its arrival. Writes are already counted as lost.
pub(crate) fn drain_dead<J>(rx: &Receiver<J>, mut answer: impl FnMut(J)) {
    while let Ok(job) = rx.try_recv() {
        answer(job);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structure_files_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("generated/test/structure/build.nbt");
        let template = plank_nbt::Compound::new()
            .with("size", plank_nbt::Tag::Int(3))
            .with("DataVersion", 5023);
        assert!(write_structure_file(&path, &template));
        assert!(path.is_file());
        assert_eq!(read_structure_file(&path), Some(template));
        assert_eq!(read_structure_file(&dir.path().join("missing.nbt")), None);
    }

    #[test]
    fn panic_messages() {
        let text: Box<dyn Any + Send> = Box::new("boom");
        assert_eq!(panic_message(text.as_ref()), "boom");
        let owned: Box<dyn Any + Send> = Box::new(String::from("owned"));
        assert_eq!(panic_message(owned.as_ref()), "owned");
        let other: Box<dyn Any + Send> = Box::new(7u8);
        assert_eq!(panic_message(other.as_ref()), "unknown panic");
    }

    #[test]
    fn dead_workers_move_their_writes_to_lost() {
        let counters = Counters::new(2);
        counters.workers[1].writes.store(5, Ordering::SeqCst);
        counters.workers[1].reads.store(2, Ordering::SeqCst);
        assert_eq!(counters.mark_dead(1), 5);
        assert_eq!(counters.mark_dead(1), 0, "only once");
        let backlog = counters.backlog();
        assert_eq!(backlog.writes, 0);
        assert_eq!(backlog.chunk_reads, 0);
        assert_eq!(backlog.dead_workers, 1);
        assert_eq!(counters.report().lost_writes, 5);
    }

    #[test]
    fn structure_templates_list_from_the_generated_folder() {
        let dir = tempfile::tempdir().unwrap();
        let generated = dir.path().join("generated");
        for (namespace, rel) in [
            ("test", "structure/build.nbt"),
            ("test", "structure/deep/wall.nbt"),
            ("minecraft", "structure/igloo/bottom.nbt"),
            ("test", "other/ignored.nbt"),
        ] {
            let path = generated.join(namespace).join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"x").unwrap();
        }
        assert_eq!(
            list_structure_templates(&generated),
            ["minecraft:igloo/bottom", "test:build", "test:deep/wall"]
        );
        assert!(list_structure_templates(&dir.path().join("missing")).is_empty());
    }

    #[test]
    fn structure_template_files_are_gated_by_data_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.nbt");
        let write = |version: Option<i32>| {
            let mut tag = plank_nbt::Compound::new().with("size", plank_nbt::Tag::List(Vec::new()));
            if let Some(version) = version {
                tag.insert("DataVersion", plank_nbt::Tag::Int(version));
            }
            assert!(write_structure_file(&path, &tag));
            read_structure_file(&path)
        };
        // Older than the oldest format Plank reads directly (and missing or newer than
        // the running version): refused, so the load falls through like a failed read.
        assert!(write(Some(100)).is_none(), "a pre-5016 template is refused");
        assert!(write(Some(5015)).is_none());
        assert!(write(None).is_none(), "a versionless template is refused");
        assert!(write(Some(5024)).is_none(), "a newer template is refused");
        assert!(write(Some(5016)).is_some());
        assert!(write(Some(5023)).is_some());
        // In 26.4 mode a 26.3 template still opens (its palette format is unchanged),
        // and a 26.4 one does; anything newer does not.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert!(write(Some(5023)).is_some());
            assert!(write(Some(5136)).is_some());
            assert!(write(Some(5141)).is_some());
            assert!(write(Some(5142)).is_none());
        });
    }

    #[test]
    fn structure_template_files_over_the_cap_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("build.nbt");
        let tag = plank_nbt::Compound::new()
            .with("size", plank_nbt::Tag::List(Vec::new()))
            .with("DataVersion", 5023);
        assert!(write_structure_file(&path, &tag));
        let decoded = plank_nbt::to_file_bytes("", &tag).unwrap().len();
        assert!(
            read_structure_file_capped(&path, decoded - 1).is_none(),
            "a template decompressing past the cap is refused"
        );
        assert!(read_structure_file_capped(&path, decoded).is_some());
    }

    #[test]
    fn counters_never_wrap() {
        let counter = AtomicUsize::new(0);
        saturating_dec(&counter);
        assert_eq!(counter.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn only_vanilla_levels_have_a_dimension() {
        plank_mojang::testing::install_registries().expect("official server jar");
        for level in LevelId::VANILLA {
            assert_eq!(dimension_of(level).map(|d| d.name), level.name());
        }
        let nether = dimension_of(LevelId::NETHER).unwrap();
        assert_eq!((nether.min_y, nether.height), (0, 256));
        assert!(dimension_of(LevelId(3)).is_none());
    }
}
