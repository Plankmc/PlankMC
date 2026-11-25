//! Shields and every `blocks_attacks` item (M10b design B40–B42; CB §1.11; X2 S5, S7, S14,
//! S15): blocking past the block delay, the damage pipeline's blocking hook (angle, damage
//! reductions, durability, Paper's outcome), disabling by axes, and blocked projectiles and
//! explosions.
//!
//! **Stubs (W1a):** nothing is ever blocked ([`apply_item_blocking`] returns 0,
//! [`is_blocking`] is false) and [`disable`] does nothing. SH (W1b) fills them and the
//! pipeline's blocking branch in [`crate::living::damage`].

use crate::living::damage::DamageSource;
use crate::living::{LivingCtx, LivingState};

/// Whether the living entity is blocking (B40): the item in use has `blocks_attacks` and its
/// use ticks are at least `round(block_delay_seconds × 20)` (a shield 5).
///
/// Stub (W1a): `false`; SH fills it.
pub fn is_blocking(state: &LivingState) -> bool {
    let _ = state;
    false
}

/// `LivingEntity.applyItemBlocking(level, source, damage)` (B40, B42): the damage the blocking
/// item takes off `amount` (0 when not blocking, for damage ≤ 0, `bypassed_by` types, piercing
/// arrows or a source without a position), with its durability, sounds and, for a direct
/// living attacker with an axe, [`disable`]. Called by the damage pipeline before armor.
///
/// Stub (W1a): 0, nothing blocked; SH fills it.
pub fn apply_item_blocking(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    source: &DamageSource,
    amount: f32,
) -> f32 {
    let _ = (state, ctx, source, amount);
    0.0
}

/// The blocking item is disabled for `seconds` (B41, `BlocksAttacks.disable`): its cooldown
/// group for `round(seconds × disable_cooldown_scale × 20)` ticks
/// ([`crate::living::LivingEvent::ItemCooldown`]), the use stopped
/// ([`crate::living::LivingEvent::StopUsingItem`]) and `item.shield.break`.
///
/// Stub (W1a): nothing; SH fills it.
pub fn disable(state: &mut LivingState, ctx: &mut dyn LivingCtx, seconds: f32) {
    let _ = (state, ctx, seconds);
}
