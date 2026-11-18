//! Block shapes and face occlusion masks from Plank's data probe (ADR 0013).
//!
//! Shapes are deduplicated box lists in block units, relative to the block's minimum corner.
//! Index [`EMPTY_SHAPE`] is the empty shape and [`FULL_SHAPE`] the full cube. Shapes of blocks
//! with a random offset (flowers, grass, bamboo, ...) are stored *without* the offset; collision,
//! outline and support shapes may lie off the 1/16 grid (chains, bamboo, lily pads, the lectern),
//! occlusion shapes never do.
//!
//! A face occlusion shape is the region of one block face that the block's occlusion shape
//! covers, as a 16×16 bit mask ([`FaceMask`]); the probe verified that every such shape lies on
//! the 1/16 grid, so the masks are exact. Light uses them for conditionally opaque states
//! (slabs, stairs, snow layers, ...; see [`crate::light`]).

/// An axis-aligned box: `[min_x, min_y, min_z, max_x, max_y, max_z]` in block units.
pub type Aabb = [f64; 6];

/// The index of the empty shape.
pub const EMPTY_SHAPE: u16 = 0;
/// The index of the full-cube shape.
pub const FULL_SHAPE: u16 = 1;

/// A block face, in vanilla's `Direction` order (the ordinal is the discriminant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face {
    /// −Y.
    Down = 0,
    /// +Y.
    Up = 1,
    /// −Z.
    North = 2,
    /// +Z.
    South = 3,
    /// −X.
    West = 4,
    /// +X.
    East = 5,
}

impl Face {
    /// Every face, in vanilla's order.
    pub const ALL: [Face; 6] = [
        Face::Down,
        Face::Up,
        Face::North,
        Face::South,
        Face::West,
        Face::East,
    ];

    /// Vanilla's ordinal (0..6).
    pub const fn ordinal(self) -> usize {
        self as usize
    }

    /// The opposite face.
    #[must_use]
    pub const fn opposite(self) -> Face {
        match self {
            Face::Down => Face::Up,
            Face::Up => Face::Down,
            Face::North => Face::South,
            Face::South => Face::North,
            Face::West => Face::East,
            Face::East => Face::West,
        }
    }
}

/// The covered part of one block face as a 16×16 grid of 1/16 cells.
///
/// Bit `v * 16 + u` (of the four words, lowest word first) is cell `(u, v)`, where `(u, v)` are
/// `(x, z)` for the down and up faces, `(x, y)` for north and south, and `(z, y)` for west and
/// east, each counted in sixteenths from the block's minimum corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FaceMask(pub [u64; 4]);

impl FaceMask {
    /// No cell covered.
    pub const EMPTY: FaceMask = FaceMask([0; 4]);
    /// Every cell covered.
    pub const FULL: FaceMask = FaceMask([u64::MAX; 4]);

    /// Whether no cell is covered.
    pub fn is_empty(self) -> bool {
        self == Self::EMPTY
    }

    /// Whether every cell is covered.
    pub fn is_full(self) -> bool {
        self == Self::FULL
    }

    /// The cells covered by either mask.
    #[must_use]
    pub fn union(self, other: FaceMask) -> FaceMask {
        let mut words = self.0;
        for (word, other) in words.iter_mut().zip(other.0) {
            *word |= other;
        }
        FaceMask(words)
    }

    /// Whether cell `(u, v)` (each `0..16`) is covered.
    pub fn contains(self, u: usize, v: usize) -> bool {
        let bit = v * 16 + u;
        bit < 256 && self.0[bit / 64] & (1 << (bit % 64)) != 0
    }

    /// The number of covered cells.
    pub fn count(self) -> u32 {
        self.0.iter().map(|w| w.count_ones()).sum()
    }
}

/// Vanilla's `Shapes.faceShapeOccludes` on masks: whether the touching faces `a` and `b` of two
/// neighbouring blocks together close the whole face (light cannot cross it).
pub fn face_occludes(a: FaceMask, b: FaceMask) -> bool {
    if a.is_full() || b.is_full() {
        return true;
    }
    if a.is_empty() && b.is_empty() {
        return false;
    }
    a.union(b).is_full()
}

/// The boxes of shape `index` (empty for an unknown index).
pub fn shape(index: u16) -> &'static [Aabb] {
    generated::SHAPES
        .get(usize::from(index))
        .copied()
        .unwrap_or(&[])
}

/// Number of distinct shapes.
pub fn shape_count() -> usize {
    generated::SHAPES.len()
}

/// Face mask `index` ([`FaceMask::EMPTY`] for an unknown index).
pub fn face_mask(index: u16) -> FaceMask {
    generated::FACE_MASKS
        .get(usize::from(index))
        .map_or(FaceMask::EMPTY, |words| FaceMask(*words))
}

/// The six masks of face set `index`, in [`Face::ALL`] order (`None` for an unknown index).
pub fn face_set(index: u16) -> Option<[FaceMask; 6]> {
    let set = generated::FACE_SETS.get(usize::from(index))?;
    Some(set.map(face_mask))
}

/// Number of distinct face sets.
pub fn face_set_count() -> usize {
    generated::FACE_SETS.len()
}

#[rustfmt::skip]
#[allow(clippy::unreadable_literal, clippy::excessive_precision)]
#[path = "generated/shapes.rs"]
mod generated;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_entries() {
        assert!(shape(EMPTY_SHAPE).is_empty());
        assert_eq!(shape(FULL_SHAPE), &[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
        assert!(face_mask(0).is_empty());
        assert!(face_mask(1).is_full());
    }

    #[test]
    fn shapes_are_inside_the_reach_of_a_block() {
        for index in 0..shape_count() {
            for b in shape(u16::try_from(index).unwrap()) {
                for axis in 0..3 {
                    assert!(b[axis] < b[axis + 3], "shape {index}: empty box {b:?}");
                    assert!(
                        b[axis] >= -1.0 && b[axis + 3] <= 2.0,
                        "shape {index}: {b:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn face_occlusion_rule() {
        let bottom_half = FaceMask([u64::MAX, u64::MAX, 0, 0]);
        let top_half = FaceMask([0, 0, u64::MAX, u64::MAX]);
        assert!(face_occludes(FaceMask::FULL, FaceMask::EMPTY));
        assert!(!face_occludes(FaceMask::EMPTY, FaceMask::EMPTY));
        assert!(!face_occludes(bottom_half, FaceMask::EMPTY));
        assert!(face_occludes(bottom_half, top_half));
        assert!(!face_occludes(bottom_half, bottom_half));
        assert!(bottom_half.contains(15, 7) && !bottom_half.contains(0, 8));
        assert_eq!(bottom_half.count(), 128);
    }

    #[test]
    fn opposite_faces() {
        for face in Face::ALL {
            assert_eq!(face.opposite().opposite(), face);
            assert_ne!(face.opposite(), face);
            assert_eq!(Face::ALL[face.ordinal()], face);
        }
    }
}
