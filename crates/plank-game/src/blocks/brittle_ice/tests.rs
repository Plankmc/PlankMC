//! Tests of brittle ice (26.4, MV-B).

use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::physics::inside::ContactBody;
use crate::world::memory::MemoryWorld;

const I: BlockPos = BlockPos::new(8, 64, 8);

fn s(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn type_id(name: &str) -> i32 {
    i32::from(plank_data::entities::entity_type_id(name).unwrap())
}

fn brittle(age: i32) -> u16 {
    with_int(s("brittle_ice"), "age", age)
}

/// A body of the given entity type; a player when `player`, otherwise a stored record.
fn body(entity_type: &str, player: bool, living: bool) -> ContactBody {
    ContactBody {
        entity: if player {
            EntityRef::Player(1)
        } else {
            EntityRef::Stored(2)
        },
        type_id: type_id(entity_type),
        living,
        ..ContactBody::default()
    }
}

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.put(I, brittle(0));
    world
}

fn pending(world: &MemoryWorld, pos: BlockPos) -> Vec<i64> {
    let kind = block_id(world.state(pos));
    world.ticks(pos).map_or_else(Vec::new, |ticks| {
        ticks
            .blocks
            .scheduled()
            .iter()
            .filter(|tick| tick.pos == pos && tick.kind == kind)
            .map(|tick| tick.trigger_tick - world.game_time())
            .collect()
    })
}

#[test]
fn a_player_step_cracks_once_then_cools_down() {
    let mut world = world();
    let player = body("minecraft:player", true, true);
    crack(&mut world, brittle(0), I, &player);
    assert_eq!(world.state(I), brittle(1));
    assert_eq!(pending(&world, I), vec![i64::from(TICK_DELAY)]);
    // The pending tick is the cooldown: a second step changes nothing.
    crack(&mut world, brittle(1), I, &player);
    assert_eq!(world.state(I), brittle(1));
}

#[test]
fn the_first_crack_sends_the_particle_event_and_the_sound() {
    let mut world = world();
    world.listen(I, 16);
    crack(
        &mut world,
        brittle(0),
        I,
        &body("minecraft:player", true, true),
    );
    let events: Vec<_> = world.context().events.drain().collect();
    assert!(events.iter().any(|event| matches!(
        event,
        crate::world::events::WorldEvent::LevelEvent { event: 2014, pos, data, .. }
            if *pos == I && *data == i32::from(brittle(0))
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, crate::world::events::WorldEvent::Sound { .. }))
    );
    // The second crack has no level event.
    crack(
        &mut world,
        brittle(1),
        I,
        &body("minecraft:player", true, true),
    );
    let events: Vec<_> = world.context().events.drain().collect();
    assert!(!events.iter().any(|event| matches!(
        event,
        crate::world::events::WorldEvent::LevelEvent { event: 2014, .. }
    )));
}

#[test]
fn the_oldest_age_destroys_without_drops_and_cracks_neighbours() {
    let mut world = world();
    let neighbour = BlockPos::new(9, 64, 8);
    world.put(neighbour, brittle(0));
    crack(
        &mut world,
        brittle(3),
        I,
        &body("minecraft:player", true, true),
    );
    assert_eq!(world.state(I), s("air"));
    assert_eq!(world.state(neighbour), brittle(1), "the neighbour cracked");
    assert_eq!(pending(&world, neighbour), vec![i64::from(TICK_DELAY)]);
    let drops = world
        .context()
        .events
        .drain()
        .filter(|event| {
            matches!(
                event,
                crate::world::events::WorldEvent::DropResources { .. }
            )
        })
        .count();
    assert_eq!(drops, 0);
}

#[test]
fn frostbite_and_stray_do_not_crack_it() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        for entity_type in ["minecraft:frostbite", "minecraft:stray"] {
            let mut world = world();
            crack(&mut world, brittle(0), I, &body(entity_type, false, true));
            assert_eq!(world.state(I), brittle(0), "{entity_type}");
            assert!(pending(&world, I).is_empty(), "{entity_type}");
        }
    });
}

#[test]
fn a_protected_player_does_not_crack_it() {
    let mut world = world();
    let mut facts = crate::world::PlayerFacts::standing(1, Vec3::new(8.5, 64.0, 8.5));
    facts.spawn_protection = Some(crate::interaction::rules::SpawnProtection {
        spawn: I,
        radius: 16,
        any_ops: true,
        is_op: false,
        in_spawn_dimension: true,
    });
    world.add_player(facts);
    crack(
        &mut world,
        brittle(0),
        I,
        &body("minecraft:player", true, true),
    );
    assert_eq!(world.state(I), brittle(0));
    // An op is exempt.
    let mut world = self::world();
    let mut facts = crate::world::PlayerFacts::standing(1, Vec3::new(8.5, 64.0, 8.5));
    facts.spawn_protection = Some(crate::interaction::rules::SpawnProtection {
        spawn: I,
        radius: 16,
        any_ops: true,
        is_op: true,
        in_spawn_dimension: true,
    });
    world.add_player(facts);
    crack(
        &mut world,
        brittle(0),
        I,
        &body("minecraft:player", true, true),
    );
    assert_eq!(world.state(I), brittle(1));
}

#[test]
fn non_living_entities_do_not_crack_it() {
    let mut world = world();
    crack(
        &mut world,
        brittle(0),
        I,
        &body("minecraft:item", false, false),
    );
    assert_eq!(world.state(I), brittle(0));
}

#[test]
fn mobs_need_mob_griefing_but_players_do_not() {
    let mut world = world();
    world.context().rules.mob_griefing = false;
    let zombie = body("minecraft:zombie", false, true);
    crack(&mut world, brittle(0), I, &zombie);
    assert_eq!(world.state(I), brittle(0), "mob griefing off");
    let player = body("minecraft:player", true, true);
    crack(&mut world, brittle(0), I, &player);
    assert_eq!(world.state(I), brittle(1), "players still crack it");

    let mut world = self::world();
    world.context().rules.mob_griefing = true;
    crack(&mut world, brittle(0), I, &zombie);
    assert_eq!(world.state(I), brittle(1));
}

#[test]
fn v26_3_has_no_brittle_ice() {
    use plank_data::GameVersion;
    use plank_data::translation;
    assert_eq!(
        translation::entry_id(
            "minecraft:block",
            GameVersion::V26_3,
            "minecraft:brittle_ice"
        ),
        None
    );
    assert!(
        translation::entry_id(
            "minecraft:block",
            GameVersion::V26_4,
            "minecraft:brittle_ice"
        )
        .is_some()
    );
}

/// 26.4's order: the block, the crack sound, level event 2014 and the game event, which
/// carries the OLD state.
#[test]
fn the_crack_orders_its_effects_and_the_game_event_keeps_the_old_state() {
    let mut world = world();
    world.listen(I, 16);
    crack(
        &mut world,
        brittle(0),
        I,
        &body("minecraft:player", true, true),
    );
    let events: Vec<_> = world.context().events.drain().collect();
    let sound = events
        .iter()
        .position(|event| matches!(event, crate::world::events::WorldEvent::Sound { .. }))
        .expect("the crack sound");
    let particles = events
        .iter()
        .position(|event| {
            matches!(
                event,
                crate::world::events::WorldEvent::LevelEvent { event: 2014, .. }
            )
        })
        .expect("the particle event");
    assert!(sound < particles, "the sound comes before the particles");
    let posts = world.take_game_events();
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0].event,
        crate::world::game_event::GameEvent::BLOCK_CHANGE
    );
    assert_eq!(
        posts[0].context.affected_state,
        Some(brittle(0)),
        "the game event carries the old state"
    );
}
