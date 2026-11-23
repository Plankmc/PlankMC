//! Entities in fluids (M10 design D11, EN §1.6): the fluid interaction box scan, heights,
//! eye-in-fluid, the flow push (water 0.014; lava 0.0023333333333333335, or 0.007 with
//! `fast_lava`; the normalised sum for non-players and the 0.0045 minimum impulse), the
//! fall-distance reset in water and the splash (sound, particles' draws on the entity random,
//! game event `splash`).
//!
//! W0 stub: no entity is in a fluid. CF (W2) ports it.

use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// `Entity.fluidHeight` for water and lava after an update.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FluidHeights {
    /// Height of water over the box bottom (0 when not in water).
    pub water: f64,
    /// Height of lava over the box bottom (0 when not in lava).
    pub lava: f64,
}

/// `Entity.updateInWaterStateAndDoFluidPushing` (and the lava part) for `entity`: pushes it
/// and returns the heights.
pub fn update_fluid_state(world: &mut dyn BlockWorld, entity: EntityRef) -> FluidHeights {
    let _ = (world, entity);
    FluidHeights::default()
}

/// `Entity.updateFluidOnEyes`: whether the entity's eyes are in water.
pub fn eyes_in_water(world: &dyn BlockWorld, entity: EntityRef) -> bool {
    let _ = (world, entity);
    false
}
