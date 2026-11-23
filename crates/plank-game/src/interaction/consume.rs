//! Eating and consumables (M10 design D30, DM §1.5): `consumable` + `food` components,
//! `can_eat`, the use duration, the particles and consume sound cadence, completion (the
//! consume sound, every consumable listener, `on_consume_effects`, shrink and
//! `use_remainder`). Honey bottles, milk, suspicious stew and potions are consumables too.
//!
//! W0 stub: nothing is consumable. FO (W3) fills it.

use plank_items::ItemStack;

use crate::living::{LivingCtx, LivingState};

/// The use duration of `stack` in ticks (`consume_seconds × 20`), `None` when it is not a
/// consumable.
pub fn use_duration(stack: &ItemStack) -> Option<i32> {
    let _ = stack;
    None
}

/// `FoodProperties`' `canEat` gate for `state` (food below 20, `can_always_eat`,
/// creative-invulnerable players).
pub fn can_consume(state: &LivingState, stack: &ItemStack, invulnerable: bool) -> bool {
    let _ = (state, stack, invulnerable);
    false
}

/// `Consumable.emitParticlesAndSounds` during use (every 4 ticks after the first 7).
pub fn on_use_tick(state: &mut LivingState, ctx: &mut dyn LivingCtx, stack: &ItemStack) {
    let _ = (state, ctx, stack);
}

/// `Consumable.onConsume`: the effects, then the shrunk stack and its remainder (bowls,
/// bottles): what stays in the hand.
pub fn finish_consuming(
    state: &mut LivingState,
    ctx: &mut dyn LivingCtx,
    stack: ItemStack,
) -> ItemStack {
    let _ = (state, ctx);
    stack
}
