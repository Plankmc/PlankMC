//! M12 layer-3 contracts for compiling the extracted 26.3 density graph.

use plank_data::blocks;
use plank_data::dimension::dimension_type;
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_worldgen::density::{DensityCompiler, DensityPos, NoiseChunk, NoiseGenerator};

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
    for id in SETTINGS {
        let compiler = DensityCompiler::new(1_234_567);
        compiler
            .compile_settings(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
}

#[test]
fn compiler_resolves_the_complete_extracted_graph() {
    let compiler = DensityCompiler::new(0);
    assert_eq!(compiler.density_function_count(), 55);
    assert_eq!(compiler.noise_count(), 64);
}

#[test]
fn overworld_router_exposes_base_terrain_inputs() {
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
fn overworld_aquifer_chunks_match_vanilla_26_3() {
    let cases = [
        (
            0,
            0,
            0,
            8_705_266_353_830_042_456u64,
            [31_899, 627, 0, 65_778],
        ),
        (
            0,
            -64,
            128,
            (-5_615_830_607_266_552_479i64).cast_unsigned(),
            [35_000, 0, 0, 63_304],
        ),
        (
            0,
            256,
            -192,
            (-3_649_706_833_463_556_639i64).cast_unsigned(),
            [23_914, 5_127, 174, 69_089],
        ),
        (
            1_234_567,
            0,
            0,
            (-8_728_816_013_938_142_709i64).cast_unsigned(),
            [28_812, 2_130, 0, 67_362],
        ),
        (
            1_234_567,
            -64,
            128,
            (-148_467_009_412_907_520i64).cast_unsigned(),
            [32_123, 367, 0, 65_814],
        ),
        (
            1_234_567,
            256,
            -192,
            (-4_681_387_828_871_757_240i64).cast_unsigned(),
            [30_003, 2_241, 0, 66_060],
        ),
        (
            -4_172_144_997_902_289_642,
            0,
            0,
            3_987_596_755_364_904_736,
            [26_117, 2_645, 0, 69_542],
        ),
        (
            -4_172_144_997_902_289_642,
            -64,
            128,
            (-7_372_088_380_606_354_652i64).cast_unsigned(),
            [27_579, 3_891, 0, 66_834],
        ),
        (
            -4_172_144_997_902_289_642,
            256,
            -192,
            7_817_435_268_448_758_218,
            [54_133, 0, 36, 44_135],
        ),
    ];
    let overworld = dimension_type("minecraft:overworld").unwrap();

    for (seed, chunk_x, chunk_z, expected_hash, expected_counts) in cases {
        let chunk = NoiseGenerator::new(seed, "minecraft:overworld")
            .unwrap()
            .generate(ChunkPos::new(chunk_x, chunk_z), overworld);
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
            "seed {seed}, chunk {chunk_x},{chunk_z}"
        );
    }
}
