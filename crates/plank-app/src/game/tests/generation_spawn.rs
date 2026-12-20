//! M11b CG through the game loop with a real player: `InhabitedTime` of the spawning chunks,
//! and the creature pass of newly generated chunks.

use plank_game::entity::EntityKind;
use plank_ports::{ChunkKey, LevelId, RegionRandomSeed};

use super::*;

/// Plains terrain: one grass layer at y −61 (players stand at −60), and a creature pass.
struct PastureGenerator;

impl ChunkGenerator for PastureGenerator {
    fn generate(
        &self,
        pos: ChunkPos,
        dimension: &'static plank_data::dimension::DimensionType,
    ) -> Chunk {
        let plains = plank_game::environment::climate::biome_id("minecraft:plains").unwrap();
        let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
        let mut chunk = Chunk::empty(pos, dimension, plains);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block(x, -61, z, grass);
            }
        }
        chunk
    }

    fn spawn_height(&self, _dimension: &'static plank_data::dimension::DimensionType) -> i32 {
        -60
    }

    fn creature_spawn_random(&self, chunk: ChunkPos) -> Option<RegionRandomSeed> {
        Some(RegionRandomSeed::Legacy(
            i64::from(chunk.x) * 341_873_128_712 + i64::from(chunk.z) * 132_897_987_541,
        ))
    }
}

/// A view-distance-2 server on the pasture.
fn pasture() -> (ServerState, Arc<MemoryStorage>, Channel) {
    pasture_with(2)
}

/// A server on the pasture with `view_distance`.
fn pasture_with(view_distance: u8) -> (ServerState, Arc<MemoryStorage>, Channel) {
    plank_mojang::testing::install_registries().expect("official server jar");
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let settings = Arc::new(ServerSettings {
        view_distance,
        storage: StorageTuning {
            max_concurrent_loads_per_player: 10_000,
            max_generations_per_tick: 10_000,
            ..StorageTuning::default()
        },
        white_list: false,
        ..ServerSettings::default()
    });
    let setup = WorldSetup {
        info: info(),
        generator: Arc::new(PastureGenerator),
        other_levels: Vec::new(),
        storage: storage.clone(),
        features: None,
    };
    let GameInbox { tx, rx, .. } = inbox;
    let state = ServerState::new(
        settings,
        Arc::new(SharedState::default()),
        setup,
        test_ports(),
    );
    (state, storage, Channel { rx, _tx: tx })
}

/// Whether mobs of type `type_id` are of the creature category (the creature pass's).
fn is_creature(type_id: i32) -> bool {
    plank_game::entity::types::info(type_id)
        .is_some_and(|info| info.category == plank_data::entities::MobCategory::Creature)
}

fn inhabited(state: &ServerState, pos: ChunkPos) -> i64 {
    state
        .world
        .chunks
        .get(pos)
        .map_or(-1, Chunk::inhabited_time)
}

/// M11b D8/D9: with a player at the spawn, the chunks whose centre is within the player's
/// spawn radius (min(8, view distance 2) = 2 chunks: 32 blocks) age every tick while
/// the entity-ticking chunk beyond does not; every generated chunk got its creature pass once,
/// so the simulated plains creatures (cows, chickens, pigs, sheep) stand on the grass inside
/// their chunks, and the saves carry both.
/// (Natural spawning runs too: a slime may join in a slime chunk below y 40, so only the
/// creature category is the pass's.)
#[test]
fn m11b_a_real_player_ages_spawning_chunks_and_new_chunks_get_creatures() {
    let (mut state, storage, channel) = pasture();
    let _client = join(&mut state, &storage, &channel, 1, "Alex");
    for _ in 0..40 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    let near = ChunkPos::new(1, 0);
    let beyond = ChunkPos::new(2, 0);
    assert!(state.world.chunks.is_entity_ticking(beyond));
    let aged = inhabited(&state, ChunkPos::new(0, 0));
    assert!(aged > 0);
    assert!(inhabited(&state, near) > 0);
    assert_eq!(inhabited(&state, beyond), 0);

    let mut creatures = Vec::new();
    for entity in state.block_changes.context.entities.iter() {
        if let EntityKind::Mob(mob) = &entity.kind
            && is_creature(entity.base.type_id)
        {
            assert!(!mob.mob.persistence_required);
            creatures.push((entity.base.type_id, entity.base.pos));
        }
    }
    assert!(!creatures.is_empty(), "no creature was generated");
    for (type_id, pos) in &creatures {
        let name = plank_game::entity::types::type_name(*type_id).unwrap();
        assert!(
            matches!(
                name,
                "minecraft:cow" | "minecraft:chicken" | "minecraft:pig" | "minecraft:sheep"
            ),
            "{name}"
        );
        assert!((pos.y + 60.0).abs() < f64::EPSILON, "{name} at {pos:?}");
    }
    // Ticks after the first pass add nothing: each chunk had exactly one.
    let count = creatures.len();
    for _ in 0..5 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    let mobs = state
        .block_changes
        .context
        .entities
        .iter()
        .filter(|entity| {
            matches!(entity.kind, EntityKind::Mob(_)) && is_creature(entity.base.type_id)
        })
        .count();
    assert_eq!(mobs, count);

    state.shutdown();
    let key = ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(0, 0));
    let saved = storage.chunk(key).expect("the origin chunk was saved");
    assert!(saved.inhabited_time() >= aged);
}

/// M11b FX: a stored chunk that never reached vanilla's `SPAWN` status (a vanilla or Paper
/// chunk stored at `light`) gets its creature pass once it is loaded and ready, and is FULL from then
/// on; a FULL chunk loaded from storage never gets one.
#[test]
fn m11b_a_stored_chunk_owing_its_creature_pass_gets_it_once_loaded() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    for pending in [true, false] {
        let (mut state, storage, channel) = pasture();
        for x in -6..=6 {
            for z in -6..=6 {
                let pos = ChunkPos::new(x, z);
                let mut chunk = PastureGenerator.generate(pos, dimension);
                chunk.set_creature_pass_pending(pending);
                chunk.mark_saved();
                storage.script_chunk(
                    ChunkKey::new(LevelId::OVERWORLD, pos),
                    plank_ports::ChunkLoadResult::Loaded(Box::new(chunk)),
                );
            }
        }
        let _client = join(&mut state, &storage, &channel, 1, "Alex");
        for _ in 0..40 {
            state.tick(Instant::now());
            pump(&mut state, &storage, &channel);
        }
        let origin = state.world.chunks.get(ChunkPos::new(0, 0)).unwrap();
        assert!(!origin.creature_pass_pending(), "pending {pending}");
        if pending {
            let creatures = state
                .block_changes
                .context
                .entities
                .iter()
                .filter(|entity| {
                    matches!(entity.kind, EntityKind::Mob(_)) && is_creature(entity.base.type_id)
                })
                .count();
            assert!(
                creatures > 0,
                "no creature was spawned in the stored chunks"
            );
        }
        state.shutdown();
        let key = ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(0, 0));
        if let Some(saved) = storage.chunk(key) {
            assert!(!saved.creature_pass_pending());
        }
    }
}

/// The type and feet position of a mob in its disk form.
fn disk_mob(nbt: &plank_nbt::Compound) -> (String, plank_types::Vec3) {
    let id = nbt.string("id").unwrap_or_default().to_owned();
    let pos = match nbt.list("Pos") {
        Some(
            [
                plank_nbt::Tag::Double(x),
                plank_nbt::Tag::Double(y),
                plank_nbt::Tag::Double(z),
            ],
        ) => plank_types::Vec3::new(*x, *y, *z),
        other => panic!("{id}: no position: {other:?}"),
    };
    (id, pos)
}

/// M11b, R25: pregeneration runs the creature pass itself and stores FULL chunks owing
/// nothing, whose entity records hold the very mobs the runtime pass puts in the same chunks
/// (same seeding: the type, the place and the count per chunk; positions are compared as the
/// runtime mobs stood when first seen, one tick of AI at most after their spawn).
#[test]
fn m11b_pregenerated_chunks_hold_the_runtime_creature_pass() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    // The runtime pass.
    let (mut state, storage, channel) = pasture();
    let _client = join(&mut state, &storage, &channel, 1, "Alex");
    let mut seen: std::collections::BTreeMap<i32, (String, plank_types::Vec3)> =
        std::collections::BTreeMap::new();
    for _ in 0..40 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
        for entity in state.block_changes.context.entities.iter() {
            if matches!(entity.kind, EntityKind::Mob(_)) && is_creature(entity.base.type_id) {
                seen.entry(entity.base.id).or_insert_with(|| {
                    let name = plank_game::entity::types::type_name(entity.base.type_id).unwrap();
                    (name.to_owned(), entity.base.pos)
                });
            }
        }
    }
    state.shutdown();
    let chunk_of = |pos: plank_types::Vec3| {
        #[allow(clippy::cast_possible_truncation)]
        ChunkPos::new((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4)
    };
    // Every chunk within 2 of the origin (its neighbours are loaded, so its pass ran).
    let compared: Vec<ChunkPos> = (-2..=2)
        .flat_map(|x| (-2..=2).map(move |z| ChunkPos::new(x, z)))
        .collect();
    let runtime: Vec<(String, plank_types::Vec3)> = seen
        .into_values()
        .filter(|(_, pos)| compared.contains(&chunk_of(*pos)))
        .collect();
    assert!(!runtime.is_empty(), "the runtime pass spawned nothing");

    // Pregeneration of the same chunks, with the same level facts.
    let inbox = GameInbox::new();
    let pregen_storage = MemoryStorage::new(inbox.io_sink());
    // No backlog: the writes queue until `complete_all` executes them.
    pregen_storage.set_backlog(plank_ports::StorageBacklog::default());
    let request = crate::pregen::PregenRequest {
        level: LevelId::OVERWORLD,
        dimension,
        center: ChunkPos::new(0, 0),
        radius: 2,
        threads: 1,
        max_pending_writes: 10_000,
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        creatures: crate::pregen::PregenLevel::of(&info(), &PastureGenerator),
    };
    let report = crate::pregen::pregenerate(&request, &PastureGenerator, &pregen_storage);
    assert_eq!(report.submitted, 25);
    pregen_storage.complete_all();
    let mut pregenerated = Vec::new();
    for pos in &compared {
        let chunk = pregen_storage
            .chunk(ChunkKey::new(LevelId::OVERWORLD, *pos))
            .expect("pregenerated");
        assert!(!chunk.creature_pass_pending(), "{pos:?} owes its pass");
        pregenerated.extend(chunk.generated_entities().iter().map(disk_mob));
    }
    // The margin was never written.
    assert!(
        pregen_storage
            .chunk(ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(3, 0)))
            .is_none()
    );

    assert_eq!(
        pregenerated.len(),
        runtime.len(),
        "{pregenerated:?}\n{runtime:?}"
    );
    let mut unmatched = runtime.clone();
    for (name, pos) in &pregenerated {
        let found = unmatched.iter().position(|(other, at)| {
            other == name && (at.x - pos.x).abs() < 0.3 && (at.z - pos.z).abs() < 0.3
        });
        match found {
            Some(index) => {
                unmatched.remove(index);
            }
            None => panic!("pregenerated {name} at {pos:?} has no runtime twin in {runtime:?}"),
        }
    }
}

/// The UUID of a disk mob (its four ints).
fn disk_uuid(nbt: &plank_nbt::Compound) -> [i32; 4] {
    match nbt.get("UUID") {
        Some(plank_nbt::Tag::IntArray(parts)) => <[i32; 4]>::try_from(parts.as_slice())
            .unwrap_or_else(|_| {
                panic!(
                    "{}: UUID of {} ints",
                    nbt.string("id").unwrap_or_default(),
                    parts.len()
                )
            }),
        other => panic!(
            "{}: no UUID: {other:?}",
            nbt.string("id").unwrap_or_default()
        ),
    }
}

/// M11d FX: Paper refuses a second entity whose UUID already exists when it loads a world, so
/// no two pregenerated mobs may share one. Pregeneration runs every chunk's pass on its own
/// (and in parallel), so each chunk needs its own entity random: a fixed one repeats the first
/// mob's UUID in every chunk that spawns.
#[test]
fn m11d_pregenerated_entity_uuids_are_unique_across_chunks() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    let inbox = GameInbox::new();
    let storage = MemoryStorage::new(inbox.io_sink());
    storage.set_backlog(plank_ports::StorageBacklog::default());
    let radius: i32 = 6;
    let request = crate::pregen::PregenRequest {
        level: LevelId::OVERWORLD,
        dimension,
        center: ChunkPos::new(0, 0),
        radius: u32::try_from(radius).unwrap(),
        threads: 1,
        max_pending_writes: 10_000,
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        creatures: crate::pregen::PregenLevel::of(&info(), &PastureGenerator),
    };
    crate::pregen::pregenerate(&request, &PastureGenerator, &storage);
    storage.complete_all();
    let mut uuids = std::collections::BTreeSet::new();
    let mut chunks_with_mobs = 0_usize;
    for x in -radius..=radius {
        for z in -radius..=radius {
            let chunk = storage
                .chunk(ChunkKey::new(LevelId::OVERWORLD, ChunkPos::new(x, z)))
                .expect("pregenerated");
            let mobs = chunk.generated_entities();
            if mobs.is_empty() {
                continue;
            }
            chunks_with_mobs += 1;
            for nbt in mobs {
                let uuid = disk_uuid(nbt);
                assert!(
                    uuids.insert(uuid),
                    "duplicate entity UUID {uuid:?} in chunk ({x}, {z})"
                );
            }
        }
    }
    assert!(
        chunks_with_mobs > 1,
        "mobs in {chunks_with_mobs} chunk(s): too few to test UUID uniqueness"
    );
}

/// The creature mobs a server added over `ticks` ticks, each as first seen (type and feet).
fn first_seen_creatures(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    ticks: usize,
) -> Vec<(String, plank_types::Vec3)> {
    let mut seen: std::collections::BTreeMap<i32, (String, plank_types::Vec3)> =
        std::collections::BTreeMap::new();
    for _ in 0..ticks {
        state.tick(Instant::now());
        pump(state, storage, channel);
        for entity in state.block_changes.context.entities.iter() {
            if matches!(entity.kind, EntityKind::Mob(_)) && is_creature(entity.base.type_id) {
                seen.entry(entity.base.id).or_insert_with(|| {
                    let name = plank_game::entity::types::type_name(entity.base.type_id).unwrap();
                    (name.to_owned(), entity.base.pos)
                });
            }
        }
    }
    seen.into_values().collect()
}

/// M11b, R25's exception: a chunk generated at runtime at the edge of the loaded area is saved
/// before its creature pass could run (its neighbours never loaded), so it is stored owing the
/// pass (at `light`, as vanilla stores it). Loaded again by a server whose players reach
/// further, it gets the pass then, with the very creatures the pass puts there anywhere else
/// (pregeneration's, the runtime pass's twin).
#[test]
fn m11b_an_edge_chunk_saved_before_its_pass_completes_on_reload() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let dimension = plank_data::dimension::dimension_type("minecraft:overworld").unwrap();
    // View distance 2: chunks load out to 4, so the ring at 4 never has all its neighbours.
    let (mut state, storage, channel) = pasture_with(2);
    let _client = join(&mut state, &storage, &channel, 1, "Alex");
    for _ in 0..40 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &channel);
    }
    state.shutdown();
    let mut saved = Vec::new();
    let mut pending = Vec::new();
    for x in -6..=6 {
        for z in -6..=6 {
            let pos = ChunkPos::new(x, z);
            if let Some(chunk) = storage.chunk(ChunkKey::new(LevelId::OVERWORLD, pos)) {
                if chunk.creature_pass_pending() {
                    pending.push(pos);
                }
                saved.push((pos, chunk));
            }
        }
    }
    assert!(
        !pending.is_empty(),
        "no edge chunk was saved owing its pass"
    );
    assert!(
        pending.iter().all(|p| p.x.abs().max(p.z.abs()) == 4),
        "only the edge ring owes its pass: {pending:?}"
    );

    // View distance 4 on the same chunks: the old edge ring is inside now.
    let (mut state, storage, channel) = pasture_with(4);
    for (pos, mut chunk) in saved {
        chunk.mark_saved();
        storage.script_chunk(
            ChunkKey::new(LevelId::OVERWORLD, pos),
            plank_ports::ChunkLoadResult::Loaded(Box::new(chunk)),
        );
    }
    let _client = join(&mut state, &storage, &channel, 1, "Alex");
    let reloaded: Vec<(String, plank_types::Vec3)> =
        first_seen_creatures(&mut state, &storage, &channel, 60)
            .into_iter()
            .filter(|(_, pos)| {
                #[allow(clippy::cast_possible_truncation)]
                let chunk = ChunkPos::new((pos.x.floor() as i32) >> 4, (pos.z.floor() as i32) >> 4);
                pending.contains(&chunk)
            })
            .collect();
    for pos in &pending {
        let chunk = state.world.chunks.get(*pos).expect("loaded");
        assert!(
            !chunk.creature_pass_pending(),
            "{pos:?} still owes its pass"
        );
    }
    state.shutdown();

    // The same chunks' pass, as pregeneration runs it.
    let inbox = GameInbox::new();
    let pregen_storage = MemoryStorage::new(inbox.io_sink());
    pregen_storage.set_backlog(plank_ports::StorageBacklog::default());
    let request = crate::pregen::PregenRequest {
        level: LevelId::OVERWORLD,
        dimension,
        center: ChunkPos::new(0, 0),
        radius: 4,
        threads: 1,
        max_pending_writes: 10_000,
        cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        creatures: crate::pregen::PregenLevel::of(&info(), &PastureGenerator),
    };
    crate::pregen::pregenerate(&request, &PastureGenerator, &pregen_storage);
    pregen_storage.complete_all();
    let mut expected = Vec::new();
    for pos in &pending {
        let chunk = pregen_storage
            .chunk(ChunkKey::new(LevelId::OVERWORLD, *pos))
            .expect("pregenerated");
        expected.extend(chunk.generated_entities().iter().map(disk_mob));
    }
    assert!(!expected.is_empty(), "the edge ring's pass places nothing");
    assert_eq!(
        expected.len(),
        reloaded.len(),
        "{expected:?}
{reloaded:?}"
    );
    let mut unmatched = reloaded.clone();
    for (name, pos) in &expected {
        let found = unmatched.iter().position(|(other, at)| {
            other == name && (at.x - pos.x).abs() < 0.3 && (at.z - pos.z).abs() < 0.3
        });
        match found {
            Some(index) => {
                unmatched.remove(index);
            }
            None => panic!("{name} at {pos:?} has no twin after the reload in {reloaded:?}"),
        }
    }
}
