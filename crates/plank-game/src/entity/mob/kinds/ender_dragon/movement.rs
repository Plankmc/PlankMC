//! The ender dragon's `aiStep` body: the crystal heal link, the flap timer, the flight
//! history, the phase machine's tick, the steering toward the phase's target, the move and
//! the motion's slide, the parts' placement and the wall check (`EnderDragon.aiStep`,
//! `tickPart`, `checkWalls`).
//!
//! The dragon is not a path mob and does not use `LivingEntity.travel`: its `aiStep` moves it
//! directly by `moveRelative` then `move(SELF, ...)` (no gravity, no collision: `noPhysics`),
//! and the motion is slid horizontally by how much the move went where the dragon aimed. It
//! runs from the kind's `travel` hook because the shared aiStep would otherwise cut its small
//! motion first (the dragon's `aiStep` never calls `LivingEntity.aiStep`); [`super::pre_ai_step`]
//! saves the motion before that cut and this restores it.
//!
//! Draws: `E` once per tick for the crystal search (`nextInt(10)`), the phase's own draws, and
//! three ints per destroyed wall block. The flap timer's `Math.pow` draws nothing.

#![allow(
    clippy::cast_possible_truncation,
    reason = "vanilla's float layout math casts explicitly"
)]

use plank_types::Vec3;

use crate::entity::EntityKind;
use crate::entity::physics::movement::Landing;
use crate::interaction::place_context::{mth_cos, mth_sin};
use crate::world::BlockWorld;

use super::flight::mth_floor_double;
use super::phases::{DragonBody, PhaseCx};
use super::record::{self, EnderDragonData};

/// `(float) (Math.PI / 180)`, the degrees-to-radians factor of the dragon's math.
pub const DEG: f32 = (std::f64::consts::PI / 180.0) as f32;

/// `Vec3.normalize`: the unit vector, or zero when the length is under `1.0E-4`.
pub fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < 1.0e-4 {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// The horizontal length of a vector (`Vec3.horizontalDistance`).
pub fn horizontal_distance(v: Vec3) -> f64 {
    (v.x * v.x + v.z * v.z).sqrt()
}

/// `Mth.wrapDegrees(float)`.
pub fn wrap_degrees_f32(angle: f32) -> f32 {
    let mut normalized = angle % 360.0;
    if normalized >= 180.0 {
        normalized -= 360.0;
    }
    if normalized < -180.0 {
        normalized += 360.0;
    }
    normalized
}

/// `Mth.wrapDegrees(double)`.
pub fn wrap_degrees_f64(angle: f64) -> f64 {
    let mut normalized = angle % 360.0;
    if normalized >= 180.0 {
        normalized -= 360.0;
    }
    if normalized < -180.0 {
        normalized += 360.0;
    }
    normalized
}

/// `Mth.clamp(float, float, float)`.
fn clamp_f32(value: f32, min: f32, max: f32) -> f32 {
    if value < min { min } else { value.min(max) }
}

/// `Mth.clamp(double, double, double)`.
fn clamp_f64(value: f64, min: f64, max: f64) -> f64 {
    if value < min { min } else { value.min(max) }
}

/// `Entity.calculateViewVector(pitch, yaw)` with the current rotations (the head's look at
/// partial tick 1).
pub fn head_look_vector(body: &DragonBody) -> Vec3 {
    let real_x = body.pitch * DEG;
    let real_y = -body.yaw * DEG;
    let y_cos = mth_cos(f64::from(real_y));
    let y_sin = mth_sin(f64::from(real_y));
    let x_cos = mth_cos(f64::from(real_x));
    let x_sin = mth_sin(f64::from(real_x));
    Vec3::new(
        f64::from(y_sin * x_cos),
        f64::from(-x_sin),
        f64::from(y_cos * x_cos),
    )
}

/// The facts of the dragon's record a tick reads.
struct Facts {
    pos: Vec3,
    yaw: f32,
    pitch: f32,
    health: f32,
    max_health: f32,
    tick_count: i32,
    hurt_time: i32,
    dead_or_dying: bool,
}

impl Facts {
    fn read(world: &dyn BlockWorld, id: i32) -> Option<Self> {
        let entity = world.context_ref().entities.get(id)?;
        let EntityKind::Mob(mob) = &entity.kind else {
            return None;
        };
        Some(Self {
            pos: entity.base.pos,
            yaw: entity.base.yaw,
            pitch: entity.base.pitch,
            health: mob.living.health,
            max_health: mob.living.max_health(),
            tick_count: entity.base.tick_count,
            hurt_time: mob.living.hurt_time,
            dead_or_dying: mob.living.is_dead_or_dying(),
        })
    }
}

/// The dragon's whole server `aiStep` (see the module documentation). No landing: the dragon
/// never reports fall damage.
pub fn ai_step(world: &mut dyn BlockWorld, id: i32) -> Option<Landing> {
    super::parts::ensure(world, id);
    let facts = Facts::read(world, id)?;
    let mut data = record::take(world, id)?;
    if facts.dead_or_dying {
        // The death animation is `death.rs`; `aiStep` only makes particles then, drawing
        // three floats per tick.
        let random = &mut world.context().entity_random;
        let _ = random.next_float();
        let _ = random.next_float();
        let _ = random.next_float();
        record::put(world, id, data);
        return None;
    }
    let mut body = DragonBody {
        pos: facts.pos,
        // The motion before the shared cut (stashed by the pre hook).
        motion: data.stashed_motion,
        yaw: facts.yaw,
        pitch: facts.pitch,
        health: facts.health,
        max_health: facts.max_health,
        tick_count: facts.tick_count,
        hurt_time: facts.hurt_time,
        y_rot_a: data.y_rot_a,
        head_pos: super::parts::head_pos(world, id).unwrap_or(Vec3::ZERO),
    };
    tend_beacon_link(world, id, &mut body, &mut data);
    // `oFlapTime = flapTime`, then the flap speed from the motion.
    data.o_flap_time = data.flap_time;
    let flap_speed = {
        #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
        let horizontal = horizontal_distance(body.motion) as f32;
        let mut flap = 0.2_f32 / (horizontal * 10.0 + 1.0);
        flap *= 2.0_f64.powf(body.motion.y) as f32;
        flap
    };
    if data.phases.is_sitting() {
        data.flap_time += 0.1;
    } else if data.in_wall {
        data.flap_time += flap_speed * 0.5;
    } else {
        data.flap_time += flap_speed;
    }
    body.yaw = wrap_degrees_f32(body.yaw);
    data.history.record(body.pos.y, body.yaw);
    // The island graph is built on first use (the heightmap of the ring columns).
    data.nodes.build(world.as_dyn());
    // The phase tick, then the new phase once more when it changed (`aiStep`'s server block).
    // The history and the node graph are taken out so the phase can borrow the world too.
    let mut phases = std::mem::take(&mut data.phases);
    let fight = data.fight;
    let origin = data.fight_origin;
    let in_wall = data.in_wall;
    let mut nodes = std::mem::take(&mut data.nodes);
    let history = std::mem::take(&mut data.history);
    {
        let mut cx = PhaseCx {
            world: &mut *world,
            id,
            body: &mut body,
            history: &history,
            nodes: &mut nodes,
            fight,
            fight_origin: (origin.x, origin.y, origin.z),
        };
        let before = phases.current;
        phases.tick(&mut cx);
        if phases.current != before {
            phases.tick(&mut cx);
        }
        if let Some(target) = phases.fly_target()
            // Paper: `EnderDragon.aiStep` skips the whole movement block for the hover phase
            // ("Don't move when hovering"); vanilla would drift it around its target.
            && phases.current != super::phases::DragonPhase::Hovering
        {
            steer(&mut cx, &phases, target, in_wall);
        }
    }
    data.nodes = nodes;
    data.history = history;
    data.phases = phases;
    data.y_rot_a = body.y_rot_a;
    // `yBodyRot = getYRot()`.
    let body_yaw = body.yaw;
    // The parts follow the final position.
    super::parts::update(
        world,
        id,
        body.pos,
        body.yaw,
        &data.history,
        data.phases.is_sitting(),
        body.hurt_time,
    );
    // `checkWalls`: break what the head, neck and body touch, or remember the wall.
    let mut in_wall = false;
    for bounds in super::parts::boxes(world, id) {
        in_wall |= check_walls(world, &bounds);
    }
    data.in_wall = in_wall;
    write_body(world, id, &body, body_yaw);
    sync_phase(world, id, data.phases.current);
    record::put(world, id, data);
    None
}

/// Writes the phase id to the synched `DATA_PHASE` when it changed (`setPhase` does it at
/// once in vanilla).
fn sync_phase(world: &mut dyn BlockWorld, id: i32, phase: super::phases::DragonPhase) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    let type_id = entity.base.type_id;
    if let Some(slot) = crate::entity::data::index(type_id, "DATA_PHASE") {
        let value = crate::entity::data::DataValue::Int(phase.id());
        if entity.base.data.get(slot) != Some(&value) {
            entity.base.data.set(slot, value);
        }
    }
}

/// Writes the body's final fields to the record (position, motion, rotation, health).
#[allow(clippy::float_cmp, reason = "vanilla compares the health exactly")]
fn write_body(world: &mut dyn BlockWorld, id: i32, body: &DragonBody, body_yaw: f32) {
    let Some(entity) = world.context().entities.get_mut(id) else {
        return;
    };
    entity.base.pos = body.pos;
    entity.base.motion = body.motion;
    entity.base.yaw = body.yaw;
    entity.base.pitch = body.pitch;
    let type_id = entity.base.type_id;
    let EntityKind::Mob(mob) = &mut entity.kind else {
        return;
    };
    mob.mob.body.body_yaw = body_yaw;
    let mut new_health = None;
    if mob.living.health != body.health {
        let max = mob.living.max_health();
        let health = body.health.clamp(0.0, max);
        mob.living.health = health;
        new_health = Some(health);
    }
    if let Some(health) = new_health
        && let Some(slot) = crate::entity::data::index(type_id, "DATA_HEALTH_ID")
    {
        entity
            .base
            .data
            .set(slot, crate::entity::data::DataValue::Float(health));
    }
    world.context().entities.moved(id);
}

/// Tend the beacon link: mend from the linked beacon first, then the search draw,
/// which happens on every call after that block, healing or not.
fn tend_beacon_link(
    world: &mut dyn BlockWorld,
    id: i32,
    body: &mut DragonBody,
    data: &mut EnderDragonData,
) {
    mend_from_linked_beacon(world, body, data);
    refresh_beacon_link(world, id, data);
}

/// Removal before healing, through the else branch: a vanished link is dropped and
/// never mends on the same call; a live one mends one health every tenth tick.
fn mend_from_linked_beacon(
    world: &mut dyn BlockWorld,
    body: &mut DragonBody,
    data: &mut EnderDragonData,
) {
    if let Some(linked) = data.nearest_crystal {
        let link_stale = world.context_ref().entities.get(linked).is_none();
        if link_stale {
            data.nearest_crystal = None;
        } else if body.tick_count % 10 == 0 && body.health < body.max_health {
            body.health += 1.0;
        }
    }
}

/// The search draw, then the scan of the widened box around the dragon: the nearest
/// beacon wins on a strict comparison (the first seen keeps a tie), and the link is
/// assigned even when the scan finds none.
fn refresh_beacon_link(world: &mut dyn BlockWorld, id: i32, data: &mut EnderDragonData) {
    if world.context().entity_random.next_int(10) != 0 {
        return;
    }
    let Some(entity) = world.context_ref().entities.get(id) else {
        return;
    };
    let mut search_bounds = entity.base.bounding_box();
    for (corner, extent) in search_bounds.iter_mut().enumerate() {
        *extent += if corner < 3 { -32.0 } else { 32.0 };
    }
    let dragon_at = entity.base.pos;
    let candidates = world
        .context_ref()
        .entities
        .entities_in(&search_bounds, |other| {
            crate::entity::static_entity::StaticKind::of_type(other.base.type_id)
                == Some(crate::entity::static_entity::StaticKind::EndCrystal)
        });
    let mut nearest_seen: Option<i32> = None;
    let mut best_gap = f64::MAX;
    for candidate in candidates {
        let Some(entity) = world.context_ref().entities.get(candidate) else {
            continue;
        };
        let gap = entity.base.pos.distance_squared(dragon_at);
        if gap < best_gap {
            best_gap = gap;
            nearest_seen = Some(candidate);
        }
    }
    data.nearest_crystal = nearest_seen;
}

/// The steering toward the phase's target (`aiStep`'s target block) and the move.
#[allow(
    clippy::suboptimal_flops,
    reason = "vanilla rounds each float operation separately, no fused multiply-add"
)]
fn steer(cx: &mut PhaseCx<'_>, phases: &super::phases::PhaseStates, target: Vec3, in_wall: bool) {
    let body = &mut *cx.body;
    let xdd = target.x - body.pos.x;
    let ydd = target.y - body.pos.y;
    let zdd = target.z - body.pos.z;
    let dist_to_target = xdd * xdd + ydd * ydd + zdd * zdd;
    let max = phases.fly_speed();
    let horizontal = (xdd * xdd + zdd * zdd).sqrt();
    let clamped_y = if horizontal > 0.0 {
        clamp_f64(ydd / horizontal, -f64::from(max), f64::from(max))
    } else {
        ydd
    };
    apply_vertical_push(&mut body.motion.y, clamped_y);
    body.yaw = wrap_degrees_f32(body.yaw);
    let aim = normalize(Vec3::new(xdd, ydd, zdd));
    let yaw_rad = body.yaw * DEG;
    let dir = normalize(Vec3::new(
        f64::from(mth_sin(f64::from(yaw_rad))),
        body.motion.y,
        -f64::from(mth_cos(f64::from(yaw_rad))),
    ));
    let dot = (dir.x * aim.x + dir.y * aim.y + dir.z * aim.z) as f32;
    // `Math.max(((float) dir.dot(aim) + 0.5F) / 1.5F, 0.0F)`.
    let dot = ((dot + 0.5) / 1.5).max(0.0);
    if xdd.abs() > 1.0e-5 || zdd.abs() > 1.0e-5 {
        let angle = crate::util::mth::atan2(xdd, zdd) as f32;
        let y_rot_d = wrap_degrees_f32(180.0 - angle * (180.0 / std::f32::consts::PI) - body.yaw);
        let y_rot_d = clamp_f32(y_rot_d, -50.0, 50.0);
        body.y_rot_a *= 0.8;
        body.y_rot_a += y_rot_d * phases.turn_speed(body.motion);
        body.yaw += body.y_rot_a * 0.1;
    }
    #[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
    let span = (2.0 / (dist_to_target + 1.0)) as f32;
    let speed = 0.06 * (dot * span + (1.0 - span));
    move_relative(cx, speed, Vec3::new(0.0, 0.0, -1.0));
    // `move(MoverType.SELF, delta)` with `noPhysics`: the position moves by the motion and the
    // collision flags clear.
    // A dragon whose head, neck or body is inside a wall moves at 0.8 of its motion
    // (`scale(0.8F)`).
    let body = &mut *cx.body;
    let delta = if in_wall {
        let scale = f64::from(0.8_f32);
        Vec3::new(
            body.motion.x * scale,
            body.motion.y * scale,
            body.motion.z * scale,
        )
    } else {
        body.motion
    };
    body.pos = Vec3::new(
        body.pos.x + delta.x,
        body.pos.y + delta.y,
        body.pos.z + delta.z,
    );
    let actual = normalize(body.motion);
    let slide = 0.8 + 0.15 * (actual.x * dir.x + actual.y * dir.y + actual.z * dir.z + 1.0) / 2.0;
    body.motion = Vec3::new(
        body.motion.x * slide,
        body.motion.y * f64::from(0.91_f32),
        body.motion.z * slide,
    );
}

/// The vertical push toward the phase's target: `ydd * 0.01` in 26.3, ten times stronger
/// (`ydd * 0.1`, through `addDeltaMovement`) in 26.4.
pub(super) fn vertical_push(clamped_y: f64) -> f64 {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        clamped_y * 0.1
    } else {
        clamped_y * 0.01
    }
}

/// Adds the vertical push to `motion_y`: 26.4's `addDeltaMovement` refuses a momentum with a
/// non-finite component, 26.3's `setDeltaMovement(getDeltaMovement().add(...))` keeps it.
pub(super) fn apply_vertical_push(motion_y: &mut f64, clamped_y: f64) {
    let push = vertical_push(clamped_y);
    if plank_data::game_data::current() != plank_data::GameVersion::V26_4 || push.is_finite() {
        *motion_y += push;
    }
}

/// `Entity.moveRelative(speed, input)`.
fn move_relative(cx: &mut PhaseCx<'_>, speed: f32, input: Vec3) {
    let length = input.x * input.x + input.y * input.y + input.z * input.z;
    if length < 1.0e-7 {
        return;
    }
    let movement = if length > 1.0 {
        let unit = normalize(input);
        Vec3::new(
            unit.x * f64::from(speed),
            unit.y * f64::from(speed),
            unit.z * f64::from(speed),
        )
    } else {
        Vec3::new(
            input.x * f64::from(speed),
            input.y * f64::from(speed),
            input.z * f64::from(speed),
        )
    };
    let yaw = cx.body.yaw;
    let sin = mth_sin(f64::from(yaw * DEG));
    let cos = mth_cos(f64::from(yaw * DEG));
    let delta = Vec3::new(
        movement.x * f64::from(cos) - movement.z * f64::from(sin),
        movement.y,
        movement.z * f64::from(cos) + movement.x * f64::from(sin),
    );
    cx.body.motion = Vec3::new(
        cx.body.motion.x + delta.x,
        cx.body.motion.y + delta.y,
        cx.body.motion.z + delta.z,
    );
}

/// `checkWalls(level, bb)`: every non-air block of the box that is not dragon-transparent is
/// destroyed (no drops) when mob griefing is on and it is not dragon-immune, else the box hit a
/// wall. Returns whether it hit a wall.
fn check_walls(world: &mut dyn BlockWorld, bounds: &[f64; 6]) -> bool {
    let (x0, y0, z0) = (
        mth_floor_double(bounds[0]),
        mth_floor_double(bounds[1]),
        mth_floor_double(bounds[2]),
    );
    let (x1, y1, z1) = (
        mth_floor_double(bounds[3]),
        mth_floor_double(bounds[4]),
        mth_floor_double(bounds[5]),
    );
    let mut hit_wall = false;
    let mut destroyed = false;
    let mob_griefing = world.context_ref().rules.mob_griefing;
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                let pos = plank_types::BlockPos::new(x, y, z);
                let state = world.state(pos);
                if plank_data::blocks::is_air(state)
                    || crate::blocks::families::state::in_static_tag(
                        state,
                        "minecraft:dragon_transparent",
                    )
                {
                    continue;
                }
                if mob_griefing
                    && !crate::blocks::families::state::in_static_tag(
                        state,
                        "minecraft:dragon_immune",
                    )
                {
                    destroyed |= crate::world::set_block(
                        world,
                        pos,
                        0,
                        crate::world::flags::UpdateFlags::ALL,
                        crate::world::flags::UPDATE_LIMIT,
                    );
                } else {
                    hit_wall = true;
                }
            }
        }
    }
    if destroyed {
        let (x, y, z) = {
            let random = &mut world.context().entity_random;
            (
                x0 + random.next_int(x1 - x0 + 1),
                y0 + random.next_int(y1 - y0 + 1),
                z0 + random.next_int(z1 - z0 + 1),
            )
        };
        world
            .context()
            .events
            .entities
            .push(crate::entity::events::EntityEvent::LevelEvent {
                event: 2008,
                pos: plank_types::BlockPos::new(x, y, z),
                data: 0,
            });
    }
    hit_wall
}
