//! `cargo xtask extract-data`, game data step: the generator output the domain crates decode.
//!
//! Writes six minified JSON files into `data/<version>/` (ADR 0005; copied next to the crates
//! that decode them by `cargo xtask codegen`):
//!
//! * `item_components.json`: the default components of every item, from
//!   `reports/minecraft/components/item/`. Shape: `{"common": {type: value}, "items": {item:
//!   {type: value}}}` with items in registry (network id) order. A type is in `common` when every
//!   item has it and more than half of the items share one value; an item lists only the types
//!   that are not in `common` or whose value differs from it. The defaults of an item are
//!   `common` overlaid with its own entry.
//! * `recipe_unlocks.json`: recipe id → the criteria of the hidden `advancement/recipes/` tree
//!   that unlock it (any one suffices), in recipe registry order. Each criterion is one of
//!   `{"trigger": "minecraft:inventory_changed", "items": <item or #tag>}`,
//!   `{"trigger": "minecraft:inventory_changed", "slots_occupied_min": n}`,
//!   `{"trigger": "minecraft:enter_block", "block": <block>}` or
//!   `{"trigger": "minecraft:tick"}`. The `recipe_unlocked` criterion every advancement carries
//!   for its own recipe is implied and not listed.
//! * `loot_blocks.json`: `{"predicates": {id: predicate}, "tables": {id: table}}`: every table of
//!   `loot_table/blocks/` in identifier order, values unchanged, plus the predicate files the
//!   tables reference by id (`"condition": "minecraft:tool/can_silk_touch"`).
//! * `loot_entities.json`: the same shape for `loot_table/entities/` (ids
//!   `minecraft:entities/<mob>` and `minecraft:entities/<mob>/<variant>`), whose tables have type
//!   `minecraft:entity`.
//!
//! * `loot_chests.json`: the same shape for the container tables `loot_table/chests/`,
//!   `barrels/`, `dispensers/` and `pots/` (ids `minecraft:chests/...`), whose tables have type
//!   `minecraft:chest`: the tables a `LootTable` of a container block entity or container entity
//!   names; and the `archaeology/` tables (type `minecraft:archaeology`, ids
//!   `minecraft:archaeology/...`) a brushable block's `LootTable` names.
//!
//! The recipes themselves are not extracted any more: they are read from the official
//! server jar at startup, verified and sorted there, so this step only lists the pack's
//! recipe ids and their registry order to order the unlocks by.
//!
//! Every assumption a decoder relies on is verified here, so a new version fails extraction
//! instead of producing data the crates misread.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};

use crate::extract::{
    collect_json_files, read_json, vanilla_identifier_order, write_json_minified,
};

/// What the game data step reads from the rest of the extraction.
pub struct Inputs<'a> {
    /// `generated/reports`.
    pub reports: &'a Path,
    /// `generated/data/minecraft` (the vanilla data pack).
    pub pack: &'a Path,
    /// `data/<version>`.
    pub out: &'a Path,
    /// Item ids in network id order.
    pub items: &'a [String],
    /// Entries of every static and data-driven registry.
    pub registries: &'a BTreeMap<String, BTreeSet<String>>,
    /// The item tags that exist (tag ids without `#`); the tags themselves are resolved
    /// from the server jar at startup, so only existence is checked here.
    pub item_tags: &'a BTreeSet<String>,
}

impl Inputs<'_> {
    fn registry(&self, name: &str) -> Result<&BTreeSet<String>> {
        self.registries
            .get(name)
            .with_context(|| format!("registry {name} missing from the extracted data"))
    }

    fn has_item(&self, id: &str) -> bool {
        self.registries
            .get("minecraft:item")
            .is_some_and(|items| items.contains(id))
    }

    fn has_item_tag(&self, tag: &str) -> bool {
        self.item_tags.contains(tag)
    }
}

pub fn run(inputs: &Inputs<'_>) -> Result<()> {
    let components = item_components(inputs).context("item_components.json")?;
    write_json_minified(&inputs.out.join("item_components.json"), &components)?;

    let unlocks = recipe_unlocks(inputs).context("recipe_unlocks.json")?;
    write_json_minified(&inputs.out.join("recipe_unlocks.json"), &unlocks)?;

    let loot = loot_blocks(inputs).context("loot_blocks.json")?;
    write_json_minified(&inputs.out.join("loot_blocks.json"), &loot)?;
    let loot = loot_entities(inputs).context("loot_entities.json")?;
    write_json_minified(&inputs.out.join("loot_entities.json"), &loot)?;

    let advancements = advancements(inputs).context("advancements.json")?;
    write_json_minified(&inputs.out.join("advancements.json"), &advancements)?;
    let loot = loot_chests(inputs).context("loot_chests.json")?;
    write_json_minified(&inputs.out.join("loot_chests.json"), &loot)?;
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

// ---------------------------------------------------------------------------------------------
// Recipe unlocks
// ---------------------------------------------------------------------------------------------

fn recipe_unlocks(inputs: &Inputs<'_>) -> Result<Value> {
    // The recipes themselves are read from the server jar at startup; here only
    // their ids and registry order are listed, to check the rewarded recipes
    // against and to order the unlocks by.
    let recipe_ids: Vec<String> = registry_files(&inputs.pack.join("recipe"))?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let files = registry_files(&inputs.pack.join("advancement/recipes"))?;
    let blocks = inputs.registry("minecraft:block")?;
    let mut by_recipe: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for (id, path) in &files {
        let advancement = read_json(path)?;
        if id == "minecraft:root" {
            ensure!(
                advancement["criteria"]
                    .as_object()
                    .is_some_and(|c| c.values().all(|v| v["trigger"] == "minecraft:impossible"))
                    && advancement.get("rewards").is_none(),
                "recipes/root is not the expected empty root"
            );
            continue;
        }
        let (recipe, criteria) = unlock_criteria(inputs, blocks, &advancement)
            .with_context(|| format!("advancement recipes/{}", &id["minecraft:".len()..]))?;
        ensure!(
            recipe_ids.contains(&recipe),
            "{id}: unknown recipe {recipe}"
        );
        ensure!(
            by_recipe.insert(recipe.clone(), criteria).is_none(),
            "recipe {recipe} is rewarded by more than one advancement"
        );
    }

    // Recipe registry order.
    let mut out = Map::new();
    for id in &recipe_ids {
        if let Some(criteria) = by_recipe.remove(id) {
            out.insert(id.clone(), Value::Array(criteria));
        }
    }
    println!("recipe_unlocks: {} recipes", out.len());
    Ok(Value::Object(out))
}

/// Returns the rewarded recipe and the unlock criteria of one `recipes/` advancement.
fn unlock_criteria(
    inputs: &Inputs<'_>,
    blocks: &BTreeSet<String>,
    advancement: &Value,
) -> Result<(String, Vec<Value>)> {
    let object = advancement.as_object().context("not an object")?;
    for key in object.keys() {
        ensure!(
            ["parent", "criteria", "requirements", "rewards"].contains(&key.as_str()),
            "unexpected key `{key}`"
        );
    }
    ensure!(
        advancement["parent"] == "minecraft:recipes/root",
        "unexpected parent"
    );
    let rewards = advancement["rewards"].as_object().context("no rewards")?;
    ensure!(rewards.len() == 1, "rewards other than recipes");
    let [recipe] = rewards["recipes"]
        .as_array()
        .context("no reward recipes")?
        .as_slice()
    else {
        bail!("not exactly one reward recipe");
    };
    let recipe = recipe.as_str().context("recipe id")?.to_owned();

    let criteria = advancement["criteria"].as_object().context("no criteria")?;
    let [group] = advancement["requirements"]
        .as_array()
        .context("no requirements")?
        .as_slice()
    else {
        bail!("not exactly one requirement group");
    };
    let group: BTreeSet<&str> = group
        .as_array()
        .context("requirement group")?
        .iter()
        .map(|v| v.as_str().context("criterion name"))
        .collect::<Result<_>>()?;
    let names: BTreeSet<&str> = criteria.keys().map(String::as_str).collect();
    ensure!(
        group == names,
        "the requirement group is not every criterion"
    );

    let mut has_the_recipe = false;
    let mut out = Vec::new();
    for (name, criterion) in criteria {
        match unlock_criterion(inputs, blocks, &recipe, criterion).with_context(|| name.clone())? {
            Some(unlock) => out.push(unlock),
            None => has_the_recipe = true,
        }
    }
    ensure!(has_the_recipe, "no recipe_unlocked criterion");
    ensure!(!out.is_empty(), "no unlock criterion");
    Ok((recipe, out))
}

/// Classifies one criterion: `None` for the `recipe_unlocked` criterion of the rewarded recipe,
/// else the compact unlock criterion.
fn unlock_criterion(
    inputs: &Inputs<'_>,
    blocks: &BTreeSet<String>,
    recipe: &str,
    criterion: &Value,
) -> Result<Option<Value>> {
    let trigger = criterion["trigger"].as_str().context("trigger")?;
    let conditions = criterion.get("conditions");
    let fields = |expected: &[&str]| -> Result<&Map<String, Value>> {
        let c = conditions
            .and_then(Value::as_object)
            .context("no conditions")?;
        ensure!(
            c.keys().map(String::as_str).eq(expected.iter().copied()),
            "unexpected conditions {c:?}"
        );
        Ok(c)
    };
    match trigger {
        "minecraft:recipe_unlocked" => {
            ensure!(
                fields(&["recipes"])?["recipes"] == recipe,
                "unlocks another recipe"
            );
            Ok(None)
        }
        "minecraft:inventory_changed" => {
            let c = conditions
                .and_then(Value::as_object)
                .context("no conditions")?;
            if c.contains_key("slots") {
                let min = fields(&["slots"])?["slots"]
                    .as_object()
                    .filter(|s| s.len() == 1)
                    .and_then(|s| s.get("occupied"))
                    .and_then(Value::as_object)
                    .filter(|o| o.len() == 1)
                    .and_then(|o| o.get("min"))
                    .and_then(Value::as_u64)
                    .context("slots condition other than occupied.min")?;
                Ok(Some(json!({"trigger": trigger, "slots_occupied_min": min})))
            } else {
                let [predicate] = fields(&["items"])?["items"]
                    .as_array()
                    .context("items list")?
                    .as_slice()
                else {
                    bail!("not exactly one item predicate");
                };
                let predicate = predicate.as_object().context("item predicate")?;
                ensure!(
                    predicate.len() == 1,
                    "item predicate with more than `items`"
                );
                let items = predicate
                    .get("items")
                    .context("item predicate without items")?;
                check_ingredient(inputs, items)?;
                ensure!(items.is_string(), "item list predicates are not expected");
                Ok(Some(json!({"trigger": trigger, "items": items})))
            }
        }
        "minecraft:enter_block" => {
            let block = fields(&["blocks"])?["blocks"]
                .as_str()
                .context("blocks must be one block id")?;
            ensure!(blocks.contains(block), "unknown block {block}");
            Ok(Some(json!({"trigger": trigger, "block": block})))
        }
        "minecraft:tick" => {
            ensure!(
                conditions.is_none_or(|c| c.as_object().is_some_and(Map::is_empty)),
                "tick with conditions"
            );
            Ok(Some(json!({"trigger": trigger})))
        }
        _ => bail!("trigger {trigger} is not one of the four recipe unlock kinds"),
    }
}

// ---------------------------------------------------------------------------------------------
// Block loot tables
// ---------------------------------------------------------------------------------------------

fn loot_blocks(inputs: &Inputs<'_>) -> Result<Value> {
    let files = registry_files(&inputs.pack.join("loot_table/blocks"))?;
    let blocks = inputs.registry("minecraft:block")?;
    let mut tables = Map::new();
    let mut references = BTreeSet::new();
    for (path_id, path) in &files {
        let block = path_id.as_str();
        let id = format!("minecraft:blocks/{}", &block["minecraft:".len()..]);
        let table = read_json(path)?;
        ensure!(blocks.contains(block), "{id}: no block {block}");
        ensure!(
            table["type"] == "minecraft:block",
            "{id}: not a block table"
        );
        ensure!(
            table["random_sequence"] == id.as_str(),
            "{id}: unexpected random_sequence"
        );
        check_loot(inputs, &table, &mut references).with_context(|| id.clone())?;
        tables.insert(id, table);
    }
    let predicates = loot_predicates(inputs, references)?;
    println!(
        "loot_blocks: {} tables, {} referenced predicates",
        tables.len(),
        predicates.len()
    );
    Ok(json!({ "predicates": predicates, "tables": tables }))
}

// ---------------------------------------------------------------------------------------------
// Entity loot tables
// ---------------------------------------------------------------------------------------------

fn loot_entities(inputs: &Inputs<'_>) -> Result<Value> {
    let files = registry_files(&inputs.pack.join("loot_table/entities"))?;
    let types = inputs.registry("minecraft:entity_type")?;
    let mut tables = Map::new();
    let mut references = BTreeSet::new();
    for (path_id, path) in &files {
        let path_id = path_id.as_str();
        let name = &path_id["minecraft:".len()..];
        let id = format!("minecraft:entities/{name}");
        let table = read_json(path)?;
        // `entities/<mob>` belongs to an entity type; sub-tables (`entities/sheep/white`) to the
        // type named by their first path segment.
        let owner = format!("minecraft:{}", name.split('/').next().unwrap_or(name));
        ensure!(types.contains(&owner), "{id}: no entity type {owner}");
        ensure!(
            table["type"] == "minecraft:entity",
            "{id}: not an entity table"
        );
        ensure!(
            table["random_sequence"] == id.as_str(),
            "{id}: unexpected random_sequence"
        );
        check_loot(inputs, &table, &mut references).with_context(|| id.clone())?;
        tables.insert(id, table);
    }
    let predicates = loot_predicates(inputs, references)?;
    println!(
        "loot_entities: {} tables, {} referenced predicates",
        tables.len(),
        predicates.len()
    );
    Ok(json!({ "predicates": predicates, "tables": tables }))
}

// ---------------------------------------------------------------------------------------------
// Container loot tables
// ---------------------------------------------------------------------------------------------

/// The directories of `loot_table/` whose tables fill containers (`RandomizableContainer`),
/// with the table type each carries (archaeology's tables roll one item for a brush).
const CONTAINER_LOOT_DIRS: [(&str, &str); 5] = [
    ("chests", "minecraft:chest"),
    ("barrels", "minecraft:chest"),
    ("dispensers", "minecraft:chest"),
    ("pots", "minecraft:chest"),
    ("archaeology", "minecraft:archaeology"),
];

fn loot_chests(inputs: &Inputs<'_>) -> Result<Value> {
    let mut tables = Map::new();
    let mut references = BTreeSet::new();
    for (dir, table_type) in CONTAINER_LOOT_DIRS {
        let files = registry_files(&inputs.pack.join("loot_table").join(dir))?;
        for (path_id, path) in &files {
            let name = &path_id["minecraft:".len()..];
            let id = format!("minecraft:{dir}/{name}");
            let table = read_json(path)?;
            ensure!(
                table["type"] == table_type,
                "{id}: not a {table_type} table"
            );
            if dir == "archaeology" {
                ensure!(
                    table["random_sequence"] == id.as_str(),
                    "{id}: unexpected random_sequence"
                );
            }
            check_loot(inputs, &table, &mut references).with_context(|| id.clone())?;
            tables.insert(id, table);
        }
    }
    let predicates = loot_predicates(inputs, references)?;
    println!(
        "loot_chests: {} tables, {} referenced predicates",
        tables.len(),
        predicates.len()
    );
    Ok(json!({ "predicates": predicates, "tables": tables }))
}

/// The predicate files referenced by id, and the ones they reference in turn, by id.
fn loot_predicates(
    inputs: &Inputs<'_>,
    references: BTreeSet<String>,
) -> Result<Map<String, Value>> {
    // Predicate files referenced by id, and the ones they reference in turn.
    let mut predicates = Map::new();
    let mut pending: Vec<String> = references.into_iter().collect();
    while let Some(reference) = pending.pop() {
        if predicates.contains_key(&reference) {
            continue;
        }
        let path = reference
            .strip_prefix("minecraft:")
            .context("predicate namespace")?;
        let predicate = read_json(&inputs.pack.join("predicate").join(format!("{path}.json")))
            .with_context(|| format!("predicate {reference}"))?;
        let mut more = BTreeSet::new();
        check_loot(inputs, &predicate, &mut more).with_context(|| reference.clone())?;
        pending.extend(more);
        predicates.insert(reference, predicate);
    }
    predicates.sort_keys();
    Ok(predicates)
}

fn check_item(inputs: &Inputs<'_>, value: &Value) -> Result<()> {
    let id = value.as_str().context("expected an item id")?;
    ensure!(id != "minecraft:air", "air is not allowed");
    ensure!(inputs.has_item(id), "unknown item {id}");
    Ok(())
}

fn check_ingredient(inputs: &Inputs<'_>, value: &Value) -> Result<()> {
    match value {
        Value::String(s) => match s.strip_prefix('#') {
            Some(tag) => {
                ensure!(inputs.has_item_tag(tag), "unknown item tag #{tag}");
                Ok(())
            }
            None => check_item(inputs, value),
        },
        Value::Array(list) => {
            ensure!(!list.is_empty(), "empty ingredient");
            list.iter().try_for_each(|v| check_item(inputs, v))
        }
        _ => bail!("malformed ingredient {value}"),
    }
}

/// Checks item and tag entries and collects predicate references (string `condition`s).
fn check_loot(inputs: &Inputs<'_>, value: &Value, references: &mut BTreeSet<String>) -> Result<()> {
    match value {
        Value::Object(object) => {
            match object.get("type").and_then(Value::as_str) {
                Some("minecraft:item") if object.contains_key("name") => {
                    check_item(inputs, &object["name"])?;
                }
                Some("minecraft:tag") => {
                    // The tag is `name`, or (expanding entries of 26.x) `items` with a `#`.
                    let tag = object
                        .get("name")
                        .or_else(|| object.get("items"))
                        .and_then(Value::as_str)
                        .context("tag entry name")?;
                    let tag = tag.strip_prefix('#').unwrap_or(tag);
                    ensure!(inputs.has_item_tag(tag), "unknown item tag #{tag}");
                }
                _ => {}
            }
            for (key, v) in object {
                match (key.as_str(), v) {
                    ("condition" | "term", Value::String(reference)) => {
                        references.insert(reference.clone());
                    }
                    ("terms", Value::Array(terms)) => {
                        for term in terms {
                            if let Value::String(reference) = term {
                                references.insert(reference.clone());
                            } else {
                                check_loot(inputs, term, references)?;
                            }
                        }
                    }
                    ("modifier", Value::String(reference)) => {
                        bail!("item modifier reference {reference} is not supported");
                    }
                    _ => check_loot(inputs, v, references)?,
                }
            }
            Ok(())
        }
        Value::Array(list) => list
            .iter()
            .try_for_each(|v| check_loot(inputs, v, references)),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------------------------------
// Advancements
// ---------------------------------------------------------------------------------------------

/// `advancements.json`: every advancement of the vanilla data pack, keyed by id, values
/// unchanged, sorted by id (the order `serde_json` writes objects in). The game reads the
/// criteria (trigger and conditions), requirements, rewards, display and parent.
///
/// Verified here: every criterion is non-empty, every requirement names a criterion of its
/// advancement, every parent exists, and a visible root has a background (vanilla's
/// `Advancement.validate`).
fn advancements(inputs: &Inputs<'_>) -> Result<Value> {
    let dir = inputs.pack.join("advancement");
    let files = registry_files(&dir)?;
    let ids: BTreeSet<&str> = files.iter().map(|(id, _)| id.as_str()).collect();
    let mut entries = BTreeMap::new();
    for (id, file) in &files {
        let value = read_json(file)?;
        let object = value
            .as_object()
            .with_context(|| format!("advancement {id} is not an object"))?;
        let criteria = object
            .get("criteria")
            .and_then(Value::as_object)
            .with_context(|| format!("advancement {id} has no criteria"))?;
        ensure!(!criteria.is_empty(), "advancement {id} has no criteria");
        let names: BTreeSet<&str> = criteria.keys().map(String::as_str).collect();
        if let Some(requirements) = object.get("requirements") {
            let mut referenced = BTreeSet::new();
            for set in requirements
                .as_array()
                .with_context(|| format!("advancement {id} requirements"))?
            {
                let set = set
                    .as_array()
                    .with_context(|| format!("advancement {id} requirement entry"))?;
                ensure!(!set.is_empty(), "advancement {id} has an empty requirement");
                for name in set {
                    let name = name.as_str().context("requirement name")?;
                    ensure!(
                        names.contains(name),
                        "advancement {id} requires unknown criterion {name}"
                    );
                    referenced.insert(name);
                }
            }
            ensure!(
                referenced == names,
                "advancement {id}: requirements do not name every criterion"
            );
        }
        if let Some(parent) = object.get("parent") {
            let parent = parent.as_str().context("parent")?;
            ensure!(
                ids.contains(parent),
                "advancement {id} has unknown parent {parent}"
            );
        }
        if let Some(display) = object.get("display") {
            ensure!(
                object.contains_key("parent") || display.get("background").is_some(),
                "visible root advancement {id} has no background"
            );
        }
        entries.insert(id.clone(), value);
    }
    println!("advancements: {} entries", entries.len());
    Ok(Value::Object(entries.into_iter().collect()))
}
