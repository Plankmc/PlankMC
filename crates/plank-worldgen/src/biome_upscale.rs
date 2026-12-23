//! 26.4's biomes step: one biome per block from the 4×4×4 noise biomes.
//!
//! 26.3 stores the noise biomes and zooms when a block's biome is asked for; 26.4 runs the zoom
//! once per chunk (`ChunkStatusTasks.upscaleBiomes`, `CachedChunkBiomeResolver`) and stores the
//! result. Nothing of 26.3 uses this module, and generation itself still zooms on demand.

use std::ops::Range;

use plank_game::environment::biome_zoom::{cell_fiddles, hashed_seed};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, ContainerKind, PalettedContainer};

/// Quart cells of the chunk along x and z, with one cell of margin on each side.
const SIDE: usize = 6;

/// The noise biomes of a chunk and its margin of one cell, and the corner jitters of those
/// cells that a block has needed so far.
#[derive(Default)]
struct Cells {
    biomes: Vec<u32>,
    fiddles: Vec<Option<[f64; 3]>>,
    height: usize,
    /// The quart coordinates of the first cell.
    origin: (i32, i32, i32),
    /// The hashed world seed.
    zoom_seed: i64,
}

impl Cells {
    fn index(&self, x: usize, y: usize, z: usize) -> usize {
        (x * SIDE + z) * self.height + y
    }

    /// The corner jitter of the cell at `(x, y, z)` in the grid, hashed on first use.
    fn fiddle(&mut self, (x, y, z): (usize, usize, usize)) -> [f64; 3] {
        let at = self.index(x, y, z);
        // The grid is at most a few hundred cells along any axis.
        let quart = |origin: i32, cell: usize| origin + i32::try_from(cell).unwrap_or_default();
        let cell = (
            quart(self.origin.0, x),
            quart(self.origin.1, y),
            quart(self.origin.2, z),
        );
        let zoom_seed = self.zoom_seed;
        *self.fiddles[at].get_or_insert_with(|| cell_fiddles(zoom_seed, cell))
    }

    /// The one biome of all 6×6×6 cells around the section above the cell row `bottom`, if
    /// they hold only one: every block of that section then has it.
    fn uniform_section(&self, bottom: usize) -> Option<u32> {
        let first = self.biomes[self.index(0, bottom, 0)];
        self.biomes
            .chunks_exact(self.height)
            .all(|column| column[bottom..bottom + SIDE].iter().all(|&id| id == first))
            .then_some(first)
    }
}

/// The block biomes of one section, as the upscale hands them out.
#[derive(Debug, Clone, Copy)]
pub enum SectionBiomes<'a> {
    /// Every block has this biome.
    Uniform(u32),
    /// 4096 ids in container index order (Y, then Z, then X). They may still all be equal.
    Blocks(&'a [u32]),
}

impl SectionBiomes<'_> {
    /// The section's biome container, the one [`PalettedContainer::from_values`] builds
    /// from the 4096 values.
    #[must_use]
    pub fn to_container(self) -> PalettedContainer {
        match self {
            Self::Uniform(biome) => PalettedContainer::filled(ContainerKind::BlockBiomes, biome),
            Self::Blocks(values) => {
                PalettedContainer::from_values(ContainerKind::BlockBiomes, values)
            }
        }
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
                origin: (0, 0, 0),
                zoom_seed: 0,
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
        &mut |_, section| {
            blocks.push(match section {
                SectionBiomes::Uniform(biome) => vec![biome; 4096],
                SectionBiomes::Blocks(values) => values.to_vec(),
            });
        },
    );
    blocks
}

/// [`upscale_biomes`] into `emit` (section index from the lowest, then its biomes), reusing
/// `scratch`'s buffers: nothing is allocated per chunk once the buffers have grown to the
/// chunk's size.
pub fn upscale_biomes_with_scratch(
    noise_biome: impl Fn(i32, i32, i32) -> u32,
    seed: i64,
    chunk: ChunkPos,
    sections: Range<i32>,
    scratch: &mut UpscaleScratch,
    emit: &mut dyn FnMut(usize, SectionBiomes<'_>),
) {
    let count = usize::try_from(sections.end - sections.start).unwrap_or(0);
    if count == 0 {
        return;
    }
    let (low, high) = (sections.start * 4, sections.end * 4 - 1);
    let height = count * 4 + 2;
    let cells = &mut scratch.cells;
    cells.biomes.clear();
    cells.fiddles.clear();
    cells.height = height;
    cells.origin = (chunk.x * 4 - 1, low - 1, chunk.z * 4 - 1);
    cells.zoom_seed = hashed_seed(seed);
    for x in chunk.x * 4 - 1..chunk.x * 4 + 5 {
        for z in chunk.z * 4 - 1..chunk.z * 4 + 5 {
            for y in low - 1..=high + 1 {
                cells.biomes.push(noise_biome(x, y, z));
            }
        }
    }
    cells.fiddles.resize(cells.biomes.len(), None);
    scratch.blocks.resize(4096, 0);
    for section in 0..count {
        if let Some(biome) = scratch.cells.uniform_section(section * 4) {
            emit(section, SectionBiomes::Uniform(biome));
        } else {
            upscale_section_into(&mut scratch.cells, section * 4, &mut scratch.blocks);
            emit(section, SectionBiomes::Blocks(&scratch.blocks));
        }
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
    emit: &mut dyn FnMut(usize, SectionBiomes<'_>),
) {
    let mut scratch = SCRATCH.with(|slot| std::mem::take(&mut *slot.borrow_mut()));
    upscale_biomes_with_scratch(noise_biome, seed, chunk, sections, &mut scratch, emit);
    SCRATCH.with(|slot| {
        let mut slot = slot.borrow_mut();
        // Keep the buffers unless a nested upscale already left its own behind.
        if slot.cells.biomes.is_empty() && slot.blocks.is_empty() {
            *slot = scratch;
        }
    });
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
fn upscale_section_into(cells: &mut Cells, bottom: usize, blocks: &mut [u32]) {
    assert_eq!(blocks.len(), 4096, "a section holds 4096 block biomes");
    // The blocks between eight cell centres share their corners; the outer groups are cut off
    // at the section's faces.
    let group = |cell: usize| (cell * 4).saturating_sub(2)..(cell * 4 + 2).min(16);
    for cell_x in 0..5 {
        for cell_z in 0..5 {
            for cell_y in 0..5 {
                let corner_cell = |corner: usize| {
                    (
                        cell_x + (corner >> 2),
                        bottom + cell_y + ((corner >> 1) & 1),
                        cell_z + (corner & 1),
                    )
                };
                let biomes: [u32; 8] = std::array::from_fn(|corner| {
                    let (x, y, z) = corner_cell(corner);
                    cells.biomes[cells.index(x, y, z)]
                });
                let first = biomes[0];
                let squares = (!biomes.iter().all(|&id| id == first)).then(|| {
                    corner_squares(std::array::from_fn(|corner| {
                        cells.fiddle(corner_cell(corner))
                    }))
                });
                for x in group(cell_x) {
                    for z in group(cell_z) {
                        for y in group(cell_y) {
                            let biome = match &squares {
                                None => first,
                                Some(squares) => biomes[nearest(squares, [x, y, z])],
                            };
                            blocks[ContainerKind::BlockStates.index(x, y, z)] = biome;
                        }
                    }
                }
            }
        }
    }
}

/// For each of the eight corners and each axis, the squared distance along that axis of the
/// four block positions within a cell.
type Squares = [[[f64; 4]; 3]; 8];

/// The per-axis squares of a group's corners, given their jitters.
fn corner_squares(fiddles: [[f64; 3]; 8]) -> Squares {
    const QUARTERS: [f64; 4] = [0.0, 0.25, 0.5, 0.75];
    std::array::from_fn(|corner| {
        std::array::from_fn(|axis| {
            // Bit 2 of a corner is its x side, bit 1 its y side, bit 0 its z side.
            let far = corner & (4 >> axis) != 0;
            QUARTERS.map(|offset| {
                let side = if far { offset - 1.0 } else { offset };
                let value = side + fiddles[corner][axis];
                value * value
            })
        })
    })
}

/// The corner nearest to a block given by its coordinates in the section: the first minimum in
/// the order x, y, z. The squares are added x, y, z as the 26.4 resolver does; the on-demand zoom
/// adds them z, y, x, which can decide an exact tie the other way.
fn nearest(squares: &Squares, block: [usize; 3]) -> usize {
    let [x, y, z] = block.map(|at| (at + 2) & 3);
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for (corner, [along_x, along_y, along_z]) in squares.iter().enumerate() {
        let distance = along_x[x] + along_y[y] + along_z[z];
        if best_distance > distance {
            best = corner;
            best_distance = distance;
        }
    }
    best
}
