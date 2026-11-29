//! # plank-worldgen
//!
//! **Layer:** adapter (implements the `ChunkGenerator` port).
//!
//! These generators exist ([`debug::DebugGenerator`] is the debug world's block-state grid):
//!
//! * [`FlatGenerator`]: superflat terrain built from the world's stored flat settings
//!   ([`FlatGenerator::from_settings`]). It reproduces vanilla's layers and biome exactly, so
//!   its chunks may be saved (D10).
//! * [`EmptyGenerator`]: air everywhere, for worlds whose stored generator Plank cannot run
//!   (other noise settings, or flat settings naming an unknown block). Its chunks are served but never
//!   saved, so the world on disk is never filled with terrain its own generator would not
//!   have made.
//!
//! [`pipeline::NoiseChunkGenerator`] is vanilla's noise generator for a
//! [`pipeline::GeneratorSpec`]: noise settings, a [`biome::BiomeSource`] (multi-noise, fixed
//! or the end's) and the level's dimension type. [`pipeline::OverworldGenerator`] builds the
//! vanilla overworld (`minecraft:overworld` noise settings) bit for bit from the world seed:
//! biomes, terrain, surfaces, carvers and biome decoration (M12). Structures (the
//! [`structure`] module) are complete for the overworld: with
//! [`pipeline::NoiseChunkGenerator::with_structures`] the generator beards the
//! terrain, places starts and pieces during decoration, stores the entities they spawn and
//! writes each chunk's `structures` compound. The nether and end structures are not ported.
//!
//! # Light (M8 D34)
//!
//! The server lights every chunk that has no trusted light with its own light engine once the
//! chunk is loaded, from scratch: whatever light a generator puts into a chunk is discarded.
//! A generator built with `unlit()` therefore returns chunks without light (every light
//! section `Null`), which is what the server should use. By default generators still fill
//! Plank's simple light ([`Chunk::fill_simple_light`]), exact for flat terrain of opaque
//! blocks; tools that compare generated chunks with Paper's without running the engine (the
//! world lab, golden tests) keep it as their oracle.

#![forbid(unsafe_code)]

use std::fmt;

use plank_data::dimension::{DimensionType, dimension_type};
use plank_data::{blocks, registry};
use plank_ports::{ChunkGenerator, FlatSettings};
use plank_types::ChunkPos;
use plank_world::{Chunk, HeightmapKind};

pub mod biome;
pub mod carver;
pub mod climate;
pub mod debug;
pub mod density;
pub mod feature;
pub mod live;
pub mod material;
pub mod noise;
pub mod pipeline;
pub mod random;
pub mod region;
pub mod spawn;
pub mod structure;

/// The biome registry generated chunks take their biome ids from.
const BIOME_REGISTRY: &str = "minecraft:worldgen/biome";

/// The biome vanilla falls back to when the stored flat biome is unknown.
const PLAINS: &str = "minecraft:plains";

/// Sea level of every vanilla flat world (`FlatLevelSource#getSeaLevel`).
const FLAT_SEA_LEVEL: i32 = -63;

/// The network id of `minecraft:plains`, the biome vanilla substitutes for unknown biomes and
/// the one [`EmptyGenerator`] stand-ins use.
///
/// Returns 0 only if the generated registry data lacks plains, which the data build rules out.
pub fn plains_biome_id() -> u32 {
    biome_id(PLAINS).unwrap_or_default()
}

/// The network id of a biome in the synced biome registry, by identifier (`plains` and
/// `minecraft:plains` are the same biome).
pub fn biome_id(name: &str) -> Option<u32> {
    registry::synced_registry(BIOME_REGISTRY).and_then(|r| r.id_of(&normalize_id(name)))
}

/// Applies vanilla's identifier default: a name without a namespace (or with an empty one)
/// lives in `minecraft`, as `ResourceLocation` parsing does for registry codecs.
fn normalize_id(name: &str) -> String {
    match name.split_once(':') {
        Some(("", path)) => format!("minecraft:{path}"),
        Some(_) => name.to_owned(),
        None => format!("minecraft:{name}"),
    }
}

/// A layer of a flat world: a block state repeated `height` times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlatLayer {
    /// Block state id.
    pub state: u16,
    /// Number of blocks.
    pub height: u32,
}

/// Why stored flat settings cannot be turned into a [`FlatGenerator`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatSettingsError {
    /// A layer names a block that does not exist in 26.3. Vanilla refuses to load such a
    /// world; Plank serves it with an [`EmptyGenerator`] instead and never generates
    /// replacement terrain (§5).
    UnknownBlock(String),
}

impl fmt::Display for FlatSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBlock(block) => {
                write!(f, "the stored flat settings use an unknown block '{block}'")
            }
        }
    }
}

impl std::error::Error for FlatSettingsError {}

/// A stored flat setting that [`FlatGenerator`] accepts but does not reproduce.
///
/// The generator still builds the layers and biome; the caller logs each warning once at
/// startup so the operator knows generated chunks lack that content (§5, C3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlatWarning {
    /// The stored biome is unknown; plains is used, as vanilla does (`Unknown biome,
    /// defaulting to plains`).
    UnknownBiome(String),
    /// `features` is on: biome decoration (trees, ores, flowers) is not generated.
    FeaturesIgnored,
    /// `lakes` is on: the lava lakes vanilla adds are not generated.
    LakesIgnored,
    /// `generate_structures` is on and the structure overrides are not an explicit empty
    /// list: structures are not generated.
    StructuresIgnored,
}

impl FlatWarning {
    /// The name of the ignored generation feature, for the startup warning `The stored flat
    /// settings enable {x}; ...`; `None` for [`FlatWarning::UnknownBiome`], which is not a
    /// feature but a substitution.
    pub fn feature_name(&self) -> Option<&'static str> {
        match self {
            Self::UnknownBiome(_) => None,
            Self::FeaturesIgnored => Some("features"),
            Self::LakesIgnored => Some("lakes"),
            Self::StructuresIgnored => Some("structures"),
        }
    }
}

impl fmt::Display for FlatWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownBiome(biome) => {
                write!(
                    f,
                    "Unknown biome '{biome}' in the stored flat settings, defaulting to plains"
                )
            }
            Self::FeaturesIgnored | Self::LakesIgnored | Self::StructuresIgnored => write!(
                f,
                "The stored flat settings enable {}; Plank generates layers and biome only \
                 (generated chunks will not contain them)",
                self.feature_name().unwrap_or_default()
            ),
        }
    }
}

/// Superflat terrain: horizontal layers from the bottom of the world, one biome everywhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlatGenerator {
    layers: Vec<FlatLayer>,
    biome: u32,
    /// Fill simple light into generated chunks (see the crate documentation).
    simple_light: bool,
}

impl FlatGenerator {
    /// Builds a generator from layers (bottom first) and a biome network id.
    pub fn new(layers: Vec<FlatLayer>, biome: u32) -> Self {
        Self {
            layers,
            biome,
            simple_light: true,
        }
    }

    /// The same generator returning unlit chunks, for a server that lights them itself.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }

    /// Builds the generator a world's stored flat settings describe, for `dimension`.
    ///
    /// * Each layer uses its block's default state (`FlatLayerInfo#getBlockState`); a block
    ///   name without a namespace means `minecraft`. An unknown block is an error: vanilla
    ///   fails to load such a world, and Plank must not invent terrain for it.
    /// * Layers above the top of the dimension are clipped (`FlatLevelSource` builds only
    ///   `min(height, layers)` rows), so the stored total may exceed 384.
    /// * An unknown biome becomes plains with a warning, as in vanilla.
    /// * Features, lakes and structures are reported as warnings and not generated.
    pub fn from_settings(
        settings: &FlatSettings,
        dimension: &'static DimensionType,
    ) -> Result<(Self, Vec<FlatWarning>), FlatSettingsError> {
        let mut remaining = u32::try_from(dimension.height).unwrap_or_default();
        let mut layers = Vec::with_capacity(settings.layers.len());
        for spec in &settings.layers {
            // Resolve every block, clipped or not: vanilla's codec rejects an unknown block
            // anywhere in the list.
            let state = blocks::default_state(&normalize_id(&spec.block))
                .ok_or_else(|| FlatSettingsError::UnknownBlock(spec.block.clone()))?;
            let height = spec.height.min(remaining);
            remaining -= height;
            if height > 0 {
                layers.push(FlatLayer { state, height });
            }
        }

        let mut warnings = Vec::new();
        let biome = biome_id(&settings.biome).unwrap_or_else(|| {
            warnings.push(FlatWarning::UnknownBiome(settings.biome.clone()));
            plains_biome_id()
        });
        if settings.features {
            warnings.push(FlatWarning::FeaturesIgnored);
        }
        if settings.lakes {
            warnings.push(FlatWarning::LakesIgnored);
        }
        // An explicit empty override list means "no structure sets": nothing would generate.
        let no_structure_sets = settings
            .structure_overrides
            .as_ref()
            .is_some_and(Vec::is_empty);
        if settings.generate_structures && !no_structure_sets {
            warnings.push(FlatWarning::StructuresIgnored);
        }
        Ok((Self::new(layers, biome), warnings))
    }

    /// Vanilla's default superflat preset ("Classic Flat"): bedrock, 2 dirt, grass block,
    /// plains. Equal to [`FlatGenerator::from_settings`] on [`FlatSettings::classic`] for the
    /// overworld.
    pub fn classic() -> Self {
        let Some(overworld) = dimension_type("minecraft:overworld") else {
            panic!("generated data lacks the overworld dimension type");
        };
        match Self::from_settings(&FlatSettings::classic(), overworld) {
            Ok((generator, _)) => generator,
            Err(e) => panic!("generated data cannot build the classic flat preset: {e}"),
        }
    }

    /// The layers (bottom first) after clipping to the dimension the generator was built for.
    pub fn layers(&self) -> &[FlatLayer] {
        &self.layers
    }

    /// The biome network id of every generated chunk.
    pub fn biome(&self) -> u32 {
        self.biome
    }

    fn total_height(&self) -> i32 {
        i32::try_from(self.layers.iter().map(|l| u64::from(l.height)).sum::<u64>())
            .unwrap_or(i32::MAX)
    }
}

impl ChunkGenerator for FlatGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, self.biome);
        let top = dimension.min_y.saturating_add(dimension.height);
        let mut y = dimension.min_y;
        'layers: for layer in &self.layers {
            for _ in 0..layer.height {
                // Clip again here: the generator may serve a lower dimension than the one it
                // was built for.
                if y >= top {
                    break 'layers;
                }
                // Air layers are already air (vanilla places them too, via `FillLayerFeature`).
                if !blocks::is_air(layer.state) {
                    for z in 0..16 {
                        for x in 0..16 {
                            chunk.set_block(x, y, z, layer.state);
                        }
                    }
                }
                y += 1;
            }
        }
        // `set_block` already maintains the FINAL heightmaps; priming states the vanilla
        // values outright, as a generated chunk must carry them (R16, R26).
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        if self.simple_light {
            chunk.fill_simple_light(dimension.has_skylight);
        }
        chunk
    }

    fn is_flat(&self) -> bool {
        true
    }

    fn sea_level(&self) -> i32 {
        FLAT_SEA_LEVEL
    }

    fn spawn_height(&self, dimension: &'static DimensionType) -> i32 {
        // `FlatLevelSource#getSpawnHeight`: min_y + min(height, layer rows).
        dimension.min_y + self.total_height().min(dimension.height)
    }

    /// Flat terrain is reproducible from the stored settings, so its chunks may be saved.
    /// This is the C3 hook: a later policy may return `false` while features, lakes or
    /// structures are enabled.
    fn persistent(&self) -> bool {
        true
    }
}

/// A stand-in generator that produces air-only chunks that must never be saved.
///
/// Used when the world's stored generator cannot run in Plank (noise worlds until M12, or flat
/// settings with an unknown block). Chunks on disk are served normally; chunks missing from
/// disk are served empty and marked volatile by the application (R78).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmptyGenerator {
    is_flat: bool,
    sea_level: i32,
    biome: u32,
    /// Fill simple light into generated chunks (see the crate documentation).
    simple_light: bool,
}

impl EmptyGenerator {
    /// A generator reporting `is_flat` and `sea_level` to clients (so the sky renders as the
    /// stored generator would) and filling chunks with `biome` (a network id).
    pub fn new(is_flat: bool, sea_level: i32, biome: u32) -> Self {
        Self {
            is_flat,
            sea_level,
            biome,
            simple_light: true,
        }
    }

    /// The same generator returning unlit chunks, for a server that lights them itself.
    #[must_use]
    pub fn unlit(mut self) -> Self {
        self.simple_light = false;
        self
    }
}

impl ChunkGenerator for EmptyGenerator {
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk {
        let mut chunk = Chunk::empty(pos, dimension, self.biome);
        chunk.prime_heightmaps(&HeightmapKind::FINAL);
        if self.simple_light {
            chunk.fill_simple_light(dimension.has_skylight);
        }
        chunk
    }

    fn is_flat(&self) -> bool {
        self.is_flat
    }

    fn sea_level(&self) -> i32 {
        self.sea_level
    }

    /// There is no terrain: the spawn stands on the world floor, as vanilla's flat source
    /// computes for zero layers.
    fn spawn_height(&self, dimension: &'static DimensionType) -> i32 {
        dimension.min_y
    }

    /// Never: the content is not what the world's own generator would make (D10).
    fn persistent(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_ports::FlatLayerSpec;
    use plank_world::{LightNibble, LightOrigin};

    fn overworld() -> &'static DimensionType {
        dimension_type("minecraft:overworld").unwrap()
    }

    fn name_at(chunk: &Chunk, y: i32) -> &'static str {
        blocks::block_of_state(chunk.block(0, y, 0)).unwrap().name
    }

    #[test]
    fn classic_flat_layers() {
        let overworld = overworld();
        let generator = FlatGenerator::classic();
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld);
        assert_eq!(name_at(&chunk, -64), "minecraft:bedrock");
        assert_eq!(name_at(&chunk, -63), "minecraft:dirt");
        assert_eq!(name_at(&chunk, -62), "minecraft:dirt");
        assert_eq!(name_at(&chunk, -61), "minecraft:grass_block");
        assert_eq!(name_at(&chunk, -60), "minecraft:air");
        assert_eq!(chunk.sections()[0].non_air_count(), 4 * 256);
        assert_eq!(generator.spawn_height(overworld), -60);
        assert_eq!(generator.sea_level(), -63);
        assert!(generator.is_flat());
        assert!(generator.persistent());
    }

    #[test]
    fn from_classic_settings_equals_classic() {
        let (generator, warnings) =
            FlatGenerator::from_settings(&FlatSettings::classic(), overworld()).unwrap();
        assert_eq!(generator, FlatGenerator::classic());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(generator.biome(), plains_biome_id());
        assert_eq!(generator.layers().len(), 3);
    }

    #[test]
    fn unknown_block_is_an_error() {
        let mut settings = FlatSettings::classic();
        settings.layers.push(FlatLayerSpec::new("unknown:block", 2));
        assert_eq!(
            FlatGenerator::from_settings(&settings, overworld()),
            Err(FlatSettingsError::UnknownBlock("unknown:block".to_owned()))
        );
    }

    #[test]
    fn unknown_block_above_the_top_is_still_an_error() {
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("minecraft:stone", 384),
                FlatLayerSpec::new("minecraft:no_such_block", 1),
            ],
            ..FlatSettings::classic()
        };
        assert!(matches!(
            FlatGenerator::from_settings(&settings, overworld()),
            Err(FlatSettingsError::UnknownBlock(b)) if b == "minecraft:no_such_block"
        ));
    }

    #[test]
    fn names_without_namespace_mean_minecraft() {
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("stone", 2),
                FlatLayerSpec::new(":dirt", 1),
            ],
            biome: "desert".to_owned(),
            ..FlatSettings::classic()
        };
        let (generator, warnings) = FlatGenerator::from_settings(&settings, overworld()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(generator.biome(), biome_id("minecraft:desert").unwrap());
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld());
        assert_eq!(name_at(&chunk, -64), "minecraft:stone");
        assert_eq!(name_at(&chunk, -62), "minecraft:dirt");
    }

    #[test]
    fn unknown_biome_becomes_plains_with_a_warning() {
        let settings = FlatSettings {
            biome: "minecraft:not_a_biome".to_owned(),
            ..FlatSettings::classic()
        };
        let (generator, warnings) = FlatGenerator::from_settings(&settings, overworld()).unwrap();
        assert_eq!(generator.biome(), plains_biome_id());
        assert_eq!(
            warnings,
            [FlatWarning::UnknownBiome(
                "minecraft:not_a_biome".to_owned()
            )]
        );
        assert_eq!(warnings[0].feature_name(), None);
        assert!(warnings[0].to_string().contains("defaulting to plains"));
    }

    #[test]
    fn layers_are_clipped_at_the_top_of_the_world() {
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("minecraft:bedrock", 1),
                FlatLayerSpec::new("minecraft:stone", 382),
                FlatLayerSpec::new("minecraft:dirt", 10),
                FlatLayerSpec::new("minecraft:glass", 5),
            ],
            ..FlatSettings::classic()
        };
        let overworld = overworld();
        let (generator, _) = FlatGenerator::from_settings(&settings, overworld).unwrap();
        let heights: Vec<u32> = generator.layers().iter().map(|l| l.height).collect();
        assert_eq!(heights, [1, 382, 1], "dirt clipped to 1, glass dropped");
        assert_eq!(heights.iter().sum::<u32>(), 384);
        assert_eq!(generator.spawn_height(overworld), 320);

        let chunk = generator.generate(ChunkPos::new(3, -7), overworld);
        assert_eq!(name_at(&chunk, -64), "minecraft:bedrock");
        assert_eq!(name_at(&chunk, 318), "minecraft:stone");
        assert_eq!(name_at(&chunk, 319), "minecraft:dirt");
        assert!(chunk.sections().iter().all(|s| s.non_air_count() == 4096));
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            assert!((0..256).all(|i| map.get(i) == 384), "{kind:?}");
        }
    }

    #[test]
    fn generate_clips_to_a_lower_dimension() {
        // Built for the overworld (384 rows) but asked for a 256-row dimension.
        let nether = dimension_type("minecraft:the_nether").unwrap();
        let generator = FlatGenerator::new(
            vec![FlatLayer {
                state: blocks::default_state("minecraft:stone").unwrap(),
                height: 384,
            }],
            plains_biome_id(),
        );
        let chunk = generator.generate(ChunkPos::new(0, 0), nether);
        let top = nether.min_y + nether.height - 1;
        assert_eq!(name_at(&chunk, top), "minecraft:stone");
        assert_eq!(generator.spawn_height(nether), nether.min_y + nether.height);
    }

    #[test]
    fn ignored_features_are_reported_in_order() {
        let settings = FlatSettings {
            features: true,
            lakes: true,
            generate_structures: true,
            ..FlatSettings::classic()
        };
        let (_, warnings) = FlatGenerator::from_settings(&settings, overworld()).unwrap();
        assert_eq!(
            warnings,
            [
                FlatWarning::FeaturesIgnored,
                FlatWarning::LakesIgnored,
                FlatWarning::StructuresIgnored
            ]
        );
        let names: Vec<_> = warnings
            .iter()
            .filter_map(FlatWarning::feature_name)
            .collect();
        assert_eq!(names, ["features", "lakes", "structures"]);
        assert_eq!(
            warnings[1].to_string(),
            "The stored flat settings enable lakes; Plank generates layers and biome only \
             (generated chunks will not contain them)"
        );
    }

    #[test]
    fn structures_warning_depends_on_the_overrides() {
        let warn = |generate_structures, structure_overrides| {
            let settings = FlatSettings {
                generate_structures,
                structure_overrides,
                ..FlatSettings::classic()
            };
            FlatGenerator::from_settings(&settings, overworld())
                .unwrap()
                .1
                .contains(&FlatWarning::StructuresIgnored)
        };
        assert!(!warn(false, None));
        assert!(!warn(false, Some(vec!["minecraft:villages".to_owned()])));
        assert!(warn(true, None), "None means every structure set");
        assert!(warn(true, Some(vec!["minecraft:villages".to_owned()])));
        assert!(
            !warn(true, Some(Vec::new())),
            "an explicit empty list generates nothing"
        );
    }

    #[test]
    fn air_layers_leave_a_gap() {
        let settings = FlatSettings {
            layers: vec![
                FlatLayerSpec::new("minecraft:bedrock", 1),
                FlatLayerSpec::new("minecraft:air", 3),
                FlatLayerSpec::new("minecraft:stone", 1),
            ],
            ..FlatSettings::classic()
        };
        let (generator, _) = FlatGenerator::from_settings(&settings, overworld()).unwrap();
        let chunk = generator.generate(ChunkPos::new(0, 0), overworld());
        assert_eq!(name_at(&chunk, -63), "minecraft:air");
        assert_eq!(name_at(&chunk, -60), "minecraft:stone");
        assert_eq!(generator.spawn_height(overworld()), -59);
    }

    #[test]
    fn empty_generator_serves_air_and_is_not_persistent() {
        let overworld = overworld();
        let generator = EmptyGenerator::new(true, -63, plains_biome_id());
        assert!(!generator.persistent());
        assert!(generator.is_flat());
        assert_eq!(generator.sea_level(), -63);
        assert_eq!(generator.spawn_height(overworld), -64);
        let noise = EmptyGenerator::new(false, 63, plains_biome_id());
        assert!(!noise.is_flat());
        assert_eq!(noise.sea_level(), 63);

        let chunk = generator.generate(ChunkPos::new(5, 9), overworld);
        assert_eq!(chunk.pos(), ChunkPos::new(5, 9));
        assert!(chunk.sections().iter().all(|s| s.non_air_count() == 0));
        assert!(!chunk.heightmaps_stale());
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            assert!((0..256).all(|i| map.get(i) == 0), "{kind:?}");
        }
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
        // No terrain, no light sources: nothing carries a lit layer except the open sky.
        assert!(
            chunk
                .light()
                .block()
                .iter()
                .all(|n| matches!(n, LightNibble::Null | LightNibble::Uninit))
        );
    }

    #[test]
    fn sky_light_above_the_surface() {
        let chunk = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld());
        // Light section 1 is the first world section (y -64..-49): surface at local y 4.
        let layer = chunk.light().sky()[1].layer().unwrap();
        assert_eq!(layer.get(0, 3, 0), 0);
        assert_eq!(layer.get(0, 4, 0), 15);
        assert_eq!(chunk.light().sky()[2].layer().unwrap().uniform(), Some(15));
        // Below the world: dark, sent as an "empty" section; block light is empty throughout.
        assert_eq!(chunk.light().sky()[0], LightNibble::Uninit);
        assert!(
            chunk.light().block()[..3]
                .iter()
                .all(|n| *n == LightNibble::Uninit)
        );
        assert_eq!(chunk.light().origin(), LightOrigin::Computed);
    }

    #[test]
    fn generated_chunks_carry_primed_final_heightmaps() {
        let chunk = FlatGenerator::classic().generate(ChunkPos::new(0, 0), overworld());
        assert!(!chunk.heightmaps_stale());
        let kinds: Vec<HeightmapKind> = chunk.heightmaps().iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, HeightmapKind::FINAL);
        for kind in HeightmapKind::FINAL {
            let map = chunk.heightmaps().get(kind).unwrap();
            // First free block above the grass at y = -61, counted from y = -64.
            assert!((0..256).all(|i| map.get(i) == 4), "{kind:?}");
            assert_eq!(map, &chunk.primed_heightmap(kind));
        }
        assert!(chunk.is_unsaved(), "generated content is new");
    }

    /// The light engine over a map of generated chunks: a chunk is offered once lit, or while
    /// it is being lit.
    struct LitSource<'a> {
        chunks: &'a mut std::collections::HashMap<ChunkPos, Chunk>,
        lit: &'a std::collections::HashSet<ChunkPos>,
        current: ChunkPos,
    }

    impl plank_world::light::LightChunks for LitSource<'_> {
        fn take_chunk(&mut self, pos: ChunkPos) -> Option<plank_world::light::AreaChunk> {
            if pos != self.current && !self.lit.contains(&pos) {
                return None;
            }
            let chunk = self.chunks.get_mut(&pos)?;
            Some(plank_world::light::AreaChunk::new(
                chunk.sections().to_vec(),
                chunk.take_light(),
            ))
        }

        fn put_chunk(&mut self, pos: ChunkPos, chunk: plank_world::light::AreaChunk) {
            if let Some(stored) = self.chunks.get_mut(&pos) {
                stored.put_light(chunk.light);
            }
        }
    }

    #[test]
    fn unlit_generators_return_chunks_without_light() {
        let flat = FlatGenerator::classic().unlit();
        assert_ne!(flat, FlatGenerator::classic());
        let empty = EmptyGenerator::new(true, -63, plains_biome_id()).unlit();
        for chunk in [
            flat.generate(ChunkPos::new(2, 3), overworld()),
            empty.generate(ChunkPos::new(2, 3), overworld()),
        ] {
            assert!(chunk.light().sky().iter().all(|n| *n == LightNibble::Null));
            assert!(
                chunk
                    .light()
                    .block()
                    .iter()
                    .all(|n| *n == LightNibble::Null)
            );
            assert_eq!(chunk.light().len(), 26);
        }
        // The blocks and heightmaps do not depend on the light choice.
        let lit = FlatGenerator::classic().generate(ChunkPos::new(2, 3), overworld());
        let unlit = flat.generate(ChunkPos::new(2, 3), overworld());
        assert_eq!(lit.sections(), unlit.sections());
        assert_eq!(lit.heightmaps(), unlit.heightmaps());
    }

    /// M8: the engine lights unlit classic flat chunks exactly like the simple light the
    /// generator used to give (which equals Paper's), centre chunk with every neighbour lit.
    #[test]
    fn flat_world_light_unchanged() {
        let dimension = overworld();
        let generator = FlatGenerator::classic().unlit();
        let mut chunks = std::collections::HashMap::new();
        let mut order = Vec::new();
        for z in -2..=2 {
            for x in -2..=2 {
                let pos = ChunkPos::new(x, z);
                chunks.insert(pos, generator.generate(pos, dimension));
                order.push(pos);
            }
        }
        // Light from the centre outwards, like a player's load order.
        order.sort_by_key(|p| (p.x * p.x + p.z * p.z, p.x, p.z));
        let mut engine = plank_world::light::LightEngine::new();
        let mut lit = std::collections::HashSet::new();
        for pos in order {
            let mut source = LitSource {
                chunks: &mut chunks,
                lit: &lit,
                current: pos,
            };
            let mut area = plank_world::light::LightArea::gather(&mut source, pos, dimension);
            engine.light_chunk(&mut area, &plank_world::light::VanillaLightTable);
            area.scatter(&mut source);
            lit.insert(pos);
        }
        let simple = FlatGenerator::classic().generate(ChunkPos::new(0, 0), dimension);
        for pos in [ChunkPos::new(0, 0), ChunkPos::new(1, -1)] {
            let engine_light = chunks[&pos].light();
            // Equal states and levels, nibble for nibble.
            assert_eq!(engine_light.sky(), simple.light().sky(), "sky of {pos:?}");
            assert_eq!(
                engine_light.block(),
                simple.light().block(),
                "block of {pos:?}"
            );
        }
    }
}
