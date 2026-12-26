//! Scenario tests of the level module against the golden worlds of
//! `tests/fixtures/26.3/worlds/`, always on copies (a fixture is never opened in place).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use plank_nbt::{Compound, Tag};
use plank_ports::{
    ClockSnapshot, FlatSettings, GameRuleSetting, LevelSave, MapsSave, SpawnPoint, StoredGenerator,
};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode};
use tempfile::TempDir;
use uuid::Uuid;

use super::saved_data::{root_file, uuid_from_ints};
use super::*;
use crate::NewWorldOptions;
use crate::gate::DATA_VERSION;

const FLAT_UUID: &str = "c56c6bc4-95b6-4870-a54c-0a81c3b0d62d";
const FLAT_TIME: i64 = 377_935;

// --- helpers --------------------------------------------------------------------------------

fn fixture(relative: &str) -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3"]);
    path.extend(relative.split('/'));
    path
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).unwrap();
        }
    }
}

/// A world folder in a temporary directory (kept alive by the value).
struct World {
    _temp: TempDir,
    paths: WorldPaths,
}

impl World {
    fn copy_of(name: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("world");
        copy_dir(&fixture(&format!("worlds/{name}")), &root);
        Self {
            _temp: temp,
            paths: WorldPaths::new(root),
        }
    }

    fn empty() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("world");
        fs::create_dir(&root).unwrap();
        Self {
            _temp: temp,
            paths: WorldPaths::new(root),
        }
    }

    fn root(&self) -> &Path {
        self.paths.root()
    }

    fn overworld(&self, id: &str) -> PathBuf {
        saved_data::overworld_file(&self.paths, id).unwrap()
    }

    fn root_copy(&self, id: &str) -> PathBuf {
        root_file(&self.paths, id).unwrap()
    }

    fn read(&self) -> (LevelDocuments, WorldInfo) {
        read_level(&self.paths, "world").unwrap().unwrap()
    }

    fn read_err(&self) -> OpenError {
        match read_level(&self.paths, "world") {
            Err(error) => error,
            Ok(found) => panic!("expected an error, got {found:?}"),
        }
    }

    /// Every file under the world and its bytes.
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if entry.file_type().unwrap().is_dir() {
                    walk(&path, base, out);
                } else {
                    let relative = path.strip_prefix(base).unwrap().to_path_buf();
                    out.insert(relative, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(self.root(), self.root(), &mut out);
        out
    }

    /// `path` relative to the world folder (the keys of [`World::snapshot`]).
    fn relative(&self, path: &Path) -> PathBuf {
        path.strip_prefix(self.root()).unwrap().to_path_buf()
    }

    fn edit_level_dat(&self, edit: impl FnOnce(&mut Compound)) {
        edit_doc(&self.paths.level_dat(), |root| {
            edit(root.compound_entry("Data"));
        });
    }
}

fn doc(path: &Path) -> Compound {
    nbt_file::read_nbt_any(path).unwrap().unwrap()
}

fn put(path: &Path, root: &Compound) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, nbt_file::encode_gzip_nbt(root).unwrap()).unwrap();
}

fn edit_doc(path: &Path, edit: impl FnOnce(&mut Compound)) {
    let mut root = doc(path);
    edit(&mut root);
    put(path, &root);
}

fn data_of(path: &Path) -> Compound {
    doc(path).compound("data").unwrap().clone()
}

fn flat_uuid() -> Uuid {
    Uuid::parse_str(FLAT_UUID).unwrap()
}

fn clocks_at(ticks: i64) -> Vec<ClockSnapshot> {
    ["minecraft:overworld", "minecraft:the_end"]
        .into_iter()
        .map(|id| ClockSnapshot {
            total_ticks: ticks,
            ..ClockSnapshot::new(id)
        })
        .collect()
}

fn save(game_time: i64) -> LevelSave {
    LevelSave::new(game_time, clocks_at(game_time), GameMode::Creative)
}

fn new_world_options() -> NewWorldOptions {
    NewWorldOptions {
        seed: 1_234_567_890,
        game_mode: GameMode::Survival,
        difficulty: Difficulty::Easy,
        hardcore: false,
        preset: crate::WorldPreset::Flat(FlatSettings::classic()),
        generate_structures: false,
        spawn_y: -60,
    }
}

/// The keys and tag types of a compound, recursively (list elements by index), for shape
/// comparisons where values differ.
fn shape(compound: &Compound) -> BTreeMap<String, String> {
    fn visit(prefix: &str, tag: &Tag, out: &mut BTreeMap<String, String>) {
        let kind = match tag {
            Tag::IntArray(v) => format!("IntArray[{}]", v.len()),
            Tag::LongArray(v) => format!("LongArray[{}]", v.len()),
            Tag::ByteArray(v) => format!("ByteArray[{}]", v.len()),
            Tag::List(items) => {
                for (i, item) in items.iter().enumerate() {
                    visit(&format!("{prefix}[{i}]"), item, out);
                }
                format!("List[{}]", items.len())
            }
            Tag::Compound(c) => {
                for (key, value) in c.iter() {
                    visit(&format!("{prefix}.{key}"), value, out);
                }
                "Compound".to_owned()
            }
            other => format!("{:?}", other.tag_type()),
        };
        out.insert(prefix.to_owned(), kind);
    }
    let mut out = BTreeMap::new();
    visit("", &Tag::Compound(compound.clone()), &mut out);
    out
}

/// Leftover temporary files in `dir`: `*.tmp` (atomic saved-data writes) and `level*.dat`
/// other than `level.dat` (vanilla-style `level.dat` temporaries).
fn temp_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            let tmp = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tmp"));
            let level_temp = name.starts_with("level")
                && path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("dat"))
                && name != "level.dat";
            tmp || level_temp
        })
        .map(|path| path.display().to_string())
        .collect()
}

// --- reading --------------------------------------------------------------------------------

#[test]
fn the_flat_world_reads_like_paper_sees_it() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    let before = world.snapshot();
    let (_, info) = world.read();
    assert_eq!(info.level_name, "world");
    assert!(!info.created);
    assert_eq!(info.seed, 1_234_567_890);
    // Classic superflat with structure overrides [strongholds, villages], structures off.
    assert_eq!(
        info.generator(),
        &StoredGenerator::Flat(FlatSettings::classic())
    );
    assert_eq!(
        info.spawn,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        }
    );
    assert_eq!(info.game_time, FLAT_TIME);
    // The per-dimension clocks, not the stale root copy (total_ticks 0).
    assert_eq!(info.clocks, clocks_at(FLAT_TIME));
    assert!(info.advance_time());
    assert_eq!(info.difficulty, Difficulty::Easy);
    assert!(!info.difficulty_locked);
    assert!(!info.hardcore);
    assert_eq!(info.world_uuid, Some(flat_uuid()));
    // Reading a Paper world writes nothing.
    assert_eq!(world.snapshot(), before);
}

#[test]
fn game_time_spawn_and_difficulty_come_from_level_overrides() {
    let world = World::copy_of("flat");
    edit_doc(&world.overworld(saved_data::LEVEL_OVERRIDES), |root| {
        let data = root.compound_entry("data");
        data.insert("game_time", 123i64);
        data.insert(
            "spawn",
            Compound::new()
                .with("pos", vec![5, 70, 6])
                .with("yaw", 90.0f32)
                .with("pitch", 10.0f32),
        );
        data.insert(
            "difficulty_settings",
            Compound::new()
                .with("difficulty", "hard")
                .with("hardcore", true)
                .with("locked", true),
        );
    });
    let (_, info) = world.read();
    assert_eq!(info.game_time, 123);
    assert_eq!(
        info.spawn,
        SpawnPoint {
            pos: BlockPos::new(5, 70, 6),
            yaw: 90.0,
            pitch: 10.0,
            ..Default::default()
        }
    );
    assert_eq!(info.difficulty, Difficulty::Hard);
    assert!(info.hardcore);
    assert!(info.difficulty_locked);
}

#[test]
fn invalid_override_fields_fall_back_to_level_dat_one_by_one() {
    let world = World::copy_of("flat");
    edit_doc(&world.overworld(saved_data::LEVEL_OVERRIDES), |root| {
        let data = root.compound_entry("data");
        data.remove("game_time");
        data.insert("spawn", Compound::new().with("pos", vec![1, 2]));
        data.insert("difficulty_settings", Compound::new());
    });
    world.edit_level_dat(|data| {
        data.insert("Time", 77i64);
        data.compound_entry("spawn").insert("pos", vec![9, 8, 7]);
        data.compound_entry("difficulty_settings")
            .insert("difficulty", "peaceful");
    });
    let (_, info) = world.read();
    assert_eq!(info.game_time, 77);
    assert_eq!(info.spawn.pos, BlockPos::new(9, 8, 7));
    assert_eq!(info.difficulty, Difficulty::Peaceful);
}

#[test]
fn the_terrain_world_is_a_noise_world() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("terrain");
    let before = world.snapshot();
    let (_, info) = world.read();
    assert_eq!(info.seed, 1_234_567_890);
    assert_eq!(
        info.generator(),
        &StoredGenerator::Noise {
            settings: Some("minecraft:overworld".to_owned()),
            biome_source: plank_ports::StoredBiomeSource::MultiNoise {
                preset: Some("minecraft:overworld".to_owned()),
            },
            generate_structures: true,
        }
    );
    assert_eq!(info.spawn.pos, BlockPos::new(0, 73, 0));
    assert_eq!(info.game_time, 294_091);
    assert_eq!(info.clocks, clocks_at(294_091));
    // No game_rules file: the rule's default.
    assert!(info.advance_time());
    assert_eq!(
        info.world_uuid,
        Some(uuid_from_ints([
            142_137_964,
            697_516_125,
            -1_380_315_040,
            228_424_526
        ]))
    );
    // It has Paper's data, so nothing is imported or written.
    assert_eq!(world.snapshot(), before);
}

#[test]
fn inline_noise_settings_read_as_noise_without_an_id() {
    let world = World::copy_of("terrain");
    edit_doc(&world.overworld(saved_data::WORLD_GEN_SETTINGS), |root| {
        let generator = root
            .compound_entry("data")
            .compound_entry("dimensions")
            .compound_entry("minecraft:overworld")
            .compound_entry("generator");
        generator.insert("settings", Compound::new().with("sea_level", 63i32));
    });
    let (_, info) = world.read();
    assert_eq!(
        info.generator(),
        &StoredGenerator::Noise {
            settings: None,
            biome_source: plank_ports::StoredBiomeSource::MultiNoise {
                preset: Some("minecraft:overworld".to_owned()),
            },
            generate_structures: true,
        }
    );
}

// --- saving ---------------------------------------------------------------------------------

/// The `level.dat` keys a save rewrites (R54).
const OWNED_LEVEL_KEYS: [&str; 11] = [
    "Time",
    "LastPlayed",
    "LevelName",
    "GameType",
    "DataVersion",
    "version",
    "Version",
    "ServerBrands",
    "WasModded",
    "version_history",
    "paperSpawnDimension",
];

#[test]
fn a_save_rewrites_only_the_owned_values() {
    let world = World::copy_of("flat");
    let before = world.snapshot();
    let original_level = doc(&world.paths.level_dat());
    let original_overrides = doc(&world.overworld(saved_data::LEVEL_OVERRIDES));
    let (mut documents, _) = world.read();

    documents.apply_save(&save(400_000), 1_800_000_000_000);
    documents.write().unwrap();

    // level.dat: the previous file became level.dat_old; only the owned keys changed.
    assert_eq!(
        fs::read(world.paths.level_dat_old()).unwrap(),
        before[Path::new("level.dat")]
    );
    let level = doc(&world.paths.level_dat());
    let (old, new) = (
        original_level.compound("Data").unwrap(),
        level.compound("Data").unwrap(),
    );
    assert_eq!(new.len(), old.len());
    for (key, value) in old.iter() {
        if !OWNED_LEVEL_KEYS.contains(&key) {
            assert_eq!(new.get(key), Some(value), "{key}");
        }
    }
    assert_eq!(new.get("Time"), Some(&Tag::Long(400_000)));
    assert_eq!(new.get("LastPlayed"), Some(&Tag::Long(1_800_000_000_000)));
    assert_eq!(new.string("LevelName"), Some("world"));
    assert_eq!(new.get("GameType"), Some(&Tag::Int(1)));
    assert_eq!(new.get("DataVersion"), Some(&Tag::Int(5023)));
    assert_eq!(new.get("version"), Some(&Tag::Int(19133)));
    assert_eq!(new.get("Version"), old.get("Version"));
    assert_eq!(
        new.get("ServerBrands"),
        Some(&Tag::List(vec![Tag::from("Paper"), Tag::from("Plank")]))
    );
    assert_eq!(new.get("WasModded"), Some(&Tag::Byte(1)));
    assert_eq!(new.get("version_history"), old.get("version_history"));
    assert_eq!(
        new.string("paperSpawnDimension"),
        Some("minecraft:overworld")
    );
    assert_eq!(
        new.string("Bukkit.Version"),
        Some("Paper/26.3-251-da964e3 (MC: 26.3)/26.3.build.251-stable")
    );

    // The per-dimension clocks hold only total_ticks (the defaults are omitted).
    let clocks = doc(&world.overworld(saved_data::WORLD_CLOCKS));
    assert_eq!(
        clocks,
        Compound::new().with("DataVersion", 5023i32).with(
            "data",
            Compound::new()
                .with(
                    "minecraft:overworld",
                    Compound::new().with("total_ticks", 400_000i64)
                )
                .with(
                    "minecraft:the_end",
                    Compound::new().with("total_ticks", 400_000i64)
                )
        )
    );

    // level_overrides: only game_time changed.
    let mut expected = original_overrides;
    expected
        .compound_entry("data")
        .insert("game_time", 400_000i64);
    assert_eq!(doc(&world.overworld(saved_data::LEVEL_OVERRIDES)), expected);

    // Everything else is byte-identical, including the stale root world_clocks.
    let after = world.snapshot();
    let rewritten = [
        PathBuf::from("level.dat"),
        PathBuf::from("level.dat_old"),
        world.relative(&world.overworld(saved_data::WORLD_CLOCKS)),
        world.relative(&world.overworld(saved_data::LEVEL_OVERRIDES)),
    ];
    for (path, bytes) in &before {
        if !rewritten.contains(path) {
            assert_eq!(after.get(path), Some(bytes), "{}", path.display());
        }
    }
    assert_eq!(after.len(), before.len());
    // No temporary file is left behind.
    assert!(
        temp_files(world.root()).is_empty(),
        "{:?}",
        temp_files(world.root())
    );
    let data_dir = world.overworld(saved_data::WORLD_CLOCKS);
    assert!(temp_files(data_dir.parent().unwrap()).is_empty());
}

#[test]
fn every_save_rotates_level_dat_old() {
    let world = World::copy_of("flat");
    let (mut documents, _) = world.read();
    documents.apply_save(&save(400_000), 1);
    documents.write().unwrap();
    let first = fs::read(world.paths.level_dat()).unwrap();
    documents.apply_save(&save(400_100), 2);
    documents.write().unwrap();
    assert_eq!(fs::read(world.paths.level_dat_old()).unwrap(), first);
    let level = doc(&world.paths.level_dat());
    let data = level.compound("Data").unwrap();
    assert_eq!(data.get("Time"), Some(&Tag::Long(400_100)));
    assert_eq!(data.get("LastPlayed"), Some(&Tag::Long(2)));
    // The brand and the history are appended once, not once per save.
    assert_eq!(
        data.get("ServerBrands"),
        Some(&Tag::List(vec![Tag::from("Paper"), Tag::from("Plank")]))
    );
    assert_eq!(
        data.get("version_history"),
        Some(&Tag::List(vec![Tag::Int(5023)]))
    );
}

#[test]
fn clock_defaults_are_omitted_and_unknown_clocks_are_kept() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    let clocks_path = world.overworld(saved_data::WORLD_CLOCKS);
    edit_doc(&clocks_path, |root| {
        let data = root.compound_entry("data");
        data.insert("plank:test", Compound::new().with("total_ticks", 5i64));
        data.compound_entry("minecraft:overworld")
            .insert("plank:extra", 1i8);
    });
    let (mut documents, info) = world.read();
    assert_eq!(info.clocks, clocks_at(FLAT_TIME));

    let mut odd = save(10);
    odd.clocks[0].partial_tick = 0.5;
    odd.clocks[0].rate = 0.25;
    odd.clocks[0].paused = true;
    documents.apply_save(&odd, 0);
    documents.write().unwrap();
    let data = data_of(&clocks_path);
    assert_eq!(
        data.compound("minecraft:overworld"),
        Some(
            &Compound::new()
                .with("total_ticks", 10i64)
                .with("plank:extra", 1i8)
                .with("partial_tick", 0.5f32)
                .with("rate", 0.25f32)
                .with("paused", true)
        )
    );
    assert_eq!(
        data.compound("plank:test"),
        Some(&Compound::new().with("total_ticks", 5i64))
    );
    let (_, reread) = world.read();
    assert_eq!(reread.clocks[0], odd.clocks[0]);

    documents.apply_save(&save(20), 0);
    documents.write().unwrap();
    let data = data_of(&clocks_path);
    assert_eq!(
        data.compound("minecraft:overworld"),
        Some(
            &Compound::new()
                .with("total_ticks", 20i64)
                .with("plank:extra", 1i8)
        )
    );
    assert!(data.contains_key("plank:test"));
}

#[test]
fn a_missing_clock_file_is_created_by_the_first_save() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    let clocks_path = world.overworld(saved_data::WORLD_CLOCKS);
    fs::remove_file(&clocks_path).unwrap();
    let (mut documents, info) = world.read();
    // Paper's data is still complete, so the stale root copy is not used.
    assert_eq!(info.clocks, clocks_at(0));
    assert!(!clocks_path.exists());
    documents.apply_save(&save(50), 0);
    documents.write().unwrap();
    assert_eq!(
        super::saved_data::read_clocks(Some(&data_of(&clocks_path))),
        clocks_at(50)
    );
}

#[test]
fn write_tries_every_file_and_reports_the_first_failure() {
    let world = World::copy_of("flat");
    let (mut documents, _) = world.read();
    let clocks_path = world.overworld(saved_data::WORLD_CLOCKS);
    let overrides_path = world.overworld(saved_data::LEVEL_OVERRIDES);
    // Something that cannot be replaced by a file appears where the clocks live.
    fs::remove_file(&clocks_path).unwrap();
    fs::create_dir(&clocks_path).unwrap();

    documents.apply_save(&save(9_000), 0);
    let error = documents.write().unwrap_err();
    assert_eq!(error.path(), clocks_path);
    assert!(!error.is_corrupt());
    assert!(clocks_path.is_dir());
    // The other two files were still saved.
    assert_eq!(
        data_of(&overrides_path).get("game_time"),
        Some(&Tag::Long(9_000))
    );
    assert_eq!(
        doc(&world.paths.level_dat())
            .compound("Data")
            .unwrap()
            .get("Time"),
        Some(&Tag::Long(9_000))
    );
}

// --- level.dat failures ---------------------------------------------------------------------

#[test]
fn refused_level_dat_messages() {
    let world = World::copy_of("flat");
    let level_dat = world.paths.level_dat();
    world.edit_level_dat(|data| {
        data.insert("DataVersion", 4903i32);
    });
    let before = world.snapshot();
    assert_eq!(
        world.read_err().to_string(),
        format!(
            "Refusing to open world 'world': {} has DataVersion 4903, but Plank reads only \
             Minecraft 26.3 worlds (DataVersion 5016-5023). Open the world once in Paper 26.3 \
             and stop it cleanly to upgrade it.",
            level_dat.display()
        )
    );
    // A refused level.dat is not replaced by its backup.
    assert_eq!(world.snapshot(), before);

    world.edit_level_dat(|data| {
        data.insert("DataVersion", 5100i32);
    });
    assert_eq!(
        world.read_err().to_string(),
        format!(
            "Refusing to open world 'world': {} was saved by a newer Minecraft version \
             (DataVersion 5100); Plank supports up to 5023 and never downgrades.",
            level_dat.display()
        )
    );

    world.edit_level_dat(|data| {
        data.insert("DataVersion", 5023i32);
        data.insert("version", 19131i32);
    });
    assert_eq!(world.read_err().to_string(), "Unknown data version: 4abb");
}

#[test]
fn a_corrupt_level_dat_is_restored_from_level_dat_old() {
    let world = World::copy_of("flat");
    let old_bytes = fs::read(world.paths.level_dat_old()).unwrap();
    fs::write(world.paths.level_dat(), b"not gzip").unwrap();

    let (_, info) = world.read();
    assert_eq!(info.seed, 1_234_567_890);
    assert_eq!(fs::read(world.paths.level_dat()).unwrap(), old_bytes);
    assert!(!world.paths.level_dat_old().exists());
    let corrupted: Vec<PathBuf> = fs::read_dir(world.root())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("level.dat_corrupted_"))
        })
        .collect();
    assert_eq!(corrupted.len(), 1, "{corrupted:?}");
    assert_eq!(fs::read(&corrupted[0]).unwrap(), b"not gzip");
    let name = corrupted[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    // `level.dat_corrupted_yyyy-MM-dd_HH-mm-ss`
    assert_eq!(name.len(), "level.dat_corrupted_".len() + 19, "{name}");
}

#[test]
fn a_missing_level_dat_is_restored_from_level_dat_old() {
    let world = World::copy_of("flat");
    let old_bytes = fs::read(world.paths.level_dat_old()).unwrap();
    fs::remove_file(world.paths.level_dat()).unwrap();
    let (_, info) = world.read();
    assert_eq!(info.world_uuid, Some(flat_uuid()));
    assert_eq!(fs::read(world.paths.level_dat()).unwrap(), old_bytes);
    assert!(!world.paths.level_dat_old().exists());
}

#[test]
fn unusable_level_files_refuse_to_start_and_rename_nothing() {
    /// A level file's planted content; `None` deletes it.
    type Content = Option<&'static [u8]>;
    let cases: [(&str, Content, Content); 3] = [
        ("both corrupt", Some(b"junk"), Some(b"junk")),
        ("corrupt, no backup", Some(b"junk"), None),
        ("missing, corrupt backup", None, Some(b"junk")),
    ];
    for (name, main, old) in cases {
        let world = World::copy_of("flat");
        match main {
            Some(bytes) => fs::write(world.paths.level_dat(), bytes).unwrap(),
            None => fs::remove_file(world.paths.level_dat()).unwrap(),
        }
        match old {
            Some(bytes) => fs::write(world.paths.level_dat_old(), bytes).unwrap(),
            None => fs::remove_file(world.paths.level_dat_old()).unwrap(),
        }
        let before = world.snapshot();
        let error = world.read_err();
        assert!(
            matches!(error, OpenError::LevelUnreadable { .. }),
            "{name}: {error:?}"
        );
        assert_eq!(world.snapshot(), before, "{name}");
    }

    // A corrupt level.dat whose backup is refused: the backup's refusal, nothing renamed.
    let world = World::copy_of("flat");
    fs::write(world.paths.level_dat(), b"junk").unwrap();
    edit_doc(&world.paths.level_dat_old(), |root| {
        root.compound_entry("Data").insert("DataVersion", 4903i32);
    });
    let before = world.snapshot();
    let error = world.read_err();
    assert!(
        matches!(&error, OpenError::TooOld { file, .. } if *file == world.paths.level_dat_old()),
        "{error:?}"
    );
    assert_eq!(world.snapshot(), before);
}

#[test]
fn an_unreadable_level_dat_is_an_io_error_and_nothing_is_renamed() {
    let world = World::copy_of("flat");
    fs::remove_file(world.paths.level_dat()).unwrap();
    fs::create_dir(world.paths.level_dat()).unwrap();
    let before = world.snapshot();
    let error = world.read_err();
    assert!(
        matches!(&error, OpenError::Io { path, .. } if *path == world.paths.level_dat()),
        "{error:?}"
    );
    assert!(
        error
            .to_string()
            .ends_with("refusing to start (nothing was renamed)")
    );
    assert!(world.paths.level_dat().is_dir());
    assert_eq!(world.snapshot(), before);

    // The same when level.dat is corrupt and level.dat_old cannot be read.
    let world = World::copy_of("flat");
    fs::write(world.paths.level_dat(), b"junk").unwrap();
    fs::remove_file(world.paths.level_dat_old()).unwrap();
    fs::create_dir(world.paths.level_dat_old()).unwrap();
    let error = world.read_err();
    assert!(matches!(error, OpenError::Io { .. }), "{error:?}");
    assert_eq!(fs::read(world.paths.level_dat()).unwrap(), b"junk");
}

#[test]
fn a_folder_without_level_files_has_no_world() {
    let world = World::empty();
    assert!(read_level(&world.paths, "world").unwrap().is_none());
    // Saved data alone does not make a world (the caller's orphan check refuses it).
    let world = World::copy_of("flat");
    fs::remove_file(world.paths.level_dat()).unwrap();
    fs::remove_file(world.paths.level_dat_old()).unwrap();
    assert!(read_level(&world.paths, "world").unwrap().is_none());
}

// --- saved data refusals --------------------------------------------------------------------

#[test]
fn world_gen_settings_must_exist_somewhere() {
    let world = World::copy_of("flat");
    fs::remove_file(world.overworld(saved_data::WORLD_GEN_SETTINGS)).unwrap();
    let before = world.snapshot();
    let error = world.read_err();
    let OpenError::MissingWorldGenSettings { level, searched } = &error else {
        panic!("expected MissingWorldGenSettings, got {error:?}");
    };
    assert_eq!(level, "world");
    assert_eq!(
        searched,
        &[
            world.overworld(saved_data::WORLD_GEN_SETTINGS),
            world.root_copy(saved_data::WORLD_GEN_SETTINGS)
        ]
    );
    assert!(
        error
            .to_string()
            .starts_with("World 'world' has no world_gen_settings.dat")
    );
    // Refusing to start imports nothing.
    assert_eq!(world.snapshot(), before);
}

#[test]
fn unusable_world_gen_settings_refuse_to_start() {
    let settings = |world: &World| world.overworld(saved_data::WORLD_GEN_SETTINGS);

    let world = World::copy_of("flat");
    edit_doc(&settings(&world), |root| {
        root.insert("DataVersion", 4671i32);
    });
    let error = world.read_err().to_string();
    assert!(
        error.contains("world_gen_settings.dat") && error.contains("DataVersion 4671"),
        "{error}"
    );

    let world = World::copy_of("flat");
    edit_doc(&settings(&world), |root| {
        root.insert("DataVersion", 5024i32);
    });
    assert!(matches!(
        world.read_err(),
        OpenError::TooNew { found: 5024, .. }
    ));

    let world = World::copy_of("flat");
    fs::write(settings(&world), b"junk").unwrap();
    assert!(matches!(
        world.read_err(),
        OpenError::UnreadableSavedData { .. }
    ));

    let world = World::copy_of("flat");
    edit_doc(&settings(&world), |root| {
        root.compound_entry("data").remove("seed");
    });
    let error = world.read_err();
    assert!(
        matches!(&error, OpenError::UnreadableSavedData { reason, .. } if reason.contains("seed")),
        "{error:?}"
    );

    let world = World::copy_of("flat");
    fs::remove_file(settings(&world)).unwrap();
    fs::create_dir(settings(&world)).unwrap();
    assert!(matches!(
        world.read_err(),
        OpenError::UnreadableSavedData { .. }
    ));
}

#[test]
fn refused_saved_data_falls_back_to_defaults_and_is_never_rewritten() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    let refuse = |path: &Path| {
        edit_doc(path, |root| {
            root.remove("DataVersion");
        });
    };
    let clocks_path = world.overworld(saved_data::WORLD_CLOCKS);
    let metadata_path = world.overworld(saved_data::METADATA);
    let rules_path = world.overworld(saved_data::GAME_RULES);
    edit_doc(&rules_path, |root| {
        root.compound_entry("data")
            .insert("minecraft:advance_time", false);
    });
    refuse(&clocks_path);
    refuse(&metadata_path);
    refuse(&rules_path);
    let before = world.snapshot();

    let (mut documents, info) = world.read();
    assert_eq!(info.clocks, clocks_at(0), "clocks rebuilt in memory");
    assert_eq!(info.world_uuid, None);
    assert!(info.advance_time(), "the rule's default");
    // has_paper_data still holds (the files exist), so nothing is imported.
    assert_eq!(world.snapshot(), before);

    documents.apply_save(&save(500), 0);
    documents.write().unwrap();
    let after = world.snapshot();
    for path in [&clocks_path, &metadata_path, &rules_path] {
        let relative = path.strip_prefix(world.root()).unwrap();
        assert_eq!(
            after.get(relative),
            before.get(relative),
            "{}",
            path.display()
        );
    }
}

#[test]
fn an_accepted_game_rule_stops_the_clocks() {
    let world = World::copy_of("flat");
    edit_doc(&world.overworld(saved_data::GAME_RULES), |root| {
        root.compound_entry("data")
            .insert("minecraft:advance_time", false);
    });
    assert!(!world.read().1.advance_time());
}

#[test]
fn a_refused_level_overrides_falls_back_to_level_dat_and_is_never_rewritten() {
    let world = World::copy_of("flat");
    let overrides_path = world.overworld(saved_data::LEVEL_OVERRIDES);
    edit_doc(&overrides_path, |root| {
        root.remove("DataVersion");
    });
    world.edit_level_dat(|data| {
        data.insert("Time", 1000i64);
        data.compound_entry("spawn").insert("pos", vec![1, 2, 3]);
    });
    let overrides_bytes = fs::read(&overrides_path).unwrap();

    let (mut documents, info) = world.read();
    assert_eq!(info.game_time, 1000);
    assert_eq!(info.spawn.pos, BlockPos::new(1, 2, 3));
    assert_eq!(info.difficulty, Difficulty::Easy);

    documents.apply_save(&save(2000), 0);
    documents.write().unwrap();
    assert_eq!(fs::read(&overrides_path).unwrap(), overrides_bytes);
    assert_eq!(
        doc(&world.paths.level_dat())
            .compound("Data")
            .unwrap()
            .get("Time"),
        Some(&Tag::Long(2000))
    );
}

#[test]
fn root_and_overworld_copies_that_differ_are_detected() {
    let world = World::copy_of("flat");
    // Paper's stale root world_clocks (total_ticks 0) differs from the overworld copy.
    assert!(copies_differ(&world.paths, saved_data::WORLD_CLOCKS).unwrap());
    // No root copy.
    assert!(!copies_differ(&world.paths, saved_data::GAME_RULES).unwrap());
    // Identical copies.
    fs::copy(
        world.overworld(saved_data::WEATHER),
        world.root_copy(saved_data::WEATHER),
    )
    .unwrap();
    assert!(!copies_differ(&world.paths, saved_data::WEATHER).unwrap());
}

// --- import ---------------------------------------------------------------------------------

/// The flat world rearranged into vanilla's layout: the overworld's `data/minecraft` files
/// moved to the root `data/minecraft`, and `data/paper` deleted.
fn vanilla_layout() -> World {
    let world = World::copy_of("flat");
    for id in [
        saved_data::WORLD_GEN_SETTINGS,
        saved_data::WORLD_CLOCKS,
        saved_data::GAME_RULES,
        saved_data::WEATHER,
    ] {
        fs::rename(world.overworld(id), world.root_copy(id)).unwrap();
    }
    fs::remove_dir_all(world.overworld(saved_data::METADATA).parent().unwrap()).unwrap();
    world
}

fn root_files(world: &World) -> BTreeMap<PathBuf, Vec<u8>> {
    world
        .snapshot()
        .into_iter()
        .filter(|(path, _)| path.starts_with("data"))
        .collect()
}

#[test]
fn a_vanilla_layout_is_imported_and_root_files_stay_untouched() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = vanilla_layout();
    let root_before = root_files(&world);
    assert_eq!(root_before.len(), 4);

    let (mut documents, info) = world.read();
    assert_eq!(info.seed, 1_234_567_890);
    assert_eq!(
        info.generator(),
        &StoredGenerator::Flat(FlatSettings::classic())
    );
    assert_eq!(info.clocks, clocks_at(FLAT_TIME));
    assert_eq!(info.game_time, FLAT_TIME);
    assert_eq!(info.spawn.pos, BlockPos::new(0, -60, 0));

    // The four existing files were copied byte for byte; nothing else was invented.
    for id in [
        saved_data::WORLD_GEN_SETTINGS,
        saved_data::WORLD_CLOCKS,
        saved_data::GAME_RULES,
        saved_data::WEATHER,
    ] {
        assert_eq!(
            fs::read(world.overworld(id)).unwrap(),
            fs::read(world.root_copy(id)).unwrap(),
            "{id}"
        );
    }
    for id in [saved_data::SCHEDULED_EVENTS, saved_data::WANDERING_TRADER] {
        assert!(!world.overworld(id).exists(), "{id}");
    }
    // Paper's files were created: a random UUID (no uid.dat) and level.dat's values.
    let uuid = saved_data::metadata_uuid(&data_of(&world.overworld(saved_data::METADATA)));
    assert!(uuid.is_some());
    assert_eq!(info.world_uuid, uuid);
    assert_eq!(uuid.unwrap().get_version_num(), 4);
    let overrides = doc(&world.overworld(saved_data::LEVEL_OVERRIDES));
    assert_eq!(overrides.get("DataVersion"), Some(&Tag::Int(5023)));
    assert_eq!(
        overrides.compound("data"),
        Some(
            &Compound::new()
                .with(
                    "spawn",
                    Compound::new()
                        .with("pos", vec![0, -60, 0])
                        .with("yaw", 0.0f32)
                        .with("pitch", 0.0f32)
                )
                .with("game_time", FLAT_TIME)
                .with("initialized", true)
                .with("game_type", 0i32)
                .with(
                    "difficulty_settings",
                    Compound::new()
                        .with("difficulty", "easy")
                        .with("hardcore", false)
                        .with("locked", false)
                )
        )
    );
    assert_eq!(root_files(&world), root_before);

    // Saves go to the overworld copies, never to the root ones.
    documents.apply_save(&save(400_000), 0);
    documents.write().unwrap();
    assert_eq!(root_files(&world), root_before);
    assert_eq!(
        super::saved_data::read_clocks(Some(&data_of(&world.overworld(saved_data::WORLD_CLOCKS)))),
        clocks_at(400_000)
    );
    assert_eq!(
        data_of(&world.overworld(saved_data::LEVEL_OVERRIDES)).get("game_time"),
        Some(&Tag::Long(400_000))
    );

    // The world now has Paper's data: reopening imports nothing and keeps the UUID.
    let before = world.snapshot();
    let (_, again) = world.read();
    assert_eq!(again.world_uuid, uuid);
    assert_eq!(world.snapshot(), before);
}

#[test]
fn the_import_never_replaces_an_existing_file() {
    let world = vanilla_layout();
    // An overworld copy that differs from the root one, and a folder where a file is expected.
    let weather = world.overworld(saved_data::WEATHER);
    put(
        &weather,
        &saved_data::wrap(Compound::new().with("raining", true)),
    );
    let weather_bytes = fs::read(&weather).unwrap();
    let rules = world.overworld(saved_data::GAME_RULES);
    fs::create_dir_all(&rules).unwrap();

    let (_, info) = world.read();
    assert_eq!(fs::read(&weather).unwrap(), weather_bytes);
    assert!(rules.is_dir());
    // The unreadable overworld game_rules is ignored, not replaced by the root copy.
    assert!(info.advance_time());
    assert!(world.overworld(saved_data::WORLD_GEN_SETTINGS).is_file());
}

#[test]
fn an_existing_metadata_is_kept_when_only_level_overrides_is_missing() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    let metadata = world.overworld(saved_data::METADATA);
    let metadata_bytes = fs::read(&metadata).unwrap();
    let overrides = world.overworld(saved_data::LEVEL_OVERRIDES);
    fs::remove_file(&overrides).unwrap();
    let root_before = root_files(&world);

    let (_, info) = world.read();
    assert_eq!(fs::read(&metadata).unwrap(), metadata_bytes);
    assert_eq!(info.world_uuid, Some(flat_uuid()));
    assert!(overrides.is_file());
    assert_eq!(
        data_of(&overrides).get("game_time"),
        Some(&Tag::Long(FLAT_TIME))
    );
    // The overworld already had every other file: the stale root clocks were not imported.
    assert_eq!(info.clocks, clocks_at(FLAT_TIME));
    assert_eq!(root_files(&world), root_before);
}

#[test]
fn uid_dat_seeds_the_world_uuid_and_stays() {
    let world = vanilla_layout();
    let legacy = Uuid::parse_str("0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0").unwrap();
    fs::write(world.paths.uid_dat(), legacy.as_bytes()).unwrap();
    let (_, info) = world.read();
    assert_eq!(info.world_uuid, Some(legacy));
    assert_eq!(
        saved_data::metadata_uuid(&data_of(&world.overworld(saved_data::METADATA))),
        Some(legacy)
    );
    assert_eq!(fs::read(world.paths.uid_dat()).unwrap(), legacy.as_bytes());
}

#[test]
fn a_refused_root_copy_is_imported_but_never_rewritten() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = vanilla_layout();
    edit_doc(&world.root_copy(saved_data::WORLD_CLOCKS), |root| {
        root.remove("DataVersion");
    });
    let (mut documents, info) = world.read();
    assert_eq!(info.clocks, clocks_at(0));
    let imported = fs::read(world.overworld(saved_data::WORLD_CLOCKS)).unwrap();
    assert_eq!(
        imported,
        fs::read(world.root_copy(saved_data::WORLD_CLOCKS)).unwrap()
    );
    documents.apply_save(&save(10), 0);
    documents.write().unwrap();
    assert_eq!(
        fs::read(world.overworld(saved_data::WORLD_CLOCKS)).unwrap(),
        imported
    );
}

// --- new worlds -----------------------------------------------------------------------------

#[test]
fn a_new_world_has_papers_layout_and_reads_back() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::empty();
    create_world(&world.paths, "world", &new_world_options()).unwrap();

    // GP4: world_gen_settings equals the file Paper wrote for the same seed and preset.
    let flat = World::copy_of("flat");
    assert_eq!(
        doc(&world.overworld(saved_data::WORLD_GEN_SETTINGS)),
        doc(&flat.overworld(saved_data::WORLD_GEN_SETTINGS))
    );
    // world_clocks equals Paper's untouched copy (all clocks at 0).
    assert_eq!(
        doc(&world.overworld(saved_data::WORLD_CLOCKS)),
        doc(&flat.root_copy(saved_data::WORLD_CLOCKS))
    );
    // level_overrides equals Paper's but for the game time and the `initialized` flag (the
    // fixture's world has run its spawn search, this one has not); metadata has its shape.
    let mut paper_overrides = doc(&flat.overworld(saved_data::LEVEL_OVERRIDES));
    let data = paper_overrides.compound_entry("data");
    data.insert("game_time", 0i64);
    data.insert("initialized", false);
    assert_eq!(
        doc(&world.overworld(saved_data::LEVEL_OVERRIDES)),
        paper_overrides
    );
    assert_eq!(
        shape(&doc(&world.overworld(saved_data::METADATA))),
        shape(&doc(&flat.overworld(saved_data::METADATA)))
    );
    // level.dat has Paper's key types for every key Plank writes.
    let ours = shape(&doc(&world.paths.level_dat()));
    let papers = shape(&doc(&flat.paths.level_dat()));
    for (key, kind) in &ours {
        if key.starts_with(".Data.DataPacks.Enabled") {
            continue;
        }
        assert_eq!(papers.get(key), Some(kind), "{key}");
    }
    // Gzip files with vanilla's header.
    for path in [
        world.paths.level_dat(),
        world.overworld(saved_data::WORLD_GEN_SETTINGS),
        world.overworld(saved_data::METADATA),
    ] {
        assert_eq!(
            fs::read(&path).unwrap()[..10],
            [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]
        );
    }
    // No root data/minecraft, no backup, nothing else.
    assert!(!world.root().join("data").exists());
    assert!(!world.paths.level_dat_old().exists());
    assert_eq!(world.snapshot().len(), 5);

    let (_, info) = world.read();
    assert_eq!(info.seed, 1_234_567_890);
    assert_eq!(
        info.generator(),
        &StoredGenerator::Flat(FlatSettings::classic())
    );
    assert_eq!(info.spawn.pos, BlockPos::new(0, -60, 0));
    assert_eq!(info.game_time, 0);
    assert_eq!(info.clocks, clocks_at(0));
    assert_eq!(info.difficulty, Difficulty::Easy);
    assert!(!info.hardcore);
    let uuid = info.world_uuid.unwrap();
    assert_eq!(uuid.get_version_num(), 4);
    // Reading the new world imports nothing.
    assert_eq!(world.snapshot().len(), 5);
}

#[test]
fn new_world_options_are_stored() {
    let world = World::empty();
    let options = NewWorldOptions {
        seed: -5,
        game_mode: GameMode::Creative,
        difficulty: Difficulty::Hard,
        hardcore: true,
        preset: crate::WorldPreset::Flat(FlatSettings {
            biome: "minecraft:desert".to_owned(),
            ..FlatSettings::classic()
        }),
        generate_structures: false,
        spawn_y: 4,
    };
    create_world(&world.paths, "lobby", &options).unwrap();
    let (_, info) = read_level(&world.paths, "lobby").unwrap().unwrap();
    assert_eq!(info.level_name, "lobby");
    assert_eq!(info.seed, -5);
    let StoredGenerator::Flat(flat) = info.generator().clone() else {
        panic!("expected flat");
    };
    assert_eq!(flat.biome, "minecraft:desert");
    assert_eq!(info.spawn.pos, BlockPos::new(0, 4, 0));
    assert_eq!(info.difficulty, Difficulty::Hard);
    assert!(info.hardcore);
    let level = doc(&world.paths.level_dat());
    let data = level.compound("Data").unwrap();
    assert_eq!(data.string("LevelName"), Some("lobby"));
    assert_eq!(data.get("GameType"), Some(&Tag::Int(1)));
    assert_eq!(
        data_of(&world.overworld(saved_data::LEVEL_OVERRIDES)).get("game_type"),
        Some(&Tag::Int(1))
    );
}

/// Vanilla's `setupDebugLevel` runs only for a new debug world: peaceful and locked
/// difficulty, spectator mode, noon, and no weather cycle, whatever is configured.
#[test]
fn a_new_debug_world_is_peaceful_locked_spectator_noon_and_without_weather() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::empty();
    let options = NewWorldOptions {
        game_mode: GameMode::Creative,
        difficulty: Difficulty::Hard,
        preset: crate::WorldPreset::Debug,
        spawn_y: 80,
        ..new_world_options()
    };
    create_world(&world.paths, "debug", &options).unwrap();
    let (_, info) = read_level(&world.paths, "debug").unwrap().unwrap();
    assert_eq!(info.generator(), &StoredGenerator::Debug);
    assert_eq!(info.difficulty, Difficulty::Peaceful);
    assert!(info.difficulty_locked);
    let clock = |id: &str| info.clocks.iter().find(|c| c.id == id).unwrap().total_ticks;
    assert_eq!(clock("minecraft:overworld"), 6000);
    assert_eq!(clock("minecraft:the_end"), 0);
    assert!(
        info.game_rules
            .contains(&("advance_weather".to_owned(), GameRuleSetting::Bool(false)))
    );
    let level = doc(&world.paths.level_dat());
    let data = level.compound("Data").unwrap();
    assert_eq!(data.get("GameType"), Some(&Tag::Int(3)));
    assert_eq!(
        data_of(&world.overworld(saved_data::LEVEL_OVERRIDES)).get("game_type"),
        Some(&Tag::Int(3))
    );

    // Any other preset keeps what is configured, unlocked, with the rule at its default.
    let world = World::empty();
    let options = NewWorldOptions {
        game_mode: GameMode::Creative,
        difficulty: Difficulty::Hard,
        ..new_world_options()
    };
    create_world(&world.paths, "flat", &options).unwrap();
    let (_, info) = read_level(&world.paths, "flat").unwrap().unwrap();
    assert_eq!(info.difficulty, Difficulty::Hard);
    assert!(!info.difficulty_locked);
    assert!(
        info.game_rules
            .iter()
            .all(|(name, _)| name != "advance_weather")
    );
}

#[test]
fn a_new_normal_world_stores_generate_structures_as_configured() {
    for generate_structures in [true, false] {
        let world = World::empty();
        let options = NewWorldOptions {
            preset: crate::WorldPreset::Normal,
            generate_structures,
            ..new_world_options()
        };
        create_world(&world.paths, "world", &options).unwrap();
        let (_, info) = read_level(&world.paths, "world").unwrap().unwrap();
        assert_eq!(
            info.generator(),
            &StoredGenerator::Noise {
                settings: Some("minecraft:overworld".to_owned()),
                biome_source: plank_ports::StoredBiomeSource::MultiNoise {
                    preset: Some("minecraft:overworld".to_owned()),
                },
                generate_structures,
            }
        );
        assert_eq!(
            data_of(&world.overworld(saved_data::WORLD_GEN_SETTINGS)).get("generate_structures"),
            Some(&Tag::Byte(i8::from(generate_structures)))
        );
    }
    // A superflat world stores it as configured, like vanilla.
    let world = World::empty();
    let options = NewWorldOptions {
        generate_structures: true,
        ..new_world_options()
    };
    create_world(&world.paths, "world", &options).unwrap();
    assert_eq!(
        data_of(&world.overworld(saved_data::WORLD_GEN_SETTINGS)).get("generate_structures"),
        Some(&Tag::Byte(1))
    );
}

#[test]
fn orphaned_world_data_refuses_creation() {
    for orphan in ["players/data/x.dat", "data/minecraft/game_rules.dat"] {
        let world = World::empty();
        let path = world.root().join(orphan);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"x").unwrap();
        let before = world.snapshot();
        let error = create_world(&world.paths, "world", &new_world_options()).unwrap_err();
        let OpenError::OrphanWorldData { dir, examples } = &error else {
            panic!("{orphan}: expected OrphanWorldData, got {error:?}");
        };
        assert_eq!(dir, world.root());
        assert_eq!(examples, std::slice::from_ref(&path), "{orphan}");
        assert_eq!(world.snapshot(), before, "{orphan}: nothing was written");
    }
}

#[test]
fn an_interrupted_creation_is_resumed_with_its_seed_and_uuid() {
    let world = World::empty();
    let settings = world.overworld(saved_data::WORLD_GEN_SETTINGS);
    let metadata = world.overworld(saved_data::METADATA);
    put(
        &settings,
        &saved_data::wrap(world_gen_settings_for_new_world(
            42,
            &FlatSettings::classic(),
        )),
    );
    let earlier = Uuid::parse_str("11111111-2222-4333-8444-555555555555").unwrap();
    put(
        &metadata,
        &saved_data::wrap(saved_data::metadata_for(earlier)),
    );
    let settings_bytes = fs::read(&settings).unwrap();
    let metadata_bytes = fs::read(&metadata).unwrap();

    create_world(&world.paths, "world", &new_world_options()).unwrap();
    assert_eq!(fs::read(&settings).unwrap(), settings_bytes);
    assert_eq!(fs::read(&metadata).unwrap(), metadata_bytes);
    let (_, info) = world.read();
    assert_eq!(info.seed, 42);
    assert_eq!(info.world_uuid, Some(earlier));
}

#[test]
fn unusable_leftovers_refuse_creation() {
    /// Puts something unusable at the settings path.
    type Plant = fn(&Path);
    let cases: [(&str, Plant); 4] = [
        ("corrupt settings", |p| fs::write(p, b"junk").unwrap()),
        ("refused settings", |p| {
            put(
                p,
                &Compound::new().with("DataVersion", 4671i32).with(
                    "data",
                    world_gen_settings_for_new_world(1, &FlatSettings::classic()),
                ),
            );
        }),
        ("settings without a seed", |p| {
            put(p, &saved_data::wrap(Compound::new()));
        }),
        ("a folder", |p| fs::create_dir_all(p).unwrap()),
    ];
    for (name, plant) in cases {
        let world = World::empty();
        let settings = world.overworld(saved_data::WORLD_GEN_SETTINGS);
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        plant(&settings);
        let error = create_world(&world.paths, "world", &new_world_options()).unwrap_err();
        assert!(
            matches!(&error, OpenError::OrphanWorldData { examples, .. } if *examples == [settings.clone()]),
            "{name}: {error:?}"
        );
        assert!(!world.paths.level_dat().exists(), "{name}");
    }

    // A metadata without a UUID.
    let world = World::empty();
    let metadata = world.overworld(saved_data::METADATA);
    put(&metadata, &saved_data::wrap(Compound::new()));
    let error = create_world(&world.paths, "world", &new_world_options()).unwrap_err();
    assert!(
        matches!(error, OpenError::OrphanWorldData { .. }),
        "{error:?}"
    );
}

#[test]
fn random_uuids_are_version_4_and_distinct() {
    let a = random_uuid();
    let b = random_uuid();
    assert_ne!(a, b);
    assert_eq!(a.get_version_num(), 4);
    assert_eq!(a.get_variant(), uuid::Variant::RFC4122);
}

// --- game rules, weather, difficulty and spawn (M6 W1-D) --------------------------------------

#[test]
fn papers_game_rules_and_weather_decode() {
    let world = World::copy_of("flat");
    let (_, info) = world.read();
    // Paper writes every rule available without experiments.
    let enabled = plank_data::game_rules::GAME_RULES
        .iter()
        .filter(|rule| rule.is_enabled_by_default())
        .count();
    assert_eq!(info.game_rules.len(), enabled);
    let weather = data_of(&world.overworld(saved_data::WEATHER));
    assert_eq!(
        info.weather.raining,
        weather.boolean("raining").unwrap(),
        "{weather:?}"
    );
    assert_eq!(
        info.weather.clear_weather_time,
        weather.int("clear_weather_time").unwrap()
    );
}

#[test]
fn game_rules_weather_difficulty_and_spawn_round_trip() {
    use plank_ports::{DifficultySetting, GameRuleSetting, WeatherSnapshot};

    let world = World::copy_of("flat");
    let rules_path = world.overworld(saved_data::GAME_RULES);
    edit_doc(&rules_path, |root| {
        root.compound_entry("data").insert("example:custom", 3i32);
    });
    let (mut documents, info) = world.read();

    let weather = WeatherSnapshot {
        clear_weather_time: 0,
        rain_time: 1234,
        thunder_time: 1234,
        raining: true,
        thundering: true,
    };
    let spawn = SpawnPoint {
        pos: BlockPos::new(5, 70, -3),
        yaw: 45.0,
        pitch: 10.0,
        ..Default::default()
    };
    let mut level_save = save(10);
    level_save.game_rules = Some(vec![
        ("advance_time".to_owned(), GameRuleSetting::Bool(false)),
        ("random_tick_speed".to_owned(), GameRuleSetting::Int(7)),
    ]);
    level_save.weather = Some(weather);
    level_save.difficulty = Some(DifficultySetting {
        difficulty: Difficulty::Peaceful,
        locked: true,
    });
    level_save.spawn = Some(spawn);
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();

    let (_, again) = world.read();
    assert!(!again.advance_time());
    assert_eq!(
        again.game_rule("random_tick_speed"),
        Some(GameRuleSetting::Int(7))
    );
    // Rules the save did not list keep their stored values.
    assert_eq!(again.game_rules.len(), info.game_rules.len());
    assert_eq!(again.weather, weather);
    assert_eq!(again.difficulty, Difficulty::Peaceful);
    assert!(again.difficulty_locked);
    assert_eq!(again.hardcore, info.hardcore);
    assert_eq!(again.spawn, spawn);

    let rules = data_of(&rules_path);
    assert_eq!(rules.int("example:custom"), Some(3));
    assert_eq!(rules.get("minecraft:advance_time"), Some(&Tag::Byte(0)));
    // level.dat follows the overworld's values, as Paper syncs them.
    let level_data = doc(&world.paths.level_dat())
        .compound("Data")
        .unwrap()
        .clone();
    let settings = level_data.compound("difficulty_settings").unwrap();
    assert_eq!(settings.string("difficulty"), Some("peaceful"));
    assert_eq!(settings.boolean("locked"), Some(true));
    let stored_spawn = level_data.compound("spawn").unwrap();
    assert_eq!(
        stored_spawn.string("dimension"),
        Some("minecraft:overworld")
    );
    assert_eq!(saved_data::read_spawn(stored_spawn, true), Some(spawn));
}

#[test]
fn absent_rules_and_weather_are_created_only_by_a_save_carrying_them() {
    use plank_ports::WeatherSnapshot;

    let world = World::copy_of("flat");
    let weather_path = world.overworld(saved_data::WEATHER);
    let rules_path = world.overworld(saved_data::GAME_RULES);
    fs::remove_file(&weather_path).unwrap();
    fs::remove_file(&rules_path).unwrap();
    let (mut documents, info) = world.read();
    assert_eq!(info.weather, WeatherSnapshot::default());
    assert!(info.game_rules.is_empty());

    documents.apply_save(&save(1), 0);
    documents.write().unwrap();
    assert!(!weather_path.exists());
    assert!(!rules_path.exists());

    let mut level_save = save(2);
    level_save.weather = Some(WeatherSnapshot {
        rain_time: 9,
        ..WeatherSnapshot::default()
    });
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();
    assert_eq!(world.read().1.weather.rain_time, 9);
    assert!(!rules_path.exists());
}

// --- other levels ---------------------------------------------------------------------------

fn level_file(world: &World, level: LevelId, id: &str) -> PathBuf {
    world
        .paths
        .saved_data(crate::DataScope::Dimension(level), id)
        .unwrap()
}

#[test]
fn every_stem_is_read_and_other_levels_get_a_world_uuid_without_writing() {
    let world = World::copy_of("flat");
    let before = world.snapshot();
    let (_, info) = world.read();
    let levels: Vec<LevelId> = info.dimensions.iter().map(|(level, _)| *level).collect();
    assert_eq!(levels, LevelId::VANILLA);
    let others: Vec<LevelId> = info.levels.iter().map(|data| data.level).collect();
    assert_eq!(others, [LevelId::NETHER, LevelId::END]);
    for data in &info.levels {
        assert_eq!(data.world_uuid.get_version_num(), 4);
        assert_ne!(Some(data.world_uuid), info.world_uuid);
        assert_eq!(info.world_uuid_of(data.level), Some(data.world_uuid));
    }
    assert_eq!(info.world_uuid_of(LevelId::OVERWORLD), Some(flat_uuid()));
    assert_eq!(world.snapshot(), before);
}

#[test]
fn a_stored_level_uuid_is_kept() {
    let world = World::copy_of("flat");
    let uuid = Uuid::from_u128(0x1234_5678_9abc_4def_8123_4567_89ab_cdef);
    put(
        &level_file(&world, LevelId::NETHER, saved_data::METADATA),
        &saved_data::wrap(saved_data::metadata_for(uuid)),
    );
    let (_, info) = world.read();
    assert_eq!(info.world_uuid_of(LevelId::NETHER), Some(uuid));
}

/// Paper keeps the difficulty per level: a level other than the overworld reads its own
/// `difficulty_settings` from its overrides, not the overworld's.
#[test]
fn other_levels_read_their_own_difficulty() {
    let world = World::copy_of("flat");
    put(
        &level_file(&world, LevelId::NETHER, saved_data::LEVEL_OVERRIDES),
        &saved_data::wrap(
            Compound::new().with(
                "difficulty_settings",
                Compound::new()
                    .with("difficulty", "hard")
                    .with("hardcore", false)
                    .with("locked", true),
            ),
        ),
    );
    let (_, info) = world.read();
    let nether = info
        .levels
        .iter()
        .find(|data| data.level == LevelId::NETHER)
        .unwrap();
    assert_eq!(nether.difficulty, Difficulty::Hard);
    assert!(nether.difficulty_locked);
    assert_eq!(info.difficulty, Difficulty::Easy);
}

#[test]
fn a_level_save_writes_only_that_levels_paper_data() {
    let world = World::copy_of("flat");
    let before = world.snapshot();
    let (mut documents, info) = world.read();
    let nether_uuid = info.world_uuid_of(LevelId::NETHER).unwrap();
    let spawn = SpawnPoint {
        pos: BlockPos::new(1, 66, 2),
        yaw: 0.0,
        pitch: 0.0,
        ..Default::default()
    };
    let nether_save = LevelSave {
        level: LevelId::NETHER,
        spawn: Some(spawn),
        ..save(500)
    };
    documents.apply_save(&nether_save, 9);
    documents.write_level(LevelId::NETHER).unwrap();

    let overrides = data_of(&level_file(
        &world,
        LevelId::NETHER,
        saved_data::LEVEL_OVERRIDES,
    ));
    assert_eq!(overrides.get("game_time"), Some(&Tag::Long(500)));
    assert_eq!(
        overrides.compound("spawn").cloned(),
        Some(saved_data::spawn_compound(spawn))
    );
    let metadata = data_of(&level_file(&world, LevelId::NETHER, saved_data::METADATA));
    assert_eq!(saved_data::metadata_uuid(&metadata), Some(nether_uuid));
    // Nothing else changed: not level.dat, not the overworld, not the end.
    let after = world.snapshot();
    let changed: Vec<&PathBuf> = after
        .iter()
        .filter(|(path, bytes)| before.get(*path) != Some(*bytes))
        .map(|(path, _)| path)
        .collect();
    assert_eq!(
        changed,
        [
            Path::new("dimensions/minecraft/the_nether/data/minecraft/world_clocks.dat"),
            Path::new("dimensions/minecraft/the_nether/data/paper/level_overrides.dat"),
            Path::new("dimensions/minecraft/the_nether/data/paper/metadata.dat"),
        ]
    );

    // A full write (the shutdown retry) writes the overworld and the saved nether again, and
    // the next read keeps the nether's UUID.
    documents.write().unwrap();
    assert!(!level_file(&world, LevelId::END, saved_data::METADATA).exists());
    let (_, again) = world.read();
    assert_eq!(again.world_uuid_of(LevelId::NETHER), Some(nether_uuid));
}

/// Paper keeps the weather saved data per level (`ServerLevel`'s own `WeatherData` in
/// that level's data folder): a nether save carrying weather writes the nether's
/// `weather.dat` only, and the next read returns it as the nether's weather while the
/// overworld's weather stays as stored.
#[test]
fn a_nether_weather_save_writes_only_the_nether_weather_document() {
    use plank_ports::WeatherSnapshot;

    let world = World::copy_of("flat");
    let overworld_before = fs::read(world.overworld(saved_data::WEATHER)).unwrap();
    let (mut documents, info) = world.read();
    let weather = WeatherSnapshot {
        clear_weather_time: 0,
        rain_time: 4321,
        thunder_time: 4321,
        raining: true,
        thundering: true,
    };
    let mut nether_save = save(500);
    nether_save.level = LevelId::NETHER;
    nether_save.weather = Some(weather);
    documents.apply_save(&nether_save, 0);
    documents.write_level(LevelId::NETHER).unwrap();

    let stored = saved_data::read_weather(Some(&data_of(&level_file(
        &world,
        LevelId::NETHER,
        saved_data::WEATHER,
    ))));
    assert_eq!(stored, weather);
    assert_eq!(
        fs::read(world.overworld(saved_data::WEATHER)).unwrap(),
        overworld_before,
        "the overworld weather document is untouched by a nether save"
    );
    let (_, again) = world.read();
    assert_eq!(again.weather_of(LevelId::NETHER), weather);
    assert_eq!(again.weather, info.weather);
}

/// Paper keeps the clock manager saved per level (one `world_clocks` document in each
/// level's data folder): a nether save carrying clocks writes the nether's document only,
/// and the next read returns them as the nether's clocks.
#[test]
fn a_nether_clock_save_writes_only_the_nether_clock_document() {
    let world = World::copy_of("flat");
    let overworld_before = fs::read(world.overworld(saved_data::WORLD_CLOCKS)).unwrap();
    let (mut documents, info) = world.read();
    let mut nether_save = save(500);
    nether_save.level = LevelId::NETHER;
    nether_save.clocks = clocks_at(777);
    documents.apply_save(&nether_save, 0);
    documents.write_level(LevelId::NETHER).unwrap();

    let stored = saved_data::read_clocks(Some(&data_of(&level_file(
        &world,
        LevelId::NETHER,
        saved_data::WORLD_CLOCKS,
    ))));
    assert_eq!(stored, clocks_at(777));
    assert_eq!(
        fs::read(world.overworld(saved_data::WORLD_CLOCKS)).unwrap(),
        overworld_before,
        "the overworld clock document is untouched by a nether save"
    );
    let (_, again) = world.read();
    assert_eq!(again.clocks_of(LevelId::NETHER), clocks_at(777).as_slice());
    assert_eq!(
        again.clocks, info.clocks,
        "the overworld clocks are unchanged"
    );
}

/// Paper keeps the game time per level in `paper/level_overrides`: the nether's stored
/// counter reads back as the nether's game time, the overworld's as its own.
#[test]
fn a_levels_game_time_comes_from_its_own_level_overrides() {
    let world = World::copy_of("flat");
    put(
        &level_file(&world, LevelId::NETHER, saved_data::LEVEL_OVERRIDES),
        &saved_data::wrap(Compound::new().with("game_time", 555_000i64)),
    );
    let (_, info) = world.read();
    assert_eq!(info.game_time_of(LevelId::NETHER), 555_000);
    assert_eq!(info.game_time_of(LevelId::OVERWORLD), info.game_time);
    assert_ne!(info.game_time_of(LevelId::NETHER), info.game_time);
}

// --- a world spawn outside the overworld ----------------------------------------------------

fn level_data_of(world: &World) -> Compound {
    doc(&world.paths.level_dat())
        .compound("Data")
        .unwrap()
        .clone()
}

fn dimension_spawn(dimension: &str, x: i32) -> Compound {
    Compound::new()
        .with("dimension", dimension)
        .with("pos", vec![x, 70, x])
        .with("yaw", 90.0f32)
        .with("pitch", 10.0f32)
}

/// A vanilla world keeps the dimension of its spawn only in `level.dat`: it must be read,
/// kept by a save that did not change the spawn, and written where Paper looks for it.
#[test]
fn a_vanilla_world_keeps_its_spawn_dimension() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = vanilla_layout();
    world.edit_level_dat(|data| {
        data.remove("paperSpawnDimension");
        data.insert("spawn", dimension_spawn("minecraft:the_nether", 40));
    });
    let spawn = SpawnPoint {
        level: LevelId::NETHER,
        pos: BlockPos::new(40, 70, 40),
        yaw: 90.0,
        pitch: 10.0,
    };
    let (mut documents, info) = world.read();
    assert_eq!(info.spawn, spawn);

    let mut level_save = save(10);
    level_save.spawn = Some(info.spawn);
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();

    let data = level_data_of(&world);
    assert_eq!(
        data.compound("spawn"),
        Some(&dimension_spawn("minecraft:the_nether", 40))
    );
    assert_eq!(
        data.string("paperSpawnDimension"),
        Some("minecraft:the_nether")
    );
    // Paper reads the nether's own overrides: a complete document, initialised, so that it
    // neither rejects it nor searches a new spawn there.
    let nether = data_of(&level_file(
        &world,
        LevelId::NETHER,
        saved_data::LEVEL_OVERRIDES,
    ));
    assert_eq!(
        nether.compound("spawn").cloned(),
        Some(saved_data::spawn_compound(spawn))
    );
    assert_eq!(nether.boolean("initialized"), Some(true));
    for key in ["game_time", "game_type", "difficulty_settings"] {
        assert!(nether.contains_key(key), "{key}");
    }
    assert_eq!(world.read().1.spawn, spawn);
}

/// Paper keeps `level.dat`'s spawn in step with the respawn level's, dimension included.
#[test]
fn level_dat_follows_a_world_spawn_set_in_another_level_and_back() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    let (mut documents, before) = world.read();
    let spawn = SpawnPoint {
        level: LevelId::NETHER,
        pos: BlockPos::new(40, 70, 40),
        yaw: 90.0,
        pitch: 10.0,
    };
    let mut level_save = save(10);
    level_save.spawn = Some(spawn);
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();
    assert_eq!(
        level_data_of(&world).compound("spawn"),
        Some(&dimension_spawn("minecraft:the_nether", 40))
    );

    let mut level_save = save(20);
    level_save.spawn = Some(before.spawn);
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();
    let data = level_data_of(&world);
    assert_eq!(
        data.compound("spawn").and_then(|s| s.string("dimension")),
        Some("minecraft:overworld")
    );
    assert_eq!(world.read().1.spawn, before.spawn);
}

/// The fixture is a 26.3 world; a 26.4 server opens it only upgraded.
fn upgrade_for(world: &World, version: plank_data::GameVersion) {
    use plank_data::GameVersion;

    if version == GameVersion::V26_4 {
        crate::upgrade::upgrade_world(world.root(), GameVersion::V26_3, version).unwrap();
    }
}

/// Paper's import of a vanilla world, for the level `level`: every field, the spawn of
/// `level.dat`, and initialised only when that spawn is in this level.
fn imported_overrides(level_data: &Compound, respawn: bool, game_time: i64) -> Compound {
    let spawn = level_data.compound("spawn").unwrap();
    Compound::new()
        .with(
            "spawn",
            Compound::new()
                .with("pos", spawn.get("pos").unwrap().clone())
                .with("yaw", spawn.float("yaw").unwrap())
                .with("pitch", spawn.float("pitch").unwrap()),
        )
        .with("game_time", game_time)
        .with("initialized", respawn)
        .with("game_type", 0i32)
        .with(
            "difficulty_settings",
            Compound::new()
                .with("difficulty", "easy")
                .with("hardcore", false)
                .with("locked", false),
        )
}

/// Every level Plank writes on a vanilla world holds what Paper's own import says, in both
/// versions, whether the level is saved before or after the overworld: Paper reads it and
/// searches its own spawn in the levels the world spawn is not in.
#[test]
fn the_other_levels_of_a_vanilla_world_get_papers_documents() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    plank_mojang::testing::install_registries().expect("official server jar");
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        for respawn in [LevelId::OVERWORLD, LevelId::NETHER] {
            with_version(version, || {
                let world = vanilla_layout();
                upgrade_for(&world, version);
                world.edit_level_dat(|data| {
                    data.remove("paperSpawnDimension");
                    data.insert("GameType", 0i32);
                    data.insert("spawn", dimension_spawn(respawn.name().unwrap(), 40));
                });
                let stored = level_data_of(&world);
                let (mut documents, info) = world.read();
                for game_time in [10, 20] {
                    for level in [LevelId::END, LevelId::OVERWORLD, LevelId::NETHER] {
                        let mut level_save = save(game_time);
                        level_save.level = level;
                        level_save.default_game_mode = GameMode::Survival;
                        level_save.spawn = (level == LevelId::OVERWORLD).then_some(info.spawn);
                        documents.apply_save(&level_save, 0);
                    }
                }
                documents.write().unwrap();
                for level in [LevelId::NETHER, LevelId::END] {
                    let data = data_of(&level_file(&world, level, saved_data::LEVEL_OVERRIDES));
                    assert_eq!(
                        data,
                        imported_overrides(&stored, level == respawn, 20),
                        "{version:?}, spawn in {respawn:?}: {level:?}"
                    );
                }
            });
        }
    }
}

/// A level document Paper wrote is complete: a save adds nothing and changes only the time,
/// whatever `level.dat` would say about that level.
#[test]
fn a_level_document_of_paper_keeps_its_values() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            let world = World::copy_of("flat");
            upgrade_for(&world, version);
            let path = level_file(&world, LevelId::NETHER, saved_data::LEVEL_OVERRIDES);
            // Initialised although the world spawn is in the overworld, as Paper has it
            // after its search.
            let mut expected = Compound::new()
                .with(
                    "spawn",
                    Compound::new()
                        .with("pos", vec![7, 71, 7])
                        .with("yaw", 45.0f32)
                        .with("pitch", 0.0f32),
                )
                .with("game_time", 1i64)
                .with("initialized", true)
                .with("game_type", 1i32)
                .with(
                    "difficulty_settings",
                    Compound::new()
                        .with("difficulty", "hard")
                        .with("hardcore", false)
                        .with("locked", true),
                );
            put(&path, &saved_data::wrap(expected.clone()));
            let (mut documents, _) = world.read();
            let mut level_save = save(30);
            level_save.level = LevelId::NETHER;
            documents.apply_save(&level_save, 0);
            documents.write_level(LevelId::NETHER).unwrap();
            expected.insert("game_time", 30i64);
            assert_eq!(data_of(&path), expected, "{version:?}");
        });
    }
}

/// A vanilla world with the spawn elsewhere leaves the overworld not initialised, so that
/// Paper searches there; a spawn then set in the overworld must not be searched away.
#[test]
fn a_spawn_set_in_the_overworld_marks_it_initialised() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = vanilla_layout();
    world.edit_level_dat(|data| {
        data.remove("paperSpawnDimension");
        data.insert("spawn", dimension_spawn("minecraft:the_nether", 40));
    });
    let initialized =
        || data_of(&world.overworld(saved_data::LEVEL_OVERRIDES)).boolean("initialized");
    let (mut documents, info) = world.read();

    // The autosave: the overworld holds the other level's coordinates.
    let mut level_save = save(10);
    level_save.spawn = Some(info.spawn);
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();
    assert_eq!(initialized(), Some(false));

    let mut level_save = save(20);
    level_save.spawn = Some(SpawnPoint {
        level: LevelId::OVERWORLD,
        pos: BlockPos::new(-30, 70, -30),
        ..info.spawn
    });
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();
    assert_eq!(initialized(), Some(true));
}

/// A level whose key and whose `level.dat` spawn disagree (a damaged world) is not marked as
/// having the spawn that is only a filler.
#[test]
fn a_filler_spawn_of_another_dimension_is_not_initialised() {
    for (dimension, expected) in [
        ("minecraft:overworld", false),
        ("minecraft:the_nether", true),
    ] {
        let level_data = Compound::new()
            .with("paperSpawnDimension", "minecraft:the_nether")
            .with("spawn", dimension_spawn(dimension, 40));
        let mut data = Compound::new();
        OtherLevelDocuments::complete_level_overrides(&mut data, LevelId::NETHER, &level_data);
        assert_eq!(data.boolean("initialized"), Some(expected), "{dimension}");
    }
}

/// The level that holds the spawn is written before `level.dat` names it: a process that dies
/// between the two writes leaves no key pointing at the old spawn.
#[test]
fn the_overworld_write_stores_the_spawn_level_first() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    // The nether's document holds an older spawn of its own.
    let old = Compound::new()
        .with("pos", vec![7, 71, 7])
        .with("yaw", 0.0f32)
        .with("pitch", 0.0f32);
    put(
        &level_file(&world, LevelId::NETHER, saved_data::LEVEL_OVERRIDES),
        &saved_data::wrap(Compound::new().with("spawn", old)),
    );
    let (mut documents, _) = world.read();
    let spawn = SpawnPoint {
        level: LevelId::NETHER,
        pos: BlockPos::new(40, 70, 40),
        yaw: 90.0,
        pitch: 10.0,
    };
    let mut level_save = save(10);
    level_save.spawn = Some(spawn);
    documents.apply_save(&level_save, 0);
    documents.write_level(LevelId::OVERWORLD).unwrap();
    assert_eq!(world.read().1.spawn, spawn);
}

/// A spawn dimension this server does not have: the players use the overworld's spawn, and
/// saves that leave the spawn alone keep what the world stored.
#[test]
fn an_unknown_spawn_dimension_survives_saves() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for explicit in [true, false] {
        let world = World::copy_of("flat");
        let stored = dimension_spawn("mod:elsewhere", 7);
        world.edit_level_dat(|data| {
            data.insert("spawn", stored.clone());
            if explicit {
                data.insert("paperSpawnDimension", "mod:elsewhere");
            } else {
                data.remove("paperSpawnDimension");
            }
        });
        let (mut documents, info) = world.read();
        assert_eq!(info.spawn.level, LevelId::OVERWORLD);
        for game_time in [10, 20] {
            let mut level_save = save(game_time);
            level_save.spawn = Some(info.spawn);
            documents.apply_save(&level_save, 0);
            documents.write().unwrap();
        }
        let data = level_data_of(&world);
        assert_eq!(data.compound("spawn"), Some(&stored), "{explicit}");
        assert_eq!(
            data.string("paperSpawnDimension"),
            Some("mod:elsewhere"),
            "{explicit}"
        );
    }
}

#[test]
fn a_world_spawn_in_the_nether_is_stored_in_that_level() {
    let world = World::copy_of("flat");
    let (mut documents, before) = world.read();
    let overworld_spawn = before.spawn;
    assert_eq!(overworld_spawn.level, LevelId::OVERWORLD);
    let spawn = SpawnPoint {
        level: LevelId::NETHER,
        pos: BlockPos::new(3, 70, 4),
        yaw: 90.0,
        pitch: 5.0,
    };
    let mut level_save = save(10);
    level_save.spawn = Some(spawn);
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();

    // Paper's layout: the nether's own overrides hold the spawn, level.dat names the
    // respawn dimension, and the overworld's spawn stays as it was.
    let nether = data_of(&level_file(
        &world,
        LevelId::NETHER,
        saved_data::LEVEL_OVERRIDES,
    ));
    assert_eq!(
        nether.compound("spawn").cloned(),
        Some(saved_data::spawn_compound(spawn))
    );
    let level_data = doc(&world.paths.level_dat())
        .compound("Data")
        .unwrap()
        .clone();
    assert_eq!(
        level_data.string("paperSpawnDimension"),
        Some("minecraft:the_nether")
    );
    let (mut documents, again) = world.read();
    assert_eq!(again.spawn, spawn);

    // Setting it in the overworld again switches back; the nether keeps its own.
    let mut level_save = save(20);
    level_save.spawn = Some(overworld_spawn);
    documents.apply_save(&level_save, 0);
    documents.write().unwrap();
    let (_, back) = world.read();
    assert_eq!(back.spawn, overworld_spawn);
    let level_data = doc(&world.paths.level_dat())
        .compound("Data")
        .unwrap()
        .clone();
    assert_eq!(
        level_data.string("paperSpawnDimension"),
        Some("minecraft:overworld")
    );
}

#[test]
fn a_save_of_a_missing_level_is_ignored() {
    let world = World::copy_of("flat");
    edit_doc(&world.overworld(saved_data::WORLD_GEN_SETTINGS), |root| {
        root.compound_entry("data")
            .compound_entry("dimensions")
            .remove("minecraft:the_end");
    });
    let (mut documents, info) = world.read();
    assert_eq!(info.generator_of(LevelId::END), None);
    assert_eq!(info.world_uuid_of(LevelId::END), None);
    let before = world.snapshot();
    documents.apply_save(
        &LevelSave {
            level: LevelId::END,
            ..save(1)
        },
        1,
    );
    documents.write_level(LevelId::END).unwrap();
    documents.write_level(LevelId(7)).unwrap();
    assert_eq!(world.snapshot(), before);
}

#[test]
fn new_worlds_store_every_presets_stems() {
    for preset in [
        crate::WorldPreset::Amplified,
        crate::WorldPreset::FlatAllDimensions,
        crate::WorldPreset::Debug,
    ] {
        let world = World::empty();
        let options = NewWorldOptions {
            preset: preset.clone(),
            generate_structures: true,
            ..new_world_options()
        };
        create_world(&world.paths, "world", &options).unwrap();
        let (_, info) = read_level(&world.paths, "world").unwrap().unwrap();
        let expected = world_gen::parse_world_gen_settings(&world_gen_settings_for_preset(
            options.seed,
            &preset,
            true,
        ))
        .unwrap()
        .1;
        assert_eq!(info.dimensions, expected, "{preset:?}");
    }
}

// --- world_border ---------------------------------------------------------------------------

fn border_doc(warning_time: i32, center_x: f64) -> Compound {
    Compound::new().with("DataVersion", 5023i32).with(
        "data",
        Compound::new()
            .with("center_x", center_x)
            .with("center_z", -8.0f64)
            .with("damage_per_block", 0.2f64)
            .with("safe_zone", 5.0f64)
            .with("warning_blocks", 7i32)
            .with("warning_time", warning_time)
            .with("size", 1000.0f64)
            .with("lerp_time", 0i64)
            .with("lerp_target", 0.0f64),
    )
}

#[test]
fn each_level_reads_its_own_world_border_or_the_defaults() {
    let world = World::copy_of("flat");
    put(
        &level_file(&world, LevelId::NETHER, saved_data::WORLD_BORDER),
        &border_doc(15, 16.0),
    );
    // A centre outside the codec's range fails the whole document: the defaults.
    put(
        &level_file(&world, LevelId::END, saved_data::WORLD_BORDER),
        &border_doc(15, 3.0e7),
    );
    let before = world.snapshot();
    let (_, info) = world.read();
    assert_eq!(info.border, plank_ports::BorderSettings::DEFAULT);
    let nether = info.border_of(LevelId::NETHER);
    assert_eq!(nether.warning_time, 15);
    assert_eq!(nether.warning_blocks, 7);
    assert!((nether.center_x - 16.0).abs() < f64::EPSILON);
    assert!((nether.size - 1000.0).abs() < f64::EPSILON);
    assert_eq!(
        info.border_of(LevelId::END),
        plank_ports::BorderSettings::DEFAULT
    );
    assert_eq!(world.snapshot(), before, "reading writes nothing");
}

#[test]
fn the_world_border_and_forced_chunks_are_written_and_read_back() {
    let world = World::copy_of("flat");
    let (mut documents, _) = world.read();
    let border = plank_ports::BorderSettings {
        center_x: 4.0,
        size: 64.0,
        ..plank_ports::BorderSettings::DEFAULT
    };
    documents.apply_save(
        &LevelSave {
            border: Some(border),
            forced_chunks: Some(vec![ChunkPos::new(3, -4)]),
            ..save(10)
        },
        5,
    );
    documents.write().unwrap();
    let path = level_file(&world, LevelId::OVERWORLD, saved_data::WORLD_BORDER);
    let root = doc(&path);
    assert_eq!(root.int("DataVersion"), Some(DATA_VERSION));
    assert_eq!(saved_data::read_border(root.compound("data")), border);
    let (_, info) = world.read();
    assert_eq!(info.border, border);
    assert_eq!(info.forced_chunks, vec![ChunkPos::new(3, -4)]);
}

// --- ender_dragon_fight ---------------------------------------------------------------------

fn fight_state() -> plank_ports::EndFightState {
    plank_ports::EndFightState {
        needs_state_scanning: false,
        dragon_killed: false,
        previously_killed: false,
        respawn_stage: Some(plank_ports::DragonRespawnStage::SummoningPillars),
        respawn_time: 40,
        dragon_uuid: Some(Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888)),
        exit_portal_location: Some(BlockPos::new(0, 61, 0)),
        gateways: vec![7, 0, 19, 3],
        respawn_crystals: vec![Uuid::from_u128(0x9999_aaaa_bbbb_cccc_dddd_eeee_ffff_0000)],
    }
}

fn end_save(state: plank_ports::EndFightState) -> LevelSave {
    LevelSave {
        level: LevelId::END,
        end_fight: Some(state),
        ..save(10)
    }
}

#[test]
fn an_end_without_a_fight_file_reads_none_and_writes_nothing_until_saved() {
    let world = World::copy_of("flat");
    let fight = level_file(&world, LevelId::END, saved_data::ENDER_DRAGON_FIGHT);
    assert!(!fight.exists());
    let (documents, info) = world.read();
    assert!(info.levels.iter().all(|data| data.end_fight.is_none()));
    documents.write().unwrap();
    assert!(!fight.exists());
}

#[test]
fn the_end_fight_is_written_the_way_vanilla_stores_it_and_read_back() {
    let world = World::copy_of("flat");
    let (mut documents, _) = world.read();
    documents.apply_save(&end_save(fight_state()), 5);
    documents.write_level(LevelId::END).unwrap();

    let path = level_file(&world, LevelId::END, saved_data::ENDER_DRAGON_FIGHT);
    assert!(path.ends_with("the_end/data/minecraft/ender_dragon_fight.dat"));
    let root = doc(&path);
    assert_eq!(root.int("DataVersion"), Some(DATA_VERSION));
    let data = root.compound("data").unwrap();
    let keys: Vec<&str> = data.iter().map(|(key, _)| key).collect();
    assert_eq!(
        keys,
        [
            "needs_state_scanning",
            "dragon_killed",
            "previously_killed",
            "respawn_stage",
            "respawn_time",
            "dragon_uuid",
            "exit_portal_location",
            "gateways",
            "respawn_crystals"
        ]
    );
    assert_eq!(data.boolean("needs_state_scanning"), Some(false));
    assert_eq!(data.string("respawn_stage"), Some("summoning_pillars"));
    assert_eq!(data.int("respawn_time"), Some(40));
    let stored_uuid = match data.get("dragon_uuid") {
        Some(Tag::IntArray(values)) => <[i32; 4]>::try_from(values.clone())
            .ok()
            .map(uuid_from_ints),
        _ => None,
    };
    assert_eq!(
        stored_uuid,
        Some(Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888))
    );
    assert_eq!(
        data.get("exit_portal_location"),
        Some(&Tag::IntArray(vec![0, 61, 0]))
    );
    assert_eq!(
        data.get("gateways"),
        Some(&Tag::List(vec![
            Tag::Int(7),
            Tag::Int(0),
            Tag::Int(19),
            Tag::Int(3)
        ]))
    );

    let (_, info) = world.read();
    let end = info
        .levels
        .iter()
        .find(|data| data.level == LevelId::END)
        .unwrap();
    assert_eq!(end.end_fight, Some(fight_state()));
    let nether = info
        .levels
        .iter()
        .find(|data| data.level == LevelId::NETHER)
        .unwrap();
    assert_eq!(nether.end_fight, None);
}

#[test]
fn a_saved_fight_reads_every_key_keeps_unknown_ones_and_drops_omitted_ones() {
    let world = World::copy_of("flat");
    let path = level_file(&world, LevelId::END, saved_data::ENDER_DRAGON_FIGHT);
    let uuid = Tag::IntArray(vec![1, 2, 3, 4]);
    let mut stored = Compound::new();
    stored.insert("needs_state_scanning", true);
    stored.insert("respawn_time", 40i32);
    stored.insert("respawn_stage", "summoning_pillars");
    stored.insert("dragon_uuid", uuid.clone());
    stored.insert("exit_portal_location", vec![1, 2, 3]);
    stored.insert("respawn_crystals", Tag::List(vec![uuid.clone()]));
    stored.insert("a_future_key", "kept");
    put(&path, &saved_data::wrap(stored));

    let (mut documents, info) = world.read();
    let read = info
        .levels
        .iter()
        .find(|data| data.level == LevelId::END)
        .and_then(|data| data.end_fight.clone())
        .unwrap();
    // The flags default as vanilla's codec does; every stored key decodes.
    assert!(read.needs_state_scanning);
    assert!(!read.dragon_killed && !read.previously_killed);
    assert_eq!(
        read.respawn_stage,
        Some(plank_ports::DragonRespawnStage::SummoningPillars)
    );
    assert_eq!(read.respawn_time, 40);
    assert_eq!(read.dragon_uuid, Some(uuid_from_ints([1, 2, 3, 4])));
    assert_eq!(read.exit_portal_location, Some(BlockPos::new(1, 2, 3)));
    assert_eq!(read.respawn_crystals, [uuid_from_ints([1, 2, 3, 4])]);
    assert!(read.gateways.is_empty());

    documents.apply_save(
        &end_save(plank_ports::EndFightState {
            respawn_stage: None,
            dragon_uuid: None,
            exit_portal_location: None,
            gateways: Vec::new(),
            respawn_crystals: Vec::new(),
            ..fight_state()
        }),
        5,
    );
    documents.write_level(LevelId::END).unwrap();
    let data = data_of(&path);
    assert_eq!(data.int("respawn_time"), Some(40));
    assert!(!data.contains_key("respawn_stage"));
    assert!(!data.contains_key("dragon_uuid"));
    assert!(!data.contains_key("exit_portal_location"));
    assert!(!data.contains_key("gateways"));
    assert!(!data.contains_key("respawn_crystals"));
    assert_eq!(data.string("a_future_key"), Some("kept"));
    assert_eq!(data.boolean("needs_state_scanning"), Some(false));
}

#[test]
fn a_refused_or_unreadable_fight_is_ignored_and_never_rewritten() {
    for refused in [true, false] {
        let world = World::copy_of("flat");
        let path = level_file(&world, LevelId::END, saved_data::ENDER_DRAGON_FIGHT);
        if refused {
            let mut root = saved_data::wrap(Compound::new());
            root.remove("DataVersion");
            put(&path, &root);
        } else {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, b"not nbt").unwrap();
        }
        let bytes = fs::read(&path).unwrap();
        let (mut documents, info) = world.read();
        assert!(info.levels.iter().all(|data| data.end_fight.is_none()));
        documents.apply_save(&end_save(fight_state()), 5);
        documents.write_level(LevelId::END).unwrap();
        assert_eq!(fs::read(&path).unwrap(), bytes, "refused: {refused}");
    }
}

#[test]
fn only_a_save_of_the_end_writes_the_fight() {
    let world = World::copy_of("flat");
    let (mut documents, _) = world.read();
    let nether = LevelSave {
        level: LevelId::NETHER,
        end_fight: Some(fight_state()),
        ..save(10)
    };
    documents.apply_save(&nether, 5);
    documents.write().unwrap();
    assert!(!level_file(&world, LevelId::END, saved_data::ENDER_DRAGON_FIGHT).exists());
    assert!(!level_file(&world, LevelId::NETHER, saved_data::ENDER_DRAGON_FIGHT).exists());
}

// --- command storage ------------------------------------------------------------------------

#[test]
fn command_storage_is_written_per_namespace_and_read_back() {
    let world = World::copy_of("flat");
    let (mut documents, info) = world.read();
    assert!(info.command_storage.is_empty());
    let contents = Compound::new().with("foo", Compound::new().with("x", 1));
    let mut save = save(10);
    save.command_storage = Some(vec![
        ("minecraft".to_owned(), contents.clone()),
        ("other".to_owned(), Compound::new()),
    ]);
    documents.apply_save(&save, 5);
    documents.write().unwrap();
    let path = world
        .root()
        .join("data")
        .join("minecraft")
        .join("command_storage.dat");
    assert!(path.exists());
    assert!(
        world
            .root()
            .join("data")
            .join("other")
            .join("command_storage.dat")
            .exists()
    );
    let root = doc(&path);
    assert_eq!(root.int("DataVersion"), Some(DATA_VERSION));
    assert_eq!(
        root.compound("data")
            .and_then(|data| data.compound("contents")),
        Some(&Compound::new().with("foo", Compound::new().with("x", 1)))
    );
    // Reading it back hands the contents to the application.
    let (_, info) = world.read();
    let stored: std::collections::BTreeMap<String, Compound> =
        info.command_storage.into_iter().collect();
    assert_eq!(stored.get("minecraft"), Some(&contents));
    assert_eq!(stored.get("other"), Some(&Compound::new()));
}

// --- raids ----------------------------------------------------------------------------------

fn raids_data() -> Compound {
    let mut raid = Compound::new();
    raid.insert("id", 1_i32);
    let mut data = Compound::new();
    data.insert("next_id", 2_i32);
    data.insert("tick", 40_i32);
    data.insert("raids", Tag::List(vec![Tag::Compound(raid)]));
    data
}

#[test]
fn a_level_without_a_raids_file_reads_none_and_writes_nothing_until_saved() {
    let world = World::copy_of("flat");
    let raids = level_file(&world, LevelId::OVERWORLD, "minecraft:raids");
    assert!(!raids.exists());
    let (documents, info) = world.read();
    assert!(info.raids.is_none());
    assert!(info.levels.iter().all(|data| data.raids.is_none()));
    documents.write().unwrap();
    assert!(!raids.exists());
}

#[test]
fn a_root_level_raids_file_is_accepted_and_written_back() {
    let world = World::copy_of("flat");
    let root = world.paths.root().join("data").join("raids.dat");
    put(
        &root,
        &Compound::new()
            .with("DataVersion", DATA_VERSION)
            .with("data", raids_data()),
    );
    let (mut documents, info) = world.read();
    assert_eq!(info.raids, Some(raids_data()));
    documents.apply_save(
        &LevelSave {
            raids: Some(Box::new(raids_data())),
            ..save(10)
        },
        5,
    );
    documents.write().unwrap();
    assert_eq!(doc(&root).compound("data"), Some(&raids_data()));
    assert!(
        !level_file(&world, LevelId::OVERWORLD, "minecraft:raids").exists(),
        "the root file the world had is the one written"
    );
}

#[test]
fn a_saved_raids_compound_is_written_per_level_and_read_back() {
    let world = World::copy_of("flat");
    let (mut documents, _) = world.read();
    let overworld = LevelSave {
        raids: Some(Box::new(raids_data())),
        ..save(10)
    };
    documents.apply_save(&overworld, 5);
    documents.write().unwrap();
    let nether = LevelSave {
        level: LevelId::NETHER,
        raids: Some(Box::new(raids_data())),
        ..save(10)
    };
    documents.apply_save(&nether, 5);
    documents.write_level(LevelId::NETHER).unwrap();

    let path = level_file(&world, LevelId::OVERWORLD, "minecraft:raids");
    assert!(path.ends_with("data/minecraft/raids.dat"));
    let root = doc(&path);
    assert_eq!(root.int("DataVersion"), Some(DATA_VERSION));
    assert_eq!(root.compound("data"), Some(&raids_data()));

    let (_, info) = world.read();
    assert_eq!(info.raids, Some(raids_data()));
    let nether = info
        .levels
        .iter()
        .find(|data| data.level == LevelId::NETHER)
        .unwrap();
    assert_eq!(nether.raids, Some(raids_data()));
    let end = info
        .levels
        .iter()
        .find(|data| data.level == LevelId::END)
        .unwrap();
    assert_eq!(end.raids, None);
}

#[test]
fn the_wandering_trader_document_is_read_and_written_in_the_overworld() {
    let world = World::copy_of("flat");
    let path = level_file(&world, LevelId::OVERWORLD, saved_data::WANDERING_TRADER);
    let stored = Compound::new()
        .with("spawn_delay", 12000i32)
        .with("spawn_chance", 50i32);
    put(
        &path,
        &Compound::new()
            .with("DataVersion", DATA_VERSION)
            .with("data", stored.clone()),
    );
    let (mut documents, info) = world.read();
    assert_eq!(info.wandering_trader, Some(stored.clone()));
    // A save that does not carry the data leaves the file alone.
    documents.apply_save(&save(10), 5);
    documents.write().unwrap();
    assert_eq!(doc(&path).compound("data"), Some(&stored));

    let next = Compound::new().with("spawn_delay", 22800i32);
    documents.apply_save(
        &LevelSave {
            wandering_trader: Some(Box::new(next.clone())),
            ..save(20)
        },
        5,
    );
    documents.write().unwrap();
    assert_eq!(doc(&path).compound("data"), Some(&next));
    let (_, info) = world.read();
    assert_eq!(info.wandering_trader, Some(next));
}

// --- maps -----------------------------------------------------------------------------------

fn map_data() -> Compound {
    let mut data = Compound::new();
    data.insert("dimension", Tag::String("minecraft:overworld".to_owned()));
    data.insert("xCenter", Tag::Int(0));
    data.insert("zCenter", Tag::Int(0));
    data.insert("scale", Tag::Byte(0));
    data.insert("colors", Tag::ByteArray(vec![0i8; 16384]));
    data.insert("trackingPosition", Tag::Byte(1));
    data.insert("unlimitedTracking", Tag::Byte(0));
    data.insert("locked", Tag::Byte(0));
    data.insert("banners", Tag::List(Vec::new()));
    data.insert("frames", Tag::List(Vec::new()));
    data
}

#[test]
fn saved_maps_and_the_id_counter_are_written_and_read_back() {
    let world = World::copy_of("flat");
    let (mut documents, info) = world.read();
    assert!(info.maps.is_empty());
    assert_eq!(info.last_map_id, -1);
    documents.apply_maps_save(&MapsSave {
        maps: vec![(0, map_data()), (3, map_data())],
        last_map_id: Some(3),
    });
    documents.write_maps().unwrap();

    let path = world.root_copy("minecraft:maps/3");
    assert!(path.ends_with("data/minecraft/maps/3.dat"), "{path:?}");
    assert_eq!(doc(&path).compound("data"), Some(&map_data()));
    let index = world.root_copy("minecraft:maps/last_id");
    assert_eq!(
        doc(&index)
            .compound("data")
            .and_then(|data| data.int("map")),
        Some(3)
    );

    let (_, info) = world.read();
    assert_eq!(info.maps.len(), 2);
    assert_eq!(info.maps[1].0, 3);
    assert_eq!(info.last_map_id, 3);
}

#[test]
fn a_refused_map_file_is_never_rewritten() {
    let world = World::copy_of("flat");
    let path = world.root_copy("minecraft:maps/1");
    put(&path, &Compound::new().with("data", map_data()));
    let (mut documents, info) = world.read();
    assert!(info.maps.is_empty(), "a refused map is not read");
    assert_eq!(info.last_map_id, 1, "the counter avoids the stored id");
    documents.apply_maps_save(&MapsSave {
        maps: vec![(1, map_data())],
        last_map_id: None,
    });
    documents.write_maps().unwrap();
    assert_eq!(doc(&path).int("DataVersion"), None);
}

fn map_data_at(center: i32) -> Compound {
    let mut data = map_data();
    data.insert("xCenter", Tag::Int(center));
    data
}

fn put_map(path: &Path, center: i32) {
    put(path, &saved_data::wrap(map_data_at(center)));
}

/// Maps are one server-wide store at the root `data/minecraft/maps/` folder (the official
/// server's `SavedDataStorage` folder, and Paper's server storage folder): a map stored by
/// an older build in a level's own folder is still read, and the root copy wins over a
/// level copy of the same id.
#[test]
fn maps_are_server_wide_at_the_root_with_legacy_level_files_read() {
    let world = World::copy_of("flat");
    put_map(&world.root_copy("minecraft:maps/7"), 100);
    put_map(
        &level_file(&world, LevelId::NETHER, "minecraft:maps/5"),
        500,
    );
    put_map(
        &level_file(&world, LevelId::OVERWORLD, "minecraft:maps/8"),
        800,
    );
    put_map(
        &level_file(&world, LevelId::NETHER, "minecraft:maps/7"),
        200,
    );
    // The id counter of an older build lives in the overworld's own folder.
    put(
        &level_file(&world, LevelId::OVERWORLD, "minecraft:maps/last_id"),
        &saved_data::wrap(Compound::new().with("map", 42_i32)),
    );
    let (_, info) = world.read();
    let centers: Vec<(i32, Option<i32>)> = info
        .maps
        .iter()
        .map(|(id, data)| (*id, data.int("xCenter")))
        .collect();
    assert_eq!(centers, [(5, Some(500)), (7, Some(100)), (8, Some(800))]);
    assert_eq!(info.last_map_id, 42);
}

/// A map save writes the root folder (and the root counter), never a level folder.
#[test]
fn a_map_save_writes_the_root_folder() {
    let world = World::copy_of("flat");
    let (mut documents, _info) = world.read();
    documents.apply_maps_save(&MapsSave {
        maps: vec![(9, map_data())],
        last_map_id: Some(9),
    });
    documents.write_maps().unwrap();
    let path = world.root_copy("minecraft:maps/9");
    assert_eq!(doc(&path).compound("data"), Some(&map_data()));
    let index = world.root_copy("minecraft:maps/last_id");
    assert_eq!(
        doc(&index)
            .compound("data")
            .and_then(|data| data.int("map")),
        Some(9)
    );
}

/// A map is written until one write of it succeeds: a later save without it writes nothing,
/// a failed write is repeated, and a change after a write goes to disk again.
#[test]
fn a_map_is_written_until_it_is_on_disk_and_again_only_when_changed() {
    let world = World::copy_of("flat");
    let (mut documents, _info) = world.read();
    let path = world.root_copy("minecraft:maps/3");
    let index = world.root_copy("minecraft:maps/last_id");
    let save = |documents: &mut LevelDocuments, maps: Vec<(i32, Compound)>| {
        documents.apply_maps_save(&MapsSave {
            maps,
            last_map_id: Some(3),
        });
        documents.write_maps()
    };
    // A folder in the file's place fails the write.
    fs::create_dir_all(path.join("in the way")).unwrap();
    assert!(save(&mut documents, vec![(3, map_data_at(1))]).is_err());
    assert!(index.is_file(), "the counter did not fail with the map");
    fs::remove_dir_all(&path).unwrap();
    fs::remove_file(&index).unwrap();
    save(&mut documents, Vec::new()).unwrap();
    assert_eq!(doc(&path).compound("data"), Some(&map_data_at(1)));
    assert!(!index.exists(), "a written counter is not written again");

    fs::remove_file(&path).unwrap();
    save(&mut documents, Vec::new()).unwrap();
    assert!(!path.exists(), "a written map is not written again");

    save(&mut documents, vec![(3, map_data_at(2))]).unwrap();
    assert_eq!(doc(&path).compound("data"), Some(&map_data_at(2)));
}

/// Of several failed documents the I/O error is reported, not an earlier encoding error:
/// only the former is retried at shutdown. (No document a test can build fails to encode.)
#[test]
fn an_io_error_is_not_hidden_by_an_encoding_error() {
    use crate::error::{EncodeError, NbtFileError};
    let encode = || NbtFileError::Encode {
        path: PathBuf::from("encode"),
        source: EncodeError::Invalid("no".to_owned()),
    };
    let io = |name: &str| NbtFileError::Io {
        path: PathBuf::from(name),
        source: std::io::ErrorKind::Other.into(),
    };
    let mut worst = None;
    for error in [encode(), io("first"), encode(), io("second")] {
        keep_worst(&mut worst, error);
    }
    assert!(
        matches!(&worst, Some(NbtFileError::Io { path, .. }) if path == Path::new("first")),
        "{worst:?}"
    );
}

// --- custom boss events ---------------------------------------------------------------------

fn boss_events_data() -> Compound {
    Compound::new().with(
        "audit:bar",
        Compound::new()
            .with("Name", Tag::from("Audit"))
            .with("Color", "red")
            .with("Overlay", "progress")
            .with("Visible", 1_i8)
            .with("Value", 7_i32)
            .with("Max", 20_i32)
            .with("Players", Tag::List(Vec::new())),
    )
}

#[test]
fn an_empty_boss_event_save_creates_no_file() {
    let world = World::copy_of("flat");
    let (mut documents, _) = world.read();
    documents.apply_save(
        &LevelSave {
            custom_boss_events: Some(Box::new(Compound::new())),
            ..LevelSave::new(1, Vec::new(), GameMode::Survival)
        },
        FLAT_TIME * 1000,
    );
    documents.write().unwrap();
    assert!(!world.root_copy("minecraft:custom_boss_events").exists());
}

#[test]
fn custom_boss_events_are_written_as_root_saved_data() {
    let world = World::copy_of("flat");
    // An older world kept them in level.dat: they are read from there...
    world.edit_level_dat(|data| {
        data.insert("CustomBossEvents", boss_events_data());
    });
    let (mut documents, info) = world.read();
    assert_eq!(info.custom_boss_events, Some(boss_events_data()));

    // ... and written to the 26.x saved-data file, the stale level.dat copy removed.
    documents.apply_save(
        &LevelSave {
            custom_boss_events: Some(Box::new(boss_events_data())),
            ..LevelSave::new(1, Vec::new(), GameMode::Survival)
        },
        FLAT_TIME * 1000,
    );
    documents.write().unwrap();
    let path = world.root_copy("minecraft:custom_boss_events");
    assert!(
        path.ends_with("data/minecraft/custom_boss_events.dat"),
        "{path:?}"
    );
    assert_eq!(doc(&path).compound("data"), Some(&boss_events_data()));
    let level = doc(&world.paths.level_dat());
    assert_eq!(
        level
            .compound("Data")
            .and_then(|data| data.compound("CustomBossEvents")),
        None
    );

    let (_, info) = world.read();
    assert_eq!(info.custom_boss_events, Some(boss_events_data()));
}

#[test]
fn level_overrides_defaults_fill_only_what_is_missing() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    let level_data = Compound::new()
        .with("GameType", 1i32)
        .with("spawn", Compound::new().with("pos", vec![1i32, 2, 3]));
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            let mut data = Compound::new().with("game_time", 5i64);
            OtherLevelDocuments::complete_level_overrides(&mut data, LevelId::END, &level_data);
            for key in ["game_type", "initialized", "spawn", "difficulty_settings"] {
                assert!(data.contains_key(key), "{version:?}: {key}");
            }
            assert_eq!(data.long("game_time"), Some(5), "{version:?}");
        });
    }
}

// --- the initialized flag -------------------------------------------------------------------

/// The `initialized` flag and spawn position of `level.dat` (or `level.dat_old`).
fn level_mark(path: &Path) -> (Option<bool>, Option<Tag>) {
    let root = doc(path);
    let data = root.compound("Data").unwrap();
    let pos = data.compound("spawn").and_then(|spawn| spawn.get("pos"));
    (data.boolean("initialized"), pos.cloned())
}

/// The same of the overworld's `paper/level_overrides`.
fn overrides_mark(world: &World) -> (Option<bool>, Option<Tag>) {
    let data = data_of(&world.overworld(saved_data::LEVEL_OVERRIDES));
    let pos = data.compound("spawn").and_then(|spawn| spawn.get("pos"));
    (data.boolean("initialized"), pos.cloned())
}

#[test]
fn a_new_world_is_initialized_only_by_the_save_of_its_spawn() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    plank_mojang::testing::install_registries().expect("official server jar");
    let placeholder = (Some(false), Some(Tag::IntArray(vec![0, -60, 0])));
    let searched = (Some(true), Some(Tag::IntArray(vec![3, 70, 4])));
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        with_version(version, || {
            let world = World::empty();
            create_world(&world.paths, "world", &new_world_options()).unwrap();
            assert_eq!(level_mark(&world.paths.level_dat()), placeholder);
            assert_eq!(overrides_mark(&world), placeholder);
            let (mut documents, info) = world.read();
            assert!(!info.initialized, "{version:?}");

            // A save without the flag leaves it.
            documents.apply_save(&save(1), 5);
            documents.write_level(LevelId::OVERWORLD).unwrap();
            assert_eq!(level_mark(&world.paths.level_dat()), placeholder);
            assert_eq!(overrides_mark(&world), placeholder);

            let found = LevelSave {
                spawn: Some(SpawnPoint {
                    pos: BlockPos::new(3, 70, 4),
                    ..Default::default()
                }),
                initialized: Some(true),
                ..save(2)
            };
            documents.apply_save(&found, 6);
            documents.write_level(LevelId::OVERWORLD).unwrap();
            assert_eq!(level_mark(&world.paths.level_dat()), searched);
            assert_eq!(overrides_mark(&world), searched);
            // The backup is the file before the search: its own pair, never a mix.
            assert_eq!(level_mark(&world.paths.level_dat_old()), placeholder);

            // Without `level.dat` the backup is read, and the overrides still decide.
            fs::remove_file(world.paths.level_dat()).unwrap();
            let (_, info) = world.read();
            assert!(info.initialized);
            assert_eq!(info.spawn.pos, BlockPos::new(3, 70, 4));
        });
    }
}

#[test]
fn the_overrides_decide_the_flag_and_a_world_without_it_is_initialized() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::empty();
    create_world(&world.paths, "world", &new_world_options()).unwrap();
    let overrides = world.overworld(saved_data::LEVEL_OVERRIDES);
    let set_overrides = |value: Option<bool>| {
        edit_doc(&overrides, |root| {
            let data = root.compound_entry("data");
            match value {
                Some(value) => {
                    data.insert("initialized", value);
                }
                None => {
                    data.remove("initialized");
                }
            }
        });
    };

    set_overrides(Some(true));
    assert!(world.read().1.initialized, "level.dat says false");
    set_overrides(None);
    assert!(!world.read().1.initialized, "level.dat says false");
    edit_doc(&world.paths.level_dat(), |root| {
        root.compound_entry("Data").remove("initialized");
    });
    assert!(world.read().1.initialized, "neither says");
}

#[test]
fn random_sequences_are_written_as_root_saved_data() {
    let world = World::copy_of("flat");
    let (mut documents, info) = world.read();
    assert_eq!(info.random_sequences, None);

    let mut source = Compound::new();
    source.insert("source", Tag::LongArray(vec![1, -2]));
    let data = Compound::new()
        .with("salt", 7i32)
        .with("sequences", Compound::new().with("plank:a", source));
    documents.apply_save(
        &LevelSave {
            random_sequences: Some(Box::new(data.clone())),
            ..LevelSave::new(1, Vec::new(), GameMode::Survival)
        },
        FLAT_TIME * 1000,
    );
    documents.write().unwrap();
    let path = world.root_copy("minecraft:random_sequences");
    assert!(
        path.ends_with("data/minecraft/random_sequences.dat"),
        "{path:?}"
    );
    assert_eq!(doc(&path).compound("data"), Some(&data));

    let (_, info) = world.read();
    assert_eq!(info.random_sequences, Some(data));
}

// --- saved data of older releases -----------------------------------------------------------

fn at_version(version: i32, data: Compound) -> Compound {
    Compound::new()
        .with("DataVersion", version)
        .with("data", data)
}

fn set_version(path: &Path, version: i32) {
    edit_doc(path, |root| {
        root.insert("DataVersion", version);
    });
}

/// A scoreboard whose team prefix shows the hovered item `item`.
fn scoreboard_with_hover(item: Compound) -> Compound {
    let hover = item.with("action", "show_item");
    let prefix = Compound::new()
        .with("text", "[x]")
        .with("hover_event", hover);
    let team = Compound::new()
        .with("Name", "red")
        .with("MemberNamePrefix", prefix);
    Compound::new().with("Teams", Tag::List(vec![Tag::Compound(team)]))
}

fn hovered(id: &str, component: &str, value: impl Into<Tag>) -> Compound {
    Compound::new()
        .with("id", id)
        .with("count", 1)
        .with("components", Compound::new().with(component, value))
}

/// Saved data Paper left at an older `DataVersion` is read when its form did not change, and
/// written back with the running version.
#[test]
fn older_saved_data_with_an_unchanged_form_is_read_and_written_back() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    let rules = world.overworld(saved_data::GAME_RULES);
    edit_doc(&rules, |root| {
        root.insert("DataVersion", 4772i32);
        root.compound_entry("data")
            .insert("minecraft:keep_inventory", true);
    });
    set_version(&world.overworld(saved_data::WEATHER), 4903);
    set_version(&world.overworld(saved_data::WORLD_CLOCKS), 4786);
    set_version(&world.overworld(saved_data::METADATA), 4790);
    set_version(&world.overworld(saved_data::WORLD_GEN_SETTINGS), 4903);
    let tickets = world.overworld(saved_data::CHUNK_TICKETS);
    put(
        &tickets,
        &at_version(
            4325,
            Compound::new().with(
                "tickets",
                Tag::List(vec![Tag::Compound(
                    Compound::new()
                        .with("type", "minecraft:forced")
                        .with("level", 31)
                        .with("chunk_pos", vec![5, -7]),
                )]),
            ),
        ),
    );
    // Files the 26.x layout conversion moved keep the version that last wrote them.
    let scoreboard = world.root_copy(saved_data::SCOREBOARD);
    let plain = Compound::new()
        .with("id", "minecraft:stone")
        .with("count", 1);
    put(&scoreboard, &at_version(4671, scoreboard_with_hover(plain)));
    put(
        &world.root_copy("minecraft:maps/1"),
        &at_version(4325, map_data()),
    );
    put(
        &world.root_copy("minecraft:maps/last_id"),
        &at_version(3955, Compound::new().with("map", 1_i32)),
    );

    let (mut documents, info) = world.read();
    assert_eq!(
        info.game_rule("keep_inventory"),
        Some(GameRuleSetting::Bool(true))
    );
    assert_eq!(info.forced_chunks, [ChunkPos::new(5, -7)]);
    assert!(info.scoreboard.is_some());
    assert_eq!(info.maps.len(), 1);
    assert_eq!(info.last_map_id, 1);
    assert!(info.world_uuid.is_some());

    documents.apply_maps_save(&MapsSave {
        maps: vec![(1, map_data())],
        last_map_id: Some(2),
    });
    documents.write_maps().unwrap();
    for id in ["minecraft:maps/1", "minecraft:maps/last_id"] {
        assert_eq!(
            doc(&world.root_copy(id)).int("DataVersion"),
            Some(DATA_VERSION),
            "{id}"
        );
    }
}

/// Only the frames and banners of a map changed form. A map without them, which Paper never
/// rewrites (a locked one for example), is read at any version from the dimension names on;
/// one holding a frame or banner in an older form stops the start.
#[test]
fn an_old_map_stops_the_start_only_for_marks_in_an_older_form() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let marked = |version, key: &str, mark: &Compound| {
        let mut data = map_data();
        data.insert("locked", Tag::Byte(1));
        data.insert(key, Tag::List(vec![Tag::Compound(mark.clone())]));
        at_version(version, data)
    };
    let old_position = Compound::new()
        .with("X", 1_i32)
        .with("Y", 64_i32)
        .with("Z", 2_i32);
    let old_banner = Compound::new()
        .with("Pos", old_position.clone())
        .with("Color", "red");
    let old_frame = Compound::new()
        .with("Pos", old_position)
        .with("Rotation", 90_i32)
        .with("EntityId", 7_i32);
    let banner = Compound::new()
        .with("pos", vec![1, 64, 2])
        .with("color", "red");
    let frame = Compound::new()
        .with("pos", vec![1, 64, 2])
        .with("rotation", 90_i32)
        .with("entity_id", 7_i32);
    let named = banner.clone().with("name", "Home");

    let read = [
        at_version(2586, map_data()),
        at_version(4189, map_data()),
        marked(3813, "banners", &banner),
        marked(3813, "frames", &frame),
        marked(4189, "banners", &banner),
        marked(4292, "banners", &named),
    ];
    for document in read {
        let version = document.int("DataVersion").unwrap();
        let world = World::copy_of("flat");
        put(&world.root_copy("minecraft:maps/1"), &document);
        let (_, info) = world.read();
        assert_eq!(
            info.maps.first().map(|(_, data)| data),
            document.compound("data"),
            "{version}"
        );
    }

    let refused = [
        at_version(2230, map_data()),
        marked(3700, "banners", &old_banner),
        marked(3700, "frames", &old_frame),
        marked(4189, "banners", &named),
    ];
    for document in refused {
        let version = document.int("DataVersion").unwrap();
        let world = World::copy_of("flat");
        put(&world.root_copy("minecraft:maps/1"), &document);
        let before = world.snapshot();
        let error = world.read_err().to_string();
        assert!(
            error.contains("1.dat") && error.contains(&format!("DataVersion {version}")),
            "{version}: {error}"
        );
        assert_eq!(world.snapshot(), before, "{version}");
    }
}

/// Saved data Plank would have to convert stops the start and nothing is written, not even
/// the import of a vanilla layout.
#[test]
fn saved_data_that_needs_a_conversion_stops_the_start() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let pots = hovered(
        "minecraft:decorated_pot",
        "minecraft:pot_decorations",
        Tag::List(vec![Tag::from("minecraft:brick")]),
    );
    let board = |version| at_version(version, scoreboard_with_hover(pots.clone()));
    let plain = |version| at_version(version, Compound::new());
    let cases: Vec<(&str, bool, Compound)> = vec![
        (saved_data::GAME_RULES, false, plain(4671)),
        (saved_data::WORLD_BORDER, false, plain(4556)),
        (saved_data::CHUNK_TICKETS, false, plain(4189)),
        (saved_data::RAIDS, false, plain(4189)),
        (saved_data::SCOREBOARD, true, plain(4440)),
        (saved_data::SCOREBOARD, true, board(4903)),
        ("minecraft:maps/1", true, plain(1)),
        ("minecraft:maps/last_id", true, plain(1)),
        (saved_data::STOPWATCHES, true, plain(DATA_VERSION + 1)),
        (saved_data::GAME_RULES, false, plain(5136)),
    ];
    for (id, at_root, document) in cases {
        let version = document.int("DataVersion").unwrap();
        let world = World::copy_of("flat");
        let path = if at_root {
            world.root_copy(id)
        } else {
            world.overworld(id)
        };
        put(&path, &document);
        let before = world.snapshot();
        let error = world.read_err().to_string();
        let file = path.file_name().unwrap().to_str().unwrap();
        assert!(
            error.contains(file) && error.contains(&format!("DataVersion {version}")),
            "{id} at {version}: {error}"
        );
        assert_eq!(world.snapshot(), before, "{id} at {version}");
    }

    // A vanilla layout is not imported when a root file cannot be read.
    let world = vanilla_layout();
    set_version(&world.root_copy(saved_data::GAME_RULES), 4671);
    let before = world.snapshot();
    let error = world.read_err().to_string();
    assert!(error.contains("DataVersion 4671"), "{error}");
    assert_eq!(world.snapshot(), before);

    // The same hovered item without a part that changed form is read.
    let world = World::copy_of("flat");
    put(
        &world.root_copy(saved_data::SCOREBOARD),
        &at_version(
            4903,
            scoreboard_with_hover(hovered("minecraft:stone", "minecraft:custom_name", "S")),
        ),
    );
    assert!(world.read().1.scoreboard.is_some());
}

/// A 26.4 world keeps the files nothing changed at their old version too; an item shown by a
/// hover text gains the sounds 26.4 requires.
#[test]
fn a_26_4_world_reads_the_older_saved_data_it_carries() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::copy_of("flat");
    edit_doc(&world.overworld(saved_data::GAME_RULES), |root| {
        root.insert("DataVersion", 4903i32);
        root.compound_entry("data")
            .insert("minecraft:advance_time", false);
    });
    put(
        &world.root_copy(saved_data::SCOREBOARD),
        &at_version(
            4903,
            scoreboard_with_hover(hovered(
                "minecraft:apple",
                "minecraft:consumable",
                Compound::new(),
            )),
        ),
    );
    crate::upgrade::upgrade_world(
        world.root(),
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    )
    .unwrap();
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (_, info) = world.read();
        assert!(!info.advance_time());
        let scoreboard = format!("{:?}", info.scoreboard.expect("the scoreboard is read"));
        assert!(
            scoreboard.contains("minecraft:entity.generic.eat"),
            "{scoreboard}"
        );
    });
}

/// The sounds are added only to documents from before 26.4: one of 26.4 itself is read as it
/// is stored, by 26.4.1 too.
#[test]
fn only_saved_data_from_before_26_4_gains_the_item_sounds() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for (version, gains) in [(5023, true), (5136, false), (5140, false), (5141, false)] {
        let world = World::copy_of("flat");
        let path = world.root_copy(saved_data::SCOREBOARD);
        let apple = hovered("minecraft:apple", "minecraft:consumable", Compound::new());
        put(&path, &at_version(version, scoreboard_with_hover(apple)));
        let read = plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            saved_data::SavedDoc::read(&path, saved_data::SCOREBOARD)
        });
        assert!(read.data().is_some(), "{version} is read");
        let text = format!("{:?}", read.data());
        assert_eq!(
            text.contains("minecraft:entity.generic.eat"),
            gains,
            "{version}: {text}"
        );
    }
}

#[test]
fn a_save_repairs_a_level_dat_left_uninitialized_by_a_death_between_the_files() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = World::empty();
    create_world(&world.paths, "world", &new_world_options()).unwrap();
    edit_doc(&world.overworld(saved_data::LEVEL_OVERRIDES), |root| {
        root.compound_entry("data").insert("initialized", true);
    });
    let (mut documents, info) = world.read();
    assert!(info.initialized);
    documents.apply_save(&save(1), 5);
    documents.write_level(LevelId::OVERWORLD).unwrap();
    assert_eq!(level_mark(&world.paths.level_dat()).0, Some(true));
}

#[test]
fn a_completed_level_takes_the_initialized_value_of_level_dat() {
    use plank_data::GameVersion;
    use plank_data::game_data::with_version;

    for (stored, expected) in [(Some(false), false), (Some(true), true), (None, true)] {
        let mut level_data = Compound::new();
        if let Some(stored) = stored {
            level_data.insert("initialized", stored);
        }
        with_version(GameVersion::V26_4, || {
            let mut data = Compound::new();
            OtherLevelDocuments::complete_level_overrides(
                &mut data,
                LevelId::OVERWORLD,
                &level_data,
            );
            assert_eq!(data.boolean("initialized"), Some(expected), "{stored:?}");
        });
    }
}
