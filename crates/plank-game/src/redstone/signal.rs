//! The signal model (M9 design D25, RS §1.2–1.4).
//!
//! Direction convention: a receiver at `R` asks a source at `R + d` with the direction `d`
//! (from the receiver to the source). [`get_signal`] is the block's weak signal, raised to the
//! strongest direct signal into it when the block is a conductor; the scans go D U N S W E and
//! stop at 15.
//!
//! Every per-block answer comes from the behaviour hooks
//! ([`BlockBehaviour`](crate::blocks::BlockBehaviour) `signal`, `direct_signal`,
//! `is_signal_source`, `is_conductor`) of the world, so a test world may plug in its own
//! sources.
//!
//! Also here: conductors from the probe (shulker boxes from their lid), the redstone block
//! (`PoweredBlock`, a constant source) and the output-signal step that `set_block`,
//! `/setblock`, every committed container change and the removal of analog blocks run
//! ([`update_neighbour_for_output_signal`]).

use plank_types::BlockPos;

use crate::block_entity::LiveState;
use crate::blocks::reactor::{AnalogKind, Reactor, reactor};
use crate::container::openers::ShulkerLid;
use crate::world::{BlockWorld, Direction, relative, updater};

/// `Direction.Plane.HORIZONTAL` in iteration order: north, east, south, west (wire
/// connections, the output-signal step).
pub const PLANE_HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// The strongest signal.
pub const MAX_SIGNAL: i32 = 15;

/// `getDirectSignal(pos, direction)`: the strong signal of the block at `pos` towards the
/// receiver at `pos - direction`.
pub fn get_direct_signal(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> i32 {
    let state = world.state(pos);
    world
        .behaviour()
        .direct_signal(world, state, pos, direction)
}

/// `getSignal(pos, direction)`: the weak signal of the block at `pos` towards the receiver at
/// `pos - direction`; a conductor answers at least the strongest direct signal into it.
pub fn get_signal(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> i32 {
    let state = world.state(pos);
    let behaviour = world.behaviour();
    let signal = behaviour.signal(world, state, pos, direction);
    if behaviour.is_conductor(world, state, pos) {
        signal.max(get_direct_signal_to(world, pos))
    } else {
        signal
    }
}

/// `getDirectSignalTo(pos)`: the strongest direct signal of the six neighbours into `pos`,
/// asked in D U N S W E order, stopping once it reaches 15.
pub fn get_direct_signal_to(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let mut result = 0;
    for direction in Direction::ALL {
        result = result.max(get_direct_signal(
            world,
            relative(pos, direction),
            direction,
        ));
        if result >= MAX_SIGNAL {
            break;
        }
    }
    result
}

/// `hasSignal(pos, direction)`.
pub fn has_signal(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> bool {
    get_signal(world, pos, direction) > 0
}

/// `hasNeighborSignal(pos)`: whether any neighbour signals into `pos` (D U N S W E, stopping
/// at the first).
pub fn has_neighbor_signal(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    Direction::ALL
        .into_iter()
        .any(|direction| has_signal(world, relative(pos, direction), direction))
}

/// `getBestNeighborSignal(pos)`: the strongest signal of the six neighbours into `pos`
/// (D U N S W E; 15 at once when one reaches it).
pub fn get_best_neighbor_signal(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let mut best = 0;
    for direction in Direction::ALL {
        let signal = get_signal(world, relative(pos, direction), direction);
        if signal >= MAX_SIGNAL {
            return MAX_SIGNAL;
        }
        best = best.max(signal);
    }
    best
}

/// `getControlInputSignal(pos, direction, onlyDiodes)`: what a diode's side reads from the
/// block at `pos`, asked with `direction`. Only strong signals count: with `only_diodes`
/// (repeaters' locks) a diode's direct signal and nothing else; otherwise the redstone
/// block's 15, a wire's power, or a signal source's direct signal (a lever at the side counts
/// only through its strong output).
pub fn get_control_input_signal(
    world: &dyn BlockWorld,
    pos: BlockPos,
    direction: Direction,
    only_diodes: bool,
) -> i32 {
    let state = world.state(pos);
    if only_diodes {
        return if is_diode(state) {
            get_direct_signal(world, pos, direction)
        } else {
            0
        };
    }
    match reactor(state) {
        Reactor::RedstoneBlock => MAX_SIGNAL,
        Reactor::Wire => wire_power(state),
        _ if world.behaviour().is_signal_source(state) => get_direct_signal(world, pos, direction),
        _ => 0,
    }
}

/// `DiodeBlock.isDiode`: repeaters and comparators.
pub fn is_diode(state: u16) -> bool {
    matches!(reactor(state), Reactor::Repeater | Reactor::Comparator)
}

/// The block is a comparator (`state.is(Blocks.COMPARATOR)`).
pub fn is_comparator(state: u16) -> bool {
    reactor(state) == Reactor::Comparator
}

/// A redstone wire's `power` (0 for other states).
pub fn wire_power(state: u16) -> i32 {
    plank_data::blocks::property_of(state, "power")
        .and_then(|power| power.parse().ok())
        .unwrap_or(0)
}

/// `Level.updateNeighbourForOutputSignal(pos, block)` (RS §1.2): for N, E, S, W, skipping
/// unloaded positions, a comparator next to `pos` gets a neighbour update from `block` with
/// its current state; otherwise, when that neighbour is a conductor, a comparator one block
/// further in the same direction gets one. Run by `set_block` and `/setblock` for a new state
/// with an analog output, once per `setChanged` of a container (D15), and by the removal of
/// containers and other analog blocks ([`super::analog::affect_neighbors_after_removal`]).
pub fn update_neighbour_for_output_signal(
    world: &mut dyn BlockWorld,
    source_cell: BlockPos,
    source_block: u32,
) {
    for side in PLANE_HORIZONTAL {
        let mut read_cell = relative(source_cell, side);
        if !world.is_loaded(read_cell) {
            continue;
        }
        let mut neighbour_state = world.state(read_cell);
        if !is_comparator(neighbour_state) {
            if !world
                .behaviour()
                .is_conductor(world.as_dyn(), neighbour_state, read_cell)
            {
                continue;
            }
            read_cell = relative(read_cell, side);
            neighbour_state = world.state(read_cell);
            if !is_comparator(neighbour_state) {
                continue;
            }
        }
        updater::neighbor_changed_with_state(
            world,
            neighbour_state,
            read_cell,
            source_block,
            false,
        );
    }
}

/// `isRedstoneConductor`, the default of
/// [`BlockBehaviour::is_conductor`](crate::blocks::BlockBehaviour::is_conductor): the probe's
/// per-state flag (D33). Shulker boxes are the dynamic case: the probe holds the closed box,
/// and a box conducts only while its lid is fully closed (its collision shape is a full block
/// only then), read from the live store; a box without a live lid has not been opened since it
/// was loaded and is closed.
pub fn is_conductor(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let conductor = plank_data::physics::state(state).is_some_and(|p| p.conductor);
    if conductor && reactor(state) == Reactor::Analog(AnalogKind::ShulkerBox) {
        return shulker_box_conducts(world, pos);
    }
    conductor
}

/// Whether the shulker box at `pos` is closed, from its live entry.
fn shulker_box_conducts(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    match world
        .context_ref()
        .block_entities
        .get(pos)
        .map(|live| &live.state)
    {
        Some(LiveState::Container(container)) => container
            .lid
            .as_ref()
            .is_none_or(|lid| shulker_lid_conducts(lid, world.game_time())),
        _ => true,
    }
}

/// Whether a shulker box with `lid` conducts at game time `now`: only once the lid is fully
/// closed (nobody has it open and the closing animation is over).
pub fn shulker_lid_conducts(lid: &ShulkerLid, now: i64) -> bool {
    lid.is_closed(now)
}

/// `PoweredBlock.isSignalSource` (the redstone block): always.
pub fn powered_block_is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `PoweredBlock.getSignal`: 15 to every side (it has no direct signal, so it powers no block
/// strongly).
pub fn powered_block_signal(state: u16, direction: Direction) -> i32 {
    let _ = (state, direction);
    MAX_SIGNAL
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use plank_data::blocks::{block, default_state};

    use super::*;
    use crate::blocks::BlockBehaviour;
    use crate::world::block_id;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;

    fn state(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn state_with(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    /// A strong (and weak) source of `level`: a waterlogged `minecraft:light`.
    fn strong(level: i32) -> u16 {
        state_with(
            "light",
            &[("level", &level.to_string()), ("waterlogged", "true")],
        )
    }

    /// A weak-only source of `level`: a dry `minecraft:light`.
    fn weak(level: i32) -> u16 {
        state_with(
            "light",
            &[("level", &level.to_string()), ("waterlogged", "false")],
        )
    }

    fn facing_name(direction: Direction) -> &'static str {
        match direction {
            Direction::Down => "down",
            Direction::Up => "up",
            Direction::North => "north",
            Direction::South => "south",
            Direction::West => "west",
            Direction::East => "east",
        }
    }

    /// Test sources over the vanilla behaviour, recording direct-signal queries and
    /// neighbour updates:
    /// * `light[level=L]`: a signal source with weak signal L to every side, and the same
    ///   direct signal when waterlogged (none otherwise);
    /// * a `powered` state with a `facing` F (observers, repeaters): 15, weak and direct,
    ///   when asked with F (vanilla's rule for both).
    #[derive(Debug, Default)]
    struct Sources {
        trace: Mutex<Vec<String>>,
    }

    impl Sources {
        fn leak() -> &'static Sources {
            Box::leak(Box::default())
        }

        fn log(&self, line: String) {
            self.trace.lock().unwrap().push(line);
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.trace.lock().unwrap())
        }

        fn light(state: u16) -> Option<(i32, bool)> {
            let b = plank_data::blocks::block_of_state(state)?;
            (b.name == "minecraft:light").then(|| {
                let level = plank_data::blocks::property_of(state, "level")
                    .and_then(|l| l.parse().ok())
                    .unwrap_or(0);
                let strong = plank_data::blocks::property_of(state, "waterlogged") == Some("true");
                (level, strong)
            })
        }

        fn powered_towards(state: u16, direction: Direction) -> Option<i32> {
            let powered = plank_data::blocks::property_of(state, "powered")?;
            let facing = plank_data::blocks::property_of(state, "facing")?;
            Some(if powered == "true" && facing == facing_name(direction) {
                MAX_SIGNAL
            } else {
                0
            })
        }
    }

    impl BlockBehaviour for Sources {
        fn neighbor_changed(
            &self,
            _: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            source: u32,
            _: bool,
        ) {
            self.log(format!("update {pos} {state} from {source}"));
        }

        fn has_analog_output(&self, state: u16) -> bool {
            crate::blocks::vanilla().has_analog_output(state)
        }

        fn is_signal_source(&self, state: u16) -> bool {
            Self::light(state).is_some()
                || Self::powered_towards(state, Direction::Up).is_some()
                || crate::blocks::vanilla().is_signal_source(state)
        }

        fn signal(
            &self,
            world: &dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            direction: Direction,
        ) -> i32 {
            if let Some((level, _)) = Self::light(state) {
                return level;
            }
            Self::powered_towards(state, direction)
                .unwrap_or_else(|| crate::blocks::vanilla().signal(world, state, pos, direction))
        }

        fn direct_signal(
            &self,
            world: &dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            direction: Direction,
        ) -> i32 {
            self.log(format!("direct {pos} {direction:?}"));
            if let Some((level, strong)) = Self::light(state) {
                return if strong { level } else { 0 };
            }
            Self::powered_towards(state, direction).unwrap_or_else(|| {
                crate::blocks::vanilla().direct_signal(world, state, pos, direction)
            })
        }
    }

    const R: BlockPos = BlockPos::new(0, 64, 0);

    fn around(pos: BlockPos) -> [BlockPos; 6] {
        Direction::ALL.map(|d| relative(pos, d))
    }

    #[test]
    fn direct_signal_order_stops_at_15() {
        let sources = Sources::leak();
        let mut world = MemoryWorld::with_behaviour(sources);
        let [down, up, north, south, west, east] = around(R);
        for (pos, level) in [
            (down, 3),
            (up, 5),
            (north, 2),
            (south, 9),
            (west, 4),
            (east, 1),
        ] {
            world.put(pos, strong(level));
        }
        // Below 15, all six are asked in D U N S W E order and the maximum wins.
        assert_eq!(get_direct_signal_to(&world, R), 9);
        assert_eq!(
            sources.take(),
            [
                format!("direct {down} Down"),
                format!("direct {up} Up"),
                format!("direct {north} North"),
                format!("direct {south} South"),
                format!("direct {west} West"),
                format!("direct {east} East"),
            ]
        );
        // A 15 from the north stops the scan there.
        world.put(north, strong(15));
        assert_eq!(get_direct_signal_to(&world, R), 15);
        assert_eq!(
            sources.take(),
            [
                format!("direct {down} Down"),
                format!("direct {up} Up"),
                format!("direct {north} North"),
            ]
        );
        // Weak-only sources and the redstone block give no direct signal.
        let mut world = MemoryWorld::with_behaviour(sources);
        world.put(down, weak(15));
        world.put(east, state("redstone_block"));
        assert_eq!(get_direct_signal_to(&world, R), 0);
        // A powered observer facing up powers the block behind it (below), not the one it
        // faces: below R it gives nothing, above R it gives 15.
        let observer = state_with("observer", &[("facing", "up"), ("powered", "true")]);
        world.put(down, observer);
        assert_eq!(get_direct_signal_to(&world, R), 0);
        world.put(up, observer);
        assert_eq!(get_direct_signal_to(&world, R), 15);
    }

    #[test]
    fn get_signal_through_conductors() {
        let sources = Sources::leak();
        let mut world = MemoryWorld::with_behaviour(sources);
        // Stone, strongly powered 9 by a source east of it: asked from any side, the stone
        // answers 9 (its own signal is 0).
        let s = BlockPos::new(1, 64, 0);
        let beside = BlockPos::new(2, 64, 0);
        world.put(s, state("stone"));
        world.put(beside, strong(9));
        assert_eq!(get_signal(&world, s, Direction::East), 9);
        assert_eq!(get_signal(&world, s, Direction::Up), 9);
        assert!(has_signal(&world, s, Direction::East));
        // A weak-only source does not power the stone.
        world.put(beside, weak(9));
        assert_eq!(get_signal(&world, s, Direction::East), 0);
        // Glass does not conduct even when strongly powered.
        world.put(beside, strong(9));
        world.put(s, state("glass"));
        assert_eq!(get_signal(&world, s, Direction::East), 0);
        assert!(!has_signal(&world, s, Direction::East));
        // A source answers its own signal.
        world.put(s, weak(4));
        assert_eq!(get_signal(&world, s, Direction::East), 4);
    }

    #[test]
    fn best_neighbor_signal() {
        let sources = Sources::leak();
        let mut world = MemoryWorld::with_behaviour(sources);
        assert!(!has_neighbor_signal(&world, R));
        assert_eq!(get_best_neighbor_signal(&world, R), 0);
        // A weak source below: 4.
        let below = relative(R, Direction::Down);
        world.put(below, weak(4));
        assert!(has_neighbor_signal(&world, R));
        assert_eq!(get_best_neighbor_signal(&world, R), 4);
        // Stone east of R, strongly powered 9 from its far side: 9.
        let east = relative(R, Direction::East);
        world.put(east, state("stone"));
        world.put(relative(east, Direction::East), strong(9));
        assert_eq!(get_best_neighbor_signal(&world, R), 9);
        // Glass in the stone's place passes nothing on.
        world.put(east, state("glass"));
        assert_eq!(get_best_neighbor_signal(&world, R), 4);
        world.put(below, 0);
        assert!(!has_neighbor_signal(&world, R));
        // The redstone block: 15 to every side, and no direct signal.
        let redstone_block = state("redstone_block");
        world.put(relative(R, Direction::North), redstone_block);
        assert_eq!(get_best_neighbor_signal(&world, R), 15);
        assert!(has_neighbor_signal(&world, R));
        let vanilla = crate::blocks::vanilla();
        assert!(vanilla.is_signal_source(redstone_block));
        assert_eq!(vanilla.signal(&world, redstone_block, R, Direction::Up), 15);
        assert_eq!(
            vanilla.direct_signal(&world, redstone_block, R, Direction::Up),
            0
        );
    }

    #[test]
    fn control_input_reads_strong_only() {
        let sources = Sources::leak();
        let mut world = MemoryWorld::with_behaviour(sources);
        let side = BlockPos::new(3, 64, 3);
        let d = Direction::West;
        // The redstone block: 15 although it has no direct signal.
        world.put(side, state("redstone_block"));
        assert_eq!(get_control_input_signal(&world, side, d, false), 15);
        assert_eq!(get_control_input_signal(&world, side, d, true), 0);
        // A wire: its power, read from the state.
        world.put(side, state_with("redstone_wire", &[("power", "11")]));
        assert_eq!(get_control_input_signal(&world, side, d, false), 11);
        // A signal source: its direct signal only.
        world.put(side, weak(6));
        assert_eq!(get_control_input_signal(&world, side, d, false), 0);
        world.put(side, strong(6));
        assert_eq!(get_control_input_signal(&world, side, d, false), 6);
        assert_eq!(
            get_control_input_signal(&world, side, d, true),
            0,
            "no diode"
        );
        // Not a source: 0, even a strongly powered conductor.
        world.put(side, state("stone"));
        world.put(relative(side, Direction::Up), strong(15));
        assert_eq!(get_control_input_signal(&world, side, d, false), 0);
        // Diodes only: a powered repeater, asked with its facing.
        let repeater = state_with("repeater", &[("facing", "west"), ("powered", "true")]);
        world.put(side, repeater);
        assert!(is_diode(repeater) && is_diode(state("comparator")));
        assert!(!is_diode(state("observer")));
        assert_eq!(get_control_input_signal(&world, side, d, true), 15);
        assert_eq!(
            get_control_input_signal(&world, side, Direction::East, true),
            0
        );
        assert_eq!(get_control_input_signal(&world, side, d, false), 15);
    }

    #[test]
    fn conductor_from_probe_and_shulker_lid() {
        let world = MemoryWorld::new();
        let conducts = |name: &str| is_conductor(&world, state(name), R);
        // The probe's flag, not the full collision cube.
        assert!(conducts("stone"));
        assert!(
            conducts("soul_sand") && conducts("mud"),
            "lower than a block"
        );
        for name in [
            "glass",
            "oak_leaves",
            "observer",
            "redstone_block",
            "tnt",
            "piston",
        ] {
            assert!(!conducts(name), "{name} is a full cube that never conducts");
        }
        assert!(!conducts("air") && !conducts("oak_slab"));
        // The behaviour hook keeps this rule as its default.
        assert!(crate::blocks::vanilla().is_conductor(&world, state("soul_sand"), R));
        assert!(!crate::blocks::vanilla().is_conductor(&world, state("glass"), R));
        // Shulker boxes: closed (no live lid, never opened since loaded) conducts.
        assert!(conducts("shulker_box") && conducts("red_shulker_box"));
        // A live lid (M9b D35): open does not conduct; closing conducts once the lid's
        // animation has settled to closed.
        let mut lid = ShulkerLid::default();
        assert!(shulker_lid_conducts(&lid, 0));
        lid.start_open();
        lid.set_open_count(1);
        assert!(!shulker_lid_conducts(&lid, 0));
        lid.stop_open(0);
        lid.set_open_count(0);
        lid.advance();
        assert!(!shulker_lid_conducts(&lid, 0));
        lid.settle();
        assert!(shulker_lid_conducts(&lid, 0));
    }

    #[test]
    fn output_signal_reaches_comparator_through_conductor() {
        let sources = Sources::leak();
        let mut world = MemoryWorld::with_behaviour(sources);
        let comparator = state("comparator");
        let chest = block_id(state("chest"));
        // North: a comparator next to R (the one behind it is not reached). East: stone, then
        // a comparator. South: glass, then a comparator (not reached). West: air, then a
        // comparator (not reached).
        let n = relative(R, Direction::North);
        let e2 = BlockPos::new(2, 64, 0);
        world.put(n, comparator);
        world.put(relative(n, Direction::North), comparator);
        world.put(relative(R, Direction::East), state("stone"));
        world.put(e2, comparator);
        world.put(relative(R, Direction::South), state("glass"));
        world.put(BlockPos::new(0, 64, 2), comparator);
        world.put(BlockPos::new(-2, 64, 0), comparator);
        update_neighbour_for_output_signal(&mut world, R, chest);
        assert_eq!(
            sources.take(),
            [
                format!("update {n} {comparator} from {chest}"),
                format!("update {e2} {comparator} from {chest}"),
            ]
        );
        // N, E, S, W in that order, each comparator with its own state.
        let mut world = MemoryWorld::with_behaviour(sources);
        let facing = |f: &str| state_with("comparator", &[("facing", f)]);
        let w2 = BlockPos::new(-2, 64, 0);
        world.put(relative(R, Direction::West), state("soul_sand"));
        world.put(w2, facing("west"));
        world.put(relative(R, Direction::South), facing("south"));
        world.put(relative(R, Direction::East), facing("east"));
        world.put(relative(R, Direction::North), facing("north"));
        update_neighbour_for_output_signal(&mut world, R, chest);
        let line = |pos: BlockPos, f: &str| format!("update {pos} {} from {chest}", facing(f));
        assert_eq!(
            sources.take(),
            [
                line(relative(R, Direction::North), "north"),
                line(relative(R, Direction::East), "east"),
                line(relative(R, Direction::South), "south"),
                line(w2, "west"),
            ]
        );
        // Comparators only: a lamp next to R hears nothing.
        let mut world = MemoryWorld::with_behaviour(sources);
        world.put(relative(R, Direction::North), state("redstone_lamp"));
        update_neighbour_for_output_signal(&mut world, R, chest);
        assert!(sources.take().is_empty());
    }

    #[test]
    fn set_block_runs_the_output_signal_step() {
        // `set_block` with neighbour updates: the six neighbours, then the comparator behind
        // the stone (the chest has an analog output).
        let sources = Sources::leak();
        let mut world = MemoryWorld::with_behaviour(sources);
        let e2 = BlockPos::new(2, 64, 0);
        world.put(relative(R, Direction::East), state("stone"));
        world.put(e2, state("comparator"));
        let chest = state("chest");
        assert!(world.set_block_default(R, chest, UpdateFlags::ALL));
        let updates: Vec<String> = sources
            .take()
            .into_iter()
            .filter(|l| l.starts_with("update"))
            .collect();
        assert_eq!(updates.len(), 7, "{updates:?}");
        assert_eq!(
            updates[6],
            format!(
                "update {e2} {} from {}",
                state("comparator"),
                block_id(chest)
            )
        );
        // Granite has no analog output: the six neighbours only.
        let at = BlockPos::new(0, 64, 5);
        world.put(BlockPos::new(1, 64, 5), state("stone"));
        world.put(BlockPos::new(2, 64, 5), state("comparator"));
        assert!(world.set_block_default(at, state("granite"), UpdateFlags::ALL));
        let updates = sources
            .take()
            .into_iter()
            .filter(|l| l.starts_with("update"))
            .count();
        assert_eq!(updates, 6);
    }
}
