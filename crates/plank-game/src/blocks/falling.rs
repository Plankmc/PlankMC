//! The block side of falling blocks (M10 design D17): which blocks fall
//! ([`crate::blocks::reactor::FallingKind`]), the free-below test, `on_land` (anvil level
//! event 1031, concrete powder hardening), `on_broken_after_fall` (anvil 1029, brushable
//! 2001) and the dragon egg's teleport on use and attack. The fall tick itself stays in
//! [`crate::blocks::families::ticked::falling`]; the entity is
//! [`crate::entity::falling_block`].
//!
//! W0 stub: nothing falls or lands. FB (W3) fills it.

use plank_types::BlockPos;

use crate::interaction::place_context::Hit;
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `FallingBlock.isFree(state)`: air, `#fire`, a liquid or a replaceable block below.
pub fn is_free(state: u16) -> bool {
    let _ = state;
    false
}

/// `Fallable.onLand`: the falling entity `id` landed as `state` at `pos`, replacing
/// `replaced`.
pub fn on_land(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, replaced: u16, id: i32) {
    let _ = (world, pos, state, replaced, id);
}

/// `Fallable.onBrokenAfterFall`: the falling entity `id` of `state` broke at `pos`.
pub fn on_broken_after_fall(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, id: i32) {
    let _ = (world, pos, state, id);
}

/// `DragonEggBlock.useWithoutItem`: the egg teleports; `None` for any other block.
pub fn dragon_egg_use(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
