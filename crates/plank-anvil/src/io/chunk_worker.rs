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
//! * `pending_upgrade`: the `refused` chunks whose upgrade is not finished; their POI record is
//!   not read into the game either;
//! * the open regions ([`RegionCache`]) and the flush barriers.
//!
//! The worker also owns the chunks' other two slots, in the `entities` and `poi` region
//! folders of the same regions (ADR 0010):
//!
//! * a load reads the entity slot right after the terrain slot and delivers both in one
//!   completion (D27), from a pending or failed entity save when there is one; the entities of
//!   a `refused` chunk stay on disk and are not loaded;
//! * entity saves (`entity_writes`, `failed_entities`) coalesce like chunk saves and share the
//!   write queue's order; an empty save clears the slot once and never creates a region file;
//!   a slot that could not be read (`refused_entities`) is never written;
//! * POI invalidations (`poi_writes`, D11) accumulate per chunk and rewrite the stored record
//!   with the edited sections marked `Valid:0b`; a record that cannot be read is left alone.
//!   A chunk written by a `ReplaceProto` save also loses its POI record (ADR 0010).
//!
//! A save that failed for good (it is too large, or cannot be encoded: `Encode`, `TooLarge`)
//! never leaves an older copy to be loaded: that copy is put aside (`set_aside`). If it cannot
//! be, the save is held like one that failed with an I/O error.
//!
//! The loop alternates reads and writes, at least one write per 8 reads (G9). Every job runs
//! under `catch_unwind`, so a bug while handling one chunk costs that chunk, never the worker.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};

use plank_nbt::Compound;
use plank_ports::{
    ChunkKey, ChunkLoadResult, ChunkSave, EntityLoadResult, EntitySave, IoCompletion,
    PendingUpgrade, PoiInvalidation, PoiLoadResult, PoiRecordSave, PoiSave, PoiSectionSave,
    SaveIntent, StorageError, StorageErrorKind,
};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{ScheduledTicks, TickList};
use tracing::{debug, error, warn};

use super::region_cache::RegionCache;
use super::{
    ChunkJob, Exit, FlushBarrier, WorkerEnv, dimension_of, drain_dead, now_secs, panic_message,
    saturating_dec, stopped_load,
};
use crate::codec::{self, CodecContext};
use crate::compression::{RegionCompression, RegionCompressor};
use crate::error::{EncodeError, RegionError};
use crate::fault::{self, FaultPoint};
use crate::gate::{self, DataKind, Gate};
use crate::layout::WorldPaths;
use crate::region::{
    OpenMode, RawRecord, RegionFile, SlotState, WORLD_RECORD_BYTES, region_file_name,
};
use crate::{entities, poi};

/// At most this many reads run in a row while writes are pending (G9).
const READS_PER_WRITE: u32 = 8;

/// A save waiting to be written.
struct Pending {
    save: ChunkSave,
    /// The sequence number the chunk got when it became pending; it orders the queue and
    /// decides which flush barriers it holds.
    first_seq: u64,
    /// The save request's number, carried by its failure completion.
    request: u64,
}

/// An entity save waiting to be written.
struct PendingEntities {
    save: EntitySave,
    first_seq: u64,
    request: u64,
}

/// Changed blocks and authoritative sections waiting to write a POI record.
#[derive(Default)]
struct PoiWork {
    changed: Vec<BlockPos>,
    save: Option<PoiSave>,
}

impl PoiWork {
    /// Merges a save into this work: a section replaces the one with the same Y.
    fn merge_save(&mut self, save: PoiSave) {
        let queued = self.save.get_or_insert_with(PoiSave::default);
        for section in save.sections {
            match queued.sections.iter_mut().find(|old| old.y == section.y) {
                Some(slot) => *slot = section,
                None => queued.sections.push(section),
            }
        }
        queued.sections.sort_by_key(|section| section.y);
    }

    /// What a load answers while this work waits: `stored` as the write will leave it. A
    /// record the write leaves alone stays as it was read.
    fn applied_to(&self, stored: PoiLoadResult) -> PoiLoadResult {
        let mut sections = match (stored, &self.save) {
            (PoiLoadResult::Loaded(sections), _) => sections,
            (PoiLoadResult::Missing, Some(_)) => Vec::new(),
            (other, _) => return other,
        };
        for section in &mut sections {
            if self.changed.iter().any(|pos| pos.section().y == section.y) {
                section.valid = false;
            }
        }
        for saved in self.save.iter().flat_map(|save| &save.sections) {
            match sections.iter_mut().find(|section| section.y == saved.y) {
                Some(section) => section.clone_from(saved),
                None => sections.push(saved.clone()),
            }
        }
        sections.sort_by_key(|section| section.y);
        PoiLoadResult::Loaded(sections)
    }
}

/// A POI write waiting to be executed.
struct PendingPoi {
    work: PoiWork,
    first_seq: u64,
    request: u64,
}

/// What a queued write is for: one of the three slots of a chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteSlot {
    Terrain(ChunkKey),
    Entities(ChunkKey),
    Poi(ChunkKey),
}

/// What reading a record's NBT root from a region slot found.
enum RootRead {
    Missing,
    Root {
        root: Compound,
        /// The slot is protected (overlapping): readable, never relocated.
        protected: bool,
    },
    Unreadable {
        reason: String,
        /// The region itself found the record unreadable (the caller protects the slot).
        region_found_it: bool,
        /// An I/O error, not damage: the data may be fine once it clears.
        io: bool,
    },
}

/// The region folder of the terrain in a level's folder.
const TERRAIN: &str = "region";

/// What a write did when it did not fail.
enum Written {
    /// The record is on disk.
    Stored,
    /// A `CreateIfAbsent` save found its slot taken and was dropped (R82).
    Skipped,
}

/// The channel a blocking load answers on (see [`ChunkJob::LoadBlocking`]).
pub(crate) type BlockingReply = Sender<(ChunkLoadResult, EntityLoadResult, PoiLoadResult)>;

/// One chunk worker's state.
pub(crate) struct ChunkWorker {
    env: WorkerEnv,
    paths: WorldPaths,
    compression: RegionCompression,
    /// Reused across the records this worker compresses.
    compressor: RegionCompressor,
    cache: RegionCache,
    /// Loads in arrival order; a blocking load answers on its channel instead of the sink.
    reads: VecDeque<(ChunkKey, Option<BlockingReply>)>,
    writes: HashMap<ChunkKey, Pending>,
    entity_writes: HashMap<ChunkKey, PendingEntities>,
    poi_writes: HashMap<ChunkKey, PendingPoi>,
    order: BTreeMap<u64, WriteSlot>,
    failed: HashMap<ChunkKey, (u64, ChunkSave)>,
    failed_entities: HashMap<ChunkKey, (u64, EntitySave)>,
    failed_poi: HashMap<ChunkKey, (u64, PoiWork)>,
    /// Chunks whose entity slot could not be read or was refused: never written.
    refused_entities: HashSet<ChunkKey>,
    refused: HashSet<ChunkKey>,
    /// Chunks whose upgrade is not finished (also in `refused`): their POI record is not used
    /// either.
    pending_upgrade: HashSet<ChunkKey>,
    not_full: HashSet<ChunkKey>,
    /// Chunks whose record was too large to store: logged once each.
    too_large: HashSet<ChunkKey>,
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
            compressor: RegionCompressor::new(),
            cache: RegionCache::new(region_cache),
            reads: VecDeque::new(),
            writes: HashMap::new(),
            entity_writes: HashMap::new(),
            poi_writes: HashMap::new(),
            order: BTreeMap::new(),
            failed: HashMap::new(),
            failed_entities: HashMap::new(),
            failed_poi: HashMap::new(),
            refused_entities: HashSet::new(),
            refused: HashSet::new(),
            pending_upgrade: HashSet::new(),
            not_full: HashSet::new(),
            too_large: HashSet::new(),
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
            if self.shutting_down && self.order.is_empty() {
                self.finish_shutdown();
                return Exit::Shutdown;
            }
            if !self.reads.is_empty()
                && (self.order.is_empty() || self.reads_since_write < READS_PER_WRITE)
            {
                self.read_next();
                self.reads_since_write += 1;
            } else if !self.order.is_empty() {
                self.write_next();
                self.reads_since_write = 0;
            }
            self.complete_barriers();
            if self.reads.is_empty() && self.order.is_empty() && !self.shutting_down {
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
                    self.reads.push_back((key, None));
                }
            }
            ChunkJob::LoadBlocking(key, reply) => {
                if self.shutting_down {
                    saturating_dec(&self.env.me().reads);
                } else {
                    self.reads.push_back((key, Some(reply)));
                }
            }
            ChunkJob::Save(key, save, request) => self.absorb_save(key, save, request),
            ChunkJob::SaveEntities(key, save, request) => {
                self.absorb_entities(key, save, request);
            }
            ChunkJob::InvalidatePoi(key, changed, request) => {
                self.absorb_poi(key, changed, request);
            }
            ChunkJob::SavePoi(key, save, request) => self.absorb_poi_save(key, save, request),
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
    fn absorb_save(&mut self, key: ChunkKey, mut save: ChunkSave, request: u64) {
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
            pending.request = request;
            // Coalesced: the two submissions are one write.
            saturating_dec(&self.env.me().writes);
        } else {
            if let Some(intent) = failed_intent {
                save.intent = save.intent.max(intent);
            }
            self.seq += 1;
            self.order.insert(self.seq, WriteSlot::Terrain(key));
            self.writes.insert(
                key,
                Pending {
                    save,
                    first_seq: self.seq,
                    request,
                },
            );
        }
        self.failed.remove(&key);
    }

    /// Coalesces an entity save into the queue: the latest list wins, in the place the chunk's
    /// entities first became pending.
    fn absorb_entities(&mut self, key: ChunkKey, save: EntitySave, request: u64) {
        self.drop_generated_entities(key);
        if let Some(pending) = self.entity_writes.get_mut(&key) {
            pending.save = save;
            pending.request = request;
            saturating_dec(&self.env.me().writes);
        } else {
            self.seq += 1;
            self.order.insert(self.seq, WriteSlot::Entities(key));
            self.entity_writes.insert(
                key,
                PendingEntities {
                    save,
                    first_seq: self.seq,
                    request,
                },
            );
        }
        self.failed_entities.remove(&key);
    }

    /// From the first entity save of a chunk on, that save is the truth about its entities: a
    /// terrain save still to be written (waiting, or held after a failure) no longer carries
    /// the generated ones, or a later write of it would bring back what has left or died.
    fn drop_generated_entities(&mut self, key: ChunkKey) {
        let waiting = self.writes.get_mut(&key).map(|pending| &mut pending.save);
        let held = self.failed.get_mut(&key).map(|(_, save)| save);
        for save in waiting.into_iter().chain(held) {
            save.chunk.take_generated_entities();
        }
    }

    /// Accumulates the changed blocks of a chunk's POI record (with any failed write of the
    /// same chunk, which this write retries).
    fn absorb_poi(&mut self, key: ChunkKey, invalidation: PoiInvalidation, request: u64) {
        if let Some(pending) = self.poi_writes.get_mut(&key) {
            pending.work.changed.extend(invalidation.changed);
            pending.request = request;
            saturating_dec(&self.env.me().writes);
            return;
        }
        let mut work = self
            .failed_poi
            .remove(&key)
            .map_or_else(PoiWork::default, |(_, work)| work);
        work.changed.extend(invalidation.changed);
        self.queue_poi(key, work, request);
    }

    /// Accumulates authoritative sections of a chunk's POI record (with any failed write of
    /// the same chunk, which this write retries).
    fn absorb_poi_save(&mut self, key: ChunkKey, save: PoiSave, request: u64) {
        if let Some(pending) = self.poi_writes.get_mut(&key) {
            pending.work.merge_save(save);
            pending.request = request;
            saturating_dec(&self.env.me().writes);
            return;
        }
        let mut work = self
            .failed_poi
            .remove(&key)
            .map_or_else(PoiWork::default, |(_, work)| work);
        work.merge_save(save);
        self.queue_poi(key, work, request);
    }

    fn queue_poi(&mut self, key: ChunkKey, work: PoiWork, request: u64) {
        self.seq += 1;
        self.order.insert(self.seq, WriteSlot::Poi(key));
        self.poi_writes.insert(
            key,
            PendingPoi {
                work,
                first_seq: self.seq,
                request,
            },
        );
    }

    /// Completes the flush barriers that no pending write is older than, after syncing the
    /// regions written so far.
    fn complete_barriers(&mut self) {
        let oldest = self.order.first_key_value().map(|(&seq, _)| seq);
        let ready = |seq: u64| oldest.is_none_or(|oldest| seq < oldest);
        if !self.barriers.iter().any(|&(seq, _)| ready(seq)) {
            return;
        }
        // One more try for what failed before; what still fails stays held, and counted.
        self.retry_held();
        let fault = self.env.fault.clone();
        let unsynced = self
            .cache
            .sync_written(|| fault::check(fault.as_deref(), FaultPoint::RegionSync));
        for _ in 0..unsynced {
            self.env.count_unheld();
        }
        self.env.me().held.store(self.held(), Ordering::SeqCst);
        let (done, waiting): (Vec<_>, Vec<_>) =
            self.barriers.drain(..).partition(|&(seq, _)| ready(seq));
        self.barriers = waiting;
        for (_, barrier) in done {
            barrier.arrive();
        }
    }

    fn read_next(&mut self) {
        let Some((key, reply)) = self.reads.pop_front() else {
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
        let entities = match catch_unwind(AssertUnwindSafe(|| self.read_entities(key))) {
            Ok(entities) => entities,
            Err(payload) => {
                let job = format!(
                    "loading the entities of chunk [{}, {}]",
                    key.pos.x, key.pos.z
                );
                self.env.log_panic(&job, payload.as_ref());
                self.refused_entities.insert(key);
                EntityLoadResult::Corrupt {
                    reason: format!("panic while loading: {}", panic_message(payload.as_ref())),
                }
            }
        };
        // After the terrain: what was found there decides whether the record is read.
        let poi = match catch_unwind(AssertUnwindSafe(|| self.read_poi(key))) {
            Ok(result) => result,
            Err(payload) => {
                let job = format!(
                    "loading the POI data of chunk [{}, {}]",
                    key.pos.x, key.pos.z
                );
                self.env.log_panic(&job, payload.as_ref());
                PoiLoadResult::Corrupt {
                    reason: format!("panic while loading: {}", panic_message(payload.as_ref())),
                }
            }
        };
        saturating_dec(&self.env.me().reads);
        match reply {
            Some(reply) => {
                let _ = reply.send((result, entities, poi));
            }
            None => self.env.sink.complete(IoCompletion::ChunkLoaded {
                key,
                result,
                entities,
                poi,
            }),
        }
    }

    /// Loads a chunk's POI sections from its `poi/` record: every stored section with its
    /// validity flag and its known-type records (unknown types stay on disk for the write
    /// merge). A record Plank cannot read or refuses is reported, never written afterwards.
    fn read_poi(&mut self, key: ChunkKey) -> PoiLoadResult {
        let stored = self.read_poi_disk(key);
        // A write that still waits, or failed, is newer than the disk; a chunk that is not used
        // writes none.
        let waiting = self
            .poi_writes
            .get(&key)
            .map(|pending| &pending.work)
            .or_else(|| self.failed_poi.get(&key).map(|(_, work)| work))
            .filter(|_| !self.refused.contains(&key));
        match waiting {
            Some(work) => work.applied_to(stored),
            None => stored,
        }
    }

    /// Reads and decodes a chunk's POI record.
    fn read_poi_disk(&mut self, key: ChunkKey) -> PoiLoadResult {
        let pos = key.pos;
        if dimension_of(key.level).is_none() {
            return PoiLoadResult::Missing;
        }
        if self.pending_upgrade.contains(&key) {
            return PoiLoadResult::Corrupt {
                reason: PENDING_UPGRADE.to_owned(),
            };
        }
        let path = self.slot_path(poi::FOLDER, key);
        let region = match self.cache.for_read(&path) {
            Ok(None) => return PoiLoadResult::Missing,
            Ok(Some(region)) => region,
            Err(e) => {
                return PoiLoadResult::Corrupt {
                    reason: slot_io_failure("POI", pos, &path, &e).message,
                };
            }
        };
        match read_root(region, pos) {
            RootRead::Missing => PoiLoadResult::Missing,
            RootRead::Unreadable {
                reason,
                region_found_it,
                ..
            } => {
                if region_found_it {
                    region.mark_corrupt(pos);
                }
                PoiLoadResult::Corrupt { reason }
            }
            RootRead::Root { root, .. } => {
                if let Gate::Refuse { found } =
                    gate::gate(DataKind::Chunk, gate::data_version(&root))
                {
                    return PoiLoadResult::Refused {
                        data_version: found,
                    };
                }
                PoiLoadResult::Loaded(
                    poi::sections(&root)
                        .into_iter()
                        .map(|section| PoiSectionSave {
                            y: section.y,
                            valid: section.valid,
                            records: section
                                .records
                                .into_iter()
                                .filter(|record| poi::is_known_type(&record.kind))
                                .map(|record| PoiRecordSave {
                                    pos: record.pos,
                                    kind: record.kind,
                                    free_tickets: record.free_tickets,
                                })
                                .collect(),
                        })
                        .collect(),
                )
            }
        }
    }

    /// Loads a chunk's entity slot: from a pending or failed entity save (no disk access),
    /// else from its entity region. A slot that cannot be read is never written afterwards, nor
    /// is that of a chunk that is not used.
    fn read_entities(&mut self, key: ChunkKey) -> EntityLoadResult {
        // The entities stay with their chunk: in the generated stand-in they could move to a
        // neighbour and be stored twice.
        if self.refused.contains(&key) {
            // A save that still waits was made while the chunk was in use: it is written.
            if !self.entity_writes.contains_key(&key) && !self.failed_entities.contains_key(&key) {
                self.refused_entities.insert(key);
            }
            return EntityLoadResult::Corrupt {
                reason: "its chunk is not used".to_owned(),
            };
        }
        if let Some(save) = self
            .entity_writes
            .get(&key)
            .map(|p| &p.save)
            .or_else(|| self.failed_entities.get(&key).map(|(_, s)| s))
        {
            return entities::loaded_from_save(save);
        }
        let result = self.read_entities_disk(key);
        if !result.is_writable() {
            self.refused_entities.insert(key);
        }
        result
    }

    /// Reads and decodes a chunk's entity record, logging an unusable one.
    fn read_entities_disk(&mut self, key: ChunkKey) -> EntityLoadResult {
        let path = self.slot_path(entities::FOLDER, key);
        if dimension_of(key.level).is_none() {
            let reason = format!("unknown level {}", key.level.0);
            log_corrupt_entities(key, &path, &reason);
            return EntityLoadResult::Corrupt { reason };
        }
        let region = match self.cache.for_read(&path) {
            Ok(None) => return EntityLoadResult::Missing,
            Ok(Some(region)) => region,
            Err(e) => {
                let reason = io_reason(&e);
                if self.unreadable_regions.insert(path.clone()) {
                    error!(
                        "Cannot open entity region file {}: {e}; its chunks' entities are not \
                         loaded and never saved this session",
                        path.display()
                    );
                }
                return EntityLoadResult::Corrupt { reason };
            }
        };
        let result = match read_root(region, key.pos) {
            RootRead::Missing => EntityLoadResult::Missing,
            RootRead::Unreadable {
                reason,
                region_found_it,
                ..
            } => {
                if region_found_it {
                    region.mark_corrupt(key.pos);
                }
                EntityLoadResult::Corrupt { reason }
            }
            RootRead::Root { root, protected } => {
                let stored = root.get(entities::POSITION).cloned();
                if protected && stored != Some(plank_nbt::Tag::IntArray(vec![key.pos.x, key.pos.z]))
                {
                    EntityLoadResult::Corrupt {
                        reason: "the protected region slot holds another chunk's entities"
                            .to_owned(),
                    }
                } else {
                    entities::decode(root, key.pos, &path)
                }
            }
        };
        match &result {
            EntityLoadResult::Refused { data_version } => error!(
                "The entities of chunk [{}, {}] have DataVersion {} (supported \
                 {min}-{max}); kept on disk untouched and not loaded until \
                 restart",
                key.pos.x,
                key.pos.z,
                data_version.map_or_else(|| "none".to_owned(), |v| v.to_string()),
                min = gate::supported_range(DataKind::Chunk).0,
                max = gate::supported_range(DataKind::Chunk).1
            ),
            EntityLoadResult::Corrupt { reason } => log_corrupt_entities(key, &path, reason),
            EntityLoadResult::Missing | EntityLoadResult::Loaded(_) => {}
        }
        result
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
            // What reading the record back gives: the ticks, packed at the save's game time,
            // are pending again (and so not dirty), and the chunk is clean.
            let ticks = chunk.scheduled_ticks();
            let reread = ScheduledTicks {
                blocks: TickList::from_saved(ticks.blocks.pack(save.game_time)),
                fluids: TickList::from_saved(ticks.fluids.pack(save.game_time)),
            };
            *chunk.scheduled_ticks_mut() = reread;
            chunk.mark_saved();
            return ChunkLoadResult::Loaded(Box::new(chunk));
        }
        let result = self.read_disk(key);
        match &result {
            ChunkLoadResult::Refused { .. } | ChunkLoadResult::Corrupt { .. } => {
                self.refused.insert(key);
            }
            ChunkLoadResult::PendingUpgrade(_) => {
                self.refused.insert(key);
                self.pending_upgrade.insert(key);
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
        let Some((_, slot)) = self.order.pop_first() else {
            return;
        };
        match slot {
            WriteSlot::Terrain(key) => self.write_next_terrain(key),
            WriteSlot::Entities(key) => self.write_next_entities(key),
            WriteSlot::Poi(key) => self.write_next_poi(key),
        }
    }

    fn write_next_entities(&mut self, key: ChunkKey) {
        let Some(PendingEntities {
            save,
            first_seq,
            request,
        }) = self.entity_writes.remove(&key)
        else {
            return;
        };
        let path = self.slot_path(entities::FOLDER, key);
        let outcome = catch_unwind(AssertUnwindSafe(|| self.write_entities(key, &save, &path)));
        saturating_dec(&self.env.me().writes);
        let error = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error,
            Err(payload) => self.slot_write_panicked("entities", key, &path, payload.as_ref()),
        };
        let error = self.settle_failure(key, entities::FOLDER, error);
        if error.kind == StorageErrorKind::Io {
            self.failed_entities.insert(key, (first_seq, save));
        }
        self.env.count_failure(error.kind);
        self.env.check_disk_space(self.paths.root());
        self.env.sink.complete(IoCompletion::EntitySaveFailed {
            key,
            request,
            error,
        });
    }

    fn write_next_poi(&mut self, key: ChunkKey) {
        let Some(PendingPoi {
            work,
            first_seq,
            request,
        }) = self.poi_writes.remove(&key)
        else {
            return;
        };
        let path = self.slot_path(poi::FOLDER, key);
        let outcome = catch_unwind(AssertUnwindSafe(|| self.write_poi(key, &work, &path)));
        saturating_dec(&self.env.me().writes);
        let error = match outcome {
            Ok(Ok(())) => return,
            Ok(Err(error)) => error,
            Err(payload) => self.slot_write_panicked("POI", key, &path, payload.as_ref()),
        };
        let error = self.settle_failure(key, poi::FOLDER, error);
        if error.kind == StorageErrorKind::Io {
            self.failed_poi.insert(key, (first_seq, work));
        }
        self.env.count_failure(error.kind);
        self.env.check_disk_space(self.paths.root());
        self.env.sink.complete(IoCompletion::PoiSaveFailed {
            key,
            request,
            error,
        });
    }

    /// After a panic while writing an entity or POI record: like [`Self::write_panicked`].
    fn slot_write_panicked(
        &mut self,
        what: &str,
        key: ChunkKey,
        path: &Path,
        payload: &(dyn std::any::Any + Send),
    ) -> StorageError {
        let job = format!("saving the {what} of chunk [{}, {}]", key.pos.x, key.pos.z);
        self.env.log_panic(&job, payload);
        self.cache.discard(path);
        StorageError::new(
            StorageErrorKind::Encode,
            format!("panic while saving: {}", panic_message(payload)),
        )
    }

    /// Writes (or, for an empty list, clears) a chunk's entity record, logging any failure.
    fn write_entities(
        &mut self,
        key: ChunkKey,
        save: &EntitySave,
        path: &Path,
    ) -> Result<(), StorageError> {
        const WHAT: &str = "entities";
        let pos = key.pos;
        if self.refused_entities.contains(&key) {
            return Err(slot_refused(
                WHAT,
                pos,
                "they could not be read this session",
            ));
        }
        if dimension_of(key.level).is_none() {
            return Err(slot_refused(
                WHAT,
                pos,
                &format!("level {} is not stored", key.level.0),
            ));
        }
        if let Err(e) = fault::check(self.env.fault(), FaultPoint::EntitySave(key)) {
            return Err(injected_slot_failure(WHAT, pos, path, &e));
        }
        if save.clears() {
            // One clear (ADR 0010): an empty slot, or a missing region, stays as it is.
            match self.cache.for_read(path) {
                Ok(None) => return Ok(()),
                Ok(Some(region)) if region.slot_state(pos) == SlotState::Empty => return Ok(()),
                Ok(Some(_)) => {}
                Err(e) => return Err(slot_io_failure(WHAT, pos, path, &e)),
            }
            let region = match self.cache.for_write(path) {
                Ok(region) => region,
                Err(e) => return Err(slot_io_failure(WHAT, pos, path, &e)),
            };
            return match region.clear(pos, now_secs()) {
                Ok(()) => Ok(()),
                Err(RegionError::ProtectedSlot { .. }) => Err(slot_refused(
                    WHAT,
                    pos,
                    "its region slot is protected and never overwritten",
                )),
                Err(e) => Err(slot_io_failure(WHAT, pos, path, &e)),
            };
        }
        let root = entities::encode(save, pos);
        self.write_root(WHAT, pos, &root, path)
    }

    /// Rewrites a chunk's POI record: the sections holding `changed` blocks are invalidated
    /// (D11) and the authoritative sections of `work` are stored `Valid:1b`. A record of an
    /// invalidation only that is missing, unreadable or refused is left alone; a save that
    /// cannot read or refuses its record fails instead of overwriting it.
    fn write_poi(
        &mut self,
        key: ChunkKey,
        work: &PoiWork,
        path: &Path,
    ) -> Result<(), StorageError> {
        const WHAT: &str = "POI";
        let pos = key.pos;
        // The points of a chunk that is not used are not those of the terrain shown instead.
        if dimension_of(key.level).is_none() || self.refused.contains(&key) {
            return Ok(());
        }
        if let Err(e) = fault::check(self.env.fault(), FaultPoint::PoiSave(key)) {
            return Err(injected_slot_failure(WHAT, pos, path, &e));
        }
        let saving = work.save.is_some();
        let region = match self.cache.for_read(path) {
            Ok(None) if !saving => return Ok(()),
            Ok(None) => {
                let mut root = Compound::new().with("DataVersion", gate::current_data_version());
                Self::store_poi_sections(&mut root, work);
                return self.write_root(WHAT, pos, &root, path);
            }
            Ok(Some(region)) => region,
            Err(e) => return Err(slot_io_failure(WHAT, pos, path, &e)),
        };
        let mut root = match read_root(region, pos) {
            RootRead::Missing if !saving => return Ok(()),
            RootRead::Missing => {
                let mut root = Compound::new().with("DataVersion", gate::current_data_version());
                Self::store_poi_sections(&mut root, work);
                return self.write_root(WHAT, pos, &root, path);
            }
            RootRead::Unreadable {
                reason, io: true, ..
            } => return Err(slot_io_failure(WHAT, pos, path, &reason)),
            RootRead::Unreadable {
                reason,
                region_found_it,
                ..
            } => {
                if region_found_it {
                    region.mark_corrupt(pos);
                }
                if saving {
                    return Err(slot_refused(
                        WHAT,
                        pos,
                        &format!("it is unreadable ({reason})"),
                    ));
                }
                warn!(
                    "The POI data of chunk [{}, {}] in {} is unreadable ({reason}); it is left \
                     as it is, so blocks Plank changed there are not invalidated",
                    pos.x,
                    pos.z,
                    path.display()
                );
                return Ok(());
            }
            RootRead::Root { root, .. } => root,
        };
        if let Gate::Refuse { found } = gate::gate(DataKind::Chunk, gate::data_version(&root)) {
            if saving {
                return Err(slot_refused(
                    WHAT,
                    pos,
                    &format!(
                        "it has DataVersion {}",
                        found.map_or_else(|| "none".to_owned(), |v| v.to_string())
                    ),
                ));
            }
            warn!(
                "The POI data of chunk [{}, {}] has DataVersion {}; it is left as it is",
                pos.x,
                pos.z,
                found.map_or_else(|| "none".to_owned(), |v| v.to_string())
            );
            return Ok(());
        }
        let mut changed = poi::invalidate(&mut root, pos, &work.changed);
        if work.save.is_some() {
            changed |= Self::store_poi_sections(&mut root, work);
        }
        if !changed {
            return Ok(());
        }
        self.write_root(WHAT, pos, &root, path)
    }

    /// Stores the work's authoritative sections in a POI record root; `true` when it changed.
    fn store_poi_sections(root: &mut Compound, work: &PoiWork) -> bool {
        let Some(save) = &work.save else {
            return false;
        };
        let sections: Vec<poi::StoredPoiSection> = save
            .sections
            .iter()
            .map(|section| poi::StoredPoiSection {
                y: section.y,
                valid: section.valid,
                records: section
                    .records
                    .iter()
                    .map(|record| poi::StoredPoiRecord {
                        pos: record.pos,
                        kind: record.kind.clone(),
                        free_tickets: record.free_tickets,
                    })
                    .collect(),
            })
            .collect();
        poi::store_sections(root, &sections)
    }

    /// Serialises, compresses and writes a record root into `path`'s slot of `pos`.
    fn write_root(
        &mut self,
        what: &str,
        pos: ChunkPos,
        root: &Compound,
        path: &Path,
    ) -> Result<(), StorageError> {
        let compression = self.compression;
        let bytes = plank_nbt::to_file_bytes("", root)
            .map_err(|e| EncodeError::from(e).to_string())
            .and_then(|raw| {
                self.compressor
                    .compress(compression, &raw)
                    .map_err(|e| format!("compression failed: {e}"))
            })
            .map_err(|e| slot_unencodable(what, pos, &e, StorageErrorKind::Encode))?;
        let region = match self.cache.for_write(path) {
            Ok(region) => region,
            Err(e) => return Err(slot_io_failure(what, pos, path, &e)),
        };
        match region.write(pos, compression, &bytes, now_secs()) {
            Ok(()) => Ok(()),
            Err(e @ RegionError::TooLarge { .. }) => Err(slot_unencodable(
                what,
                pos,
                &e.to_string(),
                StorageErrorKind::TooLarge,
            )),
            Err(RegionError::ProtectedSlot { .. }) => Err(slot_refused(
                what,
                pos,
                "its region slot is protected and never overwritten",
            )),
            Err(e) => Err(slot_io_failure(what, pos, path, &e)),
        }
    }

    /// Deletes the POI record of a chunk Plank just regenerated over a proto chunk (ADR 0010);
    /// failures are only logged: the record is a cache vanilla rebuilds when it is invalid.
    fn delete_poi(&mut self, key: ChunkKey) {
        let path = self.slot_path(poi::FOLDER, key);
        match self.cache.for_read(&path) {
            Ok(Some(region)) if region.slot_state(key.pos) == SlotState::Present => {}
            _ => return,
        }
        let cleared = self
            .cache
            .for_write(&path)
            .and_then(|region| region.clear(key.pos, now_secs()));
        if let Err(e) = cleared {
            warn!(
                "Failed to delete the POI data of regenerated chunk [{}, {}] in {}: {e}",
                key.pos.x,
                key.pos.z,
                path.display()
            );
        }
    }

    fn write_next_terrain(&mut self, key: ChunkKey) {
        let Some(Pending {
            save,
            first_seq,
            request,
        }) = self.writes.remove(&key)
        else {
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
                if save.intent == SaveIntent::ReplaceProto {
                    self.delete_poi(key);
                }
                self.store_generated_entities(key, &save);
                return;
            }
            Ok(Ok(Written::Skipped)) => return,
            Ok(Err(error)) => error,
            Err(payload) => self.write_panicked(key, &path, payload.as_ref()),
        };
        let error = self.settle_terrain_failure(key, save.intent, error);
        if error.kind == StorageErrorKind::Io {
            self.failed.insert(key, (first_seq, save));
        }
        self.env.count_failure(error.kind);
        self.env.check_disk_space(self.paths.root());
        self.env.sink.complete(IoCompletion::ChunkSaveFailed {
            key,
            request,
            error,
        });
    }

    /// A newly created chunk (a pregenerated `CreateIfAbsent` save, M12 layer 7) that still
    /// carries the entities its structures spawned: they are written as its entity record,
    /// in vanilla's entity chunk format, when the slot is free (no entity save is queued or
    /// failed, the slot was readable and it is empty on disk). A server that loads the chunk
    /// takes the entities into its own slot instead, so its saves never carry any.
    fn store_generated_entities(&mut self, key: ChunkKey, save: &ChunkSave) {
        let generated = save.chunk.generated_entities();
        if save.intent != SaveIntent::CreateIfAbsent
            || generated.is_empty()
            || self.entity_writes.contains_key(&key)
            || self.failed_entities.contains_key(&key)
            || self.refused_entities.contains(&key)
        {
            return;
        }
        let path = self.slot_path(entities::FOLDER, key);
        match self.cache.for_read(&path) {
            Ok(None) => {}
            Ok(Some(region)) if region.slot_state(key.pos) == SlotState::Empty => {}
            Ok(Some(_)) | Err(_) => return,
        }
        // Every created entity has a UUID (the generator leaves it to whoever stores it).
        let entities = EntitySave {
            entities: generated
                .iter()
                .cloned()
                .map(|mut entity| {
                    if !entity.contains_key("UUID") {
                        let (most, least) = uuid::Uuid::new_v4().as_u64_pair();
                        #[allow(clippy::cast_possible_truncation)] // the four ints of a UUID
                        let ints = vec![
                            (most >> 32) as i32,
                            most as i32,
                            (least >> 32) as i32,
                            least as i32,
                        ];
                        entity.insert("UUID", plank_nbt::Tag::IntArray(ints));
                    }
                    entity
                })
                .collect(),
            raw: None,
        };
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            self.write_entities(key, &entities, &path)
        }));
        match outcome {
            Ok(Ok(())) => {}
            // Held like a failed entity save, for the next flush or the shutdown.
            Ok(Err(error)) if error.kind == StorageErrorKind::Io => {
                self.seq += 1;
                self.failed_entities.insert(key, (self.seq, entities));
            }
            Ok(Err(error)) => self.env.count_failure(error.kind),
            Err(payload) => {
                let error = self.slot_write_panicked("entities", key, &path, payload.as_ref());
                self.env.count_failure(error.kind);
            }
        }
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
        let bytes = match encode_record(save, self.compression, &mut self.compressor, &ctx) {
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
                let reason = e.to_string();
                if self.too_large.insert(key) {
                    error!(
                        "Chunk [{}, {}] cannot be saved ({reason}). It is tried once more when it \
                         unloads or the server stops",
                        pos.x, pos.z
                    );
                } else {
                    debug!("Chunk [{}, {}] is still too large: {reason}", pos.x, pos.z);
                }
                Err(StorageError::new(
                    StorageErrorKind::TooLarge,
                    format!("chunk [{}, {}] cannot be saved: {reason}", pos.x, pos.z),
                ))
            }
            Err(RegionError::ProtectedSlot { .. }) => Err(refused(
                pos,
                "its region slot is protected and never overwritten",
            )),
            Err(e) => Err(io_failure(pos, path, &e)),
        }
    }

    /// [`Self::settle_failure`] of a chunk. A create-if-absent save never replaces a stored
    /// chunk, so its failure leaves what is there.
    fn settle_terrain_failure(
        &mut self,
        key: ChunkKey,
        intent: SaveIntent,
        error: StorageError,
    ) -> StorageError {
        if intent == SaveIntent::CreateIfAbsent {
            return error;
        }
        self.settle_failure(key, TERRAIN, error)
    }

    /// What a failed save of the record in `folder` ends as. One that failed for good puts the
    /// older copy aside, so that a later load never brings it back. When that fails, the save
    /// is to be held (`Io`): loads are then answered from it.
    fn settle_failure(
        &mut self,
        key: ChunkKey,
        folder: &'static str,
        error: StorageError,
    ) -> StorageError {
        if !matches!(
            error.kind,
            StorageErrorKind::Encode | StorageErrorKind::TooLarge
        ) {
            return error;
        }
        let pos = key.pos;
        let why = match catch_unwind(AssertUnwindSafe(|| self.set_aside(key, folder))) {
            Ok(Ok(())) => return error,
            Ok(Err(e)) => e.to_string(),
            Err(payload) => {
                let job = format!("putting the older copy of chunk {pos} aside");
                self.env.log_panic(&job, payload.as_ref());
                for folder in [TERRAIN, poi::FOLDER, entities::FOLDER] {
                    let path = self.slot_path(folder, key);
                    self.cache.discard(&path);
                }
                format!("panic: {}", panic_message(payload.as_ref()))
            }
        };
        error!(
            "The older copy of chunk [{}, {}] ({folder}) could not be put aside ({why}); the save \
             is kept in memory and tried again",
            pos.x, pos.z
        );
        StorageError::new(
            StorageErrorKind::Io,
            format!(
                "{}; its older copy could not be put aside: {why}",
                error.message
            ),
        )
    }

    /// Copies the stored record of `key` in `folder` to the same place under
    /// [`WorldPaths::set_aside_dir`] (one copy per place, a newer one replaces it) and clears
    /// its slot. With the terrain go its points of interest, and a copy of its entities: their
    /// stored record also stays in use, as the game saves it before the terrain (a newer one may
    /// still wait in the queue and follows).
    ///
    /// Everything is copied and synced before the first slot is cleared, and the terrain is
    /// cleared first, so a stop between two steps leaves the world as it was or without the
    /// older copy. A record that cannot be read, or whose slot is protected, stays: the first
    /// is never served, the second never written.
    fn set_aside(&mut self, key: ChunkKey, folder: &'static str) -> Result<(), RegionError> {
        let pos = key.pos;
        let parts: &[(&str, bool)] = if folder == TERRAIN {
            &[
                (TERRAIN, true),
                (poi::FOLDER, true),
                (entities::FOLDER, false),
            ]
        } else {
            &[(folder, true)]
        };
        fault::check(self.env.fault(), FaultPoint::SetAside(key))?;
        let mut copied = Vec::new();
        for &(part, clear) in parts {
            let path = self.slot_path(part, key);
            let Some(region) = self.cache.for_read(&path)? else {
                continue;
            };
            if region.slot_state(pos) != SlotState::Present {
                continue;
            }
            let record = match region.read(pos) {
                Ok(record) => record,
                Err(e @ RegionError::Io(_)) => return Err(e),
                Err(_) => None,
            };
            let Some((compression, record)) =
                record.and_then(|record| Some((record.compression()?, record)))
            else {
                continue;
            };
            let to = self
                .paths
                .set_aside_dir(key.level)
                .join(part)
                .join(region_file_name(pos));
            let mut aside = RegionFile::open(&to, OpenMode::ReadWrite)?.ok_or_else(|| {
                RegionError::Io(io::Error::other(format!(
                    "{} could not be created",
                    to.display()
                )))
            })?;
            aside.write(pos, compression, &record.bytes, now_secs())?;
            aside.close()?;
            copied.push((path, to, clear));
        }
        if copied.is_empty() {
            return Ok(());
        }
        fault::check(self.env.fault(), FaultPoint::ClearSetAside(key))?;
        for (path, to, clear) in copied {
            if clear {
                let region = self.cache.for_write(&path)?;
                region.clear(pos, now_secs())?;
                region.sync()?;
            }
            error!(
                "The older copy of chunk [{}, {}] in {} was {} {}, because the chunk could not be \
                 saved",
                pos.x,
                pos.z,
                path.display(),
                if clear { "moved to" } else { "also copied to" },
                to.display()
            );
        }
        if folder == TERRAIN {
            self.not_full.remove(&key);
        }
        Ok(())
    }

    /// How many failed writes are kept for another try.
    fn held(&self) -> usize {
        self.failed.len() + self.failed_entities.len() + self.failed_poi.len()
    }

    /// Tries each held write once more, oldest first. One that fails with an I/O error again
    /// stays held; the number of those given up for good is returned.
    fn retry_held(&mut self) -> u64 {
        let mut given_up = Vec::new();
        let mut failed: Vec<(ChunkKey, (u64, ChunkSave))> = self.failed.drain().collect();
        failed.sort_by_key(|(_, (seq, _))| *seq);
        for (key, (seq, save)) in failed {
            let path = self.region_path(key);
            match catch_unwind(AssertUnwindSafe(|| self.write(key, &save, &path))) {
                Ok(Ok(Written::Stored)) => {
                    self.env
                        .counters
                        .chunks_written
                        .fetch_add(1, Ordering::SeqCst);
                    self.store_generated_entities(key, &save);
                }
                Ok(Ok(Written::Skipped)) => {}
                failed => {
                    let error = match failed {
                        Err(payload) => self.write_panicked(key, &path, payload.as_ref()),
                        Ok(Err(error)) => error,
                        Ok(Ok(_)) => continue,
                    };
                    let error = self.settle_terrain_failure(key, save.intent, error);
                    if error.kind == StorageErrorKind::Io {
                        self.failed.insert(key, (seq, save));
                    } else {
                        given_up.push(error.kind);
                    }
                }
            }
        }
        let mut failed: Vec<(ChunkKey, (u64, EntitySave))> = self.failed_entities.drain().collect();
        failed.sort_by_key(|(_, (seq, _))| *seq);
        for (key, (seq, save)) in failed {
            let path = self.slot_path(entities::FOLDER, key);
            match catch_unwind(AssertUnwindSafe(|| self.write_entities(key, &save, &path))) {
                Ok(Ok(())) => {}
                failed => {
                    let error = match failed {
                        Err(payload) => {
                            self.slot_write_panicked("entities", key, &path, payload.as_ref())
                        }
                        Ok(Err(error)) => error,
                        Ok(Ok(())) => continue,
                    };
                    let error = self.settle_failure(key, entities::FOLDER, error);
                    if error.kind == StorageErrorKind::Io {
                        self.failed_entities.insert(key, (seq, save));
                    } else {
                        given_up.push(error.kind);
                    }
                }
            }
        }
        let mut failed: Vec<(ChunkKey, (u64, PoiWork))> = self.failed_poi.drain().collect();
        failed.sort_by_key(|(_, (seq, _))| *seq);
        for (key, (seq, work)) in failed {
            let path = self.slot_path(poi::FOLDER, key);
            match catch_unwind(AssertUnwindSafe(|| self.write_poi(key, &work, &path))) {
                Ok(Ok(())) => {}
                failed => {
                    let error = match failed {
                        Err(payload) => {
                            self.slot_write_panicked("POI", key, &path, payload.as_ref())
                        }
                        Ok(Err(error)) => error,
                        Ok(Ok(())) => continue,
                    };
                    let error = self.settle_failure(key, poi::FOLDER, error);
                    if error.kind == StorageErrorKind::Io {
                        self.failed_poi.insert(key, (seq, work));
                    } else {
                        given_up.push(error.kind);
                    }
                }
            }
        }
        for kind in &given_up {
            self.env.count_failure(*kind);
        }
        u64::try_from(given_up.len()).unwrap_or(u64::MAX)
    }

    /// The end of a shutdown: retries each failed write once, closes (pads, syncs) the
    /// regions and releases every barrier.
    fn finish_shutdown(&mut self) {
        let given_up = self.retry_held();
        let held = u64::try_from(self.held()).unwrap_or(u64::MAX);
        self.env
            .counters
            .failures
            .fetch_add(given_up.saturating_add(held), Ordering::SeqCst);
        self.failed.clear();
        self.failed_entities.clear();
        self.failed_poi.clear();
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
        self.env
            .die(self.failed.len() + self.failed_entities.len() + self.failed_poi.len());
        self.failed.clear();
        self.failed_entities.clear();
        self.failed_poi.clear();
        for (key, reply) in self.reads.drain(..) {
            if reply.is_none() {
                self.env.sink.complete(stopped_load(key));
            }
        }
        for (_, barrier) in self.barriers.drain(..) {
            barrier.arrive();
        }
        let sink = Arc::clone(&self.env.sink);
        drain_dead(rx, |job| match job {
            ChunkJob::Load(key) => sink.complete(stopped_load(key)),
            ChunkJob::Flush(barrier) => barrier.arrive(),
            ChunkJob::LoadBlocking(..)
            | ChunkJob::Save(..)
            | ChunkJob::SaveEntities(..)
            | ChunkJob::InvalidatePoi(..)
            | ChunkJob::SavePoi(..)
            | ChunkJob::Shutdown
            | ChunkJob::Die => {}
        });
    }

    fn region_path(&self, key: ChunkKey) -> PathBuf {
        self.paths
            .region_dir(key.level)
            .join(region_file_name(key.pos))
    }

    /// The region file of `key` in the level's `folder` (`entities` or `poi`).
    fn slot_path(&self, folder: &str, key: ChunkKey) -> PathBuf {
        self.paths
            .dimension_dir(key.level)
            .join(folder)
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

/// Reads, decompresses and parses the NBT root of the record at `pos` (R3's rules, shared by
/// the entity and POI slots).
fn read_root(region: &mut RegionFile, pos: ChunkPos) -> RootRead {
    let protected = region.slot_state(pos) == SlotState::Protected;
    let record = match region.read(pos) {
        Ok(None) => return RootRead::Missing,
        Ok(Some(record)) => record,
        Err(e @ RegionError::Io(_)) => {
            return RootRead::Unreadable {
                reason: io_reason(&e),
                region_found_it: false,
                io: true,
            };
        }
        Err(e) => {
            return RootRead::Unreadable {
                reason: e.to_string(),
                region_found_it: true,
                io: false,
            };
        }
    };
    let (bytes, error) = record.decompress_prefix(WORLD_RECORD_BYTES);
    let damaged = |reason: String| RootRead::Unreadable {
        reason,
        region_found_it: false,
        io: false,
    };
    match plank_nbt::from_world_file_prefix(&bytes) {
        Ok((_, root, _)) => RootRead::Root { root, protected },
        Err(parse) => damaged(match error {
            Some(e) => format!("invalid NBT ({parse}) after a decompression error: {e}"),
            None => format!("invalid NBT: {parse}"),
        }),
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
    let (bytes, error) = record.decompress_prefix(WORLD_RECORD_BYTES);
    let root = match plank_nbt::from_world_file_prefix(&bytes) {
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
    compressor: &mut RegionCompressor,
    ctx: &CodecContext<'_>,
) -> Result<Vec<u8>, EncodeError> {
    let root = codec::encode_chunk(&save.chunk, save.game_time, ctx)?;
    let raw = plank_nbt::to_file_bytes("", &root)?;
    compressor
        .compress(compression, &raw)
        .map_err(|e| EncodeError::Invalid(format!("compression failed: {e}")))
}

/// Why the POI record of a [`ChunkLoadResult::PendingUpgrade`] chunk is not used.
const PENDING_UPGRADE: &str = "the upgrade of its chunk is not finished";

/// Logs a load that found unusable data (the codec does not log, amendment 11).
fn log_unusable(key: ChunkKey, path: &Path, result: &ChunkLoadResult) {
    match result {
        ChunkLoadResult::Refused { data_version } => error!(
            "Chunk [{}, {}] has DataVersion {} (supported {min}-{max}); \
             kept on disk untouched and served from the generator until restart; its entities stay on disk too and are not shown",
            key.pos.x,
            key.pos.z,
            data_version.map_or_else(|| "none".to_owned(), |v| v.to_string()),
            min = gate::supported_range(DataKind::Chunk).0,
            max = gate::supported_range(DataKind::Chunk).1
        ),
        ChunkLoadResult::PendingUpgrade(step) => error!(
            "Chunk [{}, {}] in {} {}; the chunk, its POI data and its entities are kept on \
             disk untouched, and generated terrain that is not saved is shown instead. {}",
            key.pos.x,
            key.pos.z,
            path.display(),
            match step {
                PendingUpgrade::BelowZeroRetrogen =>
                    "waits for the below-zero retrogen of its upgrade from 1.17, which Plank does not run",
                PendingUpgrade::UpgradeData =>
                    "is from before 1.13 and waits for the rest of its generation (UpgradeData), which Plank does not run",
                PendingUpgrade::Retrogen =>
                    "waits for the 26.4 biome step of its retrogen record, which Plank does not run yet",
                PendingUpgrade::NoiseBiomes =>
                    "still holds 64 noise biomes per section in the 26.4 form, so the 26.4 biomes step has not run",
            },
            match step {
                PendingUpgrade::BelowZeroRetrogen | PendingUpgrade::UpgradeData =>
                    "Load the chunk once with vanilla or Paper 26.3 to finish the upgrade",
                PendingUpgrade::Retrogen | PendingUpgrade::NoiseBiomes =>
                    "Open the world with vanilla 26.4 to finish it (26.3 refuses this world)",
            }
        ),
        ChunkLoadResult::Corrupt { reason } => log_corrupt(key, path, reason),
        ChunkLoadResult::Loaded(_) | ChunkLoadResult::Missing | ChunkLoadResult::NotFull(_) => {}
    }
}

fn log_corrupt(key: ChunkKey, path: &Path, reason: &str) {
    error!(
        "Failed to read chunk [{}, {}] from {}: {reason}; kept on disk untouched and not saved \
         this session; its entities stay on disk too and are not shown",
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

fn log_corrupt_entities(key: ChunkKey, path: &Path, reason: &str) {
    error!(
        "Failed to read the entities of chunk [{}, {}] from {}: {reason}; kept on disk untouched \
         and not saved this session",
        key.pos.x,
        key.pos.z,
        path.display()
    );
}

fn slot_refused(what: &str, pos: ChunkPos, why: &str) -> StorageError {
    error!(
        "Refusing to overwrite the {what} of chunk [{}, {}]: {why}",
        pos.x, pos.z
    );
    StorageError::new(
        StorageErrorKind::Refused,
        format!(
            "the {what} of chunk [{}, {}] were not saved: {why}",
            pos.x, pos.z
        ),
    )
}

fn slot_unencodable(
    what: &str,
    pos: ChunkPos,
    reason: &str,
    kind: StorageErrorKind,
) -> StorageError {
    error!(
        "The {what} of chunk [{}, {}] cannot be saved ({reason})",
        pos.x, pos.z
    );
    StorageError::new(
        kind,
        format!(
            "the {what} of chunk [{}, {}] cannot be saved: {reason}",
            pos.x, pos.z
        ),
    )
}

/// The failure of an injected error at a save of a record: too large, or I/O.
fn injected_slot_failure(
    what: &str,
    pos: ChunkPos,
    path: &Path,
    error: &io::Error,
) -> StorageError {
    if error.kind() == io::ErrorKind::FileTooLarge {
        let reason = error.to_string();
        return slot_unencodable(what, pos, &reason, StorageErrorKind::TooLarge);
    }
    slot_io_failure(what, pos, path, error)
}

fn slot_io_failure(
    what: &str,
    pos: ChunkPos,
    path: &Path,
    error: &dyn std::fmt::Display,
) -> StorageError {
    error!(
        "Failed to save the {what} of chunk [{}, {}] to {}: {error}",
        pos.x,
        pos.z,
        path.display()
    );
    StorageError::new(
        StorageErrorKind::Io,
        format!(
            "failed to save the {what} of chunk [{}, {}] to {}: {error}",
            pos.x,
            pos.z,
            path.display()
        ),
    )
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
        "Chunk [{}, {}] cannot be saved ({reason}). It is tried once more when it unloads or the \
         server stops",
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
