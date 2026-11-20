//! The liquid blocks, water and lava (`LiquidBlock`, M9 design D19, FL §1.12).
//!
//! `onPlace` and `neighborChanged` run `shouldSpreadLiquid` (lava meeting water becomes
//! obsidian or cobblestone, soul soil under blue ice makes basalt), otherwise schedule the
//! fluid tick and the bubble-column check; `updateShape` schedules the fluid tick; the block
//! tick runs the bubble column update; `pickupBlock` empties a source into a bucket.
//!
//! W0 stubs (package FB); routed from [`crate::blocks::families`] and
//! [`crate::blocks::reactor`].

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::blocks::shape_update::ShapeUpdate;
use crate::world::BlockWorld;

/// `LiquidBlock.onPlace`. W0 stub: nothing.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, old_state: u16) {
    let _ = (world, state, pos, old_state);
}

/// `LiquidBlock.neighborChanged`. W0 stub: nothing.
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `LiquidBlock.updateShape`. W0 stub: the state unchanged.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// The liquid block's scheduled block tick (the bubble column check). W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `BucketPickup.pickupBlock` of liquid sources and waterlogged blocks: removes the source
/// (or the water) and returns the filled bucket, `None` when nothing can be picked up.
/// W0 stub: `None`.
pub fn pickup_block(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> Option<ItemStack> {
    let _ = (world, pos, state);
    None
}
