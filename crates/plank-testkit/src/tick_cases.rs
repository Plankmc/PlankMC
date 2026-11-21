//! Frozen, tick-by-tick scripts for the M9 tick, fluid and redstone suites (M9 design §3 W0-X,
//! D7, D8, D30; spikes S1 and S7 in `reference/m9-research/spikes.md`).
//!
//! * [`TickServer`] starts a throwaway Paper or an in-process Plank with the same settings
//!   ([`TickSetup`]: flat world without structures, offline, RCON, spawn protection off, the
//!   view and simulation distances, an `ops.json` naming the operators, optionally a small
//!   `max-block-ticks` cap) and the same world rules (no mob spawning, `random_tick_speed` 0
//!   unless asked, clear weather that stays clear, the world spawn at (0, -60, 0); Paper's
//!   flat-world animals are killed). [`TickServer::chunk_records`] reads the saved chunks
//!   (after `save-all flush`) and [`saved_ticks`] renders their `block_ticks` / `fluid_ticks`.
//! * [`TickScript`] freezes the game (`tick freeze`) **before** anyone joins, then joins the
//!   players: operators wait until they hold permission level 4 ([`Session::join_op`]). From
//!   then on the game only advances when the script says so:
//!   * [`TickScript::step`] runs exactly one game tick with `tick step 1`. The tick is delimited
//!     by the `ticking_step` packet every player receives when the command runs (spike S7: the
//!     only per-step packet; nothing marks the end of a step). The step is everything a player
//!     receives after that packet until no rendered packet arrived for the quiet period
//!     ([`Session::pump_until_signal_quiet`], filtered on [`is_rendered`]): the tick itself and
//!     the next frozen tick, which broadcasts block changes made late in the stepped tick.
//!   * Between steps the game is frozen, so commands ([`TickScript::command`],
//!     [`TickScript::command_step`]) and player actions ([`TickScript::begin`], an action on
//!     [`TickScript::session`], [`TickScript::end`]) run like vanilla packet handlers between
//!     ticks; scheduled ticks, block events and block entities wait for the next step.
//!   * [`TickScript::subscribe`] sends a `debug_subscription_request` (an operator receives
//!     `minecraft:neighbor_updates` events from the third tick after it on, spike S1).
//!   * [`TickScript::settle_chunks`] waits until the chunks a teleport asks for have arrived;
//!     [`TickScript::put`] adds a row of the script's own (an RCON answer, a summary).
//! * [`render`] turns the packets of a step into lines, in arrival order: block changes
//!   (`block_update`, `section_blocks_update` with its changes sorted, runs of consecutive
//!   updates sorted by chunk because Paper broadcasts chunk by chunk in hash order), block
//!   entity data, level events, sounds (without their seed; the pitch can be hidden for sounds
//!   that draw it from the level random), block events and debug events (`neighbor_update`).
//!   Everything else (chunks, keep-alives, time, entities, chat, acknowledgements, light) is
//!   left out.
//! * Every step and action becomes a [`StepRecord`] (the rendered lines per player plus the trace
//!   indices, for spikes that look at raw packets); [`TickScript::report`] turns them into the
//!   `(label, value)` rows of an [`inventory_cases::Report`](crate::inventory_cases::Report), so
//!   the suites compare Paper and Plank with `inventory_cases::{rows, compare, assert_rows}`.
//!
//! ```no_run
//! # async fn demo() -> anyhow::Result<()> {
//! use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
//!
//! let server = TickServer::start(Kind::Paper, &TickSetup::default())?;
//! let mut script = TickScript::start(&server, &["Alpha"]).await?;
//! script.command("setblock 2 -60 2 minecraft:redstone_block").await?;
//! script.steps("after the block", 4).await?;
//! let report = script.finish().await?;
//! # drop(report);
//! # Ok(())
//! # }
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plank_config::PlankConfig;
use plank_nbt::{Compound, Tag};
use plank_net::RconSettings;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockEntityData, BlockEvent, BlockUpdate, DebugEvent, DebugEventValue, LevelEvent,
    SectionBlocksUpdate, Sound, SoundEventRef, debug_subscription,
};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, State, decode_exact};
use plank_types::{BlockPos, ChunkPos};

use crate::blocks_cases::{canon, pos_text, state_name};
use crate::client::{Captured, JoinTrace, Session, operators_json};
use crate::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch,
};
pub use crate::inventory_cases::Kind;
use crate::inventory_cases::Report;
use crate::paper::{
    PaperProps, RuntimeCache, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper,
};
use crate::rcon::{Rcon, RconTarget};
use crate::world_scan::{self, ChunkRecord};

/// The permission level operators get from [`operators_json`] and wait for at the join.
pub const OPERATOR_LEVEL: u8 = 4;

/// The first air layer of the classic flat world (its grass top is at -61): where the suites
/// build and where players stand.
pub const GROUND: i32 = -60;

/// How long every player must receive no rendered packet for a step or an action to be
/// complete. On Paper a stepped tick's packets arrived at most 49 ms after its `ticking_step`
/// (spike S7); changes made late in a tick are broadcast by the frozen tick after it. The rest
/// is margin for slow ticks.
pub const STEP_QUIET: Duration = Duration::from_millis(400);

/// The longest a step or an action may keep sending rendered packets.
pub const STEP_MAX: Duration = Duration::from_secs(10);

/// How long a player may take to receive the `ticking_step` of a step.
pub const DELIMITER_TIMEOUT: Duration = Duration::from_secs(10);

/// How long [`TickScript::subscribe`] lets frozen ticks run after a subscription request: Paper
/// installs the neighbour-update listener at the end of the third tick after the request (spike
/// S1), and frozen ticks still run that part of the tick.
pub const SUBSCRIBE_WAIT: Duration = Duration::from_millis(500);

/// How long the RCON connection waits for a server to accept it.
const RCON_READY: Duration = Duration::from_secs(60);

/// The overworld's region folder inside a 26.3 world folder.
pub const OVERWORLD_REGIONS: &str = "dimensions/minecraft/overworld/region";

// =============================================================================================
// Servers
// =============================================================================================

/// Settings of a [`TickServer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickSetup {
    /// `view-distance`.
    pub view_distance: u8,
    /// `simulation-distance`.
    pub simulation_distance: u8,
    /// Players listed in `ops.json` at [`OPERATOR_LEVEL`].
    pub operators: Vec<String>,
    /// The `random_tick_speed` game rule (0: no random ticks, so nothing changes at random).
    pub random_tick_speed: u32,
    /// A world folder to start from (copied; the copy is the server's); `None` creates a new
    /// flat world.
    pub world: Option<PathBuf>,
    /// The most scheduled block ticks one game tick runs (M9 design D4): Paper's
    /// `environment.max-block-ticks` (in its `config/paper-world-defaults.yml`) and Plank's
    /// `plank.toml [ticks] max-block-ticks`. `None` keeps both defaults (65 536).
    pub max_block_ticks: Option<NonZeroU32>,
}

impl Default for TickSetup {
    /// View and simulation distance 4, Alpha as the only operator, no random ticks, a new
    /// world, the default tick caps.
    fn default() -> Self {
        Self {
            view_distance: 4,
            simulation_distance: 4,
            operators: vec!["Alpha".to_owned()],
            random_tick_speed: 0,
            world: None,
            max_block_ticks: None,
        }
    }
}

impl TickSetup {
    /// The same setup with these view and simulation distances.
    #[must_use]
    pub fn with_distances(mut self, view_distance: u8, simulation_distance: u8) -> Self {
        self.view_distance = view_distance;
        self.simulation_distance = simulation_distance;
        self
    }

    /// The same setup with these operators (replacing the default Alpha).
    #[must_use]
    pub fn with_operators(mut self, names: &[&str]) -> Self {
        self.operators = names.iter().map(|&n| n.to_owned()).collect();
        self
    }

    /// The same setup with this `random_tick_speed`.
    #[must_use]
    pub fn with_random_tick_speed(mut self, speed: u32) -> Self {
        self.random_tick_speed = speed;
        self
    }

    /// The same setup starting from a copy of `world`.
    #[must_use]
    pub fn with_world(mut self, world: impl Into<PathBuf>) -> Self {
        self.world = Some(world.into());
        self
    }

    /// The same setup with this `max-block-ticks` cap on both servers.
    #[must_use]
    pub fn with_max_block_ticks(mut self, cap: NonZeroU32) -> Self {
        self.max_block_ticks = Some(cap);
        self
    }
}

/// Paper's per-world defaults (`config/paper-world-defaults.yml` of the runtime cache) with
/// `environment.max-block-ticks` set to `cap`.
fn paper_world_defaults(cap: NonZeroU32) -> Result<String> {
    let cache = RuntimeCache::ensure()?;
    let path = cache.file("config/paper-world-defaults.yml");
    let text =
        std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
    with_max_block_ticks(&text, cap).with_context(|| format!("patching {}", path.display()))
}

/// `text` (a `paper-world-defaults.yml`) with its `max-block-ticks` entry set to `cap`.
fn with_max_block_ticks(text: &str, cap: NonZeroU32) -> Result<String> {
    let mut found = false;
    let patched: Vec<String> = text
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            if trimmed.starts_with("max-block-ticks:") {
                found = true;
                let indent = &line[..line.len() - trimmed.len()];
                format!("{indent}max-block-ticks: {cap}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    if !found {
        bail!("no max-block-ticks entry");
    }
    Ok(patched.join("\n") + "\n")
}

enum Backend {
    Paper(ThrowawayPaper),
    Plank(PlankUnderTest),
}

/// A server for a tick script: a throwaway Paper or an in-process Plank (see the module
/// documentation for the shared settings).
pub struct TickServer {
    backend: Backend,
    operators: Vec<String>,
}

impl TickServer {
    /// Starts a server of `kind` with `setup` and applies the shared world rules.
    pub fn start(kind: Kind, setup: &TickSetup) -> Result<Self> {
        let names: Vec<&str> = setup.operators.iter().map(String::as_str).collect();
        let ops = operators_json(&names, OPERATOR_LEVEL);
        let backend = match kind {
            Kind::Paper => {
                // No structures: the flat preset's villages bring trees whose leaves tick as
                // soon as the game is stepped (M9 design §3, W0 results).
                let mut props = PaperProps::flat(setup.view_distance)
                    .with("spawn-protection", "0")
                    .with("generate-structures", "false");
                props.simulation_distance = setup.simulation_distance;
                let mut extras = ThrowawayExtras::default().file("ops.json", ops.as_bytes());
                if let Some(cap) = setup.max_block_ticks {
                    extras = extras.file(
                        "config/paper-world-defaults.yml",
                        paper_world_defaults(cap)?.into_bytes(),
                    );
                }
                // A missing folder makes Paper create a new world.
                let empty = tempfile::tempdir().context("creating a temporary folder")?;
                let world = setup
                    .world
                    .clone()
                    .unwrap_or_else(|| empty.path().join("new"));
                let paper = ThrowawayPaper::start_with(&world, &props, &extras)?;
                println!("Paper build: {}", paper.build());
                Backend::Paper(paper)
            }
            Kind::Plank => {
                let world = TempWorld::empty()?;
                if let Some(source) = &setup.world {
                    crate::fixtures::copy_tree(source, world.path())?;
                }
                std::fs::write(world.server_dir().join("ops.json"), ops)
                    .context("writing ops.json")?;
                let mut settings = reference_settings();
                settings.view_distance = setup.view_distance;
                settings.simulation_distance = setup.simulation_distance;
                settings.spawn_protection = 0;
                let config = reference_world(world.path());
                let mut plank = PlankConfig::default();
                if let Some(cap) = setup.max_block_ticks {
                    plank.ticks.max_block_ticks = cap;
                }
                let mut launch = launch_config_with(&world, settings, config, None, plank)?;
                launch.rcon = Some(RconSettings {
                    bind: SocketAddr::from(([127, 0, 0, 1], 0)),
                    password: THROWAWAY_RCON_PASSWORD.to_owned(),
                });
                Backend::Plank(start_plank_launch(world, launch)?)
            }
        };
        let server = Self {
            backend,
            operators: setup.operators.clone(),
        };
        server.prepare(setup)?;
        Ok(server)
    }

    /// Which server this is.
    pub fn kind(&self) -> Kind {
        match self.backend {
            Backend::Paper(_) => Kind::Paper,
            Backend::Plank(_) => Kind::Plank,
        }
    }

    /// The game address.
    pub fn addr(&self) -> SocketAddr {
        match &self.backend {
            Backend::Paper(paper) => paper.addr(),
            Backend::Plank(plank) => plank.local_addr(),
        }
    }

    /// The Paper container, for spikes that read its log or files.
    pub fn paper(&self) -> Option<&ThrowawayPaper> {
        match &self.backend {
            Backend::Paper(paper) => Some(paper),
            Backend::Plank(_) => None,
        }
    }

    /// Whether `name` is listed as an operator.
    pub fn is_operator(&self, name: &str) -> bool {
        self.operators.iter().any(|o| o == name)
    }

    /// The remote console of the server.
    pub fn rcon_target(&self) -> Result<RconTarget> {
        Ok(match &self.backend {
            Backend::Paper(paper) => paper.rcon_target(),
            Backend::Plank(plank) => RconTarget::new(
                plank.rcon_addr().context("Plank runs without RCON")?,
                THROWAWAY_RCON_PASSWORD,
            ),
        })
    }

    /// A connected remote console.
    pub fn connect(&self) -> Result<Rcon> {
        self.rcon_target()?.wait_ready(RCON_READY)
    }

    /// The saved records of `chunks` as the region files hold them now (run `save-all flush`
    /// first): Plank's files are read in place, Paper's are copied out of the container. A chunk
    /// that was never saved is missing from the map.
    pub fn chunk_records(&self, chunks: &[ChunkPos]) -> Result<BTreeMap<ChunkPos, ChunkRecord>> {
        let regions: BTreeSet<(i32, i32)> = chunks.iter().map(|c| (c.x >> 5, c.z >> 5)).collect();
        let copies = tempfile::tempdir().context("creating a temporary folder")?;
        let mut records = BTreeMap::new();
        for (rx, rz) in regions {
            let name = format!("r.{rx}.{rz}.mca");
            let path = match &self.backend {
                Backend::Plank(plank) => plank.world_path().join(OVERWORLD_REGIONS).join(&name),
                Backend::Paper(paper) => {
                    let dest = copies.path().join(&name);
                    paper.copy_out(&format!("/data/world/{OVERWORLD_REGIONS}/{name}"), &dest)?;
                    dest
                }
            };
            if !path.is_file() {
                continue;
            }
            for record in world_scan::read_region(&path)? {
                if chunks.contains(&record.pos) {
                    records.insert(record.pos, record);
                }
            }
        }
        Ok(records)
    }

    /// The shared world rules (see the module documentation).
    fn prepare(&self, setup: &TickSetup) -> Result<()> {
        let mut rcon = self.connect()?;
        let random_ticks = format!("gamerule random_tick_speed {}", setup.random_tick_speed);
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule respawn_radius 0",
            random_ticks.as_str(),
            "gamerule advance_weather false",
            "weather clear 1000000",
            "setworldspawn 0 -60 0",
        ] {
            let answer = rcon.command(rule)?;
            println!("{:?} `{rule}`: {}", self.kind(), answer.trim());
        }
        if self.kind() == Kind::Paper {
            // The flat world starts with animals.
            rcon.command("kill @e[type=!minecraft:player]")?;
            std::thread::sleep(Duration::from_secs(2));
            rcon.command("kill @e[type=!minecraft:player]")?;
        }
        Ok(())
    }

    /// Stops the server cleanly and returns its world: Plank's own folder, or a copy of
    /// Paper's `/data/world` (the container is removed).
    pub fn stop(self) -> Result<TempWorld> {
        match self.backend {
            Backend::Plank(plank) => Ok(plank.shutdown()),
            Backend::Paper(paper) => {
                let world = TempWorld::empty()?;
                std::fs::remove_dir(world.path())?;
                paper.stop_and_copy_world(world.path())?;
                Ok(world)
            }
        }
    }
}

// =============================================================================================
// Rendering
// =============================================================================================

/// What [`render`] shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderOptions {
    /// Show sound pitches (three decimals). Off for suites whose sounds draw their pitch from
    /// the level random (pistons, doors, dispensers), which differs between servers.
    pub pitch: bool,
    /// Show `debug/event`s (one `neighbor_update` line per reported position).
    pub debug_events: bool,
}

impl Default for RenderOptions {
    /// Pitches and debug events shown.
    fn default() -> Self {
        Self {
            pitch: true,
            debug_events: true,
        }
    }
}

/// Whether [`render`] shows packets with this clientbound play id (with `options`); only these
/// keep a step's settle going.
pub fn is_rendered(id: i32, options: RenderOptions) -> bool {
    match id {
        cb::BLOCK_UPDATE
        | cb::SECTION_BLOCKS_UPDATE
        | cb::BLOCK_ENTITY_DATA
        | cb::LEVEL_EVENT
        | cb::SOUND
        | cb::BLOCK_EVENT => true,
        cb::DEBUG_EVENT => options.debug_events,
        _ => false,
    }
}

/// The rendered lines of `packets`, in arrival order (see the module documentation); runs of
/// consecutive block updates are sorted by chunk.
pub fn render(packets: &[Captured], options: RenderOptions) -> Vec<String> {
    // Each line with the chunk of its block update (`None` for other lines).
    let mut lines: Vec<(String, Option<(i32, i32)>)> = Vec::new();
    for packet in packets {
        if packet.state != State::Play || !is_rendered(packet.id, options) {
            continue;
        }
        lines.push((line(packet, options), update_chunk(packet)));
    }
    sort_update_runs(&mut lines);
    lines.into_iter().map(|(line, _)| line).collect()
}

fn decoded<T: Decode>(body: &[u8]) -> Result<T, String> {
    decode_exact::<T>(body).map_err(|e| format!("<undecodable: {e}>"))
}

/// A registry entry name (`minecraft:` dropped), or `#id`.
fn entry(registry: &str, id: i32) -> String {
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of(registry, id))
        .map_or_else(
            || format!("#{id}"),
            |name| name.trim_start_matches("minecraft:").to_owned(),
        )
}

/// The name of a sound source category.
fn source_name(source: i32) -> String {
    const NAMES: [&str; 11] = [
        "master", "music", "record", "weather", "block", "hostile", "neutral", "player", "ambient",
        "voice", "ui",
    ];
    usize::try_from(source)
        .ok()
        .and_then(|i| NAMES.get(i))
        .map_or_else(|| format!("#{source}"), |&name| name.to_owned())
}

/// The block name of a `block_event`'s block id.
fn block_name(id: i32) -> String {
    usize::try_from(id)
        .ok()
        .and_then(|i| plank_data::blocks::BLOCKS.get(i))
        .map_or_else(
            || format!("#{id}"),
            |block| block.name.trim_start_matches("minecraft:").to_owned(),
        )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// One rendered packet.
fn line(packet: &Captured, options: RenderOptions) -> String {
    let body = packet.body.as_slice();
    let result = match packet.id {
        cb::BLOCK_UPDATE => decoded::<BlockUpdate>(body)
            .map(|u| format!("block_update {} {}", pos_text(u.pos), state_name(u.state.0))),
        cb::SECTION_BLOCKS_UPDATE => decoded::<SectionBlocksUpdate>(body).map(|u| {
            let mut changes: Vec<(BlockPos, i32)> = u
                .changes
                .iter()
                .map(|c| {
                    let pos = BlockPos::new(
                        (u.section.x << 4) + i32::from(c.x),
                        (u.section.y << 4) + i32::from(c.y),
                        (u.section.z << 4) + i32::from(c.z),
                    );
                    (pos, c.state)
                })
                .collect();
            // Paper keeps a section's changes in a hash set.
            changes.sort_unstable_by_key(|(p, s)| (p.x, p.y, p.z, *s));
            let changes: Vec<String> = changes
                .iter()
                .map(|(p, s)| format!("{} {}", pos_text(*p), state_name(*s)))
                .collect();
            format!("section_update [{}]", changes.join("; "))
        }),
        cb::BLOCK_ENTITY_DATA => decoded::<BlockEntityData>(body).map(|b| {
            format!(
                "block_entity {} {} {}",
                pos_text(b.pos),
                entry("minecraft:block_entity_type", b.kind.0),
                b.data.0.as_ref().map_or_else(|| "-".to_owned(), canon)
            )
        }),
        cb::LEVEL_EVENT => decoded::<LevelEvent>(body).map(|e| {
            let data = if e.event == 2001 {
                state_name(e.data)
            } else {
                e.data.to_string()
            };
            format!(
                "level_event {} {} {data}{}",
                e.event,
                pos_text(e.pos),
                if e.global { " global" } else { "" }
            )
        }),
        cb::SOUND => decoded::<Sound>(body).map(|s| {
            let sound = match &s.sound {
                SoundEventRef::Registry(id) => entry("minecraft:sound_event", *id),
                SoundEventRef::Direct { location, .. } => location.to_string(),
            };
            let pitch = if options.pitch {
                format!("{:.3}", s.pitch)
            } else {
                "-".to_owned()
            };
            format!(
                "sound {sound} {} at ({}, {}, {}) volume {} pitch {pitch}",
                source_name(s.source.0),
                f64::from(s.x) / 8.0,
                f64::from(s.y) / 8.0,
                f64::from(s.z) / 8.0,
                s.volume,
            )
        }),
        cb::BLOCK_EVENT => decoded::<BlockEvent>(body).map(|b| {
            format!(
                "block_event {} {} {} {}",
                pos_text(b.pos),
                block_name(b.block.0),
                b.b0,
                b.b1
            )
        }),
        cb::DEBUG_EVENT => decoded::<DebugEvent>(body).map(|e| match e.event {
            DebugEventValue::NeighborUpdate(pos) => format!("neighbor_update {}", pos_text(pos)),
            DebugEventValue::Other {
                subscription,
                value,
            } => format!(
                "debug_event {} {}",
                debug_subscription::name(subscription.0)
                    .map_or_else(|| format!("#{}", subscription.0), str::to_owned),
                hex(&value.0)
            ),
        }),
        _ => Ok(packet.name().trim_start_matches("minecraft:").to_owned()),
    };
    result.unwrap_or_else(|e| format!("{} {e}", packet.name()))
}

/// The chunk of a `block_update` or `section_blocks_update`.
fn update_chunk(packet: &Captured) -> Option<(i32, i32)> {
    match packet.id {
        cb::BLOCK_UPDATE => decode_exact::<BlockUpdate>(&packet.body)
            .ok()
            .map(|u| (u.pos.x >> 4, u.pos.z >> 4)),
        cb::SECTION_BLOCKS_UPDATE => decode_exact::<SectionBlocksUpdate>(&packet.body)
            .ok()
            .map(|u| (u.section.x, u.section.z)),
        _ => None,
    }
}

/// Paper broadcasts the changes of each chunk in turn, chunks in hash order: in every run of
/// consecutive block updates the chunks are put in a fixed order (the order inside a chunk is
/// kept).
fn sort_update_runs(lines: &mut [(String, Option<(i32, i32)>)]) {
    let mut start = 0;
    while start < lines.len() {
        if lines[start].1.is_none() {
            start += 1;
            continue;
        }
        let end = lines[start..]
            .iter()
            .position(|(_, chunk)| chunk.is_none())
            .map_or(lines.len(), |n| start + n);
        lines[start..end].sort_by_key(|(_, chunk)| *chunk);
        start = end;
    }
}

/// The entries of a saved chunk's `key` list (`block_ticks` or `fluid_ticks`) in stored order,
/// each as `<id> (x, y, z) t=<delay> p=<priority>` with the id's `minecraft:` dropped (M9 design
/// §4: tick lists compare as ordered `(id, pos, delay, priority)`). A missing list is empty.
pub fn saved_ticks(root: &Compound, key: &str) -> Vec<String> {
    let list = match root.get(key) {
        Some(Tag::List(list)) => list,
        Some(other) => return vec![format!("<{key} is not a list: {other:?}>")],
        None => return Vec::new(),
    };
    list.iter()
        .map(|entry| {
            let Tag::Compound(tick) = entry else {
                return format!("<{entry:?}>");
            };
            let int = |k: &str| match tick.get(k) {
                Some(Tag::Int(v)) => v.to_string(),
                Some(other) => format!("<{other:?}>"),
                None => "-".to_owned(),
            };
            let id = tick
                .get("i")
                .and_then(Tag::as_str)
                .unwrap_or("?")
                .trim_start_matches("minecraft:");
            format!(
                "{id} ({}, {}, {}) t={} p={}",
                int("x"),
                int("y"),
                int("z"),
                int("t"),
                int("p")
            )
        })
        .collect()
}

/// `(label, value)` rows of the saved tick lists of `chunks` (named by their labels):
/// `<prefix> <label> block_ticks` and `<prefix> <label> fluid_ticks`, the entries of
/// [`saved_ticks`] joined by ` | ` (`-` when empty, `<not saved>` when the chunk has no record).
pub fn tick_list_rows(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    prefix: &str,
    chunks: &[(&str, ChunkPos)],
) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for (label, pos) in chunks {
        for key in ["block_ticks", "fluid_ticks"] {
            let value = match records.get(pos).map(ChunkRecord::nbt) {
                None => "<not saved>".to_owned(),
                Some(None) => "<undecodable record>".to_owned(),
                Some(Some(root)) => {
                    let entries = saved_ticks(root, key);
                    if entries.is_empty() {
                        "-".to_owned()
                    } else {
                        entries.join(" | ")
                    }
                }
            };
            rows.push((format!("{prefix} {label} {key}"), value));
        }
    }
    rows
}

/// The trace index of the first `ticking_step` with `steps` remaining at or after `from`.
pub fn find_ticking_step(trace: &JoinTrace, from: usize, steps: i32) -> Option<usize> {
    trace
        .packets
        .iter()
        .enumerate()
        .skip(from)
        .find(|(_, p)| {
            p.state == State::Play
                && p.id == cb::TICKING_STEP
                && decode_exact::<VarInt>(&p.body).is_ok_and(|v| v.0 == steps)
        })
        .map(|(index, _)| index)
}

// =============================================================================================
// Scripts
// =============================================================================================

/// Whether a record is a game tick or something that ran between ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// One `tick step 1`, delimited by `ticking_step`.
    Tick,
    /// A command or player action while frozen (between ticks).
    Action,
}

/// What one player received during one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerStep {
    /// The player.
    pub name: String,
    /// Trace index where the record began (before its command or action).
    pub start: usize,
    /// Trace index of the step's `ticking_step` (ticks only).
    pub delimiter: Option<usize>,
    /// Trace index one past the last packet read for the record.
    pub end: usize,
    /// Rendered packets that arrived before the delimiter (ticks only; normally empty: a
    /// non-empty list means the previous record ended before all its packets arrived).
    pub early: Vec<String>,
    /// The rendered packets of the record (after the delimiter for a tick).
    pub lines: Vec<String>,
}

/// One step or action of a [`TickScript`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepRecord {
    /// The label given by the script.
    pub label: String,
    /// Tick or action.
    pub kind: StepKind,
    /// For a tick: how many steps ran before it in this script (0 for the first step).
    pub index: u32,
    /// Per online player, in join order.
    pub players: Vec<PlayerStep>,
}

impl StepRecord {
    /// The record of `name`, if that player was online.
    pub fn player(&self, name: &str) -> Option<&PlayerStep> {
        self.players.iter().find(|p| p.name == name)
    }

    /// The rendered lines of `name` (empty when the player was not online).
    pub fn lines(&self, name: &str) -> &[String] {
        self.player(name).map_or(&[], |p| p.lines.as_slice())
    }
}

/// Where each player's trace stood when an action began.
pub type Marks = Vec<usize>;

/// One player of a script.
pub struct TickPlayer {
    /// The name.
    pub name: String,
    /// The connection.
    pub session: Session,
}

/// Players on a frozen server, driven one tick at a time (see the module documentation).
pub struct TickScript<'a> {
    server: &'a TickServer,
    rcon: Rcon,
    players: Vec<TickPlayer>,
    options: RenderOptions,
    quiet: Duration,
    records: Vec<StepRecord>,
    steps_run: u32,
    /// Rows of the script's own ([`TickScript::put`]), reported after the records.
    extra: Vec<(String, String)>,
}

/// How long [`TickScript::settle_chunks`] waits for the chunks of a teleport at most.
pub const CHUNKS_MAX: Duration = Duration::from_secs(60);

impl<'a> TickScript<'a> {
    /// Freezes the game, then joins `players` in order (operators of the server's setup as
    /// operators) and waits until every player is quiet.
    pub async fn start(server: &'a TickServer, players: &[&str]) -> Result<Self> {
        let mut rcon = server.connect()?;
        let answer = rcon.command("tick freeze")?;
        if !answer.to_ascii_lowercase().contains("frozen") {
            bail!("tick freeze answered {answer:?}");
        }
        let mut joined = Vec::new();
        for &name in players {
            let session = if server.is_operator(name) {
                Session::join_op(server.addr(), name, OPERATOR_LEVEL).await?
            } else {
                let mut session = Session::join(server.addr(), name).await?;
                session.wait_ready().await?;
                session
            };
            joined.push(TickPlayer {
                name: name.to_owned(),
                session,
            });
        }
        let mut script = Self {
            server,
            rcon,
            players: joined,
            options: RenderOptions::default(),
            quiet: STEP_QUIET,
            records: Vec::new(),
            steps_run: 0,
            extra: Vec::new(),
        };
        script.settle().await?;
        Ok(script)
    }

    /// The same script rendering with `options`.
    #[must_use]
    pub fn with_options(mut self, options: RenderOptions) -> Self {
        self.options = options;
        self
    }

    /// Renders the next records with `options` (for example without pitches while a scene's
    /// sounds draw them from the level random).
    pub fn set_options(&mut self, options: RenderOptions) {
        self.options = options;
    }

    /// The same script settling after `quiet` instead of [`STEP_QUIET`].
    #[must_use]
    pub fn with_quiet(mut self, quiet: Duration) -> Self {
        self.quiet = quiet;
        self
    }

    /// The server.
    pub fn server(&self) -> &TickServer {
        self.server
    }

    /// Which server the script runs on.
    pub fn kind(&self) -> Kind {
        self.server.kind()
    }

    /// The render options.
    pub fn options(&self) -> RenderOptions {
        self.options
    }

    /// The players in join order.
    pub fn players(&self) -> &[TickPlayer] {
        &self.players
    }

    /// The connection of `name`, for actions between ticks.
    pub fn session(&mut self, name: &str) -> Result<&mut Session> {
        self.players
            .iter_mut()
            .find(|p| p.name == name)
            .map(|p| &mut p.session)
            .with_context(|| format!("no player {name} in the script"))
    }

    /// How many steps ran so far.
    pub fn steps_run(&self) -> u32 {
        self.steps_run
    }

    /// Every record so far, in order.
    pub fn records(&self) -> &[StepRecord] {
        &self.records
    }

    /// Runs `command` through RCON between ticks and settles; nothing is recorded (set-up).
    pub async fn command(&mut self, command: &str) -> Result<String> {
        let answer = self.rcon.command(command)?;
        self.settle().await?;
        Ok(answer)
    }

    /// Runs `commands` through RCON one after the other, then settles once; nothing is
    /// recorded (set-up whose packets nobody compares). Returns the answers.
    pub async fn commands(&mut self, commands: &[&str]) -> Result<Vec<String>> {
        let mut answers = Vec::new();
        for command in commands {
            answers.push(self.rcon.command(command)?);
        }
        self.settle().await?;
        Ok(answers)
    }

    /// Adds a row of the script's own, reported after the records (labels used before get a
    /// ` #n` suffix, as in [`Report::put`]).
    pub fn put(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.extra.push((label.into(), value.into()));
    }

    /// Reads every player until no chunk arrived for `quiet` (at most [`CHUNKS_MAX`]), then
    /// settles: the end of the chunk loading a teleport started.
    pub async fn settle_chunks(&mut self, quiet: Duration) -> Result<()> {
        let reads = self.players.iter_mut().map(|player| async move {
            let read = player
                .session
                .pump_until_signal_quiet(quiet, CHUNKS_MAX, &mut |p| {
                    p.state == State::Play && p.id == cb::LEVEL_CHUNK_WITH_LIGHT
                })
                .await;
            (player.name.as_str(), read)
        });
        for (name, read) in join_all(reads).await {
            match read {
                Ok(true) => {}
                Ok(false) => bail!("{name} still received chunks after {CHUNKS_MAX:?}"),
                Err(e) => bail!("{name} lost its connection: {e:#}"),
            }
        }
        self.settle().await
    }

    /// Runs `command` through RCON between ticks and records what every player received
    /// until quiet as an action labelled `label`.
    pub async fn command_step(&mut self, label: &str, command: &str) -> Result<String> {
        let marks = self.begin();
        let answer = self.rcon.command(command)?;
        self.end(label, &marks).await?;
        Ok(answer)
    }

    /// Where every player's trace stands: pass it to [`TickScript::end`] after an action.
    pub fn begin(&self) -> Marks {
        self.players.iter().map(|p| p.session.mark()).collect()
    }

    /// Settles, then records what every player received since `marks` as an action.
    pub async fn end(&mut self, label: &str, marks: &Marks) -> Result<&StepRecord> {
        self.settle().await?;
        let players = self
            .players
            .iter()
            .zip(marks)
            .map(|(player, &start)| {
                let packets = &player.session.trace().packets;
                PlayerStep {
                    name: player.name.clone(),
                    start,
                    delimiter: None,
                    end: packets.len(),
                    early: Vec::new(),
                    lines: render(packets.get(start..).unwrap_or_default(), self.options),
                }
            })
            .collect();
        Ok(self.push(label, StepKind::Action, players))
    }

    /// Sends `debug_subscription_request` for `name` with these registry ids (for example
    /// `debug_subscription::NEIGHBOR_UPDATES`), lets [`SUBSCRIBE_WAIT`] of frozen ticks pass so
    /// the server starts serving it, then settles. Nothing is recorded.
    pub async fn subscribe(&mut self, name: &str, ids: &[i32]) -> Result<()> {
        self.session(name)?.request_debug_subscriptions(ids).await?;
        self.read_all(Some(SUBSCRIBE_WAIT)).await?;
        self.settle().await
    }

    /// Runs one game tick (`tick step 1`) and records what every player received after its
    /// `ticking_step` until quiet.
    pub async fn step(&mut self, label: &str) -> Result<&StepRecord> {
        let marks = self.begin();
        let answer = self.rcon.command("tick step 1")?;
        if answer.to_ascii_lowercase().contains("unable") {
            bail!("tick step 1 answered {answer:?}");
        }
        // The delimiter, at every player.
        let waits = self
            .players
            .iter_mut()
            .zip(&marks)
            .map(|(player, &mark)| async move {
                let mut found = None;
                player
                    .session
                    .pump_until(DELIMITER_TIMEOUT, &mut |t| {
                        found = find_ticking_step(t, mark, 1);
                        found.is_some()
                    })
                    .await?;
                found.with_context(|| {
                    format!(
                        "{} received no ticking_step within {DELIMITER_TIMEOUT:?}",
                        player.name
                    )
                })
            });
        let delimiters: Vec<usize> = join_all(waits).await.into_iter().collect::<Result<_>>()?;
        self.settle().await?;
        let players = self
            .players
            .iter()
            .zip(marks.iter().zip(&delimiters))
            .map(|(player, (&start, &delimiter))| {
                let packets = &player.session.trace().packets;
                PlayerStep {
                    name: player.name.clone(),
                    start,
                    delimiter: Some(delimiter),
                    end: packets.len(),
                    early: render(
                        packets.get(start..delimiter).unwrap_or_default(),
                        self.options,
                    ),
                    lines: render(
                        packets.get(delimiter + 1..).unwrap_or_default(),
                        self.options,
                    ),
                }
            })
            .collect();
        self.steps_run += 1;
        Ok(self.push(label, StepKind::Tick, players))
    }

    /// Runs `n` single steps labelled `<label> 1/n` … `<label> n/n`.
    pub async fn steps(&mut self, label: &str, n: u32) -> Result<()> {
        for i in 1..=n {
            self.step(&format!("{label} {i}/{n}")).await?;
        }
        Ok(())
    }

    /// Reads every player until none received a rendered packet for the quiet period.
    pub async fn settle(&mut self) -> Result<()> {
        self.read_all(None).await
    }

    /// Lets `duration` of wall time pass while reading every player (frozen ticks keep
    /// running), then settles.
    pub async fn wait(&mut self, duration: Duration) -> Result<()> {
        self.read_all(Some(duration)).await?;
        self.settle().await
    }

    /// Reads every player at the same time: for `duration`, or until quiet (`None`).
    async fn read_all(&mut self, duration: Option<Duration>) -> Result<()> {
        let quiet = self.quiet;
        let options = self.options;
        let reads = self.players.iter_mut().map(|player| async move {
            let read = match duration {
                Some(duration) => player.session.pump_for(duration).await.map(|()| true),
                None => {
                    player
                        .session
                        .pump_until_signal_quiet(quiet, STEP_MAX, &mut |p| {
                            p.state == State::Play && is_rendered(p.id, options)
                        })
                        .await
                }
            };
            (player.name.as_str(), read)
        });
        for (name, read) in join_all(reads).await {
            match read {
                Ok(true) => {}
                Ok(false) => bail!("{name} was not quiet within {STEP_MAX:?}"),
                Err(e) => bail!("{name} lost its connection: {e:#}"),
            }
        }
        Ok(())
    }

    fn push(&mut self, label: &str, kind: StepKind, players: Vec<PlayerStep>) -> &StepRecord {
        self.records.push(StepRecord {
            label: label.to_owned(),
            kind,
            index: match kind {
                StepKind::Tick => self.steps_run - 1,
                StepKind::Action => self.steps_run,
            },
            players,
        });
        let record = self.records.last();
        record.unwrap_or_else(|| unreachable!("a record was just pushed"))
    }

    /// The records as report rows: `<label> @<name>` with the lines joined by ` | ` (`-` when
    /// empty), plus `<label> (before ticking_step) @<name>` when a step had early packets,
    /// then the rows added with [`TickScript::put`].
    pub fn report(&self) -> Report {
        self.report_with(<[String]>::to_vec)
    }

    /// Like [`TickScript::report`], with each player's lines passed through `keep` first (for
    /// example [`debug_trace::without_updates`](crate::debug_trace::without_updates), so a
    /// suite compares the `neighbor_updates` traces apart from the packets).
    pub fn report_with(&self, keep: impl Fn(&[String]) -> Vec<String>) -> Report {
        let mut report = Report::default();
        for record in &self.records {
            for player in &record.players {
                let early = keep(&player.early);
                if !early.is_empty() {
                    report.put(
                        format!("{} (before ticking_step) @{}", record.label, player.name),
                        early.join(" | "),
                    );
                }
                let lines = keep(&player.lines);
                let value = if lines.is_empty() {
                    "-".to_owned()
                } else {
                    lines.join(" | ")
                };
                report.put(format!("{} @{}", record.label, player.name), value);
            }
        }
        for (label, value) in &self.extra {
            report.put(label.clone(), value.clone());
        }
        report
    }

    /// Every player quits cleanly; returns the report.
    pub async fn finish(self) -> Result<Report> {
        let report = self.report();
        for player in self.players {
            player.session.disconnect().await?;
        }
        Ok(report)
    }
}

/// Polls every future to completion on the current task; outputs in input order.
async fn join_all<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut futures: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = std::iter::repeat_with(|| None)
        .take(futures.len())
        .collect();
    std::future::poll_fn(|cx| {
        let mut done = true;
        for (future, output) in futures.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => done = false,
                }
            }
        }
        if done { Poll::Ready(()) } else { Poll::Pending }
    })
    .await;
    outputs.into_iter().flatten().collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use plank_protocol::packets::play::TickingStep;
    use plank_protocol::packets::play::block::SectionBlockChange;
    use plank_protocol::{Encode, Packet};
    use plank_types::SectionPos;

    use super::*;

    fn captured<P: Packet + Encode>(packet: &P) -> Captured {
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        Captured {
            state: State::Play,
            id: P::ID,
            body,
        }
    }

    fn stone() -> i32 {
        1
    }

    #[test]
    fn m9_render_lines() {
        let packets = vec![
            captured(&DebugEvent::neighbor_update(BlockPos::new(2, -60, -3))),
            captured(&BlockUpdate {
                pos: BlockPos::new(20, -60, 0),
                state: VarInt(stone()),
            }),
            captured(&BlockUpdate {
                pos: BlockPos::new(2, -60, 0),
                state: VarInt(0),
            }),
            captured(&SectionBlocksUpdate {
                section: SectionPos::new(0, -4, 0),
                changes: vec![
                    SectionBlockChange {
                        x: 5,
                        y: 4,
                        z: 1,
                        state: stone(),
                    },
                    SectionBlockChange {
                        x: 3,
                        y: 4,
                        z: 1,
                        state: 0,
                    },
                ],
            }),
            captured(&LevelEvent {
                event: 1501,
                pos: BlockPos::new(1, -60, 1),
                data: 0,
                global: false,
            }),
            captured(&Sound {
                sound: SoundEventRef::Registry(7),
                source: VarInt(4),
                x: 20,
                y: -476,
                z: 28,
                volume: 3.0,
                pitch: 0.5,
                seed: 1234,
            }),
            captured(&BlockEvent {
                pos: BlockPos::new(2, -60, 3),
                b0: 0,
                b1: 0,
                block: VarInt(0),
            }),
            // Not rendered.
            captured(&TickingStep { steps: VarInt(1) }),
        ];
        let lines = render(&packets, RenderOptions::default());
        assert_eq!(lines.len(), 7, "{lines:#?}");
        assert_eq!(lines[0], "neighbor_update (2, -60, -3)");
        // The run of three block updates is sorted by chunk: (0, 0) before (1, 0).
        assert_eq!(lines[1], "block_update (2, -60, 0) air");
        assert!(lines[2].starts_with("section_update [(3, -60, 1) air; (5, -60, 1) stone"));
        assert_eq!(lines[3], "block_update (20, -60, 0) stone");
        assert_eq!(lines[4], "level_event 1501 (1, -60, 1) 0");
        assert!(lines[5].starts_with("sound "), "{}", lines[5]);
        assert!(lines[5].ends_with("block at (2.5, -59.5, 3.5) volume 3 pitch 0.500"));
        assert_eq!(lines[6], "block_event (2, -60, 3) air 0 0");

        let hidden = render(
            &packets,
            RenderOptions {
                pitch: false,
                debug_events: false,
            },
        );
        assert_eq!(hidden.len(), 6);
        assert!(hidden[4].ends_with("pitch -"));
    }

    #[test]
    fn m9_ticking_step_is_found_after_the_mark() {
        let trace = JoinTrace {
            packets: vec![
                captured(&TickingStep { steps: VarInt(1) }),
                captured(&BlockUpdate {
                    pos: BlockPos::new(0, 0, 0),
                    state: VarInt(0),
                }),
                captured(&TickingStep { steps: VarInt(0) }),
                captured(&TickingStep { steps: VarInt(1) }),
            ],
            ..JoinTrace::default()
        };
        assert_eq!(find_ticking_step(&trace, 0, 1), Some(0));
        assert_eq!(find_ticking_step(&trace, 1, 1), Some(3));
        assert_eq!(find_ticking_step(&trace, 1, 0), Some(2));
        assert_eq!(find_ticking_step(&trace, 4, 1), None);
    }

    #[test]
    fn m9_max_block_ticks_patch() {
        let text = "environment:\n  frosted-ice:\n    enabled: true\n  max-block-ticks: 65536\n  \
                    max-fluid-ticks: 65536\n";
        let cap = NonZeroU32::new(3).unwrap();
        let patched = with_max_block_ticks(text, cap).unwrap();
        assert!(patched.contains("\n  max-block-ticks: 3\n"), "{patched}");
        assert!(
            patched.contains("\n  max-fluid-ticks: 65536\n"),
            "{patched}"
        );
        assert!(with_max_block_ticks("environment: {}\n", cap).is_err());
    }

    fn tick(id: &str, pos: (i32, i32, i32), delay: i32, priority: i32) -> Tag {
        let mut entry = Compound::new();
        entry.insert("i", Tag::String(id.to_owned()));
        entry.insert("x", Tag::Int(pos.0));
        entry.insert("y", Tag::Int(pos.1));
        entry.insert("z", Tag::Int(pos.2));
        entry.insert("t", Tag::Int(delay));
        entry.insert("p", Tag::Int(priority));
        Tag::Compound(entry)
    }

    #[test]
    fn m9_saved_ticks_in_stored_order() {
        let mut root = Compound::new();
        root.insert(
            "block_ticks",
            Tag::List(vec![
                tick("minecraft:repeater", (51, -60, 3), -1, -1),
                tick("minecraft:farmland", (57, -61, 3), -2, 0),
            ]),
        );
        assert_eq!(
            saved_ticks(&root, "block_ticks"),
            [
                "repeater (51, -60, 3) t=-1 p=-1",
                "farmland (57, -61, 3) t=-2 p=0"
            ]
        );
        assert!(saved_ticks(&root, "fluid_ticks").is_empty());

        let record = ChunkRecord {
            pos: ChunkPos::new(3, 0),
            timestamp: 0,
            sectors: (2, 1),
            compression: 2,
            external: false,
            raw: Vec::new(),
            body: world_scan::RecordBody::Nbt(root),
        };
        let records = BTreeMap::from([(record.pos, record)]);
        let rows = tick_list_rows(
            &records,
            "saved",
            &[("F", ChunkPos::new(3, 0)), ("G", ChunkPos::new(4, 0))],
        );
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].0, "saved F block_ticks");
        assert!(rows[0].1.contains(" | farmland (57, -61, 3) t=-2 p=0"));
        assert_eq!(rows[1], ("saved F fluid_ticks".to_owned(), "-".to_owned()));
        assert_eq!(
            rows[2],
            ("saved G block_ticks".to_owned(), "<not saved>".to_owned())
        );
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// The driver against an in-process Plank: a frozen operator join, a step delimited by its
    /// `ticking_step`, an action between ticks and the report rows.
    #[test]
    fn m9_tick_script_steps_on_plank() {
        let setup = TickSetup::default().with_distances(2, 2);
        let server = TickServer::start(Kind::Plank, &setup).unwrap();
        let report = runtime()
            .block_on(async {
                let mut script = TickScript::start(&server, &["Alpha", "Bravo"])
                    .await?
                    .with_quiet(Duration::from_millis(200));
                let joined = &script.players()[0].session;
                anyhow::ensure!(joined.trace().permission_level()? == Some(OPERATOR_LEVEL));
                let states = joined.trace().ticking_states()?;
                anyhow::ensure!(states.last().is_some_and(|s| s.frozen), "{states:?}");
                script
                    .command_step("place", "setblock 3 -60 3 minecraft:stone")
                    .await?;
                let record = script.step("first").await?;
                anyhow::ensure!(record.kind == StepKind::Tick && record.index == 0);
                for player in &record.players {
                    anyhow::ensure!(player.delimiter.is_some_and(|d| d >= player.start));
                }
                script.steps("more", 2).await?;
                anyhow::ensure!(script.steps_run() == 3);
                script.finish().await
            })
            .unwrap();
        server.stop().unwrap();
        let labels: Vec<&str> = report.rows.iter().map(|(l, _)| l.as_str()).collect();
        assert!(labels.contains(&"place @Alpha"), "{labels:?}");
        assert!(labels.contains(&"first @Bravo"), "{labels:?}");
        assert!(labels.contains(&"more 2/2 @Alpha"), "{labels:?}");
        let place = report.get("place @Bravo").unwrap();
        assert!(place.contains("block_update (3, -60, 3) stone"), "{place}");
    }
}
