//! `use_item_on`, `use_item` and `sign_update` through the game loop: the packet orders of
//! Paper's captures S1 (stone, door, sign), S2 (the double build-limit overlay) and S8 (one
//! section update for both door halves).

use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use plank_game::world::BlockWorld;
use plank_game::world::flags::UpdateFlags;
use plank_items::{ItemId, ItemStack};
use plank_ports::testing::MemoryStorage;
use plank_ports::{ConnectionId, JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::ids::play::clientbound as ids;
use plank_protocol::packets::play::{
    self, AcceptTeleportation, BlockChangedAck, BlockEntityData, BlockUpdate, InteractionHand,
    PlayerPosition, SectionBlocksUpdate, SignSide, SignUpdate, Sound, SystemChat, UseItemOn,
};
use plank_protocol::types::{BlockHitResult, VarInt};
use plank_protocol::{Decode, Packet};
use plank_types::{BlockPos, Difficulty, GameMode, GameProfile};

use super::super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::super::super::{Inbound, ServerState};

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

fn join(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: None,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    state.handle(
        Inbound::Packet {
            connection,
            packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.tick(Instant::now());
    recorder
}

struct Setup {
    state: ServerState,
    storage: Arc<MemoryStorage>,
    channel: Channel,
    recorder: Recorder,
    /// A stone block two blocks south of the player's feet.
    target: BlockPos,
}

/// One creative player holding two of `item`, a stone block two blocks south of their feet.
fn setup(item: &str) -> Setup {
    let (mut state, storage, channel) = state_full(2, |_| {}, world_info(), |_| {}, test_ports());
    let recorder = join(&mut state, &storage, &channel, 1, "Placer");
    let feet = state.players[&1].pos();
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
    hold(&mut state, 1, item, 2);
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Creative);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    clear(&recorder);
    Setup {
        state,
        storage,
        channel,
        recorder,
        target,
    }
}

fn hold(state: &mut ServerState, connection: ConnectionId, item: &str, count: i32) {
    let stack = ItemStack::of(ItemId::from_name(item).unwrap(), count);
    let player = state.players.get_mut(&connection).unwrap();
    assert!(player.inventory_mut().items.set_main_hand(stack));
}

fn use_on(state: &mut ServerState, pos: BlockPos, face: u8, cursor: [f32; 3], sequence: i32) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItemOn(UseItemOn {
                hand: InteractionHand::MainHand,
                hit: BlockHitResult {
                    pos,
                    face,
                    cursor,
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(sequence),
            }),
        },
        Instant::now(),
    );
}

/// Clicks the centre of the top face of `pos`.
fn place_on_top(state: &mut ServerState, pos: BlockPos, sequence: i32) {
    use_on(state, pos, 1, [0.5, 1.0, 0.5], sequence);
}

fn sign_update(state: &mut ServerState, pos: BlockPos, lines: [&str; 4]) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::SignUpdate(SignUpdate {
                pos,
                lines: lines.map(str::to_owned),
                side: SignSide::Front,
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

/// The ids of the block-interaction packets sent so far (other traffic filtered out).
fn block_ids(recorder: &Recorder) -> Vec<i32> {
    let interesting = [
        ids::BLOCK_UPDATE,
        ids::SECTION_BLOCKS_UPDATE,
        ids::BLOCK_ENTITY_DATA,
        ids::BLOCK_CHANGED_ACK,
        ids::OPEN_SIGN_EDITOR,
        ids::SYSTEM_CHAT,
        ids::SOUND,
        ids::SWING_ANIMATION,
    ];
    packets(recorder)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| interesting.contains(id))
        .collect()
}

fn sent<P: Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == P::ID)
        .map(|(_, body)| plank_protocol::decode_exact::<P>(&body).unwrap())
        .collect()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn up(pos: BlockPos) -> BlockPos {
    BlockPos::new(pos.x, pos.y + 1, pos.z)
}

fn state_name(state: &mut ServerState, pos: BlockPos) -> &'static str {
    let s = state.level_blocks().state(pos);
    plank_data::blocks::block_of_state(s).unwrap().name
}

#[test]
fn stone_resyncs_in_the_handler_then_broadcasts_and_acks() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, up(target)), "minecraft:stone");
    // The handler: the clicked block, then the placed one; the place sound is not for the
    // placer and the client swung on its own.
    assert_eq!(block_ids(&recorder), [ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]);
    let updates = sent::<BlockUpdate>(&recorder);
    assert_eq!(updates[0].pos, target);
    assert_eq!(updates[1].pos, up(target));
    clear(&recorder);
    // Next tick: the broadcast of the placed block, then the acknowledgement.
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [ids::BLOCK_UPDATE, ids::BLOCK_CHANGED_ACK]
    );
    assert_eq!(sent::<BlockUpdate>(&recorder)[0].pos, up(target));
    // Creative keeps the stack.
    assert_eq!(state.players[&1].main_hand_stack().count(), 2);
}

#[test]
fn survival_placement_consumes_one_item() {
    let Setup {
        mut state, target, ..
    } = setup("stone");
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(GameMode::Survival);
    place_on_top(&mut state, target, 1);
    assert_eq!(state.players[&1].main_hand_stack().count(), 1);
}

#[test]
fn door_halves_go_out_in_one_section_update() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("oak_door");
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, up(target)), "minecraft:oak_door");
    assert_eq!(state_name(&mut state, up(up(target))), "minecraft:oak_door");
    assert_eq!(block_ids(&recorder), [ids::BLOCK_UPDATE, ids::BLOCK_UPDATE]);
    clear(&recorder);
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [ids::SECTION_BLOCKS_UPDATE, ids::BLOCK_CHANGED_ACK]
    );
    let section = &sent::<SectionBlocksUpdate>(&recorder)[0];
    assert_eq!(section.changes.len(), 2);
}

#[test]
fn sign_editor_comes_first_then_text_is_broadcast() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("oak_sign");
    let sign = up(target);
    place_on_top(&mut state, target, 1);
    assert_eq!(state_name(&mut state, sign), "minecraft:oak_sign");
    // The editor first (the sign's block update and the editor), then the two resyncs.
    assert_eq!(
        block_ids(&recorder),
        [
            ids::BLOCK_UPDATE,
            ids::OPEN_SIGN_EDITOR,
            ids::BLOCK_UPDATE,
            ids::BLOCK_UPDATE
        ]
    );
    let updates = sent::<BlockUpdate>(&recorder);
    assert_eq!(
        [updates[0].pos, updates[1].pos, updates[2].pos],
        [sign, target, sign]
    );
    clear(&recorder);
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [
            ids::BLOCK_UPDATE,
            ids::BLOCK_ENTITY_DATA,
            ids::BLOCK_CHANGED_ACK
        ]
    );
    clear(&recorder);

    // The text: formatting codes stripped, broadcast with the next tick (no ack: the packet
    // has no sequence).
    sign_update(&mut state, sign, ["§aHello", "Plank", "", "M7"]);
    assert!(block_ids(&recorder).is_empty());
    state.tick(Instant::now());
    assert_eq!(
        block_ids(&recorder),
        [ids::BLOCK_UPDATE, ids::BLOCK_ENTITY_DATA]
    );
    let data = &sent::<BlockEntityData>(&recorder)[0];
    let Some(plank_nbt::Tag::Compound(tag)) = data.data.0.as_ref() else {
        panic!("sign data is a compound")
    };
    let front = tag.compound("front_text").unwrap();
    let lines: Vec<&str> = front
        .list("messages")
        .unwrap()
        .iter()
        .map(|l| l.as_str().unwrap())
        .collect();
    assert_eq!(lines, ["Hello", "Plank", "", "M7"]);
    clear(&recorder);

    // The right is used up: another update is refused and the sign is resent at once.
    sign_update(&mut state, sign, ["x", "", "", ""]);
    assert_eq!(block_ids(&recorder), [ids::BLOCK_ENTITY_DATA]);
}

#[test]
fn build_limit_sends_two_overlays() {
    let Setup {
        mut state,
        storage,
        channel,
        recorder,
        target,
    } = setup("stone");
    // Move the player under the build limit and confirm the teleport.
    state.handle(
        Inbound::Console {
            line: format!("tp Placer {} 318 {}", target.x, target.z - 2),
        },
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    let teleport = sent::<PlayerPosition>(&recorder).pop().unwrap();
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::AcceptTeleportation(AcceptTeleportation {
                teleport_id: teleport.teleport_id,
                x: teleport.x,
                y: teleport.y,
                z: teleport.z,
                yaw: teleport.yaw,
                pitch: teleport.pitch,
            }),
        },
        Instant::now(),
    );
    let top = BlockPos::new(target.x, 319, target.z);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(top, stone, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    clear(&recorder);

    place_on_top(&mut state, top, 4);
    assert_eq!(
        block_ids(&recorder),
        [
            ids::SYSTEM_CHAT,
            ids::SYSTEM_CHAT,
            ids::BLOCK_UPDATE,
            ids::BLOCK_UPDATE
        ]
    );
    let chats = sent::<SystemChat>(&recorder);
    assert_eq!(chats[0], chats[1]);
    assert!(chats[0].overlay);
    assert_eq!(chats[0].content, super::too_high_message(319));
    let updates = sent::<BlockUpdate>(&recorder);
    assert_eq!(updates[0].pos, top);
    assert_eq!(updates[1].pos, up(top));
    assert_eq!(updates[1].state.0, 18_649, "void air above the world");
    clear(&recorder);
    state.tick(Instant::now());
    assert_eq!(block_ids(&recorder), [ids::BLOCK_CHANGED_ACK]);

    // A side click at the limit is allowed: no overlay.
    clear(&recorder);
    use_on(&mut state, top, 5, [1.0, 0.5, 0.5], 5);
    assert!(!block_ids(&recorder).contains(&ids::SYSTEM_CHAT));
    assert_eq!(
        state_name(&mut state, BlockPos::new(top.x + 1, 319, top.z)),
        "minecraft:stone"
    );
}

#[test]
fn the_tenth_packet_in_300_ms_is_dropped_before_the_ack() {
    let Setup {
        mut state,
        recorder,
        target,
        ..
    } = setup("stone");
    for sequence in 1..=10 {
        use_on(&mut state, target, 2, [0.5, 0.5, 0.0], sequence);
    }
    clear(&recorder);
    state.tick(Instant::now());
    let acks = sent::<BlockChangedAck>(&recorder);
    assert_eq!(acks.len(), 1);
    assert_eq!(acks[0].sequence.0, 9);
}

#[test]
fn negative_sequence_kicks() {
    let Setup {
        mut state, target, ..
    } = setup("stone");
    place_on_top(&mut state, target, -1);
    assert!(state.players[&1].is_disconnected());
}

#[test]
fn others_hear_the_sound_at_the_clicked_block_before_two_swings() {
    let Setup {
        mut state,
        storage,
        channel,
        target,
        ..
    } = setup("stone");
    let observer = join(&mut state, &storage, &channel, 2, "Observer");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    clear(&observer);
    place_on_top(&mut state, target, 1);
    assert_eq!(
        block_ids(&observer),
        [ids::SOUND, ids::SWING_ANIMATION, ids::SWING_ANIMATION]
    );
    let sound = &sent::<Sound>(&observer)[0];
    // Eight units per block: the clicked block's centre.
    assert_eq!(sound.x, target.x * 8 + 4);
    assert_eq!(sound.y, target.y * 8 + 4);
    assert_eq!(sound.z, target.z * 8 + 4);
    assert!((sound.pitch - 0.8).abs() < 1e-6);
    clear(&observer);
    state.tick(Instant::now());
    assert_eq!(block_ids(&observer), [ids::BLOCK_UPDATE]);
}
