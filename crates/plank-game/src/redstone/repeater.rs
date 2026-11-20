//! Repeaters (`RepeaterBlock`, M9 design D28, RS §1.8): properties `facing`, `delay` (1–4),
//! `locked` and `powered`; the shared diode logic is in [`super::diode`].
//!
//! * The delay is `delay × 2` game ticks; a player who may build cycles it by use (flags 3, no
//!   sound).
//! * Locking: a repeater is locked while a powered diode points into one of its sides
//!   ([`is_locked`], read from the world each time). The `locked` property follows it at
//!   placement and on every shape update that does not come along the facing axis; the write
//!   runs `onPlace`, so the block in front hears it.
//! * `checkTickOnNeighbor`: unless locked, when `powered` differs from "has input" and no tick
//!   of the repeater is about to run this game tick, a tick in `delay` at `ExtremelyHigh` when
//!   the front is a diode not facing back, `VeryHigh` when turning off, `High` otherwise.
//! * The tick: nothing while locked; powered without input → off; unpowered → on, and when the
//!   input is already gone a tick in `delay` at `VeryHigh` (a short pulse is stretched to the
//!   delay). Both writes use flags 2.

use plank_types::BlockPos;

use super::diode;
use crate::blocks::families::state::{axis, get_int, with_bool, with_int};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::{PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::flags::UpdateFlags;
use crate::world::ticks::TickPriority;
use crate::world::{BlockWorld, Direction};

/// The strongest output (`DiodeBlock.getOutputSignal`).
const OUTPUT: i32 = 15;

/// The largest `delay` value.
pub const MAX_DELAY: i32 = 4;

/// The tick delay of `state`: `delay × 2` game ticks.
pub fn delay(state: u16) -> i32 {
    get_int(state, "delay").unwrap_or(1) * 2
}

/// `isLocked`: a powered diode points into one of the sides (diodes-only control inputs).
pub fn is_locked(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    diode::alternate_signal(world, state, pos, true) > 0
}

/// `getStateForPlacement` (repeaters); `state` is the default state, fitted to water: the
/// diode's facing, and `locked` from the sides.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let state = diode::state_for_placement(state, context);
    Some(with_bool(
        state,
        "locked",
        is_locked(world, state, context.clicked_pos()),
    ))
}

/// `updateShape` (repeaters): air when the new block below cannot carry it; otherwise, for a
/// change off the facing axis (the sides, above, below), `locked` recomputed.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    if update.direction == Direction::Down && !diode::can_survive_on(update.neighbor_state) {
        return 0;
    }
    if axis(update.direction) == axis(diode::facing(state)) {
        return state;
    }
    with_bool(
        state,
        "locked",
        is_locked(world.as_dyn(), state, update.pos),
    )
}

/// `onPlace` (repeaters, every state change): the front update.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = (old_state, moved_by_piston);
    diode::on_place(world, state, pos);
}

/// `neighborChanged` (repeaters): see [`diode::neighbor_changed`].
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    diode::neighbor_changed(world, state, pos);
}

/// `DiodeBlock.checkTickOnNeighbor` (repeaters); see the module documentation.
pub fn check_tick_on_neighbor(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if is_locked(world.as_dyn(), state, pos) {
        return;
    }
    let powered = diode::powered(state);
    let should_turn_on = diode::input_signal(world.as_dyn(), state, pos) > 0;
    if powered == should_turn_on || diode::will_tick_this_tick(world.as_dyn(), state, pos) {
        return;
    }
    let priority = if diode::should_prioritize(world.as_dyn(), state, pos) {
        TickPriority::ExtremelyHigh
    } else if powered {
        TickPriority::VeryHigh
    } else {
        TickPriority::High
    };
    diode::schedule(world, state, pos, delay(state), priority);
}

/// The scheduled block tick (repeaters); see the module documentation.
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if is_locked(world.as_dyn(), state, pos) {
        return;
    }
    let powered = diode::powered(state);
    let should_turn_on = diode::input_signal(world.as_dyn(), state, pos) > 0;
    if powered && !should_turn_on {
        world.set_block_default(
            pos,
            with_bool(state, "powered", false),
            UpdateFlags::CLIENTS,
        );
    } else if !powered {
        world.set_block_default(pos, with_bool(state, "powered", true), UpdateFlags::CLIENTS);
        if !should_turn_on {
            diode::schedule(world, state, pos, delay(state), TickPriority::VeryHigh);
        }
    }
}

/// `setPlacedBy` (repeaters): a repeater placed with an input ticks after 1.
pub fn set_placed_by(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    placer: Option<&Placer>,
) {
    let _ = placer;
    diode::set_placed_by(world, state, pos);
}

/// `isSignalSource` (repeaters): always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (repeaters): 15 towards the block in front while powered.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    let _ = (world, pos);
    diode::signal_towards(state, direction, OUTPUT)
}

/// `getDirectSignal` (repeaters): the same as [`signal`].
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    signal(world, state, pos, direction)
}

/// Whether redstone wire connects to this block from `direction` (`shouldConnectTo`,
/// repeaters): along the facing axis only, from the input or the output side.
pub fn wire_connects(state: u16, direction: Option<Direction>) -> bool {
    let facing = diode::facing(state);
    direction.is_some_and(|d| d == facing || d == facing.opposite())
}

/// `useWithoutItem` (repeaters): a player who may build cycles `delay` (flags 3).
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    if !placer.may_build() {
        return InteractionResult::Pass;
    }
    let next = get_int(state, "delay").unwrap_or(1) % MAX_DELAY + 1;
    world.set_block_default(pos, with_int(state, "delay", next), UpdateFlags::ALL);
    InteractionResult::Success(SwingSource::Client)
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemStack};
    use plank_types::{BlockPos, GameMode, Vec3};

    use super::super::diode::testing::{Traced, floor, pending, put, state};
    use super::*;
    use crate::blocks::families::state::get;
    use crate::blocks::sign::SignEditors;
    use crate::interaction::place::place_block_item;
    use crate::interaction::place_context::{Hand, Hit};
    use crate::world::block_id;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, has_scheduled_tick};

    const Y: i32 = 64;

    fn p(x: i32, z: i32) -> BlockPos {
        BlockPos::new(x, Y, z)
    }

    fn repeater(facing: &str, delay: i32) -> u16 {
        state(
            "repeater",
            &[("facing", facing), ("delay", &delay.to_string())],
        )
    }

    fn redstone_block() -> u16 {
        state("redstone_block", &[])
    }

    fn powered(world: &MemoryWorld, pos: BlockPos) -> bool {
        diode::powered(world.state(pos))
    }

    fn player(mode: GameMode, yaw: f32) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw,
            pitch: 30.0,
            eyes: Vec3::new(0.5, f64::from(Y) + 1.62, 3.5),
            feet: Vec3::new(0.5, f64::from(Y), 3.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// `/setblock` style: the input appears with flags 3 between ticks.
    fn set(world: &mut MemoryWorld, pos: BlockPos, state: u16) {
        assert!(world.set_block_default(pos, state, UpdateFlags::ALL));
    }

    #[test]
    fn repeater_priorities() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 4);
        // Turning on with a plain block in front: High.
        let at = p(0, 0);
        put(&mut world, at, repeater("east", 1));
        set(&mut world, p(1, 0), redstone_block());
        assert_eq!(pending(&world, at), Some((2, TickPriority::High as i32)));
        // Turning off: VeryHigh.
        let at = p(0, 2);
        put(
            &mut world,
            at,
            with_bool(repeater("east", 2), "powered", true),
        );
        world.put(p(1, 2), state("stone", &[]));
        set(&mut world, p(1, 2), 0);
        assert_eq!(
            pending(&world, at),
            Some((4, TickPriority::VeryHigh as i32))
        );
        // A diode in front that does not face back (here a repeater in line): ExtremelyHigh,
        // whether turning on or off.
        let at = p(0, -2);
        put(&mut world, at, repeater("east", 3));
        put(&mut world, p(-1, -2), repeater("east", 1));
        set(&mut world, p(1, -2), redstone_block());
        assert_eq!(
            pending(&world, at),
            Some((6, TickPriority::ExtremelyHigh as i32))
        );
        // Head to head: the front diode faces back, so the usual High.
        let at = p(0, 4);
        put(&mut world, at, repeater("east", 1));
        put(&mut world, p(-1, 4), repeater("west", 1));
        set(&mut world, p(1, 4), redstone_block());
        assert_eq!(pending(&world, at), Some((2, TickPriority::High as i32)));
        // Nothing to change: nothing scheduled.
        let at = p(3, 0);
        put(&mut world, at, repeater("east", 1));
        set(&mut world, p(3, 1), redstone_block());
        assert_eq!(pending(&world, at), None);
    }

    #[test]
    fn delays_follow_spike_s7() {
        // S7: inputs set between frozen ticks at game time G; a repeater with delay 1 turns on
        // at the second step, one with delay 4 at the eighth; input B removed, the repeater
        // turns off at the second step after. The block in front (a lamp in S7) hears each
        // flip in the same step.
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        floor(&mut world, Y, 6);
        let b = p(0, 0);
        let c = p(0, 3);
        put(&mut world, b, repeater("west", 1));
        put(&mut world, c, repeater("west", 4));
        set(&mut world, p(-1, 0), redstone_block());
        set(&mut world, p(-1, 3), redstone_block());
        traced.take();
        let mut on_b = None;
        let mut on_c = None;
        for step in 1..=9 {
            world.step(1);
            let heard = traced.take();
            if powered(&world, b) && on_b.is_none() {
                on_b = Some(step);
                assert!(heard.iter().any(|(pos, _)| *pos == p(1, 0)));
            }
            if powered(&world, c) && on_c.is_none() {
                on_c = Some(step);
                assert!(heard.iter().any(|(pos, _)| *pos == p(1, 3)));
            }
        }
        assert_eq!((on_b, on_c), (Some(2), Some(8)));
        // Input B removed: off at the second step.
        set(&mut world, p(-1, 0), 0);
        world.step(1);
        assert!(powered(&world, b));
        world.step(1);
        assert!(!powered(&world, b));
        assert!(powered(&world, c));
    }

    #[test]
    fn pulse_stretched_to_delay() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 3);
        // Delay 4 = 8 ticks; a 2-tick pulse at the input.
        let at = p(0, 0);
        let input = p(-1, 0);
        put(&mut world, at, repeater("west", 4));
        set(&mut world, input, redstone_block());
        world.step(2);
        set(&mut world, input, 0);
        // Turning on at 8 although the input is gone, then on for a full delay.
        let mut trace = Vec::new();
        for _ in 0..20 {
            world.step(1);
            trace.push(powered(&world, at));
        }
        let on: Vec<i64> = (3..)
            .zip(&trace)
            .filter(|(_, on)| **on)
            .map(|(t, _)| t)
            .collect();
        assert_eq!(on, (8..16).collect::<Vec<i64>>());
        // The tick that turned it on rescheduled at VeryHigh (seen through the tick list
        // after the step that turned it on).
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 3);
        put(&mut world, at, repeater("west", 1));
        set(&mut world, input, redstone_block());
        world.step(1);
        set(&mut world, input, 0);
        world.step(1);
        assert!(powered(&world, at));
        assert_eq!(
            pending(&world, at),
            Some((4, TickPriority::VeryHigh as i32))
        );
        world.step(2);
        assert!(!powered(&world, at));
    }

    #[test]
    fn lock_by_side_repeater() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        floor(&mut world, Y, 4);
        // B at the origin, input west, output east; A south of B pointing into B's side
        // (facing south: its input further south, its output north into B).
        let b = p(0, 0);
        let a = p(0, 1);
        put(&mut world, b, repeater("west", 1));
        put(&mut world, a, repeater("south", 1));
        // A turns on: B's shape update from A sets `locked`, and the write updates B's front.
        set(&mut world, p(0, 2), redstone_block());
        world.step(2);
        assert!(powered(&world, a));
        assert!(get_bool_state(&world, b, "locked"));
        let heard = traced.take();
        assert!(
            heard.contains(&(p(1, 0), block_id(world.state(b)))),
            "{heard:?}"
        );
        // B's input appears: locked, nothing scheduled.
        set(&mut world, p(-1, 0), redstone_block());
        assert_eq!(pending(&world, b), None);
        world.step(4);
        assert!(!powered(&world, b));
        // A turns off: B unlocks in the same cascade and schedules its tick (A's front update
        // reaches B before the shape update writes `locked`).
        set(&mut world, p(0, 2), 0);
        world.step(2);
        assert!(!powered(&world, a));
        assert!(!get_bool_state(&world, b, "locked"));
        assert_eq!(pending(&world, b), Some((world.game_time() + 2, -1)));
        world.step(2);
        assert!(powered(&world, b));
        // A redstone block on the side does not lock a repeater (diodes only).
        let c = p(3, 0);
        put(&mut world, c, repeater("west", 1));
        set(&mut world, p(3, 1), redstone_block());
        assert!(!get_bool_state(&world, c, "locked"));
        assert!(!is_locked(&world, world.state(c), c));
        // Placement reads the lock: the new repeater will face east, and a powered repeater
        // south of it points north into its side.
        let d = p(-3, -3);
        put(
            &mut world,
            p(-3, -2),
            with_bool(repeater("south", 1), "powered", true),
        );
        let who = player(GameMode::Creative, 90.0);
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:repeater").unwrap(), 1);
        let hit = Hit {
            pos: BlockPos::new(-3, Y - 1, -3),
            face: Direction::Up,
            location: Vec3::new(-2.5, f64::from(Y), -2.5),
            inside: false,
        };
        place_block_item(
            &mut world,
            &who,
            Hand::Main,
            &mut stack,
            hit,
            &mut SignEditors::new(),
            true,
        );
        let placed = world.state(d);
        // Yaw 90: the player faces west, so the repeater's input is east.
        assert_eq!(get(placed, "facing"), Some("east"));
        assert_eq!(get(placed, "locked"), Some("true"));
    }

    fn get_bool_state(world: &MemoryWorld, pos: BlockPos, name: &str) -> bool {
        crate::blocks::families::state::get_bool(world.state(pos), name)
    }

    #[test]
    fn placed_with_input_ticks_after_one() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 2);
        world.put(p(1, 0), redstone_block());
        // The player faces west (yaw 90): the input is east, where the redstone block is.
        let who = player(GameMode::Survival, 90.0);
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:repeater").unwrap(), 1);
        let hit = Hit {
            pos: BlockPos::new(0, Y - 1, 0),
            face: Direction::Up,
            location: Vec3::new(0.5, f64::from(Y), 0.5),
            inside: false,
        };
        place_block_item(
            &mut world,
            &who,
            Hand::Main,
            &mut stack,
            hit,
            &mut SignEditors::new(),
            true,
        );
        let at = p(0, 0);
        assert_eq!(get(world.state(at), "facing"), Some("east"));
        assert_eq!(pending(&world, at), Some((1, TickPriority::Normal as i32)));
        world.step(1);
        assert!(powered(&world, at));
    }

    #[test]
    fn use_cycles_delay_for_builders() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        floor(&mut world, Y, 2);
        let at = p(0, 0);
        put(&mut world, at, repeater("west", 3));
        let builder = player(GameMode::Survival, 0.0);
        let mut delays = Vec::new();
        for _ in 0..4 {
            let current = world.state(at);
            let result = use_without_item(&mut world, &builder, current, at);
            assert_eq!(result, InteractionResult::Success(SwingSource::Client));
            delays.push(get_int(world.state(at), "delay").unwrap());
        }
        assert_eq!(delays, [4, 1, 2, 3]);
        // Each change updates the front (onPlace), then the six neighbours (flags 3).
        let heard = traced.take();
        assert_eq!(heard.len(), 4 * (6 + 6));
        assert_eq!(heard[0].0, p(1, 0));
        // Adventure mode may not build.
        let visitor = player(GameMode::Adventure, 0.0);
        let before = world.state(at);
        assert_eq!(
            use_without_item(&mut world, &visitor, before, at),
            InteractionResult::Pass
        );
        assert_eq!(world.state(at), before);
        // The delay sets the tick delay.
        assert_eq!(delay(repeater("west", 1)), 2);
        assert_eq!(delay(repeater("west", 4)), 8);
    }

    #[test]
    fn signals_front_only_and_wire_connects_along_axis() {
        let world = MemoryWorld::new();
        let on = with_bool(repeater("north", 1), "powered", true);
        let at = p(0, 0);
        assert!(is_signal_source(on) && is_signal_source(repeater("north", 1)));
        for direction in Direction::ALL {
            let expected = if direction == Direction::North { 15 } else { 0 };
            assert_eq!(signal(&world, on, at, direction), expected);
            assert_eq!(direct_signal(&world, on, at, direction), expected);
            assert_eq!(signal(&world, repeater("north", 1), at, direction), 0);
        }
        assert!(wire_connects(on, Some(Direction::North)));
        assert!(wire_connects(on, Some(Direction::South)));
        assert!(!wire_connects(on, Some(Direction::East)));
        assert!(!wire_connects(on, None));
    }

    #[test]
    fn will_tick_guards() {
        // Q's tick at game time 2 runs first (an earlier sub-tick, same priority) and its front
        // update reaches R, whose own tick was collected for the same game tick: R schedules
        // nothing more.
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 4);
        let r = p(0, 0);
        let q = p(0, 2);
        // Q faces south: input (0, 3), output (0, 1), which is R's south neighbour.
        put(&mut world, q, repeater("south", 1));
        put(&mut world, r, repeater("west", 1));
        set(&mut world, p(0, 3), redstone_block());
        set(&mut world, p(-1, 0), redstone_block());
        assert_eq!(pending(&world, q), Some((2, TickPriority::High as i32)));
        assert_eq!(pending(&world, r), Some((2, TickPriority::High as i32)));
        world.step(2);
        assert!(powered(&world, q) && powered(&world, r));
        let rid = block_id(world.state(r));
        assert!(!has_scheduled_tick(&world, TickKind::Block, r, rid));
        // Without a collected tick, the same update would schedule one: R loses its input
        // and hears it.
        set(&mut world, p(-1, 0), 0);
        assert!(has_scheduled_tick(&world, TickKind::Block, r, rid));
        // And a repeater whose tick is already pending keeps the first one.
        let before = pending(&world, r);
        let current = world.state(r);
        check_tick_on_neighbor(&mut world, current, r);
        assert_eq!(pending(&world, r), before);
    }
}
