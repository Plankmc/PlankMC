//! Bells (tier 2): `attachment` and `facing`.
//!
//! Clicking a top or bottom face hangs the bell from the ceiling or stands it on the floor,
//! facing the player's direction. Clicking a side attaches it to that wall, facing away from
//! it, on both walls (`double_wall`) when the blocks on either side along that axis are
//! sturdy; a wall bell that cannot hold falls back to the floor (sturdy top below) or the
//! ceiling. A floor or ceiling bell needs a centre support, a wall bell a sturdy face behind
//! it; a double-wall bell loses one wall and becomes single when that wall goes, and a single
//! wall bell gains the opposite wall when a sturdy block appears there. Ringing (by power or a
//! click) is `redstone::bell` (M9 R4); the shake animation's ticking is M9b.

use plank_data::physics::SupportType;
use plank_types::BlockPos;

use super::state::{axis, get, get_dir, is_horizontal, sturdy, sturdy_as, with, with_dir};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::{BlockWorld, Direction, relative};

/// `BellBlock.getConnectedDirection`: where the bell is held from, seen from the bell's
/// support (`UP` for the floor, `DOWN` for the ceiling, else away from the wall).
fn connected_direction(state: u16) -> Option<Direction> {
    match get(state, "attachment")? {
        "floor" => Some(Direction::Up),
        "ceiling" => Some(Direction::Down),
        _ => get_dir(state, "facing").map(Direction::opposite),
    }
}

/// `FaceAttachedHorizontalDirectionalBlock.canAttach`: the block in `direction` is sturdy on
/// its face towards `pos`.
fn can_attach(world: &dyn BlockWorld, pos: BlockPos, direction: Direction) -> bool {
    sturdy(world.state(relative(pos, direction)), direction.opposite())
}

/// `BellBlock.canSurvive`.
pub fn can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    let Some(towards) = connected_direction(state).map(Direction::opposite) else {
        return false;
    };
    if towards == Direction::Up {
        sturdy_as(
            world.state(relative(pos, Direction::Up)),
            Direction::Down,
            SupportType::Center,
        )
    } else {
        can_attach(world, pos, towards)
    }
}

/// `BellBlock.getStateForPlacement`.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let face = context.clicked_face();
    let pos = context.clicked_pos();
    if !is_horizontal(face) {
        let attachment = if face == Direction::Down {
            "ceiling"
        } else {
            "floor"
        };
        let state = with_dir(
            with(fresh, "attachment", attachment),
            "facing",
            context.horizontal_direction(),
        );
        return can_survive(world, state, pos).then_some(state);
    }
    let sturdy_towards =
        |direction: Direction| sturdy(world.state(relative(pos, direction)), direction.opposite());
    let double = match axis(face) {
        super::state::Axis::X => sturdy_towards(Direction::West) && sturdy_towards(Direction::East),
        _ => sturdy_towards(Direction::North) && sturdy_towards(Direction::South),
    };
    let wall = with(
        with_dir(fresh, "facing", face.opposite()),
        "attachment",
        if double { "double_wall" } else { "single_wall" },
    );
    if can_survive(world, wall, pos) {
        return Some(wall);
    }
    let below = relative(pos, Direction::Down);
    let floor = sturdy(world.state(below), Direction::Up);
    let fallback = with(wall, "attachment", if floor { "floor" } else { "ceiling" });
    can_survive(world, fallback, pos).then_some(fallback)
}

/// `BellBlock.updateShape`.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let direction = update.direction;
    let attachment = get(state, "attachment").unwrap_or("floor");
    let Some(towards) = connected_direction(state).map(Direction::opposite) else {
        return state;
    };
    if towards == direction
        && !can_survive(world.as_dyn(), state, update.pos)
        && attachment != "double_wall"
    {
        return 0;
    }
    let facing = get_dir(state, "facing");
    if facing.map(axis) == Some(axis(direction)) {
        // Vanilla tests the neighbour's face pointing away from the bell here.
        if attachment == "double_wall" && !sturdy(update.neighbor_state, direction) {
            return with_dir(
                with(state, "attachment", "single_wall"),
                "facing",
                direction.opposite(),
            );
        }
        if attachment == "single_wall"
            && towards.opposite() == direction
            && let Some(facing) = facing
            && sturdy(update.neighbor_state, facing)
        {
            return with(state, "attachment", "double_wall");
        }
    }
    state
}
