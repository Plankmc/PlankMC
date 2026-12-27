//! The storage engine (`AnvilStorage`, §3.4) end to end, on real files in temporary worlds.
//!
//! Each test opens a new world (or a copy of the flat fixture), starts the engine with a
//! scripted [`FaultHook`] and drives it through the `WorldStorage` port, waiting for the
//! completions it delivers. To make the absorbing order deterministic, tests that need several
//! jobs to reach a worker together first *park* it: the single chunk worker is held inside the
//! fault hook of a load until the jobs are queued.

// Helpers outside `#[test]` functions fail loudly, like the tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use plank_anvil::codec::{self, CodecContext};
use plank_anvil::fault::{FaultAction, FaultHook, FaultPoint};
use plank_anvil::region::{OpenMode, RegionFile, SECTOR_BYTES};
use plank_anvil::{
    AnvilOptions, AnvilStorage, NewWorldOptions, RegionCompression, SessionLock, WorldPaths,
    inspect, nbt_file, open_world,
};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_data::registry::static_registry;
use plank_nbt::{Compound, Tag};
use plank_ports::{
    ChunkKey, ChunkLoadResult, ChunkSave, EntityLoadResult, EntitySave, FlatSettings, IoCompletion,
    IoCompletionSink, LevelId, LevelSave, MapsSave, PlayerFields, PlayerLoadRequest,
    PlayerLoadResult, PlayerSave, PoiInvalidation, PoiSave, PoiSectionSave, SaveIntent, SideFiles,
    StorageBacklog, StorageError, StorageErrorKind, StoredAbilities, WorldStorage,
};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode};
use plank_world::{BlockEntity, Chunk, LocalPos, SavedTick, ScheduledTick};
use tempfile::TempDir;
use uuid::Uuid;

/// How long a test waits for a completion before failing.
const TIMEOUT: Duration = Duration::from_secs(60);

/// The chunk loaded to park the worker. It lives in its own region, so parking never opens
/// a region the test looks at.
const BLOCKER: ChunkKey = ChunkKey::overworld(ChunkPos::new(-1000, -1000));

fn overworld() -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
    dimension_type("minecraft:overworld").unwrap()
}

fn key(x: i32, z: i32) -> ChunkKey {
    ChunkKey::overworld(ChunkPos::new(x, z))
}

/// A chunk whose bottom block at x = z = 0 is `marker`, to tell saves apart.
fn chunk(key: ChunkKey, marker: u16) -> Chunk {
    let mut chunk = Chunk::empty(key.pos, overworld(), 0);
    let y = chunk.min_y();
    chunk.set_block(0, y, 0, marker);
    chunk
}

fn save(key: ChunkKey, marker: u16, intent: SaveIntent) -> ChunkSave {
    ChunkSave {
        chunk: Box::new(chunk(key, marker)),
        game_time: 7,
        intent,
    }
}

fn marker(result: &ChunkLoadResult) -> u16 {
    match result {
        ChunkLoadResult::Loaded(chunk) => chunk.block(0, chunk.min_y(), 0),
        other => panic!("expected a loaded chunk, got {other:?}"),
    }
}

fn new_world_options() -> NewWorldOptions {
    NewWorldOptions {
        seed: 42,
        game_mode: GameMode::Creative,
        difficulty: Difficulty::Normal,
        hardcore: false,
        preset: plank_anvil::WorldPreset::Flat(FlatSettings::classic()),
        generate_structures: false,
        spawn_y: -60,
    }
}

fn region_dir(dir: &Path) -> PathBuf {
    WorldPaths::new(dir).region_dir(LevelId::OVERWORLD)
}

// --- completions --------------------------------------------------------------------------

/// Collects completions and lets tests wait for specific ones.
#[derive(Default)]
struct Sink {
    items: Mutex<Vec<IoCompletion>>,
    changed: Condvar,
}

impl IoCompletionSink for Sink {
    fn complete(&self, completion: IoCompletion) {
        self.items.lock().unwrap().push(completion);
        self.changed.notify_all();
    }
}

impl Sink {
    /// Removes and returns the first completion matching `pred`, waiting for it.
    fn wait(&self, what: &str, mut pred: impl FnMut(&IoCompletion) -> bool) -> IoCompletion {
        let deadline = Instant::now() + TIMEOUT;
        let mut items = self.items.lock().unwrap();
        loop {
            if let Some(index) = items.iter().position(&mut pred) {
                return items.remove(index);
            }
            let left = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or_else(|| panic!("timed out waiting for {what}; got {items:?}"));
            items = self.changed.wait_timeout(items, left).unwrap().0;
        }
    }

    fn loaded(&self, key: ChunkKey) -> ChunkLoadResult {
        match self.wait(
            "a chunk load",
            |c| matches!(c, IoCompletion::ChunkLoaded { key: k, .. } if *k == key),
        ) {
            IoCompletion::ChunkLoaded { result, .. } => result,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn save_failed(&self, key: ChunkKey) -> StorageError {
        match self.wait(
            "a chunk save failure",
            |c| matches!(c, IoCompletion::ChunkSaveFailed { key: k, .. } if *k == key),
        ) {
            IoCompletion::ChunkSaveFailed { error, .. } => error,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn player_loaded(&self, uuid: Uuid) -> PlayerLoadResult {
        match self.wait(
            "a player load",
            |c| matches!(c, IoCompletion::PlayerLoaded { uuid: u, .. } if *u == uuid),
        ) {
            IoCompletion::PlayerLoaded { result, .. } => result,
            other => panic!("unexpected {other:?}"),
        }
    }

    fn flushed(&self, token: u64) {
        self.wait(
            "a flush",
            |c| matches!(c, IoCompletion::Flushed { token: t } if *t == token),
        );
    }

    fn drain(&self) -> Vec<IoCompletion> {
        std::mem::take(&mut *self.items.lock().unwrap())
    }
}

// --- fault hook -----------------------------------------------------------------------------

/// Where the hook parks a worker, and whether it was released.
#[derive(Debug, Default)]
struct Park {
    point: Option<FaultPoint>,
    entered: bool,
    released: bool,
}

/// A scripted fault hook: per-point one-shot and permanent actions, an optional delay on
/// saves, and a parking point.
#[derive(Debug, Default)]
struct Hook {
    seen: Mutex<Vec<FaultPoint>>,
    once: Mutex<HashMap<FaultPoint, VecDeque<FaultAction>>>,
    always: Mutex<HashMap<FaultPoint, FaultAction>>,
    save_delay: Mutex<Option<Duration>>,
    free_space: Mutex<Option<u64>>,
    park: Mutex<Park>,
    park_changed: Condvar,
}

impl FaultHook for Hook {
    fn before(&self, point: FaultPoint) -> FaultAction {
        self.seen.lock().unwrap().push(point);
        {
            let mut park = self.park.lock().unwrap();
            if park.point == Some(point) && !park.released {
                park.entered = true;
                self.park_changed.notify_all();
                while !park.released {
                    park = self.park_changed.wait(park).unwrap();
                }
            }
        }
        if matches!(point, FaultPoint::ChunkSave(_))
            && let Some(delay) = *self.save_delay.lock().unwrap()
        {
            thread::sleep(delay);
        }
        if let Some(action) = self
            .once
            .lock()
            .unwrap()
            .get_mut(&point)
            .and_then(VecDeque::pop_front)
        {
            return action;
        }
        self.always
            .lock()
            .unwrap()
            .get(&point)
            .copied()
            .unwrap_or(FaultAction::Proceed)
    }

    fn free_space(&self) -> Option<u64> {
        *self.free_space.lock().unwrap()
    }
}

impl Hook {
    fn once(&self, point: FaultPoint, action: FaultAction) {
        self.once
            .lock()
            .unwrap()
            .entry(point)
            .or_default()
            .push_back(action);
    }

    fn always(&self, point: FaultPoint, action: FaultAction) {
        self.always.lock().unwrap().insert(point, action);
    }

    fn clear_always(&self) {
        self.always.lock().unwrap().clear();
    }

    fn saw(&self, point: FaultPoint) -> bool {
        self.seen.lock().unwrap().contains(&point)
    }
}

// --- engines --------------------------------------------------------------------------------

/// A started engine on a world in a temporary folder. Fields drop in order: the storage
/// (shutting it down) before the folder.
struct Engine {
    storage: AnvilStorage,
    sink: Arc<Sink>,
    hook: Arc<Hook>,
    dir: PathBuf,
    _temp: TempDir,
}

impl Engine {
    /// A new world with `threads` chunk workers.
    fn new(threads: usize) -> Self {
        Self::with(threads, |_| {})
    }

    /// A new world; `plant` may write region files (given the region folder) before the
    /// engine starts.
    fn with(threads: usize, plant: impl FnOnce(&Path)) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("world");
        Self::open(temp, dir, threads, plant)
    }

    fn open(temp: TempDir, dir: PathBuf, threads: usize, plant: impl FnOnce(&Path)) -> Self {
        let hook = Arc::new(Hook::default());
        let sink = Arc::new(Sink::default());
        let storage = start(&dir, threads, &hook, &sink, plant);
        Self {
            storage,
            sink,
            hook,
            dir,
            _temp: temp,
        }
    }

    fn region_dir(&self) -> PathBuf {
        region_dir(&self.dir)
    }

    /// Holds the (single) chunk worker inside a load until [`Self::unpark`], so the jobs
    /// submitted meanwhile are absorbed together.
    fn park(&self) {
        {
            let mut park = self.hook.park.lock().unwrap();
            *park = Park {
                point: Some(FaultPoint::ChunkLoad(BLOCKER)),
                entered: false,
                released: false,
            };
        }
        self.storage.load_chunk(BLOCKER);
        let deadline = Instant::now() + TIMEOUT;
        let mut park = self.hook.park.lock().unwrap();
        while !park.entered {
            let left = deadline
                .checked_duration_since(Instant::now())
                .expect("the worker never parked");
            park = self.hook.park_changed.wait_timeout(park, left).unwrap().0;
        }
    }

    fn unpark(&self) {
        self.hook.park.lock().unwrap().released = true;
        self.hook.park_changed.notify_all();
        assert_eq!(self.sink.loaded(BLOCKER), ChunkLoadResult::Missing);
    }

    fn flush(&self, token: u64) {
        self.storage.flush(token);
        self.sink.flushed(token);
    }

    fn load(&self, key: ChunkKey) -> ChunkLoadResult {
        self.storage.load_chunk(key);
        self.sink.loaded(key)
    }

    /// No save failure was reported so far.
    fn assert_no_failures(&self) {
        let failures: Vec<IoCompletion> = self
            .sink
            .drain()
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    IoCompletion::ChunkSaveFailed { .. }
                        | IoCompletion::PlayerSaveFailed { .. }
                        | IoCompletion::LevelSaveFailed { .. }
                )
            })
            .collect();
        assert!(failures.is_empty(), "unexpected failures: {failures:?}");
    }
}

/// Opens (or creates) the world at `dir`, lets `plant` write region files, and starts it.
fn start(
    dir: &Path,
    threads: usize,
    hook: &Arc<Hook>,
    sink: &Arc<Sink>,
    plant: impl FnOnce(&Path),
) -> AnvilStorage {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut options = AnvilOptions::new(dir.to_path_buf(), "world".into(), new_world_options());
    options.io_threads = threads;
    options.fault_hook = Some(Arc::clone(hook) as Arc<dyn FaultHook>);
    let opened = open_world(options).unwrap();
    plant(&region_dir(dir));
    opened.start(Arc::clone(sink) as Arc<dyn IoCompletionSink>)
}

/// Writes a stored chunk root into a region before the engine owns it.
fn plant(region_dir: &Path, pos: ChunkPos, root: &Compound) {
    inspect::write_raw_chunk_nbt(region_dir, pos, RegionCompression::Zlib, root).unwrap();
}

fn stored_root(pos: ChunkPos, data_version: i32, status: &str) -> Compound {
    Compound::new()
        .with("DataVersion", data_version)
        .with("xPos", pos.x)
        .with("zPos", pos.z)
        .with("Status", status)
}

/// Every file under `dir` (relative path → bytes), except `session.lock`.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else if path.file_name().is_some_and(|n| n != "session.lock") {
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                out.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// Waits until `check` holds for the backlog.
fn wait_backlog(storage: &AnvilStorage, what: &str, check: impl Fn(StorageBacklog) -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !check(storage.backlog()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}: {:?}",
            storage.backlog()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Tags compared the way the design's comparison policy says: compounds as maps with exact
/// tag types, lists in order, empty lists equal whatever their element type.
fn same(a: &Tag, b: &Tag) -> bool {
    match (a, b) {
        (Tag::Compound(a), Tag::Compound(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, va)| b.get(key).is_some_and(|vb| same(va, vb)))
        }
        (Tag::List(a), Tag::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(va, vb)| same(va, vb))
        }
        _ => a == b,
    }
}

// --- tests ----------------------------------------------------------------------------------

#[test]
fn a_thousand_random_saves_across_16_regions_survive_shutdown_and_reopen() {
    let engine = Engine::new(3);
    let mut expected: HashMap<ChunkKey, u16> = HashMap::new();
    // A fixed xorshift sequence: 16 regions (4 × 4), 64 chunks in each.
    let mut state = 0x1234_5678u32;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    for i in 0..1000u16 {
        let r = next();
        let region = i32::try_from(r % 16).unwrap();
        let slot = i32::try_from((r >> 4) % 64).unwrap();
        let key = key(
            (region % 4) * 32 + slot % 8 - 64,
            (region / 4) * 32 + slot / 8 - 64,
        );
        let marker = i + 1;
        engine
            .storage
            .save_chunk(key, save(key, marker, SaveIntent::Update));
        expected.insert(key, marker);
    }
    let report = engine.storage.shutdown();
    assert_eq!(report.failures, 0);
    assert_eq!(report.lost_writes, 0);
    assert!(report.chunks_written >= u64::try_from(expected.len()).unwrap());
    assert!(report.chunks_written <= 1000);
    engine.assert_no_failures();
    // Every region was padded at close.
    for entry in fs::read_dir(engine.region_dir()).unwrap() {
        let len = entry.unwrap().metadata().unwrap().len();
        assert_eq!(len % SECTOR_BYTES, 0);
    }

    let hook = Arc::new(Hook::default());
    let sink = Arc::new(Sink::default());
    let storage = start(&engine.dir, 3, &hook, &sink, |_| {});
    for &key in expected.keys() {
        storage.load_chunk(key);
    }
    for (&key, &value) in &expected {
        let result = sink.loaded(key);
        assert_eq!(marker(&result), value, "chunk {:?}", key.pos);
    }
    let report = storage.shutdown();
    assert_eq!(report.chunks_written, 0, "loading writes nothing");
}

#[test]
fn loads_read_their_writes_from_pending_saves_and_from_disk() {
    let engine = Engine::new(1);
    let a = key(3, 4);
    engine.park();
    engine.storage.save_chunk(a, save(a, 5, SaveIntent::Update));
    engine.storage.load_chunk(a);
    engine.unpark();
    let result = engine.sink.loaded(a);
    assert_eq!(marker(&result), 5);
    let ChunkLoadResult::Loaded(chunk) = &result else {
        unreachable!()
    };
    assert!(!chunk.is_unsaved(), "served copies are clean");
    assert!(
        !engine.hook.saw(FaultPoint::ChunkLoad(a)),
        "a pending save is served without touching the disk"
    );

    engine.flush(1);
    assert_eq!(marker(&engine.load(a)), 5);
    assert!(engine.hook.saw(FaultPoint::ChunkLoad(a)));
    engine.assert_no_failures();
}

/// A chunk served from its pending save carries its ticks as reading the record back would:
/// packed at the save's game time and pending again, so they do not make it dirty.
#[test]
fn a_pending_save_serves_its_ticks_pending_like_the_disk() {
    let engine = Engine::new(1);
    let a = key(3, 5);
    let sand_state = plank_data::blocks::default_state("minecraft:sand").unwrap();
    let sand = u32::try_from(plank_data::blocks::block_index(sand_state).unwrap()).unwrap();
    let mut saved = chunk(a, 6);
    let ticks = saved.scheduled_ticks_mut();
    ticks.unpack(3);
    assert!(ticks.blocks.schedule(ScheduledTick {
        kind: sand,
        pos: plank_types::BlockPos::new(48, -63, 80),
        trigger_tick: 20,
        priority: 0,
        sub_tick_order: 0,
        flowing: false,
    }));
    let game_time = 7;
    engine.park();
    engine.storage.save_chunk(
        a,
        ChunkSave {
            chunk: Box::new(saved),
            game_time,
            intent: SaveIntent::Update,
        },
    );
    engine.storage.load_chunk(a);
    engine.unpark();
    let ChunkLoadResult::Loaded(served) = engine.sink.loaded(a) else {
        panic!("not served");
    };
    let expected = vec![SavedTick {
        kind: sand,
        pos: plank_types::BlockPos::new(48, -63, 80),
        delay: 13,
        priority: 0,
        flowing: false,
    }];
    assert_eq!(
        served.scheduled_ticks().blocks.loaded(),
        expected.as_slice()
    );
    assert!(served.scheduled_ticks().blocks.peek().is_none());
    assert!(!served.is_unsaved_at(game_time));
    assert!(!served.is_unsaved_at(1_000));

    engine.flush(1);
    let ChunkLoadResult::Loaded(disk) = engine.load(a) else {
        panic!("not on disk");
    };
    assert_eq!(disk.scheduled_ticks(), served.scheduled_ticks());
    engine.assert_no_failures();
}

#[test]
fn repeated_saves_of_a_chunk_coalesce_into_one_record() {
    let engine = Engine::new(1);
    let a = key(0, 0);
    engine.park();
    for marker in 1..=10 {
        engine
            .storage
            .save_chunk(a, save(a, marker, SaveIntent::Update));
    }
    assert_eq!(engine.storage.backlog().writes, 10);
    engine.unpark();
    engine.flush(1);
    assert_eq!(engine.storage.backlog(), StorageBacklog::default());
    let report = engine.storage.shutdown();
    assert_eq!(report.chunks_written, 1);
    let stored = inspect::load_chunk(&engine.region_dir(), a.pos, overworld()).unwrap();
    assert_eq!(marker(&stored), 10, "the latest content wins");
}

#[test]
fn refused_and_corrupt_slots_are_never_overwritten() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let refused = key(0, 0);
    let corrupt = key(1, 0);
    let engine = Engine::with(1, |dir| {
        plant(
            dir,
            refused.pos,
            &stored_root(refused.pos, 4903, "minecraft:full"),
        );
        let mut region = RegionFile::open(&dir.join("r.0.0.mca"), OpenMode::ReadWrite)
            .unwrap()
            .unwrap();
        region
            .write(corrupt.pos, RegionCompression::Zlib, b"not zlib at all", 1)
            .unwrap();
        region.close().unwrap();
    });
    let region = engine.region_dir().join("r.0.0.mca");
    let before = fs::read(&region).unwrap();

    assert_eq!(
        engine.load(refused),
        ChunkLoadResult::Refused {
            data_version: Some(4903)
        }
    );
    assert!(matches!(
        engine.load(corrupt),
        ChunkLoadResult::Corrupt { .. }
    ));
    for key in [refused, corrupt] {
        engine
            .storage
            .save_chunk(key, save(key, 9, SaveIntent::Update));
        assert_eq!(engine.sink.save_failed(key).kind, StorageErrorKind::Refused);
    }
    let report = engine.storage.shutdown();
    assert_eq!(report.chunks_written, 0);
    assert_eq!(
        fs::read(&region).unwrap(),
        before,
        "the region is untouched"
    );
}

#[test]
fn proto_slots_refuse_updates_and_accept_replace_proto() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let a = key(2, 2);
    let engine = Engine::with(1, |dir| {
        plant(dir, a.pos, &stored_root(a.pos, 5023, "minecraft:features"));
    });
    assert!(matches!(engine.load(a), ChunkLoadResult::NotFull(_)));
    engine.storage.save_chunk(a, save(a, 3, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Refused);
    // A refused update leaves the proto on disk.
    engine.flush(1);
    let stored = inspect::read_chunk_nbt(&engine.region_dir(), a.pos)
        .unwrap()
        .unwrap();
    assert_eq!(stored.string("Status"), Some("minecraft:features"));

    engine
        .storage
        .save_chunk(a, save(a, 4, SaveIntent::ReplaceProto));
    engine.flush(2);
    engine.assert_no_failures();
    assert_eq!(marker(&engine.load(a)), 4);
    let stored = inspect::read_chunk_nbt(&engine.region_dir(), a.pos)
        .unwrap()
        .unwrap();
    assert_eq!(stored.string("Status"), Some("minecraft:full"));
}

#[test]
fn a_pending_replace_proto_serves_loads_and_later_updates_are_written() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let a = key(5, 5);
    let b = key(6, 5);
    let engine = Engine::with(1, |dir| {
        plant(dir, a.pos, &stored_root(a.pos, 5023, "minecraft:features"));
        plant(dir, b.pos, &stored_root(b.pos, 5023, "minecraft:biomes"));
    });
    assert!(matches!(engine.load(a), ChunkLoadResult::NotFull(_)));
    assert!(matches!(engine.load(b), ChunkLoadResult::NotFull(_)));

    // A: the replacement is pending when the load arrives; an update after it is written.
    engine.park();
    engine
        .storage
        .save_chunk(a, save(a, 3, SaveIntent::ReplaceProto));
    engine.storage.load_chunk(a);
    engine.unpark();
    assert_eq!(marker(&engine.sink.loaded(a)), 3);
    engine.storage.save_chunk(a, save(a, 4, SaveIntent::Update));
    engine.flush(1);
    engine.assert_no_failures();
    assert_eq!(marker(&engine.load(a)), 4);

    // B: an update coalesced into a pending replacement keeps the replacement's intent.
    engine.park();
    engine
        .storage
        .save_chunk(b, save(b, 5, SaveIntent::ReplaceProto));
    engine.storage.save_chunk(b, save(b, 6, SaveIntent::Update));
    engine.unpark();
    engine.flush(2);
    engine.assert_no_failures();
    let stored = inspect::load_chunk(&engine.region_dir(), b.pos, overworld()).unwrap();
    assert_eq!(marker(&stored), 6);
}

#[test]
fn create_if_absent_never_replaces_a_pending_update() {
    let engine = Engine::new(1);
    let a = key(0, 1);
    engine.park();
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine
        .storage
        .save_chunk(a, save(a, 2, SaveIntent::CreateIfAbsent));
    engine.unpark();
    engine.flush(1);
    engine.assert_no_failures();
    assert_eq!(engine.storage.backlog(), StorageBacklog::default());
    let stored = inspect::load_chunk(&engine.region_dir(), a.pos, overworld()).unwrap();
    assert_eq!(marker(&stored), 1);
}

#[test]
fn create_if_absent_only_fills_empty_slots() {
    let engine = Engine::new(1);
    let (a, b) = (key(0, 0), key(1, 1));
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine.flush(1);

    // While a create-if-absent save for an occupied slot is pending, loads read the disk.
    engine.park();
    engine
        .storage
        .save_chunk(a, save(a, 2, SaveIntent::CreateIfAbsent));
    engine.storage.load_chunk(a);
    engine.unpark();
    assert_eq!(marker(&engine.sink.loaded(a)), 1);

    engine
        .storage
        .save_chunk(b, save(b, 3, SaveIntent::CreateIfAbsent));
    engine.flush(2);
    engine.assert_no_failures();
    assert_eq!(marker(&engine.load(a)), 1, "an occupied slot is kept");
    assert_eq!(marker(&engine.load(b)), 3, "an empty slot is filled");
    let report = engine.storage.shutdown();
    assert_eq!(report.chunks_written, 2);
}

#[test]
fn an_unreadable_region_is_corrupt_and_never_written() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let a = key(0, 0);
    let engine = Engine::with(1, |dir| {
        fs::create_dir_all(dir.join("r.0.0.mca")).unwrap();
    });
    match engine.load(a) {
        ChunkLoadResult::Corrupt { reason } => assert!(reason.starts_with("I/O"), "{reason}"),
        other => panic!("expected Corrupt, got {other:?}"),
    }
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Refused);
    engine.storage.shutdown();
    let region_dir = engine.region_dir();
    let entries: Vec<_> = fs::read_dir(&region_dir).unwrap().collect();
    assert_eq!(entries.len(), 1, "nothing else was created");
    let blocker = region_dir.join("r.0.0.mca");
    assert!(blocker.is_dir());
    assert_eq!(fs::read_dir(&blocker).unwrap().count(), 0);
}

#[test]
fn an_io_failure_is_kept_served_and_retried_once_at_close() {
    let engine = Engine::new(1);
    let a = key(4, 4);
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine.flush(1);

    engine
        .hook
        .once(FaultPoint::ChunkSave(a), FaultAction::IoError);
    engine.storage.save_chunk(a, save(a, 2, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Io);
    assert_eq!(
        marker(&engine.load(a)),
        2,
        "the failed save is served, not the disk copy"
    );
    let on_disk = inspect::load_chunk(&engine.region_dir(), a.pos, overworld()).unwrap();
    assert_eq!(marker(&on_disk), 1);

    let report = engine.storage.shutdown();
    assert_eq!(report.failures, 0, "the retry succeeded");
    assert_eq!(report.chunks_written, 2);
    let on_disk = inspect::load_chunk(&engine.region_dir(), a.pos, overworld()).unwrap();
    assert_eq!(marker(&on_disk), 2);
}

#[test]
fn a_write_that_always_fails_counts_as_a_failure_at_close() {
    let engine = Engine::new(1);
    let a = key(4, 4);
    engine
        .hook
        .always(FaultPoint::ChunkSave(a), FaultAction::IoError);
    engine.storage.save_chunk(a, save(a, 2, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Io);
    let report = engine.storage.shutdown();
    assert_eq!(report.failures, 1);
    assert_eq!(report.chunks_written, 0);
    assert_eq!(
        inspect::load_chunk(&engine.region_dir(), a.pos, overworld()).unwrap(),
        ChunkLoadResult::Missing
    );
}

#[test]
fn unencodable_saves_are_reported_and_not_retried() {
    let engine = Engine::new(1);
    let a = key(0, 0);
    let mut unencodable = chunk(a, 1);
    // A block entity type the registry does not know has no name to store.
    let unknown = BlockEntity {
        kind: u32::MAX,
        nbt: Compound::new(),
    };
    unencodable
        .block_entities_mut()
        .insert(LocalPos { y: 0, z: 0, x: 0 }, unknown);
    engine.storage.save_chunk(
        a,
        ChunkSave {
            chunk: Box::new(unencodable),
            game_time: 0,
            intent: SaveIntent::Update,
        },
    );
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Encode);
    assert_eq!(engine.load(a), ChunkLoadResult::Missing, "not kept");
    let report = engine.storage.shutdown();
    assert_eq!(report.failures, 0, "not retried");
    assert_eq!(report.chunks_written, 0);
}

/// The lines this process logs, on every thread.
fn process_log() -> Arc<Mutex<Vec<u8>>> {
    #[derive(Clone)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    static LOG: std::sync::OnceLock<Arc<Mutex<Vec<u8>>>> = std::sync::OnceLock::new();
    Arc::clone(LOG.get_or_init(|| {
        let lines = Lines(Arc::default());
        let writer = lines.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::set_global_default(subscriber).unwrap();
        lines.0
    }))
}

/// A chunk that stays too large is reported at its first failure only.
#[test]
fn a_chunk_that_stays_too_large_is_logged_once() {
    let log = process_log();
    let engine = Engine::new(1);
    let a = key(77, 78);
    engine
        .hook
        .always(FaultPoint::ChunkSave(a), FaultAction::TooLarge);
    for marker in 1..=3 {
        engine
            .storage
            .save_chunk(a, save(a, marker, SaveIntent::Update));
        assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::TooLarge);
    }
    let text = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    let lines = text
        .lines()
        .filter(|line| line.contains("Chunk [77, 78] cannot be saved"))
        .count();
    assert_eq!(lines, 1, "{text}");
}

/// One byte more than a stored string can hold, in 3-byte characters.
fn too_long_text() -> String {
    format!("{}x", "\u{20AC}".repeat(21_845))
}

/// A command longer than a stored string can hold is written empty; the chunk around it, with a
/// newer block and another block entity, is saved.
#[test]
fn a_chunk_with_a_too_long_command_is_saved_without_the_command() {
    let engine = Engine::new(1);
    let a = key(5, 5);
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine.flush(1);

    let mut edited = chunk(a, 2);
    let y = edited.min_y();
    for (x, id, block, nbt) in [
        (
            1u8,
            "minecraft:command_block",
            "minecraft:command_block",
            Compound::new()
                .with("Command", too_long_text())
                .with("SuccessCount", 3i32),
        ),
        (
            2,
            "minecraft:chest",
            "minecraft:chest",
            Compound::new().with("CustomName", "loot"),
        ),
    ] {
        let state = plank_data::blocks::default_state(block).unwrap();
        edited.set_block(usize::from(x), y, 0, state);
        let kind = static_registry("minecraft:block_entity_type")
            .and_then(|types| types.id_of(id))
            .unwrap();
        edited
            .block_entities_mut()
            .insert(LocalPos { y, z: 0, x }, BlockEntity { kind, nbt });
    }
    engine.storage.save_chunk(
        a,
        ChunkSave {
            chunk: Box::new(edited),
            game_time: 8,
            intent: SaveIntent::Update,
        },
    );
    engine.flush(2);
    engine.assert_no_failures();

    let result = engine.load(a);
    assert_eq!(marker(&result), 2, "the newer block is stored");
    let ChunkLoadResult::Loaded(stored) = result else {
        panic!("the chunk loads");
    };
    let entity = |x: u8| &stored.block_entities().live()[&LocalPos { y, z: 0, x }].nbt;
    assert_eq!(entity(1).string("Command"), Some(""));
    assert_eq!(entity(1).int("SuccessCount"), Some(3));
    assert_eq!(entity(2).string("CustomName"), Some("loot"));
    assert_eq!(engine.storage.shutdown().failures, 0);
}

/// The stored document of `key` in `folder` of the overworld, or of what was moved aside.
fn stored_in(engine: &Engine, base: &str, folder: &str, key: ChunkKey) -> Option<Compound> {
    let dir = engine
        .dir
        .join(base)
        .join("minecraft/overworld")
        .join(folder);
    if !dir.is_dir() {
        return None;
    }
    inspect::read_chunk_nbt(&dir, key.pos).unwrap()
}

/// The entity save of a chunk holding the entities with these ids.
fn entity_save(ids: &[i32]) -> EntitySave {
    EntitySave {
        entities: ids
            .iter()
            .map(|&id| {
                Compound::new()
                    .with("id", "minecraft:chest_minecart")
                    .with("UUID", Tag::IntArray(vec![0, 0, 0, id]))
            })
            .collect(),
        raw: None,
    }
}

/// The ids of the entities a load of `key` brings.
fn loaded_entities(engine: &Engine, key: ChunkKey) -> Vec<i32> {
    engine.storage.load_chunk(key);
    let completion = engine.sink.wait(
        "a chunk load",
        |c| matches!(c, IoCompletion::ChunkLoaded { key: k, .. } if *k == key),
    );
    let IoCompletion::ChunkLoaded { entities, .. } = completion else {
        panic!("unexpected {completion:?}");
    };
    match entities {
        EntityLoadResult::Missing => Vec::new(),
        EntityLoadResult::Loaded(loaded) => loaded
            .entities
            .iter()
            .map(|entity| match entity.get("UUID") {
                Some(Tag::IntArray(uuid)) => uuid[3],
                other => panic!("an entity without a UUID: {other:?}"),
            })
            .collect(),
        other => panic!("unexpected {other:?}"),
    }
}

/// A chunk whose save failed for good is not served from its older copy: that copy, its points
/// of interest and a copy of its entities are put aside.
#[test]
fn the_older_copy_of_a_chunk_that_cannot_be_saved_is_put_aside() {
    for (action, kind) in [
        (FaultAction::TooLarge, StorageErrorKind::TooLarge),
        (FaultAction::Panic, StorageErrorKind::Encode),
    ] {
        let engine = Engine::new(1);
        let a = key(5, 5);
        let b = key(6, 5);
        for k in [a, b] {
            engine.storage.save_chunk(k, save(k, 1, SaveIntent::Update));
            engine.storage.save_entities(k, entity_save(&[9]));
            change_poi(&engine, k);
        }
        engine.flush(1);

        engine.hook.once(FaultPoint::ChunkSave(a), action);
        engine.storage.save_chunk(a, save(a, 2, SaveIntent::Update));
        assert_eq!(engine.sink.save_failed(a).kind, kind);
        assert_eq!(engine.load(a), ChunkLoadResult::Missing, "{action:?}");
        assert_eq!(marker(&engine.load(b)), 1, "the next chunk is as it was");
        engine.flush(2);
        for folder in ["region", "poi", "entities"] {
            assert!(
                stored_in(&engine, "set_aside", folder, a).is_some(),
                "{folder} {action:?}"
            );
            assert!(stored_in(&engine, "set_aside", folder, b).is_none());
        }
        assert!(stored_in(&engine, "dimensions", "region", a).is_none());
        assert!(stored_in(&engine, "dimensions", "poi", a).is_none());
        assert_eq!(loaded_entities(&engine, a), [9], "they are the newest");

        // A later save that can be stored is stored.
        engine.storage.save_chunk(a, save(a, 3, SaveIntent::Update));
        engine.flush(3);
        assert_eq!(marker(&engine.load(a)), 3);
        assert_eq!(engine.storage.shutdown().failures, 0);
    }
}

/// The entity record of a chunk whose save failed for good is not served either: what left the
/// chunk and is stored elsewhere does not come back.
#[test]
fn entities_that_left_do_not_come_back_from_an_older_record() {
    for (action, kind) in [
        (FaultAction::Panic, StorageErrorKind::Encode),
        (FaultAction::TooLarge, StorageErrorKind::TooLarge),
    ] {
        let engine = Engine::new(1);
        let (a, b) = (key(5, 5), key(15, 5));
        for k in [a, b] {
            engine.storage.save_chunk(k, save(k, 1, SaveIntent::Update));
        }
        engine.storage.save_entities(a, entity_save(&[1, 2]));
        engine.flush(1);

        // 1 goes to the other chunk; the record of the first one fails.
        engine.hook.once(FaultPoint::EntitySave(a), action);
        engine.storage.save_entities(a, entity_save(&[2]));
        engine.storage.save_entities(b, entity_save(&[1]));
        let failure = engine.sink.wait("an entity save failure", |c| {
            matches!(c, IoCompletion::EntitySaveFailed { .. })
        });
        let IoCompletion::EntitySaveFailed { error, .. } = failure else {
            panic!("unexpected {failure:?}");
        };
        assert_eq!(error.kind, kind);
        assert_eq!(loaded_entities(&engine, a), [0i32; 0], "{action:?}");
        assert_eq!(loaded_entities(&engine, b), [1]);
        assert_eq!(marker(&engine.load(a)), 1, "the terrain is stored");
        assert!(stored_in(&engine, "set_aside", "entities", a).is_some());

        // The slot is open for a later save.
        engine.storage.save_entities(a, entity_save(&[2]));
        engine.flush(2);
        assert_eq!(loaded_entities(&engine, a), [2]);
        assert_eq!(engine.storage.shutdown().failures, 0);
    }
}

/// When the older copy cannot be moved, the save is held: loads are answered from it, the file
/// keeps what it had, and the next flush tries again.
#[test]
fn a_save_is_held_while_its_older_copy_cannot_be_put_aside() {
    for point in [
        FaultPoint::SetAside as fn(ChunkKey) -> FaultPoint,
        FaultPoint::ClearSetAside,
    ] {
        for action in [FaultAction::IoError, FaultAction::Panic] {
            let engine = Engine::new(1);
            let a = key(5, 5);
            engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
            engine.flush(1);

            engine
                .hook
                .once(FaultPoint::ChunkSave(a), FaultAction::Panic);
            engine.hook.once(point(a), action);
            engine.storage.save_chunk(a, save(a, 2, SaveIntent::Update));
            assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Io);
            assert_eq!(marker(&engine.load(a)), 2, "the held save is served");
            let on_disk = inspect::load_chunk(&engine.region_dir(), a.pos, overworld()).unwrap();
            assert_eq!(marker(&on_disk), 1, "nothing was taken from the file");

            engine.flush(2);
            assert_eq!(marker(&engine.load(a)), 2);
            let on_disk = inspect::load_chunk(&engine.region_dir(), a.pos, overworld()).unwrap();
            assert_eq!(marker(&on_disk), 2, "stored at the next flush");
            assert_eq!(engine.storage.shutdown().failures, 0);
        }
    }
}

/// A held save that cannot be stored at the flush either is given up once its older copy could
/// be moved: nothing is served then, and the failure is counted.
#[test]
fn a_held_save_is_given_up_when_its_older_copy_is_put_aside() {
    let engine = Engine::new(1);
    let a = key(5, 5);
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine.flush(1);

    engine
        .hook
        .always(FaultPoint::ChunkSave(a), FaultAction::Panic);
    engine
        .hook
        .once(FaultPoint::SetAside(a), FaultAction::IoError);
    engine.storage.save_chunk(a, save(a, 2, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Io);
    assert_eq!(marker(&engine.load(a)), 2, "the held save is served");
    assert_eq!(engine.storage.write_failures(), 0, "it is held");

    engine.flush(2);
    assert_eq!(engine.load(a), ChunkLoadResult::Missing);
    assert!(stored_in(&engine, "set_aside", "region", a).is_some());
    assert_eq!(engine.storage.write_failures(), 1);
}

/// A list that costs more memory than the quota of untrusted documents, in few bytes.
fn costly() -> Tag {
    Tag::List(vec![Tag::Byte(1); 16_000_000])
}

fn has_costly(entity: &Compound) -> bool {
    entity.list("plank_test").map(<[Tag]>::len) == Some(16_000_000)
}

/// What Plank stores it reads back, whatever it costs: a chunk and its entities, in both
/// versions.
#[test]
fn everything_stored_is_read_back_whatever_it_costs() {
    use plank_data::game_data::with_version;
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        with_version(version, || {
            let engine = Engine::new(1);
            let a = key(5, 5);
            let mut large = chunk(a, 1);
            let y = large.min_y();
            let chest = plank_data::blocks::default_state("minecraft:chest").unwrap();
            large.set_block(1, y, 0, chest);
            let kind = static_registry("minecraft:block_entity_type")
                .and_then(|types| types.id_of("minecraft:chest"))
                .unwrap();
            large.block_entities_mut().insert(
                LocalPos { y, z: 0, x: 1 },
                BlockEntity {
                    kind,
                    nbt: Compound::new().with("plank_test", costly()),
                },
            );
            engine.storage.save_chunk(
                a,
                ChunkSave {
                    chunk: Box::new(large),
                    game_time: 7,
                    intent: SaveIntent::Update,
                },
            );
            engine.flush(1);
            let ChunkLoadResult::Loaded(stored) = engine.load(a) else {
                panic!("{version:?}: the chunk loads");
            };
            assert!(has_costly(
                &stored.block_entities().live()[&LocalPos { y, z: 0, x: 1 }].nbt
            ));
            drop(stored);

            let mut entities = entity_save(&[1]);
            entities.entities[0].insert("plank_test", costly());
            engine.storage.save_entities(a, entities);
            engine.flush(2);
            assert_eq!(loaded_entities(&engine, a), [1], "{version:?}");

            engine.assert_no_failures();
            assert_eq!(engine.storage.shutdown().failures, 0);
        });
    }
}

/// A player file is read back whatever it costs: the last save, not the one before it.
#[test]
fn a_large_player_file_is_read_back() {
    use plank_data::game_data::with_version;
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        with_version(version, || {
            let engine = Engine::new(1);
            let uuid = Uuid::from_u128(0x77);
            for (slot, raw) in [
                (1, Compound::new()),
                (2, Compound::new().with("plank_test", costly())),
            ] {
                let mut save = player_save("Heavy", slot);
                save.raw = Some(Arc::new(raw));
                engine.storage.save_player(uuid, save);
            }
            engine.flush(3);
            engine.storage.load_player(PlayerLoadRequest {
                uuid,
                name: "Heavy".to_owned(),
                online_mode: false,
            });
            let PlayerLoadResult::Loaded(data) = engine.sink.player_loaded(uuid) else {
                panic!("{version:?}: the player loads");
            };
            assert_eq!(data.stored.selected_slot, 2, "{version:?}");
            drop(data);
            engine.assert_no_failures();
            assert_eq!(engine.storage.shutdown().failures, 0);
        });
    }
}

/// A player save that failed for any reason stands for the file until it can be written.
#[test]
fn a_player_save_that_panicked_is_served_and_retried() {
    let engine = Engine::new(1);
    let uuid = Uuid::from_u128(0x98);
    engine.storage.save_player(uuid, player_save("Heavy", 1));
    engine.flush(1);
    engine.hook.once(FaultPoint::Meta, FaultAction::Panic);
    engine.storage.save_player(uuid, player_save("Heavy", 2));
    engine.sink.wait("a player save failure", |c| {
        matches!(c, IoCompletion::PlayerSaveFailed { .. })
    });
    engine.storage.load_player(PlayerLoadRequest {
        uuid,
        name: "Heavy".to_owned(),
        online_mode: false,
    });
    match engine.sink.player_loaded(uuid) {
        PlayerLoadResult::Loaded(data) => assert_eq!(data.stored.selected_slot, 2),
        other => panic!("expected Loaded, got {other:?}"),
    }
    let report = engine.storage.shutdown();
    assert_eq!((report.failures, report.players_written), (0, 2));
}

/// A player save that still cannot be written when the server stops leaves the file as it was,
/// and the log names it.
#[test]
fn a_player_save_given_up_at_the_stop_names_its_file() {
    let log = process_log();
    let engine = Engine::new(1);
    let uuid = Uuid::from_u128(0x97);
    engine.storage.save_player(uuid, player_save("Heavy", 1));
    engine.flush(1);
    let file = WorldPaths::new(&engine.dir)
        .players_dir()
        .join(format!("{uuid}.dat"));
    let before = fs::read(&file).unwrap();
    engine.hook.always(FaultPoint::Meta, FaultAction::Panic);
    engine.storage.save_player(uuid, player_save("Heavy", 2));
    assert_eq!(engine.storage.shutdown().failures, 1);
    assert_eq!(fs::read(&file).unwrap(), before);
    let text = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    let line = format!(
        "The last save of player {uuid} could not be written; {} stays",
        file.display()
    );
    assert!(
        text.lines()
            .any(|l| l.contains("ERROR") && l.contains(&line)),
        "{text}"
    );
}

/// A player's save with this hotbar slot selected.
fn player_save(name: &str, selected_slot: i32) -> PlayerSave {
    PlayerSave {
        raw: None,
        fields: PlayerFields {
            dimension: LevelId::OVERWORLD,
            pos: [1.0, 2.0, 3.0],
            rotation: [0.0, 0.0],
            motion: [0.0; 3],
            fall_distance: 0.0,
            on_ground: false,
            game_type: 0,
            previous_game_type: None,
            abilities: StoredAbilities::default(),
            selected_slot,
            health_reset: false,
            items: None,
            recipe_book: None,
            stats_json: None,
            advancements_json: None,
        },
        name: name.to_owned(),
        world_uuid: None,
        login_ms: 1,
    }
}

#[test]
fn a_panicking_load_is_corrupt_and_the_worker_survives() {
    let engine = Engine::new(1);
    let (a, b) = (key(0, 0), key(1, 0));
    engine
        .hook
        .once(FaultPoint::ChunkLoad(a), FaultAction::Panic);
    match engine.load(a) {
        ChunkLoadResult::Corrupt { reason } => assert!(reason.contains("panic"), "{reason}"),
        other => panic!("expected Corrupt, got {other:?}"),
    }
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Refused);
    assert_eq!(engine.load(b), ChunkLoadResult::Missing);
    assert_eq!(engine.storage.backlog().dead_workers, 0);
}

#[test]
fn a_dead_worker_completes_synchronously_and_counts_lost_writes() {
    let engine = Engine::new(1);
    *engine.hook.save_delay.lock().unwrap() = Some(Duration::from_millis(100));
    let keys: Vec<ChunkKey> = (0..5).map(|x| key(x, 0)).collect();
    for &key in &keys {
        engine
            .storage
            .save_chunk(key, save(key, 1, SaveIntent::Update));
    }
    engine.storage.simulate_worker_death(0);
    wait_backlog(&engine.storage, "the worker to die", |b| {
        b.dead_workers == 1
    });
    assert_eq!(
        engine.storage.backlog().writes,
        0,
        "lost writes leave the backlog"
    );

    engine.sink.drain();
    let a = key(9, 9);
    engine.storage.load_chunk(a);
    let request = engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    let synchronous = engine.sink.drain();
    assert_eq!(
        synchronous,
        [
            IoCompletion::ChunkLoaded {
                key: a,
                result: ChunkLoadResult::Corrupt {
                    reason: "storage worker stopped".to_owned()
                },
                entities: plank_ports::EntityLoadResult::Corrupt {
                    reason: "storage worker stopped".to_owned()
                },
                poi: plank_ports::PoiLoadResult::Corrupt {
                    reason: "storage worker stopped".to_owned()
                },
            },
            IoCompletion::ChunkSaveFailed {
                key: a,
                request,
                error: StorageError::new(StorageErrorKind::Shutdown, "storage worker stopped")
            }
        ]
    );
    // A flush still completes (the meta worker is alive).
    engine.flush(3);

    let report = engine.storage.shutdown();
    assert!(report.lost_writes >= 2, "{report:?}");
    // The five queued saves, plus the save the dead worker refused (G11).
    assert_eq!(report.lost_writes + report.chunks_written, 6, "{report:?}");
}

#[test]
fn a_save_refused_by_a_dead_worker_is_counted_as_lost() {
    let engine = Engine::new(1);
    engine.storage.simulate_worker_death(0);
    wait_backlog(&engine.storage, "the worker to die", |b| {
        b.dead_workers == 1
    });
    let a = key(2, 2);
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Shutdown);
    let report = engine.storage.shutdown();
    assert_eq!(report.lost_writes, 1, "{report:?}");
    assert_eq!(report.chunks_written, 0);
}

#[test]
fn failed_saves_held_for_the_retry_are_lost_with_their_worker() {
    let engine = Engine::new(1);
    let a = key(3, 3);
    engine
        .hook
        .always(FaultPoint::ChunkSave(a), FaultAction::IoError);
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    assert_eq!(engine.sink.save_failed(a).kind, StorageErrorKind::Io);
    engine.storage.simulate_worker_death(0);
    wait_backlog(&engine.storage, "the worker to die", |b| {
        b.dead_workers == 1
    });
    let report = engine.storage.shutdown();
    assert_eq!(report.lost_writes, 1, "the held save is lost: {report:?}");
    assert_eq!(report.failures, 0, "never retried");
}

#[test]
fn submissions_racing_a_worker_death_always_complete() {
    // G11: whatever the interleaving of submitters and the dying worker, every load gets a
    // completion and the backlog ends empty (no job slips in after the final drain).
    for round in 0..20 {
        let engine = Engine::new(1);
        let submitted = 200;
        let storage = &engine.storage;
        thread::scope(|scope| {
            scope.spawn(|| {
                for i in 0..submitted {
                    storage.load_chunk(key(i, round));
                }
            });
            scope.spawn(|| storage.simulate_worker_death(0));
        });
        wait_backlog(storage, "the worker to die", |b| b.dead_workers == 1);
        let deadline = Instant::now() + TIMEOUT;
        let mut loaded = 0;
        loop {
            loaded += engine
                .sink
                .drain()
                .into_iter()
                .filter(|c| matches!(c, IoCompletion::ChunkLoaded { .. }))
                .count();
            if loaded == usize::try_from(submitted).unwrap() {
                break;
            }
            assert!(Instant::now() < deadline, "round {round}: a load was lost");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(storage.backlog().chunk_reads, 0, "round {round}");
    }
}

#[test]
fn a_player_save_is_seen_by_the_next_load() {
    let engine = Engine::new(1);
    let uuid = Uuid::from_u128(0x1234);
    let request = PlayerLoadRequest {
        uuid,
        name: "Tester".to_owned(),
        online_mode: false,
    };
    engine.storage.load_player(request.clone());
    assert_eq!(
        engine.sink.player_loaded(uuid),
        PlayerLoadResult::NotFound {
            side_files: SideFiles::default()
        }
    );

    let fields = PlayerFields {
        dimension: LevelId::OVERWORLD,
        pos: [100.5, -60.0, 100.5],
        rotation: [45.0, -10.0],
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
    };
    engine.storage.save_player(
        uuid,
        PlayerSave {
            raw: None,
            fields,
            name: "Tester".to_owned(),
            world_uuid: None,
            login_ms: 1,
        },
    );
    engine.storage.load_player(request);
    match engine.sink.player_loaded(uuid) {
        PlayerLoadResult::Loaded(data) => {
            assert_eq!(data.stored.pos, Some([100.5, -60.0, 100.5]));
            assert_eq!(data.stored.selected_slot, 3);
            assert_eq!(data.stored.game_type, Some(1));
        }
        other => panic!("expected Loaded, got {other:?}"),
    }
    let report = engine.storage.shutdown();
    assert_eq!(report.players_written, 1);
}

#[test]
fn a_failed_player_save_is_served_and_retried() {
    let engine = Engine::new(1);
    let uuid = Uuid::from_u128(0x99);
    engine.hook.once(FaultPoint::Meta, FaultAction::IoError);
    let fields = PlayerFields {
        dimension: LevelId::OVERWORLD,
        pos: [1.0, 2.0, 3.0],
        rotation: [0.0, 0.0],
        motion: [0.0; 3],
        fall_distance: 0.0,
        on_ground: false,
        game_type: 0,
        previous_game_type: None,
        abilities: StoredAbilities::default(),
        selected_slot: 0,
        health_reset: false,
        items: None,
        recipe_book: None,
        stats_json: None,
        advancements_json: None,
    };
    engine.storage.save_player(
        uuid,
        PlayerSave {
            raw: None,
            fields,
            name: "Flaky".to_owned(),
            world_uuid: None,
            login_ms: 1,
        },
    );
    let failure = engine.sink.wait("a player save failure", |c| {
        matches!(c, IoCompletion::PlayerSaveFailed { .. })
    });
    assert!(matches!(
        failure,
        IoCompletion::PlayerSaveFailed { error, .. } if error.kind == StorageErrorKind::Io
    ));
    engine.storage.load_player(PlayerLoadRequest {
        uuid,
        name: "Flaky".to_owned(),
        online_mode: false,
    });
    match engine.sink.player_loaded(uuid) {
        PlayerLoadResult::Loaded(data) => assert_eq!(data.stored.pos, Some([1.0, 2.0, 3.0])),
        other => panic!("expected Loaded, got {other:?}"),
    }
    let report = engine.storage.shutdown();
    assert_eq!(report.failures, 0);
    assert_eq!(report.players_written, 1);
    let file = WorldPaths::new(&engine.dir)
        .players_dir()
        .join(format!("{uuid}.dat"));
    assert!(file.is_file());
}

#[test]
fn level_saves_rotate_level_dat_into_level_dat_old() {
    let engine = Engine::new(1);
    let paths = WorldPaths::new(&engine.dir);
    let time = |path: &Path| {
        nbt_file::read_gzip_nbt(path)
            .unwrap()
            .unwrap()
            .compound("Data")
            .unwrap()
            .long("Time")
            .unwrap()
    };
    for (token, game_time) in [(1, 100), (2, 200)] {
        engine
            .storage
            .save_level(LevelSave::new(game_time, Vec::new(), GameMode::Creative));
        engine.flush(token);
    }
    engine.assert_no_failures();
    assert_eq!(time(&paths.level_dat()), 200);
    assert_eq!(time(&paths.level_dat_old()), 100);
    let report = engine.storage.shutdown();
    assert_eq!(report.level_writes, 2);
}

#[test]
fn a_failed_overworld_save_is_retried_at_shutdown_after_a_nether_save() {
    let engine = Engine::new(1);
    let paths = WorldPaths::new(&engine.dir);
    let time = |path: &Path| {
        nbt_file::read_gzip_nbt(path)
            .unwrap()
            .unwrap()
            .compound("Data")
            .unwrap()
            .long("Time")
            .unwrap()
    };
    engine
        .storage
        .save_level(LevelSave::new(100, Vec::new(), GameMode::Creative));
    engine.flush(1);
    engine.assert_no_failures();
    assert_eq!(time(&paths.level_dat()), 100);

    // The overworld save fails at the `level.dat` replacement (a folder stands in its
    // place); its values are merged into the documents but not written.
    let dat = paths.level_dat();
    fs::remove_file(&dat).unwrap();
    fs::create_dir(&dat).unwrap();
    engine
        .storage
        .save_level(LevelSave::new(111, Vec::new(), GameMode::Creative));
    let failure = engine.sink.wait("an overworld level save failure", |c| {
        matches!(c, IoCompletion::LevelSaveFailed { .. })
    });
    assert!(matches!(
        failure,
        IoCompletion::LevelSaveFailed { error } if error.kind == StorageErrorKind::Io
    ));

    // A successful save of another dimension must not cancel the retry above; its own
    // level data is written at once.
    let mut nether = LevelSave::new(222, Vec::new(), GameMode::Creative);
    nether.level = LevelId::NETHER;
    engine.storage.save_level(nether);
    engine.flush(2);
    let nether_file = paths
        .saved_data(
            plank_anvil::DataScope::Dimension(LevelId::NETHER),
            "paper:level_overrides",
        )
        .unwrap();
    let nether_doc = nbt_file::read_gzip_nbt(&nether_file)
        .unwrap()
        .unwrap_or_else(|| panic!("{} was not written", nether_file.display()));
    assert_eq!(
        nether_doc
            .compound("data")
            .unwrap()
            .long("game_time")
            .unwrap(),
        222
    );
    assert!(dat.is_dir(), "the failed overworld save wrote nothing yet");

    // With the obstruction gone, shutdown retries the failed overworld save.
    fs::remove_dir(&dat).unwrap();
    let report = engine.storage.shutdown();
    assert_eq!(report.failures, 0);
    assert!(dat.is_file(), "shutdown did not retry the overworld save");
    assert_eq!(time(&dat), 111);
}

#[test]
fn a_failed_map_save_is_retried_at_shutdown() {
    let engine = Engine::new(1);
    let map = WorldPaths::new(&engine.dir)
        .saved_data(plank_anvil::DataScope::Root, "minecraft:maps/0")
        .unwrap();
    // A folder in the file's place fails the write.
    fs::create_dir_all(map.join("in the way")).unwrap();
    engine.storage.save_maps(MapsSave {
        maps: vec![(0, Compound::new().with("scale", 1_i8))],
        last_map_id: Some(0),
    });
    engine.flush(1);
    fs::remove_dir_all(&map).unwrap();
    let report = engine.storage.shutdown();
    assert_eq!(report.failures, 0);
    assert!(map.is_file(), "shutdown did not write the map");
}

#[test]
fn a_flush_completes_under_continuous_saves() {
    let engine = Engine::new(2);
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            let mut marker = 1u16;
            while !stop.load(Ordering::SeqCst) {
                for x in 0..4 {
                    let key = key(x * 40, 0);
                    engine
                        .storage
                        .save_chunk(key, save(key, marker, SaveIntent::Update));
                }
                marker = marker % 1000 + 1;
                thread::sleep(Duration::from_millis(1));
            }
        });
        thread::sleep(Duration::from_millis(50));
        for token in 1..=3 {
            engine.flush(token);
        }
        stop.store(true, Ordering::SeqCst);
    });
    engine.assert_no_failures();
}

#[test]
fn the_backlog_drains_to_zero() {
    let engine = Engine::new(2);
    for x in 0..50 {
        let key = key(x, x);
        engine
            .storage
            .save_chunk(key, save(key, 1, SaveIntent::Update));
        engine.storage.load_chunk(key);
    }
    let backlog = engine.storage.backlog();
    assert!(backlog.writes <= 50 && backlog.chunk_reads <= 50);
    wait_backlog(&engine.storage, "an empty backlog", |b| {
        b == StorageBacklog::default()
    });
    for x in 0..50 {
        assert_eq!(marker(&engine.sink.loaded(key(x, x))), 1);
    }
}

#[test]
fn dropping_the_storage_pads_written_regions_and_unlocks() {
    let Engine {
        storage,
        sink,
        hook,
        dir,
        _temp,
    } = Engine::new(1);
    let a = key(0, 0);
    storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    storage.flush(1);
    sink.flushed(1);
    let region = region_dir(&dir).join("r.0.0.mca");
    assert_ne!(
        fs::metadata(&region).unwrap().len() % SECTOR_BYTES,
        0,
        "unpadded while open"
    );
    assert!(SessionLock::acquire(&dir).is_err(), "locked while running");
    drop(storage);
    assert_eq!(fs::metadata(&region).unwrap().len() % SECTOR_BYTES, 0);
    drop(SessionLock::acquire(&dir).unwrap());
    drop(hook);
}

#[test]
fn a_world_that_is_only_read_stays_byte_identical() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let (temp, dir) = common::copy_fixture("worlds/flat").unwrap();
    let before = snapshot(&dir);
    let engine = Engine::open(temp, dir.clone(), 2, |_| {});
    let slots = inspect::chunk_slots(&engine.region_dir()).unwrap();
    assert!(slots.len() >= 4, "{slots:?}");
    let mut full = 0;
    for &(pos, _) in &slots {
        match engine.load(ChunkKey::overworld(pos)) {
            ChunkLoadResult::Loaded(_) => full += 1,
            ChunkLoadResult::NotFull(_) => {}
            other => panic!("chunk {pos:?}: {other:?}"),
        }
    }
    assert!(full >= 4);
    for (name, uuid) in [
        ("DiffJoin", "201f0b0e-bde0-323f-9155-8fbd93ba7e75"),
        ("Bot04", "05c509a1-4bd3-3c50-be6a-1186f5ad3ddf"),
    ] {
        let uuid = Uuid::parse_str(uuid).unwrap();
        engine.storage.load_player(PlayerLoadRequest {
            uuid,
            name: name.to_owned(),
            online_mode: false,
        });
        assert!(matches!(
            engine.sink.player_loaded(uuid),
            PlayerLoadResult::Loaded(_)
        ));
    }
    engine.flush(1);
    let report = engine.storage.shutdown();
    assert_eq!(report.chunks_written, 0);
    assert_eq!(snapshot(&dir), before);
}

#[test]
fn rewriting_full_chunks_keeps_them_semantically_equal() {
    let (temp, dir) = common::copy_fixture("worlds/flat").unwrap();
    let region_dir = region_dir(&dir);
    let slots = inspect::chunk_slots(&region_dir).unwrap();
    let before: Vec<(ChunkPos, Compound)> = slots
        .iter()
        .map(|&(pos, _)| {
            (
                pos,
                inspect::read_chunk_nbt(&region_dir, pos).unwrap().unwrap(),
            )
        })
        .collect();
    let full = before
        .iter()
        .filter(|(_, root)| root.string("Status") == Some("minecraft:full"))
        .count();

    let report = inspect::rewrite_full_chunks(&region_dir, overworld(), None).unwrap();
    assert_eq!(report.rewritten, full);
    assert_eq!(report.rewritten + report.skipped, slots.len());
    for (pos, old) in &before {
        let new = inspect::read_chunk_nbt(&region_dir, *pos).unwrap().unwrap();
        assert!(
            same(&Tag::Compound(old.clone()), &Tag::Compound(new)),
            "chunk {pos:?} changed"
        );
    }

    // The engine still loads every rewritten chunk.
    let engine = Engine::open(temp, dir, 1, |_| {});
    for (pos, old) in &before {
        if old.string("Status") == Some("minecraft:full") {
            assert!(matches!(
                engine.load(ChunkKey::overworld(*pos)),
                ChunkLoadResult::Loaded(_)
            ));
        }
    }
}

#[test]
fn overlapping_slots_are_never_relocated_or_written() {
    let (a, b) = (key(0, 0), key(1, 0));
    let engine = Engine::with(1, |dir| {
        for (key, marker) in [(a, 1), (b, 2)] {
            let ctx = CodecContext {
                dimension: overworld(),
                source: dir,
            };
            let root = codec::encode_chunk(&chunk(key, marker), 0, &ctx).unwrap();
            plant(dir, key.pos, &root);
        }
        // Point B's header entry at A's record: both entries now overlap (R2).
        let path = dir.join("r.0.0.mca");
        let mut bytes = fs::read(&path).unwrap();
        let entry_a: [u8; 4] = bytes[0..4].try_into().unwrap();
        bytes[4..8].copy_from_slice(&entry_a);
        fs::write(&path, bytes).unwrap();
    });
    let region = engine.region_dir().join("r.0.0.mca");
    let before = fs::read(&region).unwrap();

    // A's own record is still readable in its protected slot.
    assert_eq!(marker(&engine.load(a)), 1);
    // B's slot holds A's chunk: corrupt, not relocated.
    match engine.load(b) {
        ChunkLoadResult::Corrupt { reason } => {
            assert!(reason.contains("holds chunk [0, 0]"), "{reason}");
        }
        other => panic!("expected Corrupt, got {other:?}"),
    }
    for key in [a, b] {
        engine
            .storage
            .save_chunk(key, save(key, 9, SaveIntent::Update));
        assert_eq!(engine.sink.save_failed(key).kind, StorageErrorKind::Refused);
    }
    engine.storage.shutdown();
    assert_eq!(fs::read(&region).unwrap(), before);
}

// --- chunks that still wait for their below-zero retrogen ------------------------------------

/// A chunk as the upgrade of an old world leaves it: the blocks a player built (a diamond
/// block and a chest holding three diamonds), an unfinished `status` and `record` under the
/// key `name`.
fn upgraded_chunk(key: ChunkKey, status: &str, name: &str, record: Tag) -> Compound {
    let mut content = chunk(key, pending_diamond_block());
    let y = content.min_y();
    let chest = plank_data::blocks::default_state("minecraft:chest").unwrap();
    content.set_block(1, y, 0, chest);
    let ctx = CodecContext {
        dimension: overworld(),
        source: Path::new("built"),
    };
    let mut root = codec::encode_chunk(&content, 7, &ctx).unwrap();
    let diamonds = Compound::new()
        .with("Slot", 0i8)
        .with("id", "minecraft:diamond")
        .with("count", 3i32);
    root.insert(
        "block_entities",
        Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("id", "minecraft:chest")
                .with("x", key.pos.x * 16 + 1)
                .with("y", y)
                .with("z", key.pos.z * 16)
                .with("Items", Tag::List(vec![Tag::Compound(diamonds)])),
        )]),
    );
    root.insert("Status", status);
    root.insert(name, record);
    root
}

/// The POI record of that chunk: one bed.
fn upgraded_poi(key: ChunkKey) -> Compound {
    let home = Compound::new()
        .with(
            "pos",
            Tag::IntArray(vec![key.pos.x * 16 + 2, -64, key.pos.z * 16]),
        )
        .with("type", "minecraft:home")
        .with("free_tickets", 1i32);
    let section = Compound::new()
        .with("Valid", 1i8)
        .with("Records", Tag::List(vec![Tag::Compound(home)]));
    Compound::new()
        .with("DataVersion", 5023i32)
        .with("Sections", Compound::new().with("-4", section))
}

/// The entity record of that chunk: one armor stand.
fn upgraded_entities(key: ChunkKey) -> Compound {
    let stand = Compound::new()
        .with("id", "minecraft:armor_stand")
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(f64::from(key.pos.x * 16) + 3.5),
                Tag::Double(-60.0),
                Tag::Double(f64::from(key.pos.z * 16) + 3.5),
            ]),
        );
    Compound::new()
        .with("DataVersion", 5023i32)
        .with("Position", Tag::IntArray(vec![key.pos.x, key.pos.z]))
        .with("Entities", Tag::List(vec![Tag::Compound(stand)]))
}

/// A chunk whose 26.4 upgrade is pending (a `retrogen` record, readable or not, or a biome
/// container with one entry per block) is never written: its chunk, POI and entity records
/// keep their bytes whatever the game asks storage to save. Runs in 26.4 mode, so this test
/// binary relies on nextest's per-test process for `game_data::install`.
#[test]
fn a_chunk_waiting_for_its_26_4_upgrade_is_never_written() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let engine = Engine::with(1, |region| {
        let world = region.parent().unwrap();
        for folder in ["region", "poi", "entities"] {
            fs::create_dir_all(world.join(folder)).unwrap();
        }
        for (index, (key, status, record)) in [
            (key(2, 3), "minecraft:empty", Tag::Compound(Compound::new())),
            // A record that is there but unreadable protects the chunk too.
            (key(3, 3), "minecraft:terrain", Tag::Int(7)),
            (
                key(4, 3),
                "minecraft:noise_biomes",
                Tag::Compound(Compound::new().with("target_status", "minecraft:full")),
            ),
            // A FULL chunk still holding 64-cell noise biomes and no retrogen: the biome
            // rule alone protects it (the 26.4 biomes step would need its neighbours).
            (key(5, 3), "minecraft:full", Tag::Compound(Compound::new())),
        ]
        .into_iter()
        .enumerate()
        {
            let mut root = upgraded_chunk(key, status, "retrogen", record);
            // The running version's status key.
            root.remove("Status");
            root.insert("status", status);
            if index != 3
                && let Some(record) = root.remove("below_zero_retrogen")
            {
                root.insert("retrogen", record);
            }
            if index == 2 || index == 3 {
                // A pre-26.4 biome container: two entries, 64 cells (one long at one bit).
                if let Some(Tag::List(sections)) = root.get_mut("sections")
                    && let Some(Tag::Compound(section)) = sections
                        .iter_mut()
                        .find(|s| matches!(s, Tag::Compound(c) if c.byte("Y") == Some(-4)))
                {
                    section.insert(
                        "biomes",
                        Compound::new()
                            .with(
                                "palette",
                                Tag::List(vec![
                                    Tag::from("minecraft:plains"),
                                    Tag::from("minecraft:desert"),
                                ]),
                            )
                            .with("data", Tag::LongArray(vec![0i64; 1])),
                    );
                }
            }
            plant(region, key.pos, &root);
            plant(&world.join("poi"), key.pos, &upgraded_poi(key));
            plant(&world.join("entities"), key.pos, &upgraded_entities(key));
        }
    });
    let world = engine.region_dir().parent().unwrap().to_path_buf();
    let stored = || ["region", "poi", "entities"].map(|folder| snapshot(&world.join(folder)));
    let before = stored();

    for key in [key(2, 3), key(3, 3), key(4, 3), key(5, 3)] {
        let intent = match engine.load(key) {
            ChunkLoadResult::NotFull(_) => SaveIntent::ReplaceProto,
            _ => SaveIntent::Update,
        };
        engine.storage.save_chunk(key, save(key, 1, intent));
        engine.storage.save_entities(key, EntitySave::clear());
        engine.storage.invalidate_poi(
            key,
            PoiInvalidation {
                changed: vec![BlockPos::new(key.pos.x * 16 + 2, -64, key.pos.z * 16)],
            },
        );
        engine.storage.save_poi(
            key,
            PoiSave {
                sections: vec![PoiSectionSave {
                    y: -4,
                    valid: true,
                    records: Vec::new(),
                }],
            },
        );
    }
    engine.flush(1);
    let report = engine.storage.shutdown();
    assert_eq!(report.chunks_written, 0);
    assert!(
        stored() == before,
        "the region, POI and entity files are unchanged"
    );
}

/// The `below_zero_retrogen` the data fixer writes for a finished chunk.
fn retrogen_record() -> Tag {
    Tag::Compound(Compound::new().with("target_status", "minecraft:spawn"))
}

/// A chunk with a pending below-zero retrogen holds what players built in 1.17. Plank does not
/// run that step, so it must leave the chunk, its POI record and its entities as they are,
/// whatever the game asks it to save.
#[test]
fn a_chunk_waiting_for_its_below_zero_retrogen_is_never_written() {
    stays_untouched(
        "below_zero_retrogen",
        &[
            (key(2, 2), "minecraft:empty", retrogen_record()),
            (key(3, 2), "minecraft:features", retrogen_record()),
            // A record that is there but unreadable protects the chunk too.
            (key(4, 2), "minecraft:empty", Tag::Compound(Compound::new())),
            (key(5, 2), "minecraft:empty", Tag::Int(7)),
        ],
    );
}

/// A chunk from before 1.13 whose light was not finished comes out of the upgrade as an
/// unfinished chunk over the blocks players built. In the nether and the end it has no
/// retrogen, only its `UpgradeData`, which no newly generated chunk has.
#[test]
fn an_unfinished_chunk_with_upgrade_data_is_never_written() {
    let record = || {
        Tag::Compound(
            Compound::new()
                .with("Sides", 0i8)
                .with("Indices", Compound::new()),
        )
    };
    stays_untouched(
        "UpgradeData",
        &[
            (key(2, 2), "minecraft:terrain", record()),
            (key(3, 2), "minecraft:features", record()),
            (key(4, 2), "minecraft:initialize_light", record()),
            (key(5, 2), "minecraft:terrain", Tag::Int(7)),
            (
                key(6, 2),
                "minecraft:features",
                Tag::Compound(Compound::new()),
            ),
        ],
    );
}

/// A corrupt chunk keeps its POI record: the points of the terrain shown in its place must not
/// replace those of the chunk, which may be readable again later.
#[test]
fn the_poi_record_of_a_corrupt_chunk_is_never_written() {
    let a = key(2, 2);
    let engine = Engine::with(1, |region| {
        let poi = region.parent().unwrap().join("poi");
        fs::create_dir_all(region).unwrap();
        fs::create_dir_all(&poi).unwrap();
        plant(
            region,
            a.pos,
            &stored_root(a.pos, 5023, "minecraft:no_such_status"),
        );
        plant(&poi, a.pos, &upgraded_poi(a));
    });
    let poi = engine.region_dir().parent().unwrap().join("poi");
    let before = snapshot(&poi);
    assert!(matches!(engine.load(a), ChunkLoadResult::Corrupt { .. }));
    change_poi(&engine, a);
    engine.flush(1);
    engine.storage.shutdown();
    assert!(snapshot(&poi) == before, "the POI file is unchanged");
}

/// The entities of a chunk were saved while it was in use. If it cannot be read when it loads
/// again, the save that still waits is written all the same.
#[test]
fn an_entity_save_made_before_its_chunk_became_unreadable_is_written() {
    let a = key(2, 2);
    let engine = Engine::new(1);
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine.flush(1);

    engine
        .hook
        .once(FaultPoint::ChunkLoad(a), FaultAction::IoError);
    engine.park();
    let Some(Tag::List(stands)) = upgraded_entities(a).remove("Entities") else {
        panic!("the record has entities");
    };
    let entities = stands
        .into_iter()
        .filter_map(|stand| match stand {
            Tag::Compound(stand) => Some(stand),
            _ => None,
        })
        .collect();
    engine.storage.load_chunk(a);
    engine.storage.save_entities(
        a,
        EntitySave {
            entities,
            raw: None,
        },
    );
    engine.unpark();
    assert!(matches!(
        engine.sink.loaded(a),
        ChunkLoadResult::Corrupt { .. }
    ));
    engine.flush(2);
    engine.assert_no_failures();
    engine.storage.shutdown();
    let folder = engine.region_dir().parent().unwrap().join("entities");
    let stored = inspect::read_chunk_nbt(&folder, a.pos).unwrap().unwrap();
    assert_eq!(stored.list("Entities").map(<[Tag]>::len), Some(1));
}

/// Asks storage to invalidate and to replace the POI section of [`upgraded_poi`].
fn change_poi(engine: &Engine, key: ChunkKey) {
    engine.storage.invalidate_poi(
        key,
        PoiInvalidation {
            changed: vec![BlockPos::new(key.pos.x * 16 + 2, -64, key.pos.z * 16)],
        },
    );
    engine.storage.save_poi(
        key,
        PoiSave {
            sections: vec![PoiSectionSave {
                y: -4,
                valid: true,
                records: Vec::new(),
            }],
        },
    );
}

/// Plants each case (its status and its record under the root key `name`) with a POI and an
/// entity record, has the game's answer to the load and every other save stored, and checks
/// that the three files are unchanged.
fn stays_untouched(name: &str, cases: &[(ChunkKey, &str, Tag)]) {
    let engine = Engine::with(1, |region| {
        let world = region.parent().unwrap();
        for folder in ["region", "poi", "entities"] {
            fs::create_dir_all(world.join(folder)).unwrap();
        }
        for (key, status, record) in cases {
            let root = upgraded_chunk(*key, status, name, record.clone());
            plant(region, key.pos, &root);
            plant(&world.join("poi"), key.pos, &upgraded_poi(*key));
            plant(&world.join("entities"), key.pos, &upgraded_entities(*key));
        }
    });
    let world = engine.region_dir().parent().unwrap().to_path_buf();
    let stored = || ["region", "poi", "entities"].map(|folder| snapshot(&world.join(folder)));
    let before = stored();

    for (key, ..) in cases {
        // What the game does with the answer: an unfinished chunk is generated anew and
        // replaces the record.
        let intent = match engine.load(*key) {
            ChunkLoadResult::NotFull(_) => SaveIntent::ReplaceProto,
            _ => SaveIntent::Update,
        };
        engine.storage.save_chunk(*key, save(*key, 1, intent));
        engine.storage.save_entities(*key, EntitySave::clear());
        change_poi(&engine, *key);
    }
    engine.flush(1);
    let report = engine.storage.shutdown();
    assert_eq!(report.chunks_written, 0);
    assert!(
        stored() == before,
        "the region, POI and entity files are unchanged"
    );
}

// --- gates audit: chunks with a pending retrogen (26.4) --------------------------------------

/// A block no generated or empty chunk has at the place the tests look at.
fn pending_diamond_block() -> u16 {
    plank_data::blocks::default_state("minecraft:diamond_block").unwrap()
}

/// A finished chunk as the running version stores it: a diamond block at the bottom and a
/// chest holding three diamonds beside it.
fn built_chunk(key: ChunkKey) -> Compound {
    let mut content = chunk(key, pending_diamond_block());
    let y = content.min_y();
    let chest = plank_data::blocks::default_state("minecraft:chest").unwrap();
    content.set_block(1, y, 0, chest);
    let ctx = CodecContext {
        dimension: overworld(),
        source: Path::new("built"),
    };
    let mut root = codec::encode_chunk(&content, 7, &ctx).unwrap();
    let diamonds = Compound::new()
        .with("Slot", 0i8)
        .with("id", "minecraft:diamond")
        .with("count", 3i32);
    root.insert(
        "block_entities",
        Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("id", "minecraft:chest")
                .with("x", key.pos.x * 16 + 1)
                .with("y", y)
                .with("z", key.pos.z * 16)
                .with("Items", Tag::List(vec![Tag::Compound(diamonds)])),
        )]),
    );
    root
}

/// The POI record of that chunk.
fn built_poi(key: ChunkKey, data_version: i32) -> Compound {
    let home = Compound::new()
        .with(
            "pos",
            Tag::IntArray(vec![key.pos.x * 16 + 2, -64, key.pos.z * 16]),
        )
        .with("type", "minecraft:home")
        .with("free_tickets", 1i32);
    let section = Compound::new()
        .with("Valid", 1i8)
        .with("Records", Tag::List(vec![Tag::Compound(home)]));
    Compound::new()
        .with("DataVersion", data_version)
        .with("Sections", Compound::new().with("-4", section))
}

/// Loads `key`, saves it the way the game does (a chunk storage calls unfinished is generated
/// anew and replaces the record), loads it again and tells what is left of the build:
/// `(the diamond block, the items in the chest, the POI record)`.
fn left_after_load_and_save(engine: &Engine, key: ChunkKey) -> (bool, usize, bool) {
    let save = match engine.load(key) {
        ChunkLoadResult::Loaded(chunk) => ChunkSave {
            chunk,
            game_time: 8,
            intent: SaveIntent::Update,
        },
        ChunkLoadResult::NotFull(_) => save(key, 1, SaveIntent::ReplaceProto),
        other => panic!("the record is valid 26.4 data: {other:?}"),
    };
    engine.storage.save_chunk(key, save);
    engine.flush(1);
    engine.assert_no_failures();
    let ChunkLoadResult::Loaded(chunk) = engine.load(key) else {
        panic!("the saved chunk loads");
    };
    let items = chunk
        .block_entities()
        .live()
        .values()
        .filter_map(|entity| entity.nbt.list("Items"))
        .map(<[Tag]>::len)
        .sum();
    let poi_dir = engine.region_dir().parent().unwrap().join("poi");
    let poi = inspect::read_chunk_nbt(&poi_dir, key.pos).unwrap();
    (
        chunk.block(0, chunk.min_y(), 0) == pending_diamond_block(),
        items,
        poi.is_some(),
    )
}

/// Gates audit, world damage: the upgrade gives a finished 26.3 chunk the status
/// `noise_biomes` and a pending retrogen that only redoes the biomes, as the official fixer
/// does. The server must keep what was built there.
#[test]
fn gates_an_upgraded_chunk_keeps_its_blocks_chest_and_poi() {
    use plank_anvil::world_copy::{self, Incompatibility};
    use plank_data::GameVersion;
    use plank_data::game_data::{install, with_version};

    plank_mojang::testing::install_registries().expect("official server jar");
    install(GameVersion::V26_4);
    let a = key(2, 2);
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("world");
    with_version(GameVersion::V26_3, || {
        let options = AnvilOptions::new(old.clone(), "world".into(), new_world_options());
        drop(open_world(options).unwrap());
        let region = region_dir(&old);
        let poi = region.parent().unwrap().join("poi");
        fs::create_dir_all(&region).unwrap();
        fs::create_dir_all(&poi).unwrap();
        plant(&region, a.pos, &built_chunk(a));
        plant(&poi, a.pos, &built_poi(a, 5023));
    });
    let upgraded = temp.path().join("world_v2");
    let reason = Incompatibility::GameVersion(world_copy::GameVersion {
        stored: 5023,
        supported: 5141,
    });
    world_copy::copy_world(&old, &upgraded, &reason).unwrap();

    let engine = Engine::open(temp, upgraded, 1, |_| {});
    assert_eq!(
        left_after_load_and_save(&engine, a),
        (true, 1, true),
        "(block, chest items, POI record) after one load and save in 26.4 mode"
    );
}

/// Gates audit, world damage: the same record in a world Plank did not upgrade. Vanilla 26.4
/// stores it when it upgrades a world ahead of time or saves a chunk before its retrogen ends.
/// This world is opened in place, so there is no copy to go back to.
#[test]
fn gates_a_26_4_chunk_with_a_pending_retrogen_keeps_its_blocks_chest_and_poi() {
    use plank_data::GameVersion;
    use plank_data::game_data::install;

    install(GameVersion::V26_4);
    let a = key(2, 2);
    let engine = Engine::with(1, |region| {
        let mut root = built_chunk(a);
        root.insert("status", "minecraft:noise_biomes");
        root.insert(
            "retrogen",
            Compound::new()
                .with(
                    "statuses_to_rerun",
                    Tag::List(vec![Tag::from("minecraft:biomes")]),
                )
                .with("target_status", "minecraft:full"),
        );
        let Some(Tag::List(sections)) = root.get_mut("sections") else {
            panic!("the chunk has sections");
        };
        for section in sections.iter_mut() {
            if let Tag::Compound(section) = section
                && let Some(biomes) = section.remove("biomes")
            {
                section.insert("noise_biomes", biomes);
            }
        }
        let poi = region.parent().unwrap().join("poi");
        fs::create_dir_all(region).unwrap();
        fs::create_dir_all(&poi).unwrap();
        plant(region, a.pos, &root);
        plant(&poi, a.pos, &built_poi(a, 5141));
    });
    assert_eq!(
        left_after_load_and_save(&engine, a),
        (true, 1, true),
        "(block, chest items, POI record) after one load and save in 26.4 mode"
    );
}

// --- gates audit: the biome container of a 26.4 section --------------------------------------

/// A biome container as vanilla stores it for `entries` cells: the lower half plains, the upper
/// half desert (one bit per cell, 64 cells per long).
fn two_biomes(entries: usize) -> Compound {
    let longs = entries / 64;
    let data = (0..longs)
        .map(|index| match (longs, index) {
            (1, _) => i64::from_ne_bytes(0xFFFF_FFFF_0000_0000u64.to_ne_bytes()),
            (_, index) if index < longs / 2 => 0,
            _ => -1,
        })
        .collect();
    Compound::new()
        .with(
            "palette",
            Tag::List(vec![
                Tag::from("minecraft:plains"),
                Tag::from("minecraft:desert"),
            ]),
        )
        .with("data", Tag::LongArray(data))
}

/// The biome container of the lowest section of a stored chunk.
fn lowest_biomes(root: &Compound) -> Compound {
    let Some(Tag::List(sections)) = root.get("sections") else {
        panic!("the chunk has sections");
    };
    sections
        .iter()
        .find_map(|section| match section {
            Tag::Compound(section) if section.byte("Y") == Some(-4) => section.compound("biomes"),
            _ => None,
        })
        .expect("the lowest section has biomes")
        .clone()
}

/// A finished chunk of the running version whose lowest section holds `biomes`.
fn chunk_with_biomes(key: ChunkKey, biomes: &Compound) -> Compound {
    let mut root = built_chunk(key);
    let Some(Tag::List(sections)) = root.get_mut("sections") else {
        panic!("the chunk has sections");
    };
    for section in sections.iter_mut() {
        if let Tag::Compound(section) = section
            && section.byte("Y") == Some(-4)
        {
            section.insert("biomes", biomes.clone());
        }
    }
    root
}

/// Gates audit: since 26.4 the `biomes` of a section hold one entry per block (4096); only
/// `noise_biomes` keeps one per 4x4x4 cell. A chunk the official server saved at a biome border
/// must load, and keep its biomes when it is saved again.
#[test]
fn gates_a_26_4_section_with_two_biomes_is_read_and_kept() {
    use plank_data::GameVersion;
    use plank_data::game_data::install;

    install(GameVersion::V26_4);
    let a = key(2, 2);
    let ctx = CodecContext {
        dimension: overworld(),
        source: Path::new("official"),
    };
    let official = two_biomes(4096);
    let chunk = match codec::decode_chunk(chunk_with_biomes(a, &official), a.pos, &ctx) {
        ChunkLoadResult::Loaded(chunk) => chunk,
        other => panic!("a chunk of the official 26.4 server does not load: {other:?}"),
    };
    let saved = codec::encode_chunk(&chunk, 8, &ctx).unwrap();
    assert_eq!(lowest_biomes(&saved), official);
}

/// Gates audit: the other direction. The official 26.4 reader takes one bit per entry for two
/// biomes and 4096 entries, so it wants 64 longs; any other length fails the whole chunk, which
/// it then generates anew.
#[test]
fn gates_a_26_4_section_with_two_biomes_is_written_with_one_entry_per_block() {
    use plank_data::GameVersion;
    use plank_data::game_data::{install, with_version};

    install(GameVersion::V26_4);
    let a = key(2, 2);
    let ctx = CodecContext {
        dimension: overworld(),
        source: Path::new("border"),
    };
    // A chunk at a biome border, as the game holds it in memory.
    let chunk = with_version(GameVersion::V26_3, || {
        match codec::decode_chunk(chunk_with_biomes(a, &two_biomes(64)), a.pos, &ctx) {
            ChunkLoadResult::Loaded(chunk) => chunk,
            other => panic!("a 26.3 chunk with two biomes loads: {other:?}"),
        }
    });
    let saved = codec::encode_chunk(&chunk, 8, &ctx).unwrap();
    let biomes = lowest_biomes(&saved);
    let Some(Tag::LongArray(data)) = biomes.get("data") else {
        panic!("two biomes need data: {biomes:?}");
    };
    assert_eq!(
        data.len(),
        64,
        "longs of one bit for each of the 4096 blocks"
    );
}

/// How many lines of `log` say the disk is nearly full.
fn low_space_lines(log: &Mutex<Vec<u8>>) -> usize {
    String::from_utf8(log.lock().unwrap().clone())
        .unwrap()
        .lines()
        .filter(|line| {
            line.contains("Low disk space! Might not be able to save the world. (63 MiB free in ")
        })
        .count()
}

/// A write that fails once is tried again at the flush and is then no failure; the nearly
/// full disk is logged once, not at every failure.
#[test]
fn a_write_that_succeeds_at_the_flush_is_no_failure_and_a_full_disk_is_logged_once() {
    let log = process_log();
    let engine = Engine::new(1);
    let a = key(3, 4);
    *engine.hook.free_space.lock().unwrap() = Some((64 << 20) - 1);
    engine
        .hook
        .once(FaultPoint::ChunkSave(a), FaultAction::IoError);
    engine.storage.save_chunk(a, save(a, 9, SaveIntent::Update));
    engine.flush(1);
    assert_eq!(engine.storage.write_failures(), 0);
    assert_eq!(engine.storage.held_writes(), 0);
    assert_eq!(marker(&engine.load(a)), 9);
    engine.hook.once(FaultPoint::Meta, FaultAction::IoError);
    engine
        .storage
        .save_level(LevelSave::new(100, Vec::new(), GameMode::Creative));
    engine.flush(2);
    assert_eq!(engine.storage.held_writes(), 0);
    assert_eq!(low_space_lines(&log), 1);
}

/// Saves one of each kind of write: a chunk, its entities and points, a player, the level
/// and a map.
fn save_one_of_each(engine: &Engine, a: ChunkKey) {
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine.storage.save_entities(
        a,
        EntitySave {
            entities: vec![Compound::new().with("id", "minecraft:item")],
            raw: None,
        },
    );
    engine.storage.save_poi(
        a,
        PoiSave {
            sections: vec![PoiSectionSave {
                y: -4,
                valid: true,
                records: Vec::new(),
            }],
        },
    );
    engine.storage.save_player(
        Uuid::from_u128(0x77),
        PlayerSave {
            raw: None,
            fields: PlayerFields {
                dimension: LevelId::OVERWORLD,
                pos: [1.0, 2.0, 3.0],
                rotation: [0.0, 0.0],
                motion: [0.0; 3],
                fall_distance: 0.0,
                on_ground: false,
                game_type: 0,
                previous_game_type: None,
                abilities: StoredAbilities::default(),
                selected_slot: 0,
                health_reset: false,
                items: None,
                recipe_book: None,
                stats_json: None,
                advancements_json: None,
            },
            name: "Gone".to_owned(),
            world_uuid: None,
            login_ms: 1,
        },
    );
    engine
        .storage
        .save_level(LevelSave::new(100, Vec::new(), GameMode::Creative));
    engine.storage.save_maps(MapsSave {
        maps: vec![(0, Compound::new().with("scale", 1_i8))],
        last_map_id: Some(0),
    });
}

/// Writes nobody submits again stay held, and every flush counts them, until one gets them on
/// disk: chunk, entities, points, player, level and map alike.
#[test]
fn every_held_write_is_counted_at_each_flush_until_it_is_on_disk() {
    let engine = Engine::new(1);
    let a = key(3, 4);
    for point in [
        FaultPoint::ChunkSave(a),
        FaultPoint::EntitySave(a),
        FaultPoint::PoiSave(a),
        FaultPoint::Meta,
    ] {
        engine.hook.always(point, FaultAction::IoError);
    }
    save_one_of_each(&engine, a);
    for token in 1..=2 {
        engine.flush(token);
        assert_eq!(engine.storage.held_writes(), 6, "flush {token}");
        assert_eq!(engine.storage.write_failures(), 0);
    }
    engine.hook.clear_always();
    engine.flush(3);
    assert_eq!(engine.storage.held_writes(), 0);
    assert_eq!(engine.storage.write_failures(), 0);
    assert_eq!(marker(&engine.load(a)), 1);
    assert_eq!(engine.storage.shutdown().failures, 0);
}

/// The entities a new chunk carries are held like a failed entity save.
#[test]
fn failed_generated_entities_are_held() {
    let engine = Engine::new(1);
    let a = key(2, 2);
    engine
        .hook
        .always(FaultPoint::EntitySave(a), FaultAction::IoError);
    let mut save = save(a, 1, SaveIntent::CreateIfAbsent);
    save.chunk
        .set_generated_entities(vec![Compound::new().with("id", "minecraft:villager")]);
    engine.storage.save_chunk(a, save);
    engine.flush(1);
    assert_eq!(engine.storage.held_writes(), 1);
    engine.hook.clear_always();
    engine.flush(2);
    assert_eq!(engine.storage.held_writes(), 0);
}

/// A new chunk's terrain save that carries an animal.
fn save_with_animal(key: ChunkKey) -> ChunkSave {
    let mut save = save(key, 1, SaveIntent::CreateIfAbsent);
    save.chunk
        .set_generated_entities(vec![Compound::new().with("id", "minecraft:villager")]);
    save
}

/// The stored entity record of the chunk at `key`.
fn entity_record(engine: &Engine, key: ChunkKey) -> Option<Compound> {
    let folder = engine.region_dir().parent().unwrap().join("entities");
    inspect::read_chunk_nbt(&folder, key.pos).unwrap()
}

/// The animals of a held terrain save are gone once the game has saved the chunk's entities:
/// writing the terrain later does not bring them back.
#[test]
fn a_held_terrain_save_does_not_bring_back_the_entities_saved_since() {
    let engine = Engine::new(1);
    let a = key(2, 2);
    engine
        .hook
        .always(FaultPoint::ChunkSave(a), FaultAction::IoError);
    engine.storage.save_chunk(a, save_with_animal(a));
    engine.flush(1);
    assert_eq!(engine.storage.held_writes(), 1);
    assert_eq!(marker(&engine.load(a)), 1);
    engine.storage.save_entities(a, EntitySave::clear());
    engine.hook.clear_always();
    engine.flush(2);
    assert_eq!(engine.storage.held_writes(), 0);
    assert_eq!(marker(&engine.load(a)), 1);
    assert_eq!(entity_record(&engine, a), None);
}

/// The slot then holds the entity save and nothing of what the chunk was generated with.
#[test]
fn a_held_terrain_save_leaves_a_newer_entity_save_as_it_is() {
    let engine = Engine::new(1);
    let a = key(2, 2);
    engine
        .hook
        .always(FaultPoint::ChunkSave(a), FaultAction::IoError);
    let mut generated = save_with_animal(a);
    generated.chunk.set_generated_entities(vec![
        Compound::new().with("id", "minecraft:villager"),
        Compound::new().with("id", "minecraft:cow"),
    ]);
    engine.storage.save_chunk(a, generated);
    engine.flush(1);
    engine.storage.save_entities(
        a,
        EntitySave {
            entities: vec![Compound::new().with("id", "minecraft:cow")],
            raw: None,
        },
    );
    engine.hook.clear_always();
    engine.flush(2);
    assert_eq!(engine.storage.held_writes(), 0);
    let record = entity_record(&engine, a).expect("the entity save");
    let ids: Vec<&Tag> = record.list("Entities").unwrap().iter().collect();
    let cow = Tag::Compound(Compound::new().with("id", "minecraft:cow"));
    assert_eq!(ids, [&cow]);
}

/// The same when the entity save arrives while the terrain save still waits.
#[test]
fn a_waiting_terrain_save_loses_its_entities_to_a_newer_entity_save() {
    let engine = Engine::new(1);
    let a = key(2, 2);
    engine
        .hook
        .once(FaultPoint::ChunkSave(a), FaultAction::IoError);
    engine.park();
    engine.storage.save_chunk(a, save_with_animal(a));
    engine.storage.save_entities(a, EntitySave::clear());
    engine.unpark();
    engine.flush(1);
    assert_eq!(engine.storage.held_writes(), 0);
    assert_eq!(marker(&engine.load(a)), 1);
    assert_eq!(entity_record(&engine, a), None);
}

/// A region that cannot be synced counts: its data may not be on disk.
#[test]
fn a_failed_region_sync_is_a_failed_write() {
    let engine = Engine::new(1);
    let a = key(3, 4);
    engine
        .hook
        .always(FaultPoint::RegionSync, FaultAction::IoError);
    engine.storage.save_chunk(a, save(a, 1, SaveIntent::Update));
    engine.flush(1);
    assert!(engine.storage.write_failures() >= 1);
    assert_eq!(engine.storage.held_writes(), 0);
}

/// A level save asks for the free space; 64 MiB are enough and say nothing.
#[test]
fn a_level_save_reports_less_than_64_mib_and_nothing_at_64() {
    let log = process_log();
    let engine = Engine::new(1);
    let level = || LevelSave::new(100, Vec::new(), GameMode::Creative);
    *engine.hook.free_space.lock().unwrap() = Some(64 << 20);
    engine.storage.save_level(level());
    engine.flush(1);
    assert!(!String::from_utf8_lossy(&log.lock().unwrap()).contains("Low disk space"));
    *engine.hook.free_space.lock().unwrap() = Some((64 << 20) - 1);
    engine.storage.save_level(level());
    engine.flush(2);
    assert_eq!(low_space_lines(&log), 1);
    assert_eq!(engine.storage.write_failures(), 0);
}
