//! Nether terrain against the official 26.3 jar (M12 package N1): the router's final
//! density, the legacy biome noises, the chunk biome cells, the noise-and-surface chunks and
//! the terrain-status chunks (noise, surface and `nether_cave` carvers), and the decorated
//! chunks that need no missing nether feature type.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]
#![allow(clippy::unreadable_literal)] // golden bit patterns and hashes copied from the official jar
#![allow(clippy::too_many_lines)] // one golden table per test

use std::collections::HashMap;

use plank_data::blocks;
use plank_data::registry;
use plank_types::ChunkPos;
use plank_world::{Chunk, ContainerKind, HeightmapKind};
use plank_worldgen::biome::MultiNoiseBiomeSource;
use plank_worldgen::density::{
    ChunkNoise, DensityCompiler, DensityContext, DensityPos, NoiseGenerator,
};
use plank_worldgen::feature::level::mix;
use plank_worldgen::material::SurfaceGenerator;
use plank_worldgen::pipeline::{
    GeneratorSpec, NoiseChunkGenerator, chunk_block_hash, heightmap_hash, oracle_state,
};
use plank_worldgen::{biome_id, plains_biome_id};

const SETTINGS: &str = "minecraft:nether";

fn nether() -> &'static plank_data::dimension::DimensionType {
    plank_data::dimension::dimension_type("minecraft:the_nether").unwrap()
}

#[test]
fn nether_router_matches_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases: [(i64, i32, i32, i32, i32, i32); 18] = [
        (0, 0, 0, 0, 1055566507, 0),
        (0, 0, 32, 0, 1031410623, 0),
        (0, 0, 64, 0, 1019243987, 0),
        (0, 100, 100, -100, 1028476259, 0),
        (0, -1024, 20, 2048, 1032046349, 0),
        (0, 29999984, 64, -29999984, -1137685290, 0),
        (1234567, 0, 0, 0, 1055566507, 0),
        (1234567, 0, 32, 0, -1119709049, 0),
        (1234567, 0, 64, 0, -1126960202, 0),
        (1234567, 100, 100, -100, -1123963284, 0),
        (1234567, -1024, 20, 2048, 1022315999, 0),
        (1234567, 29999984, 64, -29999984, 1034316654, 0),
        (-4172144997902289642, 0, 0, 0, 1055566507, 0),
        (-4172144997902289642, 0, 32, 0, 1024191214, 0),
        (-4172144997902289642, 0, 64, 0, -1118608636, 0),
        (-4172144997902289642, 100, 100, -100, -1130074178, 0),
        (-4172144997902289642, -1024, 20, 2048, 1038640138, 0),
        (-4172144997902289642, 29999984, 64, -29999984, 1031755136, 0),
    ];
    for (seed, x, y, z, density_bits, surface_bits) in cases {
        let settings = DensityCompiler::new(seed)
            .compile_settings(SETTINGS)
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

    // The blended terrain noise of the legacy random (seed 1234567).
    let settings = DensityCompiler::new(1234567)
        .compile_settings(SETTINGS)
        .unwrap();
    for (x, y, z, bits) in [
        (0, 0, 0, -1110718766),
        (0, 32, 0, -1105714045),
        (0, 64, 0, -1113219106),
        (100, 100, -100, -1111904428),
        (-1024, 20, 2048, -1110592525),
        (29999984, 64, -29999984, 1048726958),
    ] {
        let pos = DensityPos::new(x, y, z);
        let value = settings
            .router()
            .sample_density("minecraft:nether/base_3d_noise", pos)
            .unwrap();
        assert_eq!(
            value.to_bits().cast_signed(),
            bits,
            "nether/base_3d_noise at {pos:?}"
        );
    }
}

#[test]
fn nether_chunk_biome_cells_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (0, 0, 0, -4661713362594477275i64, "minecraft:nether_wastes"),
        (0, -4, 4, 8210496190369774373, "minecraft:soul_sand_valley"),
        (0, 1, 2, 5543847357231647973, "minecraft:crimson_forest"),
        (0, 15, 15, -4706699308138508251, "minecraft:warped_forest"),
        (0, -8, -8, 928895832401179429, "minecraft:basalt_deltas"),
        (
            1234567,
            0,
            0,
            -4661713362594477275,
            "minecraft:nether_wastes",
        ),
        (
            1234567,
            3,
            4,
            -5904764036671227867,
            "minecraft:soul_sand_valley",
        ),
        (
            1234567,
            -11,
            -13,
            947827271871859941,
            "minecraft:crimson_forest",
        ),
        (
            1234567,
            21,
            -8,
            -7409632266208796763,
            "minecraft:warped_forest",
        ),
        (
            1234567,
            -1,
            -1,
            928895832401179429,
            "minecraft:basalt_deltas",
        ),
    ];
    let biomes = registry::synced_registry("minecraft:worldgen/biome").unwrap();
    let source = MultiNoiseBiomeSource::from_preset("minecraft:nether").unwrap();
    for (seed, chunk_x, chunk_z, expected_hash, centre) in cases {
        let settings = DensityCompiler::new(seed)
            .compile_settings(SETTINGS)
            .unwrap();
        let mut chunk = Chunk::empty(ChunkPos::new(chunk_x, chunk_z), nether(), plains_biome_id());
        source.fill_chunk(settings.router(), &mut chunk);

        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for section in chunk.sections() {
            for y in 0..4 {
                for z in 0..4 {
                    for x in 0..4 {
                        let id = section.biomes().get(ContainerKind::Biomes.index(x, y, z));
                        for byte in biomes.entry(id).unwrap().bytes() {
                            hash ^= u64::from(byte);
                            hash = hash.wrapping_mul(0x100_0000_01b3);
                        }
                        hash ^= 0xff;
                        hash = hash.wrapping_mul(0x100_0000_01b3);
                    }
                }
            }
        }
        // The centre column at y = 64 (quart 2, 16, 2).
        let section = &chunk.sections()[4];
        assert_eq!(
            section.biomes().get(ContainerKind::Biomes.index(2, 0, 2)),
            biome_id(centre).unwrap(),
            "seed {seed}, chunk {chunk_x},{chunk_z}: centre biome"
        );
        assert_eq!(
            hash.cast_signed(),
            expected_hash,
            "seed {seed}, chunk {chunk_x},{chunk_z}"
        );
    }
}

/// One noise-and-surface chunk from the official jar: (seed, label, chunk x, chunk z, block
/// hash, counts of the ten counted blocks).
type Surfaced = (i64, &'static str, i32, i32, i64, [usize; 10]);

#[test]
fn nether_surface_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases: [Surfaced; 14] = [
        (
            0,
            "nether_wastes",
            0,
            0,
            -7946747681873111952,
            [26507, 0, 0, 0, 0, 0, 0, 1536, 0, 0],
        ),
        (
            0,
            "soul_sand_valley",
            -4,
            4,
            -7511317346884398472,
            [18134, 1673, 3746, 0, 0, 0, 0, 1510, 0, 2051],
        ),
        (
            0,
            "crimson_forest",
            1,
            2,
            8903637313226373266,
            [24668, 0, 0, 0, 0, 269, 0, 1531, 0, 0],
        ),
        (
            0,
            "warped_forest",
            15,
            15,
            8625665215527100172,
            [14351, 123, 0, 0, 0, 0, 392, 1533, 0, 266],
        ),
        (
            0,
            "basalt_deltas",
            -8,
            -8,
            -7568356763890675358,
            [11986, 0, 0, 2907, 848, 0, 0, 1529, 0, 1182],
        ),
        (
            0,
            "origin",
            0,
            0,
            -7946747681873111952,
            [26507, 0, 0, 0, 0, 0, 0, 1536, 0, 0],
        ),
        (
            0,
            "far",
            -37,
            81,
            8902696224415137992,
            [21058, 0, 0, 0, 0, 0, 0, 1541, 0, 7],
        ),
        (
            1234567,
            "nether_wastes",
            0,
            0,
            -6309498538659120265,
            [13442, 0, 0, 0, 0, 0, 0, 1525, 0, 2228],
        ),
        (
            1234567,
            "soul_sand_valley",
            3,
            4,
            -2170895290378200596,
            [24263, 1165, 1348, 0, 0, 0, 0, 1522, 0, 426],
        ),
        (
            1234567,
            "crimson_forest",
            -11,
            -13,
            6905189026968740861,
            [14409, 0, 0, 0, 0, 354, 0, 1534, 0, 2197],
        ),
        (
            1234567,
            "warped_forest",
            21,
            -8,
            -4256724296475825138,
            [22543, 0, 0, 802, 437, 0, 231, 1524, 0, 0],
        ),
        (
            1234567,
            "basalt_deltas",
            -1,
            -1,
            -7119729323470414842,
            [8645, 0, 0, 2334, 1404, 0, 0, 1547, 7, 1615],
        ),
        (
            1234567,
            "origin",
            0,
            0,
            -6309498538659120265,
            [13442, 0, 0, 0, 0, 0, 0, 1525, 0, 2228],
        ),
        (
            1234567,
            "far",
            -37,
            81,
            -7463666381192673797,
            [20546, 0, 0, 2287, 70, 0, 0, 1533, 0, 2105],
        ),
    ];
    let counted = [
        "minecraft:netherrack",
        "minecraft:soul_sand",
        "minecraft:soul_soil",
        "minecraft:basalt",
        "minecraft:blackstone",
        "minecraft:crimson_nylium",
        "minecraft:warped_nylium",
        "minecraft:bedrock",
        "minecraft:gravel",
        "minecraft:lava",
    ];
    let source = MultiNoiseBiomeSource::from_preset("minecraft:nether").unwrap();
    for (seed, label, chunk_x, chunk_z, expected_hash, expected_counts) in cases {
        // The oracle samples the final density block by block through one noise chunk with
        // the aquifer-less fluid picker, then builds the surface with that noise chunk.
        let generator = NoiseGenerator::new(seed, SETTINGS).unwrap();
        let settings = generator.settings();
        let pos = ChunkPos::new(chunk_x, chunk_z);
        let volume = settings
            .chunk_volume(pos, nether().min_y, nether().height)
            .unwrap();
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        let mut chunk = generator.fill_per_block(&noise, pos, nether());
        source.fill_chunk(settings.router(), &mut chunk);
        let surface = SurfaceGenerator::new(seed, SETTINGS, settings).unwrap();
        surface.apply_with(&mut chunk, &noise);

        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut counts = [0usize; 10];
        for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
            for z in 0..16 {
                for x in 0..16 {
                    let state = chunk.block(x, y, z);
                    hash ^= u64::from(oracle_state(state).cast_unsigned());
                    hash = hash.wrapping_mul(0x100_0000_01b3);
                    let name = blocks::block_of_state(state).unwrap().name;
                    if let Some(index) = counted.iter().position(|value| *value == name) {
                        counts[index] += 1;
                    }
                }
            }
        }
        assert_eq!(
            counts, expected_counts,
            "seed {seed}, {label} chunk {chunk_x},{chunk_z}: block counts"
        );
        assert_eq!(
            hash.cast_signed(),
            expected_hash,
            "seed {seed}, {label} chunk {chunk_x},{chunk_z}"
        );
    }
}

#[test]
fn nether_terrain_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    // The terrain status (noise, lava sea, surface and `nether_cave` carvers) of the centre of
    // every decoration case and of two whole 5×5 windows (basalt deltas for seed 0, soul sand
    // valley for seed 1234567): (seed, chunk x, chunk z, block hash).
    let cases: [(i64, i32, i32, i64); 75] = [
        (0, 0, 0, 3146646105244625350),
        (0, -5, 4, -6518259464028654673),
        (0, 2, 3, 6274958308102456360),
        (0, 16, 16, -5667092041115233414),
        (0, -11, -11, -2684317508958177277),
        (0, -10, -11, 2402665470098727663),
        (0, -9, -11, 8578603075148187882),
        (0, -8, -11, 3211725830633071202),
        (0, -7, -11, 3907630049090025698),
        (0, -11, -10, -7046194536934265459),
        (0, -10, -10, 6768642061914253249),
        (0, -9, -10, 2680730243202159189),
        (0, -8, -10, 610976868960059301),
        (0, -7, -10, 5496015599539893249),
        (0, -11, -9, -5047318112142445604),
        (0, -10, -9, -6310942581941192220),
        (0, -9, -9, -7353158206917501135),
        (0, -8, -9, -2357855536422766865),
        (0, -7, -9, 6121372160352075345),
        (0, -11, -8, -300161064203380988),
        (0, -10, -8, -5652721268638681089),
        (0, -9, -8, -484928626917137400),
        (0, -8, -8, -7568356763890675358),
        (0, -7, -8, 6921821973942019683),
        (0, -11, -7, -7160940520782878543),
        (0, -10, -7, 7668247334989487634),
        (0, -9, -7, -4448527058055740033),
        (0, -8, -7, -2484510123781740286),
        (0, -7, -7, -5889420770065412729),
        (0, 1, 1, -5701279260484417190),
        (0, -5, 3, -2393131720038065523),
        (0, 12, -9, 4239765542606589422),
        (0, 30, 40, -8859628280685020256),
        (0, -50, -20, 9160146735254610338),
        (0, 100, 100, -5003284318591802166),
        (0, -200, 150, -2218012941761484899),
        (0, 64, -64, -1633160324709392172),
        (1234567, -1, 1, -2695419498964249218),
        (1234567, 2, 3, 3851102241052591692),
        (1234567, 3, 3, -92478299837143078),
        (1234567, 4, 3, 3558925270992303987),
        (1234567, 5, 3, -871829518480349157),
        (1234567, 6, 3, -7536708659174063261),
        (1234567, 2, 4, 6982714680031445509),
        (1234567, 3, 4, 7026058554977453536),
        (1234567, 4, 4, -4778126664197115440),
        (1234567, 5, 4, -1102827789067822961),
        (1234567, 6, 4, -5765010324174025109),
        (1234567, 2, 5, -4439145681694423098),
        (1234567, 3, 5, 4021065745097965115),
        (1234567, 4, 5, -966788997941815712),
        (1234567, 5, 5, 1514665688468754088),
        (1234567, 6, 5, 3397159082086122536),
        (1234567, 2, 6, 2181406352745419739),
        (1234567, 3, 6, -2813471161976335309),
        (1234567, 4, 6, -5371386500206367545),
        (1234567, 5, 6, -84599046499582376),
        (1234567, 6, 6, 3041047796277061628),
        (1234567, 2, 7, 3385784954854356647),
        (1234567, 3, 7, -1787761261491782719),
        (1234567, 4, 7, 3772998643301307944),
        (1234567, 5, 7, -307900326554274699),
        (1234567, 6, 7, 6970076064838373009),
        (1234567, -10, -14, -7826090526930023724),
        (1234567, 23, -10, -3550044263324650452),
        (1234567, -2, -2, 4150902860528097076),
        (1234567, 0, 0, -6706469303411285911),
        (1234567, 1, 1, 5229480306647186486),
        (1234567, -5, 3, 3333307788494441910),
        (1234567, 12, -9, 4128252695369610359),
        (1234567, 30, 40, 6316648170494533977),
        (1234567, -50, -20, 1108527214405298417),
        (1234567, 100, 100, -1726466304461160688),
        (1234567, -200, 150, -3621163044507015744),
        (1234567, 64, -64, -5195860151431193206),
    ];
    let mut generators = HashMap::new();
    for (seed, x, z, expected) in cases {
        let generator = generators.entry(seed).or_insert_with(|| {
            NoiseChunkGenerator::new(seed, GeneratorSpec::nether().unwrap())
                .unwrap()
                .without_features()
        });
        let chunk = generator.terrain_chunk(ChunkPos::new(x, z), nether());
        assert_eq!(
            chunk_block_hash(&chunk),
            expected,
            "seed {seed}, chunk {x},{z}"
        );
    }
}

/// One decorated centre from the official jar: (seed, chunk, block hash, the six heightmaps
/// in the oracle's order, post-processing (count, hash), (fluid ticks, block ticks)).
type Decorated = (i64, (i32, i32), i64, [i64; 6], (usize, i64), (usize, usize));

/// Every decoration case of the oracle (both seeds, duplicates dropped). Structures are off,
/// so no block entities.
const DECORATED: &[Decorated] = &[
    (
        0,
        (0, 0),
        -6181439542630561495,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (11, 0),
    ),
    (
        0,
        (-5, 4),
        4493310961960568905,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (13, 0),
    ),
    (
        0,
        (2, 3),
        -787875130370973951,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (9, 0),
    ),
    (
        0,
        (16, 16),
        2227134417784395220,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (15, 0),
    ),
    (
        0,
        (-9, -9),
        -5069651422996567634,
        [
            -8171342390212446427,
            6909816289210124939,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (63, -7307281748011460655),
        (0, 0),
    ),
    (
        0,
        (1, 1),
        -2115928670745125802,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (14, 6249715763684603612),
        (11, 0),
    ),
    (
        0,
        (-5, 3),
        3051469584150123578,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (4, 0),
    ),
    (
        0,
        (12, -9),
        -2407975251255057638,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (4, 0),
    ),
    (
        0,
        (30, 40),
        -4795267508998222267,
        [
            -8171342390212446427,
            9129973568172073413,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (4, -603572298122296795),
        (2, 0),
    ),
    (
        0,
        (-50, -20),
        -7849909273946505218,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (14, 0),
    ),
    (
        0,
        (100, 100),
        -49092864143731116,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (8, 0),
    ),
    (
        0,
        (-200, 150),
        5308012131823812157,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (79, -1544143863058739483),
        (7, 0),
    ),
    (
        0,
        (64, -64),
        -505766661972437504,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (34, 4750844597683609098),
        (0, 0),
    ),
    (
        1234567,
        (-1, 1),
        1648465134795475813,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (10, -6630216926928026298),
        (10, 0),
    ),
    (
        1234567,
        (4, 5),
        308988548940099315,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (5, 0),
    ),
    (
        1234567,
        (-10, -14),
        2854895973996047673,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (10, 0),
    ),
    (
        1234567,
        (23, -10),
        769841097801862959,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (10, 0),
    ),
    (
        1234567,
        (-2, -2),
        6485361227893577534,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (108, -8013334038119420756),
        (1, 0),
    ),
    (
        1234567,
        (0, 0),
        8946476350613979103,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (5, 0),
    ),
    (
        1234567,
        (1, 1),
        -2069219776027917843,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (5, -8587902948325443552),
        (7, 0),
    ),
    (
        1234567,
        (-5, 3),
        -1230765567801493035,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (12, 0),
    ),
    (
        1234567,
        (12, -9),
        -5079502814221495988,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (43, 8637902739515033839),
        (0, 0),
    ),
    (
        1234567,
        (30, 40),
        7339848009458874206,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (2, 0),
    ),
    (
        1234567,
        (-50, -20),
        1499547359222812826,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (4, 0),
    ),
    (
        1234567,
        (100, 100),
        7380560586404587980,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (7, 0),
    ),
    (
        1234567,
        (-200, 150),
        -5045346347044410131,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (10, 0),
    ),
    (
        1234567,
        (64, -64),
        4053762115143593949,
        [
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
            -8171342390212446427,
        ],
        (0, -3750763034362895579),
        (9, 0),
    ),
];

#[test]
fn nether_decorated_chunks_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut generators = HashMap::new();
    let mut failures = Vec::new();
    for &(seed, chunk, blocks, heights, post, ticks) in DECORATED {
        let generator = generators.entry(seed).or_insert_with(|| {
            NoiseChunkGenerator::new(seed, GeneratorSpec::nether().unwrap()).unwrap()
        });
        let center = ChunkPos::new(chunk.0, chunk.1);
        let chunks = generator.decorate_around(center, nether(), None, "", None);
        let proto = chunks.get(&center).unwrap();
        let label = format!("seed {seed} chunk {chunk:?}");
        let blocks_hash = chunk_block_hash(&proto.chunk);
        let heightmaps = [
            HeightmapKind::WorldSurfaceWg,
            HeightmapKind::WorldSurface,
            HeightmapKind::OceanFloorWg,
            HeightmapKind::OceanFloor,
            HeightmapKind::MotionBlocking,
            HeightmapKind::MotionBlockingNoLeaves,
        ]
        .map(|kind| heightmap_hash(&proto.chunk, kind));
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let mut count = 0;
        for (section, list) in proto.chunk.post_processing().sections().iter().enumerate() {
            for packed in list {
                hash = mix(
                    mix(hash, i32::try_from(section).unwrap()),
                    i32::from(packed.cast_signed()),
                );
                count += 1;
            }
        }
        let actual = (
            blocks_hash,
            heightmaps,
            (count, hash.cast_signed()),
            (proto.fluid_ticks.len(), proto.block_ticks.len()),
            proto.chunk.block_entities().live().len(),
        );
        let expected = (blocks, heights, post, ticks, 0);
        if actual != expected {
            failures.push(format!("{label}: {actual:?} != {expected:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
