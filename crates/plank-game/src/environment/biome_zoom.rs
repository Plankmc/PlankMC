//! Biome lookup (M9b design D7): the biome of a block, and the noise biome of a quart cell.
//!
//! 26.3 stores the noise biomes (one per 4×4×4 cell) and reads a block's biome by vanilla's
//! fuzzy zoom (`BiomeManager.getBiome`) with the hashed seed
//! ([`crate::world::Environment::biome_zoom_seed`], [`hashed_seed`]). 26.4 stores one biome
//! per block, so [`biome_in`] reads the block itself (height clamped into the world); the
//! zoom only answers for noise containers, which 26.4 has while a chunk is being generated.
//!
//! The zoom picks, for a block, one of the eight quart cells around the block shifted by −2:
//! the cell whose corner, jittered by up to ±0.45 of a cell from a linear congruential hash of
//! the seed and the cell, is nearest (squared distance, the first minimum in the order
//! x-major, then y, then z). Pinned bit for bit by the climate probe (D36).

use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, ContainerKind};
use sha2::{Digest, Sha256};

use crate::world::BlockWorld;

/// `LinearCongruentialGenerator`'s multiplier.
const LCG_MULTIPLIER: i64 = 6_364_136_223_846_793_005;
/// `LinearCongruentialGenerator`'s increment.
const LCG_INCREMENT: i64 = 1_442_695_040_888_963_407;

/// `BiomeManager.obfuscateSeed`: Guava's `sha256().hashLong(seed).asLong()`, the first eight
/// bytes (little-endian) of SHA-256 over the seed's little-endian bytes. The application sends
/// it in the login packet and copies it into the rules' snapshot.
pub fn hashed_seed(seed: i64) -> i64 {
    let digest = Sha256::digest(seed.to_le_bytes());
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest[..8]);
    i64::from_le_bytes(first)
}

/// The noise biome (`minecraft:worldgen/biome` id) of the quart cell at quart coordinates
/// (`x >> 2`, `y >> 2`, `z >> 2` of a block), clamped to the chunk's sections like vanilla's
/// `getNoiseBiome`; 0 in a chunk that is not loaded.
pub fn noise_biome(world: &dyn BlockWorld, quart_x: i32, quart_y: i32, quart_z: i32) -> u32 {
    noise_biome_in(&|pos| world.chunk_at(pos), quart_x, quart_y, quart_z)
}

/// [`noise_biome`] over any view of the loaded chunks.
///
/// A section on the noise grid (26.3 in both versions, 26.4 while generating) answers the cell
/// itself. A finished 26.4 section has no noise biomes any more: its block biome at the cell's
/// lowest block answers instead (`QuartPos.toBlock`), which is what a 26.4 read of an old
/// noise coordinate means.
pub fn noise_biome_in<'a>(
    chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    quart_x: i32,
    quart_y: i32,
    quart_z: i32,
) -> u32 {
    match chunk_at(ChunkPos::new(quart_x >> 2, quart_z >> 2)) {
        Some(chunk) => noise_biome_of(chunk, quart_x, quart_y, quart_z),
        None => 0,
    }
}

/// [`noise_biome_in`] on an already found chunk.
fn noise_biome_of(chunk: &Chunk, quart_x: i32, quart_y: i32, quart_z: i32) -> u32 {
    let sections = chunk.sections();
    let Some(last) = sections.len().checked_sub(1) else {
        return 0;
    };
    let min_quart = chunk.min_section_y() << 2;
    let quart_y = quart_y.clamp(
        min_quart,
        min_quart + 4 * i32::try_from(last).unwrap_or(0) + 3,
    );
    let offset = usize::try_from(quart_y - min_quart).unwrap_or(0);
    // Each part is masked to 0..=3.
    #[allow(clippy::cast_sign_loss)]
    let (x, z) = ((quart_x & 3) as usize, (quart_z & 3) as usize);
    let section = &sections[(offset >> 2).min(last)];
    if section.has_block_biomes() {
        // The cell's lowest block, as a block of the section.
        let local_y = (offset & 3).saturating_mul(4);
        return section.biome_at(x * 4, local_y, z * 4);
    }
    section
        .biomes()
        .get(ContainerKind::Biomes.index(x, offset & 3, z))
}

/// `LinearCongruentialGenerator.next(rval, c)`.
fn lcg(rval: i64, c: i64) -> i64 {
    rval.wrapping_mul(
        rval.wrapping_mul(LCG_MULTIPLIER)
            .wrapping_add(LCG_INCREMENT),
    )
    .wrapping_add(c)
}

/// `BiomeManager.getFiddle`: −0.45..0.45 from ten bits of the hash.
#[allow(clippy::cast_precision_loss, reason = "0..1024 is exact in a double")]
fn fiddle(rval: i64) -> f64 {
    let uniform = (rval >> 24).rem_euclid(1024) as f64 / 1024.0;
    (uniform - 0.5) * 0.9
}

/// The three fiddles (`getFiddle`) of cell (`x`, `y`, `z`): how far its corner is jittered on
/// each axis, from the cell's linear congruential hash of the seed.
pub fn cell_fiddles(seed: i64, (x, y, z): (i32, i32, i32)) -> [f64; 3] {
    let (x, y, z) = (i64::from(x), i64::from(y), i64::from(z));
    let mut rval = lcg(seed, x);
    rval = lcg(rval, y);
    rval = lcg(rval, z);
    rval = lcg(rval, x);
    rval = lcg(rval, y);
    rval = lcg(rval, z);
    let fiddle_x = fiddle(rval);
    rval = lcg(rval, seed);
    let fiddle_y = fiddle(rval);
    rval = lcg(rval, seed);
    let fiddle_z = fiddle(rval);
    [fiddle_x, fiddle_y, fiddle_z]
}

/// `BiomeManager.getFiddledDistance`: the squared distance to the jittered corner of a cell
/// with fiddles `[fiddle_x, fiddle_y, fiddle_z]` from the block at (`dx`, `dy`, `dz`) relative
/// to that corner.
fn fiddled_distance(
    [fiddle_x, fiddle_y, fiddle_z]: [f64; 3],
    (dx, dy, dz): (f64, f64, f64),
) -> f64 {
    let square = |v: f64| v * v;
    square(dz + fiddle_z) + square(dy + fiddle_y) + square(dx + fiddle_x)
}

/// The block shifted by −2, split into its parent cell and its offset in it (in quarters).
fn parent_and_fract(x: i32, y: i32, z: i32) -> ((i32, i32, i32), (f64, f64, f64)) {
    let (abs_x, abs_y, abs_z) = (x.wrapping_sub(2), y.wrapping_sub(2), z.wrapping_sub(2));
    let fract = |v: i32| f64::from(v & 3) / 4.0;
    (
        (abs_x >> 2, abs_y >> 2, abs_z >> 2),
        (fract(abs_x), fract(abs_y), fract(abs_z)),
    )
}

/// The quart cell `BiomeManager.getBiome(x, y, z)` reads for the hashed seed `seed`.
pub fn zoomed_cell(seed: i64, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
    let (parent, fract) = parent_and_fract(x, y, z);
    let (parent_x, parent_y, parent_z) = parent;
    let lower = row_fiddles(seed, parent_x, parent_y, parent_z);
    let upper = row_fiddles(seed, parent_x, parent_y + 1, parent_z);
    pick_cell_rows(parent, fract, &lower, &upper)
}

/// The four cells of one zoom row: (`x`, `y`, `z`), (`x`, `y`, `z + 1`), (`x + 1`, `y`, `z`),
/// (`x + 1`, `y`, `z + 1`), in that order.
type RowFiddles = [[f64; 3]; 4];

/// The fiddles of the four cells of row (`x`, `y`, `z`), computed together.
fn row_fiddles(seed: i64, x: i32, y: i32, z: i32) -> RowFiddles {
    [
        cell_fiddles(seed, (x, y, z)),
        cell_fiddles(seed, (x, y, z + 1)),
        cell_fiddles(seed, (x + 1, y, z)),
        cell_fiddles(seed, (x + 1, y, z + 1)),
    ]
}

/// The zoom's corner search with the two rows of cells already hashed: of the eight cells
/// around the parent, the first (x-major, then y, then z) whose fiddled distance is the
/// smallest.
fn pick_cell_rows(
    (parent_x, parent_y, parent_z): (i32, i32, i32),
    (fract_x, fract_y, fract_z): (f64, f64, f64),
    lower: &RowFiddles,
    upper: &RowFiddles,
) -> (i32, i32, i32) {
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for corner in 0..8 {
        let (x_even, y_even, z_even) = (corner & 4 == 0, corner & 2 == 0, corner & 1 == 0);
        let offset = (
            if x_even { fract_x } else { fract_x - 1.0 },
            if y_even { fract_y } else { fract_y - 1.0 },
            if z_even { fract_z } else { fract_z - 1.0 },
        );
        let row = if y_even { lower } else { upper };
        let distance =
            fiddled_distance(row[usize::from(!x_even) * 2 + usize::from(!z_even)], offset);
        if best_distance > distance {
            best = corner;
            best_distance = distance;
        }
    }
    (
        if best & 4 == 0 {
            parent_x
        } else {
            parent_x + 1
        },
        if best & 2 == 0 {
            parent_y
        } else {
            parent_y + 1
        },
        if best & 1 == 0 {
            parent_z
        } else {
            parent_z + 1
        },
    )
}

/// The four picks of one parent cell row, one per `fract_y` (0, 1/4, 1/2, 3/4), computed
/// together: the x and z terms of a corner do not depend on `fract_y`, so each is formed once
/// and the four candidates only redo the y term. Gives exactly what [`pick_cell_rows`] gives
/// for each `fract_y`.
fn pick_cell_rows_all(
    (parent_x, parent_y, parent_z): (i32, i32, i32),
    fract_x: f64,
    fract_z: f64,
    lower: &RowFiddles,
    upper: &RowFiddles,
) -> [(i32, i32, i32); 4] {
    // Per corner: the z and x squared terms in the order `fiddled_distance` adds them, and
    // the cell's y fiddle.
    let mut xz = [(0.0f64, 0.0f64); 8];
    let mut fiddle_y = [0.0f64; 8];
    for (corner, (xz, fiddle_y)) in xz.iter_mut().zip(&mut fiddle_y).enumerate() {
        let (x_even, y_even, z_even) = (corner & 4 == 0, corner & 2 == 0, corner & 1 == 0);
        let offset_x = if x_even { fract_x } else { fract_x - 1.0 };
        let offset_z = if z_even { fract_z } else { fract_z - 1.0 };
        let row = if y_even { lower } else { upper };
        let fiddles = row[usize::from(!x_even) * 2 + usize::from(!z_even)];
        *xz = (
            (offset_z + fiddles[2]) * (offset_z + fiddles[2]),
            (offset_x + fiddles[0]) * (offset_x + fiddles[0]),
        );
        *fiddle_y = fiddles[1];
    }
    let mut picks = [(0, 0, 0); 4];
    for (index, pick) in picks.iter_mut().enumerate() {
        let fract_y = f64::from(u32::try_from(index).unwrap_or(0)) / 4.0;
        let mut best = 0;
        let mut best_distance = f64::INFINITY;
        for corner in 0..8 {
            let y_even = corner & 2 == 0;
            let offset_y = if y_even { fract_y } else { fract_y - 1.0 };
            let y = offset_y + fiddle_y[corner];
            let distance = (xz[corner].0 + y * y) + xz[corner].1;
            if best_distance > distance {
                best = corner;
                best_distance = distance;
            }
        }
        *pick = (
            if best & 4 == 0 {
                parent_x
            } else {
                parent_x + 1
            },
            if best & 2 == 0 {
                parent_y
            } else {
                parent_y + 1
            },
            if best & 1 == 0 {
                parent_z
            } else {
                parent_z + 1
            },
        );
    }
    picks
}

/// Row memo shared by the columns of one surface pass: neighbouring columns read the same
/// parent cells, and hashing a row is the expensive part of a zoom, so each row is hashed
/// once per pass instead of once per column.
#[derive(Debug)]
pub struct ZoomCache {
    rows: Vec<ZoomRow>,
    mask: usize,
}

#[derive(Debug, Clone, Copy)]
struct ZoomRow {
    x: i32,
    y: i32,
    z: i32,
    valid: bool,
    fiddles: RowFiddles,
}

impl ZoomCache {
    /// Slots in the direct-mapped table; a pass touches about 25 rows per collumn height,
    /// and collisions only recompute.
    const SLOTS: usize = 1024;

    /// An empty cache.
    pub fn new() -> Self {
        Self {
            rows: vec![
                ZoomRow {
                    x: 0,
                    y: 0,
                    z: 0,
                    valid: false,
                    fiddles: [[0.0; 3]; 4],
                };
                Self::SLOTS
            ],
            mask: Self::SLOTS - 1,
        }
    }

    /// The fiddles of the four cells of row (`x`, `y`, `z`), hashed once.
    fn row(&mut self, seed: i64, x: i32, y: i32, z: i32) -> RowFiddles {
        let slot = self.slot(x, y, z);
        let row = &mut self.rows[slot];
        if !row.valid || row.x != x || row.y != y || row.z != z {
            *row = ZoomRow {
                x,
                y,
                z,
                valid: true,
                fiddles: row_fiddles(seed, x, y, z),
            };
        }
        row.fiddles
    }

    fn slot(&self, x: i32, y: i32, z: i32) -> usize {
        let hash = x.cast_unsigned().wrapping_mul(0x9E37_79B1)
            ^ y.cast_unsigned().wrapping_mul(0x85EB_CA77)
            ^ z.cast_unsigned().wrapping_mul(0xC2B2_AE3D);
        hash as usize & self.mask
    }
}

impl Default for ZoomCache {
    fn default() -> Self {
        Self::new()
    }
}

/// [`zoomed_cell`] for many blocks of one block column: each cell's fiddles are hashed once
/// and reused by every block of the column that reads that cell. Gives exactly the cells
/// [`zoomed_cell`] gives.
#[derive(Debug)]
pub struct ColumnZoom<'a> {
    seed: i64,
    x: i32,
    z: i32,
    /// The cell Y of `lower`/`upper`, the two rows the corner search of the current block
    /// reads (`i32::MIN`: none yet).
    pair_y: i32,
    /// The corner search of `pair_y` for each `fract_y` (0, 1/4, 1/2, 3/4).
    picks: [(i32, i32, i32); 4],
    lower: RowFiddles,
    upper: RowFiddles,
    /// The rows of a cell Y without a shared cache, in the slot `cell_y & 31`, tagged with
    /// that cell Y (`i32::MIN`: empty). Reading a column up or down needs two neighbouring
    /// rows at a time.
    rows: [(i32, RowFiddles); 32],
    cache: Option<&'a mut ZoomCache>,
}

impl<'a> ColumnZoom<'a> {
    /// A zoom for the column at block (`x`, `z`) with the hashed seed `seed`.
    pub fn new(seed: i64, x: i32, z: i32) -> Self {
        Self {
            seed,
            x,
            z,
            pair_y: i32::MIN,
            picks: [(0, 0, 0); 4],
            lower: [[0.0; 3]; 4],
            upper: [[0.0; 3]; 4],
            rows: [(i32::MIN, [[0.0; 3]; 4]); 32],
            cache: None,
        }
    }

    /// A zoom for the column at block (`x`, `z`) that hashes rows through `cache`, shared
    /// with the other columns of the pass.
    pub fn with_cache(seed: i64, x: i32, z: i32, cache: &'a mut ZoomCache) -> Self {
        Self {
            cache: Some(cache),
            ..Self::new(seed, x, z)
        }
    }

    /// The quart cell the block at `y` of the column reads ([`zoomed_cell`]).
    pub fn cell(&mut self, y: i32) -> (i32, i32, i32) {
        let (parent, fract) = parent_and_fract(self.x, y, self.z);
        let (parent_x, parent_y, parent_z) = parent;
        if parent_y != self.pair_y {
            // The pass walks down: the next row pair shares one row with the previous pair.
            if parent_y == self.pair_y.wrapping_sub(1) {
                self.upper = self.lower;
            } else {
                self.upper = self.row(parent_x, parent_y + 1, parent_z);
            }
            self.lower = self.row(parent_x, parent_y, parent_z);
            self.pair_y = parent_y;
            // The four y values of a parent cell use fract_y 0, 1/4, 1/2 and 3/4: one pick
            // each, computed together so the x and z terms are shared.
            self.picks = pick_cell_rows_all(parent, fract.0, fract.2, &self.lower, &self.upper);
        }
        #[allow(clippy::cast_sign_loss, reason = "the index is the low two bits")]
        let index = ((y - 2) & 3) as usize;
        self.picks[index]
    }

    /// The four cells of row (`parent_x`, `cell_y`, `parent_z`), from the shared cache or
    /// this column's rows.
    fn row(&mut self, parent_x: i32, cell_y: i32, parent_z: i32) -> RowFiddles {
        if let Some(cache) = self.cache.as_deref_mut() {
            return cache.row(self.seed, parent_x, cell_y, parent_z);
        }
        #[allow(clippy::cast_sign_loss)]
        let slot = &mut self.rows[(cell_y & 31) as usize];
        if slot.0 != cell_y {
            *slot = (cell_y, row_fiddles(self.seed, parent_x, cell_y, parent_z));
        }
        slot.1
    }
}

/// The biome at a block position (`Level.getBiome(pos)`): the block itself in a 26.4 world,
/// the noise biome of the cell the zoom picks with the level's hashed seed in 26.3.
pub fn biome_at(world: &dyn BlockWorld, pos: BlockPos) -> u32 {
    let seed = world.context_ref().environment.biome_zoom_seed;
    biome_in(&|chunk| world.chunk_at(chunk), seed, pos)
}

/// [`biome_at`] over any view of the loaded chunks, for the hashed seed `seed`. Callers that
/// need `Level.isLoaded` first ask for the chunk of `pos` themselves.
///
/// This is the one biome read of the game logic, and it follows the chunk's biome container:
/// a finished 26.4 section holds one biome per block, so the block's own entry is the answer
/// (`ChunkAccess.getBiome`, with the height clamped into the world); a noise container (26.3)
/// is read through the fuzzy zoom at the height itself (`BiomeManager.getBiome`). Without a
/// chunk there is nothing to read: 0, as before (vanilla falls back to the biome source).
pub fn biome_in<'a>(
    chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    seed: i64,
    pos: BlockPos,
) -> u32 {
    // 26.4 reads the block of its OWN chunk first: the zoom's chunk can be the neighbour, and
    // a neighbour still holding noise biomes must not answer for a finished chunk. 26.3 goes
    // straight to the zoom, one chunk lookup as before.
    if plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
        && let Some(chunk) = chunk_at(pos.chunk())
        && let Some(biome) = block_biome_of(chunk, pos)
    {
        return biome;
    }
    let (x, y, z) = zoomed_cell(seed, pos.x, pos.y, pos.z);
    noise_biome_in(chunk_at, x, y, z)
}

/// `ChunkAccess.getBiome` of 26.4: the block's own entry, with `y` clamped into the world
/// first; `None` without a chunk or for a chunk whose sections hold noise biomes.
pub fn block_biome_in<'a>(
    chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    pos: BlockPos,
) -> Option<u32> {
    block_biome_of(chunk_at(pos.chunk())?, pos)
}

/// [`block_biome_in`] on an already found chunk.
fn block_biome_of(chunk: &Chunk, pos: BlockPos) -> Option<u32> {
    if chunk.biome_kind() != Some(ContainerKind::BlockBiomes) {
        return None;
    }
    let top = chunk.min_y() + i32::try_from(chunk.height()).unwrap_or(0) - 1;
    let y = pos.y.clamp(chunk.min_y(), top);
    let section = chunk
        .sections()
        .get(usize::try_from((y - chunk.min_y()) >> 4).ok()?)?;
    #[allow(clippy::cast_sign_loss)]
    let (x, z) = ((pos.x & 15) as usize, (pos.z & 15) as usize);
    #[allow(clippy::cast_sign_loss)]
    let local_y = (y & 15) as usize;
    Some(
        section
            .biomes()
            .get(ContainerKind::BlockBiomes.index(x, local_y, z)),
    )
}

/// `Level.isLoaded(pos)` then `Level.getBiome(pos)`, the way `LocationPredicate` and
/// `/execute if biome` read a position: `None` when the chunk is not loaded or the height is
/// outside the build height (`isLoaded` refuses it, in 26.4 too), else the block biome
/// ([`biome_in`]: the block itself in 26.4, the zoomed noise biome in 26.3).
pub fn loaded_biome_in<'a>(
    chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    seed: i64,
    pos: BlockPos,
) -> Option<u32> {
    let chunk = chunk_at(pos.chunk())?;
    let top = chunk.min_y() + 16 * i32::try_from(chunk.sections().len()).ok()?;
    if pos.y < chunk.min_y() || pos.y >= top {
        return None;
    }
    Some(biome_in(chunk_at, seed, pos))
}

/// [`loaded_biome_in`] over a level.
pub fn loaded_biome(world: &dyn BlockWorld, pos: BlockPos) -> Option<u32> {
    let seed = world.context_ref().environment.biome_zoom_seed;
    loaded_biome_in(&|chunk| world.chunk_at(chunk), seed, pos)
}

/// The biome an environment attribute reads at `pos`: 26.4's
/// `EnvironmentAttributeSystem.BiomeLayer` always asks the block; in 26.3 an attribute marked
/// `isFullResolutionBiomes` asks the zoomed biome and every other one the noise cell of the
/// position's quart.
pub fn attribute_biome(world: &dyn BlockWorld, pos: BlockPos, full_resolution: bool) -> u32 {
    if full_resolution || plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4)
    {
        biome_at(world, pos)
    } else {
        noise_biome(world, pos.x >> 2, pos.y >> 2, pos.z >> 2)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::memory::MemoryWorld;

    #[test]
    fn hashed_seed_is_stable() {
        // SHA-256 of eight zero bytes starts with af5570f5a1810b7a.
        assert_eq!(
            hashed_seed(0),
            i64::from_le_bytes([0xaf, 0x55, 0x70, 0xf5, 0xa1, 0x81, 0x0b, 0x7a])
        );
    }

    #[test]
    fn the_column_zoom_reads_the_cells_of_the_block_zoom() {
        for seed in [hashed_seed(1_234_567), hashed_seed(-42), 0] {
            for (x, z) in [(0, 0), (-1, -1), (15, -16), (-1_000_003, 999_999), (7, 300)] {
                let mut column = ColumnZoom::new(seed, x, z);
                // Downwards, like the surface pass, then a few repeated and upward reads.
                for y in (-70..330).rev().chain([5, 5, 64, -64, 319]) {
                    assert_eq!(column.cell(y), zoomed_cell(seed, x, y, z), "{x} {y} {z}");
                }
            }
        }
    }

    #[test]
    fn the_shared_zoom_cache_reads_the_cells_of_the_block_zoom() {
        for seed in [hashed_seed(1_234_567), hashed_seed(-42), 0] {
            let mut cache = ZoomCache::new();
            // Columns of neighbouring parent cells, walking down like the surface pass and
            // then reading a few cells again upwards and at the same Y.
            for x in -40..8 {
                for z in -40..8 {
                    let mut column = ColumnZoom::with_cache(seed, x, z, &mut cache);
                    for y in (-70..330).rev().chain([5, 5, 64, -64, 319]) {
                        assert_eq!(column.cell(y), zoomed_cell(seed, x, y, z), "{x} {y} {z}");
                    }
                }
            }
        }
    }

    #[test]
    fn zoom_stays_within_the_neighbouring_cells() {
        for (x, y, z) in [(0, 64, 0), (-7, -63, 13), (1_000_003, 300, -999_999)] {
            let (cx, cy, cz) = zoomed_cell(hashed_seed(42), x, y, z);
            let parent = ((x - 2) >> 2, (y - 2) >> 2, (z - 2) >> 2);
            assert!((0..=1).contains(&(cx - parent.0)));
            assert!((0..=1).contains(&(cy - parent.1)));
            assert!((0..=1).contains(&(cz - parent.2)));
        }
        // A uniform biome reads the same through the zoom.
        let mut world = MemoryWorld::new();
        world.fill_biome(7);
        world.put(BlockPos::new(8, 64, 8), 0);
        world.context().environment.biome_zoom_seed = hashed_seed(1);
        assert_eq!(biome_at(&world, BlockPos::new(8, 64, 8)), 7);
    }

    #[test]
    #[should_panic(expected = "out of range")]
    #[cfg(debug_assertions)]
    fn a_container_index_out_of_range_is_caught_in_debug() {
        let _ = ContainerKind::Biomes.index(15, 0, 0);
    }

    fn overworld() -> &'static plank_data::dimension::DimensionType {
        plank_data::dimension::dimension_type("minecraft:overworld").unwrap()
    }

    /// A 26.4 chunk whose every section holds `biome(x, y, z)` per block.
    fn block_biome_chunk(biome: impl Fn(usize, usize, usize) -> u32) -> Chunk {
        let mut chunk = Chunk::empty_for(
            plank_data::GameVersion::V26_4,
            ChunkPos::new(0, 0),
            overworld(),
            0,
        );
        for index in 0..chunk.sections().len() {
            let section = chunk.section_mut(index).unwrap();
            for y in 0..16 {
                for z in 0..16 {
                    for x in 0..16 {
                        section.set_biome(x, y, z, biome(x, y, z));
                    }
                }
            }
        }
        chunk
    }

    #[test]
    fn a_26_4_section_reads_the_block_not_the_zoom() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            // Every cell has a base value; one block differs from every base. The zoom can
            // only answer a base value, the block read the different one.
            let base = |x: usize, y: usize, z: usize| {
                u32::try_from(((x >> 2) * 16 + (y >> 2) * 4 + (z >> 2)) % 100).unwrap() + 1
            };
            let special = (8, 8, 8);
            let chunk = block_biome_chunk(|x, y, z| {
                if (x, y, z) == special {
                    1000
                } else {
                    base(x, y, z)
                }
            });
            let chunk_at = |pos: ChunkPos| (pos == ChunkPos::new(0, 0)).then_some(&chunk);
            let seed = hashed_seed(42);
            let pos = BlockPos::new(8, 8, 8);
            assert_eq!(biome_in(&chunk_at, seed, pos), 1000);
            let (x, y, z) = zoomed_cell(seed, pos.x, pos.y, pos.z);
            assert_ne!(noise_biome_in(&chunk_at, x, y, z), 1000);
            // Every other block is its own entry.
            for (x, y, z) in [(0, 0, 0), (15, 15, 15), (8, 70, 8), (1, -63, 14)] {
                #[allow(clippy::cast_sign_loss)]
                let expected = base(
                    usize::try_from(x & 15).unwrap(),
                    usize::try_from(y & 15).unwrap(),
                    usize::try_from(z & 15).unwrap(),
                );
                assert_eq!(biome_in(&chunk_at, seed, BlockPos::new(x, y, z)), expected);
            }
        });
    }

    #[test]
    fn a_noise_read_of_a_26_4_chunk_is_the_cells_lowest_block() {
        // The pattern repeats in every section over its local coordinates.
        let pattern =
            |x: usize, y: usize, z: usize| u32::try_from((x + 16 * y + 256 * z) % 5).unwrap() + 1;
        let chunk = block_biome_chunk(pattern);
        let chunk_at = |pos: ChunkPos| (pos == ChunkPos::new(0, 0)).then_some(&chunk);
        for (qx, qy, qz) in [(0, 0, 0), (1, 2, 3), (3, 7, 3), (2, -5, 1)] {
            let expected = pattern(
                usize::try_from(qx & 3).unwrap() * 4,
                usize::try_from(qy & 3).unwrap() * 4,
                usize::try_from(qz & 3).unwrap() * 4,
            );
            assert_eq!(
                noise_biome_in(&chunk_at, qx, qy, qz),
                expected,
                "{qx} {qy} {qz}"
            );
        }
    }

    #[test]
    fn a_26_4_block_read_clamps_the_height() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let mut chunk = Chunk::empty_for(
                plank_data::GameVersion::V26_4,
                ChunkPos::new(0, 0),
                overworld(),
                0,
            );
            let sections = chunk.sections().len();
            chunk.section_mut(0).unwrap().fill_biome(5);
            chunk.section_mut(sections - 1).unwrap().fill_biome(6);
            let chunk_at = |pos: ChunkPos| (pos == ChunkPos::new(0, 0)).then_some(&chunk);
            let seed = hashed_seed(1);
            assert_eq!(biome_in(&chunk_at, seed, BlockPos::new(0, -1000, 0)), 5);
            assert_eq!(biome_in(&chunk_at, seed, BlockPos::new(0, 1000, 0)), 6);
            // The location predicate keeps refusing heights outside the world in 26.4.
            assert_eq!(
                loaded_biome_in(&chunk_at, seed, BlockPos::new(0, -1000, 0)),
                None
            );
            assert_eq!(
                loaded_biome_in(&chunk_at, seed, BlockPos::new(0, 1000, 0)),
                None
            );
            assert!(loaded_biome_in(&chunk_at, seed, BlockPos::new(0, 64, 0)).is_some());
        });
    }

    /// The finished chunk at (0, 0) is read for every block of its edge, even where the zoom
    /// would pick a cell of the noise chunk at (1, 0).
    #[test]
    fn a_finished_chunk_reads_its_block_beside_a_noise_neighbour() {
        plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
            let plains = u32::try_from(1).unwrap();
            let desert = u32::try_from(2).unwrap();
            let mut finished = Chunk::empty_for(
                plank_data::GameVersion::V26_4,
                ChunkPos::new(0, 0),
                overworld(),
                0,
            );
            for index in 0..finished.sections().len() {
                finished.section_mut(index).unwrap().fill_biome(plains);
            }
            let mut neighbour = Chunk::empty(ChunkPos::new(1, 0), overworld(), desert);
            for index in 0..neighbour.sections().len() {
                neighbour.section_mut(index).unwrap().fill_biome(desert);
            }
            let chunk_at = |pos: ChunkPos| match pos {
                ChunkPos { x: 0, z: 0 } => Some(&finished),
                ChunkPos { x: 1, z: 0 } => Some(&neighbour),
                _ => None,
            };
            let seed = hashed_seed(1234);
            let mut zoomed_into_neighbour = 0;
            for z in 0..16 {
                for y in (-64..320).step_by(3) {
                    let pos = BlockPos::new(15, y, z);
                    let (x, _, _) = zoomed_cell(seed, pos.x, pos.y, pos.z);
                    if x >> 2 == 1 {
                        zoomed_into_neighbour += 1;
                    }
                    assert_eq!(biome_in(&chunk_at, seed, pos), plains, "{pos:?}");
                }
            }
            assert!(
                zoomed_into_neighbour > 0,
                "the zoom never picked the neighbour, the test would prove nothing"
            );
            // The noise cell of the neighbour is what the old order answered.
            assert_eq!(noise_biome_in(&chunk_at, 5, 20, 1), desert);
        });
    }

    /// Measurement only: the cost of the one biome read, 26.3 path.
    #[test]
    #[ignore = "measurement: run with --ignored --nocapture"]
    #[allow(clippy::print_stdout)]
    fn measure_26_3_biome_reads() {
        use std::hint::black_box;
        use std::time::Instant;
        let mut world = MemoryWorld::new();
        world.fill_biome(3);
        world.context().environment.biome_zoom_seed = hashed_seed(7);
        let start = Instant::now();
        let mut sum = 0u32;
        for i in 0..200_000 {
            let x = (i % 200) - 100;
            let z = ((i / 200) % 200) - 100;
            let y = (i % 384) - 64;
            sum ^= biome_at(&world, BlockPos::new(x, y, z));
        }
        black_box(sum);
        println!("26.3 biome_at: {:?} for 200000 reads", start.elapsed());
    }

    #[test]
    fn a_26_3_section_still_reads_the_zoomed_cell() {
        let mut world = MemoryWorld::new();
        world.fill_biome(3);
        world.put(BlockPos::new(4, 64, 8), 0);
        world.context().environment.biome_zoom_seed = hashed_seed(7);
        let seed = hashed_seed(7);
        let chunk_at = |pos: ChunkPos| world.chunk(pos);
        for (x, y, z) in [(0, 0, 0), (15, 70, -1), (-33, -60, 200)] {
            let pos = BlockPos::new(x, y, z);
            let (cx, cy, cz) = zoomed_cell(seed, x, y, z);
            assert_eq!(
                biome_in(&chunk_at, seed, pos),
                noise_biome_in(&chunk_at, cx, cy, cz)
            );
        }
    }
}
