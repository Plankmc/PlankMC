//! Structure entities against the official 26.3 server (M12 layer 7, package N).
//!
//! Each case decorates the 3×3 chunks around a structure start with structures on (as in
//! `structure_blocks.rs`) and compares, per chunk, the entities the structures spawned into it
//! with the official jar's saved entities (`ProtoChunk.getEntities`): their count and the hash
//! of their sorted canonical SNBT (`UUID` stripped), the oracle's `N` recipe applied to every
//! chunk of the 3×3. Chunks holding a drowned or a zombie villager compare the count only:
//! vanilla draws part of those mobs from the entity's own unseeded random. So do chunks holding
//! a camel, whose `LastPoseTick` follows the game time of the generation (see
//! `plank_worldgen::structure::spawn`).
//!
//! Plank's canonical lines of every mismatching chunk are listed in the failure (`PLANK ...`),
//! for a diff with the oracle's dump.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use plank_data::dimension::dimension_type;
use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_worldgen::pipeline::OverworldGenerator;
use plank_worldgen::structure::nbt::canonical_snbt;

/// `(seed, centre chunk, [(chunk x, chunk z, count, hash, exact)])`: the chunks of the 3×3 that
/// hold entities on the official server; the other chunks of the 3×3 hold none.
type Case = (i64, (i32, i32), &'static [(i32, i32, usize, i64, bool)]);

const CASES: &[Case] = &[
    // seed 0 case 0: chest_minecart, cushion
    (
        0,
        (11, -11),
        &[
            (11, -12, 2, 5_924_517_303_793_811_706, true),
            (10, -10, 1, 9_006_751_020_553_619_087, true),
            (12, -10, 1, 6_776_412_262_881_089_349, true),
        ],
    ),
    // seed 0 case 1: cushion
    (
        0,
        (-206, 187),
        &[(-207, 187, 1, -5_586_562_910_734_646_485, true)],
    ),
    // seed 0 case 5: villager, zombie_villager
    (
        0,
        (98, 192),
        &[(98, 191, 2, 6_334_549_950_741_656_067, false)],
    ),
    // seed 0 case 7: evoker, vindicator
    (
        0,
        (-221, -52),
        &[
            (-221, -51, 1, -6_461_319_479_746_495_560, true),
            (-220, -51, 3, -1_506_039_357_320_373_999, true),
        ],
    ),
    // seed 0 case 8: chest_minecart
    (
        0,
        (-13, -7),
        &[(-13, -7, 1, -4_935_914_876_662_698_748, true)],
    ),
    // seed 0 case 9: chest_minecart
    (
        0,
        (36, -104),
        &[(35, -105, 1, 732_933_957_984_848_931, true)],
    ),
    // seed 0 case 10: elder_guardian
    (
        0,
        (-71, -15),
        &[
            (-71, -16, 1, -2_619_201_976_927_613_709, true),
            (-71, -14, 1, -3_553_126_456_882_373_961, true),
        ],
    ),
    // seed 0 case 11: drowned
    (
        0,
        (-16, -31),
        &[(-17, -32, 2, -4_076_407_199_631_139_230, false)],
    ),
    // seed 0 case 12: drowned
    (
        0,
        (28, 21),
        &[
            (27, 20, 1, 6_001_211_063_153_531_119, false),
            (28, 20, 1, -8_507_155_093_476_664_344, false),
            (29, 20, 1, 535_262_235_787_880_829, false),
            (28, 21, 2, -7_576_581_380_338_568_648, false),
            (29, 21, 1, -8_329_333_583_675_799_776, false),
        ],
    ),
    // seed 0 case 13: chest_minecart
    (
        0,
        (36, 103),
        &[(35, 104, 1, 2_941_832_931_381_209_537, true)],
    ),
    // seed 0 case 14: chest_minecart
    (
        0,
        (20, 9),
        &[
            (20, 10, 1, -5_713_238_139_510_129_239, true),
            (21, 10, 1, -5_470_945_526_540_073_812, true),
        ],
    ),
    // seed 0 case 19: cat, witch
    (
        0,
        (-105, 50),
        &[(-105, 49, 2, -8_055_812_276_402_617_713, true)],
    ),
    // seed 0 case 21: chest_minecart
    (
        0,
        (14, 8),
        &[
            (13, 7, 1, 878_703_610_430_470_985, true),
            (14, 7, 1, 6_058_422_373_326_702_307, true),
        ],
    ),
    // seed 0 case 23: cat, witch
    (
        0,
        (-105, 49),
        &[(-105, 49, 2, -8_055_812_276_402_617_713, true)],
    ),
    // seed 0 case 26: camel, cat, iron_golem, villager
    (
        0,
        (104, -168),
        &[
            (103, -168, 7, 816_480_701_214_573_465, false),
            (104, -168, 2, 878_770_328_973_318_094, true),
            (103, -167, 1, 1_540_889_755_752_369_226, true),
            (104, -167, 1, 9_117_698_364_254_316_037, true),
        ],
    ),
    // seed 0 case 27: cat, chest_minecart, iron_golem, pig, villager
    (
        0,
        (17, 59),
        &[
            (16, 58, 4, 7_719_824_697_361_504_303, true),
            (16, 59, 1, -605_737_187_187_447_745, true),
            (18, 59, 3, -4_720_821_607_334_058_411, true),
        ],
    ),
    // seed 0 case 28: cat, iron_golem, villager
    (
        0,
        (38, 45),
        &[
            (38, 44, 1, 3_687_420_660_907_125_862, true),
            (37, 45, 4, -2_865_465_893_842_629_867, true),
            (39, 45, 1, -9_019_127_520_089_211_151, true),
            (37, 46, 1, 1_016_254_438_123_695_722, true),
            (39, 46, 1, 5_965_602_609_299_585_417, true),
        ],
    ),
    // seed 0 case 29: cat, iron_golem, villager
    (
        0,
        (210, -45),
        &[(209, -45, 4, -6_353_221_709_221_411_804, true)],
    ),
    // seed 0 case 30: cat, iron_golem, villager
    (
        0,
        (1, 186),
        &[
            (0, 186, 1, 5_196_180_737_540_400_817, true),
            (1, 186, 6, 151_575_710_881_221_217, true),
            (1, 187, 2, -1_169_304_125_488_679_732, true),
        ],
    ),
    // seed 1234567 case 0: cushion
    (
        1_234_567,
        (60, -27),
        &[(59, -27, 1, 7_426_592_439_272_506_090, true)],
    ),
    // seed 1234567 case 1: cushion
    (
        1_234_567,
        (-56, 57),
        &[(-56, 56, 1, 3_996_689_463_475_888_732, true)],
    ),
    // seed 1234567 case 6: chest_minecart
    (
        1_234_567,
        (-238, -243),
        &[
            (-239, -244, 1, 854_725_501_532_690_650, true),
            (-238, -244, 1, 3_845_985_170_721_835_409, true),
        ],
    ),
    // seed 1234567 case 7: allay, evoker, vindicator
    (
        1_234_567,
        (-194, -35),
        &[
            (-195, -36, 8, 6_975_029_425_109_181_746, true),
            (-194, -36, 2, 3_792_552_408_933_274_322, true),
            (-195, -35, 1, 2_669_094_863_315_136_307, true),
        ],
    ),
    // seed 1234567 case 8: chest_minecart
    (
        1_234_567,
        (-4, 1),
        &[
            (-4, 0, 1, 8_995_737_325_229_363_436, true),
            (-4, 2, 1, 3_205_199_895_787_441_255, true),
        ],
    ),
    // seed 1234567 case 10: elder_guardian
    (
        1_234_567,
        (-21, 13),
        &[
            (-22, 13, 1, -6_461_326_596_773_965_283, true),
            (-20, 13, 1, 1_814_088_533_991_691_420, true),
        ],
    ),
    // seed 1234567 case 11: drowned
    (
        1_234_567,
        (4, 8),
        &[(3, 8, 2, 3_312_159_280_944_403_046, false)],
    ),
    // seed 1234567 case 12: chest_minecart, drowned
    (
        1_234_567,
        (-98, -112),
        &[(-98, -112, 2, 4_480_189_443_297_398_415, false)],
    ),
    // seed 1234567 case 23: cat, witch
    (
        1_234_567,
        (-153, 112),
        &[(-153, 112, 2, 1_688_505_027_453_624_837, true)],
    ),
    // seed 1234567 case 26: cat, zombie_villager
    (
        1_234_567,
        (-190, -155),
        &[
            (-190, -156, 1, -2_659_003_023_508_756_519, false),
            (-191, -155, 2, 2_860_756_624_967_925_938, false),
            (-190, -155, 1, 5_711_971_071_534_579_135, true),
            (-189, -155, 2, 6_590_790_083_341_762_917, false),
            (-191, -154, 1, -7_199_114_043_741_924_398, false),
            (-190, -154, 1, 171_023_415_985_266_067, false),
            (-189, -154, 1, 7_579_318_690_099_837_405, false),
        ],
    ),
    // seed 1234567 case 27: cat, iron_golem, villager
    (
        1_234_567,
        (-32, -63),
        &[
            (-31, -64, 1, -2_116_488_954_137_106_103, true),
            (-32, -63, 6, -2_656_488_939_917_617_183, true),
            (-33, -62, 1, -5_782_181_526_757_642_997, true),
            (-32, -62, 2, 8_392_259_977_124_985_895, true),
        ],
    ),
    // seed 1234567 case 28: cat, horse, iron_golem, villager
    (
        1_234_567,
        (-23, -150),
        &[
            (-24, -151, 1, 5_048_480_293_321_518_237, true),
            (-24, -150, 1, 6_371_677_619_056_623_221, true),
            (-23, -150, 5, -7_069_062_658_785_453_841, true),
            (-22, -150, 1, 1_082_643_736_354_103_177, true),
        ],
    ),
    // seed 1234567 case 29: cat, iron_golem, villager
    (
        1_234_567,
        (-47, 36),
        &[
            (-48, 35, 2, -8_872_415_040_098_432_109, true),
            (-47, 35, 2, -4_410_997_977_359_876_030, true),
            (-48, 36, 2, -753_989_130_199_155_860, true),
            (-47, 36, 7, 4_174_133_358_079_320_655, true),
            (-48, 37, 1, 4_205_563_472_209_012_266, true),
        ],
    ),
    // seed 1234567 case 30: cat, sheep, villager
    (
        1_234_567,
        (38, -15),
        &[
            (37, -16, 2, -6_430_015_269_563_017_740, true),
            (38, -16, 2, -6_514_777_355_450_382_788, true),
            (38, -15, 3, 136_334_415_660_542_221, true),
        ],
    ),
];

fn fnv(text: &str) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash.cast_signed()
}

/// Every case of `seed`; returns the mismatches.
fn check(seed: i64) -> Vec<String> {
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let mut failures = Vec::new();
    for &(case_seed, centre, expected) in CASES {
        if case_seed != seed {
            continue;
        }
        // A fresh generator per case, like the oracle's fresh chunks: structure pieces keep
        // what they spawned (a swamp hut spawns its witch once).
        let generator = OverworldGenerator::new(seed).unwrap().with_structures(true);
        let chunks =
            generator.decorate_around(ChunkPos::new(centre.0, centre.1), dimension, None, "", None);
        for dz in -1..=1 {
            for dx in -1..=1 {
                let pos = ChunkPos::new(centre.0 + dx, centre.1 + dz);
                let mut texts: Vec<String> = chunks[&pos]
                    .entities
                    .iter()
                    .map(|entity| {
                        let mut entity = entity.clone();
                        entity.remove("UUID");
                        canonical_snbt(&Tag::Compound(entity))
                    })
                    .collect();
                texts.sort();
                let (count, hash) = (texts.len(), fnv(&texts.join("\n")));
                let want = expected
                    .iter()
                    .find(|row| (row.0, row.1) == (pos.x, pos.z))
                    .map_or((0, fnv(""), true), |row| (row.2, row.3, row.4));
                let ok = count == want.0 && (!want.2 || hash == want.1);
                if !ok {
                    failures.push(format!(
                        "seed {seed} centre {centre:?} chunk [{}, {}]: {count} entities hash \
                         {hash}, expected {} hash {}",
                        pos.x, pos.z, want.0, want.1
                    ));
                    for text in &texts {
                        failures.push(format!("PLANK {} {} {} {text}", centre.0, pos.x, pos.z));
                    }
                }
            }
        }
    }
    failures
}

#[test]
fn seed_0_structure_entities_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let failures = check(0);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn seed_1234567_structure_entities_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let failures = check(1_234_567);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
