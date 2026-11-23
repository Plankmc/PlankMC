//! Beds as spawn points (M10 design D32): using a bed sets the spawn
//! (`block.minecraft.set_spawn`) before the night check, then the sleep attempt fails with
//! vanilla's reason messages (no sleeping, §5).
//!
//! W0 stub: clicks pass to the M9 path. DR (W3) fills it.

use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `BedBlock.useWithoutItem`; `None` for a click it does not take.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
