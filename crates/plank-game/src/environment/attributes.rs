//! Environment attributes (M9b design D6): `gameplay/sky_light_level`, `visual/sun_angle`,
//! `gameplay/eyeblossom_open`, `gameplay/turtle_egg_hatch_chance`,
//! `gameplay/increased_fire_burnout`, the existing `gameplay/fast_lava` and
//! `gameplay/water_evaporates`, and M11a's `gameplay/monsters_burn` (design D10), evaluated in vanilla's layer order
//! (`EnvironmentAttributeSystem`):
//!
//! 1. the attribute's default ([`DEFINITIONS`]);
//! 2. the dimension type's constant map (its `attributes` in the registry data);
//! 3. the biome layer (positional reads only: the noise biome of the position's quart cell);
//! 4. the dimension's timelines (its `timelines` tag, in tag order) at their clocks' ticks
//!    ([`super::timeline`]);
//! 5. the weather layer, where the dimension can have weather: rain, then thunder, each a
//!    blend toward its value weighted by its level ([`weather_layer`]);
//!
//! and the result clamped to the attribute's range. Each layer modifies the value below it
//! through a modifier ([`Op`]): override, the float operations or the boolean operations.
//!
//! In 26.3 only `increased_fire_burnout` among these attributes comes from biomes, and no
//! dimension type or timeline sets it, so [`increased_fire_burnout`] reads the biome alone; the
//! others do not depend on the position, so the application computes them once per tick for the
//! level ([`level_attributes`], `game::environment`, D4) into
//! [`crate::world::Environment`]. Both facts are pinned by the tests.

use plank_data::game_data::PerVersion;

use plank_types::{BlockPos, Vec3};
use serde_json::Value as Json;

use super::biome_zoom;
use super::timeline::{self, Timeline};
use crate::world::BlockWorld;

/// `minecraft:gameplay/sky_light_level` (float 0..15, default 15).
pub const SKY_LIGHT_LEVEL: &str = "minecraft:gameplay/sky_light_level";
/// `minecraft:visual/sun_angle` (degrees, default 0).
pub const SUN_ANGLE: &str = "minecraft:visual/sun_angle";
/// `minecraft:gameplay/eyeblossom_open` (tri-state, default neither).
pub const EYEBLOSSOM_OPEN: &str = "minecraft:gameplay/eyeblossom_open";
/// `minecraft:gameplay/turtle_egg_hatch_chance` (float 0..1, default 0.002).
pub const TURTLE_EGG_HATCH_CHANCE: &str = "minecraft:gameplay/turtle_egg_hatch_chance";
/// `minecraft:gameplay/increased_fire_burnout` (boolean, default false).
pub const INCREASED_FIRE_BURNOUT: &str = "minecraft:gameplay/increased_fire_burnout";
/// `minecraft:gameplay/fast_lava` (boolean, default false).
pub const FAST_LAVA: &str = "minecraft:gameplay/fast_lava";
/// `minecraft:gameplay/water_evaporates` (boolean, default false).
pub const WATER_EVAPORATES: &str = "minecraft:gameplay/water_evaporates";
/// `minecraft:gameplay/monsters_burn` (boolean, default false; M11a design D10).
pub const MONSTERS_BURN: &str = "minecraft:gameplay/monsters_burn";
/// `minecraft:gameplay/piglins_zombify` (boolean, default true; false in the nether).
pub const PIGLINS_ZOMBIFY: &str = "minecraft:gameplay/piglins_zombify";
/// `minecraft:gameplay/creaking_active` (boolean, default false; true at night, M11c2 CK).
pub const CREAKING_ACTIVE: &str = "minecraft:gameplay/creaking_active";
/// `minecraft:gameplay/nether_portal_spawns_piglin` (boolean, default false; true in the
/// nether and the end).
pub const NETHER_PORTAL_SPAWNS_PIGLIN: &str = "minecraft:gameplay/nether_portal_spawns_piglin";
/// `minecraft:gameplay/bees_stay_in_hive` (boolean, default false; the Overworld's day
/// timeline and the weather layer set it, M12).
pub const BEES_STAY_IN_HIVE: &str = "minecraft:gameplay/bees_stay_in_hive";

/// The value type of an attribute, with its default and range.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// A float (`float` or `angle_degrees`), clamped to the range when it has one.
    Float {
        /// The default value.
        default: f32,
        /// The value range (`AttributeRange.ofFloat`).
        range: Option<(f32, f32)>,
    },
    /// A boolean.
    Bool {
        /// The default value.
        default: bool,
    },
    /// A tri-state: true, false or neither (`None`, `TriState.DEFAULT`).
    TriState,
}

/// An attribute M9b reads.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Definition {
    /// The attribute id.
    pub id: &'static str,
    /// Its value type.
    pub kind: Kind,
}

/// The attributes M9b reads, with vanilla's defaults and ranges (`EnvironmentAttributes`).
pub const DEFINITIONS: [Definition; 12] = [
    Definition {
        id: SKY_LIGHT_LEVEL,
        kind: Kind::Float {
            default: 15.0,
            range: Some((0.0, 15.0)),
        },
    },
    Definition {
        id: SUN_ANGLE,
        kind: Kind::Float {
            default: 0.0,
            range: None,
        },
    },
    Definition {
        id: EYEBLOSSOM_OPEN,
        kind: Kind::TriState,
    },
    Definition {
        id: TURTLE_EGG_HATCH_CHANCE,
        kind: Kind::Float {
            default: 0.002,
            range: Some((0.0, 1.0)),
        },
    },
    Definition {
        id: INCREASED_FIRE_BURNOUT,
        kind: Kind::Bool { default: false },
    },
    Definition {
        id: FAST_LAVA,
        kind: Kind::Bool { default: false },
    },
    Definition {
        id: WATER_EVAPORATES,
        kind: Kind::Bool { default: false },
    },
    Definition {
        id: MONSTERS_BURN,
        kind: Kind::Bool { default: false },
    },
    Definition {
        id: PIGLINS_ZOMBIFY,
        kind: Kind::Bool { default: true },
    },
    Definition {
        id: CREAKING_ACTIVE,
        kind: Kind::Bool { default: false },
    },
    Definition {
        id: NETHER_PORTAL_SPAWNS_PIGLIN,
        kind: Kind::Bool { default: false },
    },
    Definition {
        id: BEES_STAY_IN_HIVE,
        kind: Kind::Bool { default: false },
    },
];

/// The definition of `id`, if M9b reads that attribute.
pub fn definition(id: &str) -> Option<&'static Definition> {
    DEFINITIONS.iter().find(|definition| definition.id == id)
}

impl Definition {
    /// The default value.
    pub fn default_value(&self) -> Value {
        match self.kind {
            Kind::Float { default, .. } => Value::Float(default),
            Kind::Bool { default } => Value::Bool(default),
            Kind::TriState => Value::TriState(None),
        }
    }

    /// `AttributeRange.sanitize`: a float outside its range is clamped.
    pub fn sanitize(&self, value: Value) -> Value {
        match (self.kind, value) {
            (
                Kind::Float {
                    range: Some((min, max)),
                    ..
                },
                Value::Float(v),
            ) if !(v >= min && v <= max) => Value::Float(if v < min { min } else { v.min(max) }),
            _ => value,
        }
    }
}

/// An attribute value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value {
    /// A float.
    Float(f32),
    /// A boolean.
    Bool(bool),
    /// A tri-state (`None`: neither).
    TriState(Option<bool>),
}

impl Value {
    /// The float, or `fallback` for another type.
    pub fn as_f32(self, fallback: f32) -> f32 {
        match self {
            Self::Float(value) => value,
            _ => fallback,
        }
    }

    /// The boolean, or `fallback` for another type.
    pub fn as_bool(self, fallback: bool) -> bool {
        match self {
            Self::Bool(value) => value,
            _ => fallback,
        }
    }

    /// The tri-state (`None` for another type).
    pub fn as_tri_state(self) -> Option<bool> {
        match self {
            Self::TriState(value) => value,
            _ => None,
        }
    }
}

/// A modifier operation (`AttributeModifier.OperationId`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// `override`: the argument replaces the value.
    Override,
    /// `alpha_blend`: `lerp(alpha, value, argument)` (floats).
    AlphaBlend,
    /// `add` (floats).
    Add,
    /// `subtract` (floats).
    Subtract,
    /// `multiply` (floats).
    Multiply,
    /// `minimum` (floats).
    Minimum,
    /// `maximum` (floats).
    Maximum,
    /// `and` (booleans).
    And,
    /// `nand` (booleans).
    Nand,
    /// `or` (booleans).
    Or,
    /// `nor` (booleans).
    Nor,
    /// `xor` (booleans).
    Xor,
    /// `xnor` (booleans).
    Xnor,
}

impl Op {
    /// The operation named `name`.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "override" => Self::Override,
            "alpha_blend" => Self::AlphaBlend,
            "add" => Self::Add,
            "subtract" => Self::Subtract,
            "multiply" => Self::Multiply,
            "minimum" => Self::Minimum,
            "maximum" => Self::Maximum,
            "and" => Self::And,
            "nand" => Self::Nand,
            "or" => Self::Or,
            "nor" => Self::Nor,
            "xor" => Self::Xor,
            "xnor" => Self::Xnor,
            _ => return None,
        })
    }

    /// Whether the attribute type's modifier library has the operation (override always).
    pub fn allowed_for(self, kind: Kind) -> bool {
        match self {
            Self::Override => true,
            Self::AlphaBlend
            | Self::Add
            | Self::Subtract
            | Self::Multiply
            | Self::Minimum
            | Self::Maximum => matches!(kind, Kind::Float { .. }),
            Self::And | Self::Nand | Self::Or | Self::Nor | Self::Xor | Self::Xnor => {
                matches!(kind, Kind::Bool { .. })
            }
        }
    }
}

/// A modifier's argument: a float with its blend alpha (1 except for `alpha_blend`), a
/// boolean or a tri-state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Argument {
    /// A float argument (`FloatWithAlpha` for `alpha_blend`).
    Float {
        /// The value.
        value: f32,
        /// The blend alpha.
        alpha: f32,
    },
    /// A boolean argument.
    Bool(bool),
    /// A tri-state argument.
    TriState(Option<bool>),
}

impl Argument {
    /// The keyframe interpolation of arguments: floats `Mth.lerp` (both parts of an
    /// `alpha_blend` argument), everything else a step at 1 (`LerpFunction.ofStep(1)`).
    pub fn lerp(alpha: f32, from: Self, to: Self) -> Self {
        match (from, to) {
            (
                Self::Float {
                    value: from_value,
                    alpha: from_alpha,
                },
                Self::Float {
                    value: to_value,
                    alpha: to_alpha,
                },
            ) => Self::Float {
                value: lerp(alpha, from_value, to_value),
                alpha: lerp(alpha, from_alpha, to_alpha),
            },
            _ if alpha >= 1.0 => to,
            _ => from,
        }
    }

    /// The argument of a value of `kind` under `op`, from its JSON: a number (or `{value,
    /// alpha}` for `alpha_blend`), a boolean, or a tri-state (a boolean or `"true"`,
    /// `"false"`, `"default"`).
    pub fn parse(kind: Kind, op: Op, json: &Json) -> Option<Self> {
        match kind {
            Kind::Float { .. } => {
                if let Some(value) = json_f32(json) {
                    return Some(Self::Float { value, alpha: 1.0 });
                }
                if op != Op::AlphaBlend {
                    return None;
                }
                let value = json_f32(json.get("value")?)?;
                let alpha = json.get("alpha").map_or(Some(1.0), json_f32)?;
                Some(Self::Float { value, alpha })
            }
            Kind::Bool { .. } => json.as_bool().map(Self::Bool),
            Kind::TriState => match json {
                Json::Bool(value) => Some(Self::TriState(Some(*value))),
                Json::String(name) => match name.as_str() {
                    "true" => Some(Self::TriState(Some(true))),
                    "false" => Some(Self::TriState(Some(false))),
                    "default" => Some(Self::TriState(None)),
                    _ => None,
                },
                _ => None,
            },
        }
    }
}

/// `Mth.lerp(delta, from, to)` in `f32`: `from + delta × (to − from)`.
pub fn lerp(delta: f32, from: f32, to: f32) -> f32 {
    from + delta * (to - from)
}

/// A JSON number as Java's `Codec.FLOAT` reads it: the decimal text parsed as an `f32`
/// (serde keeps the shortest `f64` text of the number, which is the data's own text).
pub fn json_f32(json: &Json) -> Option<f32> {
    let number = json.as_number()?;
    number.to_string().parse().ok()
}

/// The modifier `op` with `argument` over `subject` (`AttributeModifier.apply`).
pub fn apply(op: Op, subject: Value, argument: Argument) -> Value {
    match (op, subject, argument) {
        (Op::Override, _, Argument::Float { value, .. }) => Value::Float(value),
        (Op::Override, _, Argument::Bool(value)) => Value::Bool(value),
        (Op::Override, _, Argument::TriState(value)) => Value::TriState(value),
        (op, Value::Float(subject), Argument::Float { value, alpha }) => Value::Float(match op {
            Op::AlphaBlend => lerp(alpha, subject, value),
            Op::Add => subject + value,
            Op::Subtract => subject - value,
            Op::Multiply => subject * value,
            Op::Minimum => {
                if value < subject {
                    value
                } else {
                    subject
                }
            }
            Op::Maximum => {
                if value > subject {
                    value
                } else {
                    subject
                }
            }
            _ => subject,
        }),
        (op, Value::Bool(subject), Argument::Bool(argument)) => Value::Bool(match op {
            Op::And => argument && subject,
            Op::Nand => !argument || !subject,
            Op::Or => argument || subject,
            Op::Nor => !argument && !subject,
            Op::Xor => argument ^ subject,
            Op::Xnor => argument == subject,
            _ => subject,
        }),
        _ => subject,
    }
}

/// A modifier entry of an attribute map: a plain value (override) or `{modifier, argument}`.
fn parse_entry(kind: Kind, json: &Json) -> Option<(Op, Argument)> {
    if let Some(argument) = Argument::parse(kind, Op::Override, json) {
        return Some((Op::Override, argument));
    }
    let op = Op::parse(json.get("modifier")?.as_str()?)?;
    if !op.allowed_for(kind) {
        return None;
    }
    Some((op, Argument::parse(kind, op, json.get("argument")?)?))
}

/// An attribute map's entries for the attributes M9b reads: attribute, operation, argument.
type MapEntries = Vec<(&'static str, Op, Argument)>;

/// The entries of an attribute map (`EnvironmentAttributeMap`) for the attributes M9b reads.
fn parse_map(json: Option<&Json>) -> MapEntries {
    let Some(map) = json.and_then(Json::as_object) else {
        return Vec::new();
    };
    DEFINITIONS
        .iter()
        .filter_map(|definition| {
            let (op, argument) = parse_entry(definition.kind, map.get(definition.id)?)?;
            Some((definition.id, op, argument))
        })
        .collect()
}

/// The facts of a dimension type the environment reads.
#[derive(Debug, Clone, PartialEq)]
pub struct Dimension {
    /// The dimension type id, e.g. `minecraft:overworld`.
    pub name: String,
    /// `has_skylight`.
    pub has_skylight: bool,
    /// `has_ceiling`.
    pub has_ceiling: bool,
    /// `ambient_light` (`getLightLevelDependentMagicValue`'s floor).
    pub ambient_light: f32,
    /// The `infiniburn` block tag, without `#`.
    pub infiniburn: String,
    /// The timelines of its `timelines` tag or list, in order.
    pub timelines: Vec<&'static Timeline>,
    /// Its constant map's entries for the attributes M9b reads.
    constants: MapEntries,
    /// `visual/cloud_height` (default 192.33).
    pub cloud_height: f32,
    /// `visual/cloud_color` as ARGB (default 0, fully transparent: no clouds).
    pub cloud_color: u32,
}

impl Dimension {
    /// `Level.canHaveWeather`: sky light, no ceiling and not the end (vanilla tests the level
    /// key; Plank's levels are named after their dimension types).
    pub fn can_have_weather(&self) -> bool {
        self.has_skylight && !self.has_ceiling && self.name != "minecraft:the_end"
    }

    /// The constant map's entry for `attribute`.
    fn constant(&self, attribute: &str) -> Option<(Op, Argument)> {
        self.constants
            .iter()
            .find(|(id, _, _)| *id == attribute)
            .map(|&(_, op, argument)| (op, argument))
    }
}

/// Every dimension type of the registry data.
pub fn dimensions() -> &'static [Dimension] {
    static DIMENSIONS: PerVersion<Vec<Dimension>> = PerVersion::new();
    #[cfg(test)]
    plank_mojang::testing::install_registries().expect("official server jar");
    DIMENSIONS.get_or_init(|| {
        plank_data::registry::registry_data("minecraft:dimension_type")
            .unwrap_or_default()
            .iter()
            .filter_map(|(id, json)| Some(parse_dimension(id, &serde_json::from_str(json).ok()?)))
            .collect()
    })
}

/// The dimension type `name` (a full identifier).
pub fn dimension(name: &str) -> Option<&'static Dimension> {
    dimensions().iter().find(|dimension| dimension.name == name)
}

fn parse_dimension(name: &str, json: &Json) -> Dimension {
    let flag = |key: &str| json.get(key).and_then(Json::as_bool).unwrap_or(false);
    let infiniburn = json
        .get("infiniburn")
        .and_then(Json::as_str)
        .map_or_else(String::new, |tag| tag.trim_start_matches('#').to_owned());
    let attributes = json.get("attributes");
    #[allow(clippy::cast_possible_truncation, reason = "a float in the codec")]
    let cloud_height = attributes
        .and_then(|attributes| attributes.get("minecraft:visual/cloud_height"))
        .and_then(Json::as_f64)
        .unwrap_or(192.33) as f32;
    let cloud_color = attributes
        .and_then(|attributes| attributes.get("minecraft:visual/cloud_color"))
        .and_then(Json::as_str)
        .and_then(parse_argb)
        .unwrap_or(0);
    Dimension {
        name: name.to_owned(),
        has_skylight: flag("has_skylight"),
        has_ceiling: flag("has_ceiling"),
        #[allow(clippy::cast_possible_truncation, reason = "a float in the codec")]
        ambient_light: json
            .get("ambient_light")
            .and_then(Json::as_f64)
            .unwrap_or(0.0) as f32,
        infiniburn,
        timelines: resolve_timelines(json.get("timelines")),
        constants: parse_map(json.get("attributes")),
        cloud_height,
        cloud_color,
    }
}

/// A `#aarrggbb` colour string as ARGB.
fn parse_argb(text: &str) -> Option<u32> {
    u32::from_str_radix(text.strip_prefix('#')?, 16).ok()
}

impl Dimension {
    /// `Entity.isInClouds` at `pos` with the entity's box height: the dimension's cloud
    /// colour must be visible (alpha not 0), the box top must reach the cloud bottom and the
    /// entity's feet must be no higher than the cloud layer's top (bottom plus four).
    pub fn is_in_clouds(&self, pos: Vec3, bb_height: f32) -> bool {
        if self.cloud_color >> 24 == 0 {
            return false;
        }
        let bottom = f64::from(self.cloud_height);
        if pos.y + f64::from(bb_height) < bottom {
            return false;
        }
        pos.y <= bottom + 4.0
    }
}

/// A timeline holder set: `#tag` (resolved through the network tags), one id or a list.
fn resolve_timelines(json: Option<&Json>) -> Vec<&'static Timeline> {
    let ids: Vec<String> = match json {
        Some(Json::String(text)) => match text.strip_prefix('#') {
            Some(tag) => {
                let registry = plank_data::registry::synced_registry("minecraft:timeline");
                plank_data::tags::registry_tag("minecraft:timeline", tag).map_or_else(
                    Vec::new,
                    |tag| {
                        tag.ids
                            .iter()
                            .filter_map(|&id| registry?.entry(id).map(str::to_owned))
                            .collect()
                    },
                )
            }
            None => vec![text.clone()],
        },
        Some(Json::Array(list)) => list
            .iter()
            .filter_map(|id| id.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    ids.iter().filter_map(|id| timeline::timeline(id)).collect()
}

/// Each biome's attribute-map entries for the attributes M9b reads, by biome network id.
fn biome_maps() -> &'static [MapEntries] {
    static MAPS: PerVersion<Vec<MapEntries>> = PerVersion::new();
    MAPS.get_or_init(|| {
        let data =
            plank_data::registry::registry_data("minecraft:worldgen/biome").unwrap_or_default();
        let Some(registry) = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        else {
            return Vec::new();
        };
        registry
            .entries
            .iter()
            .map(|name| {
                data.iter()
                    .find(|(id, _)| id == name)
                    .and_then(|(_, json)| serde_json::from_str::<Json>(json).ok())
                    .map_or_else(Vec::new, |json| parse_map(json.get("attributes")))
            })
            .collect()
    })
}

/// The biome `biome`'s entry for `attribute`.
fn biome_entry(biome: u32, attribute: &str) -> Option<(Op, Argument)> {
    biome_maps()
        .get(usize::try_from(biome).ok()?)?
        .iter()
        .find(|(id, _, _)| *id == attribute)
        .map(|&(_, op, argument)| (op, argument))
}

/// The rain level and the thunder level the weather layer reads (`Level.getRainLevel(1)` and
/// `Level.getThunderLevel(1)`, the latter already multiplied by the rain level).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WeatherLevels {
    /// The rain level, 0–1.
    pub rain_level: f32,
    /// The thunder level times the rain level, 0–1.
    pub thunder_level: f32,
}

/// The rain and thunder values of `sky_light_level`: alpha blends toward 4 with alpha 0.3125
/// and 0.52734375 (code constants in vanilla, `WeatherAttributes.RAIN` and `THUNDER`; none of
/// the other attributes M9b reads has a weather value).
const SKY_LIGHT_RAIN: (f32, f32) = (4.0, 0.3125);
const SKY_LIGHT_THUNDER: (f32, f32) = (4.0, 0.527_343_75);

/// The weather layer of `sky_light_level` (`WeatherAttributes.addLayer`): thunder weighs
/// `thunder_level`, rain `rain_level − thunder_level`; rain first, each skipped at weight 0, is
/// `lerp(weight, value, alpha_blend(value))`, all in `f32` (S9).
pub fn weather_layer(value: f32, weather: WeatherLevels) -> f32 {
    let thunder = weather.thunder_level;
    let rain = weather.rain_level - thunder;
    let mut value = value;
    if rain > 0.0 {
        let blended = lerp(SKY_LIGHT_RAIN.1, value, SKY_LIGHT_RAIN.0);
        value = lerp(rain, value, blended);
    }
    if thunder > 0.0 {
        let blended = lerp(SKY_LIGHT_THUNDER.1, value, SKY_LIGHT_THUNDER.0);
        value = lerp(thunder, value, blended);
    }
    value
}

/// `getDimensionValue(attribute)`: the attribute's value for the level, without the biome
/// layer; `clock_ticks` gives a world clock's total ticks.
pub fn dimension_value(
    dimension: Option<&Dimension>,
    definition: &Definition,
    clock_ticks: &dyn Fn(&str) -> i64,
    weather: WeatherLevels,
) -> Value {
    let mut value = definition.default_value();
    let Some(dimension) = dimension else {
        return value;
    };
    if let Some((op, argument)) = dimension.constant(definition.id) {
        value = apply(op, value, argument);
    }
    for timeline in &dimension.timelines {
        if let Some(track) = timeline.track(definition.id) {
            value = track.apply(value, clock_ticks(&timeline.clock));
        }
    }
    if dimension.can_have_weather() {
        if definition.id == SKY_LIGHT_LEVEL {
            value = Value::Float(weather_layer(value.as_f32(15.0), weather));
        }
        // WeatherAttributes sets bees_stay_in_hive in rain and thunder; the boolean
        // lerp reads any positive level as true.
        if definition.id == BEES_STAY_IN_HIVE
            && (weather.rain_level > 0.0 || weather.thunder_level > 0.0)
        {
            value = Value::Bool(true);
        }
    }
    definition.sanitize(value)
}

/// `Level.skyDarken`: `(int)(15 − sky_light_level)`.
#[allow(clippy::cast_possible_truncation, reason = "Java's (int) narrowing")]
pub fn sky_darken(sky_light_level: f32) -> i32 {
    (15.0 - sky_light_level) as i32
}

/// The level's attribute values the rules read from the per-tick snapshot (D4).
#[derive(Debug, Clone, Copy, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent boolean attributes of vanilla"
)]
pub struct LevelAttributes {
    /// `gameplay/sky_light_level`.
    pub sky_light_level: f32,
    /// `Level.skyDarken` from it.
    pub sky_darken: i32,
    /// `visual/sun_angle`, in degrees.
    pub sun_angle: f32,
    /// `gameplay/eyeblossom_open`.
    pub eyeblossom_open: Option<bool>,
    /// `gameplay/turtle_egg_hatch_chance`.
    pub turtle_egg_hatch_chance: f32,
    /// `gameplay/fast_lava`.
    pub fast_lava: bool,
    /// `gameplay/water_evaporates`.
    pub water_evaporates: bool,
    /// `gameplay/monsters_burn` (M11a design D10: the overworld's day timeline sets it from
    /// tick 23460 to 12542).
    pub monsters_burn: bool,
    /// `gameplay/creaking_active` (M11c2 CK: the day timeline sets it from 12600 to 23401).
    pub creaking_active: bool,
    /// `gameplay/nether_portal_spawns_piglin` (the nether and the end set it true).
    pub nether_portal_spawns_piglin: bool,
}

/// The level's attribute values in `dimension` (the defaults for an unknown one) with its
/// clocks at `clock_ticks` and the weather `weather` (ignored where the dimension cannot have
/// weather).
pub fn level_attributes(
    dimension: Option<&Dimension>,
    clock_ticks: &dyn Fn(&str) -> i64,
    weather: WeatherLevels,
) -> LevelAttributes {
    let value = |id: &str| {
        definition(id).map_or(Value::Bool(false), |definition| {
            dimension_value(dimension, definition, clock_ticks, weather)
        })
    };
    let sky_light_level = value(SKY_LIGHT_LEVEL).as_f32(15.0);
    LevelAttributes {
        sky_light_level,
        sky_darken: sky_darken(sky_light_level),
        sun_angle: value(SUN_ANGLE).as_f32(0.0),
        eyeblossom_open: value(EYEBLOSSOM_OPEN).as_tri_state(),
        turtle_egg_hatch_chance: value(TURTLE_EGG_HATCH_CHANCE).as_f32(0.002),
        fast_lava: value(FAST_LAVA).as_bool(false),
        water_evaporates: value(WATER_EVAPORATES).as_bool(false),
        monsters_burn: value(MONSTERS_BURN).as_bool(false),
        creaking_active: value(CREAKING_ACTIVE).as_bool(false),
        nether_portal_spawns_piglin: value(NETHER_PORTAL_SPAWNS_PIGLIN).as_bool(false),
    }
}

/// `LevelReader.getLightLevelDependentMagicValue` for a raw brightness `brightness` (0–15)
/// in a dimension with ambient light `ambient_light`: the curved brightness lerped toward 1.
pub fn light_level_dependent_magic_value(brightness: i32, ambient_light: f32) -> f32 {
    #[allow(clippy::cast_precision_loss, reason = "a light level")]
    let v = brightness as f32 / 15.0;
    let curved = v / (4.0 - 3.0 * v);
    lerp(ambient_light, curved, 1.0)
}

/// The ambient light of the dimension type `name` (0 for an unknown one).
pub fn ambient_light(name: &str) -> f32 {
    dimension(name).map_or(0.0, |dimension| dimension.ambient_light)
}

/// `gameplay/bees_stay_in_hive` at `pos`: the dimension's timelines at their clocks' ticks
/// (the Overworld's day timeline keeps bees in from 12542 to 23460) and the weather layer
/// where the dimension can have weather (M12; `BeehiveBlockEntity.releaseOccupant`,
/// `Bee.wantsToEnterHive`).
pub fn bees_stay_in_hive(world: &dyn BlockWorld) -> bool {
    let Some(definition) = definition(BEES_STAY_IN_HIVE) else {
        return false;
    };
    let environment = world.context_ref().environment;
    let clock = |name: &str| {
        if name == "minecraft:overworld" {
            environment.day_time
        } else {
            0
        }
    };
    let weather = WeatherLevels {
        rain_level: environment.rain_level,
        thunder_level: environment.thunder_level,
    };
    dimension_value(
        dimension(environment.dimension),
        definition,
        &clock,
        weather,
    )
    .as_bool(false)
}

/// `gameplay/increased_fire_burnout` at `pos` (a biome attribute): fire burns out its
/// neighbours faster (D20). No dimension type or timeline sets it (pinned by the tests), so
/// the biome layer over the default is the whole value. Not full resolution: 26.3 reads the
/// noise cell of the position's quart, 26.4 the block.
pub fn increased_fire_burnout(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let biome = biome_zoom::attribute_biome(world, pos, false);
    biome_increased_fire_burnout(biome)
}

/// `gameplay/increased_fire_burnout` in the biome with id `biome`.
pub fn biome_increased_fire_burnout(biome: u32) -> bool {
    let default = Value::Bool(false);
    biome_entry(biome, INCREASED_FIRE_BURNOUT)
        .map_or(default, |(op, argument)| apply(op, default, argument))
        .as_bool(false)
}

/// `gameplay/can_pillager_patrol_spawn` (M11c1 IP).
pub const CAN_PILLAGER_PATROL_SPAWN: &str = "minecraft:gameplay/can_pillager_patrol_spawn";

/// `gameplay/can_pillager_patrol_spawn` at `pos` (M11c1 IP, the patrol spawner): the layers in
/// order, the biome of the position's quart cell (the mushroom fields refuse) and the
/// dimension's timelines with the overworld clock at the level's day time (the early game
/// timeline refuses before tick 120000).
pub fn can_pillager_patrol_spawn(world: &dyn crate::world::BlockWorld, pos: BlockPos) -> bool {
    let Some(definition) = definition(CAN_PILLAGER_PATROL_SPAWN) else {
        return true;
    };
    let environment = world.context_ref().environment;
    let dimension = dimension(environment.dimension);
    let mut value = definition.default_value();
    if let Some((op, argument)) = dimension.and_then(|d| d.constant(definition.id)) {
        value = apply(op, value, argument);
    }
    let biome = biome_zoom::attribute_biome(world, pos, false);
    if let Some((op, argument)) = biome_entry(biome, definition.id) {
        value = apply(op, value, argument);
    }
    for timeline in dimension.map_or(&[][..], |d| &d.timelines[..]) {
        if let Some(track) = timeline.track(definition.id) {
            let clock: &str = &timeline.clock;
            let ticks = if clock == "minecraft:overworld" {
                environment.day_time
            } else {
                0
            };
            value = track.apply(value, ticks);
        }
    }
    definition.sanitize(value).as_bool(true)
}

#[cfg(test)]
#[path = "attributes_tests.rs"]
mod tests;
