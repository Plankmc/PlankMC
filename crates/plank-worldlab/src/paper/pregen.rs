//! Pregeneration of the square inside a Paper container.
//!
//! * **Chunky** (the pinned plugin jar, see [`crate::paper::runtime`]): `chunky world world`,
//!   `chunky shape square`, `chunky center <cx*16+8> <cz*16+8>`, `chunky radius <r*16>`,
//!   `chunky start`, then poll `chunky progress` until no task runs (and/or the log line
//!   `Task finished for ...`).
//! * **Forceload**: the square is split into rectangles of at most 256 chunks; for each,
//!   `forceload add <x1> <z1> <x2> <z2>` (block coordinates), poll until every chunk of the
//!   rectangle is `minecraft:full` on disk (`save-all flush`, copy the region directory,
//!   [`crate::anvil::scan_statuses`]), then `forceload remove all`.
//! * After either, the chunks still missing are topped up with forceload ([`PregenStrategy::Auto`]).
//!
//! Replies observed on Paper 26.3 build 252 with Chunky 1.5.66 (kept in the constants below):
//!
//! ```text
//! chunky world world     [Chunky] World changed to minecraft:overworld.
//! chunky start           [Chunky] Task started in minecraft:overworld for the square region centered at 8, 8 with radius 32.
//! chunky progress        [Chunky] Task running for minecraft:overworld. Processed: 1813 chunks (17.77%), ETA: ...
//!                        [Chunky] No tasks running.
//! log                    [Chunky] Task finished for minecraft:overworld. Processed: 25 chunks (100.00%), Total time: 0:00:00
//! forceload add ...      Marked chunk [200, 200] in minecraft:overworld to be force loaded
//!                        Too many chunks in the specified area (maximum 256, but specified 361)
//! unknown command        Unknown or incomplete command. See below for error
//! ```
//!
//! A center of `c * 16 + 8` with a radius of `r * 16` blocks makes Chunky cover exactly the
//! chunks `c - r ..= c + r` (radius 2 processed 25 chunks); flat chunks generate at about
//! 1600 chunks per second.
//!
//! **Owner: WP-A.**

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use crate::anvil;
use crate::model::ChunkCoord;
use crate::paper::PaperContainer;
use crate::settings::{OVERWORLD, PregenStrategy, WorldSpec};

/// Vanilla's limit of `forceload add`.
pub const FORCELOAD_MAX_CHUNKS: usize = 256;

/// Reply of a command the server does not know (e.g. `chunky` without the plugin).
const UNKNOWN_COMMAND: &str = "Unknown or incomplete command";
/// `chunky world` accepted.
const CHUNKY_WORLD_CHANGED: &str = "World changed to";
/// `chunky shape` accepted.
const CHUNKY_SHAPE_CHANGED: &str = "Shape changed to";
/// `chunky center` accepted.
const CHUNKY_CENTER_CHANGED: &str = "Center changed to";
/// `chunky radius` accepted.
const CHUNKY_RADIUS_CHANGED: &str = "Radius changed to";
/// `chunky start` accepted.
const CHUNKY_TASK_STARTED: &str = "Task started";
/// `chunky start` while a task for the world runs (it is then simply awaited).
const CHUNKY_ALREADY_STARTED: &str = "Task already started";
/// `chunky progress` while a task runs.
const CHUNKY_TASK_RUNNING: &str = "Task running";
/// `chunky progress` when idle.
const CHUNKY_NO_TASKS: &str = "No tasks running";
/// Log line written when a task completes.
const CHUNKY_TASK_FINISHED: &str = "Task finished for";
/// `forceload add` accepted (`Marked chunk ...` / `Marked N chunks ...`).
const FORCELOAD_MARKED: &str = "Marked";
/// `forceload add` over chunks that are already forced.
const FORCELOAD_NOTHING: &str = "No chunks were marked";
/// The status of a fully generated chunk.
const FULL: &str = "minecraft:full";

/// How often Chunky's progress is polled. Do not poll sooner: Chunky reports a small flat square
/// done within half a second, before every chunk reached the disk, and the top-up with
/// forceload then changes the strategy the report records (seen with a 500 ms poll).
const CHUNKY_POLL: Duration = Duration::from_secs(2);
/// How often forceloaded chunks are checked on disk.
const FORCELOAD_POLL: Duration = Duration::from_secs(3);

/// Numbers the scratch copies of the region directory.
static COPY_COUNTER: AtomicU64 = AtomicU64::new(0);

/// What pregeneration did.
#[derive(Debug, Clone, PartialEq)]
pub struct PregenOutcome {
    /// `chunky`, `forceload` or `chunky+forceload`.
    pub strategy: String,
    /// Chunks in the square.
    pub chunks_requested: usize,
    /// Chunks of the square FULL on disk at the end.
    pub chunks_full: usize,
    /// Wall time.
    pub seconds: f64,
}

/// Pregenerates the square of `world`; `scratch` is a temporary directory for region copies.
pub fn pregenerate(
    container: &PaperContainer,
    world: &WorldSpec,
    dimension: &str,
    strategy: PregenStrategy,
    scratch: &Path,
) -> Result<PregenOutcome> {
    // Chunky is only driven for the overworld; other dimensions are forceloaded through
    // `execute in <dimension>`.
    let strategy = if dimension == OVERWORLD {
        strategy
    } else {
        PregenStrategy::Forceload
    };
    let started = Instant::now();
    fs::create_dir_all(scratch).with_context(|| format!("creating {}", scratch.display()))?;
    let mut used = Vec::new();
    match strategy {
        PregenStrategy::Chunky => {
            chunky(container, world)?;
            used.push("chunky");
        }
        PregenStrategy::Auto => match chunky(container, world) {
            Ok(()) => used.push("chunky"),
            Err(e) => println!("[pregen] Chunky failed ({e:#}); using forceload"),
        },
        PregenStrategy::Forceload => {}
    }
    let mut missing = missing_full_chunks(container, world, dimension, scratch)?;
    if !missing.is_empty() && strategy != PregenStrategy::Chunky {
        println!(
            "[pregen] forceloading {} chunks not full on disk",
            missing.len()
        );
        forceload(container, dimension, &missing, scratch)?;
        used.push("forceload");
        missing = missing_full_chunks(container, world, dimension, scratch)?;
    }
    if used.is_empty() {
        used.push(match strategy {
            PregenStrategy::Chunky => "chunky",
            PregenStrategy::Auto | PregenStrategy::Forceload => "forceload",
        });
    }
    let requested = world.chunk_count();
    Ok(PregenOutcome {
        strategy: used.join("+"),
        chunks_requested: requested,
        chunks_full: requested.saturating_sub(missing.len()),
        seconds: started.elapsed().as_secs_f64(),
    })
}

/// Runs Chunky over the square and waits for it to finish.
pub fn chunky(container: &PaperContainer, world: &WorldSpec) -> Result<()> {
    let reply = container.command("chunky world world")?;
    ensure!(
        !reply.contains(UNKNOWN_COMMAND),
        "the Chunky plugin is not loaded (`chunky` is an unknown command)"
    );
    if !reply.contains(CHUNKY_WORLD_CHANGED) {
        expect_reply(
            container,
            "chunky world minecraft:overworld",
            &[CHUNKY_WORLD_CHANGED],
        )?;
    }
    expect_reply(container, "chunky shape square", &[CHUNKY_SHAPE_CHANGED])?;
    let (x, z) = chunky_center(world.center);
    expect_reply(
        container,
        &format!("chunky center {x} {z}"),
        &[CHUNKY_CENTER_CHANGED],
    )?;
    expect_reply(
        container,
        &format!("chunky radius {}", u64::from(world.radius) * 16),
        &[CHUNKY_RADIUS_CHANGED],
    )?;

    let finished_before = container.logs()?.matches(CHUNKY_TASK_FINISHED).count();
    let mut reply = container.command("chunky start")?;
    if reply.contains("chunky confirm") {
        reply = container.command("chunky confirm")?;
    }
    ensure!(
        reply.contains(CHUNKY_TASK_STARTED) || reply.contains(CHUNKY_ALREADY_STARTED),
        "`chunky start` answered: {}",
        reply.trim()
    );
    let chunks = world.chunk_count();
    let timeout = chunky_timeout(chunks);
    let started = Instant::now();
    let mut last_print = Instant::now();
    loop {
        thread::sleep(CHUNKY_POLL);
        let progress = container.command("chunky progress")?;
        if progress.contains(CHUNKY_NO_TASKS)
            || container.logs()?.matches(CHUNKY_TASK_FINISHED).count() > finished_before
        {
            println!(
                "[pregen] Chunky finished {chunks} chunks in {:.1} s",
                started.elapsed().as_secs_f64()
            );
            return Ok(());
        }
        ensure!(
            progress.contains(CHUNKY_TASK_RUNNING),
            "`chunky progress` answered: {}",
            progress.trim()
        );
        if started.elapsed() > timeout {
            container.command("chunky cancel").ok();
            container.command("chunky confirm").ok();
            bail!(
                "Chunky did not finish {chunks} chunks within {} s: {}",
                timeout.as_secs(),
                progress.trim()
            );
        }
        if last_print.elapsed() >= Duration::from_secs(10) {
            println!("[pregen] {}", progress.trim());
            last_print = Instant::now();
        }
    }
}

/// Forceloads `chunks` rectangle by rectangle until each is FULL on disk.
pub fn forceload(
    container: &PaperContainer,
    dimension: &str,
    chunks: &[ChunkCoord],
    scratch: &Path,
) -> Result<()> {
    let scope = execute_in(dimension);
    let wanted: BTreeSet<ChunkCoord> = chunks.iter().copied().collect();
    let rects = rectangles(chunks);
    for (i, &(min, max)) in rects.iter().enumerate() {
        let inside: Vec<ChunkCoord> = wanted
            .iter()
            .copied()
            .filter(|c| (min.x..=max.x).contains(&c.x) && (min.z..=max.z).contains(&c.z))
            .collect();
        let block = |chunk: i32, offset: i64| i64::from(chunk) * 16 + offset;
        let command = format!(
            "{scope}forceload add {} {} {} {}",
            block(min.x, 0),
            block(min.z, 0),
            block(max.x, 15),
            block(max.z, 15)
        );
        expect_reply(container, &command, &[FORCELOAD_MARKED, FORCELOAD_NOTHING])?;
        let timeout = forceload_timeout(inside.len());
        let started = Instant::now();
        let mut wait = Duration::from_secs(1);
        let result = loop {
            thread::sleep(wait);
            wait = FORCELOAD_POLL;
            let missing = missing_among(container, dimension, &inside, scratch)?;
            if missing.is_empty() {
                break Ok(());
            }
            if started.elapsed() > timeout {
                break Err(anyhow::anyhow!(
                    "{} of {} forceloaded chunks still not full after {} s (first: {})",
                    missing.len(),
                    inside.len(),
                    timeout.as_secs(),
                    missing[0]
                ));
            }
        };
        container.command(&format!("{scope}forceload remove all"))?;
        result?;
        println!(
            "[pregen] forceload {}/{}: {} chunks full ({} to {})",
            i + 1,
            rects.len(),
            inside.len(),
            min,
            max
        );
    }
    Ok(())
}

/// Forceloads `chunks` of a world that was saved without light and waits until each is saved
/// with light the server trusts (`starlight.light_version`), which it writes only for a chunk
/// it has lit.
pub fn forceload_until_lit(
    container: &PaperContainer,
    dimension: &str,
    chunks: &[ChunkCoord],
    scratch: &Path,
) -> Result<()> {
    let scope = execute_in(dimension);
    for (min, max) in rectangles(chunks) {
        let inside: Vec<ChunkCoord> = chunks
            .iter()
            .copied()
            .filter(|c| (min.x..=max.x).contains(&c.x) && (min.z..=max.z).contains(&c.z))
            .collect();
        let command = format!(
            "{scope}forceload add {} {} {} {}",
            i64::from(min.x) * 16,
            i64::from(min.z) * 16,
            i64::from(max.x) * 16 + 15,
            i64::from(max.z) * 16 + 15
        );
        expect_reply(container, &command, &[FORCELOAD_MARKED, FORCELOAD_NOTHING])?;
        let timeout = forceload_timeout(inside.len());
        let started = Instant::now();
        let result = loop {
            thread::sleep(FORCELOAD_POLL);
            let unlit = unlit_among(container, dimension, &inside, scratch)?;
            if unlit.is_empty() {
                break Ok(());
            }
            if started.elapsed() > timeout {
                break Err(anyhow::anyhow!(
                    "Paper has not lit {} of {} forceloaded chunks after {} s (first: {})",
                    unlit.len(),
                    inside.len(),
                    timeout.as_secs(),
                    unlit[0]
                ));
            }
        };
        container.command(&format!("{scope}forceload remove all"))?;
        result?;
    }
    Ok(())
}

/// Those of `chunks` that the server has not saved with trusted light yet.
fn unlit_among(
    container: &PaperContainer,
    dimension: &str,
    chunks: &[ChunkCoord],
    scratch: &Path,
) -> Result<Vec<ChunkCoord>> {
    container.save_all()?;
    remove_old_copies(scratch);
    let k = COPY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = container.copy_region_dir(dimension, &scratch.join(format!("regions-{k}")))?;
    let mut lit = BTreeSet::new();
    for (_, path) in anvil::region_files(&dir)? {
        let region = anvil::RegionFile::open(&path)?;
        for pos in region.chunks() {
            if chunks.contains(&pos)
                && region
                    .read_chunk(pos)?
                    .is_some_and(|root| root.contains_key("starlight.light_version"))
            {
                lit.insert(pos);
            }
        }
    }
    fs::remove_dir_all(&dir).ok();
    Ok(chunks
        .iter()
        .copied()
        .filter(|c| !lit.contains(c))
        .collect())
}

/// Splits a set of chunks into axis-aligned rectangles `(min, max)` (inclusive) of at most
/// [`FORCELOAD_MAX_CHUNKS`] chunks that cover exactly those chunks.
///
/// Rows are cut into runs of consecutive X (at most [`FORCELOAD_MAX_CHUNKS`] wide); runs with
/// the same X range in consecutive rows are stacked while the rectangle stays within the
/// limit. A square therefore becomes full-width bands of `floor(256 / side)` rows.
pub fn rectangles(chunks: &[ChunkCoord]) -> Vec<(ChunkCoord, ChunkCoord)> {
    let max = i64::try_from(FORCELOAD_MAX_CHUNKS).unwrap_or(i64::MAX);
    let mut rows: BTreeMap<i32, BTreeSet<i32>> = BTreeMap::new();
    for c in chunks {
        rows.entry(c.z).or_default().insert(c.x);
    }
    let mut done = Vec::new();
    // Open rectangles by X range: (min z, max z).
    let mut open: BTreeMap<(i32, i32), (i32, i32)> = BTreeMap::new();
    for (&z, xs) in &rows {
        // Rectangles that did not reach the previous row cannot grow any more.
        let closed: Vec<(i32, i32)> = open
            .iter()
            .filter(|&(_, &(_, z2))| i64::from(z2) + 1 != i64::from(z))
            .map(|(&key, _)| key)
            .collect();
        for key in closed {
            if let Some((z1, z2)) = open.remove(&key) {
                done.push((ChunkCoord::new(key.0, z1), ChunkCoord::new(key.1, z2)));
            }
        }
        for (x1, x2) in runs(xs, max) {
            let width = i64::from(x2) - i64::from(x1) + 1;
            match open.get_mut(&(x1, x2)) {
                Some((z1, z2)) if width * (i64::from(z) - i64::from(*z1) + 1) <= max => {
                    *z2 = z;
                }
                _ => {
                    if let Some((z1, z2)) = open.insert((x1, x2), (z, z)) {
                        done.push((ChunkCoord::new(x1, z1), ChunkCoord::new(x2, z2)));
                    }
                }
            }
        }
        // Rectangles not continued in this row are closed at the next row (or the end).
    }
    for ((x1, x2), (z1, z2)) in open {
        done.push((ChunkCoord::new(x1, z1), ChunkCoord::new(x2, z2)));
    }
    done.sort_by_key(|&(min, max)| (min.z, min.x, max.z, max.x));
    done
}

/// Maximal runs of consecutive values, each at most `max` long.
fn runs(xs: &BTreeSet<i32>, max: i64) -> Vec<(i32, i32)> {
    let mut out = Vec::new();
    let mut current: Option<(i32, i32)> = None;
    for &x in xs {
        current = match current {
            Some((start, end))
                if i64::from(end) + 1 == i64::from(x) && i64::from(x) - i64::from(start) < max =>
            {
                Some((start, x))
            }
            Some(run) => {
                out.push(run);
                Some((x, x))
            }
            None => Some((x, x)),
        };
    }
    out.extend(current);
    out
}

/// Chunks of `world`'s square that are not FULL on disk (flushes and copies the regions).
pub fn missing_full_chunks(
    container: &PaperContainer,
    world: &WorldSpec,
    dimension: &str,
    scratch: &Path,
) -> Result<Vec<ChunkCoord>> {
    missing_among(container, dimension, &world.chunks(), scratch)
}

/// The prefix that runs a command in `dimension` (`execute in <dimension> run `); empty for the
/// overworld, where the plain command already applies.
fn execute_in(dimension: &str) -> String {
    if dimension == OVERWORLD {
        String::new()
    } else {
        format!("execute in {dimension} run ")
    }
}

/// Those of `chunks` that are not FULL on disk, sorted.
fn missing_among(
    container: &PaperContainer,
    dimension: &str,
    chunks: &[ChunkCoord],
    scratch: &Path,
) -> Result<Vec<ChunkCoord>> {
    container.save_all()?;
    remove_old_copies(scratch);
    let k = COPY_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = container.copy_region_dir(dimension, &scratch.join(format!("regions-{k}")))?;
    let statuses = anvil::scan_statuses(&dir);
    fs::remove_dir_all(&dir).ok();
    Ok(not_full(chunks, &statuses?))
}

/// Those of `chunks` whose status is not FULL, sorted and without duplicates.
fn not_full(chunks: &[ChunkCoord], statuses: &BTreeMap<ChunkCoord, String>) -> Vec<ChunkCoord> {
    let missing: BTreeSet<ChunkCoord> = chunks
        .iter()
        .copied()
        .filter(|c| statuses.get(c).is_none_or(|s| s != FULL && s != "full"))
        .collect();
    missing.into_iter().collect()
}

/// Deletes leftover `regions-*` copies (best effort).
fn remove_old_copies(scratch: &Path) {
    let Ok(entries) = fs::read_dir(scratch) else {
        return;
    };
    let old: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("regions-"))
        })
        .collect();
    for path in old {
        fs::remove_dir_all(path).ok();
    }
}

/// Runs a command and requires one of `accepted` in the reply.
pub(super) fn expect_reply(
    container: &PaperContainer,
    command: &str,
    accepted: &[&str],
) -> Result<String> {
    let reply = container.command(command)?;
    ensure!(
        accepted.iter().any(|a| reply.contains(a)),
        "`{command}` answered: {}",
        reply.trim()
    );
    Ok(reply)
}

/// Chunky's center (block coordinates) for a square centered on `chunk`.
fn chunky_center(chunk: ChunkCoord) -> (i64, i64) {
    (i64::from(chunk.x) * 16 + 8, i64::from(chunk.z) * 16 + 8)
}

/// How long Chunky may take: 120 s + 0.5 s per chunk.
fn chunky_timeout(chunks: usize) -> Duration {
    Duration::from_secs(120) + Duration::from_millis(500).saturating_mul(saturate(chunks))
}

/// How long one forceloaded rectangle may take: 60 s + 1 s per chunk.
fn forceload_timeout(chunks: usize) -> Duration {
    Duration::from_secs(60) + Duration::from_secs(1).saturating_mul(saturate(chunks))
}

fn saturate(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{DEFAULT_SEED, LevelType};

    fn square(center: ChunkCoord, radius: u32) -> Vec<ChunkCoord> {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: DEFAULT_SEED,
            generator_settings: None,
            structures: false,
            center,
            radius,
        }
        .chunks()
    }

    /// Checks that `rects` cover exactly `chunks`, without overlap, within the limit.
    fn assert_exact_cover(chunks: &[ChunkCoord], rects: &[(ChunkCoord, ChunkCoord)]) {
        let wanted: BTreeSet<ChunkCoord> = chunks.iter().copied().collect();
        let mut covered = BTreeSet::new();
        for &(min, max) in rects {
            assert!(min.x <= max.x && min.z <= max.z, "{min} {max}");
            let mut count = 0;
            for z in min.z..=max.z {
                for x in min.x..=max.x {
                    let c = ChunkCoord::new(x, z);
                    assert!(wanted.contains(&c), "{c} is not wanted ({min}..{max})");
                    assert!(covered.insert(c), "{c} covered twice");
                    count += 1;
                }
            }
            assert!(
                count <= FORCELOAD_MAX_CHUNKS,
                "{count} chunks in {min}..{max}"
            );
        }
        assert_eq!(covered, wanted);
    }

    #[test]
    fn square_radius_8_is_two_bands() {
        let chunks = square(ChunkCoord::new(0, 0), 8);
        let rects = rectangles(&chunks);
        assert_exact_cover(&chunks, &rects);
        // 17 columns: 15 rows (255 chunks) + 2 rows.
        assert_eq!(
            rects,
            [
                (ChunkCoord::new(-8, -8), ChunkCoord::new(8, 6)),
                (ChunkCoord::new(-8, 7), ChunkCoord::new(8, 8)),
            ]
        );
    }

    #[test]
    fn square_radius_32_is_bands_of_three_rows() {
        let chunks = square(ChunkCoord::new(-3, 5), 32);
        let rects = rectangles(&chunks);
        assert_exact_cover(&chunks, &rects);
        // 65 columns: floor(256 / 65) = 3 rows per band, 65 rows -> 22 bands.
        assert_eq!(rects.len(), 22);
        assert!(rects.iter().all(|(min, max)| min.x == -35 && max.x == 29));
        assert!(rects[..21].iter().all(|(min, max)| max.z - min.z == 2));
    }

    #[test]
    fn single_chunk_and_empty() {
        assert!(rectangles(&[]).is_empty());
        let one = [ChunkCoord::new(-7, 9)];
        assert_eq!(rectangles(&one), [(one[0], one[0])]);
    }

    #[test]
    fn scattered_chunks() {
        let chunks = [
            ChunkCoord::new(0, 0),
            ChunkCoord::new(2, 0),
            ChunkCoord::new(3, 0),
            ChunkCoord::new(2, 1),
            ChunkCoord::new(3, 1),
            ChunkCoord::new(-100, 50),
            ChunkCoord::new(0, 3),
            // Duplicates are ignored.
            ChunkCoord::new(0, 0),
        ];
        let rects = rectangles(&chunks);
        assert_exact_cover(&chunks, &rects);
        assert!(rects.contains(&(ChunkCoord::new(2, 0), ChunkCoord::new(3, 1))));
        assert_eq!(rects.len(), 4);
    }

    #[test]
    fn long_rows_are_cut() {
        let row: Vec<ChunkCoord> = (-300..300).map(|x| ChunkCoord::new(x, 4)).collect();
        let rects = rectangles(&row);
        assert_exact_cover(&row, &rects);
        assert_eq!(rects.len(), 3);
        // A ring (square outline) leaves holes that must not be covered.
        let ring: Vec<ChunkCoord> = square(ChunkCoord::new(0, 0), 20)
            .into_iter()
            .filter(|c| c.x.abs() == 20 || c.z.abs() == 20)
            .collect();
        assert_exact_cover(&ring, &rectangles(&ring));
    }

    #[test]
    fn pseudo_random_sets() {
        // A small LCG: deterministic, no dependency.
        let mut state: u64 = 0x2545_F491_4F6C_DD1D;
        for _ in 0..20 {
            let chunks: Vec<ChunkCoord> = (0..400)
                .filter_map(|_| {
                    state = state
                        .wrapping_mul(6_364_136_223_846_793_005)
                        .wrapping_add(1_442_695_040_888_963_407);
                    let v = state >> 33;
                    (!v.is_multiple_of(3)).then(|| {
                        ChunkCoord::new(
                            i32::try_from(v % 40).unwrap() - 20,
                            i32::try_from((v >> 8) % 40).unwrap() - 20,
                        )
                    })
                })
                .collect();
            assert_exact_cover(&chunks, &rectangles(&chunks));
        }
    }

    #[test]
    fn status_filter() {
        let chunks = square(ChunkCoord::new(0, 0), 1);
        let mut statuses = BTreeMap::new();
        for c in &chunks {
            statuses.insert(*c, FULL.to_owned());
        }
        statuses.insert(ChunkCoord::new(1, 1), "minecraft:features".to_owned());
        statuses.remove(&ChunkCoord::new(-1, 0));
        statuses.insert(ChunkCoord::new(0, 1), "full".to_owned());
        assert_eq!(
            not_full(&chunks, &statuses),
            [ChunkCoord::new(-1, 0), ChunkCoord::new(1, 1)]
        );
    }

    #[test]
    fn chunky_parameters() {
        assert_eq!(chunky_center(ChunkCoord::new(0, 0)), (8, 8));
        assert_eq!(chunky_center(ChunkCoord::new(-2, 3)), (-24, 56));
        assert_eq!(
            chunky_timeout(289),
            Duration::from_millis(120_000 + 144_500)
        );
        assert_eq!(forceload_timeout(255), Duration::from_secs(315));
    }
}
