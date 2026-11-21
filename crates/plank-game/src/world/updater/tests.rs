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

// ---------------------------------------------------------------------------------------------
// The debug listener (M9 D30, spike S1)
// ---------------------------------------------------------------------------------------------

use super::{UpdateListener, neighbor_changed, update_neighbors_at};
use crate::world::{block_id, update_neighbours_on_block_set};

/// The positions a six-neighbour update of `source` reports (W E D U N S, without `skip`).
fn multi(source: BlockPos, skip: Option<Direction>) -> Vec<BlockPos> {
    UPDATE_ORDER
        .iter()
        .filter(|d| Some(**d) != skip)
        .map(|d| relative(source, *d))
        .collect()
}

/// The positions of the six shape updates around `changed` (W E N S D U, one run each).
fn shapes(changed: BlockPos) -> Vec<BlockPos> {
    UPDATE_SHAPE_ORDER
        .iter()
        .map(|d| relative(changed, *d))
        .collect()
}

fn collecting(world: &mut MemoryWorld) {
    world
        .context()
        .updater
        .set_listener(UpdateListener::Collect(Vec::new()));
}

fn trace(world: &mut MemoryWorld) -> Vec<BlockPos> {
    world.context().updater.take_trace()
}

/// Positions written `(x,y,z)`, as in the spike notes.
fn parse(text: &str) -> Vec<BlockPos> {
    text.split_whitespace()
        .map(|group| {
            let inner = group.trim_start_matches('(').trim_end_matches(')');
            let v: Vec<i32> = inner.split(',').map(|n| n.parse().unwrap()).collect();
            BlockPos::new(v[0], v[1], v[2])
        })
        .collect()
}

/// Paper's stream of one lever click (spike S1, `notes.txt`): lever (2, -60, -3), wire east of
/// it, lamp east of the wire (already lit).
const S1_LEVER_CLICK: &str = "(1,-60,-3) (3,-60,-3) (2,-61,-3) (2,-59,-3) (2,-60,-4) \
    (2,-60,-2) (2,-60,-3) (4,-60,-3) (3,-60,-4) (3,-60,-2) (3,-61,-3) (3,-59,-3) (2,-61,-3) \
    (4,-61,-3) (3,-62,-3) (3,-60,-3) (3,-61,-4) (3,-61,-2) (2,-60,-2) (4,-60,-2) (3,-61,-2) \
    (3,-59,-2) (3,-60,-3) (3,-60,-1) (3,-60,-3) (5,-60,-3) (4,-61,-3) (4,-59,-3) (4,-60,-4) \
    (4,-60,-2) (2,-60,-3) (4,-60,-3) (3,-61,-3) (3,-59,-3) (3,-60,-4) (3,-60,-2) (2,-59,-3) \
    (4,-59,-3) (3,-60,-3) (3,-58,-3) (3,-59,-4) (3,-59,-2) (2,-60,-4) (4,-60,-4) (3,-61,-4) \
    (3,-59,-4) (3,-60,-5) (3,-60,-3) (1,-60,-3) (3,-60,-3) (2,-61,-3) (2,-59,-3) (2,-60,-4) \
    (2,-60,-2) (1,-60,-3) (3,-60,-3) (2,-61,-3) (2,-59,-3) (2,-60,-4) (2,-60,-2) (1,-60,-3) \
    (3,-60,-3) (2,-60,-4) (2,-60,-2) (2,-61,-3) (2,-59,-3) (1,-60,-3) (3,-60,-3) (2,-61,-3) \
    (2,-59,-3) (2,-60,-4) (2,-60,-2) (1,-61,-3) (3,-61,-3) (2,-62,-3) (2,-60,-3) (2,-61,-4) \
    (2,-61,-2)";

const LEVER: BlockPos = BlockPos::new(2, -60, -3);
const WIRE: BlockPos = BlockPos::new(3, -60, -3);

/// A stand-in for the S1 wire: the first neighbour update it gets writes its new power with
/// flags 2 (six shape updates join the layer), then updates the neighbours of the seven
/// positions of its set in Java `HashSet` order at (3, -60, -3): below, south, east, itself,
/// above, north, west (S6 fixture line `set 3 -60 -3 1460235`).
#[derive(Debug)]
struct S1Wire;

impl BlockBehaviour for S1Wire {
    fn neighbor_changed(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        _: u32,
        _: bool,
    ) {
        if pos != WIRE || state == granite() {
            return;
        }
        world.set_block_default(pos, granite(), UpdateFlags::CLIENTS);
        let set = [
            Some(Direction::Down),
            Some(Direction::South),
            Some(Direction::East),
            None,
            Some(Direction::Up),
            Some(Direction::North),
            Some(Direction::West),
        ];
        for direction in set {
            let at = direction.map_or(pos, |d| relative(pos, d));
            update_neighbors_at(world, at, block_id(granite()), None);
        }
    }
}

/// S1: the listener reports each entry as it starts, a six-neighbour entry again in full when
/// it resumes after the nested layer, and a shape update the updated position: a lever click
/// reproduces Paper's 78 positions exactly.
#[test]
fn listener_reports_on_start_and_resume() {
    let mut world = MemoryWorld::with_behaviour(&S1Wire);
    world.put(LEVER, stone());
    world.put(WIRE, stone());
    collecting(&mut world);
    // `LeverBlock.pull`: the lever's state with flags 3, then its `updateNeighbours` (the
    // lever and the block it hangs on).
    world.set_block_default(LEVER, granite(), UpdateFlags::ALL);
    update_neighbors_at(&mut world, LEVER, block_id(granite()), None);
    update_neighbors_at(
        &mut world,
        relative(LEVER, Direction::Down),
        block_id(granite()),
        None,
    );
    let got = trace(&mut world);

    let mut expected = multi(LEVER, None);
    expected.extend(shapes(WIRE));
    for at in [
        relative(WIRE, Direction::Down),
        relative(WIRE, Direction::South),
        relative(WIRE, Direction::East),
        WIRE,
        relative(WIRE, Direction::Up),
        relative(WIRE, Direction::North),
        relative(WIRE, Direction::West),
    ] {
        expected.extend(multi(at, None));
    }
    // The lever's entry resumes after the wire's layer: reported again, all six.
    expected.extend(multi(LEVER, None));
    expected.extend(shapes(LEVER));
    expected.extend(multi(LEVER, None));
    expected.extend(multi(relative(LEVER, Direction::Down), None));
    assert_eq!(got, expected);
    assert_eq!(got, parse(S1_LEVER_CLICK));
    assert!(!world.context().updater.is_running());
}

/// S1: an RCON `/setblock` (flags 2, then `updateNeighboursOnBlockSet`) reports its six shape
/// updates, one run each, then the block's six-neighbour update.
#[test]
fn listener_reports_setblock_shapes_then_multi() {
    let mut world = MemoryWorld::new();
    collecting(&mut world);
    let pos = BlockPos::new(2, -60, 12);
    world.set_block_default(pos, stone(), UpdateFlags::CLIENTS);
    update_neighbours_on_block_set(&mut world, pos, 0);
    let mut expected = shapes(pos);
    expected.extend(multi(pos, None));
    assert_eq!(trace(&mut world), expected);
    // Taking the trace empties it; the listener keeps collecting.
    assert!(trace(&mut world).is_empty());
    assert!(world.context().updater.is_listening());
}

/// A stand-in for the S1 repeater E and its lamp: the repeater's `onPlace` (a state change)
/// gives the lamp in front a single neighbour update, the lamp lights with flags 2, then the
/// repeater updates the lamp's neighbours except itself (west).
#[derive(Debug)]
struct S1Repeater;

const REPEATER: BlockPos = BlockPos::new(3, -60, 12);
const LAMP: BlockPos = BlockPos::new(4, -60, 12);

impl BlockBehaviour for S1Repeater {
    fn on_place(&self, world: &mut dyn BlockWorld, _: u16, pos: BlockPos, _: u16, _: bool) {
        if pos == REPEATER {
            neighbor_changed(world, LAMP, block_id(granite()));
            update_neighbors_at(world, LAMP, block_id(granite()), Some(Direction::West));
        }
    }

    fn neighbor_changed(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        _: u32,
        _: bool,
    ) {
        if pos == LAMP && state != granite() {
            world.set_block_default(pos, granite(), UpdateFlags::CLIENTS);
        }
    }
}

/// S1: the stepped repeater tick's 18 events: the single update of the lamp, the lamp's shape
/// updates (nested in that run), the lamp's neighbours without the west face, then the
/// repeater's own shape updates.
#[test]
fn listener_reports_single_updates_and_skipped_faces() {
    let mut world = MemoryWorld::with_behaviour(&S1Repeater);
    world.put(REPEATER, stone());
    world.put(LAMP, stone());
    collecting(&mut world);
    world.set_block_default(REPEATER, granite(), UpdateFlags::CLIENTS);
    let mut expected = vec![LAMP];
    expected.extend(shapes(LAMP));
    expected.extend(multi(LAMP, Some(Direction::West)));
    expected.extend(shapes(REPEATER));
    let got = trace(&mut world);
    assert_eq!(got.len(), 18);
    assert_eq!(got, expected);
}

/// D30: the application's listener pushes one outbox record per position, in order with the
/// side effects around it; without a listener nothing is reported.
#[test]
fn listener_outbox_records_in_push_order() {
    let mut world = MemoryWorld::new();
    let pos = BlockPos::new(0, 64, 0);
    world.set_block_default(pos, stone(), UpdateFlags::ALL);
    assert!(world.context().events.events().is_empty());
    assert!(!world.context().updater.is_listening());

    world.context().updater.set_listener(UpdateListener::Outbox);
    world
        .context()
        .events
        .push(WorldEvent::ChainedUpdatesCapped { pos });
    world.set_block_default(pos, granite(), UpdateFlags::ALL);
    let events: Vec<WorldEvent> = world.context().events.drain().collect();
    let mut expected = vec![WorldEvent::ChainedUpdatesCapped { pos }];
    expected.extend(
        multi(pos, None)
            .into_iter()
            .chain(shapes(pos))
            .map(|pos| WorldEvent::NeighborUpdate { pos }),
    );
    assert_eq!(events, expected);
    assert!(world.context().updater.take_trace().is_empty());

    world.context().updater.set_listener(UpdateListener::Off);
    world.set_block_default(pos, stone(), UpdateFlags::ALL);
    assert!(world.context().events.events().is_empty());
}

/// Updates dropped by the chained-update cap are never reported.
#[test]
fn listener_skips_dropped_updates() {
    let mut world = line_world(Some(10));
    collecting(&mut world);
    world.set_block_default(O, granite(), UpdateFlags::ALL);
    let o1 = BlockPos::new(1, O.y, O.z);
    let o2 = BlockPos::new(2, O.y, O.z);
    // O's neighbour update (its own run), O's west shape update (a run), then the run of its
    // east shape update: O+1 turns to granite and offers six shape updates; the second, O+2,
    // turns too and only three of its six fit under the cap of ten; then O+1's last four.
    // Finally O's other four shape updates, each a run.
    let mut expected = multi(O, None);
    expected.push(shapes(O)[0]);
    expected.push(o1);
    expected.extend(&shapes(o1)[..2]);
    expected.extend(&shapes(o2)[..3]);
    expected.extend(&shapes(o1)[2..]);
    expected.extend(&shapes(O)[2..]);
    assert_eq!(trace(&mut world), expected);
}
