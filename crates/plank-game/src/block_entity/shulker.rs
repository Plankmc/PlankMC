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
//! the ticker decodes nothing.
//!
//! An opening lid pushes the entities in its way (`moveCollidedEntities`, M10 design D40): the
//! slab the lid swept this tick (`Shulker.getProgressDeltaAabb` with half the progress, from
//! the box's bottom centre towards its facing) finds the entities in the index's order, and
//! each one whose push reaction is not "ignore" moves (`Entity.move` with the shulker box
//! mover) by the slab's size plus 0.01 along the facing; a player's move is a request to the
//! application.

use plank_types::BlockPos;

use plank_data::shapes::Aabb;
use plank_types::Vec3;

use super::Live;
use crate::blocks::families::state::get_dir;
use crate::blocks::shape_update::update_neighbour_shapes;
use crate::container::openers::{AnimationStatus, ShulkerLid};
use crate::entity::physics::movement::MoverType;
use crate::piston::entities::{ignores_push, move_entry};
use crate::world::Direction;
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
    let before = lid_mut(world, pos).map(|lid| (lid.status(), lid.progress()));
    if lid_mut(world, pos).is_some_and(ShulkerLid::advance) {
        neighbor_updates(world, pos, state);
    }
    if lid_mut(world, pos).is_some_and(ShulkerLid::settle) {
        neighbor_updates(world, pos, state);
    }
    if let Some((AnimationStatus::Opening, old)) = before
        && let Some(new) = lid_mut(world, pos).map(|lid| lid.progress())
    {
        move_collided_entities(world, pos, state, old, new);
    }
}

/// A direction's unit step.
const fn step(direction: Direction) -> [f64; 3] {
    match direction {
        Direction::Down => [0.0, -1.0, 0.0],
        Direction::Up => [0.0, 1.0, 0.0],
        Direction::North => [0.0, 0.0, -1.0],
        Direction::South => [0.0, 0.0, 1.0],
        Direction::West => [-1.0, 0.0, 0.0],
        Direction::East => [1.0, 0.0, 0.0],
    }
}

/// `Shulker.getProgressDeltaAabb(1, direction, old, new, bottom_centre)`: the unit box at
/// `bottom_centre`, stretched towards `direction` by the larger peek and cut back by one block
/// plus the smaller one.
pub fn progress_delta_aabb(direction: Direction, old: f32, new: f32, bottom_centre: Vec3) -> Aabb {
    let (max, min) = (f64::from(old.max(new)), f64::from(old.min(new)));
    let step = step(direction);
    let mut aabb: Aabb = [-0.5, 0.0, -0.5, 0.5, 1.0, 0.5];
    for axis in 0..3 {
        // `expandTowards(step × max)`, then `contract(−step × (1 + min))`.
        let grow = step[axis] * max;
        if grow < 0.0 {
            aabb[axis] += grow;
        } else {
            aabb[axis + 3] += grow;
        }
        let cut = -step[axis] * (1.0 + min);
        if cut < 0.0 {
            aabb[axis] -= cut;
        } else {
            aabb[axis + 3] -= cut;
        }
    }
    let centre = [bottom_centre.x, bottom_centre.y, bottom_centre.z];
    for axis in 0..3 {
        aabb[axis] += centre[axis];
        aabb[axis + 3] += centre[axis];
    }
    aabb
}

/// `ShulkerBoxBlockEntity.moveCollidedEntities`: the entities in the slab the lid swept from
/// `old` to `new` progress move out of its way (see the module documentation).
fn move_collided_entities(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    old: f32,
    new: f32,
) {
    let Some(direction) = get_dir(state, "facing") else {
        return;
    };
    let bottom_centre = Vec3::new(
        f64::from(pos.x) + 0.5,
        f64::from(pos.y),
        f64::from(pos.z) + 0.5,
    );
    let aabb = progress_delta_aabb(direction, 0.5 * old, 0.5 * new, bottom_centre);
    let entries = world.context_ref().entities.query(&aabb, |_| true);
    let s = step(direction);
    let delta = Vec3::new(
        (aabb[3] - aabb[0] + 0.01) * s[0],
        (aabb[4] - aabb[1] + 0.01) * s[1],
        (aabb[5] - aabb[2] + 0.01) * s[2],
    );
    for entry in entries {
        if !ignores_push(world.as_dyn(), entry) {
            move_entry(world, entry, MoverType::ShulkerBox, delta);
        }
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
    use crate::entity::events::EntityEvent;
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
        openers::start_open(&mut world, POS, 4.5, None);
        assert_eq!(run(&mut world, heard, 3), Vec::<usize>::new());
        assert!(is_conductor(&world, shulker, POS), "the event has not run");
        assert!(openers::trigger_event(&mut world, shulker, POS, 1, 1));
        assert!(!is_conductor(&world, shulker, POS));
        assert_eq!(run(&mut world, heard, 12), [1, 10]);
        assert_eq!(lid(&world).status(), AnimationStatus::Opened);
        assert!((lid(&world).progress() - 1.0).abs() < f32::EPSILON);

        openers::stop_open(&mut world, POS, None);
        assert!(openers::trigger_event(&mut world, shulker, POS, 1, 0));
        let updated = run(&mut world, heard, 12);
        assert_eq!(updated, [1, 10]);
        assert_eq!(lid(&world).status(), AnimationStatus::Closed);
        assert!(is_conductor(&world, shulker, POS));
    }

    /// D40: an opening lid pushes an item resting on the box up by the swept slab plus 0.01
    /// each tick (half the progress: 0.05 a tick), and asks the application to move a player;
    /// a closing lid pushes nothing.
    #[test]
    fn shulker_lid_push() {
        let aabb = progress_delta_aabb(Direction::Up, 0.0, 0.05, Vec3::new(0.5, 64.0, 0.5));
        let expected = [0.0, 65.0, 0.0, 1.0, 65.05, 1.0];
        for (a, e) in aabb.iter().zip(expected) {
            assert!((a - e).abs() < 1e-6, "{aabb:?}");
        }
        let mut world = MemoryWorld::new();
        let shulker = plank_data::blocks::block("minecraft:shulker_box")
            .unwrap()
            .state_with(&[("facing", "up")])
            .unwrap();
        world.put(POS, shulker);
        let kind = plank_world::expected_block_entity(shulker).unwrap();
        world.put_block_entity(POS, BlockEntity::new_at(kind, 0, 64, 0).unwrap());
        ensure(&mut world, POS).unwrap();
        let item = crate::redstone::plate::tests::item_at(&mut world, Vec3::new(0.5, 65.0, 0.5));
        world.add_player(crate::world::PlayerFacts::standing(
            8,
            Vec3::new(0.2, 65.0, 0.2),
        ));
        openers::start_open(&mut world, POS, 4.5, None);
        assert!(openers::trigger_event(&mut world, shulker, POS, 1, 1));
        ticker(&mut world, POS);
        let y = world.context_ref().entities.get(item).unwrap().base.pos.y;
        assert!((y - 65.06).abs() < 1e-6, "{y}");
        let moves: Vec<Vec3> = world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .filter_map(|e| match e {
                EntityEvent::PlayerMove {
                    target: 8,
                    mover: MoverType::ShulkerBox,
                    delta,
                } => Some(*delta),
                _ => None,
            })
            .collect();
        assert_eq!(moves.len(), 1);
        assert!((moves[0].y - 0.06).abs() < 1e-6);
        // Open, then closing: no more pushes.
        for _ in 0..12 {
            ticker(&mut world, POS);
        }
        let open_y = world.context_ref().entities.get(item).unwrap().base.pos.y;
        // Pushed whenever the slab reaches it (0.05 a tick against 0.06 a push): 9 pushes in 10
        // ticks, the seventh missing it.
        assert!((open_y - 65.54).abs() < 1e-6, "{open_y}");
        openers::stop_open(&mut world, POS, None);
        assert!(openers::trigger_event(&mut world, shulker, POS, 1, 0));
        for _ in 0..12 {
            ticker(&mut world, POS);
        }
        let closed_y = world.context_ref().entities.get(item).unwrap().base.pos.y;
        assert!((closed_y - open_y).abs() < 1e-9);
    }
}
