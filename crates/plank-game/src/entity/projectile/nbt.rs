//! The projectile codecs (M10b design B14; PJ §1.5–§1.9): vanilla's keys in vanilla's order
//! per kind after the common keys (`crate::entity::nbt` writes those and routes the 13
//! projectile types here): `Owner` (int-array UUID), `LeftOwner` (only when true),
//! `HasBeenShot`, `can_break`; arrows `life`, `shake`, `inGround`, `inBlockState`, `pickup`,
//! `damage`, `crit`, `PierceLevel`, `SoundEvent`, `item`, `weapon`; spectral `Duration`;
//! trident `DealtDamage`; item projectiles `Item`; hurting `acceleration_power`; large
//! fireballs `ExplosionPower`; fireworks `Life`, `LifeTime`, `FireworksItem`, `ShotAtAngle`
//! (Paper's `SpawningEntity` kept). Unknown keys (`Paper.Origin`, `Paper.SpawnReason`, ...)
//! are kept.
//!
//! **Stubs (W1a): an opaque round trip.** [`decode`] reads the common keys and keeps every
//! other key as an unknown key of the record (the kind's fields stay at their defaults);
//! [`encode`] writes nothing, so the unknown keys write the stored kind keys back. PC (W1b)
//! writes the real codecs (and `nbt_round_trip_every_kind`).

use plank_nbt::Compound;

use super::{PROJECTILE_TYPES, Projectile};
use crate::entity::{Entity, EntityKind};

/// Whether `name` (a `minecraft:entity_type` key) is one of the 13 projectile types.
pub fn is_projectile_type(name: &str) -> bool {
    PROJECTILE_TYPES.contains(&name)
}

/// Decodes a stored projectile of type `name` (`type_id`, one of [`PROJECTILE_TYPES`]) into a
/// record (its id is assigned by the caller); `None` when it cannot be read (no valid `Pos`).
///
/// Stub (W1a): the common keys, every other key kept as unknown, the kind's defaults.
pub fn decode(stored: &Compound, name: &str, type_id: i32) -> Option<Box<Entity>> {
    let projectile = Projectile::for_type(name)?;
    let base = crate::entity::nbt::decode_common(stored, type_id, &[])?;
    Some(Box::new(Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    }))
}

/// Writes the projectile's own keys into `out` (after the common keys, before `Passengers`
/// and the unknown keys).
///
/// Stub (W1a): writes nothing (the stored keys come back as unknown keys).
pub fn encode(out: &mut Compound, projectile: &Projectile) {
    let _ = (out, projectile);
}
