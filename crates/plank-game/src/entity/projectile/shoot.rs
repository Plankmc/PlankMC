//! Shoot math and rotation (M10b design B11; PJ §1.2): `Projectile.getMovementToShoot`,
//! `shoot`, `shootFromRotation` and the spawn of a shot projectile.
//!
//! Every spread draw uses `WorldContext.entity_random` (B7); the caller passes it.
//!
//! **Stubs (W1a):** [`movement_to_shoot`] returns the direction times the power without spread,
//! [`shoot`] and [`shoot_from_rotation`] set nothing, [`spawn_projectile`] only adds the entity.
//! PC (W1b) fills them; PW (W3) and PB (W2) call them.

use plank_items::ItemStack;
use plank_types::Vec3;

use crate::entity::{Entity, EntityBase, EntityRef};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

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
///
/// Stub (W1a): `unit(direction) × power`, no draw; PC fills it.
pub fn movement_to_shoot(
    random: &mut JavaRandom,
    direction: Vec3,
    power: f32,
    uncertainty: f32,
) -> Vec3 {
    let _ = (random, uncertainty);
    let length = direction.distance_squared(Vec3::ZERO).sqrt();
    if length < 1.0e-7 {
        return Vec3::ZERO;
    }
    let scale = f64::from(power) / length;
    Vec3::new(
        direction.x * scale,
        direction.y * scale,
        direction.z * scale,
    )
}

/// `Projectile.shoot(x, y, z, power, uncertainty)`: the motion from [`movement_to_shoot`],
/// `needs_sync`, yaw `atan2(x, z)` and pitch `atan2(y, lateral length)` in degrees, copied to
/// the old rotation.
///
/// Stub (W1a): nothing set; PC fills it.
pub fn shoot(
    base: &mut EntityBase,
    random: &mut JavaRandom,
    direction: Vec3,
    power: f32,
    uncertainty: f32,
) {
    let _ = (base, random, direction, power, uncertainty);
}

/// `Projectile.shootFromRotation(shooter, pitch, yaw, y_offset, power, uncertainty)`: the
/// direction from the rotation with M10's `mth_sin`/`mth_cos`, [`shoot`], then the shooter's
/// known movement added (its y only off the ground; a non-finite movement is zeroed, Paper).
///
/// Stub (W1a): nothing set; PC fills it.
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
    let _ = (
        base,
        random,
        shooter,
        pitch,
        yaw,
        y_offset,
        power,
        uncertainty,
    );
}

/// The spawn of a shot projectile (B11): `addFreshEntity`, then the `projectile_spawned`
/// enchantment effects of the ammunition and of the weapon (Flame: 100 fire ticks). Returns
/// the entity id.
///
/// Stub (W1a): only [`crate::entity::add_fresh_entity`]; PC fills the effects.
pub fn spawn_projectile(
    world: &mut dyn BlockWorld,
    entity: Entity,
    weapon: Option<&ItemStack>,
    ammunition: Option<&ItemStack>,
) -> i32 {
    let _ = (weapon, ammunition);
    crate::entity::add_fresh_entity(world, entity)
}
