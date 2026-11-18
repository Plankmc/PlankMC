//! Recipe packets of the play state: the recipe book, recipe placement, the synchronised
//! property sets and stonecutter list, and the slot and recipe displays they carry.

use plank_types::{Identifier, TextComponent};

use crate::codec::read_length;
use crate::ids::play::{clientbound as cb, serverbound as sb};
use crate::types::{EncodedStackTemplate, HolderSet, VarInt};
use crate::{Decode, DecodeError, Encode, EncodeError, Packet};

/// Deepest nesting of slot displays decoded (they are recursive; vanilla recipes nest at most
/// three levels).
pub const MAX_DISPLAY_DEPTH: usize = 32;

// =============================================================================================
// Shared payloads
// =============================================================================================

/// A `VarInt` where `None` is 0 and `Some(v)` is `v + 1` (`ByteBufCodecs.OPTIONAL_VAR_INT`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct OptionalVarInt(pub Option<i32>);

impl Encode for OptionalVarInt {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.0.map_or(0, |v| v.wrapping_add(1))).encode(out)
    }
}

impl Decode for OptionalVarInt {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        let raw = VarInt::decode(input)?.0;
        Ok(Self((raw != 0).then(|| raw.wrapping_sub(1))))
    }
}

/// An inline trim pattern (`TrimPattern.DIRECT_STREAM_CODEC`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct TrimPattern {
    /// Asset id.
    pub asset_id: Identifier,
    /// Description text.
    pub description: TextComponent,
    /// Decal pattern.
    pub decal: bool,
}

/// A trim pattern holder (`TrimPattern.STREAM_CODEC`): `VarInt id + 1`, or `VarInt 0` and an
/// inline pattern.
#[derive(Debug, Clone, PartialEq)]
pub enum TrimPatternRef {
    /// `minecraft:trim_pattern` registry id (synchronised registry).
    Registry(i32),
    /// An inline pattern.
    Direct(Box<TrimPattern>),
}

impl Encode for TrimPatternRef {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        match self {
            Self::Registry(id) => {
                let raw = id
                    .checked_add(1)
                    .filter(|&raw| raw > 0)
                    .ok_or(EncodeError::InvalidValue("trim pattern id out of range"))?;
                VarInt(raw).encode(out)
            }
            Self::Direct(pattern) => {
                VarInt(0).encode(out)?;
                pattern.encode(out)
            }
        }
    }
}

impl Decode for TrimPatternRef {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        match VarInt::decode(input)?.0 {
            0 => Ok(Self::Direct(Box::new(TrimPattern::decode(input)?))),
            raw if raw > 0 => Ok(Self::Registry(raw - 1)),
            raw => Err(DecodeError::InvalidValue {
                what: "trim pattern holder",
                value: raw.into(),
            }),
        }
    }
}

/// `minecraft:slot_display` type ids (registration order).
pub mod slot_display_type {
    #![allow(missing_docs)] // named after the vanilla types
    pub const EMPTY: i32 = 0;
    pub const ANY_FUEL: i32 = 1;
    pub const WITH_ANY_POTION: i32 = 2;
    pub const ONLY_WITH_COMPONENT: i32 = 3;
    pub const ITEM: i32 = 4;
    pub const ITEM_STACK: i32 = 5;
    pub const TAG: i32 = 6;
    pub const DYED: i32 = 7;
    pub const SMITHING_TRIM: i32 = 8;
    pub const WITH_REMAINDER: i32 = 9;
    pub const COMPOSITE: i32 = 10;
}

/// What a recipe slot shows (`SlotDisplay.STREAM_CODEC`): a `VarInt` type id (see
/// [`slot_display_type`]) and the type's fields.
#[derive(Debug, Clone, PartialEq)]
pub enum SlotDisplay {
    /// Nothing.
    Empty,
    /// Every furnace fuel, cycling.
    AnyFuel,
    /// The inner display with every potion applied.
    WithAnyPotion(Box<SlotDisplay>),
    /// The inner display, only items having a component.
    OnlyWithComponent {
        /// The inner display.
        source: Box<SlotDisplay>,
        /// `minecraft:data_component_type` registry id.
        component: i32,
    },
    /// One item (`minecraft:item` registry id).
    Item(i32),
    /// One stack template (item, count and components, pre-encoded).
    ItemStack(EncodedStackTemplate),
    /// A set of items (ingredients are always shown this way, even single items).
    Tag(HolderSet),
    /// A dye applied to a target (dye recipes).
    Dyed {
        /// The dye.
        dye: Box<SlotDisplay>,
        /// The dyed item.
        target: Box<SlotDisplay>,
    },
    /// The result of a smithing trim.
    SmithingTrim {
        /// The trimmed item.
        base: Box<SlotDisplay>,
        /// The trim material.
        material: Box<SlotDisplay>,
        /// The trim pattern.
        pattern: TrimPatternRef,
    },
    /// An input with the item it leaves behind.
    WithRemainder {
        /// The input.
        input: Box<SlotDisplay>,
        /// The remainder.
        remainder: Box<SlotDisplay>,
    },
    /// Several displays, cycling.
    Composite(Vec<SlotDisplay>),
}

impl SlotDisplay {
    /// The type id.
    pub const fn type_id(&self) -> i32 {
        use slot_display_type as t;
        match self {
            Self::Empty => t::EMPTY,
            Self::AnyFuel => t::ANY_FUEL,
            Self::WithAnyPotion(_) => t::WITH_ANY_POTION,
            Self::OnlyWithComponent { .. } => t::ONLY_WITH_COMPONENT,
            Self::Item(_) => t::ITEM,
            Self::ItemStack(_) => t::ITEM_STACK,
            Self::Tag(_) => t::TAG,
            Self::Dyed { .. } => t::DYED,
            Self::SmithingTrim { .. } => t::SMITHING_TRIM,
            Self::WithRemainder { .. } => t::WITH_REMAINDER,
            Self::Composite(_) => t::COMPOSITE,
        }
    }

    fn decode_at(input: &mut &[u8], depth: usize) -> Result<Self, DecodeError> {
        use slot_display_type as t;
        if depth > MAX_DISPLAY_DEPTH {
            return Err(DecodeError::InvalidValue {
                what: "slot display nesting",
                value: i64::try_from(depth).unwrap_or(i64::MAX),
            });
        }
        let inner = |input: &mut &[u8]| Self::decode_at(input, depth + 1).map(Box::new);
        Ok(match VarInt::decode(input)?.0 {
            t::EMPTY => Self::Empty,
            t::ANY_FUEL => Self::AnyFuel,
            t::WITH_ANY_POTION => Self::WithAnyPotion(inner(input)?),
            t::ONLY_WITH_COMPONENT => Self::OnlyWithComponent {
                source: inner(input)?,
                component: VarInt::decode(input)?.0,
            },
            t::ITEM => Self::Item(VarInt::decode(input)?.0),
            t::ITEM_STACK => Self::ItemStack(EncodedStackTemplate::decode(input)?),
            t::TAG => Self::Tag(HolderSet::decode(input)?),
            t::DYED => Self::Dyed {
                dye: inner(input)?,
                target: inner(input)?,
            },
            t::SMITHING_TRIM => Self::SmithingTrim {
                base: inner(input)?,
                material: inner(input)?,
                pattern: TrimPatternRef::decode(input)?,
            },
            t::WITH_REMAINDER => Self::WithRemainder {
                input: inner(input)?,
                remainder: inner(input)?,
            },
            t::COMPOSITE => {
                let count = read_length(input)?;
                let mut contents = Vec::with_capacity(count);
                for _ in 0..count {
                    contents.push(Self::decode_at(input, depth + 1)?);
                }
                Self::Composite(contents)
            }
            other => {
                return Err(DecodeError::InvalidValue {
                    what: "slot display type",
                    value: other.into(),
                });
            }
        })
    }
}

impl Encode for SlotDisplay {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.type_id()).encode(out)?;
        match self {
            Self::Empty | Self::AnyFuel => Ok(()),
            Self::WithAnyPotion(inner) => inner.encode(out),
            Self::OnlyWithComponent { source, component } => {
                source.encode(out)?;
                VarInt(*component).encode(out)
            }
            Self::Item(item) => VarInt(*item).encode(out),
            Self::ItemStack(stack) => stack.encode(out),
            Self::Tag(set) => set.encode(out),
            Self::Dyed { dye, target } => {
                dye.encode(out)?;
                target.encode(out)
            }
            Self::SmithingTrim {
                base,
                material,
                pattern,
            } => {
                base.encode(out)?;
                material.encode(out)?;
                pattern.encode(out)
            }
            Self::WithRemainder { input, remainder } => {
                input.encode(out)?;
                remainder.encode(out)
            }
            Self::Composite(contents) => contents.encode(out),
        }
    }
}

impl Decode for SlotDisplay {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Self::decode_at(input, 0)
    }
}

/// `minecraft:recipe_display` type ids (registration order).
pub mod recipe_display_type {
    #![allow(missing_docs)] // named after the vanilla types
    pub const CRAFTING_SHAPELESS: i32 = 0;
    pub const CRAFTING_SHAPED: i32 = 1;
    pub const FURNACE: i32 = 2;
    pub const STONECUTTER: i32 = 3;
    pub const SMITHING: i32 = 4;
}

/// How the recipe book shows a recipe (`RecipeDisplay.STREAM_CODEC`): a `VarInt` type id (see
/// [`recipe_display_type`]) and the type's fields.
// Built once per recipe and shared by every player; boxing the slots would only add
// indirection.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum RecipeDisplay {
    /// A shapeless crafting recipe.
    CraftingShapeless {
        /// Ingredients.
        ingredients: Vec<SlotDisplay>,
        /// Result.
        result: SlotDisplay,
        /// Crafting station.
        station: SlotDisplay,
    },
    /// A shaped crafting recipe.
    CraftingShaped {
        /// Pattern width.
        width: i32,
        /// Pattern height.
        height: i32,
        /// `width × height` cells, row by row.
        ingredients: Vec<SlotDisplay>,
        /// Result.
        result: SlotDisplay,
        /// Crafting station.
        station: SlotDisplay,
    },
    /// A cooking recipe (furnace, blast furnace, smoker, campfire).
    Furnace {
        /// Ingredient.
        ingredient: SlotDisplay,
        /// Fuel.
        fuel: SlotDisplay,
        /// Result.
        result: SlotDisplay,
        /// Station.
        station: SlotDisplay,
        /// Cooking time in ticks.
        duration: i32,
        /// Experience.
        experience: f32,
    },
    /// A stonecutter recipe.
    Stonecutter {
        /// Input.
        input: SlotDisplay,
        /// Result.
        result: SlotDisplay,
        /// Station.
        station: SlotDisplay,
    },
    /// A smithing recipe.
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

impl RecipeDisplay {
    /// The type id.
    pub const fn type_id(&self) -> i32 {
        use recipe_display_type as t;
        match self {
            Self::CraftingShapeless { .. } => t::CRAFTING_SHAPELESS,
            Self::CraftingShaped { .. } => t::CRAFTING_SHAPED,
            Self::Furnace { .. } => t::FURNACE,
            Self::Stonecutter { .. } => t::STONECUTTER,
            Self::Smithing { .. } => t::SMITHING,
        }
    }

    /// The result display.
    pub const fn result(&self) -> &SlotDisplay {
        match self {
            Self::CraftingShapeless { result, .. }
            | Self::CraftingShaped { result, .. }
            | Self::Furnace { result, .. }
            | Self::Stonecutter { result, .. }
            | Self::Smithing { result, .. } => result,
        }
    }
}

impl Encode for RecipeDisplay {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.type_id()).encode(out)?;
        match self {
            Self::CraftingShapeless {
                ingredients,
                result,
                station,
            } => {
                ingredients.encode(out)?;
                result.encode(out)?;
                station.encode(out)
            }
            Self::CraftingShaped {
                width,
                height,
                ingredients,
                result,
                station,
            } => {
                VarInt(*width).encode(out)?;
                VarInt(*height).encode(out)?;
                ingredients.encode(out)?;
                result.encode(out)?;
                station.encode(out)
            }
            Self::Furnace {
                ingredient,
                fuel,
                result,
                station,
                duration,
                experience,
            } => {
                ingredient.encode(out)?;
                fuel.encode(out)?;
                result.encode(out)?;
                station.encode(out)?;
                VarInt(*duration).encode(out)?;
                experience.encode(out)
            }
            Self::Stonecutter {
                input,
                result,
                station,
            } => {
                input.encode(out)?;
                result.encode(out)?;
                station.encode(out)
            }
            Self::Smithing {
                template,
                base,
                addition,
                result,
                station,
            } => {
                template.encode(out)?;
                base.encode(out)?;
                addition.encode(out)?;
                result.encode(out)?;
                station.encode(out)
            }
        }
    }
}

impl Decode for RecipeDisplay {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        use recipe_display_type as t;
        let slot = SlotDisplay::decode;
        Ok(match VarInt::decode(input)?.0 {
            t::CRAFTING_SHAPELESS => Self::CraftingShapeless {
                ingredients: Vec::decode(input)?,
                result: slot(input)?,
                station: slot(input)?,
            },
            t::CRAFTING_SHAPED => Self::CraftingShaped {
                width: VarInt::decode(input)?.0,
                height: VarInt::decode(input)?.0,
                ingredients: Vec::decode(input)?,
                result: slot(input)?,
                station: slot(input)?,
            },
            t::FURNACE => Self::Furnace {
                ingredient: slot(input)?,
                fuel: slot(input)?,
                result: slot(input)?,
                station: slot(input)?,
                duration: VarInt::decode(input)?.0,
                experience: f32::decode(input)?,
            },
            t::STONECUTTER => Self::Stonecutter {
                input: slot(input)?,
                result: slot(input)?,
                station: slot(input)?,
            },
            t::SMITHING => Self::Smithing {
                template: slot(input)?,
                base: slot(input)?,
                addition: slot(input)?,
                result: slot(input)?,
                station: slot(input)?,
            },
            other => {
                return Err(DecodeError::InvalidValue {
                    what: "recipe display type",
                    value: other.into(),
                });
            }
        })
    }
}

/// One recipe book entry (`RecipeDisplayEntry.STREAM_CODEC`).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct RecipeDisplayEntry {
    /// Display id (index of the display in the server's display list).
    pub id: VarInt,
    /// The display.
    pub display: RecipeDisplay,
    /// Recipe book group, if any.
    pub group: OptionalVarInt,
    /// `minecraft:recipe_book_category` registry id.
    pub category: VarInt,
    /// The placement ingredients (absent for special recipes); the client uses them to tell
    /// whether the recipe is craftable from its inventory.
    pub crafting_requirements: Option<Vec<HolderSet>>,
}

/// `RecipeBookType` (written with `writeEnum`; an ordinal out of range is a decode error).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecipeBookType {
    /// 0.
    Crafting,
    /// 1.
    Furnace,
    /// 2.
    BlastFurnace,
    /// 3.
    Smoker,
}

impl RecipeBookType {
    /// The ordinal.
    pub const fn ordinal(self) -> i32 {
        match self {
            Self::Crafting => 0,
            Self::Furnace => 1,
            Self::BlastFurnace => 2,
            Self::Smoker => 3,
        }
    }
}

impl Encode for RecipeBookType {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), EncodeError> {
        VarInt(self.ordinal()).encode(out)
    }
}

impl Decode for RecipeBookType {
    fn decode(input: &mut &[u8]) -> Result<Self, DecodeError> {
        Ok(match VarInt::decode(input)?.0 {
            0 => Self::Crafting,
            1 => Self::Furnace,
            2 => Self::BlastFurnace,
            3 => Self::Smoker,
            other => {
                return Err(DecodeError::InvalidValue {
                    what: "recipe book type",
                    value: other.into(),
                });
            }
        })
    }
}

// =============================================================================================
// Serverbound
// =============================================================================================

/// `minecraft:place_recipe`: the player clicked a recipe in the book.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::PLACE_RECIPE)]
pub struct PlaceRecipe {
    /// The menu.
    pub container_id: VarInt,
    /// Display id.
    pub recipe: VarInt,
    /// Shift held: place as many as possible.
    pub use_max_items: bool,
}

/// `minecraft:recipe_book_change_settings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::RECIPE_BOOK_CHANGE_SETTINGS)]
pub struct RecipeBookChangeSettings {
    /// Which book.
    pub book_type: RecipeBookType,
    /// The book is open.
    pub is_open: bool,
    /// Only craftable recipes are shown.
    pub is_filtering: bool,
}

/// `minecraft:recipe_book_seen_recipe`: the player looked at a highlighted recipe.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = sb::RECIPE_BOOK_SEEN_RECIPE)]
pub struct RecipeBookSeenRecipe {
    /// Display id.
    pub recipe: VarInt,
}

// =============================================================================================
// Clientbound
// =============================================================================================

/// `minecraft:place_ghost_recipe`: the ghost items of a recipe that could not be placed.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::PLACE_GHOST_RECIPE)]
pub struct PlaceGhostRecipe {
    /// The menu.
    pub container_id: VarInt,
    /// The recipe's display.
    pub display: RecipeDisplay,
}

/// Flags of a [`RecipeBookAddEntry`].
pub mod recipe_book_flags {
    /// Show a toast.
    pub const NOTIFICATION: u8 = 1;
    /// Highlight the recipe in the book.
    pub const HIGHLIGHT: u8 = 2;
}

/// One entry of [`RecipeBookAdd`].
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct RecipeBookAddEntry {
    /// The recipe.
    pub contents: RecipeDisplayEntry,
    /// See [`recipe_book_flags`].
    pub flags: u8,
}

/// `minecraft:recipe_book_add`: recipes the player knows.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::RECIPE_BOOK_ADD)]
pub struct RecipeBookAdd {
    /// The recipes.
    pub entries: Vec<RecipeBookAddEntry>,
    /// Replace the whole book (join) instead of adding.
    pub replace: bool,
}

/// `minecraft:recipe_book_remove`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode, Packet)]
#[packet(id = cb::RECIPE_BOOK_REMOVE)]
pub struct RecipeBookRemove {
    /// Display ids.
    pub recipes: Vec<VarInt>,
}

/// The settings of one book type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Encode, Decode)]
pub struct RecipeBookTypeSettings {
    /// The book is open.
    pub open: bool,
    /// Only craftable recipes are shown.
    pub filtering: bool,
}

/// `minecraft:recipe_book_settings`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Encode, Decode, Packet)]
#[packet(id = cb::RECIPE_BOOK_SETTINGS)]
pub struct RecipeBookSettings {
    /// Crafting table and inventory.
    pub crafting: RecipeBookTypeSettings,
    /// Furnace.
    pub furnace: RecipeBookTypeSettings,
    /// Blast furnace.
    pub blast_furnace: RecipeBookTypeSettings,
    /// Smoker.
    pub smoker: RecipeBookTypeSettings,
}

/// One recipe property set of [`UpdateRecipes`] (`RecipePropertySet`), e.g.
/// `minecraft:furnace_input`.
#[derive(Debug, Clone, PartialEq, Eq, Encode, Decode)]
pub struct PropertySet {
    /// The set's key.
    pub key: Identifier,
    /// Item registry ids (a set in vanilla: the order is unspecified).
    pub items: Vec<VarInt>,
}

/// One stonecutter recipe of [`UpdateRecipes`] (`SelectableRecipe.SingleInputEntry`, sent
/// without the recipe).
#[derive(Debug, Clone, PartialEq, Encode, Decode)]
pub struct StonecutterEntry {
    /// The input ingredient.
    pub input: HolderSet,
    /// The result display.
    pub display: SlotDisplay,
}

/// `minecraft:update_recipes`: the property sets (a map in vanilla: the order is unspecified)
/// and the stonecutter recipes in recipe order.
#[derive(Debug, Clone, PartialEq, Encode, Decode, Packet)]
#[packet(id = cb::UPDATE_RECIPES)]
pub struct UpdateRecipes {
    /// Property sets.
    pub property_sets: Vec<PropertySet>,
    /// Stonecutter recipes.
    pub stonecutter: Vec<StonecutterEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decode_exact;
    use crate::packets::play::Serverbound;
    use crate::{Packet, encode_packet};
    use proptest::prelude::*;
    use std::fmt::Debug;

    fn enc<T: Encode>(value: &T) -> Vec<u8> {
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        out
    }

    fn round_trip<T: Encode + Decode + PartialEq + Debug>(value: &T) -> Vec<u8> {
        let bytes = enc(value);
        assert_eq!(&decode_exact::<T>(&bytes).unwrap(), value);
        bytes
    }

    fn serverbound<T: Encode + Packet>(packet: &T) -> Serverbound {
        Serverbound::decode_packet(&encode_packet(packet).unwrap()).unwrap()
    }

    fn id(path: &str) -> Identifier {
        Identifier::minecraft(path).unwrap()
    }

    fn tag(path: &str) -> SlotDisplay {
        SlotDisplay::Tag(HolderSet::Named(id(path)))
    }

    /// Every slot display kind once.
    fn every_slot_display() -> SlotDisplay {
        SlotDisplay::Composite(vec![
            SlotDisplay::Empty,
            SlotDisplay::AnyFuel,
            SlotDisplay::WithAnyPotion(Box::new(SlotDisplay::Item(5))),
            SlotDisplay::OnlyWithComponent {
                source: Box::new(tag("dyes")),
                component: 40,
            },
            SlotDisplay::ItemStack(EncodedStackTemplate::bare(7, 3)),
            SlotDisplay::Tag(HolderSet::Direct(vec![1, 2, 300])),
            SlotDisplay::Dyed {
                dye: Box::new(SlotDisplay::Item(1)),
                target: Box::new(SlotDisplay::Item(2)),
            },
            SlotDisplay::SmithingTrim {
                base: Box::new(SlotDisplay::Item(3)),
                material: Box::new(SlotDisplay::Item(4)),
                pattern: TrimPatternRef::Registry(2),
            },
            SlotDisplay::SmithingTrim {
                base: Box::new(SlotDisplay::Empty),
                material: Box::new(SlotDisplay::Empty),
                pattern: TrimPatternRef::Direct(Box::new(TrimPattern {
                    asset_id: id("coast"),
                    description: TextComponent::text("Coast"),
                    decal: true,
                })),
            },
            SlotDisplay::WithRemainder {
                input: Box::new(SlotDisplay::Item(8)),
                remainder: Box::new(SlotDisplay::Item(9)),
            },
        ])
    }

    fn every_recipe_display() -> Vec<RecipeDisplay> {
        let station = || SlotDisplay::Item(300);
        vec![
            RecipeDisplay::CraftingShapeless {
                ingredients: vec![tag("planks"), every_slot_display()],
                result: SlotDisplay::ItemStack(EncodedStackTemplate::bare(10, 4)),
                station: station(),
            },
            RecipeDisplay::CraftingShaped {
                width: 2,
                height: 1,
                ingredients: vec![tag("planks"), SlotDisplay::Empty],
                result: SlotDisplay::Item(11),
                station: station(),
            },
            RecipeDisplay::Furnace {
                ingredient: tag("iron_ores"),
                fuel: SlotDisplay::AnyFuel,
                result: SlotDisplay::Item(12),
                station: station(),
                duration: 200,
                experience: 0.7,
            },
            RecipeDisplay::Stonecutter {
                input: tag("stone"),
                result: SlotDisplay::Item(13),
                station: station(),
            },
            RecipeDisplay::Smithing {
                template: SlotDisplay::Item(1),
                base: SlotDisplay::Item(2),
                addition: SlotDisplay::Item(3),
                result: SlotDisplay::Item(4),
                station: station(),
            },
        ]
    }

    #[test]
    fn slot_displays_round_trip_and_tag_layout() {
        round_trip(&every_slot_display());
        // A named tag: type 6, VarInt 0, identifier.
        let bytes = round_trip(&tag("planks"));
        assert_eq!(bytes[..3], [6, 0, 16]);
        // A direct set: n + 1, then the ids.
        assert_eq!(
            round_trip(&SlotDisplay::Tag(HolderSet::Direct(vec![1, 2]))),
            [6, 3, 1, 2]
        );
        // Item stack template: item, count, empty patch.
        assert_eq!(
            round_trip(&SlotDisplay::ItemStack(EncodedStackTemplate::bare(7, 3))),
            [5, 7, 3, 0, 0]
        );
        assert!(decode_exact::<SlotDisplay>(&[11]).is_err());
    }

    #[test]
    fn deep_slot_displays_are_rejected() {
        // `with_any_potion` nested beyond the limit.
        let mut bytes =
            vec![u8::try_from(slot_display_type::WITH_ANY_POTION).unwrap(); MAX_DISPLAY_DEPTH + 2];
        bytes.push(0);
        assert!(decode_exact::<SlotDisplay>(&bytes).is_err());
        let mut ok =
            vec![u8::try_from(slot_display_type::WITH_ANY_POTION).unwrap(); MAX_DISPLAY_DEPTH];
        ok.push(0);
        assert!(decode_exact::<SlotDisplay>(&ok).is_ok());
    }

    #[test]
    fn recipe_displays_round_trip() {
        for display in every_recipe_display() {
            let bytes = round_trip(&display);
            assert_eq!(i32::from(bytes[0]), display.type_id());
        }
        let furnace = &every_recipe_display()[2];
        assert_eq!(furnace.result(), &SlotDisplay::Item(12));
        assert!(decode_exact::<RecipeDisplay>(&[5]).is_err());
    }

    #[test]
    fn recipe_book_add_layout() {
        let entry = RecipeDisplayEntry {
            id: VarInt(3),
            display: RecipeDisplay::Stonecutter {
                input: SlotDisplay::Empty,
                result: SlotDisplay::Empty,
                station: SlotDisplay::Empty,
            },
            group: OptionalVarInt(Some(0)),
            category: VarInt(10),
            crafting_requirements: Some(vec![HolderSet::Direct(vec![1])]),
        };
        let packet = RecipeBookAdd {
            entries: vec![RecipeBookAddEntry {
                contents: entry.clone(),
                flags: recipe_book_flags::HIGHLIGHT,
            }],
            replace: true,
        };
        assert_eq!(
            round_trip(&packet),
            [1, 3, 3, 0, 0, 0, 1, 10, 1, 1, 2, 1, 2, 1]
        );
        let special = RecipeDisplayEntry {
            group: OptionalVarInt(None),
            crafting_requirements: None,
            ..entry
        };
        assert_eq!(round_trip(&special)[5..], [0, 10, 0]);
        let empty = RecipeBookAdd {
            entries: Vec::new(),
            replace: true,
        };
        assert_eq!(round_trip(&empty), [0, 1]);
    }

    #[test]
    fn recipe_book_and_ghost_packets() {
        assert_eq!(
            round_trip(&RecipeBookRemove {
                recipes: vec![VarInt(1), VarInt(300)],
            }),
            [2, 1, 0xAC, 0x02]
        );
        let settings = RecipeBookSettings {
            crafting: RecipeBookTypeSettings {
                open: true,
                filtering: false,
            },
            smoker: RecipeBookTypeSettings {
                open: false,
                filtering: true,
            },
            ..RecipeBookSettings::default()
        };
        assert_eq!(round_trip(&settings), [1, 0, 0, 0, 0, 0, 0, 1]);
        for display in every_recipe_display() {
            round_trip(&PlaceGhostRecipe {
                container_id: VarInt(1),
                display,
            });
        }
    }

    #[test]
    fn update_recipes_layout() {
        let packet = UpdateRecipes {
            property_sets: vec![PropertySet {
                key: id("furnace_input"),
                items: vec![VarInt(1), VarInt(2)],
            }],
            stonecutter: vec![StonecutterEntry {
                input: HolderSet::Direct(vec![1]),
                display: SlotDisplay::ItemStack(EncodedStackTemplate::bare(2, 2)),
            }],
        };
        let bytes = round_trip(&packet);
        assert_eq!(bytes[0], 1);
        let tail = &bytes[bytes.len() - 8..];
        assert_eq!(tail, [1, 2, 1, 5, 2, 2, 0, 0]);
    }

    #[test]
    fn serverbound_recipe_packets() {
        let place = PlaceRecipe {
            container_id: VarInt(0),
            recipe: VarInt(1745),
            use_max_items: true,
        };
        assert_eq!(round_trip(&place), [0, 0xD1, 0x0D, 1]);
        assert_eq!(serverbound(&place), Serverbound::PlaceRecipe(place));
        let settings = RecipeBookChangeSettings {
            book_type: RecipeBookType::Smoker,
            is_open: true,
            is_filtering: true,
        };
        assert_eq!(round_trip(&settings), [3, 1, 1]);
        assert_eq!(
            serverbound(&settings),
            Serverbound::RecipeBookChangeSettings(settings)
        );
        assert!(decode_exact::<RecipeBookChangeSettings>(&[4, 0, 0]).is_err());
        let seen = RecipeBookSeenRecipe { recipe: VarInt(7) };
        assert_eq!(round_trip(&seen), [7]);
        assert_eq!(serverbound(&seen), Serverbound::RecipeBookSeenRecipe(seen));
    }

    fn arb_slot_display() -> impl Strategy<Value = SlotDisplay> {
        let leaf = prop_oneof![
            Just(SlotDisplay::Empty),
            Just(SlotDisplay::AnyFuel),
            (0..1700i32).prop_map(SlotDisplay::Item),
            (0..1700i32, 1..100i32).prop_map(|(item, count)| SlotDisplay::ItemStack(
                EncodedStackTemplate::bare(item, count)
            )),
            "[a-z_]{1,12}".prop_map(|path| SlotDisplay::Tag(HolderSet::Named(id(&path)))),
            proptest::collection::vec(0..1700i32, 0..4)
                .prop_map(|ids| SlotDisplay::Tag(HolderSet::Direct(ids))),
        ];
        leaf.prop_recursive(3, 16, 4, |inner| {
            prop_oneof![
                inner
                    .clone()
                    .prop_map(|d| SlotDisplay::WithAnyPotion(Box::new(d))),
                (inner.clone(), 0..122i32).prop_map(|(d, component)| {
                    SlotDisplay::OnlyWithComponent {
                        source: Box::new(d),
                        component,
                    }
                }),
                (inner.clone(), inner.clone()).prop_map(|(a, b)| SlotDisplay::WithRemainder {
                    input: Box::new(a),
                    remainder: Box::new(b),
                }),
                proptest::collection::vec(inner, 0..4).prop_map(SlotDisplay::Composite),
            ]
        })
    }

    proptest! {
        #[test]
        fn slot_display_round_trip(display in arb_slot_display()) {
            prop_assert_eq!(decode_exact::<SlotDisplay>(&enc(&display)).unwrap(), display);
        }

        #[test]
        fn shaped_display_round_trip(
            width in 1..4i32,
            height in 1..4i32,
            cells in proptest::collection::vec(arb_slot_display(), 1..9),
            group in proptest::option::of(0..113i32),
            category in 0..13i32,
        ) {
            let entry = RecipeDisplayEntry {
                id: VarInt(width * height),
                display: RecipeDisplay::CraftingShaped {
                    width,
                    height,
                    ingredients: cells,
                    result: SlotDisplay::Item(1),
                    station: SlotDisplay::Item(2),
                },
                group: OptionalVarInt(group),
                category: VarInt(category),
                crafting_requirements: None,
            };
            prop_assert_eq!(decode_exact::<RecipeDisplayEntry>(&enc(&entry)).unwrap(), entry);
        }
    }
}
