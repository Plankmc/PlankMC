//! Cushions (`minecraft:cushion`): placing one from its item, sitting on it and breaking it.
//!
//! A cushion is a static record: a stored one is loaded, shown and saved. Nothing else
//! happens to it yet: it is not placed by its item, a click does not seat the player, a hit
//! does not break it and its tick does nothing.

use plank_items::ItemStack;

use crate::entity::players::PlayerPort;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::interaction::use_on::{InteractionResult, UseOutcome};
use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

/// `CushionItem.useOn`: places the cushion of `stack` on `hit`; `None` when the item does
/// nothing here.
pub fn use_item(
    _world: &mut dyn BlockWorld,
    _placer: &Placer,
    _hand: Hand,
    _stack: &mut ItemStack,
    _hit: Hit,
) -> Option<UseOutcome> {
    None
}

/// `hurtServer` of the cushion `id`, an attack included: whether the hurt counted.
pub fn hurt(_world: &mut dyn BlockWorld, _id: i32, _source: &DamageSource) -> bool {
    false
}

/// `Cushion.interact`: the player `player` clicks the cushion `id` to sit on it.
pub fn interact(
    _world: &mut dyn BlockWorld,
    _players: &mut dyn PlayerPort,
    _id: i32,
    _player: i32,
    _sneaking: bool,
) -> InteractionResult {
    InteractionResult::Pass
}

/// The tick of the cushion `id`.
pub fn tick(_world: &mut dyn BlockWorld, _id: i32) {}
