//! Mob conversions (M11a design D11, ZS): `convertTo` with the `entity.transform` hook (the
//! husk to a zombie; level event 1041).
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

use super::MobCtx;
use crate::hooks::TransformReason;

/// `convertTo(type)` of the mob in `cx`: the new mob's entity id, `None` when nothing
/// converted (the hook cancelled it).
pub fn convert_to(cx: &mut MobCtx<'_>, to_type: i32, reason: TransformReason) -> Option<i32> {
    None
}
