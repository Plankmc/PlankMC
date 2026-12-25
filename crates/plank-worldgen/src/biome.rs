//! Vanilla 26.3 multi-noise biome-source presets.
//!
//! The extracted registry stores only a preset identifier. The ordered climate tuples are
//! bootstrap code in vanilla, so this module reproduces that bootstrap and resolves its biome
//! names through Plank's synchronized biome registry.
//!
//! [`BiomeSource`] is the biome source a noise generator samples: a multi-noise preset, one
//! fixed biome, or the end's island source.

use std::fmt;

use crate::biome_id;
use crate::climate::{ClimateError, Parameter, ParameterList, ParameterPoint, TargetPoint};
use crate::density::{ClimateColumn, DensityPos, NoiseRouter};
use plank_world::Chunk;

type Entry = (ParameterPoint, &'static str);

/// Failure to construct a built-in multi-noise preset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BiomeSourceError {
    /// The extracted registry named an unsupported preset.
    UnknownPreset(String),
    /// A bootstrap biome is absent from the synchronized registry.
    MissingBiome(&'static str),
    /// The bootstrap unexpectedly produced no entries.
    EmptyParameters,
    /// A fixed biome source named a biome absent from the synchronized registry.
    UnknownBiome(String),
}

impl fmt::Display for BiomeSourceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPreset(preset) => {
                write!(formatter, "unknown multi-noise preset: {preset}")
            }
            Self::MissingBiome(biome) => write!(formatter, "missing biome registry entry: {biome}"),
            Self::EmptyParameters => formatter.write_str("multi-noise preset has no parameters"),
            Self::UnknownBiome(biome) => write!(formatter, "unknown biome: {biome}"),
        }
    }
}

impl std::error::Error for BiomeSourceError {}

impl From<ClimateError> for BiomeSourceError {
    fn from(_: ClimateError) -> Self {
        Self::EmptyParameters
    }
}

/// An ordered built-in multi-noise parameter list.
#[derive(Debug, Clone)]
pub struct MultiNoiseBiomeSource {
    parameters: ParameterList<u32>,
}

impl MultiNoiseBiomeSource {
    /// Builds `minecraft:overworld` or `minecraft:nether`.
    pub fn from_preset(preset: &str) -> Result<Self, BiomeSourceError> {
        let names = match preset {
            "overworld" | "minecraft:overworld" => OverworldBuilder::new().build(),
            "nether" | "minecraft:nether" => nether_entries(),
            _ => return Err(BiomeSourceError::UnknownPreset(preset.to_owned())),
        };
        let values = names
            .into_iter()
            .map(|(point, name)| {
                biome_id(name)
                    .map(|id| (point, id))
                    .ok_or(BiomeSourceError::MissingBiome(name))
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            parameters: ParameterList::new(values)?,
        })
    }

    /// A source over any parameter list.
    #[cfg(test)]
    pub(crate) fn of(values: Vec<(ParameterPoint, u32)>) -> Result<Self, BiomeSourceError> {
        Ok(Self {
            parameters: ParameterList::new(values)?,
        })
    }

    /// The distinct biomes in parameter order (`BiomeSource.possibleBiomes`).
    pub fn possible_biomes(&self) -> Vec<u32> {
        let mut seen = Vec::new();
        for (_, biome) in self.parameters.values() {
            if !seen.contains(biome) {
                seen.push(*biome);
            }
        }
        seen
    }

    /// The ordered bootstrap parameter list.
    pub const fn parameters(&self) -> &ParameterList<u32> {
        &self.parameters
    }

    /// Number of ordered bootstrap parameter points.
    pub fn parameter_count(&self) -> usize {
        self.parameters.values().len()
    }

    /// Selects the nearest biome registry id.
    pub fn find(&self, target: &TargetPoint) -> u32 {
        *self.parameters.find(target)
    }

    /// Selects with a chosen 26.3/26.4 distance rule, without the previous-result cache.
    pub fn find_with_distance_rule(&self, target: &TargetPoint, plus_one: bool) -> u32 {
        *self.parameters.find_with_distance_rule(target, plus_one)
    }

    /// Samples and selects one biome at quart coordinates.
    pub fn biome_at(
        &self,
        router: &NoiseRouter,
        quart_x: i32,
        quart_y: i32,
        quart_z: i32,
    ) -> Option<u32> {
        router
            .climate_target(quart_x, quart_y, quart_z)
            .map(|target| self.find(&target))
    }

    /// Fills every 4×4×4 biome cell in every section of `chunk`.
    ///
    /// One [`NoiseRouter::climate_sampler`] serves the whole chunk. The climate parts that do
    /// not depend on Y are sampled once per quart column
    /// ([`ClimateSampler::column`](crate::density::ClimateSampler::column)) and read at every
    /// quart Y
    /// ([`ClimateSampler::target_in_column`](crate::density::ClimateSampler::target_in_column));
    /// the cells get the same climate as [`MultiNoiseBiomeSource::biome_at`] gives them,
    /// searched in the same order.
    pub fn fill_chunk(&self, router: &NoiseRouter, chunk: &mut Chunk) {
        let chunk_pos = chunk.pos();
        let min_section_y = chunk.min_section_y();
        let section_count = chunk.sections().len();
        let climate = router.climate_sampler();
        let quart_x = |x: usize| chunk_pos.x * 4 + i32::try_from(x).unwrap_or(0);
        let quart_z = |z: usize| chunk_pos.z * 4 + i32::try_from(z).unwrap_or(0);
        let columns: [[Option<ClimateColumn>; 4]; 4] = std::array::from_fn(|x| {
            std::array::from_fn(|z| climate.column(quart_x(x), quart_z(z)))
        });
        for section_index in 0..section_count {
            let section_y = min_section_y + i32::try_from(section_index).unwrap_or(0);
            if let Some(section) = chunk.section_mut(section_index) {
                // Vanilla's order (x, then y, then z innermost): the climate search starts
                // from the previous result, so exact ties follow the fill order.
                for (x, columns_x) in columns.iter().enumerate() {
                    for y in 0..4 {
                        for (z, column) in columns_x.iter().enumerate() {
                            let quart_y = section_y * 4 + i32::try_from(y).unwrap_or(0);
                            let Some(column) = column else { continue };
                            if let Some(target) = climate.target_in_column(column, quart_y) {
                                section.set_biome(x, y, z, self.find(&target));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The five biomes of the end's biome source (`TheEndBiomeSource`), as network ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TheEndBiomeSource {
    /// `minecraft:the_end`, the central island.
    pub end: u32,
    /// `minecraft:end_highlands`.
    pub highlands: u32,
    /// `minecraft:end_midlands`.
    pub midlands: u32,
    /// `minecraft:small_end_islands`.
    pub islands: u32,
    /// `minecraft:end_barrens`.
    pub barrens: u32,
}

impl TheEndBiomeSource {
    /// Resolves the five biomes through the synchronized registry.
    pub fn new() -> Result<Self, BiomeSourceError> {
        let id = |name: &'static str| biome_id(name).ok_or(BiomeSourceError::MissingBiome(name));
        Ok(Self {
            end: id("minecraft:the_end")?,
            highlands: id("minecraft:end_highlands")?,
            midlands: id("minecraft:end_midlands")?,
            islands: id("minecraft:small_end_islands")?,
            barrens: id("minecraft:end_barrens")?,
        })
    }

    /// The biomes in vanilla's order (`collectPossibleBiomes`).
    pub const fn possible_biomes(&self) -> [u32; 5] {
        [
            self.end,
            self.highlands,
            self.midlands,
            self.islands,
            self.barrens,
        ]
    }

    /// The biome at quart coordinates: the central island within 64 chunks of the origin,
    /// otherwise a band of the router's `erosion` (the end islands density) sampled once per
    /// chunk, at the block `(chunk * 2 + 1) * 8` on each horizontal axis and the cell's Y.
    pub fn biome_at(&self, router: &NoiseRouter, quart_x: i32, quart_y: i32, quart_z: i32) -> u32 {
        let block_y = quart_y * 4;
        let chunk_x = (quart_x * 4) >> 4;
        let chunk_z = (quart_z * 4) >> 4;
        let (cx, cz) = (i64::from(chunk_x), i64::from(chunk_z));
        if cx * cx + cz * cz <= 4096 {
            return self.end;
        }
        let pos = DensityPos::new((chunk_x * 2 + 1) * 8, block_y, (chunk_z * 2 + 1) * 8);
        let height = f64::from(router.sample("erosion", pos).unwrap_or(0.0));
        self.band(height)
    }

    /// The biome of an `erosion` sample, as the band thresholds of [`Self::biome_at`].
    const fn band(&self, height: f64) -> u32 {
        if height > 0.25 {
            self.highlands
        } else if height >= -0.0625 {
            self.midlands
        } else if height < -0.21875 {
            self.islands
        } else {
            self.barrens
        }
    }

    /// Fills every biome cell of `chunk`.
    ///
    /// Outside the central disc the per-cell lookup samples `erosion` at the same
    /// chunk-derived X/Z for every cell of the chunk. When that output is the
    /// Y-independent end islands function (`NoiseRouter::erosion_is_end_islands`) the
    /// sample is identical at every Y, so one sample at Y 0 serves the whole fill; the
    /// stored-cells fill and the 26.4 upscale reach this fill too, so they reuse it the
    /// same way. Any other router keeps the per-cell path of [`Self::biome_at`]. The
    /// sample is local to this call: no state is shared across fills or workers.
    pub fn fill_chunk(&self, router: &NoiseRouter, chunk: &mut Chunk) {
        let pos = chunk.pos();
        let (cx, cz) = (i64::from(pos.x), i64::from(pos.z));
        let biome = if cx * cx + cz * cz <= 4096 {
            Some(self.end)
        } else if router.erosion_is_end_islands() {
            let pos = DensityPos::new((pos.x * 2 + 1) * 8, 0, (pos.z * 2 + 1) * 8);
            let height = f64::from(router.sample("erosion", pos).unwrap_or(0.0));
            Some(self.band(height))
        } else {
            None
        };
        match biome {
            Some(biome) => fill_uniform(chunk, biome),
            None => fill_cells(chunk, |x, y, z| Some(self.biome_at(router, x, y, z))),
        }
    }
}

/// The biome source of a noise generator (vanilla's `BiomeSource` subtypes that the built-in
/// world presets use).
#[derive(Debug, Clone)]
pub enum BiomeSource {
    /// A multi-noise preset (`minecraft:overworld` or `minecraft:nether`): the climate
    /// router outputs select the nearest parameter point.
    MultiNoise(MultiNoiseBiomeSource),
    /// One biome everywhere (`minecraft:fixed`), as a network id.
    Fixed(u32),
    /// The end's island biomes (`minecraft:the_end`).
    TheEnd(TheEndBiomeSource),
}

impl BiomeSource {
    /// The multi-noise source of `preset` (`overworld` or `nether`, with or without the
    /// `minecraft:` namespace).
    pub fn multi_noise(preset: &str) -> Result<Self, BiomeSourceError> {
        MultiNoiseBiomeSource::from_preset(preset).map(Self::MultiNoise)
    }

    /// Whether both are multi-noise sources that hold the same parameter tables (clones
    /// of one source).
    pub fn shares_tables_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::MultiNoise(one), Self::MultiNoise(two)) => {
                one.parameters.shares_tables_with(&two.parameters)
            }
            _ => false,
        }
    }

    /// A fixed source of the biome named `biome` (`plains` or `minecraft:plains`).
    pub fn fixed(biome: &str) -> Result<Self, BiomeSourceError> {
        biome_id(biome)
            .map(Self::Fixed)
            .ok_or_else(|| BiomeSourceError::UnknownBiome(biome.to_owned()))
    }

    /// The end's biome source.
    pub fn the_end() -> Result<Self, BiomeSourceError> {
        TheEndBiomeSource::new().map(Self::TheEnd)
    }

    /// The distinct biomes the source can produce, in vanilla's order
    /// (`BiomeSource.possibleBiomes`). Decoration orders features by it.
    pub fn possible_biomes(&self) -> Vec<u32> {
        match self {
            Self::MultiNoise(source) => source.possible_biomes(),
            Self::Fixed(biome) => vec![*biome],
            Self::TheEnd(source) => source.possible_biomes().to_vec(),
        }
    }

    /// The noise biome at quart coordinates (`getNoiseBiome`); `None` only when a
    /// multi-noise source's router lacks a climate output.
    pub fn biome_at(
        &self,
        router: &NoiseRouter,
        quart_x: i32,
        quart_y: i32,
        quart_z: i32,
    ) -> Option<u32> {
        match self {
            Self::MultiNoise(source) => source.biome_at(router, quart_x, quart_y, quart_z),
            Self::Fixed(biome) => Some(*biome),
            Self::TheEnd(source) => Some(source.biome_at(router, quart_x, quart_y, quart_z)),
        }
    }

    /// Fills every 4×4×4 biome cell in every section of `chunk` (`fillBiomesFromNoise`).
    pub fn fill_chunk(&self, router: &NoiseRouter, chunk: &mut Chunk) {
        match self {
            Self::MultiNoise(source) => source.fill_chunk(router, chunk),
            Self::TheEnd(source) => source.fill_chunk(router, chunk),
            Self::Fixed(_) => fill_cells(chunk, |x, y, z| self.biome_at(router, x, y, z)),
        }
    }
}

/// Sets every biome cell of `chunk` to `biome`, in the order [`fill_cells`] visits them.
fn fill_uniform(chunk: &mut Chunk, biome: u32) {
    let section_count = chunk.sections().len();
    for section_index in 0..section_count {
        if let Some(section) = chunk.section_mut(section_index) {
            for x in 0..4 {
                for y in 0..4 {
                    for z in 0..4 {
                        section.set_biome(x, y, z, biome);
                    }
                }
            }
        }
    }
}

/// Sets each biome cell of `chunk` to `biome_at(quart_x, quart_y, quart_z)`, in vanilla's
/// order (x, then y, then z innermost).
fn fill_cells(chunk: &mut Chunk, biome_at: impl Fn(i32, i32, i32) -> Option<u32>) {
    let chunk_pos = chunk.pos();
    let min_section_y = chunk.min_section_y();
    let section_count = chunk.sections().len();
    for section_index in 0..section_count {
        let section_y = min_section_y + i32::try_from(section_index).unwrap_or(0);
        if let Some(section) = chunk.section_mut(section_index) {
            for x in 0..4 {
                for y in 0..4 {
                    for z in 0..4 {
                        let quart_x = chunk_pos.x * 4 + i32::try_from(x).unwrap_or(0);
                        let quart_y = section_y * 4 + i32::try_from(y).unwrap_or(0);
                        let quart_z = chunk_pos.z * 4 + i32::try_from(z).unwrap_or(0);
                        if let Some(biome) = biome_at(quart_x, quart_y, quart_z) {
                            section.set_biome(x, y, z, biome);
                        }
                    }
                }
            }
        }
    }
}

fn nether_entries() -> Vec<Entry> {
    let point = |temperature, humidity, offset, biome| {
        (
            ParameterPoint::new(
                Parameter::point(temperature),
                Parameter::point(humidity),
                Parameter::point(0.0),
                Parameter::point(0.0),
                Parameter::point(0.0),
                Parameter::point(0.0),
                offset,
            ),
            biome,
        )
    };
    vec![
        point(0.0, 0.0, 0.0, "minecraft:nether_wastes"),
        point(0.0, -0.5, 0.0, "minecraft:soul_sand_valley"),
        point(0.4, 0.0, 0.0, "minecraft:crimson_forest"),
        point(0.0, 0.5, 0.375, "minecraft:warped_forest"),
        point(-0.5, 0.0, 0.175, "minecraft:basalt_deltas"),
    ]
}

#[derive(Debug)]
struct OverworldBuilder {
    full: Parameter,
    temperatures: [Parameter; 5],
    humidities: [Parameter; 5],
    erosions: [Parameter; 7],
    mushroom: Parameter,
    deep_ocean: Parameter,
    ocean: Parameter,
    coast: Parameter,
    inland: Parameter,
    near_inland: Parameter,
    mid_inland: Parameter,
    far_inland: Parameter,
}

#[allow(
    clippy::items_after_statements,
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::unused_self,
    reason = "the bootstrap methods deliberately retain the fixed vanilla climate-axis shape"
)]
impl OverworldBuilder {
    fn new() -> Self {
        Self {
            full: Parameter::span(-1.0, 1.0),
            temperatures: [
                Parameter::span(-1.0, -0.45),
                Parameter::span(-0.45, -0.15),
                Parameter::span(-0.15, 0.2),
                Parameter::span(0.2, 0.55),
                Parameter::span(0.55, 1.0),
            ],
            humidities: [
                Parameter::span(-1.0, -0.35),
                Parameter::span(-0.35, -0.1),
                Parameter::span(-0.1, 0.1),
                Parameter::span(0.1, 0.3),
                Parameter::span(0.3, 1.0),
            ],
            erosions: [
                Parameter::span(-1.0, -0.78),
                Parameter::span(-0.78, -0.375),
                Parameter::span(-0.375, -0.2225),
                Parameter::span(-0.2225, 0.05),
                Parameter::span(0.05, 0.45),
                Parameter::span(0.45, 0.55),
                Parameter::span(0.55, 1.0),
            ],
            mushroom: Parameter::span(-1.2, -1.05),
            deep_ocean: Parameter::span(-1.05, -0.455),
            ocean: Parameter::span(-0.455, -0.19),
            coast: Parameter::span(-0.19, -0.11),
            inland: Parameter::span(-0.11, 0.55),
            near_inland: Parameter::span(-0.11, 0.03),
            mid_inland: Parameter::span(0.03, 0.3),
            far_inland: Parameter::span(0.3, 1.0),
        }
    }

    fn build(&self) -> Vec<Entry> {
        let mut entries = Vec::with_capacity(7_594);
        self.add_off_coast(&mut entries);
        self.add_inland(&mut entries);
        self.add_underground(&mut entries);
        entries
    }

    fn add_surface(
        &self,
        entries: &mut Vec<Entry>,
        temperature: Parameter,
        humidity: Parameter,
        continentalness: Parameter,
        erosion: Parameter,
        weirdness: Parameter,
        biome: &'static str,
    ) {
        for depth in [0.0, 1.0] {
            entries.push((
                ParameterPoint::new(
                    temperature,
                    humidity,
                    continentalness,
                    erosion,
                    Parameter::point(depth),
                    weirdness,
                    0.0,
                ),
                biome,
            ));
        }
    }

    fn add_underground_entry(
        &self,
        entries: &mut Vec<Entry>,
        temperature: Parameter,
        humidity: Parameter,
        continentalness: Parameter,
        erosion: Parameter,
        weirdness: Parameter,
        biome: &'static str,
    ) {
        entries.push((
            ParameterPoint::new(
                temperature,
                humidity,
                continentalness,
                erosion,
                Parameter::span(0.2, 0.9),
                weirdness,
                0.0,
            ),
            biome,
        ));
    }

    fn add_bottom(
        &self,
        entries: &mut Vec<Entry>,
        temperature: Parameter,
        humidity: Parameter,
        continentalness: Parameter,
        erosion: Parameter,
        weirdness: Parameter,
        biome: &'static str,
    ) {
        entries.push((
            ParameterPoint::new(
                temperature,
                humidity,
                continentalness,
                erosion,
                Parameter::point(1.1),
                weirdness,
                0.0,
            ),
            biome,
        ));
    }

    fn add_off_coast(&self, entries: &mut Vec<Entry>) {
        self.add_surface(
            entries,
            self.full,
            self.full,
            self.mushroom,
            self.full,
            self.full,
            "minecraft:mushroom_fields",
        );
        const OCEANS: [[&str; 5]; 2] = [
            [
                "minecraft:deep_frozen_ocean",
                "minecraft:deep_cold_ocean",
                "minecraft:deep_ocean",
                "minecraft:deep_lukewarm_ocean",
                "minecraft:warm_ocean",
            ],
            [
                "minecraft:frozen_ocean",
                "minecraft:cold_ocean",
                "minecraft:ocean",
                "minecraft:lukewarm_ocean",
                "minecraft:warm_ocean",
            ],
        ];
        for (index, temperature) in self.temperatures.iter().copied().enumerate() {
            self.add_surface(
                entries,
                temperature,
                self.full,
                self.deep_ocean,
                self.full,
                self.full,
                OCEANS[0][index],
            );
            self.add_surface(
                entries,
                temperature,
                self.full,
                self.ocean,
                self.full,
                self.full,
                OCEANS[1][index],
            );
        }
    }

    fn add_inland(&self, entries: &mut Vec<Entry>) {
        self.add_mid(entries, Parameter::span(-1.0, -0.933_333_34));
        self.add_high(entries, Parameter::span(-0.933_333_34, -0.766_666_7));
        self.add_peaks(entries, Parameter::span(-0.766_666_7, -0.566_666_66));
        self.add_high(entries, Parameter::span(-0.566_666_66, -0.4));
        self.add_mid(entries, Parameter::span(-0.4, -0.266_666_68));
        self.add_low(entries, Parameter::span(-0.266_666_68, -0.05));
        self.add_valleys(entries, Parameter::span(-0.05, 0.05));
        self.add_low(entries, Parameter::span(0.05, 0.266_666_68));
        self.add_mid(entries, Parameter::span(0.266_666_68, 0.4));
        self.add_high(entries, Parameter::span(0.4, 0.566_666_66));
        self.add_peaks(entries, Parameter::span(0.566_666_66, 0.766_666_7));
        self.add_high(entries, Parameter::span(0.766_666_7, 0.933_333_34));
        self.add_mid(entries, Parameter::span(0.933_333_34, 1.0));
    }

    fn add_peaks(&self, entries: &mut Vec<Entry>, weirdness: Parameter) {
        for temperature_index in 0..5 {
            for humidity_index in 0..5 {
                let temperature = self.temperatures[temperature_index];
                let humidity = self.humidities[humidity_index];
                let middle = self.pick_middle(temperature_index, humidity_index, weirdness);
                let hot =
                    self.pick_middle_or_badlands(temperature_index, humidity_index, weirdness);
                let hot_or_slope = self.pick_middle_or_badlands_or_slope(
                    temperature_index,
                    humidity_index,
                    weirdness,
                );
                let plateau = self.pick_plateau(temperature_index, humidity_index, weirdness);
                let shattered = self.pick_shattered(temperature_index, humidity_index, weirdness);
                let shattered_or_savanna = self.maybe_windswept_savanna(
                    temperature_index,
                    humidity_index,
                    weirdness,
                    shattered,
                );
                let peak = self.pick_peak(temperature_index, humidity_index, weirdness);
                let cases = [
                    (
                        Parameter::spanning(self.coast, self.far_inland),
                        self.erosions[0],
                        peak,
                    ),
                    (
                        Parameter::spanning(self.coast, self.near_inland),
                        self.erosions[1],
                        hot_or_slope,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[1],
                        peak,
                    ),
                    (
                        Parameter::spanning(self.coast, self.near_inland),
                        Parameter::spanning(self.erosions[2], self.erosions[3]),
                        middle,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[2],
                        plateau,
                    ),
                    (self.mid_inland, self.erosions[3], hot),
                    (self.far_inland, self.erosions[3], plateau),
                    (
                        Parameter::spanning(self.coast, self.far_inland),
                        self.erosions[4],
                        middle,
                    ),
                    (
                        Parameter::spanning(self.coast, self.near_inland),
                        self.erosions[5],
                        shattered_or_savanna,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[5],
                        shattered,
                    ),
                    (
                        Parameter::spanning(self.coast, self.far_inland),
                        self.erosions[6],
                        middle,
                    ),
                ];
                for (continentalness, erosion, biome) in cases {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        continentalness,
                        erosion,
                        weirdness,
                        biome,
                    );
                }
            }
        }
    }

    fn add_high(&self, entries: &mut Vec<Entry>, weirdness: Parameter) {
        for temperature_index in 0..5 {
            for humidity_index in 0..5 {
                let temperature = self.temperatures[temperature_index];
                let humidity = self.humidities[humidity_index];
                let middle = self.pick_middle(temperature_index, humidity_index, weirdness);
                let hot =
                    self.pick_middle_or_badlands(temperature_index, humidity_index, weirdness);
                let hot_or_slope = self.pick_middle_or_badlands_or_slope(
                    temperature_index,
                    humidity_index,
                    weirdness,
                );
                let plateau = self.pick_plateau(temperature_index, humidity_index, weirdness);
                let shattered = self.pick_shattered(temperature_index, humidity_index, weirdness);
                let middle_or_savanna = self.maybe_windswept_savanna(
                    temperature_index,
                    humidity_index,
                    weirdness,
                    middle,
                );
                let slope = self.pick_slope(temperature_index, humidity_index, weirdness);
                let peak = self.pick_peak(temperature_index, humidity_index, weirdness);
                let cases = [
                    (
                        self.coast,
                        Parameter::spanning(self.erosions[0], self.erosions[1]),
                        middle,
                    ),
                    (self.near_inland, self.erosions[0], slope),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[0],
                        peak,
                    ),
                    (self.near_inland, self.erosions[1], hot_or_slope),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[1],
                        slope,
                    ),
                    (
                        Parameter::spanning(self.coast, self.near_inland),
                        Parameter::spanning(self.erosions[2], self.erosions[3]),
                        middle,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[2],
                        plateau,
                    ),
                    (self.mid_inland, self.erosions[3], hot),
                    (self.far_inland, self.erosions[3], plateau),
                    (
                        Parameter::spanning(self.coast, self.far_inland),
                        self.erosions[4],
                        middle,
                    ),
                    (
                        Parameter::spanning(self.coast, self.near_inland),
                        self.erosions[5],
                        middle_or_savanna,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[5],
                        shattered,
                    ),
                    (
                        Parameter::spanning(self.coast, self.far_inland),
                        self.erosions[6],
                        middle,
                    ),
                ];
                for (continentalness, erosion, biome) in cases {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        continentalness,
                        erosion,
                        weirdness,
                        biome,
                    );
                }
            }
        }
    }

    fn add_mid(&self, entries: &mut Vec<Entry>, weirdness: Parameter) {
        self.add_surface(
            entries,
            self.full,
            self.full,
            self.coast,
            Parameter::spanning(self.erosions[0], self.erosions[2]),
            weirdness,
            "minecraft:stony_shore",
        );
        self.add_surface(
            entries,
            Parameter::spanning(self.temperatures[1], self.temperatures[2]),
            self.full,
            Parameter::spanning(self.near_inland, self.far_inland),
            self.erosions[6],
            weirdness,
            "minecraft:swamp",
        );
        self.add_surface(
            entries,
            Parameter::spanning(self.temperatures[3], self.temperatures[4]),
            self.full,
            Parameter::spanning(self.near_inland, self.far_inland),
            self.erosions[6],
            weirdness,
            "minecraft:mangrove_swamp",
        );
        for temperature_index in 0..5 {
            for humidity_index in 0..5 {
                let temperature = self.temperatures[temperature_index];
                let humidity = self.humidities[humidity_index];
                let middle = self.pick_middle(temperature_index, humidity_index, weirdness);
                let hot =
                    self.pick_middle_or_badlands(temperature_index, humidity_index, weirdness);
                let hot_or_slope = self.pick_middle_or_badlands_or_slope(
                    temperature_index,
                    humidity_index,
                    weirdness,
                );
                let shattered = self.pick_shattered(temperature_index, humidity_index, weirdness);
                let plateau = self.pick_plateau(temperature_index, humidity_index, weirdness);
                let beach = self.pick_beach(temperature_index);
                let middle_or_savanna = self.maybe_windswept_savanna(
                    temperature_index,
                    humidity_index,
                    weirdness,
                    middle,
                );
                let shattered_coast =
                    self.pick_shattered_coast(temperature_index, humidity_index, weirdness);
                let slope = self.pick_slope(temperature_index, humidity_index, weirdness);
                let cases = [
                    (
                        Parameter::spanning(self.near_inland, self.far_inland),
                        self.erosions[0],
                        slope,
                    ),
                    (
                        Parameter::spanning(self.near_inland, self.mid_inland),
                        self.erosions[1],
                        hot_or_slope,
                    ),
                    (
                        self.far_inland,
                        self.erosions[1],
                        if temperature_index == 0 {
                            slope
                        } else {
                            plateau
                        },
                    ),
                    (self.near_inland, self.erosions[2], middle),
                    (self.mid_inland, self.erosions[2], hot),
                    (self.far_inland, self.erosions[2], plateau),
                    (
                        Parameter::spanning(self.coast, self.near_inland),
                        self.erosions[3],
                        middle,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[3],
                        hot,
                    ),
                ];
                for (continentalness, erosion, biome) in cases {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        continentalness,
                        erosion,
                        weirdness,
                        biome,
                    );
                }
                if weirdness.max() < 0 {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        self.coast,
                        self.erosions[4],
                        weirdness,
                        beach,
                    );
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        Parameter::spanning(self.near_inland, self.far_inland),
                        self.erosions[4],
                        weirdness,
                        middle,
                    );
                } else {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        Parameter::spanning(self.coast, self.far_inland),
                        self.erosions[4],
                        weirdness,
                        middle,
                    );
                }
                self.add_surface(
                    entries,
                    temperature,
                    humidity,
                    self.coast,
                    self.erosions[5],
                    weirdness,
                    shattered_coast,
                );
                self.add_surface(
                    entries,
                    temperature,
                    humidity,
                    self.near_inland,
                    self.erosions[5],
                    weirdness,
                    middle_or_savanna,
                );
                self.add_surface(
                    entries,
                    temperature,
                    humidity,
                    Parameter::spanning(self.mid_inland, self.far_inland),
                    self.erosions[5],
                    weirdness,
                    shattered,
                );
                self.add_surface(
                    entries,
                    temperature,
                    humidity,
                    self.coast,
                    self.erosions[6],
                    weirdness,
                    if weirdness.max() < 0 { beach } else { middle },
                );
                if temperature_index == 0 {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        Parameter::spanning(self.near_inland, self.far_inland),
                        self.erosions[6],
                        weirdness,
                        middle,
                    );
                }
            }
        }
    }

    fn add_low(&self, entries: &mut Vec<Entry>, weirdness: Parameter) {
        self.add_surface(
            entries,
            self.full,
            self.full,
            self.coast,
            Parameter::spanning(self.erosions[0], self.erosions[2]),
            weirdness,
            "minecraft:stony_shore",
        );
        self.add_surface(
            entries,
            Parameter::spanning(self.temperatures[1], self.temperatures[2]),
            self.full,
            Parameter::spanning(self.near_inland, self.far_inland),
            self.erosions[6],
            weirdness,
            "minecraft:swamp",
        );
        self.add_surface(
            entries,
            Parameter::spanning(self.temperatures[3], self.temperatures[4]),
            self.full,
            Parameter::spanning(self.near_inland, self.far_inland),
            self.erosions[6],
            weirdness,
            "minecraft:mangrove_swamp",
        );
        for temperature_index in 0..5 {
            for humidity_index in 0..5 {
                let temperature = self.temperatures[temperature_index];
                let humidity = self.humidities[humidity_index];
                let middle = self.pick_middle(temperature_index, humidity_index, weirdness);
                let hot =
                    self.pick_middle_or_badlands(temperature_index, humidity_index, weirdness);
                let hot_or_slope = self.pick_middle_or_badlands_or_slope(
                    temperature_index,
                    humidity_index,
                    weirdness,
                );
                let beach = self.pick_beach(temperature_index);
                let middle_or_savanna = self.maybe_windswept_savanna(
                    temperature_index,
                    humidity_index,
                    weirdness,
                    middle,
                );
                let shattered_coast =
                    self.pick_shattered_coast(temperature_index, humidity_index, weirdness);
                let cases = [
                    (
                        self.near_inland,
                        Parameter::spanning(self.erosions[0], self.erosions[1]),
                        hot,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        Parameter::spanning(self.erosions[0], self.erosions[1]),
                        hot_or_slope,
                    ),
                    (
                        self.near_inland,
                        Parameter::spanning(self.erosions[2], self.erosions[3]),
                        middle,
                    ),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        Parameter::spanning(self.erosions[2], self.erosions[3]),
                        hot,
                    ),
                    (
                        self.coast,
                        Parameter::spanning(self.erosions[3], self.erosions[4]),
                        beach,
                    ),
                    (
                        Parameter::spanning(self.near_inland, self.far_inland),
                        self.erosions[4],
                        middle,
                    ),
                    (self.coast, self.erosions[5], shattered_coast),
                    (self.near_inland, self.erosions[5], middle_or_savanna),
                    (
                        Parameter::spanning(self.mid_inland, self.far_inland),
                        self.erosions[5],
                        middle,
                    ),
                    (self.coast, self.erosions[6], beach),
                ];
                for (continentalness, erosion, biome) in cases {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        continentalness,
                        erosion,
                        weirdness,
                        biome,
                    );
                }
                if temperature_index == 0 {
                    self.add_surface(
                        entries,
                        temperature,
                        humidity,
                        Parameter::spanning(self.near_inland, self.far_inland),
                        self.erosions[6],
                        weirdness,
                        middle,
                    );
                }
            }
        }
    }

    fn add_valleys(&self, entries: &mut Vec<Entry>, weirdness: Parameter) {
        let frozen = self.temperatures[0];
        let unfrozen = Parameter::spanning(self.temperatures[1], self.temperatures[4]);
        let coast_low = Parameter::spanning(self.erosions[0], self.erosions[1]);
        self.add_surface(
            entries,
            frozen,
            self.full,
            self.coast,
            coast_low,
            weirdness,
            if weirdness.max() < 0 {
                "minecraft:stony_shore"
            } else {
                "minecraft:frozen_river"
            },
        );
        self.add_surface(
            entries,
            unfrozen,
            self.full,
            self.coast,
            coast_low,
            weirdness,
            if weirdness.max() < 0 {
                "minecraft:stony_shore"
            } else {
                "minecraft:river"
            },
        );
        self.add_surface(
            entries,
            frozen,
            self.full,
            self.near_inland,
            coast_low,
            weirdness,
            "minecraft:frozen_river",
        );
        self.add_surface(
            entries,
            unfrozen,
            self.full,
            self.near_inland,
            coast_low,
            weirdness,
            "minecraft:river",
        );
        let inland = Parameter::spanning(self.coast, self.far_inland);
        let middle_erosion = Parameter::spanning(self.erosions[2], self.erosions[5]);
        self.add_surface(
            entries,
            frozen,
            self.full,
            inland,
            middle_erosion,
            weirdness,
            "minecraft:frozen_river",
        );
        self.add_surface(
            entries,
            unfrozen,
            self.full,
            inland,
            middle_erosion,
            weirdness,
            "minecraft:river",
        );
        self.add_surface(
            entries,
            frozen,
            self.full,
            self.coast,
            self.erosions[6],
            weirdness,
            "minecraft:frozen_river",
        );
        self.add_surface(
            entries,
            unfrozen,
            self.full,
            self.coast,
            self.erosions[6],
            weirdness,
            "minecraft:river",
        );
        self.add_surface(
            entries,
            Parameter::spanning(self.temperatures[1], self.temperatures[2]),
            self.full,
            Parameter::spanning(self.inland, self.far_inland),
            self.erosions[6],
            weirdness,
            "minecraft:swamp",
        );
        self.add_surface(
            entries,
            Parameter::spanning(self.temperatures[3], self.temperatures[4]),
            self.full,
            Parameter::spanning(self.inland, self.far_inland),
            self.erosions[6],
            weirdness,
            "minecraft:mangrove_swamp",
        );
        self.add_surface(
            entries,
            frozen,
            self.full,
            Parameter::spanning(self.inland, self.far_inland),
            self.erosions[6],
            weirdness,
            "minecraft:frozen_river",
        );
        for temperature_index in 0..5 {
            for humidity_index in 0..5 {
                self.add_surface(
                    entries,
                    self.temperatures[temperature_index],
                    self.humidities[humidity_index],
                    Parameter::spanning(self.mid_inland, self.far_inland),
                    Parameter::spanning(self.erosions[0], self.erosions[1]),
                    weirdness,
                    self.pick_middle_or_badlands(temperature_index, humidity_index, weirdness),
                );
            }
        }
    }

    fn add_underground(&self, entries: &mut Vec<Entry>) {
        // 26.4 caps the humidity of the dripstone and sulfur caves at 0.7 and adds the ice
        // caves under cold oceans; 26.3 keeps the full ranges and has no ice caves.
        let v26_4 = plank_data::game_data::current().at_least(plank_data::GameVersion::V26_4);
        let capped_humidity = if v26_4 {
            Parameter::span(-1.0, 0.7)
        } else {
            self.full
        };
        self.add_underground_entry(
            entries,
            self.full,
            capped_humidity,
            Parameter::span(0.8, 1.0),
            self.full,
            self.full,
            "minecraft:dripstone_caves",
        );
        self.add_underground_entry(
            entries,
            self.full,
            Parameter::span(0.7, 1.0),
            self.full,
            self.full,
            self.full,
            "minecraft:lush_caves",
        );
        self.add_underground_entry(
            entries,
            self.full,
            capped_humidity,
            Parameter::spanning(self.coast, self.inland),
            Parameter::spanning(self.erosions[5], self.erosions[6]),
            Parameter::span(-1.1, -0.85),
            "minecraft:sulfur_caves",
        );
        self.add_bottom(
            entries,
            self.full,
            self.full,
            self.full,
            Parameter::spanning(self.erosions[0], self.erosions[1]),
            self.full,
            "minecraft:deep_dark",
        );
        if v26_4 {
            self.add_underground_entry(
                entries,
                Parameter::span(-1.0, -0.8),
                Parameter::span(-1.0, 0.7),
                Parameter::spanning(self.deep_ocean, self.ocean),
                self.full,
                Parameter::span(0.5, 1.1),
                "minecraft:ice_caves",
            );
        }
    }

    fn pick_middle(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
    ) -> &'static str {
        const BASE: [[&str; 5]; 5] = [
            [
                "minecraft:snowy_plains",
                "minecraft:snowy_plains",
                "minecraft:snowy_plains",
                "minecraft:snowy_taiga",
                "minecraft:taiga",
            ],
            [
                "minecraft:plains",
                "minecraft:plains",
                "minecraft:forest",
                "minecraft:taiga",
                "minecraft:old_growth_spruce_taiga",
            ],
            [
                "minecraft:flower_forest",
                "minecraft:plains",
                "minecraft:forest",
                "minecraft:birch_forest",
                "minecraft:dark_forest",
            ],
            [
                "minecraft:savanna",
                "minecraft:savanna",
                "minecraft:forest",
                "minecraft:jungle",
                "minecraft:jungle",
            ],
            [
                "minecraft:desert",
                "minecraft:desert",
                "minecraft:desert",
                "minecraft:desert",
                "minecraft:desert",
            ],
        ];
        const VARIANT: [[Option<&str>; 5]; 5] = [
            [
                Some("minecraft:ice_spikes"),
                None,
                Some("minecraft:snowy_taiga"),
                None,
                None,
            ],
            [
                Some("minecraft:dappled_forest"),
                None,
                None,
                None,
                Some("minecraft:old_growth_pine_taiga"),
            ],
            [
                Some("minecraft:sunflower_plains"),
                None,
                None,
                Some("minecraft:old_growth_birch_forest"),
                None,
            ],
            [
                None,
                None,
                Some("minecraft:plains"),
                Some("minecraft:sparse_jungle"),
                Some("minecraft:bamboo_jungle"),
            ],
            [None, None, None, None, None],
        ];
        if weirdness.max() >= 0 {
            VARIANT[temperature][humidity].unwrap_or(BASE[temperature][humidity])
        } else {
            BASE[temperature][humidity]
        }
    }

    fn pick_middle_or_badlands(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
    ) -> &'static str {
        if temperature == 4 {
            self.pick_badlands(humidity, weirdness)
        } else {
            self.pick_middle(temperature, humidity, weirdness)
        }
    }

    fn pick_middle_or_badlands_or_slope(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
    ) -> &'static str {
        if temperature == 0 {
            self.pick_slope(temperature, humidity, weirdness)
        } else {
            self.pick_middle_or_badlands(temperature, humidity, weirdness)
        }
    }

    fn maybe_windswept_savanna(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
        underlying: &'static str,
    ) -> &'static str {
        if temperature > 1 && humidity < 4 && weirdness.max() >= 0 {
            "minecraft:windswept_savanna"
        } else {
            underlying
        }
    }

    fn pick_shattered_coast(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
    ) -> &'static str {
        let underlying = if weirdness.max() >= 0 {
            self.pick_middle(temperature, humidity, weirdness)
        } else {
            self.pick_beach(temperature)
        };
        self.maybe_windswept_savanna(temperature, humidity, weirdness, underlying)
    }

    const fn pick_beach(&self, temperature: usize) -> &'static str {
        match temperature {
            0 => "minecraft:snowy_beach",
            4 => "minecraft:desert",
            _ => "minecraft:beach",
        }
    }

    fn pick_badlands(&self, humidity: usize, weirdness: Parameter) -> &'static str {
        if humidity < 2 {
            if weirdness.max() < 0 {
                "minecraft:badlands"
            } else {
                "minecraft:eroded_badlands"
            }
        } else if humidity < 3 {
            "minecraft:badlands"
        } else {
            "minecraft:wooded_badlands"
        }
    }

    fn pick_plateau(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
    ) -> &'static str {
        const BASE: [[&str; 5]; 5] = [
            [
                "minecraft:snowy_plains",
                "minecraft:snowy_plains",
                "minecraft:snowy_plains",
                "minecraft:snowy_taiga",
                "minecraft:snowy_taiga",
            ],
            [
                "minecraft:meadow",
                "minecraft:meadow",
                "minecraft:forest",
                "minecraft:taiga",
                "minecraft:old_growth_spruce_taiga",
            ],
            [
                "minecraft:meadow",
                "minecraft:meadow",
                "minecraft:meadow",
                "minecraft:meadow",
                "minecraft:pale_garden",
            ],
            [
                "minecraft:savanna_plateau",
                "minecraft:savanna_plateau",
                "minecraft:forest",
                "minecraft:forest",
                "minecraft:jungle",
            ],
            [
                "minecraft:badlands",
                "minecraft:badlands",
                "minecraft:badlands",
                "minecraft:wooded_badlands",
                "minecraft:wooded_badlands",
            ],
        ];
        const VARIANT: [[Option<&str>; 5]; 5] = [
            [Some("minecraft:ice_spikes"), None, None, None, None],
            [
                Some("minecraft:cherry_grove"),
                None,
                Some("minecraft:meadow"),
                Some("minecraft:meadow"),
                Some("minecraft:old_growth_pine_taiga"),
            ],
            [
                Some("minecraft:cherry_grove"),
                Some("minecraft:cherry_grove"),
                Some("minecraft:forest"),
                Some("minecraft:birch_forest"),
                None,
            ],
            [None, None, None, None, None],
            [
                Some("minecraft:eroded_badlands"),
                Some("minecraft:eroded_badlands"),
                None,
                None,
                None,
            ],
        ];
        if weirdness.max() >= 0 {
            VARIANT[temperature][humidity].unwrap_or(BASE[temperature][humidity])
        } else {
            BASE[temperature][humidity]
        }
    }

    fn pick_peak(&self, temperature: usize, humidity: usize, weirdness: Parameter) -> &'static str {
        if temperature <= 2 {
            if weirdness.max() < 0 {
                "minecraft:jagged_peaks"
            } else {
                "minecraft:frozen_peaks"
            }
        } else if temperature == 3 {
            "minecraft:stony_peaks"
        } else {
            self.pick_badlands(humidity, weirdness)
        }
    }

    fn pick_slope(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
    ) -> &'static str {
        if temperature >= 3 {
            self.pick_plateau(temperature, humidity, weirdness)
        } else if humidity <= 1 {
            "minecraft:snowy_slopes"
        } else {
            "minecraft:grove"
        }
    }

    fn pick_shattered(
        &self,
        temperature: usize,
        humidity: usize,
        weirdness: Parameter,
    ) -> &'static str {
        const SHATTERED: [[Option<&str>; 5]; 5] = [
            [
                Some("minecraft:windswept_gravelly_hills"),
                Some("minecraft:windswept_gravelly_hills"),
                Some("minecraft:windswept_hills"),
                Some("minecraft:windswept_forest"),
                Some("minecraft:windswept_forest"),
            ],
            [
                Some("minecraft:windswept_gravelly_hills"),
                Some("minecraft:windswept_gravelly_hills"),
                Some("minecraft:windswept_hills"),
                Some("minecraft:windswept_forest"),
                Some("minecraft:windswept_forest"),
            ],
            [
                Some("minecraft:windswept_hills"),
                Some("minecraft:windswept_hills"),
                Some("minecraft:windswept_hills"),
                Some("minecraft:windswept_forest"),
                Some("minecraft:windswept_forest"),
            ],
            [None, None, None, None, None],
            [None, None, None, None, None],
        ];
        SHATTERED[temperature][humidity]
            .unwrap_or_else(|| self.pick_middle(temperature, humidity, weirdness))
    }
}
