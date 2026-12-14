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
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use crate::util::{self, workspace_root};

/// Writes the templates of `version` into the target cache.
pub fn dump(version: &str) -> Result<()> {
    let game = plank_mojang::game_version(version)
        .with_context(|| format!("Minecraft {version} is not supported by plank-mojang"))?;
    let worldgen = workspace_root().join("data").join(version).join("worldgen");
    let features = read_map(&worldgen.join("feature.json"))?;
    let pools = read_map(&worldgen.join("template_pool.json"))?;
    let structures = read_map(&worldgen.join("structure.json"))?;
    let feature_refs = refs(&features);
    let pool_refs = refs(&pools);
    let structure_refs = refs(&structures);

    let assets = plank_mojang::Assets::ensure(game, &util::cache_dir("mojang")?)?;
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

/// One registry file `{id: entry}` as `(id, minified JSON)` pairs, sorted by id.
fn read_map(path: &Path) -> Result<Vec<(String, String)>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let value: Value = serde_json::from_str(&text)?;
    let object = value
        .as_object()
        .with_context(|| format!("{} must be an object", path.display()))?;
    let mut entries: Vec<(String, String)> = object
        .iter()
        .map(|(id, entry)| Ok((id.clone(), serde_json::to_string(entry)?)))
        .collect::<Result<_>>()?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(entries)
}

/// Borrows `(id, JSON)` pairs as `(&str, &str)` slices for the template selection.
fn refs(entries: &[(String, String)]) -> Vec<(&str, &str)> {
    entries
        .iter()
        .map(|(id, json)| (id.as_str(), json.as_str()))
        .collect()
}
