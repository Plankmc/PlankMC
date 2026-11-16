// Portions ported from Mojang Brigadier 1.3.11 (https://github.com/Mojang/brigadier).
// Copyright (c) Microsoft Corporation. All rights reserved.
// Licensed under the MIT license. See THIRD_PARTY_NOTICES.md for the full text.

//! Java semantics that Brigadier relies on, reproduced for Rust strings.
//!
//! Brigadier runs on Java `String`s, so every position is a UTF-16 code unit index and several
//! library functions differ subtly from their Rust counterparts. The helpers here mirror the
//! Java behaviour the vanilla server exhibits:
//!
//! * [`is_whitespace`] is `Character.isWhitespace(char)` (it excludes the no-break spaces and
//!   includes U+001C..U+001F, unlike [`char::is_whitespace`]).
//! * [`to_lower_case_root`] is `String.toLowerCase(Locale.ROOT)`.
//! * [`compare_to_ignore_case`] and [`compare_to`] are `String.compareToIgnoreCase` and
//!   `String.compareTo`.
//! * [`string_hash`] is `String.hashCode`.
//! * [`format_double`] and [`format_float`] are `Double.toString` and `Float.toString` (the
//!   shortest-representation algorithm of current JDKs).
//! * [`utf16_len`] and [`utf16_substring`] measure and slice in UTF-16 code units.

use std::cmp::Ordering;

/// `Character.isWhitespace(char)` for one UTF-16 code unit.
///
/// True for U+0009..U+000D, U+001C..U+001F and the Unicode space, line and paragraph
/// separators except the no-break spaces U+00A0, U+2007 and U+202F.
pub fn is_whitespace(unit: u16) -> bool {
    matches!(
        unit,
        0x0009..=0x000D
            | 0x001C..=0x0020
            | 0x1680
            | 0x2000..=0x2006
            | 0x2008..=0x200A
            | 0x2028
            | 0x2029
            | 0x205F
            | 0x3000
    )
}

/// `String.toLowerCase(Locale.ROOT)`.
///
/// Rust's full Unicode lower-casing matches Java's root-locale mapping, including the final
/// sigma rule and U+0130 (which becomes two characters, so the result can be longer than the
/// input in UTF-16 units, exactly as in Java).
pub fn to_lower_case_root(input: &str) -> String {
    input.to_lowercase()
}

/// Number of UTF-16 code units in `input` (Java's `String.length()`).
pub fn utf16_len(input: &str) -> usize {
    input.encode_utf16().count()
}

/// Encodes `input` as UTF-16 code units.
pub fn to_utf16(input: &str) -> Vec<u16> {
    input.encode_utf16().collect()
}

/// `units[start..end]` as a Rust string, with both bounds clamped to the slice.
///
/// Java would keep a surrogate half when a range splits a surrogate pair; a Rust string cannot
/// hold one, so such a half becomes U+FFFD (the only intended deviation, see the crate docs).
pub fn utf16_substring(units: &[u16], start: usize, end: usize) -> String {
    let end = end.min(units.len());
    let start = start.min(end);
    String::from_utf16_lossy(&units[start..end])
}

/// `s.substring(start, end)` measured in UTF-16 code units (clamped, see [`utf16_substring`]).
pub fn substring(input: &str, start: usize, end: usize) -> String {
    utf16_substring(&to_utf16(input), start, end)
}

/// `String.compareTo`: lexicographic order of UTF-16 code units, then length.
pub fn compare_to(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `String.compareToIgnoreCase`.
///
/// Characters are compared after `Character.toUpperCase` and then `Character.toLowerCase`
/// (simple, one-to-one case mappings); supplementary characters are compared as code points as
/// current JDKs do. When one string is a prefix of the other, the shorter one sorts first.
pub fn compare_to_ignore_case(a: &str, b: &str) -> Ordering {
    let mut left = a.chars();
    let mut right = b.chars();
    while let (Some(x), Some(y)) = (left.next(), right.next()) {
        if x == y {
            continue;
        }
        let diff = compare_char_ignore_case(x, y);
        if diff != Ordering::Equal {
            return diff;
        }
    }
    utf16_len(a).cmp(&utf16_len(b))
}

fn compare_char_ignore_case(x: char, y: char) -> Ordering {
    let ux = simple_upper(x);
    let uy = simple_upper(y);
    if ux == uy {
        return Ordering::Equal;
    }
    simple_lower(ux).cmp(&simple_lower(uy))
}

/// `Character.toUpperCase(int)`: the one-to-one mapping, or the character itself when Unicode
/// only defines a multi-character upper case form.
fn simple_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(single), None) => single,
        _ => c,
    }
}

/// `Character.toLowerCase(int)`: the one-to-one mapping (U+0130 maps to `i`).
fn simple_lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// `String.hashCode`: `s[0]*31^(n-1) + ... + s[n-1]` over UTF-16 units, with `int` overflow.
pub fn string_hash(input: &str) -> i32 {
    input.encode_utf16().fold(0i32, |hash, unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(unit))
    })
}

/// `Double.toString(double)`.
///
/// Uses the shortest decimal that uniquely identifies the value (JDK 19 and later), plain
/// notation for magnitudes in `[1e-3, 1e7)` and computerized scientific notation (`1.0E-5`)
/// otherwise; there is always at least one digit after the decimal point.
pub fn format_double(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    let magnitude = value.abs();
    render_java_decimal(
        value.is_sign_negative(),
        &format!("{magnitude:e}"),
        (1e-3..1e7).contains(&magnitude),
    )
}

/// `Float.toString(float)`, with the same rules as [`format_double`] for `f32` precision.
pub fn format_float(value: f32) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value == 0.0 {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    let magnitude = value.abs();
    render_java_decimal(
        value.is_sign_negative(),
        &format!("{magnitude:e}"),
        (1e-3f32..1e7f32).contains(&magnitude),
    )
}

/// Turns Rust's shortest scientific form (`d.ddde±x`) into Java's layout.
fn render_java_decimal(negative: bool, scientific: &str, plain: bool) -> String {
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((scientific, "0"));
    let exponent: i64 = exponent.parse().unwrap_or(0);
    let digits: String = mantissa.chars().filter(char::is_ascii_digit).collect();
    let mut out = String::with_capacity(digits.len() + 8);
    if negative {
        out.push('-');
    }
    if plain {
        // The value is 0.d1d2d3... * 10^(exponent + 1).
        let point = exponent + 1;
        if point <= 0 {
            out.push_str("0.");
            for _ in 0..(-point) {
                out.push('0');
            }
            out.push_str(&digits);
        } else {
            let point = usize::try_from(point).unwrap_or(usize::MAX);
            if digits.len() <= point {
                out.push_str(&digits);
                for _ in digits.len()..point {
                    out.push('0');
                }
                out.push_str(".0");
            } else {
                out.push_str(&digits[..point]);
                out.push('.');
                out.push_str(&digits[point..]);
            }
        }
    } else {
        out.push_str(&digits[..1]);
        out.push('.');
        if digits.len() > 1 {
            out.push_str(&digits[1..]);
        } else {
            out.push('0');
        }
        out.push('E');
        out.push_str(&exponent.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_whitespace_differs_from_rust() {
        assert!(is_whitespace(u16::from(b' ')));
        assert!(is_whitespace(0x1C));
        assert!(!is_whitespace(0x00A0));
        assert!(!is_whitespace(0x2007));
        assert!(!is_whitespace(0x202F));
        assert!(is_whitespace(0x3000));
        assert!(!is_whitespace(u16::from(b'a')));
    }

    #[test]
    fn double_to_string_matches_java() {
        assert_eq!(format_double(1.0), "1.0");
        assert_eq!(format_double(-100.0), "-100.0");
        assert_eq!(format_double(12.34), "12.34");
        assert_eq!(format_double(0.001), "0.001");
        assert_eq!(format_double(0.0001), "1.0E-4");
        assert_eq!(format_double(1.5e-5), "1.5E-5");
        assert_eq!(format_double(1e7), "1.0E7");
        assert_eq!(format_double(9_999_999.0), "9999999.0");
        assert_eq!(format_double(-2_147_483_648.0), "-2.147483648E9");
        assert_eq!(format_double(f64::MAX), "1.7976931348623157E308");
        assert_eq!(format_double(-f64::MAX), "-1.7976931348623157E308");
        assert_eq!(format_double(f64::MIN_POSITIVE), "2.2250738585072014E-308");
        assert_eq!(format_double(-0.0), "-0.0");
        assert_eq!(format_double(f64::NAN), "NaN");
        assert_eq!(format_double(f64::NEG_INFINITY), "-Infinity");
    }

    #[test]
    fn float_to_string_matches_java() {
        assert_eq!(format_float(1.0), "1.0");
        assert_eq!(format_float(-100.0), "-100.0");
        assert_eq!(format_float(12.34), "12.34");
        assert_eq!(format_float(f32::MAX), "3.4028235E38");
        assert_eq!(format_float(0.1), "0.1");
        assert_eq!(format_float(1.0e-5), "1.0E-5");
    }

    #[test]
    fn compare_ignore_case() {
        assert_eq!(compare_to_ignore_case("bar", "Bar"), Ordering::Equal);
        assert_eq!(compare_to_ignore_case("apple", "Bar"), Ordering::Less);
        assert_eq!(compare_to_ignore_case("ba", "bar"), Ordering::Less);
        assert_eq!(compare_to_ignore_case("_", "a"), Ordering::Less);
        assert_eq!(compare_to_ignore_case("_", "A"), Ordering::Less);
        // Case-insensitive order uses the lower-case forms ('_' is 0x5F, 'a' is 0x61), while
        // the case-sensitive order compares raw units ('A' is 0x41).
        assert_eq!(compare_to("_", "A"), Ordering::Greater);
    }

    #[test]
    fn hash_matches_java() {
        assert_eq!(string_hash(""), 0);
        assert_eq!(string_hash("a"), 97);
        assert_eq!(string_hash("hello"), 99_162_322);
        // Overflow wraps like Java's int arithmetic.
        assert_eq!(string_hash("polygenelubricants"), i32::MIN);
    }

    #[test]
    fn substring_in_utf16_units() {
        let s = "a\u{1F600}b";
        assert_eq!(utf16_len(s), 4);
        assert_eq!(substring(s, 1, 3), "\u{1F600}");
        assert_eq!(substring(s, 3, 4), "b");
        assert_eq!(substring(s, 1, 2), "\u{FFFD}");
        assert_eq!(substring(s, 3, 99), "b");
    }
}
