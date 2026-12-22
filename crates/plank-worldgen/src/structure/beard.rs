//! The beardifier (`Beardifier`): the density contribution of nearby structure pieces and
//! jigsaw junctions, per terrain adaptation kind.
//!
//! For one terrain chunk, [`Beardifier::for_starts`] collects, from the starts the chunk
//! references whose structure adapts the terrain:
//!
//! * a [`Rigid`] for every piece within 12 blocks of the chunk that is either a rigid jigsaw
//!   piece (with its ground level delta) or not a jigsaw piece at all (delta 0);
//! * every jigsaw junction whose source column is within 12 blocks of the chunk, whatever the
//!   projection of its piece.
//!
//! The affected box is every collected piece box and junction source, inflated by 24 blocks;
//! outside it the contribution is exactly zero. Inside, [`Beardifier::sample`] adds, in `f32`
//! and in collection order (rigids first, then junctions):
//!
//! * `beard_thin` and `beard_box`: 0.8 times the beard kernel, a Gaussian over the horizontal
//!   distance to the box and the vertical distance to the ground (`beard_thin`) or to the
//!   ground-to-top span (`beard_box`), signed by the height above the ground so the terrain is
//!   raised below the structure and carved above it;
//! * `bury`: a cone of radius 6 around the box, vertical distances halved;
//! * `encapsulate`: 0.8 times the same cone with every distance halved;
//! * junctions: 0.4 times the beard kernel around the junction source.
//!
//! The kernel table is computed in `f64` with `pow(e, -d² / 16)` and stored as `f32`, and the
//! sign factor uses the bit-trick inverse square root, both as vanilla does, so the result is
//! bit-exact.

use std::sync::LazyLock;

use plank_types::ChunkPos;

use super::bbox::BoundingBox;
use super::types::{JigsawJunction, Piece, Projection, StructureStart, TerrainAdaptation};

/// `BEARD_KERNEL_RADIUS`: how far, in blocks, a piece reaches into the chunk's terrain.
pub const KERNEL_RADIUS: i32 = 12;

/// `BEARD_KERNEL_SIZE`: the kernel's edge length.
const KERNEL_SIZE: i32 = 24;

/// How much the affected box grows around the collected pieces and junctions.
const AFFECTED_INFLATION: i32 = 24;

/// The beard kernel, indexed by `z * 576 + x * 24 + y` with each coordinate offset by
/// [`KERNEL_RADIUS`].
static KERNEL: LazyLock<Box<[f32]>> = LazyLock::new(|| {
    let mut kernel = vec![0.0_f32; 13_824].into_boxed_slice();
    for zi in 0..KERNEL_SIZE {
        for xi in 0..KERNEL_SIZE {
            for yi in 0..KERNEL_SIZE {
                kernel[kernel_index(xi, yi, zi)] =
                    kernel_value(xi - KERNEL_RADIUS, yi - KERNEL_RADIUS, zi - KERNEL_RADIUS);
            }
        }
    }
    kernel
});

/// `Beardifier.Rigid`: a piece box that reshapes the terrain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rigid {
    /// The piece's bounding box.
    pub bbox: BoundingBox,
    /// The structure's terrain adaptation.
    pub adaptation: TerrainAdaptation,
    /// The ground level relative to the box bottom (`getGroundLevelDelta()`; 0 for pieces
    /// outside jigsaw structures).
    pub ground_level_delta: i32,
}

/// The beardifier of one terrain chunk: the pieces and junctions that reshape it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Beardifier {
    rigids: Vec<Rigid>,
    junctions: Vec<JigsawJunction>,
    affected: Option<BoundingBox>,
}

/// Collects, for one terrain chunk, the rigids and junctions its beardifier keeps,
/// in visit order: a piece's rigid entry (when it has one) lands before its
/// junctions, and every collected box is folded into the covered region at the
/// same point.
struct StartCollector {
    chunk: ChunkPos,
    rigids: Vec<Rigid>,
    junctions: Vec<JigsawJunction>,
    covered: Option<BoundingBox>,
}

impl StartCollector {
    fn new(chunk: ChunkPos) -> Self {
        Self {
            chunk,
            rigids: Vec::new(),
            junctions: Vec::new(),
            covered: None,
        }
    }

    fn cover(&mut self, bbox: &BoundingBox) {
        match self.covered.as_mut() {
            Some(covered) => covered.encapsulate(bbox),
            None => self.covered = Some(*bbox),
        }
    }

    fn collect_piece(&mut self, piece: &dyn Piece, adaptation: TerrainAdaptation) {
        if !piece.header().is_close_to_chunk(self.chunk, KERNEL_RADIUS) {
            return;
        }
        let bbox = piece.bbox();
        let Some(view) = piece.jigsaw() else {
            self.rigids.push(Rigid {
                bbox,
                adaptation,
                ground_level_delta: 0,
            });
            self.cover(&bbox);
            return;
        };
        if view.projection == Projection::Rigid {
            self.rigids.push(Rigid {
                bbox,
                adaptation,
                ground_level_delta: view.ground_level_delta,
            });
            self.cover(&bbox);
        }
        for junction in view.junctions {
            self.collect_junction(junction);
        }
    }

    fn collect_junction(&mut self, junction: &JigsawJunction) {
        let (min_x, min_z) = (self.chunk.x * 16, self.chunk.z * 16);
        let (source_x, source_z) = (junction.source_x, junction.source_z);
        // The bounds are strict: a source exactly this far out is not collected.
        if source_x > min_x - KERNEL_RADIUS
            && source_z > min_z - KERNEL_RADIUS
            && source_x < min_x + 15 + KERNEL_RADIUS
            && source_z < min_z + 15 + KERNEL_RADIUS
        {
            self.junctions.push(*junction);
            self.cover(&BoundingBox::new(
                source_x,
                junction.source_ground_y,
                source_z,
                source_x,
                junction.source_ground_y,
                source_z,
            ));
        }
    }

    fn finish(self) -> Beardifier {
        match self.covered {
            Some(covered) => Beardifier::new(
                self.rigids,
                self.junctions,
                Some(covered.inflated_by(AFFECTED_INFLATION)),
            ),
            None => Beardifier::EMPTY,
        }
    }
}

impl Beardifier {
    /// `Beardifier.EMPTY`: no contribution anywhere.
    pub const EMPTY: Self = Self {
        rigids: Vec::new(),
        junctions: Vec::new(),
        affected: None,
    };

    /// A beardifier from explicit parts. `affected` bounds where [`Self::sample`] is not
    /// zero; `None` makes it zero everywhere.
    pub const fn new(
        rigids: Vec<Rigid>,
        junctions: Vec<JigsawJunction>,
        affected: Option<BoundingBox>,
    ) -> Self {
        Self {
            rigids,
            junctions,
            affected,
        }
    }

    /// `forStructuresInChunk`: the beardifier for terrain chunk `chunk` from the starts it
    /// references, in the order the caller gives them (vanilla takes the chunk's references
    /// map; the order only matters for the rounding of overlapping contributions). Invalid
    /// starts and structures with no terrain adaptation are skipped.
    pub fn for_starts<'s>(
        chunk: ChunkPos,
        starts: impl IntoIterator<Item = &'s StructureStart>,
    ) -> Self {
        let mut collector = StartCollector::new(chunk);
        for start in starts {
            let Some(structure) = start.structure.as_ref() else {
                continue;
            };
            let adaptation = structure.terrain_adaptation;
            if adaptation == TerrainAdaptation::None || start.pieces.is_empty() {
                continue;
            }
            for piece in &start.pieces {
                collector.collect_piece(piece.as_ref(), adaptation);
            }
        }
        collector.finish()
    }

    /// Whether this beardifier contributes nothing anywhere.
    pub const fn is_empty(&self) -> bool {
        self.affected.is_none()
    }

    /// The box outside which the contribution is zero.
    pub const fn affected_box(&self) -> Option<BoundingBox> {
        self.affected
    }

    /// The collected pieces.
    pub fn rigids(&self) -> &[Rigid] {
        &self.rigids
    }

    /// The collected junctions.
    pub fn junctions(&self) -> &[JigsawJunction] {
        &self.junctions
    }

    /// `sampleValue`: the density contribution at a block.
    pub fn sample(&self, x: i32, y: i32, z: i32) -> f32 {
        match self.affected {
            Some(affected) if affected.is_inside_xyz(x, y, z) => self.sample_unchecked(x, y, z),
            _ => 0.0,
        }
    }

    fn sample_unchecked(&self, x: i32, y: i32, z: i32) -> f32 {
        // The running sum starts at +0.0 and is never -0.0 (only -0.0 + -0.0 is -0.0
        // under round-to-nearest, and the start is +0.0), so skipping a term that is
        // exactly +0.0 cannot change the sum: `value + 0.0 == value` for every value
        // the sum takes here. Each skip below is a case where the term the plain loop
        // would add is exactly +0.0:
        //
        // * `None` adds the literal 0.0.
        // * Beard kinds add `beard_contribution(...) * scale`, and out of kernel range
        //   `beard_contribution` returns the literal 0.0; dx and dz are box distances
        //   (>= 0), so dx >= 12 (or dz) is out of range, dy >= 12 is out of range for
        //   `BeardBox` (dy >= 0), and for `BeardThin` dy is the signed height above the
        //   ground, out of range exactly when dy < -12 or dy >= 12. Junctions use the
        //   signed offsets directly, out of range when any lies outside [-12, 12).
        // * `Bury` adds `bury_contribution(dx, dy / 2, dz)`, which is the literal 0.0
        //   when the squared distance is >= 36.0. One squared term alone reaches 36.0
        //   when dx >= 6 or dz >= 6 (the integers convert to floats >= 6.0), or when
        //   |dy| >= 12 so |dy / 2| >= 6.0; the other terms are squares (>= 0.0, never
        //   NaN here), so the f32 sum is >= 36.0 as well.
        // * `Encapsulate` halves every distance, so one term reaches 36.0 squared
        //   when dx, dy or dz is >= 12, and `0.0 * 0.8` is +0.0.
        //
        // Piece and junction order is unchanged, every kept term is computed with the
        // same operations in the same precision as before, and no operation is
        // reassociated or fused.
        let mut value = 0.0_f32;
        for rigid in &self.rigids {
            let bbox = &rigid.bbox;
            match rigid.adaptation {
                TerrainAdaptation::None => {}
                TerrainAdaptation::BeardThin => {
                    let dx = 0.max((bbox.min_x - x).max(x - bbox.max_x));
                    if dx >= KERNEL_RADIUS {
                        continue;
                    }
                    let dz = 0.max((bbox.min_z - z).max(z - bbox.max_z));
                    if dz >= KERNEL_RADIUS {
                        continue;
                    }
                    let dy = y - (bbox.min_y + rigid.ground_level_delta);
                    if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dy) {
                        continue;
                    }
                    value += beard_contribution(dx, dy, dz, dy) * 0.8;
                }
                TerrainAdaptation::BeardBox => {
                    let dx = 0.max((bbox.min_x - x).max(x - bbox.max_x));
                    if dx >= KERNEL_RADIUS {
                        continue;
                    }
                    let dz = 0.max((bbox.min_z - z).max(z - bbox.max_z));
                    if dz >= KERNEL_RADIUS {
                        continue;
                    }
                    let ground_y = bbox.min_y + rigid.ground_level_delta;
                    let dy = 0.max((ground_y - y).max(y - bbox.max_y));
                    if dy >= KERNEL_RADIUS {
                        continue;
                    }
                    value += beard_contribution(dx, dy, dz, y - ground_y) * 0.8;
                }
                TerrainAdaptation::Bury => {
                    let dx = 0.max((bbox.min_x - x).max(x - bbox.max_x));
                    if dx >= 6 {
                        continue;
                    }
                    let dz = 0.max((bbox.min_z - z).max(z - bbox.max_z));
                    if dz >= 6 {
                        continue;
                    }
                    let dy = y - (bbox.min_y + rigid.ground_level_delta);
                    if dy >= 12 || dy <= -12 {
                        continue;
                    }
                    value += bury_contribution(int_f32(dx), half(dy), int_f32(dz));
                }
                TerrainAdaptation::Encapsulate => {
                    let dx = 0.max((bbox.min_x - x).max(x - bbox.max_x));
                    if dx >= 2 * KERNEL_RADIUS {
                        continue;
                    }
                    let dz = 0.max((bbox.min_z - z).max(z - bbox.max_z));
                    if dz >= 2 * KERNEL_RADIUS {
                        continue;
                    }
                    let dy = 0.max((bbox.min_y - y).max(y - bbox.max_y));
                    if dy >= 2 * KERNEL_RADIUS {
                        continue;
                    }
                    value += bury_contribution(half(dx), half(dy), half(dz)) * 0.8;
                }
            }
        }
        for junction in &self.junctions {
            let dx = x - junction.source_x;
            if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dx) {
                continue;
            }
            let dy = y - junction.source_ground_y;
            if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dy) {
                continue;
            }
            let dz = z - junction.source_z;
            if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dz) {
                continue;
            }
            value += beard_contribution(dx, dy, dz, dy) * 0.4;
        }
        value
    }
}

/// One rigid reduced to what a single (x, z) column needs: the horizontal box
/// distances and the vertical bounds, with the ground level folded in.
#[derive(Debug, Clone, Copy)]
struct PreparedRigid {
    adaptation: TerrainAdaptation,
    dx: i32,
    dz: i32,
    ground_y: i32,
    min_y: i32,
    max_y: i32,
}

/// One junction reduced to its signed horizontal offsets from the column.
#[derive(Debug, Clone, Copy)]
struct PreparedJunction {
    dx: i32,
    dz: i32,
    source_ground_y: i32,
}

/// The beardifier reduced for one (x, z) column, for sampling every y in it.
///
/// Preparing a column keeps, in their original order, exactly the pieces and
/// junctions whose term is not provably +0.0 for the whole column: the same
/// per-axis ranges as the point sampler's skips (`None` always, beard kinds at
/// horizontal distance >= 12, `Bury` at >= 6, `Encapsulate` at >= 24, junctions
/// outside [-12, 12)). Sampling then applies the vertical half of those skips
/// per point and computes every kept term with the same operations, precision
/// and order as the point sampler, so its results are bit-identical to the
/// unchecked point sum.
#[derive(Debug, Default)]
pub(crate) struct PreparedColumn {
    rigids: Vec<PreparedRigid>,
    junctions: Vec<PreparedJunction>,
}

impl PreparedColumn {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn prepare(&mut self, beardifier: &Beardifier, x: i32, z: i32) {
        self.rigids.clear();
        self.junctions.clear();
        for rigid in &beardifier.rigids {
            let limit = match rigid.adaptation {
                TerrainAdaptation::None => continue,
                TerrainAdaptation::Bury => 6,
                TerrainAdaptation::Encapsulate => 2 * KERNEL_RADIUS,
                TerrainAdaptation::BeardThin | TerrainAdaptation::BeardBox => KERNEL_RADIUS,
            };
            let bbox = &rigid.bbox;
            let dx = 0.max((bbox.min_x - x).max(x - bbox.max_x));
            if dx >= limit {
                continue;
            }
            let dz = 0.max((bbox.min_z - z).max(z - bbox.max_z));
            if dz >= limit {
                continue;
            }
            self.rigids.push(PreparedRigid {
                adaptation: rigid.adaptation,
                dx,
                dz,
                ground_y: bbox.min_y + rigid.ground_level_delta,
                min_y: bbox.min_y,
                max_y: bbox.max_y,
            });
        }
        for junction in &beardifier.junctions {
            let dx = x - junction.source_x;
            if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dx) {
                continue;
            }
            let dz = z - junction.source_z;
            if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dz) {
                continue;
            }
            self.junctions.push(PreparedJunction {
                dx,
                dz,
                source_ground_y: junction.source_ground_y,
            });
        }
    }

    pub(crate) fn sample(&self, y: i32) -> f32 {
        let mut value = 0.0_f32;
        for rigid in &self.rigids {
            match rigid.adaptation {
                TerrainAdaptation::None => {}
                TerrainAdaptation::BeardThin => {
                    let dy = y - rigid.ground_y;
                    if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dy) {
                        continue;
                    }
                    value += beard_contribution(rigid.dx, dy, rigid.dz, dy) * 0.8;
                }
                TerrainAdaptation::BeardBox => {
                    let dy = 0.max((rigid.ground_y - y).max(y - rigid.max_y));
                    if dy >= KERNEL_RADIUS {
                        continue;
                    }
                    value += beard_contribution(rigid.dx, dy, rigid.dz, y - rigid.ground_y) * 0.8;
                }
                TerrainAdaptation::Bury => {
                    let dy = y - rigid.ground_y;
                    if dy >= 12 || dy <= -12 {
                        continue;
                    }
                    value += bury_contribution(int_f32(rigid.dx), half(dy), int_f32(rigid.dz));
                }
                TerrainAdaptation::Encapsulate => {
                    let dy = 0.max((rigid.min_y - y).max(y - rigid.max_y));
                    if dy >= 2 * KERNEL_RADIUS {
                        continue;
                    }
                    value += bury_contribution(half(rigid.dx), half(dy), half(rigid.dz)) * 0.8;
                }
            }
        }
        for junction in &self.junctions {
            let dy = y - junction.source_ground_y;
            if !(-KERNEL_RADIUS..KERNEL_RADIUS).contains(&dy) {
                continue;
            }
            value += beard_contribution(junction.dx, dy, junction.dz, dy) * 0.4;
        }
        value
    }
}

/// Java's `int` to `float` conversion (round to nearest).
#[allow(
    clippy::cast_precision_loss,
    reason = "Java's int to float widening rounds the same way"
)]
const fn int_f32(value: i32) -> f32 {
    value as f32
}

/// `value / 2.0F` in `f32`.
fn half(value: i32) -> f32 {
    int_f32(value) / 2.0
}

const fn kernel_index(xi: i32, yi: i32, zi: i32) -> usize {
    // The callers keep each coordinate in 0..24, so the index is in 0..13_824.
    #[allow(
        clippy::cast_sign_loss,
        reason = "the coordinates are checked to be in 0..24"
    )]
    let index = (zi * KERNEL_SIZE * KERNEL_SIZE + xi * KERNEL_SIZE + yi) as usize;
    index
}

/// `computeBeardContribution(dx, dy, dz)`, narrowed to `f32` as the table stores it.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the table stores the double result as float, like vanilla"
)]
fn kernel_value(dx: i32, dy: i32, dz: i32) -> f32 {
    let (x, y, z) = (f64::from(dx), f64::from(dy) + 0.5, f64::from(dz));
    let distance_sq = x * x + y * y + z * z;
    std::f64::consts::E.powf(-distance_sq / 16.0) as f32
}

/// `getBuryContribution`: a cone of radius 6.
fn bury_contribution(dx: f32, dy: f32, dz: f32) -> f32 {
    let distance_sq = dx * dx + dy * dy + dz * dz;
    if distance_sq >= 36.0 {
        0.0
    } else {
        1.0 - sqrt_f32(distance_sq) / 6.0
    }
}

/// `getBeardContribution`: the kernel value at the offset, signed and scaled by the height
/// above the ground.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla narrows the double inverse square root to float"
)]
fn beard_contribution(along_x: i32, up_y: i32, along_z: i32, height_over_ground: i32) -> f32 {
    let column = along_x + KERNEL_RADIUS;
    let level = up_y + KERNEL_RADIUS;
    let row = along_z + KERNEL_RADIUS;
    if !(in_kernel(column) && in_kernel(level) && in_kernel(row)) {
        return 0.0;
    }
    // The half offset and the squared-distance sum keep their x, y, z term order,
    // and the halving of the distance happens before the inverse square root.
    let raised = int_f32(height_over_ground) + 0.5;
    let distance_sq =
        int_f32(along_x) * int_f32(along_x) + raised * raised + int_f32(along_z) * int_f32(along_z);
    let inverse = fast_inv_sqrt(f64::from(distance_sq / 2.0)) as f32;
    (-raised * inverse / 2.0) * KERNEL[kernel_index(column, level, row)]
}

const fn in_kernel(index: i32) -> bool {
    index >= 0 && index < KERNEL_SIZE
}

/// `Mth.sqrt(float)`: the double square root narrowed to float.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Mth.sqrt narrows the double square root to float"
)]
fn sqrt_f32(value: f32) -> f32 {
    f64::from(value).sqrt() as f32
}

/// `Mth.fastInvSqrt(double)`: the bit-trick estimate with one Newton step.
#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "the estimate reinterprets the double's bits as a signed long, like Java"
)]
fn fast_inv_sqrt(x: f64) -> f64 {
    let half_x = 0.5 * x;
    let bits = 0x5FE6_EB50_C7B5_37AA_i64.wrapping_sub((x.to_bits() as i64) >> 1);
    let y = f64::from_bits(bits as u64);
    y * (1.5 - half_x * y * y)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use plank_nbt::Compound;
    use plank_types::ChunkPos;

    use super::*;
    use crate::structure::{
        JigsawPieceView, Piece, PieceHeader, PostProcessContext, StructureRegistry,
    };

    /// `(hash, kernel[0], kernel[centre], kernel[777])` from the jar (`BEARD_KERNEL`).
    const ORACLE_KERNEL: (u64, u32, u32, u32) =
        (0x2790_3e41_20c0_2159, 0x2c89_d3ac, 0x3f7c_07f5, 0x3907_9d64);

    /// `(case, points, nonzero, hash)` of the real `Beardifier` over the sample grid.
    const ORACLE_CASES: &[(&str, u32, u32, u64)] = &[
        ("thin", 79_376, 1_596, 0x097a_4e4e_ea89_6bbe),
        ("box", 79_376, 1_584, 0xb34d_2e05_361d_7a7a),
        ("bury", 79_376, 785, 0xae7c_812a_6e5b_8837),
        ("encapsulate", 79_376, 1_748, 0x383a_0a9b_56fc_3a29),
        ("none", 79_376, 0, 0xbe80_fcb4_78d6_9c65),
        ("junctions", 79_376, 1_352, 0x3fa7_c3ba_51fb_46be),
        ("all", 79_376, 6_105, 0x8ec3_8663_63fd_2ad3),
    ];

    /// `(case, x, y, z, float bits)` samples of the real `Beardifier`.
    const ORACLE_SAMPLES: &[(&str, i32, i32, i32, u32)] = &[
        ("thin", -31, 51, -6, 0x2dcd_26cb),
        ("thin", -1, 66, 12, 0xbd8c_60dd),
        ("box", 20, 42, -21, 0x2faa_972f),
        ("box", 38, 75, -18, 0xb812_1055),
        ("bury", -55, 18, -21, 0x3c65_2840),
        ("encapsulate", -49, 3, -42, 0x3ce7_a64d),
        ("encapsulate", -31, 30, -24, 0x3f08_8888),
        ("junctions", -19, 51, -15, 0x2d2f_bbbb),
        ("junctions", 14, 72, 12, 0xb8bd_0e84),
        ("all", -55, 18, -21, 0x3c65_2840),
        ("all", -34, 39, -36, 0x3e4c_cccd),
        ("all", -19, 3, -36, 0x3e3d_cffd),
        ("all", -1, 63, -3, 0x3d34_c8a8),
        ("all", 17, 60, 18, 0x39dd_d555),
        ("all", 29, 60, 15, 0x3572_319d),
        ("all", 50, 45, 6, 0x36cf_0baa),
    ];

    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    fn fnv(hash: u64, value: f32) -> u64 {
        (hash ^ u64::from(value.to_bits())).wrapping_mul(FNV_PRIME)
    }

    fn rigid(
        adaptation: TerrainAdaptation,
        ground_level_delta: i32,
        min: (i32, i32, i32),
        max: (i32, i32, i32),
    ) -> Rigid {
        Rigid {
            bbox: BoundingBox::new(min.0, min.1, min.2, max.0, max.1, max.2),
            adaptation,
            ground_level_delta,
        }
    }

    const fn junction(
        x: i32,
        y: i32,
        z: i32,
        delta_y: i32,
        projection: Projection,
    ) -> JigsawJunction {
        JigsawJunction {
            source_x: x,
            source_ground_y: y,
            source_z: z,
            delta_y,
            dest_projection: projection,
        }
    }

    /// The affected box the oracle harness builds: every box and junction source, inflated.
    fn beardifier(rigids: Vec<Rigid>, junctions: Vec<JigsawJunction>) -> Beardifier {
        let mut boxes: Vec<BoundingBox> = rigids.iter().map(|rigid| rigid.bbox).collect();
        boxes.extend(junctions.iter().map(|junction| {
            BoundingBox::new(
                junction.source_x,
                junction.source_ground_y,
                junction.source_z,
                junction.source_x,
                junction.source_ground_y,
                junction.source_z,
            )
        }));
        let affected = BoundingBox::encapsulating_boxes(&boxes).map(|bbox| bbox.inflated_by(24));
        Beardifier::new(rigids, junctions, affected)
    }

    /// The original sampler, kept as the oracle for bit-pattern comparisons: the plain
    /// per-piece loop with no early exits.
    fn oracle_sample_unchecked(beardifier: &Beardifier, x: i32, y: i32, z: i32) -> f32 {
        let mut value = 0.0_f32;
        for rigid in &beardifier.rigids {
            let bbox = &rigid.bbox;
            let dx = 0.max((bbox.min_x - x).max(x - bbox.max_x));
            let dz = 0.max((bbox.min_z - z).max(z - bbox.max_z));
            let ground_y = bbox.min_y + rigid.ground_level_delta;
            let dy_to_ground = y - ground_y;
            let dy = match rigid.adaptation {
                TerrainAdaptation::None => 0,
                TerrainAdaptation::Bury | TerrainAdaptation::BeardThin => dy_to_ground,
                TerrainAdaptation::BeardBox => 0.max((ground_y - y).max(y - bbox.max_y)),
                TerrainAdaptation::Encapsulate => 0.max((bbox.min_y - y).max(y - bbox.max_y)),
            };
            value += match rigid.adaptation {
                TerrainAdaptation::None => 0.0,
                TerrainAdaptation::Bury => bury_contribution(int_f32(dx), half(dy), int_f32(dz)),
                TerrainAdaptation::BeardThin | TerrainAdaptation::BeardBox => {
                    beard_contribution(dx, dy, dz, dy_to_ground) * 0.8
                }
                TerrainAdaptation::Encapsulate => {
                    bury_contribution(half(dx), half(dy), half(dz)) * 0.8
                }
            };
        }
        for junction in &beardifier.junctions {
            let dx = x - junction.source_x;
            let dy = y - junction.source_ground_y;
            let dz = z - junction.source_z;
            value += beard_contribution(dx, dy, dz, dy) * 0.4;
        }
        value
    }

    /// The original `sample`: the affected-box check, then the plain loop.
    fn oracle_sample(beardifier: &Beardifier, x: i32, y: i32, z: i32) -> f32 {
        match beardifier.affected {
            Some(affected) if affected.is_inside_xyz(x, y, z) => {
                oracle_sample_unchecked(beardifier, x, y, z)
            }
            _ => 0.0,
        }
    }

    /// Every point of `bounds` (step 1) must give the same float bits from the sampler
    /// and from the oracle.
    fn assert_box_matches_oracle(beardifier: &Beardifier, bounds: &BoundingBox) {
        for x in bounds.min_x..=bounds.max_x {
            for y in bounds.min_y..=bounds.max_y {
                for z in bounds.min_z..=bounds.max_z {
                    assert_eq!(
                        beardifier.sample(x, y, z).to_bits(),
                        oracle_sample(beardifier, x, y, z).to_bits(),
                        "sample differs at {x} {y} {z}"
                    );
                }
            }
        }
    }

    /// The whole affected box at step 3 (two blocks past every edge included), plus
    /// every point of each piece box and junction source inflated past the kernel and
    /// cone reach, where the exact-zero skips apply.
    fn assert_matches_oracle(beardifier: &Beardifier) {
        let Some(affected) = beardifier.affected else {
            assert_eq!(beardifier.sample(0, 0, 0).to_bits(), 0);
            return;
        };
        let bounds = affected.inflated_by(2);
        let mut x = bounds.min_x;
        while x <= bounds.max_x {
            let mut y = bounds.min_y;
            while y <= bounds.max_y {
                let mut z = bounds.min_z;
                while z <= bounds.max_z {
                    assert_eq!(
                        beardifier.sample(x, y, z).to_bits(),
                        oracle_sample(beardifier, x, y, z).to_bits(),
                        "sample differs at {x} {y} {z}"
                    );
                    z += 3;
                }
                y += 3;
            }
            x += 3;
        }
        for rigid in beardifier.rigids() {
            assert_box_matches_oracle(beardifier, &rigid.bbox.inflated_by(KERNEL_RADIUS + 1));
        }
        for junction in beardifier.junctions() {
            let source = BoundingBox::new(
                junction.source_x,
                junction.source_ground_y,
                junction.source_z,
                junction.source_x,
                junction.source_ground_y,
                junction.source_z,
            );
            assert_box_matches_oracle(beardifier, &source.inflated_by(KERNEL_RADIUS + 1));
        }
    }

    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            self.0 >> 11
        }

        fn range(&mut self, lo: i32, hi: i32) -> i32 {
            let span = u64::try_from(hi - lo + 1).unwrap();
            lo + i32::try_from(self.next() % span).unwrap()
        }
    }

    /// `(points, nonzero, hash)` over the oracle's sample grid.
    fn grid(beardifier: &Beardifier) -> (u32, u32, u64) {
        let (mut points, mut non_zero, mut hash) = (0, 0, FNV_OFFSET);
        for x in (-70..=60).step_by(3) {
            for y in (-30..=100).step_by(3) {
                for z in (-60..=60).step_by(3) {
                    let value = beardifier.sample(x, y, z);
                    hash = fnv(hash, value);
                    points += 1;
                    if value != 0.0 {
                        non_zero += 1;
                    }
                }
            }
        }
        (points, non_zero, hash)
    }

    fn cases() -> Vec<(&'static str, Beardifier)> {
        use TerrainAdaptation::{BeardBox, BeardThin, Bury, Encapsulate, None};
        let thin_a = rigid(BeardThin, 0, (0, 64, 0), (10, 72, 8));
        let thin_b = rigid(BeardThin, 3, (-20, 60, 5), (-12, 70, 15));
        let beard_box = rigid(BeardBox, 2, (30, 50, -10), (40, 66, 2));
        let bury = rigid(Bury, 0, (5, -20, 30), (25, 0, 45));
        let bury_b = rigid(Bury, 4, (-50, 20, -20), (-44, 28, -14));
        let encapsulate = rigid(Encapsulate, 0, (-40, 10, -40), (-25, 30, -28));
        let none = rigid(None, 0, (0, 40, 0), (6, 50, 6));
        let j1 = junction(3, 64, 9, 1, Projection::Rigid);
        let j2 = junction(-8, 62, -3, -2, Projection::TerrainMatching);
        let j3 = junction(20, 70, 20, 0, Projection::Rigid);
        vec![
            ("thin", beardifier(vec![thin_a, thin_b], vec![])),
            ("box", beardifier(vec![beard_box], vec![])),
            ("bury", beardifier(vec![bury, bury_b], vec![])),
            ("encapsulate", beardifier(vec![encapsulate], vec![])),
            ("none", beardifier(vec![none], vec![])),
            ("junctions", beardifier(vec![], vec![j1, j2, j3])),
            (
                "all",
                beardifier(
                    vec![thin_a, thin_b, beard_box, bury, bury_b, encapsulate, none],
                    vec![j1, j2, j3],
                ),
            ),
        ]
    }

    #[test]
    fn kernel_matches_the_jar() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let hash = KERNEL
            .iter()
            .fold(FNV_OFFSET, |hash, value| fnv(hash, *value));
        assert_eq!(KERNEL.len(), 13_824);
        assert_eq!(KERNEL[0].to_bits(), ORACLE_KERNEL.1);
        assert_eq!(KERNEL[12 * 576 + 12 * 24 + 12].to_bits(), ORACLE_KERNEL.2);
        assert_eq!(KERNEL[777].to_bits(), ORACLE_KERNEL.3);
        assert_eq!(hash, ORACLE_KERNEL.0);
    }

    #[test]
    fn contributions_match_the_jar() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases = cases();
        assert_eq!(cases.len(), ORACLE_CASES.len());
        for ((name, beardifier), (expected_name, points, non_zero, hash)) in
            cases.iter().zip(ORACLE_CASES)
        {
            assert_eq!(name, expected_name);
            assert_eq!(grid(beardifier), (*points, *non_zero, *hash), "case {name}");
        }
    }

    #[test]
    fn samples_match_the_jar() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let cases = cases();
        for (name, x, y, z, bits) in ORACLE_SAMPLES {
            let (_, beardifier) = cases.iter().find(|(case, _)| case == name).unwrap();
            assert_eq!(
                beardifier.sample(*x, *y, *z).to_bits(),
                *bits,
                "{name} at {x} {y} {z}"
            );
        }
    }

    #[test]
    fn empty_is_zero_everywhere() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let empty = Beardifier::EMPTY;
        assert!(empty.is_empty());
        assert_eq!(empty.sample(0, 64, 0).to_bits(), 0);
        let built = Beardifier::for_starts(ChunkPos::new(0, 0), []);
        assert_eq!(built, Beardifier::EMPTY);
    }

    #[test]
    fn the_beardifier_node_adds_the_context_contribution() {
        use crate::density::{DensityCompiler, DensityContext, DensityPos};
        plank_mojang::testing::install_templates().expect("official server jar");
        let settings = DensityCompiler::new(0)
            .compile_settings("minecraft:overworld")
            .unwrap();
        let router = settings.router();
        let all = &cases()[6].1;
        for (x, y, z) in [(-1, 63, -3), (17, 60, 18), (-34, 39, -36), (500, 64, 500)] {
            let pos = DensityPos::new(x, y, z);
            let base = router.final_density(pos);
            let empty = router.final_density_in(pos, DensityContext::EMPTY);
            assert_eq!(empty.to_bits(), base.to_bits());
            let beard = router.final_density_in(pos, DensityContext::with_beardifier(all));
            assert_eq!(beard.to_bits(), (base + all.sample(x, y, z)).to_bits());
        }
    }

    // `forStructuresInChunk` over synthetic pieces.

    #[derive(Debug)]
    struct TestPiece {
        header: PieceHeader,
        jigsaw: Option<(Projection, i32, Vec<JigsawJunction>)>,
    }

    impl Piece for TestPiece {
        fn header(&self) -> &PieceHeader {
            &self.header
        }

        fn header_mut(&mut self) -> &mut PieceHeader {
            &mut self.header
        }

        fn post_process(&mut self, _context: &mut PostProcessContext<'_, '_>) {}

        fn save(&self, _tag: &mut Compound) {}

        fn jigsaw(&self) -> Option<JigsawPieceView<'_>> {
            self.jigsaw
                .as_ref()
                .map(
                    |(projection, ground_level_delta, junctions)| JigsawPieceView {
                        projection: *projection,
                        ground_level_delta: *ground_level_delta,
                        junctions,
                    },
                )
        }
    }

    fn piece(
        bbox: BoundingBox,
        jigsaw: Option<(Projection, i32, Vec<JigsawJunction>)>,
    ) -> Box<dyn Piece> {
        Box::new(TestPiece {
            header: PieceHeader::new("minecraft:test", 0, bbox),
            jigsaw,
        })
    }

    #[test]
    fn collects_close_pieces_and_junctions() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let registry = StructureRegistry::builtin().unwrap();
        let village = Arc::clone(registry.structure("minecraft:village_plains").unwrap());
        let stronghold = Arc::clone(registry.structure("minecraft:stronghold").unwrap());
        assert_eq!(stronghold.terrain_adaptation, TerrainAdaptation::Bury);
        let unadapted = registry
            .structures()
            .iter()
            .find(|structure| structure.terrain_adaptation == TerrainAdaptation::None)
            .map(Arc::clone)
            .unwrap();
        // Blocks 32..=47 by -16..=-1.
        let chunk = ChunkPos::new(2, -1);
        let near = BoundingBox::new(20, 60, -20, 30, 70, -10);
        // 12 blocks east of the chunk's last column: still close.
        let edge = BoundingBox::new(59, 60, -16, 62, 66, -10);
        let far = BoundingBox::new(80, 60, -16, 90, 66, -10);
        let inside = junction(25, 64, -5, 1, Projection::TerrainMatching);
        // Junction bounds are strict: 12 blocks west of the chunk is not collected.
        let outside = junction(32 - 12, 64, -5, 1, Projection::Rigid);
        let village_start = StructureStart::new(
            village,
            ChunkPos::new(1, -1),
            0,
            vec![
                piece(near, Some((Projection::Rigid, 3, vec![inside, outside]))),
                piece(edge, Some((Projection::TerrainMatching, 1, vec![]))),
                piece(far, Some((Projection::Rigid, 0, vec![]))),
            ],
        );
        let stronghold_start =
            StructureStart::new(stronghold, ChunkPos::new(3, -1), 0, vec![piece(edge, None)]);
        let ignored = StructureStart::new(unadapted, chunk, 0, vec![piece(near, None)]);
        let invalid = StructureStart::invalid(chunk);
        let beardifier = Beardifier::for_starts(
            chunk,
            [&invalid, &village_start, &ignored, &stronghold_start],
        );
        assert_eq!(
            beardifier.rigids(),
            [
                Rigid {
                    bbox: near,
                    adaptation: TerrainAdaptation::BeardThin,
                    ground_level_delta: 3,
                },
                Rigid {
                    bbox: edge,
                    adaptation: TerrainAdaptation::Bury,
                    ground_level_delta: 0,
                },
            ]
        );
        assert_eq!(beardifier.junctions(), [inside]);
        assert_eq!(
            beardifier.affected_box(),
            Some(BoundingBox::new(
                20 - 24,
                60 - 24,
                -20 - 24,
                62 + 24,
                70 + 24,
                -5 + 24
            ))
        );
        assert_eq!(beardifier.sample(1_000, 64, 0).to_bits(), 0);
        assert_ne!(beardifier.sample(25, 58, -15), 0.0);
    }

    #[test]
    fn samples_match_the_original_sampler() {
        for (_, beardifier) in cases() {
            assert_matches_oracle(&beardifier);
        }
    }

    /// The per-column prepared sampler must match the original sampler at every point
    /// of the jar-oracle cases (this is the unchecked sum, with no affected-box check).
    #[test]
    fn prepared_columns_match_the_original_sampler() {
        for (_, beardifier) in cases() {
            let affected = beardifier.affected_box().unwrap();
            let bounds = affected.inflated_by(2);
            let mut column = PreparedColumn::new();
            let mut x = bounds.min_x;
            while x <= bounds.max_x {
                let mut z = bounds.min_z;
                while z <= bounds.max_z {
                    column.prepare(&beardifier, x, z);
                    let mut y = bounds.min_y;
                    while y <= bounds.max_y {
                        assert_eq!(
                            column.sample(y).to_bits(),
                            oracle_sample_unchecked(&beardifier, x, y, z).to_bits(),
                            "column sample differs at {x} {y} {z}"
                        );
                        y += 2;
                    }
                    z += 2;
                }
                x += 2;
            }
        }
    }

    #[test]
    fn randomized_layouts_match_the_original_sampler() {
        use TerrainAdaptation::{BeardBox, BeardThin, Bury, Encapsulate, None};
        let adaptations = [None, Bury, BeardThin, BeardBox, Encapsulate];
        let projections = [Projection::Rigid, Projection::TerrainMatching];
        for seed in [1_u64, 7, 42, 1_234, 98_765, 20_261_220] {
            let mut rng = Lcg(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15).wrapping_add(1));
            let mut rigids = Vec::new();
            for _ in 0..rng.range(1, 5) {
                let min = (rng.range(-70, 50), rng.range(-40, 80), rng.range(-70, 50));
                let max = (
                    min.0 + rng.range(0, 10),
                    min.1 + rng.range(0, 14),
                    min.2 + rng.range(0, 10),
                );
                let adaptation = adaptations[usize::try_from(rng.range(0, 4)).unwrap()];
                rigids.push(rigid(adaptation, rng.range(-4, 8), min, max));
            }
            let mut junctions = Vec::new();
            for _ in 0..rng.range(0, 4) {
                let projection = projections[usize::try_from(rng.range(0, 1)).unwrap()];
                junctions.push(junction(
                    rng.range(-70, 70),
                    rng.range(-30, 90),
                    rng.range(-70, 70),
                    rng.range(-6, 6),
                    projection,
                ));
            }
            assert_matches_oracle(&beardifier(rigids, junctions));
        }
    }

    /// Real starts at seed 0 (the chunks the jigsaw oracle pins), including negative
    /// coordinates: every point of the affected box a chunk's beardifier covers.
    #[test]
    fn real_starts_match_the_original_sampler() {
        use crate::pipeline::OverworldGenerator;
        plank_mojang::testing::install_templates().expect("official server jar");
        let generator = OverworldGenerator::new(0).unwrap();
        let env = generator.structure_env();
        for (id, chunk_x, chunk_z) in [
            ("minecraft:village_plains", -117, -120),
            ("minecraft:village_savanna", 34, -66),
            ("minecraft:ancient_city", 50, 79),
            ("minecraft:trial_chambers", -95, -126),
        ] {
            let chunk = ChunkPos::new(chunk_x, chunk_z);
            let structure = env.registry.structure(id).unwrap();
            let start = structure.generate(&env, chunk, 0);
            assert!(start.is_valid(), "{id}");
            let beardifier = Beardifier::for_starts(chunk, [&start]);
            assert!(
                !beardifier.rigids().is_empty() || !beardifier.junctions().is_empty(),
                "{id} contributes nothing at its start chunk"
            );
            let affected = beardifier.affected_box().unwrap();
            assert_box_matches_oracle(&beardifier, &affected.inflated_by(1));
        }
    }
}
