//! Cooking recipes (M9b design D26, D27; package FU): smelting, smoking, blasting and
//! campfire cooking.
//!
//! A furnace or campfire finds its recipe through vanilla's cached check
//! (`RecipeManager.createCheck`): the block entity's last matching recipe first, when it still
//! matches, then the first matching recipe of the type in registry order ([`find`]). A cooking
//! recipe matches a single input stack when its ingredient takes the item (components are
//! ignored); its result is the template's stack ([`assemble`]).
//!
//! No two recipes of one cooking type share an item in 26.3's data (the test `recipe_hint`
//! pins it), so the hint never changes which recipe a furnace or campfire uses: the live block
//! entities keep none and look up without one.
//!
//! Whether a stack can go into a furnace's input or onto a campfire is the menu's and the
//! block's own test, the property sets `update_recipes` sends ([`accepts`]).

use std::sync::OnceLock;

use plank_items::ItemStack;

use super::manager;
use super::model::{RecipeIdx, RecipeKind, RecipeType};

/// The parts of a cooking recipe a furnace or campfire uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cooking<'a> {
    /// The recipe.
    pub recipe: RecipeIdx,
    /// Its id (the `RecipesUsed` key).
    pub id: &'a str,
    /// The station.
    pub ty: RecipeType,
    /// `cookingtime` in ticks.
    pub time: i32,
    /// The experience per craft (paid by M10's orbs).
    pub experience: f32,
}

/// The cooking recipe at `recipe`; `None` for another kind of recipe or an unknown index.
pub fn cooking(recipe: RecipeIdx) -> Option<Cooking<'static>> {
    let r = manager().get(recipe)?;
    match &r.kind {
        RecipeKind::Cooking {
            ty,
            time,
            experience,
            ..
        } => Some(Cooking {
            recipe,
            id: r.id.as_str(),
            ty: *ty,
            time: *time,
            experience: *experience,
        }),
        _ => None,
    }
}

/// Whether `recipe` is a cooking recipe of type `ty` that takes `input` (`matches`: its
/// ingredient accepts the item).
fn matches(recipe: RecipeIdx, ty: RecipeType, input: &ItemStack) -> bool {
    manager().get(recipe).is_some_and(|r| match &r.kind {
        RecipeKind::Cooking {
            ty: kind,
            ingredient,
            ..
        } => *kind == ty && ingredient.test(input.item()),
        _ => false,
    })
}

/// `getRecipeFor(type, input, hint)`: `hint` when it is a recipe of `ty` that takes `input`,
/// else the first recipe of `ty` in registry order that takes it; `None` for an empty input.
pub fn find(ty: RecipeType, input: &ItemStack, hint: Option<RecipeIdx>) -> Option<RecipeIdx> {
    if input.is_empty() {
        return None;
    }
    if let Some(hint) = hint
        && matches(hint, ty, input)
    {
        return Some(hint);
    }
    of_type(ty).iter().copied().find(|&i| matches(i, ty, input))
}

/// The recipes of a cooking type, in registry order (empty for the other types).
fn of_type(ty: RecipeType) -> &'static [RecipeIdx] {
    const TYPES: [RecipeType; 4] = [
        RecipeType::Smelting,
        RecipeType::Smoking,
        RecipeType::Blasting,
        RecipeType::CampfireCooking,
    ];
    static INDEX: OnceLock<Vec<Vec<RecipeIdx>>> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let recipes = manager().recipes();
        TYPES
            .iter()
            .map(|&wanted| {
                (0..recipes.len())
                    .filter(|&i| recipes[i].recipe_type() == wanted)
                    .filter_map(|i| RecipeIdx::try_from(i).ok())
                    .collect()
            })
            .collect()
    });
    TYPES
        .iter()
        .position(|&t| t == ty)
        .and_then(|i| index.get(i))
        .map_or(&[], Vec::as_slice)
}

/// `assemble`: the result of the cooking recipe `recipe` (empty for another kind of recipe).
pub fn assemble(recipe: RecipeIdx) -> ItemStack {
    match manager().get(recipe).map(|r| &r.kind) {
        Some(RecipeKind::Cooking { result, .. }) => result.create(),
        _ => ItemStack::EMPTY,
    }
}

/// The property set of a cooking type's inputs: `minecraft:furnace_input`,
/// `minecraft:smoker_input`, `minecraft:blast_furnace_input` or `minecraft:campfire_input`.
pub const fn input_set(ty: RecipeType) -> &'static str {
    match ty {
        RecipeType::Smoking => "minecraft:smoker_input",
        RecipeType::Blasting => "minecraft:blast_furnace_input",
        RecipeType::CampfireCooking => "minecraft:campfire_input",
        _ => "minecraft:furnace_input",
    }
}

/// `RecipePropertySet.test`: whether `stack` is in the input property set of `ty` (the
/// furnace menu's `canSmelt`, the campfire's food test).
pub fn accepts(ty: RecipeType, stack: &ItemStack) -> bool {
    if stack.is_empty() {
        return false;
    }
    let key = input_set(ty);
    manager()
        .property_sets()
        .iter()
        .find(|set| set.key == key)
        .is_some_and(|set| set.items.binary_search(&stack.item()).is_ok())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use plank_items::ItemId;

    use super::*;

    fn stack(name: &str) -> ItemStack {
        plank_mojang::testing::install_registries().expect("official server jar");
        ItemStack::of(ItemId::from_name(name).expect(name), 1)
    }

    fn id(name: &str) -> RecipeIdx {
        manager().by_id(name).expect(name)
    }

    /// The cached check: the hint first when it still matches, then registry order; and why
    /// the furnaces and campfires can do without it.
    #[test]
    fn recipe_hint() {
        let ore = stack("minecraft:iron_ore");
        let smelting = id("minecraft:iron_ingot_from_smelting_iron_ore");
        let blasting = id("minecraft:iron_ingot_from_blasting_iron_ore");
        assert_eq!(find(RecipeType::Smelting, &ore, None), Some(smelting));
        assert_eq!(find(RecipeType::Blasting, &ore, None), Some(blasting));
        // A matching hint wins; one of another type, or one that does not take the input,
        // falls back to registry order.
        assert_eq!(
            find(RecipeType::Smelting, &ore, Some(smelting)),
            Some(smelting)
        );
        assert_eq!(
            find(RecipeType::Smelting, &ore, Some(blasting)),
            Some(smelting)
        );
        let glass = id("minecraft:glass");
        assert_eq!(
            find(RecipeType::Smelting, &ore, Some(glass)),
            Some(smelting)
        );
        assert_eq!(
            find(
                RecipeType::Smelting,
                &stack("minecraft:sand"),
                Some(smelting)
            ),
            Some(glass)
        );
        // Nothing for an empty input or an item no recipe of the type takes.
        assert_eq!(find(RecipeType::Smelting, &ItemStack::EMPTY, None), None);
        assert_eq!(find(RecipeType::Smoking, &ore, Some(smelting)), None);
        let beef = find(RecipeType::CampfireCooking, &stack("minecraft:beef"), None)
            .and_then(cooking)
            .unwrap();
        assert_eq!(
            (beef.id, beef.time),
            ("minecraft:cooked_beef_from_campfire_cooking", 600)
        );
        assert_eq!(assemble(beef.recipe), stack("minecraft:cooked_beef"));
        let smelt = cooking(smelting).unwrap();
        assert_eq!((smelt.ty, smelt.time), (RecipeType::Smelting, 200));
        assert!((smelt.experience - 0.7).abs() < f32::EPSILON);
        assert_eq!(cooking(id("minecraft:stick")), None);
        assert!(assemble(id("minecraft:stick")).is_empty());

        // No item is taken by two recipes of one cooking type, so a hint can never pick
        // another recipe than registry order does.
        for ty in [
            RecipeType::Smelting,
            RecipeType::Smoking,
            RecipeType::Blasting,
            RecipeType::CampfireCooking,
        ] {
            let mut seen: HashMap<ItemId, &str> = HashMap::new();
            for recipe in manager().recipes() {
                let RecipeKind::Cooking {
                    ty: kind,
                    ingredient,
                    ..
                } = &recipe.kind
                else {
                    continue;
                };
                if *kind != ty {
                    continue;
                }
                for item in ingredient.items() {
                    if let Some(other) = seen.insert(item, recipe.id.as_str()) {
                        panic!("{} and {other} share {}", recipe.id, item.name());
                    }
                }
            }
            assert!(!seen.is_empty(), "{ty:?}");
        }
    }

    #[test]
    fn input_sets_per_station() {
        let beef = stack("minecraft:beef");
        let ore = stack("minecraft:iron_ore");
        assert!(accepts(RecipeType::Smelting, &beef));
        assert!(accepts(RecipeType::Smoking, &beef));
        assert!(accepts(RecipeType::CampfireCooking, &beef));
        assert!(!accepts(RecipeType::Blasting, &beef));
        assert!(accepts(RecipeType::Blasting, &ore));
        assert!(!accepts(RecipeType::Smoking, &ore));
        assert!(!accepts(RecipeType::Smelting, &stack("minecraft:coal")));
        assert!(!accepts(RecipeType::Smelting, &ItemStack::EMPTY));
    }
}
