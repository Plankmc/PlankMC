//! `/tp` of non-player entities (M10 D41, D43; spike S1 and the M10 W4 capture): the
//! position, angles and motion rules, `teleport_entity` to the viewers at once, a hanging
//! entity's block, a static record's stored keys, entity destinations and facing.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use plank_game::entity::EntityKind;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{EntityPositionSync, TeleportEntity};
use plank_types::Vec3;

use super::super::kill::tests::{clear, packets, tick};
use super::super::setblock::test_support::{Server, args, key, server};

/// The store entity of type `name` (the only one).
fn only(server: &Server, name: &str) -> i32 {
    let store = &server.state.block_changes.context.entities;
    let ids: Vec<i32> = store
        .iter()
        .filter(|e| plank_game::entity::types::type_name(e.base.type_id) == Some(name))
        .map(|e| e.base.id)
        .collect();
    assert_eq!(ids.len(), 1, "{name}: {ids:?}");
    ids[0]
}

/// The `teleport_entity` packets Alex got since the last clear.
fn teleports(server: &Server) -> Vec<TeleportEntity> {
    packets(&server.alex)
        .into_iter()
        .filter(|(id, _)| *id == cb::TELEPORT_ENTITY)
        .map(|(_, body)| plank_protocol::decode_exact::<TeleportEntity>(&body).unwrap())
        .collect()
}

/// The position syncs of entity `id` Alex got since the last clear.
fn syncs(server: &Server, id: i32) -> Vec<EntityPositionSync> {
    packets(&server.alex)
        .into_iter()
        .filter(|(kind, _)| *kind == cb::ENTITY_POSITION_SYNC)
        .map(|(_, body)| plank_protocol::decode_exact::<EntityPositionSync>(&body).unwrap())
        .filter(|sync| sync.entity_id.0 == id)
        .collect()
}

/// D41 (S1, M10 W4 capture): a frame teleported to (10.5, -59, 3.5) hangs on the block
/// containing it, centred 0.46875 off its facing: `teleport_entity` at once (absolute, the
/// ground flag as before), then a position sync on the ground at the next tracker pass; its
/// stored keys follow.
#[test]
fn tp_entity_teleport_packet() {
    let mut server = server();
    server.run("summon minecraft:item_frame 2.5 -59.5 7.5 {Facing:2b}");
    let frame = only(&server, "minecraft:item_frame");
    for _ in 0..3 {
        tick(&mut server);
    }
    server.chats();
    clear(&server.alex);
    server.run("tp @e[type=minecraft:item_frame] 10.5 -59 3.5");
    let sent = teleports(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
    let teleport = &sent[0];
    assert_eq!(teleport.entity_id.0, frame);
    assert_eq!(teleport.change.position, Vec3::new(10.5, -58.5, 3.96875));
    assert_eq!(teleport.change.delta, Vec3::default());
    assert_eq!((teleport.change.yaw, teleport.change.pitch), (180.0, 0.0));
    assert_eq!(teleport.relatives, 0);
    assert!(!teleport.on_ground);
    let chats = server.chats();
    assert_eq!(chats.len(), 1, "{chats:?}");
    assert_eq!(key(&chats[0]), "commands.teleport.success.location.single");
    assert_eq!(
        args(&chats[0])[1..],
        ["10.500000", "-59.000000", "3.500000"]
    );
    clear(&server.alex);
    tick(&mut server);
    let sync = syncs(&server, frame);
    assert_eq!(sync.len(), 1, "{sync:?}");
    assert_eq!(
        sync[0].position.end_position().unwrap(),
        Vec3::new(10.5, -58.5, 3.96875)
    );
    assert!(sync[0].on_ground);
    let entity = server
        .state
        .block_changes
        .context
        .entities
        .get(frame)
        .unwrap();
    let EntityKind::Static(stored) = &entity.kind else {
        panic!("static");
    };
    assert_eq!(stored.raw.int_array("block_pos"), Some(&[10, -59, 3][..]));
    assert_eq!(stored.raw.numbers("Pos").unwrap(), [10.5, -58.5, 3.96875]);
    assert_eq!(stored.raw.boolean("OnGround"), Some(true));
}

/// D41: a boat goes exactly where it is sent, with the given angles (pitch clamped); an
/// armor stand gets no `teleport_entity` (M10 W4 capture), its stored keys still follow;
/// `tp <targets> <destination>` takes the destination entity's position and angles.
#[test]
fn tp_entities_rotation_and_destination() {
    let mut server = server();
    server.run("summon minecraft:oak_boat 3.5 -60 -3.5");
    server.run("summon minecraft:armor_stand -3.5 -60 3.5 {Rotation:[45f,0f]}");
    let boat = only(&server, "minecraft:oak_boat");
    let stand = only(&server, "minecraft:armor_stand");
    tick(&mut server);
    server.chats();
    clear(&server.alex);
    server.run("tp @e[type=minecraft:oak_boat] 1.25 -59 2.75 30 100");
    let sent = teleports(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].entity_id.0, boat);
    assert_eq!(sent[0].change.position, Vec3::new(1.25, -59.0, 2.75));
    assert_eq!((sent[0].change.yaw, sent[0].change.pitch), (30.0, 90.0));
    clear(&server.alex);
    server.run("tp @e[type=minecraft:armor_stand] 1.5 -60 1.5 90 10");
    assert!(teleports(&server).is_empty());
    let store = &server.state.block_changes.context.entities;
    let entity = store.get(stand).unwrap();
    assert_eq!(entity.base.pos, Vec3::new(1.5, -60.0, 1.5));
    assert_eq!((entity.base.yaw, entity.base.pitch), (90.0, 10.0));
    let EntityKind::Static(stored) = &entity.kind else {
        panic!("static");
    };
    assert_eq!(stored.raw.numbers("Pos").unwrap(), [1.5, -60.0, 1.5]);
    assert_eq!(stored.raw.numbers("Rotation").unwrap(), [90.0, 10.0]);
    server.chats();
    // The boat to the stand: its position and angles.
    clear(&server.alex);
    server.run("tp @e[type=minecraft:oak_boat] @e[type=minecraft:armor_stand,limit=1]");
    let sent = teleports(&server);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].change.position, Vec3::new(1.5, -60.0, 1.5));
    assert_eq!((sent[0].change.yaw, sent[0].change.pitch), (90.0, 10.0));
    let chats = server.chats();
    assert_eq!(key(&chats[0]), "commands.teleport.success.entity.single");
    // A player to an entity, and every entity to a player.
    server.run("tp @s @e[type=minecraft:oak_boat,limit=1]");
    assert_eq!(server.state.players[&1].pos(), Vec3::new(1.5, -60.0, 1.5));
    server.chats();
    server.run("tp @e[type=!minecraft:player] @s");
    let chats = server.chats();
    assert_eq!(key(&chats[0]), "commands.teleport.success.entity.multiple");
}
