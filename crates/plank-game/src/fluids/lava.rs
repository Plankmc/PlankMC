//! Lava's extras (M9 design D18, D22, FL §1.13): the fizz (level event 1501), the
//! nether-only fast-lava parameters and lava's random tick.
//!
//! W0 stub (package FE).

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// The random tick of a liquid block (`LavaFluid.randomTick`; water does nothing): lava sets
/// fire in M9b, so this does nothing in M9.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

/// `LavaFluid.fizz`: level event 1501 at `pos`. W0 stub: nothing.
pub fn fizz(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}
