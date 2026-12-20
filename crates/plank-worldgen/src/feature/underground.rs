//! Underground configured-feature payloads and placement algorithms.

use std::sync::Arc;

use serde_json::Value;

use plank_game::loot::random::RandomSource;
use plank_types::BlockPos;
use plank_world::HeightmapKind;

use super::config::FeatureKind;
use super::level::{FeatureLevel, OreScratch, offset};
use super::predicate::BlockPredicate;
use super::provider::{BlockStateProvider, IntProvider};
use super::{FeatureContext, FeatureError, Placer, Resolver, invalid};
use crate::random::Random;

/// Decodes the underground feature types implemented here; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    _resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    Ok(Some(match kind {
        FeatureKind::Ore => Arc::new(Ore(OreConfig::decode(value)?)),
        FeatureKind::ScatteredOre => Arc::new(ScatteredOre(OreConfig::decode(value)?)),
        FeatureKind::Disk => Arc::new(DiskConfig::decode(value)?),
        _ => return Ok(None),
    }))
}

#[derive(Debug)]
struct Ore(OreConfig);

impl Placer for Ore {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        place_ore(&self.0, context.level, random, origin)
    }
}

#[derive(Debug)]
struct ScatteredOre(OreConfig);

impl Placer for ScatteredOre {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        place_scattered_ore(&self.0, context.level, random, origin)
    }
}

impl Placer for DiskConfig {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        place_disk(self, context.level, random, origin)
    }
}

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
    /// A block match: the target's block index (its state properties are ignored).
    Block(Option<usize>),
    /// A block tag, resolved once to the set of its block indices.
    Tag(TagRule),
    Height {
        min: i32,
        max: i32,
    },
    Any(Vec<Self>),
    All(Vec<Self>),
    Not(Box<Self>),
}

/// A block tag resolved on first use: a bitset over block indices, so a match is one bit
/// test instead of a registry lookup, a string hash and a linear scan of the tag's ids.
#[derive(Debug, Clone)]
struct TagRule {
    name: String,
    blocks: std::sync::OnceLock<Option<Box<[u64]>>>,
}

impl TagRule {
    const fn new(name: String) -> Self {
        Self {
            name,
            blocks: std::sync::OnceLock::new(),
        }
    }

    /// Whether block `index` is in the tag, as `registry_tag(...).contains(index)`.
    fn matches(&self, index: usize) -> bool {
        let blocks = self.blocks.get_or_init(|| {
            let tag = plank_data::tags::registry_tag("minecraft:block", &self.name)?;
            let highest = tag
                .ids
                .iter()
                .filter_map(|id| usize::try_from(*id).ok())
                .max()?;
            let mut words = vec![0u64; highest / 64 + 1];
            for id in tag.ids {
                if let Ok(id) = usize::try_from(*id) {
                    words[id / 64] |= 1 << (id % 64);
                }
            }
            Some(words.into_boxed_slice())
        });
        blocks.as_ref().is_some_and(|words| {
            words
                .get(index / 64)
                .is_some_and(|word| word & (1 << (index % 64)) != 0)
        })
    }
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
            "minecraft:block_match" => {
                let state = super::provider::block_state(
                    object
                        .get("block")
                        .ok_or_else(|| invalid("block_match is missing block"))?,
                )
                .ok_or_else(|| invalid("invalid block_match block"))?;
                Ok(Self::Block(plank_data::blocks::block_index(state)))
            }
            "minecraft:tag_match" => Ok(Self::Tag(TagRule::new(
                object
                    .get("tag")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("tag_match is missing tag"))?
                    .to_owned(),
            ))),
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

    // Test-only: production matching goes through `matches_with_index`; the
    // oracle keeps the original per-leaf form.
    #[cfg(test)]
    fn matches(&self, state: u16, y: i32) -> bool {
        match self {
            Self::Block(target) => plank_data::blocks::block_index(state) == *target,
            Self::Tag(tag) => {
                plank_data::blocks::block_index(state).is_some_and(|block| tag.matches(block))
            }
            Self::Height { min, max } => (*min..=*max).contains(&y),
            Self::Any(rules) => rules.iter().any(|rule| rule.matches(state, y)),
            Self::All(rules) => rules.iter().all(|rule| rule.matches(state, y)),
            Self::Not(rule) => !rule.matches(state, y),
        }
    }

    /// [`RuleTest::matches`] with the block index of the state already resolved
    /// by the caller: the index is a pure function of the state, so a candidate
    /// block tested against several targets (or a compound rule with several
    /// leaves) resolves it once instead of per leaf.
    fn matches_with_index(&self, block_index: Option<usize>, y: i32) -> bool {
        match self {
            Self::Block(target) => block_index == *target,
            Self::Tag(tag) => block_index.is_some_and(|block| tag.matches(block)),
            Self::Height { min, max } => (*min..=*max).contains(&y),
            Self::Any(rules) => rules
                .iter()
                .any(|rule| rule.matches_with_index(block_index, y)),
            Self::All(rules) => rules
                .iter()
                .all(|rule| rule.matches_with_index(block_index, y)),
            Self::Not(rule) => !rule.matches_with_index(block_index, y),
        }
    }
}

/// Collects the distinct height ranges of a rule tree, in first-seen order.
fn collect_height_ranges(rule: &RuleTest, ranges: &mut Vec<(i32, i32)>) {
    match rule {
        RuleTest::Height { min, max } => {
            if !ranges.contains(&(*min, *max)) {
                ranges.push((*min, *max));
            }
        }
        RuleTest::Any(rules) | RuleTest::All(rules) => {
            for rule in rules {
                collect_height_ranges(rule, ranges);
            }
        }
        RuleTest::Not(rule) => collect_height_ranges(rule, ranges),
        RuleTest::Block(_) | RuleTest::Tag(_) => {}
    }
}

/// Which of `ranges` contain `y`, as a bitmask (at most 64 ranges are kept).
fn height_signature(y: i32, ranges: &[(i32, i32)]) -> u64 {
    let mut signature = 0u64;
    for (index, &(min, max)) in ranges.iter().enumerate() {
        if (min..=max).contains(&y) {
            signature |= 1u64 << index;
        }
    }
    signature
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
fn place_ore(
    config: &OreConfig,
    region: &mut FeatureLevel<'_>,
    random: &mut Random,
    origin: BlockPos,
) -> bool {
    let direction = random.next_float() * std::f32::consts::PI;
    let spread_xz = config.size as f32 / 8.0;
    let max_radius = ((config.size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
    let direction = f64::from(direction);
    let spread_xz_f64 = f64::from(spread_xz);
    let x0 = f64::from(origin.x) + direction.sin() * spread_xz_f64;
    let x1 = f64::from(origin.x) - direction.sin() * spread_xz_f64;
    let z0 = f64::from(origin.z) + direction.cos() * spread_xz_f64;
    let z1 = f64::from(origin.z) - direction.cos() * spread_xz_f64;
    let y0 = f64::from(origin.y + random.next_int_bounded(3) - 2);
    let y1 = f64::from(origin.y + random.next_int_bounded(3) - 2);
    let x_start = origin.x - spread_xz.ceil() as i32 - max_radius;
    let y_start = origin.y - 2 - max_radius;
    let z_start = origin.z - spread_xz.ceil() as i32 - max_radius;
    let size_xz = 2 * (spread_xz.ceil() as i32 + max_radius);
    let size_y = 2 * (2 + max_radius);
    if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
        // 26.4 probes `xStart..xStart + sizeXZ - 1` on both axes, one column less than 26.3,
        // and stops at the first column whose ocean-floor height reaches `yStart`.
        for x in x_start..x_start + size_xz {
            for z in z_start..z_start + size_xz {
                if y_start <= region.height_at(HeightmapKind::OceanFloorWg, x, z) {
                    return do_place_ore_26_4(
                        config, region, random, x0, x1, z0, z1, y0, y1, x_start, z_start, size_xz,
                    );
                }
            }
        }
        return false;
    }
    for x in x_start..=x_start + size_xz {
        for z in z_start..=z_start + size_xz {
            if y_start <= region.height_at(HeightmapKind::OceanFloorWg, x, z) {
                let shape = OreShape {
                    x0,
                    x1,
                    z0,
                    z1,
                    y0,
                    y1,
                    x_start,
                    y_start,
                    z_start,
                    size_xz,
                    size_y,
                };
                return do_place_ore(config, region, random, &shape);
            }
        }
    }
    false
}

struct OreShape {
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
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::manual_midpoint,
    clippy::too_many_lines
)]
fn do_place_ore(
    config: &OreConfig,
    region: &mut FeatureLevel<'_>,
    random: &mut Random,
    shape: &OreShape,
) -> bool {
    let sine = Sine::current();
    let OreShape {
        x0,
        x1,
        z0,
        z1,
        y0,
        y1,
        x_start,
        y_start,
        z_start,
        size_xz,
        size_y,
    } = *shape;
    let mut placed = 0;
    let tested_len = usize::try_from(size_xz * size_y * size_xz).unwrap_or_default();
    // Reused across ore features: the visited-position bitset, the vein data and the
    // per-axis normalized offsets.
    let OreScratch {
        mut tested,
        mut data,
        mut axis,
        column_min_y,
        column_max_y,
        column_states,
        column_writes,
    } = region.take_ore_scratch();
    tested.clear();
    tested.resize(tested_len.div_ceil(64), 0);
    data.resize(usize::try_from(config.size * 4).unwrap_or_default(), 0.0);
    let mut index = 0;
    while index < config.size {
        let step = index as f32 / config.size as f32;
        let offset = usize::try_from(index * 4).unwrap_or_default();
        data[offset] = lerp(f64::from(step), x0, x1);
        data[offset + 1] = lerp(f64::from(step), y0, y1);
        data[offset + 2] = lerp(f64::from(step), z0, z1);
        let scale = random.next_double() * f64::from(config.size) / 16.0;
        data[offset + 3] =
            (f64::from(sine.sin(f64::from(std::f32::consts::PI * step)) + 1.0) * scale + 1.0) / 2.0;
        index += 1;
    }
    let outer_end = config.size - 1;
    let mut first = 0;
    while first < outer_end {
        let first_offset = usize::try_from(first * 4).unwrap_or_default();
        if data[first_offset + 3] > 0.0 {
            let mut second = first + 1;
            while second < config.size {
                let second_offset = usize::try_from(second * 4).unwrap_or_default();
                if data[second_offset + 3] > 0.0 {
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
                second += 1;
            }
        }
        first += 1;
    }
    let mut index = 0;
    while index < config.size {
        let offset = usize::try_from(index * 4).unwrap_or_default();
        let radius = data[offset + 3];
        if radius >= 0.0 {
            let center_x = data[offset];
            let center_y = data[offset + 1];
            let center_z = data[offset + 2];
            let x_min = ((center_x - radius).floor() as i32).max(x_start);
            let y_min = ((center_y - radius).floor() as i32).max(y_start);
            let z_min = ((center_z - radius).floor() as i32).max(z_start);
            let x_max = ((center_x + radius).floor() as i32).max(x_min);
            let y_max = ((center_y + radius).floor() as i32).max(y_min);
            let z_max = ((center_z + radius).floor() as i32).max(z_min);
            // The build height check depends on y only: clamping the rows to it visits
            // exactly the rows the check let through.
            let build_min = region.min_y();
            let build_max = region.min_y() + region.height() - 1;
            let y_min = y_min.max(build_min);
            let y_max = y_max.min(build_max);
            if y_min > y_max {
                index += 1;
                continue;
            }
            let z_count = usize::try_from(z_max - z_min + 1).unwrap_or(0);
            let y_count = usize::try_from(y_max - y_min + 1).unwrap_or(0);
            axis.clear();
            axis.resize(z_count + y_count, 0.0);
            for (slot, z) in (z_min..=z_max).enumerate() {
                let normalized_z = (f64::from(z) + 0.5 - center_z) / radius;
                axis[slot] = normalized_z * normalized_z;
            }
            for (slot, y) in (y_min..=y_max).enumerate() {
                let normalized_y = (f64::from(y) + 0.5 - center_y) / radius;
                axis[z_count + slot] = normalized_y * normalized_y;
            }
            let stride_z = size_xz * size_y;
            let mut x = x_min;
            loop {
                let normalized_x = (f64::from(x) + 0.5 - center_x) / radius;
                let normalized_x2 = normalized_x * normalized_x;
                if normalized_x2 < 1.0 {
                    let mut bit_xy = x - x_start + (y_min - y_start) * size_xz;
                    let mut y = y_min;
                    loop {
                        // Depends on y only: checked once per row instead of per block.
                        let y_slot = usize::try_from(y - y_min).unwrap_or(0);
                        let normalized_xy = normalized_x2 + axis[z_count + y_slot];
                        if normalized_xy < 1.0 {
                            let mut bit = bit_xy + (z_min - z_start) * stride_z;
                            let mut z = z_min;
                            loop {
                                let z_slot = usize::try_from(z - z_min).unwrap_or(0);
                                if normalized_xy + axis[z_slot] < 1.0 {
                                    // The index aliases neighbouring rows and can pass the
                                    // initial size (the probed box is one wider than the
                                    // index assumes); like vanilla's `BitSet`, the set
                                    // grows instead of refusing those positions.
                                    let bit = usize::try_from(bit).unwrap_or_default();
                                    let word = bit / 64;
                                    if word >= tested.len() {
                                        tested.resize(word + 1, 0);
                                    }
                                    let mask = 1u64 << (bit % 64);
                                    if tested[word] & mask == 0 {
                                        tested[word] |= mask;
                                        let pos = BlockPos::new(x, y, z);
                                        if region.can_write(pos) {
                                            let state = region.block(pos);
                                            if let Some(replacement) =
                                                replacement(config, region, random, state, pos)
                                            {
                                                region.set_block_in_section(pos, replacement);
                                                placed += 1;
                                            }
                                        }
                                    }
                                }
                                if z >= z_max {
                                    break;
                                }
                                z += 1;
                                bit += stride_z;
                            }
                        }
                        if y >= y_max {
                            break;
                        }
                        y += 1;
                        bit_xy += size_xz;
                    }
                }
                if x >= x_max {
                    break;
                }
                x += 1;
            }
        }
        index += 1;
    }
    region.restore_ore_scratch(OreScratch {
        tested,
        data,
        axis,
        column_min_y,
        column_max_y,
        column_states,
        column_writes,
    });
    placed > 0
}

/// The covered Y bounds of one column under one sphere, exactly as the f64
/// form computes them (`floor(center_y - 0.5 - half) + 1` and
/// `ceil(center_y - 0.5 + half) - 1`, clamped), but derived with integer
/// arithmetic where that is provably identical, falling back to the f64 form
/// wherever it is not.
///
/// The integer form works on exact values: `a = center_y - 0.5` (the same f64
/// subtraction the f64 form makes first) and `remaining` are dyadic, so both
/// are integers at a common power-of-two scale. The square root is the exact
/// integer square root of `remaining` scaled by a power of two: it never
/// exceeds the true root and is less than one scaled unit below it. Two
/// roundings separate the f64 form from the exact roots: the correctly
/// rounded f64 square root (at most half an ulp of the root, under 2^-50
/// here) and the f64 subtraction (at most half an ulp of a result under
/// 4096, under 2^-41); together under 2^-40. So the integer bounds are used
/// only when the exact bound is further than that (plus the square-root
/// slack, in scaled units) from every integer boundary, which the remainder
/// tests below check; every other input (out-of-range or subnormal values,
/// near-boundary cases) takes the f64 form unchanged.
fn ore_y_bounds(center_y: f64, remaining: f64, lowest_y: i32, highest_y: i32) -> (i32, i32) {
    if let Some(bounds) = ore_y_bounds_int(center_y, remaining, lowest_y, highest_y) {
        return bounds;
    }
    let half_span = remaining.sqrt();
    let y_low = ((center_y - 0.5 - half_span).floor() as i32 + 1).max(lowest_y);
    let y_high = ((center_y - 0.5 + half_span).ceil() as i32 - 1).min(highest_y);
    (y_low, y_high)
}

/// Splits a normal f64 into `(negative, mantissa, exponent)` with
/// `value = (-1)^sign * mantissa * 2^exponent` and `mantissa` a 53-bit integer.
/// Subnormal and non-finite values return `None`.
fn decompose_f64(value: f64) -> Option<(bool, u64, i32)> {
    let bits = value.to_bits();
    let field = (bits >> 52) & 0x7ff;
    if field == 0 || field == 0x7ff {
        return None;
    }
    let exponent = i32::try_from(field).ok()? - 1023 - 52;
    let fraction = bits & ((1u64 << 52) - 1);
    Some((bits >> 63 == 1, fraction | (1u64 << 52), exponent))
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "checked ranges before every conversion"
)]
fn ore_y_bounds_int(
    center_y: f64,
    remaining: f64,
    lowest_y: i32,
    highest_y: i32,
) -> Option<(i32, i32)> {
    if !center_y.is_finite() || center_y.abs() > 4096.0 || !(remaining > 0.0) || remaining > 64.0 {
        return None;
    }
    // The exact root at scale 2^root_scale, from the integer square root of
    // the scaled remaining value (which fits in u64 by the choice of k).
    let (_, rem_mantissa, rem_exponent) = decompose_f64(remaining)?;
    let mantissa_bits = 64 - rem_mantissa.leading_zeros();
    let mut k = i32::try_from(63 - mantissa_bits).ok()?;
    if (k - rem_exponent) % 2 != 0 {
        k -= 1;
    }
    if k < rem_exponent {
        return None;
    }
    let root_scale = (k - rem_exponent) / 2;
    let scaled = rem_mantissa.checked_shl(u32::try_from(k).ok()?)?;
    let root_scaled = u128::from(scaled.isqrt());
    // The exact a = center_y - 0.5 at a common scale with the root.
    let a = center_y - 0.5;
    let mut scale = root_scale;
    let (a_negative, a_magnitude) = if a == 0.0 {
        (false, 0u128)
    } else {
        let (negative, mantissa, exponent) = decompose_f64(a)?;
        let shift = exponent + scale;
        let magnitude = if shift >= 0 {
            u128::from(mantissa).checked_shl(u32::try_from(shift).ok()?)?
        } else if mantissa.trailing_zeros() >= u32::try_from(-shift).ok()? {
            u128::from(mantissa) >> u32::try_from(-shift).ok()?
        } else {
            scale = -exponent;
            u128::from(mantissa)
        };
        (negative, magnitude)
    };
    if scale > 96 || scale < root_scale {
        return None;
    }
    let a_common = i128::try_from(a_magnitude).ok()?;
    let a_common = if a_negative { -a_common } else { a_common };
    let root_common = root_scaled.checked_shl(u32::try_from(scale - root_scale).ok()?)?;
    let root_common = i128::try_from(root_common).ok()?;
    let modulus = 1i128.checked_shl(u32::try_from(scale).ok()?)?;
    let margin = if scale >= 40 {
        1i128.checked_shl(u32::try_from(scale - 40).ok()?)?
    } else {
        2
    };
    let slack = 1i128.checked_shl(u32::try_from(scale - root_scale).ok()?)?;
    // Low bound: the exact value lies in (low_common - slack, low_common];
    // use it only when that interval (widened by the margin) stays clear of
    // every integer boundary.
    let low_common = a_common - root_common;
    let low_remainder = low_common & (modulus - 1);
    if low_remainder <= slack + margin || low_remainder >= modulus - margin {
        return None;
    }
    let low_raw = (low_common >> scale) + 1;
    // High bound: the exact value lies in [high_common, high_common + slack).
    let high_common = a_common + root_common;
    let high_remainder = high_common & (modulus - 1);
    if high_remainder <= margin || high_remainder >= modulus - slack - margin {
        return None;
    }
    let high_raw = high_common >> scale;
    let y_low = i32::try_from(low_raw).ok()?.max(lowest_y);
    let y_high = i32::try_from(high_raw).ok()?.min(highest_y);
    Some((y_low, y_high))
}

/// 26.4's `OreFeature.doPlace`: the spheres are culled with a per-step distance (stopping
/// early), every column collects the covered Y range of all spheres first, and the columns are
/// then visited by x, z, y. A matching target ends the target loop even when the air-exposure
/// test rejects it, so its random draw happens once per matched block.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::manual_midpoint,
    clippy::too_many_arguments,
    clippy::too_many_lines
)]
fn do_place_ore_26_4(
    config: &OreConfig,
    region: &mut FeatureLevel<'_>,
    random: &mut Random,
    x0: f64,
    x1: f64,
    z0: f64,
    z1: f64,
    y0: f64,
    y1: f64,
    x_start: i32,
    z_start: i32,
    size_xz: i32,
) -> bool {
    let sine = Sine::current();
    let mut placed = 0;
    let OreScratch {
        tested,
        mut data,
        mut axis,
        mut column_min_y,
        mut column_max_y,
        mut column_states,
        mut column_writes,
    } = region.take_ore_scratch();
    data.resize(usize::try_from(config.size * 4).unwrap_or_default(), 0.0);
    let mut max_radius = 0.0_f64;
    let mut index = 0;
    while index < config.size {
        let step = index as f32 / config.size as f32;
        let offset = usize::try_from(index * 4).unwrap_or_default();
        data[offset] = lerp(f64::from(step), x0, x1);
        data[offset + 1] = lerp(f64::from(step), y0, y1);
        data[offset + 2] = lerp(f64::from(step), z0, z1);
        let scale = random.next_double() * f64::from(config.size) / 16.0;
        let radius =
            (f64::from(sine.sin(f64::from(std::f32::consts::PI * step)) + 1.0) * scale + 1.0) / 2.0;
        data[offset + 3] = radius;
        max_radius = max_radius.max(radius);
        index += 1;
    }
    let step_dist = ((x1 - x0) * (x1 - x0) + (y1 - y0) * (y1 - y0) + (z1 - z0) * (z1 - z0)).sqrt()
        / f64::from(config.size);
    let outer_end = config.size - 1;
    let mut first = 0;
    while first < outer_end {
        let first_offset = usize::try_from(first * 4).unwrap_or_default();
        if data[first_offset + 3] > 0.0 {
            let radius = data[first_offset + 3];
            let mut second = first + 1;
            while second < config.size {
                let second_offset = usize::try_from(second * 4).unwrap_or_default();
                if data[second_offset + 3] > 0.0 {
                    let dist = f64::from(second - first) * step_dist;
                    let dr = radius - data[second_offset + 3];
                    if dr * dr > dist * dist {
                        if dr > 0.0 {
                            data[second_offset + 3] = -1.0;
                        } else {
                            data[first_offset + 3] = -1.0;
                            break;
                        }
                    }
                    if dist > max_radius {
                        break;
                    }
                }
                second += 1;
            }
        }
        first += 1;
    }
    let grid_max_x = x_start + size_xz - 1;
    let grid_max_z = z_start + size_xz - 1;
    let columns = usize::try_from(size_xz * size_xz).unwrap_or(0);
    column_min_y.clear();
    column_min_y.resize(columns, i32::MAX);
    column_max_y.clear();
    column_max_y.resize(columns, i32::MIN);
    let mut touched_min_x = size_xz;
    let mut touched_max_x = -1;
    let mut touched_min_z = size_xz;
    let mut touched_max_z = -1;
    let lowest_y = region.min_y();
    let highest_y = region.min_y() + region.height() - 1;
    let mut index = 0;
    while index < config.size {
        let offset = usize::try_from(index * 4).unwrap_or_default();
        let radius = data[offset + 3];
        if radius >= 0.0 {
            let radius_sq = radius * radius;
            let center_x = data[offset];
            let center_y = data[offset + 1];
            let center_z = data[offset + 2];
            let x_min = ((center_x - radius).floor() as i32).max(x_start);
            let z_min = ((center_z - radius).floor() as i32).max(z_start);
            let x_max = ((center_x + radius).floor() as i32).clamp(x_min, grid_max_x);
            let z_max = ((center_z + radius).floor() as i32).clamp(z_min, grid_max_z);
            touched_min_x = touched_min_x.min(x_min - x_start);
            touched_max_x = touched_max_x.max(x_max - x_start);
            touched_min_z = touched_min_z.min(z_min - z_start);
            touched_max_z = touched_max_z.max(z_max - z_start);
            // Widest Y range this sphere can contribute to any column: the
            // remaining term never exceeds radius_sq (each subtraction removes a
            // square, and rounding and sqrt are monotone), so the per-column
            // half span never exceeds this bound, and a column already covering
            // the bound cannot be widened by this sphere.
            let widest_half = radius_sq.sqrt();
            let widest_low = ((center_y - 0.5 - widest_half).floor() as i32 + 1).max(lowest_y);
            let widest_high = ((center_y - 0.5 + widest_half).ceil() as i32 - 1).min(highest_y);
            // dz*dz depends on z and the centre only, so it is the same f64 value
            // for every x: compute it once per sphere instead of per (x, z).
            let z_count = usize::try_from(z_max - z_min + 1).unwrap_or(0);
            axis.clear();
            axis.resize(z_count, 0.0);
            for (slot, z) in (z_min..=z_max).enumerate() {
                let dz = f64::from(z) + 0.5 - center_z;
                axis[slot] = dz * dz;
            }
            let mut x = x_min;
            while x <= x_max {
                let dx = f64::from(x) + 0.5 - center_x;
                let remaining_after_x = radius_sq - dx * dx;
                if remaining_after_x > 0.0 {
                    let row_offset = (x - x_start) * size_xz - z_start;
                    let mut z = z_min;
                    let mut z_slot = 0usize;
                    while z <= z_max {
                        let remaining = remaining_after_x - axis[z_slot];
                        if remaining > 0.0 {
                            let column = usize::try_from(row_offset + z).unwrap_or_default();
                            // Already covered up to this sphere's widest range:
                            // the sqrt and bounds below could only reproduce
                            // values inside the stored range, so skip them.
                            if column_min_y[column] > widest_low
                                || column_max_y[column] < widest_high
                            {
                                let (y_low, y_high) =
                                    ore_y_bounds(center_y, remaining, lowest_y, highest_y);
                                if y_low <= y_high {
                                    column_min_y[column] = column_min_y[column].min(y_low);
                                    column_max_y[column] = column_max_y[column].max(y_high);
                                }
                            }
                        }
                        z += 1;
                        z_slot += 1;
                    }
                }
                x += 1;
            }
        }
        index += 1;
    }
    // A block's first matching target depends on its state (through the block
    // index) and on Y only through the height ranges of the rules, so within a
    // column the outcome for a repeated (state, height signature) is the one
    // already computed; the air-exposure draw still happens per matched block.
    let mut height_ranges: Vec<(i32, i32)> = Vec::new();
    for target in &config.targets {
        collect_height_ranges(&target.target, &mut height_ranges);
    }
    let use_match_cache = height_ranges.len() <= 64;
    // With no air-exposure discard chance the air test never draws and never
    // reads a neighbour, and candidate states come from the column snapshot,
    // so this column's writes can be applied at its end (one chunk lookup)
    // instead of one lookup per written block.
    let defer_writes = config.discard_chance_on_air_exposure <= 0.0;
    let mut grid_x = touched_min_x;
    while grid_x <= touched_max_x {
        let x = x_start + grid_x;
        let row_offset = grid_x * size_xz;
        let mut grid_z = touched_min_z;
        while grid_z <= touched_max_z {
            let column = usize::try_from(row_offset + grid_z).unwrap_or_default();
            let y_min = column_min_y[column];
            if y_min != i32::MAX {
                let y_max = column_max_y[column];
                let z = z_start + grid_z;
                let writable = region.can_write(BlockPos::new(x, y_min, z));
                if writable {
                    // One chunk lookup for the whole column instead of one per
                    // block. Each position is written at most once here, at its
                    // own turn, so its snapshot state is the state a fresh read
                    // at that turn would give; neighbour (air-exposure) reads
                    // still go through `region.block` and, on the non-deferred
                    // path, see the writes already applied.
                    region.fill_column_states(x, z, y_min, y_max, &mut column_states);
                    column_writes.clear();
                    let mut cached_match: Option<(u16, u64, Option<usize>)> = None;
                    let mut y = y_min;
                    while y <= y_max {
                        let slot = usize::try_from(y - y_min).unwrap_or(0);
                        let state = column_states[slot];
                        let signature = height_signature(y, &height_ranges);
                        let outcome = match cached_match {
                            Some((cached_state, cached_signature, cached_outcome))
                                if use_match_cache
                                    && cached_state == state
                                    && cached_signature == signature =>
                            {
                                cached_outcome
                            }
                            _ => {
                                let block_index = plank_data::blocks::block_index(state);
                                let outcome = config.targets.iter().position(|target| {
                                    target.target.matches_with_index(block_index, y)
                                });
                                if use_match_cache {
                                    cached_match = Some((state, signature, outcome));
                                }
                                outcome
                            }
                        };
                        if let Some(target_index) = outcome {
                            let pos = BlockPos::new(x, y, z);
                            if air_exposure_allows(config, region, random, pos) {
                                if defer_writes {
                                    column_writes.push((y, config.targets[target_index].state));
                                } else {
                                    region.set_block_in_section(
                                        pos,
                                        config.targets[target_index].state,
                                    );
                                }
                                placed += 1;
                            }
                        }
                        y += 1;
                    }
                    if defer_writes {
                        region.write_column_blocks(x, z, &column_writes);
                        column_writes.clear();
                    }
                }
            }
            grid_z += 1;
        }
        grid_x += 1;
    }
    region.restore_ore_scratch(OreScratch {
        tested,
        data,
        axis,
        column_min_y,
        column_max_y,
        column_states,
        column_writes,
    });
    placed > 0
}

/// 26.4's air-exposure test: the random draw happens once per matched block, after the target
/// matched, and the skip rule is the same as 26.3's.
fn air_exposure_allows(
    config: &OreConfig,
    region: &FeatureLevel<'_>,
    random: &mut Random,
    pos: BlockPos,
) -> bool {
    let skip_air_check = if config.discard_chance_on_air_exposure <= 0.0 {
        true
    } else if config.discard_chance_on_air_exposure >= 1.0 {
        false
    } else {
        random.next_float() >= config.discard_chance_on_air_exposure
    };
    skip_air_check || !adjacent_to_air(region, pos)
}

fn place_scattered_ore(
    config: &OreConfig,
    region: &mut FeatureLevel<'_>,
    random: &mut Random,
    origin: BlockPos,
) -> bool {
    let tries = random.next_int_bounded(config.size + 1);
    for index in 0..tries {
        let distance = index.min(7);
        let x = origin.x + random_axis_offset(random, distance);
        let y = origin.y + random_axis_offset(random, distance);
        let z = origin.z + random_axis_offset(random, distance);
        let pos = BlockPos::new(x, y, z);
        let state = region.block(pos);
        if let Some(replacement) = replacement(config, region, random, state, pos) {
            region.set_block(pos, replacement, 2);
        }
    }
    true
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn random_axis_offset(random: &mut Random, distance: i32) -> i32 {
    ((random.next_float() - random.next_float()) * distance as f32).round() as i32
}

fn replacement(
    config: &OreConfig,
    region: &FeatureLevel<'_>,
    random: &mut Random,
    state: u16,
    pos: BlockPos,
) -> Option<u16> {
    let block_index = plank_data::blocks::block_index(state);
    for target in &config.targets {
        if !target.target.matches_with_index(block_index, pos.y) {
            continue;
        }
        let skip_air_check = if config.discard_chance_on_air_exposure <= 0.0 {
            true
        } else if config.discard_chance_on_air_exposure >= 1.0 {
            false
        } else {
            random.next_float() >= config.discard_chance_on_air_exposure
        };
        if skip_air_check || !adjacent_to_air(region, pos) {
            return Some(target.state);
        }
    }
    None
}

fn adjacent_to_air(region: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    for (dx, dy, dz) in [
        (0, -1, 0),
        (0, 1, 0),
        (0, 0, -1),
        (0, 0, 1),
        (-1, 0, 0),
        (1, 0, 0),
    ] {
        if plank_data::blocks::is_air(region.block(offset(pos, dx, dy, dz))) {
            return true;
        }
    }
    false
}

fn lerp(step: f64, start: f64, end: f64) -> f64 {
    start + step * (end - start)
}

/// `Mth.sin` and `Mth.cos` of one version, for loops that call them often: the version is
/// looked up once, in [`Sine::current`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Sine {
    v26_4: bool,
}

impl Sine {
    /// The functions of the running version.
    pub(crate) fn current() -> Self {
        Self {
            v26_4: plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4),
        }
    }

    /// `Mth.sin(double)`: the 65536-entry table, indexed by the argument scaled in `double` and
    /// truncated to `long`; entry `i` is `(float) sin(i / 10430.378350470453)`. Callers widen
    /// `float` arguments first, as Java does. 26.4 rounds the index, mirrors negative arguments
    /// and pins the four quarter entries; 26.3 truncates.
    #[allow(clippy::cast_possible_truncation, reason = "Java's (long) cast")]
    pub(crate) fn sin(self, value: f64) -> f32 {
        if self.v26_4 {
            return mth_sin_26_4(value);
        }
        table_sin((value * 10_430.378_350_470_453) as i64)
    }

    /// `Mth.cos(double)`: the sine table a quarter turn later.
    #[allow(clippy::cast_possible_truncation, reason = "Java's (long) cast")]
    pub(crate) fn cos(self, value: f64) -> f32 {
        if self.v26_4 {
            return mth_cos_26_4(value);
        }
        table_sin((value * 10_430.378_350_470_453 + 16_384.0) as i64)
    }
}

/// [`Sine::sin`] of the running version.
pub(crate) fn mth_sin(value: f64) -> f32 {
    Sine::current().sin(value)
}

/// [`Sine::cos`] of the running version.
pub(crate) fn mth_cos(value: f64) -> f32 {
    Sine::current().cos(value)
}

/// `Mth.sin` in 26.4: the index is rounded to the nearest entry, and a negative argument takes
/// the entry of its positive twin with the sign turned.
#[allow(clippy::cast_possible_truncation, reason = "Java's (long) cast")]
fn mth_sin_26_4(value: f64) -> f32 {
    if value >= 0.0 {
        table_sin_26_4((value * 10_430.378_350_470_453 + 0.5) as i64)
    } else {
        -table_sin_26_4((-value * 10_430.378_350_470_453 + 0.5) as i64)
    }
}

/// `Mth.cos` in 26.4: the same rounded lookup a quarter turn later. A negative argument takes the
/// entry of its positive twin as it is, because cosine is even.
#[allow(clippy::cast_possible_truncation, reason = "Java's (long) cast")]
fn mth_cos_26_4(value: f64) -> f32 {
    if value >= 0.0 {
        table_sin_26_4((value * 10_430.378_350_470_453 + 16_384.0 + 0.5) as i64)
    } else {
        table_sin_26_4((-value * 10_430.378_350_470_453 + 16_384.0 + 0.5) as i64)
    }
}

/// `Mth.SIN`'s 65,536 entries, built once: entry `i` is `(float) sin(i / 10430.378...)`.
fn sine_table() -> &'static [f32] {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the index fits in 16 bits; the entry is narrowed to float as in Java"
    )]
    fn build() -> Box<[f32]> {
        (0..65_536i64)
            .map(|index| (index as f64 / 10_430.378_350_470_453).sin() as f32)
            .collect()
    }
    static TABLE: std::sync::OnceLock<Box<[f32]>> = std::sync::OnceLock::new();
    TABLE.get_or_init(build)
}

fn table_sin(scaled: i64) -> f32 {
    let index = scaled & 65_535;
    sine_table()[usize::try_from(index).unwrap_or(0)]
}

/// 26.4's table read: the same entries, with the four quarter entries pinned exactly.
fn table_sin_26_4(scaled: i64) -> f32 {
    match scaled & 65_535 {
        0 | 32_768 => 0.0,
        16_384 => 1.0,
        49_152 => -1.0,
        index => sine_table()[usize::try_from(index).unwrap_or(0)],
    }
}

fn place_disk(
    config: &DiskConfig,
    region: &mut FeatureLevel<'_>,
    random: &mut Random,
    origin: BlockPos,
) -> bool {
    let top = origin.y + config.half_height;
    let bottom = origin.y - config.half_height - 1;
    let radius = config.radius.sample(random);
    let mut placed_any = false;
    for z in origin.z - radius..=origin.z + radius {
        for x in origin.x - radius..=origin.x + radius {
            let dx = x - origin.x;
            let dz = z - origin.z;
            if dx * dx + dz * dz > radius * radius {
                continue;
            }
            let mut placed_above = false;
            for y in (bottom + 1..=top).rev() {
                let pos = BlockPos::new(x, y, z);
                if config.target.test(region, pos) {
                    if let Some(state) = config.state_provider.optional_state(region, random, pos) {
                        region.set_block(pos, state, 2);
                        if !placed_above {
                            mark_above_for_post_processing(region, pos);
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
    placed_any
}

/// `Feature.markAboveForPostProcessing`: marks the non-air blocks above `pos`, up to two.
pub(crate) fn mark_above_for_post_processing(region: &mut FeatureLevel<'_>, pos: BlockPos) {
    for dy in 1..=2 {
        let above = offset(pos, 0, dy, 0);
        if plank_data::blocks::is_air(region.block(above)) {
            return;
        }
        region.mark_post_processing(above);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The resolved tag bitset answers like the registry lookup it replaces, for every block
    /// state and for tags that exist and one that does not.
    #[test]
    fn tag_rules_match_the_registry_tags() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let names = [
            "minecraft:stone_ore_replaceables",
            "minecraft:deepslate_ore_replaceables",
            "minecraft:iron_ore_replaceables",
            "minecraft:copper_ore_replaceables",
            "minecraft:diamond_ore_replaceables",
            "minecraft:redstone_ore_replaceables",
            "minecraft:lapis_ore_replaceables",
            "minecraft:coal_ore_replaceables",
            "minecraft:gold_ore_replaceables",
            "minecraft:does_not_exist",
        ];
        for name in names {
            let rule = TagRule::new(name.to_owned());
            for state in
                (0..plank_data::blocks::STATE_COUNT).filter_map(|state| u16::try_from(state).ok())
            {
                let expected = plank_data::blocks::block_index(state).is_some_and(|block| {
                    plank_data::tags::registry_tag("minecraft:block", name)
                        .is_some_and(|tag| tag.contains(u32::try_from(block).unwrap_or(u32::MAX)))
                });
                let got =
                    plank_data::blocks::block_index(state).is_some_and(|block| rule.matches(block));
                assert_eq!(got, expected, "{name} at state {state}");
            }
        }
    }

    /// The sine table answers like the direct computation, wraps at 65,536 and handles
    /// negative indices like the mask did.
    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "the test repeats the table's own expression"
    )]
    fn sine_table_matches_the_direct_sine() {
        for index in [0i64, 1, 16_383, 16_384, 32_767, 65_535] {
            assert_eq!(
                table_sin(index),
                (index as f64 / 10_430.378_350_470_453).sin() as f32
            );
            assert_eq!(table_sin(index + 65_536), table_sin(index));
            assert_eq!(table_sin(index - 65_536), table_sin(index));
        }
        assert_eq!(table_sin(-1), table_sin(65_535));
    }

    /// 26.4 ends the target loop after the first match, even when the air-exposure test
    /// rejects it, so it draws once per matched block where 26.3 draws once per matching
    /// target. Every block is air and both targets match air: the runs place nothing but the
    /// random states diverge.
    #[test]
    fn ore_26_4_breaks_the_target_loop_after_the_first_match() {
        use plank_data::dimension::dimension_type;
        use plank_types::ChunkPos;
        use plank_world::Chunk;
        use rustc_hash::FxHashMap;

        use crate::feature::level::ProtoChunk;

        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = dimension_type("minecraft:overworld").unwrap();
        let mut chunks = FxHashMap::default();
        for chunk_z in -1..=1 {
            for chunk_x in -1..=1 {
                let chunk = Chunk::empty(ChunkPos::new(chunk_x, chunk_z), dimension, 0);
                chunks.insert(chunk.pos(), ProtoChunk::new(chunk));
            }
        }
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, ChunkPos::new(0, 0), 1, 63, &fallback);
        let air = plank_data::blocks::default_state("minecraft:air").unwrap();
        let target = || OreTarget {
            target: RuleTest::Block(plank_data::blocks::block_index(air)),
            state: air,
        };
        let config = OreConfig {
            targets: vec![target(), target()],
            size: 4,
            discard_chance_on_air_exposure: 0.5,
        };
        // Centred on the block centre (0.5, 0.5, 0.5), so the first sphere always covers it.
        let shape = OreShape {
            x0: 0.5,
            x1: 0.5,
            z0: 0.5,
            z1: 0.5,
            y0: 0.5,
            y1: 0.5,
            x_start: -8,
            y_start: -8,
            z_start: -8,
            size_xz: 16,
            size_y: 16,
        };
        let mut differing = 0;
        for seed in 0..100 {
            let (mut old, mut new) = (Random::legacy(seed), Random::legacy(seed));
            let _ = do_place_ore(&config, &mut level, &mut old, &shape);
            let _ = do_place_ore_26_4(
                &config, &mut level, &mut new, 0.5, 0.5, 0.5, 0.5, 0.5, 0.5, -8, -8, 16,
            );
            if old != new {
                differing += 1;
            }
        }
        assert!(differing > 0, "26.4 must draw less often than 26.3");
    }

    /// 26.4 rounds the table index, mirrors negative arguments and pins the quarter entries;
    /// 26.3 truncates, so pi differs (the raw entry is 1.22e-16, not 0).
    #[test]
    fn sine_lookup_follows_the_version() {
        use plank_data::{GameVersion, game_data};

        let pi = std::f64::consts::PI;
        let old = game_data::with_version(GameVersion::V26_3, || mth_sin(pi));
        assert_eq!(old, table_sin(32_768));
        assert_ne!(old, 0.0);
        let new = game_data::with_version(GameVersion::V26_4, || mth_sin(pi));
        assert_eq!(new, 0.0);
        assert_eq!(
            game_data::with_version(GameVersion::V26_4, || mth_sin(std::f64::consts::FRAC_PI_2)),
            1.0
        );
        assert_eq!(
            game_data::with_version(GameVersion::V26_4, || mth_sin(-std::f64::consts::FRAC_PI_2)),
            -1.0
        );
        assert_eq!(
            game_data::with_version(GameVersion::V26_4, || mth_cos(-std::f64::consts::FRAC_PI_2)),
            0.0
        );
    }

    // The unchanged implementations, kept as a test oracle: the oracle-placement
    // test below runs every configured ore feature through these copies and through
    // the live placement, and compares the outcome. They deliberately use the
    // plain per-block reads and rule matching, never the optimized candidate path.

    fn oracle_replacement(
        config: &OreConfig,
        region: &FeatureLevel<'_>,
        random: &mut Random,
        state: u16,
        pos: BlockPos,
    ) -> Option<u16> {
        for target in &config.targets {
            if !target.target.matches(state, pos.y) {
                continue;
            }
            let skip_air_check = if config.discard_chance_on_air_exposure <= 0.0 {
                true
            } else if config.discard_chance_on_air_exposure >= 1.0 {
                false
            } else {
                random.next_float() >= config.discard_chance_on_air_exposure
            };
            if skip_air_check || !adjacent_to_air(region, pos) {
                return Some(target.state);
            }
        }
        None
    }

    fn oracle_air_allows(
        config: &OreConfig,
        region: &FeatureLevel<'_>,
        random: &mut Random,
        pos: BlockPos,
    ) -> bool {
        let skip_air_check = if config.discard_chance_on_air_exposure <= 0.0 {
            true
        } else if config.discard_chance_on_air_exposure >= 1.0 {
            false
        } else {
            random.next_float() >= config.discard_chance_on_air_exposure
        };
        skip_air_check || !adjacent_to_air(region, pos)
    }

    #[allow(clippy::cast_precision_loss)]
    fn oracle_place_scattered(
        config: &OreConfig,
        region: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let tries = random.next_int_bounded(config.size + 1);
        for index in 0..tries {
            let distance = index.min(7);
            let x = origin.x + random_axis_offset(random, distance);
            let y = origin.y + random_axis_offset(random, distance);
            let z = origin.z + random_axis_offset(random, distance);
            let pos = BlockPos::new(x, y, z);
            let state = region.block(pos);
            if let Some(replacement) = oracle_replacement(config, region, random, state, pos) {
                region.set_block(pos, replacement, 2);
            }
        }
        true
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::manual_midpoint,
        clippy::too_many_arguments,
        clippy::too_many_lines
    )]
    fn oracle_do_place_ore_26_4(
        config: &OreConfig,
        region: &mut FeatureLevel<'_>,
        random: &mut Random,
        x0: f64,
        x1: f64,
        z0: f64,
        z1: f64,
        y0: f64,
        y1: f64,
        x_start: i32,
        z_start: i32,
        size_xz: i32,
    ) -> bool {
        let sine = Sine::current();
        let mut placed = 0;
        let mut data = vec![0.0; usize::try_from(config.size * 4).unwrap_or_default()];
        let mut max_radius = 0.0_f64;
        let mut index = 0;
        while index < config.size {
            let step = index as f32 / config.size as f32;
            let offset = usize::try_from(index * 4).unwrap_or_default();
            data[offset] = lerp(f64::from(step), x0, x1);
            data[offset + 1] = lerp(f64::from(step), y0, y1);
            data[offset + 2] = lerp(f64::from(step), z0, z1);
            let scale = random.next_double() * f64::from(config.size) / 16.0;
            let radius =
                (f64::from(sine.sin(f64::from(std::f32::consts::PI * step)) + 1.0) * scale + 1.0)
                    / 2.0;
            data[offset + 3] = radius;
            max_radius = max_radius.max(radius);
            index += 1;
        }
        let step_dist = ((x1 - x0) * (x1 - x0) + (y1 - y0) * (y1 - y0) + (z1 - z0) * (z1 - z0))
            .sqrt()
            / f64::from(config.size);
        let outer_end = config.size - 1;
        let mut first = 0;
        while first < outer_end {
            let first_offset = usize::try_from(first * 4).unwrap_or_default();
            if data[first_offset + 3] > 0.0 {
                let radius = data[first_offset + 3];
                let mut second = first + 1;
                while second < config.size {
                    let second_offset = usize::try_from(second * 4).unwrap_or_default();
                    if data[second_offset + 3] > 0.0 {
                        let dist = f64::from(second - first) * step_dist;
                        let dr = radius - data[second_offset + 3];
                        if dr * dr > dist * dist {
                            if dr > 0.0 {
                                data[second_offset + 3] = -1.0;
                            } else {
                                data[first_offset + 3] = -1.0;
                                break;
                            }
                        }
                        if dist > max_radius {
                            break;
                        }
                    }
                    second += 1;
                }
            }
            first += 1;
        }
        let grid_max_x = x_start + size_xz - 1;
        let grid_max_z = z_start + size_xz - 1;
        let columns = usize::try_from(size_xz * size_xz).unwrap_or(0);
        let mut column_min_y = vec![i32::MAX; columns];
        let mut column_max_y = vec![i32::MIN; columns];
        let mut touched_min_x = size_xz;
        let mut touched_max_x = -1;
        let mut touched_min_z = size_xz;
        let mut touched_max_z = -1;
        let lowest_y = region.min_y();
        let highest_y = region.min_y() + region.height() - 1;
        let mut index = 0;
        while index < config.size {
            let offset = usize::try_from(index * 4).unwrap_or_default();
            let radius = data[offset + 3];
            if radius >= 0.0 {
                let radius_sq = radius * radius;
                let center_x = data[offset];
                let center_y = data[offset + 1];
                let center_z = data[offset + 2];
                let x_min = ((center_x - radius).floor() as i32).max(x_start);
                let z_min = ((center_z - radius).floor() as i32).max(z_start);
                let x_max = ((center_x + radius).floor() as i32).clamp(x_min, grid_max_x);
                let z_max = ((center_z + radius).floor() as i32).clamp(z_min, grid_max_z);
                touched_min_x = touched_min_x.min(x_min - x_start);
                touched_max_x = touched_max_x.max(x_max - x_start);
                touched_min_z = touched_min_z.min(z_min - z_start);
                touched_max_z = touched_max_z.max(z_max - z_start);
                let mut x = x_min;
                while x <= x_max {
                    let dx = f64::from(x) + 0.5 - center_x;
                    let remaining_after_x = radius_sq - dx * dx;
                    if remaining_after_x > 0.0 {
                        let row_offset = (x - x_start) * size_xz - z_start;
                        let mut z = z_min;
                        while z <= z_max {
                            let dz = f64::from(z) + 0.5 - center_z;
                            let remaining = remaining_after_x - dz * dz;
                            if remaining > 0.0 {
                                let half_span = remaining.sqrt();
                                let y_low =
                                    ((center_y - 0.5 - half_span).floor() as i32 + 1).max(lowest_y);
                                let y_high =
                                    ((center_y - 0.5 + half_span).ceil() as i32 - 1).min(highest_y);
                                if y_low <= y_high {
                                    let column =
                                        usize::try_from(row_offset + z).unwrap_or_default();
                                    column_min_y[column] = column_min_y[column].min(y_low);
                                    column_max_y[column] = column_max_y[column].max(y_high);
                                }
                            }
                            z += 1;
                        }
                    }
                    x += 1;
                }
            }
            index += 1;
        }
        let mut grid_x = touched_min_x;
        while grid_x <= touched_max_x {
            let x = x_start + grid_x;
            let row_offset = grid_x * size_xz;
            let mut grid_z = touched_min_z;
            while grid_z <= touched_max_z {
                let column = usize::try_from(row_offset + grid_z).unwrap_or_default();
                let y_min = column_min_y[column];
                if y_min != i32::MAX {
                    let y_max = column_max_y[column];
                    let z = z_start + grid_z;
                    let writable = region.can_write(BlockPos::new(x, y_min, z));
                    let mut y = y_min;
                    while y <= y_max {
                        let pos = BlockPos::new(x, y, z);
                        if writable {
                            let state = region.block(pos);
                            for target in &config.targets {
                                if target.target.matches(state, y) {
                                    if oracle_air_allows(config, region, random, pos) {
                                        region.set_block_in_section(pos, target.state);
                                        placed += 1;
                                    }
                                    break;
                                }
                            }
                        }
                        y += 1;
                    }
                }
                grid_z += 1;
            }
            grid_x += 1;
        }
        placed > 0
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::manual_midpoint,
        clippy::too_many_lines
    )]
    fn oracle_do_place_ore(
        config: &OreConfig,
        region: &mut FeatureLevel<'_>,
        random: &mut Random,
        shape: &OreShape,
    ) -> bool {
        let sine = Sine::current();
        let OreShape {
            x0,
            x1,
            z0,
            z1,
            y0,
            y1,
            x_start,
            y_start,
            z_start,
            size_xz,
            size_y,
        } = *shape;
        let mut placed = 0;
        let tested_len = usize::try_from(size_xz * size_y * size_xz).unwrap_or_default();
        let mut tested = vec![0u64; tested_len.div_ceil(64)];
        let mut data = vec![0.0; usize::try_from(config.size * 4).unwrap_or_default()];
        let mut axis: Vec<f64> = Vec::new();
        let mut index = 0;
        while index < config.size {
            let step = index as f32 / config.size as f32;
            let offset = usize::try_from(index * 4).unwrap_or_default();
            data[offset] = lerp(f64::from(step), x0, x1);
            data[offset + 1] = lerp(f64::from(step), y0, y1);
            data[offset + 2] = lerp(f64::from(step), z0, z1);
            let scale = random.next_double() * f64::from(config.size) / 16.0;
            data[offset + 3] =
                (f64::from(sine.sin(f64::from(std::f32::consts::PI * step)) + 1.0) * scale + 1.0)
                    / 2.0;
            index += 1;
        }
        let outer_end = config.size - 1;
        let mut first = 0;
        while first < outer_end {
            let first_offset = usize::try_from(first * 4).unwrap_or_default();
            if data[first_offset + 3] > 0.0 {
                let mut second = first + 1;
                while second < config.size {
                    let second_offset = usize::try_from(second * 4).unwrap_or_default();
                    if data[second_offset + 3] > 0.0 {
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
                    second += 1;
                }
            }
            first += 1;
        }
        let mut index = 0;
        while index < config.size {
            let offset = usize::try_from(index * 4).unwrap_or_default();
            let radius = data[offset + 3];
            if radius >= 0.0 {
                let center_x = data[offset];
                let center_y = data[offset + 1];
                let center_z = data[offset + 2];
                let x_min = ((center_x - radius).floor() as i32).max(x_start);
                let y_min = ((center_y - radius).floor() as i32).max(y_start);
                let z_min = ((center_z - radius).floor() as i32).max(z_start);
                let x_max = ((center_x + radius).floor() as i32).max(x_min);
                let y_max = ((center_y + radius).floor() as i32).max(y_min);
                let z_max = ((center_z + radius).floor() as i32).max(z_min);
                let build_min = region.min_y();
                let build_max = region.min_y() + region.height() - 1;
                let y_min = y_min.max(build_min);
                let y_max = y_max.min(build_max);
                if y_min > y_max {
                    index += 1;
                    continue;
                }
                let z_count = usize::try_from(z_max - z_min + 1).unwrap_or(0);
                let y_count = usize::try_from(y_max - y_min + 1).unwrap_or(0);
                axis.clear();
                axis.resize(z_count + y_count, 0.0);
                for (slot, z) in (z_min..=z_max).enumerate() {
                    let normalized_z = (f64::from(z) + 0.5 - center_z) / radius;
                    axis[slot] = normalized_z * normalized_z;
                }
                for (slot, y) in (y_min..=y_max).enumerate() {
                    let normalized_y = (f64::from(y) + 0.5 - center_y) / radius;
                    axis[z_count + slot] = normalized_y * normalized_y;
                }
                let stride_z = size_xz * size_y;
                let mut x = x_min;
                loop {
                    let normalized_x = (f64::from(x) + 0.5 - center_x) / radius;
                    let normalized_x2 = normalized_x * normalized_x;
                    if normalized_x2 < 1.0 {
                        let mut bit_xy = x - x_start + (y_min - y_start) * size_xz;
                        let mut y = y_min;
                        loop {
                            let y_slot = usize::try_from(y - y_min).unwrap_or(0);
                            let normalized_xy = normalized_x2 + axis[z_count + y_slot];
                            if normalized_xy < 1.0 {
                                let mut bit = bit_xy + (z_min - z_start) * stride_z;
                                let mut z = z_min;
                                loop {
                                    let z_slot = usize::try_from(z - z_min).unwrap_or(0);
                                    if normalized_xy + axis[z_slot] < 1.0 {
                                        let bit = usize::try_from(bit).unwrap_or_default();
                                        let word = bit / 64;
                                        if word >= tested.len() {
                                            tested.resize(word + 1, 0);
                                        }
                                        let mask = 1u64 << (bit % 64);
                                        if tested[word] & mask == 0 {
                                            tested[word] |= mask;
                                            let pos = BlockPos::new(x, y, z);
                                            if region.can_write(pos) {
                                                let state = region.block(pos);
                                                if let Some(replacement) = oracle_replacement(
                                                    config, region, random, state, pos,
                                                ) {
                                                    region.set_block_in_section(pos, replacement);
                                                    placed += 1;
                                                }
                                            }
                                        }
                                    }
                                    if z >= z_max {
                                        break;
                                    }
                                    z += 1;
                                    bit += stride_z;
                                }
                            }
                            if y >= y_max {
                                break;
                            }
                            y += 1;
                            bit_xy += size_xz;
                        }
                    }
                    if x >= x_max {
                        break;
                    }
                    x += 1;
                }
            }
            index += 1;
        }
        placed > 0
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::manual_midpoint
    )]
    fn oracle_place_ore(
        config: &OreConfig,
        region: &mut FeatureLevel<'_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let direction = random.next_float() * std::f32::consts::PI;
        let spread_xz = config.size as f32 / 8.0;
        let max_radius = ((config.size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
        let direction = f64::from(direction);
        let spread_xz_f64 = f64::from(spread_xz);
        let x0 = f64::from(origin.x) + direction.sin() * spread_xz_f64;
        let x1 = f64::from(origin.x) - direction.sin() * spread_xz_f64;
        let z0 = f64::from(origin.z) + direction.cos() * spread_xz_f64;
        let z1 = f64::from(origin.z) - direction.cos() * spread_xz_f64;
        let y0 = f64::from(origin.y + random.next_int_bounded(3) - 2);
        let y1 = f64::from(origin.y + random.next_int_bounded(3) - 2);
        let x_start = origin.x - spread_xz.ceil() as i32 - max_radius;
        let y_start = origin.y - 2 - max_radius;
        let z_start = origin.z - spread_xz.ceil() as i32 - max_radius;
        let size_xz = 2 * (spread_xz.ceil() as i32 + max_radius);
        let size_y = 2 * (2 + max_radius);
        if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            for x in x_start..x_start + size_xz {
                for z in z_start..z_start + size_xz {
                    if y_start <= region.height_at(HeightmapKind::OceanFloorWg, x, z) {
                        return oracle_do_place_ore_26_4(
                            config, region, random, x0, x1, z0, z1, y0, y1, x_start, z_start,
                            size_xz,
                        );
                    }
                }
            }
            return false;
        }
        for x in x_start..=x_start + size_xz {
            for z in z_start..=z_start + size_xz {
                if y_start <= region.height_at(HeightmapKind::OceanFloorWg, x, z) {
                    let shape = OreShape {
                        x0,
                        x1,
                        z0,
                        z1,
                        y0,
                        y1,
                        x_start,
                        y_start,
                        z_start,
                        size_xz,
                        size_y,
                    };
                    return oracle_do_place_ore(config, region, random, &shape);
                }
            }
        }
        false
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the terrain pattern hash"
    )]
    fn pattern_state(x: i32, y: i32, z: i32, states: &[u16]) -> u16 {
        let mut v = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ (z as u64).wrapping_mul(0x1656_667B_19E3_7799);
        v ^= v >> 29;
        v = v.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        v ^= v >> 32;
        let slot = usize::try_from(v % 16).unwrap_or(0);
        let index = match slot {
            0..=4 => 0,
            5 | 6 => 1,
            7 => 2,
            8 => 3,
            9 => 4,
            10 => 5,
            11 => 6,
            12 => 7,
            13 => 8,
            14 => 9,
            _ => 10,
        };
        states[index]
    }

    /// Mixed stone-like terrain with air pockets over the band the placements
    /// reach, for a 5x5 chunk area, with the world-generation heightmaps stored
    /// (as the terrain step leaves them).
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    fn oracle_terrain(
        version: plank_data::GameVersion,
        dimension_name: &str,
    ) -> (
        rustc_hash::FxHashMap<plank_types::ChunkPos, crate::feature::level::ProtoChunk>,
        i32,
    ) {
        use plank_types::ChunkPos;
        use rustc_hash::FxHashMap;

        use crate::feature::level::ProtoChunk;

        let names = [
            "minecraft:stone",
            "minecraft:deepslate",
            "minecraft:tuff",
            "minecraft:granite",
            "minecraft:andesite",
            "minecraft:diorite",
            "minecraft:dirt",
            "minecraft:gravel",
            "minecraft:air",
            "minecraft:netherrack",
            "minecraft:blackstone",
        ];
        let states: Vec<u16> = names
            .iter()
            .map(|name| plank_data::blocks::default_state(name).unwrap())
            .collect();
        let dimension = plank_data::dimension::dimension_type(dimension_name).unwrap();
        let mut map = FxHashMap::default();
        let mut min_y = 0;
        for chunk_z in -2..=2 {
            for chunk_x in -2..=2 {
                let mut chunk = plank_world::Chunk::empty_for(
                    version,
                    ChunkPos::new(chunk_x, chunk_z),
                    dimension,
                    0,
                );
                min_y = chunk.min_y();
                let height = i32::try_from(chunk.height()).unwrap_or(0);
                let top = (min_y + 180).min(min_y + height);
                for y in min_y + 4..top {
                    let section_index = usize::try_from((y - min_y) >> 4).unwrap_or(0);
                    let local_y = usize::try_from((y - min_y) & 15).unwrap_or(0);
                    let section = chunk.section_mut(section_index).unwrap();
                    for local_z in 0..16usize {
                        for local_x in 0..16usize {
                            let world_x = chunk_x * 16 + i32::try_from(local_x).unwrap_or(0);
                            let world_z = chunk_z * 16 + i32::try_from(local_z).unwrap_or(0);
                            section.set_block(
                                local_x,
                                local_y,
                                local_z,
                                pattern_state(world_x, y, world_z, &states),
                            );
                        }
                    }
                }
                chunk.prime_heightmaps(&[
                    HeightmapKind::WorldSurfaceWg,
                    HeightmapKind::OceanFloorWg,
                ]);
                map.insert(ChunkPos::new(chunk_x, chunk_z), ProtoChunk::new(chunk));
            }
        }
        (map, min_y)
    }

    fn block_in(
        map: &rustc_hash::FxHashMap<plank_types::ChunkPos, crate::feature::level::ProtoChunk>,
        x: i32,
        y: i32,
        z: i32,
    ) -> u16 {
        let chunk_pos = plank_types::ChunkPos::new(x >> 4, z >> 4);
        map.get(&chunk_pos).map_or(0, |proto| {
            proto.chunk.block(
                usize::try_from(x & 15).unwrap_or(0),
                y,
                usize::try_from(z & 15).unwrap_or(0),
            )
        })
    }

    /// Every configured ore (and scattered ore) feature of both game versions,
    /// placed on mixed terrain in both dimensions over several seeds and
    /// positions (interior, negative and chunk-border origins), through the
    /// live placement and through the unchanged oracle above: the return value,
    /// the random state after the call and every block around the origin must
    /// agree.
    #[test]
    fn ore_placement_matches_the_unchanged_oracle_for_every_configured_ore() {
        use plank_data::{GameVersion, game_data};
        use plank_types::ChunkPos;
        use rustc_hash::FxHashMap;

        use crate::feature::level::ProtoChunk;

        plank_mojang::testing::install_templates().expect("official server jar");
        let mut placed_true = 0usize;
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            game_data::with_version(version, || {
                let mut configs: Vec<(String, bool, OreConfig)> = Vec::new();
                for (id, source) in plank_data::worldgen::current_tables().features {
                    let value: Value = serde_json::from_str(source).expect("feature table");
                    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
                    if kind == "minecraft:ore" || kind == "minecraft:scattered_ore" {
                        let scattered = kind == "minecraft:scattered_ore";
                        configs.push((
                            (*id).to_owned(),
                            scattered,
                            OreConfig::decode(&value).expect("ore config"),
                        ));
                    }
                }
                assert!(configs.len() >= 30, "ore configs found: {}", configs.len());
                for dimension_name in ["minecraft:overworld", "minecraft:the_nether"] {
                    let (terrain, min_y) = oracle_terrain(version, dimension_name);
                    let sea_level = if dimension_name.ends_with("nether") {
                        32
                    } else {
                        63
                    };
                    let origins = [
                        BlockPos::new(8, min_y + 70, 8),
                        BlockPos::new(-8, min_y + 34, -8),
                        BlockPos::new(0, min_y + 118, -1),
                        BlockPos::new(-1, min_y + 70, 16),
                    ];
                    for (id, scattered, config) in &configs {
                        for origin in origins {
                            for seed in [0i64, 424_242] {
                                let run = |oracle: bool| {
                                    let mut chunks: FxHashMap<ChunkPos, ProtoChunk> =
                                        terrain.clone();
                                    let center = origin.chunk();
                                    let fallback = |_: i32, _: i32, _: i32| 0;
                                    let mut level = FeatureLevel::new(
                                        &mut chunks,
                                        center,
                                        seed,
                                        sea_level,
                                        &fallback,
                                    );
                                    let mut random = Random::legacy(seed);
                                    let placed = match (oracle, *scattered) {
                                        (true, true) => oracle_place_scattered(
                                            config,
                                            &mut level,
                                            &mut random,
                                            origin,
                                        ),
                                        (true, false) => oracle_place_ore(
                                            config,
                                            &mut level,
                                            &mut random,
                                            origin,
                                        ),
                                        (false, true) => place_scattered_ore(
                                            config,
                                            &mut level,
                                            &mut random,
                                            origin,
                                        ),
                                        (false, false) => {
                                            place_ore(config, &mut level, &mut random, origin)
                                        }
                                    };
                                    drop(level);
                                    (placed, random, chunks)
                                };
                                let (placed_new, random_new, chunks_new) = run(false);
                                let (placed_old, random_old, chunks_old) = run(true);
                                assert_eq!(
                                    placed_new, placed_old,
                                    "{id} at {origin:?} seed {seed}"
                                );
                                assert_eq!(
                                    random_new, random_old,
                                    "{id} at {origin:?} seed {seed}"
                                );
                                if placed_new && !scattered {
                                    placed_true += 1;
                                }
                                for x in origin.x - 18..=origin.x + 18 {
                                    for z in origin.z - 18..=origin.z + 18 {
                                        for y in origin.y - 18..=origin.y + 18 {
                                            let (new_state, old_state) = (
                                                block_in(&chunks_new, x, y, z),
                                                block_in(&chunks_old, x, y, z),
                                            );
                                            assert_eq!(
                                                new_state, old_state,
                                                "{id} at {origin:?} seed {seed} block ({x}, {y}, {z})"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }
        assert!(placed_true >= 50, "placements that placed: {placed_true}");
    }

    /// The integer Y bounds agree with the f64 form over the reachable ranges:
    /// centres built exactly as placement builds them (every configured ore
    /// size, integer endpoints over the build heights, f32 steps), remainders
    /// on a grid, at exact squares, a few ulps either side of the values that
    /// put a bound on an integer, tiny and subnormal remainders, and random
    /// bit patterns. The integer path must actually be taken for the generic
    /// cases, not only the fallback.
    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss
    )]
    fn ore_y_bounds_match_the_f64_form_over_the_real_ranges() {
        fn reference(center_y: f64, remaining: f64, lowest_y: i32, highest_y: i32) -> (i32, i32) {
            let half_span = remaining.sqrt();
            let y_low = ((center_y - 0.5 - half_span).floor() as i32 + 1).max(lowest_y);
            let y_high = ((center_y - 0.5 + half_span).ceil() as i32 - 1).min(highest_y);
            (y_low, y_high)
        }
        let clamps = [(-64, 319), (0, 255), (-64, -64), (37, 38)];
        let mut checked_int = 0usize;
        let mut checked = 0usize;
        let mut check = |center_y: f64, remaining: f64| {
            for &(lowest_y, highest_y) in &clamps {
                assert_eq!(
                    ore_y_bounds(center_y, remaining, lowest_y, highest_y),
                    reference(center_y, remaining, lowest_y, highest_y),
                    "center_y={center_y} remaining={remaining} clamps=({lowest_y}, {highest_y})"
                );
                if ore_y_bounds_int(center_y, remaining, lowest_y, highest_y).is_some() {
                    checked_int += 1;
                }
                checked += 1;
            }
        };
        // Reachable centres and a remainder grid.
        let mut remainders: Vec<f64> = (1..=80).map(|j| f64::from(j) * 0.25).collect();
        remainders.extend((1..=36).map(|k| {
            let root = f64::from(k) / 8.0;
            root * root
        }));
        remainders.extend([
            2f64.powi(-40),
            2f64.powi(-55),
            2f64.powi(-70),
            1e-300,
            5e-324,
            64.0,
            20.25,
        ]);
        let mut origins: Vec<i32> = (-64..=320).step_by(29).collect();
        origins.extend([-64, -63, -1, 0, 1, 319, 320]);
        let mut centers: Vec<f64> = Vec::new();
        for size in [2i32, 3, 4, 7, 8, 9, 10, 12, 14, 17, 20, 33, 64] {
            for &origin_y in &origins {
                for offset0 in -2..=0 {
                    for offset1 in -2..=0 {
                        for index in 0..size {
                            let step = index as f32 / size as f32;
                            let center_y = lerp(
                                f64::from(step),
                                f64::from(origin_y + offset0),
                                f64::from(origin_y + offset1),
                            );
                            centers.push(center_y);
                        }
                    }
                }
            }
        }
        for &center_y in &centers {
            for &remaining in &remainders {
                check(center_y, remaining);
            }
        }
        // Near-boundary remainders: the exact bound sits on an integer, with
        // the remainder perturbed a few ulps either way.
        for &center_y in centers.iter().step_by(977) {
            let a = center_y - 0.5;
            let fraction = a - a.floor();
            for integer in -2..=10 {
                let root = f64::from(integer) - fraction;
                let base = root * root;
                for delta in -3i64..=3 {
                    let bits = (base.to_bits() as i64).saturating_add(delta);
                    if bits > 0 {
                        check(center_y, f64::from_bits(bits as u64));
                    }
                }
                let neg_root = f64::from(integer) + fraction;
                check(center_y, neg_root * neg_root);
            }
        }
        // Random bit patterns over the whole normal range, with reachable
        // centres from a splitmix64 stream.
        let mut state = 0x1234_5678_9abc_def0u64;
        let mut next = move || {
            state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        for _ in 0..50_000 {
            let exponent_field = 950 + next() % 80;
            let bits = (exponent_field << 52) | (next() & ((1u64 << 52) - 1));
            let remaining = f64::from_bits(bits);
            let origin_y = -512 + i32::try_from(next() % 2561).unwrap_or(0);
            let step = f32::from_bits((next() % 0x3f80_0000) as u32);
            let center_y = lerp(
                f64::from(step),
                f64::from(origin_y),
                f64::from(origin_y + (next() % 5) as i32 - 2),
            );
            check(center_y, remaining);
        }
        assert!(checked > 1_000_000, "checked {checked}");
        assert!(
            checked_int > 100_000,
            "integer path taken {checked_int} times"
        );
    }

    /// A block match ignores the state's properties, as the old index comparison did.
    #[test]
    fn block_rules_compare_block_indices() {
        let target = plank_data::blocks::default_state("minecraft:oak_log").unwrap();
        let rule = RuleTest::Block(plank_data::blocks::block_index(target));
        for state in
            (0..plank_data::blocks::STATE_COUNT).filter_map(|state| u16::try_from(state).ok())
        {
            let expected =
                plank_data::blocks::block_index(state) == plank_data::blocks::block_index(target);
            assert_eq!(rule.matches(state, 0), expected, "state {state}");
        }
    }
}
