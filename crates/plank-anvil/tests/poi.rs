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

use plank_anvil::fault::{FaultAction, FaultHook, FaultPoint};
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
        Self::with_hook(plant, None)
    }

    fn with_hook(plant: impl FnOnce(&Path), hook: Option<Arc<dyn FaultHook>>) -> Self {
        plank_mojang::testing::install_registries().expect("official server jar");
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
        options.fault_hook = hook;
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
    plank_mojang::testing::install_registries().expect("official server jar");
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
    plank_mojang::testing::install_registries().expect("official server jar");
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

// --- M11e PO: authoritative sections --------------------------------------------------------

use plank_anvil::poi::{
    StoredPoiRecord, StoredPoiSection, rebuild_invalid, section, sections, store_section,
};

fn stored(x: i32, y: i32, z: i32, kind: &str, free: i32) -> StoredPoiRecord {
    StoredPoiRecord {
        pos: BlockPos::new(x, y, z),
        kind: kind.to_owned(),
        free_tickets: free,
    }
}

/// A POI record with one section holding a home with a taken ticket, a bell, a record of a
/// type this version does not know, and unknown keys at every level.
fn mixed_root() -> Compound {
    let home = Compound::new()
        .with("free_tickets", 0i32)
        .with("pos", Tag::IntArray(vec![1, 70, 2]))
        .with("type", "minecraft:home")
        .with("Paper.Unknown", "kept");
    let bell = Compound::new()
        .with("pos", Tag::IntArray(vec![3, 71, 4]))
        .with("type", "minecraft:meeting")
        .with("free_tickets", 30i32);
    let future = Compound::new()
        .with("pos", Tag::IntArray(vec![5, 72, 6]))
        .with("type", "minecraft:future_poi")
        .with("free_tickets", 2i32);
    Compound::new()
        .with("DataVersion", 5023i32)
        .with("Paper.Marker", 7i32)
        .with(
            "Sections",
            Compound::new()
                .with(
                    "4",
                    Compound::new()
                        .with(
                            "Records",
                            Tag::List(vec![
                                Tag::Compound(home),
                                Tag::Compound(bell),
                                Tag::Compound(future),
                            ]),
                        )
                        .with("Valid", true)
                        .with("Paper.Section", "kept"),
                )
                .with(
                    "-1",
                    Compound::new()
                        .with(
                            "Records",
                            Tag::List(vec![Tag::Compound(stored_tag(
                                -5,
                                -10,
                                -6,
                                "minecraft:armorer",
                                1,
                            ))]),
                        )
                        .with("Valid", false),
                ),
        )
}

fn stored_tag(x: i32, y: i32, z: i32, kind: &str, free: i32) -> Compound {
    Compound::new()
        .with("pos", Tag::IntArray(vec![x, y, z]))
        .with("type", kind)
        .with("free_tickets", free)
}

#[test]
fn m11e_po_stored_sections_are_read_in_y_order() {
    let root = mixed_root();
    let read = sections(&root);
    assert_eq!(read.len(), 2);
    assert_eq!(read[0].y, -1);
    assert!(!read[0].valid);
    assert_eq!(read[1].y, 4);
    assert!(read[1].valid);
    assert_eq!(read[1].records.len(), 3);
    assert_eq!(read[1].records[0], stored(1, 70, 2, "minecraft:home", 0));
    assert_eq!(
        read[1].records[1],
        stored(3, 71, 4, "minecraft:meeting", 30)
    );
    assert_eq!(read[1].records[2].kind, "minecraft:future_poi");
    // A section without a record for y.
    assert_eq!(section(&root, 5), None);
}

#[test]
fn m11e_po_store_section_is_lossless_and_authoritative() {
    let mut root = mixed_root();
    // Keep the home (now at full tickets), add a new bell, drop the old bell.
    let changed = store_section(
        &mut root,
        &StoredPoiSection {
            y: 4,
            valid: true,
            records: vec![
                stored(1, 70, 2, "minecraft:home", 1),
                stored(9, 71, 9, "minecraft:meeting", 32),
            ],
        },
    );
    assert!(changed);
    // Same content again: no change.
    assert!(!store_section(
        &mut root,
        &StoredPoiSection {
            y: 4,
            valid: true,
            records: vec![
                stored(1, 70, 2, "minecraft:home", 1),
                stored(9, 71, 9, "minecraft:meeting", 32),
            ],
        }
    ));

    assert_eq!(root.int("DataVersion"), Some(5023), "root data kept");
    assert_eq!(root.int("Paper.Marker"), Some(7), "unknown root key kept");
    let stored_section = root.compound("Sections").unwrap().compound("4").unwrap();
    assert_eq!(stored_section.get("Valid"), Some(&Tag::Byte(1)));
    assert_eq!(
        stored_section.string("Paper.Section"),
        Some("kept"),
        "unknown section key kept"
    );
    let records = stored_section.list("Records").unwrap();
    // The home kept its unknown key, the old bell is gone, the new bell is there, and the
    // record of the unknown type is preserved.
    let home = records[0].as_compound().unwrap();
    assert_eq!(home.string("Paper.Unknown"), Some("kept"));
    assert_eq!(home.int("free_tickets"), Some(1));
    assert_eq!(home.int_array("pos"), Some(&[1, 70, 2][..]));
    let kinds: Vec<&str> = records
        .iter()
        .filter_map(|r| r.as_compound().and_then(|c| c.string("type")))
        .collect();
    assert_eq!(
        kinds,
        [
            "minecraft:home",
            "minecraft:meeting",
            "minecraft:future_poi"
        ]
    );
    // The other section is untouched.
    assert_eq!(
        root.compound("Sections").unwrap().compound("-1"),
        mixed_root().compound("Sections").unwrap().compound("-1")
    );
}

#[test]
fn m11e_po_store_section_creates_missing_sections() {
    let mut root = Compound::new().with("DataVersion", 5023i32);
    assert!(store_section(
        &mut root,
        &StoredPoiSection {
            y: -2,
            valid: true,
            records: vec![stored(-20, -30, -40, "minecraft:home", 1)],
        }
    ));
    let read = section(&root, -2).unwrap();
    assert_eq!(read.records[0].pos, BlockPos::new(-20, -30, -40));
}

/// A chunk with a bed head at (1, 70, 2) and a bell at (3, 70, 4).
fn blocks_chunk() -> Chunk {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let mut chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, 0);
    let bed = plank_data::blocks::block_of_state(
        plank_data::blocks::default_state("minecraft:red_bed").unwrap(),
    )
    .unwrap()
    .state_with(&[("part", "head")])
    .unwrap();
    chunk.set_block_state(1, 70, 2, bed);
    chunk.set_block_state(
        3,
        70,
        4,
        plank_data::blocks::default_state("minecraft:bell").unwrap(),
    );
    chunk
}

fn type_of(state: u16) -> Option<(&'static str, i32)> {
    let kind = plank_game_free_mapping(state)?;
    Some((kind.0, kind.1))
}

/// The mapping the game owns, restated for the anvil test (the anvil crate does not depend on
/// plank-game).
fn plank_game_free_mapping(state: u16) -> Option<(&'static str, i32)> {
    let block = plank_data::blocks::block_of_state(state)?;
    match block.name {
        "minecraft:bell" => Some(("minecraft:meeting", 32)),
        name if name.ends_with("_bed") => Some(("minecraft:home", 1)),
        _ => None,
    }
}

#[test]
fn m11e_po_invalid_section_rebuilds_from_blocks() {
    let mut root = Compound::new().with("DataVersion", 5023i32).with(
        "Sections",
        Compound::new()
            .with(
                "4",
                Compound::new().with("Valid", false).with(
                    "Records",
                    Tag::List(vec![
                        // The bed still there: keeps its type and taken ticket.
                        Tag::Compound(stored_tag(1, 70, 2, "minecraft:home", 0)),
                        // A bell that is not there any more: dropped.
                        Tag::Compound(stored_tag(5, 70, 5, "minecraft:meeting", 20)),
                        // A record of an unknown type: kept.
                        Tag::Compound(stored_tag(7, 70, 7, "minecraft:future_poi", 2)),
                    ]),
                ),
            )
            .with(
                "5",
                Compound::new().with("Valid", true).with(
                    "Records",
                    Tag::List(vec![Tag::Compound(stored_tag(
                        1,
                        80,
                        2,
                        "minecraft:home",
                        1,
                    ))]),
                ),
            ),
    );
    let changed = rebuild_invalid(&mut root, &blocks_chunk(), type_of);
    assert!(changed);
    let rebuilt = section(&root, 4).unwrap();
    assert!(rebuilt.valid);
    assert_eq!(
        rebuilt.records,
        [
            stored(1, 70, 2, "minecraft:home", 0),
            stored(3, 70, 4, "minecraft:meeting", 32),
            stored(7, 70, 7, "minecraft:future_poi", 2),
        ]
    );
    // A valid section is not touched.
    assert_eq!(
        section(&root, 5).unwrap().records,
        [stored(1, 80, 2, "minecraft:home", 1)]
    );
    // The second rebuild finds nothing to do.
    assert!(!rebuild_invalid(&mut root, &blocks_chunk(), type_of));
}

#[test]
fn m11e_po_sections_save_and_load_through_the_engine() {
    use plank_ports::{PoiLoadResult, PoiRecordSave, PoiSave, PoiSectionSave};
    plank_mojang::testing::install_registries().expect("official server jar");

    let origin = ChunkPos::new(0, 0);
    let engine = Engine::new(|world| plant(&folder(world, "poi"), origin, &mixed_root()));
    let key = ChunkKey::overworld(origin);
    engine.storage.save_poi(
        key,
        PoiSave {
            sections: vec![PoiSectionSave {
                y: 4,
                valid: true,
                records: vec![
                    PoiRecordSave {
                        pos: BlockPos::new(1, 70, 2),
                        kind: "minecraft:home".to_owned(),
                        free_tickets: 0,
                    },
                    PoiRecordSave {
                        pos: BlockPos::new(8, 70, 8),
                        kind: "minecraft:meeting".to_owned(),
                        free_tickets: 31,
                    },
                ],
            }],
        },
    );
    engine.flush(1);

    let root = inspect::read_chunk_nbt(&engine.poi_dir(), origin)
        .unwrap()
        .unwrap();
    assert_eq!(root.int("DataVersion"), Some(5023));
    assert_eq!(root.int("Paper.Marker"), Some(7), "unknown root key kept");
    let written = root.compound("Sections").unwrap().compound("4").unwrap();
    assert_eq!(written.get("Valid"), Some(&Tag::Byte(1)));
    assert_eq!(written.string("Paper.Section"), Some("kept"));
    let kinds: Vec<&str> = written
        .list("Records")
        .unwrap()
        .iter()
        .filter_map(|r| r.as_compound().and_then(|c| c.string("type")))
        .collect();
    assert_eq!(
        kinds,
        [
            "minecraft:home",
            "minecraft:meeting",
            "minecraft:future_poi"
        ],
        "the old bell is dropped, the unknown type is kept"
    );
    assert_eq!(
        root.compound("Sections").unwrap().compound("-1"),
        mixed_root().compound("Sections").unwrap().compound("-1"),
        "unlisted sections are untouched"
    );

    engine.storage.load_chunk(key);
    let completion = engine.sink.wait(
        "a chunk load",
        |c| matches!(c, IoCompletion::ChunkLoaded { key: k, .. } if *k == key),
    );
    let IoCompletion::ChunkLoaded { poi: result, .. } = completion else {
        unreachable!("waited for a chunk load")
    };
    let PoiLoadResult::Loaded(sections) = result else {
        panic!("the record is readable: {result:?}");
    };
    assert_eq!(sections.len(), 2, "sections -1 and 4");
    assert!(!sections[0].valid);
    assert_eq!(sections[0].records[0].kind, "minecraft:armorer");
    assert!(sections[1].valid);
    let loaded: Vec<(&str, i32)> = sections[1]
        .records
        .iter()
        .map(|r| (r.kind.as_str(), r.free_tickets))
        .collect();
    assert_eq!(loaded, [("minecraft:home", 0), ("minecraft:meeting", 31)]);
}

#[test]
fn m11e_po_duplicate_records_are_read_in_order_and_the_last_wins_on_store() {
    let mut root = Compound::new().with(
        "Sections",
        Compound::new().with(
            "4",
            Compound::new().with("Valid", true).with(
                "Records",
                Tag::List(vec![
                    Tag::Compound(stored_tag(1, 70, 2, "minecraft:home", 1)),
                    Tag::Compound(stored_tag(1, 70, 2, "minecraft:meeting", 30)),
                ]),
            ),
        ),
    );
    // The record list is read as stored; a section is a map keyed by position in the game.
    assert_eq!(section(&root, 4).unwrap().records.len(), 2);
    // Storing the position keeps the last stored compound (its unknown data), with the new
    // type and tickets.
    assert!(store_section(
        &mut root,
        &StoredPoiSection {
            y: 4,
            valid: true,
            records: vec![stored(1, 70, 2, "minecraft:home", 1)],
        }
    ));
    assert_eq!(
        section(&root, 4).unwrap().records,
        [stored(1, 70, 2, "minecraft:home", 1)]
    );
}

#[test]
fn m11e_po_saves_of_unreadable_records_fail_and_write_nothing() {
    use plank_ports::{PoiRecordSave, PoiSave, PoiSectionSave};
    plank_mojang::testing::install_registries().expect("official server jar");

    let origin = ChunkPos::new(0, 0);
    let engine = Engine::new(|world| plant(&folder(world, "poi"), origin, &poi_root(3000)));
    let before = inspect::read_chunk_bytes(&engine.poi_dir(), origin)
        .unwrap()
        .unwrap();
    engine.storage.save_poi(
        ChunkKey::overworld(origin),
        PoiSave {
            sections: vec![PoiSectionSave {
                y: 4,
                valid: true,
                records: vec![PoiRecordSave {
                    pos: BlockPos::new(1, 70, 2),
                    kind: "minecraft:home".to_owned(),
                    free_tickets: 1,
                }],
            }],
        },
    );
    engine.storage.flush(1);
    let _ = engine.sink.wait("a flush", |c| {
        matches!(c, IoCompletion::Flushed { token: 1 })
    });
    let failures = engine.sink.failures();
    assert_eq!(failures.len(), 1);
    assert!(matches!(failures[0], IoCompletion::PoiSaveFailed { .. }));
    assert_eq!(
        inspect::read_chunk_bytes(&engine.poi_dir(), origin)
            .unwrap()
            .unwrap(),
        before
    );
}

#[test]
fn m11e_po_invalid_section_without_poi_blocks_is_cleared() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let chunk = Chunk::empty(ChunkPos::new(0, 0), dimension, 0);
    let mut root = Compound::new().with(
        "Sections",
        Compound::new().with(
            "4",
            Compound::new().with("Valid", false).with(
                "Records",
                Tag::List(vec![Tag::Compound(stored_tag(
                    1,
                    70,
                    2,
                    "minecraft:home",
                    1,
                ))]),
            ),
        ),
    );
    assert!(rebuild_invalid(&mut root, &chunk, type_of));
    let rebuilt = section(&root, 4).unwrap();
    assert!(rebuilt.valid);
    assert!(rebuilt.records.is_empty());
}

/// Holds the worker inside the load of one chunk until the test lets it go.
#[derive(Debug)]
struct Hold {
    chunk: ChunkKey,
    entered: Mutex<std::sync::mpsc::Sender<()>>,
    released: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl FaultHook for Hold {
    fn before(&self, point: FaultPoint) -> FaultAction {
        if point == FaultPoint::ChunkLoad(self.chunk) {
            self.entered.lock().unwrap().send(()).unwrap();
            self.released.lock().unwrap().recv_timeout(TIMEOUT).unwrap();
        }
        FaultAction::Proceed
    }
}

/// A chunk that unloads and loads again before its tickets are written gets the saved
/// tickets, not those still on disk.
#[test]
fn a_load_sees_the_poi_save_that_still_waits() {
    use plank_ports::{PoiLoadResult, PoiRecordSave, PoiSave, PoiSectionSave};
    plank_mojang::testing::install_registries().expect("official server jar");

    let pos = ChunkPos::new(0, 0);
    let key = ChunkKey::overworld(pos);
    let bed = BlockPos::new(1, 70, 2);
    let save = |free_tickets| PoiSave {
        sections: vec![PoiSectionSave {
            y: 4,
            valid: true,
            records: vec![PoiRecordSave {
                pos: bed,
                kind: "minecraft:home".to_owned(),
                free_tickets,
            }],
        }],
    };
    let held = ChunkKey::overworld(ChunkPos::new(5, 5));
    let (entered, has_entered) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel();
    let hook = Arc::new(Hold {
        chunk: held,
        entered: Mutex::new(entered),
        released: Mutex::new(released),
    });
    let engine = Engine::with_hook(|_| {}, Some(hook));
    engine.storage.save_poi(key, save(1));
    engine.flush(1);

    // The worker is busy, so the save and the load after it wait together; loads go first.
    engine.storage.load_chunk(held);
    has_entered.recv_timeout(TIMEOUT).unwrap();
    engine.storage.save_poi(key, save(0));
    engine.storage.load_chunk(key);
    release.send(()).unwrap();
    let completion = engine.sink.wait(
        "a chunk load",
        |c| matches!(c, IoCompletion::ChunkLoaded { key: k, .. } if *k == key),
    );
    let IoCompletion::ChunkLoaded { poi, .. } = completion else {
        unreachable!("waited for a chunk load")
    };
    let PoiLoadResult::Loaded(sections) = poi else {
        panic!("the record is readable: {poi:?}");
    };
    assert_eq!(sections, save(0).sections);
}
