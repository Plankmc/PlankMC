//! The living tick (M10 design D8, D33): the players' `commonTick` part at the start of the
//! entity phase ([`common_tick`]) and the player living tick of step 6b″ ([`player_tick`]:
//! the base tick, effects, item use, the combat tracker, `aiStep`, the touch of items and
//! orbs, the attack-strength ticker, cooldowns, then `FoodData.tick`).
//!
//! W0 stub: nothing changes. PL (W2) fills it.

use super::{LivingCtx, LivingState};

/// D8 (a): the part of `Entity.tick` vanilla runs for a player in the entity list:
/// `invulnerable_time − 1` and `damage_cooldown − 1`.
pub fn common_tick(state: &mut LivingState) {
    let _ = state;
}

/// D33: one player living tick (step 6b″), in vanilla's order.
pub fn player_tick(state: &mut LivingState, ctx: &mut dyn LivingCtx) {
    let _ = (state, ctx);
}
