//! Buckets (M9 design D21, FL §1.18): `BucketItem.use` on the block in view (the [`clip`]
//! ray trace), filling from `pickupBlock` (water and lava sources, waterlogged blocks, bubble
//! columns, powder snow) and emptying (`emptyContents`). [`empty_contents`] and [`pickup`] are
//! also the dispensers' entry points (D29).
//!
//! W0 stubs (package FK).
//!
//! [`clip`]: super::clip

use plank_items::ItemStack;
use plank_types::BlockPos;

use super::place_context::{Hand, Hit, Placer};
use super::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// `BucketItem.use` (and the powder snow bucket's): `None` when the stack is not a bucket,
/// so the other item uses run. W0 stub: `None`.
pub fn use_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    range: f64,
) -> Option<UseOutcome> {
    let _ = (world, context, hand, stack, range);
    None
}

/// `DispensibleContainerItem.emptyContents`: pours the content of `bucket` at `pos` (a player
/// `user` with the `hit` that aimed it, or a dispenser with neither). Returns whether it was
/// placed. W0 stub: `false`.
pub fn empty_contents(
    world: &mut dyn BlockWorld,
    user: Option<&Placer>,
    bucket: &ItemStack,
    pos: BlockPos,
    hit: Option<&Hit>,
) -> bool {
    let _ = (world, user, bucket, pos, hit);
    false
}

/// `BucketPickup.pickupBlock` of the block at `pos` with its pickup sound: the filled bucket,
/// `None` when nothing can be picked up. W0 stub: `None`.
pub fn pickup(
    world: &mut dyn BlockWorld,
    user: Option<&Placer>,
    pos: BlockPos,
) -> Option<ItemStack> {
    let _ = (world, user, pos);
    None
}
