//! Data component values: one schema per type drives the NBT, JSON, wire and hash codecs (D17).
//!
//! * [`ComponentType`] is a `minecraft:data_component_type` registry id (123 types; the
//!   registry order is the network id).
//! * [`ComponentValue`] holds a decoded value. Scalars are stored inline; structured values are
//!   `Arc`-shared, so cloning a stack or a default map is cheap and equality short-circuits on
//!   shared values.
//! * Each type has a [`Spec`] (its codec family). Structured types dispatch on the value's
//!   variant to the record's own [`Codec`] and [`Wire`] implementations.
//!
//! # Adding a type
//!
//! Every one of the 123 types has a schema. To model a new or changed type:
//!
//! 1. add the value type with its [`Codec`] and [`Wire`] in its own file;
//! 2. add a `ComponentValue` variant holding `Arc<ThatType>`;
//! 3. set the type's arm in [`spec`] to `Spec::Structured`, and add one arm to each of
//!    `decode_structured`, `read_structured`, `encode_structured` and `write_structured` below.
//!
//! [`Spec::Raw`] remains for a type without a schema: its item defaults would be kept as
//! [`ComponentValue::Raw`] (a [`Dyn`] tree, so every default still decodes and re-encodes to
//! JSON), while a stack read from disk or the network that carries one fails with an
//! [`ErrorKind::Unsupported`](crate::codec::ErrorKind) error, which the caller turns into a
//! locked slot (D19). No 26.3 type uses it.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use plank_types::Identifier;

use crate::codec::{Codec, Error, Result, Rgb, check_float, check_int, sized_list};
use crate::ops::{NbtOps, Ops};
use crate::raw::Dyn;
use crate::registry::{
    BannerPatterns, BlockEntityTypes, EntityTypes, Holder, HolderSet, Instruments, TrimMaterials,
};
use crate::stack::ItemStackTemplate;
use crate::wire::{List, Reader, Same, Wire, WireAs, Writer};

pub mod attribute;
pub mod book;
pub mod consume;
pub mod container;
pub mod deep;
pub mod dispense;
pub mod equippable;
pub mod firework;
pub mod nbt;
pub mod potion;
pub mod predicate;
pub mod profile;
pub mod records;
pub mod scalar;
pub mod text;
pub mod tool;

use attribute::ItemAttributeModifiers;
use book::{WritableBookContent, WrittenBookContent};
use consume::{Consumable, DeathProtection, FoodProperties};
use container::{ContainerContents, ProjectilesWire};
use deep::{ArmorTrim, BannerLayer, BlocksAttacks, KineticWeapon, PiercingWeapon, Weapon};
use dispense::DispenseBehaviorHolder;
use equippable::Equippable;
use firework::{FireworkExplosion, Fireworks};
use nbt::{
    BeeOccupant, ContainerLoot, CustomData, DebugStickState, MapDecorations, TypedData,
    read_as_nbt, write_as_nbt,
};
use potion::{PotionContents, StewEffect};
use predicate::AdventurePredicate;
use records::{
    AttackRange, BlockStateProperties, BrewingFuel, Compostable, CookingFuel, CustomModelData,
    DamageResistant, Enchantable, Enchantments, InstrumentDirect, LodestoneTracker, MobVisibility,
    PotDecorations, Repairable, SignText, SoundHolder, SwingAnimation, TooltipDisplay,
    TrimMaterialDirect, UseCooldown, UseEffects, VillagerFood,
};
use scalar::{
    AxolotlVariant, DyeColor, EnumTable, FoxVariant, HorseVariant, LlamaVariant, MapPostProcessing,
    MooshroomVariant, ParrotVariant, RabbitVariant, Rarity, SalmonSize, TropicalFishPattern,
};
use text::Text;
use tool::Tool;

// =============================================================================================
// Component types
// =============================================================================================

/// A data component type: its `minecraft:data_component_type` network id.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ComponentType(u8);

/// Number of component types in the canonical 26.4 tables.
pub const COMPONENT_TYPE_COUNT: usize = 123;

macro_rules! component_types {
    ($($name:ident = $id:literal, $key:literal;)*) => {
        impl ComponentType {
            $(
                #[doc = concat!("`", $key, "`.")]
                pub const $name: Self = Self($id);
            )*
        }

        /// Identifiers in network id order.
        const NAMES: [&str; COMPONENT_TYPE_COUNT] = [$($key),*];
    };
}

component_types! {
    CUSTOM_DATA = 0, "minecraft:custom_data";
    MAX_STACK_SIZE = 1, "minecraft:max_stack_size";
    MAX_DAMAGE = 2, "minecraft:max_damage";
    DAMAGE = 3, "minecraft:damage";
    UNBREAKABLE = 4, "minecraft:unbreakable";
    USE_EFFECTS = 5, "minecraft:use_effects";
    CUSTOM_NAME = 6, "minecraft:custom_name";
    MINIMUM_ATTACK_CHARGE = 7, "minecraft:minimum_attack_charge";
    DAMAGE_TYPE = 8, "minecraft:damage_type";
    ITEM_NAME = 9, "minecraft:item_name";
    ITEM_MODEL = 10, "minecraft:item_model";
    LORE = 11, "minecraft:lore";
    RARITY = 12, "minecraft:rarity";
    ENCHANTMENTS = 13, "minecraft:enchantments";
    CAN_PLACE_ON = 14, "minecraft:can_place_on";
    CAN_BREAK = 15, "minecraft:can_break";
    ATTRIBUTE_MODIFIERS = 16, "minecraft:attribute_modifiers";
    CUSTOM_MODEL_DATA = 17, "minecraft:custom_model_data";
    TOOLTIP_DISPLAY = 18, "minecraft:tooltip_display";
    REPAIR_COST = 19, "minecraft:repair_cost";
    CREATIVE_SLOT_LOCK = 20, "minecraft:creative_slot_lock";
    ENCHANTMENT_GLINT_OVERRIDE = 21, "minecraft:enchantment_glint_override";
    INTANGIBLE_PROJECTILE = 22, "minecraft:intangible_projectile";
    FOOD = 23, "minecraft:food";
    CONSUMABLE = 24, "minecraft:consumable";
    USE_REMAINDER = 25, "minecraft:use_remainder";
    USE_COOLDOWN = 26, "minecraft:use_cooldown";
    DAMAGE_RESISTANT = 27, "minecraft:damage_resistant";
    TOOL = 28, "minecraft:tool";
    WEAPON = 29, "minecraft:weapon";
    ATTACK_RANGE = 30, "minecraft:attack_range";
    ENCHANTABLE = 31, "minecraft:enchantable";
    EQUIPPABLE = 32, "minecraft:equippable";
    REPAIRABLE = 33, "minecraft:repairable";
    GLIDER = 34, "minecraft:glider";
    TOOLTIP_STYLE = 35, "minecraft:tooltip_style";
    DEATH_PROTECTION = 36, "minecraft:death_protection";
    BLOCKS_ATTACKS = 37, "minecraft:blocks_attacks";
    PIERCING_WEAPON = 38, "minecraft:piercing_weapon";
    KINETIC_WEAPON = 39, "minecraft:kinetic_weapon";
    ATTACK_ANIMATION = 40, "minecraft:attack_animation";
    INTERACT_ANIMATION = 41, "minecraft:interact_animation";
    ADDITIONAL_TRADE_COST = 42, "minecraft:additional_trade_cost";
    BLOCK_TRANSFORMER = 43, "minecraft:block_transformer";
    VILLAGER_FOOD = 44, "minecraft:villager_food";
    DISPENSE_BEHAVIOR = 45, "minecraft:dispense_behavior";
    STORED_ENCHANTMENTS = 46, "minecraft:stored_enchantments";
    DYE = 47, "minecraft:dye";
    DYED_COLOR = 48, "minecraft:dyed_color";
    MAP_ID = 49, "minecraft:map_id";
    MAP_DECORATIONS = 50, "minecraft:map_decorations";
    MAP_POST_PROCESSING = 51, "minecraft:map_post_processing";
    CHARGED_PROJECTILES = 52, "minecraft:charged_projectiles";
    BUNDLE_CONTENTS = 53, "minecraft:bundle_contents";
    POTION_CONTENTS = 54, "minecraft:potion_contents";
    POTION_DURATION_SCALE = 55, "minecraft:potion_duration_scale";
    SUSPICIOUS_STEW_EFFECTS = 56, "minecraft:suspicious_stew_effects";
    WRITABLE_BOOK_CONTENT = 57, "minecraft:writable_book_content";
    WRITTEN_BOOK_CONTENT = 58, "minecraft:written_book_content";
    TRIM = 59, "minecraft:trim";
    DEBUG_STICK_STATE = 60, "minecraft:debug_stick_state";
    ENTITY_DATA = 61, "minecraft:entity_data";
    BUCKET_ENTITY_DATA = 62, "minecraft:bucket_entity_data";
    BLOCK_ENTITY_DATA = 63, "minecraft:block_entity_data";
    INSTRUMENT = 64, "minecraft:instrument";
    PROVIDES_TRIM_MATERIAL = 65, "minecraft:provides_trim_material";
    OMINOUS_BOTTLE_AMPLIFIER = 66, "minecraft:ominous_bottle_amplifier";
    JUKEBOX_PLAYABLE = 67, "minecraft:jukebox_playable";
    PROVIDES_BANNER_PATTERNS = 68, "minecraft:provides_banner_patterns";
    RECIPES = 69, "minecraft:recipes";
    LODESTONE_TRACKER = 70, "minecraft:lodestone_tracker";
    FIREWORK_EXPLOSION = 71, "minecraft:firework_explosion";
    FIREWORKS = 72, "minecraft:fireworks";
    PROFILE = 73, "minecraft:profile";
    NOTE_BLOCK_SOUND = 74, "minecraft:note_block_sound";
    BANNER_PATTERNS = 75, "minecraft:banner_patterns";
    BASE_COLOR = 76, "minecraft:base_color";
    POT_DECORATIONS = 77, "minecraft:pot_decorations";
    CONTAINER = 78, "minecraft:container";
    BLOCK_STATE = 79, "minecraft:block_state";
    BEES = 80, "minecraft:bees";
    SULFUR_CUBE_CONTENT = 81, "minecraft:sulfur_cube_content";
    LOCK = 82, "minecraft:lock";
    CONTAINER_LOOT = 83, "minecraft:container_loot";
    BREAK_SOUND = 84, "minecraft:break_sound";
    COMPOSTABLE = 85, "minecraft:compostable";
    COOKING_FUEL = 86, "minecraft:cooking_fuel";
    BREWING_FUEL = 87, "minecraft:brewing_fuel";
    MOB_VISIBILITY = 88, "minecraft:mob_visibility";
    VILLAGER_VARIANT = 89, "minecraft:villager/variant";
    WOLF_VARIANT = 90, "minecraft:wolf/variant";
    WOLF_SOUND_VARIANT = 91, "minecraft:wolf/sound_variant";
    WOLF_COLLAR = 92, "minecraft:wolf/collar";
    FOX_VARIANT = 93, "minecraft:fox/variant";
    SALMON_SIZE = 94, "minecraft:salmon/size";
    PARROT_VARIANT = 95, "minecraft:parrot/variant";
    TROPICAL_FISH_PATTERN = 96, "minecraft:tropical_fish/pattern";
    TROPICAL_FISH_BASE_COLOR = 97, "minecraft:tropical_fish/base_color";
    TROPICAL_FISH_PATTERN_COLOR = 98, "minecraft:tropical_fish/pattern_color";
    MOOSHROOM_VARIANT = 99, "minecraft:mooshroom/variant";
    RABBIT_VARIANT = 100, "minecraft:rabbit/variant";
    PIG_VARIANT = 101, "minecraft:pig/variant";
    PIG_SOUND_VARIANT = 102, "minecraft:pig/sound_variant";
    COW_VARIANT = 103, "minecraft:cow/variant";
    COW_SOUND_VARIANT = 104, "minecraft:cow/sound_variant";
    CHICKEN_VARIANT = 105, "minecraft:chicken/variant";
    CHICKEN_SOUND_VARIANT = 106, "minecraft:chicken/sound_variant";
    ZOMBIE_NAUTILUS_VARIANT = 107, "minecraft:zombie_nautilus/variant";
    FROG_VARIANT = 108, "minecraft:frog/variant";
    HORSE_VARIANT = 109, "minecraft:horse/variant";
    PAINTING_VARIANT = 110, "minecraft:painting/variant";
    LLAMA_VARIANT = 111, "minecraft:llama/variant";
    AXOLOTL_VARIANT = 112, "minecraft:axolotl/variant";
    CAT_VARIANT = 113, "minecraft:cat/variant";
    CAT_SOUND_VARIANT = 114, "minecraft:cat/sound_variant";
    CAT_COLLAR = 115, "minecraft:cat/collar";
    SHEEP_COLOR = 116, "minecraft:sheep/color";
    SHULKER_COLOR = 117, "minecraft:shulker/color";
    PROVIDES_POTTERY_PATTERN = 118, "minecraft:provides_pottery_pattern";
    SIGN_TEXT_FRONT = 119, "minecraft:sign_text_front";
    SIGN_TEXT_BACK = 120, "minecraft:sign_text_back";
    WAXED = 121, "minecraft:waxed";
    CUSHION_COLOR = 122, "minecraft:cushion/color";
}

impl ComponentType {
    /// The type with network id `id`.
    pub fn from_raw(id: u32) -> Option<Self> {
        u8::try_from(id)
            .ok()
            .filter(|id| usize::from(*id) < COMPONENT_TYPE_COUNT)
            .map(Self)
    }

    /// The type named `name` (`minecraft:` may be omitted).
    pub fn from_name(name: &str) -> Option<Self> {
        let id = Identifier::parse(name).ok()?;
        NAMES
            .iter()
            .position(|n| *n == id.as_str())
            .and_then(|i| u8::try_from(i).ok())
            .map(Self)
    }

    /// The type named `name` when the running version knows it
    /// ([`plank_data::registry::id_in_version`]): a type only the other version has is unknown.
    pub fn from_name_in_version(name: &str) -> Option<Self> {
        let id = Identifier::parse(name).ok()?;
        let raw =
            plank_data::registry::id_in_version("minecraft:data_component_type", id.as_str())?;
        Self::from_raw(raw)
    }

    /// Every type in network id order.
    pub fn all() -> impl Iterator<Item = Self> {
        (0..COMPONENT_TYPE_COUNT).filter_map(|i| u8::try_from(i).ok().map(Self))
    }

    /// The network id.
    pub const fn raw(self) -> u8 {
        self.0
    }

    /// The identifier, e.g. `minecraft:max_stack_size`.
    pub fn name(self) -> &'static str {
        NAMES[usize::from(self.0)]
    }

    /// Whether the type has no persistent form (never saved, never in a creative patch,
    /// never hashed).
    pub const fn is_transient(self) -> bool {
        matches!(
            self,
            Self::CREATIVE_SLOT_LOCK | Self::ADDITIONAL_TRADE_COST | Self::MAP_POST_PROCESSING
        )
    }

    /// Whether the type has no stream codec of its own and travels as the network NBT of its
    /// persistent form.
    pub const fn is_nbt_on_wire(self) -> bool {
        matches!(
            self,
            Self::CUSTOM_DATA
                | Self::INTANGIBLE_PROJECTILE
                | Self::MAP_DECORATIONS
                | Self::DEBUG_STICK_STATE
                | Self::RECIPES
                | Self::LOCK
                | Self::CONTAINER_LOOT
                | Self::DISPENSE_BEHAVIOR
        )
    }

    /// Whether Plank has a schema for the type, so stacks carrying it can be decoded, sent and
    /// hashed (every 26.3 type).
    pub fn is_modelled(self) -> bool {
        !matches!(spec(self), Spec::Raw)
    }
}

impl fmt::Debug for ComponentType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Display for ComponentType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// `DataComponentType.CODEC`: the identifier.
impl Codec for ComponentType {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_string(self.name()))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let name = ops
            .get_string(value)
            .ok_or_else(|| Error::invalid("expected a component type"))?;
        Self::from_name_in_version(name)
            .ok_or_else(|| Error::invalid(format!("no component with type {name}")))
    }
}

/// `DataComponentType.STREAM_CODEC`: the network id.
impl Wire for ComponentType {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        let id = u32::from(self.0);
        let id = match w.translation() {
            Some(translation) => translation.map("minecraft:data_component_type", id)?,
            None => id,
        };
        w.var_int(id.cast_signed());
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let id = u32::try_from(r.var_int()?)
            .map_err(|_| Error::invalid("negative component type id"))?;
        let id = match r.translation() {
            Some(translation) => translation.map("minecraft:data_component_type", id)?,
            None => id,
        };
        Self::from_raw(id).ok_or_else(|| Error::invalid(format!("unknown component type id {id}")))
    }
}

// =============================================================================================
// Specs
// =============================================================================================

/// How an `Int` component is written on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntWire {
    /// `VAR_INT`.
    VarInt,
    /// `INT`.
    Int,
}

/// How a registry reference component is written on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefWire {
    /// `holderRegistry`: the id.
    Id,
    /// `holder` with an inline form Plank does not accept: the id plus one.
    IdPlusOne,
}

/// The codec family of a component type.
#[derive(Debug, Clone, Copy)]
pub enum Spec {
    /// `Unit`: `{}` on disk, nothing on the wire.
    Unit,
    /// An int in `min..=max`.
    Int(i32, i32, IntWire),
    /// An RGB int (`dyed_color`): also read from three floats, `INT` on the wire.
    Rgb,
    /// A float in `min..=max`, `FLOAT` on the wire.
    Float(f32, f32),
    /// A boolean.
    Bool,
    /// An identifier.
    Id,
    /// An enumeration (name on disk, id on the wire).
    Enum(&'static EnumTable),
    /// A reference into a registry.
    Ref(&'static str, RefWire),
    /// A structured value with its own codecs.
    Structured,
    /// A type without a schema: kept raw in the item defaults only (unused in 26.3).
    Raw,
}

/// The codec family of `ty`.
#[allow(clippy::too_many_lines)] // one arm per component type
pub fn spec(ty: ComponentType) -> Spec {
    use ComponentType as T;
    match ty {
        T::UNBREAKABLE
        | T::CREATIVE_SLOT_LOCK
        | T::INTANGIBLE_PROJECTILE
        | T::GLIDER
        | T::WAXED => Spec::Unit,
        T::MAX_STACK_SIZE => Spec::Int(1, 99, IntWire::VarInt),
        T::MAX_DAMAGE => Spec::Int(1, i32::MAX, IntWire::VarInt),
        T::DAMAGE | T::REPAIR_COST => Spec::Int(0, i32::MAX, IntWire::VarInt),
        T::ADDITIONAL_TRADE_COST | T::MAP_ID => Spec::Int(i32::MIN, i32::MAX, IntWire::VarInt),
        T::OMINOUS_BOTTLE_AMPLIFIER => Spec::Int(0, 4, IntWire::VarInt),
        T::DYED_COLOR => Spec::Rgb,
        T::MINIMUM_ATTACK_CHARGE => Spec::Float(0.0, 1.0),
        T::POTION_DURATION_SCALE => Spec::Float(0.0, f32::MAX),
        T::ENCHANTMENT_GLINT_OVERRIDE => Spec::Bool,
        T::ITEM_MODEL | T::TOOLTIP_STYLE | T::NOTE_BLOCK_SOUND => Spec::Id,
        T::RARITY => Spec::Enum(&Rarity::TABLE),
        T::DYE
        | T::BASE_COLOR
        | T::WOLF_COLLAR
        | T::TROPICAL_FISH_BASE_COLOR
        | T::TROPICAL_FISH_PATTERN_COLOR
        | T::CAT_COLLAR
        | T::SHEEP_COLOR
        | T::SHULKER_COLOR
        | T::CUSHION_COLOR => Spec::Enum(&DyeColor::TABLE),
        T::MAP_POST_PROCESSING => Spec::Enum(&MapPostProcessing::TABLE),
        T::FOX_VARIANT => Spec::Enum(&FoxVariant::TABLE),
        T::SALMON_SIZE => Spec::Enum(&SalmonSize::TABLE),
        T::PARROT_VARIANT => Spec::Enum(&ParrotVariant::TABLE),
        T::TROPICAL_FISH_PATTERN => Spec::Enum(&TropicalFishPattern::TABLE),
        T::MOOSHROOM_VARIANT => Spec::Enum(&MooshroomVariant::TABLE),
        T::RABBIT_VARIANT => Spec::Enum(&RabbitVariant::TABLE),
        T::HORSE_VARIANT => Spec::Enum(&HorseVariant::TABLE),
        T::LLAMA_VARIANT => Spec::Enum(&LlamaVariant::TABLE),
        T::AXOLOTL_VARIANT => Spec::Enum(&AxolotlVariant::TABLE),
        T::DAMAGE_TYPE => Spec::Ref("minecraft:damage_type", RefWire::Id),
        T::BLOCK_TRANSFORMER => Spec::Ref("minecraft:block_transformer", RefWire::Id),
        T::VILLAGER_VARIANT => Spec::Ref("minecraft:villager_type", RefWire::Id),
        T::WOLF_VARIANT => Spec::Ref("minecraft:wolf_variant", RefWire::Id),
        T::WOLF_SOUND_VARIANT => Spec::Ref("minecraft:wolf_sound_variant", RefWire::Id),
        T::PIG_VARIANT => Spec::Ref("minecraft:pig_variant", RefWire::Id),
        T::PIG_SOUND_VARIANT => Spec::Ref("minecraft:pig_sound_variant", RefWire::Id),
        T::COW_VARIANT => Spec::Ref("minecraft:cow_variant", RefWire::Id),
        T::COW_SOUND_VARIANT => Spec::Ref("minecraft:cow_sound_variant", RefWire::Id),
        T::CHICKEN_VARIANT => Spec::Ref("minecraft:chicken_variant", RefWire::Id),
        T::CHICKEN_SOUND_VARIANT => Spec::Ref("minecraft:chicken_sound_variant", RefWire::Id),
        T::ZOMBIE_NAUTILUS_VARIANT => Spec::Ref("minecraft:zombie_nautilus_variant", RefWire::Id),
        T::FROG_VARIANT => Spec::Ref("minecraft:frog_variant", RefWire::Id),
        T::CAT_VARIANT => Spec::Ref("minecraft:cat_variant", RefWire::Id),
        T::CAT_SOUND_VARIANT => Spec::Ref("minecraft:cat_sound_variant", RefWire::Id),
        T::PROVIDES_POTTERY_PATTERN => Spec::Ref("minecraft:decorated_pot_pattern", RefWire::Id),
        T::PAINTING_VARIANT => Spec::Ref("minecraft:painting_variant", RefWire::IdPlusOne),
        T::JUKEBOX_PLAYABLE => Spec::Ref("minecraft:jukebox_song", RefWire::IdPlusOne),
        T::CUSTOM_DATA
        | T::USE_EFFECTS
        | T::CUSTOM_NAME
        | T::ITEM_NAME
        | T::LORE
        | T::ENCHANTMENTS
        | T::CUSTOM_MODEL_DATA
        | T::TOOLTIP_DISPLAY
        | T::USE_COOLDOWN
        | T::DAMAGE_RESISTANT
        | T::ATTACK_RANGE
        | T::ENCHANTABLE
        | T::REPAIRABLE
        | T::ATTACK_ANIMATION
        | T::INTERACT_ANIMATION
        | T::VILLAGER_FOOD
        | T::STORED_ENCHANTMENTS
        | T::MAP_DECORATIONS
        | T::DEBUG_STICK_STATE
        | T::ENTITY_DATA
        | T::BUCKET_ENTITY_DATA
        | T::BLOCK_ENTITY_DATA
        | T::INSTRUMENT
        | T::PROVIDES_TRIM_MATERIAL
        | T::PROVIDES_BANNER_PATTERNS
        | T::RECIPES
        | T::LODESTONE_TRACKER
        | T::POT_DECORATIONS
        | T::BLOCK_STATE
        | T::BEES
        | T::SULFUR_CUBE_CONTENT
        | T::LOCK
        | T::CONTAINER_LOOT
        | T::BREAK_SOUND
        | T::COMPOSTABLE
        | T::COOKING_FUEL
        | T::BREWING_FUEL
        | T::MOB_VISIBILITY
        | T::SIGN_TEXT_FRONT
        | T::SIGN_TEXT_BACK
        | T::ATTRIBUTE_MODIFIERS
        | T::CAN_PLACE_ON
        | T::CAN_BREAK
        | T::FOOD
        | T::CONSUMABLE
        | T::USE_REMAINDER
        | T::TOOL
        | T::WEAPON
        | T::EQUIPPABLE
        | T::DEATH_PROTECTION
        | T::BLOCKS_ATTACKS
        | T::PIERCING_WEAPON
        | T::KINETIC_WEAPON
        | T::CHARGED_PROJECTILES
        | T::BUNDLE_CONTENTS
        | T::POTION_CONTENTS
        | T::SUSPICIOUS_STEW_EFFECTS
        | T::WRITABLE_BOOK_CONTENT
        | T::WRITTEN_BOOK_CONTENT
        | T::TRIM
        | T::FIREWORK_EXPLOSION
        | T::FIREWORKS
        | T::PROFILE
        | T::BANNER_PATTERNS
        | T::CONTAINER
        | T::DISPENSE_BEHAVIOR => Spec::Structured,
        _ => Spec::Raw,
    }
}

// =============================================================================================
// Values
// =============================================================================================

/// A decoded component value. Which variant a type uses follows from its [`Spec`].
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)] // variants are named after the value they hold
pub enum ComponentValue {
    /// [`Spec::Unit`].
    Unit,
    /// [`Spec::Int`] and [`Spec::Rgb`].
    Int(i32),
    /// [`Spec::Float`].
    Float(f32),
    /// [`Spec::Bool`].
    Bool(bool),
    /// [`Spec::Id`].
    Id(Identifier),
    /// [`Spec::Enum`]: the index in the type's [`EnumTable`].
    Enum(u8),
    /// [`Spec::Ref`]: the entry's network id in the type's registry.
    Ref(u32),
    /// `custom_name`, `item_name`.
    Text(Arc<Text>),
    /// `lore`.
    Lore(Arc<Vec<Text>>),
    /// `custom_data`, `bucket_entity_data`.
    Nbt(Arc<CustomData>),
    /// `entity_data`.
    EntityData(Arc<TypedData<EntityTypes>>),
    /// `block_entity_data`.
    BlockEntityData(Arc<TypedData<BlockEntityTypes>>),
    /// `bees`.
    Bees(Arc<Vec<BeeOccupant>>),
    UseEffects(Arc<UseEffects>),
    /// `enchantments`, `stored_enchantments`.
    Enchantments(Arc<Enchantments>),
    CustomModelData(Arc<CustomModelData>),
    TooltipDisplay(Arc<TooltipDisplay>),
    UseCooldown(Arc<UseCooldown>),
    DamageResistant(Arc<DamageResistant>),
    AttackRange(Arc<AttackRange>),
    Enchantable(Enchantable),
    Repairable(Arc<Repairable>),
    /// `attack_animation`, `interact_animation`.
    Swing(SwingAnimation),
    VillagerFood(VillagerFood),
    Compostable(Arc<Compostable>),
    CookingFuel(Arc<CookingFuel>),
    BrewingFuel(Arc<BrewingFuel>),
    MobVisibility(Arc<MobVisibility>),
    LodestoneTracker(Arc<LodestoneTracker>),
    BlockState(Arc<BlockStateProperties>),
    PotDecorations(Arc<PotDecorations>),
    /// `sulfur_cube_content`.
    SulfurCubeContent(Arc<ItemStackTemplate>),
    /// `sign_text_front`, `sign_text_back`.
    SignText(Arc<SignText>),
    MapDecorations(Arc<MapDecorations>),
    DebugStickState(Arc<DebugStickState>),
    /// `recipes`.
    Recipes(Arc<Vec<Identifier>>),
    ContainerLoot(Arc<ContainerLoot>),
    /// `lock` (an item predicate, kept raw: written back exactly, never hashed).
    Lock(Arc<Dyn>),
    /// `break_sound`.
    Sound(Arc<SoundHolder>),
    Instrument(Arc<Holder<Instruments, InstrumentDirect>>),
    /// `provides_trim_material`.
    TrimMaterial(Arc<Holder<TrimMaterials, TrimMaterialDirect>>),
    /// `provides_banner_patterns`.
    BannerPatternSet(Arc<HolderSet<BannerPatterns>>),
    /// `attribute_modifiers`.
    AttributeModifiers(Arc<ItemAttributeModifiers>),
    /// `can_place_on`, `can_break`.
    AdventurePredicate(Arc<AdventurePredicate>),
    Food(Arc<FoodProperties>),
    Consumable(Arc<Consumable>),
    /// `use_remainder`.
    UseRemainder(Arc<ItemStackTemplate>),
    Tool(Arc<Tool>),
    Weapon(Arc<Weapon>),
    Equippable(Arc<Equippable>),
    DeathProtection(Arc<DeathProtection>),
    BlocksAttacks(Arc<BlocksAttacks>),
    PiercingWeapon(Arc<PiercingWeapon>),
    KineticWeapon(Arc<KineticWeapon>),
    /// `charged_projectiles`.
    ChargedProjectiles(Arc<Vec<ItemStackTemplate>>),
    /// `bundle_contents`.
    BundleContents(Arc<container::BundleContents>),
    PotionContents(Arc<PotionContents>),
    /// `suspicious_stew_effects`.
    StewEffects(Arc<Vec<StewEffect>>),
    WritableBook(Arc<WritableBookContent>),
    WrittenBook(Arc<WrittenBookContent>),
    /// `trim`.
    Trim(Arc<ArmorTrim>),
    FireworkExplosion(Arc<FireworkExplosion>),
    Fireworks(Arc<Fireworks>),
    /// `profile`.
    Profile(Arc<plank_types::ResolvableProfile>),
    /// `banner_patterns`.
    BannerPatterns(Arc<Vec<BannerLayer>>),
    /// `container`.
    Container(Arc<ContainerContents>),
    /// `dispense_behavior`.
    DispenseBehavior(Arc<DispenseBehaviorHolder>),
    /// [`Spec::Raw`]: a default value of a type without a schema.
    Raw(Arc<Dyn>),
}

fn mismatch(ty: ComponentType) -> Error {
    Error::invalid(format!("value does not match component type {ty}"))
}

fn not_modelled(ty: ComponentType) -> Error {
    Error::unsupported(format!("component type {ty} is not modelled yet"))
}

/// Writes a sound field that 26.4 made optional: 26.4 writes the optional holder, 26.3 the
/// bare holder. A 26.3 session only exists with a 26.3 world, where the sound is never empty;
/// if it is empty all the same, 26.3's default is sent instead of panicking.
pub(crate) fn write_optional_sound(
    value: Option<&SoundHolder>,
    default_26_3: &SoundHolder,
    w: &mut Writer<'_>,
) -> Result<()> {
    if w.translation()
        .is_none_or(|translation| translation.to() == plank_data::GameVersion::V26_4)
    {
        let value = value.cloned();
        crate::wire::Opt::<Same>::write(&value, w)
    } else {
        let value = value.cloned().unwrap_or_else(|| default_26_3.clone());
        Same::write(&value, w)
    }
}

/// Reads a sound field that 26.4 made optional (see [`write_optional_sound`]).
pub(crate) fn read_optional_sound(r: &mut Reader<'_>) -> Result<Option<SoundHolder>> {
    if r.translation()
        .is_none_or(|translation| translation.from() == plank_data::GameVersion::V26_4)
    {
        crate::wire::Opt::<Same>::read(r)
    } else {
        Same::read(r).map(Some)
    }
}

/// `fixedSizeList`-free `list(256)` of texts (`lore`).
type LoreWire = List<Same, 256>;

impl ComponentValue {
    /// The shared allocation of the value, if it is one that is shared (a new reference to
    /// it, not a copy). Every variant is named: a new one has to say which it is.
    pub(crate) fn shared(&self) -> Option<Arc<dyn Any + Send + Sync>> {
        let shared: Arc<dyn Any + Send + Sync> = match self {
            Self::Unit
            | Self::Int(_)
            | Self::Float(_)
            | Self::Bool(_)
            | Self::Id(_)
            | Self::Enum(_)
            | Self::Ref(_)
            | Self::Enchantable(_)
            | Self::Swing(_)
            | Self::VillagerFood(_) => return None,
            Self::Text(value) => value.clone(),
            Self::Lore(value) => value.clone(),
            Self::Nbt(value) => value.clone(),
            Self::EntityData(value) => value.clone(),
            Self::BlockEntityData(value) => value.clone(),
            Self::Bees(value) => value.clone(),
            Self::UseEffects(value) => value.clone(),
            Self::Enchantments(value) => value.clone(),
            Self::CustomModelData(value) => value.clone(),
            Self::TooltipDisplay(value) => value.clone(),
            Self::UseCooldown(value) => value.clone(),
            Self::DamageResistant(value) => value.clone(),
            Self::AttackRange(value) => value.clone(),
            Self::Repairable(value) => value.clone(),
            Self::Compostable(value) => value.clone(),
            Self::CookingFuel(value) => value.clone(),
            Self::BrewingFuel(value) => value.clone(),
            Self::MobVisibility(value) => value.clone(),
            Self::LodestoneTracker(value) => value.clone(),
            Self::BlockState(value) => value.clone(),
            Self::PotDecorations(value) => value.clone(),
            Self::SulfurCubeContent(value) | Self::UseRemainder(value) => value.clone(),
            Self::SignText(value) => value.clone(),
            Self::MapDecorations(value) => value.clone(),
            Self::DebugStickState(value) => value.clone(),
            Self::Recipes(value) => value.clone(),
            Self::ContainerLoot(value) => value.clone(),
            Self::Lock(value) | Self::Raw(value) => value.clone(),
            Self::Sound(value) => value.clone(),
            Self::Instrument(value) => value.clone(),
            Self::TrimMaterial(value) => value.clone(),
            Self::BannerPatternSet(value) => value.clone(),
            Self::AttributeModifiers(value) => value.clone(),
            Self::AdventurePredicate(value) => value.clone(),
            Self::Food(value) => value.clone(),
            Self::Consumable(value) => value.clone(),
            Self::Tool(value) => value.clone(),
            Self::Weapon(value) => value.clone(),
            Self::Equippable(value) => value.clone(),
            Self::DeathProtection(value) => value.clone(),
            Self::BlocksAttacks(value) => value.clone(),
            Self::PiercingWeapon(value) => value.clone(),
            Self::KineticWeapon(value) => value.clone(),
            Self::ChargedProjectiles(value) => value.clone(),
            Self::BundleContents(value) => value.clone(),
            Self::PotionContents(value) => value.clone(),
            Self::StewEffects(value) => value.clone(),
            Self::WritableBook(value) => value.clone(),
            Self::WrittenBook(value) => value.clone(),
            Self::Trim(value) => value.clone(),
            Self::FireworkExplosion(value) => value.clone(),
            Self::Fireworks(value) => value.clone(),
            Self::Profile(value) => value.clone(),
            Self::BannerPatterns(value) => value.clone(),
            Self::Container(value) => value.clone(),
            Self::DispenseBehavior(value) => value.clone(),
        };
        Some(shared)
    }

    /// Whether both are one shared allocation, so equal without looking at what is in it.
    pub(crate) fn is_same_allocation(&self, other: &Self) -> bool {
        self.shared().is_some_and(|ours| {
            other
                .shared()
                .is_some_and(|theirs| std::ptr::addr_eq(Arc::as_ptr(&ours), Arc::as_ptr(&theirs)))
        })
    }

    /// The int of [`Spec::Int`]/[`Spec::Rgb`] values.
    pub const fn as_int(&self) -> Option<i32> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// The float of [`Spec::Float`] values.
    pub const fn as_float(&self) -> Option<f32> {
        match self {
            Self::Float(v) => Some(*v),
            _ => None,
        }
    }

    /// The text of `custom_name`/`item_name`.
    pub fn as_text(&self) -> Option<&Text> {
        match self {
            Self::Text(t) => Some(t),
            _ => None,
        }
    }

    /// Encodes the value of a component of type `ty` with its persistent codec.
    pub fn encode<O: Ops>(&self, ty: ComponentType, ops: &O) -> Result<O::Value> {
        if ty.is_transient() {
            return Err(Error::invalid(format!(
                "{ty} is not a persistent component"
            )));
        }
        match (spec(ty), self) {
            (Spec::Unit, Self::Unit) => Ok(ops.create_empty_map()),
            (Spec::Int(min, max, _), Self::Int(v)) => {
                check_int(*v, min, max)?;
                Ok(ops.create_int(*v))
            }
            (Spec::Rgb, Self::Int(v)) => Rgb(*v).encode(ops),
            (Spec::Float(min, max), Self::Float(v)) => {
                check_float(*v, min, max)?;
                Ok(ops.create_float(*v))
            }
            (Spec::Bool, Self::Bool(v)) => Ok(ops.create_bool(*v)),
            (Spec::Id, Self::Id(id)) => id.encode(ops),
            (Spec::Enum(table), Self::Enum(i)) => table.encode(usize::from(*i), ops),
            (Spec::Ref(registry, _), Self::Ref(id)) => crate::registry::entry_of(registry, *id)
                .map(|name| ops.create_string(name))
                .ok_or_else(|| mismatch(ty)),
            (Spec::Structured, value) => value.encode_structured(ty, ops),
            (Spec::Raw, Self::Raw(raw)) => raw.write(ops),
            _ => Err(mismatch(ty)),
        }
    }

    /// Decodes the value of a component of type `ty` with its persistent codec. Types not
    /// modelled yet decode to [`ComponentValue::Raw`] (see the module docs for who may accept
    /// that).
    pub fn decode<O: Ops>(ty: ComponentType, ops: &O, value: &O::Value) -> Result<Self> {
        if ty.is_transient() {
            return Err(Error::invalid(format!(
                "{ty} is not a persistent component"
            )));
        }
        Ok(match spec(ty) {
            Spec::Unit => {
                <()>::decode(ops, value)?;
                Self::Unit
            }
            Spec::Int(min, max, _) => {
                let v = i32::decode(ops, value)?;
                check_int(v, min, max)?;
                Self::Int(v)
            }
            Spec::Rgb => Self::Int(Rgb::decode(ops, value)?.0),
            Spec::Float(min, max) => {
                let v = f32::decode(ops, value)?;
                check_float(v, min, max)?;
                Self::Float(v)
            }
            Spec::Bool => Self::Bool(bool::decode(ops, value)?),
            Spec::Id => Self::Id(Identifier::decode(ops, value)?),
            Spec::Enum(table) => Self::Enum(enum_index(table.decode(ops, value)?)?),
            Spec::Ref(registry, _) => {
                let name = ops
                    .get_string(value)
                    .ok_or_else(|| Error::invalid(format!("expected an element of {registry}")))?;
                Self::Ref(registry_id(registry, name)?)
            }
            Spec::Structured => Self::decode_structured(ty, ops, value)?,
            Spec::Raw => Self::Raw(Arc::new(Dyn::read(ops, value)?)),
        })
    }

    /// Writes the value with the type's stream codec.
    pub fn write_wire(&self, ty: ComponentType, w: &mut Writer<'_>) -> Result<()> {
        if ty.is_nbt_on_wire() {
            let tag = self.encode(ty, &NbtOps)?;
            return w.nbt(&tag);
        }
        match (spec(ty), self) {
            (Spec::Unit, Self::Unit) => Ok(()),
            (Spec::Int(_, _, IntWire::VarInt), Self::Int(v)) => {
                w.var_int(*v);
                Ok(())
            }
            (Spec::Int(_, _, IntWire::Int) | Spec::Rgb, Self::Int(v)) => {
                w.i32(*v);
                Ok(())
            }
            (Spec::Float(..), Self::Float(v)) => {
                w.f32(*v);
                Ok(())
            }
            (Spec::Bool, Self::Bool(v)) => {
                w.bool(*v);
                Ok(())
            }
            (Spec::Id, Self::Id(id)) => w.identifier(id),
            (Spec::Enum(table), Self::Enum(i)) => table.write(usize::from(*i), w),
            (Spec::Ref(registry, wire), Self::Ref(id)) => {
                let id = match w.translation() {
                    Some(translation) => translation.map(registry, *id)?,
                    None => *id,
                };
                let id = id.cast_signed() + i32::from(wire == RefWire::IdPlusOne);
                w.var_int(id);
                Ok(())
            }
            (Spec::Structured, value) => value.write_structured(ty, w),
            (Spec::Raw, _) => Err(not_modelled(ty)),
            _ => Err(mismatch(ty)),
        }
    }

    /// Reads a value with the type's stream codec. Types not modelled yet fail with an
    /// unsupported error.
    pub fn read_wire(ty: ComponentType, r: &mut Reader<'_>) -> Result<Self> {
        let value = Self::read_wire_value(ty, r)?;
        crate::caps::component(&value)?;
        Ok(value)
    }

    fn read_wire_value(ty: ComponentType, r: &mut Reader<'_>) -> Result<Self> {
        if ty.is_nbt_on_wire() {
            let tag = r
                .nested(Reader::nbt)?
                .ok_or_else(|| Error::invalid("empty NBT component value"))?;
            return Self::decode(ty, &NbtOps, &tag);
        }
        Ok(match spec(ty) {
            Spec::Unit => Self::Unit,
            Spec::Int(_, _, IntWire::VarInt) => Self::Int(r.var_int()?),
            Spec::Int(_, _, IntWire::Int) | Spec::Rgb => Self::Int(r.i32()?),
            Spec::Float(..) => Self::Float(r.f32()?),
            Spec::Bool => Self::Bool(r.bool()?),
            Spec::Id => Self::Id(r.identifier()?),
            Spec::Enum(table) => Self::Enum(enum_index(table.read(r)?)?),
            Spec::Ref(registry, wire) => {
                let raw = r.var_int()?;
                let id = match wire {
                    RefWire::Id => raw,
                    RefWire::IdPlusOne if raw == 0 => {
                        return Err(Error::unsupported(format!(
                            "inline {registry} values are not supported"
                        )));
                    }
                    RefWire::IdPlusOne => raw - 1,
                };
                let id = u32::try_from(id)
                    .ok()
                    .map(|id| match r.translation() {
                        Some(translation) => translation.map(registry, id),
                        None => Ok(id),
                    })
                    .transpose()?
                    .filter(|id| crate::registry::entry_of(registry, *id).is_some())
                    .ok_or_else(|| Error::invalid(format!("unknown id {id} of {registry}")))?;
                Self::Ref(id)
            }
            Spec::Structured => Self::read_structured(ty, r)?,
            Spec::Raw => return Err(not_modelled(ty)),
        })
    }

    #[allow(clippy::too_many_lines)] // one arm per structured type
    fn decode_structured<O: Ops>(ty: ComponentType, ops: &O, v: &O::Value) -> Result<Self> {
        use ComponentType as T;
        Ok(match ty {
            T::CUSTOM_DATA => Self::Nbt(Arc::decode(ops, v)?),
            T::BUCKET_ENTITY_DATA => Self::Nbt(Arc::new(bucket_data(CustomData::decode(ops, v)?))),
            T::USE_EFFECTS => Self::UseEffects(Arc::decode(ops, v)?),
            T::CUSTOM_NAME | T::ITEM_NAME => Self::Text(Arc::decode(ops, v)?),
            T::LORE => Self::Lore(Arc::new(sized_list(ops, v, 0, 256)?)),
            T::ENCHANTMENTS | T::STORED_ENCHANTMENTS => Self::Enchantments(Arc::decode(ops, v)?),
            T::CUSTOM_MODEL_DATA => Self::CustomModelData(Arc::decode(ops, v)?),
            T::TOOLTIP_DISPLAY => Self::TooltipDisplay(Arc::decode(ops, v)?),
            T::USE_COOLDOWN => Self::UseCooldown(Arc::decode(ops, v)?),
            T::DAMAGE_RESISTANT => Self::DamageResistant(Arc::decode(ops, v)?),
            T::ATTACK_RANGE => Self::AttackRange(Arc::decode(ops, v)?),
            T::ENCHANTABLE => Self::Enchantable(Codec::decode(ops, v)?),
            T::REPAIRABLE => Self::Repairable(Arc::decode(ops, v)?),
            T::ATTACK_ANIMATION | T::INTERACT_ANIMATION => Self::Swing(Codec::decode(ops, v)?),
            T::VILLAGER_FOOD => Self::VillagerFood(Codec::decode(ops, v)?),
            T::MAP_DECORATIONS => Self::MapDecorations(Arc::decode(ops, v)?),
            T::DEBUG_STICK_STATE => Self::DebugStickState(Arc::decode(ops, v)?),
            T::ENTITY_DATA => Self::EntityData(Arc::decode(ops, v)?),
            T::BLOCK_ENTITY_DATA => Self::BlockEntityData(Arc::decode(ops, v)?),
            T::INSTRUMENT => Self::Instrument(Arc::decode(ops, v)?),
            T::PROVIDES_TRIM_MATERIAL => Self::TrimMaterial(Arc::decode(ops, v)?),
            T::PROVIDES_BANNER_PATTERNS => Self::BannerPatternSet(Arc::decode(ops, v)?),
            T::RECIPES => Self::Recipes(Arc::decode(ops, v)?),
            T::LODESTONE_TRACKER => Self::LodestoneTracker(Arc::decode(ops, v)?),
            T::POT_DECORATIONS => Self::PotDecorations(Arc::decode(ops, v)?),
            T::BLOCK_STATE => Self::BlockState(Arc::decode(ops, v)?),
            T::BEES => Self::Bees(Arc::decode(ops, v)?),
            T::SULFUR_CUBE_CONTENT => Self::SulfurCubeContent(Arc::decode(ops, v)?),
            T::LOCK => {
                if let Some(checks) = crate::strict::checks() {
                    let predicate = crate::raw::to_nbt(ops, v)?
                        .ok_or_else(|| Error::invalid("expected an item predicate"))?;
                    checks.item_predicate(&predicate)?;
                }
                Self::Lock(Arc::new(Dyn::read(ops, v)?))
            }
            T::CONTAINER_LOOT => Self::ContainerLoot(Arc::decode(ops, v)?),
            T::BREAK_SOUND => Self::Sound(Arc::decode(ops, v)?),
            T::COMPOSTABLE => Self::Compostable(Arc::decode(ops, v)?),
            T::COOKING_FUEL => Self::CookingFuel(Arc::decode(ops, v)?),
            T::BREWING_FUEL => Self::BrewingFuel(Arc::decode(ops, v)?),
            T::MOB_VISIBILITY => Self::MobVisibility(Arc::decode(ops, v)?),
            T::SIGN_TEXT_FRONT | T::SIGN_TEXT_BACK => Self::SignText(Arc::decode(ops, v)?),
            T::ATTRIBUTE_MODIFIERS => Self::AttributeModifiers(Arc::decode(ops, v)?),
            T::CAN_PLACE_ON | T::CAN_BREAK => Self::AdventurePredicate(Arc::decode(ops, v)?),
            T::FOOD => Self::Food(Arc::decode(ops, v)?),
            T::CONSUMABLE => Self::Consumable(Arc::decode(ops, v)?),
            T::USE_REMAINDER => Self::UseRemainder(Arc::decode(ops, v)?),
            T::TOOL => Self::Tool(Arc::decode(ops, v)?),
            T::WEAPON => Self::Weapon(Arc::decode(ops, v)?),
            T::EQUIPPABLE => Self::Equippable(Arc::decode(ops, v)?),
            T::DEATH_PROTECTION => Self::DeathProtection(Arc::decode(ops, v)?),
            T::BLOCKS_ATTACKS => Self::BlocksAttacks(Arc::decode(ops, v)?),
            T::PIERCING_WEAPON => Self::PiercingWeapon(Arc::decode(ops, v)?),
            T::KINETIC_WEAPON => Self::KineticWeapon(Arc::decode(ops, v)?),
            T::CHARGED_PROJECTILES => Self::ChargedProjectiles(Arc::new(sized_list(
                ops,
                v,
                0,
                container::MAX_PROJECTILES,
            )?)),
            T::BUNDLE_CONTENTS => {
                Self::BundleContents(Arc::new(container::BundleContents::decode(ops, v)?))
            }
            T::POTION_CONTENTS => Self::PotionContents(Arc::decode(ops, v)?),
            T::SUSPICIOUS_STEW_EFFECTS => Self::StewEffects(Arc::decode(ops, v)?),
            T::WRITABLE_BOOK_CONTENT => Self::WritableBook(Arc::decode(ops, v)?),
            T::WRITTEN_BOOK_CONTENT => Self::WrittenBook(Arc::decode(ops, v)?),
            T::TRIM => Self::Trim(Arc::decode(ops, v)?),
            T::FIREWORK_EXPLOSION => Self::FireworkExplosion(Arc::decode(ops, v)?),
            T::FIREWORKS => Self::Fireworks(Arc::decode(ops, v)?),
            T::PROFILE => Self::Profile(Arc::decode(ops, v)?),
            T::BANNER_PATTERNS => Self::BannerPatterns(Arc::decode(ops, v)?),
            T::CONTAINER => Self::Container(Arc::decode(ops, v)?),
            T::DISPENSE_BEHAVIOR => Self::DispenseBehavior(Arc::decode(ops, v)?),
            _ => return Err(mismatch(ty)),
        })
    }

    fn encode_structured<O: Ops>(&self, ty: ComponentType, ops: &O) -> Result<O::Value> {
        match self {
            Self::Nbt(v) => v.encode(ops),
            Self::UseEffects(v) => v.encode(ops),
            Self::Text(v) => v.encode(ops),
            Self::Lore(v) => {
                crate::codec::check_list_size(v.len(), 0, 256)?;
                v.encode(ops)
            }
            Self::Enchantments(v) => v.encode(ops),
            Self::CustomModelData(v) => v.encode(ops),
            Self::TooltipDisplay(v) => v.encode(ops),
            Self::UseCooldown(v) => v.encode(ops),
            Self::DamageResistant(v) => v.encode(ops),
            Self::AttackRange(v) => v.encode(ops),
            Self::Enchantable(v) => v.encode(ops),
            Self::Repairable(v) => v.encode(ops),
            Self::Swing(v) => v.encode(ops),
            Self::VillagerFood(v) => v.encode(ops),
            Self::MapDecorations(v) => v.encode(ops),
            Self::DebugStickState(v) => v.encode(ops),
            Self::EntityData(v) => v.encode(ops),
            Self::BlockEntityData(v) => v.encode(ops),
            Self::Instrument(v) => v.encode(ops),
            Self::TrimMaterial(v) => v.encode(ops),
            Self::BannerPatternSet(v) => v.encode(ops),
            Self::Recipes(v) => v.encode(ops),
            Self::LodestoneTracker(v) => v.encode(ops),
            Self::PotDecorations(v) => v.encode(ops),
            Self::BlockState(v) => v.encode(ops),
            Self::Bees(v) => v.encode(ops),
            Self::SulfurCubeContent(v) | Self::UseRemainder(v) => v.encode(ops),
            Self::Lock(v) => v.write(ops),
            Self::ContainerLoot(v) => v.encode(ops),
            Self::Sound(v) => v.encode(ops),
            Self::Compostable(v) => v.encode(ops),
            Self::CookingFuel(v) => v.encode(ops),
            Self::BrewingFuel(v) => v.encode(ops),
            Self::MobVisibility(v) => v.encode(ops),
            Self::SignText(v) => v.encode(ops),
            Self::AttributeModifiers(v) => v.encode(ops),
            Self::AdventurePredicate(v) => v.encode(ops),
            Self::Food(v) => v.encode(ops),
            Self::Consumable(v) => v.encode(ops),
            Self::Tool(v) => v.encode(ops),
            Self::Weapon(v) => v.encode(ops),
            Self::Equippable(v) => v.encode(ops),
            Self::DeathProtection(v) => v.encode(ops),
            Self::BlocksAttacks(v) => v.encode(ops),
            Self::PiercingWeapon(v) => v.encode(ops),
            Self::KineticWeapon(v) => v.encode(ops),
            Self::ChargedProjectiles(v) => {
                crate::codec::check_list_size(v.len(), 0, container::MAX_PROJECTILES)?;
                v.encode(ops)
            }
            Self::BundleContents(v) => v.encode(ops),
            Self::PotionContents(v) => v.encode(ops),
            Self::StewEffects(v) => v.encode(ops),
            Self::WritableBook(v) => v.encode(ops),
            Self::WrittenBook(v) => v.encode(ops),
            Self::Trim(v) => v.encode(ops),
            Self::FireworkExplosion(v) => v.encode(ops),
            Self::Fireworks(v) => v.encode(ops),
            Self::Profile(v) => v.encode(ops),
            Self::BannerPatterns(v) => v.encode(ops),
            Self::Container(v) => v.encode(ops),
            Self::DispenseBehavior(v) => v.encode(ops),
            _ => Err(mismatch(ty)),
        }
    }

    fn read_structured(ty: ComponentType, r: &mut Reader<'_>) -> Result<Self> {
        use ComponentType as T;
        Ok(match ty {
            T::BUCKET_ENTITY_DATA => Self::Nbt(Arc::new(bucket_data(CustomData::read(r)?))),
            T::USE_EFFECTS => Self::UseEffects(Arc::new(Wire::read(r)?)),
            T::CUSTOM_NAME | T::ITEM_NAME => Self::Text(Arc::new(Text::read(r)?)),
            T::LORE => Self::Lore(Arc::new(<LoreWire as WireAs<Vec<Text>>>::read(r)?)),
            T::ENCHANTMENTS | T::STORED_ENCHANTMENTS => {
                Self::Enchantments(Arc::new(Wire::read(r)?))
            }
            T::CUSTOM_MODEL_DATA => Self::CustomModelData(Arc::new(Wire::read(r)?)),
            T::TOOLTIP_DISPLAY => Self::TooltipDisplay(Arc::new(Wire::read(r)?)),
            T::USE_COOLDOWN => Self::UseCooldown(Arc::new(Wire::read(r)?)),
            T::DAMAGE_RESISTANT => Self::DamageResistant(Arc::new(Wire::read(r)?)),
            T::ATTACK_RANGE => Self::AttackRange(Arc::new(Wire::read(r)?)),
            T::ENCHANTABLE => Self::Enchantable(Wire::read(r)?),
            T::REPAIRABLE => Self::Repairable(Arc::new(Wire::read(r)?)),
            T::ATTACK_ANIMATION | T::INTERACT_ANIMATION => Self::Swing(Wire::read(r)?),
            T::VILLAGER_FOOD => Self::VillagerFood(Wire::read(r)?),
            T::ENTITY_DATA => Self::EntityData(Arc::new(Wire::read(r)?)),
            T::BLOCK_ENTITY_DATA => Self::BlockEntityData(Arc::new(Wire::read(r)?)),
            T::INSTRUMENT => Self::Instrument(Arc::new(Wire::read(r)?)),
            T::PROVIDES_TRIM_MATERIAL => Self::TrimMaterial(Arc::new(Wire::read(r)?)),
            T::PROVIDES_BANNER_PATTERNS => Self::BannerPatternSet(Arc::new(Wire::read(r)?)),
            T::LODESTONE_TRACKER => Self::LodestoneTracker(Arc::new(Wire::read(r)?)),
            T::POT_DECORATIONS => Self::PotDecorations(Arc::new(Wire::read(r)?)),
            T::BLOCK_STATE => Self::BlockState(Arc::new(Wire::read(r)?)),
            T::BEES => Self::Bees(Arc::new(<List<Same> as WireAs<Vec<BeeOccupant>>>::read(r)?)),
            T::SULFUR_CUBE_CONTENT => Self::SulfurCubeContent(Arc::new(Wire::read(r)?)),
            T::BREAK_SOUND => Self::Sound(Arc::new(Wire::read(r)?)),
            T::COMPOSTABLE => Self::Compostable(Arc::new(Wire::read(r)?)),
            T::COOKING_FUEL => Self::CookingFuel(Arc::new(Wire::read(r)?)),
            T::BREWING_FUEL => Self::BrewingFuel(Arc::new(Wire::read(r)?)),
            T::MOB_VISIBILITY => Self::MobVisibility(Arc::new(Wire::read(r)?)),
            T::SIGN_TEXT_FRONT | T::SIGN_TEXT_BACK => Self::SignText(Arc::new(Wire::read(r)?)),
            T::ATTRIBUTE_MODIFIERS => Self::AttributeModifiers(Arc::new(<List<Same> as WireAs<
                ItemAttributeModifiers,
            >>::read(r)?)),
            T::CAN_PLACE_ON | T::CAN_BREAK => Self::AdventurePredicate(Arc::new(Wire::read(r)?)),
            T::FOOD => Self::Food(Arc::new(Wire::read(r)?)),
            T::CONSUMABLE => Self::Consumable(Arc::new(Wire::read(r)?)),
            T::USE_REMAINDER => Self::UseRemainder(Arc::new(Wire::read(r)?)),
            T::TOOL => Self::Tool(Arc::new(Wire::read(r)?)),
            T::WEAPON => Self::Weapon(Arc::new(Wire::read(r)?)),
            T::EQUIPPABLE => Self::Equippable(Arc::new(Wire::read(r)?)),
            T::DEATH_PROTECTION => Self::DeathProtection(Arc::new(Wire::read(r)?)),
            T::BLOCKS_ATTACKS => Self::BlocksAttacks(Arc::new(Wire::read(r)?)),
            T::PIERCING_WEAPON => Self::PiercingWeapon(Arc::new(Wire::read(r)?)),
            T::KINETIC_WEAPON => Self::KineticWeapon(Arc::new(Wire::read(r)?)),
            T::CHARGED_PROJECTILES => {
                Self::ChargedProjectiles(Arc::new(<ProjectilesWire as WireAs<_>>::read(r)?))
            }
            T::BUNDLE_CONTENTS => {
                Self::BundleContents(Arc::new(container::BundleContents::read(r)?))
            }
            T::POTION_CONTENTS => Self::PotionContents(Arc::new(Wire::read(r)?)),
            T::SUSPICIOUS_STEW_EFFECTS => {
                Self::StewEffects(Arc::new(<List<Same> as WireAs<Vec<StewEffect>>>::read(r)?))
            }
            T::WRITABLE_BOOK_CONTENT => Self::WritableBook(Arc::new(Wire::read(r)?)),
            T::WRITTEN_BOOK_CONTENT => Self::WrittenBook(Arc::new(Wire::read(r)?)),
            T::TRIM => Self::Trim(Arc::new(Wire::read(r)?)),
            T::FIREWORK_EXPLOSION => Self::FireworkExplosion(Arc::new(Wire::read(r)?)),
            T::FIREWORKS => Self::Fireworks(Arc::new(Wire::read(r)?)),
            T::PROFILE => Self::Profile(Arc::new(Wire::read(r)?)),
            T::BANNER_PATTERNS => {
                Self::BannerPatterns(Arc::new(<List<Same> as WireAs<Vec<BannerLayer>>>::read(r)?))
            }
            T::CONTAINER => Self::Container(Arc::new(Wire::read(r)?)),
            // The NBT-on-wire types are handled by `read_wire`; reaching here is a bug.
            T::CUSTOM_DATA
            | T::MAP_DECORATIONS
            | T::DEBUG_STICK_STATE
            | T::RECIPES
            | T::LOCK
            | T::CONTAINER_LOOT
            | T::DISPENSE_BEHAVIOR => read_nbt_structured(ty, r)?,
            _ => return Err(mismatch(ty)),
        })
    }

    fn write_structured(&self, ty: ComponentType, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Nbt(v) => v.write(w),
            Self::UseEffects(v) => v.write(w),
            Self::Text(v) => v.write(w),
            Self::Lore(v) => <LoreWire as WireAs<Vec<Text>>>::write(v, w),
            Self::Enchantments(v) => v.write(w),
            Self::CustomModelData(v) => v.write(w),
            Self::TooltipDisplay(v) => v.write(w),
            Self::UseCooldown(v) => v.write(w),
            Self::DamageResistant(v) => v.write(w),
            Self::AttackRange(v) => v.write(w),
            Self::Enchantable(v) => v.write(w),
            Self::Repairable(v) => v.write(w),
            Self::Swing(v) => v.write(w),
            Self::VillagerFood(v) => v.write(w),
            Self::EntityData(v) => v.write(w),
            Self::BlockEntityData(v) => v.write(w),
            Self::Instrument(v) => v.write(w),
            Self::TrimMaterial(v) => v.write(w),
            Self::BannerPatternSet(v) => v.write(w),
            Self::LodestoneTracker(v) => v.write(w),
            Self::PotDecorations(v) => v.write(w),
            Self::BlockState(v) => v.write(w),
            Self::Bees(v) => <List<Same> as WireAs<Vec<BeeOccupant>>>::write(v, w),
            Self::SulfurCubeContent(v) | Self::UseRemainder(v) => v.write(w),
            Self::Sound(v) => v.write(w),
            Self::Compostable(v) => v.write(w),
            Self::CookingFuel(v) => v.write(w),
            Self::BrewingFuel(v) => v.write(w),
            Self::MobVisibility(v) => v.write(w),
            Self::SignText(v) => v.write(w),
            Self::MapDecorations(v) => write_as_nbt(&**v, w),
            Self::DebugStickState(v) => write_as_nbt(&**v, w),
            Self::Recipes(v) => write_as_nbt(&**v, w),
            Self::ContainerLoot(v) => write_as_nbt(&**v, w),
            Self::DispenseBehavior(v) => write_as_nbt(&**v, w),
            Self::AttributeModifiers(v) => {
                <List<Same> as WireAs<ItemAttributeModifiers>>::write(v, w)
            }
            Self::AdventurePredicate(v) => v.write(w),
            Self::Food(v) => v.write(w),
            Self::Consumable(v) => v.write(w),
            Self::Tool(v) => v.write(w),
            Self::Weapon(v) => v.write(w),
            Self::Equippable(v) => v.write(w),
            Self::DeathProtection(v) => v.write(w),
            Self::BlocksAttacks(v) => v.write(w),
            Self::PiercingWeapon(v) => v.write(w),
            Self::KineticWeapon(v) => v.write(w),
            Self::ChargedProjectiles(v) => <ProjectilesWire as WireAs<_>>::write(v, w),
            Self::BundleContents(v) => v.write(w),
            Self::PotionContents(v) => v.write(w),
            Self::StewEffects(v) => <List<Same> as WireAs<Vec<StewEffect>>>::write(v, w),
            Self::WritableBook(v) => v.write(w),
            Self::WrittenBook(v) => v.write(w),
            Self::Trim(v) => v.write(w),
            Self::FireworkExplosion(v) => v.write(w),
            Self::Fireworks(v) => v.write(w),
            Self::Profile(v) => v.write(w),
            Self::BannerPatterns(v) => <List<Same> as WireAs<Vec<BannerLayer>>>::write(v, w),
            Self::Container(v) => v.write(w),
            _ => Err(mismatch(ty)),
        }
    }
}

fn read_nbt_structured(ty: ComponentType, r: &mut Reader<'_>) -> Result<ComponentValue> {
    use ComponentType as T;
    Ok(match ty {
        T::MAP_DECORATIONS => ComponentValue::MapDecorations(Arc::new(read_as_nbt(r)?)),
        T::DEBUG_STICK_STATE => ComponentValue::DebugStickState(Arc::new(read_as_nbt(r)?)),
        T::RECIPES => ComponentValue::Recipes(Arc::new(read_as_nbt(r)?)),
        T::CONTAINER_LOOT => ComponentValue::ContainerLoot(Arc::new(read_as_nbt(r)?)),
        _ => {
            let tag = r
                .nested(Reader::nbt)?
                .ok_or_else(|| Error::invalid("empty NBT component value"))?;
            ComponentValue::decode(ty, &NbtOps, &tag)?
        }
    })
}

fn enum_index(index: usize) -> Result<u8> {
    u8::try_from(index).map_err(|_| Error::invalid("enum index out of range"))
}

fn registry_id(registry: &str, name: &str) -> Result<u32> {
    let id = Identifier::parse(name).map_err(|e| Error::invalid(e.to_string()))?;
    // The content gate: a name only the other version has is unknown here.
    plank_data::registry::id_in_version(registry, id.as_str())
        .ok_or_else(|| Error::invalid(format!("unknown element {name} of {registry}")))
}

/// `bucket_entity_data` of a stack a client sent, without what cannot be read.
fn bucket_data(mut data: CustomData) -> CustomData {
    crate::strict::clean(&mut data.0);
    data
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn component_types_match_the_registry() {
        let registry = crate::registry::registry("minecraft:data_component_type");
        let entries = registry.map_or(&[][..], |r| r.entries);
        assert_eq!(entries.len(), COMPONENT_TYPE_COUNT);
        for (i, name) in entries.iter().enumerate() {
            assert_eq!(NAMES[i], *name);
        }
        assert_eq!(
            ComponentType::from_name("max_stack_size"),
            Some(ComponentType::MAX_STACK_SIZE)
        );
        assert_eq!(ComponentType::CUSHION_COLOR.raw(), 122);
        // 26.3's literal id, from the 26.3 registry.
        assert_eq!(
            plank_data::registry::static_registry_for(
                plank_data::GameVersion::V26_3,
                "minecraft:data_component_type"
            )
            .unwrap()
            .id_of("minecraft:cushion/color"),
            Some(121)
        );
    }

    #[test]
    fn spec_families_cover_every_type() {
        let raw = ComponentType::all().filter(|t| !t.is_modelled()).count();
        assert_eq!(raw, 0);
        let transient = ComponentType::all().filter(|t| t.is_transient()).count();
        assert_eq!(transient, 3);
        let nbt = ComponentType::all().filter(|t| t.is_nbt_on_wire()).count();
        // 8 in 26.4; 26.3 lacks dispense_behavior, so it has 7.
        assert_eq!(nbt, 8);
    }
}
