//! The English translation subset (`data/<version>/lang_en_us.json`).
//!
//! The server jar ships `assets/minecraft/lang/en_us.json`. Plank renders command feedback for
//! the console and RCON in English, so it keeps the keys whose prefix is in
//! [`LANG_PREFIXES`](crate::LANG_PREFIXES), sorted by key, in a committed JSON file that
//! `cargo xtask codegen` turns into `plank-data/src/generated/lang.rs`.
//!
//! The subset is refreshed by `cargo xtask extract-data` (from the downloaded jar) or by
//! `cargo xtask extract-lang` (from a local copy of `en_us.json`, by default the decompiled
//! reference in `reference/vanilla-src/assets/minecraft/lang/en_us.json`).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::util::{self, workspace_root};
use crate::{LANG_PREFIXES, TARGET_VERSION};

/// Path of the jar entry holding the English translations.
pub const JAR_ENTRY: &str = "assets/minecraft/lang/en_us.json";

/// File name of the subset under `data/<version>/`.
pub const DATA_FILE: &str = "lang_en_us.json";

/// Whether `key` belongs to the subset.
pub fn wanted(key: &str) -> bool {
    LANG_PREFIXES.iter().any(|prefix| key.starts_with(prefix))
}

/// The subset of a full `en_us.json`, sorted by key (byte order).
pub fn subset(full: &Value) -> Result<BTreeMap<String, String>> {
    let object = full.as_object().context("en_us.json must be an object")?;
    object
        .iter()
        .filter(|(key, _)| wanted(key))
        .map(|(key, value)| {
            let text = value
                .as_str()
                .with_context(|| format!("translation {key} is not a string"))?;
            Ok((key.clone(), text.to_owned()))
        })
        .collect()
}

/// Writes the subset of `full` into `data/<version>/` (pretty JSON, trailing newline).
pub fn write_subset(out_dir: &Path, full: &Value) -> Result<usize> {
    let subset = subset(full)?;
    let mut text = serde_json::to_string_pretty(&subset)?;
    text.push('\n');
    util::write_if_changed(&out_dir.join(DATA_FILE), &text)?;
    Ok(subset.len())
}

/// `cargo xtask extract-lang`: refresh the subset from a local `en_us.json`.
pub fn run(from: Option<PathBuf>) -> Result<()> {
    let source = from.unwrap_or_else(default_source);
    let text = fs::read_to_string(&source).with_context(|| {
        format!(
            "reading {} (pass --from or set PLANK_REFERENCE_DIR)",
            source.display()
        )
    })?;
    let full: Value = serde_json::from_str(&text)?;
    let out = workspace_root().join("data").join(TARGET_VERSION);
    let count = write_subset(&out, &full)?;
    println!(
        "wrote {count} translations into {}",
        out.join(DATA_FILE).display()
    );
    println!("Next: cargo xtask codegen");
    Ok(())
}

/// `$PLANK_REFERENCE_DIR` (or `reference/`) `/vanilla-src/assets/minecraft/lang/en_us.json`.
fn default_source() -> PathBuf {
    let reference = std::env::var_os("PLANK_REFERENCE_DIR")
        .map_or_else(|| workspace_root().join("reference"), PathBuf::from);
    reference.join("vanilla-src").join(JAR_ENTRY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subset_keeps_listed_prefixes_sorted() {
        let full = serde_json::json!({
            "commands.say.success": "x",
            "block.minecraft.stone": "Stone",
            "argument.id.invalid": "Invalid ID",
            "options.difficulty.easy": "Easy",
            "options.difficulty": "Difficulty",
        });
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
    }
}
