#![allow(clippy::float_cmp, reason = "vanilla's exact comparisons")]
//! Rail geometry for minecart movement (M11d MC): the exit table of every rail shape, the
//! rail cell under a cart and the position snapping of `OldMinecartBehavior`.
//!
//! A [`RailShape`] names two *exits*: the cells its track ends point at, relative to the rail
//! block ([`exits`]). A slope's lower exit is one block below the rail, its upper exit at the
//! rail's own height. The cell under a cart is the block at its floored position, or one
//! below when that is a rail (`getCurrentBlockPosOrRailBelow`), and the cart is snapped onto
//! the line between the two exits' centres ([`get_pos`], with the slope's y adjustment).
//! [`get_pos_offs`] is the same snap moved along the track by an offset, for the next rail's
//! lookup.

use plank_types::{BlockPos, Vec3};

use crate::rail::state::{RailShape, is_rail, shape};
use crate::world::{BlockWorld, Direction, relative};

/// One exit of a rail shape: a block offset from the rail position.
pub type Exit = (i32, i32, i32);

/// The two exits of `shape` in vanilla's order (`AbstractMinecart.EXITS`).
pub const fn exits(shape: RailShape) -> (Exit, Exit) {
    const WEST: Exit = (-1, 0, 0);
    const EAST: Exit = (1, 0, 0);
    const NORTH: Exit = (0, 0, -1);
    const SOUTH: Exit = (0, 0, 1);
    const WEST_BELOW: Exit = (-1, -1, 0);
    const EAST_BELOW: Exit = (1, -1, 0);
    const NORTH_BELOW: Exit = (0, -1, -1);
    const SOUTH_BELOW: Exit = (0, -1, 1);
    match shape {
        RailShape::NorthSouth => (NORTH, SOUTH),
        RailShape::EastWest => (WEST, EAST),
        RailShape::AscendingEast => (WEST_BELOW, EAST),
        RailShape::AscendingWest => (WEST, EAST_BELOW),
        RailShape::AscendingNorth => (NORTH, SOUTH_BELOW),
        RailShape::AscendingSouth => (NORTH_BELOW, SOUTH),
        RailShape::SouthEast => (SOUTH, EAST),
        RailShape::SouthWest => (SOUTH, WEST),
        RailShape::NorthWest => (NORTH, WEST),
        RailShape::NorthEast => (NORTH, EAST),
    }
}

/// `getCurrentBlockPosOrRailBelow`: the block at the floored position of `pos`, or the block
/// below it when that one is a rail (the classic behaviour; the experimental movement reads a
/// lowered y instead).
pub fn current_block_pos_or_rail_below(world: &dyn BlockWorld, pos: Vec3) -> BlockPos {
    let cell = floor_pos(pos);
    if is_rail(world.state(relative(cell, Direction::Down))) {
        BlockPos::new(cell.x, cell.y - 1, cell.z)
    } else {
        cell
    }
}

/// `OldMinecartBehavior.getPos`: the position snapped onto the rail line at `pos`, with a
/// slope's y adjustment; `None` when the cell holds no rail.
pub fn get_pos(world: &dyn BlockWorld, pos: Vec3) -> Option<Vec3> {
    let (x, z) = (pos.x, pos.z);
    let mut cell = floor_pos(pos);
    if is_rail(world.state(relative(cell, Direction::Down))) {
        cell.y -= 1;
    }
    let state = world.state(cell);
    if !is_rail(state) {
        return None;
    }
    let (exit0, exit1) = exits(shape(state));
    let x0 = f64::from(cell.x) + 0.5 + f64::from(exit0.0) * 0.5;
    let y0 = f64::from(cell.y) + 0.0625 + f64::from(exit0.1) * 0.5;
    let z0 = f64::from(cell.z) + 0.5 + f64::from(exit0.2) * 0.5;
    let x1 = f64::from(cell.x) + 0.5 + f64::from(exit1.0) * 0.5;
    let y1 = f64::from(cell.y) + 0.0625 + f64::from(exit1.1) * 0.5;
    let z1 = f64::from(cell.z) + 0.5 + f64::from(exit1.2) * 0.5;
    let x_d = x1 - x0;
    let y_d = (y1 - y0) * 2.0;
    let z_d = z1 - z0;
    let progress = if x_d == 0.0 {
        z - f64::from(cell.z)
    } else if z_d == 0.0 {
        x - f64::from(cell.x)
    } else {
        ((x - x0) * x_d + (z - z0) * z_d) * 2.0
    };
    let mut y = y0 + y_d * progress;
    if y_d < 0.0 {
        y += 1.0;
    } else if y_d > 0.0 {
        y += 0.5;
    }
    Some(Vec3::new(x0 + x_d * progress, y, z0 + z_d * progress))
}

/// `OldMinecartBehavior.getPosOffs`: [`get_pos`] moved `offs` along the horizontal track
/// direction, without the y adjustment (a slope sits at its rail's y+1).
pub fn get_pos_offs(world: &dyn BlockWorld, pos: Vec3, offs: f64) -> Option<Vec3> {
    let (mut x, z) = (pos.x, pos.z);
    let mut y;
    let cell = floor_pos(pos);
    let mut yt = cell.y;
    let xt = cell.x;
    let zt = cell.z;
    if is_rail(world.state(BlockPos::new(xt, yt - 1, zt))) {
        yt -= 1;
    }
    let state = world.state(BlockPos::new(xt, yt, zt));
    if !is_rail(state) {
        return None;
    }
    let rail_shape = shape(state);
    y = f64::from(yt);
    if rail_shape.is_slope() {
        y += 1.0;
    }
    let (exit0, exit1) = exits(rail_shape);
    let mut x_d = f64::from(exit1.0 - exit0.0);
    let mut z_d = f64::from(exit1.2 - exit0.2);
    let dd = (x_d * x_d + z_d * z_d).sqrt();
    x_d /= dd;
    z_d /= dd;
    x += x_d * offs;
    let z = z + z_d * offs;
    if exit0.1 != 0 && floor(x) - xt == exit0.0 && floor(z) - zt == exit0.2 {
        y += f64::from(exit0.1);
    } else if exit1.1 != 0 && floor(x) - xt == exit1.0 && floor(z) - zt == exit1.2 {
        y += f64::from(exit1.1);
    }
    get_pos(world, Vec3::new(x, y, z))
}

/// `Mth.floor` of a coordinate, as an `i32` (saturating like the Java cast).
pub fn floor(value: f64) -> i32 {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the block coordinate of a cart is in range"
    )]
    let out = value.floor() as i32;
    out
}

/// The floored block position of `pos`.
pub fn floor_pos(pos: Vec3) -> BlockPos {
    BlockPos::new(floor(pos.x), floor(pos.y), floor(pos.z))
}
