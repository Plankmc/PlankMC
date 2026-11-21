//! The fluid wall test (M9 design D18, FL §1.8): whether fluid can pass between two cells.
//!
//! `FlowingFluid.canPassThroughWall` takes both blocks' collision shapes (asked without an
//! entity, so water and lava blocks are empty): a full cube on either side closes the wall, two
//! empty shapes leave it open, and otherwise the wall is closed exactly when the two faces that
//! touch, unioned, cover the whole face (`Shapes.mergedFaceOccludes`). A shape's face is the
//! union of the projections of its boxes that reach the face plane (the shape's last voxel
//! layer along the axis, when the shape reaches the plane at all, within vanilla's 1e-7).
//!
//! Collision shapes may lie off the 1/16 grid (chains, lily pads, bamboo), so the faces are
//! computed exactly on the box lists of the data probe, never on the light occlusion masks. The
//! answers are memoised per (source shape, target shape, direction), like vanilla's and
//! Moonrise's caches, which are not observable.

use std::cell::RefCell;
use std::collections::HashMap;

use plank_data::shapes::{Aabb, EMPTY_SHAPE, FULL_SHAPE, shape};
use plank_types::BlockPos;

use crate::world::{BlockWorld, Direction};

/// Vanilla's tolerance when deciding whether a shape reaches a face plane
/// (`DoubleMath.fuzzyEquals(…, 1.0E-7)`) and when merging coordinates.
const EPSILON: f64 = 1.0e-7;

/// `canPassThroughWall(direction, level, pos, state, neighbourPos, neighbourState)`: whether
/// fluid may flow from `pos` (in `state`) towards `direction` into `neighbour_state`. Symmetric:
/// swapping the cells and reversing the direction gives the same answer.
pub fn can_pass_through_wall(
    direction: Direction,
    world: &dyn BlockWorld,
    pos: BlockPos,
    state: u16,
    neighbour_state: u16,
) -> bool {
    let _ = (world, pos);
    let source = collision(state);
    let target = collision(neighbour_state);
    if source == FULL_SHAPE || target == FULL_SHAPE {
        return false;
    }
    if source == EMPTY_SHAPE && target == EMPTY_SHAPE {
        return true;
    }
    MEMO.with(|memo| {
        *memo
            .borrow_mut()
            .entry((source, target, direction as u8))
            .or_insert_with(|| !merged_face_occludes(shape(source), shape(target), direction))
    })
}

thread_local! {
    /// Answers of [`can_pass_through_wall`] per (source shape, target shape, direction).
    static MEMO: RefCell<HashMap<(u16, u16, u8), bool>> = RefCell::new(HashMap::new());
}

/// The collision shape index of `state` (the empty shape for an unknown state).
fn collision(state: u16) -> u16 {
    plank_data::physics::state(state).map_or(EMPTY_SHAPE, |p| p.collision)
}

/// `Shapes.mergedFaceOccludes(shape, occluder, direction)`: whether the face of `shape`
/// towards `direction` and the face of `occluder` (its neighbour in `direction`) facing back,
/// together, cover the whole block face.
pub fn merged_face_occludes(shape: &[Aabb], occluder: &[Aabb], direction: Direction) -> bool {
    let positive = matches!(
        direction,
        Direction::Up | Direction::South | Direction::East
    );
    let axis = axis(direction);
    // The positive-side shape shows its maximum face, the other one its minimum face.
    let (first, second) = if positive {
        (shape, occluder)
    } else {
        (occluder, shape)
    };
    let mut rects = face(first, axis, true);
    rects.extend(face(second, axis, false));
    covers_unit_square(&rects)
}

/// 0 for X, 1 for Y, 2 for Z.
const fn axis(direction: Direction) -> usize {
    match direction {
        Direction::West | Direction::East => 0,
        Direction::Down | Direction::Up => 1,
        Direction::North | Direction::South => 2,
    }
}

/// The face of `boxes` on the plane at 1 (`max`) or 0 (`!max`) of `axis`, as rectangles
/// `[u0, v0, u1, v1]` over the two other axes in order: empty unless the shape reaches the
/// plane, otherwise the projections of the boxes of its last layer (those reaching its
/// extreme coordinate).
fn face(boxes: &[Aabb], axis: usize, max: bool) -> Vec<[f64; 4]> {
    let (u, v) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let extreme = if max {
        boxes
            .iter()
            .map(|b| b[axis + 3])
            .fold(f64::NEG_INFINITY, f64::max)
    } else {
        boxes.iter().map(|b| b[axis]).fold(f64::INFINITY, f64::min)
    };
    let plane = if max { 1.0 } else { 0.0 };
    if (extreme - plane).abs() > EPSILON {
        return Vec::new();
    }
    boxes
        .iter()
        .filter(|b| {
            let reach = if max { b[axis + 3] } else { b[axis] };
            (reach - extreme).abs() <= EPSILON
        })
        .map(|b| [b[u], b[v], b[u + 3], b[v + 3]])
        .collect()
}

/// Whether the rectangles `[u0, v0, u1, v1]` cover the unit square `[0, 1]²`: every cell of
/// the grid their edges cut the square into (cells thinner than [`EPSILON`] ignored) has its
/// centre inside one of them.
fn covers_unit_square(rects: &[[f64; 4]]) -> bool {
    if rects.is_empty() {
        return false;
    }
    let cuts = |lo: usize, hi: usize| {
        let mut cuts: Vec<f64> = vec![0.0, 1.0];
        for r in rects {
            cuts.push(r[lo].clamp(0.0, 1.0));
            cuts.push(r[hi].clamp(0.0, 1.0));
        }
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|a, b| (*a - *b).abs() <= EPSILON);
        cuts
    };
    let us = cuts(0, 2);
    let vs = cuts(1, 3);
    for u in us.windows(2) {
        if u[1] - u[0] <= EPSILON {
            continue;
        }
        let mid_u = f64::midpoint(u[0], u[1]);
        for v in vs.windows(2) {
            if v[1] - v[0] <= EPSILON {
                continue;
            }
            let mid_v = f64::midpoint(v[0], v[1]);
            let covered = rects
                .iter()
                .any(|r| r[0] <= mid_u && mid_u <= r[2] && r[1] <= mid_v && mid_v <= r[3]);
            if !covered {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;
    use plank_data::blocks::{block, default_state};

    const P: BlockPos = BlockPos::new(0, 64, 0);

    fn s(name: &str, properties: &[(&str, &str)]) -> u16 {
        let name = format!("minecraft:{name}");
        block(&name)
            .unwrap_or_else(|| panic!("{name}"))
            .state_with(properties)
            .unwrap_or_else(|| panic!("{name} {properties:?}"))
    }

    fn pass(direction: Direction, from: u16, to: u16) -> bool {
        let world = MemoryWorld::new();
        let forward = can_pass_through_wall(direction, &world, P, from, to);
        let back = can_pass_through_wall(direction.opposite(), &world, P, to, from);
        assert_eq!(forward, back, "the wall test is symmetric");
        forward
    }

    #[test]
    fn wall_pairs() {
        use Direction::{Down, East, North, South, Up, West};
        let air = 0;
        let water = default_state("minecraft:water").unwrap();
        let stone = default_state("minecraft:stone").unwrap();
        // Empty both sides; a full cube on either side.
        assert!(pass(East, air, water));
        assert!(!pass(East, water, stone));
        assert!(!pass(Down, stone, air));

        // Slabs: a bottom slab's top face is open, a top slab's closes the wall; two halves of
        // a face complete each other.
        let bottom = s("oak_slab", &[("type", "bottom")]);
        let top = s("oak_slab", &[("type", "top")]);
        let double = s("oak_slab", &[("type", "double")]);
        assert!(pass(Down, water, bottom));
        assert!(!pass(Down, water, top));
        assert!(!pass(Up, water, bottom));
        assert!(pass(Up, water, top));
        assert!(pass(East, bottom, bottom));
        assert!(!pass(East, bottom, top));
        assert!(!pass(East, water, double));

        // Stairs: two stairs whose half faces complete each other close the wall, two that
        // leave the same quarter open do not.
        let stairs = |facing| s("oak_stairs", &[("facing", facing), ("half", "bottom")]);
        assert!(!pass(East, stairs("north"), stairs("south")));
        assert!(pass(East, stairs("north"), stairs("north")));
        // The full back of an east-facing stair closes its east side, the front stays open
        // above the step.
        assert!(!pass(East, stairs("east"), water));
        assert!(pass(West, stairs("east"), water));

        // Trapdoors: open, a trapdoor covers one side; closed, the top or bottom.
        let trapdoor = |facing, open, half| {
            s(
                "oak_trapdoor",
                &[("facing", facing), ("open", open), ("half", half)],
            )
        };
        let open_north = trapdoor("north", "true", "bottom");
        assert!(!pass(North, water, open_north));
        assert!(pass(South, water, open_north));
        assert!(pass(East, water, open_north));
        assert!(pass(Down, water, trapdoor("north", "false", "bottom")));
        assert!(!pass(Down, water, trapdoor("north", "false", "top")));
        assert!(!pass(Up, water, trapdoor("north", "false", "bottom")));

        // Off-grid shapes: a vertical chain covers only the middle of its top and bottom; a
        // lily pad covers most of its bottom face, never all of it.
        let chain = s("iron_chain", &[("axis", "y")]);
        assert!(pass(Down, water, chain));
        assert!(pass(Up, chain, water));
        assert!(pass(East, chain, chain));
        let lily = default_state("minecraft:lily_pad").unwrap();
        assert!(pass(Down, lily, water));
        assert!(pass(Up, water, lily));
        assert!(!pass(Down, lily, top));
        // A fence's top face is above the block (1.5), so it never touches the cell above.
        let fence = default_state("minecraft:oak_fence").unwrap();
        assert!(pass(Up, fence, water));
        assert!(pass(East, fence, water));
    }

    #[test]
    fn faces_off_the_grid_are_exact() {
        // Two boxes meeting at 13/32 cover the face; with a gap of 1/64 they do not.
        let left: Aabb = [0.0, 0.0, 0.0, 1.0, 1.0, 13.0 / 32.0];
        let right: Aabb = [0.0, 0.0, 13.0 / 32.0, 1.0, 1.0, 1.0];
        let gap: Aabb = [0.0, 0.0, 27.0 / 64.0, 1.0, 1.0, 1.0];
        assert!(merged_face_occludes(&[left], &[right], Direction::Up));
        assert!(!merged_face_occludes(&[left], &[gap], Direction::Up));
        // The face is the last layer only: a box that stops short of the plane adds nothing.
        let short: Aabb = [0.0, 0.0, 0.0, 1.0, 0.75, 1.0];
        let thin: Aabb = [0.0, 0.0, 0.0, 0.25, 1.0, 1.0];
        assert!(!merged_face_occludes(&[short, thin], &[], Direction::Up));
        let full: Aabb = [0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        assert!(merged_face_occludes(&[short], &[full], Direction::Down));
        // Direction down: `short`'s bottom face is full and closes the wall by itself.
        assert!(merged_face_occludes(&[short], &[], Direction::Down));
    }
}
