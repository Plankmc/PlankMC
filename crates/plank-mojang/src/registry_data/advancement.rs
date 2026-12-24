//! The advancements of the built-in data pack, read in the registry pass and
//! verified here.
//!
//! Every file of `data/minecraft/advancement/**` is one advancement; the hidden
//! `recipes/` subtree is the recipe unlock tree. The entries are kept whole (minified
//! JSON) and sorted by plain identifier, the order the advancement indices are
//! assigned in. This is NOT the recipe order, which compares with the `.json` suffix.
//!
//! What is verified, per entry: a non-empty criteria object, requirement groups that
//! are not empty, name known criteria and together name every criterion, a parent
//! that exists, and a background on a root that has a display. The `recipes/` subtree
//! has an exact shape on top of that (see [`check_recipe_advancement`]): the empty
//! `recipes/root` and, for every other entry, one rewarded recipe that exists and is
//! rewarded once, one requirement group holding every criterion, the
//! `recipe_unlocked` criterion of that recipe, and at least one criterion of the
//! four kinds the narrow unlock evaluator knows, with exactly their conditions.
//! Which entries parent each other without a cycle is checked when the server
//! validates the installed block, where the whole set is at hand.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

use super::{RecipeChecks, check_recipe_ingredient};

/// The advancement identifier of one jar entry of the built-in data pack's
/// `advancement` folder (subfolders included), or `None` for every other entry (the
/// experimental packs under `datapacks/` included, whose paths do not start with
/// that folder).
pub(super) fn advancement_id(entry_name: &str) -> Option<String> {
    let rest = entry_name.strip_prefix("data/minecraft/advancement/")?;
    let id_path = rest.strip_suffix(".json")?;
    Some(format!("minecraft:{id_path}"))
}

/// The folder of the recipe unlock tree.
const RECIPES_PREFIX: &str = "minecraft:recipes/";

/// The root every unlock advancement hangs from.
const RECIPES_ROOT: &str = "minecraft:recipes/root";

/// The names the unlock criteria verification checks existence against, besides the
/// recipe checks' items and item tags.
pub(super) struct UnlockSets {
    /// The blocks of the static block registry.
    pub(super) blocks: HashSet<String>,
}

/// Verifies and finishes the advancement texts collected in this pass: each text is
/// parsed on its own, checked, and dropped again as a value, so at most one
/// advancement is ever held parsed; the texts are then sorted by plain identifier.
/// An empty read or a duplicated id fails loudly: an empty table must never look
/// like the jar's data.
pub(super) fn finish_advancements(
    advancements: Vec<(String, String)>,
    recipes: &[(String, String)],
    version: plank_data::GameVersion,
    dynamic: &BTreeMap<String, Vec<String>>,
    tag_files: &[(String, Value)],
) -> Result<Vec<(String, String)>> {
    let checks = RecipeChecks::collect(version, dynamic, tag_files)?;
    let blocks = plank_data::registry::static_registry_for(version, "minecraft:block")
        .context("registry minecraft:block missing from the static registries")?
        .entries
        .iter()
        .map(|entry| (*entry).to_owned())
        .collect();
    let recipe_ids: HashSet<&str> = recipes.iter().map(|(id, _)| id.as_str()).collect();
    verify_advancements(advancements, &checks, &UnlockSets { blocks }, &recipe_ids)
}

/// [`finish_advancements`] over explicit existence sets.
pub(super) fn verify_advancements(
    mut advancements: Vec<(String, String)>,
    checks: &RecipeChecks,
    sets: &UnlockSets,
    recipe_ids: &HashSet<&str>,
) -> Result<Vec<(String, String)>> {
    ensure!(
        !advancements.is_empty(),
        "advancement: no entries in the server jar"
    );
    advancements.sort_by(|a, b| a.0.cmp(&b.0));
    ensure!(
        advancements.windows(2).all(|w| w[0].0 != w[1].0),
        "advancement: an advancement id appears twice in the server jar"
    );
    let ids: HashSet<&str> = advancements.iter().map(|(id, _)| id.as_str()).collect();
    let mut rewarded: HashSet<String> = HashSet::new();
    for (id, text) in &advancements {
        let value: Value =
            serde_json::from_str(text).with_context(|| format!("parsing advancement {id}"))?;
        check_advancement(&ids, id, &value)?;
        if id.starts_with(RECIPES_PREFIX) {
            let recipe = check_recipe_advancement(checks, sets, id, &value)
                .with_context(|| format!("advancement {id}"))?;
            if let Some(recipe) = recipe {
                ensure!(
                    recipe_ids.contains(recipe.as_str()),
                    "advancement {id}: unknown recipe {recipe}"
                );
                ensure!(
                    rewarded.insert(recipe.clone()),
                    "advancement {id}: recipe {recipe} is rewarded by more than one advancement"
                );
            }
        }
    }
    Ok(advancements)
}

/// The checks every advancement passes: criteria present and not empty, requirement
/// groups not empty and together naming every criterion, a parent that exists, and a
/// background on a root with a display (a visible root without one has nothing to
/// draw its tab with).
fn check_advancement(ids: &HashSet<&str>, id: &str, value: &Value) -> Result<()> {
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
                let name = name
                    .as_str()
                    .with_context(|| format!("advancement {id} requirement name"))?;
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
        let parent = parent
            .as_str()
            .with_context(|| format!("advancement {id} parent"))?;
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
    Ok(())
}

/// Verifies one entry of the `recipes/` tree and returns the recipe it rewards
/// (`None` for the empty root, which rewards nothing). The root must be the empty
/// one: only criteria that never fire, and no rewards. Every other entry has
/// exactly the keys parent, criteria, requirements and rewards, hangs from the
/// root, rewards exactly one recipe, and holds one requirement group naming every
/// criterion (any one unlocks the recipe).
fn check_recipe_advancement(
    checks: &RecipeChecks,
    sets: &UnlockSets,
    id: &str,
    advancement: &Value,
) -> Result<Option<String>> {
    if id == RECIPES_ROOT {
        ensure!(
            advancement["criteria"]
                .as_object()
                .is_some_and(|c| c.values().all(|v| v["trigger"] == "minecraft:impossible"))
                && advancement.get("rewards").is_none(),
            "recipes/root is not the expected empty root"
        );
        return Ok(None);
    }
    let object = advancement.as_object().context("not an object")?;
    for key in object.keys() {
        ensure!(
            ["parent", "criteria", "requirements", "rewards"].contains(&key.as_str()),
            "unexpected key `{key}`"
        );
    }
    ensure!(advancement["parent"] == RECIPES_ROOT, "unexpected parent");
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
    let mut has_an_unlock = false;
    for (name, criterion) in criteria {
        if check_unlock_criterion(checks, sets, &recipe, criterion).with_context(|| name.clone())? {
            has_an_unlock = true;
        } else {
            has_the_recipe = true;
        }
    }
    ensure!(has_the_recipe, "no recipe_unlocked criterion");
    ensure!(has_an_unlock, "no unlock criterion");
    Ok(Some(recipe))
}

/// Verifies one criterion of an unlock advancement: `false` for the
/// `recipe_unlocked` criterion of the rewarded recipe, `true` for one of the three
/// other kinds the narrow unlock evaluator models (an inventory change with one item
/// or `#tag`, or with a minimum of occupied slots; entering a block; the tick), each
/// with exactly its conditions and known names.
fn check_unlock_criterion(
    checks: &RecipeChecks,
    sets: &UnlockSets,
    recipe: &str,
    criterion: &Value,
) -> Result<bool> {
    let trigger = criterion["trigger"].as_str().context("trigger")?;
    let conditions = criterion.get("conditions");
    let fields = |expected: &[&str]| -> Result<&serde_json::Map<String, Value>> {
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
            Ok(false)
        }
        "minecraft:inventory_changed" => {
            let c = conditions
                .and_then(Value::as_object)
                .context("no conditions")?;
            if c.contains_key("slots") {
                fields(&["slots"])?["slots"]
                    .as_object()
                    .filter(|s| s.len() == 1)
                    .and_then(|s| s.get("occupied"))
                    .and_then(Value::as_object)
                    .filter(|o| o.len() == 1)
                    .and_then(|o| o.get("min"))
                    .and_then(Value::as_u64)
                    .context("slots condition other than occupied.min")?;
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
                check_recipe_ingredient(checks, items)?;
                ensure!(items.is_string(), "item list predicates are not expected");
            }
            Ok(true)
        }
        "minecraft:enter_block" => {
            let block = fields(&["blocks"])?["blocks"]
                .as_str()
                .context("blocks must be one block id")?;
            ensure!(sets.blocks.contains(block), "unknown block {block}");
            Ok(true)
        }
        "minecraft:tick" => {
            ensure!(
                conditions.is_none_or(|c| c.as_object().is_some_and(serde_json::Map::is_empty)),
                "tick with conditions"
            );
            Ok(true)
        }
        _ => bail!("trigger {trigger} is not one of the four recipe unlock kinds"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The existence sets of the synthetic checks below.
    fn checks() -> (RecipeChecks, UnlockSets) {
        let set =
            |items: &[&str]| -> HashSet<String> { items.iter().map(|s| (*s).to_owned()).collect() };
        (
            RecipeChecks {
                items: set(&[
                    "minecraft:stick",
                    "minecraft:oak_planks",
                    "minecraft:paper",
                    "minecraft:blaze_rod",
                ]),
                item_tags: set(&["minecraft:planks"]),
                potions: HashSet::new(),
                trim_patterns: HashSet::new(),
                component_types: HashSet::new(),
            },
            UnlockSets {
                blocks: set(&["minecraft:water", "minecraft:stone"]),
            },
        )
    }

    /// The recipes the synthetic unlock entries may reward.
    fn recipe_ids() -> HashSet<&'static str> {
        ["minecraft:test_gadget", "minecraft:oak_planks"]
            .into_iter()
            .collect()
    }

    fn texts(entries: &[(&str, &Value)]) -> Vec<(String, String)> {
        entries
            .iter()
            .map(|(id, value)| ((*id).to_owned(), value.to_string()))
            .collect()
    }

    /// Verifies `entries`; the error text names the whole context chain.
    fn verify(entries: &[(&str, &Value)]) -> Result<Vec<(String, String)>, String> {
        let (checks, sets) = checks();
        verify_advancements(texts(entries), &checks, &sets, &recipe_ids())
            .map_err(|error| format!("{error:#}"))
    }

    fn root() -> Value {
        json!({"criteria": {"never": {"trigger": "minecraft:impossible"}}})
    }

    fn recipes_root() -> Value {
        json!({"criteria": {"sealed": {"trigger": "minecraft:impossible"}}})
    }

    /// A well-formed unlock advancement of an invented recipe.
    fn unlock() -> Value {
        json!({
            "parent": "minecraft:recipes/root",
            "criteria": {
                "already_known": {
                    "conditions": {"recipes": "minecraft:test_gadget"},
                    "trigger": "minecraft:recipe_unlocked"
                },
                "holds_rod": {
                    "conditions": {"items": [{"items": "minecraft:blaze_rod"}]},
                    "trigger": "minecraft:inventory_changed"
                }
            },
            "requirements": [["already_known", "holds_rod"]],
            "rewards": {"recipes": ["minecraft:test_gadget"]}
        })
    }

    /// Rejects `entry` as the unlock `minecraft:recipes/misc/test_gadget` of a tree with
    /// its root; the error names the advancement and holds `fragment`.
    fn assert_unlock_rejected(why: &str, entry: &Value, fragment: &str) {
        let error = verify(&[
            ("minecraft:recipes/root", &recipes_root()),
            ("minecraft:recipes/misc/test_gadget", entry),
        ])
        .expect_err(why);
        assert!(
            error.contains("minecraft:recipes/misc/test_gadget"),
            "{why}: {error}"
        );
        assert!(error.contains(fragment), "{why}: {error}");
    }

    /// Rejects `entry` as `minecraft:a/x` and checks the error names it.
    fn assert_rejected(why: &str, entry: &Value, fragment: &str) {
        let error =
            verify(&[("minecraft:a/root", &root()), ("minecraft:a/x", entry)]).expect_err(why);
        assert!(error.contains("minecraft:a/x"), "{why}: {error}");
        assert!(error.contains(fragment), "{why}: {error}");
    }

    #[test]
    fn advancement_ids_come_from_the_advancement_folder() {
        assert_eq!(
            advancement_id("data/minecraft/advancement/story/root.json"),
            Some("minecraft:story/root".to_owned())
        );
        assert_eq!(
            advancement_id("data/minecraft/advancement/recipes/misc/stick.json"),
            Some("minecraft:recipes/misc/stick".to_owned())
        );
        // The built-in pack only: the shipped experimental packs are not advancements here.
        assert_eq!(
            advancement_id(
                "data/minecraft/datapacks/trade_rebalance/data/minecraft/advancement/story/root.json"
            ),
            None
        );
        assert_eq!(
            advancement_id("data/minecraft/advancement/story/root.txt"),
            None
        );
        assert_eq!(advancement_id("data/minecraft/recipe/stick.json"), None);
        assert_eq!(advancement_id("data/other/advancement/root.json"), None);
    }

    #[test]
    fn well_formed_advancements_pass_and_sort_by_plain_identifier() {
        let display_root = json!({
            "display": {"background": "minecraft:block/stone", "icon": {"id": "minecraft:stick"}},
            "criteria": {"never": {"trigger": "minecraft:impossible"}}
        });
        let child = json!({
            "parent": "minecraft:story/a",
            "display": {"icon": {"id": "minecraft:stick"}},
            "criteria": {"x": {"trigger": "minecraft:impossible"}, "y": {"trigger": "minecraft:tick"}},
            "requirements": [["x"], ["y"]]
        });
        // The plain order puts `a` before `a-b`; the recipe order (with the `.json`
        // suffix) would put `a-b` first: advancements are NOT in recipe order.
        let sorted = verify(&[
            ("minecraft:story/a-b", &child),
            ("minecraft:recipes/misc/test_gadget", &unlock()),
            ("minecraft:story/a", &display_root),
            ("minecraft:recipes/root", &recipes_root()),
        ])
        .unwrap();
        let ids: Vec<&str> = sorted.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "minecraft:recipes/misc/test_gadget",
                "minecraft:recipes/root",
                "minecraft:story/a",
                "minecraft:story/a-b",
            ]
        );
        // The texts are kept whole.
        assert_eq!(sorted[3].1, child.to_string());
    }

    #[test]
    fn an_empty_set_and_a_repeated_id_are_rejected() {
        let (checks, sets) = checks();
        let error = verify_advancements(Vec::new(), &checks, &sets, &recipe_ids()).unwrap_err();
        assert!(error.to_string().contains("no entries"), "{error}");
        let error =
            verify(&[("minecraft:a/root", &root()), ("minecraft:a/root", &root())]).unwrap_err();
        assert!(error.contains("twice"), "{error}");
    }

    #[test]
    fn an_advancement_needs_criteria_and_they_must_not_be_empty() {
        assert_rejected("not an object", &json!([]), "is not an object");
        assert_rejected(
            "no criteria",
            &json!({"parent": "minecraft:a/root"}),
            "has no criteria",
        );
        assert_rejected(
            "criteria not an object",
            &json!({"criteria": []}),
            "has no criteria",
        );
        assert_rejected(
            "empty criteria",
            &json!({"criteria": {}}),
            "has no criteria",
        );
        let error = verify(&[("minecraft:a/x", &json!("text"))]).unwrap_err();
        assert!(error.contains("minecraft:a/x"), "{error}");
        let error = verify(&[("minecraft:a/x", &json!({"parent": 3}))]).unwrap_err();
        assert!(error.contains("minecraft:a/x"), "{error}");
    }

    #[test]
    fn requirement_groups_must_name_known_criteria_and_every_criterion_once_over() {
        let criteria =
            json!({"a": {"trigger": "minecraft:tick"}, "b": {"trigger": "minecraft:tick"}});
        let with =
            |requirements: Value| json!({"criteria": criteria, "requirements": requirements});
        assert_rejected("requirements not a list", &with(json!("a")), "requirements");
        assert_rejected(
            "group not a list",
            &with(json!(["a", "b"])),
            "requirement entry",
        );
        assert_rejected(
            "empty group",
            &with(json!([["a", "b"], []])),
            "empty requirement",
        );
        assert_rejected(
            "unknown criterion",
            &with(json!([["a", "b", "c"]])),
            "unknown criterion c",
        );
        assert_rejected(
            "a criterion no group names",
            &with(json!([["a"]])),
            "do not name every criterion",
        );
        assert_rejected(
            "a name that is not text",
            &with(json!([[1]])),
            "requirement name",
        );
        // Groups that together name every criterion pass, in any split.
        verify(&[
            ("minecraft:a/root", &root()),
            ("minecraft:a/x", &with(json!([["a"], ["b"]]))),
        ])
        .unwrap();
    }

    #[test]
    fn a_parent_must_exist() {
        assert_rejected(
            "unknown parent",
            &json!({"parent": "minecraft:a/missing", "criteria": {"c": {"trigger": "minecraft:tick"}}}),
            "unknown parent minecraft:a/missing",
        );
    }

    #[test]
    fn a_visible_root_needs_a_background() {
        let display = json!({"icon": {"id": "minecraft:stick"}});
        assert_rejected(
            "root with a display and no background",
            &json!({"display": display, "criteria": {"c": {"trigger": "minecraft:tick"}}}),
            "no background",
        );
        verify(&[
            ("minecraft:a/root", &root()),
            (
                "minecraft:a/x",
                &json!({
                    "display": {"icon": {"id": "minecraft:stick"}, "background": "minecraft:b"},
                    "criteria": {"c": {"trigger": "minecraft:tick"}}
                }),
            ),
        ])
        .unwrap();
    }

    #[test]
    fn the_recipe_root_must_be_the_empty_root() {
        let error = verify(&[(
            "minecraft:recipes/root",
            &json!({"criteria": {"c": {"trigger": "minecraft:tick"}}}),
        )])
        .unwrap_err();
        assert!(error.contains("minecraft:recipes/root"), "{error}");
        assert!(error.contains("not the expected empty root"), "{error}");
        let error = verify(&[(
            "minecraft:recipes/root",
            &json!({
                "criteria": {"c": {"trigger": "minecraft:impossible"}},
                "rewards": {"recipes": ["minecraft:test_gadget"]}
            }),
        )])
        .unwrap_err();
        assert!(error.contains("not the expected empty root"), "{error}");
    }

    #[test]
    fn an_unlock_advancement_has_exactly_the_expected_shape() {
        let mutated = |f: &dyn Fn(&mut Value)| {
            let mut entry = unlock();
            f(&mut entry);
            entry
        };
        assert_unlock_rejected(
            "an extra key",
            &mutated(&|e| e["display"] = json!({})),
            "unexpected key `display`",
        );
        // Another parent that exists: the tree root is the only one allowed.
        let error = verify(&[
            ("minecraft:recipes/root", &recipes_root()),
            ("minecraft:recipes/other", &root()),
            (
                "minecraft:recipes/misc/test_gadget",
                &mutated(&|e| e["parent"] = json!("minecraft:recipes/other")),
            ),
        ])
        .unwrap_err();
        assert!(
            error.contains("minecraft:recipes/misc/test_gadget"),
            "{error}"
        );
        assert!(error.contains("unexpected parent"), "{error}");
        assert_unlock_rejected(
            "no parent",
            &mutated(&|e| {
                e.as_object_mut().unwrap().remove("parent");
            }),
            "unexpected parent",
        );
        assert_unlock_rejected(
            "no rewards",
            &mutated(&|e| {
                e.as_object_mut().unwrap().remove("rewards");
            }),
            "no rewards",
        );
        assert_unlock_rejected(
            "rewards other than recipes",
            &mutated(&|e| e["rewards"]["experience"] = json!(3)),
            "rewards other than recipes",
        );
        assert_unlock_rejected(
            "two reward recipes",
            &mutated(&|e| {
                e["rewards"]["recipes"] = json!(["minecraft:test_gadget", "minecraft:paper"]);
            }),
            "not exactly one reward recipe",
        );
        assert_unlock_rejected(
            "no reward recipe",
            &mutated(&|e| e["rewards"]["recipes"] = json!([])),
            "not exactly one reward recipe",
        );
        assert_unlock_rejected(
            "no requirements",
            &mutated(&|e| {
                e.as_object_mut().unwrap().remove("requirements");
            }),
            "no requirements",
        );
        assert_unlock_rejected(
            "two requirement groups",
            &mutated(&|e| e["requirements"] = json!([["already_known"], ["holds_rod"]])),
            "not exactly one requirement group",
        );
        assert_unlock_rejected(
            "a group that is not every criterion",
            &mutated(&|e| {
                e["criteria"]["extra"] = json!({"trigger": "minecraft:tick"});
            }),
            "do not name every criterion",
        );
    }

    #[test]
    fn an_unlock_advancement_needs_its_own_recipe_criterion_and_one_known_unlock() {
        let with_criteria = |criteria: Value| {
            let names: Vec<&String> = criteria.as_object().unwrap().keys().collect();
            json!({
                "parent": "minecraft:recipes/root",
                "criteria": criteria,
                "requirements": [names],
                "rewards": {"recipes": ["minecraft:test_gadget"]}
            })
        };
        let own = json!({
            "conditions": {"recipes": "minecraft:test_gadget"},
            "trigger": "minecraft:recipe_unlocked"
        });
        let tick = json!({"trigger": "minecraft:tick"});
        assert_unlock_rejected(
            "no recipe_unlocked criterion",
            &with_criteria(json!({"t": tick})),
            "no recipe_unlocked criterion",
        );
        assert_unlock_rejected(
            "the recipe_unlocked of another recipe",
            &with_criteria(json!({
                "r": {"conditions": {"recipes": "minecraft:paper"}, "trigger": "minecraft:recipe_unlocked"},
                "t": tick
            })),
            "unlocks another recipe",
        );
        assert_unlock_rejected(
            "only the recipe_unlocked criterion",
            &with_criteria(json!({"r": own})),
            "no unlock criterion",
        );
        assert_unlock_rejected(
            "a trigger of another kind",
            &with_criteria(json!({"r": own, "k": {"trigger": "minecraft:impossible"}})),
            "not one of the four recipe unlock kinds",
        );
        assert_unlock_rejected(
            "recipe_unlocked with more conditions",
            &with_criteria(json!({
                "r": {"conditions": {"recipes": "minecraft:test_gadget", "x": 1}, "trigger": "minecraft:recipe_unlocked"},
                "t": tick
            })),
            "unexpected conditions",
        );
        assert_unlock_rejected(
            "a tick with conditions",
            &with_criteria(
                json!({"r": own, "t": {"conditions": {"x": 1}, "trigger": "minecraft:tick"}}),
            ),
            "tick with conditions",
        );
        // A tick with an empty conditions object or none is the same tick.
        verify(&[
            ("minecraft:recipes/root", &recipes_root()),
            (
                "minecraft:recipes/misc/test_gadget",
                &with_criteria(
                    json!({"r": own, "t": {"conditions": {}, "trigger": "minecraft:tick"}}),
                ),
            ),
        ])
        .unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one rejected condition per line of the table
    fn unlock_conditions_name_known_items_tags_and_blocks_in_their_exact_shape() {
        let inventory = |conditions: Value| {
            json!({
                "parent": "minecraft:recipes/root",
                "criteria": {
                    "r": {"conditions": {"recipes": "minecraft:test_gadget"}, "trigger": "minecraft:recipe_unlocked"},
                    "i": {"conditions": conditions, "trigger": "minecraft:inventory_changed"}
                },
                "requirements": [["r", "i"]],
                "rewards": {"recipes": ["minecraft:test_gadget"]}
            })
        };
        let block = |conditions: Value| {
            json!({
                "parent": "minecraft:recipes/root",
                "criteria": {
                    "r": {"conditions": {"recipes": "minecraft:test_gadget"}, "trigger": "minecraft:recipe_unlocked"},
                    "b": {"conditions": conditions, "trigger": "minecraft:enter_block"}
                },
                "requirements": [["r", "b"]],
                "rewards": {"recipes": ["minecraft:test_gadget"]}
            })
        };
        assert_unlock_rejected(
            "an unknown item",
            &inventory(json!({"items": [{"items": "minecraft:nothing"}]})),
            "unknown item minecraft:nothing",
        );
        assert_unlock_rejected(
            "air",
            &inventory(json!({"items": [{"items": "minecraft:air"}]})),
            "air is not allowed",
        );
        assert_unlock_rejected(
            "an unknown item tag",
            &inventory(json!({"items": [{"items": "#minecraft:nothing"}]})),
            "unknown item tag #minecraft:nothing",
        );
        assert_unlock_rejected(
            "an item list predicate",
            &inventory(json!({"items": [{"items": ["minecraft:stick", "minecraft:paper"]}]})),
            "item list predicates are not expected",
        );
        assert_unlock_rejected(
            "two item predicates",
            &inventory(
                json!({"items": [{"items": "minecraft:stick"}, {"items": "minecraft:paper"}]}),
            ),
            "not exactly one item predicate",
        );
        assert_unlock_rejected(
            "an item predicate with more than items",
            &inventory(json!({"items": [{"items": "minecraft:stick", "count": 2}]})),
            "more than `items`",
        );
        assert_unlock_rejected(
            "an item predicate without items",
            &inventory(json!({"items": [{"count": 2}]})),
            "without items",
        );
        assert_unlock_rejected(
            "more conditions than items",
            &inventory(
                json!({"items": [{"items": "minecraft:stick"}], "slots": {"occupied": {"min": 1}}}),
            ),
            "unexpected conditions",
        );
        assert_unlock_rejected(
            "a slots condition other than occupied.min",
            &inventory(json!({"slots": {"empty": {"min": 1}}})),
            "slots condition other than occupied.min",
        );
        assert_unlock_rejected(
            "an occupied condition with a max",
            &inventory(json!({"slots": {"occupied": {"min": 1, "max": 3}}})),
            "slots condition other than occupied.min",
        );
        assert_unlock_rejected(
            "an unknown block",
            &block(json!({"blocks": "minecraft:nothing"})),
            "unknown block minecraft:nothing",
        );
        assert_unlock_rejected(
            "a list of blocks",
            &block(json!({"blocks": ["minecraft:water"]})),
            "blocks must be one block id",
        );
        assert_unlock_rejected(
            "an enter_block with another condition",
            &block(json!({"blocks": "minecraft:water", "state": {}})),
            "unexpected conditions",
        );
        // The shapes the unlock evaluator models pass.
        for entry in [
            inventory(json!({"items": [{"items": "minecraft:stick"}]})),
            inventory(json!({"items": [{"items": "#minecraft:planks"}]})),
            inventory(json!({"slots": {"occupied": {"min": 9}}})),
            block(json!({"blocks": "minecraft:water"})),
        ] {
            verify(&[
                ("minecraft:recipes/root", &recipes_root()),
                ("minecraft:recipes/misc/test_gadget", &entry),
            ])
            .unwrap();
        }
    }

    #[test]
    fn an_unlock_rewards_a_recipe_that_exists_and_is_rewarded_once() {
        let mut unknown = unlock();
        unknown["rewards"]["recipes"] = json!(["minecraft:nothing"]);
        unknown["criteria"]["already_known"]["conditions"]["recipes"] = json!("minecraft:nothing");
        let error = verify(&[
            ("minecraft:recipes/root", &recipes_root()),
            ("minecraft:recipes/misc/test_gadget", &unknown),
        ])
        .unwrap_err();
        assert!(
            error.contains("minecraft:recipes/misc/test_gadget"),
            "{error}"
        );
        assert!(
            error.contains("unknown recipe minecraft:nothing"),
            "{error}"
        );
        let error = verify(&[
            ("minecraft:recipes/root", &recipes_root()),
            ("minecraft:recipes/misc/test_gadget", &unlock()),
            ("minecraft:recipes/misc/test_gadget_again", &unlock()),
        ])
        .unwrap_err();
        assert!(
            error.contains("minecraft:recipes/misc/test_gadget_again"),
            "{error}"
        );
        assert!(error.contains("more than one advancement"), "{error}");
    }

    /// The rest of the tree is not held to the unlock shape: only the entries under
    /// `recipes/` are.
    #[test]
    fn entries_outside_the_recipe_tree_keep_their_own_shape() {
        verify(&[
            ("minecraft:recipes/root", &recipes_root()),
            (
                "minecraft:story/free_form",
                &json!({"criteria": {"c": {"trigger": "minecraft:tick"}}, "sends_telemetry_event": true}),
            ),
        ])
        .unwrap();
    }

    /// The loader reads both releases' advancements from the jar: counts, plain
    /// identifier order, and the hidden tree with its empty root.
    #[test]
    fn the_loader_reads_the_advancements_from_the_jar() {
        for version in plank_data::game_version::ALL {
            let release = crate::version::game_version(version.release_name()).unwrap();
            let loaded = crate::testing::assets_for(release)
                .expect("official server jar")
                .registry_data()
                .expect("registry data");
            let (total, tree) = match version {
                plank_data::GameVersion::V26_3 => (1866, 1740),
                plank_data::GameVersion::V26_4 => (1919, 1792),
            };
            assert_eq!(loaded.advancements.len(), total, "{version}");
            assert!(
                loaded.advancements.windows(2).all(|w| w[0].0 < w[1].0),
                "{version}: plain identifier order"
            );
            let recipes = loaded
                .advancements
                .iter()
                .filter(|(id, _)| id.starts_with(RECIPES_PREFIX))
                .count();
            assert_eq!(recipes, tree, "{version}: the recipes/ tree");
            assert!(
                loaded.advancements.iter().any(|(id, _)| id == RECIPES_ROOT),
                "{version}"
            );
        }
    }
}
