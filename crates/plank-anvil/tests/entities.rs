//! Entity chunks (`entities/r.X.Z.mca`) through the storage engine (ADR 0010, M7 design D27).
//!
//! * Paper's entity chunks load with their terrain and, saved back unchanged, are written byte
//!   for byte as Paper stored them (the NBT payload; compression is Plank's own).
//! * Saves follow the chunk rules on their own slot: read-your-writes, coalescing, one clear
//!   for an empty list (never creating a region file), and no write over a slot that could not
//!   be read.
//! * A pregenerated chunk (a create-if-absent save) carrying the entities its structures
//!   spawned gets them as its entity record (M12 layer 7), unless the slot is taken.

// Helpers outside `#[test]` functions fail loudly, like the tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use plank_anvil::region::{OpenMode, RegionFile, SlotState, region_file_name};
use plank_anvil::{
    AnvilOptions, AnvilStorage, NewWorldOptions, RegionCompression, WorldPaths, inspect, open_world,
};
use plank_nbt::{Compound, Tag};
use plank_ports::{
    ChunkKey, ChunkLoadResult, ChunkSave, EntityLoadResult, EntitySave, FlatSettings, IoCompletion,
    IoCompletionSink, LevelId, SaveIntent, StorageErrorKind, StoredEntities, WorldStorage,
};
use plank_types::{ChunkPos, Difficulty, GameMode};
use plank_world::Chunk;
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(60);

fn key(x: i32, z: i32) -> ChunkKey {
    ChunkKey::overworld(ChunkPos::new(x, z))
}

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

    fn drain(&self) -> Vec<IoCompletion> {
        std::mem::take(&mut *self.items.lock().unwrap())
    }
}

/// A started engine; the storage drops (shuts down) before the folder.
struct Engine {
    storage: AnvilStorage,
    sink: Arc<Sink>,
    dir: PathBuf,
    _temp: TempDir,
}

impl Engine {
    /// A new, empty world; `plant` may write files into the world folder first.
    fn new(plant: impl FnOnce(&Path)) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("world");
        Self::start(temp, dir, plant)
    }

    /// A copy of the flat fixture world (written by Paper).
    fn flat() -> Self {
        let (temp, dir) = common::copy_fixture("worlds/flat").unwrap();
        Self::start(temp, dir, |_| {})
    }

    fn start(temp: TempDir, dir: PathBuf, plant: impl FnOnce(&Path)) -> Self {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut options = AnvilOptions::new(
            dir.clone(),
            "world".into(),
            NewWorldOptions {
                seed: 1,
                game_mode: GameMode::Creative,
                difficulty: Difficulty::Normal,
                hardcore: false,
                preset: plank_anvil::WorldPreset::Flat(FlatSettings::classic()),
                generate_structures: false,
                spawn_y: -60,
            },
        );
        options.io_threads = 1;
        let opened = open_world(options).unwrap();
        plant(&dir);
        let sink = Arc::new(Sink::default());
        let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
        Self {
            storage,
            sink,
            dir,
            _temp: temp,
        }
    }

    fn entities_dir(&self) -> PathBuf {
        entities_dir(&self.dir)
    }

    fn load(&self, key: ChunkKey) -> (ChunkLoadResult, EntityLoadResult) {
        self.storage.load_chunk(key);
        match self.sink.wait(
            "a chunk load",
            |c| matches!(c, IoCompletion::ChunkLoaded { key: k, .. } if *k == key),
        ) {
            IoCompletion::ChunkLoaded {
                result, entities, ..
            } => (result, entities),
            other => panic!("unexpected {other:?}"),
        }
    }

    fn entities(&self, key: ChunkKey) -> EntityLoadResult {
        self.load(key).1
    }

    fn flush(&self, token: u64) {
        self.storage.flush(token);
        self.sink.wait(
            "a flush",
            |c| matches!(c, IoCompletion::Flushed { token: t } if *t == token),
        );
    }

    fn assert_no_failures(&self) {
        let failures: Vec<IoCompletion> = self
            .sink
            .drain()
            .into_iter()
            .filter(|c| matches!(c, IoCompletion::EntitySaveFailed { .. }))
            .collect();
        assert!(failures.is_empty(), "unexpected failures: {failures:?}");
    }
}

fn entities_dir(world: &Path) -> PathBuf {
    WorldPaths::new(world)
        .dimension_dir(LevelId::OVERWORLD)
        .join("entities")
}

fn loaded(result: EntityLoadResult) -> StoredEntities {
    match result {
        EntityLoadResult::Loaded(stored) => *stored,
        other => panic!("expected loaded entities, got {other:?}"),
    }
}

fn item(age: i16) -> Compound {
    Compound::new()
        .with("id", "minecraft:item")
        .with("Age", age)
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:stone")
                .with("count", 1i32),
        )
}

fn record(pos: ChunkPos, data_version: i32, entities: Vec<Compound>) -> Compound {
    Compound::new()
        .with("DataVersion", data_version)
        .with(
            "Entities",
            Tag::List(entities.into_iter().map(Tag::Compound).collect()),
        )
        .with("Position", Tag::IntArray(vec![pos.x, pos.z]))
}

fn plant(world: &Path, pos: ChunkPos, root: &Compound) {
    let dir = entities_dir(world);
    std::fs::create_dir_all(&dir).unwrap();
    inspect::write_raw_chunk_nbt(&dir, pos, RegionCompression::Zlib, root).unwrap();
}

#[test]
fn paper_entity_chunks_round_trip_byte_identically() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let engine = Engine::flat();
    let dir = engine.entities_dir();
    let slots = inspect::chunk_slots(&dir).unwrap();
    let present: Vec<ChunkPos> = slots
        .iter()
        .filter(|(_, state)| *state == SlotState::Present)
        .map(|(pos, _)| *pos)
        .collect();
    assert!(!present.is_empty(), "the fixture stores entities");
    let before: Vec<Vec<u8>> = present
        .iter()
        .map(|pos| inspect::read_chunk_bytes(&dir, *pos).unwrap().unwrap())
        .collect();

    let mut total = 0;
    for pos in &present {
        let stored = loaded(engine.entities(key(pos.x, pos.z)));
        total += stored.entities.len();
        engine.storage.save_entities(
            key(pos.x, pos.z),
            EntitySave {
                entities: stored.entities,
                raw: Some(stored.raw),
            },
        );
    }
    assert!(total > 0, "the fixture's entity chunks hold entities");
    engine.flush(1);
    engine.assert_no_failures();

    for (pos, original) in present.iter().zip(&before) {
        let written = inspect::read_chunk_bytes(&dir, *pos).unwrap().unwrap();
        assert!(
            written == *original,
            "the entities of chunk {pos} changed when saved unchanged"
        );
    }
    // Loading them again gives the same entities.
    for pos in &present {
        let again = loaded(engine.entities(key(pos.x, pos.z)));
        let root = inspect::read_chunk_nbt(&dir, *pos).unwrap().unwrap();
        assert_eq!(again.entities.len(), root.list("Entities").unwrap().len());
    }
}

#[test]
fn paper_entity_chunks_load_with_every_key() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let engine = Engine::flat();
    let dir = engine.entities_dir();
    let (pos, _) = *inspect::chunk_slots(&dir)
        .unwrap()
        .iter()
        .find(|(_, state)| *state == SlotState::Present)
        .unwrap();
    let root = inspect::read_chunk_nbt(&dir, pos).unwrap().unwrap();
    let (_, entities) = engine.load(key(pos.x, pos.z));
    let stored = loaded(entities);
    let expected: Vec<&Compound> = root
        .list("Entities")
        .unwrap()
        .iter()
        .map(|t| t.as_compound().unwrap())
        .collect();
    assert_eq!(stored.entities.iter().collect::<Vec<_>>(), expected);
    // The root keeps every other key, with an empty list in the entities' place.
    let raw_keys: Vec<&str> = stored.raw.iter().map(|(k, _)| k).collect();
    let root_keys: Vec<&str> = root.iter().map(|(k, _)| k).collect();
    assert_eq!(raw_keys, root_keys);
    assert_eq!(stored.raw.get("Entities"), Some(&Tag::List(Vec::new())));
}

#[test]
fn entities_without_terrain_are_loaded() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let pos = ChunkPos::new(3, 4);
    let engine = Engine::new(|world| {
        plant(world, pos, &record(pos, 5023, vec![item(1)]));
    });
    let (terrain, entities) = engine.load(key(3, 4));
    assert_eq!(terrain, ChunkLoadResult::Missing);
    assert_eq!(loaded(entities).entities, [item(1)]);
}

/// A generated chunk at `pos` carrying `entities` (what a structure spawned), as pregeneration
/// hands it to storage.
fn create_with_entities(engine: &Engine, pos: ChunkPos, entities: Vec<Compound>) {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    let mut chunk = Chunk::empty(pos, dimension, 0);
    chunk.set_generated_entities(entities);
    engine.storage.save_chunk(
        ChunkKey::new(LevelId::OVERWORLD, pos),
        ChunkSave {
            chunk: Box::new(chunk),
            game_time: 0,
            intent: SaveIntent::CreateIfAbsent,
        },
    );
}

#[test]
fn pregenerated_structure_entities_become_the_entity_record() {
    let villager = Compound::new()
        .with("id", "minecraft:villager")
        .with("Pos", Tag::List(vec![Tag::Double(40.5); 3]));
    let taken = ChunkPos::new(3, 3);
    let engine = Engine::new(|world| plant(world, taken, &record(taken, 5023, vec![item(7)])));
    let fresh = ChunkPos::new(2, 2);
    create_with_entities(&engine, fresh, vec![villager.clone()]);
    create_with_entities(&engine, taken, vec![villager.clone()]);
    engine.flush(1);
    engine.assert_no_failures();

    let stored = loaded(engine.entities(key(fresh.x, fresh.z)));
    let [entity] = stored.entities.as_slice() else {
        panic!("one entity expected: {:?}", stored.entities);
    };
    assert_eq!(entity.string("id"), Some("minecraft:villager"));
    assert!(matches!(entity.get("UUID"), Some(Tag::IntArray(ints)) if ints.len() == 4));
    let root = inspect::read_chunk_nbt(&engine.entities_dir(), fresh)
        .unwrap()
        .unwrap();
    assert_eq!(root.get("Position"), Some(&Tag::IntArray(vec![2, 2])));
    // A slot that already holds entities is left alone.
    assert_eq!(
        loaded(engine.entities(key(taken.x, taken.z))).entities,
        [item(7)]
    );
}

#[test]
fn saves_are_read_back_coalesced_and_cleared_once() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let engine = Engine::new(|_| {});
    let a = key(1, 1);
    assert_eq!(engine.entities(a), EntityLoadResult::Missing);
    // Two saves before the worker writes: the latest wins; a load reads it back.
    engine.storage.save_entities(
        a,
        EntitySave {
            entities: vec![item(1)],
            raw: None,
        },
    );
    engine.storage.save_entities(
        a,
        EntitySave {
            entities: vec![item(1), item(2)],
            raw: None,
        },
    );
    assert_eq!(loaded(engine.entities(a)).entities, [item(1), item(2)]);
    engine.flush(1);
    engine.assert_no_failures();
    let dir = engine.entities_dir();
    let root = inspect::read_chunk_nbt(&dir, a.pos).unwrap().unwrap();
    let keys: Vec<&str> = root.iter().map(|(k, _)| k).collect();
    assert_eq!(keys, ["DataVersion", "Entities", "Position"]);
    assert_eq!(root.get("Position"), Some(&Tag::IntArray(vec![1, 1])));
    assert_eq!(root.int("DataVersion"), Some(5023));
    let stored = loaded(engine.entities(a));
    assert_eq!(stored.entities, [item(1), item(2)]);

    // An empty list clears the slot.
    engine.storage.save_entities(a, EntitySave::clear());
    assert_eq!(
        engine.entities(a),
        EntityLoadResult::Missing,
        "read your writes"
    );
    engine.flush(2);
    engine.assert_no_failures();
    let slots = inspect::chunk_slots(&dir).unwrap();
    assert!(slots.iter().all(|(pos, _)| *pos != a.pos), "{slots:?}");
    assert_eq!(engine.entities(a), EntityLoadResult::Missing);

    // Clearing a chunk whose region does not exist creates nothing.
    let far = key(100, 100);
    engine.storage.save_entities(far, EntitySave::clear());
    engine.flush(3);
    engine.assert_no_failures();
    assert!(!dir.join(region_file_name(far.pos)).exists());
}

#[test]
fn a_cleared_slot_keeps_the_other_records_of_its_region() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let a = ChunkPos::new(0, 0);
    let b = ChunkPos::new(1, 0);
    let engine = Engine::new(|world| {
        plant(world, a, &record(a, 5023, vec![item(1)]));
        plant(world, b, &record(b, 5023, vec![item(2)]));
    });
    let dir = engine.entities_dir();
    let b_before = inspect::read_chunk_bytes(&dir, b).unwrap().unwrap();
    assert_eq!(loaded(engine.entities(key(0, 0))).entities, [item(1)]);
    engine.storage.save_entities(key(0, 0), EntitySave::clear());
    engine.flush(1);
    engine.assert_no_failures();
    assert!(inspect::read_raw_record(&dir, a).unwrap().is_none());
    assert_eq!(
        inspect::read_chunk_bytes(&dir, b).unwrap().unwrap(),
        b_before
    );
}

#[test]
fn unreadable_entity_chunks_are_never_written() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let refused = ChunkPos::new(0, 0);
    let damaged = ChunkPos::new(1, 0);
    let engine = Engine::new(|world| {
        plant(world, refused, &record(refused, 4000, vec![item(1)]));
        // A record whose payload is not NBT.
        let dir = entities_dir(world);
        let compressed = RegionCompression::Zlib.compress(b"not nbt at all").unwrap();
        let mut region =
            RegionFile::open(&dir.join(region_file_name(damaged)), OpenMode::ReadWrite)
                .unwrap()
                .unwrap();
        region
            .write(damaged, RegionCompression::Zlib, &compressed, 1)
            .unwrap();
        region.close().unwrap();
    });
    let dir = engine.entities_dir();
    let before = [
        inspect::read_chunk_bytes(&dir, refused).unwrap().unwrap(),
        inspect::read_chunk_bytes(&dir, damaged).unwrap().unwrap(),
    ];
    assert_eq!(
        engine.entities(key(0, 0)),
        EntityLoadResult::Refused {
            data_version: Some(4000)
        }
    );
    assert!(matches!(
        engine.entities(key(1, 0)),
        EntityLoadResult::Corrupt { .. }
    ));
    for pos in [refused, damaged] {
        let k = key(pos.x, pos.z);
        engine.storage.save_entities(
            k,
            EntitySave {
                entities: vec![item(9)],
                raw: None,
            },
        );
        engine.storage.save_entities(k, EntitySave::clear());
        match engine.sink.wait(
            "an entity save failure",
            |c| matches!(c, IoCompletion::EntitySaveFailed { key: f, .. } if *f == k),
        ) {
            IoCompletion::EntitySaveFailed { error, .. } => {
                assert_eq!(error.kind, StorageErrorKind::Refused);
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    engine.flush(1);
    assert_eq!(
        [
            inspect::read_chunk_bytes(&dir, refused).unwrap().unwrap(),
            inspect::read_chunk_bytes(&dir, damaged).unwrap().unwrap(),
        ],
        before
    );
}
