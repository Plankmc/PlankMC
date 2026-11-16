//! Golden tests of the M4 packets against bodies captured from Paper 26.3
//! (`tests/fixtures/26.3/m4/`, see the fixtures README).
//!
//! Every fixture must decode into its packet struct and re-encode to the same bytes. A few are
//! also checked field by field, and the join message is rebuilt from scratch with the
//! `plank-types` builders to pin the text component encoding (Paper's NBT key order included).
//!
//! When the research capture is available (`PLANK_REFERENCE_DIR` or `reference/` in the
//! workspace), every complete body of a modelled packet in it is checked the same way.

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stderr)]

use std::fmt::Debug;
use std::path::PathBuf;

use plank_protocol::packets::play::{
    AddEntity, BundleDelimiter, ChatTypeBound, Commands, EntityDataValue, EntityEvent,
    EntityPositionSync, FilterMask, MoveEntityPos, MoveEntityPosRot, MoveEntityRot, PlayerChat,
    PlayerInfoRemove, PlayerInfoUpdate, PositionPath, RemoveEntities, RotateHead, SetEntityData,
    SystemChat, UpdateAttributes, VecDelta, Waypoint, WaypointData, WaypointId, WaypointOperation,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Decode, Encode, decode_exact};
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor};
use plank_types::{GameProfile, Identifier, TextComponent, Vec3};
use uuid::Uuid;

fn fixture(name: &str) -> Vec<u8> {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["..", "..", "tests", "fixtures", "26.3", "m4", name]);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn encode<T: Encode>(value: &T) -> Vec<u8> {
    let mut out = Vec::new();
    value.encode(&mut out).unwrap();
    out
}

/// Decodes `bytes` as `T`, re-encodes it and requires identical bytes.
fn round_trip<T: Decode + Encode + Debug>(bytes: &[u8], what: &str) -> T {
    let value = decode_exact::<T>(bytes).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(
        encode(&value),
        bytes,
        "{what}: re-encoding differs ({value:?})"
    );
    value
}

fn golden<T: Decode + Encode + Debug>(name: &str) -> T {
    round_trip(&fixture(name), name)
}

const BRAVO: Uuid = Uuid::from_u128(0x2c52_9f98_76bc_3d80_aef8_9634_b44a_ee4b);

#[test]
fn bundle_delimiter() {
    let _: BundleDelimiter = golden("bundle_delimiter.bin");
}

#[test]
fn add_entity_player() {
    let p: AddEntity = golden("add_entity.player.bin");
    assert_eq!(p.entity_id, VarInt(0x10));
    assert_eq!(p.uuid, BRAVO);
    assert_eq!(p.entity_type, VarInt(159));
    assert_eq!((p.x, p.y, p.z), (8.5, -60.0, -8.5));
    assert_eq!(p.velocity, LpVec3::ZERO);
    assert_eq!((p.pitch, p.yaw, p.head_yaw, p.data), (0, 0, 0, VarInt(0)));
}

#[test]
fn add_entity_with_velocity() {
    let p: AddEntity = golden("add_entity.velocity.bin");
    assert_ne!(p.velocity, LpVec3::ZERO);
    assert!(p.velocity.0.x.abs() <= 1.0 && p.velocity.0.z.abs() <= 1.0);
}

#[test]
fn set_entity_data_player() {
    let p: SetEntityData = golden("set_entity_data.player.bin");
    assert_eq!(p.entity_id, VarInt(0x10));
    let items: Vec<_> = p.items.iter().map(|i| (i.index, i.value.clone())).collect();
    assert_eq!(
        items,
        [
            (9, EntityDataValue::Float(20.0)),
            (16, EntityDataValue::Byte(0x7f))
        ]
    );
}

#[test]
fn set_entity_data_mob() {
    let p: SetEntityData = golden("set_entity_data.mob.bin");
    let kinds: Vec<i32> = p.items.iter().map(|i| i.value.serializer()).collect();
    assert_eq!(kinds, [3, 0, 1]);
}

#[test]
fn update_attributes_player() {
    let p: UpdateAttributes = golden("update_attributes.player.bin");
    let attributes: Vec<(i32, f64, usize)> = p
        .attributes
        .iter()
        .map(|a| (a.attribute.0, a.base, a.modifiers.len()))
        .collect();
    assert_eq!(
        attributes,
        [(8, 4.5, 0), (26, f64::from(0.1f32), 0), (13, 3.0, 0)]
    );
}

#[test]
fn update_attributes_mob() {
    let p: UpdateAttributes = golden("update_attributes.mob.bin");
    assert_eq!(p.attributes.len(), 2);
}

#[test]
fn entity_position_sync_linear() {
    let p: EntityPositionSync = golden("entity_position_sync.linear.bin");
    assert_eq!(
        p.position,
        PositionPath::Linear(Vec3::new(8.5, -60.0, -8.5))
    );
    assert!(!p.on_ground);
}

#[test]
fn entity_position_sync_stepped() {
    let p: EntityPositionSync = golden("entity_position_sync.stepped.bin");
    let PositionPath::Stepped(steps) = &p.position else {
        panic!("expected a stepped path: {p:?}");
    };
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].tick_offset, VarInt(2));
    assert!(p.on_ground);
}

#[test]
fn move_entity_pos_player() {
    let p: MoveEntityPos = golden("move_entity_pos.player.bin");
    let VecDelta::Stepped(steps) = &p.delta else {
        panic!("expected a stepped delta: {p:?}");
    };
    assert_eq!(
        (steps[0].ticks, steps[0].xa, steps[0].ya, steps[0].za),
        (2, 1229, 0, 0)
    );
    assert!(p.on_ground);
}

#[test]
fn move_entity_pos_rot() {
    let p: MoveEntityPosRot = golden("move_entity_pos_rot.bin");
    assert_eq!(p.delta.step_count(), 1);
}

#[test]
fn move_entity_rot() {
    let p: MoveEntityRot = golden("move_entity_rot.bin");
    assert!(p.on_ground);
}

#[test]
fn rotate_head() {
    let _: RotateHead = golden("rotate_head.bin");
}

#[test]
fn remove_entities() {
    let p: RemoveEntities = golden("remove_entities.bin");
    assert_eq!(p, RemoveEntities::single(0x10));
}

#[test]
fn player_info_remove() {
    let p: PlayerInfoRemove = golden("player_info_remove.bin");
    assert_eq!(p.profile_ids, [BRAVO]);
}

#[test]
fn player_info_update_bravo() {
    let p: PlayerInfoUpdate = golden("player_info_update.bravo.bin");
    assert_eq!(p.actions, 0xFF);
    let entry = &p.entries[0];
    assert_eq!(entry.profile, GameProfile::offline("Bravo"));
    assert_eq!(entry.chat_session, None);
    assert_eq!(
        (
            entry.game_mode,
            entry.listed,
            entry.latency,
            entry.list_order,
            entry.show_hat
        ),
        (0, true, 0, 0, true)
    );
}

#[test]
fn player_info_update_alpha() {
    let p: PlayerInfoUpdate = golden("player_info_update.alpha.bin");
    assert_eq!(p.entries[0].profile.name, "Alpha");
    assert_eq!(p.entries[0].latency, 12);
}

#[test]
fn player_chat() {
    let p: PlayerChat = golden("player_chat.bin");
    assert_eq!(p.global_index, VarInt(0));
    assert_eq!(p.sender, BRAVO);
    assert_eq!(p.index, VarInt(0));
    assert_eq!(p.signature, None);
    assert_eq!(p.body.content, "hello");
    assert_eq!(p.body.salt, 0);
    assert!(p.body.last_seen.is_empty());
    assert_eq!(p.unsigned_content, None);
    assert_eq!(p.filter_mask, FilterMask::PassThrough);
    assert_eq!(
        p.chat_type,
        ChatTypeBound {
            chat_type: 0,
            name: TextComponent::text("Bravo"),
            target_name: None,
        }
    );
}

/// Paper's display name of a player in system messages.
fn display_name(name: &str, uuid: Uuid) -> TextComponent {
    TextComponent::text(name)
        .insertion(name)
        .click(ClickEvent::SuggestCommand(format!("/tell {name} ")))
        .hover(HoverEvent::ShowEntity {
            entity_type: Identifier::minecraft("player").unwrap(),
            uuid,
            name: Some(Box::new(TextComponent::text(name))),
        })
}

#[test]
fn system_chat_joined_matches_plank_text_encoding() {
    let bytes = fixture("system_chat.joined.bin");
    let p: SystemChat = round_trip(&bytes, "system_chat.joined.bin");
    let expected = SystemChat {
        content: TextComponent::translatable(
            "multiplayer.player.joined",
            vec![display_name("Bravo", BRAVO)],
        )
        .color(TextColor::Named(NamedColor::Yellow)),
        overlay: false,
    };
    assert_eq!(p, expected);
    // Built from scratch, Plank writes Paper's exact bytes (key order included).
    assert_eq!(encode(&expected), bytes);
}

#[test]
fn system_chat_left_matches_plank_text_encoding() {
    let bytes = fixture("system_chat.left.bin");
    let expected = SystemChat {
        content: TextComponent::translatable(
            "multiplayer.player.left",
            vec![display_name("Bravo", BRAVO)],
        )
        .color(TextColor::Named(NamedColor::Yellow)),
        overlay: false,
    };
    assert_eq!(
        round_trip::<SystemChat>(&bytes, "system_chat.left.bin"),
        expected
    );
    assert_eq!(encode(&expected), bytes);
}

#[test]
fn waypoint_track_vec3i() {
    let p: Waypoint = golden("waypoint.track_vec3i.bin");
    assert_eq!(p.operation, WaypointOperation::Track);
    assert_eq!(p.waypoint.id, WaypointId::Uuid(BRAVO));
    assert_eq!(p.waypoint.icon.style.to_string(), "minecraft:default");
    assert_eq!(p.waypoint.icon.color, None);
    assert_eq!(
        p.waypoint.data,
        WaypointData::Vec3i {
            x: 8,
            y: -60,
            z: -9
        }
    );
}

#[test]
fn waypoint_update_vec3i() {
    let p: Waypoint = golden("waypoint.update_vec3i.bin");
    assert_eq!(p.operation, WaypointOperation::Update);
}

#[test]
fn waypoint_untrack() {
    let p: Waypoint = golden("waypoint.untrack.bin");
    assert_eq!(p, Waypoint::untrack(BRAVO));
}

#[test]
fn waypoint_track_chunk() {
    let p: Waypoint = golden("waypoint.track_chunk.bin");
    assert_eq!(p.waypoint.data, WaypointData::Chunk { x: 0, z: 0 });
}

// ---------------------------------------------------------------------------------------------
// The whole research capture, when available
// ---------------------------------------------------------------------------------------------

fn capture_path() -> PathBuf {
    std::env::var_os("PLANK_REFERENCE_DIR")
        .map_or_else(
            || {
                let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                path.extend(["..", "..", "reference"]);
                path
            },
            PathBuf::from,
        )
        .join("m4-research")
        .join("paper-capture.txt")
}

#[test]
fn every_complete_capture_body_round_trips() {
    let path = capture_path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("skipped: {} is not available", path.display());
        return;
    };
    let mut checked = 0;
    for line in text.lines().filter(|l| !l.starts_with("==")) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [_, name, len, rest @ ..] = fields.as_slice() else {
            continue;
        };
        let len: usize = len.parse().unwrap();
        let hex = rest.first().copied().unwrap_or_default();
        if hex.len() != len * 2 {
            continue; // truncated in the listing
        }
        let bytes: Vec<u8> = (0..len)
            .map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap())
            .collect();
        let what = format!("{name} ({line:.40})");
        match name.strip_prefix("minecraft:").unwrap() {
            "bundle_delimiter" => drop(round_trip::<BundleDelimiter>(&bytes, &what)),
            "add_entity" => drop(round_trip::<AddEntity>(&bytes, &what)),
            "remove_entities" => drop(round_trip::<RemoveEntities>(&bytes, &what)),
            "move_entity_pos" => drop(round_trip::<MoveEntityPos>(&bytes, &what)),
            "move_entity_pos_rot" => drop(round_trip::<MoveEntityPosRot>(&bytes, &what)),
            "move_entity_rot" => drop(round_trip::<MoveEntityRot>(&bytes, &what)),
            "entity_position_sync" => drop(round_trip::<EntityPositionSync>(&bytes, &what)),
            "rotate_head" => drop(round_trip::<RotateHead>(&bytes, &what)),
            "set_entity_data" => drop(round_trip::<SetEntityData>(&bytes, &what)),
            "update_attributes" => drop(round_trip::<UpdateAttributes>(&bytes, &what)),
            "player_info_update" => drop(round_trip::<PlayerInfoUpdate>(&bytes, &what)),
            "player_info_remove" => drop(round_trip::<PlayerInfoRemove>(&bytes, &what)),
            "player_chat" => drop(round_trip::<PlayerChat>(&bytes, &what)),
            "system_chat" => drop(round_trip::<SystemChat>(&bytes, &what)),
            "waypoint" => drop(round_trip::<Waypoint>(&bytes, &what)),
            // M6: the capture's `commands` body is truncated in the listing (skipped above),
            // its `entity_event` is complete.
            "commands" => drop(round_trip::<Commands>(&bytes, &what)),
            "entity_event" => drop(round_trip::<EntityEvent>(&bytes, &what)),
            _ => continue,
        }
        checked += 1;
    }
    assert!(checked > 600, "only {checked} bodies checked");
}
