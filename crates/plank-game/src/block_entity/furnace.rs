//! Furnaces, smokers and blast furnaces (M9b design D23, D26; structs and codecs package BE,
//! the tick package FU): the live state (`cooking_time_spent`, `cooking_total_time`,
//! `lit_time_remaining`, `lit_total_time`, `speed_multiplier`, `RecipesUsed`, Paper's
//! `Paper.CookSpeedMultiplier`), the slot-0 rule every writer applies ([`FurnaceSlots`]), the
//! menu's data slots, the ticker of GR §1.12 ([`ticker`]) and the result slot's awards
//! ([`award_used_recipes`]).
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
//! # The tick (D26, spike S2)
//!
//! [`tick`] is `serverTick` with Paper's changes, in vanilla's order: remember whether the
//! furnace was lit and burn one tick of fuel; then, while it burns or holds both an input and
//! a fuel, an empty input resets the timer, and an input with a recipe whose result fits the
//! result slot either ignites the furnace (when it is out: the fuel's `cooking_fuel` burn time
//! and speed, evaluated with the furnace's block state, replace the lit time and the speed, a
//! running timer is rescaled to the new total and rounded up, and a fuel worth some ticks is
//! consumed, its crafting remainder replacing an emptied stack or else dropped at the block) or
//! advances the timer, recomputing the total at timer 0 (Paper), and cooks at the total (the
//! result grows, a wet sponge turns a bucket in the fuel slot into a water bucket, the input
//! shrinks in place, the recipe is counted in `RecipesUsed`); a recipe whose result does not
//! fit, or an unlit furnace, resets the timer. A furnace that neither burns nor holds both
//! cools a running timer by 2. Ignition sets the lit time without burning it in that tick, so
//! a fuel of N ticks lights ticks 1 … N and the furnace goes out in tick N + 1.
//!
//! The ticker ([`ticker`]) runs the tick on the live entry, puts it back, then writes a changed
//! `lit` with flags 3 (its comparator update reads the live entry, as vanilla's reads the
//! block entity it is ticking), then commits one `setChanged` when the tick set vanilla's
//! `changed` flag (fuel consumed, a result, `lit` changed): the chunk becomes unsaved and
//! comparators hear it after the `lit` write's updates. A tick that only moved timers writes
//! them through quietly (the dirty rule, D23): the saved timers go stale until the next
//! `setChanged`, as on Paper.
//!
//! The recipe is looked up without the block entity's last-recipe hint
//! ([`crate::recipe::cooking`]: no item has two recipes of one cooking type).
//!
//! # Awards (D26, lead; experience M10 D16)
//!
//! Taking from the result slot awards every recipe in `RecipesUsed` to the player's recipe
//! book ([`award_used_recipes`]) and pays the experience at the player's feet
//! ([`FurnaceLive::take_recipes_used`] and [`pop_recipe_experience`]: per recipe
//! `floor(n × xp)` plus one more with the chance of the fraction, split by the orbs' award
//! ladder), clearing `RecipesUsed` (S6: 3 × 0.7 → two orbs of 1). A broken furnace pays the
//! same at its block centre after its items (`loot::drops::pre_remove_side_effects`; S6: 10 ×
//! 0.7 → one orb of 7).

use plank_items::{ItemSlot, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::{Live, LiveState, numeric_double, numeric_float, numeric_int};
use crate::blocks::families::state::{get_bool, with_bool};
use crate::container::block_entity::ContainerContents;
use crate::container::insert::set_quietly;
use crate::loot::drops::scatter;
use crate::loot::random::RandomSource;
use crate::menu::Storage;
use crate::menu::slot::{CONTAINER_MAX_STACK, is_bucket};
use crate::recipe::book::RecipeBook;
use crate::recipe::cooking;
use crate::recipe::matching::crafting_remainder;
use crate::recipe::model::{RecipeIdx, RecipeType};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;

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
/// How much an unlit furnace's running timer cools per tick (`BURN_COOL_SPEED`).
pub const BURN_COOL_SPEED: i32 = 2;
/// The block state property a burning furnace sets.
pub const LIT: &str = "lit";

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

    /// Whether the furnace burns (`isLit`: lit time left).
    pub const fn is_lit(&self) -> bool {
        self.lit_time_remaining > 0
    }

    /// `getTotalCookTime(recipe, entity)` for a recipe of `time` ticks: divided by the
    /// furnace's speed when it is positive and rounded up, then (Paper) divided by the cook
    /// speed multiplier and rounded up again unless that is exactly 1.
    pub fn total_for(&self, time: i32) -> i32 {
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
    }

    /// `getTotalCookTime(level, entity)`: [`FurnaceLive::total_for`] the first recipe of
    /// `recipe_type` that takes `input`, or 200 when no recipe takes it.
    pub fn total_cook_time(&self, recipe_type: RecipeType, input: &ItemStack) -> i32 {
        cooking_time(recipe_type, input)
            .map_or(DEFAULT_COOKING_TOTAL_TIME, |time| self.total_for(time))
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

    /// The ids in `RecipesUsed`, in the order they were first counted.
    pub fn used_ids(&self) -> Vec<String> {
        self.recipes_used.iter().map(|(id, _)| id.clone()).collect()
    }

    /// `RecipesUsed`, taken (`recipesUsed.clear()` after the experience is paid).
    pub fn take_recipes_used(&mut self) -> Vec<(String, i32)> {
        std::mem::take(&mut self.recipes_used)
    }
}

/// `createExperience(level, pos, count, experience)` for each cooking recipe of
/// `recipes_used` (ids no cooking recipe has are skipped): `floor(count × xp)`, one more when a
/// `nextFloat` of the level random falls below the fraction, then the amount in orbs.
pub fn recipe_experience(
    recipes_used: &[(String, i32)],
    random: &mut dyn RandomSource,
) -> Vec<i32> {
    let manager = crate::recipe::manager();
    let mut amounts = Vec::new();
    for (id, count) in recipes_used {
        let Some(experience) = manager
            .by_id(id)
            .and_then(cooking::cooking)
            .map(|c| c.experience)
        else {
            continue;
        };
        let total = java_float(*count) * experience;
        #[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
        let mut amount = total.floor() as i32;
        let fraction = total - total.floor();
        if fraction != 0.0 && random.next_float() < fraction {
            amount += 1;
        }
        amounts.push(amount);
    }
    amounts
}

/// Pays the experience of `recipes_used` ([`recipe_experience`], with the level random) at
/// `pos`: orbs paired at once for a taken result (`pair_now`), or queued behind the outbox's
/// item spawns for a broken furnace (awarded after its items, S6).
pub fn pop_recipe_experience(
    world: &mut dyn BlockWorld,
    pos: Vec3,
    recipes_used: &[(String, i32)],
    pair_now: bool,
) {
    let amounts = recipe_experience(recipes_used, &mut world.context().random);
    for amount in amounts {
        if pair_now {
            crate::entity::orb::award(world, pos, amount);
        } else {
            crate::entity::orb::award_after_drops(world, pos, amount);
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

/// `Mth.clamp(int)`: `min` below it, else at most `max` (no panic when `max < min`).
const fn clamp(value: i32, min: i32, max: i32) -> i32 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// The cooking time of the recipe of `recipe_type` that takes `input` ([`cooking::find`]);
/// `None` for an empty input or when no recipe takes it.
pub fn cooking_time(recipe_type: RecipeType, input: &ItemStack) -> Option<i32> {
    cooking::find(recipe_type, input, None)
        .and_then(cooking::cooking)
        .map(|recipe| recipe.time)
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

    fn set(&mut self, which: usize, incoming: ItemSlot) {
        // Whether the input survives is judged against the stack being replaced, before
        // the replacement (with its size limit) is written.
        let input_survives = keeps_input(self.contents.get(which), &incoming);
        set_quietly(self.contents, which, incoming);
        if which != INPUT_SLOT || input_survives {
            return;
        }
        // A changed input: the total is recomputed from the new input stack and the
        // change is counted after the recompute.
        let new_input = self
            .contents
            .get(INPUT_SLOT)
            .stack()
            .cloned()
            .unwrap_or_default();
        self.keys.input_changed(self.recipe_type, &new_input);
        self.contents.set_changed();
    }

    fn set_in_place(&mut self, index: usize, slot: ItemSlot) {
        self.contents.set_in_place(index, slot);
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

/// What one [`tick`] did besides changing the slots and the keys.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TickOutcome {
    /// Lit when the tick began (`wasLit`).
    pub was_lit: bool,
    /// Lit when it ended (`isLit`): the block's `lit` follows when it differs.
    pub lit: bool,
    /// Vanilla's `changed` flag: fuel consumed, a result cooked or `lit` changed (one
    /// `setChanged`).
    pub changed: bool,
    /// Fuel remainders that did not replace the fuel, dropped at the block in this order
    /// (`Containers.dropItemStack`).
    pub drops: Vec<ItemStack>,
}

/// `canBurn`: the result slot is empty, or holds the same item with the same components with
/// room for `result` (at most 99 and the result's own maximum). A locked result slot takes
/// nothing.
fn can_burn(contents: &ContainerContents, result: &ItemStack) -> bool {
    match contents.get(RESULT_SLOT) {
        ItemSlot::Empty => true,
        ItemSlot::Locked(_) => false,
        ItemSlot::Stack(held) => {
            held.is_same_item_same_components(result)
                && held.count() + result.count() <= CONTAINER_MAX_STACK.min(result.max_stack_size())
        }
    }
}

/// `consumeFuel`: one fuel used; its crafting remainder replaces an emptied stack, or is
/// dropped when some fuel is left.
fn consume_fuel(contents: &mut ContainerContents, fuel: &ItemStack, drops: &mut Vec<ItemStack>) {
    let mut left = fuel.clone();
    left.shrink(1);
    let new_fuel = match crafting_remainder(fuel.item()) {
        Some(remainder) if left.is_empty() => remainder,
        Some(remainder) => {
            drops.push(remainder);
            left
        }
        None => left,
    };
    set_quietly(contents, FUEL_SLOT, ItemSlot::from_stack(new_fuel));
}

/// `burn`: the result into the result slot, a wet sponge turning a bucket in the fuel slot
/// into a water bucket, then the input shrinks in place (no `setItem`: no slot-0 rule).
fn burn(contents: &mut ContainerContents, input: &ItemStack, result: &ItemStack) {
    let grown = match contents.get(RESULT_SLOT).stack() {
        Some(held) => {
            let mut held = held.clone();
            held.grow(result.count());
            held
        }
        None => result.clone(),
    };
    set_quietly(contents, RESULT_SLOT, ItemSlot::from_stack(grown));
    if input.item().name() == "minecraft:wet_sponge"
        && contents.get(FUEL_SLOT).stack().is_some_and(is_bucket)
        && let Some(water) = plank_items::ItemId::from_name("minecraft:water_bucket")
    {
        set_quietly(
            contents,
            FUEL_SLOT,
            ItemSlot::from_stack(ItemStack::of(water, 1)),
        );
    }
    let mut left = input.clone();
    left.shrink(1);
    set_quietly(contents, INPUT_SLOT, ItemSlot::from_stack(left));
}

/// One furnace tick (`serverTick` with Paper's changes; see the module documentation) over
/// the slots and keys of a furnace of `recipe_type` whose block is `state`; `random` is the
/// level random its fuel providers read. Slots are written without counting a `setChanged`:
/// the outcome says whether vanilla's `changed` flag was set.
pub fn tick(
    contents: &mut ContainerContents,
    keys: &mut FurnaceLive,
    recipe_type: RecipeType,
    state: u16,
    random: &mut dyn RandomSource,
) -> TickOutcome {
    let mut outcome = TickOutcome::default();
    // The lit countdown runs before any presence test.
    let mut burning = spend_lit_tick(keys, &mut outcome);
    let input_present = !contents.get(INPUT_SLOT).is_empty();
    let fuel_present = !contents.get(FUEL_SLOT).is_empty();
    if burning || (fuel_present && input_present) {
        if !input_present {
            keys.cooking_timer = 0;
        } else if let Some(held_input) = contents.get(INPUT_SLOT).stack().cloned()
            && let Some(recipe) =
                cooking::find(recipe_type, &held_input, None).and_then(cooking::cooking)
        {
            let cooked_result = cooking::assemble(recipe.recipe);
            if !cooked_result.is_empty() && can_burn(contents, &cooked_result) {
                if !burning
                    && ignite(
                        keys,
                        contents,
                        state,
                        random,
                        &mut outcome.drops,
                        recipe.time,
                    )
                {
                    burning = true;
                    outcome.changed = true;
                }
                if burning {
                    // Paper: the total is recomputed from slot 0 whenever the timer starts.
                    if keys.cooking_timer == 0 {
                        keys.cooking_total_time = keys.total_for(recipe.time);
                    }
                    keys.cooking_timer += 1;
                    if keys.cooking_timer >= keys.cooking_total_time {
                        complete_cook(
                            contents,
                            keys,
                            &held_input,
                            &cooked_result,
                            recipe.time,
                            recipe.id,
                        );
                        outcome.changed = true;
                    }
                } else {
                    keys.cooking_timer = 0;
                }
            } else {
                keys.cooking_timer = 0;
            }
        }
    } else if keys.cooking_timer > 0 {
        keys.cooking_timer = clamp(
            keys.cooking_timer - BURN_COOL_SPEED,
            0,
            keys.cooking_total_time,
        );
    }
    outcome.lit = burning;
    if outcome.was_lit != burning {
        outcome.changed = true;
    }
    outcome
}

/// Completes one cook: the timer resets and the total is recomputed, the result goes
/// into the result slot, and the recipe is counted.
fn complete_cook(
    contents: &mut ContainerContents,
    keys: &mut FurnaceLive,
    input: &ItemStack,
    result: &ItemStack,
    recipe_time: i32,
    recipe_id: &str,
) {
    keys.cooking_timer = 0;
    keys.cooking_total_time = keys.total_for(recipe_time);
    burn(contents, input, result);
    keys.count_recipe(recipe_id);
}

/// Burns one tick off the lit time: marks the tick as begun lit and reports whether any
/// lit time remains after the spend.
fn spend_lit_tick(keys: &mut FurnaceLive, outcome: &mut TickOutcome) -> bool {
    if keys.lit_time_remaining <= 0 {
        return false;
    }
    outcome.was_lit = true;
    keys.lit_time_remaining -= 1;
    keys.lit_time_remaining > 0
}

/// Lights the furnace from the fuel slot: the fuel's burn time and speed (read with the
/// block's state) replace the lit time and speed, a running cooking timer is rescaled
/// to the new total in proportion and rounded up, and a fuel worth some ticks is
/// consumed. Reports whether the furnace now burns.
fn ignite(
    keys: &mut FurnaceLive,
    contents: &mut ContainerContents,
    state: u16,
    random: &mut dyn RandomSource,
    drops: &mut Vec<ItemStack>,
    recipe_time: i32,
) -> bool {
    let fuel_stack = contents.get(FUEL_SLOT).stack().cloned();
    let (burn_ticks, fuel_speed) = fuel_stack
        .as_ref()
        .and_then(|fuel| crate::providers::cooking_fuel(fuel, state, random))
        .unwrap_or((0, 1.0));
    keys.lit_time_remaining = burn_ticks;
    keys.lit_total_time = burn_ticks;
    keys.speed_multiplier = fuel_speed;
    if keys.cooking_total_time > 0 && keys.cooking_timer < keys.cooking_total_time {
        // The timer keeps its share of the old total, applied to the new one.
        let progress_share = java_float(keys.cooking_timer) / java_float(keys.cooking_total_time);
        keys.cooking_total_time = keys.total_for(recipe_time);
        keys.cooking_timer = ceil_f32(progress_share * java_float(keys.cooking_total_time));
    }
    if burn_ticks > 0
        && let Some(fuel) = fuel_stack
    {
        consume_fuel(contents, &fuel, drops);
        return true;
    }
    false
}

/// The ticker of furnaces, smokers and blast furnaces (see the module documentation): the
/// tick on the live entry, the fuel remainders dropped, `lit` written with flags 3 when it
/// changed, then the commit of vanilla's `setChanged`, or a quiet write-through of a tick
/// that only moved timers (D23's dirty rule).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    if super::ensure(world, pos).is_none() {
        return;
    }
    let Some(mut live) = world.context().block_entities.take(pos) else {
        return;
    };
    let state = world.state(pos);
    let recipe_type = recipe_type(live.kind);
    let before = live.state.clone();
    let outcome = match &mut live.state {
        LiveState::Furnace(container, keys) => Some(tick(
            &mut container.contents,
            keys,
            recipe_type,
            state,
            &mut world.context().random,
        )),
        _ => None,
    };
    let touched = live.state != before;
    // Back in the store before the `lit` write: its comparator update reads the live entry.
    world.context().block_entities.put(pos, live);
    let Some(outcome) = outcome else {
        return;
    };
    if !outcome.drops.is_empty() {
        let context = world.context();
        let mut events = Vec::new();
        for stack in outcome.drops {
            scatter(&mut context.random, &mut events, pos, stack);
        }
        for event in events {
            context.events.push(event);
        }
    }
    if outcome.was_lit != outcome.lit && get_bool(state, LIT) != outcome.lit {
        world.set_block_default(pos, with_bool(state, LIT, outcome.lit), UpdateFlags::ALL);
    }
    let store = &mut world.context().block_entities;
    let counted = match store.get_mut(pos).and_then(Live::contents_mut) {
        Some(contents) => {
            if outcome.changed {
                contents.set_changed();
            }
            contents.is_changed()
        }
        None => false,
    };
    if counted {
        super::commit(world, pos);
    } else if touched {
        super::quiet_write_through(world, pos);
    }
}

/// `awardUsedRecipes` without the experience (D26, lead): every cooking recipe of
/// `recipes_used` (Paper skips any other) becomes known in `book`, the new ones waiting for
/// their `recipe_book_add` ([`RecipeBook::take_pending`]); the counts are not cleared (M10's
/// orbs pay them). Returns the recipes awarded, in `recipes_used` order.
pub fn award_used_recipes(recipes_used: &[String], book: &mut RecipeBook) -> Vec<RecipeIdx> {
    let manager = crate::recipe::manager();
    let mut awarded = Vec::new();
    for id in recipes_used {
        if let Some(recipe) = manager.by_id(id)
            && cooking::cooking(recipe).is_some()
        {
            book.award_crafted(manager, recipe);
            awarded.push(recipe);
        }
    }
    awarded
}

#[cfg(test)]
mod tests {
    use plank_items::ItemId;

    use super::*;
    use crate::block_entity::{ensure, with_live};
    use crate::world::events::WorldEvent;
    use crate::world::memory::MemoryWorld;
    use crate::world::updater::UpdateListener;
    use crate::world::{UPDATE_ORDER, UPDATE_SHAPE_ORDER, relative};

    fn stack(name: &str, count: i32) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).expect(name), count)
    }

    fn slot(name: &str, count: i32) -> ItemSlot {
        ItemSlot::from_stack(stack(name, count))
    }

    const F: BlockPos = BlockPos::new(2, -60, 0);
    const S: BlockPos = BlockPos::new(2, -60, 2);
    const B: BlockPos = BlockPos::new(0, -60, 2);

    /// A furnace block placed with flags 3 (its fresh block entity with Paper's fields), the
    /// chunk saved afterwards.
    fn place(world: &mut MemoryWorld, pos: BlockPos, name: &str) {
        let state = plank_data::blocks::default_state(name).unwrap();
        world.set_block_default(pos, state, UpdateFlags::ALL);
        ensure(world, pos).unwrap();
        world.mark_saved(pos.chunk());
    }

    /// Writes a slot through the furnace's kind-aware storage (`setItem`, like a command's
    /// `item replace`), committed.
    fn put(world: &mut MemoryWorld, pos: BlockPos, index: usize, item: ItemSlot) {
        with_live(world, pos, |_, live| {
            live.storage().unwrap().set(index, item);
        })
        .unwrap();
    }

    /// Fills a furnace between ticks: the input, then the fuel.
    fn fill(world: &mut MemoryWorld, pos: BlockPos, input: ItemSlot, fuel: ItemSlot) {
        put(world, pos, INPUT_SLOT, input);
        put(world, pos, FUEL_SLOT, fuel);
    }

    fn entry(world: &MemoryWorld, pos: BlockPos) -> (&ContainerContents, &FurnaceLive) {
        match world
            .context_ref()
            .block_entities
            .get(pos)
            .map(|l| &l.state)
        {
            Some(LiveState::Furnace(container, keys)) => (&container.contents, keys),
            other => panic!("not a furnace: {other:?}"),
        }
    }

    fn keys(world: &MemoryWorld, pos: BlockPos) -> FurnaceLive {
        entry(world, pos).1.clone()
    }

    fn data(world: &MemoryWorld, pos: BlockPos) -> [i32; 4] {
        entry(world, pos).1.data_slots()
    }

    fn item(world: &MemoryWorld, pos: BlockPos, index: usize) -> ItemSlot {
        entry(world, pos).0.get(index).clone()
    }

    fn keys_mut(world: &mut MemoryWorld, pos: BlockPos) -> &mut FurnaceLive {
        match world
            .context()
            .block_entities
            .get_mut(pos)
            .map(|l| &mut l.state)
        {
            Some(LiveState::Furnace(_, keys)) => keys,
            _ => panic!("not a furnace"),
        }
    }

    fn lit(world: &MemoryWorld, pos: BlockPos) -> bool {
        get_bool(world.state(pos), LIT)
    }

    fn unsaved(world: &MemoryWorld, pos: BlockPos) -> bool {
        world.chunk(pos.chunk()).unwrap().is_unsaved()
    }

    fn used(world: &MemoryWorld, pos: BlockPos) -> Vec<(String, i32)> {
        entry(world, pos).1.recipes_used.clone()
    }

    /// S2's scene, tick by tick where it matters: a furnace (iron ore ×2, coal), a smoker
    /// (beef ×2, coal) and a blast furnace (raw iron ×2, coal).
    #[test]
    #[allow(clippy::too_many_lines, reason = "one scene, step by step")]
    fn furnace_timeline_matches_s2() {
        let mut world = MemoryWorld::new();
        place(&mut world, F, "minecraft:furnace");
        place(&mut world, S, "minecraft:smoker");
        place(&mut world, B, "minecraft:blast_furnace");
        fill(
            &mut world,
            F,
            slot("minecraft:iron_ore", 2),
            slot("minecraft:coal", 1),
        );
        fill(
            &mut world,
            S,
            slot("minecraft:beef", 2),
            slot("minecraft:coal", 1),
        );
        fill(
            &mut world,
            B,
            slot("minecraft:raw_iron", 2),
            slot("minecraft:coal", 1),
        );
        // Insertion: the slot-0 rule sets 200, the fast furnaces too (their speed is still 1).
        for pos in [F, S, B] {
            assert_eq!(data(&world, pos), [0, 0, 0, 200], "{pos}");
            assert!(!lit(&world, pos));
        }
        // t = 1: ignition, the lit time not yet burnt, the timer at 1; the fast furnaces
        // rescale their total to 100 with speed 2.
        world.step(1);
        assert_eq!(data(&world, F), [1600, 1600, 1, 200]);
        for pos in [S, B] {
            assert_eq!(data(&world, pos), [800, 800, 1, 100], "{pos}");
            assert!((keys(&world, pos).speed_multiplier - 2.0).abs() < f32::EPSILON);
        }
        for pos in [F, S, B] {
            assert!(lit(&world, pos), "{pos}");
            assert!(item(&world, pos, FUEL_SLOT).is_empty(), "{pos}");
        }
        // t = 2 .. 99: lit time −1 and timer +1 per tick.
        world.step(98);
        assert_eq!(data(&world, F), [1502, 1600, 99, 200]);
        assert_eq!(data(&world, S), [702, 800, 99, 100]);
        // t = 100: the fast furnaces cook, the timer 0 in that tick.
        world.step(1);
        for (pos, input, result, recipe) in [
            (
                S,
                "minecraft:beef",
                "minecraft:cooked_beef",
                "minecraft:cooked_beef_from_smoking",
            ),
            (
                B,
                "minecraft:raw_iron",
                "minecraft:iron_ingot",
                "minecraft:iron_ingot_from_blasting_raw_iron",
            ),
        ] {
            assert_eq!(data(&world, pos), [701, 800, 0, 100], "{pos}");
            assert_eq!(item(&world, pos, INPUT_SLOT), slot(input, 1));
            assert_eq!(item(&world, pos, RESULT_SLOT), slot(result, 1));
            assert_eq!(used(&world, pos), vec![(recipe.to_owned(), 1)]);
        }
        assert_eq!(data(&world, F), [1501, 1600, 100, 200]);
        // t = 101: the timer runs again.
        world.step(1);
        assert_eq!(data(&world, S), [700, 800, 1, 100]);
        // t = 200: the furnace's first ingot; the smoker's second piece empties its input.
        world.step(99);
        assert_eq!(data(&world, F), [1401, 1600, 0, 200]);
        assert_eq!(item(&world, F, INPUT_SLOT), slot("minecraft:iron_ore", 1));
        assert_eq!(
            item(&world, F, RESULT_SLOT),
            slot("minecraft:iron_ingot", 1)
        );
        assert_eq!(
            used(&world, F),
            vec![("minecraft:iron_ingot_from_smelting_iron_ore".to_owned(), 1)]
        );
        assert!(item(&world, S, INPUT_SLOT).is_empty());
        assert_eq!(
            item(&world, S, RESULT_SLOT),
            slot("minecraft:cooked_beef", 2)
        );
        assert_eq!(
            used(&world, S),
            vec![("minecraft:cooked_beef_from_smoking".to_owned(), 2)]
        );
        // t = 201: the furnace's timer at 1 (Paper's recompute keeps 200); the empty smoker
        // stays at 0.
        world.step(1);
        assert_eq!(data(&world, F), [1400, 1600, 1, 200]);
        assert_eq!(data(&world, S), [600, 800, 0, 100]);
        // t = 400: the second ingot.
        world.step(199);
        assert!(item(&world, F, INPUT_SLOT).is_empty());
        assert_eq!(
            item(&world, F, RESULT_SLOT),
            slot("minecraft:iron_ingot", 2)
        );
        assert_eq!(
            used(&world, F),
            vec![("minecraft:iron_ingot_from_smelting_iron_ore".to_owned(), 2)]
        );
        // Burnout: a fuel of N ticks lights ticks 1 … N, `lit=false` in tick N + 1.
        world.step(400);
        assert_eq!(data(&world, S), [1, 800, 0, 100]);
        assert!(lit(&world, S));
        world.step(1);
        assert_eq!(data(&world, S), [0, 800, 0, 100]);
        assert!(!lit(&world, S) && !lit(&world, B));
        world.step(799);
        assert_eq!(data(&world, F)[0], 1);
        assert!(lit(&world, F));
        world.step(1);
        assert_eq!(data(&world, F), [0, 1600, 0, 200]);
        assert!(!lit(&world, F));
        // Then nothing moves.
        let before = keys(&world, F);
        world.step(10);
        assert_eq!(keys(&world, F), before);
    }

    /// D26, D37: burn time and speed come from the `cooking_fuel` providers evaluated with the
    /// furnace's state: the smoker burns half as long at speed 2. Not fuel: never lit.
    #[test]
    fn fuel_from_providers_furnace_smoker() {
        let mut world = MemoryWorld::new();
        for (i, (fuel, ticks)) in [
            ("minecraft:lava_bucket", 20_000),
            ("minecraft:coal_block", 16_000),
            ("minecraft:blaze_rod", 2400),
            ("minecraft:oak_planks", 300),
            ("minecraft:stick", 100),
            ("minecraft:white_carpet", 67),
        ]
        .into_iter()
        .enumerate()
        {
            let x = i32::try_from(i).unwrap() * 2;
            let furnace = BlockPos::new(x, -60, 0);
            let smoker = BlockPos::new(x, -60, 4);
            place(&mut world, furnace, "minecraft:furnace");
            place(&mut world, smoker, "minecraft:smoker");
            fill(
                &mut world,
                furnace,
                slot("minecraft:iron_ore", 1),
                slot(fuel, 1),
            );
            fill(&mut world, smoker, slot("minecraft:beef", 1), slot(fuel, 1));
            world.step(1);
            let k = keys(&world, furnace);
            assert_eq!(
                (k.lit_time_remaining, k.lit_total_time),
                (ticks, ticks),
                "{fuel}"
            );
            assert!((k.speed_multiplier - 1.0).abs() < f32::EPSILON);
            let k = keys(&world, smoker);
            // Int division: carpets 33.
            assert_eq!(
                (k.lit_time_remaining, k.lit_total_time),
                (ticks / 2, ticks / 2),
                "{fuel} in a smoker"
            );
            assert!((k.speed_multiplier - 2.0).abs() < f32::EPSILON);
        }
        // Stone is no fuel: the furnace never lights and keeps it.
        let pos = BlockPos::new(0, -60, 8);
        place(&mut world, pos, "minecraft:furnace");
        fill(
            &mut world,
            pos,
            slot("minecraft:iron_ore", 1),
            slot("minecraft:stone", 1),
        );
        world.step(5);
        assert_eq!(data(&world, pos), [0, 0, 0, 200]);
        assert_eq!(item(&world, pos, FUEL_SLOT), slot("minecraft:stone", 1));
        assert!(!lit(&world, pos));
    }

    /// D26: smokers and blast furnaces are the same code with their recipe types and the
    /// providers' speed; a running timer is rescaled at ignition, rounded up; Paper's cook
    /// speed multiplier divides the total again.
    #[test]
    fn smoker_blast_speed() {
        let mut world = MemoryWorld::new();
        // Beef: 100 ticks in the smoker with coal, 200 in the furnace; no blasting recipe, so
        // the blast furnace never lights.
        place(&mut world, F, "minecraft:furnace");
        place(&mut world, S, "minecraft:smoker");
        place(&mut world, B, "minecraft:blast_furnace");
        for pos in [F, S, B] {
            fill(
                &mut world,
                pos,
                slot("minecraft:beef", 1),
                slot("minecraft:coal", 1),
            );
        }
        world.step(100);
        assert_eq!(
            item(&world, S, RESULT_SLOT),
            slot("minecraft:cooked_beef", 1)
        );
        assert!(item(&world, F, RESULT_SLOT).is_empty());
        assert!(!lit(&world, B));
        assert_eq!(item(&world, B, FUEL_SLOT), slot("minecraft:coal", 1));
        world.step(100);
        assert_eq!(
            item(&world, F, RESULT_SLOT),
            slot("minecraft:cooked_beef", 1)
        );

        // A running timer of 33/200 at speed 1 ignites with coal in a smoker: the total
        // becomes 100, the timer ⌈0.165 × 100⌉ = 17, then +1.
        let pos = BlockPos::new(6, -60, 6);
        place(&mut world, pos, "minecraft:smoker");
        put(&mut world, pos, INPUT_SLOT, slot("minecraft:beef", 1));
        let k = keys_mut(&mut world, pos);
        k.cooking_timer = 33;
        assert_eq!(k.cooking_total_time, 200);
        put(&mut world, pos, FUEL_SLOT, slot("minecraft:coal", 1));
        world.step(1);
        assert_eq!(data(&world, pos), [800, 800, 18, 100]);

        // Paper's `Paper.CookSpeedMultiplier` 2: the furnace's total 200 → 100, recomputed at
        // timer 0.
        let pos = BlockPos::new(8, -60, 6);
        place(&mut world, pos, "minecraft:furnace");
        keys_mut(&mut world, pos).cook_speed_multiplier = 2.0;
        fill(
            &mut world,
            pos,
            slot("minecraft:iron_ore", 1),
            slot("minecraft:coal", 1),
        );
        assert_eq!(data(&world, pos)[3], 100);
        world.step(100);
        assert_eq!(
            item(&world, pos, RESULT_SLOT),
            slot("minecraft:iron_ingot", 1)
        );
        assert_eq!(keys(&world, pos).total_for(200), 100);
        // A zero total (a `setblock` without totals) is fixed at timer 0 (S2 item 10).
        let pos = BlockPos::new(10, -60, 6);
        place(&mut world, pos, "minecraft:furnace");
        with_live(&mut world, pos, |_, live| {
            let contents = live.contents_mut().unwrap();
            set_quietly(contents, INPUT_SLOT, slot("minecraft:iron_ore", 1));
            set_quietly(contents, FUEL_SLOT, slot("minecraft:coal", 1));
        });
        assert_eq!(data(&world, pos), [0, 0, 0, 0]);
        world.step(1);
        assert_eq!(data(&world, pos), [1600, 1600, 1, 200]);
        world.step(198);
        assert!(item(&world, pos, RESULT_SLOT).is_empty());
        world.step(1);
        assert_eq!(
            item(&world, pos, RESULT_SLOT),
            slot("minecraft:iron_ingot", 1)
        );
    }

    /// S2 items 6 and 7: a furnace that goes out with a running timer cools it by 2 per tick
    /// from the tick it goes out, floor 0; taking the input while lit resets the timer at once
    /// (the slot-0 rule) and a lit furnace never cools.
    #[test]
    fn cooling_by_2() {
        let mut world = MemoryWorld::new();
        // F2: iron ore and a stick (100 ticks).
        place(&mut world, F, "minecraft:furnace");
        fill(
            &mut world,
            F,
            slot("minecraft:iron_ore", 1),
            slot("minecraft:stick", 1),
        );
        world.step(100);
        assert_eq!(data(&world, F), [1, 100, 100, 200]);
        world.step(1);
        assert_eq!(data(&world, F), [0, 100, 98, 200]);
        assert!(!lit(&world, F));
        world.step(1);
        assert_eq!(data(&world, F)[2], 96);
        world.step(48);
        assert_eq!(data(&world, F)[2], 0);
        world.step(1);
        assert_eq!(data(&world, F)[2], 0);
        // An odd timer ends at 0.
        keys_mut(&mut world, F).cooking_timer = 3;
        world.step(2);
        assert_eq!(data(&world, F)[2], 0);
        // F3: iron ore ×2 and coal, the input taken at t = 25 while lit.
        place(&mut world, S, "minecraft:furnace");
        fill(
            &mut world,
            S,
            slot("minecraft:iron_ore", 2),
            slot("minecraft:coal", 1),
        );
        world.step(25);
        assert_eq!(data(&world, S), [1576, 1600, 25, 200]);
        put(&mut world, S, INPUT_SLOT, ItemSlot::Empty);
        assert_eq!(data(&world, S), [1576, 1600, 0, 200]);
        world.step(10);
        assert_eq!(data(&world, S), [1566, 1600, 0, 200]);
        assert!(lit(&world, S));
    }

    /// D26: a result that does not fit the result slot (full, or another item) stops the
    /// furnace: no ignition, no fuel used; a lit furnace resets its timer.
    #[test]
    fn full_result_stops() {
        let mut world = MemoryWorld::new();
        place(&mut world, F, "minecraft:furnace");
        put(&mut world, F, RESULT_SLOT, slot("minecraft:iron_ingot", 64));
        fill(
            &mut world,
            F,
            slot("minecraft:iron_ore", 2),
            slot("minecraft:coal", 1),
        );
        world.step(5);
        assert!(!lit(&world, F));
        assert_eq!(item(&world, F, FUEL_SLOT), slot("minecraft:coal", 1));
        assert_eq!(data(&world, F), [0, 0, 0, 200]);
        // Another item in the result slot stops it too.
        put(&mut world, F, RESULT_SLOT, slot("minecraft:gold_ingot", 1));
        world.step(5);
        assert!(!lit(&world, F));
        // Room for one: one ingot, then the lit furnace holds its timer at 0.
        put(&mut world, F, RESULT_SLOT, slot("minecraft:iron_ingot", 63));
        world.step(200);
        assert_eq!(
            item(&world, F, RESULT_SLOT),
            slot("minecraft:iron_ingot", 64)
        );
        assert_eq!(item(&world, F, INPUT_SLOT), slot("minecraft:iron_ore", 1));
        world.step(10);
        assert_eq!(data(&world, F), [1391, 1600, 0, 200]);
        assert!(lit(&world, F));
    }

    /// S2 item 9: a wet sponge turns a bucket in the fuel slot into a water bucket when it
    /// dries; without a bucket the fuel slot is left alone.
    #[test]
    fn wet_sponge_bucket() {
        let mut world = MemoryWorld::new();
        for pos in [F, S] {
            place(&mut world, pos, "minecraft:furnace");
            fill(
                &mut world,
                pos,
                slot("minecraft:wet_sponge", 1),
                slot("minecraft:coal", 1),
            );
        }
        world.step(5);
        put(&mut world, F, FUEL_SLOT, slot("minecraft:bucket", 1));
        world.step(195);
        assert_eq!(item(&world, F, RESULT_SLOT), slot("minecraft:sponge", 1));
        assert_eq!(
            item(&world, F, FUEL_SLOT),
            slot("minecraft:water_bucket", 1)
        );
        assert_eq!(used(&world, F), vec![("minecraft:sponge".to_owned(), 1)]);
        assert_eq!(item(&world, S, RESULT_SLOT), slot("minecraft:sponge", 1));
        assert!(item(&world, S, FUEL_SLOT).is_empty());
    }

    /// S2 item 8: a lava bucket burns 20000 ticks and its empty bucket replaces it at
    /// ignition; a remainder that cannot replace the fuel (some fuel left) drops at the block.
    #[test]
    fn lava_bucket_remainder() {
        let mut world = MemoryWorld::new();
        place(&mut world, F, "minecraft:furnace");
        fill(
            &mut world,
            F,
            slot("minecraft:iron_ore", 1),
            slot("minecraft:lava_bucket", 1),
        );
        world.context().events.drain();
        world.step(1);
        assert_eq!(data(&world, F), [20_000, 20_000, 1, 200]);
        assert_eq!(item(&world, F, FUEL_SLOT), slot("minecraft:bucket", 1));
        let spawned = |world: &mut MemoryWorld| -> Vec<(ItemStack, [f64; 3])> {
            world
                .context()
                .events
                .drain()
                .filter_map(|event| match event {
                    WorldEvent::SpawnItem { stack, pos, .. } => Some((stack, pos)),
                    _ => None,
                })
                .collect()
        };
        assert!(spawned(&mut world).is_empty());
        // Two lava buckets in one stack (a command can make one): one burns, its bucket is
        // dropped inside the block.
        place(&mut world, S, "minecraft:furnace");
        fill(
            &mut world,
            S,
            slot("minecraft:iron_ore", 1),
            slot("minecraft:lava_bucket", 2),
        );
        world.step(1);
        assert_eq!(item(&world, S, FUEL_SLOT), slot("minecraft:lava_bucket", 1));
        let drops = spawned(&mut world);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].0, stack("minecraft:bucket", 1));
        let [x, y, z] = drops[0].1;
        assert!((2.0..3.0).contains(&x) && (-60.0..-59.0).contains(&y) && (2.0..3.0).contains(&z));
    }

    /// S2 item 11: the `lit` change is written with flags 3: the six neighbours (W E D U N S),
    /// the comparator's analog-output update, the six shape updates (W E N S D U), then the
    /// `setChanged` comparator update; and the block goes to clients.
    #[test]
    fn lit_flags_3() {
        let mut world = MemoryWorld::new();
        place(&mut world, F, "minecraft:furnace");
        let east = BlockPos::new(3, -60, 0);
        world.put(
            BlockPos::new(3, -61, 0),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        world.put(
            east,
            plank_data::blocks::block("minecraft:comparator")
                .unwrap()
                .state_with(&[("facing", "west")])
                .unwrap(),
        );
        fill(
            &mut world,
            F,
            slot("minecraft:iron_ore", 1),
            slot("minecraft:stick", 1),
        );
        world
            .context()
            .updater
            .set_listener(UpdateListener::Collect(Vec::new()));
        let changed = world.changed().len();
        ticker(&mut world, F);
        assert!(lit(&world, F));
        // W E D U N S, the comparator, W E N S D U, the comparator.
        let expected: Vec<BlockPos> = UPDATE_ORDER
            .iter()
            .map(|&direction| relative(F, direction))
            .chain([east])
            .chain(
                UPDATE_SHAPE_ORDER
                    .iter()
                    .map(|&direction| relative(F, direction)),
            )
            .chain([east])
            .collect();
        assert_eq!(expected[1], east);
        assert_eq!(world.context().updater.take_trace(), expected);
        assert_eq!(&world.changed()[changed..], &[F]);
        // A tick that only moves timers updates nothing.
        ticker(&mut world, F);
        assert!(world.context().updater.take_trace().is_empty());
        // Burnout (tick 101) writes `lit=false` the same way.
        for _ in 0..98 {
            ticker(&mut world, F);
        }
        world.context().updater.take_trace();
        ticker(&mut world, F);
        assert!(!lit(&world, F));
        assert_eq!(world.context().updater.take_trace(), expected);
    }

    /// D23's dirty rule (S2 item 13): ticks that only move timers write them quietly (the
    /// chunk stays saved, the saved values go stale); ignition, a result and burnout call
    /// `setChanged` (the chunk becomes unsaved and the NBT is current).
    #[test]
    fn set_changed_only_on_events() {
        let mut world = MemoryWorld::new();
        place(&mut world, F, "minecraft:furnace");
        fill(
            &mut world,
            F,
            slot("minecraft:iron_ore", 1),
            slot("minecraft:coal", 1),
        );
        world.mark_saved(F.chunk());
        let saved_timer = |world: &MemoryWorld| {
            world
                .block_entity(F)
                .unwrap()
                .nbt
                .get(COOKING_TIMER)
                .cloned()
        };
        // Ignition: fuel consumed and `lit` changed.
        world.step(1);
        assert!(unsaved(&world, F));
        assert_eq!(saved_timer(&world), Some(Tag::Int(1)));
        world.mark_saved(F.chunk());
        let generation = world.context_ref().block_entities.generation(F);
        // Timers only: quiet, the live entry kept.
        world.step(24);
        assert!(!unsaved(&world, F));
        assert_eq!(saved_timer(&world), Some(Tag::Int(25)));
        assert_eq!(world.context_ref().block_entities.generation(F), generation);
        // The result.
        world.step(175);
        assert!(unsaved(&world, F));
        assert_eq!(
            item(&world, F, RESULT_SLOT),
            slot("minecraft:iron_ingot", 1)
        );
        world.mark_saved(F.chunk());
        // Lit with an empty input: quiet again until burnout (t = 1601).
        world.step(1400);
        assert!(!unsaved(&world, F));
        assert!(lit(&world, F));
        world.step(1);
        assert!(!lit(&world, F));
        assert!(unsaved(&world, F));
        // An unlit, empty furnace changes nothing at all.
        world.mark_saved(F.chunk());
        let before = world.block_entity(F).unwrap().nbt.clone();
        world.step(5);
        assert!(!unsaved(&world, F));
        assert_eq!(world.block_entity(F).unwrap().nbt, before);
    }

    /// The slot-0 rule: writing the same item with the same components over the input
    /// keeps the running timer and total; any other input resets the timer and recomputes
    /// the total from the new input; writes to other slots never touch the timers.
    #[test]
    fn set_keeps_or_resets_the_input_timers() {
        let mut world = MemoryWorld::new();
        place(&mut world, F, "minecraft:furnace");
        put(&mut world, F, INPUT_SLOT, slot("minecraft:iron_ore", 1));
        keys_mut(&mut world, F).cooking_timer = 50;
        // Same item and components, a different count: kept.
        put(&mut world, F, INPUT_SLOT, slot("minecraft:iron_ore", 2));
        assert_eq!(data(&world, F), [0, 0, 50, 200]);
        // A fuel-slot write leaves the timers alone.
        put(&mut world, F, FUEL_SLOT, slot("minecraft:coal", 1));
        assert_eq!(data(&world, F), [0, 0, 50, 200]);
        // A different input resets the timer and recomputes the total (200: no recipe).
        put(&mut world, F, INPUT_SLOT, slot("minecraft:stone", 1));
        assert_eq!(data(&world, F), [0, 0, 0, 200]);
        // Emptying the input is a change too.
        keys_mut(&mut world, F).cooking_timer = 40;
        put(&mut world, F, INPUT_SLOT, ItemSlot::Empty);
        assert_eq!(data(&world, F), [0, 0, 0, 200]);
    }

    /// D26 (lead): the result slot's awards make every cooking recipe of `RecipesUsed` known
    /// (Paper skips any other id) and leave the counts alone.
    #[test]
    fn awards_keep_recipes_used() {
        let manager = crate::recipe::manager();
        let mut book = RecipeBook::new(manager);
        let used = vec![
            "minecraft:iron_ingot_from_smelting_iron_ore".to_owned(),
            "minecraft:stick".to_owned(),
            "minecraft:no_such_recipe".to_owned(),
        ];
        let iron = manager
            .by_id("minecraft:iron_ingot_from_smelting_iron_ore")
            .unwrap();
        assert_eq!(award_used_recipes(&used, &mut book), vec![iron]);
        assert!(book.contains(iron));
        assert_eq!(book.take_pending(), vec![iron]);
        // Known now: awarded again, nothing new to announce.
        assert_eq!(award_used_recipes(&used, &mut book), vec![iron]);
        assert!(book.take_pending().is_empty());
        let mut keys = FurnaceLive::default();
        keys.count_recipe("minecraft:iron_ingot_from_smelting_iron_ore");
        keys.count_recipe("minecraft:iron_ingot_from_smelting_iron_ore");
        assert_eq!(keys.used_ids(), used[..1].to_vec());
        assert_eq!(keys.recipes_used[0].1, 2);
    }
}
