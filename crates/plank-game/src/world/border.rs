//! A level's world border (vanilla `WorldBorder`): the square the level is limited to, its
//! centre and size, a size that may move towards a target over time, and the damage settings
//! outside it.
//!
//! Every level has its own border. The stored values are a `world_border` saved data document
//! (`WorldBorder.Settings`: centre, damage, safe zone, warnings, size and the remaining lerp);
//! [`WorldBorder::apply_initial`] starts the border from them, and [`WorldBorder::stored`]
//! hands them back for saving. The extent reproduces vanilla exactly, including its quirk that
//! the bounds read with partial tick 0 use the size of the previous tick while a border moves
//! ([`WorldBorder::get_min_x`]): collision, damage and commands all read those bounds.
//!
//! The setters return the kind of change the client must be told about
//! ([`BorderChange`]); the application turns it into the matching packet for the players of
//! that level. Changing the damage or the safe zone has no packet (the client never sees them).

use plank_data::shapes::Aabb;
use plank_types::{BlockPos, ChunkPos, Vec3};

/// Vanilla's `WorldBorder.MAX_SIZE` (`5.999997E7F`, a float promoted to double).
pub const MAX_SIZE: f64 = 5.999_997e7_f32 as f64;
/// Vanilla's `WorldBorder.MAX_CENTER_COORDINATE`.
pub const MAX_CENTER_COORDINATE: f64 = 2.999_998_4e7;
/// Vanilla's default `absoluteMaxSize` (`MinecraftServer.getAbsoluteMaxWorldSize`).
pub const DEFAULT_ABSOLUTE_MAX_SIZE: i32 = 29_999_984;
/// Vanilla's `WorldBorder.Settings.DEFAULT` warning distance, in blocks.
const DEFAULT_WARNING_BLOCKS: i32 = 5;
/// Vanilla's `WorldBorder.Settings.DEFAULT` damage per block.
const DEFAULT_DAMAGE_PER_BLOCK: f64 = 0.2;
/// Vanilla's `WorldBorder.Settings.DEFAULT` safe zone.
const DEFAULT_SAFE_ZONE: f64 = 5.0;

/// `WorldBorder.BorderStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStatus {
    /// The size does not change.
    Stationary,
    /// The border grows towards its target.
    Growing,
    /// The border shrinks towards its target.
    Shrinking,
}

/// What a change of the border tells the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderChange {
    /// `set_border_center` (the centre changed).
    Center,
    /// `set_border_size` (the size was set at once).
    Size,
    /// `set_border_lerp_size` (the size moves towards a target).
    Lerp,
    /// `set_border_warning_delay` (the warning time changed).
    WarningTime,
    /// `set_border_warning_distance` (the warning distance changed).
    WarningBlocks,
}

/// The stored values of a level's border, as the application reads them from saved data and
/// hands them back for saving (vanilla `WorldBorder.Settings`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StoredBorder {
    /// `center_x`.
    pub center_x: f64,
    /// `center_z`.
    pub center_z: f64,
    /// `damage_per_block`.
    pub damage_per_block: f64,
    /// `safe_zone`.
    pub safe_zone: f64,
    /// `warning_blocks`.
    pub warning_blocks: i32,
    /// `warning_time`, in seconds.
    pub warning_time: i32,
    /// `size`.
    pub size: f64,
    /// `lerp_time`: ticks left of a moving border (0 for a still one).
    pub lerp_time: i64,
    /// `lerp_target`.
    pub lerp_target: f64,
}

/// The size of the border: fixed, or moving towards a target.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Extent {
    /// `StaticBorderExtent`.
    Static {
        /// The size.
        size: f64,
    },
    /// `MovingBorderExtent`.
    Moving {
        /// The size the move started from.
        from: f64,
        /// The size it reaches.
        to: f64,
        /// The total duration, in ticks.
        lerp_duration: i64,
        /// Ticks left.
        lerp_progress: i64,
        /// The game time the move started at.
        lerp_begin: i64,
        /// The game time it ends at.
        lerp_end: i64,
        /// The size of the last update.
        size: f64,
        /// The size before it (what the bounds read with partial tick 0 use).
        previous_size: f64,
    },
}

impl Extent {
    /// Vanilla's `BorderExtent.getSize`.
    const fn size(self) -> f64 {
        match self {
            Self::Static { size } | Self::Moving { size, .. } => size,
        }
    }

    /// The size of the previous tick (the moving extent's `previousSize`, else the size).
    const fn previous_size(self) -> f64 {
        match self {
            Self::Static { size } => size,
            Self::Moving { previous_size, .. } => previous_size,
        }
    }

    /// Vanilla's `BorderExtent.getLerpTime`: ticks left (0 when still).
    const fn lerp_time(self) -> i64 {
        match self {
            Self::Static { .. } => 0,
            Self::Moving { lerp_progress, .. } => lerp_progress,
        }
    }

    /// Vanilla's `BorderExtent.getLerpTarget`: the size a moving border reaches, else the size.
    const fn lerp_target(self) -> f64 {
        match self {
            Self::Static { size } => size,
            Self::Moving { to, .. } => to,
        }
    }

    /// Vanilla's `BorderExtent.getStatus`.
    const fn status(self) -> BorderStatus {
        match self {
            Self::Static { .. } => BorderStatus::Stationary,
            Self::Moving { from, to, .. } => {
                if to < from {
                    BorderStatus::Shrinking
                } else {
                    BorderStatus::Growing
                }
            }
        }
    }

    /// Vanilla's `BorderExtent.getLerpSpeed`: blocks per tick.
    #[allow(
        clippy::cast_precision_loss,
        reason = "Java divides the longs as doubles"
    )]
    fn lerp_speed(self) -> f64 {
        match self {
            Self::Static { .. } => 0.0,
            Self::Moving {
                from,
                to,
                lerp_begin,
                lerp_end,
                ..
            } => {
                let duration = lerp_end - lerp_begin;
                if duration == 0 {
                    f64::INFINITY
                } else {
                    (from - to).abs() / duration as f64
                }
            }
        }
    }

    /// Vanilla's `MovingBorderExtent.calculateSize`.
    #[allow(
        clippy::cast_precision_loss,
        reason = "Java divides the longs as doubles"
    )]
    fn calculate_size(from: f64, to: f64, lerp_duration: i64, lerp_progress: i64) -> f64 {
        if lerp_duration == 0 {
            return to;
        }
        let progress = (lerp_duration - lerp_progress) as f64 / lerp_duration as f64;
        if progress < 1.0 {
            lerp(progress, from, to)
        } else {
            to
        }
    }

    /// Vanilla's `BorderExtent.update`: one tick of a moving border.
    fn update(self) -> Self {
        let Self::Moving {
            from,
            to,
            lerp_duration,
            lerp_progress,
            lerp_begin,
            lerp_end,
            size,
            ..
        } = self
        else {
            return self;
        };
        let lerp_progress = lerp_progress - 1;
        let size_now = Self::calculate_size(from, to, lerp_duration, lerp_progress);
        if lerp_progress <= 0 {
            Self::Static { size: to }
        } else {
            Self::Moving {
                from,
                to,
                lerp_duration,
                lerp_progress,
                lerp_begin,
                lerp_end,
                size: size_now,
                previous_size: size,
            }
        }
    }
}

/// `Mth.lerp(delta, start, end)`.
fn lerp(delta: f64, start: f64, end: f64) -> f64 {
    start + delta * (end - start)
}

/// `Mth.clamp(value, min, max)`.
fn clamp(value: f64, min: f64, max: f64) -> f64 {
    if value < min {
        min
    } else if value > max {
        max
    } else {
        value
    }
}

/// A level's world border; see the module documentation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldBorder {
    center_x: f64,
    center_z: f64,
    damage_per_block: f64,
    safe_zone: f64,
    warning_time: i32,
    warning_blocks: i32,
    absolute_max_size: i32,
    extent: Extent,
}

impl Default for WorldBorder {
    fn default() -> Self {
        Self::new()
    }
}

impl WorldBorder {
    /// A border with vanilla's `WorldBorder()` field defaults: the largest size, centred on the
    /// origin. The warning time is 15 seconds and the warnings 5 blocks until
    /// [`WorldBorder::apply_initial`] sets the stored ones (vanilla's `applyInitialSettings`
    /// does the same).
    pub fn new() -> Self {
        Self {
            center_x: 0.0,
            center_z: 0.0,
            damage_per_block: DEFAULT_DAMAGE_PER_BLOCK,
            safe_zone: DEFAULT_SAFE_ZONE,
            warning_time: 15,
            warning_blocks: DEFAULT_WARNING_BLOCKS,
            absolute_max_size: DEFAULT_ABSOLUTE_MAX_SIZE,
            extent: Extent::Static { size: MAX_SIZE },
        }
    }

    /// Vanilla's `applyInitialSettings(gameTime)` with stored `values`: the centre, damage,
    /// safe zone and warnings, then the size (a moving border keeps its stored size and target
    /// for the stored time). Like vanilla, the values are only applied once per border.
    pub fn apply_initial(&mut self, values: &StoredBorder, game_time: i64) {
        self.center_x = values.center_x;
        self.center_z = values.center_z;
        self.damage_per_block = values.damage_per_block;
        self.safe_zone = values.safe_zone;
        self.warning_blocks = values.warning_blocks;
        self.warning_time = values.warning_time;
        self.extent = if values.lerp_time > 0 {
            Self::moving(values.size, values.lerp_target, values.lerp_time, game_time)
        } else {
            Extent::Static { size: values.size }
        };
    }

    /// The values to store (vanilla `WorldBorder.Settings(WorldBorder)`).
    pub fn stored(&self) -> StoredBorder {
        StoredBorder {
            center_x: self.center_x,
            center_z: self.center_z,
            damage_per_block: self.damage_per_block,
            safe_zone: self.safe_zone,
            warning_blocks: self.warning_blocks,
            warning_time: self.warning_time,
            size: self.extent.size(),
            lerp_time: self.extent.lerp_time(),
            lerp_target: self.extent.lerp_target(),
        }
    }

    /// `WorldBorder.tick`: advances a moving border.
    pub fn tick(&mut self) {
        self.extent = self.extent.update();
    }

    /// The centre X.
    pub const fn center_x(&self) -> f64 {
        self.center_x
    }

    /// The centre Z.
    pub const fn center_z(&self) -> f64 {
        self.center_z
    }

    /// `WorldBorder.setCenter`.
    pub fn set_center(&mut self, x: f64, z: f64) -> BorderChange {
        self.center_x = x;
        self.center_z = z;
        BorderChange::Center
    }

    /// The current diameter (`WorldBorder.getSize`).
    pub const fn size(&self) -> f64 {
        self.extent.size()
    }

    /// Ticks left of a moving border (`WorldBorder.getLerpTime`).
    pub const fn lerp_time(&self) -> i64 {
        self.extent.lerp_time()
    }

    /// The diameter a moving border reaches (`WorldBorder.getLerpTarget`).
    pub const fn lerp_target(&self) -> f64 {
        self.extent.lerp_target()
    }

    /// blocks per tick of a moving border (`WorldBorder.getLerpSpeed`).
    pub fn lerp_speed(&self) -> f64 {
        self.extent.lerp_speed()
    }

    /// `WorldBorder.getStatus`.
    pub const fn status(&self) -> BorderStatus {
        self.extent.status()
    }

    /// `WorldBorder.setSize`: stops any move.
    pub fn set_size(&mut self, size: f64) -> BorderChange {
        self.extent = Extent::Static { size };
        BorderChange::Size
    }

    /// `WorldBorder.lerpSizeBetween(from, to, ticks, gameTime)`; `ticks` are game ticks.
    #[allow(clippy::float_cmp, reason = "vanilla compares the sizes exactly")]
    pub fn lerp_size_between(
        &mut self,
        from: f64,
        to: f64,
        ticks: i64,
        game_time: i64,
    ) -> BorderChange {
        self.extent = if from == to {
            Extent::Static { size: to }
        } else {
            Self::moving(from, to, ticks, game_time)
        };
        BorderChange::Lerp
    }

    /// A moving extent from `from` to `to` over `duration` ticks starting now.
    fn moving(from: f64, to: f64, duration: i64, game_time: i64) -> Extent {
        Extent::Moving {
            from,
            to,
            lerp_duration: duration,
            lerp_progress: duration,
            lerp_begin: game_time,
            lerp_end: game_time.wrapping_add(duration),
            size: Extent::calculate_size(from, to, duration, duration),
            previous_size: Extent::calculate_size(from, to, duration, duration),
        }
    }

    /// `WorldBorder.setAbsoluteMaxSize`.
    pub fn set_absolute_max_size(&mut self, absolute_max_size: i32) {
        self.absolute_max_size = absolute_max_size;
    }

    /// `WorldBorder.getAbsoluteMaxSize`.
    pub const fn absolute_max_size(&self) -> i32 {
        self.absolute_max_size
    }

    /// `WorldBorder.getDamagePerBlock`.
    pub const fn damage_per_block(&self) -> f64 {
        self.damage_per_block
    }

    /// `WorldBorder.setDamagePerBlock`.
    pub fn set_damage_per_block(&mut self, damage_per_block: f64) {
        self.damage_per_block = damage_per_block;
    }

    /// `WorldBorder.getSafeZone`.
    pub const fn safe_zone(&self) -> f64 {
        self.safe_zone
    }

    /// `WorldBorder.setSafeZone`.
    pub fn set_safe_zone(&mut self, safe_zone: f64) {
        self.safe_zone = safe_zone;
    }

    /// `WorldBorder.getWarningTime`.
    pub const fn warning_time(&self) -> i32 {
        self.warning_time
    }

    /// `WorldBorder.setWarningTime`.
    pub fn set_warning_time(&mut self, warning_time: i32) -> BorderChange {
        self.warning_time = warning_time;
        BorderChange::WarningTime
    }

    /// `WorldBorder.getWarningBlocks`.
    pub const fn warning_blocks(&self) -> i32 {
        self.warning_blocks
    }

    /// `WorldBorder.setWarningBlocks`.
    pub fn set_warning_blocks(&mut self, warning_blocks: i32) -> BorderChange {
        self.warning_blocks = warning_blocks;
        BorderChange::WarningBlocks
    }

    /// The size the bounds read with partial tick 0 use (vanilla's quirk: the previous size
    /// while moving).
    const fn bound_size(&self) -> f64 {
        self.extent.previous_size()
    }

    /// `WorldBorder.getMinX(deltaPartialTick)` at partial tick 0.
    pub fn get_min_x(&self) -> f64 {
        clamp(
            self.center_x - self.bound_size() / 2.0,
            -f64::from(self.absolute_max_size),
            f64::from(self.absolute_max_size),
        )
    }

    /// `WorldBorder.getMinZ(deltaPartialTick)` at partial tick 0.
    pub fn get_min_z(&self) -> f64 {
        clamp(
            self.center_z - self.bound_size() / 2.0,
            -f64::from(self.absolute_max_size),
            f64::from(self.absolute_max_size),
        )
    }

    /// `WorldBorder.getMaxX(deltaPartialTick)` at partial tick 0.
    pub fn get_max_x(&self) -> f64 {
        clamp(
            self.center_x + self.bound_size() / 2.0,
            -f64::from(self.absolute_max_size),
            f64::from(self.absolute_max_size),
        )
    }

    /// `WorldBorder.getMaxZ(deltaPartialTick)` at partial tick 0.
    pub fn get_max_z(&self) -> f64 {
        clamp(
            self.center_z + self.bound_size() / 2.0,
            -f64::from(self.absolute_max_size),
            f64::from(self.absolute_max_size),
        )
    }

    /// `WorldBorder.isWithinBounds(x, z)`.
    pub fn is_within_bounds(&self, x: f64, z: f64) -> bool {
        self.is_within_bounds_with_margin(x, z, 0.0)
    }

    /// `WorldBorder.isWithinBounds(x, z, margin)`.
    pub fn is_within_bounds_with_margin(&self, x: f64, z: f64, margin: f64) -> bool {
        x >= self.get_min_x() - margin
            && x < self.get_max_x() + margin
            && z >= self.get_min_z() - margin
            && z < self.get_max_z() + margin
    }

    /// `WorldBorder.isWithinBounds(Vec3)`.
    pub fn is_within_bounds_vec(&self, pos: Vec3) -> bool {
        self.is_within_bounds(pos.x, pos.z)
    }

    /// `WorldBorder.isWithinBounds(BlockPos)`.
    pub fn is_within_bounds_block(&self, pos: BlockPos) -> bool {
        self.is_within_bounds(f64::from(pos.x), f64::from(pos.z))
    }

    /// `WorldBorder.isWithinBounds(ChunkPos)`: both corners of the chunk.
    pub fn is_within_bounds_chunk(&self, pos: ChunkPos) -> bool {
        self.is_within_bounds(f64::from(pos.min_block_x()), f64::from(pos.min_block_z()))
            && self.is_within_bounds(
                f64::from(pos.min_block_x() + 15),
                f64::from(pos.min_block_z() + 15),
            )
    }

    /// Paper's `WorldBorder.isChunkInBounds`: only the chunk's maximum corner is checked
    /// (a chunk partly outside the border still counts while that corner is inside).
    pub fn is_chunk_in_bounds(&self, pos: ChunkPos) -> bool {
        self.is_within_bounds(
            f64::from(pos.min_block_x() + 15),
            f64::from(pos.min_block_z() + 15),
        )
    }

    /// `WorldBorder.isWithinBounds(AABB)`: its min corner and its max corner less 1e-5.
    pub fn is_within_bounds_box(&self, aabb: &Aabb) -> bool {
        let epsilon = f64::from(1.0e-5_f32);
        self.is_within_bounds(aabb[0], aabb[2])
            && self.is_within_bounds(aabb[3] - epsilon, aabb[5] - epsilon)
    }

    /// `WorldBorder.clampVec3ToBound(x, y, z)`.
    pub fn clamp_vec3_to_bound(&self, x: f64, y: f64, z: f64) -> Vec3 {
        let epsilon = f64::from(1.0e-5_f32);
        Vec3::new(
            clamp(x, self.get_min_x(), self.get_max_x() - epsilon),
            y,
            clamp(z, self.get_min_z(), self.get_max_z() - epsilon),
        )
    }

    /// `WorldBorder.clampToBounds(x, y, z)`: the clamped position's containing block.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "BlockPos.containing floors the doubles (saturating like Java)"
    )]
    pub fn clamp_to_bounds(&self, x: f64, y: f64, z: f64) -> BlockPos {
        let clamped = self.clamp_vec3_to_bound(x, y, z);
        BlockPos::new(
            clamped.x.floor() as i32,
            clamped.y.floor() as i32,
            clamped.z.floor() as i32,
        )
    }

    /// `WorldBorder.getDistanceToBorder(x, z)`: the distance to the nearest side (negative
    /// outside).
    pub fn distance_to_border(&self, x: f64, z: f64) -> f64 {
        let from_north = z - self.get_min_z();
        let from_south = self.get_max_z() - z;
        let from_west = x - self.get_min_x();
        let from_east = self.get_max_x() - x;
        let min = from_west.min(from_east);
        min.min(from_north).min(from_south)
    }

    /// `WorldBorder.isInsideCloseToBorder(source, boundingBox)`: the box is inside and close
    /// enough for the border to collide with it.
    pub fn is_inside_close_to_border(&self, source_x: f64, source_z: f64, aabb: &Aabb) -> bool {
        let bb_max = (aabb[3] - aabb[0])
            .abs()
            .max((aabb[5] - aabb[2]).abs())
            .max(1.0);
        self.distance_to_border(source_x, source_z) < bb_max * 2.0
            && self.is_within_bounds_with_margin(source_x, source_z, bb_max)
    }

    /// The inside column of the collision shape, as a box: the collision shape is everything
    /// outside it (`Shapes.INFINITY.join(box(...), ONLY_FIRST)`).
    pub fn collision_box(&self) -> Aabb {
        [
            self.get_min_x().floor(),
            f64::NEG_INFINITY,
            self.get_min_z().floor(),
            self.get_max_x().ceil(),
            f64::INFINITY,
            self.get_max_z().ceil(),
        ]
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "exact vanilla values")]
mod tests {
    use super::*;

    fn stored(size: f64) -> StoredBorder {
        StoredBorder {
            center_x: 0.0,
            center_z: 0.0,
            damage_per_block: 0.2,
            safe_zone: 5.0,
            warning_blocks: 5,
            warning_time: 300,
            size,
            lerp_time: 0,
            lerp_target: 0.0,
        }
    }

    #[test]
    fn default_border_is_vanillas() {
        let border = WorldBorder::new();
        assert_eq!(border.size(), MAX_SIZE);
        assert_eq!(border.get_min_x(), -29_999_984.0);
        assert_eq!(border.get_max_x(), 29_999_984.0);
        assert!(border.is_within_bounds_block(BlockPos::new(29_999_983, 0, -29_999_984)));
        assert!(!border.is_within_bounds_block(BlockPos::new(29_999_984, 0, 0)));
        assert_eq!(border.status(), BorderStatus::Stationary);
    }

    #[test]
    fn bounds_follow_center_and_size() {
        let mut border = WorldBorder::new();
        border.set_center(100.0, -50.0);
        border.set_size(20.0);
        assert_eq!(border.get_min_x(), 90.0);
        assert_eq!(border.get_max_x(), 110.0);
        assert_eq!(border.get_min_z(), -60.0);
        assert_eq!(border.get_max_z(), -40.0);
        assert_eq!(border.distance_to_border(100.0, -50.0), 10.0);
        assert_eq!(border.distance_to_border(85.0, -50.0), -5.0);
        // The chunk test needs both corners inside: with 20 blocks no chunk fits.
        assert!(!border.is_within_bounds_chunk(ChunkPos::new(5, -4)));
        border.set_size(32.0);
        assert!(border.is_within_bounds_chunk(ChunkPos::new(6, -4)));
        assert!(!border.is_within_bounds_chunk(ChunkPos::new(7, -4)));
        // Paper's isChunkInBounds checks only the chunk's maximum corner: a chunk that
        // starts outside the border still counts while that corner is inside.
        border.set_size(20.0);
        assert!(!border.is_within_bounds_chunk(ChunkPos::new(5, -4)));
        assert!(border.is_chunk_in_bounds(ChunkPos::new(5, -4)));
        assert!(!border.is_chunk_in_bounds(ChunkPos::new(6, -4)));
    }

    #[test]
    fn moving_border_matches_vanilla_lerp() {
        let mut border = WorldBorder::new();
        border.set_size(100.0);
        border.lerp_size_between(100.0, 200.0, 10, 1);
        assert_eq!(border.status(), BorderStatus::Growing);
        assert_eq!(border.lerp_target(), 200.0);
        assert_eq!(border.lerp_time(), 10);
        assert_eq!(border.size(), 100.0);
        // One tick: progress 9, size lerp(0.1, 100, 200) = 110; the bounds read the previous
        // size (100), as vanilla's partial tick 0 does.
        border.tick();
        assert_eq!(border.size(), 110.0);
        assert_eq!(border.get_max_x(), 50.0);
        for _ in 0..4 {
            border.tick();
        }
        // progress 5: lerp(0.5, 100, 200) = 150.
        assert_eq!(border.size(), 150.0);
        for _ in 0..5 {
            border.tick();
        }
        assert_eq!(border.status(), BorderStatus::Stationary);
        assert_eq!(border.size(), 200.0);
        assert_eq!(border.lerp_time(), 0);
    }

    #[test]
    fn initial_settings_start_a_stored_move() {
        let mut border = WorldBorder::new();
        let values = StoredBorder {
            center_x: 10.0,
            center_z: 20.0,
            warning_time: 42,
            size: 100.0,
            lerp_time: 10,
            lerp_target: 200.0,
            ..stored(100.0)
        };
        border.apply_initial(&values, 7);
        assert_eq!(border.center_x(), 10.0);
        assert_eq!(border.center_z(), 20.0);
        assert_eq!(border.warning_time(), 42);
        assert_eq!(border.size(), 100.0);
        assert_eq!(border.lerp_time(), 10);
        assert_eq!(border.lerp_target(), 200.0);
        border.tick();
        assert_eq!(border.size(), 110.0);
        // What is stored comes back the same.
        assert_eq!(
            border.stored(),
            StoredBorder {
                size: 110.0,
                lerp_time: 9,
                ..values
            }
        );
    }

    #[test]
    fn absolute_max_size_clamps_the_bounds() {
        let mut border = WorldBorder::new();
        border.set_absolute_max_size(1000);
        border.set_size(10.0);
        border.set_center(5000.0, -5000.0);
        assert_eq!(border.get_max_x(), 1000.0);
        assert_eq!(border.get_min_z(), -1000.0);
        assert_eq!(
            border.clamp_to_bounds(5000.0, 64.9, -5000.0),
            BlockPos::new(999, 64, -1000)
        );
    }

    #[test]
    fn collision_box_is_the_inside_column() {
        let mut border = WorldBorder::new();
        border.set_size(10.0);
        let b = border.collision_box();
        assert_eq!((b[0], b[2], b[3], b[5]), (-5.0, -5.0, 5.0, 5.0));
        assert_eq!(b[1], f64::NEG_INFINITY);
        assert_eq!(b[4], f64::INFINITY);
    }
}
