//! `minecraft:spring_feature` (vanilla `SpringFeature`) and `minecraft:underwater_magma`
//! (vanilla `UnderwaterMagmaFeature`).

use plank_data::physics;
use plank_game::loot::random::RandomSource;
use plank_game::world::Direction;
use plank_types::BlockPos;

use super::super::blockset::BlockSet;
use super::super::level::{FeatureLevel, offset, step};
use super::super::{FeatureContext, FeatureError, Placer, invalid};
use super::{
    Column, HORIZONTAL, Object, block_set_field, bool_field, float_field, int_field, is_air,
    is_block, known, required,
};
use crate::random::Random;

#[derive(Debug)]
pub(super) struct Spring {
    /// `state.createLegacyBlock()`.
    block: u16,
    /// `state.getType()`, a `minecraft:fluid` registry id.
    fluid: u32,
    requires_block_below: bool,
    rock_count: i32,
    hole_count: i32,
    valid_blocks: BlockSet,
}

impl Spring {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        let (block, fluid) = fluid_state(required(object, "state")?)?;
        Ok(Self {
            block,
            fluid,
            requires_block_below: bool_field(object, "requires_block_below", true)?,
            rock_count: int_field(object, "rock_count", Some(4))?,
            hole_count: int_field(object, "hole_count", Some(1))?,
            valid_blocks: block_set_field(object, "valid_blocks")?,
        })
    }
}

/// Decodes a `FluidState` into its legacy block state and fluid registry id
/// (`FlowingFluid.createLegacyBlock`: a source is level 0, a flowing state
/// `8 - min(amount, 8)`, plus 8 when falling).
fn fluid_state(value: &serde_json::Value) -> Result<(u16, u32), FeatureError> {
    use plank_game::fluids;
    let id = value
        .get("Name")
        .or_else(|| value.get("id"))
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| invalid("fluid state needs an id"))?;
    let property = |name: &str| {
        value
            .get("properties")
            .or_else(|| value.get("Properties"))
            .and_then(|properties| properties.get(name))
            .and_then(serde_json::Value::as_str)
    };
    let (block, fluid, source) = match id {
        "minecraft:water" => ("minecraft:water", fluids::WATER, true),
        "minecraft:flowing_water" => ("minecraft:water", fluids::FLOWING_WATER, false),
        "minecraft:lava" => ("minecraft:lava", fluids::LAVA, true),
        "minecraft:flowing_lava" => ("minecraft:lava", fluids::FLOWING_LAVA, false),
        other => return Err(invalid(format!("unsupported spring fluid '{other}'"))),
    };
    let level = if source {
        0
    } else {
        let amount = property("level")
            .and_then(|level| level.parse::<i32>().ok())
            .unwrap_or(8);
        let falling = property("falling") == Some("true");
        8 - amount.min(8) + if falling { 8 } else { 0 }
    };
    let state = plank_data::blocks::block(block)
        .and_then(|block| block.state_with(&[("level", &level.to_string())]))
        .ok_or_else(|| invalid("invalid spring fluid level"))?;
    Ok((state, fluid))
}

impl Placer for Spring {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        _: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        let valid =
            |level: &FeatureLevel<'_>, pos: BlockPos| self.valid_blocks.contains(level.block(pos));
        if !valid(level, offset(origin, 0, 1, 0)) {
            return false;
        }
        let below = offset(origin, 0, -1, 0);
        if self.requires_block_below && !valid(level, below) {
            return false;
        }
        let current = level.block(origin);
        if !is_air(current) && !self.valid_blocks.contains(current) {
            return false;
        }
        let sides = [
            offset(origin, -1, 0, 0),
            offset(origin, 1, 0, 0),
            offset(origin, 0, 0, -1),
            offset(origin, 0, 0, 1),
            below,
        ];
        let rocks = sides.iter().filter(|pos| valid(level, **pos)).count();
        let holes = sides.iter().filter(|pos| level.is_empty(**pos)).count();
        if usize::try_from(self.rock_count).ok() == Some(rocks)
            && usize::try_from(self.hole_count).ok() == Some(holes)
        {
            level.set_block(origin, self.block, 2);
            level.schedule_fluid_tick(origin, self.fluid, 0);
            return true;
        }
        false
    }
}

#[derive(Debug)]
pub(super) struct UnderwaterMagma {
    floor_search_range: i32,
    placement_radius_around_floor: i32,
    placement_probability_per_valid_position: f32,
}

impl UnderwaterMagma {
    pub(super) fn decode(object: &Object) -> Result<Self, FeatureError> {
        Ok(Self {
            floor_search_range: int_field(object, "floor_search_range", None)?,
            placement_radius_around_floor: int_field(
                object,
                "placement_radius_around_floor",
                None,
            )?,
            placement_probability_per_valid_position: float_field(
                object,
                "placement_probability_per_valid_position",
                None,
            )?,
        })
    }
}

/// `isVisibleFromOutside`: the face of the state at `pos` towards `covered` does not occlude
/// the whole face.
fn visible_from_outside(level: &FeatureLevel<'_>, pos: BlockPos, covered: Direction) -> bool {
    physics::state(level.block(pos)).is_none_or(|facts| {
        !plank_game::blocks::support::is_face_full(facts.occlusion_shape(), covered)
    })
}

fn is_valid_placement(level: &FeatureLevel<'_>, pos: BlockPos) -> bool {
    let state = level.block(pos);
    if is_block(state, known().water) || is_air(state) {
        return false;
    }
    if visible_from_outside(level, offset(pos, 0, -1, 0), Direction::Up) {
        return false;
    }
    !HORIZONTAL
        .into_iter()
        .any(|direction| visible_from_outside(level, step(pos, direction), direction.opposite()))
}

impl Placer for UnderwaterMagma {
    fn place(
        &self,
        context: &mut FeatureContext<'_, '_>,
        random: &mut Random,
        origin: BlockPos,
    ) -> bool {
        let level: &mut FeatureLevel<'_> = context.level;
        let water = known().water;
        let Some(column) = Column::scan(
            level,
            origin,
            self.floor_search_range,
            |state| is_block(state, water),
            |state| !is_block(state, water),
        ) else {
            return false;
        };
        let Some(floor) = column.floor else {
            return false;
        };
        let r = self.placement_radius_around_floor;
        let mut placed = false;
        // `BlockPos.betweenClosedStream(box)`: x fastest, then y, then z; each position draws
        // its chance, then is validated and written before the next one.
        for z in origin.z - r..=origin.z + r {
            for y in floor - r..=floor + r {
                for x in origin.x - r..=origin.x + r {
                    if random.next_float() >= self.placement_probability_per_valid_position {
                        continue;
                    }
                    let pos = BlockPos::new(x, y, z);
                    if is_valid_placement(level, pos) {
                        level.set_block(pos, known().magma, 2);
                        placed = true;
                    }
                }
            }
        }
        placed
    }
}
