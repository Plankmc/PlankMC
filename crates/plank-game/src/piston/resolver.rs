//! The piston structure resolver (`PistonStructureResolver`, M9 design D32, RS §1.13.4): the
//! blocks to push (limit 12) and to destroy, push reactions from the data, slime and honey
//! branching, Paper's world-border check.
//!
//! W0 stub (package R6).

use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// What a push or pull moves.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PistonStructure {
    /// The blocks that move, in vanilla's order.
    pub to_push: Vec<BlockPos>,
    /// The blocks that are destroyed.
    pub to_destroy: Vec<BlockPos>,
}

/// `PistonStructureResolver.resolve` for the piston at `pos` facing `facing`, extending or
/// retracting. `None` when the structure cannot move. W0 stub: `None`.
pub fn resolve(
    world: &dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    extending: bool,
) -> Option<PistonStructure> {
    let _ = (world, pos, facing, extending);
    None
}
