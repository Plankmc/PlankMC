//! Brewing recipes (M9b design D28; package BR; GR §1.12): brewing is data in 26.3. A
//! `minecraft:brewing` recipe has a potion ingredient as its input and as its reagent (an item
//! set with an optional `potion_contents` predicate, vanilla `PotionIngredient`) and an output
//! template ([`super::RecipeKind::Brewing`]).
//!
//! # Matching (`BrewingRecipe.matches`)
//!
//! A recipe takes a bottle and a reagent when each potion ingredient accepts its stack: the item
//! is in the set and, when the ingredient has a predicate, the stack's `potion_contents` (its
//! own, else the item's default) passes it ([`PotionsPredicate`]). A predicate with potions
//! needs a base potion among them (a list or a potion tag): a stack without `potion_contents`,
//! or whose contents name no base potion (a plain `minecraft:potion`), fails it. Components
//! are otherwise ignored. The output is the template's stack ([`assemble`]).
//!
//! # Lookup
//!
//! A brewing stand looks its recipe up through vanilla's cached check (its last recipe first,
//! then registry order). No two recipes of 26.3 take the same bottle and reagent (the test
//! `brewing_model_predicate_output` pins it), so [`find`] uses registry order alone.
//!
//! # Slot rules
//!
//! The stand's menu, hoppers and droppers ask [`is_reagent`] (the `brewing_reagent` property
//! set), [`is_potion_input`] (`PotionIngredient.isPotionInput`: the `brewing_input` property set
//! or `#brewing_potion_inputs`, glass bottles included) and [`is_fuel`] (a `brewing_fuel`
//! component).

use std::sync::OnceLock;

use plank_items::codec::Codec;
use plank_items::ops::JsonOps;
use plank_items::registry::{HolderSet, Potions, Ref};
use plank_items::{ComponentType, ComponentValue, ItemStack};
use serde_json::Value;

use super::Ingredient;
use super::manager;
use super::model::{Recipe, RecipeIdx, RecipeKind, RecipeType};

/// The `potion_contents` predicate of a potion ingredient (vanilla `PotionsPredicate`, of
/// which 26.3's recipes use only `potions`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PotionsPredicate {
    /// The base potions accepted (`None`: any contents).
    pub potions: Option<HolderSet<Potions>>,
}

impl PotionsPredicate {
    /// Decodes `{potions: <potion, list or #tag>}`. The `effects` part (a mob-effect collection
    /// predicate, used by no vanilla recipe) is refused, so the recipe file fails loudly.
    pub fn decode(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or("potion_contents is not an object")?;
        if object.contains_key("effects") {
            return Err("potion_contents effects predicates are not supported".into());
        }
        let potions = object
            .get("potions")
            .map(|v| HolderSet::<Potions>::decode(&JsonOps, v).map_err(|e| format!("potions: {e}")))
            .transpose()?;
        Ok(Self { potions })
    }

    /// `matches`: `stack` has `potion_contents` and, when potions are listed, its base potion
    /// is one of them.
    pub fn matches(&self, stack: &ItemStack) -> bool {
        let Some(ComponentValue::PotionContents(contents)) =
            stack.get(ComponentType::POTION_CONTENTS)
        else {
            return false;
        };
        match &self.potions {
            None => true,
            Some(set) => contents.potion.is_some_and(|potion| contains(set, potion)),
        }
    }
}

/// Whether the potion set `set` holds `potion` (a tag through the shipped potion tags; an
/// unknown tag holds nothing).
fn contains(set: &HolderSet<Potions>, potion: Ref<Potions>) -> bool {
    match set {
        HolderSet::Direct(_) => set.contains_direct(potion.id()),
        HolderSet::Tag(tag) => plank_data::tags::registry_tag("minecraft:potion", tag.as_str())
            .is_some_and(|tag| tag.contains(potion.id())),
    }
}

/// `PotionIngredient.test`: `stack` is not empty, its item is in `items` and it passes
/// `potions` when there is one.
pub fn ingredient_test(
    items: &Ingredient,
    potions: Option<&PotionsPredicate>,
    stack: &ItemStack,
) -> bool {
    !stack.is_empty()
        && items.test(stack.item())
        && potions.is_none_or(|predicate| predicate.matches(stack))
}

/// `BrewingRecipe.matches`: whether `recipe` is a brewing recipe taking `input` (a bottle) and
/// `reagent`.
pub fn matches(recipe: &Recipe, input: &ItemStack, reagent: &ItemStack) -> bool {
    match &recipe.kind {
        RecipeKind::Brewing {
            input: input_items,
            input_potions,
            reagent: reagent_items,
            reagent_potions,
            ..
        } => {
            ingredient_test(input_items, input_potions.as_ref(), input)
                && ingredient_test(reagent_items, reagent_potions.as_ref(), reagent)
        }
        _ => false,
    }
}

/// The brewing recipes, in registry order.
fn brewing_recipes() -> &'static [RecipeIdx] {
    static INDEX: OnceLock<Vec<RecipeIdx>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let recipes = manager().recipes();
        (0..recipes.len())
            .filter(|&i| recipes[i].recipe_type() == RecipeType::Brewing)
            .filter_map(|i| RecipeIdx::try_from(i).ok())
            .collect()
    })
}

/// `getRecipeFor(BREWING, BrewingInput(input, reagent))`: the first brewing recipe in registry
/// order that takes `input` and `reagent`; `None` when either is empty or nothing takes them.
pub fn find(input: &ItemStack, reagent: &ItemStack) -> Option<RecipeIdx> {
    if input.is_empty() || reagent.is_empty() {
        return None;
    }
    let recipes = manager();
    brewing_recipes()
        .iter()
        .copied()
        .find(|&i| recipes.get(i).is_some_and(|r| matches(r, input, reagent)))
}

/// `assemble`: the output of the brewing recipe `recipe` (empty for another kind of recipe).
pub fn assemble(recipe: RecipeIdx) -> ItemStack {
    match manager().get(recipe).map(|r| &r.kind) {
        Some(RecipeKind::Brewing { output, .. }) => output.create(),
        _ => ItemStack::EMPTY,
    }
}

/// `RecipePropertySet.test` for the set `key`.
fn in_property_set(key: &str, stack: &ItemStack) -> bool {
    !stack.is_empty()
        && manager()
            .property_sets()
            .iter()
            .find(|set| set.key == key)
            .is_some_and(|set| set.items.binary_search(&stack.item()).is_ok())
}

/// Whether `stack` is a brewing reagent (the `minecraft:brewing_reagent` property set: the
/// reagent slot's rule and half of a brewing stand's `isBrewable`).
pub fn is_reagent(stack: &ItemStack) -> bool {
    in_property_set("minecraft:brewing_reagent", stack)
}

/// `PotionIngredient.isPotionInput`: a brewing recipe's input item (the
/// `minecraft:brewing_input` property set) or an item of `#brewing_potion_inputs` (potions and
/// glass bottles). The bottle slots' rule.
pub fn is_potion_input(stack: &ItemStack) -> bool {
    crate::container::faces::is_potion_input(stack)
}

/// Whether `stack` is brewing fuel (a `brewing_fuel` component: the fuel slot's rule).
pub fn is_fuel(stack: &ItemStack) -> bool {
    !stack.is_empty() && stack.has(ComponentType::BREWING_FUEL)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Arc;

    use plank_items::components::potion::PotionContents;
    use plank_items::{ItemId, ItemStackTemplate};
    use serde_json::json;

    use super::*;
    use crate::recipe::model::decode;

    fn stack(name: &str) -> ItemStack {
        ItemStack::of(ItemId::from_name(name).expect(name), 1)
    }

    /// A stack of `item` whose base potion is `potion`.
    fn potion_of(item: &str, potion: &str) -> ItemStack {
        let mut stack = stack(item);
        stack.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(Arc::new(PotionContents {
                potion: Some(Ref::from_name(potion).expect(potion)),
                ..PotionContents::default()
            })),
        );
        stack
    }

    fn recipe(id: &str) -> RecipeIdx {
        manager().by_id(id).expect(id)
    }

    /// D28: the brewing recipe keeps its input item with the `potion_contents` predicate, the
    /// reagent and the output template; matching tests the item and the base potion; the
    /// output is the template's stack; no two recipes take the same bottle and reagent.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "the model, the predicate and the data checks"
    )]
    fn brewing_model_predicate_output() {
        let awkward_id = recipe("minecraft:brewing/potion_water_nether_wart");
        let r = manager().get(awkward_id).unwrap();
        assert_eq!(r.recipe_type(), RecipeType::Brewing);
        assert!(r.is_special() && !r.show_notification && r.category.is_none());
        let RecipeKind::Brewing {
            input,
            input_potions,
            reagent,
            reagent_potions,
            output,
        } = &r.kind
        else {
            panic!("not a brewing recipe");
        };
        let item = |name: &str| ItemId::from_name(name).unwrap();
        assert_eq!(input, &Ingredient::of(item("minecraft:potion")));
        assert_eq!(
            input_potions.as_ref().and_then(|p| p.potions.clone()),
            Some(HolderSet::Direct(vec![
                Ref::from_name("minecraft:water").unwrap()
            ]))
        );
        assert_eq!(reagent, &Ingredient::of(item("minecraft:nether_wart")));
        assert_eq!(reagent_potions, &None);
        assert_eq!(output.item, item("minecraft:potion"));
        assert_eq!(output.count, 1);

        // Matching: the item and the base potion; components otherwise ignored.
        let water = potion_of("minecraft:potion", "minecraft:water");
        let wart = stack("minecraft:nether_wart");
        assert!(matches(r, &water, &wart));
        assert!(!matches(
            r,
            &potion_of("minecraft:potion", "minecraft:awkward"),
            &wart
        ));
        assert!(!matches(
            r,
            &potion_of("minecraft:splash_potion", "minecraft:water"),
            &wart
        ));
        // A plain potion (default contents, no base potion), a glass bottle (no contents) and
        // an empty stack fail.
        assert!(!matches(r, &stack("minecraft:potion"), &wart));
        assert!(!matches(r, &stack("minecraft:glass_bottle"), &wart));
        assert!(!matches(r, &ItemStack::EMPTY, &wart));
        assert!(!matches(r, &water, &stack("minecraft:redstone")));
        assert!(!matches(r, &water, &ItemStack::EMPTY));
        let mut named = water.clone();
        named.set(
            ComponentType::POTION_CONTENTS,
            ComponentValue::PotionContents(Arc::new(PotionContents {
                potion: Some(Ref::from_name("minecraft:water").unwrap()),
                custom_color: Some(0x00ff_0000),
                custom_name: Some("tea".into()),
                ..PotionContents::default()
            })),
        );
        assert!(matches(r, &named, &wart));

        // Lookup and output.
        assert_eq!(find(&water, &wart), Some(awkward_id));
        assert_eq!(
            assemble(awkward_id),
            potion_of("minecraft:potion", "minecraft:awkward")
        );
        let gunpowder = stack("minecraft:gunpowder");
        let splash = find(&water, &gunpowder).unwrap();
        assert_eq!(
            manager().get(splash).unwrap().id,
            "minecraft:brewing/potion_water_gunpowder"
        );
        assert_eq!(
            assemble(splash),
            potion_of("minecraft:splash_potion", "minecraft:water")
        );
        let lingering = find(
            &potion_of("minecraft:splash_potion", "minecraft:strength"),
            &stack("minecraft:dragon_breath"),
        )
        .unwrap();
        assert_eq!(
            assemble(lingering),
            potion_of("minecraft:lingering_potion", "minecraft:strength")
        );
        assert_eq!(find(&water, &stack("minecraft:dirt")), None);
        assert_eq!(find(&ItemStack::EMPTY, &wart), None);
        assert_eq!(find(&water, &ItemStack::EMPTY), None);
        assert!(assemble(recipe("minecraft:stick")).is_empty());

        // Predicates: absent potions accept any contents; tags resolve through the potion
        // tags; `effects` is refused.
        let any = PotionsPredicate::decode(&json!({})).unwrap();
        assert!(any.matches(&stack("minecraft:potion")));
        assert!(!any.matches(&stack("minecraft:glass_bottle")));
        let list =
            PotionsPredicate::decode(&json!({"potions": ["minecraft:water", "minecraft:awkward"]}))
                .unwrap();
        assert!(list.matches(&potion_of("minecraft:potion", "minecraft:awkward")));
        assert!(!list.matches(&potion_of("minecraft:potion", "minecraft:thick")));
        let tag = plank_data::tags::registry_tag("minecraft:potion", "minecraft:tradeable")
            .expect("potion tag");
        let tagged = PotionsPredicate::decode(&json!({"potions": "#minecraft:tradeable"})).unwrap();
        let inside = Ref::<Potions>::from_id(tag.ids[0]).unwrap();
        assert!(tagged.matches(&potion_of("minecraft:potion", inside.name())));
        let unknown = PotionsPredicate::decode(&json!({"potions": "#minecraft:no_such"})).unwrap();
        assert!(!unknown.matches(&water));
        assert!(PotionsPredicate::decode(&json!({"effects": []})).is_err());
        assert!(PotionsPredicate::decode(&json!("minecraft:water")).is_err());

        // Decoding: a reagent may carry a predicate too; a missing output fails.
        let decoded = decode(
            "test:brew",
            &json!({
                "type": "minecraft:brewing",
                "input": {"item": "minecraft:glass_bottle"},
                "reagent": {"item": "minecraft:potion", "potion_contents": {"potions": "minecraft:water"}},
                "output": {"id": "minecraft:dirt", "count": 2}
            }),
        )
        .unwrap();
        assert!(matches(&decoded, &stack("minecraft:glass_bottle"), &water));
        assert!(!matches(
            &decoded,
            &stack("minecraft:glass_bottle"),
            &stack("minecraft:potion")
        ));
        let RecipeKind::Brewing {
            input_potions,
            output,
            ..
        } = &decoded.kind
        else {
            panic!("not a brewing recipe");
        };
        assert!(input_potions.is_none());
        assert_eq!(
            output,
            &ItemStackTemplate {
                item: item("minecraft:dirt"),
                count: 2,
                patch: plank_items::ComponentPatch::EMPTY,
            }
        );
        assert!(
            decode(
                "test:brew",
                &json!({
                    "type": "minecraft:brewing",
                    "input": {"item": "minecraft:potion"},
                    "reagent": {"item": "minecraft:sugar"}
                }),
            )
            .is_err()
        );

        // The data: 279 recipes, every one with a listed base potion and no predicate on the
        // reagent; no two take the same bottle and reagent (so the cached check's hint never
        // changes the recipe).
        let mut seen = HashSet::new();
        let mut count = 0;
        for recipe in manager().recipes() {
            let RecipeKind::Brewing {
                input,
                input_potions,
                reagent,
                reagent_potions,
                ..
            } = &recipe.kind
            else {
                continue;
            };
            count += 1;
            assert!(reagent_potions.is_none(), "{}", recipe.id);
            let Some(HolderSet::Direct(potions)) =
                input_potions.as_ref().and_then(|p| p.potions.clone())
            else {
                panic!("{}: no listed potions", recipe.id);
            };
            for bottle in input.items() {
                for potion in &potions {
                    for reagent in reagent.items() {
                        assert!(
                            seen.insert((bottle, *potion, reagent)),
                            "{} overlaps another recipe",
                            recipe.id
                        );
                    }
                }
            }
        }
        assert_eq!(count, 279);
        assert_eq!(brewing_recipes().len(), 279);

        // Slot rules.
        assert!(is_reagent(&wart) && is_reagent(&stack("minecraft:blaze_powder")));
        assert!(!is_reagent(&stack("minecraft:dirt")) && !is_reagent(&ItemStack::EMPTY));
        for bottle in [
            "minecraft:potion",
            "minecraft:splash_potion",
            "minecraft:lingering_potion",
            "minecraft:glass_bottle",
        ] {
            assert!(is_potion_input(&stack(bottle)), "{bottle}");
        }
        assert!(!is_potion_input(&wart));
        assert!(is_fuel(&stack("minecraft:blaze_powder")));
        assert!(!is_fuel(&stack("minecraft:coal")) && !is_fuel(&ItemStack::EMPTY));
    }
}
