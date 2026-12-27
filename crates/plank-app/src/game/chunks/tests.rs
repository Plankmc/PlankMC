//! Chunk lifecycle tests on the in-memory storage double (`MemoryStorage`), which completes
//! requests only when a test says so, so every interleaving is deterministic.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use plank_data::dimension::{DimensionType, dimension_type};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::{CollectingSink, MemoryStorage, Request};
use plank_ports::{
    ChunkGenerator, ChunkKey, ChunkLoadResult, IoCompletion, SaveIntent, StorageBacklog,
    StorageErrorKind, WorldStorage,
};
use plank_types::ChunkPos;
use plank_world::{Chunk, ProtoCarry};

use super::*;

mod poi_order;

fn overworld() -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
    dimension_type("minecraft:overworld").unwrap()
}

/// Generates empty chunks (new content, so unsaved); with `villagers`, the chunk at the origin
/// carries one generated villager (a simulated kind since M11e VC).
struct TestGenerator {
    persistent: bool,
    villagers: bool,
}

/// The villager [`TestGenerator`] spawns at the origin.
fn generated_villager() -> Compound {
    Compound::new().with("id", "minecraft:villager").with(
        "Pos",
        Tag::List(vec![Tag::Double(1.5), Tag::Double(64.0), Tag::Double(2.5)]),
    )
}

impl ChunkGenerator for TestGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, 0);
        if self.villagers && pos == ChunkPos::new(0, 0) {
            chunk.set_generated_entities(vec![generated_villager()]);
        }
        chunk
    }

    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        0
    }

    fn persistent(&self) -> bool {
        self.persistent
    }
}

/// A manager wired to `MemoryStorage`, with a tick clock.
struct Harness {
    chunks: ChunkManager,
    storage: MemoryStorage,
    sink: Arc<CollectingSink>,
    generator: TestGenerator,
    now: u64,
}

impl Harness {
    fn new(view_distance: u8, tuning: StorageTuning) -> Self {
        let sink = CollectingSink::new();
        Self {
            chunks: ChunkManager::new(LevelId::OVERWORLD, overworld(), view_distance, &tuning),
            storage: MemoryStorage::new(sink.clone()),
            sink,
            generator: TestGenerator {
                persistent: true,
                villagers: false,
            },
            now: 0,
        }
    }

    fn tick(&mut self) -> ChunkTickStats {
        self.now += 1;
        let ctx = ChunkCtx {
            storage: &self.storage,
            generator: &self.generator,
            game_time: i64::try_from(self.now).unwrap(),
            entities: None,
        };
        self.chunks.tick(self.now, &ctx)
    }

    fn save_all(&mut self) -> usize {
        let ctx = ChunkCtx {
            storage: &self.storage,
            generator: &self.generator,
            game_time: i64::try_from(self.now).unwrap(),
            entities: None,
        };
        self.chunks.save_all(&ctx)
    }

    /// Delivers the completions storage produced so far, like the game loop does between
    /// ticks.
    fn deliver(&mut self) {
        for completion in self.sink.drain() {
            self.deliver_one(completion);
        }
    }

    /// Delivers one completion, like the game loop does between ticks.
    fn deliver_one(&mut self, completion: IoCompletion) {
        match completion {
            IoCompletion::ChunkLoaded {
                key, result, poi, ..
            } => {
                let entities = plank_ports::EntityLoadResult::Missing;
                self.chunks
                    .on_loaded_with_records(key.pos, result, entities, poi, self.now, true);
            }
            IoCompletion::ChunkSaveFailed {
                key,
                request,
                error,
            } => {
                self.chunks.on_save_failed(key.pos, request, &error);
            }
            IoCompletion::EntitySaveFailed {
                key,
                request,
                error,
            } => {
                self.chunks.on_entity_save_failed(key.pos, request, &error);
            }
            IoCompletion::PoiSaveFailed {
                key,
                request,
                error,
            } => {
                self.chunks.on_poi_save_failed(key.pos, request, &error);
            }
            IoCompletion::ChunkGenerated {
                key,
                request,
                chunk,
            } => {
                self.chunks.on_generated(key.pos, request, chunk, self.now);
            }
            IoCompletion::RetrogenUpscaled {
                key,
                request,
                values,
            } => {
                self.chunks
                    .on_retrogen_upscaled(key.pos, request, values, self.now);
            }
            _ => {}
        }
    }

    /// Runs every queued storage request and delivers the completions.
    fn complete_all(&mut self) {
        self.storage.complete_all();
        self.deliver();
    }

    /// Ticks (completing storage after each tick) until nothing is in flight or generating.
    fn settle(&mut self) {
        for _ in 0..1000 {
            self.tick();
            self.complete_all();
            let busy = self.chunks.holders.values().any(|h| {
                matches!(
                    h.state,
                    HolderState::Queued
                        | HolderState::Loading { .. }
                        | HolderState::Generating { .. }
                )
            });
            if !busy {
                return;
            }
        }
        let stuck: Vec<(ChunkPos, String)> = self
            .chunks
            .holders
            .iter()
            .filter(|(_, holder)| !matches!(holder.state, HolderState::Ready { .. }))
            .map(|(pos, holder)| {
                let name = match &holder.state {
                    HolderState::Queued => "queued",
                    HolderState::Loading { .. } => "loading",
                    HolderState::Generating {
                        retrogen: Some(_), ..
                    } => "generating retrogen",
                    HolderState::Generating { .. } => "generating",
                    HolderState::GenerationPending {
                        retrogen: Some(_), ..
                    } => "pending retrogen",
                    HolderState::GenerationPending { .. } => "pending",
                    HolderState::Ready { .. } => "ready",
                };
                (*pos, name.to_owned())
            })
            .collect();
        panic!("the lifecycle did not settle: {stuck:?}");
    }

    fn loads(&self) -> Vec<ChunkPos> {
        self.storage
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::LoadChunk(key) => Some(key.pos),
                _ => None,
            })
            .collect()
    }

    fn saves(&self) -> Vec<(ChunkPos, SaveIntent)> {
        self.storage
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::SaveChunk(key, intent) => Some((key.pos, intent)),
                _ => None,
            })
            .collect()
    }

    fn ready(&self, pos: ChunkPos) -> (Persistence, SaveIntent) {
        match self.chunks.state(pos) {
            Some(HolderState::Ready {
                persistence,
                intent,
                ..
            }) => (*persistence, *intent),
            other => panic!("{pos} is not ready: {other:?}"),
        }
    }
}

/// Ticks the harness with `generator` instead of its own: the retrogen tests need a
/// generator whose biomes step reads the stored noise.
fn tick_with(h: &mut Harness, generator: &dyn ChunkGenerator) {
    h.now += 1;
    let now = h.now;
    let ctx = ChunkCtx {
        storage: &h.storage,
        generator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    };
    h.chunks.tick(now, &ctx);
}

/// [`Harness::settle`] with another generator.
fn settle_with(h: &mut Harness, generator: &dyn ChunkGenerator) {
    for _ in 0..1000 {
        tick_with(h, generator);
        h.complete_all();
        // The generation workers run in their own threads.
        std::thread::sleep(std::time::Duration::from_millis(1));
        let busy = h.chunks.holders.values().any(|holder| {
            matches!(
                holder.state,
                HolderState::Queued | HolderState::Loading { .. } | HolderState::Generating { .. }
            )
        });
        if !busy {
            return;
        }
    }
    panic!("the lifecycle did not settle");
}

fn square(center: ChunkPos, radius: i32) -> Vec<ChunkPos> {
    (center.x - radius..=center.x + radius)
        .flat_map(|x| (center.z - radius..=center.z + radius).map(move |z| ChunkPos::new(x, z)))
        .collect()
}

fn distance_key(center: ChunkPos, p: ChunkPos) -> (i64, i32, i32) {
    let dx = i64::from(p.x - center.x);
    let dz = i64::from(p.z - center.z);
    (dx * dx + dz * dz, p.x, p.z)
}

/// No per-player load cap and no generation budget, so a vd-2 square (81 chunks) loads in
/// one tick and generates in the next.
fn unthrottled() -> StorageTuning {
    StorageTuning {
        max_concurrent_loads_per_player: 10_000,
        max_generations_per_tick: 10_000,
        ..StorageTuning::default()
    }
}

fn key(pos: ChunkPos) -> ChunkKey {
    ChunkKey::overworld(pos)
}

fn stored_chunk(pos: ChunkPos) -> Box<Chunk> {
    let mut chunk = Chunk::empty(pos, overworld(), 0);
    chunk.mark_saved();
    Box::new(chunk)
}

// ---------------------------------------------------------------------------------------------
// Loads (R70, R73)
// ---------------------------------------------------------------------------------------------

#[test]
fn a_vd10_join_loads_625_chunks_nearest_first_under_the_player_cap() {
    let mut h = Harness::new(10, StorageTuning::default());
    let center = ChunkPos::new(3, -2);
    h.chunks.add_player(1, center, h.now);
    assert_eq!(h.chunks.loaded_count(), 625);

    let stats = h.tick();
    assert_eq!(stats.loads_issued, 105);
    assert_eq!(h.chunks.player_in_flight(1), Some(105));
    assert_eq!(h.chunks.in_flight(), 105);
    // Nothing more while all 105 are in flight.
    assert_eq!(h.tick().loads_issued, 0);

    // The first 105 are exactly the nearest by (d², x, z).
    let mut expected = square(center, 12);
    expected.sort_by_key(|p| distance_key(center, *p));
    assert_eq!(h.loads(), expected[..105]);

    // Completing and ticking issues the rest, never more than 105 in flight.
    for _ in 0..100 {
        h.complete_all();
        h.tick();
        assert!(h.chunks.player_in_flight(1).unwrap() <= 105);
        if h.loads().len() == 625 {
            break;
        }
    }
    let loads = h.loads();
    assert_eq!(loads.len(), 625);
    // Nearest first over the whole join, and each position exactly once.
    assert_eq!(loads, expected);
    h.settle();
    assert_eq!(h.chunks.in_flight(), 0);
    assert!(
        square(center, 12)
            .iter()
            .all(|p| h.chunks.get(*p).is_some())
    );
}

#[test]
fn loads_are_capped_globally_and_shared_round_robin() {
    let mut h = Harness::new(10, StorageTuning::default());
    // Six players far apart: 6 × 105 = 630 wanted, 512 allowed overall.
    for id in 0..6_u64 {
        let x = i32::try_from(id).unwrap() * 100;
        h.chunks.add_player(id, ChunkPos::new(x, 0), h.now);
    }
    assert_eq!(h.tick().loads_issued, 512);
    assert_eq!(h.chunks.in_flight(), 512);
    let per_player: Vec<usize> = (0..6)
        .map(|id| h.chunks.player_in_flight(id).unwrap())
        .collect();
    assert!(per_player.iter().all(|n| *n <= 105), "{per_player:?}");
    // Round-robin: nobody is starved (512 / 6 = 85.3).
    assert!(per_player.iter().all(|n| *n >= 85), "{per_player:?}");
    assert_eq!(h.tick().loads_issued, 0);
}

#[test]
fn overlapping_players_never_load_a_position_twice() {
    let mut h = Harness::new(4, StorageTuning::default());
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.chunks.add_player(2, ChunkPos::new(2, 1), h.now);
    h.settle();
    let loads = h.loads();
    let unique: BTreeSet<ChunkPos> = loads.iter().copied().collect();
    assert_eq!(unique.len(), loads.len());
    let union: BTreeSet<ChunkPos> = square(ChunkPos::new(0, 0), 6)
        .into_iter()
        .chain(square(ChunkPos::new(2, 1), 6))
        .collect();
    assert_eq!(unique, union);
}

// ---------------------------------------------------------------------------------------------
// R78: what each load result becomes
// ---------------------------------------------------------------------------------------------

fn carry() -> ProtoCarry {
    let mut structures = Compound::new();
    structures.insert("starts", Tag::Compound(Compound::new()));
    let mut keep = Compound::new();
    keep.insert("structures", Tag::Compound(structures));
    ProtoCarry {
        status: "minecraft:structure_starts".to_owned(),
        inhabited_time: 77,
        keep,
    }
}

/// Scripts the five load results on (0..5, 0) and settles a vd-2 player at the origin.
fn r78_harness(persistent: bool) -> Harness {
    let mut h = Harness::new(2, StorageTuning::default());
    h.generator.persistent = persistent;
    h.storage.script_chunk(
        key(ChunkPos::new(0, 0)),
        ChunkLoadResult::Loaded(stored_chunk(ChunkPos::new(0, 0))),
    );
    h.storage
        .script_chunk(key(ChunkPos::new(1, 0)), ChunkLoadResult::Missing);
    h.storage.script_chunk(
        key(ChunkPos::new(2, 0)),
        ChunkLoadResult::NotFull(Box::new(carry())),
    );
    h.storage.script_chunk(
        key(ChunkPos::new(3, 0)),
        ChunkLoadResult::Refused {
            data_version: Some(4903),
        },
    );
    h.storage.script_chunk(
        key(ChunkPos::new(4, 0)),
        ChunkLoadResult::Corrupt {
            reason: "I/O: denied".to_owned(),
        },
    );
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.settle();
    h
}

#[test]
fn r78_with_a_persistent_generator() {
    let mut h = r78_harness(true);
    let p = |x| ChunkPos::new(x, 0);
    assert_eq!(h.ready(p(0)), (Persistence::Persistent, SaveIntent::Update));
    assert!(!h.chunks.get(p(0)).unwrap().is_unsaved());
    assert_eq!(h.ready(p(1)), (Persistence::Persistent, SaveIntent::Update));
    assert!(h.chunks.get(p(1)).unwrap().is_unsaved());
    assert_eq!(
        h.ready(p(2)),
        (Persistence::Persistent, SaveIntent::ReplaceProto)
    );
    let replaced = h.chunks.get(p(2)).unwrap();
    assert_eq!(replaced.inhabited_time(), 77);
    assert!(replaced.carried().root().contains_key("structures"));
    assert_eq!(
        h.ready(p(3)),
        (
            Persistence::Volatile(VolatileReason::Refused),
            SaveIntent::Update
        )
    );
    assert_eq!(
        h.ready(p(4)),
        (
            Persistence::Volatile(VolatileReason::Corrupt),
            SaveIntent::Update
        )
    );

    // Leaving saves exactly the generated chunks, with their intents: the stored (clean)
    // chunk and the volatile ones are not written.
    h.storage.clear_requests();
    h.chunks.remove_player(1, h.now);
    for _ in 0..=200 {
        h.tick();
    }
    let saves: HashMap<ChunkPos, SaveIntent> = h.saves().into_iter().collect();
    assert_eq!(saves.get(&p(1)), Some(&SaveIntent::Update));
    assert_eq!(saves.get(&p(2)), Some(&SaveIntent::ReplaceProto));
    for x in [0, 3, 4] {
        assert!(!saves.contains_key(&p(x)), "{x} must not be saved");
    }
    // Every other position of the 9×9 square was generated and is saved too.
    assert_eq!(saves.len(), 81 - 3);
    assert_eq!(h.chunks.loaded_count(), 0);
}

#[test]
fn r78_with_a_generator_that_cannot_reproduce_the_world() {
    let mut h = r78_harness(false);
    let p = |x| ChunkPos::new(x, 0);
    // A stored FULL chunk stays persistent: it is the world's own data.
    assert_eq!(h.ready(p(0)), (Persistence::Persistent, SaveIntent::Update));
    let not_reproducible = Persistence::Volatile(VolatileReason::NotReproducible);
    assert_eq!(h.ready(p(1)).0, not_reproducible);
    assert_eq!(h.ready(p(2)).0, not_reproducible);
    assert_eq!(
        h.ready(p(3)).0,
        Persistence::Volatile(VolatileReason::Refused)
    );
    assert_eq!(
        h.ready(p(4)).0,
        Persistence::Volatile(VolatileReason::Corrupt)
    );

    h.chunks.remove_player(1, h.now);
    for _ in 0..=200 {
        h.tick();
    }
    assert!(
        h.saves().is_empty(),
        "nothing may be saved: {:?}",
        h.saves()
    );
    assert_eq!(h.save_all(), 0);
}

// ---------------------------------------------------------------------------------------------
// Unloading (R74)
// ---------------------------------------------------------------------------------------------

#[test]
fn moving_away_unloads_at_plus_200_paced_with_one_save_per_dirty_chunk() {
    let mut h = Harness::new(10, StorageTuning::default());
    let old_center = ChunkPos::new(0, 0);
    h.chunks.add_player(1, old_center, h.now);
    h.settle();
    let old = square(old_center, 12);
    assert!(old.iter().all(|p| h.chunks.get(*p).unwrap().is_unsaved()));
    h.storage.clear_requests();

    let moved_at = h.now;
    h.chunks.move_player(1, ChunkPos::new(30, 0), moved_at);
    let mut unloaded_per_tick = Vec::new();
    while h.now < moved_at + 199 {
        let stats = h.tick();
        h.complete_all();
        assert_eq!(stats.unloaded, 0, "tick {}", h.now - moved_at);
    }
    // Exactly +200: 625 due → max(50, round(31.25)) = 50 per tick.
    loop {
        let stats = h.tick();
        h.complete_all();
        if stats.unloaded == 0 {
            break;
        }
        assert_eq!(stats.saved_on_unload, stats.unloaded);
        unloaded_per_tick.push(stats.unloaded);
    }
    assert_eq!(unloaded_per_tick[0], 50);
    assert_eq!(unloaded_per_tick.iter().sum::<u32>(), 625);
    assert_eq!(unloaded_per_tick.len(), 13);

    let old_saves: Vec<ChunkPos> = h
        .saves()
        .into_iter()
        .map(|(pos, intent)| {
            assert_eq!(intent, SaveIntent::Update);
            pos
        })
        .filter(|pos| old.contains(pos))
        .collect();
    let unique: BTreeSet<ChunkPos> = old_saves.iter().copied().collect();
    assert_eq!(old_saves.len(), 625, "one save per dirty chunk");
    assert_eq!(unique.len(), 625);
    // No holder is left behind; only the new square is loaded.
    assert!(old.iter().all(|p| h.chunks.state(*p).is_none()));
    assert_eq!(h.chunks.loaded_count(), 625);
}

#[test]
fn the_unload_fraction_applies_above_the_minimum() {
    let tuning = StorageTuning {
        min_chunk_unloads_per_tick: 10,
        chunk_unload_fraction: 0.5,
        ..StorageTuning::default()
    };
    let mut h = Harness::new(2, tuning);
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.settle();
    h.chunks.remove_player(1, h.now);
    let mut per_tick = Vec::new();
    for _ in 0..210 {
        let unloaded = h.tick().unloaded;
        if unloaded > 0 {
            per_tick.push(unloaded);
        }
    }
    // 81 due → round(40.5) = 41 (half away from zero), then 40 due → 20, 20 → 10, 10 → 10.
    assert_eq!(per_tick, [41, 20, 10, 10]);
}

#[test]
fn coming_back_cancels_the_unload() {
    let mut h = Harness::new(2, StorageTuning::default());
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.settle();
    h.storage.clear_requests();
    h.chunks.move_player(1, ChunkPos::new(30, 0), h.now);
    for _ in 0..100 {
        h.tick();
        h.complete_all();
    }
    h.chunks.move_player(1, ChunkPos::new(0, 0), h.now);
    for _ in 0..300 {
        h.tick();
        h.complete_all();
    }
    // The original square never unloaded: no save of it, every chunk still loaded.
    let original = square(ChunkPos::new(0, 0), 4);
    assert!(h.saves().iter().all(|(pos, _)| !original.contains(pos)));
    assert!(original.iter().all(|p| h.chunks.get(*p).is_some()));
    // The square visited for 100 ticks did unload (and was saved), 200 ticks after leaving.
    assert_eq!(h.saves().len(), 81);
    assert_eq!(h.chunks.loaded_count(), 81);
}

#[test]
fn leaving_and_re_entering_while_loading_issues_one_load() {
    let tuning = StorageTuning {
        chunk_unload_delay_ticks: 0,
        ..unthrottled()
    };
    let mut h = Harness::new(2, tuning);
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    assert_eq!(h.tick().loads_issued, 81);

    h.chunks.remove_player(1, h.now);
    // The unloads run (50 per tick): every holder is Loading, so it is doomed.
    h.tick();
    h.tick();
    assert!(
        h.chunks
            .holders
            .values()
            .all(|holder| holder.state == HolderState::Loading { doomed: true })
    );
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    assert!(
        h.chunks
            .holders
            .values()
            .all(|holder| holder.state == HolderState::Loading { doomed: false })
    );
    assert_eq!(h.tick().loads_issued, 0);

    h.complete_all();
    h.settle();
    assert_eq!(h.loads().len(), 81, "exactly one load per position");
    assert_eq!(h.chunks.in_flight(), 0);
    assert_eq!(h.chunks.player_in_flight(1), Some(0));
    assert_eq!(h.chunks.loaded_count(), 81);
    assert!(h.chunks.holders.values().all(ChunkHolder::is_ready));
}

#[test]
fn a_doomed_completion_removes_the_holder() {
    let tuning = StorageTuning {
        chunk_unload_delay_ticks: 0,
        ..unthrottled()
    };
    let mut h = Harness::new(2, tuning);
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.tick();
    h.chunks.remove_player(1, h.now);
    h.tick();
    h.tick();
    assert!(
        h.chunks
            .holders
            .values()
            .all(|holder| holder.state == HolderState::Loading { doomed: true })
    );
    assert_eq!(h.chunks.loaded_count(), 81);
    assert_eq!(h.chunks.in_flight(), 81);
    h.complete_all();
    assert_eq!(h.chunks.loaded_count(), 0);
    assert_eq!(h.chunks.in_flight(), 0);
    // Nothing was generated or saved for the dropped results.
    assert_eq!(h.tick(), ChunkTickStats::default());
    assert!(h.saves().is_empty());
}

#[test]
fn completions_of_a_player_who_left_still_free_the_global_budget() {
    let mut h = Harness::new(10, StorageTuning::default());
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.tick();
    h.chunks.remove_player(1, h.now);
    assert_eq!(h.chunks.in_flight(), 105);
    h.complete_all();
    assert_eq!(h.chunks.in_flight(), 0);
}

// ---------------------------------------------------------------------------------------------
// Autosave (R75)
// ---------------------------------------------------------------------------------------------

#[test]
fn autosave_is_due_at_ready_plus_period_capped_and_paused_by_backlog() {
    let mut h = Harness::new(2, unthrottled());
    // 20 positions are stored (clean), the other 61 are generated (dirty).
    let all = square(ChunkPos::new(0, 0), 4);
    for pos in all.iter().take(20) {
        h.storage
            .script_chunk(key(*pos), ChunkLoadResult::Loaded(stored_chunk(*pos)));
    }
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.tick();
    h.complete_all(); // the stored chunks become Ready now (tick `loaded_at`)
    let loaded_at = h.now;
    assert_eq!(h.tick().generated, 61); // generated at `loaded_at + 1`
    h.storage.clear_requests();

    while h.now < loaded_at + 6000 {
        assert_eq!(h.tick().autosaved, 0);
    }
    // The clean chunks were due at +6000: their timers were reset without counting.
    assert!(h.saves().is_empty());

    // The generated chunks are due at the next tick, but storage is backed up.
    h.storage.set_backlog(StorageBacklog {
        writes: 2049,
        ..StorageBacklog::default()
    });
    assert_eq!(h.tick().autosaved, 0);
    assert!(h.saves().is_empty());
    h.storage.clear_backlog();
    let counts: Vec<u32> = (0..4).map(|_| h.tick().autosaved).collect();
    assert_eq!(counts, [24, 24, 13, 0]);
    let saves = h.saves();
    assert_eq!(saves.len(), 61);
    assert!(
        saves
            .iter()
            .all(|(_, intent)| *intent == SaveIntent::Update)
    );
    // The held copies are clean now; nothing more until the next period.
    assert!(all.iter().all(|p| !h.chunks.get(*p).unwrap().is_unsaved()));
    for _ in 0..100 {
        assert_eq!(h.tick().autosaved, 0);
    }
}

// ---------------------------------------------------------------------------------------------
// Sending, shutdown save, save failures
// ---------------------------------------------------------------------------------------------

/// Runs the lighting step until the queue is empty.
fn light_all(h: &mut Harness) {
    while h.chunks.run_lighting() > 0 {}
}

#[test]
fn a_chunk_is_sendable_only_with_all_nine_ready() {
    let mut h = Harness::new(2, unthrottled());
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.tick();
    let held = ChunkPos::new(1, 1);
    for pos in square(ChunkPos::new(0, 0), 4) {
        if pos != held {
            h.chunks
                .on_loaded(pos, ChunkLoadResult::Loaded(stored_chunk(pos)), h.now);
        }
    }
    assert!(h.chunks.get(ChunkPos::new(0, 0)).is_some());
    // Ready is not enough (M8 D34): nothing is sendable before the lighting step.
    assert!(!h.chunks.is_sendable(ChunkPos::new(-1, -1)));
    light_all(&mut h);
    // (0, 0), (1, 0), (2, 2) all have (1, 1) as a neighbour (or are it).
    for pos in [(0, 0), (1, 0), (2, 2), (1, 1)] {
        assert!(
            !h.chunks.is_sendable(ChunkPos::new(pos.0, pos.1)),
            "{pos:?}"
        );
    }
    assert!(h.chunks.is_sendable(ChunkPos::new(-1, -1)));
    // The edge of the loaded square has unloaded neighbours.
    assert!(!h.chunks.is_sendable(ChunkPos::new(4, 0)));

    h.chunks
        .on_loaded(held, ChunkLoadResult::Loaded(stored_chunk(held)), h.now);
    assert!(!h.chunks.is_sendable(ChunkPos::new(1, 1)), "not lit yet");
    light_all(&mut h);
    for pos in [(0, 0), (1, 0), (2, 2), (1, 1), (3, 3)] {
        assert!(h.chunks.is_sendable(ChunkPos::new(pos.0, pos.1)), "{pos:?}");
    }
}

#[test]
fn post_processing_is_due_once_when_the_nine_chunks_are_lit() {
    let mut h = Harness::new(2, unthrottled());
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.tick();
    let held = ChunkPos::new(1, 1);
    for pos in square(ChunkPos::new(0, 0), 4) {
        if pos != held {
            h.chunks
                .on_loaded(pos, ChunkLoadResult::Loaded(stored_chunk(pos)), h.now);
        }
    }
    light_all(&mut h);
    let transitions = h.chunks.take_transitions();
    let first = h.chunks.take_post_process_due(&transitions);
    // The nine around the held chunk wait for it; the others are due, in packed-key order.
    assert!(first.contains(&ChunkPos::new(-1, -1)));
    assert!(first.contains(&ChunkPos::new(-3, 0)));
    for dx in -1..=1 {
        for dz in -1..=1 {
            let near = ChunkPos::new(held.x + dx, held.z + dz);
            assert!(!first.contains(&near), "{near:?} waits for {held:?}");
        }
    }
    assert!(
        !first.contains(&ChunkPos::new(4, 4)),
        "the edge has unloaded neighbours"
    );
    let keys: Vec<i64> = first.iter().map(|p| p.pack()).collect();
    assert!(keys.windows(2).all(|w| w[0] < w[1]), "ascending");

    // Nothing is due twice.
    assert!(h.chunks.take_post_process_due(&transitions).is_empty());

    h.chunks
        .on_loaded(held, ChunkLoadResult::Loaded(stored_chunk(held)), h.now);
    light_all(&mut h);
    let transitions = h.chunks.take_transitions();
    let second = h.chunks.take_post_process_due(&transitions);
    let mut expected: Vec<ChunkPos> = (-1..=1)
        .flat_map(|dx| (-1..=1).map(move |dz| ChunkPos::new(held.x + dx, held.z + dz)))
        .collect();
    expected.sort_unstable_by_key(|p| p.pack());
    assert_eq!(second, expected);
}

#[test]
fn the_lighting_step_lights_ready_chunks_within_its_budget() {
    let mut h = Harness::new(2, unthrottled());
    h.chunks
        .set_light_settings(crate::game::light::LightSettings {
            chunks_per_tick: 10,
            write_trusted: false,
        });
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.tick();
    h.complete_all();
    // 81 chunks became Ready; each tick lights at most 10, first Ready first.
    let lit: Vec<u32> = (0..10).map(|_| h.tick().lit).collect();
    assert_eq!(lit, [10, 10, 10, 10, 10, 10, 10, 10, 1, 0]);
    assert!(h.chunks.is_lit(ChunkPos::new(0, 0)));
    assert!(h.chunks.is_sendable(ChunkPos::new(3, 3)));
    // The outer ring of the loaded square is lit too, but has unloaded neighbours.
    assert!(h.chunks.is_lit(ChunkPos::new(4, 4)));
    assert!(!h.chunks.is_sendable(ChunkPos::new(4, 4)));
}

/// M11b CG: the creature pass is due once, when a generated chunk is lit, and never for a
/// chunk loaded from storage.
#[test]
fn m11b_generation_spawn_is_due_once_and_only_for_generated_chunks() {
    let mut h = Harness::new(2, StorageTuning::default());
    let generated = ChunkPos::new(0, 0);
    let loaded = ChunkPos::new(1, 0);
    h.storage
        .script_chunk(key(loaded), ChunkLoadResult::Loaded(stored_chunk(loaded)));
    h.chunks.add_player(1, generated, h.now);
    h.settle();
    assert!(h.chunks.is_lit(generated));
    assert!(h.chunks.is_lit(loaded));
    assert!(h.chunks.take_generation_spawn(generated));
    assert!(!h.chunks.take_generation_spawn(generated));
    assert!(!h.chunks.take_generation_spawn(loaded));
}

#[test]
fn generated_entities_join_the_slot_and_are_saved_once() {
    let mut h = Harness::new(2, StorageTuning::default());
    h.generator.villagers = true;
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.settle();
    let origin = ChunkPos::new(0, 0);
    // The villager's codec is live (M11e VC): the generated compound decodes into a record,
    // so nothing stays opaque in the slot (the record waits in the item store).
    assert!(matches!(
        plank_game::entity::nbt::decode(&generated_villager()),
        plank_game::entity::nbt::Decoded::Record(_)
    ));
    let slot = h.chunks.holders[&origin].entities.as_ref().unwrap();
    assert!(
        slot.opaque.is_empty(),
        "no opaque entity expected: {:?}",
        slot.opaque
    );
    assert!(
        slot.generated_unsaved,
        "the generated entity waits to be saved"
    );
    assert!(
        matches!(h.chunks.state(origin), Some(HolderState::Ready { chunk, .. })
        if chunk.generated_entities().is_empty())
    );
    h.storage.clear_requests();

    h.save_all();
    let entity_saves: Vec<(ChunkPos, usize)> = h
        .storage
        .requests()
        .into_iter()
        .filter_map(|r| match r {
            Request::SaveEntities(key, count) => Some((key.pos, count)),
            _ => None,
        })
        .collect();
    assert_eq!(entity_saves, [(origin, 1)]);
    // Nothing changed since: the next save leaves the slot alone.
    h.storage.clear_requests();
    h.save_all();
    assert!(
        !h.storage
            .requests()
            .iter()
            .any(|r| matches!(r, Request::SaveEntities(..)))
    );
}

/// Storage may still hold the generated entities with the chunk's terrain save, so it hears
/// that they are gone even when the slot was never saved with them.
#[test]
fn generated_entities_gone_before_the_first_save_clear_the_slot_once() {
    let mut h = Harness::new(2, StorageTuning::default());
    h.generator.villagers = true;
    let origin = ChunkPos::new(0, 0);
    h.chunks.add_player(1, origin, h.now);
    h.settle();
    // The entity phase takes the record, and nothing brings it back to the chunk.
    assert_eq!(h.chunks.items.take_arrivals().len(), 1);
    let entity_saves = |h: &Harness| -> Vec<(ChunkPos, usize)> {
        h.storage
            .requests()
            .into_iter()
            .filter_map(|r| match r {
                Request::SaveEntities(key, count) => Some((key.pos, count)),
                _ => None,
            })
            .collect()
    };
    h.storage.clear_requests();
    h.save_all();
    assert_eq!(entity_saves(&h), [(origin, 0)]);
    h.storage.clear_requests();
    h.save_all();
    assert_eq!(entity_saves(&h), []);
}

#[test]
fn save_all_saves_each_dirty_persistent_chunk_once() {
    let mut h = Harness::new(2, StorageTuning::default());
    let clean = ChunkPos::new(0, 0);
    let refused = ChunkPos::new(1, 0);
    h.storage
        .script_chunk(key(clean), ChunkLoadResult::Loaded(stored_chunk(clean)));
    h.storage.script_chunk(
        key(refused),
        ChunkLoadResult::Refused { data_version: None },
    );
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.settle();
    h.storage.clear_requests();

    assert_eq!(h.save_all(), 79);
    let saves = h.saves();
    let unique: BTreeSet<ChunkPos> = saves.iter().map(|(pos, _)| *pos).collect();
    assert_eq!(saves.len(), 79);
    assert_eq!(unique.len(), 79);
    assert!(!unique.contains(&clean) && !unique.contains(&refused));
    assert_eq!(h.save_all(), 0);
    assert_eq!(h.saves().len(), 79);
}

/// A settled vd-2 harness with a 10-tick autosave period: the first autosave of the generated
/// chunks happens within the next ticks.
fn autosaving_harness() -> Harness {
    let tuning = StorageTuning {
        autosave_period_ticks: 10,
        max_autosave_chunks_per_tick: 100,
        ..unthrottled()
    };
    let mut h = Harness::new(2, tuning);
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.settle();
    h.storage.clear_requests();
    h
}

/// Ticks until the autosave hands chunks to storage, then completes them.
fn autosave_once(h: &mut Harness) -> u32 {
    for _ in 0..20 {
        let saved = h.tick().autosaved;
        if saved > 0 {
            h.complete_all();
            return saved;
        }
    }
    panic!("no autosave happened");
}

#[test]
fn an_io_save_failure_makes_the_chunk_dirty_again() {
    let mut h = autosaving_harness();
    h.storage.fail_saves(Some(StorageErrorKind::Io));
    assert_eq!(autosave_once(&mut h), 81);
    let pos = ChunkPos::new(0, 0);
    assert!(h.chunks.get(pos).unwrap().is_unsaved());
    assert_eq!(h.ready(pos).0, Persistence::Persistent);
    // The next autosave writes it again.
    h.storage.fail_saves(None);
    h.storage.clear_requests();
    assert_eq!(autosave_once(&mut h), 81);
    assert!(!h.chunks.get(pos).unwrap().is_unsaved());
}

#[test]
fn a_refused_save_makes_the_chunk_volatile() {
    let mut h = autosaving_harness();
    h.storage.fail_saves(Some(StorageErrorKind::Refused));
    autosave_once(&mut h);
    assert_eq!(
        h.ready(ChunkPos::new(0, 0)).0,
        Persistence::Volatile(VolatileReason::SaveRefused)
    );
}

#[test]
fn a_too_large_chunk_is_tried_again_only_when_it_leaves() {
    let mut h = autosaving_harness();
    h.storage.fail_saves(Some(StorageErrorKind::TooLarge));
    autosave_once(&mut h);
    let pos = ChunkPos::new(0, 0);
    assert_eq!(
        h.ready(pos).0,
        Persistence::Volatile(VolatileReason::SaveTooLarge)
    );
    h.storage.fail_saves(None);
    h.storage.clear_requests();
    // Even after new edits (re-dirtied by hand here), autosave skips it.
    for holder in h.chunks.holders.values_mut() {
        if let HolderState::Ready { chunk, .. } = &mut holder.state {
            chunk.mark_unsaved();
        }
    }
    for _ in 0..50 {
        h.tick();
    }
    assert!(h.saves().is_empty(), "{:?}", h.saves());
    // The unload tries once, and nothing is left to try again.
    let loaded = h.chunks.loaded_count();
    h.chunks.remove_player(1, h.now);
    for _ in 0..=200 {
        h.tick();
    }
    assert_eq!(h.saves().len(), loaded, "{:?}", h.saves());
    assert_eq!(h.chunks.loaded_count(), 0);
    assert_eq!(h.save_all(), 0);
}

/// Nothing older is stored after such a failure, so the chunk is saved when it leaves although
/// it did not change since.
#[test]
fn an_unchanged_chunk_whose_save_failed_is_tried_when_it_leaves() {
    for kind in [StorageErrorKind::TooLarge, StorageErrorKind::Encode] {
        let mut h = autosaving_harness();
        h.storage.fail_saves(Some(kind));
        autosave_once(&mut h);
        h.storage.fail_saves(None);
        h.storage.clear_requests();
        let loaded = h.chunks.loaded_count();
        h.chunks.remove_player(1, h.now);
        for _ in 0..=200 {
            h.tick();
        }
        assert_eq!(h.saves().len(), loaded, "{kind:?}: {:?}", h.saves());
        assert_eq!(h.chunks.loaded_count(), 0);
    }
}

#[test]
fn a_shutdown_save_failure_is_ignored() {
    let mut h = autosaving_harness();
    h.storage.fail_saves(Some(StorageErrorKind::Shutdown));
    autosave_once(&mut h);
    let pos = ChunkPos::new(0, 0);
    assert_eq!(h.ready(pos).0, Persistence::Persistent);
    assert!(!h.chunks.get(pos).unwrap().is_unsaved());
}

// ---------------------------------------------------------------------------------------------
// Tick lists and saving (Paper's rule)
// ---------------------------------------------------------------------------------------------

fn queued_tick(x: i32, trigger: i64) -> plank_world::ScheduledTick {
    plank_world::ScheduledTick {
        kind: 37,
        pos: plank_types::BlockPos::new(x, -60, 0),
        trigger_tick: trigger,
        priority: 0,
        sub_tick_order: 0,
        flowing: false,
    }
}

/// A stored chunk with one pending block tick (as loaded).
fn stored_with_ticks(pos: ChunkPos) -> Box<Chunk> {
    let mut chunk = stored_chunk(pos);
    chunk.scheduled_ticks_mut().blocks =
        plank_world::TickList::from_saved(vec![plank_world::SavedTick {
            kind: 37,
            pos: plank_types::BlockPos::new(pos.min_block_x(), -60, pos.min_block_z()),
            delay: 5,
            priority: 0,
            flowing: false,
        }]);
    chunk
}

impl Harness {
    /// `/save-all` at game time `game_time`; returns the chunks handed to storage.
    fn save_dirty_at(&mut self, game_time: i64) -> BTreeSet<ChunkPos> {
        self.storage.clear_requests();
        let ctx = ChunkCtx {
            storage: &self.storage,
            generator: &self.generator,
            game_time,
            entities: None,
        };
        self.chunks.save_dirty(&ctx);
        self.saves().into_iter().map(|(pos, _)| pos).collect()
    }

    /// A settled vd-2 harness whose chunks at `stored` load with one pending tick each, all
    /// saved at the returned game time.
    fn with_stored_ticks(stored: &[ChunkPos]) -> (Self, i64) {
        let mut h = Self::new(2, StorageTuning::default());
        for &pos in stored {
            h.storage
                .script_chunk(key(pos), ChunkLoadResult::Loaded(stored_with_ticks(pos)));
        }
        h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
        h.settle();
        let t = i64::try_from(h.now).unwrap();
        // Everything else (generated, relit) is saved once.
        h.save_dirty_at(t);
        assert!(h.save_dirty_at(t).is_empty());
        (h, t)
    }
}

#[test]
fn save_all_writes_chunks_whose_tick_lists_are_dirty_at_the_game_time() {
    let queued = ChunkPos::new(0, 0);
    let pending = ChunkPos::new(1, 0);
    let unpacked = ChunkPos::new(0, 1);
    let (mut h, t) = Harness::with_stored_ticks(&[queued, pending, unpacked]);

    // A scheduled tick makes the chunk need a save at once; pending ticks never do.
    let chunk = h.chunks.get_mut(queued).unwrap();
    chunk.scheduled_ticks_mut().unpack(t);
    assert!(
        chunk
            .scheduled_ticks_mut()
            .blocks
            .schedule(queued_tick(3, t + 40))
    );
    assert!(!chunk.is_unsaved(), "the chunk's own flag is untouched");
    assert_eq!(h.save_dirty_at(t), BTreeSet::from([queued]));
    assert!(
        h.save_dirty_at(t).is_empty(),
        "clean at the game time of the save"
    );
    // The game time moved: queued ticks are written again, pending ones are not.
    assert_eq!(h.save_dirty_at(t + 1), BTreeSet::from([queued]));

    // Unpacked at t + 5: nothing to write at t + 5, rewritten at t + 6.
    h.chunks
        .get_mut(unpacked)
        .unwrap()
        .scheduled_ticks_mut()
        .unpack(t + 5);
    assert_eq!(h.save_dirty_at(t + 5), BTreeSet::from([queued]));
    assert_eq!(h.save_dirty_at(t + 6), BTreeSet::from([queued, unpacked]));
    assert!(h.save_dirty_at(t + 6).is_empty());

    // A polled tick needs a save even at the same game time.
    let chunk = h.chunks.get_mut(unpacked).unwrap();
    assert!(chunk.scheduled_ticks_mut().blocks.poll().is_some());
    assert_eq!(h.save_dirty_at(t + 6), BTreeSet::from([unpacked]));
    // Its queue is empty now: clean whatever the game time; the pending chunk never shows.
    assert_eq!(h.save_dirty_at(t + 50), BTreeSet::from([queued]));
}

#[test]
fn shutdown_and_unload_saves_use_the_game_time() {
    let queued = ChunkPos::new(0, 0);
    let pending = ChunkPos::new(1, 0);
    // Unpacked at the game time of the shutdown: nothing to write (a frozen server).
    let (mut h, t) = Harness::with_stored_ticks(&[queued, pending]);
    h.chunks
        .get_mut(queued)
        .unwrap()
        .scheduled_ticks_mut()
        .unpack(t);
    h.storage.clear_requests();
    assert_eq!(h.save_all(), 0);
    assert!(h.saves().is_empty());

    // Unloaded at later game times: the unpacked chunk's delays are stale; the pending one
    // has nothing to write.
    let (mut h, t) = Harness::with_stored_ticks(&[queued, pending]);
    h.chunks
        .get_mut(queued)
        .unwrap()
        .scheduled_ticks_mut()
        .unpack(t);
    h.storage.clear_requests();
    h.chunks.remove_player(1, h.now);
    for _ in 0..=200 {
        h.tick();
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    let saved: BTreeSet<ChunkPos> = h.saves().into_iter().map(|(pos, _)| pos).collect();
    assert!(saved.contains(&queued), "{saved:?}");
    assert!(!saved.contains(&pending), "{saved:?}");
}

#[test]
fn autosave_rewrites_queued_ticks_while_the_game_time_moves() {
    let mut h = autosaving_harness();
    // The generated chunks' first autosave.
    assert_eq!(autosave_once(&mut h), 81);
    let pos = ChunkPos::new(0, 0);
    let t = i64::try_from(h.now).unwrap();
    let chunk = h.chunks.get_mut(pos).unwrap();
    chunk.scheduled_ticks_mut().unpack(t);
    assert!(
        chunk
            .scheduled_ticks_mut()
            .blocks
            .schedule(queued_tick(1, t + 1_000))
    );
    // Each autosave writes it again (scheduled, then the game time moved), nothing else.
    for _ in 0..2 {
        h.storage.clear_requests();
        assert_eq!(autosave_once(&mut h), 1);
        let saved: Vec<ChunkPos> = h.saves().into_iter().map(|(p, _)| p).collect();
        assert_eq!(saved, [pos]);
    }
}

#[test]
fn a_completion_for_a_holder_that_is_not_loading_is_ignored() {
    let mut h = Harness::new(2, StorageTuning::default());
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    h.settle();
    let pos = ChunkPos::new(0, 0);
    let before = h.chunks.state(pos).cloned();
    h.chunks.on_loaded(pos, ChunkLoadResult::Missing, h.now);
    h.chunks
        .on_loaded(ChunkPos::new(99, 99), ChunkLoadResult::Missing, h.now);
    assert_eq!(h.chunks.state(pos).cloned(), before);
    assert_eq!(h.chunks.in_flight(), 0);
    assert!(h.chunks.state(ChunkPos::new(99, 99)).is_none());
}

#[test]
fn storage_contract_holds_on_the_memory_double() {
    // Guard for the harness itself: loads of positions nobody scripted find nothing.
    let sink = CollectingSink::new();
    let storage = MemoryStorage::new(sink.clone());
    storage.load_chunk(key(ChunkPos::new(5, 5)));
    storage.complete_all();
    assert_eq!(
        sink.drain(),
        [IoCompletion::ChunkLoaded {
            key: key(ChunkPos::new(5, 5)),
            result: ChunkLoadResult::Missing,
            entities: plank_ports::EntityLoadResult::Missing,
            poi: plank_ports::PoiLoadResult::Missing,
        }]
    );
}

/// A generator that asks for workers and records the threads that generated.
#[derive(Default)]
struct Offloaded {
    threads: std::sync::Mutex<Vec<std::thread::ThreadId>>,
    fail_at: Option<ChunkPos>,
    gate: std::sync::Mutex<()>,
}

impl ChunkGenerator for Offloaded {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        // A test holds the gate to keep generations from finishing.
        drop(self.gate.lock().unwrap());
        assert_ne!(Some(pos), self.fail_at, "generator failure");
        self.threads
            .lock()
            .unwrap()
            .push(std::thread::current().id());
        Chunk::empty(pos, dimension, 0)
    }

    fn offload(&self) -> bool {
        true
    }

    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        0
    }
}

fn offloading(h: &mut Harness, generator: &Arc<Offloaded>) {
    let dynamic: Arc<dyn ChunkGenerator> = generator.clone();
    let sink: Arc<dyn plank_ports::IoCompletionSink> = h.sink.clone();
    let pool = super::GenerationPool::new(&sink, 2);
    h.chunks.offload_generation(pool.queue(&dynamic));
}

/// Ticks and delivers completions until `done` holds, waiting for the workers.
fn run_until(h: &mut Harness, done: impl Fn(&Harness) -> bool) {
    for _ in 0..2000 {
        h.tick();
        h.complete_all();
        if done(h) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("the lifecycle did not settle");
}

#[test]
fn offloaded_generation_runs_on_workers_and_arrives_between_ticks() {
    let mut h = Harness::new(0, unthrottled());
    let generator = Arc::new(Offloaded::default());
    offloading(&mut h, &generator);
    let origin = ChunkPos::new(0, 0);
    let gate = generator.gate.lock().unwrap();
    h.chunks.add_player(1, origin, h.now);
    h.tick();
    h.complete_all();
    h.tick();
    // The stored chunks are missing: every holder is handed to the workers, none is Ready,
    // and the tick thread generated nothing.
    assert!(matches!(
        h.chunks.state(origin),
        Some(HolderState::GenerationPending { .. })
    ));
    assert!(h.chunks.get(origin).is_none());
    assert_eq!(h.chunks.take_transitions(), []);
    drop(gate);

    run_until(&mut h, |h| h.chunks.get(origin).is_some());
    assert!(matches!(
        h.chunks.state(origin),
        Some(HolderState::Ready {
            persistence: Persistence::Persistent,
            intent: SaveIntent::Update,
            ..
        })
    ));
    assert!(
        h.chunks
            .take_transitions()
            .contains(&ChunkTransition::Ready(origin))
    );
    let here = std::thread::current().id();
    let threads = generator.threads.lock().unwrap();
    assert!(!threads.is_empty());
    assert!(threads.iter().all(|t| *t != here));
}

#[test]
fn unloading_a_pending_holder_drops_its_chunk() {
    let mut h = Harness::new(
        0,
        StorageTuning {
            chunk_unload_delay_ticks: 1,
            ..unthrottled()
        },
    );
    let generator = Arc::new(Offloaded::default());
    offloading(&mut h, &generator);
    let origin = ChunkPos::new(0, 0);
    let gate = generator.gate.lock().unwrap();
    h.chunks.add_player(1, origin, h.now);
    h.tick();
    h.complete_all();
    h.tick();
    assert!(matches!(
        h.chunks.state(origin),
        Some(HolderState::GenerationPending { .. })
    ));
    h.chunks.remove_player(1, h.now);
    for _ in 0..40 {
        h.tick();
    }
    assert!(h.chunks.state(origin).is_none(), "unloaded while pending");
    drop(gate);
    std::thread::sleep(std::time::Duration::from_millis(100));
    // Whatever the workers still send finds no holder.
    h.complete_all();
    assert!(h.chunks.state(origin).is_none());
    assert_eq!(h.chunks.loaded_count(), 0);
    assert!(h.chunks.take_transitions().is_empty());
}

#[test]
fn a_failed_offloaded_generation_drops_the_holder() {
    let mut h = Harness::new(0, unthrottled());
    let origin = ChunkPos::new(0, 0);
    let generator = Arc::new(Offloaded {
        fail_at: Some(origin),
        ..Offloaded::default()
    });
    offloading(&mut h, &generator);
    h.chunks.add_player(1, origin, h.now);
    run_until(&mut h, |h| h.chunks.state(origin).is_none());
    // The other positions were generated normally.
    run_until(&mut h, |h| h.chunks.get(ChunkPos::new(1, 0)).is_some());
    assert_eq!(h.chunks.loaded_count(), 24);
}

/// M11e BR: a bed ticket taken through the live POI index is written with the chunk and
/// comes back when the region is loaded again.
#[test]
fn m11e_br_bed_ticket_survives_save_and_reload() {
    use plank_game::village::poi::PoiKind;
    use plank_game::world::BlockWorld;
    use plank_types::BlockPos;

    use crate::game::block_world::{BlockChanges, LevelBlocks};

    let mut h = Harness::new(2, unthrottled());
    let origin = ChunkPos::new(0, 0);
    h.chunks.add_player(1, origin, h.now);
    h.settle();
    // The server's Ready transition reconciles the chunk with the POI index.
    h.chunks.reconcile_poi(origin);

    // A player places a bed head in the origin chunk: the level's POI index follows.
    let bed = BlockPos::new(3, -60, 4);
    let bed_state = plank_data::blocks::block_of_state(
        plank_data::blocks::default_state("minecraft:red_bed").unwrap(),
    )
    .unwrap()
    .state_with(&[("part", "head")])
    .unwrap();
    {
        let mut changes = BlockChanges::default();
        let mut world = LevelBlocks::new(&mut h.chunks, &mut changes, 0, Vec::new());
        assert!(world.write_state(bed, bed_state).is_some());
        let ticket = world.poi_manager().unwrap().take(
            |kind| kind == PoiKind::Home,
            |_, _| true,
            bed,
            48,
            7,
        );
        assert!(ticket.is_some());
    }

    // The shutdown save writes the chunk and its POI record.
    h.save_all();
    h.complete_all();
    let stored = h.storage.poi_sections(key(origin));
    assert!(stored.iter().any(|section| {
        section
            .records
            .iter()
            .any(|record| record.pos == bed && record.free_tickets == 0)
    }));

    // A fresh manager over the same storage: the bed comes back with its ticket taken.
    let storage = std::mem::replace(&mut h.storage, MemoryStorage::new(h.sink.clone()));
    let mut reload = Harness::new(2, unthrottled());
    reload.sink = h.sink.clone();
    reload.storage = storage;
    reload.chunks.add_player(1, origin, reload.now);
    reload.settle();
    assert_eq!(reload.chunks.poi.get_type(bed), Some(PoiKind::Home));
    assert_eq!(
        reload.chunks.poi.free_tickets(bed),
        Some(0),
        "the taken ticket survived the region round trip"
    );
}

// ---------------------------------------------------------------------------------------------
// N1-N3: the 26.4 retrogen must not depend on the load order
// ---------------------------------------------------------------------------------------------

/// The id of a synced biome.
fn biome_id(name: &str) -> u32 {
    plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of(name)
        .unwrap()
}

/// The biome a chunk without stored noise answers from the generator's source.
fn source_biome() -> u32 {
    biome_id("minecraft:swamp")
}

/// A stored chunk with a 26.4 `retrogen` record: `block` everywhere in its block biomes and
/// `noise` everywhere in its 64-cell noise biomes.
fn retrogen_chunk(pos: ChunkPos, status: &str, noise: &str, block: &str) -> Chunk {
    let mut chunk = Chunk::empty_for(
        plank_data::GameVersion::V26_4,
        pos,
        overworld(),
        biome_id(block),
    );
    for index in 0..chunk.sections().len() {
        chunk
            .section_mut(index)
            .unwrap()
            .fill_biome(biome_id(block));
    }
    let low = chunk.min_section_y();
    let count = i32::try_from(chunk.sections().len()).unwrap();
    chunk.carried_mut().insert_root("status", status);
    chunk.carried_mut().insert_root(
        "retrogen",
        Compound::new()
            .with("target_status", "minecraft:full")
            .with(
                "statuses_to_rerun",
                Tag::List(vec![Tag::from("minecraft:biomes")]),
            ),
    );
    let root = chunk.carried().root().clone();
    let sections = (low..low + count)
        .map(|y| {
            (
                y,
                Compound::new().with(
                    "noise_biomes",
                    Compound::new().with("palette", Tag::List(vec![Tag::from(noise)])),
                ),
            )
        })
        .collect();
    *chunk.carried_mut() = plank_world::CarriedData::new(root, sections);
    chunk
}

/// The 26.4 biomes step as a pure function of the noise cells: each block takes the noise
/// biome of its cell, or the source where that neighbour has no noise. No interpolation, so
/// the stored block biomes show exactly which noise every block read. Records the thread of
/// every step, to show that a generation pool runs it off the tick thread.
#[derive(Default)]
struct CellGenerator {
    step_threads: std::sync::Mutex<Vec<std::thread::ThreadId>>,
}

impl ChunkGenerator for CellGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        Chunk::empty_for(
            plank_data::GameVersion::V26_4,
            pos,
            dimension,
            source_biome(),
        )
    }

    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        0
    }

    fn persistent(&self) -> bool {
        true
    }

    #[allow(clippy::needless_lifetimes, reason = "the trait method's lifetime")]
    fn upscale_retrogen_biomes<'a>(
        &self,
        pos: ChunkPos,
        _dimension: &'static DimensionType,
        sections: std::ops::Range<i32>,
        stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        _finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        self.step_threads
            .lock()
            .unwrap()
            .push(std::thread::current().id());
        let (low, high) = (sections.start * 4, sections.end * 4 - 1);
        let source = source_biome();
        Some(
            sections
                .map(|section_y| {
                    let mut blocks = vec![0u32; plank_world::ContainerKind::BlockBiomes.size()];
                    for y in 0..16i32 {
                        for z in 0..16i32 {
                            for x in 0..16i32 {
                                let cell = (
                                    pos.x * 4 + (x >> 2),
                                    (section_y * 4 + (y >> 2)).clamp(low, high),
                                    pos.z * 4 + (z >> 2),
                                );
                                let biome = stored_noise(cell.0, cell.1, cell.2).unwrap_or(source);
                                blocks[plank_world::ContainerKind::BlockBiomes.index(
                                    usize::try_from(x).unwrap(),
                                    usize::try_from(y).unwrap(),
                                    usize::try_from(z).unwrap(),
                                )] = biome;
                            }
                        }
                    }
                    blocks
                })
                .collect(),
        )
    }
}

/// The block biomes of every section of `chunk`, bottom first.
fn block_biomes(chunk: &Chunk) -> Vec<Vec<u32>> {
    chunk
        .sections()
        .iter()
        .map(|section| {
            assert_eq!(
                section.biomes().kind(),
                plank_world::ContainerKind::BlockBiomes,
                "the step wrote one biome per block"
            );
            (0..plank_world::ContainerKind::BlockBiomes.size())
                .map(|at| section.biomes().get(at))
                .collect()
        })
        .collect()
}

/// The block biomes [`CellGenerator`] makes for `pos`, given the noise biome of each chunk in
/// `noise`; any other chunk answers the source.
fn cell_biomes(pos: ChunkPos, noise: &[(ChunkPos, u32)]) -> Vec<Vec<u32>> {
    let sections = overworld().min_section_y()
        ..overworld().min_section_y() + i32::try_from(overworld().section_count()).unwrap();
    let source = source_biome();
    sections
        .map(|_section_y| {
            let mut blocks = vec![0u32; plank_world::ContainerKind::BlockBiomes.size()];
            for y in 0..16i32 {
                for z in 0..16i32 {
                    for x in 0..16i32 {
                        let qx = pos.x * 4 + (x >> 2);
                        let qz = pos.z * 4 + (z >> 2);
                        let at = ChunkPos::new(qx >> 2, qz >> 2);
                        let biome = noise
                            .iter()
                            .find(|(chunk, _)| *chunk == at)
                            .map_or(source, |(_, biome)| *biome);
                        blocks[plank_world::ContainerKind::BlockBiomes.index(
                            usize::try_from(x).unwrap(),
                            usize::try_from(y).unwrap(),
                            usize::try_from(z).unwrap(),
                        )] = biome;
                    }
                }
            }
            blocks
        })
        .collect()
}

/// N1: a chunk that owes the biomes step and asked while its neighbour was still loading is
/// woken by that neighbour's load, and reads the neighbour's stored noise.
#[test]
fn a_retrogen_waiting_chunk_is_woken_by_the_load_of_its_neighbour() {
    let generator = CellGenerator::default();
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let mut h = Harness::new(0, unthrottled());
    let a = ChunkPos::new(0, 0);
    let b = ChunkPos::new(1, 0);
    let plains = biome_id("minecraft:plains");
    let desert = biome_id("minecraft:desert");
    h.storage.script_chunk(
        key(a),
        ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
            a,
            "minecraft:noise_biomes",
            "minecraft:plains",
            "minecraft:badlands",
        ))),
    );
    // The neighbour already ran its step: it becomes ready at once, keeping its noise.
    h.storage.script_chunk(
        key(b),
        ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
            b,
            "minecraft:biomes",
            "minecraft:desert",
            "minecraft:badlands",
        ))),
    );
    h.chunks.add_player(1, a, h.now);
    tick_with(&mut h, &generator);
    h.storage.complete_all();
    let mut completions = h.sink.drain();
    let b_at = completions
        .iter()
        .position(
            |completion| matches!(completion, IoCompletion::ChunkLoaded { key: k, .. } if k.pos == b),
        )
        .expect("B was loaded");
    let b_load = completions.remove(b_at);
    // Every other chunk arrives first; A waits for B after each of them.
    for completion in completions {
        h.deliver_one(completion);
        tick_with(&mut h, &generator);
    }
    assert!(
        matches!(
            h.chunks.state(a),
            Some(HolderState::Generating {
                retrogen: Some(_),
                ..
            })
        ),
        "A waits for B: {:?}",
        h.chunks.state(a)
    );
    h.deliver_one(b_load);
    tick_with(&mut h, &generator);
    assert_eq!(
        block_biomes(h.chunks.get(a).expect("A was woken and became ready")),
        cell_biomes(a, &[(a, plains), (b, desert)]),
        "A read B's stored noise"
    );
}

/// N2: a neighbour outside the view but present in the file is read once for its answer;
/// the chunk does not wait for a holder that never comes.
#[test]
fn a_retrogen_reads_an_out_of_view_neighbour_from_the_file() {
    let generator = CellGenerator::default();
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let mut h = Harness::new(0, unthrottled());
    // The view of (0, 0) is 5 x 5: B at x = 3 has no holder.
    let a = ChunkPos::new(2, 0);
    let b = ChunkPos::new(3, 0);
    let plains = biome_id("minecraft:plains");
    let desert = biome_id("minecraft:desert");
    for (pos, noise) in [(a, "minecraft:plains"), (b, "minecraft:desert")] {
        h.storage.script_chunk(
            key(pos),
            ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
                pos,
                "minecraft:noise_biomes",
                noise,
                "minecraft:badlands",
            ))),
        );
    }
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    settle_with(&mut h, &generator);
    assert_eq!(
        block_biomes(h.chunks.get(a).expect("A became ready")),
        cell_biomes(a, &[(a, plains), (b, desert)]),
        "A read B's stored noise from the file"
    );
    assert!(h.chunks.state(b).is_none(), "the read left no holder");
}

/// How a load-order test schedules the loads of the 5 x 5 group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Schedule {
    /// Every chunk at once, in the nearest-first order.
    Straight,
    /// A few steps, then everything unloads and loads again.
    Unloads,
    /// A few steps, then the world stops and a new manager reads the files.
    Restart,
}

/// One distinct noise biome per chunk of the 5 x 5 group, so every neighbour's answer is
/// visible in the stored biomes. Index `(x + 2) * 5 + (z + 2)`.
const GROUP_BIOMES: [&str; 25] = [
    "minecraft:plains",
    "minecraft:desert",
    "minecraft:swamp",
    "minecraft:jungle",
    "minecraft:forest",
    "minecraft:taiga",
    "minecraft:savanna",
    "minecraft:badlands",
    "minecraft:beach",
    "minecraft:ocean",
    "minecraft:river",
    "minecraft:birch_forest",
    "minecraft:dark_forest",
    "minecraft:cherry_grove",
    "minecraft:mangrove_swamp",
    "minecraft:snowy_plains",
    "minecraft:ice_spikes",
    "minecraft:mushroom_fields",
    "minecraft:windswept_hills",
    "minecraft:sunflower_plains",
    "minecraft:flower_forest",
    "minecraft:old_growth_pine_taiga",
    "minecraft:stony_shore",
    "minecraft:dripstone_caves",
    "minecraft:lush_caves",
];

/// The 25 positions of the group, in [`GROUP_BIOMES`] order.
fn group() -> Vec<ChunkPos> {
    (-2..=2)
        .flat_map(|x| (-2..=2).map(move |z| ChunkPos::new(x, z)))
        .collect()
}

/// The stored noise biome of a group chunk.
fn group_biome(pos: ChunkPos) -> &'static str {
    GROUP_BIOMES[usize::try_from((pos.x + 2) * 5 + (pos.z + 2)).unwrap()]
}

/// Few generations per tick, so a schedule can interrupt the group halfway.
fn few_generations() -> StorageTuning {
    StorageTuning {
        max_generations_per_tick: 2,
        ..unthrottled()
    }
}

/// Loads the 5 x 5 group (one chunk missing in the file) under `schedule`, stores every
/// chunk and returns the block biomes of the 25 saved chunks.
fn run_group(schedule: Schedule) -> Vec<Vec<Vec<u32>>> {
    let generator = CellGenerator::default();
    let group = group();
    let hole = ChunkPos::new(2, 2);
    let mut h = Harness::new(0, few_generations());
    for pos in &group {
        if *pos == hole {
            continue;
        }
        h.storage.script_chunk(
            key(*pos),
            ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
                *pos,
                "minecraft:noise_biomes",
                group_biome(*pos),
                "minecraft:badlands",
            ))),
        );
    }
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    match schedule {
        Schedule::Straight => settle_with(&mut h, &generator),
        Schedule::Unloads => {
            for _ in 0..4 {
                tick_with(&mut h, &generator);
                h.complete_all();
            }
            h.chunks.remove_player(1, h.now);
            for _ in 0..200 {
                if h.chunks.loaded_count() == 0 {
                    break;
                }
                tick_with(&mut h, &generator);
                h.complete_all();
            }
            assert_eq!(h.chunks.loaded_count(), 0, "everything unloaded");
            h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
            settle_with(&mut h, &generator);
        }
        Schedule::Restart => {
            for _ in 0..4 {
                tick_with(&mut h, &generator);
                h.complete_all();
            }
            h.save_all();
            h.complete_all();
            h.chunks = ChunkManager::new(LevelId::OVERWORLD, overworld(), 0, &few_generations());
            h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
            settle_with(&mut h, &generator);
        }
    }
    assert!(
        group.iter().all(|pos| h.chunks.is_ready(*pos)),
        "{schedule:?}: every chunk of the view is ready"
    );
    h.save_all();
    h.complete_all();
    group
        .iter()
        .map(|pos| block_biomes(&h.storage.chunk(key(*pos)).expect("the chunk was stored")))
        .collect()
}

/// The block biomes the group must end with: every neighbour answers its stored noise, the
/// missing chunk and everything outside the group answer the source.
fn expected_group() -> Vec<Vec<Vec<u32>>> {
    let group = group();
    let hole = ChunkPos::new(2, 2);
    let noise: Vec<(ChunkPos, u32)> = group
        .iter()
        .filter(|pos| **pos != hole)
        .map(|pos| (*pos, biome_id(group_biome(*pos))))
        .collect();
    group.iter().map(|pos| cell_biomes(*pos, &noise)).collect()
}

/// N3: the stored biomes of the group are a function of the files and the seed only: the
/// same after a straight load, after unloads in between and after a stop and restart.
#[test]
fn a_retrogen_group_stores_the_same_biomes_in_every_order() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let expected = expected_group();
    let straight = run_group(Schedule::Straight);
    assert_eq!(straight, expected, "the plain order");
    assert_eq!(
        run_group(Schedule::Unloads),
        straight,
        "unloads in between change nothing"
    );
    assert_eq!(
        run_group(Schedule::Restart),
        straight,
        "a stop and restart change nothing"
    );
}

/// T6: with a generation pool the 26.4 biomes step runs on a worker thread, not on the tick
/// thread, and the stored biomes are the same.
#[test]
fn the_retrogen_step_runs_on_a_generation_worker() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let generator = Arc::new(CellGenerator::default());
    let dynamic: Arc<dyn ChunkGenerator> = generator.clone();
    let mut h = Harness::new(0, few_generations());
    let a = ChunkPos::new(0, 0);
    let b = ChunkPos::new(1, 0);
    for (pos, noise) in [(a, "minecraft:plains"), (b, "minecraft:desert")] {
        h.storage.script_chunk(
            key(pos),
            ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
                pos,
                "minecraft:noise_biomes",
                noise,
                "minecraft:badlands",
            ))),
        );
    }
    let sink: Arc<dyn plank_ports::IoCompletionSink> = h.sink.clone();
    let pool = super::GenerationPool::new(&sink, 2);
    h.chunks.offload_generation(pool.queue(&dynamic));
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    settle_with(&mut h, &*dynamic);
    let threads = generator.step_threads.lock().unwrap();
    assert!(!threads.is_empty(), "the step ran");
    let main = std::thread::current().id();
    assert!(
        threads.iter().all(|id| *id != main),
        "every step ran off the tick thread: {threads:?}"
    );
}

/// A generation worker's retrogen step that can be held once: the first call signals
/// `entered` and blocks until `release` receives a token. Later calls run at once.
struct GatedStep {
    entered: flume::Sender<()>,
    release: flume::Receiver<()>,
    armed: std::sync::atomic::AtomicBool,
    /// Read the west neighbour's noise (else the east neighbour's) for every block.
    west: bool,
    step_threads: std::sync::Mutex<Vec<std::thread::ThreadId>>,
}

impl ChunkGenerator for GatedStep {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        Chunk::empty_for(
            plank_data::GameVersion::V26_4,
            pos,
            dimension,
            source_biome(),
        )
    }

    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        0
    }

    fn persistent(&self) -> bool {
        true
    }

    #[allow(clippy::needless_lifetimes, reason = "the trait method's lifetime")]
    fn upscale_retrogen_biomes<'a>(
        &self,
        pos: ChunkPos,
        _dimension: &'static DimensionType,
        sections: std::ops::Range<i32>,
        stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        _finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        self.step_threads
            .lock()
            .unwrap()
            .push(std::thread::current().id());
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let _ = self.entered.send(());
            let _ = self.release.recv();
        }
        let source = source_biome();
        let cell_x = pos.x * 4 + if self.west { -1 } else { 4 };
        Some(
            sections
                .map(|section_y| {
                    let biome = stored_noise(cell_x, section_y * 4, pos.z * 4).unwrap_or(source);
                    vec![biome; plank_world::ContainerKind::BlockBiomes.size()]
                })
                .collect(),
        )
    }
}

fn install_pool(h: &mut Harness, generator: &Arc<GatedStep>) {
    let dynamic: Arc<dyn ChunkGenerator> = generator.clone();
    let sink: Arc<dyn plank_ports::IoCompletionSink> = h.sink.clone();
    let pool = super::GenerationPool::new(&sink, 2);
    h.chunks.offload_generation(pool.queue(&dynamic));
}

fn wait_entered(entered: &flume::Receiver<()>) {
    for _ in 0..2000 {
        if entered.try_recv().is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the retrogen step never reached the worker");
}

/// R1: a late retrogen result from before an unload and reload must not count for the
/// reloaded chunk: the player's edit is still there and is saved.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one interleaving of an unload and a late retrogen result"
)]
fn a_late_retrogen_result_does_not_replace_a_reloaded_chunk() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let (entered_tx, entered_rx) = flume::bounded(1);
    let (release_tx, release_rx) = flume::bounded(1);
    let generator = Arc::new(GatedStep {
        entered: entered_tx,
        release: release_rx,
        armed: std::sync::atomic::AtomicBool::new(true),
        west: true,
        step_threads: std::sync::Mutex::new(Vec::new()),
    });
    let mut h = Harness::new(
        0,
        StorageTuning {
            chunk_unload_delay_ticks: 1,
            ..unthrottled()
        },
    );
    let a = ChunkPos::new(0, 0);
    let y = overworld().min_y;
    h.storage.script_chunk(
        key(a),
        ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
            a,
            "minecraft:noise_biomes",
            "minecraft:plains",
            "minecraft:desert",
        ))),
    );
    install_pool(&mut h, &generator);
    h.chunks.add_player(1, a, h.now);
    h.tick();
    h.complete_all();
    h.tick();
    wait_entered(&entered_rx);
    assert!(matches!(
        h.chunks.state(a),
        Some(HolderState::GenerationPending {
            retrogen: Some(_),
            ..
        })
    ));
    // Unload while the step is on the worker, then make the stored form ready on reload.
    h.storage.script_chunk(
        key(a),
        ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
            a,
            "minecraft:biomes",
            "minecraft:plains",
            "minecraft:desert",
        ))),
    );
    h.chunks.remove_player(1, h.now);
    for _ in 0..40 {
        h.tick();
        h.complete_all();
        if h.chunks.state(a).is_none() {
            break;
        }
    }
    assert!(h.chunks.state(a).is_none(), "the holder unloaded");
    h.chunks.add_player(1, a, h.now);
    for _ in 0..200 {
        h.tick();
        h.complete_all();
        if h.chunks.is_ready(a) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(h.chunks.is_ready(a), "the reloaded chunk is ready");
    let gold = plank_data::blocks::default_state("minecraft:gold_block").unwrap();
    h.chunks.get_mut(a).unwrap().set_block(0, y, 0, gold);

    release_tx.send(()).unwrap();
    let mut delivered = false;
    for _ in 0..2000 {
        std::thread::sleep(std::time::Duration::from_millis(1));
        let completions = h.sink.drain();
        if completions.is_empty() {
            continue;
        }
        for completion in completions {
            if matches!(
                &completion,
                IoCompletion::RetrogenUpscaled { key: k, .. } if k.pos == a
            ) {
                delivered = true;
            }
            h.deliver_one(completion);
        }
        if delivered {
            break;
        }
    }
    assert!(delivered, "the late result arrived");
    assert!(
        h.chunks.is_ready(a),
        "the late result left the reloaded holder {:?}",
        h.chunks.state(a)
    );
    assert_eq!(h.chunks.get(a).unwrap().block(0, y, 0), gold);
    let now = h.now;
    h.chunks.save_all(&ChunkCtx {
        storage: &h.storage,
        generator: &*generator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    });
    h.storage.complete_all();
    assert_eq!(
        h.storage.chunk(key(a)).unwrap().block(0, y, 0),
        gold,
        "the edit is saved"
    );
}

/// R2: a neighbour that unloads while the other chunk's step is on a worker still owes its
/// step on disk: the finished chunk keeps its noise and the later load reads it.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one interleaving of a neighbour unload during the biomes step"
)]
fn a_retrogen_neighbour_that_unloads_during_the_step_still_answers_its_noise() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let (entered_tx, entered_rx) = flume::bounded(1);
    let (release_tx, release_rx) = flume::bounded(1);
    let generator = Arc::new(GatedStep {
        entered: entered_tx,
        release: release_rx,
        armed: std::sync::atomic::AtomicBool::new(true),
        west: true,
        step_threads: std::sync::Mutex::new(Vec::new()),
    });
    let mut h = Harness::new(
        0,
        StorageTuning {
            max_generations_per_tick: 1,
            chunk_unload_delay_ticks: 1,
            ..unthrottled()
        },
    );
    let a = ChunkPos::new(0, 0);
    let b = ChunkPos::new(1, 0);
    let plains = biome_id("minecraft:plains");
    for (pos, noise) in [(a, "minecraft:plains"), (b, "minecraft:savanna")] {
        h.storage.script_chunk(
            key(pos),
            ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
                pos,
                "minecraft:noise_biomes",
                noise,
                "minecraft:badlands",
            ))),
        );
    }
    install_pool(&mut h, &generator);
    h.chunks.add_player(1, a, h.now);
    h.tick();
    h.complete_all();
    h.tick();
    wait_entered(&entered_rx);
    assert!(matches!(
        h.chunks.state(a),
        Some(HolderState::GenerationPending {
            retrogen: Some(_),
            ..
        })
    ));

    // Unload B only (the view moves two chunks west: A stays at its east edge).
    h.chunks.tuning.max_generations_per_tick = 0;
    h.chunks.move_player(1, ChunkPos::new(-2, 0), h.now);
    for _ in 0..40 {
        h.tick();
        h.complete_all();
        if h.chunks.state(b).is_none() {
            break;
        }
    }
    assert!(h.chunks.state(b).is_none(), "B unloaded");
    release_tx.send(()).unwrap();
    let mut delivered = false;
    for _ in 0..2000 {
        std::thread::sleep(std::time::Duration::from_millis(1));
        let completions = h.sink.drain();
        if completions.is_empty() {
            continue;
        }
        for completion in completions {
            if matches!(
                &completion,
                IoCompletion::RetrogenUpscaled { key: k, .. } if k.pos == a
            ) {
                delivered = true;
            }
            h.deliver_one(completion);
        }
        if delivered {
            break;
        }
    }
    assert!(delivered, "A's step finished");
    // Let the check read B's stored form back if it asks.
    for _ in 0..20 {
        h.tick();
        h.complete_all();
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    h.chunks.tuning.max_generations_per_tick = 10_000;
    h.chunks.move_player(1, a, h.now);
    for _ in 0..1000 {
        h.tick();
        h.complete_all();
        std::thread::sleep(std::time::Duration::from_millis(1));
        if h.chunks.is_ready(a)
            && h.chunks.is_ready(b)
            && !h.chunks.retrogen_noise.contains_key(&a)
            && !h.chunks.retrogen_noise.contains_key(&b)
        {
            break;
        }
    }
    let uniform = |biome| vec![vec![biome; 4096]; overworld().section_count()];
    assert_eq!(
        block_biomes(h.chunks.get(a).expect("A is ready")),
        uniform(source_biome()),
        "A's biomes"
    );
    assert_eq!(
        block_biomes(h.chunks.get(b).expect("B is ready")),
        uniform(plains),
        "B still read A's noise"
    );
}

/// R3: a neighbour whose load is in flight and is then doomed still wakes the chunk waiting
/// for it; the waiting chunk asks again and becomes ready.
#[test]
fn a_doomed_neighbour_load_wakes_the_retrogen_waiting_for_it() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let (entered_tx, _entered_rx) = flume::unbounded();
    let (_release_tx, release_rx) = flume::unbounded();
    let generator = GatedStep {
        entered: entered_tx,
        release: release_rx,
        armed: std::sync::atomic::AtomicBool::new(false),
        west: false,
        step_threads: std::sync::Mutex::new(Vec::new()),
    };
    let mut h = Harness::new(
        0,
        StorageTuning {
            chunk_unload_delay_ticks: 1,
            ..unthrottled()
        },
    );
    let a = ChunkPos::new(0, 0);
    let b = ChunkPos::new(1, 0);
    let savanna = biome_id("minecraft:savanna");
    for (pos, noise) in [(a, "minecraft:plains"), (b, "minecraft:savanna")] {
        h.storage.script_chunk(
            key(pos),
            ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
                pos,
                "minecraft:noise_biomes",
                noise,
                "minecraft:badlands",
            ))),
        );
    }
    h.chunks.add_player(1, a, h.now);
    tick_with(&mut h, &generator);
    h.storage.complete_all();
    let mut b_load = None;
    for completion in h.sink.drain() {
        if matches!(&completion, IoCompletion::ChunkLoaded { key: k, .. } if k.pos == b) {
            b_load = Some(completion);
        } else {
            h.deliver_one(completion);
        }
    }
    let b_load = b_load.expect("B's load completed");
    // A asks for B, which is still loading.
    tick_with(&mut h, &generator);
    assert!(matches!(
        h.chunks.state(a),
        Some(HolderState::Generating {
            retrogen: Some(_),
            ..
        })
    ));
    // Unload B while its load is in flight, then let the doomed load complete.
    h.chunks.move_player(1, ChunkPos::new(-2, 0), h.now);
    for _ in 0..40 {
        tick_with(&mut h, &generator);
        h.complete_all();
        if matches!(
            h.chunks.state(b),
            Some(HolderState::Loading { doomed: true })
        ) {
            break;
        }
    }
    assert!(matches!(
        h.chunks.state(b),
        Some(HolderState::Loading { doomed: true })
    ));
    h.deliver_one(b_load);
    assert!(h.chunks.state(b).is_none(), "the doomed holder left");
    for _ in 0..200 {
        tick_with(&mut h, &generator);
        h.complete_all();
        if h.chunks.is_ready(a) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(
        h.chunks.is_ready(a),
        "A was woken by the doomed completion: {:?}",
        h.chunks.state(a)
    );
    assert_eq!(
        block_biomes(h.chunks.get(a).unwrap()),
        vec![vec![savanna; 4096]; overworld().section_count()],
        "A's step read B's stored noise"
    );
}

/// R4: retrogen bookkeeping is released with the chunks: 26.3 keeps nothing at all, and a
/// probe's noise goes when the last chunk that could ask for it unloads.
#[test]
fn retrogen_state_is_released_when_chunks_unload() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_3, || {
        let mut h = Harness::new(1, unthrottled());
        h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
        h.settle();
        assert!(h.chunks.retrogen_noise.is_empty());
        assert!(h.chunks.retrogen_resolved.is_empty());
        assert!(h.chunks.retrogen_waiting.is_empty());
        assert!(h.chunks.retrogen_waiting_for.is_empty());
        h.chunks.remove_player(1, h.now);
        for _ in 0..200 {
            h.tick();
            h.complete_all();
            if h.chunks.loaded_count() == 0 {
                break;
            }
        }
        assert_eq!(h.chunks.loaded_count(), 0);
        assert!(h.chunks.retrogen_noise.is_empty());
        assert!(h.chunks.retrogen_resolved.is_empty());
        assert!(h.chunks.retrogen_waiting.is_empty());
        assert!(h.chunks.retrogen_waiting_for.is_empty());
    });

    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let generator = CellGenerator::default();
    let mut h = Harness::new(0, unthrottled());
    // A is at the east edge of the view of (0, 0); B is outside it and read as a probe.
    let a = ChunkPos::new(2, 0);
    let b = ChunkPos::new(3, 0);
    for (pos, noise) in [(a, "minecraft:plains"), (b, "minecraft:savanna")] {
        h.storage.script_chunk(
            key(pos),
            ChunkLoadResult::Loaded(Box::new(retrogen_chunk(
                pos,
                "minecraft:noise_biomes",
                noise,
                "minecraft:badlands",
            ))),
        );
    }
    h.chunks.add_player(1, ChunkPos::new(0, 0), h.now);
    settle_with(&mut h, &generator);
    assert!(h.chunks.is_ready(a));
    assert!(h.chunks.state(b).is_none(), "B was only read as a probe");
    assert!(h.chunks.retrogen_noise.contains_key(&b));
    h.chunks.remove_player(1, h.now);
    for _ in 0..200 {
        tick_with(&mut h, &generator);
        h.complete_all();
        if h.chunks.loaded_count() == 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    assert!(h.chunks.retrogen_noise.is_empty());
    assert!(h.chunks.retrogen_resolved.is_empty());
    assert!(h.chunks.retrogen_waiting.is_empty());
    assert!(h.chunks.retrogen_waiting_for.is_empty());
    assert!(h.chunks.retrogen_checks.is_empty());
}

/// The cost of retrogen bookkeeping per load does not depend on how many chunks are loaded:
/// nothing at all while the five collections are empty, and only the 3 x 3 around the
/// position that changes otherwise.
#[test]
fn retrogen_pruning_work_does_not_grow_with_loaded_chunks() {
    let load_steps = |version, extra: usize| -> u64 {
        plank_data::game_data::install(version);
        let mut h = Harness::new(0, unthrottled());
        let active = ChunkPos::new(0, 0);
        if version == plank_data::GameVersion::V26_4 {
            let mut holder = ChunkHolder::queued(0);
            holder.state = HolderState::Ready {
                chunk: Box::new(Chunk::empty(active, overworld(), 0)),
                persistence: Persistence::Persistent,
                intent: SaveIntent::Update,
            };
            h.chunks.holders.insert(active, holder);
            h.chunks.retrogen_noise.insert(
                active,
                RetrogenNoise {
                    noise: std::sync::Arc::new(vec![vec![0; 64]; 24]),
                    stepped: true,
                },
            );
        }
        for i in 0..extra {
            let pos = ChunkPos::new(1000 + i32::try_from(i).unwrap(), 1000);
            h.chunks.holders.insert(pos, ChunkHolder::queued(0));
        }
        // A normal chunk completes its load far from the active retrogen chunk.
        let changed = ChunkPos::new(-100, -100);
        let mut holder = ChunkHolder::queued(0);
        holder.state = HolderState::Loading { doomed: false };
        h.chunks.holders.insert(changed, holder);
        h.chunks.retrogen_prune_steps = 0;
        h.chunks.on_loaded(
            changed,
            ChunkLoadResult::Loaded(Box::new(Chunk::empty(changed, overworld(), 0))),
            1,
        );
        if version == plank_data::GameVersion::V26_4 {
            assert!(h.chunks.retrogen_noise.contains_key(&active));
        }
        h.chunks.retrogen_prune_steps
    };
    // 26.3 has no retrogen bookkeeping: no work at all.
    assert_eq!(load_steps(plank_data::GameVersion::V26_3, 10_000), 0);
    // With 100 and with 10 000 loaded chunks the per-load work is the same.
    let small = load_steps(plank_data::GameVersion::V26_4, 100);
    let large = load_steps(plank_data::GameVersion::V26_4, 10_000);
    assert!(small > 0, "the retrogen neighbourhood is checked");
    assert_eq!(
        small, large,
        "the work per load does not grow with loaded chunks"
    );
}

/// A chunk save failure of an earlier holder (its request is old) must not make the holder
/// loaded at the same position now volatile; a failure of the current holder still does.
#[test]
fn a_chunk_save_failure_only_counts_for_the_holder_that_asked() {
    let pos = ChunkPos::new(0, 0);
    let mut h = Harness::new(0, unthrottled());
    h.chunks.add_player(1, pos, h.now);
    h.settle();
    h.storage.fail_saves(Some(StorageErrorKind::TooLarge));
    assert!(h.save_dirty_at(1).contains(&pos));
    h.storage.complete_all();
    let stale: Vec<IoCompletion> = h
        .sink
        .drain()
        .into_iter()
        .filter(|c| matches!(c, IoCompletion::ChunkSaveFailed { key, .. } if key.pos == pos))
        .collect();
    assert!(!stale.is_empty(), "the old holder's save failed");

    h.chunks.remove_player(1, h.now);
    for _ in 0..200 {
        h.tick();
        h.complete_all();
        if h.chunks.loaded_count() == 0 {
            break;
        }
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    h.chunks.add_player(1, pos, h.now);
    h.settle();
    assert_eq!(h.ready(pos).0, Persistence::Persistent);
    for completion in stale {
        h.deliver_one(completion);
    }
    assert_eq!(
        h.ready(pos).0,
        Persistence::Persistent,
        "the old holder's failure did not touch the new holder"
    );

    // The same failure for the current holder is still applied.
    h.storage.fail_saves(Some(StorageErrorKind::TooLarge));
    assert!(h.save_dirty_at(2).contains(&pos));
    h.storage.complete_all();
    h.deliver();
    assert_eq!(
        h.ready(pos).0,
        Persistence::Volatile(VolatileReason::SaveTooLarge)
    );
}

/// An entity save failure of an earlier holder must not close the new holder's entity slot;
/// a failure of the current holder still does.
#[test]
fn an_entity_save_failure_only_counts_for_the_holder_that_asked() {
    let pos = ChunkPos::new(0, 0);
    let mut h = Harness::new(0, unthrottled());
    h.generator.villagers = true;
    h.chunks.add_player(1, pos, h.now);
    h.settle();
    assert!(
        h.chunks.holders[&pos]
            .entities
            .as_ref()
            .is_some_and(|slot| slot.writable)
    );
    h.storage.fail_saves(Some(StorageErrorKind::TooLarge));
    assert!(h.save_dirty_at(1).contains(&pos));
    h.storage.complete_all();
    let stale: Vec<IoCompletion> = h
        .sink
        .drain()
        .into_iter()
        .filter(|c| matches!(c, IoCompletion::EntitySaveFailed { key, .. } if key.pos == pos))
        .collect();
    assert!(!stale.is_empty(), "the old holder's entity save failed");

    h.chunks.remove_player(1, h.now);
    for _ in 0..200 {
        h.tick();
        h.complete_all();
        if h.chunks.loaded_count() == 0 {
            break;
        }
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    h.chunks.add_player(1, pos, h.now);
    h.settle();
    assert!(
        h.chunks.holders[&pos]
            .entities
            .as_ref()
            .is_some_and(|slot| slot.writable)
    );
    for completion in stale {
        h.deliver_one(completion);
    }
    assert!(
        h.chunks.holders[&pos]
            .entities
            .as_ref()
            .is_some_and(|slot| slot.writable),
        "the old holder's failure did not close the new entity slot"
    );

    // The same failure for the current holder is still applied.
    h.storage.fail_saves(Some(StorageErrorKind::Refused));
    assert!(h.save_dirty_at(2).contains(&pos));
    h.storage.complete_all();
    h.deliver();
    assert!(
        !h.chunks.holders[&pos].entities.as_ref().unwrap().writable,
        "the current holder's failure stops its entity slot"
    );
}

/// An entity record that could not be stored is tried again: storage put the older one aside,
/// so the entities in the game are all there is.
#[test]
fn entities_that_could_not_be_stored_are_saved_again() {
    for kind in [StorageErrorKind::TooLarge, StorageErrorKind::Encode] {
        let pos = ChunkPos::new(0, 0);
        let mut h = Harness::new(0, unthrottled());
        h.generator.villagers = true;
        h.chunks.add_player(1, pos, h.now);
        h.settle();
        h.storage.fail_saves(Some(kind));
        assert!(h.save_dirty_at(1).contains(&pos));
        h.storage.complete_all();
        h.deliver();
        h.storage.fail_saves(None);
        h.storage.clear_requests();
        h.save_dirty_at(2);
        h.storage.complete_all();
        assert!(
            h.storage
                .requests()
                .iter()
                .any(|r| matches!(r, Request::SaveEntities(k, ..) if k.pos == pos)),
            "{kind:?}: {:?}",
            h.storage.requests()
        );
    }
}

/// Marks the POI section of `pos` dirty with a newly placed bed at `x`.
fn make_poi_dirty(h: &mut Harness, pos: ChunkPos, x: i32) {
    let bed = plank_data::blocks::block_of_state(
        plank_data::blocks::default_state("minecraft:red_bed").unwrap(),
    )
    .unwrap()
    .state_with(&[("part", "head")])
    .unwrap();
    let air = plank_data::blocks::default_state("minecraft:air").unwrap();
    h.chunks.poi.on_block_changed(
        plank_types::BlockPos::new(pos.x * 16 + x, 0, pos.z * 16),
        air,
        bed,
    );
}

/// A POI save failure of an earlier holder must not stop the new holder's POI writes; a
/// failure of the current holder stops them.
#[test]
fn a_poi_save_failure_only_counts_for_the_holder_that_asked() {
    let pos = ChunkPos::new(0, 0);
    let mut h = Harness::new(0, unthrottled());
    h.chunks.add_player(1, pos, h.now);
    h.settle();
    h.chunks.reconcile_poi(pos);
    make_poi_dirty(&mut h, pos, 1);
    h.storage.fail_saves(Some(StorageErrorKind::TooLarge));
    assert!(h.save_dirty_at(1).contains(&pos));
    h.storage.complete_all();
    let stale: Vec<IoCompletion> = h
        .sink
        .drain()
        .into_iter()
        .filter(|c| matches!(c, IoCompletion::PoiSaveFailed { key, .. } if key.pos == pos))
        .collect();
    assert!(!stale.is_empty(), "the old holder's POI save failed");

    h.chunks.remove_player(1, h.now);
    for _ in 0..200 {
        h.tick();
        h.complete_all();
        if h.chunks.loaded_count() == 0 {
            break;
        }
    }
    assert_eq!(h.chunks.loaded_count(), 0);
    h.chunks.add_player(1, pos, h.now);
    h.settle();
    h.chunks.reconcile_poi(pos);
    for completion in stale {
        h.deliver_one(completion);
    }
    // The new holder's POI record is still written.
    h.storage.fail_saves(None);
    make_poi_dirty(&mut h, pos, 2);
    assert!(h.save_dirty_at(2).contains(&pos));
    h.storage.complete_all();
    assert!(
        h.storage.requests().contains(&Request::SavePoi(key(pos))),
        "the old holder's failure did not stop the new holder's POI save"
    );
    h.deliver();

    // A failure for the current holder stops its further POI writes.
    make_poi_dirty(&mut h, pos, 3);
    h.storage.fail_saves(Some(StorageErrorKind::TooLarge));
    h.save_dirty_at(3);
    h.storage.complete_all();
    h.deliver();
    h.storage.clear_requests();
    h.storage.fail_saves(None);
    make_poi_dirty(&mut h, pos, 4);
    h.save_dirty_at(4);
    h.storage.complete_all();
    assert!(
        !h.storage.requests().contains(&Request::SavePoi(key(pos))),
        "the current holder's failure stopped further POI writes"
    );
}

/// A blocking ensured read of a position already on its way waits for it (the official
/// `getBlockState` blocks on `getChunk`) instead of answering "not ready": the in-flight
/// load and the generation it owes both finish, and the load's own late completion is
/// dropped without touching the holder.
#[test]
fn ensure_ready_waits_for_an_in_flight_load() {
    let mut h = Harness::new(2, StorageTuning::default());
    let pos = ChunkPos::new(0, 0);
    h.chunks.add_player(1, pos, h.now);
    h.tick();
    assert!(
        matches!(h.chunks.state(pos), Some(HolderState::Loading { .. })),
        "{:?}",
        h.chunks.state(pos)
    );
    assert!(
        h.chunks
            .ensure_ready(pos, &h.storage, &h.generator, h.now, true)
    );
    assert!(h.chunks.get(pos).is_some(), "the chunk waited for is ready");
    // The load that was in flight completes afterwards: dropped, not a second load.
    h.complete_all();
    assert!(h.chunks.get(pos).is_some());
    assert_eq!(h.chunks.in_flight(), 0, "no load is left unaccounted");
}
