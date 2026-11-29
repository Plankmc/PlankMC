//! The mob tick (M11a design §5 LT): the living base tick, `aiStep`, `serverAiStep`, `Mob
//! .aiStep`, the body rotation, and Paper's inactive tick (design D12).
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: LT fills the bodies and drops this allow"
)]

use crate::entity::players::PlayerPort;
use crate::world::BlockWorld;

/// One tick of the active mob `id` (after its `commonTick`), in the order of A1.
pub fn tick(world: &mut dyn BlockWorld, players: &mut dyn PlayerPort, id: i32) {}

/// Paper's inactive tick of the mob `id` (design D12).
pub fn inactive_tick(world: &mut dyn BlockWorld, id: i32) {}
