//! The special crafting recipes (`CustomRecipe`, RC §2.5): matching, assembly and the custom
//! remaining items of book cloning and banner duplication.
//!
//! Map extending matches the shaped pattern (paper around the map, the map in the centre)
//! when the caller supplies the filled map's scale from the level's map data
//! ([`CraftingInput::map_scale`]); without it (unknown map data) it never matches.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use plank_data::tags::{Tag, registry_tag};
use plank_items::components::firework::{FireworkExplosion, FireworkShape, Fireworks};
use plank_items::components::records::{Enchantments, PotDecorations};
use plank_items::components::scalar::DyeColor;
use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack, ItemStackTemplate};

use super::input::CraftingInput;
use super::matching::{create_with_original_components, dye_color, firework_color};
use super::model::Special;

/// `BannerItem.getColor`: the colour of a banner item (`minecraft:<color>_banner`).
pub fn banner_color(item: ItemId) -> Option<DyeColor> {
    let name = item.name().strip_prefix("minecraft:")?;
    let color = name.strip_suffix("_banner")?;
    DyeColor::ALL.iter().copied().find(|c| c.name() == color)
}

/// The number of banner pattern layers of a stack.
fn pattern_count(stack: &ItemStack) -> usize {
    match stack.get(ComponentType::BANNER_PATTERNS) {
        Some(ComponentValue::BannerPatterns(layers)) => layers.len(),
        _ => 0,
    }
}

/// The `written_book_content` generation, if the stack has the component.
fn book_generation(stack: &ItemStack) -> Option<i32> {
    match stack.get(ComponentType::WRITTEN_BOOK_CONTENT) {
        Some(ComponentValue::WrittenBook(content)) => Some(content.generation),
        _ => None,
    }
}

/// Whether a stack carries the `dye` component.
fn carries_dye(stack: &ItemStack) -> bool {
    stack.has(ComponentType::DYE)
}

/// `matches` of a special recipe.
#[allow(clippy::too_many_lines)] // one arm per special recipe
pub fn matches(special: &Special, input: &CraftingInput) -> bool {
    match special {
        Special::RepairItem => repair_pair(input).is_some(),
        Special::BookCloning {
            source,
            material,
            generations,
            ..
        } => {
            if input.ingredient_count < 2 {
                return false;
            }
            let (mut has_source, mut has_material) = (false, false);
            for stack in input.stacks() {
                if source.test(stack.item()) {
                    let Some(generation) = book_generation(stack) else {
                        return false;
                    };
                    if generation < generations.0 || generation > generations.1 || has_source {
                        return false;
                    }
                    has_source = true;
                } else if material.test(stack.item()) {
                    has_material = true;
                } else {
                    return false;
                }
            }
            has_source && has_material
        }
        Special::MapExtending { map, material, .. } => {
            if input.width != 3 || input.height != 3 || input.ingredient_count != 9 {
                return false;
            }
            // The pattern (`###`, `#x#`, `###`): the filled map is the centre slot and every
            // surrounding slot is the material; a map anywhere else matches nothing.
            let Some(center) = input.get(1, 1) else {
                return false;
            };
            if !map.test(center.item()) || !center.has(ComponentType::MAP_ID) {
                return false;
            }
            for (index, stack) in input.items.iter().enumerate() {
                if index != 4 && !material.test(stack.item()) {
                    return false;
                }
            }
            // The level's map data must exist and be below the largest scale.
            input.map_scale.is_some_and(|scale| scale < 4)
        }
        Special::FireworkRocket {
            shell, fuel, star, ..
        } => {
            if input.ingredient_count < 2 {
                return false;
            }
            let (mut has_shell, mut fuel_count) = (false, 0);
            for stack in input.stacks() {
                if shell.test(stack.item()) {
                    if has_shell {
                        return false;
                    }
                    has_shell = true;
                } else if fuel.test(stack.item()) {
                    fuel_count += 1;
                    if fuel_count > 3 {
                        return false;
                    }
                } else if !star.test(stack.item()) {
                    return false;
                }
            }
            has_shell && fuel_count >= 1
        }
        Special::FireworkStar {
            shapes,
            trail,
            twinkle,
            fuel,
            dye,
            ..
        } => {
            if input.ingredient_count < 2 {
                return false;
            }
            let (mut has_fuel, mut has_dye, mut has_shape, mut has_trail, mut has_twinkle) =
                (false, false, false, false, false);
            for stack in input.stacks() {
                let item = stack.item();
                if twinkle.test(item) {
                    if has_twinkle {
                        return false;
                    }
                    has_twinkle = true;
                } else if trail.test(item) {
                    if has_trail {
                        return false;
                    }
                    has_trail = true;
                } else if fuel.test(item) {
                    if has_fuel {
                        return false;
                    }
                    has_fuel = true;
                } else if dye.test(item) && carries_dye(stack) {
                    has_dye = true;
                } else {
                    if !shapes.iter().any(|(_, i)| i.test(item)) || has_shape {
                        return false;
                    }
                    has_shape = true;
                }
            }
            has_fuel && has_dye
        }
        Special::FireworkStarFade { target, dye, .. } => {
            if input.ingredient_count < 2 {
                return false;
            }
            let (mut has_dye, mut has_target) = (false, false);
            for stack in input.stacks() {
                if dye.test(stack.item()) && carries_dye(stack) {
                    has_dye = true;
                } else {
                    if !target.test(stack.item()) || has_target {
                        return false;
                    }
                    has_target = true;
                }
            }
            has_target && has_dye
        }
        Special::BannerDuplicate { banner, .. } => {
            if input.ingredient_count != 2 {
                return false;
            }
            let mut color = None;
            let (mut has_source, mut has_target) = (false, false);
            for stack in input.stacks() {
                let Some(stack_color) =
                    banner_color(stack.item()).filter(|_| banner.test(stack.item()))
                else {
                    return false;
                };
                match color {
                    None => color = Some(stack_color),
                    Some(c) if c != stack_color => return false,
                    Some(_) => {}
                }
                let layers = pattern_count(stack);
                if layers > 6 {
                    return false;
                }
                if layers > 0 {
                    if has_source {
                        return false;
                    }
                    has_source = true;
                } else {
                    if has_target {
                        return false;
                    }
                    has_target = true;
                }
            }
            has_source && has_target
        }
        Special::ShieldDecoration { banner, target, .. } => {
            if input.ingredient_count != 2 {
                return false;
            }
            let (mut has_target, mut has_banner) = (false, false);
            for stack in input.stacks() {
                if banner.test(stack.item()) && banner_color(stack.item()).is_some() {
                    if has_banner {
                        return false;
                    }
                    has_banner = true;
                } else {
                    if !target.test(stack.item()) || has_target || pattern_count(stack) > 0 {
                        return false;
                    }
                    has_target = true;
                }
            }
            has_target && has_banner
        }
        Special::DecoratedPot { sides, .. } => {
            input.width == 3
                && input.height == 3
                && input.ingredient_count == 4
                && pot_cells(input)
                    .iter()
                    .zip(sides)
                    .all(|(stack, side)| stack.is_some_and(|s| side.test(s.item())))
        }
    }
}

/// Back (1, 0), left (0, 1), right (2, 1), front (1, 2).
fn pot_cells(input: &CraftingInput) -> [Option<&ItemStack>; 4] {
    [
        input.get(1, 0),
        input.get(0, 1),
        input.get(2, 1),
        input.get(1, 2),
    ]
}

/// The two stacks of a repair (`getItemsToCombine`).
fn repair_pair(input: &CraftingInput) -> Option<(&ItemStack, &ItemStack)> {
    if input.ingredient_count != 2 {
        return None;
    }
    let mut stacks = input.stacks();
    let (first, second) = (stacks.next()?, stacks.next()?);
    let combinable = |s: &ItemStack| {
        s.count() == 1 && s.has(ComponentType::MAX_DAMAGE) && s.has(ComponentType::DAMAGE)
    };
    (second.item() == first.item() && combinable(first) && combinable(second))
        .then_some((first, second))
}

fn curse_tag() -> Option<&'static Tag> {
    static TAG: OnceLock<Option<&'static Tag>> = OnceLock::new();
    *TAG.get_or_init(|| registry_tag("minecraft:enchantment", "minecraft:curse"))
}

/// `EnchantmentHelper.getEnchantmentsForCrafting`: stored enchantments of enchanted books,
/// else the enchantments.
fn crafting_enchantments(stack: &ItemStack) -> Option<Arc<Enchantments>> {
    let ty = if stack.item().name() == "minecraft:enchanted_book" {
        ComponentType::STORED_ENCHANTMENTS
    } else {
        ComponentType::ENCHANTMENTS
    };
    match stack.get(ty) {
        Some(ComponentValue::Enchantments(e)) => Some(Arc::clone(e)),
        _ => None,
    }
}

/// `assemble` of a special recipe.
#[allow(clippy::too_many_lines)] // one arm per special recipe
pub fn assemble(special: &Special, input: &CraftingInput) -> ItemStack {
    match special {
        Special::RepairItem => {
            let Some((first, second)) = repair_pair(input) else {
                return ItemStack::EMPTY;
            };
            let max = |s: &ItemStack| s.max_damage().unwrap_or(0);
            let durability = max(first).max(max(second));
            let remaining = (max(first) - first.damage())
                + (max(second) - second.damage())
                + durability * 5 / 100;
            let mut result = ItemStack::of(first.item(), 1);
            result.set(ComponentType::MAX_DAMAGE, ComponentValue::Int(durability));
            result.set(
                ComponentType::DAMAGE,
                ComponentValue::Int((durability - remaining).clamp(0, durability)),
            );
            let mut curses = BTreeMap::new();
            for enchantments in [crafting_enchantments(first), crafting_enchantments(second)]
                .into_iter()
                .flatten()
            {
                for (enchantment, level) in &enchantments.levels {
                    if curse_tag().is_some_and(|t| t.contains(enchantment.id())) {
                        let entry = curses.entry(*enchantment).or_insert(0);
                        *entry = (*entry).max(*level);
                    }
                }
            }
            result.set(
                ComponentType::ENCHANTMENTS,
                ComponentValue::Enchantments(Arc::new(Enchantments { levels: curses })),
            );
            result
        }
        Special::BookCloning {
            source,
            material,
            result,
            ..
        } => {
            let mut count = 0;
            let mut found: Option<&ItemStack> = None;
            for stack in input.stacks() {
                if source.test(stack.item()) && book_generation(stack).is_some() {
                    if found.is_some() {
                        return ItemStack::EMPTY;
                    }
                    found = Some(stack);
                } else if material.test(stack.item()) {
                    count += 1;
                } else {
                    return ItemStack::EMPTY;
                }
            }
            let Some(source) = found else {
                return ItemStack::EMPTY;
            };
            let Some(ComponentValue::WrittenBook(content)) =
                source.get(ComponentType::WRITTEN_BOOK_CONTENT)
            else {
                return ItemStack::EMPTY;
            };
            // `craftCopy`: the next generation (capped at tattered).
            let mut copied = (**content).clone();
            copied.generation = (copied.generation + 1).min(3);
            let mut out = create_with_original_components(result, source, count - 1);
            out.set(
                ComponentType::WRITTEN_BOOK_CONTENT,
                ComponentValue::WrittenBook(Arc::new(copied)),
            );
            out
        }
        Special::MapExtending { map, result, .. } => {
            let Some(source) = input
                .stacks()
                .find(|s| map.test(s.item()) && s.has(ComponentType::MAP_ID))
            else {
                return ItemStack::EMPTY;
            };
            let mut out = create_with_original_components(
                &result.resolve(source.item(), result.count),
                source,
                0,
            );
            out.set(
                ComponentType::MAP_POST_PROCESSING,
                ComponentValue::Enum(
                    plank_items::components::scalar::MapPostProcessing::Scale as u8,
                ),
            );
            out
        }
        Special::FireworkRocket {
            fuel, star, result, ..
        } => {
            let mut explosions = Vec::new();
            let mut fuel_count = 0;
            for stack in input.stacks() {
                if fuel.test(stack.item()) {
                    fuel_count += 1;
                } else if star.test(stack.item())
                    && let Some(ComponentValue::FireworkExplosion(e)) =
                        stack.get(ComponentType::FIREWORK_EXPLOSION)
                {
                    explosions.push((**e).clone());
                }
            }
            let mut out = result.create();
            out.set(
                ComponentType::FIREWORKS,
                ComponentValue::Fireworks(Arc::new(Fireworks {
                    flight_duration: fuel_count,
                    explosions,
                })),
            );
            out
        }
        Special::FireworkStar {
            shapes,
            trail,
            twinkle,
            dye,
            result,
            ..
        } => {
            let mut shape = FireworkShape::SmallBall;
            let (mut has_twinkle, mut has_trail) = (false, false);
            let mut colors = Vec::new();
            for stack in input.stacks() {
                let item = stack.item();
                if let Some((found, _)) = shapes.iter().find(|(_, i)| i.test(item)) {
                    shape = *found;
                } else if twinkle.test(item) {
                    has_twinkle = true;
                } else if trail.test(item) {
                    has_trail = true;
                } else if dye.test(item) {
                    colors.push(firework_color(dye_color(stack)));
                }
            }
            let mut out = result.create();
            out.set(
                ComponentType::FIREWORK_EXPLOSION,
                ComponentValue::FireworkExplosion(Arc::new(FireworkExplosion {
                    shape,
                    colors,
                    fade_colors: Vec::new(),
                    has_trail,
                    has_twinkle,
                })),
            );
            out
        }
        Special::FireworkStarFade {
            target,
            dye,
            result,
        } => {
            let mut colors = Vec::new();
            let mut found = None;
            for stack in &input.items {
                if dye.test(stack.item()) {
                    colors.push(firework_color(dye_color(stack)));
                } else if target.test(stack.item()) {
                    found = Some(stack);
                }
            }
            let Some(target) = found.filter(|_| !colors.is_empty()) else {
                return ItemStack::EMPTY;
            };
            let mut out = create_with_original_components(result, target, 0);
            let mut explosion = match out.get(ComponentType::FIREWORK_EXPLOSION) {
                Some(ComponentValue::FireworkExplosion(e)) => (**e).clone(),
                _ => FireworkExplosion {
                    shape: FireworkShape::SmallBall,
                    colors: Vec::new(),
                    fade_colors: Vec::new(),
                    has_trail: false,
                    has_twinkle: false,
                },
            };
            explosion.fade_colors = colors;
            out.set(
                ComponentType::FIREWORK_EXPLOSION,
                ComponentValue::FireworkExplosion(Arc::new(explosion)),
            );
            out
        }
        Special::BannerDuplicate { result, .. } => input
            .stacks()
            .find(|s| (1..=6).contains(&pattern_count(s)))
            .map_or(ItemStack::EMPTY, |s| {
                create_with_original_components(result, s, 0)
            }),
        Special::ShieldDecoration {
            banner,
            target,
            result,
        } => {
            let mut patterns = None;
            let mut base = DyeColor::White;
            let mut found = &ItemStack::EMPTY;
            for stack in input.stacks() {
                if banner.test(stack.item())
                    && let Some(color) = banner_color(stack.item())
                {
                    patterns = stack.get(ComponentType::BANNER_PATTERNS).cloned();
                    base = color;
                } else if target.test(stack.item()) {
                    found = stack;
                }
            }
            let mut out = create_with_original_components(result, found, 0);
            match patterns {
                Some(value) => out.set(ComponentType::BANNER_PATTERNS, value),
                None => out.remove(ComponentType::BANNER_PATTERNS),
            }
            out.set(ComponentType::BASE_COLOR, ComponentValue::Enum(base as u8));
            out
        }
        Special::DecoratedPot { result, .. } => {
            let template = |s: Option<&ItemStack>| {
                s.filter(|s| !s.is_empty()).map(|s| ItemStackTemplate {
                    item: s.item(),
                    count: 1,
                    patch: s.patch().clone(),
                })
            };
            let [back, left, right, front] = pot_cells(input);
            let decorations = PotDecorations {
                back: template(back),
                left: template(left),
                right: template(right),
                front: template(front),
            };
            let mut out = result.create();
            out.set(
                ComponentType::POT_DECORATIONS,
                ComponentValue::PotDecorations(Arc::new(decorations)),
            );
            out
        }
    }
}

/// `getRemainingItems` of the recipes that override it (book cloning keeps the original
/// book, banner duplication the patterned banner); `None` for the default remainders.
pub fn remaining(special: &Special, input: &CraftingInput) -> Option<Vec<ItemStack>> {
    let keep: fn(&ItemStack) -> bool = match special {
        Special::BookCloning { .. } => |s| book_generation(s).is_some(),
        Special::BannerDuplicate { .. } => |s| pattern_count(s) > 0,
        _ => return None,
    };
    let stop_after_first = matches!(special, Special::BookCloning { .. });
    let mut out = vec![ItemStack::EMPTY; input.items.len()];
    for (slot, stack) in input.items.iter().enumerate() {
        if stack.is_empty() {
            continue;
        }
        if let Some(remainder) = super::matching::crafting_remainder(stack.item()) {
            out[slot] = remainder;
        } else if keep(stack) {
            out[slot] = stack.copy_with_count(1);
            if stop_after_first {
                break;
            }
        }
    }
    Some(out)
}
