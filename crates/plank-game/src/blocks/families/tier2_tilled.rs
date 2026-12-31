//! Farmland and dirt paths (tier 2), the blocks hoes and shovels make.
//!
//! Both survive only without a solid block above (a fence gate may stand on a path,
//! `#maintains_farmland` blocks on farmland); placed under one they become dirt. A solid
//! block put on top schedules the tick that turns them back into dirt
//! ([`super::ticked::tilled`], M9 D14). Moisture is M9b, trampling and pushing entities up
//! M10.

use plank_types::BlockPos;

use super::state::{in_static_tag, is_solid, name};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// The block both revert to.
const BASE: &str = "minecraft:dirt";

/// `canSurvive` of farmland (`FarmlandBlock`) and dirt paths (`PathBlock`).
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let above = world.state(relative(pos, Direction::Up));
    if !is_solid(above) {
        return true;
    }
    if name(state) == "minecraft:farmland" {
        in_static_tag(above, "minecraft:maintains_farmland")
    } else {
        family(above) == Family::FenceGate
    }
}

/// `getStateForPlacement`: dirt where the block could not survive.
pub fn state_for_placement(world: &dyn BlockWorld, fresh: u16, pos: BlockPos) -> u16 {
    if can_survive(world, fresh, pos) {
        fresh
    } else {
        plank_data::default_state!(BASE).unwrap_or(fresh)
    }
}

/// `updateShape`: a block above that it cannot survive schedules the reverting tick.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    if update.direction == Direction::Up && !can_survive(world.as_dyn(), update.state, update.pos) {
        schedule_tick(
            world,
            TickKind::Block,
            update.pos,
            block_id(update.state),
            1,
            TickPriority::Normal,
        );
    }
    update.state
}
