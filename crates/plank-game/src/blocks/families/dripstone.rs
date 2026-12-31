//! Pointed dripstone and sulfur spikes (`SpeleothemBlock`; design D33, D39; package FA):
//! placement with thickness, tips and merging, waterlogging, survival, shape updates and the
//! scheduled tick of an unsupported speleothem. Their growth and drips are
//! [`crate::blocks::dripstone`]'s (package CA).
//!
//! * **Placement**: the tip points away from the player's vertical look direction (down when
//!   looking up), or the other way when only that side holds; a speleothem needs a sturdy face
//!   behind its base or more of the same block pointing the same way. Waterlogged in a water
//!   source.
//! * **Thickness**, from the block in front of the tip: a tip of the same block pointing back
//!   gives `tip_merge` (only `tip` when the placing player sneaks, unless that tip is already
//!   merged); no speleothem pointing the same way in front gives `tip`; a tip (or merged tip)
//!   in front gives `frustum`; a thicker one gives `middle` with a speleothem pointing the same
//!   way behind, else `base`. The `#speleothems` tag is what counts in front and behind, so a
//!   sulfur spike can stand in for dripstone there (vanilla's check), but only the same block
//!   holds a base or merges.
//! * **Shape updates** recompute the thickness from above or below (a merged tip keeps
//!   merging). A speleothem whose base side lost its hold schedules a tick (1 for a
//!   stalagmite, 2 for a stalactite) and keeps its state; a stalactite with that tick pending
//!   ignores its shape updates.
//! * **The tick** destroys an unsupported stalagmite with drops; a stalactite falls with the
//!   column below it as falling blocks ([`crate::blocks::falling::spawn_falling_stalactite`],
//!   M10 design D17).

use plank_types::BlockPos;

use super::state::{get, get_dir, in_static_tag, same_block, sturdy, with, with_bool, with_dir};
use crate::blocks::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::flags::UPDATE_LIMIT;
use crate::world::ticks::{TickKind, has_scheduled_tick, schedule_block_tick};
use crate::world::{BlockWorld, Direction, block_id, destroy_block, relative};

/// The block tag of every speleothem.
const SPELEOTHEMS: &str = "minecraft:speleothems";
/// The tip direction property.
const TIP_DIRECTION: &str = "vertical_direction";
/// The thickness property and its values.
const THICKNESS: &str = "thickness";
const TIP_MERGE: &str = "tip_merge";
const TIP: &str = "tip";
const FRUSTUM: &str = "frustum";
const MIDDLE: &str = "middle";
const BASE: &str = "base";
/// The delay before an unsupported stalactite falls (`SpeleothemBlock.DELAY_BEFORE_FALLING`).
const STALACTITE_FALL_DELAY: i32 = 2;
/// The delay before an unsupported stalagmite breaks.
const STALAGMITE_BREAK_DELAY: i32 = 1;

/// The tip direction of a speleothem.
fn tip_of(state: u16) -> Option<Direction> {
    get_dir(state, TIP_DIRECTION)
}

/// `isSpeleothemWithDirection`: any `#speleothems` block pointing `tip`.
fn points(state: u16, tip: Direction) -> bool {
    in_static_tag(state, SPELEOTHEMS) && tip_of(state) == Some(tip)
}

/// `isValidSpeleothemPlacement` for a speleothem of the block of `state` at `pos` pointing
/// `tip`: the block behind has a sturdy face towards it, or is the same block pointing the
/// same way.
fn holds(world: &dyn BlockWorld, state: u16, pos: BlockPos, tip: Direction) -> bool {
    let behind = world.state(relative(pos, tip.opposite()));
    sturdy(behind, tip) || (points(behind, tip) && same_block(behind, state))
}

/// `calculateSpeleothemThickness` for a speleothem of the block of `state` at `pos`.
fn thickness(
    world: &dyn BlockWorld,
    state: u16,
    pos: BlockPos,
    tip: Direction,
    merge: bool,
) -> &'static str {
    let base = tip.opposite();
    let in_front = world.state(relative(pos, tip));
    if points(in_front, base) && same_block(in_front, state) {
        if !merge && get(in_front, THICKNESS) != Some(TIP_MERGE) {
            TIP
        } else {
            TIP_MERGE
        }
    } else if !points(in_front, tip) {
        TIP
    } else if matches!(get(in_front, THICKNESS), Some(TIP | TIP_MERGE)) {
        FRUSTUM
    } else if points(world.state(relative(pos, base)), tip) {
        MIDDLE
    } else {
        BASE
    }
}

/// `getStateForPlacement` (`state` is the default state, waterlogged in a water source);
/// `None` when neither direction holds.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    state: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    let preferred = context.nearest_looking_vertical_direction().opposite();
    let tip = [preferred, preferred.opposite()]
        .into_iter()
        .find(|tip| holds(world, state, pos, *tip))?;
    let merge = !context.is_secondary_use_active();
    let state = with_dir(state, TIP_DIRECTION, tip);
    let state = with(state, THICKNESS, thickness(world, state, pos, tip, merge));
    // Icicle: attached when it is a stalactite or stalagmite start (a property only the
    // icicle state has; `with_bool` leaves other speleothems alone).
    let attached = if tip == Direction::Down {
        !same_block(world.state(relative(pos, Direction::Up)), state)
    } else if tip == Direction::Up {
        !same_block(world.state(relative(pos, Direction::Down)), state)
    } else {
        false
    };
    Some(with_bool(state, "attached", attached))
}

/// `canSurvive`: the base side holds (`holds`).
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    tip_of(state).is_some_and(|tip| holds(world, state, pos, tip))
}

/// `updateShape` (a waterlogged state's water tick is scheduled first by
/// [`super::update_shape`]).
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let pos = update.pos;
    let Some(tip) = tip_of(state) else {
        return state;
    };
    if !matches!(update.direction, Direction::Up | Direction::Down) {
        return state;
    }
    if tip == Direction::Down
        && has_scheduled_tick(world.as_dyn(), TickKind::Block, pos, block_id(state))
    {
        return state;
    }
    if update.direction == tip.opposite() && !can_survive(world.as_dyn(), state, pos) {
        let delay = if tip == Direction::Down {
            STALACTITE_FALL_DELAY
        } else {
            STALAGMITE_BREAK_DELAY
        };
        schedule_block_tick(world, pos, state, delay);
        return state;
    }
    let merge = get(state, THICKNESS) == Some(TIP_MERGE);
    with(
        state,
        THICKNESS,
        thickness(world.as_dyn(), state, pos, tip, merge),
    )
}

/// The scheduled tick: an unsupported stalagmite is destroyed with drops; otherwise a
/// stalactite falls with the column below it (`spawnFallingStalactite`, M10 design D17).
pub fn tick(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    if points(state, Direction::Up) && !can_survive(world.as_dyn(), state, pos) {
        destroy_block(world, pos, true, None, UPDATE_LIMIT);
    } else {
        crate::blocks::falling::spawn_falling_stalactite(world, state, pos);
    }
}
