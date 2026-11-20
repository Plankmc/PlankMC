//! `Level.clip`: the block ray trace of item uses (M9 design D21, FL §1.18), with `OUTLINE`
//! shapes and the fluid modes `NONE`, `SOURCE_ONLY`, `ANY` and `WATER`. Buckets use it, and so
//! do lily pads and frogspawn placed on water.
//!
//! W0 stub (package FK).

use plank_types::Vec3;

use super::place_context::Hit;
use crate::world::BlockWorld;

/// Which fluids stop the ray (`ClipContext.Fluid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipFluid {
    /// Fluids are ignored.
    None,
    /// Only sources stop the ray.
    SourceOnly,
    /// Any fluid stops the ray.
    Any,
    /// Only water stops the ray.
    Water,
}

/// `Level.clip(new ClipContext(from, to, OUTLINE, fluid, player))`: the first block or fluid
/// the segment hits. W0 stub: `None`.
pub fn clip(world: &dyn BlockWorld, from: Vec3, to: Vec3, fluid: ClipFluid) -> Option<Hit> {
    let _ = (world, from, to, fluid);
    None
}
