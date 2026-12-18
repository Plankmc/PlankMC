//! Shoot math and rotation (M10b design B11; PJ §1.2): `Projectile.getMovementToShoot`,
//! `shoot`, `shootFromRotation`, the spawn of a shot projectile, and the rotation rules
//! (`Projectile.updateRotation` with Paper's single wrap step, the arrows' `lerpRotation`,
//! `ProjectileUtil.rotateTowardsMovement` for hurting projectiles).
//!
//! Every spread draw uses `WorldContext.entity_random` (B7); the caller passes it. PW (W3) and
//! PB (W2) call these.

use plank_items::ItemStack;
use plank_types::Vec3;

use super::motion::{horizontal_distance, is_finite, length_squared, normalize, scale};
use crate::enchant::condition::{EffectContext, requirements_met};
use crate::enchant::effects::EntityEffect;
use crate::enchant::item_enchantments;
use crate::enchant::location::facts_from_world;
use crate::entity::{Entity, EntityBase, EntityKind, EntityRef};
use crate::interaction::place_context::{mth_cos, mth_sin};
use crate::util::java_random::JavaRandom;
use crate::util::mth::atan2;
use crate::world::BlockWorld;

/// The spread of one shot per unit of uncertainty (`0.0172275`).
pub const SPREAD: f64 = 0.017_227_5;

/// `(float) Math.PI / 180`, the factor `shootFromRotation` turns degrees into radians with.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's float constant")]
const DEGREES_TO_RADIANS: f32 = (std::f64::consts::PI / 180.0) as f32;

/// What `shootFromRotation` reads about the shooter (B11).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shooter {
    /// The shooter.
    pub entity: EntityRef,
    /// Its UUID (the projectile's owner).
    pub uuid: u128,
    /// Its eye position.
    pub eyes: Vec3,
    /// Its yaw.
    pub yaw: f32,
    /// Its pitch.
    pub pitch: f32,
    /// Its known movement (a player's last accepted move delta; `getKnownMovement`).
    pub known_movement: Vec3,
    /// On the ground (the known movement's y is added only off the ground).
    pub on_ground: bool,
}

/// `Projectile.getMovementToShoot(x, y, z, power, uncertainty)`: the unit direction plus three
/// `triangle(0, 0.0172275 × uncertainty)` draws (x, y, z), times `power`.
pub fn movement_to_shoot(
    random: &mut JavaRandom,
    direction: Vec3,
    power: f32,
    uncertainty: f32,
) -> Vec3 {
    let unit = normalize(direction);
    let deviation = SPREAD * f64::from(uncertainty);
    let x = unit.x + random.triangle(0.0, deviation);
    let y = unit.y + random.triangle(0.0, deviation);
    let z = unit.z + random.triangle(0.0, deviation);
    scale(Vec3::new(x, y, z), f64::from(power))
}

/// `Projectile.shoot(x, y, z, power, uncertainty)`: the motion from [`movement_to_shoot`],
/// `needs_sync`, yaw `atan2(x, z)` and pitch `atan2(y, lateral length)` in degrees (vanilla's
/// table `atan2`), copied to the old rotation.
pub fn shoot(
    base: &mut EntityBase,
    random: &mut JavaRandom,
    direction: Vec3,
    power: f32,
    uncertainty: f32,
) {
    let movement = movement_to_shoot(random, direction, power, uncertainty);
    base.motion = movement;
    base.needs_sync = true;
    set_yaw(base, degrees(atan2(movement.x, movement.z)));
    set_pitch(
        base,
        degrees(atan2(movement.y, horizontal_distance(movement))),
    );
    base.old_yaw = base.yaw;
    base.old_pitch = base.pitch;
}

/// `Projectile.shootFromRotation(shooter, pitch, yaw, y_offset, power, uncertainty)`: the
/// direction from the rotation with M10's `mth_sin`/`mth_cos` (`−sin(yaw) cos(pitch)`,
/// `−sin(pitch + y_offset)`, `cos(yaw) cos(pitch)` in floats), [`shoot`], then the shooter's
/// known movement added (its y only off the ground; a non-finite movement is zeroed, Paper;
/// `misc.disable-relative-projectile-velocity` false, B6).
#[allow(
    clippy::too_many_arguments,
    reason = "vanilla's shootFromRotation arguments"
)]
pub fn shoot_from_rotation(
    base: &mut EntityBase,
    random: &mut JavaRandom,
    shooter: &Shooter,
    pitch: f32,
    yaw: f32,
    y_offset: f32,
    power: f32,
    uncertainty: f32,
) {
    let sin = |degrees: f32| mth_sin(f64::from(degrees * DEGREES_TO_RADIANS));
    let cos = |degrees: f32| mth_cos(f64::from(degrees * DEGREES_TO_RADIANS));
    let x = -sin(yaw) * cos(pitch);
    let y = -sin(pitch + y_offset);
    let z = cos(yaw) * cos(pitch);
    let direction = Vec3::new(f64::from(x), f64::from(y), f64::from(z));
    shoot(base, random, direction, power, uncertainty);
    let movement = if is_finite(shooter.known_movement) {
        shooter.known_movement
    } else {
        Vec3::ZERO
    };
    let lift = if shooter.on_ground { 0.0 } else { movement.y };
    // 26.4 adds it through `addDeltaMovement` (Paper already zeroed a non-finite movement).
    base.motion =
        super::motion::add_delta_movement(base.motion, Vec3::new(movement.x, lift, movement.z));
}

/// The spawn of a shot projectile (B11): `addFreshEntity`, then the `projectile_spawned`
/// enchantment effects of the `ammunition` (the stack the projectile was made from) and, for
/// arrows, spectral arrows and tridents, of the `weapon` when it is another item (Flame's
/// `ignite`: `igniteForSeconds(100)`, 2000 fire ticks: vanilla's data says seconds). Returns
/// the entity id.
pub fn spawn_projectile(
    world: &mut dyn BlockWorld,
    entity: Entity,
    weapon: Option<&ItemStack>,
    ammunition: Option<&ItemStack>,
) -> i32 {
    let is_arrow = matches!(&entity.kind, EntityKind::Projectile(p) if p.kind.is_arrow());
    let id = crate::entity::add_fresh_entity(world, entity);
    if let Some(ammunition) = ammunition {
        projectile_spawned(world, id, ammunition);
    }
    if is_arrow
        && let Some(weapon) = weapon.filter(|w| !w.is_empty())
        && ammunition.is_none_or(|a| !a.is_same_item(weapon))
    {
        projectile_spawned(world, id, weapon);
    }
    id
}

/// `EnchantmentHelper.onProjectileSpawned(stack)` for record `id`: each enchantment's
/// `projectile_spawned` effects whose requirements hold (the projectile as `this`, its
/// position as the origin). Only `ignite` (and `all_of`) act on a projectile.
fn projectile_spawned(world: &mut dyn BlockWorld, id: i32, stack: &ItemStack) {
    for (enchantment, level) in item_enchantments(stack) {
        for entry in enchantment.entity_effects("projectile_spawned") {
            let met = entry.requirements.is_none() || {
                let Some(facts) = facts_from_world(world.as_dyn(), EntityRef::Stored(id)) else {
                    return;
                };
                let mut random = world.context_ref().entity_random.clone();
                let ctx = EffectContext {
                    this: Some(&facts),
                    origin: Some(facts.pos),
                    world: Some(world.as_dyn()),
                    ..EffectContext::new(level)
                };
                let met = requirements_met(entry.requirements.as_ref(), &ctx, &mut random);
                world.context().entity_random = random;
                met
            };
            if met {
                apply_spawned_effect(world, id, &entry.effect, level);
            }
        }
    }
}

/// One `projectile_spawned` entity effect on record `id`.
fn apply_spawned_effect(world: &mut dyn BlockWorld, id: i32, effect: &EntityEffect, level: i32) {
    match effect {
        EntityEffect::AllOf(effects) => {
            for effect in effects {
                apply_spawned_effect(world, id, effect, level);
            }
        }
        EntityEffect::Ignite(seconds) => {
            let ticks = ignite_ticks(seconds.calculate(level));
            if let Some(entity) = world.context().entities.get_mut(id)
                && entity.base.remaining_fire_ticks < ticks
            {
                entity.base.remaining_fire_ticks = ticks;
            }
        }
        _ => {}
    }
}

/// `Mth.floor(seconds × 20)` (`igniteForSeconds`).
#[allow(clippy::cast_possible_truncation, reason = "Mth.floor of a float")]
fn ignite_ticks(seconds: f32) -> i32 {
    (seconds * 20.0).floor() as i32
}

/// `(float) (atan2 × 180.0F / (float) Math.PI)`: radians to degrees as vanilla's rotations do.
#[allow(clippy::cast_possible_truncation, reason = "vanilla's (float) cast")]
pub fn degrees(radians: f64) -> f32 {
    (radians * 180.0 / f64::from(std::f32::consts::PI)) as f32
}

/// `Entity.setYRot`: a non-finite yaw is discarded.
pub fn set_yaw(base: &mut EntityBase, yaw: f32) {
    if yaw.is_finite() {
        base.yaw = yaw;
    }
}

/// `Entity.setXRot`: a non-finite pitch is discarded, a finite one is taken modulo 360 and
/// clamped to [−90, 90].
pub fn set_pitch(base: &mut EntityBase, pitch: f32) {
    if pitch.is_finite() {
        base.pitch = (pitch % 360.0).clamp(-90.0, 90.0);
    }
}

/// `Projectile.lerpRotation(from, to)` with Paper's single wrap step: `from` moves by the
/// whole turns (`Math.round((to − from) / 360) × 360`) that bring it within half a turn of
/// `to`, then 20 % of the way towards `to`.
#[allow(
    clippy::cast_precision_loss,
    reason = "Java's int × float of the whole turns"
)]
pub fn lerp_rotation(from: f32, to: f32) -> f32 {
    let turns = java_round((to - from) / 360.0);
    let from = from + turns as f32 * 360.0;
    from + 0.2 * (to - from)
}

/// `Math.round(float)`: `floor(x + 0.5)`, saturating, 0 for NaN.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's saturating (int) cast"
)]
fn java_round(value: f32) -> i32 {
    if value.is_nan() {
        0
    } else {
        (value + 0.5).floor() as i32
    }
}

/// `Projectile.updateRotation` (B11; throwables and fireworks): pitch and yaw lerp 20 % from
/// the **old** rotation towards the motion's direction ([`lerp_rotation`]).
pub fn update_rotation(base: &mut EntityBase) {
    let motion = base.motion;
    let pitch = degrees(atan2(motion.y, horizontal_distance(motion)));
    let yaw = degrees(atan2(motion.x, motion.z));
    set_pitch(base, lerp_rotation(base.old_pitch, pitch));
    set_yaw(base, lerp_rotation(base.old_yaw, yaw));
}

/// `ProjectileUtil.rotateTowardsMovement(projectile, speed)` (hurting projectiles, speed 0.2;
/// not patched by Paper): with a non-zero motion, the rotation is set to the motion's
/// (yaw `atan2(z, x) + 90`, pitch `atan2(lateral, y) − 90`), the old rotation is wrapped by
/// whole turns to within half a turn of it, and the rotation lerps `speed` of the way from the
/// old one.
pub fn rotate_towards_movement(base: &mut EntityBase, speed: f32) {
    let motion = base.motion;
    if length_squared(motion) == 0.0 {
        return;
    }
    let lateral = horizontal_distance(motion);
    set_yaw(base, degrees(atan2(motion.z, motion.x)) + 90.0);
    set_pitch(base, degrees(atan2(lateral, motion.y)) - 90.0);
    base.old_pitch = wrap_towards(base.old_pitch, base.pitch);
    base.old_yaw = wrap_towards(base.old_yaw, base.yaw);
    set_pitch(base, base.old_pitch + speed * (base.pitch - base.old_pitch));
    set_yaw(base, base.old_yaw + speed * (base.yaw - base.old_yaw));
}

/// Vanilla's two `while` loops: `old` moves by whole turns until `current − old` is in
/// [−180, 180).
fn wrap_towards(mut old: f32, current: f32) -> f32 {
    if !(current - old).is_finite() {
        return old;
    }
    while current - old < -180.0 {
        old -= 360.0;
    }
    while current - old >= 180.0 {
        old += 360.0;
    }
    old
}
