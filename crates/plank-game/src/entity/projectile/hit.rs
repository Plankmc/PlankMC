//! Projectile hit detection (M10b design B3, B12; PJ §1.3): the entity sweeps over M10's index
//! (`EntityStore::query`, players included, D6). The block half is the collider clip of
//! [`crate::interaction::clip`] ([`clip_collider`]).
//!
//! The candidates are the entries of the index intersecting `search` (vanilla's
//! `bbox.expandTowards(motion).inflate(1)`, [`search_box`]) in the index's query order; each
//! candidate's box is inflated by `margin` (`ProjectileUtil.computeMargin`, [`margin`]:
//! `clamp((tick_count − 2) / 20, 0, 0.3)` of the projectile) and clipped against the segment
//! `from → to`; `predicate` is the kind's `canHitEntity`
//! ([`super::can_hit_entity`]: alive, pickable, not the unleft owner, arrows' pierced ids). The
//! predicate must refuse the projectile itself (vanilla's query excludes it).
//!
//! Players' boxes come from the level's facts ([`BlockWorld::players`]), records' from the
//! store. [`hit_on_move_vector`] is `getHitResultOnMoveVector` (throwables, hurting projectiles,
//! fireworks); [`entities_along`] and [`hit_entities_along`] are the spear's ray (B45).

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::entity_box;
use super::motion::{add, sub};
use crate::entity::EntityRef;
use crate::entity::index::IndexEntry;
use crate::interaction::clip::{ColliderHit, aabb_clip, clip_collider, clip_collider_hit};
use crate::interaction::place_context::Hit;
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

/// What `getHitResultOnMoveVector` found ([`hit_on_move_vector`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MoveHit {
    /// A block, or the world border.
    Block(ColliderHit),
    /// An entity (it wins over the block the segment would reach later).
    Entity(EntityHit),
}

impl MoveHit {
    /// Where the hit is (`HitResult.getLocation`).
    pub const fn location(&self) -> Vec3 {
        match self {
            Self::Block(block) => block.hit.location,
            Self::Entity(entity) => entity.location,
        }
    }
}

/// `ProjectileUtil.computeMargin`: `clamp((tick_count − 2) / 20, 0, 0.3)` in floats.
#[allow(
    clippy::cast_precision_loss,
    reason = "vanilla's (float) of the tick count"
)]
pub fn margin(tick_count: i32) -> f64 {
    let raw = (tick_count - 2) as f32 / 20.0;
    f64::from(0.0_f32.max(0.3_f32.min(raw)))
}

/// The entity search area of a moving projectile: its box stretched by `motion`
/// (`expandTowards`) and inflated by 1.0.
pub fn search_box(bounding_box: &Aabb, motion: Vec3) -> Aabb {
    let [min_x, min_y, min_z, max_x, max_y, max_z] = *bounding_box;
    [
        min_x + motion.x.min(0.0) - 1.0,
        min_y + motion.y.min(0.0) - 1.0,
        min_z + motion.z.min(0.0) - 1.0,
        max_x + motion.x.max(0.0) + 1.0,
        max_y + motion.y.max(0.0) + 1.0,
        max_z + motion.z.max(0.0) + 1.0,
    ]
}

/// `ProjectileUtil.getHitResultOnMoveVector` with `COLLIDER` (B3): the collider clip from
/// `from` along `motion` including the world border; the segment ends at a block hit; then
/// [`single_entity_hit`] over [`search_box`] of `bounding_box` and `motion` with `margin`; an
/// entity hit wins. `None` for a miss.
pub fn hit_on_move_vector(
    world: &dyn BlockWorld,
    from: Vec3,
    motion: Vec3,
    bounding_box: &Aabb,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Option<MoveHit> {
    let mut to = add(from, motion);
    let block = clip_collider_hit(world, from, to, true);
    if let Some(block) = &block {
        to = block.hit.location;
    }
    let search = search_box(bounding_box, motion);
    if let Some(entity) = single_entity_hit(world, from, to, &search, margin, predicate) {
        return Some(MoveHit::Entity(entity));
    }
    block.map(MoveHit::Block)
}

/// `ProjectileUtil.getEntityHitResult` (throwables, hurting projectiles, fireworks; B3): the
/// **strictly nearest** candidate on `from → to` (squared distance from `from` to the entry
/// point; a later candidate at the same distance does not replace an earlier one). A
/// segment that starts inside a candidate's inflated box does not enter it and misses it.
pub fn single_entity_hit(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    search: &Aabb,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Option<EntityHit> {
    let mut nearest = f64::MAX;
    let mut found = None;
    for entity in candidates(world, search, predicate) {
        let Some(bounds) = entity_box(world, entity) else {
            continue;
        };
        if let Some(location) = aabb_clip(&inflate(&bounds, margin), from, to) {
            let distance = from.distance_squared(location);
            if distance < nearest {
                nearest = distance;
                found = Some(EntityHit { entity, location });
            }
        }
    }
    found
}

/// `ProjectileUtil.getManyEntityHitResult` as arrows use it (B3; "include from entity" and
/// "project surface location" off), then `stepMoveAndHit`'s sort: **every** candidate on
/// `from → to`, sorted (stably, ties keep the query order) by the squared distance from `from`
/// to each entity's **position**. A candidate counts when the segment enters its own box
/// (located there), or, with a positive margin, when it enters the inflated box at an
/// outside point from which a second collider clip towards the box centre (stopped by a block
/// or the world border) still enters the real box (located at the outside point).
pub fn many_entity_hits(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    search: &Aabb,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Vec<EntityHit> {
    let mut hits = collect_many(world, from, to, search, margin, predicate, false, false);
    let position = |hit: &EntityHit| entity_position(world, hit.entity);
    hits.sort_by(|a, b| {
        let a = position(a).map_or(f64::MAX, |p| from.distance_squared(p));
        let b = position(b).map_or(f64::MAX, |p| from.distance_squared(p));
        a.total_cmp(&b)
    });
    hits
}

/// Every entity whose box inflated by `margin` the segment `from → to` crosses, in the
/// index's query order (vanilla's spear does not sort), filtered by `predicate` (B12; the
/// spear's ray of B45 with margin 0.125): `getManyEntityHitResult` with "include from entity"
/// and "project surface location" on, over `ofSize(from, margin)` stretched to `to` and
/// inflated by 1.0. An entity whose box contains `from` is hit at `from`; an entity reached
/// through the margin is located on its real box.
pub fn entities_along(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Vec<EntityHit> {
    let half = margin / 2.0;
    let around = [
        from.x - half,
        from.y - half,
        from.z - half,
        from.x + half,
        from.y + half,
        from.z + half,
    ];
    let search = search_box(&around, sub(to, from));
    collect_many(world, from, to, &search, margin, predicate, true, true)
}

/// What [`hit_entities_along`] found.
#[derive(Debug, Clone, PartialEq)]
pub enum AlongHit {
    /// No entity: the block (or border) the ray from the eye stopped at, `None` for a miss.
    Block(Option<Hit>),
    /// The entities on the ray, in query order.
    Entities(Vec<EntityHit>),
}

/// `ProjectileUtil.getHitEntitiesAlong` (the spear's ray, B45): a collider clip including the
/// border from `origin` (the eyes) to `to`; a block nearer to the eyes than `from` ends the
/// ray with that block; otherwise the ray ends at the block and [`entities_along`] from
/// `from` gives the entities, or the block when there are none.
pub fn hit_entities_along(
    world: &dyn BlockWorld,
    origin: Vec3,
    from: Vec3,
    to: Vec3,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> AlongHit {
    let block = clip_collider(world, origin, to, true);
    let mut end = to;
    if let Some(block) = &block {
        end = block.location;
        if origin.distance_squared(end) < origin.distance_squared(from) {
            return AlongHit::Block(Some(*block));
        }
    }
    let hits = entities_along(world, from, end, margin, predicate);
    if hits.is_empty() {
        AlongHit::Block(block)
    } else {
        AlongHit::Entities(hits)
    }
}

/// The candidates of a sweep: the index's entries intersecting `search` that `predicate`
/// accepts, in query order.
fn candidates(
    world: &dyn BlockWorld,
    search: &Aabb,
    predicate: &dyn Fn(EntityRef) -> bool,
) -> Vec<EntityRef> {
    world
        .context_ref()
        .entities
        .query(search, |entry| predicate(entity_ref(entry)))
        .into_iter()
        .map(entity_ref)
        .collect()
}

/// `getManyEntityHitResult` in query order.
#[allow(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "vanilla's getManyEntityHitResult arguments"
)]
fn collect_many(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    search: &Aabb,
    margin: f64,
    predicate: &dyn Fn(EntityRef) -> bool,
    include_from: bool,
    project_surface: bool,
) -> Vec<EntityHit> {
    let mut hits = Vec::new();
    for entity in candidates(world, search, predicate) {
        let Some(bounds) = entity_box(world, entity) else {
            continue;
        };
        if include_from && contains(&bounds, from) {
            hits.push(EntityHit {
                entity,
                location: from,
            });
        } else if let Some(location) = aabb_clip(&bounds, from, to) {
            hits.push(EntityHit { entity, location });
        } else if margin > 0.0
            && let Some(outside) = aabb_clip(&inflate(&bounds, margin), from, to)
        {
            let centre = Vec3::new(
                f64::midpoint(bounds[0], bounds[3]),
                f64::midpoint(bounds[1], bounds[4]),
                f64::midpoint(bounds[2], bounds[5]),
            );
            let towards =
                clip_collider(world, outside, centre, true).map_or(centre, |h| h.location);
            if let Some(surface) = aabb_clip(&bounds, outside, towards) {
                hits.push(EntityHit {
                    entity,
                    location: if project_surface { surface } else { outside },
                });
            }
        }
    }
    hits
}

/// The position of a swept entity (a player's feet from the facts, a record's position).
fn entity_position(world: &dyn BlockWorld, entity: EntityRef) -> Option<Vec3> {
    match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .find(|player| player.entity_id == id)
            .map(|player| player.feet),
        EntityRef::Stored(id) => {
            // M11c2 MP: a child hitbox sorts by its own position.
            let store = &world.context_ref().entities;
            store
                .get(id)
                .map(|e| e.base.pos)
                .or_else(|| store.part(id).map(|part| part.pos))
        }
    }
}

/// An index entry as an entity reference.
const fn entity_ref(entry: IndexEntry) -> EntityRef {
    match entry {
        IndexEntry::Entity(id) => EntityRef::Stored(id),
        IndexEntry::Player(id) => EntityRef::Player(id),
    }
}

/// `AABB.inflate(amount)`.
fn inflate(bounds: &Aabb, amount: f64) -> Aabb {
    [
        bounds[0] - amount,
        bounds[1] - amount,
        bounds[2] - amount,
        bounds[3] + amount,
        bounds[4] + amount,
        bounds[5] + amount,
    ]
}

/// `AABB.contains(point)`: min inclusive, max exclusive.
fn contains(bounds: &Aabb, point: Vec3) -> bool {
    (bounds[0]..bounds[3]).contains(&point.x)
        && (bounds[1]..bounds[4]).contains(&point.y)
        && (bounds[2]..bounds[5]).contains(&point.z)
}
