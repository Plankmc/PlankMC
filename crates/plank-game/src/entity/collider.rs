//! Entity colliders (M11d SK-V, design 3.5): the entities a moving entity can collide with,
//! found through the spatial index.
//!
//! `Entity.canBeCollidedWith(other)` is false by default; it is true for a boat
//! (`AbstractBoat`), for a live shulker and for a live adult happy ghast that stays still.
//! Minecarts do not override it (MC confirms).
//!
//! `EntityGetter.getEntityCollisions(source, area)`: the area is inflated by 1e-7 and an
//! entity is kept when `source.canCollideWith(entity)` holds, i.e. when it can be collided
//! with and is not a passenger of the same vehicle (`Entity::isPassengerOfSameVehicle`:
//! `getRootVehicle()` equality). A mover that is a player has no stored root vehicle, so a
//! collider is excluded when its passenger subtree holds the player.
//!
//! A vehicle mover (a boat or a minecart) is the exception: `AbstractBoat.canVehicleCollide`
//! lets it collide with every entity that `canBeCollidedWith` it *or* `isPushable` (other
//! minecarts and boats, mobs), so a cart is stopped by the cart ahead of it.
//!
//! The cost guard is the index's per-chunk kind counts ([`crate::entity::index`]): a chunk
//! with no boat, shulker or happy ghast is skipped before any record is read (a vehicle mover reads every
//! non-player kind).

use plank_data::shapes::Aabb;

use super::{EntityKind, EntityRef};
use crate::entity::mob::kinds::happy_ghast::is_on_still_timeout;
use crate::entity::vehicle::VehicleKind;
use crate::world::BlockWorld;

/// The entities whose box `aabb` may touch and that the entity `mover` can collide with, in
/// the index's query order: boats, live shulkers and still happy ghasts, never the mover or a passenger of its
/// vehicle stack.
pub fn colliding_entities(
    world: &dyn BlockWorld,
    aabb: &Aabb,
    mover: Option<EntityRef>,
) -> Vec<i32> {
    let area = [
        aabb[0] - 1.0e-7,
        aabb[1] - 1.0e-7,
        aabb[2] - 1.0e-7,
        aabb[3] + 1.0e-7,
        aabb[4] + 1.0e-7,
        aabb[5] + 1.0e-7,
    ];
    let mut out = Vec::new();
    let vehicle_mover = mover.is_some_and(|mover| match mover {
        EntityRef::Stored(id) => world
            .collider_entities()
            .get(id)
            .is_some_and(|e| matches!(e.kind, EntityKind::Vehicle(_))),
        EntityRef::Player(_) => false,
    });
    world.collider_entities().query_each_of(
        &area,
        |type_id, is_player| !is_player && (vehicle_mover || collidable_type(type_id)),
        |entry, entity| {
            let Some(entity) = entity else {
                return;
            };
            let pushable = vehicle_mover && crate::entity::vehicle::minecart::is_pushable(entity);
            if !(collidable(entity) || pushable) {
                return;
            }
            if mover.is_some_and(|mover| same_vehicle(world, mover, entry.id())) {
                return;
            }
            out.push(entry.id());
        },
    );
    out
}

/// Whether the type with registry id `type_id` may ever be a collider (the chunk skip):
/// boats, shulkers and happy ghasts.
fn collidable_type(type_id: i32) -> bool {
    u16::try_from(type_id)
        .ok()
        .and_then(plank_data::entities::entity_type)
        .is_some_and(|t| {
            matches!(t.name, "minecraft:shulker" | "minecraft:happy_ghast")
                || t.class.starts_with("vehicle.boat.")
        })
}

/// Whether the record reports `canBeCollidedWith`: a boat, a live shulker, or a live adult
/// happy ghast on its still timeout.
pub(crate) fn collidable(entity: &super::Entity) -> bool {
    if !entity.base.is_alive() {
        return false;
    }
    match &entity.kind {
        EntityKind::Vehicle(vehicle) => matches!(vehicle.kind, VehicleKind::Boat { .. }),
        EntityKind::Mob(mob) => {
            matches!(
                mob.species,
                crate::entity::mob::species::Species::Shulker(_)
            ) || (is_on_still_timeout(mob) && !mob.is_baby() && mob.living.health > 0.0)
        }
        _ => false,
    }
}

/// `Entity.isPassengerOfSameVehicle(other)`: the same root vehicle. A stored mover compares
/// the roots of the vehicle chain; a player mover is excluded from every collider whose
/// passenger subtree holds it (its vehicle), since the port's link is not readable here.
fn same_vehicle(world: &dyn BlockWorld, mover: EntityRef, other: i32) -> bool {
    if mover.id() == other {
        return true;
    }
    let store = world.collider_entities();
    match mover {
        EntityRef::Stored(id) => root_of(store, id) == root_of(store, other),
        EntityRef::Player(id) => carries(store, other, id),
    }
}

/// The root of the stored entity `id`'s vehicle chain (bounded, in case a stored link
/// loops).
fn root_of(store: &crate::entity::store::EntityStore, id: i32) -> i32 {
    let mut root = id;
    for _ in 0..64 {
        match store.get(root).and_then(|e| e.base.vehicle) {
            Some(vehicle) => root = vehicle,
            None => break,
        }
    }
    root
}

/// Whether the stored entity `root` is `id` or carries it in its passenger subtree.
fn carries(store: &crate::entity::store::EntityStore, root: i32, id: i32) -> bool {
    if root == id {
        return true;
    }
    let mut stack = vec![root];
    for _ in 0..64 {
        let Some(current) = stack.pop() else {
            return false;
        };
        let Some(entity) = store.get(current) else {
            continue;
        };
        for passenger in &entity.base.passenger_ids {
            if *passenger == id {
                return true;
            }
            stack.push(*passenger);
        }
    }
    false
}

/// The collider boxes `aabb` may touch, in index order: the entity colliders above as their
/// bounding boxes.
pub fn collider_boxes(world: &dyn BlockWorld, aabb: &Aabb, mover: Option<EntityRef>) -> Vec<Aabb> {
    let store = world.collider_entities();
    colliding_entities(world, aabb, mover)
        .into_iter()
        .filter_map(|id| store.get(id).map(super::Entity::bounding_box))
        .collect()
}

#[cfg(test)]
mod tests;
