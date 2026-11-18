//! Tracking tests on the in-memory storage double: two or three players in one game state,
//! packets compared with the live Paper capture (`reference/m4-research/paper-capture.txt`).

use std::sync::Arc;
use std::time::Instant;

use plank_ports::testing::MemoryStorage;
use plank_ports::{
    JoinRequest, Outbound, PlayerData, PlayerLoadResult, SpawnPoint, StoredPlayer, WorldInfo,
};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::configuration::ClientInformation;
use plank_protocol::packets::play::{
    AcceptTeleportation, ChunkBatchReceived, ClientTickEnd, MovePlayerPos, MovePlayerRot,
    PlayerCommand, PlayerInput, PlayerLoaded, PlayerPosition, Punch, Serverbound, move_flags,
};
use plank_protocol::types::BoundedString;
use plank_types::{Difficulty, GameProfile};

use super::super::tests::{Channel, Recorder, pump, state_with};
use super::super::{Inbound, ServerState};
use super::*;

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

struct Game {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
}

fn game(view_distance: u8) -> Game {
    let world = WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(8, -60, -9),
            yaw: 0.0,
            pitch: 0.0,
        },
        Difficulty::Easy,
        false,
    );
    let (state, storage, channel) = state_with(view_distance, |_| {}, world);
    Game {
        state,
        storage,
        channel,
    }
}

fn client_info(view_distance: i8) -> ClientInformation {
    ClientInformation {
        language: BoundedString("en_us".into()),
        view_distance,
        chat_visibility: VarInt(0),
        chat_colors: true,
        skin_parts: 0x7F,
        main_hand: VarInt(1),
        text_filtering: false,
        allows_listing: true,
        particle_status: VarInt(0),
    }
}

/// A creative player stored at `pos` (creative: no flying kick in the empty test terrain).
fn stored_at(pos: [f64; 3], on_ground: bool) -> StoredPlayer {
    StoredPlayer {
        pos: Some(pos),
        rotation: Some([0.0, 0.0]),
        on_ground,
        dimension: Some("minecraft:overworld".to_owned()),
        game_type: Some(1),
        ..StoredPlayer::default()
    }
}

impl Game {
    /// Joins `name` (fresh, or from `stored`), confirms the join teleport and reports the
    /// client as loaded.
    fn join(
        &mut self,
        connection: ConnectionId,
        name: &str,
        stored: Option<StoredPlayer>,
        view_distance: i8,
    ) -> Recorder {
        if let Some(stored) = stored {
            self.storage.script_player(
                GameProfile::offline(name).id,
                PlayerLoadResult::Loaded(Box::new(PlayerData {
                    stored,
                    raw: Arc::new(plank_nbt::Compound::new()),
                })),
            );
        }
        let recorder = Recorder::default();
        self.state.handle(
            Inbound::Join(JoinRequest {
                connection,
                profile: GameProfile::offline(name),
                client_info: Some(client_info(view_distance)),
                address: None,
                sink: Box::new(recorder.clone()),
            }),
            Instant::now(),
        );
        pump(&mut self.state, &self.storage, &self.channel);
        assert!(
            self.state.players.contains_key(&connection),
            "{name} placed"
        );
        let teleport: PlayerPosition = decoded(&recorder, cb::PLAYER_POSITION)
            .into_iter()
            .next()
            .expect("join teleport");
        self.send(
            connection,
            Serverbound::AcceptTeleportation(AcceptTeleportation {
                teleport_id: teleport.teleport_id,
                x: teleport.x,
                y: teleport.y,
                z: teleport.z,
                yaw: teleport.yaw,
                pitch: teleport.pitch,
            }),
        );
        self.send(connection, Serverbound::PlayerLoaded(PlayerLoaded));
        recorder
    }

    fn send(&mut self, connection: ConnectionId, packet: Serverbound) {
        self.state
            .handle(Inbound::Packet { connection, packet }, Instant::now());
    }

    /// One tick, then storage completions and a chunk batch acknowledgement per player.
    fn tick(&mut self) {
        self.state.tick(Instant::now());
        pump(&mut self.state, &self.storage, &self.channel);
        let connections: Vec<ConnectionId> = self.state.players.keys().copied().collect();
        for connection in connections {
            self.send(
                connection,
                Serverbound::ChunkBatchReceived(ChunkBatchReceived {
                    desired_chunks_per_tick: 64.0,
                }),
            );
        }
    }

    fn ticks(&mut self, count: usize) {
        for _ in 0..count {
            self.tick();
        }
    }

    /// One client tick of movement: a position packet and `client_tick_end`.
    fn walk(&mut self, connection: ConnectionId, pos: Vec3, on_ground: bool) {
        self.send(
            connection,
            Serverbound::MovePlayerPos(MovePlayerPos {
                x: pos.x,
                y: pos.y,
                z: pos.z,
                flags: if on_ground { move_flags::ON_GROUND } else { 0 },
            }),
        );
        self.send(connection, Serverbound::ClientTickEnd(ClientTickEnd));
    }

    fn player(&self, connection: ConnectionId) -> &Player {
        &self.state.players[&connection]
    }

    fn entity_id(&self, connection: ConnectionId) -> i32 {
        self.player(connection).entity_id()
    }
}

/// Every packet recorded so far, as (id, body).
fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|message| match message {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

/// The packets of the entity tracker and the locator bar recorded after `mark` packets.
fn tracking_since(recorder: &Recorder, mark: usize) -> Vec<(i32, Vec<u8>)> {
    const IDS: [i32; 13] = [
        cb::BUNDLE_DELIMITER,
        cb::ADD_ENTITY,
        cb::SET_ENTITY_DATA,
        cb::UPDATE_ATTRIBUTES,
        cb::ENTITY_POSITION_SYNC,
        cb::MOVE_ENTITY_POS,
        cb::MOVE_ENTITY_POS_ROT,
        cb::MOVE_ENTITY_ROT,
        cb::ROTATE_HEAD,
        cb::REMOVE_ENTITIES,
        cb::SWING_ANIMATION,
        cb::WAYPOINT,
        cb::PLAYER_INFO_REMOVE,
    ];
    packets(recorder)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| IDS.contains(id))
        .collect()
}

fn decoded<P: Decode>(recorder: &Recorder, id: i32) -> Vec<P> {
    packets(recorder)
        .into_iter()
        .filter(|(packet, _)| *packet == id)
        .map(|(_, body)| plank_protocol::decode_exact::<P>(&body).unwrap())
        .collect()
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn varint(value: i32) -> Vec<u8> {
    let mut out = Vec::new();
    VarInt(value).encode(&mut out).unwrap();
    out
}

fn position(pos: Vec3) -> Vec<u8> {
    [pos.x, pos.y, pos.z]
        .iter()
        .flat_map(|v| v.to_be_bytes())
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Expected packets, built from the capture's layouts
// ---------------------------------------------------------------------------------------------

/// What a viewer receives when a fresh player (skin parts 0x7F, never moved) is paired:
/// capture lines 266-272 (the tick of the pairing) and 275 (the next tick).
fn fresh_pairing(entity_id: i32, uuid: Uuid, pos: Vec3) -> (Vec<(i32, Vec<u8>)>, Vec<u8>) {
    let id = varint(entity_id);
    let data = [id.clone(), hex("090341a0000010007fff")].concat();
    let block = block_of(pos);
    let waypoint = [
        hex("0001"),
        uuid.as_bytes().to_vec(),
        hex("116d696e6563726166743a64656661756c740001"),
        varint(block.x),
        varint(block.y),
        varint(block.z),
    ]
    .concat();
    let tick = vec![
        (cb::BUNDLE_DELIMITER, Vec::new()),
        (
            cb::ADD_ENTITY,
            [
                id.clone(),
                uuid.as_bytes().to_vec(),
                hex("9f01"),
                position(pos),
                hex("0000000000"),
            ]
            .concat(),
        ),
        (cb::SET_ENTITY_DATA, data.clone()),
        (cb::BUNDLE_DELIMITER, Vec::new()),
        (
            cb::ENTITY_POSITION_SYNC,
            [
                id.clone(),
                hex("00"),
                position(pos),
                hex("000000000000000000"),
            ]
            .concat(),
        ),
        (cb::SET_ENTITY_DATA, data),
        (cb::WAYPOINT, waypoint),
    ];
    let attributes = [
        id,
        hex("03084012000000000000001a3fb99999a0000000000d400800000000000000"),
    ]
    .concat();
    (tick, attributes)
}

#[test]
fn the_expected_layouts_reproduce_the_capture() {
    // Bravo in the capture: entity 0x10 at (8.5, -60, -8.5).
    let uuid = Uuid::parse_str("2c529f98-76bc-3d80-aef8-9634b44aee4b").unwrap();
    let (tick, attributes) = fresh_pairing(0x10, uuid, Vec3::new(8.5, -60.0, -8.5));
    let bodies: Vec<Vec<u8>> = tick.into_iter().map(|(_, body)| body).collect();
    let capture = [
        "",
        "102c529f9876bc3d80aef89634b44aee4b9f014021000000000000c04e000000000000c0210000000000000000000000",
        "10090341a0000010007fff",
        "",
        "10004021000000000000c04e000000000000c021000000000000000000000000000000",
        "10090341a0000010007fff",
        "00012c529f9876bc3d80aef89634b44aee4b116d696e6563726166743a64656661756c74000108c4ffffff0ff7ffffff0f",
    ];
    assert_eq!(bodies, capture.map(hex).to_vec());
    assert_eq!(
        attributes,
        hex("1003084012000000000000001a3fb99999a0000000000d400800000000000000")
    );
}

// ---------------------------------------------------------------------------------------------
// Pairing
// ---------------------------------------------------------------------------------------------

#[test]
fn a_fresh_player_is_paired_with_the_captured_bundle() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", None, 10);
    game.ticks(10);
    let bravo = game.join(2, "Bravo", None, 10);
    let mark = packets(&alpha).len();

    game.tick();
    let pos = game.player(2).pos();
    let (tick, attributes) =
        fresh_pairing(game.entity_id(2), GameProfile::offline("Bravo").id, pos);
    assert_eq!(tracking_since(&alpha, mark), tick);
    assert_eq!(game.state.tracking.viewers(2), vec![1]);

    let mark = packets(&alpha).len();
    game.tick();
    assert_eq!(
        tracking_since(&alpha, mark),
        vec![(cb::UPDATE_ATTRIBUTES, attributes.clone())]
    );
    // Bravo gets its own synched data and attributes too (capture: Bravo's lines 41 and 46).
    let own: Vec<(i32, Vec<u8>)> = tracking_since(&bravo, 0)
        .into_iter()
        .filter(|(id, _)| [cb::SET_ENTITY_DATA, cb::UPDATE_ATTRIBUTES].contains(id))
        .filter(|(_, body)| body.first() == Some(&2))
        .collect();
    assert_eq!(
        own,
        vec![
            (cb::SET_ENTITY_DATA, hex("02090341a0000010007fff")),
            (cb::UPDATE_ATTRIBUTES, attributes),
        ]
    );
}

#[test]
fn an_established_player_is_paired_with_its_attributes_and_a_stepped_sync() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    game.walk(1, Vec3::new(6.5, -60.0, 7.5), true); // Alpha lands, as in the capture
    game.ticks(10);
    let bravo = game.join(2, "Bravo", None, 10);
    game.ticks(10);
    // Bravo sees Alpha once Alpha's chunk reached Bravo (capture: Bravo's lines 49-54).
    let id = varint(game.entity_id(1));
    let pairing: Vec<(i32, Vec<u8>)> = tracking_since(&bravo, 0)
        .into_iter()
        .filter(|(packet, body)| {
            *packet == cb::BUNDLE_DELIMITER || body.starts_with(&id) && *packet != cb::WAYPOINT
        })
        .take(5)
        .collect();
    let uuid = GameProfile::offline("Alpha").id;
    let pos = Vec3::new(6.5, -60.0, 7.5);
    assert_eq!(
        pairing,
        vec![
            (cb::BUNDLE_DELIMITER, Vec::new()),
            (
                cb::ADD_ENTITY,
                [
                    id.clone(),
                    uuid.as_bytes().to_vec(),
                    hex("9f01"),
                    position(pos),
                    hex("0000000000")
                ]
                .concat()
            ),
            (
                cb::SET_ENTITY_DATA,
                [id.clone(), hex("090341a0000010007fff")].concat()
            ),
            (
                cb::UPDATE_ATTRIBUTES,
                [
                    id.clone(),
                    hex("03084012000000000000000d4008000000000000001a3fb99999a000000000")
                ]
                .concat()
            ),
            (cb::BUNDLE_DELIMITER, Vec::new()),
        ]
    );
    // Patch 0031: the sync follows in the same tick, stepped with tick offset 1 or 2.
    let sync = tracking_since(&bravo, 0)
        .into_iter()
        .find(|(packet, body)| *packet == cb::ENTITY_POSITION_SYNC && body.starts_with(&id))
        .unwrap();
    let offset = sync.1[id.len() + 2 + 24];
    assert!(offset == 1 || offset == 2, "tick offset {offset}");
    assert_eq!(
        sync.1,
        [
            id,
            hex("0101"),
            position(pos),
            vec![offset],
            hex("000000000000000001")
        ]
        .concat()
    );
    drop(alpha);
}

#[test]
fn nobody_is_paired_before_the_chunk_was_sent() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", None, 10);
    game.join(2, "Bravo", None, 10);
    // Tick 1 only requests the chunks: nothing is sent, so nobody sees anybody.
    game.tick();
    assert!(!game.player(1).is_chunk_sent(chunk_of(game.player(2).pos())));
    assert!(
        tracking_since(&alpha, 0)
            .iter()
            .all(|(id, _)| *id != cb::ADD_ENTITY)
    );
    assert!(game.state.tracking.viewers(2).is_empty());
    // Tick 2 sends the first batch; the pairing happens in the same tick.
    game.tick();
    assert!(game.player(1).is_chunk_sent(chunk_of(game.player(2).pos())));
    assert_eq!(decoded::<AddEntity>(&alpha, cb::ADD_ENTITY).len(), 1);
    assert_eq!(game.state.tracking.viewers(2), vec![1]);
    assert_eq!(game.state.tracking.viewers(1), vec![2]);
}

#[test]
fn players_beyond_the_tracking_range_are_not_seen() {
    // View distance 10: the 128-block Spigot range is the limit, not 160.
    let mut game = game(10);
    let alpha = game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 10);
    game.join(2, "Bravo", Some(stored_at([138.6, -60.0, 8.5], true)), 10);
    game.ticks(20);
    assert!(game.player(1).is_chunk_sent(chunk_of(game.player(2).pos())));
    assert!(game.state.tracking.viewers(2).is_empty());
    assert!(decoded::<AddEntity>(&alpha, cb::ADD_ENTITY).is_empty());

    // 128 blocks away exactly is in range.
    game.walk(2, Vec3::new(136.5, -60.0, 8.5), true);
    game.tick();
    assert_eq!(game.state.tracking.viewers(2), vec![1]);
}

#[test]
fn the_viewers_view_distance_limits_the_range() {
    // Alpha asks for 2 chunks: 32 blocks.
    let mut game = game(10);
    let alpha = game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 2);
    game.join(2, "Bravo", Some(stored_at([30.5, -60.0, 8.5], true)), 10);
    game.ticks(10);
    assert_eq!(game.state.tracking.viewers(2), vec![1]);
    assert_eq!(game.state.tracking.viewers(1), vec![2]);

    // Bravo walks away; past 32 blocks Alpha gets `remove_entities`.
    let mark = packets(&alpha).len();
    for x in [34.5, 38.5, 42.5] {
        game.walk(2, Vec3::new(x, -60.0, 8.5), true);
        game.tick();
    }
    assert!(game.state.tracking.viewers(2).is_empty());
    let removals: Vec<RemoveEntities> = decoded(&alpha, cb::REMOVE_ENTITIES);
    assert_eq!(removals, vec![RemoveEntities::single(game.entity_id(2))]);
    assert!(
        tracking_since(&alpha, mark)
            .iter()
            .any(|(id, _)| *id == cb::REMOVE_ENTITIES)
    );
    // Bravo (view distance 10) still sees Alpha.
    assert_eq!(game.state.tracking.viewers(1), vec![2]);
}

#[test]
fn spectators_are_hidden_from_other_players() {
    let mut game = game(2);
    game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 10);
    let mut spectator = stored_at([9.5, -60.0, 8.5], true);
    spectator.game_type = Some(3);
    game.join(2, "Bravo", Some(spectator), 10);
    game.ticks(10);
    // The spectator sees Alpha; Alpha does not see the spectator.
    assert_eq!(game.state.tracking.viewers(1), vec![2]);
    assert!(game.state.tracking.viewers(2).is_empty());
}

// ---------------------------------------------------------------------------------------------
// Removal
// ---------------------------------------------------------------------------------------------

#[test]
fn quitting_removes_the_entity_and_waypoint_before_the_tab_list_entry() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", None, 10);
    game.join(2, "Bravo", None, 10);
    game.ticks(5);
    assert_eq!(game.state.tracking.viewers(2), vec![1]);
    let entity = game.entity_id(2);
    let uuid = GameProfile::offline("Bravo").id;

    let mark = packets(&alpha).len();
    game.state
        .handle(Inbound::Leave { connection: 2 }, Instant::now());
    // Capture lines 865-867.
    assert_eq!(
        tracking_since(&alpha, mark),
        vec![
            (cb::REMOVE_ENTITIES, [hex("01"), varint(entity)].concat()),
            (
                cb::WAYPOINT,
                [
                    hex("0101"),
                    uuid.as_bytes().to_vec(),
                    hex("116d696e6563726166743a64656661756c740000")
                ]
                .concat()
            ),
            (
                cb::PLAYER_INFO_REMOVE,
                [hex("01"), uuid.as_bytes().to_vec()].concat()
            ),
        ]
    );
    assert!(game.state.tracking.viewers(1).is_empty());
    assert!(!game.state.tracking.tracked.contains_key(&2));
}

// ---------------------------------------------------------------------------------------------
// Movement relay
// ---------------------------------------------------------------------------------------------

/// Alpha and Bravo (on the ground, creative) paired and settled.
fn settled_pair() -> (Game, Recorder, Recorder) {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    let bravo = game.join(2, "Bravo", Some(stored_at([8.5, -60.0, -8.5], true)), 10);
    // Real clients land on their first tick: confirming the join teleport leaves the player
    // off the ground (vanilla), so the first on-ground move is a landing (a position sync).
    game.walk(1, Vec3::new(6.5, -60.0, 7.5), true);
    game.walk(2, Vec3::new(8.5, -60.0, -8.5), true);
    game.ticks(10);
    assert_eq!(game.state.tracking.viewers(2), vec![1]);
    (game, alpha, bravo)
}

/// The tracker packets about `entity` that `recorder` got after `mark`.
fn about(recorder: &Recorder, mark: usize, entity: i32) -> Vec<(i32, Vec<u8>)> {
    let id = varint(entity);
    tracking_since(recorder, mark)
        .into_iter()
        .filter(|(packet, body)| *packet != cb::WAYPOINT && body.starts_with(&id))
        .collect()
}

#[test]
fn a_step_of_three_tenths_is_one_stepped_delta() {
    let (mut game, alpha, _bravo) = settled_pair();
    let mark = packets(&alpha).len();
    game.walk(2, Vec3::new(8.8, -60.0, -8.5), true);
    game.ticks(2);
    // Capture line 522: `10 03 02 04cd 0000 0000` (on ground, one step of 2 ticks).
    let id = varint(game.entity_id(2));
    assert_eq!(
        about(&alpha, mark, game.entity_id(2)),
        vec![(cb::MOVE_ENTITY_POS, [id, hex("030204cd00000000")].concat())]
    );
}

#[test]
fn leaving_the_ground_forces_a_position_sync() {
    let (mut game, alpha, _bravo) = settled_pair();
    let mark = packets(&alpha).len();
    game.walk(2, Vec3::new(8.5, -59.5, -8.5), false);
    game.ticks(2);
    let id = varint(game.entity_id(2));
    let relayed = about(&alpha, mark, game.entity_id(2));
    assert_eq!(relayed.len(), 1, "{relayed:?}");
    assert_eq!(
        relayed[0],
        (
            cb::ENTITY_POSITION_SYNC,
            [
                id,
                hex("0101"),
                position(Vec3::new(8.5, -59.5, -8.5)),
                hex("02"),
                hex("000000000000000000")
            ]
            .concat()
        )
    );
}

#[test]
fn a_delta_overflow_forces_a_position_sync() {
    let (mut game, alpha, _bravo) = settled_pair();
    let mark = packets(&alpha).len();
    game.walk(2, Vec3::new(17.0, -60.0, -8.5), true);
    game.ticks(2);
    let relayed = about(&alpha, mark, game.entity_id(2));
    assert_eq!(relayed.len(), 1, "{relayed:?}");
    assert_eq!(relayed[0].0, cb::ENTITY_POSITION_SYNC);
    let sync = plank_protocol::decode_exact::<EntityPositionSync>(&relayed[0].1).unwrap();
    assert_eq!(
        sync.position.end_position(),
        Some(Vec3::new(17.0, -60.0, -8.5))
    );
    assert!(sync.on_ground);
}

#[test]
fn the_position_is_resent_every_sixty_ticks() {
    let (mut game, alpha, _bravo) = settled_pair();
    let mark = packets(&alpha).len();
    game.ticks(60);
    // Capture line 478: a zero stepped delta.
    let id = varint(game.entity_id(2));
    assert_eq!(
        about(&alpha, mark, game.entity_id(2)),
        vec![(cb::MOVE_ENTITY_POS, [id, hex("0302000000000000")].concat())]
    );
}

#[test]
#[allow(clippy::float_cmp)] // exact wrapped values
fn rotation_is_relayed_and_the_head_follows_one_update_later() {
    let (mut game, alpha, _bravo) = settled_pair();
    let mark = packets(&alpha).len();
    // 450° wraps to 90°; a pitch of 100° wraps and clamps to 90°.
    game.send(
        2,
        Serverbound::MovePlayerRot(MovePlayerRot {
            yaw: 450.0,
            pitch: 100.0,
            flags: move_flags::ON_GROUND,
        }),
    );
    game.send(2, Serverbound::ClientTickEnd(ClientTickEnd));
    assert_eq!(game.player(2).yaw(), 90.0_f32);
    assert_eq!(game.player(2).pitch(), 90.0_f32);
    let id = varint(game.entity_id(2));
    // `move_entity_rot`: on ground first, then yaw 64 and pitch 64. The head yaw only follows
    // in the entity tick after that update, so `rotate_head` comes with the next one.
    game.ticks(2);
    assert_eq!(
        about(&alpha, mark, game.entity_id(2)),
        vec![(cb::MOVE_ENTITY_ROT, [id.clone(), hex("014040")].concat())]
    );
    game.ticks(2);
    assert_eq!(
        about(&alpha, mark, game.entity_id(2)),
        vec![
            (cb::MOVE_ENTITY_ROT, [id.clone(), hex("014040")].concat()),
            (cb::ROTATE_HEAD, [id, hex("40")].concat()),
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// Synched data and swings
// ---------------------------------------------------------------------------------------------

#[test]
fn sneaking_sets_the_flag_then_the_pose() {
    let (mut game, alpha, bravo) = settled_pair();
    let (mark_a, mark_b) = (packets(&alpha).len(), packets(&bravo).len());
    game.send(
        2,
        Serverbound::PlayerInput(PlayerInput {
            flags: input_flags::SHIFT,
        }),
    );
    game.ticks(2);
    let id = varint(game.entity_id(2));
    let expected = vec![
        (cb::SET_ENTITY_DATA, [id.clone(), hex("000002ff")].concat()),
        (cb::SET_ENTITY_DATA, [id.clone(), hex("061405ff")].concat()),
    ];
    assert_eq!(about(&alpha, mark_a, game.entity_id(2)), expected);
    // Synched data also goes to the player itself.
    assert_eq!(about(&bravo, mark_b, game.entity_id(2)), expected);

    // Releasing the key stands the player up again.
    let mark = packets(&alpha).len();
    game.send(2, Serverbound::PlayerInput(PlayerInput { flags: 0 }));
    game.ticks(2);
    assert_eq!(
        about(&alpha, mark, game.entity_id(2)),
        vec![
            (cb::SET_ENTITY_DATA, [id.clone(), hex("000000ff")].concat()),
            (cb::SET_ENTITY_DATA, [id, hex("061400ff")].concat()),
        ]
    );
}

#[test]
fn sprinting_sets_the_flag_and_the_speed_modifier() {
    let (mut game, alpha, _bravo) = settled_pair();
    let mark = packets(&alpha).len();
    game.send(
        2,
        Serverbound::PlayerCommand(PlayerCommand {
            entity_id: VarInt(game.entity_id(2)),
            action: VarInt(player_command_action::START_SPRINTING),
            data: VarInt(0),
        }),
    );
    game.tick();
    let id = varint(game.entity_id(2));
    let modifier = [
        hex("011a3fb99999a000000001"),
        hex("136d696e6563726166743a737072696e74696e67"),
        f64::from(0.3_f32).to_be_bytes().to_vec(),
        hex("02"),
    ]
    .concat();
    assert_eq!(
        about(&alpha, mark, game.entity_id(2)),
        vec![
            (cb::SET_ENTITY_DATA, [id.clone(), hex("000008ff")].concat()),
            (cb::UPDATE_ATTRIBUTES, [id.clone(), modifier].concat()),
        ]
    );
    // A new viewer's bundle carries the modifier too.
    let pairing = game.state.tracking.tracked[&2].pairing_bundle(game.player(2));
    assert_eq!(pairing.len(), 5);
}

#[test]
fn a_punch_swings_the_arm_for_the_viewers_only() {
    let (mut game, alpha, bravo) = settled_pair();
    let (mark_a, mark_b) = (packets(&alpha).len(), packets(&bravo).len());
    game.send(2, Serverbound::Punch(Punch));
    // A second punch in the first half of the swing does not restart it.
    game.tick();
    game.send(2, Serverbound::Punch(Punch));
    let id = varint(game.entity_id(2));
    assert_eq!(
        about(&alpha, mark_a, game.entity_id(2)),
        vec![(cb::SWING_ANIMATION, [id.clone(), hex("000106")].concat())]
    );
    assert!(about(&bravo, mark_b, game.entity_id(2)).is_empty());
    // After half the swing it may start again.
    game.ticks(3);
    game.send(2, Serverbound::Punch(Punch));
    assert_eq!(
        about(&alpha, mark_a, game.entity_id(2))
            .iter()
            .filter(|(packet, _)| *packet == cb::SWING_ANIMATION)
            .count(),
        2
    );
}

#[test]
fn skin_parts_changes_in_play_are_synched() {
    let (mut game, alpha, _bravo) = settled_pair();
    let mark = packets(&alpha).len();
    let mut info = client_info(10);
    info.skin_parts = 0x3F;
    info.main_hand = VarInt(0);
    game.send(
        2,
        Serverbound::ClientInformation(play::ClientInformationPacket(info)),
    );
    game.tick();
    let id = varint(game.entity_id(2));
    assert_eq!(
        about(&alpha, mark, game.entity_id(2)),
        vec![(
            cb::SET_ENTITY_DATA,
            [id, hex("0f2a00"), hex("10003fff")].concat()
        )]
    );
}

// ---------------------------------------------------------------------------------------------
// Locator bar
// ---------------------------------------------------------------------------------------------

fn waypoints_since(recorder: &Recorder, mark: usize) -> Vec<Waypoint> {
    packets(recorder)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::WAYPOINT)
        .map(|(_, body)| plank_protocol::decode_exact::<Waypoint>(&body).unwrap())
        .collect()
}

#[test]
fn a_newcomer_gets_chunk_waypoints_that_become_exact() {
    let mut game = game(2);
    game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    game.ticks(3);
    let bravo = game.join(2, "Bravo", Some(stored_at([8.5, -60.0, -8.5], true)), 10);
    let alpha_uuid = GameProfile::offline("Alpha").id;
    // Capture: Bravo's line 19, the chunk form during the join.
    assert_eq!(
        waypoints_since(&bravo, 0),
        vec![waypoint(
            WaypointOperation::Track,
            alpha_uuid,
            WaypointData::Chunk { x: 0, z: 0 }
        )]
    );
    // Bravo's first move re-evaluates the link; Alpha's chunk is visible now: exact form
    // (capture: Bravo's line 337, a new track without an untrack).
    let mark = packets(&bravo).len();
    game.walk(2, Vec3::new(8.5, -60.0, -8.5), true);
    assert_eq!(
        waypoints_since(&bravo, mark),
        vec![waypoint(
            WaypointOperation::Track,
            alpha_uuid,
            WaypointData::Vec3i { x: 6, y: -60, z: 7 }
        )]
    );
}

#[test]
fn crossing_a_block_sends_paper_s_three_updates() {
    let (mut game, alpha, _bravo) = settled_pair();
    let uuid = GameProfile::offline("Bravo").id;
    let mark = packets(&alpha).len();
    game.walk(2, Vec3::new(8.8, -60.0, -8.5), true);
    assert!(waypoints_since(&alpha, mark).is_empty());
    game.walk(2, Vec3::new(9.1, -60.0, -8.5), true);
    let update = |x| {
        waypoint(
            WaypointOperation::Update,
            uuid,
            WaypointData::Vec3i { x, y: -60, z: -9 },
        )
    };
    // Capture lines 541-543.
    assert_eq!(
        waypoints_since(&alpha, mark),
        vec![update(9), update(8), update(9)]
    );
}

#[test]
fn far_players_get_an_azimuth_waypoint() {
    let mut game = game(2);
    game.join(1, "Alpha", Some(stored_at([0.5, -60.0, 0.5], true)), 10);
    game.ticks(3);
    let bravo = game.join(2, "Bravo", Some(stored_at([400.5, -60.0, 0.5], true)), 10);
    let received = waypoints_since(&bravo, 0);
    assert_eq!(received.len(), 1);
    let WaypointData::Azimuth(angle) = received[0].waypoint.data else {
        panic!("{received:?}");
    };
    // Receiver minus source is (400, 0, 0); rotated clockwise by 90° it is (0, 0, 400).
    assert!(
        (angle - std::f32::consts::FRAC_PI_2).abs() < 1e-6,
        "{angle}"
    );
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

#[test]
#[allow(clippy::float_cmp)] // exact wrapped values
fn rotation_is_wrapped_and_clamped_like_vanilla() {
    assert_eq!(vanilla_rotation(450.0, 100.0), (90.0, 90.0));
    assert_eq!(vanilla_rotation(180.0, -200.0), (-180.0, 90.0));
    assert_eq!(vanilla_rotation(-190.0, -45.0), (170.0, -45.0));
    assert!(vanilla_rotation(f32::NAN, 0.0).0.is_nan());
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
        let approx = mth_atan2(y, x);
        // `fastInvSqrt` makes the approximation good to about 1e-6.
        assert!(
            (approx - f64::atan2(y, x)).abs() < 1e-5,
            "{y} {x}: {approx}"
        );
    }
    assert!(mth_atan2(f64::NAN, 1.0).is_nan());
}

#[test]
fn swings_cannot_restart_in_their_first_half() {
    let mut swing = SwingState::default();
    assert!(swing.start_if_able(6));
    // Restarting in the same tick is allowed (ticks is still 0).
    assert!(swing.start_if_able(6));
    for _ in 0..3 {
        swing.tick();
        assert!(!swing.clone_restart());
    }
    swing.tick();
    assert!(swing.start_if_able(6));
}

impl SwingState {
    /// Whether a swing could start, without starting it.
    fn clone_restart(&self) -> bool {
        let mut copy = *self;
        copy.start_if_able(6)
    }
}

#[test]
fn deltas_overflow_past_eight_blocks() {
    let base = Vec3::new(0.0, 0.0, 0.0);
    let step = |x| {
        PositionPath::Stepped(vec![PositionStep {
            position: Vec3::new(x, 0.0, 0.0),
            tick_offset: VarInt(2),
        }])
    };
    assert_eq!(
        encode_delta(base, &step(0.3)),
        Some(VecDelta::Stepped(vec![DeltaStep {
            ticks: 2,
            xa: 1229,
            ya: 0,
            za: 0
        }]))
    );
    assert_eq!(encode_delta(base, &step(8.0)), None);
    assert_eq!(
        encode_delta(base, &PositionPath::Linear(Vec3::new(0.0, -8.0, 0.0))),
        Some(VecDelta::Linear {
            xa: 0,
            ya: -32768,
            za: 0
        })
    );
}

#[test]
fn pairing_shows_the_held_item_and_armor_after_the_attributes() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    game.ticks(5);
    {
        let items = &mut game
            .state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items;
        let item = |name: &str| {
            plank_items::ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), 1)
        };
        items.set_stack(0, item("minecraft:stone"));
        items.set_stack(39, item("minecraft:iron_helmet"));
    }
    game.ticks(2);
    let bravo = game.join(2, "Bravo", None, 10);
    game.ticks(10);
    let id = varint(game.entity_id(1));
    let pairing: Vec<i32> = packets(&bravo)
        .into_iter()
        .filter(|(packet, body)| {
            *packet == cb::BUNDLE_DELIMITER
                || body.starts_with(&id)
                    && [cb::ADD_ENTITY, cb::UPDATE_ATTRIBUTES, cb::SET_EQUIPMENT].contains(packet)
        })
        .map(|(packet, _)| packet)
        .take(5)
        .collect();
    assert_eq!(
        pairing,
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::UPDATE_ATTRIBUTES,
            cb::SET_EQUIPMENT,
            cb::BUNDLE_DELIMITER
        ]
    );
    let equipment: Vec<plank_protocol::packets::play::entity::SetEquipment> =
        decoded(&bravo, cb::SET_EQUIPMENT);
    let slots: Vec<u8> = equipment[0].entries.iter().map(|e| e.slot).collect();
    // Main hand (0) and head (5).
    assert_eq!(slots, [0, 5]);
    drop(alpha);
}
