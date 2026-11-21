//! Cauldrons (design D18, D33; package DC in W2, CA in W3): filling by precipitation (an empty
//! cauldron becomes a water cauldron with 0.05 under rain or a powder snow cauldron with 0.1
//! under snow, a layered cauldron of the same kind gains a level, level random) and the fill
//! by a dripping stalactite's scheduled tick.
//!
//! W0 stubs: nothing happens.

use plank_types::BlockPos;

use crate::world::BlockWorld;
use crate::world::precipitation::Precipitation;

/// `handlePrecipitation` of a cauldron. W0 stub: nothing.
pub fn handle_precipitation(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    kind: Precipitation,
) {
    let _ = (world, state, pos, kind);
}

/// The scheduled tick (the drip of a stalactite above fills it). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}
