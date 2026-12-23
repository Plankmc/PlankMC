//! The item modifiers trade data applies (M11e TR).
//!
//! The eight `given_item_modifier` types of the 26.3 data: `enchant_randomly`,
//! `enchant_with_levels`, `exploration_map`, `filtered`, `set_potion`, `set_random_dyes`,
//! `set_random_potion` and `set_stew_effect`. Each mirrors its vanilla function, including its
//! draw order on the shared random.
//!
//! `exploration_map` needs a level (the structure search and the map store), which offer
//! generation and chest loot reach through the app's [`crate::exploration::ExplorationMaps`]
//! seam: with no structure found vanilla returns the stack unchanged, and the following
//! `filtered(map_id)` then discards it.

use std::sync::Arc;

use plank_items::components::potion::{PotionContents, StewEffect};
use plank_items::components::scalar::DyeColor;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::registry::{MobEffects, Potions, Ref};
use plank_items::{ItemId, ItemStack};
use plank_types::BlockPos;

use crate::exploration::{ExplorationMapRequest, ExplorationMaps};
use crate::loot::random::RandomSource;

use super::data::{ComponentPredicate, EnchantmentPredicate, ItemFilter, ItemModifier};
use super::enchant::{enchantments, select_enchantment};

/// What applying a modifier did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The stack goes on.
    Keep,
    /// `minecraft:discard`: the offer is dropped.
    Discard,
}

/// The texture diffuse colors of the sixteen dye colors, in [`DyeColor`] order.
const DYE_TEXTURE_COLORS: [u32; 16] = [
    16_383_998, 16_351_261, 13_061_821, 3_847_130, 16_701_501, 8_439_583, 15_961_002, 4_673_362,
    10_329_495, 1_481_884, 8_991_416, 3_949_738, 8_606_770, 6_192_150, 11_546_150, 1_908_001,
];

/// The mob effects 26.3 declares instantaneous (`InstantaneousMobEffect`): their stew
/// duration is not multiplied by 20.
const INSTANTANEOUS_EFFECTS: [&str; 3] = [
    "minecraft:instant_health",
    "minecraft:instant_damage",
    "minecraft:saturation",
];

/// Applies `modifier` to `stack`, drawing from `random` exactly as vanilla does. `maps` makes
/// the exploration maps (the app's seam) at `origin`, the loot context's position.
/// `cost_allowed` is the context's `additional_cost_component_allowed` parameter, which only a
/// trade offer has: without it `include_additional_cost_component` adds and draws nothing.
#[allow(
    clippy::too_many_lines,
    reason = "one arm per modifier type, as the vanilla registry"
)]
pub fn apply(
    modifier: &ItemModifier,
    stack: &mut ItemStack,
    random: &mut dyn RandomSource,
    maps: &dyn ExplorationMaps,
    origin: BlockPos,
    cost_allowed: bool,
) -> Outcome {
    match modifier {
        ItemModifier::EnchantRandomly {
            options,
            only_compatible,
            include_additional_cost_component,
        } => {
            let registry = enchantments();
            let target_is_book = stack.item() == item("minecraft:book");
            let check_compatibility = !target_is_book && *only_compatible;
            let source: Vec<&str> = match options {
                Some(options) => options.names(),
                None => registry
                    .iter()
                    .map(|enchantment| enchantment.name)
                    .collect(),
            };
            let mut candidates: Vec<u32> = Vec::new();
            for name in source {
                let Some(enchantment) = registry.by_name(name) else {
                    continue;
                };
                if !check_compatibility || enchantment.can_enchant(stack.item().name()) {
                    candidates.push(enchantment.id);
                }
            }
            if candidates.is_empty() {
                return Outcome::Keep;
            }
            let chosen = candidates[pick_index(random, candidates.len())];
            let Some(enchantment) = registry.get(chosen) else {
                return Outcome::Keep;
            };
            let max_level = enchantment.max_level;
            let level = if max_level <= 1 {
                1
            } else {
                random.next_int_bounded(max_level) + 1
            };
            if target_is_book {
                *stack = ItemStack::of(item("minecraft:enchanted_book"), 1);
            }
            let ty = enchantment_type(stack);
            crate::village::offers::merge_enchantments(stack, ty, &[(chosen, level)]);
            if *include_additional_cost_component && cost_allowed {
                let extra = 2 + random.next_int_bounded(5 + level * 10) + 3 * level;
                stack.set(
                    ComponentType::ADDITIONAL_TRADE_COST,
                    ComponentValue::Int(extra),
                );
            }
        }
        ItemModifier::EnchantWithLevels {
            levels,
            options,
            include_additional_cost_component,
        } => {
            let cost = levels.get(random);
            // `selectEnchantment` returns nothing (and draws nothing) for an item without
            // an `enchantable` component, but the added cost is still set below.
            let entries = match enchantable(stack) {
                Some(enchantable) => select_enchantment(
                    random,
                    stack.item().name(),
                    enchantable,
                    cost,
                    options.as_ref(),
                ),
                None => Vec::new(),
            };
            if stack.item() == item("minecraft:book") {
                *stack = ItemStack::of(item("minecraft:enchanted_book"), 1);
            }
            let ty = enchantment_type(stack);
            crate::village::offers::merge_enchantments(stack, ty, &entries);
            if *include_additional_cost_component && cost_allowed && cost > 0 && !stack.is_empty() {
                stack.set(
                    ComponentType::ADDITIONAL_TRADE_COST,
                    ComponentValue::Int(cost),
                );
            }
        }
        ItemModifier::ExplorationMap {
            destination,
            decoration,
            zoom,
            search_radius,
            skip_existing_chunks,
        } => {
            // An empty stack and an unfound structure leave it unchanged (then the trade's
            // `filtered` modifier discards the offer).
            if !stack.is_empty() {
                let structures = destination.names();
                maps.make_map(
                    stack,
                    &ExplorationMapRequest {
                        structures: &structures,
                        decoration: decoration.as_deref().unwrap_or("minecraft:mansion"),
                        zoom: *zoom,
                        search_radius: *search_radius,
                        skip_existing_chunks: *skip_existing_chunks,
                        origin,
                    },
                );
            }
        }
        ItemModifier::Filtered {
            filter,
            on_pass,
            on_fail,
        } => {
            let chosen = if filter_matches(filter, stack) {
                on_pass
            } else {
                on_fail
            };
            if let Some(chosen) = chosen {
                return apply(chosen, stack, random, maps, origin, cost_allowed);
            }
        }
        ItemModifier::SetPotion { potion } => set_potion(stack, potion),
        ItemModifier::SetRandomDyes { number_of_dyes } => {
            let rolls = number_of_dyes.get(random);
            if rolls > 0 {
                let capacity = usize::try_from(rolls).unwrap_or(0);
                let mut dyes = Vec::with_capacity(capacity);
                for _ in 0..rolls {
                    dyes.push(DyeColor::ALL[pick_index(random, DyeColor::ALL.len())]);
                }
                let current = stack
                    .get(ComponentType::DYED_COLOR)
                    .and_then(ComponentValue::as_int);
                let color = apply_dyes(current, &dyes);
                // `applyDyes` returns a copy with count 1.
                let mut result = stack.copy_with_count(1);
                result.set(ComponentType::DYED_COLOR, ComponentValue::Int(color));
                *stack = result;
            }
        }
        ItemModifier::SetRandomPotion { options } => {
            let source: Vec<&str> = match options {
                Some(options) => options.names(),
                None => potion_names(),
            };
            if !source.is_empty() {
                let chosen = source[pick_index(random, source.len())];
                set_potion(stack, chosen);
            }
        }
        ItemModifier::SetStewEffect { effects } => {
            if stack.item() == item("minecraft:suspicious_stew") && !effects.is_empty() {
                let (effect, duration) = &effects[pick_index(random, effects.len())];
                let mut duration = duration.get(random);
                if !INSTANTANEOUS_EFFECTS.contains(&effect.as_str()) {
                    duration = duration.saturating_mul(20);
                }
                let mut list = match stack.get(ComponentType::SUSPICIOUS_STEW_EFFECTS) {
                    Some(ComponentValue::StewEffects(list)) => (**list).clone(),
                    _ => Vec::new(),
                };
                if let Some(effect) = Ref::<MobEffects>::from_name(effect) {
                    list.push(StewEffect { effect, duration });
                }
                stack.set(
                    ComponentType::SUSPICIOUS_STEW_EFFECTS,
                    ComponentValue::StewEffects(Arc::new(list)),
                );
            }
        }
        ItemModifier::Discard => return Outcome::Discard,
    }
    Outcome::Keep
}

/// `random.nextInt(len)` as a list index (`len` is never empty at the call sites).
fn pick_index(random: &mut dyn RandomSource, len: usize) -> usize {
    let bound = i32::try_from(len).unwrap_or(i32::MAX);
    usize::try_from(random.next_int_bounded(bound)).unwrap_or(0)
}

/// An item id that always exists.
fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap_or(ItemId::AIR)
}

/// The component a stack's enchantments go to: `stored_enchantments` for an enchanted book,
/// `enchantments` otherwise (`EnchantmentHelper.getComponentType`).
fn enchantment_type(stack: &ItemStack) -> ComponentType {
    if stack.item() == item("minecraft:enchanted_book") {
        ComponentType::STORED_ENCHANTMENTS
    } else {
        ComponentType::ENCHANTMENTS
    }
}

/// The `enchantable` component value.
fn enchantable(stack: &ItemStack) -> Option<i32> {
    match stack.get(ComponentType::ENCHANTABLE) {
        Some(ComponentValue::Enchantable(enchantable)) => Some(enchantable.value),
        _ => None,
    }
}

/// Sets `potion_contents.potion`, keeping the other fields.
fn set_potion(stack: &mut ItemStack, potion: &str) {
    let Some(potion) = Ref::<Potions>::from_name(potion) else {
        return;
    };
    let mut contents = match stack.get(ComponentType::POTION_CONTENTS) {
        Some(ComponentValue::PotionContents(contents)) => (**contents).clone(),
        _ => PotionContents::default(),
    };
    contents.potion = Some(potion);
    stack.set(
        ComponentType::POTION_CONTENTS,
        ComponentValue::PotionContents(Arc::new(contents)),
    );
}

/// The running version's potion registry names, in registry order (26.3's own list in 26.3
/// mode: the draw is over its length, as the oracle's was).
fn potion_names() -> Vec<&'static str> {
    let Some(registry) = plank_data::registry::static_registry_for(
        plank_data::game_data::current(),
        "minecraft:potion",
    ) else {
        return Vec::new();
    };
    let len = u32::try_from(registry.len()).unwrap_or(0);
    (0..len).filter_map(|id| registry.entry(id)).collect()
}

/// `DyedItemColor.applyDyes`: the average of the current color and the dyes, rescaled to the
/// average intensity (int truncation and float precision, as in Java).
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "Java's int/float conversions"
)]
fn apply_dyes(current: Option<i32>, dyes: &[DyeColor]) -> i32 {
    let mut red_total: i32 = 0;
    let mut green_total: i32 = 0;
    let mut blue_total: i32 = 0;
    let mut intensity_total: i32 = 0;
    let mut color_count: i32 = 0;
    let mut add = |color: i32| {
        let red = (color >> 16) & 0xFF;
        let green = (color >> 8) & 0xFF;
        let blue = color & 0xFF;
        intensity_total += red.max(green.max(blue));
        red_total += red;
        green_total += green;
        blue_total += blue;
        color_count += 1;
    };
    if let Some(current) = current {
        add(current);
    }
    for dye in dyes {
        let index = DyeColor::ALL
            .iter()
            .position(|color| color == dye)
            .unwrap_or(0);
        add(i32::try_from(DYE_TEXTURE_COLORS[index]).unwrap_or(0));
    }
    if color_count == 0 {
        return 0;
    }
    let mut red = red_total / color_count;
    let mut green = green_total / color_count;
    let mut blue = blue_total / color_count;
    let average_intensity = intensity_total as f32 / color_count as f32;
    let result_intensity = red.max(green.max(blue)) as f32;
    red = (red as f32 * average_intensity / result_intensity) as i32;
    green = (green as f32 * average_intensity / result_intensity) as i32;
    blue = (blue as f32 * average_intensity / result_intensity) as i32;
    (red << 16) | (green << 8) | blue
}

/// `ItemPredicate.test`: items, count bounds, exact components and component predicates.
fn filter_matches(filter: &ItemFilter, stack: &ItemStack) -> bool {
    if let Some(items) = &filter.items
        && !items.contains(stack.item().name())
    {
        return false;
    }
    if !filter.count.matches(stack.count()) {
        return false;
    }
    for (ty, expected) in filter.exact.entries() {
        match expected {
            Some(expected) => {
                if stack.get(ty) != Some(expected) {
                    return false;
                }
            }
            None => {
                if stack.get(ty).is_some() {
                    return false;
                }
            }
        }
    }
    for predicate in &filter.predicates {
        let holds = match predicate {
            ComponentPredicate::Enchantments(predicates) => {
                enchantment_predicates_match(predicates, stack, ComponentType::ENCHANTMENTS)
            }
            ComponentPredicate::StoredEnchantments(predicates) => {
                enchantment_predicates_match(predicates, stack, ComponentType::STORED_ENCHANTMENTS)
            }
            ComponentPredicate::Present(ty) => stack.has(*ty),
        };
        if !holds {
            return false;
        }
    }
    true
}

fn enchantment_predicates_match(
    predicates: &[EnchantmentPredicate],
    stack: &ItemStack,
    ty: ComponentType,
) -> bool {
    let levels = crate::village::offers::enchantment_levels(stack, ty);
    predicates.iter().all(|predicate| {
        if let Some(enchantments) = &predicate.enchantments {
            enchantments.names().into_iter().any(|name| {
                levels.iter().any(|(id, level)| {
                    plank_items::registry::entry_of("minecraft:enchantment", *id) == Some(name)
                        && (predicate.levels.is_any() || predicate.levels.matches(*level))
                })
            })
        } else if predicate.levels.is_any() {
            !levels.is_empty()
        } else {
            levels
                .values()
                .any(|level| predicate.levels.matches(*level))
        }
    })
}
