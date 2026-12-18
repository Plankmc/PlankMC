//! The projectile movement families (M10b design B2; X1 S1): one flight step of each family,
//! as pure functions of the position and motion, replayed exactly against X1 S1's ten
//! trajectory fixtures (`tests/fixtures/26.3/m10b/x1/trajectory.*.txt`).
//!
//! Drags are Java floats widened to double, gravity a double; the in-water flag a drag reads
//! is the one the previous tick's fluid update left (a projectile summoned in water drags 0.99f
//! on its first tick). Hit steps (a clip that stops the flight) are B12/B15's, not these
//! helpers'.
//!
//! The small vector helpers at the end are vanilla's `Vec3` operations with its exact
//! arithmetic (`normalize`'s `1e-5f` cut-off, `horizontalDistance`), shared by the projectile
//! modules.

use plank_types::Vec3;

/// The air drag of arrows, tridents and throwables (`getAirDrag`, `0.99F`).
pub const AIR_DRAG: f32 = 0.99;
/// An arrow's water inertia (`AbstractArrow.getWaterInertia`, `0.6F`).
pub const ARROW_WATER_INERTIA: f32 = 0.6;
/// A trident's water inertia (`ThrownTrident.getWaterInertia`, `0.99F`).
pub const TRIDENT_WATER_INERTIA: f32 = 0.99;
/// A throwable's drag in water (`0.8F`).
pub const THROWABLE_WATER_DRAG: f32 = 0.8;
/// The gravity of arrows, spectral arrows and tridents.
pub const ARROW_GRAVITY: f64 = 0.05;
/// The gravity of snowballs, eggs and ender pearls.
pub const THROWABLE_GRAVITY: f64 = 0.03;
/// The gravity of splash and lingering potions.
pub const POTION_GRAVITY: f64 = 0.05;
/// The gravity of experience bottles.
pub const EXPERIENCE_BOTTLE_GRAVITY: f64 = 0.07;
/// A fireball's inertia in air (`AbstractHurtingProjectile.getInertia`, `0.95F`).
pub const FIREBALL_INERTIA: f32 = 0.95;
/// A fireball's inertia in a liquid (`getLiquidInertia`, `0.8F`).
pub const FIREBALL_LIQUID_INERTIA: f32 = 0.8;
/// A wind charge's inertia, in air and in liquids (`AbstractWindCharge.getInertia`).
pub const WIND_CHARGE_INERTIA: f32 = 1.0;
/// A free firework rocket's lateral acceleration per tick (× 1.0 after a sideways collision).
pub const FIREWORK_LATERAL_ACCELERATION: f64 = 1.15;
/// A free firework rocket's vertical acceleration per tick.
pub const FIREWORK_VERTICAL_ACCELERATION: f64 = 0.04;

/// One arrow, spectral arrow or trident flight step (B2): move by the **old** motion, then
/// drag (0.99f in air; in water `water_inertia`: 0.6f for arrows, 0.99f for tridents), then
/// `gravity` (0.05; none when 0) while still flying. Returns the new position and motion.
///
/// Vanilla applies the water inertia before the move and the air drag after it; both only
/// scale the motion and the move uses the old one, so the result is the same.
pub fn arrow_step(
    pos: Vec3,
    motion: Vec3,
    in_water: bool,
    water_inertia: f32,
    gravity: f64,
) -> (Vec3, Vec3) {
    let pos = add(pos, motion);
    let drag = if in_water { water_inertia } else { AIR_DRAG };
    let motion = scale(motion, f64::from(drag));
    (pos, Vec3::new(motion.x, motion.y - gravity, motion.z))
}

/// One throwable flight step (B2: snowball, egg and pearl gravity 0.03, potions 0.05,
/// experience bottle 0.07): gravity, then drag (0.99f; 0.8f in water), then move by the
/// **new** motion. Returns the new position and motion.
pub fn throwable_step(pos: Vec3, motion: Vec3, in_water: bool, gravity: f64) -> (Vec3, Vec3) {
    let motion = Vec3::new(motion.x, motion.y - gravity, motion.z);
    let drag = if in_water {
        THROWABLE_WATER_DRAG
    } else {
        AIR_DRAG
    };
    let motion = scale(motion, f64::from(drag));
    (add(pos, motion), motion)
}

/// One hurting-projectile flight step (B2): `motion = (motion + unit(motion) ×
/// acceleration_power) × inertia` (fireballs 0.95f in air, 0.8f in liquid; wind charges 1.0
/// everywhere), then move by the new motion; no gravity. Returns the new position and
/// motion.
pub fn hurting_step(
    pos: Vec3,
    motion: Vec3,
    acceleration_power: f64,
    inertia: f32,
) -> (Vec3, Vec3) {
    let motion = hurting_motion(motion, acceleration_power, inertia);
    (add(pos, motion), motion)
}

/// `AbstractHurtingProjectile.applyInertia`'s new motion: `(motion + unit(motion) ×
/// acceleration_power) × inertia` (the move is the caller's: a clip first).
pub fn hurting_motion(motion: Vec3, acceleration_power: f64, inertia: f32) -> Vec3 {
    let accelerated = add(motion, scale(normalize(motion), acceleration_power));
    scale(accelerated, f64::from(inertia))
}

/// A firework rocket's motion before its `move(SELF)` (B2, B30): a free rocket multiplies x
/// and z by 1.15 (1.0 after a sideways collision) and adds 0.04 to y; a rocket shot at an
/// angle does not accelerate.
pub fn firework_step(motion: Vec3, shot_at_angle: bool, sideways_collision: bool) -> Vec3 {
    if shot_at_angle {
        return motion;
    }
    let lateral = if sideways_collision {
        1.0
    } else {
        FIREWORK_LATERAL_ACCELERATION
    };
    Vec3::new(
        motion.x * lateral,
        motion.y + FIREWORK_VERTICAL_ACCELERATION,
        motion.z * lateral,
    )
}

/// `Entity.addDeltaMovement(increment)` as the 26.4 call sites use it: a non-finite
/// increment is refused whole (the motion is unchanged). The 26.3 call sites added the
/// increment plainly, as this still does there.
pub fn add_delta_movement(motion: Vec3, increment: Vec3) -> Vec3 {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 && !is_finite(increment) {
        motion
    } else {
        add(motion, increment)
    }
}

/// `Vec3.add`.
pub fn add(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x + b.x, a.y + b.y, a.z + b.z)
}

/// `Vec3.subtract`.
pub fn sub(a: Vec3, b: Vec3) -> Vec3 {
    Vec3::new(a.x - b.x, a.y - b.y, a.z - b.z)
}

/// `Vec3.scale`.
pub fn scale(v: Vec3, factor: f64) -> Vec3 {
    Vec3::new(v.x * factor, v.y * factor, v.z * factor)
}

/// `Vec3.multiply(x, y, z)`: per axis.
pub fn multiply(v: Vec3, factors: Vec3) -> Vec3 {
    Vec3::new(v.x * factors.x, v.y * factors.y, v.z * factors.z)
}

/// `Vec3.lengthSqr`.
pub fn length_squared(v: Vec3) -> f64 {
    v.x * v.x + v.y * v.y + v.z * v.z
}

/// `Vec3.length`.
pub fn length(v: Vec3) -> f64 {
    length_squared(v).sqrt()
}

/// `Vec3.horizontalDistance`: the lateral length.
pub fn horizontal_distance(v: Vec3) -> f64 {
    (v.x * v.x + v.z * v.z).sqrt()
}

/// `Vec3.normalize`: the unit vector, zero when the length is below `1e-5f`.
pub fn normalize(v: Vec3) -> Vec3 {
    let length = length(v);
    if length < f64::from(1.0e-5_f32) {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

/// The rise mob shots add per block of horizontal distance: 26.4's
/// `Projectile.getTrajectoryCorrectionFactor` (`getGravity() × 4`, a double product);
/// 26.3 hardcodes `distance × 0.2F` at the shoot sites (the float widened to double).
pub fn trajectory_correction_factor(gravity: f64) -> f64 {
    if plank_data::game_data::current() == plank_data::GameVersion::V26_4 {
        gravity * 4.0
    } else {
        f64::from(0.2_f32)
    }
}

/// `Vec3.isFinite`: every component finite.
pub fn is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}
