//! M12 layer-4 contracts for 26.3 multi-noise biome selection.

use plank_worldgen::climate::{
    Parameter, ParameterList, ParameterPoint, TargetPoint, quantize_coord,
};
use plank_worldgen::{biome::MultiNoiseBiomeSource, biome_id};

#[test]
fn climate_parameters_quantize_and_measure_like_vanilla() {
    assert_eq!(quantize_coord(0.0), 0);
    assert_eq!(quantize_coord(1.0), 10_000);
    assert_eq!(quantize_coord(-0.2225), -2_225);

    let span = Parameter::span(-0.45, -0.15);
    assert_eq!(span.distance(-6_000), 1_500);
    assert_eq!(span.distance(-3_000), 0);
    assert_eq!(span.distance(2_000), 3_500);
}

#[test]
fn climate_search_uses_all_dimensions_and_keeps_first_tie() {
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
