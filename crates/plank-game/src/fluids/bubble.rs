//! Bubble columns (`BubbleColumnBlock`, M9 design D19, FL §1.15): `updateColumn` (flag 2
//! writes walking up), the tick, the shape-update rules and the bucket pickup. Entity effects
//! are M10.
//!
//! W0 stubs (package FB).

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::blocks::shape_update::ShapeUpdate;
use crate::world::BlockWorld;

/// `BubbleColumnBlock.onPlace`. W0 stub: nothing.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// The bubble column's block tick. W0 stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `BubbleColumnBlock.updateShape`. W0 stub: the state unchanged.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// `BubbleColumnBlock.canSurvive`: a bubble column, magma or soul sand below. W0 stub: `true`.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = (world, state, pos);
    true
}

/// `BubbleColumnBlock.updateColumn(level, pos, state)`: rebuilds the column above `pos`.
/// W0 stub: nothing.
pub fn update_column(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let _ = (world, pos, state);
}

/// `BubbleColumnBlock.pickupBlock`: the column becomes air, a water bucket. W0 stub: `None`.
pub fn pickup_block(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) -> Option<ItemStack> {
    let _ = (world, pos, state);
    None
}
