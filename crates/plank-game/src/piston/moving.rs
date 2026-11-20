//! The moving piston (`MovingPistonBlock` and its block entity, M9 design D32, RS §1.13.5): the
//! live state in the block-entity store (moved state, direction, extending, source, progress,
//! previous progress, last-ticked game time) with write-through of `blockState`, `facing`,
//! `progress`, `extending` and `source`, and its ticker (+0.5 per tick, landing on the third
//! tick, `finalTick` when cut short).
//!
//! W0 stubs (package R6).

use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// A moving piston's live state (D15).
#[derive(Debug, Clone, PartialEq)]
pub struct MovingPiston {
    /// The state being moved.
    pub moved_state: u16,
    /// The direction of the move.
    pub direction: Direction,
    /// Whether the piston extends.
    pub extending: bool,
    /// Whether this is the piston base itself (`source`).
    pub source: bool,
    /// Progress, 0 to 1.
    pub progress: f32,
    /// The progress of the previous tick.
    pub previous_progress: f32,
    /// The game time of the last tick.
    pub last_ticked: i64,
}

impl MovingPiston {
    /// Decodes the moving piston keys of a block entity's NBT. W0 stub: `None`.
    pub fn decode(nbt: &Compound) -> Option<Self> {
        let _ = nbt;
        None
    }

    /// Writes the keys back into the block entity's NBT. W0 stub: nothing.
    pub fn encode(&self, nbt: &mut Compound) {
        let _ = nbt;
    }
}

/// The moving piston's block-entity ticker. W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}

/// `MovingPistonBlock.affectNeighborsAfterRemoval`: the block entity's `finalTick`. W0 stub:
/// nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}
