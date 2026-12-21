//! Rail tests (M9b design D32, package RD) on [`MemoryWorld`]: a hand table of shape solves,
//! and the scenes of spike S8 rebuilt at their capture positions, triggered the way the spike
//! did (non-strict `/setblock`, a lever click, a player placement) and compared with Paper's
//! `neighbor_updates` stream position for position (`s8_paper_traces.txt`, the oracle style of
//! the M9 redstone traces), with the block states the spike read afterwards.

use plank_data::blocks::block;
use plank_items::{ItemId, ItemStack};
use plank_types::{BlockPos, GameMode, Vec3};

use super::state::{RailShape, shape};
use crate::blocks::families::state::{get_bool, name};
use crate::blocks::sign::SignEditors;
use crate::fluids;
use crate::interaction::place::place_block_item;
use crate::interaction::place_context::{Hand, Hit, Placer};
use crate::redstone::lever;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::memory::MemoryWorld;
use crate::world::ticks::{TickKind, has_scheduled_tick};
use crate::world::update_neighbours_on_block_set;
use crate::world::updater::UpdateListener;
use crate::world::{BlockWorld, Direction, UPDATE_ORDER, UPDATE_SHAPE_ORDER, relative};

// =============================================================================================
// Helpers
// =============================================================================================

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// A state written as the spike notes print it: `name[property=value,...]` (unnamed properties
/// keep their default).
fn st(text: &str) -> u16 {
    let (block_name, properties) = match text.split_once('[') {
        Some((n, rest)) => (n, rest.strip_suffix(']').expect("closing bracket")),
        None => (text, ""),
    };
    let pairs: Vec<(&str, &str)> = properties
        .split(',')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('=').expect("property=value"))
        .collect();
    block(&format!("minecraft:{block_name}"))
        .and_then(|b| b.state_with(&pairs))
        .unwrap_or_else(|| panic!("no state {text}"))
}

/// The S8 world: random ticks off, the flat world's grass at y −61 under every scene, and the
/// updater's debug listener collecting.
fn s8_world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    world.context().rules.random_tick_speed = 0;
    let grass = st("grass_block");
    for x in -30..=30 {
        for z in -25..=25 {
            world.put(p(x, -61, z), grass);
        }
    }
    world
        .context()
        .updater
        .set_listener(UpdateListener::Collect(Vec::new()));
    world
}

/// The positions reported since the last call.
fn trace(world: &mut MemoryWorld) -> Vec<BlockPos> {
    world.context().updater.take_trace()
}

/// `/setblock` without `strict`: the block written with flags 2 (and no block-entity side
/// effects), then `updateNeighboursOnBlockSet`.
fn setblock(world: &mut MemoryWorld, pos: BlockPos, new: u16) {
    let old = world.state(pos);
    world.set_block_default(
        pos,
        new,
        UpdateFlags::CLIENTS | UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS,
    );
    update_neighbours_on_block_set(world, pos, old);
}

/// Builds a scene with `/setblock`s, as the spike's (unrecorded) setup did, then forgets what it
/// reported and pushed.
fn setup(world: &mut MemoryWorld, blocks: &[(BlockPos, &str)]) {
    for &(pos, text) in blocks {
        setblock(world, pos, st(text));
    }
    trace(world);
    world.context().events.drain();
}

/// Paper's stream of the S8 window `label`.
fn paper(label: &str) -> Vec<BlockPos> {
    include_str!("s8_paper_traces.txt")
        .lines()
        .find_map(|line| {
            let (first, rest) = line.split_once(' ')?;
            (first == label).then(|| parse(rest))
        })
        .unwrap_or_else(|| panic!("no S8 window {label}"))
}

/// Positions written `(x,y,z)`.
fn parse(text: &str) -> Vec<BlockPos> {
    text.split_whitespace()
        .map(|group| {
            let inner = group.trim_start_matches('(').trim_end_matches(')');
            let v: Vec<i32> = inner.split(',').map(|n| n.parse().unwrap()).collect();
            p(v[0], v[1], v[2])
        })
        .collect()
}

fn text(trace: &[BlockPos]) -> String {
    let positions: Vec<String> = trace
        .iter()
        .map(|p| format!("({},{},{})", p.x, p.y, p.z))
        .collect();
    positions.join(" ")
}

/// Panics with both traces and the first difference when they differ.
#[track_caller]
fn assert_trace(label: &str, expected: &[BlockPos], actual: &[BlockPos]) {
    if expected == actual {
        return;
    }
    let index = expected
        .iter()
        .zip(actual)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| expected.len().min(actual.len()));
    panic!(
        "{label}: traces differ at index {index} (expected {} positions, got {})\n  expected \
         {}\n  got      {}",
        expected.len(),
        actual.len(),
        text(expected),
        text(actual)
    );
}

/// What the action reported equals Paper's window `label`.
#[track_caller]
fn assert_paper(world: &mut MemoryWorld, label: &str) {
    let got = trace(world);
    assert_trace(label, &paper(label), &got);
}

/// A tick after the action reports nothing (rails schedule nothing).
#[track_caller]
fn quiet_step(world: &mut MemoryWorld) {
    world.step(1);
    let got = trace(world);
    assert!(got.is_empty(), "the step reported {}", text(&got));
}

/// The states at `positions` equal the spike's readings.
#[track_caller]
fn assert_states(world: &MemoryWorld, expected: &[(BlockPos, &str)]) {
    for &(pos, text) in expected {
        assert_eq!(
            world.state(pos),
            st(text),
            "{pos:?}: expected {text}, got {}",
            describe(world.state(pos))
        );
    }
}

fn describe(state: u16) -> String {
    let block = plank_data::blocks::block_of_state(state).unwrap();
    let properties: Vec<String> = block
        .property_values(state)
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    format!("{}[{}]", block.name, properties.join(","))
}

/// The positions and states of the drops pushed since the outbox was last drained.
fn drops(world: &mut MemoryWorld) -> Vec<(BlockPos, u16)> {
    world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::DropResources { pos, state, .. } => Some((pos, state)),
            _ => None,
        })
        .collect()
}

/// An expected trace written entry by entry (hand-computed cases).
#[derive(Debug, Default)]
struct Expected(Vec<BlockPos>);

impl Expected {
    /// A six-neighbour update of `source` (W E D U N S).
    fn multi(mut self, source: BlockPos) -> Self {
        self.0.extend(UPDATE_ORDER.map(|d| relative(source, d)));
        self
    }

    /// The six shape updates around `changed` (W E N S D U).
    fn shapes(mut self, changed: BlockPos) -> Self {
        self.0
            .extend(UPDATE_SHAPE_ORDER.map(|d| relative(changed, d)));
        self
    }
}

/// A survival player at the origin facing `yaw` (0 south, 90 west, 180 north, 270 east).
fn player(yaw: f32) -> Placer {
    Placer {
        entity_id: 7,
        uuid: 0xAB,
        mode: GameMode::Survival,
        yaw,
        pitch: 60.0,
        eyes: Vec3::new(0.5, -58.38, 0.5),
        feet: Vec3::new(0.5, -60.0, 0.5),
        secondary_use: false,
        op_level: 0,
    }
}

/// The top face of `pos`, clicked in its centre.
fn top(pos: BlockPos) -> Hit {
    Hit {
        pos,
        face: Direction::Up,
        location: Vec3::new(
            f64::from(pos.x) + 0.5,
            f64::from(pos.y) + 1.0,
            f64::from(pos.z) + 0.5,
        ),
        inside: false,
    }
}

/// `who` places one `item` on top of `below` (Paper's capture and replay).
fn place_on(world: &mut MemoryWorld, who: &Placer, item: &str, below: BlockPos) {
    let mut stack = ItemStack::of(ItemId::from_name(&format!("minecraft:{item}")).unwrap(), 1);
    let mut signs = SignEditors::new();
    let placed = place_block_item(
        world,
        who,
        Hand::Main,
        &mut stack,
        top(below),
        &mut signs,
        true,
    );
    assert!(placed.result.consumes_action(), "{item} not placed");
}

// =============================================================================================
// Shapes
// =============================================================================================

/// One row of the shape table: the state set at C, the sides holding a rail (`N`, `S`, `W`,
/// `E`; north and south rails run north-south, west and east ones east-west), whether C has a
/// neighbour signal, and the shape C takes.
struct ShapeCase {
    placed: &'static str,
    sides: &'static str,
    signal: bool,
    expected: RailShape,
}

const fn case(
    placed: &'static str,
    sides: &'static str,
    signal: bool,
    expected: RailShape,
) -> ShapeCase {
    ShapeCase {
        placed,
        sides,
        signal,
        expected,
    }
}

/// D32's shape solving by hand: a rail set at C (non-strict `/setblock`) between rails put
/// without side effects.
const SHAPE_TABLE: [ShapeCase; 19] = [
    case("rail", "", false, RailShape::NorthSouth),
    case("rail[shape=east_west]", "", false, RailShape::EastWest),
    case("rail", "N", false, RailShape::NorthSouth),
    case("rail", "E", false, RailShape::EastWest),
    case("rail", "NS", false, RailShape::NorthSouth),
    case("rail", "WE", false, RailShape::EastWest),
    case("rail", "SE", false, RailShape::SouthEast),
    case("rail", "SW", false, RailShape::SouthWest),
    case("rail", "NW", false, RailShape::NorthWest),
    case("rail", "NE", false, RailShape::NorthEast),
    // T: the curve tie-break, unpowered N-W, N-E, S-W, S-E (the last that fits wins) ...
    case("rail", "NSE", false, RailShape::SouthEast),
    case("rail", "NSW", false, RailShape::SouthWest),
    case("rail", "WEN", false, RailShape::NorthEast),
    // ... powered S-E, S-W, N-E, N-W.
    case("rail", "NSE", true, RailShape::NorthEast),
    case("rail", "WES", true, RailShape::SouthWest),
    // All four sides.
    case("rail", "NSWE", false, RailShape::SouthEast),
    case("rail", "NSWE", true, RailShape::NorthWest),
    // Straight rails have no curves: a corner keeps the current shape.
    case("powered_rail", "SE", false, RailShape::NorthSouth),
    case(
        "activator_rail[shape=east_west]",
        "NW",
        false,
        RailShape::EastWest,
    ),
];

/// The hand table of D32's shape solving ([`SHAPE_TABLE`]), slopes, a neighbour with both ends
/// taken, and a free neighbour connecting back.
#[test]
fn rail_shapes_table() {
    const C: BlockPos = p(0, -60, 0);
    let ns = "rail[shape=north_south]";
    let ew = "rail[shape=east_west]";
    for (i, row) in SHAPE_TABLE.iter().enumerate() {
        let mut world = s8_world();
        for side in row.sides.chars() {
            let (direction, text) = match side {
                'N' => (Direction::North, ns),
                'S' => (Direction::South, ns),
                'W' => (Direction::West, ew),
                _ => (Direction::East, ew),
            };
            world.put(relative(C, direction), st(text));
        }
        if row.signal {
            // The rail sits on a redstone block: a neighbour signal at C.
            world.put(p(0, -61, 0), st("redstone_block"));
        }
        setblock(&mut world, C, st(row.placed));
        assert_eq!(
            shape(world.state(C)),
            row.expected,
            "row {i}: {} with {}",
            row.placed,
            row.sides
        );
    }

    // Slopes: a straight shape ascends toward a side whose cell one block up holds a rail.
    for (side, expected) in [
        (Direction::North, RailShape::AscendingNorth),
        (Direction::South, RailShape::AscendingSouth),
        (Direction::West, RailShape::AscendingWest),
        (Direction::East, RailShape::AscendingEast),
    ] {
        let mut world = s8_world();
        let high = relative(C, side);
        let axis = if matches!(side, Direction::North | Direction::South) {
            ns
        } else {
            ew
        };
        world.put(high, st("stone"));
        world.put(relative(high, Direction::Up), st(axis));
        setblock(&mut world, C, st("rail"));
        assert_eq!(shape(world.state(C)), expected, "{side:?}");
    }

    // A neighbour whose two ends are taken does not count, and is not turned.
    let n = relative(C, Direction::North);
    let mut world = s8_world();
    world.put(p(-1, -60, -1), st(ew));
    world.put(n, st(ew));
    world.put(p(1, -60, -1), st(ew));
    setblock(&mut world, C, st("rail[shape=east_west]"));
    assert_eq!(shape(world.state(C)), RailShape::EastWest);
    assert_eq!(shape(world.state(n)), RailShape::EastWest);

    // A free neighbour connects back: a north-south rail west of C turns east-west.
    let w = relative(C, Direction::West);
    let mut world = s8_world();
    world.put(w, st(ns));
    setblock(&mut world, C, st("rail"));
    assert_eq!(shape(world.state(C)), RailShape::EastWest);
    assert_eq!(shape(world.state(w)), RailShape::EastWest);
}

/// S8 A and A2: a plain rail set between a rail to its west and one to its south curves
/// south-west, by command and by a player.
#[test]
fn curve_matches_s8() {
    let ns = "rail[shape=north_south]";
    let ew = "rail[shape=east_west]";
    // S8 A: a curve by command; the neighbours re-solve to the states they hold (nothing
    // sent): multi C, shapes C (the solve's write), multi C (`/setblock`).
    let mut world = s8_world();
    let (west, south, centre) = (p(-21, -60, -20), p(-20, -60, -19), p(-20, -60, -20));
    setup(&mut world, &[(west, ew), (south, ns)]);
    setblock(&mut world, centre, st("rail"));
    let expected = Expected::default()
        .multi(centre)
        .shapes(centre)
        .multi(centre)
        .0;
    assert_trace("A by hand", &expected, &paper("s8_a_curve_place"));
    assert_paper(&mut world, "s8_a_curve_place");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (west, "rail[shape=east_west]"),
            (south, "rail[shape=north_south]"),
            (centre, "rail[shape=south_west]"),
        ],
    );

    // S8 A2: the same curve placed by a player.
    let mut world = s8_world();
    let (west, south, centre) = (p(-4, -60, -2), p(-3, -60, -1), p(-3, -60, -2));
    setup(&mut world, &[(west, ew), (south, ns)]);
    place_on(&mut world, &player(180.0), "rail", p(-3, -61, -2));
    // The trace is `player_placed_curve_trace`'s.
    trace(&mut world);
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (west, "rail[shape=east_west]"),
            (centre, "rail[shape=south_west]"),
        ],
    );
}

/// S8 A2's trace: a player placement whose `onPlace` changed the state skips the placing
/// write's own neighbour and shape updates; only the solve's write reports (12 positions).
/// Paper's capture replay compares the state before and after `onPlace`, and so does
/// [`crate::interaction::place::Capture::replay`].
#[test]
fn player_placed_curve_trace() {
    let mut world = s8_world();
    setup(
        &mut world,
        &[
            (p(-4, -60, -2), "rail[shape=east_west]"),
            (p(-3, -60, -1), "rail[shape=north_south]"),
        ],
    );
    place_on(&mut world, &player(180.0), "rail", p(-3, -61, -2));
    assert_paper(&mut world, "s8_a2_curve_player");
}

/// `getStateForPlacement`: east-west when the player faces east or west, else north-south;
/// waterlogged in a water source; survival needs a rigid top below.
#[test]
fn placement_shape_from_facing_and_water() {
    let mut world = s8_world();
    for (x, yaw, expected) in [
        (0, 0.0, RailShape::NorthSouth),
        (2, 90.0, RailShape::EastWest),
        (4, 180.0, RailShape::NorthSouth),
        (6, 270.0, RailShape::EastWest),
    ] {
        place_on(&mut world, &player(yaw), "rail", p(x, -61, 5));
        assert_eq!(shape(world.state(p(x, -60, 5))), expected, "yaw {yaw}");
    }
    let water = p(0, -60, 8);
    world.put(water, st("water"));
    place_on(&mut world, &player(0.0), "powered_rail", p(0, -61, 8));
    assert_eq!(name(world.state(water)), "minecraft:powered_rail");
    assert!(get_bool(world.state(water), "waterlogged"));
    // M11d MC: detector rails join the rail family (their shape follows the placer too).
    place_on(&mut world, &player(90.0), "detector_rail", p(8, -61, 5));
    let detector = world.state(p(8, -60, 5));
    assert_eq!(name(detector), "minecraft:detector_rail");
    assert_eq!(shape(detector), RailShape::EastWest);
    // No rigid top below (a glass pane's post): refused.
    world.put(p(4, -60, 8), st("glass_pane"));
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:rail").unwrap(), 1);
    let mut signs = SignEditors::new();
    let placed = place_block_item(
        &mut world,
        &player(0.0),
        Hand::Main,
        &mut stack,
        top(p(4, -60, 8)),
        &mut signs,
        true,
    );
    assert!(!placed.result.consumes_action());
    assert!(plank_data::blocks::is_air(world.state(p(4, -59, 8))));
}

// =============================================================================================
// The T switch
// =============================================================================================

/// S8 T: a plain rail with rails north, south and east re-solves when a signal source next to
/// it changes (the lever), and only then.
#[test]
fn t_switch_by_signal_source() {
    let mut world = s8_world();
    let centre = p(3, -60, -2);
    let north = p(3, -60, -3);
    let south = p(3, -60, -1);
    let east = p(4, -60, -2);
    let lever_pos = p(2, -60, -2);
    setup(
        &mut world,
        &[
            (north, "rail[shape=north_south]"),
            (south, "rail[shape=north_south]"),
            (east, "rail[shape=east_west]"),
        ],
    );
    setblock(&mut world, centre, st("rail"));
    assert_paper(&mut world, "s8_t_centre_place");
    assert_states(&world, &[(centre, "rail[shape=south_east]")]);

    // The lever placed: C re-solves (a signal source changed, three potential connections)
    // to the shape it has: no write.
    let off = st("lever[face=floor,facing=north,powered=false]");
    setblock(&mut world, lever_pos, off);
    assert_paper(&mut world, "s8_t_lever_place");
    assert_states(&world, &[(centre, "rail[shape=south_east]")]);

    // On: the powered tie-break turns C north-east, inside the lever's six-neighbour update.
    lever::pull(&mut world, off, lever_pos);
    assert_paper(&mut world, "s8_t_lever_on");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (centre, "rail[shape=north_east]"),
            (north, "rail[shape=north_south]"),
            (south, "rail[shape=north_south]"),
            (east, "rail[shape=east_west]"),
        ],
    );

    // Off: back to south-east.
    let on = st("lever[face=floor,facing=north,powered=true]");
    lever::pull(&mut world, on, lever_pos);
    assert_paper(&mut world, "s8_t_lever_off");
    quiet_step(&mut world);
    assert_states(&world, &[(centre, "rail[shape=south_east]")]);

    // A change that is not a signal source's does not re-solve, even with power around.
    world.put(p(3, -61, -2), st("redstone_block"));
    setblock(&mut world, p(3, -59, -2), st("stone"));
    assert_states(&world, &[(centre, "rail[shape=south_east]")]);
    // A signal source's change does.
    setblock(&mut world, p(3, -59, -2), st("redstone_block"));
    assert_states(&world, &[(centre, "rail[shape=north_east]")]);

    // A rail with four potential connections ignores signal sources (the powered tie-break
    // would give north-west).
    let mut world = s8_world();
    let cross = p(0, -60, 0);
    setup(
        &mut world,
        &[
            (p(0, -60, -1), "rail[shape=north_south]"),
            (p(0, -60, 1), "rail[shape=north_south]"),
            (p(-1, -60, 0), "rail[shape=east_west]"),
            (p(1, -60, 0), "rail[shape=east_west]"),
            (cross, "rail"),
        ],
    );
    assert_states(&world, &[(cross, "rail[shape=south_east]")]);
    setblock(&mut world, p(0, -59, 0), st("redstone_block"));
    assert_states(&world, &[(cross, "rail[shape=south_east]")]);
}

// =============================================================================================
// Powered and activator rails
// =============================================================================================

/// S8 C: ten powered rails fed from the west end: the rail next to the block and the eight
/// after it power, depth first; the tenth (nine steps away) stays off.
#[test]
fn powered_line_8() {
    let mut world = s8_world();
    let rails: Vec<BlockPos> = (10..20).map(|x| p(x, -60, -20)).collect();
    let feed = p(9, -60, -20);
    let build: Vec<(BlockPos, &str)> = rails
        .iter()
        .map(|&pos| (pos, "powered_rail[shape=east_west]"))
        .collect();
    setup(&mut world, &build);

    setblock(&mut world, feed, st("redstone_block"));
    assert_paper(&mut world, "s8_c_line_on");
    quiet_step(&mut world);
    for (i, &pos) in rails.iter().enumerate() {
        assert_eq!(get_bool(world.state(pos), "powered"), i < 9, "rail {i}");
        assert_eq!(shape(world.state(pos)), RailShape::EastWest);
    }

    setblock(&mut world, feed, st("air"));
    assert_paper(&mut world, "s8_c_line_off");
    quiet_step(&mut world);
    assert!(
        rails
            .iter()
            .all(|&pos| !get_bool(world.state(pos), "powered"))
    );
}

/// The search reads a powered rail one below a flat step, but a climbing step does not:
/// the cell below the climb is never tested, the climbed cell itself is.
#[test]
fn powered_search_flat_step_reads_below_a_climb_does_not() {
    // Flat east-west, low-end step west: the powered (and fed) rail below the step counts.
    let mut world = MemoryWorld::new();
    let flat = st("powered_rail[shape=east_west]");
    let fed = st("powered_rail[shape=east_west,powered=true]");
    world.put(p(0, 64, 0), flat);
    world.put(p(-1, 63, 0), fed);
    world.put(p(-1, 63, 1), st("redstone_block"));
    assert!(super::powered::find_powered_rail_signal(
        &world,
        p(0, 64, 0),
        flat,
        true,
        0
    ));

    // Ascending east, stepping back climbs to (1, 65, 0): the fed rail below that
    // cell is not read, whatever it carries.
    let mut world = MemoryWorld::new();
    let slope = st("powered_rail[shape=ascending_east]");
    world.put(p(0, 64, 0), slope);
    world.put(p(1, 63, 0), fed);
    world.put(p(1, 63, 1), st("redstone_block"));
    assert!(!super::powered::find_powered_rail_signal(
        &world,
        p(0, 64, 0),
        slope,
        false,
        0
    ));
    // The climbed cell itself, fed, is found.
    world.put(p(1, 65, 0), fed);
    world.put(p(1, 65, 1), st("redstone_block"));
    assert!(super::powered::find_powered_rail_signal(
        &world,
        p(0, 64, 0),
        slope,
        false,
        0
    ));
}

/// S8 D: powered and activator rails on one line never power each other; the activator rail
/// beside the first powered rail turned north-south toward it when built and stays off.
#[test]
fn activator_separate_from_powered() {
    let mut world = s8_world();
    let powered = [p(10, -60, -12), p(11, -60, -12)];
    let activators = [p(12, -60, -12), p(13, -60, -12)];
    let beside = p(10, -60, -11);
    setup(
        &mut world,
        &[
            (powered[0], "powered_rail[shape=east_west]"),
            (powered[1], "powered_rail[shape=east_west]"),
            (activators[0], "activator_rail[shape=east_west]"),
            (activators[1], "activator_rail[shape=east_west]"),
            (beside, "activator_rail[shape=east_west]"),
        ],
    );
    assert_states(
        &world,
        &[
            (powered[0], "powered_rail[shape=east_west]"),
            (beside, "activator_rail[shape=north_south]"),
        ],
    );

    setblock(&mut world, p(9, -60, -12), st("redstone_block"));
    assert_paper(&mut world, "s8_d_feed_west");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (powered[0], "powered_rail[shape=east_west,powered=true]"),
            (powered[1], "powered_rail[shape=east_west,powered=true]"),
            (activators[0], "activator_rail[shape=east_west]"),
            (activators[1], "activator_rail[shape=east_west]"),
            (beside, "activator_rail[shape=north_south]"),
        ],
    );

    setblock(&mut world, p(14, -60, -12), st("redstone_block"));
    assert_paper(&mut world, "s8_d_feed_east");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (powered[1], "powered_rail[shape=east_west,powered=true]"),
            (
                activators[0],
                "activator_rail[shape=east_west,powered=true]",
            ),
            (
                activators[1],
                "activator_rail[shape=east_west,powered=true]",
            ),
            (beside, "activator_rail[shape=north_south]"),
        ],
    );
}

// =============================================================================================
// Slopes, support and removal
// =============================================================================================

/// S8 B: a rail placed south of a block carrying a rail ascends north; removed, its old slope
/// updates the neighbours above it. The powered slope's placement runs its old straight
/// state's removal updates first (self, below), then its own step as one entry; powered from
/// the side, it powers the upper rail through the slope, and both go off again.
#[test]
fn slope_updates_above() {
    let mut world = s8_world();
    let block = p(-20, -60, -11);
    let upper = p(-20, -59, -11);
    let lower = p(-20, -60, -10);
    setup(
        &mut world,
        &[(block, "stone"), (upper, "rail[shape=north_south]")],
    );
    setblock(&mut world, lower, st("rail"));
    assert_paper(&mut world, "s8_b_slope_place");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (upper, "rail[shape=north_south]"),
            (lower, "rail[shape=ascending_north]"),
        ],
    );
    setblock(&mut world, lower, st("air"));
    assert_paper(&mut world, "s8_b_slope_remove");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[(upper, "rail[shape=north_south]"), (lower, "air")],
    );

    let block = p(-24, -60, -11);
    let upper = p(-24, -59, -11);
    let lower = p(-24, -60, -10);
    let power = p(-25, -60, -10);
    setup(
        &mut world,
        &[(block, "stone"), (upper, "powered_rail[shape=north_south]")],
    );
    setblock(&mut world, lower, st("powered_rail"));
    assert_paper(&mut world, "s8_b_powered_slope_place");
    assert_states(&world, &[(lower, "powered_rail[shape=ascending_north]")]);
    setblock(&mut world, power, st("redstone_block"));
    assert_paper(&mut world, "s8_b_powered_slope_on");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (upper, "powered_rail[shape=north_south,powered=true]"),
            (lower, "powered_rail[shape=ascending_north,powered=true]"),
        ],
    );
    setblock(&mut world, power, st("air"));
    assert_paper(&mut world, "s8_b_powered_slope_off");
    assert_states(
        &world,
        &[
            (upper, "powered_rail[shape=north_south]"),
            (lower, "powered_rail[shape=ascending_north]"),
        ],
    );
}

/// A rail whose rigid support goes drops and is removed; S8 I: a powered rail placed toward a
/// floating rail ascends toward a high side without support and removes itself inside its own
/// solve write (its old straight state's update of the cell below reaches it), and its slope
/// removal then removes the floating rail: Paper's early return changes nothing here.
#[test]
fn unsupported_rail_drops() {
    let mut world = s8_world();
    let rail = p(0, -60, 3);
    setup(&mut world, &[(rail, "rail")]);
    setblock(&mut world, p(0, -61, 3), st("air"));
    assert!(plank_data::blocks::is_air(world.state(rail)));
    assert_eq!(drops(&mut world), [(rail, st("rail"))]);
    // A rail on a block whose top is not rigid (a glass pane) goes too.
    let rail = p(2, -60, 3);
    setup(&mut world, &[(rail, "powered_rail")]);
    setblock(&mut world, p(2, -61, 3), st("glass_pane"));
    assert!(plank_data::blocks::is_air(world.state(rail)));
    assert_eq!(drops(&mut world).len(), 1);

    let upper = p(20, -59, 9);
    let lower = p(20, -60, 10);
    setup(&mut world, &[(upper, "rail[shape=north_south]")]);
    setblock(&mut world, lower, st("powered_rail"));
    assert_paper(&mut world, "s8_i_self_removal_place");
    quiet_step(&mut world);
    assert_states(&world, &[(upper, "air"), (lower, "air")]);
    let dropped: Vec<BlockPos> = drops(&mut world).into_iter().map(|(pos, _)| pos).collect();
    assert_eq!(dropped, [lower, upper]);
}

/// S8 E: an ascending rail whose high side loses its block (which also carried the upper rail)
/// is removed after the upper rail (the block's up face comes before its south face); plain
/// rails, then powered rails, whose removal adds their self and below updates.
#[test]
fn ascending_needs_high_side() {
    for (label, x, rail) in [
        ("s8_e_plain_support_removed", 20, "rail"),
        ("s8_e_powered_support_removed", 24, "powered_rail"),
    ] {
        let mut world = s8_world();
        let block = p(x, -60, -1);
        let upper = p(x, -59, -1);
        let lower = p(x, -60, 0);
        setup(
            &mut world,
            &[
                (block, "stone"),
                (upper, &format!("{rail}[shape=north_south]")),
                (lower, rail),
            ],
        );
        assert_eq!(shape(world.state(lower)), RailShape::AscendingNorth);
        setblock(&mut world, block, st("air"));
        assert_paper(&mut world, label);
        quiet_step(&mut world);
        assert_states(&world, &[(block, "air"), (upper, "air"), (lower, "air")]);
        let dropped: Vec<BlockPos> = drops(&mut world).into_iter().map(|(pos, _)| pos).collect();
        assert_eq!(dropped, [upper, lower], "{label}");
    }

    // The high side's block still standing keeps the slope.
    let mut world = s8_world();
    let lower = p(0, -60, 0);
    setup(
        &mut world,
        &[
            (p(0, -60, -1), "stone"),
            (p(0, -59, -1), "rail[shape=north_south]"),
            (lower, "rail"),
        ],
    );
    setblock(&mut world, p(1, -60, 0), st("stone"));
    assert_eq!(shape(world.state(lower)), RailShape::AscendingNorth);
}

/// Paper's rail fix (D32 amendment, S8 cases G and H).
///
/// G: a powered rail set floating between a powered rail and a plain rail is removed during
/// its own solve write; Paper stops there, so the south rail keeps `east_west` (vanilla turns
/// it toward the empty cell, 127 positions). H: a powered rail whose neighbour's connection
/// powered it while it was being placed runs its own step on the world's (powered) state: no
/// extra update of the block below (vanilla 67 positions).
#[test]
fn paper_rail_fix_cases() {
    let mut world = s8_world();
    let north = p(-20, -59, 9);
    let centre = p(-20, -59, 10);
    let south = p(-20, -59, 11);
    setup(
        &mut world,
        &[
            (p(-20, -60, 9), "stone"),
            (p(-20, -60, 11), "stone"),
            (north, "powered_rail[shape=north_south]"),
            (south, "rail[shape=east_west]"),
            (p(-19, -59, 10), "redstone_block"),
        ],
    );
    setblock(
        &mut world,
        centre,
        st("powered_rail[shape=east_west,powered=true]"),
    );
    assert_paper(&mut world, "s8_g_fix_floating_place");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (north, "powered_rail[shape=north_south]"),
            (centre, "air"),
            (south, "rail[shape=east_west]"),
        ],
    );
    assert_eq!(drops(&mut world).len(), 1);

    let mut world = s8_world();
    let north = p(10, -60, 9);
    let centre = p(10, -60, 10);
    setup(
        &mut world,
        &[
            (p(10, -60, 8), "redstone_block"),
            (north, "powered_rail[shape=east_west]"),
        ],
    );
    assert_states(
        &world,
        &[(north, "powered_rail[shape=east_west,powered=true]")],
    );
    setblock(&mut world, centre, st("powered_rail"));
    assert_paper(&mut world, "s8_h_fix_stale_power_place");
    quiet_step(&mut world);
    assert_states(
        &world,
        &[
            (north, "powered_rail[shape=north_south,powered=true]"),
            (centre, "powered_rail[shape=north_south,powered=true]"),
        ],
    );
}

/// A waterlogged rail schedules its water tick on a shape update; a dry one does not.
#[test]
fn waterlogged_rail_schedules_water() {
    let mut world = s8_world();
    let wet = p(0, -60, 0);
    let dry = p(0, -60, 4);
    world.put(wet, st("rail[waterlogged=true]"));
    world.put(dry, st("rail"));
    for rail in [wet, dry] {
        world.set_block_default(
            relative(rail, Direction::East),
            st("stone"),
            UpdateFlags::ALL,
        );
    }
    assert!(has_scheduled_tick(
        &world,
        TickKind::Fluid,
        wet,
        fluids::WATER
    ));
    assert!(!has_scheduled_tick(
        &world,
        TickKind::Fluid,
        dry,
        fluids::WATER
    ));
    assert_eq!(world.state(wet), st("rail[waterlogged=true]"));
    // Removed for lack of support, a waterlogged rail leaves its water.
    setblock(&mut world, p(0, -61, 0), st("air"));
    assert_eq!(world.state(wet), st("water"));
}

/// S8 J: a detector rail beside a placed rail counts as a rail and is turned toward it.
#[test]
fn detector_rail_counts_as_neighbour() {
    let mut world = s8_world();
    let detector = p(-21, -60, 20);
    let south = p(-20, -60, 21);
    let centre = p(-20, -60, 20);
    setup(
        &mut world,
        &[
            (detector, "detector_rail[shape=north_south]"),
            (south, "rail[shape=north_south]"),
        ],
    );
    setblock(&mut world, centre, st("rail"));
    trace(&mut world);
    assert_states(
        &world,
        &[
            (detector, "detector_rail[shape=east_west]"),
            (south, "rail[shape=north_south]"),
            (centre, "rail[shape=south_west]"),
        ],
    );
}

/// S8 J's trace: the detector's write sends its old straight state's removal updates (self,
/// below): a detector state's `affectNeighborsAfterRemoval` reaches
/// [`super::affect_neighbors_after_removal`] although its family stays deferred.
#[test]
fn detector_rail_neighbour_trace() {
    let mut world = s8_world();
    setup(
        &mut world,
        &[
            (p(-21, -60, 20), "detector_rail[shape=north_south]"),
            (p(-20, -60, 21), "rail[shape=north_south]"),
        ],
    );
    setblock(&mut world, p(-20, -60, 20), st("rail"));
    assert_paper(&mut world, "s8_j_detector_place");
}
