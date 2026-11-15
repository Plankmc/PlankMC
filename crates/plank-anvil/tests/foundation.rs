//! The adapter's foundation seen from outside the crate: the shared test helpers (record
//! decoding, fixture copies) and the public gate, layout and whole-file NBT API that the
//! storage work builds on.

mod common;

use std::fs;
use std::path::Path;

use plank_anvil::gate::{self, DataKind, Gate};
use plank_anvil::nbt_file::{encode_gzip_nbt, read_gzip_nbt, safe_replace, write_new};
use plank_anvil::{DataScope, NbtFileError, WorldPaths};
use plank_nbt::{Compound, Tag};
use plank_ports::LevelId;

fn chunk_root() -> Compound {
    Compound::new()
        .with("DataVersion", 5023i32)
        .with("xPos", 3i32)
        .with("zPos", -2i32)
        .with("Status", "minecraft:full")
        .with("sections", Tag::List(vec![]))
}

#[test]
fn records_with_ids_1_to_3_decode() {
    let nbt = plank_nbt::to_file_bytes("", &chunk_root()).unwrap();
    for id in 1..=3 {
        let mut record = common::make_record(id, &nbt).unwrap();
        let parts = common::split_record(&record).unwrap();
        assert_eq!(parts.compression, id);
        assert!(!parts.external);
        assert_eq!(common::record_nbt_bytes(&record).unwrap(), nbt);
        assert_eq!(common::record_nbt(&record).unwrap(), chunk_root());

        // Sector padding after the record is ignored.
        record.resize(record.len().next_multiple_of(4096), 0);
        assert_eq!(common::record_nbt(&record).unwrap(), chunk_root());
    }
}

#[test]
fn records_the_helpers_cannot_decode_are_errors() {
    let nbt = plank_nbt::to_file_bytes("", &chunk_root()).unwrap();
    let zlib = common::make_record(2, &nbt).unwrap();

    assert!(common::split_record(&zlib[..4]).is_err());
    assert!(common::split_record(&zlib[..zlib.len() - 1]).is_err());
    assert!(common::split_record(&[0, 0, 0, 0, 2]).is_err());

    let mut lz4 = zlib.clone();
    lz4[4] = 4;
    assert!(common::record_nbt(&lz4).unwrap_err().contains("LZ4"));
    let mut unknown = zlib.clone();
    unknown[4] = 127;
    assert!(common::record_nbt(&unknown).is_err());

    let external = [0, 0, 0, 1, 0x82];
    let parts = common::split_record(&external).unwrap();
    assert!(parts.external);
    assert_eq!(parts.compression, 2);
    assert!(parts.payload.is_empty());
    assert!(common::record_nbt(&external).is_err());

    // A gzip payload that is really zlib does not decode.
    let mut mislabelled = zlib;
    mislabelled[4] = 1;
    assert!(common::record_nbt(&mislabelled).is_err());
}

#[test]
fn fixture_paths_point_at_the_workspace_fixtures() {
    let dir = common::fixtures_dir();
    assert!(dir.ends_with(Path::new("tests").join("fixtures").join("26.3")));
    assert!(
        common::fixture("chunks/flat.full.0.0")
            .ends_with(Path::new("chunks").join("flat.full.0.0"))
    );
}

#[test]
fn committed_chunk_records_decode_with_the_helpers() {
    // Every committed chunk record with a compression the helpers read must be one NBT
    // document with a DataVersion; this keeps the helpers honest against real data.
    let Ok(entries) = fs::read_dir(common::fixture("chunks")) else {
        return; // no chunk fixtures in this checkout yet
    };
    let mut paths: Vec<_> = entries.map(|e| e.unwrap().path()).collect();
    paths.sort();
    let documents = ["json", "md", "txt", "nbt", "mcc", "lz4b"];
    let records = paths.iter().filter(|p| {
        p.is_file()
            && !p
                .extension()
                .is_some_and(|e| documents.iter().any(|d| e.eq_ignore_ascii_case(d)))
    });
    for path in records {
        let bytes = fs::read(path).unwrap();
        let Ok(parts) = common::split_record(&bytes) else {
            panic!("{} is not a region record", path.display());
        };
        if parts.external || !(1..=3).contains(&parts.compression) {
            continue;
        }
        let root = common::record_nbt(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        assert!(gate::data_version(&root).is_some(), "{}", path.display());
    }
}

#[test]
fn copied_fixtures_are_independent_of_the_originals() {
    let source = tempfile::tempdir().unwrap();
    let world = source.path().join("world");
    fs::create_dir_all(world.join("players/data")).unwrap();
    fs::write(world.join("level.dat"), b"level").unwrap();
    fs::write(world.join("players/data/a.dat"), b"player").unwrap();

    let copy = tempfile::tempdir().unwrap();
    let target = copy.path().join("world");
    common::copy_recursively(&world, &target).unwrap();
    fs::write(target.join("level.dat"), b"changed").unwrap();
    assert_eq!(fs::read(world.join("level.dat")).unwrap(), b"level");
    assert_eq!(
        fs::read(target.join("players/data/a.dat")).unwrap(),
        b"player"
    );
    assert!(common::copy_fixture("does/not/exist").is_err());
}

#[test]
fn public_layout_gate_and_nbt_file_api() {
    let dir = tempfile::tempdir().unwrap();
    let paths = WorldPaths::new(dir.path());
    let settings = paths
        .saved_data(
            DataScope::Dimension(LevelId::OVERWORLD),
            "minecraft:world_gen_settings",
        )
        .unwrap();
    let document = Compound::new()
        .with("DataVersion", 5023i32)
        .with("data", Compound::new().with("seed", 7i64));

    assert!(write_new(&settings, &encode_gzip_nbt(&document).unwrap()).unwrap());
    assert!(!write_new(&settings, b"other").unwrap());
    let read = read_gzip_nbt(&settings).unwrap().unwrap();
    assert_eq!(read, document);
    assert_eq!(
        gate::gate(
            DataKind::SavedData("minecraft:world_gen_settings"),
            gate::data_version(&read)
        ),
        Gate::Accept
    );
    // The new-world files are not orphan data; anything else in the data folder is.
    assert!(paths.orphan_data(5).is_empty());
    let weather = paths
        .saved_data(DataScope::Dimension(LevelId::OVERWORLD), "weather")
        .unwrap();
    assert!(write_new(&weather, b"x").unwrap());
    assert_eq!(paths.orphan_data(5), [weather]);

    // level.dat rotation through the public API.
    safe_replace(&paths.level_dat(), b"one", &paths.level_dat_old(), "level").unwrap();
    safe_replace(&paths.level_dat(), b"two", &paths.level_dat_old(), "level").unwrap();
    assert_eq!(fs::read(paths.level_dat()).unwrap(), b"two");
    assert_eq!(fs::read(paths.level_dat_old()).unwrap(), b"one");
    assert!(matches!(
        read_gzip_nbt(&paths.level_dat()),
        Err(NbtFileError::Decompress { .. })
    ));
}
