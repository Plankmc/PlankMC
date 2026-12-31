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
//!   entity data, level events, sounds (without their seed; a pitch drawn at random can be hidden for sounds
//!   that draw it from the level random), block events and debug events (`neighbor_update`).
//!   Everything else (chunks, keep-alives, time, entities, chat, acknowledgements, light) is
//!   left out.
//! * Every step and action becomes a [`StepRecord`] (the rendered lines per player plus the trace
//!   indices, for spikes that look at raw packets); [`TickScript::report`] turns them into the
//!   `(label, value)` rows of an [`inventory_cases::Report`](crate::inventory_cases::Report), so
//!   the suites compare Paper and Plank with `inventory_cases::{rows, compare, assert_rows}`.
//!
//! Block entities (M9b design §3 W0-X1):
//!
//! * [`RenderExtras`] ([`TickScript::set_extras`], [`render_with`]) adds the menu packets of a
//!   player with a menu open (`container_set_data` among them, in arrival order with the slot
//!   updates) and item entity spawns (a campfire's drop) to the rendered lines;
//!   [`TickScript::open_menu`] opens a block's menu between ticks.
//! * [`TickScript::run_ticks`] runs many ticks at once (`tick step n`) and waits for them, for
//!   the long stretches of a furnace or a brewing stand; [`TickScript::game_time`] reads the
//!   clock. [`TickScript::use_run`] sends a use and runs ticks behind it in one record
//!   (frozen ticks still tick players, so it is not for a held use).
//! * [`TickScript::block_data`] reads a block entity as the server holds it (a `tellraw` with an
//!   `nbt` component, Paper only); [`saved_block_entity`], [`block_entity_rows`] and [`saved_block_entities`] read
//!   the saved ones from [`TickServer::chunk_records`]; [`block_state_histogram`] counts the
//!   saved block states of a box (growth statistics without a packet per block).
//! * [`TickServer::restart`] stops and starts a Paper server on the same world (ticker order at
//!   load).
//!
//! Growth (M9b design §3 W3, TG; §4):
//!
//! * [`TickSetup::with_biome`] starts both servers on a new flat world of one biome (cold
//!   biomes for freezing and snow).
//! * [`TickScript::save`] and [`TickScript::saved`] save between ticks and read the region
//!   files back; [`saved_block_state`] / [`saved_states`] read single positions (the palette
//!   forms 26.3 writes), [`saved_tick_entries`] the tick lists with their delays (random-delay
//!   ticks compared by window).
//! * [`block_changes`] and [`TickScript::changes`] list what a player saw change during a
//!   record, for growth compared by count or end state rather than packet by packet.
//!
//! Block entities (M9b design §3 W4, TB):
//!
//! * [`TickScript::click_step_handled`] records a menu click between ticks (shift-clicks fill
//!   furnaces and brewing stands) and [`TickScript::use_on_step_handled`] a use on a block
//!   (campfire food, a shovel, flint and steel); [`saved_last_update`] tells whether a save
//!   wrote a chunk again (the dirty rule).
//!
//! Entities (M10 design §3 W0b, X1):
//!
//! * [`EntityRender`] ([`TickScript::set_entities`], [`render_full`]) adds the entity packets to
//!   the rendered lines: spawns (`add_entity` with its type, exact position, data and, with
//!   [`EntityRender::motion`], its motion), synched data, motion, relative moves, position
//!   syncs, teleports, rotations, pickups (`take_item_entity`), removals, explosions,
//!   transient blocks, entity events, entity sounds and `set_experience`. Entities are named by
//!   spawn order within the script (`E1`, `E2`, …; [`EntityLabels`]), players by their name
//!   (`@Alpha`), so Paper and Plank render the same text although their ids differ.
//! * [`TickScript::summon`] summons an entity between ticks (recorded) and returns its label;
//!   [`TickScript::entities_nbt`] reads entities as the server holds them (a `tellraw` with an
//!   `nbt` component and an entity selector, Paper only) and [`entity_text`] summarises them;
//!   [`TickServer::entity_records`] and [`saved_entities`] read the saved entity chunks.
//! * [`TickScript::timeline`] lists every packet of a record with its arrival time, for spikes
//!   that need to tell a stepped tick from the frozen ticks after it.
//!
//! The entity suite (M10 design §3 W5, SE):
//!
//! * [`event_lines`] keeps a record's event lines (tracker movement left out, D8 amended after
//!   S1) and [`TickScript::set_movement_quiet`] stops movement from keeping a settle going;
//! * [`TickScript::saved_entity_list`] saves and reads the entities of some chunks on both
//!   servers (positions and motion compared through saved state), [`entity_tags`] and
//!   [`vanilla_keys`] summarise them (Paper's own keys left out).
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

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use plank_config::PlankConfig;
use plank_nbt::{Compound, Tag};
use plank_net::RconSettings;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, AddEntityMotion, AddTransientBlock, Animate, BlockChangedAck, BlockEntityData,
    BlockEvent, BlockUpdate, BossEvent, BossEventOperation, ContainerClose, ContainerSetData,
    Cooldown, DamageEvent, DebugEvent, DebugEventValue, EntityDataValue, EntityEvent,
    EntityPositionSync, Explode, GameEvent, HurtAnimation, InteractionHand, LevelEvent,
    MoveEntityPos, MoveEntityPosRot, MoveEntityRot, OpenScreen, ParticleOptions, PlayerPosition,
    PositionPath, ProjectilePower, RemoveEntities, RemoveMobEffect, SectionBlocksUpdate,
    SetEntityData, SetEntityMotion, SetExperience, SetHealth, Sound, SoundEntity, SoundEventRef,
    TakeItemEntity, TeleportEntity, UpdateMobEffect, UseItemOn, VecDelta, debug_subscription,
    unpack_degrees,
};
use plank_protocol::types::{BlockHitResult, VarInt};
use plank_protocol::{Decode, State, decode_exact};
use plank_types::{BlockPos, ChunkPos};

use crate::blocks_cases::{OWN_QUERY_IDS, canon, pos_text, state_name};
use crate::client::{ADD_ENTITY_MOTION, Captured, JoinTrace, Session, operators_json};
use crate::comparison_rules::{HeldData, data_entries, data_line, random_pitch, spawn_rotation};
use crate::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_settings, reference_world,
    start_plank_launch, with_dimensions,
};
use crate::interaction::face_centre;
pub use crate::inventory_cases::Kind;
use crate::inventory_cases::{Report, encoded_text};
use crate::paper::{
    PaperProps, RuntimeCache, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper,
};
use crate::rcon::{Rcon, RconTarget};
use crate::stacks;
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

/// The objective [`TickScript::another_server_tick`] counts server ticks with: each player's
/// play time, which goes up by one in the player's own tick, once in every server tick, frozen
/// or not. It is in no display slot, so no client hears of it.
pub(crate) const TICK_OBJECTIVE: &str = "plank_ticks";

/// How long [`TickScript::another_server_tick`] sees no counter move before it asks whether
/// any player still has a tick of its own.
const TICK_STANDSTILL: Duration = Duration::from_secs(1);

/// Sends a `block_entity_tag_query` with transaction id `id` and reads `session` (a
/// gamemaster's) until its `tag_query` came, for at most `timeout`; returns whether it did. The
/// server answers on its own thread in the order of the connection's packets, so what the
/// connection sent before has been handled then.
pub(crate) async fn session_handled(
    session: &mut Session,
    id: i32,
    timeout: Duration,
) -> Result<bool> {
    let mark = session.mark();
    // A connection that has ended fails the read below, which says why.
    let sent = session
        .send(&plank_protocol::packets::play::BlockEntityTagQuery {
            transaction_id: VarInt(id),
            pos: BlockPos::new(0, -64, 0),
        })
        .await;
    let version = session.trace().version;
    let answered = session
        .pump_until(timeout, &mut |t| {
            t.packets.get(mark..).unwrap_or_default().iter().any(|p| {
                p.name_for(version) == "minecraft:tag_query"
                    && VarInt::decode(&mut p.body.as_slice()).is_ok_and(|answer| answer.0 == id)
            })
        })
        .await?;
    sent?;
    Ok(answered)
}

/// The longest a step or an action may keep sending rendered packets.
pub const STEP_MAX: Duration = Duration::from_secs(10);

/// How long a player may take to receive the `ticking_step` of a step.
pub const DELIMITER_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a client that is not in a [`TickScript`] lets ticks run after a debug subscription
/// request: Paper installs the neighbour-update listener at the end of the third tick after the
/// request (spike S1), and frozen ticks still run that part of the tick.
pub const SUBSCRIBE_WAIT: Duration = Duration::from_millis(500);

/// How many server ticks [`TickScript::subscribe`] counts after the server handled a
/// subscription request. Each count sees one more tick begin, so the fourth proves three whole
/// ticks (see [`SUBSCRIBE_WAIT`]).
const SUBSCRIBE_TICKS: u32 = 4;

/// How long [`TickScript::run_ticks`] lets the game time stand still. A slow server only has to
/// keep advancing: the whole run has no limit of its own.
pub const RUN_TICKS_STANDSTILL: Duration = Duration::from_secs(30);

/// The sequence number of the use [`TickScript::subscribe`] sends far out of reach; no use or
/// dig of a script comes near it.
const BARRIER_SEQUENCE: i32 = 1 << 30;

/// How long the RCON connection waits for a server to accept it.
const RCON_READY: Duration = Duration::from_secs(60);

/// How long a tick script's RCON waits for one reply. A `tick step` batch and a
/// `save-all flush` over a full scene take seconds in a debug server, and over
/// twenty on a loaded runner (the caps scene: some 140 monsters ticking beside
/// two players); the 20 s default made the reply itself the failure. A genuine
/// stall still stops at [`TickScript::run_ticks`]' standstill limit.
const TICK_RCON_TIMEOUT: Duration = Duration::from_secs(60);

/// The overworld's region folder inside a 26.3 world folder.
pub const OVERWORLD_REGIONS: &str = "dimensions/minecraft/overworld/region";

/// The overworld's entity region folder inside a 26.3 world folder.
pub const OVERWORLD_ENTITIES: &str = "dimensions/minecraft/overworld/entities";

/// Adds [`TICK_OBJECTIVE`]; before anyone joins, no operator is told of it.
pub(crate) fn add_tick_objective(rcon: &mut Rcon) -> Result<()> {
    let answer = rcon.command(&format!(
        "scoreboard objectives add {TICK_OBJECTIVE} minecraft.custom:minecraft.play_time"
    ))?;
    if !(answer.contains(TICK_OBJECTIVE) || answer.contains("already exists")) {
        bail!("scoreboard objectives add {TICK_OBJECTIVE} answered {answer:?}");
    }
    Ok(())
}

/// The command whose answer [`parse_score`] reads as `name`'s counted ticks.
pub(crate) fn player_ticks_command(name: &str) -> String {
    format!("scoreboard players get {name} {TICK_OBJECTIVE}")
}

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
    /// Keeps the entities of [`Self::world`] (a world a scene saved): Paper is not told to
    /// kill what it starts with.
    pub keep_entities: bool,
    /// The most scheduled block ticks one game tick runs (M9 design D4): Paper's
    /// `environment.max-block-ticks` (in its `config/paper-world-defaults.yml`) and Plank's
    /// `plank.toml [ticks] max-block-ticks`. `None` keeps both defaults (65 536).
    pub max_block_ticks: Option<NonZeroU32>,
    /// The one biome of a new flat world (`minecraft:<name>`; `None`: the classic preset's
    /// plains). Paper gets it through `generator-settings` (the classic layers, no features,
    /// lakes or structures), Plank through a world created with the same flat settings before
    /// it starts (M9b design §3 W3, TG: precipitation and temperature need cold biomes).
    /// Ignored with [`TickSetup::world`].
    pub biome: Option<String>,
    /// Files put into Paper's `/data` before its first start, as `(path, contents)` (a plugin
    /// jar under `plugins/`, for example). Plank ignores them.
    pub paper_files: Vec<(String, Vec<u8>)>,
    /// Extra `server.properties` entries for Paper (for example `pause-when-empty-seconds`,
    /// which a script without a player must switch off). Plank takes
    /// `pause-when-empty-seconds` from them and ignores the rest.
    pub paper_properties: Vec<(String, String)>,
    /// Keep the nether and the end loaded, with this level type (for example
    /// `minecraft:flat_all_dimensions`), as `PaperProps::with_dimensions` does for Paper;
    /// `None` loads the overworld only.
    pub dimensions: Option<String>,
    /// Plank runs in lockstep test mode (ADR 0029): `/lockstep` exists and writes its dumps
    /// to `<server folder>/lockstep/`. Paper's side is the seed plugin (`paper_files`).
    pub lockstep: bool,
    /// The game version both servers run (26.3 unless a 26.4 comparison asks).
    pub version: plank_data::GameVersion,
    /// Paper's `unsupported-settings`, on both servers.
    pub unsupported: plank_types::UnsupportedSettings,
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
            keep_entities: false,
            max_block_ticks: None,
            biome: None,
            paper_files: Vec::new(),
            paper_properties: Vec::new(),
            dimensions: None,
            lockstep: false,
            unsupported: plank_types::UnsupportedSettings::default(),
            version: plank_data::GameVersion::default(),
        }
    }
}

impl TickSetup {
    /// The same setup with this `server.properties` entry (see
    /// [`TickSetup::paper_properties`]).
    #[must_use]
    pub fn with_paper_property(mut self, key: &str, value: &str) -> Self {
        self.paper_properties
            .push((key.to_owned(), value.to_owned()));
        self
    }

    /// The same setup with a file written to Paper's `/data/<path>` before its first start
    /// (Plank ignores it): the seeded-random plugin, for example.
    #[must_use]
    pub fn with_paper_file(mut self, path: &str, contents: impl Into<Vec<u8>>) -> Self {
        self.paper_files.push((path.to_owned(), contents.into()));
        self
    }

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

    /// The same setup on a new flat world of the one biome `name` (`windswept_hills` or
    /// `minecraft:windswept_hills`).
    #[must_use]
    pub fn with_biome(mut self, name: &str) -> Self {
        let id = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        self.biome = Some(id);
        self
    }

    /// The same setup with the nether and the end loaded on both servers, generated with
    /// `level_type` (for example `minecraft:flat_all_dimensions`).
    #[must_use]
    pub fn with_dimensions(mut self, level_type: &str) -> Self {
        self.dimensions = Some(level_type.to_owned());
        self
    }
}

/// The `generator-settings` of a classic flat world (bedrock, two dirt, grass) whose only
/// biome is `biome`, without features, lakes or structures, as Paper reads them.
pub fn flat_generator_settings(biome: &str) -> String {
    format!(
        "{{\"biome\":\"{biome}\",\"features\":false,\"lakes\":false,\"layers\":[\
         {{\"block\":\"minecraft:bedrock\",\"height\":1}},{{\"block\":\"minecraft:dirt\",\"height\":2}},\
         {{\"block\":\"minecraft:grass_block\",\"height\":1}}],\"structure_overrides\":[]}}"
    )
}

/// Creates a new flat world in `dir` whose only biome is `biome` (the classic layers and the
/// settings Plank would store for a new world), so the server started on it generates that
/// biome everywhere. The world is stored in `version`'s format: this process has not yet
/// installed the version of the server that will open it, and a 26.4 server refuses a world
/// stored as 26.3.
pub fn create_flat_world(dir: &Path, biome: &str, version: plank_data::GameVersion) -> Result<()> {
    plank_data::game_data::with_version(version, || write_flat_world(dir, biome))
}

/// [`create_flat_world`] in the format of the thread's selected version.
fn write_flat_world(dir: &Path, biome: &str) -> Result<()> {
    use plank_ports::ChunkGenerator as _;

    let overworld = plank_data::dimension::dimension_type("minecraft:overworld")
        .context("the generated data lacks the overworld dimension type")?;
    let settings = reference_settings();
    let new_world = plank_anvil::NewWorldOptions {
        seed: settings.seed,
        game_mode: settings.game_mode,
        difficulty: settings.difficulty,
        hardcore: settings.hardcore,
        preset: plank_anvil::WorldPreset::Flat(plank_ports::FlatSettings {
            biome: biome.to_owned(),
            ..plank_ports::FlatSettings::classic()
        }),
        generate_structures: false,
        spawn_y: plank_worldgen::FlatGenerator::classic().spawn_height(overworld),
    };
    let level_name = reference_world(dir).level_name;
    let options = plank_anvil::AnvilOptions::new(dir.to_path_buf(), level_name, new_world);
    // Opening creates `level.dat`; dropping the opened world releases its lock.
    let opened = plank_anvil::open_world(options)
        .with_context(|| format!("creating a {biome} flat world"))?;
    drop(opened);
    Ok(())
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

#[allow(
    clippy::large_enum_variant,
    reason = "one harness value per test; boxing buys nothing"
)]
enum Backend {
    Paper(ThrowawayPaper),
    Plank(PlankUnderTest),
}

/// A server for a tick script: a throwaway Paper or an in-process Plank (see the module
/// documentation for the shared settings).
pub struct TickServer {
    backend: Backend,
    operators: Vec<String>,
    /// The version the players speak.
    pub version: plank_data::GameVersion,
}

impl TickServer {
    /// Starts a server of `kind` with `setup` and applies the shared world rules.
    pub fn start(kind: Kind, setup: &TickSetup) -> Result<Self> {
        // Work before the server starts (a flat world's dimension type, for example) reads the
        // registry data, so install it here, once, before either backend is built.
        plank_mojang::testing::install_registries()?;
        let names: Vec<&str> = setup.operators.iter().map(String::as_str).collect();
        let ops = operators_json(&names, OPERATOR_LEVEL);
        let backend = match kind {
            Kind::Paper => {
                // No structures: the flat preset's villages bring trees whose leaves tick as
                // soon as the game is stepped (M9 design §3, W0 results).
                let mut props = if setup.version == plank_data::GameVersion::V26_4 {
                    crate::harness::paper_26_4_props(setup.view_distance)
                } else {
                    PaperProps::flat(setup.view_distance)
                }
                .with("spawn-protection", "0")
                .with("generate-structures", "false");
                if let (None, Some(biome)) = (&setup.world, &setup.biome) {
                    props = props.with_env("GENERATOR_SETTINGS", &flat_generator_settings(biome));
                }
                if let Some(level_type) = &setup.dimensions {
                    props = props.with_dimensions();
                    level_type.clone_into(&mut props.level_type);
                }
                props.simulation_distance = setup.simulation_distance;
                props.unsupported = setup.unsupported;
                for (key, value) in &setup.paper_properties {
                    props = props.with(key, value);
                }
                let mut extras = ThrowawayExtras::default().file("ops.json", ops.as_bytes());
                for (path, contents) in &setup.paper_files {
                    extras = extras.file(path, contents.clone());
                }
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
                } else if let Some(biome) = &setup.biome {
                    create_flat_world(world.path(), biome, setup.version)?;
                }
                std::fs::write(world.server_dir().join("ops.json"), ops)
                    .context("writing ops.json")?;
                let mut settings = reference_settings();
                if setup.lockstep {
                    settings.lockstep = Some(world.server_dir().join("lockstep"));
                }
                settings.view_distance = setup.view_distance;
                settings.simulation_distance = setup.simulation_distance;
                settings.spawn_protection = 0;
                // The server binary takes these from `PlankConfig`; here the two are apart.
                settings.unsupported = setup.unsupported;
                for (key, value) in &setup.paper_properties {
                    if key == "pause-when-empty-seconds" {
                        settings.pause_when_empty_seconds = value
                            .parse()
                            .context("pause-when-empty-seconds is a number")?;
                    }
                }
                let mut config = reference_world(world.path());
                if let Some(level_type) = &setup.dimensions {
                    config = with_dimensions(config);
                    level_type.clone_into(&mut config.level_type);
                }
                let mut plank = PlankConfig::default();
                plank.world.game_version = setup.version;
                if let Some(cap) = setup.max_block_ticks {
                    plank.ticks.max_block_ticks = cap;
                }
                plank.unsupported = setup.unsupported;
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
            version: setup.version,
        };
        server.prepare(setup)?;
        Ok(server)
    }

    /// The dump `/lockstep begin .. <name>` wrote (see [`TickSetup::lockstep`]): Plank's file in
    /// place, the seed plugin's copied out of the container.
    pub fn lockstep_dump(&self, name: &str) -> Result<String> {
        match &self.backend {
            Backend::Plank(plank) => {
                let path = plank
                    .server_dir()
                    .join("lockstep")
                    .join(format!("{name}.txt"));
                std::fs::read_to_string(&path)
                    .with_context(|| format!("reading {}", path.display()))
            }
            Backend::Paper(paper) => {
                let dir = tempfile::tempdir().context("creating a temporary folder")?;
                let dest = dir.path().join("dump.txt");
                paper.copy_out(&format!("/data/plugins/PlankSeed/{name}.txt"), &dest)?;
                std::fs::read_to_string(&dest).context("reading the copied dump")
            }
        }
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
        self.records_in(OVERWORLD_REGIONS, chunks)
    }

    /// The saved entity chunks of `chunks` (the overworld's `entities` folder), read like
    /// [`TickServer::chunk_records`]; [`saved_entities`] lists a record's entities.
    pub fn entity_records(&self, chunks: &[ChunkPos]) -> Result<BTreeMap<ChunkPos, ChunkRecord>> {
        self.records_in(OVERWORLD_ENTITIES, chunks)
    }

    /// A saved data document of the overworld, `dimensions/minecraft/overworld/data/minecraft/<id>.dat` (run `save-all flush`
    /// first), as its raw (still compressed) bytes: Plank's file is read in place, Paper's is
    /// copied out of the container. `None` when the server has not written it.
    pub fn saved_data(&self, id: &str) -> Result<Option<Vec<u8>>> {
        // The overworld's saved data lives in its dimension folder.
        let relative = format!("dimensions/minecraft/overworld/data/minecraft/{id}.dat");
        match &self.backend {
            Backend::Plank(plank) => {
                let path = plank.world_path().join(&relative);
                if !path.is_file() {
                    return Ok(None);
                }
                Ok(Some(std::fs::read(path)?))
            }
            Backend::Paper(paper) => {
                let copies = tempfile::tempdir().context("creating a temporary folder")?;
                let dest = copies.path().join("saved.dat");
                match paper.copy_out(&format!("/data/world/{relative}"), &dest) {
                    Ok(()) => Ok(Some(std::fs::read(dest)?)),
                    Err(_) => Ok(None),
                }
            }
        }
    }

    /// The records of `chunks` in the region files of `folder` (relative to the world folder).
    fn records_in(
        &self,
        folder: &str,
        chunks: &[ChunkPos],
    ) -> Result<BTreeMap<ChunkPos, ChunkRecord>> {
        let regions: BTreeSet<(i32, i32)> = chunks.iter().map(|c| (c.x >> 5, c.z >> 5)).collect();
        let copies = tempfile::tempdir().context("creating a temporary folder")?;
        let mut records = BTreeMap::new();
        for (rx, rz) in regions {
            let name = format!("r.{rx}.{rz}.mca");
            let path = match &self.backend {
                Backend::Plank(plank) => plank.world_path().join(folder).join(&name),
                Backend::Paper(paper) => {
                    let dest = copies.path().join(&name);
                    let copied = paper.copy_out(&format!("/data/world/{folder}/{name}"), &dest);
                    match copied {
                        Ok(()) => {}
                        // Paper writes an entity region file only once it saves an entity.
                        Err(_) if folder == OVERWORLD_ENTITIES => continue,
                        Err(e) => return Err(e),
                    }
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
        if self.kind() == Kind::Paper && !setup.keep_entities {
            // The flat world starts with animals.
            rcon.command("kill @e[type=!minecraft:player]")?;
            std::thread::sleep(Duration::from_secs(2));
            rcon.command("kill @e[type=!minecraft:player]")?;
        }
        Ok(())
    }

    /// Restarts a Paper server on the same world: a clean stop (which saves every chunk), a new
    /// start of the same container. No script may be running (each holds a borrow). The game
    /// is not frozen again: the server runs from its start until the next
    /// [`TickScript::start`], so set up what must not move in those ticks afterwards. Plank:
    /// not supported (an error).
    pub fn restart(&mut self) -> Result<()> {
        match &mut self.backend {
            Backend::Paper(paper) => paper.restart(),
            Backend::Plank(_) => bail!("TickServer::restart supports Paper only"),
        }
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
    /// Show every sound pitch (three decimals). Off for suites with sounds whose pitch is
    /// drawn at random: those sounds ([`random_pitch`]) then show `-`, every other one its
    /// pitch.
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
    render_with(packets, options, RenderExtras::default())
}

/// What [`render_with`] shows on top of [`render`] (M9b design §3 W0-X1): the menu packets a
/// player with a menu open receives and the item entities that spawn. Everything is off by
/// default, so scripts that do not ask render exactly as before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent render switches, like RenderOptions"
)]
pub struct RenderExtras {
    /// Menu packets, in arrival order: `open_screen` (`open w1 furnace`),
    /// `container_set_content` (`content w1 s1 [0=2 iron_ore, 1=1 coal] carried -`, non-empty
    /// slots only), `container_set_slot` (`slot w1 s2 #0 1 iron_ore`), `container_set_data`
    /// (`data w1 2=1`) and `container_close` (`close w1`).
    pub menus: bool,
    /// Item entities: the `add_entity` of each `minecraft:item` (`item I1 at (x, y, z)`, the
    /// labels counting spawns within the record) and the stack of its `set_entity_data`
    /// (`item_data I1 1 cooked_beef`).
    pub items: bool,
    /// With `items`: each spawn's motion too (`motion (vx, vy, vz)`, three decimals). Off where
    /// the motion is drawn from the level random.
    pub item_motion: bool,
    /// Mob effects: `update_mob_effect` (`effect <entity> <effect> amp <n> dur <n> flags <bits>`)
    /// and `remove_mob_effect`, in arrival order (V1: a beacon's or a conduit's power).
    pub effects: bool,
}

impl RenderExtras {
    /// Menu packets only.
    pub const MENUS: Self = Self {
        menus: true,
        items: false,
        item_motion: false,
        effects: false,
    };
    /// Menu packets and item spawns with their motion.
    pub const ALL: Self = Self {
        menus: true,
        items: true,
        item_motion: true,
        effects: true,
    };
}

/// Whether [`render_with`] shows `packet` with `options` and `extras`; only these keep a step's
/// settle going. An item's `set_entity_data` does not count (its `add_entity` does).
pub fn is_rendered_packet(packet: &Captured, options: RenderOptions, extras: RenderExtras) -> bool {
    is_rendered_full(packet, options, extras, EntityRender::default())
}

/// Whether [`render_full`] shows `packet`; only these keep a step's settle going. Entity data
/// alone does not count (it follows the spawn or the movement it belongs to).
pub fn is_rendered_full(
    packet: &Captured,
    options: RenderOptions,
    extras: RenderExtras,
    entities: EntityRender,
) -> bool {
    if packet.state != State::Play {
        return false;
    }
    if entities.entities && is_entity_signal(packet.id) {
        return true;
    }
    if entities.entities && entities.projectiles && is_projectile_signal(packet.id) {
        return true;
    }
    if is_rendered(packet.id, options) {
        return true;
    }
    match packet.id {
        cb::OPEN_SCREEN
        | cb::CONTAINER_SET_CONTENT
        | cb::CONTAINER_SET_SLOT
        | cb::CONTAINER_SET_DATA
        | cb::CONTAINER_CLOSE => extras.menus,
        cb::ADD_ENTITY => extras.items && item_spawn(packet).is_some(),
        cb::UPDATE_MOB_EFFECT | cb::REMOVE_MOB_EFFECT => extras.effects,
        _ => false,
    }
}

/// [`render`] plus what `extras` asks for, all in arrival order.
pub fn render_with(
    packets: &[Captured],
    options: RenderOptions,
    extras: RenderExtras,
) -> Vec<String> {
    render_full(
        packets,
        options,
        extras,
        EntityRender::default(),
        &mut EntityLabels::default(),
    )
}

/// [`render_with`] plus the entity packets `entities` asks for, all in arrival order; entities
/// are named through `labels` (new spawns get the next label). With [`EntityRender::entities`]
/// an item's spawn renders as an entity line rather than [`RenderExtras::items`]' item line.
pub fn render_full(
    packets: &[Captured],
    options: RenderOptions,
    extras: RenderExtras,
    entities: EntityRender,
    labels: &mut EntityLabels,
) -> Vec<String> {
    if extras.items || entities.entities {
        // Entity data with stacks decodes through the process-wide component measure.
        stacks::install();
    }
    // Item entity ids spawned in these packets and their labels.
    let mut items: BTreeMap<i32, String> = BTreeMap::new();
    // Each line with the chunk of its block update (`None` for other lines).
    let mut lines: Vec<(String, Option<(i32, i32)>)> = Vec::new();
    for packet in packets {
        if packet.state != State::Play {
            continue;
        }
        let text = if is_rendered(packet.id, options) {
            Some(line(packet, options))
        } else if let Some(text) = entity_line(packet, options, entities, labels) {
            Some(text)
        } else {
            extra_line(packet, extras, &mut items)
        };
        if let Some(text) = text {
            lines.push((text, update_chunk(packet)));
        }
    }
    sort_update_runs(&mut lines);
    lines.into_iter().map(|(line, _)| line).collect()
}

/// The `add_entity` of an item entity, decoded.
fn item_spawn(packet: &Captured) -> Option<AddEntity> {
    let add = decode_exact::<AddEntity>(&packet.body).ok()?;
    (entry("minecraft:entity_type", add.entity_type.0) == "item").then_some(add)
}

/// A menu or item packet as a line (`None`: not shown with `extras`).
fn extra_line(
    packet: &Captured,
    extras: RenderExtras,
    items: &mut BTreeMap<i32, String>,
) -> Option<String> {
    let body = packet.body.as_slice();
    let text = match packet.id {
        cb::OPEN_SCREEN if extras.menus => decoded::<OpenScreen>(body).map(|open| {
            format!(
                "open w{} {}",
                open.container_id.0,
                entry("minecraft:menu", open.menu_type.0)
            )
        }),
        cb::CONTAINER_SET_CONTENT if extras.menus => {
            Ok(match stacks::decode_container_set_content(body) {
                Ok(content) => {
                    let slots: Vec<String> = content
                        .items
                        .iter()
                        .enumerate()
                        .map(|(i, stack)| (i, encoded_text(stack)))
                        .filter(|(_, text)| text != "-")
                        .map(|(i, text)| format!("{i}={text}"))
                        .collect();
                    format!(
                        "content w{} s{} [{}] carried {}",
                        content.container_id.0,
                        content.state_id.0,
                        slots.join(", "),
                        encoded_text(&content.carried)
                    )
                }
                Err(e) => format!("content <undecodable: {e:#}> {}", hex(body)),
            })
        }
        cb::CONTAINER_SET_SLOT if extras.menus => {
            Ok(match stacks::decode_container_set_slot(body) {
                Ok(set) => format!(
                    "slot w{} s{} #{} {}",
                    set.container_id.0,
                    set.state_id.0,
                    set.slot,
                    encoded_text(&set.stack)
                ),
                Err(e) => format!("slot <undecodable: {e:#}> {}", hex(body)),
            })
        }
        cb::CONTAINER_SET_DATA if extras.menus => decoded::<ContainerSetData>(body)
            .map(|data| format!("data w{} {}={}", data.container_id.0, data.id, data.value)),
        cb::CONTAINER_CLOSE if extras.menus => {
            decoded::<ContainerClose>(body).map(|close| format!("close w{}", close.container_id.0))
        }
        cb::ADD_ENTITY if extras.items => {
            let add = item_spawn(packet)?;
            let label = format!("I{}", items.len() + 1);
            items.insert(add.entity_id.0, label.clone());
            let motion = if extras.item_motion {
                let v = add.velocity.0;
                format!(" motion ({:.3}, {:.3}, {:.3})", v.x, v.y, v.z)
            } else {
                String::new()
            };
            Ok(format!(
                "item {label} at ({:.3}, {:.3}, {:.3}){motion}",
                add.x, add.y, add.z
            ))
        }
        cb::SET_ENTITY_DATA if extras.items => {
            let data = decode_exact::<SetEntityData>(body).ok()?;
            let label = items.get(&data.entity_id.0)?;
            let stacks: Vec<String> = data
                .items
                .iter()
                .filter_map(|item| match &item.value {
                    EntityDataValue::ItemStack(stack) => Some(encoded_text(stack)),
                    _ => None,
                })
                .collect();
            if stacks.is_empty() {
                return None;
            }
            Ok(format!("item_data {label} {}", stacks.join(", ")))
        }
        cb::UPDATE_MOB_EFFECT if extras.effects => decoded::<UpdateMobEffect>(body).map(|e| {
            format!(
                "effect {} {} amp {} dur {} flags {:04b}",
                e.entity_id.0,
                entry("minecraft:mob_effect", e.effect.0),
                e.amplifier.0,
                e.duration.0,
                e.flags
            )
        }),
        cb::REMOVE_MOB_EFFECT if extras.effects => decoded::<RemoveMobEffect>(body).map(|e| {
            format!(
                "remove_effect {} {}",
                e.entity_id.0,
                entry("minecraft:mob_effect", e.effect.0)
            )
        }),
        _ => return None,
    };
    Some(text.unwrap_or_else(|e| format!("{} {e}", packet.name())))
}

// =============================================================================================
// Entities (M10 W0b, X1)
// =============================================================================================

/// What [`render_full`] shows of the entity packets (M10 design §3 W0b, X1). Everything is off
/// by default, so scripts that do not ask render exactly as before.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent render switches, like RenderOptions"
)]
pub struct EntityRender {
    /// Entity packets, in arrival order: `add_entity E1 item at (x, y, z) data 0`,
    /// `entity_data E1 [8=1 dirt]`, `motion E1`, `move E1 (dx, dy, dz)/4096 ground`,
    /// `rot E1 yaw pitch`, `sync E1 at (x, y, z) …`, `teleport E1 …`, `take E1 by @Alpha 1`,
    /// `remove [E1, E2]`, `explode at (x, y, z) r 4 blocks 12 …`, `transient_block (x, y, z)
    /// sand`, `entity_event E1 3`, `sound_entity …`, `set_experience …` and `bundle` (each
    /// `bundle_delimiter`).
    pub entities: bool,
    /// With `entities`: the motion of spawns and `set_entity_motion` values (four decimals).
    /// Off where the motion is drawn from a random.
    pub motion: bool,
    /// With `entities`: the values of `set_entity_data` (off: only the indices).
    pub data: bool,
    /// With `entities` (M10b W0): the owner of a spawn whose `add_entity` data names a known
    /// entity (`data 7 (owner @Alpha)`), and the packets of shooting and being hit:
    /// `projectile_power E1 0.1`, `cooldown minecraft:ender_pearl 20`, `game_event 6 0`,
    /// `damage_event @Bravo minecraft:arrow cause @Alpha direct E1`, `hurt_animation @Bravo
    /// yaw 90`, `set_health 14 food 20 saturation 5`, `equipment @Alpha 0=1 bow`, `effect
    /// @Bravo minecraft:poison amplifier 0 duration 100 flags 2`, `remove_effect …`,
    /// `animate @Alpha 0` and `player_position (x, y, z) yaw 0 pitch 0` (a teleport of the
    /// receiving player).
    pub projectiles: bool,
}

impl EntityRender {
    /// Every entity packet with its motion and data.
    pub const ALL: Self = Self {
        entities: true,
        motion: true,
        data: true,
        projectiles: false,
    };
    /// Every entity packet with its data, motions hidden.
    pub const NO_MOTION: Self = Self {
        entities: true,
        motion: false,
        data: true,
        projectiles: false,
    };
    /// [`EntityRender::ALL`] plus the owners and the shooting and hit packets
    /// ([`EntityRender::projectiles`]).
    pub const PROJECTILES: Self = Self {
        entities: true,
        motion: true,
        data: true,
        projectiles: true,
    };
    /// [`EntityRender::PROJECTILES`] with motions hidden (spawns whose motion is drawn from a
    /// random: dispensed projectiles, primed TNT).
    pub const PROJECTILES_NO_MOTION: Self = Self {
        entities: true,
        motion: false,
        data: true,
        projectiles: true,
    };
}

/// Entity names for rendering: players by name (`@Alpha`), other entities by spawn order
/// within a script (`E1`, `E2`, …; an entity paired again keeps its label).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntityLabels {
    by_id: BTreeMap<i32, String>,
    spawned: u32,
}

impl EntityLabels {
    /// Names the entity id of player `name` `@name`.
    pub fn player(&mut self, id: i32, name: &str) {
        self.by_id.insert(id, format!("@{name}"));
    }

    /// The label of `id`, giving it the next spawn label when it has none.
    pub fn spawned(&mut self, id: i32) -> String {
        if let Some(label) = self.by_id.get(&id) {
            return label.clone();
        }
        self.spawned += 1;
        let label = format!("E{}", self.spawned);
        self.by_id.insert(id, label.clone());
        label
    }

    /// The label of `id` (`#<id>` when it never spawned in view).
    pub fn label(&self, id: i32) -> String {
        self.by_id
            .get(&id)
            .cloned()
            .unwrap_or_else(|| format!("#{id}"))
    }

    /// The label of `id` when it has one.
    fn known(&self, id: i32) -> Option<&str> {
        self.by_id.get(&id).map(String::as_str)
    }

    /// The entity id labelled `label`.
    pub fn id_of(&self, label: &str) -> Option<i32> {
        self.by_id
            .iter()
            .find_map(|(id, l)| (l == label).then_some(*id))
    }

    /// How many non-player entities got a label.
    pub fn spawn_count(&self) -> u32 {
        self.spawned
    }
}

/// Whether an entity packet with this clientbound id keeps a step's settle going (with
/// [`EntityRender::entities`]).
fn is_entity_signal(id: i32) -> bool {
    matches!(
        id,
        cb::ADD_ENTITY
            | cb::REMOVE_ENTITIES
            | cb::SET_ENTITY_MOTION
            | ADD_ENTITY_MOTION
            | cb::MOVE_ENTITY_POS
            | cb::MOVE_ENTITY_POS_ROT
            | cb::MOVE_ENTITY_ROT
            | cb::ENTITY_POSITION_SYNC
            | cb::TELEPORT_ENTITY
            | cb::TAKE_ITEM_ENTITY
            | cb::EXPLODE
            | cb::ADD_TRANSIENT_BLOCK
            | cb::ENTITY_EVENT
            | cb::SOUND_ENTITY
            | cb::SET_EXPERIENCE
    )
}

/// Whether a clientbound id is one of the shooting and hit packets [`EntityRender::projectiles`]
/// shows (each keeps a step's settle going).
fn is_projectile_signal(id: i32) -> bool {
    matches!(
        id,
        cb::PROJECTILE_POWER
            | cb::COOLDOWN
            | cb::GAME_EVENT
            | cb::DAMAGE_EVENT
            | cb::HURT_ANIMATION
            | cb::SET_HEALTH
            | cb::SET_EQUIPMENT
            | cb::UPDATE_MOB_EFFECT
            | cb::REMOVE_MOB_EFFECT
            | cb::ANIMATE
            | cb::PLAYER_POSITION
    )
}

/// One of the packets [`is_projectile_signal`] lists, as a line.
fn projectile_line(packet: &Captured, labels: &EntityLabels) -> Option<String> {
    let body = packet.body.as_slice();
    let n = |id: i32| labels.label(id);
    let text = match packet.id {
        cb::PROJECTILE_POWER => decoded::<ProjectilePower>(body).map(|p| {
            format!(
                "projectile_power {} {}",
                n(p.entity_id.0),
                p.acceleration_power
            )
        }),
        cb::COOLDOWN => {
            decoded::<Cooldown>(body).map(|c| format!("cooldown {} {}", c.group, c.duration.0))
        }
        cb::GAME_EVENT => {
            decoded::<GameEvent>(body).map(|g| format!("game_event {} {}", g.event, g.param))
        }
        cb::DAMAGE_EVENT => decoded::<DamageEvent>(body).map(|d| {
            let position = d
                .source_position
                .map_or_else(String::new, |p| format!(" at {}", exact3(p.x, p.y, p.z)));
            format!(
                "damage_event {} {} cause {} direct {}{position}",
                n(d.entity_id.0),
                entry("minecraft:damage_type", d.source_type.0),
                d.source_cause_id.0.map_or_else(|| "-".to_owned(), n),
                d.source_direct_id.0.map_or_else(|| "-".to_owned(), n),
            )
        }),
        cb::HURT_ANIMATION => decoded::<HurtAnimation>(body)
            .map(|h| format!("hurt_animation {} yaw {}", n(h.entity_id.0), h.yaw)),
        cb::SET_HEALTH => decoded::<SetHealth>(body).map(|h| {
            format!(
                "set_health {} food {} saturation {}",
                h.health, h.food.0, h.saturation
            )
        }),
        cb::SET_EQUIPMENT => {
            stacks::install();
            match stacks::decode_set_equipment(body) {
                Ok(e) => {
                    let entries: Vec<String> = e
                        .entries
                        .iter()
                        .map(|s| format!("{}={}", s.slot, encoded_text(&s.stack)))
                        .collect();
                    Ok(format!(
                        "equipment {} {}",
                        n(e.entity_id.0),
                        entries.join(" ")
                    ))
                }
                Err(e) => Ok(format!("equipment <undecodable: {e:#}> {}", hex(body))),
            }
        }
        cb::UPDATE_MOB_EFFECT => decoded::<UpdateMobEffect>(body).map(|e| {
            format!(
                "effect {} {} amplifier {} duration {} flags {}",
                n(e.entity_id.0),
                entry("minecraft:mob_effect", e.effect.0),
                e.amplifier.0,
                e.duration.0,
                e.flags
            )
        }),
        cb::REMOVE_MOB_EFFECT => decoded::<RemoveMobEffect>(body).map(|e| {
            format!(
                "remove_effect {} {}",
                n(e.entity_id.0),
                entry("minecraft:mob_effect", e.effect.0)
            )
        }),
        cb::ANIMATE => {
            decoded::<Animate>(body).map(|a| format!("animate {} {}", n(a.entity_id.0), a.action))
        }
        cb::PLAYER_POSITION => decoded::<PlayerPosition>(body).map(|p| {
            format!(
                "player_position {} yaw {} pitch {}",
                exact3(p.x, p.y, p.z),
                p.yaw,
                p.pitch
            )
        }),
        _ => return None,
    };
    Some(text.unwrap_or_else(|e| format!("{} {e}", packet.name())))
}

/// A vector of doubles as `(x, y, z)` with Rust's shortest exact form.
fn exact3(x: f64, y: f64, z: f64) -> String {
    format!("({x}, {y}, {z})")
}

/// A velocity as `(x, y, z)` with four decimals.
fn motion3(v: plank_types::Vec3) -> String {
    format!("({:.4}, {:.4}, {:.4})", v.x, v.y, v.z)
}

fn ground(on_ground: bool) -> &'static str {
    if on_ground { " ground" } else { "" }
}

fn delta_text(delta: &VecDelta) -> String {
    match delta {
        VecDelta::Linear { xa, ya, za } => format!("({xa}, {ya}, {za})/4096"),
        VecDelta::Stepped { steps, .. } => {
            let parts: Vec<String> = steps
                .iter()
                .map(|s| format!("+{}t ({}, {}, {})", s.ticks, s.xa, s.ya, s.za))
                .collect();
            format!("[{}]/4096", parts.join(", "))
        }
    }
}

/// A synched data value as text (`b3`, `7`, `0.5f`, `true`, item stacks and block states by
/// name).
pub fn data_value_text(value: &EntityDataValue) -> String {
    match value {
        EntityDataValue::Byte(b) => format!("b{b}"),
        EntityDataValue::Int(i) => i.to_string(),
        EntityDataValue::Long(l) => format!("{l}L"),
        EntityDataValue::Float(f) => format!("{f}f"),
        EntityDataValue::String(s) => format!("{s:?}"),
        EntityDataValue::ItemStack(stack) => encoded_text(stack),
        EntityDataValue::Boolean(b) => b.to_string(),
        EntityDataValue::BlockPos(pos) => pos_text(*pos),
        EntityDataValue::OptionalBlockPos(pos) => pos.map_or_else(|| "-".to_owned(), pos_text),
        EntityDataValue::BlockState(state) => state_name(*state),
        EntityDataValue::OptionalBlockState(state) => {
            state.map_or_else(|| "-".to_owned(), state_name)
        }
        EntityDataValue::Pose(pose) => format!("pose {pose}"),
        EntityDataValue::Particle(particle) => particle_text(particle),
        EntityDataValue::Particles(particles) => format!(
            "[{}]",
            particles
                .iter()
                .map(particle_text)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        EntityDataValue::OptionalUnsignedInt(v) => {
            v.map_or_else(|| "-".to_owned(), |v| v.to_string())
        }
        other => format!("{other:?}"),
    }
}

fn particle_name(particle: &ParticleOptions) -> String {
    entry("minecraft:particle_type", particle.type_id())
}

/// A particle of a synched particle list: its name, with the colour of an effect particle
/// (`minecraft:entity_effect #fff82423`).
fn particle_text(particle: &ParticleOptions) -> String {
    match particle {
        ParticleOptions::EntityEffect(argb) => format!("{} #{argb:08x}", particle_name(particle)),
        other => particle_name(other),
    }
}

fn sound_name(sound: &SoundEventRef) -> String {
    match sound {
        SoundEventRef::Registry(id) => entry("minecraft:sound_event", *id),
        SoundEventRef::Direct { location, .. } => location.to_string(),
    }
}

/// An `explode` as a line.
fn explode_text(e: &Explode) -> String {
    let knockback = e
        .player_knockback
        .map_or_else(|| "-".to_owned(), |k| exact3(k.x, k.y, k.z));
    let particles: Vec<String> = e
        .block_particles
        .iter()
        .map(|p| {
            format!(
                "{}x{} {}/{}",
                particle_name(&p.info.particle),
                p.weight.0,
                p.info.scaling,
                p.info.speed
            )
        })
        .collect();
    format!(
        "explode at {} r {} blocks {} knockback {knockback} {} {}{} [{}]",
        exact3(e.center.x, e.center.y, e.center.z),
        e.radius,
        e.block_count,
        e.explosion_particle
            .as_ref()
            .map_or_else(|| "-".to_owned(), particle_name),
        e.explosion_sound
            .as_ref()
            .map_or_else(|| "-".to_owned(), sound_name),
        if e.play_sound { "" } else { " silent" },
        particles.join(", ")
    )
}

/// An `entity_position_sync` as a line.
fn sync_text(m: &EntityPositionSync, labels: &EntityLabels) -> String {
    let at = match &m.position {
        PositionPath::Linear(p) => exact3(p.x, p.y, p.z),
        PositionPath::Stepped { steps, .. } => {
            let parts: Vec<String> = steps
                .iter()
                .map(|s| {
                    format!(
                        "+{}t {}",
                        s.tick_offset.0,
                        exact3(s.position.x, s.position.y, s.position.z)
                    )
                })
                .collect();
            format!("[{}]", parts.join(", "))
        }
    };
    format!(
        "sync {} at {at} rot {} {}{}",
        labels.label(m.entity_id.0),
        m.yaw,
        m.pitch,
        ground(m.on_ground)
    )
}

/// An `add_entity` as a line, giving the entity its label.
fn spawn_text(add: &AddEntity, entities: EntityRender, labels: &mut EntityLabels) -> String {
    let label = labels.spawned(add.entity_id.0);
    let motion = if entities.motion {
        format!(" motion {}", motion3(add.velocity.0))
    } else {
        String::new()
    };
    let owner = if entities.projectiles && add.data.0 != 0 {
        labels
            .known(add.data.0)
            .map_or_else(String::new, |owner| format!(" (owner {owner})"))
    } else {
        String::new()
    };
    let kind = entry("minecraft:entity_type", add.entity_type.0);
    format!(
        "add_entity {label} {kind} at {} data {}{owner}{motion}{}",
        exact3(add.x, add.y, add.z),
        add.data.0,
        spawn_rotation(&kind, add)
    )
}

/// An entity packet as a line (`None`: not an entity packet, or `entities` is off).
fn entity_line(
    packet: &Captured,
    options: RenderOptions,
    entities: EntityRender,
    labels: &mut EntityLabels,
) -> Option<String> {
    if !entities.entities {
        return None;
    }
    let body = packet.body.as_slice();
    let text = match packet.id {
        cb::BUNDLE_DELIMITER => Ok("bundle".to_owned()),
        cb::ADD_ENTITY => decoded::<AddEntity>(body).map(|add| spawn_text(&add, entities, labels)),
        cb::SET_ENTITY_DATA => Ok(match decode_exact::<SetEntityData>(body) {
            Ok(data) => {
                let values: Vec<String> = data
                    .items
                    .iter()
                    .map(|item| {
                        if entities.data {
                            format!("{}={}", item.index, data_value_text(&item.value))
                        } else {
                            item.index.to_string()
                        }
                    })
                    .collect();
                format!(
                    "entity_data {} [{}]",
                    labels.label(data.entity_id.0),
                    values.join(", ")
                )
            }
            // Particle and profile serializers are not modelled.
            Err(_) => format!("entity_data <undecodable> {}", hex(body)),
        }),
        cb::SET_ENTITY_MOTION => decoded::<SetEntityMotion>(body).map(|m| {
            let label = labels.label(m.entity_id.0);
            if entities.motion {
                format!("motion {label} {}", motion3(m.velocity.0))
            } else {
                format!("motion {label}")
            }
        }),
        ADD_ENTITY_MOTION => decoded::<AddEntityMotion>(body).map(|m| {
            let label = labels.label(m.entity_id.0);
            if entities.motion {
                format!("add_entity_motion {label} {}", motion3(m.impulse.0))
            } else {
                format!("add_entity_motion {label}")
            }
        }),
        cb::MOVE_ENTITY_POS => decoded::<MoveEntityPos>(body).map(|m| {
            format!(
                "move {} {}{}",
                labels.label(m.entity_id.0),
                delta_text(&m.delta),
                ground(m.on_ground)
            )
        }),
        cb::MOVE_ENTITY_POS_ROT => decoded::<MoveEntityPosRot>(body).map(|m| {
            format!(
                "move {} {} rot {} {}{}",
                labels.label(m.entity_id.0),
                delta_text(&m.delta),
                unpack_degrees(m.yaw),
                unpack_degrees(m.pitch),
                ground(m.on_ground)
            )
        }),
        cb::MOVE_ENTITY_ROT => decoded::<MoveEntityRot>(body).map(|m| {
            format!(
                "rot {} {} {}{}",
                labels.label(m.entity_id.0),
                unpack_degrees(m.yaw),
                unpack_degrees(m.pitch),
                ground(m.on_ground)
            )
        }),
        cb::ENTITY_POSITION_SYNC => {
            decoded::<EntityPositionSync>(body).map(|m| sync_text(&m, labels))
        }
        _ if entities.projectiles && is_projectile_signal(packet.id) => {
            return projectile_line(packet, labels);
        }
        _ => return other_entity_line(packet, options, labels),
    };
    Some(text.unwrap_or_else(|e| format!("{} {e}", packet.name())))
}

/// The entity packets [`entity_line`] leaves to this function: teleports, pickups, removals,
/// explosions, transient blocks, entity events and sounds, experience.
fn other_entity_line(
    packet: &Captured,
    options: RenderOptions,
    labels: &EntityLabels,
) -> Option<String> {
    let body = packet.body.as_slice();
    let text = match packet.id {
        cb::TELEPORT_ENTITY => decoded::<TeleportEntity>(body).map(|t| {
            let c = t.change;
            format!(
                "teleport {} at {} delta {} rot {} {} relative {:#x}{}",
                labels.label(t.entity_id.0),
                exact3(c.position.x, c.position.y, c.position.z),
                exact3(c.delta.x, c.delta.y, c.delta.z),
                c.yaw,
                c.pitch,
                t.relatives,
                ground(t.on_ground)
            )
        }),
        cb::TAKE_ITEM_ENTITY => decoded::<TakeItemEntity>(body).map(|t| {
            format!(
                "take {} by {} {}",
                labels.label(t.item_id.0),
                labels.label(t.player_id.0),
                t.amount.0
            )
        }),
        cb::REMOVE_ENTITIES => decoded::<RemoveEntities>(body).map(|r| {
            let ids: Vec<String> = r.entity_ids.iter().map(|id| labels.label(id.0)).collect();
            format!("remove [{}]", ids.join(", "))
        }),
        cb::EXPLODE => spawn_form::<Explode>(packet).map(|e| explode_text(&e)),
        cb::ADD_TRANSIENT_BLOCK => decoded::<AddTransientBlock>(body).map(|t| {
            format!(
                "transient_block {} {}",
                pos_text(t.pos),
                state_name(t.block_state.0)
            )
        }),
        cb::ENTITY_EVENT => decoded::<EntityEvent>(body)
            .map(|e| format!("entity_event {} {}", labels.label(e.entity_id), e.event)),
        cb::SOUND_ENTITY => decoded::<SoundEntity>(body).map(|s| {
            let sound = sound_name(&s.sound);
            let pitch = pitch_text(&sound, (s.source.0, s.volume, s.pitch), options);
            format!(
                "sound_entity {sound} {} at {} volume {} pitch {pitch}",
                source_name(s.source.0),
                labels.label(s.entity_id.0),
                s.volume
            )
        }),
        cb::SET_EXPERIENCE => decoded::<SetExperience>(body).map(|x| {
            format!(
                "set_experience level {} progress {} total {}",
                x.level.0, x.progress, x.total.0
            )
        }),
        _ => return None,
    };
    Some(text.unwrap_or_else(|e| format!("{} {e}", packet.name())))
}

/// The entities of a saved entity chunk ([`TickServer::entity_records`]), in stored order.
pub fn saved_entities(record: &ChunkRecord) -> Vec<&Compound> {
    record
        .nbt()
        .and_then(|root| root.list("Entities"))
        .map_or_else(Vec::new, |list| {
            list.iter().filter_map(Tag::as_compound).collect()
        })
}

/// An entity compound as a line: its `id` (without `minecraft:`) when it has one, then `key=value` (canonical
/// SNBT) for each of `keys` it has, in that order; an empty `keys` lists every key in sorted
/// order.
pub fn entity_text(entity: &Compound, keys: &[&str]) -> String {
    // A `tellraw` `nbt` read of an entity carries no `id`; a saved entity does.
    let mut parts: Vec<String> = entity
        .string("id")
        .map(|id| id.trim_start_matches("minecraft:").to_owned())
        .into_iter()
        .collect();
    if keys.is_empty() {
        let mut all: Vec<(&str, &Tag)> = entity.iter().filter(|(key, _)| *key != "id").collect();
        all.sort_by_key(|(key, _)| *key);
        for (key, value) in all {
            parts.push(format!("{key}={}", canon(value)));
        }
    } else {
        for key in keys {
            if let Some(value) = entity.get(key) {
                parts.push(format!("{key}={}", canon(value)));
            }
        }
    }
    parts.join(" ")
}

fn decoded<T: Decode>(body: &[u8]) -> Result<T, String> {
    decode_exact::<T>(body).map_err(|e| format!("<undecodable: {e}>"))
}

/// [`decoded`] for a packet whose layout the session's version decides.
fn spawn_form<T: Decode>(packet: &Captured) -> Result<T, String> {
    packet
        .decode_spawn_form()
        .map_err(|e| format!("<undecodable: {e}>"))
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
            let pitch = pitch_text(&sound, (s.source.0, s.volume, s.pitch), options);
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
        cb::BOSS_EVENT => {
            decoded::<BossEvent>(body).map(|b| format!("boss_event {}", boss_text(&b.operation)))
        }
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

/// A sound's pitch as a line shows it (see [`RenderOptions::pitch`]); `played` is its source
/// id, volume and pitch.
fn pitch_text(sound: &str, played: (i32, f32, f32), options: RenderOptions) -> String {
    let (source, volume, pitch) = played;
    if options.pitch || !random_pitch(sound, source_name(source) == "block", volume, pitch) {
        format!("{pitch:.3}")
    } else {
        "-".to_owned()
    }
}

/// A boss bar operation as text, without its (random per server) bar UUID.
fn boss_text(operation: &BossEventOperation) -> String {
    match operation {
        BossEventOperation::Add {
            name,
            progress,
            color,
            overlay,
            darken_screen,
            play_boss_music,
            create_world_fog,
        } => format!(
            "add name {name:?} progress {progress} color {color:?} overlay {overlay:?} flags {}",
            BossEventOperation::flags(*darken_screen, *play_boss_music, *create_world_fog)
        ),
        BossEventOperation::Remove => "remove".to_owned(),
        BossEventOperation::UpdateProgress(progress) => format!("progress {progress}"),
        BossEventOperation::UpdateName(name) => format!("name {name:?}"),
        BossEventOperation::UpdateStyle { color, overlay } => {
            format!("style {color:?} {overlay:?}")
        }
        BossEventOperation::UpdateProperties {
            darken_screen,
            play_boss_music,
            create_world_fog,
        } => format!(
            "properties flags {}",
            BossEventOperation::flags(*darken_screen, *play_boss_music, *create_world_fog)
        ),
    }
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

/// The position stored in a saved block entity (`x`, `y`, `z`).
fn saved_pos(entity: &Compound) -> Option<BlockPos> {
    Some(BlockPos::new(
        entity.int("x")?,
        entity.int("y")?,
        entity.int("z")?,
    ))
}

/// The block entities of a saved chunk in stored order (its `block_entities` list), each with
/// its position; an undecodable record or a missing list gives none.
pub fn saved_block_entities(record: &ChunkRecord) -> Vec<(BlockPos, &Compound)> {
    record
        .nbt()
        .and_then(|root| root.list("block_entities"))
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
        .filter_map(|entity| Some((saved_pos(entity)?, entity)))
        .collect()
}

/// The saved block entity at `pos`, if its chunk was saved with one there.
pub fn saved_block_entity(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    pos: BlockPos,
) -> Option<&Compound> {
    let record = records.get(&ChunkPos::new(pos.x >> 4, pos.z >> 4))?;
    saved_block_entities(record)
        .into_iter()
        .find(|(at, _)| *at == pos)
        .map(|(_, entity)| entity)
}

/// A block entity compound as canonical SNBT ([`canon`]: keys sorted, numeric types suffixed)
/// without the keys that only locate it (`x`, `y`, `z`, `keepPacked`).
pub fn block_entity_text(entity: &Compound) -> String {
    let mut entity = entity.clone();
    for key in ["x", "y", "z", "keepPacked"] {
        entity.remove(key);
    }
    canon(&Tag::Compound(entity))
}

/// `(label, value)` rows of the saved block entities at `positions` (named by their labels):
/// `<prefix> <label>` with [`block_entity_text`], `<not saved>` when the chunk has no record and
/// `<none>` when it has no block entity there.
pub fn block_entity_rows(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    prefix: &str,
    positions: &[(&str, BlockPos)],
) -> Vec<(String, String)> {
    positions
        .iter()
        .map(|(label, pos)| {
            let chunk = ChunkPos::new(pos.x >> 4, pos.z >> 4);
            let value = if records.contains_key(&chunk) {
                saved_block_entity(records, *pos)
                    .map_or_else(|| "<none>".to_owned(), block_entity_text)
            } else {
                "<not saved>".to_owned()
            };
            (format!("{prefix} {label}"), value)
        })
        .collect()
}

/// A saved palette entry as [`state_name`] text, or `name[k=v,...]` (properties sorted) when
/// `plank-data` does not know the state. 26.3 writes a block's default state as a bare String
/// and any other state as `{id, properties}`; in a list that mixes both, the Strings are
/// wrapped as `{"": name}` (spike S5's region reads). Older saves use `{Name, Properties}`.
fn palette_state(entry: &Tag) -> String {
    let (name, properties) = match entry {
        Tag::String(name) => (name.as_str(), None),
        Tag::Compound(c) => {
            if let Some(name) = c.string("") {
                (name, None)
            } else if let Some(name) = c.string("id") {
                (name, c.compound("properties"))
            } else if let Some(name) = c.string("Name") {
                (name, c.compound("Properties"))
            } else {
                return format!("<{entry:?}>");
            }
        }
        other => return format!("<{other:?}>"),
    };
    let mut properties: Vec<(&str, &str)> = properties.map_or_default(|p| {
        p.iter()
            .filter_map(|(k, v)| Some((k, v.as_str()?)))
            .collect()
    });
    properties.sort_unstable();
    let known = plank_data::blocks::block(name)
        .and_then(|block| block.state_with(&properties))
        .map(|state| state_name(i32::from(state)));
    known.unwrap_or_else(|| {
        let short = name.trim_start_matches("minecraft:");
        if properties.is_empty() {
            short.to_owned()
        } else {
            let props: Vec<String> = properties.iter().map(|(k, v)| format!("{k}={v}")).collect();
            format!("{short}[{}]", props.join(","))
        }
    })
}

/// The palette index of block `index` (0..4096, `(y × 16 + z) × 16 + x`) of a section's
/// `block_states`: 0 for a single-entry palette, else read from the packed `data` longs
/// (entries never span two longs; at least 4 bits each).
fn palette_index(states: &Compound, palette_len: usize, index: usize) -> Option<usize> {
    if palette_len <= 1 {
        return Some(0);
    }
    let bits = (palette_len - 1).bit_width().max(4) as usize;
    let per_long = 64 / bits;
    let data = states.long_array("data")?;
    let word = data.get(index / per_long)?.cast_unsigned();
    let shift = (index % per_long) * bits;
    usize::try_from((word >> shift) & ((1_u64 << bits) - 1)).ok()
}

/// How many blocks of the box `min..=max` hold each block state in the saved chunks
/// `records` (state names as [`state_name`]). Blocks of a chunk without a record count as
/// `<not saved>`, of a missing section as `<no section>`.
pub fn block_state_histogram(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    min: BlockPos,
    max: BlockPos,
) -> BTreeMap<String, u32> {
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for cx in (min.x >> 4)..=(max.x >> 4) {
        for cz in (min.z >> 4)..=(max.z >> 4) {
            let xs = min.x.max(cx << 4)..=max.x.min((cx << 4) + 15);
            let zs = min.z.max(cz << 4)..=max.z.min((cz << 4) + 15);
            let columns = u32::try_from(xs.clone().count() * zs.clone().count()).unwrap_or(0);
            let root = records
                .get(&ChunkPos::new(cx, cz))
                .and_then(ChunkRecord::nbt);
            for sy in (min.y >> 4)..=(max.y >> 4) {
                let ys = min.y.max(sy << 4)..=max.y.min((sy << 4) + 15);
                let blocks = columns * u32::try_from(ys.clone().count()).unwrap_or(0);
                let Some(root) = root else {
                    *counts.entry("<not saved>".to_owned()).or_default() += blocks;
                    continue;
                };
                let Some((states, palette)) = section_palette(root, sy) else {
                    *counts.entry("<no section>".to_owned()).or_default() += blocks;
                    continue;
                };
                for y in ys.clone() {
                    for z in zs.clone() {
                        for x in xs.clone() {
                            let index = usize::try_from(((y & 15) * 16 + (z & 15)) * 16 + (x & 15))
                                .unwrap_or(0);
                            let name = palette_index(states, palette.len(), index)
                                .and_then(|i| palette.get(i))
                                .map_or("<bad data>", String::as_str);
                            *counts.entry(name.to_owned()).or_default() += 1;
                        }
                    }
                }
            }
        }
    }
    counts
}

/// The `block_states` of section `sy` of a saved chunk with its palette as state names.
fn section_palette(root: &Compound, sy: i32) -> Option<(&Compound, Vec<String>)> {
    let section = root
        .list("sections")
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
        .find(|s| s.get("Y").and_then(Tag::as_i64) == Some(i64::from(sy)))?;
    let states = section.compound("block_states")?;
    let palette = states
        .list("palette")
        .unwrap_or_default()
        .iter()
        .map(palette_state)
        .collect();
    Some((states, palette))
}

/// The saved block state at `pos` ([`state_name`] form) in `records`: `<not saved>` when its
/// chunk has no record, `<no section>` when the record lacks its section.
pub fn saved_block_state(records: &BTreeMap<ChunkPos, ChunkRecord>, pos: BlockPos) -> String {
    let Some(root) = records
        .get(&ChunkPos::new(pos.x >> 4, pos.z >> 4))
        .and_then(ChunkRecord::nbt)
    else {
        return "<not saved>".to_owned();
    };
    let Some((states, palette)) = section_palette(root, pos.y >> 4) else {
        return "<no section>".to_owned();
    };
    let index =
        usize::try_from(((pos.y & 15) * 16 + (pos.z & 15)) * 16 + (pos.x & 15)).unwrap_or(0);
    palette_index(states, palette.len(), index)
        .and_then(|i| palette.get(i))
        .map_or_else(|| "<bad data>".to_owned(), Clone::clone)
}

/// The saved block states of `positions` ([`saved_block_state`]).
pub fn saved_states(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    positions: &[BlockPos],
) -> HashMap<BlockPos, String> {
    positions
        .iter()
        .map(|&pos| (pos, saved_block_state(records, pos)))
        .collect()
}

/// The chunks holding `positions`, sorted, each once.
pub fn chunks_of(positions: &[BlockPos]) -> Vec<ChunkPos> {
    let chunks: BTreeSet<ChunkPos> = positions
        .iter()
        .map(|p| ChunkPos::new(p.x >> 4, p.z >> 4))
        .collect();
    chunks.into_iter().collect()
}

/// One entry of a saved chunk's `block_ticks` or `fluid_ticks` list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTick {
    /// The block or fluid id without `minecraft:`.
    pub id: String,
    /// The position.
    pub pos: BlockPos,
    /// The delay `t` (ticks from the saved game time).
    pub delay: i32,
    /// The priority `p`.
    pub priority: i32,
}

/// The entries of the `key` lists (`block_ticks` or `fluid_ticks`) of every chunk of
/// `records`, chunk by chunk in stored order; malformed entries are left out.
pub fn saved_tick_entries(records: &BTreeMap<ChunkPos, ChunkRecord>, key: &str) -> Vec<SavedTick> {
    records
        .values()
        .filter_map(ChunkRecord::nbt)
        .filter_map(|root| root.list(key))
        .flat_map(|list| list.iter().filter_map(Tag::as_compound))
        .filter_map(|tick| {
            Some(SavedTick {
                id: tick
                    .string("i")?
                    .trim_start_matches("minecraft:")
                    .to_owned(),
                pos: BlockPos::new(tick.int("x")?, tick.int("y")?, tick.int("z")?),
                delay: tick.int("t")?,
                priority: tick.int("p")?,
            })
        })
        .collect()
}

/// The block changes in `packets`, in arrival order: each `block_update`, and each change of a
/// `section_blocks_update` (sorted by position inside the packet), as `(position, state)`
/// with the state in [`state_name`] form. For counting what clients saw of random growth,
/// which suites compare by count, invariant or end state (M9b design D3).
pub fn block_changes(packets: &[Captured]) -> Vec<(BlockPos, String)> {
    let mut changes = Vec::new();
    for packet in packets {
        if packet.state != State::Play {
            continue;
        }
        match packet.id {
            cb::BLOCK_UPDATE => {
                if let Ok(u) = decode_exact::<BlockUpdate>(&packet.body) {
                    changes.push((u.pos, state_name(u.state.0)));
                }
            }
            cb::SECTION_BLOCKS_UPDATE => {
                if let Ok(u) = decode_exact::<SectionBlocksUpdate>(&packet.body) {
                    let mut section: Vec<(BlockPos, i32)> = u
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
                    section.sort_unstable_by_key(|(p, _)| (p.x, p.y, p.z));
                    changes.extend(section.into_iter().map(|(p, s)| (p, state_name(s))));
                }
            }
            _ => {}
        }
    }
    changes
}

/// A histogram as `state count, state count, ...` (`-` when empty).
pub fn histogram_text(counts: &BTreeMap<String, u32>) -> String {
    if counts.is_empty() {
        return "-".to_owned();
    }
    counts
        .iter()
        .map(|(state, n)| format!("{state} {n}"))
        .collect::<Vec<_>>()
        .join(", ")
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
                && p.name_for(trace.version) == "minecraft:ticking_step"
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

/// The label of the record a [`TickScript::save`] that heard packets leaves (left out of
/// [`TickScript::report`]; tests that count packets read it with [`TickScript::records`]).
pub const SAVE_LABEL: &str = "(raw) save";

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
    /// The version the players speak.
    version: plank_data::GameVersion,
    /// Taken out while a command runs on the helper thread (see `rcon_command`).
    rcon: Option<Rcon>,
    players: Vec<TickPlayer>,
    options: RenderOptions,
    extras: RenderExtras,
    entities: EntityRender,
    labels: EntityLabels,
    quiet: Duration,
    records: Vec<StepRecord>,
    steps_run: u32,
    /// [`TickScript::block_data`] queries so far (their message markers).
    queries: u32,
    /// Rows of the script's own ([`TickScript::put`]), reported after the records.
    extra: Vec<(String, String)>,
    /// Whether entity movement packets keep a settle going ([`TickScript::set_movement_quiet`]).
    movement_signals: bool,
}

/// How long [`TickScript::settle_chunks`] waits for the chunks of a teleport at most.
pub const CHUNKS_MAX: Duration = Duration::from_secs(60);

impl<'a> TickScript<'a> {
    /// Freezes the game, then joins `players` in order (operators of the server's setup as
    /// operators) and waits until every player is quiet.
    pub async fn start(server: &'a TickServer, players: &[&str]) -> Result<Self> {
        let mut rcon = server.connect()?;
        rcon.set_timeout(TICK_RCON_TIMEOUT)?;
        let answer = rcon.command("tick freeze")?;
        if !answer.to_ascii_lowercase().contains("frozen") {
            bail!("tick freeze answered {answer:?}");
        }
        // Before anyone joins, so no operator is told of it.
        add_tick_objective(&mut rcon)?;
        let mut joined = Vec::new();
        for &name in players {
            let login = crate::client::LoginOptions::for_version(server.addr(), server.version);
            let session = if server.is_operator(name) {
                Session::join_op_login(server.addr(), name, OPERATOR_LEVEL, &login).await?
            } else {
                let mut session = Session::join_login(server.addr(), name, &login).await?;
                session.wait_ready().await?;
                session
            };
            joined.push(TickPlayer {
                name: name.to_owned(),
                session,
            });
        }
        let mut labels = EntityLabels::default();
        for player in &joined {
            if let Some(id) = player.session.trace().own_entity_id() {
                labels.player(id, &player.name);
            }
        }
        let mut script = Self {
            server,
            version: server.version,
            rcon: Some(rcon),
            players: joined,
            options: RenderOptions::default(),
            extras: RenderExtras::default(),
            entities: EntityRender::default(),
            labels,
            quiet: STEP_QUIET,
            records: Vec::new(),
            steps_run: 0,
            queries: 0,
            extra: Vec::new(),
            movement_signals: true,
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

    /// The same script rendering `extras` too (menus, item spawns).
    #[must_use]
    pub fn with_extras(mut self, extras: RenderExtras) -> Self {
        self.extras = extras;
        self
    }

    /// Renders the next records with `extras`.
    pub fn set_extras(&mut self, extras: RenderExtras) {
        self.extras = extras;
    }

    /// The render extras.
    pub fn extras(&self) -> RenderExtras {
        self.extras
    }

    /// The same script rendering entity packets as `entities` says.
    #[must_use]
    pub fn with_entities(mut self, entities: EntityRender) -> Self {
        self.entities = entities;
        self
    }

    /// Renders the next records' entity packets as `entities` says.
    pub fn set_entities(&mut self, entities: EntityRender) {
        self.entities = entities;
    }

    /// The entity rendering.
    pub fn entities(&self) -> EntityRender {
        self.entities
    }

    /// The entity labels so far (players and every entity rendered or summoned).
    pub fn labels(&self) -> &EntityLabels {
        &self.labels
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

    /// The version the players speak.
    pub fn version(&self) -> plank_data::GameVersion {
        self.version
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

    /// Runs `command` through RCON between ticks and settles after one more server tick;
    /// nothing is recorded (set-up).
    pub async fn command(&mut self, command: &str) -> Result<String> {
        let answer = self.rcon_command(command).await?;
        self.another_server_tick().await?;
        self.settle().await?;
        Ok(answer)
    }

    /// Runs `commands` through RCON one after the other, then settles once; nothing is
    /// recorded (set-up whose packets nobody compares). Returns the answers.
    pub async fn commands(&mut self, commands: &[&str]) -> Result<Vec<String>> {
        let mut answers = Vec::new();
        for command in commands {
            answers.push(self.rcon_command(command).await?);
        }
        self.another_server_tick().await?;
        self.settle().await?;
        Ok(answers)
    }

    /// Switches the boolean game rule `rule` off in `level` and fails unless the server took
    /// the command and now reports the rule as false. Paper keeps one set of rules per level,
    /// so `level` is the one in which the rule has to act. Nothing is recorded.
    pub async fn rule_off(&mut self, level: &str, rule: &str) -> Result<()> {
        let query = format!("execute in {level} run gamerule {rule}");
        let set = format!("{query} false");
        let answers = self.commands(&[set.as_str(), query.as_str()]).await?;
        let taken = answers.first().is_some_and(|answer| {
            answer.contains("now set to false") || answer.contains("already set to false")
        });
        let off = answers
            .get(1)
            .is_some_and(|answer| answer.contains("currently set to false"));
        if !(taken && off) {
            bail!(
                "{:?}: `{set}` and `{query}` answered {answers:?}",
                self.server.kind()
            );
        }
        Ok(())
    }

    /// The RCON connection, for the synchronous queries that cannot read the players while
    /// they wait ([`TickScript::query`], [`TickScript::game_time`]).
    fn rcon(&mut self) -> Result<&mut Rcon> {
        self.rcon.as_mut().context("RCON is busy")
    }

    /// Runs one command on the RCON connection while reading every player: a real client
    /// answers keep-alives from its network thread even while the test waits for a command, so
    /// a long command (a tick batch or a save on a loaded machine) must not leave them
    /// unanswered (the server kicks a client whose keep-alive stays unanswered).
    async fn rcon_command(&mut self, command: &str) -> Result<String> {
        let mut rcon = self.rcon.take().context("RCON is busy")?;
        let sent = command.to_owned();
        let handle = std::thread::spawn(move || {
            let reply = rcon.command(&sent);
            (rcon, reply)
        });
        // A short first window keeps fast commands fast; the window grows so a long one is
        // checked only now and then.
        let mut window = Duration::from_millis(2);
        let mut read_error = None;
        while !handle.is_finished() {
            // A script without players has nothing to read; wait instead of spinning.
            let read = if self.players.is_empty() {
                tokio::time::sleep(window).await;
                Ok(())
            } else {
                self.read_all(Some(window)).await
            };
            if let Err(e) = read {
                read_error = Some(e);
                break;
            }
            window = (window * 2).min(Duration::from_millis(50));
        }
        // Still join after a read error: the command owns the connection until it returns.
        let (rcon, reply) = handle
            .join()
            .map_err(|_| anyhow!("the RCON command thread panicked"))?;
        self.rcon = Some(rcon);
        if let Some(e) = read_error {
            return Err(e);
        }
        reply
    }

    /// Adds a row of the script's own, reported after the records (labels used before get a
    /// ` #n` suffix, as in [`Report::put`]).
    pub fn put(&mut self, label: impl Into<String>, value: impl Into<String>) {
        self.extra.push((label.into(), value.into()));
    }

    /// Reads every player until no chunk arrived for `quiet` (at most [`CHUNKS_MAX`]), then
    /// settles: the end of the chunk loading a teleport started.
    pub async fn settle_chunks(&mut self, quiet: Duration) -> Result<()> {
        let version = self.version;
        let reads = self.players.iter_mut().map(|player| async move {
            let read = player
                .session
                .pump_until_signal_quiet(quiet, CHUNKS_MAX, &mut |p| {
                    p.state == State::Play
                        && p.name_for(version) == "minecraft:level_chunk_with_light"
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
        let answer = self.rcon_command(command).await?;
        self.end(label, &marks).await?;
        Ok(answer)
    }

    /// [`TickScript::command_step`] for a command whose effect can reach a client after a
    /// quiet window: the action ends only once `name` has received a clientbound play packet
    /// `id` (the end of a burst both servers send), then settles as usual. Fails when none
    /// arrives.
    pub async fn command_step_awaiting(
        &mut self,
        label: &str,
        command: &str,
        name: &str,
        id: i32,
    ) -> Result<String> {
        let marks = self.begin();
        let session = self.session(name)?;
        let mark = session.mark();
        let answer = self.rcon_command(command).await?;
        let arrived = self
            .session(name)?
            .pump_until(DELIMITER_TIMEOUT, &mut |t| {
                t.play_since(mark, id).next().is_some()
            })
            .await?;
        if !arrived {
            bail!("`{command}`: {name} received no packet {id} within {DELIMITER_TIMEOUT:?}");
        }
        self.end(label, &marks).await?;
        Ok(answer)
    }

    /// Where every player's trace stands: pass it to [`TickScript::end`] after an action.
    pub fn begin(&self) -> Marks {
        self.players.iter().map(|p| p.session.mark()).collect()
    }

    /// `name`'s counter of [`TICK_OBJECTIVE`] (`None` before its first tick).
    async fn counted_ticks(&mut self, name: &str) -> Result<Option<i64>> {
        let answer = self.rcon_command(&player_ticks_command(name)).await?;
        Ok(parse_score(&answer))
    }

    /// Whether `name` is dead and its body has left its level: such a player has no tick of
    /// its own until it respawns, and no level sends it anything.
    async fn body_removed(&mut self, name: &str) -> Result<bool> {
        let command = format!("data get entity {name} DeathTime");
        let answer = self.rcon_command(&command).await?;
        Ok(death_time(&answer).is_some_and(|ticks| ticks >= 20))
    }

    /// Waits until one more whole server tick has run, reading every player: RCON commands
    /// run between ticks, so a player's tick counter that went up between two reads shows a
    /// tick that began after the first one. Everything that tick's levels and menus sent is
    /// then on its way, however long the server took to start it. What the last tick's
    /// block entities changed is sent by this tick, so a record that must hold it ends only
    /// after this wait and the quiet. Without a player there is nothing to wait for, and none
    /// is waited for when every player's body is out of its level.
    async fn another_server_tick(&mut self) -> Result<()> {
        let names: Vec<String> = self.players.iter().map(|p| p.name.clone()).collect();
        if names.is_empty() {
            return Ok(());
        }
        let mut before = Vec::with_capacity(names.len());
        for name in &names {
            before.push(self.counted_ticks(name).await?);
        }
        let started = Instant::now();
        loop {
            for (name, &before) in names.iter().zip(&before) {
                if self.counted_ticks(name).await? > before {
                    return Ok(());
                }
            }
            if started.elapsed() >= TICK_STANDSTILL {
                let mut removed = 0;
                for name in &names {
                    removed += usize::from(self.body_removed(name).await?);
                }
                if removed == names.len() {
                    return Ok(());
                }
            }
            if started.elapsed() >= DELIMITER_TIMEOUT {
                bail!(
                    "no server tick counted for {names:?} within {DELIMITER_TIMEOUT:?} \
                     (counters stood at {before:?})"
                );
            }
            self.read_all(Some(Duration::from_millis(5))).await?;
        }
    }

    /// Settles, then records what every player received since `marks` as an action. One more
    /// server tick runs before the settling: what a command changed between two ticks is
    /// broadcast by the next one.
    pub async fn end(&mut self, label: &str, marks: &Marks) -> Result<&StepRecord> {
        self.another_server_tick().await?;
        self.settle().await?;
        let (options, extras, entities) = (self.options, self.extras, self.entities);
        let labels = &mut self.labels;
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
                    lines: render_full(
                        packets.get(start..).unwrap_or_default(),
                        options,
                        extras,
                        entities,
                        labels,
                    ),
                }
            })
            .collect();
        Ok(self.push(label, StepKind::Action, players))
    }

    /// Settles, then records what every player received since `marks` without reporting it:
    /// for a stretch that is no behaviour of the scene, whose spawns must still name the
    /// entities and be followed by the filters ([`EventFilter`]) of later records.
    pub async fn end_unreported(&mut self, marks: &Marks) -> Result<()> {
        self.end(SAVE_LABEL, marks).await?;
        Ok(())
    }

    /// Sends `debug_subscription_request` for `name` with these registry ids (for example
    /// `debug_subscription::NEIGHBOR_UPDATES`), waits until the server has handled it and then
    /// counted enough ticks to serve it, then settles. Nothing is recorded.
    pub async fn subscribe(&mut self, name: &str, ids: &[i32]) -> Result<()> {
        self.session(name)?.request_debug_subscriptions(ids).await?;
        self.far_use(name).await?;
        for _ in 0..SUBSCRIBE_TICKS {
            self.another_server_tick().await?;
        }
        self.settle().await
    }

    /// [`TickScript::handled`] for a player who need not be a gamemaster: a use of a block far
    /// out of reach, which does nothing but be acknowledged. A dead player gets no answer.
    async fn far_use(&mut self, name: &str) -> Result<()> {
        let session = self.session(name)?;
        let mark = session.mark();
        session
            .send(&UseItemOn {
                hand: InteractionHand::MainHand,
                hit: BlockHitResult {
                    pos: BlockPos::new(0, 2000, 0),
                    face: 1,
                    cursor: [0.5; 3],
                    inside: false,
                    world_border_hit: false,
                },
                sequence: VarInt(BARRIER_SEQUENCE),
            })
            .await?;
        self.acked(name, mark, BARRIER_SEQUENCE).await
    }

    /// Runs one game tick (`tick step 1`) and records what every player received after its
    /// `ticking_step` until quiet.
    pub async fn step(&mut self, label: &str) -> Result<&StepRecord> {
        // The marks come before the game-time query: the query reads the players while it
        // waits, and what the server had already sent (a frozen tick's block updates, for
        // example) belongs to this step.
        let marks = self.begin();
        let start_time = self.game_time_pumped().await?;
        let answer = self.rcon_command("tick step 1").await?;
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
        // `ticking_step` is sent when the command runs, before the stepped tick executes: wait
        // for the tick's game time to advance, reading every client so a slow tick is not cut
        // off by the quiet window before its packets arrive.
        let deadline = Instant::now() + Duration::from_secs(30);
        while self.game_time_pumped().await? < start_time + 1 {
            if Instant::now() >= deadline {
                bail!("tick step 1: the game time did not advance past {start_time}");
            }
            self.read_all(Some(Duration::from_millis(20))).await?;
        }
        // What the stepped tick's block entities changed leaves with the next tick.
        self.another_server_tick().await?;
        self.settle().await?;
        let (options, extras, entities) = (self.options, self.extras, self.entities);
        let labels = &mut self.labels;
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
                    early: render_full(
                        packets.get(start..delimiter).unwrap_or_default(),
                        options,
                        extras,
                        entities,
                        labels,
                    ),
                    lines: render_full(
                        packets.get(delimiter + 1..).unwrap_or_default(),
                        options,
                        extras,
                        entities,
                        labels,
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

    /// The game time (`time query gametime`, the last number of the answer).
    pub fn game_time(&mut self) -> Result<i64> {
        let answer = self.rcon()?.command("time query gametime")?;
        parse_game_time(&answer)
    }

    /// The game time, read through [`TickScript::rcon_command`] so the players are read while
    /// the query waits.
    async fn game_time_pumped(&mut self) -> Result<i64> {
        let answer = self.rcon_command("time query gametime").await?;
        parse_game_time(&answer)
    }

    /// Runs `n` game ticks at once (`tick step n`, at the normal rate), waits until the game
    /// time advanced by `n` (failing once it stands still for [`RUN_TICKS_STANDSTILL`]) and
    /// settles; what
    /// every player received meanwhile is recorded as an action labelled `label`. For the long
    /// stretches of a timeline that no one compares tick by tick; [`TickScript::steps_run`]
    /// counts the `n` ticks.
    pub async fn run_ticks(&mut self, label: &str, n: u32) -> Result<&StepRecord> {
        let marks = self.begin();
        self.run_ticks_since(label, n, &marks).await
    }

    /// [`TickScript::run_ticks`] for a record that began at `marks`, so packets sent between
    /// the marks and the tick command (a use started by [`TickScript::use_run`]) stay in the
    /// same record as the ticks.
    pub async fn run_ticks_since(
        &mut self,
        label: &str,
        n: u32,
        marks: &Marks,
    ) -> Result<&StepRecord> {
        let start = self.game_time_pumped().await?;
        let answer = self.rcon_command(&format!("tick step {n}")).await?;
        if answer.to_ascii_lowercase().contains("unable") {
            bail!("tick step {n} answered {answer:?}");
        }
        let (mut seen, mut advanced) = (start, Instant::now());
        loop {
            self.read_all(Some(Duration::from_millis(100))).await?;
            let now = self.game_time_pumped().await?;
            if now >= start + i64::from(n) {
                break;
            }
            if now > seen {
                (seen, advanced) = (now, Instant::now());
            } else if advanced.elapsed() >= RUN_TICKS_STANDSTILL {
                bail!(
                    "tick step {n}: the game time went from {start} to {now} and then stood \
                     still for {RUN_TICKS_STANDSTILL:?}"
                );
            }
        }
        self.steps_run += n;
        self.end(label, marks).await
    }

    /// Waits until the server has handled everything `name` (a gamemaster) has sent: a
    /// `block_entity_tag_query` and its `tag_query`, which the server answers on its own
    /// thread in the order of the connection's packets. Without it a step can end, and an
    /// RCON command can run, before the server has even read the packet sent before them:
    /// RCON is another connection, and a settled quiet proves nothing about a packet that is
    /// still on its way. What the server sent while handling the earlier packets is in the
    /// trace when this returns.
    /// Chat and chat commands are the exception: the official server hands them to another
    /// queue, so this says nothing about them.
    pub async fn handled(&mut self, name: &str) -> Result<()> {
        self.queries += 1;
        let id = OWN_QUERY_IDS + i32::try_from(self.queries)?;
        if !session_handled(self.session(name)?, id, DELIMITER_TIMEOUT).await? {
            bail!("{name} got no tag_query {id} within {DELIMITER_TIMEOUT:?}");
        }
        Ok(())
    }

    /// Waits for the `block_changed_ack` of `sequence`, `name`'s use or dig sent after trace
    /// position `mark`. Every player gets it, so it serves where [`TickScript::handled`],
    /// a gamemaster's, cannot. It leaves at the first tick after the server handled the
    /// packet, behind what that tick's broadcast says of the blocks it changed.
    pub async fn acked(&mut self, name: &str, mark: usize, sequence: i32) -> Result<()> {
        let acked = self
            .session(name)?
            .pump_until(DELIMITER_TIMEOUT, &mut |t| {
                t.play_since(mark, cb::BLOCK_CHANGED_ACK).any(|p| {
                    decode_exact::<BlockChangedAck>(&p.body)
                        .is_ok_and(|ack| ack.sequence.0 == sequence)
                })
            })
            .await?;
        if !acked {
            bail!("{name} got no acknowledgement of {sequence} within {DELIMITER_TIMEOUT:?}");
        }
        Ok(())
    }

    /// `name` uses its main hand on the centre of face `face` of `pos`, then the game runs
    /// `ticks` game ticks in one stretch (`tick step`), the use and what it does in those
    /// ticks recorded together as one action labelled `label`. The use is applied before the
    /// first of them.
    ///
    /// Not for a use that is held: a frozen server keeps ticking its players by wall time, so
    /// between the acknowledgement and the step, and after it, a held item's `onUseTick`
    /// advances on its own (the brushing scene handles that itself).
    pub async fn use_run(
        &mut self,
        label: &str,
        name: &str,
        pos: BlockPos,
        face: u8,
        ticks: u32,
    ) -> Result<&StepRecord> {
        let marks = self.begin();
        let session = self.session(name)?;
        let mark = session.mark();
        let sequence = session
            .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
            .await?;
        // The use must be applied before the ticks run: the step goes over another
        // connection, and can reach the server first.
        self.acked(name, mark, sequence).await?;
        self.run_ticks_since(label, ticks, &marks).await
    }

    /// `name` uses its empty main hand on the top face of `pos` between ticks (opening the
    /// block's menu); the action is recorded as `label`, with [`RenderExtras::menus`] switched
    /// on for the rest of the script so the menu's packets show. Returns the container id of
    /// the `open_screen` that came back.
    pub async fn open_menu(&mut self, label: &str, name: &str, pos: BlockPos) -> Result<i32> {
        self.extras.menus = true;
        let marks = self.begin();
        let session = self.session(name)?;
        let mark = session.mark();
        session
            .use_item_on(InteractionHand::MainHand, pos, 1, face_centre(1))
            .await?;
        let mut opened = None;
        session
            .pump_until(DELIMITER_TIMEOUT, &mut |t| {
                opened = t
                    .play_since(mark, cb::OPEN_SCREEN)
                    .find_map(|p| decode_exact::<OpenScreen>(&p.body).ok())
                    .map(|open| open.container_id.0);
                opened.is_some()
            })
            .await?;
        let id = opened.with_context(|| format!("{name} got no open_screen for {pos:?}"))?;
        self.end(label, &marks).await?;
        Ok(id)
    }

    /// `name` (a gamemaster) closes menu `container_id` between ticks; recorded as `label`,
    /// once the server has handled the close ([`TickScript::handled`]).
    pub async fn close_menu(&mut self, label: &str, name: &str, container_id: i32) -> Result<()> {
        let marks = self.begin();
        self.session(name)?.close(container_id).await?;
        self.handled(name).await?;
        self.end(label, &marks).await?;
        Ok(())
    }

    /// The block entity at `pos` as the server holds it now (`None` when there is none), read
    /// by the first player of the script: RCON sends it a `tellraw` whose `nbt` component
    /// selects the whole block entity (path `{}`), and the reply is parsed from the
    /// `system_chat` that player receives. Not `data get block`: Paper cuts the plain text of
    /// a translatable message after 33 parts (its "Count visited parts" patch), so RCON gets
    /// `data get` replies of more than a few keys truncated with `...`. Paper only (Plank's
    /// `tellraw` resolves no `nbt` components).
    pub async fn block_data(&mut self, pos: BlockPos) -> Result<Option<Compound>> {
        self.queries += 1;
        let marker = format!("plank-block-data-{} ", self.queries);
        let player = self
            .players
            .first()
            .map(|p| p.name.clone())
            .context("block_data needs a player")?;
        let command = format!(
            "tellraw {player} [{{text:\"{marker}\"}},{{nbt:\"{{}}\",block:\"{} {} {}\"}}]",
            pos.x, pos.y, pos.z
        );
        // The mark comes first: the pump during the command may already read the answer.
        let mark = self.session(&player)?.mark();
        let answer = self.rcon_command(&command).await?;
        let session = self.session(&player)?;
        let mut text = None;
        session
            .pump_until(DELIMITER_TIMEOUT, &mut |t| {
                text = t.system_chats_since(mark).ok().and_then(|chats| {
                    chats
                        .iter()
                        .map(crate::client::SystemMessage::plain)
                        .find(|plain| plain.starts_with(&marker))
                });
                text.is_some()
            })
            .await?;
        let text = text
            .with_context(|| format!("`{command}` (answer {answer:?}) sent {player} no message"))?;
        let snbt = text[marker.len()..].trim();
        if snbt.is_empty() {
            return Ok(None);
        }
        match plank_nbt::snbt::parse(snbt) {
            Ok(Tag::Compound(entity)) => Ok(Some(entity)),
            Ok(other) => bail!("`{command}` gave {other:?}"),
            Err(e) => bail!("`{command}` gave {snbt:?}: {e:?}"),
        }
    }

    /// Runs `command` through RCON between ticks without settling; nothing is recorded. For
    /// queries whose answer is the point (`execute if`, `time query`).
    pub fn query(&mut self, command: &str) -> Result<String> {
        self.rcon()?.command(command)
    }

    /// `save-all flush` between ticks; fails unless the server says it saved. A slow server
    /// can still be sending the packets of the last step while the save runs: the save reads
    /// the players, so when any of them received something it is recorded as an action
    /// labelled [`SAVE_LABEL`] (otherwise those packets would fall between two records and
    /// never be counted; reports leave the record out, its timing is no behaviour). A save
    /// that heard nothing records nothing.
    pub async fn save(&mut self) -> Result<()> {
        let marks = self.begin();
        let answer = self.command("save-all flush").await?;
        if !answer.to_ascii_lowercase().contains("saved") {
            bail!("save-all flush answered {answer:?}");
        }
        self.end(SAVE_LABEL, &marks).await?;
        let heard = self
            .records
            .last()
            .is_some_and(|r| r.players.iter().any(|p| !p.lines.is_empty()));
        if !heard {
            self.records.pop();
        }
        Ok(())
    }

    /// [`TickScript::save`], then the saved records of `chunks`
    /// ([`TickServer::chunk_records`]).
    pub async fn saved(&mut self, chunks: &[ChunkPos]) -> Result<BTreeMap<ChunkPos, ChunkRecord>> {
        self.save().await?;
        self.server.chunk_records(chunks)
    }

    /// [`TickScript::save`], then the saved states of `positions` ([`saved_states`]).
    pub async fn saved_states(
        &mut self,
        positions: &[BlockPos],
    ) -> Result<HashMap<BlockPos, String>> {
        let records = self.saved(&chunks_of(positions)).await?;
        Ok(saved_states(&records, positions))
    }

    /// The block changes `name` received during `record` ([`block_changes`]), from the
    /// record's start (a tick's changes before its `ticking_step` included) to its end. Empty
    /// when the player was not online.
    pub fn changes(&self, record: &StepRecord, name: &str) -> Vec<(BlockPos, String)> {
        let Some(step) = record.player(name) else {
            return Vec::new();
        };
        let Some(player) = self.players.iter().find(|p| p.name == name) else {
            return Vec::new();
        };
        let packets = &player.session.trace().packets;
        block_changes(packets.get(step.start..step.end).unwrap_or_default())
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
        let extras = self.extras;
        let entities = self.entities;
        let movement = self.movement_signals;
        let reads = self.players.iter_mut().map(|player| async move {
            let read = match duration {
                Some(duration) => player.session.pump_for(duration).await.map(|()| true),
                None => {
                    player
                        .session
                        .pump_until_signal_quiet(quiet, STEP_MAX, &mut |p| {
                            is_rendered_full(p, options, extras, entities)
                                && (movement || !is_movement(p.id))
                        })
                        .await
                }
            };
            let signal = player.session.last_settle_signal.clone();
            (player.name.clone(), read, signal)
        });
        for (name, read, signal) in join_all(reads).await {
            match read {
                Ok(true) => {}
                Ok(false) => {
                    bail!("{name} was not quiet within {STEP_MAX:?} (last signal {signal:?})")
                }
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
        self.report_by_player(|_, lines| keep(lines))
    }

    /// [`TickScript::report_with`] where `keep` also gets the player's name, for a filter
    /// that follows each client from record to record ([`EventFilter`]): it sees each
    /// player's lines in the order they arrived, those of the save records included (their
    /// output is not reported).
    pub fn report_by_player(&self, keep: impl FnMut(&str, &[String]) -> Vec<String>) -> Report {
        report_records(&self.records, &self.extra, keep)
    }

    /// `name` quits cleanly in the middle of the script, then the others settle. Later records
    /// have no lines of theirs; the script's first player must stay.
    pub async fn leave(&mut self, name: &str) -> Result<()> {
        let index = self
            .players
            .iter()
            .position(|player| player.name == name)
            .with_context(|| format!("no player {name}"))?;
        anyhow::ensure!(
            index != 0,
            "{name} runs the script's commands and cannot leave"
        );
        self.players.remove(index).session.disconnect().await?;
        self.settle().await
    }

    /// Every player quits cleanly; returns the report with each player's lines passed through
    /// `keep` first (see [`TickScript::report_with`]).
    pub async fn finish_with(self, keep: impl Fn(&[String]) -> Vec<String>) -> Result<Report> {
        let report = self.report_with(keep);
        for player in self.players {
            player.session.disconnect().await?;
        }
        Ok(report)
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

/// The rows of [`TickScript::report_by_player`]: `keep` sees every record, and the rows of
/// the save records ([`SAVE_LABEL`]) are left out. A value that changed during a save and
/// changed back later is so not taken for a resend.
fn report_records(
    records: &[StepRecord],
    extra: &[(String, String)],
    mut keep: impl FnMut(&str, &[String]) -> Vec<String>,
) -> Report {
    let mut report = Report::default();
    for record in records {
        let saved = record.label == SAVE_LABEL;
        for player in &record.players {
            let early = keep(&player.name, &player.early);
            if !saved && !early.is_empty() {
                report.put(
                    format!("{} (before ticking_step) @{}", record.label, player.name),
                    early.join(" | "),
                );
            }
            let lines = keep(&player.name, &player.lines);
            if saved {
                continue;
            }
            let value = if lines.is_empty() {
                "-".to_owned()
            } else {
                lines.join(" | ")
            };
            report.put(format!("{} @{}", record.label, player.name), value);
        }
    }
    for (label, value) in extra {
        report.put(label.clone(), value.clone());
    }
    report
}

// =============================================================================================
// Block-entity suite (M9b W4, TB)
// =============================================================================================

impl TickScript<'_> {
    /// `name` (a gamemaster) sends `click` (a `container_click`) between ticks; what every
    /// player received until quiet is recorded as an action labelled `label`, once the server
    /// has handled the click ([`TickScript::handled`]): a click sent after an unhandled one
    /// carries a stale menu state id, and the server answers it with a full resync.
    pub async fn click_step_handled(
        &mut self,
        label: &str,
        name: &str,
        click: &crate::interaction::Click,
    ) -> Result<&StepRecord> {
        let marks = self.begin();
        self.session(name)?.click(click).await?;
        self.handled(name).await?;
        self.end(label, &marks).await
    }

    /// `name` (a gamemaster) uses the item in its main hand on the centre of face `face` of
    /// `pos` between ticks (food on a campfire, a shovel, flint and steel); recorded as
    /// `label`, once the server has handled the use ([`TickScript::handled`]). Unlike
    /// [`TickScript::open_menu`] nothing in particular is awaited.
    pub async fn use_on_step_handled(
        &mut self,
        label: &str,
        name: &str,
        pos: BlockPos,
        face: u8,
    ) -> Result<&StepRecord> {
        let marks = self.begin();
        self.session(name)?
            .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
            .await?;
        self.handled(name).await?;
        self.end(label, &marks).await
    }
}

// =============================================================================================
// Entities (M10 W0b, X1)
// =============================================================================================

/// How long [`TickScript::timeline`] lists a packet as part of the stepped tick: on Paper a
/// stepped tick's packets arrive within 49 ms of its `ticking_step` (M9 spike S7), so later
/// packets come from the frozen ticks after it.
pub const STEPPED_TICK_WINDOW: Duration = Duration::from_millis(49);

/// One packet of [`TickScript::timeline`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineEntry {
    /// Trace index.
    pub index: usize,
    /// Milliseconds after the record's `ticking_step` (ticks) or its first packet (actions).
    pub millis: i64,
    /// The packet name (`minecraft:` dropped).
    pub name: String,
    /// The rendered line when [`render_full`] shows the packet with the script's options.
    pub line: Option<String>,
}

/// A coordinate for a command, always with a decimal point: commands centre whole X and Z
/// coordinates on their block (`1` means 1.5), so `1.0` must not be written as `1`.
pub fn command_coordinate(value: f64) -> String {
    let text = value.to_string();
    if text.contains('.') || !value.is_finite() {
        text
    } else {
        format!("{text}.0")
    }
}

impl TickScript<'_> {
    /// Summons `entity` (`minecraft:` may be left out) at `at` with SNBT `nbt` (empty for none)
    /// between ticks, recorded as an action labelled `label`, and returns the label the first
    /// player's `add_entity` gave it (`None` when no player saw it spawn). The label is
    /// assigned whether or not [`EntityRender::entities`] is on.
    pub async fn summon(
        &mut self,
        label: &str,
        entity: &str,
        at: [f64; 3],
        nbt: &str,
    ) -> Result<Option<String>> {
        let entity = entity.trim_start_matches("minecraft:");
        let command = format!(
            "summon minecraft:{entity} {} {} {} {nbt}",
            command_coordinate(at[0]),
            command_coordinate(at[1]),
            command_coordinate(at[2])
        );
        let answer = self.command_step(label, &command).await?;
        if !answer.to_ascii_lowercase().contains("summoned") {
            bail!("`{command}` answered {answer:?}");
        }
        let record = self.records.last().context("summon recorded nothing")?;
        let Some(step) = record.players.first() else {
            return Ok(None);
        };
        let player = &self.players[0];
        let spawned: Vec<i32> = player
            .session
            .trace()
            .packets
            .get(step.start..step.end)
            .unwrap_or_default()
            .iter()
            .filter(|p| p.state == State::Play && p.id == cb::ADD_ENTITY)
            .filter_map(|p| decode_exact::<AddEntity>(&p.body).ok())
            .filter(|add| entry("minecraft:entity_type", add.entity_type.0) == entity)
            .map(|add| add.entity_id.0)
            .collect();
        Ok(spawned.last().map(|&id| self.labels.spawned(id)))
    }

    /// The entities `selector` matches, as the server holds them now, read by the first player
    /// of the script like [`TickScript::block_data`]: a `tellraw` whose `nbt` component selects
    /// each matched entity's whole compound (path `{}`), separated by a marker. Paper only
    /// (Plank's `tellraw` resolves no `nbt` components). Empty when nothing matched.
    pub async fn entities_nbt(&mut self, selector: &str) -> Result<Vec<Compound>> {
        const SEPARATOR: &str = " |plank-entity| ";
        self.queries += 1;
        let marker = format!("plank-entity-data-{} ", self.queries);
        let player = self
            .players
            .first()
            .map(|p| p.name.clone())
            .context("entities_nbt needs a player")?;
        let quoted = selector.replace('\\', "\\\\").replace('"', "\\\"");
        let command = format!(
            "tellraw {player} [{{text:\"{marker}\"}},{{nbt:\"{{}}\",entity:\"{quoted}\",separator:{{text:\"{SEPARATOR}\"}}}}]"
        );
        // The mark comes first: the pump during the command may already read the answer.
        let mark = self.session(&player)?.mark();
        let answer = self.rcon_command(&command).await?;
        let session = self.session(&player)?;
        let mut text = None;
        session
            .pump_until(DELIMITER_TIMEOUT, &mut |t| {
                text = t.system_chats_since(mark).ok().and_then(|chats| {
                    chats
                        .iter()
                        .map(crate::client::SystemMessage::plain)
                        .find(|plain| plain.starts_with(&marker))
                });
                text.is_some()
            })
            .await?;
        let text = text
            .with_context(|| format!("`{command}` (answer {answer:?}) sent {player} no message"))?;
        let mut entities = Vec::new();
        for snbt in text[marker.len()..].split(SEPARATOR) {
            let snbt = snbt.trim();
            if snbt.is_empty() {
                continue;
            }
            match plank_nbt::snbt::parse(snbt) {
                Ok(Tag::Compound(entity)) => entities.push(entity),
                Ok(other) => bail!("`{command}` gave {other:?}"),
                Err(e) => bail!("`{command}` gave {snbt:?}: {e:?}"),
            }
        }
        Ok(entities)
    }

    /// Every play packet `name` received during record `record` (an index into
    /// [`TickScript::records`]) with its arrival time and its rendered line, keep-alives,
    /// chunks and light left out. Rendering here labels entities like the records do.
    pub fn timeline(&mut self, record: usize, name: &str) -> Vec<TimelineEntry> {
        let Some(step) = self
            .records
            .get(record)
            .and_then(|r| r.player(name))
            .cloned()
        else {
            return Vec::new();
        };
        let Some(player) = self.players.iter().find(|p| p.name == name) else {
            return Vec::new();
        };
        let session = &player.session;
        let packets = &session.trace().packets;
        let zero_index = step.delimiter.unwrap_or(step.start);
        let zero = session
            .arrival(zero_index)
            .or_else(|| session.arrival(step.start));
        let mut entries = Vec::new();
        for index in step.start..step.end {
            let Some(packet) = packets.get(index) else {
                break;
            };
            if packet.state != State::Play
                || matches!(
                    packet.id,
                    cb::KEEP_ALIVE | cb::LEVEL_CHUNK_WITH_LIGHT | cb::LIGHT_UPDATE
                )
            {
                continue;
            }
            let millis = match (zero, session.arrival(index)) {
                (Some(zero), Some(at)) if at >= zero => {
                    i64::try_from(at.duration_since(zero).as_millis()).unwrap_or(i64::MAX)
                }
                (Some(zero), Some(at)) => {
                    -i64::try_from(zero.duration_since(at).as_millis()).unwrap_or(i64::MAX)
                }
                _ => 0,
            };
            let line = render_full(
                std::slice::from_ref(packet),
                self.options,
                self.extras,
                self.entities,
                &mut self.labels,
            )
            .into_iter()
            .next();
            entries.push(TimelineEntry {
                index,
                millis,
                name: packet.name().trim_start_matches("minecraft:").to_owned(),
                line,
            });
        }
        entries
    }
}

// =============================================================================================
// Entity suite (M10 W5, SE)
// =============================================================================================

/// Whether a clientbound play packet with this id is entity movement a tracker sends on its own
/// update-interval slot (motion, relative moves, rotations, position syncs).
fn is_movement(id: i32) -> bool {
    matches!(
        id,
        cb::SET_ENTITY_MOTION
            | cb::MOVE_ENTITY_POS
            | cb::MOVE_ENTITY_POS_ROT
            | cb::MOVE_ENTITY_ROT
            | cb::ENTITY_POSITION_SYNC
    )
}

impl TickScript<'_> {
    /// Whether entity movement packets keep a settle going (`true` by default). Paper's
    /// trackers run on the wall clock in frozen ticks (M10 design D8, amended after S1), so a
    /// scene with many moving entities paired at different times may never fall quiet while
    /// they count; a suite that compares event lines only (see [`event_lines`]) turns this off.
    pub fn set_movement_quiet(&mut self, ignore_movement: bool) {
        self.movement_signals = !ignore_movement;
    }

    /// [`TickScript::save`], then every entity saved in `chunks`, chunk by chunk in the given
    /// order and in stored order within a chunk (both servers write every loaded entity on
    /// `save-all flush`; Plank's `tellraw` resolves no `nbt` component, so saved state is the
    /// snapshot both servers share).
    pub async fn saved_entity_list(&mut self, chunks: &[ChunkPos]) -> Result<Vec<Compound>> {
        self.save().await?;
        let records = self.server.entity_records(chunks)?;
        let mut out = Vec::new();
        for chunk in chunks {
            if let Some(record) = records.get(chunk) {
                out.extend(saved_entities(record).into_iter().cloned());
            }
        }
        Ok(out)
    }
}

/// The event lines of a rendered record (M10 design D8, amended after S1), with what one client
/// holds of the entities' synched data followed from record to record: give it every record of
/// one player, in order.
///
/// Left out is what a tracker sends on its own slot (Paper's runs on the wall clock in frozen
/// ticks, so the step such a line lands in differs between runs):
///
/// * the movement lines (`motion`, `move`, `rot` and `sync`);
/// * outside a spawn bundle, a synched value the client holds already (an item's stack, or
///   any value set before the pairing, resent with the entity's first update), which changes
///   nothing for the client;
/// * outside a spawn bundle, the fuse of primed TNT (a new value every tick).
///
/// Every other synched value stays, a reset to the default included.
#[derive(Debug, Clone, Default)]
pub struct EventFilter {
    held: HeldData,
    /// The labels of primed TNT.
    tnt: BTreeSet<String>,
}

impl EventFilter {
    /// The event lines of the next record: spawn bundles, removals, pickups, explosions,
    /// transient blocks, teleports, entity events, sounds, block lines and the synched values
    /// that change.
    pub fn event_lines(&mut self, lines: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut in_bundle = false;
        for line in lines {
            if line == "bundle" {
                in_bundle = !in_bundle;
                out.push(line.clone());
                continue;
            }
            if is_movement_line(line) {
                continue;
            }
            if let Some(line) = self.follow(line, in_bundle) {
                out.push(line);
            }
        }
        out
    }

    /// The event lines of the next record rendered with [`EntityRender::projectiles`] (M10b
    /// design §4, the projectile suite): like [`EventFilter::event_lines`], with the tracker's
    /// own bundles taken apart. A bundle holding an `add_entity` is a spawn and stays whole
    /// except for its movement lines (its synched data and `projectile_power` are part of the
    /// pairing); any other bundle is a tracker pass (a hurting projectile's motion bundled with
    /// its power), so its delimiters, movement and `projectile_power` lines go. Outside
    /// bundles, `projectile_power` is left out too.
    pub fn projectile_event_lines(&mut self, lines: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        let mut group: Option<Vec<&String>> = None;
        for line in lines {
            if line == "bundle" {
                match group.take() {
                    Some(open) => self.flush(&open, &mut out),
                    None => group = Some(Vec::new()),
                }
                continue;
            }
            match &mut group {
                Some(open) => open.push(line),
                None => self.tracked(line, &mut out),
            }
        }
        if let Some(open) = group {
            self.flush(&open, &mut out);
        }
        out
    }

    /// A tracker bundle or a spawn bundle of [`EventFilter::projectile_event_lines`].
    fn flush(&mut self, group: &[&String], out: &mut Vec<String>) {
        if group.iter().any(|l| l.starts_with("add_entity ")) {
            out.push("bundle".to_owned());
            for line in group.iter().filter(|l| !is_movement_line(l)) {
                out.extend(self.follow(line, true));
            }
            out.push("bundle".to_owned());
        } else {
            for line in group {
                self.tracked(line, out);
            }
        }
    }

    /// A line outside a spawn bundle of [`EventFilter::projectile_event_lines`].
    fn tracked(&mut self, line: &str, out: &mut Vec<String>) {
        if !is_movement_line(line) && !line.starts_with("projectile_power ") {
            out.extend(self.follow(line, false));
        }
    }

    /// `line` as an event line (`None` when nothing of it is one), following the spawns and
    /// the synched values.
    fn follow(&mut self, line: &str, paired: bool) -> Option<String> {
        if let Some(rest) = line.strip_prefix("add_entity ") {
            let mut words = rest.split(' ');
            if let (Some(label), Some(kind)) = (words.next(), words.next()) {
                self.held.spawned(label);
                if kind == "tnt" {
                    self.tnt.insert(label.to_owned());
                } else {
                    self.tnt.remove(label);
                }
            }
        }
        let Some((label, entries)) = data_entries(line) else {
            return Some(line.to_owned());
        };
        let mut kept = Vec::new();
        for &(index, value) in &entries {
            let fuse = index == "8" && self.tnt.contains(label) && value.parse::<i32>().is_ok();
            if paired || !(fuse || self.held.holds(label, index, value)) {
                kept.push((index, value));
            }
            self.held.set(label, index, value);
        }
        if kept.len() == entries.len() {
            Some(line.to_owned())
        } else if kept.is_empty() {
            None
        } else {
            Some(data_line(label, &kept))
        }
    }
}

/// [`EventFilter::event_lines`] of one record on its own.
pub fn event_lines(lines: &[String]) -> Vec<String> {
    EventFilter::default().event_lines(lines)
}

/// Whether a rendered line is entity movement (`motion`, `move`, `rot`, `sync`).
fn is_movement_line(line: &str) -> bool {
    ["motion ", "move ", "rot ", "sync "]
        .iter()
        .any(|prefix| line.starts_with(prefix))
}

/// [`EventFilter::projectile_event_lines`] of one record on its own.
pub fn projectile_event_lines(lines: &[String]) -> Vec<String> {
    EventFilter::default().projectile_event_lines(lines)
}

/// An offline player's UUID as the SNBT int array an entity's `Owner` key holds
/// (`[I;a,b,c,d]`), so a summon can name a scripted player as the owner on both servers.
pub fn owner_snbt(name: &str) -> String {
    let [a, b, c, d] = plank_types::text::uuid_to_ints(plank_types::offline_uuid(name));
    format!("[I;{a},{b},{c},{d}]")
}

/// The tags of an entity compound (its `Tags` list), joined with `,`.
pub fn entity_tags(entity: &Compound) -> String {
    entity
        .list("Tags")
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| match tag {
            Tag::String(s) => Some(s.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The keys of an entity compound that both servers write, sorted: Paper's own keys
/// (`Paper.*`, `Bukkit.*`, `Spigot.*`, `WorldUUIDLeast`, `WorldUUIDMost`; M10 design D9 amended
/// after S8) are left out.
pub fn vanilla_keys(entity: &Compound) -> Vec<String> {
    let mut keys: Vec<String> = entity
        .iter()
        .map(|(key, _)| key.to_owned())
        .filter(|key| {
            !(key.starts_with("Paper.")
                || key.starts_with("Bukkit.")
                || key.starts_with("Spigot.")
                || key.starts_with("WorldUUID"))
        })
        .collect();
    keys.sort();
    keys
}

/// The `LastUpdate` (game time of the last save) of chunk `pos` in `records`, if it was saved
/// with one. Two reads that differ mean the chunk was written again in between (the dirty rule
/// of M9b design D23: a furnace's timer ticks alone do not mark its chunk unsaved).
pub fn saved_last_update(records: &BTreeMap<ChunkPos, ChunkRecord>, pos: ChunkPos) -> Option<i64> {
    records
        .get(&pos)?
        .nbt()?
        .get("LastUpdate")
        .and_then(Tag::as_i64)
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

/// The score in a `scoreboard players get` answer (`None` when the holder has none yet).
pub(crate) fn parse_score(answer: &str) -> Option<i64> {
    let (_, rest) = answer.rsplit_once(" has ")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// The `DeathTime` in a `data get entity` answer.
pub(crate) fn death_time(answer: &str) -> Option<i64> {
    let (_, rest) = answer.rsplit_once(": ")?;
    rest.trim().trim_end_matches('s').parse().ok()
}

/// The game time in a `time query gametime` answer (its last number).
///
/// # Errors
///
/// When the answer holds no number.
pub fn parse_game_time(answer: &str) -> Result<i64> {
    answer
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .rfind(|t| !t.is_empty())
        .and_then(|t| t.parse().ok())
        .with_context(|| format!("time query gametime answered {answer:?}"))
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
        // The trace exposes canonical bodies under the 26.3 session's packet id.
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        let name =
            plank_protocol::version_ids::table(plank_data::version::NAME, "play", "clientbound")
                .unwrap()
                .name_of(P::ID)
                .unwrap();
        let id = plank_protocol::version_ids::table("26.3", "play", "clientbound")
            .unwrap()
            .id_of(name)
            .unwrap();
        Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }
    }

    fn stone() -> i32 {
        1
    }

    #[test]
    fn the_tick_counter_answers_are_read() {
        assert_eq!(parse_score("Alpha has 12 [plank_ticks]"), Some(12));
        assert_eq!(
            parse_score("Can't get value of plank_ticks for Alpha; none is set"),
            None
        );
        // No counter yet is below every count.
        assert!(None < parse_score("Alpha has 0 [plank_ticks]"));
        assert_eq!(
            death_time("Alpha has the following entity data: 20s"),
            Some(20)
        );
        assert_eq!(death_time("No entity was found"), None);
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
        // Sound 7 has a fixed pitch: it stays. A drawn one shows `-`.
        assert!(hidden[4].ends_with("pitch 0.500"), "{}", hidden[4]);
        let options = RenderOptions {
            pitch: false,
            debug_events: false,
        };
        assert_eq!(
            pitch_text("block.piston.extend", (4, 0.5, 0.7), options),
            "-"
        );
        assert_eq!(
            pitch_text("block.lever.click", (4, 0.3, 0.6), options),
            "0.600"
        );
        assert_eq!(
            pitch_text(
                "block.piston.extend",
                (4, 0.5, 0.5),
                RenderOptions::default()
            ),
            "0.500"
        );
    }

    #[test]
    fn a_fuse_of_a_tnt_spawned_in_an_unreported_record_is_no_event_line() {
        let record = |label: &str, lines: &[&str]| StepRecord {
            label: label.to_owned(),
            kind: StepKind::Action,
            index: 0,
            players: vec![PlayerStep {
                name: "A".to_owned(),
                start: 0,
                delimiter: None,
                end: 0,
                early: Vec::new(),
                lines: lines.iter().map(|&l| l.to_owned()).collect(),
            }],
        };
        let spawn = record(
            SAVE_LABEL,
            &[
                "bundle",
                "add_entity E8 tnt at (140.5, -60, 136.5) data 0",
                "entity_data E8 [8=31997]",
                "bundle",
            ],
        );
        let step = record("step", &["entity_data E8 [8=31996]"]);
        let report = |records: &[StepRecord]| {
            let mut filter = EventFilter::default();
            report_records(records, &[], |_, lines| filter.event_lines(lines)).rows
        };
        let row = |value: &str| vec![("step @A".to_owned(), value.to_owned())];
        assert_eq!(report(&[spawn, step]), row("-"));
        // Without the spawn the filter cannot know the entity is primed TNT.
        let step = record("step", &["entity_data #11 [8=31996]"]);
        assert_eq!(report(&[step]), row("entity_data #11 [8=31996]"));
    }

    #[test]
    fn a_filter_sees_the_save_records_but_they_are_not_reported() {
        let record = |label: &str, line: &str| StepRecord {
            label: label.to_owned(),
            kind: StepKind::Action,
            index: 0,
            players: vec![PlayerStep {
                name: "A".to_owned(),
                start: 0,
                delimiter: None,
                end: 0,
                early: Vec::new(),
                lines: vec![line.to_owned()],
            }],
        };
        let records = [
            record("first", "a"),
            record(SAVE_LABEL, "b"),
            record("last", "a"),
        ];
        // A filter that drops a line equal to the one before it.
        let mut held = String::new();
        let report = report_records(&records, &[], |_, lines| {
            lines
                .iter()
                .filter(|&line| std::mem::replace(&mut held, line.clone()) != *line)
                .cloned()
                .collect()
        });
        assert_eq!(
            report.rows,
            [
                ("first @A".to_owned(), "a".to_owned()),
                ("last @A".to_owned(), "a".to_owned())
            ]
        );
    }

    #[test]
    fn event_lines_keep_resets_and_drop_resends() {
        let record =
            |lines: &[&str]| -> Vec<String> { lines.iter().map(|l| (*l).to_owned()).collect() };
        let mut filter = EventFilter::default();
        let spawn = record(&[
            "bundle",
            "add_entity E1 armadillo at (0.5, -60, 0.5) data 0",
            "entity_data E1 [18=scared]",
            "bundle",
            "add_entity E2 item at (1.5, -60, 0.5) data 0",
            "entity_data E2 [8=1 dirt]",
            "add_entity E3 tnt at (2.5, -60, 0.5) data 0",
        ]);
        assert_eq!(filter.event_lines(&spawn), spawn);
        // The resent stack and the fuse go, also records later; the reset stays.
        let later = record(&[
            "entity_data E1 [18=idle]",
            "entity_data E2 [8=1 dirt]",
            "entity_data E3 [8=60]",
            "entity_data E2 [8=2 dirt]",
            "entity_data E1 [9=20f, 18=idle]",
        ]);
        assert_eq!(
            filter.event_lines(&later),
            [
                "entity_data E1 [18=idle]",
                "entity_data E2 [8=2 dirt]",
                "entity_data E1 [9=20f]",
            ]
        );
        // A carried block that goes away is a change.
        let carried = record(&[
            "add_entity E4 enderman at (0.5, -60, 0.5) data 0",
            "entity_data E4 [16=grass_block]",
            "entity_data E4 [16=-]",
        ]);
        assert_eq!(filter.event_lines(&carried), carried);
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

    #[test]
    fn m9b_render_menus_and_items() {
        use plank_protocol::packets::play::{ContainerSetContent, ContainerSetSlot};
        use plank_protocol::types::{EncodedStack, LpVec3};
        use plank_types::{TextComponent, Vec3};

        plank_mojang::testing::install_registries().expect("official server jar");
        let ore = stacks::encode_stack(&stacks::stack("iron_ore", 2).unwrap()).unwrap();
        let beef = stacks::encode_stack(&stacks::stack("cooked_beef", 1).unwrap()).unwrap();
        let furnace = plank_items::registry::id_of("minecraft:menu", "minecraft:furnace").unwrap();
        let item = plank_items::registry::id_of("minecraft:entity_type", "minecraft:item").unwrap();
        let packets = vec![
            captured(&OpenScreen {
                container_id: VarInt(1),
                menu_type: VarInt(i32::try_from(furnace).unwrap()),
                title: TextComponent::text("Furnace"),
            }),
            captured(&ContainerSetContent {
                container_id: VarInt(1),
                state_id: VarInt(1),
                items: vec![ore.clone(), EncodedStack::EMPTY, EncodedStack::EMPTY],
                carried: EncodedStack::EMPTY,
            }),
            captured(&ContainerSetSlot {
                container_id: VarInt(1),
                state_id: VarInt(2),
                slot: 0,
                stack: ore,
            }),
            captured(&ContainerSetData {
                container_id: VarInt(1),
                id: 2,
                value: 1,
            }),
            captured(&AddEntity {
                entity_id: VarInt(77),
                uuid: uuid::Uuid::nil(),
                entity_type: VarInt(i32::try_from(item).unwrap()),
                x: 2.5,
                y: -59.5,
                z: 0.5,
                velocity: LpVec3(Vec3 {
                    x: 0.0,
                    y: 0.2,
                    z: 0.0,
                }),
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: VarInt(0),
            }),
            captured(&SetEntityData {
                entity_id: VarInt(77),
                items: vec![plank_protocol::packets::play::EntityDataItem {
                    index: 8,
                    value: EntityDataValue::ItemStack(beef),
                }],
            }),
            captured(&ContainerClose {
                container_id: VarInt(1),
            }),
        ];
        // Without extras nothing of this renders, as in M9.
        assert!(render(&packets, RenderOptions::default()).is_empty());
        let lines = render_with(&packets, RenderOptions::default(), RenderExtras::ALL);
        assert_eq!(
            lines,
            [
                "open w1 furnace",
                "content w1 s1 [0=2 iron_ore] carried -",
                "slot w1 s2 #0 2 iron_ore",
                "data w1 2=1",
                "item I1 at (2.500, -59.500, 0.500) motion (0.000, 0.200, 0.000)",
                "item_data I1 1 cooked_beef",
                "close w1",
            ]
        );
        let menus = render_with(&packets, RenderOptions::default(), RenderExtras::MENUS);
        assert_eq!(menus.len(), 5, "{menus:#?}");
        for packet in &packets {
            let shown = is_rendered_packet(packet, RenderOptions::default(), RenderExtras::ALL);
            assert_eq!(shown, packet.id != cb::SET_ENTITY_DATA, "{}", packet.name());
        }
    }

    /// A chunk record at `pos` with this root compound.
    fn record(pos: ChunkPos, root: Compound) -> ChunkRecord {
        ChunkRecord {
            pos,
            timestamp: 0,
            sectors: (2, 1),
            compression: 2,
            external: false,
            raw: Vec::new(),
            body: world_scan::RecordBody::Nbt(root),
        }
    }

    /// A palette entry as 26.3 writes it: a bare String for a default state, else
    /// `{id, properties}`.
    fn palette_entry(name: &str, properties: &[(&str, &str)]) -> Tag {
        if properties.is_empty() {
            return Tag::String(name.to_owned());
        }
        let mut props = Compound::new();
        for (k, v) in properties {
            props.insert(*k, Tag::String((*v).to_owned()));
        }
        let mut entry = Compound::new();
        entry.insert("id", Tag::String(name.to_owned()));
        entry.insert("properties", Tag::Compound(props));
        Tag::Compound(entry)
    }

    #[test]
    fn m9b_palette_entry_forms() {
        let wrapped = {
            let mut c = Compound::new();
            c.insert("", Tag::String("minecraft:stone".to_owned()));
            Tag::Compound(c)
        };
        let legacy = {
            let mut props = Compound::new();
            props.insert("age", Tag::String("2".to_owned()));
            let mut c = Compound::new();
            c.insert("Name", Tag::String("minecraft:wheat".to_owned()));
            c.insert("Properties", Tag::Compound(props));
            Tag::Compound(c)
        };
        assert_eq!(palette_state(&palette_entry("minecraft:air", &[])), "air");
        assert_eq!(palette_state(&wrapped), "stone");
        assert_eq!(palette_state(&legacy), "wheat[age=2]");
        assert_eq!(
            palette_state(&palette_entry("minecraft:sugar_cane", &[("age", "15")])),
            "sugar_cane[age=15]"
        );
        // A state plank-data does not know keeps its properties, sorted.
        assert_eq!(
            palette_state(&palette_entry(
                "minecraft:nothing",
                &[("b", "1"), ("a", "2")]
            )),
            "nothing[a=2,b=1]"
        );
    }

    #[test]
    fn m9b_block_state_histogram() {
        // Section y -4 (blocks -64..-49): air, with wheat age 3 at (1, -60, 2) and (3, -60, 3);
        // 4 bits per entry, 16 entries per long.
        let mut data = vec![0_i64; 256];
        for (x, y, z) in [(1, -60, 2), (3, -60, 3)] {
            let index = usize::try_from(((y & 15) * 16 + z) * 16 + x).unwrap();
            data[index / 16] |= 1_i64 << ((index % 16) * 4);
        }
        let mut states = Compound::new();
        states.insert(
            "palette",
            Tag::List(vec![
                palette_entry("minecraft:air", &[]),
                palette_entry("minecraft:wheat", &[("age", "3")]),
            ]),
        );
        states.insert("data", Tag::LongArray(data));
        let mut section = Compound::new();
        section.insert("Y", Tag::Byte(-4));
        section.insert("block_states", Tag::Compound(states));
        let mut single = Compound::new();
        single.insert(
            "palette",
            Tag::List(vec![palette_entry("minecraft:stone", &[])]),
        );
        let mut below = Compound::new();
        below.insert("Y", Tag::Byte(-5));
        below.insert("block_states", Tag::Compound(single));
        let mut root = Compound::new();
        root.insert(
            "sections",
            Tag::List(vec![Tag::Compound(below), Tag::Compound(section)]),
        );
        let records = BTreeMap::from([(ChunkPos::new(0, 0), record(ChunkPos::new(0, 0), root))]);

        let counts =
            block_state_histogram(&records, BlockPos::new(0, -60, 0), BlockPos::new(3, -60, 3));
        assert_eq!(histogram_text(&counts), "air 14, wheat[age=3] 2");
        // A box over a single-entry section, a missing section and a chunk without a record.
        let counts = block_state_histogram(
            &records,
            BlockPos::new(14, -65, 0),
            BlockPos::new(17, -65, 0),
        );
        assert_eq!(histogram_text(&counts), "<not saved> 2, stone 2");
        let counts =
            block_state_histogram(&records, BlockPos::new(0, -40, 0), BlockPos::new(0, -40, 1));
        assert_eq!(histogram_text(&counts), "<no section> 2");

        // Single positions.
        let at = |x, y, z| saved_block_state(&records, BlockPos::new(x, y, z));
        assert_eq!(at(1, -60, 2), "wheat[age=3]");
        assert_eq!(at(2, -60, 2), "air");
        assert_eq!(at(5, -70, 9), "stone");
        assert_eq!(at(0, -40, 0), "<no section>");
        assert_eq!(at(16, -60, 0), "<not saved>");
        let positions = [BlockPos::new(3, -60, 3), BlockPos::new(17, -60, 0)];
        let states = saved_states(&records, &positions);
        assert_eq!(states[&positions[0]], "wheat[age=3]");
        assert_eq!(states[&positions[1]], "<not saved>");
        assert_eq!(
            chunks_of(&[
                BlockPos::new(17, -60, 0),
                BlockPos::new(1, 0, 1),
                BlockPos::new(-1, 0, 31)
            ]),
            [
                ChunkPos::new(-1, 1),
                ChunkPos::new(0, 0),
                ChunkPos::new(1, 0)
            ]
        );
    }

    #[test]
    fn m9b_saved_tick_entries_and_block_changes() {
        let mut root = Compound::new();
        root.insert(
            "block_ticks",
            Tag::List(vec![
                tick("minecraft:frosted_ice", (4, -61, 5), 87, 0),
                tick("minecraft:tube_coral_fan", (6, -60, 5), 61, 0),
            ]),
        );
        let records = BTreeMap::from([(ChunkPos::new(0, 0), record(ChunkPos::new(0, 0), root))]);
        let ticks = saved_tick_entries(&records, "block_ticks");
        assert_eq!(
            ticks,
            [
                SavedTick {
                    id: "frosted_ice".to_owned(),
                    pos: BlockPos::new(4, -61, 5),
                    delay: 87,
                    priority: 0
                },
                SavedTick {
                    id: "tube_coral_fan".to_owned(),
                    pos: BlockPos::new(6, -60, 5),
                    delay: 61,
                    priority: 0
                },
            ]
        );
        assert!(saved_tick_entries(&records, "fluid_ticks").is_empty());

        let packets = vec![
            captured(&BlockUpdate {
                pos: BlockPos::new(2, -60, 0),
                state: VarInt(stone()),
            }),
            captured(&SectionBlocksUpdate {
                section: SectionPos::new(0, -4, 0),
                changes: vec![
                    SectionBlockChange {
                        x: 5,
                        y: 4,
                        z: 1,
                        state: 0,
                    },
                    SectionBlockChange {
                        x: 3,
                        y: 4,
                        z: 1,
                        state: stone(),
                    },
                ],
            }),
            captured(&TickingStep { steps: VarInt(1) }),
        ];
        assert_eq!(
            block_changes(&packets),
            [
                (BlockPos::new(2, -60, 0), "stone".to_owned()),
                (BlockPos::new(3, -60, 1), "stone".to_owned()),
                (BlockPos::new(5, -60, 1), "air".to_owned()),
            ]
        );
    }

    #[test]
    fn a_flat_world_is_stored_in_the_format_of_the_server_that_opens_it() {
        use plank_data::GameVersion;

        plank_mojang::testing::install_registries().expect("official server jar");
        for version in [GameVersion::V26_3, GameVersion::V26_4] {
            let dir = tempfile::tempdir().expect("a temporary folder");
            create_flat_world(dir.path(), "minecraft:the_void", version).expect("a world");
            let file = std::fs::File::open(dir.path().join("level.dat")).expect("level.dat");
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(file), &mut bytes)
                .expect("gzip");
            let (_, root) = plank_nbt::from_file_bytes(&bytes).expect("NBT");
            let data = root.compound("Data").expect("a Data compound");
            assert_eq!(
                data.get("DataVersion"),
                Some(&Tag::Int(version.data_version())),
                "{version:?}"
            );
        }
    }

    #[test]
    fn m9b_biome_setup() {
        let setup = TickSetup::default().with_biome("frozen_ocean");
        assert_eq!(setup.biome.as_deref(), Some("minecraft:frozen_ocean"));
        let same = TickSetup::default().with_biome("minecraft:frozen_ocean");
        assert_eq!(setup, same);
        let settings = flat_generator_settings("minecraft:frozen_ocean");
        let json: serde_json::Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(json["biome"], "minecraft:frozen_ocean");
        assert_eq!(json["layers"].as_array().unwrap().len(), 3);
        assert_eq!(json["features"], false);
    }

    #[test]
    fn m9b_saved_block_entities() {
        let hopper = |x: i32, cooldown: i32| {
            let mut entity = Compound::new();
            entity.insert("id", Tag::String("minecraft:hopper".to_owned()));
            entity.insert("x", Tag::Int(x));
            entity.insert("y", Tag::Int(-60));
            entity.insert("z", Tag::Int(4));
            entity.insert("TransferCooldown", Tag::Int(cooldown));
            Tag::Compound(entity)
        };
        let mut root = Compound::new();
        root.insert(
            "block_entities",
            Tag::List(vec![hopper(3, 7), hopper(2, 8)]),
        );
        let records = BTreeMap::from([(ChunkPos::new(0, 0), record(ChunkPos::new(0, 0), root))]);
        let order: Vec<BlockPos> = saved_block_entities(&records[&ChunkPos::new(0, 0)])
            .iter()
            .map(|(pos, _)| *pos)
            .collect();
        assert_eq!(order, [BlockPos::new(3, -60, 4), BlockPos::new(2, -60, 4)]);
        let rows = block_entity_rows(
            &records,
            "saved",
            &[
                ("H1", BlockPos::new(2, -60, 4)),
                ("none", BlockPos::new(5, -60, 4)),
                ("far", BlockPos::new(40, -60, 4)),
            ],
        );
        assert_eq!(
            rows,
            [
                (
                    "saved H1".to_owned(),
                    "{TransferCooldown: 8, id: \"minecraft:hopper\"}".to_owned()
                ),
                ("saved none".to_owned(), "<none>".to_owned()),
                ("saved far".to_owned(), "<not saved>".to_owned()),
            ]
        );
    }

    #[test]
    fn m9b_saved_last_update() {
        let mut root = Compound::new();
        root.insert("LastUpdate", Tag::Long(247));
        let at = ChunkPos::new(-2, -2);
        let records = BTreeMap::from([(at, record(at, root))]);
        assert_eq!(saved_last_update(&records, at), Some(247));
        assert_eq!(saved_last_update(&records, ChunkPos::new(0, 0)), None);
        let bare = BTreeMap::from([(at, record(at, Compound::new()))]);
        assert_eq!(saved_last_update(&bare, at), None);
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

    /// What the server sent before a step began is in that step's record, not lost to the
    /// read the step does while it asks for the game time (a jigsaw's "Generate" lands in a
    /// frozen tick, between the packet and the next step).
    #[test]
    fn step_records_what_was_already_waiting() {
        let setup = TickSetup::default().with_distances(2, 2);
        let server = TickServer::start(Kind::Plank, &setup).unwrap();
        runtime()
            .block_on(async {
                let mut script = TickScript::start(&server, &["Alpha"])
                    .await?
                    .with_quiet(Duration::from_millis(200));
                // Nothing reads the players here: the block update of a frozen tick waits on
                // the socket when the step begins.
                script.query("setblock 3 -60 3 minecraft:stone")?;
                std::thread::sleep(Duration::from_millis(500));
                let record = script.step("after").await?;
                let player = &record.players[0];
                anyhow::ensure!(
                    player
                        .early
                        .iter()
                        .chain(&player.lines)
                        .any(|line| line == "block_update (3, -60, 3) stone"),
                    "not recorded: early {:?}, lines {:?}",
                    player.early,
                    player.lines
                );
                script.finish().await
            })
            .unwrap();
        server.stop().unwrap();
    }

    #[test]
    fn m10_entity_render_lines() {
        use plank_protocol::packets::play::{BundleDelimiter, RemoveEntities, TakeItemEntity};
        use plank_protocol::types::LpVec3;
        let packets = vec![
            captured(&BundleDelimiter),
            captured(&AddEntity {
                entity_id: VarInt(40),
                uuid: uuid::Uuid::nil(),
                entity_type: VarInt(
                    i32::try_from(
                        plank_items::registry::id_of("minecraft:entity_type", "minecraft:tnt")
                            .unwrap(),
                    )
                    .unwrap(),
                ),
                x: 20.5,
                y: -60.0,
                z: 0.5,
                velocity: LpVec3::ZERO,
                pitch: 0,
                yaw: 0,
                head_yaw: 0,
                data: VarInt(0),
            }),
            captured(&BundleDelimiter),
            captured(&MoveEntityPos {
                entity_id: VarInt(40),
                delta: VecDelta::Linear {
                    xa: 0,
                    ya: -164,
                    za: 0,
                },
                on_ground: false,
            }),
            captured(&TakeItemEntity {
                item_id: VarInt(40),
                player_id: VarInt(7),
                amount: VarInt(1),
            }),
            captured(&RemoveEntities {
                entity_ids: vec![VarInt(40), VarInt(41)],
            }),
            captured(&AddTransientBlock {
                pos: BlockPos::new(1, -60, 2),
                block_state: VarInt(stone()),
            }),
            captured(&EntityEvent::new(7, 28)),
        ];
        let mut labels = EntityLabels::default();
        labels.player(7, "Alpha");
        // Off by default: nothing is rendered.
        assert!(render(&packets, RenderOptions::default()).is_empty());
        let lines = render_full(
            &packets,
            RenderOptions::default(),
            RenderExtras::default(),
            EntityRender::ALL,
            &mut labels,
        );
        assert_eq!(
            lines,
            [
                "bundle",
                "add_entity E1 tnt at (20.5, -60, 0.5) data 0 motion (0.0000, 0.0000, 0.0000)",
                "bundle",
                "move E1 (0, -164, 0)/4096",
                "take E1 by @Alpha 1",
                "remove [E1, #41]",
                "transient_block (1, -60, 2) stone",
                "entity_event @Alpha 28",
            ]
        );
        assert_eq!(labels.id_of("E1"), Some(40));
        assert_eq!(command_coordinate(1.0), "1.0");
        assert_eq!(command_coordinate(-60.0), "-60.0");
        assert_eq!(command_coordinate(15.875), "15.875");
        assert!(is_rendered_full(
            &packets[3],
            RenderOptions::default(),
            RenderExtras::default(),
            EntityRender::ALL
        ));
        assert!(!is_rendered_packet(
            &packets[3],
            RenderOptions::default(),
            RenderExtras::default()
        ));
    }

    #[test]
    fn event_lines_keep_a_value_cleared_outside_a_bundle() {
        let lines: Vec<String> = [
            "entity_data E1 [8=1 stone]",
            "entity_data E1 [8=20]",
            "entity_data E2 [6=pose 1, 16=-]",
            "entity_data E3 [18=Enum { serializer: 35, id: 0 }, 9=1f]",
            "entity_data E4 [16=Direction(0)]",
            "motion E1 (0.1000, 0.0000, 0.0000)",
        ]
        .map(str::to_owned)
        .to_vec();
        // The cleared values stay, and so does every other value the client does not hold yet.
        assert_eq!(event_lines(&lines), lines[..5]);
    }

    #[test]
    fn m10b_projectile_event_lines() {
        let lines: Vec<String> = [
            "bundle",
            "add_entity E1 small_fireball at (0.5, -60, 0.5) data 0",
            "entity_data E1 [8=1 fire_charge]",
            "motion E1 (0.1000, 0.0000, 0.0000)",
            "projectile_power E1 0.1",
            "bundle",
            "bundle",
            "motion E1 (0.1000, 0.0000, 0.0000)",
            "projectile_power E1 0.1",
            "bundle",
            "projectile_power E1 0.1",
            "entity_data E1 [8=1 fire_charge]",
            "entity_data E1 [8=-]",
            "sync E1 at (1, 2, 3) rot 0 0",
            "entity_event E1 3",
            "remove [E1]",
        ]
        .map(str::to_owned)
        .to_vec();
        assert_eq!(
            projectile_event_lines(&lines),
            [
                "bundle",
                "add_entity E1 small_fireball at (0.5, -60, 0.5) data 0",
                "entity_data E1 [8=1 fire_charge]",
                "projectile_power E1 0.1",
                "bundle",
                "entity_data E1 [8=-]",
                "entity_event E1 3",
                "remove [E1]",
            ]
        );
        let owner = owner_snbt("Alpha");
        assert!(owner.starts_with("[I;") && owner.ends_with(']'));
        assert_eq!(owner.matches(',').count(), 3);
    }
}
