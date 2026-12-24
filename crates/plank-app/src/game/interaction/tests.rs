//! Digging and buckets through the game loop: packets in, outbox and acknowledgements out.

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
use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode, GameProfile};

use super::super::tests::{Channel, Recorder, pump, state_full, test_ports};
use super::super::{Inbound, ServerState};

fn world_info() -> WorldInfo {
    plank_mojang::testing::install_registries().expect("official server jar");
    WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: BlockPos::new(0, -60, 0),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        Difficulty::Easy,
        false,
    )
}

fn join(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) -> Recorder {
    join_as(state, storage, channel, 1, "Digger")
}

fn join_as(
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
            latency_ms: 0,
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

/// The terrain shown in place of a corrupt chunk is not the stored chunk's: a change in it must
/// not invalidate the stored points of interest.
#[test]
fn a_change_in_the_stand_in_of_a_corrupt_chunk_invalidates_no_poi() {
    let (mut state, storage, channel) = state_full(2, |_| {}, world_info(), |_| {}, test_ports());
    let chunk = ChunkPos::new(0, 0);
    storage.script_chunk(
        plank_ports::ChunkKey::overworld(chunk),
        plank_ports::ChunkLoadResult::Corrupt {
            reason: "test".to_owned(),
        },
    );
    let _recorder = join(&mut state, &storage, &channel);
    set_mode(&mut state, 1, GameMode::Creative);
    let feet = state.players[&1].pos();
    #[allow(clippy::cast_possible_truncation)]
    let target = BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32 + 2,
    );
    assert_eq!(target.chunk(), chunk);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, stone, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    dig(&mut state, PlayerActionKind::StartDestroyBlock, target, 3);
    assert_eq!(state.level_blocks().state(target), 0);
    state.tick(Instant::now());
    assert!(
        !storage
            .requests()
            .iter()
            .any(|r| matches!(r, Request::InvalidatePoi(key) if key.pos == chunk))
    );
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
    // The digging tick (6b) sends the first particles (2019) at once, before the START's
    // acknowledgement (9a), as Paper's entity tick comes before its connection tick.
    state.tick(Instant::now());
    let ids = ids_of(&recorder);
    let particles = ids.iter().position(|id| *id == ids::LEVEL_EVENT);
    let ack = ids.iter().position(|id| *id == ids::BLOCK_CHANGED_ACK);
    assert!(particles.is_some() && ack.is_some(), "{ids:?}");
    assert!(particles < ack, "{ids:?}");
    state.tick(Instant::now());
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

fn wooden_pickaxe() -> plank_items::ItemStack {
    plank_items::ItemStack::of(
        plank_items::ItemId::from_name("minecraft:wooden_pickaxe").unwrap(),
        1,
    )
}

/// START, then STOP once the wall clock says the block is long done (the loop's clock is
/// moved back instead of waiting, and one tick moves the digging clock).
fn dig_through(state: &mut ServerState, target: BlockPos) {
    dig(state, PlayerActionKind::StartDestroyBlock, target, 1);
    state.started = state
        .started
        .checked_sub(std::time::Duration::from_secs(10))
        .unwrap();
    // The game mode's clock moves on in the player's tick.
    state.tick(Instant::now());
    dig(state, PlayerActionKind::StopDestroyBlock, target, 2);
}

#[test]
fn survival_dig_with_a_pickaxe_drops_cobblestone_once_and_wears_the_tool() {
    let (mut state, _storage, _channel, recorder, target) = setup(|_| {});
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, wooden_pickaxe());
    dig_through(&mut state, target);
    assert_eq!(state.level_blocks().state(target), 0);
    let tool = state.players[&1].inventory().items.main_hand_stack();
    assert_eq!(tool.damage(), 1);
    state.tick(Instant::now());
    let items = state.item_snapshot();
    let drops: Vec<(&str, i32)> = items
        .iter()
        .map(|(stack, _, _)| (stack.item().name(), stack.count()))
        .collect();
    assert_eq!(drops, [("minecraft:cobblestone", 1)]);
    // No tool break: no break event.
    assert!(!ids_of(&recorder).contains(&ids::ENTITY_EVENT));
}

#[test]
fn a_tool_at_its_last_point_breaks() {
    let (mut state, _storage, _channel, recorder, target) = setup(|_| {});
    let mut tool = wooden_pickaxe();
    let max = tool.max_damage().unwrap();
    tool.set(
        plank_items::ComponentType::DAMAGE,
        plank_items::ComponentValue::Int(max - 1),
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(0, tool);
    dig_through(&mut state, target);
    assert!(
        state.players[&1]
            .inventory()
            .items
            .main_hand_stack()
            .is_empty()
    );
    // `MAINHAND_BREAK` (47) to the player itself.
    let event = packets(&recorder)
        .into_iter()
        .find(|(id, _)| *id == ids::ENTITY_EVENT)
        .expect("entity event");
    let event: play::command::EntityEvent =
        play::command::EntityEvent::decode(&mut &event.1[..]).unwrap();
    assert_eq!(event.event, 47);
    // The drop still happens (the tool was right when the block broke).
    state.tick(Instant::now());
    assert_eq!(state.item_count(), 1);
}

#[test]
fn a_block_destroyed_with_drops_drops_once() {
    let (mut state, _storage, _channel, _recorder, target) = setup(|_| {});
    let dirt = plank_data::blocks::default_state("minecraft:dirt").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, dirt, UpdateFlags::ALL)
    );
    assert!(plank_game::world::destroy_block(
        &mut state.level_blocks(),
        target,
        true,
        None,
        512
    ));
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    let items = state.item_snapshot();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].0.item().name(), "minecraft:dirt");
}

// ---------------------------------------------------------------------------------------------
// Buckets (M9 D21): `use_item` with Paper's packet order
// ---------------------------------------------------------------------------------------------

/// A survival player looking down at a stone block under their feet while holding `count` of
/// `item`, watched by a second player; recordings cleared. Returns the cell above the stone
/// (where the player stands and where a full bucket pours).
fn bucket_setup(
    item: &str,
    count: i32,
    configure: impl FnOnce(&mut crate::ServerSettings),
) -> (
    ServerState,
    Arc<MemoryStorage>,
    Channel,
    Recorder,
    Recorder,
    BlockPos,
) {
    let (mut state, storage, channel) =
        state_full(2, |_| {}, world_info(), configure, test_ports());
    let recorder = join(&mut state, &storage, &channel);
    let feet = state.players[&1].pos();
    #[allow(clippy::cast_possible_truncation)]
    let target = BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32,
        feet.z.floor() as i32,
    );
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let below = BlockPos::new(target.x, target.y - 1, target.z);
    assert!(
        state
            .level_blocks()
            .set_block_default(below, stone, UpdateFlags::ALL)
    );
    hold(&mut state, 0, item, count);
    let observer = join_as(&mut state, &storage, &channel, 2, "Observer");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    recorder.0.lock().unwrap().clear();
    observer.0.lock().unwrap().clear();
    (state, storage, channel, recorder, observer, target)
}

fn stack_of(item: &str, count: i32) -> plank_items::ItemStack {
    plank_items::ItemStack::of(plank_items::ItemId::from_name(item).unwrap(), count)
}

/// Puts `count` of `item` into inventory slot `slot` of player 1.
fn hold(state: &mut ServerState, slot: usize, item: &str, count: i32) {
    let player = state.players.get_mut(&1).unwrap();
    player
        .inventory_mut()
        .items
        .set_stack(slot, stack_of(item, count));
}

/// Player 1 uses the main-hand item looking straight down.
fn use_item(state: &mut ServerState, sequence: i32) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::UseItem(play::UseItem {
                hand: play::InteractionHand::MainHand,
                sequence: VarInt(sequence),
                yaw: 0.0,
                pitch: 90.0,
            }),
        },
        Instant::now(),
    );
}

/// The packets of a use sent so far (other traffic filtered out), and clears the recording.
fn use_ids(recorder: &Recorder) -> Vec<i32> {
    let interesting = [
        ids::BLOCK_UPDATE,
        ids::BLOCK_CHANGED_ACK,
        ids::CONTAINER_SET_SLOT,
        ids::CONTAINER_SET_CONTENT,
        ids::LEVEL_EVENT,
        ids::SOUND,
        ids::SWING_ANIMATION,
    ];
    let ids = ids_of(recorder)
        .into_iter()
        .filter(|id| interesting.contains(id))
        .collect();
    recorder.0.lock().unwrap().clear();
    ids
}

/// The `container_set_slot`s sent so far: slot and stack.
fn set_slots(recorder: &Recorder) -> Vec<(i16, plank_protocol::types::EncodedStack)> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == ids::CONTAINER_SET_SLOT)
        .map(|(_, body)| {
            let slot: play::ContainerSetSlot = plank_protocol::decode_exact(&body).unwrap();
            assert_eq!(slot.container_id.0, 0);
            (slot.slot, slot.stack)
        })
        .collect()
}

fn encoded(item: &str, count: i32) -> plank_protocol::types::EncodedStack {
    super::super::inventory::encode_stack(&stack_of(item, count))
}

fn inventory_slot(state: &ServerState, slot: usize) -> (&'static str, i32) {
    let stack = state.players[&1].inventory().items.stack(slot).unwrap();
    if stack.is_empty() {
        return ("air", 0);
    }
    (stack.item().name(), stack.count())
}

#[test]
fn a_water_bucket_pours_in_paper_order() {
    let (mut state, _storage, _channel, recorder, observer, target) =
        bucket_setup("minecraft:water_bucket", 1, |_| {});
    use_item(&mut state, 4);
    // At once: the user's held slot (the hotbar's first slot, menu slot 36) holds the empty
    // bucket; the others hear the bucket at the block and see the arm swing.
    assert_eq!(set_slots(&recorder), [(36, encoded("minecraft:bucket", 1))]);
    assert_eq!(use_ids(&recorder), [ids::CONTAINER_SET_SLOT]);
    let sound = packets(&observer)
        .into_iter()
        .find(|(id, _)| *id == ids::SOUND)
        .map(|(_, body)| plank_protocol::decode_exact::<play::Sound>(&body).unwrap())
        .expect("the bucket sound");
    assert_eq!(
        (sound.x, sound.y, sound.z),
        (target.x * 8 + 4, target.y * 8 + 4, target.z * 8 + 4)
    );
    assert_eq!(use_ids(&observer), [ids::SOUND, ids::SWING_ANIMATION]);
    assert_eq!(inventory_slot(&state, 0), ("minecraft:bucket", 1));
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    assert_eq!(state.level_blocks().state(target), water);
    // The next tick: the source for everyone, then the user's acknowledgement. Both players
    // stand in the poured cell, so both enter the water in their living tick (M10 CF): each
    // hears the other's `entity.player.splash`, never its own (`Player.playSound` excludes
    // the player, whose client plays its own splash).
    state.tick(Instant::now());
    let splashes = |recorder: &Recorder| -> Vec<u32> {
        packets(recorder)
            .into_iter()
            .filter(|(id, _)| *id == ids::SOUND)
            .filter_map(|(_, body)| {
                match plank_protocol::decode_exact::<play::Sound>(&body)
                    .unwrap()
                    .sound
                {
                    play::SoundEventRef::Registry(id) => u32::try_from(id).ok(),
                    play::SoundEventRef::Direct { .. } => None,
                }
            })
            .collect()
    };
    let splash = plank_game::blocks::sign::sound_id("minecraft:entity.player.splash").unwrap();
    assert_eq!(splashes(&recorder), [splash]);
    assert_eq!(splashes(&observer), [splash]);
    assert_eq!(
        use_ids(&recorder),
        [ids::BLOCK_UPDATE, ids::SOUND, ids::BLOCK_CHANGED_ACK]
    );
    assert_eq!(use_ids(&observer), [ids::BLOCK_UPDATE, ids::SOUND]);
}

#[test]
fn a_bucket_from_a_stack_fills_into_the_inventory() {
    let (mut state, _storage, _channel, recorder, observer, target) =
        bucket_setup("minecraft:bucket", 3, |_| {});
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, water, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    recorder.0.lock().unwrap().clear();
    observer.0.lock().unwrap().clear();
    use_item(&mut state, 5);
    // The client predicted the use (several buckets): Paper forces the held slot, then the
    // menu's other change (the filled bucket in the next free slot, menu slot 37).
    assert_eq!(
        set_slots(&recorder),
        [
            (36, encoded("minecraft:bucket", 2)),
            (37, encoded("minecraft:water_bucket", 1))
        ]
    );
    assert_eq!(
        use_ids(&recorder),
        [ids::CONTAINER_SET_SLOT, ids::CONTAINER_SET_SLOT]
    );
    assert_eq!(inventory_slot(&state, 1), ("minecraft:water_bucket", 1));
    assert_eq!(use_ids(&observer), [ids::SOUND, ids::SWING_ANIMATION]);
    assert_eq!(state.level_blocks().state(target), 0);
    state.tick(Instant::now());
    assert_eq!(
        use_ids(&recorder),
        [ids::BLOCK_UPDATE, ids::BLOCK_CHANGED_ACK]
    );
}

#[test]
fn a_filled_bucket_that_does_not_fit_is_thrown() {
    let (mut state, _storage, _channel, _recorder, observer, target) =
        bucket_setup("minecraft:bucket", 2, |_| {});
    for slot in 1..36 {
        hold(&mut state, slot, "minecraft:stone", 64);
    }
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, water, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    observer.0.lock().unwrap().clear();
    use_item(&mut state, 6);
    assert_eq!(inventory_slot(&state, 0), ("minecraft:bucket", 1));
    // The others hear the pickup, see the throw's swing and the use's swing.
    assert_eq!(
        use_ids(&observer),
        [ids::SOUND, ids::SWING_ANIMATION, ids::SWING_ANIMATION]
    );
    let items = state.item_snapshot();
    let thrown: Vec<(&str, i32)> = items
        .iter()
        .map(|(stack, _, _)| (stack.item().name(), stack.count()))
        .collect();
    assert_eq!(thrown, [("minecraft:water_bucket", 1)]);
}

#[test]
fn creative_buckets_stay_and_fill_the_inventory_once() {
    let (mut state, _storage, _channel, recorder, _observer, target) =
        bucket_setup("minecraft:bucket", 1, |_| {});
    set_mode(&mut state, 1, GameMode::Creative);
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for sequence in [7, 8] {
        assert!(
            state
                .level_blocks()
                .set_block_default(target, water, UpdateFlags::ALL)
        );
        state.tick(Instant::now());
        recorder.0.lock().unwrap().clear();
        use_item(&mut state, sequence);
        // The held stack did not change: nothing is sent at once.
        assert!(set_slots(&recorder).is_empty());
        assert_eq!(state.level_blocks().state(target), 0);
        assert_eq!(inventory_slot(&state, 0), ("minecraft:bucket", 1));
    }
    // The filled bucket went to the inventory once.
    assert_eq!(inventory_slot(&state, 1), ("minecraft:water_bucket", 1));
    assert_eq!(inventory_slot(&state, 2), ("air", 0));
}

#[test]
fn spawn_protection_refuses_a_bucket() {
    let (mut state, _storage, _channel, recorder, observer, target) =
        bucket_setup("minecraft:water_bucket", 1, |settings| {
            settings.spawn_protection = 16;
        });
    // Someone else is an operator, so protection applies to this player.
    state.admin.op(plank_ports::NameAndId {
        id: GameProfile::offline("Admin").id,
        name: "Admin".to_owned(),
    });
    use_item(&mut state, 9);
    assert!(use_ids(&recorder).is_empty());
    assert!(use_ids(&observer).is_empty());
    assert_eq!(state.level_blocks().state(target), 0);
    assert_eq!(inventory_slot(&state, 0), ("minecraft:water_bucket", 1));
    state.tick(Instant::now());
    assert_eq!(use_ids(&recorder), [ids::BLOCK_CHANGED_ACK]);
}

/// M10 D16 (S6): a survival diamond ore broken with a diamond pickaxe pairs the diamond, then
/// the experience orbs (split by the award ladder), all before the block's `block_update`;
/// the first tracker pass then resends their synched data once each, in id order.
#[test]
fn survival_ore_break_pairs_the_drop_then_the_orbs_before_the_block_update() {
    let (mut state, _storage, _channel, recorder, target) = setup(|_| {});
    let ore = plank_data::blocks::default_state("minecraft:diamond_ore").unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(target, ore, UpdateFlags::ALL)
    );
    state.tick(Instant::now());
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(
            0,
            plank_items::ItemStack::of(
                plank_items::ItemId::from_name("minecraft:diamond_pickaxe").unwrap(),
                1,
            ),
        );
    dig_through(&mut state, target);
    recorder.0.lock().unwrap().clear();
    state.tick(Instant::now());
    let sent = packets(&recorder);
    let interesting: Vec<(i32, i32)> = sent
        .iter()
        .filter(|(id, _)| [ids::ADD_ENTITY, ids::SET_ENTITY_DATA, ids::BLOCK_UPDATE].contains(id))
        .map(|(id, body)| {
            let mut input: &[u8] = body;
            let first = if *id == ids::BLOCK_UPDATE {
                -1
            } else {
                VarInt::decode(&mut input).unwrap().0
            };
            (*id, first)
        })
        .collect();
    let update = interesting
        .iter()
        .position(|(id, _)| *id == ids::BLOCK_UPDATE)
        .expect("the ore's block_update");
    let (before, after) = interesting.split_at(update);
    // Before: add + data per entity (the item, then at least one orb), ids increasing.
    assert!(
        before.len() >= 4 && before.len() % 2 == 0,
        "{interesting:?}"
    );
    let paired: Vec<i32> = before.chunks(2).map(|pair| pair[0].1).collect();
    for pair in before.chunks(2) {
        assert_eq!(
            (pair[0].0, pair[1].0, pair[1].1),
            (ids::ADD_ENTITY, ids::SET_ENTITY_DATA, pair[0].1),
            "{interesting:?}"
        );
    }
    assert!(paired.windows(2).all(|w| w[0] < w[1]), "{interesting:?}");
    // After: one data resend per paired entity, in id order.
    let resent: Vec<i32> = after[1..]
        .iter()
        .filter(|(id, _)| *id == ids::SET_ENTITY_DATA)
        .map(|(_, entity)| *entity)
        .collect();
    assert_eq!(resent, paired, "{interesting:?}");
}

/// `ItemStack.hurtAndBreak`'s break: the `broken` statistic of the tool reaches its
/// scoreboard objective.
#[test]
fn a_broken_tool_reaches_its_objective() {
    use plank_items::components::{ComponentType, ComponentValue};
    use plank_items::{ItemId, ItemStack};

    let (mut state, _storage, _channel, _recorder, _target) = setup(|_| {});
    state.console_command(
        "scoreboard objectives add brokenstat minecraft.broken:minecraft.wooden_pickaxe",
    );
    let mut pickaxe = ItemStack::of(ItemId::from_name("minecraft:wooden_pickaxe").unwrap(), 1);
    let max = pickaxe.max_damage().unwrap();
    pickaxe.set(ComponentType::DAMAGE, ComponentValue::Int(max - 1));
    assert!(
        state
            .players
            .get_mut(&1)
            .unwrap()
            .inventory_mut()
            .items
            .set_main_hand(pickaxe)
    );
    state.damage_main_hand(1, 1);
    let score = state
        .scoreboard
        .board
        .score("brokenstat", "Digger")
        .map_or(0, |score| score.value);
    assert_eq!(score, 1, "the broken tool is mirrored");
}

/// The digging eye point follows the pose: a crouching player's eyes are at the
/// crouching height, not the standing one, and the submerged-mining check reads them.
#[test]
fn the_digging_eye_point_follows_the_crouching_pose() {
    let (mut state, _storage, _channel, _recorder, _target) = setup(|_| {});
    let feet = state.players[&1].pos();
    // Water one block above the feet, at a height between the two eye points: the
    // standing eyes are above its surface, the crouching eyes below it.
    #[allow(clippy::cast_possible_truncation)]
    let above = BlockPos::new(
        feet.x.floor() as i32,
        feet.y.floor() as i32 + 1,
        feet.z.floor() as i32,
    );
    let water = plank_data::blocks::block("minecraft:water")
        .unwrap()
        .state_with(&[("level", "5")])
        .unwrap();
    assert!(
        state
            .level_blocks()
            .set_block_default(above, water, UpdateFlags::ALL)
    );
    let stack = plank_items::ItemStack::EMPTY;
    let standing = state.digger_of(1, &stack).unwrap();
    assert!(!standing.conditions.eyes_in_water);
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::PlayerInput(play::PlayerInput {
                flags: play::input_flags::SHIFT,
            }),
        },
        Instant::now(),
    );
    state.tick(Instant::now());
    let crouching = state.digger_of(1, &stack).unwrap();
    assert!(crouching.eyes.y < standing.eyes.y);
    assert!(crouching.conditions.eyes_in_water);
}

/// `Player.getDestroySpeed` reads the live attributes: a base set on the player (what the
/// attribute command does) reaches the digging conditions, instead of vanilla's defaults.
#[test]
fn digging_reads_the_live_mining_attributes() {
    let (mut state, _storage, _channel, _recorder, _target) = setup(|_| {});
    {
        let attributes = &mut state.players.get_mut(&1).unwrap().living_mut().attributes;
        attributes.set_base("minecraft:mining_efficiency", 5.0);
        attributes.set_base("minecraft:block_break_speed", 2.0);
        attributes.set_base("minecraft:submerged_mining_speed", 0.5);
    }
    let stack = plank_items::ItemStack::EMPTY;
    let digger = state.digger_of(1, &stack).unwrap();
    assert_eq!(digger.conditions.attributes.mining_efficiency, 5.0);
    assert_eq!(digger.conditions.attributes.block_break_speed, 2.0);
    assert_eq!(digger.conditions.attributes.submerged_mining_speed, 0.5);
}

/// Kills or puts to bed the digger.
fn immobilise(state: &mut ServerState, asleep: bool) {
    let player = state.players.get_mut(&1).unwrap();
    if asleep {
        let pos = BlockPos::new(0, -60, 0);
        player.set_sleeping(Some(plank_game::entity::players::SleepInfo {
            pos,
            timer: 0,
        }));
    } else {
        player.living_mut().health = 0.0;
    }
}

fn send(state: &mut ServerState, packet: play::Serverbound) {
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet,
        },
        Instant::now(),
    );
}

/// Paper's `isImmobile`: a dead or sleeping player's dig does nothing and is not
/// acknowledged; the hotbar slot and the position stay.
#[test]
fn a_dead_or_sleeping_player_cannot_act() {
    for asleep in [false, true] {
        let (mut state, _storage, _channel, recorder, target) = setup(|_| {});
        set_mode(&mut state, 1, GameMode::Creative);
        recorder.0.lock().unwrap().clear();
        immobilise(&mut state, asleep);
        let before = state.players[&1].pos();
        dig(&mut state, PlayerActionKind::StartDestroyBlock, target, 1);
        send(
            &mut state,
            play::Serverbound::SetCarriedItem(play::SetCarriedItem { slot: 3 }),
        );
        send(
            &mut state,
            play::Serverbound::MovePlayerPos(play::MovePlayerPos {
                x: before.x + 0.5,
                y: before.y,
                z: before.z,
                flags: 1,
            }),
        );
        use_item(&mut state, 2);
        state.tick(Instant::now());
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        assert_eq!(state.level_blocks().state(target), stone, "asleep {asleep}");
        assert!(
            !ids_of(&recorder).contains(&ids::BLOCK_CHANGED_ACK),
            "asleep {asleep}"
        );
        assert_eq!(
            state.players[&1].inventory().items.selected(),
            0,
            "{asleep}"
        );
        assert_eq!(state.players[&1].pos(), before, "asleep {asleep}");
    }
}

/// `Block.playerWillDestroy` sees the digger: a creative break of unstable TNT does not
/// prime it.
#[test]
fn the_dig_view_knows_the_digger() {
    let (mut state, _storage, _channel, _recorder, target) = setup(|_| {});
    set_mode(&mut state, 1, GameMode::Creative);
    let tnt = plank_data::blocks::default_state("minecraft:tnt").unwrap();
    let unstable = plank_game::blocks::families::state::with_bool(tnt, "unstable", true);
    assert!(
        state
            .level_blocks()
            .set_block_default(target, unstable, UpdateFlags::ALL)
    );
    dig(&mut state, PlayerActionKind::StartDestroyBlock, target, 1);
    assert_eq!(state.level_blocks().state(target), 0, "broken");
    assert!(
        state.block_changes.context.entities.is_empty(),
        "nothing primed"
    );
}

/// Every packet kind the immobile gate drops: a dead or sleeping player's packet does not
/// even count as an action (`resetLastActionTime`), and the menu a close would end stays.
#[test]
fn every_gated_packet_of_an_immobile_player_is_dropped() {
    use play::Serverbound as S;
    let hand = play::InteractionHand::MainHand;
    let pos = BlockPos::new(0, -60, 0);
    let packets = || {
        [
            S::PlayerAction(PlayerAction {
                action: PlayerActionKind::DropItem,
                pos,
                face: 1,
                sequence: VarInt(1),
            }),
            S::UseItemOn(play::UseItemOn {
                hand,
                hit: plank_protocol::types::BlockHitResult {
                    pos,
                    face: 1,
                    cursor: [0.5; 3],
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(2),
            }),
            S::UseItem(play::UseItem {
                hand,
                sequence: VarInt(3),
                yaw: 0.0,
                pitch: 0.0,
            }),
            S::SetCarriedItem(play::SetCarriedItem { slot: 3 }),
            S::Punch(play::Punch),
            S::Attack(play::Attack {
                entity_id: VarInt(999),
            }),
            S::Interact(play::Interact {
                entity_id: VarInt(999),
                hand,
                location: plank_protocol::types::LpVec3::ZERO,
                using_secondary_action: false,
            }),
            S::ContainerClick(play::ContainerClick {
                container_id: VarInt(0),
                state_id: VarInt(0),
                slot: 0,
                button: 0,
                input: play::ClickType::Pickup,
                changed_slots: Vec::new(),
                carried: plank_protocol::types::HashedStack::EMPTY,
            }),
            S::ContainerButtonClick(play::ContainerButtonClick {
                container_id: VarInt(0),
                button_id: VarInt(0),
            }),
            S::SignUpdate(play::SignUpdate {
                pos,
                lines: Default::default(),
                side: play::SignSide::Front,
            }),
            S::ContainerClose(play::ServerboundContainerClose {
                container_id: VarInt(0),
            }),
        ]
    };
    for (asleep, credits) in [(false, false), (true, false), (false, true)] {
        let (mut state, _storage, _channel, recorder, _target) = setup(|_| {});
        if credits {
            state.players.get_mut(&1).unwrap().start_credits();
        } else {
            immobilise(&mut state, asleep);
        }
        recorder.0.lock().unwrap().clear();
        for packet in packets() {
            let text = format!("{packet:?}");
            assert!(super::super::ignored_when_immobile(&packet), "{text}");
            state.players.get_mut(&1).unwrap().set_last_action_ms(1);
            send(&mut state, packet);
            assert_eq!(state.players[&1].last_action_ms(), 1, "{asleep} {text}");
        }
        assert!(ids_of(&recorder).is_empty(), "asleep {asleep}");
        assert_eq!(state.players[&1].inventory().items.selected(), 0);
    }
    // The control: the same packet of a mobile player counts.
    let (mut state, _storage, _channel, _recorder, _target) = setup(|_| {});
    state.players.get_mut(&1).unwrap().set_last_action_ms(1);
    send(
        &mut state,
        S::SetCarriedItem(play::SetCarriedItem { slot: 3 }),
    );
    assert_ne!(state.players[&1].last_action_ms(), 1);
    assert_eq!(state.players[&1].inventory().items.selected(), 3);
}

/// The digging tick builds a world view only while a dig is on: the one with the players when
/// a block can break, the bare one for the cracks, none for a player who is not digging.
#[test]
fn an_idle_digger_builds_no_view() {
    let (mut state, _storage, _channel, _recorder, target) = setup(|_| {});
    let tick = |state: &mut ServerState| {
        for _ in 0..3 {
            state.tick(Instant::now());
        }
    };
    dig(&mut state, PlayerActionKind::StartDestroyBlock, target, 1);
    let (full, bare) = state.interaction.dig_views;
    tick(&mut state);
    assert_eq!(state.interaction.dig_views, (full, bare + 3), "cracks");
    dig(&mut state, PlayerActionKind::AbortDestroyBlock, target, 2);
    let views = state.interaction.dig_views;
    tick(&mut state);
    assert_eq!(state.interaction.dig_views, views, "idle");
    assert!(state.interaction.digs.contains_key(&1), "the state is kept");
}
