//! Integer world coordinates: blocks, chunks and chunk sections.

use std::fmt;

/// The position of a block in a world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct BlockPos {
    /// East (+) / west (−).
    pub x: i32,
    /// Up (+) / down (−).
    pub y: i32,
    /// South (+) / north (−).
    pub z: i32,
}

const PACKED_XZ_BITS: u32 = 26;
const PACKED_Y_BITS: u32 = 12;
const PACKED_XZ_MASK: i64 = (1 << PACKED_XZ_BITS) - 1;
const PACKED_Y_MASK: i64 = (1 << PACKED_Y_BITS) - 1;
const PACKED_Z_SHIFT: u32 = PACKED_Y_BITS;
const PACKED_X_SHIFT: u32 = PACKED_Y_BITS + PACKED_XZ_BITS;

impl BlockPos {
    /// Creates a block position.
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// Packs the position into a single `i64` the way vanilla does (`BlockPos.asLong`):
    /// 26 bits of X, 26 bits of Z, 12 bits of Y, from most to least significant.
    pub const fn pack(self) -> i64 {
        ((self.x as i64 & PACKED_XZ_MASK) << PACKED_X_SHIFT)
            | ((self.z as i64 & PACKED_XZ_MASK) << PACKED_Z_SHIFT)
            | (self.y as i64 & PACKED_Y_MASK)
    }

    /// Inverse of [`BlockPos::pack`]. Each field is sign-extended.
    #[allow(clippy::cast_possible_truncation)] // shifts leave at most 26 significant bits
    pub const fn unpack(packed: i64) -> Self {
        let x = (packed >> PACKED_X_SHIFT) as i32;
        let z =
            ((packed << (64 - PACKED_Z_SHIFT - PACKED_XZ_BITS)) >> (64 - PACKED_XZ_BITS)) as i32;
        let y = ((packed << (64 - PACKED_Y_BITS)) >> (64 - PACKED_Y_BITS)) as i32;
        Self { x, y, z }
    }

    /// The chunk containing this block.
    pub const fn chunk(self) -> ChunkPos {
        ChunkPos::new(self.x >> 4, self.z >> 4)
    }

    /// The chunk section containing this block.
    pub const fn section(self) -> SectionPos {
        SectionPos::new(self.x >> 4, self.y >> 4, self.z >> 4)
    }
}

impl fmt::Display for BlockPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}, {}, {}", self.x, self.y, self.z)
    }
}

/// The position of a 16×16 column of blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct ChunkPos {
    /// Chunk X (block X >> 4).
    pub x: i32,
    /// Chunk Z (block Z >> 4).
    pub z: i32,
}

impl ChunkPos {
    /// Creates a chunk position.
    pub const fn new(x: i32, z: i32) -> Self {
        Self { x, z }
    }

    /// Packs the position the way vanilla does (`ChunkPos.asLong`): X in the low 32 bits,
    /// Z in the high 32 bits.
    #[allow(clippy::cast_sign_loss)] // bit reinterpretation is intended
    pub const fn pack(self) -> i64 {
        (self.x as u32 as i64) | ((self.z as u32 as i64) << 32)
    }

    /// Unpacks [`Self::pack`] (`ChunkPos.unpack`).
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::cast_possible_truncation,
        reason = "bit reinterpretation is intended"
    )]
    pub const fn unpack(packed: i64) -> Self {
        Self {
            x: packed as u32 as i32,
            z: (packed >> 32) as u32 as i32,
        }
    }

    /// Chebyshev (square) distance between two chunks, as used for view distance checks.
    pub const fn chebyshev_distance(self, other: Self) -> u32 {
        let dx = self.x.abs_diff(other.x);
        let dz = self.z.abs_diff(other.z);
        if dx > dz { dx } else { dz }
    }

    /// The block X coordinate of the chunk's west edge.
    pub const fn min_block_x(self) -> i32 {
        self.x << 4
    }

    /// The block Z coordinate of the chunk's north edge.
    pub const fn min_block_z(self) -> i32 {
        self.z << 4
    }
}

impl fmt::Display for ChunkPos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}, {}]", self.x, self.z)
    }
}

/// The position of a 16×16×16 chunk section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SectionPos {
    /// Section X (block X >> 4).
    pub x: i32,
    /// Section Y (block Y >> 4).
    pub y: i32,
    /// Section Z (block Z >> 4).
    pub z: i32,
}

impl SectionPos {
    /// Creates a section position.
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// The chunk column this section belongs to.
    pub const fn chunk(self) -> ChunkPos {
        ChunkPos::new(self.x, self.z)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn packs_like_vanilla() {
        // Values cross-checked against vanilla's BlockPos.asLong.
        assert_eq!(BlockPos::new(0, 0, 0).pack(), 0);
        assert_eq!(BlockPos::new(1, 0, 0).pack(), 1 << 38);
        assert_eq!(BlockPos::new(0, 0, 1).pack(), 1 << 12);
        assert_eq!(BlockPos::new(0, 1, 0).pack(), 1);
        assert_eq!(BlockPos::new(-1, -1, -1).pack(), -1);
    }

    #[test]
    fn chunk_of_negative_block() {
        assert_eq!(BlockPos::new(-1, 64, -17).chunk(), ChunkPos::new(-1, -2));
        assert_eq!(BlockPos::new(15, 64, 16).chunk(), ChunkPos::new(0, 1));
    }

    proptest! {
        #[test]
        fn pack_roundtrip(
            x in -(1i32 << 25)..(1i32 << 25),
            y in -(1i32 << 11)..(1i32 << 11),
            z in -(1i32 << 25)..(1i32 << 25),
        ) {
            let pos = BlockPos::new(x, y, z);
            prop_assert_eq!(BlockPos::unpack(pos.pack()), pos);
        }
    }
}
