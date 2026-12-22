//! Cushions through the game loop.

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::EntityKind;
use plank_game::world::game_event::GameEvent;
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{
    ChunkKey, ConnectionId, EntityLoadResult, JoinRequest, LevelId, NameAndId, SpawnPoint,
    StoredEntities, WorldInfo,
};
use plank_protocol::packets::play;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile, Vec3};

use super::super::chunks::ChunkCtx;
use super::super::{Inbound, ServerState};
use super::{Channel, Recorder, pump, state_with};

fn doubles(values: [f64; 3]) -> Tag {
    Tag::List(values.into_iter().map(Tag::Double).collect())
}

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

/// A running server with the op player `Alex` and the stored `entities` in chunk 0, 0.
fn server(entities: Vec<Compound>) -> (ServerState, Arc<MemoryStorage>) {
    let (state, storage, _channel, _recorder) = running(entities);
    (state, storage)
}

/// [`server`] with the storage's inbox and what `Alex` is sent.
fn running(entities: Vec<Compound>) -> (ServerState, Arc<MemoryStorage>, Channel, Recorder) {
    let (mut state, storage, channel) = state_with(2, |_| {}, info());
    let root = Compound::new()
        .with("DataVersion", 4790_i32)
        .with("Position", Tag::IntArray(vec![0, 0]))
        .with("Entities", Tag::List(Vec::new()));
    storage.script_entities(
        key(),
        EntityLoadResult::Loaded(Box::new(StoredEntities {
            entities,
            raw: Arc::new(root),
        })),
    );
    let recorder = enter(&mut state, &storage, &channel, 1);
    assert!(state.admin.op(NameAndId::of(&GameProfile::offline("Alex"))));
    (state, storage, channel, recorder)
}

/// `Alex` joins on `connection` and says it has loaded.
fn enter(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    for _ in 0..3 {
        pump(state, storage, channel);
        state.tick(Instant::now());
    }
    state.handle_packet(
        connection,
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    );
    recorder
}

/// A red cushion a block and a half from `Alex`.
fn red_cushion(state: &mut ServerState) -> (i32, Vec3) {
    let feet = state.players[&1].pos();
    let at = Vec3::new(feet.x + 1.5, feet.y, feet.z);
    let nbt = Compound::new().with("color", "red");
    let id = state
        .summon_entity("minecraft:cushion", at, Some(&nbt))
        .expect("summoned");
    (id, at)
}

/// The ride events `Alex` caused, with their origins.
fn rides(state: &mut ServerState) -> Vec<(GameEvent, Vec3)> {
    state
        .take_captured_game_events()
        .into_iter()
        .filter(|post| {
            post.event == GameEvent::ENTITY_MOUNT || post.event == GameEvent::ENTITY_DISMOUNT
        })
        .map(|post| (post.event, post.origin))
        .collect()
}

fn key() -> ChunkKey {
    ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(0, 0))
}

/// The entities of chunk 0, 0 as a save writes them now.
fn save(state: &mut ServerState, storage: &MemoryStorage) -> Vec<Compound> {
    let ctx = ChunkCtx {
        storage: state.storage.as_ref(),
        generator: state.world.generator.as_ref(),
        game_time: 0,
        entities: Some(&state.block_changes.context.entities),
    };
    state.world.chunks.save_dirty(&ctx);
    storage.complete_all();
    storage.entities(key()).expect("entity save").entities
}

fn of(saved: &[Compound], id: &str) -> Option<Compound> {
    saved
        .iter()
        .find(|entity| entity.string("id") == Some(id))
        .cloned()
}

/// A stored cushion with a rider: once the rider has left, the save holds no rider list, so
/// a reload cannot make a second copy of it.
#[test]
fn a_cushion_does_not_save_a_rider_that_left() {
    let rider = Compound::new()
        .with("id", "minecraft:pig")
        .with("Pos", doubles([2.5, -58.0, 2.5]))
        .with("NoAI", true)
        .with("NoGravity", true)
        .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]));
    let cushion = Compound::new()
        .with("id", "minecraft:cushion")
        .with("Pos", doubles([2.5, -58.0, 2.5]))
        .with("UUID", Tag::IntArray(vec![5, 6, 7, 8]))
        .with("block_pos", Tag::IntArray(vec![2, -58, 2]))
        .with("color", "red")
        .with("Passengers", Tag::List(vec![Tag::Compound(rider)]));
    let (mut state, storage) = server(vec![cushion]);
    // The block under the cushion.
    state.player_command(1, "setblock 2 -59 2 minecraft:stone");
    assert_eq!(state.block_changes.context.entities.len(), 2);

    // With the rider seated, it is saved inside the cushion.
    let seated = save(&mut state, &storage);
    let stored = of(&seated, "minecraft:cushion").expect("cushion");
    assert_eq!(stored.list("Passengers").map(<[Tag]>::len), Some(1));
    assert!(of(&seated, "minecraft:pig").is_none());

    state.player_command(1, "ride @e[type=minecraft:pig,limit=1] dismount");
    state.tick(Instant::now());
    let left = save(&mut state, &storage);
    let stored = of(&left, "minecraft:cushion").expect("cushion");
    assert_eq!(stored.string("color"), Some("red"));
    assert_eq!(stored.get("Passengers"), None);
    assert!(of(&left, "minecraft:pig").is_some());
}

/// `/tp` moves a cushion to the target itself, not to the same place in the target's block,
/// and the block it belongs to follows.
#[test]
fn a_teleported_cushion_goes_to_the_target() {
    let (mut state, storage) = server(Vec::new());
    state.player_command(1, "summon minecraft:cushion 2.25 -58 2.75");
    state.player_command(1, "tp @e[type=minecraft:cushion] 4.5 -58 3.5");
    let saved = save(&mut state, &storage);
    let stored = of(&saved, "minecraft:cushion").expect("cushion");
    assert_eq!(stored.numbers("Pos"), Some(vec![4.5, -58.0, 3.5]));
    assert_eq!(
        stored.get("block_pos"),
        Some(&Tag::IntArray(vec![4, -58, 3]))
    );
}

/// The attack packet breaks a cushion, which drops its own item.
#[test]
fn an_attack_breaks_a_cushion() {
    let (mut state, ..) = running(Vec::new());
    let (id, _) = red_cushion(&mut state);
    state.handle_packet(
        1,
        play::Serverbound::Attack(play::Attack {
            entity_id: VarInt(id),
        }),
    );
    assert!(state.block_changes.context.entities.get(id).is_none());
    let dropped: Vec<&str> = state
        .block_changes
        .context
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            EntityKind::Item(item) => Some(item.stack().item().name()),
            _ => None,
        })
        .collect();
    assert_eq!(dropped, ["minecraft:red_cushion"]);
}

/// A click sits the player down, the sneak key gets them up on top of the cushion, and the
/// game hears both.
#[test]
fn a_click_sits_on_a_cushion_and_sneaking_gets_off() {
    let (mut state, ..) = running(Vec::new());
    let (id, at) = red_cushion(&mut state);
    let feet = state.players[&1].pos();
    state.capture_game_events(feet);
    state.handle_interact(1, id, 0, Vec3::default(), false);
    assert_eq!(state.players[&1].vehicle(), Some(id));
    assert_eq!(rides(&mut state), [(GameEvent::ENTITY_MOUNT, at)]);

    state.tick(Instant::now());
    assert_eq!(state.players[&1].vehicle(), Some(id), "still seated");
    let seat = at.y + 0.25 - f64::from(0.6_f32);
    assert!((state.players[&1].pos().y - seat).abs() < 1.0e-6);

    state.handle_packet(
        1,
        play::Serverbound::PlayerInput(play::PlayerInput {
            flags: play::input_flags::SHIFT,
        }),
    );
    state.tick(Instant::now());
    assert_eq!(state.players[&1].vehicle(), None);
    assert_eq!(state.players[&1].pos(), Vec3::new(at.x, at.y + 0.25, at.z));
    assert_eq!(rides(&mut state), [(GameEvent::ENTITY_DISMOUNT, at)]);
}

/// Quitting on a cushion stops the ride before the cushion leaves with the player; joining
/// again takes the seat back without a new mount event.
#[test]
fn a_player_that_quits_on_a_cushion_sits_on_it_again() {
    let (mut state, storage, channel, _recorder) = running(Vec::new());
    let (id, at) = red_cushion(&mut state);
    state.handle_interact(1, id, 0, Vec3::default(), false);
    assert_eq!(state.players[&1].vehicle(), Some(id));
    let feet = state.players[&1].pos();
    state.capture_game_events(feet);
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    assert_eq!(rides(&mut state), [(GameEvent::ENTITY_DISMOUNT, at)]);
    assert!(state.block_changes.context.entities.get(id).is_none());

    let _second = enter(&mut state, &storage, &channel, 2);
    let seat = state.players[&2].vehicle().expect("seated again");
    let entities = &state.block_changes.context.entities;
    assert_eq!(entities.get(seat).expect("cushion").base.pos, at);
    assert_eq!(rides(&mut state), []);
}
