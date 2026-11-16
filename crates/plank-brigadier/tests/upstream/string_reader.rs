// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! `StringReaderTest`.

use plank_brigadier::BuiltInErrorType as K;
use plank_brigadier::StringReader;

use crate::common::{built_in, unit};

fn reader_at(input: &str, cursor: usize) -> StringReader {
    let mut reader = StringReader::new(input);
    reader.set_cursor(cursor);
    reader
}

#[test]
fn can_read() {
    let mut reader = StringReader::new("abc");
    assert!(reader.can_read());
    reader.skip(); // 'a'
    assert!(reader.can_read());
    reader.skip(); // 'b'
    assert!(reader.can_read());
    reader.skip(); // 'c'
    assert!(!reader.can_read());
}

#[test]
fn get_remaining_length() {
    let mut reader = StringReader::new("abc");
    assert_eq!(reader.remaining_length(), 3);
    reader.set_cursor(1);
    assert_eq!(reader.remaining_length(), 2);
    reader.set_cursor(2);
    assert_eq!(reader.remaining_length(), 1);
    reader.set_cursor(3);
    assert_eq!(reader.remaining_length(), 0);
}

#[test]
fn can_read_length() {
    let reader = StringReader::new("abc");
    assert!(reader.can_read_length(1));
    assert!(reader.can_read_length(2));
    assert!(reader.can_read_length(3));
    assert!(!reader.can_read_length(4));
    assert!(!reader.can_read_length(5));
}

#[test]
fn peek() {
    let mut reader = StringReader::new("abc");
    assert_eq!(reader.peek(), unit('a'));
    assert_eq!(reader.cursor(), 0);
    reader.set_cursor(2);
    assert_eq!(reader.peek(), unit('c'));
    assert_eq!(reader.cursor(), 2);
}

#[test]
fn peek_length() {
    let mut reader = StringReader::new("abc");
    assert_eq!(reader.peek_at(0), unit('a'));
    assert_eq!(reader.peek_at(2), unit('c'));
    assert_eq!(reader.cursor(), 0);
    reader.set_cursor(1);
    assert_eq!(reader.peek_at(1), unit('c'));
    assert_eq!(reader.cursor(), 1);
}

#[test]
fn read() {
    let mut reader = StringReader::new("abc");
    assert_eq!(reader.read(), unit('a'));
    assert_eq!(reader.read(), unit('b'));
    assert_eq!(reader.read(), unit('c'));
    assert_eq!(reader.cursor(), 3);
}

#[test]
fn skip() {
    let mut reader = StringReader::new("abc");
    reader.skip();
    assert_eq!(reader.cursor(), 1);
}

#[test]
fn get_remaining() {
    let mut reader = StringReader::new("Hello!");
    assert_eq!(reader.remaining(), "Hello!");
    reader.set_cursor(3);
    assert_eq!(reader.remaining(), "lo!");
    reader.set_cursor(6);
    assert_eq!(reader.remaining(), "");
}

#[test]
fn get_read() {
    let mut reader = StringReader::new("Hello!");
    assert_eq!(reader.get_read(), "");
    reader.set_cursor(3);
    assert_eq!(reader.get_read(), "Hel");
    reader.set_cursor(6);
    assert_eq!(reader.get_read(), "Hello!");
}

#[test]
fn skip_whitespace_none() {
    let mut reader = StringReader::new("Hello!");
    reader.skip_whitespace();
    assert_eq!(reader.cursor(), 0);
}

#[test]
fn skip_whitespace_mixed() {
    let mut reader = StringReader::new(" \t \t\nHello!");
    reader.skip_whitespace();
    assert_eq!(reader.cursor(), 5);
}

#[test]
fn skip_whitespace_empty() {
    let mut reader = StringReader::new("");
    reader.skip_whitespace();
    assert_eq!(reader.cursor(), 0);
}

/// Checks a successful read: the value, what was consumed and what remains.
#[allow(clippy::needless_pass_by_value)] // Expected values are passed inline.
fn check<T: PartialEq + std::fmt::Debug>(
    input: &str,
    read: impl FnOnce(&mut StringReader) -> T,
    value: T,
    consumed: &str,
    remaining: &str,
) {
    let mut reader = StringReader::new(input);
    assert_eq!(read(&mut reader), value, "value of {input:?}");
    assert_eq!(reader.get_read(), consumed, "consumed of {input:?}");
    assert_eq!(reader.remaining(), remaining, "remaining of {input:?}");
}

fn unquoted(reader: &mut StringReader) -> String {
    reader.read_unquoted_string()
}

#[test]
fn read_unquoted_string() {
    check("hello world", unquoted, "hello".into(), "hello", " world");
}

#[test]
fn read_unquoted_string_empty() {
    check("", unquoted, String::new(), "", "");
}

#[test]
fn read_unquoted_string_empty_with_remaining() {
    check(" hello world", unquoted, String::new(), "", " hello world");
}

fn quoted(reader: &mut StringReader) -> String {
    reader.read_quoted_string().unwrap()
}

#[test]
fn read_quoted_string() {
    check(
        "\"hello world\"",
        quoted,
        "hello world".into(),
        "\"hello world\"",
        "",
    );
}

#[test]
fn read_single_quoted_string() {
    check(
        "'hello world'",
        quoted,
        "hello world".into(),
        "'hello world'",
        "",
    );
}

#[test]
fn read_mixed_quoted_string_double_inside_single() {
    check(
        "'hello \"world\"'",
        quoted,
        "hello \"world\"".into(),
        "'hello \"world\"'",
        "",
    );
}

#[test]
fn read_mixed_quoted_string_single_inside_double() {
    check(
        "\"hello 'world'\"",
        quoted,
        "hello 'world'".into(),
        "\"hello 'world'\"",
        "",
    );
}

#[test]
fn read_quoted_string_empty() {
    check("", quoted, String::new(), "", "");
}

#[test]
fn read_quoted_string_empty_quoted() {
    check("\"\"", quoted, String::new(), "\"\"", "");
}

#[test]
fn read_quoted_string_empty_quoted_with_remaining() {
    check(
        "\"\" hello world",
        quoted,
        String::new(),
        "\"\"",
        " hello world",
    );
}

#[test]
fn read_quoted_string_with_escaped_quote() {
    check(
        "\"hello \\\"world\\\"\"",
        quoted,
        "hello \"world\"".into(),
        "\"hello \\\"world\\\"\"",
        "",
    );
}

#[test]
fn read_quoted_string_with_escaped_escapes() {
    check("\"\\\\o/\"", quoted, "\\o/".into(), "\"\\\\o/\"", "");
}

#[test]
fn read_quoted_string_with_remaining() {
    check(
        "\"hello world\" foo bar",
        quoted,
        "hello world".into(),
        "\"hello world\"",
        " foo bar",
    );
}

#[test]
fn read_quoted_string_with_immediate_remaining() {
    check(
        "\"hello world\"foo bar",
        quoted,
        "hello world".into(),
        "\"hello world\"",
        "foo bar",
    );
}

#[test]
fn read_quoted_string_no_open() {
    let error = StringReader::new("hello world\"")
        .read_quoted_string()
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedStartOfQuote));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_quoted_string_no_close() {
    let error = StringReader::new("\"hello world")
        .read_quoted_string()
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedEndOfQuote));
    assert_eq!(error.cursor(), Some(12));
}

#[test]
fn read_quoted_string_invalid_escape() {
    let error = StringReader::new("\"hello\\nworld\"")
        .read_quoted_string()
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderInvalidEscape));
    assert_eq!(error.cursor(), Some(7));
}

#[test]
fn read_quoted_string_invalid_quote_escape() {
    let error = StringReader::new("'hello\\\"'world")
        .read_quoted_string()
        .unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderInvalidEscape));
    assert_eq!(error.cursor(), Some(7));
}

fn string(reader: &mut StringReader) -> String {
    reader.read_string().unwrap()
}

#[test]
fn read_string_no_quotes() {
    check("hello world", string, "hello".into(), "hello", " world");
}

#[test]
fn read_string_single_quotes() {
    check(
        "'hello world'",
        string,
        "hello world".into(),
        "'hello world'",
        "",
    );
}

#[test]
fn read_string_double_quotes() {
    check(
        "\"hello world\"",
        string,
        "hello world".into(),
        "\"hello world\"",
        "",
    );
}

fn int(reader: &mut StringReader) -> i32 {
    reader.read_int().unwrap()
}

#[test]
fn read_int() {
    check("1234567890", int, 1_234_567_890, "1234567890", "");
}

#[test]
fn read_int_negative() {
    check("-1234567890", int, -1_234_567_890, "-1234567890", "");
}

#[test]
fn read_int_invalid() {
    let error = StringReader::new("12.34").read_int().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderInvalidInt));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_int_none() {
    let error = StringReader::new("").read_int().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedInt));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_int_with_remaining() {
    check(
        "1234567890 foo bar",
        int,
        1_234_567_890,
        "1234567890",
        " foo bar",
    );
}

#[test]
fn read_int_with_remaining_immediate() {
    check(
        "1234567890foo bar",
        int,
        1_234_567_890,
        "1234567890",
        "foo bar",
    );
}

fn long(reader: &mut StringReader) -> i64 {
    reader.read_long().unwrap()
}

#[test]
fn read_long() {
    check("1234567890", long, 1_234_567_890, "1234567890", "");
}

#[test]
fn read_long_negative() {
    check("-1234567890", long, -1_234_567_890, "-1234567890", "");
}

#[test]
fn read_long_invalid() {
    let error = StringReader::new("12.34").read_long().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderInvalidLong));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_long_none() {
    let error = StringReader::new("").read_long().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedLong));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_long_with_remaining() {
    check(
        "1234567890 foo bar",
        long,
        1_234_567_890,
        "1234567890",
        " foo bar",
    );
}

#[test]
fn read_long_with_remaining_immediate() {
    check(
        "1234567890foo bar",
        long,
        1_234_567_890,
        "1234567890",
        "foo bar",
    );
}

fn double(reader: &mut StringReader) -> f64 {
    reader.read_double().unwrap()
}

#[test]
fn read_double() {
    check("123", double, 123.0, "123", "");
}

#[test]
fn read_double_with_decimal() {
    check("12.34", double, 12.34, "12.34", "");
}

#[test]
fn read_double_negative() {
    check("-123", double, -123.0, "-123", "");
}

#[test]
fn read_double_invalid() {
    let error = StringReader::new("12.34.56").read_double().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderInvalidDouble));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_double_none() {
    let error = StringReader::new("").read_double().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedDouble));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_double_with_remaining() {
    check("12.34 foo bar", double, 12.34, "12.34", " foo bar");
}

#[test]
fn read_double_with_remaining_immediate() {
    check("12.34foo bar", double, 12.34, "12.34", "foo bar");
}

fn float(reader: &mut StringReader) -> f32 {
    reader.read_float().unwrap()
}

#[test]
fn read_float() {
    check("123", float, 123.0, "123", "");
}

#[test]
fn read_float_with_decimal() {
    check("12.34", float, 12.34, "12.34", "");
}

#[test]
fn read_float_negative() {
    check("-123", float, -123.0, "-123", "");
}

#[test]
fn read_float_invalid() {
    let error = StringReader::new("12.34.56").read_float().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderInvalidFloat));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_float_none() {
    let error = StringReader::new("").read_float().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedFloat));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_float_with_remaining() {
    check("12.34 foo bar", float, 12.34, "12.34", " foo bar");
}

#[test]
fn read_float_with_remaining_immediate() {
    check("12.34foo bar", float, 12.34, "12.34", "foo bar");
}

#[test]
fn expect_correct() {
    let mut reader = StringReader::new("abc");
    reader.expect(unit('a')).unwrap();
    assert_eq!(reader.cursor(), 1);
}

#[test]
fn expect_incorrect() {
    let error = StringReader::new("bcd").expect(unit('a')).unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedSymbol));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn expect_none() {
    let error = StringReader::new("").expect(unit('a')).unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedSymbol));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_boolean_correct() {
    let mut reader = StringReader::new("true");
    assert!(reader.read_boolean().unwrap());
    assert_eq!(reader.get_read(), "true");
}

#[test]
fn read_boolean_incorrect() {
    let error = StringReader::new("tuesday").read_boolean().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderInvalidBool));
    assert_eq!(error.cursor(), Some(0));
}

#[test]
fn read_boolean_none() {
    let error = StringReader::new("").read_boolean().unwrap_err();
    assert_eq!(error.error_type(), built_in(K::ReaderExpectedBool));
    assert_eq!(error.cursor(), Some(0));
}

// --- Beyond upstream: Java acceptance rules and exact messages. ---

#[test]
#[allow(clippy::float_cmp)]
fn java_number_acceptance() {
    for (input, value) in [("1.", 1.0), (".5", 0.5), ("-.5", -0.5), ("-1.", -1.0)] {
        assert_eq!(
            StringReader::new(input).read_double().unwrap(),
            value,
            "{input}"
        );
        #[allow(clippy::cast_possible_truncation)]
        let value = value as f32;
        assert_eq!(
            StringReader::new(input).read_float().unwrap(),
            value,
            "{input}"
        );
    }
    for input in [".", "-", "-.", "1-2", "--1"] {
        assert!(StringReader::new(input).read_double().is_err(), "{input}");
    }
    // `+`, exponents and `_` are never consumed.
    let mut reader = StringReader::new("1e5");
    assert_eq!(reader.read_double().unwrap(), 1.0);
    assert_eq!(reader.remaining(), "e5");
    assert!(StringReader::new("+1").read_int().is_err());
    assert!(StringReader::new("2147483648").read_int().is_err());
    assert_eq!(
        StringReader::new("-2147483648").read_int().unwrap(),
        i32::MIN
    );
    assert_eq!(StringReader::new("-0").read_int().unwrap(), 0);
}

#[test]
fn error_messages_are_brigadiers() {
    let error = StringReader::new("12.34").read_int().unwrap_err();
    assert_eq!(
        error.message(),
        "Invalid integer '12.34' at position 0: <--[HERE]"
    );
    let error = reader_at("foo tuesday", 4).read_boolean().unwrap_err();
    assert_eq!(
        error.message(),
        "Invalid bool, expected true or false but found 'tuesday' at position 4: foo <--[HERE]"
    );
    let error = StringReader::new("\"hello\\nworld\"")
        .read_quoted_string()
        .unwrap_err();
    assert_eq!(
        error.raw_message().string(),
        "Invalid escape sequence 'n' in quoted string"
    );
    let error = StringReader::new("bcd").expect(unit('a')).unwrap_err();
    assert_eq!(error.raw_message().string(), "Expected 'a'");
}

#[test]
fn whitespace_is_javas() {
    // U+00A0 (no-break space) is not Java whitespace; U+3000 and U+001F are.
    let mut reader = StringReader::new("\u{3000}\u{1F}\u{A0}x");
    reader.skip_whitespace();
    assert_eq!(reader.cursor(), 2);
}
