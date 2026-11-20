//! Analog outputs, the comparator inputs (M9 design D25, RS §1.5): containers through the live
//! store, cauldrons, the composter, cakes, end portal frames, respawn anchors, beehives,
//! chiseled bookshelves, lecterns, copper bulbs, copper golem statues, creaking hearts, command
//! blocks, sculk sensors and decorated pots from their state or NBT; jukeboxes read 0 until
//! M9b and item frames are M10.
//!
//! W0 stubs (package R2).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `hasAnalogOutputSignal` (the probe's per-state flag). W0 stub: `false`.
pub fn has_analog_output(state: u16) -> bool {
    let _ = state;
    false
}

/// `getAnalogOutputSignal`, 0–15 (may decode a container into the live store). W0 stub: 0.
pub fn analog_output(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let _ = (world, state, pos);
    0
}

/// `Containers.updateNeighboursAfterDestroy`: a removed container tells the comparators
/// around it (`affectNeighborsAfterRemoval` of container blocks). W0 stub: nothing.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    let _ = (world, old_state, pos, moved_by_piston);
}
