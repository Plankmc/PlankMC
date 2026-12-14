//! Whole decorated chunks with every generation step on, against the official 26.3 server
//! (M12 parity sweep): nether chunks around fortresses, bastions, fossils and ruined portals,
//! end chunks around cities and the spikes of the exit podium area, and amplified,
//! `large_biomes` and `single_biome_surface` chunks holding structures.
//!
//! Each case builds the 5×5 terrain around the centre (with the real beardifier), decorates
//! the inner 3×3 with structure placement, and compares the centre with the oracle's
//! (`structure-blocks-<level>-<seed>.txt`, or `decoration-end-<seed>.txt` for the spikes): its
//! block hash and six heightmaps, post-processing marks and tick counts, block entity count,
//! `structures` compound hash and entity count. Entity details are not compared: structure
//! mob details are M11's, and some vanilla entities draw from unseeded randoms (shulker
//! yaws). Block entity contents are not compared either: proto chunks keep template block
//! entity tags as loaded, which vanilla prints unnormalised.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_world::HeightmapKind;
use plank_worldgen::biome::BiomeSource;
use plank_worldgen::feature::level::mix;
use plank_worldgen::pipeline::{
    GeneratorSpec, NoiseChunkGenerator, chunk_block_hash, heightmap_hash,
};
use plank_worldgen::structure::nbt::canonical_hash;

/// The level a case is generated in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Nether,
    End,
    Amplified,
    LargeBiomes,
    SingleBiome,
}

impl Level {
    fn spec(self) -> GeneratorSpec {
        let overworld = || BiomeSource::multi_noise("minecraft:overworld").unwrap();
        match self {
            Self::Nether => GeneratorSpec::nether().unwrap(),
            Self::End => GeneratorSpec::end().unwrap(),
            Self::Amplified => {
                GeneratorSpec::new("minecraft:amplified", overworld(), "minecraft:overworld")
                    .unwrap()
            }
            Self::LargeBiomes => {
                GeneratorSpec::new("minecraft:large_biomes", overworld(), "minecraft:overworld")
                    .unwrap()
            }
            Self::SingleBiome => GeneratorSpec::new(
                "minecraft:overworld",
                BiomeSource::fixed("minecraft:plains").unwrap(),
                "minecraft:overworld",
            )
            .unwrap(),
        }
    }
}

/// One decorated centre from the official jar: block hash, the six heightmaps (the oracle's
/// order), post-processing (count, hash, fluid ticks, block ticks), the number of block
/// entities, the `structures` compound hash (`K`) and the number of saved entities (`N`);
/// the spike case comes from a structures-off golden and has neither.
struct Case {
    what: &'static str,
    level: Level,
    seed: i64,
    chunk: (i32, i32),
    blocks: i64,
    heights: [i64; 6],
    post: (usize, i64, usize, usize),
    block_entities: usize,
    structures: Option<i64>,
    entities: Option<usize>,
}

const CASES: &[Case] = &[
    Case {
        what: "bastion units",
        level: Level::Nether,
        seed: 0,
        chunk: (-38, -16),
        blocks: 8_611_769_359_199_728_035,
        heights: [
            -8_171_342_390_212_446_427,
            -6_345_479_743_605_948_363,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
        ],
        post: (2, -5_316_181_760_600_095_871, 8, 0),
        block_entities: 0,
        structures: Some(6_603_654_245_693_060_867),
        entities: Some(2),
    },
    Case {
        what: "fortress",
        level: Level::Nether,
        seed: 0,
        chunk: (15, 2),
        blocks: -5_616_161_083_725_275_715,
        heights: [
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
        ],
        post: (8, 4_151_236_775_494_788_757, 2, 0),
        block_entities: 0,
        structures: Some(-4_393_512_710_541_890_802),
        entities: Some(0),
    },
    Case {
        what: "nether fossil",
        level: Level::Nether,
        seed: 0,
        chunk: (-4, 4),
        blocks: -3_707_329_105_442_197_592,
        heights: [
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
        ],
        post: (0, -3_750_763_034_362_895_579, 5, 0),
        block_entities: 0,
        structures: Some(-8_434_219_312_801_476_901),
        entities: Some(0),
    },
    Case {
        what: "nether ruined portal",
        level: Level::Nether,
        seed: 0,
        chunk: (20, 9),
        blocks: -5_674_478_679_241_259_162,
        heights: [
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
        ],
        post: (2, 4_394_903_570_367_602_720, 3, 0),
        block_entities: 1,
        structures: Some(4_374_735_167_631_767_970),
        entities: Some(0),
    },
    Case {
        what: "bastion hoglin stable",
        level: Level::Nether,
        seed: 1_234_567,
        chunk: (17, -93),
        blocks: -7_330_078_663_682_779_220,
        heights: [
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
        ],
        post: (0, -3_750_763_034_362_895_579, 3, 0),
        block_entities: 0,
        structures: Some(-6_622_377_869_493_498_146),
        entities: Some(0),
    },
    Case {
        what: "bastion treasure",
        level: Level::Nether,
        seed: 1_234_567,
        chunk: (-10, -53),
        blocks: 5_420_612_619_446_473_481,
        heights: [
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
        ],
        post: (0, -3_750_763_034_362_895_579, 3, 0),
        block_entities: 0,
        structures: Some(-1_187_457_811_313_079_430),
        entities: Some(0),
    },
    Case {
        what: "bastion bridge",
        level: Level::Nether,
        seed: 1_234_567,
        chunk: (-39, 4),
        blocks: 5_601_155_149_349_334_848,
        heights: [
            -8_171_342_390_212_446_427,
            3_448_976_280_334_245_807,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
            -8_171_342_390_212_446_427,
        ],
        post: (14, -5_842_258_434_883_229_414, 3, 0),
        block_entities: 0,
        structures: Some(666_751_558_398_790_263),
        entities: Some(0),
    },
    Case {
        what: "end city with a ship",
        level: Level::End,
        seed: 0,
        chunk: (26, -120),
        blocks: 8_427_520_272_025_612_777,
        heights: [
            -7_358_103_508_685_298_176,
            2_335_067_125_747_951_969,
            -7_358_103_508_685_298_176,
            5_036_918_033_489_294_705,
            5_036_918_033_489_294_705,
            5_036_918_033_489_294_705,
        ],
        post: (0, -3_750_763_034_362_895_579, 0, 0),
        block_entities: 6,
        structures: Some(-5_021_757_875_618_196_098),
        entities: Some(1),
    },
    Case {
        what: "end city without a ship",
        level: Level::End,
        seed: 1_234_567,
        chunk: (-56, -38),
        blocks: -3_810_286_070_672_004_474,
        heights: [
            -6_207_641_813_746_206_033,
            -9_077_312_465_909_288_553,
            -6_207_641_813_746_206_033,
            -9_077_312_465_909_288_553,
            -9_077_312_465_909_288_553,
            -9_077_312_465_909_288_553,
        ],
        post: (0, -3_750_763_034_362_895_579, 0, 0),
        block_entities: 1,
        structures: Some(4_456_768_618_380_850_195),
        entities: Some(4),
    },
    Case {
        what: "spikes around the exit podium area",
        level: Level::End,
        seed: 0,
        chunk: (0, 0),
        blocks: 1_897_081_004_672_095_770,
        heights: [
            2_761_102_715_923_891_072,
            2_761_102_715_923_891_072,
            2_761_102_715_923_891_072,
            2_761_102_715_923_891_072,
            2_761_102_715_923_891_072,
            2_761_102_715_923_891_072,
        ],
        post: (0, -3_750_763_034_362_895_579, 0, 0),
        block_entities: 0,
        structures: None,
        entities: None,
    },
    Case {
        what: "savanna village",
        level: Level::Amplified,
        seed: 0,
        chunk: (38, 45),
        blocks: -5_593_116_305_164_814_767,
        heights: [
            5_257_870_225_343_428_067,
            -8_825_336_852_467_185_314,
            5_257_870_225_343_428_067,
            1_379_307_914_726_295_713,
            4_534_097_459_487_967_622,
            -6_050_055_323_122_946_890,
        ],
        post: (1, 590_206_879_774_546_715, 0, 13),
        block_entities: 0,
        structures: Some(-5_238_921_930_469_741_262),
        entities: Some(0),
    },
    Case {
        what: "ocean ruined portal (bubble column ticks)",
        level: Level::Amplified,
        seed: 0,
        chunk: (-17, -24),
        blocks: 4_068_338_292_200_616_881,
        heights: [
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
            -1_413_767_975_346_131_934,
            -3_243_535_275_636_376_500,
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
        ],
        post: (391, -1_041_401_792_909_728_986, 115, 21),
        block_entities: 1,
        structures: Some(-6_497_131_356_721_977_755),
        entities: Some(0),
    },
    Case {
        what: "trail ruins",
        level: Level::Amplified,
        seed: 0,
        chunk: (38, -27),
        blocks: -7_873_080_421_760_527_158,
        heights: [
            4_036_443_080_563_589_157,
            -5_822_002_320_335_281_464,
            2_847_966_713_517_875_566,
            214_777_876_166_235_125,
            -5_822_002_320_335_281_464,
            -5_822_002_320_335_281_464,
        ],
        post: (335, 7_747_858_870_112_412_399, 1, 0),
        block_entities: 17,
        structures: Some(-7_512_087_944_807_785_902),
        entities: Some(0),
    },
    Case {
        what: "ancient city",
        level: Level::Amplified,
        seed: 1_234_567,
        chunk: (39, 53),
        blocks: 5_307_903_569_863_242_855,
        heights: [
            -1_530_321_478_008_899_763,
            8_100_048_071_626_297_926,
            -1_530_321_478_008_899_763,
            -1_530_321_478_008_899_763,
            -1_530_321_478_008_899_763,
            -1_530_321_478_008_899_763,
        ],
        post: (614, -7_264_869_233_919_374_239, 0, 0),
        block_entities: 7,
        structures: Some(-2_119_213_343_489_423_048),
        entities: Some(0),
    },
    Case {
        what: "shipwreck (kelp and seagrass ticks)",
        level: Level::Amplified,
        seed: 1_234_567,
        chunk: (-12, 13),
        blocks: -1_199_243_778_422_707_669,
        heights: [
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
            -122_262_833_359_865_062,
            -4_477_128_136_787_748_863,
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
        ],
        post: (228, -19_506_227_794_241_399, 59, 0),
        block_entities: 0,
        structures: Some(6_264_103_534_944_793_604),
        entities: Some(0),
    },
    Case {
        what: "ocean monument",
        level: Level::LargeBiomes,
        seed: 0,
        chunk: (21, 18),
        blocks: -3_274_195_826_813_961_893,
        heights: [
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
            8_567_862_508_564_741_568,
            321_674_329_756_088_421,
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
        ],
        post: (180, -857_249_991_032_348_109, 7, 0),
        block_entities: 0,
        structures: Some(-2_492_036_154_194_733_345),
        entities: Some(0),
    },
    Case {
        what: "desert pyramid",
        level: Level::LargeBiomes,
        seed: 1_234_567,
        chunk: (10, -50),
        blocks: -4_986_636_968_662_589_967,
        heights: [
            1_975_860_542_934_108_430,
            -7_392_276_571_605_887_974,
            2_485_953_929_984_312_683,
            6_544_806_029_857_150_116,
            6_544_806_029_857_150_116,
            6_544_806_029_857_150_116,
        ],
        post: (52, 958_173_011_380_622_871, 0, 0),
        block_entities: 8,
        structures: Some(7_659_644_231_339_151_927),
        entities: Some(0),
    },
    Case {
        what: "jungle pyramid",
        level: Level::LargeBiomes,
        seed: 1_234_567,
        chunk: (-21, 53),
        blocks: 7_628_895_406_436_737_553,
        heights: [
            -2_031_177_415_396_073_520,
            7_348_153_030_364_905_803,
            -2_031_177_415_396_073_520,
            -2_790_389_852_058_523_157,
            -2_790_389_852_058_523_157,
            -2_699_628_300_163_071_028,
        ],
        post: (17, -4_455_801_547_338_119_292, 0, 142),
        block_entities: 4,
        structures: Some(5_468_040_066_920_842_561),
        entities: Some(0),
    },
    Case {
        what: "plains village",
        level: Level::SingleBiome,
        seed: 0,
        chunk: (15, 2),
        blocks: 1_164_640_025_066_863_388,
        heights: [
            3_601_285_804_828_787_799,
            -3_394_925_908_514_955_372,
            9_184_440_477_808_186_824,
            -8_670_206_682_596_660_345,
            3_842_532_737_139_585_014,
            3_842_532_737_139_585_014,
        ],
        post: (14, 5_523_399_923_191_825_021, 0, 0),
        block_entities: 0,
        structures: Some(-5_909_104_101_845_913_901),
        entities: Some(1),
    },
    Case {
        what: "pillager outpost",
        level: Level::SingleBiome,
        seed: 1_234_567,
        chunk: (-30, 13),
        blocks: 6_976_157_657_175_952_047,
        heights: [
            4_036_443_080_563_589_157,
            -3_067_608_594_140_977_533,
            -2_059_914_805_121_485_980,
            6_165_234_137_171_176_220,
            6_067_650_095_058_121_189,
            6_067_650_095_058_121_189,
        ],
        post: (49, -7_588_171_204_595_928_281, 0, 0),
        block_entities: 0,
        structures: Some(2_782_623_535_353_912_736),
        entities: Some(1),
    },
];

fn check(case: &Case) -> Option<String> {
    let generator = NoiseChunkGenerator::new(case.seed, case.level.spec())
        .unwrap()
        .with_structures(true);
    let center = ChunkPos::new(case.chunk.0, case.chunk.1);
    let chunks = generator.decorate_around(center, generator.dimension(), None, "", None);
    let proto = chunks.get(&center).unwrap();
    let chunk = &proto.chunk;
    let heights = [
        HeightmapKind::WorldSurfaceWg,
        HeightmapKind::WorldSurface,
        HeightmapKind::OceanFloorWg,
        HeightmapKind::OceanFloor,
        HeightmapKind::MotionBlocking,
        HeightmapKind::MotionBlockingNoLeaves,
    ]
    .map(|kind| heightmap_hash(chunk, kind));
    let mut post = 0xcbf2_9ce4_8422_2325u64;
    let mut count = 0;
    for (section, list) in chunk.post_processing().sections().iter().enumerate() {
        for packed in list {
            post = mix(
                mix(post, i32::try_from(section).unwrap()),
                i32::from(packed.cast_signed()),
            );
            count += 1;
        }
    }
    // The oracle sorts each reference list by packed position.
    let mut structures = generator.structures_tag(center);
    if let Some(references) = structures.compound_mut("References") {
        references.retain(|_, tag| {
            if let Tag::LongArray(values) = tag {
                values.sort_unstable();
            }
            true
        });
    }
    let actual = (
        chunk_block_hash(chunk),
        heights,
        (
            count,
            post.cast_signed(),
            proto.fluid_ticks.len(),
            proto.block_ticks.len(),
        ),
        chunk.block_entities().live().len(),
        case.structures
            .map(|_| canonical_hash(&Tag::Compound(structures)).cast_signed()),
        case.entities.map(|_| proto.entities.len()),
    );
    let expected = (
        case.blocks,
        case.heights,
        case.post,
        case.block_entities,
        case.structures,
        case.entities,
    );
    (actual != expected).then(|| {
        format!(
            "{:?} seed {} chunk {:?} ({}):\n  actual   {actual:?}\n  expected {expected:?}",
            case.level, case.seed, case.chunk, case.what
        )
    })
}

fn check_level(level: Level) {
    let failures: Vec<String> = CASES
        .iter()
        .filter(|case| case.level == level)
        .filter_map(check)
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn nether_chunks_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_level(Level::Nether);
}

#[test]
fn end_chunks_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_level(Level::End);
}

#[test]
fn amplified_chunks_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_level(Level::Amplified);
}

#[test]
fn large_biomes_chunks_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_level(Level::LargeBiomes);
}

#[test]
fn single_biome_chunks_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check_level(Level::SingleBiome);
}

/// A clamped normal offset that lands within a float rounding of an integer: the `large_biomes`
/// camp at (-13, -20) for seed 1234567 decorates its north-west neighbour with one
/// `pointed_dripstone` attempt that a double sum moved to the next block (the oracle's `T`
/// line of chunk (-14, -21)).
#[test]
fn clamped_normal_offsets_round_like_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = NoiseChunkGenerator::new(1_234_567, Level::LargeBiomes.spec())
        .unwrap()
        .with_structures(true);
    let mut trace = plank_worldgen::feature::level::Trace::default();
    let center = ChunkPos::new(-13, -20);
    let _chunks =
        generator.decorate_around(center, generator.dimension(), Some(&mut trace), "4", None);
    let dripstone: Vec<(u32, i64)> = trace
        .entries
        .iter()
        .filter(|(label, feature, _, _)| {
            label == "4 -14 -21" && feature == "minecraft:pointed_dripstone"
        })
        .map(|(_, _, writes, hash)| (*writes, *hash))
        .collect();
    assert_eq!(dripstone, [(20, 2_637_551_300_228_462_264)]);
}
