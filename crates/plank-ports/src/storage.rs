//! The world storage ports: the application hands chunk, player and level I/O to a storage
//! adapter and gets the results back as completions between ticks.
//!
//! The game thread must never block on disk, so every [`WorldStorage`] call is a non-blocking
//! hand-off (except [`WorldStorage::shutdown`]) and results arrive through the driving port
//! [`IoCompletionSink`]. The application implements the sink by pushing the completion into the
//! game loop's inbox, so completions are handled between ticks in arrival order, like any other
//! message.
//!
//! A chunk has three slots on disk, all keyed by [`ChunkKey`]: its terrain (`region/`), its
//! entities (`entities/`, [`crate::EntitySave`]) and its points of interest (`poi/`, loaded,
//! saved and invalidated: [`PoiSave`], [`PoiInvalidation`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, ProtoCarry};
use uuid::Uuid;

use crate::{
    EntityLoadResult, EntitySave, LevelSave, MapsSave, PlayerLoadResult, PlayerSave, SideFiles,
};

/// Identifies a level (dimension) of the world.
///
/// Levels are numbered in vanilla's level stem registration order (overworld, nether, end),
/// so ordering by id is the order vanilla creates and ticks its levels. Other ids name no
/// vanilla level: storage never maps them onto a vanilla or Paper folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct LevelId(pub u16);

impl LevelId {
    /// The overworld (`minecraft:overworld`).
    pub const OVERWORLD: Self = Self(0);
    /// The nether (`minecraft:the_nether`).
    pub const NETHER: Self = Self(1);
    /// The end (`minecraft:the_end`).
    pub const END: Self = Self(2);
    /// The vanilla levels in registration order.
    pub const VANILLA: [Self; 3] = [Self::OVERWORLD, Self::NETHER, Self::END];

    /// The level's identifier (its level stem and dimension key), e.g. `minecraft:the_nether`;
    /// `None` for an id that names no vanilla level.
    pub const fn name(self) -> Option<&'static str> {
        match self.0 {
            0 => Some("minecraft:overworld"),
            1 => Some("minecraft:the_nether"),
            2 => Some("minecraft:the_end"),
            _ => None,
        }
    }

    /// The vanilla level named `name` (a full `namespace:path` identifier, or a bare path in
    /// the `minecraft` namespace, as vanilla's identifier codec reads it).
    pub fn from_name(name: &str) -> Option<Self> {
        let full = name.strip_prefix("minecraft:").unwrap_or(name);
        match full {
            "overworld" => Some(Self::OVERWORLD),
            "the_nether" => Some(Self::NETHER),
            "the_end" => Some(Self::END),
            _ => None,
        }
    }
}

/// A chunk of a level: the unit of chunk storage, ordering and coalescing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkKey {
    /// The level the chunk belongs to.
    pub level: LevelId,
    /// The chunk position.
    pub pos: ChunkPos,
}

impl ChunkKey {
    /// The key of `pos` in `level`.
    pub const fn new(level: LevelId, pos: ChunkPos) -> Self {
        Self { level, pos }
    }

    /// The key of `pos` in the overworld.
    pub const fn overworld(pos: ChunkPos) -> Self {
        Self::new(LevelId::OVERWORLD, pos)
    }
}

/// What a chunk save may overwrite on disk (R25, R82).
///
/// Plank never overwrites data it could not read, and a chunk it generated over a stored but
/// unfinished (proto) chunk may replace only that proto. The order matters: when saves of one
/// chunk are coalesced, the merged save keeps the larger intent, so a later, weaker save can
/// never lose a permission an earlier save had.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SaveIntent {
    /// Write only into an empty slot (pregeneration): an existing record, of any kind, wins.
    CreateIfAbsent,
    /// Write a FULL chunk over an empty slot or a FULL record (the normal case).
    Update,
    /// Replace a stored proto chunk with a FULL chunk that adopted its carry (R19, R78).
    ReplaceProto,
}

/// A chunk handed to storage.
///
/// The chunk is boxed so that moving a save (unload moves the chunk itself; autosave moves a
/// copy-on-write clone) is cheap.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkSave {
    /// The chunk content to store.
    pub chunk: Box<Chunk>,
    /// The game time written as the chunk's `LastUpdate`.
    pub game_time: i64,
    /// What the save may overwrite.
    pub intent: SaveIntent,
}

/// What is still to do for a [`ChunkLoadResult::PendingUpgrade`] chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PendingUpgrade {
    /// The terrain below zero of a chunk from 1.17 (`below_zero_retrogen`).
    BelowZeroRetrogen,
    /// The light and the rest of the generation of a chunk from before 1.13 (`UpgradeData`
    /// without a retrogen: the nether and the end).
    UpgradeData,
    /// The 26.4 `retrogen` record: the 26.4 biome step.
    Retrogen,
    /// A 26.4 section stored with the 64 noise biomes of a pre-26.4 save: the 26.4 biomes
    /// step that turns them into one biome per block still has to run (it reads the
    /// neighbouring chunks).
    NoiseBiomes,
}

/// The outcome of loading one chunk.
#[derive(Debug, Clone, PartialEq)]
pub enum ChunkLoadResult {
    /// A FULL chunk; it is not unsaved (`Chunk::is_unsaved` is `false`).
    Loaded(Box<Chunk>),
    /// Nothing is stored for the chunk.
    Missing,
    /// A stored chunk that never finished generating (a proto chunk), with what its
    /// replacement must adopt.
    NotFull(Box<ProtoCarry>),
    /// A stored chunk with real content whose upgrade from an old version only vanilla or Paper
    /// can finish. The chunk, its POI record and its entities are never overwritten.
    PendingUpgrade(PendingUpgrade),
    /// The chunk was saved by a version Plank does not read (its `DataVersion`, if any). It is
    /// never overwritten.
    Refused {
        /// The stored `DataVersion`, `None` when absent.
        data_version: Option<i32>,
    },
    /// The chunk is stored but unreadable: damaged data, or an I/O error while reading it
    /// (reported as `"I/O: ..."`). It is never overwritten either: an I/O error is not
    /// absence.
    Corrupt {
        /// Why the chunk could not be read.
        reason: String,
    },
}

/// Blocks Plank changed in one chunk, for its points of interest (`poi/`, ADR 0010, M7 D11).
///
/// Storage rewrites every section of the chunk's POI record that holds one of the positions
/// with `Valid:0b`, keeping the records at positions that did not change and dropping the ones
/// that did, so vanilla and Paper rebuild the section from its blocks the next time the chunk
/// becomes FULL. Sections without a stored POI entry need nothing (vanilla builds them from
/// the palette), and a chunk without a POI record is left alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PoiInvalidation {
    /// Absolute positions of the changed blocks; positions outside the chunk are ignored.
    pub changed: Vec<BlockPos>,
}

/// One POI record the game hands to storage (M11e PO).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PoiRecordSave {
    /// The block position.
    pub pos: BlockPos,
    /// The `minecraft:point_of_interest_type` registry id, e.g. `minecraft:home`.
    pub kind: String,
    /// The tickets still free.
    pub free_tickets: i32,
}

/// One POI section the game hands to storage: authoritative for its section Y.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PoiSectionSave {
    /// The section Y.
    pub y: i32,
    /// Whether the records match the section's blocks (`Valid`).
    pub valid: bool,
    /// The records.
    pub records: Vec<PoiRecordSave>,
}

/// The POI sections of one chunk to store (M11e PO): every listed section replaces the stored
/// one; sections not listed are left as they are.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct PoiSave {
    /// The sections, each authoritative for its Y.
    pub sections: Vec<PoiSectionSave>,
}

/// What loading a chunk's POI record found (M11e PO).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PoiLoadResult {
    /// The stored sections (empty when the record holds none).
    Loaded(Vec<PoiSectionSave>),
    /// Nothing is stored for the chunk.
    Missing,
    /// The record was saved by a version Plank does not read (its `DataVersion`, if any).
    Refused {
        /// The stored `DataVersion`, `None` when absent.
        data_version: Option<i32>,
    },
    /// The record is stored but unreadable: damaged data or an I/O error.
    Corrupt {
        /// Why it could not be read.
        reason: String,
    },
}

/// The kind of a storage failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StorageErrorKind {
    /// An I/O error. The write may succeed later; storage keeps the data and retries once at
    /// shutdown.
    Io,
    /// The data could not be encoded (for example a string longer than NBT allows).
    Encode,
    /// The encoded data is too large to store.
    TooLarge,
    /// Storage refused to overwrite data it could not read, or a slot it protects.
    Refused,
    /// Storage was shut down, or its worker stopped, before the request ran.
    Shutdown,
}

impl StorageErrorKind {
    /// Whether retrying the same data can never succeed: `Encode`, `TooLarge` and `Refused`.
    /// Storage reports such failures and does not keep the data; after the first two it also
    /// puts the older record aside, so that no load brings it back. When it cannot, it reports
    /// `Io` and keeps the data. A player's save is kept after any failure.
    pub const fn is_permanent(self) -> bool {
        matches!(self, Self::Encode | Self::TooLarge | Self::Refused)
    }
}

/// A storage failure, already logged by the storage adapter with its details.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct StorageError {
    /// What kind of failure it is.
    pub kind: StorageErrorKind,
    /// A human-readable description (it names the file when there is one).
    pub message: String,
}

impl StorageError {
    /// A storage error of `kind`.
    pub fn new(kind: StorageErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// The result of a storage request, delivered through [`IoCompletionSink`].
#[derive(Debug, Clone, PartialEq)]
pub enum IoCompletion {
    /// The result of [`WorldStorage::load_chunk`]; exactly one per call.
    ChunkLoaded {
        /// The requested chunk.
        key: ChunkKey,
        /// What was found.
        result: ChunkLoadResult,
        /// The chunk's entity slot, read in the same job as the terrain (D27), whatever the
        /// terrain result.
        entities: EntityLoadResult,
        /// The chunk's POI record, read in the same job too, so nobody sees the terrain
        /// without the stored tickets. A record that cannot be read does not change `result`.
        poi: PoiLoadResult,
    },
    /// A chunk made by a worker thread ([`ChunkGenerator::offload`]); exactly one per
    /// submitted generation, unless the request was cancelled. `chunk` is `None` when the
    /// generator failed (the failure was logged).
    ///
    /// [`ChunkGenerator::offload`]: crate::ChunkGenerator::offload
    ChunkGenerated {
        /// The generated chunk's position.
        key: ChunkKey,
        /// Identifies the request this result belongs to, so a late result of an earlier
        /// request for the same position is not taken for a newer one.
        request: u64,
        /// The chunk.
        chunk: Option<Box<Chunk>>,
    },
    /// A stored chunk's 26.4 biomes step made by a worker thread; exactly one per submitted
    /// step, unless the request was cancelled. `values` is `None` when the generator has no
    /// 26.4 biomes step.
    RetrogenUpscaled {
        /// The chunk whose step ran.
        key: ChunkKey,
        /// Identifies the request this result belongs to, like [`IoCompletion::ChunkGenerated`].
        request: u64,
        /// The 4096 block biomes of every section, bottom first; `None` without a step.
        values: Option<Vec<Vec<u32>>>,
    },
    /// A chunk save failed. Successful saves complete nothing.
    ChunkSaveFailed {
        /// The chunk whose save failed.
        key: ChunkKey,
        /// Identifies the save request that failed, so a failure of an earlier holder at the
        /// same position is not taken for a newer one.
        request: u64,
        /// Why.
        error: StorageError,
    },
    /// An entity chunk save failed. Successful saves complete nothing.
    EntitySaveFailed {
        /// The chunk whose entities were not saved.
        key: ChunkKey,
        /// Identifies the save request that failed, like
        /// [`IoCompletion::ChunkSaveFailed::request`].
        request: u64,
        /// Why.
        error: StorageError,
    },
    /// A POI write could not be written. Successful ones complete nothing.
    PoiSaveFailed {
        /// The chunk whose POI record was not rewritten.
        key: ChunkKey,
        /// Identifies the save request that failed, like
        /// [`IoCompletion::ChunkSaveFailed::request`].
        request: u64,
        /// Why.
        error: StorageError,
    },
    /// The result of [`WorldStorage::load_player`]; exactly one per call.
    PlayerLoaded {
        /// The requested player.
        uuid: Uuid,
        /// What was found.
        result: PlayerLoadResult,
        /// Wall-clock time of the load in milliseconds since the Unix epoch: the player's
        /// login time (`Paper.LastLogin`).
        at_ms: i64,
    },
    /// A player save failed. Successful saves complete nothing.
    PlayerSaveFailed {
        /// The player whose save failed.
        uuid: Uuid,
        /// Why.
        error: StorageError,
    },
    /// A level save failed. Successful saves complete nothing. It carries no request number:
    /// the application keeps no per-save level state that a late failure could poison (the
    /// next save writes the current state again); the adapter logs it.
    LevelSaveFailed {
        /// Why.
        error: StorageError,
    },
    /// Every write accepted before [`WorldStorage::flush`] with this token is written (or has
    /// failed) and synced.
    Flushed {
        /// The token passed to `flush`.
        token: u64,
    },
    /// An admin list save ([`AdminListStore::save`](crate::AdminListStore::save)) failed.
    /// Successful saves complete nothing.
    AdminListSaveFailed {
        /// The list whose save failed.
        kind: crate::AdminListKind,
        /// Why.
        error: StorageError,
    },
    /// A profile lookup for a pending `/fetchprofile` finished (the lookup ran on the
    /// worker that produced this completion, never on the game thread); `token` is the
    /// pending command's token, `result` the profile found, when there is one.
    ProfileFetched {
        /// The pending command's token.
        token: u64,
        /// The profile found.
        result: Option<crate::ResolvedProfile>,
    },
}

/// Receives storage completions (the driving side of the storage port).
///
/// Storage calls it from its own threads, or synchronously from inside a [`WorldStorage`] call
/// (for example when a worker is dead). It must never block and must never call back into the
/// storage.
pub trait IoCompletionSink: Send + Sync {
    /// Delivers one completion.
    fn complete(&self, completion: IoCompletion);
}

/// How much work storage has queued; the application uses it for backpressure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct StorageBacklog {
    /// Chunk loads not yet completed.
    pub chunk_reads: usize,
    /// Writes (chunks, players, level) not yet executed; coalesced saves count once.
    pub writes: usize,
    /// Storage workers that stopped unexpectedly. Non-zero means writes are being lost.
    pub dead_workers: usize,
}

/// What [`WorldStorage::shutdown`] did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ShutdownReport {
    /// Chunk records written during the session.
    pub chunks_written: u64,
    /// Player files written during the session.
    pub players_written: u64,
    /// Level saves written during the session.
    pub level_writes: u64,
    /// Writes that still failed after the retry at shutdown.
    pub failures: u64,
    /// Writes lost because a worker stopped unexpectedly.
    pub lost_writes: u64,
}

/// A request to load a player's saved data.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PlayerLoadRequest {
    /// The player's UUID.
    pub uuid: Uuid,
    /// The player's name; in online mode it derives the offline UUID of a file saved while
    /// the server was offline (Paper's fallback, R60).
    pub name: String,
    /// Whether the server runs in online mode.
    pub online_mode: bool,
}

/// Stores the world: chunks, player data and level data (a driven port).
///
/// # Contract
///
/// * Every call is a non-blocking hand-off, except `shutdown`. After `shutdown` returns, calls
///   are ignored and complete nothing.
/// * `load_chunk`: exactly one [`IoCompletion::ChunkLoaded`] follows. It may be delivered
///   synchronously from inside the call when the storage worker is dead
///   (`Corrupt { reason: "storage worker stopped" }`).
/// * Read-your-writes per [`ChunkKey`]: a load observes the latest accepted save, including a
///   save whose write failed with [`StorageErrorKind::Io`] (kept until close). Permanent
///   failures (`Encode`, `TooLarge`, `Refused`) are reported, not kept.
/// * Coalescing per `ChunkKey`: the latest content wins and the intent becomes
///   `max(old, new)`; a [`SaveIntent::CreateIfAbsent`] never replaces a pending or failed
///   `Update` or `ReplaceProto`. Once a `ReplaceProto` is accepted, later saves of that key may
///   replace the proto until a FULL record is written.
/// * Per player UUID, requests run in submission order (FIFO), so a load after a save
///   observes it.
/// * Entity saves ([`WorldStorage::save_entities`]) follow the chunk rules on their own slot:
///   the latest save of a key wins, loads read their writes (an empty pending save loads as
///   `Missing`), `Io` failures are kept until close, and a slot loaded as `Refused` or
///   `Corrupt` is never written (`Refused`).
/// * POI invalidations of one key accumulate until written. POI saves of one key coalesce per
///   section (the latest section wins) and merge into the stored document, which keeps its
///   unknown data; POI loads read the sections saved before them.
pub trait WorldStorage: Send + Sync {
    /// Loads a chunk, its entities and its POI record; completes with
    /// [`IoCompletion::ChunkLoaded`].
    fn load_chunk(&self, key: ChunkKey);

    /// Loads a chunk, its entities and its POI record on the calling thread, the
    /// synchronous counterpart of [`WorldStorage::load_chunk`] (vanilla's
    /// `ServerChunkCache.getChunk` blocking read, used where a command must read
    /// the terrain of a chunk that is not loaded yet). The answer is the same one
    /// the asynchronous load would complete with, including every queued save
    /// ahead of it (read-your-writes). The default answers `Missing` for all
    /// three parts: a storage that cannot answer synchronously is read as
    /// holding nothing, so the caller generates the chunk instead.
    fn load_chunk_blocking(
        &self,
        key: ChunkKey,
    ) -> (ChunkLoadResult, EntityLoadResult, PoiLoadResult) {
        let _ = key;
        (
            ChunkLoadResult::Missing,
            EntityLoadResult::Missing,
            PoiLoadResult::Missing,
        )
    }

    /// Saves a chunk and returns the request's number; completes only on failure
    /// ([`IoCompletion::ChunkSaveFailed`]), which carries that number.
    fn save_chunk(&self, key: ChunkKey, save: ChunkSave) -> u64;

    /// Saves a chunk's entities (an empty list clears the slot) and returns the request's
    /// number; completes only on failure ([`IoCompletion::EntitySaveFailed`]), which
    /// carries that number.
    fn save_entities(&self, key: ChunkKey, save: EntitySave) -> u64;

    /// Marks the POI sections holding `changed` blocks for a rebuild and returns the request's
    /// number; completes only on failure ([`IoCompletion::PoiSaveFailed`]), which carries
    /// that number.
    fn invalidate_poi(&self, key: ChunkKey, changed: PoiInvalidation) -> u64;

    /// Stores sections of a chunk's POI record (each listed section is authoritative, merged
    /// into the stored document so unknown data survives) and returns the request's number;
    /// completes only on failure ([`IoCompletion::PoiSaveFailed`]), which carries that
    /// number.
    fn save_poi(&self, key: ChunkKey, save: PoiSave) -> u64;

    /// Loads a player's data; completes with [`IoCompletion::PlayerLoaded`].
    fn load_player(&self, request: PlayerLoadRequest);

    /// Saves a player's data; completes only on failure ([`IoCompletion::PlayerSaveFailed`]).
    fn save_player(&self, uuid: Uuid, save: PlayerSave);

    /// Saves the level data; completes only on failure ([`IoCompletion::LevelSaveFailed`]).
    fn save_level(&self, save: LevelSave);

    /// Saves changed map documents (and the map id counter) of a level. Storage without
    /// persistent maps ignores it.
    fn save_maps(&self, _save: MapsSave) {}

    /// Saves a structure template's file NBT under `id` (the world's `generated` folder),
    /// synchronously, as vanilla's template manager does. Whether it was written.
    fn save_structure_template(&self, _id: &str, _template: &plank_nbt::Compound) -> bool {
        false
    }

    /// Loads a structure template's file NBT from the world's `generated` folder.
    fn load_structure_template(&self, _id: &str) -> Option<plank_nbt::Compound> {
        None
    }

    /// The ids of the structure templates in the world's `generated` folder, sorted (the
    /// template manager's directory source, for `/place template` suggestions).
    fn list_structure_templates(&self) -> Vec<String> {
        Vec::new()
    }

    /// Completes with [`IoCompletion::Flushed`] once every write pending at submission is
    /// written (or failed) and synced to disk.
    fn flush(&self, token: u64);

    /// The current backlog.
    fn backlog(&self) -> StorageBacklog;

    /// How many writes have failed for good since the storage started: nothing holds them for
    /// another try. Two readings around a [`WorldStorage::flush`] count those in between.
    fn write_failures(&self) -> u64 {
        0
    }

    /// How many writes are not on disk although they were accepted, as of the last completed
    /// flush: failed ones the storage still holds after trying them once more, whenever they
    /// failed, and lost ones.
    fn held_writes(&self) -> u64 {
        0
    }

    /// Blocking and idempotent: drops pending reads, drains the writes, retries failed writes
    /// once, syncs what was written and releases the world. A second call returns a default
    /// report.
    fn shutdown(&self) -> ShutdownReport;
}

/// Storage that stores nothing: chunk loads find nothing, player loads find no data, saves are
/// accepted and discarded.
///
/// The server runs on it when no world is persisted (M2 behaviour: every start is a fresh
/// world). It completes requests synchronously from inside the calls.
pub struct NullStorage {
    sink: Arc<dyn IoCompletionSink>,
    shut_down: AtomicBool,
}

impl NullStorage {
    /// Null storage that reports to `sink`.
    pub fn new(sink: Arc<dyn IoCompletionSink>) -> Self {
        Self {
            sink,
            shut_down: AtomicBool::new(false),
        }
    }

    fn running(&self) -> bool {
        !self.shut_down.load(Ordering::Acquire)
    }
}

impl std::fmt::Debug for NullStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NullStorage")
            .field("shut_down", &self.shut_down)
            .finish_non_exhaustive()
    }
}

impl WorldStorage for NullStorage {
    fn load_chunk(&self, key: ChunkKey) {
        if self.running() {
            self.sink.complete(IoCompletion::ChunkLoaded {
                key,
                result: ChunkLoadResult::Missing,
                entities: EntityLoadResult::Missing,
                poi: PoiLoadResult::Missing,
            });
        }
    }

    fn save_chunk(&self, _key: ChunkKey, _save: ChunkSave) -> u64 {
        0
    }

    fn save_entities(&self, _key: ChunkKey, _save: EntitySave) -> u64 {
        0
    }

    fn invalidate_poi(&self, _key: ChunkKey, _changed: PoiInvalidation) -> u64 {
        0
    }

    fn save_poi(&self, _key: ChunkKey, _save: PoiSave) -> u64 {
        0
    }

    fn load_player(&self, request: PlayerLoadRequest) {
        if self.running() {
            self.sink.complete(IoCompletion::PlayerLoaded {
                uuid: request.uuid,
                result: PlayerLoadResult::NotFound {
                    side_files: SideFiles::default(),
                },
                at_ms: now_ms(),
            });
        }
    }

    fn save_player(&self, _uuid: Uuid, _save: PlayerSave) {}

    fn save_level(&self, _save: LevelSave) {}

    fn flush(&self, token: u64) {
        if self.running() {
            self.sink.complete(IoCompletion::Flushed { token });
        }
    }

    fn backlog(&self) -> StorageBacklog {
        StorageBacklog::default()
    }

    fn shutdown(&self) -> ShutdownReport {
        self.shut_down.store(true, Ordering::Release);
        ShutdownReport::default()
    }
}

/// Wall-clock milliseconds since the Unix epoch (0 if the clock is before the epoch).
pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<IoCompletion>>);

    impl IoCompletionSink for Recorder {
        fn complete(&self, completion: IoCompletion) {
            self.0.lock().unwrap().push(completion);
        }
    }

    fn chunk() -> Chunk {
        plank_mojang::testing::install_registries().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        Chunk::empty(ChunkPos::new(0, 0), dimension, 0)
    }

    /// The frozen derive conventions (§3.0 of the M3 design): plain keys are `Copy + Eq +
    /// Hash`; anything holding a chunk, NBT, floats or player data is only `Clone +
    /// PartialEq`.
    #[test]
    fn derives_follow_the_frozen_conventions() {
        fn key<T: Copy + Eq + std::hash::Hash + std::fmt::Debug>() {}
        fn plain<T: Clone + Eq + std::hash::Hash + std::fmt::Debug>() {}
        fn value<T: Clone + PartialEq + std::fmt::Debug>() {}
        fn ordered<T: Ord>() {}

        key::<LevelId>();
        key::<ChunkKey>();
        key::<SaveIntent>();
        key::<StorageErrorKind>();
        key::<StorageBacklog>();
        key::<ShutdownReport>();
        plain::<PlayerLoadRequest>();
        ordered::<SaveIntent>();
        plain::<PoiInvalidation>();
        plain::<PoiRecordSave>();
        plain::<PoiSectionSave>();
        plain::<PoiSave>();
        value::<PoiLoadResult>();
        value::<EntityLoadResult>();
        value::<EntitySave>();
        value::<crate::StoredEntities>();
        value::<StorageError>();
        value::<ChunkSave>();
        value::<ChunkLoadResult>();
        value::<IoCompletion>();
        value::<PlayerLoadResult>();
        value::<crate::PlayerData>();
        value::<crate::PlayerSave>();
        value::<crate::StoredPlayer>();
        value::<crate::WorldInfo>();
        value::<crate::LevelSave>();
        value::<crate::StoredGenerator>();
        assert_eq!(StorageBacklog::default().writes, 0);
        assert_eq!(ShutdownReport::default().failures, 0);
    }

    #[test]
    fn intents_are_ordered_for_coalescing() {
        assert!(SaveIntent::CreateIfAbsent < SaveIntent::Update);
        assert!(SaveIntent::Update < SaveIntent::ReplaceProto);
        assert_eq!(
            SaveIntent::Update.max(SaveIntent::CreateIfAbsent),
            SaveIntent::Update
        );
    }

    #[test]
    fn permanent_error_kinds() {
        assert!(StorageErrorKind::Encode.is_permanent());
        assert!(StorageErrorKind::TooLarge.is_permanent());
        assert!(StorageErrorKind::Refused.is_permanent());
        assert!(!StorageErrorKind::Io.is_permanent());
        assert!(!StorageErrorKind::Shutdown.is_permanent());
        let error = StorageError::new(StorageErrorKind::Io, "disk full");
        assert_eq!(error.to_string(), "disk full");
    }

    #[test]
    fn null_storage_finds_nothing_and_stops_after_shutdown() {
        let sink = Arc::new(Recorder::default());
        let storage = NullStorage::new(sink.clone());
        let key = ChunkKey::overworld(ChunkPos::new(3, -4));
        let uuid = Uuid::from_u128(7);

        storage.save_chunk(
            key,
            ChunkSave {
                chunk: Box::new(chunk()),
                game_time: 5,
                intent: SaveIntent::Update,
            },
        );
        storage.load_chunk(key);
        storage.load_player(PlayerLoadRequest {
            uuid,
            name: "Steve".into(),
            online_mode: false,
        });
        storage.flush(9);
        assert_eq!(storage.backlog(), StorageBacklog::default());

        let completions = std::mem::take(&mut *sink.0.lock().unwrap());
        assert_eq!(completions.len(), 3);
        assert_eq!(
            completions[0],
            IoCompletion::ChunkLoaded {
                key,
                result: ChunkLoadResult::Missing,
                entities: EntityLoadResult::Missing,
                poi: PoiLoadResult::Missing,
            }
        );
        assert!(matches!(
            completions[1],
            IoCompletion::PlayerLoaded { uuid: u, result: PlayerLoadResult::NotFound { .. }, at_ms }
                if u == uuid && at_ms > 0
        ));
        assert_eq!(completions[2], IoCompletion::Flushed { token: 9 });

        assert_eq!(storage.shutdown(), ShutdownReport::default());
        assert_eq!(storage.shutdown(), ShutdownReport::default());
        storage.load_chunk(key);
        storage.flush(10);
        assert!(sink.0.lock().unwrap().is_empty());
    }

    #[test]
    fn vanilla_levels_are_named_in_registration_order() {
        let names: Vec<_> = LevelId::VANILLA.iter().map(|l| l.name()).collect();
        assert_eq!(
            names,
            [
                Some("minecraft:overworld"),
                Some("minecraft:the_nether"),
                Some("minecraft:the_end")
            ]
        );
        assert!(LevelId::OVERWORLD < LevelId::NETHER && LevelId::NETHER < LevelId::END);
        for level in LevelId::VANILLA {
            assert_eq!(LevelId::from_name(level.name().unwrap()), Some(level));
        }
        assert_eq!(LevelId::from_name("the_end"), Some(LevelId::END));
        assert_eq!(LevelId::from_name("custom:overworld"), None);
        assert_eq!(LevelId::from_name("minecraft:moon"), None);
        assert_eq!(LevelId(3).name(), None);
    }
}
