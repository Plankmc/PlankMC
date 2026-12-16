//! Noise primitives (M12, layer 2): the gradient-noise base (`ImprovedNoise`'s successor),
//! perlin noise, smeared perlin noise, the noise stack, normal noise and the blended
//! base-3D-noise, plus the shared [`Noise`] sampling trait.
//!
//! Every sample is computed in the exact operation order of vanilla: coordinates are `f64` up
//! to the lattice point, then the relative offsets, gradient dot products, smoothstep and
//! trilinear interpolation are all `f32`; the noise stack accumulates in `f32`. A value differing
//! from vanilla in the last `f32` ulp is a bug.
//!
//! The two-dimensional and three-dimensional simplex noise live in `plank-game`'s
//! `environment::noise` (reused by world generation); the three-dimensional simplex is added
//! there. This module ports `GradientNoise` (the renamed `ImprovedNoise`), `PerlinNoise`,
//! `SmearedPerlinNoise`, `Noise`/`NoiseStack`, `NormalNoise` and `BlendedNoise`.

use std::sync::Arc;

use crate::density::DensityVolume;
use crate::random::{Random, RandomSource};

/// `Mth.floor(double)`: Java's saturating `(int)` narrowing, then one down for a negative
/// fraction.
#[allow(
    clippy::cast_possible_truncation,
    reason = "Java's (int) narrowing, saturating like Rust's"
)]
fn floor(value: f64) -> i32 {
    let truncated = value as i32;
    if value < f64::from(truncated) {
        truncated.wrapping_sub(1)
    } else {
        truncated
    }
}

/// `Mth.smoothstep` in `f32`.
fn smoothstep(x: f32) -> f32 {
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}

/// `Mth.lerp` in `f32`.
fn lerp(alpha: f32, a: f32, b: f32) -> f32 {
    a + alpha * (b - a)
}

/// `Mth.lerp2` in `f32`.
fn lerp2(alpha1: f32, alpha2: f32, x00: f32, x10: f32, x01: f32, x11: f32) -> f32 {
    lerp(alpha2, lerp(alpha1, x00, x10), lerp(alpha1, x01, x11))
}

/// `Mth.lerp3` in `f32`.
#[allow(clippy::too_many_arguments)]
fn lerp3(
    alpha1: f32,
    alpha2: f32,
    alpha3: f32,
    x000: f32,
    x100: f32,
    x010: f32,
    x110: f32,
    x001: f32,
    x101: f32,
    x011: f32,
    x111: f32,
) -> f32 {
    lerp(
        alpha3,
        lerp2(alpha1, alpha2, x000, x100, x010, x110),
        lerp2(alpha1, alpha2, x001, x101, x011, x111),
    )
}

/// `Mth.clamp` in `f32`.
fn clamp_float(value: f32, min: f32, max: f32) -> f32 {
    if value < min { min } else { value.min(max) }
}

/// The gradient vectors (`GradientNoise.GRADIENT`): a permutation value's gradient is
/// `GRADIENT[index & 15]`. The last four repeat the first four in a different order.
const GRADIENT: [[i32; 3]; 16] = [
    [1, 1, 0],
    [-1, 1, 0],
    [1, -1, 0],
    [-1, -1, 0],
    [1, 0, 1],
    [-1, 0, 1],
    [1, 0, -1],
    [-1, 0, -1],
    [0, 1, 1],
    [0, -1, 1],
    [0, 1, -1],
    [0, -1, -1],
    [1, 1, 0],
    [0, -1, 1],
    [-1, 1, 0],
    [0, -1, -1],
];

/// [`GRADIENT`] as floats: its components are -1, 0 or 1, so the conversion is exact. A unit
/// test keeps the two tables in step.
const GRADIENT_F32: [[f32; 3]; 16] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
    [1.0, 1.0, 0.0],
    [0.0, -1.0, 1.0],
    [-1.0, 1.0, 0.0],
    [0.0, -1.0, -1.0],
];

/// `GradientNoise.ROUND_OFF`: 2^25, the wrap period.
const ROUND_OFF: f64 = 33_554_432.0;
/// `GradientNoise.HALF_ROUND_OFF`: `Math.nextDown(2^24)`, the half period below which a
/// coordinate is used unchanged.
const HALF_ROUND_OFF: f64 = f64::from_bits(0x416F_FFFF_FFFF_FFFF);

/// `GradientNoise.wrap`: folds a coordinate into the `[-HALF_ROUND_OFF, HALF_ROUND_OFF)`
/// interval (the farlands wrap, enabled in production).
fn wrap(x: f64) -> f64 {
    if (-HALF_ROUND_OFF..HALF_ROUND_OFF).contains(&x) {
        x
    } else {
        x - (x / ROUND_OFF + 0.5).floor() * ROUND_OFF
    }
}

/// `GradientNoise` (the base class `ImprovedNoise` became): the permutation table, the three
/// coordinate offsets and the lattice sampling shared by the perlin noises.
#[derive(Debug, Clone)]
struct GradientNoise {
    perms: [u8; 256],
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
}

impl GradientNoise {
    /// Three offset draws (scaled by `noise_offset_scale`), then the permutation table shuffled
    /// with `nextInt(256 - i)`.
    fn new(random: &mut Random, noise_offset_scale: f64) -> Self {
        let offset_x = random.next_double() * noise_offset_scale;
        let offset_y = random.next_double() * noise_offset_scale;
        let offset_z = random.next_double() * noise_offset_scale;
        let mut perms = [0u8; 256];
        for (perm, value) in perms.iter_mut().zip(0..=u8::MAX) {
            *perm = value;
        }
        for (index, bound) in (0..256).zip((1..=256).rev()) {
            let offset = usize::try_from(random.next_int_bounded(bound)).unwrap_or(0);
            perms.swap(index, offset + index);
        }
        Self {
            perms,
            offset_x,
            offset_y,
            offset_z,
        }
    }

    /// `permute(x)`: the table entry at `x & 0xFF`, as a 0..=255 value.
    fn permute(&self, x: i32) -> i32 {
        let index = (x & 0xFF).cast_unsigned() as usize;
        i32::from(self.perms[index])
    }

    /// `permuteToGrad(x)`: the gradient vector of a permutation value, as floats (the
    /// components are -1, 0 or 1, so the conversion is exact).
    #[allow(clippy::cast_precision_loss)]
    fn permute_to_grad(&self, x: i32) -> [f32; 3] {
        let [gx, gy, gz] = GRADIENT[(self.permute(x) & 15).cast_unsigned() as usize];
        [gx as f32, gy as f32, gz as f32]
    }

    /// `gradDot(hash, x, y, z)`: the gradient at `hash & 15` dotted with the relative offset.
    fn grad_dot(hash: i32, x: f32, y: f32, z: f32) -> f32 {
        let [gx, gy, gz] = GRADIENT[(hash & 15).cast_unsigned() as usize];
        // The gradients are -1, 0 or 1, so the float conversion is exact.
        #[allow(clippy::cast_precision_loss)]
        let (gx, gy, gz) = (gx as f32, gy as f32, gz as f32);
        gx * x + gy * y + gz * z
    }

    /// `PerlinNoise.sampleAndLerp`: the eight lattice gradients lerped in `f32`.
    #[allow(clippy::too_many_arguments)]
    fn sample_and_lerp(
        &self,
        x: i32,
        y: i32,
        z: i32,
        rx: f32,
        ry: f32,
        rz: f32,
        original_ry: f32,
    ) -> f32 {
        let x0 = self.permute(x);
        let x1 = self.permute(x + 1);
        let xy00 = self.permute(x0 + y);
        let xy01 = self.permute(x0 + y + 1);
        let xy10 = self.permute(x1 + y);
        let xy11 = self.permute(x1 + y + 1);
        let d000 = Self::grad_dot(self.permute(xy00 + z), rx, ry, rz);
        let d100 = Self::grad_dot(self.permute(xy10 + z), rx - 1.0, ry, rz);
        let d010 = Self::grad_dot(self.permute(xy01 + z), rx, ry - 1.0, rz);
        let d110 = Self::grad_dot(self.permute(xy11 + z), rx - 1.0, ry - 1.0, rz);
        let d001 = Self::grad_dot(self.permute(xy00 + z + 1), rx, ry, rz - 1.0);
        let d101 = Self::grad_dot(self.permute(xy10 + z + 1), rx - 1.0, ry, rz - 1.0);
        let d011 = Self::grad_dot(self.permute(xy01 + z + 1), rx, ry - 1.0, rz - 1.0);
        let d111 = Self::grad_dot(self.permute(xy11 + z + 1), rx - 1.0, ry - 1.0, rz - 1.0);
        let x_alpha = smoothstep(rx);
        let y_alpha = smoothstep(original_ry);
        let z_alpha = smoothstep(rz);
        lerp3(
            x_alpha, y_alpha, z_alpha, d000, d100, d010, d110, d001, d101, d011, d111,
        )
    }
}

/// A noise sampled at a 3D point (`Noise.get`).
pub trait Noise: std::fmt::Debug + Send + Sync {
    /// `get(x, y, z)`.
    fn get(&self, x: f64, y: f64, z: f64) -> f32;

    /// `addToVolume`: adds `amplitude` times the noise at every position of `volume` (the
    /// block coordinates times `xz_scale` and `y_scale`) to `buffer`, in the volume's order.
    /// The default samples each position with [`Noise::get`].
    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        let mut index = 0;
        for index_z in 0..volume.size_z() {
            let z = f64::from(volume.block_z(index_z)) * xz_scale;
            for index_x in 0..volume.size_x() {
                let x = f64::from(volume.block_x(index_x)) * xz_scale;
                for index_y in 0..volume.size_y() {
                    let y = f64::from(volume.block_y(index_y)) * y_scale;
                    buffer[index] += amplitude * self.get(x, y, z);
                    index += 1;
                }
            }
        }
    }
}

/// The eight lattice gradients of one perlin cell, split into the part that does not depend
/// on the relative Y (the X/Z dot product) and the gradient's Y component, as the volume
/// sampler keeps them while the lattice Y stays the same.
#[derive(Debug, Clone, Copy, Default)]
struct CellGradients {
    xz: [f32; 8],
    y: [f32; 8],
}

impl GradientNoise {
    /// The gradients of the cell at `(floor_y, floor_z)` (with `x0`/`x1` the permuted X
    /// lattice values) for the relative X and Z offsets, in vanilla's corner order 000, 100,
    /// 010, 110, 001, 101, 011, 111.
    fn cell_gradients(
        &self,
        x0: i32,
        x1: i32,
        floor_y: i32,
        floor_z: i32,
        rx: f32,
        rz: f32,
    ) -> CellGradients {
        let xy00 = self.permute(x0 + floor_y);
        let xy01 = self.permute(x0 + floor_y + 1);
        let xy10 = self.permute(x1 + floor_y);
        let xy11 = self.permute(x1 + floor_y + 1);
        self.cell_gradients_from_xy([xy00, xy10, xy01, xy11], floor_z, rx, rz)
    }

    /// [`GradientNoise::cell_gradients`] from the four X/Y lattice permutations `[xy00,
    /// xy10, xy01, xy11]`, which the dominant-shape loop computes once per run of equal
    /// lattice Y and shares across the Z columns.
    fn cell_gradients_from_xy(
        &self,
        [xy00, xy10, xy01, xy11]: [i32; 4],
        floor_z: i32,
        rx: f32,
        rz: f32,
    ) -> CellGradients {
        let corners = [
            (xy00 + floor_z, rx, rz),
            (xy10 + floor_z, rx - 1.0, rz),
            (xy01 + floor_z, rx, rz),
            (xy11 + floor_z, rx - 1.0, rz),
            (xy00 + floor_z + 1, rx, rz - 1.0),
            (xy10 + floor_z + 1, rx - 1.0, rz - 1.0),
            (xy01 + floor_z + 1, rx, rz - 1.0),
            (xy11 + floor_z + 1, rx - 1.0, rz - 1.0),
        ];
        let mut gradients = CellGradients::default();
        for (corner, (hash, dx, dz)) in corners.into_iter().enumerate() {
            let [gx, gy, gz] = self.permute_to_grad(hash);
            // `Gradient.dotXz`: the X and Z terms only.
            gradients.xz[corner] = gx * dx + gz * dz;
            gradients.y[corner] = gy;
        }
        gradients
    }

    /// `PerlinNoise.addToVolume` / `SmearedPerlinNoise.addToVolume`: the volume sampler. The
    /// Y term of each corner's dot product is added after the X/Z part, unlike the point
    /// sampler's three-term dot product. `fudge` maps the unwrapped scaled Y and the relative
    /// Y to the lattice relative Y (the smeared perlin's fudge; plain perlin noise narrows the
    /// relative Y).
    #[allow(clippy::too_many_arguments)]
    fn add_to_volume_with(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge: impl Fn(f64, f64) -> f32,
    ) {
        // The per-Y lattice inputs do not depend on X or Z, so compute them once per volume
        // invocation instead of once per sample. The values are the same operations in the
        // same order; only where they are computed changes.
        let ys: Vec<(i32, f32, f32)> = (0..volume.size_y())
            .map(|index_y| {
                let original_y = f64::from(volume.block_y(index_y)) * y_scale;
                let y = wrap(original_y) + self.offset_y;
                let floor_y = floor(y);
                let relative_y = y - f64::from(floor_y);
                #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
                let alpha_y = smoothstep(relative_y as f32);
                (floor_y, alpha_y, fudge(original_y, relative_y))
            })
            .collect();
        let mut gradients = CellGradients::default();
        let mut index = 0;
        for index_z in 0..volume.size_z() {
            let z = wrap(f64::from(volume.block_z(index_z)) * xz_scale) + self.offset_z;
            let floor_z = floor(z);
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let rz = (z - f64::from(floor_z)) as f32;
            let alpha_z = smoothstep(rz);
            for index_x in 0..volume.size_x() {
                let x = wrap(f64::from(volume.block_x(index_x)) * xz_scale) + self.offset_x;
                let floor_x = floor(x);
                #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
                let rx = (x - f64::from(floor_x)) as f32;
                let x0 = self.permute(floor_x);
                let x1 = self.permute(floor_x + 1);
                let alpha_x = smoothstep(rx);
                let mut last_floor_y = i32::MIN;
                for index_y in 0..volume.size_y() {
                    #[allow(clippy::cast_sign_loss, reason = "sizes are positive")]
                    let (floor_y, alpha_y, ry) = ys[index_y as usize];
                    if last_floor_y != floor_y {
                        gradients = self.cell_gradients(x0, x1, floor_y, floor_z, rx, rz);
                        last_floor_y = floor_y;
                    }
                    let g = &gradients;
                    buffer[index] += amplitude
                        * lerp3(
                            alpha_x,
                            alpha_y,
                            alpha_z,
                            g.xz[0] + g.y[0] * ry,
                            g.xz[1] + g.y[1] * ry,
                            g.xz[2] + g.y[2] * (ry - 1.0),
                            g.xz[3] + g.y[3] * (ry - 1.0),
                            g.xz[4] + g.y[4] * ry,
                            g.xz[5] + g.y[5] * ry,
                            g.xz[6] + g.y[6] * (ry - 1.0),
                            g.xz[7] + g.y[7] * (ry - 1.0),
                        );
                    index += 1;
                }
            }
        }
    }
}

/// The dominant noise volume shape in real chunk generation: the interpolation-cell grid of a
/// 16x384x16 chunk at cell sizes 4/8/4, 5x49x5 samples at block steps 4/8/4. It carries 95.3 %
/// of the sampled noise points.
const DOMINANT_SIZE: [i32; 3] = [5, 49, 5];
/// Its block steps.
const DOMINANT_STEP: [i32; 3] = [4, 8, 4];

impl GradientNoise {
    /// Whether `volume` is the dominant real-generation shape, [`DOMINANT_SIZE`] at
    /// [`DOMINANT_STEP`].
    fn is_dominant(volume: &DensityVolume) -> bool {
        volume.size_x() == DOMINANT_SIZE[0]
            && volume.size_y() == DOMINANT_SIZE[1]
            && volume.size_z() == DOMINANT_SIZE[2]
            && volume.step_x() == DOMINANT_STEP[0]
            && volume.step_y() == DOMINANT_STEP[1]
            && volume.step_z() == DOMINANT_STEP[2]
    }

    /// [`GradientNoise::add_to_volume_with`] specialized for [`Self::is_dominant`]'s shape:
    /// constant extents and steps, so the columns are fixed 49-sample chunks of the buffer
    /// (no per-sample bounds check), and the per-X, per-Y and per-Z lattice inputs are
    /// computed once per volume instead of once per column. The arithmetic is the general
    /// loop's, operation for operation: the same lattice inputs, the same `last_floor_y` cell
    /// cache, the same eight corner gradients, the same `lerp3` tree and the same amplitude
    /// multiply-add into the buffer. Only where loop-invariant values are computed changes.
    ///
    /// The four X/Y lattice permutations of a run are computed once and shared across the Z
    /// columns, and the corner gradients are read from [`GRADIENT_F32`].
    ///
    /// Returns `false` without writing anything when the volume is not the dominant shape or
    /// its first lattice Y is `i32::MIN` (where the general loop's per-column cache starts);
    /// the caller then runs the general loop.
    #[allow(clippy::too_many_arguments)]
    fn add_to_volume_dominant(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge: &impl Fn(f64, f64) -> f32,
    ) -> bool {
        if !Self::is_dominant(volume) {
            return false;
        }
        // The per-Y lattice inputs, the general loop's expressions in the same order.
        let mut ys = [(0i32, 0.0f32, 0.0f32); 49];
        for (index_y, slot) in ys.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation, reason = "sizes are small")]
            let index_y = index_y as i32;
            let original_y = f64::from(volume.block_y(index_y)) * y_scale;
            let y = wrap(original_y) + self.offset_y;
            let floor_y = floor(y);
            let relative_y = y - f64::from(floor_y);
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let alpha_y = smoothstep(relative_y as f32);
            *slot = (floor_y, alpha_y, fudge(original_y, relative_y));
        }
        // The general loop starts its per-column cache at i32::MIN, so a first lattice Y of
        // i32::MIN would use the zero gradients; `wrap` keeps Y far from it, but stay exact.
        if ys[0].0 == i32::MIN {
            return false;
        }
        let Some(buffer) = buffer.get_mut(..49 * 5 * 5) else {
            return false;
        };
        // The per-X and per-Z lattice inputs, once each like the per-Y ones.
        let mut xs = [(0i32, 0i32, 0.0f32, 0.0f32); 5];
        for (index_x, slot) in xs.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation, reason = "sizes are small")]
            let block_x = volume.block_x(index_x as i32);
            let x = wrap(f64::from(block_x) * xz_scale) + self.offset_x;
            let floor_x = floor(x);
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let rx = (x - f64::from(floor_x)) as f32;
            *slot = (
                self.permute(floor_x),
                self.permute(floor_x + 1),
                rx,
                smoothstep(rx),
            );
        }
        let mut zs = [(0i32, 0.0f32, 0.0f32); 5];
        for (index_z, slot) in zs.iter_mut().enumerate() {
            #[allow(clippy::cast_possible_truncation, reason = "sizes are small")]
            let index_z = index_z as i32;
            let z = wrap(f64::from(volume.block_z(index_z)) * xz_scale) + self.offset_z;
            let floor_z = floor(z);
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let rz = (z - f64::from(floor_z)) as f32;
            *slot = (floor_z, rz, smoothstep(rz));
        }
        let mut xy_table = [[[0i32; 4]; 49]; 5];
        for (index_x, &(x0, x1, _, _)) in xs.iter().enumerate() {
            let mut run = 0;
            let mut last_floor_y = i32::MIN;
            for &(floor_y, _, _) in &ys {
                if last_floor_y != floor_y {
                    xy_table[index_x][run] = [
                        self.permute(x0 + floor_y),
                        self.permute(x1 + floor_y),
                        self.permute(x0 + floor_y + 1),
                        self.permute(x1 + floor_y + 1),
                    ];
                    run += 1;
                    last_floor_y = floor_y;
                }
            }
        }
        let mut gradients = CellGradients::default();
        let mut columns = buffer.chunks_exact_mut(49);
        for &(floor_z, rz, alpha_z) in &zs {
            for (index_x, &(x0, x1, rx, alpha_x)) in xs.iter().enumerate() {
                let Some(column) = columns.next() else {
                    return false;
                };
                let mut last_floor_y = i32::MIN;
                let mut run = 0;
                for (slot, &(floor_y, alpha_y, ry)) in column.iter_mut().zip(&ys) {
                    if last_floor_y != floor_y {
                        let [xy00, xy10, xy01, xy11] = xy_table[index_x][run];
                        let hashes = [
                            xy00 + floor_z,
                            xy10 + floor_z,
                            xy01 + floor_z,
                            xy11 + floor_z,
                            xy00 + floor_z + 1,
                            xy10 + floor_z + 1,
                            xy01 + floor_z + 1,
                            xy11 + floor_z + 1,
                        ];
                        for (corner, &hash) in hashes.iter().enumerate() {
                            let [gx, gy, gz] = GRADIENT_F32[(self.permute(hash) & 15) as usize];
                            let dx = if corner % 2 == 0 { rx } else { rx - 1.0 };
                            let dz = if corner < 4 { rz } else { rz - 1.0 };
                            gradients.xz[corner] = gx * dx + gz * dz;
                            gradients.y[corner] = gy;
                        }
                        last_floor_y = floor_y;
                        run += 1;
                    }
                    let g = &gradients;
                    let ry1 = ry - 1.0;
                    *slot += amplitude
                        * lerp3(
                            alpha_x,
                            alpha_y,
                            alpha_z,
                            g.xz[0] + g.y[0] * ry,
                            g.xz[1] + g.y[1] * ry,
                            g.xz[2] + g.y[2] * ry1,
                            g.xz[3] + g.y[3] * ry1,
                            g.xz[4] + g.y[4] * ry,
                            g.xz[5] + g.y[5] * ry,
                            g.xz[6] + g.y[6] * ry1,
                            g.xz[7] + g.y[7] * ry1,
                        );
                }
            }
        }
        true
    }
}

/// `PerlinNoise`: gradient noise with a farlands wrap on each coordinate.
#[derive(Debug, Clone)]
pub struct PerlinNoise {
    gradient: GradientNoise,
}

impl PerlinNoise {
    /// `new PerlinNoise(random)`.
    pub fn new(random: &mut Random) -> Self {
        Self {
            gradient: GradientNoise::new(random, 256.0),
        }
    }

    /// `get(x, y, z)`: the wrapped coordinate minus the lattice point, in `f32`, then the
    /// lattice sample.
    pub fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let x = wrap(x) + self.gradient.offset_x;
        let y = wrap(y) + self.gradient.offset_y;
        let z = wrap(z) + self.gradient.offset_z;
        let floor_x = floor(x);
        let floor_y = floor(y);
        let floor_z = floor(z);
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let rx = (x - f64::from(floor_x)) as f32;
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let ry = (y - f64::from(floor_y)) as f32;
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let rz = (z - f64::from(floor_z)) as f32;
        self.gradient
            .sample_and_lerp(floor_x, floor_y, floor_z, rx, ry, rz, ry)
    }
}

impl Noise for PerlinNoise {
    fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        Self::get(self, x, y, z)
    }

    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        let fudge = |_: f64, relative_y: f64| {
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let ry = relative_y as f32;
            ry
        };
        if self
            .gradient
            .add_to_volume_dominant(buffer, volume, xz_scale, y_scale, amplitude, &fudge)
        {
            return;
        }
        self.gradient
            .add_to_volume_with(buffer, volume, xz_scale, y_scale, amplitude, fudge);
    }
}

/// `SmearedPerlinNoise`: perlin noise whose relative Y is shifted onto a grid of
/// `fudge_y_scale`, smearing the vertical gradient for the blended base-3D-noise.
#[derive(Debug, Clone)]
pub struct SmearedPerlinNoise {
    gradient: GradientNoise,
    fudge_y_scale: f64,
}

impl SmearedPerlinNoise {
    /// The half-ulp the fudge limit is nudged up by (`SHIFT_UP_EPSILON`).
    const SHIFT_UP_EPSILON: f32 = 1.0e-7;

    /// `new SmearedPerlinNoise(random, fudge_y_scale)`.
    pub fn new(random: &mut Random, fudge_y_scale: f64) -> Self {
        Self {
            gradient: GradientNoise::new(random, 256.0),
            fudge_y_scale,
        }
    }

    /// `computeFudgeY(original_y, relative_y)`: the y offset of the smear grid.
    fn compute_fudge_y(&self, original_y: f64, relative_y: f64) -> f64 {
        let fudge_limit = if original_y >= 0.0 && original_y < relative_y {
            original_y
        } else {
            relative_y
        };
        f64::from(floor(
            fudge_limit / self.fudge_y_scale + f64::from(Self::SHIFT_UP_EPSILON),
        )) * self.fudge_y_scale
    }

    /// `get(x, y, z)`: like perlin noise, but the relative Y is fudged before the lattice sample
    /// (and the smoothstep still uses the un-fudged relative Y).
    pub fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let original_y = y;
        let x = wrap(x) + self.gradient.offset_x;
        let y = wrap(y) + self.gradient.offset_y;
        let z = wrap(z) + self.gradient.offset_z;
        let floor_x = floor(x);
        let floor_y = floor(y);
        let floor_z = floor(z);
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let rx = (x - f64::from(floor_x)) as f32;
        let relative_y = y - f64::from(floor_y);
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let rz = (z - f64::from(floor_z)) as f32;
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let fudged_ry = (relative_y - self.compute_fudge_y(original_y, relative_y)) as f32;
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let original_ry = relative_y as f32;
        self.gradient
            .sample_and_lerp(floor_x, floor_y, floor_z, rx, fudged_ry, rz, original_ry)
    }
}

impl Noise for SmearedPerlinNoise {
    fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        Self::get(self, x, y, z)
    }

    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        let fudge = |original_y: f64, relative_y: f64| {
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let fudged = (relative_y - self.compute_fudge_y(original_y, relative_y)) as f32;
            fudged
        };
        if self
            .gradient
            .add_to_volume_dominant(buffer, volume, xz_scale, y_scale, amplitude, &fudge)
        {
            return;
        }
        self.gradient
            .add_to_volume_with(buffer, volume, xz_scale, y_scale, amplitude, fudge);
    }
}

/// `NoiseStack`: a weighted sum of noise layers, each sampled at a frequency.
#[derive(Debug)]
pub struct NoiseStack {
    layers: Vec<NoiseLayer>,
}

#[derive(Debug)]
struct NoiseLayer {
    noise: Box<dyn Noise>,
    frequency: f64,
    amplitude: f32,
}

impl NoiseStack {
    /// A stack of `(noise, frequency, amplitude)` layers, in order.
    pub fn new(layers: Vec<(Box<dyn Noise>, f64, f32)>) -> Self {
        Self {
            layers: layers
                .into_iter()
                .map(|(noise, frequency, amplitude)| NoiseLayer {
                    noise,
                    frequency,
                    amplitude,
                })
                .collect(),
        }
    }
}

impl Noise for NoiseStack {
    fn get(&self, x: f64, y: f64, z: f64) -> f32 {
        let mut value = 0.0f32;
        for layer in &self.layers {
            let frequency = layer.frequency;
            value += layer.amplitude * layer.noise.get(x * frequency, y * frequency, z * frequency);
        }
        value
    }

    /// Each layer adds itself to the whole volume in turn, at the scales times its frequency
    /// and the amplitude times its own.
    fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) {
        for layer in &self.layers {
            let frequency = layer.frequency;
            layer.noise.add_to_volume(
                buffer,
                volume,
                xz_scale * frequency,
                y_scale * frequency,
                amplitude * layer.amplitude,
            );
        }
    }
}

/// `NormalNoise`: a stack of perlin octaves with a normalization factor, the shape every
/// `minecraft:worldgen/noise` entry maps onto.
#[derive(Debug, Clone)]
pub struct NormalNoise {
    octaves: Vec<OctaveInfo>,
    normalization_factor: f64,
    target_amplitude: f64,
    base_amplitude: f64,
    base_octave: i32,
    octave_count: i32,
    amplitude_modifiers: Vec<f64>,
}

#[derive(Debug, Clone)]
struct OctaveInfo {
    octave_index: i32,
    frequency: f64,
    amplitude: f64,
}

impl OctaveInfo {
    /// `seed()`: `"octave_" + octaveIndex`.
    fn seed(&self) -> String {
        format!("octave_{}", self.octave_index)
    }
}

/// `NormalNoise.PERSISTENCE`.
const PERSISTENCE: f64 = 0.5;
/// `NormalNoise.INPUT_FACTOR`.
const INPUT_FACTOR: f64 = 1.018_126_888_217_522_7;
/// `PerlinNoise.STANDARD_DEVIATION`.
const PERLIN_STANDARD_DEVIATION: f64 = 0.270_224_783_124_521_1;
/// `NormalNoise.TARGET_DEVIATION` (`0.3333333333333333`, the closest double to 1/3).
const TARGET_DEVIATION: f64 = 1.0 / 3.0;

impl NormalNoise {
    /// Builds the octaves and their normalization factor from the noise parameters, the shape
    /// of the `minecraft:worldgen/noise` data (`base_amplitude`, `base_octave`, `octave_count`,
    /// `normalize`, `amplitude_modifiers`).
    pub fn new(
        base_amplitude: f64,
        base_octave: i32,
        octave_count: i32,
        normalize: bool,
        amplitude_modifiers: &[f64],
    ) -> Self {
        let octaves = build_octaves(
            base_octave,
            base_amplitude,
            octave_count,
            normalize,
            amplitude_modifiers,
        );
        let target_amplitude: f64 = octaves.iter().map(|o| o.amplitude.abs()).sum();
        let normalization_factor = compute_normalization_factor(target_amplitude, &octaves);
        Self {
            octaves,
            normalization_factor,
            target_amplitude,
            base_amplitude,
            base_octave,
            octave_count,
            amplitude_modifiers: amplitude_modifiers.to_vec(),
        }
    }

    /// The bound of the symmetric value range vanilla gives this noise (`range()`): three
    /// target deviations either side.
    #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
    pub fn range_bound(&self) -> f32 {
        (self.target_amplitude * TARGET_DEVIATION * 6.0) as f32
    }

    /// `createParity(first_octave, amplitudes...)`: a noise from an octave list with input
    /// amplitudes, the classic layout.
    pub fn create_parity(first_octave: i32, amplitudes: &[f64]) -> Self {
        let base_amplitude = compute_parity_base_amplitude(first_octave, amplitudes);
        Self::new(
            base_amplitude,
            first_octave,
            i32::try_from(amplitudes.len()).unwrap_or_default(),
            true,
            amplitudes,
        )
    }

    /// `create(random)`: the two perlin stacks (each octave sampled twice, the second at
    /// `frequency × INPUT_FACTOR`) that this noise samples.
    pub fn create(&self, random: &mut Random) -> NoiseStack {
        let first = random.fork_positional();
        let second = random.fork_positional();
        let mut layers = Vec::with_capacity(self.octaves.len() * 2);
        for octave in &self.octaves {
            let seed = octave.seed();
            let first_noise = PerlinNoise::new(&mut first.from_hash_of(&seed));
            let second_noise = PerlinNoise::new(&mut second.from_hash_of(&seed));
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let value_factor = (self.normalization_factor * octave.amplitude) as f32;
            layers.push((
                Box::new(first_noise) as Box<dyn Noise>,
                octave.frequency,
                value_factor,
            ));
            layers.push((
                Box::new(second_noise) as Box<dyn Noise>,
                octave.frequency * INPUT_FACTOR,
                value_factor,
            ));
        }
        NoiseStack::new(layers)
    }
}

impl NormalNoise {
    /// `createForLegacyNetherBiome(random)`: the pre-1.18 layout the nether's temperature and
    /// vegetation noises keep. Two legacy perlin stacks drawn in turn from one legacy random,
    /// the second sampled at `INPUT_FACTOR` times the frequency, both scaled by the
    /// normalization factor times the base amplitude.
    pub fn create_for_legacy_nether_biome(&self, random: &mut Random) -> NoiseStack {
        let amplitudes = if self.amplitude_modifiers.is_empty() {
            vec![1.0; usize::try_from(self.octave_count).unwrap_or_default()]
        } else {
            self.amplitude_modifiers.clone()
        };
        let first = legacy_nether_fbm(random, self.base_octave, &amplitudes);
        let second = legacy_nether_fbm(random, self.base_octave, &amplitudes);
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let value_factor = (self.normalization_factor * self.base_amplitude) as f32;
        let mut layers = Vec::with_capacity(first.len() + second.len());
        for (frequency_factor, stack) in [(1.0, first), (INPUT_FACTOR, second)] {
            for (noise, frequency, amplitude) in stack {
                layers.push((
                    Box::new(noise) as Box<dyn Noise>,
                    frequency * frequency_factor,
                    amplitude * value_factor,
                ));
            }
        }
        NoiseStack::new(layers)
    }
}

/// The perlin draws of one legacy nether fbm (`LegacyFbmInitializer`): the octave of
/// frequency 1 is drawn first (and dropped when it is outside the octave list), then the
/// octaves below it from the highest frequency down. An octave with a zero amplitude, or one
/// above the list, still consumes the 262 draws of a perlin noise. Returns the layers lowest
/// frequency first as `(noise, frequency, amplitude)`.
fn legacy_nether_fbm(
    random: &mut Random,
    first_octave: i32,
    amplitudes: &[f64],
) -> Vec<(PerlinNoise, f64, f32)> {
    let octaves = i32::try_from(amplitudes.len()).unwrap_or_default();
    let zero_octave_index = -first_octave;
    let amplitude = |index: i32| amplitudes[usize::try_from(index).unwrap_or_default()];
    let mut levels: Vec<Option<PerlinNoise>> = (0..octaves).map(|_| None).collect();
    let zero_octave = PerlinNoise::new(random);
    if (0..octaves).contains(&zero_octave_index) && amplitude(zero_octave_index) != 0.0 {
        levels[usize::try_from(zero_octave_index).unwrap_or_default()] = Some(zero_octave);
    }
    for index in (0..zero_octave_index).rev() {
        if index < octaves && amplitude(index) != 0.0 {
            levels[usize::try_from(index).unwrap_or_default()] = Some(PerlinNoise::new(random));
        } else {
            for _ in 0..262 {
                random.next_int();
            }
        }
    }
    let mut factor = 2.0f64.powi(-zero_octave_index);
    let mut value_factor = 2.0f64.powi(octaves - 1) / (2.0f64.powi(octaves) - 1.0);
    let mut layers = Vec::new();
    for (index, level) in levels.into_iter().enumerate() {
        if let Some(noise) = level {
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let amplitude = (value_factor * amplitudes[index]) as f32;
            layers.push((noise, factor, amplitude));
        }
        factor *= 2.0;
        value_factor /= 2.0;
    }
    layers
}

/// `buildOctaves`: the octave list from the parameters, skipping zero-amplitude octaves.
fn build_octaves(
    base_octave: i32,
    base_amplitude: f64,
    octave_count: i32,
    normalize: bool,
    amplitude_modifiers: &[f64],
) -> Vec<OctaveInfo> {
    let mut frequency = 2.0f64.powi(base_octave);
    let mut amplitude = base_amplitude;
    if normalize {
        amplitude *= 0.5f64.powi(1 - octave_count) / (0.5f64.powi(-octave_count) - 1.0);
    }
    let mut octaves = Vec::with_capacity(usize::try_from(octave_count).unwrap_or_default());
    for i in 0..octave_count {
        let modifier = get_amplitude_modifier(amplitude_modifiers, i);
        if modifier != 0.0 {
            octaves.push(OctaveInfo {
                octave_index: base_octave + i,
                frequency,
                amplitude: amplitude * modifier,
            });
        }
        frequency *= 2.0;
        amplitude *= PERSISTENCE;
    }
    octaves
}

/// `getAmplitudeModifier`: 1.0 for an empty modifier list.
fn get_amplitude_modifier(modifiers: &[f64], index: i32) -> f64 {
    modifiers
        .get(usize::try_from(index).unwrap_or(0))
        .copied()
        .unwrap_or(1.0)
}

/// `computeNormalizationFactor`.
fn compute_normalization_factor(target_amplitude: f64, octaves: &[OctaveInfo]) -> f64 {
    let input_deviation = estimate_deviation(octaves);
    if input_deviation == 0.0 {
        return 0.0;
    }
    let input_sum_deviation = input_deviation * 2.0f64.sqrt();
    let target_deviation = target_amplitude * TARGET_DEVIATION;
    target_deviation / input_sum_deviation
}

/// `estimateDeviation`: the root of the summed squared per-octave deviations.
fn estimate_deviation(octaves: &[OctaveInfo]) -> f64 {
    let mut variance = 0.0;
    for octave in octaves {
        let layer_deviation = PERLIN_STANDARD_DEVIATION * octave.amplitude.abs();
        variance += layer_deviation * layer_deviation;
    }
    variance.sqrt()
}

/// `computeParityBaseAmplitude`.
fn compute_parity_base_amplitude(base_octave: i32, amplitudes: &[f64]) -> f64 {
    let octaves = build_octaves(
        base_octave,
        1.0,
        i32::try_from(amplitudes.len()).unwrap_or_default(),
        true,
        amplitudes,
    );
    let target_amplitude: f64 = octaves.iter().map(|o| o.amplitude.abs()).sum();
    let new_factor = compute_normalization_factor(target_amplitude, &octaves);
    if new_factor == 0.0 {
        return 1.0;
    }
    let old_factor = compute_parity_normalization_factor(
        1.0,
        i32::try_from(amplitudes.len()).unwrap_or_default(),
        amplitudes,
    );
    old_factor / new_factor
}

/// `computeParityNormalizationFactor`.
fn compute_parity_normalization_factor(
    base_amplitude: f64,
    octave_count: i32,
    amplitude_modifiers: &[f64],
) -> f64 {
    let mut min_octave = i32::MAX;
    let mut max_octave = i32::MIN;
    for i in 0..octave_count {
        let modifier = get_amplitude_modifier(amplitude_modifiers, i);
        if modifier != 0.0 {
            min_octave = min_octave.min(i);
            max_octave = max_octave.max(i);
        }
    }
    base_amplitude * 0.5 * TARGET_DEVIATION / parity_expected_deviation(max_octave - min_octave)
}

/// `parityExpectedDeviation`.
fn parity_expected_deviation(octave_span: i32) -> f64 {
    0.1 * (1.0 + 1.0 / f64::from(octave_span + 1))
}

/// `BlendedNoise`: the base 3D noise of a dimension (the `old_blended_noise` density function).
#[derive(Debug, Clone, Copy)]
pub struct BlendedNoise {
    xz_scale: f64,
    y_scale: f64,
    xz_factor: f64,
    y_factor: f64,
    smear_scale_multiplier: f64,
}

/// `BlendedNoise.BASE_SCALE`.
const BASE_SCALE: f64 = 684.412;
/// `BlendedNoise.LIMIT_FACTOR` (`0.99998474F` widened to a double).
const LIMIT_FACTOR: f64 = 0.999_984_74_f32 as f64;
/// `BlendedNoise.MAIN_FACTOR`.
const MAIN_FACTOR: f64 = 12.75;
/// `BlendedNoise.LIMIT_FIRST_OCTAVE`.
const LIMIT_FIRST_OCTAVE: i32 = -15;
/// `BlendedNoise.MAIN_FIRST_OCTAVE`.
const MAIN_FIRST_OCTAVE: i32 = -7;

impl BlendedNoise {
    /// `new BlendedNoise(xz_scale, y_scale, xz_factor, y_factor, smear_scale_multiplier)`.
    pub fn new(
        xz_scale: f64,
        y_scale: f64,
        xz_factor: f64,
        y_factor: f64,
        smear_scale_multiplier: f64,
    ) -> Self {
        Self {
            xz_scale,
            y_scale,
            xz_factor,
            y_factor,
            smear_scale_multiplier,
        }
    }

    /// `xzMultiplier()`.
    fn xz_multiplier(&self) -> f64 {
        BASE_SCALE * self.xz_scale
    }

    /// `yMultiplier()`.
    fn y_multiplier(&self) -> f64 {
        BASE_SCALE * self.y_scale
    }

    /// `createFbmSet(random)`: the three smeared perlin stacks (min limit, max limit, main).
    pub fn create_fbm_set(&self, random: &mut Random) -> FbmSet {
        let limit_smear_scale_y = self.y_multiplier() * self.smear_scale_multiplier;
        let main_smear_scale_y = limit_smear_scale_y / self.y_factor;
        FbmSet {
            min_limit: Arc::new(create_fbm(
                random,
                LIMIT_FIRST_OCTAVE,
                limit_smear_scale_y,
                LIMIT_FACTOR,
            )),
            max_limit: Arc::new(create_fbm(
                random,
                LIMIT_FIRST_OCTAVE,
                limit_smear_scale_y,
                LIMIT_FACTOR,
            )),
            main: Arc::new(create_fbm(
                random,
                MAIN_FIRST_OCTAVE,
                main_smear_scale_y,
                MAIN_FACTOR,
            )),
        }
    }

    /// `compileSampler(random)`: the fbm set and the multipliers, ready to sample a block.
    pub fn compile(&self, random: &mut Random) -> BlendedSampler {
        let fbms = self.create_fbm_set(random);
        BlendedSampler {
            fbms,
            xz_multiplier: self.xz_multiplier(),
            y_multiplier: self.y_multiplier(),
            xz_factor: self.xz_factor,
            y_factor: self.y_factor,
            range_bound: fbm_range_bound(
                LIMIT_FIRST_OCTAVE,
                self.y_multiplier() * self.smear_scale_multiplier,
                LIMIT_FACTOR,
            ),
        }
    }
}

/// `computeFbmRange`: the symmetric bound of a smeared perlin stack's range, accumulated in
/// `f32` like vanilla's interval sums (each layer `|fudge| + 2` times its value factor).
#[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
fn fbm_range_bound(first_octave: i32, smear_scale_y: f64, value_factor: f64) -> f32 {
    let octaves = -first_octave + 1;
    let mut factor = 1.0f64;
    let mut value_factor = value_factor / (2.0f64.powi(octaves) - 1.0);
    let mut bound = 0.0f32;
    for _ in 0..octaves {
        let layer = (smear_scale_y * factor).abs() + 2.0;
        bound += (layer as f32) * (value_factor as f32);
        factor /= 2.0;
        value_factor *= 2.0;
    }
    bound
}

/// `BlendedNoise.FbmSet`: the three smeared perlin stacks.
#[derive(Debug)]
pub struct FbmSet {
    min_limit: Arc<NoiseStack>,
    max_limit: Arc<NoiseStack>,
    main: Arc<NoiseStack>,
}

/// `createFbm`: a stack of smeared perlin octaves from the highest frequency down.
fn create_fbm(
    random: &mut Random,
    first_octave: i32,
    smear_scale_y: f64,
    value_factor: f64,
) -> NoiseStack {
    let octaves = -first_octave + 1;
    let mut factor = 1.0f64;
    let mut value_factor = value_factor / (2.0f64.powi(octaves) - 1.0);
    let mut layers = Vec::with_capacity(usize::try_from(octaves).unwrap_or_default());
    for _ in (0..octaves).rev() {
        let noise = SmearedPerlinNoise::new(random, smear_scale_y * factor);
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        let amplitude = value_factor as f32;
        layers.push((Box::new(noise) as Box<dyn Noise>, factor, amplitude));
        factor /= 2.0;
        value_factor *= 2.0;
    }
    NoiseStack::new(layers)
}

/// The sampler of a compiled [`BlendedNoise`]: the main noise shifted by 0.5 and clamped to
/// `[0, 1]` chooses the blend between the two limit stacks.
#[derive(Debug)]
pub struct BlendedSampler {
    fbms: FbmSet,
    xz_multiplier: f64,
    y_multiplier: f64,
    xz_factor: f64,
    y_factor: f64,
    range_bound: f32,
}

impl BlendedSampler {
    /// The minimum-limit, maximum-limit and main stacks.
    pub(crate) const fn stacks(&self) -> (&Arc<NoiseStack>, &Arc<NoiseStack>, &Arc<NoiseStack>) {
        (&self.fbms.min_limit, &self.fbms.max_limit, &self.fbms.main)
    }

    /// `(xz_multiplier, y_multiplier, xz_factor, y_factor)`.
    pub(crate) const fn scales(&self) -> (f64, f64, f64, f64) {
        (
            self.xz_multiplier,
            self.y_multiplier,
            self.xz_factor,
            self.y_factor,
        )
    }

    /// The symmetric bound of vanilla's range for this noise (`range()`).
    pub(crate) const fn range_bound(&self) -> f32 {
        self.range_bound
    }

    /// `sampleValue(context, x, y, z)` of the compiled `BlendedNoise`.
    #[allow(
        clippy::float_cmp,
        reason = "vanilla compares the clamped blend exactly"
    )]
    pub fn sample(&self, x: i32, y: i32, z: i32) -> f32 {
        let x = f64::from(x);
        let y = f64::from(y);
        let z = f64::from(z);
        let main = self.fbms.main.get(
            x * (self.xz_multiplier / self.xz_factor),
            y * (self.y_multiplier / self.y_factor),
            z * (self.xz_multiplier / self.xz_factor),
        );
        let choice = clamp_float(main + 0.5, 0.0, 1.0);
        if choice == 0.0 {
            self.fbms.min_limit.get(
                x * self.xz_multiplier,
                y * self.y_multiplier,
                z * self.xz_multiplier,
            )
        } else if choice == 1.0 {
            self.fbms.max_limit.get(
                x * self.xz_multiplier,
                y * self.y_multiplier,
                z * self.xz_multiplier,
            )
        } else {
            let min_limit = self.fbms.min_limit.get(
                x * self.xz_multiplier,
                y * self.y_multiplier,
                z * self.xz_multiplier,
            );
            let max_limit = self.fbms.max_limit.get(
                x * self.xz_multiplier,
                y * self.y_multiplier,
                z * self.xz_multiplier,
            );
            lerp(choice, min_limit, max_limit)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floor_is_java_floor() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(floor(-0.5), -1);
        assert_eq!(floor(-1.0), -1);
        assert_eq!(floor(2.999), 2);
        assert_eq!(floor(0.0), 0);
    }

    #[test]
    fn wrap_is_identity_below_the_half_period() {
        plank_mojang::testing::install_templates().expect("official server jar");
        assert_eq!(wrap(0.0), 0.0);
        assert_eq!(wrap(1_000_000.0), 1_000_000.0);
        assert_eq!(wrap(-1_000_000.0), -1_000_000.0);
    }

    #[test]
    fn wrap_folds_above_the_half_period() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // 2^25 above the half period folds back by one period.
        assert_eq!(wrap(30_000_000.0), 30_000_000.0 - ROUND_OFF);
    }

    #[test]
    fn perlin_is_deterministic() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::xoroshiro(1_234_567);
        let noise = PerlinNoise::new(&mut random);
        let a = noise.get(0.0, 0.0, 0.0);
        let b = noise.get(0.0, 0.0, 0.0);
        assert_eq!(a.to_bits(), b.to_bits());
        assert!((-2.0..=2.0).contains(&a));
    }

    #[test]
    fn normal_and_blended_build_without_panicking() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let parity = NormalNoise::create_parity(-7, &[1.0, 1.0, 1.0]);
        let mut random = Random::xoroshiro(1_234_567);
        let noise = parity.create(&mut random);
        let _ = noise.get(0.0, 0.0, 0.0);

        let blended = BlendedNoise::new(0.25, 0.125, 80.0, 160.0, 8.0);
        let mut random = Random::xoroshiro(1_234_567);
        let sampler = blended.compile(&mut random);
        let _ = sampler.sample(0, 0, 0);
    }

    #[test]
    fn gradient_f32_matches_gradient() {
        for (index, (ints, floats)) in GRADIENT.iter().zip(&GRADIENT_F32).enumerate() {
            for axis in 0..3 {
                #[allow(clippy::cast_precision_loss, reason = "the components are -1, 0 or 1")]
                let expected = ints[axis] as f32;
                assert_eq!(expected, floats[axis], "gradient {index} axis {axis}");
            }
        }
    }

    /// Block coordinates around the wrap boundaries, negatives and the farlands.
    const ADVERSARIAL_BLOCKS: [i32; 18] = [
        -67_108_864,
        -33_554_432,
        -33_554_431,
        -30_000_000,
        -16_777_217,
        -16_777_216,
        -1,
        0,
        1,
        16_777_215,
        16_777_216,
        16_777_217,
        30_000_000,
        33_554_431,
        33_554_432,
        67_108_864,
        -1_000_000,
        1_000_000,
    ];

    /// A scale from the settings' magnitudes, exact powers of two, zero, negatives and
    /// extremes.
    fn random_scale(random: &mut Random) -> f64 {
        const SCALES: [f64; 12] = [
            0.0, -0.0, 0.125, 0.25, 0.5, 1.0, -1.0, 3.5, -0.75, 1e-30, 1e30, 1e-8,
        ];
        if random.next_int_bounded(2) == 0 {
            SCALES[random.next_int_bounded(12) as usize]
        } else {
            random.next_double() * 2.0f64.powi(random.next_int_bounded(40) - 20)
        }
    }

    /// An amplitude: zero, signs, subnormals and large magnitudes.
    fn random_amplitude(random: &mut Random) -> f32 {
        const AMPLITUDES: [f32; 8] = [0.0, -0.0, 1.0, -1.0, f32::MIN_POSITIVE, 1e30, -1e30, 0.25];
        if random.next_int_bounded(2) == 0 {
            AMPLITUDES[random.next_int_bounded(8) as usize]
        } else {
            random.next_float() * 2.0f32.powi(random.next_int_bounded(40) - 20)
        }
    }

    /// A finite `f32` for the buffer's starting values.
    fn finite_f32(random: &mut Random) -> f32 {
        const SPECIAL: [f32; 8] = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            1e30,
            -1e30,
        ];
        if random.next_int_bounded(4) == 0 {
            SPECIAL[random.next_int_bounded(8) as usize]
        } else {
            (random.next_float() - 0.5) * 2.0f32.powi(random.next_int_bounded(60) - 30)
        }
    }

    /// Compares the dominant-shape loop with the general loop on one volume, bit for bit.
    fn assert_dominant_matches_general(
        gradient: &GradientNoise,
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge: &impl Fn(f64, f64) -> f32,
        seed: &[f32],
        case: usize,
    ) {
        let mut general = seed.to_vec();
        gradient.add_to_volume_with(&mut general, volume, xz_scale, y_scale, amplitude, fudge);
        let mut dominant = seed.to_vec();
        assert!(
            gradient.add_to_volume_dominant(
                &mut dominant,
                volume,
                xz_scale,
                y_scale,
                amplitude,
                fudge,
            ),
            "case {case}: the dominant shape was not taken"
        );
        for (index, (oracle, specialized)) in general.iter().zip(&dominant).enumerate() {
            assert_eq!(
                oracle.to_bits(),
                specialized.to_bits(),
                "case {case}: sample {index} differs: {oracle:?} != {specialized:?}"
            );
        }
    }

    /// Thousands of random and adversarial dominant-shape volumes (plain and smeared) against
    /// the general loop: random permutation tables and offsets, farlands and wrap-boundary
    /// block coordinates, extreme scales and amplitudes, non-zero starting buffers.
    #[test]
    fn dominant_volume_matches_general_bit_for_bit() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut outer = Random::xoroshiro(0x5EED_1A2B_3C4D);
        for case in 0..2000 {
            let mut random = Random::xoroshiro(outer.next_long());
            let (gradient, fudge): (GradientNoise, Box<dyn Fn(f64, f64) -> f32>) =
                if random.next_boolean() {
                    (
                        PerlinNoise::new(&mut random).gradient,
                        Box::new(|_, relative_y| relative_y as f32),
                    )
                } else {
                    let smear = random.next_double().abs() * 8.0 + 0.001;
                    let noise = SmearedPerlinNoise::new(&mut random, smear);
                    let gradient = noise.gradient.clone();
                    (
                        gradient,
                        Box::new(move |original_y, relative_y| {
                            (relative_y - noise.compute_fudge_y(original_y, relative_y)) as f32
                        }),
                    )
                };
            let min = [
                ADVERSARIAL_BLOCKS[random.next_int_bounded(18) as usize],
                ADVERSARIAL_BLOCKS[random.next_int_bounded(18) as usize],
                ADVERSARIAL_BLOCKS[random.next_int_bounded(18) as usize],
            ];
            let volume = DensityVolume::with_steps([5, 49, 5], min, [4, 8, 4]);
            let xz_scale = random_scale(&mut random);
            let y_scale = random_scale(&mut random);
            let amplitude = random_amplitude(&mut random);
            let seed: Vec<f32> = (0..volume.size())
                .map(|_| finite_f32(&mut random))
                .collect();
            assert_dominant_matches_general(
                &gradient, &volume, xz_scale, y_scale, amplitude, &fudge, &seed, case,
            );
        }
    }

    /// The specialization takes exactly the 5x49x5 volume at steps 4/8/4 and leaves the
    /// buffer alone for any other shape (the general loop keeps those).
    #[test]
    fn dominant_shape_is_exact() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::xoroshiro(42);
        let gradient = PerlinNoise::new(&mut random).gradient;
        let fudge = |_: f64, relative_y: f64| relative_y as f32;
        let dominant = DensityVolume::with_steps([5, 49, 5], [-32, -64, 48], [4, 8, 4]);
        assert!(GradientNoise::is_dominant(&dominant));
        for (size, step) in [
            ([4, 49, 5], [4, 8, 4]),
            ([5, 48, 5], [4, 8, 4]),
            ([5, 49, 4], [4, 8, 4]),
            ([5, 49, 5], [4, 4, 4]),
            ([5, 49, 5], [4, 8, 8]),
            ([5, 49, 5], [8, 8, 4]),
            ([16, 384, 16], [1, 1, 1]),
        ] {
            let volume = DensityVolume::with_steps(size, [-32, -64, 48], step);
            assert!(!GradientNoise::is_dominant(&volume));
            let mut buffer = vec![1.5f32; volume.size()];
            assert!(!gradient.add_to_volume_dominant(&mut buffer, &volume, 0.5, 0.25, 1.0, &fudge));
            assert!(buffer.iter().all(|&value| value == 1.5));
        }
    }

    /// The production wrapper dispatches the dominant shape to the specialization: its
    /// output is the general loop's, bit for bit, for the real chunk cell volume.
    #[test]
    fn dominant_wrapper_matches_the_general_loop() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let mut random = Random::xoroshiro(7);
        let noise = SmearedPerlinNoise::new(&mut random, 3.0);
        let volume = DensityVolume::with_steps([5, 49, 5], [-16, -64, 32], [4, 8, 4]);
        let seed: Vec<f32> = (0..volume.size())
            .map(|_| finite_f32(&mut random))
            .collect();
        let fudge = |original_y: f64, relative_y: f64| {
            (relative_y - noise.compute_fudge_y(original_y, relative_y)) as f32
        };
        let mut oracle = seed.clone();
        noise
            .gradient
            .add_to_volume_with(&mut oracle, &volume, 0.75, 0.5, 2.0, &fudge);
        let mut dispatched = seed;
        Noise::add_to_volume(&noise, &mut dispatched, &volume, 0.75, 0.5, 2.0);
        let oracle: Vec<u32> = oracle.iter().map(|value| value.to_bits()).collect();
        let dispatched: Vec<u32> = dispatched.iter().map(|value| value.to_bits()).collect();
        assert_eq!(oracle, dispatched);
    }
}
