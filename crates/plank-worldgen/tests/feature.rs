#![allow(missing_docs)]
#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;

use plank_data::blocks::default_state;
use plank_data::dimension::dimension_type;
use plank_game::loot::random::RandomSource;
use plank_types::ChunkPos;
use plank_world::Chunk;
use plank_worldgen::feature::provider::{
    BlockStateProvider, FloatProvider, HeightContext, HeightProvider, IntProvider,
};
use plank_worldgen::feature::{FeatureCompiler, FeatureErrorKind};
use plank_worldgen::pipeline::oracle_state;
use plank_worldgen::random::Random;

use plank_types::BlockPos;
use plank_worldgen::feature::FeatureContext;
use plank_worldgen::feature::level::{FeatureLevel, ProtoChunk};
use rustc_hash::FxHashMap;

const CONFIGURED_TYPES: &[&str] = &[
    "minecraft:bamboo",
    "minecraft:block_blob",
    "minecraft:block_column",
    "minecraft:block_pile",
    "minecraft:blue_ice",
    "minecraft:bonus_chest",
    "minecraft:chorus_plant",
    "minecraft:delta_feature",
    "minecraft:disk",
    "minecraft:end_gateway",
    "minecraft:end_island",
    "minecraft:end_platform",
    "minecraft:end_podium",
    "minecraft:end_spike",
    "minecraft:fallen_tree",
    "minecraft:fossil",
    "minecraft:freeze_top_layer",
    "minecraft:geode",
    "minecraft:huge_brown_mushroom",
    "minecraft:huge_fungus",
    "minecraft:huge_red_mushroom",
    "minecraft:iceberg",
    "minecraft:lake",
    "minecraft:large_dripstone",
    "minecraft:monster_room",
    "minecraft:multiface_growth",
    "minecraft:netherrack_replace_blobs",
    "minecraft:ore",
    "minecraft:overlay",
    "minecraft:random_boolean_selector",
    "minecraft:random_neighbor_spread",
    "minecraft:random_selector",
    "minecraft:root_system",
    "minecraft:scattered_ore",
    "minecraft:sequence",
    "minecraft:simple_block",
    "minecraft:simple_random_selector",
    "minecraft:speleothem_cluster",
    "minecraft:spike",
    "minecraft:spring_feature",
    "minecraft:tree",
    "minecraft:underwater_magma",
    "minecraft:vegetation_patch",
    "minecraft:vines",
    "minecraft:void_start_platform",
    "minecraft:waterlogged_vegetation_patch",
    "minecraft:weighted_random_selector",
];

const PLACEMENT_TYPES: &[&str] = &[
    "minecraft:biome",
    "minecraft:block_predicate_filter",
    "minecraft:count",
    "minecraft:count_on_every_layer",
    "minecraft:environment_scan",
    "minecraft:fixed_placement",
    "minecraft:height_range",
    "minecraft:heightmap",
    "minecraft:in_square",
    "minecraft:noise_based_count",
    "minecraft:noise_threshold_count",
    "minecraft:offset",
    "minecraft:rarity_filter",
    "minecraft:surface_relative_threshold_filter",
    "minecraft:surface_water_depth_filter",
];

#[test]
fn all_26_3_feature_graphs_compile_and_resolve() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    assert_eq!(features.configured_len(), 240);
    assert_eq!(features.placed_len(), 273);
    for &(id, _) in plank_data::worldgen::current_tables().features {
        assert!(features.configured(id).is_some(), "{id}");
    }
    for &(id, _) in plank_data::worldgen::current_tables().placed_features {
        assert!(features.placed(id).is_some(), "{id}");
    }
    assert_eq!(
        features.configured_types(),
        CONFIGURED_TYPES.iter().copied().collect::<BTreeSet<_>>()
    );
    assert_eq!(
        features.placement_types(),
        PLACEMENT_TYPES.iter().copied().collect::<BTreeSet<_>>()
    );
    assert_eq!(features.state_provider_len(), 8);
    let state_provider_kinds = [
        ("minecraft:cave_vines_body", "minecraft:weighted"),
        ("minecraft:cave_vines_head", "minecraft:randomized_int"),
        ("minecraft:flower_flower_forest", "minecraft:noise"),
        ("minecraft:flower_meadow", "minecraft:dual_noise"),
        ("minecraft:flower_plain", "minecraft:noise_threshold"),
        ("minecraft:mangrove_propagule", "minecraft:randomized_int"),
        ("minecraft:podzol_beneath_tree", "minecraft:rule_based"),
        ("minecraft:soil_beneath_tree", "minecraft:rule_based"),
    ];
    for (id, kind) in state_provider_kinds {
        assert_eq!(features.state_provider(id).unwrap().kind(), kind);
    }
}

#[test]
fn feature_reference_cycles_report_the_complete_id_path() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let configured = [(
        "minecraft:a",
        r#"{"type":"minecraft:random_boolean_selector","feature_true":"minecraft:b","feature_false":"minecraft:b"}"#,
    )];
    let placed = [("minecraft:b", r#"{"feature":"minecraft:a","placement":[]}"#)];
    let error = FeatureCompiler::from_tables(&configured, &placed).unwrap_err();
    assert_eq!(error.kind(), FeatureErrorKind::ReferenceCycle);
    assert_eq!(
        error.path(),
        &[
            "configured:minecraft:a",
            "placed:minecraft:b",
            "configured:minecraft:a"
        ]
    );
}

#[test]
fn unknown_feature_and_placement_types_are_typed_errors() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let error = FeatureCompiler::from_tables(
        &[("minecraft:bad", r#"{"type":"minecraft:not_a_feature"}"#)],
        &[],
    )
    .unwrap_err();
    assert_eq!(error.kind(), FeatureErrorKind::UnknownFeatureType);
    assert!(error.to_string().contains("minecraft:not_a_feature"));

    let error = FeatureCompiler::from_tables(
        &[("minecraft:ok", r#"{"type":"minecraft:freeze_top_layer"}"#)],
        &[(
            "minecraft:bad",
            r#"{"feature":"minecraft:ok","placement":[{"type":"minecraft:not_a_modifier"}]}"#,
        )],
    )
    .unwrap_err();
    assert_eq!(error.kind(), FeatureErrorKind::UnknownPlacementType);
    assert!(error.to_string().contains("minecraft:not_a_modifier"));
}

fn int_samples(json: &str) -> (Vec<i32>, i64) {
    let provider = IntProvider::decode_json(json).unwrap();
    let mut random = Random::legacy(12_345);
    let values = (0..8).map(|_| provider.sample(&mut random)).collect();
    (values, random.next_long())
}

#[test]
fn integer_providers_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        ("-7", vec![-7; 8], 6_674_089_274_190_705_457),
        (
            r#"{"type":"minecraft:uniform","min_inclusive":-3,"max_inclusive":9}"#,
            vec![6, 4, 2, 5, -3, 0, -3, 6],
            4_344_647_195_749_500_666,
        ),
        (
            r#"{"type":"minecraft:biased_to_bottom","min_inclusive":-3,"max_inclusive":9}"#,
            vec![-3, -3, -3, -3, -3, -2, 4, 3],
            2_919_502_189_498_201_214,
        ),
        (
            r#"{"type":"minecraft:very_biased_to_bottom","min_inclusive":-3,"max_inclusive":9}"#,
            vec![-3, 1, -3, 3, 2, -2, -1, -2],
            -3_500_614_978_637_125_381,
        ),
        (
            r#"{"type":"minecraft:trapezoid","min":-3,"max":9,"plateau":3}"#,
            vec![1, 6, 5, 6, 8, 4, 5, 6],
            2_919_502_189_498_201_214,
        ),
        (
            r#"{"type":"minecraft:weighted_list","distribution":[{"data":-2,"weight":1},{"data":{"type":"minecraft:uniform","min_inclusive":4,"max_inclusive":6},"weight":3}]}"#,
            vec![5, 4, 5, 4, -2, -2, 4, 5],
            -6_674_900_032_466_492_448,
        ),
    ];
    for (json, values, continuation) in cases {
        assert_eq!(int_samples(json), (values, continuation), "{json}");
    }
}

fn float_samples(json: &str) -> (Vec<u32>, i64) {
    let provider = FloatProvider::decode_json(json).unwrap();
    let mut random = Random::legacy(12_345);
    let values = (0..8)
        .map(|_| provider.sample(&mut random).to_bits())
        .collect();
    (values, random.next_long())
}

#[test]
fn float_providers_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        ("0.25", vec![1_048_576_000; 8], 6_674_089_274_190_705_457),
        (
            r#"{"type":"minecraft:uniform","min_inclusive":-1.5,"max_exclusive":2.25}"#,
            vec![
                3_188_895_008,
                1_054_432_448,
                1_073_731_132,
                1_073_231_630,
                1_070_588_482,
                3_215_846_080,
                3_196_922_532,
                3_213_109_448,
            ],
            4_344_647_195_749_500_666,
        ),
        (
            r#"{"type":"minecraft:trapezoid","min":-1.5,"max":2.25,"plateau":0.75}"#,
            vec![
                1_034_667_168,
                1_073_531_331,
                1_054_648_173,
                3_205_764_050,
                3_211_445_491,
                1_061_453_950,
                1_063_322_244,
                1_038_070_900,
            ],
            2_919_502_189_498_201_214,
        ),
        (
            r#"{"type":"minecraft:clamped_normal","mean":0.1,"deviation":0.3,"min":0.1,"max":0.9}"#,
            vec![
                1_036_831_949,
                1_049_466_229,
                1_053_093_817,
                1_036_831_949,
                1_036_831_949,
                1_036_831_949,
                1_036_831_949,
                1_060_662_351,
            ],
            2_919_502_189_498_201_214,
        ),
    ];
    for (json, values, continuation) in cases {
        assert_eq!(float_samples(json), (values, continuation), "{json}");
    }
}

fn height_samples(json: &str) -> (Vec<i32>, i64) {
    let provider = HeightProvider::decode_json(json).unwrap();
    let mut random = Random::legacy(12_345);
    let context = HeightContext {
        min_y: -64,
        height: 384,
        sea_level: 63,
    };
    let values = (0..8)
        .map(|_| provider.sample(&mut random, context))
        .collect();
    (values, random.next_long())
}

#[test]
fn height_providers_match_vanilla_26_3_dimension_limits() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (
            r#"{"absolute":-17}"#,
            vec![-17; 8],
            6_674_089_274_190_705_457,
        ),
        (
            r#"{"type":"minecraft:uniform","min_inclusive":{"above_bottom":3},"max_inclusive":{"below_top":4}}"#,
            vec![104, 37, 191, 51, 264, 85, 69, -39],
            4_344_647_195_749_500_666,
        ),
        (
            r#"{"type":"minecraft:biased_to_bottom","min_inclusive":{"absolute":-20},"max_inclusive":{"absolute":20},"inner":2}"#,
            vec![-4, -12, -16, -8, -11, -5, 14, -11],
            2_919_502_189_498_201_214,
        ),
        (
            r#"{"type":"minecraft:very_biased_to_bottom","min_inclusive":{"absolute":-20},"max_inclusive":{"absolute":20},"inner":2}"#,
            vec![-5, -20, -7, -2, 12, -17, -20, -19],
            -3_500_614_978_637_125_381,
        ),
        (
            r#"{"type":"minecraft:trapezoid","min_inclusive":{"absolute":-20},"max_inclusive":{"absolute":20},"plateau":7}"#,
            vec![-4, -4, -13, -18, -6, 1, -2, -3],
            2_919_502_189_498_201_214,
        ),
    ];
    for (json, values, continuation) in cases {
        assert_eq!(height_samples(json), (values, continuation), "{json}");
    }
}

fn state_samples(json: &str) -> (Vec<u16>, i64) {
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    let provider = BlockStateProvider::decode(&value).unwrap();
    let mut random = Random::legacy(12_345);
    let values = (0..8)
        .map(|_| provider.sample_without_world(&mut random).unwrap())
        .collect();
    (values, random.next_long())
}

/// The state of block `name` with `property` = `value`: goldens name blocks, never ids,
/// because the oracle's numeric ids are one version's.
fn named(name: &str, property: &str, value: u32) -> u16 {
    plank_data::blocks::block(name)
        .unwrap()
        .state_with(&[(property, &value.to_string())])
        .unwrap()
}

#[test]
fn state_providers_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let (stone, dirt) = (
        default_state("minecraft:stone").unwrap(),
        default_state("minecraft:dirt").unwrap(),
    );
    assert_eq!(
        state_samples(
            r#"{"type":"minecraft:weighted","entries":[{"data":"minecraft:stone","weight":3},{"data":"minecraft:dirt","weight":1}]}"#
        ),
        (
            vec![stone, stone, dirt, dirt, dirt, stone, stone, stone],
            4_344_647_195_749_500_666
        )
    );
    // The kelp ages the oracle reports, in draw order.
    let ages = [21, 22, 23, 23, 23, 20, 21, 20];
    assert_eq!(
        state_samples(
            r#"{"type":"minecraft:randomized_int","property":"age","source":{"id":"minecraft:kelp","properties":{"age":"0"}},"values":{"type":"minecraft:uniform","min_inclusive":20,"max_inclusive":23}}"#
        ),
        (
            ages.map(|age| named("minecraft:kelp", "age", age)).to_vec(),
            4_344_647_195_749_500_666
        )
    );
}

fn filled_region(state: u16) -> FxHashMap<ChunkPos, ProtoChunk> {
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let biome = plank_worldgen::biome_id("minecraft:plains").unwrap();
    let mut chunks = FxHashMap::default();
    for chunk_z in -2..=1 {
        for chunk_x in -2..=1 {
            let mut chunk = Chunk::empty(ChunkPos::new(chunk_x, chunk_z), dimension, biome);
            for section in 0..dimension.section_count() {
                let section = chunk.section_mut(section).unwrap();
                for y in 0..16 {
                    for z in 0..16 {
                        for x in 0..16 {
                            section.set_block(x, y, z, state);
                        }
                    }
                }
            }
            chunks.insert(chunk.pos(), ProtoChunk::new(chunk));
        }
    }
    chunks
}

fn plains_fallback(_: i32, _: i32, _: i32) -> u32 {
    plank_worldgen::plains_biome_id()
}

fn heights() -> HeightContext {
    HeightContext {
        min_y: -64,
        height: 384,
        sea_level: 63,
    }
}

fn place_configured(
    chunks: &mut FxHashMap<ChunkPos, ProtoChunk>,
    feature: &plank_worldgen::feature::ConfiguredFeature,
    random: &mut Random,
) -> bool {
    let mut level = FeatureLevel::new(chunks, ChunkPos::new(-1, -1), 0, 63, &plains_fallback);
    let mut context = FeatureContext {
        level: &mut level,
        heights: heights(),
    };
    feature.place(&mut context, random, BlockPos::new(-1, 0, -1))
}

fn block_at(chunks: &FxHashMap<ChunkPos, ProtoChunk>, x: i32, y: i32, z: i32) -> u16 {
    let chunk = &chunks[&ChunkPos::new(x >> 4, z >> 4)].chunk;
    chunk.block(
        usize::try_from(x & 15).unwrap(),
        y,
        usize::try_from(z & 15).unwrap(),
    )
}

#[test]
fn ore_family_matches_the_fixed_origin_26_3_golden_across_chunk_edges() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let feature = features.configured("minecraft:ore_blackstone").unwrap();
    let mut region = filled_region(default_state("minecraft:netherrack").unwrap());
    let mut random = Random::legacy(12_345);

    assert!(place_configured(&mut region, feature, &mut random));
    assert_eq!(random.next_long(), 2_793_202_081_520_123_400);

    let mut changed = Vec::new();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let base = default_state("minecraft:netherrack").unwrap();
    let blackstone = default_state("minecraft:blackstone").unwrap();
    for y in -16..=16 {
        for z in -17..=15 {
            for x in -17..=15 {
                let state = block_at(&region, x, y, z);
                if state != base {
                    changed.push((x, y, z, state));
                }
                hash ^= u64::from(oracle_state(state).cast_unsigned());
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    assert_eq!(changed.len(), 114);
    assert!(changed.iter().all(|entry| entry.3 == blackstone));
    assert_eq!(
        (
            changed.iter().map(|entry| entry.0).min(),
            changed.iter().map(|entry| entry.1).min(),
            changed.iter().map(|entry| entry.2).min(),
            changed.iter().map(|entry| entry.0).max(),
            changed.iter().map(|entry| entry.1).max(),
            changed.iter().map(|entry| entry.2).max(),
        ),
        (Some(-5), Some(-4), Some(-4), Some(3), Some(0), Some(1))
    );
    assert_eq!(hash.cast_signed(), -2_142_249_203_429_739_490);
}

/// The state hash and changed count over the probed box, as the goldens above compute them.
fn region_hash(region: &FxHashMap<ChunkPos, ProtoChunk>, base: u16) -> (usize, i64) {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut changed = 0;
    for y in -16..=16 {
        for z in -17..=15 {
            for x in -17..=15 {
                let state = block_at(region, x, y, z);
                changed += usize::from(state != base);
                hash ^= u64::from(oracle_state(state).cast_unsigned());
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    (changed, hash.cast_signed())
}

/// Runs a configured ore feature on a fresh filled region in `version` and answers whether it
/// placed anything, the random tail, the number of ore blocks and the region hash. With `holes`
/// every block with `(x + 2y + 3z) mod 13 = 0` is air, so some of the rock touches air.
fn run_ore(
    version: plank_data::GameVersion,
    feature_id: &str,
    fill: &str,
    seed: i64,
    holes: bool,
) -> (bool, i64, usize, i64) {
    plank_data::game_data::with_version(version, || {
        let features = FeatureCompiler::overworld().unwrap();
        let feature = features.configured(feature_id).unwrap();
        let mut region = filled_region(default_state(fill).unwrap());
        let air = default_state("minecraft:air").unwrap();
        let mut hole_count = 0;
        if holes {
            for (pos, proto) in &mut region {
                let bottom = proto.chunk.min_y();
                let top = bottom + i32::try_from(proto.chunk.height()).unwrap();
                for (y, at) in (bottom..top).flat_map(|y| (0..256).map(move |at| (y, at))) {
                    let (x, z) = (pos.x * 16 + (at & 15), pos.z * 16 + (at >> 4));
                    if (x + 2 * y + 3 * z).rem_euclid(13) == 0 {
                        let local = |v: i32| usize::try_from(v & 15).unwrap();
                        proto.chunk.set_block(local(x), y, local(z), air);
                        let counted = (-16..=16).contains(&y)
                            && (-17..=15).contains(&x)
                            && (-17..=15).contains(&z);
                        hole_count += usize::from(counted);
                    }
                }
            }
        }
        let mut random = Random::legacy(seed);
        let placed = place_configured(&mut region, feature, &mut random);
        let (changed, hash) = region_hash(&region, default_state(fill).unwrap());
        let changed = changed - hole_count;
        (placed, random.next_long(), changed, hash)
    })
}

/// The 26.3 ore algorithm stays exactly the pinned golden, and 26.4 runs its own. Every 26.4
/// line was printed by the official 26.4 server (`ore:` cases of
/// `xtask/probe/DecorationGolden.java`): the feature in a filled region, with or without the
/// air holes of [`run_ore`], for ores that ignore air, ones that always avoid it and ones that
/// draw for it.
#[test]
#[allow(clippy::too_many_lines, reason = "the table of official values")]
fn ore_placement_uses_the_26_4_algorithm_only_in_26_4() {
    use plank_data::GameVersion;

    plank_mojang::testing::install_templates().expect("official server jar");
    let old = run_ore(
        GameVersion::V26_3,
        "minecraft:ore_blackstone",
        "minecraft:netherrack",
        12_345,
        false,
    );
    assert_eq!(
        old,
        (
            true,
            2_793_202_081_520_123_400,
            114,
            -2_142_249_203_429_739_490
        )
    );
    // Ore, fill, seed, holes: random tail, ore blocks, region hash.
    let official = [
        (
            "ore_blackstone",
            "netherrack",
            12_345,
            false,
            2_793_202_081_520_123_400,
            114,
            5_433_765_427_451_702_095,
        ),
        (
            "ore_blackstone",
            "netherrack",
            -987_654_321,
            false,
            3_490_104_085_363_375_755,
            126,
            2_453_297_051_606_364_837,
        ),
        (
            "ore_coal_buried",
            "stone",
            12_345,
            true,
            6_968_704_615_890_252_414,
            22,
            66_269_507_329_635_514,
        ),
        (
            "ore_coal_buried",
            "stone",
            -987_654_321,
            true,
            -108_867_925_612_382_479,
            16,
            7_327_924_108_273_582_824,
        ),
        (
            "ore_diamond_small",
            "deepslate",
            12_345,
            true,
            -1_589_248_208_719_184_439,
            2,
            3_033_867_664_123_369_874,
        ),
        (
            "ore_diamond_small",
            "deepslate",
            -987_654_321,
            true,
            8_345_837_345_192_473_287,
            1,
            995_516_142_977_521_397,
        ),
        (
            "ore_diamond_medium",
            "deepslate",
            12_345,
            true,
            6_263_426_242_320_050_498,
            4,
            -6_297_083_873_060_396_452,
        ),
        (
            "ore_diamond_medium",
            "deepslate",
            -987_654_321,
            true,
            -5_215_176_448_378_564_162,
            3,
            -7_547_917_112_987_315_069,
        ),
        (
            "ore_diamond_large",
            "deepslate",
            12_345,
            true,
            -8_201_417_328_859_773_479,
            8,
            -8_996_272_450_557_832_750,
        ),
        (
            "ore_diamond_large",
            "deepslate",
            -987_654_321,
            true,
            4_585_680_528_424_549_479,
            9,
            -3_741_633_273_169_954_117,
        ),
        (
            "ore_gold_buried",
            "deepslate",
            12_345,
            true,
            5_214_154_196_546_862_051,
            6,
            8_388_736_903_292_112_168,
        ),
        (
            "ore_gold_buried",
            "deepslate",
            -987_654_321,
            true,
            -2_542_810_451_433_629_484,
            4,
            -8_089_369_480_938_634_676,
        ),
        (
            "ore_lapis_buried",
            "stone",
            12_345,
            true,
            -1_295_923_446_742_132_471,
            3,
            5_615_153_702_209_433_951,
        ),
        (
            "ore_lapis_buried",
            "stone",
            -987_654_321,
            true,
            6_627_692_235_655_387_586,
            3,
            3_011_458_524_176_009_005,
        ),
        (
            "ore_andesite",
            "stone",
            12_345,
            true,
            3_180_423_061_858_541_526,
            654,
            -8_407_591_474_017_530_128,
        ),
        (
            "ore_andesite",
            "stone",
            -987_654_321,
            true,
            -560_010_028_597_652_678,
            675,
            5_271_091_001_027_815_161,
        ),
    ];
    for (ore, fill, seed, holes, tail, count, hash) in official {
        let placed = run_ore(
            GameVersion::V26_4,
            &format!("minecraft:{ore}"),
            &format!("minecraft:{fill}"),
            seed,
            holes,
        );
        assert_eq!(placed, (true, tail, count, hash), "{ore} in {fill}, {seed}");
    }
}

#[test]
fn scattered_ore_matches_the_fixed_origin_26_3_golden() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let configured = [(
        "minecraft:test_scattered",
        r#"{"type":"minecraft:scattered_ore","discard_chance_on_air_exposure":1.0,"size":3,"targets":[{"state":"minecraft:ancient_debris","target":{"block":"minecraft:netherrack","predicate_type":"minecraft:block_match"}}]}"#,
    )];
    let features = FeatureCompiler::from_tables(&configured, &[]).unwrap();
    let feature = features.configured("minecraft:test_scattered").unwrap();
    let mut region = filled_region(default_state("minecraft:netherrack").unwrap());
    let mut random = Random::legacy(12_345);

    assert!(place_configured(&mut region, feature, &mut random));
    assert_eq!(random.next_long(), 2_299_721_358_978_533_787);
    assert_eq!(
        block_at(&region, -1, 0, -1),
        default_state("minecraft:ancient_debris").unwrap()
    );

    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut changed = 0;
    let base = default_state("minecraft:netherrack").unwrap();
    for y in -16..=16 {
        for z in -17..=15 {
            for x in -17..=15 {
                let state = block_at(&region, x, y, z);
                changed += usize::from(state != base);
                hash ^= u64::from(oracle_state(state).cast_unsigned());
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    assert_eq!(changed, 1);
    assert_eq!(hash.cast_signed(), -3_207_966_181_841_364_729);
}

#[test]
fn disk_family_matches_the_fixed_origin_26_3_golden_and_marks_neighbors() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let feature = features.configured("minecraft:disk_clay").unwrap();
    let mut region = filled_region(default_state("minecraft:dirt").unwrap());
    let mut random = Random::legacy(12_345);

    assert!(place_configured(&mut region, feature, &mut random));
    assert_eq!(random.next_long(), -8_979_699_159_253_079_774);

    let mut changed = Vec::new();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let base = default_state("minecraft:dirt").unwrap();
    let clay = default_state("minecraft:clay").unwrap();
    for y in -16..=16 {
        for z in -17..=15 {
            for x in -17..=15 {
                let state = block_at(&region, x, y, z);
                if state != base {
                    changed.push((x, y, z, state));
                }
                hash ^= u64::from(oracle_state(state).cast_unsigned());
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    assert_eq!(changed.len(), 39);
    assert!(changed.iter().all(|entry| entry.3 == clay));
    assert_eq!(
        (
            changed.iter().map(|entry| entry.0).min(),
            changed.iter().map(|entry| entry.1).min(),
            changed.iter().map(|entry| entry.2).min(),
            changed.iter().map(|entry| entry.0).max(),
            changed.iter().map(|entry| entry.1).max(),
            changed.iter().map(|entry| entry.2).max(),
        ),
        (Some(-3), Some(-1), Some(-3), Some(1), Some(1), Some(1))
    );
    assert_eq!(hash.cast_signed(), -3_978_650_486_969_446_569);
    assert!(region.values().map(|proto| &proto.chunk).any(|chunk| {
        chunk
            .post_processing()
            .sections()
            .iter()
            .any(|section| !section.is_empty())
    }));
}

fn place_at_origin(
    chunks: &mut FxHashMap<ChunkPos, ProtoChunk>,
    feature: &plank_worldgen::feature::ConfiguredFeature,
    random: &mut Random,
    origin: BlockPos,
    fallback: &dyn Fn(i32, i32, i32) -> u32,
) -> bool {
    let mut level = FeatureLevel::new(chunks, ChunkPos::new(-1, -1), 0, 63, fallback);
    let mut context = FeatureContext {
        level: &mut level,
        heights: heights(),
    };
    feature.place(&mut context, random, origin)
}

/// Changed count, state hash and per-state counts over a box, in y, z, x order.
fn surface_region_hash(
    region: &FxHashMap<ChunkPos, ProtoChunk>,
    x_range: std::ops::RangeInclusive<i32>,
    y_range: std::ops::RangeInclusive<i32>,
    z_range: std::ops::RangeInclusive<i32>,
    base: u16,
) -> (usize, i64, FxHashMap<u16, usize>) {
    let mut counts: FxHashMap<u16, usize> = FxHashMap::default();
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut changed = 0;
    for y in y_range {
        for z in z_range.clone() {
            for x in x_range.clone() {
                let state = block_at(region, x, y, z);
                *counts.entry(state).or_insert(0) += 1;
                if state != base {
                    changed += 1;
                }
                hash ^= u64::from(oracle_state(state).cast_unsigned());
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    (changed, hash.cast_signed(), counts)
}

fn set_region_block(
    region: &mut FxHashMap<ChunkPos, ProtoChunk>,
    x: i32,
    y: i32,
    z: i32,
    state: u16,
) {
    let proto = region.get_mut(&ChunkPos::new(x >> 4, z >> 4)).unwrap();
    proto.chunk.set_block(
        usize::try_from(x & 15).unwrap(),
        y,
        usize::try_from(z & 15).unwrap(),
        state,
    );
}

fn fill_region_below(region: &mut FxHashMap<ChunkPos, ProtoChunk>, top: i32, state: u16) {
    for cx in -2..=1 {
        for cz in -2..=1 {
            let proto = region.get_mut(&ChunkPos::new(cx, cz)).unwrap();
            for y in -64..=top {
                for z in 0..16 {
                    for x in 0..16 {
                        proto.chunk.set_block(x, y, z, state);
                    }
                }
            }
        }
    }
}

fn prime_region_heightmaps(
    region: &mut FxHashMap<ChunkPos, ProtoChunk>,
    kinds: &[plank_world::HeightmapKind],
) {
    for proto in region.values_mut() {
        proto.chunk.prime_heightmaps(kinds);
    }
}

/// A region whose chunks carry the snowy plains biome, with stone up to `stone_top`
/// (and a water layer at y=0 when asked), air above.
fn snowy_surface_region(stone_top: i32, water_layer: bool) -> FxHashMap<ChunkPos, ProtoChunk> {
    let dimension = dimension_type("minecraft:overworld").unwrap();
    let snowy = plank_worldgen::biome_id("minecraft:snowy_plains").unwrap();
    let stone = default_state("minecraft:stone").unwrap();
    let water = default_state("minecraft:water").unwrap();
    let mut chunks = FxHashMap::default();
    for chunk_z in -2..=1 {
        for chunk_x in -2..=1 {
            let mut chunk = Chunk::empty(ChunkPos::new(chunk_x, chunk_z), dimension, snowy);
            for y in -64..=stone_top {
                for z in 0..16 {
                    for x in 0..16 {
                        chunk.set_block(x, y, z, stone);
                    }
                }
            }
            if water_layer {
                for z in 0..16 {
                    for x in 0..16 {
                        chunk.set_block(x, 0, z, water);
                    }
                }
            }
            chunks.insert(chunk.pos(), ProtoChunk::new(chunk));
        }
    }
    chunks
}

fn count_named(counts: &FxHashMap<u16, usize>, name: &str) -> usize {
    counts
        .get(&default_state(name).unwrap())
        .copied()
        .unwrap_or(0)
}

/// The spike on its snow support: descent, the height and width draws (including the
/// conditional tall draw), the edge-cell float draws in visit order, up-then-down
/// placement and the pillar below are all pinned by the random tail, the packed ice
/// count and the region hash.
#[test]
fn spike_matches_pinned_draws_placements_and_pillar() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let feature = features.configured("minecraft:ice_spike").unwrap();
    // seed, random tail, packed ice blocks, region hash
    let cases = [
        (
            12_345_i64,
            -7_535_015_702_201_045_030_i64,
            299,
            -5_100_364_336_970_632_160_i64,
        ),
        (
            999,
            6_378_623_687_657_100_505,
            334,
            8_086_960_955_171_890_861,
        ),
        (
            42,
            -5_286_721_520_629_762_393,
            193,
            5_097_591_791_560_822_934,
        ),
    ];
    for (seed, tail, packed, hash) in cases {
        let mut region = filled_region(default_state("minecraft:air").unwrap());
        fill_region_below(
            &mut region,
            70,
            default_state("minecraft:snow_block").unwrap(),
        );
        let mut random = Random::legacy(seed);
        let placed = place_at_origin(
            &mut region,
            feature,
            &mut random,
            BlockPos::new(-1, 76, -1),
            &plains_fallback,
        );
        assert!(placed, "seed {seed}");
        assert_eq!(random.next_long(), tail, "seed {seed}");
        let (_changed, region_hash, counts) = surface_region_hash(
            &region,
            -20..=20,
            40..=115,
            -20..=20,
            default_state("minecraft:air").unwrap(),
        );
        assert_eq!(
            count_named(&counts, "minecraft:packed_ice"),
            packed,
            "seed {seed}"
        );
        assert_eq!(region_hash, hash, "seed {seed}");
    }
}

/// Icebergs in water (and one in air): shape draws with their conditionals, the
/// per-cell radius draws interleaved with cell decisions, smoothing between the
/// above-water and underwater passes, and the notch cut-out are pinned by the
/// random tail, changed and packed counts and the region hash.
#[test]
fn iceberg_matches_pinned_draws_and_placements() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let feature = features.configured("minecraft:iceberg_packed").unwrap();
    // fill, seed, random tail, changed blocks, packed ice blocks, region hash
    let cases = [
        (
            "minecraft:water",
            12_345_i64,
            7_942_643_361_401_409_474_i64,
            30,
            19,
            -6_310_659_641_697_061_075_i64,
        ),
        (
            "minecraft:water",
            42,
            -1_116_917_590_013_287_439,
            155,
            144,
            3_865_774_961_935_580_369,
        ),
        (
            "minecraft:water",
            7,
            -8_349_995_362_552_846_829,
            1_352,
            1_314,
            4_869_415_423_117_166_378,
        ),
        (
            "minecraft:water",
            999,
            -2_142_820_263_254_172_469,
            1_024,
            1_020,
            -4_941_845_085_336_482_778,
        ),
        (
            "minecraft:water",
            2_024,
            -8_149_583_468_048_617_364,
            616,
            362,
            6_093_761_594_690_377_862,
        ),
        (
            "minecraft:air",
            12_345,
            7_942_643_361_401_409_474,
            19,
            19,
            -5_031_827_404_516_943_218,
        ),
    ];
    for (fill, seed, tail, changed_expected, packed, hash) in cases {
        let base = default_state(fill).unwrap();
        let mut region = filled_region(base);
        let mut random = Random::legacy(seed);
        let placed = place_at_origin(
            &mut region,
            feature,
            &mut random,
            BlockPos::new(-1, 0, -1),
            &plains_fallback,
        );
        assert!(placed, "{fill} seed {seed}");
        assert_eq!(random.next_long(), tail, "{fill} seed {seed}");
        let (changed, region_hash, counts) =
            surface_region_hash(&region, -25..=25, 35..=95, -25..=25, base);
        assert_eq!(changed, changed_expected, "{fill} seed {seed}");
        assert_eq!(
            count_named(&counts, "minecraft:packed_ice"),
            packed,
            "{fill} seed {seed}"
        );
        assert_eq!(region_hash, hash, "{fill} seed {seed}");
    }
}

/// Blue ice growth: the 200 attempts draw their vertical offset first (two draws),
/// skip the sideways draws when the spread is too small, then draw sideways offsets,
/// and only a candidate touching blue ice grows. The tail and hash pin that order.
#[test]
fn blue_ice_matches_pinned_attempt_draws() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let feature = features.configured("minecraft:blue_ice").unwrap();
    // seed, random tail, blue ice blocks, region hash
    let cases = [
        (
            12_345_i64,
            -2_419_247_239_576_851_228_i64,
            52,
            -6_641_908_592_798_852_336_i64,
        ),
        (
            42,
            9_092_361_902_935_745_947,
            62,
            -7_188_691_187_508_573_330,
        ),
        (7, -450_240_482_055_935_934, 71, 5_173_019_644_399_169_959),
    ];
    for (seed, tail, blue, hash) in cases {
        let mut region = filled_region(default_state("minecraft:water").unwrap());
        set_region_block(
            &mut region,
            -1,
            61,
            -1,
            default_state("minecraft:packed_ice").unwrap(),
        );
        let mut random = Random::legacy(seed);
        let placed = place_at_origin(
            &mut region,
            feature,
            &mut random,
            BlockPos::new(-1, 60, -1),
            &plains_fallback,
        );
        assert!(placed, "seed {seed}");
        assert_eq!(random.next_long(), tail, "seed {seed}");
        let (_changed, region_hash, counts) = surface_region_hash(
            &region,
            -12..=12,
            50..=70,
            -12..=12,
            default_state("minecraft:water").unwrap(),
        );
        assert_eq!(
            count_named(&counts, "minecraft:blue_ice"),
            blue,
            "seed {seed}"
        );
        assert_eq!(region_hash, hash, "seed {seed}");
    }
}

/// The fossil: rotation draw before the template index draw, the ocean-floor scan
/// before the depth draw, the empty-corner guard, then the base template stamped
/// before its overlay. The tail, stamped block count and full-height hash pin it.
#[test]
fn fossil_matches_pinned_draws_and_stamping_order() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let feature = features.configured("minecraft:fossil_coal").unwrap();
    // seed, random tail, changed blocks, full-height region hash
    let cases = [
        (
            12_345_i64,
            -6_276_016_906_610_412_947_i64,
            77,
            -4_845_244_662_536_251_191_i64,
        ),
        (42, -905_134_758_997_926_863, 35, 4_154_550_469_477_834_901),
    ];
    for (seed, tail, changed_expected, hash) in cases {
        let base = default_state("minecraft:stone").unwrap();
        let mut region = filled_region(base);
        prime_region_heightmaps(&mut region, &[plank_world::HeightmapKind::OceanFloorWg]);
        let mut random = Random::legacy(seed);
        let placed = place_at_origin(
            &mut region,
            feature,
            &mut random,
            BlockPos::new(-1, 0, -1),
            &plains_fallback,
        );
        assert!(placed, "seed {seed}");
        assert_eq!(random.next_long(), tail, "seed {seed}");
        let (changed, region_hash, _counts) =
            surface_region_hash(&region, -32..=31, -64..=319, -32..=31, base);
        assert_eq!(changed, changed_expected, "seed {seed}");
        assert_eq!(region_hash, hash, "seed {seed}");
    }
}

/// Snow-and-freeze on a snowy surface: snow settles on the stone surface and the
/// water surface freezes to ice, in the precipitation, build-height, cover-type
/// and survive order of the snow test.
#[test]
fn freeze_top_layer_snows_and_freezes_on_a_snowy_surface() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let snowy = plank_worldgen::biome_id("minecraft:snowy_plains").unwrap();
    let fallback = move |_: i32, _: i32, _: i32| snowy;
    let features = FeatureCompiler::overworld().unwrap();
    let feature = features.configured("minecraft:freeze_top_layer").unwrap();

    let mut region = snowy_surface_region(0, false);
    prime_region_heightmaps(&mut region, &[plank_world::HeightmapKind::MotionBlocking]);
    let mut random = Random::legacy(12_345);
    assert!(place_at_origin(
        &mut region,
        feature,
        &mut random,
        BlockPos::new(-1, 0, -1),
        &fallback
    ));
    let (_changed, hash, counts) = surface_region_hash(
        &region,
        -1..=14,
        -2..=4,
        -1..=14,
        default_state("minecraft:air").unwrap(),
    );
    assert_eq!(count_named(&counts, "minecraft:snow"), 256);
    assert_eq!(hash, -882_643_378_699_704_027);

    let mut region = snowy_surface_region(-1, true);
    prime_region_heightmaps(&mut region, &[plank_world::HeightmapKind::MotionBlocking]);
    let mut random = Random::legacy(12_345);
    assert!(place_at_origin(
        &mut region,
        feature,
        &mut random,
        BlockPos::new(-1, 0, -1),
        &fallback
    ));
    let (_changed, hash, counts) = surface_region_hash(
        &region,
        -1..=14,
        -2..=4,
        -1..=14,
        default_state("minecraft:air").unwrap(),
    );
    assert_eq!(count_named(&counts, "minecraft:ice"), 256);
    assert_eq!(count_named(&counts, "minecraft:snow"), 0);
    assert_eq!(hash, -1_461_005_267_067_635_675);
}

#[test]
fn all_26_4_feature_graphs_compile_and_resolve() {
    use plank_data::GameVersion;
    use plank_data::game_data;

    plank_mojang::testing::install_templates().expect("official server jar");
    game_data::with_version(GameVersion::V26_4, || {
        let features = FeatureCompiler::overworld().unwrap();
        assert_eq!(features.configured_len(), 261);
        assert_eq!(features.placed_len(), 299);
        for &(id, _) in plank_data::worldgen::current_tables().features {
            assert!(features.configured(id).is_some(), "{id}");
        }
        for &(id, _) in plank_data::worldgen::current_tables().placed_features {
            assert!(features.placed(id).is_some(), "{id}");
        }
        let types = features.configured_types();
        assert!(types.contains("minecraft:crevasse"), "ice crevasse");
        assert!(types.contains("minecraft:large_speleothem"), "large icicle");
        assert!(
            !types.contains("minecraft:large_dripstone"),
            "dropped in 26.4"
        );
    });
}

/// Sets one block in a filled test region (probe helper for the cave draw-order tests).
fn set_region_block(
    region: &mut FxHashMap<ChunkPos, ProtoChunk>,
    x: i32,
    y: i32,
    z: i32,
    state: u16,
) {
    let local = |v: i32| usize::try_from(v & 15).unwrap();
    region
        .get_mut(&ChunkPos::new(x >> 4, z >> 4))
        .unwrap()
        .chunk
        .set_block(local(x), y, local(z), state);
}

#[test]
fn lake_in_stone_keeps_its_draw_order_and_result() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let stone = default_state("minecraft:stone").unwrap();
    let lake = features.configured("minecraft:lake_lava").unwrap();
    let mut region = filled_region(stone);
    let mut random = Random::legacy(4242);
    assert!(place_configured(&mut region, lake, &mut random));
    // The tail pins every draw the placement made (spots, fluid, barrier rolls);
    // the hash pins where the blocks landed.
    assert_eq!(random.next_long(), -7_128_783_397_210_426_564);
    assert_eq!(
        region_hash(&region, stone),
        (270, 2_779_059_001_086_590_592)
    );
}

#[test]
fn geode_in_stone_keeps_its_draw_order_and_result() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let stone = default_state("minecraft:stone").unwrap();
    let geode = features.configured("minecraft:amethyst_geode").unwrap();
    let mut region = filled_region(stone);
    let mut random = Random::legacy(777);
    assert!(place_configured(&mut region, geode, &mut random));
    assert_eq!(random.next_long(), 9_152_958_198_511_653_536);
    assert_eq!(
        region_hash(&region, stone),
        (3_876, -6_339_112_548_047_100_769)
    );
}

#[test]
fn monster_room_in_stone_keeps_its_draw_order_and_result() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let features = FeatureCompiler::overworld().unwrap();
    let stone = default_state("minecraft:stone").unwrap();
    let room = features.configured("minecraft:monster_room").unwrap();
    let mut region = filled_region(stone);
    let air = default_state("minecraft:air").unwrap();
    // Size the hollow and its single wall hole from the radii the seeded stream
    // draws first (x radius, then z radius), so a swapped draw misses the hole.
    let mut probe = Random::legacy(99);
    let xr = probe.next_int_bounded(2) + 2;
    let zr = probe.next_int_bounded(2) + 2;
    let (ox, oz) = (-1, -1);
    for dx in -xr..=xr {
        for dz in -zr..=zr {
            for dy in 0..=3 {
                set_region_block(&mut region, ox + dx, dy, oz + dz, air);
            }
        }
    }
    set_region_block(&mut region, ox - xr - 1, 0, oz, air);
    set_region_block(&mut region, ox - xr - 1, 1, oz, air);
    let mut random = Random::legacy(99);
    assert!(place_configured(&mut region, room, &mut random));
    assert_eq!(random.next_long(), -5_252_971_776_183_307_148);
    assert_eq!(region_hash(&region, stone), (315, -677_271_204_112_076_587));
}
