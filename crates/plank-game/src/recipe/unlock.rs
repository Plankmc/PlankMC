//! The narrow recipe unlock evaluator (D30, RC §3.5 option B): the criteria of vanilla's
//! hidden `recipes/` advancements, derived on demand from the advancement manager.
//!
//! Four triggers exist there: `inventory_changed` with one item predicate (an item or a
//! `#tag`) or with `slots.occupied.min`, `enter_block` (water, for boats), and `tick` (the
//! crafting table, on the first tick). The `recipe_unlocked` criterion every advancement
//! also has is already satisfied by a known recipe, so it is not modelled. No advancement
//! progress is written: re-evaluating is idempotent because known recipes are skipped.

use std::collections::HashMap;
use std::sync::OnceLock;

use plank_data::tags::registry_tag;
use plank_items::{ItemId, ItemStack};
use serde_json::Value;

use super::model::RecipeIdx;
use super::{RecipeManager, manager_of};
use crate::advancement::AdvancementManager;

/// The unlock criteria indexed by what triggers them; recipes in registry order.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UnlockTable {
    by_item: HashMap<ItemId, Vec<RecipeIdx>>,
    slots_occupied: Vec<(usize, RecipeIdx)>,
    enter_block: Vec<(String, RecipeIdx)>,
    tick: Vec<RecipeIdx>,
}

/// The vanilla unlock table, decoded on first use.
///
/// # Panics
///
/// If the embedded `recipe_unlocks.json` does not decode.
pub fn unlocks() -> &'static UnlockTable {
    unlocks_of(plank_data::game_data::current())
}

/// The vanilla unlock table of `version`, decoded on first use.
pub fn unlocks_of(version: plank_data::GameVersion) -> &'static UnlockTable {
    static TABLES: [OnceLock<UnlockTable>; 2] = [OnceLock::new(), OnceLock::new()];
    let slot = match version {
        plank_data::GameVersion::V26_3 => &TABLES[0],
        plank_data::GameVersion::V26_4 => &TABLES[1],
    };
    slot.get_or_init(|| {
        UnlockTable::from_json(
            manager_of(version),
            crate::embedded::recipe_unlocks_json(version),
        )
        .unwrap_or_else(|e| panic!("recipe_unlocks.json: {e}"))
    })
}

impl UnlockTable {
    /// Decodes `recipe_unlocks.json` (recipe id → criteria).
    pub fn from_json(manager: &RecipeManager, json: &str) -> Result<Self, String> {
        let value: Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let object = value.as_object().ok_or("not an object")?;
        let mut entries: Vec<(RecipeIdx, &Vec<Value>)> = object
            .iter()
            .map(|(id, criteria)| {
                let recipe = manager.by_id(id).ok_or(format!("unknown recipe {id}"))?;
                let criteria = criteria.as_array().ok_or(format!("{id}: criteria"))?;
                Ok((recipe, criteria))
            })
            .collect::<Result<_, String>>()?;
        entries.sort_by_key(|(recipe, _)| *recipe);
        let mut table = Self::default();
        for (recipe, criteria) in entries {
            for criterion in criteria {
                table.add(recipe, criterion)?;
            }
        }
        Ok(table)
    }

    /// Derives the table from the advancements of the hidden `recipes/` tree: every
    /// entry below `recipes/root` rewards one recipe and unlocks it by any one of its
    /// criteria; the `recipe_unlocked` criterion every one of them carries for its own
    /// recipe is implied and not modelled. Recipes are taken in registry order and
    /// each recipe's criteria in the advancement's criteria order.
    pub fn from_advancements(
        recipes: &RecipeManager,
        advancements: &AdvancementManager,
    ) -> Result<Self, String> {
        let mut entries: Vec<(RecipeIdx, Vec<Value>)> = Vec::new();
        for (_, advancement) in advancements.entries() {
            if !advancement.id.starts_with("minecraft:recipes/")
                || advancement.id == "minecraft:recipes/root"
            {
                continue;
            }
            let id = &advancement.id;
            let [recipe] = advancement.rewards.recipes.as_slice() else {
                return Err(format!("{id}: not exactly one reward recipe"));
            };
            let index = recipes
                .by_id(recipe)
                .ok_or_else(|| format!("{id}: unknown recipe {recipe}"))?;
            let mut criteria = Vec::new();
            for criterion in &advancement.criteria {
                let unlock = compact_criterion(&criterion.trigger, &criterion.conditions)
                    .map_err(|e| format!("{id}: criterion {}: {e}", criterion.name))?;
                criteria.extend(unlock);
            }
            entries.push((index, criteria));
        }
        entries.sort_by_key(|(recipe, _)| *recipe);
        let mut table = Self::default();
        for (recipe, criteria) in &entries {
            for criterion in criteria {
                table.add(*recipe, criterion)?;
            }
        }
        Ok(table)
    }

    /// Adds one compact criterion (`{"trigger": ..., ...}`) of `recipe`.
    fn add(&mut self, recipe: RecipeIdx, criterion: &Value) -> Result<(), String> {
        let trigger = criterion["trigger"].as_str().ok_or("trigger")?;
        match trigger {
            "minecraft:inventory_changed" => {
                if let Some(min) = criterion["slots_occupied_min"].as_u64() {
                    let min = usize::try_from(min).map_err(|e| e.to_string())?;
                    self.slots_occupied.push((min, recipe));
                    return Ok(());
                }
                let items = criterion["items"].as_str().ok_or("items")?;
                let items: Vec<ItemId> = match items.strip_prefix('#') {
                    Some(tag) => registry_tag("minecraft:item", tag)
                        .ok_or(format!("unknown tag {items}"))?
                        .ids
                        .iter()
                        .filter_map(|&id| ItemId::from_raw(id))
                        .collect(),
                    None => vec![ItemId::from_name(items).ok_or(format!("item {items}"))?],
                };
                for item in items {
                    let list = self.by_item.entry(item).or_default();
                    if list.last() != Some(&recipe) {
                        list.push(recipe);
                    }
                }
            }
            "minecraft:enter_block" => {
                let block = criterion["block"].as_str().ok_or("block")?;
                self.enter_block.push((block.to_owned(), recipe));
            }
            "minecraft:tick" => self.tick.push(recipe),
            other => return Err(format!("unexpected trigger {other}")),
        }
        Ok(())
    }

    /// The recipes a `tick` criterion unlocks (vanilla: the crafting table).
    pub fn on_tick(&self) -> &[RecipeIdx] {
        &self.tick
    }

    /// Whether any recipe is unlocked by entering a block.
    pub fn has_enter_block(&self) -> bool {
        !self.enter_block.is_empty()
    }

    /// The recipes unlocked by standing inside `block` (an id such as `minecraft:water`).
    pub fn on_enter_block(&self, block: &str) -> Vec<RecipeIdx> {
        self.enter_block
            .iter()
            .filter(|(b, _)| b == block)
            .map(|(_, r)| *r)
            .collect()
    }

    /// `inventory_changed` for one changed slot: the recipes whose item predicate accepts the
    /// slot's new stack, and those whose `slots.occupied.min` the inventory now reaches.
    /// Registry order, duplicates removed.
    pub fn on_inventory_changed(&self, stack: &ItemStack, occupied: usize) -> Vec<RecipeIdx> {
        let mut out: Vec<RecipeIdx> = Vec::new();
        if !stack.is_empty()
            && let Some(recipes) = self.by_item.get(&stack.item())
        {
            out.extend(recipes);
        }
        out.extend(
            self.slots_occupied
                .iter()
                .filter(|(min, _)| occupied >= *min)
                .map(|(_, r)| *r),
        );
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// The compact form of one criterion of an unlock advancement: `None` for the
/// `recipe_unlocked` criterion, else `{"trigger": ..}` with the one condition the
/// narrow evaluator models (an inventory change with one item or `#tag`, or with a
/// minimum of occupied slots; the block entered; nothing for the tick). The loader
/// verified the exact shapes when it read the jar; an unexpected one is an error here
/// too, never a silently dropped criterion.
fn compact_criterion(trigger: &str, conditions: &Value) -> Result<Option<Value>, String> {
    match trigger {
        "minecraft:recipe_unlocked" => Ok(None),
        "minecraft:inventory_changed" => {
            if conditions.get("slots").is_some() {
                let min = conditions
                    .pointer("/slots/occupied/min")
                    .and_then(Value::as_u64)
                    .ok_or("slots condition other than occupied.min")?;
                Ok(Some(
                    serde_json::json!({"trigger": trigger, "slots_occupied_min": min}),
                ))
            } else {
                let items = conditions
                    .pointer("/items/0/items")
                    .and_then(Value::as_str)
                    .ok_or("item predicate without one item or tag")?;
                Ok(Some(
                    serde_json::json!({"trigger": trigger, "items": items}),
                ))
            }
        }
        "minecraft:enter_block" => {
            let block = conditions
                .get("blocks")
                .and_then(Value::as_str)
                .ok_or("blocks must be one block id")?;
            Ok(Some(
                serde_json::json!({"trigger": trigger, "block": block}),
            ))
        }
        "minecraft:tick" => Ok(Some(serde_json::json!({"trigger": trigger}))),
        other => Err(format!(
            "trigger {other} is not one of the four recipe unlock kinds"
        )),
    }
}
