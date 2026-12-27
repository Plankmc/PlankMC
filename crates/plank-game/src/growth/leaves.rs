//! Leaf decay (design D16; package DC, GR §1.7): a random tick of a decaying state (distance
//! 7, not persistent; [`decaying`]) drops the loot table
//! ([`crate::world::events::WorldEvent::DropResources`], evaluated by the application with the
//! level random) and removes the block (`removeBlock`, flags 3: a waterlogged leaf leaves its
//! water source). Only the decaying states tick at random (the probe's per-state
//! `random_ticks`); the distance itself is M9's scheduled tick. Paper's `LeavesDecayEvent` is
//! not modelled (D2).

use plank_types::BlockPos;

use crate::blocks::families::state::{get_bool, get_int};
use crate::world::events::WorldEvent;
use crate::world::random::SimpleRandom;
use crate::world::{BlockWorld, remove_block};

/// The distance at which leaves are too far from a log (`LeavesBlock.DECAY_DISTANCE`).
pub const DECAY_DISTANCE: i32 = 7;

/// `LeavesBlock.decaying`: not persistent and at distance 7.
pub fn decaying(state: u16) -> bool {
    !get_bool(state, "persistent") && get_int(state, "distance") == Some(DECAY_DISTANCE)
}

/// The random tick of leaves; see the module documentation.
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    let _ = random;
    if !decaying(state) {
        return;
    }
    let record = WorldEvent::drop_resources(world, pos, state, None);
    world.context().events.push(record);
    remove_block(world, pos, false);
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::blocks::families::state::with_int;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    const P: BlockPos = BlockPos::new(8, 70, 8);

    /// Every state of every leaves block: only distance 7 without `persistent` decays, with
    /// its loot (the removed state, no block entity, no breaker) before the removal, flags 3
    /// (the change is sent, the neighbours hear it); a waterlogged leaf leaves water. The
    /// random is not drawn.
    #[test]
    fn leaves_decay_only_7_non_persistent_with_loot() {
        let leaves = [
            "oak_leaves",
            "spruce_leaves",
            "birch_leaves",
            "jungle_leaves",
            "acacia_leaves",
            "cherry_leaves",
            "dark_oak_leaves",
            "pale_oak_leaves",
            "mangrove_leaves",
            "azalea_leaves",
            "flowering_azalea_leaves",
        ];
        let mut checked = 0;
        for name in leaves {
            let leaf = block(&format!("minecraft:{name}")).unwrap();
            let count = u16::try_from(leaf.state_count()).unwrap();
            for state in leaf.first_state..leaf.first_state + count {
                let mut world = MemoryWorld::new();
                world.put(P, state);
                let mut random = SimpleRandom::new(9);
                let before = random.clone();
                random_tick(&mut world, state, P, &mut random);
                assert_eq!(random, before);
                let events: Vec<WorldEvent> = world.context().events.drain().collect();
                let drops: Vec<&WorldEvent> = events
                    .iter()
                    .filter(|e| matches!(e, WorldEvent::DropResources { .. }))
                    .collect();
                let distance = get_int(state, "distance").unwrap();
                let persistent = get_bool(state, "persistent");
                if distance == 7 && !persistent {
                    assert_eq!(
                        drops,
                        [&WorldEvent::DropResources {
                            pos: P,
                            state,
                            block_entity: None,
                            breaker: None,
                            around: crate::loot::eval::Neighbours::at(&world, P),
                        }],
                        "{name} {state} drops its loot once"
                    );
                    let left = if get_bool(state, "waterlogged") {
                        s("water")
                    } else {
                        0
                    };
                    assert_eq!(world.state(P), left, "{name} {state} is removed");
                    assert_eq!(world.changed(), &[P]);
                    checked += 1;
                } else {
                    assert!(drops.is_empty(), "{name} {state} keeps its loot");
                    assert_eq!(world.state(P), state, "{name} {state} stays");
                    assert!(world.changed().is_empty());
                }
            }
        }
        assert_eq!(
            checked,
            leaves.len() * 2,
            "two decaying states per leaves block"
        );
        // A decaying leaf's neighbours hear it go (flags 3): a leaf beside it re-checks its
        // distance on the next tick.
        let mut world = MemoryWorld::new();
        let decaying_leaf = with_int(s("oak_leaves"), "distance", 7);
        world.put(P, decaying_leaf);
        let beside = BlockPos::new(9, 70, 8);
        world.put(beside, with_int(s("oak_leaves"), "distance", 6));
        random_tick(&mut world, decaying_leaf, P, &mut SimpleRandom::new(1));
        assert_eq!(world.state(P), 0);
        let leaves_id = crate::world::block_id(decaying_leaf);
        assert!(
            world
                .ticks(beside)
                .unwrap()
                .blocks
                .scheduled()
                .iter()
                .any(|tick| tick.pos == beside && tick.kind == leaves_id),
            "the shape update from the removal schedules the neighbour's distance tick"
        );
    }
}
