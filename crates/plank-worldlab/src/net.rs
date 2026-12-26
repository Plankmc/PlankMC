//! The network comparison: Plank (in-process) and Paper (container) run side by side with the
//! same settings; the testkit client joins both, visits spawn and the extra positions, and
//! every `level_chunk_with_light` is normalized and compared over the chunks both sent.
//!
//! Positioning: Paper via RCON `tp <name> x y z` (the server teleports the client); Plank by
//! walking there (`PlaySession::walk_to`, steps short enough for the "moved too quickly"
//! check, so chunks along the way are received too). Both wait for the join
//! teleport to be confirmed first (servers ignore movement and may not list the player
//! before). At each position the client waits until the square of radius
//! `min(world.radius, view_distance - 1)` around the position's chunk arrived (or a timeout);
//! radius `view_distance - 1` is inside every server's send range. The last packet of a chunk
//! wins. Feet Y: the flat world's spawn height (`-60` for the classic preset), `200` for noise
//! terrain.
//!
//! The awaited squares are [`Expectations::required`] of the comparison: a chunk of them that a
//! server did not send, or had not sent when the wait for its square timed out, is a
//! `chunk.missing` difference; one it sent but that could not be decoded is `chunk.skipped`.
//! Neither is excused by the known `chunk.only_*` rows, which only cover the chunks outside the
//! squares (where Paper's and Plank's chunk loaders legitimately differ).
//!
//! Packet → model: sections with `plank_testkit::trace::decode_sections`, but only with the
//! bit widths the vanilla client reads as sent (blocks 0, 4–8 or `ceil_log2(block states)`;
//! biomes 0, 1–3 or `ceil_log2(biome registry)`; an indirect palette of at most `2^bits`
//! entries) and heightmaps of exactly the client's long count; anything else is a skipped chunk
//! with the reason, since the client would misread it. Block ids with
//! [`crate::model::canonical_state_name`] (unknown id → `?<id>`); biome ids through the
//! `minecraft:worldgen/biome` registry that *this* server sent during configuration (unknown
//! id → `?<id>`); counts as sent; heightmaps by network id with
//! [`crate::model::decode_heightmap`]; light: mask bit → `Data`, empty bit → `Empty`, neither
//! → `Null`; block entities: type id through the static `minecraft:block_entity_type`
//! registry, update tag via [`crate::disk::canonical_nbt`]; status `minecraft:full`.
//! `light_update` packets received after a chunk's packet are applied on top of its light the
//! way the client does (mask → data, empty → zero, neither → unchanged); their number is
//! noted. Undecodable packets become skipped chunks with the reason.
//!
//! **Folding (M8).** [`fold_trace`] gives the client's view at the end of a trace for the
//! light edits script ([`crate::edits`]): `light_update`, `block_update` and
//! `section_blocks_update` packets received after a chunk's packet are applied in arrival
//! order, so the packet view of light can be compared like the disk view, by content
//! ([`crate::known::LIGHT_BY_CONTENT`]).
//!
//! The network comparison drives Plank's server with the world's level type (the classic
//! superflat preset or the noise overworld); custom `generator_settings` are refused up front.
//!
//! **Owner: WP-C** (also `crates/plank-testkit/src/session.rs`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_app::ServerSettings;
use plank_data::dimension::DimensionType;
use plank_ports::ChunkGenerator;
use plank_protocol::packets::play::{
    BlockUpdate, LevelChunkWithLight, LightData, SectionBlocksUpdate,
};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, State, decode_exact, ids_26_3 as ids};
use plank_testkit::client::{JoinTrace, KnownPacks, decode};
use plank_testkit::harness::{PlankUnderTest, TempWorld, reference_world, start_plank_in};
use plank_testkit::session::{PlaySession, chunk_pos};
use plank_types::GameMode;
use plank_worldgen::FlatGenerator;

use crate::diff::{DiffReport, Expectations, Scope, diff_worlds_expecting};
use crate::known::KnownDifferences;
use crate::model::{
    BiomeGrid, COLUMNS, ChunkCoord, ChunkLight, HeightmapType, LIGHT_BYTES, LightState,
    NormalizedBlockEntity, NormalizedChunk, NormalizedSection, NormalizedWorld, Paletted,
    SECTION_BIOMES, SECTION_BLOCKS, SkippedChunk, SourceInfo, SourceKind, canonical_state_name,
    decode_heightmap, words_from_longs,
};
use crate::paper::PaperContainer;
use crate::settings::{ColumnPos, CompareNetOptions, LevelType, OVERWORLD, WorldSpec};

/// Player name of the testkit client.
pub const PLAYER_NAME: &str = "WorldLab";

/// Title of the network comparison in reports.
pub const TITLE: &str = "Network: Paper vs Plank chunk packets";

/// How long the wait for the chunks around one position goes on without any chunk arriving.
/// While chunks keep arriving the wait goes on (a loaded machine generates slowly, and the
/// chunks along the walk come first), up to [`SQUARE_LIMIT`].
pub(crate) const SQUARE_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest wait for the chunks around one position, chunks arriving or not.
pub(crate) const SQUARE_LIMIT: Duration = Duration::from_secs(600);
/// Walks to one position, counting the first: the server may move the player back after the
/// walk ended (a correction it sends late), and the client then walks again.
const WALK_ATTEMPTS: usize = 3;
/// How long to wait for the join teleport.
const SPAWN_TIMEOUT: Duration = Duration::from_secs(60);
/// Paper's connection throttle (`bukkit.yml` `connection-throttle`, 4 s) plus a margin.
const THROTTLE_WAIT: Duration = Duration::from_millis(4500);
/// Join attempts against Paper's throttle.
const JOIN_ATTEMPTS: usize = 5;
/// Feet Y used for noise terrain (above any surface).
const NORMAL_FEET_Y: i32 = 200;
/// Status of every chunk received over the network.
const FULL: &str = "minecraft:full";

/// `worldlab compare-net`: starts its own Paper container.
pub fn compare_net(options: &CompareNetOptions, known: &KnownDifferences) -> Result<DiffReport> {
    ensure_plank_supports(&options.world)?;
    println!("[compare-net] starting a Paper container");
    let paper = PaperContainer::start_ready(&options.world, &options.paper, false)?;
    let result = compare_net_with(options, &paper, known);
    let name = paper.name().to_owned();
    let removed = paper.remove();
    let mut report = result?;
    if let Err(e) = removed {
        eprintln!("[compare-net] removing {name} failed: {e:#}");
        report
            .notes
            .push(format!("Removing container {name} failed: {e:#}"));
    }
    Ok(report)
}

/// Compares with an already running Paper container (used by `worldlab run`); starts and
/// stops Plank itself.
pub fn compare_net_with(
    options: &CompareNetOptions,
    paper: &PaperContainer,
    known: &KnownDifferences,
) -> Result<DiffReport> {
    let world = &options.world;
    ensure_plank_supports(world)?;
    let view_distance = options.paper.view_distance;

    println!("[compare-net] capturing Paper ({})", paper.name());
    let started = Instant::now();
    let paper_capture =
        capture_paper(paper, world, view_distance, &options.positions).context("Paper capture")?;
    let paper_seconds = started.elapsed().as_secs_f64();

    println!("[compare-net] capturing Plank");
    let started = Instant::now();
    let plank = start_plank(world, view_distance)?;
    let plank_capture = capture_plank(plank.local_addr(), world, view_distance, &options.positions);
    plank.shutdown();
    let plank_capture = plank_capture.context("Plank capture")?;
    let plank_seconds = started.elapsed().as_secs_f64();

    let mut report = compare_captures(&paper_capture, &plank_capture, &options.diff, known);
    let (paper_world, plank_world) = (&paper_capture.world, &plank_capture.world);
    match paper.paper_version() {
        Ok(version) => report.notes.push(format!("Paper server: {version}")),
        Err(e) => report.notes.push(format!("Paper version unknown: {e:#}")),
    }
    report.notes.push(format!(
        "Both servers ran with view distance {view_distance}; chunks were awaited within \
         radius {} of each position.",
        wait_radius(world, view_distance)
    ));
    report
        .notes
        .extend(capture_notes(paper_world, paper_seconds));
    report
        .notes
        .extend(capture_notes(plank_world, plank_seconds));
    Ok(report)
}

/// One server's chunks and what it was expected to send.
#[derive(Debug, Clone)]
pub struct NetCapture {
    /// Every chunk received, normalized (the last packet of a chunk wins).
    pub world: NormalizedWorld,
    /// The squares awaited around the visited positions.
    pub awaited: BTreeSet<ChunkCoord>,
    /// Chunks of an awaited square that had not arrived when the wait for it ended, with the
    /// visit (they may have arrived later).
    pub late: BTreeMap<ChunkCoord, String>,
}

/// Diffs two captures (Paper left, Plank right) with the awaited squares of both as the
/// required area and the late chunks of each side.
pub fn compare_captures(
    paper: &NetCapture,
    plank: &NetCapture,
    options: &crate::settings::DiffOptions,
    known: &KnownDifferences,
) -> DiffReport {
    let expect = Expectations {
        required: paper.awaited.union(&plank.awaited).copied().collect(),
        late_left: paper.late.clone(),
        late_right: plank.late.clone(),
    };
    diff_worlds_expecting(
        &paper.world,
        &plank.world,
        Scope::Net,
        TITLE,
        options,
        known,
        &expect,
    )
}

/// Starts Plank in-process on `127.0.0.1:0` with the settings Paper runs with (offline,
/// seed, view and simulation distance, survival, compression 256), on a fresh temporary
/// world that is deleted when the returned server is shut down or dropped.
pub fn start_plank(spec: &WorldSpec, view_distance: u8) -> Result<PlankUnderTest> {
    ensure_plank_supports(spec)?;
    let distance = view_distance.clamp(2, 32);
    let world = TempWorld::empty()?;
    let mut config = reference_world(world.path());
    spec.level_type
        .server_property()
        .clone_into(&mut config.level_type);
    if spec.level_type.is_noise() {
        // Noise chunks take long to generate and the server generates on its tick thread;
        // pregenerating the view square at startup keeps the capture client from timing out.
        config.pregen_radius = u32::from(distance);
        config.pregen_threads = std::thread::available_parallelism().map_or(2, usize::from);
    }
    start_plank_in(
        world,
        ServerSettings {
            online_mode: false,
            enforce_secure_profile: false,
            seed: spec.seed,
            view_distance: distance,
            simulation_distance: distance,
            game_mode: GameMode::Survival,
            white_list: false,
            // Same as Paper: the client hovers above noise terrain.
            allow_flight: spec.level_type.is_noise(),
            ..ServerSettings::default()
        },
        config,
        Some(256),
    )
    .context("starting Plank in-process")
}

/// Joins Plank, visits spawn and `positions`, and normalizes every chunk received.
pub fn capture_plank(
    addr: SocketAddr,
    spec: &WorldSpec,
    view_distance: u8,
    positions: &[ColumnPos],
) -> Result<NetCapture> {
    let feet_y = f64::from(feet_y(spec)?);
    let radius = wait_radius(spec, view_distance);
    let runtime = crate::util::runtime()?;
    let (trace, visits) = runtime.block_on(async {
        let mut session = PlaySession::join(addr, PLAYER_NAME, KnownPacks::Echo)
            .await
            .context("joining Plank")?;
        let spawned = wait_spawned(&mut session).await?;
        let mut visits = Vec::new();
        for column in visit_columns(positions) {
            let (x, z) = block_center(column);
            let target = [x, feet_y, z];
            let mut attempts = 0;
            let mut visit = loop {
                attempts += 1;
                session.walk_to(x, feet_y, z).await?;
                let visit = wait_square(&mut session, column, radius).await?;
                #[allow(clippy::float_cmp, reason = "the target is copied, not computed")]
                let moved_back = session.position() != Some(target);
                if visit.completed || !moved_back || attempts == WALK_ATTEMPTS {
                    break visit;
                }
            };
            if !spawned {
                visit.note = Some("join teleport never arrived; movement may be ignored".into());
            }
            visits.push(visit);
        }
        anyhow::Ok((session.into_trace(), visits))
    })?;
    let world = normalize_trace(
        &trace,
        SourceKind::PlankNet,
        crate::plank_source::LABEL,
        &visits,
    )?;
    Ok(net_capture(world, &visits))
}

/// Joins Paper (retrying its connection throttle), visits spawn and `positions` with RCON
/// `tp`, and normalizes every chunk received.
pub fn capture_paper(
    paper: &PaperContainer,
    spec: &WorldSpec,
    view_distance: u8,
    positions: &[ColumnPos],
) -> Result<NetCapture> {
    let feet_y = feet_y(spec)?;
    let radius = wait_radius(spec, view_distance);
    let runtime = crate::util::runtime()?;
    let mut session = join_paper(&runtime, paper.game_addr())?;
    let spawned = runtime.block_on(wait_spawned(&mut session))?;
    let mut visits = Vec::new();
    for column in visit_columns(positions) {
        let (x, z) = block_center(column);
        let reply = paper
            .command(&format!("tp {PLAYER_NAME} {x} {feet_y} {z}"))
            .with_context(|| format!("RCON tp to {x} {feet_y} {z}"))?;
        let mut visit = runtime.block_on(wait_square(&mut session, column, radius))?;
        if !reply.contains("Teleported") {
            visit.note = Some(format!("RCON tp replied `{}`", reply.trim()));
        } else if !spawned {
            visit.note = Some("join teleport never arrived".into());
        }
        visits.push(visit);
    }
    let trace = session.into_trace();
    let world = normalize_trace(&trace, SourceKind::PaperNet, "paper", &visits)?;
    Ok(net_capture(world, &visits))
}

/// The capture of a normalized trace: awaited squares and late chunks from the visits.
fn net_capture(world: NormalizedWorld, visits: &[Visit]) -> NetCapture {
    let mut awaited = BTreeSet::new();
    let mut late = BTreeMap::new();
    for visit in visits {
        awaited.extend(
            square(visit.center, visit.radius)
                .into_iter()
                .map(|(x, z)| ChunkCoord::new(x, z)),
        );
        for &pos in &visit.missing {
            late.entry(pos).or_insert_with(|| {
                format!(
                    "not received within {:.0} s of the visit to column ({}, {})",
                    visit.seconds, visit.column.x, visit.column.z
                )
            });
        }
    }
    NetCapture {
        world,
        awaited,
        late,
    }
}

/// The biome names in canonical network id order. A 26.3 session's configuration registry
/// has the 26.3 entry order, but `TestClient` normalizes Play packet bodies to the canonical
/// tables, so the biome ids in chunk packets are canonical.
pub fn biome_names(trace: &JoinTrace) -> Result<Vec<String>> {
    let registries = plank_testkit::trace::registries(trace)?;
    ensure!(
        registries.contains_key("minecraft:worldgen/biome"),
        "the server sent no minecraft:worldgen/biome registry"
    );
    let biomes = plank_data::registry::synced_registry("minecraft:worldgen/biome")
        .context("no canonical minecraft:worldgen/biome registry")?;
    Ok(biomes.entries.iter().map(|&e| e.to_owned()).collect())
}

/// Normalizes one chunk packet.
#[allow(
    clippy::too_many_lines,
    reason = "one check per palette kind and light array"
)]
pub fn normalize_chunk_packet(
    packet: &LevelChunkWithLight,
    biomes: &[String],
    min_section_y: i32,
    section_count: usize,
    source: SourceKind,
) -> Result<NormalizedChunk> {
    let pos = ChunkCoord::new(packet.x, packet.z);
    let context = || format!("{source:?} chunk {pos}");
    let decoded = plank_testkit::trace::decode_sections(&packet.chunk.sections.0, section_count)
        .with_context(context)?;
    let block_global = plank_world::ceil_log2(
        u32::try_from(plank_data::translation::BLOCK_STATES.from_26_3.len()).unwrap_or(u32::MAX),
    );
    let biome_global = plank_world::ceil_log2(u32::try_from(biomes.len()).unwrap_or(u32::MAX));
    for (section, y) in decoded.iter().zip(min_section_y..) {
        let checks = [
            (
                "block",
                section.block_bits,
                section.block_palette,
                client_block_bits(section.block_bits, block_global),
            ),
            (
                "biome",
                section.biome_bits,
                section.biome_palette,
                client_biome_bits(section.biome_bits, biome_global),
            ),
        ];
        for (kind, bits, palette, client) in checks {
            ensure!(
                u32::from(bits) == client,
                "{} section {y}: {kind} container sent with {bits} bits per entry, but the \
                 client reads {client}",
                context()
            );
            ensure!(
                palette <= 1 << client,
                "{} section {y}: {kind} palette of {palette} entries for {bits} bits",
                context()
            );
        }
    }
    let mut names = BlockNames::default();
    let sections = decoded
        .iter()
        .zip(min_section_y..)
        .map(|(section, y)| NormalizedSection {
            y,
            blocks: paletted(&section.blocks, |id| names.get(id)),
            biomes: paletted(&section.biomes, |id| biome_name(biomes, id)),
            biome_grid: if section.biomes.len() > SECTION_BIOMES {
                BiomeGrid::Blocks
            } else {
                BiomeGrid::Cells
            },
            noise_biomes: None,
            non_air: Some(section.non_air.cast_unsigned()),
            fluids: Some(section.fluids.cast_unsigned()),
        })
        .collect();

    let min_y = min_section_y.saturating_mul(16);
    let height = section_count * 16;
    let heightmap_bits = plank_world::ceil_log2(u32::try_from(height + 1).unwrap_or(u32::MAX));
    let heightmap_longs = plank_world::BitStorage::word_count(heightmap_bits, COLUMNS);
    let mut heightmaps = BTreeMap::new();
    for heightmap in &packet.chunk.heightmaps {
        if let Some(kind) = HeightmapType::from_network_id(heightmap.kind.0) {
            // The client drops a heightmap of another length and recomputes it.
            ensure!(
                heightmap.data.len() == heightmap_longs,
                "{}: {} heightmap of {} longs, expected {heightmap_longs}",
                context(),
                kind.disk_name(),
                heightmap.data.len()
            );
            let values = decode_heightmap(&words_from_longs(&heightmap.data), min_y, height);
            debug_assert_eq!(values.len(), COLUMNS);
            heightmaps.insert(kind, values);
        }
    }

    let light = normalize_light(&packet.light, section_count + 2).with_context(context)?;

    let types = plank_data::registry::static_registry_for(
        plank_data::GameVersion::V26_3,
        "minecraft:block_entity_type",
    );
    let mut block_entities: Vec<NormalizedBlockEntity> = packet
        .chunk
        .block_entities
        .iter()
        .map(|entity| {
            let id = entity.kind.0;
            let kind = u32::try_from(id)
                .ok()
                .and_then(|id| types.and_then(|r| r.entry(id)))
                .map_or_else(|| format!("?{id}"), str::to_owned);
            NormalizedBlockEntity {
                x: entity.packed_xz >> 4,
                y: i32::from(entity.y),
                z: entity.packed_xz & 0x0F,
                kind,
                nbt: entity.data.0.as_ref().map(crate::disk::canonical_nbt),
            }
        })
        .collect();
    block_entities.sort();

    Ok(NormalizedChunk {
        pos,
        status: FULL.to_owned(),
        min_section_y,
        sections,
        heightmaps,
        light: Some(light),
        block_entities,
        pending_post_processing: 0,
    })
}

/// Light masks and arrays to per-section states (`light_sections = sections + 2`).
pub fn normalize_light(light: &LightData, light_sections: usize) -> Result<ChunkLight> {
    Ok(ChunkLight {
        sky: light_states(
            "sky",
            &light.sky_mask,
            &light.empty_sky_mask,
            &light.sky_light,
            light_sections,
        )?,
        block: light_states(
            "block",
            &light.block_mask,
            &light.empty_block_mask,
            &light.block_light,
            light_sections,
        )?,
    })
}

/// Fails for what Plank's server cannot generate (see module docs).
fn ensure_plank_supports(spec: &WorldSpec) -> Result<()> {
    if spec.generator_settings.is_some() {
        bail!(
            "Plank's server generates only the built-in presets: --generator-settings is only \
             supported by plank-gen and compare-disk"
        );
    }
    Ok(())
}

/// The overworld dimension type.
pub(crate) fn overworld() -> Result<&'static DimensionType> {
    plank_data::dimension::dimension_type(OVERWORLD).context("no overworld dimension type")
}

/// Feet Y of the visited positions (see module docs).
pub(crate) fn feet_y(spec: &WorldSpec) -> Result<i32> {
    match spec.level_type {
        LevelType::Normal
        | LevelType::Amplified
        | LevelType::LargeBiomes
        | LevelType::SingleBiome => Ok(NORMAL_FEET_Y),
        LevelType::Debug | LevelType::FlatAll => {
            bail!(
                "compare-net supports the flat and noise level types, not the debug or flat-all ones"
            )
        }
        LevelType::Flat => {
            let generator = match spec.generator_settings.as_deref() {
                None => FlatGenerator::classic(),
                Some(settings) => crate::plank_source::flat_generator(Some(settings))?,
            };
            Ok(generator.spawn_height(overworld()?))
        }
    }
}

/// Radius of the square awaited around each position.
fn wait_radius(spec: &WorldSpec, view_distance: u8) -> u32 {
    spec.radius.min(u32::from(view_distance.saturating_sub(1)))
}

/// Spawn column `(0, 0)` first, then the extra positions (duplicates dropped).
fn visit_columns(positions: &[ColumnPos]) -> Vec<ColumnPos> {
    let mut columns = vec![ColumnPos { x: 0, z: 0 }];
    for &column in positions {
        if !columns.contains(&column) {
            columns.push(column);
        }
    }
    columns
}

/// The center of a block column.
pub(crate) fn block_center(column: ColumnPos) -> (f64, f64) {
    (f64::from(column.x) + 0.5, f64::from(column.z) + 0.5)
}

/// Every chunk of the square of `radius` around `center`.
pub(crate) fn square(center: ChunkCoord, radius: u32) -> BTreeSet<(i32, i32)> {
    let r = i32::try_from(radius).unwrap_or(i32::MAX);
    let mut chunks = BTreeSet::new();
    for z in center.z.saturating_sub(r)..=center.z.saturating_add(r) {
        for x in center.x.saturating_sub(r)..=center.x.saturating_add(r) {
            chunks.insert((x, z));
        }
    }
    chunks
}

/// What happened at one visited position.
#[derive(Debug, Clone)]
pub(crate) struct Visit {
    column: ColumnPos,
    center: ChunkCoord,
    radius: u32,
    wanted: usize,
    received: usize,
    pub(crate) completed: bool,
    seconds: f64,
    pub(crate) note: Option<String>,
    /// Chunks of the square not received when the wait ended.
    pub(crate) missing: Vec<ChunkCoord>,
}

impl Visit {
    pub(crate) fn describe(&self) -> String {
        let mut text = format!(
            "column ({}, {}): {}/{} chunks of radius {} around chunk {} in {:.1} s{}",
            self.column.x,
            self.column.z,
            self.received,
            self.wanted,
            self.radius,
            self.center,
            self.seconds,
            if self.completed { "" } else { " (TIMEOUT)" }
        );
        if let Some(note) = &self.note {
            let _ = write!(text, "; {note}");
        }
        text
    }
}

/// Joins Paper, waiting out its connection throttle like `tests/differential.rs`.
fn join_paper(runtime: &tokio::runtime::Runtime, addr: SocketAddr) -> Result<PlaySession> {
    join_retrying(runtime, addr, PLAYER_NAME)
}

/// Joins as `name`, waiting out Paper's connection throttle (Plank never throttles).
pub(crate) fn join_retrying(
    runtime: &tokio::runtime::Runtime,
    addr: SocketAddr,
    name: &str,
) -> Result<PlaySession> {
    let mut last = None;
    for attempt in 1..=JOIN_ATTEMPTS {
        match runtime.block_on(PlaySession::join(addr, name, KnownPacks::Echo)) {
            Ok(session) => return Ok(session),
            Err(e) if format!("{e:#}").contains("throttled") => {
                println!(
                    "[worldlab] the server throttled the connection of {name} (attempt {attempt})"
                );
                last = Some(e);
                std::thread::sleep(THROTTLE_WAIT);
            }
            Err(e) => return Err(e.context(format!("joining as {name}"))),
        }
    }
    Err(last
        .unwrap_or_else(|| anyhow::anyhow!("no attempt made"))
        .context("Paper kept throttling the connection"))
}

/// Pumps until the join teleport was received and confirmed; returns whether it was.
pub(crate) async fn wait_spawned(session: &mut PlaySession) -> Result<bool> {
    let id = ids::play::clientbound::PLAYER_POSITION;
    session
        .pump_until(SPAWN_TIMEOUT, &mut |trace| {
            trace.in_state(State::Play).any(|p| p.id == id)
        })
        .await
}

/// Pumps until every chunk of the square around `column` was received (at any time). The
/// wait ends [`SQUARE_TIMEOUT`] after the last chunk packet of any position, or after
/// [`SQUARE_LIMIT`].
pub(crate) async fn wait_square(
    session: &mut PlaySession,
    column: ColumnPos,
    radius: u32,
) -> Result<Visit> {
    let center = ChunkCoord::of_block(column.x, column.z);
    let wanted = square(center, radius);
    let id = ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
    let mut have: BTreeSet<(i32, i32)> = BTreeSet::new();
    let mut scanned = 0;
    let started = Instant::now();
    let last_chunk = std::cell::Cell::new(started);
    let mut done = |trace: &JoinTrace| {
        for packet in trace.packets.get(scanned..).unwrap_or_default() {
            if packet.state == State::Play
                && packet.id == id
                && let Some(pos) = chunk_pos(packet)
            {
                last_chunk.set(Instant::now());
                if wanted.contains(&pos) {
                    have.insert(pos);
                }
            }
        }
        scanned = trace.packets.len();
        have.len() == wanted.len()
    };
    let completed = loop {
        let limit = started + SQUARE_LIMIT;
        let idle_end = last_chunk.get() + SQUARE_TIMEOUT;
        let now = Instant::now();
        let end = limit.min(idle_end);
        if now >= end {
            break done(session.trace());
        }
        // Short slices, so a chunk arriving moves the idle deadline.
        let slice = (end - now).min(Duration::from_secs(1));
        if session.pump_until(slice, &mut done).await? {
            break true;
        }
    };
    let missing = wanted
        .difference(&have)
        .map(|&(x, z)| ChunkCoord::new(x, z))
        .collect();
    Ok(Visit {
        column,
        center,
        radius,
        wanted: wanted.len(),
        received: have.len(),
        completed,
        seconds: started.elapsed().as_secs_f64(),
        note: None,
        missing,
    })
}

/// Normalizes the last `level_chunk_with_light` of every position in a trace, with the
/// `light_update`s received after it applied (block updates are not applied: the network
/// comparison compares what the server generated).
pub(crate) fn normalize_trace(
    trace: &JoinTrace,
    kind: SourceKind,
    label: &str,
    visits: &[Visit],
) -> Result<NormalizedWorld> {
    fold(trace, kind, label, visits, false)
}

/// The client's view at the end of a trace (M8 light parity): the last
/// `level_chunk_with_light` of every position with every `light_update`, `block_update` and
/// `section_blocks_update` received after it applied in arrival order, the way the client
/// applies them (see `apply_light_update`; a block change replaces the state at its
/// position and leaves the section's counts unknown, since the client recounts them).
/// Heightmaps and block entities stay as the chunk packet sent them. Chunks are kept after a
/// `forget_level_chunk`, like the network comparison does.
pub fn fold_trace(trace: &JoinTrace, kind: SourceKind, label: &str) -> Result<NormalizedWorld> {
    fold(trace, kind, label, &[], true)
}

/// One change a packet makes to a chunk the client holds.
enum Change {
    /// A `light_update`.
    Light(LightData),
    /// Block changes: `(world section index, block index y << 8 | z << 4 | x, state id)`.
    Blocks(Vec<(i32, usize, i32)>),
}

/// The chunk and the change of a `block_update` or `section_blocks_update` body.
fn decode_block_change(id: i32, body: &[u8], min_section_y: i32) -> Result<(ChunkCoord, Change)> {
    let local = |x: i32, y: i32, z: i32| {
        usize::try_from(((y & 15) << 8) | ((z & 15) << 4) | (x & 15)).unwrap_or_default()
    };
    if id == ids::play::clientbound::BLOCK_UPDATE {
        let update: BlockUpdate = decode_exact(body)?;
        let pos = update.pos;
        let change = (
            (pos.y >> 4) - min_section_y,
            local(pos.x, pos.y, pos.z),
            update.state.0,
        );
        Ok((
            ChunkCoord::of_block(pos.x, pos.z),
            Change::Blocks(vec![change]),
        ))
    } else {
        let update: SectionBlocksUpdate = decode_exact(body)?;
        let section = update.section;
        let changes = update
            .changes
            .iter()
            .map(|c| {
                let (x, y, z) = (i32::from(c.x), i32::from(c.y), i32::from(c.z));
                (section.y - min_section_y, local(x, y, z), c.state)
            })
            .collect();
        Ok((
            ChunkCoord::new(section.x, section.z),
            Change::Blocks(changes),
        ))
    }
}

/// Applies block changes to a normalized chunk (see [`fold_trace`]).
fn apply_block_changes(
    chunk: &mut NormalizedChunk,
    changes: &[(i32, usize, i32)],
    names: &mut BlockNames,
) -> Result<()> {
    let mut by_section: BTreeMap<usize, Vec<(usize, i32)>> = BTreeMap::new();
    for &(section, index, state) in changes {
        let slot = usize::try_from(section)
            .ok()
            .filter(|&s| s < chunk.sections.len())
            .with_context(|| {
                format!("block change in section index {section}, outside the build height")
            })?;
        by_section.entry(slot).or_default().push((index, state));
    }
    for (slot, changes) in by_section {
        let section = &mut chunk.sections[slot];
        let mut values: Vec<String> = (0..SECTION_BLOCKS)
            .map(|i| section.blocks.get(i).to_owned())
            .collect();
        for (index, state) in changes {
            values[index] =
                u32::try_from(state).map_or_else(|_| format!("?{state}"), |id| names.get(id));
        }
        section.blocks = Paletted::from_values(values);
        section.non_air = None;
        section.fluids = None;
    }
    Ok(())
}

/// What [`scan`] found in a trace.
#[derive(Default)]
struct Scan {
    chunk_packets: usize,
    light_updates: usize,
    block_updates: usize,
    /// Trace index of the last `level_chunk_with_light` of every position.
    last: BTreeMap<ChunkCoord, usize>,
    /// Changes per chunk with their trace index, in arrival order.
    changes: BTreeMap<ChunkCoord, Vec<(usize, Change)>>,
    /// Packets that could not be decoded.
    skipped: Vec<String>,
}

/// Collects the chunk packets and the changes of a trace (`blocks`: block updates too).
fn scan(trace: &JoinTrace, blocks: bool, min_section_y: i32) -> Scan {
    let mut found = Scan::default();
    for (index, packet) in trace.packets.iter().enumerate() {
        if packet.state != State::Play {
            continue;
        }
        match packet.id {
            ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT => {
                found.chunk_packets += 1;
                if let Some((x, z)) = chunk_pos(packet) {
                    found.last.insert(ChunkCoord::new(x, z), index);
                }
            }
            ids::play::clientbound::LIGHT_UPDATE => match decode_light_update(&packet.body) {
                Ok((pos, light)) => {
                    found.light_updates += 1;
                    found
                        .changes
                        .entry(pos)
                        .or_default()
                        .push((index, Change::Light(light)));
                }
                Err(e) => found.skipped.push(format!("light_update #{index}: {e:#}")),
            },
            ids::play::clientbound::BLOCK_UPDATE
            | ids::play::clientbound::SECTION_BLOCKS_UPDATE
                if blocks =>
            {
                match decode_block_change(packet.id, &packet.body, min_section_y) {
                    Ok((pos, change)) => {
                        found.block_updates += 1;
                        found.changes.entry(pos).or_default().push((index, change));
                    }
                    Err(e) => found
                        .skipped
                        .push(format!("{} #{index}: {e:#}", packet.name())),
                }
            }
            _ => {}
        }
    }
    found
}

/// [`normalize_trace`] and [`fold_trace`]: `blocks` also applies block updates.
fn fold(
    trace: &JoinTrace,
    kind: SourceKind,
    label: &str,
    visits: &[Visit],
    blocks: bool,
) -> Result<NormalizedWorld> {
    let dimension = overworld()?;
    let biomes = biome_names(trace)?;
    let (min_section_y, section_count) = (dimension.min_section_y(), dimension.section_count());
    let light_sections = section_count + 2;
    let Scan {
        chunk_packets,
        light_updates,
        block_updates,
        last,
        changes,
        skipped,
    } = scan(trace, blocks, min_section_y);

    let mut world = NormalizedWorld::new(
        SourceInfo {
            kind,
            label: label.to_owned(),
            details: BTreeMap::new(),
        },
        OVERWORLD,
        min_section_y,
        section_count,
    );
    let (mut applied, mut blocks_applied) = (0usize, 0usize);
    let mut names = BlockNames::default();
    for (&pos, &index) in &last {
        let normalized = decode::<LevelChunkWithLight>(&trace.packets[index])
            .and_then(|packet| {
                normalize_chunk_packet(&packet, &biomes, min_section_y, section_count, kind)
            })
            .and_then(|mut chunk| {
                let later = changes.get(&pos).into_iter().flatten();
                for (_, change) in later.filter(|(at, _)| *at > index) {
                    match change {
                        Change::Light(update) => {
                            if let Some(light) = chunk.light.as_mut() {
                                apply_light_update(light, update, light_sections)?;
                                applied += 1;
                            }
                        }
                        Change::Blocks(list) => {
                            apply_block_changes(&mut chunk, list, &mut names)?;
                            blocks_applied += 1;
                        }
                    }
                }
                Ok(chunk)
            });
        match normalized {
            Ok(chunk) => {
                world.chunks.insert(pos, chunk);
            }
            Err(e) => world.skipped.push(SkippedChunk {
                pos,
                reason: format!("{e:#}"),
                unfinished: false,
            }),
        }
    }

    let details = &mut world.source.details;
    details.insert(
        "packets".into(),
        trace.in_state(State::Play).count().to_string(),
    );
    details.insert("chunk_packets".into(), chunk_packets.to_string());
    details.insert("chunks".into(), last.len().to_string());
    details.insert("light_updates".into(), light_updates.to_string());
    details.insert("light_updates_applied".into(), applied.to_string());
    if blocks {
        details.insert("block_updates".into(), block_updates.to_string());
        details.insert("block_updates_applied".into(), blocks_applied.to_string());
    }
    details.insert("biomes".into(), biomes.len().to_string());
    if let Some(uuid) = trace.uuid {
        details.insert("uuid".into(), uuid.to_string());
    }
    for (i, visit) in visits.iter().enumerate() {
        details.insert(format!("visit.{i}"), visit.describe());
    }
    for (i, problem) in skipped.iter().enumerate() {
        details.insert(format!("undecodable.{i}"), problem.clone());
    }
    Ok(world)
}

// Report notes about one capture.
fn capture_notes(world: &NormalizedWorld, seconds: f64) -> Vec<String> {
    let label = &world.source.label;
    let detail = |key: &str| world.source.details.get(key).map_or("?", String::as_str);
    let mut notes = vec![format!(
        "{label}: {} chunk packets for {} chunks ({} normalized, {} skipped), {} light updates \
         ({} applied) in {seconds:.1} s",
        detail("chunk_packets"),
        detail("chunks"),
        world.chunks.len(),
        world.skipped.len(),
        detail("light_updates"),
        detail("light_updates_applied"),
    )];
    notes.extend(
        world
            .source
            .details
            .iter()
            .filter(|(key, _)| key.starts_with("visit.") || key.starts_with("undecodable."))
            .map(|(_, value)| format!("{label} {value}")),
    );
    notes.extend(
        world
            .skipped
            .iter()
            .take(5)
            .map(|s| format!("{label} skipped chunk {}: {}", s.pos, s.reason)),
    );
    notes
}

/// `light_update` body: chunk x and z as `VarInt`s, then the light data.
fn decode_light_update(body: &[u8]) -> Result<(ChunkCoord, LightData)> {
    let mut input = body;
    let x = VarInt::decode(&mut input)?.0;
    let z = VarInt::decode(&mut input)?.0;
    let light = LightData::decode(&mut input)?;
    ensure!(
        input.is_empty(),
        "{} trailing bytes after light_update",
        input.len()
    );
    Ok((ChunkCoord::new(x, z), light))
}

/// Applies a light update like the client: mask → data, empty → zero, neither → unchanged.
fn apply_light_update(light: &mut ChunkLight, update: &LightData, sections: usize) -> Result<()> {
    let update = normalize_light(update, sections)?;
    for (current, new) in light
        .sky
        .iter_mut()
        .zip(update.sky)
        .chain(light.block.iter_mut().zip(update.block))
    {
        if new != LightState::Null {
            *current = new;
        }
    }
    Ok(())
}

/// One kind of light: mask bit → `Data(next array)`, else empty bit → `Empty`, else `Null`.
fn light_states(
    kind: &str,
    mask: &plank_protocol::types::BitSet,
    empty: &plank_protocol::types::BitSet,
    arrays: &[plank_protocol::types::ByteArray],
    sections: usize,
) -> Result<Vec<LightState>> {
    let mut arrays = arrays.iter();
    let mut states = Vec::with_capacity(sections);
    for i in 0..sections {
        states.push(if mask.get(i) {
            let array = arrays
                .next()
                .with_context(|| format!("{kind} light mask bit {i} has no array"))?;
            ensure!(
                array.0.len() == LIGHT_BYTES,
                "{kind} light array of section index {i} has {} bytes",
                array.0.len()
            );
            LightState::Data(array.0.clone())
        } else if empty.get(i) {
            LightState::Empty
        } else {
            LightState::Null
        });
    }
    ensure!(
        arrays.next().is_none(),
        "{kind} light has more arrays than mask bits below {sections}"
    );
    Ok(states)
}

/// The storage width the vanilla client uses for a block container sent with `bits` bits per
/// entry (`Strategy.createForBlockStates`): 1–4 become a 4-bit linear palette, more than 8 the
/// global palette with `global` bits.
fn client_block_bits(bits: u8, global: u32) -> u32 {
    match bits {
        0 => 0,
        1..=4 => 4,
        5..=8 => u32::from(bits),
        _ => global,
    }
}

/// The storage width the vanilla client uses for a biome container (`Strategy.createForBiomes`):
/// 1–3 as sent, more than 3 the global palette with `global` bits.
fn client_biome_bits(bits: u8, global: u32) -> u32 {
    match bits {
        0..=3 => u32::from(bits),
        _ => global,
    }
}

/// Canonical block state names by global id, cached per chunk. Play packet bodies are
/// normalized to canonical tables in every session, so `id` is already canonical.
#[derive(Default)]
struct BlockNames(HashMap<u32, String>);

impl BlockNames {
    fn get(&mut self, id: u32) -> String {
        self.0
            .entry(id)
            .or_insert_with(|| {
                u16::try_from(id)
                    .ok()
                    .and_then(canonical_state_name)
                    .unwrap_or_else(|| format!("?{id}"))
            })
            .clone()
    }
}

/// A biome id through the registry the server sent.
fn biome_name(biomes: &[String], id: u32) -> String {
    usize::try_from(id)
        .ok()
        .and_then(|i| biomes.get(i))
        .cloned()
        .unwrap_or_else(|| format!("?{id}"))
}

/// Builds a [`Paletted`] from raw ids, naming each distinct id once (same result as
/// [`Paletted::from_values`] over the names).
fn paletted(ids: &[u32], mut name: impl FnMut(u32) -> String) -> Paletted {
    let mut palette: Vec<String> = Vec::new();
    let mut by_id: HashMap<u32, u16> = HashMap::new();
    let mut by_name: HashMap<String, u16> = HashMap::new();
    let mut indices = Vec::with_capacity(ids.len());
    for &id in ids {
        let index = if let Some(&index) = by_id.get(&id) {
            index
        } else {
            let text = name(id);
            let index = if let Some(&index) = by_name.get(&text) {
                index
            } else {
                let index = u16::try_from(palette.len()).unwrap_or(u16::MAX);
                palette.push(text.clone());
                by_name.insert(text, index);
                index
            };
            by_id.insert(id, index);
            index
        };
        indices.push(index);
    }
    if palette.len() <= 1 {
        indices.clear();
    }
    Paletted { palette, indices }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use plank_app::game::encode_chunk;
    use plank_protocol::packets::configuration::{RegistryData, RegistryEntry};
    use plank_protocol::packets::play::ChunkBlockEntity;
    use plank_protocol::types::{BitSet, ByteArray, Nbt};
    use plank_protocol::{Encode, decode_exact};
    use plank_testkit::client::Captured;
    use plank_types::{ChunkPos, Identifier};
    use plank_world::{Chunk, LightNibble};

    use super::*;
    use crate::diff::diff_worlds;

    fn spec(radius: u32) -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: crate::settings::DEFAULT_SEED,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(0, 0),
            radius,
        }
    }

    /// The 26.3 biome registry in network id order (the entries the 26.3 session sends).
    fn session_biomes() -> Vec<String> {
        plank_data::registry::synced_registry_for(
            plank_data::GameVersion::V26_3,
            "minecraft:worldgen/biome",
        )
        .unwrap()
        .entries
        .iter()
        .map(|&e| e.to_owned())
        .collect()
    }

    /// The canonical 26.4 biome registry in network id order (the ids a normalized Play
    /// packet body carries, in both a 26.3 and a 26.4 session).
    fn synced_biomes() -> Vec<String> {
        plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .unwrap()
            .entries
            .iter()
            .map(|&e| e.to_owned())
            .collect()
    }

    /// The canonical 26.4 biome id of `name` (for packets encoded before the 26.3 wire
    /// translation in [`wire`]).
    fn canonical_biome(name: &str) -> u32 {
        plank_data::registry::synced_registry("minecraft:worldgen/biome")
            .unwrap()
            .id_of(name)
            .unwrap()
    }

    fn flat_chunk(x: i32, z: i32) -> Chunk {
        FlatGenerator::classic().generate(ChunkPos::new(x, z), overworld().unwrap())
    }

    /// Encodes like the server, translates the canonical packet to the 26.3 session wire,
    /// then decodes it the way `TestClient::read` returns a 26.3 session's Play packet: the
    /// session wire id with the canonical (26.4) body. Tests pass the id from `ids_26_3` and
    /// this body, as a real trace does.
    fn wire(packet: &LevelChunkWithLight) -> (Vec<u8>, LevelChunkWithLight) {
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        let mut full = Vec::new();
        VarInt(plank_protocol::ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT)
            .encode(&mut full)
            .unwrap();
        full.extend_from_slice(&body);
        let adapter = plank_protocol::version::VersionAdapter::explicit(
            plank_data::GameVersion::V26_4,
            plank_data::GameVersion::V26_3,
        );
        let wire = adapter
            .clientbound(plank_protocol::State::Play, &full)
            .unwrap();
        let translated = adapter
            .clientbound_from_session(plank_protocol::State::Play, &wire)
            .unwrap();
        let (_, body) = plank_protocol::frame::split_packet_id(&translated).unwrap();
        let bytes = body.to_vec();
        let decoded = decode_exact(&bytes).unwrap();
        (bytes, decoded)
    }

    fn layer_state(nibble: &LightNibble) -> LightState {
        match nibble {
            LightNibble::Null | LightNibble::Hidden(_) => LightState::Null,
            LightNibble::Uninit => LightState::Empty,
            LightNibble::Init(layer) => LightState::Data(layer.bytes().into_owned()),
        }
    }

    fn array(fill: u8) -> ByteArray {
        ByteArray(vec![fill; LIGHT_BYTES])
    }

    fn bits(indices: &[usize]) -> BitSet {
        let mut set = BitSet::new();
        for &i in indices {
            set.set(i);
        }
        set
    }

    fn light(sky: (&[usize], &[usize], usize), block: (&[usize], &[usize], usize)) -> LightData {
        LightData {
            sky_mask: bits(sky.0),
            block_mask: bits(block.0),
            empty_sky_mask: bits(sky.1),
            empty_block_mask: bits(block.1),
            sky_light: (0..sky.2)
                .map(|i| array(u8::try_from(i + 1).unwrap()))
                .collect(),
            block_light: (0..block.2).map(|_| array(0x21)).collect(),
        }
    }

    #[test]
    fn light_masks_map_to_states() {
        let data = light((&[1, 3], &[0], 2), (&[], &[2], 0));
        let states = normalize_light(&data, 6).unwrap();
        assert_eq!(
            states.sky,
            vec![
                LightState::Empty,
                LightState::Data(vec![1; LIGHT_BYTES]),
                LightState::Null,
                LightState::Data(vec![2; LIGHT_BYTES]),
                LightState::Null,
                LightState::Null,
            ]
        );
        assert_eq!(
            states.block,
            vec![
                LightState::Null,
                LightState::Null,
                LightState::Empty,
                LightState::Null,
                LightState::Null,
                LightState::Null,
            ]
        );
        // The mask bit wins over the empty bit.
        let both = light((&[0], &[0], 1), (&[], &[], 0));
        assert!(matches!(
            normalize_light(&both, 2).unwrap().sky[0],
            LightState::Data(_)
        ));
    }

    #[test]
    fn malformed_light_is_an_error() {
        // A mask bit without an array.
        assert!(normalize_light(&light((&[0, 1], &[], 1), (&[], &[], 0)), 4).is_err());
        // An array without a mask bit (or a bit beyond the light sections).
        assert!(normalize_light(&light((&[0], &[], 2), (&[], &[], 0)), 4).is_err());
        assert!(normalize_light(&light((&[5], &[], 1), (&[], &[], 0)), 4).is_err());
        // A short array.
        let mut short = light((&[0], &[], 1), (&[], &[], 0));
        short.sky_light[0] = ByteArray(vec![0; 10]);
        assert!(normalize_light(&short, 4).is_err());
    }

    #[test]
    fn light_updates_apply_like_the_client() {
        let mut current = normalize_light(&light((&[0, 1], &[2], 2), (&[], &[0], 0)), 4).unwrap();
        let update = light((&[2], &[1], 1), (&[3], &[], 1));
        apply_light_update(&mut current, &update, 4).unwrap();
        assert_eq!(
            current.sky,
            vec![
                LightState::Data(vec![1; LIGHT_BYTES]),
                LightState::Empty,
                LightState::Data(vec![1; LIGHT_BYTES]),
                LightState::Null,
            ]
        );
        assert_eq!(current.block[0], LightState::Empty);
        assert_eq!(current.block[3], LightState::Data(vec![0x21; LIGHT_BYTES]));

        let mut body = Vec::new();
        VarInt(-3).encode(&mut body).unwrap();
        VarInt(7).encode(&mut body).unwrap();
        update.encode(&mut body).unwrap();
        let (pos, decoded) = decode_light_update(&body).unwrap();
        assert_eq!(pos, ChunkCoord::new(-3, 7));
        assert_eq!(decoded, update);
        body.push(0);
        assert!(decode_light_update(&body).is_err());
    }

    #[test]
    fn flat_chunk_packet_normalizes_like_the_generator() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let dimension = overworld().unwrap();
        let chunk = flat_chunk(2, -3);
        let (_, packet) = wire(&encode_chunk(&chunk).unwrap());
        let biomes = synced_biomes();
        let normalized = normalize_chunk_packet(
            &packet,
            &biomes,
            dimension.min_section_y(),
            dimension.section_count(),
            SourceKind::PlankNet,
        )
        .unwrap();

        assert_eq!(normalized.pos, ChunkCoord::new(2, -3));
        assert_eq!(normalized.status, FULL);
        assert_eq!(normalized.min_section_y, -4);
        assert_eq!(normalized.sections.len(), 24);
        let bottom = &normalized.sections[0];
        assert_eq!(bottom.y, -4);
        let at = |y: usize, x: usize, z: usize| bottom.blocks.get(y << 8 | z << 4 | x);
        assert_eq!(at(0, 0, 0), "minecraft:bedrock");
        assert_eq!(at(1, 5, 9), "minecraft:dirt");
        assert_eq!(at(2, 15, 15), "minecraft:dirt");
        assert_eq!(at(3, 7, 3), "minecraft:grass_block[snowy=false]");
        assert_eq!(at(4, 0, 0), "minecraft:air");
        assert_eq!(bottom.blocks.palette.len(), 4);
        assert_eq!(bottom.non_air, Some(1024));
        assert_eq!(bottom.fluids, Some(0));
        for section in &normalized.sections[1..] {
            assert_eq!(section.blocks, Paletted::single("minecraft:air"));
            assert_eq!(section.non_air, Some(0));
        }
        assert!(
            normalized
                .sections
                .iter()
                .all(|s| s.biomes == Paletted::single("minecraft:plains"))
        );
        assert_eq!(normalized.heightmaps.len(), 3);
        assert!(
            normalized
                .heightmaps
                .values()
                .all(|h| *h == vec![-60; COLUMNS])
        );

        // Light exactly as Plank's encoder maps its layers.
        let light = normalized.light.as_ref().unwrap();
        assert_eq!(light.sky.len(), 26);
        let expected_sky: Vec<_> = chunk.light().sky().iter().map(layer_state).collect();
        let expected_block: Vec<_> = chunk.light().block().iter().map(layer_state).collect();
        assert_eq!(light.sky, expected_sky);
        assert_eq!(light.block, expected_block);
        assert!(light.sky.iter().any(|s| matches!(s, LightState::Data(_))));
        assert!(normalized.block_entities.is_empty());
    }

    #[test]
    fn a_26_3_session_trace_uses_canonical_block_and_biome_ids() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut chunk = flat_chunk(0, 0);
        chunk.set_block(1, -60, 1, state_of("minecraft:sunflower"));
        let (body, _) = wire(&encode_chunk(&chunk).unwrap());
        let trace = synthetic_trace(vec![(ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT, body)]);
        let world = fold_trace(&trace, SourceKind::PlankNet, "plank").unwrap();
        let chunk = &world.chunks[&ChunkCoord::new(0, 0)];
        assert_eq!(
            chunk.sections[0].blocks.get((4 << 8) | (1 << 4) | 1),
            "minecraft:sunflower[half=lower]"
        );
        assert!(
            chunk
                .sections
                .iter()
                .all(|s| s.biomes == Paletted::single("minecraft:plains"))
        );
    }

    #[test]
    fn block_entities_and_unknown_ids() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let mut packet = encode_chunk(&flat_chunk(0, 0)).unwrap();
        let chest = plank_data::registry::static_registry("minecraft:block_entity_type")
            .unwrap()
            .id_of("minecraft:chest")
            .unwrap();
        packet.chunk.block_entities = vec![
            ChunkBlockEntity {
                packed_xz: 0x3A,
                y: -60,
                kind: VarInt(i32::try_from(chest).unwrap()),
                data: Nbt(None),
            },
            ChunkBlockEntity {
                packed_xz: 0x00,
                y: -61,
                kind: VarInt(100_000),
                data: Nbt(None),
            },
        ];
        let (_, packet) = wire(&packet);
        // Only the first biome is known: plains becomes `?<canonical plains id>`.
        let biomes = vec!["minecraft:badlands".to_owned()];
        let normalized =
            normalize_chunk_packet(&packet, &biomes, -4, 24, SourceKind::PaperNet).unwrap();
        assert_eq!(
            normalized.block_entities,
            vec![
                NormalizedBlockEntity {
                    x: 0,
                    y: -61,
                    z: 0,
                    kind: "?100000".into(),
                    nbt: None,
                },
                NormalizedBlockEntity {
                    x: 3,
                    y: -60,
                    z: 10,
                    kind: "minecraft:chest".into(),
                    nbt: None,
                },
            ]
        );
        assert_eq!(
            normalized.sections[0].biomes,
            Paletted::single(format!("?{}", canonical_biome("minecraft:plains")))
        );
        // Too few sections for the data: an error, not a panic.
        assert!(normalize_chunk_packet(&packet, &biomes, -4, 25, SourceKind::PaperNet).is_err());
    }

    #[test]
    fn paletted_matches_from_values() {
        let ids = [7, 3, 7, 7, 9, 3];
        let p = paletted(&ids, |id| format!("n{id}"));
        let expected = Paletted::from_values(ids.iter().map(|id| format!("n{id}")));
        assert_eq!(p, expected);
        // Two ids with the same name share one palette entry.
        let merged = paletted(&[1, 2, 1], |_| "same".to_owned());
        assert_eq!(merged, Paletted::single("same"));
    }

    /// A trace like a real session: configuration with the biome registry, then play packets.
    fn synthetic_trace(play: Vec<(i32, Vec<u8>)>) -> JoinTrace {
        let registry = RegistryData {
            registry: Identifier::parse("minecraft:worldgen/biome").unwrap(),
            entries: session_biomes()
                .iter()
                .map(|name| RegistryEntry {
                    id: Identifier::parse(name).unwrap(),
                    data: None,
                })
                .collect(),
        };
        let mut body = Vec::new();
        registry.encode(&mut body).unwrap();
        let mut packets = vec![Captured {
            state: State::Configuration,
            id: ids::configuration::clientbound::REGISTRY_DATA,
            body,
            version: plank_data::GameVersion::V26_3,
        }];
        packets.extend(play.into_iter().map(|(id, body)| Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }));
        JoinTrace {
            packets,
            version: plank_data::GameVersion::V26_3,
            uuid: None,
            chunks: 0,
        }
    }

    #[test]
    fn traces_keep_the_last_packet_and_apply_later_light_updates() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let chunk_id = ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
        let light_id = ids::play::clientbound::LIGHT_UPDATE;
        let (first, _) = wire(&encode_chunk(&flat_chunk(1, 1)).unwrap());
        let original = encode_chunk(&flat_chunk(1, 1)).unwrap();
        assert!(!original.light.empty_block_mask.is_empty());
        let mut changed = original.clone();
        // The second packet of (1, 1) carries no block light at all (every state `Null`).
        changed.light.empty_block_mask = bits(&[]);
        let (second, _) = wire(&changed);
        let (other, _) = wire(&encode_chunk(&flat_chunk(-1, 0)).unwrap());

        let update_for = |x: i32, z: i32, data: &LightData| {
            let mut body = Vec::new();
            VarInt(x).encode(&mut body).unwrap();
            VarInt(z).encode(&mut body).unwrap();
            data.encode(&mut body).unwrap();
            body
        };
        let earlier = update_for(-1, 0, &light((&[], &[], 0), (&[1], &[], 1)));
        let later = update_for(1, 1, &light((&[], &[], 0), (&[1], &[], 1)));

        let trace = synthetic_trace(vec![
            (light_id, earlier),
            (chunk_id, first),
            (chunk_id, other),
            (chunk_id, second),
            (light_id, later),
            (chunk_id, vec![1, 2, 3, 4, 5, 6, 7, 8]),
        ]);
        let visit = Visit {
            column: ColumnPos { x: 0, z: 0 },
            center: ChunkCoord::new(0, 0),
            radius: 1,
            wanted: 9,
            received: 2,
            completed: false,
            seconds: 1.0,
            note: None,
            missing: vec![ChunkCoord::new(0, 0)],
        };
        let world = normalize_trace(
            &trace,
            SourceKind::PaperNet,
            "paper",
            std::slice::from_ref(&visit),
        )
        .unwrap();
        let capture = net_capture(world.clone(), &[visit]);
        assert_eq!(capture.awaited.len(), 9);
        assert!(capture.late[&ChunkCoord::new(0, 0)].contains("within 1 s"));
        assert_eq!(world.chunks.len(), 2);
        assert_eq!(world.skipped.len(), 1);
        assert_eq!(
            world.skipped[0].pos,
            ChunkCoord::new(0x0102_0304, 0x0506_0708)
        );
        // The later update reached (1, 1); the earlier one predates (-1, 0)'s packet.
        let block = &world.chunks[&ChunkCoord::new(1, 1)]
            .light
            .as_ref()
            .unwrap()
            .block;
        assert_eq!(block[1], LightState::Data(vec![0x21; LIGHT_BYTES]));
        assert!(
            block
                .iter()
                .enumerate()
                .all(|(i, s)| i == 1 || *s == LightState::Null),
            "the last packet of (1, 1) must win: {block:?}"
        );
        let other_block = &world.chunks[&ChunkCoord::new(-1, 0)]
            .light
            .as_ref()
            .unwrap()
            .block;
        assert!(!matches!(other_block[1], LightState::Data(_)));
        let details = &world.source.details;
        assert_eq!(details["chunk_packets"], "4");
        assert_eq!(details["light_updates"], "2");
        assert_eq!(details["light_updates_applied"], "1");
        assert!(
            details["visit.0"].contains("2/9 chunks") && details["visit.0"].contains("TIMEOUT")
        );
        let notes = capture_notes(&world, 2.0);
        assert!(
            notes[0].starts_with("paper: 4 chunk packets for 3 chunks (2 normalized, 1 skipped)")
        );
    }

    fn light_update_body(x: i32, z: i32, data: &LightData) -> Vec<u8> {
        let mut body = Vec::new();
        VarInt(x).encode(&mut body).unwrap();
        VarInt(z).encode(&mut body).unwrap();
        data.encode(&mut body).unwrap();
        body
    }

    fn block_update_body(x: i32, y: i32, z: i32, state: u16) -> Vec<u8> {
        let mut body = Vec::new();
        BlockUpdate {
            pos: plank_types::BlockPos::new(x, y, z),
            state: VarInt(i32::from(state)),
        }
        .encode(&mut body)
        .unwrap();
        body
    }

    /// The fold applies block and light updates after the chunk packet, in order, and only
    /// to the chunk they name; the network comparison's normalization ignores block updates.
    #[test]
    fn fold_applies_block_and_light_updates_in_order() {
        use plank_protocol::packets::play::SectionBlockChange;
        plank_mojang::testing::install_registries().expect("official server jar");
        let chunk_id = ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
        let light_id = ids::play::clientbound::LIGHT_UPDATE;
        let block_id = ids::play::clientbound::BLOCK_UPDATE;
        let section_id = ids::play::clientbound::SECTION_BLOCKS_UPDATE;
        let glowstone = state_of("minecraft:glowstone");
        let stone = state_of("minecraft:stone");
        let (packet, _) = wire(&encode_chunk(&flat_chunk(1, 0)).unwrap());
        let (other, _) = wire(&encode_chunk(&flat_chunk(0, 0)).unwrap());
        let stone = i32::from(stone);
        let mut sections = Vec::new();
        SectionBlocksUpdate {
            section: plank_types::SectionPos::new(1, -4, 0),
            changes: vec![
                SectionBlockChange {
                    x: 2,
                    y: 4,
                    z: 3,
                    state: stone,
                },
                SectionBlockChange {
                    x: 5,
                    y: 4,
                    z: 3,
                    state: stone,
                },
            ],
        }
        .encode(&mut sections)
        .unwrap();
        let block_light = light((&[], &[], 0), (&[1], &[], 1));
        let trace = synthetic_trace(vec![
            // Before the chunk packet: dropped, like a light update before it.
            (block_id, block_update_body(16, -60, 0, glowstone)),
            (chunk_id, packet),
            (chunk_id, other),
            (block_id, block_update_body(24, -60, 8, glowstone)),
            (section_id, sections),
            (light_id, light_update_body(1, 0, &block_light)),
            // The later update of the same block wins.
            (block_id, block_update_body(16 + 5, -60, 3, glowstone)),
        ]);
        let folded = fold_trace(&trace, SourceKind::PlankNet, "plank").unwrap();
        let chunk = &folded.chunks[&ChunkCoord::new(1, 0)];
        // y -60 is y 4 of section -4 (index 0 of the world's 24 sections).
        let section = &chunk.sections[0];
        let at = |x: usize, y: usize, z: usize| section.blocks.get(y << 8 | z << 4 | x);
        assert_eq!(at(8, 4, 8), "minecraft:glowstone");
        assert_eq!(at(2, 4, 3), "minecraft:stone");
        assert_eq!(at(5, 4, 3), "minecraft:glowstone");
        assert_eq!(at(0, 4, 0), "minecraft:air");
        assert_eq!((section.non_air, section.fluids), (None, None));
        assert!(chunk.sections[1].non_air.is_some());
        let block = &chunk.light.as_ref().unwrap().block;
        assert_eq!(block[1], LightState::Data(vec![0x21; LIGHT_BYTES]));
        // Chunk (0, 0) is untouched.
        let untouched = &folded.chunks[&ChunkCoord::new(0, 0)];
        assert_eq!(untouched.sections[0].blocks.get(4 << 8), "minecraft:air");
        let details = &folded.source.details;
        assert_eq!(details["block_updates"], "4");
        assert_eq!(details["block_updates_applied"], "3");
        assert_eq!(details["light_updates_applied"], "1");
        // Without the fold, block updates are ignored.
        let plain = normalize_trace(&trace, SourceKind::PlankNet, "plank", &[]).unwrap();
        let plain_section = &plain.chunks[&ChunkCoord::new(1, 0)].sections[0];
        assert_eq!(
            plain_section.blocks.get(4 << 8 | 8 << 4 | 8),
            "minecraft:air"
        );
        assert!(plain_section.non_air.is_some());
    }

    /// A changed block or light value on one side folds into exactly one difference.
    #[test]
    fn folded_differences_are_reported() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let chunk_id = ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
        let light_id = ids::play::clientbound::LIGHT_UPDATE;
        let block_id = ids::play::clientbound::BLOCK_UPDATE;
        let glowstone = state_of("minecraft:glowstone");
        let (packet, _) = wire(&encode_chunk(&flat_chunk(0, 0)).unwrap());
        let mut data = vec![0u8; LIGHT_BYTES];
        data[100] = 0x0E;
        let update = |bytes: Vec<u8>| LightData {
            sky_mask: bits(&[]),
            block_mask: bits(&[1]),
            empty_sky_mask: bits(&[]),
            empty_block_mask: bits(&[]),
            sky_light: Vec::new(),
            block_light: vec![ByteArray(bytes)],
        };
        let side = |light: LightData, state: u16, kind: SourceKind| {
            let trace = synthetic_trace(vec![
                (chunk_id, packet.clone()),
                (block_id, block_update_body(3, -60, 4, state)),
                (light_id, light_update_body(0, 0, &light)),
            ]);
            fold_trace(&trace, kind, kind.name()).unwrap()
        };
        let paper = side(update(data.clone()), glowstone, SourceKind::PaperNet);
        let same = side(update(data.clone()), glowstone, SourceKind::PlankNet);
        assert!(compare_folded(&paper, &same).categories.is_empty());

        let mut other_light = data.clone();
        other_light[100] = 0x0D;
        let report = compare_folded(
            &paper,
            &side(update(other_light), glowstone, SourceKind::PlankNet),
        );
        let (category, count, example) = only_category(&report);
        assert_eq!(
            (category, count),
            (crate::diff::Category::BlockLightLevel, 1)
        );
        // Byte 100, low nibble: index 200 of light section 1 (section y -4): x 8, z 12, y 0.
        assert_eq!(example.block, Some([8, -64, 12]));

        let stone = state_of("minecraft:stone");
        let report = compare_folded(&paper, &side(update(data), stone, SourceKind::PlankNet));
        let (category, count, example) = only_category(&report);
        assert_eq!((category, count), (crate::diff::Category::BlockState, 1));
        assert_eq!(example.block, Some([3, -60, 4]));
    }

    fn compare_folded(paper: &NormalizedWorld, plank: &NormalizedWorld) -> DiffReport {
        diff_worlds(
            paper,
            plank,
            Scope::Net,
            "fold",
            &crate::settings::DiffOptions::default(),
            &KnownDifferences::default(),
        )
    }

    #[test]
    fn biome_names_come_from_the_trace() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let trace = synthetic_trace(Vec::new());
        let names = biome_names(&trace).unwrap();
        assert_eq!(
            names[canonical_biome("minecraft:plains") as usize],
            "minecraft:plains"
        );
        assert!(biome_names(&JoinTrace::default()).is_err());
    }

    #[test]
    fn positions_and_squares() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let columns = visit_columns(&[ColumnPos { x: 0, z: 0 }, ColumnPos { x: -20, z: 5 }]);
        assert_eq!(
            columns,
            vec![ColumnPos { x: 0, z: 0 }, ColumnPos { x: -20, z: 5 }]
        );
        assert_eq!(block_center(ColumnPos { x: -20, z: 5 }), (-19.5, 5.5));
        assert_eq!(square(ChunkCoord::new(-2, 1), 1).len(), 9);
        assert!(square(ChunkCoord::new(-2, 1), 1).contains(&(-3, 2)));
        assert_eq!(wait_radius(&spec(8), 6), 5);
        assert_eq!(wait_radius(&spec(2), 6), 2);
        assert_eq!(wait_radius(&spec(8), 0), 0);
        assert_eq!(feet_y(&spec(1)).unwrap(), -60);
    }

    #[test]
    fn unsupported_worlds_are_refused() {
        let mut normal = spec(1);
        normal.level_type = LevelType::Normal;
        assert!(ensure_plank_supports(&normal).is_ok());
        let mut custom = spec(1);
        custom.generator_settings = Some("{}".into());
        assert!(ensure_plank_supports(&custom).is_err());
        assert!(start_plank(&custom, 4).is_err());
        assert!(ensure_plank_supports(&spec(1)).is_ok());
    }

    /// The whole Plank side without Docker: start Plank, visit spawn and a far column, and
    /// check every chunk received is the classic flat chunk.
    #[test]
    fn plank_capture_visits_every_position() {
        let world = spec(8);
        let server = start_plank(&world, 4).unwrap();
        let far = ColumnPos { x: 200, z: -40 };
        let captured = capture_plank(server.local_addr(), &world, 4, &[far]);
        server.shutdown();
        let capture = captured.unwrap();
        assert!(capture.late.is_empty(), "{:?}", capture.late);
        assert_eq!(capture.awaited.len(), 2 * 49);
        let captured = capture.world;
        assert_eq!(captured.source.kind, SourceKind::PlankNet);
        assert!(captured.skipped.is_empty(), "{:?}", captured.skipped);
        // Radius min(8, 4 - 1) = 3 around (0, 0) and around chunk (12, -3).
        for center in [ChunkCoord::new(0, 0), ChunkCoord::of_block(far.x, far.z)] {
            for (x, z) in square(center, 3) {
                assert!(
                    captured.chunks.contains_key(&ChunkCoord::new(x, z)),
                    "missing ({x}, {z})"
                );
            }
        }
        let details = &captured.source.details;
        assert!(
            !details["visit.0"].contains("TIMEOUT"),
            "{}",
            details["visit.0"]
        );
        assert!(
            !details["visit.1"].contains("TIMEOUT"),
            "{}",
            details["visit.1"]
        );
        for chunk in captured.chunks.values() {
            let bottom = &chunk.sections[0];
            assert_eq!(
                bottom.blocks.get(3 << 8),
                "minecraft:grass_block[snowy=false]"
            );
            assert!(chunk.heightmaps.values().all(|h| *h == vec![-60; COLUMNS]));
        }
    }

    /// The packet normalization agrees with the generator normalization of the same chunk.
    #[test]
    fn packet_normalization_equals_the_generator_normalization() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let dimension = overworld().unwrap();
        for (x, z) in [(0, 0), (-5, 7)] {
            let chunk = flat_chunk(x, z);
            let (_, packet) = wire(&encode_chunk(&chunk).unwrap());
            let from_packet = normalize_chunk_packet(
                &packet,
                &synced_biomes(),
                dimension.min_section_y(),
                dimension.section_count(),
                SourceKind::PlankNet,
            )
            .unwrap();
            let from_generator = crate::plank_source::normalize_plank_chunk(&chunk);
            assert_eq!(from_packet.sections, from_generator.sections);
            assert_eq!(from_packet.heightmaps, from_generator.heightmaps);
            assert_eq!(from_packet.light, from_generator.light);
            assert_eq!(from_packet.block_entities, from_generator.block_entities);
        }
    }

    /// A one-chunk world from a packet, after a wire round trip and `normalize_chunk_packet`.
    fn packet_world(packet: &LevelChunkWithLight, kind: SourceKind) -> NormalizedWorld {
        let dimension = overworld().unwrap();
        let (_, packet) = wire(packet);
        let normalized = normalize_chunk_packet(
            &packet,
            &synced_biomes(),
            dimension.min_section_y(),
            dimension.section_count(),
            kind,
        )
        .unwrap();
        let source = SourceInfo {
            kind,
            label: kind.name().to_owned(),
            details: BTreeMap::new(),
        };
        let mut world = NormalizedWorld::new(
            source,
            OVERWORLD,
            dimension.min_section_y(),
            dimension.section_count(),
        );
        world.chunks.insert(normalized.pos, normalized);
        world
    }

    /// Diffs two packets as Paper (left) and Plank (right).
    fn compare_packets(paper: &LevelChunkWithLight, plank: &LevelChunkWithLight) -> DiffReport {
        diff_worlds(
            &packet_world(paper, SourceKind::PaperNet),
            &packet_world(plank, SourceKind::PlankNet),
            Scope::Net,
            TITLE,
            &crate::settings::DiffOptions::default(),
            &KnownDifferences::default(),
        )
    }

    /// Diffs the packets Plank's encoder makes of two chunks.
    fn compare_chunks(paper: &Chunk, plank: &Chunk) -> DiffReport {
        compare_packets(&encode_chunk(paper).unwrap(), &encode_chunk(plank).unwrap())
    }

    /// The only category of a report, its count and first example.
    fn only_category(report: &DiffReport) -> (crate::diff::Category, u64, crate::diff::Example) {
        assert_eq!(report.categories.len(), 1, "{:#?}", report.categories);
        let diff = &report.categories[0];
        (diff.category, diff.count, diff.examples[0].clone())
    }

    fn state_of(name: &str) -> u16 {
        plank_data::blocks::default_state(name).unwrap()
    }

    // Guards against false negatives on the network path: a single changed block (also
    // through the direct global palette), biome, heightmap value or light nibble must come out
    // of encode -> wire -> `normalize_chunk_packet` and be reported once, at its position.
    // Chunk (4, -1) covers block x 64..79, z -16..-1.

    #[test]
    fn single_packet_block_changes_are_reported() {
        use crate::diff::{Category, Verdict};
        plank_mojang::testing::install_registries().expect("official server jar");
        let original = flat_chunk(4, -1);
        assert_eq!(
            compare_chunks(&original, &original).verdict(),
            Verdict::Equal
        );

        // One block below the surface (heightmaps, counts and light stay the same).
        let mut changed = original.clone();
        changed.set_block(7, -62, 9, state_of("minecraft:stone"));
        let (category, count, example) = only_category(&compare_chunks(&changed, &original));
        assert_eq!((category, count), (Category::BlockState, 1));
        assert_eq!(example.block, Some([64 + 7, -62, -16 + 9]));
        assert_eq!(
            (example.left.as_str(), example.right.as_str()),
            ("minecraft:stone", "minecraft:dirt")
        );

        // A section with 300 distinct states is sent with the direct (global) palette; one
        // block of it changed is still found.
        let note_block = plank_data::blocks::block("minecraft:note_block").unwrap();
        let states: Vec<u16> = (0..note_block.state_count())
            .filter_map(|offset| {
                let state = u16::try_from(usize::from(note_block.first_state) + offset).ok()?;
                plank_data::translation::BLOCK_STATES
                    .to_26_3(u32::from(state))
                    .map(|_| state)
            })
            .collect();
        assert!(states.len() >= 300, "need 300 states the 26.3 client knows");
        let mut many = original.clone();
        for index in 0..4096u16 {
            let (x, y, z) = (
                usize::from(index & 15),
                i32::from(index >> 8),
                usize::from((index >> 4) & 15),
            );
            many.set_block(x, 96 + y, z, states[usize::from(index) % 300]);
        }
        let mut changed = many.clone();
        changed.set_block(5, 96 + 7, 11, state_of("minecraft:stone"));
        let (category, count, example) = only_category(&compare_chunks(&changed, &many));
        assert_eq!((category, count), (Category::BlockState, 1));
        assert_eq!(example.block, Some([64 + 5, 96 + 7, -16 + 11]));
        assert_eq!(example.left, "minecraft:stone");
        assert!(example.right.starts_with("minecraft:note_block["));
    }

    #[test]
    fn single_packet_biome_light_and_heightmap_changes_are_reported() {
        use crate::diff::Category;
        plank_mojang::testing::install_registries().expect("official server jar");
        let original = flat_chunk(4, -1);

        // One biome cell (x 68, y 136, z -4: cell 1, 2, 3 of section 8).
        let desert = synced_biomes()
            .iter()
            .position(|b| b == "minecraft:desert")
            .and_then(|id| u32::try_from(id).ok())
            .unwrap();
        let mut changed = original.clone();
        changed.section_mut(12).unwrap().set_biome(1, 2, 3, desert);
        let (category, count, example) = only_category(&compare_chunks(&changed, &original));
        assert_eq!((category, count), (Category::Biome, 1));
        assert_eq!(example.block, Some([64 + 4, 128 + 8, -16 + 12]));
        assert_eq!(example.left, "minecraft:desert");

        // One sky light nibble (x 65, y -48, z -16: section -3, full sky light).
        let mut changed = original.clone();
        let mut sky = changed.light().sky().to_vec();
        let mut layer = sky[2].layer().unwrap().clone();
        layer.set(1, 0, 0, 3);
        sky[2] = LightNibble::Init(layer);
        let block = changed.light().block().to_vec();
        changed.set_light(plank_world::ChunkLight::new(
            plank_world::LightOrigin::Computed,
            sky,
            block,
        ));
        let (category, count, example) = only_category(&compare_chunks(&changed, &original));
        assert_eq!((category, count), (Category::SkyLightLevel, 1));
        assert_eq!(example.block, Some([64 + 1, -48, -16]));
        assert_eq!((example.left.as_str(), example.right.as_str()), ("3", "15"));

        // One heightmap value in the packet itself (column 0 one block higher).
        let encoded = encode_chunk(&original).unwrap();
        let mut packet = encoded.clone();
        packet.chunk.heightmaps[0].data[0] += 1;
        let kind = HeightmapType::from_network_id(packet.chunk.heightmaps[0].kind.0).unwrap();
        let (category, count, example) = only_category(&compare_packets(&packet, &encoded));
        assert_eq!((category, count), (Category::Heightmap(kind), 1));
        assert_eq!(example.block, Some([64, -60, -16]));
        assert_eq!(
            (example.left.as_str(), example.right.as_str()),
            ("-59", "-60")
        );
    }

    /// Plank against itself through the differ: everything equal.
    #[test]
    fn plank_against_itself_is_equal() {
        let world = spec(2);
        let first = start_plank(&world, 3).unwrap();
        let left = capture_plank(first.local_addr(), &world, 3, &[]);
        first.shutdown();
        let second = start_plank(&world, 3).unwrap();
        let right = capture_plank(second.local_addr(), &world, 3, &[]);
        second.shutdown();
        let (left, right) = (left.unwrap(), right.unwrap());
        let report = compare_captures(
            &left,
            &right,
            &crate::settings::DiffOptions::default(),
            &KnownDifferences::default(),
        );
        assert!(report.chunks_compared >= 9);
        assert_eq!(report.verdict(), crate::diff::Verdict::Equal);

        // A chunk of the awaited square that one side could not decode, and one that arrived
        // late, both fail although `chunk.only_*` is known.
        let known =
            KnownDifferences::load(&crate::util::default_known_differences()).unwrap_or_default();
        let mut broken = right.clone();
        let center = ChunkCoord::new(0, 0);
        broken.world.chunks.remove(&center);
        broken.world.skipped.push(SkippedChunk {
            pos: center,
            reason: "malformed packet".to_owned(),
            unfinished: false,
        });
        let report = compare_captures(
            &left,
            &broken,
            &crate::settings::DiffOptions::default(),
            &known,
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::Different);
        let skipped = report
            .category(crate::diff::Category::ChunkSkipped)
            .unwrap();
        assert!(skipped.known.is_none());
        assert!(report.category(crate::diff::Category::OnlyLeft).is_none());

        let mut never_sent = right.clone();
        never_sent.world.chunks.remove(&ChunkCoord::new(1, -1));
        never_sent
            .late
            .insert(ChunkCoord::new(1, -1), "TIMEOUT".to_owned());
        let report = compare_captures(
            &left,
            &never_sent,
            &crate::settings::DiffOptions::default(),
            &known,
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::Different);
        let missing = report
            .category(crate::diff::Category::ChunkMissing)
            .unwrap();
        assert_eq!(missing.count, 1);
        assert!(missing.known.is_none());
    }

    /// Writes one raw section: counts, then a block and a biome container with the given
    /// bits, palette and number of (zero) longs.
    fn raw_section(out: &mut Vec<u8>, blocks: (u8, &[u32], usize), biomes: (u8, &[u32], usize)) {
        0i16.encode(out).unwrap();
        0i16.encode(out).unwrap();
        for (bits, palette, longs) in [blocks, biomes] {
            bits.encode(out).unwrap();
            if bits == 0 {
                VarInt(i32::try_from(palette[0]).unwrap())
                    .encode(out)
                    .unwrap();
                continue;
            }
            if !palette.is_empty() {
                VarInt(i32::try_from(palette.len()).unwrap())
                    .encode(out)
                    .unwrap();
                for &id in palette {
                    VarInt(i32::try_from(id).unwrap()).encode(out).unwrap();
                }
            }
            for _ in 0..longs {
                0u64.encode(out).unwrap();
            }
        }
    }

    /// A flat chunk packet whose bottom section is replaced by a raw one (the other 23 are
    /// air / plains).
    fn packet_with_section(
        blocks: (u8, &[u32], usize),
        biomes: (u8, &[u32], usize),
    ) -> LevelChunkWithLight {
        let plains = canonical_biome("minecraft:plains");
        assert_eq!(
            synced_biomes()[canonical_biome("minecraft:plains") as usize],
            "minecraft:plains"
        );
        let mut data = Vec::new();
        raw_section(&mut data, blocks, biomes);
        for _ in 1..24 {
            raw_section(&mut data, (0, &[0], 0), (0, &[plains], 0));
        }
        let mut packet = encode_chunk(&flat_chunk(0, 0)).unwrap();
        packet.chunk.sections.0 = data;
        packet
    }

    fn normalize_raw(packet: &LevelChunkWithLight) -> Result<NormalizedChunk> {
        // The malformed-width cases are built in canonical space; encode/decode them
        // structurally without the 26.3 session translation.
        let mut bytes = Vec::new();
        packet.encode(&mut bytes).unwrap();
        let packet = decode_exact::<LevelChunkWithLight>(&bytes).unwrap();
        normalize_chunk_packet(&packet, &synced_biomes(), -4, 24, SourceKind::PlankNet)
    }

    /// Bit widths and palettes the vanilla client would read differently than sent are
    /// refused (the testkit decoder alone would accept them), so an encoder regression cannot
    /// compare equal.
    #[test]
    fn container_widths_the_client_misreads_are_refused() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let stone = u32::from(state_of("minecraft:stone"));
        let biome_global = plank_world::ceil_log2(u32::try_from(synced_biomes().len()).unwrap());
        let biome_global_bits = u8::try_from(biome_global).unwrap();
        assert!(biome_global_bits > 3, "the biome registry is large");
        let biome_longs = 64usize.div_ceil(64 / usize::from(biome_global_bits));
        // Plains is canonical biome id; the fixture wire translation sends 41.
        let plains = [canonical_biome("minecraft:plains")];
        let plains = &plains[..];
        // Valid: 4-bit linear, 8-bit hash map, 16-bit global; biomes 2-bit linear and global.
        for blocks in [
            (4u8, &[0, stone][..], 256usize),
            (8, &[0, stone][..], 512),
            (16, &[][..], 1024),
        ] {
            normalize_raw(&packet_with_section(blocks, (0, plains, 0))).unwrap();
        }
        normalize_raw(&packet_with_section(
            (0, &[0], 0),
            (2, &[plains[0], 1][..], 2),
        ))
        .unwrap();
        normalize_raw(&packet_with_section(
            (0, &[0], 0),
            (biome_global_bits, &[][..], biome_longs),
        ))
        .unwrap();

        // 2 bits with 128 longs: decodable as sent, but the client reads 4-bit storage.
        let error =
            normalize_raw(&packet_with_section((2, &[0, stone], 128), (0, plains, 0))).unwrap_err();
        assert!(
            format!("{error:#}").contains("sent with 2 bits per entry, but the client reads 4")
        );
        // A direct palette narrower than the global one.
        let error =
            normalize_raw(&packet_with_section((15, &[], 1024), (0, plains, 0))).unwrap_err();
        assert!(
            format!("{error:#}").contains("client reads 16"),
            "{error:#}"
        );
        // 17 palette entries for 4 bits.
        let palette: Vec<u32> = (0..17).collect();
        let error =
            normalize_raw(&packet_with_section((4, &palette, 256), (0, plains, 0))).unwrap_err();
        assert!(
            format!("{error:#}").contains("palette of 17 entries"),
            "{error:#}"
        );
        // Biomes: 4 bits is the global palette for the client; 5 entries for 2 bits.
        let error = normalize_raw(&packet_with_section((0, &[0], 0), (4, &[][..], 4))).unwrap_err();
        assert!(format!("{error:#}").contains("biome container sent with 4 bits"));
        let error = normalize_raw(&packet_with_section(
            (0, &[0], 0),
            (2, &[plains[0], 1, 2, 3, 4][..], 2),
        ))
        .unwrap_err();
        assert!(format!("{error:#}").contains("biome palette of 5 entries"));

        // A heightmap of the wrong length is dropped by the client: refused here.
        let mut packet = encode_chunk(&flat_chunk(0, 0)).unwrap();
        packet.chunk.heightmaps[0].data.pop();
        let error = normalize_raw(&packet).unwrap_err();
        assert!(format!("{error:#}").contains("heightmap of 36 longs, expected 37"));
    }

    /// The real comparison against a throwaway Paper container (spawn and one far column).
    /// Run with `cargo test -p plank-worldlab --lib net::tests::compare_net_against_paper --
    /// --ignored --nocapture`.
    #[test]
    #[ignore = "needs Docker (starts a throwaway Paper container)"]
    fn compare_net_against_paper() {
        use crate::diff::{Category, Verdict};
        use crate::model::HeightmapType;

        plank_mojang::testing::install_registries().expect("official server jar");
        let options = CompareNetOptions {
            world: spec(5),
            positions: vec![ColumnPos { x: 200, z: -40 }],
            paper: crate::settings::PaperOptions::default(),
            diff: crate::settings::DiffOptions::default(),
        };
        let known =
            KnownDifferences::load(&crate::util::default_known_differences()).unwrap_or_default();
        let report = compare_net(&options, &known).unwrap();
        println!(
            "compared {} chunks, only Paper {}, only Plank {}, verdict {:?}",
            report.chunks_compared,
            report.only_left.len(),
            report.only_right.len(),
            report.verdict()
        );
        for category in &report.categories {
            println!(
                "  {} x{} in {} chunks (known: {}) first: {:?}",
                category.category.token(),
                category.count,
                category.chunks_affected,
                category.known.is_some(),
                category.examples.first()
            );
        }
        for note in &report.notes {
            println!("  note: {note}");
        }
        assert!(report.chunks_compared >= 2 * 121);
        let terrain = [
            Category::BlockState,
            Category::Biome,
            Category::NonAirCount,
            Category::FluidCount,
            Category::Heightmap(HeightmapType::WorldSurface),
            Category::Heightmap(HeightmapType::MotionBlocking),
            Category::Heightmap(HeightmapType::MotionBlockingNoLeaves),
        ];
        assert_eq!(report.verdict_for(&terrain), Verdict::Equal);
    }
}
