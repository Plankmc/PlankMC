//! Mob shots (M11a design §5 ZS): the skeleton's arrow (`getMobArrow`, the damage draws, the
//! inaccuracy by difficulty, pickup disallowed), with `entity.shoot_bow` and then
//! `projectile.launch`.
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

use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;

/// Shoots an arrow from the mob in `cx` at `target` with draw `power`; the arrow's entity
/// id, `None` when nothing was shot (a hook cancelled it).
pub fn shoot_arrow(cx: &mut MobCtx<'_>, target: EntityRef, power: f32) -> Option<i32> {
    None
}
