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

/// `BaseCommandBlock.load` discards `LastExecution` when `UpdateLastExecution` is false:
/// an imported cart carrying both tags runs at the stale time instead of skipping that
/// activation.
#[test]
fn a_saved_execution_time_is_ignored_while_updates_are_off() {
    let mut stored = plank_nbt::Compound::new();
    stored.insert("id", Tag::String("minecraft:command_block_minecart".into()));
    stored.insert(
        "Pos",
        Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
    );
    stored.insert("Command", Tag::String("say hi".into()));
    stored.insert("UpdateLastExecution", Tag::Byte(0));
    stored.insert("LastExecution", Tag::Long(5));
    let (base, vehicle) =
        crate::entity::vehicle::nbt::decode_with_base(&stored).expect("a stored cart");
    let entity = crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::Vehicle(vehicle),
    };
    let mut world = MemoryWorld::new();
    world.set_game_time(5);
    let id = world.context().entities.add(entity);
    assert_eq!(
        last_execution(&world, id),
        NO_LAST_EXECUTION,
        "the load discards the saved time"
    );
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.tick_count = ACTIVATION_DELAY;
    }
    activate(&mut world, id, true);
    assert_eq!(queued(&world), ["say hi"], "the activation runs");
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

/// The saved compound of the cart `id` (`BaseCommandBlock.save` over the entity keys).
fn saved(world: &MemoryWorld, id: i32) -> plank_nbt::Compound {
    let entity = world.context_ref().entities.get(id).unwrap();
    let crate::entity::EntityKind::Vehicle(vehicle) = &entity.kind else {
        panic!("a vehicle");
    };
    crate::entity::vehicle::nbt::encode(vehicle)
}

#[test]
fn a_fresh_cart_saves_the_command_defaults() {
    // `BaseCommandBlock.save` of a new cart: the command keys always, no output yet.
    let mut world = MemoryWorld::new();
    let id = cart(&mut world);
    let out = saved(&world, id);
    assert_eq!(out.string("Command"), Some(""));
    assert_eq!(out.int("SuccessCount"), Some(0));
    assert_eq!(out.byte("TrackOutput"), Some(1));
    assert_eq!(out.byte("UpdateLastExecution"), Some(1));
    assert!(!out.contains_key("LastOutput"));
    assert!(!out.contains_key("LastExecution"));
    assert!(!out.contains_key("CustomName"));
}

#[test]
fn save_drops_what_load_would_not_read() {
    // Untracked output and an unupdated (or `-1`) last execution are not saved, and a
    // loaded cart does not resurrect them from its unmodelled keys.
    let mut world = MemoryWorld::new();
    let id = cart(&mut world);
    set_command(&mut world, id, "say hi");
    set_last_output(&mut world, id, Some(Tag::String("stale".into())));
    set_track_output(&mut world, id, false);
    set_last_execution(&mut world, id, 42);
    let out = saved(&world, id);
    assert!(!out.contains_key("LastOutput"), "untracked output saved");
    assert_eq!(out.int("SuccessCount"), Some(0));

    set_track_output(&mut world, id, true);
    set_last_output(&mut world, id, Some(Tag::String("kept".into())));
    let out = saved(&world, id);
    assert_eq!(out.string("LastOutput"), Some("kept"));
    assert_eq!(out.long("LastExecution"), Some(42));

    // Through the entity codec (load, then save): the stale keys stay gone.
    let mut stored = out.clone();
    stored.insert("id", Tag::String("minecraft:command_block_minecart".into()));
    stored.insert(
        "Pos",
        Tag::List(vec![Tag::Double(0.5), Tag::Double(64.0), Tag::Double(0.5)]),
    );
    stored.insert("TrackOutput", Tag::Byte(0));
    let (base, vehicle) =
        crate::entity::vehicle::nbt::decode_with_base(&stored).expect("a stored cart");
    let entity = crate::entity::Entity {
        base,
        kind: crate::entity::EntityKind::Vehicle(vehicle),
    };
    let encoded = crate::entity::nbt::encode(&entity).expect("encodes");
    assert!(
        !encoded.contains_key("LastOutput"),
        "the loader drops untracked output for good: {encoded:?}"
    );
}

/// The editor save (`handleSetCommandMinecart` after its permission check): the command
/// and track switch land and the count clears; untracked output is dropped; the synched
/// command and output go out only while command blocks work (`onUpdated`).
#[test]
fn editor_edit_sets_the_cart_like_the_handler() {
    let mut world = MemoryWorld::new();
    let id = cart(&mut world);
    set_command(&mut world, id, "old");
    set_success_count(&mut world, id, 3);
    set_last_output(&mut world, id, Some(Tag::String("out".into())));
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.needs_sync = false;
    }
    assert!(apply_editor_edit(&mut world, id, "say new", false, true));
    assert_eq!(command(&world, id), "say new");
    assert_eq!(success_count(&world, id), 0);
    assert!(!track_output(&world, id));
    assert_eq!(last_output(&world, id), None, "untracked output is cleared");
    assert!(
        world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .needs_sync,
        "the enabled edit syncs the command name and output"
    );

    // While command blocks are off the edit lands without the sync.
    if let Some(entity) = world.context().entities.get_mut(id) {
        entity.base.needs_sync = false;
    }
    assert!(apply_editor_edit(&mut world, id, "say off", true, false));
    assert_eq!(command(&world, id), "say off");
    assert!(track_output(&world, id));
    assert!(
        !world
            .context_ref()
            .entities
            .get(id)
            .unwrap()
            .base
            .needs_sync,
        "the disabled edit does not sync"
    );

    // A cart of another kind is not an editor target.
    let rideable = minecart::spawn(
        &mut world,
        MinecartKind::Rideable,
        Vec3::new(2.5, 64.0, 0.5),
        Vec3::ZERO,
    )
    .expect("a rideable cart");
    assert!(!apply_editor_edit(
        &mut world, rideable, "say x", true, true
    ));
}
