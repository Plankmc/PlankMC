//! Biome lookup (M9b design D7): the noise biome of a quart cell (the section's biome
//! container) and the block biome by vanilla's fuzzy zoom (`BiomeManager.getBiome`) with the
//! hashed seed ([`crate::world::Environment::biome_zoom_seed`], [`hashed_seed`]).
//!
//! The zoom picks, for a block, one of the eight quart cells around the block shifted by −2:
//! the cell whose corner, jittered by up to ±0.45 of a cell from a linear congruential hash of
//! the seed and the cell, is nearest (squared distance, the first minimum in the order
//! x-major, then y, then z). Pinned bit for bit by the climate probe (D36).

use plank_types::{BlockPos, ChunkPos};
use plank_world::ContainerKind;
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
    let Some(chunk) = world.chunk_at(ChunkPos::new(quart_x >> 2, quart_z >> 2)) else {
        return 0;
    };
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
    sections[(offset >> 2).min(last)]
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
fn cell_fiddles(seed: i64, (x, y, z): (i32, i32, i32)) -> [f64; 3] {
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

/// The zoom's corner search: of the eight cells around the parent, the first (x-major, then
/// y, then z) whose fiddled distance (`fiddles` gives each cell's) is the smallest.
fn pick_cell(
    (parent_x, parent_y, parent_z): (i32, i32, i32),
    (fract_x, fract_y, fract_z): (f64, f64, f64),
    mut fiddles: impl FnMut((i32, i32, i32)) -> [f64; 3],
) -> (i32, i32, i32) {
    let mut best = 0;
    let mut best_distance = f64::INFINITY;
    for corner in 0..8 {
        let (x_even, y_even, z_even) = (corner & 4 == 0, corner & 2 == 0, corner & 1 == 0);
        let cell = (
            if x_even { parent_x } else { parent_x + 1 },
            if y_even { parent_y } else { parent_y + 1 },
            if z_even { parent_z } else { parent_z + 1 },
        );
        let offset = (
            if x_even { fract_x } else { fract_x - 1.0 },
            if y_even { fract_y } else { fract_y - 1.0 },
            if z_even { fract_z } else { fract_z - 1.0 },
        );
        let distance = fiddled_distance(fiddles(cell), offset);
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

/// The quart cell `BiomeManager.getBiome(x, y, z)` reads for the hashed seed `seed`.
pub fn zoomed_cell(seed: i64, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
    let (parent, fract) = parent_and_fract(x, y, z);
    pick_cell(parent, fract, |cell| cell_fiddles(seed, cell))
}

/// One cached cell-Y row of a [`ColumnZoom`]: for the four cells (x then z, parent or
/// parent + 1) the parts of the fiddled distance that do not depend on the block Y.
#[derive(Debug, Clone, Copy)]
struct ZoomRow {
    /// The cell Y this row holds (`i32::MIN`: empty).
    cell_y: i32,
    /// `square(dx + fiddle_x)`, the last term of the fiddled distance.
    x2: [f64; 4],
    /// `square(dz + fiddle_z)`, the first term of the fiddled distance.
    z2: [f64; 4],
    /// `fiddle_y`, the middle term's input.
    fiddle_y: [f64; 4],
}

impl ZoomRow {
    const EMPTY: Self = Self {
        cell_y: i32::MIN,
        x2: [0.0; 4],
        z2: [0.0; 4],
        fiddle_y: [0.0; 4],
    };
}

/// [`zoomed_cell`] for many blocks of one block column: each cell's fiddles are hashed once
/// and reused by every block of the column that reads that cell. Gives exactly the cells
/// [`zoomed_cell`] gives.
#[derive(Debug)]
pub struct ColumnZoom {
    seed: i64,
    x: i32,
    z: i32,
    /// The offset of the block inside its parent cell on X and Z, fixed for the column.
    fract_x: f64,
    fract_z: f64,
    /// The rows of the four cells of a cell Y, in the slot `cell_y & 31`, tagged with that
    /// cell Y. Reading a column up or down needs two neighbouring rows at a time.
    rows: [ZoomRow; 32],
}

impl ColumnZoom {
    /// A zoom for the column at block (`x`, `z`) with the hashed seed `seed`.
    pub fn new(seed: i64, x: i32, z: i32) -> Self {
        Self {
            seed,
            x,
            z,
            fract_x: column_fract(x),
            fract_z: column_fract(z),
            rows: [ZoomRow::EMPTY; 32],
        }
    }

    /// The row of cell Y `cell_y`, hashed and cached if it is not already there.
    fn row(&mut self, cell_y: i32) -> ZoomRow {
        // The slot is the low five bits of the cell Y.
        #[allow(clippy::cast_sign_loss)]
        let slot = &mut self.rows[(cell_y & 31) as usize];
        if slot.cell_y != cell_y {
            let parent_x = self.x.wrapping_sub(2) >> 2;
            let parent_z = self.z.wrapping_sub(2) >> 2;
            slot.cell_y = cell_y;
            for (index, (x, z)) in [(0, 0), (0, 1), (1, 0), (1, 1)].into_iter().enumerate() {
                let [fiddle_x, fiddle_y, fiddle_z] =
                    cell_fiddles(self.seed, (parent_x + x, cell_y, parent_z + z));
                // The same expressions, in the same order, as `fiddled_distance`:
                // square(dz + fiddle_z) + square(dy + fiddle_y) + square(dx + fiddle_x).
                let dx = if x == 0 {
                    self.fract_x
                } else {
                    self.fract_x - 1.0
                };
                let dz = if z == 0 {
                    self.fract_z
                } else {
                    self.fract_z - 1.0
                };
                slot.x2[index] = (dx + fiddle_x) * (dx + fiddle_x);
                slot.z2[index] = (dz + fiddle_z) * (dz + fiddle_z);
                slot.fiddle_y[index] = fiddle_y;
            }
        }
        *slot
    }

    /// The quart cell the block at `y` of the column reads ([`zoomed_cell`]).
    pub fn cell(&mut self, y: i32) -> (i32, i32, i32) {
        let parent_y = y.wrapping_sub(2) >> 2;
        let fract_y = column_fract(y);
        let low = self.row(parent_y);
        let high = self.row(parent_y + 1);
        let mut best = 0;
        let mut best_distance = f64::INFINITY;
        for corner in 0..8 {
            let (x_even, y_even, z_even) = (corner & 4 == 0, corner & 2 == 0, corner & 1 == 0);
            let row = if y_even { low } else { high };
            let index = usize::from(!x_even) * 2 + usize::from(!z_even);
            let dy = if y_even { fract_y } else { fract_y - 1.0 };
            let y2 = (dy + row.fiddle_y[index]) * (dy + row.fiddle_y[index]);
            let distance = row.z2[index] + y2 + row.x2[index];
            if best_distance > distance {
                best = corner;
                best_distance = distance;
            }
        }
        let parent_x = self.x.wrapping_sub(2) >> 2;
        let parent_z = self.z.wrapping_sub(2) >> 2;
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
}

/// `fract` of [`parent_and_fract`] for one fixed axis.
fn column_fract(value: i32) -> f64 {
    f64::from(value.wrapping_sub(2) & 3) / 4.0
}

/// `BiomeManager.getBiome(pos)`: the biome at a block position, the noise biome of the cell
/// the zoom picks with the level's hashed seed.
pub fn biome_at(world: &dyn BlockWorld, pos: BlockPos) -> u32 {
    let seed = world.context_ref().environment.biome_zoom_seed;
    let (x, y, z) = zoomed_cell(seed, pos.x, pos.y, pos.z);
    noise_biome(world, x, y, z)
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
}
