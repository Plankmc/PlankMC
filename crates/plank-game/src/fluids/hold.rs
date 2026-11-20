//! Which blocks hold which fluid (M9 design D18, FL §1.8): `canHoldAnyFluid` and
//! `canHoldSpecificFluid` with the container table (waterloggable blocks, kelp and seagrass
//! accept nothing) and `#washed_away_by_fluids`.
//!
//! W0 stub (package FE).

use plank_types::BlockPos;

use crate::world::BlockWorld;

/// `canHoldAnyFluid(state)`. W0 stub: `false`.
pub fn can_hold_any_fluid(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> bool {
    let _ = (world, pos, state);
    false
}

/// `canHoldSpecificFluid(level, pos, state, fluid)` for the `minecraft:fluid` id `fluid`.
/// W0 stub: `false`.
pub fn can_hold_fluid(world: &dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) -> bool {
    let _ = (world, pos, state, fluid);
    false
}
