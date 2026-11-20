//! `FlowingFluid` (M9 design D18, FL §1.1–1.11): `getNewLiquid`, `spread` (down first, the
//! three-side-sources rule), `spreadToSides` (evaluated N, E, S, W; written N, S, W, E), the
//! slope search, `spreadTo` and `tick` with lava's dead ×4 delay.
//!
//! W0 stub (package FE).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `FlowingFluid.tick` of `fluid` at `pos` (in block state `state`). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
    let _ = (world, pos, state, fluid);
}

/// `Fluid.getTickDelay` of `fluid` in this world (water 5, lava 30 or 10 with `fast_lava`).
/// W0 body: water 5, lava 30, anything else 0.
pub fn tick_delay(world: &dyn BlockWorld, fluid: u32) -> i32 {
    let _ = world;
    match fluid {
        super::WATER | super::FLOWING_WATER => 5,
        super::LAVA | super::FLOWING_LAVA => 30,
        _ => 0,
    }
}
