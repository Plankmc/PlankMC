//! An armor stand's box: the official default dimensions (marker, small, type) scaled by
//! `LivingEntity.getDimensions`'s `getScale` (the `minecraft:scale` attribute).

use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::{apply_dimensions, eye_height};
use crate::entity::EntityBase;
use crate::entity::static_entity::{StaticEntity, decode};

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(name).unwrap()
}

/// A stored stand with `extra` keys.
fn stand(extra: &[(&str, Tag)]) -> StaticEntity {
    let mut raw = Compound::new()
        .with("id", "minecraft:armor_stand")
        .with(
            "Pos",
            Tag::List(vec![Tag::Double(0.5), Tag::Double(-60.0), Tag::Double(0.5)]),
        )
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
    for (key, value) in extra {
        raw.insert(*key, value.clone());
    }
    decode(&raw).expect("an armor stand")
}

fn scaled(extra: &[(&str, Tag)]) -> (f32, f32) {
    let stored = stand(extra);
    let mut base = EntityBase::new(
        1,
        0,
        type_of("minecraft:armor_stand"),
        Vec3::new(0.5, -60.0, 0.5),
        0.5,
        1.975,
    );
    apply_dimensions(&mut base, &stored);
    (base.width, base.height)
}

fn scale(base: f64) -> (&'static str, Tag) {
    (
        "attributes",
        Tag::List(vec![Tag::Compound(
            Compound::new()
                .with("id", "minecraft:scale")
                .with("base", base),
        )]),
    )
}

/// `LivingEntity.getDimensions` = `getDefaultDimensions` scaled by `getScale`: the type's
/// box, half when small (the official `BABY_DIMENSIONS`), nothing for a marker, all times the
/// scale attribute (clamped to the official 0.0625..=16).
#[test]
fn the_box_is_the_default_dimensions_times_the_scale_attribute() {
    // No attributes: scale 1.
    assert_eq!(scaled(&[]), (0.5, 1.975));
    assert_eq!(scaled(&[scale(2.0)]), (1.0, 3.95));
    // Small: the type's box at half, scaled.
    assert_eq!(scaled(&[("Small", Tag::Byte(1)), scale(2.0)]), (0.5, 1.975));
    // A marker is fixed at nothing, whatever the scale.
    assert_eq!(scaled(&[("Marker", Tag::Byte(1)), scale(2.0)]), (0.0, 0.0));
    // The definition clamps the value.
    let (width, height) = scaled(&[scale(100.0)]);
    assert_eq!(width, 0.5 * 16.0);
    assert_eq!(height, 1.975 * 16.0);
    let (width, height) = scaled(&[scale(0.0)]);
    assert_eq!(width, 0.5 * 0.0625);
    assert_eq!(height, 1.975 * 0.0625);
}

/// The stand's eye height follows the same dimensions: the type's 1.7775, a small
/// stand's 0.9875, a marker's fixed 0, each (but the marker's) times the scale.
#[test]
fn the_eye_height_is_the_default_dimensions_eye_times_the_scale() {
    let type_id = type_of("minecraft:armor_stand");
    assert_eq!(eye_height(&stand(&[]), type_id), 1.7775);
    assert_eq!(eye_height(&stand(&[scale(2.0)]), type_id), 1.7775 * 2.0);
    assert_eq!(
        eye_height(&stand(&[("Small", Tag::Byte(1))]), type_id),
        0.9875
    );
    assert_eq!(
        eye_height(&stand(&[("Small", Tag::Byte(1)), scale(2.0)]), type_id),
        0.9875 * 2.0
    );
    assert_eq!(
        eye_height(&stand(&[("Marker", Tag::Byte(1)), scale(2.0)]), type_id),
        0.0,
        "a marker's fixed dimensions ignore the scale"
    );
}
