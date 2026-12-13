//! End cities against the official 26.3 server (M12, package SE).
//!
//! Starts: every end city start within 128 chunks of the origin (and the oracle's case chunks)
//! for seeds 0 and 1234567, as piece count, box and the canonical hash of the start tag, and
//! no start at the other placement hits in that square (the lowest-Y-60 rule). Blocks: the
//! decorated 3×3 around four starts and around two ships, comparing the city's own writes per
//! chunk, the centre's `structures` compound, its chests and the entities the city spawned in
//! each chunk (shulker yaws aside). The whole decorated chunks (end features included) are
//! compared in `full_chunk.rs`.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use plank_data::dimension::dimension_type;
use plank_nbt::Tag;
use plank_types::ChunkPos;
use plank_worldgen::feature::level::Trace;
use plank_worldgen::pipeline::{GeneratorSpec, NoiseChunkGenerator};
use plank_worldgen::structure::nbt::{canonical_hash, canonical_snbt, start_tag};

const END_CITY: &str = "minecraft:end_city";

/// The oracle's `ST` lines (`structure-starts-end-<seed>.txt`): start chunk, piece count, box
/// and start tag hash.
const STARTS: &[(i64, &str)] = &[
    (
        0,
        "26 -120 48 396 62 -2036 426 148 -1910 3647735691824172975",
    ),
    (
        0,
        "124 -118 47 1962 60 -1917 2084 140 -1852 -1159366739815509022",
    ),
    (
        0,
        "-94 -100 62 -1539 62 -1609 -1493 170 -1547 9010449390441215406",
    ),
    (
        0,
        "-77 -79 11 -1237 64 -1269 -1220 109 -1253 -2155429740593845495",
    ),
    (
        0,
        "107 -74 43 1687 60 -1218 1749 136 -1172 8737604025886640831",
    ),
    (
        0,
        "101 -59 27 1620 60 -950 1664 129 -934 5573958627411445467",
    ),
    (
        0,
        "-76 -37 19 -1212 60 -597 -1158 101 -582 -7274014617365326012",
    ),
    (0, "86 64 12 1379 61 1019 1395 110 1036 120027490801378627"),
    (
        0,
        "84 100 10 1347 60 1602 1363 101 1619 1743466171620430520",
    ),
    (
        0,
        "61 121 127 950 60 1884 1048 168 1985 4545172697939833892",
    ),
    (
        0,
        "106 127 74 1676 62 1992 1737 158 2131 -5861440386831113458",
    ),
    (
        0,
        "-136 -16 22 -2262 60 -254 -2146 106 -237 366077494906910855",
    ),
    (
        1_234_567,
        "22 -114 115 270 60 -1884 421 152 -1782 8326962476679528278",
    ),
    (
        1_234_567,
        "-57 -97 57 -941 62 -1631 -891 180 -1512 -8059408084518034897",
    ),
    (
        1_234_567,
        "-15 -97 17 -330 65 -1549 -230 115 -1533 -2774641301658581505",
    ),
    (
        1_234_567,
        "104 -74 48 1584 63 -1189 1707 129 -1143 2793527733002863031",
    ),
    (
        1_234_567,
        "127 -57 67 1994 61 -972 2045 157 -855 6360888893068243050",
    ),
    (
        1_234_567,
        "-56 -38 10 -901 61 -605 -884 102 -589 -738077978446274285",
    ),
    (
        1_234_567,
        "-116 -36 84 -1870 63 -654 -1806 163 -513 -2132908983123983621",
    ),
    (
        1_234_567,
        "64 -35 10 1019 61 -565 1035 102 -549 -2102761472633991396",
    ),
    (
        1_234_567,
        "122 -18 65 1921 60 -373 1990 140 -269 3931988317027216934",
    ),
    (
        1_234_567,
        "-76 -15 110 -1284 61 -312 -1178 157 -163 5591423260267836533",
    ),
    (
        1_234_567,
        "-115 2 68 -1863 61 -4 -1803 161 51 5628990744094035151",
    ),
    (
        1_234_567,
        "-96 5 10 -1541 63 75 -1524 104 91 4100144779253144234",
    ),
    (
        1_234_567,
        "-117 44 115 -1904 60 682 -1836 154 825 2957038702910302494",
    ),
    (
        1_234_567,
        "46 104 123 704 63 1639 857 163 1714 -5423648064931472519",
    ),
    (
        1_234_567,
        "-36 105 72 -581 61 1604 -539 157 1753 -2186727529267767433",
    ),
    (
        1_234_567,
        "-94 106 31 -1524 60 1622 -1485 129 1709 633019407869317745",
    ),
    (
        1_234_567,
        "-34 124 48 -564 61 1988 -531 157 2058 6092952526446398773",
    ),
    (
        1_234_567,
        "-97 126 64 -1548 62 2011 -1494 152 2166 -8764558041195155784",
    ),
];

fn end_generator(seed: i64) -> NoiseChunkGenerator {
    NoiseChunkGenerator::new(seed, GeneratorSpec::end().unwrap())
        .unwrap()
        .with_structures(true)
}

fn start_line(generator: &NoiseChunkGenerator, chunk: ChunkPos) -> Option<String> {
    let env = generator.structure_env();
    let index = env.registry.structure(END_CITY).unwrap().index;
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

#[test]
fn starts_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for seed in [0, 1_234_567] {
        let generator = end_generator(seed);
        for (_, expected) in STARTS.iter().filter(|(s, _)| *s == seed) {
            let chunk = parse_chunk(expected);
            assert_eq!(
                start_line(&generator, chunk).as_deref(),
                Some(*expected),
                "seed {seed}"
            );
        }
    }
}

/// Every end city placement hit within 128 chunks without an oracle start gets no start (the
/// lowest corner is below 60, or the column has no valid biome), and every oracle start there
/// is found.
#[test]
fn only_the_oracle_starts_exist_near_the_origin() {
    plank_mojang::testing::install_templates().expect("official server jar");
    const RADIUS: i32 = 128;
    for seed in [0, 1_234_567] {
        let generator = end_generator(seed);
        let env = generator.structure_env();
        let set = env.registry.set("minecraft:end_cities").unwrap();
        let placement = generator.structure_starts().placement(env);
        let mut found = BTreeSet::new();
        for z in -RADIUS..=RADIUS {
            for x in -RADIUS..=RADIUS {
                if placement.is_structure_chunk(set, x, z)
                    && let Some(line) = start_line(&generator, ChunkPos::new(x, z))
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

/// One decorated case: `writes` holds `(chunk x, chunk z, writes, hash)` of the end city per
/// decorated chunk (the oracle's `G` lines); `structures` is the centre's `structures`
/// compound hash (`K`); `chests` the centre's loot chests as `(x, y, z, seed)`; `entities`
/// holds `(chunk x, chunk z, count, hash)` per chunk of the 3×3 holding entities (the `N`
/// recipe with each shulker's yaw zeroed: vanilla draws it from the shulker's own unseeded
/// random).
struct Case {
    seed: i64,
    chunk: (i32, i32),
    writes: &'static [(i32, i32, u32, i64)],
    structures: i64,
    chests: &'static [(i32, i32, i32, i64)],
    entities: &'static [(i32, i32, usize, i64)],
}

/// Two cities per seed (the first with a ship far from its start) and the 3×3 around each
/// ship (sentries, the elytra item frame and the ship's chests). From the official jar's
/// `structure-blocks-end-<seed>.txt` plus its entity dump.
const CASES: &[Case] = &[
    Case {
        seed: 0,
        chunk: (26, -120),
        writes: &[
            (25, -121, 698, 803_321_658_633_082_270),
            (26, -121, 1961, 324_598_082_779_488_809),
            (25, -120, 1108, 8_077_841_101_896_632_254),
            (26, -120, 2304, -3_950_426_187_923_550_482),
        ],
        structures: -5_021_757_875_618_196_098,
        chests: &[],
        entities: &[
            (26, -121, 6, 3_550_835_862_412_412_653),
            (25, -120, 2, 1_011_199_185_105_201_220),
            (26, -120, 1, -3_647_203_337_853_425_310),
        ],
    },
    Case {
        seed: 0,
        chunk: (-76, -37),
        writes: &[
            (-76, -38, 384, -3_238_973_330_539_949_128),
            (-75, -38, 86, -6_962_910_296_979_051_700),
            (-76, -37, 2325, -6_904_280_625_583_143_143),
            (-75, -37, 769, -6_141_737_020_130_795_382),
        ],
        structures: 6_178_846_792_391_278_520,
        chests: &[],
        entities: &[
            (-76, -37, 1, 903_687_822_475_798_426),
            (-75, -37, 2, 3_309_731_580_522_026_576),
        ],
    },
    Case {
        seed: 0,
        chunk: (25, -127),
        writes: &[
            (25, -128, 769, -6_155_135_717_922_205_011),
            (26, -128, 480, 4_270_831_628_396_930_997),
            (25, -127, 3070, -1_650_702_571_552_382_627),
            (26, -127, 1921, 3_843_264_305_418_736_868),
            (25, -126, 1728, -1_866_811_290_552_255_315),
            (26, -126, 1080, -6_768_625_925_692_393_604),
        ],
        structures: -4_822_764_164_768_530_016,
        chests: &[
            (413, 129, -2029, 5_733_976_984_540_313_977),
            (415, 129, -2029, 5_407_889_989_416_891_940),
        ],
        entities: &[
            (25, -127, 2, -7_536_776_202_851_218_515),
            (25, -126, 1, -8_812_053_361_094_164_662),
            (26, -126, 1, 1_568_924_565_369_835_092),
        ],
    },
    Case {
        seed: 1_234_567,
        chunk: (-76, -15),
        writes: &[
            (-77, -16, 213, -8_611_178_210_321_822_241),
            (-76, -16, 1543, 5_811_010_030_023_910_474),
            (-77, -15, 648, 8_916_293_775_605_254_711),
            (-76, -15, 3940, 8_041_704_938_430_348_282),
            (-77, -14, 208, -7_993_528_038_274_018_303),
            (-76, -14, 2187, 2_888_276_745_323_251_406),
        ],
        structures: -7_518_583_920_824_244_769,
        chests: &[(-1212, 122, -228, 8_520_016_738_579_319_942)],
        entities: &[
            (-76, -16, 4, -8_946_951_472_959_496_089),
            (-76, -15, 4, -3_947_206_700_475_394_242),
            (-76, -14, 3, 3_976_555_606_247_072_672),
        ],
    },
    Case {
        seed: 1_234_567,
        chunk: (-56, -38),
        writes: &[
            (-57, -38, 913, -254_598_911_908_678_713),
            (-56, -38, 3937, -636_302_524_944_286_746),
            (-57, -37, 230, -1_447_336_775_098_952_055),
            (-56, -37, 800, -1_948_279_107_442_995_772),
        ],
        structures: 4_456_768_618_380_850_195,
        chests: &[(-895, 98, -602, -2_407_570_068_051_039_186)],
        entities: &[
            (-57, -38, 2, 6_759_071_937_758_749_352),
            (-56, -38, 4, -367_434_316_113_693_696),
        ],
    },
    Case {
        seed: 1_234_567,
        chunk: (-80, -15),
        writes: &[
            (-81, -15, 673, 7_140_778_191_626_946_471),
            (-80, -15, 2687, 1_803_684_781_478_530_296),
            (-79, -15, 1514, -5_000_846_988_437_509_323),
            (-81, -14, 576, -2_818_337_476_229_424_539),
            (-80, -14, 2304, 664_599_932_295_332_446),
            (-79, -14, 1296, -3_961_131_242_587_016_902),
        ],
        structures: 3_871_022_269_806_364_561,
        chests: &[(-1277, 132, -226, -1_613_724_232_016_838_720)],
        entities: &[
            (-80, -15, 2, -7_710_915_372_110_573_474),
            (-79, -15, 1, 5_699_493_360_364_743_668),
            (-79, -14, 1, -3_268_011_668_961_920_304),
        ],
    },
];

/// The oracle's `N` recipe over `entities`: FNV-1a over the sorted canonical SNBT lines
/// (`UUID` stripped), each shulker's yaw zeroed.
fn entity_hash(entities: &[plank_nbt::Compound]) -> (usize, i64, Vec<String>) {
    let mut lines: Vec<String> = entities
        .iter()
        .map(|entity| {
            let mut entity = entity.clone();
            entity.remove("UUID");
            if entity.string("id") == Some("minecraft:shulker") {
                entity.insert("Rotation", Tag::List(vec![Tag::Float(0.0); 2]));
            }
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
    let generator = end_generator(case.seed);
    let dimension = dimension_type("minecraft:the_end").unwrap();
    let center = ChunkPos::new(case.chunk.0, case.chunk.1);
    let label = format!("seed {} chunk {:?}", case.seed, case.chunk);
    let mut trace = Trace::default();
    let chunks = generator.decorate_around(center, dimension, Some(&mut trace), "", None);

    let writes: Vec<(i32, i32, u32, i64)> = trace
        .entries
        .iter()
        .filter(|(_, id, writes, _)| *writes > 0 && id == END_CITY)
        .map(|(entry, _, writes, hash)| {
            let chunk = parse_chunk(entry);
            (chunk.x, chunk.z, *writes, *hash)
        })
        .collect();
    assert_eq!(writes, case.writes, "{label}: end city writes");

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

    let proto = chunks.get(&center).unwrap();
    let mut chests: Vec<(i32, i32, i32, i64)> = proto
        .chunk
        .block_entities()
        .live()
        .iter()
        .filter(|(_, entity)| {
            entity.nbt.string("LootTable") == Some("minecraft:chests/end_city_treasure")
        })
        .map(|(pos, entity)| {
            (
                center.x * 16 + i32::from(pos.x),
                pos.y,
                center.z * 16 + i32::from(pos.z),
                entity.nbt.long("LootTableSeed").unwrap_or(0),
            )
        })
        .collect();
    chests.sort_unstable();
    assert_eq!(chests, case.chests, "{label}: chests");

    for dz in -1..=1 {
        for dx in -1..=1 {
            let pos = ChunkPos::new(center.x + dx, center.z + dz);
            let (count, hash, lines) = entity_hash(&chunks.get(&pos).unwrap().entities);
            let expected = case
                .entities
                .iter()
                .find(|(x, z, _, _)| (*x, *z) == (pos.x, pos.z))
                .map_or((0, 0xcbf2_9ce4_8422_2325u64.cast_signed()), |e| (e.2, e.3));
            assert_eq!(
                (count, hash),
                expected,
                "{label}: entities of {pos:?}\nPLANK {}",
                lines.join("\nPLANK ")
            );
        }
    }
}

#[test]
fn decorated_cities_match_the_official_server() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for case in CASES {
        check(case);
    }
}
