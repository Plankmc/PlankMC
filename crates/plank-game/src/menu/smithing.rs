//! The smithing table menu (`SmithingMenu`, menu type `minecraft:smithing`).
//!
//! | Menu slot | Content |
//! |---|---|
//! | 0 | template (local 0) |
//! | 1 | base (local 1) |
//! | 2 | addition (local 2) |
//! | 3 | result (local 3) |
//! | 4 .. 31 | main inventory (9-35) |
//! | 31 .. 40 | hotbar (0-8) |
//!
//! Each input slot accepts the items of its `smithing_*` recipe property set. The result is the
//! first smithing recipe (registry order) that matches the three inputs: a transform recipe
//! gives its result item with the base's components; a trim recipe copies the base with the
//! addition's trim material and the recipe's pattern (nothing when the base already has that
//! exact trim or the addition provides no material). Taking the result removes one item from
//! each input and plays level event 1044. A data slot tells whether the three inputs are
//! filled but nothing came out (the client's red cross).

use plank_items::components::deep::ArmorTrim;
use plank_items::registry::{Holder, Ref, TrimPatterns};
use plank_items::{ComponentType, ComponentValue, ItemSlot, ItemStack};
use std::sync::Arc;

use super::chest::menu_type_id;
use super::slot::{Slot, SlotKind, Source, WsRule};
use super::workstation::{
    WorkContext, WorkEffect, clear_container, combiner_quick_move, local_stack, set_local,
};
use super::{Access, Menu, MenuCore, MenuLogic, MenuOutput, PlayerState};
use crate::recipe::{RecipeIdx, RecipeKind, manager, matching};

/// The template slot.
pub const SLOT_TEMPLATE: usize = 0;
/// The base slot.
pub const SLOT_BASE: usize = 1;
/// The addition slot.
pub const SLOT_ADDITION: usize = 2;
/// The result slot.
pub const SLOT_RESULT: usize = 3;
/// The menu's slot count.
pub const SLOT_COUNT: usize = 40;

/// The `minecraft:smithing` menu id.
pub fn smithing_menu_type() -> Option<i32> {
    menu_type_id("minecraft:smithing")
}

fn property_key(rule: WsRule) -> &'static str {
    match rule {
        WsRule::SmithTemplate => "minecraft:smithing_template",
        WsRule::SmithBase => "minecraft:smithing_base",
        _ => "minecraft:smithing_addition",
    }
}

/// `Slot.mayPlace` of the smithing table's inputs: the item is in the recipe property set.
pub fn may_place(rule: WsRule, stack: &ItemStack) -> bool {
    !stack.is_empty()
        && manager()
            .property_sets()
            .iter()
            .any(|set| set.key == property_key(rule) && set.items.contains(&stack.item()))
}

/// `Ingredient.testOptionalIngredient`: an absent ingredient wants an empty stack.
fn test_optional(ingredient: Option<&crate::recipe::Ingredient>, stack: &ItemStack) -> bool {
    match ingredient {
        Some(ingredient) => !stack.is_empty() && ingredient.test(stack.item()),
        None => stack.is_empty(),
    }
}

/// `SmithingTrimRecipe.applyTrim`.
fn apply_trim(base: &ItemStack, addition: &ItemStack, pattern: &str) -> ItemStack {
    let Some(ComponentValue::TrimMaterial(material)) =
        addition.get(ComponentType::PROVIDES_TRIM_MATERIAL)
    else {
        return ItemStack::EMPTY;
    };
    let Some(pattern) = Ref::<TrimPatterns>::from_name(pattern) else {
        return ItemStack::EMPTY;
    };
    let trim = ArmorTrim {
        material: (**material).clone(),
        pattern: Holder::Reference(pattern),
    };
    if let Some(ComponentValue::Trim(existing)) = base.get(ComponentType::TRIM)
        && **existing == trim
    {
        return ItemStack::EMPTY;
    }
    let mut trimmed = base.copy_with_count(1);
    trimmed.set(ComponentType::TRIM, ComponentValue::Trim(Arc::new(trim)));
    trimmed
}

/// `getRecipeFor(SMITHING, input)` then `assemble`: the result of the three inputs.
pub fn compute_result(template: &ItemStack, base: &ItemStack, addition: &ItemStack) -> ItemStack {
    matching_recipe(template, base, addition).map_or(ItemStack::EMPTY, |(_, result)| result)
}

/// The recipe [`compute_result`] uses, with its result.
fn matching_recipe(
    template: &ItemStack,
    base: &ItemStack,
    addition: &ItemStack,
) -> Option<(RecipeIdx, ItemStack)> {
    let recipes = manager();
    for (index, recipe) in recipes.recipes().iter().enumerate() {
        let index = RecipeIdx::try_from(index).ok()?;
        match &recipe.kind {
            RecipeKind::SmithingTransform {
                template: t,
                base: b,
                addition: a,
                result,
            } => {
                if test_optional(t.as_ref(), template)
                    && test_optional(Some(b), base)
                    && test_optional(a.as_ref(), addition)
                {
                    let result = matching::create_with_original_components(result, base, 0);
                    return Some((index, result));
                }
            }
            RecipeKind::SmithingTrim {
                template: t,
                base: b,
                addition: a,
                pattern,
            } if test_optional(Some(t), template)
                && test_optional(Some(b), base)
                && test_optional(Some(a), addition) =>
            {
                return Some((index, apply_trim(base, addition, pattern)));
            }
            _ => {}
        }
    }
    None
}

/// The smithing table's rules.
#[derive(Debug)]
pub struct SmithingMenu {
    ctx: WorkContext,
    has_recipe_error: bool,
    /// A result was taken since the last click read it (for Paper's full send).
    result_taken: std::cell::Cell<bool>,
}

impl SmithingMenu {
    /// A smithing menu's rules.
    pub const fn new(ctx: WorkContext) -> Self {
        Self {
            ctx,
            has_recipe_error: false,
            result_taken: std::cell::Cell::new(false),
        }
    }

    fn create_result(access: &mut Access<'_>) {
        let result = compute_result(
            &local_stack(access, SLOT_TEMPLATE),
            &local_stack(access, SLOT_BASE),
            &local_stack(access, SLOT_ADDITION),
        );
        set_local(access, SLOT_RESULT, result);
    }

    fn shrink(access: &mut Access<'_>, slot: usize) {
        let mut stack = local_stack(access, slot);
        if !stack.is_empty() {
            stack.shrink(1);
            set_local(access, slot, stack);
        }
    }
}

impl MenuLogic for SmithingMenu {
    fn menu_type(&self) -> Option<i32> {
        smithing_menu_type()
    }

    fn quick_move_stack(
        &mut self,
        core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        index: usize,
        out: &mut MenuOutput,
    ) -> ItemStack {
        let free = [
            (SLOT_TEMPLATE, WsRule::SmithTemplate),
            (SLOT_BASE, WsRule::SmithBase),
            (SLOT_ADDITION, WsRule::SmithAddition),
        ]
        .map(|(slot, rule)| (rule, local_stack(access, slot).is_empty()));
        combiner_quick_move(
            self,
            core,
            access,
            player,
            index,
            SLOT_RESULT,
            &|stack| {
                free.iter()
                    .any(|&(rule, empty)| empty && may_place(rule, stack))
            },
            out,
        )
    }

    fn can_take_item_for_pick_all(&self, _core: &MenuCore, slot: usize) -> bool {
        slot != SLOT_RESULT
    }

    fn on_take(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        index: usize,
        taken: &ItemStack,
        _out: &mut MenuOutput,
    ) {
        if index != SLOT_RESULT {
            return;
        }
        self.result_taken.set(true);
        // `carried.onCraftedBy(player, carried.getCount())` for the stack handed to `onTake`.
        if !taken.is_empty() {
            self.ctx.note_result(taken.clone());
        }
        let inputs =
            [SLOT_TEMPLATE, SLOT_BASE, SLOT_ADDITION].map(|slot| local_stack(access, slot));
        if let Some((recipe, _)) = matching_recipe(&inputs[0], &inputs[1], &inputs[2]) {
            self.ctx.note_used_recipe(recipe, inputs.to_vec());
        }
        Self::shrink(access, SLOT_TEMPLATE);
        Self::shrink(access, SLOT_BASE);
        Self::shrink(access, SLOT_ADDITION);
        self.ctx.push(WorkEffect::LevelEvent(1044));
        Self::create_result(access);
        self.update_error(access);
    }

    fn slots_changed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        _out: &mut MenuOutput,
    ) {
        Self::create_result(access);
        self.update_error(access);
    }

    fn removed(
        &mut self,
        _core: &mut MenuCore,
        access: &mut Access<'_>,
        player: &PlayerState,
        out: &mut MenuOutput,
    ) {
        set_local(access, SLOT_RESULT, ItemStack::EMPTY);
        clear_container(access, player, out, 3);
    }

    fn data_slots(&self) -> Vec<i32> {
        vec![i32::from(self.has_recipe_error)]
    }

    /// Paper's full send after a click on the result slot while a result exists
    /// (`SmithItemEvent`): the result was there before the click (taken, or still there).
    fn full_send_after_click(&self, access: &Access<'_>, slot: i32) -> bool {
        let before = self.result_taken.take();
        usize::try_from(slot).is_ok_and(|s| s == SLOT_RESULT)
            && (before || !local_stack(access, SLOT_RESULT).is_empty())
    }
}

impl SmithingMenu {
    /// `hasRecipeError`: the three inputs are filled and the result is empty.
    fn update_error(&mut self, access: &Access<'_>) {
        self.has_recipe_error = !local_stack(access, SLOT_TEMPLATE).is_empty()
            && !local_stack(access, SLOT_BASE).is_empty()
            && !local_stack(access, SLOT_ADDITION).is_empty()
            && local_stack(access, SLOT_RESULT).is_empty();
    }
}

/// `SmithingMenu` with window id `container_id`.
pub fn new_menu(container_id: i32, ctx: WorkContext) -> Menu {
    let mut slots = Vec::with_capacity(SLOT_COUNT);
    slots.push(Slot::new(
        Source::Local,
        SLOT_TEMPLATE,
        SlotKind::Ws(WsRule::SmithTemplate),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_BASE,
        SlotKind::Ws(WsRule::SmithBase),
    ));
    slots.push(Slot::new(
        Source::Local,
        SLOT_ADDITION,
        SlotKind::Ws(WsRule::SmithAddition),
    ));
    slots.push(Slot::new(Source::Local, SLOT_RESULT, SlotKind::Result));
    for i in 9..36 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    for i in 0..9 {
        slots.push(Slot::new(Source::Inventory, i, SlotKind::Plain));
    }
    Menu::new(
        MenuCore::new(container_id, slots),
        vec![ItemSlot::Empty; 4],
        Box::new(SmithingMenu::new(ctx)),
    )
}

#[cfg(test)]
mod tests;
