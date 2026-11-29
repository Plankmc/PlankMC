//! `Sensing` (M11a design §3.3 GS): the per-tick line-of-sight cache.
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
    reason = "SK stub: GS fills the bodies and drops this allow"
)]

use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;

/// `Sensing`: who the mob saw and did not see this tick.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sensing {}

impl Sensing {
    /// `tick`: forgets the cache.
    pub fn clear(&mut self) {}

    /// `hasLineOfSight(entity)`, cached for the tick.
    pub fn has_line_of_sight(&mut self, mob: &mut MobCtx<'_>, entity: EntityRef) -> bool {
        false
    }
}
