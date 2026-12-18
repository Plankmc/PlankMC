//! The new-world spawn search against the jar: the noise spawn finder's origin and the final
//! `level.dat` spawn after the 11×11 spiral, for four seeds and the four noise level types
//! (`normal`, `amplified`, `large_biomes`, `single_biome_surface`), with structures on as in a
//! default dedicated server. Every case's origin height is vanilla's constant 64.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_ports::ChunkGenerator;
use plank_types::{BlockPos, ChunkPos};
use plank_worldgen::biome::BiomeSource;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};
use plank_worldgen::spawn::{NOISE_SPAWN_HEIGHT, initial_spawn, noise_spawn_origin};

/// (seed, level type, origin chunk, spawn block) as the jar prints them.
type Case = (i64, &'static str, (i32, i32), (i32, i32, i32));

const CASES: &[Case] = &[
    (0, "normal", (-2, 0), (-32, 69, 0)),
    (0, "amplified", (-2, 0), (-32, 72, 0)),
    (0, "large_biomes", (-7, -65), (-112, 73, -1040)),
    (0, "single_biome_surface", (-2, 0), (-32, 65, 0)),
    (1_234_567, "normal", (1, -2), (16, 73, -32)),
    (1_234_567, "amplified", (1, -2), (16, 117, -32)),
    (1_234_567, "large_biomes", (2, -2), (32, 69, -32)),
    (1_234_567, "single_biome_surface", (1, -2), (16, 73, -32)),
    (1_234_567_890, "normal", (0, 0), (0, 71, 0)),
    (1_234_567_890, "amplified", (0, 0), (11, 70, 15)),
    (1_234_567_890, "large_biomes", (0, 0), (0, 125, 0)),
    (1_234_567_890, "single_biome_surface", (0, 0), (0, 64, 0)),
    (
        -4_172_144_997_902_289_642,
        "normal",
        (-28, -27),
        (-448, 71, -432),
    ),
    (
        -4_172_144_997_902_289_642,
        "amplified",
        (-28, -27),
        (-448, 84, -432),
    ),
    (
        -4_172_144_997_902_289_642,
        "large_biomes",
        (0, 0),
        (0, 68, 0),
    ),
    (
        -4_172_144_997_902_289_642,
        "single_biome_surface",
        (-28, -27),
        (-448, 71, -432),
    ),
];

/// Three seeds in 26.4: (seed, level type, origin chunk, spawn block), printed by the
/// official 26.4 server (structures on, default normal level type). Seed 1234567890 is not
/// used: the same probe returned spawn y 64 and 65 on two runs with structures on (and 71
/// with structures off), and its spawn column lies under a tree canopy placed from a
/// neighbouring chunk, where the set of already decorated neighbours is not fixed.
const CASES_26_4: &[Case] = &[
    (0, "normal", (-2, 0), (-32, 69, 0)),
    (42, "normal", (-2, 0), (-32, 71, 0)),
    (1_234_567, "normal", (1, -2), (16, 73, -32)),
];

/// The overworld stem of a world preset: noise settings and biome source.
fn stem(level_type: &str) -> (&'static str, BiomeSource) {
    match level_type {
        "normal" => (
            "minecraft:overworld",
            BiomeSource::multi_noise("minecraft:overworld").unwrap(),
        ),
        "amplified" => (
            "minecraft:amplified",
            BiomeSource::multi_noise("minecraft:overworld").unwrap(),
        ),
        "large_biomes" => (
            "minecraft:large_biomes",
            BiomeSource::multi_noise("minecraft:overworld").unwrap(),
        ),
        "single_biome_surface" => (
            "minecraft:overworld",
            BiomeSource::fixed("minecraft:plains").unwrap(),
        ),
        other => panic!("unknown level type {other}"),
    }
}

#[test]
fn spawn_origins_match_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut failures = Vec::new();
    for &(seed, level_type, (x, z), _) in CASES {
        let (settings, _) = stem(level_type);
        let origin = noise_spawn_origin(seed, settings).unwrap();
        if origin != ChunkPos::new(x, z) {
            failures.push(format!(
                "{seed} {level_type}: origin {},{} expected {x},{z}",
                origin.x, origin.z
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn spawn_origins_26_4_match_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let mut failures = Vec::new();
        for &(seed, level_type, (x, z), _) in CASES_26_4 {
            let (settings, _) = stem(level_type);
            let origin = noise_spawn_origin(seed, settings).unwrap();
            if origin != ChunkPos::new(x, z) {
                failures.push(format!(
                    "{seed} {level_type}: origin {},{} expected {x},{z}",
                    origin.x, origin.z
                ));
            }
        }
        assert!(failures.is_empty(), "{failures:#?}");
    });
}

#[test]
fn nether_and_end_settings_have_the_world_origin() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for settings in ["minecraft:nether", "minecraft:end"] {
        assert_eq!(
            noise_spawn_origin(1_234_567, settings).unwrap(),
            ChunkPos::new(0, 0)
        );
    }
}

/// The `level.dat` spawn of `case`, searched with a generator built like a default world's
/// (structures on), or a description of the mismatch.
fn check_spawn(case: &Case) -> Result<(), String> {
    let &(seed, level_type, (ox, oz), (x, y, z)) = case;
    let (settings, biome_source) = stem(level_type);
    let spec = GeneratorSpec::new(settings, biome_source, "minecraft:overworld").unwrap();
    let dimension = spec.dimension;
    let generator = NoiseChunkGenerator::new(seed, spec)
        .unwrap()
        .with_structures(true)
        .unlit();
    let spawn = initial_spawn(
        ChunkPos::new(ox, oz),
        NOISE_SPAWN_HEIGHT,
        dimension.min_y,
        dimension.has_ceiling,
        |pos| generator.generate(pos, dimension),
    );
    if spawn == BlockPos::new(x, y, z) {
        Ok(())
    } else {
        Err(format!(
            "{seed} {level_type}: spawn {},{},{} expected {x},{y},{z}",
            spawn.x, spawn.y, spawn.z
        ))
    }
}

/// One case per level type runs by default (each generates a full chunk with structures, slow
/// without optimisations); the ignored test below runs all sixteen.
fn check_case(seed: i64, level_type: &str) {
    let case = CASES
        .iter()
        .find(|case| case.0 == seed && case.1 == level_type)
        .unwrap();
    check_spawn(case).unwrap();
}

#[test]
fn normal_spawn_matches_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_case(1_234_567, "normal");
}

#[test]
fn amplified_spawn_matches_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_case(1_234_567_890, "amplified");
}

#[test]
fn large_biomes_spawn_matches_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_case(0, "large_biomes");
}

#[test]
fn single_biome_spawn_matches_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_case(-4_172_144_997_902_289_642, "single_biome_surface");
}

#[test]
fn normal_spawns_26_4_match_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let failures: Vec<String> = CASES_26_4
            .iter()
            .filter_map(|case| check_spawn(case).err())
            .collect();
        assert!(failures.is_empty(), "{failures:#?}");
    });
}

#[test]
#[ignore = "sixteen full chunks with structures: run with --release --run-ignored all"]
fn every_spawn_matches_the_jar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let failures: Vec<String> = CASES
        .iter()
        .filter_map(|case| check_spawn(case).err())
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}
