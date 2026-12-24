//! Recipe manager, matching, displays and unlock evaluation (D28-D31, RC).
//!
//! At start-up the installed recipes are only validated one by one (see
//! [`validate_recipes`]); [`manager`] decodes the manager from their compact
//! block on first use and frees the block: recipes in registry (identifier)
//! order, their placement infos, the 1746 recipe book displays and 113 groups, the property
//! sets and the stonecutter list of `update_recipes`, and a per-ingredient-count index of the
//! crafting recipes. Lookups return the first matching recipe in registry order, after the
//! grid's last recipe (Paper's hint).
//!
//! * [`model`]: typed recipes; [`ingredient`]: item sets; [`input`]: trimmed grids;
//! * [`matching`] and [`special`]: `matches`, `assemble` and remaining items;
//! * [`stacked`]: the bipartite picker; [`place`]: recipe-book placement;
//! * [`display`]: book displays; [`book`]: the per-player recipe book;
//! * [`unlock`]: the narrow unlock evaluator, derived from the recipe advancements (D30).

pub mod book;
pub mod brewing;
pub mod cooking;
pub mod display;
pub mod ingredient;
pub mod input;
pub mod matching;
pub mod model;
pub mod place;
pub mod special;
pub mod stacked;
pub mod unlock;

#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use plank_items::ItemId;

pub use self::display::{DisplayEntry, RecipeDisplay, SlotDisplay};
pub use self::ingredient::Ingredient;
pub use self::input::CraftingInput;
use self::model::decode;
pub use self::model::{
    BookCategory, Placement, Recipe, RecipeIdx, RecipeKind, RecipeType, Special,
};

/// One `update_recipes` property set: its key and item ids (sorted; vanilla's order is
/// unspecified).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PropertySet {
    /// The key, e.g. `minecraft:furnace_input`.
    pub key: &'static str,
    /// The items.
    pub items: Vec<ItemId>,
}

/// One stonecutter entry of `update_recipes`.
#[derive(Debug, Clone, PartialEq)]
pub struct StonecutterEntry {
    /// The recipe.
    pub recipe: RecipeIdx,
    /// Input.
    pub input: Ingredient,
    /// Result display.
    pub result: SlotDisplay,
}

/// The recipe manager (vanilla `RecipeManager` after `finalizeRecipeLoading`).
#[derive(Debug)]
pub struct RecipeManager {
    recipes: Vec<Recipe>,
    placements: Vec<Placement>,
    by_id: HashMap<String, RecipeIdx>,
    displays: Vec<DisplayEntry>,
    /// Per recipe, the range of its displays.
    recipe_displays: Vec<std::ops::Range<usize>>,
    groups: usize,
    property_sets: Vec<PropertySet>,
    stonecutter: Vec<StonecutterEntry>,
    /// Crafting recipes that can match `n` stacks, for `n` in 0..=9, in registry order.
    by_count: Vec<Vec<RecipeIdx>>,
    learnable: Vec<RecipeIdx>,
}

/// The vanilla recipe manager, decoded on first use.
///
/// # Panics
///
/// If the installed recipes have not been handed over yet, or do not decode.
pub fn manager() -> &'static RecipeManager {
    manager_of(plank_data::game_data::current())
}

/// The vanilla recipe manager of `version`, decoded on first use.
///
/// # Panics
///
/// If `version`'s recipes have not been installed yet, or do not decode.
pub fn manager_of(version: plank_data::GameVersion) -> &'static RecipeManager {
    try_manager_of(version).unwrap_or_else(|e| panic!("{e}"))
}

/// The vanilla recipe manager of `version`, decoded on first use, with the failure
/// returned instead of panicking. The decode takes the compact recipe block out
/// of its hand-over slot in `plank_data`, streams the entries out of it, and
/// frees the block once the manager stands; the manager built here is the one
/// [`manager_of`] later hands out, so once it stands every lookup is the same
/// lock-free read it always was. Callers that arrive while the first decode is
/// still running wait for it under a lock taken only here, and then find the
/// manager standing. (The server start path does not build a manager at all: it
/// only validates the recipes, see [`validate_recipes`], so an idle server
/// carries no decoded recipes.)
pub fn try_manager_of(version: plank_data::GameVersion) -> Result<&'static RecipeManager, String> {
    let slot = manager_slot(version);
    if let Some(manager) = slot.get() {
        return Ok(manager);
    }
    build_manager(version, slot)
}

/// The manager cache slot of `version`.
fn manager_slot(version: plank_data::GameVersion) -> &'static OnceLock<RecipeManager> {
    static MANAGERS: [OnceLock<RecipeManager>; 2] = [OnceLock::new(), OnceLock::new()];
    match version {
        plank_data::GameVersion::V26_3 => &MANAGERS[0],
        plank_data::GameVersion::V26_4 => &MANAGERS[1],
    }
}

/// Why the build of `version` failed, once it has: the block is gone then, and every later
/// caller is told the first cause.
fn build_failure(version: plank_data::GameVersion) -> &'static OnceLock<String> {
    static FAILURES: [OnceLock<String>; 2] = [OnceLock::new(), OnceLock::new()];
    match version {
        plank_data::GameVersion::V26_3 => &FAILURES[0],
        plank_data::GameVersion::V26_4 => &FAILURES[1],
    }
}

/// The message of a manager asked for before its recipes were handed over.
fn not_installed(version: plank_data::GameVersion) -> String {
    format!(
        "the recipes of {} were read before they were installed: server start-up loads them \
         from the official server jar; tests call plank_mojang::testing::install_recipes()",
        version.family()
    )
}

/// The lock that serializes the first decode of `version`: threads that arrive
/// while the first one is decoding wait here, so none of them can find the
/// hand-over slot already emptied by a decode it cannot see yet. Taken only on
/// the way into [`build_manager`] and by the start-up validation; once the manager
/// stands, [`try_manager_of`]'s lock-free read serves every lookup.
fn build_lock(version: plank_data::GameVersion) -> &'static Mutex<()> {
    static LOCKS: [Mutex<()>; 2] = [Mutex::new(()), Mutex::new(())];
    match version {
        plank_data::GameVersion::V26_3 => &LOCKS[0],
        plank_data::GameVersion::V26_4 => &LOCKS[1],
    }
}

/// Builds the manager of `version` under its build lock: takes the handed-over
/// compact block, streams its entries out and decodes them, and publishes the
/// manager before the lock is released (and the block dropped) so every waiting
/// thread finds it cached. The decode runs under `version`'s selection: names
/// the recipes mention (items, potions) resolve in the release they were written
/// for, which may know entries the running release does not. A decode failure is
/// kept and returned to this and every later caller; the block is not put back.
fn build_manager(
    version: plank_data::GameVersion,
    slot: &'static OnceLock<RecipeManager>,
) -> Result<&'static RecipeManager, String> {
    let _guard = build_lock(version)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(manager) = slot.get() {
        return Ok(manager);
    }
    if let Some(error) = build_failure(version).get() {
        return Err(error.clone());
    }
    #[cfg(test)]
    plank_mojang::testing::install_recipes().expect("official server jar");
    let block = plank_data::recipes::take_recipes(version).ok_or_else(|| not_installed(version))?;
    let built = plank_data::game_data::with_version(version, || {
        RecipeManager::from_entries(plank_data::packed::unpack_entries(&block))
    })
    .map_err(|error| build_failure(version).get_or_init(|| error).clone())?;
    Ok(slot.get_or_init(|| built))
}

/// Validates the installed recipes of `version` without building or keeping a
/// manager: streams every entry out of the compact block in its hand-over slot,
/// decodes it on its own, and drops it, so the server start proves every recipe
/// decodes (before the world opens) while an idle server carries no decoded
/// recipes. What the first [`manager_of`] later reads is exactly this block.
/// Returns the naming error of the first entry that does not unpack or decode.
pub fn validate_recipes(version: plank_data::GameVersion) -> Result<(), String> {
    // Under the build lock, so a first decode running for another server of this
    // process is waited for: between taking the block and publishing the manager
    // neither of the two could be found here.
    let _guard = build_lock(version)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if manager_slot(version).get().is_some() {
        return Ok(());
    }
    if let Some(error) = build_failure(version).get() {
        return Err(error.clone());
    }
    #[cfg(test)]
    plank_mojang::testing::install_recipes().expect("official server jar");
    plank_data::game_data::with_version(version, || {
        let validated = plank_data::recipes::with_recipe_block(version, |block| {
            for entry in plank_data::packed::unpack_entries(block) {
                let (id, json) = entry?;
                decode_entry(&id, &json)?;
            }
            Ok::<(), String>(())
        });
        match validated {
            Some(result) => result,
            None => Err(not_installed(version)),
        }
    })
}

/// The property set keys, in the order Plank sends them.
const PROPERTY_SETS: [&str; 9] = [
    "minecraft:smithing_addition",
    "minecraft:smithing_base",
    "minecraft:smithing_template",
    "minecraft:furnace_input",
    "minecraft:blast_furnace_input",
    "minecraft:smoker_input",
    "minecraft:campfire_input",
    "minecraft:brewing_input",
    "minecraft:brewing_reagent",
];

/// The ingredient a recipe contributes to property set `key`.
fn property_ingredient<'a>(recipe: &'a Recipe, key: &str) -> Option<&'a Ingredient> {
    match (&recipe.kind, key) {
        (RecipeKind::SmithingTransform { addition, .. }, "minecraft:smithing_addition") => {
            addition.as_ref()
        }
        (RecipeKind::SmithingTrim { addition, .. }, "minecraft:smithing_addition") => {
            Some(addition)
        }
        (
            RecipeKind::SmithingTransform { base, .. } | RecipeKind::SmithingTrim { base, .. },
            "minecraft:smithing_base",
        ) => Some(base),
        (RecipeKind::SmithingTransform { template, .. }, "minecraft:smithing_template") => {
            template.as_ref()
        }
        (RecipeKind::SmithingTrim { template, .. }, "minecraft:smithing_template") => {
            Some(template)
        }
        (RecipeKind::Cooking { ty, ingredient, .. }, key) => {
            let wanted = match ty {
                RecipeType::Smelting => "minecraft:furnace_input",
                RecipeType::Blasting => "minecraft:blast_furnace_input",
                RecipeType::Smoking => "minecraft:smoker_input",
                _ => "minecraft:campfire_input",
            };
            (wanted == key).then_some(ingredient)
        }
        (RecipeKind::Brewing { input, .. }, "minecraft:brewing_input") => Some(input),
        (RecipeKind::Brewing { reagent, .. }, "minecraft:brewing_reagent") => Some(reagent),
        _ => None,
    }
}

/// Whether a crafting recipe can match a grid with `n` stacks (a cheap pre-filter).
fn can_match_count(recipe: &Recipe, n: usize) -> bool {
    match &recipe.kind {
        RecipeKind::Shaped(shaped) => shaped.ingredient_count == n,
        RecipeKind::Shapeless { ingredients, .. } => ingredients.len() == n,
        RecipeKind::Transmute { min, max, .. } => n > *min && n <= max + 1,
        RecipeKind::Dye { .. } => n >= 2,
        RecipeKind::Imbue { .. } => n == 9,
        RecipeKind::Special(special) => match special {
            Special::RepairItem
            | Special::BannerDuplicate { .. }
            | Special::ShieldDecoration { .. } => n == 2,
            Special::DecoratedPot { .. } => n == 4,
            Special::MapExtending { .. } => n == 9,
            _ => n >= 2,
        },
        _ => false,
    }
}

fn idx(i: usize) -> RecipeIdx {
    RecipeIdx::try_from(i).unwrap_or(RecipeIdx::MAX)
}

/// Decodes one recipe entry and names it in any failure.
fn decode_entry(id: &str, json: &str) -> Result<Recipe, String> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("{id}: invalid JSON: {e}"))?;
    decode(id, &value).map_err(|e| format!("{id}: {e}"))
}

impl RecipeManager {
    /// Decodes the recipes (an object keyed by id) and finalises them in registry order.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| format!("invalid JSON: {e}"))?;
        let object = value.as_object().ok_or("not an object")?;
        let mut entries: Vec<(&str, &serde_json::Value)> = object
            .iter()
            .map(|(id, value)| (id.as_str(), value))
            .collect();
        // Registry order is identifier order (namespace, then path, compared as Java strings;
        // for these ASCII ids that is byte order, so `brewing/x` sorts before `brewing_stand`).
        entries.sort_by(|a, b| a.0.cmp(b.0));
        Self::from_values(entries)
    }

    /// Decodes recipes streamed as `(id, JSON)` pairs already in registry order
    /// and finalises them in that order, without re-sorting: the order the pairs
    /// arrive in is the order the recipe indices are assigned in. Each entry's
    /// text is dropped as soon as its recipe stands decoded, so the texts are
    /// never held whole beside the manager being built.
    fn from_entries(
        entries: impl Iterator<Item = Result<(String, String), String>>,
    ) -> Result<Self, String> {
        let mut recipes = Vec::new();
        for entry in entries {
            let (id, json) = entry?;
            recipes.push(decode_entry(&id, &json)?);
        }
        Ok(Self::finalize(recipes))
    }

    /// Decodes `(id, value)` pairs in the order given and finalises them.
    fn from_values<'a>(
        entries: impl IntoIterator<Item = (&'a str, &'a serde_json::Value)>,
    ) -> Result<Self, String> {
        let entries: Vec<(&str, &serde_json::Value)> = entries.into_iter().collect();
        let mut recipes = Vec::with_capacity(entries.len());
        for (id, value) in entries {
            recipes.push(decode(id, value).map_err(|e| format!("{id}: {e}"))?);
        }
        Ok(Self::finalize(recipes))
    }

    /// `finalizeRecipeLoading` with every feature enabled.
    fn finalize(recipes: Vec<Recipe>) -> Self {
        let placements: Vec<Placement> = recipes.iter().map(Placement::of_recipe).collect();
        let by_id = recipes
            .iter()
            .enumerate()
            .map(|(i, r)| (r.id.clone(), idx(i)))
            .collect();

        // Displays and groups (groups count every recipe, special ones included).
        let mut groups: HashMap<&str, u32> = HashMap::new();
        let mut displays = Vec::new();
        let mut recipe_displays = Vec::with_capacity(recipes.len());
        for (i, recipe) in recipes.iter().enumerate() {
            let group = if recipe.group.is_empty() {
                None
            } else {
                let next = u32::try_from(groups.len()).unwrap_or(u32::MAX);
                Some(*groups.entry(recipe.group.as_str()).or_insert(next))
            };
            let requirements = (!recipe.is_special()).then(|| placements[i].ingredients.clone());
            let start = displays.len();
            for display in display::displays(recipe) {
                displays.push(DisplayEntry {
                    id: u32::try_from(displays.len()).unwrap_or(u32::MAX),
                    recipe: idx(i),
                    display,
                    group,
                    category: recipe.category.unwrap_or(BookCategory::CraftingMisc),
                    requirements: requirements.clone(),
                });
            }
            recipe_displays.push(start..displays.len());
        }
        let group_count = groups.len();

        // Property sets and the stonecutter list skip impossible placements.
        let placeable = |i: usize| recipes[i].is_special() || !placements[i].is_impossible();
        let property_sets = PROPERTY_SETS
            .iter()
            .map(|key| {
                let mut items: Vec<ItemId> = (0..recipes.len())
                    .filter(|&i| placeable(i))
                    .filter_map(|i| property_ingredient(&recipes[i], key))
                    .flat_map(Ingredient::items)
                    .collect();
                items.sort_unstable();
                items.dedup();
                PropertySet { key, items }
            })
            .collect();
        let stonecutter = recipes
            .iter()
            .enumerate()
            .filter(|(i, _)| placeable(*i))
            .filter_map(|(i, r)| match &r.kind {
                RecipeKind::Stonecutting { ingredient, result } => Some(StonecutterEntry {
                    recipe: idx(i),
                    input: ingredient.clone(),
                    result: SlotDisplay::ItemStack(result.clone()),
                }),
                _ => None,
            })
            .collect();

        let by_count = (0..=9)
            .map(|n| {
                (0..recipes.len())
                    .filter(|&i| {
                        recipes[i].recipe_type() == RecipeType::Crafting
                            && can_match_count(&recipes[i], n)
                    })
                    .map(idx)
                    .collect()
            })
            .collect();
        let learnable = (0..recipes.len())
            .filter(|&i| !recipes[i].is_special())
            .map(idx)
            .collect();
        Self {
            recipes,
            placements,
            by_id,
            displays,
            recipe_displays,
            groups: group_count,
            property_sets,
            stonecutter,
            by_count,
            learnable,
        }
    }

    /// Every recipe, in registry order.
    pub fn recipes(&self) -> &[Recipe] {
        &self.recipes
    }

    /// A recipe by index.
    pub fn get(&self, recipe: RecipeIdx) -> Option<&Recipe> {
        self.recipes.get(usize::from(recipe))
    }

    /// A recipe's placement info.
    pub fn placement(&self, recipe: RecipeIdx) -> Option<&Placement> {
        self.placements.get(usize::from(recipe))
    }

    /// The index of a recipe id (a full identifier, `minecraft:stick`).
    pub fn by_id(&self, id: &str) -> Option<RecipeIdx> {
        self.by_id.get(id).copied()
    }

    /// Every display, in id order.
    pub fn displays(&self) -> &[DisplayEntry] {
        &self.displays
    }

    /// `getRecipeFromDisplay`.
    pub fn display(&self, id: i32) -> Option<&DisplayEntry> {
        usize::try_from(id).ok().and_then(|i| self.displays.get(i))
    }

    /// `listDisplaysForRecipe`.
    pub fn displays_of(&self, recipe: RecipeIdx) -> &[DisplayEntry] {
        self.recipe_displays
            .get(usize::from(recipe))
            .and_then(|r| self.displays.get(r.clone()))
            .unwrap_or_default()
    }

    /// The number of distinct recipe book groups.
    pub fn group_count(&self) -> usize {
        self.groups
    }

    /// The `update_recipes` property sets.
    pub fn property_sets(&self) -> &[PropertySet] {
        &self.property_sets
    }

    /// The `update_recipes` stonecutter list (registry order).
    pub fn stonecutter(&self) -> &[StonecutterEntry] {
        &self.stonecutter
    }

    /// `getLearnableRecipes`: every non-special recipe in registry order.
    pub fn learnable(&self) -> &[RecipeIdx] {
        &self.learnable
    }

    /// `getRecipeFor(CRAFTING, input, hint)`: the hint when it matches, else the first
    /// matching crafting recipe in registry order.
    pub fn find_crafting(
        &self,
        input: &CraftingInput,
        hint: Option<RecipeIdx>,
    ) -> Option<RecipeIdx> {
        if input.is_empty() {
            return None;
        }
        if let Some(hint) = hint
            && let Some(recipe) = self.get(hint)
            && recipe.recipe_type() == RecipeType::Crafting
            && matching::matches(recipe, input)
        {
            return Some(hint);
        }
        self.by_count
            .get(input.ingredient_count)?
            .iter()
            .copied()
            .find(|&i| matching::matches(&self.recipes[usize::from(i)], input))
    }
}
