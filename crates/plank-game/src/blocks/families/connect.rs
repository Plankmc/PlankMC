//! Connection families, whose sides follow their neighbours on every shape update: fences,
//! fence gates (`in_wall`), walls (low/tall sides and the post, from the block above) and
//! panes/bars. A fence gate placed next to a neighbour signal is placed `open` and `powered`
//! (M9 design D27); power changes afterwards are [`crate::redstone::openable`]'s.

use plank_data::shapes::Aabb;
use plank_types::BlockPos;

use super::state::{
    self, Axis, axis, clockwise, dir_name, get, get_bool, get_dir, in_static_tag, is_horizontal,
    name, with, with_bool,
};
use super::{Family, family};
use crate::blocks::shape_update::ShapeUpdate;
use crate::interaction::place_context::PlaceContext;
use crate::redstone::signal::has_neighbor_signal;
use crate::world::{BlockWorld, Direction, relative};

const SIDES: [Direction; 4] = [
    Direction::North,
    Direction::East,
    Direction::South,
    Direction::West,
];

/// `Block.isExceptionForConnection`: leaves, barriers, pumpkins, melons and shulker boxes
/// never connect by their sturdy faces.
fn is_exception_for_connection(state: u16) -> bool {
    family(state) == Family::Leaves
        || matches!(
            name(state),
            "minecraft:barrier"
                | "minecraft:carved_pumpkin"
                | "minecraft:jack_o_lantern"
                | "minecraft:melon"
                | "minecraft:pumpkin"
        )
        || in_static_tag(state, "minecraft:shulker_boxes")
}

/// `FenceGateBlock.connectsToDirection`: a gate connects along its wall axis.
fn gate_connects(state: u16, direction: Direction) -> bool {
    family(state) == Family::FenceGate
        && get_dir(state, "facing").map(axis) == Some(axis(clockwise(direction)))
}

/// `FenceBlock.connectsTo`.
fn fence_connects(fence: u16, neighbour: u16, face_solid: bool, direction: Direction) -> bool {
    let wooden = |s| in_static_tag(s, "minecraft:wooden_fences");
    let same_fence =
        in_static_tag(neighbour, "minecraft:fences") && wooden(neighbour) == wooden(fence);
    (!is_exception_for_connection(neighbour) && face_solid)
        || same_fence
        || gate_connects(neighbour, direction)
}

/// `IronBarsBlock.attachsTo`.
fn pane_attaches(neighbour: u16, face_solid: bool) -> bool {
    (!is_exception_for_connection(neighbour) && face_solid)
        || family(neighbour) == Family::Pane
        || in_static_tag(neighbour, "minecraft:walls")
}

/// `WallBlock.connectsTo`.
fn wall_connects(neighbour: u16, face_solid: bool, direction: Direction) -> bool {
    in_static_tag(neighbour, "minecraft:walls")
        || (!is_exception_for_connection(neighbour) && face_solid)
        || family(neighbour) == Family::Pane
        || gate_connects(neighbour, direction)
}

/// Whether the block of `family` connects to `neighbour`, which lies in `direction` (seen
/// from the connecting block).
fn connects(own: u16, neighbour: u16, direction: Direction) -> bool {
    let face_solid = state::sturdy(neighbour, direction.opposite());
    match family(own) {
        Family::Fence => fence_connects(own, neighbour, face_solid, direction.opposite()),
        Family::Pane => pane_attaches(neighbour, face_solid),
        Family::Wall => wall_connects(neighbour, face_solid, direction.opposite()),
        _ => false,
    }
}

/// `getStateForPlacement` of the connection families.
pub fn state_for_placement(
    world: &dyn BlockWorld,
    fresh: u16,
    context: &PlaceContext<'_>,
) -> Option<u16> {
    let pos = context.clicked_pos();
    match family(fresh) {
        Family::Fence | Family::Pane => {
            let mut state = fresh;
            for side in SIDES {
                let neighbour = world.state(relative(pos, side));
                state = with_bool(state, dir_name(side), connects(fresh, neighbour, side));
            }
            Some(state)
        }
        Family::Wall => {
            let sides = SIDES.map(|side| connects(fresh, world.state(relative(pos, side)), side));
            Some(wall_shape(world, fresh, pos, sides))
        }
        Family::FenceGate => {
            let powered = has_neighbor_signal(world, pos);
            let direction = context.horizontal_direction();
            let in_wall = match axis(direction) {
                Axis::Z => {
                    is_wall_at(world, relative(pos, Direction::West))
                        || is_wall_at(world, relative(pos, Direction::East))
                }
                _ => {
                    is_wall_at(world, relative(pos, Direction::North))
                        || is_wall_at(world, relative(pos, Direction::South))
                }
            };
            let state = state::with_dir(fresh, "facing", direction);
            let state = with_bool(with_bool(state, "open", powered), "powered", powered);
            Some(with_bool(state, "in_wall", in_wall))
        }
        _ => Some(fresh),
    }
}

fn is_wall_at(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    in_static_tag(world.state(pos), "minecraft:walls")
}

/// `updateShape` of the connection families.
pub fn update_shape(world: &mut dyn BlockWorld, update: &ShapeUpdate) -> u16 {
    let state = update.state;
    let direction = update.direction;
    match family(state) {
        Family::Fence | Family::Pane if is_horizontal(direction) => with_bool(
            state,
            dir_name(direction),
            connects(state, update.neighbor_state, direction),
        ),
        Family::Wall => match direction {
            Direction::Down => state,
            Direction::Up => {
                let sides = SIDES.map(|side| get(state, dir_name(side)) != Some("none"));
                wall_shape_with_above(state, update.neighbor_state, sides)
            }
            _ => {
                let sides = SIDES.map(|side| {
                    if side == direction {
                        connects(state, update.neighbor_state, side)
                    } else {
                        get(state, dir_name(side)) != Some("none")
                    }
                });
                wall_shape(world.as_dyn(), state, update.pos, sides)
            }
        },
        Family::FenceGate => {
            let facing_axis = get_dir(state, "facing").map(|f| axis(clockwise(f)));
            if facing_axis != Some(axis(direction)) {
                return state;
            }
            let in_wall = in_static_tag(update.neighbor_state, "minecraft:walls")
                || is_wall_at(world.as_dyn(), relative(update.pos, direction.opposite()));
            with_bool(state, "in_wall", in_wall)
        }
        _ => state,
    }
}

// Test shapes of `WallBlock`, as `[x0, z0, x1, z1]` rectangles of the face below the block
// above (each extends the full height in vanilla).
const POST_TEST: [f64; 4] = [7.0 / 16.0, 7.0 / 16.0, 9.0 / 16.0, 9.0 / 16.0];
const NORTH_TEST: [f64; 4] = [7.0 / 16.0, 0.0, 9.0 / 16.0, 9.0 / 16.0];
const SOUTH_TEST: [f64; 4] = [7.0 / 16.0, 7.0 / 16.0, 9.0 / 16.0, 1.0];
const WEST_TEST: [f64; 4] = [0.0, 7.0 / 16.0, 9.0 / 16.0, 9.0 / 16.0];
const EAST_TEST: [f64; 4] = [7.0 / 16.0, 7.0 / 16.0, 1.0, 9.0 / 16.0];

/// The wall state from the four side connections (north, east, south, west) and the block
/// above `pos`.
fn wall_shape(world: &dyn BlockWorld, state: u16, pos: BlockPos, sides: [bool; 4]) -> u16 {
    let above = world.state(relative(pos, Direction::Up));
    wall_shape_with_above(state, above, sides)
}

/// `WallBlock.updateShape(level, state, abovePos, aboveState, n, e, s, w)`.
fn wall_shape_with_above(state: u16, above: u16, sides: [bool; 4]) -> u16 {
    // 26.4 reads a `#wall_side_shape_override` block above (the honey block) through its
    // outline shape; 26.3 always reads the collision shape.
    let shape = if plank_data::game_data::current() == plank_data::GameVersion::V26_4
        && in_static_tag(above, "minecraft:wall_side_shape_override")
    {
        crate::blocks::support::outline_shape(above)
    } else {
        crate::blocks::support::collision_shape(above)
    };
    let face = bottom_face(shape);
    let tests = [NORTH_TEST, EAST_TEST, SOUTH_TEST, WEST_TEST];
    let mut out = state;
    for ((side, connected), test) in SIDES.iter().zip(sides).zip(tests) {
        let value = if !connected {
            "none"
        } else if covered(&face, test) {
            "tall"
        } else {
            "low"
        };
        out = with(out, dir_name(*side), value);
    }
    with_bool(out, "up", raise_post(out, above, &face))
}

/// `WallBlock.shouldRaisePost`.
fn raise_post(state: u16, above: u16, face: &[[f64; 4]]) -> bool {
    if family(above) == Family::Wall && get_bool(above, "up") {
        return true;
    }
    let side = |d| get(state, dir_name(d)).unwrap_or("none");
    let (n, e, s, w) = (
        side(Direction::North),
        side(Direction::East),
        side(Direction::South),
        side(Direction::West),
    );
    let (n0, e0, s0, w0) = (n == "none", e == "none", s == "none", w == "none");
    if (n0 && s0 && w0 && e0) || n0 != s0 || w0 != e0 {
        return true;
    }
    if (n == "tall" && s == "tall") || (e == "tall" && w == "tall") {
        return false;
    }
    in_static_tag(above, "minecraft:wall_post_override") || covered(face, POST_TEST)
}

/// `getFaceShape(DOWN)` of a shape: the `[x0, z0, x1, z1]` rectangles of the boxes that
/// reach the bottom of the block.
fn bottom_face(shape: &[Aabb]) -> Vec<[f64; 4]> {
    shape
        .iter()
        .filter(|b| b[1] <= 1e-7 && b[4] > 1e-7)
        .map(|b| [b[0], b[2], b[3], b[5]])
        .collect()
}

/// Whether `rects` cover the rectangle `test` (`!joinIsNotEmpty(test, face, ONLY_FIRST)`).
fn covered(rects: &[[f64; 4]], test: [f64; 4]) -> bool {
    let mut us = vec![test[0], test[2]];
    let mut vs = vec![test[1], test[3]];
    for r in rects {
        for u in [r[0], r[2]] {
            if u > test[0] && u < test[2] {
                us.push(u);
            }
        }
        for v in [r[1], r[3]] {
            if v > test[1] && v < test[3] {
                vs.push(v);
            }
        }
    }
    us.sort_by(f64::total_cmp);
    vs.sort_by(f64::total_cmp);
    us.dedup();
    vs.dedup();
    us.windows(2).all(|du| {
        vs.windows(2).all(|dv| {
            let (cu, cv) = (f64::midpoint(du[0], du[1]), f64::midpoint(dv[0], dv[1]));
            rects
                .iter()
                .any(|r| r[0] <= cu && cu <= r[2] && r[1] <= cv && cv <= r[3])
        })
    })
}
