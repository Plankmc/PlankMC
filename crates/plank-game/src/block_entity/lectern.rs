//! Lecterns (M9b design D35; package ST): the live state (the book and the page), a book
//! placed by use, the `lectern` menu, the page pulse (`powered` for 2 ticks) and its signals.
//!
//! W0 stubs: lecterns keep M7's use (the click is consumed) and are not signal sources.

use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::{BlockWorld, Direction};

/// A lectern's own live keys (the store's variant, its keys and codec: package BE or the owner, D23). W0 stub:
/// no fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LecternLive {}

impl LecternLive {
    /// Decodes the keys this kind owns from a block entity's NBT. W0 stub: the default.
    pub fn decode(nbt: &Compound) -> Self {
        let _ = nbt;
        Self::default()
    }

    /// Writes the keys this kind owns into `nbt`. W0 stub: nothing.
    pub fn encode(&self, nbt: &mut Compound) {
        let _ = nbt;
    }
}

/// `LecternBlock.useItemOn`: a book is put on the lectern; `None` when this does not handle
/// the click (M7's [`crate::blocks::families::tier2_lectern::use_item_on`] decides then). W0
/// stub: `None`.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, hand, stack, state, hit);
    None
}

/// `LecternBlock.useWithoutItem`: the menu of the book on it; `None` when this does not
/// handle the click (the application's container hook then consumes it, as in M7). W0 stub:
/// `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}

/// The scheduled tick: the page pulse ends (`powered` false, flags 3, updates below). W0
/// stub: nothing.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let _ = (world, state, pos);
}

/// `isSignalSource`. W0 stub: `false`.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    false
}

/// `getSignal` (15 while `powered`). W0 stub: 0.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, state, pos, direction);
    0
}

/// `getDirectSignal` (15 upwards while `powered`). W0 stub: 0.
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    let _ = (world, state, pos, direction);
    0
}
