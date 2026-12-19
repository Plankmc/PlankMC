//! Vanilla's new-world spawn search (`MinecraftServer.setInitialSpawn`).
//!
//! A new overworld that is not a debug world gets its spawn in three steps:
//!
//! 1. **Origin** ([`noise_spawn_origin`]): a noise generator whose settings list a
//!    `spawn_target` runs vanilla's noise spawn finder ([`find_spawn_position`]). It scores the
//!    block column at the world origin, then walks two radial searches (radius up to 2048 in
//!    steps of 512, then up to 512 in steps of 32, around the best column so far). The angle
//!    advances by `step / radius` in single precision and wraps after a full turn, and each
//!    candidate column is the search centre plus the truncated `sin·r` and `cos·r`. A column's
//!    fitness is the smallest climate fitness over the target points, sampled at the column's
//!    quart corner at y 0, times 2048², plus the squared distance to the world origin. Settings
//!    without targets (and every other generator) use chunk (0, 0).
//! 2. **Height**: the generator's spawn height ([`NOISE_SPAWN_HEIGHT`] for noise generators);
//!    below the level's bottom, the `WORLD_SURFACE` height at block (8, 8) of the origin chunk.
//!    The spawn starts at block (8, height, 8) of the origin chunk.
//! 3. **Spiral** ([`initial_spawn`]): the 11×11 chunks around the origin, in vanilla's square
//!    spiral, each a full (decorated) chunk. The first chunk with a column a player can spawn
//!    on ([`spawn_pos_in_chunk`]) gives the spawn.
//!
//! Vanilla runs this synchronously while it creates the world; so does the server.
//!
//! The bonus chest (`bonus_chest` feature at the spawn) belongs to the same step in vanilla, but
//! only the `--bonusChest` command-line flag enables it: 26.3's `server.properties` has no
//! such key (the dedicated server always stores `bonus_chest: false`), so it is not implemented.

use plank_data::shapes::Face;
use plank_data::worldgen;
use plank_game::blocks::families::state::fluid_empty;
use plank_game::blocks::support::{collision_shape, is_face_full};
use plank_types::{BlockPos, ChunkPos};
use plank_world::{Chunk, HeightmapKind};
use serde_json::Value;

use crate::climate::{Parameter, quantize_coord};
use crate::density::{DensityCompiler, DensityPos, NoiseRouter};

/// `ChunkGenerator.getSpawnHeight` of every noise generator (the base implementation, which
/// the noise generator does not override).
pub const NOISE_SPAWN_HEIGHT: i32 = 64;

/// Half the side of the spiral's square, in chunks (11×11 chunks).
const SPIRAL_RADIUS: i32 = 5;

/// The weight of the climate fitness against the squared distance to the world origin
/// (vanilla's 2048²).
const FITNESS_WEIGHT: i64 = 2048 * 2048;

/// Why the spawn targets of a noise setting could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnError(pub String);

impl std::fmt::Display for SpawnError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for SpawnError {}

fn error(cause: impl std::fmt::Display) -> SpawnError {
    SpawnError(cause.to_string())
}

/// One entry of a noise setting's `spawn_target` (vanilla `SpawnTargetPoint`): an interval
/// per named density function.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnTarget {
    parameters: Vec<(String, Parameter)>,
}

impl SpawnTarget {
    /// The named density functions and their quantized intervals.
    pub fn parameters(&self) -> &[(String, Parameter)] {
        &self.parameters
    }

    /// The fitness of the block at `pos`: the sum of the squared distances of each function's
    /// quantized value to its interval. A function the router does not know counts as 0.
    pub fn fitness(&self, router: &NoiseRouter, pos: DensityPos) -> i64 {
        // Resolved once for the whole target, not once per axis distance.
        let plus_one = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
        self.parameters
            .iter()
            .fold(0_i64, |fitness, (name, range)| {
                let value = quantize_coord(router.sample_density(name, pos).unwrap_or(0.0));
                let distance = range.distance(value, plus_one);
                fitness.wrapping_add(distance.wrapping_mul(distance))
            })
    }
}

/// The `spawn_target` list of the built-in noise settings `settings_id` (empty for the nether,
/// the end and the other settings without one).
pub fn spawn_targets(settings_id: &str) -> Result<Vec<SpawnTarget>, SpawnError> {
    let source = worldgen::noise_settings(settings_id)
        .ok_or_else(|| error(format!("unknown noise settings '{settings_id}'")))?;
    let root: Value = serde_json::from_str(source)
        .map_err(|cause| error(format!("{settings_id}: invalid JSON: {cause}")))?;
    let Some(list) = root.get("spawn_target") else {
        return Ok(Vec::new());
    };
    let list = list
        .as_array()
        .ok_or_else(|| error(format!("{settings_id}: spawn_target must be a list")))?;
    list.iter()
        .map(|entry| {
            let object = entry
                .as_object()
                .ok_or_else(|| error(format!("{settings_id}: a spawn target must be an object")))?;
            let parameters = object
                .iter()
                .map(|(name, value)| Ok((name.clone(), parameter(settings_id, value)?)))
                .collect::<Result<_, SpawnError>>()?;
            Ok(SpawnTarget { parameters })
        })
        .collect()
}

/// A climate interval: one number or `[min, max]`, read as floats and quantized.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla reads climate bounds as single-precision floats"
)]
fn parameter(settings_id: &str, value: &Value) -> Result<Parameter, SpawnError> {
    let float = |value: &Value| {
        value
            .as_f64()
            .map(|v| v as f32)
            .ok_or_else(|| error(format!("{settings_id}: a climate bound must be a number")))
    };
    let (min, max) = match value {
        Value::Array(bounds) if bounds.len() == 2 => (float(&bounds[0])?, float(&bounds[1])?),
        Value::Array(_) => {
            return Err(error(format!(
                "{settings_id}: a climate interval must have two bounds"
            )));
        }
        other => {
            let point = float(other)?;
            (point, point)
        }
    };
    if min > max {
        return Err(error(format!(
            "{settings_id}: climate interval min {min} exceeds max {max}"
        )));
    }
    Ok(Parameter::span(min, max))
}

/// A candidate column and its fitness (lower is better).
#[derive(Debug, Clone, Copy)]
struct Candidate {
    x: i32,
    z: i32,
    fitness: i64,
}

/// Scores the column at block (`x`, `z`).
fn candidate(router: &NoiseRouter, targets: &[SpawnTarget], x: i32, z: i32) -> Candidate {
    let pos = DensityPos::new((x >> 2) << 2, 0, (z >> 2) << 2);
    let climate = targets
        .iter()
        .map(|target| target.fitness(router, pos))
        .min()
        .unwrap_or(i64::MAX);
    let distance = i64::from(x)
        .wrapping_mul(i64::from(x))
        .wrapping_add(i64::from(z).wrapping_mul(i64::from(z)));
    Candidate {
        x,
        z,
        fitness: climate.wrapping_mul(FITNESS_WEIGHT).wrapping_add(distance),
    }
}

/// One radial search around the best column so far, in vanilla's float arithmetic.
#[allow(
    clippy::cast_possible_truncation,
    reason = "vanilla truncates the offsets to int"
)]
fn radial_search(
    router: &NoiseRouter,
    targets: &[SpawnTarget],
    leading_candidate: &mut Candidate,
    outer_limit: f32,
    ring_step: f32,
) {
    let (centre_x, centre_z) = (leading_candidate.x, leading_candidate.z);
    let mut sweep_angle = 0.0_f32;
    let mut search_radius = ring_step;
    while search_radius <= outer_limit {
        let trial_x =
            centre_x.wrapping_add((f64::from(sweep_angle).sin() * f64::from(search_radius)) as i32);
        let trial_z =
            centre_z.wrapping_add((f64::from(sweep_angle).cos() * f64::from(search_radius)) as i32);
        let trial_column = candidate(router, targets, trial_x, trial_z);
        match trial_column.fitness.cmp(&leading_candidate.fitness) {
            std::cmp::Ordering::Less => *leading_candidate = trial_column,
            _ => {}
        }
        sweep_angle += ring_step / search_radius;
        if f64::from(sweep_angle) > std::f64::consts::TAU {
            (sweep_angle, search_radius) = (0.0, search_radius + ring_step);
        }
    }
}

/// Vanilla's noise spawn finder: the block column (`x`, `z`) the climate search picks for
/// `targets`, sampling `router` without caches. With no targets every column has the same
/// fitness, so the world origin wins.
pub fn find_spawn_position(router: &NoiseRouter, targets: &[SpawnTarget]) -> (i32, i32) {
    let mut best = candidate(router, targets, 0, 0);
    radial_search(router, targets, &mut best, 2048.0, 512.0);
    radial_search(router, targets, &mut best, 512.0, 32.0);
    (best.x, best.z)
}

/// The spawn origin chunk of a noise generator with the built-in settings `settings_id` for
/// `seed` (`NoiseBasedChunkGenerator.getOrigin`): chunk (0, 0) without spawn targets, else the
/// chunk of [`find_spawn_position`]. Only settings with targets are compiled.
pub fn noise_spawn_origin(seed: i64, settings_id: &str) -> Result<ChunkPos, SpawnError> {
    let targets = spawn_targets(settings_id)?;
    if targets.is_empty() {
        return Ok(ChunkPos::new(0, 0));
    }
    let settings = DensityCompiler::new(seed)
        .compile_settings(settings_id)
        .map_err(error)?;
    let (x, z) = find_spawn_position(settings.router(), &targets);
    Ok(ChunkPos::new(x >> 4, z >> 4))
}

/// `ChunkAccess.getHeight(kind, x, z)`: the highest block of the heightmap (one below its first
/// free block), primed when the chunk does not store that heightmap.
fn chunk_height(chunk: &Chunk, kind: HeightmapKind, x: usize, z: usize) -> i32 {
    first_free(chunk, kind, x, z) - 1
}

/// The first free block of heightmap `kind` in column (`x`, `z`) of `chunk`.
fn first_free(chunk: &Chunk, kind: HeightmapKind, x: usize, z: usize) -> i32 {
    let column = x + z * 16;
    let offset = chunk.heightmaps().get(kind).map_or_else(
        || chunk.primed_heightmap(kind).get(column),
        |storage| storage.get(column),
    );
    chunk.min_y() + i32::try_from(offset).unwrap_or(0)
}

/// `PlayerSpawnFinder.getLevelRespawnPos` for column (`x`, `z`) (0 to 15) of a full chunk: the
/// block above the highest block under the top whose collision shape covers its top face,
/// unless a fluid comes first. The top is the motion-blocking height, or `ceiling_top` (the
/// generator's spawn height) in a level with a ceiling. Columns below the bottom, and columns
/// whose top surface block is a fluid above the ocean floor, give none.
pub fn spawn_pos_in_column(
    chunk: &Chunk,
    x: usize,
    z: usize,
    ceiling_top: Option<i32>,
) -> Option<BlockPos> {
    let min_y = chunk.min_y();
    let top =
        ceiling_top.unwrap_or_else(|| chunk_height(chunk, HeightmapKind::MotionBlocking, x, z));
    if top < min_y {
        return None;
    }
    let surface = chunk_height(chunk, HeightmapKind::WorldSurface, x, z);
    if surface <= top && surface > chunk_height(chunk, HeightmapKind::OceanFloor, x, z) {
        return None;
    }
    let base = chunk.pos();
    for y in (min_y..=top + 1).rev() {
        let state = chunk.block(x, y, z);
        if !fluid_empty(state) {
            break;
        }
        if is_face_full(collision_shape(state), Face::Up) {
            let local = |v: usize| i32::try_from(v).unwrap_or(0);
            return Some(BlockPos::new(
                base.x * 16 + local(x),
                y + 1,
                base.z * 16 + local(z),
            ));
        }
    }
    None
}

/// `PlayerSpawnFinder.getSpawnPosInChunk`: the first column of the chunk, x outer and z inner,
/// with a spawn position ([`spawn_pos_in_column`]).
pub fn spawn_pos_in_chunk(chunk: &Chunk, ceiling_top: Option<i32>) -> Option<BlockPos> {
    (0..16).find_map(|x| (0..16).find_map(|z| spawn_pos_in_column(chunk, x, z, ceiling_top)))
}

/// The chunk offsets of vanilla's 11×11 spawn spiral, in order: (0, 0), then outwards turning
/// at the square's corners.
pub fn spiral_offsets() -> impl Iterator<Item = (i32, i32)> {
    let side = SPIRAL_RADIUS * 2 + 1;
    let (mut x, mut z, mut dx, mut dz) = (0_i32, 0_i32, 0_i32, -1_i32);
    (0..side * side).filter_map(move |_| {
        let current = (x, z);
        let inside = (-SPIRAL_RADIUS..=SPIRAL_RADIUS).contains(&x)
            && (-SPIRAL_RADIUS..=SPIRAL_RADIUS).contains(&z);
        if x == z || (x < 0 && x == -z) || (x > 0 && x == 1 - z) {
            (dx, dz) = (-dz, dx);
        }
        x += dx;
        z += dz;
        inside.then_some(current)
    })
}

/// The world spawn of a new level (steps 2 and 3 of the module docs).
///
/// `origin` is the generator's origin chunk, `spawn_height` its spawn height, `min_y` the
/// level's bottom and `ceiling` whether the level has a ceiling. `full_chunk` returns a
/// generated, decorated chunk with its final heightmaps; it is asked for chunks in spiral
/// order until one has a spawn column (at most 121, plus the origin chunk when the height falls
/// back to its surface).
pub fn initial_spawn(
    origin: ChunkPos,
    spawn_height: i32,
    min_y: i32,
    ceiling: bool,
    mut full_chunk: impl FnMut(ChunkPos) -> Chunk,
) -> BlockPos {
    let height = if spawn_height < min_y {
        first_free(&full_chunk(origin), HeightmapKind::WorldSurface, 8, 8)
    } else {
        spawn_height
    };
    let fallback = BlockPos::new(origin.x * 16 + 8, height, origin.z * 16 + 8);
    let ceiling_top = ceiling.then_some(spawn_height);
    spiral_offsets()
        .find_map(|(dx, dz)| {
            let chunk = full_chunk(ChunkPos::new(origin.x + dx, origin.z + dz));
            spawn_pos_in_chunk(&chunk, ceiling_top)
        })
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spiral_visits_every_chunk_of_the_square_once_from_the_centre() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let offsets: Vec<_> = spiral_offsets().collect();
        assert_eq!(offsets.len(), 121);
        assert_eq!(&offsets[..5], &[(0, 0), (1, 0), (1, 1), (0, 1), (-1, 1)]);
        let mut sorted = offsets.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 121);
        assert!(sorted.iter().all(|&(x, z)| x.abs() <= 5 && z.abs() <= 5));
    }

    #[test]
    fn spawn_targets_are_read_from_the_settings() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let overworld = spawn_targets("minecraft:overworld").unwrap_or_default();
        assert_eq!(overworld.len(), 2);
        assert_eq!(overworld[0].parameters().len(), 5);
        assert!(spawn_targets("minecraft:nether").is_ok_and(|t| t.is_empty()));
        assert!(spawn_targets("minecraft:end").is_ok_and(|t| t.is_empty()));
        assert!(spawn_targets("minecraft:missing").is_err());
    }
}
