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
}

/// `NormalNoise`: a stack of perlin octaves with a normalization factor, the shape every
/// `minecraft:worldgen/noise` entry maps onto.
#[derive(Debug, Clone)]
pub struct NormalNoise {
    octaves: Vec<OctaveInfo>,
    normalization_factor: f64,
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
        }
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
            min_limit: create_fbm(
                random,
                LIMIT_FIRST_OCTAVE,
                limit_smear_scale_y,
                LIMIT_FACTOR,
            ),
            max_limit: create_fbm(
                random,
                LIMIT_FIRST_OCTAVE,
                limit_smear_scale_y,
                LIMIT_FACTOR,
            ),
            main: create_fbm(random, MAIN_FIRST_OCTAVE, main_smear_scale_y, MAIN_FACTOR),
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
        }
    }
}

/// `BlendedNoise.FbmSet`: the three smeared perlin stacks.
#[derive(Debug)]
pub struct FbmSet {
    min_limit: NoiseStack,
    max_limit: NoiseStack,
    main: NoiseStack,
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
}

impl BlendedSampler {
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
        assert_eq!(floor(-0.5), -1);
        assert_eq!(floor(-1.0), -1);
        assert_eq!(floor(2.999), 2);
        assert_eq!(floor(0.0), 0);
    }

    #[test]
    fn wrap_is_identity_below_the_half_period() {
        assert_eq!(wrap(0.0), 0.0);
        assert_eq!(wrap(1_000_000.0), 1_000_000.0);
        assert_eq!(wrap(-1_000_000.0), -1_000_000.0);
    }

    #[test]
    fn wrap_folds_above_the_half_period() {
        // 2^25 above the half period folds back by one period.
        assert_eq!(wrap(30_000_000.0), 30_000_000.0 - ROUND_OFF);
    }

    #[test]
    fn perlin_is_deterministic() {
        let mut random = Random::xoroshiro(1_234_567);
        let noise = PerlinNoise::new(&mut random);
        let a = noise.get(0.0, 0.0, 0.0);
        let b = noise.get(0.0, 0.0, 0.0);
        assert_eq!(a.to_bits(), b.to_bits());
        assert!((-2.0..=2.0).contains(&a));
    }

    #[test]
    fn normal_and_blended_build_without_panicking() {
        let parity = NormalNoise::create_parity(-7, &[1.0, 1.0, 1.0]);
        let mut random = Random::xoroshiro(1_234_567);
        let noise = parity.create(&mut random);
        let _ = noise.get(0.0, 0.0, 0.0);

        let blended = BlendedNoise::new(0.25, 0.125, 80.0, 160.0, 8.0);
        let mut random = Random::xoroshiro(1_234_567);
        let sampler = blended.compile(&mut random);
        let _ = sampler.sample(0, 0, 0);
    }
}
