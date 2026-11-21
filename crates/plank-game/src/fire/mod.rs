//! Fire (M9b design D20–D22; package FI): fire and soul fire (placement state, survival,
//! the scheduled tick that ages, burns out and spreads, rain, `infiniburn`), lava ignition
//! ([`crate::fluids::lava::random_tick`]), fire starters (flint and steel, fire charges, the
//! dispenser's flint and steel), TNT left as it is, and nether portals (lighting a frame, the
//! portal block's survival).
//!
//! * [`place`]: the fire family (placement, survival, shape updates), `onPlace` (portal
//!   lighting, fire's first tick), breaking fire (level event 1009) and
//!   `BaseFireBlock.canBePlacedAt`;
//! * [`tick`]: fire's scheduled tick;
//! * [`portal`]: `PortalShape` (finding and filling an empty obsidian frame) and the nether
//!   portal's family;
//! * [`starter`]: flint and steel and fire charges used on blocks, TNT clicked with them and
//!   the dispenser's flint and steel.
//!
//! **TNT** (lead decision; §5 "TNT and fire"): fire writes nothing to TNT and nothing primes
//! it. Paper primes TNT reached by fire, clicked with flint and steel or a fire charge, or in
//! front of a dispenser's flint and steel (M10 brings the entity).
//!
//! Flammability (`FireBlock`'s ignite and burn odds, `ignitedByLava`) comes from the data probe
//! ([`plank_data::physics::StatePhysics`], M9b D36): waterlogged states have no odds.

pub mod place;
pub mod portal;
pub mod starter;
pub mod tick;

use std::sync::OnceLock;

use plank_data::blocks::BLOCKS;

use crate::blocks::families::state;

/// Paper's `environment.fire-tick-delay` (default 30; vanilla's constant): the fixed part of
/// fire's tick delay.
pub const FIRE_TICK_DELAY: i32 = 30;
/// The random part of fire's tick delay: `nextInt(10)` of the level random.
pub const FIRE_TICK_SPREAD: i32 = 10;
/// `FireBlock.MAX_AGE`.
pub const MAX_AGE: i32 = 15;
/// `LevelEvent.SOUND_EXTINGUISH_FIRE`: fire broken by a player.
pub const EXTINGUISH_EVENT: i32 = 1009;

/// `#minecraft:soul_fire_base_blocks` (soul sand, soul soil).
pub const SOUL_FIRE_BASE: &str = "minecraft:soul_fire_base_blocks";
/// `#minecraft:nether_portal_frame` (obsidian).
pub const PORTAL_FRAME: &str = "minecraft:nether_portal_frame";
/// `#minecraft:fire` (fire, soul fire).
pub const FIRE_TAG: &str = "minecraft:fire";
/// `#minecraft:blocks_lava_fire_spread`: a block lava's rising walk stops at.
pub const BLOCKS_LAVA_FIRE_SPREAD: &str = "minecraft:blocks_lava_fire_spread";

/// The default state of block `name`, looked up once.
fn cached(cell: &OnceLock<u16>, name: &str) -> u16 {
    *cell.get_or_init(|| {
        plank_data::blocks::default_state(name)
            .unwrap_or_else(|| panic!("generated data has no {name}"))
    })
}

/// `minecraft:fire`'s default state (age 0, no side flags).
pub fn fire_default() -> u16 {
    static FIRE: OnceLock<u16> = OnceLock::new();
    cached(&FIRE, "minecraft:fire")
}

/// `minecraft:soul_fire`'s state.
pub fn soul_fire_default() -> u16 {
    static SOUL_FIRE: OnceLock<u16> = OnceLock::new();
    cached(&SOUL_FIRE, "minecraft:soul_fire")
}

/// `minecraft:nether_portal`'s default state (axis x).
pub fn portal_default() -> u16 {
    static PORTAL: OnceLock<u16> = OnceLock::new();
    cached(&PORTAL, "minecraft:nether_portal")
}

/// Whether `state` is a state of `minecraft:fire` (`state.is(Blocks.FIRE)`).
pub fn is_fire(state: u16) -> bool {
    state::same_block(state, fire_default())
}

/// Whether `state` is soul fire.
pub fn is_soul_fire(state: u16) -> bool {
    state::same_block(state, soul_fire_default())
}

/// Whether `state` is a nether portal block.
pub fn is_portal(state: u16) -> bool {
    state::same_block(state, portal_default())
}

/// `FireBlock.getIgniteOdds(state)`: the probe's ignite odds (0 when waterlogged).
pub fn ignite_odds(state: u16) -> i32 {
    plank_data::physics::state(state).map_or(0, |p| i32::from(p.ignite_odds))
}

/// `FireBlock.getBurnOdds(state)`: the probe's burn odds (0 when waterlogged).
pub fn burn_odds(state: u16) -> i32 {
    plank_data::physics::state(state).map_or(0, |p| i32::from(p.burn_odds))
}

/// `FireBlock.canBurn(state)`: ignite odds above 0.
pub fn can_burn(state: u16) -> bool {
    ignite_odds(state) > 0
}

/// `BlockState.ignitedByLava()` (the probe's flag).
pub fn ignited_by_lava(state: u16) -> bool {
    plank_data::physics::state(state).is_some_and(|p| p.ignited_by_lava)
}

/// Membership of a block tag by `minecraft:block` id, computed once per tag.
fn tag_table(tag: &str) -> Vec<bool> {
    let mut table = vec![false; BLOCKS.len()];
    let entries = plank_data::tags::registry_tag("minecraft:block", tag)
        .unwrap_or_else(|| panic!("generated data has no #{tag}"));
    for id in entries.ids {
        if let Some(slot) = usize::try_from(*id).ok().and_then(|i| table.get_mut(i)) {
            *slot = true;
        }
    }
    table
}

/// Whether the block of `state` is in the tag whose table lives in `cell`.
fn in_cached_tag(cell: &OnceLock<Vec<bool>>, tag: &str, state: u16) -> bool {
    let table = cell.get_or_init(|| tag_table(tag));
    plank_data::blocks::block_index(state).is_some_and(|i| table.get(i).copied().unwrap_or(false))
}

/// `SoulFireBlock.canSurviveOnBlock`: `#soul_fire_base_blocks`.
pub fn is_soul_fire_base(state: u16) -> bool {
    static TABLE: OnceLock<Vec<bool>> = OnceLock::new();
    in_cached_tag(&TABLE, SOUL_FIRE_BASE, state)
}

/// `PortalShape.FRAME`: `#nether_portal_frame`.
pub fn is_portal_frame(state: u16) -> bool {
    static TABLE: OnceLock<Vec<bool>> = OnceLock::new();
    in_cached_tag(&TABLE, PORTAL_FRAME, state)
}

/// `#blocks_lava_fire_spread`.
pub fn blocks_lava_fire_spread(state: u16) -> bool {
    static TABLE: OnceLock<Vec<bool>> = OnceLock::new();
    in_cached_tag(&TABLE, BLOCKS_LAVA_FIRE_SPREAD, state)
}

/// `#minecraft:fire`.
pub fn in_fire_tag(state: u16) -> bool {
    static TABLE: OnceLock<Vec<bool>> = OnceLock::new();
    in_cached_tag(&TABLE, FIRE_TAG, state)
}

#[cfg(test)]
mod tests;
