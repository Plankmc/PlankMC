//! Static entities (M10 D41): what the stored keys show, the kinds, the block of hanging
//! entities, the teleport's writes and the stored compound kept byte for byte. The pairing
//! packets are pinned by `plank-app`'s `entities::static_view` tests.

use plank_items::ItemId;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::nbt::{Decoded, decode as decode_entity, encode as encode_entity};
use crate::entity::{EntityKind, types};

fn type_of(name: &str) -> i32 {
    types::type_id(name).unwrap()
}

fn doubles(v: [f64; 3]) -> Tag {
    Tag::List(v.iter().map(|&c| Tag::Double(c)).collect())
}

fn floats(v: [f32; 3]) -> Tag {
    Tag::List(v.iter().map(|&c| Tag::Float(c)).collect())
}

fn stored(id: &str) -> Compound {
    Compound::new()
        .with("id", id)
        .with("Pos", doubles([0.5, -60.0, 0.5]))
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
}

fn record(compound: &Compound) -> StaticEntity {
    plank_mojang::testing::install_registries().expect("official server jar");
    decode(compound).expect("a static type")
}

fn values(compound: &Compound) -> Vec<(u8, StaticValue)> {
    let name = compound.string("id").unwrap();
    record(compound).synched_values(type_of(name))
}

fn item(name: &str, count: i32) -> Compound {
    plank_mojang::testing::install_registries().expect("official server jar");
    Compound::new().with("id", name).with("count", count)
}

fn slots(entity: &StaticEntity) -> Vec<EquipmentSlot> {
    entity.equipment().iter().map(|(slot, _)| *slot).collect()
}

#[test]
fn kinds_by_class() {
    for (name, kind) in [
        ("minecraft:item_frame", StaticKind::ItemFrame),
        ("minecraft:glow_item_frame", StaticKind::GlowItemFrame),
        ("minecraft:painting", StaticKind::Painting),
        ("minecraft:armor_stand", StaticKind::ArmorStand),
        ("minecraft:end_crystal", StaticKind::EndCrystal),
        ("minecraft:leash_knot", StaticKind::LeashKnot),
        ("minecraft:cushion", StaticKind::Cushion),
    ] {
        assert_eq!(StaticKind::of_name(name), Some(kind), "{name}");
        assert_eq!(StaticKind::of_type(type_of(name)), Some(kind), "{name}");
    }
    // Boats and minecarts are live vehicle records since M11d SK-V.
    for name in [
        "minecraft:oak_boat",
        "minecraft:bamboo_chest_raft",
        "minecraft:minecart",
        "minecraft:command_block_minecart",
    ] {
        assert_eq!(StaticKind::of_name(name), None, "{name}");
    }
    for name in [
        "minecraft:item",
        "minecraft:pig",
        "minecraft:block_display",
        "minecraft:marker",
        "minecraft:interaction",
        "minecraft:mannequin",
    ] {
        assert_eq!(StaticKind::of_name(name), None, "{name}");
    }
}

/// D41 (M10 W4 capture): a frame's direction is its `Facing` (3D: north is 2, up is 1) as
/// `add_entity` data and as index 8 when it is not south; a painting's is its 2D `facing`;
/// both hang on their `block_pos`, and a painting is tracked at its block's corner.
#[test]
fn frames_paintings_direction_data() {
    let frame = stored("minecraft:item_frame")
        .with("Facing", 2_i8)
        .with("block_pos", Tag::IntArray(vec![2, -60, 7]));
    let entity = record(&frame);
    assert_eq!(entity.spawn_data(), 2);
    assert_eq!(entity.block_pos(), Some(BlockPos::new(2, -60, 7)));
    assert_eq!(values(&frame), [(8, StaticValue::Direction(2))]);
    // Tracked at its centre; turned to face north.
    assert_eq!(
        entity.tracking_pos(Vec3::new(2.5, -59.5, 7.5)),
        Vec3::new(2.5, -59.5, 7.96875)
    );
    assert_eq!(entity.rotation(0.0, 0.0), (180.0, 0.0));
    let up = stored("minecraft:glow_item_frame").with("Facing", 1_i8);
    assert_eq!(record(&up).spawn_data(), 1);
    assert_eq!(record(&up).rotation(30.0, 0.0), (0.0, -90.0));
    // A summoned frame (no block key) hangs on the block containing its position.
    assert_eq!(record(&up).block_pos(), Some(BlockPos::new(0, -60, 0)));
    assert_eq!(values(&up), [(8, StaticValue::Direction(1))]);
    // South is the default: nothing to send.
    let south = stored("minecraft:item_frame").with("Facing", 3_i8);
    assert!(values(&south).is_empty());
    // The older block keys.
    let old = stored("minecraft:item_frame")
        .with("TileX", 1_i32)
        .with("TileY", 2_i32)
        .with("TileZ", 3_i32);
    assert_eq!(record(&old).block_pos(), Some(BlockPos::new(1, 2, 3)));

    // A painting facing north (2D 2), kebab (registry id 24: the holder sends 25).
    let painting = stored("minecraft:painting")
        .with("facing", 2_i8)
        .with("variant", "minecraft:kebab")
        .with("block_pos", Tag::IntArray(vec![0, -59, 7]));
    let entity = record(&painting);
    assert_eq!(entity.spawn_data(), 2);
    assert_eq!(
        values(&painting),
        [
            (8, StaticValue::Direction(2)),
            (9, StaticValue::PaintingVariant(24))
        ]
    );
    assert_eq!(
        entity.tracking_pos(Vec3::new(0.5, -58.5, 7.96875)),
        Vec3::new(0.0, -59.0, 7.0)
    );
    // West (2D 1 → 3D 4); alban is the default variant, an unknown one is not sent.
    let west = stored("minecraft:painting")
        .with("facing", 1_i8)
        .with("variant", "alban");
    assert_eq!(values(&west), [(8, StaticValue::Direction(4))]);
    let unknown = stored("minecraft:painting")
        .with("facing", 0_i8)
        .with("variant", "minecraft:nothing");
    assert!(values(&unknown).is_empty());
}

/// D41: a frame shows one of its item and its rotation modulo 8; `Invisible` and `Glowing`
/// set the shared flags.
#[test]
fn frame_item_and_rotation() {
    let frame = stored("minecraft:item_frame")
        .with("Facing", 3_i8)
        .with("Item", item("minecraft:diamond", 5))
        .with("ItemRotation", 11_i8)
        .with("Invisible", true)
        .with("Glowing", 1_i8);
    let diamond = ItemStack::of(ItemId::from_name("minecraft:diamond").unwrap(), 1);
    assert_eq!(
        values(&frame),
        [
            (0, StaticValue::Byte(0x20 | 0x40)),
            (9, StaticValue::Item(diamond)),
            (10, StaticValue::Int(3)),
        ]
    );
    // A boat does not read `Invisible` (it is a vehicle record now): the frame above does.
    let crystal = stored("minecraft:end_crystal").with("Invisible", true);
    assert!(values(&crystal).is_empty());
}

/// A frame's stored item follows the running version: a 26.4-only item is not decoded by a
/// 26.3 session (the frame shows nothing, as official 26.3 does) while the stored compound
/// still keeps the item; 26.4 shows it.
#[test]
fn item_frame_item_follows_the_running_version() {
    let frame = stored("minecraft:item_frame")
        .with("Facing", 3_i8)
        .with("Item", item("minecraft:ice_ball", 1));
    let ice_ball = ItemStack::of(ItemId::from_name("minecraft:ice_ball").unwrap(), 1);
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        let entity = record(&frame);
        assert!(entity.frame_item().is_empty());
        assert!(
            values(&frame).is_empty(),
            "no item is sent to a 26.3 client"
        );
        assert_eq!(entity.raw.get("Item"), frame.get("Item"));
    });
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let entity = record(&frame);
        assert_eq!(entity.frame_item(), ice_ball);
        assert_eq!(values(&frame), [(9, StaticValue::Item(ice_ball))]);
    });
}

/// D41 (M10 W4 capture): an armor stand's client flags (small, arms, no base plate = 13),
/// the poses that differ from the defaults, the health (the maximum when missing), the name
/// and its visibility; its equipment in slot order and its attributes with the equipment's
/// modifiers.
#[test]
fn armor_stand_flags_poses_equipment() {
    let stand_type = type_of("minecraft:armor_stand");
    let stand = stored("minecraft:armor_stand")
        .with("ShowArms", true)
        .with("Small", true)
        .with("NoBasePlate", true)
        .with("Glowing", true)
        .with("CustomName", "Stan")
        .with("CustomNameVisible", true)
        .with(
            "Pose",
            Compound::new()
                .with("Head", floats([10.0, 20.0, 30.0]))
                .with("LeftArm", floats([-10.0, 0.0, -10.0])),
        )
        .with(
            "equipment",
            Compound::new()
                .with("head", item("minecraft:diamond_helmet", 1))
                .with("mainhand", item("minecraft:stick", 1)),
        );
    assert_eq!(
        values(&stand),
        [
            (0, StaticValue::Byte(0x40)),
            (
                2,
                StaticValue::OptionalComponent(Tag::String("Stan".into()))
            ),
            (3, StaticValue::Boolean(true)),
            (9, StaticValue::Float(20.0)),
            (15, StaticValue::Byte(13)),
            (16, StaticValue::Rotations([10.0, 20.0, 30.0])),
        ]
    );
    let entity = record(&stand);
    assert_eq!(
        slots(&entity),
        [EquipmentSlot::Mainhand, EquipmentSlot::Head]
    );
    assert_eq!(
        entity.equipment()[1].1.item().name(),
        "minecraft:diamond_helmet"
    );
    let map = entity.attributes(stand_type).unwrap();
    let syncable: Vec<&str> = map
        .syncable_instances()
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert_eq!(syncable, ["minecraft:armor", "minecraft:armor_toughness"]);
    // A plain stand: its health only, no equipment, no syncable instance.
    let plain = stored("minecraft:armor_stand");
    assert_eq!(values(&plain), [(9, StaticValue::Float(20.0))]);
    let entity = record(&plain);
    assert!(entity.equipment().is_empty());
    let map = entity.attributes(stand_type).unwrap();
    assert!(map.syncable_instances().is_empty());
    // A saved health is clamped to the maximum; the older equipment lists.
    let old = stored("minecraft:armor_stand")
        .with("Health", 50.0_f32)
        .with("Marker", true)
        .with(
            "ArmorItems",
            Tag::List(vec![
                Tag::Compound(item("minecraft:iron_boots", 1)),
                Tag::Compound(Compound::new()),
                Tag::Compound(Compound::new()),
                Tag::Compound(Compound::new()),
            ]),
        )
        .with(
            "HandItems",
            Tag::List(vec![
                Tag::Compound(Compound::new()),
                Tag::Compound(item("minecraft:shield", 1)),
            ]),
        );
    assert_eq!(
        values(&old),
        [(9, StaticValue::Float(20.0)), (15, StaticValue::Byte(0x10))]
    );
    assert_eq!(
        slots(&record(&old)),
        [EquipmentSlot::Offhand, EquipmentSlot::Feet]
    );
}

/// `BlockPos.CODEC` reads any list of three numbers, not only an int array (26.3 and 26.4):
/// a command writes `beam_target:[0,128,0]` as a list.
#[test]
fn end_crystal_beam_given_as_a_list() {
    for list in [
        Tag::List(vec![Tag::Int(0), Tag::Int(128), Tag::Int(0)]),
        Tag::List(vec![
            Tag::Double(-0.5),
            Tag::Double(128.0),
            Tag::Double(0.0),
        ]),
        Tag::ByteArray(vec![0, 127, 0]),
    ] {
        let y = if matches!(list, Tag::ByteArray(_)) {
            127
        } else {
            128
        };
        let crystal = stored("minecraft:end_crystal").with("beam_target", list.clone());
        assert_eq!(
            values(&crystal)[0],
            (
                8,
                StaticValue::OptionalBlockPos(Some(BlockPos::new(0, y, 0)))
            ),
            "{list:?}"
        );
    }
}

/// D41: an end crystal's beam target (`beam_target`, or the older `BeamTarget`) and bottom.
#[test]
fn end_crystal_beam() {
    let crystal = stored("minecraft:end_crystal")
        .with("beam_target", Tag::IntArray(vec![1, 2, 3]))
        .with("ShowBottom", false);
    assert_eq!(
        values(&crystal),
        [
            (
                8,
                StaticValue::OptionalBlockPos(Some(BlockPos::new(1, 2, 3)))
            ),
            (9, StaticValue::Boolean(false)),
        ]
    );
    let old = stored("minecraft:end_crystal").with(
        "BeamTarget",
        Compound::new()
            .with("X", 4_i32)
            .with("Y", 5_i32)
            .with("Z", 6_i32),
    );
    assert_eq!(
        values(&old),
        [(
            8,
            StaticValue::OptionalBlockPos(Some(BlockPos::new(4, 5, 6)))
        )]
    );
    assert!(values(&stored("minecraft:end_crystal")).is_empty());
}

/// D41 (M10 W4 capture): a leash knot hangs on its fence (its block, data 0), is tracked at
/// the block's centre 0.375 up and shows nothing else.
#[test]
fn leash_knot_pair() {
    let knot = stored("minecraft:leash_knot").with("block_pos", Tag::IntArray(vec![6, -60, 4]));
    let entity = record(&knot);
    assert_eq!(entity.spawn_data(), 0);
    assert_eq!(entity.block_pos(), Some(BlockPos::new(6, -60, 4)));
    assert!(values(&knot).is_empty());
    assert_eq!(
        entity.tracking_pos(Vec3::new(6.0, -60.0, 4.0)),
        Vec3::new(6.5, -59.625, 4.5)
    );
}

/// D41: a type that is neither static nor simulated stays opaque.
#[test]
fn other_types_stay_opaque() {
    // A living entity that is no mob: every mob type has a species now.
    let compound = stored("minecraft:mannequin");
    assert!(decode(&compound).is_none());
    assert!(matches!(decode_entity(&compound), Decoded::Opaque(_)));
}

/// D41, D9: a static record is saved with the live common keys (`Entity.save`) over its
/// stored kind keys, which stay as stored (odd key order, mixed numeric types, keys Plank does
/// not own); a teleport rewrites only the moved keys, in place.
#[test]
fn static_saved_byte_for_byte() {
    let stand = Compound::new()
        .with("Motion", Tag::List(vec![Tag::Double(0.0); 3]))
        .with("Health", 20.0_f32)
        .with("id", "minecraft:armor_stand")
        .with(
            "Pos",
            Tag::List(vec![Tag::Float(1.5), Tag::Float(65.0), Tag::Float(0.5)]),
        )
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(45.0), Tag::Float(0.0)]),
        )
        .with("Invisible", 1_i8)
        .with("Paper.SpawnReason", "DEFAULT")
        .with("UUID", Tag::IntArray(vec![5, 6, 7, 8]));
    let Decoded::Record(entity) = decode_entity(&stand) else {
        panic!("a record");
    };
    assert!(matches!(entity.kind, EntityKind::Static(_)));
    assert_eq!(entity.base.uuid, 0x0000_0005_0000_0006_0000_0007_0000_0008);
    let saved = encode_entity(&entity).unwrap();
    // The stand's own keys and the keys Plank does not own are the stored ones, untouched.
    for key in ["Health", "Invisible", "Paper.SpawnReason"] {
        assert_eq!(saved.get(key), stand.get(key), "{key}");
    }
    // The common keys are the live entity's, in the official form (doubles for Pos, floats
    // for Rotation).
    assert_eq!(saved.string("id"), Some("minecraft:armor_stand"));
    assert_eq!(saved.numbers("Pos"), Some(vec![1.5, 65.0, 0.5]));
    assert_eq!(saved.numbers("Rotation"), Some(vec![45.0, 0.0]));
    assert_eq!(
        saved.int_array("UUID"),
        Some(&[5, 6, 7, 8][..]),
        "the live UUID"
    );

    // A teleported frame: the block follows the destination, the offset in the block stays,
    // and only the moved keys change (in place, new ones appended).
    let frame = stored("minecraft:item_frame")
        .with("Facing", 2_i8)
        .with("block_pos", Tag::IntArray(vec![2, -60, 7]))
        .with("Paper.Origin", doubles([0.0; 3]));
    let Decoded::Record(mut entity) = decode_entity(&frame) else {
        panic!("a record");
    };
    let current = Vec3::new(2.5, -59.5, 7.96875);
    entity.base.pos = current;
    let EntityKind::Static(record) = &mut entity.kind else {
        panic!("static");
    };
    let (pos, block) = record.teleport_target(current, Vec3::new(10.5, -59.0, 3.5));
    assert_eq!(block, Some(BlockPos::new(10, -59, 3)));
    assert_eq!(pos, Vec3::new(10.5, -58.5, 3.96875));
    entity.base.pos = pos;
    entity.base.on_ground = true;
    record.write_base(&entity.base, block);
    let keys: Vec<&str> = record.raw.iter().map(|(k, _)| k).collect();
    assert_eq!(
        keys,
        [
            "id",
            "Pos",
            "UUID",
            "Facing",
            "block_pos",
            "Paper.Origin",
            "Motion",
            "Rotation",
            "OnGround"
        ]
    );
    assert_eq!(record.raw.numbers("Pos").unwrap(), [10.5, -58.5, 3.96875]);
    assert_eq!(record.raw.int_array("block_pos"), Some(&[10, -59, 3][..]));
    assert_eq!(record.block_pos(), Some(BlockPos::new(10, -59, 3)));
    // A boat goes where it is sent.
    let crystal = super::decode(&stored("minecraft:end_crystal")).unwrap();
    assert_eq!(
        crystal.teleport_target(Vec3::new(0.5, -60.0, 0.5), Vec3::new(3.25, -59.0, 1.0)),
        (Vec3::new(3.25, -59.0, 1.0), None)
    );
}

/// A stand's save is written from the live record (`ArmorStand.addAdditionalSaveData` reads
/// the live pose, flags, equipment and disabled slots; `Entity.save` the common keys), so a
/// change after the load survives the round trip.
#[test]
fn armor_stand_round_trip_keeps_pose_flags_equipment_disabled_slots() {
    let stand = stored("minecraft:armor_stand")
        .with(
            "Pose",
            Compound::new().with("Head", floats([10.0, 20.0, 30.0])),
        )
        .with("Small", true)
        .with("ShowArms", true)
        .with("NoBasePlate", true)
        .with("Marker", true)
        .with("DisabledSlots", 0x0001_0002_i32)
        .with(
            "equipment",
            Compound::new().with("head", item("minecraft:diamond_helmet", 1)),
        );
    let Decoded::Record(mut entity) = decode_entity(&stand) else {
        panic!("a stand record");
    };
    // Changes after the load, in the live fields the entity owns.
    entity.base.pos = Vec3::new(1.5, -59.0, 2.5);
    entity.base.motion = Vec3::new(0.0, -0.0784, 0.0);
    entity.base.yaw = 90.0;
    entity.base.pitch = 10.0;
    entity.base.tags = vec!["live".to_owned()];
    entity.base.custom_name = Some(Tag::String("Stan".into()));
    entity.base.glowing = true;
    entity.base.remaining_fire_ticks = 40;
    // A save and a load again.
    let saved = encode_entity(&entity).unwrap();
    let Decoded::Record(back) = decode_entity(&saved) else {
        panic!("the saved stand loads");
    };
    let EntityKind::Static(stored) = &back.kind else {
        panic!("a static record");
    };
    // Pose, flags, equipment and disabled slots are kept.
    assert_eq!(
        stored
            .raw
            .compound("Pose")
            .and_then(|pose| pose.numbers("Head")),
        Some(vec![10.0, 20.0, 30.0])
    );
    assert_eq!(stored.raw.boolean("Small"), Some(true));
    assert_eq!(stored.raw.boolean("ShowArms"), Some(true));
    assert_eq!(stored.raw.boolean("NoBasePlate"), Some(true));
    assert_eq!(stored.raw.boolean("Marker"), Some(true));
    assert_eq!(stored.raw.int("DisabledSlots"), Some(0x0001_0002));
    assert_eq!(
        stored
            .equipment()
            .first()
            .map(|(slot, stack)| (*slot, stack.item().name())),
        Some((EquipmentSlot::Head, "minecraft:diamond_helmet"))
    );
    // And the live common fields are the ones written, not the load's.
    assert_eq!(back.base.pos, Vec3::new(1.5, -59.0, 2.5));
    assert_eq!(back.base.motion, Vec3::new(0.0, -0.0784, 0.0));
    assert_eq!((back.base.yaw, back.base.pitch), (90.0, 10.0));
    assert_eq!(back.base.tags, ["live"]);
    assert_eq!(back.base.custom_name, Some(Tag::String("Stan".into())));
    assert!(back.base.glowing);
    assert_eq!(back.base.remaining_fire_ticks, 40);
}

#[test]
fn painting_sizes_follow_both_version_data_sets() {
    use plank_data::{GameVersion, game_data};
    plank_mojang::testing::install_registries().expect("official server jar");

    let count = game_data::with_version(GameVersion::V26_3, || {
        plank_data::registry::registry_data("minecraft:painting_variant")
            .unwrap()
            .len()
    });
    let sizes = [GameVersion::V26_3, GameVersion::V26_4].map(|version| {
        game_data::with_version(version, || {
            (0..i32::try_from(count).unwrap())
                .map(painting_variant_size)
                .collect::<Vec<_>>()
        })
    });
    assert_eq!(sizes[0], sizes[1]);
    assert!(
        sizes[0]
            .iter()
            .any(|&(width, height)| width > 1 || height > 1)
    );
}
