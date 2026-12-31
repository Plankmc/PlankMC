//! Two-block families: doors (two halves and a hinge from the neighbours), beds (foot and
//! head) and two-high plants. Placement writes the first block; the other one is written by
//! `setPlacedBy` (`interaction::place`); each half's shape update removes it when the other
//! half is gone. A player who breaks the half that does not drop removes the other half first
//! without drops ([`prevent_other_half_drop`]).
//!
//! A door placed where either half would have a neighbour signal is placed `powered` and
//! `open` (M9 design D27); the upper half copies the lower one. Power changes afterwards are
//! [`crate::redstone::openable`]'s.

use plank_types::BlockPos;

use super::state::{
    self, clockwise, counter_clockwise, get, get_dir, same_block, step, with, with_bool, with_dir,
};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::blocks::support::is_collision_shape_full_block;
use crate::interaction::place_context::PlaceContext;
use crate::redstone::openable::door_powered;
use crate::world::events::WorldEvent;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, relative};

/// Level event: break particles and sound (data: the broken state).
const LEVEL_EVENT_DESTROY_BLOCK: i32 = 2001;

/// The other-half part of `playerWillDestroy` for doors, two-high plants and beds, before the
/// broken block's own break effects:
///
/// * `DoorBlock`: a player who prevents block drops (creative) or does not hold the correct
///   tool for the door, and `DoublePlantBlock` (with its subclasses `SmallDripleafBlock` and
///   `PitcherCropBlock`): a creative player, breaking the **upper** half
///   (`DoublePlantBlock.preventDropFromBottomPart`);
/// * `AbstractBedBlock`: a creative player breaking the **foot**.
///
/// The half that carries the drops (the lower half, the head) becomes air (water for a
/// waterlogged half) with flags 35 (`UPDATE_ALL | UPDATE_SUPPRESS_DROPS`), and its break
/// effects (2001) go to everyone but the breaker. That change's shape update destroys the
/// broken half at once (with the break effects for everyone, the breaker included, and drops
/// that its loot table leaves empty), so nothing drops. `prevents_drops` is
/// `Player.preventsBlockDrops`, `correct_tool` `Player.hasCorrectToolForDrops` for `state`.
pub fn prevent_other_half_drop(
    world: &mut dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    breaker: i32,
    prevents_drops: bool,
    correct_tool: bool,
) {
    let other = match family(state) {
        Family::Door if prevents_drops || !correct_tool => bottom_part(world.as_dyn(), pos, state),
        Family::DoublePlant | Family::SmallDripleaf | Family::PitcherCrop if prevents_drops => {
            bottom_part(world.as_dyn(), pos, state)
        }
        Family::Bed if prevents_drops => bed_head(world.as_dyn(), pos, state),
        _ => None,
    };
    let Some((other_pos, other_state)) = other else {
        return;
    };
    let replacement = if state::is_water_source(other_state) {
        plank_data::default_state!("minecraft:water").unwrap_or(0)
    } else {
        0
    };
    world.set_block_default(
        other_pos,
        replacement,
        UpdateFlags::ALL | UpdateFlags::SUPPRESS_DROPS,
    );
    world.context().events.push(WorldEvent::LevelEvent {
        event: LEVEL_EVENT_DESTROY_BLOCK,
        pos: other_pos,
        data: i32::from(other_state),
        global: false,
        except: Some(breaker),
    });
}

/// The lower half below an upper half of the same block (`preventDropFromBottomPart`).
fn bottom_part(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> Option<(BlockPos, u16)> {
    if get(state, "half") != Some("upper") {
        return None;
    }
    let below = relative(pos, Direction::Down);
    let bottom = world.state(below);
    (same_block(bottom, state) && get(bottom, "half") == Some("lower")).then_some((below, bottom))
}

/// The head of a bed's foot (`getNeighbourDirection(FOOT, facing)` is the facing).
fn bed_head(world: &dyn BlockWorld, pos: BlockPos, state: u16) -> Option<(BlockPos, u16)> {
    if get(state, "part") != Some("foot") {
        return None;
    }
    let head_pos = relative(pos, get_dir(state, "facing")?);
    let head = world.state(head_pos);
    (same_block(head, state) && get(head, "part") == Some("head")).then_some((head_pos, head))
}

/// `getStateForPlacement` of doors, beds and two-high plants.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    let max_y = world.min_y() + world.height() - 1;
    let above_free = || {
        pos.y < max_y
            && super::can_be_replaced(world, world.state(relative(pos, Direction::Up)), context)
    };
    match family(fresh) {
        Family::Door => {
            if !above_free() {
                return None;
            }
            // Powered (and open) when either half's position has a neighbour signal (M9 D27).
            let powered = door_powered(world, pos, Direction::Up);
            let state = with_dir(fresh, "facing", context.horizontal_direction());
            let state = with(state, "hinge", door_hinge(world, context));
            let state = with_bool(with_bool(state, "powered", powered), "open", powered);
            Some(with(state, "half", "lower"))
        }
        Family::Bed => {
            let direction = context.horizontal_direction();
            let head = relative(pos, direction);
            (super::can_be_replaced(world, world.state(head), context)
                && crate::interaction::rules::within_world_border(&world.world_border(), head))
            .then(|| with_dir(fresh, "facing", direction))
        }
        Family::DoublePlant => above_free().then_some(fresh),
        _ => Some(fresh),
    }
}

/// `DoorBlock.getHinge`: the side with more full collision shapes gets the hinge; a door on
/// one side pairs with it; otherwise the click position decides.
fn door_hinge(world: &dyn BlockWorld, context: &PlaceContext<'_>) -> &'static str {
    let pos = context.clicked_pos();
    let direction = context.horizontal_direction();
    let above = relative(pos, Direction::Up);
    let ccw = counter_clockwise(direction);
    let cw = clockwise(direction);
    let full = |p: BlockPos| is_collision_shape_full_block(world.state(p));
    let score = -i32::from(full(relative(pos, ccw))) - i32::from(full(relative(above, ccw)))
        + i32::from(full(relative(pos, cw)))
        + i32::from(full(relative(above, cw)));
    let lower_door = |p: BlockPos| {
        let s = world.state(p);
        family(s) == Family::Door && get(s, "half") == Some("lower")
    };
    let ccw_door = lower_door(relative(pos, ccw));
    let cw_door = lower_door(relative(pos, cw));
    if (ccw_door && !cw_door) || score > 0 {
        return "right";
    }
    if (cw_door && !ccw_door) || score < 0 {
        return "left";
    }
    let [step_x, _, step_z] = step(direction);
    let click = context.click_location();
    let cx = click.x - f64::from(pos.x);
    let cz = click.z - f64::from(pos.z);
    let left = (step_x >= 0 || cz >= 0.5)
        && (step_x <= 0 || cz <= 0.5)
        && (step_z >= 0 || cx <= 0.5)
        && (step_z <= 0 || cx >= 0.5);
    if left { "left" } else { "right" }
}

/// `canSurvive` of doors (lower half on a sturdy top, upper half on its lower half) and
/// two-high plants (lower half on its soil, upper half on its lower half).
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let below_pos = relative(pos, Direction::Down);
    let below = world.state(below_pos);
    match family(state) {
        Family::Door => {
            if get(state, "half") == Some("lower") {
                state::sturdy(below, Direction::Up)
            } else {
                same_block(below, state)
            }
        }
        Family::DoublePlant => {
            if get(state, "half") == Some("upper") {
                same_block(below, state) && get(below, "half") == Some("lower")
            } else {
                state::in_static_tag(below, "minecraft:supports_vegetation")
            }
        }
        _ => true,
    }
}

/// `updateShape` of doors, beds and two-high plants.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let direction = update.direction;
    let neighbour = update.neighbor_state;
    match family(state) {
        Family::Door => {
            let half = get(state, "half");
            let lower = half == Some("lower");
            let vertical = matches!(direction, Direction::Up | Direction::Down);
            if vertical && lower == (direction == Direction::Up) {
                if same_block(neighbour, state) && get(neighbour, "half") != half {
                    return with(neighbour, "half", half.unwrap_or("lower"));
                }
                return 0;
            }
            if lower
                && direction == Direction::Down
                && !can_survive(world.as_dyn(), state, update.pos)
            {
                return 0;
            }
            state
        }
        Family::Bed => {
            let (Some(facing), Some(part)) = (get_dir(state, "facing"), get(state, "part")) else {
                return state;
            };
            let towards_other = if part == "foot" {
                facing
            } else {
                facing.opposite()
            };
            if direction != towards_other {
                return state;
            }
            if same_block(neighbour, state) && get(neighbour, "part") != Some(part) {
                with(
                    state,
                    "occupied",
                    get(neighbour, "occupied").unwrap_or("false"),
                )
            } else {
                0
            }
        }
        Family::DoublePlant => {
            let half = get(state, "half");
            let lower = half == Some("lower");
            let vertical = matches!(direction, Direction::Up | Direction::Down);
            let other_half_gone = vertical
                && lower == (direction == Direction::Up)
                && !(same_block(neighbour, state) && get(neighbour, "half") != half);
            if other_half_gone {
                return 0;
            }
            // Otherwise `VegetationBlock.updateShape`: removed when it cannot survive.
            if can_survive(world.as_dyn(), state, update.pos) {
                state
            } else {
                0
            }
        }
        _ => state,
    }
}

/// The second block a two-block family writes in `setPlacedBy`: the upper half of a door,
/// two-high plant or small dripleaf above `pos`, the head of a bed in its facing direction.
pub fn other_half(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> Option<(BlockPos, u16)> {
    match family(state) {
        Family::Door => Some((relative(pos, Direction::Up), with(state, "half", "upper"))),
        Family::DoublePlant => {
            let above = relative(pos, Direction::Up);
            let upper = with(state::default_state(state), "half", "upper");
            // `copyWaterloggedFrom`: waterlogged when the upper position holds a water source.
            Some((above, super::with_water(world, upper, above)))
        }
        Family::SmallDripleaf => {
            // `SmallDripleafBlock.setPlacedBy`: the upper half keeps the lower half's facing
            // and is waterlogged in water (`copyWaterloggedFrom`, `isWaterAt`).
            let above = relative(pos, Direction::Up);
            let facing = get_dir(state, "facing")?;
            let upper = with(state::default_state(state), "half", "upper");
            let upper = with_dir(upper, "facing", facing);
            let wet = state::is_water(world.state(above));
            Some((above, with_bool(upper, "waterlogged", wet)))
        }
        Family::Bed => {
            let facing = get_dir(state, "facing")?;
            Some((relative(pos, facing), with(state, "part", "head")))
        }
        _ => None,
    }
}
