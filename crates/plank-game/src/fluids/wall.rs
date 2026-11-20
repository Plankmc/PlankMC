//! The fluid wall test (M9 design D18, FL §1.5): whether fluid can pass between two cells, the
//! union of the two collision-shape faces computed exactly on box lists (off-grid shapes
//! included), memoised per shape pair and direction.
//!
//! W0 stub (package FE).

use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// `canPassThroughWall(direction, level, pos, state, neighbourPos, neighbourState)`: whether
/// fluid may flow from `pos` (in `state`) towards `direction` into `neighbour_state`. W0 stub:
/// `false`.
pub fn can_pass_through_wall(
    direction: Direction,
    world: &dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    neighbour_state: u16,
) -> bool {
    let _ = (direction, world, pos, state, neighbour_state);
    false
}
