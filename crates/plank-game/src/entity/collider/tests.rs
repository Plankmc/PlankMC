//! The entity collider seam's focused tests (`m11d_seam_vehicle_collider_*`): the query set,
//! the rider exclusion and an entity resting on a boat's box.

use plank_data::shapes::Aabb;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::nbt::{Decoded, decode};
use crate::entity::physics::movement::{MoverType, move_entity};
use crate::world::memory::MemoryWorld;

fn doubles(v: [f64; 3]) -> Tag {
    Tag::List(v.iter().map(|&c| Tag::Double(c)).collect())
}

fn stored(id: &str, pos: [f64; 3], uuid: i32) -> Compound {
    Compound::new()
        .with("id", id)
        .with("Pos", doubles(pos))
        .with("UUID", Tag::IntArray(vec![uuid, uuid, uuid, uuid]))
}

/// Adds an entity of type `id` at `pos` through the live disk dispatch.
fn spawn(world: &mut MemoryWorld, id: &str, pos: [f64; 3], uuid: i32) -> i32 {
    let compound = stored(id, pos, uuid);
    let Decoded::Record(record) = decode(&compound) else {
        panic!("{id}: a record");
    };
    let mut entity = *record;
    entity.base.id = world.context().entity_ids.next();
    world.context().entities.add(entity)
}

fn around(pos: [f64; 3], r: f64) -> Aabb {
    [
        pos[0] - r,
        pos[1] - r,
        pos[2] - r,
        pos[0] + r,
        pos[1] + r,
        pos[2] + r,
    ]
}

fn ids(entries: &[i32]) -> Vec<i32> {
    entries.to_vec()
}

/// Only boats and live shulkers are entity colliders: a minecart, a chicken or any other
/// mob is not, even inside the query box.
#[test]
fn m11d_seam_vehicle_collider_returns_boats_and_shulkers() {
    let mut world = MemoryWorld::new();
    let boat = spawn(&mut world, "minecraft:oak_boat", [0.5, -60.0, 0.5], 1);
    let shulker = spawn(&mut world, "minecraft:shulker", [1.5, -60.0, 0.5], 2);
    let cart = spawn(&mut world, "minecraft:minecart", [0.5, -60.0, 1.5], 3);
    let chicken = spawn(&mut world, "minecraft:chicken", [0.5, -60.0, -0.5], 4);
    let found = colliding_entities(&world, &around([0.5, -60.0, 0.5], 8.0), None);
    assert_eq!(ids(&found), [boat, shulker], "{found:?}");

    // The shulker's box is a collider box; the minecart and the chicken have none.
    let boxes = collider_boxes(&world, &around([0.5, -60.0, 0.5], 8.0), None);
    assert_eq!(boxes.len(), 2);
    for id in [cart, chicken] {
        let entity = world.context_ref().entities.get(id).unwrap();
        assert!(!boxes.contains(&entity.bounding_box()));
    }
}

/// A mover never collides with itself or a passenger of its vehicle stack: a stored rider
/// with its vehicle, and a player with the vehicle it rides.
#[test]
fn m11d_seam_vehicle_collider_skips_riders() {
    let mut world = MemoryWorld::new();
    let ridden = spawn(&mut world, "minecraft:oak_boat", [0.5, -60.0, 0.5], 1);
    let other = spawn(&mut world, "minecraft:oak_boat", [5.5, -60.0, 0.5], 2);
    let chicken = spawn(&mut world, "minecraft:chicken", [0.5, -59.0, 0.5], 3);
    {
        let store = &mut world.context().entities;
        if let Some(rider) = store.get_mut(chicken) {
            rider.base.vehicle = Some(ridden);
        }
        if let Some(boat) = store.get_mut(ridden) {
            boat.base.passenger_ids.push(chicken);
        }
    }
    let box_of_all = around([0.5, -60.0, 0.5], 16.0);
    // The rider moving: its boat is excluded.
    let found = colliding_entities(
        &world,
        &box_of_all,
        Some(crate::entity::EntityRef::Stored(chicken)),
    );
    assert_eq!(ids(&found), [other], "{found:?}");
    // The boat moving: itself excluded (the chicken is not a collider).
    let found = colliding_entities(
        &world,
        &box_of_all,
        Some(crate::entity::EntityRef::Stored(ridden)),
    );
    assert_eq!(ids(&found), [other], "{found:?}");
    // A player rider, by id: its vehicle is excluded through the passenger subtree.
    let found = colliding_entities(
        &world,
        &box_of_all,
        Some(crate::entity::EntityRef::Player(chicken)),
    );
    assert_eq!(ids(&found), [other], "{found:?}");
    // No mover: every collider.
    let found = colliding_entities(&world, &box_of_all, None);
    assert_eq!(ids(&found), [ridden, other], "{found:?}");
}

/// A falling entity rests on a boat's bounding box: its movement stops at the boat's top.
#[test]
fn m11d_seam_vehicle_entity_rests_on_a_boat() {
    let mut world = MemoryWorld::new();
    spawn(&mut world, "minecraft:oak_boat", [0.5, -60.0, 0.5], 1);
    let orb = spawn(&mut world, "minecraft:experience_orb", [0.5, -59.2, 0.5], 2);
    move_entity(
        &mut world,
        orb,
        MoverType::SelfMove,
        Vec3::new(0.0, -0.5, 0.0),
    );
    let base = &world.context_ref().entities.get(orb).unwrap().base;
    // The boat's box is 0.5625 high: its top is -59.4375.
    assert!((base.pos.y - (-59.4375)).abs() < 1.0e-9, "{}", base.pos.y);
    assert!(base.vertical_collision);

    // Without the boat the same move falls the whole way.
    let free = spawn(&mut world, "minecraft:experience_orb", [8.5, -59.2, 0.5], 3);
    move_entity(
        &mut world,
        free,
        MoverType::SelfMove,
        Vec3::new(0.0, -0.5, 0.0),
    );
    let base = &world.context_ref().entities.get(free).unwrap().base;
    assert!((base.pos.y - (-59.7)).abs() < 1.0e-9, "{}", base.pos.y);
}

/// A vehicle mover (`AbstractBoat.canVehicleCollide`) also collides with what is pushable: a
/// minecart is stopped by another minecart and by a mob, a chicken is not stopped by a cart.
#[test]
fn a_vehicle_mover_collides_with_pushable_entities() {
    let mut world = MemoryWorld::new();
    let mover = spawn(&mut world, "minecraft:minecart", [0.5, -60.0, 0.5], 1);
    let cart = spawn(&mut world, "minecraft:minecart", [0.5, -60.0, 1.5], 2);
    let chicken = spawn(&mut world, "minecraft:chicken", [0.5, -60.0, -0.5], 3);
    let area = around([0.5, -60.0, 0.5], 8.0);
    let mut found = colliding_entities(&world, &area, Some(EntityRef::Stored(mover)));
    found.sort_unstable();
    let mut want = [cart, chicken];
    want.sort_unstable();
    assert_eq!(found, want, "{found:?}");
    let found = colliding_entities(&world, &area, Some(EntityRef::Stored(chicken)));
    assert!(found.is_empty(), "{found:?}");
}

/// A happy ghast of age `age` with `still` ticks of standing still left.
fn spawn_ghast(world: &mut MemoryWorld, pos: [f64; 3], uuid: i32, still: i32, age: i32) -> i32 {
    let compound = stored("minecraft:happy_ghast", pos, uuid)
        .with("still_timeout", still)
        .with("Age", age);
    let Decoded::Record(record) = decode(&compound) else {
        panic!("a happy ghast record");
    };
    let mut entity = *record;
    entity.base.id = world.context().entity_ids.next();
    world.context().entities.add(entity)
}

/// `HappyGhast.canBeCollidedWith`: an adult that stays still, not a moving one or a baby.
#[test]
fn a_still_adult_happy_ghast_is_a_collider() {
    let mut world = MemoryWorld::new();
    let still = spawn_ghast(&mut world, [0.5, -60.0, 0.5], 1, 10, 0);
    spawn_ghast(&mut world, [6.5, -60.0, 0.5], 2, 0, 0);
    spawn_ghast(&mut world, [-6.5, -60.0, 0.5], 3, 10, -24_000);
    let found = colliding_entities(&world, &around([0.5, -60.0, 0.5], 16.0), None);
    assert_eq!(ids(&found), [still], "{found:?}");
}

/// A creature and an item falling onto a still happy ghast rest on its top, 4 blocks up.
#[test]
fn creatures_and_items_rest_on_a_still_happy_ghast() {
    let mut world = MemoryWorld::new();
    spawn_ghast(&mut world, [0.5, -60.0, 0.5], 1, 10, 0);
    for (id, uuid) in [("minecraft:chicken", 2), ("minecraft:item", 3)] {
        let falling = spawn_falling(&mut world, id, [0.5, -55.8, 0.5], uuid);
        move_entity(
            &mut world,
            falling,
            MoverType::SelfMove,
            Vec3::new(0.0, -0.5, 0.0),
        );
        let y = world
            .context_ref()
            .entities
            .get(falling)
            .unwrap()
            .base
            .pos
            .y;
        assert!((y - (-56.0)).abs() < 1.0e-9, "{id}: {y}");
    }
}

/// [`spawn`], with the stack an item entity needs.
fn spawn_falling(world: &mut MemoryWorld, id: &str, pos: [f64; 3], uuid: i32) -> i32 {
    let stack = Compound::new()
        .with("id", "minecraft:stone")
        .with("count", 1);
    let compound = stored(id, pos, uuid).with("Item", stack);
    let Decoded::Record(record) = decode(&compound) else {
        panic!("{id}: a record");
    };
    let mut entity = *record;
    entity.base.id = world.context().entity_ids.next();
    world.context().entities.add(entity)
}
