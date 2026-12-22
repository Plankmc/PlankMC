//! Chunk broadcast, outbox dispatch and acknowledgements through the game loop.

use std::sync::Arc;
use std::time::Instant;

use plank_data::blocks::default_state;
use plank_game::world::BlockWorld;
use plank_game::world::events::{ShortSet, WorldEvent, section_relative};
use plank_game::world::flags::UpdateFlags;
use plank_ports::testing::MemoryStorage;
use plank_ports::{JoinRequest, Outbound, SpawnPoint, WorldInfo};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockChangedAck, BlockEntityData, BlockUpdate, LevelEvent, SectionBlocksUpdate,
};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};

use super::super::tests::{Channel, Recorder, pump, state_with};
use super::super::{Inbound, ServerState};

fn info() -> WorldInfo {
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

/// A server with one player (connection 1) who received the chunks around spawn.
fn ready() -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    pump(&mut state, &storage, &channel);
    state.tick(Instant::now());
    assert!(state.players[&1].is_chunk_sent(ChunkPos::new(0, 0)));
    recorder.0.lock().unwrap().clear();
    (state, storage, channel, recorder)
}

/// Packets sent since the last clear, as (id, body).
fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

fn decode<P: Decode>(body: &[u8]) -> P {
    let mut input = body;
    P::decode(&mut input).unwrap()
}

fn only(packets: &[(i32, Vec<u8>)], ids: &[i32]) -> Vec<(i32, Vec<u8>)> {
    packets
        .iter()
        .filter(|(id, _)| ids.contains(id))
        .cloned()
        .collect()
}

fn ids(packets: &[(i32, Vec<u8>)]) -> Vec<i32> {
    packets.iter().map(|(id, _)| *id).collect()
}

const BLOCK_IDS: [i32; 4] = [
    cb::BLOCK_UPDATE,
    cb::SECTION_BLOCKS_UPDATE,
    cb::BLOCK_ENTITY_DATA,
    cb::BLOCK_CHANGED_ACK,
];

#[test]
fn one_change_sends_block_update_before_the_ack() {
    let (mut state, _storage, _channel, recorder) = ready();
    let stone = default_state("minecraft:stone").unwrap();
    let pos = BlockPos::new(3, -60, 4);
    assert!(
        state
            .level_blocks()
            .set_block_default(pos, stone, UpdateFlags::ALL)
    );
    assert!(state.block_changes.ack(1, 7));
    assert!(state.block_changes.ack(1, 6));
    // Nothing is sent before the tick.
    assert!(only(&packets(&recorder), &BLOCK_IDS).is_empty());
    state.tick(Instant::now());
    let sent = only(&packets(&recorder), &BLOCK_IDS);
    assert_eq!(ids(&sent), [cb::BLOCK_UPDATE, cb::BLOCK_CHANGED_ACK]);
    let update: BlockUpdate = decode(&sent[0].1);
    assert_eq!((update.pos, update.state.0), (pos, i32::from(stone)));
    let ack: BlockChangedAck = decode(&sent[1].1);
    assert_eq!(ack.sequence.0, 7);
    // The next tick sends nothing new.
    recorder.0.lock().unwrap().clear();
    state.tick(Instant::now());
    assert!(only(&packets(&recorder), &BLOCK_IDS).is_empty());
}

#[test]
fn several_changes_in_a_section_send_one_section_update_in_set_order() {
    let (mut state, _storage, _channel, recorder) = ready();
    let stone = default_state("minecraft:stone").unwrap();
    let dirt = default_state("minecraft:dirt").unwrap();
    let low = [
        BlockPos::new(1, -60, 1),
        BlockPos::new(2, -60, 1),
        BlockPos::new(1, -59, 5),
    ];
    let high = BlockPos::new(1, 20, 1);
    {
        let mut world = state.level_blocks();
        // The higher section changes first; sections still go out bottom first.
        world.set_block_default(high, dirt, UpdateFlags::ALL);
        for pos in low {
            world.set_block_default(pos, stone, UpdateFlags::ALL);
        }
    }
    state.tick(Instant::now());
    let sent = only(&packets(&recorder), &BLOCK_IDS);
    assert_eq!(ids(&sent), [cb::SECTION_BLOCKS_UPDATE, cb::BLOCK_UPDATE]);
    let section: SectionBlocksUpdate = decode(&sent[0].1);
    assert_eq!(section.section, low[0].section());
    let mut set = ShortSet::new();
    for pos in low {
        set.insert(section_relative(pos));
    }
    let order: Vec<i16> = section
        .changes
        .iter()
        .map(|c| (i16::from(c.x) << 8) | (i16::from(c.z) << 4) | i16::from(c.y))
        .collect();
    assert_eq!(order, set.iter().collect::<Vec<_>>());
    assert!(section.changes.iter().all(|c| c.state == i32::from(stone)));
    let update: BlockUpdate = decode(&sent[1].1);
    assert_eq!(update.pos, high);
}

#[test]
fn block_entities_with_update_packets_follow_their_block_update() {
    let (mut state, _storage, _channel, recorder) = ready();
    let sign = default_state("minecraft:oak_sign").unwrap();
    let chest = default_state("minecraft:chest").unwrap();
    let sign_pos = BlockPos::new(5, -60, 5);
    {
        let mut world = state.level_blocks();
        world.set_block_default(sign_pos, sign, UpdateFlags::ALL);
        // A chest in another section: no block entity data (containers have no update packet).
        world.set_block_default(BlockPos::new(5, 0, 5), chest, UpdateFlags::ALL);
    }
    state.tick(Instant::now());
    let sent = only(&packets(&recorder), &BLOCK_IDS);
    assert_eq!(
        ids(&sent),
        [cb::BLOCK_UPDATE, cb::BLOCK_ENTITY_DATA, cb::BLOCK_UPDATE]
    );
    let data: BlockEntityData = decode(&sent[1].1);
    assert_eq!(data.pos, sign_pos);
    assert!(data.data.0.is_some());
}

#[test]
fn level_events_reach_players_in_range_except_the_source() {
    let (mut state, _storage, _channel, recorder) = ready();
    let near = BlockPos::new(0, -60, 10);
    let far = BlockPos::new(0, -60, 100);
    let me = state.players[&1].entity_id();
    let events = &mut state.block_changes.context.events;
    for (pos, except) in [(near, None), (far, None), (near, Some(me))] {
        events.push(WorldEvent::LevelEvent {
            event: 2001,
            pos,
            data: 1,
            global: false,
            except,
        });
    }
    state.tick(Instant::now());
    let sent = only(&packets(&recorder), &[cb::LEVEL_EVENT]);
    assert_eq!(sent.len(), 1);
    let event: LevelEvent = decode(&sent[0].1);
    assert_eq!(event.pos, near);
    assert!(state.block_changes.context.events.events().is_empty());
}

/// A second player (connection 2) joined to `state`, with its packets.
fn join_second(
    state: &mut ServerState,
    storage: &Arc<MemoryStorage>,
    channel: &Channel,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 2,
            profile: GameProfile::offline("Bravo"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    assert!(state.players.contains_key(&2));
    recorder
}

/// `global_sound_events` (`ServerLevel.globalLevelEvent`): on, a global level event reaches
/// every player with `global` set and a position clamped to 32 blocks from each; off, it is a
/// plain level event within 64 blocks. (Event 1028, the dragon death sound: a global event
/// Paper does not reroute the way it does 1023 and 1038.)
#[test]
fn global_level_events_follow_global_sound_events() {
    let (mut state, storage, channel, recorder) = ready();
    let bravo = join_second(&mut state, &storage, &channel);
    let far = BlockPos::new(0, -60, 100);
    state
        .block_changes
        .context
        .events
        .push(WorldEvent::LevelEvent {
            event: 1028,
            pos: far,
            data: 0,
            global: true,
            except: None,
        });
    state.tick(Instant::now());
    for (who, packets) in [("Alex", packets(&recorder)), ("Bravo", packets(&bravo))] {
        let sent = only(&packets, &[cb::LEVEL_EVENT]);
        assert_eq!(sent.len(), 1, "{who}");
        let event: LevelEvent = decode(&sent[0].1);
        assert!(event.global, "{who}");
        // The player is at (0.5, -60, 0.5): the event is 100 blocks away, so it moves to
        // 32 blocks from the player along the line to it.
        assert_eq!(event.pos, BlockPos::new(0, -60, 32), "{who}");
    }
    // Off: the same far event reaches nobody, a near one is local.
    state.console_command("gamerule global_sound_events false");
    recorder.0.lock().unwrap().clear();
    bravo.0.lock().unwrap().clear();
    let near = BlockPos::new(0, -60, 10);
    for pos in [far, near] {
        state
            .block_changes
            .context
            .events
            .push(WorldEvent::LevelEvent {
                event: 1028,
                pos,
                data: 0,
                global: true,
                except: None,
            });
        state.tick(Instant::now());
    }
    let sent = only(&packets(&recorder), &[cb::LEVEL_EVENT]);
    assert_eq!(sent.len(), 1);
    let event: LevelEvent = decode(&sent[0].1);
    assert!(!event.global);
    assert_eq!(event.pos, near);
}

/// Paper's end-portal spawn event (1038): not vanilla's 32-block clamp but its own
/// relative placement — the event's block position within the view distance (2 chunks =
/// 32 blocks here), else that far toward it horizontally, at the event's own height,
/// always with `global` set; with the gamerule off it reaches only this level within
/// the sound radius (64 blocks by default).
#[test]
fn end_portal_spawn_event_uses_paper_relative_positions() {
    let (mut state, _storage, _channel, recorder) = ready();
    let push = |state: &mut ServerState, pos: BlockPos| {
        state
            .block_changes
            .context
            .events
            .push(WorldEvent::LevelEvent {
                event: 1038,
                pos,
                data: 0,
                global: true,
                except: None,
            });
        state.tick(Instant::now());
    };
    // Far: 100 blocks east and 60 up. Paper moves the position 32 blocks toward it
    // horizontally (the player is at (0.5, -60, 0.5)) and keeps the event's height.
    push(&mut state, BlockPos::new(100, 0, 0));
    let sent = only(&packets(&recorder), &[cb::LEVEL_EVENT]);
    assert_eq!(sent.len(), 1);
    let event: LevelEvent = decode(&sent[0].1);
    assert!(event.global);
    assert_eq!(event.pos, BlockPos::new(32, 0, 0));
    // Near: inside the view distance the position is the event's own.
    recorder.0.lock().unwrap().clear();
    push(&mut state, BlockPos::new(10, -60, 0));
    let sent = only(&packets(&recorder), &[cb::LEVEL_EVENT]);
    assert_eq!(sent.len(), 1);
    let event: LevelEvent = decode(&sent[0].1);
    assert!(event.global);
    assert_eq!(event.pos, BlockPos::new(10, -60, 0));
    // Gamerule off: beyond the 64-block sound radius nothing arrives; inside it the
    // packet still carries `global` at the event's own position.
    state.console_command("gamerule global_sound_events false");
    recorder.0.lock().unwrap().clear();
    push(&mut state, BlockPos::new(100, 0, 0));
    assert!(only(&packets(&recorder), &[cb::LEVEL_EVENT]).is_empty());
    push(&mut state, BlockPos::new(30, -60, 10));
    let sent = only(&packets(&recorder), &[cb::LEVEL_EVENT]);
    assert_eq!(sent.len(), 1);
    let event: LevelEvent = decode(&sent[0].1);
    assert!(event.global);
    assert_eq!(event.pos, BlockPos::new(30, -60, 10));
}

/// Paper's wither spawn event (1023) has the same patch shape as the end-portal spawn
/// event: view-distance-relative placement at the event's height, `global` always set,
/// and the sound radius gating with the gamerule off.
#[test]
fn wither_spawn_event_uses_paper_relative_positions() {
    let (mut state, _storage, _channel, recorder) = ready();
    let push = |state: &mut ServerState, pos: BlockPos| {
        state
            .block_changes
            .context
            .events
            .push(WorldEvent::LevelEvent {
                event: 1023,
                pos,
                data: 0,
                global: true,
                except: None,
            });
        state.tick(Instant::now());
    };
    push(&mut state, BlockPos::new(100, 0, 0));
    let sent = only(&packets(&recorder), &[cb::LEVEL_EVENT]);
    assert_eq!(sent.len(), 1);
    let event: LevelEvent = decode(&sent[0].1);
    assert!(event.global);
    assert_eq!(event.pos, BlockPos::new(32, 0, 0));
    state.console_command("gamerule global_sound_events false");
    recorder.0.lock().unwrap().clear();
    push(&mut state, BlockPos::new(100, 0, 0));
    assert!(only(&packets(&recorder), &[cb::LEVEL_EVENT]).is_empty());
    push(&mut state, BlockPos::new(30, -60, 10));
    let sent = only(&packets(&recorder), &[cb::LEVEL_EVENT]);
    assert_eq!(sent.len(), 1);
    let event: LevelEvent = decode(&sent[0].1);
    assert!(event.global);
    assert_eq!(event.pos, BlockPos::new(30, -60, 10));
}

#[test]
fn direct_sounds_go_inline_by_name() {
    use plank_game::world::events::SoundSource;
    use plank_protocol::packets::play::{Sound, SoundEventRef};
    use plank_types::Identifier;

    let (mut state, _storage, _channel, recorder) = ready();
    let location = Identifier::parse("plank:custom.tune").unwrap();
    for z in [10.5, 100.5] {
        state
            .block_changes
            .context
            .events
            .push(WorldEvent::DirectSound {
                sound: plank_game::world::events::DirectSound {
                    location: location.clone(),
                    fixed_range: None,
                },
                source: SoundSource::Records,
                pos: [0.5, -59.5, z],
                volume: 3.0,
                pitch: 1.0,
                except: None,
            });
    }
    state.tick(Instant::now());
    // Within 16 × 3 blocks only: holder id 0, the name, no fixed range.
    let sent = only(&packets(&recorder), &[cb::SOUND]);
    assert_eq!(sent.len(), 1);
    let sound: Sound = decode(&sent[0].1);
    assert_eq!(
        sound.sound,
        SoundEventRef::Direct {
            location,
            fixed_range: None,
        }
    );
    assert_eq!(sound.source, VarInt(SoundSource::Records as i32));
    assert_eq!((sound.volume, sound.pitch), (3.0, 1.0));
    assert_eq!(sent[0].1[0], 0);
}

/// `SoundEvent.getRange`: a direct event's fixed range wins over the volume; a registry event
/// (or a direct one without a range) is heard within 16 × max(volume, 1) blocks.
#[test]
fn sound_range_follows_the_fixed_range() {
    use plank_protocol::packets::play::block::SoundEventRef;
    use plank_types::Identifier;

    let location = Identifier::parse("plank:custom.tune").unwrap();
    let fixed = SoundEventRef::Direct {
        location: location.clone(),
        fixed_range: Some(4.0),
    };
    assert_eq!(super::sound_range(&fixed, 3.0), 4.0);
    let direct = SoundEventRef::Direct {
        location,
        fixed_range: None,
    };
    assert_eq!(super::sound_range(&direct, 3.0), 48.0);
    assert_eq!(super::sound_range(&SoundEventRef::Registry(1), 2.0), 32.0);
    assert_eq!(super::sound_range(&SoundEventRef::Registry(1), 0.5), 16.0);
}
