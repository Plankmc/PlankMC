//! Typed recipes decoded from the installed recipe entries (vanilla `Recipe` subclasses
//! and their map codecs, RC §1.2–1.3).

use plank_items::codec::Codec;
use plank_items::components::firework::FireworkShape;
use plank_items::ops::JsonOps;
use plank_items::{ComponentPatch, ItemId, ItemStackTemplate};
use serde_json::{Map, Value};

use super::brewing::PotionsPredicate;
use super::ingredient::{Ingredient, item};

/// A recipe's index in registry (identifier) order.
pub type RecipeIdx = u16;

/// `minecraft:recipe_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecipeType {
    /// Crafting table and the 2x2 grid.
    Crafting,
    /// Furnace.
    Smelting,
    /// Blast furnace.
    Blasting,
    /// Smoker.
    Smoking,
    /// Campfire.
    CampfireCooking,
    /// Stonecutter.
    Stonecutting,
    /// Smithing table.
    Smithing,
    /// Brewing stand.
    Brewing,
}

/// `minecraft:recipe_book_category`, in registration (network id) order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BookCategory {
    /// `crafting_building_blocks`.
    CraftingBuildingBlocks,
    /// `crafting_redstone`.
    CraftingRedstone,
    /// `crafting_equipment`.
    CraftingEquipment,
    /// `crafting_misc`.
    CraftingMisc,
    /// `furnace_food`.
    FurnaceFood,
    /// `furnace_blocks`.
    FurnaceBlocks,
    /// `furnace_misc`.
    FurnaceMisc,
    /// `blast_furnace_blocks`.
    BlastFurnaceBlocks,
    /// `blast_furnace_misc`.
    BlastFurnaceMisc,
    /// `smoker_food`.
    SmokerFood,
    /// `stonecutter`.
    Stonecutter,
    /// `smithing`.
    Smithing,
    /// `campfire`.
    Campfire,
}

impl BookCategory {
    /// The registry name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::CraftingBuildingBlocks => "minecraft:crafting_building_blocks",
            Self::CraftingRedstone => "minecraft:crafting_redstone",
            Self::CraftingEquipment => "minecraft:crafting_equipment",
            Self::CraftingMisc => "minecraft:crafting_misc",
            Self::FurnaceFood => "minecraft:furnace_food",
            Self::FurnaceBlocks => "minecraft:furnace_blocks",
            Self::FurnaceMisc => "minecraft:furnace_misc",
            Self::BlastFurnaceBlocks => "minecraft:blast_furnace_blocks",
            Self::BlastFurnaceMisc => "minecraft:blast_furnace_misc",
            Self::SmokerFood => "minecraft:smoker_food",
            Self::Stonecutter => "minecraft:stonecutter",
            Self::Smithing => "minecraft:smithing",
            Self::Campfire => "minecraft:campfire",
        }
    }

    /// The network id (registration order).
    pub const fn id(self) -> i32 {
        self as i32
    }
}

/// A shaped pattern after shrinking (`ShapedRecipePattern`).
#[derive(Debug, Clone)]
pub struct Shaped {
    /// Width after shrinking (1..=3).
    pub width: usize,
    /// Height after shrinking (1..=3).
    pub height: usize,
    /// `width × height` cells, row by row; `None` is an empty cell.
    pub cells: Vec<Option<Ingredient>>,
    /// Left-right symmetric (the mirrored test is skipped).
    pub symmetric: bool,
    /// Number of filled cells.
    pub ingredient_count: usize,
    /// Result.
    pub result: ItemStackTemplate,
}

/// `TransmuteResult`: an optional item (absent: the input's item), a count and a patch.
#[derive(Debug, Clone)]
pub struct TransmuteResult {
    /// The item, or `None` for the input's own item.
    pub item: Option<ItemId>,
    /// Count (1..=99).
    pub count: i32,
    /// Components applied over the input's.
    pub patch: ComponentPatch,
}

impl TransmuteResult {
    /// `resolve(inputItem, count)`.
    pub fn resolve(&self, input: ItemId, count: i32) -> ItemStackTemplate {
        ItemStackTemplate {
            item: self.item.unwrap_or(input),
            count,
            patch: self.patch.clone(),
        }
    }
}

/// The code-defined special recipes (`CustomRecipe`): never in the book, never learnable.
#[derive(Debug, Clone)]
pub enum Special {
    /// `crafting_special_repairitem`.
    RepairItem,
    /// `crafting_special_bookcloning`.
    BookCloning {
        /// The written book.
        source: Ingredient,
        /// The writable books.
        material: Ingredient,
        /// Allowed source generations (inclusive).
        generations: (i32, i32),
        /// Result template.
        result: ItemStackTemplate,
    },
    /// `crafting_special_mapextending`.
    MapExtending {
        /// The filled map.
        map: Ingredient,
        /// Paper.
        material: Ingredient,
        /// Result template.
        result: TransmuteResult,
    },
    /// `crafting_special_firework_rocket`.
    FireworkRocket {
        /// Paper.
        shell: Ingredient,
        /// Gunpowder.
        fuel: Ingredient,
        /// Firework stars.
        star: Ingredient,
        /// Result template.
        result: ItemStackTemplate,
    },
    /// `crafting_special_firework_star`.
    FireworkStar {
        /// Shape items, in JSON key order.
        shapes: Vec<(FireworkShape, Ingredient)>,
        /// Trail item.
        trail: Ingredient,
        /// Twinkle item.
        twinkle: Ingredient,
        /// Gunpowder.
        fuel: Ingredient,
        /// Dyes.
        dye: Ingredient,
        /// Result template.
        result: ItemStackTemplate,
    },
    /// `crafting_special_firework_star_fade`.
    FireworkStarFade {
        /// The star.
        target: Ingredient,
        /// Dyes.
        dye: Ingredient,
        /// Result template.
        result: ItemStackTemplate,
    },
    /// `crafting_special_bannerduplicate`.
    BannerDuplicate {
        /// The banner item.
        banner: Ingredient,
        /// Result template.
        result: ItemStackTemplate,
    },
    /// `crafting_special_shielddecoration`.
    ShieldDecoration {
        /// Banners.
        banner: Ingredient,
        /// The shield.
        target: Ingredient,
        /// Result template.
        result: ItemStackTemplate,
    },
    /// `crafting_decorated_pot`.
    DecoratedPot {
        /// Back, left, right, front.
        sides: [Ingredient; 4],
        /// Result template.
        result: ItemStackTemplate,
    },
}

/// What a recipe is.
#[derive(Debug, Clone)]
pub enum RecipeKind {
    /// `crafting_shaped`.
    Shaped(Shaped),
    /// `crafting_shapeless`.
    Shapeless {
        /// Ingredients (1..=9).
        ingredients: Vec<Ingredient>,
        /// Result.
        result: ItemStackTemplate,
    },
    /// `crafting_transmute`.
    Transmute {
        /// The transformed item.
        input: Ingredient,
        /// The material.
        material: Ingredient,
        /// Allowed material counts (inclusive).
        min: usize,
        /// Allowed material counts (inclusive).
        max: usize,
        /// Result.
        result: TransmuteResult,
        /// Adds the material count to the result count (map cloning).
        add_material_count: bool,
    },
    /// `crafting_dye`.
    Dye {
        /// The dyed item.
        target: Ingredient,
        /// Dyes.
        dye: Ingredient,
        /// Result template.
        result: ItemStackTemplate,
    },
    /// `crafting_imbue`.
    Imbue {
        /// The centre item (lingering potion).
        source: Ingredient,
        /// The eight surrounding items (arrows).
        material: Ingredient,
        /// Result template.
        result: ItemStackTemplate,
    },
    /// A special crafting recipe.
    Special(Special),
    /// `smelting`, `blasting`, `smoking`, `campfire_cooking`.
    Cooking {
        /// Which station.
        ty: RecipeType,
        /// Input.
        ingredient: Ingredient,
        /// Result.
        result: ItemStackTemplate,
        /// Experience.
        experience: f32,
        /// Cooking time in ticks.
        time: i32,
    },
    /// `stonecutting`.
    Stonecutting {
        /// Input.
        ingredient: Ingredient,
        /// Result.
        result: ItemStackTemplate,
    },
    /// `smithing_transform`.
    SmithingTransform {
        /// Template (optional).
        template: Option<Ingredient>,
        /// Base.
        base: Ingredient,
        /// Addition (optional).
        addition: Option<Ingredient>,
        /// Result.
        result: ItemStackTemplate,
    },
    /// `smithing_trim`.
    SmithingTrim {
        /// Template.
        template: Ingredient,
        /// Base.
        base: Ingredient,
        /// Addition.
        addition: Ingredient,
        /// Trim pattern id.
        pattern: String,
    },
    /// `brewing` (M9b D28): a potion ingredient as input and as reagent (an item set with an
    /// optional `potion_contents` predicate, vanilla `PotionIngredient`) and the output
    /// template. The item sets also feed the `brewing_input` and `brewing_reagent` property
    /// sets; matching is [`super::brewing::matches`].
    Brewing {
        /// The input's items (the bottle).
        input: Ingredient,
        /// The input's `potion_contents` predicate.
        input_potions: Option<PotionsPredicate>,
        /// The reagent's items.
        reagent: Ingredient,
        /// The reagent's `potion_contents` predicate (no vanilla recipe has one).
        reagent_potions: Option<PotionsPredicate>,
        /// The output (`assemble` creates its stack).
        output: ItemStackTemplate,
    },
}

/// One recipe.
#[derive(Debug, Clone)]
pub struct Recipe {
    /// The id, e.g. `minecraft:stick`.
    pub id: String,
    /// Recipe book group (empty when none).
    pub group: String,
    /// Recipe book category (`None` for special and brewing recipes).
    pub category: Option<BookCategory>,
    /// `show_notification`.
    pub show_notification: bool,
    /// The recipe.
    pub kind: RecipeKind,
}

impl Recipe {
    /// The recipe type.
    pub const fn recipe_type(&self) -> RecipeType {
        match &self.kind {
            RecipeKind::Shaped(_)
            | RecipeKind::Shapeless { .. }
            | RecipeKind::Transmute { .. }
            | RecipeKind::Dye { .. }
            | RecipeKind::Imbue { .. }
            | RecipeKind::Special(_) => RecipeType::Crafting,
            RecipeKind::Cooking { ty, .. } => *ty,
            RecipeKind::Stonecutting { .. } => RecipeType::Stonecutting,
            RecipeKind::SmithingTransform { .. } | RecipeKind::SmithingTrim { .. } => {
                RecipeType::Smithing
            }
            RecipeKind::Brewing { .. } => RecipeType::Brewing,
        }
    }

    /// `isSpecial`: special crafting recipes and brewing.
    pub const fn is_special(&self) -> bool {
        matches!(
            self.kind,
            RecipeKind::Special(_) | RecipeKind::Brewing { .. }
        )
    }
}

/// `PlacementInfo`: the ingredients the recipe book places and, per grid cell of the recipe,
/// the index of its ingredient (`None` for an empty shaped cell).
#[derive(Debug, Clone, Default)]
pub struct Placement {
    /// Ingredients in placement order.
    pub ingredients: Vec<Ingredient>,
    /// Per recipe cell, the ingredient index.
    pub slots: Vec<Option<usize>>,
}

impl Placement {
    /// `NOT_PLACEABLE`.
    pub const fn none() -> Self {
        Self {
            ingredients: Vec::new(),
            slots: Vec::new(),
        }
    }

    /// `PlacementInfo.create(list)`: impossible when any ingredient is empty.
    fn of(ingredients: Vec<Ingredient>) -> Self {
        if ingredients.iter().any(Ingredient::is_empty) {
            return Self::none();
        }
        let slots = (0..ingredients.len()).map(Some).collect();
        Self { ingredients, slots }
    }

    /// `PlacementInfo.createFromOptionals(list)`.
    fn of_optionals(cells: &[Option<Ingredient>]) -> Self {
        let mut ingredients = Vec::new();
        let mut slots = Vec::with_capacity(cells.len());
        for cell in cells {
            match cell {
                Some(ingredient) if ingredient.is_empty() => return Self::none(),
                Some(ingredient) => {
                    slots.push(Some(ingredients.len()));
                    ingredients.push(ingredient.clone());
                }
                None => slots.push(None),
            }
        }
        Self { ingredients, slots }
    }

    /// `isImpossibleToPlace`.
    pub fn is_impossible(&self) -> bool {
        self.slots.is_empty()
    }

    /// The placement of `recipe` (special and brewing recipes are not placeable).
    pub fn of_recipe(recipe: &Recipe) -> Self {
        match &recipe.kind {
            RecipeKind::Shaped(shaped) => Self::of_optionals(&shaped.cells),
            RecipeKind::Shapeless { ingredients, .. } => Self::of(ingredients.clone()),
            RecipeKind::Transmute {
                input,
                material,
                max,
                ..
            } => {
                let mut list = vec![input.clone()];
                list.extend(std::iter::repeat_n(material.clone(), *max));
                Self::of(list)
            }
            RecipeKind::Dye { target, dye, .. } => Self::of(vec![target.clone(), dye.clone()]),
            RecipeKind::Imbue {
                source, material, ..
            } => {
                let mut list = vec![material.clone(); 9];
                list[4] = source.clone();
                Self::of(list)
            }
            RecipeKind::Cooking { ingredient, .. }
            | RecipeKind::Stonecutting { ingredient, .. } => Self::of(vec![ingredient.clone()]),
            RecipeKind::SmithingTransform {
                template,
                base,
                addition,
                ..
            } => Self::of_optionals(&[template.clone(), Some(base.clone()), addition.clone()]),
            RecipeKind::SmithingTrim {
                template,
                base,
                addition,
                ..
            } => Self::of(vec![template.clone(), base.clone(), addition.clone()]),
            RecipeKind::Special(_) | RecipeKind::Brewing { .. } => Self::none(),
        }
    }
}

// =============================================================================================
// Decoding
// =============================================================================================

type Obj = Map<String, Value>;

fn field<'a>(o: &'a Obj, name: &str) -> Result<&'a Value, String> {
    o.get(name).ok_or_else(|| format!("missing `{name}`"))
}

fn ingredient(o: &Obj, name: &str) -> Result<Ingredient, String> {
    Ingredient::parse(field(o, name)?).map_err(|e| format!("{name}: {e}"))
}

fn optional_ingredient(o: &Obj, name: &str) -> Result<Option<Ingredient>, String> {
    o.get(name)
        .map(|v| Ingredient::parse(v).map_err(|e| format!("{name}: {e}")))
        .transpose()
}

fn template(o: &Obj, name: &str) -> Result<ItemStackTemplate, String> {
    ItemStackTemplate::decode(&JsonOps, field(o, name)?).map_err(|e| format!("{name}: {e}"))
}

fn transmute_result(o: &Obj, name: &str) -> Result<TransmuteResult, String> {
    let value = field(o, name)?;
    if let Some(id) = value.as_str() {
        return Ok(TransmuteResult {
            item: Some(item(id)?),
            count: 1,
            patch: ComponentPatch::EMPTY,
        });
    }
    let r = value.as_object().ok_or("result")?;
    let item = r
        .get("id")
        .map(|v| {
            v.as_str()
                .ok_or("result id")
                .map_err(String::from)
                .and_then(item)
        })
        .transpose()?;
    let count = r
        .get("count")
        .map_or(Some(1), Value::as_i64)
        .and_then(|c| i32::try_from(c).ok())
        .filter(|c| (1..=99).contains(c))
        .ok_or("result count")?;
    let patch = match r.get("components") {
        Some(v) => ComponentPatch::decode(&JsonOps, v).map_err(|e| format!("components: {e}"))?,
        None => ComponentPatch::EMPTY,
    };
    Ok(TransmuteResult { item, count, patch })
}

/// A `MinMaxBounds.Ints` (`{min, max}` or an exact number) with defaults for absent bounds.
fn bounds(value: Option<&Value>, default: (i64, i64)) -> Result<(i64, i64), String> {
    match value {
        None => Ok(default),
        Some(Value::Number(n)) => n.as_i64().map(|n| (n, n)).ok_or("bounds".into()),
        Some(Value::Object(o)) => Ok((
            o.get("min").and_then(Value::as_i64).unwrap_or(default.0),
            o.get("max").and_then(Value::as_i64).unwrap_or(default.1),
        )),
        Some(other) => Err(format!("invalid bounds {other}")),
    }
}

fn crafting_category(o: &Obj) -> Result<BookCategory, String> {
    Ok(
        match o.get("category").and_then(Value::as_str).unwrap_or("misc") {
            "building" => BookCategory::CraftingBuildingBlocks,
            "redstone" => BookCategory::CraftingRedstone,
            "equipment" => BookCategory::CraftingEquipment,
            "misc" => BookCategory::CraftingMisc,
            other => return Err(format!("crafting category {other}")),
        },
    )
}

fn cooking_category(o: &Obj, ty: RecipeType) -> Result<BookCategory, String> {
    let category = o.get("category").and_then(Value::as_str).unwrap_or("misc");
    if !matches!(category, "food" | "blocks" | "misc") {
        return Err(format!("cooking category {category}"));
    }
    Ok(match (ty, category) {
        (RecipeType::Smelting, "food") => BookCategory::FurnaceFood,
        (RecipeType::Smelting, "blocks") => BookCategory::FurnaceBlocks,
        (RecipeType::Smelting, _) => BookCategory::FurnaceMisc,
        (RecipeType::Blasting, "blocks") => BookCategory::BlastFurnaceBlocks,
        (RecipeType::Blasting, _) => BookCategory::BlastFurnaceMisc,
        (RecipeType::Smoking, _) => BookCategory::SmokerFood,
        _ => BookCategory::Campfire,
    })
}

/// `ShapedRecipePattern.Data` validation and shrinking.
fn shaped(o: &Obj) -> Result<Shaped, String> {
    let key = field(o, "key")?.as_object().ok_or("key")?;
    let rows: Vec<Vec<char>> = field(o, "pattern")?
        .as_array()
        .ok_or("pattern")?
        .iter()
        .map(|r| r.as_str().map(|s| s.chars().collect()).ok_or("pattern row"))
        .collect::<Result<_, _>>()?;
    if rows.is_empty() || rows.len() > 3 {
        return Err("pattern height".into());
    }
    let width = rows[0].len();
    if width == 0 || width > 3 || rows.iter().any(|r| r.len() != width) {
        return Err("pattern width".into());
    }
    let mut symbols = std::collections::BTreeMap::new();
    for (symbol, value) in key {
        let mut chars = symbol.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return Err(format!("key symbol {symbol}"));
        };
        if c == ' ' {
            return Err("space key".into());
        }
        symbols.insert(c, Ingredient::parse(value)?);
    }
    for row in &rows {
        if let Some(c) = row.iter().find(|c| **c != ' ' && !symbols.contains_key(c)) {
            return Err(format!("unkeyed symbol {c}"));
        }
    }
    if let Some(unused) = symbols.keys().find(|c| !rows.iter().any(|r| r.contains(c))) {
        return Err(format!("unused key {unused}"));
    }
    // Shrink to the bounding box of the non-space cells.
    let filled = |r: &Vec<char>| r.iter().any(|c| *c != ' ');
    let top = rows.iter().position(filled).ok_or("empty pattern")?;
    let bottom = rows.iter().rposition(filled).ok_or("empty pattern")?;
    let left = rows
        .iter()
        .filter_map(|r| r.iter().position(|c| *c != ' '))
        .min()
        .ok_or("empty pattern")?;
    let right = rows
        .iter()
        .filter_map(|r| r.iter().rposition(|c| *c != ' '))
        .max()
        .ok_or("empty pattern")?;
    let (w, h) = (right - left + 1, bottom - top + 1);
    let mut cells = Vec::with_capacity(w * h);
    for row in &rows[top..=bottom] {
        for c in &row[left..=right] {
            cells.push(if *c == ' ' {
                None
            } else {
                symbols.get(c).cloned()
            });
        }
    }
    let symmetric = w == 1
        || (0..h).all(|y| (0..w / 2).all(|x| cells[x + y * w] == cells[(w - 1 - x) + y * w]));
    let ingredient_count = cells.iter().flatten().count();
    Ok(Shaped {
        width: w,
        height: h,
        cells,
        symmetric,
        ingredient_count,
        result: template(o, "result")?,
    })
}

fn special(serializer: &str, o: &Obj) -> Result<Special, String> {
    Ok(match serializer {
        "crafting_special_repairitem" => Special::RepairItem,
        "crafting_special_bookcloning" => {
            let (min, max) = bounds(o.get("allowed_generations"), (0, 1))?;
            Special::BookCloning {
                source: ingredient(o, "source")?,
                material: ingredient(o, "material")?,
                generations: (
                    i32::try_from(min).unwrap_or(0),
                    i32::try_from(max).unwrap_or(1),
                ),
                result: template(o, "result")?,
            }
        }
        "crafting_special_mapextending" => Special::MapExtending {
            map: ingredient(o, "map")?,
            material: ingredient(o, "material")?,
            result: transmute_result(o, "result")?,
        },
        "crafting_special_firework_rocket" => Special::FireworkRocket {
            shell: ingredient(o, "shell")?,
            fuel: ingredient(o, "fuel")?,
            star: ingredient(o, "star")?,
            result: template(o, "result")?,
        },
        "crafting_special_firework_star" => {
            let shapes = field(o, "shapes")?.as_object().ok_or("shapes")?;
            let shapes = shapes
                .iter()
                .map(|(name, value)| {
                    let shape = FireworkShape::decode(&JsonOps, &Value::String(name.clone()))
                        .map_err(|e| format!("shape {name}: {e}"))?;
                    Ok((shape, Ingredient::parse(value)?))
                })
                .collect::<Result<Vec<_>, String>>()?;
            Special::FireworkStar {
                shapes,
                trail: ingredient(o, "trail")?,
                twinkle: ingredient(o, "twinkle")?,
                fuel: ingredient(o, "fuel")?,
                dye: ingredient(o, "dye")?,
                result: template(o, "result")?,
            }
        }
        "crafting_special_firework_star_fade" => Special::FireworkStarFade {
            target: ingredient(o, "target")?,
            dye: ingredient(o, "dye")?,
            result: template(o, "result")?,
        },
        "crafting_special_bannerduplicate" => Special::BannerDuplicate {
            banner: ingredient(o, "banner")?,
            result: template(o, "result")?,
        },
        "crafting_special_shielddecoration" => Special::ShieldDecoration {
            banner: ingredient(o, "banner")?,
            target: ingredient(o, "target")?,
            result: template(o, "result")?,
        },
        "crafting_decorated_pot" => Special::DecoratedPot {
            sides: [
                ingredient(o, "back")?,
                ingredient(o, "left")?,
                ingredient(o, "right")?,
                ingredient(o, "front")?,
            ],
            result: template(o, "result")?,
        },
        other => return Err(format!("unknown serializer {other}")),
    })
}

/// `PotionIngredient.MAP_CODEC` of field `name`: `{item, potion_contents?}`.
fn potion_ingredient(
    o: &Obj,
    name: &str,
) -> Result<(Ingredient, Option<PotionsPredicate>), String> {
    let part = field(o, name)?
        .as_object()
        .ok_or_else(|| format!("{name} is not an object"))?;
    let items = ingredient(part, "item").map_err(|e| format!("{name}: {e}"))?;
    let potions = part
        .get("potion_contents")
        .map(|v| PotionsPredicate::decode(v).map_err(|e| format!("{name}: {e}")))
        .transpose()?;
    Ok((items, potions))
}

fn cooking(o: &Obj, ty: RecipeType) -> Result<RecipeKind, String> {
    #[allow(clippy::cast_possible_truncation)] // vanilla's experience is a float
    let experience = o.get("experience").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    Ok(RecipeKind::Cooking {
        ty,
        ingredient: ingredient(o, "ingredient")?,
        result: template(o, "result")?,
        experience,
        time: field(o, "cookingtime")?
            .as_i64()
            .and_then(|t| i32::try_from(t).ok())
            .ok_or("cookingtime")?,
    })
}

/// Decodes one recipe.
#[allow(clippy::too_many_lines)] // one arm per serializer
pub fn decode(id: &str, value: &Value) -> Result<Recipe, String> {
    let o = value.as_object().ok_or("recipe is not an object")?;
    let ty = field(o, "type")?.as_str().ok_or("type")?;
    let serializer = ty.strip_prefix("minecraft:").unwrap_or(ty);
    let group = o
        .get("group")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let show_notification = o
        .get("show_notification")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let (kind, category) = match serializer {
        "crafting_shaped" => (RecipeKind::Shaped(shaped(o)?), Some(crafting_category(o)?)),
        "crafting_shapeless" => {
            let ingredients = field(o, "ingredients")?
                .as_array()
                .ok_or("ingredients")?
                .iter()
                .map(Ingredient::parse)
                .collect::<Result<Vec<_>, _>>()?;
            if ingredients.is_empty() || ingredients.len() > 9 {
                return Err("ingredient count".into());
            }
            (
                RecipeKind::Shapeless {
                    ingredients,
                    result: template(o, "result")?,
                },
                Some(crafting_category(o)?),
            )
        }
        "crafting_transmute" => {
            // Absent: exactly one material; an open bound defaults to 1 or 8.
            let (min, max) = match o.get("material_count") {
                None => (1, 1),
                count => bounds(count, (1, 8))?,
            };
            let (min, max) = (
                usize::try_from(min).map_err(|_| "material_count")?,
                usize::try_from(max).map_err(|_| "material_count")?,
            );
            if min == 0 || max > 8 || min > max {
                return Err("material_count".into());
            }
            (
                RecipeKind::Transmute {
                    input: ingredient(o, "input")?,
                    material: ingredient(o, "material")?,
                    min,
                    max,
                    result: transmute_result(o, "result")?,
                    add_material_count: o
                        .get("add_material_count_to_result")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                },
                Some(crafting_category(o)?),
            )
        }
        "crafting_dye" => (
            RecipeKind::Dye {
                target: ingredient(o, "target")?,
                dye: ingredient(o, "dye")?,
                result: template(o, "result")?,
            },
            Some(crafting_category(o)?),
        ),
        "crafting_imbue" => (
            RecipeKind::Imbue {
                source: ingredient(o, "source")?,
                material: ingredient(o, "material")?,
                result: template(o, "result")?,
            },
            Some(crafting_category(o)?),
        ),
        "smelting" => (
            cooking(o, RecipeType::Smelting)?,
            Some(cooking_category(o, RecipeType::Smelting)?),
        ),
        "blasting" => (
            cooking(o, RecipeType::Blasting)?,
            Some(cooking_category(o, RecipeType::Blasting)?),
        ),
        "smoking" => (
            cooking(o, RecipeType::Smoking)?,
            Some(cooking_category(o, RecipeType::Smoking)?),
        ),
        "campfire_cooking" => (
            cooking(o, RecipeType::CampfireCooking)?,
            Some(cooking_category(o, RecipeType::CampfireCooking)?),
        ),
        "stonecutting" => (
            RecipeKind::Stonecutting {
                ingredient: ingredient(o, "ingredient")?,
                result: template(o, "result")?,
            },
            Some(BookCategory::Stonecutter),
        ),
        "smithing_transform" => (
            RecipeKind::SmithingTransform {
                template: optional_ingredient(o, "template")?,
                base: ingredient(o, "base")?,
                addition: optional_ingredient(o, "addition")?,
                result: template(o, "result")?,
            },
            Some(BookCategory::Smithing),
        ),
        "smithing_trim" => (
            RecipeKind::SmithingTrim {
                template: ingredient(o, "template")?,
                base: ingredient(o, "base")?,
                addition: ingredient(o, "addition")?,
                pattern: field(o, "pattern")?.as_str().ok_or("pattern")?.to_owned(),
            },
            Some(BookCategory::Smithing),
        ),
        "brewing" => {
            let (input, input_potions) = potion_ingredient(o, "input")?;
            let (reagent, reagent_potions) = potion_ingredient(o, "reagent")?;
            (
                RecipeKind::Brewing {
                    input,
                    input_potions,
                    reagent,
                    reagent_potions,
                    output: template(o, "output")?,
                },
                None,
            )
        }
        other => (RecipeKind::Special(special(other, o)?), None),
    };
    let special = matches!(kind, RecipeKind::Special(_) | RecipeKind::Brewing { .. });
    Ok(Recipe {
        id: id.to_owned(),
        group,
        category,
        // Special recipes never show a notification.
        show_notification: show_notification && !special,
        kind,
    })
}
