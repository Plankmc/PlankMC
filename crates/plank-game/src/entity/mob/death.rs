//! Mob death (M11a design D7, LT): Paper's death order with the `entity.death` hook, and
//! `tickDeath`.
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
    reason = "SK stub: LT fills the bodies and drops this allow"
)]

use crate::living::damage::DamageSource;
use crate::world::BlockWorld;

/// `LivingEntity.die` of the stored mob `id`, killed by `source` (design D7).
pub fn die(world: &mut dyn BlockWorld, id: i32, source: &DamageSource) {}

/// `tickDeath` of the stored mob `id`: `deathTime` up to 20, then entity event 60 and the
/// removal.
pub fn tick_death(world: &mut dyn BlockWorld, id: i32) {}
