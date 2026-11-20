//! Note blocks (M9 design D27, RS §1.10): the instrument from the blocks above and below (mob
//! heads included), use cycles `note`, attack plays, a rising power edge plays; `trigger_event`
//! plays the sound and sends the block event.
//!
//! W0 stubs (package R4); placement and shape updates are routed from `Family::NoteBlock`.

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::{Hand, Hit, PlaceContext, Placer};
use crate::interaction::use_on::InteractionResult;
use crate::world::BlockWorld;

/// `getStateForPlacement` (note blocks); `state` is the default state, fitted to water. W0 stub:
/// the state unchanged.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = (world, context);
    Some(state)
}

/// `updateShape` (note blocks). W0 stub: the state unchanged.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    update.state
}

/// `neighborChanged` (note blocks). W0 stub: nothing.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (world, state, pos, source_block, moved_by_piston);
}

/// `triggerEvent` (note blocks): `true` sends the `block_event` packet. W0 stub: `false`.
pub fn trigger_event(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    b0: i32,
    b1: i32,
) -> bool {
    let _ = (world, state, pos, b0, b1);
    false
}

/// `attack` (note blocks): a player started digging the block. W0 stub: nothing.
pub fn attack(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    let _ = (world, state, pos, player);
}

/// `useWithoutItem` (note blocks). W0 stub: `Pass`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let _ = (world, placer, state, pos);
    InteractionResult::Pass
}

/// `useItemOn` (note blocks). W0 stub: `TryWithEmptyHand` (the block's `useWithoutItem` runs).
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &ItemStack,
    state: u16,
    hit: &Hit,
) -> InteractionResult {
    let _ = (world, placer, hand, stack, state, hit);
    InteractionResult::TryWithEmptyHand
}
