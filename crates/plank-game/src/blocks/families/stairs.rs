//! Families whose half follows the click height: stairs (with corner shapes from their
//! neighbours), slabs (merging into a double slab) and trapdoors. A trapdoor placed next to
//! a neighbour signal is placed `open` and `powered` (M9 design D27); power changes
//! afterwards are [`crate::redstone::openable`]'s.

use plank_types::BlockPos;

use super::state::{
    axis, counter_clockwise, get, get_dir, is_horizontal, same_block, with, with_bool, with_dir,
};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::{BlockWorld, Direction, relative};

/// `face != DOWN && (face == UP || click height <= 0.5)`: the lower half.
fn lower_half(context: &PlaceContext<'_>) -> bool {
    let face = context.clicked_face();
    face != Direction::Down && (face == Direction::Up || context.click_height() <= 0.5)
}

/// `getStateForPlacement` of stairs, slabs and trapdoors.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    match family(fresh) {
        Family::Stairs => {
            let half = if lower_half(context) { "bottom" } else { "top" };
            let state = with(
                with_dir(fresh, "facing", context.horizontal_direction()),
                "half",
                half,
            );
            Some(with(state, "shape", stairs_shape(world, state, pos)))
        }
        Family::Slab => {
            let existing = world.state(pos);
            if same_block(existing, fresh) {
                return Some(with_bool(
                    with(existing, "type", "double"),
                    "waterlogged",
                    false,
                ));
            }
            let kind = if lower_half(context) { "bottom" } else { "top" };
            Some(with(fresh, "type", kind))
        }
        Family::Trapdoor => {
            let face = context.clicked_face();
            let state = if !context.replacing_clicked_on_block() && is_horizontal(face) {
                let half = if context.click_height() > 0.5 {
                    "top"
                } else {
                    "bottom"
                };
                with(with_dir(fresh, "facing", face), "half", half)
            } else {
                let half = if face == Direction::Up {
                    "bottom"
                } else {
                    "top"
                };
                with(
                    with_dir(fresh, "facing", context.horizontal_direction().opposite()),
                    "half",
                    half,
                )
            };
            if has_neighbor_signal(world, pos) {
                return Some(with_bool(with_bool(state, "open", true), "powered", true));
            }
            Some(state)
        }
        _ => Some(fresh),
    }
}

fn is_stairs(state: u16) -> bool {
    family(state) == Family::Stairs
}

/// `StairBlock.getStairsShape`.
pub fn stairs_shape(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> &'static str {
    let Some(facing) = get_dir(state, "facing") else {
        return "straight";
    };
    let half = get(state, "half");
    let front = world.state(relative(pos, facing));
    if is_stairs(front)
        && get(front, "half") == half
        && let Some(front_facing) = get_dir(front, "facing")
        && axis(front_facing) != axis(facing)
        && can_take_shape(world, state, pos, front_facing.opposite())
    {
        return if front_facing == counter_clockwise(facing) {
            "outer_left"
        } else {
            "outer_right"
        };
    }
    let back = world.state(relative(pos, facing.opposite()));
    if is_stairs(back)
        && get(back, "half") == half
        && let Some(back_facing) = get_dir(back, "facing")
        && axis(back_facing) != axis(facing)
        && can_take_shape(world, state, pos, back_facing)
    {
        return if back_facing == counter_clockwise(facing) {
            "inner_left"
        } else {
            "inner_right"
        };
    }
    "straight"
}

/// `StairBlock.canTakeShape`: the neighbour in `direction` is not a stair with the same
/// facing and half.
fn can_take_shape(world: &dyn BlockWorld, state: u16, pos: BlockPos, direction: Direction) -> bool {
    let neighbour = world.state(relative(pos, direction));
    !is_stairs(neighbour)
        || get(neighbour, "facing") != get(state, "facing")
        || get(neighbour, "half") != get(state, "half")
}

/// `SlabBlock.canBeReplaced`: a single slab is replaced by its own item clicked on the
/// matching side (or as the target next to the clicked block).
pub fn slab_can_be_replaced(state: u16, context: &PlaceContext<'_>) -> bool {
    let kind = get(state, "type");
    if kind == Some("double") || !context.holds_item_of(state) {
        return false;
    }
    if context.replacing_clicked_on_block() {
        let upper = context.click_height() > 0.5;
        let face = context.clicked_face();
        if kind == Some("bottom") {
            face == Direction::Up || upper && is_horizontal(face)
        } else {
            face == Direction::Down || !upper && is_horizontal(face)
        }
    } else {
        true
    }
}

/// `updateShape` of stairs (shape from horizontal neighbours); slabs and trapdoors only
/// schedule their water tick (done by the caller).
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    if family(state) == Family::Stairs && is_horizontal(update.direction) {
        return with(
            state,
            "shape",
            stairs_shape(world.as_dyn(), state, update.pos),
        );
    }
    state
}
