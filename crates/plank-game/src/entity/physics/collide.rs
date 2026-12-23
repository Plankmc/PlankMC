//! `Entity.collide` (M10 design D10): entity colliders (none in M10), the world border and the
//! block collision shapes with the entity's collision context, axis order Y first then the
//! lateral axis with the larger magnitude, and the step-up candidates for `max_up_step > 0`.
//!
//! Paper replaces vanilla's collision code with Moonrise's; the design takes them as equal
//! (D10, after S7) and this module follows Moonrise where the two can differ by a hair, since
//! Paper is the oracle:
//!
//! * the colliders are gathered from the box swept by the movement (only the part below or
//!   above the box for a purely vertical move), over every block from one block outside the
//!   box (1e-7 widened); a block on the outer ring counts only when its shape is "large"
//!   (reaches outside its cell, or dynamic), a block on two outer faces only when it is a
//!   moving piston, a block on three never; unloaded chunks have no colliders;
//! * a shape counts when it intersects the gathered box (the unit cube with a strict test,
//!   every other shape by more than 1e-7 on each axis);
//! * a one-box shape clips as a box, any other shape on its voxel grid; a box already less
//!   than 1e-7 into a collider may be pushed back by up to 1e-7, and a result smaller than
//!   1e-7 is **not** rounded to zero (so a box 1e-7 short of a wall moves 1e-7 — which
//!   [`super::movement`] then refuses to apply as too short, S7);
//! * the step-up candidates are the Y bounds of the step colliders within the step height above
//!   the box bottom, ascending, the first one that gains lateral distance wins.
//!
//! The world border is the level's own ([`BlockWorld::world_border`]); it collides only with a
//! box close to it.

#![allow(
    clippy::float_cmp,
    clippy::neg_cmp_op_on_partial_ord,
    reason = "vanilla's and Moonrise's exact comparisons (NaN included)"
)]

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::shapes::{CollisionContext, FULL_BLOCK};
use crate::world::{BlockWorld, WorldBorder};

/// Moonrise's `COLLISION_EPSILON`.
pub const EPSILON: f64 = 1.0e-7;

/// A block shape that is not one box, on its voxel grid (absolute coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct Voxels {
    /// The grid's coordinates per axis (X, Y, Z), ascending.
    coords: [Vec<f64>; 3],
    /// Whether each cell is solid, indexed `(x × size_y + y) × size_z + z`.
    filled: Vec<bool>,
    /// The boxes the shape was built from.
    boxes: Vec<Aabb>,
}

impl Voxels {
    /// The grid of the union of `boxes` (relative to `offset`): every bound of a box is a grid
    /// line, a cell is solid when a box covers it.
    pub fn from_boxes(boxes: &[Aabb], offset: [f64; 3]) -> Self {
        let boxes: Vec<Aabb> = boxes.iter().map(|b| moved(b, offset)).collect();
        let coords = [0, 1, 2].map(|axis| {
            let mut values: Vec<f64> = boxes.iter().flat_map(|b| [b[axis], b[axis + 3]]).collect();
            values.sort_by(f64::total_cmp);
            values.dedup();
            values
        });
        let size = coords.each_ref().map(|c| c.len().saturating_sub(1));
        let mut filled = vec![false; size[0] * size[1] * size[2]];
        for x in 0..size[0] {
            for y in 0..size[1] {
                for z in 0..size[2] {
                    let centre = [
                        f64::midpoint(coords[0][x], coords[0][x + 1]),
                        f64::midpoint(coords[1][y], coords[1][y + 1]),
                        f64::midpoint(coords[2][z], coords[2][z + 1]),
                    ];
                    filled[(x * size[1] + y) * size[2] + z] = boxes
                        .iter()
                        .any(|b| (0..3).all(|a| b[a] <= centre[a] && centre[a] <= b[a + 3]));
                }
            }
        }
        Self {
            coords,
            filled,
            boxes,
        }
    }

    /// A world border's collision shape: everything outside the border column.
    fn world_border(border: &WorldBorder) -> Self {
        let inside = border.collision_box();
        let lateral = vec![f64::NEG_INFINITY, inside[0], inside[3], f64::INFINITY];
        let mut filled = vec![true; 9];
        // The column inside the border (x cell 1, z cell 1) is free.
        filled[4] = false;
        Self {
            coords: [
                lateral.clone(),
                vec![f64::NEG_INFINITY, f64::INFINITY],
                lateral,
            ],
            filled,
            boxes: Vec::new(),
        }
    }

    fn size(&self, axis: usize) -> usize {
        self.coords[axis].len().saturating_sub(1)
    }

    fn solid(&self, cell: [usize; 3]) -> bool {
        let index = (cell[0] * self.size(1) + cell[1]) * self.size(2) + cell[2];
        self.filled.get(index).copied().unwrap_or(false)
    }

    /// The boxes the shape was built from.
    pub fn boxes(&self) -> &[Aabb] {
        &self.boxes
    }

    /// Moonrise's voxel `collideX` / `collideY` / `collideZ`: how far `source` may travel by
    /// `movement` along `axis` before touching a solid cell.
    fn collide(&self, axis: usize, source: &Aabb, movement: f64) -> f64 {
        let (b, c) = others(axis);
        let Some((b_min, b_max)) = self.overlap_range(b, source) else {
            return movement;
        };
        let Some((c_min, c_max)) = self.overlap_range(c, source) else {
            return movement;
        };
        let coords = &self.coords[axis];
        let size = self.size(axis);
        let hits = |index: usize| {
            (b_min..b_max).any(|i| {
                (c_min..c_max).any(|j| {
                    let mut cell = [0; 3];
                    cell[axis] = index;
                    cell[b] = i;
                    cell[c] = j;
                    self.solid(cell)
                })
            })
        };
        if movement > 0.0 {
            let source_max = source[axis + 3];
            let start = find_floor(coords, source_max - EPSILON, 0, size) + 1;
            let first = usize::try_from(start).unwrap_or(0);
            for (index, &coord) in coords.iter().enumerate().take(size).skip(first) {
                let mut distance = coord - source_max;
                if distance >= movement {
                    return movement;
                }
                if distance >= -EPSILON {
                    distance = distance.min(movement);
                }
                if hits(index) {
                    return distance;
                }
            }
            movement
        } else {
            let source_min = source[axis];
            let start = find_floor(coords, source_min + EPSILON, 0, size);
            let mut index = start - 1;
            while index >= 0 {
                let i = usize::try_from(index).unwrap_or(0);
                let mut distance = coords[i + 1] - source_min;
                if distance <= movement {
                    return movement;
                }
                if distance <= EPSILON {
                    distance = distance.max(movement);
                }
                if hits(i) {
                    return distance;
                }
                index -= 1;
            }
            movement
        }
    }

    /// The cell range `[min, max)` of `axis` that `source` overlaps by more than 1e-7.
    fn overlap_range(&self, axis: usize, source: &Aabb) -> Option<(usize, usize)> {
        let coords = &self.coords[axis];
        let size = self.size(axis);
        let floor_min = find_floor(coords, source[axis] + EPSILON, 0, size).max(0);
        let floor_min = usize::try_from(floor_min).unwrap_or(0);
        if floor_min >= size {
            return None;
        }
        let ceil_max = find_floor(
            coords,
            source[axis + 3] - EPSILON,
            isize::try_from(floor_min).unwrap_or(0),
            size,
        ) + 1;
        let ceil_max = usize::try_from(ceil_max).unwrap_or(0).min(size);
        (floor_min < ceil_max).then_some((floor_min, ceil_max))
    }

    /// Whether a solid cell intersects `aabb` by more than 1e-7 on every axis.
    fn intersects(&self, aabb: &Aabb) -> bool {
        let Some((x0, x1)) = self.overlap_range(0, aabb) else {
            return false;
        };
        let Some((y0, y1)) = self.overlap_range(1, aabb) else {
            return false;
        };
        let Some((z0, z1)) = self.overlap_range(2, aabb) else {
            return false;
        };
        (x0..x1).any(|x| (y0..y1).any(|y| (z0..z1).any(|z| self.solid([x, y, z]))))
    }
}

/// Moonrise's `findFloor`: the largest index `i` in `[start, end]` with `values[i] <= value`,
/// or `start − 1` when there is none.
fn find_floor(values: &[f64], value: f64, start: isize, end: usize) -> isize {
    let mut low = start;
    let mut high = isize::try_from(end).unwrap_or(isize::MAX);
    while low <= high {
        let middle = isize::midpoint(low, high);
        let middle_value = values[usize::try_from(middle).unwrap_or(0)];
        if value < middle_value {
            high = middle - 1;
        } else {
            low = middle + 1;
        }
    }
    low - 1
}

/// What a box may collide with: one-box shapes as boxes, the others on their grids.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Colliders {
    /// One-box shapes (absolute).
    pub boxes: Vec<Aabb>,
    /// Every other shape.
    pub voxels: Vec<Voxels>,
}

impl Colliders {
    /// Whether there is nothing to collide with.
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty() && self.voxels.is_empty()
    }

    /// The clipped movement of `source` along `axis`: the box colliders first, then the grids.
    fn collide_axis(&self, axis: usize, source: &Aabb, mut movement: f64) -> f64 {
        for target in &self.boxes {
            movement = collide_box(axis, target, source, movement);
        }
        for target in &self.voxels {
            movement = target.collide(axis, source, movement);
        }
        movement
    }
}

/// Moonrise's `collideX` / `collideY` / `collideZ` of two boxes.
fn collide_box(axis: usize, target: &Aabb, source: &Aabb, movement: f64) -> f64 {
    let (b, c) = others(axis);
    let overlaps =
        |o: usize| (source[o] - target[o + 3]) < -EPSILON && (source[o + 3] - target[o]) > EPSILON;
    if !overlaps(b) || !overlaps(c) {
        return movement;
    }
    if movement >= 0.0 {
        let max_move = target[axis] - source[axis + 3];
        if max_move < -EPSILON {
            return movement;
        }
        max_move.min(movement)
    } else {
        let max_move = target[axis + 3] - source[axis];
        if max_move > EPSILON {
            return movement;
        }
        max_move.max(movement)
    }
}

/// Moonrise's `performCollisions`: Y first, then the lateral axis with the larger magnitude,
/// then the other; the box follows each non-zero result.
pub fn perform_collisions(movement: Vec3, aabb: &Aabb, colliders: &Colliders) -> Vec3 {
    if colliders.is_empty() {
        return movement;
    }
    let mut current = *aabb;
    let (mut x, mut y, mut z) = (movement.x, movement.y, movement.z);
    if y != 0.0 {
        y = colliders.collide_axis(1, &current, y);
        if y != 0.0 {
            current = moved(&current, [0.0, y, 0.0]);
        }
    }
    let x_smaller = x.abs() < z.abs();
    if x_smaller && z != 0.0 {
        z = colliders.collide_axis(2, &current, z);
        if z != 0.0 {
            current = moved(&current, [0.0, 0.0, z]);
        }
    }
    if x != 0.0 {
        x = colliders.collide_axis(0, &current, x);
        if !x_smaller && x != 0.0 {
            current = moved(&current, [x, 0.0, 0.0]);
        }
    }
    if !x_smaller && z != 0.0 {
        z = colliders.collide_axis(2, &current, z);
    }
    Vec3::new(x, y, z)
}

/// Visits every block whose collision shape (with `context`) may touch `area`, with Moonrise's
/// range and outer-ring rules: `visit(pos, state, shape)` gets the non-empty relative shape.
pub fn for_each_block_shape(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    area: &Aabb,
    mut visit: impl FnMut(BlockPos, u16, &[Aabb]),
) {
    let min_y = world.min_y();
    let top = min_y + world.height();
    let min = [
        floor(area[0] - EPSILON) - 1,
        (floor(area[1] - EPSILON) - 1).max(min_y - 1),
        floor(area[2] - EPSILON) - 1,
    ];
    let max = [
        floor(area[3] + EPSILON) + 1,
        (floor(area[4] + EPSILON) + 1).min(top),
        floor(area[5] + EPSILON) + 1,
    ];
    if min[1] > max[1] {
        return;
    }
    let (low_y, high_y) = (min[1].max(min_y), max[1].min(top - 1));
    if low_y > high_y {
        return;
    }
    let behaviour = world.behaviour();
    world.for_each_state(
        BlockPos::new(min[0], low_y, min[2]),
        BlockPos::new(max[0], high_y, max[2]),
        &mut |pos, state| {
            if plank_data::blocks::is_air(state) {
                return;
            }
            let edges = [(pos.x, 0), (pos.y, 1), (pos.z, 2)]
                .iter()
                .filter(|(v, a)| *v == min[*a] || *v == max[*a])
                .count();
            let counted = match edges {
                0 => true,
                1 => has_large_collision_shape(state),
                2 => is_moving_piston(state),
                _ => false,
            };
            if !counted {
                return;
            }
            let shape = behaviour.collision_shape_for(world, state, pos, context);
            if !shape.is_empty() {
                visit(pos, state, &shape);
            }
        },
    );
}

/// `BlockState.hasLargeCollisionShape`: a dynamic shape, or a collision shape reaching outside
/// its cell.
fn has_large_collision_shape(state: u16) -> bool {
    if plank_data::physics::block_of_state(state).is_some_and(|b| b.dynamic_shape) {
        return true;
    }
    super::shapes::default_collision_shape(state)
        .iter()
        .any(|b| b[0] < 0.0 || b[1] < 0.0 || b[2] < 0.0 || b[3] > 1.0 || b[4] > 1.0 || b[5] > 1.0)
}

fn is_moving_piston(state: u16) -> bool {
    plank_data::blocks::block_of_state(state).is_some_and(|b| b.name == "minecraft:moving_piston")
}

/// The colliders of `area` (Moonrise's `getCollisionsForBlocksOrWorldBorder` with the border
/// check): the world border when the box at `position` is inside and close to it, then every
/// block shape intersecting `area`.
pub fn collect_colliders(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    area: &Aabb,
    position: Option<Vec3>,
) -> Colliders {
    let mut colliders = Colliders::default();
    let border = world.world_border();
    if let Some(position) = position
        && border_collides(&border, area, position)
    {
        colliders.voxels.push(Voxels::world_border(&border));
    }
    for_each_block_shape(world, context, area, |pos, _, shape| {
        let offset = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
        if let [single] = shape {
            let absolute = moved(single, offset);
            let hit = if *single == FULL_BLOCK {
                strict_intersects(area, &absolute)
            } else {
                voxel_intersect(area, &absolute)
            };
            if hit {
                colliders.boxes.push(absolute);
            }
        } else {
            let voxels = Voxels::from_boxes(shape, offset);
            if voxels.intersects(area) {
                colliders.voxels.push(voxels);
            }
        }
    });
    colliders
}

/// [`collect_colliders`] plus the entity colliders of the area (M11d SK-V): boats and live
/// shulkers that `context`'s mover may collide with (never its own riders), as their boxes.
fn collect_colliders_with_entities(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    area: &Aabb,
    position: Option<Vec3>,
) -> Colliders {
    let mut colliders = collect_colliders(world, context, area, position);
    colliders
        .boxes
        .extend(crate::entity::collider::collider_boxes(
            world,
            area,
            context.entity,
        ));
    colliders
}

/// `Entity.collide(movement)` for a box (Moonrise's form): the part of `movement` the box can
/// travel, stepping up by at most `max_up_step` when it collides sideways on the ground
/// (`on_ground`: the entity was on the ground before the move).
pub fn collide_entity(
    world: &dyn BlockWorld,
    aabb: &Aabb,
    movement: Vec3,
    context: &CollisionContext,
    max_up_step: f32,
    on_ground: bool,
) -> Vec3 {
    let (x_zero, y_zero, z_zero) = (movement.x == 0.0, movement.y == 0.0, movement.z == 0.0);
    if x_zero && y_zero && z_zero {
        return movement;
    }
    let position = bottom_centre(aabb);
    let initial = if x_zero && z_zero {
        if movement.y < 0.0 {
            normalised([
                aabb[0],
                aabb[1] + movement.y,
                aabb[2],
                aabb[3],
                aabb[1],
                aabb[5],
            ])
        } else {
            normalised([
                aabb[0],
                aabb[4],
                aabb[2],
                aabb[3],
                aabb[4] + movement.y,
                aabb[5],
            ])
        }
    } else {
        expand_towards(aabb, movement)
    };
    // No entity collides with another in M10 (static boats and minecarts do not, §5); M11d
    // SK-V adds the entity colliders (boats and live shulkers, never the mover's riders).
    let colliders = collect_colliders_with_entities(world, context, &initial, Some(position));
    let collided = perform_collisions(movement, aabb, &colliders);

    let collided_x = collided.x != movement.x;
    let collided_y = collided.y != movement.y;
    let collided_z = collided.z != movement.z;
    let collided_down = collided_y && movement.y < 0.0;
    let step_height = f64::from(max_up_step);
    if (!collided_down && !on_ground) || (!collided_x && !collided_z) || step_height <= 0.0 {
        return collided;
    }
    let grounded = if collided_down {
        moved(aabb, [0.0, collided.y, 0.0])
    } else {
        *aabb
    };
    let mut retrieval = expand_towards(&grounded, Vec3::new(movement.x, step_height, movement.z));
    if !collided_down {
        retrieval = expand_towards(&retrieval, Vec3::new(0.0, f64::from(-1.0e-5_f32), 0.0));
    }
    let step_colliders =
        collect_colliders_with_entities(world, context, &retrieval, Some(position));
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla compares the step heights as floats"
    )]
    let skip = collided.y as f32;
    for step in step_heights(&grounded, &step_colliders, max_up_step, skip) {
        let result = perform_collisions(
            Vec3::new(movement.x, f64::from(step), movement.z),
            &grounded,
            &step_colliders,
        );
        if lateral_sqr(result) > lateral_sqr(collided) {
            return Vec3::new(result.x, result.y + (grounded[1] - aabb[1]), result.z);
        }
    }
    collided
}

/// `Entity.collide(movement)` for a box that was not on the ground: see [`collide_entity`].
pub fn collide(
    world: &dyn BlockWorld,
    aabb: &Aabb,
    movement: Vec3,
    context: &CollisionContext,
    max_up_step: f32,
) -> Vec3 {
    collide_entity(world, aabb, movement, context, max_up_step, false)
}

/// Moonrise's `calculateStepHeights`: every Y bound of the colliders between the box bottom
/// and `step_height` above it except `skip`, ascending.
fn step_heights(aabb: &Aabb, colliders: &Colliders, step_height: f32, skip: f32) -> Vec<f32> {
    let mut steps: Vec<f32> = Vec::new();
    let mut add = |step: f32| {
        if !steps.iter().any(|s| s.to_bits() == step.to_bits()) {
            steps.push(step);
        }
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "vanilla's step heights are floats"
    )]
    let relative = |y: f64| (y - aabb[1]) as f32;
    for voxels in &colliders.voxels {
        for &y in &voxels.coords[1] {
            let step = relative(y);
            if step > step_height {
                break;
            }
            if step < 0.0 || step == skip {
                continue;
            }
            add(step);
        }
    }
    for target in &colliders.boxes {
        for step in [relative(target[1]), relative(target[4])] {
            if !(step < 0.0) && step != skip && !(step > step_height) {
                add(step);
            }
        }
    }
    steps.sort_by(f32::total_cmp);
    steps
}

/// `Level.noCollision(entity, box)`: whether `aabb` intersects no block collision shape (and
/// not the world border).
pub fn no_collision(world: &dyn BlockWorld, aabb: &Aabb, context: &CollisionContext) -> bool {
    no_border_collision(world, aabb, bottom_centre(aabb))
        && no_block_collision(world, aabb, context)
}

/// `Level.noBlockCollision(entity, box)`: whether `aabb` intersects no block collision shape
/// (the world border is not a block collision).
pub fn no_block_collision(world: &dyn BlockWorld, aabb: &Aabb, context: &CollisionContext) -> bool {
    let mut free = true;
    for_each_block_shape(world, context, aabb, |pos, _, shape| {
        if !free {
            return;
        }
        let offset = [f64::from(pos.x), f64::from(pos.y), f64::from(pos.z)];
        let hit = if let [single] = shape {
            let absolute = moved(single, offset);
            if *single == FULL_BLOCK {
                strict_intersects(aabb, &absolute)
            } else {
                voxel_intersect(aabb, &absolute)
            }
        } else {
            Voxels::from_boxes(shape, offset).intersects(aabb)
        };
        free = !hit;
    });
    free
}

/// `Level.noBorderCollision(entity, box)` (26.4): whether the world border's shape misses
/// `aabb` for an entity at `position`.
pub fn no_border_collision(world: &dyn BlockWorld, aabb: &Aabb, position: Vec3) -> bool {
    let border = world.world_border();
    !(border_collides(&border, aabb, position) && Voxels::world_border(&border).intersects(aabb))
}

/// `CollisionGetter.findFreePosition` (Moonrise's form): the point of `allowed` (the allowed
/// centres) nearest to `preferred` where a box of `size` touches no block collision box,
/// `None` when there is none.
pub fn find_free_position(
    world: &dyn BlockWorld,
    context: &CollisionContext,
    allowed: &Aabb,
    preferred: Vec3,
    size: [f64; 3],
) -> Option<Vec3> {
    if (0..3).any(|a| allowed[a + 3] - allowed[a] <= 0.0) {
        return None;
    }
    let half = size.map(|s| s * 0.5);
    let volume = inflate(allowed, half);
    let colliders = collect_colliders(world, context, &volume, Some(bottom_centre(&volume)));
    let border = world.world_border();
    let (border_min_x, border_max_x) = (border.get_min_x(), border.get_max_x());
    let (border_min_z, border_max_z) = (border.get_min_z(), border.get_max_z());
    let within_border = |b: &Aabb| {
        b[0] >= border_min_x && b[3] <= border_max_x && b[2] >= border_min_z && b[5] <= border_max_z
    };
    let mut blocked: Vec<Aabb> = colliders
        .boxes
        .iter()
        .chain(colliders.voxels.iter().flat_map(|v| v.boxes.iter()))
        .filter(|b| within_border(b))
        .map(|b| inflate(b, half))
        .collect();
    blocked.retain(|b| (0..3).all(|a| b[a] < allowed[a + 3] && b[a + 3] > allowed[a]));
    // The free cells of `allowed` minus the blocked boxes, on their common grid.
    let coords = [0, 1, 2].map(|axis| {
        let mut values = vec![allowed[axis], allowed[axis + 3]];
        for b in &blocked {
            for v in [b[axis], b[axis + 3]] {
                if v > allowed[axis] && v < allowed[axis + 3] {
                    values.push(v);
                }
            }
        }
        values.sort_by(f64::total_cmp);
        values.dedup();
        values
    });
    let point = [preferred.x, preferred.y, preferred.z];
    let mut best: Option<(f64, [f64; 3])> = None;
    for x in 0..coords[0].len() - 1 {
        for y in 0..coords[1].len() - 1 {
            for z in 0..coords[2].len() - 1 {
                let cell = [
                    [coords[0][x], coords[0][x + 1]],
                    [coords[1][y], coords[1][y + 1]],
                    [coords[2][z], coords[2][z + 1]],
                ];
                let centre = cell.map(|c| f64::midpoint(c[0], c[1]));
                let covered = blocked
                    .iter()
                    .any(|b| (0..3).all(|a| b[a] < centre[a] && centre[a] < b[a + 3]));
                if covered {
                    continue;
                }
                let nearest = [0, 1, 2].map(|a| point[a].clamp(cell[a][0], cell[a][1]));
                let distance = (0..3).map(|a| (nearest[a] - point[a]).powi(2)).sum::<f64>();
                if best.is_none_or(|(d, _)| distance < d) {
                    best = Some((distance, nearest));
                }
            }
        }
    }
    best.map(|(_, p)| Vec3::new(p[0], p[1], p[2]))
}

/// `Entity.fudgePositionAfterSizeChange(previousDimensions)`: moves `entity` (already
/// at its new size) to the free position nearest its old centre (its position plus
/// half the previous height) within the size growth, and resets the position from
/// the found centre, so a mob growing beside a wall does not start inside it — and
/// one growing in the open drops by half the height growth. When both dimensions
/// grew and no free position exists at the new height, the search retries at the
/// old height on the centre plane. Whether it moved.
pub fn fudge_position_after_size_change(
    world: &dyn BlockWorld,
    entity: &mut crate::entity::Entity,
    previous_width: f32,
    previous_height: f32,
) -> bool {
    let (new_width64, new_height64) = (f64::from(entity.base.width), f64::from(entity.base.height));
    let (prev_width64, prev_height64) = (f64::from(previous_width), f64::from(previous_height));
    let context = CollisionContext::of_entity(
        crate::entity::EntityRef::Stored(entity.base.id),
        &entity.base,
        false,
    );
    let centre = Vec3::new(
        entity.base.pos.x,
        entity.base.pos.y + prev_height64 / 2.0,
        entity.base.pos.z,
    );
    // The deltas are f32 differences (the source's `Math.max(0.0F, new - previous)`)
    // widened to f64 for the epsilon addition.
    let width_delta = f64::from((entity.base.width - previous_width).max(0.0)) + 1.0e-6;
    let height_delta = f64::from((entity.base.height - previous_height).max(0.0)) + 1.0e-6;
    let allowed = |dx: f64, dy: f64| -> Aabb {
        [
            centre.x - dx / 2.0,
            centre.y - dy / 2.0,
            centre.z - dx / 2.0,
            centre.x + dx / 2.0,
            centre.y + dy / 2.0,
            centre.z + dx / 2.0,
        ]
    };
    if let Some(free) = find_free_position(
        world,
        &context,
        &allowed(width_delta, height_delta),
        centre,
        [new_width64, new_height64, new_width64],
    ) {
        entity.base.pos = Vec3::new(free.x, free.y - new_height64 / 2.0, free.z);
        return true;
    }
    if new_width64 > prev_width64
        && new_height64 > prev_height64
        && let Some(free) = find_free_position(
            world,
            &context,
            &allowed(width_delta, 1.0e-6),
            centre,
            [new_width64, prev_height64, new_width64],
        )
    {
        entity.base.pos = Vec3::new(free.x, free.y - prev_height64 / 2.0 + 1.0e-6, free.z);
        return true;
    }
    false
}

/// Paper's `COLLISION_FLAG_CHECK_BORDER` part of `hasNewCollision`: whether `new_box`
/// meets the world border's collision shape (everything outside the border column, for a
/// box inside and close to the border) and `old_box` did not meet it.
pub fn has_new_border_collision(world: &dyn BlockWorld, old_box: &Aabb, new_box: &Aabb) -> bool {
    let border = world.world_border();
    let border_voxels = Voxels::world_border(&border);
    let hits = |aabb: &Aabb| {
        border_collides(&border, aabb, bottom_centre(aabb)) && border_voxels.intersects(aabb)
    };
    hits(new_box) && !hits(old_box)
}

/// Moonrise's border test: `area` reaches past the border (by more than 1e-7) and the entity
/// at `position` is inside and close to it (`WorldBorder.isInsideCloseToBorder`).
fn border_collides(border: &WorldBorder, area: &Aabb, position: Vec3) -> bool {
    let (min_x, max_x) = (border.get_min_x(), border.get_max_x());
    let (min_z, max_z) = (border.get_min_z(), border.get_max_z());
    let reaches = (min_x - area[0]) > EPSILON
        || (max_x - area[3]) < -EPSILON
        || (min_z - area[2]) > EPSILON
        || (max_z - area[5]) < -EPSILON;
    if !reaches {
        return false;
    }
    let size = (area[3] - area[0])
        .abs()
        .max((area[5] - area[2]).abs())
        .max(1.0);
    let distance = (position.x - min_x)
        .min(max_x - position.x)
        .min(position.z - min_z)
        .min(max_z - position.z);
    distance < size * 2.0
        && position.x >= min_x - size
        && position.x < max_x + size
        && position.z >= min_z - size
        && position.z < max_z + size
}

/// Moonrise's `voxelShapeIntersect`: the boxes overlap by more than 1e-7 on every axis.
pub fn voxel_intersect(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|o| (a[o] - b[o + 3]) < -EPSILON && (a[o + 3] - b[o]) > EPSILON)
}

/// `AABB.intersects`: the boxes overlap on every axis (strictly).
pub fn strict_intersects(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|o| a[o] < b[o + 3] && a[o + 3] > b[o])
}

/// `AABB.expandTowards(v)`.
pub fn expand_towards(aabb: &Aabb, v: Vec3) -> Aabb {
    [
        aabb[0] + v.x.min(0.0),
        aabb[1] + v.y.min(0.0),
        aabb[2] + v.z.min(0.0),
        aabb[3] + v.x.max(0.0),
        aabb[4] + v.y.max(0.0),
        aabb[5] + v.z.max(0.0),
    ]
}

/// `AABB.inflate(x, y, z)`.
pub fn inflate(aabb: &Aabb, by: [f64; 3]) -> Aabb {
    [
        aabb[0] - by[0],
        aabb[1] - by[1],
        aabb[2] - by[2],
        aabb[3] + by[0],
        aabb[4] + by[1],
        aabb[5] + by[2],
    ]
}

/// `AABB.move(d)`.
pub fn moved(aabb: &Aabb, d: [f64; 3]) -> Aabb {
    [
        aabb[0] + d[0],
        aabb[1] + d[1],
        aabb[2] + d[2],
        aabb[3] + d[0],
        aabb[4] + d[1],
        aabb[5] + d[2],
    ]
}

/// The `AABB` constructor's ordering of the corners.
fn normalised(b: Aabb) -> Aabb {
    [
        b[0].min(b[3]),
        b[1].min(b[4]),
        b[2].min(b[5]),
        b[0].max(b[3]),
        b[1].max(b[4]),
        b[2].max(b[5]),
    ]
}

fn bottom_centre(aabb: &Aabb) -> Vec3 {
    Vec3::new(
        f64::midpoint(aabb[0], aabb[3]),
        aabb[1],
        f64::midpoint(aabb[2], aabb[5]),
    )
}

fn lateral_sqr(v: Vec3) -> f64 {
    v.x * v.x + v.z * v.z
}

/// The two axes other than `axis`.
const fn others(axis: usize) -> (usize, usize) {
    match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    }
}

/// `Mth.floor`, saturating like Java.
#[allow(
    clippy::cast_possible_truncation,
    reason = "saturating, like Java's Mth.floor"
)]
pub(crate) fn floor(value: f64) -> i32 {
    value.floor() as i32
}
