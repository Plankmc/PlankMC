//! A Java `.properties` reader/writer (the subset Minecraft uses).

use std::time::{SystemTime, UNIX_EPOCH};

/// Parsed key/value pairs, in the order the file listed them.
///
/// Java's `Properties` is a `Hashtable`, so the order its `store` writes is unspecified;
/// keeping the order read lets a write-back (one key changed) leave the file's order alone.
#[derive(Debug, Clone, Default)]
pub struct Properties {
    entries: Vec<(String, String)>,
    /// The keys whose entry was read from several lines joined by a backslash.
    joined: Vec<String>,
}

impl PartialEq for Properties {
    /// `Hashtable` equality: the same keys and values, whatever the order.
    fn eq(&self, other: &Self) -> bool {
        self.entries.len() == other.entries.len()
            && self
                .entries
                .iter()
                .all(|(key, value)| other.get(key) == Some(value.as_str()))
    }
}

impl Eq for Properties {}

impl Properties {
    /// Parses properties text: `key=value` or `key: value` lines, `#`/`!` comments, backslash
    /// escapes (`\n`, `\t`, `\uXXXX`, ...) and line continuations.
    pub fn parse(text: &str) -> Self {
        let mut props = Self::default();
        let mut logical = String::new();
        for raw in text.lines() {
            let line = raw.trim_start();
            if logical.is_empty()
                && (line.is_empty() || line.starts_with('#') || line.starts_with('!'))
            {
                continue;
            }
            // An odd number of trailing backslashes continues the line.
            let trailing = line.chars().rev().take_while(|&c| c == '\\').count();
            if trailing % 2 == 1 {
                logical.push_str(&line[..line.len() - 1]);
                continue;
            }
            let joined = !logical.is_empty();
            logical.push_str(line);
            props.put_read(&logical, joined);
            logical.clear();
        }
        if !logical.is_empty() {
            props.put_read(&logical, true);
        }
        props
    }

    /// Takes one entry of a file, a later one replacing an earlier one.
    fn put_read(&mut self, line: &str, joined: bool) {
        let (key, value) = split_key_value(line);
        let key = unescape(&key);
        self.joined.retain(|other| *other != key);
        if joined {
            self.joined.push(key.clone());
        }
        self.put(key, unescape(&value));
    }

    /// Whether the value of `key` was read from joined lines, and so may hold the text of
    /// another key's line.
    pub(crate) fn is_joined(&self, key: &str) -> bool {
        self.joined.iter().any(|other| other == key)
    }

    /// The value of `key`, unescaped.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value.as_str())
    }

    /// Sets `key` to `value` (unescaped text), keeping its place when it already exists.
    pub fn set(&mut self, key: &str, value: &str) {
        self.put(key.to_owned(), value.to_owned());
    }

    fn put(&mut self, key: String, value: String) {
        match self
            .entries
            .iter_mut()
            .find(|(existing, _)| *existing == key)
        {
            Some(entry) => entry.1 = value,
            None => self.entries.push((key, value)),
        }
    }

    /// Serializes like Java's `Properties.store(writer, "Minecraft server properties")`,
    /// with the current date.
    pub fn to_file_string(&self) -> String {
        self.to_file_string_with_date(&java_date(SystemTime::now()))
    }

    /// [`Properties::to_file_string`] with an explicit `Date.toString()` text, so tests are
    /// independent of the clock.
    fn to_file_string_with_date(&self, date: &str) -> String {
        let mut out = String::from("#Minecraft server properties\n");
        out.push('#');
        out.push_str(date);
        out.push('\n');
        for (key, value) in &self.entries {
            out.push_str(&escape(key, true));
            out.push('=');
            out.push_str(&escape(value, false));
            out.push('\n');
        }
        out
    }
}

/// Java's `Date.toString()` in UTC: `EEE MMM dd HH:mm:ss UTC yyyy`. Java prints the JVM's
/// local zone abbreviation where this says `UTC`.
fn java_date(now: SystemTime) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let seconds = now.duration_since(UNIX_EPOCH).map_or(0, |elapsed| {
        i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
    });
    let days = seconds.div_euclid(86_400);
    let of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    // 1970-01-01 was a Thursday.
    let weekday = WEEKDAYS[usize::try_from((days + 4).rem_euclid(7)).unwrap_or(0)];
    let month = MONTHS[usize::try_from(month - 1).unwrap_or(0)];
    format!(
        "{weekday} {month} {day:02} {:02}:{:02}:{:02} UTC {year}",
        of_day / 3600,
        of_day % 3600 / 60,
        of_day % 60
    )
}

/// The civil date of `days` since 1970-01-01 (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = u32::try_from(day_of_year - (153 * month_prime + 2) / 5 + 1).unwrap_or(0);
    let month = u32::try_from(if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    })
    .unwrap_or(0);
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn split_key_value(line: &str) -> (String, String) {
    let mut key = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                key.push('\\');
                if let Some(next) = chars.next() {
                    key.push(next);
                }
            }
            '=' | ':' => break,
            c if c.is_whitespace() => {
                // Whitespace may be followed by an optional separator.
                while chars.peek().is_some_and(|c| c.is_whitespace()) {
                    chars.next();
                }
                if chars.peek().is_some_and(|&c| c == '=' || c == ':') {
                    chars.next();
                }
                break;
            }
            c => key.push(c),
        }
    }
    let value: String = chars.collect::<String>().trim_start().to_owned();
    (key, value)
}

fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('f') => out.push('\u{c}'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Some(decoded) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(decoded);
                } else {
                    out.push_str("\\u");
                    out.push_str(&hex);
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// Java's `Properties.saveConvert(text, escapeSpace, escapeUnicode=false)`: a `Writer`
/// keeps every non-ASCII character literal, escaping only the ASCII specials.
fn escape(text: &str, is_key: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.chars().enumerate() {
        let code = u32::from(c);
        if code > 0x3d && code < 0x7f {
            // The common case: printable ASCII except '=' needs no escape ('\\' is doubled).
            if c == '\\' {
                out.push_str("\\\\");
            } else {
                out.push(c);
            }
            continue;
        }
        match c {
            ' ' => {
                if i == 0 || is_key {
                    out.push('\\');
                }
                out.push(' ');
            }
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\u{c}' => out.push_str("\\f"),
            '=' | ':' | '#' | '!' => {
                out.push('\\');
                out.push(c);
            }
            // escapeUnicode is false: control and non-ASCII characters stay literal.
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn parses_vanilla_file() {
        let text = "#Minecraft server properties\n#Sat Nov 14 2026\nmotd=\\u00A7aHello World\nlevel-type=minecraft\\:flat\nserver-ip=\nkey with spaces : value\n";
        let props = Properties::parse(text);
        assert_eq!(props.get("motd"), Some("§aHello World"));
        assert_eq!(props.get("level-type"), Some("minecraft:flat"));
        assert_eq!(props.get("server-ip"), Some(""));
        assert_eq!(props.get("key"), Some("with spaces : value"));
    }

    #[test]
    fn line_continuation() {
        let props = Properties::parse("motd=Hello \\\n    World\n");
        assert_eq!(props.get("motd"), Some("Hello World"));
    }

    #[test]
    fn a_value_from_joined_lines_is_known() {
        let props = Properties::parse("a=1\\\nb=2\nc=3\nd=4\\\n");
        assert_eq!(props.get("a"), Some("1b=2"));
        assert!(props.is_joined("a"));
        assert!(!props.is_joined("c"));
        assert!(props.is_joined("d"));
        let again = Properties::parse("a=1\\\n2\na=3\n");
        assert!(!again.is_joined("a"));
    }

    #[test]
    fn roundtrip_escapes() {
        let mut props = Properties::default();
        props.set("motd", "§aHi=there");
        props.set("level-type", "minecraft:normal");
        let text = props.to_file_string();
        assert!(text.contains("motd=§aHi\\=there"));
        assert!(text.contains("level-type=minecraft\\:normal"));
        assert_eq!(Properties::parse(&text), props);
    }

    /// The official writer's format, built here rather than read from a golden file:
    /// `Properties.store(writer, "Minecraft server properties")` writes the comment, the
    /// date line, then each entry through `saveConvert` with `escapeUnicode=false`.
    #[test]
    fn writes_the_official_store_format() {
        let mut props = Properties::default();
        props.set("motd", "§aHi=there");
        props.set("level-type", "minecraft:normal");
        props.set("empty", "");
        props.set("spaced", " leading and trailing ");
        props.set("controls", "a\tb\nc");
        let date = "Sat Nov 14 12:34:56 UTC 2026";
        let text = props.to_file_string_with_date(date);

        let mut official = String::from("#Minecraft server properties\n");
        official.push_str("#Sat Nov 14 12:34:56 UTC 2026\n");
        official.push_str("motd=§aHi\\=there\n");
        official.push_str("level-type=minecraft\\:normal\n");
        official.push_str("empty=\n");
        official.push_str("spaced=\\ leading and trailing \n");
        official.push_str("controls=a\\tb\\nc\n");
        assert_eq!(text, official);
        assert_eq!(Properties::parse(&text), props);
    }

    /// A write-back keeps the order the file had, so changing one key does not reshuffle it.
    #[test]
    fn write_back_keeps_the_read_order() {
        let mut props = Properties::parse("zeta=1\nalpha=2\nmid=3\n");
        props.set("zeta", "changed");
        props.set("new", "4");
        let text = props.to_file_string_with_date("Sat Nov 14 2026");
        assert_eq!(
            text,
            "#Minecraft server properties\n#Sat Nov 14 2026\n\
             zeta=changed\nalpha=2\nmid=3\nnew=4\n"
        );
    }

    #[test]
    fn the_date_line_reads_like_javas_date() {
        assert_eq!(java_date(UNIX_EPOCH), "Thu Jan 01 00:00:00 UTC 1970");
        assert_eq!(
            java_date(UNIX_EPOCH + Duration::from_secs(1_000_000_000)),
            "Sun Sep 09 01:46:40 UTC 2001"
        );
        assert_eq!(
            java_date(UNIX_EPOCH + Duration::from_secs(1_700_000_000)),
            "Tue Nov 14 22:13:20 UTC 2023"
        );
    }
}
