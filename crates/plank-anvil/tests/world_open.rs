//! `open_world` (§3.4): creating, reopening and locking worlds, and refusing what Plank must
//! not open, before any engine runs.

// Helpers outside `#[test]` functions fail loudly, like the tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use plank_anvil::{
    AnvilOptions, DataScope, LockError, NewWorldOptions, OpenError, WorldPaths, nbt_file,
    open_world,
};
use plank_ports::{
    FlatSettings, IoCompletion, IoCompletionSink, LevelId, StoredGenerator, WorldStorage,
};
use plank_types::{Difficulty, GameMode};
use uuid::Uuid;

#[derive(Default)]
struct Sink(Mutex<Vec<IoCompletion>>);

impl IoCompletionSink for Sink {
    fn complete(&self, completion: IoCompletion) {
        self.0.lock().unwrap().push(completion);
    }
}

fn options(dir: &Path) -> AnvilOptions {
    plank_mojang::testing::install_registries().expect("official server jar");
    AnvilOptions::new(
        dir.to_path_buf(),
        "world".into(),
        NewWorldOptions {
            seed: 1_234_567_890,
            game_mode: GameMode::Creative,
            difficulty: Difficulty::Hard,
            hardcore: false,
            preset: plank_anvil::WorldPreset::Flat(FlatSettings::classic()),
            generate_structures: false,
            spawn_y: -60,
        },
    )
}

fn sink() -> Arc<dyn IoCompletionSink> {
    Arc::new(Sink::default())
}

#[test]
fn open_creates_a_world_and_reopens_it() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("new").join("world");
    let opened = open_world(options(&dir)).unwrap();
    let info = opened.info().clone();
    assert!(info.created);
    assert_eq!(info.level_name, "world");
    assert_eq!(info.seed, 1_234_567_890);
    assert_eq!(
        info.generator(),
        &StoredGenerator::Flat(FlatSettings::classic())
    );
    assert_eq!(info.spawn.pos.y, -60);
    assert_eq!(info.game_time, 0);
    assert_eq!(info.difficulty, Difficulty::Hard);
    assert!(info.world_uuid.is_some());

    let paths = WorldPaths::new(&dir);
    assert!(paths.level_dat().is_file());
    assert!(paths.session_lock().is_file());
    let settings = paths
        .saved_data(
            DataScope::Dimension(LevelId::OVERWORLD),
            "minecraft:world_gen_settings",
        )
        .unwrap();
    assert!(settings.is_file());
    assert!(
        !dir.join("data").exists(),
        "no root data/minecraft is created (D11)"
    );

    let storage = opened.start(sink());
    let report = storage.shutdown();
    assert_eq!(report.failures, 0);
    let level = nbt_file::read_gzip_nbt(&paths.level_dat())
        .unwrap()
        .unwrap();
    assert_eq!(
        level.compound("Data").unwrap().string("LevelName"),
        Some("world")
    );

    let reopened = open_world(options(&dir)).unwrap();
    let again = reopened.info();
    assert!(!again.created);
    assert_eq!(again.seed, info.seed);
    assert_eq!(again.world_uuid, info.world_uuid);
    assert_eq!(again.dimensions, info.dimensions);
    drop(reopened);
}

#[test]
fn a_second_open_of_the_same_world_is_locked() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let opened = open_world(options(&dir)).unwrap();
    let locked = |dir: &Path| {
        matches!(
            open_world(options(dir)),
            Err(OpenError::Lock(LockError::AlreadyLocked(_)))
        )
    };
    assert!(locked(&dir), "held by the opened world");

    let storage = opened.start(sink());
    assert!(locked(&dir), "held by the running storage");
    storage.shutdown();
    assert!(!locked(&dir), "released by the shutdown");
}

#[test]
fn the_flat_fixture_opens_without_writing_anything() {
    let (_temp, dir) = common::copy_fixture("worlds/flat").unwrap();
    let level_before = fs::read(dir.join("level.dat")).unwrap();
    let opened = open_world(options(&dir)).unwrap();
    let info = opened.info();
    assert!(!info.created);
    assert_eq!(
        info.world_uuid,
        Some(Uuid::parse_str("c56c6bc4-95b6-4870-a54c-0a81c3b0d62d").unwrap())
    );
    assert!(matches!(info.generator(), StoredGenerator::Flat(_)));
    let storage = opened.start(sink());
    storage.shutdown();
    assert_eq!(fs::read(dir.join("level.dat")).unwrap(), level_before);
}

#[test]
fn a_folder_with_orphaned_data_is_refused() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let region = dir
        .join("dimensions")
        .join("minecraft")
        .join("overworld")
        .join("region");
    fs::create_dir_all(&region).unwrap();
    fs::write(region.join("r.0.0.mca"), b"").unwrap();
    match open_world(options(&dir)) {
        Err(OpenError::OrphanWorldData { examples, .. }) => assert!(!examples.is_empty()),
        other => panic!("expected OrphanWorldData, got {other:?}"),
    }
    assert!(!dir.join("level.dat").exists());
}

#[test]
fn a_refused_level_dat_stops_the_open() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    drop(open_world(options(&dir)).unwrap());
    let paths = WorldPaths::new(&dir);
    let mut level = nbt_file::read_gzip_nbt(&paths.level_dat())
        .unwrap()
        .unwrap();
    level.compound_entry("Data").insert("DataVersion", 4903i32);
    fs::write(
        paths.level_dat(),
        nbt_file::encode_gzip_nbt(&level).unwrap(),
    )
    .unwrap();
    let error = open_world(options(&dir)).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Open the world once in Paper 26.3"),
        "{error}"
    );
}
