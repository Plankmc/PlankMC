// Portions ported from Starlight, part of Moonrise by Spottedleaf, as shipped in Paper 26.3
// (paper-server/patches/features/0003-Moonrise-optimisation-patches.patch).
// Copyright (c) Spottedleaf and the Paper contributors.
// Licensed under the GNU General Public License v3.0. See LICENSE and THIRD_PARTY_NOTICES.md.

//! The per-state block facts the light engine reads: emission, dampening, whether the state is
//! "conditionally fully opaque" and, for those states, the six face occlusion masks.
//!
//! Ported from Starlight (Moonrise) by Spottedleaf, as shipped in Paper 26.3
//! (`0003-Moonrise-optimisation-patches.patch`), GPLv3. The direction order and the face test
//! follow Starlight's `AxisDirection` and Paper's `Shapes.faceShapeOccludes`.
//!
//! The engine is generic over [`LightTable`]. The production table is generated from the data
//! probe (design D1/D3); tests use [`SyntheticLightTable`].

/// The six axis directions in Starlight's order: +X, −X, +Z, −Z, +Y, −Y.
///
/// The order is relied upon: queue entries store direction sets as bits in this order, and
/// iterating them in this order decides which positions get written first (L9). Positive
/// directions are even, so `ordinal ^ 1` is the opposite direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// +X (east).
    PosX,
    /// −X (west).
    NegX,
    /// +Z (south).
    PosZ,
    /// −Z (north).
    NegZ,
    /// +Y (up).
    PosY,
    /// −Y (down).
    NegY,
}

impl Direction {
    /// All directions, in Starlight's order.
    pub const ALL: [Self; 6] = [
        Self::PosX,
        Self::NegX,
        Self::PosZ,
        Self::NegZ,
        Self::PosY,
        Self::NegY,
    ];

    /// The four horizontal directions, in Starlight's order.
    pub const HORIZONTAL: [Self; 4] = [Self::PosX, Self::NegX, Self::PosZ, Self::NegZ];

    /// Position in [`Direction::ALL`].
    pub const fn ordinal(self) -> usize {
        self as usize
    }

    /// The opposite direction.
    #[must_use]
    pub const fn opposite(self) -> Self {
        Self::ALL[self as usize ^ 1]
    }

    /// The unit step `[dx, dy, dz]`.
    pub const fn offset(self) -> [i32; 3] {
        match self {
            Self::PosX => [1, 0, 0],
            Self::NegX => [-1, 0, 0],
            Self::PosZ => [0, 0, 1],
            Self::NegZ => [0, 0, -1],
            Self::PosY => [0, 1, 0],
            Self::NegY => [0, -1, 0],
        }
    }

    /// The index of the same direction in vanilla's `Direction` order (down, up, north, south,
    /// west, east), which is how the data probe lists faces.
    pub const fn vanilla_ordinal(self) -> usize {
        match self {
            Self::NegY => 0,
            Self::PosY => 1,
            Self::NegZ => 2,
            Self::PosZ => 3,
            Self::NegX => 4,
            Self::PosX => 5,
        }
    }
}

/// The occluded region of one block face as a 16×16 grid of 1/16-block cells.
///
/// Cell `(u, v)` (each 0–15) is bit `u + 16·v` (word `bit / 64`, bit `bit % 64`), where `u` and
/// `v` are the two axes other than the face's normal, in x, y, z order: for ±X faces
/// `(u, v) = (y, z)`, for ±Y faces `(x, z)`, for ±Z faces `(x, y)`. Both faces of a shared
/// plane therefore use the same cells, which is all the face test needs. Vanilla's face
/// shapes are built on the 1/16 grid (checked by the probe, R6), so the masks are exact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FaceMask(pub [u64; 4]);

impl FaceMask {
    /// No occlusion.
    pub const EMPTY: Self = Self([0; 4]);
    /// The whole face is occluded.
    pub const FULL: Self = Self([u64::MAX; 4]);

    /// A mask with exactly the cells for which `covered(u, v)` is true.
    pub fn from_cells(covered: impl Fn(usize, usize) -> bool) -> Self {
        let mut words = [0u64; 4];
        for v in 0..16 {
            for u in 0..16 {
                if covered(u, v) {
                    let bit = u + 16 * v;
                    words[bit / 64] |= 1 << (bit % 64);
                }
            }
        }
        Self(words)
    }

    /// The face mask of a shape given as boxes `[x0, y0, z0, x1, y1, z1]` in 1/16 units
    /// (0–16): the cells covered by boxes that touch the face of `direction` (vanilla's
    /// `getFaceOcclusionShape` on a 1/16 grid).
    pub fn from_boxes(boxes: &[[u8; 6]], direction: Direction) -> Self {
        let (axis, at_max) = match direction {
            Direction::PosX => (0, true),
            Direction::NegX => (0, false),
            Direction::PosY => (1, true),
            Direction::NegY => (1, false),
            Direction::PosZ => (2, true),
            Direction::NegZ => (2, false),
        };
        let (a, b) = match axis {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        Self::from_cells(|u, v| {
            boxes.iter().any(|bx| {
                let touches = if at_max {
                    bx[axis + 3] == 16
                } else {
                    bx[axis] == 0
                };
                let inside =
                    |lo: u8, hi: u8, cell: usize| usize::from(lo) <= cell && cell < usize::from(hi);
                touches && inside(bx[a], bx[a + 3], u) && inside(bx[b], bx[b + 3], v)
            })
        })
    }

    /// Whether cell `(u, v)` is occluded.
    pub const fn contains(self, u: usize, v: usize) -> bool {
        let bit = (u & 15) + 16 * (v & 15);
        self.0[bit / 64] & (1 << (bit % 64)) != 0
    }

    /// Whether no cell is occluded.
    pub const fn is_empty(self) -> bool {
        self.0[0] == 0 && self.0[1] == 0 && self.0[2] == 0 && self.0[3] == 0
    }

    /// Whether every cell is occluded.
    pub const fn is_full(self) -> bool {
        self.0[0] == u64::MAX
            && self.0[1] == u64::MAX
            && self.0[2] == u64::MAX
            && self.0[3] == u64::MAX
    }

    /// The cells occluded by either mask.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self([
            self.0[0] | other.0[0],
            self.0[1] | other.0[1],
            self.0[2] | other.0[2],
            self.0[3] | other.0[3],
        ])
    }
}

/// `Shapes.faceShapeOccludes` on masks: light cannot cross a face when the two faces of the
/// shared plane together cover all of it (L5). Two empty faces never occlude.
pub fn faces_occlude(from: FaceMask, to: FaceMask) -> bool {
    from.union(to).is_full()
}

/// The light facts of one block state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LightProps {
    /// Light emission, 0–15 (`getLightEmission`).
    pub emission: u8,
    /// Light dampening, 0–15 (`getLightDampening`); a step into the block costs
    /// `max(1, dampening)`.
    pub dampening: u8,
    /// `canOcclude && useShapeForLightOcclusion`: the engine consults the state's face masks.
    pub conditionally_opaque: bool,
}

impl LightProps {
    /// Air: no emission, no dampening, not conditionally opaque.
    pub const AIR: Self = Self::new(0, 0);

    /// A state that is not conditionally opaque.
    pub const fn new(emission: u8, dampening: u8) -> Self {
        Self {
            emission,
            dampening,
            conditionally_opaque: false,
        }
    }

    /// A conditionally opaque state (its faces are consulted).
    pub const fn conditional(emission: u8, dampening: u8) -> Self {
        Self {
            emission,
            dampening,
            conditionally_opaque: true,
        }
    }
}

/// Where the engine reads block facts from, indexed by block state id.
///
/// Requirements on an implementation:
/// - state 0 is `minecraft:air` (the engine reads empty sections, missing sections and
///   positions outside the world as state 0) and must have [`LightProps::AIR`];
/// - emission and dampening are 0–15 and depend on the state only (R13);
/// - [`LightTable::face`] is only called for states whose props are conditionally opaque; it
///   returns the state's face occlusion mask toward `direction` (the face on the side of the
///   neighbour in that direction).
pub trait LightTable {
    /// The light facts of `state`. Unknown states should answer [`LightProps::AIR`].
    fn props(&self, state: u16) -> LightProps;

    /// The face occlusion mask of a conditionally opaque `state` toward `direction`.
    fn face(&self, state: u16, direction: Direction) -> FaceMask;
}

impl<T: LightTable + ?Sized> LightTable for &T {
    fn props(&self, state: u16) -> LightProps {
        (**self).props(state)
    }

    fn face(&self, state: u16, direction: Direction) -> FaceMask {
        (**self).face(state, direction)
    }
}

/// A [`LightTable`] filled by hand: every state is air unless set. For tests, benches and tools
/// that need light facts without the generated tables.
#[derive(Debug, Clone, Default)]
pub struct SyntheticLightTable {
    props: Vec<LightProps>,
    faces: Vec<Option<Box<[FaceMask; 6]>>>,
}

impl SyntheticLightTable {
    /// A table where every state is air.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the facts of a state that is not conditionally opaque.
    pub fn set(&mut self, state: u16, emission: u8, dampening: u8) -> &mut Self {
        self.put(state, LightProps::new(emission, dampening), None)
    }

    /// Sets a conditionally opaque state from its occlusion shape, given as boxes in 1/16
    /// units (see [`FaceMask::from_boxes`]).
    pub fn set_shape(
        &mut self,
        state: u16,
        emission: u8,
        dampening: u8,
        boxes: &[[u8; 6]],
    ) -> &mut Self {
        let faces = Direction::ALL.map(|direction| FaceMask::from_boxes(boxes, direction));
        self.set_faces(state, emission, dampening, faces)
    }

    /// Sets a conditionally opaque state from its six face masks, indexed by
    /// [`Direction::ordinal`].
    pub fn set_faces(
        &mut self,
        state: u16,
        emission: u8,
        dampening: u8,
        faces: [FaceMask; 6],
    ) -> &mut Self {
        self.put(
            state,
            LightProps::conditional(emission, dampening),
            Some(Box::new(faces)),
        )
    }

    fn put(
        &mut self,
        state: u16,
        props: LightProps,
        faces: Option<Box<[FaceMask; 6]>>,
    ) -> &mut Self {
        let index = usize::from(state);
        if self.props.len() <= index {
            self.props.resize(index + 1, LightProps::AIR);
            self.faces.resize(index + 1, None);
        }
        self.props[index] = props;
        self.faces[index] = faces;
        self
    }
}

impl LightTable for SyntheticLightTable {
    fn props(&self, state: u16) -> LightProps {
        self.props
            .get(usize::from(state))
            .copied()
            .unwrap_or(LightProps::AIR)
    }

    fn face(&self, state: u16, direction: Direction) -> FaceMask {
        self.faces
            .get(usize::from(state))
            .and_then(Option::as_deref)
            .map_or(FaceMask::EMPTY, |faces| faces[direction.ordinal()])
    }
}

/// The production table: the data probe's light facts in `plank_data::light` (ADR 0013).
///
/// The probe stores faces in vanilla order (down, up, north, south, west, east), which
/// [`Direction::vanilla_ordinal`] maps to. Masks are copied unchanged: both faces of a plane come
/// from the same table, so the engine's union test does not depend on the axis order inside a
/// mask.
#[derive(Debug, Clone, Copy, Default)]
pub struct VanillaLightTable;

impl LightTable for VanillaLightTable {
    fn props(&self, state: u16) -> LightProps {
        LightProps {
            emission: plank_data::light::emission(state),
            dampening: plank_data::light::dampening(state),
            conditionally_opaque: plank_data::light::is_conditionally_full_opaque(state),
        }
    }

    fn face(&self, state: u16, direction: Direction) -> FaceMask {
        plank_data::light::faces(state).map_or(FaceMask::EMPTY, |faces| {
            FaceMask(faces[direction.vanilla_ordinal()].0)
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn vanilla_table_reads_the_probe_data() {
        let table = VanillaLightTable;
        assert_eq!(table.props(0), LightProps::AIR);
        let count = u16::try_from(plank_data::light::state_count()).unwrap_or(u16::MAX);
        let mut conditional = 0;
        for state in 0..count {
            let props = table.props(state);
            assert_eq!(props.emission, plank_data::light::emission(state));
            if props.conditionally_opaque {
                conditional += 1;
                for direction in Direction::ALL {
                    let data =
                        plank_data::light::faces(state).map(|f| f[direction.vanilla_ordinal()].0);
                    assert_eq!(Some(table.face(state, direction).0), data);
                }
            }
        }
        assert!(
            conditional > 0,
            "slabs, stairs and the like are conditionally opaque"
        );
    }

    use super::*;

    #[test]
    fn direction_order_and_opposites() {
        for (i, direction) in Direction::ALL.into_iter().enumerate() {
            assert_eq!(direction.ordinal(), i);
            assert_eq!(direction.opposite().opposite(), direction);
            let [x, y, z] = direction.offset();
            let [ox, oy, oz] = direction.opposite().offset();
            assert_eq!((x + ox, y + oy, z + oz), (0, 0, 0));
        }
        assert_eq!(Direction::PosX.opposite(), Direction::NegX);
        assert_eq!(Direction::PosY.opposite(), Direction::NegY);
        assert_eq!(Direction::PosZ.vanilla_ordinal(), 3);
        assert_eq!(Direction::NegY.vanilla_ordinal(), 0);
    }

    #[test]
    fn face_masks_from_boxes() {
        // Bottom slab: full down face, empty up face, lower half on the sides.
        let slab = [[0, 0, 0, 16, 8, 16]];
        assert!(FaceMask::from_boxes(&slab, Direction::NegY).is_full());
        assert!(FaceMask::from_boxes(&slab, Direction::PosY).is_empty());
        let side = FaceMask::from_boxes(&slab, Direction::PosX);
        assert!(side.contains(7, 3)); // (y, z) = (7, 3)
        assert!(!side.contains(8, 3));
        let north = FaceMask::from_boxes(&slab, Direction::NegZ);
        assert!(north.contains(15, 7)); // (x, y) = (15, 7)
        assert!(!north.contains(15, 8));
        // A top slab's side faces complete a bottom slab's side faces.
        let top = [[0, 8, 0, 16, 16, 16]];
        let top_side = FaceMask::from_boxes(&top, Direction::NegX);
        assert!(faces_occlude(side, top_side));
        assert!(!faces_occlude(side, side));
        assert!(!faces_occlude(FaceMask::EMPTY, FaceMask::EMPTY));
        assert!(faces_occlude(FaceMask::EMPTY, FaceMask::FULL));
    }

    #[test]
    fn synthetic_table_defaults_to_air() {
        let mut table = SyntheticLightTable::new();
        table
            .set(5, 14, 0)
            .set_shape(9, 0, 0, &[[0, 0, 0, 16, 8, 16]]);
        assert_eq!(table.props(0), LightProps::AIR);
        assert_eq!(table.props(1000), LightProps::AIR);
        assert_eq!(table.props(5), LightProps::new(14, 0));
        assert!(table.props(9).conditionally_opaque);
        assert!(table.face(9, Direction::NegY).is_full());
        assert!(table.face(5, Direction::NegY).is_empty());
    }
}
