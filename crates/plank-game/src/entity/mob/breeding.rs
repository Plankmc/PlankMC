//! The generic breeding core (M11a design D2, GL, M2.10): age and age-up, forced age, the
//! age lock, love, mating, the child spawn and feeding, with design D8's particle draws.
#![allow(
    dead_code,
    unused_imports,
    unused_variables,
    clippy::unused_self,
    clippy::needless_pass_by_value,
    clippy::trivially_copy_pass_by_ref,
    clippy::unnecessary_wraps,
    clippy::too_many_arguments,
    clippy::return_self_not_must_use,
    reason = "SK stub: GL fills the bodies and drops this allow"
)]

use super::{Mob, MobCtx};
use crate::entity::ai::AiCx;
use crate::interaction::place_context::Hand;
use crate::interaction::use_on::InteractionResult;
use crate::living::damage::{DamageSource, HurtOutcome};

/// The breeding part of `Mob.aiStep` (`AgeableMob.aiStep`, `Animal.aiStep`).
pub fn ai_step(cx: &mut MobCtx<'_>) {}

/// `Animal.customServerAiStep`: a mob that is not an adult falls out of love.
pub fn custom_server_ai_step(cx: &mut AiCx<'_, '_>) {}

/// `Animal.actuallyHurt`'s love reset.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {}

/// `Animal.mobInteract` and `AgeableMob`'s spawn egg rules: feeding, love and age lock.
pub fn interact(cx: &mut MobCtx<'_>, player: i32, hand: Hand) -> InteractionResult {
    InteractionResult::Pass
}

/// `canFallInLove`.
pub fn can_fall_in_love(mob: &Mob) -> bool {
    false
}

/// `setInLove` with the `entity.enter_love_mode` hook.
pub fn set_in_love(cx: &mut MobCtx<'_>, player: Option<i32>) {}

/// `spawnChildFromBreeding` with the `entity.breed` hook: the child's entity id, `None` when
/// no child was added.
pub fn spawn_child(cx: &mut MobCtx<'_>, partner: i32) -> Option<i32> {
    None
}
