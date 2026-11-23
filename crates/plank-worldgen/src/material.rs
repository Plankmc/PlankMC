//! Compilation of extracted 26.3 material rules and conditions.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use plank_data::{blocks, registry, worldgen};
use serde_json::{Map, Value};

/// A compiled material rule.
#[derive(Debug)]
pub enum MaterialRule {
    /// Returns one block state.
    Block(u16),
    /// Returns the first child result.
    Sequence(Vec<Arc<Self>>),
    /// Runs a child when its condition passes.
    Condition(Arc<MaterialCondition>, Arc<Self>),
    /// Badlands terracotta bands.
    Bandlands,
    /// Copper or iron ore-vein material selection.
    OreVein(OreVeinRule),
}

/// A compiled material condition.
#[derive(Debug)]
pub enum MaterialCondition {
    /// Stone depth from a floor or ceiling.
    StoneDepth {
        /// Fixed comparison offset.
        offset: i32,
        /// Whether generated surface depth participates.
        add_surface_depth: bool,
        /// Secondary-noise depth range.
        secondary_depth_range: i32,
        /// Floor or ceiling.
        surface_type: SurfaceType,
    },
    /// Water-height comparison.
    Water {
        /// Fixed comparison offset.
        offset: i32,
        /// Surface-depth multiplier.
        surface_depth_multiplier: i32,
        /// Whether stone depth participates.
        add_stone_depth: bool,
    },
    /// Y-anchor comparison.
    YAbove {
        /// Compared anchor.
        anchor: VerticalAnchor,
        /// Surface-depth multiplier.
        surface_depth_multiplier: i32,
        /// Whether stone depth participates.
        add_stone_depth: bool,
    },
    /// Random transition between Y anchors.
    VerticalGradient {
        /// Positional random factory identifier.
        random_name: String,
        /// Always true at or below this anchor.
        true_at_and_below: VerticalAnchor,
        /// Always false at or above this anchor.
        false_at_and_above: VerticalAnchor,
    },
    /// Current biome membership.
    Biome(Vec<u32>),
    /// Named noise interval.
    NoiseThreshold {
        /// Noise registry identifier.
        noise: String,
        /// Inclusive minimum.
        min_threshold: f64,
        /// Inclusive maximum.
        max_threshold: f64,
        /// Whether Y participates in sampling.
        is_3d: bool,
    },
    /// Logical negation.
    Not(Arc<Self>),
    /// Surface hole state.
    Hole,
    /// Steep terrain state.
    Steep,
    /// Above preliminary surface state.
    AbovePreliminarySurface,
}

/// Floor/ceiling side used by stone depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SurfaceType {
    /// Floor.
    Floor,
    /// Ceiling.
    Ceiling,
}

/// Dimension-relative vertical anchor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerticalAnchor {
    /// Absolute block Y.
    Absolute(i32),
    /// Offset above the dimension bottom.
    AboveBottom(i32),
    /// Offset below the dimension top.
    BelowTop(i32),
}

/// Compiled ore-vein fields.
#[derive(Debug, Clone)]
pub struct OreVeinRule {
    /// Vein density function.
    pub density: String,
    /// Richness density function.
    pub richness: String,
    /// Gap density function.
    pub filler_gap: String,
    /// Ore block state.
    pub ore_block: u16,
    /// Raw ore block state.
    pub raw_ore_block: u16,
    /// Filler block state.
    pub filler_block: u16,
    /// Chance of a raw ore block.
    pub raw_ore_chance: f32,
}

/// Material compilation failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialError(String);

impl fmt::Display for MaterialError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for MaterialError {}

/// Seed-bound compiler for named and inline material trees.
#[derive(Debug)]
pub struct MaterialCompiler {
    seed: i64,
    rules: HashMap<String, Arc<MaterialRule>>,
    conditions: HashMap<String, Arc<MaterialCondition>>,
    active_rules: HashSet<String>,
    active_conditions: HashSet<String>,
}

impl MaterialCompiler {
    /// Creates a compiler for one world seed.
    pub fn new(seed: i64) -> Self {
        Self {
            seed,
            rules: HashMap::new(),
            conditions: HashMap::new(),
            active_rules: HashSet::new(),
            active_conditions: HashSet::new(),
        }
    }

    /// World seed retained for evaluator positional factories.
    pub const fn seed(&self) -> i64 {
        self.seed
    }

    /// Compiles one named material rule.
    pub fn compile_rule(&mut self, id: &str) -> Result<Arc<MaterialRule>, MaterialError> {
        if let Some(rule) = self.rules.get(id) {
            return Ok(Arc::clone(rule));
        }
        if !self.active_rules.insert(id.to_owned()) {
            return Err(error(format!("cyclic material rule reference '{id}'")));
        }
        let source = worldgen::material_rule(id)
            .ok_or_else(|| error(format!("unknown material rule '{id}'")))?;
        let value: Value = serde_json::from_str(source)
            .map_err(|cause| error(format!("{id}: invalid JSON: {cause}")))?;
        let result = self.rule(&value);
        self.active_rules.remove(id);
        let rule = result?;
        self.rules.insert(id.to_owned(), Arc::clone(&rule));
        Ok(rule)
    }

    /// Compiles one named material condition.
    pub fn compile_condition(&mut self, id: &str) -> Result<Arc<MaterialCondition>, MaterialError> {
        if let Some(condition) = self.conditions.get(id) {
            return Ok(Arc::clone(condition));
        }
        if !self.active_conditions.insert(id.to_owned()) {
            return Err(error(format!("cyclic material condition reference '{id}'")));
        }
        let source = worldgen::material_condition(id)
            .ok_or_else(|| error(format!("unknown material condition '{id}'")))?;
        let value: Value = serde_json::from_str(source)
            .map_err(|cause| error(format!("{id}: invalid JSON: {cause}")))?;
        let result = self.condition(&value);
        self.active_conditions.remove(id);
        let condition = result?;
        self.conditions
            .insert(id.to_owned(), Arc::clone(&condition));
        Ok(condition)
    }

    fn rule(&mut self, value: &Value) -> Result<Arc<MaterialRule>, MaterialError> {
        if let Some(reference) = value.as_str() {
            return self.compile_rule(reference);
        }
        let object = object(value, "material rule")?;
        let rule = match string(object, "type")? {
            "minecraft:block" => MaterialRule::Block(block(object, "result_state")?),
            "minecraft:sequence" => MaterialRule::Sequence(
                array(object, "sequence")?
                    .iter()
                    .map(|child| self.rule(child))
                    .collect::<Result<_, _>>()?,
            ),
            "minecraft:condition" => MaterialRule::Condition(
                self.condition(field(object, "if_true")?)?,
                self.rule(field(object, "then_run")?)?,
            ),
            "minecraft:bandlands" => MaterialRule::Bandlands,
            "minecraft:ore_vein" => MaterialRule::OreVein(OreVeinRule {
                density: string(object, "density")?.to_owned(),
                richness: string(object, "richness")?.to_owned(),
                filler_gap: string(object, "filler_gap")?.to_owned(),
                ore_block: block(object, "ore_block")?,
                raw_ore_block: block(object, "raw_ore_block")?,
                filler_block: block(object, "filler_block")?,
                raw_ore_chance: float(object, "raw_ore_chance")?,
            }),
            kind => return Err(error(format!("unsupported material rule type '{kind}'"))),
        };
        Ok(Arc::new(rule))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the exhaustive dispatcher mirrors the finite 26.3 material condition codec"
    )]
    fn condition(&mut self, value: &Value) -> Result<Arc<MaterialCondition>, MaterialError> {
        if let Some(reference) = value.as_str() {
            return self.compile_condition(reference);
        }
        let object = object(value, "material condition")?;
        let condition = match string(object, "type")? {
            "minecraft:stone_depth" => MaterialCondition::StoneDepth {
                offset: integer(object, "offset")?,
                add_surface_depth: boolean(object, "add_surface_depth")?,
                secondary_depth_range: integer(object, "secondary_depth_range")?,
                surface_type: match string(object, "surface_type")? {
                    "floor" => SurfaceType::Floor,
                    "ceiling" => SurfaceType::Ceiling,
                    value => return Err(error(format!("unknown surface type '{value}'"))),
                },
            },
            "minecraft:water" => MaterialCondition::Water {
                offset: integer(object, "offset")?,
                surface_depth_multiplier: integer(object, "surface_depth_multiplier")?,
                add_stone_depth: boolean(object, "add_stone_depth")?,
            },
            "minecraft:y_above" => MaterialCondition::YAbove {
                anchor: vertical_anchor(field(object, "anchor")?)?,
                surface_depth_multiplier: integer(object, "surface_depth_multiplier")?,
                add_stone_depth: boolean(object, "add_stone_depth")?,
            },
            "minecraft:vertical_gradient" => MaterialCondition::VerticalGradient {
                random_name: string(object, "random_name")?.to_owned(),
                true_at_and_below: vertical_anchor(field(object, "true_at_and_below")?)?,
                false_at_and_above: vertical_anchor(field(object, "false_at_and_above")?)?,
            },
            "minecraft:biome" => {
                let value = field(object, "biome_is")?;
                let names = if let Some(name) = value.as_str() {
                    vec![name]
                } else {
                    array_value(value, "biome_is")?
                        .iter()
                        .map(|value| {
                            value
                                .as_str()
                                .ok_or_else(|| error("biome name must be a string"))
                        })
                        .collect::<Result<Vec<_>, _>>()?
                };
                let biomes = registry::synced_registry("minecraft:worldgen/biome")
                    .ok_or_else(|| error("missing biome registry"))?;
                MaterialCondition::Biome(
                    names
                        .into_iter()
                        .map(|name| {
                            biomes
                                .id_of(name)
                                .ok_or_else(|| error(format!("unknown biome '{name}'")))
                        })
                        .collect::<Result<_, _>>()?,
                )
            }
            "minecraft:noise_threshold" => MaterialCondition::NoiseThreshold {
                noise: string(object, "noise")?.to_owned(),
                min_threshold: number(object, "min_threshold")?,
                max_threshold: number(object, "max_threshold")?,
                is_3d: optional_boolean(object, "is_3d")?.unwrap_or(false),
            },
            "minecraft:not" => MaterialCondition::Not(self.condition(field(object, "invert")?)?),
            "minecraft:hole" => MaterialCondition::Hole,
            "minecraft:steep" => MaterialCondition::Steep,
            "minecraft:above_preliminary_surface" => MaterialCondition::AbovePreliminarySurface,
            kind => {
                return Err(error(format!(
                    "unsupported material condition type '{kind}'"
                )));
            }
        };
        Ok(Arc::new(condition))
    }
}

fn error(message: impl Into<String>) -> MaterialError {
    MaterialError(message.into())
}

fn object<'a>(value: &'a Value, label: &str) -> Result<&'a Map<String, Value>, MaterialError> {
    value
        .as_object()
        .ok_or_else(|| error(format!("{label} must be an object or reference")))
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, MaterialError> {
    object
        .get(name)
        .ok_or_else(|| error(format!("missing material field '{name}'")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, MaterialError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| error(format!("material field '{name}' must be a string")))
}

fn array<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a [Value], MaterialError> {
    array_value(field(object, name)?, name)
}

fn array_value<'a>(value: &'a Value, name: &str) -> Result<&'a [Value], MaterialError> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| error(format!("material field '{name}' must be an array")))
}

fn boolean(object: &Map<String, Value>, name: &str) -> Result<bool, MaterialError> {
    field(object, name)?
        .as_bool()
        .ok_or_else(|| error(format!("material field '{name}' must be a boolean")))
}

fn optional_boolean(
    object: &Map<String, Value>,
    name: &str,
) -> Result<Option<bool>, MaterialError> {
    object
        .get(name)
        .map(|value| {
            value
                .as_bool()
                .ok_or_else(|| error(format!("material field '{name}' must be a boolean")))
        })
        .transpose()
}

fn integer(object: &Map<String, Value>, name: &str) -> Result<i32, MaterialError> {
    field(object, name)?
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| error(format!("material field '{name}' must be a 32-bit integer")))
}

fn number(object: &Map<String, Value>, name: &str) -> Result<f64, MaterialError> {
    field(object, name)?
        .as_f64()
        .ok_or_else(|| error(format!("material field '{name}' must be a number")))
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "the material codec narrows this bounded JSON number to Java float"
)]
fn float(object: &Map<String, Value>, name: &str) -> Result<f32, MaterialError> {
    number(object, name).map(|value| value as f32)
}

fn block(object: &Map<String, Value>, name: &str) -> Result<u16, MaterialError> {
    let name = string(object, name)?;
    blocks::default_state(name).ok_or_else(|| error(format!("unknown block '{name}'")))
}

fn vertical_anchor(value: &Value) -> Result<VerticalAnchor, MaterialError> {
    let object = object(value, "vertical anchor")?;
    for (name, constructor) in [
        (
            "absolute",
            VerticalAnchor::Absolute as fn(i32) -> VerticalAnchor,
        ),
        ("above_bottom", VerticalAnchor::AboveBottom),
        ("below_top", VerticalAnchor::BelowTop),
    ] {
        if let Some(value) = object.get(name) {
            let value = value
                .as_i64()
                .and_then(|value| i32::try_from(value).ok())
                .ok_or_else(|| error("vertical anchor must be a 32-bit integer"))?;
            return Ok(constructor(value));
        }
    }
    Err(error("unknown vertical anchor"))
}
