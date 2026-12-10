//! TNT minecart tests (M11d MH): priming, the fuse countdown to the explosion, the TNT rule
//! and the activator.

use plank_types::Vec3;

use super::*;
use crate::entity::events::EntityEvent;
use crate::entity::vehicle::minecart;
use crate::entity::vehicle::record::MinecartKind;
use crate::world::memory::MemoryWorld;

fn cart(world: &mut MemoryWorld, pos: Vec3, motion: Vec3) -> i32 {
    minecart::spawn(world, MinecartKind::Tnt, pos, motion).expect("a TNT cart")
}

#[test]
fn prime_sets_the_fuse_event_and_sound() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
    assert!(!is_primed(&world, id));
    prime(&mut world, id);
    assert_eq!(fuse(&world, id), PRIME_TICKS);
    assert!(is_primed(&world, id));
    let events = world.context_ref().events.entities.events().to_vec();
    let primed = events.iter().any(|event| match event {
        EntityEvent::EntityEvent {
            id: event_id,
            event,
        } => *event_id == id && *event == 70,
        _ => false,
    });
    assert!(primed, "{events:?}");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, EntityEvent::Sound { .. })),
        "{events:?}"
    );
}

#[test]
fn the_fuse_burns_down_and_explodes() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    prime(&mut world, id);
    for _ in 0..PRIME_TICKS {
        world.step(1);
        assert!(world.context_ref().entities.get(id).is_some());
    }
    world.step(1);
    assert!(world.context_ref().entities.get(id).is_none());
}

#[test]
fn the_tnt_rule_gates_priming() {
    let mut world = MemoryWorld::new();
    world.context().rules.tnt_explodes = false;
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    prime(&mut world, id);
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
}

#[test]
fn the_activator_primes_it() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world, Vec3::new(0.5, 64.0, 0.5), Vec3::ZERO);
    activate(&mut world, id, false);
    assert_eq!(fuse(&world, id), DEFAULT_FUSE);
    activate(&mut world, id, true);
    assert_eq!(fuse(&world, id), PRIME_TICKS);
    // A second activation keeps the running fuse.
    world.step(3);
    activate(&mut world, id, true);
    assert_eq!(fuse(&world, id), PRIME_TICKS - 3);
}

#[test]
fn an_explosion_removes_the_cart() {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    for x in 0..6 {
        for z in 0..3 {
            world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    let id = cart(
        &mut world,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::new(0.5, 0.0, 0.0),
    );
    explode(&mut world, id, 0.25);
    assert!(world.context_ref().entities.get(id).is_none());
}
