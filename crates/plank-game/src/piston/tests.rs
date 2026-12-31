//! Piston behaviour tick by tick on [`MemoryWorld`] (M9 design §3 R6): power, the events, the
//! move's writes against spikes S3/S4, the vacated map's order, the moving piston, the head.

use std::sync::Mutex;

use plank_data::blocks::block_of_state;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};
use plank_world::BlockEntity;

use super::moving::{self, MovingPiston};
use super::{base, head, resolver};
use crate::blocks::families::state::get_bool;
use crate::blocks::{BlockBehaviour, ShapeUpdate, vanilla};
use crate::interaction::place_context::Placer;
use crate::redstone::interact::testing::{s, set, sw};
use crate::util::java_hash::BlockPosMap;
use crate::world::block_events::{BlockEventRecord, BlockEvents};
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::game_event::{GameEvent, block_center};
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, Direction, block_id};

/// The piston lanes' height in spike S3 (floating: slime finds nothing to stick to).
const Y: i32 = -57;

fn at(x: i32, z: i32) -> BlockPos {
    BlockPos::new(x, Y, z)
}

/// A state as the spike captures print it: the name without its namespace, then every
/// property in name order.
fn render(state: u16) -> String {
    let block = block_of_state(state).unwrap();
    let name = block.name.trim_start_matches("minecraft:");
    let properties = block.property_values(state).unwrap();
    if properties.is_empty() {
        return name.to_owned();
    }
    let list: Vec<String> = properties.iter().map(|(k, v)| format!("{k}={v}")).collect();
    format!("{name}[{}]", list.join(","))
}

fn pos_text(pos: BlockPos) -> String {
    format!("({}, {}, {})", pos.x, pos.y, pos.z)
}

/// A world with random ticks off, read the way a client sees it.
struct Scene {
    world: MemoryWorld,
    seen: usize,
}

impl Scene {
    fn new() -> Self {
        let mut world = MemoryWorld::new();
        world.context().rules.random_tick_speed = 0;
        Self { world, seen: 0 }
    }

    /// The broadcast of the positions queued for clients since the last call: each once, in
    /// position order, in its state now.
    fn broadcast(&mut self) -> Vec<String> {
        let mut positions = self.world.changed()[self.seen..].to_vec();
        self.seen = self.world.changed().len();
        positions.sort_by_key(|p| (p.x, p.y, p.z));
        positions.dedup();
        positions
            .into_iter()
            .map(|p| format!("{} {}", pos_text(p), render(self.world.state(p))))
            .collect()
    }

    /// The sounds and block events pushed since the last call, in order (the outbox is
    /// emptied).
    fn packets(&mut self) -> Vec<String> {
        self.world
            .context()
            .events
            .drain()
            .filter_map(|event| match event {
                WorldEvent::Sound { sound, volume, .. } => Some(format!(
                    "sound {} volume {volume}",
                    crate::redstone::interact::testing::sound_name(sound)
                )),
                WorldEvent::BlockEvent { pos, block, b0, b1 } => Some(format!(
                    "block_event {} {b0} {b1} {}",
                    pos_text(pos),
                    plank_data::blocks::BLOCKS[usize::try_from(block).unwrap()]
                        .name
                        .trim_start_matches("minecraft:")
                )),
                _ => None,
            })
            .collect()
    }

    /// One tick: its sounds and block events, then the broadcast that follows it.
    fn step(&mut self) -> (Vec<String>, Vec<String>) {
        self.world.step(1);
        (self.packets(), self.broadcast())
    }

    /// A `/setblock` (non-strict): flags 3, its broadcast and outbox flushed.
    fn command(&mut self, pos: BlockPos, state: u16) {
        set(&mut self.world, pos, state);
        self.packets();
        self.broadcast();
    }

    fn queued(&self) -> Vec<BlockEventRecord> {
        self.world.context_ref().block_events.records().to_vec()
    }
}

fn piston_east(sticky: bool) -> u16 {
    let name = if sticky { "sticky_piston" } else { "piston" };
    sw(name, &[("facing", "east")])
}

fn record(pos: BlockPos, state: u16, b0: i32) -> BlockEventRecord {
    BlockEventRecord {
        pos,
        block: block_id(state),
        b0,
        b1: 5,
    }
}

fn no_packets() -> (Vec<String>, Vec<String>) {
    (Vec::new(), Vec::new())
}

fn lines(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

// ---------------------------------------------------------------------------------------------
// Power and the events
// ---------------------------------------------------------------------------------------------

#[test]
fn quasi_connectivity_budding() {
    let mut scene = Scene::new();
    let piston = at(0, 0);
    scene.world.put(piston, piston_east(false));
    // A redstone block two above powers the block above the piston: the piston would extend,
    // but nothing updated it.
    scene.command(BlockPos::new(0, Y + 2, 0), s("redstone_block"));
    assert!(base::neighbor_signal(&scene.world, piston, Direction::East));
    assert!(scene.queued().is_empty());
    scene.step();
    assert!(!get_bool(scene.world.state(piston), "extended"));
    // Any update of the piston wakes it.
    scene.command(at(0, -1), s("stone"));
    assert_eq!(scene.queued(), [record(piston, piston_east(false), 0)]);
    scene.step();
    assert!(get_bool(scene.world.state(piston), "extended"));

    // Power in front does not count; the block above's front neighbour does.
    let mut scene = Scene::new();
    scene.world.put(piston, piston_east(false));
    scene.world.put(at(1, 0), s("redstone_block"));
    assert!(!base::neighbor_signal(
        &scene.world,
        piston,
        Direction::East
    ));
    scene
        .world
        .put(BlockPos::new(1, Y + 1, 0), s("redstone_block"));
    assert!(base::neighbor_signal(&scene.world, piston, Direction::East));
    // A source below the block above is the piston itself: the piston gives no signal.
    let mut scene = Scene::new();
    let up = sw("piston", &[("facing", "up")]);
    scene.world.put(piston, up);
    scene
        .world
        .put(BlockPos::new(0, Y + 1, 0), s("redstone_block"));
    assert!(!base::neighbor_signal(&scene.world, piston, Direction::Up));
}

/// Between the two neighbour scans, the piston's own cell is asked for a signal
/// downwards: a source sitting in that cell powers the piston even when no neighbour
/// does (a real piston block emits nothing itself, so this pins the middle test's
/// place in the sequence only).
#[test]
fn pinned_neighbor_signal_source_at_the_piston_cell() {
    let mut scene = Scene::new();
    let piston = at(0, 0);
    scene.world.put(piston, s("redstone_block"));
    assert!(base::neighbor_signal(&scene.world, piston, Direction::East));

    let scene = Scene::new();
    assert!(!base::neighbor_signal(
        &scene.world,
        piston,
        Direction::East
    ));
}

#[test]
fn events_0_1_2_and_handling_tick() {
    let mut scene = Scene::new();
    let piston = at(0, 0);
    let power = at(-1, 0);
    let sticky = piston_east(true);
    scene.world.put(piston, sticky);
    scene.world.put(at(1, 0), s("stone"));

    // On: event 0. Off once the move landed: event 1.
    scene.command(power, s("redstone_block"));
    assert_eq!(scene.queued(), [record(piston, sticky, 0)]);
    for _ in 0..3 {
        scene.step();
    }
    scene.command(power, 0);
    assert_eq!(scene.queued(), [record(piston, sticky, 1)]);
    for _ in 0..3 {
        scene.step();
    }
    assert_eq!(scene.world.state(at(1, 0)), s("stone"));

    // Off in the tick the extension started: the arm two ahead is still moving out (previous
    // progress 0, ticked this game tick): event 2.
    scene.command(power, s("redstone_block"));
    scene.step();
    let arm = moving::get(&mut scene.world, at(2, 0)).unwrap();
    assert_eq!((arm.previous_progress, arm.progress), (0.0, 0.5));
    assert_eq!(arm.last_ticked, scene.world.game_time());
    scene.command(power, 0);
    assert_eq!(scene.queued(), [record(piston, sticky, 2)]);
    for _ in 0..4 {
        scene.step();
    }

    // The arm at previous progress 0.5, ticked in an earlier game tick: event 1 outside the
    // level's tick handling, 2 inside it (block ticks to block events). The zero-tick
    // retraction above left the stone two ahead: put it back in front.
    assert_eq!(scene.world.state(at(2, 0)), s("stone"));
    scene.world.put(at(2, 0), 0);
    scene.world.put(at(1, 0), s("stone"));
    scene.command(power, s("redstone_block"));
    scene.step();
    scene.step();
    let time = scene.world.game_time();
    scene.world.set_game_time(time + 1);
    scene.world.put(power, 0);
    let state = scene.world.state(piston);
    base::check_if_extend(&mut scene.world, state, piston);
    assert_eq!(scene.queued(), [record(piston, sticky, 1)]);
    scene.world.context().block_events = BlockEvents::default();
    scene.world.context().handling_tick = true;
    base::check_if_extend(&mut scene.world, state, piston);
    assert_eq!(scene.queued(), [record(piston, sticky, 2)]);
    scene.world.context().handling_tick = false;
}

#[test]
fn on_place_only_for_a_new_piston_without_a_block_entity() {
    let mut scene = Scene::new();
    let piston = at(0, 0);
    let placed = piston_east(false);
    scene.world.put(piston, placed);
    scene.world.put(at(1, 0), s("stone"));
    scene.command(at(-1, 0), s("redstone_block"));
    scene.world.context().block_events = BlockEvents::default();
    // A state change of the same piston block queues nothing, though it is powered.
    base::on_place(&mut scene.world, placed, piston, placed, false);
    assert!(scene.queued().is_empty());
    // A genuinely new piston with no block entity at its position queues event 0.
    base::on_place(&mut scene.world, placed, piston, 0, false);
    assert_eq!(scene.queued(), [record(piston, placed, 0)]);
    scene.world.context().block_events = BlockEvents::default();
    // With a block entity at its position, even a new block queues nothing.
    scene
        .world
        .put(piston, super::moving_state(Direction::East, false));
    moving::create(
        &mut scene.world,
        piston,
        MovingPiston::new(s("stone"), Direction::East, true, false),
    );
    assert!(scene.world.block_entity(piston).is_some());
    base::on_place(&mut scene.world, placed, piston, 0, false);
    assert!(scene.queued().is_empty());
}

#[test]
fn powered_retraction_and_unpowered_extension_do_nothing() {
    // Power on and off before the block events: the extension finds the piston unpowered.
    let mut scene = Scene::new();
    let piston = at(0, 0);
    scene.world.put(piston, piston_east(false));
    scene.world.put(at(1, 0), s("stone"));
    scene.command(at(-1, 0), s("redstone_block"));
    scene.command(at(-1, 0), 0);
    assert_eq!(scene.queued(), [record(piston, piston_east(false), 0)]);
    assert_eq!(scene.step(), no_packets());
    assert_eq!(scene.world.state(at(1, 0)), s("stone"));

    // An extended piston powered again before its retraction runs: `extended` is written
    // (flags 2), nothing moves, no packet.
    let mut scene = Scene::new();
    scene.world.put(piston, piston_east(false));
    scene.command(at(-1, 0), s("redstone_block"));
    for _ in 0..3 {
        scene.step();
    }
    scene.command(at(-1, 0), 0);
    scene.command(at(-1, 0), s("redstone_block"));
    let (packets, _) = scene.step();
    assert!(packets.is_empty());
    assert!(get_bool(scene.world.state(piston), "extended"));
    assert!(super::is_head(scene.world.state(at(1, 0))));
}

#[test]
fn paper_facing_check() {
    // The piston was turned between the queue and the event: the event does nothing and sends
    // nothing (Paper; vanilla would move towards the new facing).
    let mut scene = Scene::new();
    let piston = at(0, 0);
    scene.world.put(piston, piston_east(false));
    scene.world.put(at(1, 0), s("stone"));
    scene.command(at(-1, 0), s("redstone_block"));
    scene
        .world
        .put(piston, sw("piston", &[("facing", "north")]));
    assert_eq!(scene.step(), no_packets());
    assert_eq!(scene.world.state(at(1, 0)), s("stone"));
    assert!(!get_bool(scene.world.state(piston), "extended"));
    // Directly: data 5 (east) for a piston facing north.
    let north = scene.world.state(piston);
    assert!(!base::trigger_event(&mut scene.world, north, piston, 0, 5));
    // Data 2 (north) runs; 2 + 8 masks to 2 as well.
    scene.world.put(BlockPos::new(0, Y, -1), s("stone"));
    assert!(base::trigger_event(&mut scene.world, north, piston, 0, 10));
}

// ---------------------------------------------------------------------------------------------
// The move against spikes S3 and S4
// ---------------------------------------------------------------------------------------------

/// What one S3 lane shows: the extension's event, its broadcast after T and the landing's
/// after T + 2, then the same for the retraction.
struct Lane {
    z: i32,
    sticky: bool,
    first: &'static str,
    second: &'static str,
    extend: [&'static [&'static str]; 3],
    retract: [&'static [&'static str]; 3],
}

/// Runs one S3 lane: piston at (0, -57, z) facing east, `first` and `second` in front, power
/// by a redstone block at x = -1; asserts steps 1 to 5 of the extension and of the
/// retraction. `extend` and `retract` hold the event packets of T, the broadcast after T and
/// the broadcast after T + 2; T + 1 and the steps after the landing show nothing.
fn assert_lane(lane: &Lane) {
    let mut scene = Scene::new();
    let z = lane.z;
    scene.world.put(at(0, z), piston_east(lane.sticky));
    scene.world.put(at(1, z), s(lane.first));
    scene.world.put(at(2, z), s(lane.second));
    for (power, expected) in [(s("redstone_block"), &lane.extend), (0, &lane.retract)] {
        scene.command(at(-1, z), power);
        assert_eq!(scene.step(), (lines(expected[0]), lines(expected[1])));
        assert_eq!(scene.step(), no_packets());
        assert_eq!(scene.step(), (Vec::new(), lines(expected[2])));
        assert_eq!(scene.step(), no_packets());
        assert_eq!(scene.step(), no_packets());
    }
}

const EXTEND: &str = "sound minecraft:block.piston.extend volume 0.5";
const CONTRACT: &str = "sound minecraft:block.piston.contract volume 0.5";

#[test]
fn move_write_sequence_matches_s3() {
    // Normal piston, stone and oak planks.
    assert_lane(&Lane {
        z: 0,
        sticky: false,
        first: "stone",
        second: "oak_planks",
        extend: [
            &[EXTEND, "block_event (0, -57, 0) 0 5 piston"],
            &[
                "(0, -57, 0) piston[extended=true,facing=east]",
                "(1, -57, 0) moving_piston[facing=east,type=normal]",
                "(2, -57, 0) moving_piston[facing=east,type=normal]",
            ],
            &[
                "(1, -57, 0) piston_head[facing=east,short=false,type=normal]",
                "(2, -57, 0) stone",
                "(3, -57, 0) oak_planks",
            ],
        ],
        retract: [
            &[CONTRACT, "block_event (0, -57, 0) 1 5 piston"],
            &["(1, -57, 0) air"],
            &["(0, -57, 0) piston[extended=false,facing=east]"],
        ],
    });
    // Sticky piston, stone and oak planks: a pull of one.
    assert_lane(&Lane {
        z: 4,
        sticky: true,
        first: "stone",
        second: "oak_planks",
        extend: [
            &[EXTEND, "block_event (0, -57, 4) 0 5 sticky_piston"],
            &[
                "(0, -57, 4) sticky_piston[extended=true,facing=east]",
                "(1, -57, 4) moving_piston[facing=east,type=sticky]",
                "(2, -57, 4) moving_piston[facing=east,type=normal]",
            ],
            &[
                "(1, -57, 4) piston_head[facing=east,short=false,type=sticky]",
                "(2, -57, 4) stone",
                "(3, -57, 4) oak_planks",
            ],
        ],
        retract: [
            &[CONTRACT, "block_event (0, -57, 4) 1 5 sticky_piston"],
            &["(2, -57, 4) air"],
            &[
                "(0, -57, 4) sticky_piston[extended=false,facing=east]",
                "(1, -57, 4) stone",
            ],
        ],
    });
    // Sticky piston, slime block and stone: the slime pulls the stone too.
    assert_lane(&Lane {
        z: 8,
        sticky: true,
        first: "slime_block",
        second: "stone",
        extend: [
            &[EXTEND, "block_event (0, -57, 8) 0 5 sticky_piston"],
            &[
                "(0, -57, 8) sticky_piston[extended=true,facing=east]",
                "(1, -57, 8) moving_piston[facing=east,type=sticky]",
                "(2, -57, 8) moving_piston[facing=east,type=normal]",
            ],
            &[
                "(1, -57, 8) piston_head[facing=east,short=false,type=sticky]",
                "(2, -57, 8) slime_block",
                "(3, -57, 8) stone",
            ],
        ],
        retract: [
            &[CONTRACT, "block_event (0, -57, 8) 1 5 sticky_piston"],
            &[
                "(2, -57, 8) moving_piston[facing=east,type=normal]",
                "(3, -57, 8) air",
            ],
            &[
                "(0, -57, 8) sticky_piston[extended=false,facing=east]",
                "(1, -57, 8) slime_block",
                "(2, -57, 8) stone",
            ],
        ],
    });
}

#[test]
fn push_pops_blocks_with_their_drops() {
    let mut scene = Scene::new();
    scene.world.put(at(0, 0), piston_east(false));
    scene.world.put(at(1, 0), s("stone"));
    scene.world.put(at(2, 0), s("short_grass"));
    scene.command(at(-1, 0), s("redstone_block"));
    scene.world.step(1);
    let events: Vec<WorldEvent> = scene.world.context().events.drain().collect();
    let drop = events.iter().position(|e| {
        matches!(e, WorldEvent::DropResources { pos, state, breaker: None, .. }
            if *pos == at(2, 0) && *state == s("short_grass"))
    });
    let sound = events
        .iter()
        .position(|e| matches!(e, WorldEvent::Sound { .. }));
    assert!(drop.unwrap() < sound.unwrap(), "{events:?}");
    // The server sends no break particles for popped blocks (the client plays them).
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, WorldEvent::LevelEvent { event: 2001, .. }))
    );
    // The popped position takes the stone.
    assert!(super::is_moving(scene.world.state(at(2, 0))));
    scene.world.step(2);
    assert_eq!(scene.world.state(at(2, 0)), s("stone"));
}

// ---------------------------------------------------------------------------------------------
// The vacated map
// ---------------------------------------------------------------------------------------------

/// The vanilla behaviour, recording the old states and positions of the indirect shape
/// updates (the vacated loop runs one per position, with the moved block's old state).
#[derive(Debug, Default)]
struct Recorder {
    indirect: Mutex<Vec<(u16, BlockPos)>>,
}

impl BlockBehaviour for Recorder {
    fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
        vanilla().update_shape(world, update)
    }

    fn neighbor_changed(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        source_block: u32,
        moved_by_piston: bool,
    ) {
        vanilla().neighbor_changed(world, state, pos, source_block, moved_by_piston);
    }

    fn on_place(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        old_state: u16,
        moved_by_piston: bool,
    ) {
        vanilla().on_place(world, state, pos, old_state, moved_by_piston);
    }

    fn affect_neighbors_after_removal(
        &self,
        world: &mut dyn BlockWorld,
        old_state: u16,
        pos: BlockPos,
        moved_by_piston: bool,
    ) {
        vanilla().affect_neighbors_after_removal(world, old_state, pos, moved_by_piston);
    }

    fn update_indirect_neighbour_shapes(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        flags: UpdateFlags,
        limit: i32,
    ) {
        self.indirect.lock().unwrap().push((state, pos));
        vanilla().update_indirect_neighbour_shapes(world, state, pos, flags, limit);
    }

    fn trigger_event(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        b0: i32,
        b1: i32,
    ) -> bool {
        vanilla().trigger_event(world, state, pos, b0, b1)
    }

    fn set_placed_by(
        &self,
        world: &mut dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        placer: Option<&Placer>,
        item: Option<&plank_items::ItemStack>,
    ) {
        vanilla().set_placed_by(world, state, pos, placer, item);
    }

    fn is_signal_source(&self, state: u16) -> bool {
        vanilla().is_signal_source(state)
    }

    fn signal(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        direction: Direction,
    ) -> i32 {
        vanilla().signal(world, state, pos, direction)
    }

    fn direct_signal(
        &self,
        world: &dyn BlockWorld,
        state: u16,
        pos: BlockPos,
        direction: Direction,
    ) -> i32 {
        vanilla().direct_signal(world, state, pos, direction)
    }
}

#[test]
fn vacated_map_order() {
    // A sticky piston at (-3, 64, -5) facing east pushes a 3 × 3 slime wall at x = -2. The
    // head takes (-2, 64, -5); the other eight old positions stay vacated and get their shape
    // updates in Java `HashMap` order, not in the order the resolver listed them.
    let recorder: &'static Recorder = Box::leak(Box::default());
    let mut world = MemoryWorld::with_behaviour(recorder);
    world.context().rules.random_tick_speed = 0;
    let piston = BlockPos::new(-3, 64, -5);
    world.put(piston, piston_east(true));
    for dy in 0..3 {
        for dz in 0..3 {
            world.put(BlockPos::new(-2, 64 + dy, -5 + dz), s("slime_block"));
        }
    }
    let structure = resolver::resolve(&world, piston, Direction::East, true).unwrap();
    let p = |y, z| BlockPos::new(-2, y, z);
    assert_eq!(
        structure.to_push,
        [
            p(64, -5),
            p(65, -5),
            p(64, -4),
            p(66, -5),
            p(65, -4),
            p(64, -3),
            p(66, -4),
            p(65, -3),
            p(66, -3)
        ]
    );
    set(&mut world, BlockPos::new(-4, 64, -5), s("redstone_block"));
    world.step(1);
    let slime = s("slime_block");
    let vacated: Vec<BlockPos> = recorder
        .indirect
        .lock()
        .unwrap()
        .iter()
        .filter(|(state, _)| *state == slime)
        .map(|&(_, pos)| pos)
        .collect();
    // Buckets 4, 5, 5, 6, 6, 7, 7, 8 of the 16-bucket table (S6's hash rule).
    let expected = [
        p(64, -3),
        p(64, -4),
        p(65, -3),
        p(65, -4),
        p(66, -3),
        p(65, -5),
        p(66, -4),
        p(66, -5),
    ];
    assert_eq!(vacated, expected);
    // The same order out of the map emulation, and not the list order.
    let mut map: BlockPosMap<()> = structure.to_push.iter().map(|&pos| (pos, ())).collect();
    map.remove(p(64, -5));
    assert_eq!(map.keys().collect::<Vec<_>>(), expected);
    assert_ne!(structure.to_push[1..], expected);
    // Every old position is air, every new one a moving piston.
    for &old in &structure.to_push[1..] {
        assert_eq!(world.state(old), 0);
        assert!(super::is_moving(world.state(super::offset(
            old,
            Direction::East,
            1
        ))));
    }
}

// ---------------------------------------------------------------------------------------------
// The moving piston
// ---------------------------------------------------------------------------------------------

#[test]
fn moving_progress_and_landing_t2() {
    let mut scene = Scene::new();
    let piston = at(0, 0);
    scene.world.put(piston, piston_east(false));
    scene.world.put(at(1, 0), s("stone"));
    scene.command(at(-1, 0), s("redstone_block"));
    let stone = at(2, 0);

    // T: created in the block events, ticked once in the block-entity phase.
    scene.step();
    let t = scene.world.game_time();
    let moved = moving::get(&mut scene.world, stone).unwrap();
    assert_eq!(
        moved,
        MovingPiston {
            moved_state: s("stone"),
            direction: Direction::East,
            extending: true,
            source: false,
            progress: 0.5,
            previous_progress: 0.0,
            last_ticked: t,
        }
    );
    let nbt = &scene.world.block_entity(stone).unwrap().nbt;
    assert_eq!(nbt.float("progress"), Some(0.0));
    assert_eq!(nbt.get("blockState"), Some(&Tag::from("minecraft:stone")));
    let head = moving::get(&mut scene.world, at(1, 0)).unwrap();
    assert!(head.source && head.extending);
    assert_eq!(head.moved_state, super::head_state(Direction::East, false));

    // T + 1: progress 1, saved progress 0.5.
    scene.step();
    let moved = moving::get(&mut scene.world, stone).unwrap();
    assert_eq!((moved.previous_progress, moved.progress), (0.5, 1.0));
    assert_eq!(
        scene
            .world
            .block_entity(stone)
            .unwrap()
            .nbt
            .float("progress"),
        Some(0.5)
    );

    // T + 2: landed; the block entities and their tickers are gone.
    scene.step();
    assert_eq!(scene.world.state(stone), s("stone"));
    assert!(scene.world.block_entity(stone).is_none());
    assert!(scene.world.block_entity(at(1, 0)).is_none());
    assert!(scene.world.context_ref().tickers.is_empty());
    assert!(scene.world.context_ref().block_entities.is_empty());
}

#[test]
fn landing_clears_waterlogged_and_air_shapes_destroy() {
    // A waterlogged slab lands dry.
    let mut scene = Scene::new();
    scene.world.put(at(0, 0), piston_east(false));
    let wet = sw("oak_slab", &[("waterlogged", "true")]);
    scene.world.put(at(1, 0), wet);
    scene.command(at(-1, 0), s("redstone_block"));
    scene.world.step(3);
    assert_eq!(scene.world.state(at(2, 0)), s("oak_slab"));
    assert_eq!(
        scene.world.state(at(1, 0)),
        super::head_state(Direction::East, false)
    );

    // A moved torch whose support is gone lands as air: written, then destroyed with drops.
    let mut world = MemoryWorld::new();
    let pos = at(5, 5);
    world.put(pos, super::moving_state(Direction::East, false));
    moving::create(
        &mut world,
        pos,
        MovingPiston::new(
            sw("wall_torch", &[("facing", "east")]),
            Direction::East,
            true,
            false,
        ),
    );
    world.step(3);
    assert_eq!(world.state(pos), 0);
    let events: Vec<WorldEvent> = world.context().events.drain().collect();
    assert!(
        events
            .iter()
            .any(|e| matches!(e, WorldEvent::LevelEvent { event: 2001, pos: p, .. } if *p == pos))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, WorldEvent::DropResources { pos: p, .. } if *p == pos))
    );
}

#[test]
fn final_tick_spits_block() {
    // A sticky piston powered for one tick: its retraction (event 2) finds the stone still
    // moving out two ahead and leaves it there instead of pulling it back.
    let mut scene = Scene::new();
    let piston = at(0, 0);
    scene.world.put(piston, piston_east(true));
    scene.world.put(at(1, 0), s("stone"));
    scene.command(at(-1, 0), s("redstone_block"));
    scene.step();
    scene.command(at(-1, 0), 0);
    assert_eq!(scene.queued(), [record(piston, piston_east(true), 2)]);
    let (packets, broadcast) = scene.step();
    assert_eq!(
        packets,
        lines(&[
            "sound minecraft:block.piston.contract volume 0.5",
            "block_event (0, -57, 0) 2 5 sticky_piston",
        ])
    );
    // The arm (a source part) is air at once, the stone is in place at once.
    assert_eq!(broadcast, lines(&["(1, -57, 0) air", "(2, -57, 0) stone"]));
    for _ in 0..3 {
        scene.step();
    }
    assert_eq!(
        scene.world.state(piston),
        sw("sticky_piston", &[("facing", "east")])
    );
    assert_eq!(scene.world.state(at(1, 0)), 0);
    assert_eq!(scene.world.state(at(2, 0)), s("stone"));

    // A move that already landed is not finished again.
    let mut world = MemoryWorld::new();
    let pos = at(5, 5);
    world.put(pos, super::moving_state(Direction::East, false));
    let mut done = MovingPiston::new(s("stone"), Direction::East, true, false);
    done.previous_progress = 1.0;
    moving::create(&mut world, pos, done);
    moving::final_tick(&mut world, pos);
    assert!(super::is_moving(world.state(pos)));
}

#[test]
fn moving_piston_keys_round_trip() {
    let head = super::head_state(Direction::South, true);
    let mut piston = MovingPiston::new(head, Direction::South, true, true);
    piston.progress = 1.0;
    piston.previous_progress = 0.5;
    piston.last_ticked = 77;
    let mut nbt = Compound::new();
    piston.encode(&mut nbt);
    // Vanilla's types: the state codec, a byte facing, a float progress (the previous one),
    // two byte booleans.
    let properties = Compound::new()
        .with("facing", "south")
        .with("short", "false")
        .with("type", "sticky");
    assert_eq!(
        nbt.get("blockState"),
        Some(&Tag::Compound(
            Compound::new()
                .with("id", "minecraft:piston_head")
                .with("properties", properties)
        ))
    );
    assert_eq!(nbt.get("facing"), Some(&Tag::Byte(3)));
    assert_eq!(nbt.get("progress"), Some(&Tag::Float(0.5)));
    assert_eq!(nbt.get("extending"), Some(&Tag::Byte(1)));
    assert_eq!(nbt.get("source"), Some(&Tag::Byte(1)));
    let back = MovingPiston::decode(&nbt).unwrap();
    assert_eq!(
        back,
        MovingPiston {
            progress: 0.5,
            last_ticked: 0,
            ..piston
        }
    );
    // A default state is its name; namespaces default; numbers are read leniently.
    let nbt = Compound::new()
        .with("blockState", "stone")
        .with("facing", 4i32)
        .with("progress", 1.0f64);
    let read = MovingPiston::decode(&nbt).unwrap();
    assert_eq!(read.moved_state, s("stone"));
    assert_eq!(read.direction, Direction::West);
    assert_eq!((read.progress, read.previous_progress), (1.0, 1.0));
    assert!(!read.extending && !read.source);
    // An unknown block reads as air; a missing facing as down.
    let read = MovingPiston::decode(&Compound::new().with("blockState", "minecraft:nope")).unwrap();
    assert_eq!((read.moved_state, read.direction), (0, Direction::Down));
    // No key at all: no moving piston (a block entity only `set_block` made).
    assert_eq!(
        MovingPiston::decode(&Compound::new().with("id", "minecraft:piston")),
        None
    );

    // Written through to the block entity, read back after the live entry is dropped.
    let mut world = MemoryWorld::new();
    let pos = at(3, 3);
    world.put(pos, super::moving_state(Direction::South, true));
    moving::create(&mut world, pos, piston);
    let entity: &BlockEntity = world.block_entity(pos).unwrap();
    assert_eq!(entity.nbt.get("facing"), Some(&Tag::Byte(3)));
    world.context().block_entities.unload_chunk(pos.chunk());
    assert_eq!(
        moving::get(&mut world, pos),
        Some(MovingPiston {
            progress: 0.5,
            last_ticked: 0,
            ..piston
        })
    );
}

// ---------------------------------------------------------------------------------------------
// The head
// ---------------------------------------------------------------------------------------------

#[test]
fn head_rules() {
    let mut world = MemoryWorld::new();
    let base_pos = at(0, 0);
    let head_pos = at(1, 0);
    let extended = sw("piston", &[("facing", "east"), ("extended", "true")]);
    let normal_head = super::head_state(Direction::East, false);
    let sticky_head = super::head_state(Direction::East, true);

    // Survival: a fitting base (type, facing, extended) or a moving piston of the facing.
    world.put(base_pos, extended);
    assert!(head::can_survive(&world, normal_head, head_pos));
    assert!(!head::can_survive(&world, sticky_head, head_pos));
    world.put(base_pos, sw("piston", &[("facing", "east")]));
    assert!(!head::can_survive(&world, normal_head, head_pos));
    world.put(base_pos, super::moving_state(Direction::East, true));
    assert!(head::can_survive(&world, normal_head, head_pos));
    world.put(base_pos, super::moving_state(Direction::North, false));
    assert!(!head::can_survive(&world, normal_head, head_pos));

    // A change behind removes a head that cannot survive; one in front never does.
    let update = |direction: Direction| ShapeUpdate {
        pos: head_pos,
        state: normal_head,
        direction,
        neighbor_pos: super::offset(head_pos, direction, 1),
        neighbor_state: 0,
    };
    world.put(base_pos, s("stone"));
    assert_eq!(head::update_shape(&mut world, &update(Direction::West)), 0);
    assert_eq!(
        head::update_shape(&mut world, &update(Direction::East)),
        normal_head
    );
    world.put(base_pos, extended);
    assert_eq!(
        head::update_shape(&mut world, &update(Direction::West)),
        normal_head
    );

    // A neighbour update reaching a surviving head reaches the base: unpowered and extended,
    // it queues its retraction.
    world.put(head_pos, normal_head);
    head::neighbor_changed(&mut world, normal_head, head_pos, 0, false);
    assert_eq!(
        world.context_ref().block_events.records(),
        [BlockEventRecord {
            pos: base_pos,
            block: block_id(extended),
            b0: 1,
            b1: 5
        }]
    );
    world.context().block_events = BlockEvents::default();
    head::neighbor_changed(&mut world, sticky_head, head_pos, 0, false);
    assert!(world.context_ref().block_events.is_empty());

    // Removing the head destroys a fitting base with its drops.
    set(&mut world, head_pos, 0);
    assert_eq!(world.state(base_pos), 0);
    let events: Vec<WorldEvent> = world.context().events.drain().collect();
    assert!(events.iter().any(|e| matches!(e,
        WorldEvent::DropResources { pos, state, .. } if *pos == base_pos && *state == extended)));
    // A head of the other type leaves the base alone.
    world.put(base_pos, extended);
    world.put(head_pos, sticky_head);
    set(&mut world, head_pos, 0);
    assert_eq!(world.state(base_pos), extended);
}

#[test]
fn paper_headless_retraction_keeps_odd_heads() {
    // A non-sticky piston whose head is not exactly the default head of its facing (here a
    // short head) keeps it on retraction and resends its position (Paper).
    let mut scene = Scene::new();
    let piston = at(0, 0);
    scene.world.put(
        piston,
        sw("piston", &[("facing", "east"), ("extended", "true")]),
    );
    let short = sw(
        "piston_head",
        &[("facing", "east"), ("short", "true"), ("type", "normal")],
    );
    scene.world.put(at(1, 0), short);
    let state = scene.world.state(piston);
    base::check_if_extend(&mut scene.world, state, piston);
    let (packets, broadcast) = scene.step();
    assert_eq!(packets.len(), 2);
    assert_eq!(
        broadcast,
        lines(&["(1, -57, 0) piston_head[facing=east,short=true,type=normal]"])
    );
    // The default head goes.
    let mut scene = Scene::new();
    scene.world.put(
        piston,
        sw("piston", &[("facing", "east"), ("extended", "true")]),
    );
    scene
        .world
        .put(at(1, 0), super::head_state(Direction::East, false));
    let state = scene.world.state(piston);
    base::check_if_extend(&mut scene.world, state, piston);
    let (_, broadcast) = scene.step();
    assert_eq!(broadcast, lines(&["(1, -57, 0) air"]));
}

#[test]
fn placement_faces_away() {
    use crate::interaction::place_context::{Hand, Hit, PlaceContext};
    let world = MemoryWorld::new();
    let placer = crate::redstone::interact::testing::placer();
    // The tester looks north: the piston faces south, towards the player.
    let item = plank_items::ItemStack::EMPTY;
    let hit = Hit {
        pos: at(0, 1),
        face: Direction::Up,
        location: plank_types::Vec3::new(0.5, f64::from(Y) + 1.0, 1.5),
        inside: false,
    };
    let context = PlaceContext::new(&world, &placer, Hand::Main, &item, hit);
    let state = base::state_for_placement(&world, s("piston"), &context).unwrap();
    assert_eq!(super::facing(state), Direction::South);
    assert!(!get_bool(state, "extended"));
}

// ---------------------------------------------------------------------------------------------
// Game events
// ---------------------------------------------------------------------------------------------

/// A listener out of the pistons' reach.
fn listen(scene: &mut Scene) {
    scene.world.listen(at(0, 6), 16);
}

/// The posts of one tick as `(event, position of the origin, affected state)`; none has a
/// source.
fn posted(scene: &mut Scene) -> Vec<(GameEvent, Vec3, Option<u16>)> {
    scene.world.take_game_events();
    scene.step();
    scene
        .world
        .take_game_events()
        .into_iter()
        .map(|post| {
            assert_eq!(post.context.source, None);
            (post.event, post.origin, post.context.affected_state)
        })
        .collect()
}

#[test]
fn extension_posts_destroyed_blocks_then_block_activate() {
    // Slime with a stone on top, each about to pop a plant.
    let mut scene = Scene::new();
    let piston = at(0, 0);
    let above = |x: i32| BlockPos::new(x, Y + 1, 0);
    scene.world.put(piston, piston_east(true));
    scene.world.put(at(1, 0), s("slime_block"));
    scene.world.put(above(1), s("stone"));
    scene.world.put(at(2, 0), s("short_grass"));
    scene.world.put(above(2), s("torch"));
    listen(&mut scene);
    scene.command(at(-1, 0), s("redstone_block"));
    let structure = resolver::resolve(&scene.world, piston, Direction::East, true).unwrap();
    assert_eq!(structure.to_destroy.len(), 2);
    let mut expected: Vec<(GameEvent, Vec3, Option<u16>)> = structure
        .to_destroy
        .iter()
        .rev()
        .map(|&pos| {
            (
                GameEvent::BLOCK_DESTROY,
                block_center(pos),
                Some(scene.world.state(pos)),
            )
        })
        .collect();
    expected.push((
        GameEvent::BLOCK_ACTIVATE,
        block_center(piston),
        Some(sw(
            "sticky_piston",
            &[("facing", "east"), ("extended", "true")],
        )),
    ));
    assert_eq!(posted(&mut scene), expected);
}

#[test]
fn a_blocked_extension_posts_nothing() {
    let mut scene = Scene::new();
    scene.world.put(at(0, 0), piston_east(false));
    listen(&mut scene);
    scene.command(at(-1, 0), s("redstone_block"));
    scene.world.put(at(1, 0), s("obsidian"));
    assert_eq!(posted(&mut scene), []);
}

#[test]
fn retraction_posts_block_deactivate_with_the_moving_piston() {
    for sticky in [false, true] {
        let mut scene = Scene::new();
        let piston = at(0, 0);
        scene.world.put(piston, piston_east(sticky));
        listen(&mut scene);
        scene.command(at(-1, 0), s("redstone_block"));
        for _ in 0..3 {
            scene.step();
        }
        scene.command(at(-1, 0), 0);
        assert_eq!(
            posted(&mut scene),
            [(
                GameEvent::BLOCK_DEACTIVATE,
                block_center(piston),
                Some(super::moving_state(Direction::East, sticky)),
            )]
        );
    }
}

#[test]
fn a_pull_posts_its_destroyed_block_before_block_deactivate() {
    let mut scene = Scene::new();
    let piston = at(0, 0);
    let above = |x: i32| BlockPos::new(x, Y + 1, 0);
    scene.world.put(piston, piston_east(true));
    scene.world.put(at(1, 0), s("slime_block"));
    scene.world.put(above(1), s("stone"));
    listen(&mut scene);
    scene.command(at(-1, 0), s("redstone_block"));
    for _ in 0..3 {
        scene.step();
    }
    assert_eq!(scene.world.state(above(2)), s("stone"));
    // A plant where the stone on the slime is pulled to.
    scene.world.put(above(1), s("torch"));
    scene.command(at(-1, 0), 0);
    assert_eq!(
        posted(&mut scene),
        [
            (
                GameEvent::BLOCK_DESTROY,
                block_center(above(1)),
                Some(s("torch")),
            ),
            (
                GameEvent::BLOCK_DEACTIVATE,
                block_center(piston),
                Some(super::moving_state(Direction::East, true)),
            ),
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// Paper's `unsupported-settings`
// ---------------------------------------------------------------------------------------------

/// The state a moving block carries when the move itself changed the block it came from: a
/// fence loses its connection to the block ahead once that block is on its way.
fn carried_after_a_push(open: bool) -> u16 {
    let mut scene = Scene::new();
    let settings = &mut scene.world.context().environment.unsupported;
    settings.allow_piston_duplication = open;
    scene.world.put(at(0, 0), piston_east(false));
    let fence = sw("oak_fence", &[("east", "true")]);
    scene.world.put(at(1, 0), fence);
    scene.world.put(at(2, 0), s("stone"));
    scene.command(at(-1, 0), s("redstone_block"));
    scene.step();
    moving::get(&mut scene.world, at(2, 0)).unwrap().moved_state
}

#[test]
fn a_move_carries_the_block_as_it_is_read_again() {
    assert_eq!(carried_after_a_push(false), s("oak_fence"));
}

#[test]
fn open_piston_duplication_carries_the_block_read_before_the_move() {
    assert_eq!(
        carried_after_a_push(true),
        sw("oak_fence", &[("east", "true")])
    );
}

#[test]
fn open_block_breaking_runs_the_event_of_a_turned_piston() {
    let mut scene = Scene::new();
    let settings = &mut scene.world.context().environment.unsupported;
    settings.allow_permanent_block_break_exploits = true;
    let piston = at(0, 0);
    let north = sw("piston", &[("facing", "north")]);
    scene.world.put(piston, north);
    scene
        .world
        .put(BlockPos::new(-1, Y, 0), s("redstone_block"));
    // Data 5: queued while the piston faced east.
    assert!(base::trigger_event(&mut scene.world, north, piston, 0, 5));
}

#[test]
fn open_block_breaking_lets_a_retraction_remove_whatever_is_in_front() {
    let mut scene = Scene::new();
    let settings = &mut scene.world.context().environment.unsupported;
    settings.allow_permanent_block_break_exploits = true;
    let piston = at(0, 0);
    let extended = sw("piston", &[("facing", "east"), ("extended", "true")]);
    scene.world.put(piston, extended);
    let short = sw(
        "piston_head",
        &[("facing", "east"), ("short", "true"), ("type", "normal")],
    );
    scene.world.put(at(1, 0), short);
    base::check_if_extend(&mut scene.world, extended, piston);
    let (_, broadcast) = scene.step();
    assert_eq!(broadcast, lines(&["(1, -57, 0) air"]));
}
