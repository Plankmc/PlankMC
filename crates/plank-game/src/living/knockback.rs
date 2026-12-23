//! Knockback (M10 design D26, DM §1.4): `LivingEntity.knockback(power, x, z)` with
//! `knockback_resistance`, the entity-random fallback direction and the on-ground vertical
//! cap; the caller marks the entity hurt (`hurtMarked`) so the tracker syncs the motion.

use plank_types::Vec3;

use super::{LivingCtx, LivingEvent, LivingState};
use crate::attribute::definitions::names;
use crate::util::java_random::JavaRandom;

/// The smallest squared direction length vanilla accepts (a float `1e-5` widened).
const MIN_DIRECTION_SQR: f64 = 1.0e-5_f32 as f64;

/// Paper's far-source guard in `dealDefaultKnockback`: a direction component more than 200
/// blocks from the victim is replaced by a small random difference (two draws per replaced
/// component, x first, then z), so a far source does not push in its exact direction. A
/// component of exactly 200 is kept. Paper's draws are `Math.random()` calls: the caller
/// passes the level's stand-in for the JVM's static random
/// ([`WorldContext::jvm_shuffle_random`](crate::world::WorldContext::jvm_shuffle_random)),
/// so the guard never advances a seeded game random.
pub(super) fn guard_far_source(x: f64, z: f64, random: &mut JavaRandom) -> (f64, f64) {
    let mut x = x;
    if x.abs() > 200.0 {
        x = random.next_double() - random.next_double();
    }
    let mut z = z;
    if z.abs() > 200.0 {
        z = random.next_double() - random.next_double();
    }
    (x, z)
}

/// `LivingEntity.knockback(strength, x, z)`: the new motion of an entity with `motion`.
///
/// The strength is scaled by `1 − knockback_resistance`; nothing changes when it is not
/// positive — except on Paper 26.3, whose guard is always entered ("call event even when
/// force is 0"): the motion still halves and a degenerate direction still draws. A
/// direction shorter than `1e-5` squared is replaced by small random ones (two
/// `nextDouble` differences per try, x then z, from the entity random) until it is not. The
/// lateral motion halves and moves away from `(x, z)` by the strength; on the ground the
/// vertical motion becomes `min(0.4, y / 2 + strength)`, in the air it stays.
pub fn knockback(
    motion: Vec3,
    on_ground: bool,
    strength: f64,
    x: f64,
    z: f64,
    knockback_resistance: f64,
    random: &mut JavaRandom,
) -> Vec3 {
    let strength = strength * (1.0 - knockback_resistance);
    let paper = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    if strength <= 0.0 && !paper {
        return motion;
    }
    let (mut x, mut z) = (x, z);
    while x * x + z * z < MIN_DIRECTION_SQR {
        x = (random.next_double() - random.next_double()) * 0.01;
        z = (random.next_double() - random.next_double()) * 0.01;
    }
    let length = (x * x + z * z).sqrt();
    let (dx, dz) = (x / length * strength, z / length * strength);
    Vec3::new(
        motion.x / 2.0 - dx,
        if on_ground {
            (motion.y / 2.0 + strength).min(0.4)
        } else {
            motion.y
        },
        motion.z / 2.0 - dz,
    )
}

/// [`knockback`] applied to the entity behind `ctx` with its `knockback_resistance`, its
/// motion and the level's entity random; raises [`LivingEvent::MotionChanged`] when the motion
/// changed (vanilla's `needsSync`); on Paper 26.3 the event (and the sync) happens even at
/// zero scaled strength. Melee's extra and sweep knockback call it too (D37).
pub fn apply_knockback(
    state: &LivingState,
    ctx: &mut dyn LivingCtx,
    strength: f64,
    x: f64,
    z: f64,
) -> bool {
    let id = ctx.entity_id();
    if crate::entity::mob::kinds::creaking::refuses_knockback(ctx.world(), id) {
        return false;
    }
    let resistance = state.attributes.value(names::KNOCKBACK_RESISTANCE);
    let motion = ctx.motion();
    let on_ground = ctx.on_ground();
    let random = &mut ctx.world().context().entity_random;
    let new = knockback(motion, on_ground, strength, x, z, resistance, random);
    let paper = plank_data::game_data::current() == plank_data::GameVersion::V26_3;
    if new == motion && !paper {
        return false;
    }
    ctx.set_motion(new);
    ctx.events().push(LivingEvent::MotionChanged);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const RESTING: Vec3 = Vec3::new(0.0, -0.0784, 0.0);

    /// D26 (S16): a standing victim struck from the west, the sprint's second knockback, the
    /// resistance scale and the random fallback for a zero direction.
    #[test]
    fn knockback_fallback_direction() {
        let mut random = JavaRandom::new(42);
        // The attacker stands west of the victim: the direction points at it (negative x).
        let hit = knockback(RESTING, true, 0.4, -1.0, 0.0, 0.0, &mut random);
        assert!((hit.x - 0.4).abs() < 1e-12);
        assert!((hit.y - 0.3608).abs() < 1e-12);
        assert!(hit.z.abs() < 1e-12);
        let sprint = knockback(hit, true, 0.5, -1.0, 0.0, 0.0, &mut random);
        assert!((sprint.x - 0.7).abs() < 1e-12);
        assert!((sprint.y - 0.4).abs() < 1e-12);
        // In the air the vertical motion stays.
        let air = knockback(RESTING, false, 0.4, -1.0, 0.0, 0.0, &mut random);
        assert!((air.y - RESTING.y).abs() < 1e-12);
        // Full resistance: nothing, and no draw (vanilla 26.4; Paper still enters).
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let mut before = random.clone();
            assert_eq!(
                knockback(RESTING, true, 0.4, 0.0, 0.0, 1.0, &mut random),
                RESTING
            );
            assert_eq!(random.next_long(), before.next_long());
        });

        // A zero direction draws x then z until the square length reaches 1e-5.
        let mut random = JavaRandom::new(7);
        let mut expected = JavaRandom::new(7);
        let (mut x, mut z) = (0.0_f64, 0.0_f64);
        while x * x + z * z < MIN_DIRECTION_SQR {
            x = (expected.next_double() - expected.next_double()) * 0.01;
            z = (expected.next_double() - expected.next_double()) * 0.01;
        }
        let pushed = knockback(Vec3::ZERO, true, 0.4, 0.0, 0.0, 0.0, &mut random);
        let length = (x * x + z * z).sqrt();
        assert!((pushed.x + x / length * 0.4).abs() < 1e-12);
        assert!((pushed.z + z / length * 0.4).abs() < 1e-12);
        assert_eq!(random.next_long(), expected.next_long());
        // Half resistance halves the push.
        let half = knockback(Vec3::ZERO, false, 0.4, 1.0, 0.0, 0.5, &mut random);
        assert!((half.x + 0.2).abs() < 1e-12);
    }

    /// The far-source guard replaces each component past 200 with two draws (x first, then
    /// z); exactly 200 and nearer components stay and draw nothing.
    #[test]
    fn far_components_are_replaced_in_draw_order() {
        let mut random = JavaRandom::new(11);
        let mut expected = JavaRandom::new(11);
        let ex = expected.next_double() - expected.next_double();
        let ez = expected.next_double() - expected.next_double();
        let (x, z) = guard_far_source(500.0, -500.0, &mut random);
        assert!((x - ex).abs() < 1e-12 && (z - ez).abs() < 1e-12, "{x} {z}");
        assert_eq!(random.next_long(), expected.next_long());

        let mut random = JavaRandom::new(12);
        let mut before = random.clone();
        assert_eq!(
            guard_far_source(200.0, -199.5, &mut random),
            (200.0, -199.5)
        );
        assert_eq!(random.next_long(), before.next_long());

        let mut random = JavaRandom::new(13);
        let mut expected = JavaRandom::new(13);
        let ex = expected.next_double() - expected.next_double();
        let (x, z) = guard_far_source(-201.0, 3.0, &mut random);
        assert!((x - ex).abs() < 1e-12 && (z - 3.0).abs() < 1e-12, "{x} {z}");
        assert_eq!(random.next_long(), expected.next_long());
    }

    /// Paper 26.3: the knockback guard is always entered, so at zero scaled strength the
    /// motion still halves (the vertical cap applies) and a degenerate direction still
    /// draws from the entity random.
    #[test]
    fn paper_zero_strength_knockback_still_halves_and_draws() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
            let motion = Vec3::new(0.4, 0.2, -0.2);
            let mut random = JavaRandom::new(7);
            let mut expected = JavaRandom::new(7);
            let (mut x, mut z) = (0.0_f64, 0.0_f64);
            while x * x + z * z < MIN_DIRECTION_SQR {
                x = (expected.next_double() - expected.next_double()) * 0.01;
                z = (expected.next_double() - expected.next_double()) * 0.01;
            }
            let pushed = knockback(motion, true, 0.4, 0.0, 0.0, 1.0, &mut random);
            assert!((pushed.x - 0.2).abs() < 1e-12, "{pushed:?}");
            assert!((pushed.y - 0.1).abs() < 1e-12, "{pushed:?}");
            assert!((pushed.z + 0.1).abs() < 1e-12, "{pushed:?}");
            assert_eq!(random.next_long(), expected.next_long());
        });
    }
}
