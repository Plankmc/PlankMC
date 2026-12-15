//! Level-type terrain against the 26.3 jar oracle (`oracle/DIMENSIONS.md`): the biome cells and
//! the post-surface blocks of `amplified`, `large_biomes` and `single_biome_surface`
//! chunks. Hashes use the same FNV-1a formats as the overworld goldens in `biome.rs` and
//! `surface.rs`.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_data::dimension::dimension_type;
use plank_data::{registry, worldgen};
use plank_ports::ChunkGenerator;
use plank_types::ChunkPos;
use plank_world::{Chunk, ContainerKind};
use plank_worldgen::biome::BiomeSource;
use plank_worldgen::density::{ChunkNoise, DensityContext, NoiseGenerator};
use plank_worldgen::material::SurfaceGenerator;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator, oracle_state};
use plank_worldgen::plains_biome_id;

/// `seed, chunk x, chunk z, hash` (the oracle prints the hash as a signed long).
type Case = (i64, i32, i32, i64);

const SURFACE_AMPLIFIED: [Case; 8] = [
    (0, 5, 5, -6_150_071_567_032_478_174),
    (0, 40, 69, -104_010_615_027_224_639),
    (0, -2, 2, -6_817_095_401_891_512_435),
    (0, 8, -45, 9_148_177_970_428_745_033),
    (1_234_567, 5, 5, -7_205_447_043_878_549_283),
    (1_234_567, 40, 69, 1_695_876_776_637_820_442),
    (1_234_567, -2, 2, -4_092_236_309_943_827_768),
    (1_234_567, 8, -45, -5_816_325_489_445_188_080),
];

const SURFACE_LARGE_BIOMES: [Case; 8] = [
    (0, 5, 5, 445_057_007_860_358_985),
    (0, 40, 69, 1_449_690_738_590_503_446),
    (0, -2, 2, -3_625_329_252_499_834_794),
    (0, 8, -45, -7_982_525_752_605_641_373),
    (1_234_567, 5, 5, -1_232_257_093_404_767_835),
    (1_234_567, 40, 69, 3_431_429_342_704_986_200),
    (1_234_567, -2, 2, 7_452_471_517_079_708_449),
    (1_234_567, 8, -45, -4_193_887_922_306_850_486),
];

const SURFACE_SINGLE_BIOME: [Case; 4] = [
    (0, 5, 5, 8_614_227_832_526_800_126),
    (0, -27, -27, -4_395_743_671_822_845_374),
    (1_234_567, 5, 5, 2_519_724_883_068_043_784),
    (1_234_567, -27, -27, 8_700_045_475_861_550_085),
];

const BIOME_AMPLIFIED: [Case; 8] = [
    (0, 5, 5, -6_506_029_636_692_152_155),
    (0, 40, 69, -2_251_292_525_808_651_165),
    (0, -2, 2, -9_069_884_347_053_981_403),
    (0, 8, -45, -92_492_945_680_252_491),
    (1_234_567, 5, 5, 4_160_899_015_919_092_011),
    (1_234_567, 40, 69, -2_711_126_635_454_725_851),
    (1_234_567, -2, 2, -2_063_098_340_563_428_429),
    (1_234_567, 8, -45, -8_899_348_354_716_716_970),
];

const BIOME_LARGE_BIOMES: [Case; 8] = [
    (0, 5, 5, -6_012_750_686_140_670_171),
    (0, 40, 69, 8_733_229_554_798_574_885),
    (0, -2, 2, -6_012_750_686_140_670_171),
    (0, 8, -45, -541_968_634_626_571_995),
    (1_234_567, 5, 5, -9_069_884_347_053_981_403),
    (1_234_567, 40, 69, -7_373_152_697_830_049_115),
    (1_234_567, -2, 2, 3_589_847_490_055_033_125),
    (1_234_567, 8, -45, 29_886_906_254_274_018),
];

const BIOME_SINGLE_BIOME: [Case; 4] = [
    (0, 5, 5, 3_589_847_490_055_033_125),
    (0, -27, -27, 3_589_847_490_055_033_125),
    (1_234_567, 5, 5, 3_589_847_490_055_033_125),
    (1_234_567, -27, -27, 3_589_847_490_055_033_125),
];

fn fnv(hash: &mut u64, byte: u64) {
    *hash ^= byte;
    *hash = hash.wrapping_mul(0x100_0000_01b3);
}

/// The noise settings' surface rule id.
fn material_rule(settings: &str) -> String {
    let json: serde_json::Value =
        serde_json::from_str(worldgen::noise_settings(settings).unwrap()).unwrap();
    json["material_rule"].as_str().unwrap().to_owned()
}

/// The oracle's biome hash of a chunk's cells.
fn biome_hash(settings: &str, source: &BiomeSource, seed: i64, x: i32, z: i32) -> i64 {
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let biomes = registry::synced_registry("minecraft:worldgen/biome").unwrap();
    let generator = NoiseGenerator::new(seed, settings).unwrap();
    let mut chunk = Chunk::empty(ChunkPos::new(x, z), overworld, plains_biome_id());
    source.fill_chunk(generator.settings().router(), &mut chunk);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for section in chunk.sections() {
        for y in 0..4 {
            for z in 0..4 {
                for x in 0..4 {
                    let id = section.biomes().get(ContainerKind::Biomes.index(x, y, z));
                    for byte in biomes.entry(id).unwrap().bytes() {
                        fnv(&mut hash, u64::from(byte));
                    }
                    fnv(&mut hash, 0xff);
                }
            }
        }
    }
    hash.cast_signed()
}

/// The oracle's surface hash: noise fill, biomes, then the surface rule (no carvers).
fn surface_hash(settings: &str, source: &BiomeSource, seed: i64, x: i32, z: i32) -> i64 {
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let generator = NoiseGenerator::new(seed, settings).unwrap();
    let compiled = generator.settings();
    let pos = ChunkPos::new(x, z);
    let volume = compiled
        .chunk_volume(pos, overworld.min_y, overworld.height)
        .unwrap();
    let noise = ChunkNoise::new(compiled, volume, DensityContext::EMPTY);
    let mut chunk = generator.fill_per_block(&noise, pos, overworld);
    source.fill_chunk(compiled.router(), &mut chunk);
    let surface = SurfaceGenerator::new(seed, &material_rule(settings), compiled).unwrap();
    surface.apply_with(&mut chunk, &noise);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
        for z in 0..16 {
            for x in 0..16 {
                fnv(
                    &mut hash,
                    u64::from(oracle_state(chunk.block(x, y, z)).cast_unsigned()),
                );
            }
        }
    }
    hash.cast_signed()
}

fn overworld_preset() -> BiomeSource {
    BiomeSource::multi_noise("minecraft:overworld").unwrap()
}

fn plains() -> BiomeSource {
    BiomeSource::fixed("minecraft:plains").unwrap()
}

#[test]
fn amplified_biomes_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for (seed, x, z, expected) in BIOME_AMPLIFIED {
        let hash = biome_hash("minecraft:amplified", &overworld_preset(), seed, x, z);
        assert_eq!(hash, expected, "seed {seed}, chunk {x},{z}");
    }
}

#[test]
fn large_biomes_biomes_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for (seed, x, z, expected) in BIOME_LARGE_BIOMES {
        let hash = biome_hash("minecraft:large_biomes", &overworld_preset(), seed, x, z);
        assert_eq!(hash, expected, "seed {seed}, chunk {x},{z}");
    }
}

#[test]
fn single_biome_biomes_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for (seed, x, z, expected) in BIOME_SINGLE_BIOME {
        let hash = biome_hash("minecraft:overworld", &plains(), seed, x, z);
        assert_eq!(hash, expected, "seed {seed}, chunk {x},{z}");
    }
}

#[test]
fn amplified_surface_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for (seed, x, z, expected) in SURFACE_AMPLIFIED {
        let hash = surface_hash("minecraft:amplified", &overworld_preset(), seed, x, z);
        assert_eq!(hash, expected, "seed {seed}, chunk {x},{z}");
    }
}

#[test]
fn large_biomes_surface_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for (seed, x, z, expected) in SURFACE_LARGE_BIOMES {
        let hash = surface_hash("minecraft:large_biomes", &overworld_preset(), seed, x, z);
        assert_eq!(hash, expected, "seed {seed}, chunk {x},{z}");
    }
}

#[test]
fn single_biome_surface_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for (seed, x, z, expected) in SURFACE_SINGLE_BIOME {
        let hash = surface_hash("minecraft:overworld", &plains(), seed, x, z);
        assert_eq!(hash, expected, "seed {seed}, chunk {x},{z}");
    }
}

/// The generators the server builds for the level types: they fill every cell from their
/// biome source and keep the overworld's sea level.
#[test]
fn level_type_generators_build_and_use_their_biome_source() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let plains_id = plank_worldgen::biome_id("minecraft:plains").unwrap();
    for settings in ["minecraft:amplified", "minecraft:large_biomes"] {
        let spec = GeneratorSpec::new(settings, overworld_preset(), "minecraft:overworld").unwrap();
        let generator = NoiseChunkGenerator::new(7, spec)
            .unwrap()
            .without_features();
        assert_eq!(generator.sea_level(), 63, "{settings}");
        let chunk = generator.generate(ChunkPos::new(3, -2), overworld);
        assert_ne!(chunk.block(0, -64, 0), 0, "{settings}: no bedrock floor");
    }
    let spec = GeneratorSpec::new("minecraft:overworld", plains(), "minecraft:overworld").unwrap();
    let generator = NoiseChunkGenerator::new(7, spec)
        .unwrap()
        .without_features();
    let chunk = generator.generate(ChunkPos::new(3, -2), overworld);
    assert!(
        chunk
            .sections()
            .iter()
            .all(|section| (0..64).all(|i| section.biomes().get(i) == plains_id))
    );
}
