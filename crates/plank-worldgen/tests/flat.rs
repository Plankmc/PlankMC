//! Flat levels with structures, features and lakes against the official 26.3 server (M12,
//! package FS).
//!
//! The oracle runs `StructureGolden` in flat levels with `generate-structures` on: the classic
//! preset (villages and strongholds, whose rings flat levels seed with 0), the nether of
//! `flat_all_dimensions` (fortresses and nether ruined portals in basalt deltas), and a
//! plains preset with features, lakes, a `short_grass` layer (a fill layer) and no structure
//! sets. Starts are compared as piece count, box and start tag hash; blocks as the decorated
//! centre chunk (block hash and heightmaps), its `structures` compound and entities, and each
//! structure's writes per chunk of the 3×3. The end of `flat_all_dimensions` has no structure
//! set (its biome, `the_end`, hosts none) and no features, so it generates layers only.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::collections::HashSet;

use plank_data::dimension::dimension_type;
use plank_nbt::Tag;
use plank_ports::{ChunkGenerator, FlatLayerSpec, FlatSettings};
use plank_types::ChunkPos;
use plank_world::HeightmapKind;
use plank_worldgen::FlatGenerator;
use plank_worldgen::feature::level::Trace;
use plank_worldgen::pipeline::{chunk_block_hash, heightmap_hash};
use plank_worldgen::structure::nbt::{canonical_hash, canonical_snbt, start_tag};

/// The flat settings and dimension of an oracle case (`run-dim.sh flat`).
fn flat_case(name: &str) -> (FlatSettings, &'static str) {
    let layers = |layers: &[(&str, u32)]| {
        layers
            .iter()
            .map(|(block, height)| FlatLayerSpec::new(*block, *height))
            .collect()
    };
    let all_dimensions = |block: &str, biome: &str| FlatSettings {
        layers: layers(&[("minecraft:bedrock", 1), (block, 3)]),
        biome: biome.to_owned(),
        features: false,
        lakes: false,
        structure_overrides: None,
        generate_structures: true,
    };
    match name {
        "nether" => (
            all_dimensions("minecraft:basalt", "minecraft:basalt_deltas"),
            "minecraft:the_nether",
        ),
        "end" => (
            all_dimensions("minecraft:end_stone", "minecraft:the_end"),
            "minecraft:the_end",
        ),
        "features" => (
            FlatSettings {
                layers: layers(&[
                    ("minecraft:bedrock", 1),
                    ("minecraft:stone", 125),
                    ("minecraft:dirt", 3),
                    ("minecraft:grass_block", 1),
                    ("minecraft:short_grass", 1),
                ]),
                features: true,
                lakes: true,
                structure_overrides: Some(Vec::new()),
                generate_structures: true,
                ..FlatSettings::classic()
            },
            "minecraft:overworld",
        ),
        _ => (
            FlatSettings {
                generate_structures: true,
                ..FlatSettings::classic()
            },
            "minecraft:overworld",
        ),
    }
}

fn generator(name: &str, seed: i64) -> FlatGenerator {
    let (settings, dimension) = flat_case(name);
    let (generator, warnings) =
        FlatGenerator::from_settings(&settings, dimension_type(dimension).unwrap(), seed).unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    generator
}

/// The oracle's `ST` lines: case, seed, structure, start chunk, then piece count, box and
/// start tag hash.
const STARTS: &[(&str, i64, &str, i32, i32, &str)] = &[
    (
        "classic",
        0,
        "minecraft:village_plains",
        15,
        2,
        "91 165 -76 -15 316 -36 107 -8252191896455789217",
    ),
    (
        "classic",
        0,
        "minecraft:stronghold",
        -19,
        -108,
        "227 -421 -10 -1815 -240 48 -1638 3566539623421783985",
    ),
    (
        "classic",
        1_234_567,
        "minecraft:village_plains",
        2,
        22,
        "98 -66 -73 302 109 -36 446 -9042894214598125346",
    ),
    (
        "classic",
        1_234_567,
        "minecraft:stronghold",
        -19,
        -108,
        "213 -412 -10 -1852 -274 46 -1669 963352414327938643",
    ),
    (
        "nether",
        0,
        "minecraft:fortress",
        15,
        2,
        "129 157 48 26 356 81 154 -4569177619284156187",
    ),
    (
        "nether",
        0,
        "minecraft:ruined_portal_nether",
        20,
        9,
        "1 320 15 136 328 21 144 -985469302798188837",
    ),
    (
        "nether",
        0,
        "minecraft:ruined_portal_nether",
        14,
        -28,
        "1 225 15 -448 232 23 -440 8699145568331504734",
    ),
    (
        "nether",
        1_234_567,
        "minecraft:fortress",
        2,
        -7,
        "141 -40 48 -208 112 72 -1 1020778555766437148",
    ),
    (
        "nether",
        1_234_567,
        "minecraft:ruined_portal_nether",
        12,
        -17,
        "1 191 15 -267 197 21 -263 955509624273551806",
    ),
];

#[test]
fn starts_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    for &(case, seed, id, x, z, expected) in STARTS {
        let generator = generator(case, seed);
        let world = generator.world().unwrap();
        let env = world.structure_env();
        let structure = env.registry.structure(id).unwrap();
        let start = world
            .structure_starts()
            .start(&env, ChunkPos::new(x, z), structure.index)
            .unwrap_or_else(|| panic!("{case} {seed}: no {id} at {x},{z}"));
        let start = start.lock().unwrap();
        let bbox = start.bbox().unwrap();
        let hash = canonical_hash(&Tag::Compound(start_tag(&start))).cast_signed();
        let actual = format!(
            "{} {} {} {} {} {} {} {hash}",
            start.pieces.len(),
            bbox.min_x,
            bbox.min_y,
            bbox.min_z,
            bbox.max_x,
            bbox.max_y,
            bbox.max_z
        );
        assert_eq!(actual, expected, "{case} {seed} {id} {x},{z}");
    }
}

/// Flat levels seed the stronghold rings with 0 (the same rings for every world seed), and the
/// fixed biome source picks a random block of each search square.
#[test]
fn stronghold_rings_are_seeded_with_zero() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let expected = [(-19, -108), (127, 49), (-95, 73), (-81, -342), (218, -206)];
    for seed in [0, 1_234_567] {
        let generator = generator("classic", seed);
        let world = generator.world().unwrap();
        let env = world.structure_env();
        let set = env.registry.set("minecraft:strongholds").unwrap();
        let rings = world
            .structure_starts()
            .rings()
            .positions(&env, set)
            .unwrap();
        let first: Vec<(i32, i32)> = rings
            .positions()
            .iter()
            .take(expected.len())
            .map(|pos| (pos.x, pos.z))
            .collect();
        assert_eq!(first, expected, "seed {seed}");
        assert_eq!(rings.positions().len(), 128);
    }
}

/// A decorated case: the centre chunk's `C` line (block hash, then the heightmap hashes), its
/// `K` line (starts, references, compound hash), its `N` line (entities, hash) and the
/// structures' `G` lines (`chunk_x chunk_z structure writes hash`).
struct BlocksCase {
    case: &'static str,
    seed: i64,
    center: (i32, i32),
    c: &'static str,
    k: &'static str,
    n: &'static str,
    g: &'static [&'static str],
}

const BLOCKS: &[BlocksCase] = &[
    BlocksCase {
        case: "classic",
        seed: 0,
        center: (15, 2),
        c: "3013182444905742848 -5826763404373337307 -5991690502036396598 -5826763404373337307 \
            -5991690502036396598 -5991690502036396598 -5991690502036396598",
        k: "1 1 4368448282478301824",
        n: "1 -6150662227790069582",
        g: &[
            "14 1 minecraft:village_plains 372 3550931464117183087",
            "15 1 minecraft:village_plains 123 -1156040643944999760",
            "16 1 minecraft:village_plains 139 -1724810802257284132",
            "14 2 minecraft:village_plains 361 -2913391158389449822",
            "15 2 minecraft:village_plains 218 -5973109308564407884",
            "16 2 minecraft:village_plains 56 5679631306406957506",
            "14 3 minecraft:village_plains 178 -4876527061533905295",
            "15 3 minecraft:village_plains 158 -2104210610726204519",
            "16 3 minecraft:village_plains 546 3018235093588423009",
        ],
    },
    BlocksCase {
        case: "classic",
        seed: 0,
        center: (-19, -108),
        c: "7277871340030020980 -5826763404373337307 -2307820762372273235 -5826763404373337307 \
            7827127845433854073 7827127845433854073 7827127845433854073",
        k: "1 1 -129655307982099891",
        n: "0 -3750763034362895579",
        g: &[
            "-20 -109 minecraft:stronghold 163 6147992476936508978",
            "-19 -109 minecraft:stronghold 418 -4929170345549060653",
            "-18 -109 minecraft:stronghold 199 2493152195967835571",
            "-20 -108 minecraft:stronghold 537 -2900919568407577170",
            "-19 -108 minecraft:stronghold 247 -3154406181183509558",
            "-18 -108 minecraft:stronghold 49 6877194042514854347",
            "-20 -107 minecraft:stronghold 406 -4952250886795042303",
            "-19 -107 minecraft:stronghold 199 -7917502291360891039",
            "-18 -107 minecraft:stronghold 9 -988575194549427171",
        ],
    },
    BlocksCase {
        case: "classic",
        seed: 1_234_567,
        center: (2, 22),
        c: "7381683153624627193 -5826763404373337307 -7848310272935423280 -5826763404373337307 \
            5076173484164872037 6045955049421541782 6045955049421541782",
        k: "1 1 -2692683915179306056",
        n: "2 8765187645555607343",
        g: &[
            "1 21 minecraft:village_plains 49 6143514360975108532",
            "2 21 minecraft:village_plains 256 -6596968699545495774",
            "3 21 minecraft:village_plains 368 793431362405150953",
            "1 22 minecraft:village_plains 246 5256778696244984845",
            "2 22 minecraft:village_plains 410 -677311540461542481",
            "3 22 minecraft:village_plains 291 -3103917079651026956",
            "1 23 minecraft:village_plains 58 -3422765455875775040",
            "2 23 minecraft:village_plains 82 1107423025920972048",
        ],
    },
    BlocksCase {
        case: "classic",
        seed: 1_234_567,
        center: (-19, -108),
        c: "-5737679447836310575 -5826763404373337307 1118299655505597351 -5826763404373337307 \
            -867050950243809460 -867050950243809460 -867050950243809460",
        k: "1 1 -493695950690417032",
        n: "0 -3750763034362895579",
        g: &[
            "-20 -109 minecraft:stronghold 156 -2110182888908437688",
            "-19 -109 minecraft:stronghold 19 -1133054697337298511",
            "-20 -108 minecraft:stronghold 217 7368835377580438265",
            "-19 -108 minecraft:stronghold 71 4885379166138746881",
            "-20 -107 minecraft:stronghold 6 -310255218235669640",
            "-19 -107 minecraft:stronghold 3 4542449572797983399",
        ],
    },
    BlocksCase {
        case: "nether",
        seed: 0,
        center: (15, 2),
        c: "6428541237887565296 5604484285184228133 5988539731270791893 5604484285184228133 \
            5988539731270791893 5988539731270791893 5988539731270791893",
        k: "1 1 -4393512710541890802",
        n: "0 -3750763034362895579",
        g: &[
            "15 1 minecraft:fortress 2959 -5615571790630676021",
            "16 1 minecraft:fortress 1140 -8265376078632733443",
            "15 2 minecraft:fortress 3603 -5621943235440193930",
            "16 2 minecraft:fortress 5713 -6010869251734552246",
            "15 3 minecraft:fortress 2571 7091918656934307703",
            "16 3 minecraft:fortress 9832 -5694832964445006100",
        ],
    },
    BlocksCase {
        case: "nether",
        seed: 0,
        center: (20, 9),
        c: "-3815213506450519065 5604484285184228133 -2135759806942260824 5604484285184228133 \
            -2135759806942260824 -2135759806942260824 -2135759806942260824",
        k: "1 2 -262579167857611262",
        n: "0 -3750763034362895579",
        g: &["20 8 minecraft:ruined_portal_nether 134 3739372713762924787"],
    },
    BlocksCase {
        case: "nether",
        seed: 0,
        center: (14, -28),
        c: "9041481943081524416 5604484285184228133 5395653364023799903 5604484285184228133 \
            -2624820951969364270 5395653364023799903 5395653364023799903",
        k: "1 1 8271833566859879375",
        n: "0 -3750763034362895579",
        g: &["14 -28 minecraft:ruined_portal_nether 201 -5666068686504189162"],
    },
    BlocksCase {
        case: "nether",
        seed: 1_234_567,
        center: (2, -7),
        c: "6206662173947040893 5604484285184228133 577117171895409029 5604484285184228133 \
            577117171895409029 577117171895409029 577117171895409029",
        k: "1 1 -6174198484812019543",
        n: "0 -3750763034362895579",
        g: &[
            "2 -8 minecraft:fortress 1212 -4224619855106337052",
            "2 -7 minecraft:fortress 2846 -7063542791589567896",
            "3 -7 minecraft:fortress 4332 -8543659672555447149",
            "1 -6 minecraft:fortress 22 5529627425683705557",
            "2 -6 minecraft:fortress 8653 3971498379527046743",
            "3 -6 minecraft:fortress 3729 7288940161309630766",
        ],
    },
    BlocksCase {
        case: "nether",
        seed: 1_234_567,
        center: (12, -17),
        c: "2624756015519840370 5604484285184228133 -1185585336189758952 5604484285184228133 \
            -1185585336189758952 -1185585336189758952 -1185585336189758952",
        k: "1 1 7792380245142612206",
        n: "0 -3750763034362895579",
        g: &["12 -17 minecraft:ruined_portal_nether 66 1848587892066230706"],
    },
    // Features, lakes (a lava lake at 13,-10 in this 3×3) and the short_grass fill layer.
    BlocksCase {
        case: "features",
        seed: 0,
        center: (12, -9),
        c: "-1032634441274127021 2051743335098475301 253775672730224683 2051743335098475301 \
            2051743335098475301 2051743335098475301 2051743335098475301",
        k: "0 0 7512368914680478710",
        n: "0 -3750763034362895579",
        g: &[],
    },
    BlocksCase {
        case: "features",
        seed: 0,
        center: (3, 7),
        c: "-8803842439212182404 2051743335098475301 1586339056382933921 2051743335098475301 \
            3824110036879519968 3824110036879519968 2051743335098475301",
        k: "0 0 7512368914680478710",
        n: "0 -3750763034362895579",
        g: &[],
    },
    BlocksCase {
        case: "features",
        seed: 1_234_567,
        center: (0, 0),
        c: "792923218586561500 2051743335098475301 -2909199070956935772 2051743335098475301 \
            2051743335098475301 2051743335098475301 2051743335098475301",
        k: "0 0 7512368914680478710",
        n: "0 -3750763034362895579",
        g: &[],
    },
    BlocksCase {
        case: "features",
        seed: 1_234_567,
        center: (-6, 2),
        c: "-5159753898927894565 2051743335098475301 -6130308031834464154 2051743335098475301 \
            2051743335098475301 2051743335098475301 2051743335098475301",
        k: "0 0 7512368914680478710",
        n: "0 -3750763034362895579",
        g: &[],
    },
];

/// The oracle's `N` recipe: FNV-1a over the sorted canonical SNBT lines (`UUID` stripped).
fn entity_hash(entities: &[plank_nbt::Compound]) -> String {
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
    format!("{} {}", lines.len(), hash.cast_signed())
}

/// The oracle's `K` line of a `structures` compound (reference lists sorted).
fn structures_line(mut structures: plank_nbt::Compound) -> String {
    if let Some(references) = structures.compound_mut("References") {
        references.retain(|_, tag| {
            if let Tag::LongArray(values) = tag {
                values.sort_unstable();
            }
            true
        });
    }
    let count = |key: &str| structures.compound(key).map_or(0, plank_nbt::Compound::len);
    format!(
        "{} {} {}",
        count("starts"),
        count("References"),
        canonical_hash(&Tag::Compound(structures.clone())).cast_signed()
    )
}

const HEIGHTMAPS: [HeightmapKind; 6] = [
    HeightmapKind::WorldSurfaceWg,
    HeightmapKind::WorldSurface,
    HeightmapKind::OceanFloorWg,
    HeightmapKind::OceanFloor,
    HeightmapKind::MotionBlocking,
    HeightmapKind::MotionBlockingNoLeaves,
];

#[test]
fn decorated_chunks_match_the_oracle() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut failures = Vec::new();
    for case in BLOCKS {
        let generator = generator(case.case, case.seed);
        let world = generator.world().unwrap();
        let dimension = world.dimension();
        let center = ChunkPos::new(case.center.0, case.center.1);
        let structure_ids: HashSet<&str> = world
            .structure_registry()
            .structures()
            .iter()
            .map(|structure| structure.id.as_str())
            .collect();
        let mut trace = Trace::default();
        let chunks = world.decorate_around(center, dimension, Some(&mut trace), "", None);
        let g: Vec<String> = trace
            .entries
            .iter()
            .filter(|(_, feature, writes, _)| {
                structure_ids.contains(feature.as_str()) && *writes > 0
            })
            .map(|(label, feature, writes, hash)| {
                format!("{} {feature} {writes} {hash}", label.trim())
            })
            .collect();
        let chunk = &chunks[&center].chunk;
        let mut parts = vec![chunk_block_hash(chunk).to_string()];
        parts.extend(HEIGHTMAPS.map(|kind| heightmap_hash(chunk, kind).to_string()));
        let c = parts.join(" ");
        let k = structures_line(world.structures_tag(center));
        let n = entity_hash(&chunks[&center].entities);
        let expected_c = case.c.split_whitespace().collect::<Vec<_>>().join(" ");
        let label = format!("{} {} {:?}", case.case, case.seed, case.center);
        if c != expected_c {
            failures.push(format!("{label}: C {c}"));
        }
        if k != case.k {
            failures.push(format!("{label}: K {k}"));
        }
        if n != case.n {
            failures.push(format!("{label}: N {n}"));
        }
        if g != case.g {
            failures.push(format!("{label}: G {g:#?}"));
        }
        assert!(
            trace.unsupported.is_empty(),
            "{label}: {:?}",
            trace.unsupported
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The server's path (`generate`, decorating each chunk once into shared state) gives the
/// oracle's centre chunk and `structures` compound for a first request.
#[test]
fn generated_chunks_carry_the_decoration_and_structures() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let generator = generator("nether", 0).unlit();
    let dimension = dimension_type("minecraft:the_nether").unwrap();
    assert!(generator.offload());
    let center = ChunkPos::new(15, 2);
    generator.prepare(center, dimension);
    let chunk = generator.generate(center, dimension);
    assert_eq!(chunk_block_hash(&chunk), 6_428_541_237_887_565_296);
    assert_eq!(
        structures_line(chunk.structures().unwrap().clone()),
        "1 1 -4393512710541890802"
    );
    assert!(generator.persistent());
}

/// The end of `flat_all_dimensions` (the oracle lists no structure set there) and flat levels
/// with structures off generate their layers only, as before.
#[test]
fn levels_without_decoration_keep_the_plain_layers() {
    plank_mojang::testing::install_templates().expect("official server jar");
    assert!(generator("end", 0).world().is_none());
    let (settings, _) = flat_case("classic");
    let off = FlatSettings {
        generate_structures: false,
        ..settings
    };
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let (plain, _) = FlatGenerator::from_settings(&off, overworld, 0).unwrap();
    assert!(plain.world().is_none());
    assert_eq!(plain, FlatGenerator::classic());
    assert!(!plain.offload());
}
