//! Configured 26.3 cave and canyon generation.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::too_many_arguments,
    reason = "carver geometry deliberately preserves Java's bounded numeric narrowing and method shapes"
)]

use std::collections::HashMap;
use std::fmt;

use crate::feature::underground::Sine;
use plank_data::{blocks, worldgen};
use plank_types::ChunkPos;
use plank_world::{Chunk, HeightmapKind};
use serde_json::{Map, Value};

use crate::density::{ChunkNoise, CompiledNoiseSettings, DensityContext, DensityPos, Fluid};
use crate::material::{SurfaceGenerator, VerticalAnchor};
use crate::random::{Random, RandomSource};

/// The configured carvers of a biome source's possible biomes. Each biome lists its carvers
/// in biome-generation order; a source chunk runs the list of its carver biome, and the
/// position of a carver in that list salts its random.
#[derive(Debug)]
pub struct CarverSet {
    /// Every distinct carver some possible biome lists, compiled once.
    carvers: Vec<Carver>,
    /// Each possible biome's list, as indices into `carvers`.
    lists: HashMap<u32, Vec<usize>>,
    /// The list every possible biome shares, when they all list the same carvers (every
    /// vanilla source does), so no biome has to be sampled.
    uniform: Option<Vec<usize>>,
}

/// Carver configuration failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarverError(String);

impl fmt::Display for CarverError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CarverError {}

#[derive(Debug)]
enum Carver {
    Cave(Cave),
    Canyon(Canyon),
}

#[derive(Debug)]
struct Cave {
    probability: f32,
    y: HeightProvider,
    count: IntProvider,
    thickness: FloatProvider,
    weird_thickness_bias: bool,
    room_vertical_radius_multiplier: FloatProvider,
    horizontal_radius_multiplier: FloatProvider,
    vertical_radius_multiplier: FloatProvider,
    start_vertical_radius_multiplier: FloatProvider,
    floor_level: FloatProvider,
}

#[derive(Debug)]
struct Canyon {
    probability: f32,
    y: HeightProvider,
    vertical_rotation: FloatProvider,
    distance_factor: FloatProvider,
    thickness: FloatProvider,
    width_smoothness: i32,
    horizontal_radius_factor: FloatProvider,
    vertical_radius_default_factor: f32,
    vertical_radius_center_factor: f32,
    y_scale: FloatProvider,
}

#[derive(Debug, Clone, Copy)]
enum FloatProvider {
    Constant(f32),
    Uniform(f32, f32),
    Trapezoid { min: f32, max: f32, plateau: f32 },
}

#[derive(Debug, Clone, Copy)]
struct IntProvider {
    min: i32,
    max: i32,
}

#[derive(Debug, Clone, Copy)]
struct HeightProvider {
    min: VerticalAnchor,
    max: VerticalAnchor,
}

#[derive(Debug)]
pub(crate) struct CarvingMask {
    min_y: i32,
    max_y: i32,
    height: usize,
    bits: Vec<bool>,
    /// The running version's sine, looked up once per chunk: a tunnel asks five times a step.
    sine: Sine,
}

impl CarverSet {
    /// Compiles the overworld's cave, extra-underground cave and canyon entries (the list
    /// every overworld biome shares).
    pub fn overworld() -> Result<Self, CarverError> {
        let biome = crate::biome_id("minecraft:plains")
            .ok_or_else(|| error("missing biome minecraft:plains".to_owned()))?;
        Self::for_biomes(&[biome])
    }

    /// Compiles the carvers of `possible_biomes` (network ids) from their generation settings.
    pub fn for_biomes(possible_biomes: &[u32]) -> Result<Self, CarverError> {
        let mut carvers = Vec::new();
        let mut index_of: HashMap<String, usize> = HashMap::new();
        let mut lists = HashMap::new();
        for &biome in possible_biomes {
            let mut list = Vec::new();
            for id in biome_carvers(biome)? {
                let index = if let Some(&index) = index_of.get(&id) {
                    index
                } else {
                    carvers.push(compile_carver(&id)?);
                    index_of.insert(id, carvers.len() - 1);
                    carvers.len() - 1
                };
                list.push(index);
            }
            lists.insert(biome, list);
        }
        let mut shared = lists.values();
        let uniform = shared
            .next()
            .cloned()
            .filter(|first| shared.all(|list| list == first));
        Ok(Self {
            carvers,
            lists,
            uniform,
        })
    }

    /// Whether no possible biome lists a carver.
    pub fn is_empty(&self) -> bool {
        self.carvers.is_empty()
    }

    /// The carver list of source chunk `source`: the shared list, or the list of the noise
    /// biome `carver_biome` gives at the chunk's first quart column, quart Y 0
    /// (`getBiomeGenerationSettingsForCarver`).
    fn list_for(
        &self,
        source: ChunkPos,
        carver_biome: Option<&dyn Fn(i32, i32, i32) -> u32>,
    ) -> &[usize] {
        if let Some(list) = &self.uniform {
            return list;
        }
        carver_biome
            .and_then(|biome| self.lists.get(&biome(source.x * 4, 0, source.z * 4)))
            .map_or(&[][..], Vec::as_slice)
    }

    /// Generates the 17×17 source neighborhood and applies its carving mask.
    pub fn carve(
        &self,
        seed: i64,
        settings: &CompiledNoiseSettings,
        chunk: &mut Chunk,
    ) -> Result<(), CarverError> {
        let surface = SurfaceGenerator::new(seed, "minecraft:overworld", settings)
            .map_err(|cause| error(cause.to_string()))?;
        self.carve_with_surface(seed, settings, &surface, chunk);
        Ok(())
    }

    /// [`CarverSet::carve`] with the caller's surface generator, which re-evaluates the
    /// surface of exposed columns. The aquifer is a fresh one for the chunk; the pipeline uses
    /// [`CarverSet::carve_with_noise`] to keep the terrain fill's.
    pub fn carve_with_surface(
        &self,
        seed: i64,
        settings: &CompiledNoiseSettings,
        surface: &SurfaceGenerator<'_>,
        chunk: &mut Chunk,
    ) {
        let height = i32::try_from(chunk.height()).unwrap_or(0);
        let Some(volume) = settings.chunk_volume(chunk.pos(), chunk.min_y(), height) else {
            return;
        };
        let noise = ChunkNoise::new(settings, volume, DensityContext::EMPTY);
        self.carve_with_noise(seed, settings, surface, chunk, &noise);
    }

    /// [`CarverSet::carve_with_surface`] reading the aquifer and density caches of the chunk's
    /// noise state (vanilla's carvers use the noise chunk of the terrain fill).
    ///
    /// Only for a set whose possible biomes share one carver list (see
    /// [`CarverSet::carve_in_biomes`]); otherwise source chunks carve nothing.
    pub fn carve_with_noise(
        &self,
        seed: i64,
        settings: &CompiledNoiseSettings,
        surface: &SurfaceGenerator<'_>,
        chunk: &mut Chunk,
        noise: &ChunkNoise<'_>,
    ) {
        self.carve_in_biomes(seed, settings, surface, chunk, noise, None);
    }

    /// [`CarverSet::carve_with_noise`] where each source chunk runs the carvers of its carver
    /// biome: `carver_biome` gives the noise biome at quart coordinates. It is not called
    /// when every possible biome lists the same carvers.
    pub fn carve_in_biomes(
        &self,
        seed: i64,
        settings: &CompiledNoiseSettings,
        surface: &SurfaceGenerator<'_>,
        chunk: &mut Chunk,
        noise: &ChunkNoise<'_>,
        carver_biome: Option<&dyn Fn(i32, i32, i32) -> u32>,
    ) {
        let Some(mask) = self.carving_mask(seed, settings, chunk.pos(), carver_biome) else {
            return;
        };
        apply_mask(settings, surface, chunk, &mask, noise);
    }

    /// The blocks of `target` that the carvers of the 17×17 source chunks around it carve, or
    /// `None` when the set has no carver. 26.4 reads the mask while it builds the surface
    /// ([`SurfaceGenerator::build_terrain_26_4`]); 26.3 applies it afterwards.
    pub(crate) fn carving_mask(
        &self,
        seed: i64,
        settings: &CompiledNoiseSettings,
        target: ChunkPos,
        carver_biome: Option<&dyn Fn(i32, i32, i32) -> u32>,
    ) -> Option<CarvingMask> {
        if self.carvers.is_empty() {
            return None;
        }
        let mut mask = CarvingMask::new(
            settings.min_y() + 1,
            settings.min_y() + settings.height() - 8,
        );
        for dx in -8..=8 {
            for dz in -8..=8 {
                let source = ChunkPos::new(target.x + dx, target.z + dz);
                let list = self.list_for(source, carver_biome);
                let carvers = list.iter().filter_map(|&at| self.carvers.get(at));
                for (index, carver) in carvers.enumerate() {
                    let index = i64::try_from(index).unwrap_or(0);
                    let mut random = large_feature_random(seed.wrapping_add(index), source);
                    if carver.is_start(&mut random) {
                        carver.carve(&mut random, target, source, settings, &mut mask);
                    }
                }
            }
        }
        Some(mask)
    }
}

impl Carver {
    fn is_start(&self, random: &mut Random) -> bool {
        let probability = match self {
            Self::Cave(value) => value.probability,
            Self::Canyon(value) => value.probability,
        };
        random.next_float() <= probability
    }

    fn carve(
        &self,
        random: &mut Random,
        target: ChunkPos,
        source: ChunkPos,
        settings: &CompiledNoiseSettings,
        mask: &mut CarvingMask,
    ) {
        match self {
            Self::Cave(cave) => cave.carve(random, target, source, settings, mask),
            Self::Canyon(canyon) => canyon.carve(random, target, source, settings, mask),
        }
    }
}

impl Cave {
    #[allow(clippy::too_many_lines)]
    fn carve(
        &self,
        random: &mut Random,
        target: ChunkPos,
        source: ChunkPos,
        settings: &CompiledNoiseSettings,
        mask: &mut CarvingMask,
    ) {
        let max_distance = 112;
        let cave_count = self.count.sample(random);
        for _ in 0..cave_count {
            let x = f64::from(source.x * 16 + random.next_int_bounded(16));
            let y = f64::from(self.y.sample(random, settings));
            let z = f64::from(source.z * 16 + random.next_int_bounded(16));
            let horizontal_multiplier = f64::from(self.horizontal_radius_multiplier.sample(random));
            let vertical_multiplier = f64::from(self.vertical_radius_multiplier.sample(random));
            let start_vertical = f64::from(self.start_vertical_radius_multiplier.sample(random));
            let floor = f64::from(self.floor_level.sample(random));
            let mut tunnels = 1;
            if random.next_int_bounded(4) == 0 {
                let y_scale = f64::from(self.room_vertical_radius_multiplier.sample(random));
                let thickness = 1.0 + random.next_float() * 6.0;
                let horizontal_radius = 1.5
                    + f64::from(mask.sine.sin(f64::from(std::f32::consts::FRAC_PI_2)) * thickness);
                carve_cave_ellipsoid(
                    target,
                    x + 1.0,
                    y,
                    z,
                    horizontal_radius,
                    horizontal_radius * y_scale,
                    floor,
                    mask,
                );
                tunnels += random.next_int_bounded(4);
            }
            for _ in 0..tunnels {
                let horizontal_rotation = random.next_float() * std::f32::consts::TAU;
                let vertical_rotation = (random.next_float() - 0.5) / 4.0;
                let mut thickness = self.thickness.sample(random);
                if self.weird_thickness_bias && random.next_int_bounded(10) == 0 {
                    thickness *= random.next_float() * random.next_float() * 3.0 + 1.0;
                }
                let distance = max_distance - random.next_int_bounded(max_distance / 4);
                cave_tunnel(
                    target,
                    random.next_long(),
                    x,
                    y,
                    z,
                    horizontal_multiplier,
                    vertical_multiplier,
                    thickness,
                    horizontal_rotation,
                    vertical_rotation,
                    0,
                    distance,
                    start_vertical,
                    floor,
                    mask,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn cave_tunnel(
    target: ChunkPos,
    tunnel_seed: i64,
    mut x: f64,
    mut y: f64,
    mut z: f64,
    horizontal_multiplier: f64,
    vertical_multiplier: f64,
    thickness: f32,
    mut horizontal_rotation: f32,
    mut vertical_rotation: f32,
    step: i32,
    distance: i32,
    y_scale: f64,
    floor: f64,
    mask: &mut CarvingMask,
) {
    let mut random = Random::legacy(tunnel_seed);
    let split = random.next_int_bounded(distance / 2) + distance / 4;
    let steep = random.next_int_bounded(6) == 0;
    let mut y_rota = 0.0f32;
    let mut x_rota = 0.0f32;
    for current in step..distance {
        let horizontal_radius = 1.5
            + f64::from(
                mask.sine.sin(f64::from(
                    std::f32::consts::PI * current as f32 / distance as f32,
                )) * thickness,
            );
        let vertical_radius = horizontal_radius * y_scale;
        let cos_x = mask.sine.cos(f64::from(vertical_rotation));
        x += f64::from(mask.sine.cos(f64::from(horizontal_rotation)) * cos_x);
        y += f64::from(mask.sine.sin(f64::from(vertical_rotation)));
        z += f64::from(mask.sine.sin(f64::from(horizontal_rotation)) * cos_x);
        vertical_rotation *= if steep { 0.92 } else { 0.7 };
        vertical_rotation += x_rota * 0.1;
        horizontal_rotation += y_rota * 0.1;
        x_rota *= 0.9;
        y_rota *= 0.75;
        x_rota += (random.next_float() - random.next_float()) * random.next_float() * 2.0;
        y_rota += (random.next_float() - random.next_float()) * random.next_float() * 4.0;
        if current == split && thickness > 1.0 {
            cave_tunnel(
                target,
                random.next_long(),
                x,
                y,
                z,
                horizontal_multiplier,
                vertical_multiplier,
                random.next_float() * 0.5 + 0.5,
                horizontal_rotation - std::f32::consts::FRAC_PI_2,
                vertical_rotation / 3.0,
                current,
                distance,
                1.0,
                floor,
                mask,
            );
            cave_tunnel(
                target,
                random.next_long(),
                x,
                y,
                z,
                horizontal_multiplier,
                vertical_multiplier,
                random.next_float() * 0.5 + 0.5,
                horizontal_rotation + std::f32::consts::FRAC_PI_2,
                vertical_rotation / 3.0,
                current,
                distance,
                1.0,
                floor,
                mask,
            );
            return;
        }
        if random.next_int_bounded(4) != 0 {
            if !can_reach(target, x, z, current, distance, thickness) {
                return;
            }
            carve_cave_ellipsoid(
                target,
                x,
                y,
                z,
                horizontal_radius * horizontal_multiplier,
                vertical_radius * vertical_multiplier,
                floor,
                mask,
            );
        }
    }
}

impl Canyon {
    fn carve(
        &self,
        random: &mut Random,
        target: ChunkPos,
        source: ChunkPos,
        settings: &CompiledNoiseSettings,
        mask: &mut CarvingMask,
    ) {
        let max_distance = 112;
        let x = f64::from(source.x * 16 + random.next_int_bounded(16));
        let y = f64::from(self.y.sample(random, settings));
        let z = f64::from(source.z * 16 + random.next_int_bounded(16));
        let horizontal_rotation = random.next_float() * std::f32::consts::TAU;
        let vertical_rotation = self.vertical_rotation.sample(random);
        let y_scale = f64::from(self.y_scale.sample(random));
        let thickness = self.thickness.sample(random);
        let distance = (max_distance as f32 * self.distance_factor.sample(random)) as i32;
        canyon_tunnel(
            self,
            settings,
            target,
            random.next_long(),
            x,
            y,
            z,
            thickness,
            horizontal_rotation,
            vertical_rotation,
            distance,
            y_scale,
            mask,
        );
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn canyon_tunnel(
    canyon: &Canyon,
    settings: &CompiledNoiseSettings,
    target: ChunkPos,
    seed: i64,
    mut x: f64,
    mut y: f64,
    mut z: f64,
    thickness: f32,
    mut horizontal_rotation: f32,
    mut vertical_rotation: f32,
    distance: i32,
    y_scale: f64,
    mask: &mut CarvingMask,
) {
    let mut random = Random::legacy(seed);
    let mut widths = vec![0.0f32; usize::try_from(settings.height()).unwrap_or(0)];
    let mut width = 1.0;
    for (index, value) in widths.iter_mut().enumerate() {
        if index == 0 || random.next_int_bounded(canyon.width_smoothness) == 0 {
            width = 1.0 + random.next_float() * random.next_float();
        }
        *value = width * width;
    }
    let mut y_rota = 0.0f32;
    let mut x_rota = 0.0f32;
    for current in 0..distance {
        let mut horizontal_radius = 1.5
            + f64::from(
                mask.sine.sin(f64::from(
                    current as f32 * std::f32::consts::PI / distance as f32,
                )) * thickness,
            );
        let mut vertical_radius = horizontal_radius * y_scale;
        horizontal_radius *= f64::from(canyon.horizontal_radius_factor.sample(&mut random));
        let vertical_multiplier = 1.0 - (0.5 - current as f32 / distance as f32).abs() * 2.0;
        let factor = canyon.vertical_radius_default_factor
            + canyon.vertical_radius_center_factor * vertical_multiplier;
        vertical_radius *= f64::from(factor * (random.next_float() * (1.0 - 0.75) + 0.75));
        let xc = mask.sine.cos(f64::from(vertical_rotation));
        x += f64::from(mask.sine.cos(f64::from(horizontal_rotation)) * xc);
        y += f64::from(mask.sine.sin(f64::from(vertical_rotation)));
        z += f64::from(mask.sine.sin(f64::from(horizontal_rotation)) * xc);
        vertical_rotation *= 0.7;
        vertical_rotation += x_rota * 0.05;
        horizontal_rotation += y_rota * 0.05;
        x_rota *= 0.8;
        y_rota *= 0.5;
        x_rota += (random.next_float() - random.next_float()) * random.next_float() * 2.0;
        y_rota += (random.next_float() - random.next_float()) * random.next_float() * 4.0;
        if random.next_int_bounded(4) != 0 {
            if !can_reach(target, x, z, current, distance, thickness) {
                return;
            }
            carve_canyon_ellipsoid(
                target,
                x,
                y,
                z,
                horizontal_radius,
                vertical_radius,
                settings.min_y(),
                &widths,
                mask,
            );
        }
    }
}

impl FloatProvider {
    fn sample(self, random: &mut Random) -> f32 {
        match self {
            Self::Constant(value) => value,
            Self::Uniform(min, max) => random.next_float() * (max - min) + min,
            Self::Trapezoid { min, max, plateau } => {
                let range = max - min;
                let start = (range - plateau) / 2.0;
                let end = range - start;
                min + random.next_float() * end + random.next_float() * start
            }
        }
    }
}

impl IntProvider {
    fn sample(self, random: &mut Random) -> i32 {
        let first = random.next_int_bounded(self.max - self.min + 1) + 1;
        let second = random.next_int_bounded(first) + 1;
        self.min + random.next_int_bounded(second)
    }
}

impl HeightProvider {
    fn sample(self, random: &mut Random, settings: &CompiledNoiseSettings) -> i32 {
        let min = resolve_anchor(self.min, settings);
        let max = resolve_anchor(self.max, settings);
        min + random.next_int_bounded(max - min + 1)
    }
}

impl CarvingMask {
    fn new(min_y: i32, max_y: i32) -> Self {
        let height = usize::try_from(max_y - min_y + 1).unwrap_or(0);
        Self {
            min_y,
            max_y,
            height,
            bits: vec![false; 256 * height],
            sine: Sine::current(),
        }
    }

    fn carve(&mut self, x: usize, y: i32, z: usize) {
        if y >= self.min_y && y <= self.max_y {
            let index = usize::try_from(y - self.min_y).unwrap_or(0) + (z + (x << 4)) * self.height;
            self.bits[index] = true;
        }
    }

    /// Whether the block is carved; `false` outside the mask's height range.
    pub(crate) fn is_carved(&self, x: usize, y: i32, z: usize) -> bool {
        y >= self.min_y && y <= self.max_y && self.get(x, y, z)
    }

    fn get(&self, x: usize, y: i32, z: usize) -> bool {
        let index = usize::try_from(y - self.min_y).unwrap_or(0) + (z + (x << 4)) * self.height;
        self.bits[index]
    }
}

fn carve_cave_ellipsoid(
    chunk: ChunkPos,
    x: f64,
    y: f64,
    z: f64,
    horizontal: f64,
    vertical: f64,
    floor: f64,
    mask: &mut CarvingMask,
) {
    carve_ellipsoid(
        chunk,
        x,
        y,
        z,
        horizontal,
        vertical,
        mask,
        |xd, yd, zd, _| yd <= floor || xd * xd + yd * yd + zd * zd >= 1.0,
    );
}

#[allow(clippy::too_many_arguments)]
fn carve_canyon_ellipsoid(
    chunk: ChunkPos,
    x: f64,
    y: f64,
    z: f64,
    horizontal: f64,
    vertical: f64,
    min_gen_y: i32,
    widths: &[f32],
    mask: &mut CarvingMask,
) {
    carve_ellipsoid(
        chunk,
        x,
        y,
        z,
        horizontal,
        vertical,
        mask,
        |xd, yd, zd, block_y| {
            let index = usize::try_from(block_y - min_gen_y - 1).unwrap_or(0);
            (xd * xd + zd * zd) * f64::from(widths[index]) + yd * yd / 6.0 >= 1.0
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn carve_ellipsoid(
    chunk: ChunkPos,
    x: f64,
    y: f64,
    z: f64,
    horizontal: f64,
    vertical: f64,
    mask: &mut CarvingMask,
    skip: impl Fn(f64, f64, f64, i32) -> bool,
) {
    let center_x = f64::from(chunk.x * 16 + 8);
    let center_z = f64::from(chunk.z * 16 + 8);
    let max_delta = 16.0 + horizontal * 2.0;
    if (x - center_x).abs() > max_delta || (z - center_z).abs() > max_delta {
        return;
    }
    let min_x = ((x - horizontal).floor() as i32 - chunk.x * 16 - 1).max(0);
    let max_x = ((x + horizontal).floor() as i32 - chunk.x * 16).min(15);
    let min_y = ((y - vertical).floor() as i32 - 1).max(mask.min_y);
    let max_y = ((y + vertical).floor() as i32 + 1).min(mask.max_y);
    let min_z = ((z - horizontal).floor() as i32 - chunk.z * 16 - 1).max(0);
    let max_z = ((z + horizontal).floor() as i32 - chunk.z * 16).min(15);
    for local_x in min_x..=max_x {
        let world_x = chunk.x * 16 + local_x;
        let xd = (f64::from(world_x) + 0.5 - x) / horizontal;
        for local_z in min_z..=max_z {
            let world_z = chunk.z * 16 + local_z;
            let zd = (f64::from(world_z) + 0.5 - z) / horizontal;
            if xd * xd + zd * zd < 1.0 {
                for block_y in ((min_y + 1)..=max_y).rev() {
                    let yd = (f64::from(block_y) - 0.5 - y) / vertical;
                    if !skip(xd, yd, zd, block_y) {
                        mask.carve(
                            usize::try_from(local_x).unwrap_or(0),
                            block_y,
                            usize::try_from(local_z).unwrap_or(0),
                        );
                    }
                }
            }
        }
    }
}

fn can_reach(chunk: ChunkPos, x: f64, z: f64, current: i32, total: i32, thickness: f32) -> bool {
    let dx = x - f64::from(chunk.x * 16 + 8);
    let dz = z - f64::from(chunk.z * 16 + 8);
    let remaining = f64::from(total - current);
    // Vanilla adds the two constants one after the other in float arithmetic.
    let radius = f64::from(thickness + 2.0 + 16.0);
    dx * dx + dz * dz - remaining * remaining <= radius * radius
}

fn large_feature_random(seed: i64, chunk: ChunkPos) -> Random {
    let mut random = Random::legacy(seed);
    let x_scale = random.next_long();
    let z_scale = random.next_long();
    let result =
        i64::from(chunk.x).wrapping_mul(x_scale) ^ i64::from(chunk.z).wrapping_mul(z_scale) ^ seed;
    random.set_seed(result);
    random
}

fn apply_mask(
    settings: &CompiledNoiseSettings,
    surface: &SurfaceGenerator<'_>,
    chunk: &mut Chunk,
    mask: &CarvingMask,
    noise: &ChunkNoise<'_>,
) {
    let bedrock = blocks::default_state("minecraft:bedrock").unwrap_or(u16::MAX);
    let air = blocks::default_state("minecraft:air").unwrap_or(0);
    let water = blocks::default_state(settings.default_fluid()).unwrap_or(0);
    let lava = blocks::default_state("minecraft:lava").unwrap_or(0);
    let grass = blocks::default_state("minecraft:grass_block").unwrap_or(u16::MAX);
    let mycelium = blocks::default_state("minecraft:mycelium").unwrap_or(u16::MAX);
    let dirt = blocks::default_state("minecraft:dirt").unwrap_or(u16::MAX);
    for x in 0..16 {
        for z in 0..16 {
            // Vanilla visits a column's carved runs from the lowest up, each from its top
            // down (grass tracking restarts per run); the order shows in post-processing marks.
            let mut runs = Vec::new();
            let mut y = mask.min_y;
            while y <= mask.max_y {
                if mask.get(x, y, z) {
                    let bottom = y;
                    while y < mask.max_y && mask.get(x, y + 1, z) {
                        y += 1;
                    }
                    runs.push((bottom, y));
                }
                y += 1;
            }
            for (bottom, top) in runs {
                let mut has_grass = false;
                for y in (bottom..=top).rev() {
                    let old = chunk.block(x, y, z);
                    if old != bedrock {
                        has_grass |= old == grass || old == mycelium;
                        let pos = DensityPos::new(
                            chunk.pos().x * 16 + i32::try_from(x).unwrap_or(0),
                            y,
                            chunk.pos().z * 16 + i32::try_from(z).unwrap_or(0),
                        );
                        let (substance, schedule) = noise.compute_substance(pos, 0.0);
                        if let Some(state) = substance.map(|fluid| match fluid {
                            Fluid::Default => water,
                            Fluid::Lava => lava,
                            Fluid::Air => air,
                        }) {
                            chunk.set_block_unmapped(x, y, z, state);
                            if schedule && blocks::has_fluid(state) {
                                chunk.mark_post_processing(x, y, z);
                            }
                            if has_grass
                                && y > chunk.min_y()
                                && chunk.block(x, y - 1, z) == dirt
                                && let Some(top) = surface.top_material(
                                    chunk,
                                    x,
                                    y - 1,
                                    z,
                                    blocks::has_fluid(state),
                                    noise,
                                )
                            {
                                chunk.set_block_unmapped(x, y - 1, z, top);
                                // A fluid top material (swamp water under a carved grass
                                // block) settles once the chunk is complete, like vanilla.
                                if blocks::has_fluid(top) {
                                    chunk.mark_post_processing(x, y - 1, z);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    chunk.prime_heightmaps(&HeightmapKind::FINAL);
    chunk.fill_simple_light(true);
}

/// The carver ids `biome` (a network id) lists in its generation settings.
fn biome_carvers(biome: u32) -> Result<Vec<String>, CarverError> {
    let name = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .and_then(|registry| registry.entry(biome))
        .ok_or_else(|| error(format!("unknown biome {biome}")))?;
    let source = worldgen::biome_generation_settings(name)
        .ok_or_else(|| error(format!("no generation settings for {name}")))?;
    let value: Value =
        serde_json::from_str(source).map_err(|cause| error(format!("{name}: {cause}")))?;
    Ok(value
        .get("carvers")
        .and_then(Value::as_array)
        .map_or_default(|carvers| {
            carvers
                .iter()
                .filter_map(|carver| carver.as_str().map(str::to_owned))
                .collect()
        }))
}

fn compile_carver(id: &str) -> Result<Carver, CarverError> {
    let source = worldgen::carver(id).ok_or_else(|| error(format!("unknown carver '{id}'")))?;
    let value: Value =
        serde_json::from_str(source).map_err(|cause| error(format!("{id}: {cause}")))?;
    let object = object(&value)?;
    match string(object, "type")? {
        "minecraft:cave" => Ok(Carver::Cave(Cave {
            probability: float(object, "probability")?,
            y: height(field(object, "y")?)?,
            count: int_provider(field(object, "count")?)?,
            thickness: float_provider(field(object, "thickness")?)?,
            weird_thickness_bias: object
                .get("weird_thickness_bias")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            room_vertical_radius_multiplier: float_provider(field(
                object,
                "room_vertical_radius_multiplier",
            )?)?,
            horizontal_radius_multiplier: float_provider(field(
                object,
                "horizontal_radius_multiplier",
            )?)?,
            vertical_radius_multiplier: float_provider(field(
                object,
                "vertical_radius_multiplier",
            )?)?,
            start_vertical_radius_multiplier: object
                .get("start_vertical_radius_multiplier")
                .map(float_provider)
                .transpose()?
                .unwrap_or(FloatProvider::Constant(1.0)),
            floor_level: float_provider(field(object, "floor_level")?)?,
        })),
        "minecraft:canyon" => {
            let shape = object_field(object, "shape")?;
            Ok(Carver::Canyon(Canyon {
                probability: float(object, "probability")?,
                y: height(field(object, "y")?)?,
                vertical_rotation: float_provider(field(object, "vertical_rotation")?)?,
                distance_factor: float_provider(field(shape, "distance_factor")?)?,
                thickness: float_provider(field(shape, "thickness")?)?,
                width_smoothness: integer(shape, "width_smoothness")?,
                horizontal_radius_factor: float_provider(field(
                    shape,
                    "horizontal_radius_factor",
                )?)?,
                vertical_radius_default_factor: float(shape, "vertical_radius_default_factor")?,
                vertical_radius_center_factor: float(shape, "vertical_radius_center_factor")?,
                y_scale: float_provider(field(shape, "y_scale")?)?,
            }))
        }
        kind => Err(error(format!("unsupported carver type '{kind}'"))),
    }
}

fn float_provider(value: &Value) -> Result<FloatProvider, CarverError> {
    if let Some(value) = value.as_f64() {
        return Ok(FloatProvider::Constant(value as f32));
    }
    let object = object(value)?;
    match string(object, "type")? {
        "minecraft:uniform" => Ok(FloatProvider::Uniform(
            float(object, "min_inclusive")?,
            float(object, "max_exclusive")?,
        )),
        "minecraft:trapezoid" => Ok(FloatProvider::Trapezoid {
            min: float(object, "min")?,
            max: float(object, "max")?,
            plateau: float(object, "plateau")?,
        }),
        kind => Err(error(format!("unsupported float provider '{kind}'"))),
    }
}

fn int_provider(value: &Value) -> Result<IntProvider, CarverError> {
    let object = object(value)?;
    if string(object, "type")? != "minecraft:very_biased_to_bottom" {
        return Err(error("unsupported integer provider"));
    }
    Ok(IntProvider {
        min: integer(object, "min_inclusive")?,
        max: integer(object, "max_inclusive")?,
    })
}

fn height(value: &Value) -> Result<HeightProvider, CarverError> {
    let object = object(value)?;
    if string(object, "type")? != "minecraft:uniform" {
        return Err(error("unsupported height provider"));
    }
    Ok(HeightProvider {
        min: anchor(field(object, "min_inclusive")?)?,
        max: anchor(field(object, "max_inclusive")?)?,
    })
}

fn anchor(value: &Value) -> Result<VerticalAnchor, CarverError> {
    let object = object(value)?;
    for (name, constructor) in [
        (
            "absolute",
            VerticalAnchor::Absolute as fn(i32) -> VerticalAnchor,
        ),
        ("above_bottom", VerticalAnchor::AboveBottom),
        ("below_top", VerticalAnchor::BelowTop),
    ] {
        if let Some(value) = object.get(name).and_then(Value::as_i64) {
            return Ok(constructor(
                i32::try_from(value).map_err(|_| error("anchor overflow"))?,
            ));
        }
    }
    Err(error("unknown vertical anchor"))
}

fn resolve_anchor(anchor: VerticalAnchor, settings: &CompiledNoiseSettings) -> i32 {
    match anchor {
        VerticalAnchor::Absolute(value) => value,
        VerticalAnchor::AboveBottom(value) => settings.min_y() + value,
        VerticalAnchor::BelowTop(value) => settings.min_y() + settings.height() - 1 - value,
    }
}

fn error(message: impl Into<String>) -> CarverError {
    CarverError(message.into())
}

fn object(value: &Value) -> Result<&Map<String, Value>, CarverError> {
    value.as_object().ok_or_else(|| error("expected object"))
}

fn object_field<'a>(
    map: &'a Map<String, Value>,
    name: &str,
) -> Result<&'a Map<String, Value>, CarverError> {
    object(field(map, name)?)
}

fn field<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a Value, CarverError> {
    object
        .get(name)
        .ok_or_else(|| error(format!("missing carver field '{name}'")))
}

fn string<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, CarverError> {
    field(object, name)?
        .as_str()
        .ok_or_else(|| error(format!("carver field '{name}' must be a string")))
}

fn integer(object: &Map<String, Value>, name: &str) -> Result<i32, CarverError> {
    field(object, name)?
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| error(format!("carver field '{name}' must be an integer")))
}

#[allow(clippy::cast_possible_truncation)]
fn float(object: &Map<String, Value>, name: &str) -> Result<f32, CarverError> {
    field(object, name)?
        .as_f64()
        .map(|value| value as f32)
        .ok_or_else(|| error(format!("carver field '{name}' must be a number")))
}
