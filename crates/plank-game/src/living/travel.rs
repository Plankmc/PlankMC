//! Living travel (M11a design §5 TR): `LivingEntity.travel` and its parts, hoisted from the
//! application's player physics into the domain, with a pluggable move step ([`TravelBody`]).
//!
//! One tick of [`travel`] picks `travelInFluid` (in water or lava, unless flying),
//! `travelFallFlying` (gliding) or `travelInAir`, and keeps 60 % of the vertical motion while
//! flying (`Player.travel`). Each branch makes exactly one `move(SELF, motion)` through
//! [`TravelBody::move_self`]:
//!
//! - a player's body is the application's shim: its position and box stay where the tick
//!   started (vanilla moves the player and puts it back), and its move has no fall distance
//!   and no block reactions;
//! - a stored mob's body is [`MobTravelBody`]: a live position and box, and
//!   [`movement::move_with`] with the living facts ([`MoveFacts::for_living`]), so the fall
//!   distance, the landing and the recorded movements follow.
//!
//! A mob's drive ([`Drive`]: `xxa`, `yya`, `zza`, speed, jumping) adds `moveRelative` before
//! each move ([`move_relative`] with [`friction_influenced_speed`] on land, 0.02 or the
//! water-walking speed in water, 0.02 in lava). A player travels with no drive, which keeps
//! its travel exactly as it was before the hoist.
//!
//! The pieces of `aiStep` around the travel are free functions for the mob tick:
//! [`zero_small_motion`], [`apply_input_decay`], [`jump_from_ground`], [`jump_in_liquid`] and
//! [`block_jump_factor`].
//!
//! Left out: riding (`travelRidden`), `travelFlying` of flying mobs, the swimming pose's
//! travel and riptide, the client-only unloaded-chunk gravity, `lastClimbablePos`.

#![allow(
    clippy::float_cmp,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "vanilla's exact comparisons (NaN included)"
)]

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use crate::blocks::families::state::{get, get_bool, in_static_tag, name};
use crate::entity::mob::state::MobBody;
use crate::entity::physics::collide::{moved, no_collision};
use crate::entity::physics::fluid::FluidHeights;
use crate::entity::physics::movement::{self, Landing, MoveFacts, MoveState, MoverType};
use crate::entity::physics::shapes::CollisionContext;
use crate::entity::physics::support;
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef};
use crate::fluids::state::fluid_state;
use crate::interaction::place_context::{mth_cos, mth_sin};
use crate::world::BlockWorld;

/// `getFluidJumpThreshold` of an entity whose eyes are at least 0.4 above its feet.
pub const FLUID_JUMP_THRESHOLD: f64 = 0.4;

/// What the travel changes and remembers between ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of one travel"
)]
pub struct TravelState {
    /// `deltaMovement`.
    pub motion: Vec3,
    /// `stuckSpeedMultiplier`.
    pub stuck: Vec3,
    /// `onGround` as the travel's own moves leave it.
    pub on_ground: bool,
    /// `verticalCollisionBelow`.
    pub below: bool,
    /// The `fly_into_wall` damage this travel dealt (`handleFallFlyingCollisions`).
    pub wall_damage: Option<f32>,
    /// The glide stopped on a climbable block (`stopFallFlying`).
    pub stop_fall_flying: bool,
    /// What the travel's moves actually moved (the clipped movements added up).
    pub moved: Vec3,
    /// `deltaMovement` right after the last move (collisions applied, before the travel's
    /// drag): what a swim sound's volume reads.
    pub emission_motion: Vec3,
    /// The last move bounced (`restituteMovementAfterCollisions`).
    pub bounced: bool,
}

/// What one move step did.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MoveResult {
    /// The clipped movement.
    pub movement: Vec3,
    /// `horizontalCollision`.
    pub horizontal: bool,
    /// The vertical flags (`verticalCollision`, `verticalCollisionBelow`) when the move set
    /// them (else they keep their values); both false for `noPhysics`.
    pub vertical: Option<(bool, bool)>,
    /// `restituteMovementAfterCollisions` bounced the entity.
    pub bounced: bool,
}

impl MoveResult {
    /// `verticalCollisionBelow` after the move, given its value before.
    pub fn below(&self, before: bool) -> bool {
        self.vertical.map_or(before, |(_, below)| below)
    }
}

/// The facts of one move step that the travel decides.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TravelMoveFacts {
    /// `getEffectiveGravity` with the motion before the move (the bounce's gravity).
    pub gravity: f64,
}

/// A mob's drive: its inputs, speed, jump and float.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the entity, like TravelInput"
)]
pub struct Drive {
    /// `xxa`.
    pub xxa: f32,
    /// `yya`.
    pub yya: f32,
    /// `zza`.
    pub zza: f32,
    /// `speed` (`getSpeed`).
    pub speed: f32,
    /// `jumping`.
    pub jumping: bool,
    /// Whether the navigation floats (`getNavigation().canFloat()`).
    pub can_float: bool,
    /// Whether a player controls the mob (`getControllingPassenger() instanceof Player`):
    /// its flying speed is then `speed * 0.1` instead of 0.02.
    pub player_ridden: bool,
    /// `isSwimming()` (the shared swimming flag, modelled for the drowned).
    pub swimming: bool,
    /// Whether a mob controls it (`getControllingPassenger()` is a Mob): the mount is not
    /// `NoAI` and its first passenger is a controlling mob.
    pub mob_ridden: bool,
}

/// What the travel reads about the entity for one tick; `drive` is `None` for players.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the entity"
)]
pub struct TravelInput {
    /// `getGravity` (the `minecraft:gravity` attribute; 0 with `NoGravity`).
    pub gravity: f64,
    /// `noPhysics` (a spectator).
    pub no_physics: bool,
    /// Slow falling is active.
    pub slow_falling: bool,
    /// The levitation amplifier, if active.
    pub levitation: Option<i32>,
    /// Dolphin's grace is active.
    pub dolphins_grace: bool,
    /// `abilities.flying` (players).
    pub flying: bool,
    /// Sprinting.
    pub sprinting: bool,
    /// The shift key is down (`isSuppressingSlidingDownLadder`, players only).
    pub shift_key_down: bool,
    /// The entity walks on powder snow (leather boots).
    pub walks_on_powder_snow: bool,
    /// `wasInPowderSnow`.
    pub was_in_powder_snow: bool,
    /// `minecraft:friction_modifier`.
    pub friction_modifier: f64,
    /// `minecraft:air_drag_modifier`.
    pub air_drag_modifier: f64,
    /// `minecraft:water_movement_efficiency`.
    pub water_movement_efficiency: f64,
    /// `getWaterSlowDown` (0.8 by default, the skeleton horse's 0.96); 0 falls back to 0.8.
    pub water_slow_down: f32,
    /// The fluids the entity is in.
    pub fluids: FluidHeights,
    /// `getFluidJumpThreshold` (0.4, or 0 for eyes lower than 0.4).
    pub fluid_jump_threshold: f64,
    /// `isVehicle()` and the entity type is in `minecraft:can_float_while_ridden`
    /// (`floatInLiquidWhileRidden`).
    pub float_while_ridden: bool,
    /// Gliding (`isFallFlying`).
    pub fall_flying: bool,
    /// `discardFriction`: `travelInAir` applies no air drag while set.
    pub discard_friction: bool,
    /// Yaw (the input's frame and the glide's look).
    pub yaw: f32,
    /// Pitch (the glide's look and lean).
    pub pitch: f32,
    /// The mob's drive, `None` for players.
    pub drive: Option<Drive>,
    /// `onClimbable` decided by the entity itself instead of the block at its feet (M11b CS:
    /// a spider's climbing flag), `None` for the block test.
    pub climbable: Option<bool>,
    /// A fish's `AbstractFish.travelInWater` (M11b FI): `Some(whether it has a target)`.
    pub fish_swim: Option<bool>,
    /// A guardian's `Guardian.travelInWater` (M11c1 GS): `Some(whether it sinks)`, neither
    /// moving nor targeting.
    pub guardian_swim: Option<bool>,
    /// A turtle's `Turtle.travelInWater` (M11d TT): `Some(whether it sinks)`.
    pub turtle_swim: Option<bool>,
    /// `omnidirectionalAirMover` (M11d PR: the parrot uses the horizontal air drag
    /// vertically too).
    pub omnidirectional_air_mover: bool,
    /// A frog's own `Frog.travelInWater` (M11d PX): the input at its speed, the move, ×0.9
    /// (no water gravity, no sink and no climb out).
    pub frog_swim: bool,
    /// A nautilus's own `AbstractNautilus.travelInWater` (M11d NT): the same shape as the
    /// frog's.
    pub nautilus_swim: bool,
    /// A dolphin's own `Dolphin.travelInWater` (M11d DM): `Some(whether it has a target)`,
    /// which decides the 0.005 sink.
    pub dolphin_swim: Option<bool>,
}

impl TravelInput {
    /// `getEffectiveGravity` with the motion `motion`: slow falling caps a fall at 0.01.
    pub fn effective_gravity(&self, motion: Vec3) -> f64 {
        if motion.y <= 0.0 && self.slow_falling {
            self.gravity.min(0.01)
        } else {
            self.gravity
        }
    }

    /// The input of the stored mob `entity` for one tick, with the fluids `fluids` it is in
    /// and its drive `drive`. Sprinting and `wasInPowderSnow` start false (the mob tick sets
    /// them when it tracks them); the fluid jump threshold uses the mob's scaled eye height
    /// (`getEyeHeight`). A non-mob entity gets the defaults
    /// with its look and gravity flag.
    pub fn for_mob(entity: &Entity, fluids: FluidHeights, drive: Drive) -> Self {
        let base = &entity.base;
        let mut input = Self {
            yaw: base.yaw,
            pitch: base.pitch,
            fluids,
            fluid_jump_threshold: FLUID_JUMP_THRESHOLD,
            drive: Some(drive),
            ..Self::default()
        };
        let EntityKind::Mob(mob) = &entity.kind else {
            return input;
        };
        input.float_while_ridden = !base.passenger_ids.is_empty()
            && crate::entity::mob::tick::type_tagged(
                base.type_id,
                "minecraft:can_float_while_ridden",
            );
        input.climbable = crate::entity::mob::kinds::spider::climbable_override(mob);
        input.omnidirectional_air_mover = mob.species.is_omnidirectional_air_mover();
        let attributes = &mob.living.attributes;
        let effects = &mob.living.effects;
        let effect = |name: &str| {
            if effects.is_empty() {
                return None;
            }
            plank_data::effects::mob_effect_id(name).and_then(|id| effects.amplifier(u32::from(id)))
        };
        input.gravity = if base.no_gravity {
            0.0
        } else {
            attributes.value("minecraft:gravity")
        };
        input.slow_falling = effect("minecraft:slow_falling").is_some();
        input.levitation = effect("minecraft:levitation");
        input.dolphins_grace = effect("minecraft:dolphins_grace").is_some();
        input.friction_modifier = attributes.value("minecraft:friction_modifier");
        input.air_drag_modifier = attributes.value("minecraft:air_drag_modifier");
        input.water_movement_efficiency = attributes.value("minecraft:water_movement_efficiency");
        input.water_slow_down = crate::entity::mob::kinds::water_slow_down(mob);
        input.fall_flying = mob.living.fall_flying;
        input.discard_friction = mob.living.discard_friction;
        let feet = mob
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Feet);
        input.walks_on_powder_snow = can_walk_on_powder_snow(base.type_id, feet);
        // `getEyeHeight() < 0.4`: the scaled pose/baby/attribute eye height.
        let eyes = crate::entity::mob::mob_eye_height(mob, base.type_id);
        if eyes < 0.4 {
            input.fluid_jump_threshold = 0.0;
        }
        input
    }
}

/// `PowderSnowBlock.canEntityWalkOnPowderSnow`: the entity type is in
/// `#powder_snow_walkable_mobs`, or the entity wears leather boots.
pub fn can_walk_on_powder_snow(type_id: i32, feet: &plank_items::ItemStack) -> bool {
    crate::entity::mob::tick::type_tagged(type_id, "minecraft:powder_snow_walkable_mobs")
        || leather_boots().is_some_and(|boots| feet.item() == boots)
}

/// [`can_walk_on_powder_snow`] of a stored entity: its type tag, or a mob's leather boots.
pub fn entity_walks_on_powder_snow(entity: &Entity) -> bool {
    match &entity.kind {
        EntityKind::Mob(mob) => can_walk_on_powder_snow(
            entity.base.type_id,
            mob.mob
                .equipment
                .get(plank_items::components::equippable::EquipmentSlot::Feet),
        ),
        _ => false,
    }
}

/// The `minecraft:leather_boots` item (looked up once).
fn leather_boots() -> Option<plank_items::ItemId> {
    static ID: std::sync::OnceLock<Option<plank_items::ItemId>> = std::sync::OnceLock::new();
    *ID.get_or_init(|| plank_items::ItemId::from_name("minecraft:leather_boots"))
}

/// The body [`travel`] moves: live for mobs, fixed for players.
pub trait TravelBody {
    /// The level.
    fn world(&self) -> &dyn BlockWorld;
    /// Feet position (the bottom centre of the box).
    fn pos(&self) -> Vec3;
    /// The box.
    fn aabb(&self) -> Aabb;
    /// The collision context of the body (for `jumpOutOfFluid`'s `isFree`).
    fn context(&self) -> CollisionContext;
    /// The move step: `move(SELF, delta)` with `state`'s motion, stuck multiplier and ground
    /// state, which it updates (motion after the collisions and the block speed factor).
    fn move_self(
        &mut self,
        delta: Vec3,
        facts: &TravelMoveFacts,
        state: &mut TravelState,
    ) -> MoveResult;
    /// `getBlockPosBelowThatAffectsMyMovement`: the block `offset` below the supporting
    /// block. The default finds the supporting block afresh under [`TravelBody::aabb`]; a
    /// body that remembers its supporting block overrides it.
    fn below_pos(&self, offset: f32) -> BlockPos {
        let world = self.world();
        let supporting = support::supporting_block(world, &below_probe(&self.aabb()));
        support::on_pos(world, self.pos(), supporting, offset)
    }
    /// `handleOnClimbable`'s `resetFallDistance` (nothing by default; a player's travel
    /// records it for the move handler).
    fn reset_fall_distance(&mut self) {}
    /// The box `jumpOutOfFluid` tests for room: the box after the move shifted by the motion
    /// `motion` and 0.6 up, less the height the move climbed (`isFree(motion.x, motion.y +
    /// 0.6 − y + oldY, motion.z)`). The default reads the live body; `start_pos` and
    /// `start_box` are the body before the move, `result` the move.
    fn out_of_fluid_probe(
        &self,
        start_pos: Vec3,
        start_box: &Aabb,
        result: &MoveResult,
        motion: Vec3,
    ) -> Aabb {
        let _ = (start_box, result);
        moved(
            &self.aabb(),
            [
                motion.x,
                motion.y + f64::from(0.6_f32) - self.pos().y + start_pos.y,
                motion.z,
            ],
        )
    }
}

/// `LivingEntity.travel` (and `Player.travel`'s flying rule): `travelInFluid` in water or
/// lava (not while flying), else `travelFallFlying` while gliding, else `travelInAir`;
/// flying keeps 60 % of the vertical motion.
pub fn travel(body: &mut dyn TravelBody, input: &TravelInput, state: &mut TravelState) {
    let original_y = state.motion.y;
    let in_liquid = input.fluids.in_water || input.fluids.in_lava;
    if in_liquid && !input.flying {
        travel_in_fluid(body, input, state);
        float_in_liquid_while_ridden(input, state);
    } else if input.fall_flying {
        travel_fall_flying(body, input, state);
    } else {
        travel_in_air(body, input, state);
    }
    if input.flying {
        state.motion.y = original_y * f64::from(0.6_f32);
    }
}

/// The travel's own `move(SELF, motion)`: the collision flags and the ground state follow.
fn travel_move(
    body: &mut dyn TravelBody,
    input: &TravelInput,
    state: &mut TravelState,
) -> MoveResult {
    let facts = TravelMoveFacts {
        gravity: input.effective_gravity(state.motion),
    };
    let delta = state.motion;
    let result = body.move_self(delta, &facts, state);
    if !input.no_physics
        && let Some((_, below)) = result.vertical
    {
        state.on_ground = below;
    }
    state.below = result.below(state.below);
    state.emission_motion = state.motion;
    state.bounced = result.bounced;
    state.moved = Vec3::new(
        state.moved.x + result.movement.x,
        state.moved.y + result.movement.y,
        state.moved.z + result.movement.z,
    );
    result
}

/// `onClimbable` of an entity that is neither a spectator nor flying.
fn climbing(body: &dyn TravelBody, input: &TravelInput) -> bool {
    !input.no_physics && !input.flying && climbable(body, input)
}

/// `onClimbable` without the spectator test: the entity's own answer, else the block's.
fn climbable(body: &dyn TravelBody, input: &TravelInput) -> bool {
    input
        .climbable
        .unwrap_or_else(|| on_climbable(body.world(), body.pos()))
}

/// `moveRelative(speed, input)` of the drive, if any.
fn drive_relative(input: &TravelInput, motion: Vec3, speed: impl FnOnce(&Drive) -> f32) -> Vec3 {
    match &input.drive {
        Some(drive) => move_relative(
            motion,
            speed(drive),
            Vec3::new(
                f64::from(drive.xxa),
                f64::from(drive.yya),
                f64::from(drive.zza),
            ),
            input.yaw,
        ),
        None => motion,
    }
}

/// `travelInAir` (with `handleRelativeFrictionAndCalculateMovement` and `handleOnClimbable`).
fn travel_in_air(body: &mut dyn TravelBody, input: &TravelInput, state: &mut TravelState) {
    let climbing_before = climbing(body, input);
    let block_friction = if state.on_ground {
        let below = body.below_pos(support::BELOW_OFFSET);
        modified_friction(
            support::friction(body.world().state(below)),
            input.friction_modifier,
        )
    } else {
        1.0
    };
    let on_ground = state.on_ground;
    state.motion = drive_relative(input, state.motion, |drive| {
        // `getFlyingSpeed`: a player-controlled mob flies at a tenth of its speed.
        let flying_speed = if drive.player_ridden {
            drive.speed * 0.1
        } else {
            0.02
        };
        friction_influenced_speed(on_ground, drive.speed, block_friction, flying_speed)
    });
    if climbing_before {
        body.reset_fall_distance();
        state.motion = on_climbable_motion(body.world(), input, body.pos(), state.motion);
    }
    let result = travel_move(body, input, state);
    let mut movement = state.motion;
    let jumping = input.drive.is_some_and(|drive| drive.jumping);
    if (result.horizontal || jumping)
        && (climbing(body, input) || (input.was_in_powder_snow && input.walks_on_powder_snow))
    {
        movement.y = 0.2;
    }
    let mut y = movement.y;
    if let Some(amplifier) = input.levitation {
        y += (0.05 * f64::from(amplifier + 1) - movement.y) * 0.2;
    } else {
        y -= input.effective_gravity(movement);
    }
    // `travelInAir`: with discard-friction the motion goes out undragged (gravity
    // already applied above); otherwise the horizontal and vertical air drags apply.
    if input.discard_friction {
        state.motion = Vec3::new(movement.x, y, movement.z);
        return;
    }
    let air_drag = modified_friction(0.91, input.air_drag_modifier);
    let friction = f64::from(block_friction * air_drag);
    let vertical = if input.omnidirectional_air_mover {
        f64::from(air_drag)
    } else {
        f64::from(modified_friction(0.98, input.air_drag_modifier))
    };
    state.motion = Vec3::new(movement.x * friction, y * vertical, movement.z * friction);
}

/// `travelFallFlying`: on a climbable block, `travelInAir` and the glide stops; otherwise the
/// glide's motion ([`fall_flying_motion`]), the move, and the `fly_into_wall` damage
/// `(old lateral speed − new lateral speed) × 10 − 3` when the move collided sideways and
/// that is positive (`handleFallFlyingCollisions`, server side).
fn travel_fall_flying(body: &mut dyn TravelBody, input: &TravelInput, state: &mut TravelState) {
    if !input.no_physics && climbable(body, input) {
        travel_in_air(body, input, state);
        state.stop_fall_flying = true;
        return;
    }
    let last_speed = lateral_length(state.motion);
    let gravity = input.effective_gravity(state.motion);
    state.motion = fall_flying_motion(state.motion, input.pitch, input.yaw, gravity);
    let result = travel_move(body, input, state);
    if result.horizontal {
        let new_speed = lateral_length(state.motion);
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let damage = ((last_speed - new_speed) * 10.0 - 3.0) as f32;
        if damage > 0.0 {
            state.wall_damage = Some(damage);
        }
    }
}

/// The lateral length of `v` (`horizontalDistance`).
fn lateral_length(v: Vec3) -> f64 {
    (v.x * v.x + v.z * v.z).sqrt()
}

/// `LivingEntity.updateFallFlyingMovement`: gravity eased by the lift `cos²(pitch)`, the
/// fall turned into forward speed, a climb paid with speed when looking up, the lateral
/// motion steered 10 % towards the look, then the drag `(0.99f, 0.98f, 0.99f)`.
pub fn fall_flying_motion(movement: Vec3, pitch: f32, yaw: f32, gravity: f64) -> Vec3 {
    let look = crate::interaction::clip::view_vector(pitch, yaw);
    let lean = pitch * (std::f32::consts::PI / 180.0);
    let look_lateral = (look.x * look.x + look.z * look.z).sqrt();
    let move_lateral = lateral_length(movement);
    let lift = f64::from(lean).cos().powi(2);
    let mut m = Vec3::new(
        movement.x,
        movement.y + gravity * (-1.0 + lift * 0.75),
        movement.z,
    );
    if m.y < 0.0 && look_lateral > 0.0 {
        let convert = m.y * -0.1 * lift;
        m = Vec3::new(
            m.x + look.x * convert / look_lateral,
            m.y + convert,
            m.z + look.z * convert / look_lateral,
        );
    }
    if lean < 0.0 && look_lateral > 0.0 {
        let sin = -mth_sin(f64::from(lean));
        let convert = move_lateral * f64::from(sin) * 0.04;
        m = Vec3::new(
            m.x - look.x * convert / look_lateral,
            m.y + convert * 3.2,
            m.z - look.z * convert / look_lateral,
        );
    }
    if look_lateral > 0.0 {
        m = Vec3::new(
            m.x + (look.x / look_lateral * move_lateral - m.x) * 0.1,
            m.y,
            m.z + (look.z / look_lateral * move_lateral - m.z) * 0.1,
        );
    }
    Vec3::new(
        m.x * f64::from(0.99_f32),
        m.y * f64::from(0.98_f32),
        m.z * f64::from(0.99_f32),
    )
}

/// `handleOnClimbable`'s motion: lateral motion within ±0.15, falling at most 0.15, and none
/// at all while a player sneaks (except in scaffolding).
fn on_climbable_motion(
    world: &dyn BlockWorld,
    input: &TravelInput,
    pos: Vec3,
    motion: Vec3,
) -> Vec3 {
    let limit = f64::from(0.15_f32);
    let mut y = motion.y.max(-limit);
    let in_scaffolding = name(world.state(block_containing(pos))) == "minecraft:scaffolding";
    if y < 0.0 && !in_scaffolding && input.shift_key_down {
        y = 0.0;
    }
    Vec3::new(
        motion.x.clamp(-limit, limit),
        y,
        motion.z.clamp(-limit, limit),
    )
}

/// `Frog.travelInWater`: the input at the mob's speed, the move, ×0.9; no water gravity,
/// no sink and no climb out of the fluid.
fn frog_travel_in_water(body: &mut dyn TravelBody, input: &TravelInput, state: &mut TravelState) {
    state.motion = drive_relative(input, state.motion, |drive| drive.speed);
    travel_move(body, input, state);
    let m = state.motion;
    state.motion = Vec3::new(m.x * 0.9, m.y * 0.9, m.z * 0.9);
}

/// `AbstractFish.travelInWater`: 0.01 of the input, the move, ×0.9, and a sink of 0.005
/// without a target; no climb out of the water.
fn fish_travel_in_water(
    body: &mut dyn TravelBody,
    input: &TravelInput,
    state: &mut TravelState,
    has_target: bool,
) {
    state.motion = drive_relative(input, state.motion, |_| 0.01);
    travel_move(body, input, state);
    let m = state.motion;
    state.motion = Vec3::new(m.x * 0.9, m.y * 0.9, m.z * 0.9);
    if !has_target {
        state.motion.y += -0.005;
    }
}

/// `Dolphin.travelInWater`: the input at the mob's speed, the move, ×0.9, and a sink of
/// 0.005 without a target; no climb out of the water.
fn dolphin_travel_in_water(
    body: &mut dyn TravelBody,
    input: &TravelInput,
    state: &mut TravelState,
    has_target: bool,
) {
    state.motion = drive_relative(input, state.motion, |drive| drive.speed);
    travel_move(body, input, state);
    let m = state.motion;
    state.motion = Vec3::new(m.x * 0.9, m.y * 0.9, m.z * 0.9);
    if !has_target {
        state.motion.y += -0.005;
    }
}

/// `travelInFluid`: water (`travelInWater`) or lava (`travelInLava`), then `jumpOutOfFluid`.
#[allow(
    clippy::too_many_lines,
    reason = "vanilla's travelInWater and travelInLava in one function"
)]
fn travel_in_fluid(body: &mut dyn TravelBody, input: &TravelInput, state: &mut TravelState) {
    let falling = state.motion.y <= 0.0;
    let gravity = input.effective_gravity(state.motion);
    let start_pos = body.pos();
    let start_box = body.aabb();
    if input.fluids.in_water
        && let Some(has_target) = input.fish_swim
    {
        fish_travel_in_water(body, input, state, has_target);
        return;
    }
    if input.fluids.in_water
        && let Some(sinks) = input.guardian_swim
    {
        // `Guardian.travelInWater`: 0.1 of the input, the move, ×0.9, and a sink of 0.005
        // when neither moving nor targeting; no climb out of the water.
        state.motion = drive_relative(input, state.motion, |_| 0.1);
        travel_move(body, input, state);
        let m = state.motion;
        state.motion = Vec3::new(m.x * 0.9, m.y * 0.9, m.z * 0.9);
        if sinks {
            state.motion.y += -0.005;
        }
        return;
    }
    if input.fluids.in_water
        && let Some(sinks) = input.turtle_swim
    {
        // `Turtle.travelInWater`: 0.1 of the input, the move, ×0.9, and a sink of 0.005 when
        // it has no target and is not going home near its home; no climb out of the water.
        state.motion = drive_relative(input, state.motion, |_| 0.1);
        travel_move(body, input, state);
        let m = state.motion;
        state.motion = Vec3::new(m.x * 0.9, m.y * 0.9, m.z * 0.9);
        if sinks {
            state.motion.y += -0.005;
        }
        return;
    }
    if input.fluids.in_water && (input.frog_swim || input.nautilus_swim) {
        frog_travel_in_water(body, input, state);
        return;
    }
    if input.fluids.in_water
        && let Some(has_target) = input.dolphin_swim
    {
        dolphin_travel_in_water(body, input, state, has_target);
        return;
    }
    let result = if input.fluids.in_water {
        let mut slow_down = water_slow_down(input);
        let mut speed = 0.02_f32;
        #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
        let mut efficiency = input.water_movement_efficiency as f32;
        if !state.on_ground {
            efficiency *= 0.5;
        }
        if efficiency > 0.0 {
            slow_down += (0.546_000_06 - slow_down) * efficiency;
            if let Some(drive) = &input.drive {
                speed += (drive.speed - speed) * efficiency;
            }
        }
        if input.dolphins_grace {
            slow_down = 0.96;
        }
        state.motion = drive_relative(input, state.motion, |_| speed);
        let result = travel_move(body, input, state);
        let mut movement = state.motion;
        if result.horizontal && !input.flying && climbable(body, input) {
            movement.y = 0.2;
        }
        let slow_down = f64::from(slow_down);
        movement = Vec3::new(
            movement.x * slow_down,
            movement.y * f64::from(0.8_f32),
            movement.z * slow_down,
        );
        state.motion = fluid_falling(input, gravity, falling, movement);
        result
    } else {
        state.motion = drive_relative(input, state.motion, |_| 0.02);
        let result = travel_move(body, input, state);
        if input.fluids.lava <= input.fluid_jump_threshold {
            let m = state.motion;
            let slowed = Vec3::new(m.x * 0.5, m.y * f64::from(0.8_f32), m.z * 0.5);
            state.motion = fluid_falling(input, gravity, falling, slowed);
        } else {
            let m = state.motion;
            state.motion = Vec3::new(m.x * 0.5, m.y * 0.5, m.z * 0.5);
        }
        if gravity != 0.0 {
            state.motion.y += -gravity / 4.0;
        }
        result
    };
    // `jumpOutOfFluid`: against a wall with room 0.6 higher, the motion climbs out. 26.4
    // requires jumping, swimming or a controlling passenger; 26.3 always climbs.
    let climbs = plank_data::game_data::current() != plank_data::GameVersion::V26_4
        || input.drive.is_some_and(|drive| {
            drive.jumping || drive.swimming || drive.player_ridden || drive.mob_ridden
        });
    if result.horizontal && climbs {
        let probe = body.out_of_fluid_probe(start_pos, &start_box, &result, state.motion);
        let world = body.world();
        if no_collision(world, &probe, &body.context()) && !contains_any_liquid(world, &probe) {
            state.motion.y = f64::from(0.3_f32);
        }
    }
}

/// `floatInLiquidWhileRidden`: a mount carrying a passenger, of a type in
/// `minecraft:can_float_while_ridden`, gains 0.04 of upward motion while the
/// `minecraft:entity_floatable` fluid (water) is deeper than its fluid jump threshold.
fn float_in_liquid_while_ridden(input: &TravelInput, state: &mut TravelState) {
    if input.float_while_ridden && input.fluids.water > input.fluid_jump_threshold {
        state.motion.y += f64::from(0.04_f32);
    }
}

/// `travelInWater`'s slow-down: 0.9 while sprinting, else `getWaterSlowDown` (0.8, the
/// skeleton horse's 0.96; an input that never set it keeps 0.8).
fn water_slow_down(input: &TravelInput) -> f32 {
    if input.sprinting {
        0.9
    } else if input.water_slow_down > 0.0 {
        input.water_slow_down
    } else {
        0.8
    }
}

/// `getFluidFallingAdjustedMovement`.
fn fluid_falling(input: &TravelInput, gravity: f64, falling: bool, movement: Vec3) -> Vec3 {
    if gravity == 0.0 || input.sprinting {
        return movement;
    }
    let y = if falling
        && (movement.y - 0.005).abs() >= 0.003
        && (movement.y - gravity / 16.0).abs() < 0.003
    {
        -0.003
    } else {
        movement.y - gravity / 16.0
    };
    Vec3::new(movement.x, y, movement.z)
}

/// `Level.containsAnyLiquid(box)`.
fn contains_any_liquid(world: &dyn BlockWorld, aabb: &Aabb) -> bool {
    let floor = |v: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "clamped coordinates")]
        let f = v.floor() as i32;
        f
    };
    let ceil = |v: f64| {
        #[allow(clippy::cast_possible_truncation, reason = "clamped coordinates")]
        let c = v.ceil() as i32;
        c
    };
    for x in floor(aabb[0])..ceil(aabb[3]) {
        for y in floor(aabb[1])..ceil(aabb[4]) {
            for z in floor(aabb[2])..ceil(aabb[5]) {
                if !fluid_state(world.state(BlockPos::new(x, y, z))).is_empty() {
                    return true;
                }
            }
        }
    }
    false
}

// =============================================================================================
// Shared pieces
// =============================================================================================

/// `computeModifiedFriction(friction, modifier)`: `clamp(1 − (1 − friction) × modifier, 0,
/// 1)` in floats.
pub fn modified_friction(friction: f32, modifier: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let modifier = modifier as f32;
    (1.0 - (1.0 - friction) * modifier).clamp(0.0, 1.0)
}

/// The thin slab under a box that finds the block it stands on.
pub fn below_probe(aabb: &Aabb) -> Aabb {
    [
        aabb[0],
        aabb[1] - 1.0e-6,
        aabb[2],
        aabb[3],
        aabb[1],
        aabb[5],
    ]
}

/// `BlockPos.containing`.
fn block_containing(pos: Vec3) -> BlockPos {
    #[allow(clippy::cast_possible_truncation, reason = "clamped coordinates")]
    let floor = |v: f64| v.floor() as i32;
    BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z))
}

/// `onClimbable` of an entity that is neither a spectator nor flying: the block at its feet
/// `pos` is `#climbable`, or an open trapdoor above a ladder facing the same way.
pub fn on_climbable(world: &dyn BlockWorld, pos: Vec3) -> bool {
    let feet = block_containing(pos);
    let state = world.state(feet);
    if in_static_tag(state, "minecraft:climbable") {
        return true;
    }
    if !name(state).ends_with("_trapdoor") || !get_bool(state, "open") {
        return false;
    }
    let below = world.state(BlockPos::new(feet.x, feet.y - 1, feet.z));
    name(below) == "minecraft:ladder" && get(below, "facing") == get(state, "facing")
}

/// `getBlockJumpFactor` of an entity at `pos` with box `aabb`: the block at the feet, else
/// (when that one is neutral) the block below that affects the movement.
pub fn block_jump_factor(world: &dyn BlockWorld, pos: Vec3, aabb: &Aabb) -> f32 {
    let here = support::jump_factor(world.state(block_containing(pos)));
    if here != 1.0 {
        return here;
    }
    let supporting = support::supporting_block(world, &below_probe(aabb));
    let below = support::on_pos(world, pos, supporting, support::BELOW_OFFSET);
    support::jump_factor(world.state(below))
}

/// `getJumpPower`: the jump strength (`minecraft:jump_strength`) × the block jump factor,
/// plus 0.1 per level of jump boost (`jump_boost`: the amplifier, if active), as floats.
pub fn jump_power(jump_strength: f64, block_factor: f32, jump_boost: Option<i32>) -> f32 {
    #[allow(clippy::cast_possible_truncation, reason = "vanilla casts to float")]
    let strength = jump_strength as f32;
    #[allow(clippy::cast_precision_loss, reason = "small amplifiers")]
    let boost = jump_boost.map_or(0.0, |amplifier| 0.1 * (amplifier as f32 + 1.0));
    strength * block_factor + boost
}

/// `moveRelative(speed, input)` with yaw `yaw`: the motion after the input (`getInputVector`:
/// nothing below a squared length of 1e-7, normalised above 1, scaled by `speed` and turned
/// by the yaw).
pub fn move_relative(motion: Vec3, speed: f32, input: Vec3, yaw: f32) -> Vec3 {
    let length = input.x * input.x + input.y * input.y + input.z * input.z;
    if length < 1.0e-7 {
        return motion;
    }
    let unit = if length > 1.0 {
        let dist = length.sqrt();
        if dist < f64::from(1.0e-5_f32) {
            Vec3::ZERO
        } else {
            Vec3::new(input.x / dist, input.y / dist, input.z / dist)
        }
    } else {
        input
    };
    let speed = f64::from(speed);
    let scaled = Vec3::new(unit.x * speed, unit.y * speed, unit.z * speed);
    let angle = f64::from(yaw * (std::f32::consts::PI / 180.0));
    let sin = f64::from(mth_sin(angle));
    let cos = f64::from(mth_cos(angle));
    Vec3::new(
        motion.x + (scaled.x * cos - scaled.z * sin),
        motion.y + scaled.y,
        motion.z + (scaled.z * cos + scaled.x * sin),
    )
}

/// `getFrictionInfluencedSpeed`: on the ground, `speed × 0.216 / friction³` for a block
/// friction above 0.6 (compared as a double, so the default 0.6 counts) and `speed`
/// otherwise; in the air, the flying speed (0.02 for a mob without a rider).
pub fn friction_influenced_speed(
    on_ground: bool,
    speed: f32,
    friction: f32,
    flying_speed: f32,
) -> f32 {
    if !on_ground {
        return flying_speed;
    }
    if f64::from(friction) > 0.6 {
        speed * (0.216_000_02 / (friction * friction * friction))
    } else {
        speed
    }
}

/// `jumpFromGround`: the motion after a ground jump of power `jump_power` (none at 1e-5 or
/// less): Y becomes at least the power, and a sprint adds 0.2 towards the yaw.
pub fn jump_from_ground(motion: Vec3, jump_power: f32, yaw: f32, sprinting: bool) -> Vec3 {
    if jump_power <= 1.0e-5 {
        return motion;
    }
    let mut after = Vec3::new(motion.x, f64::from(jump_power).max(motion.y), motion.z);
    if sprinting {
        let angle = f64::from(yaw * (std::f32::consts::PI / 180.0));
        after = Vec3::new(
            after.x + f64::from(-mth_sin(angle)) * 0.2,
            after.y,
            after.z + f64::from(mth_cos(angle)) * 0.2,
        );
    }
    after
}

/// `Mob.jumpInLiquid`: +0.04 (a float) with float navigation, else +0.3.
pub fn jump_in_liquid(motion: Vec3, has_float_nav: bool) -> Vec3 {
    let up = if has_float_nav {
        f64::from(0.04_f32)
    } else {
        0.3
    };
    Vec3::new(motion.x, motion.y + up, motion.z)
}

/// The input decay of `aiStep` (`applyInput`): `xxa` and `zza` times 0.98.
pub fn apply_input_decay(body: &mut MobBody) {
    body.xxa *= 0.98;
    body.zza *= 0.98;
}

/// `aiStep`'s small-motion cut for a non-player: each component below 0.003 becomes 0.
pub fn zero_small_motion(motion: Vec3) -> Vec3 {
    let cut = |v: f64| if v.abs() < 0.003 { 0.0 } else { v };
    Vec3::new(cut(motion.x), cut(motion.y), cut(motion.z))
}

// =============================================================================================
// Stored mobs
// =============================================================================================

/// The [`TravelBody`] of a stored mob: its [`MoveState`] taken out of the record for the
/// travel (put back when the body drops), its living facts, and the landing of its moves.
pub struct MobTravelBody<'w> {
    /// The level.
    pub world: &'w mut dyn BlockWorld,
    /// The mob's entity id.
    pub id: i32,
    /// The class facts of its moves ([`MoveFacts::of`]).
    pub facts: MoveFacts,
    /// What `Entity.move` remembers, taken out of `EntityBase::physics`.
    pub moves: MoveState,
    /// The last landing with a fall its moves made (the mob tick applies the damage).
    pub landing: Option<Landing>,
}

impl<'w> MobTravelBody<'w> {
    /// The body of the stored entity `id`, or `None` when it is not in the store.
    pub fn new(world: &'w mut dyn BlockWorld, id: i32) -> Option<Self> {
        let entity = world.context().entities.get_mut(id)?;
        let facts = MoveFacts::of(entity);
        let moves = std::mem::take(&mut entity.base.physics);
        Some(Self {
            world,
            id,
            facts,
            moves,
            landing: None,
        })
    }

    fn base(&self) -> Option<&EntityBase> {
        self.world
            .context_ref()
            .entities
            .get(self.id)
            .map(|e| &e.base)
    }

    fn base_mut(&mut self) -> Option<&mut EntityBase> {
        self.world
            .context()
            .entities
            .get_mut(self.id)
            .map(|e| &mut e.base)
    }
}

impl Drop for MobTravelBody<'_> {
    fn drop(&mut self) {
        let moves = std::mem::take(&mut self.moves);
        if let Some(base) = self.base_mut() {
            base.physics = moves;
        }
    }
}

impl TravelBody for MobTravelBody<'_> {
    fn world(&self) -> &dyn BlockWorld {
        self.world.as_dyn()
    }

    fn pos(&self) -> Vec3 {
        self.base().map_or(Vec3::ZERO, |b| b.pos)
    }

    fn aabb(&self) -> Aabb {
        self.base().map_or([0.0; 6], EntityBase::bounding_box)
    }

    fn context(&self) -> CollisionContext {
        // `PowderSnowBlock.canEntityWalkOnPowderSnow` of the mob (its type tag or boots).
        let walks_on_powder_snow =
            self.world
                .context_ref()
                .entities
                .get(self.id)
                .is_some_and(|entity| match &entity.kind {
                    EntityKind::Mob(mob) => can_walk_on_powder_snow(
                        entity.base.type_id,
                        mob.mob
                            .equipment
                            .get(plank_items::components::equippable::EquipmentSlot::Feet),
                    ),
                    _ => false,
                });
        match self.base() {
            Some(base) => CollisionContext {
                walks_on_powder_snow,
                stands_on_lava: crate::entity::mob::kinds::strider::stands_on_lava(
                    self.world.as_dyn(),
                    self.id,
                ),
                ..CollisionContext::of_entity(EntityRef::Stored(self.id), base, false)
            },
            None => CollisionContext::empty(),
        }
    }

    fn move_self(
        &mut self,
        delta: Vec3,
        facts: &TravelMoveFacts,
        state: &mut TravelState,
    ) -> MoveResult {
        if let Some(base) = self.base_mut() {
            base.motion = state.motion;
            base.on_ground = state.on_ground;
            base.vertical_collision_below = state.below;
        }
        self.moves.stuck_speed_multiplier = state.stuck;
        let move_facts = MoveFacts {
            gravity: facts.gravity,
            ..self.facts
        };
        let outcome = movement::move_with(
            &mut *self.world,
            self.id,
            &mut self.moves,
            &move_facts,
            MoverType::SelfMove,
            delta,
        );
        if outcome.landing.is_some() {
            self.landing = outcome.landing;
        }
        state.stuck = self.moves.stuck_speed_multiplier;
        let Some(base) = self.base() else {
            return MoveResult {
                movement: outcome.movement,
                ..MoveResult::default()
            };
        };
        state.motion = base.motion;
        MoveResult {
            movement: outcome.movement,
            horizontal: base.horizontal_collision,
            // A cancelled move reports no collision: the travel keeps its ground flag.
            vertical: (!outcome.cancelled)
                .then_some((base.vertical_collision, base.vertical_collision_below)),
            bounced: outcome.bounced,
        }
    }

    fn below_pos(&self, offset: f32) -> BlockPos {
        support::on_pos(self.world(), self.pos(), self.moves.support.block, offset)
    }

    fn reset_fall_distance(&mut self) {
        if let Some(base) = self.base_mut() {
            base.fall_distance = 0.0;
        }
    }
}

/// What [`travel_stored`] did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MobTravel {
    /// The travel's state at the end (the motion is already written back).
    pub state: TravelState,
    /// The last landing with a fall (the mob tick applies its damage).
    pub landing: Option<Landing>,
}

/// One tick of [`travel`] for the stored mob `id` with `input` (build it with
/// [`TravelInput::for_mob`]): the travel state comes from the record, the moves go through
/// [`MobTravelBody`], and the motion, ground and collision flags end up in the record.
/// `None` when the entity is not in the store.
pub fn travel_stored(
    world: &mut dyn BlockWorld,
    id: i32,
    input: &TravelInput,
) -> Option<MobTravel> {
    let base = &world.context_ref().entities.get(id)?.base;
    let mut state = TravelState {
        motion: base.motion,
        stuck: base.physics.stuck_speed_multiplier,
        on_ground: base.on_ground,
        below: base.vertical_collision_below,
        ..TravelState::default()
    };
    let landing = {
        let mut body = MobTravelBody::new(world, id)?;
        travel(&mut body, input, &mut state);
        body.landing.take()
    };
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.motion = state.motion;
        entity.base.on_ground = state.on_ground;
        entity.base.vertical_collision_below = state.below;
        entity.base.physics.stuck_speed_multiplier = state.stuck;
    }
    Some(MobTravel { state, landing })
}

#[cfg(test)]
mod tests;
