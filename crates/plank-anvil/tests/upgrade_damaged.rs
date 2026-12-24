//! A damaged region record stops neither the count before an upgrade nor the upgrade: it is
//! carried byte for byte.

#![allow(clippy::unwrap_used, clippy::expect_used)] // test setup fails loudly

use std::fs;
use std::path::Path;

use plank_anvil::RegionCompression;
use plank_anvil::upgrade::{survey_world, upgrade_world};
use plank_data::GameVersion;
use plank_nbt::Compound;

const SECTOR: usize = 4096;

/// A region file whose records 0.. are the given `(length field, compression id, data)`,
/// one sector each from sector 2.
fn region(records: &[(u32, u8, Vec<u8>)]) -> Vec<u8> {
    let mut file = vec![0u8; SECTOR * (2 + records.len())];
    for (index, (length, id, data)) in records.iter().enumerate() {
        let sector = 2 + index;
        let entry = u32::try_from((sector << 8) | 1).unwrap();
        file[index * 4..index * 4 + 4].copy_from_slice(&entry.to_be_bytes());
        let at = sector * SECTOR;
        file[at..at + 4].copy_from_slice(&length.to_be_bytes());
        file[at + 4] = *id;
        file[at + 5..at + 5 + data.len()].copy_from_slice(data);
    }
    file
}

/// A record holding `data` compressed with zlib.
fn zlib(data: &[u8]) -> (u32, u8, Vec<u8>) {
    let compressed = RegionCompression::Zlib.compress(data).unwrap();
    (u32::try_from(compressed.len() + 1).unwrap(), 2, compressed)
}

fn good_chunk(x: i32) -> (u32, u8, Vec<u8>) {
    let root = Compound::new()
        .with("DataVersion", 5023i32)
        .with("xPos", x)
        .with("zPos", 0i32)
        .with("Status", "minecraft:full");
    zlib(&plank_nbt::to_file_bytes("", &root).unwrap())
}

#[test]
fn damaged_records_are_counted_and_carried_byte_for_byte() {
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().join("world");
    fs::create_dir_all(world.join("region")).unwrap();
    let path = world.join("region").join("r.0.0.mca");
    let records = [
        // Longer than its sector.
        (100_000, 2, vec![1u8; 16]),
        // No such compression.
        (17, 99, vec![2u8; 16]),
        // External, and the external file is missing.
        (1, 0x82, Vec::new()),
        // Not NBT.
        zlib(b"not a document"),
        // Not a zlib stream.
        (17, 2, vec![3u8; 16]),
        good_chunk(5),
    ];
    let before = region(&records);
    fs::write(&path, &before).unwrap();

    let survey = survey_world(&world).expect("damaged records do not stop the count");
    assert_eq!(survey.damaged_records, 5);
    assert_eq!(survey.chunks.upgradable, 1);

    let report = upgrade_world(&world, GameVersion::V26_3, GameVersion::V26_4)
        .expect("damaged records do not stop the upgrade");
    assert_eq!(report.damaged_records, 5);
    assert_eq!(report.chunks, 1);
    let after = fs::read(&path).unwrap();
    for index in 0..5 {
        assert_eq!(
            after[index * 4..index * 4 + 4],
            before[index * 4..index * 4 + 4],
            "record {index}: header entry"
        );
        let at = (2 + index) * SECTOR;
        assert!(
            after[at..at + SECTOR] == before[at..at + SECTOR],
            "record {index} is unchanged"
        );
    }
}

/// A region file that cannot be read at all is an I/O error, not damage.
#[test]
fn an_unreadable_region_file_still_stops() {
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().join("world");
    fs::create_dir_all(world.join("region").join("r.0.0.mca")).unwrap();
    assert!(survey_world(Path::new(&world)).is_err());
}

/// A player or saved-data file that cannot be read right now (here a link to itself, which
/// no user can open) is not damage: the count and the upgrade stop and name it.
#[cfg(unix)]
#[test]
fn a_document_that_cannot_be_read_stops_the_count_and_the_upgrade() {
    for name in ["players/data/unreachable.dat", "data/unreachable.dat"] {
        let temp = tempfile::tempdir().unwrap();
        let world = temp.path().join("world");
        let file = world.join(name);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&file, &file).unwrap();

        let error = survey_world(&world).expect_err(name).to_string();
        assert!(error.contains("unreachable.dat"), "{error}");
        let error = upgrade_world(&world, GameVersion::V26_3, GameVersion::V26_4)
            .expect_err(name)
            .to_string();
        assert!(error.contains("unreachable.dat"), "{error}");
    }
}

/// A dimension folder that cannot be listed is not an empty one.
#[test]
fn dimensions_that_cannot_be_listed_stop_the_count() {
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().join("world");
    fs::create_dir_all(&world).unwrap();
    fs::write(world.join("dimensions"), b"not a folder").unwrap();
    let error = survey_world(&world).expect_err("not listed").to_string();
    assert!(error.contains("dimensions"), "{error}");
}

/// Entity and point of interest records are carried the same way as chunk records.
#[test]
fn damaged_entity_and_poi_records_are_counted_and_carried() {
    let temp = tempfile::tempdir().unwrap();
    let world = temp.path().join("world");
    let before = region(&[(100_000, 2, vec![1u8; 16]), zlib(b"not a document")]);
    let paths = ["entities", "poi"].map(|folder| {
        fs::create_dir_all(world.join(folder)).unwrap();
        let path = world.join(folder).join("r.0.0.mca");
        fs::write(&path, &before).unwrap();
        path
    });

    let survey = survey_world(&world).unwrap();
    assert_eq!(survey.damaged_records, 4);
    let report = upgrade_world(&world, GameVersion::V26_3, GameVersion::V26_4).unwrap();
    assert_eq!(report.damaged_records, 4);
    assert_eq!((report.entity_records, report.poi_records), (0, 0));
    for path in paths {
        assert!(fs::read(&path).unwrap() == before, "{}", path.display());
    }
}
