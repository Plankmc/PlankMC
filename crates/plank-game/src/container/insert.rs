//! Inserting items into a container block (`HopperBlockEntity.addItem` rules, M9 design D29):
//! the slots exposed on the face, `canPlaceItemThroughFace`, merging, shulker boxes refusing
//! shulker boxes. Droppers use it now, hoppers in M9b. Only the M9 containers (the chest
//! family, barrels, shulker boxes, dispensers, droppers, hoppers, crafters) accept items.
//!
//! W0 stub (package R8).

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// Inserts `stack` into the container at `pos` through its `face`; returns what did not fit
/// (the whole stack when `pos` holds no M9 container). W0 stub: nothing fits.
pub fn insert(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    face: Direction,
    stack: ItemStack,
) -> ItemStack {
    let _ = (world, pos, face);
    stack
}
