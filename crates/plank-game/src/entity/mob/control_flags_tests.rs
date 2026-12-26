//! `Mob.updateControlFlags` and `Ravager.updateControlFlags`: which goal flags a mob that
//! carries a passenger or sits in a boat has.

#![allow(clippy::unwrap_used, clippy::panic)]

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use crate::entity::ai::goal::{Flags, JUMP, LOOK, MOVE, TARGET};
use crate::entity::mount::mount;
use crate::entity::players::NoPlayers;
use crate::entity::{Entity, EntityKind};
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
}

/// One tick of `id` at the next tick count.
fn tick(world: &mut MemoryWorld, id: i32) {
    super::tick::tick(world, &mut NoPlayers, id);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .tick_count += 1;
}

/// The disabled goal flags of `id` after its first tick.
fn disabled(world: &mut MemoryWorld, id: i32) -> Flags {
    tick(world, id);
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind else {
        panic!("{id} is no mob");
    };
    mob.ai.as_ref().unwrap().goals.disabled
}

/// The disabled flags of a `vehicle` mob that carries a `rider` mob.
fn ridden(vehicle: &str, rider: &str) -> Flags {
    let mut world = world();
    let vehicle = world.add_mob(vehicle, AT);
    let rider = world.add_mob(rider, AT);
    assert!(mount(&mut world, rider, vehicle));
    disabled(&mut world, vehicle)
}

#[test]
fn a_ravager_with_a_raider_on_its_back_keeps_its_goals() {
    for rider in [
        "minecraft:pillager",
        "minecraft:vindicator",
        "minecraft:evoker",
    ] {
        assert_eq!(ridden("minecraft:ravager", rider), 0, "{rider}");
    }
}

#[test]
fn a_ravager_loses_every_flag_to_a_rider_that_is_no_raider() {
    assert_eq!(
        ridden("minecraft:ravager", "minecraft:zombie"),
        MOVE | JUMP | LOOK | TARGET
    );
}

#[test]
fn another_mob_loses_move_jump_and_look_to_its_rider() {
    for (vehicle, rider) in [
        ("minecraft:zombie", "minecraft:zombie"),
        ("minecraft:chicken", "minecraft:zombie"),
        ("minecraft:spider", "minecraft:skeleton"),
        // The raider exception is the ravager's own.
        ("minecraft:spider", "minecraft:pillager"),
    ] {
        assert_eq!(
            ridden(vehicle, rider),
            MOVE | JUMP | LOOK,
            "{vehicle} {rider}"
        );
    }
}

#[test]
fn a_mob_in_a_boat_loses_its_jump_goals() {
    let mut world = world();
    let stored = Compound::new()
        .with("id", "minecraft:oak_boat")
        .with(
            "Pos",
            Tag::List(vec![
                Tag::Double(AT.x),
                Tag::Double(AT.y),
                Tag::Double(AT.z),
            ]),
        )
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
    let (mut base, vehicle) = crate::entity::vehicle::nbt::decode_with_base(&stored).unwrap();
    let boat = world.context().entity_ids.next();
    base.id = boat;
    world.context().entities.add(Entity {
        base,
        kind: EntityKind::Vehicle(vehicle),
    });
    let zombie = world.add_mob("minecraft:zombie", AT);
    assert!(mount(&mut world, zombie, boat));
    assert_eq!(disabled(&mut world, zombie), JUMP);
}

/// The health of the iron golem beside a ravager ridden by `rider` after 200 ticks of the
/// ravager.
fn golem_health_beside_a_ridden_ravager(rider: &str) -> f32 {
    let mut world = world();
    let ravager = world.add_mob("minecraft:ravager", AT);
    let rider = world.add_mob(rider, AT);
    assert!(mount(&mut world, rider, ravager));
    let golem = world.add_mob("minecraft:iron_golem", Vec3::new(10.5, 64.0, 8.5));
    // `MeleeAttackGoal` asks again only 20 game ticks after its last check.
    for game_time in 1..=200 {
        world.set_game_time(game_time);
        tick(&mut world, ravager);
    }
    let EntityKind::Mob(mob) = &world.context_ref().entities.get(golem).unwrap().kind else {
        panic!("no golem");
    };
    mob.living.health
}

#[test]
fn a_ravager_with_a_pillager_on_its_back_attacks() {
    assert!(golem_health_beside_a_ridden_ravager("minecraft:pillager") < 100.0);
}

#[test]
fn a_ravager_with_a_zombie_on_its_back_does_not_attack() {
    let health = golem_health_beside_a_ridden_ravager("minecraft:zombie");
    assert_eq!(health.to_bits(), 100.0_f32.to_bits());
}
