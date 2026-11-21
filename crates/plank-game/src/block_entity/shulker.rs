//! The shulker box lid ticker (M9b design D35; package ST): progress 0.1 per tick with
//! vanilla's neighbour updates when the lid starts to open, is fully open, starts to close and
//! is fully closed, replacing M9's game-time derivation.
//!
//! The lid ([`ShulkerLid`]) lives in the shulker box's live entry; its block event
//! ([`crate::container::openers::trigger_event`]) starts it opening or closing, and the ticker
//! (`ShulkerBoxBlockEntity.updateAnimation`) moves it: [`ShulkerLid::advance`], the
//! neighbour updates when it starts to move, [`ShulkerLid::settle`], the neighbour updates when
//! it gets to its end. The neighbour updates are `doNeighborUpdates`: shape updates of the six
//! neighbours (flags 3), then six-neighbour updates from the box. The lid stays in the store
//! while they run, so a neighbour that asks whether the box conducts (closed lids only) sees
//! the lid as it is. A shulker box that is not live has a closed lid (lids are transient), so
//! the ticker decodes nothing. Pushing entities out of the lid's way is M10.

use plank_types::BlockPos;

use super::Live;
use crate::blocks::shape_update::update_neighbour_shapes;
use crate::container::openers::ShulkerLid;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::{BlockWorld, block_id, updater};

/// The live lid of the shulker box at `pos`, if it is decoded.
fn lid_mut(world: &mut dyn BlockWorld, pos: BlockPos) -> Option<&mut ShulkerLid> {
    world
        .context()
        .block_entities
        .get_mut(pos)
        .and_then(Live::lid_mut)
}

/// `doNeighborUpdates`: shape updates of the six neighbours with the box's `state` (flags 3),
/// then six-neighbour updates from it.
fn neighbor_updates(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    update_neighbour_shapes(world, state, pos, UpdateFlags::ALL, UPDATE_LIMIT);
    updater::update_neighbors_at(world, pos, block_id(state), None);
}

/// The ticker of shulker boxes (see the module documentation).
pub fn ticker(world: &mut dyn BlockWorld, pos: BlockPos) {
    let state = world.state(pos);
    if lid_mut(world, pos).is_some_and(ShulkerLid::advance) {
        neighbor_updates(world, pos, state);
    }
    if lid_mut(world, pos).is_some_and(ShulkerLid::settle) {
        neighbor_updates(world, pos, state);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use plank_world::BlockEntity;

    use super::*;
    use crate::block_entity::ensure;
    use crate::blocks::{BlockBehaviour, ShapeUpdate};
    use crate::container::openers::{self, AnimationStatus};
    use crate::redstone::signal::is_conductor;
    use crate::world::memory::MemoryWorld;

    const POS: BlockPos = BlockPos::new(0, 64, 0);

    /// Records the shape updates and neighbour updates every block gets.
    #[derive(Debug, Default)]
    struct Heard {
        shapes: Mutex<Vec<BlockPos>>,
        neighbors: Mutex<Vec<BlockPos>>,
    }

    impl Heard {
        /// How many shape and neighbour updates arrived since the last call.
        fn take(&self) -> (usize, usize) {
            let shapes = std::mem::take(&mut *self.shapes.lock().unwrap()).len();
            let neighbors = std::mem::take(&mut *self.neighbors.lock().unwrap()).len();
            (shapes, neighbors)
        }
    }

    impl BlockBehaviour for Heard {
        fn update_shape(&self, _: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
            self.shapes.lock().unwrap().push(update.pos);
            update.state
        }

        fn neighbor_changed(&self, _: &mut dyn BlockWorld, _: u16, pos: BlockPos, _: u32, _: bool) {
            self.neighbors.lock().unwrap().push(pos);
        }
    }

    fn lid(world: &MemoryWorld) -> ShulkerLid {
        *world.context_ref().block_entities.shulker_lid(POS).unwrap()
    }

    /// Runs the ticker `ticks` times; the ticks (1-based) that sent `doNeighborUpdates`.
    fn run(world: &mut MemoryWorld, heard: &Heard, ticks: usize) -> Vec<usize> {
        let mut updated = Vec::new();
        for tick in 1..=ticks {
            ticker(world, POS);
            match heard.take() {
                (0, 0) => {}
                (6, 6) => updated.push(tick),
                other => panic!("tick {tick}: {other:?} updates"),
            }
        }
        updated
    }

    /// D35: the lid moves only once its block event ran (the count from `startOpen` alone
    /// leaves it closed), 0.1 per tick; `doNeighborUpdates` (six shape updates, then six
    /// neighbour updates) comes when it starts to open, is open, starts to close and is closed;
    /// the box conducts only while the lid is closed. A box that is not live decodes nothing
    /// and does nothing.
    #[test]
    fn shulker_lid_ticker_updates() {
        let heard: &'static Heard = Box::leak(Box::default());
        let mut world = MemoryWorld::with_behaviour(heard);
        let shulker = plank_data::blocks::block("minecraft:shulker_box")
            .unwrap()
            .state_with(&[("facing", "up")])
            .unwrap();
        world.put(POS, shulker);
        let kind = plank_world::expected_block_entity(shulker).unwrap();
        world.put_block_entity(POS, BlockEntity::new_at(kind, 0, 64, 0).unwrap());
        // Not live: nothing, and nothing decoded.
        ticker(&mut world, POS);
        assert!(world.context_ref().block_entities.get(POS).is_none());
        assert_eq!(heard.take(), (0, 0));

        ensure(&mut world, POS).unwrap();
        openers::start_open(&mut world, POS, 4.5);
        assert_eq!(run(&mut world, heard, 3), Vec::<usize>::new());
        assert!(is_conductor(&world, shulker, POS), "the event has not run");
        assert!(openers::trigger_event(&mut world, shulker, POS, 1, 1));
        assert!(!is_conductor(&world, shulker, POS));
        assert_eq!(run(&mut world, heard, 12), [1, 10]);
        assert_eq!(lid(&world).status(), AnimationStatus::Opened);
        assert!((lid(&world).progress() - 1.0).abs() < f32::EPSILON);

        openers::stop_open(&mut world, POS);
        assert!(openers::trigger_event(&mut world, shulker, POS, 1, 0));
        let updated = run(&mut world, heard, 12);
        assert_eq!(updated, [1, 10]);
        assert_eq!(lid(&world).status(), AnimationStatus::Closed);
        assert!(is_conductor(&world, shulker, POS));
    }
}
