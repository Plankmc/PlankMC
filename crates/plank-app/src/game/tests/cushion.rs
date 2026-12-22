//! Cushions through the game loop.

use std::sync::Arc;
use std::time::Instant;

use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{
    ChunkKey, EntityLoadResult, JoinRequest, LevelId, NameAndId, SpawnPoint, StoredEntities,
    WorldInfo,
};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile};

use super::super::chunks::ChunkCtx;
use super::super::{Inbound, ServerState};
use super::{Recorder, pump, state_with};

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
    state.handle(
        Inbound::Join(JoinRequest {
            connection: 1,
            profile: GameProfile::offline("Alex"),
            client_info: None,
            latency_ms: 0,
            address: None,
            sink: Box::new(Recorder::default()),
        }),
        Instant::now(),
    );
    for _ in 0..3 {
        pump(&mut state, &storage, &channel);
        state.tick(Instant::now());
    }
    assert!(state.admin.op(NameAndId::of(&GameProfile::offline("Alex"))));
    (state, storage)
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
