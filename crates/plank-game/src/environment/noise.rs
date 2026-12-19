//! Noise (M9b design D7): simplex noise and the world-generation random it is seeded with,
//! behind the biomes' temperature:
//!
//! * [`temperature_noise`]: the height adjustment's simplex noise, seeded 1234;
//! * [`biome_info_noise`]: the frozen modifier's edge noise, seeded 2345;
//! * [`frozen_temperature_noise`]: the frozen modifier's three-octave stack, seeded 3456
//!   (frequencies 1, 0.5 and 0.25 with amplitudes 1/7, 2/7 and 4/7).
//!
//! Vanilla seeds each with a `WorldgenRandom` over a `LegacyRandomSource`: the wrapper forwards
//! every bit request to the legacy source and builds `nextInt` and `nextDouble` from those bits
//! exactly as the legacy source does, so [`LegacyRandom`] draws the same numbers. The noises
//! here discard their coordinate offsets (the three offset draws still happen, scaled by 0),
//! and every sample is computed in `f64` and returned as `f32`, in vanilla's order of
//! operations, so the values match the game bit for bit (pinned by the climate probe, D36).
//! Only the two-dimensional sample is implemented (the climate reads nothing else); M12 adds the
//! three-dimensional one when world generation needs it.

use std::sync::OnceLock;

use crate::loot::random::{LegacyRandom, RandomSource};

/// `GradientNoise.GRADIENT`: the gradient vectors (simplex noise picks one of the first
/// twelve, by a permutation value modulo 12).
const GRADIENT: [(i32, i32, i32); 16] = [
    (1, 1, 0),
    (-1, 1, 0),
    (1, -1, 0),
    (-1, -1, 0),
    (1, 0, 1),
    (-1, 0, 1),
    (1, 0, -1),
    (-1, 0, -1),
    (0, 1, 1),
    (0, -1, 1),
    (0, 1, -1),
    (0, -1, -1),
    (1, 1, 0),
    (0, -1, 1),
    (-1, 1, 0),
    (0, -1, -1),
];

/// The temperature noise's seed (`Biome.TEMPERATURE_NOISE`).
pub const TEMPERATURE_SEED: i64 = 1234;
/// The biome-info noise's seed (`Biome.BIOME_INFO_NOISE`).
pub const BIOME_INFO_SEED: i64 = 2345;
/// The frozen-temperature stack's seed (`Biome.FROZEN_TEMPERATURE_NOISE`).
pub const FROZEN_TEMPERATURE_SEED: i64 = 3456;
/// The frozen-temperature stack's layers: frequency and amplitude (the `f32` literals vanilla
/// writes for 1/7, 2/7 and 4/7).
pub const FROZEN_TEMPERATURE_LAYERS: [(f64, f32); 3] =
    [(1.0, 0.142_857_15), (0.5, 0.285_714_3), (0.25, 0.571_428_6)];

/// `Mth.floor(double)`: Java's narrowing (saturating) cast, then one down for a negative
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

/// `new WorldgenRandom(new LegacyRandomSource(seed))` (see the module documentation).
pub fn worldgen_random(seed: i64) -> LegacyRandom {
    LegacyRandom::new(seed)
}

/// Two-dimensional simplex noise (vanilla `SimplexNoise` over `GradientNoise`).
#[derive(Debug, Clone)]
pub struct SimplexNoise {
    perms: [u8; 256],
    offset_x: f64,
    offset_y: f64,
    offset_z: f64,
}

impl SimplexNoise {
    /// `new SimplexNoise(random, discardNoiseOffset)`: three offset draws (scaled by 256, or by
    /// 0 when the offset is discarded), then the permutation table shuffled with
    /// `nextInt(256 - i)`.
    pub fn new(random: &mut impl RandomSource, discard_offset: bool) -> Self {
        let scale = if discard_offset { 0.0 } else { 256.0 };
        let offset_x = random.next_double() * scale;
        let offset_y = random.next_double() * scale;
        let offset_z = random.next_double() * scale;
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

    /// The coordinate offsets (all 0 when discarded).
    pub fn offsets(&self) -> (f64, f64, f64) {
        (self.offset_x, self.offset_y, self.offset_z)
    }

    /// `permute(x)`: the table entry at `x & 0xFF`.
    fn permute(&self, x: i32) -> i32 {
        // Masked to 0..=255.
        #[allow(clippy::cast_sign_loss)]
        let index = (x & 0xFF) as usize;
        i32::from(self.perms[index])
    }

    /// `getCornerNoise3D(index, x, y, z, base)`.
    fn corner(index: i32, x: f64, y: f64, z: f64, base: f64) -> f64 {
        let mut t = base - x * x - y * y - z * z;
        if t < 0.0 {
            return 0.0;
        }
        t *= t;
        let (gx, gy, gz) = GRADIENT[usize::try_from(index).unwrap_or(0)];
        let dot = f64::from(gx) * x + f64::from(gy) * y + f64::from(gz) * z;
        t * t * dot
    }

    /// `get(x, y)`: the noise at (`x`, `y`).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (float) narrowing of the sum"
    )]
    #[allow(
        clippy::many_single_char_names,
        reason = "the simplex algorithm's customary names"
    )]
    pub fn get(&self, x: f64, y: f64) -> f32 {
        let sqrt3 = 3.0f64.sqrt();
        let f2 = 0.5 * (sqrt3 - 1.0);
        let g2 = (3.0 - sqrt3) / 6.0;
        let xin = x + self.offset_x;
        let yin = y + self.offset_y;
        let s = (xin + yin) * f2;
        let i = floor(xin + s);
        let j = floor(yin + s);
        let t = f64::from(i.wrapping_add(j)) * g2;
        let x_origin = f64::from(i) - t;
        let y_origin = f64::from(j) - t;
        let x0 = xin - x_origin;
        let y0 = yin - y_origin;
        let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
        let x1 = x0 - f64::from(i1) + g2;
        let y1 = y0 - f64::from(j1) + g2;
        let x2 = x0 - 1.0 + 2.0 * g2;
        let y2 = y0 - 1.0 + 2.0 * g2;
        let ii = i & 0xFF;
        let jj = j & 0xFF;
        let gi0 = self.permute(ii + self.permute(jj)) % 12;
        let gi1 = self.permute(ii + i1 + self.permute(jj + j1)) % 12;
        let gi2 = self.permute(ii + 1 + self.permute(jj + 1)) % 12;
        let n0 = Self::corner(gi0, x0, y0, 0.0, 0.5);
        let n1 = Self::corner(gi1, x1, y1, 0.0, 0.5);
        let n2 = Self::corner(gi2, x2, y2, 0.0, 0.5);
        (70.0 * (n0 + n1 + n2)) as f32
    }

    /// `get(x, y, z)`: the three-dimensional simplex noise at (`x`, `y`, `z`). World generation
    /// (M12) is the first consumer; the climate reads only the two-dimensional sample above.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (float) narrowing of the sum"
    )]
    #[allow(
        clippy::many_single_char_names,
        reason = "the simplex algorithm's customary names"
    )]
    pub fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
        let xin = x + self.offset_x;
        let yin = y + self.offset_y;
        let zin = z + self.offset_z;
        let s = (xin + yin + zin) * (1.0 / 3.0);
        let i = floor(xin + s);
        let j = floor(yin + s);
        let k = floor(zin + s);
        let t = f64::from(i.wrapping_add(j).wrapping_add(k)) * (1.0 / 6.0);
        let x_origin = f64::from(i) - t;
        let y_origin = f64::from(j) - t;
        let z_origin = f64::from(k) - t;
        let x0 = xin - x_origin;
        let y0 = yin - y_origin;
        let z0 = zin - z_origin;
        let (i1, j1, k1, i2, j2, k2) = if x0 >= y0 {
            if y0 >= z0 {
                (1, 0, 0, 1, 1, 0)
            } else if x0 >= z0 {
                (1, 0, 0, 1, 0, 1)
            } else {
                (0, 0, 1, 1, 0, 1)
            }
        } else if y0 < z0 {
            (0, 0, 1, 0, 1, 1)
        } else if x0 < z0 {
            (0, 1, 0, 0, 1, 1)
        } else {
            (0, 1, 0, 1, 1, 0)
        };
        let g3 = 1.0 / 6.0;
        let x1 = x0 - f64::from(i1) + g3;
        let y1 = y0 - f64::from(j1) + g3;
        let z1 = z0 - f64::from(k1) + g3;
        let x2 = x0 - f64::from(i2) + (1.0 / 3.0);
        let y2 = y0 - f64::from(j2) + (1.0 / 3.0);
        let z2 = z0 - f64::from(k2) + (1.0 / 3.0);
        let x3 = x0 - 1.0 + 0.5;
        let y3 = y0 - 1.0 + 0.5;
        let z3 = z0 - 1.0 + 0.5;
        let ii = i & 0xFF;
        let jj = j & 0xFF;
        let kk = k & 0xFF;
        let gi0 = self.permute(ii + self.permute(jj + self.permute(kk))) % 12;
        let gi1 = self.permute(ii + i1 + self.permute(jj + j1 + self.permute(kk + k1))) % 12;
        let gi2 = self.permute(ii + i2 + self.permute(jj + j2 + self.permute(kk + k2))) % 12;
        let gi3 = self.permute(ii + 1 + self.permute(jj + 1 + self.permute(kk + 1))) % 12;
        let n0 = Self::corner(gi0, x0, y0, z0, 0.6);
        let n1 = Self::corner(gi1, x1, y1, z1, 0.6);
        let n2 = Self::corner(gi2, x2, y2, z2, 0.6);
        let n3 = Self::corner(gi3, x3, y3, z3, 0.6);
        (32.0 * (n0 + n1 + n2 + n3)) as f32
    }
}

/// A stack of noise layers, each read at its frequency and scaled by its amplitude, summed in
/// `f32` (vanilla `NoiseStack`).
#[derive(Debug, Clone)]
pub struct NoiseStack {
    layers: Vec<(SimplexNoise, f64, f32)>,
}

impl NoiseStack {
    /// A stack of `(noise, frequency, amplitude)` layers, in order.
    pub fn new(layers: Vec<(SimplexNoise, f64, f32)>) -> Self {
        Self { layers }
    }

    /// The layer `index`'s own noise.
    pub fn layer(&self, index: usize) -> Option<&SimplexNoise> {
        self.layers.get(index).map(|(noise, _, _)| noise)
    }

    /// `get(x, y)`: the sum of every layer's `amplitude × noise(x × frequency, y ×
    /// frequency)`, accumulated in `f32`.
    pub fn get(&self, x: f64, y: f64) -> f32 {
        let mut value = 0.0f32;
        for (noise, frequency, amplitude) in &self.layers {
            value += amplitude * noise.get(x * frequency, y * frequency);
        }
        value
    }
}

/// `Biome.TEMPERATURE_NOISE`: simplex noise seeded 1234, offsets discarded.
pub fn temperature_noise() -> &'static SimplexNoise {
    static NOISE: OnceLock<SimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| SimplexNoise::new(&mut worldgen_random(TEMPERATURE_SEED), true))
}

/// `Biome.BIOME_INFO_NOISE`: simplex noise seeded 2345, offsets discarded.
pub fn biome_info_noise() -> &'static SimplexNoise {
    static NOISE: OnceLock<SimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| SimplexNoise::new(&mut worldgen_random(BIOME_INFO_SEED), true))
}

/// `Biome.FROZEN_TEMPERATURE_NOISE`: three simplex noises drawn in turn from one random
/// seeded 3456, stacked with [`FROZEN_TEMPERATURE_LAYERS`].
pub fn frozen_temperature_noise() -> &'static NoiseStack {
    static NOISE: OnceLock<NoiseStack> = OnceLock::new();
    NOISE.get_or_init(|| {
        let mut random = worldgen_random(FROZEN_TEMPERATURE_SEED);
        NoiseStack::new(
            FROZEN_TEMPERATURE_LAYERS
                .iter()
                .map(|&(frequency, amplitude)| {
                    (SimplexNoise::new(&mut random, true), frequency, amplitude)
                })
                .collect(),
        )
    })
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
        assert_eq!(floor(1e300), i32::MAX);
    }

    #[test]
    fn discarded_offsets_are_zero_and_the_table_is_a_permutation() {
        let noise = temperature_noise();
        assert_eq!(noise.offsets(), (0.0, 0.0, 0.0));
        let mut seen = noise.perms.to_vec();
        seen.sort_unstable();
        assert!(seen.iter().enumerate().all(|(i, &p)| usize::from(p) == i));
        // Kept offsets are drawn in 0..256.
        let kept = SimplexNoise::new(&mut worldgen_random(1), false);
        let (x, y, z) = kept.offsets();
        assert!([x, y, z].iter().all(|o| (0.0..256.0).contains(o)));
    }
}
