//! Crafting recipe matching, assembly and remaining items (RC §2.2–2.5).

use plank_items::components::scalar::DyeColor;
use plank_items::{
    ComponentPatch, ComponentType, ComponentValue, ItemId, ItemStack, ItemStackTemplate,
};

use super::ingredient::Ingredient;
use super::input::CraftingInput;
use super::model::{Recipe, RecipeKind, Shaped, TransmuteResult};
use super::special;
use super::stacked::StackedContents;

/// `DyeColor.getTextureDiffuseColor` (RGB), by dye ordinal.
const TEXTURE_DIFFUSE: [i32; 16] = [
    0xF9_FFFE, 0xF9_801D, 0xC7_4EBD, 0x3A_B3DA, 0xFE_D83D, 0x80_C71F, 0xF3_8BAA, 0x47_4F52,
    0x9D_9D97, 0x16_9C9C, 0x89_32B8, 0x3C_44AA, 0x83_5432, 0x5E_7C16, 0xB0_2E26, 0x1D_1D21,
];

/// `DyeColor.getFireworkColor` (RGB), by dye ordinal.
const FIREWORK: [i32; 16] = [
    15_790_320, 15_435_844, 12_801_229, 6_719_955, 14_602_026, 4_312_372, 14_188_952, 4_408_131,
    11_250_603, 2_651_799, 8_073_150, 2_437_522, 5_320_730, 3_887_386, 11_743_532, 1_973_019,
];

/// The `dye` component of a stack, white when absent (`getOrDefault(DYE, WHITE)`).
pub fn dye_color(stack: &ItemStack) -> DyeColor {
    match stack.get(ComponentType::DYE) {
        Some(ComponentValue::Enum(index)) => {
            DyeColor::from_index(usize::from(*index)).unwrap_or(DyeColor::White)
        }
        _ => DyeColor::White,
    }
}

/// A dye's firework colour.
pub fn firework_color(color: DyeColor) -> i32 {
    FIREWORK[color as usize]
}

/// `DyedItemColor.applyDyes`: the average of the current colour and the dyes, scaled back to
/// the average brightness.
pub fn apply_dyes(current: Option<i32>, dyes: &[DyeColor]) -> i32 {
    let channels = |rgb: i32| [(rgb >> 16) & 0xFF, (rgb >> 8) & 0xFF, rgb & 0xFF];
    let colors = current
        .into_iter()
        .chain(dyes.iter().map(|d| TEXTURE_DIFFUSE[*d as usize]));
    let (mut total, mut intensity, mut n) = ([0i32; 3], 0i32, 0i32);
    for rgb in colors {
        let c = channels(rgb);
        intensity += c[0].max(c[1]).max(c[2]);
        for i in 0..3 {
            total[i] += c[i];
        }
        n += 1;
    }
    if n == 0 {
        return 0;
    }
    let mut avg = total.map(|t| t / n);
    #[allow(clippy::cast_precision_loss)]
    let average_intensity = intensity as f32 / n as f32;
    #[allow(clippy::cast_precision_loss)]
    let result_intensity = avg[0].max(avg[1]).max(avg[2]) as f32;
    for c in &mut avg {
        #[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
        {
            *c = (*c as f32 * average_intensity / result_intensity) as i32;
        }
    }
    (avg[0] << 16) | (avg[1] << 8) | avg[2]
}

/// Applies a patch's entries over a stack.
fn apply_patch(stack: &mut ItemStack, patch: &ComponentPatch) {
    for (ty, value) in patch.entries() {
        match value {
            Some(value) => stack.set(ty, value.clone()),
            None => stack.remove(ty),
        }
    }
}

/// `ItemStackTemplate.create` with vanilla's strict validation (an invalid stack is empty).
pub fn create(template: &ItemStackTemplate) -> ItemStack {
    validated(template.create())
}

fn validated(stack: ItemStack) -> ItemStack {
    if stack.validate_strict().is_ok() {
        stack
    } else {
        ItemStack::EMPTY
    }
}

/// `TransmuteRecipe.createWithOriginalComponents(target, input, extra)`: the template's item
/// with the input's component patch, then the template's components over it.
pub fn create_with_original_components(
    template: &ItemStackTemplate,
    input: &ItemStack,
    extra_count: i32,
) -> ItemStack {
    let mut stack = ItemStack::new(
        template.item,
        template.count + extra_count,
        input.patch().clone(),
    );
    apply_patch(&mut stack, &template.patch);
    validated(stack)
}

/// The crafting remainder of an item (`Item.getCraftingRemainder`, from the probe's table).
pub fn crafting_remainder(item: ItemId) -> Option<ItemStack> {
    plank_data::items::item(item.raw())
        .and_then(|info| info.crafting_remainder)
        .and_then(|id| ItemId::from_raw(u32::from(id)))
        .map(|id| ItemStack::of(id, 1))
}

/// `CraftingRecipe.defaultCraftingReminder`.
pub fn default_remaining(input: &CraftingInput) -> Vec<ItemStack> {
    input
        .items
        .iter()
        .map(|s| {
            if s.is_empty() {
                ItemStack::EMPTY
            } else {
                crafting_remainder(s.item()).unwrap_or(ItemStack::EMPTY)
            }
        })
        .collect()
}

fn shaped_matches(shaped: &Shaped, input: &CraftingInput) -> bool {
    if input.ingredient_count != shaped.ingredient_count
        || input.width != shaped.width
        || input.height != shaped.height
    {
        return false;
    }
    let test = |flip: bool| {
        (0..shaped.height).all(|y| {
            (0..shaped.width).all(|x| {
                let cell = if flip {
                    &shaped.cells[shaped.width - x - 1 + y * shaped.width]
                } else {
                    &shaped.cells[x + y * shaped.width]
                };
                let stack = &input.items[x + y * input.width];
                match cell {
                    Some(ingredient) => ingredient.test(stack.item()),
                    None => stack.is_empty(),
                }
            })
        })
    };
    (!shaped.symmetric && test(true)) || test(false)
}

/// Shapeless matching: the same number of stacks and an assignment of one stack per
/// ingredient (every stack counts once).
fn shapeless_matches(ingredients: &[Ingredient], input: &CraftingInput) -> bool {
    if input.ingredient_count != ingredients.len() {
        return false;
    }
    if input.items.len() == 1 && ingredients.len() == 1 {
        return ingredients[0].test(input.items[0].item());
    }
    let mut stacked = StackedContents::new();
    for stack in input.stacks() {
        stacked.account(stack.item(), 1);
    }
    let refs: Vec<&Ingredient> = ingredients.iter().collect();
    stacked.try_pick(&refs, 1).is_some()
}

fn transmute_matches(
    input_ingredient: &Ingredient,
    material: &Ingredient,
    (min, max): (usize, usize),
    result: &TransmuteResult,
    add_material_count: bool,
    input: &CraftingInput,
) -> bool {
    if input.ingredient_count < min + 1 || input.ingredient_count > max + 1 {
        return false;
    }
    let mut found = None;
    let mut materials = 0;
    for stack in input.stacks() {
        if input_ingredient.test(stack.item()) {
            if found.is_some() {
                return false;
            }
            found = Some(stack);
        } else {
            if !material.test(stack.item()) {
                return false;
            }
            materials += 1;
            if materials > max {
                return false;
            }
        }
    }
    let Some(found) = found else {
        return false;
    };
    if !(min..=max).contains(&materials) {
        return false;
    }
    let size = transmute_size(result, add_material_count, materials);
    if size != 1 {
        return true;
    }
    let out =
        create_with_original_components(&result.resolve(found.item(), result.count), found, 0);
    !out.is_empty() && !out.is_same_item_same_components(found)
}

fn transmute_size(result: &TransmuteResult, add_material_count: bool, materials: usize) -> i32 {
    let materials = i32::try_from(materials).unwrap_or(0);
    if add_material_count {
        materials + result.count
    } else {
        result.count
    }
}

/// `Recipe.matches` for a crafting recipe (other types never match a crafting grid).
pub fn matches(recipe: &Recipe, input: &CraftingInput) -> bool {
    if input.is_empty() {
        return false;
    }
    match &recipe.kind {
        RecipeKind::Shaped(shaped) => shaped_matches(shaped, input),
        RecipeKind::Shapeless { ingredients, .. } => shapeless_matches(ingredients, input),
        RecipeKind::Transmute {
            input: ingredient,
            material,
            min,
            max,
            result,
            add_material_count,
        } => transmute_matches(
            ingredient,
            material,
            (*min, *max),
            result,
            *add_material_count,
            input,
        ),
        RecipeKind::Dye { target, dye, .. } => {
            if input.ingredient_count < 2 {
                return false;
            }
            let (mut has_target, mut has_dyes) = (false, false);
            for stack in input.stacks() {
                if target.test(stack.item()) {
                    if has_target {
                        return false;
                    }
                    has_target = true;
                } else {
                    if !dye.test(stack.item()) || !stack.has(ComponentType::DYE) {
                        return false;
                    }
                    has_dyes = true;
                }
            }
            has_target && has_dyes
        }
        RecipeKind::Imbue {
            source, material, ..
        } => {
            input.width == 3
                && input.height == 3
                && input.ingredient_count == 9
                && input.items.iter().enumerate().all(|(i, stack)| {
                    let ingredient = if i == 4 { source } else { material };
                    !stack.is_empty() && ingredient.test(stack.item())
                })
        }
        RecipeKind::Special(special) => special::matches(special, input),
        _ => false,
    }
}

/// `Recipe.assemble` for a matching crafting recipe.
pub fn assemble(recipe: &Recipe, input: &CraftingInput) -> ItemStack {
    match &recipe.kind {
        RecipeKind::Shaped(Shaped { result, .. }) | RecipeKind::Shapeless { result, .. } => {
            create(result)
        }
        RecipeKind::Transmute {
            input: ingredient,
            material,
            result,
            add_material_count,
            ..
        } => {
            let mut found = None;
            let mut materials = 0;
            for stack in input.stacks() {
                if ingredient.test(stack.item()) {
                    found = Some(stack);
                    if !*add_material_count {
                        break;
                    }
                } else if material.test(stack.item()) {
                    materials += 1;
                }
            }
            let Some(found) = found else {
                return ItemStack::EMPTY;
            };
            let extra = if *add_material_count { materials } else { 0 };
            create_with_original_components(
                &result.resolve(found.item(), result.count),
                found,
                extra,
            )
        }
        RecipeKind::Dye {
            target,
            dye,
            result,
        } => {
            let mut dyes = Vec::new();
            let mut found: Option<&ItemStack> = None;
            for stack in input.stacks() {
                if target.test(stack.item()) {
                    if found.is_some() {
                        return ItemStack::EMPTY;
                    }
                    found = Some(stack);
                } else if dye.test(stack.item()) {
                    dyes.push(dye_color(stack));
                } else {
                    return ItemStack::EMPTY;
                }
            }
            let Some(found) = found.filter(|_| !dyes.is_empty()) else {
                return ItemStack::EMPTY;
            };
            let current = found
                .get(ComponentType::DYED_COLOR)
                .and_then(ComponentValue::as_int);
            let mut out = create_with_original_components(result, found, 0);
            out.set(
                ComponentType::DYED_COLOR,
                ComponentValue::Int(apply_dyes(current, &dyes)),
            );
            out
        }
        RecipeKind::Imbue { result, .. } => {
            let mut out = create(result);
            match input
                .get(1, 1)
                .and_then(|s| s.get(ComponentType::POTION_CONTENTS))
            {
                Some(value) => out.set(ComponentType::POTION_CONTENTS, value.clone()),
                None => out.remove(ComponentType::POTION_CONTENTS),
            }
            out
        }
        RecipeKind::Special(special) => special::assemble(special, input),
        _ => ItemStack::EMPTY,
    }
}

/// `Recipe.getRemainingItems` for a crafting recipe.
pub fn remaining(recipe: &Recipe, input: &CraftingInput) -> Vec<ItemStack> {
    if let RecipeKind::Special(special) = &recipe.kind
        && let Some(remaining) = special::remaining(special, input)
    {
        return remaining;
    }
    default_remaining(input)
}
