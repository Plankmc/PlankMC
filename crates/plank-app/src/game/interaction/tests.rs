//! Digging through the game loop: packets in, outbox and acknowledgements out.

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_ports::testing::{MemoryStorage, Request};
use plank_ports::{ConnectionId, JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as ids;
use plank_protocol::packets::play::{self, PlayerAction, PlayerActionKind};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Difficulty, GameMode, GameProfile};

use super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::super::{Inbound, ServerState};

fn world_info() -> WorldInfo {
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
        },
        Difficulty::Easy,
        false,
    )
}

fn join(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Digger"),
            client_info: None,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
        },
        Instant::now(),
    );
    // Load the chunks around the player.
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.tick(Instant::now());
    recorder
}

/// A world with one player and a stone block two blocks south of their feet.
fn setup(
    configure: impl FnOnce(&mut crate::ServerSettings),
) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder, BlockPos) {
    let (mut state, storage, channel) =
        state_full(2, |_| {}, world_info(), configure, test_ports());
    let recorder = join(&mut state, &storage, &channel);
    let feet = state.players[&1].pos();
    // Feet are inside the block above the floor; use their block's coordinates.
    #[allow(clippy::cast_possible_truncation)]
    let target = BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32 + 2,
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, stone, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    recorder.0.lock().unwrap().clear();
    storage.clear_requests();
    (state, storage, channel, recorder, target)
}

fn dig(state: &mut ServerState, kind: PlayerActionKind, pos: BlockPos, sequence: i32) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::PlayerAction(PlayerAction {
                action: kind,
                pos,
                face: 1,
                sequence: VarInt(sequence),
            }),
        },
        Instant::now(),
    );
}

fn packets(recorder: &Recorder) -> Vec<(i32, Bytes)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, Bytes::copy_from_slice(body)))
            }
            _ => None,
        })
        .collect()
}

fn ids_of(recorder: &Recorder) -> Vec<i32> {
    packets(recorder).into_iter().map(|(id, _)| id).collect()
}

fn set_mode(state: &mut ServerState, connection: ConnectionId, mode: GameMode) {
    state
        .players
        .get_mut(&connection)
        .unwrap()
        .change_game_mode(mode);
}

#[test]
fn creative_break_is_broadcast_then_acknowledged() {
    let (mut state, storage, _channel, recorder, target) = setup(|_| {});
    set_mode(&mut state, 1, GameMode::Creative);
    recorder.0.lock().unwrap().clear();
    dig(&mut state, PlayerActionKind::StartDestroyBlock, target, 3);
    assert_eq!(state.level_blocks().state(target), 0);
    // Nothing is sent from the handler itself.
    assert!(ids_of(&recorder).is_empty());
    state.tick(Instant::now());
    let packets = packets(&recorder);
    let ids: Vec<i32> = packets.iter().map(|(id, _)| *id).collect();
    let update = ids.iter().position(|id| *id == ids::BLOCK_UPDATE).unwrap();
    let ack = ids
        .iter()
        .position(|id| *id == ids::BLOCK_CHANGED_ACK)
        .unwrap();
    assert!(update < ack, "{ids:?}");
    let mut body: &[u8] = &packets[ack].1;
    assert_eq!(VarInt::decode(&mut body).unwrap().0, 3);
    // The breaker does not get the 2001 break event.
    assert!(!ids.contains(&ids::LEVEL_EVENT), "{ids:?}");
    // The changed section is reported to storage for its points of interest.
    assert!(
        storage
            .requests()
            .iter()
            .any(|r| matches!(r, Request::InvalidatePoi(key) if key.pos == target.chunk()))
    );
}

#[test]
fn survival_digging_sends_progress_events_and_acks_every_packet() {
    let (mut state, _storage, _channel, recorder, target) = setup(|_| {});
    dig(&mut state, PlayerActionKind::StartDestroyBlock, target, 1);
    // The digging tick (6b) queues the particles; the next tick's broadcast sends them.
    state.tick(Instant::now());
    state.tick(Instant::now());
    let ids = ids_of(&recorder);
    // Digging particles (2019/2020) reach the digger; the START is acknowledged.
    assert!(ids.contains(&ids::LEVEL_EVENT), "{ids:?}");
    assert!(ids.contains(&ids::BLOCK_CHANGED_ACK), "{ids:?}");
    assert_ne!(state.level_blocks().state(target), 0);
    recorder.0.lock().unwrap().clear();
    // ABORT carries sequence 0 and is acknowledged too (S3).
    dig(&mut state, PlayerActionKind::AbortDestroyBlock, target, 0);
    state.tick(Instant::now());
    assert!(ids_of(&recorder).contains(&ids::BLOCK_CHANGED_ACK));
}

#[test]
fn negative_sequence_kicks() {
    let (mut state, _storage, _channel, recorder, target) = setup(|_| {});
    dig(&mut state, PlayerActionKind::AbortDestroyBlock, target, -1);
    assert!(ids_of(&recorder).contains(&ids::DISCONNECT));
    assert!(state.players[&1].is_disconnected());
}

#[test]
fn far_or_unloaded_blocks_are_acknowledged_and_ignored() {
    let (mut state, _storage, _channel, recorder, target) = setup(|_| {});
    set_mode(&mut state, 1, GameMode::Creative);
    let far = BlockPos::new(target.x, target.y, target.z + 20);
    dig(&mut state, PlayerActionKind::StartDestroyBlock, far, 9);
    state.tick(Instant::now());
    let ids = ids_of(&recorder);
    assert!(ids.contains(&ids::BLOCK_CHANGED_ACK));
    assert!(!ids.contains(&ids::BLOCK_UPDATE));
}

#[test]
fn spawn_protection_sends_the_overlay_without_a_resync() {
    let (mut state, _storage, _channel, recorder, target) = setup(|settings| {
        settings.spawn_protection = 16;
    });
    // Someone else is an operator, so protection applies to this player.
    state.admin.op(plank_ports::NameAndId {
        id: GameProfile::offline("Admin").id,
        name: "Admin".to_owned(),
    });
    dig(&mut state, PlayerActionKind::StartDestroyBlock, target, 2);
    let ids = ids_of(&recorder);
    assert_eq!(ids, [ids::SYSTEM_CHAT]);
    assert_ne!(state.level_blocks().state(target), 0);
}
