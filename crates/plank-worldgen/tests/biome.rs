//! M12 layer-4 contracts for 26.3 multi-noise biome selection.

use plank_data::dimension::dimension_type;
use plank_data::registry;
use plank_types::ChunkPos;
use plank_world::{Chunk, ContainerKind};
use plank_worldgen::climate::{
    Parameter, ParameterList, ParameterPoint, TargetPoint, quantize_coord,
};
use plank_worldgen::density::DensityCompiler;
use plank_worldgen::{biome::MultiNoiseBiomeSource, biome_id, plains_biome_id};
use std::sync::Arc;

#[test]
fn climate_parameters_quantize_and_measure_like_vanilla() {
    plank_mojang::testing::install_templates().expect("official server jar");
    assert_eq!(quantize_coord(0.0), 0);
    assert_eq!(quantize_coord(1.0), 10_000);
    assert_eq!(quantize_coord(-0.2225), -2_225);

    let span = Parameter::span(-0.45, -0.15);
    assert_eq!(span.distance(-6_000, false), 1_500);
    assert_eq!(span.distance(-3_000, false), 0);
    assert_eq!(span.distance(2_000, false), 3_500);
    // 26.4 counts the first block above the interval.
    assert_eq!(span.distance(2_000, true), 3_501);
}

#[test]
fn climate_search_uses_all_dimensions_and_keeps_first_tie() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let zero = Parameter::point(0.0);
    let first = ParameterPoint::new(Parameter::point(-0.5), zero, zero, zero, zero, zero, 0.0);
    let second = ParameterPoint::new(Parameter::point(0.5), zero, zero, zero, zero, zero, 0.0);
    let offset = ParameterPoint::new(zero, zero, zero, zero, zero, zero, 0.25);
    let ties = ParameterList::new(vec![(first, "first"), (second, "second")]).unwrap();

    assert_eq!(
        ties.find(&TargetPoint::from_floats(0.0, 0.0, 0.0, 0.0, 0.0, 0.0)),
        &"first"
    );
    assert_eq!(
        ties.find(&TargetPoint::from_floats(0.6, 0.0, 0.0, 0.0, 0.0, 0.0)),
        &"second"
    );
    let all_dimensions = ParameterList::new(vec![
        (first, "first"),
        (second, "second"),
        (offset, "offset"),
    ])
    .unwrap();
    assert_eq!(
        all_dimensions.find(&TargetPoint::from_floats(0.0, 0.0, 0.0, 0.0, 0.0, 0.3)),
        &"offset"
    );
}

#[test]
fn vanilla_multi_noise_presets_match_fixed_targets() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let overworld = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
    let nether = MultiNoiseBiomeSource::from_preset("minecraft:nether").unwrap();
    assert_eq!(overworld.parameter_count(), 7_594);
    assert_eq!(nether.parameter_count(), 5);

    let overworld_cases = [
        ((0.0, 0.0, 0.0, 0.0, 0.0, 0.0), "minecraft:river"),
        ((-0.45, 0.0, 0.2, 0.0, 0.0, 0.0), "minecraft:river"),
        ((0.8, -0.8, 0.4, 0.2, 0.0, 0.0), "minecraft:river"),
        ((0.0, 0.0, 0.2, -0.3, 1.0, 0.0), "minecraft:river"),
        (
            (-0.2, 0.0, -0.8, 0.0, 0.0, 0.0),
            "minecraft:deep_cold_ocean",
        ),
        ((-0.3, 0.0, 0.5, -0.8, 0.0, 0.7), "minecraft:frozen_peaks"),
        ((0.3, 0.3, 0.3, 0.5, 0.0, -0.9), "minecraft:jungle"),
    ];
    for ((temperature, humidity, continents, erosion, depth, weirdness), expected) in
        overworld_cases
    {
        let target =
            TargetPoint::from_floats(temperature, humidity, continents, erosion, depth, weirdness);
        assert_eq!(
            overworld.find(&target),
            biome_id(expected).unwrap(),
            "overworld target expected {expected}"
        );
    }

    for ((temperature, humidity), expected) in [
        ((0.0, 0.0), "minecraft:nether_wastes"),
        ((0.0, -0.5), "minecraft:soul_sand_valley"),
        ((0.4, 0.0), "minecraft:crimson_forest"),
        ((0.0, 0.5), "minecraft:warped_forest"),
        ((-0.5, 0.0), "minecraft:basalt_deltas"),
    ] {
        let target = TargetPoint::from_floats(temperature, humidity, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(nether.find(&target), biome_id(expected).unwrap());
    }
}

#[test]
fn overworld_chunk_biome_cells_match_vanilla_26_3() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let cases = [
        (0, 5, 5, (-6_506_029_636_692_152_155i64).cast_unsigned()),
        (0, 15, 5, (-1_120_927_236_940_299_035i64).cast_unsigned()),
        (0, 40, 69, (-3_266_696_646_283_898_074i64).cast_unsigned()),
        (0, 41, 71, (-8_779_035_766_727_762_699i64).cast_unsigned()),
        (
            1_234_567,
            -2,
            2,
            (-2_063_098_340_563_428_429i64).cast_unsigned(),
        ),
        (1_234_567, -27, -27, 5_140_617_945_953_699_365),
        (
            1_234_567,
            8,
            -45,
            (-6_567_242_864_275_605_827i64).cast_unsigned(),
        ),
        (
            1_234_567,
            7,
            -46,
            (-2_293_801_030_844_279_369i64).cast_unsigned(),
        ),
    ];
    let overworld = dimension_type("minecraft:overworld").unwrap();
    let biomes = registry::synced_registry("minecraft:worldgen/biome").unwrap();
    let source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();

    for (seed, chunk_x, chunk_z, expected_hash) in cases {
        let settings = DensityCompiler::new(seed)
            .compile_settings("minecraft:overworld")
            .unwrap();
        let mut chunk = Chunk::empty(
            ChunkPos::new(chunk_x, chunk_z),
            overworld,
            plains_biome_id(),
        );
        source.fill_chunk(settings.router(), &mut chunk);

        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for section in chunk.sections() {
            for y in 0..4 {
                for z in 0..4 {
                    for x in 0..4 {
                        let index = ContainerKind::Biomes.index(x, y, z);
                        let id = section.biomes().get(index);
                        let name = biomes.entry(id).unwrap();
                        for byte in name.bytes() {
                            hash ^= u64::from(byte);
                            hash = hash.wrapping_mul(0x100_0000_01b3);
                        }
                        hash ^= 0xff;
                        hash = hash.wrapping_mul(0x100_0000_01b3);
                    }
                }
            }
        }
        assert_eq!(
            hash, expected_hash,
            "seed {seed}, chunk {chunk_x},{chunk_z}"
        );
    }
}

#[test]
fn climate_search_previous_result_is_isolated_per_thread() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let source = Arc::new(MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap());
    let frozen = Arc::clone(&source);
    std::thread::spawn(move || {
        let target = TargetPoint::from_floats(-0.6, 0.0, 0.2, 0.0, 0.0, 0.0);
        assert_eq!(
            frozen.find(&target),
            biome_id("minecraft:frozen_river").unwrap()
        );
    })
    .join()
    .unwrap();

    let boundary = Arc::clone(&source);
    let selected = std::thread::spawn(move || {
        boundary.find(&TargetPoint::from_floats(-0.45, 0.0, 0.2, 0.0, 0.0, 0.0))
    })
    .join()
    .unwrap();
    assert_eq!(selected, biome_id("minecraft:river").unwrap());
}

/// A chunk's biome fill samples the climate through one column-memoizing sampler, and its
/// further-reduced form samples the Y-independent outputs once per column; every cell must get
/// bit for bit the climate the per-point sampler gives, for every built-in setting (including
/// the Y-dependent depth) at negative, far and ordinary columns.
#[test]
fn the_column_climate_sampler_matches_the_point_sampler() {
    plank_mojang::testing::install_templates().expect("official server jar");
    let settings_ids = [
        "minecraft:overworld",
        "minecraft:large_biomes",
        "minecraft:amplified",
        "minecraft:nether",
        "minecraft:end",
        "minecraft:caves",
        "minecraft:floating_islands",
    ];
    let chunks = [
        (0, 0),
        (-1, -1),
        (17, -42),
        (-1_000, 3_333),
        (250_000, -250_000),
    ];
    for id in settings_ids {
        for seed in [1_234_567_i64, -42] {
            let settings = DensityCompiler::new(seed).compile_settings(id).unwrap();
            let router = settings.router();
            for (chunk_x, chunk_z) in chunks {
                let climate = router.climate_sampler();
                for x in 0..4 {
                    for quart_y in -16..80 {
                        for z in 0..4 {
                            let (qx, qz) = (chunk_x * 4 + x, chunk_z * 4 + z);
                            assert_eq!(
                                climate.target(qx, quart_y, qz),
                                router.climate_target(qx, quart_y, qz),
                                "{id} seed {seed} quart {qx},{quart_y},{qz}"
                            );
                        }
                    }
                }
                for x in 0..4 {
                    for z in 0..4 {
                        let (qx, qz) = (chunk_x * 4 + x, chunk_z * 4 + z);
                        let column = climate.column(qx, qz);
                        for quart_y in -16..80 {
                            assert_eq!(
                                column
                                    .as_ref()
                                    .and_then(|column| climate.target_in_column(column, quart_y)),
                                router.climate_target(qx, quart_y, qz),
                                "{id} seed {seed} column {qx},{qz} quart y {quart_y}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn ice_caves_is_selected_only_in_26_4() {
    use plank_data::GameVersion;
    use plank_data::game_data;
    plank_mojang::testing::install_templates().expect("official server jar");

    // Cold ocean water at depth: temperature -0.9, humidity 0, continentalness -0.5,
    // erosion 0, depth 0.5, weirdness 0.
    let target = TargetPoint::from_floats(-0.9, 0.0, -0.5, 0.0, 0.5, 0.0);
    let (count_26_3, count_26_4) = (
        game_data::with_version(GameVersion::V26_3, || {
            MultiNoiseBiomeSource::from_preset("minecraft:overworld")
                .unwrap()
                .parameter_count()
        }),
        game_data::with_version(GameVersion::V26_4, || {
            MultiNoiseBiomeSource::from_preset("minecraft:overworld")
                .unwrap()
                .parameter_count()
        }),
    );
    assert_eq!(count_26_3, 7_594);
    assert_eq!(count_26_4, 7_595, "the ice caves point is 26.4 only");

    let ice_caves = game_data::with_version(GameVersion::V26_4, || {
        let source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
        let selected = source.find(&target);
        assert_eq!(selected, biome_id("minecraft:ice_caves").unwrap());
        selected
    });
    assert!(ice_caves > 0);
    game_data::with_version(GameVersion::V26_3, || {
        let source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
        assert!(!source.possible_biomes().contains(&ice_caves));
        assert_ne!(source.find(&target), ice_caves);
    });
}

#[test]
fn ice_caves_is_really_generated_at_the_26_4_reference_position() {
    use plank_data::GameVersion;
    use plank_data::game_data;

    plank_mojang::testing::install_templates().expect("official server jar");
    // World-lab seed 1234567890 around chunk (-80, 6): Paper 26.4 saved ice caves in every
    // cell of chunk (-81, 5) section 0, and Plank matched it in the 2026-12-16 comparison.
    game_data::with_version(GameVersion::V26_4, || {
        let settings = DensityCompiler::new(1_234_567_890)
            .compile_settings("minecraft:overworld")
            .unwrap();
        let router = settings.router();
        let source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
        let ice_caves = biome_id("minecraft:ice_caves").unwrap();
        assert_eq!(source.biome_at(router, -324, 0, 20), Some(ice_caves));
        // 26.3 has no ice caves: the same position is a surface or ordinary cave biome.
        game_data::with_version(GameVersion::V26_3, || {
            let settings = DensityCompiler::new(1_234_567_890)
                .compile_settings("minecraft:overworld")
                .unwrap();
            let router = settings.router();
            let source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
            assert_ne!(source.biome_at(router, -324, 0, 20), Some(ice_caves));
        });
    });
}

#[test]
fn vanilla_26_4_biome_selection_matches_the_probe() {
    use std::fmt::Write as _;

    use plank_data::GameVersion;
    use plank_data::game_data;

    plank_mojang::testing::install_templates().expect("official server jar");
    // Printed by xtask/probe/BiomeCases.java against the official 26.4 server jar.
    let golden = include_str!("../../../tests/fixtures/26.4/worldgen/biome_cases.txt");
    game_data::with_version(GameVersion::V26_4, || {
        let source = MultiNoiseBiomeSource::from_preset("minecraft:overworld").unwrap();
        let mut targets = 0;
        let mut seen = std::collections::BTreeSet::new();
        let mut changed_by_rule = 0;
        for line in golden.lines() {
            if line.starts_with('#') {
                continue;
            }
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("count") => assert_eq!(
                    parts.next().unwrap().parse::<usize>().unwrap(),
                    source.parameter_count()
                ),
                Some("point") => {
                    let name = parts.next().unwrap();
                    let points: Vec<_> = source
                        .parameters()
                        .values()
                        .iter()
                        .filter(|(_, biome)| *biome == biome_id(name).unwrap())
                        .collect();
                    assert_eq!(points.len(), 1, "{name}");
                    let point = points[0].0;
                    let mut text = format!("point {name}");
                    for axis in point.axes() {
                        let (min, max) = axis.bounds();
                        let _ = write!(text, " {min} {max}");
                    }
                    let _ = write!(text, " {}", point.offset());
                    assert_eq!(text, line);
                }
                Some("target") => {
                    let values: Vec<i64> = (0..6)
                        .map(|_| parts.next().unwrap().parse().unwrap())
                        .collect();
                    let name = parts.next().unwrap();
                    let target = TargetPoint::from_quantized([
                        values[0], values[1], values[2], values[3], values[4], values[5],
                    ]);
                    assert_eq!(source.find(&target), biome_id(name).unwrap(), "{line}");
                    seen.insert(name.to_owned());
                    if source.find_with_distance_rule(&target, false)
                        != source.find_with_distance_rule(&target, true)
                    {
                        changed_by_rule += 1;
                    }
                    targets += 1;
                }
                other => panic!("unexpected golden line {other:?}: {line}"),
            }
        }
        assert!(targets >= 200, "only {targets} targets");
        for required in [
            "minecraft:ice_caves",
            "minecraft:sulfur_caves",
            "minecraft:dripstone_caves",
            "minecraft:deep_dark",
            "minecraft:lush_caves",
        ] {
            assert!(seen.contains(required), "no target selects {required}");
        }
        assert!(
            changed_by_rule >= 1,
            "no target's answer changes with the 26.3 distance rule"
        );
    });
}
