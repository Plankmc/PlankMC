//! Comparators (`ComparatorBlock`, M9 design D28, RS §1.8): properties `facing`, `mode`
//! (`compare`/`subtract`) and `powered`; block entity `minecraft:comparator` whose
//! `OutputSignal` is the level it outputs. The shared diode logic is in [`super::diode`].
//!
//! * Input ([`input_signal`]): the diode input, replaced by the analog output of the block
//!   behind when it has one; otherwise, below 15 and through a conductor, by the analog output
//!   of the block behind that one when it has one (item frames there are entities: M10). The
//!   block is asked with the direction from it to the comparator: a shelf answers only a
//!   reader behind it ([`shelf::analog_output`]).
//! * Output ([`calculate_output_signal`]): 0 without input or when a side input exceeds it;
//!   else `input − side` in subtract mode, `input` in compare mode. "On"
//!   ([`should_turn_on`]): input above the side, or equal in compare mode. Sides read every
//!   control input (redstone blocks, wire power, strong signals).
//! * `checkTickOnNeighbor`: unless its tick is about to run this game tick, when the computed
//!   output differs from the stored one or `powered` from "on", a tick in 2 at `High` when the
//!   front is a diode not facing back, `Normal` otherwise.
//! * The tick ([`refresh_output_state`]): the new output is stored in the block entity (the
//!   NBT is the only state, D28); if it changed or the mode is compare, `powered` follows
//!   "on" (flags 2, whose `onPlace` updates the front) and the front is updated **again**,
//!   unconditionally.
//! * Use by a player who may build: the mode cycles, `block.comparator.click` plays for
//!   everyone but the user (volume 0.3, pitch 0.55 into subtract, 0.5 into compare), the state
//!   is written with flags 2 and the output refreshed at once.
//!
//! Deviation (recorded for the docs): vanilla stores the output without `setChanged`; Plank's
//! raw block-entity write marks the chunk unsaved, so Plank writes only when the value
//! changes.

use plank_nbt::Tag;
use plank_types::BlockPos;

use super::diode;
use super::signal::MAX_SIGNAL;
use crate::blocks::families::state::{get, with, with_bool};
use crate::blocks::reactor::{Reactor, reactor};
use crate::blocks::shape_update::ShapeUpdate;
use crate::blocks::shelf;
use crate::blocks::sign::sound_id;
use crate::interaction::place_context::{PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::world::events::{SoundSource, WorldEvent};
use crate::world::flags::UpdateFlags;
use crate::world::ticks::TickPriority;
use crate::world::{BlockWorld, Direction, relative};

/// The block entity key of the output level.
pub const OUTPUT_SIGNAL: &str = "OutputSignal";

/// The comparator's tick delay.
pub const DELAY: i32 = 2;

/// The mode click's volume.
const CLICK_VOLUME: f32 = 0.3;

/// Whether the comparator is in subtract mode.
pub fn subtract(state: u16) -> bool {
    get(state, "mode") == Some("subtract")
}

/// The output stored in the comparator block entity at `pos` (`getOutputSignal`; 0 without
/// one).
pub fn output_signal(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let kind = plank_world::expected_block_entity(state);
    world
        .block_entity(pos)
        .filter(|entity| Some(entity.kind) == kind)
        .and_then(|entity| entity.nbt.int(OUTPUT_SIGNAL))
        .unwrap_or(0)
}

/// `setOutputSignal`: stores `output` in the comparator block entity at `pos` and returns the
/// previous value (0 and nothing stored without a block entity).
pub fn set_output_signal(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    output: i32,
) -> i32 {
    let kind = plank_world::expected_block_entity(state);
    let Some(old) = world
        .block_entity(pos)
        .filter(|entity| Some(entity.kind) == kind)
        .map(|entity| entity.nbt.int(OUTPUT_SIGNAL).unwrap_or(0))
    else {
        return 0;
    };
    if old != output
        && let Some(entity) = world.block_entity_mut(pos)
    {
        entity.nbt.insert(OUTPUT_SIGNAL, Tag::Int(output));
    }
    old
}

/// `ComparatorBlock.getInputSignal`; see the module documentation. Mutable: a container's
/// analog output may decode it into the live store.
pub fn input_signal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let mut signal = diode::input_signal(world.as_dyn(), state, pos);
    let facing = diode::facing(state);
    let input = relative(pos, facing);
    let behind = world.state(input);
    let behaviour = world.behaviour();
    if behaviour.has_analog_output(behind) {
        signal = analog_towards(world, behind, input, facing.opposite());
    } else if signal < MAX_SIGNAL && behaviour.is_conductor(world.as_dyn(), behind, input) {
        let further = relative(input, facing);
        let far = world.state(further);
        // v1.0: the one item frame facing the way the comparator does (`getItemFrame`).
        let frame = crate::entity::static_entity::hanging::frame_signal(
            world.as_dyn(),
            further,
            facing as i32,
        );
        let analog = behaviour
            .has_analog_output(far)
            .then(|| analog_towards(world, far, further, facing.opposite()));
        if let Some(best) = frame.into_iter().chain(analog).max() {
            signal = best;
        }
    }
    signal
}

/// The analog output of `state` at `pos` read by a comparator in `direction` (from the block
/// to the comparator): a shelf answers by direction ([`shelf::analog_output`]), every other
/// block through the behaviour's direction-less hook.
fn analog_towards(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    if reactor(state) == Reactor::Shelf {
        return shelf::analog_output(world.as_dyn(), state, pos, direction);
    }
    world.behaviour().analog_output(world, state, pos)
}

/// `calculateOutputSignal`; see the module documentation.
pub fn calculate_output_signal(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> i32 {
    let input = input_signal(world, state, pos);
    if input == 0 {
        return 0;
    }
    let side = diode::alternate_signal(world.as_dyn(), state, pos, false);
    if side > input {
        0
    } else if subtract(state) {
        input - side
    } else {
        input
    }
}

/// `ComparatorBlock.shouldTurnOn`: input above the side input, or equal to it in compare mode.
pub fn should_turn_on(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let input = input_signal(world, state, pos);
    if input == 0 {
        return false;
    }
    let side = diode::alternate_signal(world.as_dyn(), state, pos, false);
    input > side || (input == side && !subtract(state))
}

/// `ComparatorBlock.checkTickOnNeighbor`; see the module documentation.
pub fn check_tick_on_neighbor(
    world: &mut dyn BlockWorld,
    comparator_state: u16,
    comparator_pos: BlockPos,
) {
    let tick_already_pending =
        diode::will_tick_this_tick(world.as_dyn(), comparator_state, comparator_pos);
    if tick_already_pending {
        return;
    }
    let newly_measured_output = calculate_output_signal(world, comparator_state, comparator_pos);
    let stored_output = output_signal(world.as_dyn(), comparator_state, comparator_pos);
    // The turn-on test is drawn only when the measured output still agrees
    // with the stored one; a changed output alone is enough to schedule.
    let nothing_changed = newly_measured_output == stored_output
        && diode::powered(comparator_state)
            == should_turn_on(world, comparator_state, comparator_pos);
    if nothing_changed {
        return;
    }
    let scheduled_priority =
        if diode::should_prioritize(world.as_dyn(), comparator_state, comparator_pos) {
            TickPriority::High
        } else {
            TickPriority::Normal
        };
    diode::schedule(
        world,
        comparator_state,
        comparator_pos,
        DELAY,
        scheduled_priority,
    );
}

/// `refreshOutputState` (the tick, and use); see the module documentation.
pub fn refresh_output_state(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let output = calculate_output_signal(world, state, pos);
    let old = set_output_signal(world, state, pos, output);
    if old == output && subtract(state) {
        return;
    }
    let should_turn_on = should_turn_on(world, state, pos);
    let powered = diode::powered(state);
    if powered && !should_turn_on {
        world.set_block_default(
            pos,
            with_bool(state, "powered", false),
            UpdateFlags::CLIENTS,
        );
    } else if !powered && should_turn_on {
        world.set_block_default(pos, with_bool(state, "powered", true), UpdateFlags::CLIENTS);
    }
    diode::on_place(world, state, pos);
}

/// `getStateForPlacement` (comparators); `state` is the default state, fitted to water: the
/// diode's facing.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = world;
    Some(diode::state_for_placement(state, context))
}

/// `updateShape` (comparators): air when the new block below cannot carry it.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let _ = world;
    if update.direction == Direction::Down && !diode::can_survive_on(update.neighbor_state) {
        0
    } else {
        update.state
    }
}

/// `onPlace` (comparators, every state change): the front update.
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

/// `neighborChanged` (comparators): see [`diode::neighbor_changed`].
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

/// The scheduled block tick (comparators): [`refresh_output_state`].
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    refresh_output_state(world, state, pos);
}

/// `setPlacedBy` (comparators): a comparator placed where it should be on ticks after 1.
pub fn set_placed_by(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    placer: Option<&Placer>,
) {
    let _ = placer;
    diode::set_placed_by(world, state, pos);
}

/// `isSignalSource` (comparators): always.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (comparators): the stored output towards the block in front while powered.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    if diode::powered(state) && diode::facing(state) == direction {
        output_signal(world, state, pos)
    } else {
        0
    }
}

/// `getDirectSignal` (comparators): the same as [`signal`].
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    signal(world, state, pos, direction)
}

/// `useWithoutItem` (comparators); see the module documentation.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    if !placer.may_build() {
        return InteractionResult::Pass;
    }
    let into_subtract = !subtract(state);
    let state = with(
        state,
        "mode",
        if into_subtract { "subtract" } else { "compare" },
    );
    if let Some(sound) = sound_id("minecraft:block.comparator.click") {
        world.context().events.push(WorldEvent::Sound {
            sound,
            source: SoundSource::Blocks,
            pos: [
                f64::from(pos.x) + 0.5,
                f64::from(pos.y) + 0.5,
                f64::from(pos.z) + 0.5,
            ],
            volume: CLICK_VOLUME,
            pitch: if into_subtract { 0.55 } else { 0.5 },
            except: Some(placer.entity_id),
        });
    }
    world.set_block_default(pos, state, UpdateFlags::CLIENTS);
    refresh_output_state(world, state, pos);
    InteractionResult::Success(SwingSource::Client)
}

#[cfg(test)]
mod tests {
    use plank_items::{ItemId, ItemSlot, ItemStack};
    use plank_nbt::Compound;
    use plank_types::{BlockPos, GameMode, Vec3};

    use super::super::diode::testing::{Traced, floor, pending, put, state};
    use super::*;
    use crate::block_entity;
    use crate::blocks::sign::SignEditors;
    use crate::container::block_entity::ITEMS;
    use crate::interaction::place::place_block_item;
    use crate::interaction::place_context::{Hand, Hit};
    use crate::menu::Storage;
    use crate::world::memory::MemoryWorld;

    const Y: i32 = 64;

    fn p(x: i32, z: i32) -> BlockPos {
        BlockPos::new(x, Y, z)
    }

    fn comparator(facing: &str, mode: &str) -> u16 {
        state("comparator", &[("facing", facing), ("mode", mode)])
    }

    /// A wire state of `power`, only ever written without side effects (a placed wire would
    /// recompute its power).
    fn wire(power: i32) -> u16 {
        state("redstone_wire", &[("power", &power.to_string())])
    }

    /// A composter at `level`: a stable analog input of that level.
    fn composter(level: i32) -> u16 {
        state("composter", &[("level", &level.to_string())])
    }

    fn player(mode: GameMode) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 90.0,
            pitch: 30.0,
            eyes: Vec3::new(3.5, f64::from(Y) + 1.62, 0.5),
            feet: Vec3::new(3.5, f64::from(Y), 0.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    fn powered(world: &MemoryWorld, pos: BlockPos) -> bool {
        diode::powered(world.state(pos))
    }

    fn stored(world: &MemoryWorld, pos: BlockPos) -> i32 {
        output_signal(world, world.state(pos), pos)
    }

    fn set(world: &mut MemoryWorld, pos: BlockPos, state: u16) {
        assert!(world.set_block_default(pos, state, UpdateFlags::ALL));
    }

    /// A chest at `pos` whose first `stacks` slots hold 64 stone.
    fn chest(world: &mut MemoryWorld, pos: BlockPos, stacks: i8) {
        put(world, pos, state("chest", &[]));
        let items: Vec<Tag> = (0..stacks)
            .map(|slot| {
                Tag::Compound(
                    Compound::new()
                        .with("Slot", Tag::Byte(slot))
                        .with("id", "minecraft:stone")
                        .with("count", 64),
                )
            })
            .collect();
        world
            .block_entity_mut(pos)
            .unwrap()
            .nbt
            .insert(ITEMS, Tag::List(items));
    }

    #[test]
    fn comparator_compare_subtract() {
        let mut world = MemoryWorld::new();
        // Facing west: input west at (-1, 0), sides north (0, -1) and south (0, 1).
        let at = p(0, 0);
        for (mode, input, side, output, on) in [
            ("compare", 10, 5, 10, true),
            ("compare", 10, 10, 10, true),
            ("compare", 10, 11, 0, false),
            ("compare", 7, 0, 7, true),
            ("compare", 0, 0, 0, false),
            ("subtract", 10, 4, 6, true),
            ("subtract", 10, 10, 0, false),
            ("subtract", 10, 11, 0, false),
            ("subtract", 15, 0, 15, true),
        ] {
            let c = comparator("west", mode);
            world.put(p(-1, 0), wire(input));
            world.put(p(0, -1), wire(side));
            let label = format!("{mode} {input} {side}");
            assert_eq!(
                calculate_output_signal(&mut world, c, at),
                output,
                "{label}"
            );
            assert_eq!(should_turn_on(&mut world, c, at), on, "{label}");
        }
        // The stronger side wins, and a strong side source counts (a redstone block, 15).
        let c = comparator("west", "subtract");
        world.put(p(-1, 0), wire(12));
        world.put(p(0, -1), wire(3));
        world.put(p(0, 1), wire(5));
        assert_eq!(calculate_output_signal(&mut world, c, at), 7);
        world.put(p(0, 1), state("redstone_block", &[]));
        assert_eq!(calculate_output_signal(&mut world, c, at), 0);
        // An analog block behind replaces the diode input (a composter at level 3).
        world.put(p(0, 1), 0);
        world.put(p(0, -1), 0);
        world.put(p(-1, 0), composter(3));
        assert_eq!(calculate_output_signal(&mut world, c, at), 3);
    }

    /// A shelf answers a comparator by direction: read from behind (the comparator at its
    /// back), its occupied slots as bits, directly or through a conductor; from its front, 0.
    #[test]
    fn comparator_reads_shelves_by_direction() {
        let shelf = |facing: &str| state("oak_shelf", &[("facing", facing)]);
        let with_items = |world: &mut MemoryWorld, pos: BlockPos, facing: &str| {
            put(world, pos, shelf(facing));
            let items: Vec<Tag> = [0_i8, 2]
                .iter()
                .map(|&slot| {
                    Tag::Compound(
                        Compound::new()
                            .with("Slot", Tag::Byte(slot))
                            .with("id", "minecraft:stone")
                            .with("count", 1),
                    )
                })
                .collect();
            world
                .block_entity_mut(pos)
                .unwrap()
                .nbt
                .insert(ITEMS, Tag::List(items));
        };
        let c = comparator("west", "compare");
        let at = p(0, 0);
        // Directly behind (west of the comparator): facing west, its back faces the comparator.
        let mut world = MemoryWorld::new();
        with_items(&mut world, p(-1, 0), "west");
        assert_eq!(input_signal(&mut world, c, at), 0b101);
        // Facing east, the comparator is at its front: 0.
        let mut world = MemoryWorld::new();
        with_items(&mut world, p(-1, 0), "east");
        assert_eq!(input_signal(&mut world, c, at), 0);
        // Through a conductor (stone), the same direction is asked.
        for (facing, expected) in [("west", 0b101), ("east", 0)] {
            let mut world = MemoryWorld::new();
            world.put(p(-1, 0), state("stone", &[]));
            with_items(&mut world, p(-2, 0), facing);
            assert_eq!(input_signal(&mut world, c, at), expected, "{facing}");
        }
    }

    #[test]
    fn ticks_store_the_output_and_use_toggles_the_mode() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 3);
        let at = p(0, 0);
        put(&mut world, at, comparator("west", "compare"));
        // A side input of 8 (a wire's power, north).
        world.put(p(0, -1), wire(8));
        // Input 8 appears behind: a tick in 2 at normal priority.
        set(&mut world, p(-1, 0), composter(8));
        assert_eq!(pending(&world, at), Some((2, TickPriority::Normal as i32)));
        world.step(1);
        assert!(!powered(&world, at));
        world.step(1);
        assert!(powered(&world, at));
        assert_eq!(stored(&world, at), 8);
        let before = world.state(at);
        // It outputs to the east, so it answers when asked with its facing (west).
        assert_eq!(signal(&world, before, at, Direction::West), 8);
        assert_eq!(direct_signal(&world, before, at, Direction::West), 8);
        assert_eq!(signal(&world, before, at, Direction::East), 0);
        // A player toggles subtract: 8 − 8 = 0 and off, in the click handler.
        let who = player(GameMode::Survival);
        world.context().events.drain();
        assert_eq!(
            use_without_item(&mut world, &who, before, at),
            InteractionResult::Success(SwingSource::Client)
        );
        let now = world.state(at);
        assert!(subtract(now) && !diode::powered(now));
        assert_eq!(stored(&world, at), 0);
        let sounds: Vec<WorldEvent> = world.context().events.drain().collect();
        assert_eq!(
            sounds,
            [WorldEvent::Sound {
                sound: sound_id("minecraft:block.comparator.click").unwrap(),
                source: SoundSource::Blocks,
                pos: [0.5, f64::from(Y) + 0.5, 0.5],
                volume: 0.3,
                pitch: 0.55,
                except: Some(7),
            }]
        );
        // Back to compare: pitch 0.5, on again at once.
        use_without_item(&mut world, &who, now, at);
        assert!(!subtract(world.state(at)) && powered(&world, at));
        let pitch = world.context().events.drain().find_map(|e| match e {
            WorldEvent::Sound { pitch, .. } => Some(pitch),
            _ => None,
        });
        assert_eq!(pitch, Some(0.5));
        // Adventure mode passes.
        let visitor = player(GameMode::Adventure);
        let current = world.state(at);
        assert_eq!(
            use_without_item(&mut world, &visitor, current, at),
            InteractionResult::Pass
        );
        assert_eq!(world.state(at), current);
        // No block entity: the output reads 0 and is not stored.
        let bare = p(2, 2);
        let bare_state = comparator("west", "compare");
        world.put(bare, bare_state);
        assert_eq!(set_output_signal(&mut world, bare_state, bare, 9), 0);
        assert_eq!(stored(&world, bare), 0);
    }

    #[test]
    fn comparator_priorities() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 3);
        // A diode in front (output east, at (1, 0)) facing north: High.
        let at = p(0, 0);
        put(&mut world, at, comparator("west", "compare"));
        put(
            &mut world,
            p(1, 0),
            state("repeater", &[("facing", "north")]),
        );
        set(&mut world, p(-1, 0), composter(4));
        assert_eq!(pending(&world, at), Some((2, TickPriority::High as i32)));
        // Head to head (the repeater's input east of it, its output into the comparator):
        // Normal.
        let at = p(0, 2);
        put(&mut world, at, comparator("west", "compare"));
        put(
            &mut world,
            p(1, 2),
            state("repeater", &[("facing", "east")]),
        );
        set(&mut world, p(-1, 2), composter(4));
        assert_eq!(pending(&world, at), Some((2, TickPriority::Normal as i32)));
    }

    #[test]
    fn double_front_update() {
        let traced = Traced::leak();
        let mut world = MemoryWorld::with_behaviour(traced);
        floor(&mut world, Y, 3);
        let at = p(0, 0);
        let front = p(1, 0);
        put(&mut world, at, comparator("west", "compare"));
        // The input turns it on: the write's `onPlace` and the explicit update, twice.
        set(&mut world, p(-1, 0), composter(5));
        traced.take();
        world.step(2);
        assert!(powered(&world, at));
        assert_eq!(traced.heard_at(front), 2);
        // The input changes but it stays on: one front update.
        set(&mut world, p(-1, 0), composter(7));
        traced.take();
        world.step(2);
        assert_eq!(stored(&world, at), 7);
        assert_eq!(traced.heard_at(front), 1);
        // Ticked with nothing changed: compare mode updates its front anyway...
        let current = world.state(at);
        diode::schedule(&mut world, current, at, 1, TickPriority::Normal);
        world.step(1);
        assert_eq!(traced.heard_at(front), 1);
        // ...subtract mode does not.
        let sub = with(current, "mode", "subtract");
        world.put(at, sub);
        diode::schedule(&mut world, sub, at, 1, TickPriority::Normal);
        world.step(1);
        assert_eq!(traced.heard_at(front), 0);
        assert!(powered(&world, at));
    }

    #[test]
    fn reads_chest_through_conductor() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 4);
        // Facing west: stone at (-1, 0), a chest with 10 full stacks of 27 at (-2, 0):
        // floor(10 / 27 × 14) + 1 = 6.
        let at = p(0, 0);
        let c = comparator("west", "compare");
        put(&mut world, at, c);
        world.put(p(-1, 0), state("stone", &[]));
        chest(&mut world, p(-2, 0), 10);
        assert_eq!(input_signal(&mut world, c, at), 6);
        // Glass does not conduct: nothing.
        world.put(p(-1, 0), state("glass", &[]));
        assert_eq!(input_signal(&mut world, c, at), 0);
        // Directly behind: the chest's value replaces the diode input.
        let direct = p(0, 3);
        put(&mut world, direct, c);
        chest(&mut world, p(-1, 3), 1);
        assert_eq!(input_signal(&mut world, c, direct), 1);
        // A conductor strongly powered to 15 (by a repeater north of it) is read as 15, not
        // through.
        world.put(p(-1, 0), state("stone", &[]));
        let feeder = p(-1, -1);
        world.put(
            feeder,
            state("repeater", &[("facing", "north"), ("powered", "true")]),
        );
        assert_eq!(input_signal(&mut world, c, at), 15);
        // Below 15 (a comparator feeding 14 into the stone), the chest's value read through
        // the conductor replaces the stronger signal.
        put(
            &mut world,
            feeder,
            state("comparator", &[("facing", "north"), ("powered", "true")]),
        );
        world
            .block_entity_mut(feeder)
            .unwrap()
            .nbt
            .insert(OUTPUT_SIGNAL, Tag::Int(14));
        assert_eq!(diode::input_signal(&world, c, at), 14);
        assert_eq!(input_signal(&mut world, c, at), 6);
    }

    #[test]
    fn menu_change_reaches_comparator_after_two_ticks() {
        // S9: a click that changes the chest tells the comparator inside the handler; the
        // comparator changes two game ticks later (nothing at the first step).
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 3);
        let chest_pos = p(-1, 0);
        chest(&mut world, chest_pos, 0);
        let at = p(0, 0);
        put(&mut world, at, comparator("west", "compare"));
        block_entity::with_live(&mut world, chest_pos, |_, live| {
            let stone = ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), 64);
            live.contents_mut()
                .unwrap()
                .set(0, ItemSlot::from_stack(stone));
        })
        .unwrap();
        assert_eq!(pending(&world, at), Some((2, TickPriority::Normal as i32)));
        world.step(1);
        assert!(!powered(&world, at));
        world.step(1);
        assert!(powered(&world, at));
        assert_eq!(stored(&world, at), 1);
        // Taken back: off two ticks later.
        block_entity::with_live(&mut world, chest_pos, |_, live| {
            live.contents_mut().unwrap().set(0, ItemSlot::Empty);
        })
        .unwrap();
        world.step(1);
        assert!(powered(&world, at));
        world.step(1);
        assert!(!powered(&world, at));
        assert_eq!(stored(&world, at), 0);
    }

    #[test]
    fn placed_comparator_reads_at_once() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 2);
        chest(&mut world, p(1, 0), 27);
        // The player faces west (yaw 90): the input is east, at the chest.
        let who = player(GameMode::Creative);
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:comparator").unwrap(), 1);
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
        assert_eq!(stored(&world, at), 0);
        assert_eq!(pending(&world, at), Some((1, TickPriority::Normal as i32)));
        world.step(1);
        assert!(powered(&world, at));
        assert_eq!(stored(&world, at), 15);
    }

    #[test]
    fn will_tick_guards() {
        // A repeater's tick (High) runs before the comparator's (Normal) in the same game tick;
        // its front update reaches the comparator, whose own tick was already collected: no
        // second tick is scheduled.
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 4);
        let at = p(0, 0);
        let q = p(0, 2);
        put(&mut world, at, comparator("west", "compare"));
        // The repeater faces south: input (0, 3), output (0, 1), the comparator's south
        // neighbour (an air block, so no side input).
        put(&mut world, q, state("repeater", &[("facing", "south")]));
        set(&mut world, p(0, 3), state("redstone_block", &[]));
        set(&mut world, p(-1, 0), composter(5));
        assert_eq!(pending(&world, q), Some((2, TickPriority::High as i32)));
        assert_eq!(pending(&world, at), Some((2, TickPriority::Normal as i32)));
        world.step(2);
        assert!(powered(&world, at) && diode::powered(world.state(q)));
        assert_eq!(pending(&world, at), None);
        // Outside a run the same kind of update schedules (the input changes).
        set(&mut world, p(-1, 0), composter(6));
        assert_eq!(pending(&world, at), Some((4, TickPriority::Normal as i32)));
    }

    #[test]
    fn unsupported_by_shape_update() {
        let mut world = MemoryWorld::new();
        floor(&mut world, Y, 1);
        let at = p(0, 0);
        put(&mut world, at, comparator("west", "compare"));
        // The floor under it becomes a bottom slab: popped with its drops.
        set(
            &mut world,
            BlockPos::new(0, Y - 1, 0),
            state("stone_slab", &[("type", "bottom")]),
        );
        assert_eq!(world.state(at), 0);
        assert!(
            world
                .context()
                .events
                .drain()
                .any(|e| matches!(e, WorldEvent::DropResources { .. }))
        );
    }
}
