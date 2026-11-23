//! Redstone ore (M9 design D27, D10): lit by use or attack, unlit by its random tick.
//!
//! * `interact` (a click with anything, a left click): an unlit ore becomes lit (flags 3).
//!   Stepping on it ([`step_on`], M10 design D39) lights it too, unless the entity steps
//!   carefully (a sneaking player).
//! * `useItemOn` always interacts, then passes when the held item is a block item that could
//!   be placed against the clicked face (so the block is placed), and succeeds otherwise;
//!   `useWithoutItem` is therefore never reached.
//! * Only lit ore ticks randomly (the probe's random-tick flag); its random tick turns it off
//!   (flags 3).

use plank_items::ItemStack;
use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, with_bool};
use crate::entity::EntityRef;
use crate::interaction::place::block_of_item;
use crate::interaction::place_context::{Hand, Hit, PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::random::SimpleRandom;

/// `interact`: lights unlit ore (flags 3). The particles are client side.
fn interact(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !get_bool(state, "lit") {
        world.set_block_default(pos, with_bool(state, "lit", true), UpdateFlags::ALL);
    }
}

/// `attack` (redstone ore): a player started digging the block, which lights it.
pub fn attack(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
    let _ = player;
    interact(world, state, pos);
}

/// `RedStoneOreBlock.stepOn`: an entity on the ore lights it (M10 design D39), unless it
/// steps carefully (`isSteppingCarefully`: a sneaking player; stored entities never do).
pub fn step_on(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, entity: EntityRef) {
    let careful = match entity {
        EntityRef::Player(id) => world
            .players()
            .iter()
            .any(|facts| facts.entity_id == id && facts.sneaking),
        EntityRef::Stored(_) => false,
    };
    if !careful {
        interact(world, state, pos);
    }
}

/// `randomTick` (redstone ore): lit ore goes dark (flags 3).
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = random;
    if get_bool(state, "lit") {
        world.set_block_default(pos, with_bool(state, "lit", false), UpdateFlags::ALL);
    }
}

/// `useWithoutItem` (redstone ore): vanilla's base, never reached ([`use_item_on`] never asks
/// for the empty-hand use).
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    let _ = (world, placer, state, pos);
    InteractionResult::Pass
}

/// `useItemOn` (redstone ore): lights it, then passes for a placeable block item, succeeds
/// otherwise.
pub fn use_item_on(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    hand: Hand,
    stack: &ItemStack,
    state: u16,
    hit: &Hit,
) -> InteractionResult {
    interact(world, state, hit.pos);
    let can_place = block_of_item(stack).is_some()
        && PlaceContext::new(world.as_dyn(), placer, hand, stack, *hit).can_place(world.as_dyn());
    if can_place {
        InteractionResult::Pass
    } else {
        InteractionResult::Success(SwingSource::Client)
    }
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};
    use plank_types::Vec3;

    use super::*;
    use crate::redstone::interact::testing::{p, placer, s, set};
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;

    fn lit(world: &MemoryWorld, pos: BlockPos) -> bool {
        get_bool(world.state(pos), "lit")
    }

    #[test]
    fn redstone_ore_lit_and_random_unlit() {
        let mut world = MemoryWorld::new();
        let ore = p(0, 0, 0);
        let deep = p(2, 0, 0);
        set(&mut world, ore, s("redstone_ore"));
        set(&mut world, deep, s("deepslate_redstone_ore"));
        // Lit by an attack and by a use with anything.
        let state = world.state(ore);
        attack(&mut world, state, ore, 7);
        assert!(lit(&world, ore));
        let stick = ItemStack::of(ItemId::from_name("minecraft:stick").unwrap(), 1);
        let top = Hit {
            pos: deep,
            face: Direction::Up,
            location: Vec3::new(2.5, 1.0, 0.5),
            inside: false,
        };
        let state = world.state(deep);
        let result = use_item_on(&mut world, &placer(), Hand::Main, &stick, state, &top);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        assert!(lit(&world, deep));
        // A block item that fits passes; one that cannot be placed (the face is covered by
        // an unreplaceable block) succeeds.
        let stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 1);
        let state = world.state(deep);
        let result = use_item_on(&mut world, &placer(), Hand::Main, &stone, state, &top);
        assert_eq!(result, InteractionResult::Pass);
        world.put(p(2, 1, 0), s("stone"));
        let result = use_item_on(&mut world, &placer(), Hand::Main, &stone, state, &top);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        // The random tick turns it off.
        let state = world.state(ore);
        let mut random = SimpleRandom::new(1);
        random_tick(&mut world, state, ore, &mut random);
        assert!(!lit(&world, ore));
        // Through the random-tick phase: at speed 4096 each tick almost surely picks the
        // section's only random-ticking position; unlit ore is not on the list.
        world.context().rules.random_tick_speed = 4096;
        let listed = |world: &MemoryWorld| {
            let chunk = world.chunk(deep.chunk()).unwrap();
            let index = usize::try_from((deep.y >> 4) - chunk.min_section_y()).unwrap();
            chunk.sections()[index].random_ticks().len()
        };
        assert_eq!(listed(&world), 1);
        world.step(20);
        assert!(!lit(&world, deep));
        assert_eq!(listed(&world), 0);
    }

    /// D39: stepping on the ore lights it; a sneaking player does not.
    #[test]
    fn redstone_ore_step() {
        let mut world = MemoryWorld::new();
        let ore = p(0, 0, 0);
        set(&mut world, ore, s("redstone_ore"));
        let mut sneaking = crate::world::PlayerFacts::standing(5, Vec3::new(0.5, 1.0, 0.5));
        sneaking.sneaking = true;
        world.add_player(sneaking);
        let state = world.state(ore);
        step_on(&mut world, state, ore, EntityRef::Player(5));
        assert!(!lit(&world, ore));
        step_on(&mut world, state, ore, EntityRef::Stored(3));
        assert!(lit(&world, ore));
        set(&mut world, ore, s("redstone_ore"));
        world.add_player(crate::world::PlayerFacts::standing(
            6,
            Vec3::new(0.5, 1.0, 0.5),
        ));
        let state = world.state(ore);
        world
            .behaviour()
            .step_on(&mut world, state, ore, EntityRef::Player(6));
        assert!(lit(&world, ore));
    }
}
