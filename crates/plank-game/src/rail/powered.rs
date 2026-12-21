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

/// `findPoweredRailSignal`: one step from the rail at `cell` along its track, then
/// `isSameRailWithPower` there and, for a step that does not climb, one block below.
/// The forward way runs south or west along the track (down an east or north slope,
/// up a west or south one); a climbing step leaves nothing to read below its cell.
/// The search's axis for the cell reached is the straight track under a slope.
pub fn find_powered_rail_signal(
    world: &dyn BlockWorld,
    cell: BlockPos,
    rail_state: u16,
    forward_step: bool,
    steps_so_far: i32,
) -> bool {
    if steps_so_far >= SEARCH_DEPTH {
        return false;
    }
    let current_shape = shape(rail_state);
    // Each arm states the whole step (east, height, south, read below, axis) for the
    // forward way first and the backward way second.
    let (east_step, height_step, south_step, read_below, track_axis) = match current_shape {
        RailShape::NorthSouth => {
            if forward_step {
                (0, 0, 1, true, RailShape::NorthSouth)
            } else {
                (0, 0, -1, true, RailShape::NorthSouth)
            }
        }
        RailShape::EastWest => {
            if forward_step {
                (-1, 0, 0, true, RailShape::EastWest)
            } else {
                (1, 0, 0, true, RailShape::EastWest)
            }
        }
        RailShape::AscendingEast => {
            if forward_step {
                (-1, 0, 0, true, RailShape::EastWest)
            } else {
                (1, 1, 0, false, RailShape::EastWest)
            }
        }
        RailShape::AscendingWest => {
            if forward_step {
                (-1, 1, 0, false, RailShape::EastWest)
            } else {
                (1, 0, 0, true, RailShape::EastWest)
            }
        }
        RailShape::AscendingNorth => {
            if forward_step {
                (0, 0, 1, true, RailShape::NorthSouth)
            } else {
                (0, 1, -1, false, RailShape::NorthSouth)
            }
        }
        RailShape::AscendingSouth => {
            if forward_step {
                (0, 1, 1, false, RailShape::NorthSouth)
            } else {
                (0, 0, -1, true, RailShape::NorthSouth)
            }
        }
        // A curved shape steps nowhere and keeps its own axis for the crossing test.
        RailShape::SouthEast
        | RailShape::SouthWest
        | RailShape::NorthWest
        | RailShape::NorthEast => (0, 0, 0, true, current_shape),
    };
    let stepped_cell = BlockPos::new(
        cell.x + east_step,
        cell.y + height_step,
        cell.z + south_step,
    );
    // Same level first; the cell below is read only when that step did not climb.
    if is_same_rail_with_power(
        world,
        rail_state,
        stepped_cell,
        forward_step,
        steps_so_far,
        track_axis,
    ) {
        return true;
    }
    read_below
        && is_same_rail_with_power(
            world,
            rail_state,
            BlockPos::new(stepped_cell.x, stepped_cell.y - 1, stepped_cell.z),
            forward_step,
            steps_so_far,
            track_axis,
        )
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
