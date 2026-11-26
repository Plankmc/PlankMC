//! Underground configured-feature payloads and placement algorithms.

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_world::HeightmapKind;

use super::predicate::BlockPredicate;
use super::provider::{BlockStateProvider, IntProvider};
use super::{FeatureError, invalid};
use crate::random::Random;
use crate::region::{GenerationRegion, RegionError};

/// A compiled ore or scattered-ore payload.
#[derive(Debug, Clone)]
pub struct OreConfig {
    /// Replacement rules in source order.
    targets: Vec<OreTarget>,
    /// Vanilla vein size.
    size: i32,
    /// Chance that exposure to air rejects a matching block.
    discard_chance_on_air_exposure: f32,
}

/// A compiled disk payload.
#[derive(Debug, Clone)]
pub struct DiskConfig {
    state_provider: BlockStateProvider,
    target: BlockPredicate,
    radius: IntProvider,
    half_height: i32,
}

#[derive(Debug, Clone)]
struct OreTarget {
    target: RuleTest,
    state: u16,
}

#[derive(Debug, Clone)]
enum RuleTest {
    Block(u16),
    Tag(String),
    Height { min: i32, max: i32 },
    Any(Vec<Self>),
    All(Vec<Self>),
    Not(Box<Self>),
}

impl OreConfig {
    #[allow(clippy::cast_possible_truncation)]
    pub(super) fn decode(value: &Value) -> Result<Self, FeatureError> {
        let object = value
            .as_object()
            .ok_or_else(|| invalid("ore feature must be an object"))?;
        let targets = object
            .get("targets")
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("ore targets must be an array"))?
            .iter()
            .map(|target| {
                let target = target
                    .as_object()
                    .ok_or_else(|| invalid("ore target must be an object"))?;
                Ok(OreTarget {
                    target: RuleTest::decode(
                        target
                            .get("target")
                            .ok_or_else(|| invalid("ore target is missing target"))?,
                    )?,
                    state: super::provider::block_state(
                        target
                            .get("state")
                            .ok_or_else(|| invalid("ore target is missing state"))?,
                    )
                    .ok_or_else(|| invalid("invalid ore target state"))?,
                })
            })
            .collect::<Result<Vec<_>, FeatureError>>()?;
        let size = object
            .get("size")
            .and_then(Value::as_i64)
            .and_then(|size| i32::try_from(size).ok())
            .ok_or_else(|| invalid("invalid ore size"))?;
        let discard_chance_on_air_exposure = object
            .get("discard_chance_on_air_exposure")
            .and_then(Value::as_f64)
            .map(|chance| chance as f32)
            .ok_or_else(|| invalid("invalid ore discard chance"))?;
        Ok(Self {
            targets,
            size,
            discard_chance_on_air_exposure,
        })
    }
}

impl DiskConfig {
    pub(super) fn decode(value: &Value) -> Result<Self, FeatureError> {
        let object = value
            .as_object()
            .ok_or_else(|| invalid("disk feature must be an object"))?;
        Ok(Self {
            state_provider: BlockStateProvider::decode(
                object
                    .get("state_provider")
                    .ok_or_else(|| invalid("disk is missing state_provider"))?,
            )
            .map_err(|error| invalid(error.to_string()))?,
            target: BlockPredicate::decode(
                object
                    .get("target")
                    .ok_or_else(|| invalid("disk is missing target"))?,
            )
            .map_err(|error| invalid(error.to_string()))?,
            radius: IntProvider::decode(
                object
                    .get("radius")
                    .ok_or_else(|| invalid("disk is missing radius"))?,
            )
            .map_err(|error| invalid(error.to_string()))?,
            half_height: integer(object, "half_height")?,
        })
    }
}

impl RuleTest {
    fn decode(value: &Value) -> Result<Self, FeatureError> {
        let object = value
            .as_object()
            .ok_or_else(|| invalid("ore rule test must be an object"))?;
        let kind = object
            .get("predicate_type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("ore rule test is missing predicate_type"))?;
        match kind {
            "minecraft:block_match" => Ok(Self::Block(
                super::provider::block_state(
                    object
                        .get("block")
                        .ok_or_else(|| invalid("block_match is missing block"))?,
                )
                .ok_or_else(|| invalid("invalid block_match block"))?,
            )),
            "minecraft:tag_match" => Ok(Self::Tag(
                object
                    .get("tag")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("tag_match is missing tag"))?
                    .to_owned(),
            )),
            "minecraft:height_match" => Ok(Self::Height {
                min: integer(object, "min_inclusive")?,
                max: integer(object, "max_inclusive")?,
            }),
            "minecraft:any_of" => Ok(Self::Any(rules(object)?)),
            "minecraft:all_of" => Ok(Self::All(rules(object)?)),
            "minecraft:not" => Ok(Self::Not(Box::new(Self::decode(
                object
                    .get("rule")
                    .ok_or_else(|| invalid("not rule is missing rule"))?,
            )?))),
            _ => Err(invalid(format!("unsupported ore rule test '{kind}'"))),
        }
    }

    fn matches(&self, state: u16, y: i32) -> bool {
        match self {
            Self::Block(target) => {
                plank_data::blocks::block_index(state) == plank_data::blocks::block_index(*target)
            }
            Self::Tag(tag) => plank_data::blocks::block_index(state).is_some_and(|block| {
                plank_data::tags::registry_tag("minecraft:block", tag)
                    .is_some_and(|tag| tag.contains(u32::try_from(block).unwrap_or(u32::MAX)))
            }),
            Self::Height { min, max } => (*min..=*max).contains(&y),
            Self::Any(rules) => rules.iter().any(|rule| rule.matches(state, y)),
            Self::All(rules) => rules.iter().all(|rule| rule.matches(state, y)),
            Self::Not(rule) => !rule.matches(state, y),
        }
    }
}

fn integer(object: &serde_json::Map<String, Value>, name: &str) -> Result<i32, FeatureError> {
    object
        .get(name)
        .and_then(Value::as_i64)
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| invalid(format!("invalid ore rule field '{name}'")))
}

fn rules(object: &serde_json::Map<String, Value>) -> Result<Vec<RuleTest>, FeatureError> {
    object
        .get("rules")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("compound ore rule is missing rules"))?
        .iter()
        .map(RuleTest::decode)
        .collect()
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::manual_midpoint
)]
pub(super) fn place_ore(
    config: &OreConfig,
    region: &mut GenerationRegion,
    random: &mut Random,
    origin: (i32, i32, i32),
) -> Result<bool, RegionError> {
    let direction = random.next_float() * std::f32::consts::PI;
    let spread_xz = config.size as f32 / 8.0;
    let max_radius = ((config.size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
    let direction = f64::from(direction);
    let spread_xz_f64 = f64::from(spread_xz);
    let x0 = f64::from(origin.0) + direction.sin() * spread_xz_f64;
    let x1 = f64::from(origin.0) - direction.sin() * spread_xz_f64;
    let z0 = f64::from(origin.2) + direction.cos() * spread_xz_f64;
    let z1 = f64::from(origin.2) - direction.cos() * spread_xz_f64;
    let y0 = f64::from(origin.1 + random.next_int_bounded(3) - 2);
    let y1 = f64::from(origin.1 + random.next_int_bounded(3) - 2);
    let x_start = origin.0 - spread_xz.ceil() as i32 - max_radius;
    let y_start = origin.1 - 2 - max_radius;
    let z_start = origin.2 - spread_xz.ceil() as i32 - max_radius;
    let size_xz = 2 * (spread_xz.ceil() as i32 + max_radius);
    let size_y = 2 * (2 + max_radius);
    for x in x_start..=x_start + size_xz {
        for z in z_start..=z_start + size_xz {
            if y_start <= region.height(HeightmapKind::OceanFloorWg, x, z)? {
                return do_place_ore(
                    config, region, random, x0, x1, z0, z1, y0, y1, x_start, y_start, z_start,
                    size_xz, size_y,
                );
            }
        }
    }
    Ok(false)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::manual_midpoint,
    clippy::too_many_arguments
)]
fn do_place_ore(
    config: &OreConfig,
    region: &mut GenerationRegion,
    random: &mut Random,
    x0: f64,
    x1: f64,
    z0: f64,
    z1: f64,
    y0: f64,
    y1: f64,
    x_start: i32,
    y_start: i32,
    z_start: i32,
    size_xz: i32,
    size_y: i32,
) -> Result<bool, RegionError> {
    let mut placed = 0;
    let tested_len = usize::try_from(size_xz * size_y * size_xz).unwrap_or_default();
    let mut tested = vec![false; tested_len];
    let mut data = vec![0.0; usize::try_from(config.size * 4).unwrap_or_default()];
    for index in 0..config.size {
        let step = index as f32 / config.size as f32;
        let offset = usize::try_from(index * 4).unwrap_or_default();
        data[offset] = lerp(f64::from(step), x0, x1);
        data[offset + 1] = lerp(f64::from(step), y0, y1);
        data[offset + 2] = lerp(f64::from(step), z0, z1);
        let scale = random.next_double() * f64::from(config.size) / 16.0;
        data[offset + 3] =
            (f64::from(mth_sin(std::f32::consts::PI * step) + 1.0) * scale + 1.0) / 2.0;
    }
    for first in 0..config.size - 1 {
        let first_offset = usize::try_from(first * 4).unwrap_or_default();
        if data[first_offset + 3] <= 0.0 {
            continue;
        }
        for second in first + 1..config.size {
            let second_offset = usize::try_from(second * 4).unwrap_or_default();
            if data[second_offset + 3] <= 0.0 {
                continue;
            }
            let dx = data[first_offset] - data[second_offset];
            let dy = data[first_offset + 1] - data[second_offset + 1];
            let dz = data[first_offset + 2] - data[second_offset + 2];
            let dr = data[first_offset + 3] - data[second_offset + 3];
            if dr * dr > dx * dx + dy * dy + dz * dz {
                if dr > 0.0 {
                    data[second_offset + 3] = -1.0;
                } else {
                    data[first_offset + 3] = -1.0;
                }
            }
        }
    }
    for index in 0..config.size {
        let offset = usize::try_from(index * 4).unwrap_or_default();
        let radius = data[offset + 3];
        if radius < 0.0 {
            continue;
        }
        let center_x = data[offset];
        let center_y = data[offset + 1];
        let center_z = data[offset + 2];
        let x_min = (center_x - radius).floor() as i32;
        let x_min = x_min.max(x_start);
        let y_min = (center_y - radius).floor() as i32;
        let y_min = y_min.max(y_start);
        let z_min = (center_z - radius).floor() as i32;
        let z_min = z_min.max(z_start);
        let x_max = ((center_x + radius).floor() as i32).max(x_min);
        let y_max = ((center_y + radius).floor() as i32).max(y_min);
        let z_max = ((center_z + radius).floor() as i32).max(z_min);
        for x in x_min..=x_max {
            let normalized_x = (f64::from(x) + 0.5 - center_x) / radius;
            if normalized_x * normalized_x >= 1.0 {
                continue;
            }
            for y in y_min..=y_max {
                let normalized_y = (f64::from(y) + 0.5 - center_y) / radius;
                if normalized_x * normalized_x + normalized_y * normalized_y >= 1.0 {
                    continue;
                }
                for z in z_min..=z_max {
                    let normalized_z = (f64::from(z) + 0.5 - center_z) / radius;
                    if normalized_x * normalized_x
                        + normalized_y * normalized_y
                        + normalized_z * normalized_z
                        >= 1.0
                    {
                        continue;
                    }
                    let bit =
                        x - x_start + (y - y_start) * size_xz + (z - z_start) * size_xz * size_y;
                    let bit = usize::try_from(bit).unwrap_or_default();
                    if tested.get(bit).copied().unwrap_or(true) {
                        continue;
                    }
                    tested[bit] = true;
                    let state = region.block(x, y, z)?;
                    if let Some(replacement) =
                        replacement(config, region, random, state, (x, y, z))?
                    {
                        region.set_block(x, y, z, replacement)?;
                        placed += 1;
                    }
                }
            }
        }
    }
    Ok(placed > 0)
}

pub(super) fn place_scattered_ore(
    config: &OreConfig,
    region: &mut GenerationRegion,
    random: &mut Random,
    origin: (i32, i32, i32),
) -> Result<bool, RegionError> {
    let tries = random.next_int_bounded(config.size + 1);
    for index in 0..tries {
        let distance = index.min(7);
        let x = origin.0 + random_axis_offset(random, distance);
        let y = origin.1 + random_axis_offset(random, distance);
        let z = origin.2 + random_axis_offset(random, distance);
        let state = region.block(x, y, z)?;
        if let Some(replacement) = replacement(config, region, random, state, (x, y, z))? {
            region.set_block(x, y, z, replacement)?;
        }
    }
    Ok(true)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn random_axis_offset(random: &mut Random, distance: i32) -> i32 {
    ((random.next_float() - random.next_float()) * distance as f32).round() as i32
}

fn replacement(
    config: &OreConfig,
    region: &GenerationRegion,
    random: &mut Random,
    state: u16,
    pos: (i32, i32, i32),
) -> Result<Option<u16>, RegionError> {
    for target in &config.targets {
        if !target.target.matches(state, pos.1) {
            continue;
        }
        let skip_air_check = if config.discard_chance_on_air_exposure <= 0.0 {
            true
        } else if config.discard_chance_on_air_exposure >= 1.0 {
            false
        } else {
            random.next_float() >= config.discard_chance_on_air_exposure
        };
        if skip_air_check || !adjacent_to_air(region, pos)? {
            return Ok(Some(target.state));
        }
    }
    Ok(None)
}

fn adjacent_to_air(
    region: &GenerationRegion,
    (x, y, z): (i32, i32, i32),
) -> Result<bool, RegionError> {
    for (dx, dy, dz) in [
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
        (-1, 0, 0),
        (1, 0, 0),
    ] {
        if plank_data::blocks::is_air(region.block(x + dx, y + dy, z + dz)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn lerp(step: f64, start: f64, end: f64) -> f64 {
    start + step * (end - start)
}

#[allow(clippy::cast_possible_truncation)]
fn mth_sin(value: f32) -> f32 {
    let index = ((value * 10_430.378) as i32 & 65_535).cast_unsigned();
    (f64::from(index) * std::f64::consts::PI * 2.0 / 65_536.0).sin() as f32
}

pub(super) fn place_disk(
    config: &DiskConfig,
    region: &mut GenerationRegion,
    random: &mut Random,
    origin: (i32, i32, i32),
) -> Result<bool, RegionError> {
    let top = origin.1 + config.half_height;
    let bottom = origin.1 - config.half_height - 1;
    let radius = config.radius.sample(random);
    let mut placed_any = false;
    for z in origin.2 - radius..=origin.2 + radius {
        for x in origin.0 - radius..=origin.0 + radius {
            let dx = x - origin.0;
            let dz = z - origin.2;
            if dx * dx + dz * dz > radius * radius {
                continue;
            }
            let mut placed_above = false;
            for y in (bottom + 1..=top).rev() {
                if predicate_matches(&config.target, region, (x, y, z))? {
                    if let Some(state) = config.state_provider.sample_without_world(random) {
                        region.set_block(x, y, z, state)?;
                        if !placed_above {
                            mark_above(region, (x, y, z))?;
                        }
                        placed_any = true;
                        placed_above = true;
                    }
                } else {
                    placed_above = false;
                }
            }
        }
    }
    Ok(placed_any)
}

fn mark_above(
    region: &mut GenerationRegion,
    (x, y, z): (i32, i32, i32),
) -> Result<(), RegionError> {
    for above in y + 1..=y + 2 {
        if plank_data::blocks::is_air(region.block(x, above, z)?) {
            return Ok(());
        }
        region.mark_post_processing(x, above, z)?;
    }
    Ok(())
}

fn predicate_matches(
    predicate: &BlockPredicate,
    region: &GenerationRegion,
    origin: (i32, i32, i32),
) -> Result<bool, RegionError> {
    use BlockPredicate::{
        AllOf, AnyOf, InsideWorldBounds, MatchingBlockTag, MatchingBlocks, Not, True,
    };
    match predicate {
        True => Ok(true),
        AllOf(predicates) => {
            for predicate in predicates {
                if !predicate_matches(predicate, region, origin)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        AnyOf(predicates) => {
            for predicate in predicates {
                if predicate_matches(predicate, region, origin)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Not(predicate) => Ok(!predicate_matches(predicate, region, origin)?),
        MatchingBlocks { blocks, offset } => {
            let state = region.block(
                origin.0 + offset.x,
                origin.1 + offset.y,
                origin.2 + offset.z,
            )?;
            Ok(plank_data::blocks::block_of_state(state)
                .is_some_and(|block| blocks.iter().any(|candidate| candidate == block.name)))
        }
        MatchingBlockTag { tag, offset } => {
            let state = region.block(
                origin.0 + offset.x,
                origin.1 + offset.y,
                origin.2 + offset.z,
            )?;
            Ok(plank_data::blocks::block_index(state).is_some_and(|block| {
                plank_data::tags::registry_tag("minecraft:block", tag)
                    .is_some_and(|tag| tag.contains(u32::try_from(block).unwrap_or(u32::MAX)))
            }))
        }
        InsideWorldBounds(offset) => Ok(region
            .block(
                origin.0 + offset.x,
                origin.1 + offset.y,
                origin.2 + offset.z,
            )
            .is_ok()),
        _ => Ok(false),
    }
}
