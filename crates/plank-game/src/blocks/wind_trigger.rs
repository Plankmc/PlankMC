//! The TRIGGER explosion's block reactions (M10b design B28; X1 S7): each block's
//! `onExplosionHit` when the explosion `canTriggerBlocks` (a TRIGGER interaction; a breeze
//! charge's also needs `mob_griefing`, a player's wind charge does not):
//!
//! * Doors (the lower half; every set but iron, copper included): `open` toggled with flags 10
//!   (the upper half follows through its shape update), then the set's open or close sound;
//!   not while powered.
//! * Trapdoors (every set but iron): `open` toggled with flags 2, a water tick when
//!   waterlogged, then the sound; not while powered.
//! * Fence gates: `open` toggled with flags 3 (the facing kept), then the sound; not while
//!   powered.
//! * Buttons: pressed ([`crate::redstone::button::press`]: released on the usual delay with
//!   `click_off`); not while already pressed.
//! * Levers: pulled ([`crate::redstone::lever::pull`]).
//! * Bells: rung towards their facing ([`crate::redstone::bell::attempt_to_ring`]:
//!   `block.bell.use`, volume 2).
//! * Lit candles and candle cakes: `lit` cleared with flags 11, then
//!   `block.candle.extinguish` (volume 1, pitch 1; the smoke particles are client-side).
//!
//! The open and close sounds go to everyone (no player), volume 1, pitch `0.9 + 0.1 ×
//! nextFloat()` from the level random. Copper bulbs are not routed here and never react;
//! beehives and creaking hearts are M11's (design §5). TRIGGER never breaks a block: the
//! default `onExplosionHit` that follows does nothing for it.
//!
//! [`crate::blocks::families::FamiliesBehaviour`] routes `on_explosion_hit` of doors,
//! trapdoors, fence gates, buttons, levers, bells, candles and candle cakes here when the
//! explosion's interaction is TRIGGER (the routing is [`reacts`]).

use plank_types::BlockPos;

use super::families::state::{get, get_bool, name, with_bool};
use super::reactor::{Reactor, reactor};
use crate::loot::random::RandomSource;
use crate::redstone::interact::play_sound;
use crate::world::BlockWorld;
use crate::world::events::SoundSource;
use crate::world::explosion::{
    self, BlockInteraction, ExplosionDrops, ExplosionParams, WindSource,
};
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, GameEventContext, block_center};

/// The sound of a candle going out.
pub const EXTINGUISH_SOUND: &str = "minecraft:block.candle.extinguish";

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
    is_candle(state)
}

/// A candle or a candle cake.
fn is_candle(state: u16) -> bool {
    let name = name(state);
    name.ends_with("candle") || name.ends_with("candle_cake")
}

/// `ServerExplosion.canTriggerBlocks`: a TRIGGER interaction, and for a breeze's wind charge
/// only while `mob_griefing` is on (a player's wind charge is not gated by the rule).
pub fn can_trigger_blocks(world: &dyn BlockWorld, explosion: &ExplosionParams) -> bool {
    explosion.interaction == BlockInteraction::TriggerBlock
        && (explosion::wind_source(world, explosion.source) != WindSource::BreezeWindCharge
            || world.context_ref().rules.mob_griefing)
}

/// `onExplosionHit` of a block [`reacts`] accepts (B28): the reaction of the module
/// documentation when the explosion triggers blocks, then the default (nothing for TRIGGER).
pub fn on_explosion_hit(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    explosion: &ExplosionParams,
    drops: &mut ExplosionDrops,
) {
    if can_trigger_blocks(world.as_dyn(), explosion) {
        react(world, state, pos);
    }
    explosion::default_on_explosion_hit(world, state, pos, explosion, drops);
}

/// The reaction of the block `state` at `pos` (see the module documentation).
fn react(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let powered = get_bool(state, "powered");
    match reactor(state) {
        Reactor::Door => {
            if get(state, "half") == Some("lower") && opens_by_wind(state) && !powered {
                let open = !get_bool(state, "open");
                world.set_block_default(
                    pos,
                    with_bool(state, "open", open),
                    UpdateFlags::CLIENTS | UpdateFlags::IMMEDIATE,
                );
                toggle_sound(world, state, pos, open);
                post_toggle_event(world, pos, open, None);
            }
        }
        Reactor::Trapdoor => {
            if opens_by_wind(state) && !powered {
                let open = !get_bool(state, "open");
                let toggled = with_bool(state, "open", open);
                world.set_block_default(pos, toggled, UpdateFlags::CLIENTS);
                if super::families::waterlogged(toggled) {
                    super::families::schedule_water_tick(world, pos);
                }
                toggle_sound(world, state, pos, open);
                post_toggle_event(world, pos, open, None);
            }
        }
        Reactor::FenceGate => {
            if !powered {
                let open = !get_bool(state, "open");
                world.set_block_default(pos, with_bool(state, "open", open), UpdateFlags::ALL);
                toggle_sound(world, state, pos, open);
                // `GameEvent.Context.of(state)`: the state before the toggle.
                post_toggle_event(world, pos, open, Some(state));
            }
        }
        Reactor::Button => {
            if !powered {
                crate::redstone::button::press(world, state, pos, None);
            }
        }
        Reactor::Lever => crate::redstone::lever::pull(world, state, pos),
        Reactor::Bell => {
            crate::redstone::bell::attempt_to_ring(world, pos, None, None);
        }
        _ => {
            if is_candle(state) && get_bool(state, "lit") {
                world.set_block_default(
                    pos,
                    with_bool(state, "lit", false),
                    UpdateFlags::ALL_IMMEDIATE,
                );
                play_sound(
                    world,
                    pos,
                    EXTINGUISH_SOUND,
                    SoundSource::Blocks,
                    1.0,
                    1.0,
                    None,
                );
            }
        }
    }
}

/// `BlockSetType.canOpenByWindCharge`: every door and trapdoor set but iron.
fn opens_by_wind(state: u16) -> bool {
    !matches!(
        name(state),
        "minecraft:iron_door" | "minecraft:iron_trapdoor"
    )
}

/// The `block_open`/`block_close` of a toggled door, trapdoor or gate: `setOpen`'s and
/// `playSound`'s `gameEvent(null, …)` at `pos` (the affected state only for a gate).
fn post_toggle_event(world: &mut dyn BlockWorld, pos: BlockPos, open: bool, affected: Option<u16>) {
    let event = if open {
        GameEvent::BLOCK_OPEN
    } else {
        GameEvent::BLOCK_CLOSE
    };
    let context = affected.map_or_else(GameEventContext::default, GameEventContext::of_state);
    world.post_game_event(event, block_center(pos), &context);
}

/// The open or close sound of a door, trapdoor or gate of `state` for everyone, pitch from the
/// level random.
fn toggle_sound(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, open: bool) {
    let pitch = world.context().random.next_float() * 0.1 + 0.9;
    play_sound(
        world,
        pos,
        &crate::redstone::openable::toggle_sound(state, open),
        SoundSource::Blocks,
        1.0,
        pitch,
        None,
    );
}

#[cfg(test)]
mod tests;
