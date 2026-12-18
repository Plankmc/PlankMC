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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
    plank_mojang::testing::install_templates().unwrap();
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
        plank_mojang::testing::install_templates().unwrap();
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

/// The whole-chunk cases below: `(case, seed, chunk x, chunk z, official line)`. A line is
/// [`plank_worldgen::pipeline::ChunkSummary`] as `xtask/probe/DecorationProbe.java` printed it
/// on the official 26.4 server (`-Dsummary=true`): blocks, biomes, six heightmaps, marks,
/// ticks (position, block, delay, order) and block entities with their data. A case that stops
/// matching is a bug in the generator; the lines only ever come from the official server.
type Whole = (&'static str, i64, i32, i32, &'static str);

fn check_whole_26_4(spec: &str, cases: &[Whole]) {
    use plank_worldgen::pipeline::{ChunkSummary, GeneratorSpec, NoiseChunkGenerator};

    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        plank_mojang::testing::install_templates().unwrap();
        let mut wrong = Vec::new();
        for (name, seed, x, z, official) in cases {
            let spec = match spec {
                "nether" => GeneratorSpec::nether(),
                "end" => GeneratorSpec::end(),
                _ => GeneratorSpec::overworld(),
            };
            let generator = NoiseChunkGenerator::new(*seed, spec.unwrap()).unwrap();
            let center = ChunkPos::new(*x, *z);
            let chunks = generator.decorate_around(center, generator.dimension(), None, "", None);
            // The official line hashes the noise biomes (`getNoiseBiomeChunk`), which a 26.4
            // chunk no longer stores: the source's cells are the same values.
            let dimension = generator.dimension();
            let noise = |x, y, z| generator.stored_noise_biome(x, y, z, dimension);
            let ours = ChunkSummary::of_with_noise(&chunks[&center], &noise).to_string();
            if ours != *official {
                wrong.push(format!(
                    "{name}, seed {seed}, chunk {x},{z}:\n  ours     {ours}\n  official {official}"
                ));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

#[test]
fn whole_overworld_chunks_match_the_official_26_4_server_seed_1234567890() {
    check_whole_26_4(
        "overworld",
        &[
            (
                "ice_caves",
                1_234_567_890,
                -80,
                6,
                "-6509492724277854267 -5105666023853960286 -1491626644044398655 1736448955775528929 7770809183354573202 609792783063133658 1736448955775528929 3919700103079385134 528 2562865182662155736 0 110 -3609441251741839528 0 -3750763034362895579",
            ),
            (
                "warm_ocean",
                1_234_567_890,
                62,
                -16,
                "810319514810129854 7575925451288176293 -2857235039962731858 8542731387063638753 8853985694233083611 4149872194420109079 -2857235039962731858 -2857235039962731858 14 3995431783428434245 1 0 5730553886935045630 0 -3750763034362895579",
            ),
            (
                "dripstone_caves",
                1_234_567_890,
                -52,
                44,
                "-1312142625983546563 4566687367360697392 -7466381030804760082 -1647820143027573068 -7466381030804760082 -7466381030804760082 -7466381030804760082 -7466381030804760082 0 -3750763034362895579 1 0 -5084623869826206901 0 -3750763034362895579",
            ),
            (
                "sulfur_caves",
                1_234_567_890,
                -2,
                -8,
                "6748701677081728866 6408739033644280160 6282748308504354395 8235051020366838216 6282748308504354395 -8263056364213678459 -8263056364213678459 -4615709840500932428 90 6979921389204630902 0 662 -6255890282343828907 0 -3750763034362895579",
            ),
            (
                "deep_dark",
                1_234_567_890,
                -46,
                66,
                "-3997669413557655443 -1419880003910941299 4349624855446931119 -42874465311813920 4349624855446931119 3306200975053915673 3306200975053915673 -2210938895031015107 343 4468612859261365328 0 245 -8773517842174549413 0 -3750763034362895579",
            ),
            (
                "plains",
                1_234_567_890,
                -12,
                0,
                "2337006371697903052 354777581860711205 6766411292707132574 -7974233528333024522 6038566914118963375 6038566914118963375 6766411292707132574 6766411292707132574 82 6996051864430310335 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
        ],
    );
}

#[test]
fn whole_overworld_chunks_match_the_official_26_4_server_seed_42() {
    check_whole_26_4(
        "overworld",
        &[
            (
                "ordinary",
                42,
                0,
                0,
                "-12109983590942151 -6437335425700763745 4036443080563589157 4036443080563589157 2606425898038139393 2606425898038139393 4036443080563589157 4036443080563589157 185 1632159449313764789 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
            (
                "ice_caves",
                42,
                236,
                -270,
                "-6598890582154201815 8382570013742924310 1139873587289462792 -4124548126185737760 6521598443156103020 -3747957503904179763 58409046697768137 4013096682196388679 69 -7959363346821384386 0 299 5344650622633872780 0 -3750763034362895579",
            ),
            (
                "warm_ocean",
                42,
                -70,
                -124,
                "-4881014948212621016 -1745531289166678375 4036443080563589157 4036443080563589157 8498097665023145498 -4348056223262501967 4036443080563589157 4036443080563589157 0 -3750763034362895579 1 0 -269824815060148351 0 -3750763034362895579",
            ),
            (
                "dripstone_caves",
                42,
                -28,
                -30,
                "-472414549180800855 -3319246096862793519 -8442590356580556918 3291915286983800579 -8442590356580556918 -4817406807896400349 -4817406807896400349 -8442590356580556918 1 591332779681456329 0 19 -470607719835508101 0 -3750763034362895579",
            ),
            (
                "sulfur_caves",
                42,
                8,
                8,
                "6512569699397766077 7832620179649285405 4036443080563589157 4036443080563589157 8161623064926272532 8161623064926272532 4036443080563589157 4036443080563589157 165 -7325485753374755741 0 84 673915587077290946 1 -3334943447065094216",
            ),
            (
                "deep_dark",
                42,
                8,
                -32,
                "-1656444825895914280 2266172986643883673 -3706027489057022833 -1438467235632313938 -3706027489057022833 -5407781554577311031 -5407781554577311031 -7176933997157038750 4 -6398786705660556791 0 267 -4748788534941713399 0 -3750763034362895579",
            ),
            (
                "plains",
                42,
                22,
                -20,
                "3783632669306197189 -8076457539692860443 1383605756323224030 7829585110828575143 1383605756323224030 1383605756323224030 1383605756323224030 1383605756323224030 8 -3751860234658162433 1 0 329061278414732842 0 -3750763034362895579",
            ),
        ],
    );
}

#[test]
fn whole_overworld_chunks_match_the_official_26_4_server_seed_minus_77() {
    check_whole_26_4(
        "overworld",
        &[
            (
                "ordinary",
                -77,
                0,
                0,
                "-2476273037820451737 -3280991516262358235 4036443080563589157 4036443080563589157 -5290589308366362455 -5290589308366362455 4036443080563589157 4036443080563589157 6 5574121748401401975 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
            (
                "dripstone_caves",
                -77,
                -30,
                -18,
                "-4102347806132320028 -7695003451085516314 -6106072754745693687 3677823073851283148 -6106072754745693687 -6652542721245534440 -6652542721245534440 -8360844137392842128 1 592255269936768458 0 155 2939848484178358850 0 -3750763034362895579",
            ),
            (
                "sulfur_caves",
                -77,
                -6,
                0,
                "-2943064545165218761 4115347755578611719 4036443080563589157 4036443080563589157 5617598110150647090 5617598110150647090 4036443080563589157 4036443080563589157 528 -1917027330464840230 0 159 7587103028840911203 1 2395313208261383274",
            ),
            (
                "deep_dark, the most buried ore",
                -77,
                50,
                74,
                "-5254975492059991582 -6607527002284953035 -2508679867296879920 -7286505862107525472 -2508679867296879920 -2508679867296879920 -2508679867296879920 -2508679867296879920 221 -1707131624373689936 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
            (
                "plains",
                -77,
                12,
                12,
                "-5182652300068926724 354777581860711205 4036443080563589157 4036443080563589157 3158542399519151640 3158542399519151640 4036443080563589157 4036443080563589157 4 8404843749359293077 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
            (
                "ice_caves",
                -77,
                88,
                -66,
                "-7368971819061772106 -5849026065877265594 4526338378337509599 4526338378337509599 2779628383466219919 2779628383466219919 4526338378337509599 4526338378337509599 29 6951562236299652416 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
            (
                "lush_caves",
                -77,
                -32,
                -36,
                "646751529332651430 9161061537556563221 -7864867195732552721 1170631940352930720 -7246084150312764577 6436845171232738728 4919623194129523478 -4082497710088350354 14 -6699419035663944895 0 258 -8514982120562183062 0 -3750763034362895579",
            ),
            (
                "frozen_ocean",
                -77,
                140,
                -88,
                "-4624916934927089831 3930867478019499820 4036443080563589157 4036443080563589157 -8955963669259700467 5955380874495698342 4036443080563589157 4036443080563589157 51 -8947605872761965699 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
            (
                "badlands",
                -77,
                162,
                160,
                "-2124949113904418987 -5745998162521716941 6350774631777399975 5913054064783839493 6350774631777399975 9109166491395722604 9109166491395722604 9109166491395722604 0 -3750763034362895579 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
        ],
    );
}

#[test]
fn whole_nether_chunks_match_the_official_26_4_server_seed_42() {
    check_whole_26_4(
        "nether",
        &[
            (
                "ordinary",
                42,
                0,
                0,
                "-1598090782518441326 3748961157148975909 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 0 -3750763034362895579 13 0 2037095843995065046 0 -3750763034362895579",
            ),
            (
                "warped_forest",
                42,
                8,
                -8,
                "-2680670440090748225 -8963096162006637787 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 0 -3750763034362895579 4 0 -9006609845108289691 0 -3750763034362895579",
            ),
            (
                "basalt_deltas",
                42,
                -22,
                -14,
                "119573124904580417 -995396178315773019 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 42 9217304840950588966 4 0 -3976298053368565637 0 -3750763034362895579",
            ),
            (
                "soul_sand_valley",
                42,
                -8,
                -2,
                "-836510993714257966 -2665573227045181915 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 -8171342390212446427 0 -3750763034362895579 15 0 6212002774437963845 0 -3750763034362895579",
            ),
        ],
    );
}

#[test]
fn whole_end_chunks_match_the_official_26_4_server_seed_42() {
    check_whole_26_4(
        "end",
        &[
            (
                "ordinary",
                42,
                0,
                0,
                "-3355702320161429683 -5570096290946090203 5074155835354386084 5074155835354386084 5074155835354386084 5074155835354386084 5074155835354386084 5074155835354386084 0 -3750763034362895579 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
            (
                "end_highlands",
                42,
                -46,
                -46,
                "6276048691644745985 -5225532154633437403 2712591478882298537 -6385635317705701973 2712591478882298537 2712591478882298537 2712591478882298537 2712591478882298537 0 -3750763034362895579 0 0 -3750763034362895579 0 -3750763034362895579",
            ),
        ],
    );
}
