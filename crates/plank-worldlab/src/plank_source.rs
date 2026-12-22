//! Plank's side: in-process generation with Plank's generator logic, and loading any
//! [`PlankSource`].
//!
//! In-process generation uses exactly what the server uses: `plank-worldgen`'s
//! [`FlatGenerator`] (classic preset unless `generator_settings` gives layers), the overworld
//! dimension type, light from Plank's engine (the generator returns unlit chunks; the square
//! plus one ring is lit like the server's lighting step, M8 D34) and the chunk's heightmaps
//! as Plank sends them. Light nibbles map like Plank's packet encoder: `Null` and `Hidden` →
//! `Null`, `Uninit` → `Empty`, `Init` → `Data`.
//!
//! `level_type = normal` uses the vanilla overworld generator (M12); structures follow `WorldSpec::structures`.
//!
//! Of the vanilla `generator-settings` JSON only `layers` (`block` = a block id, placed in its
//! default state; `height`) and `biome` (default `minecraft:plains`) are used: Plank's flat
//! generator places no features, lakes or structures.
//!
//! **Plank's own worlds.** [`plank_server_gen`] (`plank-gen --anvil`, `run --plank-anvil`)
//! starts the real server on a new world and stops it, then pregenerates the square around its
//! own centre with the server's pregeneration; the
//! world is then read like any [`PlankSource::AnvilWorld`] with the independent region reader.
//! With `write_trusted` (the server's default `[light] write-trusted`, D36) its light is
//! written in Starlight form and compared; without it Plank does not mark its computed light
//! as trusted, so that light reads as unknown (the D36 pin,
//! [`crate::known::WRITE_TRUSTED_DEFAULT`]).
//! Blocks, biomes and heightmaps compare as usual.
//!
//! **Owner: WP-B.**

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use plank_anvil::WorldPreset;
use plank_anvil::level::{parse_world_gen_settings, world_gen_settings_for_preset};
use plank_data::dimension::DimensionType;
use plank_data::dimension::dimension_type;
use plank_data::{blocks, registry};
use plank_ports::{ChunkGenerator, FlatSettings, LevelId};
use plank_types::{BlockPos, ChunkPos};
use plank_world::light::LightEngine;
use plank_world::{
    BitStorage, Chunk, ContainerKind, HeightmapKind, Heightmaps, LightNibble, Palette, Section,
};
use plank_worldgen::{FlatGenerator, FlatLayer};
use serde_json::Value;

use crate::anvil::full_identifier;
use crate::disk::{self, FULL};
use crate::dump;
use crate::model::{
    COLUMNS, ChunkCoord, ChunkLight, HeightmapType, LightState, NormalizedChunk, NormalizedSection,
    NormalizedWorld, Paletted, SECTION_BIOMES, SourceInfo, SourceKind, canonical_state_name,
};
use crate::settings::{LevelType, PlankSource, WorldSpec};

/// Label of Plank's side in reports.
pub const LABEL: &str = "plank";
/// The synced biome registry (network ids of biomes).
const BIOME_REGISTRY: &str = "minecraft:worldgen/biome";
/// Biome of a flat world without `biome` in its settings.
const DEFAULT_FLAT_BIOME: &str = "minecraft:plains";

/// `worldlab plank-gen`: generates the square of `dimension` in-process and writes a dump to
/// `out`.
pub fn plank_gen(spec: &WorldSpec, dimension: &str, out: &Path) -> Result<NormalizedWorld> {
    let world = generate_in_process(spec, dimension)?;
    dump::write(&world, Some(spec), out)
        .with_context(|| format!("writing the dump to {}", out.display()))?;
    Ok(world)
}

/// `worldlab plank-gen --anvil`: starts the real Plank server on a new world in
/// `out/world` (it creates the world, runs the spawn search and stops cleanly), then reopens
/// the world and pregenerates `spec`'s square of the level with the server's pregeneration
/// and returns the world folder (read later as [`PlankSource::AnvilWorld`]). `write_trusted`
/// sets `plank.toml`'s `[light] write-trusted` (pregeneration then lights the chunks and
/// writes their light in Starlight form, D36).
///
/// The square is pregenerated around its own centre, not around the spawn: since the spawn
/// search (M12) the spawn chunk is rarely (0, 0), so a square around the spawn would miss
/// part of the target.
///
/// The server creates the vanilla presets only, so `generator_settings` is refused.
pub fn plank_server_gen(
    spec: &WorldSpec,
    dimension: &str,
    out: &Path,
    write_trusted: bool,
) -> Result<std::path::PathBuf> {
    ensure!(
        spec.generator_settings.is_none(),
        "Plank's server only creates the classic flat preset; drop --generator-settings or use \
         the in-process generator"
    );
    plank_data::game_data::install(spec.game_version());
    let level = level_of(dimension)?;
    let world = out.join("world");
    ensure!(
        !world.exists(),
        "{} already exists; Plank would open it instead of creating a world",
        world.display()
    );
    std::fs::create_dir_all(&world).with_context(|| format!("creating {}", world.display()))?;
    // The server folder must accept the EULA, as for any real start.
    std::fs::write(out.join("eula.txt"), "eula=true\n")
        .with_context(|| format!("writing eula.txt in {}", out.display()))?;
    let config = plank_server::LaunchConfig {
        settings: plank_app::ServerSettings {
            online_mode: false,
            seed: spec.seed,
            white_list: false,
            // The game and pregeneration read `[light]` from here (`launch` does not apply
            // `PlankConfig::light`; the file loader copies it into the settings).
            light: plank_app::LightSettings {
                write_trusted,
                ..plank_app::LightSettings::default()
            },
            ..plank_app::ServerSettings::default()
        },
        net: plank_net::NetSettings {
            game_version: spec.game_version(),
            bind: "127.0.0.1:0".parse()?,
            compression_threshold: None,
            prevent_proxy_connections: false,
            accepts_transfers: false,
            proxy_protocol: false,
            login_timeout: plank_net::DEFAULT_LOGIN_TIMEOUT,
            connection_throttle: std::time::Duration::ZERO,
            max_connections: plank_net::DEFAULT_MAX_CONNECTIONS,
            max_connections_per_ip: plank_net::DEFAULT_MAX_CONNECTIONS_PER_IP,
            allowed_connection_ids: String::new(),
            log_ips: true,
            enable_status: true,
        },
        plank: plank_config::PlankConfig {
            light: plank_config::LightConfig {
                write_trusted,
                ..plank_config::LightConfig::default()
            },
            ..plank_config::PlankConfig::default()
        },
        world: plank_server::WorldConfig {
            level_name: "world".to_owned(),
            level_type: spec.level_type.server_property().to_owned(),
            generate_structures: spec.structures,
            // The server would pregenerate around the spawn; the square is pregenerated
            // below, around its own centre, from the world this start created.
            pregen_radius: 0,
            ..plank_server::WorldConfig::new(world.clone())
        },
        server_dir: out.to_path_buf(),
        world_container: None,
        level_name_from_cli: false,
        admin_dir: None,
        rcon: None,
        mojang_cache: Some(plank_mojang::testing::cache_dir()),
    };
    plank_server::launch(config)
        .context("starting Plank")?
        .shutdown();
    forget_started_chunks(&world, level)?;
    pregenerate_level(&world, level, spec, write_trusted)?;
    Ok(world)
}

/// The vanilla level of a dimension id.
fn level_of(dimension: &str) -> Result<LevelId> {
    LevelId::from_name(dimension)
        .with_context(|| format!("`{dimension}` is not a vanilla dimension"))
}

/// Removes the chunks of `level` the server's start saved (the spawn search and the spawn
/// area load chunks), so pregeneration writes every chunk of the square itself: it only creates
/// absent chunks, and a chunk the start saved was never lit with its neighbourhood (its light
/// would read as unknown) and may have been ticked. Those chunks' entities and POIs go too.
fn forget_started_chunks(world: &Path, level: LevelId) -> Result<()> {
    let dir = plank_anvil::WorldPaths::new(world).dimension_dir(level);
    for folder in ["region", "entities", "poi"] {
        let path = dir.join(folder);
        if path.exists() {
            std::fs::remove_dir_all(&path)
                .with_context(|| format!("removing {}", path.display()))?;
        }
    }
    Ok(())
}

/// Opens the world the server just created and pregenerates `spec`'s square of `level` with
/// the generator of the level's stored stem, the way the server pregenerates the overworld
/// (the same generator choice and the same lit pregeneration), then closes it again.
fn pregenerate_level(
    world: &Path,
    level: LevelId,
    spec: &WorldSpec,
    write_trusted: bool,
) -> Result<()> {
    use std::sync::atomic::AtomicBool;

    struct Ignore;
    impl plank_ports::IoCompletionSink for Ignore {
        fn complete(&self, _completion: plank_ports::IoCompletion) {}
    }

    let name = level.name().context("no level name")?;
    let dimension = dimension_type(name).with_context(|| format!("no dimension type {name}"))?;
    let options = plank_anvil::AnvilOptions::new(
        world.to_path_buf(),
        "world".to_owned(),
        plank_anvil::NewWorldOptions {
            seed: spec.seed,
            game_mode: plank_types::GameMode::Survival,
            difficulty: plank_types::Difficulty::Normal,
            hardcore: false,
            preset: WorldPreset::Normal,
            generate_structures: spec.structures,
            spawn_y: 64,
        },
    );
    let opened = plank_anvil::open_world(options).context("reopening Plank's world")?;
    let info = opened.info().clone();
    let stored = info
        .dimensions
        .iter()
        .find(|(l, _)| *l == level)
        .map(|(_, generator)| generator.clone())
        .with_context(|| format!("the world stores no {name} stem"))?;
    let generator = plank_server::choose_generator(&stored, dimension, info.seed, spec.radius);
    let storage = opened.start(Arc::new(Ignore));
    let threads = std::thread::available_parallelism().map_or(2, std::num::NonZero::get);
    let request = plank_app::pregen::PregenRequest {
        level,
        dimension,
        center: ChunkPos::new(spec.center.x, spec.center.z),
        radius: spec.radius,
        threads,
        max_pending_writes: plank_app::ServerSettings::default()
            .storage
            .max_pending_writes,
        cancel: Arc::new(AtomicBool::new(false)),
        creatures: plank_app::pregen::PregenLevel::of(&info, generator.as_ref()),
    };
    let light = plank_app::LightSettings {
        write_trusted,
        ..plank_app::LightSettings::default()
    };
    let report =
        plank_app::pregen::pregenerate_with_light(&request, light, generator.as_ref(), &storage);
    let shutdown = plank_ports::WorldStorage::shutdown(&storage);
    ensure!(
        report.outcome == plank_app::pregen::PregenOutcome::Completed,
        "pregenerating {name} ended as {:?} after {} of {} chunks",
        report.outcome,
        report.submitted,
        report.total
    );
    ensure!(
        shutdown.failures == 0 && shutdown.lost_writes == 0,
        "saving {name} lost writes ({} failures)",
        shutdown.failures
    );
    Ok(())
}

/// The generator of `level` for the world a [`WorldSpec`] describes, built like the server
/// builds it from the stored stems of the spec's level type.
fn stored_generator(
    spec: &WorldSpec,
    level: LevelId,
    dimension: &'static DimensionType,
) -> Result<Arc<dyn ChunkGenerator>> {
    let preset = spec
        .level_type
        .preset()
        .unwrap_or_else(|| WorldPreset::Flat(FlatSettings::classic()));
    let data = world_gen_settings_for_preset(spec.seed, &preset, spec.structures);
    let (_, stems) = parse_world_gen_settings(&data).map_err(|e| anyhow::anyhow!(e))?;
    let stored = stems
        .into_iter()
        .find(|(l, _)| *l == level)
        .map(|(_, generator)| generator)
        .with_context(|| format!("the {} preset stores no stem for {level:?}", preset.id()))?;
    Ok(plank_server::choose_generator(
        &stored,
        dimension,
        spec.seed,
        spec.radius,
    ))
}

/// Generates the square of `spec` in-process and lights it with Plank's engine: the square
/// plus one ring is generated unlit and lit in rings from the centre, each chunk like the
/// lighting step lights a chunk that became ready (M8 D34), so every chunk of the square has
/// its whole neighbourhood lit; the extra ring is not part of the result.
pub fn generate_in_process(spec: &WorldSpec, dimension_id: &str) -> Result<NormalizedWorld> {
    // One release per worldlab process: the generator, the features and the carvers read it
    // through plank_data's installed version.
    plank_data::game_data::install(spec.game_version());
    // The synchronized registry data, the dimension types and the structure templates
    // are not in the repository: read them from the official server jars of both
    // releases, like the server does at start-up, before any of them is read below.
    plank_mojang::testing::install_registries()?;
    plank_mojang::testing::install_templates()?;
    let level = level_of(dimension_id)?;
    let dimension = dimension_type(dimension_id)
        .with_context(|| format!("no dimension type {dimension_id}"))?;
    let flat_overworld = level == LevelId::OVERWORLD && spec.level_type == LevelType::Flat;
    let generator: Arc<dyn ChunkGenerator> = if flat_overworld {
        Arc::new(flat_generator(spec.generator_settings.as_deref())?.unlit())
    } else {
        stored_generator(spec, level, dimension)?
    };
    let lit_square = WorldSpec {
        radius: spec.radius.saturating_add(1),
        ..spec.clone()
    };
    let generated = parallel_map(&lit_square.chunks(), |pos| {
        generator.generate(ChunkPos::new(pos.x, pos.z), dimension)
    })?;
    let mut lit: HashMap<ChunkPos, Chunk> = generated.into_iter().map(|c| (c.pos(), c)).collect();
    let order = crate::relight::ring_order(lit.keys().copied(), spec.center);
    plank_app::game::light::light_in_order(&mut LightEngine::new(), &mut lit, dimension, &order);
    let square: Vec<ChunkPos> = spec
        .chunks()
        .iter()
        .map(|pos| ChunkPos::new(pos.x, pos.z))
        .filter(|pos| lit.contains_key(pos))
        .collect();
    // 26.4 saves per-block biomes: zoom the noise biomes over the square and its ring
    // exactly as BiomeManager does before comparing them block by block.
    let biomes = NoiseBiomes {
        chunks: &lit,
        seed: spec.seed,
    };
    let per_block = spec.game_version().at_least(plank_data::GameVersion::V26_4);
    let chunks = parallel_map(&square, |pos| {
        let chunk = &lit[pos];
        if per_block {
            normalize_plank_chunk_with(chunk, Some(&biomes))
        } else {
            normalize_plank_chunk(chunk)
        }
    })?;
    let mut details = BTreeMap::new();
    details.insert(
        "generator".to_owned(),
        match (&spec.level_type, &spec.generator_settings) {
            _ if !flat_overworld => format!(
                "{dimension_id} stem of {} ({})",
                spec.level_type.server_property(),
                if spec.structures {
                    "with structures"
                } else {
                    "no structures"
                }
            ),
            (_, None) => "flat (classic preset)".to_owned(),
            (_, Some(json)) => format!("flat ({json})"),
        },
    );
    details.insert(
        "light".to_owned(),
        "Plank's engine, square plus one ring lit from the centre".to_owned(),
    );
    details.insert("seed".to_owned(), spec.seed.to_string());
    details.insert(
        "level_type".to_owned(),
        spec.level_type.server_property().to_owned(),
    );
    details.insert("chunks".to_owned(), chunks.len().to_string());
    let mut world = NormalizedWorld::new(
        SourceInfo {
            kind: SourceKind::PlankInProcess,
            label: LABEL.to_owned(),
            details,
        },
        dimension_id,
        dimension.min_section_y(),
        dimension.section_count(),
    );
    world.chunks = chunks.into_iter().map(|c| (c.pos, c)).collect();
    Ok(world)
}

/// `f` over `items` on all cores (generation and normalization are pure and per chunk), in
/// order.
fn parallel_map<T: Sync, U: Send>(items: &[T], f: impl Fn(&T) -> U + Sync) -> Result<Vec<U>> {
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZero::get)
        .clamp(1, items.len().max(1));
    let per_worker = items.len().div_ceil(workers).max(1);
    let f = &f;
    std::thread::scope(|scope| {
        let handles: Vec<_> = items
            .chunks(per_worker)
            .map(|group| scope.spawn(move || group.iter().map(f).collect::<Vec<_>>()))
            .collect();
        let mut out = Vec::with_capacity(items.len());
        for handle in handles {
            match handle.join() {
                Ok(values) => out.extend(values),
                Err(_) => bail!("a generator thread panicked"),
            }
        }
        Ok(out)
    })
}

/// The flat generator for vanilla `generator-settings` JSON
/// (`{"layers":[{"block":"minecraft:bedrock","height":1},...],"biome":"minecraft:plains"}`);
/// `None` → [`FlatGenerator::classic`].
pub fn flat_generator(settings: Option<&str>) -> Result<FlatGenerator> {
    // The classic preset reads the overworld dimension type and a settings biome is
    // resolved in the synchronized biome registry: install the jar data first.
    plank_mojang::testing::install_registries()?;
    let Some(json) = settings else {
        return Ok(FlatGenerator::classic());
    };
    let value: Value = serde_json::from_str(json).context("generator-settings is not JSON")?;
    let object = value
        .as_object()
        .context("generator-settings must be a JSON object")?;
    let layers = object
        .get("layers")
        .and_then(Value::as_array)
        .context("generator-settings needs a `layers` array")?;
    let mut parsed = Vec::with_capacity(layers.len());
    for (i, layer) in layers.iter().enumerate() {
        let block = layer
            .get("block")
            .and_then(Value::as_str)
            .with_context(|| format!("layers[{i}] needs a `block` string"))?;
        let height = layer
            .get("height")
            .and_then(Value::as_u64)
            .with_context(|| format!("layers[{i}] needs a non-negative `height`"))?;
        let name = full_identifier(block);
        let state = blocks::default_state(&name)
            .with_context(|| format!("layers[{i}]: unknown block `{name}`"))?;
        parsed.push(FlatLayer {
            state,
            height: u32::try_from(height)
                .with_context(|| format!("layers[{i}]: height {height} too large"))?,
        });
    }
    let biome_name = match object.get("biome") {
        None => DEFAULT_FLAT_BIOME.to_owned(),
        Some(Value::String(name)) => full_identifier(name),
        Some(other) => bail!("`biome` must be a string, got {other}"),
    };
    let biome = registry::synced_registry(BIOME_REGISTRY)
        .and_then(|r| r.id_of(&biome_name))
        .with_context(|| format!("unknown biome `{biome_name}`"))?;
    Ok(FlatGenerator::new(parsed, biome))
}

/// The noise biomes of the generated square plus its ring, read at quart coordinates.
///
/// 26.4 saves per-block biomes that were zoomed from these; applying the same zoom makes the
/// comparison see every block instead of one sample per 4x4x4 cell.
pub struct NoiseBiomes<'a> {
    chunks: &'a HashMap<ChunkPos, Chunk>,
    seed: i64,
}

impl NoiseBiomes<'_> {
    /// The noise biome at a quart cell (clamped to the chunk's sections like vanilla).
    fn quart(&self, quart_x: i32, quart_y: i32, quart_z: i32) -> Option<u32> {
        let chunk = self
            .chunks
            .get(&ChunkPos::new(quart_x >> 2, quart_z >> 2))?;
        let sections = chunk.sections();
        let last = sections.len().checked_sub(1)?;
        let min_quart = chunk.min_section_y() << 2;
        let quart_y = quart_y.clamp(
            min_quart,
            min_quart + 4 * i32::try_from(last).unwrap_or(0) + 3,
        );
        let offset = usize::try_from(quart_y - min_quart).ok()?;
        #[allow(clippy::cast_sign_loss, reason = "the parts are masked to 0..=3")]
        let (x, z) = ((quart_x & 3) as usize, (quart_z & 3) as usize);
        Some(
            sections[(offset >> 2).min(last)]
                .biomes()
                .get(ContainerKind::Biomes.index(x, offset & 3, z)),
        )
    }

    /// The zoomed biome at a block position (`BiomeManager.getBiome`).
    fn block(&self, pos: BlockPos) -> Option<u32> {
        let (x, y, z) = plank_game::environment::biome_zoom::zoomed_cell(
            plank_game::environment::biome_zoom::hashed_seed(self.seed),
            pos.x,
            pos.y,
            pos.z,
        );
        self.quart(x, y, z)
    }
}

/// Normalizes a chunk of Plank's domain model.
pub fn normalize_plank_chunk(chunk: &Chunk) -> NormalizedChunk {
    normalize_plank_chunk_with(chunk, None)
}

/// Normalizes a chunk, optionally per block with the 26.4 biome zoom.
fn normalize_plank_chunk_with(chunk: &Chunk, biomes: Option<&NoiseBiomes<'_>>) -> NormalizedChunk {
    let min_section_y = chunk.min_section_y();
    let sections = chunk
        .sections()
        .iter()
        .zip(min_section_y..)
        .map(|(section, y)| NormalizedSection {
            y,
            blocks: section_blocks(section),
            biomes: match biomes {
                Some(biomes) => section_biomes_per_block(section, y, chunk, biomes),
                None => section_biomes(section),
            },
            non_air: Some(section.non_air_count()),
            fluids: Some(section.fluid_count()),
        })
        .collect();
    let heightmaps = HeightmapType::CLIENT
        .into_iter()
        .map(|kind| {
            let storage = sent_heightmap(chunk, heightmap_kind(kind));
            let values = (0..COLUMNS)
                .map(|i| {
                    let offset = i32::try_from(storage.get(i)).unwrap_or(i32::MAX);
                    chunk.min_y().saturating_add(offset)
                })
                .collect();
            (kind, values)
        })
        .collect();
    NormalizedChunk {
        pos: ChunkCoord::new(chunk.pos().x, chunk.pos().z),
        status: FULL.to_owned(),
        min_section_y,
        sections,
        heightmaps,
        light: Some(ChunkLight {
            sky: chunk.light().sky().iter().map(light_state).collect(),
            block: chunk.light().block().iter().map(light_state).collect(),
        }),
        block_entities: plank_block_entities(chunk),
        pending_post_processing: u32::try_from(
            chunk
                .post_processing()
                .sections()
                .iter()
                .map(Vec::len)
                .sum::<usize>(),
        )
        .unwrap_or(u32::MAX),
    }
}

/// The chunk's block entities in the saved form (their full compounds), normalized like a
/// saved chunk's `block_entities` list.
fn plank_block_entities(chunk: &Chunk) -> Vec<crate::model::NormalizedBlockEntity> {
    let list: Vec<plank_nbt::Tag> = chunk
        .block_entities()
        .live()
        .values()
        .map(|entity| plank_nbt::Tag::Compound(entity.nbt.clone()))
        .collect();
    let root = plank_nbt::Compound::new().with("block_entities", plank_nbt::Tag::List(list));
    crate::disk::normalize_block_entities(&root).unwrap_or_default()
}

/// Plank's heightmap kind for a client heightmap type.
const fn heightmap_kind(kind: HeightmapType) -> HeightmapKind {
    match kind {
        HeightmapType::WorldSurface => HeightmapKind::WorldSurface,
        HeightmapType::MotionBlocking => HeightmapKind::MotionBlocking,
        HeightmapType::MotionBlockingNoLeaves => HeightmapKind::MotionBlockingNoLeaves,
    }
}

/// The heightmap Plank sends (`chunk_packet.rs::client_heightmap`): freshly primed while the
/// stored ones are stale, otherwise the stored one, or zeros when the chunk has none.
fn sent_heightmap(chunk: &Chunk, kind: HeightmapKind) -> BitStorage {
    if chunk.heightmaps_stale() {
        return chunk.primed_heightmap(kind);
    }
    chunk
        .heightmaps()
        .get(kind)
        .cloned()
        .unwrap_or_else(|| BitStorage::new(Heightmaps::bits_for_height(chunk.height()), COLUMNS))
}

/// Like Plank's packet encoder (`chunk_packet.rs::light_part`).
fn light_state(nibble: &LightNibble) -> LightState {
    match nibble {
        LightNibble::Null | LightNibble::Hidden(_) => LightState::Null,
        LightNibble::Uninit => LightState::Empty,
        LightNibble::Init(layer) => LightState::Data(layer.bytes().into_owned()),
    }
}

fn block_name(state: u16) -> String {
    canonical_state_name(state).unwrap_or_else(|| format!("?{state}"))
}

/// Block states in index order `y << 8 | z << 4 | x` via `Section::block`.
fn section_blocks(section: &Section) -> Paletted {
    if let Palette::Single(state) = section.blocks().palette() {
        return Paletted::single(block_name(u16::try_from(*state).unwrap_or(u16::MAX)));
    }
    let mut states: Vec<u16> = Vec::new();
    let mut indices = Vec::with_capacity(crate::model::SECTION_BLOCKS);
    for y in 0..16 {
        for z in 0..16 {
            for x in 0..16 {
                let state = section.block(x, y, z);
                let slot = states.iter().position(|&s| s == state).unwrap_or_else(|| {
                    states.push(state);
                    states.len() - 1
                });
                indices.push(u32::try_from(slot).unwrap_or(u32::MAX));
            }
        }
    }
    let names: Vec<String> = states.into_iter().map(block_name).collect();
    Paletted::from_palette_indices(&names, &indices)
        .unwrap_or_else(|| Paletted::single("?invalid palette"))
}

/// Biomes (network ids of the synced registry) as identifiers, index `y << 4 | z << 2 | x`.
fn section_biomes(section: &Section) -> Paletted {
    let registry = registry::synced_registry(BIOME_REGISTRY);
    let name = |id: u32| {
        registry
            .and_then(|r| r.entry(id))
            .map_or_else(|| format!("?{id}"), str::to_owned)
    };
    if let Palette::Single(id) = section.biomes().palette() {
        return Paletted::single(name(*id));
    }
    Paletted::from_values((0..SECTION_BIOMES).map(|i| name(section.biomes().get(i))))
}

/// The per-block biomes of a section: the biome zoom applied to the noise biomes, index
/// `y << 8 | z << 4 | x`.
fn section_biomes_per_block(
    section: &Section,
    section_y: i32,
    chunk: &Chunk,
    biomes: &NoiseBiomes<'_>,
) -> Paletted {
    let registry = registry::synced_registry(BIOME_REGISTRY);
    let name = |id: u32| {
        registry
            .and_then(|r| r.entry(id))
            .map_or_else(|| format!("?{id}"), str::to_owned)
    };
    let mut values = Vec::with_capacity(crate::model::SECTION_BLOCKS);
    for y in 0..16i32 {
        for z in 0..16i32 {
            for x in 0..16i32 {
                let pos = BlockPos::new(
                    chunk.pos().x * 16 + x,
                    section_y * 16 + y,
                    chunk.pos().z * 16 + z,
                );
                let cell = |value: i32| usize::try_from(value >> 2).unwrap_or(0);
                let id = biomes.block(pos).unwrap_or_else(|| {
                    section
                        .biomes()
                        .get(ContainerKind::Biomes.index(cell(x), cell(y), cell(z)))
                });
                values.push(name(id));
            }
        }
    }
    Paletted::from_values(values)
}

/// Decides what a `--plank DIR` argument is: a dump ([`crate::dump::is_dump`]) or an Anvil
/// world (has `level.dat`, `dimensions/` or `region/`).
pub fn detect(dir: &Path) -> Result<PlankSource> {
    if dump::is_dump(dir) {
        return Ok(PlankSource::Dump(dir.to_path_buf()));
    }
    if dir.join("level.dat").is_file()
        || dir.join("dimensions").is_dir()
        || dir.join("region").is_dir()
    {
        return Ok(PlankSource::AnvilWorld(dir.to_path_buf()));
    }
    bail!(
        "{} is neither a world lab dump ({}) nor an Anvil world (level.dat, dimensions/ or region/)",
        dir.display(),
        dump::MANIFEST
    )
}

/// Loads Plank's side, returning the square it covers when known (dump manifest or
/// in-process spec).
pub fn load(source: &PlankSource, dimension: &str) -> Result<(NormalizedWorld, Option<WorldSpec>)> {
    match source {
        PlankSource::InProcess(spec) => {
            Ok((generate_in_process(spec, dimension)?, Some(spec.clone())))
        }
        PlankSource::Dump(dir) => {
            let (world, spec) = dump::read(dir)?;
            ensure!(
                world.dimension == dimension,
                "the dump in {} holds {}, not {dimension}",
                dir.display(),
                world.dimension
            );
            Ok((world, spec))
        }
        PlankSource::AnvilWorld(dir) => {
            let mut world = disk::read_world(dir, dimension, None, LABEL)?;
            world.source.kind = SourceKind::PlankAnvil;
            Ok((world, None))
        }
    }
}

#[cfg(test)]
mod tests {
    use plank_data::dimension::dimension_type;

    use super::*;
    use crate::settings::OVERWORLD;

    fn spec(radius: u32, settings: Option<&str>) -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: 1_234_567_890,
            generator_settings: settings.map(str::to_owned),
            structures: false,
            center: ChunkCoord::new(3, -2),
            radius,
        }
    }

    #[test]
    fn classic_flat_chunk_is_normalized() {
        let world = generate_in_process(&spec(1, None), OVERWORLD).unwrap();
        assert_eq!(world.chunks.len(), 9);
        assert_eq!(world.source.kind, SourceKind::PlankInProcess);
        assert_eq!((world.min_section_y, world.section_count), (-4, 24));
        let chunk = &world.chunks[&ChunkCoord::new(2, -3)];
        assert_eq!(chunk.pos, ChunkCoord::new(2, -3));
        assert_eq!(chunk.status, FULL);
        assert_eq!(chunk.sections.len(), 24);
        let bottom = &chunk.sections[0];
        assert_eq!(bottom.y, -4);
        assert_eq!(bottom.blocks.get(0), "minecraft:bedrock");
        assert_eq!(bottom.blocks.get(1 << 8), "minecraft:dirt");
        assert_eq!(
            bottom.blocks.get(3 << 8),
            "minecraft:grass_block[snowy=false]"
        );
        assert_eq!(bottom.blocks.get(4 << 8), "minecraft:air");
        assert_eq!(bottom.biomes, Paletted::single("minecraft:plains"));
        assert_eq!((bottom.non_air, bottom.fluids), (Some(1024), Some(0)));
        assert_eq!(chunk.sections[1].blocks, Paletted::single("minecraft:air"));
        assert_eq!(chunk.heightmaps.len(), 3);
        assert!(chunk.heightmaps.values().all(|h| *h == vec![-60; COLUMNS]));
        let light = chunk.light.as_ref().unwrap();
        assert_eq!(light.sky.len(), 26);
        assert_eq!(light.sky[0], LightState::Empty);
        assert!(matches!(&light.sky[1], LightState::Data(b) if b[511] == 0 && b[512] == 0xFF));
        assert_eq!(light.sky[2], LightState::Data(vec![0xFF; 2048]));
        assert_eq!(light.sky[3], LightState::Null);
        assert_eq!(
            light.block[..3],
            [LightState::Empty, LightState::Empty, LightState::Empty]
        );
        assert_eq!(light.block[3], LightState::Null);
        assert!(chunk.block_entities.is_empty());
    }

    #[test]
    fn generator_settings_layers_and_biome() {
        let json = r#"{"layers":[{"block":"minecraft:bedrock","height":1},
            {"block":"stone","height":20},{"block":"minecraft:water","height":2}],
            "biome":"minecraft:desert","features":false}"#;
        let world = generate_in_process(&spec(0, Some(json)), OVERWORLD).unwrap();
        let chunk = &world.chunks[&ChunkCoord::new(3, -2)];
        assert_eq!(chunk.sections[0].blocks.get(0), "minecraft:bedrock");
        assert_eq!(chunk.sections[0].blocks.get(1 << 8), "minecraft:stone");
        // Layers 21 and 22 (y -43, -42) are water, in section -3.
        assert_eq!(
            chunk.sections[1].blocks.get(5 << 8),
            "minecraft:water[level=0]"
        );
        assert_eq!(chunk.sections[1].fluids, Some(512));
        assert_eq!(
            chunk.sections[0].biomes,
            Paletted::single("minecraft:desert")
        );
        assert!(
            chunk.heightmaps[&HeightmapType::WorldSurface]
                .iter()
                .all(|&y| y == -41)
        );
        assert!(world.source.details["generator"].contains("desert"));
    }

    #[test]
    fn generator_settings_errors() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert!(flat_generator(Some("not json")).is_err());
        assert!(flat_generator(Some("[]")).is_err());
        assert!(flat_generator(Some(r#"{"biome":"minecraft:plains"}"#)).is_err());
        assert!(
            flat_generator(Some(
                r#"{"layers":[{"block":"minecraft:nope","height":1}]}"#
            ))
            .is_err()
        );
        assert!(flat_generator(Some(r#"{"layers":[{"block":"minecraft:stone"}]}"#)).is_err());
        assert!(flat_generator(Some(r#"{"layers":[],"biome":"minecraft:nowhere"}"#)).is_err());
        // An empty layer list is a valid (void) world.
        let void = flat_generator(Some(r#"{"layers":[]}"#)).unwrap();
        let overworld = dimension_type(OVERWORLD).unwrap();
        let chunk = normalize_plank_chunk(&void.generate(ChunkPos::new(0, 0), overworld));
        assert!(
            chunk
                .sections
                .iter()
                .all(|s| s.blocks == Paletted::single("minecraft:air"))
        );
        assert_eq!(flat_generator(None).unwrap(), FlatGenerator::classic());
    }

    #[test]
    fn detect_and_load() {
        let dir =
            std::env::temp_dir().join(format!("plank-worldlab-source-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(detect(&dir).is_err());

        let dump_dir = dir.join("dump");
        let generated = plank_gen(&spec(1, None), OVERWORLD, &dump_dir).unwrap();
        assert_eq!(
            detect(&dump_dir).unwrap(),
            PlankSource::Dump(dump_dir.clone())
        );
        let (loaded, loaded_spec) = load(&PlankSource::Dump(dump_dir.clone()), OVERWORLD).unwrap();
        assert_eq!(loaded.chunks, generated.chunks);
        assert_eq!(loaded_spec, Some(spec(1, None)));
        assert!(load(&PlankSource::Dump(dump_dir), "minecraft:the_nether").is_err());

        let world_dir = dir.join("world");
        std::fs::create_dir_all(world_dir.join("dimensions")).unwrap();
        assert_eq!(
            detect(&world_dir).unwrap(),
            PlankSource::AnvilWorld(world_dir.clone())
        );
        // No region directory yet.
        assert!(load(&PlankSource::AnvilWorld(world_dir), OVERWORLD).is_err());

        let (world, square) = load(&PlankSource::InProcess(spec(0, None)), OVERWORLD).unwrap();
        assert_eq!(world.chunks.len(), 1);
        assert_eq!(square, Some(spec(0, None)));
        // Since M12 the end generates in process (the flat preset's end stem is the noise end).
        let (end, _) = load(&PlankSource::InProcess(spec(0, None)), "minecraft:the_end").unwrap();
        assert_eq!(end.dimension, "minecraft:the_end");
        assert_eq!(end.chunks.len(), 1);
        assert!(
            load(
                &PlankSource::InProcess(spec(0, None)),
                "plank:no_such_level"
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;
    use crate::settings::LevelType;

    #[test]
    fn in_process_26_4_generates_terrain() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let spec = WorldSpec {
            version: "26.4".to_owned(),
            level_type: LevelType::Normal,
            seed: 1_234_567_890,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(0, 0),
            radius: 0,
        };
        let world = generate_in_process(&spec, "minecraft:overworld").unwrap();
        let chunk = world.chunks.values().next().unwrap();
        let non_air: usize = chunk
            .sections
            .iter()
            .map(|section| usize::from(section.non_air.unwrap_or(0)))
            .sum();
        assert!(non_air > 1_000, "only {non_air} non-air blocks");
    }

    #[test]
    fn in_process_26_4_places_ice_features() {
        plank_mojang::testing::install_templates().expect("official server jar");
        let spec = WorldSpec {
            version: "26.4".to_owned(),
            level_type: LevelType::Normal,
            seed: 1_234_567_890,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(-80, 6),
            radius: 8,
        };
        let world = generate_in_process(&spec, "minecraft:overworld").unwrap();
        let count = |name: &str| -> usize {
            world
                .chunks
                .values()
                .flat_map(|chunk| &chunk.sections)
                .map(|section| {
                    (0..crate::model::SECTION_BLOCKS)
                        .filter(|&i| section.blocks.get(i).split('[').next() == Some(name))
                        .count()
                })
                .sum()
        };
        assert!(count("minecraft:brittle_ice") > 0, "no crevasse");
        assert!(count("minecraft:icicle") > 0, "no icicle cluster");
    }
}
