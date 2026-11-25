//! The TRIGGER explosion's block reactions (M10b design B28; X1 S7): wooden doors (both
//! halves), wooden trapdoors and every fence gate toggle with their sound, buttons press
//! (released on the usual delay), levers toggle, bells ring (`block.bell.use`, volume 2), lit
//! candles and candle cakes go out (`block.candle.extinguish`); iron doors, iron trapdoors and
//! copper bulbs never react. TRIGGER never breaks blocks.
//!
//! [`crate::blocks::families::FamiliesBehaviour`] routes `on_explosion_hit` of doors,
//! trapdoors, fence gates, buttons, levers, bells, candles and candle cakes here when the
//! explosion's interaction is TRIGGER (the routing is [`reacts`]).
//!
//! **Stub (W1a):** [`on_explosion_hit`] delegates to the default (which does nothing for
//! TRIGGER). WT (W1b) fills it.

use plank_types::BlockPos;

use super::reactor::{Reactor, reactor};
use crate::world::BlockWorld;
use crate::world::explosion::{self, ExplosionDrops, ExplosionParams};

/// Whether the block of `state` is routed here for a TRIGGER explosion: doors, trapdoors,
/// fence gates, buttons, levers, bells, candles and candle cakes (iron ones included; the
/// reaction itself skips them).
pub fn reacts(state: u16) -> bool {
    if matches!(
        reactor(state),
        Reactor::Door
            | Reactor::Trapdoor
            | Reactor::FenceGate
            | Reactor::Button
            | Reactor::Lever
            | Reactor::Bell
    ) {
        return true;
    }
    let name = plank_data::blocks::block_of_state(state).map_or("", |block| block.name);
    name.ends_with("candle") || name.ends_with("candle_cake")
}

/// `onExplosionHit` of a block [`reacts`] accepts under a TRIGGER explosion (B28).
///
/// Stub (W1a): [`explosion::default_on_explosion_hit`]; WT fills it.
pub fn on_explosion_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
    drops: &mut ExplosionDrops,
) {
    explosion::default_on_explosion_hit(world, state, pos, explosion, drops);
}
