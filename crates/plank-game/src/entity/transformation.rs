//! The affine transformation of a display entity.
//!
//! A transformation is translation, left rotation, scale and right rotation, applied to a model
//! from right to left. Saved data gives it in one of two forms:
//!
//! * a compound with all of `translation`, `left_rotation`, `scale` and `right_rotation`, kept
//!   as given (a rotation is `[x, y, z, w]`, normalised on read, or `{angle, axis}`);
//! * a list of 16 floats, a row-major 4×4 matrix, which is decomposed into the four parts by a
//!   singular value decomposition of its upper 3×3 block.
//!
//! Anything else reads as `None`. It is always saved in the compound form.
//!
//! The decomposition is done in `f32`, with the order of operations and the rounding of the
//! vanilla server's math library, so that the parts it sends and saves are the same numbers.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};

use plank_nbt::{Compound, Tag};

/// A rotation quaternion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Quaternion {
    /// The `i` component.
    pub x: f32,
    /// The `j` component.
    pub y: f32,
    /// The `k` component.
    pub z: f32,
    /// The real component.
    pub w: f32,
}

impl Quaternion {
    /// No rotation.
    pub const IDENTITY: Self = Self::new(0.0, 0.0, 0.0, 1.0);

    /// The quaternion `(x, y, z, w)`.
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    /// The components as `[x, y, z, w]`.
    pub const fn to_array(self) -> [f32; 4] {
        [self.x, self.y, self.z, self.w]
    }

    /// The rotation by `angle` radians about `axis`. The angle is wrapped to `[0, 2π)`; the
    /// axis is used as given, so one that is not a unit vector gives a quaternion that is
    /// not one either.
    pub fn from_axis_angle(angle: f32, axis: [f32; 3]) -> Self {
        let angle = if angle < 0.0 {
            TAU + angle % TAU
        } else {
            angle % TAU
        };
        let half = angle * 0.5;
        let sin = sin_f32(half);
        Self::new(
            axis[0] * sin,
            axis[1] * sin,
            axis[2] * sin,
            cos_from_sin(sin, half),
        )
    }

    /// The same rotation scaled to unit length (a zero quaternion becomes not a number).
    #[must_use]
    pub fn normalized(self) -> Self {
        let Self { x, y, z, w } = self;
        let inverse = 1.0 / (x * x + (y * y + (z * z + w * w))).sqrt();
        Self::new(x * inverse, y * inverse, z * inverse, w * inverse)
    }

    /// The opposite rotation of a unit quaternion.
    fn conjugate(self) -> Self {
        Self::new(-self.x, -self.y, -self.z, self.w)
    }

    /// The product `self * other`.
    fn times(self, other: Self) -> Self {
        let (a, b) = (self, other);
        Self::new(
            a.w * b.x + (a.x * b.w + (a.y * b.z + -a.z * b.y)),
            a.w * b.y + (-a.x * b.z + (a.y * b.w + a.z * b.x)),
            a.w * b.z + (a.x * b.y + (-a.y * b.x + a.z * b.w)),
            a.w * b.w + (-a.x * b.x + (-a.y * b.y + -a.z * b.z)),
        )
    }
}

/// The four parts of a display's transformation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transformation {
    /// Applied last.
    pub translation: [f32; 3],
    /// Applied after the scale.
    pub left_rotation: Quaternion,
    /// The scale along each axis.
    pub scale: [f32; 3],
    /// Applied first.
    pub right_rotation: Quaternion,
}

impl Default for Transformation {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transformation {
    /// The transformation that changes nothing.
    pub const IDENTITY: Self = Self {
        translation: [0.0; 3],
        left_rotation: Quaternion::IDENTITY,
        scale: [1.0; 3],
        right_rotation: Quaternion::IDENTITY,
    };

    /// Reads either saved form; `None` for anything else.
    pub fn decode(tag: &Tag) -> Option<Self> {
        match tag {
            Tag::Compound(parts) => Some(Self {
                translation: floats(parts.get("translation")?)?,
                left_rotation: rotation(parts.get("left_rotation")?)?,
                scale: floats(parts.get("scale")?)?,
                right_rotation: rotation(parts.get("right_rotation")?)?,
            }),
            _ => floats(tag).map(|matrix| Self::from_matrix(&matrix)),
        }
    }

    /// The compound form.
    pub fn encode(&self) -> Tag {
        // A zero of either sign is saved as positive zero.
        let list = |values: &[f32]| {
            Tag::List(
                values
                    .iter()
                    .map(|&v| Tag::Float(if v == 0.0 { 0.0 } else { v }))
                    .collect(),
            )
        };
        Tag::Compound(
            Compound::new()
                .with("translation", list(&self.translation))
                .with("left_rotation", list(&self.left_rotation.to_array()))
                .with("scale", list(&self.scale))
                .with("right_rotation", list(&self.right_rotation.to_array())),
        )
    }

    /// Decomposes a row-major 4×4 affine matrix: the last element divides everything, the
    /// last column is the translation and the upper 3×3 block is `left * scale * right`.
    pub fn from_matrix(m: &[f32; 16]) -> Self {
        let factor = 1.0 / m[15];
        let block = Matrix([
            [m[0] * factor, m[1] * factor, m[2] * factor],
            [m[4] * factor, m[5] * factor, m[6] * factor],
            [m[8] * factor, m[9] * factor, m[10] * factor],
        ]);
        let (left_rotation, scale, right_rotation) = block.decompose();
        Self {
            translation: [m[3] * factor, m[7] * factor, m[11] * factor],
            left_rotation,
            scale,
            right_rotation,
        }
    }
}

/// The first `N` numbers of a collection tag holding at least `N`; other elements are skipped.
fn floats<const N: usize>(tag: &Tag) -> Option<[f32; N]> {
    let mut out = [0.0; N];
    let mut count = 0;
    let mut push = |value: f32| {
        if count < N {
            out[count] = value;
        }
        count += 1;
    };
    match tag {
        Tag::List(items) => items.iter().filter_map(Tag::to_float).for_each(&mut push),
        #[allow(clippy::cast_precision_loss, reason = "Java's float conversions")]
        Tag::ByteArray(values) => values.iter().for_each(|&v| push(f32::from(v))),
        #[allow(clippy::cast_precision_loss, reason = "Java's float conversions")]
        Tag::IntArray(values) => values.iter().for_each(|&v| push(v as f32)),
        #[allow(clippy::cast_precision_loss, reason = "Java's float conversions")]
        Tag::LongArray(values) => values.iter().for_each(|&v| push(v as f32)),
        _ => return None,
    }
    (count >= N).then_some(out)
}

/// A rotation in either saved form.
fn rotation(tag: &Tag) -> Option<Quaternion> {
    if let Tag::Compound(parts) = tag {
        let angle = parts.get("angle")?.to_float()?;
        let axis = floats(parts.get("axis")?)?;
        return Some(Quaternion::from_axis_angle(angle, axis));
    }
    let [x, y, z, w] = floats(tag)?;
    Some(Quaternion::new(x, y, z, w).normalized())
}

/// The sine, computed in double precision.
#[allow(clippy::cast_possible_truncation, reason = "rounded to float")]
fn sin_f32(angle: f32) -> f32 {
    f64::from(angle).sin() as f32
}

/// The cosine of `angle` from its sine, with the sign taken from the angle's quadrant.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "the whole turns in the angle"
)]
fn cos_from_sin(sin: f32, angle: f32) -> f32 {
    let cos = (1.0 - sin * sin).sqrt();
    let shifted = angle + FRAC_PI_2;
    let mut turned = shifted - (shifted / TAU) as i32 as f32 * TAU;
    if turned < 0.0 {
        turned += TAU;
    }
    if turned >= PI { -cos } else { cos }
}

/// The axis of a plane rotation.
#[derive(Debug, Clone, Copy)]
enum Axis {
    X,
    Y,
    Z,
}

/// A plane rotation as the sine and cosine of half its angle.
#[derive(Debug, Clone, Copy)]
struct Givens {
    sin_half: f32,
    cos_half: f32,
}

impl Givens {
    fn unnormalized(sin_half: f32, cos_half: f32) -> Self {
        let inverse = 1.0 / (sin_half * sin_half + cos_half * cos_half).sqrt();
        Self {
            sin_half: inverse * sin_half,
            cos_half: inverse * cos_half,
        }
    }

    /// The step that brings the symmetric block `[[a11, a12], [a12, a22]]` towards diagonal
    /// form, an eighth of a turn when the estimate would be too large.
    fn jacobi(a11: f32, a12: f32, a22: f32) -> Self {
        let gamma = 3.0 + 2.0 * 2.0f32.sqrt();
        let cos_half = 2.0 * (a11 - a22);
        if gamma * a12 * a12 < cos_half * cos_half {
            Self::unnormalized(a12, cos_half)
        } else {
            let half = FRAC_PI_4 / 2.0;
            let sin_half = sin_f32(half);
            Self {
                sin_half,
                cos_half: cos_from_sin(sin_half, half),
            }
        }
    }

    /// The rotation that zeroes `a2` against `a1`.
    #[allow(clippy::cast_possible_truncation, reason = "rounded to float")]
    fn qr(a1: f32, a2: f32) -> Self {
        let length = f64::from(a1).hypot(f64::from(a2)) as f32;
        let mut sin_half = if length > 1.0e-6 { a2 } else { 0.0 };
        // Not `max`: a length that is not a number must stay one.
        let floor = if length < 1.0e-6 { 1.0e-6 } else { length };
        let mut cos_half = a1.abs() + floor;
        if a1 < 0.0 {
            std::mem::swap(&mut sin_half, &mut cos_half);
        }
        Self::unnormalized(sin_half, cos_half)
    }

    fn inverse(self) -> Self {
        Self {
            sin_half: -self.sin_half,
            cos_half: self.cos_half,
        }
    }

    fn quaternion(self, axis: Axis) -> Quaternion {
        let (s, c) = (self.sin_half, self.cos_half);
        match axis {
            Axis::X => Quaternion::new(s, 0.0, 0.0, c),
            Axis::Y => Quaternion::new(0.0, s, 0.0, c),
            Axis::Z => Quaternion::new(0.0, 0.0, s, c),
        }
    }

    fn matrix(self, axis: Axis) -> Matrix {
        let cos = self.cos_half * self.cos_half - self.sin_half * self.sin_half;
        let sin = 2.0 * self.sin_half * self.cos_half;
        Matrix(match axis {
            Axis::X => [[1.0, 0.0, 0.0], [0.0, cos, -sin], [0.0, sin, cos]],
            Axis::Y => [[cos, 0.0, sin], [0.0, 1.0, 0.0], [-sin, 0.0, cos]],
            Axis::Z => [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]],
        })
    }
}

/// A 3×3 matrix, `[row][column]`.
#[derive(Debug, Clone, Copy)]
struct Matrix([[f32; 3]; 3]);

impl Matrix {
    fn transposed(self) -> Self {
        let m = self.0;
        Self(std::array::from_fn(|r| std::array::from_fn(|c| m[c][r])))
    }

    /// The product `self * other`.
    fn times(self, other: Self) -> Self {
        let (a, b) = (self.0, other.0);
        Self(std::array::from_fn(|r| {
            std::array::from_fn(|c| a[r][0] * b[0][c] + (a[r][1] * b[1][c] + a[r][2] * b[2][c]))
        }))
    }

    /// `self` times the rotation of `q`. The terms are added from the left, which rounds
    /// differently from [`times`](Self::times).
    fn rotated(self, q: Quaternion) -> Self {
        let Quaternion { x, y, z, w } = q;
        let (ww, xx, yy, zz) = (w * w, x * x, y * y, z * z);
        let (zw, xy, xz) = (z * w, x * y, x * z);
        let (yw, yz, xw) = (y * w, y * z, x * w);
        let (zw, xy, xz) = (zw + zw, xy + xy, xz + xz);
        let (yw, yz, xw) = (yw + yw, yz + yz, xw + xw);
        let r = [
            [ww + xx - zz - yy, xy - zw, yw + xz],
            [xy + zw, yy - zz + ww - xx, yz - xw],
            [xz - yw, yz + xw, zz - yy - xx + ww],
        ];
        let a = self.0;
        Self(std::array::from_fn(|row| {
            std::array::from_fn(|c| a[row][0] * r[0][c] + a[row][1] * r[1][c] + a[row][2] * r[2][c])
        }))
    }

    /// One sweep of Jacobi rotations over the three off-diagonal pairs of a symmetric
    /// matrix, gathering the rotations in `basis`.
    #[allow(clippy::manual_midpoint, reason = "the server's float operations")]
    fn jacobi_sweep(&mut self, basis: &mut Quaternion) {
        for (axis, p, q) in [(Axis::Z, 0, 1), (Axis::Y, 0, 2), (Axis::X, 1, 2)] {
            let m = self.0;
            if m[q][p] * m[q][p] + m[p][q] * m[p][q] > 1.0e-6 {
                let mut step = Givens::jacobi(m[p][p], 0.5 * (m[q][p] + m[p][q]), m[q][q]);
                if matches!(axis, Axis::Y) {
                    step = step.inverse();
                }
                *basis = basis.times(step.quaternion(axis));
                let rotation = step.matrix(axis);
                *self = rotation.transposed().times(self.times(rotation));
            }
        }
    }

    /// The singular value decomposition: `self = left * diag(scale) * right`.
    fn decompose(self) -> (Quaternion, [f32; 3], Quaternion) {
        let mut gram = self.transposed().times(self);
        let mut basis = Quaternion::IDENTITY;
        for _ in 0..5 {
            gram.jacobi_sweep(&mut basis);
        }
        let basis = basis.normalized();
        let first_is_zero = f64::from(gram.0[0][0]) < 1.0e-6;
        let second_is_zero = f64::from(gram.0[1][1]) < 1.0e-6;

        let mut rest = self.rotated(basis);
        let mut left = Quaternion::IDENTITY;
        let mut apply = |rest: &mut Self, step: Givens, axis: Axis| {
            left = left.times(step.quaternion(axis));
            *rest = step.matrix(axis).transposed().times(*rest);
        };

        let m = rest.0;
        let step = if first_is_zero {
            Givens::qr(m[1][1], -m[0][1])
        } else {
            Givens::qr(m[0][0], m[1][0])
        };
        apply(&mut rest, step, Axis::Z);

        let m = rest.0;
        let step = if first_is_zero {
            Givens::qr(m[2][2], -m[0][2])
        } else {
            Givens::qr(m[0][0], m[2][0])
        };
        apply(&mut rest, step.inverse(), Axis::Y);

        let m = rest.0;
        let step = if second_is_zero {
            Givens::qr(m[2][2], -m[1][2])
        } else {
            Givens::qr(m[1][1], m[2][1])
        };
        apply(&mut rest, step, Axis::X);

        let scale = [rest.0[0][0], rest.0[1][1], rest.0[2][2]];
        (left, scale, basis.conjugate())
    }
}

#[cfg(test)]
mod tests;
