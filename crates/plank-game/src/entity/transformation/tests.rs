use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

use plank_nbt::{Compound, Tag};

use super::{Matrix, Quaternion, Transformation};

fn list(values: &[f32]) -> Tag {
    Tag::List(values.iter().copied().map(Tag::Float).collect())
}

fn parts(translation: Tag, left: Tag, scale: Tag, right: Tag) -> Tag {
    Tag::Compound(
        Compound::new()
            .with("translation", translation)
            .with("left_rotation", left)
            .with("scale", scale)
            .with("right_rotation", right),
    )
}

fn identity_parts() -> [Tag; 4] {
    [
        list(&[0.0, 0.0, 0.0]),
        list(&[0.0, 0.0, 0.0, 1.0]),
        list(&[1.0, 1.0, 1.0]),
        list(&[0.0, 0.0, 0.0, 1.0]),
    ]
}

fn close(a: &[f32], b: &[f32], tolerance: f32) {
    assert!(
        a.iter().zip(b).all(|(a, b)| (a - b).abs() <= tolerance),
        "{a:?} != {b:?}"
    );
}

/// The row-major 4×4 matrix the four parts stand for.
fn compose(t: &Transformation) -> [f32; 16] {
    let identity = Matrix([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    let mut scale = identity;
    for (i, row) in scale.0.iter_mut().enumerate() {
        row[i] = t.scale[i];
    }
    let block = identity
        .rotated(t.left_rotation)
        .times(scale)
        .rotated(t.right_rotation)
        .0;
    let mut out = [0.0; 16];
    for r in 0..3 {
        out[r * 4..r * 4 + 3].copy_from_slice(&block[r]);
        out[r * 4 + 3] = t.translation[r];
    }
    out[15] = 1.0;
    out
}

#[test]
fn the_compound_form_is_kept_as_given_with_rotations_normalised() {
    let tag = parts(
        list(&[1.0, -2.0, 3.0]),
        list(&[0.0, 0.0, 2.0, 2.0]),
        list(&[0.0, -1.0, 5.0]),
        list(&[3.0, 0.0, 0.0, 0.0]),
    );
    let t = Transformation::decode(&tag).unwrap();
    assert_eq!(t.translation, [1.0, -2.0, 3.0]);
    assert_eq!(t.scale, [0.0, -1.0, 5.0]);
    close(
        &t.left_rotation.to_array(),
        &[0.0, 0.0, FRAC_1_SQRT_2, FRAC_1_SQRT_2],
        1.0e-7,
    );
    assert_eq!(t.right_rotation, Quaternion::new(1.0, 0.0, 0.0, 0.0));
    // Saved rotations are normalised again on the next read, which may move the last bit.
    let again = Transformation::decode(&t.encode()).unwrap();
    assert_eq!((again.translation, again.scale), (t.translation, t.scale));
    close(
        &again.left_rotation.to_array(),
        &t.left_rotation.to_array(),
        1.0e-7,
    );
    assert_eq!(again.right_rotation, t.right_rotation);
}

#[test]
fn every_part_of_the_compound_form_is_required() {
    let complete = Transformation::IDENTITY.encode();
    for key in ["translation", "left_rotation", "scale", "right_rotation"] {
        let mut missing = complete.as_compound().unwrap().clone();
        missing.remove(key);
        assert_eq!(
            Transformation::decode(&Tag::Compound(missing)),
            None,
            "{key}"
        );
    }
    let [translation, left, _, right] = identity_parts();
    for bad in [list(&[1.0, 1.0]), Tag::String("x".into()), Tag::Int(1)] {
        let tag = parts(translation.clone(), left.clone(), bad, right.clone());
        assert_eq!(Transformation::decode(&tag), None);
    }
    for bad in [
        Tag::Int(3),
        Tag::String("identity".into()),
        list(&[1.0; 15]),
    ] {
        assert_eq!(Transformation::decode(&bad), None);
    }
}

#[test]
fn a_vector_takes_any_numbers_and_ignores_extra_ones() {
    let [_, left, _, right] = identity_parts();
    let tag = parts(
        Tag::IntArray(vec![1, 2, 3, 4]),
        left,
        Tag::List(vec![
            Tag::Byte(2),
            Tag::String("skipped".into()),
            Tag::Double(3.0),
            Tag::Long(4),
        ]),
        right,
    );
    let t = Transformation::decode(&tag).unwrap();
    assert_eq!(t.translation, [1.0, 2.0, 3.0]);
    assert_eq!(t.scale, [2.0, 3.0, 4.0]);
}

#[test]
fn an_axis_angle_rotation_wraps_the_angle_and_keeps_the_axis() {
    let axis_angle = |angle: f32, axis: [f32; 3]| {
        let [translation, _, scale, right] = identity_parts();
        let left = Tag::Compound(
            Compound::new()
                .with("angle", angle)
                .with("axis", list(&axis)),
        );
        Transformation::decode(&parts(translation, left, scale, right))
            .unwrap()
            .left_rotation
            .to_array()
    };
    let quarter = [0.0, FRAC_1_SQRT_2, 0.0, FRAC_1_SQRT_2];
    close(&axis_angle(FRAC_PI_2, [0.0, 1.0, 0.0]), &quarter, 1.0e-6);
    close(
        &axis_angle(FRAC_PI_2 + TAU, [0.0, 1.0, 0.0]),
        &quarter,
        1.0e-6,
    );
    close(
        &axis_angle(FRAC_PI_2 - TAU, [0.0, 1.0, 0.0]),
        &quarter,
        1.0e-6,
    );
    // Three quarters of a turn: the cosine of the half angle is negative.
    close(
        &axis_angle(-FRAC_PI_2, [0.0, 1.0, 0.0]),
        &[0.0, FRAC_1_SQRT_2, 0.0, -FRAC_1_SQRT_2],
        1.0e-6,
    );
    // The axis is not normalised.
    close(
        &axis_angle(PI, [0.0, 0.0, 2.0]),
        &[0.0, 0.0, 2.0, 0.0],
        1.0e-6,
    );
}

#[test]
fn a_scaled_and_translated_matrix_has_no_rotation() {
    let t = Transformation::decode(&list(&[
        2.0, 0.0, 0.0, 5.0, //
        0.0, 3.0, 0.0, 6.0, //
        0.0, 0.0, 4.0, 7.0, //
        0.0, 0.0, 0.0, 1.0,
    ]))
    .unwrap();
    assert_eq!(t.translation, [5.0, 6.0, 7.0]);
    assert_eq!(t.scale, [2.0, 3.0, 4.0]);
    assert_eq!(t.left_rotation, Quaternion::IDENTITY);
    // The right rotation is a conjugate, so its zeros are negative on the wire; they are
    // saved as positive zeros.
    assert_eq!(t.right_rotation, Quaternion::IDENTITY);
    assert!(t.right_rotation.x.is_sign_negative());
    let saved = t.encode();
    let right = saved.as_compound().unwrap().list("right_rotation").unwrap();
    assert!(
        right[..3]
            .iter()
            .all(|v| v.to_float().is_some_and(|v| v.to_bits() == 0))
    );
}

#[test]
fn the_last_element_divides_the_whole_matrix() {
    let t = Transformation::from_matrix(&[
        4.0, 0.0, 0.0, 2.0, //
        0.0, 4.0, 0.0, 4.0, //
        0.0, 0.0, 4.0, 6.0, //
        0.0, 0.0, 0.0, 2.0,
    ]);
    assert_eq!(t.translation, [1.0, 2.0, 3.0]);
    assert_eq!(t.scale, [2.0, 2.0, 2.0]);
}

#[test]
fn decomposed_parts_compose_back_to_the_matrix() {
    let (s, c) = 0.7f32.sin_cos();
    let matrices: [[f32; 16]; 6] = [
        // Rotation about z times a scale.
        [
            2.0 * c,
            -3.0 * s,
            0.0,
            1.0,
            2.0 * s,
            3.0 * c,
            0.0,
            0.0,
            0.0,
            0.0,
            4.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
        ],
        // Shear.
        [
            1.0, 0.5, 0.25, 0.0, 0.0, 1.0, 0.75, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        // A mirror image: the determinant is negative.
        [
            1.0, 0.0, 0.0, 0.0, 0.0, -2.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        // A zero first column.
        [
            0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 0.0, 0.0, 3.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        // A zero second column.
        [
            1.0, 0.0, 2.0, 0.0, 3.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ],
        // A general matrix.
        [
            0.3, -1.2, 0.8, 9.0, 2.1, 0.4, -0.5, -8.0, -0.7, 1.1, 1.9, 7.0, 0.0, 0.0, 0.0, 1.0,
        ],
    ];
    for matrix in matrices {
        let t = Transformation::from_matrix(&matrix);
        close(&compose(&t), &matrix, 2.0e-3);
        for q in [t.left_rotation, t.right_rotation] {
            let length: f32 = q.to_array().iter().map(|v| v * v).sum();
            assert!((length - 1.0).abs() < 1.0e-4, "{q:?} for {matrix:?}");
        }
    }
}

#[test]
fn a_zero_matrix_decomposes_to_a_zero_scale() {
    let mut matrix = [0.0; 16];
    matrix[15] = 1.0;
    let t = Transformation::from_matrix(&matrix);
    assert_eq!(t.scale, [0.0; 3]);
    assert_eq!(t.left_rotation, Quaternion::IDENTITY);
    assert_eq!(t.right_rotation, Quaternion::IDENTITY);
}
