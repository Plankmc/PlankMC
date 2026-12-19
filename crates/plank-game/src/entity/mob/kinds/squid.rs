//! `minecraft:squid` (M11b AQ, research "Aquatic mobs"): an `AgeableWaterCreature` that swims
//! by setting its own motion, inks when hurt by a mob and dries out on land. The glow squid
//! ([`super::glow_squid`]) is a squid with its own fields on top.
//!
//! **Record.** An ageable mob (`Age`, `ForcedAge`, `AgeLocked` saved; a baby's box is 0.5 × 0.5
//! with its eyes at 0.37) that is neither an `Animal` nor a `Monster`: it despawns, never
//! breeds and its walk target value is 0. Nothing of the squid's own is saved. The constructor
//! draws `tentacleSpeed = 1 / (nextFloat + 1) × 0.2` from the entity random `E` after the
//! generic draws. `finalizeSpawn` is the ageable one with a 0.05 baby chance (the first of a
//! group is never a baby). Its navigation stays the default ground navigation with a water
//! malus of 0; neither goal uses it.
//!
//! **Goals** (insertion order, no flags): `SquidRandomMovementGoal` (0) and `SquidFleeGoal`
//! (1). The random movement always runs and ticks on full selector ticks: past 100 ticks of
//! `noActionTime` it clears the movement vector; otherwise it draws `nextInt(25)` and, when
//! that is 0 or the squid is out of water or has no vector (`lengthSqr ≤ 1e-5`), picks a new
//! one from an angle `nextFloat × 2π`: `(cos × 0.2, −0.1 + nextFloat × 0.2, sin × 0.2)`. The
//! flee goal runs while the squid is in water within 10 blocks of its last attacker and ticks
//! every tick: it aims away from the attacker by the full offset, scaled by `3 − (d − 5) / 5`
//! beyond 5 blocks (the normalisation is discarded, as vanilla's), but only towards water or
//! air at the target cell; towards air it stays level. The vector is a twentieth of that.
//!
//! **`aiStep`** (after the generic one): the tentacle advances by its speed; past 2π it wraps,
//! draws `nextInt(10)` (a 0 draws a new speed) and broadcasts entity event 19. In water the
//! first half of a stroke sets the tentacle angle and, past three quarters, the motion to the
//! movement vector (rotate speed 1, else ×0.8); the second half keeps 0.9 of the motion (rotate
//! speed ×0.99). The body yaw then turns a tenth towards the motion (the yaw follows), the
//! roll advances by `π × rotateSpeed × 1.5` and the pitch turns a tenth towards the motion's
//! slope. On land the motion becomes vertical only: `(y − 0.08) × airDrag` (levitation sets
//! `0.05 × (amplifier + 1)` instead) and the pitch eases towards −90.
//!
//! **`travel`** moves by the motion alone: no input, drag or gravity of its own.
//!
//! **Hurt.** After the living `hurtServer`, a hurt with a last attacker squirts ink: the squirt
//! sound at 0.4 with the voice pitch (two draws), then 30 `squid_ink` particles (three
//! `nextFloat` each) from below the body, along its old pitch and body yaw, each sent with
//! count 0 and speed 0.1.
//!
//! **Air** (`AgeableWaterCreature.baseTick`): after the base tick, a live squid out of water
//! has the air it had before the tick less 1; at −20 the air becomes 0 and it takes 2
//! `drown` damage. In water the air is 300. Fluids do not push it.
//!
//! Known differences: Paper labels the drying damage `DRYOUT` for its damage event; the domain
//! damage source has no Paper cause, so plugins see `DROWNING`. The client-only bubble and glow
//! particles of `addParticle` are not sent (vanilla's server sends none either); their random
//! draws are made.

use std::f32::consts::{PI, TAU};

use plank_types::{BlockPos, Vec3};

use super::super::species::{GlowSquidData, Species, SquidData};
use super::super::{MobCtx, sounds};
use crate::entity::EntityKind;
use crate::entity::ai::goal::{Flags, GoalKind, reduced_tick_delay};
use crate::entity::ai::{AiCx, MobAi};
use crate::entity::data::{DataValue, index};
use crate::entity::physics::movement::{self, Landing, MoveFacts, MoverType};
use crate::living::damage::{DamageSource, HurtOutcome};
use crate::util::mth::{cos, sin};
use crate::world::BlockWorld;
use crate::world::events::{Particle, WorldEvent};

/// `Squid.getDefaultGravity`.
pub const GRAVITY: f64 = 0.08;
/// Entity event 19: the tentacles start a new stroke.
pub const TENTACLE_EVENT: i8 = 19;
/// `Squid.getSoundVolume`.
pub const SOUND_VOLUME: f32 = 0.4;
/// `AgeableWaterCreature`'s air out of water before it dries out.
const DRY_OUT_AIR: i32 = -20;
/// The air a squid in water has.
const FULL_AIR: i32 = 300;
/// `(float) (Math.PI / 180.0)`.
const DEG_TO_RAD: f32 = PI / 180.0;
/// `180.0F / (float) Math.PI`.
const RAD_TO_DEG: f32 = 180.0 / PI;

/// The squid fields of a squid or a glow squid.
pub fn data(species: &Species) -> Option<&SquidData> {
    match species {
        Species::Squid(squid) | Species::GlowSquid(GlowSquidData { squid, .. }) => Some(squid),
        _ => None,
    }
}

/// The squid fields of a squid or a glow squid, mutable.
pub fn data_mut(species: &mut Species) -> Option<&mut SquidData> {
    match species {
        Species::Squid(squid) | Species::GlowSquid(GlowSquidData { squid, .. }) => Some(squid),
        _ => None,
    }
}

/// `1 / (nextFloat + 1) × 0.2` from `e`: a new tentacle speed.
pub fn tentacle_speed(e: &mut crate::util::java_random::JavaRandom) -> f32 {
    1.0 / (e.next_float() + 1.0) * 0.2
}

/// `registerGoals` of the squid (see the module documentation).
pub fn register_goals(ai: &mut MobAi) {
    ai.goals.add(0, GoalKind::Squid(SquidGoal::RandomMovement));
    ai.goals
        .add(1, GoalKind::Squid(SquidGoal::Flee { flee_ticks: 0 }));
}

// =============================================================================================
// Goals
// =============================================================================================

/// The squid's two goals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SquidGoal {
    /// `SquidRandomMovementGoal`.
    RandomMovement,
    /// `SquidFleeGoal` with its `fleeTicks`.
    Flee {
        /// `fleeTicks`.
        flee_ticks: i32,
    },
}

impl SquidGoal {
    /// The goal's flags (none).
    pub fn flags(&self) -> Flags {
        0
    }

    /// The Java class name (trace lines).
    pub fn java_name(&self) -> &'static str {
        match self {
            Self::RandomMovement => "SquidRandomMovementGoal",
            Self::Flee { .. } => "SquidFleeGoal",
        }
    }

    /// `canUse`: always for the random movement; in water within 10 blocks of the last
    /// attacker for the flight.
    pub fn can_use(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        match self {
            Self::RandomMovement => true,
            Self::Flee { .. } => {
                cx.mob.base().physics.in_water
                    && attacker_pos(cx.mob)
                        .is_some_and(|by| by.distance_squared(cx.mob.base().pos) < 100.0)
            }
        }
    }

    /// `canContinueToUse`: `canUse`.
    pub fn can_continue(&mut self, cx: &mut AiCx<'_, '_>) -> bool {
        self.can_use(cx)
    }

    /// `isInterruptable`.
    pub fn is_interruptable(&self) -> bool {
        true
    }

    /// `start`: the flight counts from 0.
    pub fn start(&mut self, _cx: &mut AiCx<'_, '_>) {
        if let Self::Flee { flee_ticks } = self {
            *flee_ticks = 0;
        }
    }

    /// `stop`.
    pub fn stop(&mut self, _cx: &mut AiCx<'_, '_>) {}

    /// `tick` (see the module documentation).
    pub fn tick(&mut self, cx: &mut AiCx<'_, '_>) {
        match self {
            Self::RandomMovement => random_movement(cx.mob),
            Self::Flee { flee_ticks } => {
                *flee_ticks += 1;
                flee(cx.mob);
            }
        }
    }

    /// `requiresUpdateEveryTick`: the flight only.
    pub fn requires_update_every_tick(&self) -> bool {
        matches!(self, Self::Flee { .. })
    }
}

/// The feet of the mob's last attacker (`getLastHurtByMob`), when it is known.
fn attacker_pos(cx: &MobCtx<'_>) -> Option<Vec3> {
    let (by, _) = cx.mob().mob.last_hurt_by_mob?;
    cx.living(by).map(|facts| facts.pos)
}

fn movement_vector<'a>(cx: &'a mut MobCtx<'_>) -> Option<&'a mut Vec3> {
    data_mut(&mut cx.mob_mut().species).map(|squid| &mut squid.movement_vector)
}

/// What the random movement decided this tick, before the vector is written.
enum DriftDecision {
    /// Long idle: the vector clears.
    Clear,
    /// Keep the current vector.
    Keep,
    /// Swim along this fresh drift.
    Drift(Vec3),
}

/// Decide the drift. Draw order matters: the idle branch returns before any draw,
/// then the pick lot, then (only when a fresh drift is picked) the heading angle
/// and the height, in that order; both trig components come from the one heading.
fn drift_decision(cx: &mut MobCtx<'_>) -> DriftDecision {
    if cx.mob().mob.body.no_action_time > 100 {
        return DriftDecision::Clear;
    }
    let pick_lot = cx.e().next_int(reduced_tick_delay(50));
    let touching_water = cx.base().physics.in_water;
    let has_vector = data(&cx.mob().species).is_some_and(has_movement_vector);
    if pick_lot != 0 && touching_water && has_vector {
        return DriftDecision::Keep;
    }
    let heading = cx.e().next_float() * TAU;
    let rise = -0.1_f32 + cx.e().next_float() * 0.2;
    let drift_speed = 0.2_f32;
    DriftDecision::Drift(Vec3::new(
        f64::from(cos(heading) * drift_speed),
        f64::from(rise),
        f64::from(sin(heading) * drift_speed),
    ))
}

/// `SquidRandomMovementGoal.tick`.
fn random_movement(cx: &mut MobCtx<'_>) {
    match drift_decision(cx) {
        DriftDecision::Clear => {
            if let Some(vector) = movement_vector(cx) {
                *vector = Vec3::ZERO;
            }
        }
        DriftDecision::Keep => {}
        DriftDecision::Drift(drift) => {
            if let Some(slot) = movement_vector(cx) {
                *slot = drift;
            }
        }
    }
}

/// `hasMovementVector`: `lengthSqr > 1e-5`.
pub fn has_movement_vector(squid: &SquidData) -> bool {
    let v = squid.movement_vector;
    v.x * v.x + v.y * v.y + v.z * v.z > f64::from(1.0E-5_f32)
}

/// `SquidFleeGoal.tick` after the counter.
fn flee(cx: &mut MobCtx<'_>) {
    let Some(by) = attacker_pos(cx) else {
        return;
    };
    let pos = cx.base().pos;
    let mut away = Vec3::new(pos.x - by.x, pos.y - by.y, pos.z - by.z);
    #[allow(clippy::cast_possible_truncation, reason = "BlockPos.containing")]
    let cell = BlockPos::new(
        (pos.x + away.x).floor() as i32,
        (pos.y + away.y).floor() as i32,
        (pos.z + away.z).floor() as i32,
    );
    let state = cx.world.state(cell);
    let air = plank_data::blocks::is_air(state);
    if !crate::fluids::state::fluid_state(state).is_water() && !air {
        return;
    }
    let length = (away.x * away.x + away.y * away.y + away.z * away.z).sqrt();
    if length > 0.0 {
        let mut speed = 3.0;
        if length > 5.0 {
            speed -= (length - 5.0) / 5.0;
        }
        if speed > 0.0 {
            away = Vec3::new(away.x * speed, away.y * speed, away.z * speed);
        }
    }
    if air {
        away.y -= away.y;
    }
    if let Some(vector) = movement_vector(cx) {
        *vector = Vec3::new(away.x / 20.0, away.y / 20.0, away.z / 20.0);
    }
}

// =============================================================================================
// aiStep, travel, air
// =============================================================================================

/// The squid's part of `aiStep` (see the module documentation).
pub fn ai_step(cx: &mut MobCtx<'_>) {
    let Some(mut squid) = data(&cx.mob().species).cloned() else {
        return;
    };
    advance_tentacle(cx, &mut squid);
    if cx.base().physics.in_water {
        swim_stroke(cx, &mut squid);
    } else {
        fall_on_land(cx, &mut squid);
    }
    if let Some(slot) = data_mut(&mut cx.mob_mut().species) {
        *slot = squid;
    }
}

/// Save the old rotations, advance the tentacle by its speed, and wrap a full
/// turn: the wrap draw and the event stay in that order, after the saves.
fn advance_tentacle(cx: &mut MobCtx<'_>, squid: &mut SquidData) {
    squid.x_body_rot_o = squid.x_body_rot;
    squid.z_body_rot_o = squid.z_body_rot;
    squid.old_tentacle_movement = squid.tentacle_movement;
    squid.old_tentacle_angle = squid.tentacle_angle;
    squid.tentacle_movement += squid.tentacle_speed;
    if f64::from(squid.tentacle_movement) > std::f64::consts::TAU {
        squid.tentacle_movement -= TAU;
        if cx.e().next_int(10) == 0 {
            squid.tentacle_speed = tentacle_speed(cx.e());
        }
        cx.entity_event(TENTACLE_EVENT);
    }
}

/// The in-water stroke: set the tentacle angle and the motion, then turn the
/// body yaw and pitch towards the motion and advance the roll.
fn swim_stroke(cx: &mut MobCtx<'_>, squid: &mut SquidData) {
    let mut motion = cx.base().motion;
    if squid.tentacle_movement < PI {
        let scale = squid.tentacle_movement / PI;
        squid.tentacle_angle = sin(scale * scale * PI) * PI * 0.25;
        if scale > 0.75 {
            motion = squid.movement_vector;
            squid.rotate_speed = 1.0;
        } else {
            squid.rotate_speed *= 0.8;
        }
    } else {
        squid.tentacle_angle = 0.0;
        motion = Vec3::new(motion.x * 0.9, motion.y * 0.9, motion.z * 0.9);
        squid.rotate_speed *= 0.99;
    }
    let horizontal = (motion.x * motion.x + motion.z * motion.z).sqrt();
    let body = &mut cx.mob_mut().mob.body;
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float casts")]
    let yaw_to = -(crate::util::mth::atan2(motion.x, motion.z) as f32) * RAD_TO_DEG;
    body.body_yaw += (yaw_to - body.body_yaw) * 0.1;
    let body_yaw = body.body_yaw;
    let base = cx.base_mut();
    base.motion = motion;
    if body_yaw.is_finite() {
        base.yaw = body_yaw;
    }
    squid.z_body_rot += PI * squid.rotate_speed * 1.5;
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's float casts")]
    let pitch_to = -(crate::util::mth::atan2(horizontal, motion.y) as f32) * RAD_TO_DEG;
    squid.x_body_rot += (pitch_to - squid.x_body_rot) * 0.1;
}

/// Out of the water the squid only falls: a vertical motion from levitation or
/// gravity and drag, with the pitch easing towards straight down.
fn fall_on_land(cx: &mut MobCtx<'_>, squid: &mut SquidData) {
    let motion = cx.base().motion;
    squid.tentacle_angle = sin(squid.tentacle_movement).abs() * PI * 0.25;
    let mob = cx.mob();
    let levitation = plank_data::effects::mob_effect_id("minecraft:levitation")
        .and_then(|id| mob.living.effects.amplifier(u32::from(id)));
    let air_drag = crate::living::travel::modified_friction(
        0.98,
        mob.living.attributes.value("minecraft:air_drag_modifier"),
    );
    let y = match levitation {
        Some(amplifier) => 0.05 * f64::from(amplifier + 1),
        None => motion.y - gravity(cx.base().no_gravity),
    };
    cx.base_mut().motion = Vec3::new(0.0, y * f64::from(air_drag), 0.0);
    squid.x_body_rot += (-90.0 - squid.x_body_rot) * 0.02;
}

/// `getGravity`: 0.08, or 0 with `NoGravity`.
fn gravity(no_gravity: bool) -> f64 {
    if no_gravity { 0.0 } else { GRAVITY }
}

/// `Squid.travel`: `move(SELF, deltaMovement)` of the stored squid `id`; the landing with a
/// fall it made, if any (the mob tick applies its damage).
pub fn travel(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    let entity = world.context().entities.get_mut(id)?;
    let mut facts = MoveFacts::of(entity);
    let motion = entity.base.motion;
    let slow_falling = match &entity.kind {
        EntityKind::Mob(mob) => plank_data::effects::mob_effect_id("minecraft:slow_falling")
            .is_some_and(|effect| mob.living.effects.amplifier(u32::from(effect)).is_some()),
        _ => false,
    };
    // `getEffectiveGravity` with the squid's own gravity.
    let gravity = gravity(entity.base.no_gravity);
    facts.gravity = if motion.y <= 0.0 && slow_falling {
        gravity.min(0.01)
    } else {
        gravity
    };
    let mut state = std::mem::take(&mut entity.base.physics);
    let outcome = movement::move_with(world, id, &mut state, &facts, MoverType::SelfMove, motion);
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.physics = state;
    }
    outcome.landing
}

/// `AgeableWaterCreature.handleAirSupply(preTickAirSupply)` of the stored mob `id` after its
/// base tick; `in_water` is the base tick's `wasTouchingWater`.
pub fn handle_air_supply(world: &mut dyn BlockWorld, id: i32, pre_tick_air: i32, in_water: bool) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let EntityKind::Mob(mob) = &entity.kind else {
        return;
    };
    let alive = entity.base.is_alive() && mob.living.health > 0.0;
    let mut dried = false;
    let air = if alive && !in_water {
        let air = pre_tick_air - 1;
        if air <= DRY_OUT_AIR {
            dried = true;
            0
        } else {
            air
        }
    } else {
        FULL_AIR
    };
    let base = &mut entity.base;
    if base.air != air {
        base.air = air;
        if let Some(slot) = index(base.type_id, "DATA_AIR_SUPPLY_ID") {
            base.data.set(slot, DataValue::Int(air));
        }
    }
    if dried {
        super::super::living::hurt_stored(world, id, &DamageSource::of("minecraft:drown"), 2.0);
    }
}

// =============================================================================================
// Hurt
// =============================================================================================

/// The squid's part of `hurtServer` after the living one: a hurt with a last attacker squirts
/// ink.
pub fn after_hurt(cx: &mut MobCtx<'_>, _source: &DamageSource, outcome: &HurtOutcome) {
    if outcome.hurt && cx.mob().mob.last_hurt_by_mob.is_some() {
        spawn_ink(cx);
    }
}

/// `Squid.spawnInk` (see the module documentation).
pub fn spawn_ink(cx: &mut MobCtx<'_>) {
    let glow = matches!(cx.mob().species, Species::GlowSquid(_));
    let (sound, particle) = if glow {
        (
            "minecraft:entity.glow_squid.squirt",
            "minecraft:glow_squid_ink",
        )
    } else {
        ("minecraft:entity.squid.squirt", "minecraft:squid_ink")
    };
    let pitch = sounds::voice_pitch(cx);
    if let Some(sound) = sounds::sound_id(sound) {
        cx.sound(sound, SOUND_VOLUME, pitch);
    }
    let Some(squid) = data(&cx.mob().species) else {
        return;
    };
    let pitch_o = squid.x_body_rot_o;
    let yaw_o = cx.mob().mob.body.old_body_yaw;
    let rotate = |v: Vec3| y_rot(x_rot(v, pitch_o * DEG_TO_RAD), -yaw_o * DEG_TO_RAD);
    let base = cx.base().pos;
    let below = rotate(Vec3::new(0.0, -1.0, 0.0));
    let origin = [base.x + below.x, base.y + below.y + 0.5, base.z + below.z];
    let scale_base = if cx.mob().is_baby() { 0.1_f32 } else { 0.3 };
    let particle = Particle::Simple(
        plank_data::registry::static_registry("minecraft:particle_type")
            .and_then(|registry| registry.id_of(particle))
            .unwrap_or(0),
    );
    for _ in 0..30 {
        let x = f64::from(cx.e().next_float()) * 0.6 - 0.3;
        let z = f64::from(cx.e().next_float()) * 0.6 - 0.3;
        let dir = rotate(Vec3::new(x, -1.0, z));
        let scale = f64::from(scale_base + cx.e().next_float() * 2.0);
        #[allow(clippy::cast_possible_truncation, reason = "the packet's floats")]
        let dist = [
            (dir.x * scale) as f32,
            (dir.y * scale) as f32,
            (dir.z * scale) as f32,
        ];
        cx.world.context().events.push(WorldEvent::Particles {
            particle,
            override_limiter: false,
            always_show: false,
            pos: origin,
            dist,
            max_speed: [0.1; 3],
            count: 0,
        });
    }
}

/// `Vec3.xRot(radians)`.
fn x_rot(v: Vec3, radians: f32) -> Vec3 {
    let (cos, sin) = (f64::from(cos(radians)), f64::from(sin(radians)));
    Vec3::new(v.x, v.y * cos + v.z * sin, v.z * cos - v.y * sin)
}

/// `Vec3.yRot(radians)`.
fn y_rot(v: Vec3, radians: f32) -> Vec3 {
    let (cos, sin) = (f64::from(cos(radians)), f64::from(sin(radians)));
    Vec3::new(v.x * cos + v.z * sin, v.y, v.z * cos - v.x * sin)
}

/// `AgeableWaterCreature.getBaseExperienceReward`: 1 to 3 (babies drop none).
pub fn experience_reward(cx: &mut MobCtx<'_>) -> i32 {
    super::super::drops::base_experience_reward(cx)
}

#[cfg(test)]
mod tests;
