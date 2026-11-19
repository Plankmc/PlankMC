//! Tripwire and tripwire hooks (tier 2), the visual part only.
//!
//! A tripwire connects on each side to another tripwire or to a hook facing it, at placement
//! and on every horizontal shape update. A hook is placed on the first wall, in the player's
//! horizontal look order, whose face is sturdy, facing away from it, unpowered and detached,
//! and pops off when that wall goes. Arming (`attached`, `powered`, `disarmed`: the hook's
//! line scan when placed and when the wire changes) needs redstone and entity collisions
//! (M9): wires and hooks keep those properties as placed.

use plank_types::BlockPos;

use super::state::{dir_name, get_dir, is_horizontal, name, sturdy, with_bool, with_dir};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::world::{BlockWorld, Direction, relative};

const HOOK: &str = "minecraft:tripwire_hook";

/// The four sides in the order vanilla sets them.
const SIDES: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `TripWireBlock.shouldConnectTo`: a hook facing the wire, or another wire.
fn wire_connects(wire: u16, neighbour: u16, direction: Direction) -> bool {
    if name(neighbour) == HOOK {
        get_dir(neighbour, "facing") == Some(direction.opposite())
    } else {
        super::state::same_block(neighbour, wire)
    }
}

/// `TripWireBlock.getStateForPlacement`.
pub fn wire_placement(world: &dyn BlockWorld, fresh: u16, context: &PlaceContext<'_>) -> u16 {
    let pos = context.clicked_pos();
    SIDES.into_iter().fold(fresh, |state, side| {
        let neighbour = world.state(relative(pos, side));
        with_bool(state, dir_name(side), wire_connects(fresh, neighbour, side))
    })
}

/// `TripWireBlock.updateShape`.
pub fn wire_update(update: &ShapeUpdate) -> u16 {
    if is_horizontal(update.direction) {
        with_bool(
            update.state,
            dir_name(update.direction),
            wire_connects(update.state, update.neighbor_state, update.direction),
        )
    } else {
        update.state
    }
}

/// `TripWireHookBlock.canSurvive`: a sturdy wall behind, on a horizontal facing.
pub fn hook_can_survive(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> bool {
    get_dir(state, "facing").is_some_and(|facing| {
        is_horizontal(facing) && sturdy(world.state(relative(pos, facing.opposite())), facing)
    })
}

/// `TripWireHookBlock.getStateForPlacement`.
pub fn hook_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    let base = with_bool(with_bool(fresh, "powered", false), "attached", false);
    context
        .nearest_looking_directions()
        .into_iter()
        .filter(|d| is_horizontal(*d))
        .map(|direction| with_dir(base, "facing", direction.opposite()))
        .find(|candidate| hook_can_survive(world, *candidate, pos))
}

/// `TripWireHookBlock.updateShape`: the hook goes with its wall.
pub fn hook_update(world: &dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let facing = get_dir(update.state, "facing");
    if facing == Some(update.direction.opposite())
        && !hook_can_survive(world, update.state, update.pos)
    {
        0
    } else {
        update.state
    }
}
