//! M12 layer-4 contracts for 26.3 multi-noise biome selection.

use plank_worldgen::climate::{
    Parameter, ParameterList, ParameterPoint, TargetPoint, quantize_coord,
};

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
