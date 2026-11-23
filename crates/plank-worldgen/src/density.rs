//! Compilation and point sampling of the data-driven 26.3 density graph.
//!
//! This module is the scalar foundation used by the cell interpolator and terrain filler. It
//! decodes the committed data-pack trees, resolves registry references, and binds named noise
//! parameters to the world's positional random factory. Cache and interpolation nodes preserve
//! their mathematical input for scalar sampling; chunk-local storage and cell interpolation are
//! layered on top rather than changing the expression graph.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use plank_data::worldgen;
use serde_json::{Map, Value};

use crate::noise::{BlendedNoise, BlendedSampler, Noise, NoiseStack, NormalNoise};
use crate::random::Random;

type Expr = Arc<Node>;

/// A block position at which a density function is sampled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DensityPos {
    /// Block X.
    pub x: i32,
    /// Block Y.
    pub y: i32,
    /// Block Z.
    pub z: i32,
}

impl DensityPos {
    /// Creates a density sample position.
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    fn coordinate(self, axis: Axis) -> i32 {
        match axis {
            Axis::X => self.x,
            Axis::Y => self.y,
            Axis::Z => self.z,
        }
    }

    fn with_coordinate(mut self, axis: Axis, coordinate: i32) -> Self {
        match axis {
            Axis::X => self.x = coordinate,
            Axis::Y => self.y = coordinate,
            Axis::Z => self.z = coordinate,
        }
        self
    }
}

/// A data or compilation error in the worldgen graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DensityError(String);

impl DensityError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl fmt::Display for DensityError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for DensityError {}

/// Compiles extracted density and noise settings for one world seed.
#[derive(Debug, Clone, Copy)]
pub struct DensityCompiler {
    seed: i64,
}

impl DensityCompiler {
    /// Creates a compiler for `seed`.
    pub const fn new(seed: i64) -> Self {
        Self { seed }
    }

    /// Number of extracted density-function definitions.
    pub const fn density_function_count(&self) -> usize {
        worldgen::DENSITY_FUNCTIONS.len()
    }

    /// Number of extracted noise parameter definitions.
    pub const fn noise_count(&self) -> usize {
        worldgen::NOISES.len()
    }

    /// Compiles one `minecraft:worldgen/noise_settings` entry.
    pub fn compile_settings(&self, id: &str) -> Result<CompiledNoiseSettings, DensityError> {
        let source = worldgen::noise_settings(id)
            .ok_or_else(|| DensityError::new(format!("unknown noise settings '{id}'")))?;
        let root: Value = serde_json::from_str(source)
            .map_err(|error| DensityError::new(format!("{id}: invalid JSON: {error}")))?;
        let object = root
            .as_object()
            .ok_or_else(|| DensityError::new(format!("{id}: settings must be an object")))?;
        let legacy_random_source = bool_field(object, "legacy_random_source")?;
        let mut builder = Builder::new(self.seed, legacy_random_source);

        // Compile every extracted definition once. Besides warming the memo, this makes unknown
        // node forms and broken references fail at startup rather than in a distant chunk.
        for (name, _) in worldgen::DENSITY_FUNCTIONS {
            builder.named(name)?;
        }

        let noise = object_field(object, "noise")?;
        let min_y = i32_field(noise, "min_y")?;
        let height = i32_field(noise, "height")?;
        let router_json = object_field(object, "noise_router")?;
        let mut fields = HashMap::with_capacity(router_json.len());
        for (name, value) in router_json {
            fields.insert(name.clone(), builder.expr(value)?);
        }
        let final_density = fields
            .get("final_density")
            .cloned()
            .ok_or_else(|| DensityError::new(format!("{id}: router lacks final_density")))?;
        let chunk_surface_level = fields
            .get("chunk_surface_level")
            .cloned()
            .ok_or_else(|| DensityError::new(format!("{id}: router lacks chunk_surface_level")))?;

        Ok(CompiledNoiseSettings {
            min_y,
            height,
            default_block: string_field(object, "default_block")?.to_owned(),
            default_fluid: string_field(object, "default_fluid")?.to_owned(),
            legacy_random_source,
            router: NoiseRouter {
                fields,
                final_density,
                chunk_surface_level,
            },
        })
    }
}

/// Compiled settings and their bound noise router.
#[derive(Debug)]
pub struct CompiledNoiseSettings {
    min_y: i32,
    height: i32,
    default_block: String,
    default_fluid: String,
    legacy_random_source: bool,
    router: NoiseRouter,
}

impl CompiledNoiseSettings {
    /// Bottom build height.
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    /// Build height.
    pub const fn height(&self) -> i32 {
        self.height
    }

    /// Default solid block identifier.
    pub fn default_block(&self) -> &str {
        &self.default_block
    }

    /// Default fluid block identifier.
    pub fn default_fluid(&self) -> &str {
        &self.default_fluid
    }

    /// Whether these settings use the legacy worldgen random.
    pub const fn legacy_random_source(&self) -> bool {
        self.legacy_random_source
    }

    /// Bound density router.
    pub const fn router(&self) -> &NoiseRouter {
        &self.router
    }
}

/// Named outputs of a compiled noise router.
#[derive(Debug)]
pub struct NoiseRouter {
    fields: HashMap<String, Expr>,
    final_density: Expr,
    chunk_surface_level: Expr,
}

impl NoiseRouter {
    /// Samples the final terrain density.
    pub fn final_density(&self, pos: DensityPos) -> f32 {
        self.final_density.sample(pos)
    }

    /// Samples the preliminary chunk surface level.
    pub fn chunk_surface_level(&self, pos: DensityPos) -> f32 {
        self.chunk_surface_level.sample(pos)
    }

    /// Samples another named router output.
    pub fn sample(&self, name: &str, pos: DensityPos) -> Option<f32> {
        self.fields.get(name).map(|node| node.sample(pos))
    }
}

#[derive(Debug, Clone, Copy)]
enum Axis {
    X,
    Y,
    Z,
}

#[derive(Debug, Clone, Copy)]
enum Unary {
    Abs,
    Cube,
    HalfNegative,
    Negate,
    QuarterNegative,
    Square,
    Squeeze,
}

#[derive(Debug, Clone, Copy)]
enum Binary {
    Add,
    Div,
    Max,
    Min,
    Mul,
    Sub,
}

#[derive(Debug, Clone, Copy)]
enum DistanceMetric {
    Euclidean,
    Manhattan,
    Chebyshev,
}

#[derive(Debug)]
struct SplinePoint {
    location: f32,
    derivative: f32,
    value: Expr,
}

#[derive(Debug)]
enum Node {
    Constant(f32),
    Unary(Unary, Expr),
    Binary(Binary, Expr, Expr),
    Clamp {
        input: Expr,
        min: f32,
        max: f32,
    },
    Gradient {
        axis: Axis,
        from_coordinate: i32,
        to_coordinate: i32,
        from_value: f32,
        to_value: f32,
    },
    Noise {
        sampler: Arc<NoiseStack>,
        xz_scale: f64,
        y_scale: f64,
        shift_x: Expr,
        shift_z: Expr,
    },
    Shift {
        sampler: Arc<NoiseStack>,
        kind: ShiftKind,
    },
    Blended(Arc<BlendedSampler>),
    RangeChoice {
        input: Expr,
        min: f32,
        max: f32,
        inside: Expr,
        outside: Expr,
    },
    Lerp {
        alpha: Expr,
        first: Expr,
        second: Expr,
    },
    Spline {
        coordinate: Expr,
        points: Vec<SplinePoint>,
    },
    Slice {
        axis: Axis,
        coordinate: i32,
        input: Expr,
    },
    Distance {
        metric: DistanceMetric,
        point: DensityPos,
    },
    IntervalSelect {
        input: Expr,
        thresholds: Vec<f32>,
        functions: Vec<Expr>,
    },
    FindTopSurface {
        density: Expr,
        lower: Expr,
        upper: Expr,
        cell_height: i32,
    },
    // Fresh terrain has no old-chunk blend or structure beard contribution.
    FreshBlendAlpha,
    FreshZero,
    // End-island parity is implemented by the terrain stage; keeping the node distinct avoids
    // confusing it with a data constant while all settings can still compile.
    EndOuterIslands,
}

#[derive(Debug, Clone, Copy)]
enum ShiftKind {
    A,
    B,
}

impl Node {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::too_many_lines,
        reason = "the exhaustive node dispatcher mirrors Java's float/int density semantics"
    )]
    fn sample(&self, pos: DensityPos) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Unary(operation, input) => {
                let value = input.sample(pos);
                match operation {
                    Unary::Abs => value.abs(),
                    Unary::Cube => value * value * value,
                    Unary::HalfNegative => {
                        if value < 0.0 {
                            value * 0.5
                        } else {
                            value
                        }
                    }
                    Unary::Negate => -value,
                    Unary::QuarterNegative => {
                        if value < 0.0 {
                            value * 0.25
                        } else {
                            value
                        }
                    }
                    Unary::Square => value * value,
                    Unary::Squeeze => {
                        let value = value.clamp(-1.0, 1.0);
                        value * 0.5 - value * value * value / 24.0
                    }
                }
            }
            Self::Binary(operation, left, right) => {
                let left = left.sample(pos);
                let right = right.sample(pos);
                match operation {
                    Binary::Add => left + right,
                    Binary::Div => left / right,
                    Binary::Max => left.max(right),
                    Binary::Min => left.min(right),
                    Binary::Mul => left * right,
                    Binary::Sub => left - right,
                }
            }
            Self::Clamp { input, min, max } => input.sample(pos).clamp(*min, *max),
            Self::Gradient {
                axis,
                from_coordinate,
                to_coordinate,
                from_value,
                to_value,
            } => {
                let coordinate = pos.coordinate(*axis);
                if coordinate <= *from_coordinate {
                    *from_value
                } else if coordinate >= *to_coordinate {
                    *to_value
                } else {
                    let alpha = (coordinate - from_coordinate) as f32
                        / (to_coordinate - from_coordinate) as f32;
                    from_value + alpha * (to_value - from_value)
                }
            }
            Self::Noise {
                sampler,
                xz_scale,
                y_scale,
                shift_x,
                shift_z,
            } => sampler.get(
                f64::from(pos.x) * xz_scale + f64::from(shift_x.sample(pos)),
                f64::from(pos.y) * y_scale,
                f64::from(pos.z) * xz_scale + f64::from(shift_z.sample(pos)),
            ),
            Self::Shift { sampler, kind } => match kind {
                ShiftKind::A => {
                    sampler.get(f64::from(pos.x) * 0.25, 0.0, f64::from(pos.z) * 0.25) * 4.0
                }
                ShiftKind::B => {
                    sampler.get(f64::from(pos.z) * 0.25, f64::from(pos.x) * 0.25, 0.0) * 4.0
                }
            },
            Self::Blended(sampler) => sampler.sample(pos.x, pos.y, pos.z),
            Self::RangeChoice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                let value = input.sample(pos);
                if value >= *min && value < *max {
                    inside.sample(pos)
                } else {
                    outside.sample(pos)
                }
            }
            Self::Lerp {
                alpha,
                first,
                second,
            } => {
                let alpha = alpha.sample(pos);
                let first = first.sample(pos);
                first + alpha * (second.sample(pos) - first)
            }
            Self::Spline { coordinate, points } => {
                sample_spline(coordinate.sample(pos), points, pos)
            }
            Self::Slice {
                axis,
                coordinate,
                input,
            } => input.sample(pos.with_coordinate(*axis, *coordinate)),
            Self::Distance { metric, point } => {
                let dx = (pos.x - point.x).unsigned_abs() as f32;
                let dy = (pos.y - point.y).unsigned_abs() as f32;
                let dz = (pos.z - point.z).unsigned_abs() as f32;
                match metric {
                    DistanceMetric::Euclidean => (dx * dx + dy * dy + dz * dz).sqrt(),
                    DistanceMetric::Manhattan => dx + dy + dz,
                    DistanceMetric::Chebyshev => dx.max(dy).max(dz),
                }
            }
            Self::IntervalSelect {
                input,
                thresholds,
                functions,
            } => {
                let value = input.sample(pos);
                let index = thresholds
                    .iter()
                    .position(|threshold| value < *threshold)
                    .unwrap_or(functions.len() - 1);
                functions[index].sample(pos)
            }
            Self::FindTopSurface {
                density,
                lower,
                upper,
                cell_height,
            } => {
                let lower = lower.sample(pos).floor() as i32;
                let upper = upper.sample(pos).floor() as i32;
                let mut y = upper;
                while y >= lower {
                    if density.sample(DensityPos::new(pos.x, y, pos.z)) > 0.0 {
                        return y as f32;
                    }
                    y -= *cell_height;
                }
                lower as f32
            }
            Self::FreshBlendAlpha => 1.0,
            Self::FreshZero | Self::EndOuterIslands => 0.0,
        }
    }
}

fn sample_spline(coordinate: f32, points: &[SplinePoint], pos: DensityPos) -> f32 {
    let Some(first) = points.first() else {
        return 0.0;
    };
    if coordinate <= first.location {
        return first.value.sample(pos) + first.derivative * (coordinate - first.location);
    }
    let last = points.last().unwrap_or(first);
    if coordinate >= last.location {
        return last.value.sample(pos) + last.derivative * (coordinate - last.location);
    }
    let upper = points
        .iter()
        .position(|point| coordinate < point.location)
        .unwrap_or(points.len() - 1);
    let left = &points[upper - 1];
    let right = &points[upper];
    let width = right.location - left.location;
    let alpha = (coordinate - left.location) / width;
    let left_value = left.value.sample(pos);
    let right_value = right.value.sample(pos);
    let linear = left_value + alpha * (right_value - left_value);
    let left_slope = left.derivative * width - (right_value - left_value);
    let right_slope = -right.derivative * width + (right_value - left_value);
    linear + alpha * (1.0 - alpha) * (left_slope * (1.0 - alpha) + right_slope * alpha)
}

struct Builder {
    seed: i64,
    legacy: bool,
    named: HashMap<String, Expr>,
    compiling: HashSet<String>,
    noises: HashMap<String, Arc<NoiseStack>>,
}

impl Builder {
    fn new(seed: i64, legacy: bool) -> Self {
        Self {
            seed,
            legacy,
            named: HashMap::new(),
            compiling: HashSet::new(),
            noises: HashMap::new(),
        }
    }

    fn named(&mut self, id: &str) -> Result<Expr, DensityError> {
        if let Some(node) = self.named.get(id) {
            return Ok(Arc::clone(node));
        }
        if !self.compiling.insert(id.to_owned()) {
            return Err(DensityError::new(format!(
                "cyclic density reference '{id}'"
            )));
        }
        let json = worldgen::density_function(id)
            .ok_or_else(|| DensityError::new(format!("unknown density function '{id}'")))?;
        let value: Value = serde_json::from_str(json)
            .map_err(|error| DensityError::new(format!("{id}: invalid JSON: {error}")))?;
        let node = self.expr(&value)?;
        self.compiling.remove(id);
        self.named.insert(id.to_owned(), Arc::clone(&node));
        Ok(node)
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::too_many_lines,
        reason = "one exhaustive decoder keeps every 26.3 tagged density form visibly covered"
    )]
    fn expr(&mut self, value: &Value) -> Result<Expr, DensityError> {
        if let Some(number) = value.as_f64() {
            return Ok(Arc::new(Node::Constant(number as f32)));
        }
        if let Some(id) = value.as_str() {
            return self.named(id);
        }
        let object = value.as_object().ok_or_else(|| {
            DensityError::new("density expression must be a number, id, or object")
        })?;
        // Recursive spline values use the spline payload codec directly: nested values have
        // `coordinate` and `points`, without repeating the outer density-function `type`.
        if !object.contains_key("type")
            && object.contains_key("coordinate")
            && object.contains_key("points")
        {
            return self.spline(object).map(Arc::new);
        }
        let kind = string_field(object, "type")?;
        let node = match kind {
            "minecraft:abs" => Node::Unary(Unary::Abs, self.input(object)?),
            "minecraft:cube" => Node::Unary(Unary::Cube, self.input(object)?),
            "minecraft:half_negative" => Node::Unary(Unary::HalfNegative, self.input(object)?),
            "minecraft:negate" => Node::Unary(Unary::Negate, self.input(object)?),
            "minecraft:quarter_negative" => {
                Node::Unary(Unary::QuarterNegative, self.input(object)?)
            }
            "minecraft:square" => Node::Unary(Unary::Square, self.input(object)?),
            "minecraft:squeeze" => Node::Unary(Unary::Squeeze, self.input(object)?),
            "minecraft:add" => self.binary(Binary::Add, object)?,
            "minecraft:div" => self.binary(Binary::Div, object)?,
            "minecraft:max" => self.binary(Binary::Max, object)?,
            "minecraft:min" => self.binary(Binary::Min, object)?,
            "minecraft:mul" => self.binary(Binary::Mul, object)?,
            "minecraft:sub" => self.binary(Binary::Sub, object)?,
            "minecraft:cache" | "minecraft:interpolated" | "minecraft:blend_density" => {
                return self.input(object);
            }
            "minecraft:clamp" => Node::Clamp {
                input: self.input(object)?,
                min: f32_field(object, "min")?,
                max: f32_field(object, "max")?,
            },
            "minecraft:gradient" => Node::Gradient {
                axis: axis_field(object, "axis")?,
                from_coordinate: i32_field(object, "from_coordinate")?,
                to_coordinate: i32_field(object, "to_coordinate")?,
                from_value: f32_field(object, "from_value")?,
                to_value: f32_field(object, "to_value")?,
            },
            "minecraft:noise" => Node::Noise {
                sampler: self.noise(string_field(object, "noise")?)?,
                xz_scale: f64_field(object, "xz_scale")?,
                y_scale: f64_field(object, "y_scale")?,
                shift_x: self.optional_expr(object, "shift_x")?,
                shift_z: self.optional_expr(object, "shift_z")?,
            },
            "minecraft:shift_a" | "minecraft:shift_b" => Node::Shift {
                sampler: self.noise(string_field(object, "noise")?)?,
                kind: if kind.ends_with("_a") {
                    ShiftKind::A
                } else {
                    ShiftKind::B
                },
            },
            "minecraft:old_blended_noise" => {
                let blended = BlendedNoise::new(
                    f64_field(object, "xz_scale")?,
                    f64_field(object, "y_scale")?,
                    f64_field(object, "xz_factor")?,
                    f64_field(object, "y_factor")?,
                    f64_field(object, "smear_scale_multiplier")?,
                );
                let mut random = if self.legacy {
                    Random::legacy(self.seed)
                } else {
                    let mut root = Random::xoroshiro(self.seed);
                    root.fork_positional().from_hash_of("minecraft:terrain")
                };
                Node::Blended(Arc::new(blended.compile(&mut random)))
            }
            "minecraft:range_choice" => Node::RangeChoice {
                input: self.field_expr(object, "input")?,
                min: f32_field(object, "min_inclusive")?,
                max: f32_field(object, "max_exclusive")?,
                inside: self.field_expr(object, "when_in_range")?,
                outside: self.field_expr(object, "when_out_of_range")?,
            },
            "minecraft:lerp" => Node::Lerp {
                alpha: self.field_expr(object, "alpha")?,
                first: self.field_expr(object, "first")?,
                second: self.field_expr(object, "second")?,
            },
            "minecraft:spline" => self.spline(object_field(object, "spline")?)?,
            "minecraft:slice" => Node::Slice {
                axis: axis_field(object, "axis")?,
                coordinate: i32_field(object, "coordinate")?,
                input: self.input(object)?,
            },
            "minecraft:distance_to_point" => {
                let point = array_field(object, "point")?;
                if point.len() != 3 {
                    return Err(DensityError::new(
                        "distance point must contain three coordinates",
                    ));
                }
                Node::Distance {
                    metric: match string_field(object, "metric")? {
                        "euclidean" => DistanceMetric::Euclidean,
                        "manhattan" => DistanceMetric::Manhattan,
                        "chebyshev" => DistanceMetric::Chebyshev,
                        metric => {
                            return Err(DensityError::new(format!(
                                "unknown distance metric '{metric}'"
                            )));
                        }
                    },
                    point: DensityPos::new(
                        value_i32(&point[0])?,
                        value_i32(&point[1])?,
                        value_i32(&point[2])?,
                    ),
                }
            }
            "minecraft:interval_select" => Node::IntervalSelect {
                input: self.field_expr(object, "input")?,
                thresholds: array_field(object, "thresholds")?
                    .iter()
                    .map(value_f32)
                    .collect::<Result<_, _>>()?,
                functions: array_field(object, "functions")?
                    .iter()
                    .map(|value| self.expr(value))
                    .collect::<Result<_, _>>()?,
            },
            "minecraft:find_top_surface" => Node::FindTopSurface {
                density: self.field_expr(object, "density")?,
                lower: self.field_expr(object, "lower_bound")?,
                upper: self.field_expr(object, "upper_bound")?,
                cell_height: i32_field(object, "cell_height")?,
            },
            "minecraft:blend_alpha" => Node::FreshBlendAlpha,
            "minecraft:blend_offset" | "minecraft:beardifier" => Node::FreshZero,
            "minecraft:end_outer_islands" => Node::EndOuterIslands,
            unknown => {
                return Err(DensityError::new(format!(
                    "unsupported density type '{unknown}'"
                )));
            }
        };
        Ok(Arc::new(node))
    }

    fn input(&mut self, object: &Map<String, Value>) -> Result<Expr, DensityError> {
        self.field_expr(object, "input")
    }

    fn binary(
        &mut self,
        operation: Binary,
        object: &Map<String, Value>,
    ) -> Result<Node, DensityError> {
        Ok(Node::Binary(
            operation,
            self.field_expr(object, "left")?,
            self.field_expr(object, "right")?,
        ))
    }

    fn field_expr(
        &mut self,
        object: &Map<String, Value>,
        name: &str,
    ) -> Result<Expr, DensityError> {
        let value = object
            .get(name)
            .ok_or_else(|| DensityError::new(format!("missing density field '{name}'")))?;
        self.expr(value)
    }

    fn optional_expr(
        &mut self,
        object: &Map<String, Value>,
        name: &str,
    ) -> Result<Expr, DensityError> {
        match object.get(name) {
            Some(value) => self.expr(value),
            None => Ok(Arc::new(Node::Constant(0.0))),
        }
    }

    fn spline(&mut self, object: &Map<String, Value>) -> Result<Node, DensityError> {
        let coordinate = self.field_expr(object, "coordinate")?;
        let mut points = Vec::new();
        for point in array_field(object, "points")? {
            let point = point
                .as_object()
                .ok_or_else(|| DensityError::new("spline point must be an object"))?;
            points.push(SplinePoint {
                location: f32_field(point, "location")?,
                derivative: f32_field(point, "derivative")?,
                value: self.field_expr(point, "value")?,
            });
        }
        if points.is_empty() {
            return Err(DensityError::new("spline must contain at least one point"));
        }
        Ok(Node::Spline { coordinate, points })
    }

    fn noise(&mut self, id: &str) -> Result<Arc<NoiseStack>, DensityError> {
        if let Some(noise) = self.noises.get(id) {
            return Ok(Arc::clone(noise));
        }
        let json = worldgen::noise(id)
            .ok_or_else(|| DensityError::new(format!("unknown noise '{id}'")))?;
        let value: Value = serde_json::from_str(json)
            .map_err(|error| DensityError::new(format!("{id}: invalid noise JSON: {error}")))?;
        let object = value
            .as_object()
            .ok_or_else(|| DensityError::new(format!("{id}: noise must be an object")))?;
        let base_amplitude = optional_f64(object, "base_amplitude", 1.0)?;
        let base_octave = i32_field(object, "base_octave")?;
        let octave_count = optional_i32(object, "octave_count", 1)?;
        let normalize = optional_bool(object, "normalize", true)?;
        let modifiers = match object.get("amplitude_modifiers") {
            Some(value) => value
                .as_array()
                .ok_or_else(|| {
                    DensityError::new(format!("{id}: amplitude_modifiers must be an array"))
                })?
                .iter()
                .map(value_f64)
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        if !modifiers.is_empty() && modifiers.len() != usize::try_from(octave_count).unwrap_or(0) {
            return Err(DensityError::new(format!(
                "{id}: amplitude modifier count does not equal octave_count"
            )));
        }
        let parameters = NormalNoise::new(
            base_amplitude,
            base_octave,
            octave_count,
            normalize,
            &modifiers,
        );
        let mut root = if self.legacy {
            Random::legacy(self.seed)
        } else {
            Random::xoroshiro(self.seed)
        };
        let factory = root.fork_positional();
        let mut random = factory.from_hash_of(id);
        let noise = Arc::new(parameters.create(&mut random));
        self.noises.insert(id.to_owned(), Arc::clone(&noise));
        Ok(noise)
    }
}

fn axis_field(object: &Map<String, Value>, name: &str) -> Result<Axis, DensityError> {
    match string_field(object, name)? {
        "x" => Ok(Axis::X),
        "y" => Ok(Axis::Y),
        "z" => Ok(Axis::Z),
        axis => Err(DensityError::new(format!("unknown axis '{axis}'"))),
    }
}

fn object_field<'a>(
    object: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a Map<String, Value>, DensityError> {
    object
        .get(name)
        .and_then(Value::as_object)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be an object")))
}

fn array_field<'a>(
    object: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a Vec<Value>, DensityError> {
    object
        .get(name)
        .and_then(Value::as_array)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be an array")))
}

fn string_field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, DensityError> {
    object
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be a string")))
}

fn bool_field(object: &Map<String, Value>, name: &str) -> Result<bool, DensityError> {
    object
        .get(name)
        .and_then(Value::as_bool)
        .ok_or_else(|| DensityError::new(format!("field '{name}' must be a boolean")))
}

fn optional_bool(
    object: &Map<String, Value>,
    name: &str,
    default: bool,
) -> Result<bool, DensityError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_bool()
            .ok_or_else(|| DensityError::new(format!("field '{name}' must be a boolean")))
    })
}

fn i32_field(object: &Map<String, Value>, name: &str) -> Result<i32, DensityError> {
    object
        .get(name)
        .ok_or_else(|| DensityError::new(format!("missing integer field '{name}'")))
        .and_then(value_i32)
}

fn optional_i32(
    object: &Map<String, Value>,
    name: &str,
    default: i32,
) -> Result<i32, DensityError> {
    object.get(name).map_or(Ok(default), value_i32)
}

fn f32_field(object: &Map<String, Value>, name: &str) -> Result<f32, DensityError> {
    object
        .get(name)
        .ok_or_else(|| DensityError::new(format!("missing number field '{name}'")))
        .and_then(value_f32)
}

fn f64_field(object: &Map<String, Value>, name: &str) -> Result<f64, DensityError> {
    object
        .get(name)
        .ok_or_else(|| DensityError::new(format!("missing number field '{name}'")))
        .and_then(value_f64)
}

fn optional_f64(
    object: &Map<String, Value>,
    name: &str,
    default: f64,
) -> Result<f64, DensityError> {
    object.get(name).map_or(Ok(default), value_f64)
}

fn value_i32(value: &Value) -> Result<i32, DensityError> {
    value
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| DensityError::new("expected a 32-bit integer"))
}

fn value_f32(value: &Value) -> Result<f32, DensityError> {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "26.3 density codecs decode JSON doubles then narrow sampler values to float"
    )]
    fn narrow(value: f64) -> f32 {
        value as f32
    }
    value
        .as_f64()
        .map(narrow)
        .ok_or_else(|| DensityError::new("expected a number"))
}

fn value_f64(value: &Value) -> Result<f64, DensityError> {
    value
        .as_f64()
        .ok_or_else(|| DensityError::new("expected a number"))
}
