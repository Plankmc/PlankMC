//! The trapped chest's signal (M9 design D27, RS §1.10): the opener count (clamped to 15) to all
//! sides, strong to the block below, read from the live store.
//!
//! The count lives in the store's opener counter (D15, D17) and is transient: a chest nobody
//! opened since it was loaded is not live and signals 0. Each half of a double trapped chest
//! signals its own count. The neighbour updates on a count change (from the chest and from
//! the block below) belong to the opener logic (`container::openers`).

use plank_types::BlockPos;

use crate::redstone::signal::MAX_SIGNAL;
use crate::world::{BlockWorld, Direction};

/// `isSignalSource` (trapped chests): always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (trapped chests): the opener count, clamped to 15, to every side.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (state, direction);
    world
        .context_ref()
        .block_entities
        .opener_count(pos)
        .clamp(0, MAX_SIGNAL)
}

/// `getDirectSignal` (trapped chests): the same, only into the block below (which asks
/// upwards).
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    if direction == Direction::Up {
        signal(world, state, pos, direction)
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::container::openers;
    use crate::redstone::interact::testing::{p, s, set};
    use crate::redstone::signal::{get_signal, has_neighbor_signal};
    use crate::world::memory::MemoryWorld;

    #[test]
    fn trapped_chest_strong_below() {
        let mut world = MemoryWorld::new();
        let chest = p(0, 0, 0);
        let below = p(0, -1, 0);
        world.put(below, s("stone"));
        set(&mut world, chest, s("trapped_chest"));
        let lamp = p(0, -2, 0);
        set(&mut world, lamp, s("redstone_lamp"));
        let side_lamp = p(1, 0, 0);
        set(&mut world, side_lamp, s("redstone_lamp"));
        let state = world.state(chest);
        assert!(is_signal_source(state));
        assert_eq!(signal(&world, state, chest, Direction::West), 0);
        // One player opens it: 1 to every side, strongly into the block below only.
        openers::start_open(&mut world, chest, 4.5, None);
        assert_eq!(world.context_ref().block_entities.opener_count(chest), 1);
        for direction in Direction::ALL {
            assert_eq!(signal(&world, state, chest, direction), 1);
            let strong = i32::from(direction == Direction::Up);
            assert_eq!(direct_signal(&world, state, chest, direction), strong);
        }
        // The stone below conducts it: the lamp under the stone is lit, like the one beside.
        assert_eq!(get_signal(&world, below, Direction::Down), 1);
        assert!(has_neighbor_signal(&world, lamp));
        assert!(crate::blocks::families::state::get_bool(
            world.state(lamp),
            "lit"
        ));
        assert!(crate::blocks::families::state::get_bool(
            world.state(side_lamp),
            "lit"
        ));
        // The count is clamped to 15.
        for _ in 0..20 {
            openers::start_open(&mut world, chest, 4.5, None);
        }
        assert_eq!(world.context_ref().block_entities.opener_count(chest), 21);
        assert_eq!(signal(&world, state, chest, Direction::North), 15);
        assert_eq!(direct_signal(&world, state, chest, Direction::Up), 15);
    }
}
