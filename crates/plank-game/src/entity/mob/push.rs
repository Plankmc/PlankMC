//! Mob pushing and cramming (M11a design §5 LT, M2.9): `pushEntities` with Paper's
//! `numCollisions` cap and the cramming roll.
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

use super::MobCtx;

/// `pushEntities` of the mob in `cx`.
pub fn push_entities(cx: &mut MobCtx<'_>) {}
