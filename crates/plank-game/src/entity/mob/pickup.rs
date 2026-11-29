//! Mob item pickup (M11a design §5 ZS, M2.3): `pickUpItem` with the `entity.pickup_item`
//! and `entity.drop_item` hooks.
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

/// The pickup part of `Mob.aiStep` for the mob in `cx`.
pub fn tick(cx: &mut MobCtx<'_>) {}

/// `equipItemIfPossible` of the item entity `item_entity`: whether the mob took it.
pub fn equip_item_if_possible(cx: &mut MobCtx<'_>, item_entity: i32) -> bool {
    false
}
