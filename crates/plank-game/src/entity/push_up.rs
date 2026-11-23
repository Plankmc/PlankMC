//! `Block.pushEntitiesUp` (M10 design D40): a block whose collision shape grows (farmland
//! turning into dirt, a snow layer gaining a layer, mud becoming clay, the composter) lifts
//! the entities standing in the new shape.
//!
//! W0 stub: nothing moves. RS (W4) fills it.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `Block.pushEntitiesUp(old_state, new_state, level, pos)`: lifts the entities the new
/// shape intersects; returns `new_state` (vanilla's result).
pub fn push_entities_up(
    world: &mut dyn BlockWorld,
    old_state: u16,
    new_state: u16,
    pos: BlockPos,
) -> u16 {
    let _ = (world, old_state, pos);
    new_state
}
