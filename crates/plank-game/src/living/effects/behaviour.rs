//! The server behaviour of each effect (M10 design D27): the `base >> amplifier` intervals of
//! poison (25), wither (40) and regeneration (50), instant health and damage, absorption,
//! health boost, saturation, hunger, the attribute modifiers from the data scaled by
//! `amplifier + 1`, and the on-death and on-hurt hooks (weaving, wind charged; oozing and
//! infested spawn nothing until M11).
//!
//! W0 stub: no effect does anything. EF (W2) fills it.

use super::MobEffectInstance;
use crate::living::{LivingCtx, LivingState};

/// `MobEffect.shouldApplyEffectTickThisTick(duration, amplifier)` of `effect`.
pub fn should_apply_tick(effect: u32, duration: i32, amplifier: i32) -> bool {
    let _ = (effect, duration, amplifier);
    false
}

/// `MobEffect.applyEffectTick`: `false` removes the effect (poison at 1 health keeps it).
pub fn apply_tick(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    instance: &MobEffectInstance,
) -> bool {
    let _ = (state, ctx, instance);
    true
}

/// `MobEffect.applyInstantenousEffect` (instant health and damage).
pub fn apply_instant(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    effect: u32,
    amplifier: i32,
    health_multiplier: f64,
) {
    let _ = (state, ctx, effect, amplifier, health_multiplier);
}
