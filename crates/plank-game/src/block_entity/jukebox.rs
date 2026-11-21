//! Jukeboxes (M9b design D35; package ST): the live state (the record and the song's
//! progress), the ticker that ends the song (level event 1011), a disc inserted by use (level
//! event 1010) and ejected by use.
//!
//! W0 stubs.

use plank_items::ItemStack;
use plank_nbt::Compound;
use plank_types::BlockPos;

use crate::interaction::place_context::{Hand, Hit};
use crate::interaction::use_on::{UseContext, UseOutcome};
use crate::world::BlockWorld;

/// A jukebox's own live keys (the store's variant, its keys and codec: package BE or the owner, D23). W0 stub:
/// no fields.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct JukeboxLive {}

impl JukeboxLive {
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

/// The ticker of jukeboxes (only while `has_record`). W0 stub: nothing.
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let _ = (world, pos);
}

/// `JukeboxBlock.useItemOn`: a `jukebox_playable` disc is inserted; `None` when the click is
/// not the jukebox's. W0 stub: `None`.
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

/// `JukeboxBlock.useWithoutItem`: the disc is ejected; `None` when the click is not the
/// jukebox's. W0 stub: `None`.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    context: &mut UseContext<'_, '_>,
    state: u16,
    hit: Hit,
) -> Option<UseOutcome> {
    let _ = (world, context, state, hit);
    None
}
