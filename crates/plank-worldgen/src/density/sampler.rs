//! Compiled density samplers (vanilla's `DensitySampler`s) and the contexts they run in.
//!
//! [`SamplerCompiler`] turns the parsed graph into the sampler tree vanilla's
//! `DensityFunctionCompiler` builds: references inlined, `cache` markers deduplicated by their
//! input and given an id, axes a sub-function does not depend on sliced away at coordinate 0
//! (`SliceUniformAxes`), and the constant-operand specializations of the binary, lerp and
//! range-choice samplers. Each sampler is evaluated either at one block
//! ([`Sampler::value`], `sampleValue`) or over a whole [`DensityVolume`] ([`Sampler::volume`],
//! `sampleVolume`). The two paths are not interchangeable: noises add their octaves to a
//! volume with a different operation order, and `interpolated` fills a volume from its cell
//! corners by stepping along Y instead of interpolating each block. Terrain, aquifers, ore veins
//! and the preliminary surface read volume values exactly where vanilla does.
//!
//! A [`SamplerContext`] carries the chunk's beardifier and, when caching is enabled, one cell per
//! cache id: the last volume sampled through that cache (later point samples inside it read the
//! buffered value) and the last point sample.

use std::cell::RefCell;
use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{
    Axis, Binary, DensityContext, DensityPos, DistanceMetric, Expr, Node, ShiftKind, Unary,
};
use plank_game::environment::noise::SimplexNoise;

use crate::noise::{Noise, NoiseStack};
use crate::random::{Random, RandomSource};
use crate::structure::beard::{Beardifier, PreparedColumn};

/// The X axis bit of a domain (`DensityFunction.Axes`).
const AXIS_X: u8 = 1;
/// The Y axis bit.
const AXIS_Y: u8 = 2;
/// The Z axis bit.
const AXIS_Z: u8 = 4;
/// All three axes.
const AXIS_ALL: u8 = 7;

/// A box of sample positions (vanilla's `DensityVolume`): `size` samples per axis starting at
/// a block and `step` blocks apart. Buffers are indexed Y fastest, then X, then Z.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DensityVolume {
    size_x: i32,
    size_y: i32,
    size_z: i32,
    min_x: i32,
    min_y: i32,
    min_z: i32,
    step_x: i32,
    step_y: i32,
    step_z: i32,
}

impl DensityVolume {
    /// A volume of `size` blocks per axis from `(min_x, min_y, min_z)`, one block apart.
    ///
    /// # Panics
    ///
    /// If a size is not positive.
    pub const fn new(size: [i32; 3], min: [i32; 3]) -> Self {
        Self::with_steps(size, min, [1, 1, 1])
    }

    /// A volume whose samples are `step` blocks apart.
    ///
    /// # Panics
    ///
    /// If a size or a step is not positive.
    pub const fn with_steps(size: [i32; 3], min: [i32; 3], step: [i32; 3]) -> Self {
        assert!(size[0] > 0 && size[1] > 0 && size[2] > 0);
        assert!(step[0] > 0 && step[1] > 0 && step[2] > 0);
        Self {
            size_x: size[0],
            size_y: size[1],
            size_z: size[2],
            min_x: min[0],
            min_y: min[1],
            min_z: min[2],
            step_x: step[0],
            step_y: step[1],
            step_z: step[2],
        }
    }

    /// Samples along X.
    pub const fn size_x(&self) -> i32 {
        self.size_x
    }

    /// Samples along Y.
    pub const fn size_y(&self) -> i32 {
        self.size_y
    }

    /// Samples along Z.
    pub const fn size_z(&self) -> i32 {
        self.size_z
    }

    /// First block X.
    pub const fn min_x(&self) -> i32 {
        self.min_x
    }

    /// First block Y.
    pub const fn min_y(&self) -> i32 {
        self.min_y
    }

    /// First block Z.
    pub const fn min_z(&self) -> i32 {
        self.min_z
    }

    /// Total sample count.
    #[allow(clippy::cast_sign_loss, reason = "sizes are positive")]
    pub const fn size(&self) -> usize {
        (self.size_x * self.size_y * self.size_z) as usize
    }

    /// The buffer index of sample `(x, y, z)` (`indexUnchecked`).
    #[allow(
        clippy::cast_sign_loss,
        reason = "callers pass in-range sample indices"
    )]
    pub const fn index(&self, x: i32, y: i32, z: i32) -> usize {
        (y + (x + z * self.size_x) * self.size_y) as usize
    }

    /// Block X of sample column `x`.
    pub const fn block_x(&self, x: i32) -> i32 {
        self.min_x + x * self.step_x
    }

    /// Block Y of sample row `y`.
    pub const fn block_y(&self, y: i32) -> i32 {
        self.min_y + y * self.step_y
    }

    /// Block Z of sample column `z`.
    pub const fn block_z(&self, z: i32) -> i32 {
        self.min_z + z * self.step_z
    }

    pub(crate) const fn max_x(&self) -> i32 {
        self.min_x + self.size_x * self.step_x - 1
    }

    pub(crate) const fn max_y(&self) -> i32 {
        self.min_y + self.size_y * self.step_y - 1
    }

    pub(crate) const fn max_z(&self) -> i32 {
        self.min_z + self.size_z * self.step_z - 1
    }

    /// The buffer index of the sample at block `(x, y, z)`, if the volume has one there
    /// (`indexOfBlock`).
    pub fn index_of_block(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let rx = x - self.min_x;
        let ry = y - self.min_y;
        let rz = z - self.min_z;
        if self.step_x == 1 && self.step_y == 1 && self.step_z == 1 {
            return (rx >= 0
                && ry >= 0
                && rz >= 0
                && rx < self.size_x
                && ry < self.size_y
                && rz < self.size_z)
                .then(|| self.index(rx, ry, rz));
        }
        let inside = rx >= 0
            && ry >= 0
            && rz >= 0
            && rx < self.size_x * self.step_x
            && ry < self.size_y * self.step_y
            && rz < self.size_z * self.step_z
            && rx.rem_euclid(self.step_x) == 0
            && ry.rem_euclid(self.step_y) == 0
            && rz.rem_euclid(self.step_z) == 0;
        inside.then(|| {
            self.index(
                rx.div_euclid(self.step_x),
                ry.div_euclid(self.step_y),
                rz.div_euclid(self.step_z),
            )
        })
    }
}

/// Java's `Math.min(float, float)`: NaN wins, and -0 is below +0.
fn java_min(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        a
    } else if a == 0.0 && b == 0.0 && b.is_sign_negative() {
        b
    } else if a <= b {
        a
    } else {
        b
    }
}

/// Java's `Math.max(float, float)`.
fn java_max(a: f32, b: f32) -> f32 {
    if a.is_nan() {
        a
    } else if a == 0.0 && b == 0.0 && a.is_sign_negative() {
        b
    } else if a >= b {
        a
    } else {
        b
    }
}

/// `Mth.clamp(float, float, float)`.
fn clamp(value: f32, min: f32, max: f32) -> f32 {
    if value < min {
        min
    } else {
        java_min(value, max)
    }
}

/// `Mth.lerp(float, float, float)`.
fn lerp(alpha: f32, first: f32, second: f32) -> f32 {
    first + alpha * (second - first)
}

/// A value range (vanilla's `Interval`); a NaN bound stands for "not an interval".
#[derive(Debug, Clone, Copy)]
struct Interval {
    min: f32,
    max: f32,
}

impl Interval {
    const NAI: Self = Self {
        min: f32::NAN,
        max: f32::NAN,
    };
    const INFINITE: Self = Self {
        min: f32::NEG_INFINITY,
        max: f32::INFINITY,
    };

    fn of(min: f32, max: f32) -> Self {
        if min.is_nan() || max.is_nan() {
            Self::NAI
        } else {
            Self { min, max }
        }
    }

    const fn exact(value: f32) -> Self {
        Self {
            min: value,
            max: value,
        }
    }

    fn is_nai(self) -> bool {
        self.min.is_nan()
    }

    fn contains(self, value: f32) -> bool {
        value >= self.min && value <= self.max
    }

    fn encapsulating(intervals: &[Self]) -> Self {
        let mut min = f32::INFINITY;
        let mut max = f32::NEG_INFINITY;
        for interval in intervals {
            if !interval.is_nai() {
                min = java_min(interval.min, min);
                max = java_max(interval.max, max);
            }
        }
        if max < min {
            Self::NAI
        } else {
            Self::of(min, max)
        }
    }

    fn encapsulating_values(first: f32, second: f32) -> Self {
        match (first.is_nan(), second.is_nan()) {
            (true, true) => Self::NAI,
            (true, false) => Self::exact(second),
            (false, true) => Self::exact(first),
            (false, false) => Self::of(java_min(first, second), java_max(first, second)),
        }
    }

    fn add(left: Self, right: Self) -> Self {
        Self::of(left.min + right.min, left.max + right.max)
    }

    fn sub(left: Self, right: Self) -> Self {
        Self::of(left.min - right.max, left.max - right.min)
    }

    fn mul_bound(left: f32, right: f32) -> f32 {
        if left != 0.0 && right != 0.0 {
            left * right
        } else {
            0.0
        }
    }

    fn mul(left: Self, right: Self) -> Self {
        if left.is_nai() || right.is_nai() {
            return Self::NAI;
        }
        let a = Self::mul_bound(left.min, right.min);
        let b = Self::mul_bound(left.min, right.max);
        let c = Self::mul_bound(left.max, right.min);
        let d = Self::mul_bound(left.max, right.max);
        Self::of(
            java_min(java_min(a, b), java_min(c, d)),
            java_max(java_max(a, b), java_max(c, d)),
        )
    }

    #[allow(clippy::float_cmp, reason = "vanilla tests the exact zero bounds")]
    fn reciprocal(input: Self) -> Self {
        if input.is_nai() || (input.min == 0.0 && input.max == 0.0) {
            Self::NAI
        } else if !input.contains(0.0) {
            Self::of(1.0 / input.max, 1.0 / input.min)
        } else if input.max == 0.0 {
            Self::of(f32::NEG_INFINITY, 1.0 / input.min)
        } else if input.min == 0.0 {
            Self::of(1.0 / input.max, f32::INFINITY)
        } else {
            Self::INFINITE
        }
    }

    fn min(left: Self, right: Self) -> Self {
        if left.is_nai() || right.is_nai() {
            Self::NAI
        } else {
            Self::of(java_min(left.min, right.min), java_min(left.max, right.max))
        }
    }

    fn max(left: Self, right: Self) -> Self {
        if left.is_nai() || right.is_nai() {
            Self::NAI
        } else {
            Self::of(java_max(left.min, right.min), java_max(left.max, right.max))
        }
    }

    fn clamp(input: Self, min: f32, max: f32) -> Self {
        if input.is_nai() {
            Self::NAI
        } else if input.min >= max {
            Self::exact(max)
        } else if input.max <= min {
            Self::exact(min)
        } else {
            Self::of(java_max(input.min, min), java_min(input.max, max))
        }
    }

    fn abs(input: Self) -> Self {
        if input.is_nai() {
            return Self::NAI;
        }
        let max = java_max(input.min.abs(), input.max.abs());
        if input.contains(0.0) {
            Self::of(0.0, max)
        } else {
            Self::of(java_min(input.min.abs(), input.max.abs()), max)
        }
    }

    fn square(input: Self) -> Self {
        if input.is_nai() {
            return Self::NAI;
        }
        let (a, b) = (input.min * input.min, input.max * input.max);
        let max = java_max(a, b);
        if input.contains(0.0) {
            Self::of(0.0, max)
        } else {
            Self::of(java_min(a, b), max)
        }
    }

    fn map_monotonic(input: Self, operation: impl Fn(f32) -> f32) -> Self {
        if input.is_nai() {
            return Self::NAI;
        }
        let (a, b) = (operation(input.min), operation(input.max));
        Self::of(java_min(a, b), java_max(a, b))
    }

    fn lerp(alpha: Self, first: Self, second: Self) -> Self {
        if alpha.is_nai() || first.is_nai() || second.is_nai() {
            return Self::NAI;
        }
        Self::encapsulating(&[
            Self::lerp_values(alpha, first.min, second.min),
            Self::lerp_values(alpha, first.max, second.min),
            Self::lerp_values(alpha, first.min, second.max),
            Self::lerp_values(alpha, first.max, second.max),
        ])
    }

    fn lerp_values(alpha: Self, first: f32, second: f32) -> Self {
        if alpha.is_nai() || first.is_nan() || second.is_nan() {
            return Self::NAI;
        }
        if first.is_finite() && second.is_finite() {
            let bound = |a: f32| first + Self::mul_bound(a, second - first);
            return Self::encapsulating_values(bound(alpha.min), bound(alpha.max));
        }
        #[allow(clippy::float_cmp, reason = "vanilla compares the bounds exactly")]
        if first == second {
            return Self::exact(first);
        }
        let bound = |a: f32| {
            let first_part = Self::mul_bound(1.0 - a, first);
            let second_part = Self::mul_bound(a, second);
            if !first_part.is_infinite() || !second_part.is_infinite() {
                first_part + second_part
            } else if a <= 0.0 {
                if second > first {
                    f32::NEG_INFINITY
                } else {
                    f32::INFINITY
                }
            } else if a >= 1.0 {
                if second > first {
                    f32::INFINITY
                } else {
                    f32::NEG_INFINITY
                }
            } else {
                f32::NAN
            }
        };
        let (min, max) = (bound(alpha.min), bound(alpha.max));
        if min.is_nan() || max.is_nan() {
            Self::NAI
        } else {
            Self::encapsulating_values(min, max)
        }
    }
}

/// The squeeze of a density value (`UnaryFunction.SqueezeSampler.apply`).
fn squeeze(value: f32) -> f32 {
    let clamped = clamp(value, -1.0, 1.0);
    clamped / 2.0 - clamped * clamped * clamped / 24.0
}

/// The leaky `ReLU` of the half- and quarter-negative functions.
fn leaky_relu(factor: f32, value: f32) -> f32 {
    if value > 0.0 { value } else { value * factor }
}

/// A shared compiled sampler.
pub(crate) type SamplerRef = Arc<Sampler>;

/// The end's outer islands (`EndIslandFunction`): a simplex noise over chunk coordinates picks
/// island centres outside the 64-chunk central disc, and each eighth-of-a-chunk section takes
/// the tallest island cone reaching it.
#[derive(Debug)]
pub(crate) struct EndIslands {
    noise: SimplexNoise,
}

impl EndIslands {
    /// The `nextInt` draws discarded from the legacy random before the noise is built.
    const SKIPPED_DRAWS: usize = 17_292;
    /// The noise value below which a chunk holds an island centre (`ISLAND_THRESHOLD`).
    const ISLAND_THRESHOLD: f32 = -0.9;

    /// The islands of `seed`: a legacy random seeded with the world seed itself (whatever the
    /// settings' random source), advanced by [`Self::SKIPPED_DRAWS`] draws, then a simplex noise
    /// with its offsets discarded.
    pub(crate) fn new(seed: i64) -> Self {
        let mut random = Random::legacy(seed);
        for _ in 0..Self::SKIPPED_DRAWS {
            random.next_int();
        }
        Self {
            noise: SimplexNoise::new(&mut random, true),
        }
    }

    /// `getHeightValue`: the island height (-100 to 80) of a section of 8×8 blocks. Sections
    /// split into chunks with truncating division, so the half-section offset is negative west
    /// and north of the origin, as in vanilla. Every operation stays in `f32` like the original.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "vanilla converts the chunk coordinates and offsets to float"
    )]
    fn height(&self, section_x: i32, section_z: i32) -> f32 {
        let chunk_x = section_x / 2;
        let chunk_z = section_z / 2;
        let sub_x = section_x % 2;
        let sub_z = section_z % 2;
        let mut height = -100.0f32;
        for offset_x in -12..=12 {
            for offset_z in -12..=12 {
                let total_x = i64::from(chunk_x.wrapping_add(offset_x));
                let total_z = i64::from(chunk_z.wrapping_add(offset_z));
                if total_x * total_x + total_z * total_z <= 4096
                    || self.noise.get(total_x as f64, total_z as f64) >= Self::ISLAND_THRESHOLD
                {
                    continue;
                }
                let size =
                    ((total_x as f32).abs() * 3439.0 + (total_z as f32).abs() * 147.0) % 13.0 + 9.0;
                let dx = (sub_x - offset_x * 2) as f32;
                let dz = (sub_z - offset_z * 2) as f32;
                // `Mth.sqrt` rounds the double square root of the float to float.
                let distance = f64::from(dx * dx + dz * dz).sqrt() as f32;
                let cone = clamp(100.0 - distance * size, -100.0, 80.0);
                height = java_max(height, cone);
            }
        }
        height
    }

    /// The density at a block column: the section height, lowered by 8 and scaled by 1/128.
    fn value(&self, block_x: i32, block_z: i32) -> f32 {
        (self.height(block_x / 8, block_z / 8) - 8.0) / 128.0
    }
}

/// A node of the compiled sampler tree, one variant per vanilla sampler class.
#[derive(Debug)]
pub(crate) enum Sampler {
    Constant(f32),
    Abs(SamplerRef),
    Square(SamplerRef),
    Cube(SamplerRef),
    LeakyRelu(SamplerRef, f32),
    Negate(SamplerRef),
    Squeeze(SamplerRef),
    Add(SamplerRef, SamplerRef),
    ConstAdd(SamplerRef, f32),
    Sub(SamplerRef, SamplerRef),
    ConstSub(f32, SamplerRef),
    Mul(SamplerRef, SamplerRef),
    ConstMul(SamplerRef, f32),
    Div(SamplerRef, SamplerRef),
    ConstDiv(f32, SamplerRef),
    /// `MinSampler`: the right side is skipped when the left is at or below its minimum.
    Min(SamplerRef, SamplerRef, f32),
    ConstMin(SamplerRef, f32),
    /// `MaxSampler`: the right side is skipped when the left is at or above its maximum.
    Max(SamplerRef, SamplerRef, f32),
    ConstMax(SamplerRef, f32),
    Clamp(SamplerRef, f32, f32),
    /// `EndIslandFunction.Sampler`: depends on X and Z only.
    EndIslands(Arc<EndIslands>),
    Gradient {
        axis: Axis,
        from: i32,
        min: i32,
        max: i32,
        from_value: f32,
        factor: f32,
    },
    Noise {
        noise: Arc<NoiseStack>,
        xz_scale: f64,
        y_scale: f64,
    },
    ShiftedXz {
        shift_x: SamplerRef,
        shift_z: SamplerRef,
        noise: Arc<NoiseStack>,
        xz_scale: f64,
        y_scale: f64,
    },
    ShiftB(Arc<NoiseStack>),
    RangeChoiceConst {
        input: SamplerRef,
        min: f32,
        max: f32,
        inside: f32,
        outside: f32,
    },
    RangeChoice {
        input: SamplerRef,
        min: f32,
        max: f32,
        inside: SamplerRef,
        outside: SamplerRef,
    },
    LerpConstFirst {
        alpha: SamplerRef,
        first: f32,
        second: SamplerRef,
    },
    LerpConstSecond {
        alpha: SamplerRef,
        first: SamplerRef,
        second: f32,
    },
    Lerp {
        alpha: SamplerRef,
        first: SamplerRef,
        second: SamplerRef,
    },
    Interpolated {
        input: SamplerRef,
        cell_xz: i32,
        cell_y: i32,
        inv_xz: f32,
        inv_y: f32,
    },
    Spline(Box<SplineSampler>),
    SliceX(SamplerRef, i32),
    SliceY(SamplerRef, i32),
    SliceZ(SamplerRef, i32),
    SliceXz(SamplerRef, i32, i32),
    Distance {
        metric: DistanceMetric,
        point: DensityPos,
    },
    IntervalSelect {
        input: SamplerRef,
        thresholds: Vec<f32>,
        functions: Vec<SamplerRef>,
    },
    SingleThreshold {
        input: SamplerRef,
        threshold: f32,
        below: SamplerRef,
        above: SamplerRef,
    },
    FindTopSurface {
        density: SamplerRef,
        upper: SamplerRef,
        lower: i32,
        cell_height: i32,
    },
    Beardifier,
    Cache {
        id: usize,
        input: SamplerRef,
        /// The input is Y-independent, so the cell is keyed at `y = 0`: one value serves a
        /// whole column instead of a new key at every Y ([`Sampler::independent_of_y`]).
        flat_y: bool,
    },
}

/// A compiled `minecraft:spline`: the spline tree and its deduplicated coordinates.
#[derive(Debug)]
pub(crate) struct SplineSampler {
    root: SplineTree,
    coordinates: Vec<SamplerRef>,
}

/// A cubic spline (`CubicSpline`): a constant or points over one coordinate.
#[derive(Debug)]
enum SplineTree {
    Constant(f32),
    Multipoint {
        coordinate: usize,
        locations: Vec<f32>,
        values: Vec<Self>,
        derivatives: Vec<f32>,
    },
}

impl SplineTree {
    fn range(&self, coordinates: &[Interval]) -> Interval {
        match self {
            Self::Constant(value) => Interval::exact(*value),
            Self::Multipoint {
                coordinate,
                locations,
                values,
                derivatives,
            } => {
                let last = locations.len() - 1;
                let mut min = f32::INFINITY;
                let mut max = f32::NEG_INFINITY;
                let input = coordinates[*coordinate];
                if input.is_nai() {
                    return input;
                }
                let extend = |input: f32, value: f32, index: usize| {
                    let derivative = derivatives[index];
                    if derivative == 0.0 {
                        value
                    } else {
                        value + derivative * (input - locations[index])
                    }
                };
                if input.min < locations[0] {
                    let first = values[0].range(coordinates);
                    let a = extend(input.min, first.min, 0);
                    let b = extend(input.min, first.max, 0);
                    min = java_min(min, java_min(a, b));
                    max = java_max(max, java_max(a, b));
                }
                if input.max > locations[last] {
                    let last_range = values[last].range(coordinates);
                    let a = extend(input.max, last_range.min, last);
                    let b = extend(input.max, last_range.max, last);
                    min = java_min(min, java_min(a, b));
                    max = java_max(max, java_max(a, b));
                }
                let ranges: Vec<Interval> = values
                    .iter()
                    .map(|value| value.range(coordinates))
                    .collect();
                for range in &ranges {
                    min = java_min(min, range.min);
                    max = java_max(max, range.max);
                }
                for i in 0..last {
                    let x_diff = locations[i + 1] - locations[i];
                    let (r1, r2) = (ranges[i], ranges[i + 1]);
                    let (d1, d2) = (derivatives[i], derivatives[i + 1]);
                    if d1 != 0.0 || d2 != 0.0 {
                        let p1 = d1 * x_diff;
                        let p2 = d2 * x_diff;
                        let min_lerp1 = java_min(r1.min, r2.min);
                        let max_lerp1 = java_max(r1.max, r2.max);
                        let min_a = p1 - r2.max + r1.min;
                        let max_a = p1 - r2.min + r1.max;
                        let min_b = -p2 + r2.min - r1.max;
                        let max_b = -p2 + r2.max - r1.min;
                        let min_lerp2 = java_min(min_a, min_b);
                        let max_lerp2 = java_max(max_a, max_b);
                        min = java_min(min, min_lerp1 + 0.25 * min_lerp2);
                        max = java_max(max, max_lerp1 + 0.25 * max_lerp2);
                    }
                }
                Interval::of(min, max)
            }
        }
    }

    /// `CubicSpline.sample`: `input` gives each coordinate's value.
    fn sample(&self, input: &mut impl FnMut(usize) -> f32) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Multipoint {
                coordinate,
                locations,
                values,
                derivatives,
            } => {
                let at = input(*coordinate);
                let extend = |value: f32, index: usize| {
                    let derivative = derivatives[index];
                    if derivative == 0.0 {
                        value
                    } else {
                        value + derivative * (at - locations[index])
                    }
                };
                // `findIntervalStart`: one before the first location above the input.
                let start = locations.partition_point(|location| at >= *location || at.is_nan());
                let last = locations.len() - 1;
                if start == 0 {
                    return extend(values[0].sample(input), 0);
                }
                let start = start - 1;
                if start == last {
                    return extend(values[last].sample(input), last);
                }
                let x1 = locations[start];
                let x2 = locations[start + 1];
                let t = (at - x1) / (x2 - x1);
                let d1 = derivatives[start];
                let d2 = derivatives[start + 1];
                let y1 = values[start].sample(input);
                let y2 = values[start + 1].sample(input);
                let a = d1 * (x2 - x1) - (y2 - y1);
                let b = -d2 * (x2 - x1) + (y2 - y1);
                lerp(t, y1, y2) + t * (1.0 - t) * lerp(t, a, b)
            }
        }
    }
}

/// One cache id's state (`SamplerContext.CacheCell`).
#[derive(Debug)]
struct CacheCell {
    volume: Option<DensityVolume>,
    buffer: Vec<f32>,
    key: (i32, i32, i32),
    value: f32,
}

impl Default for CacheCell {
    fn default() -> Self {
        Self {
            volume: None,
            buffer: Vec::new(),
            key: (0, 0, 0),
            value: f32::NAN,
        }
    }
}

/// The context samplers run in (vanilla's `SamplerContext`): the per-chunk inputs (the
/// beardifier) and, when caching is enabled, the cache cells. Not shared between threads.
#[derive(Debug)]
pub struct SamplerContext<'a> {
    beardifier: Option<&'a Beardifier>,
    caches: Option<RefCell<Vec<CacheCell>>>,
    /// With [`SamplerContext::by_column`]: the value of each `SliceY` sampler per block column.
    columns: Option<RefCell<ColumnValues>>,
}

/// The values of `SliceY` samplers by column, keyed by the sampler's address and the column.
type ColumnValues = FxHashMap<(usize, i32, i32), f32>;

impl<'a> SamplerContext<'a> {
    /// A context without caches (`EMPTY_UNCACHED` with the given inputs).
    pub const fn uncached(context: DensityContext<'a>) -> Self {
        Self {
            beardifier: context.beardifier(),
            caches: None,
            columns: None,
        }
    }

    /// A context with caches enabled, like a noise chunk's sampler set.
    pub const fn cached(context: DensityContext<'a>) -> Self {
        Self {
            beardifier: context.beardifier(),
            caches: Some(RefCell::new(Vec::new())),
            columns: None,
        }
    }

    /// A context without caches that samples each `SliceY` sampler once per block column.
    ///
    /// A `SliceY` sampler evaluates its input at a fixed Y, so its value at a column is the
    /// same at every Y: point samples through this context give exactly the values of
    /// [`SamplerContext::uncached`], with the Y-independent parts (the compiler slices every
    /// sub-function that does not depend on Y) computed once per column instead of once per
    /// sample. Meant for many point samples over a few columns, like a chunk's biome cells.
    pub fn by_column(context: DensityContext<'a>) -> Self {
        Self {
            beardifier: context.beardifier(),
            caches: None,
            columns: Some(RefCell::new(FxHashMap::default())),
        }
    }

    /// The value of the `SliceY` sampler `slice` (input `input`, at `slice_y`) at column
    /// `(x, z)`: computed once per column with [`SamplerContext::by_column`], otherwise every
    /// time.
    fn sliced_y(&self, slice: &Sampler, input: &Sampler, x: i32, slice_y: i32, z: i32) -> f32 {
        self.column_cached(slice, x, z, || input.value(self, x, slice_y, z))
    }

    /// The value of a Y-independent computation at column `(x, z)`, computed once per column
    /// with [`SamplerContext::by_column`], otherwise every time. `sampler` identifies the
    /// computation in the column cache (see [`Sampler::independent_of_y`] for what may use it).
    fn column_cached(
        &self,
        sampler: &Sampler,
        x: i32,
        z: i32,
        compute: impl FnOnce() -> f32,
    ) -> f32 {
        let Some(columns) = &self.columns else {
            return compute();
        };
        let key = (std::ptr::from_ref(sampler).addr(), x, z);
        let known = columns.borrow().get(&key).copied();
        if let Some(value) = known {
            return value;
        }
        let value = compute();
        columns.borrow_mut().insert(key, value);
        value
    }

    fn value_cached(&self, id: usize, input: &Sampler, x: i32, y: i32, z: i32) -> f32 {
        let Some(cells) = &self.caches else {
            return input.value(self, x, y, z);
        };
        {
            let mut cells = cells.borrow_mut();
            if cells.len() <= id {
                cells.resize_with(id + 1, CacheCell::default);
            }
            let cell = &cells[id];
            if cell.key == (x, y, z) && !cell.value.is_nan() {
                return cell.value;
            }
            if let Some(index) = cell
                .volume
                .and_then(|volume| volume.index_of_block(x, y, z))
            {
                return cell.buffer[index];
            }
        }
        let value = input.value(self, x, y, z);
        let mut cells = cells.borrow_mut();
        cells[id].key = (x, y, z);
        cells[id].value = value;
        value
    }

    fn volume_cached(&self, id: usize, input: &Sampler, out: &mut [f32], volume: &DensityVolume) {
        let Some(cells) = &self.caches else {
            input.volume(self, out, volume);
            return;
        };
        let hit = {
            let mut cells = cells.borrow_mut();
            if cells.len() <= id {
                cells.resize_with(id + 1, CacheCell::default);
            }
            cells[id].volume == Some(*volume)
        };
        if !hit {
            let mut buffer = vec![0.0; volume.size()];
            input.volume(self, &mut buffer, volume);
            let mut cells = cells.borrow_mut();
            cells[id].volume = Some(*volume);
            cells[id].buffer = buffer;
        }
        out.copy_from_slice(&cells.borrow()[id].buffer);
    }
}

impl Sampler {
    /// Samples one block (`sampleValue`).
    #[allow(
        clippy::too_many_lines,
        clippy::float_cmp,
        clippy::cast_precision_loss,
        reason = "one dispatcher mirrors every vanilla sampler's float semantics"
    )]
    pub(crate) fn value(&self, cx: &SamplerContext<'_>, x: i32, y: i32, z: i32) -> f32 {
        match self {
            Self::Constant(value) => *value,
            Self::Abs(input) => input.value(cx, x, y, z).abs(),
            Self::Square(input) => {
                let value = input.value(cx, x, y, z);
                value * value
            }
            Self::Cube(input) => {
                let value = input.value(cx, x, y, z);
                value * value * value
            }
            Self::LeakyRelu(input, factor) => leaky_relu(*factor, input.value(cx, x, y, z)),
            Self::Negate(input) => -input.value(cx, x, y, z),
            Self::Squeeze(input) => squeeze(input.value(cx, x, y, z)),
            Self::Add(left, right) => left.value(cx, x, y, z) + right.value(cx, x, y, z),
            Self::ConstAdd(left, right) => left.value(cx, x, y, z) + right,
            Self::Sub(left, right) => left.value(cx, x, y, z) - right.value(cx, x, y, z),
            Self::ConstSub(left, right) => left - right.value(cx, x, y, z),
            Self::Mul(left, right) => {
                let left = left.value(cx, x, y, z);
                if left == 0.0 {
                    0.0
                } else {
                    left * right.value(cx, x, y, z)
                }
            }
            Self::ConstMul(left, right) => left.value(cx, x, y, z) * right,
            Self::Div(left, right) => {
                let left = left.value(cx, x, y, z);
                if left == 0.0 {
                    0.0
                } else {
                    left / right.value(cx, x, y, z)
                }
            }
            Self::ConstDiv(left, right) => left / right.value(cx, x, y, z),
            Self::Min(left, right, right_min) => {
                let left = left.value(cx, x, y, z);
                if left <= *right_min {
                    left
                } else {
                    java_min(left, right.value(cx, x, y, z))
                }
            }
            Self::ConstMin(left, right) => java_min(left.value(cx, x, y, z), *right),
            Self::Max(left, right, right_max) => {
                let left = left.value(cx, x, y, z);
                if left >= *right_max {
                    left
                } else {
                    java_max(left, right.value(cx, x, y, z))
                }
            }
            Self::ConstMax(left, right) => java_max(left.value(cx, x, y, z), *right),
            Self::Clamp(input, min, max) => clamp(input.value(cx, x, y, z), *min, *max),
            Self::Gradient {
                axis,
                from,
                min,
                max,
                from_value,
                factor,
            } => {
                let coordinate = match axis {
                    Axis::X => x,
                    Axis::Y => y,
                    Axis::Z => z,
                };
                from_value + (coordinate.clamp(*min, *max) - from) as f32 * factor
            }
            Self::Noise {
                noise,
                xz_scale,
                y_scale,
            } => {
                if *y_scale == 0.0 {
                    // The Y term is `y * 0.0`, so the value is the same at every Y: with a
                    // column context, sample it once per column.
                    cx.column_cached(self, x, z, || {
                        noise.get(f64::from(x) * xz_scale, 0.0, f64::from(z) * xz_scale)
                    })
                } else {
                    noise.get(
                        f64::from(x) * xz_scale,
                        f64::from(y) * y_scale,
                        f64::from(z) * xz_scale,
                    )
                }
            }
            Self::ShiftedXz {
                shift_x,
                shift_z,
                noise,
                xz_scale,
                y_scale,
            } => {
                let sample = || {
                    let noise_x = f64::from(x) * xz_scale + f64::from(shift_x.value(cx, x, y, z));
                    let noise_y = f64::from(y) * y_scale;
                    let noise_z = f64::from(z) * xz_scale + f64::from(shift_z.value(cx, x, y, z));
                    noise.get(noise_x, noise_y, noise_z)
                };
                if *y_scale == 0.0 {
                    // Same as `Noise`: the shifted sample ignores Y, so one value per column.
                    cx.column_cached(self, x, z, sample)
                } else {
                    sample()
                }
            }
            Self::ShiftB(noise) => noise.get(f64::from(z) * 0.25, f64::from(x) * 0.25, 0.0) * 4.0,
            Self::RangeChoiceConst {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                let value = input.value(cx, x, y, z);
                if value >= *min && value < *max {
                    *inside
                } else {
                    *outside
                }
            }
            Self::RangeChoice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                let value = input.value(cx, x, y, z);
                if value >= *min && value < *max {
                    inside.value(cx, x, y, z)
                } else {
                    outside.value(cx, x, y, z)
                }
            }
            Self::LerpConstFirst {
                alpha,
                first,
                second,
            } => {
                let alpha = alpha.value(cx, x, y, z);
                if alpha == 0.0 {
                    *first
                } else if alpha == 1.0 {
                    second.value(cx, x, y, z)
                } else {
                    lerp(alpha, *first, second.value(cx, x, y, z))
                }
            }
            Self::LerpConstSecond {
                alpha,
                first,
                second,
            } => {
                let alpha = alpha.value(cx, x, y, z);
                if alpha == 0.0 {
                    first.value(cx, x, y, z)
                } else if alpha == 1.0 {
                    *second
                } else {
                    lerp(alpha, first.value(cx, x, y, z), *second)
                }
            }
            Self::Lerp {
                alpha,
                first,
                second,
            } => {
                let alpha = alpha.value(cx, x, y, z);
                if alpha == 0.0 {
                    first.value(cx, x, y, z)
                } else if alpha == 1.0 {
                    second.value(cx, x, y, z)
                } else {
                    let first = first.value(cx, x, y, z);
                    lerp(alpha, first, second.value(cx, x, y, z))
                }
            }
            Self::Interpolated {
                input,
                cell_xz,
                cell_y,
                ..
            } => {
                let x_in = x.rem_euclid(*cell_xz);
                let y_in = y.rem_euclid(*cell_y);
                let z_in = z.rem_euclid(*cell_xz);
                if x_in == 0 && y_in == 0 && z_in == 0 {
                    return input.value(cx, x, y, z);
                }
                let volume = DensityVolume::with_steps(
                    [2, 2, 2],
                    [x - x_in, y - y_in, z - z_in],
                    [*cell_xz, *cell_y, *cell_xz],
                );
                let mut corners = [0.0f32; 8];
                input.volume(cx, &mut corners, &volume);
                let at = |cx: i32, cy: i32, cz: i32| corners[volume.index(cx, cy, cz)];
                let alpha_x = x_in as f32 / *cell_xz as f32;
                let alpha_y = y_in as f32 / *cell_y as f32;
                let alpha_z = z_in as f32 / *cell_xz as f32;
                lerp(
                    alpha_z,
                    lerp(
                        alpha_y,
                        lerp(alpha_x, at(0, 0, 0), at(1, 0, 0)),
                        lerp(alpha_x, at(0, 1, 0), at(1, 1, 0)),
                    ),
                    lerp(
                        alpha_y,
                        lerp(alpha_x, at(0, 0, 1), at(1, 0, 1)),
                        lerp(alpha_x, at(0, 1, 1), at(1, 1, 1)),
                    ),
                )
            }
            Self::Spline(spline) => {
                let mut cached = vec![f32::NAN; spline.coordinates.len()];
                spline.root.sample(&mut |index| {
                    if cached[index].is_nan() {
                        cached[index] = spline.coordinates[index].value(cx, x, y, z);
                    }
                    cached[index]
                })
            }
            Self::SliceX(input, slice_x) => input.value(cx, *slice_x, y, z),
            Self::SliceY(input, slice_y) => cx.sliced_y(self, input, x, *slice_y, z),
            Self::SliceZ(input, slice_z) => input.value(cx, x, y, *slice_z),
            Self::SliceXz(input, slice_x, slice_z) => input.value(cx, *slice_x, y, *slice_z),
            Self::Distance { metric, point } => {
                let dx = (x - point.x).unsigned_abs() as f32;
                let dy = (y - point.y).unsigned_abs() as f32;
                let dz = (z - point.z).unsigned_abs() as f32;
                match metric {
                    DistanceMetric::Euclidean => (dx * dx + dy * dy + dz * dz).sqrt(),
                    DistanceMetric::Manhattan => dx + dy + dz,
                    DistanceMetric::Chebyshev => dx.max(dy).max(dz),
                }
            }
            Self::IntervalSelect {
                input,
                thresholds,
                functions,
            } => {
                let value = input.value(cx, x, y, z);
                functions[select_index(thresholds, functions.len(), value)].value(cx, x, y, z)
            }
            Self::SingleThreshold {
                input,
                threshold,
                below,
                above,
            } => {
                if input.value(cx, x, y, z) < *threshold {
                    below.value(cx, x, y, z)
                } else {
                    above.value(cx, x, y, z)
                }
            }
            Self::FindTopSurface {
                density,
                upper,
                lower,
                cell_height,
            } => {
                let upper = upper.value(cx, x, y, z);
                find_surface(cx, density, *lower, *cell_height, x, z, upper)
            }
            Self::EndIslands(islands) => islands.value(x, z),
            Self::Beardifier => cx
                .beardifier
                .map_or(0.0, |beardifier| beardifier.sample(x, y, z)),
            Self::Cache { id, input, flat_y } => {
                let y = if *flat_y { 0 } else { y };
                cx.value_cached(*id, input, x, y, z)
            }
        }
    }

    /// Whether this sampler's value is the same at every Y of a block column: it never reads
    /// the Y coordinate (a noise scaled to zero in Y, a fixed-Y slice, a shift that only
    /// rearranges X and Z, ...). The climate samplers use it to key a `Cache` cell by column
    /// instead of by exact position; anything not proven here is reported as dependent.
    pub(crate) fn independent_of_y(&self) -> bool {
        match self {
            Self::Constant(_) | Self::ShiftB(_) | Self::EndIslands(_) | Self::SliceY(..) => true,
            Self::Noise { y_scale, .. } => *y_scale == 0.0,
            Self::ShiftedXz {
                shift_x,
                shift_z,
                y_scale,
                ..
            } => *y_scale == 0.0 && shift_x.independent_of_y() && shift_z.independent_of_y(),
            Self::Gradient { axis, .. } => matches!(axis, Axis::X | Axis::Z),
            Self::Abs(input)
            | Self::Square(input)
            | Self::Cube(input)
            | Self::LeakyRelu(input, _)
            | Self::Negate(input)
            | Self::Squeeze(input)
            | Self::ConstAdd(input, _)
            | Self::ConstMul(input, _)
            | Self::Clamp(input, _, _)
            | Self::ConstMin(input, _)
            | Self::ConstMax(input, _)
            | Self::ConstSub(_, input)
            | Self::ConstDiv(_, input)
            | Self::SliceX(input, _)
            | Self::SliceZ(input, _)
            | Self::SliceXz(input, _, _)
            | Self::RangeChoiceConst { input, .. }
            | Self::Cache { input, .. } => input.independent_of_y(),
            Self::Add(left, right)
            | Self::Sub(left, right)
            | Self::Mul(left, right)
            | Self::Div(left, right)
            | Self::Min(left, right, _)
            | Self::Max(left, right, _) => left.independent_of_y() && right.independent_of_y(),
            Self::RangeChoice {
                input,
                inside,
                outside,
                ..
            } => {
                input.independent_of_y() && inside.independent_of_y() && outside.independent_of_y()
            }
            Self::LerpConstFirst { alpha, second, .. } => {
                alpha.independent_of_y() && second.independent_of_y()
            }
            Self::LerpConstSecond { alpha, first, .. } => {
                alpha.independent_of_y() && first.independent_of_y()
            }
            Self::Lerp {
                alpha,
                first,
                second,
            } => alpha.independent_of_y() && first.independent_of_y() && second.independent_of_y(),
            Self::IntervalSelect {
                input, functions, ..
            } => {
                input.independent_of_y()
                    && functions.iter().all(|function| function.independent_of_y())
            }
            Self::SingleThreshold {
                input,
                below,
                above,
                ..
            } => input.independent_of_y() && below.independent_of_y() && above.independent_of_y(),
            Self::Spline(spline) => spline
                .coordinates
                .iter()
                .all(|coordinate| coordinate.independent_of_y()),
            Self::Interpolated { .. }
            | Self::Distance { .. }
            | Self::FindTopSurface { .. }
            | Self::Beardifier => false,
        }
    }

    /// Whether this sampler tree computes the end outer islands anywhere in it.
    fn contains_end_islands(&self) -> bool {
        match self {
            Self::Constant(_)
            | Self::Gradient { .. }
            | Self::Noise { .. }
            | Self::ShiftB(_)
            | Self::Distance { .. }
            | Self::Beardifier => false,
            Self::EndIslands(_) => true,
            Self::Abs(input)
            | Self::Square(input)
            | Self::Cube(input)
            | Self::LeakyRelu(input, _)
            | Self::Negate(input)
            | Self::Squeeze(input)
            | Self::ConstAdd(input, _)
            | Self::ConstMul(input, _)
            | Self::Clamp(input, _, _)
            | Self::ConstMin(input, _)
            | Self::ConstMax(input, _)
            | Self::ConstSub(_, input)
            | Self::ConstDiv(_, input)
            | Self::SliceX(input, _)
            | Self::SliceY(input, _)
            | Self::SliceZ(input, _)
            | Self::SliceXz(input, _, _)
            | Self::RangeChoiceConst { input, .. }
            | Self::Cache { input, .. }
            | Self::Interpolated { input, .. } => input.contains_end_islands(),
            Self::Add(left, right)
            | Self::Sub(left, right)
            | Self::Mul(left, right)
            | Self::Div(left, right)
            | Self::Min(left, right, _)
            | Self::Max(left, right, _) => {
                left.contains_end_islands() || right.contains_end_islands()
            }
            Self::ShiftedXz {
                shift_x, shift_z, ..
            } => shift_x.contains_end_islands() || shift_z.contains_end_islands(),
            Self::RangeChoice {
                input,
                inside,
                outside,
                ..
            } => {
                input.contains_end_islands()
                    || inside.contains_end_islands()
                    || outside.contains_end_islands()
            }
            Self::LerpConstFirst { alpha, second, .. } => {
                alpha.contains_end_islands() || second.contains_end_islands()
            }
            Self::LerpConstSecond { alpha, first, .. } => {
                alpha.contains_end_islands() || first.contains_end_islands()
            }
            Self::Lerp {
                alpha,
                first,
                second,
            } => {
                alpha.contains_end_islands()
                    || first.contains_end_islands()
                    || second.contains_end_islands()
            }
            Self::IntervalSelect {
                input, functions, ..
            } => {
                input.contains_end_islands()
                    || functions
                        .iter()
                        .any(|function| function.contains_end_islands())
            }
            Self::SingleThreshold {
                input,
                below,
                above,
                ..
            } => {
                input.contains_end_islands()
                    || below.contains_end_islands()
                    || above.contains_end_islands()
            }
            Self::FindTopSurface { density, upper, .. } => {
                density.contains_end_islands() || upper.contains_end_islands()
            }
            Self::Spline(spline) => spline
                .coordinates
                .iter()
                .any(|coordinate| coordinate.contains_end_islands()),
        }
    }

    /// Whether this sampler is the end islands erosion a chunk fill may sample once at
    /// a chunk-derived column: it contains the islands function and its value does not
    /// depend on Y ([`Sampler::independent_of_y`], so every Y of the column agrees).
    pub(crate) fn is_end_islands_erosion(&self) -> bool {
        self.independent_of_y() && self.contains_end_islands()
    }

    /// Samples every position of `volume` into `out` (`sampleVolume`).
    #[allow(
        clippy::too_many_lines,
        clippy::float_cmp,
        reason = "one dispatcher mirrors every vanilla sampler's volume loop"
    )]
    pub(crate) fn volume(&self, cx: &SamplerContext<'_>, out: &mut [f32], volume: &DensityVolume) {
        match self {
            Self::Constant(value) => out.fill(*value),
            Self::Abs(input) => map(cx, input, out, volume, f32::abs),
            Self::Square(input) => map(cx, input, out, volume, |value| value * value),
            Self::Cube(input) => map(cx, input, out, volume, |value| value * value * value),
            Self::LeakyRelu(input, factor) => {
                map(cx, input, out, volume, |value| leaky_relu(*factor, value));
            }
            Self::Negate(input) => map(cx, input, out, volume, |value| -value),
            Self::Squeeze(input) => map(cx, input, out, volume, squeeze),
            Self::Add(left, right) => zip(cx, left, right, out, volume, |l, r| l + r),
            Self::ConstAdd(left, right) => map(cx, left, out, volume, |value| value + right),
            Self::Sub(left, right) => zip(cx, left, right, out, volume, |l, r| l + -r),
            Self::ConstSub(left, right) => map(cx, right, out, volume, |value| left - value),
            Self::Mul(left, right) => zip(cx, left, right, out, volume, |l, r| l * r),
            Self::ConstMul(left, right) => map(cx, left, out, volume, |value| value * right),
            Self::Div(left, right) => zip(cx, left, right, out, volume, |l, r| l / r),
            Self::ConstDiv(left, right) => map(cx, right, out, volume, |value| left / value),
            Self::Min(left, right, _) => {
                zip(
                    cx,
                    left,
                    right,
                    out,
                    volume,
                    |l, r| if r < l { r } else { l },
                );
            }
            Self::ConstMin(left, right) => {
                map(cx, left, out, volume, |value| {
                    if *right < value { *right } else { value }
                });
            }
            Self::Max(left, right, _) => {
                zip(
                    cx,
                    left,
                    right,
                    out,
                    volume,
                    |l, r| if r > l { r } else { l },
                );
            }
            Self::ConstMax(left, right) => {
                map(cx, left, out, volume, |value| {
                    if *right > value { *right } else { value }
                });
            }
            Self::Clamp(input, min, max) => {
                map(cx, input, out, volume, |value| clamp(value, *min, *max));
            }
            Self::Gradient {
                axis,
                from,
                min,
                max,
                from_value,
                factor,
            } => {
                #[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotion")]
                let at = |coordinate: i32| {
                    from_value + (coordinate.clamp(*min, *max) - from) as f32 * factor
                };
                for z in 0..volume.size_z {
                    for x in 0..volume.size_x {
                        for y in 0..volume.size_y {
                            let coordinate = match axis {
                                Axis::X => volume.block_x(x),
                                Axis::Y => volume.block_y(y),
                                Axis::Z => volume.block_z(z),
                            };
                            out[volume.index(x, y, z)] = at(coordinate);
                        }
                    }
                }
            }
            Self::Noise {
                noise,
                xz_scale,
                y_scale,
            } => {
                out.fill(0.0);
                noise.add_to_volume(out, volume, *xz_scale, *y_scale, 1.0);
            }
            Self::ShiftedXz {
                shift_x,
                shift_z,
                noise,
                xz_scale,
                y_scale,
            } => {
                shift_x.volume(cx, out, volume);
                let mut shift_z_buffer = vec![0.0; volume.size()];
                shift_z.volume(cx, &mut shift_z_buffer, volume);
                let mut index = 0;
                for z in 0..volume.size_z {
                    let base_z = f64::from(volume.block_z(z)) * xz_scale;
                    for x in 0..volume.size_x {
                        let base_x = f64::from(volume.block_x(x)) * xz_scale;
                        for y in 0..volume.size_y {
                            let noise_x = base_x + f64::from(out[index]);
                            let noise_y = f64::from(volume.block_y(y)) * y_scale;
                            let noise_z = base_z + f64::from(shift_z_buffer[index]);
                            out[index] = noise.get(noise_x, noise_y, noise_z);
                            index += 1;
                        }
                    }
                }
            }
            Self::ShiftB(noise) => {
                let transposed = DensityVolume::with_steps(
                    [volume.size_z, volume.size_x, 1],
                    [volume.min_z, volume.min_x, 0],
                    [volume.step_z, volume.step_x, 1],
                );
                let mut buffer = vec![0.0; transposed.size()];
                noise.add_to_volume(&mut buffer, &transposed, 0.25, 0.25, 4.0);
                for z in 0..volume.size_z {
                    for x in 0..volume.size_x {
                        let value = buffer[transposed.index(z, x, 0)];
                        let start = volume.index(x, 0, z);
                        #[allow(clippy::cast_sign_loss, reason = "sizes are positive")]
                        out[start..start + volume.size_y as usize].fill(value);
                    }
                }
            }
            Self::RangeChoiceConst {
                input,
                min,
                max,
                inside,
                outside,
            } => map(cx, input, out, volume, |value| {
                if value >= *min && value < *max {
                    *inside
                } else {
                    *outside
                }
            }),
            Self::RangeChoice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                inside.volume(cx, out, volume);
                let mut input_buffer = vec![0.0; volume.size()];
                input.volume(cx, &mut input_buffer, volume);
                let mut outside_buffer = vec![0.0; volume.size()];
                outside.volume(cx, &mut outside_buffer, volume);
                for i in 0..out.len() {
                    let value = input_buffer[i];
                    if value.is_nan() || value < *min || value >= *max {
                        out[i] = outside_buffer[i];
                    }
                }
            }
            Self::LerpConstFirst {
                alpha,
                first,
                second,
            } => {
                alpha.volume(cx, out, volume);
                let mut second_buffer = vec![0.0; volume.size()];
                second.volume(cx, &mut second_buffer, volume);
                for i in 0..out.len() {
                    out[i] = lerp_choice(out[i], *first, second_buffer[i]);
                }
            }
            Self::LerpConstSecond {
                alpha,
                first,
                second,
            } => {
                alpha.volume(cx, out, volume);
                let mut first_buffer = vec![0.0; volume.size()];
                first.volume(cx, &mut first_buffer, volume);
                for i in 0..out.len() {
                    out[i] = lerp_choice(out[i], first_buffer[i], *second);
                }
            }
            Self::Lerp {
                alpha,
                first,
                second,
            } => {
                alpha.volume(cx, out, volume);
                let mut first_buffer = vec![0.0; volume.size()];
                first.volume(cx, &mut first_buffer, volume);
                let mut second_buffer = vec![0.0; volume.size()];
                second.volume(cx, &mut second_buffer, volume);
                for i in 0..out.len() {
                    out[i] = lerp_choice(out[i], first_buffer[i], second_buffer[i]);
                }
            }
            Self::Interpolated {
                input,
                cell_xz,
                cell_y,
                inv_xz,
                inv_y,
            } => interpolate_volume(cx, input, *cell_xz, *cell_y, *inv_xz, *inv_y, out, volume),
            Self::Spline(spline) => {
                let mut buffers: Vec<Option<Vec<f32>>> = vec![None; spline.coordinates.len()];
                for (i, slot) in out.iter_mut().enumerate() {
                    *slot = spline.root.sample(&mut |index| {
                        let buffer = buffers[index].get_or_insert_with(|| {
                            let mut buffer = vec![0.0; volume.size()];
                            spline.coordinates[index].volume(cx, &mut buffer, volume);
                            buffer
                        });
                        buffer[i]
                    });
                }
            }
            Self::SliceX(input, slice_x) => {
                if volume.size_x == 1 && volume.min_x == *slice_x {
                    input.volume(cx, out, volume);
                    return;
                }
                let inner = DensityVolume::with_steps(
                    [1, volume.size_y, volume.size_z],
                    [*slice_x, volume.min_y, volume.min_z],
                    [volume.step_x, volume.step_y, volume.step_z],
                );
                let mut buffer = vec![0.0; inner.size()];
                input.volume(cx, &mut buffer, &inner);
                let mut index = 0;
                for z in 0..volume.size_z {
                    for _ in 0..volume.size_x {
                        for y in 0..volume.size_y {
                            out[index] = buffer[inner.index(0, y, z)];
                            index += 1;
                        }
                    }
                }
            }
            Self::SliceXz(input, slice_x, slice_z) => {
                if volume.size_x == 1
                    && volume.size_z == 1
                    && volume.min_x == *slice_x
                    && volume.min_z == *slice_z
                {
                    input.volume(cx, out, volume);
                    return;
                }
                let inner = DensityVolume::with_steps(
                    [1, volume.size_y, 1],
                    [*slice_x, volume.min_y, *slice_z],
                    [volume.step_x, volume.step_y, volume.step_z],
                );
                let mut buffer = vec![0.0; inner.size()];
                input.volume(cx, &mut buffer, &inner);
                for z in 0..volume.size_z {
                    for x in 0..volume.size_x {
                        for y in 0..volume.size_y {
                            out[volume.index(x, y, z)] = buffer[inner.index(0, y, 0)];
                        }
                    }
                }
            }
            Self::SliceY(input, slice_y) => {
                if volume.size_y == 1 && volume.min_y == *slice_y {
                    input.volume(cx, out, volume);
                    return;
                }
                let inner = DensityVolume::with_steps(
                    [volume.size_x, 1, volume.size_z],
                    [volume.min_x, *slice_y, volume.min_z],
                    [volume.step_x, volume.step_y, volume.step_z],
                );
                let mut buffer = vec![0.0; inner.size()];
                input.volume(cx, &mut buffer, &inner);
                for z in 0..volume.size_z {
                    for x in 0..volume.size_x {
                        let value = buffer[inner.index(x, 0, z)];
                        let start = volume.index(x, 0, z);
                        #[allow(clippy::cast_sign_loss, reason = "sizes are positive")]
                        out[start..start + volume.size_y as usize].fill(value);
                    }
                }
            }
            Self::SliceZ(input, slice_z) => {
                if volume.size_z == 1 && volume.min_z == *slice_z {
                    input.volume(cx, out, volume);
                    return;
                }
                let inner = DensityVolume::with_steps(
                    [volume.size_x, volume.size_y, 1],
                    [volume.min_x, volume.min_y, *slice_z],
                    [volume.step_x, volume.step_y, volume.step_z],
                );
                let mut buffer = vec![0.0; inner.size()];
                input.volume(cx, &mut buffer, &inner);
                let mut index = 0;
                for _ in 0..volume.size_z {
                    for x in 0..volume.size_x {
                        for y in 0..volume.size_y {
                            out[index] = buffer[inner.index(x, y, 0)];
                            index += 1;
                        }
                    }
                }
            }
            Self::Distance { .. } => naive_volume(cx, self, out, volume),
            Self::Beardifier => beardifier_volume(cx, out, volume),
            Self::EndIslands(islands) => {
                // One value per column, repeated along Y.
                #[allow(clippy::cast_sign_loss, reason = "sizes are positive")]
                let size_y = volume.size_y as usize;
                for z in 0..volume.size_z {
                    let block_z = volume.block_z(z);
                    for x in 0..volume.size_x {
                        let start = volume.index(x, 0, z);
                        out[start..start + size_y].fill(islands.value(volume.block_x(x), block_z));
                    }
                }
            }
            Self::IntervalSelect {
                input,
                thresholds,
                functions,
            } => {
                input.volume(cx, out, volume);
                let buffers: Vec<Vec<f32>> = functions
                    .iter()
                    .map(|function| {
                        let mut buffer = vec![0.0; volume.size()];
                        function.volume(cx, &mut buffer, volume);
                        buffer
                    })
                    .collect();
                for i in 0..out.len() {
                    out[i] = buffers[select_index(thresholds, functions.len(), out[i])][i];
                }
            }
            Self::SingleThreshold {
                input,
                threshold,
                below,
                above,
            } => {
                input.volume(cx, out, volume);
                let mut below_buffer = vec![0.0; volume.size()];
                below.volume(cx, &mut below_buffer, volume);
                let mut above_buffer = vec![0.0; volume.size()];
                above.volume(cx, &mut above_buffer, volume);
                for i in 0..out.len() {
                    out[i] = if out[i] < *threshold {
                        below_buffer[i]
                    } else {
                        above_buffer[i]
                    };
                }
            }
            Self::FindTopSurface {
                density,
                upper,
                lower,
                cell_height,
            } => {
                assert_eq!(volume.size_y, 1, "find_top_surface samples one Y");
                upper.volume(cx, out, volume);
                let mut index = 0;
                for z in 0..volume.size_z {
                    let block_z = volume.block_z(z);
                    for x in 0..volume.size_x {
                        let block_x = volume.block_x(x);
                        out[index] = find_surface(
                            cx,
                            density,
                            *lower,
                            *cell_height,
                            block_x,
                            block_z,
                            out[index],
                        );
                        index += 1;
                    }
                }
            }
            Self::Cache { id, input, .. } => cx.volume_cached(*id, input, out, volume),
        }
    }

    /// A conservative y interval (`min..=max`, empty is `i32::MAX..=i32::MIN`) outside which
    /// this sampler cannot be positive, when read at block y in `range`: exact where the
    /// value provably is a constant or a branch of a range choice on the Y gradient, and
    /// `range` otherwise. Used to cut volume samples the material pass can never read.
    pub(crate) fn positive_y_extent(&self, range: (i32, i32)) -> (i32, i32) {
        match self {
            Self::Constant(value) => {
                if *value > 0.0 {
                    range
                } else {
                    EMPTY_Y
                }
            }
            Self::Cache { input, .. } => input.positive_y_extent(range),
            Self::Gradient { axis: Axis::Y, .. } => {
                let positive = gradient_at_y(self, range.0).is_some_and(|value| value > 0.0)
                    || gradient_at_y(self, range.1).is_some_and(|value| value > 0.0);
                if positive { range } else { EMPTY_Y }
            }
            Self::RangeChoice {
                input,
                min,
                max,
                inside,
                outside,
            } => match split_y_range(input, range, *min, *max) {
                Some((inside_range, outside_range)) => y_union(
                    y_intersect(inside.positive_y_extent(inside_range), inside_range),
                    y_intersect(outside.positive_y_extent(outside_range), outside_range),
                ),
                None => y_union(
                    inside.positive_y_extent(range),
                    outside.positive_y_extent(range),
                ),
            },
            _ => range,
        }
    }
}

/// An empty y interval.
const EMPTY_Y: (i32, i32) = (i32::MAX, i32::MIN);

/// The bounding interval of two y intervals.
fn y_union(left: (i32, i32), right: (i32, i32)) -> (i32, i32) {
    (left.0.min(right.0), left.1.max(right.1))
}

/// The intersection of two y intervals.
fn y_intersect(left: (i32, i32), right: (i32, i32)) -> (i32, i32) {
    let min = left.0.max(right.0);
    let max = left.1.min(right.1);
    if min > max { EMPTY_Y } else { (min, max) }
}

/// The value of a pure Y gradient (through caches) at block `y`, or `None` when `sampler`
/// is not one.
#[allow(
    clippy::cast_precision_loss,
    reason = "the Y coordinate is bounded and converted like the sampler's own gradient"
)]
fn gradient_at_y(sampler: &Sampler, y: i32) -> Option<f32> {
    match sampler {
        Sampler::Gradient {
            axis: Axis::Y,
            from,
            min,
            max,
            from_value,
            factor,
        } => Some(*from_value + (y.clamp(*min, *max) - from) as f32 * factor),
        Sampler::Cache { input, .. } => gradient_at_y(input, y),
        _ => None,
    }
}

/// Splits `range` into the y where the Y gradient `input` is inside `[min, max)` and the
/// rest; the bounding intervals of both sets (they may overlap only if the predicate were
/// not an interval, which it is). `None` when `input` is not a Y gradient.
fn split_y_range(
    input: &Sampler,
    (range_min, range_max): (i32, i32),
    min: f32,
    max: f32,
) -> Option<((i32, i32), (i32, i32))> {
    let mut inside = EMPTY_Y;
    let mut outside = EMPTY_Y;
    for y in range_min..=range_max {
        let value = gradient_at_y(input, y)?;
        if value >= min && value < max {
            inside = y_union(inside, (y, y));
        } else {
            outside = y_union(outside, (y, y));
        }
    }
    Some((inside, outside))
}

/// `DensitySampler.sampleVolumeNaive`: each position sampled on its own.
fn naive_volume(
    cx: &SamplerContext<'_>,
    sampler: &Sampler,
    out: &mut [f32],
    volume: &DensityVolume,
) {
    let mut index = 0;
    for z in 0..volume.size_z {
        let block_z = volume.block_z(z);
        for x in 0..volume.size_x {
            let block_x = volume.block_x(x);
            for y in 0..volume.size_y {
                out[index] = sampler.value(cx, block_x, volume.block_y(y), block_z);
                index += 1;
            }
        }
    }
}

/// The beardifier's volume: `Beardifier::sample` is exactly zero outside the affected box and
/// with `EMPTY`, so the whole volume is zeroed once and only the blocks inside the box are
/// sampled. Each (x, z) column is prepared once (the pieces that can reach it, with their
/// horizontal distances folded in) and then sampled per y, which is bit-identical to the
/// per-block `sample` loop. Identical to [`naive_volume`] with a [`Sampler::Beardifier`]
/// (whose outside-box and empty answers are the positive zero written here).
fn beardifier_volume(cx: &SamplerContext<'_>, out: &mut [f32], volume: &DensityVolume) {
    out.fill(0.0);
    let Some(beardifier) = cx.beardifier else {
        return;
    };
    let Some(affected) = beardifier.affected_box() else {
        return;
    };
    let mut column = PreparedColumn::new();
    for z in 0..volume.size_z {
        let block_z = volume.block_z(z);
        if block_z < affected.min_z || block_z > affected.max_z {
            continue;
        }
        for x in 0..volume.size_x {
            let block_x = volume.block_x(x);
            if block_x < affected.min_x || block_x > affected.max_x {
                continue;
            }
            column.prepare(beardifier, block_x, block_z);
            for y in 0..volume.size_y {
                let block_y = volume.block_y(y);
                if block_y < affected.min_y || block_y > affected.max_y {
                    continue;
                }
                out[volume.index(x, y, z)] = column.sample(block_y);
            }
        }
    }
}

/// A unary volume operation: the input's volume, then `operation` on each value.
fn map(
    cx: &SamplerContext<'_>,
    input: &Sampler,
    out: &mut [f32],
    volume: &DensityVolume,
    operation: impl Fn(f32) -> f32,
) {
    input.volume(cx, out, volume);
    for value in out.iter_mut() {
        *value = operation(*value);
    }
}

/// A binary volume operation: the left volume, then the right one, then `operation` on each
/// pair.
fn zip(
    cx: &SamplerContext<'_>,
    left: &Sampler,
    right: &Sampler,
    out: &mut [f32],
    volume: &DensityVolume,
    operation: impl Fn(f32, f32) -> f32,
) {
    left.volume(cx, out, volume);
    let mut right_buffer = vec![0.0; volume.size()];
    right.volume(cx, &mut right_buffer, volume);
    for (value, right) in out.iter_mut().zip(right_buffer) {
        *value = operation(*value, right);
    }
}

/// A lerp sampler's per-position choice: the first value at alpha 0, the second at alpha 1.
#[allow(clippy::float_cmp, reason = "vanilla compares the blend alpha exactly")]
fn lerp_choice(alpha: f32, first: f32, second: f32) -> f32 {
    if alpha == 0.0 {
        first
    } else if alpha == 1.0 {
        second
    } else {
        lerp(alpha, first, second)
    }
}

/// `IntervalSelectFunction.selectSamplerIndex`.
fn select_index(thresholds: &[f32], count: usize, value: f32) -> usize {
    thresholds
        .iter()
        .position(|threshold| value < *threshold)
        .unwrap_or(count - 1)
}

/// `FindTopSurfaceFunction.findSurfaceFrom`: the highest cell-aligned Y at or below the upper
/// bound where the density is positive, else the lower bound.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "Java's Mth.floor of the float bound and the int-to-float result"
)]
fn find_surface(
    cx: &SamplerContext<'_>,
    density: &Sampler,
    lower: i32,
    cell_height: i32,
    x: i32,
    z: i32,
    upper: f32,
) -> f32 {
    let top = java_floor(upper / cell_height as f32) * cell_height;
    if top <= lower {
        return lower as f32;
    }
    let mut probe = top;
    while probe >= lower {
        if density.value(cx, x, probe, z) > 0.0 {
            return probe as f32;
        }
        probe -= cell_height;
    }
    lower as f32
}

/// `Mth.floor(float)`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's saturating (int) narrowing"
)]
fn java_floor(value: f32) -> i32 {
    let truncated = value as i32;
    #[allow(clippy::cast_precision_loss, reason = "the comparison mirrors Java's")]
    if value < truncated as f32 {
        truncated - 1
    } else {
        truncated
    }
}

/// `InterpolatedFunction.Sampler.sampleVolume`.
#[allow(clippy::too_many_arguments)]
fn interpolate_volume(
    cx: &SamplerContext<'_>,
    input: &Sampler,
    cell_xz: i32,
    cell_y: i32,
    inv_xz: f32,
    inv_y: f32,
    out: &mut [f32],
    volume: &DensityVolume,
) {
    let aligned = (volume.step_x == cell_xz || volume.size_x == 1)
        && (volume.step_y == cell_y || volume.size_y == 1)
        && (volume.step_z == cell_xz || volume.size_z == 1)
        && volume.min_x.rem_euclid(cell_xz) == 0
        && volume.min_y.rem_euclid(cell_y) == 0
        && volume.min_z.rem_euclid(cell_xz) == 0;
    if aligned {
        input.volume(cx, out, volume);
    } else if volume.step_x == 1 && volume.step_y == 1 && volume.step_z == 1 {
        interpolate_blocks(cx, input, cell_xz, cell_y, inv_xz, inv_y, out, volume);
    } else {
        let blocks = DensityVolume::new(
            [
                volume.size_x * volume.step_x,
                volume.size_y * volume.step_y,
                volume.size_z * volume.step_z,
            ],
            [volume.min_x, volume.min_y, volume.min_z],
        );
        let mut buffer = vec![0.0; blocks.size()];
        interpolate_blocks(
            cx,
            input,
            cell_xz,
            cell_y,
            inv_xz,
            inv_y,
            &mut buffer,
            &blocks,
        );
        for z in 0..volume.size_z {
            for x in 0..volume.size_x {
                for y in 0..volume.size_y {
                    out[volume.index(x, y, z)] = buffer
                        [blocks.index(x * volume.step_x, y * volume.step_y, z * volume.step_z)];
                }
            }
        }
    }
}

/// `sampleWithBlockStep`: the cell corners as one volume, then each cell filled by lerping
/// along Z, then X, then stepping along Y.
#[allow(clippy::too_many_arguments)]
fn interpolate_blocks(
    cx: &SamplerContext<'_>,
    input: &Sampler,
    cell_xz: i32,
    cell_y: i32,
    inv_xz: f32,
    inv_y: f32,
    out: &mut [f32],
    volume: &DensityVolume,
) {
    let min_cell_x = volume.min_x.div_euclid(cell_xz);
    let min_cell_y = volume.min_y.div_euclid(cell_y);
    let min_cell_z = volume.min_z.div_euclid(cell_xz);
    let count_x = volume.max_x().div_euclid(cell_xz) - min_cell_x + 1;
    let count_y = volume.max_y().div_euclid(cell_y) - min_cell_y + 1;
    let count_z = volume.max_z().div_euclid(cell_xz) - min_cell_z + 1;
    let extra = |max: i32, cell: i32, count: i32| {
        if max.rem_euclid(cell) == 0 {
            count
        } else {
            count + 1
        }
    };
    let cells = DensityVolume::with_steps(
        [
            extra(volume.max_x(), cell_xz, count_x),
            extra(volume.max_y(), cell_y, count_y),
            extra(volume.max_z(), cell_xz, count_z),
        ],
        [
            min_cell_x * cell_xz,
            min_cell_y * cell_y,
            min_cell_z * cell_xz,
        ],
        [cell_xz, cell_y, cell_xz],
    );
    let mut corners = vec![0.0; cells.size()];
    input.volume(cx, &mut corners, &cells);
    let corner = |x: i32, y: i32, z: i32| corners[cells.index(x, y, z)];
    for cell_z in 0..count_z {
        let next_z = (cell_z + 1).min(cells.size_z - 1);
        for cell_x in 0..count_x {
            let next_x = (cell_x + 1).min(cells.size_x - 1);
            let mut v000 = corner(cell_x, 0, cell_z);
            let mut v100 = corner(next_x, 0, cell_z);
            let mut v001 = corner(cell_x, 0, next_z);
            let mut v101 = corner(next_x, 0, next_z);
            for row in 0..count_y {
                let next_y = (row + 1).min(cells.size_y - 1);
                let v010 = corner(cell_x, next_y, cell_z);
                let v110 = corner(next_x, next_y, cell_z);
                let v011 = corner(cell_x, next_y, next_z);
                let v111 = corner(next_x, next_y, next_z);
                let output_x = cells.block_x(cell_x) - volume.min_x;
                let output_y = cells.block_y(row) - volume.min_y;
                let output_z = cells.block_z(cell_z) - volume.min_z;
                let x0 = (-output_x).max(0);
                let y0 = (-output_y).max(0);
                let z0 = (-output_z).max(0);
                let x1 = cell_xz.min(volume.size_x - output_x) - 1;
                let y1 = cell_y.min(volume.size_y - output_y) - 1;
                let z1 = cell_xz.min(volume.size_z - output_z) - 1;
                #[allow(clippy::cast_precision_loss, reason = "small in-cell offsets")]
                for z in z0..=z1 {
                    let alpha_z = z as f32 * inv_xz;
                    let v00 = lerp(alpha_z, v000, v001);
                    let v01 = lerp(alpha_z, v010, v011);
                    let v10 = lerp(alpha_z, v100, v101);
                    let v11 = lerp(alpha_z, v110, v111);
                    for x in x0..=x1 {
                        let alpha_x = x as f32 * inv_xz;
                        let v0 = lerp(alpha_x, v00, v10);
                        let v1 = lerp(alpha_x, v01, v11);
                        let step = (v1 - v0) * inv_y;
                        let mut value = v0 + step * y0 as f32;
                        let first = volume.index(output_x + x, output_y + y0, output_z + z);
                        #[allow(clippy::cast_sign_loss, reason = "y1 >= y0 - 1")]
                        for slot in &mut out[first..first + (y1 - y0 + 1) as usize] {
                            *slot = value;
                            value += step;
                        }
                    }
                }
                v000 = v010;
                v100 = v110;
                v001 = v011;
                v101 = v111;
            }
        }
    }
}

/// Builds sampler trees from the parsed graph for one noise setting
/// (`DensityFunctionCompiler`). Cache ids are shared by every function it compiles.
#[derive(Debug, Default)]
pub(crate) struct SamplerCompiler {
    info: FxHashMap<usize, (u8, Interval)>,
    caches: FxHashMap<String, SamplerRef>,
    next_cache: usize,
}

/// A compiled function and, when it is a slice, its axis, coordinate and compiled input (the
/// compiler merges an X slice of a Z slice, or the reverse, into one XZ slice).
type Compiled = (SamplerRef, Option<(Axis, i32, SamplerRef)>);

const fn axis_bit(axis: Axis) -> u8 {
    match axis {
        Axis::X => AXIS_X,
        Axis::Y => AXIS_Y,
        Axis::Z => AXIS_Z,
    }
}

impl SamplerCompiler {
    /// Compiles one top-level function (`getSampler`).
    pub(crate) fn compile(&mut self, expr: &Expr) -> SamplerRef {
        self.rewrite(expr, AXIS_ALL).0
    }

    /// `SliceUniformAxes(parent).rewrite` fused with compilation: a function whose domain
    /// lacks axes of its parent's is sliced at coordinate 0 on them.
    fn rewrite(&mut self, expr: &Expr, parent: u8) -> Compiled {
        if matches!(**expr, Node::Constant(_) | Node::Gradient { .. }) {
            return self.compile_node(expr);
        }
        let axes = self.info(expr).0;
        let compiled = self.compile_node(expr);
        if axes == parent {
            return compiled;
        }
        let mut existing = 0;
        let mut node = expr;
        while let Node::Slice { axis, input, .. } = &**node {
            existing |= axis_bit(*axis);
            node = input;
        }
        let removed = parent & !axes & !existing;
        let mut compiled = compiled;
        for axis in [Axis::X, Axis::Z, Axis::Y] {
            if removed & axis_bit(axis) != 0 {
                compiled = wrap_slice(axis, 0, compiled);
            }
        }
        compiled
    }

    /// The domain axes and range of a parsed function (`domainAxes()`, `range()`).
    #[allow(clippy::too_many_lines)]
    fn info(&mut self, expr: &Expr) -> (u8, Interval) {
        let key = Arc::as_ptr(expr) as usize;
        if let Some(info) = self.info.get(&key) {
            return *info;
        }
        let info = match &**expr {
            Node::Constant(value) => (0, Interval::exact(*value)),
            Node::Unary(operation, input) => {
                let (axes, range) = self.info(input);
                let range = match operation {
                    Unary::Abs => Interval::abs(range),
                    Unary::Square => Interval::square(range),
                    Unary::Cube => Interval::map_monotonic(range, |v| v * v * v),
                    Unary::HalfNegative => Interval::map_monotonic(range, |v| leaky_relu(0.5, v)),
                    Unary::QuarterNegative => {
                        Interval::map_monotonic(range, |v| leaky_relu(0.25, v))
                    }
                    Unary::Negate => Interval::sub(Interval::exact(0.0), range),
                    Unary::Squeeze => Interval::map_monotonic(range, squeeze),
                };
                (axes, range)
            }
            Node::Binary(operation, left, right) => {
                let (left_axes, left) = self.info(left);
                let (right_axes, right) = self.info(right);
                let range = match operation {
                    Binary::Add => Interval::add(left, right),
                    Binary::Sub => Interval::sub(left, right),
                    Binary::Mul => Interval::mul(left, right),
                    Binary::Div => Interval::mul(left, Interval::reciprocal(right)),
                    Binary::Min => Interval::min(left, right),
                    Binary::Max => Interval::max(left, right),
                };
                (left_axes | right_axes, range)
            }
            Node::Clamp { input, min, max } => {
                let (axes, range) = self.info(input);
                (axes, Interval::clamp(range, *min, *max))
            }
            Node::Gradient {
                axis,
                from_value,
                to_value,
                ..
            } => (
                axis_bit(*axis),
                Interval::encapsulating_values(*from_value, *to_value),
            ),
            Node::Noise {
                xz_scale,
                y_scale,
                shift_x,
                shift_z,
                range,
                ..
            } => {
                let mut axes = AXIS_ALL;
                if *y_scale == 0.0 {
                    axes &= !AXIS_Y;
                }
                if *xz_scale == 0.0 {
                    axes &= !(AXIS_X | AXIS_Z);
                }
                let axes = axes | self.info(shift_x).0 | self.info(shift_z).0;
                (axes, Interval::of(-range, *range))
            }
            Node::Shift { range, .. } => (
                AXIS_X | AXIS_Z,
                Interval::mul(Interval::of(-range, *range), Interval::exact(4.0)),
            ),
            Node::Blended(sampler) => {
                let bound = sampler.range_bound();
                (AXIS_ALL, Interval::of(-bound, bound))
            }
            Node::RangeChoice {
                input,
                inside,
                outside,
                ..
            } => {
                let input_axes = self.info(input).0;
                let (inside_axes, inside) = self.info(inside);
                let (outside_axes, outside) = self.info(outside);
                (
                    input_axes | inside_axes | outside_axes,
                    Interval::encapsulating(&[inside, outside]),
                )
            }
            Node::Lerp {
                alpha,
                first,
                second,
            } => {
                let (alpha_axes, alpha) = self.info(alpha);
                let (first_axes, first) = self.info(first);
                let (second_axes, second) = self.info(second);
                (
                    alpha_axes | first_axes | second_axes,
                    Interval::lerp(alpha, first, second),
                )
            }
            Node::Interpolated { input, .. } | Node::Cache { input, .. } => self.info(input),
            Node::Spline { .. } => {
                let mut coordinates = Vec::new();
                let tree = spline_tree(expr, &mut coordinates);
                let mut axes = 0;
                let ranges: Vec<Interval> = coordinates
                    .iter()
                    .map(|(_, coordinate)| {
                        let (coordinate_axes, range) = self.info(coordinate);
                        axes |= coordinate_axes;
                        range
                    })
                    .collect();
                (axes, tree.range(&ranges))
            }
            Node::Slice { axis, input, .. } => {
                let (axes, range) = self.info(input);
                (axes & !axis_bit(*axis), range)
            }
            Node::Distance { .. } => (AXIS_ALL, Interval::of(0.0, f32::INFINITY)),
            Node::IntervalSelect {
                input, functions, ..
            } => {
                let mut axes = self.info(input).0;
                let mut ranges = Vec::with_capacity(functions.len());
                for function in functions {
                    let (function_axes, range) = self.info(function);
                    axes |= function_axes;
                    ranges.push(range);
                }
                (axes, Interval::encapsulating(&ranges))
            }
            Node::FindTopSurface {
                density,
                lower,
                upper,
                ..
            } => {
                let density_axes = self.info(density).0;
                let (upper_axes, upper) = self.info(upper);
                #[allow(clippy::cast_precision_loss, reason = "a small block height")]
                let lower = constant_i32(lower) as f32;
                (
                    (density_axes | upper_axes) & !AXIS_Y,
                    Interval::of(lower, java_max(lower, upper.max)),
                )
            }
            Node::Beardifier => (AXIS_ALL, Interval::INFINITE),
            Node::FreshBlendAlpha => (AXIS_X | AXIS_Z, Interval::of(0.0, 1.0)),
            Node::FreshZero => (AXIS_X | AXIS_Z, Interval::INFINITE),
            Node::EndOuterIslands(_) => (AXIS_X | AXIS_Z, Interval::of(-0.843_75, 0.5625)),
        };
        self.info.insert(key, info);
        info
    }
}

/// The spline tree of a `minecraft:spline` node; `coordinates` collects each distinct
/// coordinate (by its JSON).
fn spline_tree(expr: &Expr, coordinates: &mut Vec<(String, Expr)>) -> SplineTree {
    match &**expr {
        Node::Constant(value) => SplineTree::Constant(*value),
        Node::Spline {
            coordinate,
            coordinate_key,
            points,
        } => {
            let index = coordinates
                .iter()
                .position(|(key, _)| key == coordinate_key)
                .unwrap_or_else(|| {
                    coordinates.push((coordinate_key.clone(), Arc::clone(coordinate)));
                    coordinates.len() - 1
                });
            SplineTree::Multipoint {
                coordinate: index,
                locations: points.iter().map(|point| point.location).collect(),
                values: points
                    .iter()
                    .map(|point| spline_tree(&point.value, coordinates))
                    .collect(),
                derivatives: points.iter().map(|point| point.derivative).collect(),
            }
        }
        // The data codec only allows constants and nested splines as values.
        _ => SplineTree::Constant(0.0),
    }
}

impl SamplerCompiler {
    /// Compiles one function whose children are rewritten for its own domain.
    #[allow(clippy::too_many_lines)]
    fn compile_node(&mut self, expr: &Expr) -> Compiled {
        let axes = self.info(expr).0;
        let sampler = match &**expr {
            Node::Constant(value) => Sampler::Constant(*value),
            Node::Unary(operation, input) => {
                let input = self.child(input, axes);
                match operation {
                    Unary::Abs => Sampler::Abs(input),
                    Unary::Cube => Sampler::Cube(input),
                    Unary::HalfNegative => Sampler::LeakyRelu(input, 0.5),
                    Unary::Negate => Sampler::Negate(input),
                    Unary::QuarterNegative => Sampler::LeakyRelu(input, 0.25),
                    Unary::Square => Sampler::Square(input),
                    Unary::Squeeze => Sampler::Squeeze(input),
                }
            }
            Node::Binary(operation, left_expr, right_expr) => {
                let left = self.child(left_expr, axes);
                let right = self.child(right_expr, axes);
                let left_constant = constant(left_expr);
                let right_constant = constant(right_expr);
                match operation {
                    Binary::Add => match (left_constant, right_constant) {
                        (Some(value), _) => Sampler::ConstAdd(right, value),
                        (None, Some(value)) => Sampler::ConstAdd(left, value),
                        (None, None) => Sampler::Add(left, right),
                    },
                    Binary::Sub => match (left_constant, right_constant) {
                        (Some(value), _) => Sampler::ConstSub(value, right),
                        (None, Some(value)) => Sampler::ConstAdd(left, -value),
                        (None, None) => Sampler::Sub(left, right),
                    },
                    Binary::Mul => match (left_constant, right_constant) {
                        (Some(value), _) => Sampler::ConstMul(right, value),
                        (None, Some(value)) => Sampler::ConstMul(left, value),
                        (None, None) => Sampler::Mul(left, right),
                    },
                    Binary::Div => match (left_constant, right_constant) {
                        (Some(value), _) => Sampler::ConstDiv(value, right),
                        (None, Some(value)) => Sampler::ConstMul(left, 1.0 / value),
                        (None, None) => Sampler::Div(left, right),
                    },
                    Binary::Min | Binary::Max => {
                        let left_range = self.info(left_expr).1;
                        let right_range = self.info(right_expr).1;
                        let is_min = matches!(operation, Binary::Min);
                        // Non-overlapping inputs always pick the same side.
                        let (left_wins, right_wins) = if is_min {
                            (
                                left_range.max < right_range.min,
                                right_range.max < left_range.min,
                            )
                        } else {
                            (
                                left_range.min > right_range.max,
                                right_range.min > left_range.max,
                            )
                        };
                        if left_wins {
                            return (left, None);
                        }
                        if right_wins {
                            return (right, None);
                        }
                        match (left_constant, right_constant, is_min) {
                            (Some(value), _, true) => Sampler::ConstMin(right, value),
                            (None, Some(value), true) => Sampler::ConstMin(left, value),
                            (None, None, true) => Sampler::Min(left, right, right_range.min),
                            (Some(value), _, false) => Sampler::ConstMax(right, value),
                            (None, Some(value), false) => Sampler::ConstMax(left, value),
                            (None, None, false) => Sampler::Max(left, right, right_range.max),
                        }
                    }
                }
            }
            Node::Clamp { input, min, max } => Sampler::Clamp(self.child(input, axes), *min, *max),
            Node::Gradient {
                axis,
                from_coordinate,
                to_coordinate,
                from_value,
                to_value,
            } => {
                let range = to_coordinate - from_coordinate;
                #[allow(clippy::cast_precision_loss, reason = "Java's int-to-float promotion")]
                let factor = (to_value - from_value) / range as f32;
                Sampler::Gradient {
                    axis: *axis,
                    from: *from_coordinate,
                    min: (*from_coordinate).min(*to_coordinate),
                    max: (*from_coordinate).max(*to_coordinate),
                    from_value: *from_value,
                    factor,
                }
            }
            Node::Noise {
                sampler,
                xz_scale,
                y_scale,
                shift_x,
                shift_z,
                ..
            } => {
                let zero = |expr: &Expr| {
                    constant(expr).is_some_and(|value| value.to_bits() == 0.0f32.to_bits())
                };
                if zero(shift_x) && zero(shift_z) {
                    Sampler::Noise {
                        noise: Arc::clone(sampler),
                        xz_scale: *xz_scale,
                        y_scale: *y_scale,
                    }
                } else {
                    Sampler::ShiftedXz {
                        shift_x: self.child(shift_x, axes),
                        shift_z: self.child(shift_z, axes),
                        noise: Arc::clone(sampler),
                        xz_scale: *xz_scale,
                        y_scale: *y_scale,
                    }
                }
            }
            Node::Shift { sampler, kind, .. } => match kind {
                ShiftKind::A => Sampler::ConstMul(
                    Arc::new(Sampler::Noise {
                        noise: Arc::clone(sampler),
                        xz_scale: 0.25,
                        y_scale: 0.0,
                    }),
                    4.0,
                ),
                ShiftKind::B => Sampler::ShiftB(Arc::clone(sampler)),
            },
            Node::Blended(blended) => {
                let (min_limit, max_limit, main) = blended.stacks();
                let (xz_multiplier, y_multiplier, xz_factor, y_factor) = blended.scales();
                let noise = |stack: &Arc<NoiseStack>, xz_scale: f64, y_scale: f64| {
                    Arc::new(Sampler::Noise {
                        noise: Arc::clone(stack),
                        xz_scale,
                        y_scale,
                    })
                };
                let main = noise(main, xz_multiplier / xz_factor, y_multiplier / y_factor);
                Sampler::Lerp {
                    alpha: Arc::new(Sampler::Clamp(
                        Arc::new(Sampler::ConstAdd(main, 0.5)),
                        0.0,
                        1.0,
                    )),
                    first: noise(min_limit, xz_multiplier, y_multiplier),
                    second: noise(max_limit, xz_multiplier, y_multiplier),
                }
            }
            Node::RangeChoice {
                input,
                min,
                max,
                inside,
                outside,
            } => {
                let input_sampler = self.child(input, axes);
                match (constant(inside), constant(outside)) {
                    (Some(inside), Some(outside)) => Sampler::RangeChoiceConst {
                        input: input_sampler,
                        min: *min,
                        max: *max,
                        inside,
                        outside,
                    },
                    _ => Sampler::RangeChoice {
                        input: input_sampler,
                        min: *min,
                        max: *max,
                        inside: self.child(inside, axes),
                        outside: self.child(outside, axes),
                    },
                }
            }
            Node::Lerp {
                alpha,
                first,
                second,
            } => {
                let alpha_sampler = self.child(alpha, axes);
                let first_sampler = self.child(first, axes);
                let second_sampler = self.child(second, axes);
                if let Some(first) = constant(first) {
                    Sampler::LerpConstFirst {
                        alpha: alpha_sampler,
                        first,
                        second: second_sampler,
                    }
                } else if let Some(second) = constant(second) {
                    Sampler::LerpConstSecond {
                        alpha: alpha_sampler,
                        first: first_sampler,
                        second,
                    }
                } else {
                    Sampler::Lerp {
                        alpha: alpha_sampler,
                        first: first_sampler,
                        second: second_sampler,
                    }
                }
            }
            Node::Interpolated {
                input,
                cell_size_xz,
                cell_size_y,
            } => {
                #[allow(clippy::cast_precision_loss, reason = "small positive cell sizes")]
                let (inv_xz, inv_y) = (1.0 / *cell_size_xz as f32, 1.0 / *cell_size_y as f32);
                Sampler::Interpolated {
                    input: self.child(input, axes),
                    cell_xz: *cell_size_xz,
                    cell_y: *cell_size_y,
                    inv_xz,
                    inv_y,
                }
            }
            Node::Spline { .. } => {
                let mut coordinates = Vec::new();
                let root = spline_tree(expr, &mut coordinates);
                let coordinates = coordinates
                    .iter()
                    .map(|(_, coordinate)| self.child(coordinate, axes))
                    .collect();
                Sampler::Spline(Box::new(SplineSampler { root, coordinates }))
            }
            Node::Slice {
                axis,
                coordinate,
                input,
            } => return wrap_slice(*axis, *coordinate, self.rewrite(input, axes)),
            Node::Distance { metric, point } => Sampler::Distance {
                metric: *metric,
                point: *point,
            },
            Node::IntervalSelect {
                input,
                thresholds,
                functions,
            } => {
                let input = self.child(input, axes);
                if thresholds.len() == 1 {
                    Sampler::SingleThreshold {
                        input,
                        threshold: thresholds[0],
                        below: self.child(&functions[0], axes),
                        above: self.child(&functions[functions.len() - 1], axes),
                    }
                } else {
                    Sampler::IntervalSelect {
                        input,
                        thresholds: thresholds.clone(),
                        functions: functions
                            .iter()
                            .map(|function| self.child(function, axes))
                            .collect(),
                    }
                }
            }
            Node::FindTopSurface {
                density,
                lower,
                upper,
                cell_height,
            } => {
                let finder = Sampler::FindTopSurface {
                    density: self.child(density, axes),
                    upper: self.child(upper, axes),
                    lower: constant_i32(lower),
                    cell_height: *cell_height,
                };
                Sampler::SliceY(Arc::new(finder), 0)
            }
            Node::Beardifier => Sampler::Beardifier,
            Node::FreshBlendAlpha => Sampler::Constant(1.0),
            Node::FreshZero => Sampler::Constant(0.0),
            Node::EndOuterIslands(islands) => Sampler::EndIslands(Arc::clone(islands)),
            Node::Cache { input, key } => return (self.prepared(input, key), None),
        };
        (Arc::new(sampler), None)
    }

    fn child(&mut self, expr: &Expr, parent: u8) -> SamplerRef {
        self.rewrite(expr, parent).0
    }

    /// `reuseOrPrepareCache`: one cache id per distinct input, its input compiled as a
    /// top-level function.
    fn prepared(&mut self, input: &Expr, key: &str) -> SamplerRef {
        if let Some(sampler) = self.caches.get(key) {
            return Arc::clone(sampler);
        }
        let id = self.next_cache;
        self.next_cache += 1;
        let input = self.rewrite(input, AXIS_ALL).0;
        let flat_y = input.independent_of_y();
        let sampler = Arc::new(Sampler::Cache { id, input, flat_y });
        self.caches.insert(key.to_owned(), Arc::clone(&sampler));
        sampler
    }
}

/// Wraps a compiled function in a slice (`SliceFunction.compileSampler`).
fn wrap_slice(axis: Axis, coordinate: i32, (input, top): Compiled) -> Compiled {
    let sampler = match (axis, top) {
        (Axis::X, Some((Axis::Z, slice_z, inner))) => Sampler::SliceXz(inner, coordinate, slice_z),
        (Axis::Z, Some((Axis::X, slice_x, inner))) => Sampler::SliceXz(inner, slice_x, coordinate),
        (Axis::X, _) => Sampler::SliceX(Arc::clone(&input), coordinate),
        (Axis::Y, _) => Sampler::SliceY(Arc::clone(&input), coordinate),
        (Axis::Z, _) => Sampler::SliceZ(Arc::clone(&input), coordinate),
    };
    (Arc::new(sampler), Some((axis, coordinate, input)))
}

/// The value of a constant node.
fn constant(expr: &Expr) -> Option<f32> {
    match **expr {
        Node::Constant(value) => Some(value),
        _ => None,
    }
}

/// The integer value of a constant node (`find_top_surface`'s integer lower bound).
#[allow(clippy::cast_possible_truncation, reason = "the codec reads an int")]
fn constant_i32(expr: &Expr) -> i32 {
    constant(expr).map_or(0, |value| value as i32)
}

#[cfg(test)]
mod beardifier_tests {
    use super::*;
    use crate::structure::bbox::BoundingBox;
    use crate::structure::beard::Rigid;
    use crate::structure::types::{JigsawJunction, Projection, TerrainAdaptation};

    /// A tiny deterministic generator; the test never touches randomness outside itself.
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u32 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 32) as u32
        }

        fn range(&mut self, min: i32, max: i32) -> i32 {
            let span = (max - min + 1).cast_unsigned();
            min + (self.next() % span).cast_signed()
        }
    }

    fn random_beardifier(rng: &mut Lcg) -> Beardifier {
        if rng.next().is_multiple_of(3) {
            Beardifier::EMPTY
        } else {
            let rigids = (0..rng.next() % 3)
                .map(|_| {
                    let x = rng.range(-40, 40);
                    let y = rng.range(-80, 120);
                    let z = rng.range(-40, 40);
                    let bbox = BoundingBox::new(
                        x,
                        y,
                        z,
                        x + rng.range(-8, 8),
                        y + rng.range(0, 16),
                        z + rng.range(-8, 8),
                    );
                    let adaptation = match rng.next() % 5 {
                        0 => TerrainAdaptation::Bury,
                        1 => TerrainAdaptation::BeardThin,
                        2 => TerrainAdaptation::BeardBox,
                        3 => TerrainAdaptation::Encapsulate,
                        _ => TerrainAdaptation::None,
                    };
                    Rigid {
                        bbox,
                        adaptation,
                        ground_level_delta: rng.range(-2, 2),
                    }
                })
                .collect();
            let junctions = (0..rng.next() % 3)
                .map(|_| JigsawJunction {
                    source_x: rng.range(-40, 40),
                    source_ground_y: rng.range(-80, 120),
                    source_z: rng.range(-40, 40),
                    delta_y: rng.range(-4, 4),
                    dest_projection: if rng.next().is_multiple_of(2) {
                        Projection::Rigid
                    } else {
                        Projection::TerrainMatching
                    },
                })
                .collect();
            let a = rng.next() % 4;
            let affected = match a {
                0 => None,
                _ => Some(BoundingBox::new(
                    rng.range(-64, 0),
                    rng.range(-100, 40),
                    rng.range(-64, 0),
                    rng.range(0, 64),
                    rng.range(40, 160),
                    rng.range(0, 64),
                )),
            };
            Beardifier::new(rigids, junctions, affected)
        }
    }

    /// The beardifier volume fast path must be bit for bit the old per-block
    /// `Sampler::value` loop, for empty, boxed and piece-carrying beardifiers and for block,
    /// stepped and single-sample volumes at negative and positive coordinates.
    #[test]
    fn beardifier_volume_matches_the_point_loop() {
        let mut rng = Lcg(0x1234_5678_9abc_def0);
        for _ in 0..400 {
            let beardifier = random_beardifier(&mut rng);
            let size = [
                if rng.next().is_multiple_of(3) {
                    1
                } else {
                    rng.range(2, 9)
                },
                if rng.next().is_multiple_of(3) {
                    1
                } else {
                    rng.range(2, 13)
                },
                if rng.next().is_multiple_of(3) {
                    1
                } else {
                    rng.range(2, 9)
                },
            ];
            let min = [rng.range(-80, 80), rng.range(-100, 100), rng.range(-80, 80)];
            let step = match rng.next() % 3 {
                0 => [1, 1, 1],
                1 => [4, 8, 4],
                _ => [rng.range(1, 5), rng.range(1, 9), rng.range(1, 5)],
            };
            let volume = DensityVolume::with_steps(size, min, step);
            let cx = SamplerContext::uncached(DensityContext::with_beardifier(&beardifier));
            let sampler = Sampler::Beardifier;
            let mut got = vec![f32::NAN; volume.size()];
            sampler.volume(&cx, &mut got, &volume);

            let mut expected = vec![0.0f32; volume.size()];
            let mut index = 0;
            for z in 0..volume.size_z() {
                let block_z = volume.block_z(z);
                for x in 0..volume.size_x() {
                    let block_x = volume.block_x(x);
                    for y in 0..volume.size_y() {
                        expected[index] = sampler.value(&cx, block_x, volume.block_y(y), block_z);
                        index += 1;
                    }
                }
            }
            for (i, (got, expected)) in got.iter().zip(&expected).enumerate() {
                assert_eq!(
                    got.to_bits(),
                    expected.to_bits(),
                    "sample {i} differs for volume {size:?} at {min:?} step {step:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod end_islands_volume_tests {
    use super::*;

    /// The volume sample is bit for bit the point sample, at block, quart and section
    /// steps, west/north of the origin included.
    #[test]
    fn end_islands_volume_matches_point_values() {
        let sampler = Sampler::EndIslands(Arc::new(EndIslands::new(1_234_567)));
        let cx = SamplerContext::uncached(DensityContext::EMPTY);
        for (size, min, step) in [
            ([17, 3, 17], [-9, -5, -9], [1, 7, 1]),
            ([5, 2, 5], [800, 0, 800], [4, 1, 4]),
            ([3, 4, 3], [1600, 64, 1600], [8, 4, 8]),
            ([9, 1, 9], [-2400, 0, 2000], [1, 1, 1]),
        ] {
            let volume = DensityVolume::with_steps(size, min, step);
            let mut got = vec![f32::NAN; volume.size()];
            sampler.volume(&cx, &mut got, &volume);
            let mut index = 0;
            for z in 0..volume.size_z() {
                for x in 0..volume.size_x() {
                    for y in 0..volume.size_y() {
                        let expected = sampler.value(
                            &cx,
                            volume.block_x(x),
                            volume.block_y(y),
                            volume.block_z(z),
                        );
                        assert_eq!(
                            got[index].to_bits(),
                            expected.to_bits(),
                            "sample {index} differs for volume {size:?} at {min:?} step {step:?}"
                        );
                        index += 1;
                    }
                }
            }
        }
    }
}

/// Oracles for the volume loops: transcriptions of the original loop shapes, kept so a
/// loop restructure or a buffer-reuse change is caught bit for bit. The operand volumes
/// are evaluated with the production code; what is pinned here is how the loops under
/// test combine, broadcast and interpolate them.
#[cfg(test)]
mod volume_reference_tests {
    use std::sync::Arc;

    use super::{
        DensityVolume, Sampler, SamplerContext, interpolate_blocks, interpolate_volume, lerp,
    };
    use crate::density::{Axis, DensityContext};
    use crate::noise::{Noise, NormalNoise};
    use crate::random::Random;

    type Ref = Arc<Sampler>;

    /// `(size, min, step, cell_xz, cell_y)` for the interpolation shapes.
    type Shape = ([i32; 3], [i32; 3], [i32; 3], i32, i32);

    type Expected = Box<dyn Fn(&DensityVolume) -> Vec<f32>>;

    /// The per-position lerp choice of the volume loops, transcribed: the first value
    /// at alpha 0, the second at alpha 1, otherwise the plain lerp.
    #[allow(clippy::float_cmp, reason = "vanilla compares the blend alpha exactly")]
    fn reference_lerp_choice(alpha: f32, first: f32, second: f32) -> f32 {
        if alpha == 0.0 {
            first
        } else if alpha == 1.0 {
            second
        } else {
            first + alpha * (second - first)
        }
    }

    fn noise_sampler(seed: i64) -> Ref {
        let parity = NormalNoise::create_parity(-2, &[1.0, 1.0, 1.0]);
        let mut random = Random::xoroshiro(seed);
        Arc::new(Sampler::Noise {
            noise: Arc::new(parity.create(&mut random)),
            xz_scale: 0.013,
            y_scale: 0.007,
        })
    }

    fn gradient_y() -> Ref {
        Arc::new(Sampler::Gradient {
            axis: Axis::Y,
            from: -64,
            min: -64,
            max: 320,
            from_value: -0.35,
            factor: 0.013,
        })
    }

    fn gradient_x() -> Ref {
        Arc::new(Sampler::Gradient {
            axis: Axis::X,
            from: -32,
            min: -32,
            max: 64,
            from_value: 0.2,
            factor: -0.007,
        })
    }

    fn volume_of(sampler: &Sampler, volume: &DensityVolume) -> Vec<f32> {
        let cx = SamplerContext::uncached(DensityContext::EMPTY);
        let mut buffer = vec![f32::NAN; volume.size()];
        sampler.volume(&cx, &mut buffer, volume);
        buffer
    }

    fn assert_bits(got: &[f32], expected: &[f32], what: &str) {
        assert_eq!(got.len(), expected.len(), "{what}: length");
        for (i, (got, expected)) in got.iter().zip(expected).enumerate() {
            assert_eq!(got.to_bits(), expected.to_bits(), "{what}: sample {i}");
        }
    }

    /// The original `interpolate_blocks` loop: corner volume, then per cell a Z lerp, an
    /// X lerp and a Y walk that adds the step repeatedly.
    #[allow(clippy::too_many_arguments)]
    fn reference_interpolate_blocks(
        cx: &SamplerContext<'_>,
        input: &Sampler,
        cell_xz: i32,
        cell_y: i32,
        inv_xz: f32,
        inv_y: f32,
        out: &mut [f32],
        volume: &DensityVolume,
    ) {
        let min_cell_x = volume.min_x.div_euclid(cell_xz);
        let min_cell_y = volume.min_y.div_euclid(cell_y);
        let min_cell_z = volume.min_z.div_euclid(cell_xz);
        let count_x = volume.max_x().div_euclid(cell_xz) - min_cell_x + 1;
        let count_y = volume.max_y().div_euclid(cell_y) - min_cell_y + 1;
        let count_z = volume.max_z().div_euclid(cell_xz) - min_cell_z + 1;
        let extra = |max: i32, cell: i32, count: i32| {
            if max.rem_euclid(cell) == 0 {
                count
            } else {
                count + 1
            }
        };
        let cells = DensityVolume::with_steps(
            [
                extra(volume.max_x(), cell_xz, count_x),
                extra(volume.max_y(), cell_y, count_y),
                extra(volume.max_z(), cell_xz, count_z),
            ],
            [
                min_cell_x * cell_xz,
                min_cell_y * cell_y,
                min_cell_z * cell_xz,
            ],
            [cell_xz, cell_y, cell_xz],
        );
        let mut corners = vec![0.0; cells.size()];
        input.volume(cx, &mut corners, &cells);
        let corner = |x: i32, y: i32, z: i32| corners[cells.index(x, y, z)];
        for cell_z in 0..count_z {
            let next_z = (cell_z + 1).min(cells.size_z - 1);
            for cell_x in 0..count_x {
                let next_x = (cell_x + 1).min(cells.size_x - 1);
                let mut v000 = corner(cell_x, 0, cell_z);
                let mut v100 = corner(next_x, 0, cell_z);
                let mut v001 = corner(cell_x, 0, next_z);
                let mut v101 = corner(next_x, 0, next_z);
                for row in 0..count_y {
                    let next_y = (row + 1).min(cells.size_y - 1);
                    let v010 = corner(cell_x, next_y, cell_z);
                    let v110 = corner(next_x, next_y, cell_z);
                    let v011 = corner(cell_x, next_y, next_z);
                    let v111 = corner(next_x, next_y, next_z);
                    let output_x = cells.block_x(cell_x) - volume.min_x;
                    let output_y = cells.block_y(row) - volume.min_y;
                    let output_z = cells.block_z(cell_z) - volume.min_z;
                    let x0 = (-output_x).max(0);
                    let y0 = (-output_y).max(0);
                    let z0 = (-output_z).max(0);
                    let x1 = cell_xz.min(volume.size_x - output_x) - 1;
                    let y1 = cell_y.min(volume.size_y - output_y) - 1;
                    let z1 = cell_xz.min(volume.size_z - output_z) - 1;
                    #[allow(clippy::cast_precision_loss, reason = "small in-cell offsets")]
                    for z in z0..=z1 {
                        let alpha_z = z as f32 * inv_xz;
                        let v00 = lerp(alpha_z, v000, v001);
                        let v01 = lerp(alpha_z, v010, v011);
                        let v10 = lerp(alpha_z, v100, v101);
                        let v11 = lerp(alpha_z, v110, v111);
                        for x in x0..=x1 {
                            let alpha_x = x as f32 * inv_xz;
                            let v0 = lerp(alpha_x, v00, v10);
                            let v1 = lerp(alpha_x, v01, v11);
                            let step = (v1 - v0) * inv_y;
                            let mut value = v0 + step * y0 as f32;
                            let first = volume.index(output_x + x, output_y + y0, output_z + z);
                            #[allow(clippy::cast_sign_loss, reason = "y1 >= y0 - 1")]
                            for slot in &mut out[first..first + (y1 - y0 + 1) as usize] {
                                *slot = value;
                                value += step;
                            }
                        }
                    }
                    v000 = v010;
                    v100 = v110;
                    v001 = v011;
                    v101 = v111;
                }
            }
        }
    }

    /// The original `interpolate_volume` branch structure on top of the reference loop.
    #[allow(clippy::too_many_arguments)]
    fn reference_interpolate_volume(
        cx: &SamplerContext<'_>,
        input: &Sampler,
        cell_xz: i32,
        cell_y: i32,
        inv_xz: f32,
        inv_y: f32,
        out: &mut [f32],
        volume: &DensityVolume,
    ) {
        let aligned = (volume.step_x == cell_xz || volume.size_x == 1)
            && (volume.step_y == cell_y || volume.size_y == 1)
            && (volume.step_z == cell_xz || volume.size_z == 1)
            && volume.min_x.rem_euclid(cell_xz) == 0
            && volume.min_y.rem_euclid(cell_y) == 0
            && volume.min_z.rem_euclid(cell_xz) == 0;
        if aligned {
            input.volume(cx, out, volume);
        } else if volume.step_x == 1 && volume.step_y == 1 && volume.step_z == 1 {
            reference_interpolate_blocks(cx, input, cell_xz, cell_y, inv_xz, inv_y, out, volume);
        } else {
            let blocks = DensityVolume::new(
                [
                    volume.size_x * volume.step_x,
                    volume.size_y * volume.step_y,
                    volume.size_z * volume.step_z,
                ],
                [volume.min_x, volume.min_y, volume.min_z],
            );
            let mut buffer = vec![0.0; blocks.size()];
            reference_interpolate_blocks(
                cx,
                input,
                cell_xz,
                cell_y,
                inv_xz,
                inv_y,
                &mut buffer,
                &blocks,
            );
            for z in 0..volume.size_z {
                for x in 0..volume.size_x {
                    for y in 0..volume.size_y {
                        out[volume.index(x, y, z)] = buffer
                            [blocks.index(x * volume.step_x, y * volume.step_y, z * volume.step_z)];
                    }
                }
            }
        }
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one table of interpolation shapes")]
    fn interpolated_volumes_match_the_reference_loops() {
        let cached_noise = Arc::new(Sampler::Cache {
            id: 0,
            input: noise_sampler(99),
            flat_y: false,
        });
        let inputs: Vec<Ref> = vec![
            Arc::new(Sampler::Add(noise_sampler(1234), gradient_y())),
            Arc::new(Sampler::ConstMul(
                Arc::new(Sampler::Clamp(
                    Arc::new(Sampler::Add(cached_noise.clone(), gradient_x())),
                    -1.0,
                    1.0,
                )),
                2.5,
            )),
            Arc::new(Sampler::Mul(
                Arc::new(Sampler::Square(noise_sampler(-7))),
                gradient_x(),
            )),
        ];
        // (size, min, step, cell_xz, cell_y)
        let shapes: [Shape; 8] = [
            ([16, 48, 16], [3, -64, -5], [1, 1, 1], 4, 8),
            ([5, 9, 5], [-1, -65, 0], [1, 1, 1], 4, 8),
            ([1, 1, 1], [7, 3, -9], [1, 1, 1], 4, 8),
            ([17, 33, 13], [-32, -64, -32], [1, 1, 1], 4, 8),
            ([9, 9, 9], [2, 2, 2], [1, 1, 1], 16, 16),
            ([8, 16, 8], [-8, -16, -8], [1, 1, 1], 1, 1),
            ([3, 5, 3], [0, 0, 0], [1, 1, 1], 2, 3),
            ([3, 4, 3], [1, -60, 1], [2, 3, 2], 4, 8),
        ];
        let cached_cx = SamplerContext::cached(DensityContext::EMPTY);
        for (input_index, input) in inputs.iter().enumerate() {
            for (shape_index, &(size, min, step, cell_xz, cell_y)) in shapes.iter().enumerate() {
                let volume = DensityVolume::with_steps(size, min, step);
                #[allow(clippy::cast_precision_loss, reason = "small positive cell sizes")]
                let (inv_xz, inv_y) = (1.0 / cell_xz as f32, 1.0 / cell_y as f32);
                let what = format!("input {input_index} shape {shape_index}");
                // Direct blocks path on the unit-step shapes.
                if step == [1, 1, 1] {
                    let cx = SamplerContext::uncached(DensityContext::EMPTY);
                    let mut got = vec![f32::NAN; volume.size()];
                    interpolate_blocks(
                        &cx, input, cell_xz, cell_y, inv_xz, inv_y, &mut got, &volume,
                    );
                    let mut expected = vec![f32::NAN; volume.size()];
                    reference_interpolate_blocks(
                        &cx,
                        input,
                        cell_xz,
                        cell_y,
                        inv_xz,
                        inv_y,
                        &mut expected,
                        &volume,
                    );
                    assert_bits(&got, &expected, &format!("{what} blocks"));
                }
                // The volume dispatcher, through a cached context shared across shapes
                // (the second input carries a cache node).
                let mut got = vec![f32::NAN; volume.size()];
                interpolate_volume(
                    &cached_cx, input, cell_xz, cell_y, inv_xz, inv_y, &mut got, &volume,
                );
                let cx = SamplerContext::uncached(DensityContext::EMPTY);
                let mut expected = vec![f32::NAN; volume.size()];
                reference_interpolate_volume(
                    &cx,
                    input,
                    cell_xz,
                    cell_y,
                    inv_xz,
                    inv_y,
                    &mut expected,
                    &volume,
                );
                assert_bits(&got, &expected, &format!("{what} volume"));
                // An aligned stepped shape takes the direct input volume.
                if shape_index == 7 {
                    let aligned = DensityVolume::with_steps([3, 5, 3], [0, -64, 0], [4, 8, 4]);
                    let mut got = vec![f32::NAN; aligned.size()];
                    interpolate_volume(
                        &cached_cx, input, cell_xz, cell_y, inv_xz, inv_y, &mut got, &aligned,
                    );
                    assert_bits(
                        &got,
                        &volume_of(input, &aligned),
                        &format!("{what} aligned"),
                    );
                }
            }
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table of volume combinator cases"
    )]
    fn volume_combinators_match_their_elementwise_reference() {
        let left = noise_sampler(4321);
        let right = gradient_x();
        let float_right = Arc::new(Sampler::ConstMul(
            Arc::new(Sampler::Add(left.clone(), gradient_y())),
            -1.75,
        ));
        let unary = |input: Ref, operation: fn(f32) -> f32| -> Expected {
            Box::new(move |volume| {
                volume_of(&input, volume)
                    .into_iter()
                    .map(operation)
                    .collect()
            })
        };
        let binary = |l: Ref, r: Ref, operation: fn(f32, f32) -> f32| -> Expected {
            Box::new(move |volume| {
                let left_buffer = volume_of(&l, volume);
                let right_buffer = volume_of(&r, volume);
                left_buffer
                    .into_iter()
                    .zip(right_buffer)
                    .map(|(a, b)| operation(a, b))
                    .collect()
            })
        };
        let cases: Vec<(&str, Ref, Expected)> = vec![
            (
                "abs",
                Arc::new(Sampler::Abs(left.clone())),
                unary(left.clone(), f32::abs),
            ),
            (
                "square",
                Arc::new(Sampler::Square(left.clone())),
                unary(left.clone(), |v| v * v),
            ),
            (
                "cube",
                Arc::new(Sampler::Cube(left.clone())),
                unary(left.clone(), |v| v * v * v),
            ),
            (
                "negate",
                Arc::new(Sampler::Negate(left.clone())),
                unary(left.clone(), |v| -v),
            ),
            (
                "squeeze",
                Arc::new(Sampler::Squeeze(left.clone())),
                unary(left.clone(), super::squeeze),
            ),
            (
                "leaky",
                Arc::new(Sampler::LeakyRelu(left.clone(), 0.25)),
                unary(left.clone(), |v| super::leaky_relu(0.25, v)),
            ),
            (
                "clamp",
                Arc::new(Sampler::Clamp(left.clone(), -0.8, 0.9)),
                unary(left.clone(), |v| super::clamp(v, -0.8, 0.9)),
            ),
            (
                "const-add",
                Arc::new(Sampler::ConstAdd(left.clone(), 1.25)),
                unary(left.clone(), |v| v + 1.25),
            ),
            (
                "const-sub",
                Arc::new(Sampler::ConstSub(2.0, left.clone())),
                unary(left.clone(), |v| 2.0 - v),
            ),
            (
                "const-mul",
                Arc::new(Sampler::ConstMul(left.clone(), -3.0)),
                unary(left.clone(), |v| v * -3.0),
            ),
            (
                "const-div",
                Arc::new(Sampler::ConstDiv(5.0, left.clone())),
                unary(left.clone(), |v| 5.0 / v),
            ),
            (
                "const-min",
                Arc::new(Sampler::ConstMin(left.clone(), 0.25)),
                unary(left.clone(), |v| if 0.25 < v { 0.25 } else { v }),
            ),
            (
                "const-max",
                Arc::new(Sampler::ConstMax(left.clone(), -0.25)),
                unary(left.clone(), |v| if -0.25 > v { -0.25 } else { v }),
            ),
            (
                "add",
                Arc::new(Sampler::Add(left.clone(), right.clone())),
                binary(left.clone(), right.clone(), |l, r| l + r),
            ),
            (
                "sub",
                Arc::new(Sampler::Sub(left.clone(), right.clone())),
                binary(left.clone(), right.clone(), |l, r| l + -r),
            ),
            (
                "mul",
                Arc::new(Sampler::Mul(left.clone(), right.clone())),
                binary(left.clone(), right.clone(), |l, r| l * r),
            ),
            (
                "div",
                Arc::new(Sampler::Div(left.clone(), right.clone())),
                binary(left.clone(), right.clone(), |l, r| l / r),
            ),
            (
                "min",
                Arc::new(Sampler::Min(left.clone(), right.clone(), 0.0)),
                binary(
                    left.clone(),
                    right.clone(),
                    |l, r| if r < l { r } else { l },
                ),
            ),
            (
                "max",
                Arc::new(Sampler::Max(left.clone(), right.clone(), 0.0)),
                binary(
                    left.clone(),
                    right.clone(),
                    |l, r| if r > l { r } else { l },
                ),
            ),
            (
                "range-choice",
                Arc::new(Sampler::RangeChoice {
                    input: left.clone(),
                    min: -0.2,
                    max: 0.3,
                    inside: right.clone(),
                    outside: float_right.clone(),
                }),
                Box::new({
                    let (inside, input, outside) =
                        (right.clone(), left.clone(), float_right.clone());
                    move |volume| {
                        let mut out = volume_of(&inside, volume);
                        let input_buffer = volume_of(&input, volume);
                        let outside_buffer = volume_of(&outside, volume);
                        for i in 0..out.len() {
                            let value = input_buffer[i];
                            if value.is_nan() || value < -0.2 || value >= 0.3 {
                                out[i] = outside_buffer[i];
                            }
                        }
                        out
                    }
                }),
            ),
            (
                "lerp-const-first",
                Arc::new(Sampler::LerpConstFirst {
                    alpha: left.clone(),
                    first: 0.5,
                    second: float_right.clone(),
                }),
                Box::new({
                    let (alpha, second) = (left.clone(), float_right.clone());
                    move |volume| {
                        let alpha_buffer = volume_of(&alpha, volume);
                        let second_buffer = volume_of(&second, volume);
                        alpha_buffer
                            .into_iter()
                            .zip(second_buffer)
                            .map(|(a, s)| reference_lerp_choice(a, 0.5, s))
                            .collect()
                    }
                }),
            ),
            (
                "lerp-const-second",
                Arc::new(Sampler::LerpConstSecond {
                    alpha: left.clone(),
                    first: right.clone(),
                    second: -0.75,
                }),
                Box::new({
                    let (alpha, first) = (left.clone(), right.clone());
                    move |volume| {
                        let alpha_buffer = volume_of(&alpha, volume);
                        let first_buffer = volume_of(&first, volume);
                        alpha_buffer
                            .into_iter()
                            .zip(first_buffer)
                            .map(|(a, f)| reference_lerp_choice(a, f, -0.75))
                            .collect()
                    }
                }),
            ),
            (
                "lerp",
                Arc::new(Sampler::Lerp {
                    alpha: left.clone(),
                    first: right.clone(),
                    second: float_right.clone(),
                }),
                Box::new({
                    let (alpha, first, second) = (left.clone(), right.clone(), float_right.clone());
                    move |volume| {
                        let alpha_buffer = volume_of(&alpha, volume);
                        let first_buffer = volume_of(&first, volume);
                        let second_buffer = volume_of(&second, volume);
                        alpha_buffer
                            .into_iter()
                            .zip(first_buffer)
                            .zip(second_buffer)
                            .map(|((a, f), s)| reference_lerp_choice(a, f, s))
                            .collect()
                    }
                }),
            ),
            (
                "threshold",
                Arc::new(Sampler::SingleThreshold {
                    input: left.clone(),
                    threshold: 0.1,
                    below: right.clone(),
                    above: float_right.clone(),
                }),
                Box::new({
                    let (input, below, above) = (left.clone(), right.clone(), float_right.clone());
                    move |volume| {
                        let mut out = volume_of(&input, volume);
                        let below_buffer = volume_of(&below, volume);
                        let above_buffer = volume_of(&above, volume);
                        for i in 0..out.len() {
                            out[i] = if out[i] < 0.1 {
                                below_buffer[i]
                            } else {
                                above_buffer[i]
                            };
                        }
                        out
                    }
                }),
            ),
        ];
        let volumes = [
            DensityVolume::new([7, 11, 5], [-9, -20, 13]),
            DensityVolume::with_steps([4, 6, 3], [-16, -64, 8], [4, 8, 4]),
            DensityVolume::new([1, 9, 1], [3, -100, -7]),
        ];
        for (name, sampler, expected) in &cases {
            for (index, volume) in volumes.iter().enumerate() {
                let got = volume_of(sampler, volume);
                assert_bits(&got, &expected(volume), &format!("{name} volume {index}"));
            }
        }
        // Slices broadcast one inner volume; the reference builds that inner volume and
        // scatters it with the original index arithmetic.
        let slice_cases: Vec<(&str, Ref, Expected)> = vec![
            (
                "slice-x",
                Arc::new(Sampler::SliceX(left.clone(), 5)),
                Box::new({
                    let input = left.clone();
                    move |volume: &DensityVolume| {
                        let inner = DensityVolume::with_steps(
                            [1, volume.size_y, volume.size_z],
                            [5, volume.min_y, volume.min_z],
                            [volume.step_x, volume.step_y, volume.step_z],
                        );
                        let buffer = volume_of(&input, &inner);
                        let mut out = vec![0.0; volume.size()];
                        let mut index = 0;
                        for z in 0..volume.size_z {
                            for _ in 0..volume.size_x {
                                for y in 0..volume.size_y {
                                    out[index] = buffer[inner.index(0, y, z)];
                                    index += 1;
                                }
                            }
                        }
                        out
                    }
                }),
            ),
            (
                "slice-y",
                Arc::new(Sampler::SliceY(left.clone(), -33)),
                Box::new({
                    let input = left.clone();
                    move |volume: &DensityVolume| {
                        let inner = DensityVolume::with_steps(
                            [volume.size_x, 1, volume.size_z],
                            [volume.min_x, -33, volume.min_z],
                            [volume.step_x, volume.step_y, volume.step_z],
                        );
                        let buffer = volume_of(&input, &inner);
                        let mut out = vec![0.0; volume.size()];
                        for z in 0..volume.size_z {
                            for x in 0..volume.size_x {
                                let value = buffer[inner.index(x, 0, z)];
                                let start = volume.index(x, 0, z);
                                #[allow(clippy::cast_sign_loss, reason = "sizes are positive")]
                                let slice = &mut out[start..start + volume.size_y as usize];
                                slice.fill(value);
                            }
                        }
                        out
                    }
                }),
            ),
            (
                "slice-z",
                Arc::new(Sampler::SliceZ(left.clone(), 19)),
                Box::new({
                    let input = left.clone();
                    move |volume: &DensityVolume| {
                        let inner = DensityVolume::with_steps(
                            [volume.size_x, volume.size_y, 1],
                            [volume.min_x, volume.min_y, 19],
                            [volume.step_x, volume.step_y, volume.step_z],
                        );
                        let buffer = volume_of(&input, &inner);
                        let mut out = vec![0.0; volume.size()];
                        let mut index = 0;
                        for _ in 0..volume.size_z {
                            for x in 0..volume.size_x {
                                for y in 0..volume.size_y {
                                    out[index] = buffer[inner.index(x, y, 0)];
                                    index += 1;
                                }
                            }
                        }
                        out
                    }
                }),
            ),
            (
                "slice-xz",
                Arc::new(Sampler::SliceXz(left.clone(), 5, 19)),
                Box::new({
                    let input = left.clone();
                    move |volume: &DensityVolume| {
                        let inner = DensityVolume::with_steps(
                            [1, volume.size_y, 1],
                            [5, volume.min_y, 19],
                            [volume.step_x, volume.step_y, volume.step_z],
                        );
                        let buffer = volume_of(&input, &inner);
                        let mut out = vec![0.0; volume.size()];
                        for z in 0..volume.size_z {
                            for x in 0..volume.size_x {
                                for y in 0..volume.size_y {
                                    out[volume.index(x, y, z)] = buffer[inner.index(0, y, 0)];
                                }
                            }
                        }
                        out
                    }
                }),
            ),
        ];
        for (name, sampler, expected) in &slice_cases {
            for (index, volume) in volumes.iter().enumerate() {
                let got = volume_of(sampler, volume);
                assert_bits(&got, &expected(volume), &format!("{name} volume {index}"));
            }
        }
        // The shifted noise evaluates its two shift volumes, then samples per position.
        let parity = NormalNoise::create_parity(-2, &[1.0, 1.0, 1.0]);
        let mut random = Random::xoroshiro(777);
        let shifted_stack = Arc::new(parity.create(&mut random));
        let shifted = Sampler::ShiftedXz {
            shift_x: gradient_x(),
            shift_z: gradient_y(),
            noise: shifted_stack.clone(),
            xz_scale: 0.013,
            y_scale: 0.007,
        };
        for (index, volume) in volumes.iter().enumerate() {
            let shift_x = volume_of(&gradient_x(), volume);
            let shift_z = volume_of(&gradient_y(), volume);
            let mut expected = vec![0.0; volume.size()];
            let mut at = 0;
            for z in 0..volume.size_z {
                let base_z = f64::from(volume.block_z(z)) * 0.013;
                for x in 0..volume.size_x {
                    let base_x = f64::from(volume.block_x(x)) * 0.013;
                    for y in 0..volume.size_y {
                        expected[at] = shifted_stack.get(
                            base_x + f64::from(shift_x[at]),
                            f64::from(volume.block_y(y)) * 0.007,
                            base_z + f64::from(shift_z[at]),
                        );
                        at += 1;
                    }
                }
            }
            assert_bits(
                &volume_of(&shifted, volume),
                &expected,
                &format!("shifted volume {index}"),
            );
        }
    }
}
