//! The redstone blocks' use by a player (M9 design D26–D28): [`crate::interaction::use_on`] asks
//! here first, before signs, doors and containers.
//!
//! * `useItemOn`: redstone ore lights up whatever the hand holds; a note block passes a mob
//!   head placed on its top;
//! * `useWithoutItem`: levers, buttons, note blocks (cycle `note`), redstone ore, the wire's
//!   dot/cross toggle, repeater delays and comparator modes.
//!
//! The dispatch is complete in W0; the per-block bodies are stubs (packages R3, R4, R5).

use plank_items::ItemStack;

use super::{button, comparator, lever, note, ore, repeater, wire};
use crate::blocks::reactor::{Reactor, reactor};
use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{InteractionResult, UseContext, UseOutcome};
use crate::world::BlockWorld;

fn outcome(result: InteractionResult) -> UseOutcome {
    UseOutcome {
        result,
        replies: Vec::new(),
    }
}

/// The clicked redstone block's `useItemOn`; `None` for blocks that are not redstone's.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    hand: Hand,
    stack: &mut ItemStack,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let placer = context.placer;
    match reactor(state) {
        Reactor::RedstoneOre => Some(outcome(ore::use_item_on(
            world, placer, hand, stack, state, &hit,
        ))),
        Reactor::NoteBlock => Some(outcome(note::use_item_on(
            world, placer, hand, stack, state, &hit,
        ))),
        _ => None,
    }
}

/// The clicked redstone block's `useWithoutItem`; `None` for blocks that are not redstone's.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let placer = context.placer;
    let pos = hit.pos;
    let result = match reactor(state) {
        Reactor::Wire => wire::use_without_item(world, placer, state, pos),
        Reactor::Lever => lever::use_without_item(world, placer, state, pos),
        Reactor::Button => button::use_without_item(world, placer, state, pos),
        Reactor::NoteBlock => note::use_without_item(world, placer, state, pos),
        Reactor::RedstoneOre => ore::use_without_item(world, placer, state, pos),
        Reactor::Repeater => repeater::use_without_item(world, placer, state, pos),
        Reactor::Comparator => comparator::use_without_item(world, placer, state, pos),
        _ => return None,
    };
    Some(outcome(result))
}
