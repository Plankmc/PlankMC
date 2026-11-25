//! The projectile movement families (M10b design B2; X1 S1): one flight step of each family,
//! as pure functions of the position and motion, replayed exactly against X1 S1's ten
//! trajectory fixtures (`tests/fixtures/26.3/m10b/x1/trajectory.*.txt`).
//!
//! Drags are Java floats widened to double, gravity a double; the in-water flag a drag reads
//! is the one the previous tick's fluid update left. Hit steps (a clip that stops the flight)
//! are B12/B15's, not these helpers'.
//!
//! **Stubs (W1a):** every helper passes the position and motion through unchanged. PC (W1b)
//! fills them.

use plank_types::Vec3;

/// One arrow, spectral arrow or trident flight step (B2): move by the **old** motion, then
/// drag (0.99f in air; in water `water_inertia`: 0.6f for arrows, 0.99f for tridents), then
/// `gravity` (0.05; none when 0) while still flying. Returns the new position and motion.
///
/// Stub (W1a): returns `(pos, motion)` unchanged; PC fills it.
pub fn arrow_step(
    pos: Vec3,
    motion: Vec3,
    in_water: bool,
    water_inertia: f32,
    gravity: f64,
) -> (Vec3, Vec3) {
    let _ = (in_water, water_inertia, gravity);
    (pos, motion)
}

/// One throwable flight step (B2: snowball, egg and pearl gravity 0.03, potions 0.05,
/// experience bottle 0.07): gravity, then drag (0.99f; 0.8f in water), then move by the
/// **new** motion. Returns the new position and motion.
///
/// Stub (W1a): returns `(pos, motion)` unchanged; PC fills it.
pub fn throwable_step(pos: Vec3, motion: Vec3, in_water: bool, gravity: f64) -> (Vec3, Vec3) {
    let _ = (in_water, gravity);
    (pos, motion)
}

/// One hurting-projectile flight step (B2): `motion = (motion + unit(motion) ×
/// acceleration_power) × inertia` (fireballs 0.95f in air, 0.8f in liquid; wind charges 1.0
/// everywhere), then move by the new motion; no gravity. Returns the new position and
/// motion.
///
/// Stub (W1a): returns `(pos, motion)` unchanged; PC fills it.
pub fn hurting_step(
    pos: Vec3,
    motion: Vec3,
    acceleration_power: f64,
    inertia: f32,
) -> (Vec3, Vec3) {
    let _ = (acceleration_power, inertia);
    (pos, motion)
}

/// A firework rocket's motion before its `move(SELF)` (B2, B30): a free rocket multiplies x
/// and z by 1.15 (1.0 after a sideways collision) and adds 0.04 to y; a rocket shot at an
/// angle does not accelerate.
///
/// Stub (W1a): returns `motion` unchanged; PC fills it.
pub fn firework_step(motion: Vec3, shot_at_angle: bool, sideways_collision: bool) -> Vec3 {
    let _ = (shot_at_angle, sideways_collision);
    motion
}
