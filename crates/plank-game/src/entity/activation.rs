//! Paper's entity activation range (M10 design D7, `PF4`): activation boxes per player per
//! activation type, refreshed every tick; the 200-tick first-tick immunity; immunity checks
//! every 20 ticks; items' full tick when `(tick_count + id) % 4 == 0` and inactive ticks
//! otherwise; TNT and falling blocks never throttled; the "temporarily active" self-move
//! cancel for non-items; the piston keep-alive (20 ticks). Paper's settings are hard-wired to
//! their defaults (D2).
//!
//! W0 stub: every entity is active. EA (W1) ports it.

use crate::world::BlockWorld;

/// `entity-activation-range.misc-activation-range`.
pub const MISC_RANGE: i32 = 16;
/// `entity-activation-range.animals-activation-range`.
pub const ANIMALS_RANGE: i32 = 32;
/// `entity-activation-range.monsters-activation-range`.
pub const MONSTERS_RANGE: i32 = 32;
/// `entity-activation-range.raiders-activation-range`.
pub const RAIDERS_RANGE: i32 = 64;
/// `entity-activation-range.water-activation-range`.
pub const WATER_RANGE: i32 = 16;
/// `entity-activation-range.villagers-activation-range`.
pub const VILLAGERS_RANGE: i32 = 32;
/// `entity-activation-range.flying-monsters-activation-range`.
pub const FLYING_MONSTERS_RANGE: i32 = 32;
/// Ticks of Paper's first-tick immunity.
pub const FIRST_TICK_IMMUNITY: i32 = 200;
/// Ticks a piston keeps a moved entity active.
pub const PISTON_KEEP_ALIVE: i32 = 20;

/// Step 6b (c): refreshes every player's activation boxes and marks the active entities.
pub fn update_activation(world: &mut dyn BlockWorld) {
    let _ = world;
}

/// Whether the entity `id` gets its full tick this tick (`ActivationRange.checkIfActive`).
pub fn is_active(world: &dyn BlockWorld, id: i32) -> bool {
    let _ = (world, id);
    true
}
