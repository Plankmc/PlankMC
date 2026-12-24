//! `cargo xtask extract-templates`: dump the structure templates for debugging.
//!
//! The templates are Mojang's creative content and are not committed: Plank reads them from
//! the official server jar at runtime (`plank-mojang`). This command writes the same dense-grid
//! JSON into the ignored `target/xtask-cache/structure_template/` folder, one file per family
//! (the first path segment of the id, one `"id":template` entry per line), so a template can be
//! inspected without the server. It also checks the total against
//! [`plank_mojang::templates::EXPECTED_TEMPLATES`] for the current release.

use std::collections::BTreeMap;
use std::fs;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::util;

/// Writes the templates of `version` into the target cache.
pub fn dump(version: &str) -> Result<()> {
    let version = util::release_of(version);
    let game = plank_mojang::game_version(version)
        .with_context(|| format!("Minecraft {version} is not supported by plank-mojang"))?;
    let assets = plank_mojang::Assets::ensure(game, &util::cache_dir("mojang")?)?;
    // The selection is read from the same jar pass as the templates themselves: the
    // worldgen tables it names are no longer committed files.
    let loaded = assets.registry_data()?;
    let feature_refs = refs(&loaded.worldgen.features);
    let pool_refs = refs(&loaded.worldgen.template_pools);
    let structure_refs = refs(&loaded.worldgen.structures);
    let templates = assets.templates(&plank_mojang::TemplateSelection {
        features: &feature_refs,
        template_pools: &pool_refs,
        structures: &structure_refs,
    })?;

    let mut families: BTreeMap<&str, Vec<&(String, String)>> = BTreeMap::new();
    for entry in &templates {
        families
            .entry(plank_mojang::templates::family(&entry.0))
            .or_default()
            .push(entry);
    }
    let dir = util::cache_dir("structure_template")?;
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    fs::create_dir_all(&dir)?;
    for (family, entries) in &families {
        let lines: Vec<String> = entries
            .iter()
            .map(|(id, entry)| format!("{}:{entry}", Value::String(id.clone())))
            .collect();
        let text = format!("{{\n{}\n}}\n", lines.join(",\n"));
        fs::write(dir.join(format!("{family}.json")), text)?;
    }
    let missing = templates
        .iter()
        .filter(|(_, entry)| entry == r#"{"missing":true}"#)
        .count();
    eprintln!(
        "structure templates: {} entries in {} families ({missing} missing), dumped into {}",
        templates.len(),
        families.len(),
        dir.display()
    );
    if version == plank_mojang::current().id {
        ensure!(
            templates.len() == plank_mojang::templates::EXPECTED_TEMPLATES,
            "{} templates, expected {}",
            templates.len(),
            plank_mojang::templates::EXPECTED_TEMPLATES
        );
    }
    Ok(())
}

/// Borrows `(id, JSON)` pairs as `(&str, &str)` slices for the template selection.
fn refs(entries: &[(String, String)]) -> Vec<(&str, &str)> {
    entries
        .iter()
        .map(|(id, json)| (id.as_str(), json.as_str()))
        .collect()
}
