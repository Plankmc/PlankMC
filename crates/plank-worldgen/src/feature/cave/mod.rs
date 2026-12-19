//! The `cave` family of configured features (M12 layer 6): lakes, springs, underwater magma,
//! speleothems (pointed dripstone and sulfur spikes, single and in clusters), large dripstone,
//! geodes and monster rooms.

mod crevasse;
mod geode;
mod lake;
mod monster_room;
mod speleothem;
mod spring;

use std::sync::{Arc, OnceLock};

use serde_json::{Map, Value};

use plank_data::physics;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::blockset::{BlockSet, block_index, block_named};
use super::config::FeatureKind;
use super::level::FeatureLevel;
use super::provider::{BlockStateProvider, FloatProvider, IntProvider, ProviderError};
use super::{FeatureError, Placer, Resolver, invalid};

/// Decodes the feature types of this family; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    _resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    let object = || {
        value
            .as_object()
            .ok_or_else(|| invalid(format!("{} must be an object", kind.id())))
    };
    Ok(Some(match kind {
        FeatureKind::Lake => Arc::new(lake::Lake::decode(object()?)?),
        FeatureKind::Spring => Arc::new(spring::Spring::decode(object()?)?),
        FeatureKind::UnderwaterMagma => Arc::new(spring::UnderwaterMagma::decode(object()?)?),
        FeatureKind::Speleothem => Arc::new(speleothem::Speleothem::decode(object()?)?),
        FeatureKind::SpeleothemCluster => {
            Arc::new(speleothem::SpeleothemCluster::decode(object()?)?)
        }
        FeatureKind::LargeDripstone | FeatureKind::LargeSpeleothem => {
            Arc::new(speleothem::LargeDripstone::decode(object()?)?)
        }
        FeatureKind::Crevasse => Arc::new(crevasse::Crevasse::decode(object()?)?),
        FeatureKind::Geode => Arc::new(geode::Geode::decode(object()?)?),
        FeatureKind::MonsterRoom => Arc::new(monster_room::MonsterRoom),
        _ => return Ok(None),
    }))
}

// ----- JSON helpers ------------------------------------------------------------------------

type Object = Map<String, Value>;

fn wrap(error: &ProviderError) -> FeatureError {
    invalid(error.to_string())
}

fn required<'a>(object: &'a Object, name: &str) -> Result<&'a Value, FeatureError> {
    object
        .get(name)
        .ok_or_else(|| invalid(format!("missing feature field '{name}'")))
}

fn int_field(object: &Object, name: &str, default: Option<i32>) -> Result<i32, FeatureError> {
    match object.get(name) {
        Some(value) => value
            .as_i64()
            .and_then(|value| i32::try_from(value).ok())
            .ok_or_else(|| invalid(format!("feature field '{name}' must be an int"))),
        None => default.ok_or_else(|| invalid(format!("missing feature field '{name}'"))),
    }
}

fn double_field(object: &Object, name: &str, default: Option<f64>) -> Result<f64, FeatureError> {
    match object.get(name) {
        Some(value) => value
            .as_f64()
            .ok_or_else(|| invalid(format!("feature field '{name}' must be a number"))),
        None => default.ok_or_else(|| invalid(format!("missing feature field '{name}'"))),
    }
}

/// A Java `float` field (the codec narrows the JSON number).
#[allow(clippy::cast_possible_truncation, reason = "Java's float narrowing")]
fn float_field(object: &Object, name: &str, default: Option<f32>) -> Result<f32, FeatureError> {
    match object.get(name) {
        Some(value) => value
            .as_f64()
            .map(|value| value as f32)
            .ok_or_else(|| invalid(format!("feature field '{name}' must be a number"))),
        None => default.ok_or_else(|| invalid(format!("missing feature field '{name}'"))),
    }
}

fn bool_field(object: &Object, name: &str, default: bool) -> Result<bool, FeatureError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_bool()
            .ok_or_else(|| invalid(format!("feature field '{name}' must be a boolean")))
    })
}

fn state_field(object: &Object, name: &str) -> Result<u16, FeatureError> {
    super::provider::block_state(required(object, name)?)
        .ok_or_else(|| invalid(format!("invalid block state in '{name}'")))
}

fn block_set_field(object: &Object, name: &str) -> Result<BlockSet, FeatureError> {
    BlockSet::decode(required(object, name)?).map_err(|error| wrap(&error))
}

fn provider_field(object: &Object, name: &str) -> Result<BlockStateProvider, FeatureError> {
    BlockStateProvider::decode(required(object, name)?).map_err(|error| wrap(&error))
}

fn int_provider_field(object: &Object, name: &str) -> Result<IntProvider, FeatureError> {
    IntProvider::decode(required(object, name)?).map_err(|error| wrap(&error))
}

fn float_provider_field(object: &Object, name: &str) -> Result<FloatProvider, FeatureError> {
    FloatProvider::decode(required(object, name)?).map_err(|error| wrap(&error))
}

/// `IntProvider.minInclusive()`.
fn int_min(provider: &IntProvider) -> i32 {
    match provider {
        IntProvider::Constant(value) => *value,
        IntProvider::Uniform { min, .. }
        | IntProvider::BiasedToBottom { min, .. }
        | IntProvider::VeryBiasedToBottom { min, .. }
        | IntProvider::Trapezoid { min, .. }
        | IntProvider::ClampedNormal { min, .. } => *min,
        IntProvider::Clamped { source, min, .. } => (*min).max(int_min(source)),
        IntProvider::Weighted(entries) => entries
            .iter()
            .map(|entry| int_min(&entry.value))
            .min()
            .unwrap_or(0),
    }
}

/// `IntProvider.maxInclusive()`.
fn int_max(provider: &IntProvider) -> i32 {
    match provider {
        IntProvider::Constant(value) => *value,
        IntProvider::Uniform { max, .. }
        | IntProvider::BiasedToBottom { max, .. }
        | IntProvider::VeryBiasedToBottom { max, .. }
        | IntProvider::Trapezoid { max, .. }
        | IntProvider::ClampedNormal { max, .. } => *max,
        IntProvider::Clamped { source, max, .. } => (*max).min(int_max(source)),
        IntProvider::Weighted(entries) => entries
            .iter()
            .map(|entry| int_max(&entry.value))
            .max()
            .unwrap_or(0),
    }
}

// ----- Block helpers -----------------------------------------------------------------------

/// Registry ids and states of the blocks these features name directly.
struct Known {
    water: u32,
    water_state: u16,
    lava: u32,
    chest: u32,
    spawner: u32,
    cave_air_block: u32,
    cave_air: u16,
    air: u16,
    ice: u16,
    magma: u16,
    dripstone_block: u32,
    cobblestone: u16,
    mossy_cobblestone: u16,
    chest_state: u16,
    spawner_state: u16,
    base_stone_overworld: BlockSet,
    features_cannot_replace: BlockSet,
}

fn known() -> &'static Known {
    static KNOWN: OnceLock<Known> = OnceLock::new();
    KNOWN.get_or_init(|| {
        let id = |name: &str| block_named(name).unwrap_or(u32::MAX);
        let state = |name: &str| plank_data::blocks::default_state(name).unwrap_or(0);
        Known {
            water: id("minecraft:water"),
            water_state: state("minecraft:water"),
            lava: id("minecraft:lava"),
            chest: id("minecraft:chest"),
            spawner: id("minecraft:spawner"),
            cave_air_block: id("minecraft:cave_air"),
            cave_air: state("minecraft:cave_air"),
            air: state("minecraft:air"),
            ice: state("minecraft:ice"),
            magma: state("minecraft:magma_block"),
            dripstone_block: id("minecraft:dripstone_block"),
            cobblestone: state("minecraft:cobblestone"),
            mossy_cobblestone: state("minecraft:mossy_cobblestone"),
            chest_state: state("minecraft:chest"),
            spawner_state: state("minecraft:spawner"),
            base_stone_overworld: BlockSet::tag("minecraft:base_stone_overworld")
                .unwrap_or_default(),
            features_cannot_replace: BlockSet::tag("minecraft:features_cannot_replace")
                .unwrap_or_default(),
        }
    })
}

/// `state.is(block)`.
fn is_block(state: u16, block: u32) -> bool {
    block_index(state) == block
}

/// `state.isAir()`.
fn is_air(state: u16) -> bool {
    plank_data::blocks::is_air(state)
}

/// The legacy `state.isSolid()`.
fn is_solid(state: u16) -> bool {
    physics::state(state).is_some_and(|facts| facts.solid)
}

/// `state.liquid()`: the block is a liquid block.
fn is_liquid(state: u16) -> bool {
    physics::block_of_state(state).is_some_and(|block| block.liquid)
}

/// The fluid of a state.
fn fluid_of(state: u16) -> physics::Fluid {
    physics::state(state).map_or(physics::Fluid::Empty, |facts| facts.fluid)
}

/// `isSolidRender()`: the occlusion shape is the full cube.
fn is_solid_render(state: u16) -> bool {
    physics::state(state).is_some_and(|facts| {
        plank_game::blocks::support::is_shape_full_block(facts.occlusion_shape())
    })
}

/// The `minecraft:fluid` registry id of a fluid (`FluidState.getType()`).
fn fluid_id(fluid: physics::Fluid) -> u32 {
    use plank_game::fluids;
    match fluid {
        physics::Fluid::Empty => fluids::EMPTY,
        physics::Fluid::Water => fluids::WATER,
        physics::Fluid::FlowingWater => fluids::FLOWING_WATER,
        physics::Fluid::Lava => fluids::LAVA,
        physics::Fluid::FlowingLava => fluids::FLOWING_LAVA,
    }
}

/// `Feature.safeSetBlock`: writes `state` when `can_replace` accepts the current state.
fn safe_set_block(
    level: &mut FeatureLevel<'_>,
    pos: BlockPos,
    state: u16,
    can_replace: impl Fn(u16) -> bool,
) {
    if can_replace(level.block(pos)) {
        level.set_block(pos, state, 2);
    }
}

// ----- Directions and math -----------------------------------------------------------------

/// `Direction.Plane.HORIZONTAL`, in vanilla's order.
const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `Direction.values()`, in vanilla's order.
const DIRECTIONS: [Direction; 6] = [
    Direction::Down,
    Direction::Up,
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];

/// `Direction.getRandom(random)`.
fn random_direction(random: &mut crate::random::Random) -> Direction {
    use plank_game::loot::random::RandomSource;
    DIRECTIONS[usize::try_from(random.next_int_bounded(6)).unwrap_or(0)]
}

/// The serialized name of a direction.
const fn direction_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

pub(super) use super::underground::{mth_cos, mth_sin};

// ----- Column ------------------------------------------------------------------------------

/// Vanilla `Column`: an optional floor and an optional ceiling (the first blocks outside).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Column {
    floor: Option<i32>,
    ceiling: Option<i32>,
}

impl Column {
    /// `getHeight()`: only a range (both edges) has one.
    fn height(self) -> Option<i32> {
        match (self.floor, self.ceiling) {
            (Some(floor), Some(ceiling)) => Some(ceiling - floor - 1),
            _ => None,
        }
    }

    /// Walks from `from` in one vertical direction (`step` is +1 up, -1 down): while the
    /// current cell still counts as inside and the walk has steps left, move one cell. The
    /// walk stops on the first cell that is not inside, or when `range` allows no more
    /// moves; that stopping cell is the edge when it qualifies as one.
    fn walk_to_edge(
        level: &FeatureLevel<'_>,
        from: BlockPos,
        range: i32,
        step: i32,
        inside: impl Fn(u16) -> bool,
        edge: impl Fn(u16) -> bool,
    ) -> Option<i32> {
        let mut probe_y = from.y;
        for _ in 1..range {
            if !inside(level.block(BlockPos::new(from.x, probe_y, from.z))) {
                break;
            }
            probe_y += step;
        }
        edge(level.block(BlockPos::new(from.x, probe_y, from.z))).then_some(probe_y)
    }

    /// `Column.scan`: from `pos` (which must be inside), scans up then down for at most
    /// `range` steps each, keeping an edge only where it is valid.
    fn scan(
        level: &FeatureLevel<'_>,
        pos: BlockPos,
        range: i32,
        inside: impl Fn(u16) -> bool,
        edge: impl Fn(u16) -> bool,
    ) -> Option<Self> {
        if !inside(level.block(pos)) {
            return None;
        }
        let ceiling = Self::walk_to_edge(level, pos, range, 1, &inside, &edge);
        let floor = Self::walk_to_edge(level, pos, range, -1, &inside, &edge);
        Some(Self { floor, ceiling })
    }
}

#[cfg(test)]
mod tests {
    use rustc_hash::FxHashMap;

    use plank_types::ChunkPos;
    use plank_world::Chunk;

    use super::*;
    use crate::feature::level::ProtoChunk;

    /// The column scan: edges are the first solid cells above and below the open run, the
    /// range caps the walk in each direction, and a start outside the run finds nothing.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn scan_finds_edges_within_its_range_only() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
        let chunk = ChunkPos::new(0, 0);
        let mut chunks = FxHashMap::default();
        chunks.insert(chunk, ProtoChunk::new(Chunk::empty(chunk, dimension, 0)));
        let fallback = |_: i32, _: i32, _: i32| 0;
        let mut level = FeatureLevel::new(&mut chunks, chunk, 0, 63, &fallback);
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        // Solid at y 0..=2 and y 6..=8, open air at y 3..=5 in this column.
        for y in [0, 1, 2, 6, 7, 8] {
            level.set_block(BlockPos::new(8, y, 8), stone, 2);
        }
        let middle = BlockPos::new(8, 4, 8);
        let wide = Column::scan(&level, middle, 10, is_air, is_solid).expect("open start");
        assert_eq!(wide.ceiling, Some(6));
        assert_eq!(wide.floor, Some(2));
        assert_eq!(wide.height(), Some(3));
        // Two steps of range reach only the still-open cells either way.
        let narrow = Column::scan(&level, middle, 2, is_air, is_solid).expect("open start");
        assert_eq!(
            narrow,
            Column {
                floor: None,
                ceiling: None
            }
        );
        // Three steps land exactly on the solid edges.
        let exact = Column::scan(&level, middle, 3, is_air, is_solid).expect("open start");
        assert_eq!(exact, wide);
        // A start that is not inside the run finds no column.
        assert_eq!(
            Column::scan(&level, BlockPos::new(8, 6, 8), 10, is_air, is_solid),
            None
        );
    }
}
