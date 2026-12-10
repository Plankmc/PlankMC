//! `Mth`: vanilla's math helpers whose exact results reach the wire.

use std::f64::consts::PI;
use std::sync::OnceLock;

/// `Mth.FRAC_BIAS`.
const FRAC_BIAS: f64 = f64::from_bits(4_805_340_802_404_319_232);

/// The scale of the sine table (`Mth`'s `65536 / (2 pi)`).
const SIN_SCALE: f64 = 10_430.378_350_470_453;
/// The quarter-turn offset of `Mth.cos`.
const COS_OFFSET: f64 = 16_384.0;

/// `Mth.SIN`: 65536 samples of one sine period, `(float) Math.sin(i / 10430.378350470453)`.
fn sin_table() -> &'static [f32] {
    static TABLE: OnceLock<Box<[f32]>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut table = vec![0.0; 65_536].into_boxed_slice();
        for (index, slot) in table.iter_mut().enumerate() {
            #[allow(clippy::cast_precision_loss, reason = "index below 65536")]
            let angle = index as f64 / SIN_SCALE;
            #[allow(clippy::cast_possible_truncation, reason = "the table holds floats")]
            let value = angle.sin() as f32;
            *slot = value;
        }
        table
    })
}

/// The table entry at `index` (the 16-bit mask of Java's `& 65535`).
fn at(index: i32) -> f32 {
    let index = usize::try_from(index & 0xFFFF).unwrap_or(0);
    sin_table()[index]
}

/// `Mth.sin(value)`: the table at `(int)((long)(value * 10430.378350470453) & 65535L)`.
/// Vanilla takes a double, so a float argument (a rotation in radians) is widened first.
pub fn sin(value: impl Into<f64>) -> f32 {
    let value = value.into();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (int) of the masked long"
    )]
    let index = ((value * SIN_SCALE) as i64 & 0xFFFF) as i32;
    at(index)
}

/// `Mth.cos(value)`: the same table a quarter turn later.
pub fn cos(value: impl Into<f64>) -> f32 {
    let value = value.into();
    #[allow(
        clippy::cast_possible_truncation,
        reason = "Java's (int) of the masked long"
    )]
    let index = ((value * SIN_SCALE + COS_OFFSET) as i64 & 0xFFFF) as i32;
    at(index)
}

/// The `ASIN_TAB`/`COS_TAB` entries where the host libm's `asin`/`cos` differ by one ulp
/// from `java.lang.Math`'s (the JDK values the oracle ran with), as `(index, asin, cos)`
/// raw bits. Ten of the 257 entries differ.
const ATAN_TABLE_FIXES: [(usize, u64, u64); 10] = [
    (61, 0x3fce_cbd7_5b6c_d8f0, 0x3fef_140a_0a08_6af1),
    (86, 0x3fd5_ed2a_392b_b50f, 0x3fee_23ea_802b_4b1a),
    (138, 0x3fe2_37e6_379c_dfc6, 0x3fea_f3d7_561a_9c44),
    (140, 0x3fe2_841c_e086_2974, 0x3fea_ca75_94d4_4cbd),
    (161, 0x3fe5_c3c0_c108_f95c, 0x3fe8_e120_22a5_ab3a),
    (173, 0x3fe7_bea9_496d_5a54, 0x3fe7_9657_6c29_2765),
    (196, 0x3feb_e786_6d3b_6480, 0x3fe4_95ce_efbd_c28b),
    (229, 0x3ff1_b7d5_9dd4_0ba2, 0x3fdc_9bbc_9bb9_03fc),
    (237, 0x3ff2_edf6_fac7_f5b8, 0x3fd8_3220_fb33_564e),
    (252, 0x3ff6_4cf5_5148_366e, 0x3fc6_89f2_6c6b_01d5),
];

/// `Mth.ASIN_TAB` and `Mth.COS_TAB`, with the entries the host libm rounds differently
/// pinned to the JDK's.
fn atan_tables() -> &'static ([f64; 257], [f64; 257]) {
    static TABLES: OnceLock<([f64; 257], [f64; 257])> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut asin = [0.0; 257];
        let mut cos = [0.0; 257];
        for (index, (asin, cos)) in asin.iter_mut().zip(cos.iter_mut()).enumerate() {
            #[allow(clippy::cast_precision_loss)] // index <= 256
            let value = index as f64 / 256.0;
            *asin = value.asin();
            *cos = asin.cos();
        }
        for (index, asin_bits, cos_bits) in ATAN_TABLE_FIXES {
            asin[index] = f64::from_bits(asin_bits);
            cos[index] = f64::from_bits(cos_bits);
        }
        (asin, cos)
    })
}

/// `Mth.fastInvSqrt`.
fn fast_inv_sqrt(x: f64) -> f64 {
    let half = 0.5 * x;
    let bits = 6_910_469_410_427_058_090_i64 - (x.to_bits().cast_signed() >> 1);
    let y = f64::from_bits(bits.cast_unsigned());
    y * (1.5 - half * y * y)
}

/// `Mth.atan2`: vanilla's table-based approximation (the locator bar and the hurt
/// animation's yaw send its result).
pub fn atan2(y: f64, x: f64) -> f64 {
    let d2 = x * x + y * y;
    if d2.is_nan() {
        return f64::NAN;
    }
    let (neg_y, y) = (y < 0.0, y.abs());
    let (neg_x, x) = (x < 0.0, x.abs());
    let steep = y > x;
    let (x, y) = if steep { (y, x) } else { (x, y) };
    let rinv = fast_inv_sqrt(d2);
    let (x, y) = (x * rinv, y * rinv);
    let yp = FRAC_BIAS + y;
    // Java's `(int)` of the raw long bits keeps the low 32 bits.
    #[allow(clippy::cast_possible_truncation)]
    let index = yp.to_bits() as u32 as usize;
    let (asin, cos) = atan_tables();
    let phi = asin.get(index).copied().unwrap_or_default();
    let c_phi = cos.get(index).copied().unwrap_or_default();
    let s_phi = yp - FRAC_BIAS;
    let sd = y * c_phi - x * s_phi;
    let d = (6.0 + sd * sd) * sd * 0.166_666_666_666_666_66;
    let mut theta = phi + d;
    if steep {
        theta = PI / 2.0 - theta;
    }
    if neg_x {
        theta = PI - theta;
    }
    if neg_y {
        theta = -theta;
    }
    theta
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;

    /// The SHA-256 of the official jar's `Mth.SIN` table, one
    /// `Integer.toHexString(Float.floatToRawIntBits(value))` per line (LF): the dump of the
    /// oracle harness `MthGolden` against server jar 26.3
    /// (SHA-1 33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c).
    const JAVA_SIN_TABLE_SHA256: &str =
        "a984cc0b6ea6afe5021aee95d3321a05b4443b3e8392066ab2539b560c5bcd06";

    /// The whole table is bit-identical to the official jar's.
    #[test]
    fn the_sine_table_matches_the_official_jar() {
        let mut hasher = Sha256::new();
        for value in sin_table() {
            hasher.update(format!("{:x}\n", value.to_bits()).as_bytes());
        }
        let hash = format!("{:x}", hasher.finalize());
        assert_eq!(hash, JAVA_SIN_TABLE_SHA256);
    }

    /// The index rule: vanilla's float scaling and the 16-bit mask, with a quarter turn for
    /// the cosine.
    #[test]
    #[allow(clippy::cast_possible_truncation, reason = "Java's long cast")]
    fn sin_and_cos_follow_the_index_rule() {
        assert_eq!(sin(0.0).to_bits(), 0);
        assert_eq!(cos(0.0), sin_table()[16_384]);
        // A float argument widens exactly like Java's float-to-double call.
        assert_eq!(sin(1.5_f32), sin(f64::from(1.5_f32)));
        assert_eq!(cos(-2.25_f32), cos(f64::from(-2.25_f32)));
        // The cosine index is the sine one a quarter turn later.
        let x = 0.7_f64;
        assert_eq!(
            (x * SIN_SCALE) as i64 + 16_384,
            (x * SIN_SCALE + COS_OFFSET) as i64
        );
    }

    #[test]
    fn mth_atan2_matches_the_real_function() {
        for (y, x) in [
            (1.0, 1.0),
            (0.5, -2.0),
            (-3.0, -0.25),
            (-1.0, 4.0),
            (0.0, 1.0),
            (2.0, 0.0),
        ] {
            let approx = atan2(y, x);
            // `fastInvSqrt` makes the approximation good to about 1e-6.
            assert!(
                (approx - f64::atan2(y, x)).abs() < 1e-5,
                "{y} {x}: {approx}"
            );
        }
        assert!(atan2(f64::NAN, 1.0).is_nan());
    }
    /// The atan2 tables carry the JDK's values at the entries where the host libm rounds
    /// differently (the oracle ran on a `HotSpot` JVM).
    #[test]
    fn atan_tables_are_pinned_to_the_jdk() {
        let (asin, cos) = atan_tables();
        for (index, asin_bits, cos_bits) in ATAN_TABLE_FIXES {
            assert_eq!(asin[index].to_bits(), asin_bits, "asin {index}");
            assert_eq!(cos[index].to_bits(), cos_bits, "cos {index}");
        }
    }
}
