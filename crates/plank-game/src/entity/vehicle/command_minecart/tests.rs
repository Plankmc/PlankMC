//! Command block minecart tests (M11d MH): the saved keys, the four-tick activator gate and
//! the last-execution gate.

use plank_nbt::Tag;
use plank_types::Vec3;

use super::*;
use crate::entity::vehicle::minecart;
use crate::entity::vehicle::record::MinecartKind;
use crate::world::memory::MemoryWorld;

fn cart(world: &mut MemoryWorld) -> i32 {
    minecart::spawn(
        world,
        MinecartKind::CommandBlock,
        Vec3::new(0.5, 64.0, 0.5),
        Vec3::ZERO,
    )
    .expect("a command cart")
}

fn queued(world: &MemoryWorld) -> Vec<String> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::CommandBlock { command, .. } => Some(command.clone()),
            _ => None,
        })
        .collect()
}

fn take_queued(world: &mut MemoryWorld) {
    let _ = world.context().events.entities.take();
}

#[test]
fn keys_round_trip() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world);
    assert_eq!(command(&world, id), "");
    assert_eq!(success_count(&world, id), 0);
    assert!(track_output(&world, id));
    assert_eq!(last_execution(&world, id), NO_LAST_EXECUTION);
    set_command(&mut world, id, "say hi");
    assert_eq!(command(&world, id), "say hi");
    set_success_count(&mut world, id, 3);
    assert_eq!(success_count(&world, id), 3);
    set_track_output(&mut world, id, false);
    assert!(!track_output(&world, id));
    set_last_output(&mut world, id, Some(Tag::String("out".into())));
    assert_eq!(last_output(&world, id), None, "not tracked");
    set_track_output(&mut world, id, true);
    assert_eq!(last_output(&world, id), Some(Tag::String("out".into())));
    set_last_execution(&mut world, id, 7);
    assert_eq!(last_execution(&world, id), 7);
}

#[test]
fn the_activator_gate_runs_once_per_four_ticks() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world);
    set_command(&mut world, id, "say hi");
    activate(&mut world, id, false);
    assert!(queued(&world).is_empty(), "unpowered does nothing");
    // The cart has ticked a little: `lastActivated` starts at 0.
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.tick_count = ACTIVATION_DELAY;
    }
    activate(&mut world, id, true);
    assert_eq!(queued(&world), ["say hi"]);
    // The same tick again: the four-tick gate refuses.
    activate(&mut world, id, true);
    assert_eq!(queued(&world).len(), 1);
    // Four ticks later the gate opens, but the last execution blocks the same level time.
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.tick_count = ACTIVATION_DELAY * 2;
    }
    activate(&mut world, id, true);
    assert_eq!(queued(&world).len(), 1, "same level time");
    // A later level time runs it again.
    take_queued(&mut world);
    world.set_game_time(3);
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.tick_count = ACTIVATION_DELAY * 3;
    }
    activate(&mut world, id, true);
    assert_eq!(queued(&world), ["say hi"]);
    assert_eq!(last_execution(&world, id), 3);
}

#[test]
fn searge_writes_its_output_without_a_command() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world);
    set_command(&mut world, id, "Searge");
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.tick_count = ACTIVATION_DELAY;
    }
    activate(&mut world, id, true);
    assert!(queued(&world).is_empty());
    assert_eq!(
        last_output(&world, id),
        Some(Tag::String("#itzlipofutzli".into()))
    );
    assert_eq!(success_count(&world, id), 1);
    assert_eq!(
        last_execution(&world, id),
        NO_LAST_EXECUTION,
        "Searge returns before the last-execution update"
    );
}
