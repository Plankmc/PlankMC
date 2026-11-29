//! `minecraft:husk` (M11a design §5 ZS): a zombie that does not burn, hunger on hit, the conversion to a zombie.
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
    reason = "SK stub: ZS fills the bodies and drops this allow"
)]

use super::super::Mob;
use super::super::MobCtx;
use super::super::sounds::MobSoundSet;
use crate::entity::ai::MobAi;
use crate::living::damage::{DamageSource, HurtOutcome};

/// `registerGoals` (or the brain) of a fresh mob of type `type_id`.
pub fn register_goals(ai: &mut MobAi, type_id: i32) {}

/// The species part of `aiStep`.
pub fn ai_step(cx: &mut MobCtx<'_>) {}

/// The species part of `actuallyHurt` after a hurt.
pub fn on_hurt(cx: &mut MobCtx<'_>, source: &DamageSource, outcome: &HurtOutcome) {}

/// The mob's sound events.
pub fn sounds(mob: &Mob, type_id: i32) -> MobSoundSet {
    MobSoundSet::default()
}

/// `getBaseExperienceReward`.
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    0
}
