//! The lead item on blocks (M11d LD): `LeadItem.useOn`, tying the player's leashed mobs to a
//! fence block through a leash knot.
//!
//! The clicked block must be in `#minecraft:fences` and the user a player; the mobs the
//! player holds within 32 blocks of the block's centre attach to the knot there (created
//! when missing). The lead is not consumed. When nothing attached the use passes, so the
//! block (or the placement of a block item) still gets its turn.

use plank_items::ItemStack;
use plank_types::{BlockPos, GameMode};

use super::place_context::Placer;
use super::use_on::{InteractionResult, SwingSource, UseOutcome};
use crate::entity::mob::leash;
use crate::world::BlockWorld;

/// `LeadItem.useOn` for the clicked block `pos`; `None` when the lead rules do not take it.
pub fn use_on(world: &mut dyn BlockWorld, placer: &Placer, pos: BlockPos) -> Option<UseOutcome> {
    if placer.mode == GameMode::Spectator || !leash::is_fence(world.as_dyn(), pos) {
        return None;
    }
    if !leash::bind_player_mobs(world, placer.uuid, pos) {
        return None;
    }
    Some(UseOutcome::of(InteractionResult::Success(
        SwingSource::Server,
    )))
}

/// Whether a stack is a lead item.
pub fn is_lead(stack: &ItemStack) -> bool {
    stack.item().name() == "minecraft:lead"
}
