//! Nether portal destinations (M12, package Q2): vanilla's `PortalForcer` with Paper's
//! changes, `BlockUtil.getLargestRectangleAround`, `PortalShape.getRelativePosition` and
//! `findCollisionFreePosition`, and the exit transition of `NetherPortalBlock`.
//!
//! **Search** ([`find_closest_portal`]): among the `nether_portal` points of interest within
//! the square of radius 16 (into the nether) or 128 (into the overworld) around the scaled
//! position, inside the world border, the one closest by squared block distance, then lowest,
//! the first of equally close ones winning. The level keeps the points in memory and hands
//! them over in Paper's search order, which only walks the sections within the radius of the
//! scaled y (`game::portal` in the application).
//!
//! **Creation** ([`create_portal`]): the columns of a 16-block spiral around the scaled
//! position (east, then south) whose block and next block along the portal's direction are
//! inside the border are searched from `min(motion-blocking height, top placeable y)` down. At
//! a replaceable block (`canBeReplaced` with no fluid) the run of replaceable blocks below is
//! followed down; when 4 blocks fit above the run's bottom and the run is 1 or 2 long, or at
//! least 3, the frame is tried there: every block of the 4 by 5 frame plane below the bottom
//! row must be solid and every other one replaceable (Paper: and destroyable). A column of a
//! chunk the level had not loaded reads the level's bottom as its height (`Level.getHeight`),
//! and every block read loads its chunk (M12 Q3). A spot whose two
//! side planes (one block to either side) also fit is a full spot; the closest full spot wins,
//! else the closest partial one. Without any spot the frame goes at the scaled position
//! clamped to y in `[max(min y + 1, 70), top placeable y − 9]` (no portal when that range is
//! empty) and clamped into the border, on a 2 by 3 obsidian floor with air above it. The frame
//! is obsidian; the 2 by 3 inside becomes portal blocks along the source portal's axis (flags
//! 18). Paper captures the writes and places them afterwards in capture order, a position
//! written twice moving to its last write; the portal blocks therefore go last.
//!
//! **Exit** ([`exit_position`]): the destination rectangle's bottom-left corner plus the
//! entity's relative position in the source portal ([`relative_position`]) scaled to the
//! destination's size, then moved to the nearest spot where the entity's box fits
//! ([`collision_free_position`]). The yaw turns by 90 degrees when the two portals' axes
//! differ.

use plank_data::shapes::Aabb;
use std::collections::HashSet;

use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::{is_portal, portal_default};
use crate::blocks::families::state::{Axis, fluid_empty, get, is_solid, replaceable, with};
use crate::entity::physics::collide::find_free_position;
use crate::entity::physics::shapes::CollisionContext;
use crate::util::mth::{cos, sin};
use crate::world::BlockWorld;
use crate::world::explosion::is_destroyable_in;
use crate::world::flags::UpdateFlags;

/// `PortalForcer.TICKET_RADIUS`: the radius of a portal ticket.
pub const TICKET_RADIUS: i32 = 3;
/// The search radius into the nether (Paper's 128 scaled by the nether's 8).
pub const NETHER_SEARCH_RADIUS: i32 = 16;
/// The search radius into the overworld.
pub const OVERWORLD_SEARCH_RADIUS: i32 = 128;
/// The creation radius (`portal-create-radius`).
pub const CREATE_RADIUS: i32 = 16;
/// The largest rectangle's limit along each axis.
pub const RECTANGLE_LIMIT: i32 = 21;
/// Half the default world border (`WorldBorder.getMaxX()` of a 59,999,968-wide border).
pub const BORDER: f64 = 29_999_984.0;

/// `BlockUtil.FoundRectangle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundRectangle {
    /// The corner with the smallest coordinates.
    pub min_corner: BlockPos,
    /// The size along the first axis.
    pub axis1_size: i32,
    /// The size along the second axis.
    pub axis2_size: i32,
}

/// One block along `axis`.
const fn step(axis: Axis) -> (i32, i32, i32) {
    match axis {
        Axis::X => (1, 0, 0),
        Axis::Y => (0, 1, 0),
        Axis::Z => (0, 0, 1),
    }
}

/// `pos` moved `k` blocks along `s`.
const fn add(pos: BlockPos, s: (i32, i32, i32), k: i32) -> BlockPos {
    BlockPos::new(pos.x + s.0 * k, pos.y + s.1 * k, pos.z + s.2 * k)
}

/// The coordinate of `pos` on `axis`.
const fn coordinate(pos: BlockPos, axis: Axis) -> i32 {
    match axis {
        Axis::X => pos.x,
        Axis::Y => pos.y,
        Axis::Z => pos.z,
    }
}

/// The component of `v` on `axis`.
const fn component(v: Vec3, axis: Axis) -> f64 {
    match axis {
        Axis::X => v.x,
        Axis::Y => v.y,
        Axis::Z => v.z,
    }
}

/// `WorldBorder.isWithinBounds(x, z)` of `border`.
pub fn within_border(border: &crate::world::WorldBorder, x: f64, z: f64) -> bool {
    border.is_within_bounds(x, z)
}

/// `WorldBorder.isWithinBounds(BlockPos)` of `border`.
fn block_within_border(border: &crate::world::WorldBorder, pos: BlockPos) -> bool {
    within_border(border, f64::from(pos.x), f64::from(pos.z))
}

/// `WorldBorder.clampToBounds(x, y, z)` of `border`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.floor of clamped values"
)]
pub fn clamp_to_border(border: &crate::world::WorldBorder, x: f64, y: f64, z: f64) -> BlockPos {
    border.clamp_to_bounds(x, y, z)
}

/// `BlockUtil.getLargestRectangleAround(center, axis1, limit1, axis2, limit2, test)`.
pub fn largest_rectangle_around(
    center: BlockPos,
    axis1: Axis,
    limit1: i32,
    axis2: Axis,
    limit2: i32,
    test: &dyn Fn(BlockPos) -> bool,
) -> FoundRectangle {
    let (s1, s2) = (step(axis1), step(axis2));
    let limit = |start: BlockPos, s: (i32, i32, i32), sign: i32, bound: i32| {
        let mut max = 0;
        let mut pos = start;
        while max < bound {
            pos = add(pos, s, sign);
            if !test(pos) {
                break;
            }
            max += 1;
        }
        max
    };
    let negative1 = limit(center, s1, -1, limit1);
    let positive1 = limit(center, s1, 1, limit1);
    let centre1 = negative1;
    let len = usize::try_from(negative1 + 1 + positive1).unwrap_or(1);
    let index = |i: i32| usize::try_from(i).unwrap_or(0);
    let mut bounds = vec![(0, 0); len];
    bounds[index(centre1)] = (limit(center, s2, -1, limit2), limit(center, s2, 1, limit2));
    let centre2 = bounds[index(centre1)].0;
    for i in 1..=negative1 {
        let last = bounds[index(centre1 - (i - 1))];
        let start = add(center, s1, -i);
        bounds[index(centre1 - i)] = (limit(start, s2, -1, last.0), limit(start, s2, 1, last.1));
    }
    for i in 1..=positive1 {
        let last = bounds[index(centre1 + i - 1)];
        let start = add(center, s1, i);
        bounds[index(centre1 + i)] = (limit(start, s2, -1, last.0), limit(start, s2, 1, last.1));
    }
    let (mut min1, mut min2, mut size1, mut size2) = (0, 0, 0, 0);
    let mut columns = vec![0; len];
    for i2 in (0..=centre2).rev() {
        for (column, &(low, high)) in columns.iter_mut().zip(&bounds) {
            let (min, max) = (centre2 - low, centre2 + high);
            *column = if (min..=max).contains(&i2) {
                max + 1 - i2
            } else {
                0
            };
        }
        let ((start, end), height) = max_rectangle_location(&columns);
        let new1 = 1 + end - start;
        if new1 * height > size1 * size2 {
            min1 = start;
            min2 = i2;
            size1 = new1;
            size2 = height;
        }
    }
    FoundRectangle {
        min_corner: add(add(center, s1, min1 - centre1), s2, min2 - centre2),
        axis1_size: size1,
        axis2_size: size2,
    }
}

/// `BlockUtil.getMaxRectangleLocation`: the largest rectangle under a histogram, as its
/// column bounds (inclusive) and height.
fn max_rectangle_location(columns: &[i32]) -> ((i32, i32), i32) {
    let (mut max_start, mut max_end, mut max_height) = (0_i32, 0_i32, 0_i32);
    let mut stack: Vec<usize> = vec![0];
    let at = |i: usize| columns.get(i).copied().unwrap_or(0);
    for column in 1..=columns.len() {
        let height = at(column);
        while let Some(&top) = stack.last() {
            let top_height = at(top);
            if height >= top_height {
                stack.push(column);
                break;
            }
            stack.pop();
            let start = stack.last().map_or(0, |&t| t + 1);
            let (column_i, start_i) = (
                i32::try_from(column).unwrap_or(i32::MAX),
                i32::try_from(start).unwrap_or(0),
            );
            if top_height * (column_i - start_i) > max_height * (max_end - max_start) {
                max_end = column_i;
                max_start = start_i;
                max_height = top_height;
            }
        }
        if stack.is_empty() {
            stack.push(column);
        }
    }
    ((max_start, max_end - 1), max_height)
}

/// The rectangle of portal blocks equal to the one at `pos` around it, along the portal's
/// axis and up (vanilla's rectangle around an entry or exit portal).
pub fn portal_rectangle(world: &dyn BlockWorld, pos: BlockPos) -> (FoundRectangle, Axis) {
    let state = world.state(pos);
    let axis = portal_axis(state).unwrap_or(Axis::X);
    let rectangle =
        largest_rectangle_around(pos, axis, RECTANGLE_LIMIT, Axis::Y, RECTANGLE_LIMIT, &|p| {
            world.state(p) == state
        });
    (rectangle, axis)
}

/// The `axis` of a nether portal state (`HORIZONTAL_AXIS`), `None` for any other block.
pub fn portal_axis(state: u16) -> Option<Axis> {
    if !is_portal(state) {
        return None;
    }
    Some(if get(state, "axis") == Some("z") {
        Axis::Z
    } else {
        Axis::X
    })
}

/// `PortalShape.getRelativePosition`: where `pos` lies in `rectangle` along `axis` (right,
/// up: 0 to 1) and how far in front of its middle (forward), for a box `width` by `height`.
pub fn relative_position(
    rectangle: FoundRectangle,
    axis: Axis,
    pos: Vec3,
    width: f32,
    height: f32,
) -> Vec3 {
    // Free spans first (rectangle size minus the entity's), then the right share with
    // its half-width start, the up share, and the forward offset from the middle of
    // the corner cell on the opposite axis; divisions and clamps keep their order.
    let side_slack = f64::from(rectangle.axis1_size) - f64::from(width);
    let rise_slack = f64::from(rectangle.axis2_size) - f64::from(height);
    let corner = rectangle.min_corner;
    let along_start = f64::from(coordinate(corner, axis)) + f64::from(width) / 2.0;
    let along = clamped_share(component(pos, axis), along_start, side_slack, 0.5);
    let heightwise = clamped_share(pos.y, f64::from(corner.y), rise_slack, 0.0);
    let front_axis = if axis == Axis::X { Axis::Z } else { Axis::X };
    let front = component(pos, front_axis) - (f64::from(coordinate(corner, front_axis)) + 0.5);
    Vec3::new(along, heightwise, front)
}

/// The share of `value` past `start` within the free span, clamped to 0..1 (or `fallback` with no free span).
fn clamped_share(value: f64, start: f64, free: f64, fallback: f64) -> f64 {
    if free > 0.0 {
        ((value - start) / free).clamp(0.0, 1.0)
    } else {
        fallback
    }
}

/// The relative position an entity keeps from its entry block `entry` (vanilla's
/// `getDimensionTransitionFromExit` source half): along the portal's axis in its rectangle,
/// or `(0.5, 0, 0)` along X when `entry` is not a nether portal. Returns the axis too.
pub fn entry_offset(
    world: &dyn BlockWorld,
    entry: BlockPos,
    pos: Vec3,
    width: f32,
    height: f32,
) -> (Axis, Vec3) {
    if portal_axis(world.state(entry)).is_none() {
        return (Axis::X, Vec3::new(0.5, 0.0, 0.0));
    }
    let (rectangle, axis) = portal_rectangle(world, entry);
    (axis, relative_position(rectangle, axis, pos, width, height))
}

/// `PortalForcer.findClosestPortalPosition` over the level's points of interest
/// `candidates` (see the module documentation). The first of equally close candidates wins.
pub fn find_closest_portal(
    border: &crate::world::WorldBorder,
    candidates: impl IntoIterator<Item = BlockPos>,
    approximate: BlockPos,
    radius: i32,
    ceiling: Option<i32>,
) -> Option<BlockPos> {
    let mut best: Option<(i64, i32, BlockPos)> = None;
    for pos in candidates {
        // Paper's ceiling filter: a candidate at or above the nether ceiling height is
        // never an exit (`ceiling` is the destination nether's setting, else `None`).
        if (pos.x - approximate.x).abs() > radius
            || (pos.z - approximate.z).abs() > radius
            || !block_within_border(border, pos)
            || ceiling.is_some_and(|height| pos.y >= height)
        {
            continue;
        }
        let d = |a: i32, b: i32| i64::from(a) - i64::from(b);
        let distance = d(pos.x, approximate.x).pow(2)
            + d(pos.y, approximate.y).pow(2)
            + d(pos.z, approximate.z).pow(2);
        if best.is_none_or(|(bd, by, _)| (distance, pos.y) < (bd, by)) {
            best = Some((distance, pos.y, pos));
        }
    }
    best.map(|(_, _, pos)| pos)
}

/// `BlockPos.spiralAround(center, radius, first, second)` on the horizontal plane:
/// the centre, then a square spiral starting towards `first` and turning towards `second`.
pub fn spiral_around(
    center: BlockPos,
    radius: i32,
    first: (i32, i32),
    second: (i32, i32),
) -> Vec<BlockPos> {
    let directions = [first, second, (-first.0, -first.1), (-second.0, -second.1)];
    let mut last = BlockPos::new(center.x + second.0, center.y, center.z + second.1);
    let legs = 4 * radius;
    let (mut leg, mut leg_size, mut leg_index) = (-1_i32, 0, 0);
    let mut out = Vec::new();
    loop {
        let (dx, dz) = directions[usize::try_from((leg + 4) % 4).unwrap_or(0)];
        last = BlockPos::new(last.x + dx, last.y, last.z + dz);
        if leg_index >= leg_size {
            if leg >= legs {
                break;
            }
            leg += 1;
            leg_index = 0;
            leg_size = leg / 2 + 1;
        }
        leg_index += 1;
        out.push(last);
    }
    out
}

/// `PortalForcer.canPortalReplaceBlock` with Paper's destroyable check folded in where
/// vanilla's frame test runs it.
fn can_replace(world: &dyn BlockWorld, pos: BlockPos) -> bool {
    let state = world.state(pos);
    replaceable(state) && fluid_empty(state)
}

/// `PortalForcer.canHostFrame(origin, direction, offset)` with Paper's destroyable check; each
/// block read loads its chunk (`loaded`).
fn can_host_frame(
    world: &dyn BlockWorld,
    origin: BlockPos,
    (direction, clockwise): ((i32, i32), (i32, i32)),
    offset: i32,
    loaded: &mut HashSet<ChunkPos>,
) -> bool {
    // Columns first, bottom to top; the first failing cell ends the walk, so later cells
    // load no chunk.
    (-1..3)
        .flat_map(|along| (-1..4).map(move |up| (along, up)))
        .all(|(along, up)| {
            let cell = BlockPos::new(
                origin.x + direction.0 * along + clockwise.0 * offset,
                origin.y + up,
                origin.z + direction.1 * along + clockwise.1 * offset,
            );
            loaded.insert(cell.chunk());
            let found = world.state(cell);
            is_destroyable_in(world, found)
                && if up < 0 {
                    is_solid(found)
                } else {
                    can_replace(world, cell)
                }
        })
}

/// Paper's `BlockStateListPopulator`: writes kept in order, a position written again moving
/// to the end with its last state.
#[derive(Debug, Default)]
pub struct CapturedWrites {
    writes: Vec<(BlockPos, u16, UpdateFlags)>,
}

impl CapturedWrites {
    /// Captures a write.
    pub fn set(&mut self, pos: BlockPos, state: u16, flags: UpdateFlags) {
        self.writes.retain(|(p, _, _)| *p != pos);
        self.writes.push((pos, state, flags));
    }

    /// The captured writes, in placement order.
    pub fn writes(&self) -> &[(BlockPos, u16, UpdateFlags)] {
        &self.writes
    }

    /// `placeBlocks`: every write, in order.
    pub fn place(&self, world: &mut dyn BlockWorld) {
        for &(pos, state, flags) in &self.writes {
            world.set_block_default(pos, state, flags);
        }
    }
}

/// The search half of `createPortal` (see the module documentation): the closest full spot,
/// else the closest partial one. Distances are squared block distances to `origin`.
fn find_spot(
    view: &dyn BlockWorld,
    origin: BlockPos,
    radius: i32,
    frame: ((i32, i32), (i32, i32)),
    max_placeable: i32,
    loaded: &mut HashSet<ChunkPos>,
) -> Option<BlockPos> {
    let direction = frame.0;
    let min_y = view.min_y();
    let border = view.world_border();
    let mut full: Option<(i64, BlockPos)> = None;
    let mut partial: Option<(i64, BlockPos)> = None;
    let replace = |pos: BlockPos, loaded: &mut HashSet<ChunkPos>| {
        loaded.insert(pos.chunk());
        can_replace(view, pos)
    };
    for column in spiral_around(origin, radius, (1, 0), (0, 1)) {
        // `Level.getHeight`: the level's bottom for a chunk that is not loaded yet.
        let surface = if loaded.contains(&column.chunk()) {
            crate::world::weather::motion_blocking_height(view, column.x, column.z)
        } else {
            min_y
        };
        let height = max_placeable.min(surface);
        let next = BlockPos::new(column.x + direction.0, column.y, column.z + direction.1);
        if !block_within_border(&border, column) || !block_within_border(&border, next) {
            continue;
        }
        let mut y = height;
        while y >= min_y {
            if replace(BlockPos::new(column.x, y, column.z), loaded) {
                let first_empty = y;
                while y > min_y && replace(BlockPos::new(column.x, y - 1, column.z), loaded) {
                    y -= 1;
                }
                let delta = first_empty - y;
                let spot = BlockPos::new(column.x, y, column.z);
                if y + 4 <= max_placeable
                    && (delta <= 0 || delta >= 3)
                    && can_host_frame(view, spot, frame, 0, loaded)
                {
                    let distance = i64::from(origin.x - spot.x).pow(2)
                        + i64::from(origin.y - spot.y).pow(2)
                        + i64::from(origin.z - spot.z).pow(2);
                    if can_host_frame(view, spot, frame, -1, loaded)
                        && can_host_frame(view, spot, frame, 1, loaded)
                        && full.is_none_or(|(best, _)| best > distance)
                    {
                        full = Some((distance, spot));
                    }
                    if full.is_none() && partial.is_none_or(|(best, _)| best > distance) {
                        partial = Some((distance, spot));
                    }
                }
            }
            y -= 1;
        }
    }
    full.or(partial).map(|(_, spot)| spot)
}

/// `PortalForcer.createPortal(origin, axis)` with Paper's capture (see the module
/// documentation). `logical_height` is the dimension's; the chunks within `radius + 3`
/// blocks of `origin` must be readable. `loaded` holds the chunks the level had loaded when
/// the creation began (`Level.hasChunk`): a column of any other chunk reads the level's bottom
/// as its height, and every block read adds its chunk, as vanilla's synchronous loads do.
#[allow(
    clippy::cast_precision_loss,
    reason = "squared block distances are small"
)]
#[allow(clippy::implicit_hasher, reason = "a small set the caller builds")]
pub fn create_portal(
    world: &mut dyn BlockWorld,
    origin: BlockPos,
    axis: Axis,
    radius: i32,
    logical_height: i32,
    loaded: &mut HashSet<ChunkPos>,
) -> Option<FoundRectangle> {
    let direction = if axis == Axis::X { (1, 0) } else { (0, 1) };
    // `getClockWise`: east turns south, south turns west.
    let clockwise = if axis == Axis::X { (0, 1) } else { (-1, 0) };
    let min_y = world.min_y();
    let max_y = min_y + world.height() - 1;
    let mut max_placeable = max_y.min(min_y + logical_height - 1);
    // Paper's ceiling cap: in the nether the placeable height stops one below the
    // configured ceiling height.
    let environment = world.context_ref().environment;
    if environment.dimension == "minecraft:the_nether"
        && let Some(height) = environment.nether_ceiling_void_damage_height
    {
        max_placeable = max_placeable.min(height - 1);
    }
    let full = find_spot(
        world.as_dyn(),
        origin,
        radius,
        (direction, clockwise),
        max_placeable,
        loaded,
    );
    let obsidian = plank_data::default_state!("minecraft:obsidian").unwrap_or(0);
    let air = 0;
    let mut captured = CapturedWrites::default();
    let corner = if let Some(corner) = full {
        corner
    } else {
        let min_start = (min_y + 1).max(70);
        let max_start = max_placeable - 9;
        if max_start < min_start {
            return None;
        }
        let corner = BlockPos::new(
            origin.x - direction.0,
            origin.y.clamp(min_start, max_start),
            origin.z - direction.1,
        );
        let corner = clamp_to_border(
            &world.world_border(),
            f64::from(corner.x),
            f64::from(corner.y),
            f64::from(corner.z),
        );
        for side in -1..2 {
            for width in 0..2 {
                for height in -1..3 {
                    let pos = BlockPos::new(
                        corner.x + width * direction.0 + side * clockwise.0,
                        corner.y + height,
                        corner.z + width * direction.1 + side * clockwise.1,
                    );
                    let block = if height < 0 { obsidian } else { air };
                    captured.set(pos, block, UpdateFlags::ALL);
                }
            }
        }
        corner
    };
    for width in -1..3 {
        for height in -1..4 {
            if width == -1 || width == 2 || height == -1 || height == 3 {
                let pos = BlockPos::new(
                    corner.x + width * direction.0,
                    corner.y + height,
                    corner.z + width * direction.1,
                );
                captured.set(pos, obsidian, UpdateFlags::ALL);
            }
        }
    }
    let portal = with(portal_default(), "axis", axis.name());
    for width in 0..2 {
        for height in 0..3 {
            let pos = BlockPos::new(
                corner.x + width * direction.0,
                corner.y + height,
                corner.z + width * direction.1,
            );
            captured.set(pos, portal, super::PORTAL_FLAGS);
        }
    }
    captured.place(world);
    Some(FoundRectangle {
        min_corner: corner,
        axis1_size: 2,
        axis2_size: 3,
    })
}

/// A destination in the new level: where the entity goes and the yaw it turns by.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PortalExit {
    /// The position (bottom centre of the box).
    pub pos: Vec3,
    /// The yaw added to the entity's (0 or 90: `Relative.ROTATION`).
    pub yaw: f32,
}

/// `NetherPortalBlock.createDimensionTransition` in the destination `world`: the exit in
/// `rectangle` for an entity that entered a portal along `source_axis` at relative position
/// `offset`, with a box `width` by `height` and collision `context`.
pub fn exit_position(
    world: &dyn BlockWorld,
    rectangle: FoundRectangle,
    source_axis: Axis,
    offset: Vec3,
    (width, height): (f32, f32),
    context: &CollisionContext,
) -> PortalExit {
    let bottom = rectangle.min_corner;
    let axis = portal_axis(world.state(bottom)).unwrap_or(Axis::X);
    let yaw = if source_axis == axis { 0.0 } else { 90.0 };
    let right =
        f64::from(width) / 2.0 + (f64::from(rectangle.axis1_size) - f64::from(width)) * offset.x;
    let up = (f64::from(rectangle.axis2_size) - f64::from(height)) * offset.y;
    let forward = 0.5 + offset.z;
    let x_aligned = axis == Axis::X;
    let target = Vec3::new(
        f64::from(bottom.x) + if x_aligned { right } else { forward },
        f64::from(bottom.y) + up,
        f64::from(bottom.z) + if x_aligned { forward } else { right },
    );
    PortalExit {
        pos: collision_free_position(world, target, (width, height), context),
        yaw,
    }
}

/// `PortalShape.findCollisionFreePosition`: the nearest spot to `bottom` (at most a block
/// higher) where a box `width` by `height` fits; boxes larger than 4 stay where they are.
pub fn collision_free_position(
    world: &dyn BlockWorld,
    bottom: Vec3,
    (width, height): (f32, f32),
    context: &CollisionContext,
) -> Vec3 {
    if width > 4.0 || height > 4.0 {
        return bottom;
    }
    let (w, h) = (f64::from(width), f64::from(height));
    let half = h / 2.0;
    let center = Vec3::new(bottom.x, bottom.y + half, bottom.z);
    let inflate = 1.0e-6;
    let allowed: Aabb = [
        center.x - w / 2.0 - inflate,
        center.y - inflate,
        center.z - w / 2.0 - inflate,
        center.x + w / 2.0 + inflate,
        center.y + 1.0 + inflate,
        center.z + w / 2.0 + inflate,
    ];
    find_free_position(world, context, &allowed, center, [w, h, w])
        .map_or(bottom, |free| Vec3::new(free.x, free.y - half, free.z))
}

/// `Relative` flags of a transition (the bits of `player_position`).
pub mod relative {
    /// X is relative.
    pub const X: i32 = 1 << 0;
    /// Y is relative.
    pub const Y: i32 = 1 << 1;
    /// Z is relative.
    pub const Z: i32 = 1 << 2;
    /// Yaw is relative.
    pub const Y_ROT: i32 = 1 << 3;
    /// Pitch is relative.
    pub const X_ROT: i32 = 1 << 4;
    /// Velocity X is kept.
    pub const DELTA_X: i32 = 1 << 5;
    /// Velocity Y is kept.
    pub const DELTA_Y: i32 = 1 << 6;
    /// Velocity Z is kept.
    pub const DELTA_Z: i32 = 1 << 7;
    /// The kept velocity turns with the rotation.
    pub const ROTATE_DELTA: i32 = 1 << 8;
    /// `Relative.ROTATION`.
    pub const ROTATION: i32 = Y_ROT | X_ROT;
    /// `Relative.DELTA`.
    pub const DELTA: i32 = DELTA_X | DELTA_Y | DELTA_Z | ROTATE_DELTA;
}

/// An entity's position, motion and angles (`PositionMoveRotation`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// The position.
    pub pos: Vec3,
    /// The motion.
    pub motion: Vec3,
    /// The yaw.
    pub yaw: f32,
    /// The pitch.
    pub pitch: f32,
}

/// `PositionMoveRotation.calculateAbsolute(source, change, relatives)`.
pub fn calculate_absolute(source: Placement, change: Placement, relatives: i32) -> Placement {
    let has = |flag: i32| relatives & flag != 0;
    let base = |flag: i32, value: f64| if has(flag) { value } else { 0.0 };
    let pos = Vec3::new(
        base(relative::X, source.pos.x) + change.pos.x,
        base(relative::Y, source.pos.y) + change.pos.y,
        base(relative::Z, source.pos.z) + change.pos.z,
    );
    let yaw = if has(relative::Y_ROT) {
        source.yaw
    } else {
        0.0
    } + change.yaw;
    let pitch = (if has(relative::X_ROT) {
        source.pitch
    } else {
        0.0
    } + change.pitch)
        .clamp(-90.0, 90.0);
    let mut current = source.motion;
    if has(relative::ROTATE_DELTA) {
        let diff_yaw = source.yaw - yaw;
        let diff_pitch = source.pitch - pitch;
        current = rotate_x(current, radians(diff_pitch));
        current = rotate_y(current, radians(diff_yaw));
    }
    let delta = |flag: i32, current: f64, change: f64| {
        if has(flag) { current + change } else { change }
    };
    Placement {
        pos,
        motion: Vec3::new(
            delta(relative::DELTA_X, current.x, change.motion.x),
            delta(relative::DELTA_Y, current.y, change.motion.y),
            delta(relative::DELTA_Z, current.z, change.motion.z),
        ),
        yaw,
        pitch,
    }
}

/// `(float) Math.toRadians(degrees)`.
#[allow(clippy::cast_possible_truncation, reason = "Java's (float) cast")]
fn radians(degrees: f32) -> f32 {
    f64::from(degrees).to_radians() as f32
}

/// `Vec3.xRot(radians)` with `Mth`'s table.
fn rotate_x(v: Vec3, radians: f32) -> Vec3 {
    let (cos, sin) = (f64::from(cos(radians)), f64::from(sin(radians)));
    Vec3::new(v.x, v.y * cos + v.z * sin, v.z * cos - v.y * sin)
}

/// `Vec3.yRot(radians)` with `Mth`'s table.
fn rotate_y(v: Vec3, radians: f32) -> Vec3 {
    let (cos, sin) = (f64::from(cos(radians)), f64::from(sin(radians)));
    Vec3::new(v.x * cos + v.z * sin, v.y, v.z * cos - v.x * sin)
}

#[cfg(test)]
mod tests;
