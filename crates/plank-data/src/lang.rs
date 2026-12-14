//! English translations and Java-compatible translation formatting.
//!
//! [`get`] looks a key up in the English translation subset of vanilla's `en_us.json` (the key
//! prefixes listed in `plank_mojang::lang::LANG_PREFIXES`: command feedback, argument and parse
//! errors, chat formats, disconnect messages, game mode and difficulty names, item and block
//! names). It is what the server uses to render translatable components as plain English for
//! the console and RCON; clients translate on their side.
//!
//! The translations are Mojang's content and are not in the repository: the startup code reads
//! them from the official server jar and calls [`install`] before the world opens. Tests
//! install them with `plank_mojang::testing::install_lang`; before that [`get`] returns `None`
//! and [`get_or_key`] the key.
//!
//! [`decompose`] and [`format()`] follow vanilla's `TranslatableContents`: `%s` takes the next
//! argument, `%<n>$s` takes argument `n` (1-based), `%%` is a literal `%`. Any other `%`
//! sequence, or a reference to a missing argument, makes the whole template render verbatim.

use std::fmt::Write as _;
use std::sync::OnceLock;

/// The installed table, sorted by key (byte order).
static EN_US: OnceLock<Vec<(String, String)>> = OnceLock::new();

/// Installs the English translation subset (idempotent: later calls are ignored). Sorts by key.
pub fn install(entries: impl IntoIterator<Item = (String, String)>) {
    let mut sorted: Vec<(String, String)> = entries.into_iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let _ = EN_US.set(sorted);
}

/// Whether the translations have been installed.
pub fn is_installed() -> bool {
    EN_US.get().is_some()
}

/// The English text of `key`, if it is in the kept subset.
pub fn get(key: &str) -> Option<&'static str> {
    let table = EN_US.get()?;
    table
        .binary_search_by(|(k, _)| k.as_str().cmp(key))
        .ok()
        .map(|index| table[index].1.as_str())
}

/// The English text of `key`, or the key itself when unknown (vanilla's
/// `Language.getOrDefault(key)`).
pub fn get_or_key(key: &str) -> &str {
    get(key).unwrap_or(key)
}

/// One piece of a decomposed template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part<'a> {
    /// Literal text (a `%%` becomes its own `"%"` piece).
    Text(&'a str),
    /// The argument at this 0-based index.
    Arg(usize),
}

/// Splits `template` into text and argument references for `arg_count` arguments, like
/// vanilla's `TranslatableContents.decomposeTemplate`.
///
/// Returns `None` when vanilla would fail to decompose it (an unsupported `%` sequence, a
/// stray `%`, or an argument index outside `0..arg_count`); vanilla then shows the template
/// itself as literal text.
pub fn decompose(template: &str, arg_count: usize) -> Option<Vec<Part<'_>>> {
    let bytes = template.as_bytes();
    let mut parts = Vec::new();
    let mut next_arg = 0usize;
    let mut literal_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            i += 1;
            continue;
        }
        // `%(?:(\d+)\$)?([A-Za-z%]|$)` starting at `i`.
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        let explicit = if j > i + 1 && j < bytes.len() && bytes[j] == b'$' {
            let index: usize = template[i + 1..j].parse().ok()?;
            j += 1;
            Some(index)
        } else {
            j = i + 1;
            None
        };
        let conversion = bytes.get(j).copied();
        match conversion {
            Some(c) if c.is_ascii_alphabetic() || c == b'%' => {}
            None => {}
            // No match at this `%`: it would end up inside literal text, which vanilla rejects.
            Some(_) => return None,
        }
        if i > literal_start {
            parts.push(Part::Text(&template[literal_start..i]));
        }
        match conversion {
            Some(b'%') if explicit.is_none() => parts.push(Part::Text("%")),
            Some(b's') => {
                let index = if let Some(n) = explicit {
                    n.checked_sub(1)?
                } else {
                    next_arg += 1;
                    next_arg - 1
                };
                if index >= arg_count {
                    return None;
                }
                parts.push(Part::Arg(index));
            }
            _ => return None,
        }
        i = j + 1;
        literal_start = i;
    }
    if literal_start < bytes.len() {
        parts.push(Part::Text(&template[literal_start..]));
    }
    Some(parts)
}

/// Formats `template` with `args` like vanilla renders a translatable component whose
/// arguments are plain strings; a template vanilla cannot decompose is returned verbatim.
pub fn format<S: AsRef<str>>(template: &str, args: &[S]) -> String {
    let Some(parts) = decompose(template, args.len()) else {
        return template.to_owned();
    };
    let mut out = String::with_capacity(template.len());
    for part in parts {
        match part {
            Part::Text(text) => out.push_str(text),
            Part::Arg(index) => {
                let _ = write!(out, "{}", args[index].as_ref());
            }
        }
    }
    out
}

/// Looks `key` up (falling back to the key) and formats it with `args`.
pub fn translate<S: AsRef<str>>(key: &str, args: &[S]) -> String {
    format(get_or_key(key), args)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install() {
        // In plank-data's own unit tests the crate is built twice (the test harness and the
        // copy plank-mojang depends on), so install into this copy from the shared cache
        // instead of calling plank_mojang::testing::install_lang.
        let assets = plank_mojang::testing::assets().expect("official server jar");
        super::install(assets.lang_subset().expect("translations"));
    }

    #[test]
    fn table_is_sorted_and_unique() {
        install();
        let table = EN_US.get().expect("installed");
        assert!(table.windows(2).all(|w| w[0].0 < w[1].0));
        assert!(table.len() > 900, "{}", table.len());
    }

    #[test]
    fn lookups() {
        install();
        assert_eq!(
            get("command.unknown.command"),
            Some("Unknown or incomplete command. See below for error")
        );
        assert_eq!(
            get("argument.player.unknown"),
            Some("That player does not exist")
        );
        assert_eq!(get("block.minecraft.stone"), Some("Stone"));
        assert_eq!(get("item.minecraft.stick"), Some("Stick"));
        assert_eq!(get("entity.minecraft.tnt"), Some("Primed TNT"));
        assert_eq!(get("entity.minecraft.arrow"), Some("Arrow"));
        assert_eq!(
            get("clear.failed.single"),
            Some("No items were found on player %s")
        );
        assert_eq!(get("gui.done"), None);
        assert_eq!(get_or_key("no.such.key"), "no.such.key");
    }

    #[test]
    fn formats_like_vanilla() {
        assert_eq!(format("%s and %s", &["a", "b"]), "a and b");
        assert_eq!(format("%2$s %1$s", &["a", "b"]), "b a");
        assert_eq!(format("%s %1$s %s", &["a", "b"]), "a a b");
        assert_eq!(format("100%% sure", &[] as &[&str]), "100% sure");
        assert_eq!(format("no args", &["x"]), "no args");
        // Failures render the template verbatim.
        assert_eq!(format("%s %s", &["a"]), "%s %s");
        assert_eq!(format("%d", &["1"]), "%d");
        assert_eq!(format("50% off", &[] as &[&str]), "50% off");
        assert_eq!(format("tail %", &[] as &[&str]), "tail %");
        assert_eq!(format("%0$s", &["a"]), "%0$s");
        assert_eq!(format("%1$%", &["a"]), "%1$%");
        assert_eq!(format("%1$", &["a"]), "%1$");
        assert_eq!(
            format("%99999999999999999999$s", &["a"]),
            "%99999999999999999999$s"
        );
    }

    #[test]
    fn vanilla_test_strings() {
        install();
        // `translation.test.*` are vanilla's own formatter test strings.
        assert_eq!(
            translate("translation.test.none", &[] as &[&str]),
            "Hello, world!"
        );
        assert_eq!(
            translate("translation.test.complex", &["a", "b", "c", "d"]),
            "Prefix, ab again b and a lastly c and also a again!"
        );
        assert_eq!(
            translate("translation.test.escape", &["a", "b"]),
            "%s %a %%s %%b"
        );
        assert_eq!(translate("translation.test.invalid", &["a"]), "hi %");
        assert_eq!(translate("translation.test.invalid2", &["a"]), "hi %  s");
        assert_eq!(
            translate("commands.say.success", &["x"]),
            "commands.say.success"
        );
        assert_eq!(
            translate(
                "chat.type.admin",
                &["Server", "Made Steve a server operator"]
            ),
            "[Server: Made Steve a server operator]"
        );
    }

    #[test]
    fn decompose_parts() {
        assert_eq!(
            decompose("[%s: %s]", 2).unwrap(),
            [
                Part::Text("["),
                Part::Arg(0),
                Part::Text(": "),
                Part::Arg(1),
                Part::Text("]")
            ]
        );
        assert_eq!(decompose("%%", 0).unwrap(), [Part::Text("%")]);
        assert!(decompose("%s", 0).is_none());
    }
}
