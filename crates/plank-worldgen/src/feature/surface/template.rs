//! Structure templates as configured features place them (`StructureTemplate.placeInWorld`):
//! the compact templates of `plank_data::worldgen::structure_template`, rotation, the
//! processors those features use (block rot, rules with block entity modifiers, protected
//! blocks), waterlogging and the shape updates at the template's edge.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::Value;

use plank_game::fluids::state::fluid_state;
use plank_game::loot::random::{LegacyRandom, RandomSource};
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::blockset::{BlockSet, block_index};
use super::super::level::{FeatureLevel, UPDATE_KNOWN_SHAPE, offset, step};
use super::super::provider::{block_state, property, with_property};
use super::super::{FeatureError, invalid};
use crate::random::{Random, positional_seed};

/// One block of a template, in template coordinates.
#[derive(Debug, Clone)]
struct TemplateBlock {
    pos: (i32, i32, i32),
    state: u16,
    /// The block entity data, when the template block carries one.
    nbt: Option<BlockEntityData>,
}

/// The part of a template block entity's NBT features act on: the loot table a rule
/// processor appends (`AppendLoot`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct BlockEntityData {
    loot: Option<(String, i64)>,
}

/// A structure template with a single palette, its blocks in vanilla's placement order (full
/// blocks, then the others, then block entities; each by y, x, z).
#[derive(Debug)]
pub(super) struct Template {
    size: (i32, i32, i32),
    blocks: Vec<TemplateBlock>,
}

/// The template `id`, decoded once.
pub(super) fn template(id: &str) -> Result<Arc<Template>, FeatureError> {
    static CACHE: OnceLock<Mutex<BTreeMap<String, Arc<Template>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    if let Some(found) = cache.lock().ok().and_then(|map| map.get(id).cloned()) {
        return Ok(found);
    }
    let source = plank_data::worldgen::structure_template(id)
        .ok_or_else(|| invalid(format!("unknown structure template '{id}'")))?;
    let value: Value =
        serde_json::from_str(source).map_err(|error| invalid(format!("{id}: {error}")))?;
    let template = Arc::new(Template::decode(&value).map_err(|error| FeatureError {
        message: format!("{id}: {}", error.message),
        ..error
    })?);
    if let Ok(mut map) = cache.lock() {
        map.insert(id.to_owned(), Arc::clone(&template));
    }
    Ok(template)
}

/// The characters of a template grid cell: printable ASCII without `"` and `\`; the first
/// means "no block".
const GRID_ALPHABET: &[u8] =
    b" !#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[]^_`abcdefghijklmnopqrstuvwxyz{|}~";

impl Template {
    fn decode(value: &Value) -> Result<Self, FeatureError> {
        let triple = |value: &Value| -> Option<(i32, i32, i32)> {
            let values = value.as_array()?;
            let get = |index: usize| -> Option<i32> {
                values
                    .get(index)?
                    .as_i64()
                    .and_then(|v| i32::try_from(v).ok())
            };
            Some((get(0)?, get(1)?, get(2)?))
        };
        let size = value
            .get("size")
            .and_then(triple)
            .ok_or_else(|| invalid("template without size"))?;
        let palette = value
            .get("palettes")
            .and_then(Value::as_array)
            .and_then(|palettes| palettes.first())
            .and_then(Value::as_array)
            .ok_or_else(|| invalid("template without palettes"))?
            .iter()
            .map(|entry| block_state(entry).ok_or_else(|| invalid("invalid palette state")))
            .collect::<Result<Vec<_>, _>>()?;
        let grid = value
            .get("grid")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("template without grid"))?
            .as_bytes();
        let cells = usize::try_from(size.0)
            .ok()
            .zip(usize::try_from(size.1).ok())
            .zip(usize::try_from(size.2).ok())
            .map(|((x, y), z)| (x, y, z))
            .ok_or_else(|| invalid("negative template size"))?;
        let (sx, sy, sz) = cells;
        let width = match grid.len().checked_div(sx * sy * sz) {
            Some(width @ (1 | 2)) if grid.len() == sx * sy * sz * width => width,
            _ => return Err(invalid("template grid does not match its size")),
        };
        let digit = |byte: u8| -> Option<usize> {
            GRID_ALPHABET
                .iter()
                .position(|&candidate| candidate == byte)
        };
        let mut with_entity = BTreeSet::new();
        for block in value
            .get("block_entities")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
        {
            with_entity.insert(triple(block).ok_or_else(|| invalid("invalid block entity"))?);
        }
        let mut full = Vec::new();
        let mut other = Vec::new();
        let mut entities = Vec::new();
        for y in 0..sy {
            for z in 0..sz {
                for x in 0..sx {
                    let cell = (y * sz + z) * sx + x;
                    let at = &grid[cell * width..(cell + 1) * width];
                    let code = at.iter().try_fold(0usize, |acc, &byte| {
                        Some(acc * GRID_ALPHABET.len() + digit(byte)?)
                    });
                    let code = code.ok_or_else(|| invalid("invalid template grid cell"))?;
                    let Some(index) = code.checked_sub(1) else {
                        continue;
                    };
                    let state = *palette
                        .get(index)
                        .ok_or_else(|| invalid("invalid template block state"))?;
                    let pos = (
                        i32::try_from(x).unwrap_or(0),
                        i32::try_from(y).unwrap_or(0),
                        i32::try_from(z).unwrap_or(0),
                    );
                    let nbt = with_entity.contains(&pos).then(BlockEntityData::default);
                    let entry = TemplateBlock { pos, state, nbt };
                    if entry.nbt.is_some() {
                        entities.push(entry);
                    } else if is_full_block(state) {
                        full.push(entry);
                    } else {
                        other.push(entry);
                    }
                }
            }
        }
        for list in [&mut full, &mut other, &mut entities] {
            list.sort_by_key(|block| (block.pos.1, block.pos.0, block.pos.2));
        }
        full.extend(other);
        full.extend(entities);
        Ok(Self { size, blocks: full })
    }

    /// `getSize(rotation)`.
    pub(super) fn size(&self, rotation: Rotation) -> (i32, i32, i32) {
        match rotation {
            Rotation::Clockwise90 | Rotation::Counterclockwise90 => {
                (self.size.2, self.size.1, self.size.0)
            }
            _ => self.size,
        }
    }

    /// `getSize()`.
    pub(super) fn raw_size(&self) -> (i32, i32, i32) {
        self.size
    }
}

/// `!hasDynamicShape() && isCollisionShapeFullBlock`.
fn is_full_block(state: u16) -> bool {
    plank_data::physics::state(state)
        .is_some_and(|physics| physics.dynamic == 0 && physics.full_collision)
}

/// `Rotation`, in vanilla's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Rotation {
    None,
    Clockwise90,
    Clockwise180,
    Counterclockwise90,
}

impl Rotation {
    /// Every rotation, in `Rotation.values()` order.
    pub(super) const ALL: [Self; 4] = [
        Self::None,
        Self::Clockwise90,
        Self::Clockwise180,
        Self::Counterclockwise90,
    ];

    /// The codec name.
    pub(super) fn decode(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "clockwise_90" => Self::Clockwise90,
            "180" => Self::Clockwise180,
            "counterclockwise_90" => Self::Counterclockwise90,
            _ => return None,
        })
    }

    /// `getRandom(random)`.
    pub(super) fn random(random: &mut Random) -> Self {
        Self::ALL[usize::try_from(random.next_int_bounded(4)).unwrap_or(0)]
    }

    /// `rotate(direction)` for a horizontal direction (vertical ones are unchanged).
    pub(super) fn rotate_direction(self, direction: Direction) -> Direction {
        if matches!(direction, Direction::Up | Direction::Down) {
            return direction;
        }
        match self {
            Self::None => direction,
            Self::Clockwise90 => clockwise(direction),
            Self::Clockwise180 => direction.opposite(),
            Self::Counterclockwise90 => clockwise(clockwise(clockwise(direction))),
        }
    }

    /// `StructureTemplate.transform(pos, Mirror.NONE, rotation, BlockPos.ZERO)`.
    fn transform(self, (x, y, z): (i32, i32, i32)) -> (i32, i32, i32) {
        match self {
            Self::None => (x, y, z),
            Self::Clockwise90 => (-z, y, x),
            Self::Clockwise180 => (-x, y, -z),
            Self::Counterclockwise90 => (z, y, -x),
        }
    }

    /// `BlockState.rotate(rotation)` for the properties template blocks use: pillar axes and
    /// horizontal facings.
    fn rotate_state(self, state: u16) -> u16 {
        if self == Self::None {
            return state;
        }
        let mut state = state;
        if matches!(self, Self::Clockwise90 | Self::Counterclockwise90) {
            match property(state, "axis") {
                Some("x") => state = with_property(state, "axis", "z"),
                Some("z") => state = with_property(state, "axis", "x"),
                _ => {}
            }
        }
        if let Some(facing) = property(state, "facing").and_then(super::super::predicate::direction)
            && !matches!(facing, Direction::Up | Direction::Down)
        {
            state = with_property(
                state,
                "facing",
                direction_name(self.rotate_direction(facing)),
            );
        }
        state
    }
}

fn clockwise(direction: Direction) -> Direction {
    match direction {
        Direction::North => Direction::East,
        Direction::East => Direction::South,
        Direction::South => Direction::West,
        Direction::West => Direction::North,
        other => other,
    }
}

fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

/// `getZeroPositionWithTransform(zeroPos, Mirror.NONE, rotation, sizeX, sizeZ)`.
pub(super) fn zero_position(zero: BlockPos, rotation: Rotation, size: (i32, i32, i32)) -> BlockPos {
    let (sx, sz) = (size.0 - 1, size.2 - 1);
    match rotation {
        Rotation::Counterclockwise90 => offset(zero, 0, 0, sx),
        Rotation::Clockwise90 => offset(zero, sz, 0, 0),
        Rotation::Clockwise180 => offset(zero, sx, 0, sz),
        Rotation::None => zero,
    }
}

/// A `BoundingBox` (inclusive bounds).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct BoundingBox {
    pub(super) min: (i32, i32, i32),
    pub(super) max: (i32, i32, i32),
}

impl BoundingBox {
    fn contains(&self, pos: BlockPos) -> bool {
        pos.x >= self.min.0
            && pos.x <= self.max.0
            && pos.z >= self.min.2
            && pos.z <= self.max.2
            && pos.y >= self.min.1
            && pos.y <= self.max.1
    }

    /// `forAllCorners`, in vanilla's order.
    pub(super) fn corners(&self) -> [BlockPos; 8] {
        let (a, b) = (self.min, self.max);
        [
            BlockPos::new(b.0, b.1, b.2),
            BlockPos::new(a.0, b.1, b.2),
            BlockPos::new(b.0, a.1, b.2),
            BlockPos::new(a.0, a.1, b.2),
            BlockPos::new(b.0, b.1, a.2),
            BlockPos::new(a.0, b.1, a.2),
            BlockPos::new(b.0, a.1, a.2),
            BlockPos::new(a.0, a.1, a.2),
        ]
    }
}

/// `getBoundingBox(position, rotation, BlockPos.ZERO, Mirror.NONE)`.
pub(super) fn bounding_box(
    template: &Template,
    rotation: Rotation,
    position: BlockPos,
) -> BoundingBox {
    let (sx, sy, sz) = template.size;
    let a = rotation.transform((0, 0, 0));
    let b = rotation.transform((sx - 1, sy - 1, sz - 1));
    BoundingBox {
        min: (
            a.0.min(b.0) + position.x,
            a.1.min(b.1) + position.y,
            a.2.min(b.2) + position.z,
        ),
        max: (
            a.0.max(b.0) + position.x,
            a.1.max(b.1) + position.y,
            a.2.max(b.2) + position.z,
        ),
    }
}

// ---------------------------------------------------------------------------------------------
// Processors

/// A structure processor of the kinds feature processor lists use.
#[derive(Debug, Clone)]
pub(super) enum Processor {
    /// `block_rot`: drops each (rottable) block unless a draw stays within `integrity`.
    BlockRot {
        rottable: Option<BlockSet>,
        integrity: f32,
    },
    /// `rule`: the first matching rule replaces the block.
    Rule(Vec<ProcessorRule>),
    /// `protected_blocks`: never replaces these blocks in the world.
    Protected(BlockSet),
}

/// One rule of a rule processor (`ProcessorRule`, position predicate always true).
#[derive(Debug, Clone)]
pub(super) struct ProcessorRule {
    input: RuleTest,
    location: RuleTest,
    output: u16,
    modifier: Modifier,
}

/// `RuleBlockEntityModifier`.
#[derive(Debug, Clone)]
enum Modifier {
    Passthrough,
    Clear,
    AppendLoot(String),
}

/// `RuleTest`.
#[derive(Debug, Clone)]
enum RuleTest {
    AlwaysTrue,
    Block(u32),
    State(u16),
    Tag(BlockSet),
    RandomBlock(u32, f32),
    RandomState(u16, f32),
}

impl RuleTest {
    #[allow(clippy::cast_possible_truncation, reason = "the codecs read floats")]
    fn decode(value: &Value) -> Result<Self, FeatureError> {
        let kind = value
            .get("predicate_type")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("rule test without predicate_type"))?;
        let block = |name: &str| {
            value
                .get(name)
                .and_then(Value::as_str)
                .and_then(super::super::blockset::block_named)
                .ok_or_else(|| invalid(format!("rule test without a valid {name}")))
        };
        let state = || {
            value
                .get("block_state")
                .and_then(block_state)
                .ok_or_else(|| invalid("rule test without a valid block_state"))
        };
        let probability = || {
            value
                .get("probability")
                .and_then(Value::as_f64)
                .map(|p| p as f32)
                .ok_or_else(|| invalid("rule test without probability"))
        };
        Ok(match kind {
            "minecraft:always_true" => Self::AlwaysTrue,
            "minecraft:block_match" => Self::Block(block("block")?),
            "minecraft:blockstate_match" => Self::State(state()?),
            "minecraft:tag_match" => Self::Tag(
                BlockSet::tag(
                    value
                        .get("tag")
                        .and_then(Value::as_str)
                        .ok_or_else(|| invalid("tag_match without tag"))?,
                )
                .map_err(|error| invalid(error.to_string()))?,
            ),
            "minecraft:random_block_match" => Self::RandomBlock(block("block")?, probability()?),
            "minecraft:random_blockstate_match" => Self::RandomState(state()?, probability()?),
            _ => return Err(invalid(format!("unsupported rule test '{kind}'"))),
        })
    }

    fn test(&self, state: u16, random: &mut LegacyRandom) -> bool {
        match self {
            Self::AlwaysTrue => true,
            Self::Block(block) => block_index(state) == *block,
            Self::State(target) => state == *target,
            Self::Tag(set) => set.contains(state),
            Self::RandomBlock(block, probability) => {
                block_index(state) == *block && random.next_float() < *probability
            }
            Self::RandomState(target, probability) => {
                state == *target && random.next_float() < *probability
            }
        }
    }
}

/// Decodes a processor list: a `minecraft:worldgen/processor_list` id, an inline
/// `{"processors": [...]}` or a bare list.
pub(super) fn decode_processors(value: &Value) -> Result<Vec<Processor>, FeatureError> {
    if let Some(id) = value.as_str() {
        let source = plank_data::worldgen::processor_list(id)
            .ok_or_else(|| invalid(format!("unknown processor list '{id}'")))?;
        let value: Value =
            serde_json::from_str(source).map_err(|error| invalid(format!("{id}: {error}")))?;
        return decode_processors(&value);
    }
    let list = value
        .get("processors")
        .unwrap_or(value)
        .as_array()
        .ok_or_else(|| invalid("processor list must be an array"))?;
    list.iter().map(decode_processor).collect()
}

#[allow(clippy::cast_possible_truncation, reason = "the codec reads a float")]
fn decode_processor(value: &Value) -> Result<Processor, FeatureError> {
    let kind = value
        .get("processor_type")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("processor without processor_type"))?;
    let set = |value: &Value| BlockSet::decode(value).map_err(|error| invalid(error.to_string()));
    Ok(match kind {
        "minecraft:block_rot" => Processor::BlockRot {
            rottable: value.get("rottable_blocks").map(set).transpose()?,
            integrity: value
                .get("integrity")
                .and_then(Value::as_f64)
                .ok_or_else(|| invalid("block_rot without integrity"))?
                as f32,
        },
        "minecraft:protected_blocks" => Processor::Protected(set(value
            .get("value")
            .ok_or_else(|| invalid("protected_blocks without value"))?)?),
        "minecraft:rule" => Processor::Rule(
            value
                .get("rules")
                .and_then(Value::as_array)
                .ok_or_else(|| invalid("rule processor without rules"))?
                .iter()
                .map(decode_rule)
                .collect::<Result<_, _>>()?,
        ),
        _ => return Err(invalid(format!("unsupported structure processor '{kind}'"))),
    })
}

fn decode_rule(value: &Value) -> Result<ProcessorRule, FeatureError> {
    if let Some(position) = value.get("position_predicate")
        && position.get("predicate_type").and_then(Value::as_str) != Some("minecraft:always_true")
    {
        return Err(invalid("unsupported rule position predicate"));
    }
    let modifier = match value.get("block_entity_modifier") {
        None => Modifier::Passthrough,
        Some(modifier) => match modifier.get("type").and_then(Value::as_str) {
            Some("minecraft:passthrough") => Modifier::Passthrough,
            Some("minecraft:clear") => Modifier::Clear,
            Some("minecraft:append_loot") => Modifier::AppendLoot(
                modifier
                    .get("loot_table")
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid("append_loot without loot_table"))?
                    .to_owned(),
            ),
            other => {
                return Err(invalid(format!(
                    "unsupported block entity modifier {other:?}"
                )));
            }
        },
    };
    Ok(ProcessorRule {
        input: RuleTest::decode(
            value
                .get("input_predicate")
                .ok_or_else(|| invalid("rule without input_predicate"))?,
        )?,
        location: RuleTest::decode(
            value
                .get("location_predicate")
                .ok_or_else(|| invalid("rule without location_predicate"))?,
        )?,
        output: value
            .get("output_state")
            .and_then(block_state)
            .ok_or_else(|| invalid("rule without a valid output_state"))?,
        modifier,
    })
}

/// A block on its way into the world (`StructureBlockInfo`).
#[derive(Debug, Clone)]
struct BlockInfo {
    pos: BlockPos,
    state: u16,
    nbt: Option<BlockEntityData>,
}

impl Processor {
    /// `processBlock`; `None` drops the block.
    fn process(
        &self,
        level: &FeatureLevel<'_>,
        random: &mut Random,
        info: BlockInfo,
    ) -> Option<BlockInfo> {
        match self {
            Self::BlockRot {
                rottable,
                integrity,
            } => {
                let applies = rottable.as_ref().is_none_or(|set| set.contains(info.state));
                if applies && random.next_float() > *integrity {
                    None
                } else {
                    Some(info)
                }
            }
            Self::Rule(rules) => {
                let mut rule_random =
                    LegacyRandom::new(positional_seed(info.pos.x, info.pos.y, info.pos.z));
                let world = level.block(info.pos);
                for rule in rules {
                    if rule.input.test(info.state, &mut rule_random)
                        && rule.location.test(world, &mut rule_random)
                    {
                        let nbt = match &rule.modifier {
                            Modifier::Passthrough => info.nbt,
                            Modifier::Clear => Some(BlockEntityData::default()),
                            Modifier::AppendLoot(table) => Some(BlockEntityData {
                                loot: Some((table.clone(), rule_random.next_long())),
                            }),
                        };
                        return Some(BlockInfo {
                            pos: info.pos,
                            state: rule.output,
                            nbt,
                        });
                    }
                }
                Some(info)
            }
            Self::Protected(set) => (!set.contains(level.block(info.pos))).then_some(info),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Placement

/// What `StructurePlaceSettings` holds for feature placements (no mirror, pivot at zero,
/// waterlogging applied, shapes updated, the feature's random).
#[derive(Debug)]
pub(super) struct PlaceSettings<'p> {
    pub(super) rotation: Rotation,
    pub(super) bounds: Option<BoundingBox>,
    pub(super) processors: &'p [Processor],
}

/// `placeInWorld(level, position, position, settings, random, flags)`.
#[allow(
    clippy::too_many_lines,
    reason = "mirrors the vanilla method step by step"
)]
pub(super) fn place_in_world(
    level: &mut FeatureLevel<'_>,
    template: &Template,
    position: BlockPos,
    settings: &PlaceSettings<'_>,
    random: &mut Random,
    flags: u32,
) -> bool {
    // `getRandomPalette`: one palette, still drawn from the settings' random.
    let _ = random.next_int_bounded(1);
    let (sx, sy, sz) = template.size;
    if template.blocks.is_empty() || sx < 1 || sy < 1 || sz < 1 {
        return false;
    }
    let processed = process_blocks(level, template, position, settings, random);
    let known = barrier();
    let mut placed: Vec<BlockPos> = Vec::with_capacity(processed.len());
    let mut to_fill: Vec<BlockPos> = Vec::new();
    let mut locked: Vec<BlockPos> = Vec::new();
    let (mut min, mut max) = (
        (i32::MAX, i32::MAX, i32::MAX),
        (i32::MIN, i32::MIN, i32::MIN),
    );
    for info in processed {
        let pos = info.pos;
        if settings.bounds.is_some_and(|bounds| !bounds.contains(pos)) {
            continue;
        }
        let previous_fluid = fluid_state(level.block(pos));
        let state = settings.rotation.rotate_state(info.state);
        if info.nbt.is_some() {
            level.set_block(pos, known, 820);
        }
        if !level.set_block(pos, state, flags) {
            continue;
        }
        min = (min.0.min(pos.x), min.1.min(pos.y), min.2.min(pos.z));
        max = (max.0.max(pos.x), max.1.max(pos.y), max.2.max(pos.z));
        placed.push(pos);
        if let Some(nbt) = &info.nbt
            && let Some((table, seed)) = &nbt.loot
            && let Some(entity) = level.block_entity_mut(pos)
        {
            entity.nbt.insert("LootTable", table.clone());
            entity.nbt.insert("LootTableSeed", *seed);
        }
        if fluid_state(state).is_source() {
            locked.push(pos);
        } else if is_liquid_container(state) {
            place_liquid(level, pos, state, previous_fluid.fluid);
            if !previous_fluid.is_source() {
                to_fill.push(pos);
            }
        }
    }
    let mut filled = true;
    while filled && !to_fill.is_empty() {
        filled = false;
        let mut index = 0;
        while index < to_fill.len() {
            let pos = to_fill[index];
            let mut fluid = fluid_state(level.block(pos));
            for direction in [
                Direction::Up,
                Direction::North,
                Direction::East,
                Direction::South,
                Direction::West,
            ] {
                if fluid.is_source() {
                    break;
                }
                let neighbor = step(pos, direction);
                let neighbor_fluid = fluid_state(level.block(neighbor));
                if neighbor_fluid.is_source() && !locked.contains(&neighbor) {
                    fluid = neighbor_fluid;
                }
            }
            if fluid.is_source() {
                let state = level.block(pos);
                if is_liquid_container(state) {
                    place_liquid(level, pos, state, fluid.fluid);
                    filled = true;
                    to_fill.remove(index);
                    continue;
                }
            }
            index += 1;
        }
    }
    if min.0 <= max.0 {
        update_shape_at_edge(level, flags, &placed, min, max);
        for &pos in &placed {
            let state = level.block(pos);
            let new_state = update_from_neighbour_shapes(level, state, pos);
            if state != new_state {
                level.set_block(pos, new_state, (flags & !1) | UPDATE_KNOWN_SHAPE);
            }
        }
    }
    true
}

fn barrier() -> u16 {
    static STATE: OnceLock<u16> = OnceLock::new();
    *STATE.get_or_init(|| plank_data::blocks::default_state("minecraft:barrier").unwrap_or(0))
}

/// `processBlockInfos`: transforms each block into the world and runs the processors.
fn process_blocks(
    level: &FeatureLevel<'_>,
    template: &Template,
    position: BlockPos,
    settings: &PlaceSettings<'_>,
    random: &mut Random,
) -> Vec<BlockInfo> {
    let mut out = Vec::with_capacity(template.blocks.len());
    for block in &template.blocks {
        let (x, y, z) = settings.rotation.transform(block.pos);
        let pos = offset(position, x, y, z);
        if settings.bounds.is_some_and(|bounds| !bounds.contains(pos)) {
            continue;
        }
        let mut info = Some(BlockInfo {
            pos,
            state: block.state,
            nbt: block.nbt.clone(),
        });
        for processor in settings.processors {
            let Some(current) = info else { break };
            info = processor.process(level, random, current);
        }
        if let Some(info) = info {
            out.push(info);
        }
    }
    out
}

/// Whether the block of `state` is a `LiquidBlockContainer` that can take water (the
/// waterloggable blocks).
fn is_liquid_container(state: u16) -> bool {
    property(state, "waterlogged").is_some()
}

/// `SimpleWaterloggedBlock.placeLiquid`: a dry block in a water source becomes waterlogged and
/// schedules its water tick.
fn place_liquid(level: &mut FeatureLevel<'_>, pos: BlockPos, state: u16, fluid: u32) {
    if property(state, "waterlogged") == Some("false") && fluid == plank_game::fluids::WATER {
        level.set_block(pos, with_property(state, "waterlogged", "true"), 3);
        level.schedule_fluid_tick(pos, plank_game::fluids::WATER, WATER_DELAY);
    }
}

const WATER_DELAY: i32 = 5;
const LAVA_DELAY: i32 = 30;
const FALL_DELAY: i32 = 2;

/// `updateShapeAtEdge`: every face between a placed block and a position outside the placed
/// set updates both blocks' shapes (faces walked as `DiscreteVoxelShape.forAllFaces`).
fn update_shape_at_edge(
    level: &mut FeatureLevel<'_>,
    flags: u32,
    placed: &[BlockPos],
    min: (i32, i32, i32),
    max: (i32, i32, i32),
) {
    let size = (max.0 - min.0 + 1, max.1 - min.1 + 1, max.2 - min.2 + 1);
    let index = |x: i32, y: i32, z: i32| -> usize {
        usize::try_from((x * size.1 + y) * size.2 + z).unwrap_or(0)
    };
    let mut full = vec![false; usize::try_from(size.0 * size.1 * size.2).unwrap_or(0)];
    for pos in placed {
        full[index(pos.x - min.0, pos.y - min.1, pos.z - min.2)] = true;
    }
    let is_full = |x: i32, y: i32, z: i32| full[index(x, y, z)];
    let mut faces: Vec<(Direction, i32, i32, i32)> = Vec::new();
    // Along z (a = x, b = y), then along y (a = z, b = x), then along x (a = y, b = z).
    for a in 0..size.0 {
        for b in 0..size.1 {
            walk_line(
                size.2,
                |c| is_full(a, b, c),
                |c, positive| {
                    faces.push((
                        if positive {
                            Direction::South
                        } else {
                            Direction::North
                        },
                        a,
                        b,
                        c,
                    ));
                },
            );
        }
    }
    for a in 0..size.2 {
        for b in 0..size.0 {
            walk_line(
                size.1,
                |c| is_full(b, c, a),
                |c, positive| {
                    faces.push((
                        if positive {
                            Direction::Up
                        } else {
                            Direction::Down
                        },
                        b,
                        c,
                        a,
                    ));
                },
            );
        }
    }
    for a in 0..size.1 {
        for b in 0..size.2 {
            walk_line(
                size.0,
                |c| is_full(c, a, b),
                |c, positive| {
                    faces.push((
                        if positive {
                            Direction::East
                        } else {
                            Direction::West
                        },
                        c,
                        a,
                        b,
                    ));
                },
            );
        }
    }
    let edge_flags = flags & !1;
    for (direction, x, y, z) in faces {
        let pos = BlockPos::new(min.0 + x, min.1 + y, min.2 + z);
        let neighbor = step(pos, direction);
        let state = level.block(pos);
        let neighbor_state = level.block(neighbor);
        let new_state = update_shape(level, state, pos, direction, neighbor, neighbor_state);
        if state != new_state {
            level.set_block(pos, new_state, edge_flags);
        }
        let new_neighbor = update_shape(
            level,
            neighbor_state,
            neighbor,
            direction.opposite(),
            pos,
            new_state,
        );
        if neighbor_state != new_neighbor {
            level.set_block(neighbor, new_neighbor, edge_flags);
        }
    }
}

/// One line of `forAllAxisFaces`: a negative face where a run of full cells starts, a positive
/// face where it ends.
fn walk_line(length: i32, full: impl Fn(i32) -> bool, mut face: impl FnMut(i32, bool)) {
    let mut last = false;
    for c in 0..=length {
        let current = c != length && full(c);
        if !last && current {
            face(c, false);
        }
        if last && !current {
            face(c - 1, true);
        }
        last = current;
    }
}

/// `Block.updateFromNeighbourShapes`: the state after a shape update from each neighbour, in
/// `UPDATE_SHAPE_ORDER`.
fn update_from_neighbour_shapes(level: &mut FeatureLevel<'_>, state: u16, pos: BlockPos) -> u16 {
    let mut state = state;
    for direction in plank_game::world::UPDATE_SHAPE_ORDER {
        let neighbor = step(pos, direction);
        let neighbor_state = level.block(neighbor);
        state = update_shape(level, state, pos, direction, neighbor, neighbor_state);
    }
    state
}

/// `BlockState.updateShape` during world generation: the ticks the blocks around templates
/// schedule (liquids, waterlogged blocks, falling and brushable blocks) go to the proto chunk;
/// the new state comes from the game's block families.
fn update_shape(
    level: &mut FeatureLevel<'_>,
    state: u16,
    pos: BlockPos,
    direction: Direction,
    neighbor_pos: BlockPos,
    neighbor_state: u16,
) -> u16 {
    let name = plank_data::blocks::block_of_state(state).map_or("", |block| block.name);
    match name {
        "minecraft:water" | "minecraft:lava" => {
            let fluid = fluid_state(state);
            if fluid.is_source() || fluid_state(neighbor_state).is_source() {
                let delay = if fluid.is_lava() {
                    LAVA_DELAY
                } else {
                    WATER_DELAY
                };
                level.schedule_fluid_tick(pos, fluid.fluid, delay);
            }
        }
        "minecraft:sand"
        | "minecraft:red_sand"
        | "minecraft:gravel"
        | "minecraft:suspicious_sand"
        | "minecraft:suspicious_gravel" => {
            level.schedule_block_tick(pos, block_index(state), FALL_DELAY);
        }
        _ => {}
    }
    if property(state, "waterlogged") == Some("true") {
        level.schedule_fluid_tick(pos, plank_game::fluids::WATER, WATER_DELAY);
    }
    let update = plank_game::blocks::ShapeUpdate {
        pos,
        state,
        direction,
        neighbor_pos,
        neighbor_state,
    };
    plank_game::blocks::families::update_shape(level, &update)
}
