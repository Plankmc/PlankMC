//! Furnaces, smokers and blast furnaces (M9b design D23, D26; structs and codecs package BE,
//! the tick package FU): the live state (`cooking_time_spent`, `cooking_total_time`,
//! `lit_time_remaining`, `lit_total_time`, `speed_multiplier`, `RecipesUsed`, Paper's
//! `Paper.CookSpeedMultiplier`), the slot-0 rule every writer applies ([`FurnaceSlots`]), the
//! menu's data slots and the ticker of GR §1.12.
//!
//! # Keys and types (spike S2)
//!
//! The four timers are Int, `speed_multiplier` a Float (1 until a smoker or blast furnace
//! burns a fuel with a faster speed), `RecipesUsed` a compound of Int counts keyed by recipe
//! id (written even when empty) and Paper's `Paper.CookSpeedMultiplier` a Double (1). The
//! slots (`Items`) belong to the store's container part.
//!
//! # The slot-0 rule (`AbstractFurnaceBlockEntity.setItem`)
//!
//! Writing slot 0 with a stack that is not the same item with the same components as the one
//! there (an emptied slot included) recomputes the cooking total for the new input with the
//! block entity's current speed (200 without a recipe), resets the timer to 0 and counts a
//! `setChanged`; any other write counts nothing. Menus and the store's lending go through
//! [`FurnaceSlots`]; hoppers, droppers and crafters apply it through `container::insert`
//! (where Paper's hopper optimisation suppresses the rule's `setChanged`).
//!
//! The ticker is a W0 stub (package FU).

use plank_items::{ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::BlockPos;

use super::{numeric_double, numeric_float, numeric_int};
use crate::container::block_entity::ContainerContents;
use crate::container::insert::set_quietly;
use crate::menu::Storage;
use crate::recipe::model::{RecipeKind, RecipeType};
use crate::world::BlockWorld;

/// Number of slots: 0 input, 1 fuel, 2 result.
pub const SLOTS: usize = 3;
/// The input slot.
pub const INPUT_SLOT: usize = 0;
/// The fuel slot.
pub const FUEL_SLOT: usize = 1;
/// The result slot.
pub const RESULT_SLOT: usize = 2;
/// The cooking total without a recipe (`BURN_TIME_STANDARD`).
pub const DEFAULT_COOKING_TOTAL_TIME: i32 = 200;

/// `cooking_time_spent`: the cooking timer.
pub const COOKING_TIMER: &str = "cooking_time_spent";
/// `cooking_total_time`.
pub const COOKING_TOTAL_TIME: &str = "cooking_total_time";
/// `lit_time_remaining`.
pub const LIT_TIME_REMAINING: &str = "lit_time_remaining";
/// `lit_total_time`.
pub const LIT_TOTAL_TIME: &str = "lit_total_time";
/// `speed_multiplier`.
pub const SPEED_MULTIPLIER: &str = "speed_multiplier";
/// `RecipesUsed`.
pub const RECIPES_USED: &str = "RecipesUsed";
/// Paper's cook speed multiplier (its API; 1 by default).
pub const PAPER_COOK_SPEED_MULTIPLIER: &str = "Paper.CookSpeedMultiplier";

/// A furnace's own live keys (the store's [`super::LiveState::Furnace`] keeps them beside the
/// three slots).
#[derive(Debug, Clone, PartialEq)]
pub struct FurnaceLive {
    /// `cooking_time_spent` (vanilla's `cookingTimer`).
    pub cooking_timer: i32,
    /// `cooking_total_time`.
    pub cooking_total_time: i32,
    /// `lit_time_remaining`.
    pub lit_time_remaining: i32,
    /// `lit_total_time`.
    pub lit_total_time: i32,
    /// `speed_multiplier` (the last fuel's).
    pub speed_multiplier: f32,
    /// `RecipesUsed`: each recipe id with its count, in the order they were first counted.
    pub recipes_used: Vec<(String, i32)>,
    /// Paper's `Paper.CookSpeedMultiplier`.
    pub cook_speed_multiplier: f64,
}

impl Default for FurnaceLive {
    /// A fresh furnace: every timer 0, both multipliers 1, no recipe used.
    fn default() -> Self {
        Self {
            cooking_timer: 0,
            cooking_total_time: 0,
            lit_time_remaining: 0,
            lit_total_time: 0,
            speed_multiplier: 1.0,
            recipes_used: Vec::new(),
            cook_speed_multiplier: 1.0,
        }
    }
}

impl FurnaceLive {
    /// Decodes the keys this kind owns from a block entity's NBT (`loadAdditional`): numeric
    /// tags of any type are read like vanilla's `getIntOr`, missing keys take the defaults.
    pub fn decode(nbt: &Compound) -> Self {
        let recipes_used = nbt.compound(RECIPES_USED).map_or_else(Vec::new, |used| {
            used.iter()
                .filter_map(|(id, count)| Some((id.to_owned(), tag_int(count)?)))
                .collect()
        });
        Self {
            cooking_timer: numeric_int(nbt, COOKING_TIMER).unwrap_or(0),
            cooking_total_time: numeric_int(nbt, COOKING_TOTAL_TIME).unwrap_or(0),
            lit_time_remaining: numeric_int(nbt, LIT_TIME_REMAINING).unwrap_or(0),
            lit_total_time: numeric_int(nbt, LIT_TOTAL_TIME).unwrap_or(0),
            speed_multiplier: numeric_float(nbt, SPEED_MULTIPLIER).unwrap_or(1.0),
            recipes_used,
            cook_speed_multiplier: numeric_double(nbt, PAPER_COOK_SPEED_MULTIPLIER).unwrap_or(1.0),
        }
    }

    /// Writes the keys this kind owns into `nbt` (`saveAdditional`, without `Items`).
    pub fn encode(&self, nbt: &mut Compound) {
        nbt.insert(COOKING_TIMER, Tag::Int(self.cooking_timer));
        nbt.insert(COOKING_TOTAL_TIME, Tag::Int(self.cooking_total_time));
        nbt.insert(LIT_TIME_REMAINING, Tag::Int(self.lit_time_remaining));
        nbt.insert(LIT_TOTAL_TIME, Tag::Int(self.lit_total_time));
        nbt.insert(SPEED_MULTIPLIER, Tag::Float(self.speed_multiplier));
        let mut used = Compound::new();
        for (id, count) in &self.recipes_used {
            used.insert(id.as_str(), Tag::Int(*count));
        }
        nbt.insert(RECIPES_USED, Tag::Compound(used));
        nbt.insert(
            PAPER_COOK_SPEED_MULTIPLIER,
            Tag::Double(self.cook_speed_multiplier),
        );
    }

    /// The menu's data slots (`dataAccess`): 0 lit time remaining, 1 lit total, 2 cooking
    /// timer, 3 cooking total (spike S2).
    pub const fn data_slots(&self) -> [i32; 4] {
        [
            self.lit_time_remaining,
            self.lit_total_time,
            self.cooking_timer,
            self.cooking_total_time,
        ]
    }

    /// `getTotalCookTime(level, entity)`: the cooking time of the first recipe of
    /// `recipe_type` that takes `input`, divided by the furnace's speed (rounded up; Paper's
    /// cook speed multiplier divides it again), or 200 when no recipe takes it.
    pub fn total_cook_time(&self, recipe_type: RecipeType, input: &ItemStack) -> i32 {
        cooking_time(recipe_type, input).map_or(DEFAULT_COOKING_TOTAL_TIME, |time| {
            let vanilla = if self.speed_multiplier > 0.0 {
                ceil_f32(java_float(time) / self.speed_multiplier)
            } else {
                time
            };
            #[allow(clippy::float_cmp, reason = "Paper compares with 1.0d exactly")]
            if self.cook_speed_multiplier == 1.0 {
                vanilla
            } else {
                ceil_f64(f64::from(vanilla) / self.cook_speed_multiplier)
            }
        })
    }

    /// The slot-0 rule's effect on the keys (see the module documentation) for the new
    /// `input`: the total recomputed, the timer reset. The caller counts the `setChanged`.
    pub fn input_changed(&mut self, recipe_type: RecipeType, input: &ItemStack) {
        self.cooking_total_time = self.total_cook_time(recipe_type, input);
        self.cooking_timer = 0;
    }

    /// `RecipesUsed.addTo(id, 1)`.
    pub fn count_recipe(&mut self, id: &str) {
        match self.recipes_used.iter_mut().find(|(used, _)| used == id) {
            Some((_, count)) => *count = count.wrapping_add(1),
            None => self.recipes_used.push((id.to_owned(), 1)),
        }
    }
}

/// An Int tag's value (any integral tag, like vanilla's map codec of `Codec.INT`).
fn tag_int(tag: &Tag) -> Option<i32> {
    Some(match *tag {
        Tag::Byte(v) => i32::from(v),
        Tag::Short(v) => i32::from(v),
        Tag::Int(v) => v,
        _ => return None,
    })
}

/// Java's `(float) int`.
#[allow(clippy::cast_precision_loss, reason = "Java's (float) int")]
const fn java_float(value: i32) -> f32 {
    value as f32
}

/// `(int) Math.ceil(float)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) double saturates like Rust's cast"
)]
fn ceil_f32(value: f32) -> i32 {
    f64::from(value).ceil() as i32
}

/// `(int) Math.ceil(double)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) double saturates like Rust's cast"
)]
fn ceil_f64(value: f64) -> i32 {
    value.ceil() as i32
}

/// The cooking time of the first recipe of `recipe_type` whose ingredient takes `input`, in
/// recipe order; `None` for an empty input or when no recipe takes it.
pub fn cooking_time(recipe_type: RecipeType, input: &ItemStack) -> Option<i32> {
    if input.is_empty() {
        return None;
    }
    let item = input.item();
    crate::recipe::manager()
        .recipes()
        .iter()
        .find_map(|recipe| match &recipe.kind {
            RecipeKind::Cooking {
                ty,
                ingredient,
                time,
                ..
            } if *ty == recipe_type && ingredient.test(item) => Some(*time),
            _ => None,
        })
}

/// The recipe type of a furnace block entity type: smelting for `minecraft:furnace`, smoking
/// for `minecraft:smoker`, blasting for `minecraft:blast_furnace`.
pub fn recipe_type(kind: u32) -> RecipeType {
    match plank_items::registry::entry_of("minecraft:block_entity_type", kind) {
        Some("minecraft:smoker") => RecipeType::Smoking,
        Some("minecraft:blast_furnace") => RecipeType::Blasting,
        _ => RecipeType::Smelting,
    }
}

/// Whether writing `new` over `old` keeps the input (`same` in `setItem`): `new` is not empty
/// and is the same item with the same components as `old`.
pub fn keeps_input(old: &ItemSlot, new: &ItemSlot) -> bool {
    match (old.stack(), new.stack()) {
        (Some(old), Some(new)) => !new.is_empty() && old.is_same_item_same_components(new),
        _ => false,
    }
}

/// A furnace's slots lent to a writer (D23's kind-aware lending): [`Storage::set`] is the
/// furnace's `setItem` (the slot-0 rule, nothing counted otherwise), [`Storage::remove_item`]
/// the base container's `removeItem` (one `setChanged`).
#[derive(Debug)]
pub struct FurnaceSlots<'a> {
    /// The three slots.
    pub contents: &'a mut ContainerContents,
    /// The furnace's keys.
    pub keys: &'a mut FurnaceLive,
    /// The furnace's recipe type ([`recipe_type`]).
    pub recipe_type: RecipeType,
}

impl Storage for FurnaceSlots<'_> {
    fn size(&self) -> usize {
        self.contents.size()
    }

    fn get(&self, index: usize) -> &ItemSlot {
        self.contents.get(index)
    }

    fn set(&mut self, index: usize, slot: ItemSlot) {
        let keeps = keeps_input(self.contents.get(index), &slot);
        set_quietly(self.contents, index, slot);
        if index == INPUT_SLOT && !keeps {
            let input = self
                .contents
                .get(INPUT_SLOT)
                .stack()
                .cloned()
                .unwrap_or_default();
            self.keys.input_changed(self.recipe_type, &input);
            self.contents.set_changed();
        }
    }

    fn set_changed(&mut self) {
        self.contents.set_changed();
    }

    fn remove_item(&mut self, index: usize, rest: ItemSlot) {
        self.contents.remove_item(index, rest);
    }

    fn data_slots(&self) -> Option<Vec<i32>> {
        Some(self.keys.data_slots().to_vec())
    }
}

/// The ticker of furnaces, smokers and blast furnaces. W0 stub: nothing (package FU).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
