//! Tracking tests on the in-memory storage double: two or three players in one game state,
//! packets compared with the live Paper capture (`reference/m4-research/paper-capture.txt`).

use std::sync::Arc;
use std::time::{Duration, Instant};

use plank_game::living::damage::DamageSource;
use plank_ports::testing::MemoryStorage;
use plank_ports::{
    JoinRequest, Outbound, PlayerData, PlayerLoadResult, SpawnPoint, StoredPlayer, WorldInfo,
};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::configuration::ClientInformation;
use plank_protocol::packets::play::{
    AcceptTeleportation, ChangeDifficulty, ChangeGameMode, ChunkBatchReceived, ClientTickEnd,
    GameEvent, LockDifficulty, MovePlayerPos, MovePlayerRot, PlayerCommand, PlayerInput,
    PlayerLoaded, PlayerPosition, Punch, SeenAdvancements, SelectAdvancementsTab, Serverbound,
    ServerboundChangeDifficulty, SystemChat, TeleportToEntity, move_flags,
};
use plank_protocol::types::BoundedString;
use plank_protocol::{Decode, Encode};
use plank_types::{Difficulty, GameMode, GameProfile, TextComponent};

use super::super::tests::{Channel, Recorder, pump, state_with};
use super::super::{Inbound, ServerState};
use super::*;

#[test]
fn broadcast_percentage_scales_ranges() {
    assert_eq!(scaled_range(128, 100), 128);
    assert_eq!(scaled_range(128, 10), 12);
    assert_eq!(scaled_range(96, 50), 48);
    assert_eq!(scaled_range(96, 1000), 960);
    // The ender dragon's range cannot overflow at the largest percentage.
    assert_eq!(scaled_range(i32::MAX / 100, 1000), 214_748_360);
}

// ---------------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------------

struct Game {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
}

fn game(view_distance: u8) -> Game {
    // The transient world below reads the synchronized world clocks from the jar.
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(8, -60, -9),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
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
                latency_ms: 0,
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

/// The delta of a `move_entity_pos` / `move_entity_pos_rot` packet.
fn move_delta(packet: &(i32, Vec<u8>)) -> VecDelta {
    match packet.0 {
        cb::MOVE_ENTITY_POS => {
            plank_protocol::decode_exact::<MoveEntityPos>(&packet.1)
                .unwrap()
                .delta
        }
        cb::MOVE_ENTITY_POS_ROT => {
            plank_protocol::decode_exact::<MoveEntityPosRot>(&packet.1)
                .unwrap()
                .delta
        }
        other => panic!("unexpected packet {other}"),
    }
}

/// The canonical network id of entity type `name`.
fn entity_type(name: &str) -> i32 {
    let id = plank_data::registry::static_registry("minecraft:entity_type")
        .unwrap()
        .id_of(name)
        .unwrap();
    i32::try_from(id).unwrap()
}

/// The 26.3 network id of entity type `name`.
fn entity_type_26_3(name: &str) -> i32 {
    let id = plank_data::registry::static_registry_for(
        plank_data::GameVersion::V26_3,
        "minecraft:entity_type",
    )
    .unwrap()
    .id_of(name)
    .unwrap();
    i32::try_from(id).unwrap()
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
                varint(entity_type("minecraft:player")),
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
                hex("00000000000000000000000000"),
            ]
            .concat(),
        ),
        (cb::SET_ENTITY_DATA, data),
        (cb::WAYPOINT, waypoint),
    ];
    // Capture line 275 lists block range, movement speed, entity range in Paper's hash order;
    // Plank sends registry order (D21 amendment): ids 8, 13, 26.
    let attributes = [
        id,
        hex("03084012000000000000000d4008000000000000001a3fb99999a000000000"),
    ]
    .concat();
    (tick, attributes)
}

/// The attributes of an `update_attributes` body, sorted by attribute id (the suites compare
/// each packet as a set, D21).
fn attribute_set(body: &[u8]) -> Vec<AttributeSnapshot> {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut update: UpdateAttributes = plank_protocol::decode_exact(body).unwrap();
    update.attributes.sort_by_key(|a| a.attribute.0);
    update.attributes
}

/// An `update_attributes` body.
fn attributes_body(entity_id: i32, attributes: Vec<AttributeSnapshot>) -> Vec<u8> {
    let mut out = Vec::new();
    UpdateAttributes {
        entity_id: VarInt(entity_id),
        attributes,
    }
    .encode(&mut out)
    .unwrap();
    out
}

fn snapshot(name: &str, base: f64, modifiers: &[(&str, f64, i32)]) -> AttributeSnapshot {
    AttributeSnapshot {
        attribute: VarInt(attributes::attribute_id(name)),
        base,
        modifiers: modifiers
            .iter()
            .map(|&(id, amount, operation)| AttributeModifier {
                id: Identifier::parse(id).unwrap(),
                amount,
                operation: VarInt(operation),
            })
            .collect(),
    }
}

/// An established creative player's snapshot (registry order): both ranges with the
/// creative-mode modifiers (S19), movement speed.
fn creative_snapshot() -> Vec<AttributeSnapshot> {
    vec![
        snapshot(
            "minecraft:block_interaction_range",
            4.5,
            &[("minecraft:creative_mode_block_range", 0.5, 0)],
        ),
        snapshot(
            "minecraft:entity_interaction_range",
            3.0,
            &[("minecraft:creative_mode_entity_range", 2.0, 0)],
        ),
        snapshot("minecraft:movement_speed", f64::from(0.1_f32), &[]),
    ]
}

/// A committed M10 capture body (`tests/fixtures/26.3/m10/x3/`).
fn m10_fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/26.3/m10/x3")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn the_expected_layouts_reproduce_the_capture() {
    // Bravo in the capture: entity 0x10 at (8.5, -60, -8.5).
    let uuid = Uuid::parse_str("2c529f98-76bc-3d80-aef8-9634b44aee4b").unwrap();
    let (tick, attributes) = fresh_pairing(0x10, uuid, Vec3::new(8.5, -60.0, -8.5));
    // 26.3's player entity type id, the old literal `9f01` on the wire.
    assert_eq!(entity_type_26_3("minecraft:player"), 159);
    // The capture is a 26.3 session: the in-process (canonical) bodies go back through the
    // adapter before they are compared with it.
    let adapter = plank_protocol::version::VersionAdapter::new(plank_data::GameVersion::V26_3);
    let bodies: Vec<Vec<u8>> = tick
        .into_iter()
        .map(|(id, body)| {
            // Only the sync gained a field: the other bodies are byte-identical in both
            // forms (a full adapter round trip is not byte-exact for every field).
            if id != cb::ENTITY_POSITION_SYNC {
                return body;
            }
            let mut full = Vec::new();
            plank_protocol::types::VarInt(id).encode(&mut full).unwrap();
            full.extend_from_slice(&body);
            let sent = adapter
                .clientbound(plank_protocol::State::Play, &full)
                .unwrap();
            plank_protocol::frame::split_packet_id(&sent)
                .unwrap()
                .1
                .to_vec()
        })
        .collect();
    let capture = [
        "",
        "102c529f9876bc3d80aef89634b44aee4ba1014021000000000000c04e000000000000c0210000000000000000000000",
        "10090341a0000010007fff",
        "",
        "10004021000000000000c04e000000000000c021000000000000000000000000000000",
        "10090341a0000010007fff",
        "00012c529f9876bc3d80aef89634b44aee4b116d696e6563726166743a64656661756c74000108c4ffffff0ff7ffffff0f",
    ];
    assert_eq!(bodies, capture.map(hex).to_vec());
    // The same attributes as capture line 275, compared as a set.
    let capture_attributes =
        hex("1003084012000000000000001a3fb99999a0000000000d400800000000000000");
    assert_eq!(
        attribute_set(&attributes),
        attribute_set(&capture_attributes)
    );
    assert_eq!(
        attributes,
        attributes_body(0x10, attribute_set(&capture_attributes))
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
                    varint(entity_type("minecraft:player")),
                    position(pos),
                    hex("0000000000")
                ]
                .concat()
            ),
            (
                cb::SET_ENTITY_DATA,
                [id.clone(), hex("090341a0000010007fff")].concat()
            ),
            // Alpha is creative: both ranges carry the creative-mode modifiers (S19).
            (
                cb::UPDATE_ATTRIBUTES,
                attributes_body(game.entity_id(1), creative_snapshot())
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
            vec![0],
            hex("00000000000000000000000001")
        ]
        .concat()
    );
    drop(alpha);
}

#[test]
fn a_projectiles_owner_resolves_stored_entities_too() {
    // No players online: the owner of a breeze's wind charge is a stored entity.
    let players = rustc_hash::FxHashMap::default();
    let stored = |uuid: u128| (uuid == 42).then_some(7);
    assert_eq!(
        super::generic::owner_entity_id(&players, &stored, 42),
        Some(7)
    );
    assert_eq!(super::generic::owner_entity_id(&players, &stored, 43), None);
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
    // Alpha asks for 2 chunks; Paper's send distance adds one, so Alpha's range is 3
    // chunks: 48 blocks.
    let mut game = game(10);
    let alpha = game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 2);
    game.join(2, "Bravo", Some(stored_at([30.5, -60.0, 8.5], true)), 10);
    game.ticks(10);
    assert_eq!(game.state.tracking.viewers(2), vec![1]);
    assert_eq!(game.state.tracking.viewers(1), vec![2]);

    // Bravo walks away; past 48 blocks (send distance 3 = client 2 + 1, capped by the
    // server's 10) Alpha gets `remove_entities`.
    let mark = packets(&alpha).len();
    for x in [34.5, 38.5, 42.5, 46.5, 50.5, 54.5, 58.5] {
        game.walk(2, Vec3::new(x, -60.0, 8.5), true);
        game.tick();
    }
    assert!(
        game.state.tracking.viewers(2).is_empty(),
        "alpha radius {} at {:?}, bravo at {:?}",
        game.player(1).view().radius,
        game.player(1).pos(),
        game.player(2).pos()
    );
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

/// Paper's automatic client send distance (its default): the send radius is the client's
/// requested view distance plus one, capped at the server's view distance — with a server
/// distance of 10 and a client request of 4, five chunks are sent.
#[test]
fn paper_send_distance_adds_one_to_the_client_request() {
    let mut game = game(10);
    game.join(1, "Alpha", None, 4);
    assert_eq!(game.player(1).view().radius, 5);
    game.join(2, "Bravo", None, 12);
    assert_eq!(
        game.player(2).view().radius,
        10,
        "capped at the server distance"
    );
    game.join(3, "Carol", None, 2);
    assert_eq!(game.player(3).view().radius, 3);
}

/// The visibility cap is the send view distance (Moonrise:
/// `min(load - 1, client + 1)` with the load from the server settings,
/// here `min(server view distance clamped to [3, 32], client + 1)` --
/// Paper's per-world view distance is itself clamped to at least 3, so a
/// server configured with 2 runs its visibility at 3), not the client's
/// asked distance clamped to [2, 32] and not the server-clamped chunk
/// radius: a diagonal entity in a sent chunk past the cap is invisible,
/// one inside it is seen.
#[test]
fn send_distance_caps_diagonal_viewers_like_the_reference() {
    use super::can_see;
    // Server 2, client 10: the server distance clamps to 3, so send 3
    // (48 blocks). Bravo diagonal in the sent chunk (1, 1) at 41 blocks
    // is seen; past 48 blocks in a sent chunk he is not.
    let mut g = game(2);
    g.join(1, "Alpha", Some(stored_at([2.5, -60.0, 0.5], true)), 10);
    g.join(2, "Bravo", Some(stored_at([30.5, -60.0, 30.5], true)), 10);
    g.ticks(10);
    assert!(
        g.state.players[&1].is_chunk_sent(ChunkPos::new(1, 1)),
        "chunk (1, 1) is sent to Alpha"
    );
    assert_eq!(g.player(1).send_view_distance(2), 3);
    assert!(
        can_see(g.player(1), g.player(2), 100, 2),
        "server 2 / client 10: send 3 caps at 48 blocks"
    );
    // Past the cap, in the sent chunk (2, 1) at 50 blocks: not seen.
    let mut g = game(2);
    g.join(1, "Alpha", Some(stored_at([2.5, -60.0, 0.5], true)), 10);
    g.join(2, "Bravo", Some(stored_at([42.5, -60.0, 30.5], true)), 10);
    g.ticks(10);
    assert!(
        g.state.players[&1].is_chunk_sent(ChunkPos::new(2, 1)),
        "chunk (2, 1) is sent to Alpha"
    );
    assert_eq!(g.player(1).send_view_distance(2), 3);
    assert!(
        !can_see(g.player(1), g.player(2), 100, 2),
        "server 2 / client 10: past 48 blocks is not seen"
    );
    // Server 10, client 2: send 3 (48 blocks). The same diagonal is seen.
    let mut g = game(10);
    g.join(1, "Alpha", Some(stored_at([0.5, -60.0, 0.5], true)), 2);
    g.join(2, "Bravo", Some(stored_at([30.5, -60.0, 30.5], true)), 10);
    g.ticks(10);
    assert_eq!(g.player(1).send_view_distance(10), 3);
    assert!(
        can_see(g.player(1), g.player(2), 100, 10),
        "server 10 / client 2: send 3 caps at 48 blocks"
    );
    // Server 10, client 32: send 10 (160 blocks). A diagonal entity in a
    // sent chunk at 168 blocks is not seen.
    let mut g = game(10);
    g.join(1, "Alpha", Some(stored_at([0.5, -60.0, 0.5], true)), 32);
    g.join(2, "Bravo", Some(stored_at([119.5, -60.0, 119.5], true)), 10);
    g.ticks(120);
    assert!(
        g.state.players[&1].is_chunk_sent(ChunkPos::new(7, 7)),
        "chunk (7, 7) is sent to Alpha"
    );
    assert_eq!(g.player(1).send_view_distance(10), 10);
    assert!(
        !can_see(g.player(1), g.player(2), 100, 10),
        "server 10 / client 32: send 10 caps at 160 blocks"
    );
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
        vec![(
            cb::MOVE_ENTITY_POS,
            [id, hex("03000204cd00000000")].concat()
        )]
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
                vec![0],
                hex("00000000000000000000000000")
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
        vec![(
            cb::MOVE_ENTITY_POS,
            [id, hex("030002000000000000")].concat()
        )]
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

/// The position sync carries the head yaw in 26.4, so no `rotate_head` follows it there; 26.3's
/// sync has no head yaw and the head still goes out as its own packet.
#[test]
fn a_position_sync_carries_the_head_yaw() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut game, alpha, _bravo) = settled_pair();
            // The head follows one tick later (the entity tick runs after the tracker).
            game.send(
                2,
                Serverbound::MovePlayerRot(MovePlayerRot {
                    yaw: 90.0,
                    pitch: 0.0,
                    flags: move_flags::ON_GROUND,
                }),
            );
            game.send(2, Serverbound::ClientTickEnd(ClientTickEnd));
            game.ticks(1);
            let mark = packets(&alpha).len();
            // A new viewer forces a full position sync while the head yaw is still unsent.
            let _charlie = game.join(3, "Charlie", None, 10);
            game.tick();
            let sent = about(&alpha, mark, game.entity_id(2));
            let sync = sent
                .iter()
                .find(|(id, _)| *id == cb::ENTITY_POSITION_SYNC)
                .expect("a position sync")
                .1
                .clone();
            let sync = plank_protocol::decode_exact::<EntityPositionSync>(&sync).unwrap();
            assert_eq!(sync.head_yaw, 90.0, "{version}");
            let rotates = sent.iter().filter(|(id, _)| *id == cb::ROTATE_HEAD).count();
            if version == plank_data::GameVersion::V26_3 {
                assert_eq!(rotates, 1, "26.3 sends the head separately");
            } else {
                assert_eq!(rotates, 0, "26.4's sync carries it");
            }
        });
    }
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
fn player_input_is_stored_for_the_rider() {
    // M11d SK-R: the player-input packet's keys are kept on the player, forwarded to
    // `PlayerPort::set_ride_input` (the ridden mob reads them back in its travel).
    let (mut game, _alpha, _bravo) = settled_pair();
    let flags = input_flags::FORWARD | input_flags::LEFT | input_flags::JUMP | input_flags::SHIFT;
    game.send(2, Serverbound::PlayerInput(PlayerInput { flags }));
    let input = game.player(2).ride_input();
    assert!(input.forward && input.left && input.jump && input.sneak);
    assert!(!input.backward && !input.right && !input.sprint);
    // The next packet replaces the stored keys.
    game.send(
        2,
        Serverbound::PlayerInput(PlayerInput {
            flags: input_flags::SPRINT,
        }),
    );
    let input = game.player(2).ride_input();
    assert!(input.sprint && !input.forward && !input.sneak);
}

#[test]
fn riding_jump_command_stores_and_clears_the_charge() {
    // M11d SK-R: `START_RIDING_JUMP` keeps the charge (0 to 100) on the player,
    // `STOP_RIDING_JUMP` clears it.
    let (mut game, _alpha, _bravo) = settled_pair();
    let entity_id = game.entity_id(2);
    game.send(
        2,
        Serverbound::PlayerCommand(PlayerCommand {
            entity_id: VarInt(entity_id),
            action: VarInt(player_command_action::START_RIDING_JUMP),
            data: VarInt(100),
        }),
    );
    assert_eq!(game.player(2).jump_power(), 100.0);
    game.send(
        2,
        Serverbound::PlayerCommand(PlayerCommand {
            entity_id: VarInt(entity_id),
            action: VarInt(player_command_action::STOP_RIDING_JUMP),
            data: VarInt(0),
        }),
    );
    assert_eq!(game.player(2).jump_power(), 0.0);
}

#[test]
fn m11d_seam_riding_a_vehicle_move_is_applied_or_corrected() {
    let (mut game, _alpha, bravo) = settled_pair();
    let at = game.player(2).pos();
    // A boat: its first player passenger steers it.
    let boat = game
        .state
        .summon_entity("minecraft:oak_boat", at, None)
        .unwrap();
    let player_id = game.player(2).entity_id();
    {
        let (mut world, mut players) = game.state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            player_id,
            boat
        ));
    }
    // Mounting teleported the rider's client; its confirmation lets the vehicle moves in.
    let seat = game.player(2).pos();
    game.send(
        2,
        Serverbound::AcceptTeleportation(plank_protocol::packets::play::AcceptTeleportation {
            teleport_id: VarInt(2),
            x: seat.x,
            y: seat.y,
            z: seat.z,
            yaw: 0.0,
            pitch: 0.0,
        }),
    );
    let mark = packets(&bravo).len();
    let packet = |x: f64, y: f64| {
        Serverbound::MoveVehicle(plank_protocol::packets::play::MoveVehicle {
            x,
            y,
            z: at.z,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
        })
    };
    // An accepted move: the vehicle goes where the client put it.
    game.send(2, packet(at.x, at.y + 1.0));
    let moved = game
        .state
        .block_changes
        .context
        .entities
        .get(boat)
        .unwrap()
        .base
        .pos;
    assert!((moved.y - (at.y + 1.0)).abs() < 1.0e-6, "{moved:?}");
    // A move too fast for the vehicle's motion is refused and corrected.
    game.send(2, packet(at.x + 50.0, at.y + 1.0));
    let kept = game
        .state
        .block_changes
        .context
        .entities
        .get(boat)
        .unwrap()
        .base
        .pos;
    assert_eq!(kept, moved);
    assert!(
        packets(&bravo)
            .iter()
            .skip(mark)
            .any(|(kind, _)| *kind == cb::MOVE_VEHICLE),
        "the correction packet"
    );
}

#[test]
fn paddle_boat_only_applies_for_the_controlling_rider() {
    fn paddles(game: &mut Game, boat: i32) -> Option<(bool, bool)> {
        plank_game::entity::vehicle::boat::paddle_state(&game.state.level_blocks(), boat)
    }
    // `handlePaddleBoat`: only the player controlling the boat (its first passenger)
    // sets the paddles; a bystander's and a second passenger's packets change nothing.
    let (mut game, _alpha, _bravo) = settled_pair();
    let at = game.player(2).pos();
    let boat = game
        .state
        .summon_entity("minecraft:oak_boat", at, None)
        .unwrap();
    assert_eq!(paddles(&mut game, boat), Some((false, false)));
    // Alpha (connection 1) does not ride the boat.
    game.send(
        1,
        Serverbound::PaddleBoat(plank_protocol::packets::play::PaddleBoat {
            left: true,
            right: true,
        }),
    );
    assert_eq!(
        paddles(&mut game, boat),
        Some((false, false)),
        "a bystander paddled"
    );
    let rider = game.player(2).entity_id();
    let second = game.player(1).entity_id();
    {
        let (mut world, mut players) = game.state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            rider,
            boat
        ));
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            second,
            boat
        ));
    }
    // The second passenger does not control the boat.
    game.send(
        1,
        Serverbound::PaddleBoat(plank_protocol::packets::play::PaddleBoat {
            left: true,
            right: true,
        }),
    );
    assert_eq!(
        paddles(&mut game, boat),
        Some((false, false)),
        "the second passenger paddled"
    );
    // The controlling rider (the first passenger) does.
    game.send(
        2,
        Serverbound::PaddleBoat(plank_protocol::packets::play::PaddleBoat {
            left: true,
            right: false,
        }),
    );
    assert_eq!(paddles(&mut game, boat), Some((true, false)));
    game.send(
        2,
        Serverbound::PaddleBoat(plank_protocol::packets::play::PaddleBoat {
            left: false,
            right: false,
        }),
    );
    assert_eq!(paddles(&mut game, boat), Some((false, false)));
}

#[test]
fn seen_advancements_opens_a_root_tab_and_clears_a_non_root_one() {
    use plank_protocol::packets::play::SeenAdvancementsAction;
    use plank_types::Identifier;

    let (mut game, alpha, _bravo) = settled_pair();
    let opened = |tab: &str| {
        Serverbound::SeenAdvancements(SeenAdvancements {
            action: SeenAdvancementsAction::OpenedTab,
            tab: Some(Identifier::parse(tab).unwrap()),
        })
    };
    let tabs = |recorder: &Recorder| {
        decoded::<SelectAdvancementsTab>(recorder, cb::SELECT_ADVANCEMENTS_TAB)
    };
    assert!(tabs(&alpha).is_empty(), "a tab was selected at join");
    let root = SelectAdvancementsTab {
        tab: Some(Identifier::minecraft("story/root").unwrap()),
    };
    game.send(1, opened("minecraft:story/root"));
    assert_eq!(tabs(&alpha), vec![root.clone()]);
    game.send(1, opened("minecraft:story/root"));
    assert_eq!(tabs(&alpha).len(), 1, "an unchanged tab is not resent");
    game.send(1, opened("minecraft:story/mine_stone"));
    assert_eq!(
        tabs(&alpha),
        vec![root, SelectAdvancementsTab { tab: None }],
        "a non-root tab clears the selection"
    );
    game.send(
        1,
        Serverbound::SeenAdvancements(SeenAdvancements {
            action: SeenAdvancementsAction::ClosedScreen,
            tab: None,
        }),
    );
    assert_eq!(tabs(&alpha).len(), 2, "closing the screen selects nothing");
    game.send(1, opened("minecraft:no/such_tab"));
    assert_eq!(tabs(&alpha).len(), 2, "an unknown tab selects nothing");
}

#[test]
fn change_game_mode_needs_the_gamemaster_level() {
    let (mut game, _alpha, bravo) = settled_pair();
    assert_eq!(game.player(2).game_mode(), GameMode::Creative);
    let mark = packets(&bravo).len();
    game.send(
        2,
        Serverbound::ChangeGameMode(ChangeGameMode { mode: VarInt(0) }),
    );
    assert_eq!(
        game.player(2).game_mode(),
        GameMode::Creative,
        "a non-operator changed its mode"
    );
    assert!(
        packets(&bravo)[mark..]
            .iter()
            .all(|(id, _)| *id != cb::GAME_EVENT)
    );
    game.state.console_command("op Bravo");
    game.send(
        2,
        Serverbound::ChangeGameMode(ChangeGameMode { mode: VarInt(0) }),
    );
    assert_eq!(game.player(2).game_mode(), GameMode::Survival);
    let events: Vec<GameEvent> = packets(&bravo)[mark..]
        .iter()
        .filter(|(id, _)| *id == cb::GAME_EVENT)
        .map(|(_, body)| plank_protocol::decode_exact::<GameEvent>(body).unwrap())
        .collect();
    assert_eq!(
        events,
        vec![GameEvent {
            event: plank_protocol::packets::play::game_event::CHANGE_GAME_MODE,
            param: 0.0,
        }]
    );
    let chats: Vec<SystemChat> = packets(&bravo)[mark..]
        .iter()
        .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
        .map(|(_, body)| plank_protocol::decode_exact::<SystemChat>(body).unwrap())
        .collect();
    assert!(
        chats.iter().any(|chat| chat.content
            == TextComponent::translatable(
                "commands.gamemode.success.self",
                vec![TextComponent::translatable("gameMode.survival", vec![])]
            )),
        "no success feedback: {chats:?}"
    );
    // An out-of-range id is survival (the by-id table's zero default).
    game.send(
        2,
        Serverbound::ChangeGameMode(ChangeGameMode { mode: VarInt(1) }),
    );
    assert_eq!(game.player(2).game_mode(), GameMode::Creative);
    game.send(
        2,
        Serverbound::ChangeGameMode(ChangeGameMode { mode: VarInt(99) }),
    );
    assert_eq!(game.player(2).game_mode(), GameMode::Survival);
}

#[test]
fn change_difficulty_is_ignored_and_lock_difficulty_needs_gamemaster() {
    // Paper: a client's difficulty change never applies (per-level difficulty), even
    // for operators; locking does apply, for gamemasters only.
    let (mut game, alpha, bravo) = settled_pair();
    let changes = |recorder: &Recorder, mark: usize| {
        packets(recorder)[mark..]
            .iter()
            .filter(|(id, _)| *id == cb::CHANGE_DIFFICULTY)
            .map(|(_, body)| plank_protocol::decode_exact::<ChangeDifficulty>(body).unwrap())
            .collect::<Vec<_>>()
    };
    let alpha_mark = packets(&alpha).len();
    let bravo_mark = packets(&bravo).len();
    game.send(
        2,
        Serverbound::ChangeDifficulty(ServerboundChangeDifficulty {
            difficulty: VarInt(3),
        }),
    );
    game.state.console_command("op Alpha");
    game.send(
        1,
        Serverbound::ChangeDifficulty(ServerboundChangeDifficulty {
            difficulty: VarInt(3),
        }),
    );
    assert!(changes(&alpha, alpha_mark).is_empty());
    assert!(changes(&bravo, bravo_mark).is_empty());
    game.send(
        2,
        Serverbound::LockDifficulty(LockDifficulty { locked: true }),
    );
    assert!(
        changes(&bravo, bravo_mark).is_empty(),
        "a non-operator locked"
    );
    game.send(
        1,
        Serverbound::LockDifficulty(LockDifficulty { locked: true }),
    );
    let locked = ChangeDifficulty {
        difficulty: VarInt(1),
        locked: true,
    };
    assert_eq!(changes(&alpha, alpha_mark), vec![locked.clone()]);
    assert_eq!(changes(&bravo, bravo_mark), vec![locked]);
    game.send(
        2,
        Serverbound::LockDifficulty(LockDifficulty { locked: false }),
    );
    assert_eq!(
        changes(&bravo, bravo_mark).len(),
        1,
        "a non-operator unlocked"
    );
    game.send(
        1,
        Serverbound::LockDifficulty(LockDifficulty { locked: false }),
    );
    assert_eq!(
        changes(&alpha, alpha_mark)[1],
        ChangeDifficulty {
            difficulty: VarInt(1),
            locked: false,
        }
    );
}

#[test]
fn teleport_to_entity_is_for_spectators_only() {
    let (mut game, _alpha, _bravo) = settled_pair();
    let bravo_id = GameProfile::offline("Bravo").id;
    let alpha_id = GameProfile::offline("Alpha").id;
    let own = game.player(2).pos();
    game.send(
        2,
        Serverbound::TeleportToEntity(TeleportToEntity { entity: alpha_id }),
    );
    assert_eq!(game.player(2).pos(), own, "a non-spectator teleported");
    game.state.console_command("op Alpha");
    game.send(
        1,
        Serverbound::ChangeGameMode(ChangeGameMode { mode: VarInt(3) }),
    );
    assert!(game.player(1).is_spectator());
    let before = game.player(1).pos();
    game.send(
        1,
        Serverbound::TeleportToEntity(TeleportToEntity {
            entity: uuid::Uuid::nil(),
        }),
    );
    assert_eq!(game.player(1).pos(), before, "an unknown entity teleported");
    let target = game.player(2).pos();
    game.send(
        1,
        Serverbound::TeleportToEntity(TeleportToEntity { entity: bravo_id }),
    );
    assert_eq!(game.player(1).pos(), target);
}

#[test]
fn play_ping_request_is_answered_with_the_same_time() {
    use plank_protocol::packets::play::{PingRequest as PlayPingRequest, PongResponse};

    let (mut game, alpha, bravo) = settled_pair();
    let alpha_mark = packets(&alpha).len();
    let bravo_mark = packets(&bravo).len();
    game.send(
        2,
        Serverbound::PingRequest(PlayPingRequest { time: -0x1234_5678 }),
    );
    let pongs: Vec<PongResponse> = packets(&bravo)[bravo_mark..]
        .iter()
        .filter(|(id, _)| *id == cb::PONG_RESPONSE)
        .map(|(_, body)| plank_protocol::decode_exact::<PongResponse>(body).unwrap())
        .collect();
    assert_eq!(pongs, vec![PongResponse { time: -0x1234_5678 }]);
    assert!(
        packets(&alpha)[alpha_mark..]
            .iter()
            .all(|(id, _)| *id != cb::PONG_RESPONSE),
        "the pong went to another player"
    );
}

#[test]
fn keep_alive_goes_out_every_15_seconds_and_the_answer_rearms_it() {
    // `ServerCommonPacketListenerImpl.keepConnectionAlive`: a challenge every
    // 15000 ms while none is pending; an unanswered one kicks at the next due tick.
    use plank_protocol::packets::play::{KeepAlive as KeepAliveChallenge, KeepAliveResponse};

    let (mut game, alpha, bravo) = settled_pair();
    let challenges = |recorder: &Recorder| decoded::<KeepAliveChallenge>(recorder, cb::KEEP_ALIVE);
    assert!(challenges(&alpha).is_empty() && challenges(&bravo).is_empty());
    let start = Instant::now();
    game.state.tick(start + Duration::from_secs(14));
    assert!(
        challenges(&alpha).is_empty() && challenges(&bravo).is_empty(),
        "a challenge before 15 seconds"
    );
    game.state.tick(start + Duration::from_secs(16));
    let alpha_challenges = challenges(&alpha);
    let bravo_challenges = challenges(&bravo);
    assert_eq!(alpha_challenges.len(), 1, "no challenge at 16 seconds");
    assert_eq!(bravo_challenges.len(), 1);
    // Answered challenges rearm the interval for both players.
    game.send(
        1,
        Serverbound::KeepAlive(KeepAliveResponse {
            id: alpha_challenges[0].id,
        }),
    );
    game.send(
        2,
        Serverbound::KeepAlive(KeepAliveResponse {
            id: bravo_challenges[0].id,
        }),
    );
    game.state.tick(start + Duration::from_secs(16 + 14));
    assert_eq!(
        challenges(&alpha).len(),
        1,
        "a challenge before the next 15 seconds"
    );
    game.state.tick(start + Duration::from_secs(16 + 16));
    assert_eq!(challenges(&alpha).len(), 2);
    assert_eq!(challenges(&bravo).len(), 2);
}

#[test]
fn bundles_are_wrapped_in_paired_delimiters() {
    // Every bundle a client receives opens and closes with `bundle_delimiter`
    // (the delimiters toggle), and the pairing of a newly seen player carries its
    // `add_entity` inside one bundle.
    let (_game, alpha, bravo) = settled_pair();
    for recorder in [&alpha, &bravo] {
        let sent = packets(recorder);
        let mut depth = 0;
        let mut bundles = 0;
        for (id, _) in &sent {
            if *id == cb::BUNDLE_DELIMITER {
                depth ^= 1;
                if depth == 1 {
                    bundles += 1;
                }
            }
        }
        assert_eq!(depth, 0, "an unclosed bundle in {sent:?}");
        assert!(bundles >= 1, "no bundle at all");
    }
    let sent = packets(&alpha);
    assert!(
        sent.windows(2)
            .any(|pair| pair[0].0 == cb::BUNDLE_DELIMITER && pair[1].0 == cb::ADD_ENTITY),
        "no bundle opens with an add_entity"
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
    let pairing = game.state.tracking.tracked[&2]
        .pairing_bundle(game.player(2), &rustc_hash::FxHashMap::default());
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
            WaypointIcon::default_style(),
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
            WaypointIcon::default_style(),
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
            WaypointIcon::default_style(),
            WaypointData::Vec3i { x, y: -60, z: -9 },
        )
    };
    // Capture lines 541-543.
    assert_eq!(
        waypoints_since(&alpha, mark),
        vec![update(9), update(8), update(9)]
    );
}

/// A server-side move (vanilla's `setPosRaw`: a push, a fall, a teleport the
/// client never walked) reaches the other player's waypoint on the next tracking
/// pass, with no client movement packet in between.
#[test]
fn a_server_side_move_relays_a_waypoint_update() {
    let (mut game, alpha, _bravo) = settled_pair();
    let uuid = GameProfile::offline("Bravo").id;
    let mark = packets(&alpha).len();
    game.state
        .players
        .get_mut(&2)
        .unwrap()
        .teleport_to_destination(Vec3::new(9.5, -60.0, -8.5), Vec3::ZERO, 0.0, 0.0, 0);
    game.tick();
    assert_eq!(
        waypoints_since(&alpha, mark),
        vec![waypoint(
            WaypointOperation::Update,
            uuid,
            WaypointIcon::default_style(),
            WaypointData::Vec3i {
                x: 9,
                y: -60,
                z: -9
            },
        )]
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

/// `locator_bar` (`ServerWaypointManager.isLocatorBarEnabledFor` and
/// `MinecraftServer.onGameRuleChanged`): off drops every link with an untrack and stops new
/// ones, on again remakes them.
#[test]
fn the_locator_bar_rule_gates_waypoint_links() {
    let (mut game, alpha, bravo) = settled_pair();
    let alpha_uuid = GameProfile::offline("Alpha").id;
    let bravo_uuid = GameProfile::offline("Bravo").id;
    let mark_a = packets(&alpha).len();
    let mark_b = packets(&bravo).len();
    game.state.console_command("gamerule locator_bar false");
    let dropped = waypoints_since(&alpha, mark_a);
    assert!(
        dropped.iter().any(|w| {
            w.operation == WaypointOperation::Untrack
                && w.waypoint.id == WaypointId::Uuid(bravo_uuid)
        }),
        "{dropped:?}"
    );
    let dropped = waypoints_since(&bravo, mark_b);
    assert!(
        dropped.iter().any(|w| {
            w.operation == WaypointOperation::Untrack
                && w.waypoint.id == WaypointId::Uuid(alpha_uuid)
        }),
        "{dropped:?}"
    );
    // A move while off sends no waypoint.
    let mark_a = packets(&alpha).len();
    let mark_b = packets(&bravo).len();
    game.walk(2, Vec3::new(8.8, -60.0, -8.5), true);
    game.ticks(2);
    assert!(waypoints_since(&alpha, mark_a).is_empty());
    assert!(waypoints_since(&bravo, mark_b).is_empty());
    // On again: every player's links are remade.
    game.state.console_command("gamerule locator_bar true");
    let remade = waypoints_since(&alpha, mark_a);
    assert!(
        remade.iter().any(|w| {
            w.operation == WaypointOperation::Track && w.waypoint.id == WaypointId::Uuid(bravo_uuid)
        }),
        "{remade:?}"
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
    let step = |x| PositionPath::Stepped {
        steps: vec![PositionStep {
            position: Vec3::new(x, 0.0, 0.0),
            tick_offset: VarInt(2),
        }],
        start_immediately: false,
    };
    assert_eq!(
        encode_delta(base, &step(0.3)),
        Some(VecDelta::Stepped {
            steps: vec![DeltaStep {
                ticks: 2,
                xa: 1229,
                ya: 0,
                za: 0
            }],
            start_immediately: false,
        })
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

// ---------------------------------------------------------------------------------------------
// Attributes (M10 D21)
// ---------------------------------------------------------------------------------------------

/// The `update_attributes` bodies about `entity` that `recorder` got after `mark`.
fn attribute_updates(recorder: &Recorder, mark: usize, entity: i32) -> Vec<Vec<u8>> {
    about(recorder, mark, entity)
        .into_iter()
        .filter(|(packet, _)| *packet == cb::UPDATE_ATTRIBUTES)
        .map(|(_, body)| body)
        .collect()
}

fn stack(name: &str) -> plank_items::ItemStack {
    plank_items::ItemStack::of(plank_items::ItemId::from_name(name).unwrap(), 1)
}

fn set_item(game: &mut Game, connection: ConnectionId, index: usize, item: plank_items::ItemStack) {
    game.state
        .players
        .get_mut(&connection)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(index, item);
}

/// A capture body re-addressed to `entity_id`, its attributes sorted by id.
fn capture_for(entity_id: i32, name: &str) -> Vec<u8> {
    attributes_body(entity_id, attribute_set(&m10_fixture(name)))
}

fn select_slot(game: &mut Game, connection: ConnectionId, slot: i16) {
    game.send(
        connection,
        Serverbound::SetCarriedItem(plank_protocol::packets::play::SetCarriedItem { slot }),
    );
}

#[test]
fn held_sword_sends_update_attributes() {
    let (mut game, alpha, bravo) = settled_pair();
    set_item(&mut game, 2, 1, stack("minecraft:diamond_sword"));
    game.tick();
    let entity = game.entity_id(2);
    let (alpha_mark, bravo_mark) = (packets(&alpha).len(), packets(&bravo).len());
    select_slot(&mut game, 2, 1);
    // Packet time: the trackers see the sword at once, the attributes wait for the tracker.
    assert!(
        packets(&alpha)[alpha_mark..]
            .iter()
            .any(|(id, _)| *id == cb::SET_EQUIPMENT)
    );
    assert!(attribute_updates(&alpha, alpha_mark, entity).is_empty());
    game.ticks(2);
    // S19: `attack_speed base 4 [minecraft:base_attack_speed -2.4000000953674316 op 0]`, to
    // the trackers and to the player itself.
    let sword = capture_for(entity, "update_attributes.sword_hotbar.bin");
    assert_eq!(
        attribute_updates(&alpha, alpha_mark, entity),
        std::slice::from_ref(&sword)
    );
    assert_eq!(
        attribute_updates(&bravo, bravo_mark, entity),
        std::slice::from_ref(&sword)
    );

    // A durability hit on the held sword is a changed stack: `attack_speed` again, the
    // modifier removed and re-added (S16), with the next tracker pass after the tick check.
    let alpha_mark = packets(&alpha).len();
    let mut damaged = stack("minecraft:diamond_sword");
    damaged.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int(1),
    );
    set_item(&mut game, 2, 1, damaged);
    game.ticks(3);
    assert_eq!(attribute_updates(&alpha, alpha_mark, entity), [sword]);

    // Back to the empty slot: `attack_speed base 4 []`.
    let alpha_mark = packets(&alpha).len();
    select_slot(&mut game, 2, 0);
    game.ticks(2);
    assert_eq!(
        attribute_updates(&alpha, alpha_mark, entity),
        [attributes_body(
            entity,
            vec![snapshot("minecraft:attack_speed", 4.0, &[])]
        )]
    );
}

#[test]
fn armor_toughness_from_equipment_matches_the_capture() {
    let (mut game, alpha, _bravo) = settled_pair();
    let entity = game.entity_id(2);
    let mark = packets(&alpha).len();
    // Equipment changed outside a packet is found by the tick check, synced a tick later.
    set_item(&mut game, 2, 38, stack("minecraft:diamond_chestplate"));
    game.ticks(3);
    assert_eq!(
        attribute_updates(&alpha, mark, entity),
        [capture_for(entity, "update_attributes.armor_chest.bin")]
    );
}

#[test]
fn creative_range_modifiers_match_the_capture() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", None, 10);
    game.ticks(10);
    let entity = game.entity_id(1);
    let mark = packets(&alpha).len();
    assert!(
        game.state
            .set_player_game_mode(1, plank_types::GameMode::Creative)
    );
    game.ticks(3);
    // The player's own snapshot: both ranges with their creative-mode modifiers.
    let own: Vec<Vec<u8>> = tracking_since(&alpha, mark)
        .into_iter()
        .filter(|(packet, _)| *packet == cb::UPDATE_ATTRIBUTES)
        .map(|(_, body)| body)
        .collect();
    assert_eq!(own, [capture_for(entity, "update_attributes.creative.bin")]);
}

#[test]
fn sync_set_registry_order() {
    use plank_items::components::attribute::{
        AttributeDisplay, AttributeEntry, AttributeOperation, EquipmentSlotGroup,
    };
    // S19's six-modifier stick: Paper lists the six attributes in a per-start hash order;
    // Plank sends them in registry order, the same set.
    let capture = attribute_set(&m10_fixture("update_attributes.multi.bin"));
    assert_eq!(capture.len(), 6);
    let entries: Vec<AttributeEntry> = capture
        .iter()
        .flat_map(|snapshot| {
            snapshot.modifiers.iter().map(|modifier| AttributeEntry {
                attribute: plank_items::registry::Ref::from_id(
                    u32::try_from(snapshot.attribute.0).unwrap(),
                )
                .unwrap(),
                id: modifier.id.clone(),
                amount: modifier.amount,
                operation: match modifier.operation.0 {
                    0 => AttributeOperation::AddValue,
                    1 => AttributeOperation::AddMultipliedBase,
                    _ => AttributeOperation::AddMultipliedTotal,
                },
                slot: EquipmentSlotGroup::Mainhand,
                display: AttributeDisplay::Default,
            })
        })
        .collect();
    let mut stick = stack("minecraft:stick");
    stick.set(
        plank_items::ComponentType::ATTRIBUTE_MODIFIERS,
        plank_items::ComponentValue::AttributeModifiers(Arc::new(entries)),
    );
    let (mut game, alpha, _bravo) = settled_pair();
    let entity = game.entity_id(2);
    let mark = packets(&alpha).len();
    set_item(&mut game, 2, 0, stick);
    game.ticks(3);
    let updates = attribute_updates(&alpha, mark, entity);
    assert_eq!(updates.len(), 1);
    let sent: UpdateAttributes = plank_protocol::decode_exact(&updates[0]).unwrap();
    let ids: Vec<i32> = sent.attributes.iter().map(|a| a.attribute.0).collect();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(ids, sorted, "registry order");
    assert_eq!(sent.attributes, capture);
}

/// Runs `/<text>` as `connection`.
fn run_command(game: &mut Game, connection: ConnectionId, text: &str) {
    game.send(
        connection,
        Serverbound::ChatCommand(plank_protocol::packets::play::command::ChatCommand {
            command: BoundedString(text.to_owned()),
        }),
    );
}

/// The translation keys of the system chat `recorder` got after `mark`.
fn feedback(recorder: &Recorder, mark: usize) -> Vec<String> {
    packets(recorder)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
        .map(|(_, body)| {
            let chat: plank_protocol::packets::play::SystemChat =
                plank_protocol::decode_exact(&body).unwrap();
            // Errors come wrapped in a red empty text: the first translation key anywhere.
            let debug = format!("{:?}", chat.content);
            debug
                .split_once("key: \"")
                .and_then(|(_, rest)| rest.split_once('"'))
                .map_or(debug.clone(), |(key, _)| key.to_owned())
        })
        .collect()
}

#[test]
fn attribute_command_base_and_modifiers() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", None, 10);
    assert!(
        game.state
            .admin
            .op(plank_ports::NameAndId::of(&GameProfile::offline("Alpha")))
    );
    game.ticks(10);
    let entity = game.entity_id(1);
    let armor = |game: &Game| game.player(1).living().attributes.value("minecraft:armor");

    let mark = packets(&alpha).len();
    let commands = [
        "attribute Alpha minecraft:armor base set 5",
        "attribute Alpha armor modifier add plank:a 2 add_value",
        "attribute Alpha armor modifier add plank:a 3 add_value",
        "attribute Alpha armor modifier add plank:b 0.5 add_multiplied_total",
    ];
    for text in commands {
        run_command(&mut game, 1, text);
    }
    assert_eq!(armor(&game), 10.5);
    let commands = [
        "attribute Alpha armor get",
        "attribute Alpha armor base get 10",
        "attribute Alpha armor modifier value get plank:a",
        "attribute Alpha armor modifier remove plank:a",
        "attribute Alpha armor modifier remove plank:a",
        "attribute Alpha armor base reset",
        "attribute Alpha minecraft:follow_range get",
    ];
    for text in commands {
        run_command(&mut game, 1, text);
    }
    assert_eq!(
        feedback(&alpha, mark),
        [
            "commands.attribute.base_value.set.success",
            "commands.attribute.modifier.add.success",
            "commands.attribute.failed.modifier_already_present",
            "commands.attribute.modifier.add.success",
            "commands.attribute.value.get.success",
            "commands.attribute.base_value.get.success",
            "commands.attribute.modifier.value.get.success",
            "commands.attribute.modifier.remove.success",
            "commands.attribute.failed.no_modifier",
            "commands.attribute.base_value.reset.success",
            "commands.attribute.failed.no_attribute",
        ]
    );
    assert_eq!(armor(&game), 0.0);
    assert!(
        game.player(1)
            .living()
            .attributes
            .has_modifier("minecraft:armor", "plank:b")
    );
    // The changed armor is synced at the next tracker pass, its modifiers as they stand.
    game.ticks(2);
    let id = varint(entity);
    let updates: Vec<Vec<u8>> = tracking_since(&alpha, mark)
        .into_iter()
        .filter(|(packet, body)| *packet == cb::UPDATE_ATTRIBUTES && body.starts_with(&id))
        .map(|(_, body)| body)
        .collect();
    assert_eq!(
        updates,
        [attributes_body(
            entity,
            vec![snapshot("minecraft:armor", 0.0, &[("plank:b", 0.5, 2)])]
        )]
    );
}

/// A node of a `commands` packet as text: kind, name, parser and suggestions, flags, then its
/// children sorted by name.
fn render_node(tree: &plank_protocol::packets::play::command::Commands, index: usize) -> String {
    use plank_protocol::packets::play::command::CommandNodeKind;
    let node = &tree.nodes[index];
    let head = match &node.kind {
        CommandNodeKind::Root => "root".to_owned(),
        CommandNodeKind::Literal { name } => format!("literal {name}"),
        CommandNodeKind::Argument {
            name,
            parser,
            suggestions,
        } => format!("argument {name} {parser:?} {suggestions:?}"),
    };
    let mut children: Vec<String> = node
        .children
        .iter()
        .map(|&child| render_node(tree, usize::try_from(child).unwrap()))
        .collect();
    children.sort();
    format!(
        "{head} exec={} restricted={} redirect={:?} [{}]",
        node.executable,
        node.restricted,
        node.redirect,
        children.join(", ")
    )
}

fn root_child(tree: &plank_protocol::packets::play::command::Commands, name: &str) -> usize {
    use plank_protocol::packets::play::command::CommandNodeKind;
    tree.nodes[0]
        .children
        .iter()
        .map(|&child| usize::try_from(child).unwrap())
        .find(|&child| {
            matches!(&tree.nodes[child].kind, CommandNodeKind::Literal { name: n } if n == name)
        })
        .unwrap_or_else(|| panic!("no root {name}"))
}

#[test]
fn attribute_command_tree_matches_paper() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/26.3/m6/commands.op2.bin");
    let bytes = std::fs::read(path).unwrap();
    let mut input = bytes.as_slice();
    let mut paper = plank_protocol::packets::play::command::Commands::decode_for(
        plank_data::GameVersion::V26_3,
        &mut input,
    )
    .unwrap();
    assert!(input.is_empty());
    let adapter = plank_protocol::version::VersionAdapter::explicit(
        plank_data::GameVersion::V26_4,
        plank_data::GameVersion::V26_3,
    );
    plank_protocol::version::VersionTranslate::translate(&mut paper, &adapter.ids_to_canonical())
        .unwrap();
    let registry = crate::game::commands::CommandRegistry::vanilla();
    let plank = crate::game::commands::tree::commands_packet(registry.dispatcher(), 2);
    assert_eq!(
        render_node(&plank, root_child(&plank, "attribute")),
        render_node(&paper, root_child(&paper, "attribute"))
    );
}

/// Randomized ticks with three players walking, being damaged, poisoned, healed and given
/// items. Damage sources are resolved on demand, and test builds compare every answer with
/// the list that used to be rebuilt before each body; this scenario drives that comparison
/// over random player changes.
#[test]
fn random_living_ticks_keep_the_shared_damage_sources_fresh() {
    use plank_protocol::packets::play;

    let mut game = game(2);
    let names = ["Alpha", "Bravo", "Charlie"];
    for (index, name) in names.iter().enumerate() {
        let x = 6.5 + 4.0 * f64::from(u32::try_from(index).unwrap());
        game.join(
            u64::try_from(index).unwrap() + 1,
            name,
            Some(stored_at([x, -60.0, 7.5], true)),
            2,
        );
    }
    let mut seed = 0x1234_5678_u64;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u32::try_from(seed >> 33).unwrap()
    };
    let mut sequence = 0;
    for _ in 0..120 {
        let player = u64::from(next() % 3) + 1;
        let name = names[usize::try_from(player - 1).unwrap()];
        match next() % 11 {
            0 => {
                let pos = game.player(player).pos();
                let dx = f64::from(next() % 3) - 1.0;
                let dz = f64::from(next() % 3) - 1.0;
                game.walk(
                    player,
                    Vec3::new(pos.x + dx * 0.1, pos.y, pos.z + dz * 0.1),
                    true,
                );
            }
            1 => game
                .state
                .console_command(&format!("damage {name} {}", next() % 5 + 1)),
            2 => game
                .state
                .console_command(&format!("effect give {name} poison 6 3")),
            3 => game
                .state
                .console_command(&format!("effect give {name} regeneration 6 3")),
            4 => game
                .state
                .console_command(&format!("give {name} minecraft:diamond_sword 1")),
            5 => game.send(player, Serverbound::Punch(Punch)),
            6 => {
                // A spear in the main hand, then the stab action (which charges it).
                game.state
                    .console_command(&format!("give {name} minecraft:iron_spear 1"));
                game.send(
                    player,
                    Serverbound::PlayerAction(play::PlayerAction {
                        action: play::PlayerActionKind::Stab,
                        pos: BlockPos::new(0, 0, 0),
                        face: 0,
                        sequence: VarInt(sequence),
                    }),
                );
                sequence += 1;
            }
            7 => {
                // A shield, then the use that raises it (and stops on a hit).
                game.state
                    .console_command(&format!("give {name} minecraft:shield 1"));
                game.send(
                    player,
                    Serverbound::UseItem(play::UseItem {
                        hand: play::InteractionHand::MainHand,
                        sequence: VarInt(sequence),
                        yaw: 0.0,
                        pitch: 0.0,
                    }),
                );
                sequence += 1;
            }
            8 => game.state.console_command(&format!("kill {name}")),
            9 => game.state.console_command(&format!(
                "gamemode {} {name}",
                if next() & 1 == 0 {
                    "creative"
                } else {
                    "survival"
                }
            )),
            _ => game.state.console_command(&format!(
                "tp {name} {} -60 {}",
                next() % 16,
                next() % 16
            )),
        }
        game.tick();
    }
}

/// `Entity.needsSync` opens the update pass off the 2-tick interval (`UPDATE_INTERVAL`) in
/// both versions (`ServerEntity.java` 131 in each); 26.4 also starts the first step at once
/// (`SteppedInterpolationTracker.getPositionPath`) and drops the flag from the next pass,
/// while 26.3's wire has no flag.
#[test]
fn a_needs_sync_mark_opens_the_update_in_both_versions() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let modern = version == plank_data::GameVersion::V26_4;
            let mut game = game(2);
            let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
            game.join(2, "Bravo", Some(stored_at([8.5, -60.0, -8.5], true)), 10);
            game.ticks(10);
            // An odd tick count: the 2-tick interval is not due at the next pass.
            while game.state.tracking.tracked[&2]
                .tick_count
                .is_multiple_of(UPDATE_INTERVAL)
            {
                game.tick();
            }
            let entity = game.entity_id(2);
            game.walk(2, Vec3::new(8.5, -60.0, -7.5), true);
            // Settle the ground state first: the join echo left Bravo not on the
            // ground, so the first pass after the walk syncs the ground change;
            // the marked pass below must be the one that steps.
            while !game.state.tracking.tracked[&2]
                .tick_count
                .is_multiple_of(UPDATE_INTERVAL)
            {
                game.tick();
            }
            game.tick();
            while game.state.tracking.tracked[&2]
                .tick_count
                .is_multiple_of(UPDATE_INTERVAL)
            {
                game.tick();
            }
            // A fresh move for the marked pass to step (the settle above sent the
            // previous one).
            game.walk(2, Vec3::new(8.5, -60.0, -6.5), true);
            game.state
                .players
                .get_mut(&2)
                .unwrap()
                .vitals_mut()
                .body
                .needs_sync = true;
            let mark = packets(&alpha).len();
            game.tick();
            let sent = about(&alpha, mark, entity);
            let packet = sent
                .iter()
                .find(|(id, _)| [cb::MOVE_ENTITY_POS, cb::MOVE_ENTITY_POS_ROT].contains(id))
                .expect("the marked move");
            let VecDelta::Stepped {
                steps,
                start_immediately,
            } = move_delta(packet)
            else {
                panic!("a stepped move");
            };
            assert_eq!(steps.len(), 1);
            assert_eq!(steps[0].ticks, 1, "one tick since the last step");
            assert_eq!(start_immediately, modern, "{version}");
            // The mark is consumed: the next pass starts its step normally.
            game.walk(2, Vec3::new(8.5, -60.0, -5.5), true);
            let mark = packets(&alpha).len();
            game.tick();
            let sent = about(&alpha, mark, entity);
            let packet = sent
                .iter()
                .find(|(id, _)| [cb::MOVE_ENTITY_POS, cb::MOVE_ENTITY_POS_ROT].contains(id))
                .expect("the next move");
            let VecDelta::Stepped {
                start_immediately, ..
            } = move_delta(packet)
            else {
                panic!("a stepped move");
            };
            assert!(!start_immediately, "the flag was cleared");
        });
    }
}

/// A settled two-player game after an entity-phase mark: `players_common_tick` latched the
/// marks, the mark was set as the entity phase does, and the pass of the same tick ran.
/// Returns the game, Alpha's recorder, Bravo's entity id and what Alpha got since the pass.
fn after_an_entity_phase_mark() -> (Game, Recorder, i32, Vec<(i32, Vec<u8>)>) {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    game.join(2, "Bravo", Some(stored_at([8.5, -60.0, -8.5], true)), 10);
    game.ticks(10);
    // An odd tick count: the 2-tick interval is not due at the next pass.
    while game.state.tracking.tracked[&2]
        .tick_count
        .is_multiple_of(UPDATE_INTERVAL)
    {
        game.tick();
    }
    game.walk(2, Vec3::new(8.5, -60.0, -7.5), true);
    // Settle the ground state first (the join echo left Bravo not on the ground, so
    // the first pass after the walk syncs the ground change).
    while !game.state.tracking.tracked[&2]
        .tick_count
        .is_multiple_of(UPDATE_INTERVAL)
    {
        game.tick();
    }
    game.tick();
    while game.state.tracking.tracked[&2]
        .tick_count
        .is_multiple_of(UPDATE_INTERVAL)
    {
        game.tick();
    }
    // The entity phase starts (latches) and a mark is set in it.
    game.state.players_common_tick();
    game.state
        .players
        .get_mut(&2)
        .unwrap()
        .vitals_mut()
        .body
        .needs_sync = true;
    let entity = game.entity_id(2);
    let mark = packets(&alpha).len();
    let ServerState {
        players,
        tracking,
        world,
        ..
    } = &mut game.state;
    tracking.tick(
        players,
        &world.chunks,
        &[],
        &rustc_hash::FxHashMap::default(),
        false,
    );
    let sent = packets(&alpha).into_iter().skip(mark).collect();
    (game, alpha, entity, sent)
}

/// The mark is latched as the entity phase found it (`common_tick_body`): a mark set during
/// the phase does not open that tick's pass, and survives it; both versions.
#[test]
fn a_mark_set_in_the_entity_phase_does_not_open_that_pass() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (game, _alpha, _entity, sent) = after_an_entity_phase_mark();
            assert!(
                !sent
                    .iter()
                    .any(|(id, _)| { [cb::MOVE_ENTITY_POS, cb::MOVE_ENTITY_POS_ROT].contains(id) }),
                "{version}: the pass does not read a mark set during the phase: {sent:?}"
            );
            assert!(game.state.players[&2].vitals().body.needs_sync);
        });
    }
}

/// Then it opens the next pass, exactly once: the 26.4 step starts at once, the following
/// due pass carries no flag; both versions.
#[test]
fn a_mark_set_in_the_entity_phase_opens_the_next_pass_once() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let modern = version == plank_data::GameVersion::V26_4;
            let (mut game, alpha, entity, _) = after_an_entity_phase_mark();
            game.walk(2, Vec3::new(8.5, -60.0, -6.5), true);
            let mark = packets(&alpha).len();
            game.tick();
            let sent = about(&alpha, mark, entity);
            let moves: Vec<&(i32, Vec<u8>)> = sent
                .iter()
                .filter(|(id, _)| [cb::MOVE_ENTITY_POS, cb::MOVE_ENTITY_POS_ROT].contains(id))
                .collect();
            assert_eq!(moves.len(), 1, "{version}: {sent:?}");
            assert!(
                matches!(
                    move_delta(moves[0]),
                    VecDelta::Stepped {
                        start_immediately,
                        ..
                    } if start_immediately == modern
                ),
                "{version}: {:?}",
                move_delta(moves[0])
            );
            // Exactly once: the following due pass carries no flag.
            while !game.state.tracking.tracked[&2]
                .tick_count
                .is_multiple_of(UPDATE_INTERVAL)
            {
                game.tick();
            }
            game.walk(2, Vec3::new(8.5, -60.0, -5.5), true);
            let mark = packets(&alpha).len();
            game.tick();
            let sent = about(&alpha, mark, entity);
            let packet = sent
                .iter()
                .find(|(id, _)| [cb::MOVE_ENTITY_POS, cb::MOVE_ENTITY_POS_ROT].contains(id))
                .expect("the next move");
            assert!(
                matches!(
                    move_delta(packet),
                    VecDelta::Stepped {
                        start_immediately: false,
                        ..
                    }
                ),
                "{version}: the mark counted once"
            );
        });
    }
}

/// Going to bed zeroes the motion with the mark: the viewers get that zero
/// `set_entity_motion` (the official motion block runs on `needsSync` too).
#[test]
fn going_to_bed_sends_its_zero_motion() {
    use plank_game::world::BlockWorld;

    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    game.join(2, "Bravo", Some(stored_at([8.5, -60.0, -8.5], true)), 10);
    game.ticks(10);
    let rider = game.state.players[&2].entity_id();
    // A push first, so the last motion sent to the viewers is not zero.
    game.state.push_player(rider, Vec3::new(0.0, 0.5, 0.0));
    game.tick();
    let feet = game.state.players[&2].pos();
    #[allow(clippy::cast_possible_truncation, reason = "test coordinates")]
    let (x, y, z) = (
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32,
    );
    let bed = plank_data::blocks::block("minecraft:red_bed").unwrap();
    let foot = bed
        .state_with(&[("facing", "south"), ("part", "foot")])
        .unwrap();
    let head = bed
        .state_with(&[("facing", "south"), ("part", "head")])
        .unwrap();
    let foot_pos = BlockPos::new(x, y, z);
    let head_pos = BlockPos::new(x, y, z + 1);
    assert!(game.state.level_blocks().set_block_default(
        foot_pos,
        foot,
        plank_game::world::flags::UpdateFlags::ALL
    ));
    assert!(game.state.level_blocks().set_block_default(
        head_pos,
        head,
        plank_game::world::flags::UpdateFlags::ALL
    ));
    game.state.start_sleep(2, head_pos);
    assert!(game.state.players[&2].vitals().body.needs_sync);
    let mark = packets(&alpha).len();
    game.tick();
    let motions: Vec<SetEntityMotion> = packets(&alpha)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::SET_ENTITY_MOTION)
        .map(|(_, body)| plank_protocol::decode_exact::<SetEntityMotion>(&body).unwrap())
        .collect();
    assert!(
        motions
            .iter()
            .any(|m| m.entity_id.0 == rider && m.velocity.0 == Vec3::ZERO),
        "{motions:?}"
    );
}

/// The official `needsSync` places that reach a player mark it: a load, a push and a
/// knockback (the jump is pinned in the movement tests, the bed in the sleep test).
#[test]
fn every_needs_sync_place_marks_the_player() {
    let mut game = game(2);
    game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    let mut survival = stored_at([8.5, -60.0, -8.5], true);
    survival.game_type = Some(0);
    game.join(2, "Bravo", Some(survival), 10);
    let body = |game: &Game| game.state.players[&2].vitals().body.clone();
    let clear = |game: &mut Game| {
        game.state
            .players
            .get_mut(&2)
            .unwrap()
            .vitals_mut()
            .body
            .needs_sync = false;
    };
    // Load: a player from disk sets it.
    assert!(body(&game).needs_sync, "load");
    clear(&mut game);
    // Push.
    let rider = game.state.players[&2].entity_id();
    game.state.push_player(rider, Vec3::new(0.0, 0.1, 0.0));
    assert!(body(&game).needs_sync, "push");
    clear(&mut game);
    // Knockback: a hurt from a position pushes (Bravo plays survival: creative takes none).
    let pushing = DamageSource {
        position: Some(Vec3::new(6.5, -60.0, -8.5)),
        ..DamageSource::of("minecraft:mob_attack")
    };
    game.state.hurt_player(rider, &pushing, 1.0);
    assert!(body(&game).needs_sync, "knockback");
    clear(&mut game);
}

/// A hurt without a knockback (`no_knockback`: `generic`) is `markHurt` alone: `needsSync`
/// stays off, so the viewers get the victim's motion once, not a second time from the
/// `needsSync` block.
#[test]
fn a_hurt_without_knockback_sends_one_motion() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    let mut survival = stored_at([8.5, -60.0, -8.5], true);
    survival.game_type = Some(0);
    game.join(2, "Bravo", Some(survival), 10);
    game.ticks(10);
    let victim = game.state.players[&2].entity_id();
    game.state
        .players
        .get_mut(&2)
        .unwrap()
        .vitals_mut()
        .body
        .needs_sync = false;
    let mark = packets(&alpha).len();
    game.state
        .hurt_player(victim, &DamageSource::of("minecraft:generic"), 1.0);
    let body = &game.state.players[&2].vitals().body;
    assert!(body.hurt_marked && !body.needs_sync);
    // A motion away from the last one sent, so the `needsSync` block would send it.
    game.state
        .players
        .get_mut(&2)
        .unwrap()
        .vitals_mut()
        .body
        .motion = Vec3::new(0.0, -0.3, 0.0);
    game.ticks(3);
    let motions = packets(&alpha)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::SET_ENTITY_MOTION)
        .map(|(_, body)| plank_protocol::decode_exact::<SetEntityMotion>(&body).unwrap())
        .filter(|motion| motion.entity_id.0 == victim)
        .count();
    assert_eq!(motions, 1);
}

// ---------------------------------------------------------------------------------------------
// Pairing bundles of a vehicle and its player rider (tracking review 2)
// ---------------------------------------------------------------------------------------------

/// The bundles (between delimiter pairs) among the packets recorded after `mark`.
fn bundles_since(recorder: &Recorder, mark: usize) -> Vec<Vec<(i32, Vec<u8>)>> {
    let mut bundles = Vec::new();
    let mut current: Option<Vec<(i32, Vec<u8>)>> = None;
    for packet in packets(recorder).into_iter().skip(mark) {
        if packet.0 == cb::BUNDLE_DELIMITER {
            match current.take() {
                Some(bundle) => bundles.push(bundle),
                None => current = Some(Vec::new()),
            }
        } else if let Some(bundle) = &mut current {
            bundle.push(packet);
        }
    }
    bundles
}

/// Whether `bundle` pairs `add_id` and names `passengers` on `vehicle` with `set_passengers`.
fn bundle_has_passengers(
    bundle: &[(i32, Vec<u8>)],
    add_id: i32,
    vehicle: i32,
    passengers: &[i32],
) -> bool {
    use plank_protocol::packets::play::{AddEntity, SetPassengers};
    let has_add = bundle.iter().any(|(id, body)| {
        *id == cb::ADD_ENTITY
            && plank_protocol::decode_exact::<AddEntity>(body)
                .is_ok_and(|a| a.entity_id.0 == add_id)
    });
    let has_link = bundle.iter().any(|(id, body)| {
        *id == cb::SET_PASSENGERS && {
            let sp: SetPassengers = plank_protocol::decode_exact(body).unwrap();
            sp.vehicle.0 == vehicle
                && sp
                    .passengers
                    .iter()
                    .map(|v| v.0)
                    .eq(passengers.iter().copied())
        }
    });
    has_add && has_link
}

#[test]
fn a_riding_players_pairing_bundle_names_his_vehicle() {
    let (mut game, alpha, _bravo) = settled_pair();
    let at = game.player(1).pos();
    let boat = game
        .state
        .summon_entity(
            "minecraft:oak_boat",
            Vec3::new(at.x + 3.0, at.y, at.z),
            None,
        )
        .unwrap();
    let bravo_id = game.entity_id(2);
    {
        let (mut world, mut players) = game.state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            bravo_id,
            boat
        ));
    }
    game.ticks(2);
    // Alpha forgets Bravo, then sees him again: the player's own pairing must name the
    // vehicle he rides, or the client shows him standing instead of seated (the vehicle's
    // pairing may reach the viewer before the rider is known to it).
    game.state
        .tracking
        .tracked
        .get_mut(&2)
        .unwrap()
        .seen_by
        .remove(&1);
    let mark = packets(&alpha).len();
    game.ticks(2);
    let bundles = bundles_since(&alpha, mark);
    assert!(
        bundles
            .iter()
            .any(|b| bundle_has_passengers(b, bravo_id, boat, &[bravo_id])),
        "the rider's pairing bundle names his vehicle: {bundles:?}"
    );
}

/// Two players ride one boat; a third player who starts tracking them afterwards gets
/// each rider's pairing bundle naming the boat with **both** passengers, the vehicle's
/// full list (`ServerEntity.sendPairingData` builds the packet from the vehicle), not
/// a one-entry list with only the rider being paired.
#[test]
fn a_late_viewer_gets_both_riders_in_each_rider_pairing_bundle() {
    let (mut game, _alpha, _bravo) = settled_pair();
    let at = game.player(1).pos();
    let boat = game
        .state
        .summon_entity(
            "minecraft:oak_boat",
            Vec3::new(at.x + 3.0, at.y, at.z),
            None,
        )
        .unwrap();
    let alpha_id = game.entity_id(1);
    let bravo_id = game.entity_id(2);
    {
        let (mut world, mut players) = game.state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            bravo_id,
            boat
        ));
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            alpha_id,
            boat
        ));
    }
    game.ticks(2);
    let passengers: Vec<i32> = game
        .state
        .block_changes
        .context
        .entities
        .get(boat)
        .unwrap()
        .base
        .passenger_ids
        .clone();
    assert_eq!(passengers.len(), 2, "both players ride the boat");

    let charlie = game.join(
        3,
        "Charlie",
        Some(stored_at([at.x + 4.0, at.y, at.z], true)),
        10,
    );
    game.walk(3, Vec3::new(at.x + 4.0, at.y, at.z), true);
    game.ticks(3);
    let bundles = bundles_since(&charlie, 0);
    for rider in [alpha_id, bravo_id] {
        assert!(
            bundles
                .iter()
                .any(|b| bundle_has_passengers(b, rider, boat, &passengers)),
            "the late viewer's bundle for rider {rider} names the boat with \
             both passengers {passengers:?}: {bundles:?}"
        );
    }
}

#[test]
fn a_vehicle_is_seen_at_its_riders_range() {
    // View distance 10: the boat's own 64-block range would cap it long before the
    // viewer-distance cap, so only the rider's range can keep it visible 100 blocks out.
    let mut game = game(10);
    let alpha = game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 10);
    game.join(2, "Bravo", Some(stored_at([108.5, -60.0, 8.5], true)), 10);
    game.walk(1, Vec3::new(8.5, -60.0, 8.5), true);
    game.walk(2, Vec3::new(108.5, -60.0, 8.5), true);
    game.ticks(20);
    assert!(
        game.player(1).is_chunk_sent(chunk_of(game.player(2).pos())),
        "the boat's chunk is sent to Alpha"
    );
    let boat = game
        .state
        .summon_entity("minecraft:oak_boat", Vec3::new(108.5, -60.0, 8.5), None)
        .unwrap();
    let boat_seen = |alpha: &Recorder| {
        decoded::<AddEntity>(alpha, cb::ADD_ENTITY)
            .iter()
            .any(|a| a.entity_id.0 == boat)
    };
    game.ticks(3);
    assert!(
        !boat_seen(&alpha),
        "an empty boat 100 blocks out is not seen"
    );
    let bravo_id = game.entity_id(2);
    {
        let (mut world, mut players) = game.state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            bravo_id,
            boat
        ));
    }
    game.ticks(3);
    assert!(
        boat_seen(&alpha),
        "the boat stays visible at its rider's 128-block range"
    );
}

#[test]
fn a_gliding_player_sends_his_motion_to_the_viewers() {
    // Viewers see a gliding player's banking from the motion packets alone (vanilla sends
    // the motion of a fall-flying living entity with every tracker update).
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 10);
    game.join(2, "Bravo", Some(stored_at([10.5, -40.0, 8.5], false)), 10);
    game.walk(1, Vec3::new(8.5, -60.0, 8.5), true);
    game.ticks(3);
    assert_eq!(game.state.tracking.viewers(2), vec![1]);
    let elytra = plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:elytra").unwrap(),
        1,
    );
    game.state
        .players
        .get_mut(&2)
        .unwrap()
        .inventory_mut()
        .items
        .set(
            plank_game::inventory::player::SLOT_CHEST,
            plank_items::ItemSlot::from_stack(elytra),
        );
    game.send(
        2,
        Serverbound::PlayerCommand(PlayerCommand {
            entity_id: VarInt(game.entity_id(2)),
            action: VarInt(player_command_action::START_FALL_FLYING),
            data: VarInt(0),
        }),
    );
    assert!(game.player(2).is_fall_flying(), "Bravo is gliding");
    let bravo_id = game.entity_id(2);
    let mark = packets(&alpha).len();
    game.ticks(4);
    let motions = packets(&alpha)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::SET_ENTITY_MOTION)
        .map(|(_, body)| plank_protocol::decode_exact::<SetEntityMotion>(&body).unwrap())
        .filter(|motion| motion.entity_id.0 == bravo_id)
        .count();
    assert!(
        motions >= 1,
        "the gliding player's motion reaches the viewers ({motions} packets)"
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "one linear riding scenario")]
fn a_riding_player_sends_rotation_only_and_a_sync_after_dismounting() {
    // Vanilla's passenger branch: a riding player's updates carry rotation only (its
    // position comes from the vehicle), and the first update after dismounting is a full
    // position sync (`wasRiding`).
    let (mut game, alpha, _bravo) = settled_pair();
    let at = game.player(1).pos();
    let boat = game
        .state
        .summon_entity(
            "minecraft:oak_boat",
            Vec3::new(at.x + 3.0, at.y, at.z),
            None,
        )
        .unwrap();
    let bravo_id = game.entity_id(2);
    {
        let (mut world, mut players) = game.state.entity_phase_parts();
        assert!(plank_game::entity::mount::mount_player(
            &mut world,
            &mut players,
            bravo_id,
            boat
        ));
    }
    game.ticks(3);
    // The boat (and with it Bravo) moves ten blocks; the viewers must see no position of
    // Bravo's own, only the boat's.
    {
        let store = &mut game.state.block_changes.context.entities;
        let record = store.get_mut(boat).unwrap();
        record.base.pos = Vec3::new(
            record.base.pos.x + 10.0,
            record.base.pos.y,
            record.base.pos.z,
        );
    }
    let mark = packets(&alpha).len();
    game.ticks(3);
    game.send(
        2,
        Serverbound::MovePlayerRot(MovePlayerRot {
            yaw: 90.0,
            pitch: 0.0,
            flags: move_flags::ON_GROUND,
        }),
    );
    game.ticks(2);
    let position_packets = packets(&alpha)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| {
            [
                cb::MOVE_ENTITY_POS,
                cb::MOVE_ENTITY_POS_ROT,
                cb::ENTITY_POSITION_SYNC,
            ]
            .contains(id)
        })
        .filter(|(id, body)| {
            let owner = match id {
                x if *x == cb::MOVE_ENTITY_POS => {
                    plank_protocol::decode_exact::<MoveEntityPos>(body).map(|p| p.entity_id.0)
                }
                x if *x == cb::MOVE_ENTITY_POS_ROT => {
                    plank_protocol::decode_exact::<MoveEntityPosRot>(body).map(|p| p.entity_id.0)
                }
                _ => {
                    plank_protocol::decode_exact::<EntityPositionSync>(body).map(|p| p.entity_id.0)
                }
            };
            owner == Ok(bravo_id)
        })
        .count();
    assert_eq!(
        position_packets, 0,
        "a riding player sends no position of its own"
    );
    let rotations = packets(&alpha)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::MOVE_ENTITY_ROT)
        .map(|(_, body)| plank_protocol::decode_exact::<MoveEntityRot>(&body).unwrap())
        .filter(|p| p.entity_id.0 == bravo_id)
        .count();
    assert!(
        rotations >= 1,
        "the rider's turn still reaches the viewers ({rotations} rotation packets)"
    );
    // Dismount: the next update is a full sync.
    {
        let (mut world, mut players) = game.state.entity_phase_parts();
        assert!(plank_game::entity::mount::dismount_player(
            &mut world,
            &mut players,
            bravo_id
        ));
    }
    let mark = packets(&alpha).len();
    game.ticks(3);
    let syncs = packets(&alpha)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::ENTITY_POSITION_SYNC)
        .map(|(_, body)| plank_protocol::decode_exact::<EntityPositionSync>(&body).unwrap())
        .filter(|p| p.entity_id.0 == bravo_id)
        .count();
    assert!(
        syncs >= 1,
        "the first update after dismounting is a full position sync ({syncs})"
    );
}

#[test]
fn a_framed_map_updates_only_the_players_tracking_the_frame() {
    // Paper ticks a framed map for the frame's tracked players only (and skips frames
    // nobody tracks); a far player of the same level must not become a carrier of the map.
    use plank_game::entity::EntityKind;
    use plank_game::map::MapData;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};

    let mut game = game(10);
    let _alpha = game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 10);
    game.join(2, "Bravo", Some(stored_at([108.5, -60.0, 8.5], true)), 10);
    game.walk(1, Vec3::new(8.5, -60.0, 8.5), true);
    game.walk(2, Vec3::new(108.5, -60.0, 8.5), true);
    game.ticks(10);
    let alpha_id = game.entity_id(1);
    let block = BlockPos::new(2, -60, 1);
    let mut map = ItemStack::of(ItemId::from_name("minecraft:filled_map").unwrap(), 1);
    map.set(ComponentType::MAP_ID, ComponentValue::Int(7));
    let frame = game
        .state
        .summon_entity("minecraft:item_frame", Vec3::new(2.5, -60.0, 1.5), None)
        .unwrap();
    {
        let entity = game
            .state
            .block_changes
            .context
            .entities
            .get_mut(frame)
            .unwrap();
        let EntityKind::Static(stored) = &mut entity.kind else {
            panic!("a static entity");
        };
        stored.raw.insert("Facing", plank_nbt::Tag::Byte(3));
        stored.raw.insert(
            "block_pos",
            plank_nbt::Tag::IntArray(vec![block.x, block.y, block.z]),
        );
        stored.set_frame_item(&map);
    }
    let dimension = plank_types::Identifier::parse("minecraft:overworld").unwrap();
    game.state
        .maps
        .insert(7, MapData::fresh(0.5, 0.5, 0, true, false, dimension));
    game.ticks(12);
    let viewers: Vec<u64> = game
        .state
        .maps
        .get(7)
        .unwrap()
        .runtime
        .viewers()
        .iter()
        .map(|v| v.id)
        .collect();
    assert_eq!(
        viewers,
        vec![u64::from(alpha_id.cast_unsigned())],
        "only the player tracking the frame carries its map"
    );
}

#[test]
fn a_spectator_looking_through_another_entity_is_not_seen_by_spectators() {
    // `ServerPlayer.broadcastToPlayer`: a spectator viewer sees a player only when that
    // player's camera is itself; a spectator looking through another entity has no head
    // to show the other spectators.
    let mut game = game(2);
    game.join(1, "Alpha", Some(stored_at([8.5, -60.0, 8.5], true)), 10);
    let mut spectator = stored_at([9.5, -60.0, 8.5], true);
    spectator.game_type = Some(3);
    game.join(2, "Bravo", Some(spectator.clone()), 10);
    game.join(3, "Charlie", Some(spectator), 10);
    game.ticks(10);
    assert!(
        game.state.tracking.viewers(2).contains(&3),
        "with his own camera Bravo is seen by the other spectator"
    );
    let alpha_id = game.entity_id(1);
    game.state
        .players
        .get_mut(&2)
        .unwrap()
        .set_camera_entity(Some(alpha_id));
    game.ticks(3);
    assert!(
        !game.state.tracking.viewers(2).contains(&3),
        "spectating Alpha through his camera, Bravo is not seen by Charlie"
    );
    assert!(
        game.state.tracking.viewers(1).contains(&3),
        "Alpha's own camera is himself, so Charlie still sees Alpha"
    );
}

// ---------------------------------------------------------------------------------------------
// One equipment detection per change
// ---------------------------------------------------------------------------------------------

/// How the boots reach the feet.
#[derive(Debug, Clone, Copy)]
enum Equip {
    /// A shift click in the player's own inventory.
    Click,
    /// The slot written from outside (`/item`).
    Command,
    /// A dispenser's equipment.
    Dispenser,
    /// A use in the hand.
    Use,
}

fn soul_speed_boots() -> plank_items::ItemStack {
    use plank_items::{ComponentType, ComponentValue};
    let mut boots = stack("minecraft:diamond_boots");
    boots.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(Arc::new(plank_items::components::records::Enchantments {
            levels: std::collections::BTreeMap::from([(
                plank_items::registry::Ref::from_name("minecraft:soul_speed").unwrap(),
                3,
            )]),
        })),
    );
    boots
}

/// The wearer's feet on the soul sand, which is 0.875 high: Soul Speed wears its boots only
/// on the ground.
const ON_SAND: f64 = -60.125;

/// Two survival players, Bravo standing on soul sand with a second block of it beside him.
fn soul_sand_pair() -> (Game, Recorder, Recorder) {
    use plank_game::world::BlockWorld as _;
    let mut game = game(2);
    let survival = |pos| StoredPlayer {
        game_type: Some(0),
        ..stored_at(pos, true)
    };
    let alpha = game.join(1, "Alpha", Some(survival([6.5, -60.0, 7.5])), 10);
    let bravo = game.join(2, "Bravo", Some(survival([8.5, -60.0, -8.5])), 10);
    game.walk(1, Vec3::new(6.5, -60.0, 7.5), true);
    game.walk(2, Vec3::new(8.5, -60.0, -8.5), true);
    game.ticks(10);
    let soul_sand = plank_data::blocks::default_state("minecraft:soul_sand").unwrap();
    for x in [8, 9] {
        assert!(game.state.level_blocks().set_block_default(
            BlockPos::new(x, -61, -9),
            soul_sand,
            plank_game::world::flags::UpdateFlags::ALL
        ));
    }
    game.walk(2, Vec3::new(8.5, ON_SAND, -8.5), true);
    game.ticks(10);
    (game, alpha, bravo)
}

/// How often `attribute` is in the `update_attributes` about `entity` in `recorder`.
fn sends_of(recorder: &Recorder, entity: i32, attribute: &str) -> usize {
    let id = super::attributes::attribute_id(attribute);
    attribute_updates(recorder, 0, entity)
        .iter()
        .map(|body| {
            plank_protocol::decode_exact::<plank_protocol::packets::play::entity::UpdateAttributes>(
                body,
            )
            .unwrap()
        })
        .flat_map(|update| update.attributes)
        .filter(|snapshot| snapshot.attribute.0 == id)
        .count()
}

/// The `set_equipment` bodies about `entity` in `recorder`.
fn equipment_sends(recorder: &Recorder, entity: i32) -> Vec<Vec<u8>> {
    packets(recorder)
        .into_iter()
        .filter(|(id, body)| *id == cb::SET_EQUIPMENT && body.starts_with(&varint(entity)))
        .map(|(_, body)| body)
        .collect()
}

fn feet(game: &Game) -> plank_items::ItemStack {
    game.player(2)
        .inventory()
        .items
        .stack(36)
        .unwrap_or_default()
}

fn forget(recorders: [&Recorder; 2]) {
    for recorder in recorders {
        recorder.0.lock().unwrap().clear();
    }
}

/// The wear of the run a new block starts (`baseTick`'s `onChangedBlock`) is seen by the
/// detection of that same tick: the viewers get the worn boots at once and the attributes
/// with the next tracker pass, on both places of its interval.
#[test]
fn boots_worn_by_a_step_are_detected_in_the_same_tick() {
    let (mut game, alpha, bravo) = soul_sand_pair();
    set_item(&mut game, 2, 36, soul_speed_boots());
    game.ticks(10);
    let entity = game.entity_id(2);
    let mut places = std::collections::BTreeSet::new();
    for round in 0..4000_usize {
        if places.len() == 2 {
            break;
        }
        if feet(&game).damage() > 300 {
            set_item(&mut game, 2, 36, soul_speed_boots());
        }
        game.ticks(4 + round / 2 % 2);
        forget([&alpha, &bravo]);
        let before = feet(&game).damage();
        let x = if round % 2 == 0 { 9.5 } else { 8.5 };
        game.walk(2, Vec3::new(x, ON_SAND, -8.5), true);
        game.tick();
        if feet(&game).damage() == before {
            continue;
        }
        places.insert(game.state.tick_count % 2);
        assert_eq!(equipment_sends(&alpha, entity).len(), 1, "round {round}");
        game.ticks(2);
        for recorder in [&alpha, &bravo] {
            assert_eq!(
                sends_of(recorder, entity, "minecraft:armor"),
                1,
                "round {round}"
            );
        }
        assert_eq!(equipment_sends(&alpha, entity).len(), 1, "round {round}");
    }
    assert_eq!(places.len(), 2, "no wear seen on both places");
}

/// A change the living tick finds first (the menu step skips a player who has just picked an
/// item up) is recorded with the wear of its effects, as one detection.
#[test]
fn the_living_ticks_own_detection_records_the_worn_boots() {
    let (mut game, _alpha, _bravo) = soul_sand_pair();
    let feet_index = plank_game::enchant::EQUIPMENT_ORDER
        .iter()
        .position(|slot| *slot == plank_items::components::equippable::EquipmentSlot::Feet)
        .unwrap();
    for round in 0..2000 {
        set_item(&mut game, 2, 36, plank_items::ItemStack::EMPTY);
        game.ticks(4);
        set_item(&mut game, 2, 36, soul_speed_boots());
        game.state.entities.mark_collector(2);
        game.tick();
        let worn = feet(&game);
        assert_eq!(
            game.player(2).vitals().body.applied_equipment[feet_index],
            worn,
            "round {round}"
        );
        if worn.damage() > 0 {
            return;
        }
    }
    panic!("the boots never wore, nothing was proven");
}

/// Boots that break while their effects start: the official server has added their
/// modifiers, breaks them (`onEquippedItemBroken`: entity event 52, the modifiers off) and
/// then sends the emptied slot and the attributes.
#[test]
fn boots_that_break_as_their_effects_start_are_still_sent() {
    let (mut game, alpha, bravo) = soul_sand_pair();
    let entity = game.entity_id(2);
    let mut boots = soul_speed_boots();
    boots.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int(boots.max_damage().unwrap() - 1),
    );
    for round in 0..2000 {
        set_item(&mut game, 2, 36, plank_items::ItemStack::EMPTY);
        game.ticks(4);
        forget([&alpha, &bravo]);
        set_item(&mut game, 2, 36, boots.clone());
        game.ticks(4);
        if !feet(&game).is_empty() {
            continue;
        }
        let empty_feet = [varint(entity), vec![2, 0]].concat();
        assert_eq!(
            equipment_sends(&alpha, entity),
            [empty_feet],
            "round {round}"
        );
        for recorder in [&alpha, &bravo] {
            for name in ["minecraft:armor", "minecraft:movement_speed"] {
                assert_eq!(sends_of(recorder, entity, name), 1, "round {round} {name}");
            }
            let breaks = decoded::<plank_protocol::packets::play::command::EntityEvent>(
                recorder,
                cb::ENTITY_EVENT,
            )
            .into_iter()
            .filter(|event| event.entity_id == entity && event.event == 52)
            .count();
            assert_eq!(breaks, 1, "round {round}");
        }
        return;
    }
    panic!("the boots never broke, nothing was proven");
}

/// Soul Speed wears its boots by chance (4 %) while the detection that found them runs its
/// location effects. `collectEquipmentChanges` runs them on the very stack that
/// `handleEquipmentChanges` then copies, so that wear is no second change: every equip sends
/// each attribute once, the item's and the location effects' together, and the viewers get
/// one `set_equipment`. Repeated on both places of the tracker interval until every way of
/// equipping has seen worn boots.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one scene: every way, then its checks"
)]
fn soul_speed_boots_are_detected_once() {
    let (mut game, alpha, bravo) = soul_sand_pair();
    let entity = game.entity_id(2);
    let names = [
        "minecraft:armor",
        "minecraft:armor_toughness",
        "minecraft:movement_speed",
        "minecraft:movement_efficiency",
    ];
    // One entry per distinct wrong outcome: how often it came and the first round.
    let mut failures = std::collections::BTreeMap::<String, (usize, usize)>::new();
    let mut fail = |outcome: String, round: usize| {
        failures.entry(outcome).or_insert((0, round)).0 += 1;
    };
    for way in [Equip::Click, Equip::Command, Equip::Dispenser, Equip::Use] {
        let mut worn = 0;
        let mut places = std::collections::BTreeSet::new();
        // The wear is a chance, so the rounds go on until worn boots were seen.
        for round in 0..2000 {
            if round >= 40 && places.len() == 2 {
                break;
            }
            set_item(&mut game, 2, 36, plank_items::ItemStack::EMPTY);
            set_item(&mut game, 2, 0, plank_items::ItemStack::EMPTY);
            game.ticks(4);
            if !matches!(way, Equip::Command | Equip::Dispenser) {
                set_item(&mut game, 2, 0, soul_speed_boots());
            }
            game.ticks(4 + round % 2);
            forget([&alpha, &bravo]);
            let place = game.state.tick_count % 2;
            match way {
                Equip::Click => {
                    let menu = game.player(2).inventory().menus.container_menu();
                    let click = plank_protocol::packets::play::ContainerClick {
                        container_id: VarInt(menu.container_id()),
                        state_id: VarInt(menu.core.state_id()),
                        slot: 36,
                        button: 0,
                        input: plank_protocol::packets::play::inventory::ClickType::QuickMove,
                        changed_slots: Vec::new(),
                        carried: plank_protocol::types::HashedStack::EMPTY,
                    };
                    game.send(2, Serverbound::ContainerClick(click));
                }
                Equip::Command => set_item(&mut game, 2, 36, soul_speed_boots()),
                Equip::Dispenser => game
                    .state
                    .block_changes
                    .context
                    .player_equipment_updates
                    .push(plank_game::world::PlayerEquipmentUpdate {
                        player: entity,
                        slot: plank_items::components::equippable::EquipmentSlot::Feet,
                        stack: soul_speed_boots(),
                        pos: plank_types::Vec3::new(0.5, -60.0, 0.5),
                    }),
                Equip::Use => {
                    // At most nine use packets pass in 300 ms (Paper's limiter).
                    std::thread::sleep(Duration::from_millis(40));
                    game.send(
                        2,
                        Serverbound::UseItem(plank_protocol::packets::play::UseItem {
                            hand: plank_protocol::packets::play::InteractionHand::MainHand,
                            sequence: VarInt(1),
                            yaw: 0.0,
                            pitch: 0.0,
                        }),
                    );
                }
            }
            game.ticks(8);
            let feet = game.player(2).inventory().items.stack(36).unwrap();
            assert!(
                !feet.is_empty(),
                "{way:?} {round}: the boots are on the feet"
            );
            if feet.damage() > 0 {
                worn += 1;
                places.insert(place);
            }
            for (viewer, recorder) in [("self", &bravo), ("viewer", &alpha)] {
                let updates: Vec<_> = attribute_updates(recorder, 0, entity)
                    .into_iter()
                    .map(|body| {
                        plank_protocol::decode_exact::<
                            plank_protocol::packets::play::entity::UpdateAttributes,
                        >(&body)
                        .unwrap()
                    })
                    .collect();
                let counts = names.map(|name| {
                    let id = super::attributes::attribute_id(name);
                    updates
                        .iter()
                        .flat_map(|update| &update.attributes)
                        .filter(|snapshot| snapshot.attribute.0 == id)
                        .count()
                });
                if counts != [1; 4] || updates.len() != 1 {
                    fail(
                        format!(
                            "{way:?} worn={} {viewer}: {counts:?} in {} packets",
                            feet.damage() > 0,
                            updates.len()
                        ),
                        round,
                    );
                }
            }
            let equipment = packets(&alpha)
                .into_iter()
                .filter(|(id, body)| *id == cb::SET_EQUIPMENT && body.starts_with(&varint(entity)))
                .count();
            if equipment != 1 {
                fail(
                    format!(
                        "{way:?} worn={}: {equipment} set_equipment",
                        feet.damage() > 0
                    ),
                    round,
                );
            }
        }
        assert_eq!(places.len(), 2, "{way:?}: {worn} worn, not on both places");
    }
    assert!(failures.is_empty(), "(times, first round): {failures:#?}");
}

/// The id a snapshot is sent with is the registry's id of that name, in both versions.
#[test]
fn attribute_ids_are_the_registry_ids() {
    for version in plank_data::game_version::ALL {
        plank_data::game_data::with_version(version, || {
            let registry = plank_data::registry::static_registry("minecraft:attribute").unwrap();
            for id in 0..u32::try_from(registry.len()).unwrap() {
                let name = registry.entry(id).unwrap();
                assert_eq!(registry.id_of(name), Some(id));
                assert_eq!(attributes::attribute_id(name), i32::try_from(id).unwrap());
                // The same name at another address, as a drained dirty name is.
                let owned = name.to_owned();
                assert_eq!(attributes::attribute_id(&owned), i32::try_from(id).unwrap());
            }
        });
    }
}

// ---------------------------------------------------------------------------------------------
// The whole entity packet stream of a scripted scene, byte for byte and in order
// ---------------------------------------------------------------------------------------------

/// The packet kinds that speak about entities.
const ENTITY_STREAM: [i32; 17] = [
    cb::BUNDLE_DELIMITER,
    cb::ADD_ENTITY,
    cb::SET_ENTITY_DATA,
    cb::UPDATE_ATTRIBUTES,
    cb::SET_EQUIPMENT,
    cb::SET_PASSENGERS,
    cb::SET_ENTITY_LINK,
    cb::REMOVE_ENTITIES,
    cb::MOVE_ENTITY_POS,
    cb::MOVE_ENTITY_POS_ROT,
    cb::MOVE_ENTITY_ROT,
    cb::ENTITY_POSITION_SYNC,
    cb::SET_ENTITY_MOTION,
    cb::ROTATE_HEAD,
    cb::TELEPORT_ENTITY,
    cb::DAMAGE_EVENT,
    cb::UPDATE_MOB_EFFECT,
];

/// Moves every recorded entity packet into `lines`, per viewer in send order. A mob's UUID is
/// random, so `add_entity`'s is blanked.
fn take_stream(step: &str, viewers: &[(&str, &Recorder)], lines: &mut Vec<String>) {
    use std::fmt::Write as _;
    for (name, recorder) in viewers {
        for message in std::mem::take(&mut *recorder.0.lock().unwrap()) {
            let Outbound::Packet(bytes) = message else {
                continue;
            };
            let mut rest: &[u8] = &bytes;
            let id = plank_protocol::types::VarInt::decode(&mut rest)
                .expect("packet id")
                .0;
            if !ENTITY_STREAM.contains(&id) {
                continue;
            }
            let mut body = rest.to_vec();
            if id == cb::ADD_ENTITY {
                plank_protocol::types::VarInt::decode(&mut rest).expect("entity id");
                let at = body.len() - rest.len();
                body[at..at + 16].fill(0);
            }
            let mut line = format!("{step} {name} {id} ");
            for byte in body {
                let _ = write!(line, "{byte:02x}");
            }
            lines.push(line);
        }
    }
}

fn stream_mob(game: &mut Game, id: i32, change: impl FnOnce(&mut plank_game::entity::Entity)) {
    let entities = &mut game.state.block_changes.context.entities;
    change(entities.get_mut(id).expect("the mob"));
    entities.moved(id);
}

fn mob_of(entity: &mut plank_game::entity::Entity) -> &mut plank_game::entity::mob::Mob {
    match &mut entity.kind {
        plank_game::entity::EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

/// Mobs that only change when the script changes them, watched by two players: pairing,
/// equipment, attributes, effects (changed in the entity tick, between the two passes of
/// 26.4), names, passengers, a leash, moves and head turns, a viewer that joins in the tick
/// of a change, one that leaves the range and returns, damage and removal.
#[allow(clippy::too_many_lines, reason = "one scripted scene, in order")]
fn scripted_stream() -> Vec<String> {
    use plank_game::entity::leash::{Holder, LeashData};
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::{ItemId, ItemStack};

    let mut lines = Vec::new();
    let mut game = game(4);
    let alex = game.join(1, "Alex", Some(stored_at([8.5, -60.0, -8.5], true)), 4);
    game.ticks(6);
    alex.0.lock().unwrap().clear();
    // Night and no drops: sunlight would set the undead on fire by chance, and drops fly off
    // by chance.
    for rule in [
        "gamerule advance_time false",
        "time set midnight",
        "gamerule mob_drops false",
        "gamerule entity_drops false",
    ] {
        game.state.console_command(rule);
    }
    let still = plank_nbt::Compound::new()
        .with("NoAI", true)
        .with("NoGravity", true)
        .with("Silent", true)
        .with("PersistenceRequired", true);
    let ids: Vec<i32> = ["cow", "zombie", "pig", "skeleton", "sheep"]
        .iter()
        .zip([0.0_f64, 1.5, 3.0, 4.5, 6.0])
        .map(|(kind, dx)| {
            game.state
                .summon_entity(
                    &format!("minecraft:{kind}"),
                    Vec3::new(10.5 + dx, -60.0, -8.5),
                    Some(&still),
                )
                .expect("summoned")
        })
        .collect();
    let [cow, zombie, pig, skeleton, sheep] = ids[..] else {
        panic!("five mobs");
    };
    take_stream("summon", &[("alex", &alex)], &mut lines);
    let mut step = |game: &mut Game, name: &str, viewers: &[(&str, &Recorder)], ticks: usize| {
        for tick in 0..ticks {
            game.tick();
            take_stream(&format!("{name}.{tick}"), viewers, &mut lines);
        }
    };
    let one: [(&str, &Recorder); 1] = [("alex", &alex)];
    step(&mut game, "first", &one, 4);
    let helmet = ItemStack::of(ItemId::from_name("minecraft:iron_helmet").unwrap(), 1);
    stream_mob(&mut game, cow, |e| {
        let mob = mob_of(e);
        mob.mob.equipment.set(EquipmentSlot::Head, helmet.clone());
        mob.mob.body.head_yaw += 45.0;
        e.base.yaw += 30.0;
    });
    stream_mob(&mut game, pig, |e| {
        e.base.pos.x += 0.5;
    });
    step(&mut game, "equip", &one, 4);
    game.state
        .console_command("effect give @e[type=!player] minecraft:glowing 100 0");
    game.state
        .console_command("effect give @e[type=cow] minecraft:speed 100 1");
    game.state
        .console_command("attribute @e[type=sheep,limit=1] minecraft:scale base set 1.5");
    let player_uuid = game.player(1).uuid().as_u128();
    stream_mob(&mut game, pig, |e| {
        mob_of(e).mob.leash = Some(LeashData::new(Holder::Entity(player_uuid)));
    });
    step(&mut game, "effects", &one, 5);
    game.state
        .console_command("ride @e[type=zombie,limit=1] mount @e[type=cow,limit=1]");
    step(&mut game, "ride", &one, 4);

    // A second viewer joins, and the data changes before the tick that pairs it.
    let bob = game.join(2, "Bob", Some(stored_at([8.5, -60.0, -6.5], true)), 4);
    let boots = ItemStack::of(ItemId::from_name("minecraft:iron_boots").unwrap(), 1);
    stream_mob(&mut game, zombie, |e| {
        mob_of(e)
            .mob
            .equipment
            .set(EquipmentSlot::Feet, boots.clone());
    });
    game.state
        .console_command("effect give @e[type=skeleton] minecraft:invisibility 100 0");
    game.state
        .console_command("attribute @e[type=cow,limit=1] minecraft:max_health base set 30");
    let two: [(&str, &Recorder); 2] = [("alex", &alex), ("bob", &bob)];
    step(&mut game, "join", &two, 8);
    // Out of range and back, with changes in the ticks in which it unpairs and pairs.
    game.state.console_command("tp Bob 300.5 -60 -6.5");
    game.state
        .console_command("effect clear @e[type=sheep] minecraft:glowing");
    step(&mut game, "away", &two, 4);
    game.state.console_command("tp Bob 8.5 -60 -6.5");
    stream_mob(&mut game, sheep, |e| {
        e.base.pos.z += 1.0;
        mob_of(e).mob.body.head_yaw -= 60.0;
    });
    game.state
        .console_command("damage @e[type=skeleton,limit=1] 3");
    step(&mut game, "back", &two, 8);
    game.state
        .console_command("ride @e[type=zombie,limit=1] dismount");
    game.state.console_command("kill @e[type=pig]");
    step(&mut game, "end", &two, 30);
    let _ = skeleton;
    lines
}

fn fingerprint(lines: &[String]) -> u64 {
    lines
        .iter()
        .flat_map(|line| line.bytes().chain(*b"\n"))
        .fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
}

/// The entity packets of the scripted scene are what the eagerly built tracker views sent:
/// the fingerprints were recorded before the views became lazy.
#[test]
fn entity_packet_stream_of_a_scripted_scene() {
    let mut got = Vec::new();
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        let lines = plank_data::game_data::with_version(version, scripted_stream);
        let again = plank_data::game_data::with_version(version, scripted_stream);
        assert_eq!(lines, again, "{version:?}: the scene is not deterministic");
        got.push((lines.len(), fingerprint(&lines)));
    }
    assert_eq!(
        got,
        [(200, 0x681e_c133_36f8_4e9a), (202, 0xd866_378d_1953_bef8)]
    );
}

#[test]
fn a_very_large_held_item_reaches_others_as_item_and_count() {
    let mut game = game(2);
    let alpha = game.join(1, "Alpha", Some(stored_at([6.5, -60.0, 7.5], true)), 10);
    game.ticks(5);
    let pages = vec![plank_nbt::Tag::String("x".repeat(32 * 1024)); 96];
    let stored = plank_nbt::Compound::new()
        .with("id", "minecraft:paper")
        .with("count", 3)
        .with(
            "components",
            plank_nbt::Compound::new().with(
                "minecraft:custom_data",
                plank_nbt::Compound::new().with("pages", plank_nbt::Tag::List(pages)),
            ),
        );
    let large = plank_items::ItemStack::from_nbt(&stored).unwrap();
    game.state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, large.clone());
    game.ticks(2);
    let bravo = game.join(2, "Bravo", None, 10);
    game.ticks(10);
    let equipment: Vec<plank_protocol::packets::play::entity::SetEquipment> =
        decoded(&bravo, cb::SET_EQUIPMENT);
    let seen =
        plank_items::wire::decode_optional_stack(equipment[0].entries[0].stack.as_bytes()).unwrap();
    assert_eq!(seen, plank_items::ItemStack::of(large.item(), 3));
    drop(alpha);
}
