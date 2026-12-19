//! `worldlab spawning --scenario <file>`: the M11b natural-spawn scenarios and their statistical
//! comparators.
//!
//! Natural spawning, despawning and spawners are driven by randoms that Paper and Plank do not
//! share, so only emergent behaviour is compared, and only as distributions over many runs. Both
//! servers run on the same world: Paper generates a normal world with a fixed seed (as
//! `worldlab bench world` does), the world is prepared once by a frozen throwaway Paper, and
//! every run of either server starts on a fresh copy of it (Paper in a throwaway container, the
//! `plank` binary as a child process, with the same `server.properties` values). Runs are
//! interleaved (run 1 on Paper, run 1 on Plank, run 2 on Paper, ...) and measured at real time:
//! mobs only spawn and act in chunks a player keeps ticking.
//!
//! # The world
//!
//! 1. A fresh Paper on the scenario's seed answers `locate biome <biome>` (once per biome, in
//!    the scenario's dimension): its answer is the centre of the pregenerated square (`radius`
//!    chunks around it, structures off). With several biomes the square holds every located
//!    block and `radius` chunks around each, and stand `k` goes to the block of biome `k`.
//! 2. The terrain is read, the first stand is the nearest dry land column to the located point
//!    (preferring one of the wanted biome), the other stands follow along +x every `spacing`
//!    blocks, each on the nearest dry land.
//! 3. The entities Paper's generation placed are deleted. A frozen throwaway Paper starts on the
//!    world, applies the rules, puts the world spawn on the first stand, force-loads what the
//!    mode builds and builds it (a `despawn` run: the zombies of every band; a `spawner` run: a
//!    walled room and its spawner), saves and stops. The world and its plan (`spawning-plan.json`:
//!    stands, spawn, room) are kept in the output folder and are reused when the same folder is
//!    given again (`--world`).
//!
//! # A run
//!
//! The stands' clients join ([`plank_testkit::bench_bot`]: creative, so mobs ignore them, but
//! creative players do count for natural spawning), are teleported onto their stands, and walk
//! their line if the scenario has a `walk`. The world rules, time, weather and difficulty are
//! applied (`spawn_mobs` and `spawn_monsters` on, unless the scenario's `rule` lines say
//! otherwise; the time stands still). Every `snapshot` game seconds: `save-all flush`, then every
//! saved entity of the overworld is read (Plank's files in place, Paper's copied out): id,
//! UUID, position, `Size`, tags. `at` and `every` commands run after the snapshot whose game
//! time reached them. The run ends at `seconds` of game time.
//!
//! # Modes and metrics
//!
//! Natural spawning is judged per category, over every kind of the category: a kind Plank
//! does not simulate yet ([`SIMULATED`] lists the others) is still drawn from the spawn lists
//! on Plank but spawns nothing, so the slots and places it takes on Paper go to simulated
//! kinds on Plank (the "Kinds without a species" known difference). What spawning controls,
//! how full each cap is, where a category's mobs appear and how long they stay, is the same
//! either way; which kinds fill a category is only reported (`report.*` notes: the
//! comparison prints them, never judges them), except that the count of every simulated
//! kind is judged on its own (`census.kind.*`). Entities farther than [`RANGE`] blocks from
//! every stand are ignored (stale chunks nobody ticks).
//!
//! * `natural` (`plains_night`, `forest_day`, `slime_chunks`): per category `C` (monster,
//!   creature, ambient, `water_creature`, `water_ambient`, `underground_water_creature`,
//!   axolotls): `census.cat.C.mean` and `.end` (the category's mobs of every kind, mean over
//!   the snapshots and at the end: the cap's occupancy); reported: `report.cat_simulated.C.mean`
//!   and `.end` (its simulated kinds); per kind `K`: `census.kind.K.mean` and `.end` (judged)
//!   for a simulated kind, `report.kind.K.*` (reported only) for the others. Caps:
//!   `cap.C.over_limit` (snapshot x player pairs whose count within 128 blocks exceeds the
//!   category's cap plus [`CAP_SLACK`]: a pack may
//!   overshoot) and `report.cap.C.max_near_player`. Where mobs appear: the distribution
//!   `spawn_dist.C` (distance to the nearest player of every mob of the category at the first
//!   snapshot that shows it, so up to one snapshot of walking after it spawned) and its mean
//!   `spawn.C.mean_dist`. How long mobs live: `lifetime.C` (seconds between the first snapshot
//!   that shows a mob and the first that lacks it, vanished mobs only; time stands still, so
//!   nothing burns). Slimes: the sizes of every slime at its first snapshot (`slime.size`,
//!   `slime.size_N.share` for the sizes 0, 1 and 3) and `report.slime.in_slime_chunk.share`.
//! * `despawn`: zombies (not persistent) summoned in distance bands around the stand, a band
//!   being `name lo hi count`; the stand stays still, so a band is a distance from the player.
//!   Per band: `band.B.survivors` and `band.B.survivors@T` for every `mark T`, and the
//!   distribution `band.B.lifetime` (seconds until the first snapshot that lacks the zombie).
//!   The soft range (random despawn beyond it) and the hard range (immediate) are the
//!   difference between the bands.
//! * `spawner`: a spawner inside a closed room with a player in range. `spawner.events` (the
//!   snapshots whose count of the spawner's kind inside the room rose), `.first_event`
//!   (seconds), `.max_count`, `.final`, and the distributions `spawner.burst` (mobs per event)
//!   and `spawner.interval` (seconds between two events) with the mean `spawner.mean_interval`.
//!   The scenario clears the room every so often (`every`), so the counts do not stay at the
//!   spawner's cap.
//! * every mode: `perf.tps`, game ticks per wall-clock second.
//!
//! # Comparison
//!
//! As the mob scenarios ([`crate::mobs::compare_metrics`]): means within three pooled standard
//! deviations plus the metric's floor (`count_floor` for counts, `share_floor` for `.share`,
//! `disp_floor` for `.mean_dist`, `time_floor` for `.mean_interval` and `.first_event`),
//! Kolmogorov-Smirnov for the pooled distributions (limit plus `ks_floor`), one-sided tick
//! rate. The floors of each scenario are in its file, with the reasoning.
//!
//! # Scenario files
//!
//! Plain text, one key per line, `#` comments, in `crates/plank-worldlab/scenarios/spawning/`:
//!
//! | Key | Values | |
//! |---|---|---|
//! | `name` | free text | optional |
//! | `mode` | `natural`, `despawn`, `spawner` | required |
//! | `seed` | integer | required |
//! | `biome` | `minecraft:<biome>` | required (`locate biome`); repeated: stand `k` is located in the `k`th biome |
//! | `dimension` | `overworld`, `the_nether` | where the stands stand (`natural` only), default overworld |
//! | `radius` | chunks, 4..=64 | pregenerated square, default 16 |
//! | `view_distance`, `simulation_distance` | 3..=32 | both servers, default 10 and 8 |
//! | `memory` | `2G` | Paper's heap, default 2G |
//! | `runs`, `seconds`, `snapshot` | numbers | default 10, required, 10 |
//! | `players`, `spacing` | count (1..=8), blocks | stands along +x, default 1 and 192 |
//! | `walk` | `length speed` | each player paces a line of `length` blocks along +x |
//! | `time`, `weather`, `difficulty`, `rule` | as the mob scenarios | |
//! | `at`, `every` | `seconds command` | once, or every that many seconds |
//! | `band` | `name lo hi count` | `despawn`: a ring of `lo..hi` blocks |
//! | `entity` | `minecraft:<type>` | the zombies of `despawn`, the mob of the `spawner` |
//! | `mark` | seconds | extra `survivors@T` metric |
//! | `placement_seed` | integer | seed of the band placement |
//! | `count_floor`, `disp_floor`, `time_floor`, `share_floor`, `ks_floor`, `tps_floor` | number | tolerances |
//!
//! **Owner: M11b WL.**

// Counts of mobs and samples are far below 2^52, coordinates are small.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss
)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_nbt::Tag;
use plank_testkit::bench_bot::{BenchBot, BotControl, Walk};
use plank_testkit::paper::{ThrowawayExtras, ThrowawayPaper};
use plank_testkit::tick_cases::saved_entities;
use plank_testkit::world_scan;
use serde::{Deserialize, Serialize};

use crate::bench::{
    BenchPlan, BenchScenario, ENTITIES, Rng, Running, START_TIMEOUT, Server, Terrain,
    forceload_rects, game_time, paper_props, start,
};
use crate::entities::{RULES, ints, number, once, refused};
use crate::known::KnownDifferences;
use crate::mobs::{RunMetrics, Tolerances, compare_metrics};
use crate::model::{ChunkCoord, NormalizedWorld};
use crate::report::{NamedDiff, RunReport, StageInfo};
use crate::settings::{DiffOptions, LevelType, PaperGenOptions, PaperOptions, PregenStrategy};
use crate::shard::{self, Header, Pace, Selection, Shard};
use crate::ticks::Weather;

/// The most runs per server.
pub const MAX_RUNS: u32 = 50;
/// The most seconds of a run.
pub const MAX_SECONDS: u32 = 3600;
/// The most players of a scenario.
pub const MAX_STANDS: u32 = 8;
/// The plan file inside a world folder.
pub const PLAN_FILE: &str = "spawning-plan.json";
/// Entities farther than this from every stand are ignored, in blocks.
pub const RANGE: f64 = 160.0;
/// Paper's per-player mob cap range, in blocks.
pub const CAP_RANGE: f64 = 128.0;
/// A pack of a category may overshoot its cap by this many mobs.
pub const CAP_SLACK: usize = 4;
/// A distribution with fewer values than this on a side is not judged.
pub const MIN_SAMPLES: usize = 5;
/// The kinds Plank simulates (compared); every other kind is reported.
pub const SIMULATED: [&str; 33] = [
    "zombie",
    "husk",
    "skeleton",
    "cow",
    "chicken",
    "armadillo",
    "creeper",
    "spider",
    "cave_spider",
    "enderman",
    "slime",
    "witch",
    "pig",
    "sheep",
    "squid",
    "glow_squid",
    "cod",
    "salmon",
    "pufferfish",
    "tropical_fish",
    "bat",
    "bogged",
    "drowned",
    "zombie_villager",
    "stray",
    "parched",
    "zombified_piglin",
    "piglin",
    "hoglin",
    "ghast",
    "magma_cube",
    "strider",
    "wither_skeleton",
];

/// The scenarios shipped with the crate (`crates/plank-worldlab/scenarios/spawning/`).
pub fn scenarios_dir() -> PathBuf {
    crate::ticks::scenarios_dir().join("spawning")
}

// =============================================================================================
// Categories
// =============================================================================================

/// A mob category of the spawn cycle (`MobCategory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    /// Hostile mobs, cap 70.
    Monster,
    /// Passive land animals, cap 10.
    Creature,
    /// Bats, cap 15.
    Ambient,
    /// Squid, cap 5.
    WaterCreature,
    /// Fish, cap 20.
    WaterAmbient,
    /// Glow squid, cap 5.
    UndergroundWaterCreature,
    /// Axolotls, cap 5.
    Axolotls,
}

impl Category {
    /// Every category.
    pub const ALL: [Self; 7] = [
        Self::Monster,
        Self::Creature,
        Self::Ambient,
        Self::WaterCreature,
        Self::WaterAmbient,
        Self::UndergroundWaterCreature,
        Self::Axolotls,
    ];

    /// The name in the metrics.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Monster => "monster",
            Self::Creature => "creature",
            Self::Ambient => "ambient",
            Self::WaterCreature => "water_creature",
            Self::WaterAmbient => "water_ambient",
            Self::UndergroundWaterCreature => "underground_water_creature",
            Self::Axolotls => "axolotls",
        }
    }

    /// The category's mob cap per player (a full 17 x 17 chunk area).
    pub const fn cap(self) -> usize {
        match self {
            Self::Monster => 70,
            Self::Creature => 10,
            Self::Ambient => 15,
            Self::WaterCreature | Self::Axolotls | Self::UndergroundWaterCreature => 5,
            Self::WaterAmbient => 20,
        }
    }

    /// The spawn category of an entity type (without `minecraft:`), from the game's own entity
    /// type table, so every kind a spawn list can name is counted (`None` for misc entities
    /// and unknown ids).
    pub fn of(id: &str) -> Option<Self> {
        use plank_data::entities::MobCategory as C;
        let kind = plank_data::entities::entity_type_named(&format!("minecraft:{id}"))?;
        Some(match kind.category {
            C::Monster => Self::Monster,
            C::Creature => Self::Creature,
            C::Ambient => Self::Ambient,
            C::WaterCreature => Self::WaterCreature,
            C::WaterAmbient => Self::WaterAmbient,
            C::UndergroundWaterCreature => Self::UndergroundWaterCreature,
            C::Axolotls => Self::Axolotls,
            C::Misc | C::Unset => return None,
        })
    }
}

/// Whether natural spawning can produce the kind (without `minecraft:`): it is named by a
/// biome's spawn list or a structure's spawn override. Other mobs come from elsewhere (bees
/// leave and re-enter their hives, villagers live in villages) and Paper's caps do not count
/// them (it counts only natural and chunk-generation spawns), so the natural metrics ignore
/// them.
pub fn is_natural_kind(id: &str) -> bool {
    static KINDS: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    KINDS
        .get_or_init(|| {
            fn collect(value: &serde_json::Value, into: &mut BTreeSet<String>) {
                match value {
                    serde_json::Value::Object(map) => {
                        if let Some(serde_json::Value::String(kind)) = map.get("type")
                            && map.contains_key("weight")
                        {
                            into.insert(kind.trim_start_matches("minecraft:").to_owned());
                        }
                        map.values().for_each(|v| collect(v, into));
                    }
                    serde_json::Value::Array(items) => items.iter().for_each(|v| collect(v, into)),
                    _ => {}
                }
            }
            let mut kinds = BTreeSet::new();
            let parse = |source: &str| serde_json::from_str::<serde_json::Value>(source).ok();
            for (_, source) in
                plank_data::registry::registry_data("minecraft:worldgen/biome").unwrap_or_default()
            {
                if let Some(json) = parse(source) {
                    let lists = json
                        .get("attributes")
                        .and_then(|a| a.get("minecraft:gameplay/natural_mob_spawns"));
                    if let Some(lists) = lists {
                        collect(lists, &mut kinds);
                    }
                }
            }
            for (_, source) in plank_data::worldgen::current_tables().structures {
                if let Some(overrides) =
                    parse(source).and_then(|j| j.get("spawn_overrides").cloned())
                {
                    collect(&overrides, &mut kinds);
                }
            }
            kinds
        })
        .contains(id)
}

/// Whether Plank simulates the kind (an entity type without `minecraft:`).
pub fn is_simulated(id: &str) -> bool {
    SIMULATED.contains(&id)
}

// =============================================================================================
// Scenario files
// =============================================================================================

/// What a scenario measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Natural spawning around the players.
    Natural,
    /// Despawn rates by distance band.
    Despawn,
    /// A spawner in a closed room.
    Spawner,
}

/// A distance band of a `despawn` scenario.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Band {
    /// The band's name in the metrics.
    pub name: String,
    /// Inner radius, blocks.
    pub lo: f64,
    /// Outer radius, blocks.
    pub hi: f64,
    /// Zombies placed in it.
    pub count: u32,
}

/// A parsed spawning scenario (see the module documentation for the format).
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnScenario {
    /// Shown in the report.
    pub name: String,
    /// What it measures.
    pub mode: Mode,
    /// World seed.
    pub seed: i64,
    /// The biome the stands are located in (the first stand's, if there are `more_biomes`).
    pub biome: String,
    /// Further biomes: stand `k` is located in the `k`th biome (the first is `biome`), and
    /// every stand but the first goes to its own nearest block of its biome.
    pub more_biomes: Vec<String>,
    /// The dimension the run takes place in (`minecraft:overworld` or `minecraft:the_nether`).
    pub dimension: String,
    /// Pregenerated square, chunks around the located point.
    pub radius: u32,
    /// `view-distance`.
    pub view_distance: u8,
    /// `simulation-distance`.
    pub simulation_distance: u8,
    /// Paper's heap.
    pub memory: String,
    /// Runs per server.
    pub runs: u32,
    /// Game seconds per run.
    pub seconds: u32,
    /// Game seconds between snapshots.
    pub snapshot: u32,
    /// Players.
    pub players: u32,
    /// Blocks between two stands along +x.
    pub spacing: i32,
    /// `(length, speed)` of the walk, if any.
    pub walk: Option<(f64, f64)>,
    /// Time of day.
    pub time: i64,
    /// Weather.
    pub weather: Weather,
    /// Difficulty keyword.
    pub difficulty: String,
    /// Game rules, in file order.
    pub rules: Vec<(String, String)>,
    /// Commands once, `(seconds, command)`.
    pub at: Vec<(u32, String)>,
    /// Commands repeatedly, `(period seconds, command)`.
    pub every: Vec<(u32, String)>,
    /// Distance bands (`despawn`).
    pub bands: Vec<Band>,
    /// The zombies of `despawn`, the spawner's mob.
    pub entity: String,
    /// Extra `survivors@T` marks.
    pub marks: Vec<u32>,
    /// Seed of the band placement.
    pub placement_seed: u64,
    /// The tolerances.
    pub tolerances: Tolerances,
}

fn count(rest: &str, what: &str, line: usize, range: std::ops::RangeInclusive<u32>) -> Result<u32> {
    let value: u32 = rest
        .parse()
        .with_context(|| format!("line {line}: `{rest}` is not a number"))?;
    ensure!(
        range.contains(&value),
        "line {line}: `{what}` must be {}..={}",
        range.start(),
        range.end()
    );
    Ok(value)
}

fn label(word: &str, line: usize) -> Result<String> {
    ensure!(
        !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric()),
        "line {line}: `{word}` is not a name (letters and digits)"
    );
    Ok(word.to_owned())
}

impl SpawnScenario {
    /// Why the scenario cannot run in [`Pace::Sprint`]: the players' `walk` is paced in
    /// wall-clock time, so a sprinted game would see them walk a fraction of the line.
    #[must_use]
    pub fn sprint_blocker(&self) -> Option<&'static str> {
        self.walk
            .is_some()
            .then_some("a `walk` line paces the players in wall-clock time")
    }

    /// Reads and parses a scenario file; the name defaults to the file stem.
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading the scenario {}", path.display()))?;
        let stem = path
            .file_stem()
            .map_or_else(|| "scenario".into(), |s| s.to_string_lossy());
        Self::parse(&text, &stem).with_context(|| format!("scenario {}", path.display()))
    }

    /// Parses a scenario; `default_name` names it when the file has no `name`.
    #[allow(clippy::too_many_lines, reason = "one arm per key")]
    pub fn parse(text: &str, default_name: &str) -> Result<Self> {
        let (mut name, mut mode, mut seed, mut biome) = (None, None, None, None);
        let (mut seconds, mut weather, mut time, mut difficulty) = (None, None, None, None);
        let mut s = Self {
            name: String::new(),
            mode: Mode::Natural,
            seed: 0,
            biome: String::new(),
            more_biomes: Vec::new(),
            dimension: crate::settings::OVERWORLD.to_owned(),
            radius: 16,
            view_distance: 10,
            simulation_distance: 8,
            memory: "2G".to_owned(),
            runs: 10,
            seconds: 0,
            snapshot: 10,
            players: 1,
            spacing: 192,
            walk: None,
            time: crate::ticks::DEFAULT_TIME,
            weather: Weather::default(),
            difficulty: "normal".to_owned(),
            rules: Vec::new(),
            at: Vec::new(),
            every: Vec::new(),
            bands: Vec::new(),
            entity: "minecraft:zombie".to_owned(),
            marks: Vec::new(),
            placement_seed: 1,
            tolerances: Tolerances::default(),
        };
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
                "mode" => {
                    let value = match rest {
                        "natural" => Mode::Natural,
                        "despawn" => Mode::Despawn,
                        "spawner" => Mode::Spawner,
                        other => bail!(
                            "line {line}: `mode` is natural, despawn or spawner, not `{other}`"
                        ),
                    };
                    once(&mut mode, value, key, line)?;
                }
                "seed" => once(
                    &mut seed,
                    rest.parse::<i64>()
                        .with_context(|| format!("line {line}: `{rest}` is not a seed"))?,
                    key,
                    line,
                )?,
                "biome" => {
                    ensure!(
                        rest.starts_with("minecraft:"),
                        "line {line}: the biome is `minecraft:<name>`"
                    );
                    if biome.is_some() {
                        s.more_biomes.push(rest.to_owned());
                    } else {
                        biome = Some(rest.to_owned());
                    }
                }
                "dimension" => {
                    let Some(dimension) = crate::settings::parse_dimension(rest).filter(|d| {
                        [crate::settings::OVERWORLD, crate::settings::NETHER].contains(d)
                    }) else {
                        bail!("line {line}: `dimension` is overworld or the_nether");
                    };
                    dimension.clone_into(&mut s.dimension);
                }
                "radius" => s.radius = count(rest, key, line, 4..=64)?,
                "view_distance" => s.view_distance = count(rest, key, line, 3..=32)? as u8,
                "simulation_distance" => {
                    s.simulation_distance = count(rest, key, line, 3..=32)? as u8;
                }
                "memory" => rest.clone_into(&mut s.memory),
                "runs" => s.runs = count(rest, key, line, 1..=MAX_RUNS)?,
                "seconds" => once(
                    &mut seconds,
                    count(rest, key, line, 1..=MAX_SECONDS)?,
                    key,
                    line,
                )?,
                "snapshot" => s.snapshot = count(rest, key, line, 1..=600)?,
                "players" => s.players = count(rest, key, line, 1..=MAX_STANDS)?,
                "spacing" => s.spacing = ints::<1>(&words, key, line)?[0],
                "walk" => {
                    ensure!(words.len() == 2, "line {line}: `walk` takes length speed");
                    s.walk = Some((number(words[0], key, line)?, number(words[1], key, line)?));
                }
                "time" => {
                    let value: i64 = rest
                        .parse()
                        .with_context(|| format!("line {line}: `{rest}` is not a time"))?;
                    ensure!(
                        (0..24_000).contains(&value),
                        "line {line}: `time` must be 0..24000"
                    );
                    once(&mut time, value, key, line)?;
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
                    once(&mut weather, value, key, line)?;
                }
                "difficulty" => {
                    ensure!(
                        ["peaceful", "easy", "normal", "hard"].contains(&rest),
                        "line {line}: `difficulty` is peaceful, easy, normal or hard"
                    );
                    once(&mut difficulty, rest.to_owned(), key, line)?;
                }
                "rule" => {
                    let [rule, value] = words[..] else {
                        bail!("line {line}: `rule` takes a game rule and a value");
                    };
                    s.rules.push((rule.to_owned(), value.to_owned()));
                }
                "at" | "every" => {
                    let (when, command) =
                        rest.split_once(char::is_whitespace).with_context(|| {
                            format!("line {line}: `{key}` takes seconds and a command")
                        })?;
                    let command = command.trim().trim_start_matches('/');
                    ensure!(!command.is_empty(), "line {line}: empty `{key}` command");
                    let entry = (
                        count(when, key, line, u32::from(key == "every")..=MAX_SECONDS)?,
                        command.to_owned(),
                    );
                    if key == "at" {
                        s.at.push(entry);
                    } else {
                        s.every.push(entry);
                    }
                }
                "band" => {
                    ensure!(
                        words.len() == 4,
                        "line {line}: `band` takes name lo hi count"
                    );
                    let band = Band {
                        name: label(words[0], line)?,
                        lo: number(words[1], key, line)?,
                        hi: number(words[2], key, line)?,
                        count: count(words[3], "count", line, 1..=500)?,
                    };
                    ensure!(
                        0.0 <= band.lo && band.lo < band.hi,
                        "line {line}: a band is `lo hi` with 0 <= lo < hi"
                    );
                    ensure!(
                        !s.bands.iter().any(|b| b.name == band.name),
                        "line {line}: band `{}` given twice",
                        band.name
                    );
                    s.bands.push(band);
                }
                "entity" => {
                    ensure!(
                        rest.starts_with("minecraft:"),
                        "line {line}: the type is `minecraft:<name>`"
                    );
                    rest.clone_into(&mut s.entity);
                }
                "mark" => s.marks.push(count(rest, key, line, 1..=MAX_SECONDS)?),
                "placement_seed" => {
                    s.placement_seed = rest
                        .parse()
                        .with_context(|| format!("line {line}: `{rest}` is not a number"))?;
                }
                "count_floor" | "disp_floor" | "time_floor" | "share_floor" | "ks_floor"
                | "tps_floor" => {
                    let value = number(rest, key, line)?;
                    let t = &mut s.tolerances;
                    match key {
                        "count_floor" => t.count_floor = value,
                        "disp_floor" => t.disp_floor = value,
                        "time_floor" => t.time_floor = value,
                        "share_floor" => t.share_floor = value,
                        "ks_floor" => t.ks_floor = value,
                        _ => t.tps_floor = value,
                    }
                }
                other => bail!("line {line}: unknown key `{other}`"),
            }
        }
        s.mode = mode.context("no `mode` line")?;
        ensure!(
            s.dimension == crate::settings::OVERWORLD || s.mode == Mode::Natural,
            "only a `natural` scenario can run in the nether"
        );
        s.seed = seed.context("no `seed` line")?;
        s.biome = biome.context("no `biome` line")?;
        s.seconds = seconds.context("no `seconds` line")?;
        ensure!(
            s.more_biomes.len() < s.players as usize,
            "{} biomes for {} players: there is a `biome` line more than stands",
            s.more_biomes.len() + 1,
            s.players
        );
        s.name = name.unwrap_or_else(|| default_name.to_owned());
        s.weather = weather.unwrap_or_default();
        s.time = time.unwrap_or(crate::ticks::DEFAULT_TIME);
        if let Some(difficulty) = difficulty {
            s.difficulty = difficulty;
        }
        if s.mode == Mode::Despawn {
            ensure!(
                !s.bands.is_empty(),
                "a `despawn` scenario needs `band` lines"
            );
            ensure!(
                s.bands
                    .iter()
                    .all(|b| b.hi < f64::from(s.simulation_distance) * 16.0),
                "a band reaches beyond the simulation distance, nothing would tick there"
            );
        }
        ensure!(
            s.at.iter().all(|(t, _)| *t <= s.seconds) && s.marks.iter().all(|t| *t <= s.seconds),
            "an `at` or `mark` lies after the end of the run"
        );
        Ok(s)
    }

    /// The settings both servers get at the start of a run.
    pub fn settings_commands(&self) -> Vec<String> {
        let mut commands: Vec<String> = RULES.iter().map(|&r| r.to_owned()).collect();
        commands.push("gamerule advance_weather false".to_owned());
        commands.push("gamerule spawn_mobs true".to_owned());
        commands.push("gamerule spawn_monsters true".to_owned());
        commands.extend(
            self.rules
                .iter()
                .map(|(name, value)| format!("gamerule {name} {value}")),
        );
        commands.push(format!("weather {} 1000000", self.weather.keyword()));
        commands.push(format!("time set {}", self.time));
        commands.push(format!("difficulty {}", self.difficulty));
        commands
    }

    /// The `bench` scenario the shared server start-up and `server.properties` read.
    fn bench(&self) -> BenchScenario {
        let mut b = BenchScenario::parse(&format!("seed {}\n", self.seed), &self.name)
            .unwrap_or_else(|e| unreachable!("a seed line is a scenario: {e}"));
        b.view_distance = self.view_distance;
        b.simulation_distance = self.simulation_distance;
        b.memory.clone_from(&self.memory);
        b.radius = self.radius;
        b.nether = self.dimension == crate::settings::NETHER;
        // `max-players` is the bot count plus five.
        b.grid = 3;
        b
    }

    /// Every biome of the scenario: the first, then the `more_biomes`.
    fn biomes(&self) -> Vec<&str> {
        std::iter::once(self.biome.as_str())
            .chain(self.more_biomes.iter().map(String::as_str))
            .collect()
    }

    /// The entity region folder of the scenario's dimension, inside the world folder.
    fn entities_folder(&self) -> String {
        entities_folder(&self.dimension)
    }

    /// The commands due after the snapshot at `t` game seconds, given those already run (the
    /// `at` list index and the last `every` multiple per entry).
    fn due(&self, t: f64, at_done: &mut usize, every_done: &mut [u32]) -> Vec<String> {
        let mut commands = Vec::new();
        let mut at: Vec<&(u32, String)> = self.at.iter().collect();
        at.sort_by_key(|(when, _)| *when);
        while let Some((when, command)) = at.get(*at_done)
            && f64::from(*when) <= t
        {
            commands.push(command.clone());
            *at_done += 1;
        }
        for ((period, command), done) in self.every.iter().zip(every_done.iter_mut()) {
            let due = (t / f64::from(*period)).floor() as u32;
            if due > *done {
                commands.push(command.clone());
                *done = due;
            }
        }
        commands
    }
}

// =============================================================================================
// The world
// =============================================================================================

/// The entity region folder of a dimension, inside the world folder.
fn entities_folder(dimension: &str) -> String {
    let (namespace, path) = dimension
        .split_once(':')
        .unwrap_or(("minecraft", dimension));
    format!("dimensions/{namespace}/{path}/entities")
}

fn overworld() -> String {
    crate::settings::OVERWORLD.to_owned()
}

/// What a run needs besides the world folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpawnPlan {
    /// The scenario's name.
    pub scenario: String,
    /// The seed.
    pub seed: i64,
    /// The block `locate biome` answered.
    pub located: [i32; 2],
    /// World spawn.
    pub spawn: [i32; 3],
    /// Feet of every stand.
    pub stands: Vec<[f64; 3]>,
    /// The spawner room's interior, `[x0, y0, z0, x1, y1, z1]` (inclusive), if any.
    pub room: Option<[i32; 6]>,
    /// Share of the columns within 48 blocks of the first stand that are of the wanted biome.
    pub biome_share: f64,
    /// The dimension of the run.
    #[serde(default = "overworld")]
    pub dimension: String,
}

impl SpawnPlan {
    fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(PLAN_FILE);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}

/// The biome at a block, if the chunk is read.
fn biome_at(world: &NormalizedWorld, x: i32, y: i32, z: i32) -> Option<&str> {
    let chunk = world.chunks.get(&ChunkCoord::of_block(x, z))?;
    let section = usize::try_from((y >> 4) - chunk.min_section_y).ok()?;
    let section = chunk.sections.get(section)?;
    let cell = |v: i32| usize::try_from((v & 15) >> 2).unwrap_or_default();
    Some(
        section
            .biomes
            .get((cell(y) << 4) | (cell(z) << 2) | cell(x)),
    )
}

/// The first number triple of a `locate` reply: `... is at [x, y, z] (n blocks away)`.
pub fn parse_located(reply: &str) -> Option<[i32; 2]> {
    let inner = reply.split_once('[')?.1.split_once(']')?.0;
    let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
    if parts.len() != 3 {
        return None;
    }
    Some([parts[0].parse().ok()?, parts[2].parse().ok()?])
}

/// Asks a fresh Paper on the seed where the nearest block of each of the scenario's biomes is
/// (the first from the origin, each other from the first one's block, so the stands lie
/// close together), in the order of [`SpawnScenario::biomes`].
fn locate(scenario: &SpawnScenario, out: &Path) -> Result<Vec<[i32; 2]>> {
    let bench = scenario.bench();
    let props = paper_props(&bench, 2);
    let scratch = out.join("locate");
    let paper =
        ThrowawayPaper::start_with(&scratch.join("new"), &props, &ThrowawayExtras::default())?;
    let mut rcon = paper.rcon_target().wait_ready(START_TIMEOUT)?;
    rcon.set_timeout(Duration::from_secs(300))?;
    let mut found = Vec::new();
    for biome in scenario.biomes() {
        let command = locate_command(&scenario.dimension, biome, found.first().copied());
        let reply = rcon.command(&command)?;
        println!("[spawning] `{command}`: {}", reply.trim());
        found.push(
            parse_located(&reply)
                .with_context(|| format!("`{command}` answered `{}`", reply.trim()))?,
        );
    }
    Ok(found)
}

/// The `locate` command for a biome in a dimension, run from the origin or from `from`.
fn locate_command(dimension: &str, biome: &str, from: Option<[i32; 2]>) -> String {
    let [x, z] = from.unwrap_or([0, 0]);
    if dimension == crate::settings::OVERWORLD && from.is_none() {
        format!("locate biome {biome}")
    } else {
        format!("execute in {dimension} positioned {x} 64 {z} run locate biome {biome}")
    }
}

/// Whether a block is a floor a nether mob may stand on.
fn nether_floor(block: &str) -> bool {
    [
        "netherrack",
        "nylium",
        "soul_sand",
        "soul_soil",
        "basalt",
        "blackstone",
    ]
    .iter()
    .any(|name| block.contains(name))
}

/// The feet y of a stand in the nether at a column: the highest floor under three blocks of
/// air, below the roof.
fn nether_land(terrain: &Terrain<'_>, x: i32, z: i32) -> Option<i32> {
    let air = |y: i32| terrain.block(x, y, z).is_some_and(|b| b.ends_with("air"));
    (33..=110).rev().find(|&y| {
        terrain.block(x, y - 1, z).is_some_and(nether_floor) && air(y) && air(y + 1) && air(y + 2)
    })
}

/// The nearest dry land column to `(x, z)` within 64 blocks, preferring the wanted biome.
fn find_land(
    terrain: &Terrain<'_>,
    biome: &str,
    (x, z): (i32, i32),
    taken: &[[f64; 3]],
    nether: bool,
) -> Option<(i32, i32, i32, bool)> {
    let mut best: Option<(i32, (i32, i32, i32, bool))> = None;
    for dz in -64..=64 {
        for dx in -64..=64 {
            let (cx, cz) = (x + dx, z + dz);
            let Some(y) = (if nether {
                nether_land(terrain, cx, cz)
            } else {
                terrain.land(cx, cz)
            }) else {
                continue;
            };
            if taken
                .iter()
                .any(|t| (t[0] - f64::from(cx)).abs() < 3.0 && (t[2] - f64::from(cz)).abs() < 3.0)
            {
                continue;
            }
            let here = biome_at(terrain.world, cx, y, cz) == Some(biome);
            // Wrong biome costs 64 extra blocks of distance.
            let cost = dx * dx + dz * dz + if here { 0 } else { 64 * 64 * 4 };
            if best.is_none_or(|(c, _)| cost < c) {
                best = Some((cost, (cx, y, cz, here)));
            }
        }
    }
    best.map(|(_, found)| found)
}

/// Plans the stands and what the mode builds, and the commands that build it.
#[allow(clippy::too_many_lines, reason = "stands, then one block per mode")]
fn plan_world(
    scenario: &SpawnScenario,
    world: &NormalizedWorld,
    located: &[[i32; 2]],
) -> Result<(SpawnPlan, Vec<String>, Vec<ChunkCoord>)> {
    let terrain = Terrain { world };
    let mut stands: Vec<[f64; 3]> = Vec::new();
    let mut in_biome = true;
    let biomes = scenario.biomes();
    let nether = scenario.dimension == crate::settings::NETHER;
    for k in 0..scenario.players as usize {
        // One located block per biome: each stand goes to its own. Otherwise the stands follow
        // along +x from the located block.
        let (wanted_x, wanted_z) = if located.len() > 1 {
            (located[k][0], located[k][1])
        } else {
            (
                located[0][0] + i32::try_from(k)? * scenario.spacing,
                located[0][1],
            )
        };
        let biome = biomes.get(k).copied().unwrap_or(&scenario.biome);
        let (x, y, z, here) = find_land(&terrain, biome, (wanted_x, wanted_z), &stands, nether)
            .with_context(|| format!("no standable ground near block ({wanted_x}, {wanted_z})"))?;
        in_biome &= here;
        stands.push([f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]);
    }
    if !in_biome {
        println!(
            "[spawning] warning: a stand is not in {} (the seed's terrain around the located block is not that biome's)",
            scenario.biome
        );
    }
    let first = stands[0];
    let (fx, fz) = (first[0].floor() as i32, first[2].floor() as i32);
    let (mut inside, mut total) = (0, 0);
    for dz in (-48..=48).step_by(4) {
        for dx in (-48..=48).step_by(4) {
            if let Some(y) = terrain.height(
                crate::model::HeightmapType::MotionBlockingNoLeaves,
                fx + dx,
                fz + dz,
            ) {
                total += 1;
                inside += i32::from(
                    biome_at(world, fx + dx, y - 1, fz + dz) == Some(scenario.biome.as_str()),
                );
            }
        }
    }
    let mut commands = Vec::new();
    let mut chunks: BTreeSet<ChunkCoord> = BTreeSet::new();
    let mut room = None;
    let around = |chunks: &mut BTreeSet<ChunkCoord>, x0: i32, z0: i32, x1: i32, z1: i32| {
        for cz in (z0 >> 4)..=(z1 >> 4) {
            for cx in (x0 >> 4)..=(x1 >> 4) {
                chunks.insert(ChunkCoord::new(cx, cz));
            }
        }
    };
    match scenario.mode {
        Mode::Natural => {}
        Mode::Despawn => {
            let mut rng = Rng(scenario.placement_seed.max(1));
            for band in &scenario.bands {
                let mut placed = 0;
                let mut attempts = 0;
                while placed < band.count {
                    attempts += 1;
                    ensure!(
                        attempts <= band.count * 400,
                        "band `{}` ({}..{}) has too little dry land around the stand",
                        band.name,
                        band.lo,
                        band.hi
                    );
                    let radius = (band.lo * band.lo
                        + rng.unit() * (band.hi * band.hi - band.lo * band.lo))
                        .sqrt();
                    let angle = rng.unit() * std::f64::consts::TAU;
                    let x = (first[0] + radius * angle.cos()).floor() as i32;
                    let z = (first[2] + radius * angle.sin()).floor() as i32;
                    let Some(y) = terrain.land(x, z) else {
                        continue;
                    };
                    around(&mut chunks, x, z, x, z);
                    commands.push(format!(
                        "summon {} {x}.5 {y} {z}.5 {{Tags:[\"sp_{}_{placed}\"]}}",
                        scenario.entity, band.name
                    ));
                    placed += 1;
                }
            }
        }
        Mode::Spawner => {
            let (cx, cz) = (fx + 12, fz);
            let y = terrain
                .land(cx, cz)
                .or_else(|| terrain.land(cx + 2, cz + 2))
                .context("no dry land for the spawner room")?;
            // Interior 9 x 3 x 9 at floor level y, walls and roof one block thick, a solid base.
            let (x0, z0, x1, z1) = (cx - 5, cz - 4, cx + 5, cz + 6);
            let (ix0, iz0, ix1, iz1) = (x0 + 1, z0 + 1, x1 - 1, z1 - 1);
            around(&mut chunks, x0, z0, x1, z1);
            commands.push(format!(
                "fill {x0} {} {z0} {x1} {} {z1} minecraft:cobblestone",
                y - 3,
                y + 4
            ));
            commands.push(format!(
                "fill {ix0} {y} {iz0} {ix1} {} {iz1} minecraft:air",
                y + 2
            ));
            let (sx, sz) = (
                f64::midpoint(f64::from(ix0), f64::from(ix1)) as i32,
                f64::midpoint(f64::from(iz0), f64::from(iz1)) as i32,
            );
            commands.push(format!(
                "setblock {sx} {y} {sz} minecraft:spawner{{SpawnData:{{entity:{{id:\"{}\"}}}}}}",
                scenario.entity
            ));
            room = Some([ix0, y, iz0, ix1, y + 2, iz1]);
        }
    }
    let plan = SpawnPlan {
        scenario: scenario.name.clone(),
        seed: scenario.seed,
        dimension: scenario.dimension.clone(),
        located: located[0],
        spawn: [fx, first[1] as i32, fz],
        stands,
        room,
        biome_share: if total == 0 {
            0.0
        } else {
            f64::from(inside) / f64::from(total)
        },
    };
    Ok((plan, commands, chunks.into_iter().collect()))
}

/// The most chunks of radius a pregenerated square may have.
const MAX_SQUARE_RADIUS: u32 = 80;

/// The centre block and the radius (chunks) of the square that holds every located point and
/// `margin` chunks around each.
fn pregen_square(located: &[[i32; 2]], margin: u32) -> Result<(ChunkCoord, u32)> {
    let (mut lo, mut hi) = ([i32::MAX; 2], [i32::MIN; 2]);
    for point in located {
        for axis in 0..2 {
            lo[axis] = lo[axis].min(point[axis]);
            hi[axis] = hi[axis].max(point[axis]);
        }
    }
    let center = ChunkCoord::of_block(i32::midpoint(lo[0], hi[0]), i32::midpoint(lo[1], hi[1]));
    let half = (hi[0] - lo[0]).max(hi[1] - lo[1]) / 2;
    let radius = u32::try_from(half / 16 + 1)? + margin;
    ensure!(
        radius <= MAX_SQUARE_RADIUS,
        "the located biomes are {} blocks apart: the square needs a radius of {radius} chunks \
         (at most {MAX_SQUARE_RADIUS}); try another seed",
        (hi[0] - lo[0]).max(hi[1] - lo[1])
    );
    Ok((center, if located.len() > 1 { radius } else { margin }))
}

/// Builds the world into `<out>/world` (see the module documentation) and returns its plan.
#[allow(clippy::too_many_lines, reason = "the steps of the build")]
pub fn build_world(scenario: &SpawnScenario, out: &Path) -> Result<SpawnPlan> {
    let out = std::path::absolute(out)?;
    std::fs::create_dir_all(&out)?;
    let dest = out.join("world");
    if dest.is_dir() && out.join(PLAN_FILE).is_file() {
        println!("[spawning] reusing the world in {}", out.display());
        return SpawnPlan::load(&out);
    }
    ensure!(!dest.exists(), "{} exists without a plan", dest.display());
    let gen_dir = out.join("gen");
    ensure!(
        !gen_dir.join("world").exists(),
        "{} already exists",
        gen_dir.join("world").display()
    );
    let located = locate(scenario, &out)?;
    let _ = std::fs::remove_dir_all(out.join("locate"));
    let (center, radius) = pregen_square(&located, scenario.radius)?;
    let spec = crate::settings::WorldSpec {
        version: "26.3".to_owned(),
        level_type: LevelType::Normal,
        seed: scenario.seed,
        generator_settings: None,
        structures: false,
        center,
        radius,
    };
    crate::paper::paper_gen(&PaperGenOptions {
        world: spec,
        dimension: scenario.dimension.clone(),
        paper: PaperOptions {
            memory: scenario.memory.clone(),
            ..PaperOptions::default()
        },
        pregen: PregenStrategy::Auto,
        out: gen_dir.clone(),
    })?;
    let gen_world = gen_dir.join("world");
    let world = crate::disk::read_world(&gen_world, &scenario.dimension, None, "paper")?;
    let (plan, commands, chunks) = plan_world(scenario, &world, &located)?;
    println!(
        "[spawning] plan: {} stand(s) {:?}, spawn {:?}, room {:?}, biome share {:.2}",
        plan.stands.len(),
        plan.stands,
        plan.spawn,
        plan.room,
        plan.biome_share
    );
    // Paper's generation placed animals: start without them.
    for folder in [ENTITIES.to_owned(), scenario.entities_folder()] {
        let generated = gen_world.join(folder);
        if generated.exists() {
            std::fs::remove_dir_all(&generated)
                .with_context(|| format!("removing {}", generated.display()))?;
        }
    }
    let props = paper_props(&scenario.bench(), 2);
    let paper = ThrowawayPaper::start_with(&gen_world, &props, &ThrowawayExtras::default())?;
    let mut rcon = paper.rcon_target().wait_ready(START_TIMEOUT)?;
    rcon.set_timeout(Duration::from_secs(120))?;
    let mut setup = vec![
        "tick freeze".to_owned(),
        "gamerule spawn_mobs false".to_owned(),
        "gamerule spawn_monsters false".to_owned(),
        "gamerule respawn_radius 0".to_owned(),
        // The clients join at the world spawn, so it is where the first stand is, in the
        // dimension of the run.
        format!(
            "execute in {} run setworldspawn {} {} {}",
            scenario.dimension, plan.spawn[0], plan.spawn[1], plan.spawn[2]
        ),
    ];
    setup.extend(scenario.settings_commands());
    // The run starts them again: the saved world must not have a rule the runs rely on.
    setup.push("gamerule spawn_mobs false".to_owned());
    setup.push("gamerule spawn_monsters false".to_owned());
    for command in &setup {
        let reply = rcon.command(command)?;
        ensure!(!refused(&reply), "`{command}` answered `{}`", reply.trim());
    }
    for rect in forceload_rects(&chunks) {
        let command = format!(
            "forceload add {} {} {} {}",
            rect[0] * 16,
            rect[1] * 16,
            rect[2] * 16 + 15,
            rect[3] * 16 + 15
        );
        rcon.command(&command)?;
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
    for command in &commands {
        let reply = rcon.command(command)?;
        let lower = reply.to_ascii_lowercase();
        ensure!(
            !refused(&reply)
                && (lower.contains("summoned")
                    || lower.contains("filled")
                    || lower.contains("changed the block")),
            "`{command}` answered `{}`",
            reply.trim()
        );
    }
    println!("[spawning] built: {} commands", commands.len());
    rcon.command("save-all flush")?;
    rcon.command("forceload remove all")?;
    drop(rcon);
    paper.stop_and_copy_world(&dest)?;
    std::fs::write(out.join(PLAN_FILE), serde_json::to_string_pretty(&plan)?)?;
    println!("[spawning] world ready: {}", dest.display());
    Ok(plan)
}

// =============================================================================================
// Running
// =============================================================================================

/// An entity of a snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct Ent {
    /// Entity type without `minecraft:`.
    pub id: String,
    /// The UUID (its four ints).
    pub uuid: [i32; 4],
    /// Position.
    pub pos: [f64; 3],
    /// A slime's `Size`.
    pub size: Option<i32>,
    /// The tags.
    pub tags: Vec<String>,
}

/// The saved entities at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snap {
    /// Game seconds since the run started.
    pub t: f64,
    /// Every saved entity but items, orbs and players.
    pub ents: Vec<Ent>,
}

/// What one run on one server gave.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunData {
    /// The snapshots, first one right after the setup.
    pub snaps: Vec<Snap>,
    /// Game ticks per wall-clock second.
    pub tps: f64,
    /// Refused commands.
    pub failures: Vec<String>,
    /// The run was sprinted (`/tick sprint`): `tps` says nothing about the server's speed and no
    /// `perf.tps` is derived.
    pub sprinted: bool,
}

/// Every entity of the region files in `dir`.
fn read_entities(dir: &Path) -> Result<Vec<Ent>> {
    let mut found = Vec::new();
    if !dir.is_dir() {
        return Ok(found);
    }
    for entry in std::fs::read_dir(dir).with_context(|| format!("listing {}", dir.display()))? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "mca") {
            continue;
        }
        for record in world_scan::read_region(&path)? {
            for entity in saved_entities(&record) {
                let id = entity.string("id").unwrap_or("?");
                let id = id.strip_prefix("minecraft:").unwrap_or(id);
                if ["item", "experience_orb", "player", "falling_block"].contains(&id) {
                    continue;
                }
                let uuid = entity
                    .int_array("UUID")
                    .and_then(|u| <[i32; 4]>::try_from(u).ok())
                    .unwrap_or_default();
                let pos = entity
                    .numbers("Pos")
                    .filter(|p| p.len() == 3)
                    .map_or([f64::NAN; 3], |p| [p[0], p[1], p[2]]);
                let tags = entity.list("Tags").map_or_default(|tags| {
                    tags.iter()
                        .filter_map(|t| match t {
                            Tag::String(s) => Some(s.clone()),
                            _ => None,
                        })
                        .collect()
                });
                found.push(Ent {
                    id: id.to_owned(),
                    uuid,
                    pos,
                    size: entity.int("Size"),
                    tags,
                });
            }
        }
    }
    Ok(found)
}

/// Options of `worldlab spawning`.
#[derive(Debug, Clone, PartialEq)]
pub struct SpawningOptions {
    /// The scenario.
    pub scenario: SpawnScenario,
    /// Differ options.
    pub diff: DiffOptions,
    /// Run this many runs per server instead of the scenario's.
    pub runs: Option<u32>,
    /// Run this many seconds instead of the scenario's.
    pub seconds: Option<u32>,
    /// Where the world, the report and the raw metrics go.
    pub out_dir: PathBuf,
    /// The `plank` binary (default: next to this executable; built when missing).
    pub plank_bin: Option<PathBuf>,
    /// Which servers and runs this process executes (see [`crate::shard`]).
    pub selection: Selection,
    /// How game time advances. [`Pace::Sprint`] is real time for a scenario that cannot sprint
    /// ([`SpawnScenario::sprint_blocker`]).
    pub pace: Pace,
}

/// The `plank` binary next to this executable, built with cargo when it is not there.
fn plank_binary(given: Option<&Path>) -> Result<PathBuf> {
    if let Some(bin) = given {
        ensure!(bin.is_file(), "no plank binary at {}", bin.display());
        return Ok(bin.to_owned());
    }
    let exe = std::env::current_exe()?;
    let dir = exe.parent().context("no executable folder")?;
    let bin = dir.join(if cfg!(windows) { "plank.exe" } else { "plank" });
    if !bin.is_file() {
        let release = dir.file_name().is_some_and(|n| n == "release");
        println!("[spawning] building {}", bin.display());
        let mut build = Command::new("cargo");
        build.args(["build", "-p", "plank-server", "--bin", "plank", "--locked"]);
        if release {
            build.arg("--release");
        }
        ensure!(build.status()?.success(), "cargo build of plank failed");
        ensure!(bin.is_file(), "no plank binary at {}", bin.display());
    }
    Ok(bin)
}

/// `worldlab spawning` (see the module documentation).
#[allow(clippy::too_many_lines, reason = "the steps of the run")]
pub fn run_spawning(options: &SpawningOptions, known: &KnownDifferences) -> Result<RunReport> {
    let scenario = &options.scenario;
    let runs = options.runs.unwrap_or(scenario.runs);
    let seconds = options.seconds.unwrap_or(scenario.seconds);
    ensure!(
        (1..=MAX_RUNS).contains(&runs) && (1..=MAX_SECONDS).contains(&seconds),
        "runs must be 1..={MAX_RUNS} and seconds 1..={MAX_SECONDS}"
    );
    let out = std::path::absolute(&options.out_dir)?;
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let plank_bin = plank_binary(options.plank_bin.as_deref())?;
    let mut report = RunReport::new(format!("World lab: spawning ({})", scenario.name));
    let started = Instant::now();
    let plan = build_world(scenario, &out)?;
    report.stages.push(StageInfo {
        name: "world".to_owned(),
        seconds: started.elapsed().as_secs_f64(),
        ok: true,
        detail: Some(format!(
            "stands {:?}, room {:?}, biome share {:.2}",
            plan.stands, plan.room, plan.biome_share
        )),
    });
    // The players' clients run on the runtime's own threads for the whole run (keep-alives,
    // teleports, walking) while this thread sleeps between snapshots: a current-thread
    // runtime would only run them inside `block_on`, and both servers would drop the silent
    // players after their keep-alive timeout.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("creating the Tokio runtime")?;
    let mut sides: [Vec<RunMetrics>; 2] = [Vec::new(), Vec::new()];
    let mut raw = String::new();
    let selection = &options.selection;
    let range = selection.runs(runs)?;
    let (fingerprint, build) = (shard::fingerprint(scenario), shard::build_id());
    let pace = match (options.pace, scenario.sprint_blocker()) {
        (Pace::Sprint, Some(why)) => {
            println!(
                "[spawning] {}: runs in real time, it cannot sprint: {why}",
                scenario.name
            );
            Pace::Realtime
        }
        (pace, _) => pace,
    };
    for run in range {
        for (slot, server) in [Server::Paper, Server::Plank].into_iter().enumerate() {
            let label = server.label();
            if !selection.server.includes(label) {
                continue;
            }
            println!(
                "[spawning] {}: run {run}/{runs} on {label}, {seconds} s",
                scenario.name
            );
            let began = Instant::now();
            let data = run_side(
                server, scenario, &plan, &out, &plank_bin, seconds, pace, &runtime,
            )
            .with_context(|| format!("run {run} on {label}"))?;
            report.stages.push(StageInfo {
                name: format!("{label} run {run}"),
                seconds: began.elapsed().as_secs_f64(),
                ok: true,
                detail: Some(format!(
                    "{} snapshots, {} entities at the end, {:.1} ticks/s",
                    data.snaps.len(),
                    data.snaps.last().map_or(0, |s| s.ents.len()),
                    data.tps
                )),
            });
            report.errors.extend(
                data.failures
                    .iter()
                    .map(|f| format!("{label} run {run}: {f}")),
            );
            let metrics = derive(scenario, &plan, &data);
            let text = metrics.render(&format!("{label} run {run}"));
            println!("{text}");
            raw.push_str(&text);
            shard::write(
                &out,
                &Shard {
                    header: Header {
                        kind: "spawning".to_owned(),
                        name: scenario.name.clone(),
                        scenario: fingerprint.clone(),
                        seconds,
                        view_distance: 0,
                        build: build.clone(),
                        pace,
                        server: label.to_owned(),
                        run,
                        wall: began.elapsed().as_secs_f64(),
                        detail: format!(
                            "{} snapshots, {} entities at the end, {:.1} ticks/s",
                            data.snaps.len(),
                            data.snaps.last().map_or(0, |s| s.ents.len()),
                            data.tps
                        ),
                        failures: data.failures.clone(),
                    },
                    metrics: metrics.clone(),
                },
                selection.emit,
            )?;
            sides[slot].push(metrics);
        }
        std::fs::write(out.join("metrics.txt"), &raw).context("writing metrics.txt")?;
    }
    if !selection.is_full(runs) {
        println!(
            "[spawning] partial run: shard files written; combine them with `worldlab spawning merge`"
        );
        return Ok(report);
    }
    let diff = compare_metrics(
        "spawning",
        &scenario.name,
        seconds,
        &scenario.tolerances,
        runs,
        (&sides[0], &sides[1]),
        &options.diff,
        known,
    );
    for note in &diff.notes {
        println!("[spawning] {note}");
    }
    report.extra.push(NamedDiff {
        name: "spawning".to_owned(),
        diff,
    });
    Ok(report)
}

/// `worldlab spawning merge`: the comparison of the shards in `dirs` (see [`crate::shard`]).
///
/// # Errors
///
/// See [`shard::merge_report`].
pub fn merge_spawning(
    scenario: &SpawnScenario,
    dirs: &[PathBuf],
    out: &Path,
    diff: &DiffOptions,
    known: &KnownDifferences,
    paper_cached: bool,
) -> Result<(RunReport, String)> {
    let fingerprint = shard::fingerprint(scenario);
    shard::merge_report(
        &shard::MergeSpec {
            kind: "spawning",
            name: &scenario.name,
            scenario: &fingerprint,
            tolerances: &scenario.tolerances,
            out,
            paper_cached,
        },
        dirs,
        diff,
        known,
    )
}

/// The name of the `index`th stand's client.
pub fn stand_name(index: usize) -> String {
    format!("Spawn{}", index + 1)
}

/// One server's run (see the module documentation).
#[allow(clippy::too_many_arguments, reason = "everything one run needs")]
fn run_side(
    server: Server,
    scenario: &SpawnScenario,
    plan: &SpawnPlan,
    out: &Path,
    plank_bin: &Path,
    seconds: u32,
    pace: Pace,
    runtime: &tokio::runtime::Runtime,
) -> Result<RunData> {
    let bench_plan = BenchPlan {
        scenario: scenario.bench(),
        spawn: plan.spawn,
        bots: Vec::new(),
        mobs: Vec::new(),
        land_share: 0.0,
    };
    let run_dir = out.join(format!("work-{}", server.label()));
    std::fs::create_dir_all(&run_dir)?;
    let (running, addr, target, _version) = start(server, &bench_plan, out, &run_dir, plank_bin)?;
    let mut rcon = match target.wait_ready(START_TIMEOUT) {
        Ok(rcon) => rcon,
        Err(e) => {
            running.stop(None);
            return Err(e);
        }
    };
    let result = measure(
        &running, addr, &mut rcon, scenario, plan, &run_dir, seconds, pace, runtime,
    );
    running.stop(Some(&mut rcon));
    result.map_err(|e| {
        match (
            server,
            std::fs::read_to_string(run_dir.join("plank/stdout.log")),
        ) {
            (Server::Plank, Ok(log)) if !log.is_empty() => {
                let tail: Vec<&str> = log.lines().rev().take(80).collect();
                let tail: Vec<&str> = tail.into_iter().rev().collect();
                e.context(format!("server log tail:\n{}", tail.join("\n")))
            }
            _ => e,
        }
    })
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the steps of a run"
)]
fn measure(
    running: &Running,
    addr: std::net::SocketAddr,
    rcon: &mut plank_testkit::rcon::Rcon,
    scenario: &SpawnScenario,
    plan: &SpawnPlan,
    run_dir: &Path,
    seconds: u32,
    pace: Pace,
    runtime: &tokio::runtime::Runtime,
) -> Result<RunData> {
    let sprint = pace == Pace::Sprint;
    rcon.set_timeout(Duration::from_secs(120))?;
    let mut data = RunData::default();
    for command in scenario.settings_commands() {
        let reply = rcon.command(&command)?;
        if refused(&reply) {
            data.failures
                .push(format!("`{command}` answered `{}`", reply.trim()));
        }
    }
    let mut controls = Vec::new();
    let mut handles = Vec::new();
    for (index, stand) in plan.stands.iter().enumerate() {
        let name = stand_name(index);
        let bot = runtime.block_on(BenchBot::join(addr, &name))?;
        let control = Arc::new(BotControl::default());
        let (length, speed) = scenario.walk.unwrap_or((0.0, 0.0));
        let walk = Walk::along_x(*stand, length, speed);
        handles.push(runtime.spawn(bot.run(walk, Arc::clone(&control))));
        controls.push(control);
        for command in [
            format!("gamemode creative {name}"),
            format!("tp {name} {} {} {}", stand[0], stand[1], stand[2]),
        ] {
            let reply = rcon.command(&command)?;
            ensure!(!refused(&reply), "`{command}` answered `{}`", reply.trim());
        }
    }
    let check_bots = |handles: &mut Vec<tokio::task::JoinHandle<Result<()>>>| -> Result<()> {
        for handle in handles.iter_mut() {
            if handle.is_finished() {
                runtime.block_on(handle)??;
                bail!("a bot quit");
            }
        }
        Ok(())
    };
    std::thread::sleep(Duration::from_secs(3));
    if scenario.dimension != crate::settings::OVERWORLD {
        place_in_dimension(rcon, scenario, plan, &mut data)?;
    }
    if scenario.walk.is_some() {
        for control in &controls {
            control.walk.store(true, Ordering::Relaxed);
        }
    }
    if sprint {
        // From here the game only runs inside a sprint, so a snapshot is of one exact tick.
        let reply = rcon.command("tick freeze")?;
        ensure!(
            !refused(&reply),
            "`tick freeze` answered `{}`",
            reply.trim()
        );
        data.sprinted = true;
    }
    let g0 = game_time(rcon)?;
    let started = Instant::now();
    let (mut at_done, mut every_done) = (0, vec![0; scenario.every.len()]);
    let mut g = g0;
    loop {
        let reply = rcon.command("save-all flush")?;
        if refused(&reply) {
            data.failures
                .push(format!("`save-all flush` answered `{}`", reply.trim()));
        }
        g = g.max(game_time(rcon)?);
        let t = (g - g0) as f64 / 20.0;
        let entities = running.entities_in(run_dir, &scenario.entities_folder())?;
        data.snaps.push(Snap {
            t,
            ents: read_entities(&entities)?,
        });
        check_bots(&mut handles)?;
        check_stands(&controls, &plan.stands, scenario.walk, t)?;
        if t >= f64::from(seconds) {
            break;
        }
        for command in scenario.due(t, &mut at_done, &mut every_done) {
            let reply = rcon.command(&command)?;
            if refused(&reply) {
                data.failures.push(format!(
                    "`{command}` at {t:.0} s answered `{}`",
                    reply.trim()
                ));
            }
        }
        // Wait for the next snapshot's game time (about 50 ms per tick).
        let target = g0 + i64::from(scenario.snapshot) * 20 * (data.snaps.len() as i64);
        if sprint && g < target {
            let command = format!("tick sprint {}", target - g);
            let reply = rcon.command(&command)?;
            ensure!(!refused(&reply), "`{command}` answered `{}`", reply.trim());
        }
        let deadline = Instant::now() + SPRINT_TIMEOUT;
        loop {
            g = game_time(rcon)?;
            if g >= target {
                break;
            }
            check_bots(&mut handles)?;
            ensure!(
                !sprint || Instant::now() < deadline,
                "a sprint to game tick {target} did not finish in time (game time {g})"
            );
            let wait = if sprint {
                20
            } else {
                ((target - g) as u64 * 45).clamp(20, 1000)
            };
            std::thread::sleep(Duration::from_millis(wait));
        }
        if sprint {
            // Frozen again once the game time stops: the snapshot must see no more ticks.
            loop {
                std::thread::sleep(Duration::from_millis(60));
                let again = game_time(rcon)?;
                if again == g {
                    break;
                }
                g = again;
            }
        }
    }
    data.tps = (g - g0) as f64 / started.elapsed().as_secs_f64();
    for control in &controls {
        control.stop.store(true, Ordering::Relaxed);
    }
    Ok(data)
}

/// The longest a sprint to the next snapshot may take, in wall-clock time.
const SPRINT_TIMEOUT: Duration = Duration::from_secs(600);

/// Sends every stand's player to its stand in the scenario's dimension. The clients join at the
/// world spawn, which a server may or may not take in that dimension, and a selector by name
/// finds a player in any dimension, so the move is made unconditionally: a player already there
/// stays where it is.
fn place_in_dimension(
    rcon: &mut plank_testkit::rcon::Rcon,
    scenario: &SpawnScenario,
    plan: &SpawnPlan,
    data: &mut RunData,
) -> Result<()> {
    let dimension = &scenario.dimension;
    for (index, stand) in plan.stands.iter().enumerate() {
        let command = format!(
            "execute in {dimension} run tp {} {} {} {}",
            stand_name(index),
            stand[0],
            stand[1],
            stand[2]
        );
        let reply = rcon.command(&command)?;
        if refused(&reply) {
            data.failures
                .push(format!("`{command}` answered `{}`", reply.trim()));
        }
    }
    std::thread::sleep(Duration::from_secs(5));
    Ok(())
}

/// How far (horizontally, in blocks) a bot may stand from its walk's line before the run is
/// void.
const STAND_SLACK: f64 = 4.0;

/// Fails the run when a bot is not on its stand (or its walk's line) at the snapshot of `t`
/// seconds: every metric of this mode measures mobs around the stands, so a player the server
/// moved elsewhere (or never placed) would turn into mobs that vanish or never appear.
fn check_stands(
    controls: &[Arc<BotControl>],
    stands: &[[f64; 3]],
    walk: Option<(f64, f64)>,
    t: f64,
) -> Result<()> {
    let length = walk.map_or(0.0, |(length, _)| length);
    for (index, (control, stand)) in controls.iter().zip(stands).enumerate() {
        let name = stand_name(index);
        let Some([x, z]) = control.position() else {
            bail!("{name} was never placed at its stand (snapshot at {t:.0} s)");
        };
        // The walk paces from the stand along +x and back.
        let dx = if x < stand[0] {
            stand[0] - x
        } else {
            (x - stand[0] - length).max(0.0)
        };
        let off = dx.hypot(z - stand[2]);
        ensure!(
            off <= STAND_SLACK,
            "{name} left its stand: at ({x:.1}, {z:.1}), {off:.1} blocks off the stand              ({:.1}, {:.1}) at the snapshot of {t:.0} s",
            stand[0],
            stand[2]
        );
    }
    Ok(())
}

// =============================================================================================
// Metrics
// =============================================================================================

fn horizontal(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// The distance to the nearest stand.
fn nearest(stands: &[[f64; 3]], pos: [f64; 3]) -> f64 {
    stands
        .iter()
        .map(|s| horizontal(*s, pos))
        .fold(f64::INFINITY, f64::min)
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

/// Whether chunk `(cx, cz)` is a slime chunk of `seed` (the chunk's own random: a 10 % chance
/// decided by `java.util.Random` seeded from the world seed and the chunk position).
pub fn is_slime_chunk(seed: i64, cx: i32, cz: i32) -> bool {
    let a = cx.wrapping_mul(cx).wrapping_mul(0x004c_1906);
    let b = cx.wrapping_mul(0x005a_c0db);
    let c = i64::from(cz.wrapping_mul(cz)).wrapping_mul(0x0043_07a7_i64);
    let d = cz.wrapping_mul(0x0005_f24f);
    let mixed = seed
        .wrapping_add(i64::from(a))
        .wrapping_add(i64::from(b))
        .wrapping_add(c)
        .wrapping_add(i64::from(d))
        ^ 0x3ad8_025f;
    let mut state = (mixed ^ 0x5_DEEC_E66D) & ((1_i64 << 48) - 1);
    let mut next = |bits: u32| -> i32 {
        state = state.wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB) & ((1_i64 << 48) - 1);
        (state >> (48 - bits)) as i32
    };
    // `nextInt(10)`: 10 is not a power of two, so redraw when the draw falls in the biased tail.
    loop {
        let bits = next(31);
        let value = bits % 10;
        if bits.wrapping_sub(value).wrapping_add(9) >= 0 {
            return value == 0;
        }
    }
}

/// The metrics of one run (see the module documentation).
#[allow(clippy::too_many_lines, reason = "one block per mode")]
pub fn derive(scenario: &SpawnScenario, plan: &SpawnPlan, data: &RunData) -> RunMetrics {
    let mut m = RunMetrics::default();
    if !data.sprinted {
        m.scalars.insert("perf.tps".to_owned(), data.tps);
    }
    let end = data.snaps.last().map_or(0.0, |s| s.t);
    match scenario.mode {
        Mode::Natural => natural(scenario, plan, data, &mut m),
        Mode::Despawn => despawn(scenario, data, end, &mut m),
        Mode::Spawner => spawner(scenario, plan, data, &mut m),
    }
    m
}

#[allow(clippy::too_many_lines, reason = "one block per metric family")]
fn natural(scenario: &SpawnScenario, plan: &SpawnPlan, data: &RunData, m: &mut RunMetrics) {
    let stands = &plan.stands;
    let snaps = &data.snaps;
    let per_snap: Vec<Vec<&Ent>> = snaps
        .iter()
        .map(|snap| {
            snap.ents
                .iter()
                .filter(|e| {
                    Category::of(&e.id).is_some()
                        && is_natural_kind(&e.id)
                        && nearest(stands, e.pos) <= RANGE
                })
                .collect()
        })
        .collect();
    let last = per_snap.len().saturating_sub(1);
    let count_of = |ents: &[&Ent], f: &dyn Fn(&Ent) -> bool| ents.iter().filter(|e| f(e)).count();
    let series = |f: &dyn Fn(&Ent) -> bool| -> Vec<f64> {
        per_snap
            .iter()
            .skip(1)
            .map(|ents| count_of(ents, f) as f64)
            .collect()
    };
    for category in Category::ALL {
        let name = category.name();
        let in_cat = |e: &Ent| Category::of(&e.id) == Some(category);
        let sim_cat = |e: &Ent| in_cat(e) && is_simulated(&e.id);
        // The category's census counts every kind: natural spawning controls how full a
        // category's cap is, whichever kinds fill it. A kind Plank does not simulate yet takes
        // no slot on Plank (its pick spawns nothing) but one on Paper, so the simulated kinds'
        // share of a category is only reported (the per-kind census stays judged).
        for (prefix, filter) in [
            ("census.cat", &in_cat as &dyn Fn(&Ent) -> bool),
            ("report.cat_simulated", &sim_cat),
        ] {
            m.scalars
                .insert(format!("{prefix}.{name}.mean"), mean(&series(filter)));
            m.scalars.insert(
                format!("{prefix}.{name}.end"),
                per_snap
                    .get(last)
                    .map_or(0.0, |e| count_of(e, filter) as f64),
            );
        }
        // Caps: the most of the category within the cap range of one player, and the
        // snapshot-player pairs above the cap.
        let (mut most, mut over) = (0_usize, 0_usize);
        for ents in per_snap.iter().skip(1) {
            for stand in stands {
                let n = ents
                    .iter()
                    .filter(|e| in_cat(e) && horizontal(*stand, e.pos) <= CAP_RANGE)
                    .count();
                most = most.max(n);
                over += usize::from(n > category.cap() + CAP_SLACK);
            }
        }
        m.scalars
            .insert(format!("report.cap.{name}.max_near_player"), most as f64);
        m.scalars
            .insert(format!("cap.{name}.over_limit"), over as f64);
        // Where mobs first show up, how long they live.
        let (mut dist, mut life) = (Vec::new(), Vec::new());
        let mut first: BTreeMap<[i32; 4], (f64, f64)> = BTreeMap::new();
        let mut gone: BTreeMap<[i32; 4], f64> = BTreeMap::new();
        let mut kind_of: BTreeMap<[i32; 4], &str> = BTreeMap::new();
        let mut returned: BTreeSet<[i32; 4]> = BTreeSet::new();
        for (i, ents) in per_snap.iter().enumerate() {
            let ids: BTreeSet<[i32; 4]> =
                ents.iter().filter(|e| in_cat(e)).map(|e| e.uuid).collect();
            for e in ents.iter().filter(|e| in_cat(e)) {
                if i > 0 && !first.contains_key(&e.uuid) {
                    first.insert(e.uuid, (snaps[i].t, nearest(stands, e.pos)));
                    kind_of.insert(e.uuid, e.id.as_str());
                    dist.push(nearest(stands, e.pos));
                }
                if gone.contains_key(&e.uuid) {
                    returned.insert(e.uuid);
                }
            }
            for uuid in first.keys() {
                if !ids.contains(uuid) && !gone.contains_key(uuid) {
                    gone.insert(*uuid, snaps[i].t);
                }
            }
        }
        // Reported only: which kinds vanish, and how many of them showed up again later
        // (a mob that comes back was never removed).
        for uuid in gone.keys() {
            *m.scalars
                .entry(format!("report.vanished.kind.{}", kind_of[uuid]))
                .or_insert(0.0) += 1.0;
        }
        m.scalars.insert(
            format!("report.vanished.{name}.returned"),
            returned.len() as f64,
        );
        for (uuid, left) in &gone {
            life.push(left - first[uuid].0);
        }
        m.scalars
            .insert(format!("spawn.{name}.mean_dist"), mean(&dist));
        if !dist.is_empty() {
            m.dists.insert(format!("spawn_dist.{name}"), dist);
        }
        m.scalars
            .insert(format!("census.vanished.{name}"), gone.len() as f64);
        if !life.is_empty() {
            m.dists.insert(format!("lifetime.{name}"), life);
        }
    }
    // Kinds.
    let mut kinds: BTreeSet<&str> = BTreeSet::new();
    for ents in &per_snap {
        kinds.extend(ents.iter().map(|e| e.id.as_str()));
    }
    for kind in kinds {
        let is = |e: &Ent| e.id == kind;
        // Every simulated kind is judged (`census.kind`); the others are only reported.
        let name = if is_simulated(kind) {
            format!("census.kind.{kind}")
        } else {
            format!("report.kind.{kind}")
        };
        m.scalars.insert(format!("{name}.mean"), mean(&series(&is)));
        m.scalars.insert(
            format!("{name}.end"),
            per_snap.get(last).map_or(0.0, |e| count_of(e, &is) as f64),
        );
    }
    // Slimes: size at first sight, and the share in slime chunks.
    let mut seen: BTreeSet<[i32; 4]> = BTreeSet::new();
    let (mut sizes, mut in_chunk, mut slimes) = (Vec::new(), 0_usize, 0_usize);
    for ents in &per_snap {
        for e in ents.iter().filter(|e| e.id == "slime") {
            if seen.insert(e.uuid) {
                sizes.push(f64::from(e.size.unwrap_or(0)));
                slimes += 1;
                in_chunk += usize::from(is_slime_chunk(
                    scenario.seed,
                    (e.pos[0].floor() as i32) >> 4,
                    (e.pos[2].floor() as i32) >> 4,
                ));
            }
        }
    }
    if slimes > 0 {
        for size in [0, 1, 3] {
            let share = sizes
                .iter()
                .filter(|s| (**s - f64::from(size)).abs() < 0.5)
                .count();
            m.scalars.insert(
                format!("slime.size_{size}.share"),
                share as f64 / slimes as f64,
            );
        }
        m.scalars.insert(
            "report.slime.in_slime_chunk.share".to_owned(),
            in_chunk as f64 / slimes as f64,
        );
        m.dists.insert("slime.size".to_owned(), sizes);
    }
}

fn despawn(scenario: &SpawnScenario, data: &RunData, end: f64, m: &mut RunMetrics) {
    for band in &scenario.bands {
        let prefix = format!("sp_{}_", band.name);
        let sets: Vec<BTreeSet<&str>> = data
            .snaps
            .iter()
            .map(|snap| {
                snap.ents
                    .iter()
                    .flat_map(|e| e.tags.iter())
                    .filter(|t| t.starts_with(&prefix))
                    .map(String::as_str)
                    .collect()
            })
            .collect();
        let name = &band.name;
        let alive_at = |t: f64| -> f64 {
            data.snaps
                .iter()
                .zip(&sets)
                .find(|(s, _)| s.t >= t)
                .map_or(0.0, |(_, set)| set.len() as f64)
        };
        m.scalars.insert(
            format!("band.{name}.survivors"),
            sets.last().map_or(0.0, |s| s.len() as f64),
        );
        for mark in &scenario.marks {
            if f64::from(*mark) <= end {
                m.scalars.insert(
                    format!("band.{name}.survivors@{mark}"),
                    alive_at(f64::from(*mark)),
                );
            }
        }
        let mut life = Vec::new();
        if let Some(first) = sets.first() {
            for tag in first {
                if let Some(i) = sets.iter().position(|s| !s.contains(tag)) {
                    life.push(data.snaps[i].t);
                }
            }
        }
        if !life.is_empty() {
            m.dists.insert(format!("band.{name}.lifetime"), life);
        }
    }
}

fn spawner(scenario: &SpawnScenario, plan: &SpawnPlan, data: &RunData, m: &mut RunMetrics) {
    let Some([x0, y0, z0, x1, y1, z1]) = plan.room else {
        return;
    };
    let id = scenario
        .entity
        .strip_prefix("minecraft:")
        .unwrap_or(&scenario.entity);
    let counts: Vec<(f64, usize)> = data
        .snaps
        .iter()
        .map(|s| {
            let n = s
                .ents
                .iter()
                .filter(|e| {
                    e.id == id
                        && e.pos[0] >= f64::from(x0)
                        && e.pos[0] < f64::from(x1 + 1)
                        && e.pos[2] >= f64::from(z0)
                        && e.pos[2] < f64::from(z1 + 1)
                        && e.pos[1] >= f64::from(y0) - 1.0
                        && e.pos[1] < f64::from(y1 + 2)
                })
                .count();
            (s.t, n)
        })
        .collect();
    let (mut events, mut bursts) = (Vec::new(), Vec::new());
    for pair in counts.windows(2) {
        if pair[1].1 > pair[0].1 {
            events.push(pair[1].0);
            bursts.push((pair[1].1 - pair[0].1) as f64);
        }
    }
    let intervals: Vec<f64> = events.windows(2).map(|w| w[1] - w[0]).collect();
    m.scalars
        .insert("spawner.events".to_owned(), events.len() as f64);
    if let Some(first) = events.first() {
        m.scalars.insert("spawner.first_event".to_owned(), *first);
    }
    m.scalars.insert(
        "spawner.max_count".to_owned(),
        counts.iter().map(|c| c.1).max().unwrap_or(0) as f64,
    );
    m.scalars.insert(
        "spawner.final".to_owned(),
        counts.last().map_or(0.0, |c| c.1 as f64),
    );
    if !intervals.is_empty() {
        m.scalars
            .insert("spawner.mean_interval".to_owned(), mean(&intervals));
        m.dists.insert("spawner.interval".to_owned(), intervals);
    }
    if !bursts.is_empty() {
        m.dists.insert("spawner.burst".to_owned(), bursts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NATURAL: &str = "\
name test
mode natural
seed 7
biome minecraft:plains
runs 3
seconds 120
players 2
time 18000
rule mob_griefing false
every 60 kill @e[type=minecraft:zombie]
at 30 say hi
count_floor 5
";

    #[test]
    fn nether_and_several_biomes_parse() {
        let text = NATURAL
            .replace("players 2", "players 3")
            .replace("time 18000", "dimension the_nether")
            + "biome minecraft:crimson_forest\nbiome minecraft:soul_sand_valley\n";
        let s = SpawnScenario::parse(&text, "x").unwrap();
        assert_eq!(s.dimension, crate::settings::NETHER);
        assert_eq!(
            s.biomes(),
            [
                "minecraft:plains",
                "minecraft:crimson_forest",
                "minecraft:soul_sand_valley"
            ]
        );
        assert_eq!(
            s.entities_folder(),
            "dimensions/minecraft/the_nether/entities"
        );
        assert!(s.bench().nether);
        // More biomes than players, a spawner in the nether and an unknown dimension.
        let error = |text: &str| format!("{:#}", SpawnScenario::parse(text, "x").unwrap_err());
        assert!(
            error(&format!(
                "{NATURAL}biome minecraft:swamp\nbiome minecraft:desert\n"
            ))
            .contains("biomes for")
        );
        assert!(
            error(
                &format!("{NATURAL}dimension the_nether\n").replace("mode natural", "mode spawner")
            )
            .contains("natural")
        );
        assert!(error(&format!("{NATURAL}dimension the_end\n")).contains("dimension"));
        let overworld = SpawnScenario::parse(NATURAL, "x").unwrap();
        assert_eq!(overworld.dimension, crate::settings::OVERWORLD);
        assert!(!overworld.bench().nether);
    }

    #[test]
    fn locating_and_squaring_several_biomes() {
        assert_eq!(
            locate_command(crate::settings::OVERWORLD, "minecraft:swamp", None),
            "locate biome minecraft:swamp"
        );
        assert!(
            locate_command(crate::settings::NETHER, "minecraft:crimson_forest", None)
                .starts_with("execute in minecraft:the_nether positioned 0 64 0 run locate biome")
        );
        assert_eq!(
            locate_command(
                crate::settings::OVERWORLD,
                "minecraft:desert",
                Some([12, -7])
            ),
            "execute in minecraft:overworld positioned 12 64 -7 run locate biome minecraft:desert"
        );
        // One point: the centre is it, the radius the margin.
        let (center, radius) = pregen_square(&[[100, -40]], 20).unwrap();
        assert_eq!((center, radius), (ChunkCoord::of_block(100, -40), 20));
        // Three points: the box of 640 x 320 blocks has a half extent of 320 blocks.
        let (center, radius) = pregen_square(&[[0, 0], [640, 100], [200, 320]], 16).unwrap();
        assert_eq!(center, ChunkCoord::of_block(320, 160));
        assert_eq!(radius, 20 + 1 + 16);
        assert!(pregen_square(&[[0, 0], [4000, 0]], 16).is_err());
    }

    #[test]
    fn nether_floors_and_kinds() {
        for floor in [
            "minecraft:netherrack",
            "minecraft:crimson_nylium",
            "minecraft:soul_sand",
            "minecraft:basalt",
        ] {
            assert!(nether_floor(floor), "{floor}");
        }
        assert!(!nether_floor("minecraft:lava") && !nether_floor("minecraft:bedrock"));
        for kind in [
            "zombified_piglin",
            "piglin",
            "hoglin",
            "ghast",
            "magma_cube",
            "strider",
        ] {
            assert!(is_simulated(kind), "{kind}");
        }
        assert_eq!(entities_folder("minecraft:overworld"), ENTITIES);
    }

    #[test]
    fn parses_and_defaults() {
        let s = SpawnScenario::parse(NATURAL, "x").unwrap();
        assert_eq!(
            (s.name.as_str(), s.mode, s.runs, s.players),
            ("test", Mode::Natural, 3, 2)
        );
        assert_eq!(
            (s.view_distance, s.simulation_distance, s.snapshot),
            (10, 8, 10)
        );
        assert_eq!(s.every, [(60, "kill @e[type=minecraft:zombie]".to_owned())]);
        assert!((s.tolerances.count_floor - 5.0).abs() < 1e-9);
        let commands = s.settings_commands();
        assert!(commands.contains(&"gamerule spawn_mobs true".to_owned()));
        assert_eq!(commands.last().unwrap(), "difficulty normal");
        let b = s.bench();
        assert_eq!((b.seed, b.view_distance, b.simulation_distance), (7, 10, 8));
    }

    #[test]
    fn malformed_scenarios_are_refused() {
        let error = |text: &str| format!("{:#}", SpawnScenario::parse(text, "x").unwrap_err());
        assert!(error(&NATURAL.replace("mode natural\n", "")).contains("no `mode`"));
        assert!(error(&NATURAL.replace("seed 7\n", "")).contains("no `seed`"));
        assert!(error(&NATURAL.replace("at 30", "at 300")).contains("after the end"));
        assert!(error(&format!("{NATURAL}bogus 1\n")).contains("unknown key"));
        assert!(error(&NATURAL.replace("natural", "despawn")).contains("band"));
        let far = "mode despawn\nseed 1\nbiome minecraft:plains\nseconds 10\nband far 10 500 5\n";
        assert!(error(far).contains("simulation distance"));
    }

    #[test]
    fn due_commands_run_once() {
        let s = SpawnScenario::parse(NATURAL, "x").unwrap();
        let (mut at, mut every) = (0, vec![0]);
        assert!(s.due(10.0, &mut at, &mut every).is_empty());
        assert_eq!(s.due(31.0, &mut at, &mut every), ["say hi"]);
        assert_eq!(s.due(61.0, &mut at, &mut every).len(), 1);
        assert!(s.due(62.0, &mut at, &mut every).is_empty());
        assert_eq!(s.due(130.0, &mut at, &mut every).len(), 1);
    }

    #[test]
    fn shipped_scenarios_parse() {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(scenarios_dir()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "txt") {
                let s = SpawnScenario::load(&path).unwrap();
                found.push(s.name);
            }
        }
        found.sort();
        assert_eq!(
            found,
            [
                "despawn",
                "forest_day",
                "nether",
                "plains_night",
                "slime_chunks",
                "spawner",
                "swamp_night"
            ]
        );
    }

    #[test]
    fn locate_replies() {
        assert_eq!(
            parse_located("The nearest minecraft:swamp is at [-1520, ~, 2304] (2760 blocks away)"),
            Some([-1520, 2304])
        );
        assert_eq!(parse_located("Could not find a biome"), None);
    }

    #[test]
    fn slime_chunks_are_about_a_tenth() {
        let n = (0..100)
            .flat_map(|x| (0..100).map(move |z| is_slime_chunk(1234, x, z)))
            .filter(|s| *s)
            .count();
        assert!((800..1200).contains(&n), "{n}");
        assert_eq!(is_slime_chunk(1234, 5, -9), is_slime_chunk(1234, 5, -9));
    }

    #[test]
    fn categories() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(Category::of("zombie"), Some(Category::Monster));
        assert_eq!(
            Category::of("glow_squid"),
            Some(Category::UndergroundWaterCreature)
        );
        assert_eq!(Category::of("villager"), None);
        // Kinds Plank does not simulate yet still fill their category's cap on Paper.
        assert_eq!(Category::of("nautilus"), Some(Category::WaterCreature));
        assert_eq!(Category::of("zombie_horse"), Some(Category::Monster));
        assert_eq!(Category::of("bogged"), Some(Category::Monster));
        assert_eq!(Category::of("item"), None);
        // Natural spawning makes these, not bees (hives) or iron golems.
        for kind in [
            "zombie", "squid", "nautilus", "bogged", "bat", "cod", "guardian",
        ] {
            assert!(is_natural_kind(kind), "{kind}");
        }
        assert!(!is_natural_kind("bee") && !is_natural_kind("iron_golem"));
        assert!(is_simulated("pig") && !is_simulated("pillager"));
        for kind in SIMULATED {
            assert!(Category::of(kind).is_some(), "{kind}");
        }
    }

    fn ent(id: &str, uuid: i32, x: f64, z: f64) -> Ent {
        Ent {
            id: id.to_owned(),
            uuid: [uuid, 0, 0, 0],
            pos: [x, 64.0, z],
            size: (id == "slime").then_some(1),
            tags: Vec::new(),
        }
    }

    fn plan() -> SpawnPlan {
        SpawnPlan {
            scenario: "t".to_owned(),
            seed: 7,
            located: [0, 0],
            spawn: [0, 64, 0],
            stands: vec![[0.5, 64.0, 0.5]],
            room: Some([10, 64, -4, 18, 66, 4]),
            biome_share: 1.0,
            dimension: overworld(),
        }
    }

    #[test]
    fn derives_the_natural_metrics() {
        plank_mojang::testing::install_registries().expect("official server jar");
        let s = SpawnScenario::parse(NATURAL, "x").unwrap();
        let data = RunData {
            snaps: vec![
                Snap {
                    t: 0.0,
                    ents: Vec::new(),
                },
                Snap {
                    t: 10.0,
                    ents: vec![
                        ent("zombie", 1, 30.0, 0.0),
                        ent("zombie", 2, 40.0, 0.0),
                        ent("pillager", 3, 20.0, 0.0),
                        ent("slime", 4, 50.0, 0.0),
                        ent("zombie", 9, 900.0, 0.0),
                    ],
                },
                Snap {
                    t: 20.0,
                    ents: vec![ent("zombie", 2, 41.0, 0.0), ent("cow", 5, 60.0, 0.0)],
                },
            ],
            tps: 20.0,
            failures: Vec::new(),
            sprinted: false,
        };
        let m = derive(&s, &plan(), &data);
        // The pillager (not simulated) counts toward the monster census, not the simulated
        // share; a simulated kind's count is judged, the pillager's is reported.
        assert!((m.scalars["census.cat.monster.mean"] - 2.5).abs() < 1e-9);
        assert_eq!(m.scalars["census.cat.monster.end"], 1.0);
        assert!((m.scalars["report.cat_simulated.monster.mean"] - 2.0).abs() < 1e-9);
        assert!((m.scalars["census.kind.zombie.mean"] - 1.5).abs() < 1e-9);
        assert!((m.scalars["report.kind.pillager.mean"] - 0.5).abs() < 1e-9);
        assert_eq!(m.scalars["census.kind.cow.end"], 1.0);
        assert_eq!(m.scalars["cap.monster.over_limit"], 0.0);
        // Where the category appears and how long its mobs stay count every kind too.
        assert_eq!(m.scalars["census.vanished.monster"], 3.0);
        assert_eq!(m.dists["spawn_dist.monster"].len(), 4);
        assert_eq!(m.dists["lifetime.monster"], [10.0, 10.0, 10.0]);
        assert_eq!(m.scalars["report.vanished.kind.pillager"], 1.0);
        assert_eq!(m.scalars["report.vanished.kind.zombie"], 1.0);
        assert_eq!(m.scalars["report.vanished.kind.slime"], 1.0);
        assert_eq!(m.scalars["report.vanished.monster.returned"], 0.0);
        assert_eq!(m.scalars["slime.size_1.share"], 1.0);
        assert!(m.scalars.contains_key("report.slime.in_slime_chunk.share"));
    }

    #[test]
    fn a_bot_off_its_stand_voids_the_run() {
        let control = Arc::new(BotControl::default());
        let stands = [[100.5, 70.0, -20.5]];
        let controls = [Arc::clone(&control)];
        // Never placed.
        assert!(check_stands(&controls, &stands, None, 0.0).is_err());
        control.teleports.fetch_add(1, Ordering::Relaxed);
        control.record_position([101.0, 70.0, -21.0]);
        assert!(check_stands(&controls, &stands, None, 10.0).is_ok());
        // On the walk's line (24 blocks along +x), and a little beyond its end.
        control.record_position([126.0, 70.0, -20.5]);
        assert!(check_stands(&controls, &stands, None, 10.0).is_err());
        assert!(check_stands(&controls, &stands, Some((24.0, 0.1)), 10.0).is_ok());
        // Moved to another stand 192 blocks away.
        control.record_position([-91.5, 70.0, -20.5]);
        let err = check_stands(&controls, &stands, Some((24.0, 0.1)), 20.0).unwrap_err();
        assert!(err.to_string().contains("Spawn1 left its stand"), "{err}");
    }

    #[test]
    fn derives_the_despawn_and_spawner_metrics() {
        let despawn = "mode despawn\nseed 1\nbiome minecraft:plains\nseconds 20\nband near 10 30 2\nmark 10\n";
        let s = SpawnScenario::parse(despawn, "x").unwrap();
        let tagged = |tags: &[&str]| -> Vec<Ent> {
            tags.iter()
                .map(|t| Ent {
                    tags: vec![(*t).to_owned()],
                    ..ent("zombie", 1, 10.0, 0.0)
                })
                .collect()
        };
        let data = RunData {
            snaps: vec![
                Snap {
                    t: 0.0,
                    ents: tagged(&["sp_near_0", "sp_near_1"]),
                },
                Snap {
                    t: 10.0,
                    ents: tagged(&["sp_near_0", "sp_near_1"]),
                },
                Snap {
                    t: 20.0,
                    ents: tagged(&["sp_near_1"]),
                },
            ],
            tps: 20.0,
            failures: Vec::new(),
            sprinted: false,
        };
        let m = derive(&s, &plan(), &data);
        assert_eq!(m.scalars["band.near.survivors"], 1.0);
        assert_eq!(m.scalars["band.near.survivors@10"], 2.0);
        assert_eq!(m.dists["band.near.lifetime"], [20.0]);

        let spawner_text = "mode spawner\nseed 1\nbiome minecraft:plains\nseconds 40\n";
        let s = SpawnScenario::parse(spawner_text, "x").unwrap();
        let room =
            |n: usize| -> Vec<Ent> { (0..n).map(|i| ent("zombie", i as i32, 14.0, 0.0)).collect() };
        let data = RunData {
            snaps: vec![
                Snap {
                    t: 0.0,
                    ents: room(0),
                },
                Snap {
                    t: 10.0,
                    ents: room(4),
                },
                Snap {
                    t: 20.0,
                    ents: room(4),
                },
                Snap {
                    t: 30.0,
                    ents: room(0),
                },
                Snap {
                    t: 40.0,
                    ents: room(3),
                },
            ],
            tps: 20.0,
            failures: Vec::new(),
            sprinted: false,
        };
        let m = derive(&s, &plan(), &data);
        assert_eq!(m.scalars["spawner.events"], 2.0);
        assert_eq!(m.scalars["spawner.first_event"], 10.0);
        assert_eq!(m.scalars["spawner.max_count"], 4.0);
        assert_eq!(m.scalars["spawner.mean_interval"], 30.0);
        assert_eq!(m.dists["spawner.burst"], [4.0, 3.0]);
    }
}
