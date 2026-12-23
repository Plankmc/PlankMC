//! Ender pearls with the player (M10b design B22; X1 S6): the player file's `ender_pearls`,
//! the removal on quit before the player's, the re-add on join with a ticket, and the tickets
//! the entity outbox asks for.

#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact values in tests"
)]

use std::sync::Arc;
use std::time::Instant;

use plank_game::entity::projectile::{Projectile, ProjectileKind};
use plank_game::entity::{Entity, EntityBase, EntityKind, types};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::MemoryStorage;
use plank_ports::{
    ChunkKey, JoinRequest, LevelId, Outbound, PlayerData, PlayerLoadResult, SpawnPoint,
    StoredPlayer, WorldInfo,
};
use plank_protocol::Decode;
use plank_protocol::packets::play::RemoveEntities;
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, ChunkPos, Difficulty, GameProfile, Vec3};

use super::super::super::tests::levels::{NETHER_UUID, saved_in, state_with_levels, three_levels};
use super::super::super::tests::{Channel, Recorder, pump, restarted, state_with};
use super::*;
use crate::Inbound;

fn world() -> WorldInfo {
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
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    assert!(state.players.contains_key(&connection));
    recorder
}

/// Ticks `n` times, completing storage between ticks.
fn run(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel, n: usize) {
    for _ in 0..n {
        state.tick(Instant::now());
        pump(state, storage, channel);
    }
}

fn uuid(name: &str) -> u128 {
    GameProfile::offline(name).id.as_u128()
}

/// A fresh ender pearl record at `pos` moving by `motion`, owned by `owner`.
fn pearl(owner: Option<u128>, pos: Vec3, motion: Vec3) -> Entity {
    let type_id = types::type_id("minecraft:ender_pearl").unwrap();
    let info = types::info(type_id).unwrap();
    let mut base = EntityBase::new(0, 0, type_id, pos, info.width, info.height);
    base.motion = motion;
    let mut projectile = Projectile::for_type("minecraft:ender_pearl").unwrap();
    projectile.common.owner = owner;
    Entity {
        base,
        kind: EntityKind::Projectile(Box::new(projectile)),
    }
}

/// The store's ender pearls, by entity id.
fn pearls_in_store(state: &ServerState) -> Vec<(i32, Vec3, Vec3)> {
    let mut found: Vec<(i32, Vec3, Vec3)> = state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|e| {
            matches!(&e.kind, EntityKind::Projectile(p)
                if matches!(p.kind, ProjectileKind::EnderPearl(_)))
        })
        .map(|e| (e.id(), e.base.pos, e.base.motion))
        .collect();
    found.sort_by_key(|(id, _, _)| *id);
    found
}

fn removed_ids(recorder: &Recorder) -> Vec<Vec<i32>> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?;
                (id.0 == <RemoveEntities as plank_protocol::Packet>::ID)
                    .then(|| plank_protocol::decode_exact::<RemoveEntities>(body).ok())
                    .flatten()
            }
            _ => None,
        })
        .map(|p| p.entity_ids.iter().map(|v| v.0).collect())
        .collect()
}

fn doubles(tag: Option<&Tag>) -> Vec<f64> {
    match tag {
        Some(Tag::List(items)) => items
            .iter()
            .map(|t| match t {
                Tag::Double(d) => *d,
                other => panic!("not a double: {other:?}"),
            })
            .collect(),
        other => panic!("not a list: {other:?}"),
    }
}

/// The saved document's `ender_pearls`: each pearl's whole compound (type, `Pos`, `Motion`,
/// `UUID`) with its `ender_pearl_dimension`; pearls of others are not saved with the player.
/// A rolling save takes the live pearls too, and a player with none has no list.
#[test]
fn pearls_saved_in_player_file() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    join(&mut state, &storage, &channel, 1, "Alpha");
    run(&mut state, &storage, &channel, 3);
    let pos = Vec3::new(
        1.634_550_755_875_676,
        -59.461_217_083_647_31,
        0.491_204_264_116_647_75,
    );
    let motion = Vec3::new(0.25, -0.5, 0.125);
    let mut mine = pearl(Some(uuid("Alpha")), pos, motion);
    mine.base.uuid = 0x0123_4567_89ab_cdef_0011_2233_4455_6677;
    state.add_store_entity(mine);
    state.add_store_entity(pearl(Some(uuid("Bravo")), pos, motion));
    state.add_store_entity(pearl(None, pos, motion));

    // A rolling save's step.
    state.save_pearls(1);
    assert_eq!(state.players[&1].pearls.saved.as_ref().unwrap().len(), 1);

    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    storage.complete_all();
    let raw = storage
        .player(GameProfile::offline("Alpha").id)
        .unwrap()
        .raw
        .unwrap();
    let list = raw.list(ENDER_PEARLS_KEY).unwrap();
    assert_eq!(list.len(), 1);
    let Tag::Compound(saved) = &list[0] else {
        panic!("not a compound");
    };
    assert_eq!(saved.string("id"), Some("minecraft:ender_pearl"));
    assert_eq!(doubles(saved.get("Pos")), [pos.x, pos.y, pos.z]);
    assert_eq!(doubles(saved.get("Motion")), [motion.x, motion.y, motion.z]);
    assert!(saved.get("UUID").is_some());
    assert_eq!(
        saved.string(ENDER_PEARL_DIMENSION_KEY),
        Some("minecraft:overworld")
    );
    let keys: Vec<&str> = saved.iter().map(|(k, _)| k).collect();
    assert_eq!(
        keys.last(),
        Some(&ENDER_PEARL_DIMENSION_KEY),
        "written after the entity"
    );

    // Bravo's file holds only Bravo's pearl (the ownerless one stays in the level).
    join(&mut state, &storage, &channel, 2, "Bravo");
    assert_eq!(pearls_in_store(&state).len(), 2);
    state.handle(Inbound::Leave { connection: 2 }, Instant::now());
    storage.complete_all();
    let raw = storage
        .player(GameProfile::offline("Bravo").id)
        .unwrap()
        .raw
        .unwrap();
    assert_eq!(raw.list(ENDER_PEARLS_KEY).map(<[Tag]>::len), Some(1));
}

/// A stored list whose pearls did not come back is not written again (vanilla writes the key
/// only for a non-empty set).
#[test]
fn stale_pearl_list_not_written_back() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let mut lost = Compound::new();
    lost.insert("id", "minecraft:ender_pearl");
    lost.insert("ender_pearl_dimension", "minecraft:the_nether");
    let mut raw = Compound::new();
    raw.insert(ENDER_PEARLS_KEY, Tag::List(vec![Tag::Compound(lost)]));
    let id = GameProfile::offline("Alpha").id;
    storage.script_player(
        id,
        PlayerLoadResult::Loaded(Box::new(PlayerData {
            stored: StoredPlayer {
                pos: Some([0.5, -60.0, 0.5]),
                ..StoredPlayer::default()
            },
            raw: Arc::new(raw),
        })),
    );
    join(&mut state, &storage, &channel, 1, "Alpha");
    assert!(
        pearls_in_store(&state).is_empty(),
        "another level's pearl is skipped"
    );
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    storage.complete_all();
    let raw = storage.player(id).unwrap().raw.unwrap();
    assert!(raw.get(ENDER_PEARLS_KEY).is_none());
}

/// Quitting removes the player's pearls from the level (`UNLOADED_WITH_PLAYER`): a viewer gets
/// the pearl's `remove_entities` before the player's (X1 S6), the store and the chunk's disk
/// form no longer hold it; another player's pearl stays.
#[test]
fn pearls_removed_on_quit_before_player() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    run(&mut state, &storage, &channel, 6);
    let pos = Vec3::new(2.5, -59.0, 1.5);
    let mine = state.add_store_entity(pearl(Some(uuid("Alpha")), pos, Vec3::default()));
    let theirs = state.add_store_entity(pearl(Some(uuid("Bravo")), pos, Vec3::default()));
    run(&mut state, &storage, &channel, 2);
    let alpha = state.players[&1].entity_id();
    bravo.0.lock().unwrap().clear();

    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    let removed = removed_ids(&bravo);
    let pearl_at = removed.iter().position(|ids| ids == &[mine]).unwrap();
    let player_at = removed.iter().position(|ids| ids == &[alpha]).unwrap();
    assert!(pearl_at < player_at, "{removed:?}");
    assert!(!removed.iter().flatten().any(|id| *id == theirs));

    let left: Vec<i32> = pearls_in_store(&state).iter().map(|p| p.0).collect();
    assert_eq!(left, [theirs]);
    let store = Some(&state.block_changes.context.entities);
    let disk = state
        .world
        .chunks
        .items
        .encode_chunk(ChunkPos::new(0, 0), store);
    assert_eq!(disk.len(), 1, "only Bravo's pearl is saved with the chunk");
}

/// Joining re-adds the saved pearls at the same `Pos` and `Motion`, with an `ender_pearl`
/// ticket at each one's chunk that loads it with no player near; the dimension key does not
/// stay on the entity; a pearl with no dimension or of another level is skipped.
#[test]
fn pearls_readded_on_join_same_pos_motion() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    let pos = Vec3::new(200.312_5, -58.75, -40.062_5);
    let motion = Vec3::new(0.012_5, 0.375, -1.25);
    let far = ChunkPos::new(12, -3);
    let mut saved =
        plank_game::entity::nbt::encode(&pearl(Some(uuid("Alpha")), pos, motion)).unwrap();
    saved.insert(ENDER_PEARL_DIMENSION_KEY, "minecraft:overworld");
    let mut no_dimension = saved.clone();
    no_dimension.remove(ENDER_PEARL_DIMENSION_KEY);
    let mut nether = saved.clone();
    nether.insert(ENDER_PEARL_DIMENSION_KEY, "minecraft:the_nether");
    let mut raw = Compound::new();
    raw.insert(
        ENDER_PEARLS_KEY,
        Tag::List(vec![
            Tag::Compound(no_dimension),
            Tag::Compound(saved),
            Tag::Compound(nether),
        ]),
    );
    let id = GameProfile::offline("Alpha").id;
    storage.script_player(
        id,
        PlayerLoadResult::Loaded(Box::new(PlayerData {
            stored: StoredPlayer {
                pos: Some([0.5, -60.0, 0.5]),
                ..StoredPlayer::default()
            },
            raw: Arc::new(raw),
        })),
    );
    join(&mut state, &storage, &channel, 1, "Alpha");

    let pearls = pearls_in_store(&state);
    assert_eq!(pearls.len(), 1);
    assert_eq!((pearls[0].1, pearls[0].2), (pos, motion));
    let record = state
        .block_changes
        .context
        .entities
        .get(pearls[0].0)
        .unwrap();
    assert!(!record.base.unknown.contains_key(ENDER_PEARL_DIMENSION_KEY));
    assert_eq!(state.world.chunks.pearl_ticket_left(far), Some(40));

    // Far outside Alpha's loaded square (radius 4 at view distance 2), the ticket loads it.
    run(&mut state, &storage, &channel, 4);
    assert!(
        state
            .world
            .chunks
            .state(far)
            .is_some_and(|s| matches!(s, crate::game::chunks::HolderState::Ready { .. }))
    );
    // Once its square is lit, the ticket simulates the centre: the pearl is in the entity
    // phase's tick list although no player's entity-ticking area reaches it.
    run(&mut state, &storage, &channel, 6);
    assert_eq!(state.world.chunks.entity_level(far), Visibility::Ticking);
    assert!(state.block_changes.context.entities.is_ticking(pearls[0].0));
}

/// Paper's keep-alive ticket for ender pearls (its default, not the legacy behaviour):
/// every live pearl, ownerless included, holds an entity-ticking ticket on its chunk while
/// it exists, so the pearl keeps ticking with no player near; when the pearl goes, the
/// ticket goes with it.
#[test]
fn an_ownerless_pearl_keeps_its_chunk_ticking_like_paper() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    join(&mut state, &storage, &channel, 1, "Alpha");
    let far = ChunkPos::new(12, -3);
    let id = state.add_store_entity_after_players(pearl(
        None,
        Vec3::new(200.5, -58.0, -40.5),
        Vec3::new(0.0, 0.0, 0.0),
    ));

    // No player is near (Alpha's square is the origin's), and no vanilla ticket exists for
    // an ownerless pearl: Paper's ticket loads and simulates the chunk on its own.
    run(&mut state, &storage, &channel, 12);
    assert_eq!(state.world.chunks.entity_level(far), Visibility::Ticking);
    assert!(state.block_changes.context.entities.is_ticking(id));
    let fallen = state
        .block_changes
        .context
        .entities
        .get(id)
        .map_or(f64::MIN, |e| e.base.pos.y);
    assert!(fallen < -58.0, "the pearl ticks and falls: y = {fallen}");

    // The pearl is gone: its ticket goes at once, and the chunk stops entity-ticking.
    state
        .block_changes
        .context
        .entities
        .remove(id, RemovalReason::Discarded);
    run(&mut state, &storage, &channel, 3);
    assert_ne!(state.world.chunks.entity_level(far), Visibility::Ticking);
}

/// The entity outbox's ticket request applies only while the owner is online.
#[test]
fn pearl_ticket_needs_online_owner() {
    let (mut state, storage, channel) = state_with(2, |_| {}, world());
    join(&mut state, &storage, &channel, 1, "Alpha");
    let chunk = ChunkPos::new(-20, 7);
    state.pearl_ticket(uuid("Somebody"), chunk);
    assert_eq!(state.world.chunks.pearl_ticket_left(chunk), None);
    state.pearl_ticket(uuid("Alpha"), chunk);
    assert!(state.world.chunks.pearl_ticket_left(chunk).is_some());
}

/// The pearls of the overworld in the entity store.
fn overworld_pearls(state: &mut ServerState) -> usize {
    state
        .in_level(LevelId::OVERWORLD, false, |state| {
            pearls_in_store(state).len()
        })
        .unwrap()
}

/// A player saved in the nether with a pearl left in the overworld: the join puts it back in
/// the overworld, the quit stores it with the player again and takes it out, and after a
/// kill the player file and the entity file together still give one pearl.
#[test]
fn a_pearl_of_another_level_travels_with_its_owner() {
    let (mut state, storage, channel) = state_with_levels(three_levels(), &[LevelId::NETHER]);
    let mut record = pearl(Some(uuid("Alex")), Vec3::new(0.5, -60.0, 0.5), Vec3::ZERO);
    record.base.uuid = 0x0123_4567_89ab_cdef_0011_2233_4455_6677;
    record.base.no_gravity = true;
    let mut compound = entity_nbt::encode(&record).unwrap();
    compound.insert(ENDER_PEARL_DIMENSION_KEY, "minecraft:overworld");
    let PlayerLoadResult::Loaded(mut data) = saved_in(NETHER_UUID) else {
        panic!("stored data");
    };
    data.raw =
        Arc::new(Compound::new().with(ENDER_PEARLS_KEY, Tag::List(vec![Tag::Compound(compound)])));
    storage.script_player(
        GameProfile::offline("Alex").id,
        PlayerLoadResult::Loaded(data),
    );

    let stored = |storage: &MemoryStorage| -> Vec<String> {
        storage
            .player(GameProfile::offline("Alex").id)
            .and_then(|save| save.raw)
            .and_then(|raw| raw.list(ENDER_PEARLS_KEY).map(<[Tag]>::to_vec))
            .unwrap_or_default()
            .iter()
            .filter_map(Tag::as_compound)
            .filter_map(|pearl| pearl.string(ENDER_PEARL_DIMENSION_KEY))
            .map(str::to_owned)
            .collect()
    };
    join(&mut state, &storage, &channel, 1, "Alex");
    assert_eq!(overworld_pearls(&mut state), 1);
    run(&mut state, &storage, &channel, 5);
    state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    pump(&mut state, &storage, &channel);
    assert_eq!(stored(&storage), ["minecraft:overworld"]);
    assert_eq!(overworld_pearls(&mut state), 0);

    // A kill after `/save-all`: the pearl is in the player file and in the entity file.
    join(&mut state, &storage, &channel, 2, "Alex");
    run(&mut state, &storage, &channel, 5);
    state.handle(
        Inbound::Console {
            line: "save-all".to_owned(),
        },
        Instant::now(),
    );
    pump(&mut state, &storage, &channel);
    assert_eq!(stored(&storage), ["minecraft:overworld"]);
    let home = ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(0, 0));
    assert_eq!(storage.entities(home).unwrap().entities.len(), 1);
    drop(state);
    let mut state = restarted(&storage, three_levels(), &[LevelId::NETHER]);
    join(&mut state, &storage, &channel, 1, "Alex");
    run(&mut state, &storage, &channel, 5);
    assert_eq!(overworld_pearls(&mut state), 1);
}
