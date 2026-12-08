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
    decode(compound).expect("a static type")
}

fn values(compound: &Compound) -> Vec<(u8, StaticValue)> {
    let name = compound.string("id").unwrap();
    record(compound).synched_values(type_of(name))
}

fn item(name: &str, count: i32) -> Compound {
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
        ("minecraft:minecart", StaticKind::Minecart),
        ("minecraft:command_block_minecart", StaticKind::Minecart),
        ("minecraft:oak_boat", StaticKind::Boat),
        ("minecraft:bamboo_chest_raft", StaticKind::Boat),
        ("minecraft:end_crystal", StaticKind::EndCrystal),
        ("minecraft:leash_knot", StaticKind::LeashKnot),
    ] {
        assert_eq!(StaticKind::of_name(name), Some(kind), "{name}");
        assert_eq!(StaticKind::of_type(type_of(name)), Some(kind), "{name}");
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
    // A boat does not read `Invisible`.
    let boat = stored("minecraft:oak_boat").with("Invisible", true);
    assert!(values(&boat).is_empty());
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

/// D41 (M10 W4 capture): a minecart's custom display block (a block state string: Paper
/// ignores a `{Name}` compound) and offset; a command block minecart's command; a furnace
/// minecart's fuel flag comes from its tick (never shown).
#[test]
fn minecart_display_block() {
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let cart = stored("minecraft:minecart")
        .with("DisplayState", "minecraft:stone")
        .with("DisplayOffset", 3_i32);
    assert_eq!(
        values(&cart),
        [
            (11, StaticValue::OptionalBlockState(Some(stone))),
            (12, StaticValue::Int(3))
        ]
    );
    let furnace = nbt::parse_state("minecraft:furnace[facing=east,lit=true]").unwrap();
    let cart = stored("minecraft:minecart")
        .with("DisplayState", "minecraft:furnace[facing=east,lit=true]");
    assert_eq!(
        values(&cart),
        [(11, StaticValue::OptionalBlockState(Some(furnace)))]
    );
    // The capture's summon: the compound is ignored, the offset is shown.
    let cart = stored("minecraft:minecart")
        .with(
            "DisplayState",
            Compound::new().with("Name", "minecraft:stone"),
        )
        .with("DisplayOffset", 3_i32);
    assert_eq!(values(&cart), [(12, StaticValue::Int(3))]);
    // The offset only differs from the type's own default (6 for a furnace minecart).
    let fuelled = stored("minecraft:furnace_minecart")
        .with("Fuel", 100_i16)
        .with("DisplayOffset", 6_i32);
    assert!(values(&fuelled).is_empty());
    let command = stored("minecraft:command_block_minecart").with("Command", "say hi");
    assert_eq!(
        values(&command),
        [(13, StaticValue::String("say hi".into()))]
    );
    assert!(values(&stored("minecraft:chest_minecart")).is_empty());
}

/// D41: boats, chest boats and rafts show their common keys only (bubble time and damage at
/// their defaults); a named boat shows its name.
#[test]
fn boat_and_chest_boat_pair() {
    for name in [
        "minecraft:oak_boat",
        "minecraft:oak_chest_boat",
        "minecraft:bamboo_raft",
    ] {
        let boat = stored(name).with("Items", Tag::List(Vec::new()));
        assert!(values(&boat).is_empty(), "{name}");
        assert_eq!(record(&boat).spawn_data(), 0);
        assert_eq!(record(&boat).block_pos(), None);
    }
    let named = stored("minecraft:oak_boat")
        .with("CustomName", "Ferry")
        .with("Silent", true)
        .with("NoGravity", true);
    assert_eq!(
        values(&named),
        [
            (
                2,
                StaticValue::OptionalComponent(Tag::String("Ferry".into()))
            ),
            (4, StaticValue::Boolean(true)),
            (5, StaticValue::Boolean(true)),
        ]
    );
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

/// D41: display, marker and interaction entities (and every other type) stay opaque.
#[test]
fn displays_markers_still_unsent() {
    for name in [
        "minecraft:block_display",
        "minecraft:item_display",
        "minecraft:text_display",
        "minecraft:marker",
        "minecraft:interaction",
        "minecraft:goat",
    ] {
        let compound = stored(name);
        assert!(decode(&compound).is_none(), "{name}");
        assert!(
            matches!(decode_entity(&compound), Decoded::Opaque(_)),
            "{name}"
        );
    }
}

/// D41, D9: a static record is written back byte for byte (odd key order, mixed numeric
/// types, keys Plank does not own); a teleport rewrites only the moved keys, in place.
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
    let bytes = |c: &Compound| plank_nbt::to_network_bytes(&Tag::Compound(c.clone())).unwrap();
    assert_eq!(bytes(&encode_entity(&entity).unwrap()), bytes(&stand));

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
    let boat = super::decode(&stored("minecraft:oak_boat")).unwrap();
    assert_eq!(
        boat.teleport_target(Vec3::new(0.5, -60.0, 0.5), Vec3::new(3.25, -59.0, 1.0)),
        (Vec3::new(3.25, -59.0, 1.0), None)
    );
}
