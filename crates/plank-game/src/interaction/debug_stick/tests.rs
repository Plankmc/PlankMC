//! The debug stick's property selection and cycling, its messages and its refusals.

use plank_data::blocks::default_state;
use plank_items::components::{ComponentType, ComponentValue};
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode};

use super::*;
use crate::interaction::rules::can_use_game_master_blocks;
use crate::world::memory::MemoryWorld;

const POS: BlockPos = BlockPos::new(0, 64, 0);

fn block_state(name: &str) -> u16 {
    default_state(&format!("minecraft:{name}")).unwrap()
}

fn stack() -> ItemStack {
    ItemStack::of(ItemId::from_name("minecraft:debug_stick").unwrap(), 1)
}

fn stored(stack: &ItemStack) -> Option<(&'static str, String)> {
    match stack.get(ComponentType::DEBUG_STICK_STATE) {
        Some(ComponentValue::DebugStickState(state)) => state
            .properties
            .iter()
            .next()
            .map(|(block, property)| (block.name(), property.clone())),
        _ => None,
    }
}

fn message(done: &Interaction) -> Option<(&'static str, Vec<&str>)> {
    done.message
        .as_ref()
        .map(|(key, args)| (*key, args.iter().map(String::as_str).collect()))
}

/// A right-click selects the first property, then the next, and a left-click sets the
/// selected property to its next value; sneaking walks both lists backwards.
#[test]
fn select_then_cycle_properties() {
    let mut world = MemoryWorld::new();
    let stairs = block_state("oak_stairs");
    world.put(POS, stairs);
    let mut stick = stack();
    // No game-master rights: nothing happens.
    let done = handle_interaction(
        &mut world,
        &mut stick,
        Click {
            pos: POS,
            state: stairs,
            cycle: false,
            backward: false,
        },
        can_use_game_master_blocks(GameMode::Survival, 2),
    );
    assert_eq!(done, Interaction::default());
    assert_eq!(stored(&stick), None);
    // Select: facing (north on the default stairs).
    let done = handle_interaction(
        &mut world,
        &mut stick,
        Click {
            pos: POS,
            state: stairs,
            cycle: false,
            backward: false,
        },
        can_use_game_master_blocks(GameMode::Creative, 2),
    );
    assert!(done.handled);
    assert_eq!(message(&done), Some((SELECT, vec!["facing", "north"])));
    assert_eq!(
        stored(&stick),
        Some(("minecraft:oak_stairs", "facing".to_owned()))
    );
    // Select again: the next property, half (bottom).
    let done = handle_interaction(
        &mut world,
        &mut stick,
        Click {
            pos: POS,
            state: stairs,
            cycle: false,
            backward: false,
        },
        can_use_game_master_blocks(GameMode::Creative, 2),
    );
    assert_eq!(message(&done), Some((SELECT, vec!["half", "bottom"])));
    // Cycle half: bottom goes to top (the values are top, bottom).
    let done = handle_interaction(
        &mut world,
        &mut stick,
        Click {
            pos: POS,
            state: stairs,
            cycle: true,
            backward: false,
        },
        can_use_game_master_blocks(GameMode::Creative, 2),
    );
    assert!(done.handled);
    assert_eq!(message(&done), Some((UPDATE, vec!["half", "top"])));
    assert_eq!(state::get(world.state(POS), "half"), Some("top"));
    // Sneaking selects backwards: half goes back to facing, and cycling north goes to east.
    let current = world.state(POS);
    let done = handle_interaction(
        &mut world,
        &mut stick,
        Click {
            pos: POS,
            state: current,
            cycle: false,
            backward: true,
        },
        can_use_game_master_blocks(GameMode::Creative, 2),
    );
    assert_eq!(message(&done), Some((SELECT, vec!["facing", "north"])));
    let current = world.state(POS);
    let done = handle_interaction(
        &mut world,
        &mut stick,
        Click {
            pos: POS,
            state: current,
            cycle: true,
            backward: true,
        },
        can_use_game_master_blocks(GameMode::Creative, 2),
    );
    assert_eq!(message(&done), Some((UPDATE, vec!["facing", "east"])));
    assert_eq!(state::get(world.state(POS), "facing"), Some("east"));
}

/// A block without properties says so and does nothing; a stick without its state
/// component does nothing.
#[test]
fn empty_properties_and_missing_component() {
    let mut world = MemoryWorld::new();
    let stone = block_state("stone");
    world.put(POS, stone);
    let mut stick = stack();
    let done = handle_interaction(
        &mut world,
        &mut stick,
        Click {
            pos: POS,
            state: stone,
            cycle: true,
            backward: false,
        },
        can_use_game_master_blocks(GameMode::Creative, 2),
    );
    assert!(!done.handled);
    assert_eq!(message(&done), Some((EMPTY, vec!["minecraft:stone"])));
    let mut bare = stack();
    bare.remove(ComponentType::DEBUG_STICK_STATE);
    let done = handle_interaction(
        &mut world,
        &mut bare,
        Click {
            pos: POS,
            state: block_state("oak_stairs"),
            cycle: false,
            backward: false,
        },
        can_use_game_master_blocks(GameMode::Creative, 2),
    );
    assert_eq!(done, Interaction::default());
}
