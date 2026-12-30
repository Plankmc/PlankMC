//! The chunk manager on the real storage engine: a chunk Plank may not write keeps its bytes
//! through loading, autosaves, unloading and the save at shutdown.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use plank_anvil::codec::{self, CodecContext};
use plank_anvil::fault::{FaultAction, FaultHook, FaultPoint};
use plank_anvil::region::{OpenMode, RegionFile, region_file_name};
use plank_anvil::{AnvilOptions, NewWorldOptions, RegionCompression, WorldPaths, inspect};
use plank_data::dimension::{DimensionType, dimension_type};
use plank_game::entity::Entity;
use plank_nbt::{Compound, Tag};
use plank_ports::testing::CollectingSink;
use plank_ports::{ChunkGenerator, FlatSettings, IoCompletion, IoCompletionSink, WorldStorage};
use plank_types::{BlockPos, ChunkPos, Difficulty, GameMode};
use plank_world::Chunk;

use super::*;

/// How long the test waits for storage before failing.
const TIMEOUT: Duration = Duration::from_secs(60);

fn overworld() -> &'static DimensionType {
    plank_mojang::testing::install_registries().expect("official server jar");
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

/// Writes `bytes`, readable or not, as the record of `pos` in `folder`.
fn write_record_bytes(folder: &Path, pos: ChunkPos, bytes: &[u8]) {
    let compressed = RegionCompression::Zlib.compress(bytes).unwrap();
    let path = folder.join(region_file_name(pos));
    let mut region = RegionFile::open(&path, OpenMode::ReadWrite)
        .unwrap()
        .unwrap();
    region
        .write(pos, RegionCompression::Zlib, &compressed, 1)
        .unwrap();
    region.close().unwrap();
}

/// Ticks the manager and feeds it what storage completes until `done` holds.
fn run_until(
    chunks: &mut ChunkManager,
    storage: &dyn WorldStorage,
    sink: &CollectingSink,
    now: &mut u64,
    done: impl FnMut(&ChunkManager, u64) -> bool,
) {
    run_with(chunks, storage, sink, now, &EmptyGenerator, None, done);
}

/// [`run_until`] with another generator.
fn run_until_with_generator(
    chunks: &mut ChunkManager,
    storage: &dyn WorldStorage,
    sink: &CollectingSink,
    now: &mut u64,
    generator: &dyn ChunkGenerator,
    done: impl FnMut(&ChunkManager, u64) -> bool,
) {
    run_with(chunks, storage, sink, now, generator, None, done);
}

/// [`run_until`] with the level's entity store, whose records are saved with their chunks.
fn run_with_entities(
    chunks: &mut ChunkManager,
    storage: &dyn WorldStorage,
    sink: &CollectingSink,
    now: &mut u64,
    entities: Option<&EntityStore>,
    done: impl FnMut(&ChunkManager, u64) -> bool,
) {
    run_with(chunks, storage, sink, now, &EmptyGenerator, entities, done);
}

/// Ticks the manager with `generator` until `done` holds.
fn run_with(
    chunks: &mut ChunkManager,
    storage: &dyn WorldStorage,
    sink: &CollectingSink,
    now: &mut u64,
    generator: &dyn ChunkGenerator,
    entities: Option<&EntityStore>,
    mut done: impl FnMut(&ChunkManager, u64) -> bool,
) -> ChunkTickStats {
    let mut stats = ChunkTickStats::default();
    let deadline = Instant::now() + TIMEOUT;
    while !done(chunks, *now) {
        assert!(
            Instant::now() < deadline,
            "the chunk manager did not settle"
        );
        *now += 1;
        let tick = chunks.tick(
            *now,
            &ChunkCtx {
                storage,
                generator,
                game_time: i64::try_from(*now).unwrap(),
                entities,
            },
        );
        stats.generated += tick.generated;
        std::thread::sleep(Duration::from_millis(1));
        for completion in sink.drain() {
            match completion {
                IoCompletion::ChunkLoaded {
                    key,
                    result,
                    entities,
                    poi,
                } => chunks.on_loaded_with_records(key.pos, result, entities, poi, *now, true),
                IoCompletion::ChunkGenerated {
                    key,
                    request,
                    chunk,
                } => chunks.on_generated(key.pos, request, chunk, *now),
                IoCompletion::RetrogenUpscaled {
                    key,
                    request,
                    values,
                } => chunks.on_retrogen_upscaled(key.pos, request, values, *now),
                IoCompletion::ChunkSaveFailed {
                    key,
                    request,
                    error,
                } => {
                    chunks.on_save_failed(key.pos, request, &error);
                }
                IoCompletion::EntitySaveFailed {
                    key,
                    request,
                    error,
                } => {
                    chunks.on_entity_save_failed(key.pos, request, &error);
                }
                IoCompletion::PoiSaveFailed {
                    key,
                    request,
                    error,
                } => {
                    chunks.on_poi_save_failed(key.pos, request, &error);
                }
                _ => {}
            }
        }
    }
    stats
}

/// Opens the world at `dir` with one storage thread, creating it the first time.
fn open(dir: &Path) -> plank_anvil::OpenedWorld {
    open_with(dir, None)
}

/// [`open`] with injected storage failures.
fn open_with(dir: &Path, fault_hook: Option<Arc<dyn FaultHook>>) -> plank_anvil::OpenedWorld {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut options = AnvilOptions::new(
        dir.to_path_buf(),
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
    options.fault_hook = fault_hook;
    plank_anvil::open_world(options).unwrap()
}

/// A manager that autosaves and unloads within a few ticks.
fn manager() -> ChunkManager {
    manager_with_view_distance(2)
}

/// [`manager`] with another view distance (the load radius is `view_distance + 2`).
fn manager_with_view_distance(view_distance: u8) -> ChunkManager {
    let tuning = StorageTuning {
        autosave_period_ticks: 10,
        max_autosave_chunks_per_tick: 1000,
        max_concurrent_loads_per_player: 10_000,
        max_generations_per_tick: 10_000,
        chunk_unload_delay_ticks: 5,
        ..StorageTuning::default()
    };
    ChunkManager::new(LevelId::OVERWORLD, overworld(), view_distance, &tuning)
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

/// A chunk of a newer Minecraft version is refused; its POI record stays too.
#[test]
fn a_refused_chunk_and_its_poi_record_survive_autosave_and_stop() {
    survives_autosave_and_stop(
        |pos| {
            let mut root = upgraded_chunk(pos);
            root.remove("below_zero_retrogen");
            root.insert("Status", "minecraft:full");
            root.insert("DataVersion", 99_999i32);
            root
        },
        upgraded_poi,
    );
}

/// The same in 26.4: a chunk of a newer Minecraft version is refused with its POI record.
#[test]
fn a_refused_26_4_chunk_and_its_poi_record_survive_autosave_and_stop() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    survives_autosave_and_stop(
        |pos| {
            let mut root = upgraded_chunk_26_4(pos);
            root.remove("retrogen");
            root.insert("status", "minecraft:full");
            root.insert("DataVersion", 99_999i32);
            root
        },
        upgraded_poi_26_4,
    );
}

/// A POI record that cannot be read does not hold its terrain back: the chunk loads with its
/// blocks, is saved again, and the record keeps its bytes.
#[test]
fn an_unreadable_poi_record_leaves_the_terrain_usable() {
    let newer = |mut root: Compound| {
        root.insert("DataVersion", 99_999i32);
        plank_nbt::to_file_bytes("", &root).unwrap()
    };
    let cut = |root: Compound| {
        let mut bytes = plank_nbt::to_file_bytes("", &root).unwrap();
        bytes.truncate(bytes.len() / 2);
        bytes
    };
    let pos = ChunkPos::new(0, 0);
    for bytes in [newer(upgraded_poi(pos)), cut(upgraded_poi(pos))] {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("world");
        let opened = open(&dir);
        let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
        let poi = region.parent().unwrap().join("poi");
        let mut root = upgraded_chunk(pos);
        root.remove("below_zero_retrogen");
        root.insert("Status", "minecraft:full");
        for folder in [&region, &poi] {
            std::fs::create_dir_all(folder).unwrap();
        }
        inspect::write_raw_chunk_nbt(&region, pos, RegionCompression::Zlib, &root).unwrap();
        write_record_bytes(&poi, pos, &bytes);
        let stored = || format!("{:?}", inspect::read_raw_record(&poi, pos).unwrap());
        let before = stored();

        let sink = CollectingSink::new();
        let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
        let mut chunks = manager();
        let mut now = 0;
        chunks.add_player(1, pos, now);
        run_until(&mut chunks, &storage, &sink, &mut now, |chunks, _| {
            chunks.holders.values().all(ChunkHolder::is_ready)
        });
        chunks.reconcile_poi(pos);
        assert!(chunks.is_persistent(pos), "the terrain is the stored one");
        let state = |name| plank_data::blocks::default_state(name).unwrap();
        let y = overworld().min_y;
        let chunk = chunks.get_mut(pos).unwrap();
        assert_eq!(chunk.block(0, y, 0), state("minecraft:diamond_block"));
        chunk.set_block(0, y, 0, state("minecraft:gold_block"));
        chunks.save_all(&ChunkCtx {
            storage: &storage,
            generator: &EmptyGenerator,
            game_time: i64::try_from(now).unwrap(),
            entities: None,
        });
        storage.shutdown();
        assert!(stored() == before, "the POI record is unchanged");
        let saved = inspect::read_chunk_nbt(&region, pos).unwrap().unwrap();
        assert!(
            format!("{saved:?}").contains("minecraft:gold_block"),
            "the terrain was saved"
        );
    }
}

/// Stores the chunk `root` makes with the POI record of [`upgraded_poi`], shows it to a player
/// who changes the terrain and its points of interest, autosaves, unloads, loads and stops,
/// and checks that both records are unchanged.
fn survives_autosave_and_stop(
    root: impl FnOnce(ChunkPos) -> Compound,
    poi_root: impl FnOnce(ChunkPos) -> Compound,
) {
    survives_autosave_and_stop_edited(root, poi_root, false);
}

/// [`survives_autosave_and_stop`]; with `edit_is_saved` the chunk loads, so the player's POI
/// edit must reach the save instead of the records staying untouched.
fn survives_autosave_and_stop_edited(
    root: impl FnOnce(ChunkPos) -> Compound,
    poi_root: impl FnOnce(ChunkPos) -> Compound,
    edit_is_saved: bool,
) {
    let pos = ChunkPos::new(0, 0);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let opened = open(&dir);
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
    let mut chunks = manager();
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
    if edit_is_saved {
        let after = stored();
        assert!(after[0].is_some(), "the chunk was saved");
        assert!(
            after[1] != before[1],
            "the player's POI edit was saved, not lost"
        );
    } else {
        assert!(
            stored() == before,
            "the chunk record and the POI record are unchanged"
        );
    }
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
    root.insert("DataVersion", 5141i32);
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

/// A FULL 26.4 chunk whose section still holds the 64 cells of a pre-26.4 save: the biomes
/// step would have to run, which needs the neighbours.
fn full_chunk_64_cell_biomes(pos: ChunkPos) -> Compound {
    let mut root = full_chunk_4096_biomes(pos);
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
                .with("data", Tag::LongArray(vec![0i64; 1])),
        );
    }
    root
}

/// A FULL 26.4 chunk with a 4096-entry biome container loads now: autosave, unload, reload
/// and stop keep it and save the player's edit.
#[test]
fn a_full_chunk_with_4096_biomes_is_kept_and_its_edit_saved() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    survives_autosave_and_stop_edited(full_chunk_4096_biomes, upgraded_poi_26_4, true);
}

/// A FULL 26.4 chunk that still holds 64-cell noise biomes waits for the biomes step:
/// nothing of it or of its POI record may be written.
#[test]
fn a_full_chunk_with_64_cell_biomes_survives_autosave_and_stop() {
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    survives_autosave_and_stop(full_chunk_64_cell_biomes, upgraded_poi_26_4);
}

/// The POI record of that chunk, at the 26.4 data version.
fn upgraded_poi_26_4(pos: ChunkPos) -> Compound {
    let mut root = upgraded_poi(pos);
    root.insert("DataVersion", 5141i32);
    root
}

const STAND: u128 = 0x0000_0001_0000_0002_0000_0003_0000_0004;

/// The entity record of that chunk: one armor stand.
fn stored_stand(pos: ChunkPos) -> Compound {
    stored_stand_named(pos, 4)
}

/// An entity record with one armor stand whose UUID ends in `last`.
fn stored_stand_named(pos: ChunkPos, last: i32) -> Compound {
    let at = [
        f64::from(pos.x * 16) + 3.5,
        -60.0,
        f64::from(pos.z * 16) + 3.5,
    ];
    let stand = Compound::new()
        .with("id", "minecraft:armor_stand")
        .with("UUID", Tag::IntArray(vec![1, 2, 3, last]))
        .with("Pos", Tag::List(at.into_iter().map(Tag::Double).collect()));
    Compound::new()
        .with("DataVersion", 5023i32)
        .with("Position", Tag::IntArray(vec![pos.x, pos.z]))
        .with("Entities", Tag::List(vec![Tag::Compound(stand)]))
}

#[test]
fn an_entity_of_a_corrupt_chunk_is_not_stored_twice() {
    the_stand_is_stored_once(|root| {
        root.insert("Status", "minecraft:no_such_status");
    });
}

#[test]
fn an_entity_of_a_refused_chunk_is_not_stored_twice() {
    the_stand_is_stored_once(|root| {
        root.insert("DataVersion", 4903i32);
    });
}

/// Stores a chunk that `damage` makes unusable, with a readable entity record. Terrain is
/// generated in its place; whatever of the record reaches the game walks into the next chunk
/// before the stop, and the world is started again.
fn the_stand_is_stored_once(damage: impl FnOnce(&mut Compound)) {
    let pos = ChunkPos::new(0, 0);
    let next = ChunkPos::new(1, 0);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let mut opened = Some(open(&dir));
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    let entities = region.parent().unwrap().join("entities");
    let mut root = upgraded_chunk(pos);
    root.remove("below_zero_retrogen");
    root.insert("Status", "minecraft:full");
    damage(&mut root);
    for (folder, root) in [(&region, root), (&entities, stored_stand(pos))] {
        std::fs::create_dir_all(folder).unwrap();
        inspect::write_raw_chunk_nbt(folder, pos, RegionCompression::Zlib, &root).unwrap();
    }
    let record = || format!("{:?}", inspect::read_raw_record(&entities, pos).unwrap());
    let before = record();

    let mut in_game = Vec::new();
    for _ in 0..2 {
        let sink = CollectingSink::new();
        let storage = opened
            .take()
            .unwrap_or_else(|| open(&dir))
            .start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
        let mut chunks = manager();
        let mut now = 0;
        chunks.add_player(1, pos, now);
        run_until(&mut chunks, &storage, &sink, &mut now, |chunks, _| {
            chunks.holders.values().all(ChunkHolder::is_ready)
        });
        // The entity phase takes the loaded records; the stands walk into the next chunk.
        let mut store = EntityStore::new();
        for (id, mut entity) in (1..).zip(chunks.items.take_arrivals()) {
            assert_eq!(entity.base.uuid, STAND);
            entity.base.id = id;
            entity.base.pos.x = f64::from(next.x * 16) + 3.5;
            store.add(entity);
        }
        in_game.push(store.iter().count());
        chunks.items.refresh_records(&store);
        chunks.save_all(&ChunkCtx {
            storage: &storage,
            generator: &EmptyGenerator,
            game_time: i64::try_from(now).unwrap(),
            entities: Some(&store),
        });
        assert_eq!(storage.shutdown().failures, 0);
    }

    let in_files: usize = [pos, next]
        .into_iter()
        .filter_map(|pos| inspect::read_chunk_nbt(&entities, pos).unwrap())
        .map(|root| root.list("Entities").map_or(0, <[Tag]>::len))
        .sum();
    assert_eq!(
        (in_files, in_game, record() == before),
        (1, vec![0, 0], true),
        "(stands in the files, stands in the game in each session, record unchanged)"
    );
}

/// Why the saves of the chunk fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failure {
    TooLarge,
    /// Two header entries share the chunk's sectors, so the slot is read and never written.
    ProtectedSlot,
    Io,
}

/// Fails the saves of one chunk while armed and counts the tries that reach the region.
#[derive(Debug)]
struct FailingSaves {
    chunk: ChunkPos,
    action: FaultAction,
    armed: AtomicBool,
    tries: AtomicUsize,
}

impl FaultHook for FailingSaves {
    fn before(&self, point: FaultPoint) -> FaultAction {
        if point != FaultPoint::ChunkSave(plank_ports::ChunkKey::overworld(self.chunk)) {
            return FaultAction::Proceed;
        }
        self.tries.fetch_add(1, Ordering::SeqCst);
        if self.armed.load(Ordering::SeqCst) {
            self.action
        } else {
            FaultAction::Proceed
        }
    }
}

/// How the chunk leaves the game after its save failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaves {
    Unloads,
    Stops,
}

/// What is left after a failed chunk save: the stands in the record of the chunk and of the next
/// one, the stands in the game after a restart, whether the last edit of the chunk is stored,
/// and how many saves of the chunk reached its region.
#[derive(Debug, PartialEq, Eq)]
struct Outcome {
    in_chunk: Vec<i32>,
    in_next: Vec<i32>,
    in_game: Vec<i32>,
    edit_stored: bool,
    tries: usize,
}

const CHUNK: ChunkPos = ChunkPos::new(0, 0);
const NEXT: ChunkPos = ChunkPos::new(1, 0);

/// Stores [`CHUNK`] with stand 4 and the entity record of [`NEXT`] with stand 5. A `protected`
/// slot shares its sectors with another header entry.
fn plant_two_stands(dir: &Path, protected: bool) {
    let region = WorldPaths::new(dir).region_dir(LevelId::OVERWORLD);
    let entities = region.parent().unwrap().join("entities");
    let mut root = upgraded_chunk(CHUNK);
    root.remove("below_zero_retrogen");
    root.insert("Status", "minecraft:full");
    for (folder, at, root) in [
        (&region, CHUNK, root),
        (&entities, CHUNK, stored_stand_named(CHUNK, 4)),
        (&entities, NEXT, stored_stand_named(NEXT, 5)),
    ] {
        std::fs::create_dir_all(folder).unwrap();
        inspect::write_raw_chunk_nbt(folder, at, RegionCompression::Zlib, &root).unwrap();
    }
    if protected {
        // The unused last entry of the header points at the sectors of chunk (0, 0).
        let file = region.join("r.0.0.mca");
        let mut bytes = std::fs::read(&file).unwrap();
        bytes.copy_within(0..4, 1023 * 4);
        std::fs::write(&file, bytes).unwrap();
    }
}

/// Reads the two entity records, then starts the world again and looks at the game.
fn what_is_left(dir: &Path, tries: usize) -> Outcome {
    let region = WorldPaths::new(dir).region_dir(LevelId::OVERWORLD);
    let entities = region.parent().unwrap().join("entities");
    let stands = |at: ChunkPos| -> Vec<i32> {
        inspect::read_chunk_nbt(&entities, at)
            .unwrap()
            .iter()
            .flat_map(|root| root.list("Entities").unwrap_or_default().iter())
            .map(
                |entity| match entity.as_compound().and_then(|entity| entity.get("UUID")) {
                    Some(Tag::IntArray(uuid)) => uuid[3],
                    other => panic!("the stand has a UUID: {other:?}"),
                },
            )
            .collect()
    };
    let (in_chunk, in_next) = (stands(CHUNK), stands(NEXT));

    let sink = CollectingSink::new();
    let storage = open(dir).start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let mut now = 0;
    chunks.add_player(1, CHUNK, now);
    run_until(&mut chunks, &storage, &sink, &mut now, |chunks, _| {
        chunks.holders.values().all(ChunkHolder::is_ready)
    });
    let mut in_game: Vec<i32> = chunks
        .items
        .take_arrivals()
        .iter()
        .map(|entity| i32::try_from(entity.base.uuid & 0xFFFF_FFFF).unwrap())
        .collect();
    in_game.sort_unstable();
    let gold = plank_data::blocks::default_state("minecraft:gold_block").unwrap();
    let edit_stored = chunks.get(CHUNK).unwrap().block(5, 0, 5) == gold;
    storage.shutdown();
    Outcome {
        in_chunk,
        in_next,
        in_game,
        edit_stored,
        tries,
    }
}

/// Ticks until the chunk manager knows that [`CHUNK`] cannot be saved. How long that takes depends
/// on the host: a save asked for before the failure arrives makes it the failure of an older save,
/// which is ignored, and is one try more.
fn until_the_failure_is_known(
    chunks: &mut ChunkManager,
    storage: &dyn WorldStorage,
    sink: &CollectingSink,
    now: &mut u64,
    store: &EntityStore,
) {
    run_with_entities(chunks, storage, sink, now, Some(store), |chunks, _| {
        matches!(
            chunks.holders.get(&CHUNK).map(|holder| &holder.state),
            Some(HolderState::Ready {
                persistence: Persistence::Volatile(_),
                ..
            })
        )
    });
}

/// A chunk with stand 4 and its neighbour with stand 5 are loaded. The save of the chunk fails,
/// then the two stands change places, the chunk is edited again and several autosaves pass.
/// `heals` ends the failure before the chunk leaves the game.
fn after_a_failed_save(failure: Failure, leaves: Leaves, heals: bool) -> Outcome {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let hook = Arc::new(FailingSaves {
        chunk: CHUNK,
        action: match failure {
            Failure::TooLarge => FaultAction::TooLarge,
            Failure::ProtectedSlot => FaultAction::Proceed,
            Failure::Io => FaultAction::IoError,
        },
        armed: AtomicBool::new(true),
        tries: AtomicUsize::new(0),
    });
    let opened = open_with(&dir, Some(Arc::clone(&hook) as Arc<dyn FaultHook>));
    plant_two_stands(&dir, failure == Failure::ProtectedSlot);

    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let mut now = 0;
    chunks.add_player(1, CHUNK, now);
    run_until(&mut chunks, &storage, &sink, &mut now, |chunks, _| {
        chunks.holders.values().all(ChunkHolder::is_ready)
    });
    let mut store = EntityStore::new();
    for (id, mut entity) in (1..).zip(chunks.items.take_arrivals()) {
        entity.base.id = id;
        store.add(entity);
    }
    chunks.items.refresh_records(&store);
    let edit = |chunks: &mut ChunkManager, block: &str| {
        let state = plank_data::blocks::default_state(block).unwrap();
        let Some(HolderState::Ready { chunk, .. }) =
            chunks.holders.get_mut(&CHUNK).map(|h| &mut h.state)
        else {
            panic!("the chunk is ready");
        };
        chunk.set_block(5, 0, 5, state);
    };
    let autosaves = |chunks: &mut ChunkManager, store: &EntityStore, now: &mut u64| {
        let until = *now + 50;
        run_with_entities(chunks, &storage, &sink, now, Some(store), |_, now| {
            now >= until
        });
    };
    edit(&mut chunks, "minecraft:stone");
    autosaves(&mut chunks, &store, &mut now);
    if failure == Failure::Io {
        // How many autosaves pass in a fixed window depends on how fast the host drains
        // the disk completions (a failed save is only retried after its failure arrived):
        // wait for the retry on the game clock instead, with a tick budget.
        let deadline = now + 1_000;
        run_with_entities(
            &mut chunks,
            &storage,
            &sink,
            &mut now,
            Some(&store),
            |_, now| now >= deadline || hook.tries.load(Ordering::SeqCst) > 2,
        );
    } else {
        until_the_failure_is_known(&mut chunks, &storage, &sink, &mut now, &store);
    }

    let ids: Vec<i32> = store.iter().map(Entity::id).collect();
    assert_eq!(ids.len(), 2, "both stands are in the game");
    for id in ids {
        let base = &mut store.get_mut(id).unwrap().base;
        let from_chunk = base.pos.x < 16.0;
        base.pos.x += if from_chunk { 16.0 } else { -16.0 };
    }
    chunks.items.refresh_records(&store);
    edit(&mut chunks, "minecraft:gold_block");
    autosaves(&mut chunks, &store, &mut now);

    hook.armed.store(!heals, Ordering::SeqCst);
    if leaves == Leaves::Unloads {
        chunks.remove_player(1, now);
        run_with_entities(
            &mut chunks,
            &storage,
            &sink,
            &mut now,
            Some(&store),
            |chunks, _| chunks.loaded_count() == 0,
        );
        store = EntityStore::new();
        chunks.items.refresh_records(&store);
    }
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &EmptyGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: Some(&store),
    });
    storage.shutdown();
    let tries = hook.tries.load(Ordering::SeqCst);

    what_is_left(&dir, tries)
}

/// Every stand is stored once, where it stands.
fn stands_right(edit_stored: bool, tries: usize) -> Outcome {
    Outcome {
        in_chunk: vec![5],
        in_next: vec![4],
        in_game: vec![4, 5],
        edit_stored,
        tries,
    }
}

/// The chunk is tried once more when it leaves the game, not at every autosave.
#[test]
fn entities_of_a_chunk_that_stays_too_large_are_stored_once() {
    for leaves in [Leaves::Unloads, Leaves::Stops] {
        let outcome = after_a_failed_save(Failure::TooLarge, leaves, false);
        assert_eq!(outcome, stands_right(false, 2), "{leaves:?}");
    }
}

/// The last try stores a chunk that shrank again.
#[test]
fn a_chunk_that_is_no_longer_too_large_is_stored_when_it_leaves() {
    for leaves in [Leaves::Unloads, Leaves::Stops] {
        let outcome = after_a_failed_save(Failure::TooLarge, leaves, true);
        assert_eq!(outcome, stands_right(true, 2), "{leaves:?}");
    }
}

/// A protected slot is never tried again.
#[test]
fn entities_of_a_chunk_whose_slot_is_protected_are_stored_once() {
    for leaves in [Leaves::Unloads, Leaves::Stops] {
        let outcome = after_a_failed_save(Failure::ProtectedSlot, leaves, false);
        assert_eq!(outcome, stands_right(false, 1), "{leaves:?}");
    }
}

/// An I/O error does not stop the saves: the chunk and its entities are stored once the disk
/// works again.
#[test]
fn entities_of_a_chunk_whose_disk_failed_are_stored_once() {
    for leaves in [Leaves::Unloads, Leaves::Stops] {
        let mut outcome = after_a_failed_save(Failure::Io, leaves, true);
        assert!(outcome.tries > 2, "every autosave tries again");
        outcome.tries = 0;
        assert_eq!(outcome, stands_right(true, 0), "{leaves:?}");
    }
}

// --- the 26.4 retrogen step through the chunk manager ---------------------------------------

/// A generator with the 26.4 biomes step: every section becomes plains.
struct UpscaleGenerator;

impl ChunkGenerator for UpscaleGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        Chunk::empty(pos, dimension, 0)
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
        _pos: ChunkPos,
        _dimension: &'static DimensionType,
        sections: std::ops::Range<i32>,
        _stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        _finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        let count = usize::try_from(sections.end - sections.start).unwrap_or(0);
        // Two biomes per section (lower half plains, upper half desert): a palette of two.
        let section = (0..4096).map(|at| u32::from((at >> 8) >= 8)).collect();
        Some(vec![section; count])
    }
}

/// A stored 26.4 chunk that only owes the biomes step: status `noise_biomes`, a `retrogen`
/// for `full` with `biomes` to rerun, block biomes in the sections and 64-cell noise biomes
/// beside them.
fn retrogen_ready_chunk(pos: ChunkPos) -> Compound {
    use plank_data::GameVersion;
    plank_mojang::testing::install_registries().expect("official server jar");
    let plains = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of("minecraft:plains")
        .unwrap();
    let desert = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .unwrap()
        .id_of("minecraft:desert")
        .unwrap();
    let mut chunk = Chunk::empty_for(GameVersion::V26_4, pos, overworld(), plains);
    for index in 0..chunk.sections().len() {
        let section = chunk.section_mut(index).unwrap();
        for y in 0..16 {
            for z in 0..16 {
                for x in 0..16 {
                    // A biome border at the middle of every section.
                    section.set_biome(x, y, z, if y < 8 { plains } else { desert });
                }
            }
        }
    }
    let ctx = CodecContext {
        dimension: overworld(),
        source: Path::new("retrogen"),
    };
    let mut root = codec::encode_chunk(&chunk, 7, &ctx).unwrap();
    root.insert("status", "minecraft:noise_biomes");
    root.insert(
        "retrogen",
        Compound::new()
            .with("target_status", "minecraft:full")
            .with(
                "statuses_to_rerun",
                Tag::List(vec![Tag::from("minecraft:biomes")]),
            ),
    );
    if let Some(Tag::List(sections)) = root.get_mut("sections") {
        for section in sections.iter_mut() {
            if let Tag::Compound(section) = section {
                section.insert(
                    "noise_biomes",
                    Compound::new()
                        .with(
                            "palette",
                            Tag::List(vec![
                                Tag::from("minecraft:plains"),
                                Tag::from("minecraft:desert"),
                            ]),
                        )
                        .with("data", Tag::LongArray(vec![0i64; 1])),
                );
            }
        }
    }
    root
}

/// The section with `Y` in a stored chunk record.
fn section_y(root: &Compound, y: i8) -> &Compound {
    let Some(Tag::List(sections)) = root.get("sections") else {
        panic!("no sections");
    };
    sections
        .iter()
        .find_map(|section| match section {
            Tag::Compound(section) if section.byte("Y") == Some(y) => Some(section),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no section {y}"))
}

/// A stored 26.4 chunk with a supported retrogen goes through the chunk manager: the biomes
/// step runs, the record goes and the chunk saves as a full one with 4096 block biomes.
#[test]
fn a_26_4_retrogen_runs_the_biomes_step_and_saves_full() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let pos = ChunkPos::new(0, 0);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let opened = open(&dir);
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    std::fs::create_dir_all(&region).unwrap();
    inspect::write_raw_chunk_nbt(
        &region,
        pos,
        RegionCompression::Zlib,
        &retrogen_ready_chunk(pos),
    )
    .unwrap();

    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let mut now = 0;
    chunks.add_player(1, pos, now);
    run_until_with_generator(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        |chunks, _| chunks.holders.values().all(ChunkHolder::is_ready),
    );
    // The step ran: the holder is full and carries no retrogen any more.
    let chunk = chunks.get(pos).unwrap();
    assert!(chunk.has_block_biomes());
    assert!(chunk.carried().root().get("retrogen").is_none());
    // Writing biomes never makes a loaded chunk's heightmaps stale.
    assert!(!chunk.heightmaps_stale());
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &UpscaleGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    });
    storage.shutdown();

    let saved = inspect::read_chunk_nbt(&region, pos).unwrap().unwrap();
    assert_eq!(saved.string("status"), Some("minecraft:full"));
    assert!(!saved.contains_key("retrogen"));
    let section = section_y(&saved, -4);
    assert!(!section.contains_key("noise_biomes"));
    let biomes = section.compound("biomes").unwrap();
    assert_eq!(biomes.long_array("data").map(<[_]>::len), Some(64));
}

/// Runs a stored 26.4 record that owes its biomes step through the chunk manager, as the app
/// does after the 26.3 upgrade, and returns the finished chunk's final heightmaps (the chunk is
/// all air, so every column of every final kind must be 0 once they are computed again).
fn finished_final_heightmaps(record: &Compound) -> Vec<(plank_world::HeightmapKind, Vec<u16>)> {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let pos = ChunkPos::new(0, 0);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let opened = open(&dir);
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    std::fs::create_dir_all(&region).unwrap();
    inspect::write_raw_chunk_nbt(&region, pos, RegionCompression::Zlib, record).unwrap();
    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let mut now = 0;
    chunks.add_player(1, pos, now);
    run_until_with_generator(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        |chunks, _| chunks.holders.values().all(ChunkHolder::is_ready),
    );
    let chunk = chunks.get(pos).unwrap();
    assert!(chunk.carried().root().get("retrogen").is_none());
    let maps = plank_world::HeightmapKind::FINAL
        .iter()
        .map(|kind| {
            let map = chunk.heightmaps().get(*kind).expect("a final heightmap");
            (
                *kind,
                (0..256)
                    .map(|i| u16::try_from(map.get(i)).unwrap())
                    .collect(),
            )
        })
        .collect();
    storage.shutdown();
    maps
}

/// The 26.3 conversion turns a full chunk into `noise_biomes` plus a retrogen record that the
/// app finishes. Whatever heightmaps the record holds (none, which is what the upgrade leaves,
/// or deliberately wrong ones in a record stamped 5136), the finished chunk has all four final
/// heightmaps equal to freshly computed ones.
#[test]
fn a_converted_chunk_finishes_with_freshly_computed_heightmaps() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let pos = ChunkPos::new(0, 0);
    let wrong = |root: &mut Compound| {
        let mut maps = Compound::new();
        for name in [
            "WORLD_SURFACE",
            "OCEAN_FLOOR",
            "MOTION_BLOCKING",
            "MOTION_BLOCKING_NO_LEAVES",
        ] {
            maps.insert(name, Tag::LongArray(vec![-1; 37]));
        }
        root.insert("Heightmaps", maps);
    };
    // The upgrade's own output: wrong maps cleared, stamped 5141.
    let mut converted = retrogen_ready_chunk(pos);
    wrong(&mut converted);
    plank_anvil::upgrade::clear_heightmaps(&mut converted);
    converted.insert("DataVersion", 5141i32);
    // A record without the compound at all.
    let mut bare = retrogen_ready_chunk(pos);
    bare.remove("Heightmaps");
    bare.insert("DataVersion", 5141i32);
    // A lazily upgraded 26.4 record that still holds wrong maps.
    let mut lazy = retrogen_ready_chunk(pos);
    wrong(&mut lazy);
    lazy.insert("DataVersion", 5136i32);
    for (name, record) in [("converted", converted), ("bare", bare), ("lazy", lazy)] {
        for (kind, columns) in finished_final_heightmaps(&record) {
            assert!(
                columns.iter().all(|&value| value == 0),
                "{name} {kind:?}: {columns:?}"
            );
        }
    }
}

/// The same chunk beside a generator that cannot run the step: it waits, autosaves and the
/// server stops, and the stored record is unchanged (no half done chunk).
#[test]
fn a_26_4_retrogen_that_cannot_run_is_never_written() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let pos = ChunkPos::new(0, 0);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let opened = open(&dir);
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    std::fs::create_dir_all(&region).unwrap();
    inspect::write_raw_chunk_nbt(
        &region,
        pos,
        RegionCompression::Zlib,
        &retrogen_ready_chunk(pos),
    )
    .unwrap();
    let stored = || format!("{:?}", inspect::read_raw_record(&region, pos).unwrap());
    let before = stored();

    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let mut now = 0;
    chunks.add_player(1, pos, now);
    // EmptyGenerator has no biomes step: the retrogen waits.
    let until = now + 60;
    run_until(&mut chunks, &storage, &sink, &mut now, |_, now| {
        now >= until
    });
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &EmptyGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    });
    storage.shutdown();
    assert_eq!(stored(), before, "the record is unchanged");
}

/// Every block biome of a chunk, section by section.
fn all_block_biomes(chunk: &Chunk) -> Vec<u32> {
    let mut all = Vec::new();
    for section in chunk.sections() {
        assert_eq!(
            section.biomes().kind(),
            plank_world::ContainerKind::BlockBiomes
        );
        for at in 0..plank_world::ContainerKind::BlockBiomes.size() {
            all.push(section.biomes().get(at));
        }
    }
    all
}

/// The kept form of the 26.4 retrogen: a chunk whose step ran while a neighbour still owes
/// it is stored at status `features` with its noise and record, keeps the player's edit, and
/// a restart loads it ready without running the step again.
#[test]
fn a_kept_26_4_retrogen_reloads_ready_without_running_its_step() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let opened = open(&dir);
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    std::fs::create_dir_all(&region).unwrap();
    let a = ChunkPos::new(2, 0);
    // Outside the 5 x 5 view of (0, 0): read once, never stepped, so A keeps its noise.
    let b = ChunkPos::new(3, 0);
    for pos in [a, b] {
        inspect::write_raw_chunk_nbt(
            &region,
            pos,
            RegionCompression::Zlib,
            &retrogen_ready_chunk(pos),
        )
        .unwrap();
    }
    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager_with_view_distance(0);
    let mut now = 0;
    chunks.add_player(1, ChunkPos::new(0, 0), now);
    run_until_with_generator(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        |chunks, _| chunks.is_ready(a),
    );
    // The step ran but B still owes its own: A is kept in the official form.
    assert_eq!(
        chunks.get(a).unwrap().carried().root().string("status"),
        Some("minecraft:features")
    );
    let biomes = all_block_biomes(chunks.get(a).unwrap());
    let state = plank_data::blocks::default_state("minecraft:gold_block").unwrap();
    chunks
        .get_mut(a)
        .unwrap()
        .set_block(0, overworld().min_y, 0, state);
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &UpscaleGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    });
    storage.shutdown();

    let saved = inspect::read_chunk_nbt(&region, a).unwrap().unwrap();
    assert_eq!(
        saved.string("status"),
        Some("minecraft:features"),
        "the kept form status the official server finishes without rerunning terrain"
    );
    assert!(saved.contains_key("retrogen"), "the record is kept");
    assert!(
        section_y(&saved, -4).contains_key("noise_biomes"),
        "the noise is kept"
    );

    // A restart: the kept form loads ready, the step does not run again.
    let sink = CollectingSink::new();
    let storage = open(&dir).start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager_with_view_distance(0);
    let mut now = 0;
    chunks.add_player(1, ChunkPos::new(0, 0), now);
    run_until_with_generator(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        |chunks, _| chunks.is_ready(a),
    );
    let reloaded = chunks.get(a).unwrap();
    assert_eq!(
        all_block_biomes(reloaded),
        biomes,
        "the block biomes are kept"
    );
    assert_eq!(
        reloaded.block(0, overworld().min_y, 0),
        state,
        "the player's edit is kept"
    );
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &UpscaleGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    });
    storage.shutdown();
}

/// A stored 26.4 chunk with its light and a POI record: the biomes step keeps the stored
/// light (it is not computed anew) and the valid POI section is neither scanned nor
/// replaced by the empty terrain around it.
#[test]
fn a_26_4_retrogen_keeps_its_stored_light_and_poi_record() {
    plank_mojang::testing::install_registries().expect("official server jar");
    plank_data::game_data::install(plank_data::GameVersion::V26_4);
    let pos = ChunkPos::new(0, 0);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    let opened = open(&dir);
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    let poi = region.parent().unwrap().join("poi");
    std::fs::create_dir_all(&region).unwrap();
    std::fs::create_dir_all(&poi).unwrap();
    let mut root = retrogen_ready_chunk(pos);
    root.insert("isLightOn", false);
    root.insert("starlight.light_version", 10i32);
    let mut section = section_y(&root, -4).clone();
    section.insert("BlockLight", Tag::ByteArray(vec![0x77i8; 2048]));
    section.insert("starlight.blocklight_state", 2i32);
    replace_section(&mut root, -4, section);
    inspect::write_raw_chunk_nbt(&region, pos, RegionCompression::Zlib, &root).unwrap();
    inspect::write_raw_chunk_nbt(&poi, pos, RegionCompression::Zlib, &upgraded_poi_26_4(pos))
        .unwrap();
    let before_poi = format!("{:?}", inspect::read_raw_record(&poi, pos).unwrap());

    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let mut now = 0;
    chunks.add_player(1, pos, now);
    run_until_with_generator(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        |chunks, _| chunks.is_ready(pos),
    );
    let chunk = chunks.get(pos).unwrap();
    assert_eq!(
        chunk.light().origin(),
        plank_world::LightOrigin::Trusted,
        "the stored light is trusted"
    );
    let kept = chunk
        .light()
        .block()
        .iter()
        .any(|nibble| nibble.layer().is_some_and(|layer| layer.get(8, 4, 8) == 7));
    assert!(kept, "the stored light level is kept, not computed anew");
    let home = BlockPos::new(pos.x * 16 + 2, -64, pos.z * 16);
    assert!(
        chunks.poi.get_type(home).is_some(),
        "the valid POI record is trusted, not scanned anew from the empty terrain"
    );
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &UpscaleGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: None,
    });
    storage.shutdown();
    assert_eq!(
        format!("{:?}", inspect::read_raw_record(&poi, pos).unwrap()),
        before_poi,
        "the POI record is not replaced"
    );
    let saved = inspect::read_chunk_nbt(&region, pos).unwrap().unwrap();
    assert!(saved.contains_key("isLightOn"));
    let saved_section = section_y(&saved, -4);
    assert!(
        saved_section.byte_array("BlockLight").is_some(),
        "the kept light is written back"
    );
}

/// Replaces the section with `Y == y` in a stored chunk root, creating it if absent.
fn replace_section(root: &mut Compound, y: i8, section: Compound) {
    let Some(Tag::List(sections)) = root.get_mut("sections") else {
        panic!("no sections");
    };
    for item in sections.iter_mut() {
        if let Tag::Compound(existing) = item
            && existing.byte("Y") == Some(y)
        {
            *item = Tag::Compound(section);
            return;
        }
    }
    sections.push(Tag::Compound(section.with("Y", y)));
}

/// The retrogen biomes step counts as a generated chunk on the tick-thread path; with the
/// generation pool the worker does it and the tick stats count nothing.
#[test]
fn a_retrogen_generation_counts_only_on_the_tick_thread_path() {
    let count = |with_pool: bool| {
        plank_data::game_data::install(plank_data::GameVersion::V26_4);
        let pos = ChunkPos::new(0, 0);
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("world");
        let opened = open(&dir);
        let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
        std::fs::create_dir_all(&region).unwrap();
        for x in -2..=2 {
            for z in -2..=2 {
                let at = ChunkPos::new(x, z);
                let root = if at == pos {
                    retrogen_ready_chunk(at)
                } else {
                    full_chunk_4096_biomes(at)
                };
                inspect::write_raw_chunk_nbt(&region, at, RegionCompression::Zlib, &root).unwrap();
            }
        }
        let sink = CollectingSink::new();
        let sink_dyn = Arc::clone(&sink) as Arc<dyn IoCompletionSink>;
        let storage = opened.start(sink_dyn.clone());
        let mut chunks = manager_with_view_distance(0);
        let mut now = 0;
        chunks.add_player(1, pos, now);
        let dynamic: Arc<dyn ChunkGenerator> = Arc::new(UpscaleGenerator);
        if with_pool {
            let pool = super::GenerationPool::new(&sink_dyn, 2);
            chunks.offload_generation(pool.queue(&dynamic));
        }
        let stats = run_with(
            &mut chunks,
            &storage,
            &sink,
            &mut now,
            dynamic.as_ref(),
            None,
            |chunks, _| chunks.is_ready(pos),
        );
        storage.shutdown();
        stats.generated
    };
    assert_eq!(count(false), 1, "the tick-thread biomes step is counted");
    assert_eq!(count(true), 0, "the worker path counts no generation");
}

// --- a 26.3 world upgraded with chunks that were still being generated ------------------------

/// Every status a 26.3 world stores, in generation order, and whether the stored blocks of
/// such a chunk are its content (`light` and later) or what generation had written so far.
const STATUSES_26_3: [(&str, bool); 10] = [
    ("minecraft:empty", false),
    ("minecraft:structure_starts", false),
    ("minecraft:structure_references", false),
    ("minecraft:biomes", false),
    ("minecraft:terrain", false),
    ("minecraft:features", false),
    ("minecraft:initialize_light", false),
    ("minecraft:light", true),
    ("minecraft:spawn", true),
    ("minecraft:full", true),
];

/// Where the chunk of the status at `index` is stored.
fn status_pos(index: usize) -> ChunkPos {
    let index = i32::try_from(index).unwrap();
    ChunkPos::new(index % 5 - 2, index / 5 - 1)
}

/// A 26.3 chunk record at `status`: diamond blocks in the lowest section, an inhabited time,
/// structure references and, below `full`, a generated entity and a point of interest.
fn chunk_26_3(pos: ChunkPos, status: &str) -> Compound {
    let section = Compound::new()
        .with("Y", -4i8)
        .with(
            "block_states",
            Compound::new().with(
                "palette",
                Tag::List(vec![Tag::from("minecraft:diamond_block")]),
            ),
        )
        .with(
            "biomes",
            Compound::new().with("palette", Tag::List(vec![Tag::from("minecraft:plains")])),
        );
    let references = Compound::new().with("minecraft:village_plains", Tag::LongArray(vec![0x1234]));
    let mut root = Compound::new()
        .with("DataVersion", 5023i32)
        .with("xPos", pos.x)
        .with("yPos", -4i32)
        .with("zPos", pos.z)
        .with("Status", status)
        .with("InhabitedTime", 42i64)
        .with("LastUpdate", 1i64)
        .with("sections", Tag::List(vec![Tag::Compound(section)]))
        .with(
            "structures",
            Compound::new()
                .with("starts", Compound::new())
                .with("References", references),
        );
    if status != "minecraft:full" {
        root.insert(
            "entities",
            Tag::List(vec![Tag::Compound(stored_stand_of(
                pos,
                pos.x + 2 + 8 * (pos.z + 1),
            ))]),
        );
    }
    root
}

/// The armor stand of [`stored_stand_named`], alone.
fn stored_stand_of(pos: ChunkPos, last: i32) -> Compound {
    let record = stored_stand_named(pos, last);
    record.list("Entities").unwrap()[0]
        .as_compound()
        .unwrap()
        .clone()
}

/// The upgraded chunk of every status takes a block and keeps it over an unload and a
/// reload, as the same chunk does in 26.3 mode: no chunk of the upgraded world is served
/// from memory only.
#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one world through upgrade, edit and reload"
)]
fn chunks_still_being_generated_are_saved_after_the_upgrade() {
    use plank_data::GameVersion;

    plank_data::game_data::install(GameVersion::V26_4);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    drop(open(&dir));
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    std::fs::create_dir_all(&region).unwrap();
    let poi = region.parent().unwrap().join("poi");
    std::fs::create_dir_all(&poi).unwrap();
    for (index, (status, _)) in STATUSES_26_3.iter().enumerate() {
        let pos = status_pos(index);
        let root = chunk_26_3(pos, status);
        inspect::write_raw_chunk_nbt(&region, pos, RegionCompression::Zlib, &root).unwrap();
    }
    // A bed the generated chunk will not have.
    let terrain = status_pos(4);
    inspect::write_raw_chunk_nbt(
        &poi,
        terrain,
        RegionCompression::Zlib,
        &upgraded_poi(terrain),
    )
    .unwrap();
    plank_anvil::upgrade::upgrade_world(&dir, GameVersion::V26_3, GameVersion::V26_4).unwrap();

    let positions: Vec<ChunkPos> = (0..STATUSES_26_3.len()).map(status_pos).collect();
    let diamond = plank_data::blocks::default_state("minecraft:diamond_block").unwrap();
    let gold = plank_data::blocks::default_state("minecraft:gold_block").unwrap();
    let y = overworld().min_y;
    let opened = open(&dir);
    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let entities = EntityStore::new();
    let mut now = 0;
    let ready = |chunks: &ChunkManager, _: u64| positions.iter().all(|&pos| chunks.is_ready(pos));
    chunks.add_player(1, ChunkPos::new(0, 0), now);
    run_with(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        Some(&entities),
        ready,
    );
    for (index, &(status, stored)) in STATUSES_26_3.iter().enumerate() {
        let pos = positions[index];
        chunks.reconcile_poi(pos);
        assert!(chunks.is_persistent(pos), "{status} is saved");
        let chunk = chunks.get_mut(pos).unwrap();
        assert_eq!(chunk.block(0, y, 0) == diamond, stored, "{status}");
        assert_eq!(chunk.inhabited_time(), 42, "{status}");
        chunk.set_block(5, y + 100, 5, gold);
    }
    chunks.remove_player(1, now);
    run_with(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        Some(&entities),
        |chunks, _| chunks.loaded_count() == 0,
    );
    chunks.add_player(1, ChunkPos::new(0, 0), now);
    run_with(
        &mut chunks,
        &storage,
        &sink,
        &mut now,
        &UpscaleGenerator,
        Some(&entities),
        ready,
    );
    for (index, &(status, stored)) in STATUSES_26_3.iter().enumerate() {
        let pos = positions[index];
        let chunk = chunks.get_mut(pos).unwrap();
        assert_eq!(
            chunk.block(5, y + 100, 5),
            gold,
            "{status}: the placed block"
        );
        assert_eq!(chunk.block(0, y, 0) == diamond, stored, "{status}");
        assert_eq!(chunk.inhabited_time(), 42, "{status}");
    }
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &UpscaleGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: Some(&entities),
    });
    storage.shutdown();

    let stored_entities = region.parent().unwrap().join("entities");
    for (index, &(status, stored)) in STATUSES_26_3.iter().enumerate() {
        let pos = positions[index];
        let record = inspect::read_chunk_nbt(&region, pos).unwrap().unwrap();
        assert!(
            format!("{:?}", record.compound("structures")).contains("village_plains"),
            "{status}: the structure references are carried"
        );
        // The entities a proto chunk held go with it, as in 26.3 mode; the ones of a chunk
        // read from its blocks reach the entity record.
        let stands = inspect::read_chunk_nbt(&stored_entities, pos)
            .unwrap()
            .and_then(|root| root.list("Entities").map(<[Tag]>::len))
            .unwrap_or(0);
        let expected = usize::from(stored && status != "minecraft:full");
        assert_eq!(stands, expected, "{status}: stored entities");
    }
    // The record may be gone altogether: nothing is left to store for the chunk.
    let points = inspect::read_chunk_nbt(&poi, terrain).unwrap();
    assert!(
        !format!("{points:?}").contains("minecraft:home"),
        "the point of interest of the replaced blocks is gone: {points:?}"
    );
}

/// Loads the chunks around the origin, edits the chunk at `pos`, unloads, loads and edits
/// again, and stops.
fn play_twice_and_stop(dir: &Path, pos: ChunkPos) {
    let gold = plank_data::blocks::default_state("minecraft:gold_block").unwrap();
    let opened = open(dir);
    let sink = CollectingSink::new();
    let storage = opened.start(Arc::clone(&sink) as Arc<dyn IoCompletionSink>);
    let mut chunks = manager();
    let entities = EntityStore::new();
    let mut now = 0;
    for round in 0..2 {
        chunks.add_player(1, pos, now);
        run_with(
            &mut chunks,
            &storage,
            &sink,
            &mut now,
            &UpscaleGenerator,
            Some(&entities),
            |chunks, _| chunks.holders.values().all(ChunkHolder::is_ready),
        );
        chunks
            .get_mut(pos)
            .unwrap()
            .set_block(round, overworld().min_y + 100, 0, gold);
        if round == 0 {
            chunks.remove_player(1, now);
            run_with(
                &mut chunks,
                &storage,
                &sink,
                &mut now,
                &UpscaleGenerator,
                Some(&entities),
                |chunks, _| chunks.loaded_count() == 0,
            );
        }
    }
    chunks.save_all(&ChunkCtx {
        storage: &storage,
        generator: &UpscaleGenerator,
        game_time: i64::try_from(now).unwrap(),
        entities: Some(&entities),
    });
    storage.shutdown();
}

/// A record in the entity folder of a chunk that is generated anew is not part of what is
/// replaced: it is loaded into the new chunk and stored once.
#[test]
fn an_entity_record_of_a_chunk_generated_anew_is_kept_once() {
    use plank_data::GameVersion;

    plank_data::game_data::install(GameVersion::V26_4);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    drop(open(&dir));
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    let entities = region.parent().unwrap().join("entities");
    let pos = ChunkPos::new(0, 0);
    let mut root = chunk_26_3(pos, "minecraft:terrain");
    root.remove("entities");
    for (folder, record) in [(&region, root), (&entities, stored_stand(pos))] {
        std::fs::create_dir_all(folder).unwrap();
        inspect::write_raw_chunk_nbt(folder, pos, RegionCompression::Zlib, &record).unwrap();
    }
    plank_anvil::upgrade::upgrade_world(&dir, GameVersion::V26_3, GameVersion::V26_4).unwrap();

    play_twice_and_stop(&dir, pos);

    let stored = inspect::read_chunk_nbt(&entities, pos).unwrap().unwrap();
    let stands = stored.list("Entities").unwrap();
    assert_eq!(stands.len(), 1, "{stored:?}");
    assert_eq!(
        stands[0].as_compound().unwrap().get("UUID"),
        Some(&Tag::IntArray(vec![1, 2, 3, 4]))
    );
}

/// The header entry of `pos` and the sectors it names.
fn stored_sectors(region: &Path, pos: ChunkPos) -> (u32, Vec<u8>) {
    let file = std::fs::read(region.join(region_file_name(pos))).unwrap();
    let slot = usize::try_from((pos.x & 31) + (pos.z & 31) * 32).unwrap();
    let entry = u32::from_be_bytes(file[slot * 4..slot * 4 + 4].try_into().unwrap());
    let start = usize::try_from(entry >> 8).unwrap() * 4096;
    let length = usize::try_from(entry & 0xff).unwrap() * 4096;
    (
        entry,
        file[start..(start + length).min(file.len())].to_vec(),
    )
}

/// A damaged record is still the same bytes after the upgrade and after its area was
/// played and saved: the generated stand-in is never written over it.
#[test]
fn a_damaged_record_is_unchanged_after_its_area_was_played() {
    use plank_data::GameVersion;

    plank_data::game_data::install(GameVersion::V26_4);
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join("world");
    drop(open(&dir));
    let region = WorldPaths::new(&dir).region_dir(LevelId::OVERWORLD);
    std::fs::create_dir_all(&region).unwrap();
    let (damaged, neighbour) = (ChunkPos::new(0, 0), ChunkPos::new(1, 0));
    for pos in [damaged, neighbour] {
        let root = chunk_26_3(pos, "minecraft:full");
        inspect::write_raw_chunk_nbt(&region, pos, RegionCompression::Zlib, &root).unwrap();
    }
    // The stream claims more than the record's sectors hold.
    let path = region.join(region_file_name(damaged));
    let (entry, _) = stored_sectors(&region, damaged);
    let at = usize::try_from(entry >> 8).unwrap() * 4096;
    let mut file = std::fs::read(&path).unwrap();
    file[at..at + 4].copy_from_slice(&100_000u32.to_be_bytes());
    std::fs::write(&path, file).unwrap();
    let before = stored_sectors(&region, damaged);
    let report =
        plank_anvil::upgrade::upgrade_world(&dir, GameVersion::V26_3, GameVersion::V26_4).unwrap();
    assert_eq!(report.damaged_records, 1);

    play_twice_and_stop(&dir, damaged);

    assert!(stored_sectors(&region, damaged) == before, "unchanged");
}
