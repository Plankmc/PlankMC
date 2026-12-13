//! Decorated chunks with structures on against the official 26.3 server (M12 layer 7).
//!
//! Each case builds the 5×5 terrain around a structure's start chunk (with the real
//! beardifier), decorates the inner 3×3 with structure placement, and compares with the
//! official jar's result for the same seed: every structure's accepted writes and write hash
//! per decorated chunk, the centre's block hash and six heightmaps, its post-processing
//! marks and tick counts, and the hash of its `structures` compound. The cases cover a desert
//! pyramid, a jungle temple, a stronghold, an ocean monument and a mineshaft.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::HashSet;

use plank_data::dimension::dimension_type;
use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_world::HeightmapKind;
use plank_worldgen::feature::level::{Trace, mix};
use plank_worldgen::pipeline::{OverworldGenerator, chunk_block_hash, heightmap_hash};
use plank_worldgen::structure::nbt::canonical_hash;

/// One official-jar result. `writes` holds `(chunk x, chunk z, structure, writes, hash)` per
/// structure that wrote blocks, in decoration order; `blocks` and `heights` are the centre's
/// block hash and heightmaps (the oracle's order); `post` is (count, hash, fluid ticks, block
/// ticks); `structures` is the hash of the centre's `structures` compound.
struct Expected {
    seed: i64,
    chunk: (i32, i32),
    writes: &'static [(i32, i32, &'static str, u32, i64)],
    blocks: i64,
    heights: [i64; 6],
    post: (usize, i64, usize, usize),
    structures: i64,
}

fn check(expected: &Expected) {
    let generator = OverworldGenerator::new(expected.seed)
        .unwrap()
        .with_structures(true);
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let center = ChunkPos::new(expected.chunk.0, expected.chunk.1);
    let label = format!("seed {} chunk {:?}", expected.seed, expected.chunk);
    let mut trace = Trace::default();
    let chunks = generator.decorate_around(center, dimension, Some(&mut trace), "", None);

    let structure_ids: HashSet<&str> = generator
        .structure_registry()
        .structures()
        .iter()
        .map(|structure| structure.id.as_str())
        .collect();
    let writes: Vec<(i32, i32, &str, u32, i64)> = trace
        .entries
        .iter()
        .filter(|(_, id, writes, _)| *writes > 0 && structure_ids.contains(id.as_str()))
        .map(|(entry, id, writes, hash)| {
            let mut parts = entry.split_whitespace();
            let x = parts.next().unwrap().parse().unwrap();
            let z = parts.next().unwrap().parse().unwrap();
            (x, z, id.as_str(), *writes, *hash)
        })
        .collect();
    assert_eq!(writes, expected.writes, "{label}: structure writes");

    let proto = chunks.get(&center).unwrap();
    let chunk = &proto.chunk;
    assert_eq!(chunk_block_hash(chunk), expected.blocks, "{label}: blocks");
    let heights = [
        HeightmapKind::WorldSurfaceWg,
        HeightmapKind::WorldSurface,
        HeightmapKind::OceanFloorWg,
        HeightmapKind::OceanFloor,
        HeightmapKind::MotionBlocking,
        HeightmapKind::MotionBlockingNoLeaves,
    ]
    .map(|kind| heightmap_hash(chunk, kind));
    assert_eq!(heights, expected.heights, "{label}: heightmaps");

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
    assert_eq!(
        (
            count,
            post.cast_signed(),
            proto.fluid_ticks.len(),
            proto.block_ticks.len()
        ),
        expected.post,
        "{label}: post-processing and ticks"
    );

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
    assert_eq!(
        canonical_hash(&Tag::Compound(structures)).cast_signed(),
        expected.structures,
        "{label}: structures compound"
    );
}

#[test]
fn desert_pyramid_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (0, -188),
        writes: &[
            (
                0,
                -188,
                "minecraft:desert_pyramid",
                4291,
                8_593_728_565_134_869_740,
            ),
            (
                1,
                -188,
                "minecraft:desert_pyramid",
                921,
                -8_036_840_869_596_271_628,
            ),
            (
                0,
                -187,
                "minecraft:desert_pyramid",
                1274,
                8_686_698_660_389_025_044,
            ),
            (
                1,
                -187,
                "minecraft:desert_pyramid",
                496,
                -3_089_158_997_972_590_131,
            ),
        ],
        blocks: 2_024_012_869_394_919_758,
        heights: [
            -9_031_979_010_348_065_039,
            1_436_977_870_693_923_785,
            -9_031_979_010_348_065_039,
            5_940_782_651_014_102_626,
            5_940_782_651_014_102_626,
            5_940_782_651_014_102_626,
        ],
        post: (18, 6_184_309_136_581_076_000, 0, 0),
        structures: 2_379_497_096_285_676_910,
    });
}

#[test]
fn jungle_temple_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (8, 69),
        writes: &[(
            8,
            69,
            "minecraft:jungle_pyramid",
            2302,
            -3_909_233_481_241_922_388,
        )],
        blocks: 2_522_865_205_680_276_010,
        heights: [
            6_988_831_782_492_848_686,
            2_582_233_046_073_800_497,
            6_988_831_782_492_848_686,
            -8_912_282_591_500_079_627,
            -8_912_282_591_500_079_627,
            -2_177_075_926_999_861_649,
        ],
        post: (15, -6_804_417_300_985_121_622, 0, 179),
        structures: -5_539_166_878_471_751_473,
    });
}

#[test]
fn stronghold_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (-87, 71),
        writes: &[
            (
                -88,
                70,
                "minecraft:stronghold",
                3234,
                -9_171_149_206_492_586_714,
            ),
            (
                -87,
                70,
                "minecraft:stronghold",
                1108,
                7_362_163_192_909_817_414,
            ),
            (
                -86,
                70,
                "minecraft:stronghold",
                697,
                -5_353_057_750_738_981_099,
            ),
            (
                -88,
                71,
                "minecraft:stronghold",
                3260,
                7_220_111_697_523_243_685,
            ),
            (
                -87,
                71,
                "minecraft:stronghold",
                2074,
                -2_577_153_212_145_398_661,
            ),
            (
                -88,
                72,
                "minecraft:stronghold",
                1792,
                -2_518_197_634_983_254_214,
            ),
            (
                -87,
                72,
                "minecraft:stronghold",
                1121,
                5_221_134_909_318_306_812,
            ),
        ],
        blocks: -3_757_149_220_623_839_851,
        heights: [
            -3_630_614_666_990_008_875,
            8_873_914_197_670_918_161,
            6_027_553_796_989_376_748,
            -3_469_877_328_180_831_479,
            -3_469_877_328_180_831_479,
            -5_655_344_799_643_551_628,
        ],
        post: (118, 5_302_347_540_488_824_067, 1, 370),
        structures: -3_119_549_976_799_789_133,
    });
}

#[test]
fn ocean_monument_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 1_234_567,
        chunk: (-21, 13),
        writes: &[
            (
                -22,
                12,
                "minecraft:monument",
                4108,
                5_455_832_713_927_165_299,
            ),
            (
                -21,
                12,
                "minecraft:monument",
                3161,
                -8_699_652_304_993_069_929,
            ),
            (
                -20,
                12,
                "minecraft:monument",
                1401,
                -3_867_428_639_523_187_294,
            ),
            (
                -22,
                13,
                "minecraft:monument",
                3796,
                1_241_923_332_058_621_098,
            ),
            (
                -21,
                13,
                "minecraft:monument",
                3289,
                -7_717_214_389_702_672_619,
            ),
            (
                -20,
                13,
                "minecraft:monument",
                2032,
                4_558_816_749_056_950_938,
            ),
            (
                -22,
                14,
                "minecraft:monument",
                2806,
                -1_208_300_621_260_059_793,
            ),
            (
                -21,
                14,
                "minecraft:monument",
                3238,
                8_110_543_338_485_552_660,
            ),
            (
                -20,
                14,
                "minecraft:monument",
                2975,
                -7_432_829_283_034_411_220,
            ),
        ],
        blocks: 485_497_068_458_060_310,
        heights: [
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
            -8_542_364_899_625_151_248,
            -2_697_547_096_585_899_813,
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
        ],
        post: (81, 227_509_289_300_576_583, 1361, 0),
        structures: -5_414_063_130_682_765_386,
    });
}

#[test]
fn mineshaft_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 1_234_567,
        chunk: (-4, 1),
        writes: &[
            (
                -5,
                0,
                "minecraft:mineshaft",
                453,
                -4_253_621_972_959_727_320,
            ),
            (-4, 0, "minecraft:mineshaft", 427, 3_387_622_838_002_296_118),
            (-3, 0, "minecraft:mineshaft", 595, 2_944_993_360_873_172_754),
            (
                -5,
                1,
                "minecraft:mineshaft",
                716,
                -3_381_207_051_275_044_878,
            ),
            (
                -4,
                1,
                "minecraft:mineshaft",
                1183,
                4_913_533_495_936_928_145,
            ),
            (-3, 1, "minecraft:mineshaft", 946, 1_837_651_920_859_903_933),
            (
                -5,
                2,
                "minecraft:mineshaft",
                613,
                -4_136_909_982_146_081_397,
            ),
            (
                -4,
                2,
                "minecraft:mineshaft",
                977,
                -4_792_287_119_724_724_197,
            ),
            (-3, 2, "minecraft:mineshaft", 969, 6_164_411_102_158_499_901),
        ],
        blocks: 2_410_026_852_097_009_824,
        heights: [
            8_167_187_548_152_626_124,
            8_167_187_548_152_626_124,
            -9_084_820_447_214_148_513,
            -9_084_820_447_214_148_513,
            8_167_187_548_152_626_124,
            8_167_187_548_152_626_124,
        ],
        post: (56, -2_495_696_281_957_017_554, 0, 0),
        structures: -5_434_459_917_786_280_176,
    });
}
