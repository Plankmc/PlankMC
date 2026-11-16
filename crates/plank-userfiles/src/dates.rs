//! The date format of the ban lists: `yyyy-MM-dd HH:mm:ss Z` in the server's time zone, e.g.
//! `2026-11-15 18:20:00 +0100` (vanilla's `BanListEntry.DATE_FORMAT`).
//!
//! Vanilla parses with a lenient `SimpleDateFormat`, whose `Z` accepts an RFC 822 offset
//! (`+0100`) and the general forms `GMT`, `UTC`, `GMT+1:00`. Plank accepts the same and treats
//! anything else as unparsable (vanilla's fallbacks then apply: `created` becomes now and
//! `expires` never). Text after the zone is ignored, as `DateFormat.parse(String)` does.

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{Offset, TimeZone};

/// `ms` (epoch milliseconds) in `zone`, formatted as vanilla writes ban dates.
pub(crate) fn format(ms: i64, zone: &TimeZone) -> String {
    // Outside jiff's range (year ±9999) the date is clamped, which no real ban reaches.
    let (timestamp, zone) = Timestamp::from_millisecond(ms).map_or_else(
        |_| {
            let clamped = if ms < 0 {
                Timestamp::MIN
            } else {
                Timestamp::MAX
            };
            (clamped, TimeZone::UTC)
        },
        |timestamp| (timestamp, zone.clone()),
    );
    timestamp
        .to_zoned(zone)
        .strftime("%Y-%m-%d %H:%M:%S %z")
        .to_string()
}

/// Parses a ban date into epoch milliseconds; `None` when vanilla's parser would fail (this
/// includes `forever`).
pub(crate) fn parse(text: &str) -> Option<i64> {
    let mut parts = text.split_ascii_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let zone = parts.next()?;

    let mut date_fields = date.split('-');
    let year: i16 = number(date_fields.next()?)?;
    let month: i8 = number(date_fields.next()?)?;
    let day: i8 = number(date_fields.next()?)?;
    if date_fields.next().is_some() {
        return None;
    }
    let mut time_fields = time.split(':');
    let hour: i8 = number(time_fields.next()?)?;
    let minute: i8 = number(time_fields.next()?)?;
    let second: i8 = number(time_fields.next()?)?;
    if time_fields.next().is_some() {
        return None;
    }
    let offset = Offset::from_seconds(zone_offset_seconds(zone)?).ok()?;
    let civil = DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
    let timestamp = offset.to_timestamp(civil).ok()?;
    Some(timestamp.as_millisecond())
}

/// A decimal field of 1 to 4 digits.
fn number<T: std::str::FromStr>(text: &str) -> Option<T> {
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// The offset of a `Z` zone field in seconds: `±HHMM`, or `GMT`/`UTC` optionally followed by
/// `±H`, `±HH`, `±H:MM`, `±HH:MM` or `±HHMM`.
fn zone_offset_seconds(zone: &str) -> Option<i32> {
    if let Some(rest) = zone
        .strip_prefix("GMT")
        .or_else(|| zone.strip_prefix("UTC"))
    {
        if rest.is_empty() {
            return Some(0);
        }
        let (sign, digits) = split_sign(rest)?;
        let (hours, minutes) = match digits.split_once(':') {
            Some((h, m)) if m.len() == 2 => (h, m),
            None if digits.len() <= 2 => (digits, "0"),
            None if digits.len() == 4 => digits.split_at(2),
            _ => return None,
        };
        if hours.is_empty() || hours.len() > 2 {
            return None;
        }
        return hm(sign, number(hours)?, number(minutes)?);
    }
    let (sign, digits) = split_sign(zone)?;
    if digits.len() != 4 {
        return None;
    }
    let (hours, minutes) = digits.split_at(2);
    hm(sign, number(hours)?, number(minutes)?)
}

fn split_sign(text: &str) -> Option<(i32, &str)> {
    if let Some(rest) = text.strip_prefix('+') {
        Some((1, rest))
    } else {
        text.strip_prefix('-').map(|rest| (-1, rest))
    }
}

fn hm(sign: i32, hours: i32, minutes: i32) -> Option<i32> {
    (hours <= 23 && minutes <= 59).then(|| sign * (hours * 3600 + minutes * 60))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plus_one() -> TimeZone {
        TimeZone::fixed(Offset::from_seconds(3600).unwrap())
    }

    #[test]
    fn formats_in_the_given_zone() {
        // 2026-11-15T17:20:00Z
        let ms = 1_763_227_200_000;
        assert_eq!(format(ms, &TimeZone::UTC), "2025-11-15 17:20:00 +0000");
        assert_eq!(format(ms, &plus_one()), "2025-11-15 18:20:00 +0100");
    }

    #[test]
    fn parses_what_it_formats() {
        let ms = 1_763_227_200_000;
        assert_eq!(parse(&format(ms, &plus_one())), Some(ms));
        assert_eq!(parse("2025-11-15 17:20:00 +0000"), Some(ms));
        assert_eq!(parse("2025-11-15 12:20:00 -0500"), Some(ms));
    }

    #[test]
    fn accepts_general_zone_forms() {
        let ms = 1_763_227_200_000;
        assert_eq!(parse("2025-11-15 17:20:00 GMT"), Some(ms));
        assert_eq!(parse("2025-11-15 17:20:00 UTC"), Some(ms));
        assert_eq!(parse("2025-11-15 18:20:00 GMT+1:00"), Some(ms));
        assert_eq!(parse("2025-11-15 18:20:00 GMT+01:00"), Some(ms));
        assert_eq!(parse("2025-11-15 18:20:00 GMT+1"), Some(ms));
        assert_eq!(parse("2025-11-15 16:20:00 UTC-0100"), Some(ms));
        assert_eq!(parse("2025-11-15 17:20:00 +0000 trailing"), Some(ms));
    }

    #[test]
    fn rejects_everything_else() {
        for text in [
            "forever",
            "",
            "2025-11-15",
            "2025-11-15 17:20:00",
            "2025-11-15 17:20:00 CET",
            "2025-11-15 17:20:00 +01",
            "2025-13-15 17:20:00 +0000",
            "2025-11-15 25:20:00 +0000",
            "2025/11/15 17:20:00 +0000",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
    }
}
