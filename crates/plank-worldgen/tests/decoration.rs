//! Complete decorated chunks against the official 26.3 server (M12 layer 6).
//!
//! Each case builds the 5×5 terrain around a chunk, decorates the inner 3×3 in the fixed order
//! the oracle uses, and compares the centre with the official jar's result for the same
//! seed: the hash of every block state, the six heightmaps, the post-processing marks, the
//! scheduled tick counts and the block entity positions. The cases cover plains, a mangrove
//! swamp, a frozen ocean, two swamps, lush caves, the deep dark and a warm ocean with coral
//! (structures disabled).

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use plank_data::dimension::dimension_type;
use plank_types::ChunkPos;
use plank_world::HeightmapKind;
use plank_worldgen::feature::level::mix;
use plank_worldgen::pipeline::{OverworldGenerator, chunk_block_hash, heightmap_hash};

/// One official-jar result: blocks, heightmaps (the oracle's order: world surface WG, world
/// surface, ocean floor WG, ocean floor, motion blocking, motion blocking no leaves),
/// post-processing (count, hash), fluid and block tick counts, block entity positions.
struct Expected {
    seed: i64,
    chunk: (i32, i32),
    blocks: i64,
    heights: [i64; 6],
    post: (usize, i64),
    ticks: (usize, usize),
    entities: &'static [(i32, i32, i32)],
}

fn check(expected: &Expected) {
    let generator = OverworldGenerator::new(expected.seed).unwrap();
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let center = ChunkPos::new(expected.chunk.0, expected.chunk.1);
    let chunks = generator.decorate_around(center, dimension, None, "", None);
    let proto = chunks.get(&center).unwrap();
    let chunk = &proto.chunk;
    let label = format!("seed {} chunk {:?}", expected.seed, expected.chunk);

    let mut names = BTreeSet::new();
    let mut unmapped = BTreeSet::new();
    for y in chunk.min_y()..chunk.min_y() + i32::try_from(chunk.height()).unwrap() {
        for z in 0..16 {
            for x in 0..16 {
                let state = chunk.block(x, y, z);
                let Some(block) = plank_data::blocks::block_of_state(state) else {
                    continue;
                };
                names.insert(block.name);
                if plank_data::translation::BLOCK_STATES
                    .to_26_3(u32::from(state))
                    .is_none()
                {
                    unmapped.insert(block.name);
                }
            }
        }
    }
    assert_eq!(
        chunk_block_hash(chunk),
        expected.blocks,
        "{label}: blocks; names={names:?} unmapped={unmapped:?}"
    );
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
        (count, post.cast_signed()),
        expected.post,
        "{label}: post-processing"
    );
    assert_eq!(
        (proto.fluid_ticks.len(), proto.block_ticks.len()),
        expected.ticks,
        "{label}: scheduled ticks"
    );

    let entities: BTreeSet<(i32, i32, i32)> = chunk
        .block_entities()
        .live()
        .keys()
        .map(|pos| {
            (
                center.x * 16 + i32::from(pos.x),
                pos.y,
                center.z * 16 + i32::from(pos.z),
            )
        })
        .collect();
    let wanted: BTreeSet<(i32, i32, i32)> = expected.entities.iter().copied().collect();
    assert_eq!(entities, wanted, "{label}: block entities");
}

#[test]
fn plains_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (5, 7),
        blocks: -3_703_508_675_690_822_227,
        heights: [
            218_321_719_174_243_729,
            1_234_126_957_823_231_230,
            218_321_719_174_243_729,
            218_321_719_174_243_729,
            218_321_719_174_243_729,
            218_321_719_174_243_729,
        ],
        post: (7, -654_146_789_267_495_854),
        ticks: (0, 0),
        entities: &[],
    });
}

#[test]
fn mangrove_swamp_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (-90, -143),
        blocks: 3_700_553_694_249_008_379,
        heights: [
            -2_963_490_701_910_028_263,
            -7_533_083_416_182_752_217,
            -2_963_490_701_910_028_263,
            -2_465_936_872_485_762_380,
            -2_465_936_872_485_762_380,
            6_407_926_278_851_745_910,
        ],
        post: (17, -2_901_735_054_086_025_577),
        ticks: (1, 653),
        entities: &[],
    });
}

#[test]
fn frozen_ocean_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (-146, 140),
        blocks: 902_494_741_426_715_977,
        heights: [
            -7_463_926_426_324_113_458,
            -7_463_926_426_324_113_458,
            -3_766_456_533_297_549_345,
            -7_463_926_426_324_113_458,
            -7_463_926_426_324_113_458,
            -7_463_926_426_324_113_458,
        ],
        post: (571, -4_661_596_284_731_271_315),
        ticks: (0, 161),
        entities: &[],
    });
}

#[test]
fn deep_dark_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (42, 72),
        blocks: -2_426_344_915_999_378_249,
        heights: [-1_448_571_473_578_042_257; 6],
        post: (1545, -8_456_444_246_361_650_682),
        ticks: (0, 143),
        entities: &[
            (672, -44, 1164),
            (672, -44, 1165),
            (672, -45, 1154),
            (672, -46, 1156),
            (673, -44, 1153),
            (674, -43, 1153),
            (675, -45, 1161),
            (677, -40, 1154),
            (677, -41, 1155),
            (678, -40, 1155),
            (682, -45, 1160),
            (685, -44, 1157),
            (686, -45, 1160),
            (687, -45, 1161),
        ],
    });
}

#[test]
fn swamp_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 1_234_567,
        chunk: (-43, 0),
        blocks: 4_473_405_126_561_847_758,
        heights: [
            -7_491_746_338_769_472_182,
            1_308_632_775_555_600_315,
            6_426_766_339_933_120_992,
            -2_809_890_083_762_728_744,
            -9_070_410_436_225_397_571,
            -3_466_075_614_528_985_047,
        ],
        post: (136, 8_202_192_143_235_588_221),
        ticks: (5, 84),
        entities: &[],
    });
}

#[test]
fn lush_caves_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 1_234_567,
        chunk: (9, 9),
        blocks: -7_343_012_365_187_255_309,
        heights: [
            5_775_762_656_232_540_117,
            -3_778_826_190_569_197_546,
            5_775_762_656_232_540_117,
            8_857_451_404_232_736_336,
            8_857_451_404_232_736_336,
            3_193_929_426_291_844_182,
        ],
        post: (39, -4_749_852_134_389_880_258),
        ticks: (0, 294),
        entities: &[],
    });
}

/// A cave under swamp water: carving a grass block re-evaluates the surface below it, and the
/// swamp water that rule puts there is marked for post-processing.
#[test]
fn swamp_over_a_cave_marks_its_new_surface_water() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (-90, 6),
        blocks: 6_513_760_229_877_518_907,
        heights: [
            -3_880_042_813_149_524_941,
            -5_916_741_686_314_741_233,
            2_871_683_886_167_924_659,
            2_871_683_886_167_924_659,
            -3_880_042_813_149_524_941,
            -3_880_042_813_149_524_941,
        ],
        post: (148, 5_542_708_201_351_517_522),
        ticks: (23, 0),
        entities: &[],
    });
}

/// Coral trees and claws (each coral block a placed feature of its own).
#[test]
fn warm_ocean_coral_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (29, -197),
        blocks: 7_118_509_795_678_757_169,
        heights: [
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
            -1_533_111_008_387_622_694,
            -7_668_278_645_329_479_279,
            4_036_443_080_563_589_157,
            4_036_443_080_563_589_157,
        ],
        post: (646, 1_299_486_260_183_058_187),
        ticks: (1, 0),
        entities: &[],
    });
}

/// Terrain filled from the chunk's density volume: block (-2930, 54, 2916) is water because
/// the volume's cell interpolation gives exactly 0.0 there, where a single-block sample gives a
/// small positive density (stone).
#[test]
fn noise_volume_interpolation_matches_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    check(&Expected {
        seed: 0,
        chunk: (-184, 182),
        blocks: 4_084_862_004_483_413_984,
        heights: [
            1_638_074_864_645_970_125,
            -2_393_609_842_204_364_906,
            2_600_656_226_632_696_462,
            1_638_074_864_645_970_125,
            1_638_074_864_645_970_125,
            1_638_074_864_645_970_125,
        ],
        post: (15, -9_052_704_397_378_748_121),
        ticks: (0, 0),
        entities: &[],
    });
}

#[test]
fn ice_caves_26_4_matches_the_official_server() {
    use plank_data::GameVersion;
    use plank_data::game_data;

    game_data::with_version(GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().expect("official server jar");
        // DecorationGolden (xtask/probe/DecorationProbe.java) against the official 26.4 jar.
        check(&Expected {
            seed: 1_234_567_890,
            chunk: (-80, 6),
            blocks: -6_509_492_724_277_854_267,
            heights: [
                -1_491_626_644_044_398_655,
                1_736_448_955_775_528_929,
                7_770_809_183_354_573_202,
                609_792_783_063_133_658,
                1_736_448_955_775_528_929,
                3_919_700_103_079_385_134,
            ],
            post: (528, 2_562_865_182_662_155_736),
            ticks: (0, 110),
            entities: &[],
        });
    });
}
