//! Golden tests of the public level API against the files Paper 26.3 wrote
//! (`tests/fixtures/26.3/worlds/`): reading `world_gen_settings` and GP4, the settings of a new
//! world. Fixtures are copied before they are read.
//!
//! Opening whole worlds (`level.dat` fallback, saved-data refusals, the import, new worlds) is
//! covered by the level module's own tests, which can reach the crate-internal reader.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::path::Path;

use plank_anvil::level::{parse_world_gen_settings, world_gen_settings_for_new_world};
use plank_anvil::nbt_file::{encode_gzip_nbt, read_nbt_any};
use plank_nbt::{Compound, Tag};
use plank_ports::{FlatLayerSpec, FlatSettings, LevelId, StoredBiomeSource, StoredGenerator};

const SETTINGS: &str = "dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat";

/// The whole document of a saved-data file of a fixture world, read from a copy.
fn fixture_document(world: &str, relative: &str) -> Compound {
    let (_temp, copy) = common::copy_fixture(&format!("worlds/{world}")).unwrap();
    let mut path = copy;
    path.extend(relative.split('/'));
    read_nbt_any(&path).unwrap().unwrap()
}

fn data(document: &Compound) -> &Compound {
    document.compound("data").unwrap()
}

#[test]
fn the_flat_fixture_is_classic_superflat() {
    let document = fixture_document("flat", SETTINGS);
    let (seed, stems) = parse_world_gen_settings(data(&document)).unwrap();
    assert_eq!(seed, 1_234_567_890);
    let levels: Vec<LevelId> = stems.iter().map(|(level, _)| *level).collect();
    assert_eq!(levels, LevelId::VANILLA);
    // Paper's nether and end: vanilla's noise generators.
    assert_eq!(
        stems[1].1,
        noise(
            "minecraft:nether",
            StoredBiomeSource::MultiNoise {
                preset: Some("minecraft:nether".to_owned())
            },
            false
        )
    );
    assert_eq!(
        stems[2].1,
        noise("minecraft:end", StoredBiomeSource::TheEnd, false)
    );
    let generator = stems[0].1.clone();
    let StoredGenerator::Flat(flat) = generator else {
        panic!("expected a flat generator, got {generator:?}");
    };
    assert_eq!(
        flat.layers,
        [
            FlatLayerSpec::new("minecraft:bedrock", 1),
            FlatLayerSpec::new("minecraft:dirt", 2),
            FlatLayerSpec::new("minecraft:grass_block", 1),
        ]
    );
    assert_eq!(flat.biome, "minecraft:plains");
    assert!(!flat.features);
    assert!(!flat.lakes);
    assert_eq!(
        flat.structure_overrides,
        Some(vec![
            "minecraft:strongholds".to_owned(),
            "minecraft:villages".to_owned()
        ])
    );
    assert!(!flat.generate_structures);
    assert_eq!(flat, FlatSettings::classic());
}

fn noise(
    settings: &str,
    biome_source: StoredBiomeSource,
    generate_structures: bool,
) -> StoredGenerator {
    StoredGenerator::Noise {
        settings: Some(settings.to_owned()),
        biome_source,
        generate_structures,
    }
}

fn overworld_of(data: &Compound) -> (i64, StoredGenerator) {
    let (seed, stems) = parse_world_gen_settings(data).unwrap();
    assert_eq!(stems[0].0, LevelId::OVERWORLD);
    (seed, stems[0].1.clone())
}

fn overworld_source() -> StoredBiomeSource {
    StoredBiomeSource::MultiNoise {
        preset: Some("minecraft:overworld".to_owned()),
    }
}

#[test]
fn the_terrain_fixture_is_a_noise_overworld() {
    let document = fixture_document("terrain", SETTINGS);
    assert_eq!(
        overworld_of(data(&document)),
        (
            1_234_567_890,
            noise("minecraft:overworld", overworld_source(), true)
        )
    );
    let (_, stems) = parse_world_gen_settings(data(&document)).unwrap();
    assert_eq!(stems.len(), 3);
}

#[test]
fn inline_noise_settings_have_no_id() {
    let mut document = fixture_document("terrain", SETTINGS);
    document
        .compound_entry("data")
        .compound_entry("dimensions")
        .compound_entry("minecraft:overworld")
        .compound_entry("generator")
        .insert(
            "settings",
            Compound::new().with("sea_level", 63i32).with(
                "default_block",
                Compound::new().with("Name", "minecraft:stone"),
            ),
        );
    assert_eq!(
        overworld_of(data(&document)),
        (
            1_234_567_890,
            StoredGenerator::Noise {
                settings: None,
                biome_source: overworld_source(),
                generate_structures: true,
            }
        )
    );
}

#[test]
fn gp4_new_world_settings_equal_papers_file() {
    let paper = fixture_document("flat", SETTINGS);
    let ours = world_gen_settings_for_new_world(1_234_567_890, &FlatSettings::classic());
    // Compared as maps with exact tag types (the comparison policy): Paper's key order is hash
    // order.
    assert_eq!(&ours, data(&paper));
    let wrapped = Compound::new()
        .with("DataVersion", 5023i32)
        .with("data", ours.clone());
    assert_eq!(wrapped, paper);

    // Stored as gzip with vanilla's header, and read back unchanged.
    let bytes = encode_gzip_nbt(&wrapped).unwrap();
    assert_eq!(bytes[..10], [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("world_gen_settings.dat");
    std::fs::write(&path, &bytes).unwrap();
    assert_eq!(read_nbt_any(Path::new(&path)).unwrap(), Some(wrapped));
}

#[test]
fn new_world_settings_follow_the_given_preset() {
    let preset = FlatSettings {
        layers: vec![
            FlatLayerSpec::new("minecraft:bedrock", 1),
            FlatLayerSpec::new("minecraft:sandstone", 60),
        ],
        biome: "minecraft:desert".to_owned(),
        features: true,
        lakes: false,
        structure_overrides: Some(Vec::new()),
        generate_structures: true,
    };
    let data = world_gen_settings_for_new_world(-1, &preset);
    assert_eq!(data.get("seed"), Some(&Tag::Long(-1)));
    // Never stored on: Plank cannot generate structures.
    assert_eq!(data.get("generate_structures"), Some(&Tag::Byte(0)));
    assert_eq!(data.get("bonus_chest"), Some(&Tag::Byte(0)));
    let settings = data
        .compound("dimensions")
        .and_then(|d| d.compound("minecraft:overworld"))
        .and_then(|o| o.compound("generator"))
        .and_then(|g| g.compound("settings"))
        .unwrap();
    assert_eq!(settings.get("features"), Some(&Tag::Byte(1)));
    assert_eq!(
        settings.get("structure_overrides"),
        Some(&Tag::List(vec![]))
    );
    let (seed, generator) = overworld_of(&data);
    assert_eq!(seed, -1);
    assert_eq!(
        generator,
        StoredGenerator::Flat(FlatSettings {
            generate_structures: false,
            ..preset
        })
    );
}

#[test]
fn only_a_missing_seed_or_overworld_is_an_error() {
    let mut document = fixture_document("flat", SETTINGS);
    let data = document.compound_entry("data");
    data.compound_entry("dimensions")
        .compound_entry("minecraft:overworld")
        .compound_entry("generator")
        .insert("type", "minecraft:debug");
    assert_eq!(overworld_of(data), (1_234_567_890, StoredGenerator::Debug));
    data.compound_entry("dimensions")
        .remove("minecraft:overworld");
    assert!(parse_world_gen_settings(data).is_err());
    let mut no_seed = fixture_document("flat", SETTINGS);
    no_seed.compound_entry("data").remove("seed");
    assert!(parse_world_gen_settings(no_seed.compound("data").unwrap()).is_err());
}
