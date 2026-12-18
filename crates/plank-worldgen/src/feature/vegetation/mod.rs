//! The `vegetation` family of configured features (M12 layer 6): single blocks and plants
//! (`simple_block`), columns (`block_column`, `bamboo`), ground patches (`vegetation_patch`,
//! `waterlogged_vegetation_patch`), face-attached growths (`multiface_growth`, `vines`),
//! `root_system`, the huge mushrooms and `sculk_patch`.

use std::sync::Arc;

use serde_json::{Map, Value};

use plank_data::{blocks, physics};
use plank_game::world::Direction;

use super::config::FeatureKind;
use super::provider::ProviderError;
use super::{FeatureError, Placer, Resolver, invalid};

mod column;
mod fungus;
mod multiface;
mod mushroom;
mod patch;
mod pile;
mod root;
mod sculk;
mod simple;

/// Decodes the feature types of this family; `None` for other types.
pub(super) fn decode(
    kind: FeatureKind,
    value: &Value,
    resolver: &mut Resolver<'_>,
) -> Result<Option<Arc<dyn Placer>>, FeatureError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("feature must be an object"))?;
    let placer: Arc<dyn Placer> = match kind {
        FeatureKind::SimpleBlock => Arc::new(simple::SimpleBlock::decode(object)?),
        FeatureKind::BlockColumn => Arc::new(column::BlockColumn::decode(object)?),
        FeatureKind::Bamboo => Arc::new(column::Bamboo::decode(object)?),
        FeatureKind::VegetationPatch => {
            Arc::new(patch::VegetationPatch::decode(object, resolver, false)?)
        }
        FeatureKind::WaterloggedVegetationPatch => {
            Arc::new(patch::VegetationPatch::decode(object, resolver, true)?)
        }
        FeatureKind::MultifaceGrowth => Arc::new(multiface::MultifaceGrowth::decode(object)?),
        FeatureKind::Vines => Arc::new(multiface::Vines),
        FeatureKind::RootSystem => Arc::new(root::RootSystem::decode(object, resolver)?),
        FeatureKind::HugeBrownMushroom => Arc::new(mushroom::HugeMushroom::decode(object, false)?),
        FeatureKind::HugeRedMushroom => Arc::new(mushroom::HugeMushroom::decode(object, true)?),
        FeatureKind::HugeFungus => Arc::new(fungus::HugeFungus::decode(object)?),
        FeatureKind::SculkPatch => Arc::new(sculk::SculkPatch::decode(object)?),
        FeatureKind::BlockPile => Arc::new(pile::BlockPile::decode(object)?),
        _ => return Ok(None),
    };
    Ok(Some(placer))
}

// --- Decoding helpers ---------------------------------------------------------------------

fn field<'v>(object: &'v Map<String, Value>, name: &str) -> Result<&'v Value, FeatureError> {
    object
        .get(name)
        .ok_or_else(|| invalid(format!("missing feature field '{name}'")))
}

fn provider_error(error: &ProviderError) -> FeatureError {
    invalid(error.to_string())
}

fn bool_or(object: &Map<String, Value>, name: &str, default: bool) -> Result<bool, FeatureError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_bool()
            .ok_or_else(|| invalid(format!("feature field '{name}' must be a boolean")))
    })
}

fn int_field(object: &Map<String, Value>, name: &str) -> Result<i32, FeatureError> {
    field(object, name)?
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| invalid(format!("feature field '{name}' must be an integer")))
}

fn int_or(object: &Map<String, Value>, name: &str, default: i32) -> Result<i32, FeatureError> {
    if object.contains_key(name) {
        int_field(object, name)
    } else {
        Ok(default)
    }
}

/// A JSON number read as a Java `float`.
#[allow(clippy::cast_possible_truncation)]
fn float_or(object: &Map<String, Value>, name: &str, default: f32) -> Result<f32, FeatureError> {
    object.get(name).map_or(Ok(default), |value| {
        value
            .as_f64()
            .map(|value| value as f32)
            .ok_or_else(|| invalid(format!("feature field '{name}' must be a number")))
    })
}

fn float_field(object: &Map<String, Value>, name: &str) -> Result<f32, FeatureError> {
    field(object, name)?;
    float_or(object, name, 0.0)
}

fn state_provider(
    object: &Map<String, Value>,
    name: &str,
) -> Result<super::provider::BlockStateProvider, FeatureError> {
    super::provider::BlockStateProvider::decode(field(object, name)?)
        .map_err(|error| provider_error(&error))
}

fn int_provider(
    object: &Map<String, Value>,
    name: &str,
) -> Result<super::provider::IntProvider, FeatureError> {
    super::provider::IntProvider::decode(field(object, name)?)
        .map_err(|error| provider_error(&error))
}

fn predicate(
    object: &Map<String, Value>,
    name: &str,
) -> Result<super::predicate::BlockPredicate, FeatureError> {
    super::predicate::BlockPredicate::decode(field(object, name)?)
        .map_err(|error| provider_error(&error))
}

fn block_set(
    object: &Map<String, Value>,
    name: &str,
) -> Result<super::blockset::BlockSet, FeatureError> {
    super::blockset::BlockSet::decode(field(object, name)?).map_err(|error| provider_error(&error))
}

fn direction_named(name: &str) -> Result<Direction, FeatureError> {
    super::predicate::direction(name).ok_or_else(|| invalid(format!("unknown direction '{name}'")))
}

// --- Block-state helpers ------------------------------------------------------------------

/// The registry name of the block of `state`.
fn name(state: u16) -> &'static str {
    blocks::block_of_state(state).map_or("", |block| block.name)
}

/// `BlockState.isAir()`.
fn is_air(state: u16) -> bool {
    blocks::is_air(state)
}

/// The default state of a block, by name.
fn default_state(block: &str) -> u16 {
    blocks::default_state(block).unwrap_or(0)
}

/// `isFaceSturdy(level, pos, face)` with the full support type.
fn face_sturdy(state: u16, face: Direction) -> bool {
    physics::state(state)
        .is_some_and(|state| state.is_face_sturdy(face, physics::SupportType::Full))
}

/// `BlockState.getFluidState()` as a comparable key: the fluid, its amount and, for flowing
/// fluid blocks, whether it is falling (a `level` of 8 or more).
fn fluid_key(state: u16) -> (physics::Fluid, u8, bool) {
    let Some(physics) = physics::state(state) else {
        return (physics::Fluid::Empty, 0, false);
    };
    let falling = matches!(name(state), "minecraft:water" | "minecraft:lava")
        && blocks::property_of(state, "level")
            .and_then(|level| level.parse::<u8>().ok())
            .is_some_and(|level| level >= 8);
    (physics.fluid, physics.fluid_amount, falling)
}

/// `getFluidState().is(FluidTags.WATER)`.
fn is_water_fluid(state: u16) -> bool {
    physics::state(state).is_some_and(|state| state.fluid.is_water())
}

/// A water source: 26.3's `is(Fluids.WATER)` and `isSourceOfType(WATER)`. The 26.4 tables have
/// one water fluid for still and flowing water, so the fluid alone does not tell them apart.
fn is_water_source(state: u16) -> bool {
    physics::state(state).is_some_and(|state| state.fluid.is_water() && state.fluid_source)
}

/// Whether the state holds any fluid.
fn has_fluid(state: u16) -> bool {
    physics::state(state).is_some_and(|state| !state.fluid.is_empty())
}

/// `getFluidState().is(FluidTags.LAVA)`.
fn is_lava_fluid(state: u16) -> bool {
    physics::state(state).is_some_and(|state| state.fluid.is_lava())
}

/// `BlockState.is(tag)` for a block tag.
fn in_tag(state: u16, tag: &str) -> bool {
    let block = super::blockset::block_index(state);
    plank_data::tags::canonical_tag_contains(
        plank_data::game_data::current(),
        "minecraft:block",
        tag,
        block,
    )
}

/// The face property name of `direction`.
const fn face_name(direction: Direction) -> &'static str {
    match direction {
        Direction::Down => "down",
        Direction::Up => "up",
        Direction::North => "north",
        Direction::South => "south",
        Direction::West => "west",
        Direction::East => "east",
    }
}

/// `Direction.Plane.HORIZONTAL`: north, east, south, west.
const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];
