//! BJ's mount seam tests: linking, dismounting, the passenger tick and positioning, removal,
//! the recursive codec, the chicken jockey rolls with their atomic add, and the camel husk's
//! retained draw.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_types::{BlockPos, ChunkPos, Vec3};

use super::{carries, dismount, mount, passengers, vehicle};
use crate::entity::index::Visibility;
use crate::entity::mob::spawn::{self, SpawnGroupData, ZombieGroup};
use crate::entity::mob::species::Species;
use crate::entity::nbt::{self, Decoded};
use crate::entity::{Entity, EntityKind, RemovalReason};
use crate::hooks::{Decision, EntitySpawn, GameHooks, Scope, SpawnReason};
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    world
        .context()
        .entities
        .set_chunk_level(ChunkPos::new(0, 0), Visibility::Ticking);
    world
}

fn entity(world: &MemoryWorld, id: i32) -> &Entity {
    world.context_ref().entities.get(id).unwrap()
}

fn jockey_flag(world: &MemoryWorld, id: i32) -> bool {
    matches!(&entity(world, id).kind, EntityKind::Mob(mob)
        if matches!(&mob.species, Species::Chicken(c) if c.jockey))
}

#[test]
fn mount_links_both_sides_and_refuses_self_loops_and_a_second_rider() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", AT);
    let other = world.add_mob("minecraft:zombie", AT);
    assert!(!mount(&mut world, zombie, zombie));
    assert!(mount(&mut world, zombie, chicken));
    assert_eq!(vehicle(entity(&world, zombie)), Some(chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[zombie]);
    assert!(carries(&world, chicken, zombie));
    assert!(
        !mount(&mut world, zombie, chicken),
        "the same vehicle again"
    );
    assert!(!mount(&mut world, chicken, zombie), "a loop");
    assert!(!mount(&mut world, other, chicken), "one passenger only");
    assert!(!mount(&mut world, zombie, 9999));
}

#[test]
fn dismount_puts_the_rider_on_top_of_its_vehicle() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(9.0, 64.0, 9.0));
    assert!(mount(&mut world, zombie, chicken));
    assert!(dismount(&mut world, zombie));
    assert_eq!(vehicle(entity(&world, zombie)), None);
    assert!(passengers(entity(&world, chicken)).is_empty());
    let top = AT.y + f64::from(0.7_f32);
    assert_eq!(entity(&world, zombie).base.pos, Vec3::new(AT.x, top, AT.z));
    assert!(!dismount(&mut world, zombie));
}

#[test]
fn the_vehicle_ticks_its_rider_once_and_positions_it() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 2.5));
    assert!(mount(&mut world, zombie, chicken));
    world.step(1);
    let ridden = entity(&world, chicken).base.clone();
    let rider = entity(&world, zombie).base.clone();
    assert_eq!(rider.tick_count, 1, "ticked once, by its vehicle");
    let radians = -ridden.yaw * (std::f32::consts::PI / 180.0);
    let cos = f64::from(crate::interaction::place_context::mth_cos(f64::from(
        radians,
    )));
    let sin = f64::from(crate::interaction::place_context::mth_sin(f64::from(
        radians,
    )));
    let (ax, az) = (f64::from(-0.1_f32) * sin, f64::from(-0.1_f32) * cos);
    let expected = Vec3::new(
        ridden.pos.x + ax,
        ridden.pos.y + f64::from(0.7_f32) - f64::from(0.7_f32),
        ridden.pos.z + az,
    );
    assert_eq!(rider.pos, expected);
}

#[test]
fn a_destroyed_vehicle_drops_its_rider() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", Vec3::new(9.0, 65.0, 9.0));
    assert!(mount(&mut world, zombie, chicken));
    crate::entity::mob::remove_mob(&mut world, chicken, RemovalReason::Killed);
    assert_eq!(vehicle(entity(&world, zombie)), None);
    assert_eq!(entity(&world, zombie).base.pos, Vec3::new(9.0, 65.0, 9.0));
}

#[test]
fn a_destroyed_rider_leaves_its_vehicle() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount(&mut world, zombie, chicken));
    crate::entity::mob::remove_mob(&mut world, zombie, RemovalReason::Discarded);
    assert!(passengers(entity(&world, chicken)).is_empty());
}

#[test]
fn the_vehicle_saves_its_rider_and_loads_it_back() {
    let mut world = world();
    let chicken = world.add_mob("minecraft:chicken", AT);
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount(&mut world, zombie, chicken));
    let store = &world.context_ref().entities;
    let lookup = |id: i32| store.get(id);
    assert!(nbt::encode_root(entity(&world, zombie), &lookup).is_none());
    let saved = nbt::encode_root(entity(&world, chicken), &lookup).unwrap();
    let riders = saved.list("Passengers").unwrap();
    assert_eq!(riders.len(), 1);
    assert_eq!(
        riders[0].as_compound().unwrap().string("id"),
        Some("minecraft:zombie")
    );
    let Decoded::Record(mut loaded) = nbt::decode(&saved) else {
        panic!("a chicken decodes");
    };
    let mut e = crate::util::java_random::JavaRandom::new(5);
    let records = nbt::take_passenger_records(&mut loaded, &mut e);
    assert_eq!(records.len(), 1);
    assert!(loaded.base.passengers.is_empty());
    assert_eq!(
        crate::entity::types::type_name(records[0].base.type_id),
        Some("minecraft:zombie")
    );
}

/// A baby zombie at `AT`, finalized with level seed `seed` and a forced baby group (the jockey
/// rolls run). Returns the world and the zombie record (not added).
fn baby_zombie(seed: i64, chicken_near: bool) -> (MemoryWorld, Entity, Option<i32>) {
    let mut world = world();
    let chicken = chicken_near.then(|| world.add_mob("minecraft:chicken", AT));
    world.seed_randoms(1, seed, 2);
    let zombie_type = crate::entity::types::type_id("minecraft:zombie").unwrap();
    let mut zombie = spawn::create(&mut world, zombie_type, AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup {
            baby: true,
            can_spawn_jockey: true,
            tried_camel_husk: false,
        }),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut world, &mut zombie, SpawnReason::Command, &mut group);
    (world, zombie, chicken)
}

/// The first level seed whose jockey rolls give `wanted` (a new chicken, or the near one).
fn seed_for(new_chicken: bool) -> i64 {
    (0..2000)
        .find(|&seed| {
            let (world, zombie, near) = baby_zombie(seed, !new_chicken);
            match (zombie.base.vehicle, near) {
                (Some(v), Some(c)) => v == c,
                (Some(v), None) => world.context_ref().entities.get(v).is_some(),
                _ => false,
            }
        })
        .expect("a seed within 2000 rolls a jockey")
}

#[test]
fn a_new_jockey_chicken_joins_first_and_carries_the_baby() {
    let seed = seed_for(true);
    let (mut world, zombie, _) = baby_zombie(seed, false);
    let chicken = zombie.base.vehicle.unwrap();
    let zombie_id = zombie.base.id;
    assert!(jockey_flag(&world, chicken));
    assert_eq!(passengers(entity(&world, chicken)), &[zombie_id]);
    let added = spawn::add_mob(&mut world, zombie, SpawnReason::Command);
    assert_eq!(added, Some(zombie_id));
    assert!(carries(&world, chicken, zombie_id));
    assert_eq!(vehicle(entity(&world, zombie_id)), Some(chicken));
}

#[test]
fn a_baby_can_ride_a_free_chicken_nearby() {
    let seed = seed_for(false);
    let (world, zombie, near) = baby_zombie(seed, true);
    let chicken = near.unwrap();
    assert_eq!(zombie.base.vehicle, Some(chicken));
    assert!(jockey_flag(&world, chicken));
}

/// Cancels `entity.spawn` for one reason.
#[derive(Debug)]
struct CancelReason(SpawnReason);

impl GameHooks for CancelReason {
    fn active(&self) -> bool {
        true
    }

    fn entity_spawn(&self, _scope: Scope, event: &EntitySpawn) -> Decision {
        if event.reason == self.0 {
            Decision::Cancel
        } else {
            Decision::Allow
        }
    }
}

#[test]
fn a_cancelled_rider_takes_its_new_chicken_along() {
    let seed = seed_for(true);
    let (mut world, zombie, _) = baby_zombie(seed, false);
    let chicken = zombie.base.vehicle.unwrap();
    world.context().hooks = std::sync::Arc::new(CancelReason(SpawnReason::Command));
    assert_eq!(
        spawn::add_mob(&mut world, zombie, SpawnReason::Command),
        None
    );
    assert!(world.context_ref().entities.get(chicken).is_none());
}

#[test]
fn a_cancelled_jockey_chicken_discards_the_rider_too() {
    let seed = seed_for(true);
    let mut world = world();
    world.context().hooks = std::sync::Arc::new(CancelReason(SpawnReason::Mount));
    world.seed_randoms(1, seed, 2);
    let zombie_type = crate::entity::types::type_id("minecraft:zombie").unwrap();
    let mut zombie = spawn::create(&mut world, zombie_type, AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup {
            baby: true,
            can_spawn_jockey: true,
            tried_camel_husk: false,
        }),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut world, &mut zombie, SpawnReason::Command, &mut group);
    assert_eq!(zombie.base.vehicle, None);
    assert!(zombie.base.removal.is_some());
    assert_eq!(
        spawn::add_mob(&mut world, zombie, SpawnReason::Command),
        None
    );
    assert_eq!(world.context_ref().entities.iter().count(), 0);
}

#[test]
fn the_jockey_rolls_keep_their_draw_count() {
    // The jockey chicken's construction and finalize draws are the same whether it is kept
    // (M11b) or dropped (M11a): the level random after the zombie's finalize is unchanged by
    // the mount.
    let seed = seed_for(true);
    let (mut kept, zombie, _) = baby_zombie(seed, false);
    assert!(zombie.base.vehicle.is_some());
    let mut cancelled = world();
    cancelled.context().hooks = std::sync::Arc::new(CancelReason(SpawnReason::Mount));
    cancelled.seed_randoms(1, seed, 2);
    let zombie_type = crate::entity::types::type_id("minecraft:zombie").unwrap();
    let mut other = spawn::create(&mut cancelled, zombie_type, AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup {
            baby: true,
            can_spawn_jockey: true,
            tried_camel_husk: false,
        }),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut cancelled, &mut other, SpawnReason::Command, &mut group);
    assert_eq!(
        kept.context().random.next_long(),
        cancelled.context().random.next_long()
    );
    assert_eq!(
        kept.context().entity_random.next_long(),
        cancelled.context().entity_random.next_long()
    );
}

#[test]
fn a_natural_husk_still_draws_its_camel_husk_roll_and_spawns_no_camel() {
    // Design §7: the camel husk stays M11c; its `< 0.1` roll is still drawn for a natural
    // husk with room, and nothing else is created.
    let husk_type = crate::entity::types::type_id("minecraft:husk").unwrap();
    let draws_after = |reason: SpawnReason| {
        let mut world = world();
        world.seed_randoms(1, 77, 2);
        let mut husk = spawn::create(&mut world, husk_type, AT);
        let mut group = SpawnGroupData {
            zombie: Some(ZombieGroup::default()),
            ..SpawnGroupData::default()
        };
        spawn::finalize_spawn(&mut world, &mut husk, reason, &mut group);
        assert_eq!(world.context_ref().entities.iter().count(), 0);
        world.context().random.clone()
    };
    let mut natural = draws_after(SpawnReason::Natural);
    let mut command = draws_after(SpawnReason::Command);
    command.next_float();
    assert_eq!(natural.next_long(), command.next_long());
}
