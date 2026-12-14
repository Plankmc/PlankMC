//! `BoundingBox`: an axis-aligned box of blocks with inclusive bounds, as structures, pieces
//! and templates use it.

use plank_game::world::Direction;
use plank_types::{BlockPos, ChunkPos};

/// An axis-aligned box of blocks; both corners are inside (`BoundingBox`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BoundingBox {
    /// Lowest x inside the box.
    pub min_x: i32,
    /// Lowest y inside the box.
    pub min_y: i32,
    /// Lowest z inside the box.
    pub min_z: i32,
    /// Highest x inside the box.
    pub max_x: i32,
    /// Highest y inside the box.
    pub max_y: i32,
    /// Highest z inside the box.
    pub max_z: i32,
}

impl BoundingBox {
    /// The box between two corners. Like vanilla, inverted bounds are sorted per axis instead
    /// of producing an empty box.
    pub const fn new(
        min_x: i32,
        min_y: i32,
        min_z: i32,
        max_x: i32,
        max_y: i32,
        max_z: i32,
    ) -> Self {
        Self {
            min_x: if min_x < max_x { min_x } else { max_x },
            min_y: if min_y < max_y { min_y } else { max_y },
            min_z: if min_z < max_z { min_z } else { max_z },
            max_x: if min_x < max_x { max_x } else { min_x },
            max_y: if min_y < max_y { max_y } else { min_y },
            max_z: if min_z < max_z { max_z } else { min_z },
        }
    }

    /// The one-block box at `pos`.
    pub const fn at(pos: BlockPos) -> Self {
        Self::new(pos.x, pos.y, pos.z, pos.x, pos.y, pos.z)
    }

    /// `fromCorners`: the box spanned by two positions in any order.
    pub const fn from_corners(a: BlockPos, b: BlockPos) -> Self {
        Self::new(a.x, a.y, a.z, b.x, b.y, b.z)
    }

    /// `infinite()`: every position.
    pub const fn infinite() -> Self {
        Self::new(i32::MIN, i32::MIN, i32::MIN, i32::MAX, i32::MAX, i32::MAX)
    }

    /// The writable area of a chunk during decoration (`ChunkGenerator.getWritableArea`): the
    /// chunk's columns from `min_y + 1` to the highest block of the build height.
    pub const fn writable_area(chunk: ChunkPos, min_y: i32, height: i32) -> Self {
        let x = chunk.x * 16;
        let z = chunk.z * 16;
        Self::new(x, min_y + 1, z, x + 15, min_y + height - 1, z + 15)
    }

    /// `orientBox`: a box of `width` × `height` × `depth` whose foot is at `foot` shifted by
    /// `off` (in the piece's local axes), extending towards `direction`.
    #[allow(clippy::too_many_arguments, reason = "mirrors the vanilla signature")]
    pub const fn orient_box(
        foot_x: i32,
        foot_y: i32,
        foot_z: i32,
        off_x: i32,
        off_y: i32,
        off_z: i32,
        width: i32,
        height: i32,
        depth: i32,
        direction: Direction,
    ) -> Self {
        let (y0, y1) = (foot_y + off_y, foot_y + height - 1 + off_y);
        match direction {
            Direction::North => Self::new(
                foot_x + off_x,
                y0,
                foot_z - depth + 1 + off_z,
                foot_x + width - 1 + off_x,
                y1,
                foot_z + off_z,
            ),
            Direction::West => Self::new(
                foot_x - depth + 1 + off_z,
                y0,
                foot_z + off_x,
                foot_x + off_z,
                y1,
                foot_z + width - 1 + off_x,
            ),
            Direction::East => Self::new(
                foot_x + off_z,
                y0,
                foot_z + off_x,
                foot_x + depth - 1 + off_z,
                y1,
                foot_z + width - 1 + off_x,
            ),
            _ => Self::new(
                foot_x + off_x,
                y0,
                foot_z + off_z,
                foot_x + width - 1 + off_x,
                y1,
                foot_z + depth - 1 + off_z,
            ),
        }
    }

    /// `intersects(other)`.
    pub const fn intersects(&self, other: &Self) -> bool {
        self.max_x >= other.min_x
            && self.min_x <= other.max_x
            && self.max_z >= other.min_z
            && self.min_z <= other.max_z
            && self.max_y >= other.min_y
            && self.min_y <= other.max_y
    }

    /// `intersects(minX, minZ, maxX, maxZ)`: the columns overlap, whatever the heights.
    pub const fn intersects_xz(&self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> bool {
        self.max_x >= min_x && self.min_x <= max_x && self.max_z >= min_z && self.min_z <= max_z
    }

    /// `isInside(pos)`.
    pub const fn is_inside(&self, pos: BlockPos) -> bool {
        self.is_inside_xyz(pos.x, pos.y, pos.z)
    }

    /// `isInside(x, y, z)`.
    pub const fn is_inside_xyz(&self, x: i32, y: i32, z: i32) -> bool {
        x >= self.min_x
            && x <= self.max_x
            && z >= self.min_z
            && z <= self.max_z
            && y >= self.min_y
            && y <= self.max_y
    }

    /// `encapsulate(other)`: grows this box to hold `other`.
    pub fn encapsulate(&mut self, other: &Self) {
        self.min_x = self.min_x.min(other.min_x);
        self.min_y = self.min_y.min(other.min_y);
        self.min_z = self.min_z.min(other.min_z);
        self.max_x = self.max_x.max(other.max_x);
        self.max_y = self.max_y.max(other.max_y);
        self.max_z = self.max_z.max(other.max_z);
    }

    /// `encapsulate(pos)`: grows this box to hold `pos`.
    pub fn encapsulate_pos(&mut self, pos: BlockPos) {
        self.encapsulate(&Self::at(pos));
    }

    /// `encapsulating(a, b)`.
    #[must_use]
    pub fn encapsulating(a: &Self, b: &Self) -> Self {
        let mut result = *a;
        result.encapsulate(b);
        result
    }

    /// `encapsulatingBoxes`: the smallest box holding every box, `None` without boxes.
    pub fn encapsulating_boxes<'b>(boxes: impl IntoIterator<Item = &'b Self>) -> Option<Self> {
        let mut boxes = boxes.into_iter();
        let mut result = *boxes.next()?;
        for next in boxes {
            result.encapsulate(next);
        }
        Some(result)
    }

    /// `encapsulatingPositions`: the smallest box holding every position.
    pub fn encapsulating_positions(positions: impl IntoIterator<Item = BlockPos>) -> Option<Self> {
        let mut positions = positions.into_iter();
        let mut result = Self::at(positions.next()?);
        for pos in positions {
            result.encapsulate_pos(pos);
        }
        Some(result)
    }

    /// `move(dx, dy, dz)`: shifts this box in place.
    pub fn move_by(&mut self, dx: i32, dy: i32, dz: i32) {
        *self = self.moved(dx, dy, dz);
    }

    /// `moved(dx, dy, dz)`: a shifted copy.
    #[must_use]
    pub const fn moved(&self, dx: i32, dy: i32, dz: i32) -> Self {
        Self {
            min_x: self.min_x + dx,
            min_y: self.min_y + dy,
            min_z: self.min_z + dz,
            max_x: self.max_x + dx,
            max_y: self.max_y + dy,
            max_z: self.max_z + dz,
        }
    }

    /// `inflatedBy(amount)`: grown by `amount` on every side.
    #[must_use]
    pub const fn inflated_by(&self, amount: i32) -> Self {
        self.inflated_by_xyz(amount, amount, amount)
    }

    /// `inflatedBy(x, y, z)`.
    #[must_use]
    pub const fn inflated_by_xyz(&self, x: i32, y: i32, z: i32) -> Self {
        Self::new(
            self.min_x - x,
            self.min_y - y,
            self.min_z - z,
            self.max_x + x,
            self.max_y + y,
            self.max_z + z,
        )
    }

    /// `getXSpan()`.
    pub const fn x_span(&self) -> i32 {
        self.max_x - self.min_x + 1
    }

    /// `getYSpan()`.
    pub const fn y_span(&self) -> i32 {
        self.max_y - self.min_y + 1
    }

    /// `getZSpan()`.
    pub const fn z_span(&self) -> i32 {
        self.max_z - self.min_z + 1
    }

    /// `getCenter()`.
    pub const fn center(&self) -> BlockPos {
        BlockPos::new(
            self.min_x + (self.max_x - self.min_x + 1) / 2,
            self.min_y + (self.max_y - self.min_y + 1) / 2,
            self.min_z + (self.max_z - self.min_z + 1) / 2,
        )
    }

    /// `forAllCorners`, in vanilla's order.
    pub const fn corners(&self) -> [BlockPos; 8] {
        let (a, b) = (self, self);
        [
            BlockPos::new(b.max_x, b.max_y, b.max_z),
            BlockPos::new(a.min_x, b.max_y, b.max_z),
            BlockPos::new(b.max_x, a.min_y, b.max_z),
            BlockPos::new(a.min_x, a.min_y, b.max_z),
            BlockPos::new(b.max_x, b.max_y, a.min_z),
            BlockPos::new(a.min_x, b.max_y, a.min_z),
            BlockPos::new(b.max_x, a.min_y, a.min_z),
            BlockPos::new(a.min_x, a.min_y, a.min_z),
        ]
    }

    /// `intersectingChunks()`: every chunk the box's columns touch, x fastest (vanilla's
    /// `ChunkPos.rangeClosed` order).
    pub fn intersecting_chunks(&self) -> impl Iterator<Item = ChunkPos> + use<> {
        let (min_x, max_x) = (self.min_x >> 4, self.max_x >> 4);
        let (min_z, max_z) = (self.min_z >> 4, self.max_z >> 4);
        (min_z..=max_z).flat_map(move |z| (min_x..=max_x).map(move |x| ChunkPos::new(x, z)))
    }

    /// The six ints of the NBT and codec form: min x, y, z, then max x, y, z.
    pub const fn to_array(&self) -> [i32; 6] {
        [
            self.min_x, self.min_y, self.min_z, self.max_x, self.max_y, self.max_z,
        ]
    }

    /// The box of the NBT and codec form (see [`BoundingBox::to_array`]).
    pub const fn from_array(values: [i32; 6]) -> Self {
        Self::new(
            values[0], values[1], values[2], values[3], values[4], values[5],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverted_bounds_are_sorted() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let bbox = BoundingBox::new(5, 2, 9, 1, 8, 3);
        assert_eq!(bbox.to_array(), [1, 2, 3, 5, 8, 9]);
    }

    #[test]
    fn center_rounds_like_vanilla() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let bbox = BoundingBox::new(-3, 0, 0, 0, 3, 1);
        assert_eq!(bbox.center(), BlockPos::new(-1, 2, 1));
    }

    #[test]
    fn orient_box_follows_direction() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(
            BoundingBox::orient_box(10, 64, 20, -1, 0, 0, 5, 3, 7, Direction::North).to_array(),
            [9, 64, 14, 13, 66, 20]
        );
        assert_eq!(
            BoundingBox::orient_box(10, 64, 20, -1, 0, 0, 5, 3, 7, Direction::East).to_array(),
            [10, 64, 19, 16, 66, 23]
        );
    }

    #[test]
    fn intersecting_chunks_cover_the_columns() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let bbox = BoundingBox::new(-1, 0, 15, 16, 0, 16);
        let chunks: Vec<_> = bbox.intersecting_chunks().collect();
        assert_eq!(
            chunks,
            vec![
                ChunkPos::new(-1, 0),
                ChunkPos::new(0, 0),
                ChunkPos::new(1, 0),
                ChunkPos::new(-1, 1),
                ChunkPos::new(0, 1),
                ChunkPos::new(1, 1),
            ]
        );
    }
}
