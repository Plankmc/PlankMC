//! `worldlab ticks --scenario <file>`: scheduled ticks on disk (M9 design §3 W4-TL, D23).
//!
//! A scenario builds a small contraption with `strict` commands on a throwaway Paper (a world
//! lab container driven over RCON) and on Plank started in-process (RCON too, like
//! [`crate::edits`]), fires it with one trigger command, runs exactly N game ticks with
//! `tick step`, saves both worlds and compares the chunks around it on disk like
//! `compare-disk`: blocks, heightmaps, light, block entities and the saved tick lists
//! (`ticks.block`, `ticks.fluid`, compared as ordered `(id, position, delay, priority)` lists;
//! D23's stale-lava delays as `ticks.fluid.stale_lava`, see [`crate::known::STALE_LAVA`]; M9b
//! D3's random-delay block ticks by window as `ticks.block.random_delay`, see
//! [`crate::known::RANDOM_DELAY`]).
//!
//! On each server, in this order:
//!
//! 1. the world rules of the M9 suites (no mob spawning, `random_tick_speed` 0, no griefing or
//!    fire spread, clear weather that stays clear, the day clock stopped), then `tick freeze`
//!    **before anyone joins and before the build**, so no tick runs early; then, frozen, the
//!    scenario's own world settings (M9b): its `rule` lines (`gamerule …`), its `weather` and
//!    `time set` (noon, 6000, by default). Applying them after the freeze keeps a high
//!    `random_tick_speed` from running before the build;
//! 2. one client ([`PLAYER`]) joins, is put in creative mode ([`GAME_MODE`]) and teleported to
//!    the scenario's `player` position with RCON `tp`, and waits until it holds every chunk
//!    within `view distance - 1` of its chunk (the area and the builds must lie there, so they
//!    are loaded and block ticking), then [`SETTLE`]; the game time must not have moved (the
//!    server is frozen);
//! 3. on a `normal` world only, Paper's terrain is saved (`save-all flush`) and its world
//!    folder copied: Plank cannot generate noise terrain (M12), so it runs on that copy, taken
//!    before anything was built, without the players' files (the client joins Plank as a new
//!    player, as it joined Paper);
//! 4. the builds, each `setblock … strict` or `fill … strict` (no neighbour updates, no
//!    `onPlace`, no scheduled tick); every one must succeed on both servers;
//! 5. the trigger, sent as written (normally a `setblock` or `fill` with updates);
//! 6. `tick step N`, then the game time is polled until it advanced by exactly N (game time
//!    only advances on steps while frozen, spike S7); [`AFTER_STEPS`] of frozen ticks let the
//!    last changes and light settle;
//! 7. `save-all flush`; Paper's region files are copied out of the container, Plank is shut
//!    down and its region files copied (both under `<out>/paper` and `<out>/plank`).
//!
//! The comparison covers the scenario's `area` (a square of chunks), every chunk of which
//! must be FULL on both sides (`chunk.missing` otherwise). With `levels` (M9b) it covers only
//! the sections that overlap those heights: outside them Paper's side stands for both (blocks,
//! biomes, counts and light of the other sections, and the heightmaps), and block entities and
//! saved ticks at other heights are dropped on both sides ([`mask_outside_levels`]). A
//! saturation scenario on natural terrain needs it: random ticks also grow what never converges to one state (vines, cave
//! vines and their berries in the caves below), which says nothing about the scenario.
//!
//! # Scenario files
//!
//! Plain text, one entry per line: a key, then its values separated by spaces. Lines whose
//! first non-blank character is `#` are comments; blank lines are ignored.
//!
//! | Key | Values | |
//! |---|---|---|
//! | `name` | free text | optional; default: the file name without extension |
//! | `world` | `flat` or `normal` | optional, default `flat` (the classic superflat preset); `normal` is Paper's noise terrain, which Plank loads from Paper's copy (step 3), with positions baked into the file |
//! | `seed` | integer | optional, default 1234567890 |
//! | `player` | `x y z` | required: where the client stands (feet) during the run |
//! | `area` | `x z radius` | required: the compared chunks, the square of `radius` chunks around the chunk of block column `(x, z)` |
//! | `set` | `x y z block` | a build: `setblock x y z block strict` |
//! | `fill` | `x1 y1 z1 x2 y2 z2 block` | a build: `fill x1 y1 z1 x2 y2 z2 block strict` (at most 32768 blocks) |
//! | `trigger` | a command | exactly one, after the builds: sent as written (no leading `/`) |
//! | `steps` | integer 1..=24000 | required: the game ticks run after the trigger |
//! | `rule` | `name value` | M9b, any number: `gamerule name value` after the freeze (overrides [`RULES`]; `random_tick_speed 4096`, `block_drops false`, ...) |
//! | `weather` | `clear`, `rain` or `thunder` | M9b, optional, default `clear`: `weather <kind> 1000000` after the freeze (the weather does not advance; rain ramps up over the first steps on both servers alike) |
//! | `time` | integer 0..24000 | M9b, optional, default 6000 (noon): `time set` after the freeze (the day clock stays stopped) |
//! | `step_ms` | integer 1..=10000 | M9b, optional, default 150: the wall-clock budget per step, so a saturation run at a high `random_tick_speed` may run slower than 20 ticks per second (the steps must finish within `steps × step_ms` + 30 s) |
//! | `levels` | `min_y max_y` | M9b, optional: compare only the sections that overlap these block heights (see below) |
//!
//! Coordinates are absolute integers. `block` is a block state as commands take it
//! (`minecraft:repeater[delay=2,facing=west]`), optionally followed by block entity data
//! written without spaces (`minecraft:hopper[facing=down]{Items:[{Slot:0b,id:"minecraft:stone",count:5}]}`,
//! M9b); the block, its properties and their values are checked against Plank's block data
//! when the file is read, so a typo fails before any container starts. With the view distance
//! V of the run, every build and the whole area must lie within V - 1 chunks of the player's
//! chunk.
//!
//! The scenarios of the M9 and M9b milestone closes live in `crates/plank-worldlab/scenarios/`.
//! Those that run at a high `random_tick_speed` compare converged states (design D3: the
//! random ticks of both servers are unseeded), so they run long enough to saturate.
//!
//! **Owner: M9 W4-TL** (M9b W4-TL: the world settings, block entity data, `step_ms`).

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_app::ServerSettings;
use plank_config::{LightConfig, PlankConfig};
use plank_net::RconSettings;
use plank_testkit::harness::{
    PlankUnderTest, TempWorld, launch_config_with, reference_world, start_plank_launch,
};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::session::PlaySession;
use plank_types::GameMode;

use crate::diff::{DiffReport, Expectations, Scope, diff_worlds_expecting};
use crate::known::KnownDifferences;
use crate::model::{ChunkCoord, NormalizedWorld, SourceInfo, SourceKind};
use crate::paper::PaperContainer;
use crate::report::{RunReport, StageInfo};
use crate::settings::{ColumnPos, DEFAULT_SEED, DiffOptions, LevelType, OVERWORLD, WorldSpec};

/// The client standing next to the scenario on both servers.
pub const PLAYER: &str = "Ticker";
/// Sent on both servers after the join and before the teleport. A creative player may fly, so
/// neither server kicks the client for floating (`multiplayer.disconnect.flying` after 80
/// ticks in the air, which a `player` position above noise terrain is). Creative changes
/// nothing the comparison sees: the player still loads and ticks the chunks around it.
pub const GAME_MODE: &str = "gamemode creative Ticker";
/// The most game ticks a scenario may run.
pub const MAX_STEPS: u32 = 24_000;
/// `fill`'s default `max_block_modifications`.
pub const MAX_FILL_BLOCKS: u64 = 32_768;
/// The lowest view distance a run accepts (the waited square is `view distance - 1`).
pub const MIN_VIEW_DISTANCE: u8 = 3;
/// Frozen time after the chunks arrived, for lighting and the ticking areas to settle.
pub const SETTLE: Duration = Duration::from_secs(2);
/// Frozen time after the last step, before `save-all flush`.
pub const AFTER_STEPS: Duration = Duration::from_secs(1);
/// How often the game time is polled while the steps run (the client is pumped meanwhile).
const POLL: Duration = Duration::from_millis(50);
/// Plank's RCON password.
const PLANK_RCON_PASSWORD: &str = "worldlab-ticks";
/// How long Plank's RCON may take to accept the connection.
const RCON_READY: Duration = Duration::from_secs(30);
/// The build height of the overworld.
const BUILD_HEIGHT: std::ops::RangeInclusive<i32> = -64..=319;

/// The world rules of the M9 suites (design §4), set on both servers before the freeze.
pub const RULES: [&str; 9] = [
    "gamerule spawn_mobs false",
    "gamerule spawn_monsters false",
    "gamerule respawn_radius 0",
    "gamerule random_tick_speed 0",
    "gamerule mob_griefing false",
    "gamerule fire_spread_radius_around_player 0",
    "gamerule advance_weather false",
    "gamerule advance_time false",
    "weather clear 1000000",
];

/// The time of day a scenario runs at unless it says otherwise (noon).
pub const DEFAULT_TIME: i64 = 6000;
/// The default wall-clock budget per step, in milliseconds (three times the nominal 50 ms).
pub const DEFAULT_STEP_MS: u64 = 150;
/// The largest `step_ms` a scenario may ask for.
pub const MAX_STEP_MS: u64 = 10_000;

/// The weather a scenario runs in (set after the freeze, and it does not advance).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Weather {
    /// Clear (as [`RULES`] leave it).
    #[default]
    Clear,
    /// Rain (snow where the biome is cold enough).
    Rain,
    /// Thunder.
    Thunder,
}

impl Weather {
    /// The command's keyword.
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Rain => "rain",
            Self::Thunder => "thunder",
        }
    }
}

/// Words that mark a refused command in a reply (both servers word failures alike).
const REFUSED: [&str; 5] = ["unknown", "incorrect", "invalid", "expected", "not loaded"];

/// Whether a reply reads as a refusal.
fn refused(reply: &str) -> bool {
    let lower = reply.to_ascii_lowercase();
    REFUSED.iter().any(|word| lower.contains(word))
}

// =============================================================================================
// Scenario files
// =============================================================================================

/// A parsed scenario file (see the module documentation for the format).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scenario {
    /// Shown in the report.
    pub name: String,
    /// `flat` (generated by both servers) or `normal` (Paper's terrain, copied for Plank).
    pub level_type: LevelType,
    /// World seed.
    pub seed: i64,
    /// Where the client stands (feet block position).
    pub player: [i32; 3],
    /// The compared chunks.
    pub area: Area,
    /// The strict builds, in order.
    pub builds: Vec<Build>,
    /// The one trigger command.
    pub trigger: String,
    /// Game ticks run after the trigger.
    pub steps: u32,
    /// Game rules set after the freeze, in file order (`rule` lines).
    pub rules: Vec<(String, String)>,
    /// The weather after the freeze.
    pub weather: Weather,
    /// The time of day after the freeze.
    pub time: i64,
    /// The wall-clock budget per step, in milliseconds.
    pub step_ms: u64,
    /// The block heights whose sections are compared (`levels`); `None`: all of them.
    pub levels: Option<(i32, i32)>,
}

/// The compared square of chunks: `radius` chunks around the chunk of a block column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    /// A block column inside the centre chunk.
    pub column: ColumnPos,
    /// Radius in chunks.
    pub radius: u32,
}

impl Area {
    /// The centre chunk.
    pub const fn center(self) -> ChunkCoord {
        ChunkCoord::of_block(self.column.x, self.column.z)
    }
}

/// One strict build command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Build {
    /// `setblock x y z block strict`.
    Set {
        /// Position.
        pos: [i32; 3],
        /// Block state.
        block: String,
    },
    /// `fill x1 y1 z1 x2 y2 z2 block strict`.
    Fill {
        /// One corner.
        from: [i32; 3],
        /// The opposite corner.
        to: [i32; 3],
        /// Block state.
        block: String,
    },
}

impl Build {
    /// The command sent to both servers.
    pub fn command(&self) -> String {
        match self {
            Self::Set {
                pos: [x, y, z],
                block,
            } => format!("setblock {x} {y} {z} {block} strict"),
            Self::Fill {
                from: [x1, y1, z1],
                to: [x2, y2, z2],
                block,
            } => format!("fill {x1} {y1} {z1} {x2} {y2} {z2} {block} strict"),
        }
    }

    /// The corners of the edited box.
    fn corners(&self) -> [[i32; 3]; 2] {
        match self {
            Self::Set { pos, .. } => [*pos, *pos],
            Self::Fill { from, to, .. } => [*from, *to],
        }
    }

    /// What a successful reply contains.
    fn success_marker(&self) -> &'static str {
        match self {
            Self::Set { .. } => "Changed the block",
            Self::Fill { .. } => "Successfully filled",
        }
    }
}

/// A key's value, set at most once.
fn once<T>(slot: &mut Option<T>, value: T, key: &str, line: usize) -> Result<()> {
    ensure!(slot.is_none(), "line {line}: `{key}` given twice");
    *slot = Some(value);
    Ok(())
}

/// Exactly `N` integers.
fn ints<const N: usize>(words: &[&str], key: &str, line: usize) -> Result<[i32; N]> {
    ensure!(
        words.len() == N,
        "line {line}: `{key}` takes {N} integers, got `{}`",
        words.join(" ")
    );
    let mut out = [0; N];
    for (slot, word) in out.iter_mut().zip(words) {
        *slot = word
            .parse()
            .with_context(|| format!("line {line}: `{word}` is not an integer"))?;
    }
    Ok(out)
}

/// `N` integers followed by one block state.
fn ints_and_block<const N: usize>(
    words: &[&str],
    key: &str,
    line: usize,
) -> Result<([i32; N], String)> {
    ensure!(
        words.len() == N + 1,
        "line {line}: `{key}` takes {N} integers and a block state"
    );
    let numbers = ints::<N>(&words[..N], key, line)?;
    let block = words[N];
    check_block(block).with_context(|| format!("line {line}: block state `{block}`"))?;
    Ok((numbers, block.to_owned()))
}

/// A `set` or `fill` line: the box must stay inside the build height and a `fill` within
/// [`MAX_FILL_BLOCKS`].
fn parse_build(key: &str, words: &[&str], line: usize) -> Result<Build> {
    let build = if key == "set" {
        let (pos, block) = ints_and_block::<3>(words, key, line)?;
        Build::Set { pos, block }
    } else {
        let (c, block) = ints_and_block::<6>(words, key, line)?;
        let volume: u64 = (0..3)
            .map(|i| u64::from(c[i].abs_diff(c[i + 3])) + 1)
            .product();
        ensure!(
            volume <= MAX_FILL_BLOCKS,
            "line {line}: `fill` of {volume} blocks (at most {MAX_FILL_BLOCKS})"
        );
        Build::Fill {
            from: [c[0], c[1], c[2]],
            to: [c[3], c[4], c[5]],
            block,
        }
    };
    for [_, y, _] in build.corners() {
        ensure!(
            BUILD_HEIGHT.contains(&y),
            "line {line}: `{}` leaves the build height",
            build.command()
        );
    }
    Ok(build)
}

/// Checks a block state argument (`name` or `name[key=value,...]`, optionally followed by
/// block entity data `{...}`) against Plank's block data. The data's braces and brackets must
/// balance; its content is left to the servers.
pub fn check_block(text: &str) -> Result<()> {
    let text = match text.find('{') {
        Some(at) => {
            let (state, data) = text.split_at(at);
            check_data(data)?;
            state
        }
        None => text,
    };
    let (name, properties) = match text.split_once('[') {
        Some((name, rest)) => {
            let inner = rest
                .strip_suffix(']')
                .context("the property list does not end with `]`")?;
            (name, inner)
        }
        None => (text, ""),
    };
    let name = crate::anvil::full_identifier(name);
    let block =
        plank_data::blocks::block(&name).with_context(|| format!("unknown block {name}"))?;
    let mut overrides = Vec::new();
    for pair in properties.split(',').filter(|p| !p.is_empty()) {
        let (key, value) = pair
            .split_once('=')
            .with_context(|| format!("`{pair}` is not `key=value`"))?;
        overrides.push((key.trim(), value.trim()));
    }
    ensure!(
        block.state_with(&overrides).is_some(),
        "{name} has no state [{properties}]"
    );
    Ok(())
}

/// Block entity data: `{...}` whose braces and brackets balance (outside quoted strings) and
/// close at its end.
fn check_data(data: &str) -> Result<()> {
    let mut depth: Vec<char> = Vec::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, c) in data.char_indices() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '{' | '[' => depth.push(c),
            '}' | ']' => {
                let open = depth.pop();
                ensure!(
                    open == Some(if c == '}' { '{' } else { '[' }),
                    "unbalanced `{c}` in the block entity data"
                );
                ensure!(
                    !depth.is_empty() || i + 1 == data.len(),
                    "text after the block entity data"
                );
            }
            _ => {}
        }
    }
    ensure!(
        depth.is_empty() && quote.is_none(),
        "the block entity data does not end with `}}`"
    );
    Ok(())
}

/// The M9b world settings of a scenario file while it is parsed.
#[derive(Default)]
struct WorldSettings {
    rules: Vec<(String, String)>,
    weather: Option<Weather>,
    time: Option<i64>,
    step_ms: Option<u64>,
    levels: Option<(i32, i32)>,
}

impl WorldSettings {
    /// A `rule`, `weather`, `time`, `step_ms` or `levels` line.
    fn parse(&mut self, key: &str, rest: &str, words: &[&str], line: usize) -> Result<()> {
        match key {
            "rule" => {
                let [name, value] = words[..] else {
                    bail!("line {line}: `rule` takes a game rule and a value");
                };
                ensure!(
                    !self.rules.iter().any(|(n, _)| n == name),
                    "line {line}: rule `{name}` given twice"
                );
                self.rules.push((name.to_owned(), value.to_owned()));
            }
            "weather" => {
                let value = match rest {
                    "clear" => Weather::Clear,
                    "rain" => Weather::Rain,
                    "thunder" => Weather::Thunder,
                    other => {
                        bail!("line {line}: `weather` is clear, rain or thunder, not `{other}`")
                    }
                };
                once(&mut self.weather, value, key, line)?;
            }
            "time" => {
                let value: i64 = rest
                    .parse()
                    .with_context(|| format!("line {line}: `{rest}` is not a time"))?;
                ensure!(
                    (0..24_000).contains(&value),
                    "line {line}: `time` must be 0..24000"
                );
                once(&mut self.time, value, key, line)?;
            }
            "step_ms" => {
                let value: u64 = rest
                    .parse()
                    .with_context(|| format!("line {line}: `{rest}` is not a step budget"))?;
                ensure!(
                    (1..=MAX_STEP_MS).contains(&value),
                    "line {line}: `step_ms` must be 1..={MAX_STEP_MS}"
                );
                once(&mut self.step_ms, value, key, line)?;
            }
            "levels" => {
                let [low, high] = ints::<2>(words, key, line)?;
                ensure!(
                    BUILD_HEIGHT.contains(&low) && BUILD_HEIGHT.contains(&high) && low <= high,
                    "line {line}: `levels` takes two heights of the build height, lowest first"
                );
                once(&mut self.levels, (low, high), key, line)?;
            }
            _ => bail!("line {line}: `{key}` is not a world setting"),
        }
        Ok(())
    }
}

impl Scenario {
    /// Reads and parses a scenario file; the name defaults to the file stem.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading the scenario {}", path.display()))?;
        let stem = path
            .file_stem()
            .map_or_else(|| "scenario".into(), |s| s.to_string_lossy());
        Self::parse(&text, &stem).with_context(|| format!("scenario {}", path.display()))
    }

    /// Parses a scenario (see the module documentation); `default_name` names it when the
    /// file has no `name`.
    pub fn parse(text: &str, default_name: &str) -> Result<Self> {
        let mut name = None;
        let mut level_type = None;
        let mut seed = None;
        let mut player = None;
        let mut area = None;
        let mut builds = Vec::new();
        let mut trigger: Option<String> = None;
        let mut steps = None;
        let mut settings = WorldSettings::default();
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let (key, rest) = trimmed
                .split_once(char::is_whitespace)
                .map_or((trimmed, ""), |(k, r)| (k, r.trim()));
            let words: Vec<&str> = rest.split_whitespace().collect();
            match key {
                "name" => {
                    ensure!(!rest.is_empty(), "line {line}: empty `name`");
                    once(&mut name, rest.to_owned(), key, line)?;
                }
                "world" => {
                    let value = match rest {
                        "flat" => LevelType::Flat,
                        "normal" => LevelType::Normal,
                        other => bail!("line {line}: `world` is flat or normal, not `{other}`"),
                    };
                    once(&mut level_type, value, key, line)?;
                }
                "seed" => {
                    let value = rest
                        .parse::<i64>()
                        .with_context(|| format!("line {line}: `{rest}` is not a seed"))?;
                    once(&mut seed, value, key, line)?;
                }
                "player" => once(&mut player, ints::<3>(&words, key, line)?, key, line)?,
                "area" => {
                    let [x, z, radius] = ints::<3>(&words, key, line)?;
                    let radius = u32::try_from(radius)
                        .with_context(|| format!("line {line}: negative area radius"))?;
                    let value = Area {
                        column: ColumnPos { x, z },
                        radius,
                    };
                    once(&mut area, value, key, line)?;
                }
                "set" | "fill" => {
                    ensure!(
                        trigger.is_none(),
                        "line {line}: `{key}` after the trigger (builds come first)"
                    );
                    builds.push(parse_build(key, &words, line)?);
                }
                "trigger" => {
                    let command = rest.strip_prefix('/').unwrap_or(rest).trim();
                    ensure!(!command.is_empty(), "line {line}: empty `trigger`");
                    once(&mut trigger, command.to_owned(), key, line)?;
                }
                "steps" => {
                    let value: u32 = rest
                        .parse()
                        .with_context(|| format!("line {line}: `{rest}` is not a step count"))?;
                    ensure!(
                        (1..=MAX_STEPS).contains(&value),
                        "line {line}: `steps` must be 1..={MAX_STEPS}"
                    );
                    once(&mut steps, value, key, line)?;
                }
                "rule" | "weather" | "time" | "step_ms" | "levels" => {
                    settings.parse(key, rest, &words, line)?;
                }
                other => bail!("line {line}: unknown key `{other}`"),
            }
        }
        let scenario = Self {
            name: name.unwrap_or_else(|| default_name.to_owned()),
            level_type: level_type.unwrap_or(LevelType::Flat),
            seed: seed.unwrap_or(DEFAULT_SEED),
            player: player.context("no `player` line")?,
            area: area.context("no `area` line")?,
            builds,
            trigger: trigger.context("no `trigger` line")?,
            steps: steps.context("no `steps` line")?,
            rules: settings.rules,
            weather: settings.weather.unwrap_or_default(),
            time: settings.time.unwrap_or(DEFAULT_TIME),
            step_ms: settings.step_ms.unwrap_or(DEFAULT_STEP_MS),
            levels: settings.levels,
        };
        ensure!(!scenario.builds.is_empty(), "no `set` or `fill` line");
        Ok(scenario)
    }

    /// The world settings sent after the freeze, in order: the `rule` lines, the weather
    /// (unless clear, which [`RULES`] already set) and the time.
    pub fn settings_commands(&self) -> Vec<String> {
        let mut commands: Vec<String> = self
            .rules
            .iter()
            .map(|(name, value)| format!("gamerule {name} {value}"))
            .collect();
        if self.weather != Weather::Clear {
            commands.push(format!("weather {} 1000000", self.weather.keyword()));
        }
        commands.push(format!("time set {}", self.time));
        commands
    }

    /// The chunk the player stands in.
    pub const fn player_chunk(&self) -> ChunkCoord {
        ChunkCoord::of_block(self.player[0], self.player[2])
    }

    /// Checks that the builds and the area lie in the chunks the run waits for at this view
    /// distance (within `view_distance - 1` of the player's chunk).
    pub fn check(&self, view_distance: u8) -> Result<()> {
        ensure!(
            view_distance >= MIN_VIEW_DISTANCE,
            "the ticks mode needs a view distance of at least {MIN_VIEW_DISTANCE}"
        );
        let reach = i64::from(view_distance) - 1;
        let center = self.player_chunk();
        let near = |chunk: ChunkCoord| {
            (i64::from(chunk.x) - i64::from(center.x)).abs() <= reach
                && (i64::from(chunk.z) - i64::from(center.z)).abs() <= reach
        };
        for (i, build) in self.builds.iter().enumerate() {
            for [x, _, z] in build.corners() {
                ensure!(
                    near(ChunkCoord::of_block(x, z)),
                    "build {} (`{}`) is more than {reach} chunks from the player's chunk {center}",
                    i + 1,
                    build.command()
                );
            }
        }
        let square = self.square();
        let far: Vec<String> = square
            .chunks()
            .into_iter()
            .filter(|&c| !near(c))
            .map(|c| c.to_string())
            .collect();
        ensure!(
            far.is_empty(),
            "area chunks {} are more than {reach} chunks from the player's chunk {center}",
            far.join(" ")
        );
        Ok(())
    }

    /// The world settings and the compared square (structures always off: the flat preset's
    /// villages bring leaves that tick once the game is stepped, design §3 W0 results).
    pub fn square(&self) -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: self.level_type,
            seed: self.seed,
            generator_settings: None,
            structures: false,
            center: self.area.center(),
            radius: self.area.radius,
        }
    }
}

// =============================================================================================
// Running a scenario
// =============================================================================================

/// `worldlab ticks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicksOptions {
    /// The scenario.
    pub scenario: Scenario,
    /// Paper container settings; `view_distance` (also the simulation distance) is used for
    /// Plank too.
    pub paper: crate::settings::PaperOptions,
    /// Differ options.
    pub diff: DiffOptions,
    /// Run this many steps instead of the scenario's.
    pub steps: Option<u32>,
    /// Where the report and both worlds' region files go.
    pub out_dir: PathBuf,
}

impl TicksOptions {
    /// The steps the run takes.
    pub fn steps(&self) -> u32 {
        self.steps.unwrap_or(self.scenario.steps)
    }
}

/// A server a scenario runs on.
trait Target {
    /// `Paper` or `Plank`.
    fn label(&self) -> &'static str;
    fn addr(&self) -> SocketAddr;
    fn command(&mut self, command: &str) -> Result<String>;
}

struct PaperTarget<'a>(&'a PaperContainer);

impl Target for PaperTarget<'_> {
    fn label(&self) -> &'static str {
        "Paper"
    }

    fn addr(&self) -> SocketAddr {
        self.0.game_addr()
    }

    fn command(&mut self, command: &str) -> Result<String> {
        self.0.command(command)
    }
}

struct PlankTarget {
    server: PlankUnderTest,
    rcon: Rcon,
}

impl Target for PlankTarget {
    fn label(&self) -> &'static str {
        "Plank"
    }

    fn addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    fn command(&mut self, command: &str) -> Result<String> {
        self.rcon
            .command(command)
            .with_context(|| format!("RCON `{command}` on Plank"))
    }
}

/// What one server's run of a scenario gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capture {
    /// Replies to the world rules, the freeze and [`GAME_MODE`].
    pub setup: Vec<(String, String)>,
    /// Reply per build, in order.
    pub builds: Vec<String>,
    /// The trigger's reply.
    pub trigger: String,
    /// Game time when the steps began and after they ran.
    pub game_time: (i64, i64),
    /// Packets the client received.
    pub packets: usize,
}

/// `worldlab ticks` (see the module documentation): runs the scenario on Paper, then on
/// Plank, and compares their saved worlds.
pub fn run_ticks(options: &TicksOptions, known: &KnownDifferences) -> Result<RunReport> {
    let scenario = &options.scenario;
    let steps = options.steps();
    ensure!(
        (1..=MAX_STEPS).contains(&steps),
        "steps must be 1..={MAX_STEPS}"
    );
    let view_distance = options.paper.view_distance;
    scenario.check(view_distance)?;
    let out = std::path::absolute(&options.out_dir)?;
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let square = scenario.square();
    let mut report = RunReport::new(format!("World lab: ticks ({})", scenario.name));
    report.spec = Some(square.clone());
    let runtime = crate::util::runtime()?;

    println!(
        "[ticks] {}: {} builds, trigger `{}`, {steps} steps; Paper: starting a container",
        scenario.name,
        scenario.builds.len(),
        scenario.trigger
    );
    let started = Instant::now();
    let container = PaperContainer::start_ready(&square, &options.paper, false)?;
    let terrain_dir = out.join("paper-terrain");
    let noise = scenario.level_type == LevelType::Normal;
    let paper = (|| {
        let mut target = PaperTarget(&container);
        let snapshot = || -> Result<()> {
            container.save_all()?;
            container.copy_world(&terrain_dir)?;
            println!("[ticks] Paper's terrain copied for Plank");
            Ok(())
        };
        let snapshot: Option<&dyn Fn() -> Result<()>> = if noise { Some(&snapshot) } else { None };
        let capture = drive(
            &mut target,
            &runtime,
            scenario,
            steps,
            view_distance,
            snapshot,
        )?;
        let world = out.join("paper").join("world");
        container.copy_region_dir(OVERWORLD, &world.join("region"))?;
        anyhow::Ok((capture, world))
    })();
    // Caches the version for `info`.
    container.paper_version().ok();
    report.paper = Some(container.info());
    let removed = container.remove();
    let (paper, paper_world) = paper.context("the scenario on Paper")?;
    if let Err(e) = removed {
        report
            .errors
            .push(format!("removing the Paper container: {e:#}"));
    }
    report.stages.push(stage("paper", started, &paper));

    println!("[ticks] Plank: starting in-process");
    let started = Instant::now();
    let terrain = noise.then(|| terrain_dir.join("world"));
    let mut target = start_plank(scenario, view_distance, terrain.as_deref())?;
    let plank = drive(&mut target, &runtime, scenario, steps, view_distance, None);
    let world = target.server.shutdown();
    let plank = plank.context("the scenario on Plank")?;
    let plank_world = out.join("plank").join("world");
    copy_regions(
        &crate::anvil::region_dir(world.path(), OVERWORLD),
        &plank_world.join("region"),
    )?;
    drop(world);
    report.stages.push(stage("plank", started, &plank));
    report.plank = Some(plank_info(view_distance, noise, &plank_world));

    let started = Instant::now();
    let mut disk = compare(options, known, (&paper_world, &plank_world), &square)?;
    let (notes, failures) = compare_captures(scenario, steps, &paper, &plank);
    disk.notes.extend(notes);
    report.errors.extend(failures);
    report.disk = Some(disk);
    report.stages.push(StageInfo {
        name: "compare".to_owned(),
        seconds: started.elapsed().as_secs_f64(),
        ok: true,
        detail: None,
    });
    Ok(report)
}

/// Plank's side for the report.
fn plank_info(view_distance: u8, noise: bool, world: &Path) -> SourceInfo {
    let terrain = if noise {
        "Paper's world, copied before the build"
    } else {
        "generated (classic flat)"
    };
    SourceInfo {
        kind: SourceKind::PlankAnvil,
        label: crate::plank_source::LABEL.to_owned(),
        details: [
            (
                "light.write_trusted",
                LightConfig::default().write_trusted.to_string(),
            ),
            ("view_distance", view_distance.to_string()),
            ("terrain", terrain.to_owned()),
            ("world", world.display().to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect(),
    }
}

fn stage(name: &str, started: Instant, capture: &Capture) -> StageInfo {
    StageInfo {
        name: name.to_owned(),
        seconds: started.elapsed().as_secs_f64(),
        ok: true,
        detail: Some(format!(
            "{} builds; game time {} to {}; {} packets to {PLAYER}",
            capture.builds.len(),
            capture.game_time.0,
            capture.game_time.1,
            capture.packets
        )),
    }
}

/// Plank in-process with RCON, the run's view and simulation distance and the default
/// `plank.toml`: on a new classic flat world, or on a copy of `terrain` (Paper's world).
fn start_plank(
    scenario: &Scenario,
    view_distance: u8,
    terrain: Option<&Path>,
) -> Result<PlankTarget> {
    let world = TempWorld::empty()?;
    if let Some(terrain) = terrain {
        // Paper's lock file stays behind; Plank writes its own. So do the players' files
        // (`players/`): the client joins Plank for the first time, as it joined Paper, instead
        // of with the game mode and position Paper saved for it in the snapshot.
        plank_testkit::fixtures::copy_tree_filtered(terrain, world.path(), &|path| {
            path.file_name().is_none_or(|name| name != "session.lock")
                && !path.starts_with("players")
        })?;
    }
    let config = reference_world(world.path());
    let settings = ServerSettings {
        online_mode: false,
        enforce_secure_profile: false,
        seed: scenario.seed,
        view_distance,
        simulation_distance: view_distance,
        game_mode: GameMode::Survival,
        white_list: false,
        spawn_protection: 0,
        ..ServerSettings::default()
    };
    let mut launch =
        launch_config_with(&world, settings, config, Some(256), PlankConfig::default())?;
    launch.rcon = Some(RconSettings {
        bind: SocketAddr::from(([127, 0, 0, 1], 0)),
        password: PLANK_RCON_PASSWORD.to_owned(),
    });
    let server = start_plank_launch(world, launch).context("starting Plank in-process")?;
    let addr = server.rcon_addr().context("Plank's RCON is not enabled")?;
    let rcon = RconTarget::new(addr, PLANK_RCON_PASSWORD).wait_ready(RCON_READY)?;
    Ok(PlankTarget { server, rcon })
}

/// Pumps the client for `duration`.
fn pump(
    runtime: &tokio::runtime::Runtime,
    session: &mut PlaySession,
    duration: Duration,
) -> Result<()> {
    runtime.block_on(session.pump_for(duration))
}

/// The game time from `time query gametime`: the first integer of the reply (26.3: `The game
/// time is <n> tick(s)`, `commands.time.query.gametime`).
pub fn parse_game_time(reply: &str) -> Option<i64> {
    reply
        .split_whitespace()
        .find_map(|word| word.parse::<i64>().ok())
}

fn game_time(target: &mut dyn Target) -> Result<i64> {
    let reply = target.command("time query gametime")?;
    parse_game_time(&reply).with_context(|| {
        format!(
            "`time query gametime` on {} answered `{}`",
            target.label(),
            reply.trim()
        )
    })
}

/// How long `steps` ticks may take: `step_ms` each (by default three times their nominal
/// 50 ms), plus 30 s.
fn step_timeout(steps: u32, step_ms: u64) -> Duration {
    Duration::from_millis(u64::from(steps) * step_ms) + Duration::from_secs(30)
}

/// Runs the scenario on one server (steps 1 to 7 of the module documentation). `snapshot`
/// runs between the wait for the chunks and the builds (Paper's terrain copy).
fn drive(
    target: &mut dyn Target,
    runtime: &tokio::runtime::Runtime,
    scenario: &Scenario,
    steps: u32,
    view_distance: u8,
    snapshot: Option<&dyn Fn() -> Result<()>>,
) -> Result<Capture> {
    let label = target.label();
    let mut capture = Capture::default();
    for command in RULES.into_iter().chain(["tick freeze"]) {
        let reply = target.command(command)?;
        capture
            .setup
            .push((command.to_owned(), reply.trim().to_owned()));
    }
    for command in scenario.settings_commands() {
        let reply = target.command(&command)?;
        ensure!(
            !refused(&reply),
            "`{command}` on {label} answered `{}`",
            reply.trim()
        );
        capture.setup.push((command, reply.trim().to_owned()));
    }
    let frozen_at = game_time(target)?;

    let mut session = crate::net::join_retrying(runtime, target.addr(), PLAYER)?;
    ensure!(
        runtime.block_on(crate::net::wait_spawned(&mut session))?,
        "{PLAYER} got no join teleport on {label}"
    );
    let reply = target.command(GAME_MODE)?;
    ensure!(
        reply.contains("game mode"),
        "`{GAME_MODE}` on {label} answered `{}`",
        reply.trim()
    );
    capture
        .setup
        .push((GAME_MODE.to_owned(), reply.trim().to_owned()));
    let [x, y, z] = scenario.player;
    let column = ColumnPos { x, z };
    let (feet_x, feet_z) = crate::net::block_center(column);
    let reply = target.command(&format!("tp {PLAYER} {feet_x} {y} {feet_z}"))?;
    ensure!(
        reply.contains("Teleported"),
        "`tp {PLAYER}` on {label} answered `{}`",
        reply.trim()
    );
    let radius = u32::from(view_distance.saturating_sub(1));
    let visit = runtime.block_on(crate::net::wait_square(&mut session, column, radius))?;
    ensure!(
        visit.completed,
        "{label}: the chunks around the player did not arrive: {}",
        visit.describe()
    );
    pump(runtime, &mut session, SETTLE)?;
    let settled_at = game_time(target)?;
    ensure!(
        settled_at == frozen_at,
        "{label} is not frozen: the game time went from {frozen_at} to {settled_at} before the build"
    );
    if let Some(snapshot) = snapshot {
        snapshot()?;
    }

    for build in &scenario.builds {
        let reply = target.command(&build.command())?;
        capture.builds.push(reply.trim().to_owned());
    }
    target
        .command(&scenario.trigger)?
        .trim()
        .clone_into(&mut capture.trigger);

    let start = game_time(target)?;
    let reply = target.command(&format!("tick step {steps}"))?;
    let target_time = start + i64::from(steps);
    let timeout = step_timeout(steps, scenario.step_ms);
    let deadline = Instant::now() + timeout;
    let mut now = start;
    while now < target_time {
        ensure!(
            Instant::now() < deadline,
            "{label}: {} of {steps} steps ran within {} s (`tick step` answered `{}`)",
            now - start,
            timeout.as_secs(),
            reply.trim()
        );
        pump(runtime, &mut session, POLL)?;
        now = game_time(target)?;
    }
    pump(runtime, &mut session, AFTER_STEPS)?;
    let end = game_time(target)?;
    capture.game_time = (start, end);
    ensure!(
        end == target_time,
        "{label}: the game time went from {start} to {end}, not {steps} steps further"
    );
    let saved = target.command("save-all flush")?;
    ensure!(
        saved.contains("Saved the game"),
        "`save-all flush` on {label} answered `{}`",
        saved.trim()
    );
    capture.packets = session.trace().packets.len();
    Ok(capture)
}

/// Copies the region files of `from` into `to`.
fn copy_regions(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in std::fs::read_dir(from).with_context(|| format!("listing {}", from.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Both saved worlds over the scenario's area: every chunk of it is required.
fn compare(
    options: &TicksOptions,
    known: &KnownDifferences,
    (paper_world, plank_world): (&Path, &Path),
    square: &WorldSpec,
) -> Result<DiffReport> {
    let read = |world: &Path, label: &str, kind: SourceKind| -> Result<NormalizedWorld> {
        let mut normalized = crate::disk::read_world(world, OVERWORLD, Some(square), label)?;
        normalized.source.kind = kind;
        Ok(normalized)
    };
    let mut paper = read(paper_world, crate::disk::PAPER_LABEL, SourceKind::PaperDisk)?;
    let mut plank = read(
        plank_world,
        crate::plank_source::LABEL,
        SourceKind::PlankAnvil,
    )?;
    let levels = options.scenario.levels;
    if let Some(levels) = levels {
        mask_outside_levels(&mut paper, &mut plank, levels);
    }
    let known = known
        .clone()
        .for_light_trust(LightConfig::default().write_trusted);
    let required: BTreeSet<ChunkCoord> = square.chunks().into_iter().collect();
    let mut disk = diff_worlds_expecting(
        &paper,
        &plank,
        Scope::Disk,
        &format!(
            "Disk after {} steps of `{}`: Paper vs Plank",
            options.steps(),
            options.scenario.name
        ),
        &options.diff,
        &known,
        &Expectations {
            required,
            ..Expectations::default()
        },
    );
    disk.notes.push(format!(
        "compared area: {} chunks within {} of chunk {} (scenario `area`)",
        square.chunk_count(),
        square.radius,
        square.center
    ));
    if let Some((low, high)) = levels {
        disk.notes.push(format!(
            "compared heights: the sections overlapping y {low}..={high} (scenario `levels`); \
             Paper's side stands for both elsewhere, heightmaps included"
        ));
    }
    Ok(disk)
}

/// Whether section `y` (block Y >> 4) overlaps the block heights `low..=high`.
const fn section_overlaps(y: i32, (low, high): (i32, i32)) -> bool {
    y * 16 <= high && y * 16 + 15 >= low
}

/// Makes `plank` equal to `paper` outside the sections that overlap `levels` (scenario
/// `levels`): the other sections and their light, and the heightmaps (chunks only one side
/// has are left alone); block entities and saved ticks at other heights are dropped on both
/// sides (the tick lists keep their order).
pub fn mask_outside_levels(
    paper: &mut NormalizedWorld,
    plank: &mut NormalizedWorld,
    levels: (i32, i32),
) {
    let (low, high) = levels;
    let inside = |y: i32| (low >> 4) * 16 <= y && y <= (high >> 4) * 16 + 15;
    for (pos, chunk) in &mut plank.chunks {
        let Some(reference) = paper.chunks.get(pos) else {
            continue;
        };
        if reference.min_section_y != chunk.min_section_y
            || reference.sections.len() != chunk.sections.len()
        {
            continue;
        }
        for (ours, theirs) in chunk.sections.iter_mut().zip(&reference.sections) {
            if !section_overlaps(ours.y, levels) {
                ours.clone_from(theirs);
            }
        }
        if let (Some(light), Some(reference_light)) = (&mut chunk.light, &reference.light) {
            // Light entry `i` belongs to section `min_section_y - 1 + i`.
            let first = chunk.min_section_y - 1;
            for (list, reference_list) in [
                (&mut light.sky, &reference_light.sky),
                (&mut light.block, &reference_light.block),
            ] {
                if list.len() != reference_list.len() {
                    continue;
                }
                for (i, (ours, theirs)) in list.iter_mut().zip(reference_list).enumerate() {
                    let y = first + i32::try_from(i).unwrap_or(i32::MAX);
                    if !section_overlaps(y, levels) {
                        ours.clone_from(theirs);
                    }
                }
            }
        }
        chunk.heightmaps.clone_from(&reference.heightmaps);
    }
    // Block entities and saved ticks at other heights are dropped on both sides.
    for world in [paper, plank] {
        for chunk in world.chunks.values_mut() {
            chunk.block_entities.retain(|e| inside(e.y));
        }
        for lists in world.ticks.iter_mut().flat_map(|ticks| ticks.values_mut()) {
            lists.block.retain(|t| inside(t.pos[1]));
            lists.fluid.retain(|t| inside(t.pos[1]));
        }
    }
}

/// Checks what the two runs did beside the saved worlds: `(notes, failures)`. Every build must
/// have succeeded on both servers and both must have run exactly `steps` game ticks; replies
/// that differ are noted.
pub fn compare_captures(
    scenario: &Scenario,
    steps: u32,
    paper: &Capture,
    plank: &Capture,
) -> (Vec<String>, Vec<String>) {
    let mut notes = Vec::new();
    let mut failures = Vec::new();
    for (label, side) in [("Paper", paper), ("Plank", plank)] {
        if side.builds.len() != scenario.builds.len() {
            failures.push(format!(
                "{label} ran {} of {} builds",
                side.builds.len(),
                scenario.builds.len()
            ));
        }
        for (i, (build, reply)) in scenario.builds.iter().zip(&side.builds).enumerate() {
            if !reply.contains(build.success_marker()) {
                failures.push(format!(
                    "build {} (`{}`) failed on {label}: `{reply}`",
                    i + 1,
                    build.command()
                ));
            }
        }
        let (start, end) = side.game_time;
        if end - start != i64::from(steps) {
            failures.push(format!(
                "{label} ran {} game ticks, not {steps}",
                end - start
            ));
        }
    }
    for ((command, a), (_, b)) in paper.setup.iter().zip(&plank.setup) {
        if a != b {
            notes.push(format!("`{command}`: Paper `{a}`, Plank `{b}`"));
        }
    }
    let differing = paper
        .builds
        .iter()
        .zip(&plank.builds)
        .filter(|(a, b)| a != b)
        .count();
    notes.push(format!(
        "{} strict builds, {differing} with different replies; trigger `{}`: Paper `{}`, Plank `{}`; \
         {steps} steps (Paper game time {} to {}, Plank {} to {})",
        scenario.builds.len(),
        scenario.trigger,
        paper.trigger,
        plank.trigger,
        paper.game_time.0,
        paper.game_time.1,
        plank.game_time.0,
        plank.game_time.1
    ));
    (notes, failures)
}

/// The scenarios shipped with the crate (`crates/plank-worldlab/scenarios/`).
pub fn scenarios_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("scenarios")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINIMAL: &str = "\
# A comment
player 8 -60 24
area 0 0 1
set 1 -60 1 minecraft:water
fill 0 -61 0 2 -61 2 stone
trigger setblock 1 -60 2 minecraft:air
steps 20
";

    #[test]
    fn minimal_scenario_and_defaults() {
        let s = Scenario::parse(MINIMAL, "minimal").unwrap();
        assert_eq!(s.name, "minimal");
        assert_eq!((s.level_type, s.seed), (LevelType::Flat, DEFAULT_SEED));
        assert_eq!(s.player, [8, -60, 24]);
        assert_eq!(s.area.center(), ChunkCoord::new(0, 0));
        assert_eq!(
            s.builds.iter().map(Build::command).collect::<Vec<_>>(),
            [
                "setblock 1 -60 1 minecraft:water strict",
                "fill 0 -61 0 2 -61 2 stone strict"
            ]
        );
        assert_eq!(s.trigger, "setblock 1 -60 2 minecraft:air");
        assert_eq!(s.steps, 20);
        assert!(s.rules.is_empty());
        assert_eq!(
            (s.weather, s.time, s.step_ms),
            (Weather::Clear, DEFAULT_TIME, DEFAULT_STEP_MS)
        );
        assert_eq!(s.settings_commands(), ["time set 6000"]);
        let square = s.square();
        assert!(!square.structures);
        assert_eq!(square.chunk_count(), 9);
        assert_eq!(s.player_chunk(), ChunkCoord::new(0, 1));
        s.check(MIN_VIEW_DISTANCE).unwrap();
    }

    #[test]
    fn malformed_scenarios_are_refused() {
        let with = |extra: &str| Scenario::parse(&format!("{MINIMAL}{extra}"), "x");
        let error = |extra: &str| format!("{:#}", with(extra).unwrap_err());
        assert!(error("steps 3\n").contains("given twice"));
        assert!(error("set 1 -60 1 minecraft:stone\n").contains("after the trigger"));
        assert!(error("colour blue\n").contains("unknown key"));
        let without = |key: &str| {
            let text = MINIMAL
                .lines()
                .filter(|l| !l.starts_with(key))
                .fold(String::new(), |text, l| text + l + "\n");
            format!("{:#}", Scenario::parse(&text, "x").unwrap_err())
        };
        assert!(without("player").contains("no `player`"));
        assert!(without("area").contains("no `area`"));
        assert!(without("trigger").contains("no `trigger`"));
        assert!(without("steps").contains("no `steps`"));
        let only_builds = MINIMAL.replace("set 1 -60 1 minecraft:water\n", "");
        let only_builds = only_builds.replace("fill 0 -61 0 2 -61 2 stone\n", "");
        assert!(Scenario::parse(&only_builds, "x").is_err());
        for (bad, why) in [
            ("set 1 -60 minecraft:stone", "3 integers"),
            ("set 1 -60 1 minecraft:no_such_block", "unknown block"),
            ("set 1 -60 1 minecraft:repeater[delay=9]", "no state"),
            ("set 1 -60 1 minecraft:repeater[delay=2", "does not end"),
            ("set 1 -60 1 minecraft:chest{Items:[}", "unbalanced"),
            ("set 1 -60 1 minecraft:chest{Items:[]", "does not end"),
            (
                "set 1 -60 1 minecraft:chest{Items:[]}x",
                "after the block entity",
            ),
            ("set 1 -60 1 minecraft:chist{Items:[]}", "unknown block"),
            ("rule random_tick_speed", "a game rule and a value"),
            ("weather snow", "clear, rain or thunder"),
            ("time 24000", "0..24000"),
            ("step_ms 0", "1..="),
            ("levels 100 90", "lowest first"),
            ("levels 0", "2 integers"),
            ("set 1 400 1 minecraft:stone", "build height"),
            ("fill 0 -60 0 40 -40 40 minecraft:stone", "at most"),
            ("steps 0", "1..="),
            ("world amplified", "flat or normal"),
            ("area 0 0 -1", "negative"),
        ] {
            let text = MINIMAL
                .replace("steps 20\n", "")
                .replace("trigger setblock 1 -60 2 minecraft:air\n", "");
            let text = if bad.starts_with("steps") {
                format!("{text}trigger x\n{bad}\n")
            } else {
                format!("{text}{bad}\ntrigger x\nsteps 1\n")
            };
            let error = format!("{:#}", Scenario::parse(&text, "x").unwrap_err());
            assert!(error.contains(why), "{bad}: {error}");
        }
    }

    #[test]
    fn world_settings_and_block_entity_data() {
        let text = format!(
            "{MINIMAL}rule random_tick_speed 4096\nrule block_drops false\nweather rain\n\
             time 1000\nstep_ms 900\n"
        );
        let s = Scenario::parse(&text, "x").unwrap();
        assert_eq!(
            s.settings_commands(),
            [
                "gamerule random_tick_speed 4096",
                "gamerule block_drops false",
                "weather rain 1000000",
                "time set 1000",
            ]
        );
        assert_eq!(s.step_ms, 900);
        assert_eq!(s.levels, None);
        let leveled = Scenario::parse(&format!("{MINIMAL}levels 96 111\n"), "x").unwrap();
        assert_eq!(leveled.levels, Some((96, 111)));
        assert_eq!(step_timeout(100, 900), Duration::from_secs(120));
        let twice = format!("{text}rule random_tick_speed 3\n");
        assert!(format!("{:#}", Scenario::parse(&twice, "x").unwrap_err()).contains("given twice"));
        // Block entity data rides along in the command; quoted braces do not count.
        let data = r#"minecraft:hopper[facing=down]{Items:[{Slot:0b,id:"minecraft:stone",count:5}],CustomName:'"{"'}"#;
        let with_data = MINIMAL.replace("minecraft:water", data);
        let s = Scenario::parse(&with_data, "x").unwrap();
        assert_eq!(
            s.builds[0].command(),
            format!("setblock 1 -60 1 {data} strict")
        );
        assert!(refused(
            "Unknown or incomplete command, see below for error"
        ));
        assert!(refused("Incorrect argument for command"));
        assert!(!refused("Gamerule random_tick_speed is now set to: 4096"));
        assert!(!refused("Set the time to 6000"));
    }

    #[test]
    fn builds_and_area_must_be_near_the_player() {
        let s = Scenario::parse(MINIMAL, "x").unwrap();
        assert!(s.check(2).is_err());
        let far = Scenario::parse(&MINIMAL.replace("area 0 0 1", "area 0 0 3"), "x").unwrap();
        // Area chunks reach z = -3, four chunks from the player's chunk (0, 1).
        assert!(far.check(4).is_err());
        far.check(5).unwrap();
        let far_build =
            Scenario::parse(&MINIMAL.replace("set 1 -60 1", "set 100 -60 1"), "x").unwrap();
        assert!(
            far_build
                .check(6)
                .unwrap_err()
                .to_string()
                .contains("build 1")
        );
        far_build.check(8).unwrap();
    }

    /// The game mode command names the client that joins.
    #[test]
    fn the_ticker_is_made_creative() {
        assert_eq!(GAME_MODE, format!("gamemode creative {PLAYER}"));
    }

    #[test]
    fn game_time_replies() {
        // Paper 26.3's reply (seen in a run) and the older form.
        assert_eq!(parse_game_time("The game time is 3 tick(s)"), Some(3));
        assert_eq!(
            parse_game_time("The game time is 1234 tick(s)\n"),
            Some(1234)
        );
        assert_eq!(parse_game_time("The time is 0"), Some(0));
        assert_eq!(parse_game_time("Unknown command"), None);
    }

    #[test]
    fn captures_are_checked() {
        let s = Scenario::parse(MINIMAL, "x").unwrap();
        let good = Capture {
            setup: vec![("tick freeze".to_owned(), "The game is frozen".to_owned())],
            builds: vec![
                "Changed the block at 1, -60, 1".to_owned(),
                "Successfully filled 9 block(s)".to_owned(),
            ],
            trigger: "Changed the block at 1, -60, 2".to_owned(),
            game_time: (100, 120),
            packets: 10,
        };
        let (notes, failures) = compare_captures(&s, 20, &good, &good);
        assert!(failures.is_empty(), "{failures:?}");
        assert!(notes[0].contains("0 with different replies"));
        let bad = Capture {
            builds: vec![
                "Could not set the block".to_owned(),
                "Successfully filled 9 block(s)".to_owned(),
            ],
            setup: vec![("tick freeze".to_owned(), "frozen".to_owned())],
            game_time: (100, 121),
            ..good.clone()
        };
        let (notes, failures) = compare_captures(&s, 20, &good, &bad);
        assert_eq!(failures.len(), 2, "{failures:?}");
        assert!(failures[0].contains("build 1") && failures[0].contains("Plank"));
        assert!(failures[1].contains("21 game ticks"));
        assert!(notes.iter().any(|n| n.contains("`tick freeze`")));
        assert!(notes.iter().any(|n| n.contains("1 with different replies")));
    }

    /// Every shipped scenario parses, names itself and fits the default view distance; the
    /// set covers the milestone's list.
    #[test]
    fn shipped_scenarios_parse() {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(scenarios_dir()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "txt") {
                let scenario = Scenario::load(&path).unwrap();
                scenario
                    .check(4)
                    .unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
                assert!(!scenario.name.is_empty());
                names.push(path.file_stem().unwrap().to_string_lossy().into_owned());
            }
        }
        names.sort();
        assert_eq!(
            names,
            [
                "crop-farm",
                "dam-break",
                "frozen-border",
                "furnace-array",
                "grass-spread",
                "hopper-chain",
                "leaf-decay",
                "observer-clock",
                "piston-door",
                "rail-network",
                "slime-contraption",
                "torch-tower",
                "water-lava-flat",
                "water-lava-noise",
            ]
        );
        let load =
            |name: &str| Scenario::load(&scenarios_dir().join(format!("{name}.txt"))).unwrap();
        for name in ["water-lava-noise", "frozen-border"] {
            assert_eq!(load(name).level_type, LevelType::Normal, "{name}");
        }
        // The saturation scenarios (D3, converged): a high random tick speed, no drops.
        for name in ["crop-farm", "grass-spread", "leaf-decay", "frozen-border"] {
            let s = load(name);
            let rule = |n: &str| {
                s.rules
                    .iter()
                    .find(|(rule, _)| rule == n)
                    .map(|(_, v)| v.as_str())
            };
            assert_eq!(rule("random_tick_speed"), Some("4096"), "{name}");
            assert_eq!(rule("block_drops"), Some("false"), "{name}");
        }
        let frozen = load("frozen-border");
        assert_eq!(frozen.weather, Weather::Rain);
        assert_eq!(frozen.levels, Some((96, 111)));
    }
}
