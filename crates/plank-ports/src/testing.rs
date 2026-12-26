//! In-memory test doubles of the ports (feature `testing`).
//!
//! [`MemoryStorage`] honours the whole [`WorldStorage`] contract (FIFO completion,
//! read-your-writes with clean clones, coalescing with intent merging, the never-overwrite
//! rules of the Anvil adapter) but runs nothing on its own: a test decides when queued requests
//! complete with [`MemoryStorage::complete_next`] or [`MemoryStorage::complete_all`], so it
//! can exercise every interleaving of the game loop and storage deterministically.
//! [`CollectingSink`] records completions for tests that drive storage directly.
//! [`MemoryAdminLists`] is the admin list store in memory: saves apply at once (or fail on
//! demand, completing with [`IoCompletion::AdminListSaveFailed`]) and are recorded.
//!
//! The auth and proxy doubles ([`NeverAuthenticates`], [`AlwaysValidKeys`], [`NoKeys`],
//! [`NoProxy`], [`EmptyUserCache`]) are fixed answers for tests; they read no configuration
//! and hold no state.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use plank_nbt::Compound;
use plank_types::BlockPos;
use plank_world::Chunk;
use uuid::Uuid;

use crate::storage::now_ms;
use crate::{
    AdminListEntries, AdminListKind, AdminListStore, AdminLists, AuthOutcome, Authenticator,
    ChunkKey, ChunkLoadResult, ChunkSave, EntityLoadResult, EntitySave, ForwardedPlayer,
    ForwardingError, IoCompletion, IoCompletionSink, LevelSave, PlayerData, PlayerLoadRequest,
    PlayerLoadResult, PlayerSave, PoiInvalidation, PoiLoadResult, PoiSave, PoiSectionSave,
    ProfileKeyAuthority, ProxyForwarding, SaveIntent, SessionQuery, ShutdownReport, SideFiles,
    StorageBacklog, StorageError, StorageErrorKind, StoredEntities, StoredPlayer, UserCache,
    WorldStorage,
};

/// An authenticator that never confirms an account (offline-mode tests).
#[derive(Debug, Default, Clone, Copy)]
pub struct NeverAuthenticates;

impl Authenticator for NeverAuthenticates {
    fn has_joined(&self, _query: &SessionQuery) -> AuthOutcome {
        AuthOutcome::Unverified
    }
}

/// Profile keys that are always available and accept every signature.
///
/// Tests only: it verifies nothing, so it must never reach production configuration.
#[derive(Debug, Default, Clone, Copy)]
pub struct AlwaysValidKeys;

impl ProfileKeyAuthority for AlwaysValidKeys {
    fn available(&self) -> bool {
        true
    }

    fn verify_profile_key(&self, _payload: &[u8], _signature: &[u8]) -> bool {
        true
    }
}

/// Profile keys that are never available, so every verification fails.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoKeys;

impl ProfileKeyAuthority for NoKeys {
    fn available(&self) -> bool {
        false
    }

    fn verify_profile_key(&self, _payload: &[u8], _signature: &[u8]) -> bool {
        false
    }
}

/// Proxy forwarding that is disabled: no Velocity request, no forwarded player.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoProxy;

impl ProxyForwarding for NoProxy {
    fn velocity_request(&self) -> Option<u8> {
        None
    }

    fn velocity_answer(&self, _payload: Option<&[u8]>) -> Result<ForwardedPlayer, ForwardingError> {
        Err(ForwardingError::NotConfigured)
    }

    fn bungee_host(&self, _host: &str) -> Result<Option<ForwardedPlayer>, ForwardingError> {
        Ok(None)
    }
}

/// A user cache that remembers nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmptyUserCache;

impl UserCache for EmptyUserCache {
    fn previous_name(&self, _uuid: Uuid) -> Option<String> {
        None
    }

    fn record(&self, _name: &str, _uuid: Uuid) {}
}

/// A sink that keeps every completion until [`CollectingSink::drain`].
#[derive(Debug, Default)]
pub struct CollectingSink {
    completions: Mutex<Vec<IoCompletion>>,
}

impl CollectingSink {
    /// An empty sink, shared so it can be handed to storage and inspected by the test.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Removes and returns the completions received so far, in arrival order.
    pub fn drain(&self) -> Vec<IoCompletion> {
        std::mem::take(&mut *lock(&self.completions))
    }

    /// The number of completions waiting to be drained.
    pub fn len(&self) -> usize {
        lock(&self.completions).len()
    }

    /// Whether no completion is waiting.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl IoCompletionSink for CollectingSink {
    fn complete(&self, completion: IoCompletion) {
        lock(&self.completions).push(completion);
    }
}

/// A call received by [`MemoryStorage`], as recorded by [`MemoryStorage::requests`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Request {
    /// [`WorldStorage::load_chunk`].
    LoadChunk(ChunkKey),
    /// [`WorldStorage::save_chunk`] with the intent the caller passed.
    SaveChunk(ChunkKey, SaveIntent),
    /// [`WorldStorage::save_entities`] with the number of entities saved.
    SaveEntities(ChunkKey, usize),
    /// [`WorldStorage::invalidate_poi`].
    InvalidatePoi(ChunkKey),
    /// [`WorldStorage::save_poi`].
    SavePoi(ChunkKey),
    /// [`WorldStorage::load_player`].
    LoadPlayer(Uuid),
    /// [`WorldStorage::save_player`].
    SavePlayer(Uuid),
    /// [`WorldStorage::save_level`] with the saved game time.
    SaveLevel(i64),
    /// [`WorldStorage::flush`] with its token.
    Flush(u64),
    /// [`WorldStorage::shutdown`].
    Shutdown,
}

/// Storage in memory, completed step by step by the test.
///
/// * Requests queue in submission order; each [`complete_next`](Self::complete_next) executes
///   the oldest one and delivers its completion (if any) to the sink. Nothing completes
///   synchronously.
/// * A chunk load returns, in order of preference: a queued save of that chunk, a save whose
///   write failed with `Io`, the stored chunk, the scripted result
///   ([`script_chunk`](Self::script_chunk), default `Missing`). Loaded chunks are always clean
///   (`mark_saved`), scripted ones included.
/// * Saves of one chunk coalesce in place: the latest content wins and the intent becomes the
///   maximum; a `CreateIfAbsent` never replaces a queued or failed `Update`/`ReplaceProto`.
/// * Like the Anvil adapter, a chunk loaded as `Refused`/`Corrupt` is never overwritten (saves
///   fail with `Refused`); a chunk loaded as `NotFull` accepts only a `ReplaceProto` save (or
///   any save after one was accepted) until a FULL chunk is stored; a `CreateIfAbsent` save
///   into an occupied slot (stored, or scripted as anything but `Missing`) is dropped without
///   a completion.
/// * The entity slot of a chunk load is, in order of preference: a queued entity save, one
///   whose write failed with `Io`, the stored one, the scripted result
///   ([`script_entities`](Self::script_entities), default `Missing`). A stored empty save
///   reads as `Missing` (the slot was cleared). A slot loaded as `Refused`/`Corrupt` is never
///   written (entity saves fail with `Refused`). Entity saves of one chunk coalesce in place.
/// * POI invalidations of one chunk accumulate in a queued job and are stored when it runs
///   ([`poi_invalidations`](Self::poi_invalidations)).
/// * A player load returns the last stored save of that player converted to stored values
///   (a simplified version of the adapter's merge: the raw document comes back unchanged),
///   otherwise the scripted result ([`script_player`](Self::script_player), default
///   `NotFound`).
/// * [`fail_saves`](Self::fail_saves) makes every write executed afterwards fail with that
///   kind; `Io` failures of chunk saves are kept for reads and retried once at shutdown.
/// * [`backlog`](WorldStorage::backlog) counts the queued requests unless
///   [`set_backlog`](Self::set_backlog) overrides it.
/// * `shutdown` drops queued loads, executes the queued writes, retries failed chunk saves
///   once and ignores every later call (calls are still recorded by
///   [`requests`](Self::requests)).
pub struct MemoryStorage {
    sink: Arc<dyn IoCompletionSink>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    requests: Vec<Request>,
    scripted_chunks: HashMap<ChunkKey, ChunkLoadResult>,
    scripted_players: HashMap<Uuid, PlayerLoadResult>,
    scripted_entities: HashMap<ChunkKey, EntityLoadResult>,
    chunks: HashMap<ChunkKey, Box<Chunk>>,
    entities: HashMap<ChunkKey, EntitySave>,
    failed_entities: HashMap<ChunkKey, (EntitySave, u64)>,
    refused_entities: HashSet<ChunkKey>,
    poi: HashMap<ChunkKey, Vec<BlockPos>>,
    poi_sections: HashMap<ChunkKey, Vec<PoiSectionSave>>,
    scripted_poi: HashMap<ChunkKey, PoiLoadResult>,
    refused_poi: HashSet<ChunkKey>,
    players: HashMap<Uuid, PlayerSave>,
    structures: HashMap<String, plank_nbt::Compound>,
    level: Option<LevelSave>,
    failed: HashMap<ChunkKey, (ChunkSave, u64)>,
    refused: HashSet<ChunkKey>,
    not_full: HashSet<ChunkKey>,
    replace_granted: HashSet<ChunkKey>,
    fail_saves: Option<StorageErrorKind>,
    backlog: Option<StorageBacklog>,
    report: ShutdownReport,
    shut_down: bool,
    next_save_request: u64,
    write_failures: u64,
    held_writes: u64,
}

#[allow(
    clippy::large_enum_variant,
    reason = "the test double queues whole saves as the storage port receives them"
)]
enum Job {
    LoadChunk(ChunkKey),
    SaveChunk(ChunkKey, ChunkSave, u64),
    SaveEntities(ChunkKey, EntitySave, u64),
    InvalidatePoi(ChunkKey, PoiInvalidation, u64),
    SavePoi(ChunkKey, PoiSave, u64),
    LoadPlayer(PlayerLoadRequest),
    SavePlayer(Uuid, Box<PlayerSave>),
    SaveLevel(Box<LevelSave>),
    Flush(u64),
}

impl Job {
    const fn is_read(&self) -> bool {
        matches!(self, Self::LoadChunk(_) | Self::LoadPlayer(_))
    }

    const fn is_write(&self) -> bool {
        matches!(
            self,
            Self::SaveChunk(..)
                | Self::SaveEntities(..)
                | Self::InvalidatePoi(..)
                | Self::SavePoi(..)
                | Self::SavePlayer(..)
                | Self::SaveLevel(_)
        )
    }
}

impl MemoryStorage {
    /// Empty storage that reports to `sink`.
    pub fn new(sink: Arc<dyn IoCompletionSink>) -> Self {
        Self {
            sink,
            state: Mutex::new(State::default()),
        }
    }

    /// What loads of `key` return while nothing was saved for it (default `Missing`).
    pub fn script_chunk(&self, key: ChunkKey, result: ChunkLoadResult) {
        self.state().scripted_chunks.insert(key, result);
    }

    /// The entity slot loads of `key` return while no entity save was stored for it (default
    /// `Missing`).
    pub fn script_entities(&self, key: ChunkKey, result: EntityLoadResult) {
        self.state().scripted_entities.insert(key, result);
    }

    /// What POI loads of `key` return while no POI save was stored for it (default
    /// `Missing`).
    pub fn script_poi(&self, key: ChunkKey, result: PoiLoadResult) {
        self.state().scripted_poi.insert(key, result);
    }

    /// What loads of `uuid` return while nothing was saved for it (default `NotFound`).
    pub fn script_player(&self, uuid: Uuid, result: PlayerLoadResult) {
        self.state().scripted_players.insert(uuid, result);
    }

    /// Makes every write executed from now on fail with `kind` (`None` restores success).
    pub fn fail_saves(&self, kind: Option<StorageErrorKind>) {
        self.state().fail_saves = kind;
    }

    /// Makes [`WorldStorage::held_writes`] answer `held`.
    pub fn set_held_writes(&self, held: u64) {
        self.state().held_writes = held;
    }

    /// Makes [`WorldStorage::backlog`] return `backlog` instead of the queued counts.
    pub fn set_backlog(&self, backlog: StorageBacklog) {
        self.state().backlog = Some(backlog);
    }

    /// Makes [`WorldStorage::backlog`] count the queued requests again.
    pub fn clear_backlog(&self) {
        self.state().backlog = None;
    }

    /// Executes the oldest queued request and delivers its completion, if it has one.
    /// Returns `false` when nothing was queued.
    pub fn complete_next(&self) -> bool {
        let (ran, completion) = {
            let mut state = self.state();
            match state.jobs.pop_front() {
                Some(job) => (true, state.run(job)),
                None => (false, None),
            }
        };
        // The lock is released first: a sink may inspect this storage.
        if let Some(completion) = completion {
            self.sink.complete(completion);
        }
        ran
    }

    /// Executes queued requests until none is left (including ones queued meanwhile) and
    /// returns how many ran.
    pub fn complete_all(&self) -> usize {
        let mut count = 0;
        while self.complete_next() {
            count += 1;
        }
        count
    }

    /// Every call received so far, in order.
    pub fn requests(&self) -> Vec<Request> {
        self.state().requests.clone()
    }

    /// Forgets the recorded calls.
    pub fn clear_requests(&self) {
        self.state().requests.clear();
    }

    /// The stored ("on disk") copy of a chunk: written saves only, not queued ones.
    pub fn chunk(&self, key: ChunkKey) -> Option<Chunk> {
        self.state().chunks.get(&key).map(|chunk| (**chunk).clone())
    }

    /// The stored ("on disk") entity save of a chunk: written saves only, not queued ones. A
    /// stored empty save is a cleared slot.
    pub fn entities(&self, key: ChunkKey) -> Option<EntitySave> {
        self.state().entities.get(&key).cloned()
    }

    /// Every changed position written as a POI invalidation of a chunk, in arrival order.
    pub fn poi_invalidations(&self, key: ChunkKey) -> Vec<BlockPos> {
        self.state().poi.get(&key).cloned().unwrap_or_default()
    }

    /// The written POI sections of a chunk, in section Y order.
    pub fn poi_sections(&self, key: ChunkKey) -> Vec<PoiSectionSave> {
        self.state()
            .poi_sections
            .get(&key)
            .cloned()
            .unwrap_or_default()
    }

    /// The last stored save of a player.
    pub fn player(&self, uuid: Uuid) -> Option<PlayerSave> {
        self.state().players.get(&uuid).cloned()
    }

    /// The last stored level save.
    pub fn level(&self) -> Option<LevelSave> {
        self.state().level.clone()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }
}

impl std::fmt::Debug for MemoryStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state();
        f.debug_struct("MemoryStorage")
            .field("queued", &state.jobs.len())
            .field("requests", &state.requests.len())
            .field("chunks", &state.chunks.len())
            .field("players", &state.players.len())
            .field("shut_down", &state.shut_down)
            .finish_non_exhaustive()
    }
}

impl State {
    /// The number of the next save request.
    fn next_request(&mut self) -> u64 {
        self.next_save_request += 1;
        self.next_save_request
    }

    /// Executes one request and returns its completion, if any.
    fn run(&mut self, job: Job) -> Option<IoCompletion> {
        let completion = self.execute(job);
        if let Some(
            IoCompletion::ChunkSaveFailed { error, .. }
            | IoCompletion::EntitySaveFailed { error, .. }
            | IoCompletion::PoiSaveFailed { error, .. }
            | IoCompletion::PlayerSaveFailed { error, .. }
            | IoCompletion::LevelSaveFailed { error },
        ) = &completion
            && matches!(
                error.kind,
                StorageErrorKind::Encode | StorageErrorKind::TooLarge
            )
        {
            self.write_failures += 1;
        }
        completion
    }

    fn execute(&mut self, job: Job) -> Option<IoCompletion> {
        match job {
            Job::LoadChunk(key) => Some(IoCompletion::ChunkLoaded {
                key,
                result: self.read_chunk(key),
                entities: self.read_entities(key),
                poi: self.read_poi(key),
            }),
            Job::SaveChunk(key, save, request) => self.write_chunk(key, save, request),
            Job::SaveEntities(key, save, request) => self.write_entities(key, save, request),
            // The points of a refused chunk are not those of the terrain shown instead.
            Job::InvalidatePoi(key, _, _) | Job::SavePoi(key, _, _)
                if self.refused.contains(&key) =>
            {
                None
            }
            Job::InvalidatePoi(key, changed, request) => {
                if let Some(kind) = self.fail_saves {
                    return Some(IoCompletion::PoiSaveFailed {
                        key,
                        request,
                        error: injected(kind),
                    });
                }
                self.poi.entry(key).or_default().extend(changed.changed);
                None
            }
            Job::SavePoi(key, save, request) => self.write_poi(key, &save, request),
            Job::LoadPlayer(request) => Some(IoCompletion::PlayerLoaded {
                uuid: request.uuid,
                result: self.read_player(request.uuid),
                at_ms: now_ms(),
            }),
            Job::SavePlayer(uuid, save) => {
                if let Some(kind) = self.fail_saves {
                    return Some(IoCompletion::PlayerSaveFailed {
                        uuid,
                        error: injected(kind),
                    });
                }
                self.players.insert(uuid, *save);
                self.report.players_written += 1;
                None
            }
            Job::SaveLevel(save) => {
                if let Some(kind) = self.fail_saves {
                    return Some(IoCompletion::LevelSaveFailed {
                        error: injected(kind),
                    });
                }
                self.level = Some(*save);
                self.report.level_writes += 1;
                None
            }
            Job::Flush(token) => Some(IoCompletion::Flushed { token }),
        }
    }

    /// Whether a record already exists for the chunk (what `CreateIfAbsent` must not replace).
    fn slot_occupied(&self, key: ChunkKey) -> bool {
        self.chunks.contains_key(&key)
            || self
                .scripted_chunks
                .get(&key)
                .is_some_and(|result| !matches!(result, ChunkLoadResult::Missing))
    }

    fn queued_save(&self, key: ChunkKey) -> Option<&ChunkSave> {
        self.jobs.iter().find_map(|job| match job {
            Job::SaveChunk(k, save, _) if *k == key => Some(save),
            _ => None,
        })
    }

    fn queued_save_mut(&mut self, key: ChunkKey) -> Option<(&mut ChunkSave, &mut u64)> {
        self.jobs.iter_mut().find_map(|job| match job {
            Job::SaveChunk(k, save, request) if *k == key => Some((save, request)),
            _ => None,
        })
    }

    fn read_chunk(&mut self, key: ChunkKey) -> ChunkLoadResult {
        if let Some(save) = self.queued_save(key)
            && !(save.intent == SaveIntent::CreateIfAbsent && self.slot_occupied(key))
        {
            return ChunkLoadResult::Loaded(Box::new(clean(&save.chunk)));
        }
        if let Some((save, _)) = self.failed.get(&key) {
            return ChunkLoadResult::Loaded(Box::new(clean(&save.chunk)));
        }
        if let Some(chunk) = self.chunks.get(&key) {
            return ChunkLoadResult::Loaded(Box::new(clean(chunk)));
        }
        let result = match self.scripted_chunks.get(&key) {
            Some(ChunkLoadResult::Loaded(chunk)) => ChunkLoadResult::Loaded(Box::new(clean(chunk))),
            Some(other) => other.clone(),
            None => ChunkLoadResult::Missing,
        };
        match result {
            ChunkLoadResult::PendingUpgrade(_)
            | ChunkLoadResult::Refused { .. }
            | ChunkLoadResult::Corrupt { .. } => {
                self.refused.insert(key);
            }
            ChunkLoadResult::NotFull(_) => {
                self.not_full.insert(key);
            }
            ChunkLoadResult::Loaded(_) | ChunkLoadResult::Missing => {}
        }
        result
    }

    fn write_chunk(
        &mut self,
        key: ChunkKey,
        save: ChunkSave,
        request: u64,
    ) -> Option<IoCompletion> {
        let refuse = || IoCompletion::ChunkSaveFailed {
            key,
            request,
            error: StorageError::new(
                StorageErrorKind::Refused,
                format!(
                    "Refusing to overwrite chunk {}: its saved data could not be read this session",
                    key.pos
                ),
            ),
        };
        if self.refused.contains(&key) {
            return Some(refuse());
        }
        if self.not_full.contains(&key)
            && save.intent < SaveIntent::ReplaceProto
            && !self.replace_granted.contains(&key)
        {
            return Some(refuse());
        }
        if let Some(kind) = self.fail_saves {
            if kind == StorageErrorKind::Io {
                self.failed.insert(key, (save, request));
            }
            return Some(IoCompletion::ChunkSaveFailed {
                key,
                request,
                error: injected(kind),
            });
        }
        if save.intent == SaveIntent::CreateIfAbsent && self.slot_occupied(key) {
            return None;
        }
        self.chunks.insert(key, Box::new(clean(&save.chunk)));
        self.not_full.remove(&key);
        self.replace_granted.remove(&key);
        self.report.chunks_written += 1;
        None
    }

    fn read_entities(&mut self, key: ChunkKey) -> EntityLoadResult {
        let queued = self.jobs.iter().find_map(|job| match job {
            Job::SaveEntities(k, save, _) if *k == key => Some(save),
            _ => None,
        });
        if let Some(save) = queued
            .or_else(|| self.failed_entities.get(&key).map(|(save, _)| save))
            .or_else(|| self.entities.get(&key))
        {
            return stored_entities(save);
        }
        let result = self
            .scripted_entities
            .get(&key)
            .cloned()
            .unwrap_or(EntityLoadResult::Missing);
        if !result.is_writable() {
            self.refused_entities.insert(key);
        }
        result
    }

    fn read_poi(&mut self, key: ChunkKey) -> PoiLoadResult {
        let queued = self.jobs.iter().filter_map(|job| match job {
            Job::SavePoi(k, save, _) if *k == key => Some(save),
            _ => None,
        });
        let mut sections = self.poi_sections.get(&key).cloned().unwrap_or_default();
        let mut queued_any = false;
        for save in queued {
            merge_poi_sections(&mut sections, save);
            queued_any = true;
        }
        if queued_any || self.poi_sections.contains_key(&key) {
            return PoiLoadResult::Loaded(sections);
        }
        let result = self
            .scripted_poi
            .get(&key)
            .cloned()
            .unwrap_or(PoiLoadResult::Missing);
        if matches!(
            result,
            PoiLoadResult::Refused { .. } | PoiLoadResult::Corrupt { .. }
        ) {
            self.refused_poi.insert(key);
        }
        result
    }

    fn write_poi(&mut self, key: ChunkKey, save: &PoiSave, request: u64) -> Option<IoCompletion> {
        if self.refused_poi.contains(&key) {
            return Some(IoCompletion::PoiSaveFailed {
                key,
                request,
                error: StorageError::new(
                    StorageErrorKind::Refused,
                    format!(
                        "Refusing to overwrite the POI data of chunk {}: it could not be read this \
                         session",
                        key.pos
                    ),
                ),
            });
        }
        if let Some(kind) = self.fail_saves {
            return Some(IoCompletion::PoiSaveFailed {
                key,
                request,
                error: injected(kind),
            });
        }
        merge_poi_sections(self.poi_sections.entry(key).or_default(), save);
        None
    }

    fn write_entities(
        &mut self,
        key: ChunkKey,
        save: EntitySave,
        request: u64,
    ) -> Option<IoCompletion> {
        if self.refused_entities.contains(&key) {
            return Some(IoCompletion::EntitySaveFailed {
                key,
                request,
                error: StorageError::new(
                    StorageErrorKind::Refused,
                    format!(
                        "Refusing to overwrite the entities of chunk {}: they could not be read \
                         this session",
                        key.pos
                    ),
                ),
            });
        }
        if let Some(kind) = self.fail_saves {
            if kind == StorageErrorKind::Io {
                self.failed_entities.insert(key, (save, request));
            }
            return Some(IoCompletion::EntitySaveFailed {
                key,
                request,
                error: injected(kind),
            });
        }
        self.entities.insert(key, save);
        None
    }

    fn absorb_entities(&mut self, key: ChunkKey, save: EntitySave, request: u64) {
        let queued = self.jobs.iter_mut().find_map(|job| match job {
            Job::SaveEntities(k, queued, queued_request) if *k == key => {
                Some((queued, queued_request))
            }
            _ => None,
        });
        if let Some((queued, queued_request)) = queued {
            *queued = save;
            *queued_request = request;
        } else {
            self.jobs.push_back(Job::SaveEntities(key, save, request));
        }
        self.failed_entities.remove(&key);
    }

    fn absorb_poi_save(&mut self, key: ChunkKey, save: PoiSave, request: u64) {
        if let Some(Job::SavePoi(_, queued, queued_request)) = self
            .jobs
            .iter_mut()
            .find(|job| matches!(job, Job::SavePoi(k, _, _) if *k == key))
        {
            merge_poi_sections(&mut queued.sections, &save);
            *queued_request = request;
        } else {
            self.jobs.push_back(Job::SavePoi(key, save, request));
        }
    }

    fn absorb_poi(&mut self, key: ChunkKey, changed: PoiInvalidation, request: u64) {
        let queued = self.jobs.iter_mut().find_map(|job| match job {
            Job::InvalidatePoi(k, queued, queued_request) if *k == key => {
                Some((queued, queued_request))
            }
            _ => None,
        });
        if let Some((queued, queued_request)) = queued {
            queued.changed.extend(changed.changed);
            *queued_request = request;
        } else {
            self.jobs
                .push_back(Job::InvalidatePoi(key, changed, request));
        }
    }

    fn read_player(&self, uuid: Uuid) -> PlayerLoadResult {
        if let Some(save) = self.players.get(&uuid) {
            return PlayerLoadResult::Loaded(Box::new(player_data(save)));
        }
        self.scripted_players
            .get(&uuid)
            .cloned()
            .unwrap_or(PlayerLoadResult::NotFound {
                side_files: SideFiles::default(),
            })
    }

    fn absorb_save(&mut self, key: ChunkKey, save: ChunkSave, request: u64) {
        if save.intent == SaveIntent::ReplaceProto {
            self.replace_granted.insert(key);
        }
        let queued_intent = self.queued_save(key).map(|s| s.intent);
        let failed_intent = self.failed.get(&key).map(|(s, _)| s.intent);
        let strongest = queued_intent.max(failed_intent);
        if save.intent == SaveIntent::CreateIfAbsent
            && strongest.is_some_and(|intent| intent >= SaveIntent::Update)
        {
            return;
        }
        if let Some((queued, queued_request)) = self.queued_save_mut(key) {
            let intent = queued.intent.max(save.intent);
            *queued = ChunkSave { intent, ..save };
            *queued_request = request;
        } else {
            let intent = failed_intent.map_or(save.intent, |failed| failed.max(save.intent));
            self.jobs
                .push_back(Job::SaveChunk(key, ChunkSave { intent, ..save }, request));
        }
        self.failed.remove(&key);
    }

    fn computed_backlog(&self) -> StorageBacklog {
        StorageBacklog {
            chunk_reads: self
                .jobs
                .iter()
                .filter(|job| matches!(job, Job::LoadChunk(_)))
                .count(),
            writes: self.jobs.iter().filter(|job| job.is_write()).count(),
            dead_workers: 0,
        }
    }
}

impl WorldStorage for MemoryStorage {
    fn load_chunk(&self, key: ChunkKey) {
        let mut state = self.state();
        state.requests.push(Request::LoadChunk(key));
        if !state.shut_down {
            state.jobs.push_back(Job::LoadChunk(key));
        }
    }

    fn load_chunk_blocking(
        &self,
        key: ChunkKey,
    ) -> (ChunkLoadResult, EntityLoadResult, PoiLoadResult) {
        let mut state = self.state();
        state.requests.push(Request::LoadChunk(key));
        if state.shut_down {
            return (
                ChunkLoadResult::Missing,
                EntityLoadResult::Missing,
                PoiLoadResult::Missing,
            );
        }
        (
            state.read_chunk(key),
            state.read_entities(key),
            state.read_poi(key),
        )
    }

    fn save_chunk(&self, key: ChunkKey, save: ChunkSave) -> u64 {
        let mut state = self.state();
        let request = state.next_request();
        state.requests.push(Request::SaveChunk(key, save.intent));
        if !state.shut_down {
            state.absorb_save(key, save, request);
        }
        request
    }

    fn save_entities(&self, key: ChunkKey, save: EntitySave) -> u64 {
        let mut state = self.state();
        let request = state.next_request();
        state
            .requests
            .push(Request::SaveEntities(key, save.entities.len()));
        if !state.shut_down {
            state.absorb_entities(key, save, request);
        }
        request
    }

    fn invalidate_poi(&self, key: ChunkKey, changed: PoiInvalidation) -> u64 {
        let mut state = self.state();
        let request = state.next_request();
        state.requests.push(Request::InvalidatePoi(key));
        if !state.shut_down {
            state.absorb_poi(key, changed, request);
        }
        request
    }

    fn save_poi(&self, key: ChunkKey, save: PoiSave) -> u64 {
        let mut state = self.state();
        let request = state.next_request();
        state.requests.push(Request::SavePoi(key));
        if !state.shut_down {
            state.absorb_poi_save(key, save, request);
        }
        request
    }

    fn load_player(&self, request: PlayerLoadRequest) {
        let mut state = self.state();
        state.requests.push(Request::LoadPlayer(request.uuid));
        if !state.shut_down {
            state.jobs.push_back(Job::LoadPlayer(request));
        }
    }

    fn save_player(&self, uuid: Uuid, save: PlayerSave) {
        let mut state = self.state();
        state.requests.push(Request::SavePlayer(uuid));
        if !state.shut_down {
            state.jobs.push_back(Job::SavePlayer(uuid, Box::new(save)));
        }
    }

    fn save_level(&self, save: LevelSave) {
        let mut state = self.state();
        state.requests.push(Request::SaveLevel(save.game_time));
        if !state.shut_down {
            state.jobs.push_back(Job::SaveLevel(Box::new(save)));
        }
    }

    fn save_structure_template(&self, id: &str, template: &plank_nbt::Compound) -> bool {
        self.state()
            .structures
            .insert(id.to_owned(), template.clone());
        true
    }

    fn load_structure_template(&self, id: &str) -> Option<plank_nbt::Compound> {
        self.state().structures.get(id).cloned()
    }

    fn list_structure_templates(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.state().structures.keys().cloned().collect();
        ids.sort();
        ids
    }

    fn flush(&self, token: u64) {
        let mut state = self.state();
        state.requests.push(Request::Flush(token));
        if !state.shut_down {
            state.jobs.push_back(Job::Flush(token));
        }
    }

    fn backlog(&self) -> StorageBacklog {
        let state = self.state();
        state.backlog.unwrap_or_else(|| state.computed_backlog())
    }

    fn write_failures(&self) -> u64 {
        self.state().write_failures
    }

    fn held_writes(&self) -> u64 {
        self.state().held_writes
    }

    fn shutdown(&self) -> ShutdownReport {
        let mut completions = Vec::new();
        let report = {
            let mut state = self.state();
            state.requests.push(Request::Shutdown);
            if state.shut_down {
                return ShutdownReport::default();
            }
            state.shut_down = true;
            state.jobs.retain(|job| !job.is_read());
            while let Some(job) = state.jobs.pop_front() {
                completions.extend(state.run(job));
            }
            // Retry the writes that failed with an I/O error once; what still fails is lost.
            let failed: Vec<(ChunkKey, (ChunkSave, u64))> = state.failed.drain().collect();
            for (key, (save, request)) in failed {
                if let Some(completion) = state.write_chunk(key, save, request) {
                    state.report.failures += 1;
                    completions.push(completion);
                }
            }
            state.failed.clear();
            let failed: Vec<(ChunkKey, (EntitySave, u64))> =
                state.failed_entities.drain().collect();
            for (key, (save, request)) in failed {
                if let Some(completion) = state.write_entities(key, save, request) {
                    state.report.failures += 1;
                    completions.push(completion);
                }
            }
            state.failed_entities.clear();
            state.report
        };
        for completion in completions {
            self.sink.complete(completion);
        }
        report
    }
}

/// Admin lists in memory.
///
/// `load_all` returns the current lists; `save` replaces one list at once and records the
/// call, or, while [`fail_saves`](Self::fail_saves) is set, keeps the list unchanged and
/// completes synchronously with [`IoCompletion::AdminListSaveFailed`].
pub struct MemoryAdminLists {
    sink: Arc<dyn IoCompletionSink>,
    state: Mutex<AdminState>,
}

#[derive(Default)]
struct AdminState {
    lists: AdminLists,
    saves: Vec<AdminListEntries>,
    fail: bool,
    unreadable: Vec<AdminListKind>,
    shut_down: bool,
}

impl MemoryAdminLists {
    /// A store holding `lists` that reports failures to `sink`.
    pub fn new(lists: AdminLists, sink: Arc<dyn IoCompletionSink>) -> Self {
        Self {
            sink,
            state: Mutex::new(AdminState {
                lists,
                ..AdminState::default()
            }),
        }
    }

    /// The lists as last saved.
    pub fn lists(&self) -> AdminLists {
        lock(&self.state).lists.clone()
    }

    /// Every save received so far, in order (including failed ones).
    pub fn saves(&self) -> Vec<AdminListEntries> {
        lock(&self.state).saves.clone()
    }

    /// Makes later saves fail (`true`) or succeed again (`false`).
    pub fn fail_saves(&self, fail: bool) {
        lock(&self.state).fail = fail;
    }

    /// Makes the file of `kind` unreadable.
    pub fn make_unreadable(&self, kind: AdminListKind) {
        lock(&self.state).unreadable.push(kind);
    }

    /// Whether [`AdminListStore::shutdown`] was called.
    pub fn is_shut_down(&self) -> bool {
        lock(&self.state).shut_down
    }
}

impl std::fmt::Debug for MemoryAdminLists {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryAdminLists").finish_non_exhaustive()
    }
}

impl AdminListStore for MemoryAdminLists {
    fn load_all(&self) -> Result<AdminLists, StorageError> {
        Ok(lock(&self.state).lists.clone())
    }

    fn save(&self, entries: AdminListEntries) {
        let failed = {
            let mut state = lock(&self.state);
            if state.shut_down {
                return;
            }
            state.saves.push(entries.clone());
            if state.fail {
                Some(entries.kind())
            } else {
                let lists = &mut state.lists;
                match entries {
                    AdminListEntries::Ops(e) => lists.ops = e,
                    AdminListEntries::Whitelist(e) => lists.whitelist = e,
                    AdminListEntries::BannedPlayers(e) => lists.banned_players = e,
                    AdminListEntries::BannedIps(e) => lists.banned_ips = e,
                }
                None
            }
        };
        if let Some(kind) = failed {
            self.sink.complete(IoCompletion::AdminListSaveFailed {
                kind,
                error: injected(StorageErrorKind::Io),
            });
        }
    }

    fn load(&self, kind: AdminListKind) -> Result<AdminListEntries, StorageError> {
        if self.unreadable(kind) {
            return Err(injected(StorageErrorKind::Io));
        }
        let lists = self.lists();
        Ok(match kind {
            AdminListKind::Ops => AdminListEntries::Ops(lists.ops),
            AdminListKind::Whitelist => AdminListEntries::Whitelist(lists.whitelist),
            AdminListKind::BannedPlayers => AdminListEntries::BannedPlayers(lists.banned_players),
            AdminListKind::BannedIps => AdminListEntries::BannedIps(lists.banned_ips),
        })
    }

    fn unreadable(&self, kind: AdminListKind) -> bool {
        lock(&self.state).unreadable.contains(&kind)
    }

    fn shutdown(&self) {
        lock(&self.state).shut_down = true;
    }
}

/// A clean (not unsaved) copy of a chunk, as every load returns.
fn clean(chunk: &Chunk) -> Chunk {
    let mut copy = chunk.clone();
    copy.mark_saved();
    copy
}

/// What a load of an entity slot holding `save` finds: an empty save is a cleared slot.
fn stored_entities(save: &EntitySave) -> EntityLoadResult {
    if save.clears() {
        return EntityLoadResult::Missing;
    }
    let mut raw = save.raw.as_deref().cloned().unwrap_or_default();
    raw.insert("Entities", plank_nbt::Tag::List(Vec::new()));
    EntityLoadResult::Loaded(Box::new(StoredEntities {
        entities: save.entities.clone(),
        raw: Arc::new(raw),
    }))
}

fn injected(kind: StorageErrorKind) -> StorageError {
    StorageError::new(kind, format!("injected {kind:?} failure"))
}

/// Merges `save`'s sections into `stored` (a section replaces one with the same Y) and sorts
/// them by Y.
fn merge_poi_sections(stored: &mut Vec<PoiSectionSave>, save: &PoiSave) {
    for section in &save.sections {
        match stored.iter_mut().find(|old| old.y == section.y) {
            Some(slot) => *slot = section.clone(),
            None => stored.push(section.clone()),
        }
    }
    stored.sort_by_key(|section| section.y);
}

/// What a stored save reads back as: the owned fields become stored values (items given in
/// the save, else the raw document's), the raw document is returned as it was handed in.
fn player_data(save: &PlayerSave) -> PlayerData {
    let raw = save.raw.clone().unwrap_or_default();
    let fields = &save.fields;
    PlayerData {
        stored: StoredPlayer {
            pos: Some(fields.pos),
            rotation: Some(fields.rotation),
            motion: Some(fields.motion),
            on_ground: fields.on_ground,
            dimension: Some("minecraft:overworld".to_owned()),
            world_uuid: save.world_uuid,
            game_type: Some(fields.game_type),
            previous_game_type: fields.previous_game_type,
            abilities: fields.abilities,
            selected_slot: fields.selected_slot,
            health: if fields.health_reset {
                Some(20.0)
            } else {
                raw.float("Health")
            },
            last_death_location: None,
            portal_cooldown: raw.int("PortalCooldown").unwrap_or(0),
            inventory: fields.items.as_ref().map_or_else(
                || raw_compounds(&raw, "Inventory"),
                |items| items.inventory.clone(),
            ),
            ender_items: fields.items.as_ref().map_or_else(
                || raw_compounds(&raw, "EnderItems"),
                |items| items.ender_items.clone(),
            ),
            equipment: fields.items.as_ref().map_or_else(
                || raw.compound("equipment").cloned(),
                |items| items.equipment.clone().filter(|e| !e.is_empty()),
            ),
            recipe_book: fields
                .recipe_book
                .clone()
                .or_else(|| raw.compound("recipeBook").cloned()),
            time_since_rest: None,
            stats_json: fields.stats_json.clone(),
            advancements_json: fields.advancements_json.clone(),
        },
        raw,
    }
}

/// The compound elements of the list `key` of a raw player document.
fn raw_compounds(raw: &Compound, key: &str) -> Vec<Compound> {
    raw.list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| tag.as_compound().cloned())
        .collect()
}

/// Locks a mutex, recovering the data of a poisoned one (a panicking test thread must not
/// hide the state from the assertions that follow).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use plank_data::dimension::{DimensionType, dimension_type};
    use plank_nbt::Compound;
    use plank_types::ChunkPos;
    use plank_world::ProtoCarry;

    use super::*;
    use crate::{PlayerFields, StoredAbilities};

    fn overworld() -> &'static DimensionType {
        plank_mojang::testing::install_registries().expect("official server jar");
        dimension_type("minecraft:overworld").unwrap()
    }

    fn key(x: i32, z: i32) -> ChunkKey {
        ChunkKey::overworld(ChunkPos::new(x, z))
    }

    /// An unsaved chunk whose bottom block at x = z = 0 is `marker`, to tell saves apart.
    fn chunk(key: ChunkKey, marker: u16) -> Chunk {
        let mut chunk = Chunk::empty(key.pos, overworld(), 0);
        let y = chunk.min_y();
        chunk.set_block(0, y, 0, marker);
        assert!(chunk.is_unsaved());
        chunk
    }

    fn save(key: ChunkKey, marker: u16, intent: SaveIntent) -> ChunkSave {
        ChunkSave {
            chunk: Box::new(chunk(key, marker)),
            game_time: 0,
            intent,
        }
    }

    fn marker(chunk: &Chunk) -> u16 {
        chunk.block(0, chunk.min_y(), 0)
    }

    fn setup() -> (Arc<CollectingSink>, MemoryStorage) {
        let sink = CollectingSink::new();
        let storage = MemoryStorage::new(sink.clone());
        (sink, storage)
    }

    /// The single completion after completing everything queued.
    fn loaded(sink: &CollectingSink, storage: &MemoryStorage, key: ChunkKey) -> ChunkLoadResult {
        storage.load_chunk(key);
        storage.complete_all();
        let mut completions = sink.drain();
        match completions.pop() {
            Some(IoCompletion::ChunkLoaded { key: k, result, .. }) if k == key => result,
            other => panic!("expected a ChunkLoaded completion, got {other:?}"),
        }
    }

    fn loaded_marker(sink: &CollectingSink, storage: &MemoryStorage, key: ChunkKey) -> u16 {
        match loaded(sink, storage, key) {
            ChunkLoadResult::Loaded(chunk) => {
                assert!(!chunk.is_unsaved(), "loads return clean chunks");
                marker(&chunk)
            }
            other => panic!("expected Loaded, got {other:?}"),
        }
    }

    fn fields() -> PlayerFields {
        PlayerFields {
            dimension: crate::LevelId::OVERWORLD,
            pos: [1.5, -60.0, 2.5],
            rotation: [90.0, 10.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            on_ground: true,
            game_type: 1,
            previous_game_type: None,
            abilities: StoredAbilities::default(),
            selected_slot: 3,
            health_reset: false,
            items: None,
            recipe_book: None,
            stats_json: None,
            advancements_json: None,
        }
    }

    fn query() -> SessionQuery {
        SessionQuery {
            username: "Alex".into(),
            server_hash: "-".into(),
            ip: None,
        }
    }

    #[test]
    fn never_authenticates_is_unverified() {
        assert_eq!(
            NeverAuthenticates.has_joined(&query()),
            AuthOutcome::Unverified
        );
    }

    #[test]
    fn always_valid_keys_verify() {
        assert!(AlwaysValidKeys.available());
        assert!(AlwaysValidKeys.verify_profile_key(b"payload", b"signature"));
    }

    #[test]
    fn no_keys_never_verify() {
        assert!(!NoKeys.available());
        assert!(!NoKeys.verify_profile_key(b"payload", b"signature"));
    }

    #[test]
    fn no_proxy_is_not_configured() {
        assert_eq!(NoProxy.velocity_request(), None);
        assert_eq!(
            NoProxy.velocity_answer(Some(b"payload")),
            Err(ForwardingError::NotConfigured)
        );
        assert_eq!(NoProxy.bungee_host("play.example.com"), Ok(None));
    }

    #[test]
    fn empty_user_cache_has_no_previous_name() {
        let uuid = Uuid::from_u128(1);
        assert_eq!(EmptyUserCache.previous_name(uuid), None);
        EmptyUserCache.record("Alex", uuid);
        assert_eq!(EmptyUserCache.previous_name(uuid), None);
    }

    #[test]
    fn memory_admin_lists_apply_record_and_fail_saves() {
        use crate::{AdminListKind, NameAndId, OpEntry};
        let sink = CollectingSink::new();
        let store = MemoryAdminLists::new(AdminLists::default(), sink.clone());
        let op = OpEntry {
            user: NameAndId::of(&plank_types::GameProfile::offline("Steve")),
            level: 4,
            bypasses_player_limit: false,
        };
        store.save(AdminListEntries::Ops(vec![op.clone()]));
        assert_eq!(store.load_all().unwrap().ops, vec![op.clone()]);
        assert!(sink.is_empty());

        store.fail_saves(true);
        store.save(AdminListEntries::Ops(vec![]));
        assert_eq!(store.lists().ops, vec![op]);
        assert!(matches!(
            sink.drain().as_slice(),
            [IoCompletion::AdminListSaveFailed {
                kind: AdminListKind::Ops,
                ..
            }]
        ));
        assert_eq!(store.saves().len(), 2);
        assert_eq!(store.saves()[1].kind(), AdminListKind::Ops);

        store.shutdown();
        store.save(AdminListEntries::Whitelist(vec![]));
        assert_eq!(store.saves().len(), 2);
        assert!(store.is_shut_down());
    }

    #[test]
    fn collecting_sink_drains_in_order() {
        let sink = CollectingSink::new();
        assert!(sink.is_empty());
        sink.complete(IoCompletion::Flushed { token: 1 });
        sink.complete(IoCompletion::Flushed { token: 2 });
        assert_eq!(sink.len(), 2);
        assert_eq!(
            sink.drain(),
            [
                IoCompletion::Flushed { token: 1 },
                IoCompletion::Flushed { token: 2 }
            ]
        );
        assert!(sink.drain().is_empty());
    }

    #[test]
    fn requests_complete_one_by_one_in_fifo_order() {
        let (sink, storage) = setup();
        let a = key(0, 0);
        let b = key(40, -3);
        let uuid = Uuid::from_u128(1);
        storage.load_chunk(a);
        storage.save_chunk(b, save(b, 1, SaveIntent::Update));
        storage.load_player(PlayerLoadRequest {
            uuid,
            name: "Alex".into(),
            online_mode: true,
        });
        storage.flush(7);
        assert!(sink.is_empty(), "nothing completes before the test says so");
        assert_eq!(
            storage.requests(),
            [
                Request::LoadChunk(a),
                Request::SaveChunk(b, SaveIntent::Update),
                Request::LoadPlayer(uuid),
                Request::Flush(7)
            ]
        );
        assert_eq!(
            storage.backlog(),
            StorageBacklog {
                chunk_reads: 1,
                writes: 1,
                dead_workers: 0
            }
        );

        assert!(storage.complete_next());
        assert_eq!(
            sink.drain(),
            [IoCompletion::ChunkLoaded {
                key: a,
                result: ChunkLoadResult::Missing,
                entities: EntityLoadResult::Missing,
                poi: PoiLoadResult::Missing,
            }]
        );
        assert!(storage.complete_next()); // the save completes nothing
        assert!(sink.is_empty());
        assert!(storage.chunk(b).is_some_and(|c| !c.is_unsaved()));
        assert!(storage.complete_next());
        assert!(matches!(
            sink.drain()[..],
            [IoCompletion::PlayerLoaded { uuid: u, result: PlayerLoadResult::NotFound { .. }, .. }]
                if u == uuid
        ));
        assert_eq!(storage.complete_all(), 1);
        assert_eq!(sink.drain(), [IoCompletion::Flushed { token: 7 }]);
        assert!(!storage.complete_next());
        assert_eq!(storage.backlog(), StorageBacklog::default());
        storage.clear_requests();
        assert!(storage.requests().is_empty());
    }

    #[test]
    fn scripted_results_are_returned_until_something_is_saved() {
        let (sink, storage) = setup();
        let proto = key(1, 1);
        let carry = ProtoCarry {
            status: "minecraft:features".into(),
            inhabited_time: 12,
            keep: Compound::new(),
        };
        storage.script_chunk(proto, ChunkLoadResult::NotFull(Box::new(carry.clone())));
        assert_eq!(
            loaded(&sink, &storage, proto),
            ChunkLoadResult::NotFull(Box::new(carry))
        );
        assert_eq!(loaded(&sink, &storage, key(9, 9)), ChunkLoadResult::Missing);

        // A scripted FULL chunk comes back clean even if the script built it unsaved.
        let full = key(2, 2);
        storage.script_chunk(full, ChunkLoadResult::Loaded(Box::new(chunk(full, 5))));
        assert_eq!(loaded_marker(&sink, &storage, full), 5);

        let uuid = Uuid::from_u128(2);
        storage.script_player(
            uuid,
            PlayerLoadResult::Refused {
                data_version: Some(4903),
                side_files: SideFiles::default(),
            },
        );
        storage.load_player(PlayerLoadRequest {
            uuid,
            name: "Old".into(),
            online_mode: false,
        });
        storage.complete_all();
        assert!(matches!(
            sink.drain()[..],
            [IoCompletion::PlayerLoaded {
                result: PlayerLoadResult::Refused {
                    data_version: Some(4903),
                    ..
                },
                ..
            }]
        ));
    }

    #[test]
    fn loads_read_their_writes_as_clean_chunks() {
        let (sink, storage) = setup();
        let k = key(-5, 7);
        storage.save_chunk(k, save(k, 3, SaveIntent::Update));
        // Served from the queued save, before it is written.
        storage.load_chunk(k);
        assert!(storage.complete_next() && storage.complete_next());
        match &sink.drain()[..] {
            [
                IoCompletion::ChunkLoaded {
                    result: ChunkLoadResult::Loaded(chunk),
                    ..
                },
            ] => {
                assert_eq!(marker(chunk), 3);
                assert!(!chunk.is_unsaved());
            }
            other => panic!("unexpected completions {other:?}"),
        }
        // And from the stored copy afterwards.
        assert_eq!(loaded_marker(&sink, &storage, k), 3);
        assert_eq!(storage.chunk(k).map(|c| marker(&c)), Some(3));

        // A save queued behind a load is visible to it as well (as from the adapter's pending
        // writes).
        storage.load_chunk(k);
        storage.save_chunk(k, save(k, 4, SaveIntent::Update));
        storage.complete_next();
        assert!(matches!(
            &sink.drain()[..],
            [IoCompletion::ChunkLoaded { result: ChunkLoadResult::Loaded(c), .. }] if marker(c) == 4
        ));
    }

    #[test]
    fn saves_coalesce_with_the_latest_content_and_the_strongest_intent() {
        let (sink, storage) = setup();
        let k = key(0, 3);
        storage.save_chunk(k, save(k, 1, SaveIntent::CreateIfAbsent));
        storage.save_chunk(k, save(k, 2, SaveIntent::Update));
        storage.save_chunk(k, save(k, 3, SaveIntent::Update));
        assert_eq!(storage.backlog().writes, 1, "a coalesced save counts once");
        assert_eq!(storage.requests().len(), 3, "every call is recorded");
        // A CreateIfAbsent never replaces a queued Update.
        storage.save_chunk(k, save(k, 9, SaveIntent::CreateIfAbsent));
        assert_eq!(storage.complete_all(), 1);
        assert_eq!(storage.chunk(k).map(|c| marker(&c)), Some(3));
        assert!(sink.is_empty());

        // The merged intent is the maximum: CreateIfAbsent then Update writes over an
        // occupied slot.
        let occupied = key(4, 4);
        storage.script_chunk(
            occupied,
            ChunkLoadResult::Loaded(Box::new(chunk(occupied, 1))),
        );
        storage.save_chunk(occupied, save(occupied, 2, SaveIntent::CreateIfAbsent));
        storage.save_chunk(occupied, save(occupied, 3, SaveIntent::Update));
        storage.complete_all();
        assert_eq!(storage.chunk(occupied).map(|c| marker(&c)), Some(3));
    }

    #[test]
    fn create_if_absent_never_overwrites_an_existing_record() {
        let (sink, storage) = setup();
        let stored = key(1, 0);
        storage.save_chunk(stored, save(stored, 1, SaveIntent::Update));
        storage.complete_all();
        storage.save_chunk(stored, save(stored, 2, SaveIntent::CreateIfAbsent));
        // A load while that save is queued skips it: the slot is occupied.
        assert_eq!(loaded_marker(&sink, &storage, stored), 1);
        assert_eq!(storage.chunk(stored).map(|c| marker(&c)), Some(1));
        assert!(sink.is_empty(), "the dropped save completes nothing");

        for (k, result) in [
            (
                key(2, 0),
                ChunkLoadResult::Refused {
                    data_version: Some(4903),
                },
            ),
            (
                key(3, 0),
                ChunkLoadResult::Corrupt {
                    reason: "bad".into(),
                },
            ),
            (
                key(5, 0),
                ChunkLoadResult::NotFull(Box::new(ProtoCarry {
                    status: "minecraft:empty".into(),
                    inhabited_time: 0,
                    keep: Compound::new(),
                })),
            ),
        ] {
            storage.script_chunk(k, result);
            storage.save_chunk(k, save(k, 2, SaveIntent::CreateIfAbsent));
            storage.complete_all();
            assert!(storage.chunk(k).is_none());
        }
        // An empty slot is written.
        let empty = key(6, 0);
        storage.save_chunk(empty, save(empty, 2, SaveIntent::CreateIfAbsent));
        storage.complete_all();
        assert_eq!(storage.chunk(empty).map(|c| marker(&c)), Some(2));
        assert!(sink.is_empty());
    }

    #[test]
    fn unreadable_chunks_are_never_overwritten() {
        let (sink, storage) = setup();
        for (k, result) in [
            (key(0, 1), ChunkLoadResult::Refused { data_version: None }),
            (
                key(0, 2),
                ChunkLoadResult::Corrupt {
                    reason: "I/O: denied".into(),
                },
            ),
        ] {
            storage.script_chunk(k, result.clone());
            assert_eq!(loaded(&sink, &storage, k), result);
            storage.save_chunk(k, save(k, 1, SaveIntent::Update));
            storage.complete_all();
            assert!(matches!(
                &sink.drain()[..],
                [IoCompletion::ChunkSaveFailed { key: failed, error, .. }]
                    if *failed == k && error.kind == StorageErrorKind::Refused
            ));
            assert!(storage.chunk(k).is_none());
        }
    }

    #[test]
    fn a_proto_accepts_only_a_replacement() {
        let (sink, storage) = setup();
        let k = key(7, 7);
        storage.script_chunk(
            k,
            ChunkLoadResult::NotFull(Box::new(ProtoCarry {
                status: "minecraft:structure_starts".into(),
                inhabited_time: 0,
                keep: Compound::new(),
            })),
        );
        assert!(matches!(
            loaded(&sink, &storage, k),
            ChunkLoadResult::NotFull(_)
        ));

        storage.save_chunk(k, save(k, 1, SaveIntent::Update));
        storage.complete_all();
        assert!(matches!(
            &sink.drain()[..],
            [IoCompletion::ChunkSaveFailed { error, .. }] if error.kind == StorageErrorKind::Refused
        ));

        // A pending ReplaceProto merged with a later Update keeps the replacement right.
        storage.save_chunk(k, save(k, 2, SaveIntent::ReplaceProto));
        assert_eq!(loaded_marker(&sink, &storage, k), 2);
        storage.save_chunk(k, save(k, 3, SaveIntent::Update));
        storage.complete_all();
        assert!(sink.is_empty());
        assert_eq!(storage.chunk(k).map(|c| marker(&c)), Some(3));

        // Once a FULL chunk is stored, plain updates are fine.
        storage.save_chunk(k, save(k, 4, SaveIntent::Update));
        storage.complete_all();
        assert!(sink.is_empty());
        assert_eq!(storage.chunk(k).map(|c| marker(&c)), Some(4));
    }

    #[test]
    fn a_replace_grant_outlives_the_save_that_carried_it() {
        let (sink, storage) = setup();
        let k = key(8, 8);
        storage.script_chunk(
            k,
            ChunkLoadResult::NotFull(Box::new(ProtoCarry {
                status: "minecraft:biomes".into(),
                inhabited_time: 0,
                keep: Compound::new(),
            })),
        );
        let _ = loaded(&sink, &storage, k);
        // The ReplaceProto write fails with an I/O error and is kept; a later Update inherits
        // its intent and replaces the proto.
        storage.fail_saves(Some(StorageErrorKind::Io));
        storage.save_chunk(k, save(k, 1, SaveIntent::ReplaceProto));
        storage.complete_all();
        assert_eq!(sink.drain().len(), 1);
        storage.fail_saves(None);
        storage.save_chunk(k, save(k, 2, SaveIntent::Update));
        storage.complete_all();
        assert!(sink.is_empty());
        assert_eq!(storage.chunk(k).map(|c| marker(&c)), Some(2));
    }

    #[test]
    fn io_failures_are_kept_for_reads_and_retried_once_at_shutdown() {
        let (sink, storage) = setup();
        let k = key(3, 3);
        storage.fail_saves(Some(StorageErrorKind::Io));
        storage.save_chunk(k, save(k, 6, SaveIntent::Update));
        storage.complete_all();
        assert!(matches!(
            &sink.drain()[..],
            [IoCompletion::ChunkSaveFailed { error, .. }] if error.kind == StorageErrorKind::Io
        ));
        assert!(storage.chunk(k).is_none());
        // The failed save, not the (missing) disk copy, answers loads.
        assert_eq!(loaded_marker(&sink, &storage, k), 6);
        // A CreateIfAbsent does not replace the failed Update either.
        storage.save_chunk(k, save(k, 7, SaveIntent::CreateIfAbsent));
        assert_eq!(storage.backlog().writes, 0);

        storage.fail_saves(None);
        let report = storage.shutdown();
        assert_eq!(report.chunks_written, 1);
        assert_eq!(report.failures, 0);
        assert_eq!(storage.chunk(k).map(|c| marker(&c)), Some(6));

        // Permanent failures are reported and not kept.
        let (sink, storage) = setup();
        storage.fail_saves(Some(StorageErrorKind::TooLarge));
        storage.save_chunk(k, save(k, 6, SaveIntent::Update));
        storage.complete_all();
        assert_eq!(sink.drain().len(), 1);
        assert_eq!(loaded(&sink, &storage, k), ChunkLoadResult::Missing);
    }

    #[test]
    fn writes_that_keep_failing_count_as_shutdown_failures() {
        let (sink, storage) = setup();
        storage.fail_saves(Some(StorageErrorKind::Io));
        storage.save_chunk(key(0, 0), save(key(0, 0), 1, SaveIntent::Update));
        storage.complete_all();
        let report = storage.shutdown();
        assert_eq!(report.failures, 1);
        assert_eq!(report.chunks_written, 0);
        assert_eq!(
            sink.drain().len(),
            2,
            "the first failure and the failed retry"
        );
    }

    #[test]
    fn shutdown_drops_reads_drains_writes_and_ignores_later_calls() {
        let (sink, storage) = setup();
        let k = key(1, 2);
        let uuid = Uuid::from_u128(3);
        storage.load_chunk(k);
        storage.save_chunk(k, save(k, 1, SaveIntent::Update));
        storage.save_player(
            uuid,
            PlayerSave {
                raw: None,
                fields: fields(),
                name: "Alex".into(),
                world_uuid: None,
                login_ms: 0,
            },
        );
        storage.save_level(LevelSave::new(
            600,
            Vec::new(),
            plank_types::GameMode::Creative,
        ));
        storage.flush(1);
        let report = storage.shutdown();
        assert_eq!(
            report,
            ShutdownReport {
                chunks_written: 1,
                players_written: 1,
                level_writes: 1,
                failures: 0,
                lost_writes: 0
            }
        );
        assert_eq!(sink.drain(), [IoCompletion::Flushed { token: 1 }]);
        assert_eq!(storage.level().map(|l| l.game_time), Some(600));
        assert!(storage.player(uuid).is_some());

        assert_eq!(storage.shutdown(), ShutdownReport::default());
        storage.load_chunk(k);
        storage.save_chunk(k, save(k, 2, SaveIntent::Update));
        storage.flush(2);
        assert_eq!(storage.complete_all(), 0);
        assert!(sink.is_empty());
        assert_eq!(storage.chunk(k).map(|c| marker(&c)), Some(1));
        assert_eq!(storage.requests().last(), Some(&Request::Flush(2)));
    }

    #[test]
    fn backlog_can_be_overridden() {
        let (_sink, storage) = setup();
        storage.load_chunk(key(0, 0));
        let busy = StorageBacklog {
            chunk_reads: 0,
            writes: 5000,
            dead_workers: 1,
        };
        storage.set_backlog(busy);
        assert_eq!(storage.backlog(), busy);
        storage.clear_backlog();
        assert_eq!(storage.backlog().chunk_reads, 1);
    }

    #[test]
    fn a_player_load_after_a_save_observes_it() {
        let (sink, storage) = setup();
        let uuid = Uuid::from_u128(4);
        let raw = Arc::new(Compound::new().with("Health", 7.0f32).with("custom", 1i8));
        storage.save_player(
            uuid,
            PlayerSave {
                raw: Some(raw.clone()),
                fields: fields(),
                name: "Alex".into(),
                world_uuid: Some(Uuid::from_u128(99)),
                login_ms: 5,
            },
        );
        storage.load_player(PlayerLoadRequest {
            uuid,
            name: "Alex".into(),
            online_mode: false,
        });
        storage.complete_all();
        let completions = sink.drain();
        let [
            IoCompletion::PlayerLoaded {
                result: PlayerLoadResult::Loaded(data),
                ..
            },
        ] = &completions[..]
        else {
            panic!("unexpected completions {completions:?}");
        };
        assert_eq!(data.stored.pos, Some([1.5, -60.0, 2.5]));
        assert_eq!(data.stored.game_type, Some(1));
        assert_eq!(data.stored.selected_slot, 3);
        assert_eq!(data.stored.world_uuid, Some(Uuid::from_u128(99)));
        assert_eq!(data.stored.health, Some(7.0));
        assert_eq!(data.raw, raw);

        // A failing player save completes with the failure and stores nothing.
        let other = Uuid::from_u128(5);
        storage.fail_saves(Some(StorageErrorKind::Io));
        storage.save_player(
            other,
            PlayerSave {
                raw: None,
                fields: PlayerFields {
                    health_reset: true,
                    ..fields()
                },
                name: "Bob".into(),
                world_uuid: None,
                login_ms: 0,
            },
        );
        storage.complete_all();
        assert!(matches!(
            &sink.drain()[..],
            [IoCompletion::PlayerSaveFailed { uuid: u, error }]
                if *u == other && error.kind == StorageErrorKind::Io
        ));
        assert!(storage.player(other).is_none());
    }

    fn entity_slot(
        sink: &CollectingSink,
        storage: &MemoryStorage,
        key: ChunkKey,
    ) -> EntityLoadResult {
        storage.load_chunk(key);
        storage.complete_all();
        match sink.drain().pop() {
            Some(IoCompletion::ChunkLoaded {
                key: k, entities, ..
            }) if k == key => entities,
            other => panic!("expected a ChunkLoaded completion, got {other:?}"),
        }
    }

    fn item(age: i16) -> Compound {
        Compound::new()
            .with("id", "minecraft:item")
            .with("Age", age)
    }

    #[test]
    fn entity_saves_are_read_back_and_cleared() {
        let (sink, storage) = setup();
        let a = key(0, 0);
        assert_eq!(entity_slot(&sink, &storage, a), EntityLoadResult::Missing);
        storage.save_entities(
            a,
            EntitySave {
                entities: vec![item(1)],
                raw: None,
            },
        );
        storage.save_entities(
            a,
            EntitySave {
                entities: vec![item(1), item(2)],
                raw: None,
            },
        );
        // Coalesced: one queued write.
        assert_eq!(storage.backlog().writes, 1);
        storage.complete_all();
        assert_eq!(storage.entities(a).unwrap().entities.len(), 2);
        assert_eq!(
            entity_slot(&sink, &storage, a).entities(),
            [item(1), item(2)]
        );

        storage.save_entities(a, EntitySave::clear());
        storage.complete_all();
        assert!(storage.entities(a).unwrap().clears());
        assert_eq!(entity_slot(&sink, &storage, a), EntityLoadResult::Missing);
        assert!(storage.requests().contains(&Request::SaveEntities(a, 0)));
    }

    #[test]
    fn unreadable_entity_slots_are_never_written() {
        let (sink, storage) = setup();
        let a = key(1, 0);
        storage.script_entities(
            a,
            EntityLoadResult::Corrupt {
                reason: "bad".into(),
            },
        );
        assert!(!entity_slot(&sink, &storage, a).is_writable());
        storage.save_entities(
            a,
            EntitySave {
                entities: vec![item(3)],
                raw: None,
            },
        );
        storage.complete_all();
        assert!(matches!(
            &sink.drain()[..],
            [IoCompletion::EntitySaveFailed { key: k, error, .. }]
                if *k == a && error.kind == StorageErrorKind::Refused
        ));
        assert!(storage.entities(a).is_none());
    }

    #[test]
    fn io_failed_entity_saves_are_kept_and_retried_at_shutdown() {
        let (sink, storage) = setup();
        let a = key(2, 0);
        storage.fail_saves(Some(StorageErrorKind::Io));
        storage.save_entities(
            a,
            EntitySave {
                entities: vec![item(4)],
                raw: None,
            },
        );
        storage.complete_all();
        assert!(matches!(
            &sink.drain()[..],
            [IoCompletion::EntitySaveFailed { error, .. }] if error.kind == StorageErrorKind::Io
        ));
        assert_eq!(entity_slot(&sink, &storage, a).entities(), [item(4)]);
        storage.fail_saves(None);
        assert_eq!(storage.shutdown().failures, 0);
        assert_eq!(storage.entities(a).unwrap().entities, [item(4)]);
    }

    #[test]
    fn poi_invalidations_accumulate() {
        let (sink, storage) = setup();
        let a = key(0, 0);
        storage.invalidate_poi(
            a,
            PoiInvalidation {
                changed: vec![BlockPos::new(1, 2, 3)],
            },
        );
        storage.invalidate_poi(
            a,
            PoiInvalidation {
                changed: vec![BlockPos::new(4, 5, 6)],
            },
        );
        assert_eq!(storage.complete_all(), 1);
        assert!(sink.is_empty());
        assert_eq!(
            storage.poi_invalidations(a),
            [BlockPos::new(1, 2, 3), BlockPos::new(4, 5, 6)]
        );
        assert_eq!(
            storage.requests(),
            [Request::InvalidatePoi(a), Request::InvalidatePoi(a)]
        );
    }
}
