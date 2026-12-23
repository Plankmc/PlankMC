//! The English translations Plank renders itself.
//!
//! The official server jar ships `assets/minecraft/lang/en_us.json`, the client's English
//! translations. The server needs the subset that renders command feedback, argument and parse
//! errors, permission errors, chat formats, disconnect and join/quit messages, game mode and
//! difficulty names, and item and block names for the console and RCON (clients translate on
//! their side). [`subset`] filters it by [`LANG_PREFIXES`]; the result is installed into
//! `plank_data::lang` at startup.

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use serde_json::{Map, Value};

use crate::cache::Assets;

/// Path of the jar entry holding the English translations.
pub const JAR_ENTRY: &str = "assets/minecraft/lang/en_us.json";

/// Path of the jar entry listing the keys the server drops and renames as it loads the
/// translations.
pub const DEPRECATED_JAR_ENTRY: &str = "assets/minecraft/lang/deprecated.json";

/// Key prefixes of the English translations Plank keeps: what command feedback, argument and
/// parse errors, permission errors, chat formats, disconnect and join/quit messages, game mode
/// and difficulty names need when they are rendered for the console or RCON. Item names
/// (`item.minecraft.`, and `block.minecraft.` for block items) appear in `/give` feedback;
/// `/clear` fails with `clear.failed.*`. `translation.test.` pins the formatter against the
/// vanilla test strings.
pub const LANG_PREFIXES: &[&str] = &[
    "advMode.",
    "argument.",
    "arguments.",
    "block.minecraft.",
    "chat.",
    "clear.",
    "command.",
    "commands.",
    "disconnect.",
    "entity.minecraft.",
    "gameMode.",
    "item.minecraft.",
    "multiplayer.",
    "options.difficulty.",
    "parsing.",
    "permissions.",
    "snbt.",
    "translation.test.",
];

/// Whether `key` belongs to the subset.
pub fn wanted(key: &str) -> bool {
    LANG_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

/// The subset of a full `en_us.json`, sorted by key (byte order).
pub fn subset(full: &Map<String, Value>) -> Result<BTreeMap<String, String>> {
    full.iter()
        .filter(|(key, _)| wanted(key))
        .map(|(key, value)| {
            let text = value
                .as_str()
                .with_context(|| format!("translation {key} is not a string"))?;
            Ok((key.clone(), text.to_owned()))
        })
        .collect()
}

/// Applies `deprecated.json` as the server does on load: the `removed` keys go, then each
/// `renamed` text moves to its new key. A rename without a source text drops the target.
fn apply_deprecated(full: &mut Map<String, Value>, deprecated: &[u8]) -> Result<()> {
    let deprecated: Value =
        serde_json::from_slice(deprecated).context("parsing deprecated.json")?;
    let removed = deprecated["removed"]
        .as_array()
        .context("deprecated.json has no removed list")?;
    for key in removed.iter().filter_map(Value::as_str) {
        full.remove(key);
    }
    let renamed = deprecated["renamed"]
        .as_object()
        .context("deprecated.json has no renamed map")?;
    for (from, to) in renamed {
        let to = to
            .as_str()
            .with_context(|| format!("rename of {from} is not a string"))?;
        match full.remove(from) {
            Some(text) => full.insert(to.to_owned(), text),
            None => full.remove(to),
        };
    }
    Ok(())
}

impl Assets {
    /// The English translation subset from this release's server jar, as the server reads it.
    pub fn lang_subset(&self) -> Result<BTreeMap<String, String>> {
        let mut full = self.translations()?;
        let deprecated = self
            .entry(DEPRECATED_JAR_ENTRY)?
            .with_context(|| format!("{DEPRECATED_JAR_ENTRY} is not in the server jar"))?;
        apply_deprecated(&mut full, &deprecated)?;
        subset(&full)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(json: Value) -> Map<String, Value> {
        match json {
            Value::Object(map) => map,
            other => panic!("not an object: {other}"),
        }
    }

    #[test]
    fn subset_keeps_listed_prefixes_sorted() {
        let full = object(serde_json::json!({
            "commands.say.success": "x",
            "gui.done": "Done",
            "argument.id.invalid": "Invalid ID",
            "options.difficulty.easy": "Easy",
            "options.difficulty": "Difficulty",
        }));
        let subset = subset(&full).unwrap();
        let keys: Vec<&str> = subset.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            [
                "argument.id.invalid",
                "commands.say.success",
                "options.difficulty.easy"
            ]
        );
        assert_eq!(subset["commands.say.success"], "x");
    }

    #[test]
    fn deprecated_keys_are_removed_then_renamed() {
        let mut full = object(serde_json::json!({
            "commands.gone": "a",
            "commands.kept": "old",
            "commands.kept.new": "new",
            "commands.orphan": "b",
        }));
        let deprecated = serde_json::json!({
            "removed": ["commands.gone"],
            "renamed": {
                "commands.kept.new": "commands.kept",
                "commands.orphan.new": "commands.orphan",
            },
        });
        apply_deprecated(&mut full, deprecated.to_string().as_bytes()).unwrap();
        assert_eq!(full, object(serde_json::json!({"commands.kept": "new"})));
    }

    #[test]
    fn non_string_translations_are_reported() {
        let full = object(serde_json::json!({"command.x": 1}));
        let error = subset(&full).unwrap_err().to_string();
        assert!(error.contains("command.x"), "{error}");
    }

    #[test]
    fn every_prefix_is_a_prefix() {
        for prefix in LANG_PREFIXES {
            assert!(prefix.ends_with('.'), "{prefix}");
            assert!(wanted(&format!("{prefix}key")), "{prefix}");
        }
        assert!(!wanted("gui.done"));
    }
}
