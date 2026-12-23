//! An armor stand's box: the official default dimensions (marker, small, type) scaled by
//! `LivingEntity.getDimensions`'s `getScale` (the `minecraft:scale` attribute).

use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::{apply_dimensions, eye_height, tick};
use crate::entity::static_entity::{StaticEntity, decode};
use crate::entity::vehicle::minecart;
use crate::entity::vehicle::record::MinecartKind;
use crate::entity::{Entity, EntityBase, EntityKind};
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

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

/// A stand on a stone floor and a minecart of `kind` `offset` blocks east of it.
fn stand_beside_cart(
    extra: &[(&str, Tag)],
    no_gravity: bool,
    kind: MinecartKind,
    offset: f64,
) -> (MemoryWorld, i32, i32) {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let id = world.context().entity_ids.next();
    let stored = stand(extra);
    let mut base = EntityBase::new(
        id,
        u128::from(id.unsigned_abs()),
        type_of("minecraft:armor_stand"),
        Vec3::new(0.5, 64.0, 0.5),
        0.5,
        1.975,
    );
    base.no_gravity = no_gravity;
    apply_dimensions(&mut base, &stored);
    world.context().entities.add(Entity {
        base,
        kind: EntityKind::Static(stored),
    });
    let cart = minecart::spawn(
        &mut world,
        kind,
        Vec3::new(0.5 + offset, 64.0, 0.5),
        Vec3::default(),
    )
    .unwrap();
    (world, id, cart)
}

fn motion_of(world: &MemoryWorld, id: i32) -> Vec3 {
    world.context_ref().entities.get(id).unwrap().base.motion
}

#[test]
fn a_stand_pushes_the_rideable_cart_it_stands_in() {
    let (mut world, id, cart) = stand_beside_cart(&[], false, MinecartKind::Rideable, 0.3);
    tick(&mut world, id);
    let shove = f64::from(0.1_f32) * 0.5;
    let pushed = motion_of(&world, cart);
    assert!((pushed.x - shove).abs() < 1.0e-12, "{}", pushed.x);
    assert_eq!(pushed.z, 0.0);
    let back = motion_of(&world, id);
    assert!((back.x + shove / 4.0).abs() < 1.0e-12, "{}", back.x);
}

#[test]
fn a_stand_leaves_other_carts_and_distant_ones_alone() {
    // The control: each case below differs from it in one thing.
    let (mut world, id, cart) = stand_beside_cart(&[], false, MinecartKind::Rideable, 0.3);
    tick(&mut world, id);
    assert!(motion_of(&world, cart).x > 0.0);
    assert!(motion_of(&world, id).x < 0.0);
    for (extra, no_gravity, kind, offset) in [
        (None, false, MinecartKind::Chest, 0.3),
        (Some("Marker"), false, MinecartKind::Rideable, 0.3),
        (None, true, MinecartKind::Rideable, 0.3),
        (None, false, MinecartKind::Rideable, 0.5),
    ] {
        let extra: Vec<(&str, Tag)> = extra.map(|key| (key, Tag::Byte(1))).into_iter().collect();
        let (mut world, id, cart) = stand_beside_cart(&extra, no_gravity, kind, offset);
        tick(&mut world, id);
        assert_eq!(motion_of(&world, cart).x, 0.0, "{kind:?} {offset}");
        assert_eq!(motion_of(&world, id).x, 0.0, "{kind:?} {offset}");
    }
}
