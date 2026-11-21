//! Scaffolding (tier 2): `distance` from the nearest support and `bottom`.
//!
//! A scaffolding on a sturdy top has distance 0; otherwise it takes the distance of the
//! scaffolding below, or one more than the nearest scaffolding beside it, up to 7 (which
//! cannot be placed). A scaffolding with a distance that does not stand on another is a
//! `bottom` one. It is waterlogged in a water source.
//!
//! Both are recomputed in a scheduled tick after every placement and shape update
//! ([`super::ticked::scaffolding`], M9 D14), which breaks a scaffolding that lost its support
//! (a falling one stays until M10). The scaffolding item's column extension (clicking a
//! scaffolding with scaffolding builds at the end of its column) is not implemented: the item
//! places next to the clicked face like other blocks.

use plank_types::BlockPos;

use super::state::{get_int, name, sturdy, with_bool, with_int};
use crate::interaction::place_context::PlaceContext;
use crate::world::ticks::{TickKind, TickPriority, schedule_tick};
use crate::world::{BlockWorld, Direction, block_id, relative};

/// The scaffolding block.
const SCAFFOLDING: &str = "minecraft:scaffolding";
/// A distance this far means unsupported.
pub const MAX_DISTANCE: i32 = 7;

fn is_scaffolding(state: u16) -> bool {
    name(state) == SCAFFOLDING
}

/// `ScaffoldingBlock.getDistance`.
pub fn distance(world: &dyn BlockWorld, pos: BlockPos) -> i32 {
    let below_pos = relative(pos, Direction::Down);
    let below = world.state(below_pos);
    let mut distance = MAX_DISTANCE;
    if is_scaffolding(below) {
        distance = get_int(below, "distance").unwrap_or(MAX_DISTANCE);
    } else if sturdy(below, Direction::Up) {
        return 0;
    }
    for direction in [
        Direction::North,
        Direction::East,
        Direction::South,
        Direction::West,
    ] {
        let side = world.state(relative(pos, direction));
        if is_scaffolding(side) {
            distance = distance.min(get_int(side, "distance").unwrap_or(MAX_DISTANCE) + 1);
            if distance == 1 {
                break;
            }
        }
    }
    distance
}

/// `state` with the `distance` and `bottom` its surroundings give it now (the scaffolding's
/// scheduled tick, [`super::ticked::scaffolding`]).
pub(super) fn recomputed(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> u16 {
    let distance = distance(world, pos);
    with_bool(
        with_int(state, "distance", distance),
        "bottom",
        is_bottom(world, pos, distance),
    )
}

/// `ScaffoldingBlock.isBottom`.
fn is_bottom(world: &dyn BlockWorld, pos: BlockPos, distance: i32) -> bool {
    distance > 0 && !is_scaffolding(world.state(relative(pos, Direction::Down)))
}

/// `ScaffoldingBlock.getStateForPlacement` (`fresh` carries the water).
pub fn state_for_placement(world: &dyn BlockWorld, fresh: u16, context: &PlaceContext<'_>) -> u16 {
    let pos = context.clicked_pos();
    let distance = distance(world, pos);
    with_bool(
        with_int(fresh, "distance", distance),
        "bottom",
        is_bottom(world, pos, distance),
    )
}

/// `canSurvive`: closer than [`MAX_DISTANCE`] to a support.
pub fn can_survive(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    distance(world, pos) < MAX_DISTANCE
}

/// `onPlace` and `updateShape`: the scaffolding's tick (`scheduleTick(pos, this, 1)`).
pub fn schedule_check(world: &mut dyn BlockWorld, pos: BlockPos) {
    schedule_tick(
        world,
        TickKind::Block,
        pos,
        block_id(plank_data::blocks::default_state(SCAFFOLDING).unwrap_or(0)),
        1,
        TickPriority::Normal,
    );
}
