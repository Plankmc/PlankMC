//! Item entities in the game loop (M7 D26, D27): spawning and tracking, drops from the outbox,
//! the drop limits, and the entity slot of saved chunks.

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::EntityKind;
use plank_game::entity::item::{LIFETIME, SpawnSpec};
use plank_game::world::events::WorldEvent;
use plank_items::{ItemId, ItemStack};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::{MemoryStorage, Request};
use plank_ports::{
    ChunkKey, EntityLoadResult, JoinRequest, LevelId, Outbound, SpawnPoint, StoredEntities,
    WorldInfo,
};
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{self, AddEntity, PlayerActionKind, SetEntityData};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile, TextComponent};

use super::super::chunks::{ChunkCtx, EntitySlot};
use super::super::tests::{Channel, Recorder, pump, restarted, state_with};
use super::super::{Inbound, ServerState};
use super::drops::{CreativeDropThrottle, DropRate};
use super::item::item_entity_type;

pub(super) fn info() -> WorldInfo {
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

pub(super) fn key(pos: ChunkPos) -> ChunkKey {
    ChunkKey::new(LevelId::OVERWORLD, pos)
}

/// A server with one loaded player (connection 1) who received the chunks around spawn;
/// `prepare` runs on the storage before the join (scripted entity slots).
pub(super) fn ready(
    prepare: impl FnOnce(&MemoryStorage),
) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    prepare(&storage);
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
    state.handle_packet(1, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    recorder.0.lock().unwrap().clear();
    (state, storage, channel, recorder)
}

/// Packets sent since the last clear, as (id, body).
pub(super) fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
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

pub(super) fn decode<P: Decode>(body: &[u8]) -> P {
    // The recorded body is the in-process form (the adapter runs in the network layer).
    let mut input = body;
    P::decode(&mut input).unwrap_or_else(|error| {
        let hex: String = body.iter().fold(String::new(), |mut text, byte| {
            use std::fmt::Write as _;
            let _ = write!(text, "{byte:02x}");
            text
        });
        panic!("{error}: {hex}")
    })
}

pub(super) fn ids(recorder: &Recorder) -> Vec<i32> {
    packets(recorder).into_iter().map(|(id, _)| id).collect()
}

pub(super) fn stone(count: i32) -> ItemStack {
    ItemStack::of(ItemId::from_name("minecraft:stone").unwrap(), count)
}

pub(super) fn floating(pos: [f64; 3]) -> SpawnSpec {
    SpawnSpec {
        pos,
        motion: [0.0; 3],
        pickup_delay: 10,
        thrower: None,
    }
}

pub(super) fn doubles(v: [f64; 3]) -> Tag {
    Tag::List(v.iter().map(|&c| Tag::Double(c)).collect())
}

/// A stored item that floats (`NoGravity`), with a key Plank does not own.
fn stored_item(pos: [f64; 3], uuid: [i32; 4]) -> Compound {
    Compound::new()
        .with("id", "minecraft:item")
        .with("Pos", doubles(pos))
        .with("Motion", doubles([0.0; 3]))
        .with("NoGravity", true)
        .with("UUID", Tag::IntArray(uuid.to_vec()))
        .with("Age", 7_i16)
        .with("Paper.Origin", doubles(pos))
        .with(
            "Item",
            Compound::new()
                .with("id", "minecraft:stone")
                .with("count", 3_i32),
        )
}

fn opaque(id: &str, x: f64) -> Compound {
    Compound::new()
        .with("id", id)
        .with("Pos", doubles([x, -60.0, 1.0]))
        .with("Custom", 42_i32)
}

pub(super) fn save_dirty(state: &mut ServerState) {
    let ctx = ChunkCtx {
        storage: state.storage.as_ref(),
        generator: state.world.generator.as_ref(),
        game_time: 0,
        entities: Some(&state.block_changes.context.entities),
    };
    state.world.chunks.save_dirty(&ctx);
}

/// [`save_dirty`], then storage writes it.
pub(super) fn save_and_write(state: &mut ServerState, storage: &MemoryStorage) {
    save_dirty(state);
    storage.complete_all();
}

pub(super) fn entity_saves(storage: &MemoryStorage, pos: ChunkPos) -> Vec<usize> {
    storage
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::SaveEntities(k, n) if k == key(pos) => Some(n),
            _ => None,
        })
        .collect()
}

#[test]
fn spawned_item_pairs_at_once_then_resends_its_data() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = state
        .spawn_item(stone(2), &floating([0.5, -50.0, 0.5]))
        .unwrap();
    // The pairing bundle (spike S5): delimiter, add_entity, set_entity_data, delimiter.
    let sent = packets(&recorder);
    let kinds: Vec<i32> = sent.iter().map(|(k, _)| *k).collect();
    assert_eq!(
        kinds,
        [
            cb::BUNDLE_DELIMITER,
            cb::ADD_ENTITY,
            cb::SET_ENTITY_DATA,
            cb::BUNDLE_DELIMITER
        ]
    );
    let add: AddEntity = decode(&sent[1].1);
    assert_eq!(add.entity_id.0, id);
    assert_eq!(add.entity_type.0, item_entity_type());
    assert!((add.y - -50.0).abs() < 1e-9);
    let data: SetEntityData = decode(&sent[2].1);
    assert_eq!(data.items.len(), 1);
    assert_eq!(data.items[0].index, 8);
    assert_eq!(state.tracking.entity_viewers(id), [1]);

    // The next tick's tracker pass (6a″, before the entity phase) resends the dirty stack
    // with the forced position sync of a new viewer; the motion gained from gravity in that
    // tick's entity phase goes out with a later update.
    recorder.0.lock().unwrap().clear();
    state.tick(Instant::now());
    let kinds = ids(&recorder);
    assert_eq!(kinds, [cb::ENTITY_POSITION_SYNC, cb::SET_ENTITY_DATA]);

    // Nothing is spawned for an empty stack or in an unloaded chunk.
    assert_eq!(
        state.spawn_item(ItemStack::EMPTY, &floating([0.5, -50.0, 0.5])),
        None
    );
    assert_eq!(
        state.spawn_item(stone(1), &floating([10_000.5, -50.0, 0.5])),
        None
    );
}

#[test]
fn despawned_item_is_removed_for_viewers() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let id = state
        .spawn_item(stone(1), &floating([0.5, -50.0, 0.5]))
        .unwrap();
    state.item_mut(id).unwrap().1.age = LIFETIME - 1;
    recorder.0.lock().unwrap().clear();
    state.tick(Instant::now());
    let sent = packets(&recorder);
    let removal = sent
        .iter()
        .find(|(k, _)| *k == cb::REMOVE_ENTITIES)
        .expect("remove_entities");
    let removal: play::RemoveEntities = decode(&removal.1);
    assert_eq!(removal.entity_ids, [VarInt(id)]);
    assert_eq!(state.item_count(), 0);
    assert!(state.tracking.entity_viewers(id).is_empty());
}

#[test]
fn outbox_item_events_spawn_at_the_given_position() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    state.spawn_from_events(vec![
        WorldEvent::SpawnItem {
            pos: [1.25, -55.0, 2.75],
            stack: stone(4),
            motion: Some([0.0, 0.1, 0.0]),
            pickup_delay: 0,
            thrower: Some(7),
            owner: Some(9),
            motion_drawn: false,
        },
        // Resolved by the loot engine before the broadcast: never rolled here.
        WorldEvent::DropResources {
            pos: BlockPos::new(0, -61, 0),
            state: 1,
            block_entity: None,
            breaker: Some(1),
            around: plank_game::loot::eval::Neighbours::at(
                &plank_game::world::memory::MemoryWorld::new(),
                BlockPos::new(0, -61, 0),
            ),
        },
    ]);
    let items: Vec<(Option<u128>, Option<u128>)> = state
        .block_changes
        .context
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) => Some((item.thrower, item.owner)),
            _ => None,
        })
        .collect();
    assert_eq!(items, [(Some(7), Some(9))]);
    let adds: Vec<AddEntity> = packets(&recorder)
        .iter()
        .filter(|(k, _)| *k == cb::ADD_ENTITY)
        .map(|(_, body)| decode(body))
        .collect();
    assert_eq!(adds.len(), 1);
    assert_eq!((adds[0].x, adds[0].y, adds[0].z), (1.25, -55.0, 2.75));
    assert!((adds[0].velocity.0.y - 0.1).abs() < 1e-3);
}

#[test]
fn twentieth_extra_drop_in_one_tick_kicks() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let drop = |state: &mut ServerState, kind| {
        state.handle_packet(
            1,
            play::Serverbound::PlayerAction(play::PlayerAction {
                action: kind,
                pos: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: VarInt(0),
            }),
        );
    };
    // Dropping the whole stack is not limited.
    for _ in 0..50 {
        drop(&mut state, PlayerActionKind::DropAllItems);
    }
    for _ in 0..20 {
        drop(&mut state, PlayerActionKind::DropItem);
    }
    assert!(!state.players[&1].is_disconnected());
    drop(&mut state, PlayerActionKind::DropItem);
    assert!(state.players[&1].is_disconnected());
    let disconnect = packets(&recorder)
        .into_iter()
        .find(|(k, _)| *k == cb::DISCONNECT)
        .expect("disconnect");
    let disconnect: play::Disconnect = decode(&disconnect.1);
    assert_eq!(
        disconnect.reason,
        TextComponent::text("You dropped your items too quickly (Hacking?)")
    );
}

#[test]
fn drop_rate_resets_each_tick() {
    let mut rate = DropRate::default();
    for _ in 0..20 {
        assert!(rate.allow(5));
    }
    assert!(!rate.allow(5));
    assert!(rate.allow(6));
}

#[test]
fn creative_drops_are_throttled() {
    let mut throttle = CreativeDropThrottle::default();
    // 1480 / 20: 74 drops in a burst.
    for _ in 0..74 {
        assert!(throttle.try_drop());
    }
    assert!(!throttle.try_drop());
    for _ in 0..20 {
        throttle.tick();
    }
    assert!(throttle.try_drop());
    assert!(!throttle.try_drop());
}

#[test]
fn items_saved_and_reloaded_with_opaque_neighbours() {
    let home = ChunkPos::new(0, 0);
    let root = Compound::new()
        .with("DataVersion", 4790_i32)
        .with("Position", Tag::IntArray(vec![0, 0]))
        .with("Entities", Tag::List(Vec::new()))
        .with("Paper.Extra", 1_i8);
    let stored = vec![
        // A living entity that is no mob stays opaque (every mob type has a species now).
        opaque("minecraft:mannequin", 1.0),
        stored_item([2.5, -50.0, 2.5], [1, 2, 3, 4]),
        opaque("minecraft:mannequin", 3.0),
    ];
    let (mut state, storage, _channel, _recorder) = ready(|storage| {
        storage.script_entities(
            key(home),
            EntityLoadResult::Loaded(Box::new(StoredEntities {
                entities: stored.clone(),
                raw: Arc::new(root.clone()),
            })),
        );
    });
    // The stored item became a record of the store, paired with the player by the next
    // tracker pass (its chunk is sent after the entity phase that adopted it).
    state.tick(Instant::now());
    assert_eq!(state.item_count(), 1);
    let id = state
        .block_changes
        .context
        .entities
        .iter()
        .map(|e| e.base.id)
        .next()
        .unwrap();
    assert_eq!(state.tracking.entity_viewers(id), [1]);

    storage.clear_requests();
    save_and_write(&mut state, &storage);
    let saved = storage.entities(key(home)).expect("entity save");
    assert_eq!(saved.raw.as_deref(), Some(&root));
    assert_eq!(saved.entities.len(), 3);
    // Opaque entities first, as loaded and in order; then the item.
    assert_eq!(saved.entities[0], stored[0]);
    assert_eq!(saved.entities[1], stored[2]);
    let item = &saved.entities[2];
    assert_eq!(item.int_array("UUID"), Some(&[1, 2, 3, 4][..]));
    assert!(item.contains_key("Paper.Origin"));
    assert!(item.short("Age").unwrap() > 7);
    assert_eq!(item.numbers("Pos").unwrap(), [2.5, -50.0, 2.5]);

    // Reloading the save gives the same split.
    let reloaded = EntitySlot::from_load(
        EntityLoadResult::Loaded(Box::new(StoredEntities {
            entities: saved.entities.clone(),
            raw: saved.raw.clone().unwrap(),
        })),
        true,
    );
    assert_eq!(reloaded.opaque, [stored[0].clone(), stored[2].clone()]);
    assert_eq!(reloaded.pending_records.len(), 1);
    assert_eq!(
        reloaded.pending_records[0].base.uuid,
        0x0000_0001_0000_0002_0000_0003_0000_0004
    );
    assert!(reloaded.writable);

    // The item despawns: one more save writes the opaque entities alone, then nothing.
    state.item_mut(id).unwrap().1.age = LIFETIME - 1;
    state.tick(Instant::now());
    storage.clear_requests();
    save_dirty(&mut state);
    assert_eq!(entity_saves(&storage, home), [2]);
    save_dirty(&mut state);
    assert_eq!(entity_saves(&storage, home), [2]);
}

#[test]
fn a_slot_left_empty_is_cleared_once() {
    let home = ChunkPos::new(0, 0);
    let (mut state, storage, _channel, _recorder) = ready(|_| {});
    let id = state
        .spawn_item(stone(1), &floating([0.5, -50.0, 0.5]))
        .unwrap();
    state.item_mut(id).unwrap().0.no_gravity = true;
    // The game loop refreshes the records after every change; this test changes one directly.
    state.refresh_store_records();
    // Chunks without items save no entities.
    storage.clear_requests();
    save_dirty(&mut state);
    assert_eq!(entity_saves(&storage, home), [1]);
    assert!(entity_saves(&storage, ChunkPos::new(1, 0)).is_empty());

    state.item_mut(id).unwrap().1.age = LIFETIME - 1;
    state.tick(Instant::now());
    storage.clear_requests();
    save_dirty(&mut state);
    save_dirty(&mut state);
    assert_eq!(entity_saves(&storage, home), [0]);
}

#[test]
fn unloading_saves_and_untracks_the_chunk_items() {
    let (mut state, storage, channel, _recorder) = ready(|_| {});
    let far = ChunkPos::new(1, 0);
    let id = state
        .spawn_item(stone(1), &floating([16.5, -50.0, 0.5]))
        .unwrap();
    state.item_mut(id).unwrap().0.no_gravity = true;
    assert_eq!(state.tracking.entity_viewers(id), [1]);
    storage.clear_requests();
    // The player leaves: its chunks unload after the unload delay.
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    for _ in 0..400 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    assert_eq!(state.item_count(), 0);
    assert_eq!(entity_saves(&storage, far), [1]);
    let saved = storage.entities(key(far)).unwrap();
    assert_eq!(
        plank_game::entity::item::ItemEntity::from_nbt(&saved.entities[0])
            .unwrap()
            .stack(),
        &stone(1)
    );
}

/// Puts `stack` into inventory slot `index` of player 1.
fn give(state: &mut ServerState, index: usize, stack: ItemStack) {
    let player = state.players.get_mut(&1).unwrap();
    player.inventory_mut().items.set_stack(index, stack);
}

/// An item at player 1's feet that can be picked up at once.
fn item_at_player(state: &mut ServerState, stack: ItemStack, owner: Option<u128>) -> i32 {
    let pos = state.players[&1].pos();
    let id = state
        .spawn_item(
            stack,
            &SpawnSpec {
                pos: [pos.x, pos.y, pos.z],
                motion: [0.0; 3],
                pickup_delay: 0,
                thrower: None,
            },
        )
        .unwrap();
    let (base, item) = state.item_mut(id).unwrap();
    base.no_gravity = true;
    item.owner = owner;
    id
}

#[test]
fn pickup_goes_into_the_inventory_in_paper_order() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    give(&mut state, 0, stone(60));
    // The broadcast of the given stack, then the pickup tick.
    state.tick(Instant::now());
    let id = item_at_player(&mut state, stone(10), None);
    recorder.0.lock().unwrap().clear();
    // The touch in the player tick (6b″), then the next tick's menu step and removal.
    state.tick(Instant::now());
    state.tick(Instant::now());
    let items = &state.players[&1].inventory().items;
    assert_eq!(items.stack(0), Some(stone(64)));
    assert_eq!(items.stack(1), Some(stone(6)));
    assert_eq!(state.item_count(), 0);
    // Spike S5: take_item_entity, the receiving slots, then remove_entities.
    let order: Vec<i32> = ids(&recorder)
        .into_iter()
        .filter(|k| {
            [
                cb::TAKE_ITEM_ENTITY,
                cb::CONTAINER_SET_SLOT,
                cb::REMOVE_ENTITIES,
            ]
            .contains(k)
        })
        .collect();
    assert_eq!(
        order,
        [
            cb::TAKE_ITEM_ENTITY,
            cb::CONTAINER_SET_SLOT,
            cb::CONTAINER_SET_SLOT,
            cb::REMOVE_ENTITIES
        ]
    );
    let take = packets(&recorder)
        .into_iter()
        .find(|(k, _)| *k == cb::TAKE_ITEM_ENTITY)
        .unwrap();
    let take: play::TakeItemEntity = decode(&take.1);
    assert_eq!((take.item_id, take.amount), (VarInt(id), VarInt(10)));
}

/// `ItemEntity.playerTouch` when the inventory takes only part of the stack: the real
/// `Inventory.add` inserts into the last free room, the next round makes no progress and
/// returns false. The ground item keeps only what did not fit, and the source reports a
/// pickup only when `add` returns true, so no take packet goes out for that part.
#[test]
fn a_partial_pickup_keeps_only_the_remainder_on_the_ground() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    give(&mut state, 0, stone(60));
    for index in 1..36 {
        give(&mut state, index, stone(64));
    }
    state.tick(Instant::now());
    recorder.0.lock().unwrap().clear();
    let id = item_at_player(&mut state, stone(10), None);
    state.tick(Instant::now());
    // Four fit in slot 0; the remaining six have nowhere to go.
    assert_eq!(
        state.players[&1].inventory().items.stack(0),
        Some(stone(64))
    );
    assert_eq!(state.item_mut(id).unwrap().1.stack(), &stone(6));
    assert_eq!(state.item_count(), 1);
    assert!(!ids(&recorder).contains(&cb::TAKE_ITEM_ENTITY));
    // A freed slot takes the remainder, reported as the six that were still there.
    give(&mut state, 1, stone(0));
    recorder.0.lock().unwrap().clear();
    state.tick(Instant::now());
    assert_eq!(state.players[&1].inventory().items.stack(1), Some(stone(6)));
    assert_eq!(state.item_count(), 0);
    let take = packets(&recorder)
        .into_iter()
        .find(|(k, _)| *k == cb::TAKE_ITEM_ENTITY)
        .unwrap();
    let take: play::TakeItemEntity = decode(&take.1);
    assert_eq!((take.item_id, take.amount), (VarInt(id), VarInt(6)));
}

#[test]
fn a_full_inventory_leaves_the_item_and_an_owner_keeps_it() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    for index in 0..36 {
        give(&mut state, index, stone(64));
    }
    let id = item_at_player(&mut state, stone(3), None);
    state.tick(Instant::now());
    assert_eq!(state.item_mut(id).unwrap().1.stack(), &stone(3));

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let id = item_at_player(&mut state, stone(3), Some(12_345));
    state.tick(Instant::now());
    assert_eq!(state.item_mut(id).unwrap().1.stack(), &stone(3));
    assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(0)));
}

#[test]
fn q_drop_throws_from_the_hand_with_the_player_as_thrower() {
    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    give(&mut state, 0, stone(5));
    state.tick(Instant::now());
    recorder.0.lock().unwrap().clear();
    let drop = |state: &mut ServerState, kind| {
        state.handle_packet(
            1,
            play::Serverbound::PlayerAction(play::PlayerAction {
                action: kind,
                pos: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: VarInt(0),
            }),
        );
    };
    drop(&mut state, PlayerActionKind::DropItem);
    assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(4)));
    let uuid = state.players[&1].uuid().as_u128();
    let thrown: Vec<(ItemStack, Option<u128>, i32)> = state
        .block_changes
        .context
        .entities
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Item(item) => Some((item.stack().clone(), item.thrower, item.pickup_delay)),
            _ => None,
        })
        .collect();
    assert_eq!(thrown, [(stone(1), Some(uuid), 40)]);
    // The client predicted the removal: the next broadcast sends no slot update.
    state.tick(Instant::now());
    assert!(!ids(&recorder).contains(&cb::CONTAINER_SET_SLOT));

    drop(&mut state, PlayerActionKind::DropAllItems);
    assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(0)));
    assert_eq!(state.item_count(), 2);
}

#[test]
fn creative_drops_use_one_throttle() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Creative);
    let creative = |state: &mut ServerState| {
        state.handle_packet(
            1,
            play::Serverbound::SetCreativeModeSlot(play::SetCreativeModeSlot {
                slot: -1,
                stack: plank_protocol::types::DelimitedStack::Item(
                    plank_protocol::types::DelimitedItem {
                        count: 1,
                        item: i32::from(ItemId::from_name("minecraft:stone").unwrap().raw()),
                        added: Vec::new(),
                        removed: Vec::new(),
                    },
                ),
            }),
        );
    };
    for _ in 0..80 {
        creative(&mut state);
    }
    // 1480 / 20: 74 drops in a burst, the rest ignored.
    assert_eq!(state.item_count(), 74);
    let uuid = state.players[&1].uuid().as_u128();
    assert!(
        state
            .block_changes
            .context
            .entities
            .iter()
            .all(|e| matches!(&e.kind, EntityKind::Item(item) if item.thrower == Some(uuid)))
    );
}

/// ADR 0022: `player.drop_item`, `player.pickup_item` and `player.death` through the game
/// loop, with Paper's answer to a cancel or a change.
mod hooks {
    use plank_game::hooks::recording::{Answer, Call, RecordingHooks};
    use plank_game::hooks::{DeathChange, HookId, ItemRef, Observed};
    use plank_game::living::damage::DamageSource;
    use plank_protocol::packets::play::{PlayerCombatKill, SystemChat};

    use super::super::super::tests::install_hooks;
    use super::*;

    fn hooked() -> (ServerState, Recorder, Arc<RecordingHooks>) {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        let hooks = Arc::new(RecordingHooks::new());
        install_hooks(&mut state, hooks.clone());
        (state, recorder, hooks)
    }

    fn q(state: &mut ServerState) {
        state.handle_packet(
            1,
            play::Serverbound::PlayerAction(play::PlayerAction {
                action: PlayerActionKind::DropItem,
                pos: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: VarInt(0),
            }),
        );
    }

    fn dropped(hooks: &RecordingHooks) -> Vec<Observed> {
        hooks
            .observed()
            .into_iter()
            .filter(|event| matches!(event, Observed::ItemDropped { .. }))
            .collect()
    }

    /// Paper's cancelled `PlayerDropItemEvent`: the item goes back into the hand, and the next
    /// broadcast resyncs the slot the client predicted empty.
    #[test]
    fn cancelled_drop_goes_back_into_the_hand() {
        let (mut state, recorder, hooks) = hooked();
        give(&mut state, 0, stone(5));
        state.tick(Instant::now());
        hooks.answer(HookId::DropItem, Answer::Cancel);
        recorder.0.lock().unwrap().clear();
        q(&mut state);
        assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(5)));
        assert_eq!(state.item_count(), 0);
        let calls = hooks.calls_of(HookId::DropItem);
        let [Call::DropItem(_, event)] = calls.as_slice() else {
            panic!("one drop_item call: {calls:?}");
        };
        assert_eq!(
            event.item,
            ItemRef {
                item: "minecraft:stone",
                count: 1
            }
        );
        state.tick(Instant::now());
        assert!(ids(&recorder).contains(&cb::CONTAINER_SET_SLOT));
        assert!(dropped(&hooks).is_empty());

        hooks.allow(HookId::DropItem);
        q(&mut state);
        assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(4)));
        assert_eq!(state.item_count(), 1);
        assert_eq!(dropped(&hooks).len(), 1);
    }

    /// A cancelled pickup leaves the item where it is; allowed again, it is picked up.
    #[test]
    fn cancelled_pickup_leaves_the_item() {
        let (mut state, _recorder, hooks) = hooked();
        hooks.answer(HookId::PickupItem, Answer::Cancel);
        let id = item_at_player(&mut state, stone(3), None);
        state.tick(Instant::now());
        assert_eq!(state.item_mut(id).unwrap().1.stack(), &stone(3));
        assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(0)));
        let calls = hooks.calls_of(HookId::PickupItem);
        let Some(Call::PickupItem(_, event)) = calls.first() else {
            panic!("a pickup_item call: {calls:?}");
        };
        assert_eq!((event.item_entity, event.item.count), (id, 3));

        hooks.allow(HookId::PickupItem);
        state.tick(Instant::now());
        state.tick(Instant::now());
        assert_eq!(state.item_count(), 0);
        assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(3)));
        assert!(
            hooks
                .observed()
                .iter()
                .any(|event| matches!(event, Observed::ItemPickedUp { item_entity, .. } if *item_entity == id))
        );
    }

    /// A changed `PlayerDeathEvent`: the new message, the inventory kept, no experience.
    #[test]
    fn death_message_and_drops_can_change() {
        let (mut state, recorder, hooks) = hooked();
        give(&mut state, 0, stone(5));
        let custom = TextComponent::text("Alex fell asleep");
        hooks.answer(
            HookId::Death,
            Answer::Death(DeathChange {
                message: Some(custom.clone()),
                keep_inventory: true,
                experience: 0,
            }),
        );
        recorder.0.lock().unwrap().clear();
        state.player_died_from(1, &DamageSource::of("minecraft:generic"), true);
        assert_eq!(state.players[&1].inventory().items.stack(0), Some(stone(5)));
        assert_eq!(state.item_count(), 0);
        let sent = packets(&recorder);
        let kill = sent
            .iter()
            .find(|(id, _)| *id == cb::PLAYER_COMBAT_KILL)
            .expect("player_combat_kill");
        assert_eq!(decode::<PlayerCombatKill>(&kill.1).message, custom);
        let chat = sent
            .iter()
            .find(|(id, _)| *id == cb::SYSTEM_CHAT)
            .expect("the death message");
        assert_eq!(decode::<SystemChat>(&chat.1).content, custom);
        let calls = hooks.calls_of(HookId::Death);
        let [Call::Death(_, event)] = calls.as_slice() else {
            panic!("one death call: {calls:?}");
        };
        assert_eq!(event.cause, "minecraft:generic");
        assert!(!event.keep_inventory);
        assert!(
            hooks
                .observed()
                .iter()
                .any(|event| matches!(event, Observed::Died(_)))
        );

        // Without a change the inventory drops (the unchanged path).
        let (mut state, _recorder, _hooks) = hooked();
        give(&mut state, 0, stone(5));
        state.player_died_from(1, &DamageSource::of("minecraft:generic"), true);
        assert_eq!(state.item_count(), 1);
    }

    /// `Inventory.dropAll` drops the whole equipment, body (41) and saddle (42)
    /// included, not only the 36 slots, armor and off hand.
    #[test]
    fn death_drops_the_body_and_saddle_slots() {
        let (mut state, _recorder, _hooks) = hooked();
        give(&mut state, 0, stone(5));
        give(&mut state, 41, stone(2));
        give(&mut state, 42, stone(3));
        state.player_died_from(1, &DamageSource::of("minecraft:generic"), true);
        assert_eq!(state.item_count(), 3, "every occupied slot drops");
        for index in [0, 41, 42] {
            assert!(
                state.players[&1]
                    .inventory()
                    .items
                    .stack(index)
                    .is_some_and(|stack| stack.is_empty()),
                "slot {index} was dropped, not wiped silently"
            );
        }
    }

    /// `ServerPlayer.die` posts `entity_die` at the player (below the death-event
    /// check, as Paper moves it): a sculk sensor beside the body activates from it.
    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the player's test coordinates"
    )]
    fn player_death_posts_entity_die_to_a_nearby_sensor() {
        use plank_game::world::BlockWorld;
        use plank_game::world::flags::UpdateFlags;

        let (mut state, _recorder, _hooks) = hooked();
        let feet = state.players[&1].pos();
        let sensor_pos = BlockPos::new(
            feet.x.floor() as i32 + 1,
            feet.y.floor() as i32,
            feet.z.floor() as i32,
        );
        {
            let mut world = state.level_blocks();
            let sensor = plank_data::blocks::default_state("minecraft:sculk_sensor").unwrap();
            world.set_block_default(sensor_pos, sensor, UpdateFlags::ALL);
        }
        // Let the sensor's ticker register its listener, then die beside it.
        for _ in 0..3 {
            state.tick(Instant::now());
        }
        state.player_died_from(1, &DamageSource::of("minecraft:generic"), true);
        for _ in 0..4 {
            state.tick(Instant::now());
        }
        let written = {
            let world = state.level_blocks();
            world.state(sensor_pos)
        };
        assert_eq!(
            plank_data::blocks::property_of(written, "sculk_sensor_phase"),
            Some("active"),
            "the sensor activated from the death post"
        );
        assert_ne!(
            plank_data::blocks::property_of(written, "power"),
            Some("0"),
            "the sensor carries the death vibration's power"
        );
    }
}

/// M11d MH: a command block minecart's queued command runs in the entity drain with
/// gamemaster permissions, and the `command_blocks_work` rule gates it.
#[test]
fn a_command_minecart_runs_its_queued_command() {
    use plank_game::entity::events::EntityEvent;
    use plank_game::world::BlockWorld;

    use crate::game::world_state::game_rules::RuleValue;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let cart = state
        .summon_entity(
            "minecraft:command_block_minecart",
            plank_types::Vec3::new(0.5, -60.0, 0.5),
            None,
        )
        .unwrap();
    let run = |state: &mut ServerState, command: &str| {
        state
            .block_changes
            .context
            .events
            .entities
            .push(EntityEvent::CommandBlock {
                id: cart,
                command: command.to_owned(),
                pos: plank_types::Vec3::new(0.5, -60.0, 0.5),
                rot: (0.0, 0.0),
            });
        state.drain_entity_events();
    };
    let target = BlockPos::new(2, -60, 2);
    run(
        &mut state,
        &format!("setblock {} {} {} stone", target.x, target.y, target.z),
    );
    assert_eq!(
        state.level_blocks().state(target),
        plank_data::blocks::default_state("minecraft:stone").unwrap()
    );
    // The rule off: nothing runs.
    state
        .set_game_rule("command_blocks_work", RuleValue::Bool(false))
        .unwrap();
    let other = BlockPos::new(3, -60, 3);
    run(
        &mut state,
        &format!("setblock {} {} {} stone", other.x, other.y, other.z),
    );
    assert_eq!(state.level_blocks().state(other), 0);
}

/// A moving cart's command runs with the rotation it had at activation, not the one the
/// rest of its tick leaves it with: activation queues the run mid-tick, before the
/// minecart tick updates yaw, and vanilla reads the rotation inline there. The queued
/// run is drained after the yaw below changes to south; the caret command must still
/// place its block forwards of the activation heading (west).
#[test]
fn a_cart_command_keeps_its_activation_rotation() {
    use plank_game::entity::vehicle::command_minecart;
    use plank_game::world::BlockWorld as _;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let cart = state
        .summon_entity(
            "minecraft:command_block_minecart",
            plank_types::Vec3::new(0.5, -60.0, 0.5),
            None,
        )
        .unwrap();
    {
        let mut world = state.level_blocks();
        command_minecart::set_command(&mut world, cart, "setblock ^ ^ ^1 minecraft:stone");
        let entity = world.context().entities.get_mut(cart).unwrap();
        entity.base.yaw = 90.0; // facing west
        entity.base.pitch = 0.0;
        entity.base.tick_count = command_minecart::ACTIVATION_DELAY;
        command_minecart::activate(&mut world, cart, true);
    }
    // The rest of the cart's tick turns it south before the queued run drains.
    state
        .block_changes
        .context
        .entities
        .get_mut(cart)
        .unwrap()
        .base
        .yaw = 0.0;
    state.drain_entity_events();
    assert_eq!(
        state_at(&mut state, BlockPos::new(-1, -60, 0)),
        stone_state(),
        "forwards of the activation heading (west)"
    );
    assert_eq!(
        state_at(&mut state, BlockPos::new(0, -60, 1)),
        0,
        "not forwards of the post-tick heading (south)"
    );
}

/// `handleSetCommandMinecart`: a creative operator edits the cart through the packet
/// (command and track switch land, the count clears, the enabled edit syncs), a
/// non-operator gets `advMode.notAllowed`, and with the rule off the enabled sync and
/// the success text become the disabled text.
#[test]
fn a_command_minecart_editor_packet_edits_the_cart() {
    use crate::game::world_state::game_rules::RuleValue;
    use plank_game::entity::vehicle::command_minecart;
    use plank_ports::NameAndId;
    use plank_protocol::packets::play::{SetCommandMinecart, SystemChat};
    use plank_protocol::types::BoundedString;
    use plank_types::text::Content;

    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    let cart = state
        .summon_entity(
            "minecraft:command_block_minecart",
            plank_types::Vec3::new(0.5, -60.0, 0.5),
            None,
        )
        .unwrap();
    let edit = |state: &mut ServerState, command: &str, track: bool| {
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::SetCommandMinecart(SetCommandMinecart {
                    entity: VarInt(cart),
                    command: BoundedString(command.to_owned()),
                    track_output: track,
                }),
            },
            Instant::now(),
        );
    };
    let chats = |recorder: &Recorder| -> Vec<String> {
        recorder
            .0
            .lock()
            .unwrap()
            .iter()
            .filter_map(|message| match message {
                Outbound::Packet(bytes) => {
                    let mut body: &[u8] = bytes;
                    let id = VarInt::decode(&mut body).ok()?.0;
                    (id == cb::SYSTEM_CHAT).then(|| {
                        let chat = plank_protocol::decode_exact::<SystemChat>(body).ok()?;
                        match &chat.content.content {
                            Content::Translatable { key, .. } => Some(key.clone()),
                            _ => None,
                        }
                    })?
                }
                _ => None,
            })
            .collect()
    };
    let clear = |recorder: &Recorder| recorder.0.lock().unwrap().clear();

    // No operator level: refused, nothing changes.
    state
        .players
        .get_mut(&1)
        .unwrap()
        .change_game_mode(plank_types::GameMode::Creative);
    clear(&recorder);
    edit(&mut state, "say new", true);
    assert_eq!(chats(&recorder), ["advMode.notAllowed"]);
    {
        let world = state.level_blocks();
        assert_eq!(command_minecart::command(&world, cart), "");
    }

    // A creative operator edits the cart.
    assert!(state.admin.op(NameAndId::of(&GameProfile::offline("Alex"))));
    clear(&recorder);
    edit(&mut state, "say new", false);
    assert_eq!(chats(&recorder), ["advMode.setCommand.success"]);
    {
        let world = state.level_blocks();
        assert_eq!(command_minecart::command(&world, cart), "say new");
        assert_eq!(command_minecart::success_count(&world, cart), 0);
        assert!(!command_minecart::track_output(&world, cart));
    }

    // With command blocks off the edit lands with the disabled text and no sync.
    state
        .set_game_rule("command_blocks_work", RuleValue::Bool(false))
        .unwrap();
    if let Some(entity) = state.block_changes.context.entities.get_mut(cart) {
        entity.base.needs_sync = false;
    }
    clear(&recorder);
    edit(&mut state, "say off", true);
    assert_eq!(chats(&recorder), ["advMode.setCommand.disabled"]);
    let world = state.level_blocks();
    assert_eq!(command_minecart::command(&world, cart), "say off");
    assert!(
        !state
            .block_changes
            .context
            .entities
            .get(cart)
            .unwrap()
            .base
            .needs_sync,
        "the disabled edit syncs nothing"
    );
}

// =============================================================================================
// Command blocks: the scheduled tick drains a run through the dispatcher, chains included.
// =============================================================================================

use plank_data::blocks::{block as cb_block, default_state as cb_default_state};
use plank_game::blocks::command_block;
use plank_game::world::BlockWorld as _;
use plank_game::world::flags::UpdateFlags;

fn cb_state(name: &str, facing: &str, conditional: bool) -> u16 {
    cb_block(&format!("minecraft:{name}"))
        .unwrap()
        .state_with(&[
            ("facing", facing),
            ("conditional", if conditional { "true" } else { "false" }),
        ])
        .unwrap()
}

/// Places a command block at `pos` with `command` in it; `auto` overrides the fresh
/// `auto` when set (a chain in a line is normally always active, or it would not run).
fn put_command_block(
    state: &mut ServerState,
    pos: BlockPos,
    name: &str,
    conditional: bool,
    command: &str,
    auto: Option<bool>,
) {
    let mut world = state.level_blocks();
    assert!(world.set_block_default(pos, cb_state(name, "east", conditional), UpdateFlags::ALL));
    let entity = world.block_entity_mut(pos).unwrap();
    entity
        .nbt
        .insert("Command", Tag::String(command.to_owned()));
    if let Some(auto) = auto {
        entity.nbt.insert("auto", Tag::Byte(i8::from(auto)));
    }
}

/// The fields of the command block at `pos`.
fn cb_fields(state: &mut ServerState, pos: BlockPos) -> command_block::Fields {
    let world = state.level_blocks();
    command_block::fields(&world, pos).unwrap()
}

/// The state id at `pos` (0 = air).
fn state_at(state: &mut ServerState, pos: BlockPos) -> u16 {
    state.level_blocks().state(pos)
}

fn stone_state() -> u16 {
    cb_default_state("minecraft:stone").unwrap()
}

/// Powers the block at `pos` from above with a redstone block.
fn power(state: &mut ServerState, pos: BlockPos) {
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    assert!(state.level_blocks().set_block_default(
        above,
        cb_default_state("minecraft:redstone_block").unwrap(),
        UpdateFlags::ALL
    ));
}

/// An impulse and its chain of five run in the tick after the power rises: the conditional
/// chain behind a success runs, the one behind a failure does not (its count zeroed), and
/// the unconditional block after it runs anyway.
#[test]
fn a_chain_runs_in_one_tick_with_its_conditionals() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = |x: i32| BlockPos::new(x, -60, 10);
    let marker = |x: i32| BlockPos::new(x, -60, 20);
    let sets = |x: i32| format!("setblock {x} -60 20 minecraft:stone");
    put_command_block(&mut state, at(0), "command_block", false, &sets(0), None);
    put_command_block(
        &mut state,
        at(1),
        "chain_command_block",
        false,
        &sets(1),
        Some(true),
    );
    put_command_block(
        &mut state,
        at(2),
        "chain_command_block",
        true,
        &sets(2),
        Some(true),
    );
    put_command_block(
        &mut state,
        at(3),
        "chain_command_block",
        false,
        &format!("execute if block 9 -60 20 minecraft:stone run {}", sets(3)),
        Some(true),
    );
    put_command_block(
        &mut state,
        at(4),
        "chain_command_block",
        true,
        &sets(4),
        Some(true),
    );
    put_command_block(
        &mut state,
        at(5),
        "chain_command_block",
        false,
        &sets(5),
        Some(true),
    );
    // The conditional block behind the failure starts with a count to lose.
    state
        .level_blocks()
        .block_entity_mut(at(4))
        .unwrap()
        .nbt
        .insert("SuccessCount", Tag::Int(9));

    assert_eq!(state_at(&mut state, marker(0)), 0, "nothing ran yet");
    power(&mut state, at(0));
    state.tick(Instant::now());

    for x in [0, 1, 2, 5] {
        assert_eq!(
            state_at(&mut state, marker(x)),
            stone_state(),
            "marker {x} set"
        );
    }
    for x in [3, 4] {
        assert_eq!(state_at(&mut state, marker(x)), 0, "marker {x} not set");
    }
    let mut counts = Vec::new();
    for x in 0..=5 {
        counts.push(cb_fields(&mut state, at(x)).success_count);
    }
    assert_eq!(counts, [1, 1, 1, 0, 0, 1]);
    assert!(
        cb_fields(&mut state, at(2)).condition_met,
        "conditional saw the success"
    );
    assert!(
        !cb_fields(&mut state, at(4)).condition_met,
        "conditional saw the failure"
    );
}

/// Two repeating blocks due in the same tick run in scheduled order, inline: A executes
/// before B's tick judges its conditional, so B sees A's new success count this tick and
/// runs on the next (a repeating block runs on its previous mark). Deferred to after the
/// scheduled ticks, B would mark against A's old count and lag a further tick.
#[test]
fn same_tick_repeating_blocks_run_in_scheduled_order() {
    use plank_game::world::BlockWorld as _;
    use plank_game::world::block_id;
    use plank_game::world::ticks::{TickKind, TickPriority, schedule_tick};

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let a = BlockPos::new(0, -60, 10);
    let b = BlockPos::new(1, -60, 10);
    let marker_a = BlockPos::new(0, -60, 20);
    let marker_b = BlockPos::new(1, -60, 20);
    put_command_block(
        &mut state,
        a,
        "repeating_command_block",
        false,
        "setblock 0 -60 20 minecraft:stone",
        Some(true),
    );
    put_command_block(
        &mut state,
        b,
        "repeating_command_block",
        true,
        "setblock 1 -60 20 minecraft:stone",
        Some(true),
    );
    {
        let mut world = state.level_blocks();
        for pos in [a, b] {
            let block = block_id(world.state(pos));
            assert!(schedule_tick(
                &mut world,
                TickKind::Block,
                pos,
                block,
                1,
                TickPriority::Normal,
            ));
        }
    }
    // Tick 1 marks both; tick 2 runs A (B marks against A's fresh count); tick 3 runs B.
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert_eq!(state_at(&mut state, marker_a), stone_state(), "A ran");
    assert_eq!(
        state_at(&mut state, marker_b),
        stone_state(),
        "B ran on the tick after A's success, not one later"
    );
}

/// A command saved with a leading slash runs (`performPrefixedCommand` strips one slash):
/// in an impulse block powered from above, and in a command minecart's queued run.
#[test]
fn a_saved_leading_slash_runs_in_block_and_cart() {
    use plank_game::entity::events::EntityEvent;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let at = BlockPos::new(0, -60, 10);
    let marker = BlockPos::new(0, -60, 20);
    put_command_block(
        &mut state,
        at,
        "command_block",
        false,
        "setblock 0 -60 20 minecraft:stone",
        None,
    );
    // Save the slash as an imported world would carry it.
    state
        .level_blocks()
        .block_entity_mut(at)
        .unwrap()
        .nbt
        .insert(
            "Command",
            Tag::String("/setblock 0 -60 20 minecraft:stone".into()),
        );
    power(&mut state, at);
    state.tick(Instant::now());
    assert_eq!(state_at(&mut state, marker), stone_state(), "the block ran");

    let cart = state
        .summon_entity(
            "minecraft:command_block_minecart",
            plank_types::Vec3::new(0.5, -60.0, 0.5),
            None,
        )
        .unwrap();
    let cart_marker = BlockPos::new(4, -60, 4);
    state
        .block_changes
        .context
        .events
        .entities
        .push(EntityEvent::CommandBlock {
            id: cart,
            command: "/setblock 4 -60 4 minecraft:stone".to_owned(),
            pos: plank_types::Vec3::new(0.5, -60.0, 0.5),
            rot: (0.0, 0.0),
        });
    state.drain_entity_events();
    assert_eq!(
        state_at(&mut state, cart_marker),
        stone_state(),
        "the cart ran"
    );
}

/// `max_command_sequence_length` bounds the chain: with the rule at 2 only the first two
/// chain blocks run, and the rest keep their counts untouched.
#[test]
fn the_chain_stops_at_the_rule_limit() {
    use crate::game::world_state::game_rules::RuleValue;

    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state
        .set_game_rule("max_command_sequence_length", RuleValue::Int(2))
        .unwrap();
    let at = |x: i32| BlockPos::new(x, -60, 10);
    let marker = |x: i32| BlockPos::new(x, -60, 20);
    let sets = |x: i32| format!("setblock {x} -60 20 minecraft:stone");
    put_command_block(&mut state, at(0), "command_block", false, &sets(0), None);
    for x in 1..=3 {
        put_command_block(
            &mut state,
            at(x),
            "chain_command_block",
            false,
            &sets(x),
            Some(true),
        );
    }
    state
        .level_blocks()
        .block_entity_mut(at(3))
        .unwrap()
        .nbt
        .insert("SuccessCount", Tag::Int(9));

    power(&mut state, at(0));
    state.tick(Instant::now());

    for x in [0, 1, 2] {
        assert_eq!(
            state_at(&mut state, marker(x)),
            stone_state(),
            "marker {x} set"
        );
    }
    assert_eq!(
        state_at(&mut state, marker(3)),
        0,
        "past the limit: not run"
    );
    assert_eq!(
        cb_fields(&mut state, at(3)).success_count,
        9,
        "past the limit: untouched"
    );
}

/// A repeating block that needs redstone runs every tick while powered and once more after
/// the fall, counting on a scoreboard.
#[test]
fn a_repeating_clock_counts_while_powered() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.console_command("scoreboard objectives add clk dummy");
    let clock = BlockPos::new(0, -60, 5);
    put_command_block(
        &mut state,
        clock,
        "repeating_command_block",
        false,
        "scoreboard players add #c clk 1",
        None,
    );
    state
        .level_blocks()
        .block_entity_mut(clock)
        .unwrap()
        .nbt
        .insert("auto", Tag::Byte(0));
    let score = |state: &ServerState| {
        state
            .scoreboard
            .board
            .score("clk", "#c")
            .map_or(0, |score| score.value)
    };
    assert_eq!(score(&state), 0);
    power(&mut state, clock);
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert_eq!(score(&state), 3, "one run per tick while powered");
    assert_eq!(cb_fields(&mut state, clock).success_count, 1);
    // The power falls: one last run on the already-scheduled tick, then it stops.
    let above = BlockPos::new(clock.x, clock.y + 1, clock.z);
    assert!(
        state
            .level_blocks()
            .set_block_default(above, 0, UpdateFlags::ALL)
    );
    for _ in 0..3 {
        state.tick(Instant::now());
    }
    assert_eq!(score(&state), 4, "one last run, then stopped");
}

/// Removes the redstone block `power` put above `pos`.
fn unpower(state: &mut ServerState, pos: BlockPos) {
    let above = BlockPos::new(pos.x, pos.y + 1, pos.z);
    assert!(
        state
            .level_blocks()
            .set_block_default(above, 0, UpdateFlags::ALL)
    );
}

/// The rendered `LastOutput` of the block at `pos`.
fn rendered_output(state: &mut ServerState, pos: BlockPos) -> String {
    let fields = cb_fields(state, pos);
    crate::game::commands::render_english(&fields.last_output_component())
}

/// The admin-broadcast (`chat.type.admin`) system chats in `recorder`'s packets.
fn admin_chats(recorder: &Recorder) -> usize {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter(|packet| match packet {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                VarInt::decode(&mut body).is_ok_and(|id| {
                    id.0 == cb::SYSTEM_CHAT
                        && body
                            .windows(b"chat.type.admin".len())
                            .any(|w| w == b"chat.type.admin")
                })
            }
            _ => false,
        })
        .count()
}

/// The captured output is stamped `[HH:mm:ss] ` and held only while tracked.
#[test]
fn output_is_captured_with_its_stamp_and_tracked_switch() {
    plank_mojang::testing::install_lang().expect("official server jar");
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let impulse = BlockPos::new(0, -60, 10);
    let marker = BlockPos::new(1, -60, 20);
    put_command_block(
        &mut state,
        impulse,
        "command_block",
        false,
        "setblock 1 -60 20 minecraft:stone",
        None,
    );
    power(&mut state, impulse);
    state.tick(Instant::now());
    let got = rendered_output(&mut state, impulse);
    assert!(
        got.starts_with('[') && got.as_bytes().get(3) == Some(&b':'),
        "stamped output: {got:?}"
    );
    assert!(
        got.contains("Changed the block at"),
        "the run's message: {got:?}"
    );
    assert_eq!(cb_fields(&mut state, impulse).success_count, 1);

    // Untracked: the next run captures nothing (and the old output is cleared).
    state
        .level_blocks()
        .block_entity_mut(impulse)
        .unwrap()
        .nbt
        .insert("TrackOutput", Tag::Byte(0));
    unpower(&mut state, impulse);
    assert!(
        state
            .level_blocks()
            .set_block_default(marker, 0, UpdateFlags::ALL)
    );
    power(&mut state, impulse);
    state.tick(Instant::now());
    assert_eq!(state_at(&mut state, marker), stone_state(), "it still ran");
    assert_eq!(cb_fields(&mut state, impulse).success_count, 1);
    assert_eq!(cb_fields(&mut state, impulse).last_output, None);
}

/// A failure is captured (red, stamped) even with `send_command_feedback` off, while a
/// success then is not.
#[test]
fn failure_is_captured_even_without_command_feedback() {
    use crate::game::world_state::game_rules::RuleValue;

    plank_mojang::testing::install_lang().expect("official server jar");
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let bad = BlockPos::new(0, -60, 30);
    put_command_block(
        &mut state,
        bad,
        "command_block",
        false,
        "nosuchcmdxyz",
        None,
    );
    power(&mut state, bad);
    state.tick(Instant::now());
    let got = rendered_output(&mut state, bad);
    assert!(
        got.contains("Unknown or incomplete command"),
        "the failure: {got:?}"
    );
    assert_eq!(cb_fields(&mut state, bad).success_count, 0);

    state
        .set_game_rule("send_command_feedback", RuleValue::Bool(false))
        .unwrap();
    let good = BlockPos::new(1, -60, 30);
    let marker = BlockPos::new(2, -60, 40);
    put_command_block(
        &mut state,
        good,
        "command_block",
        false,
        "setblock 2 -60 40 minecraft:stone",
        None,
    );
    power(&mut state, good);
    state.tick(Instant::now());
    assert_eq!(state_at(&mut state, marker), stone_state(), "it ran");
    assert_eq!(
        cb_fields(&mut state, good).last_output,
        None,
        "success not captured while feedback is off"
    );
    let bad2 = BlockPos::new(2, -60, 30);
    put_command_block(
        &mut state,
        bad2,
        "command_block",
        false,
        "nosuchcmdxyz",
        None,
    );
    power(&mut state, bad2);
    state.tick(Instant::now());
    assert!(
        rendered_output(&mut state, bad2).contains("Unknown or incomplete command"),
        "failure still captured"
    );
}

/// `Searge` answers with its literal output and no last-execution update; with
/// `command_blocks_work` off a run does nothing but zero the count and still record the
/// run, keeping the previous output.
#[test]
fn searge_and_the_disabled_rule() {
    use crate::game::world_state::game_rules::RuleValue;

    plank_mojang::testing::install_lang().expect("official server jar");
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let impulse = BlockPos::new(0, -60, 10);
    put_command_block(&mut state, impulse, "command_block", false, "Searge", None);
    power(&mut state, impulse);
    state.tick(Instant::now());
    let got = cb_fields(&mut state, impulse);
    assert_eq!(got.success_count, 1);
    assert_eq!(
        crate::game::commands::render_english(&got.last_output_component()),
        "#itzlipofutzli"
    );
    assert_eq!(got.last_execution, command_block::NO_LAST_EXECUTION);

    state
        .set_game_rule("command_blocks_work", RuleValue::Bool(false))
        .unwrap();
    let marker = BlockPos::new(1, -60, 20);
    let other = BlockPos::new(0, -60, 30);
    put_command_block(
        &mut state,
        other,
        "command_block",
        false,
        "setblock 1 -60 20 minecraft:stone",
        None,
    );
    let mut blocks = state.level_blocks();
    let entity = blocks.block_entity_mut(other).unwrap();
    entity.nbt.insert("SuccessCount", Tag::Int(5));
    entity.nbt.insert("LastOutput", Tag::String("old".into()));
    power(&mut state, other);
    state.tick(Instant::now());
    assert_eq!(state_at(&mut state, marker), 0, "nothing ran");
    let got = cb_fields(&mut state, other);
    assert_eq!(got.success_count, 0, "the count is zeroed");
    assert_eq!(
        crate::game::commands::render_english(&got.last_output_component()),
        "old",
        "the previous output stands"
    );
    assert!(got.last_execution > 0, "the run is still recorded");
}

/// A comparator reading an impulse block turns three forks of one command into an
/// output signal of 3.
#[test]
fn a_comparator_reads_the_success_count() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    state.console_command("scoreboard objectives add cbtest dummy");
    for x in [2.5, 3.5, 4.5] {
        state.console_command(&format!(
            "summon minecraft:armor_stand {x} -60 12.5 {{NoGravity:1b,PersistenceRequired:1b}}"
        ));
    }
    // A diode's `facing` points at its input: the comparator at 0 facing east reads the
    // impulse block at 1.
    let impulse = BlockPos::new(1, -60, 10);
    let comparator_pos = BlockPos::new(0, -60, 10);
    put_command_block(
        &mut state,
        impulse,
        "command_block",
        false,
        "execute as @e[type=minecraft:armor_stand] run scoreboard players set #x cbtest 1",
        None,
    );
    let comparator = cb_block("minecraft:comparator")
        .unwrap()
        .state_with(&[("facing", "east"), ("mode", "compare")])
        .unwrap();
    // A diode needs a block below it that can carry it.
    let below = BlockPos::new(comparator_pos.x, comparator_pos.y - 1, comparator_pos.z);
    assert!(
        state
            .level_blocks()
            .set_block_default(below, stone_state(), UpdateFlags::ALL)
    );
    assert!(
        state
            .level_blocks()
            .set_block_default(comparator_pos, comparator, UpdateFlags::ALL)
    );
    power(&mut state, impulse);
    for _ in 0..6 {
        state.tick(Instant::now());
    }
    assert_eq!(cb_fields(&mut state, impulse).success_count, 3);
    let mut world = state.level_blocks();
    let behaviour = world.behaviour();
    let impulse_state = world.state(impulse);
    assert_eq!(
        behaviour.analog_output(&mut world, impulse_state, impulse),
        3,
        "the analog read"
    );
    let comparator_state = world.state(comparator_pos);
    assert_eq!(
        plank_game::redstone::comparator::input_signal(
            &mut world,
            comparator_state,
            comparator_pos
        ),
        3,
        "the comparator's input"
    );
    let output =
        plank_game::redstone::comparator::output_signal(&world, comparator_state, comparator_pos);
    assert_eq!(output, 3, "the comparator holds the count");
}

/// A tracked-off block informs nobody: the official server gives its command a null
/// feedback source. A tracked block is captured, but `command_block_output` off keeps
/// the broadcast from the ops.
#[test]
fn admin_broadcast_follows_command_block_output() {
    use plank_ports::NameAndId;

    use crate::game::world_state::game_rules::RuleValue;

    let (mut state, _storage, _channel, recorder) = ready(|_| {});
    assert!(state.admin.op(NameAndId::of(&GameProfile::offline("Alex"))));
    let impulse = BlockPos::new(0, -60, 10);
    let marker = BlockPos::new(1, -60, 20);
    put_command_block(
        &mut state,
        impulse,
        "command_block",
        false,
        "setblock 1 -60 20 minecraft:stone",
        None,
    );
    state
        .level_blocks()
        .block_entity_mut(impulse)
        .unwrap()
        .nbt
        .insert("TrackOutput", Tag::Byte(0));
    recorder.0.lock().unwrap().clear();
    power(&mut state, impulse);
    state.tick(Instant::now());
    assert_eq!(state_at(&mut state, marker), stone_state());
    assert_eq!(
        admin_chats(&recorder),
        0,
        "the ops did not hear the untracked run"
    );
    assert_eq!(cb_fields(&mut state, impulse).last_output, None);

    recorder.0.lock().unwrap().clear();
    state
        .level_blocks()
        .block_entity_mut(impulse)
        .unwrap()
        .nbt
        .insert("TrackOutput", Tag::Byte(1));
    state
        .set_game_rule("command_block_output", RuleValue::Bool(false))
        .unwrap();
    unpower(&mut state, impulse);
    assert!(
        state
            .level_blocks()
            .set_block_default(marker, 0, UpdateFlags::ALL)
    );
    power(&mut state, impulse);
    state.tick(Instant::now());
    assert_eq!(state_at(&mut state, marker), stone_state(), "it ran again");
    assert_eq!(admin_chats(&recorder), 0, "nobody heard it");
    assert!(
        cb_fields(&mut state, impulse).last_output.is_some(),
        "tracked output is captured"
    );
}

/// The source permission level follows `[command-blocks] permissions-level`: lowered to
/// moderator (1), a level-2 stored command (`setblock`) no longer runs from a block,
/// while the default gamemaster (2) runs it.
#[test]
fn a_command_block_source_level_follows_the_setting() {
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    Arc::make_mut(&mut state.settings).command_block_permissions_level = 1;
    let impulse = BlockPos::new(0, -60, 10);
    let marker = BlockPos::new(1, -60, 20);
    put_command_block(
        &mut state,
        impulse,
        "command_block",
        false,
        "setblock 1 -60 20 minecraft:stone",
        None,
    );
    power(&mut state, impulse);
    state.tick(Instant::now());
    assert_eq!(
        state_at(&mut state, marker),
        0,
        "a level-2 command does not run at source level 1"
    );
    assert_eq!(
        cb_fields(&mut state, impulse).success_count,
        0,
        "no success counted"
    );
}

/// The block runs at gamemaster level (2, Paper's default command-block permission
/// level): an admin-level command is not usable from the block, a gamemaster one is.
#[test]
fn a_command_block_runs_at_gamemaster_level() {
    plank_mojang::testing::install_lang().expect("official server jar");
    let (mut state, _storage, _channel, _recorder) = ready(|_| {});
    let admins = BlockPos::new(0, -60, 10);
    put_command_block(
        &mut state,
        admins,
        "command_block",
        false,
        "whitelist add NobodyHere",
        None,
    );
    power(&mut state, admins);
    state.tick(Instant::now());
    let got = cb_fields(&mut state, admins);
    assert_eq!(got.success_count, 0, "level 3 is beyond the block");
    assert!(
        rendered_output(&mut state, admins).contains("Unknown or incomplete command"),
        "not usable: {}",
        rendered_output(&mut state, admins)
    );

    let games = BlockPos::new(0, -60, 30);
    put_command_block(
        &mut state,
        games,
        "command_block",
        false,
        "gamerule command_blocks_work",
        None,
    );
    power(&mut state, games);
    state.tick(Instant::now());
    assert_eq!(
        cb_fields(&mut state, games).success_count,
        1,
        "level 2 runs"
    );
}

/// Live changes to a vehicle's common keys reach its saved compound: the tags of a command,
/// on a vehicle loaded from disk and on a new one, and the name a minecart item gives.
#[test]
fn a_vehicle_saves_its_live_tags_and_name() {
    use plank_items::ComponentType;
    use plank_items::components::ComponentValue;
    use plank_items::components::text::Text;

    let home = ChunkPos::new(0, 0);
    let stored = Compound::new()
        .with("id", "minecraft:oak_boat")
        .with("Pos", doubles([2.5, -60.0, 2.5]))
        .with("NoGravity", true)
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
        .with("CustomName", Tag::String("Kept".to_owned()))
        .with("Tags", Tag::List(vec![Tag::String("old".to_owned())]));
    let (mut state, storage, _channel, _recorder) = ready(|storage| {
        storage.script_entities(
            key(home),
            EntityLoadResult::Loaded(Box::new(StoredEntities {
                entities: vec![stored.clone()],
                raw: Arc::new(Compound::new()),
            })),
        );
    });
    state
        .summon_entity(
            "minecraft:oak_chest_boat",
            plank_types::Vec3::new(0.5, -60.0, 0.5),
            None,
        )
        .unwrap();
    let mut stack = ItemStack::of(ItemId::from_name("minecraft:hopper_minecart").unwrap(), 1);
    stack.set(
        ComponentType::CUSTOM_NAME,
        ComponentValue::Text(Arc::new(Text::literal("Sorter"))),
    );
    plank_game::entity::vehicle::minecart::spawn_from_stack(
        &mut state.level_blocks(),
        plank_game::entity::vehicle::record::MinecartKind::Hopper,
        plank_types::Vec3::new(4.5, -60.0, 4.5),
        plank_types::Vec3::ZERO,
        &stack,
    )
    .unwrap();
    for line in [
        "tag @e[type=minecraft:oak_boat] remove old",
        "tag @e[type=minecraft:oak_boat] add shop",
        "tag @e[type=minecraft:oak_chest_boat] add shop",
    ] {
        state.handle(
            Inbound::Console {
                line: line.to_owned(),
            },
            Instant::now(),
        );
    }
    state.refresh_store_records();
    save_and_write(&mut state, &storage);
    let saved = storage.entities(key(home)).unwrap().entities;
    let by_id = |id: &str| {
        saved
            .iter()
            .find(|e| e.string("id") == Some(id))
            .unwrap_or_else(|| panic!("{id} in {saved:?}"))
    };
    let shop = Tag::List(vec![Tag::String("shop".to_owned())]);
    assert_eq!(by_id("minecraft:oak_boat").get("Tags"), Some(&shop));
    assert_eq!(
        by_id("minecraft:oak_boat").get("CustomName"),
        Some(&Tag::String("Kept".to_owned()))
    );
    assert_eq!(by_id("minecraft:oak_chest_boat").get("Tags"), Some(&shop));
    assert_eq!(
        by_id("minecraft:hopper_minecart").get("CustomName"),
        Some(&Tag::String("Sorter".to_owned()))
    );
}

/// Where the moved pig goes: chunk [6, -2], outside the player's view.
const AWAY: &str = "100.5 70 -30.5";
const STILL: &str = "{NoGravity:1b,NoAI:1b}";

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

fn settle(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    for _ in 0..4 {
        state.tick(Instant::now());
        pump(state, storage, channel);
    }
}

/// The ids of what the chunk's stored entity slot holds.
fn on_disk(storage: &MemoryStorage, key: ChunkKey) -> Vec<String> {
    storage.entities(key).map_or_else(Vec::new, |save| {
        save.entities
            .iter()
            .filter_map(|e| e.string("id").map(str::to_owned))
            .collect()
    })
}

fn home() -> ChunkKey {
    key(ChunkPos::new(0, 0))
}

fn away() -> ChunkKey {
    key(ChunkPos::new(6, -2))
}

/// A server whose chunk [0, 0] holds a saved, unmoving pig, and whose chunk [6, -2], not
/// loaded, already holds another entity.
fn pig_at_home() -> (ServerState, Arc<MemoryStorage>, Channel) {
    let (mut state, storage, channel, _recorder) = ready(|storage| {
        storage.script_entities(
            away(),
            EntityLoadResult::Loaded(Box::new(StoredEntities {
                entities: vec![opaque("minecraft:elsewhere", 100.5)],
                raw: Arc::new(Compound::new()),
            })),
        );
    });
    console(
        &mut state,
        &format!("summon minecraft:pig 0.5 -60 0.5 {STILL}"),
    );
    console(&mut state, "save-all");
    pump(&mut state, &storage, &channel);
    assert_eq!(on_disk(&storage, home()), ["minecraft:pig"]);
    storage.clear_requests();
    (state, storage, channel)
}

/// `/tp` into a chunk nothing loads: the chunk's slot is read once and written with the pig
/// beside what it held, and the chunk left behind is written without it. A kill before that
/// leaves the pig where it was, a kill after it leaves it only where it went.
#[test]
fn an_entity_moved_into_an_unloaded_chunk_is_saved_there() {
    let (mut state, storage, channel) = pig_at_home();
    console(&mut state, &format!("tp @e[type=minecraft:pig] {AWAY}"));
    // A kill now: still one pig on disk.
    assert_eq!(on_disk(&storage, home()), ["minecraft:pig"]);
    assert!(storage.entities(away()).is_none());

    settle(&mut state, &storage, &channel);
    assert!(on_disk(&storage, home()).is_empty());
    assert_eq!(
        on_disk(&storage, away()),
        ["minecraft:elsewhere", "minecraft:pig"]
    );
    assert_eq!(state.block_changes.context.entities.iter().count(), 0);
    assert_eq!(
        count_loads(&storage, away()),
        1,
        "read once, not every tick"
    );

    // The reload: a player at the destination finds the one pig.
    drop(state);
    let mut state = restarted(&storage, info(), &[]);
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 7,
            profile: GameProfile::offline("Bea"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(Recorder::default()),
        }),
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    console(&mut state, &format!("tp Bea {AWAY}"));
    settle(&mut state, &storage, &channel);
    let pig_type = plank_game::entity::types::type_id("minecraft:pig").unwrap();
    let pigs = state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|e| e.base.type_id == pig_type)
        .count();
    assert_eq!(pigs, 1);
}

fn count_loads(storage: &MemoryStorage, wanted: ChunkKey) -> usize {
    storage
        .requests()
        .iter()
        .filter(|r| **r == Request::LoadChunk(wanted))
        .count()
}

/// A stop before any tick writes the destination from the stop itself.
#[test]
fn a_stop_right_after_a_move_saves_the_entity_where_it_went() {
    let (mut state, storage, _channel) = pig_at_home();
    console(&mut state, &format!("tp @e[type=minecraft:pig] {AWAY}"));
    state.shutdown();
    assert!(on_disk(&storage, home()).is_empty());
    assert_eq!(
        on_disk(&storage, away()),
        ["minecraft:elsewhere", "minecraft:pig"]
    );
}

/// What `/save-all` reports saved is on disk: an entity moved just before into a chunk
/// nothing loads is there once, also with no tick in between (a paused server).
#[test]
fn save_all_right_after_a_move_saves_the_entity_where_it_went() {
    let (mut state, storage, channel) = pig_at_home();
    console(&mut state, &format!("tp @e[type=minecraft:pig] {AWAY}"));
    console(&mut state, "save-all flush");
    pump(&mut state, &storage, &channel);
    assert!(on_disk(&storage, home()).is_empty());
    assert_eq!(
        on_disk(&storage, away()),
        ["minecraft:elsewhere", "minecraft:pig"]
    );
    assert_eq!(state.block_changes.context.entities.iter().count(), 0);
}

/// The same while the destination is on its way: being read for the pig, or wanted and not
/// read, being read, or being generated. No state ends with a second pig or none.
#[test]
fn save_all_while_the_destination_loads_keeps_one_entity() {
    // Whether the chunk is force loaded, whether its load was issued, and delivered.
    for case @ (wanted, issued, delivered) in [
        (false, true, false),
        (true, false, false),
        (true, true, false),
        (true, true, true),
    ] {
        let (mut state, storage, channel) = pig_at_home();
        let teleport = format!("tp @e[type=minecraft:pig] {AWAY}");
        console(
            &mut state,
            if wanted {
                "forceload add 100 -30"
            } else {
                &teleport
            },
        );
        if issued {
            state.tick(Instant::now());
        }
        if delivered {
            pump(&mut state, &storage, &channel);
        }
        if wanted {
            console(&mut state, &teleport);
        }
        console(&mut state, "save-all");
        // Storage writes, and answers the load that was in flight.
        pump(&mut state, &storage, &channel);
        assert!(on_disk(&storage, home()).is_empty(), "{case:?}");
        assert_eq!(
            on_disk(&storage, away()),
            ["minecraft:elsewhere", "minecraft:pig"],
            "{case:?}"
        );

        settle(&mut state, &storage, &channel);
        console(&mut state, "save-all");
        pump(&mut state, &storage, &channel);
        assert!(on_disk(&storage, home()).is_empty(), "{case:?}");
        assert_eq!(
            on_disk(&storage, away()),
            ["minecraft:elsewhere", "minecraft:pig"],
            "{case:?}"
        );
        assert_eq!(
            state.block_changes.context.entities.iter().count(),
            usize::from(wanted),
            "{case:?}"
        );
    }
}

/// An entity summoned where nothing loads is saved there, also in a level with no player.
#[test]
fn an_entity_summoned_into_an_unloaded_chunk_is_saved() {
    use super::super::tests::levels::{run, state_with_levels, three_levels};
    let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    console(
        &mut state,
        &format!("execute in minecraft:the_nether run summon minecraft:pig 1000 64 1000 {STILL}"),
    );
    console(
        &mut state,
        &format!("summon minecraft:pig 1000 64 1000 {STILL}"),
    );
    run(&mut state, &storage, &channel, 4);
    let at = ChunkPos::new(62, 62);
    for level in [LevelId::OVERWORLD, LevelId::NETHER] {
        assert_eq!(
            on_disk(&storage, ChunkKey::new(level, at)),
            ["minecraft:pig"],
            "{level:?}"
        );
    }
}

/// Displays, interactions and markers through commands, packets and stored chunks.
mod displays {
    use plank_game::entity::{Entity, nbt};
    use plank_protocol::packets::play::{InteractionHand, SetPassengers, UseItem};

    use super::*;

    fn run(state: &mut ServerState, command: &str) -> String {
        let (reply, answer) = flume::unbounded();
        state.rcon_command(1, command, reply);
        answer.try_recv().unwrap_or_default()
    }

    /// The ids of the records of type `name`, in id order.
    fn ids_of(state: &ServerState, name: &str) -> Vec<i32> {
        let type_id = plank_game::entity::types::type_id(name).unwrap();
        let mut ids: Vec<i32> = state
            .block_changes
            .context
            .entities
            .iter()
            .filter(|e| e.base.type_id == type_id)
            .map(Entity::id)
            .collect();
        ids.sort_unstable();
        ids
    }

    fn only(state: &ServerState, name: &str) -> i32 {
        match ids_of(state, name).as_slice() {
            [id] => *id,
            ids => panic!("one {name}, found {ids:?}"),
        }
    }

    fn entity(state: &ServerState, id: i32) -> &Entity {
        state.block_changes.context.entities.get(id).unwrap()
    }

    fn saved(state: &ServerState, id: i32) -> Compound {
        nbt::encode(entity(state, id)).unwrap()
    }

    fn clear(recorder: &Recorder) {
        recorder.0.lock().unwrap().clear();
    }

    /// The indices of each `set_entity_data` of `id` since the last clear.
    fn data_sent(recorder: &Recorder, id: i32) -> Vec<Vec<u8>> {
        packets(recorder)
            .into_iter()
            .filter(|(kind, _)| *kind == cb::SET_ENTITY_DATA)
            .map(|(_, body)| decode::<SetEntityData>(&body))
            .filter(|data| data.entity_id.0 == id)
            .map(|data| data.items.iter().map(|item| item.index).collect())
            .collect()
    }

    fn passengers_sent(recorder: &Recorder, vehicle: i32) -> Option<Vec<i32>> {
        packets(recorder)
            .into_iter()
            .filter(|(kind, _)| *kind == cb::SET_PASSENGERS)
            .map(|(_, body)| decode::<SetPassengers>(&body))
            .filter(|packet| packet.vehicle.0 == vehicle)
            .map(|packet| packet.passengers.iter().map(|id| id.0).collect())
            .next_back()
    }

    #[test]
    fn a_display_pairs_with_its_settings_and_sends_each_change_once() {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        run(
            &mut state,
            "summon minecraft:block_display 0.5 -59 0.5 \
             {block_state:\"minecraft:stone\",view_range:2f,Rotation:[90f,0f]}",
        );
        let id = only(&state, "minecraft:block_display");
        let sent = packets(&recorder);
        let kinds: Vec<i32> = sent.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(
            kinds,
            [
                cb::BUNDLE_DELIMITER,
                cb::ADD_ENTITY,
                cb::SET_ENTITY_DATA,
                cb::BUNDLE_DELIMITER
            ]
        );
        let add: AddEntity = decode(&sent[1].1);
        assert_ne!(add.yaw, 0);
        assert_eq!(add.head_yaw, 0, "a display has no head yaw");
        assert_eq!(data_sent(&recorder, id), [vec![17, 23]]);

        clear(&recorder);
        state.tick(Instant::now());
        assert_eq!(data_sent(&recorder, id), [vec![8, 17, 23]]);
        clear(&recorder);
        for _ in 0..70 {
            state.tick(Instant::now());
        }
        assert!(data_sent(&recorder, id).is_empty());

        // A value back at its default is still sent, with the interpolation start.
        run(
            &mut state,
            "data merge entity @e[type=block_display,limit=1] {view_range:1f}",
        );
        clear(&recorder);
        state.tick(Instant::now());
        assert_eq!(data_sent(&recorder, id), [vec![8, 17]]);
    }

    #[test]
    fn a_marker_is_never_sent() {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        run(
            &mut state,
            "summon minecraft:marker 0.5 -59 0.5 {data:{a:1}}",
        );
        let id = only(&state, "minecraft:marker");
        state.tick(Instant::now());
        run(
            &mut state,
            "data merge entity @e[type=marker,limit=1] {data:{b:2}}",
        );
        run(&mut state, "tp @e[type=marker] 2 -59 2");
        state.tick(Instant::now());
        let data = saved(&state, id);
        assert_eq!(data.compound("data").and_then(|d| d.int("b")), Some(2));
        assert_eq!(data.numbers("Pos").unwrap(), [2.5, -59.0, 2.5]);
        run(&mut state, "kill @e[type=marker]");
        state.tick(Instant::now());
        assert!(ids_of(&state, "minecraft:marker").is_empty());
        let about_entities: Vec<i32> = ids(&recorder)
            .into_iter()
            .filter(|kind| {
                [
                    cb::ADD_ENTITY,
                    cb::REMOVE_ENTITIES,
                    cb::ENTITY_POSITION_SYNC,
                    cb::SET_ENTITY_MOTION,
                ]
                .contains(kind)
            })
            .collect();
        assert!(about_entities.is_empty(), "{about_entities:?}");
        assert!(data_sent(&recorder, id).is_empty());

        // A display in the same place is sent.
        run(&mut state, "summon minecraft:block_display 0.5 -59 0.5");
        assert!(ids(&recorder).contains(&cb::ADD_ENTITY));
    }

    #[test]
    fn a_text_display_resolves_its_text_on_load_and_keeps_it() {
        let (mut state, _storage, _channel, _recorder) = ready(|_| {});
        run(
            &mut state,
            "summon minecraft:text_display 0.5 -59 0.5 {text:{selector:\"@s\"}}",
        );
        let id = only(&state, "minecraft:text_display");
        let text = |state: &ServerState| format!("{:?}", saved(state, id).get("text").unwrap());
        let resolved = text(&state);
        assert!(!resolved.contains("selector"), "{resolved}");
        assert!(
            resolved.contains("entity.minecraft.text_display"),
            "{resolved}"
        );

        run(
            &mut state,
            "data remove entity @e[type=text_display,limit=1] text",
        );
        assert_eq!(text(&state), resolved, "a load without a text keeps it");

        run(&mut state, "scoreboard objectives add pts dummy");
        run(
            &mut state,
            "scoreboard players set @e[type=text_display] pts 4711",
        );
        run(
            &mut state,
            "data modify entity @e[type=text_display,limit=1] text set value \
             {score:{name:\"*\",objective:\"pts\"}}",
        );
        let scored = text(&state);
        assert!(scored.contains("4711"), "{scored}");
        assert!(!scored.contains("objective"), "{scored}");

        run(
            &mut state,
            "summon minecraft:marker 0 0 0 {CustomName:\"atorigin\"}",
        );
        run(
            &mut state,
            "summon minecraft:text_display 0.5 -59 3.5 \
             {Tags:[\"near\"],text:{selector:\"@e[type=marker,distance=..1]\"}}",
        );
        let near = run(&mut state, "data get entity @e[tag=near,limit=1] text");
        assert!(near.contains("atorigin"), "{near}");
    }

    #[test]
    fn stored_entities_of_a_chunk_load_show_and_save_their_keys() {
        let home = ChunkPos::new(0, 0);
        let base = |id: &str, x: f64| {
            Compound::new()
                .with("id", id)
                .with("Pos", doubles([x, -59.0, 1.5]))
                .with("Paper.Origin", doubles([x, -59.0, 1.5]))
                .with("Tags", Tag::List(vec![Tag::String("kept".to_owned())]))
        };
        let click = Compound::new()
            .with("player", Tag::IntArray(vec![1, 2, 3, 4]))
            .with("timestamp", 9_i64);
        let stored = vec![
            base("minecraft:block_display", 1.5)
                .with("block_state", "minecraft:stone")
                .with("teleport_duration", 90_i32),
            base("minecraft:item_display", 2.5)
                .with(
                    "item",
                    Compound::new()
                        .with("id", "minecraft:apple")
                        .with("count", 1_i32),
                )
                .with("item_display", "head"),
            base("minecraft:text_display", 3.5)
                .with("text", Compound::new().with("selector", "@s"))
                .with("alignment", "left"),
            base("minecraft:interaction", 4.5)
                .with("width", 2.0_f32)
                .with("attack", click.clone()),
            base("minecraft:marker", 5.5).with("data", Compound::new().with("n", 5_i32)),
        ];
        let (mut state, storage, _channel, recorder) = ready(|storage| {
            storage.script_entities(
                key(home),
                EntityLoadResult::Loaded(Box::new(StoredEntities {
                    entities: stored.clone(),
                    raw: Arc::new(Compound::new().with("DataVersion", 4790_i32)),
                })),
            );
        });
        clear(&recorder);
        state.tick(Instant::now());
        for name in [
            "minecraft:block_display",
            "minecraft:item_display",
            "minecraft:text_display",
            "minecraft:interaction",
        ] {
            let id = only(&state, name);
            assert_eq!(state.tracking.entity_viewers(id), [1], "{name}");
        }
        only(&state, "minecraft:marker");

        state.refresh_store_records();
        storage.clear_requests();
        save_and_write(&mut state, &storage);
        let written = storage.entities(key(home)).expect("entity save").entities;
        assert_eq!(written.len(), stored.len());
        for before in &stored {
            let name = before.string("id").unwrap();
            let after = written
                .iter()
                .find(|c| c.string("id") == Some(name))
                .unwrap();
            for (key, _) in before.iter() {
                assert!(after.contains_key(key), "{name} lost {key}");
            }
        }
        let of = |name: &str| {
            written
                .iter()
                .find(|c| c.string("id") == Some(name))
                .unwrap()
        };
        assert_eq!(
            of("minecraft:block_display").int("teleport_duration"),
            Some(59)
        );
        assert_eq!(
            of("minecraft:item_display").string("item_display"),
            Some("head")
        );
        assert_eq!(
            of("minecraft:text_display").string("alignment"),
            Some("left")
        );
        let text = format!("{:?}", of("minecraft:text_display").get("text"));
        assert!(!text.contains("selector"), "{text}");
        assert_eq!(of("minecraft:interaction").compound("attack"), Some(&click));
        assert_eq!(
            of("minecraft:marker")
                .compound("data")
                .and_then(|d| d.int("n")),
            Some(5)
        );
    }

    #[test]
    fn displays_carry_and_ride_and_nothing_rides_a_marker() {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        run(
            &mut state,
            "summon minecraft:item_display 0.5 -59 0.5 \
             {Passengers:[{id:\"minecraft:block_display\"},{id:\"minecraft:interaction\"}]}",
        );
        let vehicle = only(&state, "minecraft:item_display");
        let riders = entity(&state, vehicle).base.passenger_ids.clone();
        assert_eq!(riders.len(), 2);
        state.tick(Instant::now());
        state.tick(Instant::now());
        assert_eq!(passengers_sent(&recorder, vehicle), Some(riders.clone()));
        for rider in riders {
            assert_eq!(entity(&state, rider).base.vehicle, Some(vehicle));
            assert_eq!(
                entity(&state, rider).base.pos,
                entity(&state, vehicle).base.pos
            );
        }

        run(
            &mut state,
            "summon minecraft:marker 2.5 -59 2.5 {Passengers:[{id:\"minecraft:text_display\"}]}",
        );
        let marker = only(&state, "minecraft:marker");
        assert!(ids_of(&state, "minecraft:text_display").is_empty());
        run(
            &mut state,
            "summon minecraft:pig 4.5 -59 4.5 {NoAI:1b,NoGravity:1b}",
        );
        let pig = only(&state, "minecraft:pig");
        run(
            &mut state,
            "ride @e[type=pig,limit=1] mount @e[type=marker,limit=1]",
        );
        assert_eq!(entity(&state, pig).base.vehicle, None);
        clear(&recorder);
        run(
            &mut state,
            "ride @e[type=marker,limit=1] mount @e[type=pig,limit=1]",
        );
        assert_eq!(entity(&state, marker).base.vehicle, Some(pig));
        state.tick(Instant::now());
        assert_eq!(passengers_sent(&recorder, pig), Some(vec![marker]));
    }

    #[test]
    fn an_item_command_changes_an_item_display_and_always_resends_the_stack() {
        let (mut state, _storage, _channel, recorder) = ready(|_| {});
        run(&mut state, "summon minecraft:item_display 0.5 -59 0.5");
        let id = only(&state, "minecraft:item_display");
        state.tick(Instant::now());
        for _ in 0..2 {
            run(
                &mut state,
                "item replace entity @e[type=item_display,limit=1] contents with minecraft:apple",
            );
            clear(&recorder);
            state.tick(Instant::now());
            assert_eq!(data_sent(&recorder, id), [vec![23]]);
        }
        let data = saved(&state, id);
        let item = data.compound("item").expect("the item is saved");
        assert_eq!(item.string("id"), Some("minecraft:apple"));
    }

    #[test]
    fn selectors_take_the_box_of_an_interaction_from_its_size() {
        let (mut state, _storage, _channel, _recorder) = ready(|_| {});
        run(
            &mut state,
            "summon minecraft:interaction 10.5 -59 10.5 {width:4f,height:2f,Tags:[\"wide\"]}",
        );
        run(
            &mut state,
            "summon minecraft:interaction 4.5 -59 10.5 {Tags:[\"small\"]}",
        );
        let found = |state: &mut ServerState, tag: &str, x: i32| {
            let target = BlockPos::new(x, -50, 0);
            run(
                state,
                &format!(
                    "execute positioned {x} -58 10 if entity @e[tag={tag},dx=0,dy=0,dz=0] \
                     run setblock {x} -50 0 minecraft:stone"
                ),
            );
            state_at(state, target) == stone_state()
        };
        // Past the one-block box an interaction has by default.
        assert!(found(&mut state, "wide", 11));
        assert!(!found(&mut state, "small", 6));
    }

    #[test]
    fn an_interaction_over_the_eyes_keeps_a_boat_from_being_placed() {
        let (mut state, _storage, _channel, _recorder) = ready(|_| {});
        let feet = state.players[&1].pos();
        #[allow(clippy::cast_possible_truncation, reason = "a small block position")]
        let (x, y, z) = (
            feet.x.floor() as i32,
            feet.y.floor() as i32,
            feet.z.floor() as i32,
        );
        run(
            &mut state,
            &format!(
                "fill {} {} {} {} {} {} minecraft:stone",
                x - 5,
                y - 1,
                z - 5,
                x + 5,
                y - 1,
                z + 5
            ),
        );
        run(
            &mut state,
            "item replace entity Alex weapon.mainhand with minecraft:oak_boat",
        );
        run(
            &mut state,
            &format!(
                "summon minecraft:interaction {} {} {} {{width:2f,height:3f}}",
                feet.x, feet.y, feet.z
            ),
        );
        let place = |state: &mut ServerState| {
            state.handle(
                Inbound::Packet {
                    connection: 1,
                    packet: play::Serverbound::UseItem(UseItem {
                        hand: InteractionHand::MainHand,
                        sequence: VarInt(1),
                        yaw: 0.0,
                        pitch: 45.0,
                    }),
                },
                Instant::now(),
            );
            state.tick(Instant::now());
        };
        place(&mut state);
        assert!(ids_of(&state, "minecraft:oak_boat").is_empty());
        run(&mut state, "kill @e[type=interaction]");
        state.tick(Instant::now());
        place(&mut state);
        assert_eq!(ids_of(&state, "minecraft:oak_boat").len(), 1);
    }
}

/// The default every synched slot goes back to is one the wire form accepts, and a 26.3
/// session can be told it too.
#[test]
fn every_reset_slot_reaches_a_client_of_both_versions() {
    use plank_data::GameVersion;
    use plank_game::entity::data::{self, DataValue, SynchedData};
    use plank_protocol::version::VersionAdapter;

    crate::install_protocol_hooks();
    plank_mojang::testing::install_registries().expect("official server jar");
    for session in [GameVersion::V26_3, GameVersion::V26_4] {
        let adapter = VersionAdapter::new(session);
        for type_id in 0..plank_data::entities::ENTITY_TYPES.len() {
            let type_id = i32::try_from(type_id).unwrap();
            // The session learns the type from `add_entity`, which picks its slot indices.
            let add = plank_protocol::encode_packet(&AddEntity {
                entity_id: VarInt(type_id),
                uuid: uuid::Uuid::nil(),
                entity_type: VarInt(type_id),
                x: 0.0,
                y: 0.0,
                z: 0.0,
                velocity: plank_protocol::types::LpVec3::default(),
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: VarInt(0),
            })
            .unwrap();
            if adapter
                .clientbound(plank_protocol::State::Play, &add)
                .is_err()
            {
                // A type this version does not have is never sent to it.
                assert_eq!(session, GameVersion::V26_3, "type {type_id}");
                continue;
            }
            for slot in data::layout(type_id).unwrap() {
                // Nothing writes a mannequin's profile, and its wire form is not modelled.
                if slot.serializer_name() == "resolvable_profile" {
                    continue;
                }
                let what = format!("{session:?} type {type_id} {}", slot.name);
                let mut synched = SynchedData::default();
                synched.set(slot.index, DataValue::Encoded(vec![0x7f]));
                synched.pack_dirty();
                synched.reset(slot.index);
                let items = super::wire_values(type_id, &synched.pack_dirty_typed(type_id));
                assert_eq!(items.len(), 1, "{what}");
                let packet = plank_protocol::encode_packet(&SetEntityData {
                    entity_id: VarInt(type_id),
                    items,
                })
                .unwrap();
                adapter
                    .clientbound(plank_protocol::State::Play, &packet)
                    .unwrap_or_else(|error| panic!("{what}: {error}"));
            }
        }
    }
}

/// A creature read from disk shows the client its name and whether it always stands over it
/// (`Entity.load` through `setCustomName`), in both modes and in each form a name is saved in;
/// a name that is no text is not sent and stays in the saved data.
#[test]
fn a_loaded_creature_shows_its_name() {
    use plank_data::GameVersion;
    use plank_protocol::packets::play::EntityDataValue;

    let text = |snbt: &str| {
        let compound = plank_nbt::snbt::parse(&format!("{{n:{snbt}}}")).unwrap();
        compound.get("n").unwrap().clone()
    };
    let home = ChunkPos::new(0, 0);
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, || {
            for (name, visible, readable) in [
                (Some("\"Rosie\""), Some(true), true),
                (Some("\"Rosie\""), Some(false), true),
                (Some("{text:\"Rosie\",color:\"red\"}"), None, true),
                (Some("{color:\"red\"}"), Some(true), false),
                (None, None, false),
            ] {
                let case = format!("{version:?} {name:?} {visible:?}");
                let mut pig = Compound::new()
                    .with("id", "minecraft:pig")
                    .with("UUID", Tag::IntArray(vec![4, 3, 2, 1]))
                    .with("NoAI", true)
                    .with(
                        "Pos",
                        Tag::List(vec![Tag::Double(2.5), Tag::Double(-60.0), Tag::Double(2.5)]),
                    );
                if let Some(name) = name {
                    pig.insert("CustomName", text(name));
                }
                if let Some(visible) = visible {
                    pig.insert("CustomNameVisible", visible);
                }
                let (mut state, storage, channel) = state_with(2, |_| {}, info());
                storage.script_entities(
                    key(home),
                    EntityLoadResult::Loaded(Box::new(StoredEntities {
                        entities: vec![pig],
                        raw: Arc::new(Compound::new()),
                    })),
                );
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
                for _ in 0..5 {
                    pump(&mut state, &storage, &channel);
                    state.tick(Instant::now());
                }
                let pig_type = plank_game::entity::types::type_id("minecraft:pig").unwrap();
                let id = state
                    .block_changes
                    .context
                    .entities
                    .iter()
                    .find(|entity| entity.base.type_id == pig_type)
                    .map(|entity| entity.base.id)
                    .expect("the pig is loaded");
                let mut names = Vec::new();
                let mut shown = Vec::new();
                let mut data_packets = 0;
                for (kind, body) in packets(&recorder) {
                    if kind != cb::SET_ENTITY_DATA {
                        continue;
                    }
                    let data: SetEntityData = decode(&body);
                    if data.entity_id.0 != id {
                        continue;
                    }
                    data_packets += 1;
                    for item in data.items {
                        match (item.index, item.value) {
                            (2, EntityDataValue::OptionalComponent(name)) => names.push(name),
                            (3, EntityDataValue::Boolean(on)) => shown.push(on),
                            _ => {}
                        }
                    }
                }
                assert!(data_packets > 0, "{case}: the pig was paired");
                if readable {
                    let sent = plank_protocol::text::from_nbt(&text(name.unwrap())).unwrap();
                    assert!(!names.is_empty(), "{case}: the name was sent");
                    assert!(
                        names.iter().all(|name| name.as_ref() == Some(&sent)),
                        "{case}: {names:?}"
                    );
                } else {
                    assert!(names.is_empty(), "{case}: {names:?}");
                }
                if visible == Some(true) {
                    assert!(!shown.is_empty() && shown.iter().all(|on| *on), "{case}");
                } else {
                    assert!(shown.is_empty(), "{case}: {shown:?}");
                }
                // What is saved again still has the key as it was.
                let entity = state.block_changes.context.entities.get(id).unwrap();
                let saved = plank_game::entity::nbt::encode(entity).unwrap();
                assert_eq!(saved.get("CustomName").cloned(), name.map(text), "{case}");
            }
        });
    }
}
