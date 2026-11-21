//! Powered and activator rails (design D32; package RD): `powered` from the rail's own
//! neighbour signal or a powered rail of the same block within 8 steps along the track.
//!
//! The search (`findPoweredRailSignal`) walks the track from the rail in both directions,
//! up to 8 steps each way: a step follows the rail's shape (up or down a slope; a flat step
//! also tries the cell one below), refuses a rail of the other axis, and accepts a powered
//! rail of the same block that has a neighbour signal or finds one further on. Powered and
//! activator rails never power each other (S8 scene D).

use plank_types::BlockPos;

use super::state::{RailShape, shape};
use crate::blocks::families::state::{get_bool, same_block, with_bool};
use crate::redstone::signal;
use crate::world::flags::UpdateFlags;
use crate::world::{BlockWorld, Direction, block_id, relative, updater};

/// How many steps along the track the power search goes in each direction.
pub const SEARCH_DEPTH: i32 = 8;

/// `PoweredRailBlock.updateState(state, level, pos, block)`, the class step of a powered or
/// activator rail `state` at `pos`: `powered` becomes whether the rail has a neighbour signal
/// or finds a powered rail along the track; on a change the rail writes it (flags 3), then
/// updates the neighbours of the block below, and of the block above when sloped.
pub fn update_state(world: &mut dyn BlockWorld, state: u16, pos: BlockPos) {
    let powered = get_bool(state, "powered");
    let should_power = signal::has_neighbor_signal(world.as_dyn(), pos)
        || find_powered_rail_signal(world.as_dyn(), pos, state, true, 0)
        || find_powered_rail_signal(world.as_dyn(), pos, state, false, 0);
    if should_power == powered {
        return;
    }
    // Paper's redstone event is not modelled (no plugins, D2).
    world.set_block_default(
        pos,
        with_bool(state, "powered", should_power),
        UpdateFlags::ALL,
    );
    let block = block_id(state);
    updater::update_neighbors_at(world, relative(pos, Direction::Down), block, None);
    if shape(state).is_slope() {
        updater::update_neighbors_at(world, relative(pos, Direction::Up), block, None);
    }
}

/// `findPoweredRailSignal`: one step from the rail `state` at `pos` along its track
/// (`forward`: south or west, the low end of a slope), then `isSameRailWithPower` there
/// and, for a step that does not climb, one block below.
pub fn find_powered_rail_signal(
    world: &dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    forward: bool,
    depth: i32,
) -> bool {
    if depth >= SEARCH_DEPTH {
        return false;
    }
    let (mut x, mut y, mut z) = (pos.x, pos.y, pos.z);
    let mut check_below = true;
    let mut axis = shape(state);
    match axis {
        RailShape::NorthSouth => z += if forward { 1 } else { -1 },
        RailShape::EastWest => x += if forward { -1 } else { 1 },
        RailShape::AscendingEast => {
            if forward {
                x -= 1;
            } else {
                x += 1;
                y += 1;
                check_below = false;
            }
            axis = RailShape::EastWest;
        }
        RailShape::AscendingWest => {
            if forward {
                x -= 1;
                y += 1;
                check_below = false;
            } else {
                x += 1;
            }
            axis = RailShape::EastWest;
        }
        RailShape::AscendingNorth => {
            if forward {
                z += 1;
            } else {
                z -= 1;
                y += 1;
                check_below = false;
            }
            axis = RailShape::NorthSouth;
        }
        RailShape::AscendingSouth => {
            if forward {
                z += 1;
                y += 1;
                check_below = false;
            } else {
                z -= 1;
            }
            axis = RailShape::NorthSouth;
        }
        // Straight rails have no curves; vanilla's switch leaves the position as it is.
        RailShape::SouthEast
        | RailShape::SouthWest
        | RailShape::NorthWest
        | RailShape::NorthEast => {}
    }
    let next = BlockPos::new(x, y, z);
    is_same_rail_with_power(world, state, next, forward, depth, axis)
        || (check_below
            && is_same_rail_with_power(
                world,
                state,
                BlockPos::new(x, y - 1, z),
                forward,
                depth,
                axis,
            ))
}

/// `isSameRailWithPower`: the block at `pos` is the block of `origin` (powered and activator
/// rails stay apart), not crossing the search's `axis`, powered, and either has a neighbour
/// signal or finds one further along.
fn is_same_rail_with_power(
    world: &dyn BlockWorld,
    origin: u16,
    pos: BlockPos,
    forward: bool,
    depth: i32,
    axis: RailShape,
) -> bool {
    let state = world.state(pos);
    if !same_block(state, origin) {
        return false;
    }
    let crossing = match axis {
        RailShape::EastWest => matches!(
            shape(state),
            RailShape::NorthSouth | RailShape::AscendingNorth | RailShape::AscendingSouth
        ),
        RailShape::NorthSouth => matches!(
            shape(state),
            RailShape::EastWest | RailShape::AscendingEast | RailShape::AscendingWest
        ),
        _ => false,
    };
    if crossing || !get_bool(state, "powered") {
        return false;
    }
    signal::has_neighbor_signal(world, pos)
        || find_powered_rail_signal(world, pos, state, forward, depth + 1)
}
