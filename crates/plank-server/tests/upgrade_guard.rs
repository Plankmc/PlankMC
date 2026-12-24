//! The startup guard around the world upgrade: a 26.4.1 world that still holds 26.3 data,
//! the lock of the source world, and a copy that is found again.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test setup fails loudly

use std::fs;
use std::path::{Path, PathBuf};

use plank_anvil::{
    AnvilOptions, NewWorldOptions, RegionCompression, SessionLock, WorldPreset, inspect, open_world,
};
use plank_config::{Properties, ServerProperties};
use plank_data::GameVersion;
use plank_nbt::{Compound, Tag};
use plank_ports::FlatSettings;
use plank_server::LaunchConfig;
use plank_server::world_copy::{PromptAnswer, WorldCopyFlag, WorldCopyPrompt, guard_before_start};
use plank_types::{ChunkPos, Difficulty, GameMode};

const PLAYER: &str = "players/data/00000000-0000-0000-0000-000000000001.dat";

/// Nobody at the console.
struct Silent;

impl WorldCopyPrompt for Silent {
    fn ask(&mut self, _message: &str) -> PromptAnswer {
        PromptAnswer::NoInput
    }
}

/// A server folder with a 26.4.1 world.
fn server() -> tempfile::TempDir {
    plank_data::game_data::install(GameVersion::V26_4);
    plank_mojang::testing::install_registries().expect("official server jar");
    let dir = tempfile::tempdir().unwrap();
    let options = AnvilOptions::new(
        dir.path().join("world"),
        "world".to_owned(),
        NewWorldOptions {
            seed: 1,
            game_mode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            hardcore: false,
            preset: WorldPreset::Flat(FlatSettings::classic()),
            generate_structures: false,
            spawn_y: -60,
        },
    );
    drop(open_world(options).unwrap());
    fs::write(dir.path().join("server.properties"), "level-name=world\n").unwrap();
    dir
}

fn config(dir: &Path) -> LaunchConfig {
    let mut config = LaunchConfig::from_properties(
        &ServerProperties::from_properties(&Properties::default()).unwrap(),
        None,
        dir,
    )
    .unwrap();
    config.world.dir = dir.join("world");
    "world".clone_into(&mut config.world.level_name);
    config.admin_dir = Some(dir.to_path_buf());
    config.plank.world.game_version = GameVersion::V26_4;
    config
}

/// Stores a finished chunk record at `version` in the overworld.
fn write_chunk(world: &Path, version: i32) -> PathBuf {
    let region = world.join("dimensions/minecraft/overworld/region");
    fs::create_dir_all(&region).unwrap();
    let key = if version < 5136 { "Status" } else { "status" };
    let root = Compound::new()
        .with("DataVersion", version)
        .with("xPos", 3i32)
        .with("zPos", 3i32)
        .with(key, "minecraft:full");
    inspect::write_raw_chunk_nbt(&region, ChunkPos::new(3, 3), RegionCompression::Zlib, &root)
        .unwrap();
    region
}

fn write_player(world: &Path, version: i32) {
    let path = world.join(PLAYER);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let root = Compound::new().with("DataVersion", version);
    let bytes = RegionCompression::Gzip
        .compress(&plank_nbt::to_file_bytes("", &root).unwrap())
        .unwrap();
    fs::write(path, bytes).unwrap();
}

/// Stamps `level.dat` with `version`.
fn set_level_version(world: &Path, version: i32) {
    let path = world.join("level.dat");
    let mut root = plank_anvil::nbt_file::read_gzip_nbt(&path)
        .unwrap()
        .unwrap();
    root.compound_entry("Data").insert("DataVersion", version);
    let bytes = RegionCompression::Gzip
        .compress(&plank_nbt::to_file_bytes("", &root).unwrap())
        .unwrap();
    fs::write(path, bytes).unwrap();
}

/// What another server does when it saves the level.
fn save_level_elsewhere(world: &Path) {
    let path = world.join("level.dat");
    let mut root = plank_anvil::nbt_file::read_gzip_nbt(&path)
        .unwrap()
        .unwrap();
    let data = root.compound_entry("Data");
    let last = data.long("LastPlayed").unwrap();
    data.insert("LastPlayed", Tag::Long(last + 1000));
    let bytes = RegionCompression::Gzip
        .compress(&plank_nbt::to_file_bytes("", &root).unwrap())
        .unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn a_26_4_1_world_with_26_3_data_is_upgraded_on_a_copy_or_refused() {
    let dir = server();
    let world = dir.path().join("world");
    let region = write_chunk(&world, 5023);
    write_player(&world, 5023);
    let record = || {
        format!(
            "{:?}",
            inspect::read_raw_record(&region, ChunkPos::new(3, 3))
        )
    };
    let before = record();

    let mut declined = config(dir.path());
    let error = guard_before_start(&mut declined, Some(WorldCopyFlag::No), &mut Silent)
        .expect_err("26.3 data is not opened silently");
    let text = error.to_string();
    assert!(text.contains("chunks 1"), "{text}");
    assert!(text.contains("player files 1"), "{text}");
    assert!(!dir.path().join("world_v2").exists());

    let mut accepted = config(dir.path());
    guard_before_start(&mut accepted, Some(WorldCopyFlag::Yes), &mut Silent).unwrap();
    assert_eq!(accepted.world.dir, dir.path().join("world_v2"));
    assert_eq!(record(), before, "the original record is not written");
    let player = plank_anvil::nbt_file::read_gzip_nbt(&dir.path().join("world_v2").join(PLAYER))
        .unwrap()
        .unwrap();
    assert_eq!(player.int("DataVersion"), Some(5141));
}

/// Records of 26.4 are read where they are; and the survey is not repeated until another
/// server has saved the level.
#[test]
fn the_survey_is_trusted_until_the_level_is_saved_elsewhere() {
    let dir = server();
    let world = dir.path().join("world");
    write_chunk(&world, 5136);
    write_player(&world, 5136);
    let mut first = config(dir.path());
    guard_before_start(&mut first, Some(WorldCopyFlag::No), &mut Silent).unwrap();
    assert_eq!(first.world.dir, world, "26.4 data opens in place");

    // A file put there while nothing ran does not show by itself.
    write_player(&world, 5023);
    let mut second = config(dir.path());
    guard_before_start(&mut second, Some(WorldCopyFlag::No), &mut Silent).unwrap();

    save_level_elsewhere(&world);
    let mut third = config(dir.path());
    let error = guard_before_start(&mut third, Some(WorldCopyFlag::No), &mut Silent)
        .expect_err("the world is surveyed again");
    assert!(error.to_string().contains("player files 1"), "{error}");
}

#[test]
fn a_world_another_server_holds_is_not_copied() {
    let dir = server();
    let world = dir.path().join("world");
    write_chunk(&world, 5023);
    let held = SessionLock::acquire(&world).unwrap();
    let mut config = config(dir.path());
    let error = guard_before_start(&mut config, Some(WorldCopyFlag::Yes), &mut Silent)
        .expect_err("a held world is left alone");
    assert!(error.to_string().contains("is in use"), "{error}");
    assert!(!dir.path().join("world_v2").exists());
    drop(held);
}

/// `server.properties` cannot be written (here it is a folder, which also stops a
/// privileged user): the copy is used, marked, and found by the next start.
#[test]
fn a_copy_is_made_once_when_server_properties_cannot_be_written() {
    let dir = server();
    let world = dir.path().join("world");
    write_chunk(&world, 5023);
    fs::remove_file(dir.path().join("server.properties")).unwrap();
    fs::create_dir(dir.path().join("server.properties")).unwrap();

    let mut first = config(dir.path());
    guard_before_start(&mut first, Some(WorldCopyFlag::Yes), &mut Silent)
        .expect("the finished copy is used");
    assert_eq!(first.world.dir, dir.path().join("world_v2"));
    let copy = dir.path().join("world_v2");
    assert!(copy.join(".plank-copy").is_file(), "the copy is marked");
    assert!(
        world.join("session.lock").is_file() && !copy.join("session.lock").exists(),
        "the source's lock file stays behind"
    );

    let mut second = config(dir.path());
    let error = guard_before_start(&mut second, Some(WorldCopyFlag::Yes), &mut Silent)
        .expect_err("the copy is named instead of made again");
    assert!(error.to_string().contains("--world world_v2"), "{error}");
    assert!(!dir.path().join("world_v3").exists(), "one copy");
}

/// Takes every permission from `folder`; `false` when this user can search it all the same.
#[cfg(unix)]
fn close_folder(folder: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    fs::create_dir(folder).unwrap();
    fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
    fs::read_dir(folder).is_err()
}

#[cfg(unix)]
fn open_folder(folder: &Path) {
    use std::os::unix::fs::PermissionsExt;

    fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A neighbour that may not be searched, such as a volume's own system folder, does not stop
/// a copy; one that carries the name of a copy of this world does.
#[cfg(unix)]
#[test]
fn a_closed_neighbour_folder_stops_only_under_the_name_of_a_copy() {
    let dir = server();
    let world = dir.path().join("world");
    write_chunk(&world, 5023);
    let system = dir.path().join("lost+found");
    if !close_folder(&system) {
        return;
    }
    let mut first = config(dir.path());
    let result = guard_before_start(&mut first, Some(WorldCopyFlag::Yes), &mut Silent);
    open_folder(&system);
    result.expect("an unrelated closed folder is passed over");
    assert_eq!(first.world.dir, dir.path().join("world_v2"));

    fs::remove_dir_all(dir.path().join("world_v2")).unwrap();
    let numbered = dir.path().join("world_v7");
    assert!(close_folder(&numbered));
    let mut second = config(dir.path());
    let result = guard_before_start(&mut second, Some(WorldCopyFlag::Yes), &mut Silent);
    open_folder(&numbered);
    let text = result.expect_err("it may be the copy").to_string();
    assert!(text.contains("world_v7"), "{text}");
    assert!(text.contains("permission"), "{text}");
    assert!(!dir.path().join("world_v2").exists(), "no new copy");
}

/// Answers no and keeps the question.
struct Keep(String);

impl WorldCopyPrompt for Keep {
    fn ask(&mut self, message: &str) -> PromptAnswer {
        message.clone_into(&mut self.0);
        PromptAnswer::Line("n".to_owned())
    }
}

/// The upgraded copy has no data packs, and the question says so: for a world stored by
/// 26.3 and for 26.3 data left in a 26.4.1 world.
#[test]
fn the_upgrade_question_names_the_data_packs_the_copy_leaves_out() {
    for level_version in [5141, 5023] {
        let dir = server();
        let world = dir.path().join("world");
        write_chunk(&world, 5023);
        fs::create_dir_all(world.join("datapacks/terrain_pack")).unwrap();
        set_level_version(&world, level_version);
        let mut prompt = Keep(String::new());
        guard_before_start(&mut config(dir.path()), None, &mut prompt).unwrap_err();
        assert!(prompt.0.contains("no data packs"), "{}", prompt.0);
        assert!(prompt.0.contains("terrain_pack"), "{}", prompt.0);
    }
}
