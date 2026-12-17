//! The chunk manager on the real storage engine: a chunk Plank may not write keeps its bytes
//! through loading, autosaves, unloading and the save at shutdown.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use plank_anvil::codec::{self, CodecContext};
use plank_anvil::{AnvilOptions, NewWorldOptions, RegionCompression, WorldPaths, inspect};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_nbt::{Compound, Tag};
use plank_ports::testing::CollectingSink;
use plank_ports::{ChunkGenerator, FlatSettings, IoCompletion, IoCompletionSink, WorldStorage};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode};
use plank_world::Chunk;

use super::*;

/// How long the test waits for storage before failing.
const TIMEOUT: Duration = Duration::from_secs(60);

fn overworld() -> &'static DimensionType {
    dimension_type("minecraft:overworld").unwrap()
}

struct EmptyGenerator;

impl ChunkGenerator for EmptyGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        Chunk::empty(pos, dimension, 0)
    }

    fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
        0
    }

    fn persistent(&self) -> bool {
        true
    }
}

fn pos_tag(x: i32, y: i32, z: i32) -> Tag {
    Tag::IntArray(vec![x, y, z])
}

/// An upgraded 1.17 chunk that was not loaded since: a diamond block, a chest with three
/// diamonds and the pending below-zero retrogen.
fn upgraded_chunk(pos: ChunkPos) -> Compound {
    let state = |name| plank_data::blocks::default_state(name).unwrap();
    let mut chunk = Chunk::empty(pos, overworld(), 0);
    let y = chunk.min_y();
    chunk.set_block(0, y, 0, state("minecraft:diamond_block"));
    chunk.set_block(1, y, 0, state("minecraft:chest"));
    let ctx = CodecContext {
        dimension: overworld(),
        source: Path::new("upgraded"),
    };
    let mut root = codec::encode_chunk(&chunk, 7, &ctx).unwrap();
    let diamonds = Compound::new()
        .with("Slot", 0i8)
        .with("id", "minecraft:diamond")
        .with("count", 3i32);
    let chest = Compound::new()
        .with("id", "minecraft:chest")
        .with("x", pos.x * 16 + 1)
        .with("y", y)
        .with("z", pos.z * 16)
        .with("Items", Tag::List(vec![Tag::Compound(diamonds)]));
    root.insert("block_entities", Tag::List(vec![Tag::Compound(chest)]));
    root.insert("Status", "minecraft:empty");
    root.insert(
        "below_zero_retrogen",
        Compound::new().with("target_status", "minecraft:spawn"),
    );
    root
}

/// The POI record of that chunk: one bed the generated stand-in does not have.
fn upgraded_poi(pos: ChunkPos) -> Compound {
    let home = Compound::new()
        .with("pos", pos_tag(pos.x * 16 + 2, -64, pos.z * 16))
        .with("type", "minecraft:home")
        .with("free_tickets", 1i32);
    let section = Compound::new()
        .with("Valid", 1i8)
        .with("Records", Tag::List(vec![Tag::Compound(home)]));
    Compound::new()
        .with("DataVersion", 5023i32)
        .with("Sections", Compound::new().with("-4", section))
}

/// Ticks the manager and feeds it what storage completes until `done` holds.
fn run_until(
    chunks: &mut ChunkManager,
    storage: &dyn WorldStorage,
    sink: &CollectingSink,
    now: &mut u64,
    mut done: impl FnMut(&ChunkManager, u64) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(chunks, *now) {
        assert!(
            Instant::now() < deadline,
            "the chunk manager did not settle"
        );
        *now += 1;
        chunks.tick(
            *now,
            &ChunkCtx {
                storage,
                generator: &EmptyGenerator,
                game_time: i64::try_from(*now).unwrap(),
                entities: None,
            },
        );
        std::thread::sleep(Duration::from_millis(1));
        for completion in sink.drain() {
            match completion {
                IoCompletion::ChunkLoaded {
                    key,
                    result,
                    entities,
                } => chunks.on_loaded_with_entities(key.pos, result, entities, *now),
                IoCompletion::PoiLoaded { key, result } => chunks.on_poi_loaded(key.pos, result),
                IoCompletion::ChunkSaveFailed { key, error } => {
                    chunks.on_save_failed(key.pos, &error);
                }
                _ => {}
            }
        }
    }
}

#[test]
fn a_chunk_waiting_for_its_below_zero_retrogen_survives_autosave_and_stop() {
    survives_autosave_and_stop(upgraded_chunk, upgraded_poi);
}

/// The POI record of a corrupt chunk is readable, so its points are in the index while the
/// generated stand-in is shown; what happens to them there must not reach the disk.
#[test]
fn a_corrupt_chunk_and_its_poi_record_survive_autosave_and_stop() {
    survives_autosave_and_stop(
        |pos| {
            let mut root = upgraded_chunk(pos);
            root.remove("below_zero_retrogen");
            root.insert("Status", "minecraft:no_such_status");
            root
        },
        upgraded_poi,
    );
}

/// Stores the chunk `root` makes with the POI record of [`upgraded_poi`], shows it to a player
/// who changes the terrain and its points of interest, autosaves, unloads, loads and stops,
/// and checks that both records are unchanged.
fn survives_autosave_and_stop(
    root: impl FnOnce(ChunkPos) -> Compound,
    poi_root: impl FnOnce(ChunkPos) -> Compound,
) {
    let pos = ChunkPos::new(0, 0);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let mut options = AnvilOptions::new(
        dir.clone(),
        "world".into(),
        NewWorldOptions {
            seed: 1,
            game_mode: GameMode::Creative,
            difficulty: Difficulty::Normal,
            hardcore: false,
            preset: plank_anvil::WorldPreset::Flat(FlatSettings::classic()),
            generate_structures: false,
            spawn_y: -60,
        },
    );
    options.io_threads = 1;
    let opened = plank_anvil::open_world(options).unwrap();
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    let poi = region.parent().unwrap().join("poi");
    for (folder, root) in [(&region, root(pos)), (&poi, poi_root(pos))] {
        std::fs::create_dir_all(folder).unwrap();
        inspect::write_raw_chunk_nbt(folder, pos, RegionCompression::Zlib, &root).unwrap();
    }
    // The neighbours share the region files, so the two records are compared, not the files.
    let stored = || {
        [&region, &poi].map(|folder| {
            let record = inspect::read_raw_record(folder, pos).unwrap();
            record.map(|record| format!("{record:?}"))
        })
    };
    let before = stored();

    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let tuning = StorageTuning {
        autosave_period_ticks: 10,
        max_autosave_chunks_per_tick: 1000,
        max_concurrent_loads_per_player: 10_000,
        max_generations_per_tick: 10_000,
        chunk_unload_delay_ticks: 5,
        ..StorageTuning::default()
    };
    let mut chunks = ChunkManager::new(LevelId::OVERWORLD, overworld(), 2, &tuning);
    let mut now = 0;
    chunks.add_player(1, pos, now);
    run_until(&mut chunks, &storage, &sink, &mut now, |chunks, _| {
        chunks.holders.values().all(ChunkHolder::is_ready)
    });
    chunks.reconcile_poi(pos);

    // A player edits the chunk; several autosaves pass.
    let edit = |chunks: &mut ChunkManager| {
        if let Some(HolderState::Ready { chunk, .. }) =
            chunks.holders.get_mut(&pos).map(|h| &mut h.state)
        {
            chunk.mark_unsaved();
        }
        // The stored bed goes and a new one is placed above it.
        let state = |name| plank_data::blocks::default_state(name).unwrap();
        let bed = plank_data::blocks::block_of_state(state("minecraft:red_bed"))
            .unwrap()
            .state_with(&[("part", "head")])
            .unwrap();
        let air = state("minecraft:air");
        let at = |y| BlockPos::new(pos.x * 16 + 2, y, pos.z * 16);
        chunks.poi.on_block_changed(at(-64), bed, air);
        chunks.poi.on_block_changed(at(-63), air, bed);
        chunks.poi.on_block_changed(at(0), air, bed);
    };
    edit(&mut chunks);
    let until = now + 50;
    run_until(&mut chunks, &storage, &sink, &mut now, |_, now| {
        now >= until
    });

    // It unloads, changed again, and loads again.
    edit(&mut chunks);
    chunks.remove_player(1, now);
    run_until(&mut chunks, &storage, &sink, &mut now, |chunks, _| {
        chunks.loaded_count() == 0
    });
    chunks.add_player(1, pos, now);
    run_until(&mut chunks, &storage, &sink, &mut now, |chunks, _| {
        chunks.holders.values().all(ChunkHolder::is_ready)
    });
    chunks.reconcile_poi(pos);

    // The stop saves every chunk and closes the world.
    edit(&mut chunks);
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &EmptyGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    });
    let report = storage.shutdown();
    assert!(report.chunks_written > 0, "the neighbours were saved");
    assert!(
        stored() == before,
        "the chunk record and the POI record are unchanged"
    );
}

#[test]
fn a_chunk_waiting_for_its_26_4_upgrade_survives_autosave_and_stop() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    survives_autosave_and_stop(upgraded_chunk_26_4, upgraded_poi_26_4);
}

/// The 26.4 form of the upgraded chunk: `retrogen` and a 4096-entry biome container.
fn upgraded_chunk_26_4(pos: ChunkPos) -> Compound {
    let mut root = upgraded_chunk(pos);
    root.remove("Status");
    root.insert("status", "minecraft:noise_biomes");
    if let Some(record) = root.remove("below_zero_retrogen") {
        root.insert("retrogen", record);
    }
    root.insert("DataVersion", 5136i32);
    if let Some(Tag::List(sections)) = root.get_mut("sections")
        && let Some(Tag::Compound(section)) = sections
            .iter_mut()
            .find(|section| matches!(section, Tag::Compound(c) if c.byte("Y") == Some(-4)))
    {
        section.insert(
            "biomes",
            Compound::new()
                .with(
                    "palette",
                    Tag::List(vec![
                        Tag::from("minecraft:plains"),
                        Tag::from("minecraft:desert"),
                    ]),
                )
                .with("data", Tag::LongArray(vec![0i64; 64])),
        );
    }
    root
}

/// A FULL 26.4 chunk with a 4096-entry biome container and no retrogen record.
fn full_chunk_4096_biomes(pos: ChunkPos) -> Compound {
    let mut root = upgraded_chunk_26_4(pos);
    root.remove("retrogen");
    root.insert("status", "minecraft:full");
    root
}

/// The 4096-entry biome container alone (a FULL chunk, no retrogen) is protected too.
#[test]
fn a_full_chunk_with_4096_biomes_survives_autosave_and_stop() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    survives_autosave_and_stop(full_chunk_4096_biomes, upgraded_poi_26_4);
}

/// The POI record of that chunk, at the 26.4 data version.
fn upgraded_poi_26_4(pos: ChunkPos) -> Compound {
    let mut root = upgraded_poi(pos);
    root.insert("DataVersion", 5136i32);
    root
}
