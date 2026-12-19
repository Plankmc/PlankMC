//! M9 W4-TR: redstone and piston update orders on [`MemoryWorld`] through the neighbour
//! updater's debug listener (M9 design D30, RS §7.4).
//!
//! Each test builds a small contraption with side-effect-free writes, turns the updater's
//! listener on ([`UpdateListener::Collect`]), triggers the contraption the way a player or a
//! command would, and compares the positions the listener reported, tick by tick, with the
//! expected trace. Where Paper's stream was captured (spike S1: the lever click, the `/setblock`
//! of a redstone block and the repeater tick; the M9 W4-TR differential suite: the torch flip and
//! the piston push) the expectation is Paper's stream, position for position; it is also written
//! entry by entry the way the updater reports them, which documents what each part is:
//!
//! * a six-neighbour update reports its targets W E D U N S (minus a skipped face), and again in
//!   full each time it resumes after a nested layer ran;
//! * a shape update reports the position being updated; the six shape updates around a changed
//!   block come W E N S D U, one entry each;
//! * a single neighbour update reports its position.
//!
//! ```text
//! cargo nextest run -p plank-game --test redstone_traces
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use plank_data::blocks::block;
use plank_game::blocks::families::state::{get, get_bool};
use plank_game::redstone::lever;
use plank_game::world::events::WorldEvent;
use plank_game::world::flags::UpdateFlags;
use plank_game::world::memory::MemoryWorld;
use plank_game::world::updater::UpdateListener;
use plank_game::world::{BlockWorld, update_neighbours_on_block_set};
use plank_types::BlockPos;

// =============================================================================================
// Helpers
// =============================================================================================

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// A state written as the spike notes print it: `name[property=value,...]` (namespace
/// optional; unnamed properties keep their default).
fn state(text: &str) -> u16 {
    let (name, properties) = match text.split_once('[') {
        Some((name, rest)) => (name, rest.strip_suffix(']').expect("closing bracket")),
        None => (text, ""),
    };
    let name = if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    };
    let pairs: Vec<(&str, &str)> = properties
        .split(',')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('=').expect("property=value"))
        .collect();
    block(&name)
        .and_then(|b| b.state_with(&pairs))
        .unwrap_or_else(|| panic!("no state {text}"))
}

/// The neighbours of a six-neighbour update, W E D U N S.
const UPDATE_ORDER: [(i32, i32, i32); 6] = [
    (-1, 0, 0),
    (1, 0, 0),
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
];

/// The six shape updates around a changed block, W E N S D U.
const SHAPE_ORDER: [(i32, i32, i32); 6] = [
    (-1, 0, 0),
    (1, 0, 0),
    (0, 0, -1),
    (0, 0, 1),
    (0, -1, 0),
    (0, 1, 0),
];

/// `Direction.values()`: D U N S W E (a redstone torch's `onPlace` updates around each).
const DIRECTION_VALUES: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

fn offset(pos: BlockPos, (dx, dy, dz): (i32, i32, i32)) -> BlockPos {
    p(pos.x + dx, pos.y + dy, pos.z + dz)
}

/// An expected trace, entry by entry.
#[derive(Debug, Default, Clone)]
struct Expected(Vec<BlockPos>);

impl Expected {
    fn new() -> Self {
        Self::default()
    }

    /// A six-neighbour update of `source` (or its resumption).
    fn multi(mut self, source: BlockPos) -> Self {
        self.0.extend(UPDATE_ORDER.map(|o| offset(source, o)));
        self
    }

    /// A six-neighbour update of `source` without the neighbour at `skip`.
    fn multi_except(mut self, source: BlockPos, skip: (i32, i32, i32)) -> Self {
        self.0.extend(
            UPDATE_ORDER
                .into_iter()
                .filter(|o| *o != skip)
                .map(|o| offset(source, o)),
        );
        self
    }

    /// The six shape updates around `changed`.
    fn shapes(mut self, changed: BlockPos) -> Self {
        self.0.extend(SHAPE_ORDER.map(|o| offset(changed, o)));
        self
    }

    /// One single neighbour update or shape update.
    fn single(mut self, pos: BlockPos) -> Self {
        self.0.push(pos);
        self
    }

    fn build(self) -> Vec<BlockPos> {
        self.0
    }
}

/// Positions written `(x,y,z)` (the notation of the spike notes; anything between the groups is
/// ignored).
fn parse(text: &str) -> Vec<BlockPos> {
    let mut positions = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('(') {
        let end = start + rest[start..].find(')').expect("closing parenthesis");
        let numbers: Vec<i32> = rest[start + 1..end]
            .split(',')
            .map(|n| n.trim().parse().expect("a coordinate"))
            .collect();
        assert_eq!(numbers.len(), 3, "{}", &rest[start..=end]);
        positions.push(p(numbers[0], numbers[1], numbers[2]));
        rest = &rest[end + 1..];
    }
    positions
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

/// A world with random ticks off, a grass floor at y -61 under the test area, and the
/// listener collecting.
fn world() -> MemoryWorld {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut world = MemoryWorld::new();
    world.context().rules.random_tick_speed = 0;
    let grass = state("grass_block");
    for x in -4..=8 {
        for z in -6..=14 {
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
    assert!(world.set_block_default(
        pos,
        new,
        UpdateFlags::CLIENTS | UpdateFlags::SKIP_BLOCK_ENTITY_SIDE_EFFECTS,
    ));
    update_neighbours_on_block_set(world, pos, old);
}

/// Runs one tick and returns what the listener reported during it.
fn step(world: &mut MemoryWorld) -> Vec<BlockPos> {
    world.step(1);
    trace(world)
}

/// Runs `n` ticks that must report nothing.
#[track_caller]
fn quiet_steps(world: &mut MemoryWorld, label: &str, n: u32) {
    for i in 1..=n {
        let got = step(world);
        assert!(got.is_empty(), "{label} {i}/{n}: {}", text(&got));
    }
}

/// The block events queued for clients since the last call (the outbox is emptied).
fn block_events(world: &mut MemoryWorld) -> Vec<(BlockPos, u8, u8)> {
    world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::BlockEvent { pos, b0, b1, .. } => Some((pos, b0, b1)),
            _ => None,
        })
        .collect()
}

// =============================================================================================
// Lever, wire and lamp (spike S1)
// =============================================================================================

/// Spike S1's lever, wire and lamp, at its positions.
const LEVER: BlockPos = p(2, -60, -3);
const WIRE: BlockPos = p(3, -60, -3);
const LAMP: BlockPos = p(4, -60, -3);

/// Paper's stream of one lever click in S1 (`notes.txt`, click 8; identical for on and off): the
/// lamp was lit at every click (the clicks came once per tick, faster than its 4-tick off delay).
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

fn lever_state(powered: bool) -> u16 {
    state(&format!("lever[face=floor,facing=north,powered={powered}]"))
}

fn wire_state(power: u8) -> u16 {
    state(&format!(
        "redstone_wire[east=side,north=none,power={power},south=none,west=side]"
    ))
}

/// The lever click written entry by entry. `lamp_lights`: the lamp turns on in the cascade (its
/// six shape updates nest inside the six-neighbour update of the wire's own position, which is
/// then reported again).
fn lever_click(lamp_lights: bool) -> Vec<BlockPos> {
    let mut expected = Expected::new()
        // `setBlock`'s flag-1 update of the lever, interrupted at its east target (the wire).
        .multi(LEVER)
        // The wire writes its power with flags 2: six shape updates, then its seven
        // six-neighbour updates in the `HashSet` order of (3, -60, -3): D, S, E, centre, U, N, W.
        .shapes(WIRE)
        .multi(offset(WIRE, (0, -1, 0)))
        .multi(offset(WIRE, (0, 0, 1)))
        .multi(offset(WIRE, (1, 0, 0)))
        .multi(WIRE);
    if lamp_lights {
        // The centre's east target is the lamp: lit with flags 2, its shape updates run, and
        // the centre's entry resumes.
        expected = expected.shapes(LAMP).multi(WIRE);
    }
    expected
        .multi(offset(WIRE, (0, 1, 0)))
        .multi(offset(WIRE, (0, 0, -1)))
        .multi(offset(WIRE, (-1, 0, 0)))
        // The lever's entry resumes, then `setBlock`'s shape updates, then the lever's own
        // updates of its position and of the block it is attached to.
        .multi(LEVER)
        .shapes(LEVER)
        .multi(LEVER)
        .multi(offset(LEVER, (0, -1, 0)))
        .build()
}

/// A lever turned off with the wire at 15 and the lamp lit: exactly S1's click; the lamp goes
/// out 4 ticks later with its six shape updates (flags 2).
#[test]
fn lever_off_matches_s1_then_lamp_off_after_4() {
    let mut world = world();
    world.put(LEVER, lever_state(true));
    world.put(WIRE, wire_state(15));
    world.put(LAMP, state("redstone_lamp[lit=true]"));
    trace(&mut world);

    lever::pull(&mut world, lever_state(true), LEVER);
    let got = trace(&mut world);
    let paper = parse(S1_LEVER_CLICK);
    assert_eq!(paper.len(), 78);
    assert_trace("written S1 stream", &paper, &lever_click(false));
    assert_trace("lever off", &paper, &got);
    assert_eq!(world.state(LEVER), lever_state(false));
    assert_eq!(world.state(WIRE), wire_state(0));
    assert!(get_bool(world.state(LAMP), "lit"));

    quiet_steps(&mut world, "lamp still lit", 3);
    let got = step(&mut world);
    assert_trace(
        "lamp off at step 4",
        &Expected::new().shapes(LAMP).build(),
        &got,
    );
    assert!(!get_bool(world.state(LAMP), "lit"));
    quiet_steps(&mut world, "after the lamp", 2);
}

/// A lever turned on with everything off: S1's click with the lamp lighting inside the
/// cascade; nothing happens in the next ticks.
#[test]
fn lever_on_lights_the_lamp_in_the_cascade() {
    let mut world = world();
    world.put(LEVER, lever_state(false));
    world.put(WIRE, wire_state(0));
    world.put(LAMP, state("redstone_lamp[lit=false]"));
    trace(&mut world);

    lever::pull(&mut world, lever_state(false), LEVER);
    let got = trace(&mut world);
    assert_eq!(got.len(), 78 + 12);
    assert_trace("lever on", &lever_click(true), &got);
    assert_eq!(world.state(WIRE), wire_state(15));
    assert!(get_bool(world.state(LAMP), "lit"));
    quiet_steps(&mut world, "after the click", 5);
}

// =============================================================================================
// Torch flip
// =============================================================================================

/// The torch flip of the differential suite (`differential_redstone`, `redstone_wires`, the
/// "flip" records): a stone block with a lit torch on top and a lever on its east face.
const TORCH_BLOCK: BlockPos = p(-3, -60, 3);
const TORCH: BlockPos = p(-3, -59, 3);
const TORCH_LEVER: BlockPos = p(-2, -60, 3);

/// Paper's stream of the lever click (`flip: lever on`; the same for off).
const PAPER_FLIP_LEVER: &str = "(-3,-60,3) (-1,-60,3) (-2,-61,3) (-2,-59,3) (-2,-60,2) \
    (-2,-60,4) (-3,-60,3) (-1,-60,3) (-2,-60,2) (-2,-60,4) (-2,-61,3) (-2,-59,3) (-3,-60,3) \
    (-1,-60,3) (-2,-61,3) (-2,-59,3) (-2,-60,2) (-2,-60,4) (-4,-60,3) (-2,-60,3) (-3,-61,3) \
    (-3,-59,3) (-3,-60,2) (-3,-60,4)";

/// Paper's stream of the torch's flip (`flip on 2/4`; the same for `flip off 2/4`).
const PAPER_FLIP_TORCH: &str = "(-4,-60,3) (-2,-60,3) (-3,-61,3) (-3,-59,3) (-3,-60,2) \
    (-3,-60,4) (-4,-58,3) (-2,-58,3) (-3,-59,3) (-3,-57,3) (-3,-58,2) (-3,-58,4) (-4,-59,2) \
    (-2,-59,2) (-3,-60,2) (-3,-58,2) (-3,-59,1) (-3,-59,3) (-4,-59,4) (-2,-59,4) (-3,-60,4) \
    (-3,-58,4) (-3,-59,3) (-3,-59,5) (-5,-59,3) (-3,-59,3) (-4,-60,3) (-4,-58,3) (-4,-59,2) \
    (-4,-59,4) (-3,-59,3) (-1,-59,3) (-2,-60,3) (-2,-58,3) (-2,-59,2) (-2,-59,4) (-4,-59,3) \
    (-2,-59,3) (-3,-60,3) (-3,-58,3) (-3,-59,2) (-3,-59,4) (-4,-59,3) (-2,-59,3) (-3,-59,2) \
    (-3,-59,4) (-3,-60,3) (-3,-58,3)";

fn wall_lever(powered: bool) -> u16 {
    state(&format!("lever[face=wall,facing=east,powered={powered}]"))
}

/// The torch's flip in its tick: `setBlock` with flags 3, whose `onPlace` updates around each
/// of the torch's six neighbours (D U N S W E) one run each, then the flag-1 update of the
/// torch, then its six shape updates.
fn torch_flip() -> Vec<BlockPos> {
    let mut expected = Expected::new();
    for o in DIRECTION_VALUES {
        expected = expected.multi(offset(TORCH, o));
    }
    expected.multi(TORCH).shapes(TORCH).build()
}

/// The lever on the torch's block: `setBlock`'s update and shape updates, then the lever's
/// updates of its position and of its block (whose top neighbour, the torch, schedules a tick).
fn torch_lever_click() -> Vec<BlockPos> {
    Expected::new()
        .multi(TORCH_LEVER)
        .shapes(TORCH_LEVER)
        .multi(TORCH_LEVER)
        .multi(TORCH_BLOCK)
        .build()
}

/// A lever powers the torch's block: the torch goes out 2 ticks later and comes back 2 ticks
/// after the lever is turned off.
#[test]
fn torch_flip_two_ticks_after_its_block() {
    let mut world = world();
    world.put(TORCH_BLOCK, state("stone"));
    world.put(TORCH, state("redstone_torch[lit=true]"));
    world.put(TORCH_LEVER, wall_lever(false));
    trace(&mut world);
    assert_trace(
        "written lever click",
        &parse(PAPER_FLIP_LEVER),
        &torch_lever_click(),
    );
    assert_trace("written flip", &parse(PAPER_FLIP_TORCH), &torch_flip());

    for (powered, lit) in [(true, false), (false, true)] {
        lever::pull(&mut world, wall_lever(!powered), TORCH_LEVER);
        assert_trace(
            &format!("lever powered={powered}"),
            &parse(PAPER_FLIP_LEVER),
            &trace(&mut world),
        );
        assert_ne!(get_bool(world.state(TORCH), "lit"), lit);
        quiet_steps(&mut world, "torch waits", 1);
        let got = step(&mut world);
        assert_trace(
            &format!("torch lit={lit} at step 2"),
            &parse(PAPER_FLIP_TORCH),
            &got,
        );
        assert_eq!(get_bool(world.state(TORCH), "lit"), lit);
        quiet_steps(&mut world, "after the flip", 3);
    }
}

// =============================================================================================
// Repeater tick (spikes S1 and S7)
// =============================================================================================

/// Spike S1's contraption E: an input spot, a repeater facing west (delay 1) east of it, a lamp
/// in front of the repeater.
const INPUT: BlockPos = p(2, -60, 12);
const REPEATER: BlockPos = p(3, -60, 12);
const REPEATER_LAMP: BlockPos = p(4, -60, 12);

/// Paper's stream of the RCON `setblock 2 -60 12 redstone_block` in S1.
const S1_INPUT_E: &str = "(1, -60, 12) (3, -60, 12) (2, -60, 11) (2, -60, 13) (2, -61, 12) \
    (2, -59, 12) (1, -60, 12) (3, -60, 12) (2, -61, 12) (2, -59, 12) (2, -60, 11) (2, -60, 13)";

/// Paper's stream of the repeater's tick in S1 (step 2 after the input).
const S1_REPEATER_TICK: &str = "(4, -60, 12) (3, -60, 12) (5, -60, 12) (4, -60, 11) \
    (4, -60, 13) (4, -61, 12) (4, -59, 12) (5, -60, 12) (4, -61, 12) (4, -59, 12) (4, -60, 11) \
    (4, -60, 13) (2, -60, 12) (4, -60, 12) (3, -60, 11) (3, -60, 13) (3, -61, 12) (3, -59, 12)";

fn repeater_state(powered: bool) -> u16 {
    state(&format!(
        "repeater[delay=1,facing=west,locked=false,powered={powered}]"
    ))
}

/// The repeater's flip in its tick: written with flags 2; its `onPlace` (a state change) gives
/// the lamp in front a single update and updates the lamp's neighbours but itself (west); only
/// then the repeater's six shape updates. `lamp_shapes`: the lamp lights at once (flags 2: its
/// six shape updates nest after its single update).
fn repeater_flip(lamp_shapes: bool) -> Vec<BlockPos> {
    let mut expected = Expected::new().single(REPEATER_LAMP);
    if lamp_shapes {
        expected = expected.shapes(REPEATER_LAMP);
    }
    expected
        .multi_except(REPEATER_LAMP, (-1, 0, 0))
        .shapes(REPEATER)
        .build()
}

/// The `/setblock` of the input: six shape updates, then the block's six-neighbour update.
fn input_set() -> Vec<BlockPos> {
    Expected::new().shapes(INPUT).multi(INPUT).build()
}

/// S1 and S7: the input set by `/setblock` (S1's 12 positions); the repeater turns on at step 2
/// (S1's 18 positions) with its lamp; the input removed, the repeater turns off at step 2 and
/// the lamp 4 steps after it (S7: step 6).
#[test]
fn repeater_tick_matches_s1_and_lamp_off_four_after_it() {
    let mut world = world();
    world.put(REPEATER, repeater_state(false));
    world.put(REPEATER_LAMP, state("redstone_lamp[lit=false]"));
    trace(&mut world);

    setblock(&mut world, INPUT, state("redstone_block"));
    let got = trace(&mut world);
    assert_trace("written S1 input", &parse(S1_INPUT_E), &input_set());
    assert_trace("input placed", &parse(S1_INPUT_E), &got);

    quiet_steps(&mut world, "repeater waits", 1);
    let got = step(&mut world);
    assert_trace(
        "written S1 repeater tick",
        &parse(S1_REPEATER_TICK),
        &repeater_flip(true),
    );
    assert_trace("repeater on at step 2", &parse(S1_REPEATER_TICK), &got);
    assert_eq!(world.state(REPEATER), repeater_state(true));
    assert!(get_bool(world.state(REPEATER_LAMP), "lit"));
    quiet_steps(&mut world, "on", 3);

    // S7: the input goes; the repeater turns off at step 2, the lamp at step 6.
    setblock(&mut world, INPUT, 0);
    assert_trace("input removed", &input_set(), &trace(&mut world));
    quiet_steps(&mut world, "repeater waits", 1);
    let got = step(&mut world);
    assert_trace("repeater off at step 2", &repeater_flip(false), &got);
    assert_eq!(world.state(REPEATER), repeater_state(false));
    assert!(get_bool(world.state(REPEATER_LAMP), "lit"));
    quiet_steps(&mut world, "lamp waits (steps 3 to 5)", 3);
    let got = step(&mut world);
    assert_trace(
        "lamp off at step 6",
        &Expected::new().shapes(REPEATER_LAMP).build(),
        &got,
    );
    assert!(!get_bool(world.state(REPEATER_LAMP), "lit"));
    quiet_steps(&mut world, "off", 2);
}

// =============================================================================================
// Piston push of two blocks (spike S3's lane)
// =============================================================================================

/// Spike S3's first lane: a piston facing east, stone and oak planks in front, its power spot
/// west of it (floating: nothing below). The differential suite runs the same lane at the same
/// position (`differential_redstone`, `redstone_pistons`, lane "push 2").
const PISTON: BlockPos = p(0, -57, 0);
const PISTON_POWER: BlockPos = p(-1, -57, 0);

/// Paper's stream of the event tick T (`push 2 on 1/4`).
const PAPER_PUSH_T: &str = "(2,-57,0) (4,-57,0) (3,-57,-1) (3,-57,1) (3,-58,0) (3,-56,0) \
    (1,-57,0) (3,-57,0) (2,-57,-1) (2,-57,1) (2,-58,0) (2,-56,0) (0,-57,0) (2,-57,0) (1,-57,-1) \
    (1,-57,1) (1,-58,0) (1,-56,0) (1,-57,0) (3,-57,0) (2,-58,0) (2,-56,0) (2,-57,-1) (2,-57,1) \
    (0,-57,0) (2,-57,0) (1,-58,0) (1,-56,0) (1,-57,-1) (1,-57,1) (0,-57,0) (2,-57,0) (1,-58,0) \
    (1,-56,0) (1,-57,-1) (1,-57,1) (-1,-57,0) (1,-57,0) (0,-58,0) (0,-56,0) (0,-57,-1) (0,-57,1) \
    (-1,-57,0) (1,-57,0) (0,-57,-1) (0,-57,1) (0,-58,0) (0,-56,0)";

/// Paper's stream of the landing tick T+2 (`push 2 on 3/4`).
const PAPER_PUSH_T2: &str = "(2,-57,0) (4,-57,0) (3,-58,0) (3,-56,0) (3,-57,-1) (3,-57,1) \
    (2,-57,0) (4,-57,0) (3,-57,-1) (3,-57,1) (3,-58,0) (3,-56,0) (3,-57,0) (1,-57,0) (3,-57,0) \
    (2,-58,0) (2,-56,0) (2,-57,-1) (2,-57,1) (1,-57,0) (3,-57,0) (2,-57,-1) (2,-57,1) (2,-58,0) \
    (2,-56,0) (2,-57,0) (0,-57,0) (2,-57,0) (1,-58,0) (1,-56,0) (1,-57,-1) (1,-57,1) (0,-57,0) \
    (2,-57,0) (1,-57,-1) (1,-57,1) (1,-58,0) (1,-56,0) (1,-57,0) (0,-57,0)";

/// The block `n` east of the piston.
fn lane(n: i32) -> BlockPos {
    offset(PISTON, (n, 0, 0))
}

/// The event tick written entry by entry: the moving pistons are written at the destinations,
/// farthest first, then the head's (flags 68: shape updates, no neighbour update); the old
/// positions of the pushed blocks get six-neighbour updates in reverse order, the head's
/// position one more; then the base is set extended with flags 67 (its six-neighbour update and
/// its shape updates).
fn push_event_tick() -> Vec<BlockPos> {
    Expected::new()
        .shapes(lane(3))
        .shapes(lane(2))
        .shapes(lane(1))
        .multi(lane(2))
        .multi(lane(1))
        .multi(lane(1))
        .multi(PISTON)
        .shapes(PISTON)
        .build()
}

/// The landing tick written entry by entry: the moving pistons land in ticker order (planks,
/// stone, head), each set with flags 67 (six-neighbour update, shape updates) and then updated
/// itself; the head forwards that update to the base.
fn push_landing_tick() -> Vec<BlockPos> {
    let mut expected = Expected::new();
    for n in [3, 2, 1] {
        expected = expected.multi(lane(n)).shapes(lane(n)).single(lane(n));
    }
    expected.single(PISTON).build()
}

/// The 2-block push of spike S3: the `/setblock` of the power (the piston queues event 0), the
/// event tick (Paper's 48 positions), nothing at T+1, the landing at T+2 (Paper's 40), nothing
/// after.
#[test]
fn piston_push_of_two_matches_paper() {
    let mut world = world();
    world.put(PISTON, state("piston[extended=false,facing=east]"));
    world.put(lane(1), state("stone"));
    world.put(lane(2), state("oak_planks"));
    trace(&mut world);
    block_events(&mut world);

    setblock(&mut world, PISTON_POWER, state("redstone_block"));
    assert_trace(
        "power placed",
        &Expected::new()
            .shapes(PISTON_POWER)
            .multi(PISTON_POWER)
            .build(),
        &trace(&mut world),
    );
    assert!(block_events(&mut world).is_empty());

    let got = step(&mut world);
    assert_trace(
        "written event tick",
        &parse(PAPER_PUSH_T),
        &push_event_tick(),
    );
    assert_trace("event tick T", &parse(PAPER_PUSH_T), &got);
    assert_eq!(block_events(&mut world), [(PISTON, 0, 5)]);
    assert_eq!(get(world.state(PISTON), "extended"), Some("true"));
    assert_eq!(
        world.state(lane(1)),
        state("moving_piston[facing=east,type=normal]")
    );

    quiet_steps(&mut world, "T+1", 1);
    let got = step(&mut world);
    assert_trace(
        "written landing tick",
        &parse(PAPER_PUSH_T2),
        &push_landing_tick(),
    );
    assert_trace("landing tick T+2", &parse(PAPER_PUSH_T2), &got);
    assert_eq!(
        world.state(lane(1)),
        state("piston_head[facing=east,short=false,type=normal]")
    );
    assert_eq!(world.state(lane(2)), state("stone"));
    assert_eq!(world.state(lane(3)), state("oak_planks"));
    quiet_steps(&mut world, "after the landing", 2);
}
