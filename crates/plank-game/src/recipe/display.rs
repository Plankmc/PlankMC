//! Recipe book displays (`RecipeDisplay`, `SlotDisplay`, RC §3.3), in a form the application
//! turns into protocol values.

use plank_items::{ComponentType, ItemId, ItemStackTemplate};

use super::ingredient::Ingredient;
use super::model::{BookCategory, Recipe, RecipeKind, RecipeType, TransmuteResult};

/// What a recipe slot shows.
#[derive(Debug, Clone, PartialEq)]
pub enum SlotDisplay {
    /// Nothing.
    Empty,
    /// Any furnace fuel.
    AnyFuel,
    /// The inner display with every potion applied.
    WithAnyPotion(Box<SlotDisplay>),
    /// The inner display, only items with a component.
    OnlyWithComponent(Box<SlotDisplay>, ComponentType),
    /// One item.
    Item(ItemId),
    /// A stack template.
    ItemStack(ItemStackTemplate),
    /// An ingredient's holder set.
    Tag(Ingredient),
    /// A dye applied to a target.
    Dyed {
        /// The dye.
        dye: Box<SlotDisplay>,
        /// The target.
        target: Box<SlotDisplay>,
    },
    /// A smithing trim result.
    SmithingTrim {
        /// The base.
        base: Box<SlotDisplay>,
        /// The material.
        material: Box<SlotDisplay>,
        /// The trim pattern id.
        pattern: String,
    },
    /// Several displays.
    Composite(Vec<SlotDisplay>),
}

/// How the book shows a recipe.
#[derive(Debug, Clone, PartialEq)]
pub enum RecipeDisplay {
    /// Shapeless crafting.
    Shapeless {
        /// Ingredients.
        ingredients: Vec<SlotDisplay>,
        /// Result.
        result: SlotDisplay,
        /// Station.
        station: SlotDisplay,
    },
    /// Shaped crafting.
    Shaped {
        /// Width.
        width: i32,
        /// Height.
        height: i32,
        /// Cells.
        ingredients: Vec<SlotDisplay>,
        /// Result.
        result: SlotDisplay,
        /// Station.
        station: SlotDisplay,
    },
    /// Cooking.
    Furnace {
        /// Input.
        ingredient: SlotDisplay,
        /// Fuel.
        fuel: SlotDisplay,
        /// Result.
        result: SlotDisplay,
        /// Station.
        station: SlotDisplay,
        /// Cooking time.
        duration: i32,
        /// Experience.
        experience: f32,
    },
    /// Stonecutting.
    Stonecutter {
        /// Input.
        input: SlotDisplay,
        /// Result.
        result: SlotDisplay,
        /// Station.
        station: SlotDisplay,
    },
    /// Smithing.
    Smithing {
        /// Template.
        template: SlotDisplay,
        /// Base.
        base: SlotDisplay,
        /// Addition.
        addition: SlotDisplay,
        /// Result.
        result: SlotDisplay,
        /// Station.
        station: SlotDisplay,
    },
}

/// One display of a recipe (`RecipeDisplayEntry` plus its parent recipe).
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayEntry {
    /// The display id (index in the display list).
    pub id: u32,
    /// The parent recipe.
    pub recipe: u16,
    /// The display.
    pub display: RecipeDisplay,
    /// The recipe book group id.
    pub group: Option<u32>,
    /// The recipe book category.
    pub category: BookCategory,
    /// The placement ingredients (`None` for special recipes).
    pub requirements: Option<Vec<Ingredient>>,
}

fn named(name: &str) -> SlotDisplay {
    SlotDisplay::Item(ItemId::from_name(name).unwrap_or(ItemId::AIR))
}

fn tag(ingredient: &Ingredient) -> SlotDisplay {
    SlotDisplay::Tag(ingredient.clone())
}

fn optional(ingredient: Option<&Ingredient>) -> SlotDisplay {
    ingredient.map_or(SlotDisplay::Empty, tag)
}

fn stack(template: &ItemStackTemplate) -> SlotDisplay {
    SlotDisplay::ItemStack(template.clone())
}

/// The transmute result display for `count` (a composite over the input's items when the
/// result keeps the input's item).
fn transmute_result(result: &TransmuteResult, input: &Ingredient, count: i32) -> SlotDisplay {
    match result.item {
        Some(item) => stack(&result.resolve(item, count)),
        None => SlotDisplay::Composite(
            input
                .items()
                .into_iter()
                .map(|item| stack(&result.resolve(item, count)))
                .collect(),
        ),
    }
}

/// `Recipe.display()`.
#[allow(clippy::too_many_lines)] // one arm per recipe kind
pub fn displays(recipe: &Recipe) -> Vec<RecipeDisplay> {
    let crafting_table = || named("minecraft:crafting_table");
    match &recipe.kind {
        RecipeKind::Shaped(shaped) => vec![RecipeDisplay::Shaped {
            width: i32::try_from(shaped.width).unwrap_or(3),
            height: i32::try_from(shaped.height).unwrap_or(3),
            ingredients: shaped.cells.iter().map(|c| optional(c.as_ref())).collect(),
            result: stack(&shaped.result),
            station: crafting_table(),
        }],
        RecipeKind::Shapeless {
            ingredients,
            result,
        } => vec![RecipeDisplay::Shapeless {
            ingredients: ingredients.iter().map(tag).collect(),
            result: stack(result),
            station: crafting_table(),
        }],
        RecipeKind::Transmute {
            input,
            material,
            min,
            max,
            result,
            add_material_count,
        } => {
            let mut slots = vec![tag(input)];
            let mut out = Vec::new();
            for count in *min..=*max {
                slots.push(tag(material));
                let size = if *add_material_count {
                    i32::try_from(count).unwrap_or(0) + result.count
                } else {
                    result.count
                };
                out.push(RecipeDisplay::Shapeless {
                    ingredients: slots.clone(),
                    result: transmute_result(result, input, size),
                    station: crafting_table(),
                });
            }
            out
        }
        RecipeKind::Dye { target, dye, .. } => {
            let dyes = SlotDisplay::OnlyWithComponent(Box::new(tag(dye)), ComponentType::DYE);
            vec![RecipeDisplay::Shapeless {
                ingredients: vec![tag(target), dyes.clone()],
                result: SlotDisplay::Dyed {
                    dye: Box::new(dyes),
                    target: Box::new(tag(target)),
                },
                station: crafting_table(),
            }]
        }
        RecipeKind::Imbue {
            source,
            material,
            result,
        } => {
            let source = SlotDisplay::WithAnyPotion(Box::new(tag(source)));
            let mut ingredients = vec![tag(material); 9];
            ingredients[4] = source;
            vec![RecipeDisplay::Shaped {
                width: 3,
                height: 3,
                ingredients,
                result: SlotDisplay::WithAnyPotion(Box::new(stack(result))),
                station: crafting_table(),
            }]
        }
        RecipeKind::Cooking {
            ty,
            ingredient,
            result,
            experience,
            time,
        } => {
            let station = match ty {
                RecipeType::Blasting => "minecraft:blast_furnace",
                RecipeType::Smoking => "minecraft:smoker",
                RecipeType::CampfireCooking => "minecraft:campfire",
                _ => "minecraft:furnace",
            };
            vec![RecipeDisplay::Furnace {
                ingredient: tag(ingredient),
                fuel: SlotDisplay::AnyFuel,
                result: stack(result),
                station: named(station),
                duration: *time,
                experience: *experience,
            }]
        }
        RecipeKind::Stonecutting { ingredient, result } => vec![RecipeDisplay::Stonecutter {
            input: tag(ingredient),
            result: stack(result),
            station: named("minecraft:stonecutter"),
        }],
        RecipeKind::SmithingTransform {
            template,
            base,
            addition,
            result,
        } => vec![RecipeDisplay::Smithing {
            template: optional(template.as_ref()),
            base: tag(base),
            addition: optional(addition.as_ref()),
            result: stack(result),
            station: named("minecraft:smithing_table"),
        }],
        RecipeKind::SmithingTrim {
            template,
            base,
            addition,
            pattern,
        } => vec![RecipeDisplay::Smithing {
            template: tag(template),
            base: tag(base),
            addition: tag(addition),
            result: SlotDisplay::SmithingTrim {
                base: Box::new(tag(base)),
                material: Box::new(tag(addition)),
                pattern: pattern.clone(),
            },
            station: named("minecraft:smithing_table"),
        }],
        RecipeKind::Special(_) | RecipeKind::Brewing { .. } => Vec::new(),
    }
}
