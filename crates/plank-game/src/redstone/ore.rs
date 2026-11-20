//! Redstone ore (M9 design D27, D10): lit by use or attack, unlit by its random tick.
//!
//! W0 stubs (package R4).

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::InteractionResult;
use crate::world::BlockWorld;
use crate::world::random::SimpleRandom;

/// `attack` (redstone ore): a player started digging the block. W0 stub: nothing.
pub fn attack(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    let _ = (world, state, pos, player);
}

/// `randomTick` (redstone ore). W0 stub: nothing.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = (world, state, pos, random);
}

/// `useWithoutItem` (redstone ore). W0 stub: `Pass`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let _ = (world, placer, state, pos);
    InteractionResult::Pass
}

/// `useItemOn` (redstone ore). W0 stub: `TryWithEmptyHand` (the block's `useWithoutItem` runs).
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
