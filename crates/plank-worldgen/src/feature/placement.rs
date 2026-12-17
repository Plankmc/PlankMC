//! Typed placed-feature modifiers.

use serde_json::{Map, Value};

use super::predicate::BlockPredicate;
use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;

use super::provider::{HeightProvider, IntProvider, ProviderError, provider_error};
use crate::random::Random;

/// A fixed block position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// X coordinate.
    pub x: i32,
    /// Y coordinate.
    pub y: i32,
    /// Z coordinate.
    pub z: i32,
}

/// A compiled placement modifier.
#[derive(Debug, Clone, PartialEq)]
#[allow(missing_docs)]
pub enum PlacementModifier {
    /// Keep only origins whose biome registered the placed feature.
    Biome,
    /// Repeat by a sampled count.
    Count(IntProvider),
    /// Repeat on each matching surface layer.
    CountOnEveryLayer(i32),
    /// Randomize X/Z within a chunk.
    InSquare,
    /// Move to a heightmap.
    Heightmap(String),
    /// Sample a height provider.
    HeightRange(HeightProvider),
    /// Offset each coordinate by an integer provider.
    Offset {
        x: IntProvider,
        y: IntProvider,
        z: IntProvider,
    },
    /// Keep one in `chance` candidates.
    RarityFilter(i32),
    /// Keep a floating-point random chance.
    RandomChance(f32),
    /// Filter with a block predicate.
    BlockPredicateFilter(BlockPredicate),
    /// Scan in one direction until a target predicate matches.
    EnvironmentScan {
        direction: String,
        max_steps: i32,
        allowed: BlockPredicate,
        target: BlockPredicate,
    },
    /// Fixed absolute positions.
    FixedPlacement(Vec<Position>),
    /// Noise-selected count.
    NoiseBasedCount {
        ratio: i32,
        factor: f64,
        offset: f64,
    },
    /// Threshold-selected count.
    NoiseThresholdCount { level: f64, below: i32, above: i32 },
    /// Compare origin Y with a surface heightmap.
    SurfaceRelativeThreshold {
        heightmap: String,
        min: i32,
        max: i32,
    },
    /// Reject columns whose surface water depth exceeds this value.
    SurfaceWaterDepth(i32),
    /// Inline cuboid spread used by composite features.
    Cuboid {
        xz_size: IntProvider,
        y_size: IntProvider,
        include_edges: bool,
        include_interior: bool,
    },
    /// Inline uniform choice between placement branches.
    RandomlySelected(Vec<PlacementModifier>),
}

impl PlacementModifier {
    /// Decodes one placement modifier.
    pub fn decode(value: &Value) -> Result<Self, ProviderError> {
        let object = object(value)?;
        match string(object, "type")? {
            "minecraft:biome" => Ok(Self::Biome),
            "minecraft:count" => Ok(Self::Count(IntProvider::decode(field(object, "count")?)?)),
            "minecraft:count_on_every_layer" => {
                Ok(Self::CountOnEveryLayer(integer(object, "count")?))
            }
            "minecraft:in_square" => Ok(Self::InSquare),
            "minecraft:heightmap" => Ok(Self::Heightmap(string(object, "heightmap")?.to_owned())),
            "minecraft:height_range" => Ok(Self::HeightRange(HeightProvider::decode(field(
                object, "height",
            )?)?)),
            "minecraft:offset" => Ok(Self::Offset {
                x: IntProvider::decode(field(object, "x")?)?,
                y: IntProvider::decode(field(object, "y")?)?,
                z: IntProvider::decode(field(object, "z")?)?,
            }),
            "minecraft:rarity_filter" => Ok(Self::RarityFilter(integer(object, "chance")?)),
            "minecraft:random_chance" => Ok(Self::RandomChance(float(object, "chance")?)),
            "minecraft:block_predicate_filter" => Ok(Self::BlockPredicateFilter(
                BlockPredicate::decode(field(object, "predicate")?)?,
            )),
            "minecraft:environment_scan" => Ok(Self::EnvironmentScan {
                direction: string(object, "direction_of_search")?.to_owned(),
                max_steps: integer(object, "max_steps")?,
                allowed: object
                    .get("allowed_search_condition")
                    .map_or(Ok(BlockPredicate::True), BlockPredicate::decode)?,
                target: BlockPredicate::decode(field(object, "target_condition")?)?,
            }),
            "minecraft:fixed_placement" => Ok(Self::FixedPlacement(
                array(object, "positions")?
                    .iter()
                    .map(position)
                    .collect::<Result<_, _>>()?,
            )),
            "minecraft:noise_based_count" => Ok(Self::NoiseBasedCount {
                ratio: integer(object, "noise_to_count_ratio")?,
                factor: number(object, "noise_factor")?,
                offset: optional_number(object, "noise_offset", 0.0)?,
            }),
            "minecraft:noise_threshold_count" => Ok(Self::NoiseThresholdCount {
                level: number(object, "noise_level")?,
                below: integer(object, "below_noise")?,
                above: integer(object, "above_noise")?,
            }),
            "minecraft:surface_relative_threshold_filter" => Ok(Self::SurfaceRelativeThreshold {
                heightmap: string(object, "heightmap")?.to_owned(),
                min: optional_integer(object, "min_inclusive", i32::MIN)?,
                max: optional_integer(object, "max_inclusive", i32::MAX)?,
            }),
            "minecraft:surface_water_depth_filter" => {
                Ok(Self::SurfaceWaterDepth(integer(object, "max_water_depth")?))
            }
            "minecraft:cuboid" => Ok(Self::Cuboid {
                xz_size: IntProvider::decode(field(object, "xz_size")?)?,
                y_size: IntProvider::decode(field(object, "y_size")?)?,
                include_edges: boolean(object, "include_edges")?,
                include_interior: boolean(object, "include_interior")?,
            }),
            "minecraft:randomly_selected" => Ok(Self::RandomlySelected(
                array(object, "placements")?
                    .iter()
                    .map(Self::decode)
                    .collect::<Result<_, _>>()?,
            )),
            kind => Err(provider_error(format!(
                "unsupported placement modifier '{kind}'"
            ))),
        }
    }

    /// Registry identifier of this modifier.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Biome => "minecraft:biome",
            Self::Count(_) => "minecraft:count",
            Self::CountOnEveryLayer(_) => "minecraft:count_on_every_layer",
            Self::InSquare => "minecraft:in_square",
            Self::Heightmap(_) => "minecraft:heightmap",
            Self::HeightRange(_) => "minecraft:height_range",
            Self::Offset { .. } => "minecraft:offset",
            Self::RarityFilter(_) => "minecraft:rarity_filter",
            Self::RandomChance(_) => "minecraft:random_chance",
            Self::BlockPredicateFilter(_) => "minecraft:block_predicate_filter",
            Self::EnvironmentScan { .. } => "minecraft:environment_scan",
            Self::FixedPlacement(_) => "minecraft:fixed_placement",
            Self::NoiseBasedCount { .. } => "minecraft:noise_based_count",
            Self::NoiseThresholdCount { .. } => "minecraft:noise_threshold_count",
            Self::SurfaceRelativeThreshold { .. } => "minecraft:surface_relative_threshold_filter",
            Self::SurfaceWaterDepth(_) => "minecraft:surface_water_depth_filter",
            Self::Cuboid { .. } => "minecraft:cuboid",
            Self::RandomlySelected(_) => "minecraft:randomly_selected",
        }
    }
}

/// The blocks of a `minecraft:cuboid` modifier. 26.3 runs `0..=size` (the far face is
/// `size`), 26.4 runs `0..size` (the far face is `size - 1`).
#[allow(clippy::too_many_arguments, reason = "the modifier's parameters")]
fn cuboid_positions(
    origin: BlockPos,
    width: i32,
    height: i32,
    length: i32,
    edges: bool,
    include_interior: bool,
    v26_4: bool,
) -> Vec<BlockPos> {
    let (height_range, width_range, length_range, height, width, length) = if v26_4 {
        (
            0..height,
            0..width,
            0..length,
            height - 1,
            width - 1,
            length - 1,
        )
    } else {
        // 0..=size as an exclusive range.
        (
            0..height + 1,
            0..width + 1,
            0..length + 1,
            height,
            width,
            length,
        )
    };
    let mut output = Vec::new();
    for x in width_range {
        for y in height_range.clone() {
            for z in length_range.clone() {
                let x_edge = x == 0 || x == width;
                let y_edge = y == 0 || y == height;
                let z_edge = z == 0 || z == length;
                if (edges || !y_edge || (!x_edge && !z_edge))
                    && (edges || !x_edge || !z_edge)
                    && (include_interior || x_edge || y_edge || z_edge)
                {
                    output.push(BlockPos::new(origin.x + x, origin.y + y, origin.z + z));
                }
            }
        }
    }
    output
}

fn position(value: &Value) -> Result<Position, ProviderError> {
    let values = value
        .as_array()
        .filter(|values| values.len() == 3)
        .ok_or_else(|| provider_error("fixed position must be a coordinate triple"))?;
    Ok(Position {
        x: value_i32(&values[0])?,
        y: value_i32(&values[1])?,
        z: value_i32(&values[2])?,
    })
}

fn object(value: &Value) -> Result<&Map<String, Value>, ProviderError> {
    value
        .as_object()
        .ok_or_else(|| provider_error("expected placement object"))
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, ProviderError> {
    object
        .get(name)
        .ok_or_else(|| provider_error(format!("missing placement field '{name}'")))
}

fn array<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a [Value], ProviderError> {
    field(object, name)?
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be an array")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, ProviderError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be a string")))
}

fn value_i32(value: &Value) -> Result<i32, ProviderError> {
    value
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| provider_error("expected 32-bit integer"))
}

fn integer(object: &Map<String, Value>, name: &str) -> Result<i32, ProviderError> {
    value_i32(field(object, name)?)
}

fn optional_integer(
    object: &Map<String, Value>,
    name: &str,
    default: i32,
) -> Result<i32, ProviderError> {
    object.get(name).map_or(Ok(default), value_i32)
}

fn number(object: &Map<String, Value>, name: &str) -> Result<f64, ProviderError> {
    field(object, name)?
        .as_f64()
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be a number")))
}

fn optional_number(
    object: &Map<String, Value>,
    name: &str,
    default: f64,
) -> Result<f64, ProviderError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_f64()
            .ok_or_else(|| provider_error(format!("placement field '{name}' must be a number")))
    })
}

fn boolean(object: &Map<String, Value>, name: &str) -> Result<bool, ProviderError> {
    field(object, name)?
        .as_bool()
        .ok_or_else(|| provider_error(format!("placement field '{name}' must be a boolean")))
}

#[allow(clippy::cast_possible_truncation)]
fn float(object: &Map<String, Value>, name: &str) -> Result<f32, ProviderError> {
    number(object, name).map(|value| value as f32)
}

/// What a placement modifier sees (`PlacementContext`): the level, and for the top-level
/// placed feature of a biome's decoration list, the biome check.
pub struct PlacementContext<'c, 'a> {
    /// The level.
    pub level: &'c mut super::level::FeatureLevel<'a>,
    /// For a biome-checked placement, whether a biome lists the placed feature.
    pub biome_check: Option<&'c dyn Fn(u32) -> bool>,
    /// The generator's sea level, bottom and depth.
    pub heights: super::provider::HeightContext,
}

fn heightmap_kind(name: &str) -> plank_world::HeightmapKind {
    plank_world::HeightmapKind::from_nbt_name(name)
        .unwrap_or(plank_world::HeightmapKind::MotionBlocking)
}

/// Air, water or lava (`CountOnEveryLayerPlacement.isEmpty`).
fn is_layer_empty(state: u16) -> bool {
    if plank_data::blocks::is_air(state) {
        return true;
    }
    matches!(
        plank_data::blocks::block_of_state(state).map(|block| block.name),
        Some("minecraft:water" | "minecraft:lava")
    )
}

fn find_on_ground_y(
    level: &super::level::FeatureLevel<'_>,
    x: i32,
    start_y: i32,
    z: i32,
    layer: i32,
) -> Option<i32> {
    let mut current_layer = 0;
    let mut current = level.block(BlockPos::new(x, start_y, z));
    let mut y = start_y;
    while y > level.min_y() {
        let below = level.block(BlockPos::new(x, y - 1, z));
        if !is_layer_empty(below)
            && is_layer_empty(current)
            && plank_data::blocks::block_of_state(below).map(|block| block.name)
                != Some("minecraft:bedrock")
        {
            if current_layer == layer {
                return Some(y);
            }
            current_layer += 1;
        }
        current = below;
        y -= 1;
    }
    None
}

fn scan_step(direction: &str) -> (i32, i32, i32) {
    match direction {
        "down" => (0, -1, 0),
        "up" => (0, 1, 0),
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        _ => (1, 0, 0),
    }
}

/// `Biome.BIOME_INFO_NOISE.getValue(x, z, false)`.
fn biome_info_noise(x: f64, z: f64) -> f64 {
    f64::from(plank_game::environment::noise::biome_info_noise().get(x, z))
}

impl PlacementModifier {
    /// `modify(context, random, origin, output)`: appends the positions this modifier makes
    /// from `origin`, drawing from `random` in vanilla's order.
    #[allow(clippy::too_many_lines)]
    pub fn modify(
        &self,
        context: &mut PlacementContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
        output: &mut Vec<BlockPos>,
    ) {
        match self {
            Self::Biome => {
                let biome = context.level.biome(origin);
                if context.biome_check.is_some_and(|check| check(biome)) {
                    output.push(origin);
                }
            }
            Self::Count(count) => {
                let count = count.sample(random);
                for _ in 0..count {
                    output.push(origin);
                }
            }
            Self::NoiseBasedCount {
                ratio,
                factor,
                offset,
            } => {
                let noise =
                    biome_info_noise(f64::from(origin.x) / factor, f64::from(origin.z) / factor);
                #[allow(clippy::cast_possible_truncation)]
                let count = ((noise + offset) * f64::from(*ratio)).ceil() as i32;
                for _ in 0..count {
                    output.push(origin);
                }
            }
            Self::NoiseThresholdCount {
                level,
                below,
                above,
            } => {
                let noise =
                    biome_info_noise(f64::from(origin.x) / 200.0, f64::from(origin.z) / 200.0);
                let count = if noise < *level { *below } else { *above };
                for _ in 0..count {
                    output.push(origin);
                }
            }
            Self::CountOnEveryLayer(count) => {
                let mut layer = 0;
                loop {
                    let mut found = false;
                    for _ in 0..*count {
                        let x = random.next_int_bounded(16) + origin.x;
                        let z = random.next_int_bounded(16) + origin.z;
                        let start = context.level.height_at(
                            plank_world::HeightmapKind::MotionBlocking,
                            x,
                            z,
                        );
                        if let Some(y) = find_on_ground_y(context.level, x, start, z, layer) {
                            output.push(BlockPos::new(x, y, z));
                            found = true;
                        }
                    }
                    layer += 1;
                    if !found {
                        break;
                    }
                }
            }
            Self::InSquare => {
                let x = random.next_int_bounded(16) + origin.x;
                let z = random.next_int_bounded(16) + origin.z;
                output.push(BlockPos::new(x, origin.y, z));
            }
            Self::Heightmap(name) => {
                let height = context
                    .level
                    .height_at(heightmap_kind(name), origin.x, origin.z);
                if height > context.level.min_y() {
                    output.push(BlockPos::new(origin.x, height, origin.z));
                }
            }
            Self::HeightRange(height) => {
                let y = height.sample(random, context.heights);
                output.push(BlockPos::new(origin.x, y, origin.z));
            }
            Self::Offset { x, y, z } => {
                let dx = x.sample(random);
                let dy = y.sample(random);
                let dz = z.sample(random);
                output.push(BlockPos::new(origin.x + dx, origin.y + dy, origin.z + dz));
            }
            Self::RarityFilter(chance) => {
                #[allow(clippy::cast_precision_loss)]
                let threshold = 1.0f32 / *chance as f32;
                if random.next_float() < threshold {
                    output.push(origin);
                }
            }
            Self::RandomChance(chance) => {
                if random.next_float() < *chance {
                    output.push(origin);
                }
            }
            Self::BlockPredicateFilter(predicate) => {
                if predicate.test(context.level, origin) {
                    output.push(origin);
                }
            }
            Self::EnvironmentScan {
                direction,
                max_steps,
                allowed,
                target,
            } => {
                let (dx, dy, dz) = scan_step(direction);
                let mut pos = origin;
                if !allowed.test(context.level, pos) {
                    return;
                }
                for _ in 0..*max_steps {
                    if target.test(context.level, pos) {
                        output.push(pos);
                        return;
                    }
                    pos = BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz);
                    if context.level.is_outside_build_height(pos.y) {
                        return;
                    }
                    if !allowed.test(context.level, pos) {
                        break;
                    }
                }
                if target.test(context.level, pos) {
                    output.push(pos);
                }
            }
            Self::FixedPlacement(positions) => {
                let (chunk_x, chunk_z) = (origin.x >> 4, origin.z >> 4);
                for position in positions {
                    if position.x >> 4 == chunk_x && position.z >> 4 == chunk_z {
                        output.push(BlockPos::new(position.x, position.y, position.z));
                    }
                }
            }
            Self::SurfaceRelativeThreshold {
                heightmap,
                min,
                max,
            } => {
                let surface = i64::from(context.level.height_at(
                    heightmap_kind(heightmap),
                    origin.x,
                    origin.z,
                ));
                let low = surface + i64::from(*min);
                let high = surface + i64::from(*max);
                let y = i64::from(origin.y);
                if low <= y && y <= high {
                    output.push(origin);
                }
            }
            Self::SurfaceWaterDepth(max_depth) => {
                let floor = context.level.height_at(
                    plank_world::HeightmapKind::OceanFloor,
                    origin.x,
                    origin.z,
                );
                let surface = context.level.height_at(
                    plank_world::HeightmapKind::WorldSurface,
                    origin.x,
                    origin.z,
                );
                if surface - floor <= *max_depth {
                    output.push(origin);
                }
            }
            Self::Cuboid {
                xz_size,
                y_size,
                include_edges,
                include_interior,
            } => {
                let height = y_size.sample(random);
                let width = xz_size.sample(random);
                let length = xz_size.sample(random);
                let v26_4 =
                    plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
                output.extend(cuboid_positions(
                    origin,
                    width,
                    height,
                    length,
                    *include_edges,
                    *include_interior,
                    v26_4,
                ));
            }
            Self::RandomlySelected(placements) => {
                let len = i32::try_from(placements.len()).unwrap_or(1);
                let index = usize::try_from(random.next_int_bounded(len)).unwrap_or(0);
                placements[index].modify(context, random, origin, output);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuboid_far_face_follows_the_version() {
        let origin = BlockPos::new(0, 0, 0);
        let old = cuboid_positions(origin, 2, 1, 2, true, true, false);
        assert_eq!(old.len(), 18, "26.3 runs 0..=size");
        assert!(old.contains(&BlockPos::new(2, 0, 0)));
        assert!(old.contains(&BlockPos::new(0, 1, 0)));
        let new = cuboid_positions(origin, 2, 1, 2, true, true, true);
        assert_eq!(new.len(), 4, "26.4 runs 0..size");
        assert!(!new.contains(&BlockPos::new(2, 0, 0)));
        assert!(!new.contains(&BlockPos::new(0, 1, 0)));
        assert!(new.contains(&BlockPos::new(1, 0, 1)));
    }
}
