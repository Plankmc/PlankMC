//! Redstone lamps (M9 design D27, RS §1.10): lit at once by power (also when placed), unlit four
//! ticks after the power goes.
//!
//! `neighborChanged`: an unlit lamp with a neighbour signal lights at once (flags 2); a lit one
//! without schedules a tick in 4, which turns it off (flags 2) if it is still unpowered then.
//! Placement is routed from `Family::Lamp`: `lit` is the neighbour signal at the clicked
//! position.

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, with_bool};
use crate::interaction::place_context::PlaceContext;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::BlockWorld;
use crate::world::flags::UpdateFlags;
use crate::world::ticks::schedule_block_tick;

/// The delay between losing power and turning off.
pub const OFF_DELAY: i32 = 4;

/// `getStateForPlacement` (redstone lamps): `state` (the default state) lit when a neighbour
/// signals into the clicked position.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let lit = has_neighbor_signal(world, context.clicked_pos());
    Some(with_bool(state, "lit", lit))
}

/// `neighborChanged` (redstone lamps): on at once, off through a tick in 4.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    let lit = get_bool(state, "lit");
    if lit == has_neighbor_signal(world.as_dyn(), pos) {
        return;
    }
    if lit {
        schedule_block_tick(world, pos, state, OFF_DELAY);
    } else {
        world.set_block_default(pos, with_bool(state, "lit", true), UpdateFlags::CLIENTS);
    }
}

/// The scheduled block tick (redstone lamps): a lit lamp without power turns off.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if get_bool(state, "lit") && !has_neighbor_signal(world.as_dyn(), pos) {
        world.set_block_default(pos, with_bool(state, "lit", false), UpdateFlags::CLIENTS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::redstone::interact::testing::{lever_on_side, p, pull, s, set};
    use crate::world::Direction;
    use crate::world::memory::MemoryWorld;

    fn lit(world: &MemoryWorld, pos: BlockPos) -> bool {
        get_bool(world.state(pos), "lit")
    }

    #[test]
    fn lamp_on_now_off_after_4() {
        let mut world = MemoryWorld::new();
        let lamp = p(0, 0, 0);
        set(&mut world, lamp, s("redstone_lamp"));
        let lever = lever_on_side(&mut world, lamp, Direction::East);
        // On at once, in the handler that powered it.
        pull(&mut world, lever);
        assert!(lit(&world, lamp));
        assert_eq!(world.changed().last(), Some(&lamp));
        // Off 4 ticks after the power went.
        pull(&mut world, lever);
        assert!(lit(&world, lamp));
        world.step(3);
        assert!(lit(&world, lamp));
        world.step(1);
        assert!(!lit(&world, lamp));
        // Power back before the tick: the lamp stays lit through it.
        pull(&mut world, lever);
        pull(&mut world, lever);
        world.step(2);
        pull(&mut world, lever);
        assert!(lit(&world, lamp));
        world.step(4);
        assert!(lit(&world, lamp));
    }

    #[test]
    fn redstone_block_lights_a_lamp_placed_next_to_it() {
        let mut world = MemoryWorld::new();
        let lamp = p(0, 0, 0);
        world.put(lamp, s("redstone_lamp"));
        set(&mut world, p(0, 1, 0), s("redstone_block"));
        assert!(lit(&world, lamp));
        set(&mut world, p(0, 1, 0), 0);
        world.step(4);
        assert!(!lit(&world, lamp));
    }
}
