//! Projectile deflections (M10b design B13, B48; PJ §1.2): `ProjectileDeflection`'s `REVERSE`,
//! `AIM_DEFLECT` and `MOMENTUM_DEFLECT`, and `Projectile.deflect`'s owner change and
//! `onDeflection`. SM (W2) calls [`deflect_by_attack`] from the redirectable attack; the
//! arrows' and tridents' bounces (PA) and the world-border bounce call [`deflect`].
//!
//! The REVERSE yaw offset draws from `WorldContext.entity_random` (B7).

use plank_types::Vec3;

use super::ProjectileKind;
use super::motion::{multiply, normalize, scale};
use crate::entity::{EntityKind, EntityRef};
use crate::world::BlockWorld;

/// The REVERSE power of arrows' bounces and the world border (`0.2` on every axis).
pub const REVERSE_POWER: f64 = 0.2;
/// The per-axis REVERSE powers of a trident deflected by a victim (X1 S14).
pub const TRIDENT_REVERSE_POWERS: Vec3 = Vec3::new(0.02, 0.2, 0.02);
/// A wind charge refuses deflection for this many ticks after it appears (`noDeflectTicks`).
pub const WIND_CHARGE_NO_DEFLECT_TICKS: i32 = 5;
/// The acceleration a hurting projectile gets back when deflected by an attack.
const ATTACK_ACCELERATION: f64 = 0.1;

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

impl Deflection {
    /// `REVERSE` with the same power on every axis.
    pub const fn reverse(power: f64) -> Self {
        Self::Reverse {
            powers: Vec3::new(power, power, power),
        }
    }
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
    /// Its motion (`getDeltaMovement`; `getKnownSpeed` for a player).
    pub motion: Vec3,
}

/// `Projectile.deflect(deflection, by, owner, by_attack, power 1.0)` of projectile `id`
/// (B13): the deflection's motion and rotation (`REVERSE` with its own powers; `AIM_DEFLECT`
/// and `MOMENTUM_DEFLECT` change nothing without a deflector), `needs_sync`, then the owner:
/// a deflection **by an attack** gives the projectile to `by` (none without a deflector:
/// vanilla passes the attacker's, or the hitting projectile's owner's, reference), any
/// other keeps the owner (vanilla passes the projectile's own reference); then
/// `onDeflection(by_attack)` (hurting projectiles: acceleration back to 0.1 when attacked,
/// halved otherwise). A wind charge refuses every deflection during its first 5 ticks
/// (`noDeflectTicks`, counted by its tick count: a loaded charge starts again). Returns
/// whether it was deflected (`false` also when `id` is not a projectile).
pub fn deflect(
    world: &mut dyn BlockWorld,
    id: i32,
    deflection: Deflection,
    by: Option<&Deflector>,
    by_attack: bool,
) -> bool {
    let refused = match world.context_ref().entities.get(id) {
        Some(entity) => match &entity.kind {
            EntityKind::Projectile(projectile) => {
                // Only `WindCharge` overrides `deflect` with its no-deflect ticks; a breeze
                // wind charge is an `AbstractWindCharge` and can be deflected at once (M11c2).
                matches!(projectile.kind, ProjectileKind::WindCharge(ref charge) if !charge.breeze)
                    && entity.base.tick_count < WIND_CHARGE_NO_DEFLECT_TICKS
            }
            _ => true,
        },
        None => true,
    };
    if refused {
        return false;
    }
    let reverse_offset = match deflection {
        Deflection::Reverse { .. } => {
            Some(170.0 + world.context().entity_random.next_float() * 20.0)
        }
        _ => None,
    };
    let Some(entity) = world.context().entities.get_mut(id) else {
        return false;
    };
    let EntityKind::Projectile(projectile) = &mut entity.kind else {
        return false;
    };
    let base = &mut entity.base;
    match deflection {
        Deflection::None => {}
        Deflection::Reverse { powers } => {
            base.motion = multiply(base.motion, scale(powers, -0.5));
            let offset = reverse_offset.unwrap_or(180.0);
            base.yaw += offset;
            base.old_yaw += offset;
            base.needs_sync = true;
        }
        Deflection::Aim => {
            if let Some(by) = by {
                base.motion = by.look;
                base.needs_sync = true;
            }
        }
        Deflection::Momentum => {
            if let Some(by) = by {
                base.motion = normalize(by.motion);
                base.needs_sync = true;
            }
        }
    }
    if by_attack {
        projectile.common.owner = by.map(|by| by.uuid);
    }
    match &mut projectile.kind {
        ProjectileKind::SmallFireball(fireball) | ProjectileKind::LargeFireball(fireball) => {
            on_deflection(&mut fireball.acceleration_power, by_attack);
        }
        ProjectileKind::WindCharge(charge) => {
            on_deflection(&mut charge.acceleration_power, by_attack);
        }
        _ => {}
    }
    true
}

/// `AbstractHurtingProjectile.onDeflection`.
fn on_deflection(acceleration_power: &mut f64, by_attack: bool) {
    if by_attack {
        *acceleration_power = ATTACK_ACCELERATION;
    } else {
        *acceleration_power *= 0.5;
    }
}

/// `Projectile.deflect(AIM_DEFLECT, attacker, attacker, true)` of a redirectable projectile
/// attacked by `attacker` (B48): `AIM_DEFLECT` along the attacker's look with power 1.0, the
/// attacker becomes the owner, the acceleration back to 0.1. Returns whether it was deflected
/// (a wind charge younger than 5 ticks is not).
pub fn deflect_by_attack(world: &mut dyn BlockWorld, id: i32, attacker: &Deflector) -> bool {
    deflect(world, id, Deflection::Aim, Some(attacker), true)
}
