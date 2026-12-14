//! M12 layer-3 contracts for compiling the extracted 26.3 density graph.
#![allow(clippy::unreadable_literal)] // golden f32/f64 bit patterns copied from the official jar

use plank_data::blocks;
use plank_data::dimension::dimension_type;
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_worldgen::density::{
    ChunkNoise, DensityCompiler, DensityContext, DensityPos, NoiseChunk, NoiseGenerator,
};

const SETTINGS: &[&str] = &[
    "minecraft:amplified",
    "minecraft:caves",
    "minecraft:end",
    "minecraft:floating_islands",
    "minecraft:large_biomes",
    "minecraft:nether",
    "minecraft:overworld",
];

#[test]
fn every_vanilla_noise_setting_compiles() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for id in SETTINGS {
        let compiler = DensityCompiler::new(1_234_567);
        compiler
            .compile_settings(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
}

#[test]
fn compiler_resolves_the_complete_extracted_graph() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let compiler = DensityCompiler::new(0);
    assert_eq!(compiler.density_function_count(), 55);
    assert_eq!(compiler.noise_count(), 64);
}

#[test]
fn overworld_router_exposes_base_terrain_inputs() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let settings = DensityCompiler::new(1_234_567)
        .compile_settings("minecraft:overworld")
        .unwrap();

    assert_eq!(settings.min_y(), -64);
    assert_eq!(settings.height(), 384);
    assert_eq!(settings.default_block(), "minecraft:stone");
    assert_eq!(settings.default_fluid(), "minecraft:water");
    assert!(!settings.legacy_random_source());

    for pos in [
        DensityPos::new(0, -64, 0),
        DensityPos::new(0, 64, 0),
        DensityPos::new(100, 128, -100),
    ] {
        assert!(settings.router().final_density(pos).is_finite());
        assert!(settings.router().chunk_surface_level(pos).is_finite());
    }
}

#[test]
fn noise_chunk_interpolation_preserves_cell_corners() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let settings = DensityCompiler::new(1_234_567)
        .compile_settings("minecraft:overworld")
        .unwrap();
    let chunk = NoiseChunk::new(settings.router(), ChunkPos::new(3, -2), -64, 384, 4, 8);

    for [x, y, z] in [[0, -64, 0], [4, 0, 8], [16, 320, 16]] {
        let world = DensityPos::new(3 * 16 + x, y, -2 * 16 + z);
        assert_eq!(
            chunk.final_density(x, y, z).to_bits(),
            settings.router().final_density(world).to_bits()
        );
    }
}

#[test]
fn noise_generator_fills_persistent_base_terrain() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let generator = NoiseGenerator::new(1_234_567, "minecraft:overworld").unwrap();
    assert!(generator.persistent());
    assert!(!generator.is_flat());
    assert_eq!(generator.sea_level(), 63);

    let first = generator.generate(ChunkPos::new(0, 0), overworld);
    let again = generator.generate(ChunkPos::new(0, 0), overworld);
    assert_eq!(first.sections(), again.sections());
    assert!(
        first
            .sections()
            .iter()
            .any(|section| section.non_air_count() > 0)
    );

    for y in -64..320 {
        for z in 0..16 {
            for x in 0..16 {
                let name = blocks::block_of_state(first.block(x, y, z)).unwrap().name;
                assert!(
                    matches!(
                        name,
                        "minecraft:stone" | "minecraft:water" | "minecraft:air"
                    ),
                    "unexpected base block {name} at {x},{y},{z}"
                );
            }
        }
    }
}

#[test]
fn overworld_router_matches_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (0, 0, -64, 0, 1025083178, 1109393408),
        (0, 0, 0, 0, 1042347724, 1109393408),
        (0, 0, 64, 0, -1110546303, 1109393408),
        (0, 100, 128, -100, -1091917141, 1113980928),
        (0, -1024, -32, 2048, 1038459061, 1115684864),
        (0, 29999984, 64, -29999984, 1035524030, 1113587712),
        (1234567, 0, -64, 0, 1025083178, 1109393408),
        (1234567, 0, 0, 0, 1042684375, 1109393408),
        (1234567, 0, 64, 0, -1120356468, 1109393408),
        (1234567, 100, 128, -100, -1091917141, 1116536832),
        (1234567, -1024, -32, 2048, 1041310029, 1113587712),
        (1234567, 29999984, 64, -29999984, -1108301576, 1111490560),
        (-4172144997902289642, 0, -64, 0, 1025083178, 1107296256),
        (-4172144997902289642, 0, 0, 0, 1023495619, 1107296256),
        (-4172144997902289642, 0, 64, 0, -1106341674, 1107296256),
        (
            -4172144997902289642,
            100,
            128,
            -100,
            -1091917141,
            1107296256,
        ),
        (
            -4172144997902289642,
            -1024,
            -32,
            2048,
            1029723981,
            1107296256,
        ),
        (
            -4172144997902289642,
            29999984,
            64,
            -29999984,
            -1100240879,
            1107296256,
        ),
    ];

    for (seed, x, y, z, density_bits, surface_bits) in cases {
        let settings = DensityCompiler::new(seed)
            .compile_settings("minecraft:overworld")
            .unwrap();
        let pos = DensityPos::new(x, y, z);
        assert_eq!(
            settings.router().final_density(pos).to_bits().cast_signed(),
            density_bits,
            "final density at seed {seed}, {pos:?}"
        );
        assert_eq!(
            settings
                .router()
                .chunk_surface_level(pos)
                .to_bits()
                .cast_signed(),
            surface_bits,
            "surface level at seed {seed}, {pos:?}"
        );
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "one table of oracle cases")]
fn overworld_aquifer_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (
            0,
            "plains",
            5,
            5,
            6_906_111_855_193_371_284u64,
            [32_875, 0, 0, 65_429],
        ),
        (
            0,
            "ocean",
            15,
            5,
            4_170_873_205_389_831_026,
            [27_038, 5_098, 13, 66_155],
        ),
        (
            0,
            "deep_dark",
            40,
            69,
            132_195_488_719_409_179,
            [39_360, 0, 0, 58_944],
        ),
        (
            0,
            "mountains",
            41,
            71,
            1_000_556_997_832_314_930,
            [28_457, 0, 0, 69_847],
        ),
        (
            1_234_567,
            "ocean",
            -2,
            2,
            9_220_665_968_235_589_690,
            [29_575, 2_937, 0, 65_792],
        ),
        (
            1_234_567,
            "plains",
            -27,
            -27,
            (-7_567_849_294_135_989_077i64).cast_unsigned(),
            [34_892, 0, 0, 63_412],
        ),
        (
            1_234_567,
            "mountains",
            8,
            -45,
            1_021_242_398_675_658_218,
            [38_357, 0, 0, 59_947],
        ),
        (
            1_234_567,
            "deep_dark",
            7,
            -46,
            (-3_926_006_885_093_385_598i64).cast_unsigned(),
            [43_307, 0, 0, 54_997],
        ),
    ];
    let overworld = dimension_type("minecraft:overworld").unwrap();

    for (seed, region, chunk_x, chunk_z, expected_hash, expected_counts) in cases {
        // The oracle samples the final density block by block through one noise chunk.
        let generator = NoiseGenerator::new(seed, "minecraft:overworld").unwrap();
        let pos = ChunkPos::new(chunk_x, chunk_z);
        let volume = generator
            .settings()
            .chunk_volume(pos, overworld.min_y, overworld.height)
            .unwrap();
        let noise = ChunkNoise::new(generator.settings(), volume, DensityContext::EMPTY);
        let chunk = generator.fill_per_block(&noise, pos, overworld);
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut counts = [0usize; 4];
        for z in 0usize..16 {
            for x in 0usize..16 {
                for y in (-64..320).rev() {
                    let name = blocks::block_of_state(chunk.block(x, y, z)).unwrap().name;
                    let category = match name {
                        "minecraft:stone" => 0,
                        "minecraft:water" => 1,
                        "minecraft:lava" => 2,
                        "minecraft:air" => 3,
                        _ => panic!("unexpected base block {name} at {x},{y},{z}"),
                    };
                    counts[category] += 1;
                    hash ^= u64::try_from(category).unwrap();
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                }
            }
        }
        assert_eq!(
            (hash, counts),
            (expected_hash, expected_counts),
            "seed {seed}, {region} chunk {chunk_x},{chunk_z}"
        );
    }
}
