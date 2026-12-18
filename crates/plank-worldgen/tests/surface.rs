//! M12 layer-5 contracts for 26.3 material rules, surfaces and carvers.

use plank_data::blocks;
use plank_data::dimension::dimension_type;
use plank_data::worldgen::current_tables;
use plank_types::ChunkPos;
use plank_worldgen::biome::MultiNoiseBiomeSource;
use plank_worldgen::carver::CarverSet;
use plank_worldgen::density::{ChunkNoise, DensityContext, NoiseGenerator};
use plank_worldgen::material::{MaterialCompiler, SurfaceGenerator};
use plank_worldgen::pipeline::oracle_state;

#[test]
fn every_vanilla_material_rule_and_condition_compiles() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut compiler = MaterialCompiler::new(1_234_567);
    let tables = current_tables();
    assert_eq!(tables.material_rules.len(), 42);
    assert_eq!(tables.material_conditions.len(), 8);

    for (id, _) in tables.material_conditions {
        compiler
            .compile_condition(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
    for (id, _) in tables.material_rules {
        compiler
            .compile_rule(id)
            .unwrap_or_else(|error| panic!("{id}: {error}"));
    }
}

#[test]
#[allow(clippy::too_many_lines)] // one table of fourteen vanilla goldens
fn overworld_post_surface_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (
            0,
            5,
            5,
            8_614_227_832_526_800_126u64,
            [776, 16_716, 256, 780, 0, 0, 0, 14_347, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            0,
            15,
            5,
            5_456_402_458_899_502_847,
            [761, 16_224, 0, 0, 70, 183, 0, 9_657, 0, 97, 0, 0, 0, 45, 1],
        ),
        (
            0,
            40,
            69,
            (-4_647_124_601_353_850_472i64).cast_unsigned(),
            [786, 15_356, 256, 509, 0, 0, 0, 22_453, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            0,
            41,
            71,
            (-8_539_007_058_648_644_346i64).cast_unsigned(),
            [754, 15_422, 40, 100, 0, 0, 0, 12_123, 0, 13, 0, 0, 0, 5, 0],
        ),
        (
            1_234_567,
            -2,
            2,
            (-4_142_945_380_819_002_036i64).cast_unsigned(),
            [772, 16_751, 0, 16, 53, 237, 0, 11_710, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            1_234_567,
            -27,
            -27,
            8_700_045_475_861_550_085,
            [766, 16_759, 256, 941, 0, 0, 0, 16_170, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            1_234_567,
            8,
            -45,
            (-6_502_086_009_043_608_563i64).cast_unsigned(),
            [
                764, 16_607, 111, 348, 0, 0, 136, 20_382, 0, 9, 0, 0, 0, 0, 0,
            ],
        ),
        (
            1_234_567,
            7,
            -46,
            (-2_051_716_855_728_574_756i64).cast_unsigned(),
            [765, 16_767, 31, 87, 0, 0, 273, 25_384, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            0,
            -140,
            143,
            4_849_669_538_539_913_425,
            [785, 16_778, 0, 31, 0, 249, 0, 11_412, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            0,
            -134,
            149,
            (-7_675_234_992_976_522_895i64).cast_unsigned(),
            [798, 14_397, 0, 0, 0, 255, 0, 4_608, 0, 146, 0, 0, 0, 42, 0],
        ),
        (
            0,
            1,
            -217,
            (-2_455_346_793_915_982_177i64).cast_unsigned(),
            [761, 15_265, 0, 0, 0, 0, 0, 19_611, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            1_234_567,
            19,
            20,
            9_099_342_810_592_269_880,
            [776, 16_757, 0, 0, 0, 256, 0, 10_846, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            1_234_567,
            -28,
            39,
            (-7_414_313_141_904_096_518i64).cast_unsigned(),
            [771, 16_756, 0, 20, 0, 251, 0, 10_166, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            1_234_567,
            -112,
            -172,
            (-1_805_639_651_213_040_354i64).cast_unsigned(),
            [765, 16_727, 0, 0, 202, 0, 0, 10_656, 0, 0, 0, 0, 0, 0, 0],
        ),
    ];
    let counted_states = [
        "minecraft:bedrock",
        "minecraft:deepslate",
        "minecraft:grass_block",
        "minecraft:dirt",
        "minecraft:sand",
        "minecraft:gravel",
        "minecraft:snow_block",
        "minecraft:stone",
        "minecraft:granite",
        "minecraft:tuff",
        "minecraft:copper_ore",
        "minecraft:raw_copper_block",
        "minecraft:iron_ore",
        "minecraft:deepslate_iron_ore",
        "minecraft:raw_iron_block",
    ]
    .map(|name| blocks::default_state(name).unwrap());
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let biome_source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();

    for (seed, chunk_x, chunk_z, expected_hash, expected_counts) in cases {
        // The oracle samples the final density block by block through one noise chunk, then
        // surfaces (and carves) with that noise chunk.
        let generator = NoiseGenerator::new(seed, "minecraft:overworld").unwrap();
        let settings = generator.settings();
        let pos = ChunkPos::new(chunk_x, chunk_z);
        let volume = settings
            .chunk_volume(pos, overworld.min_y, overworld.height)
            .unwrap();
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let mut chunk = generator.fill_per_block(&noise, pos, overworld);
        biome_source.fill_chunk(settings.router(), &mut chunk);
        let surface = SurfaceGenerator::new(seed, "minecraft:overworld", settings).unwrap();
        surface.apply_with(&mut chunk, &noise);

        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut counts = [0usize; 15];
        for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
            for z in 0..16 {
                for x in 0..16 {
                    let state = chunk.block(x, y, z);
                    hash ^= u64::from(oracle_state(state).cast_unsigned());
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                    if let Some(index) = counted_states.iter().position(|value| *value == state) {
                        counts[index] += 1;
                    }
                }
            }
        }
        assert_eq!(
            counts, expected_counts,
            "state counts for seed {seed}, chunk {chunk_x},{chunk_z}"
        );
        assert_eq!(
            hash, expected_hash,
            "seed {seed}, chunk {chunk_x},{chunk_z}"
        );
    }
}

#[test]
fn overworld_post_carver_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (0, 5, 5, 2_227_807_652_893_688_564u64),
        (0, 15, 5, (-7_913_480_064_958_167_189i64).cast_unsigned()),
        (0, 40, 69, (-1_381_786_984_832_077_178i64).cast_unsigned()),
        (0, 41, 71, 8_496_695_120_559_317_496),
        (
            1_234_567,
            -2,
            2,
            (-1_822_133_741_444_619_094i64).cast_unsigned(),
        ),
        (
            1_234_567,
            -27,
            -27,
            (-3_499_021_663_074_791_642i64).cast_unsigned(),
        ),
        (1_234_567, 8, -45, 8_118_780_342_518_228_518),
        (1_234_567, 7, -46, 506_552_412_280_754_613),
    ];
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let biome_source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
    let carvers = CarverSet::overworld().unwrap();

    for (seed, chunk_x, chunk_z, expected_hash) in cases {
        // The oracle samples the final density block by block through one noise chunk, then
        // surfaces (and carves) with that noise chunk.
        let generator = NoiseGenerator::new(seed, "minecraft:overworld").unwrap();
        let settings = generator.settings();
        let pos = ChunkPos::new(chunk_x, chunk_z);
        let volume = settings
            .chunk_volume(pos, overworld.min_y, overworld.height)
            .unwrap();
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let mut chunk = generator.fill_per_block(&noise, pos, overworld);
        biome_source.fill_chunk(settings.router(), &mut chunk);
        let surface = SurfaceGenerator::new(seed, "minecraft:overworld", settings).unwrap();
        surface.apply_with(&mut chunk, &noise);
        carvers.carve_with_noise(seed, settings, &surface, &mut chunk, &noise);

        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
            for z in 0..16 {
                for x in 0..16 {
                    let state = chunk.block(x, y, z);
                    hash ^= u64::from(oracle_state(state).cast_unsigned());
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                }
            }
        }
        assert_eq!(
            hash, expected_hash,
            "seed {seed}, chunk {chunk_x},{chunk_z}"
        );
    }
}
