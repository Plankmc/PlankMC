//! Nether fossils and nether ruined portals against the official 26.3 server (M12, package
//! SN).
//!
//! Starts: every nether ruined portal start within 128 chunks of the origin, and the nether
//! fossil starts within 48 chunks as a count and a hash of their sorted lines (piece count, box
//! and the canonical hash of the start tag), for seeds 0 and 1234567, with no start at the
//! other placement hits in that square. The oracle's full pieces of two fossils and two
//! portals are compared as canonical SNBT. Beards: the fossil's `beard_thin` around two
//! fossils. Blocks: the decorated 3×3 around each of those starts, comparing the structure's
//! own writes per chunk (a fossil writes its whole box from every chunk it touches; a portal
//! writes once, from its centre chunk) and its `structures` compound (with the fortresses that
//! reach two of the centres). The whole decorated chunks are compared in `full_chunk.rs`.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use plank_data::dimension::dimension_type;
use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_worldgen::feature::level::Trace;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};
use plank_worldgen::structure::nbt::{canonical_hash, canonical_snbt, piece_tag, start_tag};

const FOSSIL: &str = "minecraft:nether_fossil";
const PORTAL: &str = "minecraft:ruined_portal_nether";

/// The oracle's `ST` lines of the nether ruined portals (`structure-starts-nether-<seed>.txt`,
/// radius 128): start chunk, piece count, box and start tag hash.
const PORTAL_STARTS: &[(i64, &str)] = &[
    (0, "55 -119 1 880 31 -1912 888 42 -1904 -612222012620748329"),
    (0, "8 -111 1 128 92 -1776 136 98 -1768 7012183162958977621"),
    (
        0,
        "-75 -104 1 -1197 27 -1653 -1189 35 -1640 8561386848155809769",
    ),
    (
        0,
        "-29 -103 1 -454 27 -1648 -445 34 -1640 -6623556886313566537",
    ),
    (
        0,
        "-116 -97 1 -1854 29 -1544 -1848 38 -1535 6326622886072851889",
    ),
    (
        0,
        "91 -97 1 1457 94 -1552 1465 101 -1543 -5826135162940062519",
    ),
    (
        0,
        "-116 -79 1 -1856 27 -1264 -1845 34 -1255 4709332929603034505",
    ),
    (0, "56 -77 1 896 31 -1232 911 46 -1217 386448183287146894"),
    (
        0,
        "-34 -70 1 -542 51 -1132 -533 58 -1121 7551938447285179372",
    ),
    (0, "6 -69 1 98 27 -1115 104 36 -1106 2190208225975065983"),
    (
        0,
        "91 -66 1 1457 38 -1047 1465 45 -1038 4330356000217147672",
    ),
    (
        0,
        "-56 -64 1 -890 58 -1023 -885 67 -1018 -8396379007146458850",
    ),
    (0, "125 -57 1 2001 29 -922 2009 36 -913 3098464167373079017"),
    (0, "64 -38 1 1024 27 -600 1032 38 -592 798743965848314647"),
    (0, "14 -28 1 225 29 -448 232 37 -440 -2608937883572821009"),
    (
        0,
        "-66 -26 1 -1066 28 -416 -1056 43 -401 843942483659618912",
    ),
    (0, "-17 -24 1 -272 27 -384 -264 35 -377 8307721737384690318"),
    (
        0,
        "-113 -23 1 -1808 27 -375 -1800 35 -368 3940115800825205961",
    ),
    (0, "104 -23 1 1664 28 -368 1672 36 -361 3505288609459280193"),
    (0, "-22 6 1 -352 28 88 -344 34 96 -7304131816222836028"),
    (0, "91 7 1 1456 27 112 1467 34 121 -5646845834522173951"),
    (0, "-103 8 1 -1648 29 136 -1640 35 144 -2914255803498244059"),
    (0, "62 8 1 984 28 128 992 39 136 -4093280656586315740"),
    (0, "20 9 1 320 44 136 328 50 144 -8076216342961184325"),
    (0, "-63 14 1 -1019 48 224 -1008 55 233 5027408317947397095"),
    (0, "89 47 1 1424 28 753 1432 36 760 4448231751223717704"),
    (0, "0 48 1 3 29 766 11 37 779 -164786391782936008"),
    (0, "-105 50 1 -1687 27 800 -1680 35 808 876906386582306754"),
    (0, "61 52 1 978 29 831 987 36 842 3037659873407383219"),
    (0, "-80 60 1 -1279 30 960 -1266 38 968 7075574947711749647"),
    (0, "-39 61 1 -632 31 976 -624 37 984 5125283182506207411"),
    (
        0,
        "-97 82 1 -1538 51 1312 -1525 59 1320 -9144457236774550360",
    ),
    (0, "-60 83 1 -959 27 1328 -950 34 1336 -5596035011786099378"),
    (0, "104 86 1 1665 30 1376 1674 37 1384 -5231443510008904917"),
    (0, "120 92 1 1921 27 1481 1929 34 1490 1429251389509500671"),
    (0, "56 93 1 889 61 1488 896 69 1496 5809467218069183337"),
    (0, "-22 95 1 -357 31 1520 -352 40 1525 5912649171593976784"),
    (0, "21 102 1 333 31 1635 348 46 1645 434276540909034605"),
    (
        0,
        "-110 121 1 -1759 61 1936 -1750 70 1942 6248032448735507371",
    ),
    (0, "51 122 1 824 29 1952 832 35 1960 5442258843464777263"),
    (0, "-33 123 1 -529 29 1969 -523 35 1973 2463144759827707394"),
    (
        0,
        "-65 125 1 -1039 70 1990 -1031 77 1999 2130622602924542949",
    ),
    (
        1_234_567,
        "56 -117 1 906 28 -1872 915 35 -1864 6083392643591298128",
    ),
    (
        1_234_567,
        "-31 -114 1 -495 27 -1824 -486 34 -1813 -4648233429055515786",
    ),
    (
        1_234_567,
        "-70 -112 1 -1131 35 -1792 -1120 42 -1783 -8274575553486334780",
    ),
    (
        1_234_567,
        "99 -112 1 1585 62 -1792 1594 69 -1781 6152343857596515767",
    ),
    (
        1_234_567,
        "-108 -103 1 -1729 29 -1643 -1723 35 -1639 -1571363188130135922",
    ),
    (
        1_234_567,
        "16 -100 1 257 59 -1605 262 68 -1600 8200753158434760883",
    ),
    (
        1_234_567,
        "125 -96 1 2008 42 -1536 2016 48 -1528 -6298138159406119642",
    ),
    (
        1_234_567,
        "-117 -79 1 -1871 28 -1264 -1862 35 -1256 443155307774652378",
    ),
    (
        1_234_567,
        "12 -75 1 206 31 -1200 219 39 -1192 -1148965476309487553",
    ),
    (
        1_234_567,
        "47 -70 1 744 28 -1120 752 34 -1112 -7869682105606958615",
    ),
    (
        1_234_567,
        "103 -70 1 1649 31 -1120 1658 38 -1109 7323407080169274995",
    ),
    (
        1_234_567,
        "-31 -64 1 -496 27 -1024 -483 35 -1016 -2329213946295846983",
    ),
    (
        1_234_567,
        "-57 -63 1 -902 35 -1008 -893 44 -1002 1311416034537376381",
    ),
    (
        1_234_567,
        "-118 -39 1 -1888 48 -624 -1879 55 -616 861036271875130041",
    ),
    (
        1_234_567,
        "-68 -29 1 -1089 29 -459 -1083 35 -455 3437578503562669115",
    ),
    (
        1_234_567,
        "93 -22 1 1488 77 -352 1492 83 -346 6107341213223602312",
    ),
    (
        1_234_567,
        "-24 -18 1 -393 58 -288 -384 65 -280 5297154792188456933",
    ),
    (
        1_234_567,
        "12 -17 1 191 29 -267 197 35 -263 -2627832843139200945",
    ),
    (
        1_234_567,
        "48 -17 1 768 91 -272 779 98 -263 3219783335152962718",
    ),
    (
        1_234_567,
        "-27 2 1 -424 27 32 -416 33 40 9177445527703410689",
    ),
    (
        1_234_567,
        "98 2 1 1568 31 40 1576 39 47 -240855460543687903",
    ),
    (
        1_234_567,
        "40 12 1 640 27 184 648 33 192 8264718632130522914",
    ),
    (
        1_234_567,
        "17 19 1 274 29 312 280 38 321 -6370445322334432578",
    ),
    (
        1_234_567,
        "-120 20 1 -1920 93 320 -1916 99 326 -4620564539354597717",
    ),
    (
        1_234_567,
        "-66 23 1 -1056 52 368 -1048 60 375 1254458841204348834",
    ),
    (
        1_234_567,
        "-37 44 1 -592 27 696 -584 33 704 2437949136578735670",
    ),
    (
        1_234_567,
        "-102 45 1 -1632 31 721 -1624 39 728 -2698420805910275054",
    ),
    (
        1_234_567,
        "18 45 1 288 29 712 296 40 720 -1820718427400404340",
    ),
    (
        1_234_567,
        "57 46 1 903 29 736 912 38 742 4016850102039554804",
    ),
    (
        1_234_567,
        "-61 56 1 -976 28 904 -968 36 911 -9044448976140495147",
    ),
    (
        1_234_567,
        "101 58 1 1608 27 928 1616 33 936 -2313971780030970498",
    ),
    (
        1_234_567,
        "-68 80 1 -1088 31 1280 -1084 37 1286 -389278386993069076",
    ),
    (
        1_234_567,
        "96 81 1 1535 29 1301 1541 35 1305 -6717613629661412671",
    ),
    (
        1_234_567,
        "122 87 1 1955 31 1390 1963 39 1403 6613894119723735800",
    ),
    (
        1_234_567,
        "4 92 1 65 29 1481 73 36 1490 7935517278151618019",
    ),
    (
        1_234_567,
        "56 94 1 896 29 1510 901 38 1515 -4589306627057058328",
    ),
    (
        1_234_567,
        "-32 99 1 -511 28 1579 -506 37 1584 -3994375172920039645",
    ),
    (
        1_234_567,
        "-105 103 1 -1670 27 1648 -1661 36 1654 -8949324881457268612",
    ),
    (
        1_234_567,
        "-25 120 1 -399 56 1921 -388 63 1930 -6391759748065298636",
    ),
    (
        1_234_567,
        "-103 124 1 -1649 29 1985 -1643 35 1989 8295470812524770362",
    ),
    (
        1_234_567,
        "-79 127 1 -1263 43 2041 -1255 50 2050 7338059434301985138",
    ),
    (
        1_234_567,
        "12 127 1 192 29 2032 200 40 2040 3225902279676265067",
    ),
];

/// The square the fossil scan covers, in chunks around the origin.
const FOSSIL_RADIUS: i32 = 48;

/// Per seed, the number of oracle nether fossil starts in the scan square and the FNV-1a hash of
/// their `ST` lines without the `ST <id> ` prefix, sorted and joined by `\n`.
const FOSSIL_STARTS: &[(i64, usize, i64)] = &[
    (0, 226, -5_650_358_460_393_675_562),
    (1_234_567, 179, -4_125_533_915_247_430_925),
];

/// The oracle's `PC` lines: the canonical SNBT of a start's only piece.
const PIECES: &[(i64, &str, (i32, i32), &str)] = &[
    (
        0,
        "minecraft:nether_fossil",
        (-4, 4),
        "{BB:[I;-51,75,75,-48,78,77],GD:0,O:2,Rot:\"NONE\",TPX:-51,TPY:75,TPZ:75,Template:\"minecraft:nether_fossils/fossil_12\",id:\"minecraft:nefos\"}",
    ),
    (
        0,
        "minecraft:ruined_portal_nether",
        (20, 9),
        "{BB:[I;320,44,136,328,50,144],GD:0,Mirror:\"FRONT_BACK\",O:2,Properties:{air_pocket:0b,cold:0b,mossiness:00000000f,overgrown:0b,replace_with_blackstone:1b,vines:0b},Rotation:\"CLOCKWISE_90\",TPX:320,TPY:44,TPZ:144,Template:\"minecraft:ruined_portal/portal_7\",VerticalPlacement:\"in_nether\",id:\"minecraft:rupo\"}",
    ),
    (
        1_234_567,
        "minecraft:ruined_portal_nether",
        (12, -17),
        "{BB:[I;191,29,-267,197,35,-263],GD:0,Mirror:\"FRONT_BACK\",O:2,Properties:{air_pocket:0b,cold:0b,mossiness:00000000f,overgrown:0b,replace_with_blackstone:1b,vines:0b},Rotation:\"COUNTERCLOCKWISE_90\",TPX:192,TPY:29,TPZ:-272,Template:\"minecraft:ruined_portal/portal_6\",VerticalPlacement:\"in_nether\",id:\"minecraft:rupo\"}",
    ),
    (
        1_234_567,
        "minecraft:nether_fossil",
        (6, 6),
        "{BB:[I;107,67,103,110,71,108],GD:0,O:2,Rot:\"CLOCKWISE_180\",TPX:110,TPY:67,TPZ:108,Template:\"minecraft:nether_fossils/fossil_13\",id:\"minecraft:nefos\"}",
    ),
];

/// The oracle's `BD` lines around two fossils (`structure-beard-nether-<seed>.txt`): the
/// beardifier sampled at x and z = 1, 5, 9, 13 within the chunk and y = 1, 7, ..., 253.
const BEARDS: &[(i64, (i32, i32), &str)] = &[
    (0, (-5, 3), "empty"),
    (0, (-4, 3), "points=688 nonzero=0 1995396465803675877"),
    (0, (-3, 3), "points=688 nonzero=0 1995396465803675877"),
    (0, (-5, 4), "empty"),
    (0, (-4, 4), "points=688 nonzero=48 -5362231017156689538"),
    (0, (-3, 4), "points=688 nonzero=48 -1367847392129120921"),
    (0, (-5, 5), "points=688 nonzero=0 1995396465803675877"),
    (0, (-4, 5), "points=688 nonzero=24 4316996909736783339"),
    (0, (-3, 5), "points=688 nonzero=47 -485181126824098445"),
    (
        1_234_567,
        (5, 5),
        "points=688 nonzero=0 1995396465803675877",
    ),
    (
        1_234_567,
        (6, 5),
        "points=688 nonzero=16 -5416487578617919228",
    ),
    (
        1_234_567,
        (7, 5),
        "points=688 nonzero=12 3642677988278166152",
    ),
    (
        1_234_567,
        (5, 6),
        "points=688 nonzero=0 1995396465803675877",
    ),
    (
        1_234_567,
        (6, 6),
        "points=688 nonzero=64 -8721589662767504393",
    ),
    (
        1_234_567,
        (7, 6),
        "points=688 nonzero=48 8328604522271934239",
    ),
    (
        1_234_567,
        (5, 7),
        "points=688 nonzero=0 1995396465803675877",
    ),
    (
        1_234_567,
        (6, 7),
        "points=688 nonzero=44 -7949824073708700414",
    ),
    (
        1_234_567,
        (7, 7),
        "points=688 nonzero=36 8154100650254562680",
    ),
];

/// One decorated case: `writes` holds `(chunk x, chunk z, writes, hash)` of the structure per
/// decorated chunk (the oracle's `G` lines); `structures` is the centre's `structures`
/// compound hash (`K`).
struct Case {
    seed: i64,
    id: &'static str,
    chunk: (i32, i32),
    writes: &'static [(i32, i32, u32, i64)],
    structures: i64,
}

/// From the official jar's `structure-blocks-nether-<seed>.txt`.
const CASES: &[Case] = &[
    Case {
        seed: 0,
        id: FOSSIL,
        chunk: (-4, 4),
        writes: &[
            (-4, 4, 11, 2_671_998_190_953_776_923),
            (-3, 4, 11, 2_671_998_190_953_776_923),
        ],
        structures: -8_434_219_312_801_476_901,
    },
    Case {
        seed: 0,
        id: PORTAL,
        chunk: (20, 9),
        writes: &[(20, 8, 728, -1_257_559_231_954_459_802)],
        structures: 4_374_735_167_631_767_970,
    },
    Case {
        seed: 1_234_567,
        id: FOSSIL,
        chunk: (6, 6),
        writes: &[(6, 6, 17, -3_066_805_182_835_082_452)],
        structures: 4_388_738_619_597_512_086,
    },
    Case {
        seed: 1_234_567,
        id: PORTAL,
        chunk: (12, -17),
        writes: &[(12, -17, 798, -1_599_397_041_737_596_944)],
        structures: -7_560_501_374_755_683_309,
    },
];

fn nether_generator(seed: i64) -> NoiseChunkGenerator {
    NoiseChunkGenerator::new(seed, GeneratorSpec::nether().unwrap())
        .unwrap()
        .with_structures(true)
}

/// The `ST` line of the start of `id` at `chunk` without the `ST <id> ` prefix.
fn start_line(generator: &NoiseChunkGenerator, id: &str, chunk: ChunkPos) -> Option<String> {
    let env = generator.structure_env();
    let index = env.registry.structure(id).unwrap().index;
    let shared = generator.structure_starts().start(&env, chunk, index)?;
    let start = shared.lock().unwrap();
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

/// The start lines of `id` at every placement hit of `set` within `radius` chunks.
fn scan(generator: &NoiseChunkGenerator, set: &str, id: &str, radius: i32) -> BTreeSet<String> {
    let env = generator.structure_env();
    let set = env.registry.set(set).unwrap();
    let placement = generator.structure_starts().placement(env);
    let mut found = BTreeSet::new();
    for z in -radius..=radius {
        for x in -radius..=radius {
            if placement.is_structure_chunk(set, x, z)
                && let Some(line) = start_line(generator, id, ChunkPos::new(x, z))
            {
                found.insert(line);
            }
        }
    }
    found
}

fn fnv(text: &str) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash.cast_signed()
}

#[test]
fn portal_starts_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for seed in [0, 1_234_567] {
        let generator = nether_generator(seed);
        for (_, expected) in PORTAL_STARTS.iter().filter(|(s, _)| *s == seed) {
            let chunk = parse_chunk(expected);
            assert_eq!(
                start_line(&generator, PORTAL, chunk).as_deref(),
                Some(*expected),
                "seed {seed}"
            );
        }
    }
}

/// Every nether fossil start near the origin matches the oracle's, and no other placement hit
/// there has a start (the height search reached the sea level or the biome is wrong); the
/// same for the portals.
#[test]
fn only_the_oracle_starts_exist_near_the_origin() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for seed in [0, 1_234_567] {
        let generator = nether_generator(seed);
        let fossils = scan(
            &generator,
            "minecraft:nether_fossils",
            FOSSIL,
            FOSSIL_RADIUS,
        );
        let joined: Vec<&str> = fossils.iter().map(String::as_str).collect();
        let expected = FOSSIL_STARTS.iter().find(|(s, _, _)| *s == seed).unwrap();
        assert_eq!(
            (fossils.len(), fnv(&joined.join("\n"))),
            (expected.1, expected.2),
            "seed {seed}: nether fossil starts"
        );

        let portals = scan(
            &generator,
            "minecraft:ruined_portals",
            PORTAL,
            FOSSIL_RADIUS,
        );
        let expected: BTreeSet<String> = PORTAL_STARTS
            .iter()
            .filter(|(s, line)| {
                let chunk = parse_chunk(line);
                *s == seed && chunk.x.abs() <= FOSSIL_RADIUS && chunk.z.abs() <= FOSSIL_RADIUS
            })
            .map(|(_, line)| (*line).to_owned())
            .collect();
        assert_eq!(portals, expected, "seed {seed}: nether portal starts");
    }
}

#[test]
fn pieces_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for &(seed, id, (x, z), expected) in PIECES {
        let generator = nether_generator(seed);
        let env = generator.structure_env();
        let index = env.registry.structure(id).unwrap().index;
        let shared = generator
            .structure_starts()
            .start(&env, ChunkPos::new(x, z), index)
            .unwrap();
        let start = shared.lock().unwrap();
        assert_eq!(start.pieces.len(), 1);
        let tag = piece_tag(start.pieces[0].as_ref());
        assert_eq!(
            canonical_snbt(&Tag::Compound(tag)),
            expected,
            "seed {seed} {id} ({x}, {z})"
        );
    }
}

#[test]
fn fossil_beards_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for seed in [0, 1_234_567] {
        let generator = nether_generator(seed);
        for &(_, (x, z), expected) in BEARDS.iter().filter(|(s, _, _)| *s == seed) {
            let beard = generator.beardifier(ChunkPos::new(x, z));
            let line = if beard.is_empty() {
                "empty".to_owned()
            } else {
                let mut hash = 0xcbf2_9ce4_8422_2325u64;
                let (mut points, mut nonzero) = (0, 0);
                for y in (1..=256).step_by(6) {
                    for oz in [1, 5, 9, 13] {
                        for ox in [1, 5, 9, 13] {
                            let value = beard.sample(x * 16 + ox, y, z * 16 + oz);
                            hash = (hash ^ u64::from(value.to_bits()))
                                .wrapping_mul(0x0000_0100_0000_01b3);
                            points += 1;
                            if value != 0.0 {
                                nonzero += 1;
                            }
                        }
                    }
                }
                format!("points={points} nonzero={nonzero} {}", hash.cast_signed())
            };
            assert_eq!(line, expected, "seed {seed} chunk ({x}, {z})");
        }
    }
}

fn check(case: &Case) {
    let generator = nether_generator(case.seed);
    let dimension = dimension_type("minecraft:the_nether").unwrap();
    let center = ChunkPos::new(case.chunk.0, case.chunk.1);
    let label = format!("seed {} {} chunk {:?}", case.seed, case.id, case.chunk);
    let mut trace = Trace::default();
    let _chunks = generator.decorate_around(center, dimension, Some(&mut trace), "", None);

    let writes: Vec<(i32, i32, u32, i64)> = trace
        .entries
        .iter()
        .filter(|(_, id, writes, _)| *writes > 0 && id == case.id)
        .map(|(entry, _, writes, hash)| {
            let chunk = parse_chunk(entry);
            (chunk.x, chunk.z, *writes, *hash)
        })
        .collect();
    assert_eq!(writes, case.writes, "{label}: writes");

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
}

#[test]
fn decorated_starts_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for case in CASES {
        check(case);
    }
}
