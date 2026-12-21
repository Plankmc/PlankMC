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
//! * `recipes.json`: every recipe of the vanilla data pack, keyed by id, in registry order
//!   (identifier order of the resource files), values unchanged.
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

    let recipes = recipes(inputs).context("recipes.json")?;
    let unlocks = recipe_unlocks(inputs, &recipes).context("recipe_unlocks.json")?;
    write_json_minified(&inputs.out.join("recipes.json"), &Value::Object(recipes))?;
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
// Recipes
// ---------------------------------------------------------------------------------------------

/// How a recipe field is checked.
#[derive(Clone, Copy)]
enum Field {
    /// An item id, an item `#tag` or a non-empty list of item ids; never air.
    Ingredient,
    /// An object of names (or pattern keys) to ingredients.
    IngredientMap,
    /// A non-empty list of ingredients.
    IngredientList,
    /// Shaped pattern rows (checked together with `key`).
    Pattern,
    /// `ItemStackTemplate`: `{id, count?, components?}`.
    Template,
    /// `TransmuteResult`: like a template, but `id` may be absent ("same item").
    TransmuteResult,
    /// An item and an optional potion: `{item, potion_contents?}` (brewing).
    PotionItem,
    /// A trim pattern id.
    TrimPattern,
    /// An integer in `1..=8` or `{min, max}` within it.
    MaterialCount,
    /// A recipe book category.
    Category,
    Str,
    Bool,
    Number,
    PositiveInt,
}

/// Fields every recipe may carry (`Recipe.CommonInfo`, `Recipe.BookInfo`).
const COMMON_FIELDS: &[FieldSpec] = &[
    ("category", Field::Category, false),
    ("group", Field::Str, false),
    ("show_notification", Field::Bool, false),
];

/// `(field, kind, required)`.
type FieldSpec = (&'static str, Field, bool);

/// The fields of every serializer.
const SERIALIZERS: &[(&str, &[FieldSpec])] = &[
    (
        "crafting_shaped",
        &[
            ("key", Field::IngredientMap, true),
            ("pattern", Field::Pattern, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_shapeless",
        &[
            ("ingredients", Field::IngredientList, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_transmute",
        &[
            ("input", Field::Ingredient, true),
            ("material", Field::Ingredient, true),
            ("material_count", Field::MaterialCount, false),
            ("add_material_count_to_result", Field::Bool, false),
            ("result", Field::TransmuteResult, true),
        ],
    ),
    (
        "crafting_dye",
        &[
            ("target", Field::Ingredient, true),
            ("dye", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_imbue",
        &[
            ("source", Field::Ingredient, true),
            ("material", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_decorated_pot",
        &[
            ("back", Field::Ingredient, true),
            ("left", Field::Ingredient, true),
            ("right", Field::Ingredient, true),
            ("front", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_special_bookcloning",
        &[
            ("source", Field::Ingredient, true),
            ("material", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_special_mapextending",
        &[
            ("map", Field::Ingredient, true),
            ("material", Field::Ingredient, true),
            ("result", Field::TransmuteResult, true),
        ],
    ),
    (
        "crafting_special_firework_rocket",
        &[
            ("shell", Field::Ingredient, true),
            ("fuel", Field::Ingredient, true),
            ("star", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_special_firework_star",
        &[
            ("trail", Field::Ingredient, true),
            ("twinkle", Field::Ingredient, true),
            ("fuel", Field::Ingredient, true),
            ("dye", Field::Ingredient, true),
            ("shapes", Field::IngredientMap, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_special_firework_star_fade",
        &[
            ("target", Field::Ingredient, true),
            ("dye", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_special_bannerduplicate",
        &[
            ("banner", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "crafting_special_shielddecoration",
        &[
            ("banner", Field::Ingredient, true),
            ("target", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    ("crafting_special_repairitem", &[]),
    (
        "smelting",
        &[
            ("ingredient", Field::Ingredient, true),
            ("result", Field::Template, true),
            ("experience", Field::Number, false),
            ("cookingtime", Field::PositiveInt, true),
        ],
    ),
    (
        "blasting",
        &[
            ("ingredient", Field::Ingredient, true),
            ("result", Field::Template, true),
            ("experience", Field::Number, false),
            ("cookingtime", Field::PositiveInt, true),
        ],
    ),
    (
        "smoking",
        &[
            ("ingredient", Field::Ingredient, true),
            ("result", Field::Template, true),
            ("experience", Field::Number, false),
            ("cookingtime", Field::PositiveInt, true),
        ],
    ),
    (
        "campfire_cooking",
        &[
            ("ingredient", Field::Ingredient, true),
            ("result", Field::Template, true),
            ("experience", Field::Number, false),
            ("cookingtime", Field::PositiveInt, true),
        ],
    ),
    (
        "stonecutting",
        &[
            ("ingredient", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "smithing_transform",
        &[
            ("template", Field::Ingredient, true),
            ("base", Field::Ingredient, true),
            ("addition", Field::Ingredient, true),
            ("result", Field::Template, true),
        ],
    ),
    (
        "smithing_trim",
        &[
            ("template", Field::Ingredient, true),
            ("base", Field::Ingredient, true),
            ("addition", Field::Ingredient, true),
            ("pattern", Field::TrimPattern, true),
        ],
    ),
    (
        "brewing",
        &[
            ("input", Field::PotionItem, true),
            ("reagent", Field::PotionItem, true),
            ("output", Field::Template, true),
        ],
    ),
];

const CATEGORIES: &[&str] = &[
    "building",
    "redstone",
    "equipment",
    "misc",
    "food",
    "blocks",
];

fn recipes(inputs: &Inputs<'_>) -> Result<Map<String, Value>> {
    let files = registry_files(&inputs.pack.join("recipe"))?;
    let mut by_id: Vec<&str> = files.iter().map(|(id, _)| id.as_str()).collect();
    by_id.sort_by(|a, b| vanilla_identifier_order(a, b));
    ensure!(
        by_id.iter().zip(&files).all(|(a, (b, _))| *a == b.as_str()),
        "recipe file order differs from recipe id order; check which one vanilla uses"
    );
    let serializers = inputs.registry("minecraft:recipe_serializer")?;

    let mut out = Map::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for (id, path) in &files {
        let recipe = read_json(path)?;
        check_recipe(inputs, serializers, &recipe).with_context(|| format!("recipe {id}"))?;
        *counts
            .entry(recipe["type"].as_str().unwrap_or_default().to_owned())
            .or_default() += 1;
        out.insert(id.clone(), recipe);
    }
    println!("recipes: {} ({counts:?})", out.len());
    Ok(out)
}

fn check_recipe(inputs: &Inputs<'_>, serializers: &BTreeSet<String>, recipe: &Value) -> Result<()> {
    let object = recipe.as_object().context("not an object")?;
    let ty = object
        .get("type")
        .and_then(Value::as_str)
        .context("no type")?;
    ensure!(serializers.contains(ty), "unknown serializer {ty}");
    let name = ty.strip_prefix("minecraft:").context("type namespace")?;
    let fields = SERIALIZERS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, f)| *f)
        .with_context(|| {
            format!("serializer {ty} is not described in xtask/src/extract_game.rs")
        })?;
    for (key, value) in object {
        if key == "type" {
            continue;
        }
        let (_, kind, _) = fields
            .iter()
            .chain(COMMON_FIELDS)
            .find(|(f, _, _)| f == key)
            .with_context(|| format!("unexpected field `{key}`"))?;
        check_field(inputs, *kind, value).with_context(|| format!("field `{key}`"))?;
    }
    for (key, _, required) in fields {
        ensure!(
            !required || object.contains_key(*key),
            "missing field `{key}`"
        );
    }
    if name == "crafting_shaped" {
        check_pattern(&object["pattern"], &object["key"])?;
    }
    Ok(())
}

fn check_field(inputs: &Inputs<'_>, kind: Field, value: &Value) -> Result<()> {
    match kind {
        Field::Ingredient => check_ingredient(inputs, value),
        Field::IngredientMap => {
            let map = value.as_object().context("expected an object")?;
            ensure!(!map.is_empty(), "empty");
            map.values().try_for_each(|v| check_ingredient(inputs, v))
        }
        Field::IngredientList => {
            let list = value.as_array().context("expected a list")?;
            ensure!((1..=9).contains(&list.len()), "{} ingredients", list.len());
            list.iter().try_for_each(|v| check_ingredient(inputs, v))
        }
        Field::Pattern => Ok(()), // checked with `key`
        Field::Template => check_template(inputs, value, true),
        Field::TransmuteResult => check_template(inputs, value, false),
        Field::PotionItem => {
            let object = value.as_object().context("expected an object")?;
            for (key, v) in object {
                match key.as_str() {
                    "item" => check_item(inputs, v)?,
                    "potion_contents" => {
                        let potion = v
                            .as_object()
                            .and_then(|o| o.get("potions"))
                            .and_then(Value::as_str)
                            .context("potion_contents without `potions`")?;
                        ensure!(
                            v.as_object().is_some_and(|o| o.len() == 1),
                            "unexpected potion_contents fields"
                        );
                        ensure!(
                            inputs.registry("minecraft:potion")?.contains(potion),
                            "unknown potion {potion}"
                        );
                    }
                    _ => bail!("unexpected field `{key}`"),
                }
            }
            ensure!(object.contains_key("item"), "no item");
            Ok(())
        }
        Field::TrimPattern => {
            let id = value.as_str().context("expected a string")?;
            ensure!(
                inputs.registry("minecraft:trim_pattern")?.contains(id),
                "unknown trim pattern {id}"
            );
            Ok(())
        }
        Field::MaterialCount => {
            let in_range = |v: &Value| v.as_u64().is_some_and(|n| (1..=8).contains(&n));
            match value {
                Value::Object(range) => {
                    ensure!(
                        range.keys().all(|k| k == "min" || k == "max")
                            && range.values().all(in_range),
                        "bad range {value}"
                    );
                }
                _ => ensure!(in_range(value), "bad count {value}"),
            }
            Ok(())
        }
        Field::Category => {
            let category = value.as_str().context("expected a string")?;
            ensure!(
                CATEGORIES.contains(&category),
                "unknown category {category}"
            );
            Ok(())
        }
        Field::Str => value.as_str().map(|_| ()).context("expected a string"),
        Field::Bool => value.as_bool().map(|_| ()).context("expected a boolean"),
        Field::Number => value.as_f64().map(|_| ()).context("expected a number"),
        Field::PositiveInt => {
            ensure!(
                value.as_u64().is_some_and(|n| n > 0),
                "expected a positive integer"
            );
            Ok(())
        }
    }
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

fn check_template(inputs: &Inputs<'_>, value: &Value, id_required: bool) -> Result<()> {
    let object = value.as_object().context("expected an object")?;
    for (key, v) in object {
        match key.as_str() {
            "id" => check_item(inputs, v)?,
            "count" => ensure!(
                v.as_u64().is_some_and(|n| (1..=99).contains(&n)),
                "bad count {v}"
            ),
            "components" => {
                let types = inputs.registry("minecraft:data_component_type")?;
                for ty in v.as_object().context("components object")?.keys() {
                    let ty = ty.strip_prefix('!').unwrap_or(ty);
                    ensure!(types.contains(ty), "unknown component type {ty}");
                }
            }
            _ => bail!("unexpected result field `{key}`"),
        }
    }
    ensure!(
        !id_required || object.contains_key("id"),
        "result without id"
    );
    Ok(())
}

/// `ShapedRecipePattern.Data` rules: 1–3 rows of equal width 1–3; keys are single characters
/// other than space; every key is used and every non-space pattern character is keyed.
fn check_pattern(pattern: &Value, key: &Value) -> Result<()> {
    let rows: Vec<&str> = pattern
        .as_array()
        .context("pattern must be a list")?
        .iter()
        .map(|r| r.as_str().context("pattern row must be a string"))
        .collect::<Result<_>>()?;
    ensure!((1..=3).contains(&rows.len()), "{} pattern rows", rows.len());
    let width = rows[0].chars().count();
    ensure!(
        (1..=3).contains(&width) && rows.iter().all(|r| r.chars().count() == width),
        "pattern rows must have equal width 1..=3"
    );
    let keys: BTreeSet<char> = key
        .as_object()
        .context("key must be an object")?
        .keys()
        .map(|k| {
            let mut chars = k.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c != ' ' => Ok(c),
                _ => bail!("bad key symbol {k:?}"),
            }
        })
        .collect::<Result<_>>()?;
    let used: BTreeSet<char> = rows
        .iter()
        .flat_map(|r| r.chars())
        .filter(|c| *c != ' ')
        .collect();
    ensure!(
        keys == used,
        "pattern symbols {used:?} do not match keys {keys:?}"
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Recipe unlocks
// ---------------------------------------------------------------------------------------------

fn recipe_unlocks(inputs: &Inputs<'_>, recipes: &Map<String, Value>) -> Result<Value> {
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
            recipes.contains_key(&recipe),
            "{id}: unknown recipe {recipe}"
        );
        ensure!(
            by_recipe.insert(recipe.clone(), criteria).is_none(),
            "recipe {recipe} is rewarded by more than one advancement"
        );
    }

    // Recipe registry order.
    let mut out = Map::new();
    for id in recipes.keys() {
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
