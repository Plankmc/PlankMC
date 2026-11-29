//! Living travel (M11a design §5 TR): `travel` and its parts hoisted from the application
//! into the domain, with a pluggable move step ([`TravelBody`]) so players keep their shim
//! and mobs move through `physics::movement`.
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
    reason = "SK stub: TR fills the bodies and drops this allow"
)]

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use crate::entity::mob::state::MobBody;
use crate::world::BlockWorld;

/// What `travel` remembers between ticks (TR moves today's fields here).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TravelState {}

/// What one move step did (TR moves today's fields here).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MoveResult {}

/// The facts of the move step (TR fills them).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TravelMoveFacts {}

/// A mob's drive: its inputs, speed, jump and float.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Drive {
    /// `xxa`.
    pub xxa: f32,
    /// `yya`.
    pub yya: f32,
    /// `zza`.
    pub zza: f32,
    /// `speed`.
    pub speed: f32,
    /// `jumping`.
    pub jumping: bool,
    /// Whether the navigation floats.
    pub can_float: bool,
}

/// What `travel` reads (TR moves today's fields here); `drive` is `None` for players.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TravelInput {
    /// The mob's drive, `None` for players.
    pub drive: Option<Drive>,
}

/// The body `travel` moves: live for mobs, fixed for players.
pub trait TravelBody {
    /// The level.
    fn world(&self) -> &dyn BlockWorld;
    /// Feet position.
    fn pos(&self) -> Vec3;
    /// The box.
    fn aabb(&self) -> Aabb;
    /// The move step.
    fn move_self(
        &mut self,
        delta: Vec3,
        facts: &TravelMoveFacts,
        state: &mut TravelState,
    ) -> MoveResult;
}

/// `LivingEntity.travel`.
pub fn travel(body: &mut dyn TravelBody, input: &TravelInput, state: &mut TravelState) {}

/// `moveRelative(speed, input)` with yaw `yaw`: the motion after the input.
pub fn move_relative(motion: Vec3, speed: f32, input: Vec3, yaw: f32) -> Vec3 {
    motion
}

/// `getFrictionInfluencedSpeed`.
pub fn friction_influenced_speed(
    on_ground: bool,
    speed: f32,
    friction: f32,
    flying_speed: f32,
) -> f32 {
    speed
}

/// `jumpFromGround`: the motion after a ground jump.
pub fn jump_from_ground(motion: Vec3, jump_power: f32, yaw: f32, sprinting: bool) -> Vec3 {
    motion
}

/// `jumpInLiquid`: +0.04, or +0.3 without float navigation.
pub fn jump_in_liquid(motion: Vec3, has_float_nav: bool) -> Vec3 {
    motion
}

/// The input decay of `aiStep`: `xxa` and `zza` times 0.98.
pub fn apply_input_decay(body: &mut MobBody) {}

/// `aiStep`'s small-motion cut: components below 0.003 become 0.
pub fn zero_small_motion(motion: Vec3) -> Vec3 {
    motion
}

/// The [`TravelBody`] of a stored mob: its move state taken out for the tick.
pub struct MobTravelBody<'w> {
    /// The level.
    pub world: &'w mut dyn BlockWorld,
    /// The mob's entity id.
    pub id: i32,
}
