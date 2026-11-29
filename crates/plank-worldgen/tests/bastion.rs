//! Bastion remnants against the official 26.3 server (M12, package SB).
//!
//! Starts: every bastion start within 128 chunks of the origin (plus the oracle's case chunks)
//! for seeds 0 and 1234567, as piece count, box and the canonical hash of the start tag, and
//! no bastion start at the other `nether_complexes` hits in that square (a fortress won the
//! draw, or the biome rejects it). The oracle's cases cover the four start variants (units,
//! hoglin stable, treasure and bridge) twice per seed. Blocks: the decorated 3×3 around one
//! start of each variant per seed, comparing the bastion's own writes per chunk, the centre's
//! `structures` compound and its saved entities. Nether features are compared elsewhere, so
//! the full-chunk hashes are not checked here.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use plank_data::dimension::dimension_type;
use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_worldgen::feature::level::Trace;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};
use plank_worldgen::structure::nbt::{canonical_hash, canonical_snbt, piece_tag, start_tag};

const BASTION: &str = "minecraft:bastion_remnant";

/// The oracle's `ST` lines (`structure-starts-nether-<seed>.txt`): start chunk, piece count,
/// box and start tag hash.
const STARTS: &[(i64, &str)] = &[
    (
        0,
        "-90 -128 85 -1489 32 -2069 -1440 87 -2003 -1440395862471879089",
    ),
    (
        0,
        "65 -128 89 1019 32 -2048 1085 87 -1999 -9861858024901855",
    ),
    (
        0,
        "-126 -122 177 -2018 29 -1990 -1979 102 -1915 7691273327735128238",
    ),
    (
        0,
        "-18 -107 178 -325 29 -1749 -286 102 -1674 5177711203902996112",
    ),
    (
        0,
        "38 -106 177 570 29 -1733 645 102 -1694 3664614481740633693",
    ),
    (
        0,
        "84 -96 90 1315 31 -1583 1362 75 -1536 5466693020260063938",
    ),
    (
        0,
        "-37 -91 48 -616 31 -1503 -561 95 -1440 -1465938974509675308",
    ),
    (
        0,
        "7 -88 100 112 31 -1437 159 86 -1390 -3093659721590686291",
    ),
    (
        0,
        "100 -78 78 1579 32 -1248 1645 87 -1199 -7550550028695655852",
    ),
    (
        0,
        "-62 -73 101 -1012 31 -1168 -963 86 -1121 3445314923743606958",
    ),
    (
        0,
        "-15 -63 92 -287 31 -1026 -240 86 -979 3673167019006914491",
    ),
    (0, "-43 -59 48 -719 31 -960 -664 95 -897 938578647683943242"),
    (
        0,
        "64 -54 165 986 29 -901 1061 102 -862 6522049557053700060",
    ),
    (
        0,
        "-78 -49 96 -1277 31 -831 -1230 86 -784 702121330019231225",
    ),
    (0, "58 -19 100 899 31 -351 948 86 -304 -168111689786719441"),
    (
        0,
        "-38 -16 84 -629 32 -256 -563 87 -207 -3010502033886066871",
    ),
    (0, "45 -15 83 699 32 -240 765 87 -191 3293027282406967242"),
    (0, "11 -14 43 160 31 -248 223 95 -193 -5596319448474391332"),
    (
        0,
        "114 -13 82 1824 32 -253 1873 87 -187 -5790308583197197179",
    ),
    (
        0,
        "-27 -10 98 -461 31 -207 -412 86 -160 8544079500224185633",
    ),
    (
        0,
        "-127 -5 168 -2069 29 -117 -2030 102 -42 -7783974547319221087",
    ),
    (0, "-27 11 93 -461 31 129 -412 86 176 -6461084809389168520"),
    (0, "90 29 87 1422 31 464 1469 66 511 3209089982091778604"),
    (0, "62 32 170 954 29 475 1029 102 514 8610334192523515453"),
    (0, "-63 36 43 -1055 31 545 -992 95 600 -5629509621565447272"),
    (0, "31 38 53 472 31 561 527 95 624 -8580094504299333824"),
    (0, "97 55 164 1514 29 843 1589 102 882 -8772169463769584392"),
    (0, "4 56 53 40 31 849 95 95 912 -2420072160565017445"),
    (0, "75 64 53 1153 31 993 1216 95 1048 -7940327071607930329"),
    (0, "38 68 101 588 31 1088 637 86 1135 -4225527800933446294"),
    (
        0,
        "-81 72 87 -1345 32 1131 -1296 87 1197 8401583872411847991",
    ),
    (0, "73 87 103 1121 31 1372 1168 86 1421 7889445041089633019"),
    (0, "-38 94 88 -629 32 1504 -563 87 1553 1627655042501712168"),
    (0, "4 95 86 15 32 1499 64 87 1565 7834568175751813529"),
    (
        0,
        "-96 109 48 -1583 31 1713 -1520 95 1768 -8476815433318958971",
    ),
    (
        0,
        "-44 125 53 -751 31 1969 -688 95 2024 -7687450513153237300",
    ),
    (
        1_234_567,
        "-117 -123 176 -1910 29 -2005 -1835 102 -1966 -3269658004311316007",
    ),
    (
        1_234_567,
        "-67 -114 99 -1119 31 -1844 -1072 86 -1795 9088727033035309039",
    ),
    (
        1_234_567,
        "68 -107 91 1070 31 -1712 1117 75 -1665 5537267221681747712",
    ),
    (
        1_234_567,
        "-49 -101 95 -804 31 -1616 -755 86 -1569 274476352041817720",
    ),
    (
        1_234_567,
        "-88 -96 73 -1453 32 -1585 -1387 87 -1536 6532865950135918707",
    ),
    (
        1_234_567,
        "-12 -95 177 -229 29 -1522 -154 102 -1483 573386226089383419",
    ),
    (
        1_234_567,
        "-73 -93 89 -1186 31 -1488 -1139 75 -1441 7475372270136865891",
    ),
    (
        1_234_567,
        "17 -93 89 243 31 -1535 292 86 -1488 -4003006594772030451",
    ),
    (
        1_234_567,
        "47 -93 84 731 32 -1488 797 87 -1439 -2345444487942725898",
    ),
    (
        1_234_567,
        "111 -88 70 1727 32 -1429 1776 87 -1363 -4990236427774273349",
    ),
    (
        1_234_567,
        "-74 -79 48 -1200 31 -1288 -1137 95 -1233 4114015071577848664",
    ),
    (
        1_234_567,
        "68 -76 176 1050 29 -1253 1125 102 -1214 -7119408052242030254",
    ),
    (
        1_234_567,
        "-92 -75 75 -1521 32 -1221 -1472 87 -1155 8127016223710562827",
    ),
    (
        1_234_567,
        "-12 -72 179 -194 29 -1190 -155 102 -1115 -2173681985843005669",
    ),
    (
        1_234_567,
        "-121 -70 174 -1974 29 -1157 -1899 102 -1118 -2261460393675333216",
    ),
    (
        1_234_567,
        "-10 -53 169 -197 29 -850 -122 102 -811 8856902596035678822",
    ),
    (
        1_234_567,
        "84 -40 48 1297 31 -671 1360 95 -616 7732610777206573561",
    ),
    (
        1_234_567,
        "-89 -35 90 -1469 32 -609 -1403 87 -560 1227309674278835491",
    ),
    (
        1_234_567,
        "111 -33 93 1776 31 -557 1823 86 -508 -3725455126258665018",
    ),
    (
        1_234_567,
        "-73 -24 164 -1206 29 -421 -1131 102 -382 4007149264541511541",
    ),
    (
        1_234_567,
        "-125 -16 53 -2031 31 -272 -1976 95 -209 -9017171912234639950",
    ),
    (
        1_234_567,
        "47 -10 48 728 31 -207 783 95 -144 -6992712383835120551",
    ),
    (
        1_234_567,
        "94 -5 89 1483 32 -80 1549 87 -31 3033734077393023019",
    ),
    (
        1_234_567,
        "-39 4 43 -648 31 17 -593 95 80 -2275215973501801449",
    ),
    (
        1_234_567,
        "88 4 84 1363 32 15 1429 87 64 8304673846776478653",
    ),
    (
        1_234_567,
        "55 11 170 843 29 139 882 102 214 -1810364169623340731",
    ),
    (
        1_234_567,
        "-115 14 88 -1885 32 175 -1819 87 224 -3831238872620514064",
    ),
    (
        1_234_567,
        "103 32 43 1624 31 465 1679 95 528 -1917198468823687018",
    ),
    (
        1_234_567,
        "-40 33 43 -687 31 497 -624 95 552 2975060619548975",
    ),
    (
        1_234_567,
        "48 37 53 744 31 545 799 95 608 1276516502819759829",
    ),
    (
        1_234_567,
        "-68 59 53 -1135 31 913 -1072 95 968 7570273112676894876",
    ),
    (
        1_234_567,
        "11 71 180 139 29 1099 178 102 1174 -7091612304821097591",
    ),
    (
        1_234_567,
        "57 75 80 863 32 1179 912 87 1245 -5383918284519687143",
    ),
    (
        1_234_567,
        "-95 93 100 -1549 31 1441 -1502 86 1488 -7526154845186857287",
    ),
    (
        1_234_567,
        "-121 96 85 -1981 32 1487 -1915 87 1536 -292762967328629024",
    ),
    (
        1_234_567,
        "6 103 168 94 29 1610 133 102 1685 3909516185614376094",
    ),
    (
        1_234_567,
        "90 114 174 1438 29 1786 1477 102 1861 -9148553562359165766",
    ),
    (
        1_234_567,
        "-23 118 43 -399 31 1872 -344 95 1935 -8444647339586779024",
    ),
    (
        1_234_567,
        "-104 119 172 -1702 29 1867 -1627 102 1906 1541895606411128350",
    ),
    (
        1_234_567,
        "38 122 48 584 31 1905 639 95 1968 -2164823073746502582",
    ),
    (
        1_234_567,
        "60 123 178 922 29 1931 997 102 1970 -5836726458739353031",
    ),
];

fn nether_generator(seed: i64) -> NoiseChunkGenerator {
    NoiseChunkGenerator::new(seed, GeneratorSpec::nether().unwrap())
        .unwrap()
        .with_structures(true)
}

/// The `ST` payload of the bastion starting in `chunk`, and its `PH` lines (piece index,
/// piece box and piece tag hash) for a diff with the oracle's dump.
fn start_line(generator: &NoiseChunkGenerator, chunk: ChunkPos) -> Option<(String, Vec<String>)> {
    let env = generator.structure_env();
    let index = env.registry.structure(BASTION).unwrap().index;
    let shared = generator.structure_starts().start(&env, chunk, index)?;
    let start = shared.lock().unwrap();
    let bbox = start.bbox().unwrap().to_array();
    let hash = canonical_hash(&Tag::Compound(start_tag(&start))).cast_signed();
    let line = format!(
        "{} {} {} {} {} {} {} {} {} {hash}",
        chunk.x,
        chunk.z,
        start.pieces.len(),
        bbox[0],
        bbox[1],
        bbox[2],
        bbox[3],
        bbox[4],
        bbox[5]
    );
    let pieces = start
        .pieces
        .iter()
        .enumerate()
        .map(|(i, piece)| {
            let tag = piece_tag(piece.as_ref());
            let bb = canonical_snbt(&Tag::IntArray(piece.bbox().to_array().to_vec()));
            let hash = canonical_hash(&Tag::Compound(tag)).cast_signed();
            format!(
                "PH {BASTION} {} {} {i} minecraft:jigsaw {bb} {hash}",
                chunk.x, chunk.z
            )
        })
        .collect();
    Some((line, pieces))
}

fn parse_chunk(line: &str) -> ChunkPos {
    let mut parts = line.split_whitespace();
    let x = parts.next().unwrap().parse().unwrap();
    let z = parts.next().unwrap().parse().unwrap();
    ChunkPos::new(x, z)
}

#[test]
fn starts_match_the_oracle() {
    let mut failures = Vec::new();
    for seed in [0, 1_234_567] {
        let generator = nether_generator(seed);
        for (_, expected) in STARTS.iter().filter(|(s, _)| *s == seed) {
            let chunk = parse_chunk(expected);
            match start_line(&generator, chunk) {
                Some((line, _)) if line == *expected => {}
                Some((line, pieces)) => failures.push(format!(
                    "seed {seed}\n  oracle {expected}\n  plank  {line}\n{}",
                    pieces.join("\n")
                )),
                None => failures.push(format!("seed {seed}: no start for {expected}")),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} starts differ:\n{}",
        failures.len(),
        STARTS.len(),
        failures.join("\n")
    );
}

/// The oracle's fortress start chunks within 128 chunks (`structure-starts-nether-<seed>.txt`).
/// While fortresses are not generated, the `nether_complexes` draw falls back to a bastion
/// there, so these chunks are left out of the comparison.
const FORTRESSES: &[(i64, i32, i32)] = &[
    (0, 45, -122),
    (0, 122, -121),
    (0, -41, -120),
    (0, -63, -116),
    (0, -24, -115),
    (0, -121, -107),
    (0, -64, -106),
    (0, -106, -102),
    (0, 66, -102),
    (0, 109, -100),
    (0, -106, -81),
    (0, 54, -79),
    (0, 38, -74),
    (0, 8, -65),
    (0, 126, -63),
    (0, -12, -52),
    (0, -32, -45),
    (0, -103, -40),
    (0, 83, -39),
    (0, 4, -36),
    (0, 33, -36),
    (0, 127, -36),
    (0, -105, -24),
    (0, -76, -24),
    (0, 95, -6),
    (0, -96, 1),
    (0, 15, 2),
    (0, -77, 8),
    (0, 46, 9),
    (0, 82, 15),
    (0, -39, 18),
    (0, 73, 20),
    (0, -45, 29),
    (0, -92, 32),
    (0, -114, 33),
    (0, 0, 44),
    (0, -20, 46),
    (0, -54, 55),
    (0, -103, 64),
    (0, 118, 66),
    (0, -18, 67),
    (0, 36, 82),
    (0, -63, 83),
    (0, -119, 88),
    (0, -108, 90),
    (0, 102, 90),
    (0, 119, 96),
    (0, -11, 97),
    (0, 122, 108),
    (0, -73, 111),
    (0, 72, 112),
    (0, 40, 114),
    (0, 6, 115),
    (0, 86, 125),
    (1_234_567, -105, -127),
    (1_234_567, 44, -124),
    (1_234_567, 69, -124),
    (1_234_567, -40, -120),
    (1_234_567, 18, -115),
    (1_234_567, 121, -115),
    (1_234_567, -15, -113),
    (1_234_567, 99, -113),
    (1_234_567, 98, -101),
    (1_234_567, 29, -78),
    (1_234_567, 7, -71),
    (1_234_567, -34, -66),
    (1_234_567, 86, -63),
    (1_234_567, 125, -59),
    (1_234_567, -68, -49),
    (1_234_567, 3, -48),
    (1_234_567, -125, -44),
    (1_234_567, 64, -43),
    (1_234_567, -41, -36),
    (1_234_567, 43, -35),
    (1_234_567, -47, -25),
    (1_234_567, -26, -24),
    (1_234_567, -91, -13),
    (1_234_567, 2, -7),
    (1_234_567, 72, -7),
    (1_234_567, -77, 0),
    (1_234_567, 12, 7),
    (1_234_567, 126, 7),
    (1_234_567, 35, 10),
    (1_234_567, -103, 11),
    (1_234_567, -25, 12),
    (1_234_567, -77, 30),
    (1_234_567, -102, 33),
    (1_234_567, 118, 35),
    (1_234_567, 15, 39),
    (1_234_567, -124, 40),
    (1_234_567, 71, 40),
    (1_234_567, -6, 48),
    (1_234_567, -6, 57),
    (1_234_567, 34, 65),
    (1_234_567, -49, 66),
    (1_234_567, 83, 66),
    (1_234_567, -102, 67),
    (1_234_567, 119, 69),
    (1_234_567, -114, 76),
    (1_234_567, 32, 86),
    (1_234_567, -70, 88),
    (1_234_567, 92, 91),
    (1_234_567, -16, 95),
    (1_234_567, -41, 99),
    (1_234_567, 113, 100),
    (1_234_567, 60, 102),
    (1_234_567, -51, 111),
    (1_234_567, 18, 115),
    (1_234_567, -64, 123),
    (1_234_567, 117, 125),
];

/// Every `nether_complexes` hit within 128 chunks without an oracle bastion start (or
/// fortress start, see [`FORTRESSES`]) gets no bastion start, and every oracle start there is
/// found.
#[test]
fn only_the_oracle_starts_exist_near_the_origin() {
    const RADIUS: i32 = 128;
    for seed in [0, 1_234_567] {
        let generator = nether_generator(seed);
        let env = generator.structure_env();
        let set = env.registry.set("minecraft:nether_complexes").unwrap();
        let placement = generator.structure_starts().placement(env);
        let mut found = BTreeSet::new();
        for z in -RADIUS..=RADIUS {
            for x in -RADIUS..=RADIUS {
                if placement.is_structure_chunk(set, x, z)
                    && !FORTRESSES.contains(&(seed, x, z))
                    && let Some((line, _)) = start_line(&generator, ChunkPos::new(x, z))
                {
                    found.insert(line);
                }
            }
        }
        let expected: BTreeSet<String> = STARTS
            .iter()
            .filter(|(s, line)| {
                let chunk = parse_chunk(line);
                *s == seed && chunk.x.abs() <= RADIUS && chunk.z.abs() <= RADIUS
            })
            .map(|(_, line)| (*line).to_owned())
            .collect();
        assert_eq!(found, expected, "seed {seed}");
    }
}

/// One decorated case: `writes` holds `(chunk x, chunk z, writes, hash)` of the bastion per
/// decorated chunk (the oracle's `G` lines); `structures` is the centre's `structures`
/// compound hash (`K`); `entities` the centre's saved entities as `(count, hash)` (`N`). Only
/// the count is compared: the piglins, brutes and hoglins are stored from their templates as
/// loaded, without vanilla's `finalizeSpawn` (equipment rolls, the brute's axe) or the keys
/// their save adds, which are M12b's structure mob details.
struct Case {
    seed: i64,
    chunk: (i32, i32),
    writes: &'static [(i32, i32, u32, i64)],
    structures: i64,
    entities: (usize, i64),
}

/// One start of each variant per seed (units, hoglin stable, treasure, bridge), from the
/// official jar's `structure-blocks-nether-<seed>.txt`.
const CASES: &[Case] = &[
    Case {
        seed: 0,
        chunk: (-38, -16),
        writes: &[
            (-38, -16, 5585, -2_959_483_941_865_557_511),
            (-37, -16, 6478, -7_639_532_603_232_746_853),
            (-39, -15, 12_260, -1_212_013_883_656_036_043),
            (-38, -15, 6267, 4_444_139_831_007_919_170),
            (-37, -15, 6788, -5_702_785_657_234_953_355),
        ],
        structures: 6_603_654_245_693_060_867,
        entities: (2, 453_204_200_017_329_336),
    },
    Case {
        seed: 0,
        chunk: (-27, -10),
        writes: &[
            (-28, -11, 9649, 7_261_061_605_039_580_377),
            (-27, -11, 10_317, -5_413_561_217_211_862_065),
            (-26, -11, 2961, -451_095_476_943_801_158),
            (-28, -10, 290, 208_540_053_127_726_614),
            (-27, -10, 545, -4_739_554_407_965_792_031),
            (-26, -10, 194, -3_466_979_509_466_552_966),
        ],
        structures: -2_025_045_536_950_691_472,
        entities: (0, -3_750_763_034_362_895_579),
    },
    Case {
        seed: 0,
        chunk: (62, 32),
        writes: &[
            (61, 31, 10_941, 7_172_084_350_364_099_889),
            (62, 31, 13_273, 2_056_886_132_984_650_835),
            (63, 31, 13_702, -8_063_238_523_606_736_596),
            (61, 32, 1728, -1_034_486_655_402_925_519),
            (62, 32, 704, 6_445_502_812_726_969_850),
            (63, 32, 768, 1_705_280_416_427_620_478),
        ],
        structures: -4_609_803_709_945_129_146,
        entities: (0, -3_750_763_034_362_895_579),
    },
    Case {
        seed: 0,
        chunk: (11, -14),
        writes: &[
            (10, -15, 9743, -5_671_957_092_917_374_527),
            (11, -15, 14_527, -8_554_473_846_891_770_284),
            (12, -15, 14_081, -2_610_695_654_451_718_350),
            (11, -14, 2596, -7_596_375_086_674_237_651),
            (12, -14, 2151, -4_943_429_852_091_269_324),
            (11, -13, 1618, -6_113_441_610_473_518_146),
            (12, -13, 1030, -3_833_196_947_069_192_429),
        ],
        structures: 3_555_005_558_054_016_637,
        entities: (1, -383_961_670_312_973_615),
    },
    Case {
        seed: 1_234_567,
        chunk: (88, 4),
        writes: &[
            (87, 3, 5471, 1_778_993_684_276_367_143),
            (88, 3, 114, -902_827_756_412_944_413),
        ],
        structures: -6_308_681_755_230_482_018,
        entities: (0, -3_750_763_034_362_895_579),
    },
    Case {
        seed: 1_234_567,
        chunk: (17, -93),
        writes: &[
            (16, -94, 9932, -3_089_481_595_143_302_361),
            (17, -94, 10_215, 199_173_903_447_008_714),
            (18, -94, 2805, -8_394_501_254_738_480_285),
            (16, -93, 301, 7_836_141_566_979_720_749),
            (17, -93, 548, -8_249_332_935_507_696_828),
            (18, -93, 180, 665_741_317_768_228_225),
        ],
        structures: -6_622_377_869_493_498_146,
        entities: (0, -3_750_763_034_362_895_579),
    },
    Case {
        seed: 1_234_567,
        chunk: (-10, -53),
        writes: &[
            (-10, -54, 1080, -6_745_900_798_604_964_954),
            (-9, -54, 1831, 1_548_998_820_390_827_520),
            (-11, -53, 13_125, 5_703_146_731_876_922_313),
            (-10, -53, 10_692, 8_578_484_949_118_124_975),
            (-9, -53, 15_515, -2_586_584_872_367_965_605),
            (-11, -52, 13_386, 2_895_209_800_872_111_962),
            (-10, -52, 7858, 7_844_757_328_526_907_100),
            (-9, -52, 10_390, -9_161_447_293_452_353_028),
        ],
        structures: -1_187_457_811_313_079_430,
        entities: (0, -3_750_763_034_362_895_579),
    },
    Case {
        seed: 1_234_567,
        chunk: (-39, 4),
        writes: &[
            (-40, 3, 14_587, -1_333_290_389_682_870_230),
            (-39, 3, 2965, -3_481_897_382_924_423_802),
            (-38, 3, 1893, 1_596_094_557_211_434_925),
            (-40, 4, 10_039, 8_482_380_872_075_429_791),
            (-39, 4, 44, 701_946_366_838_027_090),
            (-40, 5, 620, -7_190_804_216_403_379_915),
        ],
        structures: 666_751_558_398_790_263,
        entities: (0, -3_750_763_034_362_895_579),
    },
];

/// The oracle's `N` recipe: FNV-1a over the sorted canonical SNBT lines (`UUID` stripped).
fn entity_hash(entities: &[plank_nbt::Compound]) -> (usize, i64, Vec<String>) {
    let mut lines: Vec<String> = entities
        .iter()
        .map(|entity| {
            let mut entity = entity.clone();
            entity.remove("UUID");
            canonical_snbt(&Tag::Compound(entity))
        })
        .collect();
    lines.sort();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in lines.join("\n").bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    (lines.len(), hash.cast_signed(), lines)
}

fn check(case: &Case) {
    let generator = nether_generator(case.seed);
    let dimension = dimension_type("minecraft:the_nether").unwrap();
    let center = ChunkPos::new(case.chunk.0, case.chunk.1);
    let label = format!("seed {} chunk {:?}", case.seed, case.chunk);
    let mut trace = Trace::default();
    let chunks = generator.decorate_around(center, dimension, Some(&mut trace), "", None);

    let writes: Vec<(i32, i32, u32, i64)> = trace
        .entries
        .iter()
        .filter(|(_, id, writes, _)| *writes > 0 && id == BASTION)
        .map(|(entry, _, writes, hash)| {
            let chunk = parse_chunk(entry);
            (chunk.x, chunk.z, *writes, *hash)
        })
        .collect();
    assert_eq!(writes, case.writes, "{label}: bastion writes");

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
        case.structures,
        "{label}: structures compound"
    );

    let (count, _hash, lines) = entity_hash(&chunks.get(&center).unwrap().entities);
    assert_eq!(
        count,
        case.entities.0,
        "{label}: entities\nPLANK {}",
        lines.join("\nPLANK ")
    );
}

#[test]
fn decorated_bastions_match_the_official_server() {
    for case in CASES {
        check(case);
    }
}
