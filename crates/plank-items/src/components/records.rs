//! Simple structured components: records of scalars, identifiers, registry references and
//! holder sets.

use std::collections::BTreeMap;

use plank_data::GameVersion;
use plank_types::Identifier;

use crate::codec::{
    Codec, Error, MapReader, MapWriter, Result, Rgb, check_float, check_int, check_list_size,
    check_positive_float,
};
use crate::components::ComponentType;
use crate::components::scalar::{DyeColor, SwingType};
use crate::components::text::Text;
use crate::ops::Ops;
use crate::record;
use crate::registry::{
    DamageTypes, Enchantments as EnchantmentRegistry, EntityTypes, Holder, HolderSet, Items,
    LegacyDirect, Ref, SoundEvents,
};
use crate::stack::ItemStackTemplate;
use crate::wire::{Bool, Float, List, Opt, Reader, Same, Str, VarInt, Wire, Writer};
use crate::wire_record;

// =============================================================================================
// Small records
// =============================================================================================

fn check_use_effects(v: &UseEffects) -> Result<()> {
    check_float(v.speed_multiplier, 0.0, 1.0).map_err(|e| e.at("speed_multiplier"))
}

record! {
    /// `use_effects`: how using the item affects the player.
    pub struct UseEffects {
        /// Whether the player can sprint while using the item.
        pub can_sprint: bool => def "can_sprint" = false,
        /// Whether using the item emits vibrations.
        pub interact_vibrations: bool => def "interact_vibrations" = true,
        /// Movement speed multiplier while using (0..=1).
        pub speed_multiplier: f32 => def "speed_multiplier" = 0.2,
    }
    check = check_use_effects;
}
wire_record!(UseEffects {
    can_sprint: Bool,
    interact_vibrations: Bool,
    speed_multiplier: Float
});

record! {
    /// `custom_model_data`: values read by item model definitions.
    pub struct CustomModelData {
        /// Floats.
        pub floats: Vec<f32> => def "floats" = Vec::new(),
        /// Flags.
        pub flags: Vec<bool> => def "flags" = Vec::new(),
        /// Strings.
        pub strings: Vec<String> => def "strings" = Vec::new(),
        /// RGB colors.
        pub colors: Vec<Rgb> => def "colors" = Vec::new(),
    }
}
wire_record!(CustomModelData {
    floats: List<Float>,
    flags: List<Bool>,
    strings: List<Str>,
    colors: List<Same>,
});

impl Wire for Rgb {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.i32(self.0);
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        r.i32().map(Self)
    }
}

record! {
    /// `tooltip_display`: whether the tooltip is split into lines, whether it is hidden, and
    /// which components it leaves out.
    pub struct TooltipDisplay {
        /// Split the tooltip into one line per component (26.4 only; absent means true).
        pub split_lines: bool => v264 "split_lines" = true,
        /// Hide the whole tooltip.
        pub hide_tooltip: bool => def "hide_tooltip" = false,
        /// Components whose tooltip lines are hidden (a set in insertion order).
        pub hidden_components: Vec<ComponentType> => def "hidden_components" = Vec::new(),
    }
}

/// Whether the network form being written carries `split_lines`: 26.4 added it as the first
/// field, 26.3's form has no such field.
fn writes_split_lines(w: &Writer<'_>) -> bool {
    w.translation()
        .is_none_or(|translation| translation.to().at_least(GameVersion::V26_4))
}

/// Whether the network form being read carries `split_lines`.
fn reads_split_lines(r: &Reader<'_>) -> bool {
    r.translation()
        .is_none_or(|translation| translation.from().at_least(GameVersion::V26_4))
}

impl Wire for TooltipDisplay {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        if writes_split_lines(w) {
            <Bool as crate::wire::WireAs<bool>>::write(&self.split_lines, w)?;
        }
        <Bool as crate::wire::WireAs<bool>>::write(&self.hide_tooltip, w)?;
        <List<Same> as crate::wire::WireAs<Vec<ComponentType>>>::write(&self.hidden_components, w)
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let split_lines = if reads_split_lines(r) {
            <Bool as crate::wire::WireAs<bool>>::read(r)?
        } else {
            true
        };
        Ok(Self {
            split_lines,
            hide_tooltip: <Bool as crate::wire::WireAs<bool>>::read(r)?,
            hidden_components: <List<Same> as crate::wire::WireAs<Vec<ComponentType>>>::read(r)?,
        })
    }
}

fn check_use_cooldown(v: &UseCooldown) -> Result<()> {
    check_positive_float(v.seconds).map_err(|e| e.at("seconds"))
}

record! {
    /// `use_cooldown`.
    pub struct UseCooldown {
        /// Cooldown length in seconds (positive).
        pub seconds: f32 => req "seconds",
        /// Items sharing the cooldown; defaults to the item itself.
        pub cooldown_group: Option<Identifier> => opt "cooldown_group",
    }
    check = check_use_cooldown;
}
wire_record!(UseCooldown { seconds: Float, cooldown_group: Opt<Str> });

record! {
    /// `damage_resistant`: damage types the item entity ignores.
    pub struct DamageResistant {
        /// The damage types.
        pub types: HolderSet<DamageTypes> => req "types",
    }
}
wire_record!(DamageResistant { types: Same });

fn check_attack_range(v: &AttackRange) -> Result<()> {
    check_float(v.min_reach, 0.0, 64.0).map_err(|e| e.at("min_reach"))?;
    check_float(v.max_reach, 0.0, 64.0).map_err(|e| e.at("max_reach"))?;
    check_float(v.min_creative_reach, 0.0, 64.0).map_err(|e| e.at("min_creative_reach"))?;
    check_float(v.max_creative_reach, 0.0, 64.0).map_err(|e| e.at("max_creative_reach"))?;
    check_float(v.hitbox_margin, 0.0, 1.0).map_err(|e| e.at("hitbox_margin"))?;
    check_float(v.mob_factor, 0.0, 2.0).map_err(|e| e.at("mob_factor"))
}

record! {
    /// `attack_range`.
    pub struct AttackRange {
        /// Minimum reach.
        pub min_reach: f32 => def "min_reach" = 0.0,
        /// Maximum reach.
        pub max_reach: f32 => def "max_reach" = 3.0,
        /// Minimum reach in creative.
        pub min_creative_reach: f32 => def "min_creative_reach" = 0.0,
        /// Maximum reach in creative.
        pub max_creative_reach: f32 => def "max_creative_reach" = 5.0,
        /// Hitbox margin.
        pub hitbox_margin: f32 => def "hitbox_margin" = 0.3,
        /// Reach factor for mobs.
        pub mob_factor: f32 => def "mob_factor" = 1.0,
    }
    check = check_attack_range;
}
wire_record!(AttackRange {
    min_reach: Float,
    max_reach: Float,
    min_creative_reach: Float,
    max_creative_reach: Float,
    hitbox_margin: Float,
    mob_factor: Float,
});

fn check_enchantable(v: &Enchantable) -> Result<()> {
    check_int(v.value, 1, i32::MAX).map_err(|e| e.at("value"))
}

record! {
    /// `enchantable`: the enchanting table value.
    pub struct Enchantable {
        /// Enchantability (positive).
        pub value: i32 => req "value",
    }
    check = check_enchantable;
}
wire_record!(Enchantable { value: VarInt });

record! {
    /// `repairable`: items that repair this one in an anvil.
    pub struct Repairable {
        /// The repair items.
        pub items: HolderSet<Items> => req "items",
    }
}
wire_record!(Repairable { items: Same });

fn check_swing(v: &SwingAnimation) -> Result<()> {
    check_int(v.duration, 0, i32::MAX).map_err(|e| e.at("duration"))
}

record! {
    /// `attack_animation` and `interact_animation`.
    pub struct SwingAnimation {
        /// The animation.
        pub kind: SwingType => def "type" = SwingType::Whack,
        /// Duration in ticks.
        pub duration: i32 => def "duration" = 6,
    }
    check = check_swing;
}
wire_record!(SwingAnimation {
    kind: Same,
    duration: VarInt
});

fn check_villager_food(v: &VillagerFood) -> Result<()> {
    check_int(v.nutrition, 1, i32::MAX).map_err(|e| e.at("nutrition"))
}

record! {
    /// `villager_food`.
    pub struct VillagerFood {
        /// Food points for villagers (positive).
        pub nutrition: i32 => req "nutrition",
    }
    check = check_villager_food;
}
wire_record!(VillagerFood { nutrition: VarInt });

fn check_mob_visibility(v: &MobVisibility) -> Result<()> {
    check_float(v.visibility, 0.0, 10.0).map_err(|e| e.at("visibility"))
}

record! {
    /// `mob_visibility`: how visible the wearer is to some mobs.
    pub struct MobVisibility {
        /// The mobs affected.
        pub targeting_entity_types: HolderSet<EntityTypes> => req "targeting_entity_types",
        /// Visibility factor (0..=10).
        pub visibility: f32 => req "visibility",
    }
    check = check_mob_visibility;
}
wire_record!(MobVisibility {
    targeting_entity_types: Same,
    visibility: Float
});

// =============================================================================================
// Resolvable numbers (fuel and compost values)
// =============================================================================================

/// An int that is a constant or a `context_int_provider` key (vanilla `ResolvableInt`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolvableInt {
    /// A constant.
    Constant(i32),
    /// A key of `minecraft:context_int_provider`.
    Reference(Identifier),
}

impl Codec for ResolvableInt {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        match self {
            Self::Constant(v) => Ok(ops.create_int(*v)),
            Self::Reference(id) => id.encode(ops),
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        match ops.get_number(value) {
            Some(n) => Ok(Self::Constant(n.as_i32())),
            None => Identifier::decode(ops, value).map(Self::Reference),
        }
    }
}

impl Wire for ResolvableInt {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Constant(v) => {
                w.bool(true);
                w.i32(*v);
                Ok(())
            }
            Self::Reference(id) => {
                w.bool(false);
                w.identifier(id)
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        if r.bool()? {
            r.i32().map(Self::Constant)
        } else {
            r.identifier().map(Self::Reference)
        }
    }
}

/// A float that is a constant or a `context_float_provider` key (vanilla `ResolvableFloat`).
#[derive(Debug, Clone, PartialEq)]
pub enum ResolvableFloat {
    /// A constant.
    Constant(f32),
    /// A key of `minecraft:context_float_provider`.
    Reference(Identifier),
}

impl Codec for ResolvableFloat {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        match self {
            Self::Constant(v) => Ok(ops.create_float(*v)),
            Self::Reference(id) => id.encode(ops),
        }
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        match ops.get_number(value) {
            Some(n) => Ok(Self::Constant(n.as_f32())),
            None => Identifier::decode(ops, value).map(Self::Reference),
        }
    }
}

impl Wire for ResolvableFloat {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Constant(v) => {
                w.bool(true);
                w.f32(*v);
                Ok(())
            }
            Self::Reference(id) => {
                w.bool(false);
                w.identifier(id)
            }
        }
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        if r.bool()? {
            r.f32().map(Self::Constant)
        } else {
            r.identifier().map(Self::Reference)
        }
    }
}

record! {
    /// `compostable`.
    pub struct Compostable {
        /// Compost layers added.
        pub layers: ResolvableInt => req "layers",
    }
}
wire_record!(Compostable { layers: Same });

record! {
    /// `cooking_fuel`.
    pub struct CookingFuel {
        /// Burn time.
        pub burn_time: ResolvableInt => req "burn_time",
        /// Cooking speed multiplier.
        pub speed_multiplier: ResolvableFloat => req "speed_multiplier",
    }
}
wire_record!(CookingFuel {
    burn_time: Same,
    speed_multiplier: Same
});

record! {
    /// `brewing_fuel`.
    pub struct BrewingFuel {
        /// Uses.
        pub uses: ResolvableInt => req "uses",
        /// Brewing speed multiplier.
        pub speed_multiplier: ResolvableFloat => req "speed_multiplier",
    }
}
wire_record!(BrewingFuel {
    uses: Same,
    speed_multiplier: Same
});

// =============================================================================================
// Positions
// =============================================================================================

/// A block position (vanilla `BlockPos`: an int array `[x, y, z]` on disk, a packed long on
/// the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pos {
    /// X.
    pub x: i32,
    /// Y.
    pub y: i32,
    /// Z.
    pub z: i32,
}

impl Codec for Pos {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_int_array(vec![self.x, self.y, self.z]))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let ints = ops
            .get_int_array(value)
            .ok_or_else(|| Error::invalid("expected a block position"))?;
        match ints[..] {
            [x, y, z] => Ok(Self { x, y, z }),
            _ => Err(Error::invalid(format!(
                "block position needs 3 ints, got {}",
                ints.len()
            ))),
        }
    }
}

impl Wire for Pos {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        let packed = (i64::from(self.x) & 0x3FF_FFFF) << 38
            | (i64::from(self.z) & 0x3FF_FFFF) << 12
            | (i64::from(self.y) & 0xFFF);
        w.i64(packed);
        Ok(())
    }

    #[allow(clippy::cast_possible_truncation)] // the sign-extended fields fit their widths
    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let packed = r.i64()?;
        Ok(Self {
            x: (packed >> 38) as i32,
            y: (packed << 52 >> 52) as i32,
            z: (packed << 26 >> 38) as i32,
        })
    }
}

record! {
    /// A position in a dimension (vanilla `GlobalPos`).
    pub struct GlobalPos {
        /// The dimension key.
        pub dimension: Identifier => req "dimension",
        /// The position.
        pub pos: Pos => req "pos",
    }
}
wire_record!(GlobalPos {
    dimension: Str,
    pos: Same
});

record! {
    /// `lodestone_tracker`.
    pub struct LodestoneTracker {
        /// The tracked lodestone.
        pub target: Option<GlobalPos> => opt "target",
        /// Whether the target is checked against a lodestone block.
        pub tracked: bool => def "tracked" = true,
    }
}
wire_record!(LodestoneTracker { target: Opt<Same>, tracked: Bool });

// =============================================================================================
// Maps
// =============================================================================================

/// `enchantments` and `stored_enchantments`: enchantment → level (1..=255). Kept sorted by
/// enchantment id: the map compares as a map, and vanilla's own order is a hash order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Enchantments {
    /// The levels.
    pub levels: BTreeMap<Ref<EnchantmentRegistry>, i32>,
}

impl Codec for Enchantments {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        for (enchantment, level) in &self.levels {
            check_int(*level, 1, 255).map_err(|e| e.at(enchantment.name()))?;
            w.raw(enchantment.name(), ops.create_int(*level));
        }
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let mut levels = BTreeMap::new();
        for (key, value) in r.entries() {
            let enchantment = Ref::<EnchantmentRegistry>::from_name_in_version(key)
                .ok_or_else(|| Error::invalid(format!("unknown enchantment {key}")))?;
            let level = i32::decode(ops, value).map_err(|e| e.at(key))?;
            check_int(level, 1, 255).map_err(|e| e.at(key))?;
            levels.insert(enchantment, level);
        }
        Ok(Self { levels })
    }
}

impl Wire for Enchantments {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.length(self.levels.len())?;
        for (enchantment, level) in &self.levels {
            enchantment.write(w)?;
            w.var_int(*level);
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let n = r.length()?;
        // Keys are unique: more entries than enchantments are repeats.
        if let Some(registry) = crate::registry::registry("minecraft:enchantment") {
            crate::caps::at_most(n, registry.entries.len(), "enchantment entries")?;
        }
        crate::caps::elements(n)?;
        let mut levels = BTreeMap::new();
        for _ in 0..n {
            let enchantment = Ref::read(r)?;
            levels.insert(enchantment, r.var_int()?);
        }
        Ok(Self { levels })
    }
}

/// `block_state`: block state properties applied when the item is placed (a string map).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BlockStateProperties {
    /// Property name → value.
    pub properties: BTreeMap<String, String>,
}

impl Codec for BlockStateProperties {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        Ok(ops.create_map(
            self.properties
                .iter()
                .map(|(k, v)| (k.clone(), ops.create_string(v)))
                .collect(),
        ))
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let mut properties = BTreeMap::new();
        for (key, value) in r.entries() {
            properties.insert(
                (*key).to_owned(),
                String::decode(ops, value).map_err(|e| e.at(key))?,
            );
        }
        Ok(Self { properties })
    }
}

impl Wire for BlockStateProperties {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.length(self.properties.len())?;
        for (key, value) in &self.properties {
            w.string(key, crate::wire::MAX_STRING)?;
            w.string(value, crate::wire::MAX_STRING)?;
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        let n = r.length()?;
        crate::caps::at_most(
            n,
            crate::caps::MAX_BLOCK_PROPERTIES,
            "block state properties",
        )?;
        crate::caps::elements(n)?;
        let mut properties = BTreeMap::new();
        for _ in 0..n {
            let key = r.string(crate::wire::MAX_STRING)?;
            properties.insert(key, r.string(crate::wire::MAX_STRING)?);
        }
        Ok(Self { properties })
    }
}

// =============================================================================================
// Holders with inline forms
// =============================================================================================

/// An inline sound event (vanilla `SoundEvent` direct form).
#[derive(Debug, Clone, PartialEq)]
pub struct SoundEventDirect {
    /// The sound resource.
    pub sound_id: Identifier,
    /// A fixed audible range.
    pub range: Option<f32>,
}

impl Codec for SoundEventDirect {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        let mut w = MapWriter::new(ops);
        w.req("sound_id", &self.sound_id)?;
        w.opt("range", &self.range)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        Ok(Self {
            sound_id: r.req("sound_id")?,
            range: r.lenient("range"),
        })
    }
}
wire_record!(SoundEventDirect { sound_id: Str, range: Opt<Float> });

impl LegacyDirect for SoundEventDirect {
    fn from_legacy(entry: &str) -> Option<Self> {
        if entry != plank_data::translation::SILENT_SOUND {
            return None;
        }
        Identifier::parse(entry).ok().map(|sound_id| Self {
            sound_id,
            range: None,
        })
    }

    fn legacy_entry(&self) -> Option<&'static str> {
        (self.sound_id.as_str() == plank_data::translation::SILENT_SOUND && self.range.is_none())
            .then_some(plank_data::translation::SILENT_SOUND)
    }
}

/// A sound event holder (`break_sound`, instrument sounds).
pub type SoundHolder = Holder<SoundEvents, SoundEventDirect>;

fn check_instrument(v: &InstrumentDirect) -> Result<()> {
    check_float(v.use_duration, 0.0, f32::MAX).map_err(|e| e.at("use_duration"))?;
    check_positive_float(v.range).map_err(|e| e.at("range"))?;
    check_int(v.durability_damage, 0, i32::MAX).map_err(|e| e.at("durability_damage"))
}

record! {
    /// An inline instrument (vanilla `Instrument` direct form).
    pub struct InstrumentDirect {
        /// The sound played.
        pub sound_event: SoundHolder => req "sound_event",
        /// Use duration in seconds.
        pub use_duration: f32 => req "use_duration",
        /// Audible range.
        pub range: f32 => req "range",
        /// Durability lost per use.
        pub durability_damage: i32 => def "durability_damage" = 0,
        /// Tooltip description.
        pub description: Text => req "description",
    }
    check = check_instrument;
}
wire_record!(InstrumentDirect {
    sound_event: Same,
    use_duration: Float,
    range: Float,
    durability_damage: VarInt,
    description: Same,
});

impl LegacyDirect for InstrumentDirect {}

record! {
    /// An inline trim material (vanilla `TrimMaterial` direct form).
    pub struct TrimMaterialDirect {
        /// The palette.
        pub palette_id: Identifier => req "palette_id",
        /// Tooltip description.
        pub description: Text => req "description",
    }
}
wire_record!(TrimMaterialDirect {
    palette_id: Str,
    description: Same
});

impl LegacyDirect for TrimMaterialDirect {}

// =============================================================================================
// Signs, pots, sulfur cubes
// =============================================================================================

/// `sign_text_front` / `sign_text_back`: four lines, their filtered form, color and glow.
#[derive(Debug, Clone, PartialEq)]
pub struct SignText {
    /// The four lines.
    pub messages: Vec<Text>,
    /// The filtered lines, when they differ from `messages`.
    pub filtered_messages: Option<Vec<Text>>,
    /// Text color.
    pub color: DyeColor,
    /// Glowing text.
    pub has_glowing_text: bool,
}

impl SignText {
    /// Normalises `filtered_messages` (equal to `messages` means absent), as vanilla's equality
    /// compares the resolved lists.
    fn normalised(mut self) -> Self {
        if self.filtered_messages.as_ref() == Some(&self.messages) {
            self.filtered_messages = None;
        }
        self
    }
}

impl Codec for SignText {
    fn encode<O: Ops>(&self, ops: &O) -> Result<O::Value> {
        check_list_size(self.messages.len(), 4, 4).map_err(|e| e.at("messages"))?;
        let mut w = MapWriter::new(ops);
        w.req("messages", &self.messages)?;
        w.opt("filtered_messages", &self.filtered_messages)?;
        w.always("color", &self.color)?;
        w.always("has_glowing_text", &self.has_glowing_text)?;
        Ok(w.finish())
    }

    fn decode<O: Ops>(ops: &O, value: &O::Value) -> Result<Self> {
        let r = MapReader::new(ops, value)?;
        let messages: Vec<Text> = r.req("messages")?;
        check_list_size(messages.len(), 4, 4).map_err(|e| e.at("messages"))?;
        let filtered_messages = r
            .lenient::<Vec<Text>>("filtered_messages")
            .filter(|lines| lines.len() == 4);
        Ok(Self {
            messages,
            filtered_messages,
            color: r.def("color", DyeColor::Black)?,
            has_glowing_text: r.def("has_glowing_text", false)?,
        }
        .normalised())
    }
}

/// `ByteBufCodecs.fixedSizeList(4)` of texts: exactly four texts and no count in front of
/// them (26.3 and 26.4 alike); writing another size is an error.
struct Lines;

impl crate::wire::WireAs<Vec<Text>> for Lines {
    fn write(value: &Vec<Text>, w: &mut Writer<'_>) -> Result<()> {
        if value.len() != 4 {
            return Err(Error::invalid(format!(
                "Invalid list size, expected 4, but got {}",
                value.len()
            )));
        }
        for text in value {
            text.write(w)?;
        }
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Vec<Text>> {
        (0..4).map(|_| Text::read(r)).collect()
    }
}

impl Wire for SignText {
    fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        <Lines as crate::wire::WireAs<_>>::write(&self.messages, w)?;
        <Opt<Lines> as crate::wire::WireAs<_>>::write(&self.filtered_messages, w)?;
        self.color.write(w)?;
        w.bool(self.has_glowing_text);
        Ok(())
    }

    fn read(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            messages: <Lines as crate::wire::WireAs<_>>::read(r)?,
            filtered_messages: <Opt<Lines> as crate::wire::WireAs<_>>::read(r)?,
            color: DyeColor::read(r)?,
            has_glowing_text: r.bool()?,
        }
        .normalised())
    }
}

record! {
    /// `pot_decorations`: the sherd (or brick) on each side of a decorated pot.
    pub struct PotDecorations {
        /// Back.
        pub back: Option<ItemStackTemplate> => opt "back",
        /// Left.
        pub left: Option<ItemStackTemplate> => opt "left",
        /// Right.
        pub right: Option<ItemStackTemplate> => opt "right",
        /// Front.
        pub front: Option<ItemStackTemplate> => opt "front",
    }
}
wire_record!(PotDecorations {
    back: Opt<Same>,
    left: Opt<Same>,
    right: Opt<Same>,
    front: Opt<Same>,
});

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::JsonOps;
    use crate::registry::IdTranslation;
    use serde_json::json;

    fn display(split_lines: bool) -> TooltipDisplay {
        TooltipDisplay {
            split_lines,
            hide_tooltip: false,
            hidden_components: Vec::new(),
        }
    }

    #[test]
    fn tooltip_display_network_forms_differ_by_version() {
        // 26.4 (canonical, no translation): split_lines is the first field.
        let mut out = Vec::new();
        display(true).write(&mut Writer::new(&mut out)).unwrap();
        assert_eq!(out, [1, 0, 0]);

        // 26.3: no split_lines field.
        let mut out = Vec::new();
        let mut w = Writer::with_translation(
            &mut out,
            IdTranslation::new(GameVersion::V26_4, GameVersion::V26_3),
        );
        display(true).write(&mut w).unwrap();
        assert_eq!(out, [0, 0]);

        // Reading the 26.3 form defaults split_lines to true, the 26.4 form keeps false.
        let mut r = Reader::with_translation(
            &[0, 0],
            IdTranslation::new(GameVersion::V26_3, GameVersion::V26_4),
        );
        assert_eq!(TooltipDisplay::read(&mut r).unwrap(), display(true));
        let mut r = Reader::new(&[0, 0, 0]);
        assert!(!TooltipDisplay::read(&mut r).unwrap().split_lines);
    }

    #[test]
    fn tooltip_display_saved_form_omits_the_default_split_lines() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            assert_eq!(display(true).encode(&JsonOps).unwrap(), json!({}));
            assert_eq!(
                display(false).encode(&JsonOps).unwrap(),
                json!({"split_lines": false})
            );
            assert_eq!(
                TooltipDisplay::decode(&JsonOps, &json!({"hide_tooltip": true})).unwrap(),
                TooltipDisplay {
                    split_lines: true,
                    hide_tooltip: true,
                    hidden_components: Vec::new(),
                }
            );
        });
        // 26.3 has no split_lines field: it is never written, and a value in item data is
        // ignored (the older codec does not know the key), not kept for the next save.
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            assert_eq!(display(false).encode(&JsonOps).unwrap(), json!({}));
            assert_eq!(
                TooltipDisplay::decode(
                    &JsonOps,
                    &json!({"split_lines": false, "hide_tooltip": true})
                )
                .unwrap(),
                TooltipDisplay {
                    split_lines: true,
                    hide_tooltip: true,
                    hidden_components: Vec::new(),
                }
            );
        });
    }
}
