//! Mushroom blocks (tier 2): brown and red mushroom blocks and mushroom stems
//! (`HugeMushroomBlock`). Each face shows the cap (`true`) unless the neighbour on that side is
//! the same block; a face touched by the same block later turns to the inside (`false`) and
//! never back.

use super::state::{dir_name, same_block, with_bool};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::{BlockWorld, Direction, relative};

/// `HugeMushroomBlock.getStateForPlacement`: a face per side, off where the same block is.
pub fn state_for_placement(world: &dyn BlockWorld, fresh: u16, context: &PlaceContext<'_>) -> u16 {
    let pos = context.clicked_pos();
    Direction::ALL.into_iter().fold(fresh, |state, direction| {
        let neighbour = world.state(relative(pos, direction));
        with_bool(state, dir_name(direction), !same_block(neighbour, fresh))
    })
}

/// `HugeMushroomBlock.updateShape`.
pub fn update_shape(update: &ShapeUpdate) -> u16 {
    if same_block(update.neighbor_state, update.state) {
        with_bool(update.state, dir_name(update.direction), false)
    } else {
        update.state
    }
}
