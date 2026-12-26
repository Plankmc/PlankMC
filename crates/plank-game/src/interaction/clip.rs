//! `Level.clip`: the block ray trace of item uses (M9 design D21, FL §1.18), with `OUTLINE`
//! shapes and the fluid modes `NONE`, `SOURCE_ONLY`, `ANY` and `WATER`. Buckets use it, and so
//! do lily pads and frogspawn placed on water.
//!
//! Paper replaces vanilla's `BlockGetter.clip` with Moonrise's `fastClip`; both walk the same
//! cells in the same order and pick the same hit:
//!
//! 1. the segment is lengthened by `1e-7` of itself at both ends and walked cell by cell (a 3D
//!    DDA: the starting cell first, then always across the nearest cell boundary, ties going to
//!    Z, then Y);
//! 2. air is skipped; any other block is tested with its outline shape (the random offset of
//!    flowers, bamboo, mangrove propagules and dripstone included) and, when the mode can pick
//!    the cell's fluid, with the fluid's shape: a box `height` high, where `height` is 1 under the
//!    same fluid and `amount / 9` otherwise. The block wins ties;
//! 3. a shape is hit "inside" when the point a thousandth of the way along the segment lies in
//!    it (the hit is that point, its face the opposite of the ray's nearest direction);
//!    otherwise the nearest box face the segment enters is hit;
//! 4. a block hit takes the face of the block's interaction shape (cauldrons, composters,
//!    hoppers, scaffolding) when the segment enters that shape first.
//!
//! The first cell that yields a hit ends the walk; none is a miss ([`miss`]).
//!
//! M10b (design B12) adds the collider mode of projectiles and spear rays
//! ([`clip_collider`]): the same walk with `COLLIDER` shapes (`collision_shape_for` with the
//! empty collision context, no random offset), fluids ignored, the interaction override kept,
//! and optionally the world border (`clipIncludingBorder`). [`aabb_clip`] is `AABB.clip`, the
//! entity sweeps' box test.
//!
//! Vanilla caches a flowing fluid's shape per fluid state the first time it is asked
//! (`FlowingFluid.getShape`), so the height of the first position traced sticks for the
//! server's lifetime; here every position gets its own height.

use std::borrow::Cow;

use plank_data::physics::{self, OffsetType};
use plank_data::shapes::Aabb;
use plank_types::{BlockPos, Vec3};

use super::place_context::{Hit, Placer, mth_cos, mth_sin};
use crate::blocks::families::state::get_dir;
use crate::entity::physics::shapes::{CollisionContext, collision_shape_for};
use crate::fluids::state::{FluidState, fluid_state};
use crate::world::{BlockWorld, Direction};

/// Which fluids stop the ray (`ClipContext.Fluid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipFluid {
    /// Fluids are ignored.
    None,
    /// Only sources stop the ray.
    SourceOnly,
    /// Any fluid stops the ray.
    Any,
    /// Only water stops the ray.
    Water,
}

impl ClipFluid {
    /// `canPick`: whether the ray may stop at `fluid`.
    pub fn can_pick(self, fluid: FluidState) -> bool {
        match self {
            ClipFluid::None => false,
            ClipFluid::SourceOnly => fluid.is_source(),
            ClipFluid::Any => !fluid.is_empty(),
            ClipFluid::Water => fluid.is_water(),
        }
    }
}

/// The margin both ends of the segment are moved by (vanilla's `lerp(-1e-7, …)`, Moonrise's
/// `COLLISION_EPSILON`), also the tolerance of the box tests.
const EPSILON: f64 = 1.0e-7;

/// The blocks whose outline shape includes their random offset (`getShape` moves the shape
/// by `state.getOffset(pos)`). Other blocks with an offset (grass, ferns, tall flowers, ...)
/// keep it out of the outline.
const OFFSET_OUTLINE_CLASSES: &[&str] = &[
    "BambooSaplingBlock",
    "BambooStalkBlock",
    "EyeblossomBlock",
    "FlowerBlock",
    "MangrovePropaguleBlock",
    "PointedDripstoneBlock",
    "SulfurSpikeBlock",
    "WitherRoseBlock",
];

/// One sixteenth.
const PX: f64 = 1.0 / 16.0;
/// A full block.
const FULL: [Aabb; 1] = [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
/// `AbstractCauldronBlock.SHAPE_INSIDE` (`Block.column(12, 4, 16)`).
const CAULDRON_INSIDE: [Aabb; 1] = [[2.0 * PX, 4.0 * PX, 2.0 * PX, 14.0 * PX, 1.0, 14.0 * PX]];
/// The hopper's bowl (`Block.column(12, 11, 16)`).
const HOPPER_INSIDE: Aabb = [2.0 * PX, 11.0 * PX, 2.0 * PX, 14.0 * PX, 1.0, 14.0 * PX];
/// The interaction shape of a hopper facing down: the bowl.
const HOPPER_DOWN: [Aabb; 1] = [HOPPER_INSIDE];
/// A side hopper's interaction shapes: the bowl and the spout's end (`Block.boxZ(4, 8, 10, 0,
/// 4)` facing north, turned to the other sides).
const HOPPER_NORTH: [Aabb; 2] = [
    HOPPER_INSIDE,
    [6.0 * PX, 8.0 * PX, 0.0, 10.0 * PX, 10.0 * PX, 4.0 * PX],
];
/// See [`HOPPER_NORTH`].
const HOPPER_EAST: [Aabb; 2] = [
    HOPPER_INSIDE,
    [12.0 * PX, 8.0 * PX, 6.0 * PX, 1.0, 10.0 * PX, 10.0 * PX],
];
/// See [`HOPPER_NORTH`].
const HOPPER_SOUTH: [Aabb; 2] = [
    HOPPER_INSIDE,
    [6.0 * PX, 8.0 * PX, 12.0 * PX, 10.0 * PX, 10.0 * PX, 1.0],
];
/// See [`HOPPER_NORTH`].
const HOPPER_WEST: [Aabb; 2] = [
    HOPPER_INSIDE,
    [0.0, 8.0 * PX, 6.0 * PX, 4.0 * PX, 10.0 * PX, 10.0 * PX],
];

/// `Level.clip(new ClipContext(from, to, OUTLINE, fluid, player))`: the first block or fluid
/// the segment hits, `None` for a miss (see the module documentation).
pub fn clip(world: &dyn BlockWorld, from: Vec3, to: Vec3, fluid: ClipFluid) -> Option<Hit> {
    walk(from, to, |pos| clip_cell(world, pos, from, to, fluid))
}

/// `Level.clip` with `ClipContext.Block.VISUAL` and `Fluid.NONE`: the first block whose
/// visual shape the segment hits with the empty collision context, `None` for a miss. The
/// visual shape is the collision shape unless the block has its own (see `visual_shape`);
/// line-of-sight checks use this mode.
pub fn clip_visual(world: &dyn BlockWorld, from: Vec3, to: Vec3) -> Option<Hit> {
    walk(from, to, |pos| clip_visual_cell(world, pos, from, to))
}

/// What [`clip_collider_hit`] found: the hit and whether it is the world border's
/// (`BlockHitResult.isWorldBorderHit`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColliderHit {
    /// The hit (for a border hit: the clamped location, the face nearest to the segment's
    /// direction, the block containing the location, never inside).
    pub hit: Hit,
    /// The world border stopped the segment, not a block.
    pub world_border: bool,
}

/// `Level.clip` with `ClipContext.Block.COLLIDER` and `Fluid.NONE` (M10b design B12): the
/// first block whose collision shape the segment hits (`collision_shape_for` with the empty
/// collision context; the interaction shape's face wins when it is entered first, as in the
/// outline mode), `None` for a miss. With `border`, `clipIncludingBorder`: a segment that
/// starts inside the world border and whose result (the hit, or `to` for a miss) lies outside
/// it stops at the border instead (see [`clip_collider_hit`]).
pub fn clip_collider(world: &dyn BlockWorld, from: Vec3, to: Vec3, border: bool) -> Option<Hit> {
    clip_collider_hit(world, from, to, border).map(|found| found.hit)
}

/// [`clip_collider`], telling a world-border hit from a block hit (`isWorldBorderHit`: arrows
/// bounce off the border, B13). The border hit is at the result clamped into the border
/// (`clampVec3ToBound`: x and z into `[min, max − 1e-5f]`), facing
/// `Direction.getApproximateNearest` of the segment from `from` to the result, in the block
/// containing the clamped location.
pub fn clip_collider_hit(
    world: &dyn BlockWorld,
    from: Vec3,
    to: Vec3,
    border: bool,
) -> Option<ColliderHit> {
    let hit = walk(from, to, |pos| clip_collider_cell(world, pos, from, to));
    if border {
        let world_border = world.world_border();
        let location = hit.map_or(to, |hit| hit.location);
        if within_border(&world_border, from) && !within_border(&world_border, location) {
            let face = approximate_nearest(
                location.x - from.x,
                location.y - from.y,
                location.z - from.z,
            );
            let clamped = world_border.clamp_vec3_to_bound(location.x, location.y, location.z);
            return Some(ColliderHit {
                hit: Hit {
                    pos: BlockPos::new(floor(clamped.x), floor(clamped.y), floor(clamped.z)),
                    face,
                    location: clamped,
                    inside: false,
                },
                world_border: true,
            });
        }
    }
    hit.map(|hit| ColliderHit {
        hit,
        world_border: false,
    })
}

/// `AABB.clip(from, to)`: where the segment enters `bounds` (absolute), `None` when it does
/// not (a segment that starts inside the box enters no face and misses). Faces are grown by
/// `1e-7` and an axis the segment barely moves along (`|d| ≤ 1e-7`) is skipped, as vanilla's.
pub fn aabb_clip(bounds: &Aabb, from: Vec3, to: Vec3) -> Option<Vec3> {
    let diff = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
    let mut scale = 1.0;
    box_entry(bounds, from, diff, &mut scale, None)?;
    Some(Vec3::new(
        from.x + scale * diff.x,
        from.y + scale * diff.y,
        from.z + scale * diff.z,
    ))
}

/// `WorldBorder.isWithinBounds(x, z)` of `border`.
fn within_border(border: &crate::world::WorldBorder, pos: Vec3) -> bool {
    border.is_within_bounds(pos.x, pos.z)
}

/// The cell walk the modes share (see the module documentation): the first cell `cell_hit`
/// answers for ends it.
fn walk(from: Vec3, to: Vec3, mut cell_hit: impl FnMut(BlockPos) -> Option<Hit>) -> Option<Hit> {
    let adjust = [
        EPSILON * (from.x - to.x),
        EPSILON * (from.y - to.y),
        EPSILON * (from.z - to.z),
    ];
    if adjust.iter().all(|&a| a == 0.0) {
        return None;
    }
    let start = [from.x + adjust[0], from.y + adjust[1], from.z + adjust[2]];
    let end = [to.x - adjust[0], to.y - adjust[1], to.z - adjust[2]];
    let mut cell = start.map(floor);
    let mut step = [0; 3];
    let mut delta = [f64::MAX; 3];
    let mut next = [0.0; 3];
    for axis in 0..3 {
        let diff = end[axis] - start[axis];
        let sign = if diff > 0.0 {
            1
        } else if diff < 0.0 {
            -1
        } else {
            0
        };
        step[axis] = sign;
        if sign != 0 {
            delta[axis] = f64::from(sign) / diff;
        }
        let frac = start[axis] - start[axis].floor();
        next[axis] = delta[axis] * if diff > 0.0 { 1.0 - frac } else { frac };
    }
    loop {
        let pos = BlockPos::new(cell[0], cell[1], cell[2]);
        if let Some(hit) = cell_hit(pos) {
            return Some(hit);
        }
        if next[0] > 1.0 && next[1] > 1.0 && next[2] > 1.0 {
            return None;
        }
        let axis = if next[0] < next[1] {
            if next[0] < next[2] { 0 } else { 2 }
        } else if next[1] < next[2] {
            1
        } else {
            2
        };
        cell[axis] += step[axis];
        next[axis] += delta[axis];
    }
}

/// `BlockHitResult.miss`: at `to`, facing the nearest direction back towards `from`, in the
/// cell containing `to` (what a missed clip reports).
pub fn miss(from: Vec3, to: Vec3) -> Hit {
    Hit {
        pos: BlockPos::new(floor(to.x), floor(to.y), floor(to.z)),
        face: approximate_nearest(from.x - to.x, from.y - to.y, from.z - to.z),
        location: to,
        inside: false,
    }
}

/// `getPlayerPOVHitResult`'s segment: from the eyes along the look vector, `range` long.
pub fn hand_ray(placer: &Placer, range: f64) -> (Vec3, Vec3) {
    let from = placer.eyes;
    let view = view_vector(placer.pitch, placer.yaw);
    let to = Vec3::new(
        from.x + view.x * range,
        from.y + view.y * range,
        from.z + view.z * range,
    );
    (from, to)
}

/// `Entity.calculateViewVector(xRot, yRot)`: the look vector, in `f32` with vanilla's sine
/// table.
pub fn view_vector(pitch: f32, yaw: f32) -> Vec3 {
    #[allow(clippy::cast_possible_truncation)]
    const RADIANS: f32 = (std::f64::consts::PI / 180.0) as f32;
    let pitch = pitch * RADIANS;
    let yaw = -yaw * RADIANS;
    let yaw_cos = mth_cos(f64::from(yaw));
    let yaw_sin = mth_sin(f64::from(yaw));
    let pitch_cos = mth_cos(f64::from(pitch));
    let pitch_sin = mth_sin(f64::from(pitch));
    Vec3::new(
        f64::from(yaw_sin * pitch_cos),
        f64::from(-pitch_sin),
        f64::from(yaw_cos * pitch_cos),
    )
}

/// `Direction.getApproximateNearest(dx, dy, dz)`: the direction whose normal has the largest
/// positive dot product with the vector (in `f32`), north when none is positive.
pub fn approximate_nearest(eastward: f64, upward: f64, southward: f64) -> Direction {
    #[allow(clippy::cast_possible_truncation)]
    let (eastward, upward, southward) = (eastward as f32, upward as f32, southward as f32);
    let mut closest_face = Direction::North;
    // The smallest positive float: only a strictly larger alignment displaces north.
    let mut strongest_alignment = f32::from_bits(1);
    for face in Direction::ALL {
        let alignment = match face {
            Direction::Down => -upward,
            Direction::Up => upward,
            Direction::North => -southward,
            Direction::South => southward,
            Direction::West => -eastward,
            Direction::East => eastward,
        };
        if alignment > strongest_alignment {
            strongest_alignment = alignment;
            closest_face = face;
        }
    }
    closest_face
}

/// One cell of the walk: the block's outline hit (with its interaction override) and the
/// fluid's, the nearer one (the block on a tie), or `None`.
fn clip_cell(
    world: &dyn BlockWorld,
    pos: BlockPos,
    from: Vec3,
    to: Vec3,
    fluid: ClipFluid,
) -> Option<Hit> {
    let state = world.state(pos);
    if plank_data::blocks::is_air(state) {
        return None;
    }
    let block_hit = clip_block(state, pos, from, to);
    if fluid != ClipFluid::None {
        let fluid_state = fluid_state(state);
        if !fluid_state.is_empty() && fluid.can_pick(fluid_state) {
            let height = f64::from(fluid_state.height(world, pos));
            let shape = [[0.0, 0.0, 0.0, 1.0, height, 1.0]];
            if let Some(fluid_hit) = clip_shape(&shape, Vec3::ZERO, from, to, pos) {
                return Some(match block_hit {
                    Some(block_hit)
                        if from.distance_squared(block_hit.location)
                            <= from.distance_squared(fluid_hit.location) =>
                    {
                        block_hit
                    }
                    _ => fluid_hit,
                });
            }
        }
    }
    block_hit
}

/// `clipWithInteractionOverride`: the outline hit, with the face of the interaction shape's
/// hit when that one is nearer.
fn clip_block(state: u16, pos: BlockPos, from: Vec3, to: Vec3) -> Option<Hit> {
    let outline = physics::state(state).map_or(&[][..], physics::StatePhysics::outline_shape);
    let hit = clip_shape(outline, shape_offset(state, pos), from, to, pos)?;
    Some(with_interaction_override(state, pos, from, to, hit))
}

/// One cell of the visual walk: the block's visual shape and the interaction override;
/// fluids are ignored.
fn clip_visual_cell(world: &dyn BlockWorld, pos: BlockPos, from: Vec3, to: Vec3) -> Option<Hit> {
    let state = world.state(pos);
    if plank_data::blocks::is_air(state) {
        return None;
    }
    let shape = visual_shape(world, state, pos);
    let hit = clip_shape(&shape, Vec3::ZERO, from, to, pos)?;
    Some(with_interaction_override(state, pos, from, to, hit))
}

/// `getVisualShape(level, pos, context)` of `state` with the empty collision context (relative
/// boxes): the collision shape, random offset included, but for the classes listed here.
fn visual_shape(world: &dyn BlockWorld, state: u16, pos: BlockPos) -> Cow<'static, [Aabb]> {
    let class = physics::block_of_state(state).map_or("", |b| b.class);
    match class {
        // Transparent blocks, panes and bars, powder snow: nothing to see.
        "TransparentBlock"
        | "StainedGlassBlock"
        | "TintedGlassBlock"
        | "WaterloggedTransparentBlock"
        | "WeatheringCopperGrateBlock"
        | "IronBarsBlock"
        | "StainedGlassPaneBlock"
        | "WeatheringCopperBarsBlock"
        | "PowderSnowBlock" => Cow::Borrowed(&[]),
        // A full cube, though they collide lower.
        "SoulSandBlock" | "MudBlock" => Cow::Borrowed(&FULL),
        // The outline: fences without their higher collision, snow with all its layers.
        "FenceBlock" | "SnowLayerBlock" => {
            Cow::Borrowed(physics::state(state).map_or(&[], physics::StatePhysics::outline_shape))
        }
        _ => collision_shape_for(world, state, pos, &CollisionContext::empty()),
    }
}

/// One cell of the collider walk (M10b B12): the block's collision shape with the empty
/// context and the interaction override; fluids are ignored.
fn clip_collider_cell(world: &dyn BlockWorld, pos: BlockPos, from: Vec3, to: Vec3) -> Option<Hit> {
    let state = world.state(pos);
    if plank_data::blocks::is_air(state) {
        return None;
    }
    let shape = collision_shape_for(world, state, pos, &CollisionContext::empty());
    let hit = clip_shape(&shape, Vec3::ZERO, from, to, pos)?;
    Some(with_interaction_override(state, pos, from, to, hit))
}

/// `hit` with the face of the interaction shape's hit when that one is nearer.
fn with_interaction_override(state: u16, pos: BlockPos, from: Vec3, to: Vec3, hit: Hit) -> Hit {
    if let Some(over) = clip_shape(interaction_shape(state), Vec3::ZERO, from, to, pos)
        && from.distance_squared(over.location) < from.distance_squared(hit.location)
    {
        return Hit {
            face: over.face,
            ..hit
        };
    }
    hit
}

/// `getInteractionShape` (empty for every block but these).
fn interaction_shape(state: u16) -> &'static [Aabb] {
    let class = physics::block_of_state(state).map_or("", |b| b.class);
    match class {
        "CauldronBlock" | "LayeredCauldronBlock" | "LavaCauldronBlock" => &CAULDRON_INSIDE,
        "ComposterBlock" | "ScaffoldingBlock" => &FULL,
        "HopperBlock" => match get_dir(state, "facing") {
            Some(Direction::North) => &HOPPER_NORTH,
            Some(Direction::East) => &HOPPER_EAST,
            Some(Direction::South) => &HOPPER_SOUTH,
            Some(Direction::West) => &HOPPER_WEST,
            _ => &HOPPER_DOWN,
        },
        _ => &[],
    }
}

/// The random offset the outline of `state` is moved by at `pos` (`BlockState.getOffset`),
/// zero for blocks without one or that keep it out of the outline.
fn shape_offset(state: u16, pos: BlockPos) -> Vec3 {
    let Some(block) = physics::block_of_state(state) else {
        return Vec3::ZERO;
    };
    if block.offset == OffsetType::None || !OFFSET_OUTLINE_CLASSES.contains(&block.class) {
        return Vec3::ZERO;
    }
    let seed = position_seed(pos.x, 0, pos.z);
    let max_horizontal = f64::from(block.max_horizontal_offset);
    // `(float) (seed >> shift & 15) / 15.0F`.
    let part = |shift: u32| {
        #[allow(clippy::cast_precision_loss)]
        let bits = ((seed >> shift) & 15) as f32;
        f64::from(bits / 15.0)
    };
    let horizontal =
        |shift: u32| ((part(shift) - 0.5) * 0.5).clamp(-max_horizontal, max_horizontal);
    let y = if block.offset == OffsetType::Xyz {
        (part(4) - 1.0) * f64::from(block.max_vertical_offset)
    } else {
        0.0
    };
    Vec3::new(horizontal(0), y, horizontal(8))
}

/// `Mth.getSeed(x, y, z)`: the position hash of random offsets (`x * 3129871` overflows as
/// an `int`).
pub(crate) fn position_seed(x: i32, y: i32, z: i32) -> i64 {
    let seed = i64::from(x.wrapping_mul(3_129_871))
        ^ i64::from(z).wrapping_mul(116_129_781)
        ^ i64::from(y);
    let seed = seed
        .wrapping_mul(seed)
        .wrapping_mul(42_317_861)
        .wrapping_add(seed.wrapping_mul(11));
    seed >> 16
}

/// `VoxelShape.clip(from, to, pos)` of the shape `boxes` moved by `offset`: the "inside" hit
/// a thousandth of the way along, else the nearest box face the segment enters.
fn clip_shape(boxes: &[Aabb], offset: Vec3, from: Vec3, to: Vec3, pos: BlockPos) -> Option<Hit> {
    if boxes.is_empty() {
        return None;
    }
    let diff = Vec3::new(to.x - from.x, to.y - from.y, to.z - from.z);
    if diff.x * diff.x + diff.y * diff.y + diff.z * diff.z < EPSILON {
        return None;
    }
    let (px, py, pz) = (f64::from(pos.x), f64::from(pos.y), f64::from(pos.z));
    let moved = |b: &Aabb| {
        [
            b[0] + offset.x,
            b[1] + offset.y,
            b[2] + offset.z,
            b[3] + offset.x,
            b[4] + offset.y,
            b[5] + offset.z,
        ]
    };
    let test = Vec3::new(
        from.x + diff.x * 0.001,
        from.y + diff.y * 0.001,
        from.z + diff.z * 0.001,
    );
    let local = [test.x - px, test.y - py, test.z - pz];
    let inside = boxes.iter().map(moved).any(|b| {
        (b[0]..b[3]).contains(&local[0])
            && (b[1]..b[4]).contains(&local[1])
            && (b[2]..b[5]).contains(&local[2])
    });
    if inside {
        return Some(Hit {
            pos,
            face: approximate_nearest(diff.x, diff.y, diff.z).opposite(),
            location: test,
            inside: true,
        });
    }
    // `AABB.clip(toAabbs(), from, to, pos)`.
    let mut scale = 1.0;
    let mut face = None;
    for b in boxes.iter().map(moved) {
        let b = [
            b[0] + px,
            b[1] + py,
            b[2] + pz,
            b[3] + px,
            b[4] + py,
            b[5] + pz,
        ];
        face = box_entry(&b, from, diff, &mut scale, face);
    }
    face.map(|face| Hit {
        pos,
        face,
        location: Vec3::new(
            from.x + scale * diff.x,
            from.y + scale * diff.y,
            from.z + scale * diff.z,
        ),
        inside: false,
    })
}

/// `AABB.getDirection`: the faces of `bounds` the segment can enter (one per axis it moves
/// along), each kept when it is entered before `scale`.
fn box_entry(
    bounds: &Aabb,
    from: Vec3,
    diff: Vec3,
    scale: &mut f64,
    mut face: Option<Direction>,
) -> Option<Direction> {
    let [min_x, min_y, min_z, max_x, max_y, max_z] = *bounds;
    let along_x = (
        [diff.x, diff.y, diff.z],
        [from.x, from.y, from.z],
        [min_y, max_y, min_z, max_z],
    );
    let along_y = (
        [diff.y, diff.z, diff.x],
        [from.y, from.z, from.x],
        [min_z, max_z, min_x, max_x],
    );
    let along_z = (
        [diff.z, diff.x, diff.y],
        [from.z, from.x, from.y],
        [min_x, max_x, min_y, max_y],
    );
    for ((axis_diff, axis_from, sides), min, max, towards_min, towards_max) in [
        (along_x, min_x, max_x, Direction::West, Direction::East),
        (along_y, min_y, max_y, Direction::Down, Direction::Up),
        (along_z, min_z, max_z, Direction::North, Direction::South),
    ] {
        if axis_diff[0] > EPSILON {
            face = face_entry(scale, face, axis_diff, axis_from, min, sides, towards_min);
        } else if axis_diff[0] < -EPSILON {
            face = face_entry(scale, face, axis_diff, axis_from, max, sides, towards_max);
        }
    }
    face
}

/// `AABB.clipPoint`: where the segment crosses the plane `a = plane` (axes ordered `a, b, c`
/// in `diff` and `from`; `sides = [min b, max b, min c, max c]`); the face is taken when the
/// crossing is ahead, nearer than `scale` and within the face grown by `1e-7`.
fn face_entry(
    scale: &mut f64,
    face: Option<Direction>,
    diff: [f64; 3],
    from: [f64; 3],
    plane: f64,
    sides: [f64; 4],
    new_face: Direction,
) -> Option<Direction> {
    let along = (plane - from[0]) / diff[0];
    let at_b = from[1] + along * diff[1];
    let at_c = from[2] + along * diff[2];
    if 0.0 < along
        && along < *scale
        && sides[0] - EPSILON < at_b
        && at_b < sides[1] + EPSILON
        && sides[2] - EPSILON < at_c
        && at_c < sides[3] + EPSILON
    {
        *scale = along;
        Some(new_face)
    } else {
        face
    }
}

/// `Mth.floor` of a coordinate.
fn floor(value: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    let floor = value.floor() as i32;
    floor
}

#[cfg(test)]
mod tests {
    use plank_data::blocks::{block, default_state};
    use plank_types::GameMode;

    use super::*;
    use crate::interaction::rules::WORLD_BORDER_RADIUS;
    use crate::world::memory::MemoryWorld;

    fn s(name: &str) -> u16 {
        default_state(&format!("minecraft:{name}")).unwrap()
    }

    fn sw(name: &str, properties: &[(&str, &str)]) -> u16 {
        block(&format!("minecraft:{name}"))
            .unwrap()
            .state_with(properties)
            .unwrap()
    }

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    fn v(x: f64, y: f64, z: f64) -> Vec3 {
        Vec3::new(x, y, z)
    }

    fn eyes_at(eyes: Vec3, yaw: f32, pitch: f32) -> Placer {
        Placer {
            entity_id: 1,
            uuid: 1,
            mode: GameMode::Survival,
            yaw,
            pitch,
            eyes,
            feet: v(eyes.x, eyes.y - 1.62, eyes.z),
            secondary_use: false,
            op_level: 0,
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn view_vectors_use_the_sine_table() {
        let south = view_vector(0.0, 0.0);
        assert_eq!((south.x, south.z), (0.0, 1.0));
        let west = view_vector(0.0, 90.0);
        assert!(near(west.x, -1.0) && near(west.z, 0.0), "{west:?}");
        let down = view_vector(90.0, 0.0);
        assert!(near(down.y, -1.0), "{down:?}");
        // Wrapped and unwrapped yaws hit different table entries, like vanilla's.
        assert_ne!(view_vector(30.0, 10.0), view_vector(30.0, 370.0));
        assert_eq!(approximate_nearest(0.0, 0.0, 0.0), Direction::North);
        assert_eq!(approximate_nearest(0.1, -0.5, 0.2), Direction::Down);
    }

    #[test]
    fn approximate_nearest_ties_threshold_and_narrowing() {
        // Ties keep the earliest face in the iteration order: up before east
        // and south, south before east.
        assert_eq!(approximate_nearest(1.0, 1.0, 0.0), Direction::Up);
        assert_eq!(approximate_nearest(0.0, 1.0, 1.0), Direction::Up);
        assert_eq!(approximate_nearest(1.0, 0.0, 1.0), Direction::South);
        assert_eq!(approximate_nearest(-1.0, -1.0, -1.0), Direction::Down);
        // The bar starts at the smallest positive float: a dot equal to it
        // does not win, one step above it does.
        let smallest = f64::from(f32::from_bits(1));
        assert_eq!(approximate_nearest(smallest, 0.0, 0.0), Direction::North);
        assert_eq!(
            approximate_nearest(f64::from(f32::from_bits(2)), 0.0, 0.0),
            Direction::East
        );
        // Inputs narrow to single precision first: a difference below the
        // float spacing at 1.0 ties (so up, visited earlier, wins), and a
        // value below the smallest float becomes zero and wins nothing.
        let just_above_one = 1.0 + 1.0 / 33_554_432.0;
        assert_eq!(approximate_nearest(just_above_one, 1.0, 0.0), Direction::Up);
        assert_eq!(approximate_nearest(1.0e-50, 0.0, 0.0), Direction::North);
    }

    #[test]
    fn clip_modes_against_hand_rays() {
        let mut world = MemoryWorld::new();
        for x in -2..=2 {
            for z in -2..=6 {
                world.put(p(x, -1, z), s("stone"));
            }
        }
        // A source at (0, 0, 0) and flowing water (level 3, amount 5) at (0, 0, 2).
        world.put(p(0, 0, 0), s("water"));
        world.put(p(0, 0, 2), sw("water", &[("level", "3")]));
        let down = |x: f64, z: f64| eyes_at(v(x, 2.12, z), 0.0, 90.0);
        let trace = |world: &MemoryWorld, who: &Placer, mode| {
            let (from, to) = hand_ray(who, 4.5);
            clip(world, from, to, mode)
        };

        // Straight down onto the source: NONE passes through to the stone.
        let hit = trace(&world, &down(0.5, 0.5), ClipFluid::None).unwrap();
        assert_eq!(
            (hit.pos, hit.face, hit.inside),
            (p(0, -1, 0), Direction::Up, false)
        );
        assert!(near(hit.location.y, 0.0));
        // The fluid modes stop at the surface, 8/9 high.
        for mode in [ClipFluid::SourceOnly, ClipFluid::Any, ClipFluid::Water] {
            let hit = trace(&world, &down(0.5, 0.5), mode).unwrap();
            assert_eq!((hit.pos, hit.face), (p(0, 0, 0), Direction::Up), "{mode:?}");
            assert!(near(hit.location.y, f64::from(8.0_f32 / 9.0)), "{hit:?}");
        }
        // Flowing water: only ANY and WATER pick it, at 5/9.
        let hit = trace(&world, &down(0.5, 2.5), ClipFluid::SourceOnly).unwrap();
        assert_eq!(hit.pos, p(0, -1, 2));
        for mode in [ClipFluid::Any, ClipFluid::Water] {
            let hit = trace(&world, &down(0.5, 2.5), mode).unwrap();
            assert_eq!(hit.pos, p(0, 0, 2));
            assert!(near(hit.location.y, f64::from(5.0_f32 / 9.0)), "{hit:?}");
        }
        // Lava is not water.
        world.put(p(0, 0, 2), s("lava"));
        assert_eq!(
            trace(&world, &down(0.5, 2.5), ClipFluid::Water)
                .unwrap()
                .pos,
            p(0, -1, 2)
        );
        assert_eq!(
            trace(&world, &down(0.5, 2.5), ClipFluid::SourceOnly)
                .unwrap()
                .pos,
            p(0, 0, 2)
        );

        // Water under water is a full block: a level ray at y 0.95 meets it, not a lone source.
        world.put(p(1, 0, 4), s("water"));
        world.put(p(1, 1, 4), s("water"));
        world.put(p(-1, 0, 4), s("water"));
        let east = eyes_at(v(-1.5, 0.95, 4.5), -90.0, 0.0);
        let hit = trace(&world, &east, ClipFluid::SourceOnly).unwrap();
        assert_eq!((hit.pos, hit.face), (p(1, 0, 4), Direction::West));

        // A bottom slab: over it the ray passes, into it the west face is hit.
        world.put(p(1, 0, 6), sw("stone_slab", &[("type", "bottom")]));
        let over = eyes_at(v(-1.5, 0.75, 6.5), -90.0, 0.0);
        assert_eq!(trace(&world, &over, ClipFluid::None), None);
        let into = eyes_at(v(-1.5, 0.25, 6.5), -90.0, 0.0);
        let hit = trace(&world, &into, ClipFluid::None).unwrap();
        assert_eq!((hit.pos, hit.face), (p(1, 0, 6), Direction::West));
        assert!(near(hit.location.x, 1.0));

        // Starting inside a block: an inside hit a thousandth of the way, facing back.
        world.put(p(2, 3, 2), s("stone"));
        let (from, to) = (v(2.5, 3.5, 2.5), v(2.5, 3.5, 6.5));
        let hit = clip(&world, from, to, ClipFluid::None).unwrap();
        assert_eq!(
            (hit.pos, hit.face, hit.inside),
            (p(2, 3, 2), Direction::North, true)
        );
        assert!(near(hit.location.z, 2.504));

        // Nothing in reach: a miss, and `miss` reports where it ended.
        let up = eyes_at(v(0.5, 2.12, 0.5), 0.0, -90.0);
        let (from, to) = hand_ray(&up, 4.5);
        assert_eq!(clip(&world, from, to, ClipFluid::Any), None);
        let missed = miss(from, to);
        assert_eq!((missed.pos, missed.face), (p(0, 6, 0), Direction::Down));
    }

    #[test]
    fn outline_offsets_and_interaction_faces() {
        let mut world = MemoryWorld::new();
        world.put(p(0, -1, 0), s("stone"));
        world.put(p(4, -1, 0), s("stone"));
        // At the origin the offset is (-1/4, 0, -1/4): a poppy's stem moves away from the
        // centre and a straight ray down misses it.
        world.put(p(0, 0, 0), s("poppy"));
        let (from, to) = (v(0.5, 2.0, 0.5), v(0.5, -2.0, 0.5));
        assert_eq!(
            clip(&world, from, to, ClipFluid::None).unwrap().pos,
            p(0, -1, 0)
        );
        let (from, to) = (v(0.25, 2.0, 0.25), v(0.25, -2.0, 0.25));
        let hit = clip(&world, from, to, ClipFluid::None).unwrap();
        assert_eq!((hit.pos, hit.face), (p(0, 0, 0), Direction::Up));
        assert!(near(hit.location.y, 10.0 / 16.0));
        // Short grass keeps its offset out of its outline.
        world.put(p(4, 0, 0), s("short_grass"));
        let (from, to) = (v(4.5, 2.0, 0.5), v(4.5, -2.0, 0.5));
        let hit = clip(&world, from, to, ClipFluid::None).unwrap();
        assert_eq!(hit.pos, p(4, 0, 0));
        assert!(near(hit.location.y, 13.0 / 16.0));

        // Into a cauldron, down onto its inner east wall: the face comes from the interaction
        // shape (its top), the location from the outline.
        world.put(p(0, 0, 3), s("cauldron"));
        let (from, to) = (v(0.3, 1.5, 3.5), v(1.3, 0.3, 3.5));
        let hit = clip(&world, from, to, ClipFluid::None).unwrap();
        assert_eq!((hit.pos, hit.face), (p(0, 0, 3), Direction::Up));
        assert!(near(hit.location.x, 14.0 / 16.0), "{hit:?}");
    }

    /// M10b B12: the collider mode passes through fluids and the parts of outlines that have
    /// no collision (short grass, the top of soul sand), and tests only the cells the ray
    /// crosses; the interaction override still picks the face.
    #[test]
    fn collider_clip_ignores_fluids_and_outline_only() {
        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 0), s("water"));
        world.put(p(0, -1, 0), s("stone"));
        let (from, to) = (v(0.5, 2.0, 0.5), v(0.5, -2.0, 0.5));
        let hit = clip_collider(&world, from, to, false).unwrap();
        assert_eq!((hit.pos, hit.face), (p(0, -1, 0), Direction::Up));
        assert!(near(hit.location.y, 0.0));
        assert_eq!(
            clip(&world, from, to, ClipFluid::Any).unwrap().pos,
            p(0, 0, 0)
        );

        // Short grass: an outline, no collision.
        world.put(p(2, -1, 0), s("stone"));
        world.put(p(2, 0, 0), s("short_grass"));
        let (from, to) = (v(2.5, 2.0, 0.5), v(2.5, -2.0, 0.5));
        assert_eq!(
            clip(&world, from, to, ClipFluid::None).unwrap().pos,
            p(2, 0, 0)
        );
        assert_eq!(
            clip_collider(&world, from, to, false).unwrap().pos,
            p(2, -1, 0)
        );

        // Soul sand: the outline is a full block, the collision 14/16 high. A ray at 15/16
        // hits the outline only; at 1/2 both.
        world.put(p(4, 0, 0), s("soul_sand"));
        let (from, to) = (v(2.5, 0.9375, 0.5), v(6.5, 0.9375, 0.5));
        assert_eq!(
            clip(&world, from, to, ClipFluid::None).unwrap().pos,
            p(4, 0, 0)
        );
        assert_eq!(clip_collider(&world, from, to, false), None);
        let (from, to) = (v(2.5, 0.5, 0.5), v(6.5, 0.5, 0.5));
        let hit = clip_collider(&world, from, to, false).unwrap();
        assert_eq!((hit.pos, hit.face), (p(4, 0, 0), Direction::West));
        assert!(near(hit.location.x, 4.0), "{hit:?}");
        let found = clip_collider_hit(&world, from, to, true).unwrap();
        assert!(!found.world_border);

        // Only the cells the ray crosses are tested: a fence's 1.5-high collision does not
        // stop a ray through the cell above it (vanilla's walk; arrows fly over fence tops).
        world.put(p(6, 0, 3), s("oak_fence"));
        let (from, to) = (v(4.5, 1.25, 3.5), v(8.5, 1.25, 3.5));
        assert_eq!(clip_collider(&world, from, to, false), None);
        let (from, to) = (v(4.5, 0.75, 3.5), v(8.5, 0.75, 3.5));
        let hit = clip_collider(&world, from, to, false).unwrap();
        assert_eq!((hit.pos, hit.face), (p(6, 0, 3), Direction::West));
        assert!(near(hit.location.x, 6.0 + 6.0 / 16.0), "{hit:?}");

        // A cauldron keeps its interaction face in this mode too.
        world.put(p(0, 0, 3), s("cauldron"));
        let (from, to) = (v(0.3, 1.5, 3.5), v(1.3, 0.3, 3.5));
        let hit = clip_collider(&world, from, to, false).unwrap();
        assert_eq!((hit.pos, hit.face), (p(0, 0, 3), Direction::Up));

        // Nothing in the way: a miss.
        assert_eq!(
            clip_collider(&world, v(0.5, 5.5, 0.5), v(5.5, 5.5, 0.5), true),
            None
        );
    }

    /// `ClipContext.Block.VISUAL`: the glass family's visual shape is empty, so sight passes
    /// through it, while the collider mode still stops (glass has a full collision shape);
    /// stone stops both.
    #[test]
    fn visual_clip_sees_through_glass() {
        let mut world = MemoryWorld::new();
        for (z, block) in [
            (0, "glass"),
            (2, "red_stained_glass"),
            (4, "tinted_glass"),
            (6, "stone"),
        ] {
            for y in 0..3 {
                for x in 0..3 {
                    world.put(p(x, y, z), s(block));
                }
            }
        }
        let from = v(1.5, 1.5, -1.5);
        // Through each glass block: a miss in the visual mode, a hit in the collider mode.
        for z in [0, 2, 4] {
            let to = v(1.5, 1.5, f64::from(z) + 0.5);
            assert_eq!(clip_visual(&world, from, to), None);
            assert_eq!(
                clip_collider(&world, from, to, false).unwrap().pos,
                p(1, 1, 0)
            );
        }
        // Stone stops the visual ray.
        let hit = clip_visual(&world, from, v(1.5, 1.5, 7.5)).unwrap();
        assert_eq!((hit.pos, hit.face), (p(1, 1, 6), Direction::North));
        // A cauldron keeps its interaction face in this mode too.
        world.put(p(0, 0, 3), s("cauldron"));
        let (from, to) = (v(0.3, 1.5, 3.5), v(1.3, 0.3, 3.5));
        let hit = clip_visual(&world, from, to).unwrap();
        assert_eq!((hit.pos, hit.face), (p(0, 0, 3), Direction::Up));
    }

    /// Whether a visual ray along z at height `y` of the cell stops at `state`.
    fn stops_sight(state: u16, y: f64) -> bool {
        let mut world = MemoryWorld::new();
        world.put(p(0, 0, 1), state);
        clip_visual(&world, v(0.5, y, -1.5), v(0.5, y, 3.5)).is_some()
    }

    #[test]
    fn visual_shape_is_empty_for_transparent_blocks_bars_and_powder_snow() {
        let mut names = vec![
            "glass".to_owned(),
            "white_stained_glass".to_owned(),
            "tinted_glass".to_owned(),
            "glass_pane".to_owned(),
            "red_stained_glass_pane".to_owned(),
            "iron_bars".to_owned(),
            "powder_snow".to_owned(),
        ];
        for waxed in ["", "waxed_"] {
            for age in ["", "exposed_", "weathered_", "oxidized_"] {
                names.push(format!("{waxed}{age}copper_grate"));
                names.push(format!("{waxed}{age}copper_bars"));
            }
        }
        let seen: Vec<_> = names
            .iter()
            .filter(|name| stops_sight(s(name), 0.5))
            .collect();
        assert!(seen.is_empty(), "stop the ray: {seen:?}");
    }

    #[test]
    fn visual_shape_is_empty_without_collision() {
        let seen: Vec<_> = [
            (s("torch"), "torch"),
            (s("cobweb"), "cobweb"),
            (s("short_grass"), "short_grass"),
            (s("rail"), "rail"),
            (s("oak_sign"), "oak_sign"),
            (sw("oak_fence_gate", &[("open", "true")]), "open gate"),
        ]
        .into_iter()
        .filter(|&(state, _)| stops_sight(state, 0.0625))
        .map(|(_, name)| name)
        .collect();
        assert!(seen.is_empty(), "stop the ray: {seen:?}");
    }

    #[test]
    fn visual_shape_is_the_collision_shape_or_the_blocks_own() {
        for name in ["stone", "oak_slab", "oak_fence", "oak_fence_gate"] {
            assert!(stops_sight(s(name), 0.25), "{name}");
        }
        assert!(!stops_sight(s("oak_slab"), 0.75));
        // A full cube, though the collision shape is lower.
        assert!(stops_sight(s("soul_sand"), 0.9375));
        assert!(stops_sight(s("mud"), 0.9375));
        // Snow: the height of its layers, one layer more than it collides with.
        assert!(stops_sight(s("snow"), 0.0625));
        assert!(!stops_sight(s("snow"), 0.1875));
        assert!(stops_sight(sw("snow", &[("layers", "2")]), 0.1875));
    }

    /// M10b B12, B13: `clipIncludingBorder`: a segment from inside the world border to outside
    /// stops at the border (clamped to `max − 1e-5f`), flagged as a border hit, facing along the
    /// segment; without the border option, or from outside, nothing.
    #[test]
    fn clip_hits_world_border() {
        let world = MemoryWorld::new();
        let edge = f64::from(WORLD_BORDER_RADIUS);
        let (from, to) = (v(edge - 1.5, 64.5, 0.5), v(edge + 2.5, 65.5, 0.5));
        let found = clip_collider_hit(&world, from, to, true).unwrap();
        assert!(found.world_border);
        assert_eq!(found.hit.face, Direction::East);
        assert!(!found.hit.inside);
        assert_eq!(found.hit.location.x, edge - f64::from(1.0e-5_f32));
        assert_eq!((found.hit.location.y, found.hit.location.z), (65.5, 0.5));
        assert_eq!(found.hit.pos, p(WORLD_BORDER_RADIUS - 1, 65, 0));
        assert_eq!(clip_collider(&world, from, to, false), None);
        // From outside: no border hit.
        let outside = v(edge + 0.5, 64.5, 0.5);
        assert_eq!(clip_collider(&world, outside, to, true), None);
        // The negative side, along z.
        let (from, to) = (v(0.5, 64.5, -edge + 0.5), v(0.5, 64.5, -edge - 3.0));
        let found = clip_collider_hit(&world, from, to, true).unwrap();
        assert!(found.world_border);
        assert_eq!(found.hit.face, Direction::North);
        assert_eq!(found.hit.location.z, -edge);

        // `AABB.clip`: the entry point, none from inside.
        let bounds = [1.0, 0.0, 0.0, 2.0, 1.0, 1.0];
        assert_eq!(
            aabb_clip(&bounds, v(0.0, 0.5, 0.5), v(3.0, 0.5, 0.5)),
            Some(v(1.0, 0.5, 0.5))
        );
        assert_eq!(aabb_clip(&bounds, v(1.5, 0.5, 0.5), v(3.0, 0.5, 0.5)), None);
        assert_eq!(aabb_clip(&bounds, v(0.0, 2.5, 0.5), v(3.0, 2.5, 0.5)), None);
    }
}
