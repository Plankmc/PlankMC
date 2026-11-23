//! The TNT block (M10 design D18): priming when placed powered or powered by a neighbour,
//! by flint and steel or a fire charge (block to air with flags 11, the item damaged or
//! shrunk), by an explosion (`was_exploded`: the chain fuse) and unstable TNT broken in
//! survival; refused when `tnt_explodes` is false (`block.minecraft.tnt.disabled` on use).
//! The entity is [`crate::entity::tnt`].
//!
//! W0 stub: the use keeps M9b's consumed click ([`crate::fire::starter::tnt_use_item_on`]);
//! every other hook does nothing. TN (W3) fills it.

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;
use crate::world::explosion::ExplosionParams;

/// `TntBlock.onPlace`: a TNT placed powered primes.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    let _ = (world, state, pos, old_state);
}

/// `TntBlock.neighborChanged`: a powered TNT primes.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `TntBlock.useItemOn` with flint and steel or a fire charge in `stack`; `None` for any
/// other item.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    crate::fire::starter::tnt_use_item_on(world, context, hand, stack, state, hit)
}

/// `TntBlock.playerWillDestroy`: unstable TNT broken by a survival player primes.
pub fn player_will_destroy(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    let _ = (world, state, pos, player);
}

/// `TntBlock.wasExploded`: a chain TNT with a fuse of `level random [0, 20) + 10`.
pub fn was_exploded(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
) {
    let _ = (world, state, pos, explosion);
}

/// `TntBlock.dropFromExplosion`: TNT never drops itself.
pub fn drop_from_explosion(state: u16, explosion: &ExplosionParams) -> bool {
    let _ = (state, explosion);
    false
}
