//! POI records (`poi/r.X.Z.mca`) through the storage engine (ADR 0010, M7 design D11).
//!
//! * A section holding a block Plank changed is rewritten `Valid:0b`, losing the records at
//!   changed positions and keeping the others; other sections and keys are untouched.
//! * A chunk without a POI record, or with one Plank refuses, is left alone (no file is
//!   created, no byte changes).
//! * A chunk Plank regenerates over a proto chunk loses its POI record.

// Helpers outside `#[test]` functions fail loudly, like the tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use plank_anvil::region::region_file_name;
use plank_anvil::{
    AnvilOptions, AnvilStorage, NewWorldOptions, RegionCompression, WorldPaths, inspect, open_world,
};
use plank_data::dimension::dimension_type;
use plank_nbt::{Compound, Tag};
use plank_ports::{
    ChunkKey, ChunkLoadResult, ChunkSave, FlatSettings, IoCompletion, IoCompletionSink, LevelId,
    PoiInvalidation, SaveIntent, WorldStorage,
};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode};
use plank_world::Chunk;
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(60);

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

    fn failures(&self) -> Vec<IoCompletion> {
        std::mem::take(&mut *self.items.lock().unwrap())
            .into_iter()
            .filter(|c| {
                matches!(
                    c,
                    IoCompletion::PoiSaveFailed { .. } | IoCompletion::ChunkSaveFailed { .. }
                )
            })
            .collect()
    }
}

struct Engine {
    storage: AnvilStorage,
    sink: Arc<Sink>,
    dir: PathBuf,
    _temp: TempDir,
}

impl Engine {
    fn new(plant: impl FnOnce(&Path)) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("world");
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

    fn poi_dir(&self) -> PathBuf {
        folder(&self.dir, "poi")
    }

    fn flush(&self, token: u64) {
        self.storage.flush(token);
        self.sink.wait(
            "a flush",
            |c| matches!(c, IoCompletion::Flushed { token: t } if *t == token),
        );
        let failures = self.sink.failures();
        assert!(failures.is_empty(), "unexpected failures: {failures:?}");
    }
}

fn folder(world: &Path, name: &str) -> PathBuf {
    WorldPaths::new(world)
        .dimension_dir(LevelId::OVERWORLD)
        .join(name)
}

fn plant(dir: &Path, pos: ChunkPos, root: &Compound) {
    std::fs::create_dir_all(dir).unwrap();
    inspect::write_raw_chunk_nbt(dir, pos, RegionCompression::Zlib, root).unwrap();
}

fn record(x: i32, y: i32, z: i32, kind: &str) -> Tag {
    Tag::Compound(
        Compound::new()
            .with("free_tickets", 0i32)
            .with("pos", Tag::IntArray(vec![x, y, z]))
            .with("type", kind),
    )
}

/// A POI record of chunk (0, 0) as vanilla stores one: a bed and a bell in section 4, a
/// workstation in section -1.
fn poi_root(data_version: i32) -> Compound {
    let section = |records: Vec<Tag>| {
        Compound::new()
            .with("Records", Tag::List(records))
            .with("Valid", true)
    };
    Compound::new()
        .with(
            "Sections",
            Compound::new()
                .with(
                    "4",
                    section(vec![
                        record(1, 70, 2, "minecraft:home"),
                        record(3, 71, 4, "minecraft:meeting"),
                    ]),
                )
                .with("-1", section(vec![record(5, -10, 6, "minecraft:armorer")])),
        )
        .with("DataVersion", data_version)
}

fn invalidate(engine: &Engine, pos: ChunkPos, changed: &[BlockPos]) {
    engine.storage.invalidate_poi(
        ChunkKey::overworld(pos),
        PoiInvalidation {
            changed: changed.to_vec(),
        },
    );
}

#[test]
fn edited_sections_are_rewritten_invalid() {
    let origin = ChunkPos::new(0, 0);
    let engine = Engine::new(|world| plant(&folder(world, "poi"), origin, &poi_root(5023)));
    // Two invalidations of the same chunk accumulate.
    invalidate(&engine, origin, &[BlockPos::new(1, 70, 2)]);
    invalidate(
        &engine,
        origin,
        &[BlockPos::new(9, 75, 9), BlockPos::new(0, 200, 0)],
    );
    engine.flush(1);

    let root = inspect::read_chunk_nbt(&engine.poi_dir(), origin)
        .unwrap()
        .unwrap();
    let sections = root.compound("Sections").unwrap();
    let edited = sections.compound("4").unwrap();
    assert_eq!(edited.get("Valid"), Some(&Tag::Byte(0)));
    assert_eq!(
        edited.list("Records").unwrap(),
        [record(3, 71, 4, "minecraft:meeting")]
    );
    let untouched = poi_root(5023);
    assert_eq!(
        sections.compound("-1"),
        untouched.compound("Sections").unwrap().compound("-1")
    );
    assert!(sections.compound("12").is_none(), "no section is created");
    assert_eq!(root.int("DataVersion"), Some(5023));
    let keys: Vec<&str> = root.iter().map(|(k, _)| k).collect();
    assert_eq!(keys, ["Sections", "DataVersion"], "key order is kept");
}

#[test]
fn records_plank_cannot_use_are_left_alone() {
    let refused = ChunkPos::new(0, 0);
    let elsewhere = ChunkPos::new(5, 5);
    let engine = Engine::new(|world| plant(&folder(world, "poi"), refused, &poi_root(3000)));
    let before = inspect::read_chunk_bytes(&engine.poi_dir(), refused)
        .unwrap()
        .unwrap();
    invalidate(&engine, refused, &[BlockPos::new(1, 70, 2)]);
    // A chunk without a record in the same region, and one in a region that does not exist.
    invalidate(&engine, elsewhere, &[BlockPos::new(81, 70, 81)]);
    invalidate(
        &engine,
        ChunkPos::new(64, 64),
        &[BlockPos::new(1024, 70, 1024)],
    );
    // Changes that touch no stored section rewrite nothing either.
    engine.flush(1);
    assert_eq!(
        inspect::read_chunk_bytes(&engine.poi_dir(), refused)
            .unwrap()
            .unwrap(),
        before
    );
    assert!(
        inspect::read_raw_record(&engine.poi_dir(), elsewhere)
            .unwrap()
            .is_none()
    );
    assert!(
        !engine
            .poi_dir()
            .join(region_file_name(ChunkPos::new(64, 64)))
            .exists()
    );
}

#[test]
fn an_unchanged_valid_state_is_not_rewritten() {
    let origin = ChunkPos::new(0, 0);
    let engine = Engine::new(|world| plant(&folder(world, "poi"), origin, &poi_root(5023)));
    // A position in section 0, which has no entry: nothing to invalidate.
    invalidate(&engine, origin, &[BlockPos::new(2, 3, 4)]);
    engine.flush(1);
    assert_eq!(
        inspect::read_chunk_nbt(&engine.poi_dir(), origin)
            .unwrap()
            .unwrap(),
        poi_root(5023)
    );
}

#[test]
fn a_regenerated_proto_chunk_loses_its_poi_record() {
    let pos = ChunkPos::new(2, 3);
    let engine = Engine::new(|world| {
        let proto = Compound::new()
            .with("DataVersion", 5023i32)
            .with("xPos", pos.x)
            .with("zPos", pos.z)
            .with("Status", "minecraft:features");
        plant(
            &WorldPaths::new(world).region_dir(LevelId::OVERWORLD),
            pos,
            &proto,
        );
        plant(&folder(world, "poi"), pos, &poi_root(5023));
    });
    let key = ChunkKey::overworld(pos);
    engine.storage.load_chunk(key);
    let loaded = engine.sink.wait(
        "a chunk load",
        |c| matches!(c, IoCompletion::ChunkLoaded { key: k, .. } if *k == key),
    );
    assert!(matches!(
        loaded,
        IoCompletion::ChunkLoaded {
            result: ChunkLoadResult::NotFull(_),
            ..
        }
    ));
    let dimension = dimension_type("minecraft:overworld").unwrap();
    engine.storage.save_chunk(
        key,
        ChunkSave {
            chunk: Box::new(Chunk::empty(pos, dimension, 0)),
            game_time: 1,
            intent: SaveIntent::ReplaceProto,
        },
    );
    engine.flush(1);
    assert!(
        inspect::read_raw_record(&engine.poi_dir(), pos)
            .unwrap()
            .is_none()
    );
    // An ordinary update afterwards does not need a POI record either.
    engine.storage.save_chunk(
        key,
        ChunkSave {
            chunk: Box::new(Chunk::empty(pos, dimension, 0)),
            game_time: 2,
            intent: SaveIntent::Update,
        },
    );
    engine.flush(2);
}
