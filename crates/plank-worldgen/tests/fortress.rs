//! Nether fortresses against the official 26.3 server (M12, package SF).
//!
//! Starts: every fortress start within 128 chunks of the origin for seeds 0 and 1234567, as
//! piece count, box and the canonical hash of the start tag; and a fortress start at every
//! `nether_complexes` hit there whose weighted draw picks the fortress first. Blocks: the
//! decorated 3×3 around one fortress per seed, comparing the fortress's own writes per chunk
//! and the centre's `structures` compound and block entities, plus two 3×3s centred on a
//! corridor chest and a blaze spawner. The whole decorated chunks (nether features included)
//! are compared in `full_chunk.rs`.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use plank_data::dimension::dimension_type;
use plank_game::loot::random::RandomSource;
use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_worldgen::feature::level::Trace;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};
use plank_worldgen::structure::large_feature_random;
use plank_worldgen::structure::nbt::{canonical_hash, canonical_snbt, piece_tag, start_tag};

const FORTRESS: &str = "minecraft:fortress";

/// The oracle's `ST` lines (`structure-starts-nether-<seed>.txt`): start chunk, piece count,
/// box and start tag hash.
const STARTS: &[(i64, &str)] = &[
    (
        0,
        "45 -122 129 612 48 -2048 838 90 -1847 7694920638515135605",
    ),
    (
        0,
        "122 -121 98 1882 48 -2013 2068 72 -1818 4037598628038104186",
    ),
    (
        0,
        "-41 -120 141 -756 48 -1971 -564 72 -1825 -3314403372877482502",
    ),
    (
        0,
        "-63 -116 118 -1053 48 -1975 -880 86 -1734 -974205402630074555",
    ),
    (
        0,
        "-24 -115 114 -503 48 -1904 -267 81 -1754 3497064125356734477",
    ),
    (
        0,
        "-121 -107 129 -2010 48 -1789 -1825 72 -1590 6564677576875828480",
    ),
    (
        0,
        "-64 -106 91 -1067 48 -1774 -957 85 -1617 -3072469395039891863",
    ),
    (
        0,
        "-106 -102 56 -1772 48 -1758 -1610 65 -1510 6266194938983758590",
    ),
    (
        0,
        "66 -102 95 1005 48 -1650 1163 92 -1528 26468676741912709",
    ),
    (
        0,
        "109 -100 139 1687 48 -1714 1859 86 -1484 1105773354362354515",
    ),
    (
        0,
        "-106 -81 146 -1806 48 -1359 -1598 84 -1192 -9169748064242453140",
    ),
    (
        0,
        "54 -79 144 759 48 -1376 950 87 -1198 -2309974375183355109",
    ),
    (
        0,
        "38 -74 156 494 48 -1273 649 79 -1092 -662314348529181706",
    ),
    (0, "8 -65 136 12 48 -1111 187 72 -986 -8851171096253693209"),
    (
        0,
        "126 -63 94 1965 48 -1097 2138 75 -892 -6473619090966216864",
    ),
    (0, "-12 -52 63 -305 50 -850 -77 67 -703 583353119500842858"),
    (
        0,
        "-32 -45 64 -620 48 -814 -408 75 -628 3913501700855981079",
    ),
    (
        0,
        "-103 -40 56 -1655 48 -679 -1525 98 -529 -8073177837463573644",
    ),
    (
        0,
        "83 -39 157 1259 48 -748 1450 74 -512 -8891925798161891002",
    ),
    (0, "4 -36 45 66 54 -581 192 69 -453 8623482748506757508"),
    (0, "33 -36 147 415 48 -684 594 79 -491 4844291230625953590"),
    (
        0,
        "127 -36 150 2008 48 -639 2150 77 -458 1830909687621346504",
    ),
    (
        0,
        "-105 -24 135 -1799 48 -502 -1551 83 -286 -7227500391577820666",
    ),
    (
        0,
        "-76 -24 137 -1320 48 -415 -1123 83 -273 -2651444652201211019",
    ),
    (0, "95 -6 168 1419 48 -140 1639 76 22 -9045397237505882795"),
    (0, "-96 1 52 -1631 50 -92 -1443 69 82 -6335842811590137425"),
    (0, "15 2 129 157 48 26 356 81 154 -4569177619284156187"),
    (0, "-77 8 131 -1344 48 121 -1109 75 246 8080118276345799833"),
    (0, "46 9 168 635 48 62 853 78 272 5933341281688074222"),
    (0, "82 15 147 1238 48 155 1437 85 359 8039404592223669434"),
    (0, "-39 18 145 -738 48 185 -585 72 399 -5928205495889638862"),
    (0, "73 20 52 1056 49 207 1214 68 412 -296812459359850576"),
    (0, "-45 29 135 -806 48 346 -647 77 530 5109466223287584896"),
    (0, "-92 32 85 -1588 48 468 -1405 67 616 5224748447895041874"),
    (
        0,
        "-114 33 153 -1918 48 415 -1745 79 612 -8713741307412850303",
    ),
    (0, "0 44 161 -90 48 648 105 84 832 5604440234539829898"),
    (0, "-20 46 137 -352 48 622 -204 83 833 -7336068319434603037"),
    (
        0,
        "-54 55 125 -961 48 869 -736 85 1009 -7678914224687642331",
    ),
    (
        0,
        "-103 64 145 -1772 48 912 -1526 73 1141 -1097478641593236685",
    ),
    (0, "118 66 17 1771 48 1058 2003 65 1085 6886082034670181824"),
    (
        0,
        "-18 67 148 -400 48 1047 -189 85 1173 -2983183817822776616",
    ),
    (0, "36 82 115 569 48 1255 690 91 1428 -5441915862965654150"),
    (
        0,
        "-63 83 79 -1078 48 1303 -893 76 1450 -2375415613589329553",
    ),
    (
        0,
        "-119 88 160 -2016 48 1313 -1783 79 1530 -8292444310757814104",
    ),
    (
        0,
        "-108 90 133 -1811 48 1371 -1612 82 1568 -5700659070171402006",
    ),
    (
        0,
        "102 90 111 1602 48 1315 1743 75 1556 -8057703737290964249",
    ),
    (
        0,
        "119 96 119 1873 48 1454 2020 83 1655 6103924727261328468",
    ),
    (
        0,
        "-11 97 143 -284 48 1458 -58 83 1668 -4889701940498219337",
    ),
    (
        0,
        "122 108 118 1908 48 1647 2063 84 1843 9129143356814833553",
    ),
    (
        0,
        "-73 111 168 -1238 48 1763 -1064 85 1891 -6403154260902278716",
    ),
    (
        0,
        "72 112 97 1114 48 1741 1263 72 1908 -1962465299387196357",
    ),
    (0, "40 114 140 558 48 1792 744 78 1932 1321769816129879664"),
    (0, "6 115 153 45 48 1728 195 87 1957 -2767829295552333667"),
    (
        0,
        "86 125 143 1332 48 1886 1452 73 2104 6767463470422050015",
    ),
    (
        1_234_567,
        "-105 -127 177 -1762 48 -2118 -1567 72 -1921 -842033136115557829",
    ),
    (
        1_234_567,
        "44 -124 118 592 48 -2034 822 76 -1880 -621669163871181111",
    ),
    (
        1_234_567,
        "69 -124 69 1028 48 -1982 1219 72 -1867 -9039131789563834136",
    ),
    (
        1_234_567,
        "-40 -120 184 -704 48 -2023 -512 75 -1835 -7562526767533630352",
    ),
    (
        1_234_567,
        "18 -115 118 241 48 -1884 354 76 -1724 4891263635792683843",
    ),
    (
        1_234_567,
        "121 -115 139 1929 48 -1948 2065 84 -1775 9001659647683249955",
    ),
    (
        1_234_567,
        "-15 -113 52 -317 48 -1852 -125 65 -1693 2293418905264274012",
    ),
    (
        1_234_567,
        "99 -113 52 1529 48 -1872 1701 71 -1691 7116653501852590743",
    ),
    (
        1_234_567,
        "98 -101 39 1549 50 -1673 1686 69 -1556 2661603565131573724",
    ),
    (
        1_234_567,
        "29 -78 40 420 53 -1267 544 69 -1164 -6184253519822448993",
    ),
    (
        1_234_567,
        "7 -71 142 -2 48 -1206 211 78 -1020 8057534113768433813",
    ),
    (
        1_234_567,
        "-34 -66 148 -656 48 -1126 -445 79 -973 -2984921613260589055",
    ),
    (
        1_234_567,
        "86 -63 116 1313 48 -1084 1455 77 -951 -9008798994355867154",
    ),
    (
        1_234_567,
        "125 -59 135 1884 48 -1057 2110 72 -850 -8296750213019630119",
    ),
    (
        1_234_567,
        "-68 -49 145 -1196 48 -848 -990 79 -669 4992292164502040944",
    ),
    (
        1_234_567,
        "3 -48 148 -25 48 -818 164 82 -684 -2200253563397417850",
    ),
    (
        1_234_567,
        "-125 -44 114 -2070 48 -815 -1895 78 -625 -5040373061593769680",
    ),
    (
        1_234_567,
        "64 -43 43 954 48 -764 1116 67 -628 4282155873381063216",
    ),
    (
        1_234_567,
        "-41 -36 135 -730 48 -639 -545 79 -461 4513325559478895540",
    ),
    (
        1_234_567,
        "43 -35 127 651 48 -632 805 77 -447 -7577430786919588234",
    ),
    (
        1_234_567,
        "-47 -25 164 -877 48 -496 -637 83 -284 -2470442642194559938",
    ),
    (
        1_234_567,
        "-26 -24 128 -516 48 -449 -294 66 -286 -8793039709049363641",
    ),
    (
        1_234_567,
        "-91 -13 43 -1545 48 -246 -1339 69 -122 3972265096196496820",
    ),
    (
        1_234_567,
        "2 -7 141 -40 48 -208 112 72 -1 1020778555766437148",
    ),
    (
        1_234_567,
        "72 -7 141 1060 48 -213 1281 77 16 -2678789133553310001",
    ),
    (
        1_234_567,
        "-77 0 122 -1344 48 -44 -1203 90 106 3452603533713870377",
    ),
    (
        1_234_567,
        "12 7 134 103 48 -1 310 86 217 -5718938106185007811",
    ),
    (
        1_234_567,
        "126 7 130 1919 48 -14 2132 86 148 4338945522511592560",
    ),
    (
        1_234_567,
        "35 10 41 516 49 84 659 68 227 -7620493796861432375",
    ),
    (
        1_234_567,
        "-103 11 133 -1746 48 113 -1538 83 280 3047983106603262209",
    ),
    (
        1_234_567,
        "-25 12 159 -413 48 79 -272 86 281 -8237892000744490424",
    ),
    (
        1_234_567,
        "-77 30 59 -1327 48 367 -1104 69 596 1211552696475720242",
    ),
    (
        1_234_567,
        "-102 33 138 -1709 48 463 -1514 78 640 4647341289862431748",
    ),
    (
        1_234_567,
        "118 35 135 1799 48 448 2016 78 639 -8671075461499345075",
    ),
    (
        1_234_567,
        "15 39 129 128 48 505 357 76 697 -6718000817145730079",
    ),
    (
        1_234_567,
        "-124 40 132 -2054 48 532 -1863 72 732 6688946333867151663",
    ),
    (
        1_234_567,
        "71 40 114 1129 48 560 1258 80 755 7647337397651368033",
    ),
    (
        1_234_567,
        "-6 48 132 -197 48 671 -4 79 834 5776414756728104418",
    ),
    (
        1_234_567,
        "-6 57 114 -214 48 884 26 77 1041 -6086978379493966172",
    ),
    (
        1_234_567,
        "34 65 68 432 48 1042 672 72 1168 -5794112564824280118",
    ),
    (
        1_234_567,
        "-49 66 151 -848 48 948 -665 77 1111 8313363244572786192",
    ),
    (
        1_234_567,
        "83 66 107 1202 48 973 1439 84 1176 -5314214469191880588",
    ),
    (
        1_234_567,
        "-102 67 56 -1631 48 1003 -1516 69 1165 1359852273580905432",
    ),
    (
        1_234_567,
        "119 69 87 1853 48 1040 2019 76 1232 -7251476705265091359",
    ),
    (
        1_234_567,
        "-114 76 116 -1862 48 1192 -1725 77 1345 3141353610195863705",
    ),
    (
        1_234_567,
        "32 86 138 448 48 1269 626 72 1498 -6761134216669345144",
    ),
    (
        1_234_567,
        "-70 88 126 -1208 48 1326 -1000 90 1523 -7328852475995884202",
    ),
    (
        1_234_567,
        "92 91 113 1376 48 1399 1589 79 1542 5118456396086647781",
    ),
    (
        1_234_567,
        "-16 95 147 -297 48 1476 -137 76 1638 960916997280271475",
    ),
    (
        1_234_567,
        "-41 99 130 -706 48 1559 -534 72 1700 2230212800487745382",
    ),
    (
        1_234_567,
        "113 100 146 1718 48 1498 1900 90 1715 1005388135291022615",
    ),
    (
        1_234_567,
        "60 102 156 835 48 1544 1089 75 1761 8452690380900274252",
    ),
    (
        1_234_567,
        "-51 111 132 -917 48 1662 -777 83 1887 1184153969331204136",
    ),
    (
        1_234_567,
        "18 115 140 220 48 1732 380 91 1954 6728894780909559092",
    ),
    (
        1_234_567,
        "-64 123 128 -1137 48 1843 -901 83 2029 -6423977741259160217",
    ),
    (
        1_234_567,
        "117 125 156 1847 48 1923 1990 72 2111 -3006017275983004099",
    ),
];

fn nether_generator(seed: i64) -> NoiseChunkGenerator {
    NoiseChunkGenerator::new(seed, GeneratorSpec::nether().unwrap())
        .unwrap()
        .with_structures(true)
}

/// The fortress generated directly at `chunk` (without the set's weighted draw). With
/// `FORTRESS_DUMP` set, prints a `PH`-like line per piece.
fn fortress_line(generator: &NoiseChunkGenerator, chunk: ChunkPos) -> Option<String> {
    let env = generator.structure_env();
    let structure = env.registry.structure(FORTRESS).unwrap();
    let start = structure.generate(&env, chunk, 0);
    if !start.is_valid() {
        return None;
    }
    if std::env::var_os("FORTRESS_DUMP").is_some() {
        for (index, piece) in start.pieces.iter().enumerate() {
            let tag = Tag::Compound(piece_tag(piece.as_ref()));
            println!(
                "PH {} {} {index} {} {:?} {}",
                chunk.x,
                chunk.z,
                piece.header().kind,
                piece.bbox().to_array(),
                canonical_hash(&tag).cast_signed()
            );
        }
    }
    let bbox = start.bbox().unwrap().to_array();
    let hash = canonical_hash(&Tag::Compound(start_tag(&start))).cast_signed();
    Some(format!(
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
    ))
}

fn parse_chunk(line: &str) -> ChunkPos {
    let mut parts = line.split_whitespace();
    let x = parts.next().unwrap().parse().unwrap();
    let z = parts.next().unwrap().parse().unwrap();
    ChunkPos::new(x, z)
}

#[test]
fn starts_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for seed in [0, 1_234_567] {
        let generator = nether_generator(seed);
        let mut failures = Vec::new();
        for (_, expected) in STARTS.iter().filter(|(s, _)| *s == seed) {
            let chunk = parse_chunk(expected);
            let actual = fortress_line(&generator, chunk);
            if actual.as_deref() != Some(*expected) {
                failures.push(format!("expected {expected}\nactual   {actual:?}"));
            }
        }
        assert!(failures.is_empty(), "seed {seed}:\n{}", failures.join("\n"));
    }
}

/// The oracle starts are found through the start cache too (the set walk), and every
/// `nether_complexes` hit whose weighted draw picks the fortress first holds an oracle start.
/// (Hits that draw the bastion first hold a fortress only when the bastion is invalid there.)
#[test]
fn fortress_first_hits_hold_oracle_starts() {
    plank_mojang::testing::install_templates().expect("official server jar");
    const RADIUS: i32 = 128;
    for seed in [0, 1_234_567] {
        let generator = nether_generator(seed);
        let env = generator.structure_env();
        let set = env.registry.set("minecraft:nether_complexes").unwrap();
        let index = env.registry.structure(FORTRESS).unwrap().index;
        let placement = generator.structure_starts().placement(env);
        let expected: Vec<ChunkPos> = STARTS
            .iter()
            .filter(|(s, _)| *s == seed)
            .map(|(_, line)| parse_chunk(line))
            .collect();
        let mut fortress_first = 0;
        for z in -RADIUS..=RADIUS {
            for x in -RADIUS..=RADIUS {
                let chunk = ChunkPos::new(x, z);
                if !placement.is_structure_chunk(set, x, z) {
                    assert!(!expected.contains(&chunk), "seed {seed} {chunk:?}: no hit");
                    continue;
                }
                if large_feature_random(seed, chunk).next_int_bounded(5) < 2 {
                    fortress_first += 1;
                    assert!(
                        expected.contains(&chunk),
                        "seed {seed} {chunk:?}: extra start"
                    );
                }
            }
        }
        assert!(fortress_first > 20, "seed {seed}: {fortress_first}");
        for chunk in expected {
            assert!(
                generator
                    .structure_starts()
                    .start(&env, chunk, index)
                    .is_some(),
                "seed {seed} {chunk:?}: not in the start cache"
            );
        }
    }
}

/// One decorated case: `writes` holds `(chunk x, chunk z, writes, hash)` of the fortress per
/// decorated chunk (the oracle's `G` lines); `structures` is the centre's `structures`
/// compound hash (`K`); `block_entities` the centre's block entities (`E`) as world position
/// and canonical SNBT without `id`, `x`, `y`, `z` and `components`.
struct Case {
    seed: i64,
    chunk: (i32, i32),
    writes: &'static [(i32, i32, u32, i64)],
    structures: i64,
    block_entities: &'static [((i32, i32, i32), &'static str)],
}

/// From the official jar's `structure-blocks-nether-<seed>.txt` (case 4 of each seed), and two
/// extra cases centred on a corridor chest and a monster throne's spawner.
const CASES: &[Case] = &[
    Case {
        seed: 0,
        chunk: (15, 2),
        writes: &[
            (15, 1, 2140, 2_188_638_369_051_233_513),
            (16, 1, 913, -7_457_124_412_496_393_200),
            (15, 2, 2643, 6_083_979_944_368_989_913),
            (16, 2, 4399, -183_734_223_965_277_164),
            (15, 3, 1767, 9_197_695_298_080_848_625),
            (16, 3, 6166, -5_854_868_479_036_718_996),
        ],
        structures: -4_393_512_710_541_890_802,
        block_entities: &[],
    },
    Case {
        seed: 1_234_567,
        chunk: (2, -7),
        writes: &[
            (2, -8, 774, 608_044_034_402_773_028),
            (2, -7, 906, 1_828_178_822_270_773_794),
            (3, -7, 1019, 6_437_996_957_284_700_493),
            (1, -6, 22, 5_529_627_425_683_705_557),
            (2, -6, 1914, 5_395_012_957_130_343_567),
            (3, -6, 794, 5_571_982_546_943_719_001),
        ],
        structures: -6_174_198_484_812_019_543,
        block_entities: &[],
    },
    Case {
        seed: 0,
        chunk: (20, 4),
        writes: &[
            (19, 3, 3643, -4_079_522_524_767_266_377),
            (20, 3, 2501, 1_545_620_868_891_676),
            (21, 3, 1741, 5_224_969_451_143_052_064),
            (19, 4, 1917, 227_648_811_859_958_237),
            (20, 4, 1337, -1_331_161_695_721_369_542),
            (21, 4, 1560, -3_861_787_458_727_020_294),
            (20, 5, 1187, -2_933_061_502_038_908_006),
            (21, 5, 683, -7_924_734_055_103_324_763),
        ],
        structures: 4_536_038_539_113_967_683,
        block_entities: &[(
            (320, 75, 64),
            "{LootTable:\"minecraft:chests/nether_bridge\",LootTableSeed:1069160516443012791L}",
        )],
    },
    Case {
        seed: 0,
        chunk: (18, 1),
        writes: &[
            (17, 1, 1415, -3_282_807_066_271_703_620),
            (18, 1, 3220, -6_170_348_533_675_122_086),
            (19, 1, 2141, -7_214_146_960_474_494_014),
            (17, 2, 2672, -6_129_302_289_031_023_654),
            (18, 2, 804, -4_883_702_527_641_120_676),
            (19, 2, 3135, -8_826_416_517_876_194_889),
        ],
        structures: 4_536_038_539_113_967_683,
        block_entities: &[(
            (298, 76, 30),
            "{Delay:20s,MaxNearbyEntities:6s,MaxSpawnDelay:800s,MinSpawnDelay:200s,\
             RequiredPlayerRange:16s,SpawnCount:4s,SpawnData:{entity:{id:\"minecraft:blaze\"}},\
             SpawnPotentials:[],SpawnRange:4s}",
        )],
    },
];

fn check(case: &Case) -> Vec<String> {
    let generator = nether_generator(case.seed);
    let dimension = dimension_type("minecraft:the_nether").unwrap();
    let center = ChunkPos::new(case.chunk.0, case.chunk.1);
    let label = format!("seed {} chunk {:?}", case.seed, case.chunk);
    let mut trace = Trace::default();
    let chunks = generator.decorate_around(center, dimension, Some(&mut trace), "", None);
    let mut failures = Vec::new();

    let writes: Vec<(i32, i32, u32, i64)> = trace
        .entries
        .iter()
        .filter(|(_, id, writes, _)| *writes > 0 && id == FORTRESS)
        .map(|(entry, _, writes, hash)| {
            let chunk = parse_chunk(entry);
            (chunk.x, chunk.z, *writes, *hash)
        })
        .collect();
    if writes != case.writes {
        failures.push(format!(
            "{label}: fortress writes\nexpected {:?}\nactual   {writes:?}",
            case.writes
        ));
    }

    let mut structures = generator.structures_tag(center);
    if let Some(references) = structures.compound_mut("References") {
        references.retain(|_, tag| {
            if let Tag::LongArray(values) = tag {
                values.sort_unstable();
            }
            true
        });
    }
    let hash = canonical_hash(&Tag::Compound(structures)).cast_signed();
    if hash != case.structures {
        failures.push(format!("{label}: structures compound {hash}"));
    }

    let proto = chunks.get(&center).unwrap();
    let mut block_entities: Vec<((i32, i32, i32), String)> = proto
        .chunk
        .block_entities()
        .live()
        .iter()
        .map(|(pos, entity)| {
            let mut nbt = entity.nbt.clone();
            for key in ["id", "x", "y", "z", "components"] {
                nbt.remove(key);
            }
            // Vanilla does not save the items of a container that still has a loot table.
            if nbt.get("Items") == Some(&Tag::List(Vec::new())) {
                nbt.remove("Items");
            }
            (
                (
                    center.x * 16 + i32::from(pos.x),
                    pos.y,
                    center.z * 16 + i32::from(pos.z),
                ),
                canonical_snbt(&Tag::Compound(nbt)),
            )
        })
        .collect();
    block_entities.sort();
    let expected: Vec<((i32, i32, i32), String)> = case
        .block_entities
        .iter()
        .map(|(pos, snbt)| (*pos, (*snbt).to_owned()))
        .collect();
    if block_entities != expected {
        failures.push(format!(
            "{label}: block entities
expected {expected:?}
actual   {block_entities:?}"
        ));
    }
    failures
}

#[test]
fn decorated_fortresses_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let failures: Vec<String> = CASES.iter().flat_map(check).collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
