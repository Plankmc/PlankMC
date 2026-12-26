//! The English translations Plank renders itself.
//!
//! The official server jar ships `assets/minecraft/lang/en_us.json`, the client's English
//! translations. The server needs the subset that renders what
//! it writes to the console, the log and RCON: command feedback, argument and parse errors,
//! permission errors, chat formats, disconnect, join/quit and death messages, and the names
//! those messages carry, such as items, entities, effects, enchantments, attributes and
//! advancements (clients translate on their side). [`subset`] filters it by
//! [`LANG_PREFIXES`]; the result is installed into `plank_data::lang` at startup.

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
/// parse errors, permission errors, chat formats, disconnect, join/quit and death messages,
/// game mode and difficulty names need when they are rendered for the console or RCON, and the
/// names those messages take as arguments. Item names (`item.minecraft.`, `block.minecraft.`
/// for block items, `filled_map.` for explorer maps) appear in `/give` feedback; `/clear`
/// fails with `clear.failed.*`; `advancements.` holds the titles in announcements.
/// `translation.test.` pins the formatter against the vanilla test strings.
pub const LANG_PREFIXES: &[&str] = &[
    "advMode.",
    "advancement.",
    "advancements.",
    "argument.",
    "arguments.",
    "attribute.name.",
    "block.minecraft.",
    "chat.",
    "clear.",
    "command.",
    "commands.",
    "death.",
    "disconnect.",
    "effect.minecraft.",
    "enchantment.level.",
    "enchantment.minecraft.",
    "entity.",
    "filled_map.",
    "gameMode.",
    "item.minecraft.",
    "multiplayer.",
    "options.difficulty.",
    "parsing.",
    "particle.",
    "permissions.",
    "recipe.",
    "slot.",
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

    use std::collections::BTreeSet;

    /// Key prefixes that Plank's code names and the table leaves out, with the reason.
    const LEFT_OUT: &[(&str, &str)] = &[
        ("build.", "shown above the player's hotbar only"),
        (
            "container.",
            "window titles and notices for one client, and slot names",
        ),
        (
            "event.minecraft.raid",
            "the raid's boss bar, translated by the client",
        ),
        ("inventory.", "slot argument names, not translation keys"),
        ("sign.", "sent to the player who clicked only"),
        ("sleep.", "shown above the players' hotbars only"),
        (
            "structure_block.",
            "sent to the player who used the block only",
        ),
    ];

    /// The Rust sources under `dir` that are compiled into the server, without their tests.
    fn sources(dir: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "tests" {
                    sources(&path, out);
                }
            } else if path.extension().is_some_and(|extension| extension == "rs")
                && !name.starts_with("tests")
            {
                let mut text = std::fs::read_to_string(&path).unwrap();
                if let Some(tests) = text.find("#[cfg(test)]\nmod tests") {
                    text.truncate(tests);
                }
                out.push(text);
            }
        }
    }

    /// The translation key, or the fixed start of one, that a string literal beginning `text`
    /// names. `keys` are all translation keys.
    fn named_key<'a>(text: &'a str, keys: &BTreeSet<&str>) -> Option<&'a str> {
        let end = text.find(|c: char| !(c.is_ascii_alphanumeric() || "_./-{}:".contains(c)))?;
        if !text[end..].starts_with('"') {
            return None;
        }
        let literal = &text[..end];
        let stem = literal.split('{').next().unwrap_or(literal);
        let built = stem.len() < literal.len() || literal.ends_with('.');
        let starts_a_key = || {
            keys.range(stem..)
                .next()
                .is_some_and(|key| key.starts_with(stem))
        };
        (stem.contains('.') && (keys.contains(stem) || (built && starts_a_key()))).then_some(stem)
    }

    #[test]
    fn every_key_the_server_names_is_kept_or_left_out_for_a_reason() {
        let full = crate::testing::assets().unwrap().translations().unwrap();
        let keys: BTreeSet<&str> = full.keys().map(String::as_str).collect();
        let crates = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut texts = Vec::new();
        for name in ["app", "data", "game", "items", "server", "types"] {
            sources(&crates.join(format!("plank-{name}/src")), &mut texts);
        }
        let mut missing = BTreeSet::new();
        for text in &texts {
            for (at, _) in text.match_indices('"') {
                let Some(stem) = named_key(&text[at + 1..], &keys) else {
                    continue;
                };
                let kept = LANG_PREFIXES
                    .iter()
                    .any(|prefix| stem.starts_with(prefix) || prefix.starts_with(stem));
                if !kept && !LEFT_OUT.iter().any(|(prefix, _)| stem.starts_with(prefix)) {
                    missing.insert(stem.to_owned());
                }
            }
        }
        assert!(
            missing.is_empty(),
            "neither kept nor left out: {missing:#?}"
        );
    }
}
