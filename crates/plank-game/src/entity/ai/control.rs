//! The mob controls (M11a design §3.3 GS, A4): move, look, jump and body rotation.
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

use super::Navigator;
use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::entity::mob::state::MobBody;

/// `MoveControl`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MoveControl {}

impl MoveControl {
    /// `setWantedPosition(x, y, z, speed)`.
    pub fn set_wanted_position(&mut self, x: f64, y: f64, z: f64, speed: f64) {}

    /// `strafe(forward, right)`.
    pub fn strafe(&mut self, forward: f32, right: f32) {}

    /// `tick`.
    pub fn tick(&mut self, mob: &mut MobCtx<'_>, nav: &mut dyn Navigator) {}
}

/// `LookControl`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LookControl {}

impl LookControl {
    /// `setLookAt(x, y, z, yMax, xMax)`.
    pub fn set_look_at(&mut self, x: f64, y: f64, z: f64, y_max: f32, x_max: f32) {}

    /// `setLookAt(entity, yMax, xMax)`.
    pub fn set_look_at_entity(
        &mut self,
        mob: &MobCtx<'_>,
        target: EntityRef,
        y_max: f32,
        x_max: f32,
    ) {
    }

    /// `tick`.
    pub fn tick(&mut self, mob: &mut MobCtx<'_>) {}
}

/// `JumpControl`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JumpControl {}

impl JumpControl {
    /// `jump`.
    pub fn jump(&mut self) {}

    /// `tick`.
    pub fn tick(&mut self, mob: &mut MobCtx<'_>) {}
}

/// `BodyRotationControl`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodyRotationControl {}

impl BodyRotationControl {
    /// `clientTick` on the server: the body follows the head or the movement.
    pub fn tick(&mut self, body: &mut MobBody, moved: bool) {}
}
