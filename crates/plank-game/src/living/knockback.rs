//! Knockback (M10 design D26, DM §1.4): `LivingEntity.knockback(power, x, z)` with
//! `knockback_resistance`, the entity-random fallback direction and the on-ground vertical
//! cap; the caller marks the entity hurt (`hurtMarked`) so the tracker syncs the motion.
//!
//! W0 stub: the motion is returned unchanged. LS (W2) fills it.

use plank_types::Vec3;

use crate::util::java_random::JavaRandom;

/// `LivingEntity.knockback(strength, x, z)`: the new motion of an entity with `motion`.
pub fn knockback(
    motion: Vec3,
    on_ground: bool,
    strength: f64,
    x: f64,
    z: f64,
    knockback_resistance: f64,
    random: &mut JavaRandom,
) -> Vec3 {
    let _ = (on_ground, strength, x, z, knockback_resistance, random);
    motion
}
