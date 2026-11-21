//! Living corals' death schedule (design D19; package FA): coral blocks, plants and fans
//! schedule a tick of 60 + `nextInt(40)` (level random) at placement, in `onPlace` and on shape
//! updates while dry; the tick itself is [`crate::blocks::coral`]'s (package CA).
//!
//! W0 stub: nothing is scheduled.

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `onPlace` of a living coral: schedules its death check while dry. W0 stub: nothing.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, old_state, moved_by_piston);
}
