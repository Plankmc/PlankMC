//! The inline floor against `f64::floor`.

use super::{floor, fraction};
use crate::loot::random::{LegacyRandom, RandomSource};

fn check(value: f64) {
    #[allow(clippy::cast_possible_truncation, reason = "Java's Mth.floor")]
    let expected = value.floor() as i32;
    assert_eq!(floor(value), expected, "{value:?}");
    let expected = value - value.floor();
    // The sign of a zero fraction is not observable in the ray's sums.
    let got = fraction(value);
    assert!(
        got.to_bits() == expected.to_bits()
            || (got == 0.0 && expected == 0.0)
            || (got.is_nan() && expected.is_nan()),
        "{value:?}: {got:?} {expected:?}"
    );
}

#[test]
fn matches_the_library_floor() {
    let edges = [
        0.0,
        0.5,
        1.0,
        16.0,
        30_000_000.0,
        2_147_483_646.0,
        2_147_483_647.0,
        2_147_483_648.0,
        2_147_483_649.0,
        1.0e15,
        4_503_599_627_370_496.0,
        1.0e300,
        f64::MIN_POSITIVE,
        f64::INFINITY,
        f64::NAN,
    ];
    for edge in edges {
        for value in [edge, -edge] {
            for around in [value.next_down(), value, value.next_up()] {
                check(around);
                check(around + 0.5);
                check(around - 0.5);
            }
        }
    }
    let mut random = LegacyRandom::new(5);
    for _ in 0..1_000_000 {
        check((f64::from(random.next_float()) - 0.5) * 200.0);
        check(f64::from_bits(random.next_long().cast_unsigned()));
    }
}
