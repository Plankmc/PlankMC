//! Pregeneration (D18): when a start creates a world with a reproducible generator, the
//! chunks around the spawn are generated on worker threads and handed to storage before the
//! network binds, never overwriting a stored chunk.
//!
//! Rules R80-R83:
//! * The composition root decides *whether* to pregenerate (only a world created by this
//!   start, R80); [`pregenerate`] itself refuses a radius of 0 and a generator whose chunks
//!   must not be saved.
//! * The `(2R+1)²` square around the centre chunk is split into whole region files, handed
//!   out nearest region first to `threads` workers, so each region file is mostly written by
//!   one worker in one pass (R81). Regions are produced lazily, ring by ring, so even the
//!   largest radius needs memory for one ring only; the radius is capped at the world's
//!   chunk limit ([`MAX_RADIUS`]).
//! * Every chunk is saved with [`SaveIntent::CreateIfAbsent`] and game time 0; storage writes
//!   it only into an empty, unprotected slot, so pregeneration can never replace a stored
//!   chunk, even one written meanwhile (R82).
//! * Workers pause while storage has more than `max_pending_writes` writes queued, stop on
//!   the cancel flag or when a storage worker died, and the call returns only once every
//!   accepted write has landed (R83).
//!
//! Pregeneration never resumes on a later start: a cancelled run leaves the world partly
//! pregenerated and the rest is generated on demand.
//!
//! **Creatures (M11b, R25).** Plank stores FULL chunks only, so pregeneration runs each chunk's
//! creature pass (vanilla's `SPAWN` status) itself, as Paper does under Chunky: for a generator
//! with a pass, each worker generates its region plus a one-chunk margin, lights them (the
//! animal rule reads the light), runs the pass of every region chunk with the runtime pass's
//! seeding ([`crate::game::PregenLevel`]: the world seed, difficulty, `spawn_mobs` and sea level
//! of the new level) and writes the region's chunks FULL with the mobs in their entity record.
//! The margin chunks are only neighbours and are never written by the region that borrowed
//! them. The light is then written as the `[light]` settings say (unlit by default).
//!
//! **Light (M8 D34, D36).** By default chunks are written unlit (no light keys): the server
//! lights them when it loads them, and Paper relights them at their LIGHT step. With
//! `[light] write-trusted` ([`pregenerate_with_light`]) each worker generates its region plus
//! a one-chunk margin, lights all of them row by row with the light engine and writes the
//! region's chunks with trusted light; the margin chunks are only neighbours and are not
//! written (their own region lights them again with its margin).
//!
//! **One copy of every chunk.** A chunk belongs to one region but is the margin neighbour of
//! the regions around it, and a second answer from the generator for the same chunk need not
//! be the first (a copy rebuilt after the generator dropped its finished one can differ where
//! decorations overlap). Lighting or running the creature pass of an edge chunk against a
//! margin copy that is not the chunk its own region goes on to save would write light (and
//! spawn choices) that follow blocks nobody saved, in whichever order the workers happened
//! to run. So the first copy made of a chunk, whether as a region chunk or as a margin, is
//! the copy every region lights against and its own region saves: the retained copies are
//! dropped once every region whose margin holds the chunk has taken its copy, which keeps
//! the retained set to the chunks along region borders. Vanilla reaches the same place by
//! gating a chunk's LIGHT step on its neighbours' finished features and its SPAWN step on
//! its own light, over one shared proto chunk; here the shared copy plays that part.

use std::any::Any;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use plank_data::dimension::DimensionType;
use plank_nbt::Compound;
use plank_ports::{ChunkGenerator, ChunkKey, ChunkSave, LevelId, SaveIntent, WorldStorage};
use plank_types::ChunkPos;
use plank_world::light::LightEngine;
use plank_world::{Chunk, ChunkLight, LightOrigin};
use tracing::{debug, error, info, warn};

pub use crate::game::PregenLevel;
use crate::game::light::{LightSettings, light_in_order};

/// How long workers sleep while storage is over its write backlog (R83).
const BACKPRESSURE_SLEEP: Duration = Duration::from_millis(5);
/// How often the coordinating thread checks progress.
const POLL: Duration = Duration::from_millis(5);
/// The minimum time between two progress lines.
const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);
/// The time between two "waiting for writes" lines.
const DRAIN_LOG_INTERVAL: Duration = Duration::from_secs(5);
/// Worker stack size: generation builds whole chunks, and the composition root already runs
/// pregeneration on an 8 MiB thread (amendment 3); workers get the same.
const WORKER_STACK: usize = 8 * 1024 * 1024;
/// Chunks per region file side.
const REGION_CHUNKS: i32 = 32;

/// The largest useful radius: vanilla clamps every position to ±3.0E7 blocks
/// (`ServerGamePacketListenerImpl`), so no chunk lies farther than 1 875 000
/// chunks from the origin. Larger radii are clamped to it.
pub const MAX_RADIUS: u32 = 1_875_000;

/// What to pregenerate.
#[derive(Debug, Clone)]
pub struct PregenRequest {
    /// The level the chunks belong to.
    pub level: LevelId,
    /// The level's dimension type.
    pub dimension: &'static DimensionType,
    /// The centre chunk (the spawn chunk).
    pub center: ChunkPos,
    /// The square's radius in chunks; 0 disables pregeneration. Clamped to [`MAX_RADIUS`].
    pub radius: u32,
    /// Worker threads (0 is treated as 1).
    pub threads: usize,
    /// Workers pause while storage reports more pending writes than this.
    pub max_pending_writes: usize,
    /// Set (by Ctrl-C or `stop`) to stop submitting chunks.
    pub cancel: Arc<AtomicBool>,
    /// What the creature pass of the chunks reads of the new level (M11b).
    pub creatures: PregenLevel,
}

/// How a pregeneration run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PregenOutcome {
    /// Every chunk was submitted and written (or skipped by storage because it existed).
    Completed,
    /// The cancel flag stopped the run before every chunk was submitted; the submitted ones
    /// were written.
    Cancelled,
    /// A storage worker died (or a pregeneration thread panicked); the world must not be
    /// served.
    StorageFailed,
}

/// The result of [`pregenerate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PregenReport {
    /// Chunks in the square (0 when pregeneration did not apply).
    pub total: u64,
    /// Chunks handed to storage.
    pub submitted: u64,
    /// How the run ended.
    pub outcome: PregenOutcome,
    /// Wall time, including the wait for the last writes.
    pub elapsed: Duration,
}

/// Generates the square of `r.radius` chunks around `r.center` with `generator` and submits
/// each chunk to `storage` as a `CreateIfAbsent` save (R80-R83), unlit. Blocks until the
/// submitted chunks are written, the cancel flag stops the run, or storage fails.
///
/// Workers are scoped threads, so nothing outlives the call.
pub fn pregenerate(
    r: &PregenRequest,
    generator: &dyn ChunkGenerator,
    storage: &dyn WorldStorage,
) -> PregenReport {
    pregenerate_with_light(r, LightSettings::UNTRUSTED, generator, storage)
}

/// [`pregenerate`] under the `[light]` settings: with `write_trusted` the chunks are lit and
/// written with trusted light (see the module documentation).
pub fn pregenerate_with_light(
    r: &PregenRequest,
    light: LightSettings,
    generator: &dyn ChunkGenerator,
    storage: &dyn WorldStorage,
) -> PregenReport {
    let started = Instant::now();
    if r.radius == 0 || !generator.persistent() {
        debug!(
            "Pregeneration skipped (radius {}, persistent generator {})",
            r.radius,
            generator.persistent()
        );
        return PregenReport {
            total: 0,
            submitted: 0,
            outcome: PregenOutcome::Completed,
            elapsed: started.elapsed(),
        };
    }

    let radius = r.radius.min(MAX_RADIUS);
    if radius < r.radius {
        warn!(
            "Pregeneration radius {} is past the world's edge; using {radius}",
            r.radius
        );
    }
    let regions = RegionCursor::new(r.center, radius);
    let total = regions.chunk_count();
    let square = regions.square;
    info!("Pregenerating {total} chunks around the spawn (radius {radius})...");
    let shared = Shared {
        request: r,
        write_trusted: light.write_trusted,
        generator,
        storage,
        regions: Mutex::new(regions),
        square,
        final_chunks: Mutex::new(HashMap::new()),
        submitted: AtomicU64::new(0),
        failed: AtomicBool::new(false),
    };

    run_workers(&shared, total);
    let submitted = shared.submitted.load(Ordering::SeqCst);
    debug!("Pregeneration took {} ms", started.elapsed().as_millis());

    if !shared.failed.load(Ordering::SeqCst) {
        drain(storage, &shared.failed);
    }

    let outcome = if shared.failed.load(Ordering::SeqCst) {
        error!("Pregeneration stopped after {submitted}/{total} chunks: chunk storage failed");
        PregenOutcome::StorageFailed
    } else if submitted < total {
        warn!("Pregeneration interrupted after {submitted}/{total} chunks");
        PregenOutcome::Cancelled
    } else {
        PregenOutcome::Completed
    };
    PregenReport {
        total,
        submitted,
        outcome,
        elapsed: started.elapsed(),
    }
}

/// State shared by the workers of one run.
struct Shared<'a> {
    request: &'a PregenRequest,
    /// Light the chunks and write their light as trusted.
    write_trusted: bool,
    generator: &'a dyn ChunkGenerator,
    storage: &'a dyn WorldStorage,
    /// Hands out the regions, nearest first.
    regions: Mutex<RegionCursor>,
    /// The square being pregenerated (for counting a chunk's regions).
    square: Option<Region>,
    /// The one copy of a chunk that every region containing it in its region-plus-margin
    /// set lights against and that its own region saves (see the module documentation).
    /// A copy leaves the map once the last of those regions took its own clone.
    final_chunks: Mutex<HashMap<ChunkPos, RetainedChunk>>,
    /// Chunks handed to storage so far.
    submitted: AtomicU64,
    /// Storage reported a dead worker, or a pregeneration thread panicked: stop everything.
    failed: AtomicBool,
}

/// The retained copy of one chunk and how many regions still have to take their clone of it
/// (the regions whose region-plus-margin set holds it).
struct RetainedChunk {
    chunk: Arc<OnceLock<Chunk>>,
    users_left: usize,
}

impl Shared<'_> {
    fn stopping(&self) -> bool {
        self.failed.load(Ordering::SeqCst) || self.request.cancel.load(Ordering::SeqCst)
    }

    /// One worker: takes whole regions until none is left or the run stops.
    fn work(&self) {
        let mut engine = LightEngine::new();
        loop {
            if self.stopping() {
                return;
            }
            let next = self
                .regions
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .next();
            let Some(region) = next else {
                return;
            };
            let done = if self.write_trusted || self.has_creature_pass(region) {
                self.save_lit_region(region, &mut engine)
            } else {
                self.save_unlit_region(region)
            };
            if !done {
                return;
            }
        }
    }

    /// Whether the generator runs a creature pass in `region`'s chunks (one per generator:
    /// its noise settings decide).
    fn has_creature_pass(&self, region: Region) -> bool {
        region
            .chunks()
            .next()
            .is_some_and(|pos| self.generator.creature_spawn_random(pos).is_some())
    }

    /// Generates and submits the chunks of `region` without light. Returns `false` when the
    /// run must stop.
    fn save_unlit_region(&self, region: Region) -> bool {
        let dimension = self.request.dimension;
        for pos in region.chunks() {
            if !self.wait_for_room() {
                return false;
            }
            let mut chunk = self.generator.generate(pos, dimension);
            chunk.put_light(ChunkLight::null(dimension.section_count() + 2));
            self.submit(pos, chunk);
        }
        true
    }

    /// This worker's copy of `pos` for a region-plus-margin set: the one retained copy (see
    /// the module documentation), made by whichever region asks for the chunk first. Every
    /// region whose set holds `pos` asks exactly once, so the retained copy is dropped
    /// after the last of them took its clone; chunks only one region holds are dropped at
    /// once.
    fn final_chunk(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let retained = {
            let mut finals = self
                .final_chunks
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            Arc::clone(
                &finals
                    .entry(pos)
                    .or_insert_with(|| RetainedChunk {
                        chunk: Arc::new(OnceLock::new()),
                        users_left: self.users_of(pos),
                    })
                    .chunk,
            )
        };
        // One worker makes the chunk, the others wait for that copy: asking the generator
        // again could give a rebuilt chunk that differs where decorations overlap.
        let pristine = retained.get_or_init(|| {
            let mut chunk = self.generator.generate(pos, dimension);
            chunk.put_light(ChunkLight::null(dimension.section_count() + 2));
            chunk
        });
        let chunk = pristine.clone();
        let mut finals = self
            .final_chunks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = finals.get_mut(&pos) {
            entry.users_left = entry.users_left.saturating_sub(1);
            if entry.users_left == 0 {
                finals.remove(&pos);
            }
        }
        chunk
    }

    /// How many regions hold `pos` in their region-plus-margin set: the regions of the
    /// chunks around `pos` whose part of the square, widened by one chunk, contains it.
    fn users_of(&self, pos: ChunkPos) -> usize {
        let Some(square) = self.square else {
            return 1;
        };
        let region_keys = |coordinate: i32| {
            let low = (i64::from(coordinate) - 1).div_euclid(i64::from(REGION_CHUNKS));
            let high = (i64::from(coordinate) + 1).div_euclid(i64::from(REGION_CHUNKS));
            (low..=high).collect::<Vec<i64>>()
        };
        let mut users = 0;
        for rz in region_keys(pos.z) {
            for rx in region_keys(pos.x) {
                let Some(piece) = region_piece(square, rx, rz) else {
                    continue;
                };
                let inside = i64::from(piece.min_x) - 1 <= i64::from(pos.x)
                    && i64::from(pos.x) <= i64::from(piece.max_x) + 1
                    && i64::from(piece.min_z) - 1 <= i64::from(pos.z)
                    && i64::from(pos.z) <= i64::from(piece.max_z) + 1;
                if inside {
                    users += 1;
                }
            }
        }
        users.max(1)
    }

    /// Generates `region` and a one-chunk margin, lights them row by row, runs the creature
    /// pass of the region's chunks and submits them, with trusted light under `write-trusted`
    /// and unlit otherwise. Returns `false` when the run must stop.
    fn save_lit_region(&self, region: Region, engine: &mut LightEngine) -> bool {
        let dimension = self.request.dimension;
        let margin = Region {
            min_x: region.min_x.saturating_sub(1),
            max_x: region.max_x.saturating_add(1),
            min_z: region.min_z.saturating_sub(1),
            max_z: region.max_z.saturating_add(1),
        };
        let order: Vec<ChunkPos> = margin.chunks().collect();
        let mut chunks = HashMap::with_capacity(order.len());
        for &pos in &order {
            if self.stopping() {
                return false;
            }
            let chunk = self.final_chunk(pos, dimension);
            chunks.insert(pos, chunk);
        }
        light_in_order(engine, &mut chunks, dimension, &order);
        // Every pass first: a pass reads its neighbours, which must still be in the map.
        let mut creatures: HashMap<ChunkPos, Vec<Compound>> = HashMap::new();
        for pos in region.chunks() {
            if self.stopping() {
                return false;
            }
            if let Some(seed) = self.generator.creature_spawn_random(pos) {
                let mobs = crate::game::pregenerated_creatures(
                    &chunks,
                    dimension,
                    pos,
                    self.request.creatures,
                    seed,
                );
                if !mobs.is_empty() {
                    creatures.insert(pos, mobs);
                }
            }
        }
        for pos in region.chunks() {
            if !self.wait_for_room() {
                return false;
            }
            let Some(mut chunk) = chunks.remove(&pos) else {
                continue;
            };
            if let Some(mobs) = creatures.remove(&pos) {
                // After the entities its structures placed, as the `SPAWN` status comes last.
                let mut entities = chunk.take_generated_entities();
                entities.extend(mobs);
                chunk.set_generated_entities(entities);
            }
            let light = chunk.take_light();
            if self.write_trusted {
                chunk.put_light(light.with_origin(LightOrigin::Trusted));
            } else {
                chunk.put_light(ChunkLight::null(dimension.section_count() + 2));
            }
            self.submit(pos, chunk);
        }
        true
    }

    /// Hands one chunk to storage (FULL, its creature pass done).
    fn submit(&self, pos: ChunkPos, chunk: Chunk) {
        self.storage.save_chunk(
            ChunkKey::new(self.request.level, pos),
            ChunkSave {
                chunk: Box::new(chunk),
                game_time: 0,
                intent: SaveIntent::CreateIfAbsent,
            },
        );
        self.submitted.fetch_add(1, Ordering::SeqCst);
    }

    /// Sleeps while storage is over its write backlog. Returns `false` when the run must
    /// stop (cancelled, or a storage worker died).
    fn wait_for_room(&self) -> bool {
        loop {
            if self.stopping() {
                return false;
            }
            let backlog = self.storage.backlog();
            if backlog.dead_workers > 0 {
                self.failed.store(true, Ordering::SeqCst);
                return false;
            }
            if backlog.writes <= self.request.max_pending_writes {
                return true;
            }
            thread::sleep(BACKPRESSURE_SLEEP);
        }
    }
}

/// Runs the workers on scoped threads and logs progress until they all finish.
fn run_workers(shared: &Shared<'_>, total: u64) {
    let threads = shared.request.threads.max(1);
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for i in 0..threads {
            // The worker keeps the version of the server that started it: several in-process
            // servers of different versions may share this process (tests).
            let version = plank_data::game_data::current();
            let spawned = thread::Builder::new()
                .name(format!("Plank Pregen #{i}"))
                .stack_size(WORKER_STACK)
                .spawn_scoped(scope, move || {
                    plank_data::game_data::with_version(version, || shared.work());
                });
            match spawned {
                Ok(handle) => handles.push(handle),
                Err(err) => warn!("Could not start pregeneration thread {i}: {err}"),
            }
        }
        if handles.is_empty() {
            // No thread could be started: generate on this (already large-stack) thread.
            shared.work();
            return;
        }

        let mut last_progress: Option<Instant> = None;
        while !handles.iter().all(thread::ScopedJoinHandle::is_finished) {
            if last_progress.is_none_or(|at| at.elapsed() >= PROGRESS_INTERVAL) {
                let done = shared.submitted.load(Ordering::SeqCst);
                info!("Preparing spawn area: {}%", percent(done, total));
                last_progress = Some(Instant::now());
            }
            thread::sleep(POLL);
        }
        for (i, handle) in handles.into_iter().enumerate() {
            if let Err(panic) = handle.join() {
                error!(
                    "Pregeneration thread {i} panicked: {}; stopping pregeneration",
                    panic_message(panic.as_ref())
                );
                shared.failed.store(true, Ordering::SeqCst);
            }
        }
    });
}

/// Waits until storage has written every pending write (R83), logging every 5 s. Stops
/// early, setting `failed`, if a storage worker died: its writes will never drain.
fn drain(storage: &dyn WorldStorage, failed: &AtomicBool) {
    let mut last_log = Instant::now();
    loop {
        let backlog = storage.backlog();
        if backlog.dead_workers > 0 {
            failed.store(true, Ordering::SeqCst);
            return;
        }
        if backlog.writes == 0 {
            return;
        }
        if last_log.elapsed() >= DRAIN_LOG_INTERVAL {
            info!("Waiting for {} chunk writes", backlog.writes);
            last_log = Instant::now();
        }
        thread::sleep(POLL);
    }
}

fn percent(done: u64, total: u64) -> u64 {
    done.saturating_mul(100).checked_div(total).unwrap_or(100)
}

fn panic_message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic")
}

/// `(2R+1)²`, saturating (never reached for radii up to [`MAX_RADIUS`]).
#[cfg(test)]
fn square_size(radius: u32) -> u64 {
    let side = u64::from(radius).saturating_mul(2).saturating_add(1);
    side.saturating_mul(side)
}

/// The part of one region file inside the square, as inclusive chunk bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Region {
    min_x: i32,
    max_x: i32,
    min_z: i32,
    max_z: i32,
}

impl Region {
    /// The chunks of this region inside the square, row by row (z, then x): the order the
    /// region file's header lists them.
    fn chunks(self) -> impl Iterator<Item = ChunkPos> {
        (self.min_z..=self.max_z)
            .flat_map(move |z| (self.min_x..=self.max_x).map(move |x| ChunkPos::new(x, z)))
    }

    /// The number of chunks in this part.
    fn chunk_count(self) -> u64 {
        let side = |lo: i32, hi: i32| u64::try_from(i64::from(hi) - i64::from(lo) + 1).unwrap_or(0);
        side(self.min_x, self.max_x).saturating_mul(side(self.min_z, self.max_z))
    }
}

/// The regions overlapping the square around a centre chunk, produced lazily nearest to the
/// centre's region first (so a cancelled run has the spawn done): ring by ring around the
/// centre's region (Chebyshev distance), inside a ring by squared distance, ties by region z,
/// then x. Only one ring is held at a time.
#[derive(Debug)]
struct RegionCursor {
    /// The square, as inclusive chunk bounds clipped to `i32`; `None` when nothing is left.
    square: Option<Region>,
    center_rx: i64,
    center_rz: i64,
    /// Inclusive region bounds of the square.
    rx: (i64, i64),
    rz: (i64, i64),
    /// The next ring to fill, and the farthest ring with regions.
    ring: i64,
    last_ring: i64,
    /// The rest of the current ring, in order.
    pending: VecDeque<(i64, i64)>,
}

impl RegionCursor {
    fn new(center: ChunkPos, radius: u32) -> Self {
        let r = i64::from(radius);
        // Chunk coordinates are clamped to i32: a square reaching past them has no chunks there.
        let bound = |v: i64| i32::try_from(v.clamp(i64::from(i32::MIN), i64::from(i32::MAX)));
        let square = match (
            bound(i64::from(center.x) - r),
            bound(i64::from(center.x) + r),
            bound(i64::from(center.z) - r),
            bound(i64::from(center.z) + r),
        ) {
            (Ok(min_x), Ok(max_x), Ok(min_z), Ok(max_z)) => Some(Region {
                min_x,
                max_x,
                min_z,
                max_z,
            }),
            _ => None,
        };
        let region_of = |c: i32| i64::from(c.div_euclid(REGION_CHUNKS));
        let (center_rx, center_rz) = (region_of(center.x), region_of(center.z));
        let (rx, rz) = square.map_or(((0, -1), (0, -1)), |sq| {
            (
                (region_of(sq.min_x), region_of(sq.max_x)),
                (region_of(sq.min_z), region_of(sq.max_z)),
            )
        });
        let last_ring = [rx.0, rx.1]
            .iter()
            .map(|v| (v - center_rx).abs())
            .chain([rz.0, rz.1].iter().map(|v| (v - center_rz).abs()))
            .max()
            .unwrap_or(0);
        Self {
            square,
            center_rx,
            center_rz,
            rx,
            rz,
            ring: 0,
            last_ring,
            pending: VecDeque::new(),
        }
    }

    /// The chunks in the square.
    fn chunk_count(&self) -> u64 {
        self.square.map_or(0, Region::chunk_count)
    }

    /// Fills `pending` with the regions of ring `self.ring` inside the square, in order.
    fn fill_ring(&mut self) {
        let k = self.ring;
        let (cx, cz) = (self.center_rx, self.center_rz);
        let inside = |&(x, z): &(i64, i64)| {
            (self.rx.0..=self.rx.1).contains(&x) && (self.rz.0..=self.rz.1).contains(&z)
        };
        let mut cells: Vec<(i64, i64)> = if k == 0 {
            vec![(cx, cz)]
        } else {
            // Clip each side of the ring to the square before enumerating it.
            let xs = (cx - k).max(self.rx.0)..=(cx + k).min(self.rx.1);
            let zs = (cz - k + 1).max(self.rz.0)..=(cz + k - 1).min(self.rz.1);
            let mut cells = Vec::new();
            for z in [cz - k, cz + k] {
                cells.extend(xs.clone().map(|x| (x, z)));
            }
            for x in [cx - k, cx + k] {
                cells.extend(zs.clone().map(|z| (x, z)));
            }
            cells
        };
        cells.retain(inside);
        cells.sort_by_key(|&(x, z)| {
            let (dx, dz) = (x - cx, z - cz);
            (dx * dx + dz * dz, z, x)
        });
        self.pending = cells.into();
    }

    /// The part of region `(rx, rz)` inside the square.
    fn part(&self, rx: i64, rz: i64) -> Option<Region> {
        region_piece(self.square?, rx, rz)
    }
}

/// The part of region `(rx, rz)` inside `square`, or `None` when the region holds no chunk
/// of the square.
fn region_piece(square: Region, rx: i64, rz: i64) -> Option<Region> {
    let clip = |lo: i32, hi: i32, rc: i64| {
        let start = rc * i64::from(REGION_CHUNKS);
        let first = start.max(i64::from(lo));
        let last = (start + i64::from(REGION_CHUNKS) - 1).min(i64::from(hi));
        if first > last {
            return None;
        }
        Some((i32::try_from(first).ok()?, i32::try_from(last).ok()?))
    };
    let (min_x, max_x) = clip(square.min_x, square.max_x, rx)?;
    let (min_z, max_z) = clip(square.min_z, square.max_z, rz)?;
    Some(Region {
        min_x,
        max_x,
        min_z,
        max_z,
    })
}

impl Iterator for RegionCursor {
    type Item = Region;

    fn next(&mut self) -> Option<Region> {
        loop {
            if let Some((rx, rz)) = self.pending.pop_front() {
                if let Some(region) = self.part(rx, rz) {
                    return Some(region);
                }
                continue;
            }
            if self.square.is_none() || self.ring > self.last_ring {
                return None;
            }
            self.fill_ring();
            self.ring += 1;
        }
    }
}

/// Every region of the square, in hand-out order (tests).
#[cfg(test)]
fn regions_in_order(center: ChunkPos, radius: u32) -> Vec<Region> {
    RegionCursor::new(center, radius).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::dimension::dimension_type;
    use plank_ports::{LevelSave, PlayerLoadRequest, PlayerSave, ShutdownReport, StorageBacklog};
    use std::collections::HashSet;
    use std::sync::atomic::AtomicUsize;
    use uuid::Uuid;

    fn overworld() -> &'static DimensionType {
        plank_mojang::testing::install_registries().expect("official server jar");
        dimension_type("minecraft:overworld").unwrap()
    }

    fn request(radius: u32, threads: usize) -> PregenRequest {
        PregenRequest {
            level: LevelId::OVERWORLD,
            dimension: overworld(),
            center: ChunkPos::new(0, 0),
            radius,
            threads,
            max_pending_writes: 8,
            cancel: Arc::new(AtomicBool::new(false)),
            creatures: PregenLevel {
                seed: 0,
                difficulty: 1,
                spawn_mobs: true,
                sea_level: 63,
            },
        }
    }

    /// Empty chunks; optionally sets a flag after `cancel_after` chunks, or panics.
    struct TestGenerator {
        persistent: bool,
        generated: AtomicUsize,
        cancel_after: Option<(usize, Arc<AtomicBool>)>,
        panic_at: Option<usize>,
        /// The generator has a creature pass.
        creatures: bool,
        /// Put glowstone at the west edge of a chunk the first time it is made: a chunk asked
        /// for twice (as one region's margin and as its own region's chunk) then comes back
        /// different the second time, as a rebuilt chunk can differ from the copy a neighbour
        /// decoration first made.
        first_glow: bool,
        seen: Mutex<HashSet<ChunkPos>>,
    }

    impl TestGenerator {
        fn new() -> Self {
            Self {
                persistent: true,
                generated: AtomicUsize::new(0),
                cancel_after: None,
                panic_at: None,
                creatures: false,
                first_glow: false,
                seen: Mutex::new(HashSet::new()),
            }
        }
    }

    impl ChunkGenerator for TestGenerator {
        fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
            let n = self.generated.fetch_add(1, Ordering::SeqCst) + 1;
            assert!(self.panic_at != Some(n), "generator failure");
            if let Some((after, flag)) = &self.cancel_after
                && n >= *after
            {
                flag.store(true, Ordering::SeqCst);
            }
            let mut chunk = Chunk::empty(pos, dimension, 0);
            if self.first_glow && self.seen.lock().unwrap().insert(pos) {
                let glowstone = plank_data::blocks::default_state("minecraft:glowstone").unwrap();
                chunk.set_block(0, -60, 8, glowstone);
            }
            chunk
        }

        fn creature_spawn_random(&self, _chunk: ChunkPos) -> Option<plank_ports::RegionRandomSeed> {
            self.creatures
                .then_some(plank_ports::RegionRandomSeed::Legacy(0))
        }

        fn spawn_height(&self, _dimension: &'static DimensionType) -> i32 {
            -60
        }

        fn persistent(&self) -> bool {
            self.persistent
        }
    }

    /// Records chunk saves and reports a scripted backlog. With `queue_writes`, each save
    /// adds one pending write that only `set_writes` clears, like a slow storage worker.
    #[derive(Default)]
    struct TestStorage {
        /// The chunk of every save, by position.
        chunks: Mutex<HashMap<ChunkPos, Chunk>>,
        saves: Mutex<Vec<(ChunkKey, SaveIntent, i64)>>,
        /// Per save: the light origin and whether any light section has data.
        lights: Mutex<Vec<(LightOrigin, bool)>>,
        /// Per save: whether the chunk still owes its creature pass.
        creature_pass: Mutex<Vec<bool>>,
        backlog: Mutex<StorageBacklog>,
        queue_writes: bool,
        /// Report a dead worker once this many saves arrived.
        die_after: Option<usize>,
    }

    impl TestStorage {
        fn saves(&self) -> Vec<(ChunkKey, SaveIntent, i64)> {
            self.saves.lock().unwrap().clone()
        }

        fn set_writes(&self, writes: usize) {
            self.backlog.lock().unwrap().writes = writes;
        }

        fn set_dead(&self) {
            self.backlog.lock().unwrap().dead_workers = 1;
        }
    }

    impl WorldStorage for TestStorage {
        fn load_chunk(&self, _key: ChunkKey) {}

        fn save_chunk(&self, key: ChunkKey, save: ChunkSave) -> u64 {
            self.chunks
                .lock()
                .unwrap()
                .insert(key.pos, save.chunk.as_ref().clone());
            let count = {
                let mut saves = self.saves.lock().unwrap();
                saves.push((key, save.intent, save.game_time));
                saves.len()
            };
            let light = save.chunk.light();
            let has_data = light
                .sky()
                .iter()
                .chain(light.block())
                .any(|n| !n.is_null());
            self.lights.lock().unwrap().push((light.origin(), has_data));
            self.creature_pass
                .lock()
                .unwrap()
                .push(save.chunk.creature_pass_pending());
            let mut backlog = self.backlog.lock().unwrap();
            if self.queue_writes {
                backlog.writes += 1;
            }
            if self.die_after.is_some_and(|n| count >= n) {
                backlog.dead_workers = 1;
            }
            count as u64
        }

        fn save_entities(&self, _key: ChunkKey, _save: plank_ports::EntitySave) -> u64 {
            0
        }

        fn invalidate_poi(&self, _key: ChunkKey, _changed: plank_ports::PoiInvalidation) -> u64 {
            0
        }

        fn save_poi(&self, _key: ChunkKey, _save: plank_ports::PoiSave) -> u64 {
            0
        }

        fn load_player(&self, _request: PlayerLoadRequest) {}

        fn save_player(&self, _uuid: Uuid, _save: PlayerSave) {}

        fn save_level(&self, _save: LevelSave) {}

        fn flush(&self, _token: u64) {}

        fn backlog(&self) -> StorageBacklog {
            *self.backlog.lock().unwrap()
        }

        fn shutdown(&self) -> ShutdownReport {
            ShutdownReport::default()
        }
    }

    fn positions(saves: &[(ChunkKey, SaveIntent, i64)]) -> Vec<(i32, i32)> {
        saves.iter().map(|(k, _, _)| (k.pos.x, k.pos.z)).collect()
    }

    /// The chunks `xs` × `zs`, row by row.
    fn rows(
        xs: std::ops::RangeInclusive<i32>,
        zs: std::ops::RangeInclusive<i32>,
    ) -> Vec<(i32, i32)> {
        zs.flat_map(|z| xs.clone().map(move |x| (x, z))).collect()
    }

    #[test]
    fn radius_two_saves_25_chunks_create_if_absent_in_region_major_order() {
        let storage = TestStorage::default();
        let report = pregenerate(&request(2, 1), &TestGenerator::new(), &storage);
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!((report.total, report.submitted), (25, 25));

        let saves = storage.saves();
        assert!(
            saves
                .iter()
                .all(|(k, intent, time)| k.level == LevelId::OVERWORLD
                    && *intent == SaveIntent::CreateIfAbsent
                    && *time == 0)
        );
        // Region (0,0) first (the centre's region), then the nearer ones by z, then x:
        // (0,-1), (-1,0), (-1,-1); inside a region row by row.
        let mut expected = rows(0..=2, 0..=2);
        expected.extend(rows(0..=2, -2..=-1));
        expected.extend(rows(-2..=-1, 0..=2));
        expected.extend(rows(-2..=-1, -2..=-1));
        assert_eq!(positions(&saves), expected);
    }

    /// M11b, R25: a generator with a creature pass has it run during pregeneration (on the
    /// region plus a margin that is generated but never written), so every chunk is handed
    /// over FULL, owing nothing, and still unlit by default.
    #[test]
    fn chunks_of_a_generator_with_creatures_are_full_and_owe_nothing() {
        for creatures in [false, true] {
            let storage = TestStorage::default();
            let mut generator = TestGenerator::new();
            generator.creatures = creatures;
            let report = pregenerate(&request(1, 1), &generator, &storage);
            assert_eq!(report.submitted, 9);
            let pending = storage.creature_pass.lock().unwrap().clone();
            assert_eq!(pending, vec![false; 9]);
            let generated = generator.generated.load(Ordering::SeqCst);
            // The square crosses region borders at 0: regions of 1 and 2 chunks a side, each
            // with its own margin, but every chunk of the square plus its one-chunk margin
            // (5 × 5) is made only once and shared between the regions holding it.
            assert_eq!(generated, if creatures { 25 } else { 9 });
            let lights = storage.lights.lock().unwrap().clone();
            assert!(lights.iter().all(|(_, has_data)| !has_data), "{lights:?}");
        }
    }

    #[test]
    fn chunks_are_written_unlit_unless_write_trusted() {
        let storage = TestStorage::default();
        let report = pregenerate(&request(2, 1), &TestGenerator::new(), &storage);
        assert_eq!(report.submitted, 25);
        let lights = storage.lights.lock().unwrap().clone();
        assert!(
            lights
                .iter()
                .all(|(origin, data)| *origin == LightOrigin::Computed && !data)
        );

        let storage = TestStorage::default();
        let generator = TestGenerator::new();
        let light = LightSettings {
            chunks_per_tick: 32,
            write_trusted: true,
        };
        let report = pregenerate_with_light(&request(2, 2), light, &generator, &storage);
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!(report.submitted, 25);
        // The same chunks, once each, all trusted (the engine gives these all-air chunks no
        // light data at all, like Starlight: the client assumes full sky light).
        let saved: HashSet<(i32, i32)> = positions(&storage.saves()).into_iter().collect();
        assert_eq!(saved, rows(-2..=2, -2..=2).into_iter().collect());
        let lights = storage.lights.lock().unwrap().clone();
        assert_eq!(lights.len(), 25);
        assert!(
            lights
                .iter()
                .all(|(origin, _)| *origin == LightOrigin::Trusted)
        );
        // One copy of every chunk of the square plus its one-chunk margin (7 × 7) is made
        // and shared between the regions holding it in their margin.
        assert_eq!(generator.generated.load(Ordering::SeqCst), 49);
    }

    /// Block light at a world position of an overworld chunk.
    fn block_light_at(chunk: &Chunk, x: i32, y: i32, z: i32) -> u8 {
        let light_index = usize::try_from((y + 64) / 16 + 1).unwrap();
        let local = usize::try_from((x & 15) | ((z & 15) << 4) | ((y & 15) << 8)).unwrap();
        chunk.light().block()[light_index].level(local)
    }

    /// The saved light of a region-edge chunk must follow the neighbour chunk that is
    /// actually saved beside it, not the copy that region happened to generate as its
    /// margin: the generator here puts glowstone in a chunk's west edge only the first
    /// time the chunk is made, so the margin copy of (32, 0) (made by the centre region
    /// around (31, 0) before (32, 0)'s own region runs) and the saved (32, 0) differ.
    #[test]
    fn saved_light_uses_the_saved_neighbour_not_a_margin_copy() {
        let mut generator = TestGenerator::new();
        generator.first_glow = true;
        let mut req = request(1, 1);
        req.center = ChunkPos::new(31, 0);
        let light = LightSettings {
            chunks_per_tick: 32,
            write_trusted: true,
        };
        let storage = TestStorage::default();
        let report = pregenerate_with_light(&req, light, &generator, &storage);
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!(report.submitted, 9);
        let chunks = storage.chunks.lock().unwrap();
        let west = &chunks[&ChunkPos::new(31, 0)];
        let east = &chunks[&ChunkPos::new(32, 0)];
        let glowstone = plank_data::blocks::default_state("minecraft:glowstone").unwrap();
        let east_has_glowstone = east.block(0, -60, 8) == glowstone;
        let expected = if east_has_glowstone { 14 } else { 0 };
        assert_eq!(
            block_light_at(west, 511, -60, 8),
            expected,
            "east chunk saved with glowstone: {east_has_glowstone}"
        );
    }

    #[test]
    fn several_threads_save_every_chunk_exactly_once() {
        let storage = TestStorage::default();
        let mut req = request(40, 4);
        req.center = ChunkPos::new(-17, 33);
        let report = pregenerate(&req, &TestGenerator::new(), &storage);
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!((report.total, report.submitted), (81 * 81, 81 * 81));
        let saved = positions(&storage.saves());
        let unique: HashSet<(i32, i32)> = saved.iter().copied().collect();
        assert_eq!(unique.len(), saved.len());
        let expected: HashSet<(i32, i32)> = (-57..=23)
            .flat_map(|x| (-7..=73).map(move |z| (x, z)))
            .collect();
        assert_eq!(unique, expected);
    }

    #[test]
    fn nothing_happens_for_radius_zero_or_a_non_persistent_generator() {
        let storage = TestStorage::default();
        let report = pregenerate(&request(0, 2), &TestGenerator::new(), &storage);
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!((report.total, report.submitted), (0, 0));

        let mut empty = TestGenerator::new();
        empty.persistent = false;
        let report = pregenerate(&request(3, 2), &empty, &storage);
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!((report.total, report.submitted), (0, 0));
        assert_eq!(empty.generated.load(Ordering::SeqCst), 0);
        assert!(storage.saves().is_empty());
    }

    #[test]
    fn a_cancel_flag_set_before_the_start_submits_nothing() {
        let storage = TestStorage::default();
        let req = request(2, 2);
        req.cancel.store(true, Ordering::SeqCst);
        let report = pregenerate(&req, &TestGenerator::new(), &storage);
        assert_eq!(report.outcome, PregenOutcome::Cancelled);
        assert_eq!((report.total, report.submitted), (25, 0));
        assert!(storage.saves().is_empty());
    }

    #[test]
    fn cancel_mid_run_stops_submitting() {
        for threads in [1, 3] {
            let storage = TestStorage::default();
            let req = request(10, threads);
            let mut generator = TestGenerator::new();
            generator.cancel_after = Some((30, Arc::clone(&req.cancel)));
            let report = pregenerate(&req, &generator, &storage);
            assert_eq!(
                report.outcome,
                PregenOutcome::Cancelled,
                "{threads} threads"
            );
            assert_eq!(report.total, 441);
            assert!(report.submitted >= 30 && report.submitted < report.total);
            assert_eq!(storage.saves().len() as u64, report.submitted);
        }
    }

    #[test]
    fn workers_wait_while_the_write_backlog_is_too_large() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let storage = TestStorage::default();
        storage.set_writes(9); // above max_pending_writes (8)
        let report = thread::scope(|scope| {
            let run = scope.spawn(|| pregenerate(&request(2, 2), &TestGenerator::new(), &storage));
            thread::sleep(Duration::from_millis(150));
            assert!(
                storage.saves().is_empty(),
                "submitted over the backlog limit"
            );
            assert!(!run.is_finished());
            storage.set_writes(8); // at the limit: submitting is allowed
            while storage.saves().len() < 25 {
                thread::sleep(Duration::from_millis(1));
            }
            // Every chunk was submitted, but the run still waits for the writes to land.
            thread::sleep(Duration::from_millis(50));
            assert!(!run.is_finished());
            storage.set_writes(0);
            run.join().unwrap()
        });
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!(report.submitted, 25);
        assert!(report.elapsed >= Duration::from_millis(150));
    }

    #[test]
    fn the_run_returns_only_after_every_write_landed() {
        let storage = TestStorage {
            queue_writes: true,
            ..TestStorage::default()
        };
        let mut req = request(1, 1);
        req.max_pending_writes = 100;
        let report = thread::scope(|scope| {
            let run = scope.spawn(|| pregenerate(&req, &TestGenerator::new(), &storage));
            while storage.saves().len() < 9 {
                thread::sleep(Duration::from_millis(1));
            }
            thread::sleep(Duration::from_millis(100));
            assert!(!run.is_finished(), "returned with 9 writes pending");
            storage.set_writes(0);
            run.join().unwrap()
        });
        assert_eq!(report.outcome, PregenOutcome::Completed);
        assert_eq!(report.submitted, 9);
    }

    #[test]
    fn cancelled_runs_also_wait_for_their_writes() {
        let storage = TestStorage {
            queue_writes: true,
            ..TestStorage::default()
        };
        let mut req = request(3, 1);
        req.max_pending_writes = 100;
        let mut generator = TestGenerator::new();
        generator.cancel_after = Some((4, Arc::clone(&req.cancel)));
        let report = thread::scope(|scope| {
            let run = scope.spawn(|| pregenerate(&req, &generator, &storage));
            // Wait for the four saves before clearing the backlog: under load a fixed sleep
            // could clear it early, and saves arriving afterwards would queue writes that
            // nothing ever clears (the drain would then wait forever).
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while storage.saves().len() < 4 && std::time::Instant::now() < deadline {
                thread::sleep(Duration::from_millis(1));
            }
            thread::sleep(Duration::from_millis(50));
            assert!(
                !run.is_finished(),
                "the run must wait for its queued writes"
            );
            assert_eq!(storage.saves().len(), 4);
            storage.set_writes(0);
            run.join().unwrap()
        });
        assert_eq!(report.outcome, PregenOutcome::Cancelled);
        assert_eq!(report.submitted, 4);
    }

    #[test]
    fn a_dead_storage_worker_fails_the_run() {
        let storage = TestStorage::default();
        storage.set_dead();
        let report = pregenerate(&request(2, 2), &TestGenerator::new(), &storage);
        assert_eq!(report.outcome, PregenOutcome::StorageFailed);
        assert_eq!(report.submitted, 0);

        // A worker dying mid-run stops the workers and skips the drain (its writes are lost).
        let storage = TestStorage {
            queue_writes: true,
            die_after: Some(10),
            ..TestStorage::default()
        };
        let mut req = request(5, 1);
        req.max_pending_writes = 1000;
        let report = pregenerate(&req, &TestGenerator::new(), &storage);
        assert_eq!(report.outcome, PregenOutcome::StorageFailed);
        assert_eq!(report.submitted, 10);
    }

    #[test]
    fn a_panicking_generator_fails_the_run_instead_of_unwinding() {
        let storage = TestStorage::default();
        let mut generator = TestGenerator::new();
        generator.panic_at = Some(3);
        let report = pregenerate(&request(2, 1), &generator, &storage);
        assert_eq!(report.outcome, PregenOutcome::StorageFailed);
        assert_eq!(report.submitted, 2);
    }

    #[test]
    fn regions_cover_the_square_exactly() {
        for (center, radius) in [
            (ChunkPos::new(0, 0), 32),
            (ChunkPos::new(31, -32), 1),
            (ChunkPos::new(i32::MAX, i32::MIN), 2),
        ] {
            let regions = regions_in_order(center, radius);
            let chunks: Vec<ChunkPos> = regions.iter().flat_map(|r| r.chunks()).collect();
            let unique: HashSet<(i32, i32)> = chunks.iter().map(|p| (p.x, p.z)).collect();
            assert_eq!(unique.len(), chunks.len());
            for region in &regions {
                let rx = region.min_x.div_euclid(32);
                let rz = region.min_z.div_euclid(32);
                assert_eq!(region.max_x.div_euclid(32), rx);
                assert_eq!(region.max_z.div_euclid(32), rz);
            }
            if center.x == i32::MAX {
                // Clipped at the coordinate limits: only the 3×3 part inside i32.
                assert_eq!(chunks.len(), 9);
            } else {
                assert_eq!(chunks.len() as u64, square_size(radius));
            }
        }
        // R81: 4225 chunks at the default radius 32, in 9 regions around the origin, the
        // origin's region first.
        let regions = regions_in_order(ChunkPos::new(0, 0), 32);
        assert_eq!(regions.len(), 9);
        assert_eq!((regions[0].min_x, regions[0].min_z), (0, 0));
        assert_eq!(square_size(32), 4225);
        assert_eq!(
            RegionCursor::new(ChunkPos::new(0, 0), 32).chunk_count(),
            4225
        );
    }

    #[test]
    fn regions_come_ring_by_ring_nearest_first() {
        let regions = regions_in_order(ChunkPos::new(0, 0), 100);
        let ring = |r: &Region| {
            let (rx, rz) = (r.min_x.div_euclid(32), r.min_z.div_euclid(32));
            rx.abs().max(rz.abs())
        };
        assert!(regions.windows(2).all(|w| ring(&w[0]) <= ring(&w[1])));
        assert_eq!(ring(&regions[0]), 0);
    }

    #[test]
    fn the_largest_radius_is_lazy_and_does_not_overflow() {
        let mut cursor = RegionCursor::new(ChunkPos::new(0, 0), MAX_RADIUS);
        assert_eq!(cursor.chunk_count(), square_size(MAX_RADIUS));
        assert_eq!(square_size(MAX_RADIUS), 3_750_001 * 3_750_001);
        // Taking the first regions only builds the first rings.
        let first: Vec<Region> = cursor.by_ref().take(10).collect();
        assert_eq!(first.len(), 10);
        assert!(cursor.ring <= 3, "only the first rings were built");
        assert_eq!(square_size(u32::MAX), u64::MAX, "saturates");
    }

    #[test]
    fn a_radius_past_the_world_is_clamped() {
        let storage = TestStorage::default();
        let mut generator = TestGenerator::new();
        let mut req = request(u32::MAX, 1);
        generator.cancel_after = Some((1, Arc::clone(&req.cancel)));
        req.max_pending_writes = usize::MAX;
        let report = pregenerate(&req, &generator, &storage);
        assert_eq!(report.total, square_size(MAX_RADIUS));
        assert_eq!(report.outcome, PregenOutcome::Cancelled);
    }

    #[test]
    fn percent_handles_empty_totals() {
        assert_eq!(percent(0, 0), 100);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(25, 25), 100);
    }
}
