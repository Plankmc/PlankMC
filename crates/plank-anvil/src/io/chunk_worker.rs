//! A chunk worker (`Plank Chunk IO #i`, §3.4): the only owner of the region files routed to it.
//!
//! It owns all of its state, so it needs no locks:
//!
//! * `reads`: loads in arrival order;
//! * `writes`/`order`: one pending save per chunk, in the order the chunk first became pending
//!   (vanilla's `LinkedHashMap` queue, r0 §7). A newer save of a pending chunk replaces its
//!   content in place and keeps its position, so a chunk saved over and over is still written
//!   in turn, and the intent only ever grows (`max`), so a later `CreateIfAbsent` can never
//!   weaken an `Update` or a `ReplaceProto`;
//! * `failed`: saves whose write failed with an I/O error, served to loads until they are
//!   superseded or retried at shutdown (G1);
//! * `refused`, `not_full`, `replace_granted`: chunks whose stored data could not be read or
//!   accepted (never overwritten this session, G7), chunks stored as protos (overwritten only
//!   by a `ReplaceProto`, R25) and chunks a `ReplaceProto` was accepted for;
//! * the open regions ([`RegionCache`]) and the flush barriers.
//!
//! The loop alternates reads and writes, at least one write per 8 reads (G9). Every job runs
//! under `catch_unwind`, so a bug while handling one chunk costs that chunk, never the worker.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, TryRecvError};

use plank_ports::{
    ChunkKey, ChunkLoadResult, ChunkSave, IoCompletion, SaveIntent, StorageError, StorageErrorKind,
};
use plank_types::ChunkPos;
use tracing::{debug, error};

use super::region_cache::RegionCache;
use super::{
    ChunkJob, Exit, FlushBarrier, WorkerEnv, dimension_of, drain_dead, now_secs, panic_message,
    saturating_dec, stopped_load,
};
use crate::codec::{self, CodecContext};
use crate::compression::RegionCompression;
use crate::error::{EncodeError, RegionError};
use crate::fault::{self, FaultPoint};
use crate::gate::{DATA_VERSION, MIN_DATA_VERSION};
use crate::layout::WorldPaths;
use crate::region::{MAX_DECOMPRESSED_BYTES, RawRecord, RegionFile, SlotState, region_file_name};

/// At most this many reads run in a row while writes are pending (G9).
const READS_PER_WRITE: u32 = 8;

/// A save waiting to be written.
struct Pending {
    save: ChunkSave,
    /// The sequence number the chunk got when it became pending; it orders the queue and
    /// decides which flush barriers it holds.
    first_seq: u64,
}

/// What a write did when it did not fail.
enum Written {
    /// The record is on disk.
    Stored,
    /// A `CreateIfAbsent` save found its slot taken and was dropped (R82).
    Skipped,
}

/// One chunk worker's state.
pub(crate) struct ChunkWorker {
    env: WorkerEnv,
    paths: WorldPaths,
    compression: RegionCompression,
    cache: RegionCache,
    reads: VecDeque<ChunkKey>,
    writes: HashMap<ChunkKey, Pending>,
    order: BTreeMap<u64, ChunkKey>,
    failed: HashMap<ChunkKey, (u64, ChunkSave)>,
    refused: HashSet<ChunkKey>,
    not_full: HashSet<ChunkKey>,
    replace_granted: HashSet<ChunkKey>,
    /// Regions whose open failure was already logged (the chunk messages still follow).
    unreadable_regions: HashSet<PathBuf>,
    /// Flush barriers with the last sequence number assigned when they arrived.
    barriers: Vec<(u64, Arc<FlushBarrier>)>,
    seq: u64,
    reads_since_write: u32,
    shutting_down: bool,
}

impl ChunkWorker {
    pub(crate) fn new(
        env: WorkerEnv,
        paths: WorldPaths,
        compression: RegionCompression,
        region_cache: usize,
    ) -> Self {
        Self {
            env,
            paths,
            compression,
            cache: RegionCache::new(region_cache),
            reads: VecDeque::new(),
            writes: HashMap::new(),
            order: BTreeMap::new(),
            failed: HashMap::new(),
            refused: HashSet::new(),
            not_full: HashSet::new(),
            replace_granted: HashSet::new(),
            unreadable_regions: HashSet::new(),
            barriers: Vec::new(),
            seq: 0,
            reads_since_write: 0,
            shutting_down: false,
        }
    }

    /// The thread body: the loop, then the drop-guard duties if it ended other than through
    /// `Shutdown`.
    pub(crate) fn run_thread(self, rx: &Receiver<ChunkJob>) {
        let mut worker = self;
        let exit = match catch_unwind(AssertUnwindSafe(|| worker.run(rx))) {
            Ok(exit) => exit,
            Err(payload) => {
                worker.env.log_panic("running its loop", payload.as_ref());
                Exit::Died
            }
        };
        if exit == Exit::Died {
            worker.die(rx);
        }
    }

    fn run(&mut self, rx: &Receiver<ChunkJob>) -> Exit {
        loop {
            loop {
                match rx.try_recv() {
                    Ok(job) => {
                        if let Some(exit) = self.absorb(job) {
                            return exit;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    // The storage front end keeps the senders until the workers are joined, so
                    // losing them means something went badly wrong.
                    Err(TryRecvError::Disconnected) => return Exit::Died,
                }
            }
            if self.shutting_down && self.writes.is_empty() {
                self.finish_shutdown();
                return Exit::Shutdown;
            }
            if !self.reads.is_empty()
                && (self.writes.is_empty() || self.reads_since_write < READS_PER_WRITE)
            {
                self.read_next();
                self.reads_since_write += 1;
            } else if !self.writes.is_empty() {
                self.write_next();
                self.reads_since_write = 0;
            }
            self.complete_barriers();
            if self.reads.is_empty() && self.writes.is_empty() && !self.shutting_down {
                match rx.recv() {
                    Ok(job) => {
                        if let Some(exit) = self.absorb(job) {
                            return exit;
                        }
                    }
                    Err(_) => return Exit::Died,
                }
            }
        }
    }

    /// Takes one job into the worker's state; `Some` ends the loop.
    fn absorb(&mut self, job: ChunkJob) -> Option<Exit> {
        match job {
            ChunkJob::Load(key) => {
                if self.shutting_down {
                    saturating_dec(&self.env.me().reads);
                } else {
                    self.reads.push_back(key);
                }
            }
            ChunkJob::Save(key, save) => self.absorb_save(key, save),
            ChunkJob::Flush(barrier) => self.barriers.push((self.seq, barrier)),
            ChunkJob::Shutdown => {
                self.shutting_down = true;
                for _ in self.reads.drain(..) {
                    saturating_dec(&self.env.me().reads);
                }
            }
            ChunkJob::Die => return Some(Exit::Died),
        }
        None
    }

    /// Coalesces a save into the queue (§3.4 "Absorb").
    fn absorb_save(&mut self, key: ChunkKey, mut save: ChunkSave) {
        if save.intent == SaveIntent::ReplaceProto {
            self.replace_granted.insert(key);
        }
        let failed_intent = self.failed.get(&key).map(|(_, s)| s.intent);
        let held = self
            .writes
            .get(&key)
            .map(|p| p.save.intent)
            .max(failed_intent);
        if save.intent == SaveIntent::CreateIfAbsent
            && held.is_some_and(|intent| intent >= SaveIntent::Update)
        {
            debug!(
                "Dropping a create-if-absent save of chunk [{}, {}]: a newer save is queued",
                key.pos.x, key.pos.z
            );
            saturating_dec(&self.env.me().writes);
            return;
        }
        if let Some(pending) = self.writes.get_mut(&key) {
            save.intent = save.intent.max(pending.save.intent);
            pending.save = save;
            // Coalesced: the two submissions are one write.
            saturating_dec(&self.env.me().writes);
        } else {
            if let Some(intent) = failed_intent {
                save.intent = save.intent.max(intent);
            }
            self.seq += 1;
            self.order.insert(self.seq, key);
            self.writes.insert(
                key,
                Pending {
                    save,
                    first_seq: self.seq,
                },
            );
        }
        self.failed.remove(&key);
    }

    /// Completes the flush barriers that no pending write is older than, after syncing the
    /// regions written so far.
    fn complete_barriers(&mut self) {
        let oldest = self.order.first_key_value().map(|(&seq, _)| seq);
        let ready = |seq: u64| oldest.is_none_or(|oldest| seq < oldest);
        if !self.barriers.iter().any(|&(seq, _)| ready(seq)) {
            return;
        }
        self.cache.sync_written();
        let (done, waiting): (Vec<_>, Vec<_>) =
            self.barriers.drain(..).partition(|&(seq, _)| ready(seq));
        self.barriers = waiting;
        for (_, barrier) in done {
            barrier.arrive();
        }
    }

    fn read_next(&mut self) {
        let Some(key) = self.reads.pop_front() else {
            return;
        };
        let result = match catch_unwind(AssertUnwindSafe(|| self.read(key))) {
            Ok(result) => result,
            Err(payload) => {
                let job = format!("loading chunk [{}, {}]", key.pos.x, key.pos.z);
                self.env.log_panic(&job, payload.as_ref());
                self.refused.insert(key);
                ChunkLoadResult::Corrupt {
                    reason: format!("panic while loading: {}", panic_message(payload.as_ref())),
                }
            }
        };
        saturating_dec(&self.env.me().reads);
        self.env
            .sink
            .complete(IoCompletion::ChunkLoaded { key, result });
    }

    /// Loads a chunk: from a pending or failed save (no disk access), else from its region.
    fn read(&mut self, key: ChunkKey) -> ChunkLoadResult {
        let held = self
            .writes
            .get(&key)
            .map(|p| p.save.intent)
            .or_else(|| self.failed.get(&key).map(|(_, s)| s.intent));
        // A create-if-absent save only stands for the chunk while its slot is empty (R82).
        if let Some(intent) = held
            && (intent != SaveIntent::CreateIfAbsent || self.slot_is_empty(key))
            && let Some(save) = self
                .writes
                .get(&key)
                .map(|p| &p.save)
                .or_else(|| self.failed.get(&key).map(|(_, s)| s))
        {
            let mut chunk = (*save.chunk).clone();
            chunk.mark_saved();
            return ChunkLoadResult::Loaded(Box::new(chunk));
        }
        let result = self.read_disk(key);
        match &result {
            ChunkLoadResult::Refused { .. } | ChunkLoadResult::Corrupt { .. } => {
                self.refused.insert(key);
            }
            ChunkLoadResult::NotFull(_) => {
                self.not_full.insert(key);
            }
            ChunkLoadResult::Loaded(_) | ChunkLoadResult::Missing => {}
        }
        result
    }

    /// Reads, decompresses and decodes a chunk from its region file, logging an unusable one.
    fn read_disk(&mut self, key: ChunkKey) -> ChunkLoadResult {
        let path = self.region_path(key);
        if let Err(e) = fault::check(self.env.fault(), FaultPoint::ChunkLoad(key)) {
            return corrupt(key, &path, format!("I/O: {e}"));
        }
        let Some(dimension) = dimension_of(key.level) else {
            return corrupt(key, &path, format!("unknown level {}", key.level.0));
        };
        let ctx = CodecContext {
            dimension,
            source: &path,
        };
        match self.cache.for_read(&path) {
            Ok(None) => ChunkLoadResult::Missing,
            Ok(Some(region)) => {
                let (result, region_found_it) = load_from_region(region, key.pos, &ctx);
                if region_found_it {
                    region.mark_corrupt(key.pos);
                }
                log_unusable(key, &path, &result);
                result
            }
            Err(e) => {
                let reason = io_reason(&e);
                if self.unreadable_regions.insert(path.clone()) {
                    error!(
                        "Cannot open region file {}: {e}; its chunks are served from the \
                         generator and never saved this session",
                        path.display()
                    );
                }
                corrupt(key, &path, reason)
            }
        }
    }

    /// Whether `key`'s slot on disk is empty (a missing region counts as empty; an unreadable
    /// one does not).
    fn slot_is_empty(&mut self, key: ChunkKey) -> bool {
        let path = self.region_path(key);
        match self.cache.for_read(&path) {
            Ok(None) => true,
            Ok(Some(region)) => region.slot_state(key.pos) == SlotState::Empty,
            Err(_) => false,
        }
    }

    fn write_next(&mut self) {
        let Some((_, key)) = self.order.pop_first() else {
            return;
        };
        let Some(Pending { save, first_seq }) = self.writes.remove(&key) else {
            return;
        };
        let path = self.region_path(key);
        let outcome = catch_unwind(AssertUnwindSafe(|| self.write(key, &save, &path)));
        saturating_dec(&self.env.me().writes);
        let error = match outcome {
            Ok(Ok(Written::Stored)) => {
                self.env
                    .counters
                    .chunks_written
                    .fetch_add(1, Ordering::SeqCst);
                return;
            }
            Ok(Ok(Written::Skipped)) => return,
            Ok(Err(error)) => {
                if error.kind == StorageErrorKind::Io {
                    self.failed.insert(key, (first_seq, save));
                }
                error
            }
            Err(payload) => self.write_panicked(key, &path, payload.as_ref()),
        };
        self.env
            .sink
            .complete(IoCompletion::ChunkSaveFailed { key, error });
    }

    /// After a panic in a write: the region's in-memory state is dropped unpadded (the file is
    /// valid at every step of a write, G5) and the save is reported as unencodable, so it is
    /// not retried.
    fn write_panicked(
        &mut self,
        key: ChunkKey,
        path: &Path,
        payload: &(dyn std::any::Any + Send),
    ) -> StorageError {
        let job = format!("saving chunk [{}, {}]", key.pos.x, key.pos.z);
        self.env.log_panic(&job, payload);
        self.cache.discard(path);
        StorageError::new(
            StorageErrorKind::Encode,
            format!("panic while saving: {}", panic_message(payload)),
        )
    }

    /// Writes one save (§3.4 "Write"), logging any failure once.
    fn write(
        &mut self,
        key: ChunkKey,
        save: &ChunkSave,
        path: &Path,
    ) -> Result<Written, StorageError> {
        let pos = key.pos;
        if self.refused.contains(&key) {
            return Err(refused(
                pos,
                "its saved data could not be read this session",
            ));
        }
        if self.not_full.contains(&key)
            && save.intent < SaveIntent::ReplaceProto
            && !self.replace_granted.contains(&key)
        {
            return Err(refused(
                pos,
                "it holds a proto chunk and the save does not replace it",
            ));
        }
        // An injected too-large record is raised where the region write runs, so it takes the
        // same path as a real one.
        let mut inject_too_large = false;
        if let Err(e) = fault::check(self.env.fault(), FaultPoint::ChunkSave(key)) {
            if e.kind() == io::ErrorKind::FileTooLarge {
                inject_too_large = true;
            } else {
                return Err(io_failure(pos, path, &e));
            }
        }
        let Some(dimension) = dimension_of(key.level) else {
            return Err(refused(
                pos,
                &format!("level {} is not stored", key.level.0),
            ));
        };
        if save.chunk.pos() != pos {
            return Err(unencodable(
                pos,
                &format!("the save holds chunk {}", save.chunk.pos()),
                StorageErrorKind::Encode,
            ));
        }
        let region = match self.cache.for_write(path) {
            Ok(region) => region,
            Err(e) => return Err(io_failure(pos, path, &e)),
        };
        if save.intent == SaveIntent::CreateIfAbsent && region.slot_state(pos) != SlotState::Empty {
            debug!(
                "Not creating chunk [{}, {}] in {}: its slot is not empty",
                pos.x,
                pos.z,
                path.display()
            );
            return Ok(Written::Skipped);
        }
        let ctx = CodecContext {
            dimension,
            source: path,
        };
        let bytes = match encode_record(save, self.compression, &ctx) {
            Ok(bytes) => bytes,
            Err(e) => {
                return Err(unencodable(pos, &e.to_string(), StorageErrorKind::Encode));
            }
        };
        let written = if inject_too_large {
            Err(RegionError::TooLarge {
                x: pos.x,
                z: pos.z,
                bytes: bytes.len(),
            })
        } else {
            region.write(pos, self.compression, &bytes, now_secs())
        };
        match written {
            Ok(()) => {
                self.not_full.remove(&key);
                self.replace_granted.remove(&key);
                Ok(Written::Stored)
            }
            Err(e @ RegionError::TooLarge { .. }) => {
                Err(unencodable(pos, &e.to_string(), StorageErrorKind::TooLarge))
            }
            Err(RegionError::ProtectedSlot { .. }) => Err(refused(
                pos,
                "its region slot is protected and never overwritten",
            )),
            Err(e) => Err(io_failure(pos, path, &e)),
        }
    }

    /// The end of a shutdown: retries each failed write once, closes (pads, syncs) the
    /// regions and releases every barrier.
    fn finish_shutdown(&mut self) {
        let mut failed: Vec<(ChunkKey, (u64, ChunkSave))> = self.failed.drain().collect();
        failed.sort_by_key(|(_, (seq, _))| *seq);
        for (key, (_, save)) in failed {
            let path = self.region_path(key);
            let counters = Arc::clone(&self.env.counters);
            match catch_unwind(AssertUnwindSafe(|| self.write(key, &save, &path))) {
                Ok(Ok(Written::Stored)) => {
                    counters.chunks_written.fetch_add(1, Ordering::SeqCst);
                }
                Ok(Ok(Written::Skipped)) => {}
                Ok(Err(_)) => {
                    counters.failures.fetch_add(1, Ordering::SeqCst);
                }
                Err(payload) => {
                    self.write_panicked(key, &path, payload.as_ref());
                    counters.failures.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        self.cache.close_all();
        for (_, barrier) in self.barriers.drain(..) {
            barrier.arrive();
        }
    }

    /// The drop-guard duties of a worker that stopped unexpectedly: it is marked dead (its
    /// pending writes and the failed saves kept for the shutdown retry are counted as lost),
    /// and every load and flush it still holds or was sent is answered, so no completion is
    /// lost (G11). Marking it dead closes its channel to new jobs, so the drain is final.
    fn die(&mut self, rx: &Receiver<ChunkJob>) {
        self.env.die(self.failed.len());
        self.failed.clear();
        for key in self.reads.drain(..) {
            self.env.sink.complete(stopped_load(key));
        }
        for (_, barrier) in self.barriers.drain(..) {
            barrier.arrive();
        }
        let sink = Arc::clone(&self.env.sink);
        drain_dead(rx, |job| match job {
            ChunkJob::Load(key) => sink.complete(stopped_load(key)),
            ChunkJob::Flush(barrier) => barrier.arrive(),
            ChunkJob::Save(..) | ChunkJob::Shutdown | ChunkJob::Die => {}
        });
    }

    fn region_path(&self, key: ChunkKey) -> PathBuf {
        self.paths
            .region_dir(key.level)
            .join(region_file_name(key.pos))
    }
}

/// Reads and decodes the chunk at `pos` from an open region (R3, R12). The flag says whether
/// the region itself found the record unreadable (so the caller protects the slot).
///
/// Shared with [`crate::inspect`], so tests see exactly what the engine sees.
pub(crate) fn load_from_region(
    region: &mut RegionFile,
    pos: ChunkPos,
    ctx: &CodecContext<'_>,
) -> (ChunkLoadResult, bool) {
    let protected = region.slot_state(pos) == SlotState::Protected;
    match region.read(pos) {
        Ok(None) => (ChunkLoadResult::Missing, false),
        Ok(Some(record)) => (decode_record(&record, pos, protected, ctx), false),
        Err(e @ RegionError::Io(_)) => (
            ChunkLoadResult::Corrupt {
                reason: io_reason(&e),
            },
            false,
        ),
        Err(e) => (
            ChunkLoadResult::Corrupt {
                reason: e.to_string(),
            },
            true,
        ),
    }
}

/// Decompresses and decodes a record (R3). The NBT root is parsed from the bytes produced
/// before any decompression error: vanilla reads exactly one root and never reaches the
/// trailer, so damage after a complete root is only logged.
fn decode_record(
    record: &RawRecord,
    pos: ChunkPos,
    protected: bool,
    ctx: &CodecContext<'_>,
) -> ChunkLoadResult {
    let (bytes, error) = record.decompress_prefix(MAX_DECOMPRESSED_BYTES);
    if let Some(e) = &error
        && e.kind() == io::ErrorKind::FileTooLarge
    {
        return ChunkLoadResult::Corrupt {
            reason: format!("the chunk decompresses to more than {MAX_DECOMPRESSED_BYTES} bytes"),
        };
    }
    let root = match plank_nbt::from_file_prefix(&bytes) {
        Ok((_, root, _)) => root,
        Err(parse) => {
            let reason = match error {
                Some(e) => format!("invalid NBT ({parse}) after a decompression error: {e}"),
                None => format!("invalid NBT: {parse}"),
            };
            return ChunkLoadResult::Corrupt { reason };
        }
    };
    if let Some(e) = error {
        debug!(
            "Chunk [{}, {}] in {}: ignoring a compression error after the NBT root: {e}",
            pos.x,
            pos.z,
            ctx.source.display()
        );
    }
    if protected {
        // A protected (overlapping) slot is read but never relocated: its bytes may belong to
        // the chunk it overlaps (R2, R12).
        let stored = (root.int("xPos").unwrap_or(0), root.int("zPos").unwrap_or(0));
        if stored != (pos.x, pos.z) {
            return ChunkLoadResult::Corrupt {
                reason: format!(
                    "the protected region slot holds chunk [{}, {}]",
                    stored.0, stored.1
                ),
            };
        }
    }
    codec::decode_chunk(root, pos, ctx)
}

/// Encodes, serialises and compresses a save into a record payload.
fn encode_record(
    save: &ChunkSave,
    compression: RegionCompression,
    ctx: &CodecContext<'_>,
) -> Result<Vec<u8>, EncodeError> {
    let root = codec::encode_chunk(&save.chunk, save.game_time, ctx)?;
    let raw = plank_nbt::to_file_bytes("", &root)?;
    compression
        .compress(&raw)
        .map_err(|e| EncodeError::Invalid(format!("compression failed: {e}")))
}

/// Logs a load that found unusable data (the codec does not log, amendment 11).
fn log_unusable(key: ChunkKey, path: &Path, result: &ChunkLoadResult) {
    match result {
        ChunkLoadResult::Refused { data_version } => error!(
            "Chunk [{}, {}] has DataVersion {} (supported {MIN_DATA_VERSION}-{DATA_VERSION}); \
             kept on disk untouched and served from the generator until restart",
            key.pos.x,
            key.pos.z,
            data_version.map_or_else(|| "none".to_owned(), |v| v.to_string())
        ),
        ChunkLoadResult::Corrupt { reason } => log_corrupt(key, path, reason),
        ChunkLoadResult::Loaded(_) | ChunkLoadResult::Missing | ChunkLoadResult::NotFull(_) => {}
    }
}

fn log_corrupt(key: ChunkKey, path: &Path, reason: &str) {
    error!(
        "Failed to read chunk [{}, {}] from {}: {reason}; kept on disk untouched and not saved \
         this session",
        key.pos.x,
        key.pos.z,
        path.display()
    );
}

/// A `Corrupt` result for an unreadable chunk, logged.
fn corrupt(key: ChunkKey, path: &Path, reason: String) -> ChunkLoadResult {
    log_corrupt(key, path, &reason);
    ChunkLoadResult::Corrupt { reason }
}

/// The `I/O: ...` reason of a region error, without the wrapper's prefix.
fn io_reason(error: &RegionError) -> String {
    match error {
        RegionError::Io(e) => format!("I/O: {e}"),
        other => format!("I/O: {other}"),
    }
}

fn refused(pos: ChunkPos, why: &str) -> StorageError {
    error!("Refusing to overwrite chunk [{}, {}]: {why}", pos.x, pos.z);
    StorageError::new(
        StorageErrorKind::Refused,
        format!("chunk [{}, {}] was not saved: {why}", pos.x, pos.z),
    )
}

fn unencodable(pos: ChunkPos, reason: &str, kind: StorageErrorKind) -> StorageError {
    error!(
        "Chunk [{}, {}] cannot be saved ({reason}); the previous copy on disk is kept and it \
         will not be saved again this session",
        pos.x, pos.z
    );
    StorageError::new(
        kind,
        format!("chunk [{}, {}] cannot be saved: {reason}", pos.x, pos.z),
    )
}

fn io_failure(pos: ChunkPos, path: &Path, error: &dyn std::fmt::Display) -> StorageError {
    error!(
        "Failed to save chunk [{}, {}] to {}: {error}",
        pos.x,
        pos.z,
        path.display()
    );
    StorageError::new(
        StorageErrorKind::Io,
        format!(
            "failed to save chunk [{}, {}] to {}: {error}",
            pos.x,
            pos.z,
            path.display()
        ),
    )
}
