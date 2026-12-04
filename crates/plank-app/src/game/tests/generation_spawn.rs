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
    let inbox = GameInbox::new();
    let storage = Arc::new(MemoryStorage::new(inbox.io_sink()));
    let settings = Arc::new(ServerSettings {
        view_distance: 2,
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
    let GameInbox { tx, rx } = inbox;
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

/// M11b FX: a stored chunk that never reached vanilla's `SPAWN` status (a pregenerated chunk,
/// stored at `light`) gets its creature pass once it is loaded and ready, and is FULL from then
/// on; a FULL chunk loaded from storage never gets one.
#[test]
fn m11b_a_stored_chunk_owing_its_creature_pass_gets_it_once_loaded() {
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
