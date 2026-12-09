//! The one statistic Plank reads from Paper's statistics file (M11c1 PH): the player's
//! `minecraft:time_since_rest`, which seeds the phantom spawner's insomnia counter. The file
//! (`players/stats/<uuid>.json`) is never written.

use std::fs;
use std::path::Path;

/// The statistic's key inside `stats` / `minecraft:custom`.
const KEY: &str = "\"minecraft:time_since_rest\"";

/// The ticks since rest the statistics file at `path` records, `None` when the file is
/// missing, unreadable or has no such entry. A value out of the `i32` range saturates.
pub fn time_since_rest(path: &Path) -> Option<i32> {
    let text = fs::read_to_string(path).ok()?;
    parse_time_since_rest(&text)
}

/// [`time_since_rest`] of a file's text.
pub fn parse_time_since_rest(text: &str) -> Option<i32> {
    let at = text.find(KEY)? + KEY.len();
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || c == '-'))
        .unwrap_or(rest.len());
    let value: i64 = rest[..end].parse().ok()?;
    Some(i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_entry_of_a_paper_file() {
        let text = r#"{"stats":{"minecraft:custom":{"minecraft:play_time":1200,"minecraft:time_since_rest":73500,"minecraft:walk_one_cm":5}},"DataVersion":4440}"#;
        assert_eq!(parse_time_since_rest(text), Some(73_500));
    }

    #[test]
    fn absent_or_malformed_entries_are_none() {
        assert_eq!(parse_time_since_rest("{}"), None);
        assert_eq!(
            parse_time_since_rest(r#"{"minecraft:time_since_rest": "x"}"#),
            None
        );
        assert_eq!(
            time_since_rest(Path::new("definitely/not/a/stats/file.json")),
            None
        );
    }

    #[test]
    fn huge_values_saturate_and_spaces_are_allowed() {
        assert_eq!(
            parse_time_since_rest(r#"{"minecraft:time_since_rest" :  99999999999}"#),
            Some(i32::MAX)
        );
    }
}
