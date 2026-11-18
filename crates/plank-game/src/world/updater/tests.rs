//! Order traces of the neighbour updater against hand-derived vanilla expectations.

use std::sync::Mutex;

use plank_data::blocks::default_state;
use plank_types::BlockPos;

use crate::blocks::{BlockBehaviour, ShapeUpdate};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction, UPDATE_ORDER, UPDATE_SHAPE_ORDER, relative};

fn stone() -> u16 {
    default_state("minecraft:stone").unwrap()
}

fn granite() -> u16 {
    default_state("minecraft:granite").unwrap()
}

const O: BlockPos = BlockPos::new(0, 64, 0);

/// Records neighbour and shape updates. The neighbour update of `trigger` replaces it with
/// granite (flags 3) once, starting a cascade inside the run.
#[derive(Debug)]
struct Cascade {
    trace: Mutex<Vec<String>>,
    trigger: BlockPos,
}

impl BlockBehaviour for Cascade {
    fn update_shape(&self, _: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        self.trace
            .lock()
            .unwrap()
            .push(format!("shape {}", update.pos));
        update.state
    }

    fn neighbor_changed(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        _: u32,
        _: bool,
    ) {
        self.trace.lock().unwrap().push(format!("neighbor {pos}"));
        if pos == self.trigger && state != granite() {
            world.set_block_default(pos, granite(), UpdateFlags::ALL);
        }
    }
}

fn expected_neighbors(center: BlockPos, order: &[Direction], kind: &str) -> Vec<String> {
    order
        .iter()
        .map(|d| format!("{kind} {}", relative(center, *d)))
        .collect()
}

#[test]
fn updater_runs_cascade_before_second_neighbour() {
    let w = relative(O, Direction::West);
    let behaviour: &'static Cascade = Box::leak(Box::new(Cascade {
        trace: Mutex::new(Vec::new()),
        trigger: w,
    }));
    let mut world = MemoryWorld::with_behaviour(behaviour);
    world.put(w, stone());
    world.set_block_default(O, stone(), UpdateFlags::ALL);
    let trace = behaviour.trace.lock().unwrap().clone();

    // O's neighbour update reaches W first; W changes (flags 3), so its own six neighbour
    // updates and six shape updates run before O's neighbour update moves on to E.
    let mut expected = vec![format!("neighbor {w}")];
    expected.extend(expected_neighbors(w, &UPDATE_ORDER, "neighbor"));
    expected.extend(expected_neighbors(w, &UPDATE_SHAPE_ORDER, "shape"));
    expected.extend(expected_neighbors(O, &UPDATE_ORDER[1..], "neighbor"));
    // Then O's own shape updates, each a run of its own.
    expected.extend(expected_neighbors(O, &UPDATE_SHAPE_ORDER, "shape"));
    assert_eq!(trace, expected);
    assert_eq!(world.state(w), granite());
    assert!(!world.context().updater.is_running());
}

#[test]
fn skipped_direction_is_not_updated() {
    let behaviour: &'static Cascade = Box::leak(Box::new(Cascade {
        trace: Mutex::new(Vec::new()),
        trigger: BlockPos::new(99, 99, 99),
    }));
    let mut world = MemoryWorld::with_behaviour(behaviour);
    for skip in [Direction::West, Direction::Down, Direction::South] {
        super::update_neighbors_at(&mut world, O, 1, Some(skip));
        let trace: Vec<String> = std::mem::take(&mut *behaviour.trace.lock().unwrap());
        let order: Vec<Direction> = UPDATE_ORDER.into_iter().filter(|d| *d != skip).collect();
        assert_eq!(trace, expected_neighbors(O, &order, "neighbor"));
    }
}

/// Turns stone east of `O` into granite when its west neighbour changed: a chain that walks
/// east one block per shape update.
#[derive(Debug)]
struct EastChain;

impl BlockBehaviour for EastChain {
    fn update_shape(&self, _: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        let on_line = update.pos.y == O.y && update.pos.z == O.z && update.pos.x > O.x;
        if on_line && update.direction == Direction::West && update.state == stone() {
            granite()
        } else {
            update.state
        }
    }
}

fn line_world(max_chained: Option<i32>) -> MemoryWorld {
    let mut world = MemoryWorld::with_behaviour(&EastChain);
    if let Some(max) = max_chained {
        world.set_max_chained_updates(max);
    }
    for x in 1..=600 {
        world.put(BlockPos::new(x, O.y, O.z), stone());
    }
    world
}

fn granite_count(world: &MemoryWorld) -> i32 {
    (1..=600)
        .take_while(|x| world.state(BlockPos::new(*x, O.y, O.z)) == granite())
        .count()
        .try_into()
        .unwrap()
}

#[test]
fn limit_512_stops_recursion() {
    let mut world = line_world(None);
    world.set_block_default(O, granite(), UpdateFlags::ALL);
    // O+1 is set with limit 511, O+k with 512 − k; O+512 is set with limit 0 and updates no
    // neighbour, so O+513 stays stone.
    assert_eq!(granite_count(&world), 512);
    assert_eq!(world.state(BlockPos::new(513, O.y, O.z)), stone());
    assert!(world.context().events.events().is_empty());
}

#[test]
fn chained_cap_drops_and_logs_once() {
    let mut world = line_world(Some(10));
    world.set_block_default(O, granite(), UpdateFlags::ALL);
    // The run starts with O+1's shape update (count 1). O+1 adds its six (2..7), O+2 adds
    // three more (8..10); the 11th update, O+2's south neighbour, is the first dropped, and
    // O+3 changes but adds nothing.
    assert_eq!(granite_count(&world), 3);
    let first_skipped = relative(BlockPos::new(2, O.y, O.z), Direction::South);
    assert_eq!(
        world.context().events.events(),
        [WorldEvent::ChainedUpdatesCapped { pos: first_skipped }]
    );
    // The next run starts from zero again.
    world.context().events.drain();
    world.set_block_default(BlockPos::new(0, O.y + 5, 0), stone(), UpdateFlags::ALL);
    assert!(world.context().events.events().is_empty());
}
