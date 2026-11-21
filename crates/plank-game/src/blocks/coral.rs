//! Coral death (design D19, D33; package CA): the scheduled tick of a living coral block,
//! plant or fan turns it into its dead variant (flags 2) when it is still dry. The schedules
//! are [`crate::blocks::families::coral`]'s.
//!
//! W0 stub: nothing happens.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// The scheduled tick of a living coral. W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
