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
            Self::Cave(cave) => cave.open_cave_systems(random, target, source, settings, mask),
            Self::Canyon(canyon) => canyon.carve(random, target, source, settings, mask),
        }
    }
}

/// One cave's rolled starting point and radius factors.
#[derive(Debug, Clone, Copy)]
struct CaveSeedRoll {
    east: f64,
    up: f64,
    south: f64,
    ground_factor: f64,
    height_factor: f64,
    start_height_factor: f64,
    floor: f64,
}

impl Cave {
    /// Rolls one cave's seed. Draw order matters: the east cell, the height and
    /// the south cell first, then the ground, height, start-height and floor
    /// factors, in that order.
    fn roll_cave_seed(
        &self,
        random: &mut Random,
        source: ChunkPos,
        settings: &CompiledNoiseSettings,
    ) -> CaveSeedRoll {
        let east = f64::from(source.x * 16 + random.next_int_bounded(16));
        let up = f64::from(self.y.sample(random, settings));
        let south = f64::from(source.z * 16 + random.next_int_bounded(16));
        let ground_factor = f64::from(self.horizontal_radius_multiplier.sample(random));
        let height_factor = f64::from(self.vertical_radius_multiplier.sample(random));
        let start_height_factor = f64::from(self.start_vertical_radius_multiplier.sample(random));
        let floor = f64::from(self.floor_level.sample(random));
        CaveSeedRoll {
            east,
            up,
            south,
            ground_factor,
            height_factor,
            start_height_factor,
            floor,
        }
    }

    /// The room gate for one cave: returns how many extra tunnels a room adds.
    /// Draw order matters: the gate cell first; on a hit, the room's height
    /// factor and thickness float, the room is stamped, and only then is the
    /// extra-tunnel count drawn.
    fn open_room(
        &self,
        random: &mut Random,
        target: ChunkPos,
        seed: &CaveSeedRoll,
        mask: &mut CarvingMask,
    ) -> i32 {
        if random.next_int_bounded(4) != 0 {
            return 0;
        }
        let room_height_factor = f64::from(self.room_vertical_radius_multiplier.sample(random));
        let room_thickness = 1.0 + random.next_float() * 6.0;
        let room_span =
            1.5 + f64::from(mask.sine.sin(f64::from(std::f32::consts::FRAC_PI_2)) * room_thickness);
        stamp_cave_pocket(
            target,
            seed.east + 1.0,
            seed.up,
            seed.south,
            room_span,
            room_span * room_height_factor,
            seed.floor,
            mask,
        );
        random.next_int_bounded(4)
    }

    /// Launches one tunnel from a cave seed. Draw order matters: the heading
    /// and tilt floats, the thickness sample (with the bias gate and its two
    /// floats when the bias fires), the reach draw, and finally the bore's own
    /// seed draw at the call site.
    fn launch_tunnel(
        &self,
        random: &mut Random,
        target: ChunkPos,
        seed: &CaveSeedRoll,
        mask: &mut CarvingMask,
    ) {
        let reach_span = 112;
        let heading = random.next_float() * std::f32::consts::TAU;
        let tilt = (random.next_float() - 0.5) / 4.0;
        let mut thickness = self.thickness.sample(random);
        if self.weird_thickness_bias && random.next_int_bounded(10) == 0 {
            thickness *= random.next_float() * random.next_float() * 3.0 + 1.0;
        }
        let reach = reach_span - random.next_int_bounded(reach_span / 4);
        bore_cave_passage(
            target,
            random.next_long(),
            seed.east,
            seed.up,
            seed.south,
            seed.ground_factor,
            seed.height_factor,
            thickness,
            heading,
            tilt,
            0,
            reach,
            seed.start_height_factor,
            seed.floor,
            mask,
        );
    }

    /// Opens every cave system this carver starts in the source chunk. The
    /// system count is drawn once, before any cave is rolled.
    fn open_cave_systems(
        &self,
        random: &mut Random,
        target: ChunkPos,
        source: ChunkPos,
        settings: &CompiledNoiseSettings,
        mask: &mut CarvingMask,
    ) {
        let system_count = self.count.sample(random);
        for _ in 0..system_count {
            let seed = self.roll_cave_seed(random, source, settings);
            let mut tunnels_left = 1 + self.open_room(random, target, &seed, mask);
            while tunnels_left > 0 {
                tunnels_left -= 1;
                self.launch_tunnel(random, target, &seed, mask);
            }
        }
    }
}

/// How one bore's heading settles from step to step: the tilt droop per step,
/// how much accumulated sway feeds back into the heading, and how fast each
/// sway relaxes. Cave and canyon bores differ only in these numbers.
#[derive(Debug, Clone, Copy)]
struct DriftTuning {
    tilt_droop: f32,
    sway_coupling: f32,
    tilt_relax: f32,
    heading_relax: f32,
}

/// A bore's roving cursor: where it is, where it faces, and the sway it has
/// accumulated but not yet spent on its heading.
#[derive(Debug, Clone, Copy)]
struct RovingCursor {
    east: f64,
    up: f64,
    south: f64,
    heading: f32,
    tilt: f32,
    heading_sway: f32,
    tilt_sway: f32,
}

impl RovingCursor {
    fn new(east: f64, up: f64, south: f64, heading: f32, tilt: f32) -> Self {
        Self {
            east,
            up,
            south,
            heading,
            tilt,
            heading_sway: 0.0,
            tilt_sway: 0.0,
        }
    }

    /// One step of the rove. The order inside a step is pinned: the position
    /// advances along the current heading first; then the tilt droops and the
    /// sways feed back into the heading (tilt before heading); then the sways
    /// relax; then fresh sway is drawn, the tilt sway's three draws before the
    /// heading sway's.
    fn glide(&mut self, sine: Sine, random: &mut Random, tuning: DriftTuning) {
        let tilt_cos = sine.cos(f64::from(self.tilt));
        self.east += f64::from(sine.cos(f64::from(self.heading)) * tilt_cos);
        self.up += f64::from(sine.sin(f64::from(self.tilt)));
        self.south += f64::from(sine.sin(f64::from(self.heading)) * tilt_cos);
        self.tilt *= tuning.tilt_droop;
        self.tilt += self.tilt_sway * tuning.sway_coupling;
        self.heading += self.heading_sway * tuning.sway_coupling;
        self.tilt_sway *= tuning.tilt_relax;
        self.heading_sway *= tuning.heading_relax;
        // Draw order matters: tilt sway first, then heading sway.
        self.tilt_sway += (random.next_float() - random.next_float()) * random.next_float() * 2.0;
        self.heading_sway +=
            (random.next_float() - random.next_float()) * random.next_float() * 4.0;
    }
}

/// A cave passage's spans at one step: the ground span swells and settles with
/// the sine of the travelled fraction; the vertical span follows by the start
/// scale. No draws happen here.
fn cave_passage_spans(
    sine: Sine,
    current_step: i32,
    distance: i32,
    thickness: f32,
    y_scale: f64,
) -> (f64, f64) {
    let span_east = 1.5
        + f64::from(
            sine.sin(f64::from(
                std::f32::consts::PI * current_step as f32 / distance as f32,
            )) * thickness,
        );
    (span_east, span_east * y_scale)
}

/// Runs both forks of a cave passage, the left one completely before the right
/// one's seed is drawn. Inside each fork the draws are pinned in argument
/// order: the fork's seed first, then its thickness.
#[allow(clippy::too_many_arguments)]
fn fork_cave_passage(
    target: ChunkPos,
    random: &mut Random,
    cursor: &RovingCursor,
    horizontal_multiplier: f64,
    vertical_multiplier: f64,
    current_step: i32,
    distance: i32,
    floor: f64,
    mask: &mut CarvingMask,
) {
    for turn in [-std::f32::consts::FRAC_PI_2, std::f32::consts::FRAC_PI_2] {
        bore_cave_passage(
            target,
            random.next_long(),
            cursor.east,
            cursor.up,
            cursor.south,
            horizontal_multiplier,
            vertical_multiplier,
            random.next_float() * 0.5 + 0.5,
            cursor.heading + turn,
            cursor.tilt / 3.0,
            current_step,
            distance,
            1.0,
            floor,
            mask,
        );
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn bore_cave_passage(
    target: ChunkPos,
    tunnel_seed: i64,
    start_east: f64,
    start_up: f64,
    start_south: f64,
    horizontal_multiplier: f64,
    vertical_multiplier: f64,
    thickness: f32,
    start_heading: f32,
    start_tilt: f32,
    step: i32,
    distance: i32,
    y_scale: f64,
    floor: f64,
    mask: &mut CarvingMask,
) {
    let mut random = Random::legacy(tunnel_seed);
    // Draw order matters: the fork step first, then the steepness coin.
    let fork_at = random.next_int_bounded(distance / 2) + distance / 4;
    let steep = random.next_int_bounded(6) == 0;
    let tuning = DriftTuning {
        tilt_droop: if steep { 0.92 } else { 0.7 },
        sway_coupling: 0.1,
        tilt_relax: 0.9,
        heading_relax: 0.75,
    };
    let mut cursor =
        RovingCursor::new(start_east, start_up, start_south, start_heading, start_tilt);
    for current_step in step..distance {
        let (span_east, span_up) =
            cave_passage_spans(mask.sine, current_step, distance, thickness, y_scale);
        cursor.glide(mask.sine, &mut random, tuning);
        if current_step == fork_at && thickness > 1.0 {
            fork_cave_passage(
                target,
                &mut random,
                &cursor,
                horizontal_multiplier,
                vertical_multiplier,
                current_step,
                distance,
                floor,
                mask,
            );
            return;
        }
        // Draw order matters: the carve gate draw comes after the glide's draws.
        if random.next_int_bounded(4) != 0 {
            if !passage_within_reach(
                target,
                cursor.east,
                cursor.south,
                current_step,
                distance,
                thickness,
            ) {
                return;
            }
            stamp_cave_pocket(
                target,
                cursor.east,
                cursor.up,
                cursor.south,
                span_east * horizontal_multiplier,
                span_up * vertical_multiplier,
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
        bore_canyon_passage(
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

/// The canyon's width profile over height: runs of equal width, re-rolled at
/// random slots. Draw order matters: the first slot takes no smoothness draw
/// (the re-roll check short-circuits there), and a re-roll draws two floats.
fn canyon_width_profile(random: &mut Random, smoothness: i32, height: i32) -> Vec<f32> {
    let mut profile = vec![0.0f32; usize::try_from(height).unwrap_or(0)];
    let mut running = 1.0;
    for (slot, cell) in profile.iter_mut().enumerate() {
        if slot == 0 || random.next_int_bounded(smoothness) == 0 {
            running = 1.0 + random.next_float() * random.next_float();
        }
        *cell = running * running;
    }
    profile
}

/// A canyon passage's spans at one step. Draw order matters, and both draws
/// happen here, before the glide's: the horizontal radius factor sample first,
/// then the vertical jitter float. The vertical span is taken from the ground
/// span before the factor is applied to it.
fn canyon_passage_spans(
    canyon: &Canyon,
    sine: Sine,
    random: &mut Random,
    current_step: i32,
    distance: i32,
    thickness: f32,
    y_scale: f64,
) -> (f64, f64) {
    let mut span_east = 1.5
        + f64::from(
            sine.sin(f64::from(
                current_step as f32 * std::f32::consts::PI / distance as f32,
            )) * thickness,
        );
    let mut span_up = span_east * y_scale;
    span_east *= f64::from(canyon.horizontal_radius_factor.sample(random));
    let centred = 1.0 - (0.5 - current_step as f32 / distance as f32).abs() * 2.0;
    let vertical_factor =
        canyon.vertical_radius_default_factor + canyon.vertical_radius_center_factor * centred;
    span_up *= f64::from(vertical_factor * (random.next_float() * (1.0 - 0.75) + 0.75));
    (span_east, span_up)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn bore_canyon_passage(
    canyon: &Canyon,
    settings: &CompiledNoiseSettings,
    target: ChunkPos,
    seed: i64,
    start_east: f64,
    start_up: f64,
    start_south: f64,
    thickness: f32,
    start_heading: f32,
    start_tilt: f32,
    distance: i32,
    y_scale: f64,
    mask: &mut CarvingMask,
) {
    let mut random = Random::legacy(seed);
    let profile = canyon_width_profile(&mut random, canyon.width_smoothness, settings.height());
    let tuning = DriftTuning {
        tilt_droop: 0.7,
        sway_coupling: 0.05,
        tilt_relax: 0.8,
        heading_relax: 0.5,
    };
    let mut cursor =
        RovingCursor::new(start_east, start_up, start_south, start_heading, start_tilt);
    for current_step in 0..distance {
        let (span_east, span_up) = canyon_passage_spans(
            canyon,
            mask.sine,
            &mut random,
            current_step,
            distance,
            thickness,
            y_scale,
        );
        cursor.glide(mask.sine, &mut random, tuning);
        // Draw order matters: the gate draw comes after the spans' and the
        // glide's draws.
        if random.next_int_bounded(4) != 0 {
            if !passage_within_reach(
                target,
                cursor.east,
                cursor.south,
                current_step,
                distance,
                thickness,
            ) {
                return;
            }
            stamp_canyon_cut(
                target,
                cursor.east,
                cursor.up,
                cursor.south,
                span_east,
                span_up,
                settings.min_y(),
                &profile,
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

fn stamp_cave_pocket(
    chunk: ChunkPos,
    x: f64,
    y: f64,
    z: f64,
    horizontal: f64,
    vertical: f64,
    floor: f64,
    mask: &mut CarvingMask,
) {
    stamp_ellipsoid_region(
        chunk,
        x,
        y,
        z,
        horizontal,
        vertical,
        mask,
        |side, up, along, _| up <= floor || side * side + up * up + along * along >= 1.0,
    );
}

#[allow(clippy::too_many_arguments)]
fn stamp_canyon_cut(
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
    stamp_ellipsoid_region(
        chunk,
        x,
        y,
        z,
        horizontal,
        vertical,
        mask,
        |side, up, along, block_y| {
            let index = usize::try_from(block_y - min_gen_y - 1).unwrap_or(0);
            (side * side + along * along) * f64::from(widths[index]) + up * up / 6.0 >= 1.0
        },
    );
}

/// The clamped cell span of one axis of an ellipsoid: the floored centre±radius
/// reach, measured from `base`, widened by the per-side trims and clamped to the
/// hard limits. The arithmetic (and its asymmetries between the low and high
/// side) is exactly the reach computation the stamp has always used.
fn axis_span(
    centre: f64,
    radius: f64,
    base: i32,
    low_trim: i32,
    high_trim: i32,
    clamp_lo: i32,
    clamp_hi: i32,
) -> (i32, i32) {
    let low_edge = (centre - radius).floor() as i32 - base - low_trim;
    let high_edge = (centre + radius).floor() as i32 - base + high_trim;
    (low_edge.max(clamp_lo), high_edge.min(clamp_hi))
}

/// The cell window an ellipsoid stamp may touch, or `None` when the ellipsoid's
/// centre is too far from the chunk for any of its cells to reach it.
#[derive(Debug, Clone, Copy)]
struct EllipsoidWindow {
    east: (i32, i32),
    up: (i32, i32),
    south: (i32, i32),
}

fn ellipsoid_window(
    chunk: ChunkPos,
    x: f64,
    y: f64,
    z: f64,
    horizontal: f64,
    vertical: f64,
    mask: &CarvingMask,
) -> Option<EllipsoidWindow> {
    let centre_east = f64::from(chunk.x * 16 + 8);
    let centre_south = f64::from(chunk.z * 16 + 8);
    let reach = 16.0 + horizontal * 2.0;
    if (x - centre_east).abs() > reach || (z - centre_south).abs() > reach {
        return None;
    }
    Some(EllipsoidWindow {
        east: axis_span(x, horizontal, chunk.x * 16, 1, 0, 0, 15),
        up: axis_span(y, vertical, 0, 1, 1, mask.min_y, mask.max_y),
        south: axis_span(z, horizontal, chunk.z * 16, 1, 0, 0, 15),
    })
}

/// Stamps one ellipsoid into the mask. Visit order is pinned: east cells from low
/// to high, then south cells from low to high, then height cells from high to low;
/// a column is only asked about its cells once its normalised ground offsets pass
/// the unit-circle test, and the caller's `skip` test decides per cell.
#[allow(clippy::too_many_arguments)]
fn stamp_ellipsoid_region(
    chunk: ChunkPos,
    x: f64,
    y: f64,
    z: f64,
    horizontal: f64,
    vertical: f64,
    mask: &mut CarvingMask,
    skip: impl Fn(f64, f64, f64, i32) -> bool,
) {
    let Some(window) = ellipsoid_window(chunk, x, y, z, horizontal, vertical, mask) else {
        return;
    };
    for east_cell in window.east.0..=window.east.1 {
        let world_east = chunk.x * 16 + east_cell;
        let off_east = (f64::from(world_east) + 0.5 - x) / horizontal;
        for south_cell in window.south.0..=window.south.1 {
            let world_south = chunk.z * 16 + south_cell;
            let off_south = (f64::from(world_south) + 0.5 - z) / horizontal;
            if off_east * off_east + off_south * off_south < 1.0 {
                for up_cell in ((window.up.0 + 1)..=window.up.1).rev() {
                    let off_up = (f64::from(up_cell) - 0.5 - y) / vertical;
                    if !skip(off_east, off_up, off_south, up_cell) {
                        mask.carve(
                            usize::try_from(east_cell).unwrap_or(0),
                            up_cell,
                            usize::try_from(south_cell).unwrap_or(0),
                        );
                    }
                }
            }
        }
    }
}

/// Whether a bore at this step can still come back within reach of the target
/// chunk in the steps it has left.
fn passage_within_reach(
    chunk: ChunkPos,
    east: f64,
    south: f64,
    current_step: i32,
    total_steps: i32,
    thickness: f32,
) -> bool {
    let east_offset = east - f64::from(chunk.x * 16 + 8);
    let south_offset = south - f64::from(chunk.z * 16 + 8);
    let steps_left = f64::from(total_steps - current_step);
    // The two constants are added one after the other in float arithmetic.
    let reach_radius = f64::from(thickness + 2.0 + 16.0);
    east_offset * east_offset + south_offset * south_offset - steps_left * steps_left
        <= reach_radius * reach_radius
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// The carved-cell count and a position-sensitive hash of a mask, in storage order.
    fn mask_fingerprint(mask: &CarvingMask) -> (usize, u64) {
        let mut carved = 0usize;
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for &bit in &mask.bits {
            if bit {
                carved += 1;
            }
            hash ^= u64::from(bit);
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        (carved, hash)
    }

    #[test]
    fn ellipsoid_visits_columns_in_axis_order_top_down() {
        // The mask only records final bits, so the visit order of the stamp is only
        // visible through the skip test: pin the sequence it is asked about. Draw-free,
        // but the visit order across the outer, middle and inner axes is pinned here.
        let mut mask = CarvingMask::new(0, 20);
        let seen: RefCell<Vec<(i32, i32, i32)>> = RefCell::new(Vec::new());
        stamp_ellipsoid_region(
            ChunkPos::new(0, 0),
            8.0,
            10.0,
            8.0,
            2.0,
            2.0,
            &mut mask,
            |side, up, along, block_y| {
                seen.borrow_mut()
                    .push(((side * 4.0) as i32, (along * 4.0) as i32, block_y));
                let _ = up;
                false
            },
        );
        // Columns whose normalised offsets pass the ellipse test, in visit order:
        // outer axis ascending, middle axis ascending, inner axis descending.
        let columns = [
            (-3, -1),
            (-3, 1),
            (-1, -3),
            (-1, -1),
            (-1, 1),
            (-1, 3),
            (1, -3),
            (1, -1),
            (1, 1),
            (1, 3),
            (3, -1),
            (3, 1),
        ];
        let mut expected = Vec::new();
        for &(side, along) in &columns {
            for block_y in (8..=13).rev() {
                expected.push((side, along, block_y));
            }
        }
        assert_eq!(*seen.borrow(), expected);

        // A centre far from the chunk stamps nothing and asks nothing.
        let mut far_mask = CarvingMask::new(0, 20);
        let far_seen: RefCell<Vec<(i32, i32, i32)>> = RefCell::new(Vec::new());
        stamp_ellipsoid_region(
            ChunkPos::new(0, 0),
            100.0,
            10.0,
            8.0,
            2.0,
            2.0,
            &mut far_mask,
            |side, _up, along, block_y| {
                far_seen
                    .borrow_mut()
                    .push(((side * 4.0) as i32, (along * 4.0) as i32, block_y));
                false
            },
        );
        assert!(far_seen.borrow().is_empty());
        assert_eq!(mask_fingerprint(&far_mask).0, 0);
    }

    #[test]
    fn cave_tunnel_mask_is_pinned() {
        // Pins the per-step draw sequence, the fork order (left fork fully before the
        // right one) and the carve order of one winding tunnel.
        let mut mask = CarvingMask::new(-8, 40);
        bore_cave_passage(
            ChunkPos::new(0, 0),
            4242,
            8.0,
            10.0,
            8.0,
            1.3,
            0.7,
            2.5,
            0.7,
            0.05,
            0,
            60,
            1.2,
            -0.5,
            &mut mask,
        );
        assert_eq!(mask_fingerprint(&mask), (647, 15_979_558_932_789_551_328));

        let mut mask = CarvingMask::new(-8, 40);
        bore_cave_passage(
            ChunkPos::new(0, 0),
            999,
            8.0,
            10.0,
            8.0,
            1.1,
            1.0,
            0.8,
            2.0,
            -0.04,
            0,
            40,
            1.0,
            0.0,
            &mut mask,
        );
        assert_eq!(mask_fingerprint(&mask), (53, 16_049_439_665_033_344_376));
    }

    #[test]
    fn cave_system_mask_is_pinned() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // Pins the per-cave draw order (position, radius factors, room gate, tunnel
        // settings and the tunnel seed draw) of a whole cave system.
        let generator = crate::density::NoiseGenerator::new(0, "minecraft:overworld").unwrap();
        let cave = Cave {
            probability: 1.0,
            y: HeightProvider {
                min: VerticalAnchor::Absolute(8),
                max: VerticalAnchor::Absolute(20),
            },
            count: IntProvider { min: 2, max: 3 },
            thickness: FloatProvider::Uniform(0.5, 2.0),
            weird_thickness_bias: true,
            room_vertical_radius_multiplier: FloatProvider::Uniform(1.0, 2.0),
            horizontal_radius_multiplier: FloatProvider::Uniform(0.8, 1.4),
            vertical_radius_multiplier: FloatProvider::Uniform(0.6, 1.2),
            start_vertical_radius_multiplier: FloatProvider::Uniform(0.5, 1.5),
            floor_level: FloatProvider::Constant(-0.5),
        };
        let mut mask = CarvingMask::new(-8, 40);
        let mut random = Random::legacy(777);
        cave.open_cave_systems(
            &mut random,
            ChunkPos::new(0, 0),
            ChunkPos::new(0, 0),
            generator.settings(),
            &mut mask,
        );
        assert_eq!(mask_fingerprint(&mask), (982, 17_171_444_669_986_016_997));
    }

    #[test]
    fn canyon_tunnel_mask_is_pinned() {
        plank_mojang::testing::install_templates().expect("official server jar");
        // Pins the width-profile draws, the per-step radius/rotation draws and the
        // carve order of one canyon passage.
        let generator = crate::density::NoiseGenerator::new(0, "minecraft:overworld").unwrap();
        let canyon = Canyon {
            probability: 1.0,
            y: HeightProvider {
                min: VerticalAnchor::Absolute(8),
                max: VerticalAnchor::Absolute(20),
            },
            vertical_rotation: FloatProvider::Constant(0.0),
            distance_factor: FloatProvider::Constant(1.0),
            thickness: FloatProvider::Uniform(1.0, 3.0),
            width_smoothness: 10,
            horizontal_radius_factor: FloatProvider::Uniform(0.5, 1.5),
            vertical_radius_default_factor: 1.0,
            vertical_radius_center_factor: 0.5,
            y_scale: FloatProvider::Constant(3.0),
        };
        let mut mask = CarvingMask::new(-8, 40);
        bore_canyon_passage(
            &canyon,
            generator.settings(),
            ChunkPos::new(0, 0),
            31337,
            8.0,
            10.0,
            8.0,
            2.0,
            0.9,
            0.03,
            50,
            3.0,
            &mut mask,
        );
        assert_eq!(mask_fingerprint(&mask), (635, 2_991_361_376_450_765_198));
    }
}
