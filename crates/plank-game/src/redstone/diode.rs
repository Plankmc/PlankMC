//! What repeaters and comparators share (`DiodeBlock`, M9 design D28, RS §1.8).
//!
//! A diode's `facing` points at its **input**; it outputs to `pos − facing`, and only towards
//! that block (asked with the direction `facing`, RS §1.4's convention), weak and strong alike,
//! while `powered`.
//!
//! * Survival: on a rigid-sturdy top ([`can_survive`]); the shape update from below returns air
//!   when the new block cannot carry it (each block's `update_shape`).
//! * Input ([`input_signal`]): the signal of the block behind into the diode, at least the
//!   power of a wire there. Side inputs ([`alternate_signal`]): the stronger control input of
//!   the two sides (clockwise and counter-clockwise of `facing`); repeaters read diodes only.
//! * `neighborChanged` ([`neighbor_changed`]): a diode that can no longer stand drops, is
//!   removed and updates around each of its six neighbours; otherwise it checks whether to
//!   schedule its tick (each block's `check_tick_on_neighbor`).
//! * `onPlace` (every state change, so every flip of `powered`, `locked`, `delay` or `mode`)
//!   and the removal unless by a piston: [`update_neighbors_in_front`], a neighbour update of
//!   the output block, then a six-neighbour update around it except back towards the diode.
//! * `setPlacedBy`: a diode placed where it should be on ticks after 1.
//! * [`should_prioritize`]: the output block is a diode that does not face back into this one
//!   (repeaters then tick at `ExtremelyHigh`, comparators at `High`).

use plank_data::physics::SupportType;
use plank_types::BlockPos;

use super::signal::{self, MAX_SIGNAL};
use super::{comparator, repeater};
use crate::blocks;
use crate::blocks::families::state::{
    clockwise, counter_clockwise, get_bool, get_dir, same_block, sturdy_as, with_dir,
};
use crate::blocks::reactor::{Reactor, reactor};
use crate::interaction::place_context::PlaceContext;
use crate::world::events::WorldEvent;
use crate::world::ticks::{self, TickKind, TickPriority};
use crate::world::{BlockWorld, Direction, block_id, relative, remove_block, updater};

/// The diode's (or observer's) `facing`: the direction of its input (north for a state
/// without one).
pub fn facing(state: u16) -> Direction {
    get_dir(state, "facing").unwrap_or(Direction::North)
}

/// The diode's (or observer's) `powered`.
pub fn powered(state: u16) -> bool {
    get_bool(state, "powered")
}

/// `canSurviveOn`: the block below offers a rigid-sturdy top.
pub fn can_survive_on(below: u16) -> bool {
    sturdy_as(below, Direction::Up, SupportType::Rigid)
}

/// `canSurvive` (repeaters and comparators): on a rigid-sturdy top.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = state;
    can_survive_on(world.state(relative(pos, Direction::Down)))
}

/// `DiodeBlock.getStateForPlacement`: the input towards the player (the output away).
pub fn state_for_placement(state: u16, context: &PlaceContext<'_>) -> u16 {
    with_dir(state, "facing", context.horizontal_direction().opposite())
}

/// `DiodeBlock.getInputSignal`: the signal of the block behind into the diode; below 15 at
/// least the power of a wire there.
pub fn input_signal(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let facing = facing(state);
    let input = relative(pos, facing);
    let signal = signal::get_signal(world, input, facing);
    if signal >= MAX_SIGNAL {
        return signal;
    }
    let behind = world.state(input);
    if reactor(behind) == Reactor::Wire {
        signal.max(signal::wire_power(behind))
    } else {
        signal
    }
}

/// `getAlternateSignal`: the stronger control input of the two sides, clockwise then
/// counter-clockwise of `facing` ([`signal::get_control_input_signal`]); `only_diodes` for
/// repeaters.
pub fn alternate_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    only_diodes: bool,
) -> i32 {
    let facing = facing(state);
    let cw = clockwise(facing);
    let ccw = counter_clockwise(facing);
    let first = signal::get_control_input_signal(world, relative(pos, cw), cw, only_diodes);
    let second = signal::get_control_input_signal(world, relative(pos, ccw), ccw, only_diodes);
    first.max(second)
}

/// `shouldPrioritize`: the output block is a diode that does not face back into this one.
pub fn should_prioritize(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let output = facing(state).opposite();
    let front = world.state(relative(pos, output));
    signal::is_diode(front) && facing(front) != output
}

/// `shouldTurnOn` of the diode of `state` (repeaters: any input; comparators: their compare
/// rule). Mutable: a comparator may decode the container it reads.
pub fn should_turn_on(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    match reactor(state) {
        Reactor::Comparator => comparator::should_turn_on(world, state, pos),
        _ => input_signal(world.as_dyn(), state, pos) > 0,
    }
}

/// `getSignal` / `getDirectSignal` of a diode whose output level is `output`: that level
/// towards the block in front (asked with `facing`) while powered, 0 otherwise.
pub fn signal_towards(state: u16, direction: Direction, output: i32) -> i32 {
    if powered(state) && facing(state) == direction {
        output
    } else {
        0
    }
}

/// `updateNeighborsInFront` of a block at `pos` whose output side is `pos − facing` (diodes
/// and observers): a neighbour update of that block from `block`, then a six-neighbour update
/// around it except the face back towards `pos`.
pub fn update_neighbors_in_front(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    facing: Direction,
    block: u32,
) {
    let front = relative(pos, facing.opposite());
    updater::neighbor_changed(world, front, block);
    updater::update_neighbors_at(world, front, block, Some(facing));
}

/// `DiodeBlock.onPlace` (every state change): the front update.
pub fn on_place(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    update_neighbors_in_front(world, pos, facing(state), block_id(state));
}

/// `affectNeighborsAfterRemoval` (repeaters and comparators): the front update, unless the
/// diode was moved by a piston.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    if !moved_by_piston {
        on_place(world, old_state, pos);
    }
}

/// `DiodeBlock.neighborChanged`, while the block at `pos` is still the diode of `state`: a
/// diode that can stand checks its tick; one that cannot drops its resources, is removed
/// (flags 3) and updates the neighbours of each of its six neighbours (D U N S W E).
pub fn neighbor_changed(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if !same_block(world.state(pos), state) {
        return;
    }
    if !can_survive(world.as_dyn(), state, pos) {
        // The drop is recorded while the block and its block entity are still there.
        let block_entity = if blocks::has_block_entity(state) {
            world.block_entity(pos).cloned()
        } else {
            None
        };
        world.context().events.push(WorldEvent::DropResources {
            pos,
            state,
            block_entity,
            breaker: None,
        });
        remove_block(world, pos, false);
        let removed = block_id(state);
        for side in Direction::ALL {
            updater::update_neighbors_at(world, relative(pos, side), removed, None);
        }
        return;
    }
    match reactor(state) {
        Reactor::Comparator => comparator::check_tick_on_neighbor(world, state, pos),
        _ => repeater::check_tick_on_neighbor(world, state, pos),
    }
}

/// `DiodeBlock.setPlacedBy`: a diode placed where it should be on ticks after 1 (normal
/// priority).
pub fn set_placed_by(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if should_turn_on(world, state, pos) {
        schedule(world, state, pos, 1, TickPriority::Normal);
    }
}

/// `scheduleTick(pos, block, delay, priority)` for the block of `state`.
pub fn schedule(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    delay: i32,
    priority: TickPriority,
) {
    ticks::schedule_tick(
        world,
        TickKind::Block,
        pos,
        block_id(state),
        delay,
        priority,
    );
}

/// `getBlockTicks().willTickThisTick(pos, block)` for the block of `state`: the running game
/// tick already collected its tick at `pos` and has not run it yet.
pub fn will_tick_this_tick(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    ticks::will_tick_this_tick(world, TickKind::Block, pos, block_id(state))
}

/// `getBlockTicks().hasScheduledTick(pos, block)` for the block of `state`.
pub fn has_scheduled_tick(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    ticks::has_scheduled_tick(world, TickKind::Block, pos, block_id(state))
}

/// Test support shared by the diode and observer tests: a behaviour that runs vanilla's and
/// records every neighbour update, and small world builders.
#[cfg(test)]
pub(crate) mod testing {
    use std::sync::Mutex;

    use plank_data::blocks::block;
    use plank_types::BlockPos;
    use plank_world::BlockEntity;

    use crate::blocks::{BlockBehaviour, ShapeUpdate};
    use crate::interaction::place_context::Placer;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;
    use crate::world::precipitation::Precipitation;
    use crate::world::random::SimpleRandom;
    use crate::world::{BlockWorld, Direction};

    /// A state of `minecraft:{name}` with `properties`.
    pub(crate) fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    /// The vanilla behaviour, recording each neighbour update `(pos, source block)` as it runs.
    #[derive(Debug, Default)]
    pub(crate) struct Traced {
        heard: Mutex<Vec<(BlockPos, u32)>>,
    }

    impl Traced {
        /// A behaviour that lives for the rest of the test process.
        pub(crate) fn leak() -> &'static Self {
            Box::leak(Box::default())
        }

        /// The neighbour updates recorded so far, emptied.
        pub(crate) fn take(&self) -> Vec<(BlockPos, u32)> {
            std::mem::take(&mut *self.heard.lock().unwrap())
        }

        /// How many of the recorded updates reached `pos` (emptying the record).
        pub(crate) fn heard_at(&self, pos: BlockPos) -> usize {
            self.take().iter().filter(|(p, _)| *p == pos).count()
        }
    }

    fn vanilla() -> &'static dyn BlockBehaviour {
        crate::blocks::vanilla()
    }

    impl BlockBehaviour for Traced {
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
            self.heard.lock().unwrap().push((pos, source_block));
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

        fn pre_remove_side_effects(
            &self,
            world: &mut dyn BlockWorld,
            pos: BlockPos,
            old_state: u16,
            block_entity: &BlockEntity,
        ) {
            vanilla().pre_remove_side_effects(world, pos, old_state, block_entity);
        }

        fn update_indirect_neighbour_shapes(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            flags: UpdateFlags,
            limit: i32,
        ) {
            vanilla().update_indirect_neighbour_shapes(world, state, pos, flags, limit);
        }

        fn tick(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
            vanilla().tick(world, state, pos);
        }

        fn random_tick(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            random: &mut SimpleRandom,
        ) {
            vanilla().random_tick(world, state, pos, random);
        }

        fn fluid_tick(&self, world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
            vanilla().fluid_tick(world, pos, state, fluid);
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

        fn handle_precipitation(
            &self,
            world: &mut dyn BlockWorld,
            state: u16,
            pos: BlockPos,
            kind: Precipitation,
        ) {
            vanilla().handle_precipitation(world, state, pos, kind);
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

        fn attack(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos, player: i32) {
            vanilla().attack(world, state, pos, player);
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

        fn has_analog_output(&self, state: u16) -> bool {
            vanilla().has_analog_output(state)
        }

        fn analog_output(&self, world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
            vanilla().analog_output(world, state, pos)
        }

        fn is_conductor(&self, world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
            vanilla().is_conductor(world, state, pos)
        }

        fn wire_connects(&self, state: u16, direction: Option<Direction>) -> bool {
            vanilla().wire_connects(state, direction)
        }
    }

    /// Writes `state` at `pos` with no side effect, with a fresh block entity when the block
    /// has one (a comparator's `OutputSignal: 0`).
    pub(crate) fn put(world: &mut MemoryWorld, pos: BlockPos, state: u16) {
        world.put(pos, state);
        if let Some(kind) = plank_world::expected_block_entity(state)
            && let Some(entity) =
                crate::blocks::families::block_entity::new_with_defaults(kind, pos.x, pos.y, pos.z)
        {
            world.put_block_entity(pos, entity);
        }
    }

    /// A stone floor under the square of radius `r` around `(0, y, 0)`.
    pub(crate) fn floor(world: &mut MemoryWorld, y: i32, r: i32) {
        let stone = state("stone", &[]);
        for x in -r..=r {
            for z in -r..=r {
                world.put(BlockPos::new(x, y - 1, z), stone);
            }
        }
    }

    /// The pending block tick at `pos`: its trigger tick and priority.
    pub(crate) fn pending(world: &MemoryWorld, pos: BlockPos) -> Option<(i64, i32)> {
        world.ticks(pos).and_then(|ticks| {
            ticks
                .blocks
                .scheduled()
                .iter()
                .find(|tick| tick.pos == pos)
                .map(|tick| (tick.trigger_tick, tick.priority))
        })
    }
}

#[cfg(test)]
mod tests {
    use plank_types::BlockPos;

    use super::testing::{Traced, floor, put, state};
    use super::*;
    use crate::world::flags::UpdateFlags;
    use crate::world::memory::MemoryWorld;

    const Y: i32 = 64;

    fn p(x: i32, z: i32) -> BlockPos {
        BlockPos::new(x, Y, z)
    }

    #[test]
    fn survives_on_rigid_tops_only() {
        let mut world = MemoryWorld::new();
        let at = p(0, 0);
        let repeater = state("repeater", &[]);
        let below = relative(at, Direction::Down);
        for (name, props, survives) in [
            ("stone", &[][..], true),
            ("oak_slab", &[("type", "bottom")][..], false),
            ("oak_slab", &[("type", "top")][..], true),
            ("glass", &[][..], true),
            ("oak_fence", &[][..], false),
            ("air", &[][..], false),
        ] {
            world.put(below, state(name, props));
            assert_eq!(
                can_survive(&world, repeater, at),
                survives,
                "{name} {props:?}"
            );
        }
    }

    #[test]
    fn unsupported_diode_drops_and_updates_around_each_neighbour() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        let at = p(0, 0);
        let comparator = state("comparator", &[("facing", "west")]);
        put(&mut world, at, comparator);
        // No floor: the next neighbour update drops it.
        neighbor_changed(&mut world, comparator, at);
        assert_eq!(world.state(at), 0);
        let events = world.context().events.drain().collect::<Vec<_>>();
        assert!(matches!(
            events.first(),
            Some(WorldEvent::DropResources { state, block_entity: Some(_), breaker: None, .. })
                if *state == comparator
        ));
        // The removal (flags 3) updates the six neighbours from the comparator (its front
        // update, then `set_block`'s six), then the six neighbours of each neighbour.
        let heard = traced.take();
        let block = block_id(comparator);
        assert!(heard.iter().all(|(_, source)| *source == block));
        let front = p(1, 0);
        let removal = 1 + 5 + 6;
        assert_eq!(heard.len(), removal + 6 * 6, "{heard:?}");
        assert_eq!(heard[0].0, front);
        // D U N S W E around the diode, each in W E D U N S order: the last update reaches
        // the south neighbour of the east neighbour.
        assert_eq!(heard[removal].0, BlockPos::new(-1, Y - 1, 0));
        assert_eq!(heard.last().unwrap().0, p(1, 1));

        // A supported one with nothing to do changes nothing.
        let mut world = MemoryWorld::with_behaviour(traced);
        floor(&mut world, Y, 1);
        put(&mut world, at, comparator);
        neighbor_changed(&mut world, comparator, at);
        assert_eq!(world.state(at), comparator);
        assert!(traced.take().is_empty());
        // A stale state (the block was replaced) is ignored.
        world.put(at, state("stone", &[]));
        world.put(relative(at, Direction::Down), 0);
        neighbor_changed(&mut world, comparator, at);
        assert_eq!(world.state(at), state("stone", &[]));
    }

    #[test]
    fn front_update_skips_the_face_back() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        let at = p(0, 0);
        // Facing north: the input is north, the output (front) south.
        let repeater = state("repeater", &[("facing", "north")]);
        on_place(&mut world, repeater, at);
        let front = p(0, 1);
        let heard: Vec<BlockPos> = traced.take().into_iter().map(|(pos, _)| pos).collect();
        // The front itself, then its neighbours W E D U S (N, the diode, skipped).
        assert_eq!(
            heard,
            [
                front,
                p(-1, 1),
                p(1, 1),
                BlockPos::new(0, Y - 1, 1),
                BlockPos::new(0, Y + 1, 1),
                p(0, 2),
            ]
        );
        // Removal: the same, unless moved by a piston.
        affect_neighbors_after_removal(&mut world, repeater, at, true);
        assert!(traced.take().is_empty());
        affect_neighbors_after_removal(&mut world, repeater, at, false);
        assert_eq!(traced.take().len(), 6);
        // `set_block` replacing a diode runs it through the behaviour (flags 3: the front
        // update, then the six neighbours).
        floor(&mut world, Y, 2);
        put(&mut world, at, repeater);
        assert!(world.set_block_default(at, 0, UpdateFlags::ALL));
        let heard = traced.take();
        assert_eq!(heard.len(), 6 + 6);
        assert_eq!(heard[0].0, front);
    }

    #[test]
    fn input_reads_wire_power_and_sides_read_control_inputs() {
        let mut world = MemoryWorld::new();
        let at = p(0, 0);
        let comparator = state("comparator", &[("facing", "east")]);
        // A wire behind at power 9: its signal (0 while R3's wire is unwired) or its power.
        world.put(p(1, 0), state("redstone_wire", &[("power", "9")]));
        assert_eq!(input_signal(&world, comparator, at), 9);
        // A redstone block behind: 15.
        world.put(p(1, 0), state("redstone_block", &[]));
        assert_eq!(input_signal(&world, comparator, at), 15);
        // A daylight detector is a signal source with its `power` toward every side (M9b D31,
        // vanilla's `getSignal`): the diode reads it as a signal, not as a wire's power.
        world.put(
            p(1, 0),
            state(
                "daylight_detector",
                &[("power", "7"), ("inverted", "false")],
            ),
        );
        assert_eq!(input_signal(&world, comparator, at), 7);
        // Sides: north (counter-clockwise of east) and south (clockwise).
        world.put(p(0, 1), state("redstone_block", &[]));
        assert_eq!(alternate_signal(&world, comparator, at, false), 15);
        assert_eq!(alternate_signal(&world, comparator, at, true), 0);
        world.put(p(0, 1), 0);
        world.put(
            p(0, -1),
            state("repeater", &[("facing", "north"), ("powered", "true")]),
        );
        assert_eq!(alternate_signal(&world, comparator, at, true), 15);
        // A repeater on the side facing along the diode does not point into it.
        world.put(
            p(0, -1),
            state("repeater", &[("facing", "east"), ("powered", "true")]),
        );
        assert_eq!(alternate_signal(&world, comparator, at, true), 0);
    }

    #[test]
    fn prioritized_when_the_front_diode_does_not_face_back() {
        let mut world = MemoryWorld::new();
        let at = p(0, 0);
        // Facing east: the output goes west, to (-1, 0).
        let repeater = state("repeater", &[("facing", "east")]);
        let front = p(-1, 0);
        assert!(!should_prioritize(&world, repeater, at));
        world.put(front, state("stone", &[]));
        assert!(!should_prioritize(&world, repeater, at));
        // In line (its input towards us), at an angle, or a comparator: prioritized.
        for facing in ["east", "north", "south"] {
            world.put(front, state("repeater", &[("facing", facing)]));
            assert!(should_prioritize(&world, repeater, at), "{facing}");
        }
        world.put(front, state("comparator", &[("facing", "north")]));
        assert!(should_prioritize(&world, repeater, at));
        // Head to head (its output into us): not.
        world.put(front, state("repeater", &[("facing", "west")]));
        assert!(!should_prioritize(&world, repeater, at));
    }

    #[test]
    fn unsupported_diode_records_its_drop_before_the_removal_updates() {
        let mut world = MemoryWorld::new();
        let at = p(0, 0);
        let repeater = state("repeater", &[]);
        put(&mut world, at, repeater);
        world
            .context()
            .updater
            .set_listener(updater::UpdateListener::Outbox);
        neighbor_changed(&mut world, repeater, at);
        let events = world.context().events.drain().collect::<Vec<_>>();
        assert!(matches!(events[0], WorldEvent::DropResources { .. }));
        assert!(events.len() > 1, "the removal reported its updates");
    }
}
