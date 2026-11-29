//! Random positions (M11a design §5 NV): `DefaultRandomPos`, `LandRandomPos` and `GoalUtils`,
//! with their `E` draws in vanilla's order.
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
    reason = "SK stub: NV fills the bodies and drops this allow"
)]

use plank_types::Vec3;

use super::Navigator;
use crate::entity::mob::MobCtx;

/// `DefaultRandomPos.getPos(mob, h, v)`.
pub fn default_pos(cx: &mut MobCtx<'_>, nav: &dyn Navigator, h: i32, v: i32) -> Option<Vec3> {
    None
}

/// `DefaultRandomPos.getPosTowards(mob, h, v, towards, maxAngle)`.
pub fn default_pos_towards(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: i32,
    v: i32,
    towards: Vec3,
    max_angle: f64,
) -> Option<Vec3> {
    None
}

/// `DefaultRandomPos.getPosAway(mob, h, v, away)`.
pub fn default_pos_away(
    cx: &mut MobCtx<'_>,
    nav: &dyn Navigator,
    h: i32,
    v: i32,
    away: Vec3,
) -> Option<Vec3> {
    None
}

/// `LandRandomPos.getPos(mob, h, v)`.
pub fn land_pos(cx: &mut MobCtx<'_>, nav: &dyn Navigator, h: i32, v: i32) -> Option<Vec3> {
    None
}
