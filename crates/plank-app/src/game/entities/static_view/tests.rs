//! Static entities on the wire (M10 D41; Paper's M10 W4 capture): the pairing bundles of
//! frames, paintings, armor stands, vehicles, end crystals and leash knots, the first update
//! repeating the loaded values, the vehicles' position syncs, and stored static entities shown
//! and saved byte for byte while displays and markers stay unsent.

use std::sync::Arc;
use std::time::Instant;

use plank_data::entities::entity_type_id;
use plank_nbt::{Compound, Tag};
use plank_ports::{EntityLoadResult, StoredEntities};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::entity::{SetEquipment, entity_data_serializer, equipment_slot};
use plank_protocol::packets::play::{
    AddEntity, EntityDataValue, EntityPositionSync, SetEntityData, SetPassengers, UpdateAttributes,
    pack_degrees,
};
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::super::ServerState;
use super::super::super::tests::Recorder;
use super::super::tests::{decode, doubles, key, packets, ready, save_and_write};

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

/// The packets about entity `id` (or bundle delimiters) since the last clear.
fn about(recorder: &Recorder, id: i32) -> Vec<(i32, Vec<u8>)> {
    packets(recorder)
        .into_iter()
        .filter(|(kind, body)| match *kind {
            cb::BUNDLE_DELIMITER => true,
            cb::ADD_ENTITY => decode::<AddEntity>(body).entity_id.0 == id,
            cb::SET_ENTITY_DATA => decode::<SetEntityData>(body).entity_id.0 == id,
            cb::ENTITY_POSITION_SYNC => decode::<EntityPositionSync>(body).entity_id.0 == id,
            cb::UPDATE_ATTRIBUTES => decode::<UpdateAttributes>(body).entity_id.0 == id,
            cb::SET_EQUIPMENT => decode::<SetEquipment>(body).entity_id.0 == id,
            _ => false,
        })
        .collect()
}

fn kinds(sent: &[(i32, Vec<u8>)]) -> Vec<i32> {
    sent.iter().map(|(k, _)| *k).collect()
}

fn summon(state: &mut ServerState, name: &str, pos: Vec3, nbt: &Compound) -> i32 {
    state.summon_entity(name, pos, Some(nbt)).unwrap()
}

fn data_of(body: &[u8]) -> Vec<(u8, EntityDataValue)> {
    decode::<SetEntityData>(body)
        .items
        .into_iter()
        .map(|item| (item.index, item.value))
        .collect()
}

fn sync_pos(body: &[u8]) -> Vec3 {
    decode::<EntityPositionSync>(body)
        .position
        .end_position()
        .unwrap()
}

/// D41 (M10 W4 capture): a summoned frame pairs at its block with its facing as data and
/// its non-default values; its first update sends the values again before the position sync
/// at its centre (the frame branch).
#[test]
fn frame_pairs_at_its_block_data_before_move() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let nbt = Compound::new()
        .with("Facing", 2_i8)
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:diamond")
                .with("count", 1_i32),
        )
        .with("ItemRotation", 3_i8);
    let id = summon(
        &mut state,
        "minecraft:item_frame",
        Vec3::new(2.5, -59.5, 7.5),
        &nbt,
    );
    let sent = about(&recorder, id);
    assert_eq!(
        kinds(&sent),
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::BUNDLE_DELIMITER
        ]
    );
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!((add.x, add.y, add.z), (2.0, -60.0, 7.0));
    assert_eq!(add.data.0, 2);
    assert_eq!(add.yaw, pack_degrees(180.0));
    let data = data_of(&sent[2].1);
    let indices: Vec<u8> = data.iter().map(|(i, _)| *i).collect();
    assert_eq!(indices, [8, 9, 10]);
    assert_eq!(data[0].1, EntityDataValue::Direction(2));
    assert_eq!(data[2].1, EntityDataValue::Int(3));
    clear(&recorder);
    state.tick(Instant::now());
    let sent = about(&recorder, id);
    assert_eq!(
        kinds(&sent),
        [cb::SET_ENTITY_DATA, cb::ENTITY_POSITION_SYNC],
        "{sent:?}"
    );
    assert_eq!(sync_pos(&sent[1].1), Vec3::new(2.5, -59.5, 7.96875));
    // Nothing more: frames never update on their own.
    clear(&recorder);
    for _ in 0..30 {
        state.tick(Instant::now());
    }
    assert!(about(&recorder, id).is_empty());
}

/// D41 (M10 W4 capture): a painting pairs at its block with its direction and its variant
/// as a plain registry id (kebab: 24; the wire form adds one); its first update is the
/// sync at its block, then the values.
#[test]
fn painting_pairs_with_variant_holder() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let nbt = Compound::new()
        .with("facing", 2_i8)
        .with("variant", "minecraft:kebab");
    let id = summon(
        &mut state,
        "minecraft:painting",
        Vec3::new(0.5, -58.5, 7.5),
        &nbt,
    );
    let sent = about(&recorder, id);
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!((add.x, add.y, add.z, add.data.0), (0.0, -59.0, 7.0, 2));
    assert_eq!(
        data_of(&sent[2].1),
        [
            (8, EntityDataValue::Direction(2)),
            (
                9,
                EntityDataValue::Variant {
                    serializer: entity_data_serializer::PAINTING_VARIANT,
                    id: 24
                }
            )
        ]
    );
    clear(&recorder);
    state.tick(Instant::now());
    let sent = about(&recorder, id);
    assert_eq!(
        kinds(&sent),
        [cb::ENTITY_POSITION_SYNC, cb::SET_ENTITY_DATA],
        "{sent:?}"
    );
    assert_eq!(sync_pos(&sent[0].1), Vec3::new(0.0, -59.0, 7.0));
}

/// The first and last painting variants of the registry: the static view carries the
/// plain registry id, and the packet encoding writes it plus one (the holder offset
/// lives only in the codec). The first variant is the default, so the tracker omits
/// it from the synched values; the last is summoned end to end for its wire byte.
#[test]
fn painting_variant_first_and_last_encode_as_registry_id_plus_one() {
    use plank_protocol::Encode;

    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let registry = plank_data::registry::synced_registry_for(
        plank_data::game_data::current(),
        "minecraft:painting_variant",
    )
    .expect("painting variant registry");
    let last_id = i32::try_from(registry.len() - 1).unwrap();
    for plain in [0, last_id] {
        let value = super::wire_value(
            plank_game::entity::static_entity::StaticValue::PaintingVariant(plain),
        )
        .expect("a painting variant converts");
        assert_eq!(
            value,
            EntityDataValue::Variant {
                serializer: entity_data_serializer::PAINTING_VARIANT,
                id: plain,
            },
            "plain id {plain} stays plain in the static view"
        );
        let mut out = Vec::new();
        value.encode(&mut out).unwrap();
        assert_eq!(
            out,
            [34, u8::try_from(plain + 1).unwrap()],
            "plain id {plain} on the wire"
        );
    }
    let last = registry.entries[registry.len() - 1];
    let nbt = Compound::new().with("facing", 2_i8).with("variant", last);
    let id = summon(
        &mut state,
        "minecraft:painting",
        Vec3::new(0.5, -58.5, 7.5),
        &nbt,
    );
    let sent = about(&recorder, id);
    let body = &sent[2].1;
    let wire = u8::try_from(registry.len()).unwrap();
    assert!(
        body.windows(3).any(|w| w == [9, 34, wire]),
        "{last}: expected index 9, serializer 34, wire {wire} in {body:?}"
    );
}

/// D41 (M10 W4 capture): an armor stand pairs as `add_entity`, its values (glowing, name,
/// name visible, health 20, client flags 13, head pose), `update_attributes` (its helmet's
/// armor and toughness) and `set_equipment` (main hand, head); the first update repeats the
/// values and the attributes after the sync. A plain stand pairs with its health alone.
#[test]
fn armor_stand_pairs_with_attributes_and_equipment() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let item = |name: &str| Compound::new().with("id", name).with("count", 1_i32);
    let nbt = Compound::new()
        .with("ShowArms", true)
        .with("Small", true)
        .with("NoBasePlate", true)
        .with("Glowing", true)
        .with("CustomName", "Stan")
        .with("CustomNameVisible", true)
        .with(
            "Pose",
            Compound::new().with(
                "Head",
                Tag::List(vec![Tag::Float(10.0), Tag::Float(20.0), Tag::Float(30.0)]),
            ),
        )
        .with(
            "equipment",
            Compound::new()
                .with("head", item("minecraft:diamond_helmet"))
                .with("mainhand", item("minecraft:stick")),
        )
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(45.0), Tag::Float(0.0)]),
        );
    let id = summon(
        &mut state,
        "minecraft:armor_stand",
        Vec3::new(-3.5, -60.0, 3.5),
        &nbt,
    );
    let sent = about(&recorder, id);
    assert_eq!(
        kinds(&sent),
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::UPDATE_ATTRIBUTES,
            cb::SET_EQUIPMENT,
            cb::BUNDLE_DELIMITER
        ]
    );
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!((add.x, add.y, add.z, add.data.0), (-3.5, -60.0, 3.5, 0));
    assert_eq!(add.yaw, pack_degrees(45.0));
    let data = data_of(&sent[2].1);
    let indices: Vec<u8> = data.iter().map(|(i, _)| *i).collect();
    assert_eq!(indices, [0, 2, 3, 9, 15, 16]);
    assert_eq!(data[0].1, EntityDataValue::Byte(0x40));
    assert_eq!(data[3].1, EntityDataValue::Float(20.0));
    assert_eq!(data[4].1, EntityDataValue::Byte(13));
    assert_eq!(data[5].1, EntityDataValue::Rotations([10.0, 20.0, 30.0]));
    let attributes: UpdateAttributes = decode(&sent[3].1);
    assert_eq!(attributes.attributes.len(), 2);
    assert!(
        attributes
            .attributes
            .iter()
            .all(|a| a.modifiers.len() == 1
                && a.modifiers[0].id.to_string() == "minecraft:armor.helmet"),
        "{attributes:?}"
    );
    let equipment: SetEquipment = decode(&sent[4].1);
    let slots: Vec<u8> = equipment.entries.iter().map(|e| e.slot).collect();
    assert_eq!(slots, [equipment_slot::MAINHAND, equipment_slot::HEAD]);
    clear(&recorder);
    state.tick(Instant::now());
    let sent = about(&recorder, id);
    assert_eq!(
        kinds(&sent),
        [
            cb::ENTITY_POSITION_SYNC,
            cb::SET_ENTITY_DATA,
            cb::UPDATE_ATTRIBUTES
        ],
        "{sent:?}"
    );

    clear(&recorder);
    let plain = summon(
        &mut state,
        "minecraft:armor_stand",
        Vec3::new(-5.5, -60.0, 1.5),
        &Compound::new(),
    );
    let sent = about(&recorder, plain);
    assert_eq!(
        kinds(&sent),
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::BUNDLE_DELIMITER
        ]
    );
    assert_eq!(data_of(&sent[2].1), [(9, EntityDataValue::Float(20.0))]);
}

/// A stand's pose changed after the pairing (an operator's `/data merge entity`) goes out in
/// the next tracker pass: every value is compared each pass, the defaults too.
#[test]
fn a_changed_armor_stand_pose_is_sent() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = summon(
        &mut state,
        "minecraft:armor_stand",
        Vec3::new(0.5, -60.0, 0.5),
        &Compound::new(),
    );
    for _ in 0..2 {
        state.tick(Instant::now());
    }
    clear(&recorder);
    let entity = state.block_changes.context.entities.get_mut(id).unwrap();
    let plank_game::entity::EntityKind::Static(stored) = &mut entity.kind else {
        unreachable!("a static entity");
    };
    stored.raw.insert(
        "Pose",
        Compound::new().with(
            "Head",
            Tag::List(vec![Tag::Float(10.0), Tag::Float(20.0), Tag::Float(30.0)]),
        ),
    );
    state.tick(Instant::now());
    let data: Vec<(u8, EntityDataValue)> = about(&recorder, id)
        .iter()
        .filter(|(kind, _)| *kind == cb::SET_ENTITY_DATA)
        .flat_map(|(_, body)| data_of(body))
        .collect();
    assert!(
        data.contains(&(16, EntityDataValue::Rotations([10.0, 20.0, 30.0]))),
        "{data:?}"
    );
}

/// `EndCrystal.setBeamTarget`: a beam that is set or cleared goes out in the next tracker pass,
/// in both modes; one that stays is sent with the pairing and the first update only.
#[test]
fn a_changed_crystal_beam_is_sent() {
    use plank_data::GameVersion;
    use plank_game::entity::static_entity::end_crystal::set_beam_target;

    fn beams(state: &mut ServerState, recorder: &Recorder, id: i32) -> Vec<Option<BlockPos>> {
        state.tick(Instant::now());
        let sent = about(recorder, id)
            .iter()
            .filter(|(kind, _)| *kind == cb::SET_ENTITY_DATA)
            .flat_map(|(_, body)| data_of(body))
            .filter_map(|(index, value)| match value {
                EntityDataValue::OptionalBlockPos(target) if index == 8 => Some(target),
                _ => None,
            })
            .collect();
        clear(recorder);
        sent
    }

    let (first, second) = (BlockPos::new(1, 2, 3), BlockPos::new(0, 128, 0));
    let beam = Compound::new().with("beam_target", Tag::IntArray(vec![1, 2, 3]));
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            let (mut state, _storage, _channel, recorder) = ready(|_| {});
            let at = Vec3::new(-2.5, -60.0, -3.5);

            // Paired without a beam: set, kept, changed, cleared, kept.
            let id = summon(&mut state, "minecraft:end_crystal", at, &Compound::new());
            clear(&recorder);
            assert_eq!(beams(&mut state, &recorder, id), [], "{version:?}: none");
            for (target, sent) in [
                (Some(first), vec![Some(first)]),
                (Some(first), vec![]),
                (Some(second), vec![Some(second)]),
                (None, vec![None]),
                (None, vec![]),
            ] {
                set_beam_target(&mut state.level_blocks(), id, target);
                assert_eq!(
                    beams(&mut state, &recorder, id),
                    sent,
                    "{version:?}: {target:?}"
                );
            }

            // Paired with a beam that stays: the first update repeats it, then nothing.
            let id = summon(&mut state, "minecraft:end_crystal", at, &beam);
            clear(&recorder);
            assert_eq!(beams(&mut state, &recorder, id), [Some(first)]);
            assert_eq!(beams(&mut state, &recorder, id), []);
            set_beam_target(&mut state.level_blocks(), id, None);
            assert_eq!(beams(&mut state, &recorder, id), [None]);

            // Paired with a beam that is cleared before the first update.
            let id = summon(&mut state, "minecraft:end_crystal", at, &beam);
            clear(&recorder);
            set_beam_target(&mut state.level_blocks(), id, None);
            assert_eq!(beams(&mut state, &recorder, id), [None]);
            assert_eq!(beams(&mut state, &recorder, id), []);
        });
    }
}

/// D41 (M10 W4 capture): a minecart shows its display block and offset; boats pair with no
/// values; vehicles send `entity_position_sync` at each update (every 3 ticks) while resting.
#[test]
fn vehicles_pair_and_sync_each_update() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let cart = summon(
        &mut state,
        "minecraft:minecart",
        Vec3::new(3.5, -60.0, 0.5),
        &Compound::new()
            .with("DisplayState", "minecraft:stone")
            .with("DisplayOffset", 3_i32),
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let sent = about(&recorder, cart);
    assert_eq!(
        data_of(&sent[2].1),
        [
            (
                11,
                EntityDataValue::OptionalBlockState(Some(i32::from(stone)))
            ),
            (12, EntityDataValue::Int(3))
        ]
    );
    clear(&recorder);
    let mut boats = Vec::new();
    for name in ["minecraft:oak_boat", "minecraft:oak_chest_boat"] {
        let boat = summon(
            &mut state,
            name,
            Vec3::new(3.5, -60.0, -3.5),
            &Compound::new(),
        );
        let sent = about(&recorder, boat);
        assert_eq!(
            kinds(&sent),
            [cb::BUNDLE_DELIMITER, cb::ADD_ENTITY, cb::BUNDLE_DELIMITER],
            "{name}"
        );
        let add: AddEntity = decode(&sent[1].1);
        assert_eq!(add.data.0, 0);
        boats.push(boat);
        clear(&recorder);
    }
    let mut per_tick = Vec::new();
    for _ in 0..9 {
        state.tick(Instant::now());
        let syncs = about(&recorder, boats[0])
            .iter()
            .filter(|(k, _)| *k == cb::ENTITY_POSITION_SYNC)
            .count();
        per_tick.push(syncs);
        clear(&recorder);
    }
    // The forced first update, then one every 3 ticks.
    assert_eq!(per_tick, [1, 0, 0, 1, 0, 0, 1, 0, 0], "{per_tick:?}");
}

/// D41 (M10 W4 capture): an end crystal shows its beam target and bottom; a leash knot pairs
/// at its fence with no values and syncs at the fence's centre 0.375 up.
#[test]
fn crystal_and_knot_pair() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let crystal = summon(
        &mut state,
        "minecraft:end_crystal",
        Vec3::new(-2.5, -60.0, -3.5),
        &Compound::new()
            .with("beam_target", Tag::IntArray(vec![1, 2, 3]))
            .with("ShowBottom", false),
    );
    let sent = about(&recorder, crystal);
    assert_eq!(
        data_of(&sent[2].1),
        [
            (
                8,
                EntityDataValue::OptionalBlockPos(Some(BlockPos::new(1, 2, 3)))
            ),
            (9, EntityDataValue::Boolean(false))
        ]
    );
    clear(&recorder);
    let knot = summon(
        &mut state,
        "minecraft:leash_knot",
        Vec3::new(6.5, -60.0, 4.5),
        &Compound::new(),
    );
    let sent = about(&recorder, knot);
    assert_eq!(
        kinds(&sent),
        [cb::BUNDLE_DELIMITER, cb::ADD_ENTITY, cb::BUNDLE_DELIMITER]
    );
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!((add.x, add.y, add.z, add.data.0), (6.0, -60.0, 4.0, 0));
    clear(&recorder);
    state.tick(Instant::now());
    let sent = about(&recorder, knot);
    assert_eq!(kinds(&sent), [cb::ENTITY_POSITION_SYNC]);
    assert_eq!(sync_pos(&sent[0].1), Vec3::new(6.5, -59.625, 4.5));
}

fn uuid(n: i32) -> Tag {
    Tag::IntArray(vec![n, n, n, n])
}

/// D41, D9: static entities stored with a chunk (as Paper saves them: their own keys and
/// Paper's) are shown once the player has the chunk, displays, markers and interactions are
/// not; the save writes every one of them back byte for byte.
#[test]
fn world_static_entities_visible_and_saved() {
    let home = ChunkPos::new(0, 0);
    let frame = Compound::new()
        .with("Air", 300_i16)
        .with("Facing", 2_i8)
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:diamond")
                .with("count", 1_i32),
        )
        .with("ItemRotation", 3_i8)
        .with("Paper.SpawnReason", "COMMAND")
        .with("Pos", doubles([2.5, -59.5, 7.96875]))
        .with(
            "Rotation",
            Tag::List(vec![Tag::Float(180.0), Tag::Float(0.0)]),
        )
        .with("UUID", uuid(1))
        .with("block_pos", Tag::IntArray(vec![2, -60, 7]))
        .with("id", "minecraft:item_frame");
    let stand = Compound::new()
        .with("Health", 20.0_f32)
        .with("Pos", doubles([5.5, -60.0, 5.5]))
        .with("UUID", uuid(2))
        .with("attributes", Tag::List(Vec::new()))
        .with("id", "minecraft:armor_stand")
        .with("Small", true)
        // A stand falls since v1.0 (this world has no ground): it stays where it is.
        .with("NoGravity", true);
    // Since M11d BT boats are live vehicles. This test world is empty (no ground for the
    // boat to rest on), so NoGravity keeps it in place: with it its Motion stays zero and
    // its fall distance stays 0, which the save omits, so the bytes stay the input bytes.
    let boat = Compound::new()
        .with("Pos", doubles([3.5, -60.0, 3.5]))
        .with("UUID", uuid(3))
        .with("id", "minecraft:oak_boat")
        .with("NoGravity", true);
    let posed = Compound::new()
        .with("Pos", doubles([0.5, -58.0, 5.5]))
        .with("UUID", uuid(4))
        .with(
            "block_state",
            Compound::new().with("Name", "minecraft:stone"),
        )
        .with("id", "minecraft:mannequin");
    let plain = Compound::new()
        .with("Pos", doubles([0.5, -58.0, 6.5]))
        .with("UUID", uuid(5))
        .with("id", "minecraft:mannequin");
    let stored = vec![frame, stand, posed, boat, plain];
    let root = Compound::new()
        .with("DataVersion", 4790_i32)
        .with("Position", Tag::IntArray(vec![0, 0]))
        .with("Entities", Tag::List(Vec::new()));
    let (mut state, storage, _channel, recorder) = ready(|storage| {
        storage.script_entities(
            key(home),
            EntityLoadResult::Loaded(Box::new(StoredEntities {
                entities: stored.clone(),
                raw: Arc::new(root.clone()),
            })),
        );
    });
    state.tick(Instant::now());
    state.tick(Instant::now());
    let types: Vec<i32> = packets(&recorder)
        .into_iter()
        .filter(|(k, _)| *k == cb::ADD_ENTITY)
        .map(|(_, body)| decode::<AddEntity>(&body).entity_type.0)
        .collect();
    let type_of = |name: &str| i32::from(entity_type_id(name).unwrap());
    for name in [
        "minecraft:item_frame",
        "minecraft:armor_stand",
        "minecraft:oak_boat",
    ] {
        assert!(types.contains(&type_of(name)), "{name}: {types:?}");
    }
    let unsent = "minecraft:mannequin";
    assert!(!types.contains(&type_of(unsent)), "{unsent}: {types:?}");
    assert_eq!(state.block_changes.context.entities.len(), 3);

    storage.clear_requests();
    save_and_write(&mut state, &storage);
    let saved = storage.entities(key(home)).expect("entity save");
    assert_saved_entities(&saved.entities, &stored);
}

/// A static record is saved with its stored kind keys and the live common fields (its
/// position and rotation are the loaded ones); the vehicle and the kinds Plank does not
/// simulate are written back byte for byte.
fn assert_saved_entities(saved: &[Compound], stored: &[Compound]) {
    let bytes = |c: &Compound| plank_nbt::to_network_bytes(&Tag::Compound(c.clone())).unwrap();
    let saved_of = |name: &str| {
        saved
            .iter()
            .find(|entity| entity.string("id") == Some(name))
            .unwrap_or_else(|| panic!("{name} saved"))
    };
    let input_of = |name: &str| {
        stored
            .iter()
            .find(|entity| entity.string("id") == Some(name))
            .unwrap_or_else(|| panic!("{name} stored"))
    };
    let frame_saved = saved_of("minecraft:item_frame");
    let frame_in = input_of("minecraft:item_frame");
    for key in [
        "Facing",
        "block_pos",
        "Item",
        "ItemRotation",
        "Paper.SpawnReason",
    ] {
        assert_eq!(frame_saved.get(key), frame_in.get(key), "{key}");
    }
    assert_eq!(frame_saved.numbers("Pos"), frame_in.numbers("Pos"));
    assert_eq!(
        frame_saved.numbers("Rotation"),
        frame_in.numbers("Rotation")
    );
    let stand_saved = saved_of("minecraft:armor_stand");
    let stand_in = input_of("minecraft:armor_stand");
    for key in ["Small", "Health", "NoGravity", "attributes"] {
        assert_eq!(stand_saved.get(key), stand_in.get(key), "{key}");
    }
    assert_eq!(stand_saved.numbers("Pos"), stand_in.numbers("Pos"));
    assert_eq!(
        bytes(saved_of("minecraft:oak_boat")),
        bytes(input_of("minecraft:oak_boat"))
    );
    let mannequins: Vec<&Compound> = stored
        .iter()
        .filter(|entity| entity.string("id") == Some("minecraft:mannequin"))
        .collect();
    assert_eq!(mannequins.len(), 2);
    for input in mannequins {
        assert!(
            saved.iter().any(|entity| bytes(entity) == bytes(input)),
            "mannequin changed: {input:?}"
        );
    }
}

/// A stand's equipment change re-syncs the attribute instances its modifiers changed: the
/// first detection takes the pairing's snapshot, a later one sends the difference.
#[test]
fn a_stand_equipment_change_resyncs_attributes() {
    use plank_game::entity::EntityKind;
    use plank_game::entity::static_entity::{armor_stand, place};
    use plank_game::world::BlockWorld;
    use plank_game::world::memory::MemoryWorld;

    use plank_protocol::Decode;
    use plank_protocol::types::VarInt;

    use super::equipment_changes;
    plank_mojang::testing::install_registries().expect("official server jar");

    let mut world = MemoryWorld::new();
    let raw = armor_stand::new_raw(Vec3::new(0.5, -60.0, 0.5), 0.0, None);
    let id = place::spawn(&mut world, raw).expect("spawned");
    let first = equipment_changes(world.context().entities.get_mut(id).unwrap());
    assert!(first.equipment.is_none() && first.attributes.is_none());
    // Equip a helmet in the stored record, as a click does.
    {
        let entity = world.context().entities.get_mut(id).unwrap();
        let EntityKind::Static(stored) = &mut entity.kind else {
            panic!("not a static entity")
        };
        stored.raw.insert(
            "equipment",
            Compound::new().with(
                "head",
                Compound::new()
                    .with("id", "minecraft:iron_helmet")
                    .with("count", 1_i32),
            ),
        );
    }
    let changes = equipment_changes(world.context().entities.get_mut(id).unwrap());
    assert!(changes.equipment.is_some());
    // The tracker sends the packet id before the body.
    let bytes = changes.attributes.expect("attributes");
    let mut input: &[u8] = &bytes;
    let _id = VarInt::decode(&mut input).unwrap();
    let attributes = UpdateAttributes::decode(&mut input).unwrap();
    assert_eq!(attributes.entity_id.0, id);
    assert!(!attributes.attributes.is_empty());
    assert!(
        attributes.attributes.iter().all(|a| a
            .modifiers
            .iter()
            .any(|m| m.id.to_string() == "minecraft:armor.helmet")),
        "{attributes:?}"
    );
    // Nothing changed since: no further packets.
    let again = equipment_changes(world.context().entities.get_mut(id).unwrap());
    assert!(again.equipment.is_none() && again.attributes.is_none());
}

/// A cushion pairs at its own position with its color (none for white), and tells who sits
/// on it.
#[test]
fn a_cushion_pairs_with_its_color_and_rider() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let feet = state.players[&1].pos();
    let at = Vec3::new(feet.x + 1.25, feet.y, feet.z + 0.25);
    let id = summon(
        &mut state,
        "minecraft:cushion",
        at,
        &Compound::new().with("color", "red"),
    );
    let sent = about(&recorder, id);
    assert_eq!(
        kinds(&sent),
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::BUNDLE_DELIMITER
        ]
    );
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!((add.x, add.y, add.z, add.data.0), (at.x, at.y, at.z, 0));
    assert_eq!(
        data_of(&sent[2].1),
        [(
            8,
            EntityDataValue::Enum {
                serializer: entity_data_serializer::DYE_COLOR,
                id: 14
            }
        )]
    );

    let white = summon(&mut state, "minecraft:cushion", feet, &Compound::new());
    assert!(!kinds(&about(&recorder, white)).contains(&cb::SET_ENTITY_DATA));

    clear(&recorder);
    state.handle_interact(1, id, 0, Vec3::default(), false);
    state.tick(Instant::now());
    let rider = state.players[&1].entity_id();
    let seated: Vec<Vec<i32>> = packets(&recorder)
        .into_iter()
        .filter(|(kind, _)| *kind == cb::SET_PASSENGERS)
        .map(|(_, body)| decode::<SetPassengers>(&body))
        .filter(|packet| packet.vehicle.0 == id)
        .map(|packet| packet.passengers.iter().map(|p| p.0).collect())
        .collect();
    assert_eq!(seated.last(), Some(&vec![rider]), "{seated:?}");
}

/// Paper's `snapTo` and `load` set the head yaw with the yaw: a stand's `add_entity` carries
/// its yaw as the head yaw.
#[test]
fn armor_stand_spawns_with_its_yaw_as_head_yaw() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let nbt = Compound::new().with(
        "Rotation",
        Tag::List(vec![Tag::Float(90.0), Tag::Float(0.0)]),
    );
    let id = summon(
        &mut state,
        "minecraft:armor_stand",
        Vec3::new(2.5, -60.0, 2.5),
        &nbt,
    );
    let sent = about(&recorder, id);
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!(
        (add.yaw, add.head_yaw),
        (pack_degrees(90.0), pack_degrees(90.0))
    );
}
