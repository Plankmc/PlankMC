//! 26.4's biomes step: one biome per block from the 4×4×4 noise biomes.
//!
//! 26.3 stores the noise biomes and zooms when a block's biome is asked for; 26.4 runs the zoom
//! once per chunk (`ChunkStatusTasks.upscaleBiomes`, `CachedChunkBiomeResolver`) and stores the
//! result. Nothing of 26.3 uses this module, and generation itself still zooms on demand.

use std::ops::Range;

use plank_game::environment::biome_zoom::{cell_fiddles, hashed_seed};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, ContainerKind};

/// Quart cells of the chunk along x and z, with one cell of margin on each side.
const SIDE: usize = 6;

/// The noise biomes and corner jitters of a chunk and its margin of one cell.
#[derive(Default)]
struct Cells {
    biomes: Vec<u32>,
    fiddles: Vec<[f64; 3]>,
    height: usize,
}

impl Cells {
    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (x * SIDE + z) * self.height + y
    }
}

/// Reusable scratch of one upscale: the chunk's cells and one section's 4096 block biomes.
/// A generation worker keeps one and refills it per chunk, instead of allocating the cell
/// buffers and every section's values anew.
#[derive(Default)]
pub struct UpscaleScratch {
    cells: Cells,
    blocks: Vec<u32>,
}

thread_local! {
    /// The calling worker's scratch, taken out for one upscale and put back after it.
    static SCRATCH: std::cell::RefCell<UpscaleScratch> =
        const { std::cell::RefCell::new(UpscaleScratch {
            cells: Cells {
                biomes: Vec::new(),
                fiddles: Vec::new(),
                height: 0,
            },
            blocks: Vec::new(),
        }) };
}

/// The biome of every block of `chunk`, for each section of `sections` from the lowest up: 4096
/// ids per section in the container's index order (Y, then Z, then X).
///
/// `noise_biome` is asked for the cells (a block's coordinates divided by four) of the chunk and
/// of one cell around it. The margin reaches one cell below and above `sections`, and that height
/// is passed on as it is, because each kind of chunk limits it in its own way:
///
/// - a chunk that still has its noise biomes answers with the cell at [`clamp_cell`];
/// - a finished chunk has dropped them before its features and answers with its block biome at
///   [`cell_block`]. Above the overworld that is block 319, not the lowest block of the last
///   cell (316), and the two can have different biomes.
///
/// `sections` is the chunk's whole range of section coordinates. `seed` is the world seed, not
/// its hash.
pub fn upscale_biomes(
    noise_biome: impl Fn(i32, i32, i32) -> u32,
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
) -> Vec<Vec<u32>> {
    let mut scratch = UpscaleScratch::default();
    let mut blocks = Vec::new();
    upscale_biomes_with_scratch(
        noise_biome,
        seed,
        chunk,
        sections,
        &mut scratch,
        &mut |_, values| blocks.push(values.to_vec()),
    );
    blocks
}

/// [`upscale_biomes`] into `emit` (section index from the lowest, then its 4096 ids in
/// container index order), reusing `scratch`'s buffers: nothing is allocated per chunk
/// once the buffers have grown to the chunk's size.
pub fn upscale_biomes_with_scratch(
    noise_biome: impl Fn(i32, i32, i32) -> u32,
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
    scratch: &mut UpscaleScratch,
    emit: &mut dyn FnMut(usize, &[u32]),
) {
    let count = usize::try_from(sections.end - sections.start).unwrap_or(0);
    if count == 0 {
        return;
    }
    let zoom_seed = hashed_seed(seed);
    let (low, high) = (sections.start * 4, sections.end * 4 - 1);
    let height = count * 4 + 2;
    let cells = &mut scratch.cells;
    cells.biomes.clear();
    cells.fiddles.clear();
    cells.height = height;
    for x in chunk.x * 4 - 1..chunk.x * 4 + 5 {
        for z in chunk.z * 4 - 1..chunk.z * 4 + 5 {
            for y in low - 1..=high + 1 {
                cells.biomes.push(noise_biome(x, y, z));
                cells.fiddles.push(cell_fiddles(zoom_seed, (x, y, z)));
            }
        }
    }
    scratch.blocks.resize(4096, 0);
    for section in 0..count {
        upscale_section_into(&scratch.cells, section * 4, &mut scratch.blocks);
        emit(section, &scratch.blocks);
    }
}

/// [`upscale_biomes_with_scratch`] on the calling thread's own scratch, kept between
/// chunks: generation workers upscale chunk after chunk on their thread, so their cell
/// and section buffers are allocated once. A nested upscale on the same thread (one
/// started from inside `emit`) takes a fresh scratch for its duration.
pub fn upscale_biomes_reusing(
    noise_biome: impl Fn(i32, i32, i32) -> u32,
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
    emit: &mut dyn FnMut(usize, &[u32]),
) {
    with_thread_scratch(|scratch| {
        upscale_biomes_with_scratch(noise_biome, seed, chunk, sections, scratch, &mut *emit);
    });
}

/// Runs `run` on the calling thread's own scratch (see [`upscale_biomes_reusing`]).
fn with_thread_scratch(run: impl FnOnce(&mut UpscaleScratch)) {
    let mut scratch = SCRATCH.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    run(&mut scratch);
    SCRATCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        // Keep the buffers unless a nested upscale already left its own behind.
        if slot.cells.biomes.is_empty() && slot.blocks.is_empty() {
            *slot = scratch;
        }
    });
}

/// [`upscale_biomes`] on pre-resolved neighbourhood cells: `arrays[slot]` holds one
/// chunk's stored cells (section by section from `base_section`, the layout
/// `stored_noise_biome` reads), `finished[slot]` a finished neighbour answering at a
/// cell's corner block, slots ordered `(dx + 1) * 3 + (dz + 1)` for the chunk offsets
/// `dx`, `dz` in -1..=1 (the centre slot included). The margin grid is filled column by
/// column from these arrays directly, with the same values, fiddles and section zoom as
/// [`upscale_biomes_with_scratch`] on a per-cell resolver over them.
#[allow(clippy::too_many_arguments)]
pub fn upscale_biomes_batched_reusing(
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
    base_section: i32,
    arrays: &[Option<std::sync::Arc<Vec<u32>>>; 9],
    finished: &[Option<&Chunk>; 9],
    emit: &mut dyn FnMut(usize, &[u32]),
) {
    with_thread_scratch(|scratch| {
        upscale_biomes_batched(
            seed,
            chunk,
            sections.clone(),
            base_section,
            arrays,
            finished,
            scratch,
            &mut *emit,
        );
    });
}

/// [`upscale_biomes_batched_reusing`] into `scratch` (see [`upscale_biomes_with_scratch`]).
#[allow(clippy::too_many_arguments)]
fn upscale_biomes_batched(
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
    base_section: i32,
    arrays: &[Option<std::sync::Arc<Vec<u32>>>; 9],
    finished: &[Option<&Chunk>; 9],
    scratch: &mut UpscaleScratch,
    emit: &mut dyn FnMut(usize, &[u32]),
) {
    let count = usize::try_from(sections.end - sections.start).unwrap_or(0);
    if count == 0 {
        return;
    }
    let zoom_seed = hashed_seed(seed);
    let (low, high) = (sections.start * 4, sections.end * 4 - 1);
    let height = count * 4 + 2;
    // One row per margin height: the height itself (for the fiddle, unclamped) and the
    // stored-array offset of the clamped cell's row within its chunk column.
    let rows: Vec<(i32, usize)> = (low - 1..=high + 1)
        .map(|y| {
            let cell_y = clamp_cell(y, &sections);
            let section = usize::try_from(cell_y.div_euclid(4) - base_section).unwrap_or(0);
            let local_y = usize::try_from(cell_y & 3).unwrap_or(0);
            (y, section * 64 + local_y * 16)
        })
        .collect();
    let cells = &mut scratch.cells;
    cells.biomes.clear();
    cells.fiddles.clear();
    cells.height = height;
    for x in chunk.x * 4 - 1..chunk.x * 4 + 5 {
        let local_x = usize::try_from(x & 3).unwrap_or(0);
        for z in chunk.z * 4 - 1..chunk.z * 4 + 5 {
            let local_z = usize::try_from(z & 3).unwrap_or(0);
            let slot = usize::try_from(((x >> 2) - chunk.x + 1) * 3 + ((z >> 2) - chunk.z + 1))
                .unwrap_or(4);
            let column = local_z * 4 + local_x;
            for &(y, row) in &rows {
                let biome = match (finished.get(slot), arrays.get(slot)) {
                    (Some(Some(stored)), _) => {
                        let block = cell_block((x, y, z), &sections);
                        stored.biome_at(block.x, block.y, block.z)
                    }
                    (_, Some(Some(stored))) => stored
                        .get(row + column)
                        .copied()
                        .unwrap_or_else(crate::plains_biome_id),
                    _ => crate::plains_biome_id(),
                };
                cells.biomes.push(biome);
                cells.fiddles.push(cell_fiddles(zoom_seed, (x, y, z)));
            }
        }
    }
    scratch.blocks.resize(4096, 0);
    for section in 0..count {
        upscale_section_into(&scratch.cells, section * 4, &mut scratch.blocks);
        emit(section, &scratch.blocks);
    }
}

/// The 26.4 biomes step from stored noise: the 4096 block biomes of each section of
/// `sections`, for a chunk whose own noise biomes are `stored_noise` and whose neighbours are
/// either still on noise (`stored_noise` too) or finished (`finished`, read at the cell's
/// corner). `source` answers a noise cell of a chunk that is not stored at all; it is the
/// generator's biome source.
pub fn upscale_stored_biomes<'a>(
    seed: i64,
    pos: ChunkPos,
    sections: Range<i32>,
    stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
    finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    source: &dyn Fn(i32, i32, i32) -> u32,
) -> Vec<Vec<u32>> {
    let noise = |x: i32, y: i32, z: i32| {
        if let Some(chunk) = finished(x >> 2, z >> 2) {
            let block = cell_block((x, y, z), &sections);
            return chunk.biome_at(block.x, block.y, block.z);
        }
        if let Some(cell) = stored_noise(x, clamp_cell(y, &sections), z) {
            return cell;
        }
        source(x, clamp_cell(y, &sections), z)
    };
    upscale_biomes(noise, seed, pos, sections.clone())
}

/// The height of the cell that answers for `cell_y` in a chunk with noise biomes: the lowest or
/// highest cell for a height outside `sections`.
pub fn clamp_cell(cell_y: i32, sections: &Range<i32>) -> i32 {
    cell_y.clamp(sections.start * 4, sections.end * 4 - 1)
}

/// The block that answers for a cell in a finished chunk: the cell's lowest corner, with the
/// height limited to the blocks of `sections` afterwards.
pub fn cell_block((x, y, z): (i32, i32, i32), sections: &Range<i32>) -> BlockPos {
    let y = (y * 4).clamp(sections.start * 16, sections.end * 16 - 1);
    BlockPos::new(x * 4, y, z * 4)
}

/// One section into `blocks` (4096 entries); `bottom` is the cell row below it in `cells`.
fn upscale_section_into(cells: &Cells, bottom: usize, blocks: &mut [u32]) {
    assert_eq!(blocks.len(), 4096, "a section holds 4096 block biomes");
    // The blocks between eight cell centres share their corners; the outer groups are cut off
    // at the section's faces.
    let group = |cell: usize| (cell * 4).saturating_sub(2)..(cell * 4 + 2).min(16);
    for cell_x in 0..5 {
        for cell_z in 0..5 {
            for cell_y in 0..5 {
                let corners: [usize; 8] = std::array::from_fn(|corner| {
                    cells.index(
                        cell_x + (corner >> 2),
                        bottom + cell_y + ((corner >> 1) & 1),
                        cell_z + (corner & 1),
                    )
                });
                let first = cells.biomes[corners[0]];
                let uniform = corners.iter().all(|&at| cells.biomes[at] == first);
                for x in group(cell_x) {
                    for z in group(cell_z) {
                        for y in group(cell_y) {
                            let biome = if uniform {
                                first
                            } else {
                                cells.biomes[corners[nearest(cells, &corners, [x, y, z])]]
                            };
                            blocks[ContainerKind::BlockStates.index(x, y, z)] = biome;
                        }
                    }
                }
            }
        }
    }
}

/// The corner nearest to a block given by its coordinates in the section: the first minimum in
/// the order x, y, z. The squares are added x, y, z as the 26.4 resolver does; the on-demand zoom
/// adds them z, y, x, which can decide an exact tie the other way.
fn nearest(cells: &Cells, corners: &[usize; 8], block: [usize; 3]) -> usize {
    const QUARTERS: [f64; 4] = [0.0, 0.25, 0.5, 0.75];
    let [x, y, z] = block.map(|at| QUARTERS[(at + 2) & 3]);
    let square = |value: f64| value * value;
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for (corner, &at) in corners.iter().enumerate() {
        let side = |bit: usize, offset: f64| {
            if corner & bit == 0 {
                offset
            } else {
                offset - 1.0
            }
        };
        let [jitter_x, jitter_y, jitter_z] = cells.fiddles[at];
        let distance = square(side(4, x) + jitter_x)
            + square(side(2, y) + jitter_y)
            + square(side(1, z) + jitter_z);
        if best_distance > distance {
            best = corner;
            best_distance = distance;
        }
    }
    best
}
