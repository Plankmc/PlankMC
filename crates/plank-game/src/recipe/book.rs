//! A player's recipe book (`ServerRecipeBook`, RC §3.5–3.6): known and highlighted recipes,
//! the four book settings, and the `recipeBook` compound of the player file.
//!
//! The book also stands in for the recipe-unlock advancements (D30: Plank keeps no
//! advancement progress): every recipe has one whose `has_the_recipe` criterion
//! (`recipe_unlocked`) completes it as soon as the recipe becomes known, and a completed
//! advancement never fires again, so a recipe taken with `/recipe take` is not unlocked again
//! by its other criteria (an inventory change, `tick`, `enter_block`). [`RecipeBook::unlock_done`]
//! is that state: every recipe known since the book was loaded (the loaded recipes included).
//! It is not saved: after a rejoin only the saved recipes count as done (Paper keeps the
//! progress in the advancements file).

use plank_nbt::{Compound, Tag};
use plank_types::Identifier;

use super::RecipeManager;
use super::model::RecipeIdx;

/// The settings of one book type (`RecipeBookSettings.TypeSettings`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TypeSettings {
    /// The book is open.
    pub open: bool,
    /// "Show craftable only".
    pub filtering: bool,
}

/// The four book types (`RecipeBookType` ordinals) and their NBT keys.
const SETTING_KEYS: [(&str, &str); 4] = [
    ("isGuiOpen", "isFilteringCraftable"),
    ("isFurnaceGuiOpen", "isFurnaceFilteringCraftable"),
    (
        "isBlastingFurnaceGuiOpen",
        "isBlastingFurnaceFilteringCraftable",
    ),
    ("isSmokerGuiOpen", "isSmokerFilteringCraftable"),
];

/// A player's recipe book.
#[derive(Debug, Clone, PartialEq)]
pub struct RecipeBook {
    known: Vec<bool>,
    highlight: Vec<bool>,
    settings: [TypeSettings; 4],
    /// Recipes unlocked by crafting whose `recipe_book_add` is not sent yet.
    pending: Vec<RecipeIdx>,
    /// Results taken by crafting since the last statistics award.
    pending_results: Vec<plank_items::ItemStack>,
    /// Crafts since the last flush: the recipe and the grid stacks it consumed
    /// (`RecipeCraftingHolder.awardUsedRecipes`' `itemStacks`), for the crafted
    /// advancement trigger.
    pending_crafted: Vec<(RecipeIdx, Vec<plank_items::ItemStack>)>,
    /// Recipes whose unlock advancement is done (see the module documentation).
    unlock_done: Vec<bool>,
}

impl RecipeBook {
    /// An empty book for `manager`'s recipes.
    pub fn new(manager: &RecipeManager) -> Self {
        let n = manager.recipes().len();
        Self {
            known: vec![false; n],
            highlight: vec![false; n],
            settings: [TypeSettings::default(); 4],
            pending: Vec::new(),
            pending_results: Vec::new(),
            pending_crafted: Vec::new(),
            unlock_done: vec![false; n],
        }
    }

    /// `loadUntrusted`: the `recipeBook` compound of a player file. Unknown recipe ids are
    /// dropped and returned (vanilla logs them); a compound vanilla's codec would refuse
    /// (a missing or malformed list) leaves the book empty.
    pub fn load(manager: &RecipeManager, compound: Option<&Compound>) -> (Self, Vec<String>) {
        let mut book = Self::new(manager);
        let mut dropped = Vec::new();
        let Some(compound) = compound else {
            return (book, dropped);
        };
        let ids = |key: &str| -> Option<Vec<String>> {
            compound
                .list(key)?
                .iter()
                .map(|tag| match tag {
                    Tag::String(s) => Identifier::parse(s).ok().map(|id| id.as_str().to_owned()),
                    _ => None,
                })
                .collect()
        };
        let (Some(known), Some(highlight)) = (ids("recipes"), ids("toBeDisplayed")) else {
            return (book, dropped);
        };
        for (i, (open, filtering)) in SETTING_KEYS.iter().enumerate() {
            book.settings[i] = TypeSettings {
                open: compound.boolean(open).unwrap_or(false),
                filtering: compound.boolean(filtering).unwrap_or(false),
            };
        }
        for (ids, target) in [(known, &mut book.known), (highlight, &mut book.highlight)] {
            for id in ids {
                match manager.by_id(&id) {
                    Some(recipe) => target[usize::from(recipe)] = true,
                    None => dropped.push(id),
                }
            }
        }
        book.unlock_done.clone_from(&book.known);
        (book, dropped)
    }

    /// `pack()` written with `ServerRecipeBook.Packed.CODEC` (settings at their default are
    /// omitted). Recipes are listed in registry order.
    pub fn save(&self, manager: &RecipeManager) -> Compound {
        let mut out = Compound::new();
        for (settings, (open, filtering)) in self.settings.iter().zip(SETTING_KEYS) {
            if settings.open {
                out.insert(open, true);
            }
            if settings.filtering {
                out.insert(filtering, true);
            }
        }
        let list = |flags: &[bool]| {
            Tag::List(
                flags
                    .iter()
                    .enumerate()
                    .filter(|(_, set)| **set)
                    .filter_map(|(i, _)| manager.recipes().get(i))
                    .map(|r| Tag::String(r.id.clone()))
                    .collect(),
            )
        };
        out.insert("recipes", list(&self.known));
        out.insert("toBeDisplayed", list(&self.highlight));
        out
    }

    /// Whether the recipe is known.
    pub fn contains(&self, recipe: RecipeIdx) -> bool {
        self.known
            .get(usize::from(recipe))
            .copied()
            .unwrap_or(false)
    }

    /// Whether the recipe's unlock advancement is done: the recipe was known at some point
    /// since the book was loaded (see the module documentation). The unlock criteria skip it.
    pub fn unlock_done(&self, recipe: RecipeIdx) -> bool {
        self.unlock_done
            .get(usize::from(recipe))
            .copied()
            .unwrap_or(false)
    }

    /// Whether the recipe is highlighted (not seen yet).
    pub fn is_highlighted(&self, recipe: RecipeIdx) -> bool {
        self.highlight
            .get(usize::from(recipe))
            .copied()
            .unwrap_or(false)
    }

    /// The known recipes in registry order.
    pub fn known(&self) -> impl Iterator<Item = RecipeIdx> + '_ {
        self.known
            .iter()
            .enumerate()
            .filter(|(_, k)| **k)
            .filter_map(|(i, _)| RecipeIdx::try_from(i).ok())
    }

    /// The number of known recipes.
    pub fn known_count(&self) -> usize {
        self.known.iter().filter(|k| **k).count()
    }

    /// `addRecipes`: marks every unknown, non-special recipe known and highlighted; returns
    /// them in the given order (the caller sends their displays).
    pub fn add(&mut self, manager: &RecipeManager, recipes: &[RecipeIdx]) -> Vec<RecipeIdx> {
        let mut added = Vec::new();
        for &recipe in recipes {
            let i = usize::from(recipe);
            let Some(r) = manager.get(recipe) else {
                continue;
            };
            if self.known[i] || r.is_special() {
                continue;
            }
            self.known[i] = true;
            self.highlight[i] = true;
            // `recipe_unlocked` completes the recipe's unlock advancement.
            self.unlock_done[i] = true;
            added.push(recipe);
        }
        added
    }

    /// `removeRecipes`: forgets the known ones; returns them in the given order.
    pub fn remove(&mut self, recipes: &[RecipeIdx]) -> Vec<RecipeIdx> {
        let mut removed = Vec::new();
        for &recipe in recipes {
            let i = usize::from(recipe);
            if self.known.get(i).copied().unwrap_or(false) {
                self.known[i] = false;
                self.highlight[i] = false;
                removed.push(recipe);
            }
        }
        removed
    }

    /// `removeHighlight` (`recipe_book_seen_recipe`).
    pub fn remove_highlight(&mut self, recipe: RecipeIdx) {
        if let Some(h) = self.highlight.get_mut(usize::from(recipe)) {
            *h = false;
        }
    }

    /// The settings, by `RecipeBookType` ordinal (crafting, furnace, blast furnace, smoker).
    pub fn settings(&self) -> [TypeSettings; 4] {
        self.settings
    }

    /// `setBookSetting` (`recipe_book_change_settings`).
    pub fn set_settings(&mut self, book_type: usize, settings: TypeSettings) {
        if let Some(target) = self.settings.get_mut(book_type) {
            *target = settings;
        }
    }

    /// `awardUsedRecipes` after a craft: the recipe becomes known (if it is not special and
    /// was unknown) and its `recipe_book_add` waits in [`RecipeBook::take_pending`].
    pub fn award_crafted(&mut self, manager: &RecipeManager, recipe: RecipeIdx) {
        let added = self.add(manager, &[recipe]);
        self.pending.extend(added);
    }

    /// Recipes unlocked by crafting since the last call.
    pub fn take_pending(&mut self) -> Vec<RecipeIdx> {
        std::mem::take(&mut self.pending)
    }

    /// Remembers a result taken by crafting, for the `crafted` statistic.
    pub fn note_result(&mut self, stack: plank_items::ItemStack) {
        self.pending_results.push(stack);
    }

    /// Results taken by crafting since the last call.
    pub fn take_pending_results(&mut self) -> Vec<plank_items::ItemStack> {
        std::mem::take(&mut self.pending_results)
    }

    /// Remembers one take of a result: the recipe and the ingredients it consumed,
    /// for the `recipe_crafted` trigger of the flush.
    pub fn note_crafted(&mut self, recipe: RecipeIdx, ingredients: Vec<plank_items::ItemStack>) {
        self.pending_crafted.push((recipe, ingredients));
    }

    /// Crafts taken since the last call, in take order.
    pub fn take_pending_crafted(&mut self) -> Vec<(RecipeIdx, Vec<plank_items::ItemStack>)> {
        std::mem::take(&mut self.pending_crafted)
    }
}
