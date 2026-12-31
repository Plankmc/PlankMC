//! Redstone wire (M9 design D26, RS §1.6) with vanilla's default evaluator only (D24).
//!
//! **Connections.** Each horizontal side of a wire is `up` (it climbs the block on that side to
//! a wire on top of it), `side` (flat, to the block on that side or down to a wire below it) or
//! `none`. A side is recomputed from the world ([`connecting_side`]):
//!
//! * while the block above the wire is not a conductor (asked at the wire's own position, a
//!   vanilla quirk that only matters for shulker boxes), a side block that can carry a wire
//!   (a sturdy top face, a hopper or any trapdoor) with a wire on top of it connects `up` when
//!   its face towards the wire is sturdy, else `side`;
//! * otherwise the side is `side` when the side block connects towards the wire
//!   ([`BlockBehaviour::wire_connects`](crate::blocks::BlockBehaviour::wire_connects): wires,
//!   signal sources, repeaters along their axis, observers from their back) or when it is not a
//!   conductor and a wire lies below it; else `none`.
//!
//! The connection state ([`connection_state`]) recomputes all four sides and then straightens
//! the result: with nothing north or south, east and west become `side`, and with nothing east
//! or west, north and south do. A dot (all `none`) that stays a dot is kept, so an isolated wire
//! is a cross, a wire with one connection a line, and a dot made by a player persists.
//! Placement starts from the cross; a shape update from above recomputes, from below checks
//! survival, and from a side either replaces that side alone (same connectedness, not a cross)
//! or recomputes. A wire whose side connects past a non-wire block gives the wires diagonally
//! below and above that block a shape update ([`update_indirect_neighbour_shapes`]): this is
//! how stair-step wires reconnect.
//!
//! **Power.** The target power of a wire is the strongest signal of its six neighbours with
//! every wire muted (`context.redstone.wires_muted`, vanilla's shared `shouldSignal` switch),
//! 15 at once; below that, the maximum with the strongest neighbouring wire minus one, where
//! the neighbouring wires are the four beside it, the wire on top of a conductor beside it
//! (unless a conductor covers the wire) and the wire below a non-conductor beside it. A changed
//! target is written with flags 2 when the block is still the given state, and then each of
//! seven positions — the wire and its six neighbours, collected into a Java `HashSet` — sends a
//! six-neighbour update, in that set's iteration order
//! ([`BlockPosSet`], RS §1.6.4).
//!
//! **Signals.** A wire signals its power to the block below it and to each side it connects
//! towards (connections recomputed from the world), never upwards, and nothing while wires are
//! muted; its strong signal equals its weak one.
//!
//! **Placement and removal.** A new wire block computes its power, updates the neighbours of
//! the blocks above and below it, then runs the corner checks: at each side block, then above
//! each conductor side block or below each other side block, a wire found there updates its own
//! neighbours and those of each of its six neighbours. A removed wire updates the neighbours of
//! its six neighbours, runs the power update at the emptied position with its old state (no
//! write, but the seven updates when the computed power differs from the old one) and the corner
//! checks. A wire that loses its support drops its item and is removed.
//!
//! **Use.** A player who may build toggles a cross into a dot and back; each side whose
//! connectedness changed and whose block is a conductor gets a six-neighbour update that skips
//! the face towards the wire.

use std::iter::once;
use std::sync::OnceLock;

use plank_types::BlockPos;

use super::signal::{MAX_SIGNAL, PLANE_HORIZONTAL, get_best_neighbor_signal, wire_power};
use crate::blocks::families::state;
use crate::blocks::reactor::{Reactor, reactor};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::{PlaceContext, Placer};
use crate::interaction::use_on::{InteractionResult, SwingSource};
use crate::util::java_hash::BlockPosSet;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, block_id, relative, remove_block, updater};

/// The air state a wire becomes when its support goes.
const AIR: u16 = 0;

/// `RedstoneSide`: how a wire connects towards one horizontal side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Up the block on that side, to a wire on top of it.
    Up,
    /// Flat: to the block on that side, or down to a wire below it.
    Side,
    /// Not connected.
    None,
}

impl Side {
    /// `isConnected`: `up` or `side`.
    pub const fn is_connected(self) -> bool {
        !matches!(self, Side::None)
    }

    /// The property value.
    const fn name(self) -> &'static str {
        match self {
            Side::Up => "up",
            Side::Side => "side",
            Side::None => "none",
        }
    }

    fn from_name(name: &str) -> Self {
        match name {
            "up" => Side::Up,
            "side" => Side::Side,
            _ => Side::None,
        }
    }
}

/// The four sides of a wire in [`PLANE_HORIZONTAL`] order: north, east, south, west.
type Sides = [Side; 4];

/// The property of a horizontal side.
const fn property(direction: Direction) -> Option<&'static str> {
    match direction {
        Direction::North => Some("north"),
        Direction::East => Some("east"),
        Direction::South => Some("south"),
        Direction::West => Some("west"),
        Direction::Down | Direction::Up => None,
    }
}

/// The block is redstone wire.
pub fn is_wire(state: u16) -> bool {
    reactor(state) == Reactor::Wire
}

/// The wire's connection towards horizontal `direction` (`none` for a vertical direction or
/// another block).
pub fn side(state: u16, direction: Direction) -> Side {
    property(direction)
        .and_then(|name| state::get(state, name))
        .map_or(Side::None, Side::from_name)
}

/// `state` with its side towards `direction` set.
#[must_use]
fn with_side(state: u16, direction: Direction, side: Side) -> u16 {
    property(direction).map_or(state, |name| state::with(state, name, side.name()))
}

fn sides(state: u16) -> Sides {
    PLANE_HORIZONTAL.map(|direction| side(state, direction))
}

#[must_use]
fn with_sides(state: u16, sides: Sides) -> u16 {
    PLANE_HORIZONTAL
        .into_iter()
        .zip(sides)
        .fold(state, |state, (direction, side)| {
            with_side(state, direction, side)
        })
}

/// The wire's `power` (0 for other blocks).
pub fn power(state: u16) -> i32 {
    if is_wire(state) { wire_power(state) } else { 0 }
}

#[must_use]
fn with_power(state: u16, power: i32) -> u16 {
    state::with_int(state, "power", power)
}

/// A dot (no side connected) with `power`.
pub fn dot(power: i32) -> u16 {
    static DOT: OnceLock<u16> = OnceLock::new();
    let dot = *DOT.get_or_init(|| {
        plank_data::default_state!("minecraft:redstone_wire")
            .map_or(AIR, |wire| with_sides(with_power(wire, 0), [Side::None; 4]))
    });
    with_power(dot, power)
}

/// A cross (every side `side`) with `power`: the placement start (`crossState`).
pub fn cross(power: i32) -> u16 {
    with_sides(dot(power), [Side::Side; 4])
}

fn sides_are_cross(sides: Sides) -> bool {
    sides.iter().all(|side| side.is_connected())
}

fn sides_are_dot(sides: Sides) -> bool {
    sides.iter().all(|side| !side.is_connected())
}

/// `isCross`: every side connected.
pub fn is_cross(state: u16) -> bool {
    sides_are_cross(sides(state))
}

/// `isDot`: no side connected.
pub fn is_dot(state: u16) -> bool {
    sides_are_dot(sides(state))
}

/// `canSurviveOn`: a sturdy top face or a hopper carries a wire.
fn can_survive_on(below: u16) -> bool {
    state::sturdy(below, Direction::Up) || reactor(below) == Reactor::Hopper
}

/// Whether a wire at `pos` may climb: the block above it is not a conductor (asked at `pos`,
/// like vanilla).
fn can_connect_up(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let above = world.state(relative(pos, Direction::Up));
    !world.behaviour().is_conductor(world, above, pos)
}

/// `getConnectingSide(pos, direction)`: the connection of a wire at `pos` towards horizontal
/// `direction`, from the world; see the module documentation.
pub fn connecting_side(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> Side {
    connecting_side_with(world, pos, direction, can_connect_up(world, pos))
}

fn connecting_side_with(
    world: &dyn BlockWorld,
    pos: BlockPos,
    direction: Direction,
    can_connect_up: bool,
) -> Side {
    let behaviour = world.behaviour();
    let beside = relative(pos, direction);
    let beside_state = world.state(beside);
    if can_connect_up {
        let carries_wire =
            reactor(beside_state) == Reactor::Trapdoor || can_survive_on(beside_state);
        let on_top = world.state(relative(beside, Direction::Up));
        if carries_wire && behaviour.wire_connects(on_top, None) {
            return if state::sturdy(beside_state, direction.opposite()) {
                Side::Up
            } else {
                Side::Side
            };
        }
    }
    if behaviour.wire_connects(beside_state, Some(direction)) {
        return Side::Side;
    }
    let below = world.state(relative(beside, Direction::Down));
    if !behaviour.is_conductor(world, beside_state, beside) && behaviour.wire_connects(below, None)
    {
        Side::Side
    } else {
        Side::None
    }
}

/// `getConnectionState`: the sides of a wire at `pos` recomputed from the world and
/// straightened, keeping `state`'s power; a dot that stays a dot is kept.
pub fn connection_state(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let was_dot = is_dot(state);
    let up = can_connect_up(world, pos);
    let mut sides =
        PLANE_HORIZONTAL.map(|direction| connecting_side_with(world, pos, direction, up));
    if !(was_dot && sides_are_dot(sides)) {
        let [north, east, south, west] = sides.map(Side::is_connected);
        let no_north_south = !north && !south;
        let no_east_west = !east && !west;
        if !west && no_north_south {
            sides[3] = Side::Side;
        }
        if !east && no_north_south {
            sides[1] = Side::Side;
        }
        if !north && no_east_west {
            sides[0] = Side::Side;
        }
        if !south && no_east_west {
            sides[2] = Side::Side;
        }
    }
    with_sides(dot(power(state)), sides)
}

/// `getStateForPlacement` (redstone wire): the connection state of a cross at the clicked
/// position. `state` (the default state) is not used.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let _ = state;
    Some(connection_state(world, cross(0), context.clicked_pos()))
}

/// `canSurvive` (redstone wire): the block below has a sturdy top face or is a hopper.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let _ = state;
    can_survive_on(world.state(relative(pos, Direction::Down)))
}

/// `updateShape` (redstone wire); see the module documentation.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let world = world.as_dyn();
    let state = update.state;
    match update.direction {
        Direction::Down => {
            if can_survive_on(update.neighbor_state) {
                state
            } else {
                AIR
            }
        }
        Direction::Up => connection_state(world, state, update.pos),
        direction => {
            let new_side = connecting_side(world, update.pos, direction);
            if new_side.is_connected() == side(state, direction).is_connected() && !is_cross(state)
            {
                with_side(state, direction, new_side)
            } else {
                let start = with_side(cross(power(state)), direction, new_side);
                connection_state(world, start, update.pos)
            }
        }
    }
}

/// `onPlace` (redstone wire): only when the block changed (not a new power or shape): the power
/// update, the neighbours of the blocks above and below, then the corner checks.
pub fn on_place(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    old_state: u16,
    moved_by_piston: bool,
) {
    let _ = moved_by_piston;
    let block = block_id(state);
    if block_id(old_state) == block {
        return;
    }
    update_power_strength(world, pos, state);
    for direction in [Direction::Up, Direction::Down] {
        updater::update_neighbors_at(world, relative(pos, direction), block, None);
    }
    update_neighbors_of_neighboring_wires(world, pos, block);
}

/// `affectNeighborsAfterRemoval` (redstone wire): unless moved by a piston, the neighbours of
/// the six neighbours (D U N S W E), the power update at the emptied position with the old
/// state, then the corner checks.
pub fn affect_neighbors_after_removal(
    world: &mut dyn BlockWorld,
    old_state: u16,
    pos: BlockPos,
    moved_by_piston: bool,
) {
    if moved_by_piston {
        return;
    }
    let block = block_id(old_state);
    for direction in Direction::ALL {
        updater::update_neighbors_at(world, relative(pos, direction), block, None);
    }
    update_power_strength(world, pos, old_state);
    update_neighbors_of_neighboring_wires(world, pos, block);
}

/// `neighborChanged` (redstone wire): a wire that can no longer stand drops its item and is
/// removed (flags 3); otherwise its power is updated.
pub fn neighbor_changed(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    source_block: u32,
    moved_by_piston: bool,
) {
    let _ = (source_block, moved_by_piston);
    if can_survive(world.as_dyn(), state, pos) {
        update_power_strength(world, pos, state);
    } else {
        let record = WorldEvent::drop_resources(world, pos, state, None);
        world.context().events.push(record);
        remove_block(world, pos, false);
    }
}

/// `updateIndirectNeighbourShapes` (redstone wire): for each connected side whose block is not
/// a wire, a wire diagonally below and then one diagonally above that block get a shape update
/// as if their neighbour towards the wire (the block below or above the wire) had changed.
pub fn update_indirect_neighbour_shapes(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    flags: UpdateFlags,
    limit: i32,
) {
    for direction in PLANE_HORIZONTAL {
        if !side(state, direction).is_connected() {
            continue;
        }
        let beside = relative(pos, direction);
        if is_wire(world.state(beside)) {
            continue;
        }
        for vertical in [Direction::Down, Direction::Up] {
            let diagonal = relative(beside, vertical);
            if !is_wire(world.state(diagonal)) {
                continue;
            }
            let towards = direction.opposite();
            let neighbor_pos = relative(diagonal, towards);
            let neighbor_state = world.state(neighbor_pos);
            updater::shape_update(
                world,
                ShapeUpdate {
                    pos: diagonal,
                    state: 0,
                    direction: towards,
                    neighbor_pos,
                    neighbor_state,
                },
                flags,
                limit,
            );
        }
    }
}

/// `isSignalSource` (redstone wire): always. Vanilla's answer is "while wires are not muted",
/// but nothing asks it while they are (muting spans only a wire's own block-signal read), and
/// the hook has no world to read the flag from.
pub fn is_signal_source(state: u16) -> bool {
    let _ = state;
    true
}

/// `getSignal` (redstone wire): the weak power towards the receiver at `pos - direction`:
/// the power to the block below and to the sides the wire connects towards (recomputed from
/// the world), never upwards, 0 while wires are muted.
pub fn signal(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> i32 {
    if world.context_ref().redstone.wires_muted || direction == Direction::Down {
        return 0;
    }
    let power = power(state);
    if power == 0 {
        return 0;
    }
    if direction == Direction::Up
        || side(connection_state(world, state, pos), direction.opposite()).is_connected()
    {
        power
    } else {
        0
    }
}

/// `getDirectSignal` (redstone wire): the strong power towards the receiver at
/// `pos - direction`, the same as [`signal`] (0 while wires are muted).
pub fn direct_signal(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    direction: Direction,
) -> i32 {
    signal(world, state, pos, direction)
}

/// `useWithoutItem` (redstone wire): a player who may build turns a cross into a dot and a dot
/// into a cross (keeping the power, through the connection state); a new state is written with
/// flags 3 and the conductors on the sides whose connectedness changed are told.
pub fn use_without_item(
    world: &mut dyn BlockWorld,
    placer: &Placer,
    state: u16,
    pos: BlockPos,
) -> InteractionResult {
    if !placer.may_build() {
        return InteractionResult::Pass;
    }
    let toggled = if is_cross(state) {
        dot(power(state))
    } else if is_dot(state) {
        cross(power(state))
    } else {
        return InteractionResult::Pass;
    };
    let new_state = connection_state(world.as_dyn(), toggled, pos);
    if new_state == state {
        return InteractionResult::Pass;
    }
    world.set_block_default(pos, new_state, UpdateFlags::ALL);
    updates_on_shape_change(world, pos, state, new_state);
    InteractionResult::Success(SwingSource::Client)
}

/// `updatesOnShapeChange`: a conductor on a side whose connectedness changed updates its
/// neighbours, except the wire.
fn updates_on_shape_change(world: &mut dyn BlockWorld, pos: BlockPos, old: u16, new: u16) {
    for direction in PLANE_HORIZONTAL {
        if side(old, direction).is_connected() == side(new, direction).is_connected() {
            continue;
        }
        let beside = relative(pos, direction);
        let beside_state = world.state(beside);
        if world
            .behaviour()
            .is_conductor(world.as_dyn(), beside_state, beside)
        {
            updater::update_neighbors_at(world, beside, block_id(new), Some(direction.opposite()));
        }
    }
}

/// `DefaultRedstoneWireEvaluator.updatePowerStrength`: a changed target power is written with
/// flags 2 when the block at `pos` is still `state`; then the wire and its six neighbours, in
/// Java `HashSet` order, each update their six neighbours. With the old state of a removed wire
/// nothing is written but the updates still go out when the power differs.
pub fn update_power_strength(world: &mut dyn BlockWorld, pos: BlockPos, state: u16) {
    let target = target_strength(world, pos);
    if power(state) == target {
        return;
    }
    if world.state(pos) == state {
        world.set_block_default(pos, with_power(state, target), UpdateFlags::CLIENTS);
    }
    let block = block_id(state);
    let positions: BlockPosSet = once(pos)
        .chain(Direction::ALL.map(|direction| relative(pos, direction)))
        .collect();
    for source in positions.iter() {
        updater::update_neighbors_at(world, source, block, None);
    }
}

/// `calculateTargetStrength`: the block signal with wires muted, 15 at once, else at least the
/// incoming wire signal.
pub fn target_strength(world: &mut dyn BlockWorld, pos: BlockPos) -> i32 {
    let block_signal = block_signal(world, pos);
    if block_signal == MAX_SIGNAL {
        return block_signal;
    }
    block_signal.max(incoming_wire_signal(world.as_dyn(), pos))
}

/// `getBlockSignal`: the strongest neighbour signal into `pos` while every wire is muted.
fn block_signal(world: &mut dyn BlockWorld, pos: BlockPos) -> i32 {
    world.context().redstone.wires_muted = true;
    let signal = get_best_neighbor_signal(world.as_dyn(), pos);
    world.context().redstone.wires_muted = false;
    signal
}

/// `getIncomingWireSignal`: the strongest neighbouring wire minus one (at least 0): the four
/// beside `pos`, on top of a conductor beside it (unless the block above `pos` conducts) and
/// below a non-conductor beside it.
fn incoming_wire_signal(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let behaviour = world.behaviour();
    let above = relative(pos, Direction::Up);
    let mut best = 0;
    for direction in PLANE_HORIZONTAL {
        let beside = relative(pos, direction);
        let beside_state = world.state(beside);
        best = best.max(power(beside_state));
        if behaviour.is_conductor(world, beside_state, beside) {
            if !behaviour.is_conductor(world, world.state(above), above) {
                best = best.max(power(world.state(relative(beside, Direction::Up))));
            }
        } else {
            best = best.max(power(world.state(relative(beside, Direction::Down))));
        }
    }
    (best - 1).max(0)
}

/// `updateNeighborsOfNeighboringWires`: the corner checks at the four side blocks, then above
/// each conductor side block or below each other one.
fn update_neighbors_of_neighboring_wires(world: &mut dyn BlockWorld, pos: BlockPos, block: u32) {
    for direction in PLANE_HORIZONTAL {
        check_corner_change_at(world, relative(pos, direction), block);
    }
    for direction in PLANE_HORIZONTAL {
        let beside = relative(pos, direction);
        let beside_state = world.state(beside);
        let vertical = if world
            .behaviour()
            .is_conductor(world.as_dyn(), beside_state, beside)
        {
            Direction::Up
        } else {
            Direction::Down
        };
        check_corner_change_at(world, relative(beside, vertical), block);
    }
}

/// `checkCornerChangeAt`: a wire at `pos` updates its neighbours and those of each of its six
/// neighbours (D U N S W E).
fn check_corner_change_at(world: &mut dyn BlockWorld, pos: BlockPos, block: u32) {
    if !is_wire(world.state(pos)) {
        return;
    }
    updater::update_neighbors_at(world, pos, block, None);
    for direction in Direction::ALL {
        updater::update_neighbors_at(world, relative(pos, direction), block, None);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use plank_data::blocks::{block, default_state};
    use plank_items::{ItemId, ItemStack};
    use plank_types::{GameMode, Vec3};
    use plank_world::BlockEntity;

    use super::*;
    use crate::blocks::sign::SignEditors;
    use crate::blocks::{BlockBehaviour, vanilla};
    use crate::interaction::place::place_block_item;
    use crate::interaction::place_context::{Hand, Hit};
    use crate::redstone::signal::{get_signal, has_neighbor_signal};
    use crate::world::memory::MemoryWorld;
    use crate::world::precipitation::Precipitation;
    use crate::world::random::SimpleRandom;
    use crate::world::{UPDATE_ORDER, UPDATE_SHAPE_ORDER};

    const NONE: Side = Side::None;
    const SIDE: Side = Side::Side;
    const UP: Side = Side::Up;

    /// Vanilla behaviour that records, in order, every neighbour update (`update P`) and shape
    /// update (`shape P`, the updated position) with `updates`, and with `writes` every new
    /// wire state written (`wire P power`, from `onPlace`, which runs on every state change).
    #[derive(Debug)]
    struct Trace {
        updates: bool,
        writes: bool,
        log: Mutex<Vec<String>>,
    }

    impl Trace {
        fn leak(updates: bool, writes: bool) -> &'static Trace {
            Box::leak(Box::new(Trace {
                updates,
                writes,
                log: Mutex::default(),
            }))
        }

        fn push(&self, line: String) {
            self.log.lock().unwrap().push(line);
        }

        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.log.lock().unwrap())
        }
    }

    impl BlockBehaviour for Trace {
        fn update_shape(&self, world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
            if self.updates {
                self.push(format!("shape {}", update.pos));
            }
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
            if self.updates {
                self.push(format!("update {pos}"));
            }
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
            if self.writes && is_wire(state) {
                self.push(format!("wire {pos} {}", power(state)));
            }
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

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// A wire with sides (north, east, south, west) and `power`.
    fn wire(sides: Sides, power: i32) -> u16 {
        with_sides(dot(power), sides)
    }

    /// An east–west line.
    fn line_x(power: i32) -> u16 {
        wire([NONE, SIDE, NONE, SIDE], power)
    }

    /// Stone at `y` over the given x and z ranges.
    fn floor(world: &mut MemoryWorld, xs: std::ops::RangeInclusive<i32>, y: i32, zs: [i32; 2]) {
        for x in xs {
            for z in zs[0]..=zs[1] {
                world.put(p(x, y, z), s("stone"));
            }
        }
    }

    /// The six-neighbour update from `source`: its targets in W E D U N S order.
    fn multi(source: BlockPos) -> Vec<String> {
        UPDATE_ORDER
            .iter()
            .map(|&d| format!("update {}", relative(source, d)))
            .collect()
    }

    /// The same without the face `skip`.
    fn multi_except(source: BlockPos, skip: Direction) -> Vec<String> {
        UPDATE_ORDER
            .iter()
            .filter(|&&d| d != skip)
            .map(|&d| format!("update {}", relative(source, d)))
            .collect()
    }

    /// The shape updates of a change at `source`: its neighbours in W E N S D U order.
    fn shapes(source: BlockPos) -> Vec<String> {
        UPDATE_SHAPE_ORDER
            .iter()
            .map(|&d| format!("shape {}", relative(source, d)))
            .collect()
    }

    fn written(pos: BlockPos, power: i32) -> String {
        format!("wire {pos} {power}")
    }

    fn player(mode: GameMode) -> Placer {
        Placer {
            entity_id: 7,
            uuid: 0xAB,
            mode,
            yaw: 0.0,
            pitch: 90.0,
            eyes: Vec3::new(0.5, 3.62, 0.5),
            feet: Vec3::new(0.5, 2.0, 0.5),
            secondary_use: false,
            op_level: 0,
        }
    }

    /// A creative player places a redstone item against `face` of `on` (clicked in the face's
    /// centre).
    fn place_wire(world: &mut MemoryWorld, on: BlockPos, face: Direction) -> InteractionResult {
        let target = relative(on, face);
        let centre =
            |base: i32, offset: i32| f64::from(base) + 0.5 + f64::from(offset - base) / 2.0;
        let hit = Hit {
            pos: on,
            face,
            location: Vec3::new(
                centre(on.x, target.x),
                centre(on.y, target.y),
                centre(on.z, target.z),
            ),
            inside: false,
        };
        let who = player(GameMode::Creative);
        let mut stack = ItemStack::of(ItemId::from_name("minecraft:redstone").unwrap(), 16);
        let mut signs = SignEditors::new();
        place_block_item(world, &who, Hand::Main, &mut stack, hit, &mut signs, true).result
    }

    #[test]
    fn states_and_sides() {
        assert!(is_wire(cross(0)) && is_wire(dot(15)));
        assert_eq!(sides(cross(3)), [SIDE; 4]);
        assert_eq!(power(cross(3)), 3);
        assert_eq!(sides(dot(0)), [NONE; 4]);
        assert_eq!(dot(0), s("redstone_wire"), "the default state is the dot");
        assert_eq!(
            line_x(7),
            sw(
                "redstone_wire",
                &[
                    ("north", "none"),
                    ("east", "side"),
                    ("south", "none"),
                    ("west", "side"),
                    ("power", "7"),
                ]
            )
        );
        assert_eq!(side(line_x(0), Direction::East), SIDE);
        assert_eq!(side(line_x(0), Direction::Up), NONE);
        assert!(
            is_cross(wire([UP, SIDE, UP, SIDE], 0)),
            "up counts as connected"
        );
        assert!(!is_cross(line_x(0)) && !is_dot(line_x(0)));
        assert_eq!(power(s("stone")), 0);
        let daylight = sw("daylight_detector", &[("power", "9")]);
        assert_eq!(power(daylight), 0, "only wires have a wire power");
    }

    #[test]
    fn placement_cross_line_dot_up_side() {
        let mut world = MemoryWorld::new();
        floor(&mut world, -4..=4, -1, [-4, 4]);
        // An isolated wire is a cross.
        let a = p(0, 0, 0);
        assert!(place_wire(&mut world, p(0, -1, 0), Direction::Up).consumes_action());
        assert_eq!(world.state(a), cross(0));
        // A second one east of it: both are east–west lines.
        let b = p(1, 0, 0);
        assert!(place_wire(&mut world, p(1, -1, 0), Direction::Up).consumes_action());
        assert_eq!(world.state(b), line_x(0));
        assert_eq!(world.state(a), line_x(0));
        // A third north of the first: a north–south line, and the first turns a corner (its
        // straightened west side goes).
        let c = p(0, 0, -1);
        assert!(place_wire(&mut world, p(0, -1, -1), Direction::Up).consumes_action());
        assert_eq!(world.state(c), wire([SIDE, NONE, SIDE, NONE], 0));
        assert_eq!(world.state(a), wire([SIDE, SIDE, NONE, NONE], 0));

        // A dot made by the player stays a dot when its neighbours change around it…
        let d = p(-3, 0, 3);
        assert!(place_wire(&mut world, p(-3, -1, 3), Direction::Up).consumes_action());
        assert_eq!(world.state(d), cross(0));
        let creative = player(GameMode::Creative);
        let toggled = use_without_item(&mut world, &creative, cross(0), d);
        assert_eq!(toggled, InteractionResult::Success(SwingSource::Client));
        assert_eq!(world.state(d), dot(0));
        assert!(world.set_block_default(p(-3, 1, 3), s("stone"), UpdateFlags::ALL));
        assert!(world.set_block_default(p(-3, 0, 4), s("stone"), UpdateFlags::ALL));
        assert_eq!(world.state(d), dot(0));
        // …until something connects: a redstone block west of it powers it and makes it a
        // line.
        let source = s("redstone_block");
        assert!(world.set_block_default(p(-4, 0, 3), source, UpdateFlags::ALL));
        assert_eq!(world.state(d), line_x(15));

        // Up a full block to a wire on top of it: `up`.
        assert!(world.set_block_default(p(3, 0, -3), s("stone"), UpdateFlags::ALL));
        assert!(place_wire(&mut world, p(3, 0, -3), Direction::Up).consumes_action());
        assert!(place_wire(&mut world, p(2, -1, -3), Direction::Up).consumes_action());
        assert_eq!(world.state(p(2, 0, -3)), wire([NONE, UP, NONE, SIDE], 0));
        // The upper wire hears it through the indirect shape update.
        assert_eq!(world.state(p(3, 1, -3)), line_x(0));
        // Up a top slab, whose side face is not sturdy: `side`.
        let top_slab = sw("smooth_stone_slab", &[("type", "top")]);
        assert!(world.set_block_default(p(3, 0, 2), top_slab, UpdateFlags::ALL));
        assert!(place_wire(&mut world, p(3, 0, 2), Direction::Up).consumes_action());
        assert!(place_wire(&mut world, p(2, -1, 2), Direction::Up).consumes_action());
        assert_eq!(world.state(p(2, 0, 2)), line_x(0));
        assert_eq!(connecting_side(&world, p(2, 0, 2), Direction::East), SIDE);
        assert_eq!(world.state(p(3, 1, 2)), line_x(0));
        // Up glass: `up` (glass does not conduct, but its faces are sturdy).
        assert!(world.set_block_default(p(3, 0, 4), s("glass"), UpdateFlags::ALL));
        assert!(place_wire(&mut world, p(3, 0, 4), Direction::Up).consumes_action());
        assert!(place_wire(&mut world, p(2, -1, 4), Direction::Up).consumes_action());
        assert_eq!(world.state(p(2, 0, 4)), wire([NONE, UP, NONE, SIDE], 0));
    }

    #[test]
    fn stair_steps_reconnect_indirectly() {
        let (low, step, high) = (p(0, 0, 0), p(1, 0, 0), p(1, 1, 0));
        let set = |world: &mut MemoryWorld, pos: BlockPos, state: u16| {
            assert!(world.set_block_default(pos, state, UpdateFlags::ALL));
        };
        let place = |world: &mut MemoryWorld, pos: BlockPos| {
            let state = connection_state(world, cross(0), pos);
            set(world, pos, state);
        };
        for upper_first in [true, false] {
            let mut world = MemoryWorld::new();
            floor(&mut world, -3..=4, -1, [-2, 2]);
            world.put(step, s("stone"));
            // The first wire sees nothing to connect to: a cross. The second one connects, and
            // the first hears it only through the indirect shape update (they are diagonal).
            let (first, second) = if upper_first {
                (high, low)
            } else {
                (low, high)
            };
            place(&mut world, first);
            assert_eq!(world.state(first), cross(0), "upper first: {upper_first}");
            place(&mut world, second);
            assert_eq!(
                world.state(low),
                wire([NONE, UP, NONE, SIDE], 0),
                "upper first: {upper_first}"
            );
            assert_eq!(world.state(high), line_x(0), "upper first: {upper_first}");

            // Power climbs and descends a conductor.
            let source = s("redstone_block");
            set(&mut world, p(-1, 0, 0), source);
            assert_eq!(power(world.state(low)), 15);
            assert_eq!(power(world.state(high)), 14);
            set(&mut world, p(-1, 0, 0), 0);
            assert_eq!(power(world.state(low)), 0);
            assert_eq!(power(world.state(high)), 0);
            set(&mut world, p(2, 1, 0), source);
            assert_eq!(power(world.state(high)), 15);
            assert_eq!(power(world.state(low)), 14);
        }

        // Glass carries the wire and the `up` connection, but power only climbs it: below a
        // non-conductor a wire reads the wire under the block beside it, not the one on top.
        let mut world = MemoryWorld::new();
        floor(&mut world, -3..=4, -1, [-2, 2]);
        world.put(step, s("glass"));
        place(&mut world, low);
        place(&mut world, high);
        assert_eq!(world.state(low), wire([NONE, UP, NONE, SIDE], 0));
        assert_eq!(world.state(high), line_x(0));
        set(&mut world, p(2, 1, 0), s("redstone_block"));
        assert_eq!(power(world.state(high)), 15);
        assert_eq!(power(world.state(low)), 0, "no power down through glass");
        set(&mut world, p(-1, 0, 0), s("redstone_block"));
        assert_eq!(power(world.state(low)), 15);
        set(&mut world, p(2, 1, 0), 0);
        assert_eq!(power(world.state(high)), 14, "power climbs glass");

        // A conductor above the lower wire cuts the step: neither side connects and no power
        // crosses it.
        let mut world = MemoryWorld::new();
        floor(&mut world, -3..=4, -1, [-2, 2]);
        world.put(step, s("stone"));
        place(&mut world, low);
        place(&mut world, high);
        set(&mut world, p(0, 1, 0), s("stone"));
        assert_eq!(connecting_side(&world, low, Direction::East), NONE);
        assert_eq!(connecting_side(&world, high, Direction::West), NONE);
        set(&mut world, p(2, 1, 0), s("redstone_block"));
        assert_eq!(power(world.state(high)), 15);
        assert_eq!(power(world.state(low)), 0);
    }

    #[test]
    fn line_powers_15_to_0_in_one_cascade() {
        let trace = Trace::leak(false, true);
        let mut world = MemoryWorld::with_behaviour(trace);
        floor(&mut world, 0..=17, -1, [0, 0]);
        for x in 1..=16 {
            world.put(p(x, 0, 0), line_x(0));
        }
        let source = p(0, 0, 0);
        assert!(world.set_block_default(source, s("redstone_block"), UpdateFlags::ALL));
        // One cascade, depth first: each wire is written once, in line order, before the
        // call returns; the sixteenth stays at 0.
        let powers: Vec<i32> = (1..=16).map(|x| power(world.state(p(x, 0, 0)))).collect();
        assert_eq!(powers, (0..=15).rev().collect::<Vec<i32>>());
        let expected: Vec<String> = (1..=15).map(|x| written(p(x, 0, 0), 16 - x)).collect();
        assert_eq!(trace.take(), expected);
        let mut changed = vec![source];
        changed.extend((1..=15).map(|x| p(x, 0, 0)));
        assert_eq!(world.changed(), changed);
        assert!(!world.context_ref().updater.is_running());
        assert!(!world.context_ref().redstone.wires_muted);
        // Nothing waits for a tick.
        world.step(4);
        assert!(trace.take().is_empty());
        assert_eq!(world.changed().len(), changed.len());
    }

    /// The trace of a redstone block placed (flags 3) west of an unpowered east–west wire at
    /// `w`, whose seven positions run in `order` (S6 fixture indices: 0 the wire, then down,
    /// up, north, south, west, east).
    fn powering_trace(w: BlockPos, order: &str) -> (Vec<String>, Vec<String>) {
        let trace = Trace::leak(true, false);
        let mut world = MemoryWorld::with_behaviour(trace);
        for x in w.x - 2..=w.x + 2 {
            for z in w.z - 2..=w.z + 2 {
                world.put(p(x, w.y - 1, z), s("stone"));
            }
        }
        world.put(w, line_x(0));
        let source = relative(w, Direction::West);
        assert!(world.set_block_default(source, s("redstone_block"), UpdateFlags::ALL));
        assert_eq!(world.state(w), line_x(15));
        let members: Vec<BlockPos> = once(w)
            .chain(Direction::ALL.map(|d| relative(w, d)))
            .collect();
        // The block's six-neighbour update reaches the wire at its second step; the wire's
        // flags-2 write queues its six shape updates, then its seven six-neighbour updates in
        // `HashSet` order; the block's update resumes; then the block's own shape updates.
        let from_block = multi(source);
        let mut expected = from_block[..2].to_vec();
        expected.extend(shapes(w));
        for index in order.chars() {
            let index = usize::try_from(index.to_digit(10).unwrap()).unwrap();
            expected.extend(multi(members[index]));
        }
        expected.extend_from_slice(&from_block[2..]);
        expected.extend(shapes(source));
        (trace.take(), expected)
    }

    #[test]
    fn seven_updates_in_hashset_order() {
        // S1's wire on Paper (D, S, E, centre, U, N, W) and RS §1.6.4's worked examples.
        for (w, order) in [
            (p(3, -60, -3), "1460235"),
            (p(0, 64, 0), "0146235"),
            (p(-1, 64, -1), "2350146"),
        ] {
            let (actual, expected) = powering_trace(w, order);
            assert_eq!(actual, expected, "wire at {w}");
        }
        // The set itself, as the evaluator builds it.
        let w = p(-1, 64, -1);
        let set: BlockPosSet = once(w)
            .chain(Direction::ALL.map(|d| relative(w, d)))
            .collect();
        let order: Vec<BlockPos> = set.iter().collect();
        assert_eq!(
            order,
            [
                p(-1, 65, -1),
                p(-1, 64, -2),
                p(-2, 64, -1),
                w,
                p(-1, 63, -1),
                p(-1, 64, 0),
                p(0, 64, -1),
            ]
        );
    }

    #[test]
    fn removal_powers_down_stepwise() {
        // Two wires lose their source: each still sees the other, so they power each other
        // down in steps of two, one nested update after the other, within one call.
        let trace = Trace::leak(false, true);
        let mut world = MemoryWorld::with_behaviour(trace);
        floor(&mut world, -2..=4, -1, [-2, 2]);
        let (source, w1, w2) = (p(0, 0, 0), p(1, 0, 0), p(2, 0, 0));
        world.put(source, s("redstone_block"));
        world.put(w1, line_x(15));
        world.put(w2, line_x(14));
        assert!(world.set_block_default(source, 0, UpdateFlags::ALL));
        let mut expected = Vec::new();
        for power in (0..=13).rev() {
            expected.push(written(if power % 2 == 1 { w1 } else { w2 }, power));
        }
        expected.push(written(w1, 0));
        assert_eq!(trace.take(), expected);
        assert_eq!(world.state(w1), line_x(0));
        assert_eq!(world.state(w2), line_x(0));

        // A longer line: the first wire first drops to 13 (its neighbour still has 14); every
        // wire only goes down, and all reach 0 in the same call.
        let trace = Trace::leak(false, true);
        let mut world = MemoryWorld::with_behaviour(trace);
        floor(&mut world, -2..=8, -1, [-2, 2]);
        for x in 1..=6 {
            world.put(p(x, 0, 0), line_x(0));
        }
        assert!(world.set_block_default(source, s("redstone_block"), UpdateFlags::ALL));
        trace.take();
        assert!(world.set_block_default(source, 0, UpdateFlags::ALL));
        let writes = trace.take();
        assert_eq!(writes[0], written(w1, 13));
        assert!(writes.len() > 6, "{writes:?}");
        for x in 1..=6 {
            let pos = p(x, 0, 0);
            let prefix = format!("wire {pos} ");
            let powers: Vec<i32> = writes
                .iter()
                .filter_map(|line| line.strip_prefix(&prefix))
                .map(|power| power.parse().unwrap())
                .collect();
            assert!(powers.windows(2).all(|w| w[0] > w[1]), "{pos}: {powers:?}");
            assert_eq!(powers.last(), Some(&0), "{pos}");
            assert_eq!(power(world.state(pos)), 0);
        }

        // Breaking a wire in a powered line: the corner checks wake the wire beyond the gap,
        // which then powers down with the rest; the wire before the gap keeps its power.
        let mut world = MemoryWorld::new();
        floor(&mut world, -2..=8, -1, [-2, 2]);
        for x in 1..=4 {
            world.put(p(x, 0, 0), line_x(0));
        }
        assert!(world.set_block_default(source, s("redstone_block"), UpdateFlags::ALL));
        assert_eq!(power(world.state(p(4, 0, 0))), 12);
        assert!(world.set_block_default(w2, 0, UpdateFlags::ALL));
        assert_eq!(power(world.state(w1)), 15);
        assert_eq!(power(world.state(p(3, 0, 0))), 0);
        assert_eq!(power(world.state(p(4, 0, 0))), 0);
    }

    #[test]
    fn on_place_and_removal_neighbour_updates() {
        let trace = Trace::leak(true, false);
        let mut world = MemoryWorld::with_behaviour(trace);
        floor(&mut world, -3..=3, -1, [-3, 3]);
        let (w0, e1) = (p(0, 0, 0), p(1, 0, 0));
        world.put(e1, cross(0));
        let placed = connection_state(&world, cross(0), w0);
        assert_eq!(placed, line_x(0));
        assert!(world.set_block_default(w0, placed, UpdateFlags::ALL));
        // `onPlace`: no power change; the blocks above and below; the corner check finds the
        // wire east of it. Then the placement's own neighbour update; then its shape updates,
        // the eastern one turning the cross into a line (whose own shape updates nest there).
        let mut expected = multi(p(0, 1, 0));
        expected.extend(multi(p(0, -1, 0)));
        expected.extend(multi(e1));
        for d in Direction::ALL {
            expected.extend(multi(relative(e1, d)));
        }
        expected.extend(multi(w0));
        let around = shapes(w0);
        expected.extend_from_slice(&around[..2]);
        expected.extend(shapes(e1));
        expected.extend_from_slice(&around[2..]);
        assert_eq!(trace.take(), expected);
        assert_eq!(world.state(e1), line_x(0));

        // Removal: the six neighbours' neighbours, no power change at the empty position, the
        // corner check, then the removal's own neighbour and shape updates; the eastern wire,
        // alone again, becomes a cross.
        assert!(world.set_block_default(w0, 0, UpdateFlags::ALL));
        let mut expected = Vec::new();
        for d in Direction::ALL {
            expected.extend(multi(relative(w0, d)));
        }
        expected.extend(multi(e1));
        for d in Direction::ALL {
            expected.extend(multi(relative(e1, d)));
        }
        expected.extend(multi(w0));
        expected.extend_from_slice(&around[..2]);
        expected.extend(shapes(e1));
        expected.extend_from_slice(&around[2..]);
        assert_eq!(trace.take(), expected);
        assert_eq!(world.state(e1), cross(0));
    }

    #[test]
    fn dot_toggle_updates_conductors() {
        let trace = Trace::leak(true, false);
        let mut world = MemoryWorld::with_behaviour(trace);
        floor(&mut world, -2..=2, -1, [-2, 2]);
        let (w, north) = (p(0, 0, 0), p(0, 0, -1));
        world.put(w, cross(0));
        world.put(north, s("stone"));
        let creative = player(GameMode::Creative);
        // Cross to dot: written with flags 3, then the stone (a conductor on a side whose
        // connectedness changed) updates its neighbours but the wire.
        let result = use_without_item(&mut world, &creative, cross(0), w);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        assert_eq!(world.state(w), dot(0));
        let mut expected = multi(w);
        expected.extend(shapes(w));
        expected.extend(multi_except(north, Direction::South));
        assert_eq!(trace.take(), expected);
        assert_eq!(world.changed(), [w]);
        // And back, keeping the power (nothing updates the wire itself, so it stays).
        world.put(w, dot(9));
        let result = use_without_item(&mut world, &creative, dot(9), w);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        assert_eq!(world.state(w), cross(9));
        let mut expected = multi(w);
        expected.extend(shapes(w));
        expected.extend(multi_except(north, Direction::South));
        assert_eq!(trace.take(), expected);

        // A line is neither: nothing happens.
        world.put(w, line_x(0));
        let result = use_without_item(&mut world, &creative, line_x(0), w);
        assert_eq!(result, InteractionResult::Pass);
        assert!(trace.take().is_empty());
        // A wire connected on all four sides stays a cross: nothing happens.
        for d in PLANE_HORIZONTAL {
            world.put(relative(w, d), cross(0));
        }
        world.put(w, cross(0));
        let result = use_without_item(&mut world, &creative, cross(0), w);
        assert_eq!(result, InteractionResult::Pass);
        assert!(trace.take().is_empty());
        // Adventure players may not build.
        world.put(p(2, 0, 2), cross(0));
        let adventure = player(GameMode::Adventure);
        let result = use_without_item(&mut world, &adventure, cross(0), p(2, 0, 2));
        assert_eq!(result, InteractionResult::Pass);
        assert_eq!(world.state(p(2, 0, 2)), cross(0));
    }

    #[test]
    fn survives_on_hopper_not_glass_side() {
        let mut world = MemoryWorld::new();
        let (below, at) = (p(0, 0, 0), p(0, 1, 0));
        for (state, survives) in [
            (s("stone"), true),
            (s("glass"), true),
            (s("hopper"), true),
            (sw("smooth_stone_slab", &[("type", "top")]), true),
            (sw("smooth_stone_slab", &[("type", "bottom")]), false),
            (s("oak_trapdoor"), false),
            (s("glass_pane"), false),
            (0, false),
        ] {
            world.put(below, state);
            assert_eq!(can_survive(&world, cross(0), at), survives, "on {state}");
        }

        // A player places a wire on a hopper, but not against the side of a glass block.
        let mut world = MemoryWorld::new();
        world.put(p(0, 5, 0), s("hopper"));
        assert!(place_wire(&mut world, p(0, 5, 0), Direction::Up).consumes_action());
        assert!(is_wire(world.state(p(0, 6, 0))));
        world.put(p(4, 5, 0), s("glass"));
        assert_eq!(
            place_wire(&mut world, p(4, 5, 0), Direction::East),
            InteractionResult::Fail
        );
        assert_eq!(world.state(p(5, 5, 0)), 0);
        assert!(place_wire(&mut world, p(4, 5, 0), Direction::Up).consumes_action());
        assert!(is_wire(world.state(p(4, 6, 0))));

        // Its support removed with flags 3: the neighbour update comes first and removes it
        // with its drop (no break particles).
        world.context().events.drain();
        let w = p(4, 6, 0);
        let placed = world.state(w);
        assert!(world.set_block_default(p(4, 5, 0), 0, UpdateFlags::ALL));
        assert_eq!(world.state(w), 0);
        let events = world.context().events.events().to_vec();
        assert!(events.contains(&WorldEvent::DropResources {
            pos: w,
            state: placed,
            block_entity: None,
            breaker: None,
            around: crate::loot::eval::Neighbours::at(&world, w),
        }));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, WorldEvent::LevelEvent { event: 2001, .. })),
            "{events:?}"
        );
        // With flags 2 only the shape update from below sees it: destroyed with level event
        // 2001 and its drop.
        world.context().events.drain();
        world.put(p(4, 5, 0), s("glass"));
        world.put(w, placed);
        assert!(world.set_block_default(p(4, 5, 0), 0, UpdateFlags::CLIENTS));
        assert_eq!(world.state(w), 0);
        let events = world.context().events.events().to_vec();
        assert!(events.contains(&WorldEvent::LevelEvent {
            event: 2001,
            pos: w,
            data: i32::from(placed),
            global: false,
            except: None,
        }));
        assert!(
            events
                .iter()
                .any(|e| matches!(e, WorldEvent::DropResources { pos, .. } if *pos == w))
        );
    }

    #[test]
    fn signals_follow_connections_and_muting() {
        let mut world = MemoryWorld::new();
        floor(&mut world, -3..=6, -1, [-3, 3]);
        let w = p(1, 0, 0);
        world.put(w, line_x(0));
        assert!(world.set_block_default(p(0, 0, 0), s("redstone_block"), UpdateFlags::ALL));
        let state = world.state(w);
        assert_eq!(state, line_x(15));
        let v = vanilla();
        assert!(v.is_signal_source(state));
        // To the block below and along its line (the receiver asks with the direction from
        // itself to the wire), never upwards, not to the sides it does not connect to.
        assert_eq!(v.signal(&world, state, w, Direction::Up), 15);
        assert_eq!(v.signal(&world, state, w, Direction::Down), 0);
        assert_eq!(v.signal(&world, state, w, Direction::West), 15);
        assert_eq!(v.signal(&world, state, w, Direction::East), 15);
        assert_eq!(v.signal(&world, state, w, Direction::North), 0);
        assert_eq!(v.signal(&world, state, w, Direction::South), 0);
        assert_eq!(v.direct_signal(&world, state, w, Direction::West), 15);
        assert_eq!(v.direct_signal(&world, state, w, Direction::Up), 15);
        // Muted: nothing.
        world.context().redstone.wires_muted = true;
        assert_eq!(v.signal(&world, state, w, Direction::Up), 0);
        assert_eq!(v.direct_signal(&world, state, w, Direction::West), 0);
        world.context().redstone.wires_muted = false;

        // Connections are recomputed from the world: an isolated wire stored as a line is a
        // cross and signals north; a dot only signals down.
        let lone = p(5, 0, -2);
        world.put(lone, line_x(15));
        assert_eq!(v.signal(&world, line_x(15), lone, Direction::North), 15);
        let spot = p(5, 0, 2);
        world.put(spot, dot(15));
        assert_eq!(v.signal(&world, dot(15), spot, Direction::West), 0);
        assert_eq!(v.signal(&world, dot(15), spot, Direction::Up), 15);
        assert_eq!(v.signal(&world, dot(0), spot, Direction::Up), 0);

        // The wire strongly powers the stone it points into, but a wire beyond the stone does
        // not take power through it: wires are muted while a wire reads its block signal.
        let (stone, beyond) = (p(2, 0, 0), p(3, 0, 0));
        world.put(stone, s("stone"));
        world.put(beyond, cross(0));
        assert_eq!(get_signal(&world, stone, Direction::East), 15);
        assert!(has_neighbor_signal(&world, beyond));
        assert_eq!(target_strength(&mut world, beyond), 0);
        updater::neighbor_changed(&mut world, beyond, block_id(s("stone")));
        assert_eq!(world.state(beyond), cross(0));
        assert!(!world.context_ref().redstone.wires_muted);

        // What the wire connects to: wires from anywhere, other sources from a side only.
        let source = s("redstone_block");
        assert!(v.wire_connects(dot(0), None));
        assert!(v.wire_connects(source, Some(Direction::East)));
        assert!(!v.wire_connects(source, None));
        assert!(!v.wire_connects(s("stone"), Some(Direction::East)));
    }
}
