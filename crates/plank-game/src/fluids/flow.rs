//! `FlowingFluid` (M9 design D18, FL §1.5–1.11): the flow engine of water and lava.
//!
//! A fluid tick ([`tick`]) of a **non-source** cell first recomputes the cell from its
//! neighbours ([`new_liquid`]: two side sources over a solid block or a source of the same fluid
//! make a source when the game rule allows it; the same fluid above makes it fall; otherwise the
//! best side amount minus the drop-off); an emptied cell becomes air, a changed one is written
//! (flags 3) and re-ticked. Then the cell spreads (`spread`): **down first**; sideways only
//! when it is a source, or nothing could go down and the cell below is not a "hole", or (after
//! going down) it has at least three side sources.
//!
//! Sideways ([`spread_targets`]), each side is scored by the distance to the nearest hole within
//! the slope search depth (a depth-first search that never turns straight back; water 4, lava
//! 2); every side with the minimum score receives fluid, but a side whose fluid cannot be
//! replaced still claims the minimum. Sides are evaluated N, E, S, W and written N, S, W, E
//! (vanilla's result is an `EnumMap`).
//!
//! Writes go through [`spread_to`]: containers take the fluid (`placeLiquid`); in 26.3 other
//! blocks only run `beforeDestroyingBlock` first (water drops their loot without the 2001
//! event, lava fizzes, level event 1501, and drops nothing), while in 26.4 they are destroyed
//! with `Level.destroyBlock` (2001, drops, the fluid-legacy write and `BLOCK_DESTROY`) before
//! the fluid write for both fluids; lava flowing down into water makes stone.
//!
//! Like Paper, the side, slope and spread reads skip cells in unloaded chunks
//! ([`BlockWorld::state_if_loaded`]) instead of reading them as air.
//!
//! The constants are vanilla's (`WaterFluid`, `LavaFluid`, FL §1.2): water ticks every 5 game
//! ticks with a drop-off of 1 and a slope search of 4; lava 30, 2 and 2, or 10, 1 and 4 where
//! the dimension has `gameplay/fast_lava` (D22, [`super::lava::params`]).
//!
//! M10 (design D11) adds the flow vector entities are pushed along ([`flow_vector`],
//! vanilla's `FlowingFluid.getFlow`).

use plank_types::{BlockPos, Vec3};

use super::state::{FluidState, fluid_state, is_lava_type, is_water_type};
use super::{FLOWING_LAVA, FLOWING_WATER, LAVA, WATER, hold, lava, wall};
use crate::blocks;
use crate::world::events::WorldEvent;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::ticks::{self, TickPriority};
use crate::world::{BlockWorld, Direction, destroy_block, relative};

/// `Direction.Plane.HORIZONTAL`, the order sides are read and evaluated in: N, E, S, W.
pub const HORIZONTAL: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// The order an `EnumMap<Direction, _>` iterates the sides, which is the order spreading
/// writes them: N, S, W, E.
pub const WRITE_ORDER: [Direction; 4] = [
    Direction::North,
    Direction::South,
    Direction::West,
    Direction::East,
];

/// `WaterFluid.getTickDelay`.
pub const WATER_TICK_DELAY: i32 = 5;
/// `WaterFluid.getDropOff`.
pub const WATER_DROP_OFF: i32 = 1;
/// `WaterFluid.getSlopeFindDistance`.
pub const WATER_SLOPE_DISTANCE: i32 = 4;

/// The distance `getSpread` and the slope search start from ("no hole found").
const NO_HOLE: i32 = 1000;

/// Which `FlowingFluid` runs: water or lava (source and flowing share the behaviour).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// `WaterFluid`.
    Water,
    /// `LavaFluid`.
    Lava,
}

impl Kind {
    /// The kind of the `minecraft:fluid` id `fluid` (`None` for no fluid).
    pub fn of(fluid: u32) -> Option<Kind> {
        if is_water_type(fluid) {
            Some(Kind::Water)
        } else if is_lava_type(fluid) {
            Some(Kind::Lava)
        } else {
            None
        }
    }

    /// `getSource()`.
    pub const fn source(self) -> u32 {
        match self {
            Kind::Water => WATER,
            Kind::Lava => LAVA,
        }
    }

    /// `getFlowing()`.
    pub const fn flowing(self) -> u32 {
        match self {
            Kind::Water => FLOWING_WATER,
            Kind::Lava => FLOWING_LAVA,
        }
    }

    /// `isSourceBlockOfThisType(fluid)`: a source of this fluid.
    fn is_source_of(self, fluid: FluidState) -> bool {
        fluid.is_same(self.source()) && fluid.is_source()
    }
}

/// The per-world constants of a fluid (FL §1.2, D22).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Params {
    /// `getTickDelay`.
    pub tick_delay: i32,
    /// `getDropOff`.
    pub drop_off: i32,
    /// `getSlopeFindDistance`.
    pub slope_distance: i32,
}

/// The constants of `kind` in this world.
pub fn params(world: &dyn BlockWorld, kind: Kind) -> Params {
    match kind {
        Kind::Water => Params {
            tick_delay: WATER_TICK_DELAY,
            drop_off: WATER_DROP_OFF,
            slope_distance: WATER_SLOPE_DISTANCE,
        },
        Kind::Lava => lava::params(world.context_ref().environment),
    }
}

/// `Fluid.getTickDelay` of `fluid` in this world: water 5, lava 30 (10 with `fast_lava`), 0
/// for no fluid.
pub fn tick_delay(world: &dyn BlockWorld, fluid: u32) -> i32 {
    Kind::of(fluid).map_or(0, |kind| params(world, kind).tick_delay)
}

/// `canConvertToSource`: the `water_source_conversion` or `lava_source_conversion` game rule.
fn can_convert_to_source(world: &dyn BlockWorld, kind: Kind) -> bool {
    let rules = world.context_ref().rules;
    match kind {
        Kind::Water => rules.water_source_conversion,
        Kind::Lava => rules.lava_source_conversion,
    }
}

/// `FlowingFluid.tick` of `fluid` at `pos` (in block state `state`): see the module
/// documentation. The runner calls it only when the fluid at `pos` is exactly `fluid`.
pub fn tick(world: &mut dyn BlockWorld, pos: BlockPos, state: u16, fluid: u32) {
    let Some(kind) = Kind::of(fluid) else {
        return;
    };
    let mut fluid = fluid_state(state);
    let mut state = state;
    if !fluid.is_source() {
        let current = world.state(pos);
        let new = new_liquid(world.as_dyn(), kind, pos, current);
        let delay = spread_delay(world, kind, pos, fluid, new);
        if new.is_empty() {
            fluid = new;
            state = 0;
            world.set_block_default(pos, state, UpdateFlags::ALL);
        } else if new != fluid {
            fluid = new;
            state = new.legacy_block();
            // The write's `onPlace` schedules first; for lava it wins over the ×4 delay below,
            // which the per-position dedupe then drops (SP1).
            world.set_block_default(pos, state, UpdateFlags::ALL);
            ticks::schedule_fluid_tick(world, pos, state, delay, TickPriority::Normal);
        }
    }
    spread(world, kind, pos, state, fluid);
}

/// `getSpreadDelay(level, pos, old, new)`: the tick delay; lava's dead ×4 draws from the level
/// random ([`lava::spread_delay`]).
fn spread_delay(
    world: &mut dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    old: FluidState,
    new: FluidState,
) -> i32 {
    let delay = params(world.as_dyn(), kind).tick_delay;
    match kind {
        Kind::Water => delay,
        Kind::Lava => lava::spread_delay(world, pos, old, new, delay),
    }
}

/// `getNewLiquid(level, pos, state)`: what the cell at `pos` (in `state`) holds of `kind`
/// given its neighbours (FL §1.6).
pub fn new_liquid(world: &dyn BlockWorld, kind: Kind, pos: BlockPos, state: u16) -> FluidState {
    let feed = side_feed(world, kind, pos, state);
    // Two sources beside it can make a source; this wins over falling water from above.
    if feed.sources >= 2 && can_convert_to_source(world, kind) {
        let under = world.state(relative(pos, Direction::Down));
        if blocks::families::state::is_solid(under) || kind.is_source_of(fluid_state(under)) {
            return FluidState::source(kind.source());
        }
    }
    let over_state = world.state(relative(pos, Direction::Up));
    let over = fluid_state(over_state);
    if !over.is_empty()
        && over.is_same(kind.source())
        && wall::can_pass_through_wall(Direction::Up, world, pos, state, over_state)
    {
        return FluidState::flowing(kind.flowing(), 8, true);
    }
    let weakened = i32::from(feed.strongest) - params(world, kind).drop_off;
    u8::try_from(weakened)
        .ok()
        .filter(|&amount| amount > 0)
        .map_or(FluidState::NONE, |amount| {
            FluidState::flowing(kind.flowing(), amount, false)
        })
}

/// What the four sides of a cell push into it.
#[derive(Default)]
struct SideFeed {
    /// The largest amount among the sides that reach the cell.
    strongest: u8,
    /// How many of those sides are sources.
    sources: u32,
}

/// The sides holding the fluid of `kind` with an open wall towards `pos`; unloaded ones are
/// skipped.
fn side_feed(world: &dyn BlockWorld, kind: Kind, pos: BlockPos, state: u16) -> SideFeed {
    let mut feed = SideFeed::default();
    for side in HORIZONTAL {
        let Some(beside_state) = world.state_if_loaded(relative(pos, side)) else {
            continue;
        };
        let held = fluid_state(beside_state);
        if !held.is_same(kind.source())
            || !wall::can_pass_through_wall(side, world, pos, state, beside_state)
        {
            continue;
        }
        if held.is_source() {
            feed.sources += 1;
        }
        feed.strongest = feed.strongest.max(held.amount);
    }
    feed
}

/// `spread(level, pos, state, fluid)`: down first, then sideways when the rules allow it.
fn spread(world: &mut dyn BlockWorld, kind: Kind, pos: BlockPos, state: u16, fluid: FluidState) {
    if fluid.is_empty() {
        return;
    }
    let under = relative(pos, Direction::Down);
    let under_state = world.state(under);
    if let Some(poured) = downward_flow(world.as_dyn(), kind, pos, state, under, under_state) {
        spread_to(world, kind, under, under_state, Direction::Down, poured);
        // Counted after the write below, which the count may see.
        if source_neighbour_count(world.as_dyn(), kind, pos) < 3 {
            return;
        }
    } else if !fluid.is_source() && is_hole(world.as_dyn(), kind, pos, state, under, under_state) {
        return;
    }
    spread_to_sides(world, kind, pos, fluid, state);
}

/// What the cell `under` (in `under_state`) receives from the fluid above it at `pos`, `None`
/// when nothing can go down.
fn downward_flow(
    world: &dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    state: u16,
    under: BlockPos,
    under_state: u16,
) -> Option<FluidState> {
    let held = fluid_state(under_state);
    if !can_maybe_pass_through(
        world,
        kind,
        pos,
        state,
        Direction::Down,
        under,
        under_state,
        held,
    ) {
        return None;
    }
    // The new fluid is worked out first: both tests below ask about it, in this order.
    let poured = new_liquid(world, kind, under, under_state);
    let accepted = held.can_be_replaced_with(world, under, poured.fluid, Direction::Down)
        && hold::can_hold_fluid(world, under, under_state, poured);
    if accepted { Some(poured) } else { None }
}

/// `spreadToSides(level, pos, fluid, state)`: the targets of [`spread_targets`], written in
/// [`WRITE_ORDER`], each with its precomputed fluid over its current state. Unloaded targets
/// are skipped.
fn spread_to_sides(
    world: &mut dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    fluid: FluidState,
    state: u16,
) {
    let mut amount = i32::from(fluid.amount) - params(world.as_dyn(), kind).drop_off;
    if fluid.falling {
        amount = 7;
    }
    if amount <= 0 {
        return;
    }
    let targets = spread_targets(world.as_dyn(), kind, pos, state);
    for (direction, target) in WRITE_ORDER.into_iter().zip(targets) {
        let Some(new) = target else {
            continue;
        };
        let target = relative(pos, direction);
        let Some(target_state) = world.state_if_loaded(target) else {
            continue;
        };
        spread_to(world, kind, target, target_state, direction, new);
    }
}

/// `getSpread(level, pos, state)`: the sides that receive fluid from `pos` (in `state`) and
/// what each receives, in [`WRITE_ORDER`] slots (FL §1.9).
pub fn spread_targets(
    world: &dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    state: u16,
) -> [Option<FluidState>; 4] {
    let mut lowest = NO_HOLE;
    let mut result = [None; 4];
    let mut context: Option<SpreadContext> = None;
    for direction in HORIZONTAL {
        let target = relative(pos, direction);
        let Some(target_state) = world.state_if_loaded(target) else {
            continue;
        };
        let target_fluid = fluid_state(target_state);
        if !can_maybe_pass_through(
            world,
            kind,
            pos,
            state,
            direction,
            target,
            target_state,
            target_fluid,
        ) {
            continue;
        }
        let new = new_liquid(world, kind, target, target_state);
        if !hold::can_hold_fluid(world, target, target_state, new) {
            continue;
        }
        let context = context.get_or_insert_with(|| SpreadContext::new(pos));
        let distance = if context.is_hole(world, kind, target) {
            0
        } else {
            slope_distance(
                world,
                kind,
                target,
                1,
                direction.opposite(),
                target_state,
                context,
            )
        };
        if distance < lowest {
            result = [None; 4];
        }
        if distance <= lowest {
            if target_fluid.can_be_replaced_with(world, target, new.fluid, direction) {
                result[write_slot(direction)] = Some(new);
            }
            lowest = distance;
        }
    }
    result
}

/// The slot of a side in [`WRITE_ORDER`].
fn write_slot(direction: Direction) -> usize {
    match direction {
        Direction::North => 0,
        Direction::South => 1,
        Direction::West => 2,
        _ => 3,
    }
}

/// `getSlopeDistance(level, pos, pass, from, state, context)`: the length of the shortest walk
/// from `pos` (in `state`) to a hole that never turns straight back and stays within the
/// slope search depth, or 1000 when there is none.
fn slope_distance(
    world: &dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    steps: i32,
    back: Direction,
    state: u16,
    context: &mut SpreadContext,
) -> i32 {
    let mut shortest = NO_HOLE;
    for ahead in HORIZONTAL.into_iter().filter(|&side| side != back) {
        let Some((next, next_state)) = context.open_neighbour(world, kind, pos, state, ahead)
        else {
            continue;
        };
        // The first hole in side order ends the search at this depth.
        if context.is_hole(world, kind, next) {
            return steps;
        }
        if steps < params(world, kind).slope_distance {
            shortest = shortest.min(slope_distance(
                world,
                kind,
                next,
                steps + 1,
                ahead.opposite(),
                next_state,
                context,
            ));
        }
    }
    shortest
}

/// `canMaybePassThrough`: the target is not a source of this fluid, may hold fluid, and the
/// wall between is open.
#[allow(clippy::too_many_arguments, reason = "vanilla's signature")]
fn can_maybe_pass_through(
    world: &dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    state: u16,
    direction: Direction,
    target: BlockPos,
    target_state: u16,
    target_fluid: FluidState,
) -> bool {
    !kind.is_source_of(target_fluid)
        && hold::can_hold_any_fluid(world, target, target_state)
        && wall::can_pass_through_wall(direction, world, pos, state, target_state)
}

/// `canPassThrough`: [`can_maybe_pass_through`] and the target holds this flowing fluid.
#[allow(clippy::too_many_arguments, reason = "vanilla's signature")]
fn can_pass_through(
    world: &dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    state: u16,
    direction: Direction,
    target: BlockPos,
    target_state: u16,
    target_fluid: FluidState,
) -> bool {
    can_maybe_pass_through(
        world,
        kind,
        pos,
        state,
        direction,
        target,
        target_state,
        target_fluid,
    ) && hold::can_hold_fluid(
        world,
        target,
        target_state,
        FluidState::flowing(kind.flowing(), 7, false),
    )
}

/// `isWaterHole(level, top, topState, bottom, bottomState)`: fluid at `top` could fall into
/// `bottom`: the wall between is open and the bottom holds this fluid or could hold it.
fn is_hole(
    world: &dyn BlockWorld,
    kind: Kind,
    top: BlockPos,
    top_state: u16,
    bottom: BlockPos,
    bottom_state: u16,
) -> bool {
    if !wall::can_pass_through_wall(Direction::Down, world, top, top_state, bottom_state) {
        return false;
    }
    fluid_state(bottom_state).is_same(kind.source())
        || hold::can_hold(
            world,
            bottom,
            bottom_state,
            FluidState::flowing(kind.flowing(), 7, false),
        )
}

/// `sourceNeighborCount`: side neighbours holding a source of this fluid (no wall test).
fn source_neighbour_count(world: &dyn BlockWorld, kind: Kind, pos: BlockPos) -> usize {
    HORIZONTAL
        .into_iter()
        .filter(|direction| kind.is_source_of(fluid_state(world.state(relative(pos, *direction)))))
        .count()
}

/// `spreadTo(level, pos, state, direction, fluid)`: writes `fluid` into `pos` (in `state`),
/// reached travelling in `direction` (FL §1.11).
pub fn spread_to(
    world: &mut dyn BlockWorld,
    kind: Kind,
    pos: BlockPos,
    state: u16,
    direction: Direction,
    fluid: FluidState,
) {
    if kind == Kind::Lava
        && direction == Direction::Down
        && lava::flow_down_into_water(world, pos, state)
    {
        return;
    }
    if hold::is_container(state) {
        hold::place_liquid(world, pos, state, fluid);
        return;
    }
    if !plank_data::blocks::is_air(state) {
        if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4) {
            // 26.4 `spreadTo`: lava still fizzes first, then both fluids destroy the block
            // (`Level.destroyBlock` with drops: 2001, the loot, the fluid-legacy write with
            // neighbour updates, `BLOCK_DESTROY`) before the fluid write below.
            if kind == Kind::Lava {
                lava::fizz(world, pos);
            }
            destroy_block(world, pos, true, None, UPDATE_LIMIT);
        } else {
            before_destroying_block(world, kind, pos, state);
        }
    }
    world.set_block_default(pos, fluid.legacy_block(), UpdateFlags::ALL);
}

/// `beforeDestroyingBlock` (26.3 only): water drops the block's loot (`Block.dropResources`,
/// with its block entity; no 2001 event); lava fizzes (level event 1501) and drops nothing.
fn before_destroying_block(world: &mut dyn BlockWorld, kind: Kind, pos: BlockPos, state: u16) {
    match kind {
        Kind::Water => {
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
        }
        Kind::Lava => lava::fizz(world, pos),
    }
}

/// The search radius of [`SpreadContext`]'s caches: the slope search reaches at most
/// 4 + 1 cells from its origin.
const CONTEXT_RADIUS: i32 = 5;
/// The side of the cached square, `2 × CONTEXT_RADIUS + 1`.
const CONTEXT_SIDE: i32 = 2 * CONTEXT_RADIUS + 1;
/// The cells of the cached square, `CONTEXT_SIDE²`.
const CONTEXT_CELLS: usize = 121;

/// `FlowingFluid.SpreadContext`: the block states and hole answers one `getSpread` reads,
/// cached by (x, z) offset from its origin (the search stays on one layer; nothing is written
/// while it runs, so the caches are not observable).
struct SpreadContext {
    origin: BlockPos,
    states: [Cached; CONTEXT_CELLS],
    holes: [Option<bool>; CONTEXT_CELLS],
}

/// One cell of [`SpreadContext`]'s state cache.
#[derive(Debug, Clone, Copy)]
enum Cached {
    /// Not read yet.
    Unread,
    /// In an unloaded chunk (skipped, like Paper).
    Unloaded,
    /// The state.
    State(u16),
}

impl SpreadContext {
    fn new(origin: BlockPos) -> Self {
        Self {
            origin,
            states: [Cached::Unread; CONTEXT_CELLS],
            holes: [None; CONTEXT_CELLS],
        }
    }

    /// The cache slot of `pos`, `None` beyond the radius (read uncached).
    fn key(&self, pos: BlockPos) -> Option<usize> {
        let dx = pos.x - self.origin.x + CONTEXT_RADIUS;
        let dz = pos.z - self.origin.z + CONTEXT_RADIUS;
        if !(0..CONTEXT_SIDE).contains(&dx) || !(0..CONTEXT_SIDE).contains(&dz) {
            return None;
        }
        usize::try_from(dx * CONTEXT_SIDE + dz).ok()
    }

    /// The state at `pos`, `None` when its chunk is not loaded.
    fn state(&mut self, world: &dyn BlockWorld, pos: BlockPos) -> Option<u16> {
        let Some(key) = self.key(pos) else {
            return world.state_if_loaded(pos);
        };
        match self.states[key] {
            Cached::State(state) => Some(state),
            Cached::Unloaded => None,
            Cached::Unread => {
                let state = world.state_if_loaded(pos);
                self.states[key] = state.map_or(Cached::Unloaded, Cached::State);
                state
            }
        }
    }

    /// The cell `side` of `pos` (in `state`) that this fluid could flow on into, with its state.
    fn open_neighbour(
        &mut self,
        world: &dyn BlockWorld,
        kind: Kind,
        pos: BlockPos,
        state: u16,
        side: Direction,
    ) -> Option<(BlockPos, u16)> {
        let next = relative(pos, side);
        let next_state = self.state(world, next)?;
        let held = fluid_state(next_state);
        if can_pass_through(world, kind, pos, state, side, next, next_state, held) {
            Some((next, next_state))
        } else {
            None
        }
    }

    /// `isHole(pos)`: [`is_hole`] of the cell at `pos` over the cell below it.
    fn is_hole(&mut self, world: &dyn BlockWorld, kind: Kind, pos: BlockPos) -> bool {
        let key = self.key(pos);
        if let Some(hole) = key.and_then(|key| self.holes[key]) {
            return hole;
        }
        let Some(state) = self.state(world, pos) else {
            return false;
        };
        let below = relative(pos, Direction::Down);
        let hole = is_hole(world, kind, pos, state, below, world.state(below));
        if let Some(key) = key {
            self.holes[key] = Some(hole);
        }
        hole
    }
}

/// `FlowingFluid.getFlow`: the normalised direction the fluid at `pos` (in block `state`)
/// flows (M10 design D11), from its sides in [`HORIZONTAL`] order. A side holding no fluid or
/// the same fluid counts: with fluid, the difference of the own heights (`own − side`); empty
/// and not blocking motion, the fluid below it at `own − (below − 8/9)`. The sum (in floats per
/// side, then doubles) points from high to low. A falling fluid with a solid face beside it
/// (at its level or above) turns the normalised flow down by 6. The result is normalised
/// (zero under 1e-5).
pub fn flow_vector(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> Vec3 {
    let fluid = fluid_state(state);
    if fluid.is_empty() {
        return Vec3::ZERO;
    }
    let surface = fluid.own_height();
    let (mut x, mut z) = (0.0_f64, 0.0_f64);
    for side in HORIZONTAL {
        let pull = surface_drop(world, fluid.fluid, surface, relative(pos, side));
        if pull != 0.0 {
            let (step_x, step_z) = step(side);
            // Each product is taken in floats and summed in doubles, side by side.
            x += f64::from(step_x * pull);
            z += f64::from(step_z * pull);
        }
    }
    let mut flow = Vec3::new(x, 0.0, z);
    if fluid.falling && beside_solid_face(world, fluid.fluid, pos) {
        let level = normalize(flow);
        flow = Vec3::new(level.x, level.y - 6.0, level.z);
    }
    normalize(flow)
}

/// How far the surface of `fluid`, `surface` high, drops towards the side cell `beside`: zero
/// where that side does not pull.
fn surface_drop(world: &dyn BlockWorld, fluid: u32, surface: f32, beside: BlockPos) -> f32 {
    let counts = |other: FluidState| other.is_empty() || other.is_same(fluid);
    let beside_state = world.state(beside);
    let held = fluid_state(beside_state);
    if !counts(held) {
        return 0.0;
    }
    let level = held.own_height();
    if level > 0.0 {
        return surface - level;
    }
    if blocks_motion(beside_state) {
        return 0.0;
    }
    // Nothing there: the fluid one lower still pulls, measured over the ledge.
    let under = fluid_state(world.state(relative(beside, Direction::Down)));
    if counts(under) && under.own_height() > 0.0 {
        surface - (under.own_height() - 0.888_888_9)
    } else {
        0.0
    }
}

/// Whether any side of `pos`, at its level or one above, shows a solid face to `fluid`.
fn beside_solid_face(world: &dyn BlockWorld, fluid: u32, pos: BlockPos) -> bool {
    HORIZONTAL.into_iter().any(|side| {
        let beside = relative(pos, side);
        is_solid_face(world, fluid, beside, side)
            || is_solid_face(world, fluid, relative(beside, Direction::Up), side)
    })
}

/// `Direction.getStepX`, `getStepZ` of a lateral direction, as the floats they multiply.
fn step(direction: Direction) -> (f32, f32) {
    match direction {
        Direction::North => (0.0, -1.0),
        Direction::South => (0.0, 1.0),
        Direction::West => (-1.0, 0.0),
        Direction::East => (1.0, 0.0),
        Direction::Up | Direction::Down => (0.0, 0.0),
    }
}

/// `BlockState.blocksMotion`: legacy solid, except cobwebs and bamboo saplings.
fn blocks_motion(state: u16) -> bool {
    let name = blocks::families::state::name(state);
    name != "minecraft:cobweb"
        && name != "minecraft:bamboo_sapling"
        && blocks::families::state::is_solid(state)
}

/// `FlowingFluid.isSolidFace(level, pos, side)`: the same fluid never; otherwise a sturdy
/// `side` face, ice excepted.
fn is_solid_face(world: &dyn BlockWorld, fluid: u32, pos: BlockPos, side: Direction) -> bool {
    let state = world.state(pos);
    if fluid_state(state).is_same(fluid) {
        return false;
    }
    if side == Direction::Up {
        return true;
    }
    let ice = plank_data::physics::block_of_state(state)
        .is_some_and(|b| crate::blocks::classes::is_ice_block(b.class));
    !ice && blocks::families::state::sturdy(state, side)
}

/// `Vec3.normalize`: zero when shorter than 1e-5.
fn normalize(v: Vec3) -> Vec3 {
    let length = (v.x * v.x + v.y * v.y + v.z * v.z).sqrt();
    if length < f64::from(1.0e-5_f32) {
        Vec3::ZERO
    } else {
        Vec3::new(v.x / length, v.y / length, v.z / length)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use plank_data::blocks::{block, default_state};
    use plank_types::ChunkPos;

    use super::*;
    use crate::blocks::families::state::get_bool;
    use crate::loot::random::{LegacyRandom, RandomSource};
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::TickKind;

    const Y: i32 = 64;

    fn p(x: i32, z: i32) -> BlockPos {
        BlockPos::new(x, Y, z)
    }

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn with(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn water(level: u8) -> u16 {
        with("water", &[("level", &level.to_string())])
    }

    fn lava(level: u8) -> u16 {
        with("lava", &[("level", &level.to_string())])
    }

    /// Stone under every cell of the square of `radius` around (`cx`, `cz`) at `Y`.
    fn floor(world: &mut MemoryWorld, cx: i32, cz: i32, radius: i32) {
        for x in -radius..=radius {
            for z in -radius..=radius {
                world.put(BlockPos::new(cx + x, Y - 1, cz + z), s("stone"));
            }
        }
    }

    fn drain(world: &mut MemoryWorld) -> Vec<WorldEvent> {
        world.context().events.drain().collect()
    }

    #[test]
    fn new_liquid_conversion_falling_dropoff() {
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 3);
        let c = p(0, 0);
        let below = BlockPos::new(0, Y - 1, 0);
        let above = BlockPos::new(0, Y + 1, 0);
        let new = |world: &MemoryWorld, kind| new_liquid(world, kind, c, world.state(c));

        // Two side sources over a solid block: a source; the game rule off: the best side − 1.
        world.put(p(-1, 0), water(0));
        world.put(p(1, 0), water(0));
        assert_eq!(new(&world, Kind::Water), FluidState::source(WATER));
        world.context().rules.water_source_conversion = false;
        assert_eq!(
            new(&world, Kind::Water),
            FluidState::flowing(WATER, 7, false)
        );
        world.context().rules.water_source_conversion = true;

        // Over a block without a source: a source exactly where the probe's legacy `isSolid`
        // holds (stone yes, air and flowing water no).
        let solid = crate::blocks::families::state::is_solid;
        assert!(solid(s("stone")) && !solid(0) && !solid(water(3)));
        for floor in [
            0,
            water(3),
            s("stone"),
            s("glass"),
            s("white_carpet"),
            s("oak_leaves"),
            s("oak_sign"),
            s("stone_pressure_plate"),
            s("scaffolding"),
            with("lantern", &[("waterlogged", "false")]),
            with("oak_slab", &[("type", "bottom")]),
        ] {
            world.put(below, floor);
            let expected = if solid(floor) {
                FluidState::source(WATER)
            } else {
                FluidState::flowing(WATER, 7, false)
            };
            assert_eq!(new(&world, Kind::Water), expected, "over {floor}");
        }
        // Over a water source, solid or not (a waterlogged block counts): a source.
        let not_solid_wet = plank_data::blocks::BLOCKS
            .iter()
            .filter_map(|b| b.state_with(&[("waterlogged", "true")]))
            .find(|&wet| !solid(wet))
            .unwrap();
        for floor in [water(0), not_solid_wet] {
            world.put(below, floor);
            assert_eq!(
                new(&world, Kind::Water),
                FluidState::source(WATER),
                "over {floor}"
            );
        }
        world.put(below, s("stone"));

        // A closed wall hides a side source: a waterlogged stair turns its full back to `c`.
        world.put(
            p(-1, 0),
            with("oak_stairs", &[("facing", "east"), ("waterlogged", "true")]),
        );
        assert_eq!(
            new(&world, Kind::Water),
            FluidState::flowing(WATER, 7, false)
        );
        world.put(
            p(-1, 0),
            with("oak_stairs", &[("facing", "west"), ("waterlogged", "true")]),
        );
        assert_eq!(new(&world, Kind::Water), FluidState::source(WATER));

        // The same fluid above makes it fall, unless it becomes a source first.
        world.put(above, water(5));
        assert_eq!(new(&world, Kind::Water), FluidState::source(WATER));
        world.put(p(-1, 0), 0);
        assert_eq!(
            new(&world, Kind::Water),
            FluidState::flowing(WATER, 8, true)
        );
        // ... through an open wall only: a waterlogged bottom slab above closes it.
        world.put(
            above,
            with("oak_slab", &[("type", "bottom"), ("waterlogged", "true")]),
        );
        assert_eq!(
            new(&world, Kind::Water),
            FluidState::flowing(WATER, 7, false)
        );
        world.put(
            above,
            with("oak_slab", &[("type", "top"), ("waterlogged", "true")]),
        );
        assert_eq!(
            new(&world, Kind::Water),
            FluidState::flowing(WATER, 8, true)
        );
    }

    #[test]
    fn new_liquid_drop_off_and_lava() {
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 3);
        let c = p(0, 0);
        let new = |world: &MemoryWorld, kind| new_liquid(world, kind, c, world.state(c));

        // Drop-off: water 1, lava 2; nothing left at 0.
        world.put(p(1, 0), water(3));
        assert_eq!(
            new(&world, Kind::Water),
            FluidState::flowing(WATER, 4, false)
        );
        world.put(p(1, 0), water(7));
        assert_eq!(new(&world, Kind::Water), FluidState::NONE);
        world.put(p(1, 0), lava(3));
        assert_eq!(new(&world, Kind::Lava), FluidState::flowing(LAVA, 3, false));
        world.put(p(1, 0), lava(6));
        assert_eq!(new(&world, Kind::Lava), FluidState::NONE);
        // Lava does not see water, and lava's own rule is off by default.
        world.put(p(1, 0), lava(0));
        world.put(p(-1, 0), lava(0));
        world.put(p(0, 1), water(0));
        assert_eq!(new(&world, Kind::Lava), FluidState::flowing(LAVA, 6, false));
        world.context().rules.lava_source_conversion = true;
        assert_eq!(new(&world, Kind::Lava), FluidState::source(LAVA));
    }

    #[test]
    fn spread_ties_and_unreplaceable_claims_min() {
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 8);
        let c = p(0, 0);
        world.put(c, water(0));
        let targets = |world: &MemoryWorld| spread_targets(world, Kind::Water, c, water(0));
        let seven = Some(FluidState::flowing(WATER, 7, false));

        // No hole anywhere: every side.
        assert_eq!(targets(&world), [seven; 4]);
        // Two holes at the same distance, east and west: both sides, and only them.
        world.put(BlockPos::new(3, Y - 1, 0), 0);
        world.put(BlockPos::new(-3, Y - 1, 0), 0);
        assert_eq!(targets(&world), [None, None, seven, seven]);
        // A nearer hole north wins alone.
        world.put(BlockPos::new(0, Y - 1, -2), 0);
        assert_eq!(targets(&world), [seven, None, None, None]);
        world.put(BlockPos::new(0, Y - 1, -2), s("stone"));

        // A side whose fluid cannot be replaced (flowing water above a hole) claims the
        // minimum, so nothing spreads at all.
        world.put(BlockPos::new(1, Y - 1, 0), 0);
        world.put(p(1, 0), water(3));
        assert_eq!(targets(&world), [None; 4]);
        // Empty, the same side takes the fluid.
        world.put(p(1, 0), 0);
        assert_eq!(targets(&world), [None, None, None, seven]);
        // A side the fluid cannot enter is no candidate: a hole behind stone does not count.
        world.put(p(1, 0), s("stone"));
        assert_eq!(targets(&world), [None, None, seven, None]);
    }

    #[test]
    fn writes_n_s_w_e() {
        let mut world = MemoryWorld::new();
        floor(&mut world, 8, 8, 6);
        let c = BlockPos::new(8, Y, 8);
        world.put(c, water(0));
        tick(&mut world, c, water(0), WATER);
        let n = BlockPos::new(8, Y, 7);
        let s_ = BlockPos::new(8, Y, 9);
        let w = BlockPos::new(7, Y, 8);
        let e = BlockPos::new(9, Y, 8);
        assert_eq!(world.changed(), [n, s_, w, e]);
        for pos in [n, s_, w, e] {
            assert_eq!(world.state(pos), water(1));
        }
    }

    #[test]
    fn one_spread_schedules_n_p_s_w_e() {
        // FL §1.13: the first ring's writes schedule their own ticks (onPlace) and, through
        // the neighbour update of the first write, the source's: N, P, S, W, E.
        let mut world = MemoryWorld::new();
        floor(&mut world, 8, 8, 14);
        let c = BlockPos::new(8, Y, 8);
        world.set_block_default(c, water(0), UpdateFlags::ALL);
        world.step(5);
        let saved = world.ticks(c).unwrap().fluids.pack(world.game_time());
        let order: Vec<(BlockPos, u32, i32)> =
            saved.iter().map(|t| (t.pos, t.kind, t.delay)).collect();
        assert_eq!(
            order,
            [
                (BlockPos::new(8, Y, 7), FLOWING_WATER, 5),
                (c, WATER, 5),
                (BlockPos::new(8, Y, 9), FLOWING_WATER, 5),
                (BlockPos::new(7, Y, 8), FLOWING_WATER, 5),
                (BlockPos::new(9, Y, 8), FLOWING_WATER, 5),
            ]
        );
    }

    #[test]
    fn water_source_diamond_one_ring_per_5_ticks() {
        // FL §1.13 / F1: one ring every 5 ticks, ring d at level d, radius 7 at T+35.
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 14);
        world.set_block_default(p(0, 0), water(0), UpdateFlags::ALL);
        for ring in 0..=8 {
            if ring > 0 {
                world.step(4);
                if ring <= 7 {
                    assert_eq!(world.state(p(ring, 0)), 0, "ring {ring} too early");
                }
                world.step(1);
            }
            for x in -9..=9_i32 {
                for z in -9..=9_i32 {
                    let d = x.abs() + z.abs();
                    let expected = if d == 0 {
                        water(0)
                    } else if d <= ring.min(7) {
                        water(u8::try_from(d).unwrap())
                    } else {
                        0
                    };
                    assert_eq!(world.state(p(x, z)), expected, "ring {ring} at ({x}, {z})");
                }
            }
        }
    }

    #[test]
    fn lava_rings_every_30_ticks() {
        // F2 / SP1: rings at 30-tick intervals (never 120), levels 2, 4, 6, radius 3.
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 8);
        world.set_block_default(p(0, 0), lava(0), UpdateFlags::ALL);
        for ring in 0..=4 {
            if ring > 0 {
                world.step(29);
                if ring <= 3 {
                    assert_eq!(world.state(p(ring, 0)), 0, "ring {ring} too early");
                }
                world.step(1);
            }
            for x in -5..=5_i32 {
                for z in -5..=5_i32 {
                    let d = x.abs() + z.abs();
                    let expected = if d == 0 {
                        lava(0)
                    } else if d <= ring.min(3) {
                        lava(u8::try_from(2 * d).unwrap())
                    } else {
                        0
                    };
                    assert_eq!(world.state(p(x, z)), expected, "ring {ring} at ({x}, {z})");
                }
            }
        }
    }

    #[test]
    fn down_first_and_three_side_sources() {
        let mut world = MemoryWorld::new();
        let high = |x, z| BlockPos::new(x, Y + 6, z);
        let low = |x, z| BlockPos::new(x, Y + 5, z);
        // A source over air only falls.
        world.put(high(0, 0), water(0));
        tick(&mut world, high(0, 0), water(0), WATER);
        assert_eq!(world.state(low(0, 0)), water(8));
        assert_eq!(world.state(high(1, 0)), 0);
        // With three side sources it also spreads sideways (here only south is free, and it
        // is a hole).
        for (x, z) in [(10, -1), (11, 0), (9, 0)] {
            world.put(high(x, z), water(0));
        }
        world.put(high(10, 0), water(0));
        tick(&mut world, high(10, 0), water(0), WATER);
        assert_eq!(world.state(low(10, 0)), water(8));
        assert_eq!(world.state(high(10, 1)), water(1));

        // Flowing water above water neither falls nor spreads.
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 3);
        world.put(BlockPos::new(0, Y, 0), water(0));
        let c = BlockPos::new(0, Y + 1, 0);
        world.put(BlockPos::new(-1, Y + 1, 0), water(0));
        world.put(c, water(1));
        tick(&mut world, c, water(1), FLOWING_WATER);
        assert!(world.changed().is_empty());
        assert_eq!(world.state(BlockPos::new(1, Y + 1, 0)), 0);

        // A falling cell landing on a floor spreads like a source (7 sideways), but each
        // target gets what `getNewLiquid` computes: water 7, lava 6.
        for (fluid, block, expected) in [
            (FLOWING_WATER, water(8), water(1)),
            (FLOWING_LAVA, lava(8), lava(2)),
        ] {
            let mut world = MemoryWorld::new();
            floor(&mut world, 0, 0, 6);
            let source = if fluid == FLOWING_WATER {
                water(0)
            } else {
                lava(0)
            };
            world.put(BlockPos::new(0, Y + 1, 0), source);
            world.put(p(0, 0), block);
            tick(&mut world, p(0, 0), block, fluid);
            for (x, z) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
                assert_eq!(world.state(p(x, z)), expected, "{fluid} at ({x}, {z})");
            }
        }
    }

    #[test]
    fn waterlogging_only_by_sources() {
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 6);
        let slab = with("oak_slab", &[("type", "bottom"), ("waterlogged", "false")]);
        let c = p(0, 0);
        world.put(c, slab);
        // One source next to it: flowing water never enters a waterloggable block.
        world.put(p(-1, 0), water(0));
        tick(&mut world, p(-1, 0), water(0), WATER);
        assert_eq!(world.state(c), slab);
        // Two: the cell would be a source, so the slab is waterlogged and ticks as water.
        world.put(p(1, 0), water(0));
        tick(&mut world, p(-1, 0), water(0), WATER);
        assert!(get_bool(world.state(c), "waterlogged"));
        assert!(ticks::has_scheduled_tick(&world, TickKind::Fluid, c, WATER));
        // A double slab never takes water.
        let double = with("oak_slab", &[("type", "double"), ("waterlogged", "false")]);
        world.put(c, double);
        tick(&mut world, p(-1, 0), water(0), WATER);
        assert_eq!(world.state(c), double);

        // A waterlogged top slab drains down, a bottom slab does not.
        let mut world = MemoryWorld::new();
        let top = with("oak_slab", &[("type", "top"), ("waterlogged", "true")]);
        let bottom = with("oak_slab", &[("type", "bottom"), ("waterlogged", "true")]);
        world.put(p(0, 0), top);
        world.put(p(4, 0), bottom);
        tick(&mut world, p(0, 0), top, WATER);
        tick(&mut world, p(4, 0), bottom, WATER);
        assert_eq!(world.state(BlockPos::new(0, Y - 1, 0)), water(8));
        assert_eq!(world.state(BlockPos::new(4, Y - 1, 0)), 0);
    }

    #[test]
    fn unloaded_cells_skipped() {
        // A source at the east edge of chunk (0, 0) with chunk (1, 0) unloaded. Read as air,
        // the unloaded cells would be holes next to the source and take all the flow (and the
        // writes would fail); Paper skips them, so the three loaded sides get water.
        let mut world = MemoryWorld::new();
        for x in 4..=15 {
            for z in -8..=8 {
                world.put(BlockPos::new(x, Y - 1, z), s("stone"));
            }
        }
        let c = p(15, 0);
        world.put(c, water(0));
        world.unload(ChunkPos::new(1, 0));
        world.unload(ChunkPos::new(1, -1));
        tick(&mut world, c, water(0), WATER);
        for pos in [p(15, -1), p(15, 1), p(14, 0)] {
            assert_eq!(world.state(pos), water(1), "{pos}");
        }
        // The flowing cells at the edge recompute from loaded neighbours only.
        assert_eq!(
            new_liquid(&world, Kind::Water, p(15, 1), water(1)),
            FluidState::flowing(WATER, 7, false)
        );
    }

    #[test]
    fn water_drops_lava_fizzes() {
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 12);
        let torch = s("torch");

        // Water washes the torch away with its loot, without the break event.
        world.put(p(1, 0), torch);
        world.put(p(0, 0), water(0));
        tick(&mut world, p(0, 0), water(0), WATER);
        assert_eq!(world.state(p(1, 0)), water(1));
        let events = drain(&mut world);
        assert!(events.iter().any(|e| matches!(
            e,
            WorldEvent::DropResources { pos, state, breaker: None, .. }
                if *pos == p(1, 0) && *state == torch
        )));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, WorldEvent::LevelEvent { event: 2001, .. }))
        );

        // Lava burns it: level event 1501 there, no drops.
        world.put(p(8, 0), lava(0));
        world.put(p(9, 0), torch);
        tick(&mut world, p(8, 0), lava(0), LAVA);
        assert_eq!(world.state(p(9, 0)), lava(2));
        let events = drain(&mut world);
        assert!(events.iter().any(|e| matches!(
            e,
            WorldEvent::LevelEvent { event: 1501, pos, data: 0, .. } if *pos == p(9, 0)
        )));
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, WorldEvent::DropResources { .. }))
        );

        // Lava flowing down into a water block makes stone, with 1501 after the write.
        let target = BlockPos::new(-8, Y, 0);
        world.put(target, water(0));
        world.put(BlockPos::new(-8, Y + 1, 0), lava(0));
        tick(&mut world, BlockPos::new(-8, Y + 1, 0), lava(0), LAVA);
        assert_eq!(world.state(target), s("stone"));
        let events = drain(&mut world);
        assert!(events.iter().any(|e| matches!(
            e,
            WorldEvent::LevelEvent { event: 1501, pos, .. } if *pos == target
        )));
        // Into a waterlogged slab lava cannot go: nothing changes there.
        let slab = with("oak_slab", &[("type", "bottom"), ("waterlogged", "true")]);
        let target = BlockPos::new(-8, Y, 8);
        world.put(target, slab);
        world.put(BlockPos::new(-8, Y + 1, 8), lava(0));
        tick(&mut world, BlockPos::new(-8, Y + 1, 8), lava(0), LAVA);
        assert_eq!(world.state(target), slab);
    }

    /// 26.4's `FlowingFluid.spreadTo`: a washed-away block is destroyed with
    /// `Level.destroyBlock(pos, true)` before the fluid write for both fluids (2001, the
    /// drops, the air write with neighbour updates and `BLOCK_DESTROY`); 26.3 keeps the
    /// `beforeDestroyingBlock` hook only (water drops, lava fizzes, neither destroys).
    #[test]
    fn wash_away_destroys_only_in_26_4() {
        use plank_data::GameVersion;

        use crate::world::game_event::GameEvent;

        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            let modern = version == GameVersion::V26_4;
            plank_data::game_data::with_version(version, || {
                let torch = s("torch");
                // Water over a torch.
                let mut world = MemoryWorld::new();
                floor(&mut world, 0, 0, 12);
                let target = p(1, 0);
                world.listen(target, 16);
                world.put(target, torch);
                world.put(p(0, 0), water(0));
                tick(&mut world, p(0, 0), water(0), WATER);
                assert_eq!(world.state(target), water(1), "{version:?} water");
                let events = drain(&mut world);
                let dropped = events.iter().any(|e| {
                    matches!(
                        e,
                        WorldEvent::DropResources { pos, state, breaker: None, .. }
                            if *pos == target && *state == torch
                    )
                });
                let broke = events.iter().any(|e| {
                    matches!(
                        e,
                        WorldEvent::LevelEvent { event: 2001, pos, data, .. }
                            if *pos == target && *data == i32::from(torch)
                    )
                });
                assert!(dropped, "{version:?} water drops");
                assert_eq!(broke, modern, "{version:?} water 2001");
                let game_events = world.take_game_events();
                assert_eq!(
                    game_events
                        .iter()
                        .filter(|e| e.event == GameEvent::BLOCK_DESTROY)
                        .count(),
                    usize::from(modern),
                    "{version:?} water BLOCK_DESTROY"
                );
                if modern {
                    assert_eq!(
                        game_events[0].context.affected_state,
                        Some(torch),
                        "{version:?} water destroyed state"
                    );
                }
                assert_eq!(
                    world.changed().iter().filter(|&&c| c == target).count(),
                    if modern { 2 } else { 1 },
                    "{version:?} water writes at the target"
                );

                // Lava over a torch: the fizz stays in both versions; the destroy (with
                // drops) is 26.4 only.
                let mut world = MemoryWorld::new();
                floor(&mut world, 0, 0, 12);
                let target = p(9, 0);
                world.listen(target, 16);
                world.put(p(8, 0), lava(0));
                world.put(target, torch);
                tick(&mut world, p(8, 0), lava(0), LAVA);
                assert_eq!(world.state(target), lava(2), "{version:?} lava");
                let events = drain(&mut world);
                let fizzed = events.iter().any(|e| {
                    matches!(
                        e,
                        WorldEvent::LevelEvent { event: 1501, pos, data: 0, .. } if *pos == target
                    )
                });
                let dropped = events
                    .iter()
                    .any(|e| matches!(e, WorldEvent::DropResources { pos, .. } if *pos == target));
                let broke = events.iter().any(|e| {
                    matches!(
                        e,
                        WorldEvent::LevelEvent { event: 2001, pos, data, .. }
                            if *pos == target && *data == i32::from(torch)
                    )
                });
                assert!(fizzed, "{version:?} lava fizz");
                assert_eq!(dropped, modern, "{version:?} lava drops");
                assert_eq!(broke, modern, "{version:?} lava 2001");
                let game_events = world.take_game_events();
                assert_eq!(
                    game_events
                        .iter()
                        .filter(|e| e.event == GameEvent::BLOCK_DESTROY)
                        .count(),
                    usize::from(modern),
                    "{version:?} lava BLOCK_DESTROY"
                );
                assert_eq!(
                    world.changed().iter().filter(|&&c| c == target).count(),
                    if modern { 2 } else { 1 },
                    "{version:?} lava writes at the target"
                );
            });
        }
    }

    #[test]
    fn lava_x4_drawn_but_loses_to_onplace() {
        // SP1: a flowing lava cell rising from amount 4 to 6 draws `nextInt(4)` from the
        // level random; even when the draw asks for 120, the write's `onPlace` scheduled 30
        // first and the 120 is dropped.
        let seed = (0..1000)
            .find(|&seed| LegacyRandom::new(seed).next_int_bounded(4) != 0)
            .unwrap();
        let (source, cell) = (p(0, 0), p(1, 0));
        let setup = |mut world: MemoryWorld, water_east: bool| {
            floor(&mut world, 0, 0, 6);
            world.put(source, lava(0));
            world.put(cell, lava(4));
            if water_east {
                world.put(p(2, 0), water(0));
            }
            world.context().random = LegacyRandom::new(seed);
            ticks::schedule_tick(
                &mut world,
                TickKind::Fluid,
                cell,
                FLOWING_LAVA,
                30,
                TickPriority::Normal,
            );
            world.step(30);
            world
        };
        let mut drawn = LegacyRandom::new(seed);
        drawn.next_int_bounded(4);
        let saved_delay = |world: &MemoryWorld| {
            let saved = world.ticks(cell).unwrap().fluids.pack(world.game_time());
            let at_cell: Vec<_> = saved.iter().filter(|t| t.pos == cell).collect();
            assert_eq!(at_cell.len(), 1);
            assert_eq!(at_cell[0].kind, FLOWING_LAVA);
            at_cell[0].delay
        };

        let world = setup(MemoryWorld::new(), false);
        assert_eq!(world.state(cell), lava(2));
        assert_eq!(world.context_ref().random, drawn, "one draw");
        assert_eq!(saved_delay(&world), 30);

        // When `onPlace` schedules nothing because it converted the lava (water east of the
        // cell: cobblestone), the drawn delay stays: the stale tick of D23.
        let world = setup(MemoryWorld::new(), true);
        assert_eq!(world.state(cell), s("cobblestone"));
        assert_eq!(world.context_ref().random, drawn);
        assert_eq!(saved_delay(&world), 120);

        // No rise, no draw: the same cell already at 6 re-ticks without touching the random.
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 6);
        world.put(source, lava(0));
        world.put(cell, lava(2));
        world.context().random = LegacyRandom::new(seed);
        tick(&mut world, cell, lava(2), FLOWING_LAVA);
        assert_eq!(world.context_ref().random, LegacyRandom::new(seed));
        // Falling cells never draw either.
        world.put(BlockPos::new(1, Y + 1, 0), lava(0));
        tick(&mut world, cell, lava(2), FLOWING_LAVA);
        assert_eq!(world.state(cell), lava(8));
        assert_eq!(world.context_ref().random, LegacyRandom::new(seed));
    }

    #[test]
    fn fast_lava_parameters() {
        // D22: `gameplay/fast_lava` (the nether): delay 10, drop-off 1, slope search 4.
        let mut world = MemoryWorld::new();
        assert_eq!(tick_delay(&world, LAVA), 30);
        assert_eq!(tick_delay(&world, FLOWING_LAVA), 30);
        assert_eq!(tick_delay(&world, WATER), 5);
        assert_eq!(tick_delay(&world, crate::fluids::EMPTY), 0);
        assert_eq!(
            params(&world, Kind::Lava),
            Params {
                tick_delay: 30,
                drop_off: 2,
                slope_distance: 2
            }
        );
        world.context().environment.fast_lava = true;
        assert_eq!(tick_delay(&world, FLOWING_LAVA), 10);
        assert_eq!(tick_delay(&world, WATER), 5);
        assert_eq!(
            params(&world, Kind::Lava),
            Params {
                tick_delay: 10,
                drop_off: 1,
                slope_distance: 4
            }
        );

        // A hole four blocks east: beyond normal lava's search (every side flows, amount 6),
        // within fast lava's (only east flows, amount 7, re-ticked after 10).
        for fast in [false, true] {
            let mut world = MemoryWorld::new();
            world.context().environment.fast_lava = fast;
            floor(&mut world, 0, 0, 8);
            world.put(BlockPos::new(4, Y - 1, 0), 0);
            world.put(p(0, 0), lava(0));
            tick(&mut world, p(0, 0), lava(0), LAVA);
            let sides = [p(0, -1), p(0, 1), p(-1, 0), p(1, 0)].map(|pos| world.state(pos));
            if fast {
                assert_eq!(sides, [0, 0, 0, lava(1)]);
                let saved = world.ticks(p(1, 0)).unwrap().fluids.pack(world.game_time());
                assert!(saved.iter().any(|t| t.pos == p(1, 0) && t.delay == 10));
            } else {
                assert_eq!(sides, [lava(2); 4]);
            }
        }
    }

    /// One cell of a random slope-search grid.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Cell {
        Stone,
        Floor,
        Hole,
        Source,
        Flowing,
        HoleOverFluid,
    }

    #[test]
    fn slope_dfs_equals_bfs() {
        // Property test (seeded): on random one-layer grids, the depth-first slope search
        // gives the breadth-first shortest distance to a hole within the search depth.
        const R: i32 = 7;
        for case in 0..600_i64 {
            let mut random = LegacyRandom::new(case);
            let kind = if case % 3 == 0 {
                Kind::Lava
            } else {
                Kind::Water
            };
            let mut world = MemoryWorld::new();
            world.context().environment.fast_lava = case % 6 == 3;
            let depth = params(&world, kind).slope_distance;
            let (source, flowing) = match kind {
                Kind::Water => (water(0), water(3)),
                Kind::Lava => (lava(0), lava(2)),
            };
            let mut grid = HashMap::new();
            for x in -R..=R {
                for z in -R..=R {
                    let cell = match random.next_int_bounded(100) {
                        0..20 => Cell::Stone,
                        20..62 => Cell::Floor,
                        62..72 => Cell::Hole,
                        72..78 => Cell::Source,
                        78..93 => Cell::Flowing,
                        _ => Cell::HoleOverFluid,
                    };
                    let cell = if (x, z) == (0, 0) { Cell::Source } else { cell };
                    let (top, bottom) = match cell {
                        Cell::Stone => (s("stone"), s("stone")),
                        Cell::Floor => (0, s("stone")),
                        Cell::Hole => (0, 0),
                        Cell::Source => (source, s("stone")),
                        Cell::Flowing => (flowing, s("stone")),
                        Cell::HoleOverFluid => (0, flowing),
                    };
                    world.put(p(x, z), top);
                    world.put(BlockPos::new(x, Y - 1, z), bottom);
                    grid.insert((x, z), cell);
                }
            }
            let cell = |x: i32, z: i32| grid.get(&(x, z)).copied().unwrap_or(Cell::Hole);
            for side in HORIZONTAL {
                let target = relative(p(0, 0), side);
                // `getSpread` searches only from sides it may enter that are no hole.
                if !matches!(cell(target.x, target.z), Cell::Floor | Cell::Flowing) {
                    continue;
                }
                let mut context = SpreadContext::new(p(0, 0));
                let dfs = slope_distance(
                    &world,
                    kind,
                    target,
                    1,
                    side.opposite(),
                    world.state(target),
                    &mut context,
                );
                let bfs = bfs_distance(&cell, (target.x, target.z), side.opposite(), depth);
                assert_eq!(dfs, bfs, "case {case}, side {side:?}");
            }
        }
    }

    /// The reference: breadth first from `start` (not stepping back towards `from` on the
    /// first step), through passable cells, to the nearest hole within `depth` steps.
    fn bfs_distance(
        cell: &dyn Fn(i32, i32) -> Cell,
        start: (i32, i32),
        from: Direction,
        depth: i32,
    ) -> i32 {
        let passable = |c| !matches!(c, Cell::Stone | Cell::Source);
        let hole = |c| matches!(c, Cell::Hole | Cell::HoleOverFluid);
        let mut visited = vec![start];
        let mut frontier = vec![start];
        for distance in 1..=depth {
            let mut next = Vec::new();
            for &(x, z) in &frontier {
                for direction in HORIZONTAL {
                    if (x, z) == start && direction == from {
                        continue;
                    }
                    let n = relative(BlockPos::new(x, Y, z), direction);
                    let c = cell(n.x, n.z);
                    if !passable(c) {
                        continue;
                    }
                    if hole(c) {
                        return distance;
                    }
                    if !visited.contains(&(n.x, n.z)) {
                        visited.push((n.x, n.z));
                        next.push((n.x, n.z));
                    }
                }
            }
            frontier = next;
        }
        NO_HOLE
    }

    #[test]
    fn flow_vector_slope() {
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 3);
        // A source with flowing water east of it (amount 7): the flowing cell flows east,
        // away from the source; the source flows towards it.
        world.put(p(0, 0), water(0));
        world.put(p(1, 0), water(1));
        let east = flow_vector(&world, p(1, 0), water(1));
        assert_eq!(east, Vec3::new(1.0, 0.0, 0.0));
        let source = flow_vector(&world, p(0, 0), water(0));
        assert_eq!(source, Vec3::new(1.0, 0.0, 0.0));
        // A lone source over stone does not flow; lava beside water does not count.
        let mut lone = MemoryWorld::new();
        floor(&mut lone, 0, 0, 3);
        lone.put(p(0, 0), water(0));
        lone.put(p(0, 1), lava(1));
        assert_eq!(flow_vector(&lone, p(0, 0), water(0)), Vec3::ZERO);
        // An empty side over lower fluid: own − (below − 8/9), here 8/9 − (8/9 − 8/9) to the
        // north, so the flow points north.
        let mut ledge = MemoryWorld::new();
        floor(&mut ledge, 0, 0, 3);
        ledge.put(p(0, 0), water(0));
        ledge.put(BlockPos::new(0, Y - 1, -1), water(0));
        let north = flow_vector(&ledge, p(0, 0), water(0));
        assert_eq!(north, Vec3::new(0.0, 0.0, -1.0));
        // A diagonal pair sums before normalising.
        world.put(p(0, 1), water(1));
        let both = flow_vector(&world, p(0, 0), water(0));
        let k = 1.0 / 2.0_f64.sqrt();
        assert!((both.x - k).abs() < 1e-12 && (both.z - k).abs() < 1e-12 && both.y == 0.0);
        // A falling fluid beside a sturdy face turns down: (0, −6, 0) normalised.
        let mut wall = MemoryWorld::new();
        let falling = water(8);
        wall.put(p(0, 0), falling);
        wall.put(p(1, 0), s("stone"));
        assert_eq!(
            flow_vector(&wall, p(0, 0), falling),
            Vec3::new(0.0, -1.0, 0.0)
        );
        // Beside ice it does not.
        wall.put(p(1, 0), s("ice"));
        assert_eq!(flow_vector(&wall, p(0, 0), falling), Vec3::ZERO);
    }

    /// Gates audit: 26.4's brittle ice is an ice block, so falling water beside it is not
    /// pulled down (`FlowingFluid.isSolidFace`); stone beside it pulls.
    #[test]
    fn gates_brittle_ice_does_not_pull_falling_water_down() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            for (name, pulls) in [("stone", true), ("ice", false), ("brittle_ice", false)] {
                let mut world = MemoryWorld::new();
                world.put(p(0, 0), water(8));
                world.put(p(1, 0), s(name));
                let flow = flow_vector(&world, p(0, 0), world.state(p(0, 0)));
                assert_eq!(flow.y < 0.0, pulls, "{name}: {flow:?}");
            }
        });
    }

    #[test]
    fn falling_with_two_side_sources_stays_narrow() {
        let mut world = MemoryWorld::new();
        for (x, z) in [(-1, 0), (1, 0), (0, 0)] {
            world.put(BlockPos::new(x, Y + 6, z), water(0));
        }
        let c = BlockPos::new(0, Y + 6, 0);
        tick(&mut world, c, water(0), WATER);
        assert_eq!(world.state(BlockPos::new(0, Y + 5, 0)), water(8));
        assert_eq!(world.state(BlockPos::new(0, Y + 6, 1)), 0);
        assert_eq!(world.state(BlockPos::new(0, Y + 6, -1)), 0);
    }

    #[test]
    fn flow_vector_solid_face_above_and_blocked_ledge() {
        // A solid face one level up is enough to pull a falling fluid down.
        let mut world = MemoryWorld::new();
        world.put(p(0, 0), water(8));
        world.put(BlockPos::new(1, Y + 1, 0), s("stone"));
        assert_eq!(
            flow_vector(&world, p(0, 0), water(8)),
            Vec3::new(0.0, -1.0, 0.0)
        );
        // A side that blocks motion does not look at the fluid under it.
        let mut world = MemoryWorld::new();
        floor(&mut world, 0, 0, 3);
        world.put(p(0, 0), water(0));
        world.put(p(0, -1), s("stone"));
        world.put(BlockPos::new(0, Y - 1, -1), water(0));
        assert_eq!(flow_vector(&world, p(0, 0), water(0)), Vec3::ZERO);
    }
}
