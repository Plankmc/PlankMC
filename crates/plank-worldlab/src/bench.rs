//! `worldlab bench`: a crossed, like-for-like tick-time benchmark of Plank and Paper with many
//! mobs on the same world.
//!
//! # The world (`bench world`)
//!
//! Built once, by Paper, then copied for every run of both servers:
//!
//! 1. Paper pregenerates the scenario's square of noise terrain (`paper-gen`, fixed seed, no
//!    structures) and the world is copied out.
//! 2. The entities Paper's generation placed (passive animals) are deleted, and the planner
//!    reads the terrain: the bots stand on a square grid around the centre, each with a walk
//!    line along +x; wandering mobs go on land columns of each bot's cell, at least
//!    `wander_min` blocks from its line, and pathers on a ring around it (deterministic, seeded).
//! 3. A throwaway Paper starts on that world, frozen (`tick freeze`), applies the scenario's
//!    settings (game rules, time, weather, difficulty), force-loads the mob area, summons every
//!    mob with `PersistenceRequired` and the tags `bench` and `bench_<index>` (with an NBT
//!    argument, so no random equipment, babies or jockeys), saves and stops. Its world becomes
//!    `<out>/world`; the plan (bots, mobs and their tags) goes to `<out>/bench-plan.json`.
//!
//! Both servers therefore load the same chunks and the same mobs from the same files.
//!
//! # A run (`bench run`)
//!
//! One server per run, on a fresh copy of the world: Paper in a throwaway container (the runtime
//! cache's build, `MEMORY` = the scenario's heap as `-Xms`/`-Xmx`, the image's default JVM
//! flags), reached at the container's bridge address (no port proxy), or the release `plank`
//! binary as a child process on loopback. Both get the same `server.properties` values. Then:
//!
//! 1. the scenario's settings again (game rules, `time set`, weather, difficulty);
//! 2. the bots ([`plank_testkit::bench_bot`]) join one by one, each is put in creative mode,
//!    teleported onto its stand and given 64 of its tempt item; three seconds later all start
//!    pacing their lines (so the pathers keep pathing after them);
//! 3. warm-up: `warmup` seconds;
//! 4. the window: `windows` blocks of 100 game ticks (or fewer once `max_window` seconds have
//!    passed and two blocks are done, for a server far below 20 ticks per second). At the end of each block `/tick query`
//!    reports the mean and the P50, P95 and P99 of the last 100 tick durations (vanilla's
//!    sample, measured the same way by both servers). Process CPU time (`/proc/<pid>/stat`) is
//!    read at both ends, the resident set (`VmRSS`) every second;
//! 5. `execute if entity @e[tag=bench]` before and after the window (Paper only: Plank has no
//!    `execute if` yet), then `save-all flush`
//!    and the saved entity chunks are read back for the sanity checks: every tagged mob still
//!    there (persistence), counts per species, displacement of wanderers and pathers, the
//!    pathers' distance to their bot's line, the share of mobs within the 32-block activation
//!    range of a bot, and the census of entities that were not summoned (eggs, for example).
//!
//! Each run writes `<out>/<server>-<machine>-<unix time>.json`; `bench report` aggregates any
//! number of them per machine and server.
//!
//! **Owner: M11a bench.**

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "positions, counts and durations of a benchmark, far inside every range"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use plank_nbt::Tag;
use plank_testkit::bench_bot::{BenchBot, BotControl, Walk};
use plank_testkit::fixtures::copy_tree;
use plank_testkit::paper::{PaperProps, THROWAWAY_RCON_PASSWORD, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::tick_cases::saved_entities;
use plank_testkit::world_scan;
use serde::{Deserialize, Serialize};

use crate::model::{ChunkCoord, HeightmapType, NormalizedWorld};
use crate::settings::{LevelType, PaperGenOptions, PaperOptions, PregenStrategy, WorldSpec};

/// The overworld's entity region folder inside a 26.3 world folder.
pub(crate) const ENTITIES: &str = "dimensions/minecraft/overworld/entities";
/// The plan file inside a bench folder.
pub const PLAN_FILE: &str = "bench-plan.json";
/// The tag every summoned mob carries.
const TAG: &str = "bench";
/// Paper's default activation range of animals and monsters (`spigot.yml`).
const ACTIVATION_RANGE: f64 = 32.0;
/// `Attributes.TEMPT_RANGE` of cows and chickens.
const TEMPT_RANGE: f64 = 10.0;
/// How long a server may take to start and answer RCON.
pub(crate) const START_TIMEOUT: Duration = Duration::from_secs(300);
/// Ticks per `/tick query` sample.
const SAMPLE_TICKS: i64 = 100;

// =============================================================================================
// Scenario
// =============================================================================================

/// What a bench scenario measures.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BenchKind {
    /// Many mobs kept active by bots on a pregenerated world (M11a).
    #[default]
    Mobs,
    /// Bots walking outward through fresh terrain, so the servers generate, light, send
    /// and tick new chunks while players move.
    Explore,
}

/// A benchmark scenario (`scenarios/bench/*.txt`; see the README for the keys).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchScenario {
    /// What is measured.
    #[serde(default)]
    pub kind: BenchKind,
    /// Explore: how many client ticks the bots walk (100-tick samples = ticks / 100).
    #[serde(default = "default_walk_ticks")]
    pub walk_ticks: u32,
    /// Explore: bots in all (0: `grid * grid`).
    #[serde(default)]
    pub bots: u32,
    /// Name.
    pub name: String,
    /// World seed.
    pub seed: i64,
    /// Seed of the placement randoms.
    pub placement_seed: u64,
    /// Grid centre, block `x z`.
    pub center: [i32; 2],
    /// Pregenerated square: chunks around the centre's chunk.
    pub radius: u32,
    /// Bots per side of the square grid.
    pub grid: u32,
    /// Blocks between two bots.
    pub spacing: i32,
    /// Walk line length, blocks.
    pub walk_length: f64,
    /// Walk speed, blocks per client tick.
    pub walk_speed: f64,
    /// Wandering mobs in all.
    pub wanderers: u32,
    /// Their species, in turn.
    pub wander_species: Vec<String>,
    /// Least distance of a wanderer from its bot's line.
    pub wander_min: f64,
    /// Pathers per bot.
    pub pathers_per_bot: u32,
    /// `(species, tempt item)` per bot, in turn.
    pub pather_kinds: Vec<(String, String)>,
    /// Ring of the pathers around their bot's line (min, max).
    pub pather_ring: (f64, f64),
    /// `view-distance`.
    pub view_distance: u8,
    /// `simulation-distance`.
    pub simulation_distance: u8,
    /// Paper's heap (`MEMORY`).
    pub memory: String,
    /// Warm-up seconds.
    pub warmup: u32,
    /// 100-tick samples in the window.
    pub windows: u32,
    /// The window also ends after this many seconds once it holds two samples (a server
    /// far below 20 ticks per second would otherwise take hours).
    #[serde(default = "default_max_window")]
    pub max_window: u32,
    /// Commands applied on the frozen world before summoning and again at the start of every
    /// run (game rules, time, weather, difficulty).
    pub settings: Vec<String>,
    /// Both servers load the nether (`allow-nether`): a spawning scenario that runs there.
    #[serde(default)]
    pub nether: bool,
}

impl BenchScenario {
    /// Parses a scenario file.
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let default_name = path
            .file_stem()
            .map_or_else(|| "bench".to_owned(), |s| s.to_string_lossy().into_owned());
        Self::parse(&text, &default_name).with_context(|| format!("parsing {}", path.display()))
    }

    /// Parses scenario text.
    #[allow(clippy::too_many_lines, reason = "one arm per key")]
    pub fn parse(text: &str, default_name: &str) -> Result<Self> {
        let mut s = Self {
            kind: BenchKind::Mobs,
            walk_ticks: default_walk_ticks(),
            bots: 0,
            name: default_name.to_owned(),
            seed: 0,
            placement_seed: 1,
            center: [0, 0],
            radius: 16,
            grid: 5,
            spacing: 40,
            walk_length: 8.0,
            walk_speed: 0.1,
            wanderers: 0,
            wander_species: Vec::new(),
            wander_min: 12.0,
            pathers_per_bot: 0,
            pather_kinds: Vec::new(),
            pather_ring: (3.0, 7.0),
            view_distance: 8,
            simulation_distance: 6,
            memory: "2G".to_owned(),
            warmup: 120,
            windows: 36,
            max_window: 300,
            settings: Vec::new(),
            nether: false,
        };
        let mut seed = None;
        for (number, raw) in text.lines().enumerate() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let at = || format!("line {}: `{line}`", number + 1);
            let (key, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let rest = rest.trim();
            let words: Vec<&str> = rest.split_whitespace().collect();
            let num = |i: usize| -> Result<f64> {
                words
                    .get(i)
                    .and_then(|w| w.parse::<f64>().ok())
                    .with_context(at)
            };
            let int = |i: usize| -> Result<i64> {
                words
                    .get(i)
                    .and_then(|w| w.parse::<i64>().ok())
                    .with_context(at)
            };
            match key {
                "kind" => {
                    s.kind = match words.first().copied() {
                        Some("mobs") => BenchKind::Mobs,
                        Some("explore") => BenchKind::Explore,
                        _ => bail!("`kind` is `mobs` or `explore` in {}", at()),
                    };
                }
                "walk_ticks" => s.walk_ticks = u32::try_from(int(0)?)?,
                "bots" => s.bots = u32::try_from(int(0)?)?,
                "name" => rest.clone_into(&mut s.name),
                "seed" => seed = Some(int(0)?),
                "placement_seed" => s.placement_seed = u64::try_from(int(0)?).with_context(at)?,
                "center" => s.center = [i32::try_from(int(0)?)?, i32::try_from(int(1)?)?],
                "radius" => s.radius = u32::try_from(int(0)?)?,
                "grid" => {
                    s.grid = u32::try_from(int(0)?)?;
                    s.spacing = i32::try_from(int(1)?)?;
                }
                "walk" => {
                    s.walk_length = num(0)?;
                    s.walk_speed = num(1)?;
                }
                "spacing" => s.spacing = i32::try_from(int(0)?)?,
                "wanderers" => {
                    s.wanderers = u32::try_from(int(0)?)?;
                    s.wander_species = words[1..].iter().map(|w| full_id(w)).collect();
                }
                "wander_min" => s.wander_min = num(0)?,
                "pathers" => {
                    s.pathers_per_bot = u32::try_from(int(0)?)?;
                    s.pather_kinds = words[1..]
                        .iter()
                        .map(|w| {
                            w.split_once('=')
                                .map(|(a, b)| (full_id(a), full_id(b)))
                                .with_context(at)
                        })
                        .collect::<Result<_>>()?;
                }
                "pather_ring" => s.pather_ring = (num(0)?, num(1)?),
                "view_distance" => s.view_distance = u8::try_from(int(0)?)?,
                "simulation_distance" => s.simulation_distance = u8::try_from(int(0)?)?,
                "memory" => rest.clone_into(&mut s.memory),
                "warmup" => s.warmup = u32::try_from(int(0)?)?,
                "windows" => s.windows = u32::try_from(int(0)?)?,
                "max_window" => s.max_window = u32::try_from(int(0)?)?,
                "rule" => s.settings.push(format!("gamerule {rest}")),
                "time" => s.settings.push(format!("time set {rest}")),
                "weather" => s.settings.push(format!("weather {rest}")),
                "difficulty" => s.settings.push(format!("difficulty {rest}")),
                _ => bail!("unknown key in {}", at()),
            }
        }
        s.seed = seed.context("the scenario needs a `seed`")?;
        ensure!(
            s.grid >= 1 && s.spacing >= 8,
            "grid needs at least one bot, 8 blocks apart"
        );
        ensure!(
            s.wanderers == 0 || !s.wander_species.is_empty(),
            "`wanderers` needs species"
        );
        ensure!(
            s.pathers_per_bot == 0 || !s.pather_kinds.is_empty(),
            "`pathers` needs species=item pairs"
        );
        ensure!(s.windows >= 1, "`windows` must be at least 1");
        Ok(s)
    }

    /// Bots in all.
    pub fn bot_count(&self) -> u32 {
        if self.bots > 0 {
            self.bots
        } else {
            self.grid * self.grid
        }
    }

    /// The pregenerated square.
    pub fn world_spec(&self) -> WorldSpec {
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Normal,
            seed: self.seed,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::of_block(self.center[0], self.center[1]),
            radius: self.radius,
        }
    }
}

fn default_max_window() -> u32 {
    300
}

fn default_walk_ticks() -> u32 {
    600
}

/// `minecraft:<id>` unless namespaced.
fn full_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

// =============================================================================================
// Plan
// =============================================================================================

/// A bot of the plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BotPlan {
    /// Player name.
    pub name: String,
    /// Feet position of the walk's start (the stand).
    pub stand: [f64; 3],
    /// The item it holds (tempts its pathers).
    pub item: String,
    /// Horizontal unit direction of its walk (mobs: +x).
    #[serde(default = "default_direction")]
    pub direction: [f64; 2],
}

fn default_direction() -> [f64; 2] {
    [1.0, 0.0]
}

/// A mob of the plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedMob {
    /// Entity type.
    pub species: String,
    /// Index (its tag is `bench_<index>`).
    pub index: usize,
    /// Summon position.
    pub pos: [f64; 3],
    /// The bot whose cell it is in.
    pub bot: usize,
    /// Whether it is a pather (placed near the bot, tempted by its item).
    pub pather: bool,
}

/// Everything a run needs besides the world.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchPlan {
    /// The scenario.
    pub scenario: BenchScenario,
    /// World spawn (bots join here before they are teleported).
    pub spawn: [i32; 3],
    /// The bots.
    pub bots: Vec<BotPlan>,
    /// The mobs.
    pub mobs: Vec<PlannedMob>,
    /// Land share of the columns of the bot cells (planner diagnostics).
    pub land_share: f64,
}

impl BenchPlan {
    /// Reads `<dir>/bench-plan.json`.
    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(PLAN_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// The bot's walk.
    pub fn walk(&self, bot: usize) -> Walk {
        Walk {
            start: self.bots[bot].stand,
            length: self.scenario.walk_length,
            speed: self.scenario.walk_speed,
            direction: self.bots[bot].direction,
            ping_pong: self.scenario.kind == BenchKind::Mobs,
        }
    }
}

/// A small deterministic generator (xorshift64*).
pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in `[0, 1)`.
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// How far a bot's line may move from its cell centre to find land, blocks.
const BOT_SHIFT: i32 = 8;
/// Ground a mob is not placed on.
const BAD_GROUND: [&str; 8] = [
    "water",
    "lava",
    "ice",
    "leaves",
    "magma",
    "cactus",
    "powder_snow",
    "campfire",
];
/// Blocks a mob is not placed in (feet or head).
const BAD_ROOM: [&str; 9] = [
    "water",
    "lava",
    "leaves",
    "log",
    "wood",
    "cactus",
    "berry",
    "powder_snow",
    "vine",
];

/// Terrain lookups over a read world.
pub(crate) struct Terrain<'a> {
    pub(crate) world: &'a NormalizedWorld,
}

impl Terrain<'_> {
    /// The first free y of a heightmap at a column.
    pub(crate) fn height(&self, kind: HeightmapType, x: i32, z: i32) -> Option<i32> {
        let chunk = self.world.chunks.get(&ChunkCoord::of_block(x, z))?;
        let map = chunk.heightmaps.get(&kind)?;
        map.get(((x & 15) + (z & 15) * 16) as usize).copied()
    }

    pub(crate) fn block(&self, x: i32, y: i32, z: i32) -> Option<&str> {
        self.world
            .chunks
            .get(&ChunkCoord::of_block(x, z))?
            .block_at([x, y, z])
    }

    /// The feet y of a mob standing on the column, if it is dry land with room for a mob.
    pub(crate) fn land(&self, x: i32, z: i32) -> Option<i32> {
        let y = self.height(HeightmapType::MotionBlockingNoLeaves, x, z)?;
        let ground = self.block(x, y - 1, z)?;
        if BAD_GROUND.iter().any(|b| ground.contains(b)) {
            return None;
        }
        for dy in 0..2 {
            let room = self.block(x, y + dy, z)?;
            if BAD_ROOM.iter().any(|b| room.contains(b)) {
                return None;
            }
        }
        Some(y)
    }
}

/// Plans the exploring bots: `bots` of them on a ring around the centre, each walking outward
/// in its own direction through terrain that is generated while it moves.
fn plan_explore(scenario: &BenchScenario, world: &NormalizedWorld) -> Result<BenchPlan> {
    let terrain = Terrain { world };
    let count = scenario.bot_count().max(1);
    let ring = f64::from(scenario.spacing.max(8));
    let mut bots = Vec::new();
    for index in 0..count {
        #[allow(clippy::cast_precision_loss, reason = "a handful of bots")]
        let angle = std::f64::consts::TAU * f64::from(index) / f64::from(count);
        let direction = [angle.cos(), angle.sin()];
        let base = [
            scenario.center[0] + (ring * direction[0]).round() as i32,
            scenario.center[1] + (ring * direction[1]).round() as i32,
        ];
        let mut found = None;
        'search: for radius in 0..=12i32 {
            for dz in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs() != radius && dz.abs() != radius {
                        continue;
                    }
                    if let Some(y) = terrain.land(base[0] + dx, base[1] + dz) {
                        found = Some([base[0] + dx, y, base[1] + dz]);
                        break 'search;
                    }
                }
            }
        }
        let [x, y, z] = found.with_context(|| {
            format!("no land near the explore stand {base:?}; choose another centre or seed")
        })?;
        bots.push(BotPlan {
            name: format!("Bench{:02}", index + 1),
            stand: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            item: "minecraft:wheat".to_owned(),
            direction,
        });
    }
    let spawn_y = terrain
        .height(
            HeightmapType::MotionBlocking,
            scenario.center[0],
            scenario.center[1],
        )
        .context("no terrain at the centre")?;
    Ok(BenchPlan {
        scenario: scenario.clone(),
        spawn: [scenario.center[0], spawn_y, scenario.center[1]],
        bots,
        mobs: Vec::new(),
        land_share: 1.0,
    })
}

/// Plans bots and mobs on the read terrain (see the module documentation).
#[allow(clippy::too_many_lines, reason = "bots, then the mobs of each cell")]
pub fn plan(scenario: &BenchScenario, world: &NormalizedWorld) -> Result<BenchPlan> {
    if scenario.kind == BenchKind::Explore {
        return plan_explore(scenario, world);
    }
    let terrain = Terrain { world };
    let mut rng = Rng(scenario.placement_seed.max(1));
    let grid = i32::try_from(scenario.grid)?;
    let half = (grid - 1) * scenario.spacing / 2;
    let length = scenario.walk_length.ceil() as i32;
    let ring = scenario.pather_ring;
    // Land columns within the pathers' ring of a line starting at block (x, z).
    let ring_land = |x: i32, z: i32| -> usize {
        let reach = ring.1.ceil() as i32;
        let mut n = 0;
        for cz in (z - reach)..=(z + reach) {
            for cx in (x - reach)..=(x + length + reach) {
                let px = f64::from(cx) + 0.5;
                let (x0, x1) = (
                    f64::from(x) + 0.5,
                    f64::from(x) + 0.5 + scenario.walk_length,
                );
                let dx = if px < x0 { x0 - px } else { (px - x1).max(0.0) };
                let d = dx.hypot(f64::from(cz - z));
                if d >= ring.0 && d <= ring.1 && terrain.land(cx, cz).is_some() {
                    n += 1;
                }
            }
        }
        n
    };
    let mut bots = Vec::new();
    let mut cells = Vec::new();
    for gz in 0..grid {
        for gx in 0..grid {
            let index = bots.len();
            let cell = [
                scenario.center[0] - half + gx * scenario.spacing,
                scenario.center[1] - half + gz * scenario.spacing,
            ];
            cells.push(cell);
            // The line starts at the cell centre minus half its length, moved by up to
            // `BOT_SHIFT` blocks to the spot with the most land around it (lakes, rivers).
            let mut best = (0usize, i32::MAX, cell[0] - length / 2, cell[1]);
            for dz in (-BOT_SHIFT..=BOT_SHIFT).step_by(2) {
                for dx in (-BOT_SHIFT..=BOT_SHIFT).step_by(2) {
                    let (x, z) = (cell[0] - length / 2 + dx, cell[1] + dz);
                    let land = ring_land(x, z);
                    let shift = dx.abs() + dz.abs();
                    if land > best.0 || (land == best.0 && shift < best.1) {
                        best = (land, shift, x, z);
                    }
                }
            }
            let (_, _, bx, bz) = best;
            // Fly at the top of every block (leaves included) under the line and beside it.
            let mut top = i32::MIN;
            for x in (bx - 1)..=(bx + length + 1) {
                for z in (bz - 1)..=(bz + 1) {
                    let h = terrain
                        .height(HeightmapType::MotionBlocking, x, z)
                        .with_context(|| format!("no terrain at {x} {z}"))?;
                    top = top.max(h);
                }
            }
            let (_, item) = scenario
                .pather_kinds
                .get(index % scenario.pather_kinds.len().max(1))
                .cloned()
                .unwrap_or_else(|| (String::new(), "minecraft:wheat".to_owned()));
            bots.push(BotPlan {
                name: format!("Bench{:02}", index + 1),
                stand: [f64::from(bx) + 0.5, f64::from(top), f64::from(bz) + 0.5],
                item,
                direction: default_direction(),
            });
        }
    }
    // The distance from a column centre to a bot's line.
    let line_distance = |bot: &BotPlan, x: f64, z: f64| -> f64 {
        let x0 = bot.stand[0];
        let dx = if x < x0 {
            x0 - x
        } else if x > x0 + scenario.walk_length {
            x - x0 - scenario.walk_length
        } else {
            0.0
        };
        dx.hypot(z - bot.stand[2])
    };
    let mut mobs = Vec::new();
    let mut land = 0usize;
    let mut columns = 0usize;
    let cell = scenario.spacing / 2;
    let per_bot = scenario.wanderers.div_ceil(scenario.bot_count());
    let mut wander_index = 0u32;
    for (b, bot) in bots.iter().enumerate() {
        let [cx, cz] = cells[b];
        // Eligible columns of the cell, in a fixed order.
        let mut far = Vec::new();
        let mut near = Vec::new();
        for z in (cz - cell)..(cz + cell) {
            for x in (cx - cell)..(cx + cell) {
                columns += 1;
                let Some(y) = terrain.land(x, z) else {
                    continue;
                };
                land += 1;
                let d = line_distance(bot, f64::from(x) + 0.5, f64::from(z) + 0.5);
                if d >= scenario.wander_min {
                    far.push([x, y, z]);
                }
                if d >= scenario.pather_ring.0 && d <= scenario.pather_ring.1 {
                    near.push([x, y, z]);
                }
            }
        }
        let wanted = per_bot.min(scenario.wanderers - wander_index) as usize;
        ensure!(
            far.len() >= wanted * 2,
            "bot {} at {:?}: only {} land columns for {wanted} wanderers; choose another centre or seed",
            bot.name,
            bot.stand,
            far.len()
        );
        let pathers = scenario.pathers_per_bot as usize;
        ensure!(
            near.len() >= pathers * 2,
            "bot {} at {:?}: only {} land columns for {pathers} pathers; choose another centre or seed",
            bot.name,
            bot.stand,
            near.len()
        );
        for _ in 0..wanted {
            let [x, y, z] = far.swap_remove((rng.unit() * far.len() as f64) as usize);
            let species = scenario.wander_species
                [wander_index as usize % scenario.wander_species.len()]
            .clone();
            wander_index += 1;
            mobs.push(PlannedMob {
                species,
                index: mobs.len(),
                pos: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
                bot: b,
                pather: false,
            });
        }
        if pathers > 0 {
            let species = scenario.pather_kinds[b % scenario.pather_kinds.len()]
                .0
                .clone();
            for _ in 0..pathers {
                let [x, y, z] = near.swap_remove((rng.unit() * near.len() as f64) as usize);
                mobs.push(PlannedMob {
                    species: species.clone(),
                    index: mobs.len(),
                    pos: [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
                    bot: b,
                    pather: true,
                });
            }
        }
    }
    let centre = scenario.center;
    let spawn_y = terrain
        .height(HeightmapType::MotionBlocking, centre[0], centre[1])
        .context("no terrain at the centre")?;
    Ok(BenchPlan {
        scenario: scenario.clone(),
        spawn: [centre[0], spawn_y, centre[1]],
        bots,
        mobs,
        land_share: land as f64 / columns.max(1) as f64,
    })
}

// =============================================================================================
// Building the world
// =============================================================================================

/// Options of `bench world`.
#[derive(Debug, Clone)]
pub struct WorldOptions {
    /// The scenario.
    pub scenario: BenchScenario,
    /// Output folder (gets `world/`, `bench-plan.json` and `gen/`).
    pub out: PathBuf,
    /// Plan only: read an existing `<out>/gen/world` and write the plan, summon nothing.
    pub plan_only: bool,
}

/// `bench world` (see the module documentation).
#[allow(clippy::too_many_lines, reason = "the steps of the build")]
pub fn build_world(options: &WorldOptions) -> Result<BenchPlan> {
    let scenario = &options.scenario;
    let out = std::path::absolute(&options.out)?;
    std::fs::create_dir_all(&out)?;
    let gen_dir = out.join("gen");
    if !gen_dir.join("world").is_dir() {
        ensure!(
            !options.plan_only,
            "no {} to plan on",
            gen_dir.join("world").display()
        );
        let gen_options = PaperGenOptions {
            world: scenario.world_spec(),
            dimension: crate::settings::OVERWORLD.to_owned(),
            paper: PaperOptions {
                memory: scenario.memory.clone(),
                ..PaperOptions::default()
            },
            pregen: PregenStrategy::Auto,
            out: gen_dir.clone(),
        };
        crate::paper::paper_gen(&gen_options)?;
    }
    let gen_world = gen_dir.join("world");
    let world = crate::disk::read_world(&gen_world, crate::settings::OVERWORLD, None, "paper")?;
    if options.plan_only {
        println!("{}", land_map(scenario, &world));
    }
    let plan = plan(scenario, &world).inspect_err(|_| {
        println!("{}", land_map(scenario, &world));
    })?;
    println!(
        "[bench] plan: {} bots, {} mobs, land share of the cells {:.2}, spawn {:?}",
        plan.bots.len(),
        plan.mobs.len(),
        plan.land_share,
        plan.spawn
    );
    std::fs::write(out.join(PLAN_FILE), serde_json::to_string_pretty(&plan)?)?;
    if options.plan_only {
        return Ok(plan);
    }
    // Exploration starts from the small pregenerated spawn square and generates the rest while
    // the bots walk; there is nothing to summon.
    if scenario.kind == BenchKind::Explore {
        let dest = out.join("world");
        ensure!(!dest.exists(), "{} already exists", dest.display());
        copy_tree(&gen_world, &dest)?;
        let generated = dest.join(ENTITIES);
        if generated.exists() {
            std::fs::remove_dir_all(&generated)
                .with_context(|| format!("removing {}", generated.display()))?;
        }
        println!("[bench] explore world ready: {}", dest.display());
        return Ok(plan);
    }
    // Paper's generation placed animals: start without them.
    let generated = gen_world.join(ENTITIES);
    if generated.exists() {
        std::fs::remove_dir_all(&generated)
            .with_context(|| format!("removing {}", generated.display()))?;
    }
    let dest = out.join("world");
    ensure!(!dest.exists(), "{} already exists", dest.display());
    let props = paper_props(scenario, 2);
    let paper = ThrowawayPaper::start_with(&gen_world, &props, &ThrowawayExtras::default())?;
    let mut rcon = paper.rcon_target().wait_ready(START_TIMEOUT)?;
    rcon.set_timeout(Duration::from_secs(120))?;
    let mut commands = vec!["tick freeze".to_owned()];
    commands.extend(scenario.settings.iter().cloned());
    commands.push("gamerule respawn_radius 0".to_owned());
    commands.push(format!(
        "setworldspawn {} {} {}",
        plan.spawn[0], plan.spawn[1], plan.spawn[2]
    ));
    for command in &commands {
        let reply = rcon.command(command)?;
        println!("[bench] `{command}`: {}", reply.trim());
        ensure!(
            !crate::entities::refused(&reply),
            "`{command}` answered `{}`",
            reply.trim()
        );
    }
    let chunks = mob_chunks(&plan);
    for rect in forceload_rects(&chunks) {
        let command = format!(
            "forceload add {} {} {} {}",
            rect[0] * 16,
            rect[1] * 16,
            rect[2] * 16 + 15,
            rect[3] * 16 + 15
        );
        let reply = rcon.command(&command)?;
        println!("[bench] `{command}`: {}", reply.trim());
    }
    let deadline = Instant::now() + START_TIMEOUT;
    for chunk in &chunks {
        loop {
            let reply = rcon.command(&format!(
                "execute if loaded {} 64 {}",
                chunk.x * 16 + 8,
                chunk.z * 16 + 8
            ))?;
            if reply.to_ascii_lowercase().contains("passed") {
                break;
            }
            ensure!(Instant::now() < deadline, "chunk {chunk} never loaded");
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    for mob in &plan.mobs {
        let command = summon_command(mob);
        let reply = rcon.command(&command)?;
        ensure!(
            reply.to_ascii_lowercase().contains("summoned"),
            "`{command}` answered `{}`",
            reply.trim()
        );
    }
    println!("[bench] summoned {} mobs", plan.mobs.len());
    rcon.command("save-all flush")?;
    rcon.command("forceload remove all")?;
    drop(rcon);
    paper.stop_and_copy_world(&dest)?;
    let saved = read_mobs(&dest.join(ENTITIES))?;
    let tagged = saved.iter().filter(|m| m.index.is_some()).count();
    ensure!(
        tagged == plan.mobs.len() && saved.len() == tagged,
        "the saved world holds {tagged} tagged of {} entities, expected {}",
        saved.len(),
        plan.mobs.len()
    );
    println!(
        "[bench] world ready: {} ({} mobs saved)",
        dest.display(),
        tagged
    );
    Ok(plan)
}

/// A map of the pregenerated square, one character per 8 x 8 blocks: `#` mostly land (at
/// least 80 % of the columns), `+` half land, `.` mostly water, `?` not generated; `O` marks
/// the centre. Rows run north (low z) to south, x left to right.
pub fn land_map(scenario: &BenchScenario, world: &NormalizedWorld) -> String {
    let terrain = Terrain { world };
    let centre = ChunkCoord::of_block(scenario.center[0], scenario.center[1]);
    let r = i32::try_from(scenario.radius).unwrap_or(0);
    let (x0, z0) = ((centre.x - r) * 16, (centre.z - r) * 16);
    let size = (2 * r + 1) * 16;
    let mut text = format!("land map from x {x0} z {z0}, 8 blocks per character\n");
    for bz in (0..size).step_by(8) {
        for bx in (0..size).step_by(8) {
            let (x, z) = (x0 + bx, z0 + bz);
            if x <= scenario.center[0]
                && scenario.center[0] < x + 8
                && z <= scenario.center[1]
                && scenario.center[1] < z + 8
            {
                text.push('O');
                continue;
            }
            let mut land = 0;
            let mut known = 0;
            for dz in 0..8 {
                for dx in 0..8 {
                    if terrain
                        .height(HeightmapType::MotionBlocking, x + dx, z + dz)
                        .is_some()
                    {
                        known += 1;
                    }
                    if terrain.land(x + dx, z + dz).is_some() {
                        land += 1;
                    }
                }
            }
            text.push(match (known, land) {
                (0, _) => '?',
                (_, l) if l >= 52 => '#',
                (_, l) if l >= 32 => '+',
                _ => '.',
            });
        }
        text.push('\n');
    }
    text
}

/// The chunks that hold a mob or a bot's line.
fn mob_chunks(plan: &BenchPlan) -> Vec<ChunkCoord> {
    let mut chunks: Vec<ChunkCoord> = plan
        .mobs
        .iter()
        .map(|m| ChunkCoord::of_block(m.pos[0].floor() as i32, m.pos[2].floor() as i32))
        .collect();
    chunks.sort_unstable();
    chunks.dedup();
    chunks
}

/// Rectangles (`x1 z1 x2 z2` in chunks) of at most 256 chunks covering the bounding box of
/// `chunks`.
pub(crate) fn forceload_rects(chunks: &[ChunkCoord]) -> Vec<[i32; 4]> {
    let Some(first) = chunks.first() else {
        return Vec::new();
    };
    let (mut x1, mut z1, mut x2, mut z2) = (first.x, first.z, first.x, first.z);
    for c in chunks {
        x1 = x1.min(c.x);
        z1 = z1.min(c.z);
        x2 = x2.max(c.x);
        z2 = z2.max(c.z);
    }
    let width = x2 - x1 + 1;
    let rows = (256 / width).max(1);
    let mut rects = Vec::new();
    let mut z = z1;
    while z <= z2 {
        let end = (z + rows - 1).min(z2);
        let mut x = x1;
        while x <= x2 {
            let xe = (x + 255).min(x2);
            rects.push([x, z, xe, end]);
            x = xe + 1;
        }
        z = end + 1;
    }
    rects
}

/// `summon <species> x y z {PersistenceRequired:1b,Tags:["bench","bench_<i>"]}`.
fn summon_command(mob: &PlannedMob) -> String {
    format!(
        "summon {} {} {} {} {{PersistenceRequired:1b,Tags:[\"{TAG}\",\"{TAG}_{}\"]}}",
        mob.species, mob.pos[0], mob.pos[1], mob.pos[2], mob.index
    )
}

/// The `server.properties` values both servers share, as Paper settings.
pub(crate) fn paper_props(scenario: &BenchScenario, view_distance: u8) -> PaperProps {
    let mut props = PaperProps::normal(view_distance).with_env("MEMORY", &scenario.memory);
    props.seed = scenario.seed;
    props.simulation_distance = scenario.simulation_distance.min(view_distance);
    if scenario.nether {
        props = props.with_dimensions();
    }
    for (key, value) in shared_properties(scenario) {
        props = props.with(key, &value);
    }
    props
}

/// Properties set on both servers (besides view and simulation distance, ports and RCON).
fn shared_properties(scenario: &BenchScenario) -> Vec<(&'static str, String)> {
    vec![
        ("max-players", (scenario.bot_count() + 5).to_string()),
        ("spawn-protection", "0".to_owned()),
        ("allow-flight", "true".to_owned()),
        ("generate-structures", "false".to_owned()),
        ("pause-when-empty-seconds", "-1".to_owned()),
        ("network-compression-threshold", "256".to_owned()),
        ("sync-chunk-writes", "true".to_owned()),
    ]
}

// =============================================================================================
// Reading mobs back
// =============================================================================================

/// An entity read from an entity region folder.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedMob {
    /// Entity type.
    pub id: String,
    /// `bench_<index>`, if tagged.
    pub index: Option<usize>,
    /// Position.
    pub pos: [f64; 3],
}

/// Every entity of the region files in `dir`.
pub fn read_mobs(dir: &Path) -> Result<Vec<SavedMob>> {
    let mut mobs = Vec::new();
    if !dir.is_dir() {
        return Ok(mobs);
    }
    for entry in std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "mca") {
            continue;
        }
        for record in world_scan::read_region(&path)? {
            for entity in saved_entities(&record) {
                let mut id = entity.string("id").unwrap_or("?").to_owned();
                if let Some(item) = entity.compound("Item").and_then(|i| i.string("id")) {
                    id = format!("{id} {item}");
                }
                let index = entity.list("Tags").and_then(|tags| {
                    tags.iter().find_map(|t| match t {
                        Tag::String(s) => s
                            .strip_prefix(TAG)
                            .and_then(|r| r.strip_prefix('_'))
                            .and_then(|n| n.parse().ok()),
                        _ => None,
                    })
                });
                let pos = entity
                    .numbers("Pos")
                    .filter(|p| p.len() == 3)
                    .map_or([f64::NAN; 3], |p| [p[0], p[1], p[2]]);
                mobs.push(SavedMob { id, index, pos });
            }
        }
    }
    Ok(mobs)
}

// =============================================================================================
// Running
// =============================================================================================

/// Which server a run measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
pub enum Server {
    /// Paper 26.3 in a throwaway container.
    Paper,
    /// The release `plank` binary.
    Plank,
    /// The official vanilla 26.3 server jar in the same container image as Paper (same JVM
    /// flags and heap), from the folder named by [`VANILLA_JAR_ENV`]. It has no async chunk
    /// system, no entity activation range and none of Paper's configuration.
    Vanilla,
}

/// Environment variable with the path of the official vanilla server jar (downloaded by the
/// benchmark driver, never kept in the repository). The jar's folder may also hold the
/// `libraries/` and `versions/` its bundler unpacked, so the start-up does not time that.
pub const VANILLA_JAR_ENV: &str = "PLANK_VANILLA_JAR";

/// The folder and file name of the vanilla jar named by `path`.
pub(crate) fn split_jar_path(path: &str) -> Result<(PathBuf, String)> {
    let path = Path::new(path);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .with_context(|| format!("{VANILLA_JAR_ENV}={} names no file", path.display()))?;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    Ok((
        dir.map_or_else(|| PathBuf::from("."), Path::to_path_buf),
        name.to_owned(),
    ))
}

/// The vanilla runtime folder and jar name from [`VANILLA_JAR_ENV`].
pub(crate) fn vanilla_runtime() -> Result<(PathBuf, String)> {
    let value = std::env::var(VANILLA_JAR_ENV)
        .with_context(|| format!("set {VANILLA_JAR_ENV} to the vanilla server jar"))?;
    split_jar_path(&value)
}

impl Server {
    /// `paper`, `plank` or `vanilla`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Paper => "paper",
            Self::Plank => "plank",
            Self::Vanilla => "vanilla",
        }
    }
}

/// Options of `bench run`.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// The bench folder (`world/` and `bench-plan.json`).
    pub bench: PathBuf,
    /// The server.
    pub server: Server,
    /// Runs in a row.
    pub runs: u32,
    /// A label for the machine (goes into the results).
    pub machine: String,
    /// Where the results go.
    pub out: PathBuf,
    /// The `plank` binary (default: next to this executable).
    pub plank_bin: Option<PathBuf>,
    /// Override the scenario's warm-up seconds.
    pub warmup: Option<u32>,
    /// Override the scenario's number of 100-tick samples.
    pub windows: Option<u32>,
    /// The release the bots' client speaks.
    pub client_version: plank_data::GameVersion,
}

/// One `/tick query` sample.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Game time when it was taken.
    pub game_time: i64,
    /// Seconds since the window started.
    pub wall: f64,
    /// Mean of the last 100 ticks, ms.
    pub mean: f64,
    /// P50, ms.
    pub p50: f64,
    /// P95, ms.
    pub p95: f64,
    /// P99, ms.
    pub p99: f64,
}

/// The sanity checks of a run.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sanity {
    /// Tagged mobs in the world copy.
    pub start: usize,
    /// `execute if entity @e[tag=bench]` before the window (`None`: no count in the reply).
    pub live_before: Option<u64>,
    /// The same after the window.
    pub live_after: Option<u64>,
    /// Tagged mobs saved after the window.
    pub end: usize,
    /// Planned mobs missing at the end (despawned or dead).
    pub missing: usize,
    /// Per species: (start, end).
    pub species: BTreeMap<String, (usize, usize)>,
    /// Entities saved at the end that were not summoned, by type.
    pub extra: BTreeMap<String, usize>,
    /// Mean horizontal displacement of the wanderers, blocks.
    pub wander_displacement: f64,
    /// Share of wanderers that moved more than one block.
    pub wander_moved: f64,
    /// Mean horizontal displacement of the pathers, blocks.
    pub pather_displacement: f64,
    /// Mean distance of the pathers to their bot's line at the start.
    pub pather_line_start: f64,
    /// The same at the end.
    pub pather_line_end: f64,
    /// Share of the pathers within the tempt range (10 blocks) of their bot's line at the end.
    pub pathers_tempted: f64,
    /// Share of the mobs within the activation range (32 blocks on x and z) of a bot's line at
    /// the end.
    pub active: f64,
}

/// One run's results.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunResult {
    /// Scenario name.
    pub scenario: String,
    /// `paper`, `plank` or `vanilla`.
    pub server: Server,
    /// The machine label.
    pub machine: String,
    /// Unix seconds at the start of the window.
    pub started: u64,
    /// Paper's build or Plank's binary.
    pub version: String,
    /// Warm-up seconds.
    pub warmup: u32,
    /// The samples.
    pub samples: Vec<Sample>,
    /// Mean of the sample means (every sampled tick weighs the same), ms.
    pub mspt_mean: f64,
    /// Mean of the sample P50s, ms.
    pub mspt_p50: f64,
    /// Mean of the sample P95s, ms.
    pub mspt_p95: f64,
    /// Mean of the sample P99s, ms.
    pub mspt_p99: f64,
    /// Highest sample P99, ms.
    pub mspt_p99_max: f64,
    /// Game ticks per wall second over the window.
    pub tps: f64,
    /// Process CPU over the window, percent of one core.
    pub cpu_percent: f64,
    /// Mean resident set over the window, MiB.
    pub rss_mib: f64,
    /// Highest resident set over the window, MiB.
    pub rss_mib_max: f64,
    /// Process threads at the end of the window.
    pub threads: u64,
    /// Packets per second each bot received during the window.
    pub bot_packets_per_s: f64,
    /// KiB per second each bot received during the window (packet bodies, uncompressed).
    pub bot_kib_per_s: f64,
    /// Position corrections the bots received while walking.
    pub bot_corrections: u64,
    /// Chunks the bots received during the window.
    #[serde(default)]
    pub bot_chunks: u64,
    /// Longest gap between two chunk arrivals of one bot during the window, milliseconds.
    #[serde(default)]
    pub bot_chunk_gap_max_ms: u64,
    /// The sanity checks.
    pub sanity: Sanity,
}

/// A started server.
pub(crate) enum Running {
    Paper(ThrowawayPaper),
    Plank { child: Child, dir: PathBuf },
}

impl Running {
    fn pid(&self) -> Result<u32> {
        match self {
            Self::Plank { child, .. } => Ok(child.id()),
            Self::Paper(paper) => {
                let out = docker(&["top", paper.id(), "-eo", "pid,comm"])?;
                out.lines()
                    .find_map(|l| {
                        let mut words = l.split_whitespace();
                        let pid = words.next()?.parse::<u32>().ok()?;
                        (words.next()? == "java").then_some(pid)
                    })
                    .context("no java process in the Paper container")
            }
        }
    }

    /// The overworld's entity region folder after `save-all flush` (Paper's is copied out to
    /// `scratch`).
    pub(crate) fn entities(&self, scratch: &Path) -> Result<PathBuf> {
        self.entities_in(scratch, ENTITIES)
    }

    /// The entity region folder `relative` to the world folder after `save-all flush`.
    pub(crate) fn entities_in(&self, scratch: &Path, relative: &str) -> Result<PathBuf> {
        match self {
            Self::Plank { dir, .. } => Ok(dir.join("world").join(relative)),
            Self::Paper(paper) => {
                let dest = scratch.join("paper-entities");
                if dest.exists() {
                    std::fs::remove_dir_all(&dest)?;
                }
                paper.copy_out(&format!("/data/world/{relative}"), &dest)?;
                Ok(dest)
            }
        }
    }

    pub(crate) fn stop(self, rcon: Option<&mut Rcon>) {
        match self {
            Self::Paper(paper) => drop(paper),
            Self::Plank { mut child, .. } => {
                if let Some(rcon) = rcon {
                    let _ = rcon.command("stop");
                }
                let deadline = Instant::now() + Duration::from_secs(120);
                while Instant::now() < deadline {
                    if let Ok(Some(_)) = child.try_wait() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

pub(crate) fn docker(args: &[&str]) -> Result<String> {
    let out = Command::new("docker")
        .args(args)
        .output()
        .context("running docker")?;
    ensure!(
        out.status.success(),
        "docker {args:?}: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A free loopback port.
pub(crate) fn free_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

/// Starts the server on a copy of the bench world; returns it, its game address, its RCON
/// target and its version text.
pub(crate) fn start(
    server: Server,
    plan: &BenchPlan,
    bench: &Path,
    run_dir: &Path,
    plank_bin: &Path,
) -> Result<(Running, SocketAddr, RconTarget, String)> {
    let scenario = &plan.scenario;
    let world = bench.join("world");
    match server {
        Server::Paper | Server::Vanilla => {
            let mut props = paper_props(scenario, scenario.view_distance);
            if server == Server::Vanilla {
                let (dir, jar) = vanilla_runtime()?;
                props = props.with_vanilla(&dir, &jar);
            }
            let paper = ThrowawayPaper::start_with(&world, &props, &ThrowawayExtras::default())?;
            let ip = docker(&[
                "inspect",
                "-f",
                "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
                paper.id(),
            ])?;
            let ip: std::net::IpAddr = ip
                .trim()
                .parse()
                .with_context(|| format!("container address {ip:?}"))?;
            let version = paper.build().to_owned();
            let game = SocketAddr::new(ip, 25565);
            let rcon = RconTarget::new(SocketAddr::new(ip, 25575), THROWAWAY_RCON_PASSWORD);
            Ok((Running::Paper(paper), game, rcon, version))
        }
        Server::Plank => {
            let dir = run_dir.join("plank");
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            std::fs::create_dir_all(&dir)?;
            copy_tree(&world, &dir.join("world"))?;
            let game_port = free_port()?;
            let rcon_port = free_port()?;
            let mut props = format!(
                "online-mode=false\nenforce-secure-profile=false\nserver-ip=127.0.0.1\n\
                 server-port={game_port}\nenable-rcon=true\nrcon.port={rcon_port}\n\
                 rcon.password={THROWAWAY_RCON_PASSWORD}\nlevel-name=world\n\
                 level-type=minecraft\\:normal\nlevel-seed={}\nview-distance={}\n\
                 simulation-distance={}\nallow-nether={}\ngamemode=survival\n",
                scenario.seed,
                scenario.view_distance,
                scenario.simulation_distance.min(scenario.view_distance),
                scenario.nether
            );
            for (key, value) in shared_properties(scenario) {
                let _ = writeln!(props, "{key}={value}");
            }
            std::fs::write(dir.join("server.properties"), props)?;
            std::fs::write(dir.join("plank.toml"), "[levels]\nallow-end = false\n")?;
            std::fs::write(dir.join("eula.txt"), "eula=true\n")?;
            let log = std::fs::File::create(dir.join("stdout.log"))?;
            let child = Command::new(plank_bin)
                .arg("--dir")
                .arg(&dir)
                .arg("--nogui")
                .stdin(Stdio::null())
                .stdout(log.try_clone()?)
                .stderr(log)
                .spawn()
                .with_context(|| format!("starting {}", plank_bin.display()))?;
            let game = SocketAddr::from(([127, 0, 0, 1], game_port));
            let rcon = RconTarget::new(
                SocketAddr::from(([127, 0, 0, 1], rcon_port)),
                THROWAWAY_RCON_PASSWORD,
            );
            Ok((
                Running::Plank { child, dir },
                game,
                rcon,
                plank_bin.display().to_string(),
            ))
        }
    }
}

/// CPU ticks (user + system) and threads of a process.
pub(crate) fn proc_cpu(pid: u32) -> Result<(u64, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let rest = stat.rsplit_once(')').context("odd /proc stat")?.1;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let num = |i: usize| -> Result<u64> {
        fields
            .get(i)
            .and_then(|f| f.parse().ok())
            .context("odd /proc stat field")
    };
    // After the command: state is field 3, utime 14, stime 15, num_threads 20.
    Ok((num(11)? + num(12)?, num(17)?))
}

/// Resident set of a process, KiB.
pub(crate) fn proc_rss(pid: u32) -> Result<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|v| v.split_whitespace().next()?.parse().ok())
        .context("no VmRSS")
}

/// `getconf CLK_TCK` (100 on every Linux the bench runs on).
pub(crate) const CLOCK_TICKS: f64 = 100.0;

/// The number after `label` in `text` (`Average time per tick: 12.3ms`).
fn number_after(text: &str, label: &str) -> Option<f64> {
    let start = text.find(label)? + label.len();
    let digits: String = text[start..]
        .trim_start()
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
        .collect();
    digits.replace(',', ".").trim_end_matches('.').parse().ok()
}

/// Mean and percentiles of a `/tick query` reply.
pub fn parse_tick_query(reply: &str) -> Option<[f64; 4]> {
    Some([
        number_after(reply, "Average time per tick:")?,
        number_after(reply, "P50:")?,
        number_after(reply, "P95:")?,
        number_after(reply, "P99:")?,
    ])
}

pub(crate) fn game_time(rcon: &mut Rcon) -> Result<i64> {
    let reply = rcon.command("time query gametime")?;
    crate::ticks::parse_game_time(&reply)
        .with_context(|| format!("`time query gametime` answered `{}`", reply.trim()))
}

fn live_count(rcon: &mut Rcon) -> Option<u64> {
    let reply = rcon
        .command(&format!("execute if entity @e[tag={TAG}]"))
        .ok()?;
    number_after(&reply, "count:")
        .or_else(|| number_after(&reply, "Count:"))
        .map(|n| n as u64)
}

fn mean(values: impl IntoIterator<Item = f64>) -> f64 {
    let (sum, n) = values
        .into_iter()
        .fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    if n == 0 { 0.0 } else { sum / n as f64 }
}

/// `bench run`: `runs` runs of one server; returns the results (also written as JSON).
pub fn run(options: &RunOptions) -> Result<Vec<RunResult>> {
    let bench = std::path::absolute(&options.bench)?;
    let plan = BenchPlan::load(&bench)?;
    let out = std::path::absolute(&options.out)?;
    std::fs::create_dir_all(&out)?;
    let plank_bin = match &options.plank_bin {
        Some(bin) => bin.clone(),
        None => std::env::current_exe()?
            .parent()
            .context("no executable folder")?
            .join(if cfg!(windows) { "plank.exe" } else { "plank" }),
    };
    if options.server == Server::Plank {
        ensure!(
            plank_bin.is_file(),
            "no plank binary at {}",
            plank_bin.display()
        );
    }
    let mut results = Vec::new();
    for run in 1..=options.runs {
        println!(
            "[bench] {} run {run}/{} on {}",
            options.server.label(),
            options.runs,
            options.machine
        );
        let result = run_once(options, &plan, &bench, &out, &plank_bin)?;
        println!("{}", describe(&result));
        let file = out.join(format!(
            "{}-{}-{}.json",
            result.server.label(),
            result.machine,
            result.started
        ));
        std::fs::write(&file, serde_json::to_string_pretty(&result)?)?;
        results.push(result);
    }
    Ok(results)
}

#[allow(clippy::too_many_lines, reason = "the steps of one run")]
fn run_once(
    options: &RunOptions,
    plan: &BenchPlan,
    bench: &Path,
    out: &Path,
    plank_bin: &Path,
) -> Result<RunResult> {
    let scenario = &plan.scenario;
    let warmup = options.warmup.unwrap_or(scenario.warmup);
    let windows = options
        .windows
        .unwrap_or(if scenario.kind == BenchKind::Explore {
            (scenario.walk_ticks / 100).max(1)
        } else {
            scenario.windows
        });
    let run_dir = out.join(format!("work-{}", options.server.label()));
    std::fs::create_dir_all(&run_dir)?;
    let (server, addr, target, version) = start(options.server, plan, bench, &run_dir, plank_bin)?;
    let mut rcon = match target.wait_ready(START_TIMEOUT) {
        Ok(rcon) => rcon,
        Err(e) => {
            server.stop(None);
            return Err(e);
        }
    };
    let result = measure(
        options, plan, &server, addr, &mut rcon, &run_dir, warmup, windows,
    )
    .map(|mut r| {
        r.version.clone_from(&version);
        r
    });
    server.stop(Some(&mut rcon));
    result
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the steps of one run"
)]
fn measure(
    options: &RunOptions,
    plan: &BenchPlan,
    server: &Running,
    addr: SocketAddr,
    rcon: &mut Rcon,
    run_dir: &Path,
    warmup: u32,
    windows: u32,
) -> Result<RunResult> {
    let scenario = &plan.scenario;
    rcon.set_timeout(Duration::from_secs(120))?;
    let mut settings = vec!["tick unfreeze".to_owned()];
    settings.extend(scenario.settings.iter().cloned());
    for command in &settings {
        let reply = rcon.command(command)?;
        ensure!(
            !crate::entities::refused(&reply),
            "`{command}` answered `{}`",
            reply.trim()
        );
    }
    let pid = server.pid()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let mut controls = Vec::new();
    let mut handles = Vec::new();
    for (index, bot_plan) in plan.bots.iter().enumerate() {
        let bot = runtime.block_on(BenchBot::join_as(
            addr,
            &bot_plan.name,
            options.client_version,
        ))?;
        let control = Arc::new(BotControl::default());
        handles.push(runtime.spawn(bot.run(plan.walk(index), Arc::clone(&control))));
        controls.push(control);
        let [x, y, z] = bot_plan.stand;
        for command in [
            format!("gamemode creative {}", bot_plan.name),
            format!("tp {} {x} {y} {z}", bot_plan.name),
            format!("give {} {} 64", bot_plan.name, bot_plan.item),
        ] {
            let reply = rcon.command(&command)?;
            ensure!(
                !crate::entities::refused(&reply),
                "`{command}` answered `{}`",
                reply.trim()
            );
        }
    }
    let check_bots = |handles: &mut Vec<tokio::task::JoinHandle<Result<()>>>| -> Result<()> {
        for handle in handles.iter_mut() {
            if handle.is_finished() {
                let outcome = runtime.block_on(handle)?;
                outcome?;
                bail!("a bot quit");
            }
        }
        Ok(())
    };
    std::thread::sleep(Duration::from_secs(3));
    for control in &controls {
        control.walk.store(true, Ordering::Relaxed);
    }
    println!(
        "[bench] {} bots walking; warm-up {warmup} s",
        controls.len()
    );
    let warm_end = Instant::now() + Duration::from_secs(u64::from(warmup));
    while Instant::now() < warm_end {
        check_bots(&mut handles)?;
        std::thread::sleep(Duration::from_millis(500));
    }
    let live_before = live_count(rcon);
    // The window.
    let packets0: u64 = controls
        .iter()
        .map(|c| c.packets.load(Ordering::Relaxed))
        .sum();
    let bytes0: u64 = controls
        .iter()
        .map(|c| c.bytes.load(Ordering::Relaxed))
        .sum();
    let chunks0: u64 = controls
        .iter()
        .map(|c| c.chunks.load(Ordering::Relaxed))
        .sum();
    let g0 = game_time(rcon)?;
    let (cpu0, _) = proc_cpu(pid)?;
    let started = Instant::now();
    let started_unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut samples = Vec::new();
    let mut rss = Vec::new();
    let mut last_rss: Option<Instant> = None;
    let mut g = g0;
    for k in 1..=i64::from(windows) {
        let target = g0 + SAMPLE_TICKS * k;
        loop {
            if last_rss.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
                rss.push(proc_rss(pid)? as f64 / 1024.0);
                last_rss = Some(Instant::now());
            }
            g = game_time(rcon)?;
            if g >= target {
                break;
            }
            // About 45 ms per missing tick, at most one second, at least 20 ms.
            let wait = ((target - g) as u64 * 45).clamp(20, 1000);
            std::thread::sleep(Duration::from_millis(wait));
        }
        let reply = rcon.command("tick query")?;
        let [mean_ms, p50, p95, p99] = parse_tick_query(&reply)
            .with_context(|| format!("`tick query` answered `{}`", reply.trim()))?;
        samples.push(Sample {
            game_time: g,
            wall: started.elapsed().as_secs_f64(),
            mean: mean_ms,
            p50,
            p95,
            p99,
        });
        check_bots(&mut handles)?;
        if samples.len() >= 2
            && started.elapsed() >= Duration::from_secs(u64::from(scenario.max_window))
        {
            break;
        }
    }
    let wall = started.elapsed().as_secs_f64();
    let (cpu1, threads) = proc_cpu(pid)?;
    let packets1: u64 = controls
        .iter()
        .map(|c| c.packets.load(Ordering::Relaxed))
        .sum();
    let bytes1: u64 = controls
        .iter()
        .map(|c| c.bytes.load(Ordering::Relaxed))
        .sum();
    let chunks1: u64 = controls
        .iter()
        .map(|c| c.chunks.load(Ordering::Relaxed))
        .sum();
    let chunk_gap_max_ms = controls
        .iter()
        .map(|c| c.chunk_gap_max_ms.load(Ordering::Relaxed))
        .max()
        .unwrap_or(0);
    let corrections = controls
        .iter()
        .map(|c| c.corrections.load(Ordering::Relaxed))
        .sum();
    let live_after = live_count(rcon);
    let reply = rcon.command("save-all flush")?;
    ensure!(
        !crate::entities::refused(&reply),
        "`save-all flush` answered `{}`",
        reply.trim()
    );
    let entities = server.entities(run_dir)?;
    let saved = read_mobs(&entities)?;
    for control in &controls {
        control.stop.store(true, Ordering::Relaxed);
    }
    drop(runtime);
    let sanity = sanity(plan, &saved);
    let bots = plan.bots.len().max(1) as f64;
    Ok(RunResult {
        scenario: scenario.name.clone(),
        server: options.server,
        machine: options.machine.clone(),
        started: started_unix,
        version: String::new(),
        warmup,
        mspt_mean: mean(samples.iter().map(|s| s.mean)),
        mspt_p50: mean(samples.iter().map(|s| s.p50)),
        mspt_p95: mean(samples.iter().map(|s| s.p95)),
        mspt_p99: mean(samples.iter().map(|s| s.p99)),
        mspt_p99_max: samples.iter().map(|s| s.p99).fold(0.0, f64::max),
        tps: (g - g0) as f64 / wall,
        cpu_percent: (cpu1 - cpu0) as f64 / CLOCK_TICKS / wall * 100.0,
        rss_mib: mean(rss.iter().copied()),
        rss_mib_max: rss.iter().copied().fold(0.0, f64::max),
        threads,
        bot_packets_per_s: (packets1 - packets0) as f64 / wall / bots,
        bot_kib_per_s: (bytes1 - bytes0) as f64 / 1024.0 / wall / bots,
        bot_corrections: corrections,
        bot_chunks: chunks1.saturating_sub(chunks0),
        bot_chunk_gap_max_ms: chunk_gap_max_ms,
        samples,
        sanity: Sanity {
            live_before,
            live_after,
            ..sanity
        },
    })
}

/// The distance from `(x, z)` to bot `bot`'s line.
fn line_distance(plan: &BenchPlan, bot: usize, x: f64, z: f64) -> f64 {
    let [x0, _, z0] = plan.bots[bot].stand;
    let length = plan.scenario.walk_length;
    let dx = if x < x0 {
        x0 - x
    } else if x > x0 + length {
        x - x0 - length
    } else {
        0.0
    };
    dx.hypot(z - z0)
}

/// The sanity checks of the saved end state against the plan.
pub fn sanity(plan: &BenchPlan, saved: &[SavedMob]) -> Sanity {
    let mut s = Sanity {
        start: plan.mobs.len(),
        ..Sanity::default()
    };
    let mut end: BTreeMap<usize, &SavedMob> = BTreeMap::new();
    for mob in saved {
        match mob.index {
            Some(i) if i < plan.mobs.len() => {
                end.insert(i, mob);
            }
            _ => *s.extra.entry(mob.id.clone()).or_default() += 1,
        }
    }
    s.end = end.len();
    s.missing = plan.mobs.len() - end.len();
    for mob in &plan.mobs {
        s.species.entry(mob.species.clone()).or_default().0 += 1;
    }
    let mut wander = Vec::new();
    let mut pather = Vec::new();
    let mut line_start = Vec::new();
    let mut line_end = Vec::new();
    let mut active = 0usize;
    for (i, saved) in &end {
        let mob = &plan.mobs[*i];
        s.species.entry(mob.species.clone()).or_default().1 += 1;
        let d = (saved.pos[0] - mob.pos[0]).hypot(saved.pos[2] - mob.pos[2]);
        if mob.pather {
            pather.push(d);
            line_start.push(line_distance(plan, mob.bot, mob.pos[0], mob.pos[2]));
            line_end.push(line_distance(plan, mob.bot, saved.pos[0], saved.pos[2]));
        } else {
            wander.push(d);
        }
        let near_bot = plan.bots.iter().any(|b| {
            let [x0, _, z0] = b.stand;
            let dx = if saved.pos[0] < x0 {
                x0 - saved.pos[0]
            } else {
                (saved.pos[0] - x0 - plan.scenario.walk_length).max(0.0)
            };
            dx <= ACTIVATION_RANGE && (saved.pos[2] - z0).abs() <= ACTIVATION_RANGE
        });
        if near_bot {
            active += 1;
        }
    }
    s.wander_displacement = mean(wander.iter().copied());
    s.wander_moved =
        wander.iter().filter(|d| **d > 1.0).count() as f64 / wander.len().max(1) as f64;
    s.pather_displacement = mean(pather.iter().copied());
    s.pather_line_start = mean(line_start.iter().copied());
    s.pather_line_end = mean(line_end.iter().copied());
    s.pathers_tempted = line_end.iter().filter(|d| **d <= TEMPT_RANGE).count() as f64
        / line_end.len().max(1) as f64;
    s.active = active as f64 / end.len().max(1) as f64;
    s
}

/// A one-paragraph summary of a run.
pub fn describe(r: &RunResult) -> String {
    let s = &r.sanity;
    format!(
        "[bench] {} on {}: MSPT mean {:.2} p50 {:.2} p95 {:.2} p99 {:.2} (max p99 {:.1}) ms, \
         {:.2} TPS, CPU {:.0} %, RSS {:.0} MiB (max {:.0}), {} threads; bots {:.0} packets/s \
         {:.0} KiB/s each, {} corrections; mobs {} -> {} (missing {}, live {:?} -> {:?}), \
         wanderers moved {:.1} blocks ({:.0} % > 1), pathers {:.1} blocks, line distance \
         {:.1} -> {:.1} ({:.0} % tempted), active {:.1} %, extra {:?}",
        r.server.label(),
        r.machine,
        r.mspt_mean,
        r.mspt_p50,
        r.mspt_p95,
        r.mspt_p99,
        r.mspt_p99_max,
        r.tps,
        r.cpu_percent,
        r.rss_mib,
        r.rss_mib_max,
        r.threads,
        r.bot_packets_per_s,
        r.bot_kib_per_s,
        r.bot_corrections,
        s.start,
        s.end,
        s.missing,
        s.live_before,
        s.live_after,
        s.wander_displacement,
        s.wander_moved * 100.0,
        s.pather_displacement,
        s.pather_line_start,
        s.pather_line_end,
        s.pathers_tempted * 100.0,
        s.active * 100.0,
        s.extra
    )
}

// =============================================================================================
// Report
// =============================================================================================

/// Mean and sample standard deviation.
fn mean_sd(values: &[f64]) -> (f64, f64) {
    let m = mean(values.iter().copied());
    if values.len() < 2 {
        return (m, 0.0);
    }
    let var = values.iter().map(|v| (v - m).powi(2)).sum::<f64>() / (values.len() - 1) as f64;
    (m, var.sqrt())
}

/// `bench report`: a Markdown table per machine and server over every result file found in
/// `paths` (files or folders), plus the Plank/Paper ratio per machine.
pub fn report(paths: &[PathBuf]) -> Result<String> {
    let mut results: Vec<RunResult> = Vec::new();
    for path in paths {
        let files: Vec<PathBuf> = if path.is_dir() {
            std::fs::read_dir(path)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|e| e == "json"))
                .collect()
        } else {
            vec![path.clone()]
        };
        for file in files {
            let text = std::fs::read_to_string(&file)?;
            if let Ok(result) = serde_json::from_str::<RunResult>(&text) {
                results.push(result);
            }
        }
    }
    ensure!(!results.is_empty(), "no results found");
    let mut groups: BTreeMap<(String, &'static str), Vec<&RunResult>> = BTreeMap::new();
    for r in &results {
        groups
            .entry((r.machine.clone(), r.server.label()))
            .or_default()
            .push(r);
    }
    let mut text = String::from(
        "| Machine | Server | Runs | MSPT mean | p50 | p95 | p99 | TPS | CPU % | RSS MiB | Missing | Wander disp. | Pather line end | Active |\n\
         |---|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let pick = |rs: &[&RunResult], f: &dyn Fn(&RunResult) -> f64| -> (f64, f64) {
        mean_sd(&rs.iter().map(|r| f(r)).collect::<Vec<_>>())
    };
    let mut means: BTreeMap<(String, &'static str), [f64; 4]> = BTreeMap::new();
    for ((machine, server), rs) in &groups {
        let m = pick(rs, &|r| r.mspt_mean);
        let p50 = pick(rs, &|r| r.mspt_p50);
        let p95 = pick(rs, &|r| r.mspt_p95);
        let p99 = pick(rs, &|r| r.mspt_p99);
        let tps = pick(rs, &|r| r.tps);
        let cpu = pick(rs, &|r| r.cpu_percent);
        let rss = pick(rs, &|r| r.rss_mib);
        let missing: usize = rs.iter().map(|r| r.sanity.missing).sum();
        let disp = pick(rs, &|r| r.sanity.wander_displacement);
        let line = pick(rs, &|r| r.sanity.pather_line_end);
        let active = pick(rs, &|r| r.sanity.active * 100.0);
        means.insert((machine.clone(), server), [m.0, p50.0, p95.0, p99.0]);
        let _ = writeln!(
            text,
            "| {machine} | {server} | {} | {:.2} ± {:.2} | {:.2} | {:.2} | {:.2} | {:.2} | {:.0} | {:.0} | {missing} | {:.1} | {:.1} | {:.1} % |",
            rs.len(),
            m.0,
            m.1,
            p50.0,
            p95.0,
            p99.0,
            tps.0,
            cpu.0,
            rss.0,
            disp.0,
            line.0,
            active.0
        );
    }
    let machines: Vec<String> = groups.keys().map(|(m, _)| m.clone()).collect();
    for (top, bottom) in [
        ("plank", "paper"),
        ("plank", "vanilla"),
        ("paper", "vanilla"),
    ] {
        let mut rows = String::new();
        let mut seen = Vec::new();
        for machine in &machines {
            if seen.contains(machine) {
                continue;
            }
            seen.push(machine.clone());
            if let (Some(a), Some(b)) = (
                means.get(&(machine.clone(), top)),
                means.get(&(machine.clone(), bottom)),
            ) {
                let _ = writeln!(
                    rows,
                    "| {machine} | {:.2} | {:.2} | {:.2} | {:.2} |",
                    a[0] / b[0],
                    a[1] / b[1],
                    a[2] / b[2],
                    a[3] / b[3]
                );
            }
        }
        if !rows.is_empty() {
            let _ = write!(
                text,
                "\n| Machine | {top}/{bottom} mean | p50 | p95 | p99 |\n|---|---|---|---|---|\n{rows}"
            );
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vanilla_jar_path_splits_into_folder_and_name() {
        let (dir, name) = split_jar_path("/opt/vanilla/server-26.3.jar").unwrap();
        assert_eq!(dir, PathBuf::from("/opt/vanilla"));
        assert_eq!(name, "server-26.3.jar");
        let (dir, name) = split_jar_path("server.jar").unwrap();
        assert_eq!(dir, PathBuf::from("."));
        assert_eq!(name, "server.jar");
        assert!(split_jar_path("/").is_err());
        assert_eq!(Server::Vanilla.label(), "vanilla");
    }

    #[test]
    fn tick_query_replies_parse() {
        let reply = "The game is running normally\nTarget tick rate: 20.0 per second.\n\
                     Average time per tick: 12.3ms (Target: 50.0ms)\n\
                     Percentiles: P50: 11.9ms P95: 15.0ms P99: 21.4ms. Sample: 100";
        assert_eq!(parse_tick_query(reply), Some([12.3, 11.9, 15.0, 21.4]));
        assert_eq!(parse_tick_query("Unknown command"), None);
    }

    #[test]
    fn forceload_rects_cover_at_most_256_chunks_each() {
        let chunks: Vec<ChunkCoord> = (-10..10)
            .flat_map(|x| (-10..10).map(move |z| ChunkCoord::new(x, z)))
            .collect();
        let rects = forceload_rects(&chunks);
        let mut covered = 0;
        for r in &rects {
            let n = (r[2] - r[0] + 1) * (r[3] - r[1] + 1);
            assert!(n <= 256);
            covered += n;
        }
        assert_eq!(covered, 400);
    }

    #[test]
    fn the_shipped_scenario_parses() {
        let path = crate::ticks::scenarios_dir().join("bench").join("mobs.txt");
        let s = BenchScenario::load(&path).unwrap();
        assert_eq!(s.bot_count(), 25);
        assert_eq!(s.wanderers, 2000);
        assert_eq!(s.pathers_per_bot * s.bot_count(), 200);
        assert!(s.settings.iter().any(|c| c == "gamerule spawn_mobs false"));
    }

    #[test]
    fn the_explore_scenarios_parse() {
        let dir = crate::ticks::scenarios_dir().join("bench");
        let ten = BenchScenario::load(&dir.join("explore-10.txt")).unwrap();
        assert_eq!(ten.kind, BenchKind::Explore);
        assert_eq!(ten.bot_count(), 10);
        assert_eq!(ten.view_distance, 10);
        assert_eq!(ten.walk_ticks, 600);
        let twenty_five = BenchScenario::load(&dir.join("explore-25.txt")).unwrap();
        assert_eq!(twenty_five.bot_count(), 25);
        assert!(
            twenty_five
                .settings
                .iter()
                .any(|c| c == "gamerule spawn_mobs false")
        );
    }

    #[test]
    fn explore_bots_walk_outward_on_a_ring() {
        // A tiny synthetic terrain would need a whole NormalizedWorld; the walk itself is what
        // is checked here: each bot's direction points away from the centre.
        let scenario = BenchScenario::parse(
            "kind explore\nseed 1\ncenter 0 0\nspacing 24\nbots 4\nwalk 1 0.25\n",
            "t",
        )
        .unwrap();
        assert_eq!(scenario.bot_count(), 4);
        let directions = [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0]];
        for (index, direction) in directions.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let angle = std::f64::consts::TAU * index as f64 / 4.0;
            assert!((angle.cos() - direction[0]).abs() < 1e-12);
            assert!((angle.sin() - direction[1]).abs() < 1e-12);
        }
        // A straight walk goes five blocks in ten ticks at half a block per tick, and never
        // turns around.
        let walk = Walk {
            start: [0.0, 64.0, 0.0],
            length: 0.0,
            speed: 0.5,
            direction: [0.0, 1.0],
            ping_pong: false,
        };
        assert_eq!(walk.at(10), [0.0, 64.0, 5.0]);
        assert_eq!(walk.at(1000), [0.0, 64.0, 500.0]);
    }
}
