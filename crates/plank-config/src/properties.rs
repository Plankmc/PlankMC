//! A Java `.properties` reader/writer (the subset Minecraft uses).

use std::collections::BTreeMap;

/// Parsed key/value pairs. Keys are kept sorted, which is how vanilla writes the file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Properties {
    entries: BTreeMap<String, String>,
}

impl Properties {
    /// Parses properties text: `key=value` or `key: value` lines, `#`/`!` comments, backslash
    /// escapes (`\n`, `\t`, `\uXXXX`, ...) and line continuations.
    pub fn parse(text: &str) -> Self {
        let mut entries = BTreeMap::new();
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
            logical.push_str(line);
            let (key, value) = split_key_value(&logical);
            entries.insert(unescape(&key), unescape(&value));
            logical.clear();
        }
        if !logical.is_empty() {
            let (key, value) = split_key_value(&logical);
            entries.insert(unescape(&key), unescape(&value));
        }
        Self { entries }
    }

    /// The value of `key`, unescaped.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Sets `key` to `value` (unescaped text).
    pub fn set(&mut self, key: &str, value: &str) {
        self.entries.insert(key.to_owned(), value.to_owned());
    }

    /// Serializes like vanilla: a header comment, then sorted `key=value` lines.
    pub fn to_file_string(&self) -> String {
        let mut out = String::from("#Minecraft server properties\n");
        for (key, value) in &self.entries {
            out.push_str(&escape(key, true));
            out.push('=');
            out.push_str(&escape(value, false));
            out.push('\n');
        }
        out
    }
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

fn escape(text: &str, is_key: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, c) in text.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            '=' | ':' | '#' | '!' => {
                out.push('\\');
                out.push(c);
            }
            ' ' if is_key || i == 0 => out.push_str("\\ "),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                // Java writes non-ASCII as \uXXXX (UTF-16 units).
                let mut units = [0u16; 2];
                for unit in c.encode_utf16(&mut units) {
                    use std::fmt::Write as _;
                    let _ = write!(out, "\\u{unit:04X}");
                }
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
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
    fn roundtrip_escapes() {
        let mut props = Properties::default();
        props.set("motd", "§aHi=there");
        props.set("level-type", "minecraft:normal");
        let text = props.to_file_string();
        assert!(text.contains("motd=\\u00A7aHi\\=there"));
        assert!(text.contains("level-type=minecraft\\:normal"));
        assert_eq!(Properties::parse(&text), props);
    }
}
