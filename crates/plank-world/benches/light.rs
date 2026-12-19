//! Light engine benchmarks (M8, LT §6.7; rows in `docs/benchmarks.md`).
//!
//! ```sh
//! cargo bench -p plank-world --bench light
//! ```
//!
//! A `harness = false` binary (criterion is not available offline): every case runs a few
//! warm-up iterations, then N timed ones, and prints the median and the 90th percentile. Only
//! the light work is timed (the gather, engine call and scatter a light pass does), never the
//! block edits or the world set-up.
//!
//! Worlds are built here with `plank-world` alone: classic flat chunks, and synthetic terrain
//! standing in for noise terrain (the noise fixtures are compressed region records this crate
//! cannot decode without new dependencies): rolling hills from value noise (y 50 to 90),
//! stone, dirt and grass, water up to y 62, 3D caves below the surface with lava pockets at
//! their bottom, and oak trees with leaves.
//!
//! Cases (LT §6.7):
//!
//! * `light_chunk/{flat,terrain}`: one chunk lit from scratch with its 8 neighbours lit;
//! * `square_33/{flat,terrain}`: a 33 × 33 square lit in load order (rings from the centre);
//! * `torch/{place,remove}`, `glowstone_cave/remove`, `roof_16/{place,remove}`: incremental
//!   updates on terrain, one light pass each;
//! * `fill_air_64`: a 64 × 64 × 8 fill of air over terrain (sky increase over 4096 columns),
//!   one light pass over the 16 chunks;
//! * `memory/{flat,terrain}`: light data per chunk after the 33 × 33 square (materialised
//!   2048-byte arrays against uniform layers).

#![allow(
    clippy::print_stdout,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::unwrap_used,
    clippy::expect_used,
    missing_docs
)]

use std::collections::HashMap;
use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use plank_data::blocks;
use plank_data::dimension::{DimensionType, dimension_type};
use plank_types::{BlockPos, ChunkPos};
use plank_world::light::{
    AreaChunk, LightArea, LightChunks, LightEngine, PendingLight, VanillaLightTable,
};
use plank_world::{ChunkLight, LightNibble, Section};

// ---------------------------------------------------------------------------------------------
// Timing
// ---------------------------------------------------------------------------------------------

/// Runs `warmup` untimed and `iters` timed iterations of `f` (which returns the time of its
/// timed part), prints `name`, the median, the 90th percentile and `extra`, and returns the
/// median.
fn bench(
    name: &str,
    warmup: usize,
    iters: usize,
    extra: &str,
    mut f: impl FnMut() -> Duration,
) -> Duration {
    for _ in 0..warmup {
        black_box(f());
    }
    let mut times: Vec<Duration> = (0..iters).map(|_| f()).collect();
    times.sort();
    let median = times[times.len() / 2];
    let p90 = times[((times.len() * 9).div_ceil(10))
        .saturating_sub(1)
        .min(times.len() - 1)];
    println!(
        "{name:<24} median {:>10}  p90 {:>10}  n {iters:<3} {extra}",
        show(median),
        show(p90)
    );
    median
}

fn show(duration: Duration) -> String {
    let micros = duration.as_secs_f64() * 1e6;
    if micros >= 10_000.0 {
        format!("{:.1} ms", micros / 1000.0)
    } else {
        format!("{micros:.1} µs")
    }
}

// ---------------------------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------------------------

fn state(name: &str, properties: &[(&str, &str)]) -> u16 {
    let block = blocks::block(name).unwrap_or_else(|| panic!("no block {name}"));
    block
        .state_with(properties)
        .unwrap_or_else(|| panic!("no state {name}{properties:?}"))
}

struct Ids {
    bedrock: u16,
    stone: u16,
    dirt: u16,
    grass: u16,
    water: u16,
    lava: u16,
    log: u16,
    leaves: u16,
    glowstone: u16,
    torch: u16,
}

fn ids() -> Ids {
    Ids {
        bedrock: state("minecraft:bedrock", &[]),
        stone: state("minecraft:stone", &[]),
        dirt: state("minecraft:dirt", &[]),
        grass: state("minecraft:grass_block", &[("snowy", "false")]),
        water: state("minecraft:water", &[("level", "0")]),
        lava: state("minecraft:lava", &[("level", "0")]),
        log: state("minecraft:oak_log", &[("axis", "y")]),
        leaves: state(
            "minecraft:oak_leaves",
            &[
                ("distance", "1"),
                ("persistent", "false"),
                ("waterlogged", "false"),
            ],
        ),
        glowstone: state("minecraft:glowstone", &[]),
        torch: state("minecraft:torch", &[]),
    }
}

// ---------------------------------------------------------------------------------------------
// Worlds
// ---------------------------------------------------------------------------------------------

fn overworld() -> &'static DimensionType {
    dimension_type("minecraft:overworld").unwrap()
}

/// Deterministic hash of integer coordinates to `0.0..1.0`.
fn hash(x: i32, y: i32, z: i32, seed: u32) -> f64 {
    let mut h = (x as u32).wrapping_mul(0x9E37_79B1)
        ^ (y as u32).wrapping_mul(0x85EB_CA77)
        ^ (z as u32).wrapping_mul(0xC2B2_AE3D)
        ^ seed.wrapping_mul(0x27D4_EB2F);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    f64::from(h) / f64::from(u32::MAX)
}

/// Bilinear value noise on a grid of `cell` blocks.
fn noise2(x: i32, z: i32, cell: i32, seed: u32) -> f64 {
    let (gx, gz) = (x.div_euclid(cell), z.div_euclid(cell));
    let (fx, fz) = (
        f64::from(x.rem_euclid(cell)) / f64::from(cell),
        f64::from(z.rem_euclid(cell)) / f64::from(cell),
    );
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let top = lerp(hash(gx, 0, gz, seed), hash(gx + 1, 0, gz, seed), fx);
    let bottom = lerp(hash(gx, 0, gz + 1, seed), hash(gx + 1, 0, gz + 1, seed), fx);
    lerp(top, bottom, fz)
}

/// Surface height of the synthetic terrain.
fn height(x: i32, z: i32) -> i32 {
    let value = 0.7 * noise2(x, z, 32, 1) + 0.3 * noise2(x, z, 8, 2);
    50 + (value * 40.0) as i32
}

/// Whether a synthetic cave carves `(x, y, z)`.
fn cave(x: i32, y: i32, z: i32) -> bool {
    let cell = |v: i32| v.div_euclid(6);
    hash(cell(x), cell(y), cell(z), 3) < 0.18 && hash(x, y, z, 4) < 0.85
}

/// The block of the synthetic terrain at `(x, y, z)` below `surface` (trees excluded).
fn terrain_block(ids: &Ids, x: i32, y: i32, z: i32, surface: i32) -> u16 {
    if y == -64 {
        return ids.bedrock;
    }
    if y > surface {
        return if y <= 62 { ids.water } else { 0 };
    }
    if y < surface - 4 && y > -60 && cave(x, y, z) {
        return if y < -40 && !cave(x, y - 1, z) && hash(x, y, z, 5) < 0.3 {
            ids.lava
        } else {
            0
        };
    }
    if y == surface {
        if surface < 62 { ids.dirt } else { ids.grass }
    } else if y > surface - 4 {
        ids.dirt
    } else {
        ids.stone
    }
}

/// One chunk of the world: sections and light.
#[derive(Clone)]
struct Slot {
    chunk: Option<AreaChunk>,
    lit: bool,
}

/// Chunk storage the engine borrows from, like the chunk manager.
#[derive(Clone)]
struct World {
    dim: &'static DimensionType,
    chunks: HashMap<ChunkPos, Slot>,
    /// The chunk being lit (offered although it is not lit).
    forced: Option<ChunkPos>,
}

impl LightChunks for World {
    fn take_chunk(&mut self, pos: ChunkPos) -> Option<AreaChunk> {
        let forced = self.forced == Some(pos);
        let slot = self.chunks.get_mut(&pos)?;
        if !slot.lit && !forced {
            return None;
        }
        slot.chunk.take()
    }

    fn put_chunk(&mut self, pos: ChunkPos, chunk: AreaChunk) {
        if let Some(slot) = self.chunks.get_mut(&pos) {
            slot.chunk = Some(chunk);
        }
    }
}

impl World {
    /// Unlit chunks of `radius` around (0, 0), each built by `section`.
    fn new(radius: i32, build: &dyn Fn(ChunkPos, usize) -> Section) -> Self {
        let dim = overworld();
        let count = dim.section_count();
        let mut chunks = HashMap::new();
        for z in -radius..=radius {
            for x in -radius..=radius {
                let pos = ChunkPos::new(x, z);
                let sections = (0..count).map(|i| Arc::new(build(pos, i))).collect();
                chunks.insert(
                    pos,
                    Slot {
                        chunk: Some(AreaChunk::new(sections, ChunkLight::null(count + 2))),
                        lit: false,
                    },
                );
            }
        }
        Self {
            dim,
            chunks,
            forced: None,
        }
    }

    fn flat(radius: i32) -> Self {
        let ids = ids();
        Self::new(radius, &|_, index| {
            let mut section = Section::filled(0, 0);
            if index == 0 {
                for x in 0..16 {
                    for z in 0..16 {
                        section.set_block(x, 0, z, ids.bedrock);
                        section.set_block(x, 1, z, ids.dirt);
                        section.set_block(x, 2, z, ids.dirt);
                        section.set_block(x, 3, z, ids.grass);
                    }
                }
            }
            section
        })
    }

    fn terrain(radius: i32) -> Self {
        let ids = ids();
        let mut world = Self::new(radius, &|pos, index| {
            let mut section = Section::filled(0, 0);
            let base_y = -64 + 16 * index as i32;
            if base_y > 90 {
                return section;
            }
            for z in 0..16 {
                for x in 0..16 {
                    let (wx, wz) = (pos.x * 16 + x as i32, pos.z * 16 + z as i32);
                    let surface = height(wx, wz);
                    for y in 0..16 {
                        let block = terrain_block(&ids, wx, base_y + y as i32, wz, surface);
                        if block != 0 {
                            section.set_block(x, y, z, block);
                        }
                    }
                }
            }
            section
        });
        // Trees: one candidate per 8×8 cell, on grass, kept away from chunk edges.
        let span = (radius + 1) * 16;
        for cx in (-span..span).step_by(8) {
            for cz in (-span..span).step_by(8) {
                let (x, z) = (cx + 2 + (hash(cx, 0, cz, 6) * 4.0) as i32, cz + 2);
                let ground = height(x, z);
                if ground < 63 || hash(cx, 1, cz, 7) > 0.5 {
                    continue;
                }
                for dy in 1..=5 {
                    world.set(x, ground + dy, z, ids.log);
                }
                for dy in 3..=6 {
                    let r = if dy >= 5 { 1 } else { 2 };
                    for dx in -r..=r {
                        for dz in -r..=r {
                            if (dx, dz) != (0, 0) || dy == 6 {
                                world.set(x + dx, ground + dy, z + dz, ids.leaves);
                            }
                        }
                    }
                }
            }
        }
        world
    }

    fn section_index(&self, y: i32) -> Option<usize> {
        let index = y - self.dim.min_y;
        (0..self.dim.height)
            .contains(&index)
            .then_some((index / 16) as usize)
    }

    /// Sets a block (no light work). Returns whether it changed and, when the section's
    /// emptiness flipped, the new emptiness.
    fn set(&mut self, x: i32, y: i32, z: i32, block: u16) -> (bool, Option<bool>) {
        let Some(index) = self.section_index(y) else {
            return (false, None);
        };
        let Some(chunk) = self
            .chunks
            .get_mut(&ChunkPos::new(x >> 4, z >> 4))
            .and_then(|slot| slot.chunk.as_mut())
        else {
            return (false, None);
        };
        let section = Arc::make_mut(&mut chunk.sections[index]);
        let (lx, ly, lz) = ((x & 15) as usize, (y & 15) as usize, (z & 15) as usize);
        if section.block(lx, ly, lz) == block {
            return (false, None);
        }
        let before = section.is_empty();
        section.set_block(lx, ly, lz, block);
        let after = section.is_empty();
        (true, (before != after).then_some(after))
    }

    /// Lights one chunk from scratch with the chunks lit so far (the lighting step).
    fn light(&mut self, engine: &mut LightEngine, pos: ChunkPos) {
        self.forced = Some(pos);
        let mut area = LightArea::gather(self, pos, self.dim);
        self.forced = None;
        engine.light_chunk(&mut area, &VanillaLightTable);
        area.scatter(self);
        if let Some(slot) = self.chunks.get_mut(&pos) {
            slot.lit = true;
        }
    }

    /// Positions in rings around (0, 0), like a player's load order.
    fn ring_order(&self) -> Vec<ChunkPos> {
        let mut order: Vec<ChunkPos> = self.chunks.keys().copied().collect();
        order.sort_by_key(|p| (p.x.abs().max(p.z.abs()), p.z, p.x));
        order
    }

    fn light_all(&mut self, engine: &mut LightEngine) {
        for pos in self.ring_order() {
            self.light(engine, pos);
        }
    }

    /// Sets blocks, then runs one light pass like the game's (changed positions in Paper's
    /// order, section emptiness flips, chunk by chunk in order of first change). Returns
    /// the time of the light pass.
    fn edit(&mut self, engine: &mut LightEngine, edits: &[(i32, i32, i32, u16)]) -> Duration {
        let count = self.dim.section_count();
        let mut order: Vec<ChunkPos> = Vec::new();
        let mut work: HashMap<ChunkPos, PendingLight> = HashMap::new();
        for &(x, y, z, block) in edits {
            let (changed, flip) = self.set(x, y, z, block);
            if !changed {
                continue;
            }
            let pos = ChunkPos::new(x >> 4, z >> 4);
            let pending = work.entry(pos).or_insert_with(|| {
                order.push(pos);
                PendingLight::new()
            });
            pending.block_changed(BlockPos::new(x, y, z));
            if let Some(empty) = flip {
                let section = self.section_index(y).unwrap();
                pending.section_changed(section, count, empty);
            }
        }
        let started = Instant::now();
        for pos in order {
            let mut pending = work.remove(&pos).unwrap();
            let positions = pending.positions();
            let mut area = LightArea::gather(self, pos, self.dim);
            engine.blocks_changed_in_chunk(
                &mut area,
                &VanillaLightTable,
                &positions,
                pending.sections_mut(),
            );
            area.scatter(self);
        }
        started.elapsed()
    }

    /// Light data per chunk: (materialised arrays, bytes including the nibble enums).
    fn light_memory(&self) -> (f64, f64) {
        let mut arrays = 0usize;
        let mut bytes = 0usize;
        for slot in self.chunks.values() {
            let light = &slot.chunk.as_ref().unwrap().light;
            for nibble in light.sky().iter().chain(light.block()) {
                bytes += std::mem::size_of::<LightNibble>();
                if let Some(layer) = nibble.layer()
                    && layer.uniform().is_none()
                {
                    arrays += 1;
                    bytes += plank_world::LAYER_BYTES;
                }
            }
        }
        let n = self.chunks.len() as f64;
        (arrays as f64 / n, bytes as f64 / n)
    }
}

// ---------------------------------------------------------------------------------------------
// Cases
// ---------------------------------------------------------------------------------------------

/// One chunk lit from scratch with its whole neighbourhood lit.
fn light_chunk(name: &str, world: &World) {
    let mut lit = world.clone();
    let mut engine = LightEngine::new();
    lit.light_all(&mut engine);
    let centre = ChunkPos::new(0, 0);
    let count = lit.dim.section_count();
    let _ = bench(name, 20, 200, "", || {
        let slot = lit.chunks.get_mut(&centre).unwrap();
        slot.lit = false;
        slot.chunk.as_mut().unwrap().light = ChunkLight::null(count + 2);
        let started = Instant::now();
        lit.light(&mut engine, centre);
        started.elapsed()
    });
}

/// A 33 × 33 square lit in load order; returns the lit world.
fn square(name: &str, world: &World) -> World {
    let mut engine = LightEngine::new();
    let mut last = None;
    let chunks = world.chunks.len();
    let median = bench(name, 1, 7, &format!("({chunks} chunks)"), || {
        let mut fresh = world.clone();
        let started = Instant::now();
        fresh.light_all(&mut engine);
        let elapsed = started.elapsed();
        last = Some(fresh);
        elapsed
    });
    let per_chunk = median / u32::try_from(chunks).unwrap();
    println!(
        "{:<24} {} per chunk (median)",
        format!("{name}/chunk"),
        show(per_chunk)
    );
    last.unwrap()
}

/// A column of the terrain whose surface is dry land, near the middle of chunk (0, 0).
fn dry_column() -> (i32, i32) {
    (0..16)
        .flat_map(|x| (0..16).map(move |z| (x, z)))
        .find(|&(x, z)| height(x, z) >= 63)
        .unwrap_or((8, 8))
}

/// An air cell of a cave below y 0 in chunk (0, 0) with solid ground below it.
fn cave_cell(world: &World) -> (i32, i32, i32) {
    for y in -58..0 {
        for z in 2..14 {
            for x in 2..14 {
                if world.block(x, y, z) == 0 && world.block(x, y - 1, z) != 0 {
                    return (x, y, z);
                }
            }
        }
    }
    (8, -30, 8)
}

fn incremental(terrain: &World) {
    let ids = ids();
    let mut world = terrain.clone();
    let mut engine = LightEngine::new();
    world.light_all(&mut engine);

    let (x, z) = dry_column();
    let y = height(x, z) + 1;
    let _ = bench("torch/place", 20, 200, "", || {
        let timed = world.edit(&mut engine, &[(x, y, z, ids.torch)]);
        world.edit(&mut engine, &[(x, y, z, 0)]);
        timed
    });
    let _ = bench("torch/remove", 20, 200, "", || {
        world.edit(&mut engine, &[(x, y, z, ids.torch)]);
        world.edit(&mut engine, &[(x, y, z, 0)])
    });

    let (cx, cy, cz) = cave_cell(&world);
    let _ = bench("glowstone_cave/remove", 20, 200, "", || {
        world.edit(&mut engine, &[(cx, cy, cz, ids.glowstone)]);
        world.edit(&mut engine, &[(cx, cy, cz, 0)])
    });

    let roof_y = (0..16)
        .flat_map(|x| (0..16).map(move |z| height(x, z)))
        .max()
        .unwrap_or(90)
        + 6;
    let roof: Vec<(i32, i32, i32)> = (0..16)
        .flat_map(|x| (0..16).map(move |z| (x, roof_y, z)))
        .collect();
    let with = |block: u16| -> Vec<(i32, i32, i32, u16)> {
        roof.iter().map(|&(x, y, z)| (x, y, z, block)).collect()
    };
    let _ = bench("roof_16/place", 5, 50, "(256 blocks)", || {
        let timed = world.edit(&mut engine, &with(ids.stone));
        world.edit(&mut engine, &with(0));
        timed
    });
    let _ = bench("roof_16/remove", 5, 50, "(256 blocks)", || {
        world.edit(&mut engine, &with(ids.stone));
        world.edit(&mut engine, &with(0))
    });
}

/// A 64 × 64 fill of air over the top 8 blocks of the terrain (4 × 4 chunks), restored
/// (untimed) after each iteration.
fn fill_air(terrain: &World) {
    let mut world = terrain.clone();
    let mut engine = LightEngine::new();
    world.light_all(&mut engine);
    let mut carve = Vec::new();
    let mut restore = Vec::new();
    for x in -32..32 {
        for z in -32..32 {
            let top = height(x, z);
            for y in top - 7..=top {
                carve.push((x, y, z, 0));
                restore.push((x, y, z, world.block(x, y, z)));
            }
        }
    }
    let _ = bench(
        "fill_air_64",
        1,
        9,
        &format!("({} blocks, 16 chunks)", carve.len()),
        || {
            let timed = world.edit(&mut engine, &carve);
            world.edit(&mut engine, &restore);
            timed
        },
    );
}

impl World {
    fn block(&self, x: i32, y: i32, z: i32) -> u16 {
        let Some(index) = self.section_index(y) else {
            return 0;
        };
        self.chunks
            .get(&ChunkPos::new(x >> 4, z >> 4))
            .and_then(|slot| slot.chunk.as_ref())
            .map_or(0, |chunk| {
                chunk.sections[index].block((x & 15) as usize, (y & 15) as usize, (z & 15) as usize)
            })
    }
}

fn main() {
    // The worlds below are built for the overworld dimension type, which is read from
    // the official server jar at start-up.
    plank_mojang::testing::install_registries().expect("official server jar");
    // `cargo bench` passes `--bench`; other arguments are ignored.
    println!("plank-world light benchmarks (median / p90 of timed iterations)");
    let flat = World::flat(2);
    let terrain = World::terrain(2);
    light_chunk("light_chunk/flat", &flat);
    light_chunk("light_chunk/terrain", &terrain);

    let flat_square = square("square_33/flat", &World::flat(16));
    let terrain_square = square("square_33/terrain", &World::terrain(16));
    for (name, world) in [
        ("memory/flat", &flat_square),
        ("memory/terrain", &terrain_square),
    ] {
        let (arrays, bytes) = world.light_memory();
        println!(
            "{name:<24} {arrays:.1} materialised arrays, {:.1} KiB of light per chunk",
            bytes / 1024.0
        );
    }

    let terrain_wide = World::terrain(4);
    incremental(&terrain_wide);
    fill_air(&terrain_wide);
}
