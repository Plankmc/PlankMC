//! The loot tables and trial spawner configs of the built-in data pack, read in the
//! registry pass and verified here.
//!
//! The loader takes the folders and single files named in [`FOLDERS`] and
//! [`SINGLES`] and no others.
//!
//! Each table is checked and pushed into its packed block as soon as it is read, so
//! the texts are never held together. What needs the whole jar (item and item tag
//! existence, the predicates the tables name) is collected as name sets and checked
//! when the pass ends.

use std::collections::{BTreeMap, HashMap, HashSet};

use anyhow::{Context, Result, anyhow, bail, ensure};
use plank_data::loot::PackedTables;
use plank_data::packed::Packer;
use serde_json::Value;

/// The folders of `loot_table/` that are read whole, with the table type each holds.
const FOLDERS: [(&str, &str); 16] = [
    ("blocks/", "minecraft:block"),
    ("entities/", "minecraft:entity"),
    ("chests/", "minecraft:chest"),
    ("barrels/", "minecraft:chest"),
    ("dispensers/", "minecraft:chest"),
    ("pots/", "minecraft:chest"),
    ("archaeology/", "minecraft:archaeology"),
    ("equipment/", "minecraft:equipment"),
    ("spawners/", "minecraft:chest"),
    ("gameplay/fishing/", "minecraft:fishing"),
    ("gameplay/hero_of_the_village/", "minecraft:gift"),
    ("carve/", "minecraft:block_interact"),
    ("charged_creeper/", "minecraft:entity"),
    ("harvest/", "minecraft:block_interact"),
    ("shearing/", "minecraft:shearing"),
    ("till/", "minecraft:block_interact"),
];

/// The tables read one by one, with their types.
const SINGLES: [(&str, &str); 9] = [
    ("brush/armadillo", "minecraft:entity_interact"),
    ("gameplay/armadillo_shed", "minecraft:gift"),
    ("gameplay/cat_morning_gift", "minecraft:gift"),
    ("gameplay/chicken_lay", "minecraft:gift"),
    ("gameplay/fishing", "minecraft:fishing"),
    ("gameplay/panda_sneeze", "minecraft:gift"),
    ("gameplay/piglin_bartering", "minecraft:barter"),
    ("gameplay/sniffer_digging", "minecraft:gift"),
    ("gameplay/turtle_grow", "minecraft:gift"),
];

/// The folders whose tables must draw from the sequence of their own id.
const SEQUENCE_FOLDERS: [&str; 8] = [
    "blocks/",
    "entities/",
    "archaeology/",
    "carve/",
    "charged_creeper/",
    "harvest/",
    "shearing/",
    "till/",
];

/// The loot of one release, packed.
#[derive(Debug)]
pub struct LoadedLoot {
    /// The block tables and their predicates.
    pub block_tables: PackedTables,
    /// Every other table and their predicates.
    pub other_tables: PackedTables,
    /// The trial spawner configs, `(id, minified JSON)` sorted by id, one packed
    /// block.
    pub trial_spawners: Vec<u8>,
}

/// The path of a jar entry under the built-in pack's `loot_table` folder, without
/// `.json`, when the loader reads that table.
pub(super) fn table_path(entry_name: &str) -> Option<&str> {
    let path = entry_name
        .strip_prefix("data/minecraft/loot_table/")?
        .strip_suffix(".json")?;
    table_type(path).map(|_| path)
}

/// The id of one jar entry of the built-in pack's `trial_spawner` folder.
pub(super) fn trial_spawner_id(entry_name: &str) -> Option<String> {
    let rest = entry_name.strip_prefix("data/minecraft/trial_spawner/")?;
    let id_path = rest.strip_suffix(".json")?;
    Some(format!("minecraft:{id_path}"))
}

/// The table type the loader expects at `path`, `None` for a table it does not read.
fn table_type(path: &str) -> Option<&'static str> {
    SINGLES
        .iter()
        .find(|(single, _)| *single == path)
        .or_else(|| FOLDERS.iter().find(|(folder, _)| path.starts_with(folder)))
        .map(|(_, ty)| *ty)
}

/// What the tables of one group name, to be checked when the pass ends: each name
/// with the first table that names it.
#[derive(Default)]
struct Names {
    items: BTreeMap<String, String>,
    item_tags: BTreeMap<String, String>,
    predicates: BTreeMap<String, String>,
}

/// One group of tables being packed.
#[derive(Default)]
struct Group {
    packer: Packer,
    names: Names,
}

/// Collects the loot of one release over the pass.
pub(super) struct Collector {
    blocks: HashSet<&'static str>,
    entity_types: HashSet<&'static str>,
    block_tables: Group,
    other_tables: Group,
    seen: HashSet<String>,
    trial_spawners: Vec<(String, String)>,
}

/// The entries of the static registry `name`.
fn static_names(version: plank_data::GameVersion, name: &str) -> Result<HashSet<&'static str>> {
    let registry = plank_data::registry::static_registry_for(version, name)
        .with_context(|| format!("registry {name} missing from the static registries"))?;
    Ok(registry.entries.iter().copied().collect())
}

impl Collector {
    pub(super) fn new(version: plank_data::GameVersion) -> Result<Self> {
        Ok(Self::with_names(
            static_names(version, "minecraft:block")?,
            static_names(version, "minecraft:entity_type")?,
        ))
    }

    fn with_names(blocks: HashSet<&'static str>, entity_types: HashSet<&'static str>) -> Self {
        Self {
            blocks,
            entity_types,
            block_tables: Group::default(),
            other_tables: Group::default(),
            seen: HashSet::new(),
            trial_spawners: Vec::new(),
        }
    }

    /// Checks the table at `path` (a [`table_path`]) and packs its text.
    pub(super) fn table(&mut self, path: &str, value: &Value) -> Result<()> {
        let id = format!("minecraft:{path}");
        self.check_and_push(path, &id, value)
            .with_context(|| format!("loot table {id}"))
    }

    fn check_and_push(&mut self, path: &str, id: &str, value: &Value) -> Result<()> {
        let expected = table_type(path).context("not a table the loader reads")?;
        ensure!(
            value["type"] == expected,
            "not a {expected} table: type {}",
            value["type"]
        );
        if SEQUENCE_FOLDERS.iter().any(|f| path.starts_with(f)) {
            ensure!(value["random_sequence"] == id, "unexpected random_sequence");
        }
        if let Some(block) = path.strip_prefix("blocks/") {
            let block = format!("minecraft:{block}");
            ensure!(self.blocks.contains(block.as_str()), "no block {block}");
        }
        if let Some(entity) = path.strip_prefix("entities/") {
            // `entities/<mob>` belongs to an entity type; a sub-table
            // (`entities/sheep/white`) to the type its first segment names.
            let owner = format!("minecraft:{}", entity.split('/').next().unwrap_or(entity));
            ensure!(
                self.entity_types.contains(owner.as_str()),
                "no entity type {owner}"
            );
        }
        ensure!(self.seen.insert(id.to_owned()), "appears twice");
        let group = if path.starts_with("blocks/") {
            &mut self.block_tables
        } else {
            &mut self.other_tables
        };
        walk(value, id, &mut group.names)?;
        group
            .packer
            .push(id, &serde_json::to_string(value)?)
            .map_err(|error| anyhow!("{error}"))
    }

    /// Keeps one trial spawner config.
    pub(super) fn trial_spawner(&mut self, id: String, text: String) {
        self.trial_spawners.push((id, text));
    }

    /// Fails unless every folder gave a table and every single table was there, and
    /// there is a trial spawner config.
    pub(super) fn check_complete(&self) -> Result<()> {
        for (folder, _) in FOLDERS {
            let prefix = format!("minecraft:{folder}");
            ensure!(
                self.seen.iter().any(|id| id.starts_with(&prefix)),
                "loot_table/{folder}: no tables in the server jar"
            );
        }
        for (single, _) in SINGLES {
            ensure!(
                self.seen.contains(&format!("minecraft:{single}")),
                "loot table minecraft:{single} is not in the server jar"
            );
        }
        ensure!(
            !self.trial_spawners.is_empty(),
            "trial_spawner: no entries in the server jar"
        );
        Ok(())
    }

    /// Checks what waited for the whole jar and finishes the blocks. `items` and
    /// `item_tags` are what exists; `predicates` are the pack's predicate files.
    pub(super) fn finish(
        mut self,
        items: &HashSet<String>,
        item_tags: &HashSet<String>,
        predicates: &[(String, String)],
    ) -> Result<LoadedLoot> {
        let texts: HashMap<&str, &str> = predicates
            .iter()
            .map(|(id, text)| (id.as_str(), text.as_str()))
            .collect();
        // The two table packers are finished, one after the other, before any further
        // one is created: each holds a compressor.
        let blocks = self.block_tables.packer.finish();
        let others = self.other_tables.packer.finish();
        let blocks = blocks.map_err(|error| anyhow!("{error}"))?;
        let others = others.map_err(|error| anyhow!("{error}"))?;
        self.trial_spawners.sort();
        let trial_spawners = plank_data::packed::pack_entries(self.trial_spawners)
            .map_err(|error| anyhow!("{error}"))?;
        Ok(LoadedLoot {
            block_tables: finish_group(blocks, self.block_tables.names, items, item_tags, &texts)?,
            other_tables: finish_group(others, self.other_tables.names, items, item_tags, &texts)?,
            trial_spawners,
        })
    }
}

/// Resolves the predicates a group names, the ones they name in turn included, then
/// checks the group's items and item tags.
fn finish_group(
    tables: Vec<u8>,
    mut names: Names,
    items: &HashSet<String>,
    item_tags: &HashSet<String>,
    texts: &HashMap<&str, &str>,
) -> Result<PackedTables> {
    let mut resolved: BTreeMap<String, &str> = BTreeMap::new();
    let mut pending: Vec<(String, String)> = names.predicates.clone().into_iter().collect();
    while let Some((reference, table)) = pending.pop() {
        if resolved.contains_key(&reference) {
            continue;
        }
        let text = *texts
            .get(reference.as_str())
            .with_context(|| format!("loot table {table}: unknown predicate {reference}"))?;
        let value: Value =
            serde_json::from_str(text).with_context(|| format!("parsing predicate {reference}"))?;
        let mut more = Names::default();
        walk(&value, &table, &mut more)
            .with_context(|| format!("loot table {table}: predicate {reference}"))?;
        names.items.append(&mut more.items);
        names.item_tags.append(&mut more.item_tags);
        pending.extend(more.predicates);
        resolved.insert(reference, text);
    }
    for (item, table) in &names.items {
        ensure!(
            items.contains(item),
            "loot table {table}: unknown item {item}"
        );
    }
    for (tag, table) in &names.item_tags {
        ensure!(
            item_tags.contains(tag),
            "loot table {table}: unknown item tag #{tag}"
        );
    }
    let mut predicates = Packer::new();
    for (id, text) in &resolved {
        predicates
            .push(id, text)
            .map_err(|error| anyhow!("{error}"))?;
    }
    Ok(PackedTables {
        tables,
        predicates: predicates.finish().map_err(|error| anyhow!("{error}"))?,
    })
}

/// Records `name` as named by `table`, keeping the first table.
fn note(names: &mut BTreeMap<String, String>, name: &str, table: &str) {
    if !names.contains_key(name) {
        names.insert(name.to_owned(), table.to_owned());
    }
}

/// Collects the item and tag entries and the predicate references (a `condition` or
/// `term` given as a string) of a table or predicate, and refuses air and an item
/// modifier given by id.
fn walk(value: &Value, table: &str, names: &mut Names) -> Result<()> {
    match value {
        Value::Object(object) => {
            match object.get("type").and_then(Value::as_str) {
                Some("minecraft:item") if object.contains_key("name") => {
                    let item = object["name"].as_str().context("expected an item id")?;
                    ensure!(item != "minecraft:air", "air is not allowed");
                    note(&mut names.items, item, table);
                }
                Some("minecraft:tag") => {
                    // The tag is `name`, or (expanding entries) `items` with a `#`.
                    let tag = object
                        .get("name")
                        .or_else(|| object.get("items"))
                        .and_then(Value::as_str)
                        .context("tag entry name")?;
                    note(
                        &mut names.item_tags,
                        tag.strip_prefix('#').unwrap_or(tag),
                        table,
                    );
                }
                _ => {}
            }
            for (key, v) in object {
                match (key.as_str(), v) {
                    ("condition" | "term", Value::String(reference)) => {
                        note(&mut names.predicates, reference, table);
                    }
                    ("terms", Value::Array(terms)) => {
                        for term in terms {
                            if let Value::String(reference) = term {
                                note(&mut names.predicates, reference, table);
                            } else {
                                walk(term, table, names)?;
                            }
                        }
                    }
                    ("modifier", Value::String(reference)) => {
                        bail!("item modifier reference {reference} is not supported");
                    }
                    _ => walk(v, table, names)?,
                }
            }
            Ok(())
        }
        Value::Array(list) => list.iter().try_for_each(|v| walk(v, table, names)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn collector() -> Collector {
        Collector::with_names(
            ["minecraft:test_block"].into_iter().collect(),
            ["minecraft:test_mob"].into_iter().collect(),
        )
    }

    fn set(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| (*s).to_owned()).collect()
    }

    /// A block table of the invented block with one entry.
    fn block(entry: &Value) -> Value {
        json!({
            "type": "minecraft:block",
            "pools": [{"rolls": 1, "entries": [entry]}],
            "random_sequence": "minecraft:blocks/test_block"
        })
    }

    fn item(name: &str) -> Value {
        json!({"type": "minecraft:item", "name": name})
    }

    /// Feeds one table and finishes over the invented names; the error text holds
    /// the whole context chain.
    fn load(path: &str, value: &Value, predicates: &[(&str, Value)]) -> Result<LoadedLoot, String> {
        let predicates: Vec<(String, String)> = predicates
            .iter()
            .map(|(id, value)| ((*id).to_owned(), value.to_string()))
            .collect();
        let mut loot = collector();
        loot.table(path, value)
            .and_then(|()| {
                loot.finish(
                    &set(&["minecraft:test_item"]),
                    &set(&["minecraft:test_tag"]),
                    &predicates,
                )
            })
            .map_err(|error| format!("{error:#}"))
    }

    fn rejected(path: &str, value: &Value, predicates: &[(&str, Value)], wanted: &str) {
        let error = load(path, value, predicates).unwrap_err();
        assert!(
            error.contains(&format!("minecraft:{path}")) && error.contains(wanted),
            "{error}"
        );
    }

    fn entries(block: &[u8]) -> Vec<(String, String)> {
        plank_data::packed::unpack_entries(block)
            .collect::<Result<_, _>>()
            .unwrap()
    }

    #[test]
    fn a_table_and_the_predicates_it_names_in_turn_are_packed() {
        let table = block(&json!({
            "type": "minecraft:item", "name": "minecraft:test_item",
            "condition": "minecraft:outer"
        }));
        let outer = json!({"type": "minecraft:inverted", "term": "minecraft:inner"});
        let inner = json!({"type": "minecraft:survives_explosion"});
        let loot = load(
            "blocks/test_block",
            &table,
            &[
                ("minecraft:outer", outer),
                ("minecraft:inner", inner),
                ("minecraft:unnamed", json!({})),
            ],
        )
        .unwrap();
        let names: Vec<String> = entries(&loot.block_tables.predicates)
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        assert_eq!(names, ["minecraft:inner", "minecraft:outer"]);
        assert_eq!(
            entries(&loot.block_tables.tables),
            [("minecraft:blocks/test_block".to_owned(), table.to_string())]
        );
        assert!(entries(&loot.other_tables.tables).is_empty());
    }

    #[test]
    fn a_table_of_an_unknown_block_is_rejected() {
        let mut table = block(&item("minecraft:test_item"));
        table["random_sequence"] = json!("minecraft:blocks/other_block");
        rejected(
            "blocks/other_block",
            &table,
            &[],
            "no block minecraft:other_block",
        );
    }

    #[test]
    fn a_table_of_an_unknown_entity_type_is_rejected() {
        let table = |id: &str| json!({"type": "minecraft:entity", "random_sequence": format!("minecraft:{id}")});
        load(
            "entities/test_mob/white",
            &table("entities/test_mob/white"),
            &[],
        )
        .unwrap();
        rejected(
            "entities/other_mob",
            &table("entities/other_mob"),
            &[],
            "no entity type minecraft:other_mob",
        );
    }

    #[test]
    fn a_table_of_the_wrong_type_is_rejected() {
        for path in ["chests/a", "spawners/a", "equipment/a", "brush/armadillo"] {
            rejected(
                path,
                &json!({"type": "minecraft:block"}),
                &[],
                "table: type",
            );
        }
    }

    #[test]
    fn a_missing_random_sequence_is_rejected_where_it_is_demanded() {
        for (path, ty) in [
            ("blocks/test_block", "minecraft:block"),
            ("entities/test_mob", "minecraft:entity"),
            ("archaeology/a", "minecraft:archaeology"),
        ] {
            rejected(
                path,
                &json!({"type": ty}),
                &[],
                "unexpected random_sequence",
            );
        }
        load("chests/a", &json!({"type": "minecraft:chest"}), &[]).unwrap();
    }

    #[test]
    fn a_table_that_appears_twice_is_rejected() {
        let mut loot = collector();
        let table = json!({"type": "minecraft:chest"});
        loot.table("chests/a", &table).unwrap();
        let error = format!("{:#}", loot.table("chests/a", &table).unwrap_err());
        assert!(
            error.contains("minecraft:chests/a: appears twice"),
            "{error}"
        );
    }

    #[test]
    fn unknown_items_and_air_are_rejected() {
        rejected(
            "blocks/test_block",
            &block(&item("minecraft:other_item")),
            &[],
            "unknown item minecraft:other_item",
        );
        rejected(
            "blocks/test_block",
            &block(&item("minecraft:air")),
            &[],
            "air is not allowed",
        );
    }

    #[test]
    fn an_unknown_item_tag_is_rejected_in_both_forms() {
        for entry in [
            json!({"type": "minecraft:tag", "name": "minecraft:other_tag"}),
            json!({"type": "minecraft:tag", "items": "#minecraft:other_tag"}),
        ] {
            rejected(
                "blocks/test_block",
                &block(&entry),
                &[],
                "unknown item tag #minecraft:other_tag",
            );
        }
        let known = json!({"type": "minecraft:tag", "items": "#minecraft:test_tag"});
        load("blocks/test_block", &block(&known), &[]).unwrap();
    }

    #[test]
    fn unresolved_and_bad_predicates_are_rejected() {
        let table = block(&json!({
            "type": "minecraft:item", "name": "minecraft:test_item",
            "condition": {"type": "minecraft:all_of", "terms": ["minecraft:named"]}
        }));
        rejected(
            "blocks/test_block",
            &table,
            &[],
            "unknown predicate minecraft:named",
        );
        let nested = json!({"type": "minecraft:inverted", "term": "minecraft:deeper"});
        rejected(
            "blocks/test_block",
            &table,
            &[("minecraft:named", nested)],
            "unknown predicate minecraft:deeper",
        );
        let bad_item = json!({"type": "minecraft:item", "name": "minecraft:other_item"});
        rejected(
            "blocks/test_block",
            &table,
            &[("minecraft:named", bad_item)],
            "unknown item minecraft:other_item",
        );
    }

    #[test]
    fn an_item_or_tag_entry_without_a_name_string_is_rejected() {
        rejected(
            "blocks/test_block",
            &block(&json!({"type": "minecraft:item", "name": 3})),
            &[],
            "expected an item id",
        );
        rejected(
            "blocks/test_block",
            &block(&json!({"type": "minecraft:tag"})),
            &[],
            "tag entry name",
        );
    }

    #[test]
    fn an_item_modifier_by_id_is_rejected() {
        let entry = json!({
            "type": "minecraft:item", "name": "minecraft:test_item", "modifier": "minecraft:m"
        });
        rejected(
            "blocks/test_block",
            &block(&entry),
            &[],
            "item modifier reference minecraft:m is not supported",
        );
    }

    #[test]
    fn a_missing_folder_single_table_or_config_is_rejected() {
        let full = |skip: &str| {
            let mut loot = collector();
            for (folder, _) in FOLDERS {
                if folder != skip {
                    loot.seen.insert(format!("minecraft:{folder}x"));
                }
            }
            for (single, _) in SINGLES {
                if single != skip {
                    loot.seen.insert(format!("minecraft:{single}"));
                }
            }
            if skip != "trial_spawner" {
                loot.trial_spawner("minecraft:x".to_owned(), "{}".to_owned());
            }
            loot.check_complete().map_err(|error| format!("{error:#}"))
        };
        full("").unwrap();
        for skip in ["spawners/", "gameplay/turtle_grow", "trial_spawner"] {
            let error = full(skip).unwrap_err();
            assert!(error.contains(skip), "{error}");
        }
    }

    #[test]
    fn only_the_listed_tables_are_read() {
        let read =
            |path: &str| table_path(&format!("data/minecraft/loot_table/{path}.json")).is_some();
        assert!(read("gameplay/fishing/junk") && read("gameplay/turtle_grow"));
        for path in [
            "carve/a",
            "charged_creeper/a",
            "harvest/a",
            "shearing/a",
            "till/a",
        ] {
            assert!(read(path), "{path}");
        }
        for path in ["brush/other", "gameplay/other", "other/a"] {
            assert!(!read(path), "{path}");
        }
        assert!(table_path("data/minecraft/datapacks/x/loot_table/chests/a.json").is_none());
    }
}
