//! Projectile deflections (M10b design B13, B48; PJ §1.2): `ProjectileDeflection`'s `REVERSE`,
//! `AIM_DEFLECT` and `MOMENTUM_DEFLECT`, and `Projectile.deflect`'s owner change and
//! `onDeflection`.
//!
//! **Stubs (W1a):** [`deflect`] and [`deflect_by_attack`] change nothing and report `false`.
//! PC (W1b) fills them; SM (W2) calls [`deflect_by_attack`] from the redirectable attack.

use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// `ProjectileDeflection` (B13).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Deflection {
    /// `NONE`.
    None,
    /// `REVERSE`: motion × `−0.5 × power` per axis (`powers` x, y, z; a trident's
    /// (0.02, 0.2, 0.02), otherwise 0.2 each), yaw + `170 + nextFloat × 20`.
    Reverse {
        /// The per-axis powers.
        powers: Vec3,
    },
    /// `AIM_DEFLECT`: the deflector's look × power (1.0 when attacked).
    Aim,
    /// `MOMENTUM_DEFLECT`: the deflector's normalised speed × power.
    Momentum,
}

/// What a deflection reads about the entity that deflects.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Deflector {
    /// The deflecting entity.
    pub entity: EntityRef,
    /// Its UUID (the new owner).
    pub uuid: u128,
    /// Its look vector (`getLookAngle`).
    pub look: Vec3,
    /// Its motion (`getDeltaMovement`).
    pub motion: Vec3,
}

/// `Projectile.deflect(deflection, by, owner, by_attack)` of projectile `id` (B13): the
/// deflection's motion and rotation, `needs_sync`, then, when deflected by an entity, the new
/// owner and `onDeflection(by_attack)` (hurting projectiles: acceleration back to 0.1 when
/// attacked, halved otherwise; wind charges refuse deflection for their first 5 ticks).
/// Returns whether it was deflected.
///
/// Stub (W1a): `false`, nothing changed; PC fills it.
pub fn deflect(
    world: &mut dyn BlockWorld,
    id: i32,
    deflection: Deflection,
    by: Option<&Deflector>,
    by_attack: bool,
) -> bool {
    let _ = (world, id, deflection, by, by_attack);
    false
}

/// `Projectile.deflect(AIM_DEFLECT, attacker, attacker, true)` of a redirectable projectile
/// attacked by `attacker` (B48): `AIM_DEFLECT` along the attacker's look with power 1.0, the
/// attacker becomes the owner. Returns whether it was deflected.
///
/// Stub (W1a): `false`; PC fills it (SM calls it).
pub fn deflect_by_attack(world: &mut dyn BlockWorld, id: i32, attacker: &Deflector) -> bool {
    let _ = (world, id, attacker);
    false
}
