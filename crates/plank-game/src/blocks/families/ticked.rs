//! The bodies of the block ticks M7 already schedules (M9 design D14): leaves recompute
//! `distance`, sugar cane, cactus, cactus flowers and chorus destroy themselves (with drops) when
//! they cannot survive, farmland and dirt paths turn to dirt, scaffolding recomputes its distance
//! (distance 7: destroyed, or nothing for a fall), falling blocks do nothing (M10).
//!
//! W0 stubs (package DTC), routed from [`crate::blocks::reactor::Reactor`].

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// The leaves' tick: `distance` recomputed (`setBlockAndUpdate`). W0 stub: nothing.
pub fn leaves(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The tick of sugar cane, cactus and cactus flowers: destroyed with drops when they cannot
/// survive. W0 stub: nothing.
pub fn stalk(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The tick of chorus plants and flowers: destroyed with drops when they cannot survive (growth
/// is M9b). W0 stub: nothing.
pub fn chorus(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The tick of farmland and dirt paths: dirt when they cannot survive. W0 stub: nothing.
pub fn tilled(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The scaffolding's tick: distance and bottom recomputed. W0 stub: nothing.
pub fn scaffolding(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The tick of falling blocks (sand, gravel, concrete powder, anvils, dragon eggs, suspicious
/// sand and gravel): they do nothing until falling blocks exist (M10).
pub fn falling(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
