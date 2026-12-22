//! `cargo xtask extract-data`, game data step: the generator output the domain crates decode.
//!
//! Writes one minified JSON file into `data/<version>/` (ADR 0005; copied next to the crate
//! that decodes it by `cargo xtask codegen`):
//!
//! * `item_components.json`: the default components of every item, from
//!   `reports/minecraft/components/item/`. Shape: `{"common": {type: value}, "items": {item:
//!   {type: value}}}` with items in registry (network id) order. A type is in `common` when every
//!   item has it and more than half of the items share one value; an item lists only the types
//!   that are not in `common` or whose value differs from it. The defaults of an item are
//!   `common` overlaid with its own entry.
//!
//! The recipes, the advancements (the recipe unlock tree included), the loot tables with their
//! predicates and the trial spawner configs are not extracted: they are read from the official
//! server jar at startup and verified there.
//!
//! Every assumption a decoder relies on is verified here, so a new version fails extraction
//! instead of producing data the crates misread.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::extract::{
    collect_json_files, read_json, vanilla_identifier_order, write_json_minified,
};

/// What the game data step reads from the rest of the extraction.
pub struct Inputs<'a> {
    /// `generated/reports`.
    pub reports: &'a Path,
    /// `data/<version>`.
    pub out: &'a Path,
    /// Item ids in network id order.
    pub items: &'a [String],
    /// Entries of every static and data-driven registry.
    pub registries: &'a BTreeMap<String, BTreeSet<String>>,
}

impl Inputs<'_> {
    fn registry(&self, name: &str) -> Result<&BTreeSet<String>> {
        self.registries
            .get(name)
            .with_context(|| format!("registry {name} missing from the extracted data"))
    }
}

pub fn run(inputs: &Inputs<'_>) -> Result<()> {
    let components = item_components(inputs).context("item_components.json")?;
    write_json_minified(&inputs.out.join("item_components.json"), &components)?;

    Ok(())
}

/// Lists the JSON files of `dir` as `(minecraft:<relative path>, file)` in vanilla registry
/// order (identifier order of the resource files, `.json` included).
fn registry_files(dir: &Path) -> Result<Vec<(String, std::path::PathBuf)>> {
    let mut files = Vec::new();
    collect_json_files(dir, dir, &mut files)?;
    files.sort_by(|(a, _), (b, _)| {
        vanilla_identifier_order(&format!("{a}.json"), &format!("{b}.json"))
    });
    Ok(files)
}

// ---------------------------------------------------------------------------------------------
// Item components
// ---------------------------------------------------------------------------------------------

fn item_components(inputs: &Inputs<'_>) -> Result<Value> {
    let dir = inputs.reports.join("minecraft/components/item");
    let files: BTreeMap<String, std::path::PathBuf> = registry_files(&dir)?.into_iter().collect();
    let registry: BTreeSet<&str> = inputs.items.iter().map(String::as_str).collect();
    let reported: BTreeSet<&str> = files.keys().map(String::as_str).collect();
    let missing: Vec<_> = registry.difference(&reported).collect();
    let extra: Vec<_> = reported.difference(&registry).collect();
    ensure!(
        missing.is_empty() && extra.is_empty(),
        "component reports do not match the item registry: missing {missing:?}, extra {extra:?}"
    );
    let types = inputs.registry("minecraft:data_component_type")?;

    let mut per_item: Vec<(&str, Map<String, Value>)> = Vec::with_capacity(inputs.items.len());
    for item in inputs.items {
        let report = read_json(&files[item])?;
        let root = report.as_object().context("report root")?;
        ensure!(
            root.len() == 1,
            "{item}: unexpected report keys {:?}",
            root.keys().collect::<Vec<_>>()
        );
        let components = root
            .get("components")
            .and_then(Value::as_object)
            .with_context(|| format!("{item}: no components object"))?;
        for key in components.keys() {
            ensure!(
                types.contains(key),
                "{item}: unknown component type {key} (removals are not expected in defaults)"
            );
        }
        per_item.push((item, components.clone()));
    }

    // Types present on every item whose most frequent value covers more than half the items.
    let mut common: IndexMap<String, Value> = IndexMap::new();
    let everywhere: BTreeSet<&String> =
        per_item.first().map_or_default(|(_, c)| c.keys().collect());
    for ty in everywhere {
        if !per_item.iter().all(|(_, c)| c.contains_key(ty)) {
            continue;
        }
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        for (_, components) in &per_item {
            *counts
                .entry(serde_json::to_string(&components[ty])?)
                .or_default() += 1;
        }
        let (value, count) = counts
            .into_iter()
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
            .context("no items")?;
        if count * 2 > per_item.len() {
            common.insert(ty.clone(), serde_json::from_str(&value)?);
        }
    }

    let mut items = Map::new();
    for (item, components) in per_item {
        let own: Map<String, Value> = components
            .into_iter()
            .filter(|(ty, value)| common.get(ty) != Some(value))
            .collect();
        items.insert(item.to_owned(), Value::Object(own));
    }
    println!(
        "item_components: {} items, {} common types",
        items.len(),
        common.len()
    );
    Ok(json!({ "common": common, "items": items }))
}
