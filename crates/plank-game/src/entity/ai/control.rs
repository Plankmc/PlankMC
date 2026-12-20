//! The mob controls (M11a design §3.3 GS, A4): move, look, jump and body rotation, plus the
//! rotation helpers they share (`Mth.wrapDegrees`, `degreesDifference`, `rotateIfNecessary`,
//! `Control.rotateTowards`, `MoveControl.rotlerp`).
//!
//! Each control keeps vanilla's fields. The math runs on plain values (the `*_step`
//! functions and the helpers) so it is testable without a level; the `tick` methods read and
//! write the mob through [`MobCtx`].

use std::borrow::Cow;

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::Navigator;
use crate::attribute::definitions::names;
use crate::entity::EntityRef;
use crate::entity::mob::MobCtx;
use crate::entity::mob::state::MobBody;
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::util::mth::{cos, sin};

/// `MoveControl.MIN_SPEED_SQR` (a float constant compared as a double).
const MIN_SPEED_SQR: f32 = 2.500_000_3e-7;
/// `Mob.getMaxHeadXRot()` (no reference mob overrides it).
pub const DEFAULT_MAX_HEAD_X_ROT: f32 = 40.0;
/// `Mob.getHeadRotSpeed()` (no reference mob overrides it).
pub const DEFAULT_HEAD_ROT_SPEED: f32 = 10.0;
/// `minecraft:step_height` (`LivingEntity.maxUpStep`).
const STEP_HEIGHT: &str = "minecraft:step_height";
/// `(float) Math.PI`, as the controls' degree conversions use it.
const PI_F32: f32 = std::f32::consts::PI;
/// The look offsets below which an axis is left alone (`1.0E-5F`).
const LOOK_EPSILON: f32 = 1.0e-5;

/// `Mth.wrapDegrees(float)`: into `[-180, 180)`.
pub fn wrap_degrees(angle: f32) -> f32 {
    let mut normalized = angle % 360.0;
    if normalized >= 180.0 {
        normalized -= 360.0;
    }
    if normalized < -180.0 {
        normalized += 360.0;
    }
    normalized
}

/// `Mth.floor(double)`.
fn floor(value: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)] // vanilla's (int) cast
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated - 1
    } else {
        truncated
    }
}

/// `Mth.clamp(float)`.
fn clamp(value: f32, min: f32, max: f32) -> f32 {
    if value < min { min } else { value.min(max) }
}

/// `Mth.degreesDifference(from, to)`: the wrapped `to - from`.
pub fn degrees_difference(from: f32, to: f32) -> f32 {
    wrap_degrees(to - from)
}

/// `Mth.rotateIfNecessary(base, target, max)`: `base` pulled to within `max` of `target`.
pub fn rotate_if_necessary(base: f32, target: f32, max: f32) -> f32 {
    let delta = clamp(degrees_difference(base, target), -max, max);
    target - delta
}

/// `Control.rotateTowards(from, to, maxRot)`: at most `max` toward `to` (the result is not
/// wrapped).
pub fn rotate_towards(from: f32, to: f32, max: f32) -> f32 {
    from + clamp(degrees_difference(from, to), -max, max)
}

/// `MoveControl.rotlerp(a, b, max)`: at most `max` toward `b`, the result wrapped into
/// `[0, 360]`.
pub fn rotlerp(a: f32, b: f32, max: f32) -> f32 {
    let diff = clamp(wrap_degrees(b - a), -max, max);
    let result = a + diff;
    if result < 0.0 {
        result + 360.0
    } else if result > 360.0 {
        result - 360.0
    } else {
        result
    }
}

/// `Mob.clampHeadRotationToBody()` (the armadillo calls it directly): the head pulled to
/// within `limit` of the body.
pub fn clamp_head_rotation_to_body(body: &mut MobBody, limit: f32) {
    let head = body.head_yaw;
    let delta = wrap_degrees(body.body_yaw - head);
    let target = clamp(delta, -limit, limit);
    body.head_yaw = head + delta - target;
}

/// The yaw that faces `(dx, dz)` (`atan2(dz, dx)` in degrees minus 90, with vanilla's table
/// `Mth.atan2`).
fn yaw_toward(dx: f64, dz: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation)] // vanilla's (float) cast
    let degrees = (crate::util::mth::atan2(dz, dx) * 180.0 / f64::from(PI_F32)) as f32;
    degrees - 90.0
}

/// `MoveControl.Operation`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MoveOperation {
    /// `WAIT`.
    #[default]
    Wait,
    /// `MOVE_TO`.
    MoveTo,
    /// `STRAFE`.
    Strafe,
    /// `JUMPING`.
    Jumping,
}

/// `MoveControl`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MoveControl {
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
    /// `speedModifier`.
    pub speed_modifier: f64,
    /// `strafeForwards`.
    pub strafe_forwards: f32,
    /// `strafeRight`.
    pub strafe_right: f32,
    /// `operation`.
    pub operation: MoveOperation,
}

/// What [`MoveControl::tick`] reads of the mob, as plain values ([`MoveControl::step`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveInput {
    /// Feet position.
    pub pos: Vec3,
    /// `getYRot()`.
    pub yaw: f32,
    /// `MOVEMENT_SPEED`.
    pub movement_speed: f64,
    /// `maxUpStep()`.
    pub max_up_step: f32,
    /// `getBbWidth()`.
    pub width: f32,
    /// `onGround()`.
    pub on_ground: bool,
    /// `isInLiquid() && isAffectedByFluids()`.
    pub in_liquid: bool,
    /// The top of the collision shape at the mob's block (absolute y) when the shape is not
    /// empty and the block is neither a door nor a fence; `None` otherwise.
    pub obstacle_top: Option<f64>,
}

/// What [`MoveControl::step`] asks of the mob.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MoveOutput {
    /// A new yaw (`setYRot`).
    pub yaw: Option<f32>,
    /// A new speed (`setSpeed`, which also sets `zza` for a mob).
    pub speed: Option<f32>,
    /// A new `zza`, applied after the speed.
    pub zza: Option<f32>,
    /// A new `xxa`.
    pub xxa: Option<f32>,
    /// `jumpControl.jump()`.
    pub jump: bool,
    /// For STRAFE: the evaluator's cell the strafe would enter, asked as walkable.
    pub strafe_cell: Option<BlockPos>,
}

impl MoveControl {
    /// `hasWanted()`.
    pub fn has_wanted(&self) -> bool {
        self.operation == MoveOperation::MoveTo
    }

    /// `setWantedPosition(x, y, z, speed)`: `MOVE_TO` unless `JUMPING`.
    pub fn set_wanted_position(&mut self, x: f64, y: f64, z: f64, speed: f64) {
        self.wanted = Vec3::new(x, y, z);
        self.speed_modifier = speed;
        if self.operation != MoveOperation::Jumping {
            self.operation = MoveOperation::MoveTo;
        }
    }

    /// `strafe(forward, right)`: STRAFE at speed modifier 0.25.
    pub fn strafe(&mut self, forward: f32, right: f32) {
        self.operation = MoveOperation::Strafe;
        self.strafe_forwards = forward;
        self.strafe_right = right;
        self.speed_modifier = 0.25;
    }

    /// `setWait()`.
    pub fn set_wait(&mut self) {
        self.operation = MoveOperation::Wait;
    }

    /// `tick` on the mob: reads it, runs [`MoveControl::step`], writes the result back. A
    /// jump goes to `jump` (`jumpControl.jump()`).
    pub fn tick(&mut self, mob: &mut MobCtx<'_>, nav: &mut dyn Navigator, jump: &mut JumpControl) {
        let base = mob.base();
        let pos = base.pos;
        let block = BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z));
        let input = MoveInput {
            pos,
            yaw: base.yaw,
            movement_speed: mob.attribute(names::MOVEMENT_SPEED),
            #[allow(clippy::cast_possible_truncation)] // a float attribute in vanilla
            max_up_step: mob.attribute(STEP_HEIGHT) as f32,
            width: base.width,
            on_ground: base.on_ground,
            in_liquid: base.physics.in_water || in_lava(mob, block),
            obstacle_top: if self.operation == MoveOperation::MoveTo {
                obstacle_top(mob, block)
            } else {
                None
            },
        };
        let out = self.step(&input, &mut |cell| {
            nav.walkable_at(mob, cell.x, cell.y, cell.z)
        });
        if let Some(yaw) = out.yaw {
            mob.base_mut().yaw = yaw;
        }
        let body = &mut mob.mob_mut().mob.body;
        if let Some(speed) = out.speed {
            body.speed = speed;
            body.zza = speed;
        }
        if let Some(zza) = out.zza {
            body.zza = zza;
        }
        if let Some(xxa) = out.xxa {
            body.xxa = xxa;
        }
        if out.jump {
            jump.jump();
        }
    }

    /// The tick on plain values. `walkable` answers whether the evaluator finds a cell
    /// `WALKABLE` (STRAFE only).
    pub fn step(
        &mut self,
        input: &MoveInput,
        walkable: &mut dyn FnMut(BlockPos) -> bool,
    ) -> MoveOutput {
        let mut out = MoveOutput::default();
        match self.operation {
            MoveOperation::Strafe => {
                #[allow(clippy::cast_possible_truncation)] // vanilla's float math
                let speed = input.movement_speed as f32;
                #[allow(clippy::cast_possible_truncation)]
                let modified = self.speed_modifier as f32 * speed;
                let mut xa = self.strafe_forwards;
                let mut za = self.strafe_right;
                let mut dist = (xa * xa + za * za).sqrt();
                if dist < 1.0 {
                    dist = 1.0;
                }
                dist = modified / dist;
                xa *= dist;
                za *= dist;
                let radians = input.yaw * (PI_F32 / 180.0);
                let sin = sin(radians);
                let cos = cos(radians);
                let dx = xa * cos - za * sin;
                let dz = za * cos + xa * sin;
                let cell = BlockPos::new(
                    floor(input.pos.x + f64::from(dx)),
                    floor(input.pos.y),
                    floor(input.pos.z + f64::from(dz)),
                );
                out.strafe_cell = Some(cell);
                if !walkable(cell) {
                    self.strafe_forwards = 1.0;
                    self.strafe_right = 0.0;
                }
                out.speed = Some(modified);
                out.zza = Some(self.strafe_forwards);
                out.xxa = Some(self.strafe_right);
                self.operation = MoveOperation::Wait;
            }
            MoveOperation::MoveTo => {
                self.operation = MoveOperation::Wait;
                let xd = self.wanted.x - input.pos.x;
                let zd = self.wanted.z - input.pos.z;
                let yd = self.wanted.y - input.pos.y;
                let dd = xd * xd + yd * yd + zd * zd;
                if dd < f64::from(MIN_SPEED_SQR) {
                    out.zza = Some(0.0);
                    return out;
                }
                out.yaw = Some(rotlerp(input.yaw, yaw_toward(xd, zd), 90.0));
                #[allow(clippy::cast_possible_truncation)]
                let speed = (self.speed_modifier * input.movement_speed) as f32;
                out.speed = Some(speed);
                let step_up = yd > f64::from(input.max_up_step)
                    && xd * xd + zd * zd < f64::from(input.width.max(1.0));
                let blocked = input.obstacle_top.is_some_and(|top| input.pos.y < top);
                if step_up || blocked {
                    out.jump = true;
                    self.operation = MoveOperation::Jumping;
                }
            }
            MoveOperation::Jumping => {
                #[allow(clippy::cast_possible_truncation)]
                let speed = (self.speed_modifier * input.movement_speed) as f32;
                out.speed = Some(speed);
                if input.on_ground || input.in_liquid {
                    self.operation = MoveOperation::Wait;
                }
            }
            MoveOperation::Wait => out.zza = Some(0.0),
        }
        out
    }
}

/// `SmoothSwimmingMoveControl`'s constructor arguments: the shared swimming control of the
/// frog, tadpole, dolphin, axolotl and nautilus kinds (see [`SmoothSwimming::step`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmoothSwimming {
    /// `maxTurnX`: the pitch change per tick at most.
    pub max_turn_x: f32,
    /// `maxTurnY`: the yaw change per tick at most.
    pub max_turn_y: f32,
    /// `inWaterSpeedModifier`.
    pub in_water_speed_modifier: f32,
    /// `outsideWaterSpeedModifier`.
    pub outside_water_speed_modifier: f32,
    /// `applyGravity`: whether the 0.005 buoyancy in water applies.
    pub apply_gravity: bool,
}

/// What [`SmoothSwimming::step`] reads of the mob.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SmoothInput {
    /// Feet position.
    pub pos: Vec3,
    /// `getYRot()`.
    pub yaw: f32,
    /// `getXRot()`.
    pub pitch: f32,
    /// `MOVEMENT_SPEED`.
    pub movement_speed: f64,
    /// `isInWater()` (`wasTouchingWater`).
    pub in_water: bool,
}

/// What [`SmoothSwimming::step`] asks of the mob.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SmoothOutput {
    /// The buoyancy added to the motion (`0.005` in water when gravity applies).
    pub lift: f64,
    /// A new yaw (`setYRot`, then the body and head follow).
    pub yaw: Option<f32>,
    /// A new pitch (`setXRot`).
    pub pitch: Option<f32>,
    /// A new speed (`setSpeed`).
    pub speed: Option<f32>,
    /// A new `zza`.
    pub zza: Option<f32>,
    /// A new `yya`.
    pub yya: Option<f32>,
    /// A new `xxa`.
    pub xxa: Option<f32>,
}

impl SmoothSwimming {
    /// A control with vanilla's constructor arguments.
    pub const fn new(
        max_turn_x: f32,
        max_turn_y: f32,
        in_water_speed_modifier: f32,
        outside_water_speed_modifier: f32,
        apply_gravity: bool,
    ) -> Self {
        Self {
            max_turn_x,
            max_turn_y,
            in_water_speed_modifier,
            outside_water_speed_modifier,
            apply_gravity,
        }
    }

    /// `SmoothSwimmingMoveControl.tick` on plain values. Unlike [`MoveControl::step`] it
    /// never consumes the operation: a wanted position keeps driving while the navigation
    /// has a path.
    pub fn step(
        &self,
        moves: &mut MoveControl,
        input: &SmoothInput,
        nav_done: bool,
    ) -> SmoothOutput {
        let mut out = SmoothOutput {
            lift: if self.apply_gravity && input.in_water {
                0.005
            } else {
                0.0
            },
            ..SmoothOutput::default()
        };
        if moves.operation == MoveOperation::MoveTo && !nav_done {
            let east_gap = moves.wanted.x - input.pos.x;
            let climb_gap = moves.wanted.y - input.pos.y;
            let south_gap = moves.wanted.z - input.pos.z;
            let gap_sq = east_gap * east_gap + climb_gap * climb_gap + south_gap * south_gap;
            if gap_sq < f64::from(MIN_SPEED_SQR) {
                out.zza = Some(0.0);
            } else {
                // The yaw is settled before any speed is picked; the water and land
                // branches then each pick theirs from the same base speed.
                let wished_yaw = yaw_toward(east_gap, south_gap);
                out.yaw = Some(rotlerp(input.yaw, wished_yaw, self.max_turn_y));
                #[allow(clippy::cast_possible_truncation)] // vanilla's (float) cast
                let base_speed = (moves.speed_modifier * input.movement_speed) as f32;
                if input.in_water {
                    let drive = self.water_drive(input, base_speed, east_gap, climb_gap, south_gap);
                    out.speed = drive.speed;
                    out.pitch = drive.pitch;
                    out.zza = drive.zza;
                    out.yya = drive.yya;
                } else {
                    let turn_left = wrap_degrees(input.yaw - wished_yaw).abs();
                    let factor = turning_speed_factor(turn_left);
                    let land_speed = base_speed * self.outside_water_speed_modifier * factor;
                    out.speed = Some(land_speed);
                    out.zza = Some(land_speed);
                }
            }
        } else {
            out.speed = Some(0.0);
            out.xxa = Some(0.0);
            out.yya = Some(0.0);
            out.zza = Some(0.0);
        }
        out
    }

    /// The in-water drive from the base speed: the water speed, the pitch turned toward
    /// the wanted spot, and the forward and vertical inputs along that pitch.
    fn water_drive(
        &self,
        input: &SmoothInput,
        base_speed: f32,
        east_gap: f64,
        climb_gap: f64,
        south_gap: f64,
    ) -> SmoothOutput {
        let flat_gap = (east_gap * east_gap + south_gap * south_gap).sqrt();
        let mut pitch_out = None;
        if climb_gap.abs() > 1.0e-5 || flat_gap.abs() > 1.0e-5 {
            #[allow(clippy::cast_possible_truncation)] // vanilla's (float) cast
            let wished_pitch = -((crate::util::mth::atan2(climb_gap, flat_gap) * 180.0
                / f64::from(PI_F32)) as f32);
            let wished_pitch = clamp(
                wrap_degrees(wished_pitch),
                -self.max_turn_x,
                self.max_turn_x,
            );
            pitch_out = Some(rotate_towards(input.pitch, wished_pitch, 5.0));
        }
        let pitch = pitch_out.unwrap_or(input.pitch);
        let radians = pitch * (PI_F32 / 180.0);
        SmoothOutput {
            speed: Some(base_speed * self.in_water_speed_modifier),
            pitch: pitch_out,
            zza: Some(cos(radians) * base_speed),
            yya: Some(-sin(radians) * base_speed),
            ..SmoothOutput::default()
        }
    }

    /// `tick` on the mob: reads it, runs [`SmoothSwimming::step`], writes the result back
    /// (the buoyancy first, then the rotations and inputs).
    pub fn tick(&self, moves: &mut MoveControl, cx: &mut MobCtx<'_>, nav_done: bool) {
        let input = {
            let base = cx.base();
            SmoothInput {
                pos: base.pos,
                yaw: base.yaw,
                pitch: base.pitch,
                movement_speed: cx.attribute(names::MOVEMENT_SPEED),
                in_water: base.physics.in_water,
            }
        };
        let out = self.step(moves, &input, nav_done);
        if out.lift > 0.0 {
            cx.base_mut().motion.y += out.lift;
        }
        if let Some(yaw) = out.yaw {
            cx.base_mut().yaw = yaw;
            let body = &mut cx.mob_mut().mob.body;
            body.body_yaw = yaw;
            body.head_yaw = yaw;
        }
        if let Some(pitch) = out.pitch {
            cx.base_mut().pitch = pitch;
        }
        let body = &mut cx.mob_mut().mob.body;
        if let Some(speed) = out.speed {
            body.speed = speed;
        }
        if let Some(zza) = out.zza {
            body.zza = zza;
        }
        if let Some(yya) = out.yya {
            body.yya = yya;
        }
        if let Some(xxa) = out.xxa {
            body.xxa = xxa;
        }
    }
}

/// `SmoothSwimmingMoveControl.getTurningSpeedFactor`: a full speed within 10 degrees of the
/// target, easing to none 50 degrees further.
fn turning_speed_factor(left_to_turn: f32) -> f32 {
    1.0 - clamp((left_to_turn - 10.0) / 50.0, 0.0, 1.0)
}

/// The top (absolute y) of the collision shape at `pos` when it is not empty and the block
/// is not in `#doors` or `#fences` (`MoveControl`'s step-up jump).
fn obstacle_top(mob: &MobCtx<'_>, pos: BlockPos) -> Option<f64> {
    let state = mob.world.state(pos);
    let shape: Cow<'static, [Aabb]> =
        collision_shape_for(&*mob.world, state, pos, &CollisionContext::empty());
    if shape.is_empty()
        || crate::blocks::families::state::in_tag(state, "minecraft:doors")
        || crate::blocks::families::state::in_tag(state, "minecraft:fences")
    {
        return None;
    }
    let top = shape
        .iter()
        .map(|aabb| aabb[4])
        .fold(f64::NEG_INFINITY, f64::max);
    Some(top + f64::from(pos.y))
}

/// Whether the mob's block holds lava (`isInLava`, approximated by the feet block's fluid).
fn in_lava(mob: &MobCtx<'_>, pos: BlockPos) -> bool {
    let state = mob.world.state(pos);
    plank_data::blocks::block_of_state(state).is_some_and(|block| block.name == "minecraft:lava")
}

/// `LookControl`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LookControl {
    /// `yMaxRotSpeed`.
    pub y_max_rot_speed: f32,
    /// `xMaxRotAngle`.
    pub x_max_rot_angle: f32,
    /// `lookAtCooldown`.
    pub look_at_cooldown: i32,
    /// `wantedX`, `wantedY`, `wantedZ`.
    pub wanted: Vec3,
}

/// The rotations [`LookControl::step`] works on.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LookRotations {
    /// `xRot` (pitch).
    pub pitch: f32,
    /// `yHeadRot`.
    pub head_yaw: f32,
    /// `yBodyRot`.
    pub body_yaw: f32,
}

impl LookControl {
    /// `setLookAt(x, y, z, yMax, xMax)`: cooldown 2.
    pub fn set_look_at(&mut self, x: f64, y: f64, z: f64, y_max: f32, x_max: f32) {
        self.wanted = Vec3::new(x, y, z);
        self.y_max_rot_speed = y_max;
        self.x_max_rot_angle = x_max;
        self.look_at_cooldown = 2;
    }

    /// `setLookAt(x, y, z)`: the mob's head speeds (10 and 40 for every reference mob).
    pub fn set_look_at_default(&mut self, x: f64, y: f64, z: f64) {
        self.set_look_at(x, y, z, DEFAULT_HEAD_ROT_SPEED, DEFAULT_MAX_HEAD_X_ROT);
    }

    /// `setLookAt(entity, yMax, xMax)`: the entity's x, eye y and z. Nothing happens when the
    /// entity is unknown.
    pub fn set_look_at_entity(
        &mut self,
        mob: &MobCtx<'_>,
        target: EntityRef,
        y_max: f32,
        x_max: f32,
    ) {
        if let Some(facts) = mob.living(target) {
            self.set_look_at(facts.pos.x, facts.eye_pos.y, facts.pos.z, y_max, x_max);
        }
    }

    /// `isLookingAtTarget()`.
    pub fn is_looking_at_target(&self) -> bool {
        self.look_at_cooldown > 0
    }

    /// `tick` on the mob: `nav_done` is `navigation.isDone()`.
    pub fn tick(&mut self, mob: &mut MobCtx<'_>, nav_done: bool) {
        let max_head_y_rot = crate::entity::mob::kinds::max_head_yaw(mob.mob());
        let pos = mob.base().pos;
        let eye_y = mob.eye_pos().y;
        let body = mob.mob().mob.body;
        // `resetXRotOnTick`: true everywhere but `FoxLookControl`, which keeps its pitch
        // while pouncing, crouching, interested or faceplanted, and does nothing at all
        // while the fox sleeps.
        let mut reset_pitch = true;
        if let crate::entity::mob::species::Species::Fox(data) = &mob.mob().species {
            if data.sleeping() {
                return;
            }
            reset_pitch =
                !data.pouncing() && !data.crouching() && !data.interested() && !data.faceplanted();
        }
        // M11d BE: `BeeLookControl` does nothing while the bee is angry and keeps its
        // pitch while it pollinates.
        if let crate::entity::mob::species::Species::Bee(data) = &mob.mob().species {
            if crate::entity::mob::anger::is_angry(mob) {
                return;
            }
            reset_pitch = !data.pollinating;
        }
        let mut rotations = LookRotations {
            pitch: mob.base().pitch,
            head_yaw: body.head_yaw,
            body_yaw: body.body_yaw,
        };
        self.step_with_reset(
            &mut rotations,
            pos,
            eye_y,
            nav_done,
            max_head_y_rot,
            reset_pitch,
        );
        mob.base_mut().pitch = rotations.pitch;
        mob.mob_mut().mob.body.head_yaw = rotations.head_yaw;
    }

    /// The tick on plain values: `pos` is the mob's feet, `eye_y` its eye height in the
    /// level, `max_head_y_rot` its `getMaxHeadYRot()`.
    pub fn step(
        &mut self,
        rot: &mut LookRotations,
        pos: Vec3,
        eye_y: f64,
        nav_done: bool,
        max_head_y_rot: f32,
    ) {
        self.step_with_reset(rot, pos, eye_y, nav_done, max_head_y_rot, true);
    }

    /// [`LookControl::step`] with `resetXRotOnTick`: when false the pitch is rotated from
    /// its current value instead of from zero.
    pub fn step_with_reset(
        &mut self,
        angles: &mut LookRotations,
        stand_at: Vec3,
        eye_level: f64,
        path_finished: bool,
        head_room: f32,
        zero_pitch: bool,
    ) {
        let turned = self.turn_toward_wanted(angles, stand_at, eye_level, zero_pitch);
        if !turned {
            angles.head_yaw = rotate_towards(angles.head_yaw, angles.body_yaw, 10.0);
        }
        if !path_finished {
            angles.head_yaw = rotate_if_necessary(angles.head_yaw, angles.body_yaw, head_room);
        }
    }

    /// Prepares the pitch (zeroed when `zero_pitch`), then turns the head toward the
    /// wanted point while the look cooldown runs, spending one tick of it first (yaw,
    /// then pitch); reports whether the cooldown was running.
    fn turn_toward_wanted(
        &mut self,
        angles: &mut LookRotations,
        stand_at: Vec3,
        eye_level: f64,
        zero_pitch: bool,
    ) -> bool {
        if zero_pitch {
            angles.pitch = 0.0;
        }
        if self.look_at_cooldown <= 0 {
            return false;
        }
        self.look_at_cooldown -= 1;
        if let Some(wished_yaw) = self.wanted_yaw(stand_at) {
            angles.head_yaw = rotate_towards(angles.head_yaw, wished_yaw, self.y_max_rot_speed);
        }
        if let Some(wished_pitch) = self.wanted_pitch(stand_at, eye_level) {
            angles.pitch = rotate_towards(angles.pitch, wished_pitch, self.x_max_rot_angle);
        }
        true
    }

    /// `getYRotD()`.
    fn wanted_yaw(&self, pos: Vec3) -> Option<f32> {
        let xd = self.wanted.x - pos.x;
        let zd = self.wanted.z - pos.z;
        let epsilon = f64::from(LOOK_EPSILON);
        (zd.abs() > epsilon || xd.abs() > epsilon).then(|| yaw_toward(xd, zd))
    }

    /// `getXRotD()`.
    fn wanted_pitch(&self, pos: Vec3, eye_y: f64) -> Option<f32> {
        let xd = self.wanted.x - pos.x;
        let yd = self.wanted.y - eye_y;
        let zd = self.wanted.z - pos.z;
        let sd = (xd * xd + zd * zd).sqrt();
        let epsilon = f64::from(LOOK_EPSILON);
        (yd.abs() > epsilon || sd.abs() > epsilon).then(|| {
            #[allow(clippy::cast_possible_truncation)] // vanilla's (float) cast
            let pitch = (-(crate::util::mth::atan2(yd, sd) * 180.0 / f64::from(PI_F32))) as f32;
            pitch
        })
    }
}

/// `JumpControl`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JumpControl {
    /// `jump`.
    pub jump: bool,
}

impl JumpControl {
    /// `jump()`.
    pub fn jump(&mut self) {
        self.jump = true;
    }

    /// `tick`: `setJumping(jump)`, then the flag clears.
    pub fn tick(&mut self, mob: &mut MobCtx<'_>) {
        let jump = self.step();
        mob.mob_mut().mob.body.jumping = jump;
    }

    /// The tick on plain values: what `setJumping` gets.
    pub fn step(&mut self) -> bool {
        std::mem::take(&mut self.jump)
    }
}

/// `BodyRotationControl`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BodyRotationControl {
    /// `headStableTime`.
    pub head_stable_time: i32,
    /// `lastStableYHeadRot`.
    pub last_stable_head_yaw: f32,
}

impl BodyRotationControl {
    /// `clientTick` on the server: the body follows the movement, or the head after it has
    /// been still for 10 ticks. `yaw` is `getYRot()`, `moved` whether the horizontal
    /// displacement since the last tick is above `MIN_SPEED_SQR` ([`body_moved`]), and
    /// `max_head_y_rot` the mob's `getMaxHeadYRot()`. No mob carries a mob passenger in M11a.
    pub fn tick(&mut self, body: &mut MobBody, yaw: f32, moved: bool, max_head_y_rot: f32) {
        if moved {
            body.body_yaw = yaw;
            body.head_yaw = rotate_if_necessary(body.head_yaw, body.body_yaw, max_head_y_rot);
            self.last_stable_head_yaw = body.head_yaw;
            self.head_stable_time = 0;
        } else if (body.head_yaw - self.last_stable_head_yaw).abs() > 15.0 {
            self.head_stable_time = 0;
            self.last_stable_head_yaw = body.head_yaw;
            body.body_yaw = rotate_if_necessary(body.body_yaw, body.head_yaw, max_head_y_rot);
        } else {
            self.head_stable_time += 1;
            if self.head_stable_time > 10 {
                #[allow(clippy::cast_precision_loss)] // small tick counts
                let since = (self.head_stable_time - 10) as f32;
                let fraction = clamp(since / 10.0, 0.0, 1.0);
                let remaining = max_head_y_rot * (1.0 - fraction);
                body.body_yaw = rotate_if_necessary(body.body_yaw, body.head_yaw, remaining);
            }
        }
    }
}

/// `BodyRotationControl.isMoving()`: the horizontal displacement from `old` to `pos` squared
/// is above `MIN_SPEED_SQR`.
pub fn body_moved(old: Vec3, pos: Vec3) -> bool {
    let xd = pos.x - old.x;
    let zd = pos.z - old.z;
    xd * xd + zd * zd > f64::from(MIN_SPEED_SQR)
}

#[cfg(test)]
mod tests;
