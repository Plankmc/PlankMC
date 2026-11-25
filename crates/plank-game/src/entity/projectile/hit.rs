//! Projectile hit detection (M10b design B3, B12; PJ §1.3): the entity sweeps over M10's index
//! (`EntityStore::query`, players included, D6). The block half is the collider clip of
//! `crate::interaction::clip` (PC adds the collider mode there).
//!
//! The candidates are the entries of the index intersecting `search` (vanilla's
//! `bbox.expandTowards(motion).inflate(1)`) in the index's query order; each candidate's box is
//! inflated by `margin` (`ProjectileUtil.computeMargin`: `clamp((tick_count − 2) / 20, 0, 0.3)`
//! of the projectile) and clipped against the segment `from → to`; `predicate` is the kind's
//! `canHitEntity` (alive, pickable, not the unleft owner, arrows' pierced ids).
//!
//! **Stubs (W1a):** every sweep finds nothing. PC (W1b) fills them; [`entities_along`] is also
//! the spear's ray (B45, SM).

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use crate::entity::EntityRef;
use crate::world::BlockWorld;

/// An entity a sweep hit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntityHit {
    /// The entity.
    pub entity: EntityRef,
    /// Where the segment entered the entity's (inflated) box; the segment's start when it
    /// starts inside.
    pub location: Vec3,
}

/// `ProjectileUtil.getEntityHitResult` (throwables, hurting projectiles, fireworks; B3): the
/// **strictly nearest** candidate on `from → to` (squared distance from `from` to the entry
/// point; a later candidate at the same distance does not replace an earlier one).
///
/// Stub (W1a): `None`; PC fills it.
pub fn single_entity_hit(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    search: &Aabb,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Option<EntityHit> {
    let _ = (world, from, to, search, margin, predicate);
    None
}

/// `ProjectileUtil.getManyEntityHitResult` (arrows, B3): **every** candidate on `from → to`,
/// sorted (stably) by the distance from `from` to each entity's **position**, with the
/// "outside point then second block clip" rule for hits only the inflated box sees.
///
/// Stub (W1a): empty; PC fills it.
pub fn many_entity_hits(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    search: &Aabb,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Vec<EntityHit> {
    let _ = (world, from, to, search, margin, predicate);
    Vec::new()
}

/// Every entity whose box inflated by `margin` the segment `from → to` crosses, in the
/// order [`many_entity_hits`] uses, filtered by `predicate` (B12; the spear's ray of B45 with
/// margin 0.125).
///
/// Stub (W1a): empty; PC fills it.
pub fn entities_along(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Vec<EntityHit> {
    let _ = (world, from, to, margin, predicate);
    Vec::new()
}
