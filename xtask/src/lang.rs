//! `cargo xtask extract-lang`: dump the English translation subset for debugging.
//!
//! The subset is Mojang's content and is not committed: Plank reads it from the official
//! server jar at runtime (`plank-mojang`). This command writes it into the ignored
//! `target/xtask-cache/` folder for inspection, from a local `en_us.json` (default: the
//! decompiled reference under `reference/vanilla-src`).

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::util::{self, workspace_root};

/// Reads `en_us.json` and writes the kept subset to the target cache.
pub fn run(from: Option<PathBuf>) -> Result<()> {
    let source = from.unwrap_or_else(default_source);
    let text = fs::read_to_string(&source).with_context(|| {
        format!(
            "reading {} (pass --from or set PLANK_REFERENCE_DIR)",
            source.display()
        )
    })?;
    let full: Value = serde_json::from_str(&text)?;
    let full = full.as_object().context("en_us.json must be an object")?;
    let subset = plank_mojang::lang::subset(full)?;
    let out = util::cache_dir("lang")?.join("lang_en_us.json");
    let mut json = serde_json::to_string_pretty(&subset)?;
    json.push('\n');
    util::write_if_changed(&out, &json)?;
    println!("wrote {} translations into {}", subset.len(), out.display());
    Ok(())
}

/// `$PLANK_REFERENCE_DIR` (or `reference/`) `/vanilla-src/assets/minecraft/lang/en_us.json`.
fn default_source() -> PathBuf {
    let reference = std::env::var_os("PLANK_REFERENCE_DIR")
        .map_or_else(|| workspace_root().join("reference"), PathBuf::from);
    reference
        .join("vanilla-src")
        .join(plank_mojang::lang::JAR_ENTRY)
}
