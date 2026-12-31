//! Pointed dripstone and sulfur spike growth and drips (design D33; package CA;
//! `SpeleothemBlock`, `PointedDripstoneBlock`, `SulfurSpikeBlock`). Placement, thickness,
//! survival and the unsupported tick are [`crate::blocks::families::dripstone`]'s.
//!
//! A *stalactite start* is a speleothem pointing down whose block above is not the same block
//! (the top of a hanging column); only starts drip or grow. Searches along a column
//! ([`find_block_vertical`]) look at most `max − 1` blocks away, testing the target before
//! the path, and stop outside the build height.
//!
//! **The random tick of pointed dripstone** draws two floats from the random-tick random
//! (sulfur spikes only the second):
//!
//! 1. *the drip* ([`maybe_transfer_fluid`]): at or below [`WATER_TRANSFER_CHANCE`], a start
//!    whose column hangs from a block (its *root*, the first other block within 10 above)
//!    with water or lava above (a source; mud counts as water unless water evaporates in the
//!    dimension) tries it, below [`WATER_TRANSFER_CHANCE`] for water and
//!    [`LAVA_TRANSFER_CHANCE`] for lava. The column needs an unmerged tip within 10 below the
//!    start. Mud becomes clay (`setBlockAndUpdate`) with level event 1504 at the tip.
//!    Otherwise the first cauldron within 10 below the tip that can take the fluid (an empty
//!    one, or a water cauldron for water: [`super::cauldron::can_receive_drip`]), reached
//!    through blocks a drip passes ([`can_drip_through`]), gets level event 1504 at the tip
//!    and a block tick of its block at 50 + the fall distance; that tick fills it
//!    ([`super::cauldron::tick`], which looks for the free-hanging tip above again).
//!    Entities are pushed up out of the clay ([`crate::entity::push_up`], M10 design D40);
//!    game events are M11.
//! 2. *growth*: below [`GROWTH_CHANCE`], a start that can grow (the block above is the block
//!    it grows on: dripstone blocks under pointed dripstone, with a water source two above
//!    the start, or sulfur under sulfur spikes) and whose tip is found within the growth
//!    length below (7 for dripstone, 2 for sulfur spikes: the longest column that still grows
//!    is that long) and hangs free (a tip, not waterlogged) above air or an unmerged tip of
//!    the same block pointing up, grows on a `nextBoolean`: true adds a tip below the tip (or
//!    merges with the opposite tip there), false grows a stalagmite below
//!    ([`grow_stalagmite_below`]). New pieces are tips of the growing block, waterlogged in a
//!    water source, written with `setBlockAndUpdate`; the neighbours' shape updates fix the
//!    thickness of the rest of the column.
//!
//! Paper writes the same states through its form and spread events (not modelled, D2).

use plank_data::physics::{self, OffsetType};
use plank_types::BlockPos;

use crate::blocks::cauldron;
use crate::blocks::families::state::{
    default_state, fluid_empty, get, get_bool, get_dir, in_static_tag, in_tag, is_air, is_water,
    is_water_source, name, same_block, sturdy, with, with_bool, with_dir,
};
use crate::world::events::WorldEvent;
use crate::world::flags::{UPDATE_LIMIT, UpdateFlags};
use crate::world::random::SimpleRandom;
use crate::world::ticks::schedule_block_tick;
use crate::world::{BlockWorld, Direction, destroy_block, relative};

/// The first float's limit for a water drip (`WATER_TRANSFER_PROBABILITY_PER_RANDOM_TICK`).
pub const WATER_TRANSFER_CHANCE: f32 = 0.175_781_25;
/// The first float's limit for a lava drip (`LAVA_TRANSFER_PROBABILITY_PER_RANDOM_TICK`).
pub const LAVA_TRANSFER_CHANCE: f32 = 0.058_593_75;
/// The second float's limit for growth (`GROWTH_PROBABILITY_PER_RANDOM_TICK`).
pub const GROWTH_CHANCE: f32 = 0.011_377_778;
/// The search length of drips: tip to root, tip to cauldron, cauldron to tip.
pub const DRIP_SEARCH_LENGTH: i32 = 11;
/// The growth search length of pointed dripstone (`MAX_GROWTH_LENGTH`).
pub const DRIPSTONE_GROWTH_LENGTH: i32 = 7;
/// The growth search length of sulfur spikes (`SulfurSpikeBlock.MAX_GROWING_LENGTH`).
pub const SULFUR_SPIKE_GROWTH_LENGTH: i32 = 2;
/// The growth search length of icicles (`IcicleBlock.MAX_GROWING_LENGTH`).
pub const ICICLE_GROWTH_LENGTH: i32 = 4;
/// The block light above which an icicle melts (`IcicleBlock.BREAKS_IF_ABOVE_LIGHT_LEVEL`).
pub const ICICLE_MAX_LIGHT: i32 = 4;
/// How far below a tip a stalagmite may start (`MAX_STALAGMITE_SEARCH_RANGE_WHEN_GROWING`).
pub const STALAGMITE_SEARCH_RANGE: i32 = 10;
/// The cauldron tick's delay before the fall distance is added.
pub const CAULDRON_DRIP_DELAY: i32 = 50;
/// Level event of a drip (`LevelEvent.DRIPSTONE_DRIP`).
pub const LEVEL_EVENT_DRIP: i32 = 1504;

/// The block tag of every speleothem.
const SPELEOTHEMS: &str = "minecraft:speleothems";
const POINTED_DRIPSTONE: &str = "minecraft:pointed_dripstone";
const SULFUR_SPIKE: &str = "minecraft:sulfur_spike";
const ICICLE: &str = "minecraft:icicle";
const PACKED_ICE: &str = "minecraft:packed_ice";
/// The blocks that melt an icicle one or two blocks above them (`#melts_icicle_above`).
const MELTS_ICICLE_ABOVE: &str = "minecraft:melts_icicle_above";
const MUD: &str = "minecraft:mud";
/// The tip direction property.
const TIP_DIRECTION: &str = "vertical_direction";
/// The thickness property and the two tip values.
const THICKNESS: &str = "thickness";
const TIP: &str = "tip";
const TIP_MERGE: &str = "tip_merge";
/// The column a drip falls through (`REQUIRED_SPACE_TO_DRIP_THROUGH_NON_SOLID_BLOCK`, four
/// pixels wide, full height).
const DRIP_COLUMN: [f64; 6] = [0.375, 0.0, 0.375, 0.625, 1.0, 0.625];
/// The classes whose collision shape moves with their random offset.
pub(crate) const OFFSET_COLLISION_CLASSES: [&str; 3] = [
    "BambooStalkBlock",
    "PointedDripstoneBlock",
    "SulfurSpikeBlock",
];

/// A fluid a stalactite can drip: a water or lava source (vanilla's `Fluids.WATER` and
/// `Fluids.LAVA` types; flowing fluids and the empty fluid drip nothing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DripFluid {
    /// Water (a source, a waterlogged block, or mud where water does not evaporate).
    Water,
    /// A lava source.
    Lava,
}

/// What lies above a stalactite's root (`PointedDripstoneBlock.FluidInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FluidAbove {
    /// The position above the root.
    pub pos: BlockPos,
    /// The fluid it holds, if it can drip.
    pub fluid: Option<DripFluid>,
    /// Its block state.
    pub source_state: u16,
}

/// The random tick of pointed dripstone and sulfur spikes (see the module documentation).
pub fn random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if name(state) == ICICLE {
        icicle_random_tick(world, state, pos, random);
        return;
    }
    if name(state) == POINTED_DRIPSTONE {
        maybe_transfer_fluid(world, state, pos, random.next_float());
    }
    if rolls_growth(world.as_dyn(), state, pos, random) {
        grow_if_possible(world, state, pos, random);
    }
}

/// The growth gate both speleothems share: the roll, always drawn, then whether `pos` starts
/// a stalactite.
fn rolls_growth(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) -> bool {
    random.next_float() < GROWTH_CHANCE && is_stalactite_start(world, state, pos)
}

/// `PointedDripstoneBlock.maybeTransferFluid` with the drawn float `value` (see the module
/// documentation).
pub fn maybe_transfer_fluid(world: &mut dyn BlockWorld, state: u16, pos: BlockPos, value: f32) {
    if value > WATER_TRANSFER_CHANCE || !is_stalactite_start(world.as_dyn(), state, pos) {
        return;
    }
    let Some(above) = fluid_above_stalactite(world.as_dyn(), pos, state) else {
        return;
    };
    let (fluid, chance) = match above.fluid {
        Some(DripFluid::Water) => (DripFluid::Water, WATER_TRANSFER_CHANCE),
        Some(DripFluid::Lava) => (DripFluid::Lava, LAVA_TRANSFER_CHANCE),
        None => return,
    };
    if value >= chance {
        return;
    }
    let Some(tip) = find_tip(world.as_dyn(), state, pos, DRIP_SEARCH_LENGTH, false) else {
        return;
    };
    if name(above.source_state) == MUD && fluid == DripFluid::Water {
        if let Some(clay) = plank_data::default_state!("minecraft:clay") {
            let clay = crate::entity::push_up::push_entities_up(
                world,
                above.source_state,
                clay,
                above.pos,
            );
            world.set_block_default(above.pos, clay, UpdateFlags::ALL);
            // `gameEvent(BLOCK_CHANGE, pos, Context.of(newState))`, then the drip event.
            crate::world::game_event::post_game_event(
                world,
                crate::world::game_event::GameEvent::BLOCK_CHANGE,
                crate::world::game_event::block_center(above.pos),
                &crate::world::game_event::GameEventContext::of_state(clay),
            );
        }
        level_event(world, LEVEL_EVENT_DRIP, tip);
    } else if let Some(cauldron_pos) = find_fillable_cauldron_below(world.as_dyn(), tip, fluid) {
        level_event(world, LEVEL_EVENT_DRIP, tip);
        let delay = CAULDRON_DRIP_DELAY + (tip.y - cauldron_pos.y);
        let cauldron_state = world.state(cauldron_pos);
        schedule_block_tick(world, cauldron_pos, cauldron_state, delay);
    }
}

/// `IcicleBlock.randomTick`: a non-start icicle that would melt falls (a free-hanging tip or
/// a non-tip) or is destroyed with drops (a stalagmite, or a tip resting on a block); every
/// other icicle runs the speleothem growth, which only grows downward.
fn icicle_random_tick(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    // The start of a column never melts away.
    if !is_icicle_start(world.as_dyn(), state, pos) && would_melt(world.as_dyn(), pos) {
        shed_melted_icicle(world, state, pos);
    } else if rolls_growth(world.as_dyn(), state, pos, random) {
        // `SpeleothemBlock.randomTick`.
        icicle_grow_if_possible(world, state, pos, random);
    }
}

/// A melting piece leaves its column: a stalagmite, or a tip with something right below it,
/// breaks in place; every other piece falls.
fn shed_melted_icicle(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if is_stalagmite(state)
        || (is_tip(state, true) && !is_air(world.state(relative(pos, Direction::Down))))
    {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    } else {
        crate::blocks::falling::spawn_falling_stalactite(world, state, pos);
    }
}

/// `IcicleBlock.canGrow`: packed ice above, not melting, and a stalactite.
fn icicle_can_grow(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    name(world.state(relative(pos, Direction::Up))) == PACKED_ICE
        && !would_melt(world, pos)
        && is_stalactite(state)
}

/// `IcicleBlock.wouldMelt`: where water evaporates, in block light above 4, or with a
/// `#melts_icicle_above` block one or two below.
fn would_melt(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    world.context_ref().environment.water_evaporates
        || crate::world::light::block_light(world, pos) > ICICLE_MAX_LIGHT
        || in_static_tag(
            world.state(relative(pos, Direction::Down)),
            MELTS_ICICLE_ABOVE,
        )
        || in_tag(
            world.state(relative(relative(pos, Direction::Down), Direction::Down)),
            MELTS_ICICLE_ABOVE,
        )
}

/// `growStalactiteOrStalagmiteIfPossible` for an icicle: the natural growth list has only
/// down, so the size draw (`nextInt(1)`, which still advances the random) is followed by one
/// downward growth and never a stalagmite.
fn icicle_grow_if_possible(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if !icicle_can_grow(world.as_dyn(), state, pos) {
        return;
    }
    let Some(tip) = find_tip(world.as_dyn(), state, pos, ICICLE_GROWTH_LENGTH, false) else {
        return;
    };
    let tip_state = world.state(tip);
    if !is_free_hanging_stalactite(tip_state)
        || !can_tip_grow(world.as_dyn(), state, tip_state, tip)
    {
        return;
    }
    let _ = random.next_int_bounded(1);
    // `shouldMergeTips` is false: an opposite tip in front is not merged, only air or water
    // takes the new tip.
    let target = relative(tip, Direction::Down);
    let existing = world.state(target);
    if is_air(existing) || name(existing) == "minecraft:water" {
        create_speleothem(world, state, target, Direction::Down, TIP);
    }
}

/// `isStalagmiteStartPos`: a stalagmite whose block below is not the same block.
fn is_stalagmite_start(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    is_stalagmite(state) && !same_block(world.state(relative(pos, Direction::Down)), state)
}

/// `isStartPos`: a stalactite start or a stalagmite start.
fn is_icicle_start(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    is_stalactite_start(world, state, pos) || is_stalagmite_start(world, state, pos)
}

/// `getFluidAboveStalactite`: for a stalactite `state` at `pos`, the block above its root
/// (the first block within 10 above that is not the same block; the path is the same block
/// pointing down) and the fluid there. `None` for a stalagmite or without a root in reach.
pub fn fluid_above_stalactite(
    world: &dyn BlockWorld,
    pos: BlockPos,
    state: u16,
) -> Option<FluidAbove> {
    if !is_stalactite(state) {
        return None;
    }
    let root = find_block_vertical(
        world,
        pos,
        Direction::Up,
        |_, s| same_block(s, state) && tip_of(s) == Some(Direction::Down),
        |s| !same_block(s, state),
        DRIP_SEARCH_LENGTH,
    )?;
    let above = relative(root, Direction::Up);
    let source_state = world.state(above);
    let fluid = if name(source_state) == MUD && !world.context_ref().environment.water_evaporates {
        Some(DripFluid::Water)
    } else {
        source_fluid(source_state)
    };
    Some(FluidAbove {
        pos: above,
        fluid,
        source_state,
    })
}

/// `getCauldronFillFluidType`: the fluid that drips from the stalactite at `pos`, if it can
/// fill a cauldron.
pub fn cauldron_fill_fluid(world: &dyn BlockWorld, pos: BlockPos) -> Option<DripFluid> {
    fluid_above_stalactite(world, pos, world.state(pos)).and_then(|above| above.fluid)
}

/// `findStalactiteTipAboveCauldron`: the first free-hanging stalactite tip within 10 above
/// `cauldron`, through blocks a drip passes.
pub fn find_stalactite_tip_above_cauldron(
    world: &dyn BlockWorld,
    cauldron: BlockPos,
) -> Option<BlockPos> {
    find_block_vertical(
        world,
        cauldron,
        Direction::Up,
        can_drip_through,
        is_free_hanging_stalactite,
        DRIP_SEARCH_LENGTH,
    )
}

/// `findFillableCauldronBelowStalactiteTip`: the first cauldron within 10 below `tip` that
/// can take `fluid`, through blocks a drip passes.
fn find_fillable_cauldron_below(
    world: &dyn BlockWorld,
    tip: BlockPos,
    fluid: DripFluid,
) -> Option<BlockPos> {
    find_block_vertical(
        world,
        tip,
        Direction::Down,
        can_drip_through,
        |s| cauldron::can_receive_drip(s, fluid),
        DRIP_SEARCH_LENGTH,
    )
}

/// `SpeleothemBlock.findBlockVertical`: steps 1 to `max_steps − 1` from `pos` towards
/// `direction`, returning the first position whose state passes `target`; stops at a state
/// outside the build height or failing `path`.
pub fn find_block_vertical(
    world: &dyn BlockWorld,
    pos: BlockPos,
    direction: Direction,
    path: impl Fn(BlockPos, u16) -> bool,
    target: impl Fn(u16) -> bool,
    max_steps: i32,
) -> Option<BlockPos> {
    let mut cursor = pos;
    for _ in 1..max_steps {
        cursor = relative(cursor, direction);
        let state = world.state(cursor);
        if target(state) {
            return Some(cursor);
        }
        let outside = cursor.y < world.min_y() || cursor.y >= world.min_y() + world.height();
        if outside || !path(cursor, state) {
            return None;
        }
    }
    None
}

/// `SpeleothemBlock.findTip`: `pos` when `state` is a tip itself, else the first tip along
/// its direction within `max − 1` blocks, through the same block pointing the same way. A
/// merged tip counts only with `include_merged`.
pub fn find_tip(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    max: i32,
    include_merged: bool,
) -> Option<BlockPos> {
    if is_tip(state, include_merged) {
        return Some(pos);
    }
    let direction = tip_of(state)?;
    find_block_vertical(
        world,
        pos,
        direction,
        |_, s| same_block(s, state) && tip_of(s) == Some(direction),
        |s| is_tip(s, include_merged),
        max,
    )
}

/// `canDripThrough`: air passes; a solid-render block, a block holding a fluid, or one whose
/// collision shape (moved by its random offset) enters the drip column stops a drip.
pub fn can_drip_through(pos: BlockPos, state: u16) -> bool {
    if is_air(state) {
        return true;
    }
    let solid_render = plank_data::light::properties(state)
        .is_some_and(|p| p.flags & plank_data::light::SOLID_RENDER != 0);
    if solid_render || !fluid_empty(state) {
        return false;
    }
    let (ox, oz) = collision_offset(state, pos);
    let shape = physics::state(state).map_or(&[][..], physics::StatePhysics::collision_shape);
    !shape.iter().any(|b| {
        b[0] + ox < DRIP_COLUMN[3]
            && DRIP_COLUMN[0] < b[3] + ox
            && b[1] < DRIP_COLUMN[4]
            && DRIP_COLUMN[1] < b[4]
            && b[2] + oz < DRIP_COLUMN[5]
            && DRIP_COLUMN[2] < b[5] + oz
    })
}

/// The horizontal random offset of a collision shape that follows it (bamboo stalks and
/// speleothems; `BlockState.getOffset` of the XZ kind), zero otherwise.
pub(crate) fn collision_offset(state: u16, pos: BlockPos) -> (f64, f64) {
    let Some(block) = physics::block_of_state(state) else {
        return (0.0, 0.0);
    };
    if block.offset == OffsetType::None || !OFFSET_COLLISION_CLASSES.contains(&block.class) {
        return (0.0, 0.0);
    }
    // `Mth.getSeed(x, 0, z)` (`x * 3129871` overflows as an `int`).
    let seed =
        i64::from(pos.x.wrapping_mul(3_129_871)) ^ i64::from(pos.z).wrapping_mul(116_129_781);
    let seed = seed
        .wrapping_mul(seed)
        .wrapping_mul(42_317_861)
        .wrapping_add(seed.wrapping_mul(11))
        >> 16;
    let max = f64::from(block.max_horizontal_offset);
    let axis = |shift: u32| {
        // `(float) (seed >> shift & 15) / 15.0F - 0.5`, times 0.5, clamped.
        #[allow(clippy::cast_precision_loss)]
        let bits = ((seed >> shift) & 15) as f32;
        ((f64::from(bits / 15.0) - 0.5) * 0.5).clamp(-max, max)
    };
    (axis(0), axis(8))
}

/// The tip direction of a speleothem.
fn tip_of(state: u16) -> Option<Direction> {
    get_dir(state, TIP_DIRECTION)
}

/// `isSpeleothemWithDirection`: any `#speleothems` block pointing `tip`.
fn points(state: u16, tip: Direction) -> bool {
    in_static_tag(state, SPELEOTHEMS) && tip_of(state) == Some(tip)
}

/// `isStalactite`: a speleothem pointing down.
pub fn is_stalactite(state: u16) -> bool {
    points(state, Direction::Down)
}

/// `isStalagmite`: a speleothem pointing up.
fn is_stalagmite(state: u16) -> bool {
    points(state, Direction::Up)
}

/// `isStalactiteStartPos`: a stalactite whose block above is not the same block.
pub fn is_stalactite_start(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    is_stalactite(state) && !same_block(world.state(relative(pos, Direction::Up)), state)
}

/// `isTip`: a speleothem of thickness `tip` (or `tip_merge` with `include_merged`), in either
/// direction.
fn is_tip(state: u16, include_merged: bool) -> bool {
    in_static_tag(state, SPELEOTHEMS)
        && match get(state, THICKNESS) {
            Some(TIP) => true,
            Some(TIP_MERGE) => include_merged,
            _ => false,
        }
}

/// `isFreeHangingStalactite`: a stalactite tip (not merged), not waterlogged.
pub fn is_free_hanging_stalactite(state: u16) -> bool {
    is_stalactite(state) && get(state, THICKNESS) == Some(TIP) && !get_bool(state, "waterlogged")
}

/// `isUnmergedTipWithDirection` for the growing block of `this`: a tip of that block pointing
/// `tip`.
fn is_unmerged_tip(this: u16, state: u16, tip: Direction) -> bool {
    is_tip(state, false) && tip_of(state) == Some(tip) && same_block(state, this)
}

/// The growth search length of the speleothem `state`.
fn growth_length(state: u16) -> i32 {
    if name(state) == SULFUR_SPIKE {
        SULFUR_SPIKE_GROWTH_LENGTH
    } else {
        DRIPSTONE_GROWTH_LENGTH
    }
}

/// `canGrow`: the block above is the one the speleothem grows on; pointed dripstone also
/// needs a water source two above.
fn can_grow(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let above = world.state(relative(pos, Direction::Up));
    if name(state) == SULFUR_SPIKE {
        name(above) == "minecraft:sulfur"
    } else {
        name(above) == "minecraft:dripstone_block"
            && is_water_source(world.state(BlockPos::new(pos.x, pos.y + 2, pos.z)))
    }
}

/// `growStalactiteOrStalagmiteIfPossible` from the start `state` at `pos`.
fn grow_if_possible(
    world: &mut dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    random: &mut SimpleRandom,
) {
    if !can_grow(world.as_dyn(), state, pos) {
        return;
    }
    let Some(tip) = find_tip(world.as_dyn(), state, pos, growth_length(state), false) else {
        return;
    };
    let tip_state = world.state(tip);
    if !is_free_hanging_stalactite(tip_state)
        || !can_tip_grow(world.as_dyn(), state, tip_state, tip)
    {
        return;
    }
    if random.next_boolean() {
        grow(world, state, tip, Direction::Down);
    } else {
        grow_stalagmite_below(world, state, tip);
    }
}

/// `canTipGrow`: in front of the tip is no fluid, and air or an unmerged tip of the growing
/// block pointing back.
fn can_tip_grow(world: &dyn BlockWorld, this: u16, tip_state: u16, tip: BlockPos) -> bool {
    let Some(direction) = tip_of(tip_state) else {
        return false;
    };
    let in_front = world.state(relative(tip, direction));
    if !fluid_empty(in_front) {
        return false;
    }
    is_air(in_front) || is_unmerged_tip(this, in_front, direction.opposite())
}

/// `grow`: the block past `from` towards `direction` merges with an unmerged tip pointing
/// back, or becomes a new tip when it is air or water.
fn grow(world: &mut dyn BlockWorld, this: u16, from: BlockPos, direction: Direction) {
    let target = relative(from, direction);
    let existing = world.state(target);
    if is_unmerged_tip(this, existing, direction.opposite()) {
        create_merged_tips(world, this, existing, target);
    } else if is_air(existing) || name(existing) == "minecraft:water" {
        create_speleothem(world, this, target, direction, TIP);
    }
}

/// `createSpeleothem`: a piece of the growing block pointing `direction` with `thickness`,
/// waterlogged in a water source, flags 3.
fn create_speleothem(
    world: &mut dyn BlockWorld,
    this: u16,
    pos: BlockPos,
    direction: Direction,
    thickness: &str,
) {
    let waterlogged = is_water_source(world.state(pos));
    let state = with_bool(
        with(
            with_dir(default_state(this), TIP_DIRECTION, direction),
            THICKNESS,
            thickness,
        ),
        "waterlogged",
        waterlogged,
    );
    world.set_block_default(pos, state, UpdateFlags::ALL);
}

/// `createMergedTips`: the stalactite half first, then the stalagmite half, both merged.
fn create_merged_tips(world: &mut dyn BlockWorld, this: u16, tip_state: u16, tip: BlockPos) {
    let (stalactite, stalagmite) = if tip_of(tip_state) == Some(Direction::Up) {
        (relative(tip, Direction::Up), tip)
    } else {
        (tip, relative(tip, Direction::Down))
    };
    create_speleothem(world, this, stalactite, Direction::Down, TIP_MERGE);
    create_speleothem(world, this, stalagmite, Direction::Up, TIP_MERGE);
}

/// `growStalagmiteBelow`: down from the stalactite tip at `above`, at most
/// [`STALAGMITE_SEARCH_RANGE`] blocks: a fluid ends the search; an unmerged stalagmite tip of
/// the growing block that can grow grows up; a place where a stalagmite would hold (and no
/// water below) gets a new tip; pointed dripstone stops at a block a drip cannot pass.
pub fn grow_stalagmite_below(world: &mut dyn BlockWorld, growing: u16, from_tip: BlockPos) {
    // Each step descends first, then tests in order: a fluid ends the search, an
    // unmerged tip grows up, a holding place with no water below grows up from below,
    // and only then may a block a drip cannot pass stop the search.
    let mut cursor = from_tip;
    let mut steps_left = STALAGMITE_SEARCH_RANGE;
    while steps_left > 0 {
        steps_left -= 1;
        cursor = relative(cursor, Direction::Down);
        let here = world.state(cursor);
        if !fluid_empty(here) {
            return;
        }
        if is_unmerged_tip(growing, here, Direction::Up)
            && can_tip_grow(world.as_dyn(), growing, here, cursor)
        {
            grow(world, growing, cursor, Direction::Up);
            return;
        }
        let under = relative(cursor, Direction::Down);
        if holds_stalagmite(world.as_dyn(), growing, cursor) && !is_water(world.state(under)) {
            grow(world, growing, under, Direction::Up);
            return;
        }
        if name(growing) == POINTED_DRIPSTONE && !can_drip_through(cursor, here) {
            return;
        }
    }
}

/// `isValidSpeleothemPlacement(pos, UP)` for the growing block: the block below is sturdy on
/// top, or is that block pointing up.
fn holds_stalagmite(world: &dyn BlockWorld, this: u16, pos: BlockPos) -> bool {
    let below = world.state(relative(pos, Direction::Down));
    sturdy(below, Direction::Up) || (points(below, Direction::Up) && same_block(below, this))
}

/// The fluid of `state` when it is a water or lava source.
fn source_fluid(state: u16) -> Option<DripFluid> {
    let physics = physics::state(state)?;
    if !physics.fluid_source {
        None
    } else if physics.fluid.is_water() {
        Some(DripFluid::Water)
    } else if physics.fluid.is_lava() {
        Some(DripFluid::Lava)
    } else {
        None
    }
}

/// `level.levelEvent(event, pos, 0)`: for every player within 64 blocks.
fn level_event(world: &mut dyn BlockWorld, event: i32, pos: BlockPos) {
    world.context().events.push(WorldEvent::LevelEvent {
        event,
        pos,
        data: 0,
        global: false,
        except: None,
    });
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::default_state;

    use super::*;
    use crate::blocks::families::state::with_int;
    use crate::world::block_id;
    use crate::world::memory::MemoryWorld;
    use crate::world::ticks::{TickKind, has_scheduled_tick};

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    /// Every block with a random offset and a collision shape moves that shape with the
    /// offset (an audit of the movement validator's shapes: bamboo stalks and speleothems
    /// collide where they are drawn, not at the block's centre).
    #[test]
    fn offset_blocks_with_collision_are_all_listed() {
        for block in plank_data::blocks::BLOCKS {
            let Some(physics) = physics::block_named(block.name) else {
                continue;
            };
            if physics.offset == OffsetType::None {
                continue;
            }
            let solid = (0..block.state_count()).any(|i| {
                physics::state(block.first_state + u16::try_from(i).unwrap())
                    .is_some_and(|p| !p.collision_shape().is_empty())
            });
            assert_eq!(
                solid,
                OFFSET_COLLISION_CLASSES.contains(&physics.class),
                "{} ({})",
                block.name,
                physics.class
            );
        }
    }

    /// A bamboo stalk's collision box follows its position's offset, so a player can pass
    /// between two stalks where the drawn ones leave room.
    #[test]
    fn bamboo_collision_follows_its_offset() {
        use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
        let world = MemoryWorld::new();
        let state = s("bamboo");
        let mut moved = 0;
        for x in 0..16 {
            let pos = BlockPos::new(x, 64, x * 3 + 1);
            let (ox, oz) = collision_offset(state, pos);
            let shape = collision_shape_for(&world, state, pos, &CollisionContext::empty());
            let plain = physics::state(state).unwrap().collision_shape();
            assert_eq!(shape.len(), plain.len());
            for (a, b) in shape.iter().zip(plain) {
                assert!((a[0] - (b[0] + ox)).abs() < 1e-12 && (a[5] - (b[5] + oz)).abs() < 1e-12);
            }
            if ox != 0.0 || oz != 0.0 {
                moved += 1;
            }
        }
        assert!(moved > 8, "offsets are not all zero: {moved}");
    }

    const fn p(y: i32) -> BlockPos {
        BlockPos::new(8, y, 8)
    }

    /// A piece of `block` pointing `tip` (`"up"` or `"down"`) with `thickness`.
    fn piece(block: &str, tip: &str, thickness: &str) -> u16 {
        with(with(s(block), TIP_DIRECTION, tip), THICKNESS, thickness)
    }

    /// Hangs a column of `len` pieces of `block` from `top` down, with the thicknesses
    /// placement gives (base, middles, frustum, tip); returns the tip's position.
    fn hang(world: &mut MemoryWorld, block: &str, top: i32, len: i32) -> BlockPos {
        for i in 0..len {
            let from_tip = len - 1 - i;
            let thickness = match from_tip {
                0 => TIP,
                1 => "frustum",
                _ if i == 0 => "base",
                _ => "middle",
            };
            world.put(p(top - i), piece(block, "down", thickness));
        }
        p(top - len + 1)
    }

    /// A ceiling of dripstone at 72 under a water source at 73, a pointed dripstone column
    /// of `len` from 71 and a stone floor at `floor`; no random ticks while stepping.
    fn cave(len: i32, floor: i32) -> (MemoryWorld, BlockPos) {
        let mut world = MemoryWorld::new();
        world.context().rules.random_tick_speed = 0;
        world.put(p(73), s("water"));
        world.put(p(72), s("dripstone_block"));
        world.put(p(floor), s("stone"));
        let tip = hang(&mut world, "pointed_dripstone", 71, len);
        (world, tip)
    }

    fn level_events(world: &MemoryWorld) -> Vec<(i32, BlockPos, i32)> {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .filter_map(|event| match *event {
                WorldEvent::LevelEvent {
                    event, pos, data, ..
                } => Some((event, pos, data)),
                _ => None,
            })
            .collect()
    }

    fn random_tick_at(world: &mut MemoryWorld, pos: BlockPos, random: &mut SimpleRandom) {
        let state = world.state(pos);
        world.behaviour().random_tick(world, state, pos, random);
    }

    /// A random-tick random for pointed dripstone: no drip (the first float above the water
    /// limit), the growth roll passed, then `coin`.
    fn grow_script(coin: bool) -> SimpleRandom {
        (0..10_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                copy.next_float() > WATER_TRANSFER_CHANCE
                    && copy.next_float() < GROWTH_CHANCE
                    && copy.next_boolean() == coin
            })
            .unwrap()
    }

    /// A random-tick random for sulfur spikes (one float): the growth roll passed, then
    /// `coin`.
    fn sulfur_script(coin: bool) -> SimpleRandom {
        (0..10_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                copy.next_float() < GROWTH_CHANCE && copy.next_boolean() == coin
            })
            .unwrap()
    }

    #[test]
    fn dripstone_growth_scripted() {
        // Down: a new tip below the tip; the old tip becomes a frustum.
        let (mut world, tip) = cave(1, 60);
        random_tick_at(&mut world, tip, &mut grow_script(true));
        assert_eq!(world.state(p(70)), piece("pointed_dripstone", "down", TIP));
        assert_eq!(
            world.state(p(71)),
            piece("pointed_dripstone", "down", "frustum")
        );
        assert!(world.changed().contains(&p(70)));

        // Up: a stalagmite tip on the first block below that holds it, within 10.
        let (mut world, tip) = cave(1, 61);
        random_tick_at(&mut world, tip, &mut grow_script(false));
        assert_eq!(world.state(p(62)), piece("pointed_dripstone", "up", TIP));
        assert_eq!(world.state(p(71)), piece("pointed_dripstone", "down", TIP));
        let (mut world, tip) = cave(1, 60);
        random_tick_at(&mut world, tip, &mut grow_script(false));
        assert_eq!(world.state(p(61)), piece("pointed_dripstone", "up", TIP));
        // A floor at 59 is out of reach (the search ends at 61).
        let (mut world, tip) = cave(1, 59);
        random_tick_at(&mut world, tip, &mut grow_script(false));
        assert!((60..71).all(|y| is_air(world.state(p(y)))));
        // A fence on the way stops pointed dripstone's stalagmite search.
        let (mut world, tip) = cave(1, 60);
        world.put(p(66), s("oak_fence"));
        random_tick_at(&mut world, tip, &mut grow_script(false));
        assert!((61..66).all(|y| is_air(world.state(p(y)))));

        // Facing tips merge, whichever way the coin falls.
        for coin in [true, false] {
            let (mut world, tip) = cave(1, 69);
            world.put(p(70), piece("pointed_dripstone", "up", TIP));
            random_tick_at(&mut world, tip, &mut grow_script(coin));
            assert_eq!(
                world.state(p(71)),
                piece("pointed_dripstone", "down", TIP_MERGE)
            );
            assert_eq!(
                world.state(p(70)),
                piece("pointed_dripstone", "up", TIP_MERGE)
            );
        }

        // The longest column that still grows is 7 long: it becomes 8; 8 stays.
        let (mut world, tip) = cave(7, 50);
        assert_eq!(tip, p(65));
        random_tick_at(&mut world, p(71), &mut grow_script(true));
        assert_eq!(world.state(p(64)), piece("pointed_dripstone", "down", TIP));
        let (mut world, _) = cave(8, 50);
        let mut random = grow_script(true);
        let mut expected = random.clone();
        expected.next_float();
        expected.next_float();
        random_tick_at(&mut world, p(71), &mut random);
        assert!(is_air(world.state(p(63))));
        assert_eq!(random, expected, "no coin without a tip in reach");

        // No growth: no water source two above, flowing water there, a tip that is not the
        // start, a waterlogged tip, water in front of the tip, a failed roll.
        let (mut world, tip) = cave(1, 60);
        world.put(p(73), s("stone"));
        random_tick_at(&mut world, tip, &mut grow_script(true));
        assert!(is_air(world.state(p(70))));
        let (mut world, tip) = cave(1, 60);
        world.put(p(73), with_int(s("water"), "level", 2));
        random_tick_at(&mut world, tip, &mut grow_script(true));
        assert!(is_air(world.state(p(70))));
        let (mut world, tip) = cave(2, 60);
        random_tick_at(&mut world, tip, &mut grow_script(true));
        assert!(is_air(world.state(p(69))));
        let (mut world, tip) = cave(1, 60);
        world.put(tip, with_bool(world.state(tip), "waterlogged", true));
        random_tick_at(&mut world, tip, &mut grow_script(true));
        assert!(is_air(world.state(p(70))));
        let (mut world, tip) = cave(1, 60);
        world.put(p(70), s("water"));
        random_tick_at(&mut world, tip, &mut grow_script(true));
        assert_eq!(world.state(p(70)), s("water"));
        let (mut world, tip) = cave(1, 60);
        let mut random = (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|r| {
                let mut copy = r.clone();
                copy.next_float() > WATER_TRANSFER_CHANCE && copy.next_float() >= GROWTH_CHANCE
            })
            .unwrap();
        let mut expected = random.clone();
        expected.next_float();
        expected.next_float();
        random_tick_at(&mut world, tip, &mut random);
        assert_eq!(random, expected, "two floats");
        assert!(world.changed().is_empty());
    }

    #[test]
    fn sulfur_spike_growth() {
        // Sulfur spikes hang from sulfur and need no water.
        let sulfur_cave = |len: i32| {
            let mut world = MemoryWorld::new();
            world.put(p(72), s("sulfur"));
            world.put(p(60), s("stone"));
            let tip = hang(&mut world, "sulfur_spike", 71, len);
            (world, tip)
        };
        let (mut world, tip) = sulfur_cave(1);
        random_tick_at(&mut world, tip, &mut sulfur_script(true));
        assert_eq!(world.state(p(70)), piece("sulfur_spike", "down", TIP));
        assert_eq!(world.state(p(71)), piece("sulfur_spike", "down", "frustum"));
        // The longest column that still grows is 2 long.
        let (mut world, _) = sulfur_cave(2);
        random_tick_at(&mut world, p(71), &mut sulfur_script(true));
        assert_eq!(world.state(p(69)), piece("sulfur_spike", "down", TIP));
        let (mut world, _) = sulfur_cave(3);
        random_tick_at(&mut world, p(71), &mut sulfur_script(true));
        assert!(is_air(world.state(p(68))));
        // Stalagmites: a fence does not stop a sulfur spike's search.
        let (mut world, tip) = sulfur_cave(1);
        world.put(p(66), s("oak_fence"));
        random_tick_at(&mut world, tip, &mut sulfur_script(false));
        assert_eq!(world.state(p(61)), piece("sulfur_spike", "up", TIP));
        // Not under sulfur: nothing.
        let (mut world, tip) = sulfur_cave(1);
        world.put(p(72), s("dripstone_block"));
        random_tick_at(&mut world, tip, &mut sulfur_script(true));
        assert!(is_air(world.state(p(70))));
        // Sulfur spikes never drip, even over a cauldron with water above: one float only.
        let (mut world, tip) = sulfur_cave(1);
        world.put(p(73), s("water"));
        world.put(p(61), s("cauldron"));
        let mut random = (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|r| r.clone().next_float() >= GROWTH_CHANCE)
            .unwrap();
        let mut expected = random.clone();
        expected.next_float();
        random_tick_at(&mut world, tip, &mut random);
        assert_eq!(random, expected);
        assert!(level_events(&world).is_empty());
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Block,
            p(61),
            block_id(s("cauldron"))
        ));
    }

    #[test]
    fn drip_fills_after_50_plus_d() {
        // A water drip from the tip at 70 into the empty cauldron at 65: level event 1504 at
        // the tip, the cauldron's tick 55 later fills it (level event 1047 there).
        let (mut world, tip) = cave(2, 60);
        world.put(p(65), s("cauldron"));
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert_eq!(level_events(&world), [(LEVEL_EVENT_DRIP, tip, 0)]);
        assert!(has_scheduled_tick(
            &world,
            TickKind::Block,
            p(65),
            block_id(s("cauldron"))
        ));
        world.step(54);
        assert_eq!(world.state(p(65)), s("cauldron"));
        world.step(1);
        assert_eq!(
            world.state(p(65)),
            with_int(s("water_cauldron"), "level", 1)
        );
        assert_eq!(level_events(&world)[1], (1047, p(65), 0));
        // The next drip raises the level.
        maybe_transfer_fluid(&mut world, start, p(71), 0.17);
        world.step(55);
        assert_eq!(
            world.state(p(65)),
            with_int(s("water_cauldron"), "level", 2)
        );

        // Through the random tick (first float below the water limit, no growth).
        let (mut world, _) = cave(2, 60);
        world.put(p(65), s("cauldron"));
        let mut random = (0..1_000_000)
            .map(SimpleRandom::new)
            .find(|r| {
                let mut copy = r.clone();
                copy.next_float() < WATER_TRANSFER_CHANCE && copy.next_float() >= GROWTH_CHANCE
            })
            .unwrap();
        random_tick_at(&mut world, p(71), &mut random);
        world.step(55);
        assert_eq!(
            world.state(p(65)),
            with_int(s("water_cauldron"), "level", 1)
        );

        // Lava drips only below its own limit, into empty cauldrons.
        let (mut world, tip) = cave(2, 60);
        world.put(p(73), s("lava"));
        world.put(p(65), s("cauldron"));
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert!(level_events(&world).is_empty());
        maybe_transfer_fluid(&mut world, start, p(71), 0.05);
        assert_eq!(level_events(&world), [(LEVEL_EVENT_DRIP, tip, 0)]);
        world.step(55);
        assert_eq!(world.state(p(65)), s("lava_cauldron"));
        assert_eq!(level_events(&world)[1], (1046, p(65), 0));

        // A full water cauldron is found (event and tick) but does not change.
        let (mut world, _) = cave(2, 60);
        let full = with_int(s("water_cauldron"), "level", 3);
        world.put(p(65), full);
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert_eq!(level_events(&world).len(), 1);
        world.step(55);
        assert_eq!(world.state(p(65)), full);
        assert_eq!(level_events(&world).len(), 1);

        // No drip: a powder snow or lava cauldron for water, a solid block on the way, the
        // limit itself, the tip instead of the start, a merged tip, flowing water above.
        for (at, block) in [
            (p(65), s("powder_snow_cauldron")),
            (p(65), s("lava_cauldron")),
            (p(67), s("stone")),
        ] {
            let (mut world, _) = cave(2, 60);
            world.put(p(65), s("cauldron"));
            world.put(at, block);
            let start = world.state(p(71));
            maybe_transfer_fluid(&mut world, start, p(71), 0.1);
            assert!(level_events(&world).is_empty(), "{}", name(block));
        }
        let (mut world, tip) = cave(2, 60);
        world.put(p(65), s("cauldron"));
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), WATER_TRANSFER_CHANCE);
        let tip_state = world.state(tip);
        maybe_transfer_fluid(&mut world, tip_state, tip, 0.1);
        world.put(tip, piece("pointed_dripstone", "down", TIP_MERGE));
        world.put(p(69), piece("pointed_dripstone", "up", TIP_MERGE));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert!(level_events(&world).is_empty());
        let (mut world, _) = cave(2, 60);
        world.put(p(73), with_int(s("water"), "level", 1));
        world.put(p(65), s("cauldron"));
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert!(level_events(&world).is_empty());
    }

    /// `PointedDripstoneBlock.maybeTransferFluid` posts `BLOCK_CHANGE` with the clay state
    /// after drying mud, before the drip level event.
    #[test]
    fn mud_drying_posts_the_block_change_vibration() {
        let (mut world, _tip) = cave(2, 60);
        world.put(p(73), s("mud"));
        world.listen(p(73), 16);
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert_eq!(world.state(p(73)), s("clay"));
        let posts = world.game_events();
        assert_eq!(posts.len(), 1, "{posts:?}");
        assert_eq!(
            posts[0].event,
            crate::world::game_event::GameEvent::BLOCK_CHANGE
        );
        assert_eq!(posts[0].context.affected_state, Some(s("clay")));
    }

    #[test]
    fn mud_to_clay() {
        // Mud above the root counts as water: it becomes clay, with the drip event at the
        // tip, and no cauldron is filled.
        let (mut world, tip) = cave(2, 60);
        world.put(p(73), s("mud"));
        world.put(p(65), s("cauldron"));
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert_eq!(world.state(p(73)), s("clay"));
        assert!(world.changed().contains(&p(73)), "flags 3");
        assert_eq!(level_events(&world), [(LEVEL_EVENT_DRIP, tip, 0)]);
        assert!(!has_scheduled_tick(
            &world,
            TickKind::Block,
            p(65),
            block_id(s("cauldron"))
        ));
        // Any root holds the mud; above the water limit nothing happens.
        let (mut world, _) = cave(1, 60);
        world.put(p(72), s("stone"));
        world.put(p(73), s("mud"));
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.2);
        assert_eq!(world.state(p(73)), s("mud"));
        maybe_transfer_fluid(&mut world, start, p(71), 0.17);
        assert_eq!(world.state(p(73)), s("clay"));
        // Where water evaporates, mud holds none.
        let (mut world, _) = cave(1, 60);
        world.put(p(73), s("mud"));
        let mut environment = world.context_ref().environment;
        environment.water_evaporates = true;
        world.set_environment(environment);
        let start = world.state(p(71));
        maybe_transfer_fluid(&mut world, start, p(71), 0.1);
        assert_eq!(world.state(p(73)), s("mud"));
        assert!(level_events(&world).is_empty());
    }

    #[test]
    fn drip_column_and_searches() {
        // Air passes; full blocks, fluids and blocks in the middle column stop a drip; a
        // torch does not.
        let at = p(64);
        assert!(can_drip_through(at, s("air")));
        assert!(!can_drip_through(at, s("stone")));
        assert!(!can_drip_through(at, s("water")));
        assert!(!can_drip_through(at, s("oak_fence")));
        assert!(!can_drip_through(at, s("glass")));
        assert!(!can_drip_through(at, s("white_carpet")));
        assert!(can_drip_through(at, s("torch")));
        // The search looks at most ten blocks away and tests the target first.
        let mut world = MemoryWorld::new();
        world.put(p(60), s("stone"));
        let target = |state: u16| name(state) == "minecraft:stone";
        assert_eq!(
            find_block_vertical(&world, p(70), Direction::Down, |_, s| is_air(s), target, 11),
            Some(p(60))
        );
        assert_eq!(
            find_block_vertical(&world, p(71), Direction::Down, |_, s| is_air(s), target, 11),
            None
        );
    }

    /// A packed-ice ceiling at 72, a stone floor at 60 and an icicle column of `len` from 71.
    fn icicle_cave(len: i32) -> (MemoryWorld, BlockPos) {
        let mut world = MemoryWorld::new();
        world.context().rules.random_tick_speed = 0;
        world.put(p(72), s("packed_ice"));
        world.put(p(60), s("stone"));
        let tip = hang(&mut world, "icicle", 71, len);
        (world, tip)
    }

    /// A random-tick random whose first float passes the growth roll.
    fn icicle_grow_script() -> SimpleRandom {
        (0..10_000_000)
            .map(SimpleRandom::new)
            .find(|random| {
                let mut copy = random.clone();
                copy.next_float() < GROWTH_CHANCE
            })
            .unwrap()
    }

    #[test]
    fn icicle_grows_only_down_and_only_to_five() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let (mut world, tip) = icicle_cave(1);
            let mut random = icicle_grow_script();
            let mut expected = random.clone();
            expected.next_float();
            expected.next_int_bounded(1);
            random_tick_at(&mut world, tip, &mut random);
            assert_eq!(world.state(p(70)), piece("icicle", "down", TIP));
            assert_eq!(
                random, expected,
                "the one-direction size draw still advances the random"
            );
            // The longest column that still grows is 4 long (it becomes 5); 5 stays.
            let (mut world, _) = icicle_cave(4);
            random_tick_at(&mut world, p(71), &mut icicle_grow_script());
            assert_eq!(world.state(p(67)), piece("icicle", "down", TIP));
            let (mut world, _) = icicle_cave(5);
            random_tick_at(&mut world, p(71), &mut icicle_grow_script());
            assert!(is_air(world.state(p(66))));
            // It needs packed ice above (not dripstone_block).
            let (mut world, tip) = icicle_cave(1);
            world.put(p(72), s("dripstone_block"));
            random_tick_at(&mut world, tip, &mut icicle_grow_script());
            assert!(is_air(world.state(p(70))));
        });
    }

    #[test]
    fn a_fluid_ends_the_stalagmite_search() {
        // Water three below the tip: the search stops there even though the floor below
        // the water would hold a stalagmite.
        let (mut world, tip) = cave(1, 62);
        world.put(p(68), s("water"));
        grow_stalagmite_below(&mut world, s("pointed_dripstone"), tip);
        assert!(is_air(world.state(p(63))), "no tip grows past the fluid");
        assert!((69..71).all(|y| is_air(world.state(p(y)))));
    }

    #[test]
    fn a_melting_icicle_spends_no_growth_draw() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let (mut world, _) = icicle_cave(3);
            world.set_block_light(p(69), 5);
            let mut random = SimpleRandom::new(1);
            let expected = random.clone();
            random_tick_at(&mut world, p(69), &mut random);
            assert!(is_air(world.state(p(69))), "the melting tip left");
            assert_eq!(
                random, expected,
                "the growth roll is not spent while melting"
            );
        });
    }

    #[test]
    fn icicle_melts_in_bright_light_or_over_magma() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            // Block light 5 at a non-start tip: it falls.
            let (mut world, _) = icicle_cave(3);
            world.set_block_light(p(69), 5);
            random_tick_at(&mut world, p(69), &mut SimpleRandom::new(1));
            assert!(is_air(world.state(p(69))), "the melting tip left");
            // Light 4 keeps it.
            let (mut world, _) = icicle_cave(3);
            world.set_block_light(p(69), 4);
            random_tick_at(&mut world, p(69), &mut SimpleRandom::new(1));
            assert_eq!(world.state(p(69)), piece("icicle", "down", TIP));
            // A tip resting on a block and a magma block two below: destroyed with drops.
            let (mut world, _) = icicle_cave(3);
            world.put(p(68), s("stone"));
            world.put(p(67), s("magma_block"));
            random_tick_at(&mut world, p(69), &mut SimpleRandom::new(1));
            assert!(is_air(world.state(p(69))));
            assert!(
                world
                    .context_ref()
                    .events
                    .events()
                    .iter()
                    .any(|event| matches!(
                        event,
                        WorldEvent::DropResources { pos, .. } if *pos == p(69)
                    ))
            );
        });
    }

    /// Whether a random tick at `pos` dropped the block's loot there.
    fn dropped_at(world: &MemoryWorld, pos: BlockPos) -> bool {
        world
            .context_ref()
            .events
            .events()
            .iter()
            .any(|event| matches!(event, WorldEvent::DropResources { pos: at, .. } if *at == pos))
    }

    #[test]
    fn a_melting_icicle_falls_unless_it_stands_or_rests() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            // A tip over air and a middle piece fall, without loot.
            for y in [69, 70] {
                let (mut world, _) = icicle_cave(3);
                world.set_block_light(p(y), 5);
                random_tick_at(&mut world, p(y), &mut SimpleRandom::new(1));
                assert!(is_air(world.state(p(y))));
                assert!(!dropped_at(&world, p(y)));
                assert!(world.context_ref().entities.iter().next().is_some());
            }
            // A stalagmite breaks with its loot and nothing falls.
            let (mut world, _) = icicle_cave(1);
            world.put(p(61), piece("icicle", "up", "frustum"));
            world.put(p(62), piece("icicle", "up", TIP));
            world.set_block_light(p(62), 5);
            random_tick_at(&mut world, p(62), &mut SimpleRandom::new(1));
            assert!(dropped_at(&world, p(62)));
            assert!(world.context_ref().entities.iter().next().is_none());
        });
    }

    #[test]
    fn a_solid_icicle_piece_spends_one_growth_draw() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let (mut world, _) = icicle_cave(3);
            let mut random = SimpleRandom::new(1);
            let mut expected = random.clone();
            expected.next_float();
            random_tick_at(&mut world, p(70), &mut random);
            assert_eq!(random, expected, "not a column start: the roll only");
        });
    }
}
