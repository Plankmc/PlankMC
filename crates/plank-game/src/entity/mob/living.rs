//! Living for stored mobs (M11a design §3.2, MB): the [`crate::living::LivingCtx`] of a mob
//! record and the mob as a damage victim.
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
    reason = "SK stub: MB fills the bodies and drops this allow"
)]

use crate::living::damage::{DamageSource, HurtOutcome};
use crate::living::{LivingCtx, LivingState};
use crate::world::BlockWorld;

/// The [`LivingCtx`] of the stored mob `id`: its real type, not a player, its equipment from
/// the mob state, position, motion, UUID and eyes from its base.
pub struct StoredMobLiving<'w> {
    /// The level.
    pub world: &'w mut dyn BlockWorld,
    /// The mob's entity id.
    pub id: i32,
    /// The living rules' outbox, translated into entity events afterwards.
    pub events: crate::living::LivingEvents,
}

/// `hurtServer` of the stored mob `id`: the damage pipeline over its living state, then the
/// mob's part (design §3.2). A missing or non-mob record refuses.
pub fn hurt_stored(
    world: &mut dyn BlockWorld,
    id: i32,
    source: &DamageSource,
    amount: f32,
) -> HurtOutcome {
    HurtOutcome::default()
}

/// Runs `f` on the living state of the stored mob `id` with its [`LivingCtx`]; `None` when
/// there is no such mob.
pub fn with_living<R>(
    world: &mut dyn BlockWorld,
    id: i32,
    f: impl FnOnce(&mut LivingState, &mut dyn LivingCtx) -> R,
) -> Option<R> {
    None
}
