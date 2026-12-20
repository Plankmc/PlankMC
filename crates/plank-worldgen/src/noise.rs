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
//! there. This module implements `GradientNoise` (the renamed `ImprovedNoise`), `PerlinNoise`,
//! `SmearedPerlinNoise`, `Noise`/`NoiseStack`, `NormalNoise` and `BlendedNoise`.

use std::sync::Arc;

use crate::density::DensityVolume;
use crate::random::{PositionalRandomFactory, Random, RandomSource};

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
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        self.gradient.add_to_volume_with(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            |_, relative_y| relative_y as f32,
        );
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
        #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
        self.gradient.add_to_volume_with(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            |original_y, relative_y| {
                (relative_y - self.compute_fudge_y(original_y, relative_y)) as f32
            },
        );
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
        // Draw order matters: the plain fork is drawn before the stretched fork, and
        // both are drawn before any octave is built.
        let plain_fork = random.fork_positional();
        let stretched_fork = random.fork_positional();
        let mut layers = Vec::with_capacity(self.octaves.len() * 2);
        for octave in &self.octaves {
            layers.extend(octave_layer_pair(
                self.normalization_factor,
                &plain_fork,
                &stretched_fork,
                octave,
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

/// The two layers one octave contributes: a plain perlin built first, then its partner
/// at the stretched frequency, both from the same seed hash and sharing the single
/// narrowed value factor of the octave. The plain layer always precedes its partner.
fn octave_layer_pair(
    normalization_factor: f64,
    plain_fork: &PositionalRandomFactory,
    stretched_fork: &PositionalRandomFactory,
    octave: &OctaveInfo,
) -> [(Box<dyn Noise>, f64, f32); 2] {
    let seed = octave.seed();
    let plain_noise = PerlinNoise::new(&mut plain_fork.from_hash_of(&seed));
    let stretched_noise = PerlinNoise::new(&mut stretched_fork.from_hash_of(&seed));
    #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
    let shared_factor = (normalization_factor * octave.amplitude) as f32;
    [
        (
            Box::new(plain_noise) as Box<dyn Noise>,
            octave.frequency,
            shared_factor,
        ),
        (
            Box::new(stretched_noise) as Box<dyn Noise>,
            octave.frequency * INPUT_FACTOR,
            shared_factor,
        ),
    ]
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
    let mut progression =
        OctaveProgression::new(base_octave, base_amplitude, octave_count, normalize);
    let mut octaves = Vec::with_capacity(usize::try_from(octave_count).unwrap_or_default());
    while let Some(entry) = progression.next_counted(amplitude_modifiers) {
        octaves.push(entry);
    }
    octaves
}

/// The two progressions an octave list walks: spacing doubles each step and weight
/// persists, whether or not the step is counted.
struct OctaveProgression {
    steps_left: i32,
    step: i32,
    base_octave: i32,
    spacing: f64,
    weight: f64,
}

impl OctaveProgression {
    fn new(base_octave: i32, base_amplitude: f64, octave_count: i32, normalize: bool) -> Self {
        // The first weight is the plain base amplitude, or, when normalizing, the base
        // times the single quotient that spreads it over the octave count.
        let weight = if normalize {
            base_amplitude * (0.5f64.powi(1 - octave_count) / (0.5f64.powi(-octave_count) - 1.0))
        } else {
            base_amplitude
        };
        Self {
            steps_left: octave_count,
            step: 0,
            base_octave,
            spacing: 2.0f64.powi(base_octave),
            weight,
        }
    }

    /// The next counted octave: steps with a zero modifier leave no entry, but both
    /// progressions still advance past them before the following step.
    fn next_counted(&mut self, amplitude_modifiers: &[f64]) -> Option<OctaveInfo> {
        loop {
            if self.steps_left <= 0 {
                return None;
            }
            let scale = get_amplitude_modifier(amplitude_modifiers, self.step);
            let (step_spacing, step_weight, step_index) = (self.spacing, self.weight, self.step);
            self.spacing *= 2.0;
            self.weight *= PERSISTENCE;
            self.steps_left -= 1;
            self.step += 1;
            if scale != 0.0 {
                return Some(OctaveInfo {
                    octave_index: self.base_octave + step_index,
                    frequency: step_spacing,
                    amplitude: step_weight * scale,
                });
            }
        }
    }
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
    let span = span_of_active_octaves(octave_count, amplitude_modifiers);
    // The product and quotient keep their original order: halved, scaled to the target
    // deviation, then divided by the expected deviation of that span.
    let halved = base_amplitude * 0.5;
    let scaled = halved * TARGET_DEVIATION;
    scaled / parity_expected_deviation(span)
}

/// The distance between the first and last octave whose modifier is not zero. The scan
/// only matters through its ends, so each end is searched for directly; with no active
/// octave the sentinels keep the span the accumulating scan used to produce.
fn span_of_active_octaves(octave_count: i32, amplitude_modifiers: &[f64]) -> i32 {
    let active = |step: i32| get_amplitude_modifier(amplitude_modifiers, step) != 0.0;
    let first = (0..octave_count)
        .find(|&step| active(step))
        .unwrap_or(i32::MAX);
    let last = (0..octave_count)
        .rev()
        .find(|&step| active(step))
        .unwrap_or(i32::MIN);
    last - first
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
        // The limit scale is multiplied out first; the main scale derives from it by
        // dividing out the y factor.
        let limit_y = self.y_multiplier() * self.smear_scale_multiplier;
        let main_y = limit_y / self.y_factor;
        // Stacks are built minimum limit, maximum limit, then main, so their random
        // draws happen in that order.
        let low_limit = Arc::new(create_fbm(
            random,
            LIMIT_FIRST_OCTAVE,
            limit_y,
            LIMIT_FACTOR,
        ));
        let high_limit = Arc::new(create_fbm(
            random,
            LIMIT_FIRST_OCTAVE,
            limit_y,
            LIMIT_FACTOR,
        ));
        let main_stack = Arc::new(create_fbm(random, MAIN_FIRST_OCTAVE, main_y, MAIN_FACTOR));
        FbmSet {
            min_limit: low_limit,
            max_limit: high_limit,
            main: main_stack,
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

    /// The pre-optimisation volume loop, kept as the oracle for
    /// [`GradientNoise::add_to_volume_with`]: the Y inputs precomputed into a vector, the
    /// eight corner gradients split into X/Z and Y parts, and the trilinear lerp written
    /// out in the original operation order. A difference in any sample's bits is a
    /// behaviour change, whatever the loop shape becomes.
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "the oracle mirrors the loop it pins"
    )]
    fn reference_add_to_volume(
        gradient: &GradientNoise,
        buffer: &mut [f32],
        volume: &DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge: &dyn Fn(f64, f64) -> f32,
    ) {
        fn reference_lerp(alpha: f32, a: f32, b: f32) -> f32 {
            a + alpha * (b - a)
        }
        fn reference_lerp2(
            alpha1: f32,
            alpha2: f32,
            x00: f32,
            x10: f32,
            x01: f32,
            x11: f32,
        ) -> f32 {
            reference_lerp(
                alpha2,
                reference_lerp(alpha1, x00, x10),
                reference_lerp(alpha1, x01, x11),
            )
        }
        let ys: Vec<(i32, f32, f32)> = (0..volume.size_y())
            .map(|index_y| {
                let original_y = f64::from(volume.block_y(index_y)) * y_scale;
                let y = wrap(original_y) + gradient.offset_y;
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
            let z = wrap(f64::from(volume.block_z(index_z)) * xz_scale) + gradient.offset_z;
            let floor_z = floor(z);
            #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
            let rz = (z - f64::from(floor_z)) as f32;
            let alpha_z = smoothstep(rz);
            for index_x in 0..volume.size_x() {
                let x = wrap(f64::from(volume.block_x(index_x)) * xz_scale) + gradient.offset_x;
                let floor_x = floor(x);
                #[allow(clippy::cast_possible_truncation, reason = "Java's (float) narrowing")]
                let rx = (x - f64::from(floor_x)) as f32;
                let x0 = gradient.permute(floor_x);
                let x1 = gradient.permute(floor_x + 1);
                let alpha_x = smoothstep(rx);
                let mut last_floor_y = i32::MIN;
                for index_y in 0..volume.size_y() {
                    #[allow(clippy::cast_sign_loss, reason = "sizes are positive")]
                    let (floor_y, alpha_y, ry) = ys[index_y as usize];
                    if last_floor_y != floor_y {
                        // The corner gradients, recomputed from the table here so the
                        // oracle shares no helper with the code under test.
                        let xy00 = gradient.permute(x0 + floor_y);
                        let xy01 = gradient.permute(x0 + floor_y + 1);
                        let xy10 = gradient.permute(x1 + floor_y);
                        let xy11 = gradient.permute(x1 + floor_y + 1);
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
                        gradients = CellGradients::default();
                        for (corner, (hash, dx, dz)) in corners.into_iter().enumerate() {
                            let [gx, gy, gz] =
                                GRADIENT[(gradient.permute(hash) & 15).cast_unsigned() as usize];
                            #[allow(
                                clippy::cast_precision_loss,
                                reason = "components are -1, 0, 1"
                            )]
                            let (gx, gy, gz) = (gx as f32, gy as f32, gz as f32);
                            gradients.xz[corner] = gx * dx + gz * dz;
                            gradients.y[corner] = gy;
                        }
                        last_floor_y = floor_y;
                    }
                    let g = &gradients;
                    let value = reference_lerp(
                        alpha_z,
                        reference_lerp2(
                            alpha_x,
                            alpha_y,
                            g.xz[0] + g.y[0] * ry,
                            g.xz[1] + g.y[1] * ry,
                            g.xz[2] + g.y[2] * (ry - 1.0),
                            g.xz[3] + g.y[3] * (ry - 1.0),
                        ),
                        reference_lerp2(
                            alpha_x,
                            alpha_y,
                            g.xz[4] + g.y[4] * ry,
                            g.xz[5] + g.y[5] * ry,
                            g.xz[6] + g.y[6] * (ry - 1.0),
                            g.xz[7] + g.y[7] * (ry - 1.0),
                        ),
                    );
                    buffer[index] += amplitude * value;
                    index += 1;
                }
            }
        }
    }

    struct VolumeLcg(u64);

    impl VolumeLcg {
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

    /// Perlin and smeared perlin volumes must stay bit-identical to the reference loop
    /// above for stepped and unstepped volumes, negative origins, zero and negative
    /// scales and several amplitudes, starting from a non-zero buffer.
    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "test buffers and Java float narrowing"
    )]
    fn add_to_volume_matches_the_reference_loop() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let scales = [
            (0.0, 0.0),
            (0.25, 0.125),
            (1.0, 1.0),
            (0.013, -0.7),
            (3.5, 0.031),
            (-0.013, 0.007),
        ];
        let amplitudes = [1.0f32, -2.5, 0.375, 1.0];
        let mut rng = VolumeLcg(0x1234_5678_9abc_def0);
        for case in 0..72u32 {
            let seed = i64::from(rng.range(-1_000_000, 1_000_000));
            let size = [rng.range(1, 9), rng.range(1, 13), rng.range(1, 9)];
            let min = [rng.range(-80, 80), rng.range(-100, 100), rng.range(-80, 80)];
            let step = if rng.next().is_multiple_of(3) {
                [1, 1, 1]
            } else {
                [rng.range(1, 5), rng.range(1, 9), rng.range(1, 5)]
            };
            let volume = DensityVolume::with_steps(size, min, step);
            let (xz_scale, y_scale) = scales[usize::try_from(case % 6).unwrap_or(0)];
            let amplitude = amplitudes[usize::try_from(case % 4).unwrap_or(0)];
            let initial: Vec<f32> = (0..volume.size())
                .map(|i| (i as f32) * 0.031 - 1.0)
                .collect();
            let mut random = Random::xoroshiro(seed);
            let perlin = PerlinNoise::new(&mut random);
            let mut got = initial.clone();
            perlin.add_to_volume(&mut got, &volume, xz_scale, y_scale, amplitude);
            let mut expected = initial.clone();
            reference_add_to_volume(
                &perlin.gradient,
                &mut expected,
                &volume,
                xz_scale,
                y_scale,
                amplitude,
                &|_, relative_y| relative_y as f32,
            );
            for (i, (got, expected)) in got.iter().zip(&expected).enumerate() {
                assert_eq!(
                    got.to_bits(),
                    expected.to_bits(),
                    "perlin case {case} seed {seed} size {size:?} min {min:?} step {step:?} \
                     scale ({xz_scale}, {y_scale}) sample {i}"
                );
            }
            let mut random = Random::xoroshiro(seed ^ 0x5eed);
            let smeared = SmearedPerlinNoise::new(&mut random, 37.5);
            let mut got = initial.clone();
            smeared.add_to_volume(&mut got, &volume, xz_scale, y_scale, amplitude);
            let mut expected = initial;
            reference_add_to_volume(
                &smeared.gradient,
                &mut expected,
                &volume,
                xz_scale,
                y_scale,
                amplitude,
                &|original_y, relative_y| {
                    (relative_y - smeared.compute_fudge_y(original_y, relative_y)) as f32
                },
            );
            for (i, (got, expected)) in got.iter().zip(&expected).enumerate() {
                assert_eq!(
                    got.to_bits(),
                    expected.to_bits(),
                    "smeared case {case} seed {seed} size {size:?} min {min:?} step {step:?} \
                     scale ({xz_scale}, {y_scale}) sample {i}"
                );
            }
        }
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
    fn parity_normalization_uses_the_span_between_active_octaves() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let three_active = compute_parity_normalization_factor(1.0, 3, &[1.0, 1.0, 1.0]);
        let ends_only = compute_parity_normalization_factor(1.0, 5, &[0.0, 1.0, 0.0, 1.0, 0.0]);
        let one_active = compute_parity_normalization_factor(1.0, 3, &[0.0, 0.0, 1.0]);
        // Only the first and last active octaves set the span: both lists span two steps.
        assert_eq!(three_active.to_bits(), ends_only.to_bits());
        assert_ne!(three_active.to_bits(), one_active.to_bits());
        // Doubling the base amplitude doubles the factor exactly (a power-of-two scale).
        let doubled = compute_parity_normalization_factor(2.0, 3, &[1.0, 1.0, 1.0]);
        assert_eq!(doubled.to_bits(), (three_active * 2.0).to_bits());
    }

    #[test]
    fn octave_building_advances_both_progressions_past_skipped_octaves() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let octaves = build_octaves(-1, 1.0, 4, false, &[1.0, 0.0, 2.0]);
        let shape: Vec<(i32, f64, f64)> = octaves
            .iter()
            .map(|o| (o.octave_index, o.frequency, o.amplitude))
            .collect();
        // The zero modifier at step 1 leaves no entry, but frequency and amplitude still
        // advance, and a missing modifier past the list counts as one.
        assert_eq!(shape, [(-1, 0.5, 1.0), (1, 2.0, 0.5), (2, 4.0, 0.125)]);
    }

    #[test]
    fn parity_base_amplitude_guards_zero_before_the_old_factor() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // No active octave: the fitted factor is zero and the guard answers 1.0 without
        // ever asking for the old factor (whose span would be meaningless here).
        assert_eq!(
            compute_parity_base_amplitude(-7, &[0.0, 0.0]).to_bits(),
            1.0f64.to_bits()
        );
        let amplitudes = [1.0, 1.0, 1.0];
        let octaves = build_octaves(-7, 1.0, 3, true, &amplitudes);
        let target: f64 = octaves.iter().map(|o| o.amplitude.abs()).sum();
        let fitted = compute_normalization_factor(target, &octaves);
        let legacy = compute_parity_normalization_factor(1.0, 3, &amplitudes);
        assert_eq!(
            compute_parity_base_amplitude(-7, &amplitudes).to_bits(),
            (legacy / fitted).to_bits()
        );
    }
}
