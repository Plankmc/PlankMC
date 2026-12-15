// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `BoolArgumentTypeTest`, `IntegerArgumentTypeTest`, `LongArgumentTypeTest`,
//! `FloatArgumentTypeTest`, `DoubleArgumentTypeTest` and `StringArgumentTypeTest`.

use plank_brigadier::BuiltInErrorType as K;
use plank_brigadier::arguments::{
    ArgumentWire, bool_arg, double_arg, double_min, double_range, escape_if_required, float_arg,
    float_min, float_range, greedy_string, integer, integer_min, integer_range, long_arg, long_min,
    long_range, string, word,
};
use plank_brigadier::{
    ArgumentType, ArgumentValue, CommandContextBuilder, CommandTree, StringReader,
    SuggestionsBuilder,
};

use crate::common::{Src, built_in};

/// Asserts that every group's members are equal to each other and unequal to other groups
/// (Guava's `EqualsTester`).
fn equality_groups<T: PartialEq + std::fmt::Debug>(groups: &[[T; 2]]) {
    for (i, group) in groups.iter().enumerate() {
        assert_eq!(group[0], group[1]);
        for (j, other) in groups.iter().enumerate() {
            if i != j {
                assert_ne!(group[0], other[0]);
                assert_ne!(group[1], other[1]);
            }
        }
    }
}

#[test]
fn bool_parse() {
    let mut reader = StringReader::new("true");
    assert!(bool_arg().parse_value(&mut reader).unwrap());
    assert!(!reader.can_read());
}

#[test]
fn bool_suggestions_and_examples() {
    let context = CommandContextBuilder::new(Src(0), CommandTree::<Src>::new().root(), 0).build("");
    let ty: &dyn ArgumentType<Src> = &bool_arg();
    let all = ty
        .list_suggestions(&context, SuggestionsBuilder::new("", 0))
        .unwrap();
    let texts: Vec<&str> = all
        .list()
        .iter()
        .map(plank_brigadier::Suggestion::text)
        .collect();
    assert_eq!(texts, ["false", "true"]);
    let partial = ty
        .list_suggestions(&context, SuggestionsBuilder::new("T", 0))
        .unwrap();
    let texts: Vec<&str> = partial
        .list()
        .iter()
        .map(plank_brigadier::Suggestion::text)
        .collect();
    assert_eq!(texts, ["true"]);
    assert_eq!(ty.examples(), ["true", "false"]);
}

#[test]
fn double_parse() {
    let mut reader = StringReader::new("15");
    assert_eq!(
        double_arg().parse_value(&mut reader).unwrap().to_bits(),
        15f64.to_bits()
    );
    assert!(!reader.can_read());
}

#[test]
fn double_parse_too_small() {
    let error = double_range(0.0, 100.0)
        .parse_value(&mut StringReader::new("-5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::DoubleTooLow));
    assert_eq!(error.cursor(), Some(0));
    assert_eq!(
        error.raw_message().string(),
        "Double must not be less than 0.0, found -5.0"
    );
}

#[test]
fn double_parse_too_big() {
    let error = double_range(-100.0, 0.0)
        .parse_value(&mut StringReader::new("5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::DoubleTooHigh));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn double_equals() {
    equality_groups(&[
        [double_arg(), double_arg()],
        [double_range(-100.0, 100.0), double_range(-100.0, 100.0)],
        [double_range(-100.0, 50.0), double_range(-100.0, 50.0)],
        [double_range(-50.0, 100.0), double_range(-50.0, 100.0)],
    ]);
}

#[test]
fn double_to_string() {
    assert_eq!(double_arg().to_string(), "double()");
    assert_eq!(double_min(-100.0).to_string(), "double(-100.0)");
    assert_eq!(
        double_range(-100.0, 100.0).to_string(),
        "double(-100.0, 100.0)"
    );
    assert_eq!(
        double_range(f64::from(i32::MIN), 100.0).to_string(),
        "double(-2.147483648E9, 100.0)"
    );
}

#[test]
fn float_parse() {
    let mut reader = StringReader::new("15");
    assert_eq!(
        float_arg().parse_value(&mut reader).unwrap().to_bits(),
        15f32.to_bits()
    );
    assert!(!reader.can_read());
}

#[test]
fn float_parse_too_small() {
    let error = float_range(0.0, 100.0)
        .parse_value(&mut StringReader::new("-5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::FloatTooLow));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn float_parse_too_big() {
    let error = float_range(-100.0, 0.0)
        .parse_value(&mut StringReader::new("5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::FloatTooHigh));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn float_equals() {
    equality_groups(&[
        [float_arg(), float_arg()],
        [float_range(-100.0, 100.0), float_range(-100.0, 100.0)],
        [float_range(-100.0, 50.0), float_range(-100.0, 50.0)],
        [float_range(-50.0, 100.0), float_range(-50.0, 100.0)],
    ]);
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn float_to_string() {
    assert_eq!(float_arg().to_string(), "float()");
    assert_eq!(float_min(-100.0).to_string(), "float(-100.0)");
    assert_eq!(
        float_range(-100.0, 100.0).to_string(),
        "float(-100.0, 100.0)"
    );
    // Upstream expects "float(-2.14748365E9, 100.0)", the output of the pre-JDK 19
    // `Float.toString`. Current JDKs (which Minecraft 26.3 runs on) print the shortest
    // representation, as this port does.
    assert_eq!(
        float_range(i32::MIN as f32, 100.0).to_string(),
        "float(-2.1474836E9, 100.0)"
    );
}

#[test]
fn integer_parse() {
    let mut reader = StringReader::new("15");
    assert_eq!(integer().parse_value(&mut reader).unwrap(), 15);
    assert!(!reader.can_read());
}

#[test]
fn integer_parse_too_small() {
    let error = integer_range(0, 100)
        .parse_value(&mut StringReader::new("-5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::IntegerTooLow));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn integer_parse_too_big() {
    let error = integer_range(-100, 0)
        .parse_value(&mut StringReader::new("5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::IntegerTooHigh));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn integer_equals() {
    equality_groups(&[
        [integer(), integer()],
        [integer_range(-100, 100), integer_range(-100, 100)],
        [integer_range(-100, 50), integer_range(-100, 50)],
        [integer_range(-50, 100), integer_range(-50, 100)],
    ]);
}

#[test]
fn integer_to_string() {
    assert_eq!(integer().to_string(), "integer()");
    assert_eq!(integer_min(-100).to_string(), "integer(-100)");
    assert_eq!(integer_range(-100, 100).to_string(), "integer(-100, 100)");
    assert_eq!(
        integer_range(i32::MIN, 100).to_string(),
        "integer(-2147483648, 100)"
    );
}

#[test]
fn long_parse() {
    let mut reader = StringReader::new("15");
    assert_eq!(long_arg().parse_value(&mut reader).unwrap(), 15);
    assert!(!reader.can_read());
}

#[test]
fn long_parse_too_small() {
    let error = long_range(0, 100)
        .parse_value(&mut StringReader::new("-5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::LongTooLow));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn long_parse_too_big() {
    let error = long_range(-100, 0)
        .parse_value(&mut StringReader::new("5"))
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::LongTooHigh));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn long_equals() {
    let _ = long_range(-100, 1_000_000_000_000);
    equality_groups(&[
        [long_arg(), long_arg()],
        [long_range(-100, 100), long_range(-100, 100)],
        [long_range(-100, 50), long_range(-100, 50)],
        [long_range(-50, 100), long_range(-50, 100)],
    ]);
}

#[test]
fn long_to_string() {
    assert_eq!(long_arg().to_string(), "longArg()");
    assert_eq!(long_min(-100).to_string(), "longArg(-100)");
    assert_eq!(long_range(-100, 100).to_string(), "longArg(-100, 100)");
    assert_eq!(
        long_range(i64::MIN, 100).to_string(),
        "longArg(-9223372036854775808, 100)"
    );
}

#[test]
fn string_parse_word() {
    let mut reader = StringReader::new("hello world");
    assert_eq!(word().parse_value(&mut reader).unwrap(), "hello");
    assert_eq!(reader.remaining(), " world");
}

#[test]
fn string_parse_string() {
    let mut reader = StringReader::new("\"hello world\"");
    assert_eq!(string().parse_value(&mut reader).unwrap(), "hello world");
    assert!(!reader.can_read());
}

#[test]
fn string_parse_greedy_string() {
    let mut reader = StringReader::new("Hello world! This is a test.");
    assert_eq!(
        greedy_string().parse_value(&mut reader).unwrap(),
        "Hello world! This is a test."
    );
    assert!(!reader.can_read());
}

#[test]
fn string_to_string() {
    assert_eq!(string().to_string(), "string()");
}

#[test]
fn escape_if_required_not_required() {
    assert_eq!(escape_if_required("hello"), "hello");
    assert_eq!(escape_if_required(""), "");
}

#[test]
fn escape_if_required_multiple_words() {
    assert_eq!(escape_if_required("hello world"), "\"hello world\"");
}

#[test]
fn escape_if_required_quote() {
    assert_eq!(
        escape_if_required("hello \"world\"!"),
        "\"hello \\\"world\\\"!\""
    );
}

#[test]
fn escape_if_required_escapes() {
    assert_eq!(escape_if_required("\\"), "\"\\\\\"");
}

#[test]
fn escape_if_required_single_quote() {
    assert_eq!(escape_if_required("\""), "\"\\\"\"");
}

// --- Beyond upstream: the trait object path and the wire hook. ---

#[test]
fn trait_parse_wraps_typed_values() {
    let ty: &dyn ArgumentType<Src> = &integer();
    let value = ty.parse(&mut StringReader::new("7")).unwrap();
    assert_eq!(value, ArgumentValue::new(7i32));
    assert_ne!(value, ArgumentValue::new(7i64));
    assert_eq!(value.downcast_ref::<i32>(), Some(&7));
}

#[test]
fn wire_properties_match_vanilla() {
    let wire = |ty: &dyn ArgumentType<Src>| ty.wire().unwrap();
    assert_eq!(wire(&bool_arg()), ArgumentWire::new("minecraft:bool"));
    assert_eq!(
        wire(&integer()),
        ArgumentWire::with_properties("minecraft:integer", vec![0])
    );
    assert_eq!(
        wire(&integer_range(0, 10)),
        ArgumentWire::with_properties("minecraft:integer", vec![3, 0, 0, 0, 0, 0, 0, 0, 10])
    );
    assert_eq!(
        wire(&integer_min(1)),
        ArgumentWire::with_properties("minecraft:integer", vec![1, 0, 0, 0, 1])
    );
    assert_eq!(
        wire(&float_min(0.0)),
        ArgumentWire::with_properties("minecraft:float", vec![1, 0, 0, 0, 0])
    );
    assert_eq!(
        wire(&double_arg()),
        ArgumentWire::with_properties("minecraft:double", vec![0])
    );
    assert_eq!(
        wire(&long_range(i64::MIN, 5)).properties,
        [2, 0, 0, 0, 0, 0, 0, 0, 5]
    );
    // 26.4 split the one string parser into one per flavour, without properties.
    assert_eq!(wire(&word()), ArgumentWire::new("minecraft:word"));
    assert_eq!(
        wire(&string()),
        ArgumentWire::new("minecraft:quoted_string")
    );
    assert_eq!(
        wire(&greedy_string()),
        ArgumentWire::new("minecraft:greedy_string")
    );
}
