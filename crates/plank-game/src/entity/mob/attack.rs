//! Mob melee (M11a design §5 DR, M3.1): `doHurtTarget` with enchantment damage, extra
//! knockback, post-attack effects and the burning zombie's ignite.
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
    reason = "SK stub: DR fills the bodies and drops this allow"
)]

use super::MobCtx;
use crate::entity::EntityRef;

/// `Mob.doHurtTarget(target)`: whether the hit went through.
pub fn do_hurt_target(cx: &mut MobCtx<'_>, target: EntityRef) -> bool {
    false
}
