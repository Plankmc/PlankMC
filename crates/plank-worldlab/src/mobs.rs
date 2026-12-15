//! `worldlab mobs --scenario <file>`: the M11a mob scenarios and their statistical comparators.
//!
//! Mobs are driven by randoms that Paper and Plank do not share, so only emergent behaviour is
//! compared, and only as distributions over many runs. A mob scenario runs `runs` times on a
//! throwaway Paper and on Plank in-process (interleaved: run 1 on Paper, run 1 on Plank, run 2
//! on Paper, ...), each time on a fresh server started as the entity scenarios start theirs
//! ([`TickServer`]: classic flat, structures off, no mob spawning, Paper's default
//! configuration), at real time (mobs only act while a player keeps their chunks ticking).
//!
//! # One run
//!
//! The scripted clients (`stand`) join, are teleported onto their stands and put in their game
//! mode, the strict builds are placed, every `mob` line summons its mobs (deterministic spiral
//! around the line's centre, each tagged `wl_<group>_<index>`, `PersistenceRequired`), and the
//! `trigger`s are sent. Then, every `snapshot` seconds: `save-all flush`, the game time, and the
//! saved entity chunks within `view distance - 1` chunks of the first stand are read (Plank's
//! files in place, Paper's copied out of the container). A snapshot holds the position and
//! health of every tagged mob still alive, and a census of every untagged entity (newborn
//! animals, items by item id, experience orbs). `at` commands are sent after the first snapshot
//! whose game time reached their second. The run ends at `seconds` of game time; the `watch`ed
//! blocks are read from the saved chunks of the last snapshot. Time is game time, so a lagging
//! server does not skew time to target; its tick rate is a metric of its own.
//!
//! # Metrics
//!
//! Per run, per group `L` (the `mob` label):
//!
//! * `L.survivors`, and `L.survivors@T` for every `mark T` (the first snapshot at or after T
//!   seconds): mobs of the group still alive (deaths, burn deaths at sunrise).
//! * distribution `L.displacement` (horizontal distance from the first snapshot to the last,
//!   per survivor), `L.travel` (the horizontal distance walked, summed over snapshots) and
//!   their per-run means `L.mean_displacement`, `L.mean_travel`.
//! * with a `target`: `L.arrived` (the share of the group that came within the target's
//!   radius, so `1 - arrived` is the stuck rate), the distribution `L.time_to_target` (game
//!   seconds to the first snapshot within the radius, arrived mobs only) and its mean.
//! * with a `heat`: the share of the group's mob-snapshots that fell in each cell of a grid,
//!   averaged over the run.
//! * `track L key value`: `L.key=value.max` and `L.key=value.end`, the most mobs of the group
//!   (and the last count) whose saved string key had that value (an armadillo's `state`); the
//!   value `*` tracks every value the key took. A tracked value a run never saw counts as 0.
//! * `professions L`: `L.profession=<name>.max` and `.end`, the most mobs of the group (and the
//!   last count) whose saved `VillagerData.profession` was `<name>`.
//! * `memories L name...`: for every saved brain memory `minecraft:<name>`, `L.memory=<name>.max`
//!   and `.end`, the mobs holding it. A claimed bed, job site or meeting point is a POI ticket
//!   taken; `last_slept` and `last_worked_at_poi` show rest and work.
//! * `trades L`: the merchant bookkeeping of the group's villagers: `L.trades.max` and `.end`
//!   (the uses taken over every offer of a villager), `L.trades.done` (the trades counted
//!   across restocks), `L.restocks.max`/`.end` (`RestocksToday`), `L.level.max`/`.end` and
//!   `L.xp.end`.
//! * `sounds name...`: `sounds.<name>`, how often the first stand's client heard that sound
//!   event (a bell's ring, the raid horn).
//! * `raid`: the progress of the level's raids, from the `minecraft:raids` saved data:
//!   `raid.waves.max`/`.end` (groups spawned), the distribution `raid.wave_time` (the time each
//!   new wave appeared) and `raid.mean_interval`, `raid.status=<status>.max`/`.end`,
//!   `raid.heroes.max`/`.end`, `raid.health.max` and `raid.ticks.end`. From the snapshots'
//!   census: `raid.raiders.max`, `raid.waves_seen` and `raid.waves_cleared` (the raider count
//!   rising from none and falling back to none: waves spawned and defeated) and
//!   `raid.golems.max` (iron golems alive).
//!
//! A `trade stand label [seconds]` line makes the stand trade with the villagers of the group
//! every `seconds` (default 5), between snapshots: it interacts with the villager with the
//! fewest trades so far, reads the offers the server sent, has the payment `give`n to it,
//! shift-clicks the payment into the merchant slots and shift-clicks the result slot, so the
//! villager's offers, XP and (once it works again) restocks move as they would for a player.
//! * `census.<what>`: the final count of every untagged entity group (`census.minecraft:cow`
//!   are newborn cows, `census.item minecraft:egg` the eggs in units, `census.item
//!   minecraft:rotten_flesh` the drops), and `census.<what>.max`: its highest count over the
//!   snapshots (a warden a shrieker summoned that later dug away); a census key one side
//!   lacks counts as 0.
//! * with `rate <census key>`: `census.<key>.per_minute`, the census maximum per minute
//!   (births of a species, eggs on the ground).
//! * with `census_track <entity> <key> <value>`: `census.<entity>.<key>=<value>.max` and
//!   `.end`, the most (and the last) untagged entities of a type whose saved key had that
//!   value (a child's variant); `*` tracks every value seen.
//! * with `census_age <entity>`: the pooled `census.<entity>.child_age` distribution (the
//!   remaining growth of children, in seconds), `census.<entity>.children` (the most in a
//!   snapshot) and `mean_child_age`.
//! * with `states`: `states.<name>.<state>`, the count of each full block state of a box at
//!   the end (a bee nest's honey level).
//! * with `owner <label> <stand>`: the pooled `owner.<label>.dist` of the mob-to-stand
//!   distance, `mean_dist`, `max_dist`, and `teleports`/`teleports_per_minute` (a snapshot
//!   jump above the threshold that ends within four blocks of the stand).
//! * with `lap <label> x z radius`: `laps.<label>.count` of passes of the point, the pooled
//!   `time` between passes and `mean_lap_time`.
//! * with `collide <label-a> <label-b> <radius>`: `collisions.<a>_<b>`, the pairs of mobs of
//!   the groups within the radius summed over the snapshots, and its `.max`.
//! * with `mob_items <label>`: `items.<label>.<item>.max` and `.end`, the item units a
//!   tagged group carries (a hopper minecart's load).
//! * with `bins <label> x z width depth cell`: `bins.<label>.<col>_<row>`, the count of the
//!   group's mob-snapshots in each cell.
//! * with a `boss`: `L.alive_time` (game seconds of the last snapshot the group still had a
//!   survivor: how long a boss lived) and `L.destroyed` (the group's count minus its
//!   survivors at the end: crystals destroyed, a boss killed).
//! * `blocks.<name>.count`: with `blocks name prefix x1 y1 z1 x2 y2 z2`, how many blocks of
//!   the box hold a state whose block id starts with `prefix` at the end (the sculk family
//!   grown by a catalyst).
//! * `player.<name>.hurt_events` and `.damage`: the `set_health` packets that lowered the
//!   player's health, and the points lost; `player.dead`: players dead at the end.
//! * `watch.<name>.broken` (1 or 0): the block's id differs from the one the builds placed
//!   (a door broken by zombies).
//! * with `watch`es (more than one): `watches.broken`, how many of them are broken.
//! * with `bolts x y z` (a lightning rod): the lightning bolts the first stand's client saw
//!   appear, `strikes.total`, `strikes.per_minute` and `strikes.rod` (those within a block of
//!   the rod's centre).
//! * `perf.tps`: game ticks per wall-clock second over the snapshot intervals.
//!
//! # Comparison
//!
//! Per metric the two servers' per-run values are samples. The **mean test** (`mobs.mean`): the
//! means must agree within three pooled standard deviations plus a floor
//! ([`crate::entities::means_agree`], design §4). The **distribution tests**
//! (`mobs.distribution`): for each pooled distribution the Kolmogorov-Smirnov distance must not
//! exceed `1.95 sqrt((n + m) / (n m)) + ks_floor` (1.95 is the 0.1 % critical value, a mob
//! sample is not independent, hence the floor); for each heat map the total variation distance
//! of the two mean maps (half the sum of the absolute differences of the cell shares) must stay
//! within `heat_tv`. The **tick rate test** (`mobs.tps`) is one-sided: Plank may not be slower
//! than Paper by more than three pooled standard deviations plus `tps_floor`. A distribution
//! with fewer than [`MIN_SAMPLES`] values on a side is not judged (it is a note).
//!
//! Metrics driven by one random event per run (the thunder roll of a storm, the way a siege
//! finds the door) are judged **per run**: the `per_run` key names pooled distributions
//! (`label.travel`) that are left out of the Kolmogorov-Smirnov test, so only their per-run
//! means (`label.mean_travel`, over the runs as samples) are compared (decision L10).
//!
//! A **conditional** scalar exists only in the runs where its subject showed up (the size shares
//! of slimes, the mean interval of at least two spawner events). When either server defines it in
//! fewer than [`MIN_DEFINED_RUNS`] runs, its values are too few to compare, and the mean test
//! is replaced by a **presence test**: Fisher's exact test (two-sided) on how many runs of each
//! server define it, which fails below [`PRESENCE_ALPHA`]. So a subject that one server
//! produces in most runs and the other never is still a difference, while one slime in one run
//! of ten against none is not. Every number, passing or not, is a note of the comparison.
//!
//! # Scenario files
//!
//! Plain text, one key per line, `#` comments, in `crates/plank-worldlab/scenarios/mobs/`:
//!
//! | Key | Values | |
//! |---|---|---|
//! | `name` | free text | optional |
//! | `runs` | 1..=50 | runs per server, default 10 |
//! | `seconds` | 1..=3600 | game seconds per run, required |
//! | `snapshot` | 1..=600 | seconds between snapshots, default 5 |
//! | `stand` | `x y z [creative\|survival\|tough]` | a client; `tough` is survival with Resistance IV (immune); default creative, at least one, at most 8 |
//! | `set`, `fill` | as the entity scenarios | strict builds, before any `mob` |
//! | `mob` | `label type count x y z min max [snbt]` | `count` mobs spread over the ring `min..max` blocks around the centre block |
//! | `target` | `label x y z radius` | arrival of a group at a block |
//! | `heat` | `label x z width depth cell` | a heat map of a group |
//! | `mark` | seconds | extra `survivors@T` metric |
//! | `track` | `label key value` | see above |
//! | `professions`, `trades` | `label` | see above |
//! | `memories` | `label name...` | see above |
//! | `sounds` | `name...` | see above |
//! | `raid` | | see above |
//! | `trade` | `stand label [seconds]` | the stand trades with the group's villagers, see above |
//! | `boss` | `label` | adds `L.alive_time` and `L.destroyed` |
//! | `blocks` | `name prefix x1 y1 z1 x2 y2 z2` | counts the block states of a box whose id starts with `prefix` |
//! | `states` | `name prefix x1 y1 z1 x2 y2 z2` | one scalar per full block state of a box (honey level) |
//! | `rate` | `census key` (`minecraft:cow`, `item minecraft:egg`) | per-minute census maxima |
//! | `census_track` | `entity key value\|*` | saved fields of untagged entities |
//! | `census_age` | `entity` | children's ages |
//! | `owner` | `label stand [jump]` | distance and teleports to a stand |
//! | `lap` | `label x z radius` | laps around a point |
//! | `collide` | `label-a label-b radius` | proximity pairs |
//! | `mob_items` | `label` | item units carried by a group |
//! | `bins` | `label x z width depth cell` | per-cell position counts |
//! | `watch` | `name x y z` | a built block that may be broken |
//! | `bolts` | `x y z` | the lightning rod block: counts the bolts the first stand sees |
//! | `per_run` | `label.travel` ... | pooled distributions judged by their per-run mean only |
//! | `trigger` | command | at the start |
//! | `at` | `seconds command` | during the run |
//! | `rule`, `weather`, `time`, `difficulty` | as the entity scenarios | |
//! | `count_floor`, `disp_floor`, `travel_floor`, `time_floor`, `share_floor`, `ks_floor`, `heat_tv`, `tps_floor`, `damage_floor` | number | tolerances ([`Tolerances`] has the defaults) |
//!
//! **Owner: M11a WL; the M11d scenarios (farm, pets, rails) extend it.**

// Counts of mobs and samples are far below 2^52.
#![allow(clippy::cast_precision_loss)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use flate2::read::GzDecoder;
use plank_nbt::{Compound, Tag};
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, ClickType, ContainerClick, Interact, InteractionHand, MerchantOffers, OpenScreen,
    SelectTrade, ServerboundContainerClose, SetHealth, Sound,
};
use plank_protocol::types::{EncodedItemCost, HashedStack, LpVec3, VarInt};
use plank_testkit::living_cases::{LivingCrew, LivingPlayer, entry};
use plank_testkit::stacks::MenuView;
use plank_testkit::tick_cases::{
    Kind, TickServer, block_state_histogram, saved_block_state, saved_entities,
};
use plank_types::{BlockPos, ChunkPos, Vec3};

use crate::diff::{
    AddedDifferences, Category, CategoryDiff, DiffReport, Example, Scope, add_category,
    empty_report,
};
use crate::entities::{
    KILL, RULES, ints, mean_sd, means_agree, number, once, parse_build, refused, side_label,
    start_server,
};
use crate::known::{KnownDifference, KnownDifferences};
use crate::model::ChunkCoord;
use crate::report::{NamedDiff, RunReport, StageInfo};
use crate::settings::DiffOptions;
use crate::shard::{self, Header, Pace, Selection, Shard};
use crate::ticks::{Build, Weather, parse_game_time};

/// The most runs per server.
pub const MAX_RUNS: u32 = 50;
/// The most seconds of a run.
pub const MAX_SECONDS: u32 = 3600;
/// The most clients of a scenario.
pub const MAX_STANDS: usize = 8;
/// A distribution with fewer values than this on a side is not judged.
pub const MIN_SAMPLES: usize = 5;
/// A conditional scalar defined in fewer runs than this on a side gets the presence test
/// instead of the mean test (see the module documentation).
pub const MIN_DEFINED_RUNS: usize = 3;
/// The two-sided level of the presence test.
pub const PRESENCE_ALPHA: f64 = 0.01;
/// The Kolmogorov-Smirnov critical coefficient at the 0.1 % level.
pub const KS_COEFFICIENT: f64 = 1.95;
/// A lightning bolt this close (blocks, per axis) to the rod's centre struck the rod.
const BOLT_AT_ROD: f64 = 1.0;
/// Running time between the two kills of the flat world's own animals.
const KILL_PAUSE: Duration = Duration::from_millis(1500);

/// The scenarios shipped with the crate (`crates/plank-worldlab/scenarios/mobs/`).
pub fn scenarios_dir() -> PathBuf {
    crate::ticks::scenarios_dir().join("mobs")
}

// =============================================================================================
// Scenario files
// =============================================================================================

/// How a stand's client is set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Creative: mobs ignore the player.
    Creative,
    /// Survival.
    Survival,
    /// Survival with Resistance IV, which makes the player immune to ordinary damage.
    Tough,
}

/// A client of a scenario.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stand {
    /// Feet.
    pub pos: [i32; 3],
    /// Its game mode.
    pub mode: Mode,
}

/// A line of mobs of one kind.
#[derive(Debug, Clone, PartialEq)]
pub struct MobGroup {
    /// The group's name in the metrics.
    pub label: String,
    /// The entity type.
    pub entity: String,
    /// How many.
    pub count: u32,
    /// The centre block.
    pub center: [i32; 3],
    /// The inner radius of the ring, in blocks.
    pub min: f64,
    /// The outer radius of the ring, in blocks.
    pub max: f64,
    /// Extra NBT (the inside of an SNBT compound), possibly empty.
    pub nbt: String,
}

/// An arrival check.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    /// The group.
    pub label: String,
    /// The block.
    pub pos: [i32; 3],
    /// How close a mob must come (centre of the block to the mob's feet), in blocks.
    pub radius: f64,
}

/// A heat map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heat {
    /// The group.
    pub label: String,
    /// The least corner.
    pub x: i32,
    /// The least corner.
    pub z: i32,
    /// Blocks along x.
    pub width: i32,
    /// Blocks along z.
    pub depth: i32,
    /// Cell size.
    pub cell: i32,
}

impl Heat {
    /// Cells along x.
    pub fn cols(&self) -> usize {
        usize::try_from((self.width + self.cell - 1) / self.cell).unwrap_or(0)
    }

    /// Cells along z.
    pub fn rows(&self) -> usize {
        usize::try_from((self.depth + self.cell - 1) / self.cell).unwrap_or(0)
    }

    /// The cell index of a position, if inside the grid.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the offsets are non-negative and below the grid size"
    )]
    pub fn cell_of(&self, x: f64, z: f64) -> Option<usize> {
        let (dx, dz) = (x - f64::from(self.x), z - f64::from(self.z));
        if dx < 0.0 || dz < 0.0 || dx >= f64::from(self.width) || dz >= f64::from(self.depth) {
            return None;
        }
        // Both are non-negative and below the grid size.
        let (cx, cz) = (
            (dx / f64::from(self.cell)) as usize,
            (dz / f64::from(self.cell)) as usize,
        );
        Some(cz * self.cols() + cx)
    }
}

/// A `census_track` line: a saved scalar key of untagged entities counted by value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CensusTrack {
    /// The entity type (`minecraft:sheep`).
    pub entity: String,
    /// The saved key (`Color`, `variant`).
    pub key: String,
    /// The value counted, or `*` for every value seen.
    pub value: String,
}

/// An `owner` line: the distance and teleports of a group to a stand.
#[derive(Debug, Clone, PartialEq)]
pub struct Owner {
    /// The group.
    pub label: String,
    /// The stand, 1-based (`1` is `Mob1`).
    pub stand: usize,
    /// A snapshot-to-snapshot horizontal jump above this may be a teleport.
    pub jump: f64,
}

/// A `lap` line: passes of a group around a point.
#[derive(Debug, Clone, PartialEq)]
pub struct Lap {
    /// The group.
    pub label: String,
    /// The point's block x.
    pub x: i32,
    /// The point's block z.
    pub z: i32,
    /// How close a mob's path must come, in blocks.
    pub radius: f64,
}

/// A `collide` line: proximity pairs between two groups.
#[derive(Debug, Clone, PartialEq)]
pub struct Collide {
    /// The first group.
    pub first: String,
    /// The second group.
    pub second: String,
    /// How close two mobs count as colliding, in blocks.
    pub radius: f64,
}

/// A `states` line: a block box whose full states are counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateCount {
    /// Shown in the metric.
    pub name: String,
    /// Block id prefix counted (without `minecraft:`).
    pub prefix: String,
    /// Least corner.
    pub min: [i32; 3],
    /// Greatest corner.
    pub max: [i32; 3],
}

/// A `track` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Track {
    /// The group.
    pub label: String,
    /// The saved string key.
    pub key: String,
    /// The value counted.
    pub value: String,
}

/// A block whose breaking is a metric.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    /// Shown in the metric.
    pub name: String,
    /// The block.
    pub pos: [i32; 3],
}

/// A `trade` line: the stand trades with the villagers of a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trade {
    /// The stand's index (0-based, `Mob1` is 0).
    pub stand: usize,
    /// The group's label.
    pub label: String,
    /// Seconds between attempts.
    pub interval: u32,
}

/// A box of blocks counted at the end (`blocks` line): the metric is the number of its
/// states whose block id starts with the prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockCount {
    /// Shown in the metric (`blocks.<name>.count`).
    pub name: String,
    /// Block id prefix counted (without `minecraft:`): `sculk` counts the whole family.
    pub prefix: String,
    /// Least corner.
    pub min: [i32; 3],
    /// Greatest corner.
    pub max: [i32; 3],
}

/// The tolerances of a scenario (the floors added to three pooled standard deviations).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tolerances {
    /// Counts of mobs, items and events.
    pub count_floor: f64,
    /// Mean displacement, in blocks.
    pub disp_floor: f64,
    /// Mean walked distance, in blocks.
    pub travel_floor: f64,
    /// Mean time to target, in seconds.
    pub time_floor: f64,
    /// Shares (the arrived share).
    pub share_floor: f64,
    /// Added to the Kolmogorov-Smirnov limit.
    pub ks_floor: f64,
    /// The total variation limit of a heat map.
    pub heat_tv: f64,
    /// Plank's tick rate may be this far below Paper's (beyond three pooled deviations).
    pub tps_floor: f64,
    /// Health points lost by a player.
    pub damage_floor: f64,
}

impl Default for Tolerances {
    fn default() -> Self {
        Self {
            count_floor: 2.0,
            disp_floor: 2.0,
            travel_floor: 8.0,
            time_floor: 5.0,
            share_floor: 0.15,
            ks_floor: 0.10,
            heat_tv: 0.30,
            tps_floor: 2.0,
            damage_floor: 4.0,
        }
    }
}

/// A parsed mob scenario (see the module documentation for the format).
#[derive(Debug, Clone, PartialEq)]
pub struct MobScenario {
    /// Shown in the report.
    pub name: String,
    /// Runs per server.
    pub runs: u32,
    /// Game seconds per run.
    pub seconds: u32,
    /// Seconds between snapshots.
    pub snapshot: u32,
    /// The clients.
    pub stands: Vec<Stand>,
    /// The strict builds.
    pub builds: Vec<Build>,
    /// The mobs.
    pub mobs: Vec<MobGroup>,
    /// Arrival checks.
    pub targets: Vec<Target>,
    /// Heat maps.
    pub heats: Vec<Heat>,
    /// Extra survivor marks, in seconds.
    pub marks: Vec<u32>,
    /// Tracked string keys.
    pub tracks: Vec<Track>,
    /// Groups whose villager professions and levels are metrics (`professions`).
    pub professions: Vec<String>,
    /// Groups and the brain memories counted for them (`memories`).
    pub memories: Vec<(String, Vec<String>)>,
    /// Groups whose trade bookkeeping is a metric (`trades`).
    pub trades: Vec<String>,
    /// Sound event names counted for the first stand (`sounds`).
    pub sounds: Vec<String>,
    /// Whether the level's raids are read and judged (`raid`).
    pub raid: bool,
    /// The stands that trade and with which groups (`trade`).
    pub traders: Vec<Trade>,
    /// Groups measured as bosses (`alive_time`, `destroyed`).
    pub bosses: Vec<String>,
    /// Block boxes counted at the end.
    pub blocks: Vec<BlockCount>,
    /// Watched blocks.
    pub watches: Vec<Watch>,
    /// The lightning rod block whose strikes are counted (`bolts`), if any.
    pub bolts: Option<[i32; 3]>,
    /// Census keys whose per-minute maximum is a metric (`rate`).
    pub rates: Vec<String>,
    /// Saved fields of untagged entities counted by value (`census_track`).
    pub census_tracks: Vec<CensusTrack>,
    /// Entity types whose children's ages are pooled (`census_age`).
    pub census_ages: Vec<String>,
    /// Block boxes whose full states are counted (`states`).
    pub states: Vec<StateCount>,
    /// Groups measured against a stand (`owner`).
    pub owners: Vec<Owner>,
    /// Groups whose passes of a point are timed (`lap`).
    pub laps: Vec<Lap>,
    /// Group pairs whose proximity is counted (`collide`).
    pub collisions: Vec<Collide>,
    /// Groups whose carried items are counted (`mob_items`).
    pub mob_items: Vec<String>,
    /// Groups whose position bins are counted (`bins`).
    pub bins: Vec<Heat>,
    /// Pooled distributions judged per run only: their per-run mean is compared, the pooled
    /// samples are not (`per_run`, decision L10).
    pub per_run: Vec<String>,
    /// Commands at the start.
    pub triggers: Vec<String>,
    /// Commands during the run, `(seconds, command)`.
    pub timed: Vec<(u32, String)>,
    /// Game rules, in file order.
    pub rules: Vec<(String, String)>,
    /// The weather.
    pub weather: Weather,
    /// The time of day.
    pub time: i64,
    /// The difficulty keyword.
    pub difficulty: String,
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

/// A finite number that is not negative.
fn non_negative(rest: &str, key: &str, line: usize) -> Result<f64> {
    let value: f64 = rest
        .parse()
        .with_context(|| format!("line {line}: `{rest}` is not a number"))?;
    ensure!(
        value.is_finite() && value >= 0.0,
        "line {line}: `{key}` must not be negative"
    );
    Ok(value)
}

fn label(word: Option<&&str>, line: usize) -> Result<String> {
    let word = word.with_context(|| format!("line {line}: a group label is missing"))?;
    ensure!(
        !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
        "line {line}: `{word}` is not a label (letters, digits and `_`)"
    );
    Ok((*word).to_owned())
}

/// The index of a stand named `Mob<N>` (`Mob1` is 0).
fn stand_index(word: &str, line: usize) -> Result<usize> {
    let index: usize = word
        .strip_prefix("Mob")
        .and_then(|n| n.parse().ok())
        .with_context(|| format!("line {line}: `{word}` is not a stand name (`Mob1`)"))?;
    ensure!(
        index >= 1,
        "line {line}: `{word}` is not a stand name (`Mob1`)"
    );
    Ok(index - 1)
}

impl MobScenario {
    /// Why the scenario cannot run in [`Pace::Sprint`]: its `trade` stands click through a
    /// merchant screen in wall-clock time, which a frozen game between sprints would not serve.
    #[must_use]
    pub fn sprint_blocker(&self) -> Option<&'static str> {
        (!self.traders.is_empty()).then_some("a `trade` line drives the stand in wall-clock time")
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
        let mut name = None;
        let mut runs = None;
        let mut seconds = None;
        let mut snapshot = None;
        let mut scenario = Self {
            name: String::new(),
            runs: 10,
            seconds: 0,
            snapshot: 5,
            stands: Vec::new(),
            builds: Vec::new(),
            mobs: Vec::new(),
            targets: Vec::new(),
            heats: Vec::new(),
            marks: Vec::new(),
            tracks: Vec::new(),
            professions: Vec::new(),
            memories: Vec::new(),
            trades: Vec::new(),
            sounds: Vec::new(),
            raid: false,
            traders: Vec::new(),
            bosses: Vec::new(),
            blocks: Vec::new(),
            watches: Vec::new(),
            bolts: None,
            rates: Vec::new(),
            census_tracks: Vec::new(),
            census_ages: Vec::new(),
            states: Vec::new(),
            owners: Vec::new(),
            laps: Vec::new(),
            collisions: Vec::new(),
            mob_items: Vec::new(),
            bins: Vec::new(),
            per_run: Vec::new(),
            triggers: Vec::new(),
            timed: Vec::new(),
            rules: Vec::new(),
            weather: Weather::default(),
            time: crate::ticks::DEFAULT_TIME,
            difficulty: "normal".to_owned(),
            tolerances: Tolerances::default(),
        };
        let (mut weather, mut time, mut difficulty) = (None, None, None);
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
                "runs" => once(&mut runs, count(rest, key, line, 1..=MAX_RUNS)?, key, line)?,
                "seconds" => once(
                    &mut seconds,
                    count(rest, key, line, 1..=MAX_SECONDS)?,
                    key,
                    line,
                )?,
                "snapshot" => once(&mut snapshot, count(rest, key, line, 1..=600)?, key, line)?,
                "stand" => {
                    ensure!(
                        scenario.stands.len() < MAX_STANDS,
                        "line {line}: at most {MAX_STANDS} stands"
                    );
                    ensure!(
                        words.len() == 3 || words.len() == 4,
                        "line {line}: `stand` takes x y z and an optional mode"
                    );
                    let mode = match words.get(3).copied() {
                        None | Some("creative") => Mode::Creative,
                        Some("survival") => Mode::Survival,
                        Some("tough") => Mode::Tough,
                        Some(other) => bail!(
                            "line {line}: the mode is creative, survival or tough, not `{other}`"
                        ),
                    };
                    scenario.stands.push(Stand {
                        pos: ints::<3>(&words[..3], key, line)?,
                        mode,
                    });
                }
                "set" | "fill" => {
                    ensure!(
                        scenario.mobs.is_empty(),
                        "line {line}: `{key}` after a `mob` (builds come first)"
                    );
                    scenario.builds.push(parse_build(key, &words, line)?);
                }
                "mob" => {
                    ensure!(
                        words.len() >= 8,
                        "line {line}: `mob` takes label type count x y z min max [snbt]"
                    );
                    let group = label(words.first(), line)?;
                    ensure!(
                        !scenario.mobs.iter().any(|m| m.label == group),
                        "line {line}: group `{group}` given twice"
                    );
                    let entity = words[1];
                    ensure!(
                        entity.starts_with("minecraft:"),
                        "line {line}: the type is `minecraft:<name>`, not `{entity}`"
                    );
                    let n = count(words[2], "count", line, 1..=500)?;
                    let center = ints::<3>(&words[3..6], key, line)?;
                    let (min, max) = (
                        non_negative(words[6], key, line)?,
                        non_negative(words[7], key, line)?,
                    );
                    ensure!(
                        0.0 <= min && min <= max,
                        "line {line}: the ring is `min max` with 0 <= min <= max"
                    );
                    let nbt = words[8..].join(" ");
                    let nbt = if nbt.is_empty() {
                        String::new()
                    } else {
                        nbt.strip_prefix('{')
                            .and_then(|n| n.strip_suffix('}'))
                            .with_context(|| format!("line {line}: the NBT is `{{...}}`"))?
                            .to_owned()
                    };
                    scenario.mobs.push(MobGroup {
                        label: group,
                        entity: entity.to_owned(),
                        count: n,
                        center,
                        min,
                        max,
                        nbt,
                    });
                }
                "target" => {
                    ensure!(
                        words.len() == 5,
                        "line {line}: `target` takes label x y z radius"
                    );
                    scenario.targets.push(Target {
                        label: label(words.first(), line)?,
                        pos: ints::<3>(&words[1..4], key, line)?,
                        radius: number(words[4], key, line)?,
                    });
                }
                "heat" => {
                    ensure!(
                        words.len() == 6,
                        "line {line}: `heat` takes label x z width depth cell"
                    );
                    let v = ints::<5>(&words[1..], key, line)?;
                    ensure!(
                        v[2] > 0 && v[3] > 0 && v[4] > 0 && v[2] * v[3] / (v[4] * v[4]) <= 4096,
                        "line {line}: a heat map needs a positive size and at most 4096 cells"
                    );
                    scenario.heats.push(Heat {
                        label: label(words.first(), line)?,
                        x: v[0],
                        z: v[1],
                        width: v[2],
                        depth: v[3],
                        cell: v[4],
                    });
                }
                "mark" => scenario
                    .marks
                    .push(count(rest, key, line, 1..=MAX_SECONDS)?),
                "track" => {
                    ensure!(
                        words.len() == 3,
                        "line {line}: `track` takes label key value"
                    );
                    scenario.tracks.push(Track {
                        label: label(words.first(), line)?,
                        key: words[1].to_owned(),
                        value: words[2].to_owned(),
                    });
                }
                "professions" => {
                    ensure!(words.len() == 1, "line {line}: `professions` takes a label");
                    scenario.professions.push(label(words.first(), line)?);
                }
                "memories" => {
                    ensure!(
                        words.len() >= 2,
                        "line {line}: `memories` takes a label and memory names"
                    );
                    scenario.memories.push((
                        label(words.first(), line)?,
                        words[1..].iter().map(|w| (*w).to_owned()).collect(),
                    ));
                }
                "trades" => {
                    ensure!(words.len() == 1, "line {line}: `trades` takes a label");
                    scenario.trades.push(label(words.first(), line)?);
                }
                "sounds" => {
                    ensure!(!words.is_empty(), "line {line}: `sounds` takes names");
                    scenario
                        .sounds
                        .extend(words.iter().map(|w| (*w).to_owned()));
                }
                "raid" => {
                    ensure!(words.is_empty(), "line {line}: `raid` takes no values");
                    ensure!(!scenario.raid, "line {line}: `raid` appears twice");
                    scenario.raid = true;
                }
                "trade" => {
                    ensure!(
                        words.len() == 2 || words.len() == 3,
                        "line {line}: `trade` takes stand label [seconds]"
                    );
                    scenario.traders.push(Trade {
                        stand: stand_index(words[0], line)?,
                        label: label(words.get(1), line)?,
                        interval: match words.get(2) {
                            Some(word) => count(word, key, line, 1..=600)?,
                            None => 5,
                        },
                    });
                }
                "boss" => {
                    ensure!(words.len() == 1, "line {line}: `boss` takes a group label");
                    scenario.bosses.push(label(words.first(), line)?);
                }
                "blocks" => {
                    ensure!(
                        words.len() == 8,
                        "line {line}: `blocks` takes name prefix x1 y1 z1 x2 y2 z2"
                    );
                    let name = label(words.first(), line)?;
                    let prefix = words[1].trim_start_matches("minecraft:");
                    ensure!(!prefix.is_empty(), "line {line}: empty block prefix");
                    let v = ints::<6>(&words[2..], key, line)?;
                    scenario.blocks.push(BlockCount {
                        name,
                        prefix: prefix.to_owned(),
                        min: [v[0].min(v[3]), v[1].min(v[4]), v[2].min(v[5])],
                        max: [v[0].max(v[3]), v[1].max(v[4]), v[2].max(v[5])],
                    });
                }
                "watch" => {
                    ensure!(words.len() == 4, "line {line}: `watch` takes name x y z");
                    scenario.watches.push(Watch {
                        name: label(words.first(), line)?,
                        pos: ints::<3>(&words[1..], key, line)?,
                    });
                }
                "bolts" => {
                    ensure!(
                        scenario.bolts.is_none(),
                        "line {line}: `bolts` appears twice"
                    );
                    scenario.bolts = Some(ints::<3>(&words, key, line)?);
                }
                "rate" => {
                    ensure!(!rest.is_empty(), "line {line}: `rate` takes a census key");
                    scenario.rates.push(rest.to_owned());
                }
                "census_track" => {
                    ensure!(
                        words.len() == 3,
                        "line {line}: `census_track` takes entity key value"
                    );
                    ensure!(
                        words[0].starts_with("minecraft:"),
                        "line {line}: the census entity is `minecraft:<name>`"
                    );
                    scenario.census_tracks.push(CensusTrack {
                        entity: words[0].to_owned(),
                        key: words[1].to_owned(),
                        value: words[2].to_owned(),
                    });
                }
                "census_age" => {
                    ensure!(
                        words.len() == 1,
                        "line {line}: `census_age` takes an entity"
                    );
                    ensure!(
                        words[0].starts_with("minecraft:"),
                        "line {line}: the census entity is `minecraft:<name>`"
                    );
                    scenario.census_ages.push(words[0].to_owned());
                }
                "states" => {
                    ensure!(
                        words.len() == 8,
                        "line {line}: `states` takes name prefix x1 y1 z1 x2 y2 z2"
                    );
                    let name = label(words.first(), line)?;
                    let prefix = words[1].trim_start_matches("minecraft:");
                    ensure!(!prefix.is_empty(), "line {line}: empty block prefix");
                    let v = ints::<6>(&words[2..], key, line)?;
                    scenario.states.push(StateCount {
                        name,
                        prefix: prefix.to_owned(),
                        min: [v[0].min(v[3]), v[1].min(v[4]), v[2].min(v[5])],
                        max: [v[0].max(v[3]), v[1].max(v[4]), v[2].max(v[5])],
                    });
                }
                "owner" => {
                    ensure!(
                        words.len() == 2 || words.len() == 3,
                        "line {line}: `owner` takes label stand [jump]"
                    );
                    let stand = count(
                        words[1],
                        "stand",
                        line,
                        1..=u32::try_from(MAX_STANDS).unwrap_or(u32::MAX),
                    )?;
                    scenario.owners.push(Owner {
                        label: label(words.first(), line)?,
                        stand: usize::try_from(stand).unwrap_or(usize::MAX),
                        jump: if words.len() == 3 {
                            non_negative(words[2], key, line)?
                        } else {
                            12.0
                        },
                    });
                }
                "lap" => {
                    ensure!(
                        words.len() == 4,
                        "line {line}: `lap` takes label x z radius"
                    );
                    let [x, z] = ints::<2>(&words[1..3], key, line)?;
                    scenario.laps.push(Lap {
                        label: label(words.first(), line)?,
                        x,
                        z,
                        radius: non_negative(words[3], key, line)?,
                    });
                }
                "collide" => {
                    ensure!(
                        words.len() == 3,
                        "line {line}: `collide` takes label-a label-b radius"
                    );
                    scenario.collisions.push(Collide {
                        first: label(words.first(), line)?,
                        second: label(words.get(1), line)?,
                        radius: non_negative(words[2], key, line)?,
                    });
                }
                "mob_items" => {
                    ensure!(words.len() == 1, "line {line}: `mob_items` takes a label");
                    scenario.mob_items.push(label(words.first(), line)?);
                }
                "bins" => {
                    ensure!(
                        words.len() == 6,
                        "line {line}: `bins` takes label x z width depth cell"
                    );
                    let v = ints::<5>(&words[1..], key, line)?;
                    ensure!(
                        v[2] > 0 && v[3] > 0 && v[4] > 0 && v[2] * v[3] / (v[4] * v[4]) <= 4096,
                        "line {line}: a bins map needs a positive size and at most 4096 cells"
                    );
                    scenario.bins.push(Heat {
                        label: label(words.first(), line)?,
                        x: v[0],
                        z: v[1],
                        width: v[2],
                        depth: v[3],
                        cell: v[4],
                    });
                }
                "per_run" => {
                    ensure!(
                        !words.is_empty(),
                        "line {line}: `per_run` takes distribution names (`label.travel`)"
                    );
                    for word in &words {
                        ensure!(
                            word.contains('.'),
                            "line {line}: `{word}` is not a distribution name (`label.travel`)"
                        );
                        scenario.per_run.push((*word).to_owned());
                    }
                }
                "trigger" => {
                    let command = rest.strip_prefix('/').unwrap_or(rest).trim();
                    ensure!(!command.is_empty(), "line {line}: empty `trigger`");
                    scenario.triggers.push(command.to_owned());
                }
                "at" => {
                    let (when, command) =
                        rest.split_once(char::is_whitespace).with_context(|| {
                            format!("line {line}: `at` takes seconds and a command")
                        })?;
                    let command = command.trim().trim_start_matches('/');
                    ensure!(!command.is_empty(), "line {line}: empty `at` command");
                    scenario.timed.push((
                        count(when, "at", line, 0..=MAX_SECONDS)?,
                        command.to_owned(),
                    ));
                }
                "rule" => {
                    let [rule, value] = words[..] else {
                        bail!("line {line}: `rule` takes a game rule and a value");
                    };
                    scenario.rules.push((rule.to_owned(), value.to_owned()));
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
                "difficulty" => {
                    ensure!(
                        ["peaceful", "easy", "normal", "hard"].contains(&rest),
                        "line {line}: `difficulty` is peaceful, easy, normal or hard"
                    );
                    once(&mut difficulty, rest.to_owned(), key, line)?;
                }
                "count_floor" | "disp_floor" | "travel_floor" | "time_floor" | "share_floor"
                | "ks_floor" | "heat_tv" | "tps_floor" | "damage_floor" => {
                    let value = number(rest, key, line)?;
                    let t = &mut scenario.tolerances;
                    match key {
                        "count_floor" => t.count_floor = value,
                        "disp_floor" => t.disp_floor = value,
                        "travel_floor" => t.travel_floor = value,
                        "time_floor" => t.time_floor = value,
                        "share_floor" => t.share_floor = value,
                        "ks_floor" => t.ks_floor = value,
                        "heat_tv" => t.heat_tv = value,
                        "tps_floor" => t.tps_floor = value,
                        _ => t.damage_floor = value,
                    }
                }
                other => bail!("line {line}: unknown key `{other}`"),
            }
        }
        ensure!(!scenario.stands.is_empty(), "no `stand` line");
        ensure!(!scenario.mobs.is_empty(), "no `mob` line");
        scenario.seconds = seconds.context("no `seconds` line")?;
        scenario.name = name.unwrap_or_else(|| default_name.to_owned());
        scenario.runs = runs.unwrap_or(10);
        scenario.snapshot = snapshot.unwrap_or(5);
        scenario.weather = weather.unwrap_or_default();
        scenario.time = time.unwrap_or(crate::ticks::DEFAULT_TIME);
        if let Some(difficulty) = difficulty {
            scenario.difficulty = difficulty;
        }
        for (what, labels) in [
            (
                "target",
                scenario
                    .targets
                    .iter()
                    .map(|t| &t.label)
                    .collect::<Vec<_>>(),
            ),
            ("heat", scenario.heats.iter().map(|h| &h.label).collect()),
            ("bins", scenario.bins.iter().map(|h| &h.label).collect()),
            ("track", scenario.tracks.iter().map(|t| &t.label).collect()),
            (
                "professions",
                scenario.professions.iter().collect::<Vec<_>>(),
            ),
            ("trades", scenario.trades.iter().collect()),
            (
                "memories",
                scenario.memories.iter().map(|(l, _)| l).collect(),
            ),
            ("trade", scenario.traders.iter().map(|t| &t.label).collect()),
            ("boss", scenario.bosses.iter().collect()),
            ("owner", scenario.owners.iter().map(|o| &o.label).collect()),
            ("lap", scenario.laps.iter().map(|l| &l.label).collect()),
            (
                "collide",
                scenario
                    .collisions
                    .iter()
                    .flat_map(|c| [&c.first, &c.second])
                    .collect(),
            ),
            ("mob_items", scenario.mob_items.iter().collect()),
        ] {
            for l in labels {
                ensure!(
                    scenario.mobs.iter().any(|m| &m.label == l),
                    "`{what}` names the unknown group `{l}`"
                );
            }
        }
        for trade in &scenario.traders {
            ensure!(
                trade.stand < scenario.stands.len(),
                "`trade` names the stand `Mob{}` but the scenario has {} stands",
                trade.stand + 1,
                scenario.stands.len()
            );
        }
        for owner in &scenario.owners {
            ensure!(
                owner.stand <= scenario.stands.len(),
                "`owner` names stand {} but the scenario has {}",
                owner.stand,
                scenario.stands.len()
            );
        }
        ensure!(
            scenario.timed.iter().all(|(t, _)| *t <= scenario.seconds)
                && scenario.marks.iter().all(|t| *t <= scenario.seconds),
            "an `at` or `mark` lies after the end of the run"
        );
        Ok(scenario)
    }

    /// The world settings sent before the build.
    pub fn settings_commands(&self) -> Vec<String> {
        let mut commands: Vec<String> = self
            .rules
            .iter()
            .map(|(name, value)| format!("gamerule {name} {value}"))
            .collect();
        commands.push(format!("weather {} 1000000", self.weather.keyword()));
        commands.push(format!("time set {}", self.time));
        commands.push(format!("difficulty {}", self.difficulty));
        commands
    }

    /// The chunk of the first stand: the run is centred there.
    pub fn anchor_chunk(&self) -> ChunkCoord {
        let [x, _, z] = self.stands.first().map_or([0; 3], |s| s.pos);
        ChunkCoord::of_block(x, z)
    }

    /// Checks that every build, stand, mob ring and grid lies within `view_distance - 1`
    /// chunks of the first stand's chunk.
    pub fn check(&self, view_distance: u8) -> Result<()> {
        ensure!(
            view_distance >= crate::ticks::MIN_VIEW_DISTANCE,
            "the mobs mode needs a view distance of at least {}",
            crate::ticks::MIN_VIEW_DISTANCE
        );
        let reach = i64::from(view_distance) - 1;
        let center = self.anchor_chunk();
        let near = |x: i32, z: i32| {
            let chunk = ChunkCoord::of_block(x, z);
            (i64::from(chunk.x) - i64::from(center.x)).abs() <= reach
                && (i64::from(chunk.z) - i64::from(center.z)).abs() <= reach
        };
        let mut points: Vec<(i32, i32)> = Vec::new();
        for build in &self.builds {
            points.extend(crate::entities::corners(build).iter().map(|c| (c[0], c[2])));
        }
        points.extend(self.stands.iter().map(|s| (s.pos[0], s.pos[2])));
        points.extend(self.watches.iter().map(|w| (w.pos[0], w.pos[2])));
        for m in &self.mobs {
            // The ring's bounding box.
            #[allow(clippy::cast_possible_truncation, reason = "a few dozen blocks")]
            let r = m.max.ceil() as i32;
            for (dx, dz) in [(-r, -r), (r, -r), (-r, r), (r, r)] {
                points.push((m.center[0] + dx, m.center[2] + dz));
            }
        }
        for h in &self.heats {
            points.push((h.x, h.z));
            points.push((h.x + h.width, h.z + h.depth));
        }
        for h in &self.bins {
            points.push((h.x, h.z));
            points.push((h.x + h.width, h.z + h.depth));
        }
        for b in &self.blocks {
            points.push((b.min[0], b.min[2]));
            points.push((b.max[0], b.max[2]));
        }
        for b in &self.states {
            points.push((b.min[0], b.min[2]));
            points.push((b.max[0], b.max[2]));
        }
        for lap in &self.laps {
            points.push((lap.x, lap.z));
        }
        for (x, z) in points {
            ensure!(
                near(x, z),
                "({x}, {z}) is more than {reach} chunks from chunk {center}"
            );
        }
        Ok(())
    }

    /// The block a build placed at `pos` (the last build covering it), if any.
    pub fn built_at(&self, pos: [i32; 3]) -> Option<&str> {
        self.builds.iter().rev().find_map(|build| {
            let [a, b] = crate::entities::corners(build);
            (0..3)
                .all(|i| a[i].min(b[i]) <= pos[i] && pos[i] <= a[i].max(b[i]))
                .then(|| crate::entities::build_block(build))
        })
    }
}

impl MobGroup {
    /// The position of the `index`th mob: a golden-angle spiral over the ring, so the layout
    /// is the same on both servers and in every run.
    pub fn spawn_point(&self, index: u32) -> [f64; 3] {
        let fraction = (f64::from(index) + 0.5) / f64::from(self.count);
        let radius =
            (self.min * self.min + (self.max * self.max - self.min * self.min) * fraction).sqrt();
        let angle = f64::from(index) * 2.399_963_229_728_653;
        [
            f64::from(self.center[0]) + 0.5 + radius * angle.cos(),
            f64::from(self.center[1]),
            f64::from(self.center[2]) + 0.5 + radius * angle.sin(),
        ]
    }

    /// The tag of the `index`th mob of group number `group`.
    pub fn tag(group: usize, index: u32) -> String {
        format!("wl_{group}_{index}")
    }

    /// The `/summon` command of the `index`th mob of group number `group`.
    pub fn summon(&self, group: usize, index: u32) -> String {
        let [x, y, z] = self.spawn_point(index);
        let extra = if self.nbt.is_empty() {
            String::new()
        } else {
            format!(",{}", self.nbt)
        };
        format!(
            "summon {} {x:.3} {y} {z:.3} {{Tags:[\"{}\"],PersistenceRequired:1b{extra}}}",
            self.entity,
            Self::tag(group, index)
        )
    }
}

// =============================================================================================
// Running
// =============================================================================================

/// One tagged mob in a snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct MobSample {
    /// The group's index in the scenario.
    pub group: usize,
    /// The mob's index in its group.
    pub index: u32,
    /// Its position.
    pub pos: [f64; 3],
    /// Its saved UUID as one number, for matching the entity the client was told about.
    pub uuid: Option<u128>,
    /// Its saved top-level string keys.
    pub strings: BTreeMap<String, String>,
    /// The whole saved compound, for the metrics that read nested keys (`VillagerData`,
    /// `Offers`, `Brain`).
    pub nbt: Compound,
    /// The item units in its saved `Items` (a hopper minecart's load).
    pub items: BTreeMap<String, f64>,
}

/// One untagged entity in a snapshot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CensusSample {
    /// The entity type.
    pub id: String,
    /// Every saved scalar tag as text.
    pub fields: BTreeMap<String, String>,
    /// The saved numeric tags.
    pub nums: BTreeMap<String, f64>,
}

/// One raid of a level's `minecraft:raids` saved data, the fields the `raid` metrics read.
#[derive(Debug, Clone, PartialEq)]
pub struct RaidRecord {
    /// The raid's id in the store.
    pub id: i32,
    /// `groups_spawned`: the waves spawned so far.
    pub groups_spawned: i32,
    /// `group_count`: the waves of the difficulty.
    pub group_count: i32,
    /// `status`: `ongoing`, `victory`, `loss` or `stopped`.
    pub status: String,
    /// The heroes of the village recorded.
    pub heroes: usize,
    /// `ticks_active`.
    pub ticks_active: i64,
    /// `total_health`: the health of the raiders the raid tracks.
    pub total_health: f32,
}

/// The saved entities at one moment.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    /// Game seconds since the run started.
    pub t: f64,
    /// Wall-clock seconds since the run started.
    pub wall: f64,
    /// The tagged mobs still there.
    pub mobs: Vec<MobSample>,
    /// Untagged entities by group (`item minecraft:egg` in units, `minecraft:cow` in entities).
    pub census: BTreeMap<String, f64>,
    /// The level's raids in the saved data, when the scenario reads them (`raid`).
    pub raids: Vec<RaidRecord>,
    /// The untagged entities with their saved fields.
    pub census_samples: Vec<CensusSample>,
    /// Where each stand was (`None` before its first teleport).
    pub stands: Vec<Option<[f64; 3]>>,
}

/// What one run on one server gave.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunData {
    /// The snapshots, first one right after the summons.
    pub snapshots: Vec<Snapshot>,
    /// Per stand: `(name, hurt events, damage, dead at the end)`.
    pub players: Vec<(String, u32, f64, bool)>,
    /// Per `watch`: `(name, broken)`.
    pub watches: Vec<(String, bool)>,
    /// Per `blocks` line: its name and the final block state histogram of its box.
    pub blocks: Vec<(String, BTreeMap<String, u32>)>,
    /// Per `states` line: its name and the final block state histogram of its box.
    pub states: Vec<(String, BTreeMap<String, u32>)>,
    /// Where the first stand's client saw lightning bolts appear (`bolts`).
    pub bolts: Vec<[f64; 3]>,
    /// Sound events heard by the first stand, by name (`sounds`).
    pub sounds: BTreeMap<String, f64>,
    /// Extra numbers for the report only (the trade driver's counters); they are printed as
    /// `report.*` notes, never judged.
    pub extra_metrics: BTreeMap<String, f64>,
    /// Replies that were refused (builds, summons, settings).
    pub failures: Vec<String>,
    /// The run was sprinted (`/tick sprint`): the snapshots' wall times say nothing about the
    /// server's speed, so `perf.tps` is not derived.
    pub sprinted: bool,
}

impl RunData {
    /// For the stage line.
    pub fn describe(&self) -> String {
        let last = self.snapshots.last();
        format!(
            "{} snapshots, {} mobs and {} other entities at the end, {:.0} game seconds",
            self.snapshots.len(),
            last.map_or(0, |s| s.mobs.len()),
            last.map_or(0.0, |s| s.census.values().sum::<f64>()),
            last.map_or(0.0, |s| s.t)
        )
    }
}

/// `worldlab mobs`.
#[derive(Debug, Clone, PartialEq)]
pub struct MobsOptions {
    /// The scenario.
    pub scenario: MobScenario,
    /// View and simulation distance of both servers.
    pub view_distance: u8,
    /// Differ options.
    pub diff: DiffOptions,
    /// Run this many runs per server instead of the scenario's.
    pub runs: Option<u32>,
    /// Run this many seconds instead of the scenario's.
    pub seconds: Option<u32>,
    /// Where the report and the raw metrics go.
    pub out_dir: PathBuf,
    /// Which servers and runs this process executes (see [`crate::shard`]).
    pub selection: Selection,
    /// How game time advances. [`Pace::Sprint`] is real time for a scenario that cannot sprint
    /// ([`MobScenario::sprint_blocker`]).
    pub pace: Pace,
}

/// `worldlab mobs` (see the module documentation).
#[allow(
    clippy::too_many_lines,
    reason = "one driver loop for both paces and the traders"
)]
pub fn run_mobs(options: &MobsOptions, known: &KnownDifferences) -> Result<RunReport> {
    let scenario = &options.scenario;
    scenario.check(options.view_distance)?;
    let runs = options.runs.unwrap_or(scenario.runs);
    let seconds = options.seconds.unwrap_or(scenario.seconds);
    ensure!(
        (1..=MAX_RUNS).contains(&runs),
        "runs must be 1..={MAX_RUNS}"
    );
    ensure!(
        (1..=MAX_SECONDS).contains(&seconds),
        "seconds must be 1..={MAX_SECONDS}"
    );
    let out = std::path::absolute(&options.out_dir)?;
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let mut report = RunReport::new(format!("World lab: mobs ({})", scenario.name));
    let runtime = crate::util::runtime()?;
    let mut sides: [Vec<RunMetrics>; 2] = [Vec::new(), Vec::new()];
    let mut raw = String::new();
    let selection = &options.selection;
    let range = selection.runs(runs)?;
    let (fingerprint, build) = (shard::fingerprint(scenario), shard::build_id());
    let pace = match (options.pace, scenario.sprint_blocker()) {
        (Pace::Sprint, Some(why)) => {
            println!(
                "[mobs] {}: runs in real time, it cannot sprint: {why}",
                scenario.name
            );
            Pace::Realtime
        }
        (pace, _) => pace,
    };
    for run in range {
        for (slot, kind) in [Kind::Paper, Kind::Plank].into_iter().enumerate() {
            let label = side_label(kind);
            if !selection.server.includes(label) {
                continue;
            }
            println!(
                "[mobs] {}: run {run}/{runs} on {label}, {seconds} s",
                scenario.name
            );
            let started = Instant::now();
            let data = run_side(
                kind,
                scenario,
                seconds,
                options.view_distance,
                pace,
                &runtime,
            )
            .with_context(|| format!("run {run} on {label}"))?;
            report.stages.push(StageInfo {
                name: format!("{label} run {run}"),
                seconds: started.elapsed().as_secs_f64(),
                ok: true,
                detail: Some(data.describe()),
            });
            report.errors.extend(
                data.failures
                    .iter()
                    .map(|f| format!("{label} run {run}: {f}")),
            );
            let metrics = derive(scenario, &data);
            let text = metrics.render(&format!("{label} run {run}"));
            println!("{text}");
            raw.push_str(&text);
            shard::write(
                &out,
                &Shard {
                    header: Header {
                        kind: "mobs".to_owned(),
                        name: scenario.name.clone(),
                        scenario: fingerprint.clone(),
                        seconds,
                        view_distance: u32::from(options.view_distance),
                        build: build.clone(),
                        pace,
                        server: label.to_owned(),
                        run,
                        wall: started.elapsed().as_secs_f64(),
                        detail: data.describe(),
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
        // The shard's log is all a sharded run leaves on the machine: keep its failures there.
        for error in &report.errors {
            println!("[mobs] error: {error}");
        }
        println!(
            "[mobs] partial run: shard files written; combine them with `worldlab mobs merge`"
        );
        return Ok(report);
    }
    let diff = compare_mobs(scenario, runs, (&sides[0], &sides[1]), &options.diff, known);
    for note in &diff.notes {
        println!("[mobs] {note}");
    }
    report.extra.push(NamedDiff {
        name: "mobs".to_owned(),
        diff,
    });
    Ok(report)
}

/// `worldlab mobs merge`: the comparison of the shards in `dirs` (see [`crate::shard`]).
///
/// # Errors
///
/// See [`shard::merge_report`].
pub fn merge_mobs(
    scenario: &MobScenario,
    dirs: &[PathBuf],
    out: &Path,
    diff: &DiffOptions,
    known: &KnownDifferences,
    paper_cached: bool,
) -> Result<(RunReport, String)> {
    let fingerprint = shard::fingerprint(scenario);
    shard::merge_report(
        &shard::MergeSpec {
            kind: "mobs",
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

/// One server's run (see the module documentation).
fn run_side(
    kind: Kind,
    scenario: &MobScenario,
    seconds: u32,
    view_distance: u8,
    pace: Pace,
    runtime: &tokio::runtime::Runtime,
) -> Result<RunData> {
    let server = start_server(kind, view_distance)?;
    let data = runtime.block_on(drive(&server, scenario, seconds, view_distance, pace));
    server.stop().map(drop).ok();
    data
}

/// The name of the `index`th stand's client.
pub fn stand_name(index: usize) -> String {
    format!("Mob{}", index + 1)
}

/// The chunks a run reads: the square of `view_distance - 1` chunks around the first stand.
fn read_chunks(scenario: &MobScenario, view_distance: u8) -> Vec<ChunkPos> {
    let center = scenario.anchor_chunk();
    let reach = i32::from(view_distance) - 1;
    let mut chunks = Vec::new();
    for dz in -reach..=reach {
        for dx in -reach..=reach {
            chunks.push(ChunkPos::new(center.x + dx, center.z + dz));
        }
    }
    chunks
}

/// The block id of a state text without its namespace (`minecraft:oak_door[half=lower]` and
/// `oak_door[half=lower]` are both `oak_door`).
fn block_id(state: &str) -> &str {
    state
        .split(['[', '{'])
        .next()
        .unwrap_or(state)
        .trim_start_matches("minecraft:")
}

/// A scalar tag as text (`1b` is `1`, a string itself), `None` for compounds, lists and
/// arrays.
fn scalar_text(tag: &Tag) -> Option<String> {
    Some(match tag {
        Tag::Byte(v) => v.to_string(),
        Tag::Short(v) => v.to_string(),
        Tag::Int(v) => v.to_string(),
        Tag::Long(v) => v.to_string(),
        Tag::Float(v) => v.to_string(),
        Tag::Double(v) => v.to_string(),
        Tag::String(s) => s.clone(),
        _ => return None,
    })
}

/// A numeric tag as `f64`, `None` for anything else.
fn scalar_number(tag: &Tag) -> Option<f64> {
    Some(match tag {
        Tag::Byte(v) => f64::from(*v),
        Tag::Short(v) => f64::from(*v),
        Tag::Int(v) => f64::from(*v),
        #[allow(clippy::cast_precision_loss, reason = "counts and ages are small")]
        Tag::Long(v) => *v as f64,
        Tag::Float(v) => f64::from(*v),
        Tag::Double(v) => *v,
        _ => return None,
    })
}

/// The item units of a saved `Items` list, by item id.
fn saved_items(entity: &plank_nbt::Compound) -> BTreeMap<String, f64> {
    let mut items: BTreeMap<String, f64> = BTreeMap::new();
    for stack in entity
        .list("Items")
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
    {
        let Some(id) = stack.string("id") else {
            continue;
        };
        let count = stack
            .int("count")
            .or_else(|| stack.byte("Count").map(i32::from))
            .unwrap_or(1);
        *items.entry(crate::anvil::full_identifier(id)).or_default() += f64::from(count.max(0));
    }
    items
}

/// The tagged mobs, the census and the untagged samples of one snapshot.
type SnapshotParts = (Vec<MobSample>, BTreeMap<String, f64>, Vec<CensusSample>);

/// The game tick of the next snapshot: the first tick of the grid `g0 + k * interval` after the
/// `previous` snapshot (the first snapshot is taken at `g0`).
pub(crate) fn next_snapshot_tick(g0: i64, interval: i64, previous: Option<i64>) -> i64 {
    match previous {
        None => g0,
        Some(last) => g0 + ((last - g0) / interval + 1) * interval,
    }
}

/// Runs the frozen game to game tick `target` with `/tick sprint` and returns the game time it
/// stopped at (a sprint ends frozen again, one tick may run after the last sprint tick). The
/// crew keeps reading packets meanwhile so the clients stay connected.
async fn sprint_to(
    crew: &mut LivingCrew,
    target: i64,
    game: &impl Fn(String) -> Result<i64>,
) -> Result<i64> {
    let mut now = game(crew.rcon("time query gametime").await?)?;
    if now >= target {
        return Ok(now);
    }
    let command = format!("tick sprint {}", target - now);
    let reply = crew.rcon(&command).await?;
    ensure!(!refused(&reply), "`{command}` answered `{}`", reply.trim());
    let deadline = Instant::now() + SPRINT_TIMEOUT;
    loop {
        crew.pump(Duration::from_millis(20)).await?;
        now = game(crew.rcon("time query gametime").await?)?;
        if now >= target {
            break;
        }
        ensure!(
            Instant::now() < deadline,
            "`{command}` did not finish in time (game time {now})"
        );
    }
    // Frozen again once the game time stops: the snapshot must see no more ticks.
    loop {
        crew.pump(Duration::from_millis(60)).await?;
        let again = game(crew.rcon("time query gametime").await?)?;
        if again == now {
            return Ok(now);
        }
        now = again;
    }
}

/// The longest a sprint to the next snapshot may take, in wall-clock time.
const SPRINT_TIMEOUT: Duration = Duration::from_secs(600);

/// A snapshot from the saved entity chunks.
fn read_snapshot(
    server: &TickServer,
    chunks: &[ChunkPos],
    scenario: &MobScenario,
) -> Result<SnapshotParts> {
    let records = server.entity_records(chunks)?;
    let mut mobs = Vec::new();
    let mut census: BTreeMap<String, f64> = BTreeMap::new();
    let mut samples = Vec::new();
    for record in records.values() {
        for entity in saved_entities(record) {
            let id = entity
                .string("id")
                .map_or_else(|| "<no id>".to_owned(), crate::anvil::full_identifier);
            let tag = entity.list("Tags").and_then(|tags| {
                tags.iter().find_map(|t| match t {
                    Tag::String(s) => parse_tag(s),
                    _ => None,
                })
            });
            if let Some((group, index)) = tag
                && group < scenario.mobs.len()
            {
                let pos = entity
                    .numbers("Pos")
                    .filter(|p| p.len() == 3)
                    .map_or([f64::NAN; 3], |p| [p[0], p[1], p[2]]);
                let strings = entity
                    .iter()
                    .filter_map(|(k, v)| Some((k.to_owned(), scalar_text(v)?)))
                    .collect();
                mobs.push(MobSample {
                    group,
                    index,
                    pos,
                    uuid: entity.get("UUID").and_then(saved_uuid),
                    strings,
                    nbt: entity.clone(),
                    items: saved_items(entity),
                });
                continue;
            }
            if id == "minecraft:item" {
                let item = entity.compound("Item");
                let name = item
                    .and_then(|i| i.string("id"))
                    .map_or_else(|| "?".to_owned(), crate::anvil::full_identifier);
                let units = item
                    .and_then(|i| i.int("count"))
                    .map_or(1.0, |c| f64::from(c.max(0)));
                *census.entry(format!("item {name}")).or_default() += units;
            } else {
                *census.entry(id.clone()).or_default() += 1.0;
            }
            let mut sample = CensusSample {
                id,
                ..CensusSample::default()
            };
            for (key, value) in entity.iter() {
                if let Some(text) = scalar_text(value) {
                    sample.fields.insert(key.to_owned(), text);
                }
                if let Some(number) = scalar_number(value) {
                    sample.nums.insert(key.to_owned(), number);
                }
            }
            samples.push(sample);
        }
    }
    Ok((mobs, census, samples))
}

/// `wl_<group>_<index>`.
fn parse_tag(tag: &str) -> Option<(usize, u32)> {
    let rest = tag.strip_prefix("wl_")?;
    let (group, index) = rest.split_once('_')?;
    Some((group.parse().ok()?, index.parse().ok()?))
}

/// A saved UUID (`UUIDUtil.CODEC`: four 32-bit words, big endian) as one number.
fn saved_uuid(tag: &Tag) -> Option<u128> {
    let words: Vec<i32> = match tag {
        Tag::IntArray(words) => words.clone(),
        Tag::List(items) => items.iter().map(Tag::to_int).collect::<Option<_>>()?,
        _ => return None,
    };
    let [a, b, c, d] = words[..] else {
        return None;
    };
    let word = |value: i32| u128::from(value.cast_unsigned());
    Some(word(a) << 96 | word(b) << 64 | word(c) << 32 | word(d))
}

/// The hurt events and damage of a player since trace index `mark`.
fn hurt_stats(player: &LivingPlayer, mark: usize) -> (u32, f64) {
    let decode = |index: usize| -> Option<SetHealth> {
        let packet = player.trace().packets.get(index)?;
        (packet.state == plank_protocol::State::Play && packet.id == cb::SET_HEALTH)
            .then(|| decode_exact::<SetHealth>(&packet.body).ok())
            .flatten()
    };
    let mut last = (0..mark).rev().find_map(decode).map_or(20.0, |h| h.health);
    let (mut events, mut damage) = (0, 0.0);
    for index in mark..player.trace().packets.len() {
        if let Some(h) = decode(index) {
            if h.health < last - 1e-3 {
                events += 1;
                damage += f64::from(last - h.health);
            }
            last = h.health;
        }
    }
    (events, damage)
}

/// Where the lightning bolts that appeared for `player` since trace index `mark` were.
fn bolt_positions(player: &LivingPlayer, mark: usize) -> Vec<[f64; 3]> {
    let mut found = Vec::new();
    for packet in player.trace().packets.iter().skip(mark) {
        if packet.state == plank_protocol::State::Play
            && packet.id == cb::ADD_ENTITY
            && let Ok(add) = decode_exact::<AddEntity>(&packet.body)
            && plank_testkit::living_cases::entry("minecraft:entity_type", add.entity_type.0)
                == "lightning_bolt"
        {
            found.push([add.x, add.y, add.z]);
        }
    }
    found
}

/// The sound events the first stand heard since trace index `mark`, counted per scenario name.
fn sound_counts(player: &LivingPlayer, mark: usize, names: &[String]) -> BTreeMap<String, f64> {
    let short = |name: &str| name.trim_start_matches("minecraft:").to_owned();
    let mut counts: BTreeMap<String, f64> = names.iter().map(|name| (short(name), 0.0)).collect();
    for packet in player.trace().packets.iter().skip(mark) {
        if packet.state != plank_protocol::State::Play || packet.id != cb::SOUND {
            continue;
        }
        let Ok(sound) = decode_exact::<Sound>(&packet.body) else {
            continue;
        };
        let name = match &sound.sound {
            plank_protocol::packets::play::SoundEventRef::Registry(id) => {
                entry("minecraft:sound_event", *id)
            }
            plank_protocol::packets::play::SoundEventRef::Direct { location, .. } => {
                location.to_string()
            }
        };
        if let Some(count) = counts.get_mut(&short(&name)) {
            *count += 1.0;
        }
    }
    counts
}

/// The level's raids from its `minecraft:raids` saved data (`data/minecraft/raids.dat`), in
/// stored order; empty when the server wrote none.
fn read_raids(server: &TickServer) -> Result<Vec<RaidRecord>> {
    let Some(bytes) = server.saved_data("raids")? else {
        return Ok(Vec::new());
    };
    let mut raw = Vec::new();
    GzDecoder::new(bytes.as_slice())
        .read_to_end(&mut raw)
        .context("uncompressing the raids saved data")?;
    let (_, root) = plank_nbt::from_file_bytes(&raw).context("decoding the raids saved data")?;
    // The saved data file wraps its document in `data` next to the `DataVersion`.
    let document = root.compound("data").unwrap_or(&root);
    Ok(document.list("raids").map_or_else(Vec::new, |list| {
        list.iter()
            .filter_map(Tag::as_compound)
            .map(|raid| RaidRecord {
                id: raid.int("id").unwrap_or(0),
                groups_spawned: raid.int("groups_spawned").unwrap_or(0),
                group_count: raid.int("group_count").unwrap_or(0),
                status: raid.string("status").unwrap_or("ongoing").to_owned(),
                heroes: raid.list("heroes_of_the_village").map_or(0, <[Tag]>::len),
                ticks_active: raid.long("ticks_active").unwrap_or(0),
                total_health: raid.float("total_health").unwrap_or(0.0),
            })
            .collect()
    }))
}

/// The runtime state of one `trade` line.
struct Trader {
    /// The parsed line.
    trade: Trade,
    /// The next attempt's game time, in seconds.
    next: f64,
    /// The merchant screen open, if one is: (mob index, container id).
    open: Option<(u32, i32)>,
    /// Trades taken per mob index.
    done: BTreeMap<u32, u32>,
    /// Attempts made.
    attempts: u32,
    /// Result-slot clicks sent.
    clicks: u32,
    /// Payment clicks sent.
    paid: u32,
    /// Menu packets `plank-items` could not read.
    skipped: u32,
}

impl Trader {
    fn new(trade: Trade) -> Self {
        Self {
            trade,
            next: 5.0,
            open: None,
            done: BTreeMap::new(),
            attempts: 0,
            clicks: 0,
            paid: 0,
            skipped: 0,
        }
    }
}

/// The entity id the client was told for the entity saved as `uuid` (the last spawn, so a
/// reloaded entity wins).
fn entity_id(trace: &plank_testkit::client::JoinTrace, uuid: u128) -> Option<i32> {
    trace
        .packets
        .iter()
        .rev()
        .filter(|p| p.state == plank_protocol::State::Play && p.id == cb::ADD_ENTITY)
        .filter_map(|p| decode_exact::<AddEntity>(&p.body).ok())
        .find(|add| add.uuid.as_u128() == uuid)
        .map(|add| add.entity_id.0)
}

/// The container id of the last menu opened since trace index `from`.
fn last_open_screen(trace: &plank_testkit::client::JoinTrace, from: usize) -> Option<i32> {
    trace
        .packets
        .get(from..)
        .unwrap_or(&[])
        .iter()
        .rev()
        .filter(|p| p.state == plank_protocol::State::Play && p.id == cb::OPEN_SCREEN)
        .find_map(|p| decode_exact::<OpenScreen>(&p.body).ok())
        .map(|screen| screen.container_id.0)
}

/// The last offer list the server sent for `container` since trace index `from`.
fn last_offers(
    trace: &plank_testkit::client::JoinTrace,
    from: usize,
    container: i32,
) -> Option<MerchantOffers> {
    trace
        .packets
        .get(from..)
        .unwrap_or(&[])
        .iter()
        .rev()
        .filter(|p| p.state == plank_protocol::State::Play && p.id == cb::MERCHANT_OFFERS)
        .filter_map(|p| decode_exact::<MerchantOffers>(&p.body).ok())
        .find(|offers| offers.container_id.0 == container)
}

/// Shift-clicks `slot` of `container` with the state id the client last saw.
async fn click_quick_move(
    crew: &mut LivingCrew,
    name: &str,
    view: &MenuView,
    container: i32,
    slot: i16,
) -> Result<()> {
    crew.player(name)?
        .send(&ContainerClick {
            container_id: VarInt(container),
            state_id: VarInt(view.state_id(container)),
            slot,
            button: 0,
            input: ClickType::QuickMove,
            changed_slots: Vec::new(),
            carried: HashedStack::EMPTY,
        })
        .await
}

/// One `trade` attempt: interact with the villager of the group that has the fewest trades so
/// far, pay its first available offer and take up to four trades of it.
#[allow(
    clippy::too_many_lines,
    reason = "open, pay, trade and close in one pass"
)]
async fn trade_step(
    crew: &mut LivingCrew,
    trader: &mut Trader,
    alive: &[(u32, u128)],
    failures: &mut Vec<String>,
) -> Result<()> {
    if alive.is_empty() {
        return Ok(());
    }
    trader.attempts += 1;
    let name = stand_name(trader.trade.stand);
    let Some(&(index, uuid)) = alive
        .iter()
        .min_by_key(|(index, _)| (trader.done.get(index).copied().unwrap_or(0), *index))
    else {
        return Ok(());
    };
    // Close the screen of another villager.
    if let Some((open, container)) = trader.open
        && open != index
    {
        crew.player(&name)?
            .send(&ServerboundContainerClose {
                container_id: VarInt(container),
            })
            .await?;
        trader.open = None;
        crew.pump(Duration::from_millis(100)).await?;
    }
    if trader.open.is_none() {
        let Some(entity) = entity_id(crew.get(&name)?.trace(), uuid) else {
            return Ok(());
        };
        let mark = crew.get(&name)?.mark();
        crew.player(&name)?
            .send(&Interact {
                entity_id: VarInt(entity),
                hand: InteractionHand::MainHand,
                location: LpVec3(Vec3::new(0.0, 0.0, 0.0)),
                using_secondary_action: false,
            })
            .await?;
        let stand = trader.trade.stand;
        let opened = crew
            .pump_until(Duration::from_millis(800), &mut |players| {
                players.get(stand).is_some_and(|player| {
                    player
                        .trace()
                        .packets
                        .get(mark..)
                        .unwrap_or(&[])
                        .iter()
                        .any(|p| p.state == plank_protocol::State::Play && p.id == cb::OPEN_SCREEN)
                })
            })
            .await?;
        if !opened {
            failures.push(format!("{name}: no merchant screen for villager {index}"));
            return Ok(());
        }
        trader.open = last_open_screen(crew.get(&name)?.trace(), mark).map(|c| (index, c));
    }
    let Some((index, container)) = trader.open else {
        return Ok(());
    };
    let Some(offers) = last_offers(crew.get(&name)?.trace(), 0, container) else {
        return Ok(());
    };
    let Some((offer_index, offer)) = offers
        .offers
        .iter()
        .enumerate()
        .find(|(_, offer)| !offer.out_of_stock && offer.uses < offer.max_uses)
    else {
        return Ok(());
    };
    let Some((item_a, count_a)) = offer.buy_a.item_and_count() else {
        return Ok(());
    };
    let mut costs = vec![(item_a, count_a)];
    if let Some(pair) = offer
        .buy_b
        .as_ref()
        .and_then(EncodedItemCost::item_and_count)
    {
        costs.push(pair);
    }
    // Pay first: selecting the offer is what pulls the payment from the inventory into the
    // payment slots and computes the result, so the items must be in the inventory already.
    for (id, count) in &costs {
        let item = entry("minecraft:item", *id);
        if item.starts_with('#') {
            continue;
        }
        let n = (count * 4).clamp(1, 64);
        let command = format!("give {name} minecraft:{item} {n}");
        let reply = crew.rcon(&command).await?;
        if refused(&reply) {
            failures.push(format!("`{command}` answered `{}`", reply.trim()));
            return Ok(());
        }
    }
    crew.pump(Duration::from_millis(150)).await?;
    for _ in 0..4 {
        crew.player(&name)?
            .send(&SelectTrade {
                item: VarInt(i32::try_from(offer_index).unwrap_or(0)),
            })
            .await?;
        crew.pump(Duration::from_millis(100)).await?;
        trader.paid += 1;
        let view = MenuView::from_trace(crew.get(&name)?.trace())?;
        trader.skipped = trader
            .skipped
            .saturating_add(u32::try_from(view.skipped.len()).unwrap_or(u32::MAX));
        if view.open != Some(container) {
            trader.open = None;
            break;
        }
        // The result slot may hold a stack `plank-items` cannot read, so its view is not
        // trusted to decide whether a trade is possible: click it and let the server judge.
        click_quick_move(crew, &name, &view, container, 2).await?;
        trader.clicks += 1;
        *trader.done.entry(index).or_default() += 1;
        crew.pump(Duration::from_millis(150)).await?;
    }
    // Leave the screen and the goods of this attempt behind: the next one starts clean.
    if let Some((_, container)) = trader.open.take() {
        crew.player(&name)?
            .send(&ServerboundContainerClose {
                container_id: VarInt(container),
            })
            .await?;
        crew.pump(Duration::from_millis(100)).await?;
    }
    crew.rcon(&format!("clear {name}")).await?;
    Ok(())
}

#[allow(clippy::too_many_lines, reason = "the seven steps of a run")]
async fn drive(
    server: &TickServer,
    scenario: &MobScenario,
    seconds: u32,
    view_distance: u8,
    pace: Pace,
) -> Result<RunData> {
    let sprint = pace == Pace::Sprint;
    let label = side_label(server.kind());
    let names: Vec<String> = (0..scenario.stands.len()).map(stand_name).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut crew = LivingCrew::join(server, &refs).await?;
    let mut data = RunData::default();
    let settings: Vec<String> = RULES
        .iter()
        .map(|&r| r.to_owned())
        .chain(scenario.settings_commands())
        .collect();
    for command in settings {
        let reply = crew.rcon(&command).await?;
        ensure!(
            !refused(&reply),
            "`{command}` on {label} answered `{}`",
            reply.trim()
        );
    }
    // Paper's flat world starts with animals.
    for _ in 0..2 {
        crew.rcon(KILL).await?;
        crew.pump(KILL_PAUSE).await?;
    }
    for (name, stand) in names.iter().zip(&scenario.stands) {
        let [x, y, z] = stand.pos;
        crew.teleport(name, f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5)
            .await?;
        let mode = if stand.mode == Mode::Creative {
            "creative"
        } else {
            "survival"
        };
        crew.rcon(&format!("gamemode {mode} {name}")).await?;
        if stand.mode == Mode::Tough {
            crew.rcon(&format!(
                "effect give {name} minecraft:resistance 1000000 4 true"
            ))
            .await?;
        }
    }
    for build in &scenario.builds {
        let reply = crew.rcon(&build.command()).await?;
        if !reply.contains("Changed the block") && !reply.contains("Successfully filled") {
            data.failures.push(format!(
                "a build failed: `{}` answered `{}`",
                build.command(),
                reply.trim()
            ));
        }
    }
    let marks: Vec<usize> = crew.players().iter().map(LivingPlayer::mark).collect();
    for (g, group) in scenario.mobs.iter().enumerate() {
        for index in 0..group.count {
            let command = group.summon(g, index);
            let reply = crew.rcon(&command).await?;
            if refused(&reply) || !reply.to_ascii_lowercase().contains("summoned") {
                data.failures
                    .push(format!("`{command}` answered `{}`", reply.trim()));
            }
        }
    }
    for trigger in &scenario.triggers {
        let reply = crew.rcon(trigger).await?;
        if refused(&reply) {
            data.failures
                .push(format!("trigger `{trigger}` answered `{}`", reply.trim()));
        }
    }
    let chunks = read_chunks(scenario, view_distance);
    let game = |reply: String| -> Result<i64> {
        parse_game_time(&reply).with_context(|| {
            format!(
                "`time query gametime` on {label} answered `{}`",
                reply.trim()
            )
        })
    };
    if sprint {
        // From here the game only runs inside a sprint, so a snapshot is of one exact tick.
        let reply = crew.rcon("tick freeze").await?;
        ensure!(
            !refused(&reply),
            "`tick freeze` on {label} answered `{}`",
            reply.trim()
        );
        data.sprinted = true;
    }
    let g0 = game(crew.rcon("time query gametime").await?)?;
    let started = Instant::now();
    let mut pending: Vec<(u32, &String)> = scenario.timed.iter().map(|(t, c)| (*t, c)).collect();
    pending.sort_by_key(|(t, _)| *t);
    let mut next_timed = 0;
    let mut traders: Vec<Trader> = scenario.traders.iter().cloned().map(Trader::new).collect();
    let interval = i64::from(scenario.snapshot) * 20;
    let mut previous: Option<i64> = None;
    loop {
        // Snapshots sit on a grid of game time (`g0 + k * interval`) on both servers: a flush
        // that takes a tick longer on one of them must not give it a longer sampling period.
        let target = next_snapshot_tick(g0, interval, previous);
        let now = if sprint {
            sprint_to(&mut crew, target, &game).await?
        } else {
            let mut now = game(crew.rcon("time query gametime").await?)?;
            while now < target {
                let wait = u64::try_from((target - now) * 50).unwrap_or(0);
                crew.pump(Duration::from_millis(wait.saturating_sub(30).max(5)))
                    .await?;
                now = game(crew.rcon("time query gametime").await?)?;
            }
            now
        };
        previous = Some(now);
        crew.rcon("save-all flush").await?;
        let (mobs, census, census_samples) = read_snapshot(server, &chunks, scenario)?;
        let stands = crew.players().iter().map(LivingPlayer::position).collect();
        let t = (now - g0) as f64 / 20.0;
        let raids = if scenario.raid {
            read_raids(server)?
        } else {
            Vec::new()
        };
        data.snapshots.push(Snapshot {
            t,
            wall: started.elapsed().as_secs_f64(),
            mobs,
            census,
            raids,
            census_samples,
            stands,
        });
        if t >= f64::from(seconds) {
            break;
        }
        while let Some((at, command)) = pending.get(next_timed)
            && f64::from(*at) <= t
        {
            let reply = crew.rcon(command).await?;
            if refused(&reply) {
                data.failures
                    .push(format!("`{command}` at {at} s answered `{}`", reply.trim()));
            }
            next_timed += 1;
        }
        for trader in &mut traders {
            if t < trader.next {
                continue;
            }
            trader.next = t + f64::from(trader.trade.interval);
            let stand = scenario.stands[trader.trade.stand].pos;
            let alive: Vec<(u32, u128)> = scenario
                .mobs
                .iter()
                .position(|m| m.label == trader.trade.label)
                .and_then(|group| {
                    data.snapshots.last().map(|s| {
                        s.mobs
                            .iter()
                            .filter(|m| m.group == group)
                            // Only villagers with a profession open a merchant screen,
                            // and only those within the interaction reach of the stand.
                            .filter(|m| {
                                m.nbt
                                    .compound("VillagerData")
                                    .and_then(|d| d.string("profession"))
                                    .is_some_and(|p| p != "minecraft:none")
                            })
                            .filter(|m| {
                                let dx = m.pos[0] - (f64::from(stand[0]) + 0.5);
                                let dz = m.pos[2] - (f64::from(stand[2]) + 0.5);
                                dx.hypot(dz) <= 5.5 && (m.pos[1] - f64::from(stand[1])).abs() < 2.0
                            })
                            .filter_map(|m| m.uuid.map(|uuid| (m.index, uuid)))
                            .collect()
                    })
                })
                .unwrap_or_default();
            trade_step(&mut crew, trader, &alive, &mut data.failures)
                .await
                .context("trading")?;
        }
    }
    for (i, trader) in traders.iter().enumerate() {
        let n = i + 1;
        data.extra_metrics
            .insert(format!("trade{n}.attempts"), f64::from(trader.attempts));
        data.extra_metrics
            .insert(format!("trade{n}.clicks"), f64::from(trader.clicks));
        data.extra_metrics
            .insert(format!("trade{n}.paid"), f64::from(trader.paid));
        data.extra_metrics
            .insert(format!("trade{n}.skipped"), f64::from(trader.skipped));
    }
    for (player, &mark) in crew.players().iter().zip(&marks) {
        let (events, damage) = hurt_stats(player, mark);
        data.players
            .push((player.name().to_owned(), events, damage, player.is_dead()));
    }
    if scenario.bolts.is_some()
        && let (Some(player), Some(&mark)) = (crew.players().first(), marks.first())
    {
        data.bolts = bolt_positions(player, mark);
    }
    if !scenario.sounds.is_empty()
        && let (Some(player), Some(&mark)) = (crew.players().first(), marks.first())
    {
        data.sounds = sound_counts(player, mark, &scenario.sounds);
    }
    if !scenario.watches.is_empty() {
        let watched: Vec<ChunkPos> = scenario
            .watches
            .iter()
            .map(|w| ChunkPos::new(w.pos[0] >> 4, w.pos[2] >> 4))
            .collect();
        let records = server.chunk_records(&watched)?;
        for watch in &scenario.watches {
            let [x, y, z] = watch.pos;
            let state = saved_block_state(&records, BlockPos::new(x, y, z));
            let built = scenario.built_at(watch.pos).map_or("air", block_id);
            data.watches
                .push((watch.name.clone(), block_id(&state) != built));
        }
    }
    if !scenario.blocks.is_empty() {
        // Every chunk of every box, not just the corners' (a box spans several).
        let mut box_chunks: BTreeSet<ChunkPos> = BTreeSet::new();
        for b in &scenario.blocks {
            for cx in (b.min[0] >> 4)..=(b.max[0] >> 4) {
                for cz in (b.min[2] >> 4)..=(b.max[2] >> 4) {
                    box_chunks.insert(ChunkPos::new(cx, cz));
                }
            }
        }
        let box_chunks: Vec<ChunkPos> = box_chunks.into_iter().collect();
        let records = server.chunk_records(&box_chunks)?;
        for b in &scenario.blocks {
            let histogram = block_state_histogram(
                &records,
                BlockPos::new(b.min[0], b.min[1], b.min[2]),
                BlockPos::new(b.max[0], b.max[1], b.max[2]),
            );
            data.blocks.push((b.name.clone(), histogram));
        }
    }
    if !scenario.states.is_empty() {
        let mut box_chunks: BTreeSet<ChunkPos> = BTreeSet::new();
        for b in &scenario.states {
            for cx in (b.min[0] >> 4)..=(b.max[0] >> 4) {
                for cz in (b.min[2] >> 4)..=(b.max[2] >> 4) {
                    box_chunks.insert(ChunkPos::new(cx, cz));
                }
            }
        }
        let box_chunks: Vec<ChunkPos> = box_chunks.into_iter().collect();
        let records = server.chunk_records(&box_chunks)?;
        for b in &scenario.states {
            let histogram = block_state_histogram(
                &records,
                BlockPos::new(b.min[0], b.min[1], b.min[2]),
                BlockPos::new(b.max[0], b.max[1], b.max[2]),
            );
            data.states.push((b.name.clone(), histogram));
        }
    }
    Ok(data)
}

// =============================================================================================
// Metrics
// =============================================================================================

/// The metrics of one run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RunMetrics {
    /// Scalars by name.
    pub scalars: BTreeMap<String, f64>,
    /// Per-mob (or per-event) values, to be pooled over the runs.
    pub dists: BTreeMap<String, Vec<f64>>,
    /// Heat map shares by group, one per cell.
    pub heats: BTreeMap<String, Vec<f64>>,
}

impl RunMetrics {
    /// For `metrics.txt`.
    pub fn render(&self, title: &str) -> String {
        let mut out = format!("== {title}\n");
        for (name, value) in &self.scalars {
            let _ = writeln!(out, "{name} = {value:.3}");
        }
        for (name, values) in &self.dists {
            let (mean, sd) = mean_sd(values);
            let _ = writeln!(out, "{name}: n {} mean {mean:.3} sd {sd:.3}", values.len());
        }
        for (name, cells) in &self.heats {
            let cells: Vec<String> = cells.iter().map(|c| format!("{c:.3}")).collect();
            let _ = writeln!(out, "heat {name}: {}", cells.join(" "));
        }
        out
    }
}

fn horizontal(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).hypot(a[2] - b[2])
}

/// The 3D distance.
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    let d = [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    d[0].hypot(d[2]).hypot(d[1])
}

/// The horizontal distance from `point` to the segment `a`-`b` (a mob's path between two
/// snapshots).
fn segment_distance(point: [f64; 3], a: [f64; 3], b: [f64; 3]) -> f64 {
    let (px, pz) = (point[0], point[2]);
    let (ax, az) = (a[0], a[2]);
    let (dx, dz) = (b[0] - ax, b[2] - az);
    let length2 = dx * dx + dz * dz;
    let t = if length2 > 0.0 {
        (((px - ax) * dx + (pz - az) * dz) / length2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (px - (ax + t * dx)).hypot(pz - (az + t * dz))
}

fn mean(values: &[f64]) -> f64 {
    mean_sd(values).0
}

fn find_mob(snapshot: &Snapshot, group: usize, index: u32) -> Option<&MobSample> {
    snapshot
        .mobs
        .iter()
        .find(|x| x.group == group && x.index == index)
}

/// The metrics of a run (see the module documentation).
#[allow(clippy::too_many_lines, reason = "one block per metric family")]
pub fn derive(scenario: &MobScenario, data: &RunData) -> RunMetrics {
    let mut m = RunMetrics::default();
    let (Some(first), Some(last)) = (data.snapshots.first(), data.snapshots.last()) else {
        return m;
    };
    let find = find_mob;
    for (g, group) in scenario.mobs.iter().enumerate() {
        let l = &group.label;
        let alive = |s: &Snapshot| s.mobs.iter().filter(|x| x.group == g).count() as f64;
        m.scalars.insert(format!("{l}.survivors"), alive(last));
        for &mark in &scenario.marks {
            let at = data
                .snapshots
                .iter()
                .find(|s| s.t >= f64::from(mark))
                .unwrap_or(last);
            m.scalars.insert(format!("{l}.survivors@{mark}"), alive(at));
        }
        let (mut displacement, mut travel) = (Vec::new(), Vec::new());
        for i in 0..group.count {
            let Some(end) = find(last, g, i) else {
                continue;
            };
            if let Some(start) = find(first, g, i) {
                displacement.push(horizontal(start.pos, end.pos));
            }
            let mut walked = 0.0;
            let mut previous: Option<&MobSample> = None;
            for s in &data.snapshots {
                if let Some(now) = find(s, g, i) {
                    if let Some(p) = previous {
                        walked += horizontal(p.pos, now.pos);
                    }
                    previous = Some(now);
                }
            }
            travel.push(walked);
        }
        if !displacement.is_empty() {
            m.scalars
                .insert(format!("{l}.mean_displacement"), mean(&displacement));
            m.scalars.insert(format!("{l}.mean_travel"), mean(&travel));
        }
        // A distribution in `per_run` is judged by its per-run mean only (decision L10).
        for (what, values) in [("displacement", displacement), ("travel", travel)] {
            let name = format!("{l}.{what}");
            if !scenario.per_run.contains(&name) {
                m.dists.insert(name, values);
            }
        }
        for target in scenario.targets.iter().filter(|t| &t.label == l) {
            let centre = [
                f64::from(target.pos[0]) + 0.5,
                f64::from(target.pos[1]),
                f64::from(target.pos[2]) + 0.5,
            ];
            let mut times = Vec::new();
            for i in 0..group.count {
                let hit = data.snapshots.iter().find(|s| {
                    find(s, g, i).is_some_and(|x| {
                        let d = [
                            x.pos[0] - centre[0],
                            x.pos[1] - centre[1],
                            x.pos[2] - centre[2],
                        ];
                        d[0].hypot(d[2]).hypot(d[1]) <= target.radius
                    })
                });
                if let Some(s) = hit {
                    times.push(s.t);
                }
            }
            m.scalars.insert(
                format!("{l}.arrived"),
                times.len() as f64 / f64::from(group.count),
            );
            if !times.is_empty() {
                m.scalars
                    .insert(format!("{l}.mean_time_to_target"), mean(&times));
            }
            m.dists.insert(format!("{l}.time_to_target"), times);
        }
        for heat in scenario.heats.iter().filter(|h| &h.label == l) {
            let mut cells = vec![0.0; heat.cols() * heat.rows()];
            let mut total = 0.0;
            for s in &data.snapshots {
                for x in s.mobs.iter().filter(|x| x.group == g) {
                    total += 1.0;
                    if let Some(cell) = heat.cell_of(x.pos[0], x.pos[2]) {
                        cells[cell] += 1.0;
                    }
                }
            }
            if total > 0.0 {
                for c in &mut cells {
                    *c /= total;
                }
            }
            m.heats.insert(l.clone(), cells);
        }
        for track in scenario.tracks.iter().filter(|t| &t.label == l) {
            let value_of = |x: &MobSample| -> Option<String> {
                x.strings
                    .get(&track.key)
                    .map(|v| v.trim_start_matches("minecraft:").to_owned())
            };
            // `*` tracks every value the key took.
            let values: BTreeSet<String> = if track.value == "*" {
                data.snapshots
                    .iter()
                    .flat_map(|s| s.mobs.iter().filter(|x| x.group == g))
                    .filter_map(value_of)
                    .collect()
            } else {
                BTreeSet::from([track.value.clone()])
            };
            for value in values {
                let count_in = |s: &Snapshot| {
                    s.mobs
                        .iter()
                        .filter(|x| x.group == g && value_of(x).as_deref() == Some(value.as_str()))
                        .count() as f64
                };
                let name = format!("{l}.{}={value}", track.key);
                let max = data.snapshots.iter().map(count_in).fold(0.0, f64::max);
                m.scalars.insert(format!("{name}.max"), max);
                m.scalars.insert(format!("{name}.end"), count_in(last));
            }
        }
        if scenario.professions.iter().any(|p| p == l) {
            let profession = |x: &MobSample| -> Option<String> {
                x.nbt
                    .compound("VillagerData")
                    .and_then(|d| d.string("profession"))
                    .map(|p| p.trim_start_matches("minecraft:").to_owned())
            };
            let values: BTreeSet<String> = data
                .snapshots
                .iter()
                .flat_map(|s| s.mobs.iter().filter(|x| x.group == g))
                .filter_map(profession)
                .collect();
            for value in values {
                let wanted = value.clone();
                let count_in = |s: &Snapshot| {
                    s.mobs
                        .iter()
                        .filter(|x| {
                            x.group == g && profession(x).as_deref() == Some(wanted.as_str())
                        })
                        .count() as f64
                };
                let max = data.snapshots.iter().map(count_in).fold(0.0, f64::max);
                m.scalars.insert(format!("{l}.profession={value}.max"), max);
                m.scalars
                    .insert(format!("{l}.profession={value}.end"), count_in(last));
            }
        }
        for (_, memory_names) in scenario.memories.iter().filter(|(label, _)| label == l) {
            for memory in memory_names {
                let key = if memory.starts_with("minecraft:") {
                    memory.clone()
                } else {
                    format!("minecraft:{memory}")
                };
                let holds = |x: &MobSample| {
                    x.nbt
                        .compound("Brain")
                        .and_then(|brain| brain.compound("memories"))
                        .is_some_and(|memories| memories.get(&key).is_some())
                };
                let count_in = |s: &Snapshot| {
                    s.mobs.iter().filter(|x| x.group == g && holds(x)).count() as f64
                };
                let name = format!("{l}.memory={}", memory.trim_start_matches("minecraft:"));
                let max = data.snapshots.iter().map(count_in).fold(0.0, f64::max);
                m.scalars.insert(format!("{name}.max"), max);
                m.scalars.insert(format!("{name}.end"), count_in(last));
            }
        }
        if scenario.trades.iter().any(|t| t == l) {
            let uses = |x: &MobSample| -> i32 {
                x.nbt
                    .compound("Offers")
                    .and_then(|offers| offers.list("Recipes"))
                    .map_or(0, |recipes| {
                        recipes
                            .iter()
                            .filter_map(Tag::as_compound)
                            .map(|recipe| recipe.int("uses").unwrap_or(0))
                            .sum()
                    })
            };
            let sum = |s: &Snapshot| -> f64 {
                f64::from(
                    s.mobs
                        .iter()
                        .filter(|x| x.group == g)
                        .map(uses)
                        .sum::<i32>(),
                )
            };
            let max = data.snapshots.iter().map(sum).fold(0.0, f64::max);
            m.scalars.insert(format!("{l}.trades.max"), max);
            m.scalars.insert(format!("{l}.trades.end"), sum(last));
            // Trades done across restocks: a rise of the uses counts its delta, a fall (a
            // restock) counts the uses it reset.
            let mut done = 0.0;
            let mut previous: BTreeMap<(usize, u32), i32> = BTreeMap::new();
            for s in &data.snapshots {
                for x in s.mobs.iter().filter(|x| x.group == g) {
                    let now = uses(x);
                    let before = previous.insert((x.group, x.index), now).unwrap_or(0);
                    if now > before {
                        done += f64::from(now - before);
                    } else if now < before {
                        done += f64::from(before);
                    }
                }
            }
            m.scalars.insert(format!("{l}.trades.done"), done);
            let restocks = |x: &MobSample| x.nbt.int("RestocksToday").unwrap_or(0);
            let restocks_max = data
                .snapshots
                .iter()
                .flat_map(|s| s.mobs.iter().filter(|x| x.group == g))
                .map(restocks)
                .max()
                .unwrap_or(0);
            let restocks_end = last
                .mobs
                .iter()
                .filter(|x| x.group == g)
                .map(restocks)
                .max()
                .unwrap_or(0);
            m.scalars
                .insert(format!("{l}.restocks.max"), f64::from(restocks_max));
            m.scalars
                .insert(format!("{l}.restocks.end"), f64::from(restocks_end));
            let level = |x: &MobSample| -> i32 {
                x.nbt
                    .compound("VillagerData")
                    .and_then(|d| d.int("level"))
                    .unwrap_or(0)
            };
            let level_max = data
                .snapshots
                .iter()
                .flat_map(|s| s.mobs.iter().filter(|x| x.group == g))
                .map(level)
                .max()
                .unwrap_or(0);
            let level_end = last
                .mobs
                .iter()
                .filter(|x| x.group == g)
                .map(level)
                .max()
                .unwrap_or(0);
            m.scalars
                .insert(format!("{l}.level.max"), f64::from(level_max));
            m.scalars
                .insert(format!("{l}.level.end"), f64::from(level_end));
            let xp = last
                .mobs
                .iter()
                .filter(|x| x.group == g)
                .map(|x| x.nbt.int("Xp").unwrap_or(0))
                .max()
                .unwrap_or(0);
            m.scalars.insert(format!("{l}.xp.end"), f64::from(xp));
        }
        if scenario.bosses.iter().any(|boss| boss == l) {
            // The last snapshot with a survivor is how long the boss lived; the group's count
            // minus its survivors at the end is what was destroyed (crystals, a boss).
            let alive_time = data
                .snapshots
                .iter()
                .rev()
                .find(|s| s.mobs.iter().any(|x| x.group == g))
                .map_or(0.0, |s| s.t);
            m.scalars.insert(format!("{l}.alive_time"), alive_time);
            m.scalars.insert(
                format!("{l}.destroyed"),
                f64::from(group.count) - alive(last),
            );
        }
    }
    let census_keys: BTreeSet<&String> = data
        .snapshots
        .iter()
        .flat_map(|s| s.census.keys())
        .collect();
    for key in census_keys {
        let end = last.census.get(key).copied().unwrap_or(0.0);
        let max = data
            .snapshots
            .iter()
            .map(|s| s.census.get(key).copied().unwrap_or(0.0))
            .fold(0.0, f64::max);
        m.scalars.insert(format!("census.{key}"), end);
        m.scalars.insert(format!("census.{key}.max"), max);
    }
    let minutes = (last.t / 60.0).max(1.0 / 60.0);
    for key in &scenario.rates {
        let max = data
            .snapshots
            .iter()
            .map(|s| s.census.get(key).copied().unwrap_or(0.0))
            .fold(0.0, f64::max);
        m.scalars
            .insert(format!("census.{key}.per_minute"), max / minutes);
    }
    for track in &scenario.census_tracks {
        let values: BTreeSet<String> = if track.value == "*" {
            data.snapshots
                .iter()
                .flat_map(|s| s.census_samples.iter())
                .filter(|x| x.id == track.entity)
                .filter_map(|x| x.fields.get(&track.key).cloned())
                .collect()
        } else {
            BTreeSet::from([track.value.clone()])
        };
        for value in values {
            let count_in = |s: &Snapshot| {
                s.census_samples
                    .iter()
                    .filter(|x| {
                        x.id == track.entity
                            && x.fields.get(&track.key).map(String::as_str) == Some(value.as_str())
                    })
                    .count() as f64
            };
            let name = format!("census.{}.{}={value}", track.entity, track.key);
            let mut max = 0.0_f64;
            for s in &data.snapshots {
                max = max.max(count_in(s));
            }
            m.scalars.insert(format!("{name}.max"), max);
            m.scalars.insert(format!("{name}.end"), count_in(last));
        }
    }
    for entity in &scenario.census_ages {
        let mut ages = Vec::new();
        let mut children = 0.0_f64;
        for s in &data.snapshots {
            let here: Vec<f64> = s
                .census_samples
                .iter()
                .filter(|x| &x.id == entity)
                .filter_map(|x| x.nums.get("Age"))
                .filter(|age| **age < 0.0)
                .map(|age| -*age / 20.0)
                .collect();
            children = children.max(here.len() as f64);
            ages.extend(here);
        }
        m.scalars
            .insert(format!("census.{entity}.children"), children);
        if !ages.is_empty() {
            m.scalars
                .insert(format!("census.{entity}.mean_child_age"), mean(&ages));
            m.dists.insert(format!("census.{entity}.child_age"), ages);
        }
    }
    for b in &scenario.states {
        let Some((_, histogram)) = data.states.iter().find(|(name, _)| *name == b.name) else {
            continue;
        };
        for (state, count) in histogram {
            if block_id(state).starts_with(b.prefix.as_str()) {
                m.scalars.insert(
                    format!(
                        "states.{}.{}",
                        b.name,
                        state.trim_start_matches("minecraft:")
                    ),
                    f64::from(*count),
                );
            }
        }
    }
    for owner in &scenario.owners {
        let Some(g) = scenario.mobs.iter().position(|m| m.label == owner.label) else {
            continue;
        };
        let mut distances = Vec::new();
        let mut teleports = 0.0;
        let mut previous: BTreeMap<u32, [f64; 3]> = BTreeMap::new();
        for s in &data.snapshots {
            let Some(stand) = s
                .stands
                .get(owner.stand.saturating_sub(1))
                .copied()
                .flatten()
            else {
                continue;
            };
            for x in s.mobs.iter().filter(|x| x.group == g) {
                let d = distance(x.pos, stand);
                distances.push(d);
                if let Some(before) = previous.get(&x.index)
                    && horizontal(*before, x.pos) > owner.jump
                    && d < 4.0
                {
                    teleports += 1.0;
                }
                previous.insert(x.index, x.pos);
            }
        }
        let l = &owner.label;
        if !distances.is_empty() {
            m.scalars
                .insert(format!("owner.{l}.mean_dist"), mean(&distances));
            m.scalars.insert(
                format!("owner.{l}.max_dist"),
                distances.iter().copied().fold(0.0, f64::max),
            );
        }
        m.scalars.insert(format!("owner.{l}.teleports"), teleports);
        m.scalars.insert(
            format!("owner.{l}.teleports_per_minute"),
            teleports / minutes,
        );
        m.dists.insert(format!("owner.{l}.dist"), distances);
    }
    for lap in &scenario.laps {
        let Some(g) = scenario.mobs.iter().position(|m| m.label == lap.label) else {
            continue;
        };
        let point = [f64::from(lap.x) + 0.5, 0.0, f64::from(lap.z) + 0.5];
        let mut inside: BTreeMap<u32, bool> = BTreeMap::new();
        let mut entered: BTreeMap<u32, f64> = BTreeMap::new();
        let mut previous: BTreeMap<u32, [f64; 3]> = BTreeMap::new();
        let mut times = Vec::new();
        for s in &data.snapshots {
            for x in s.mobs.iter().filter(|x| x.group == g) {
                let now_inside = previous.get(&x.index).map_or_else(
                    || horizontal(x.pos, point) <= lap.radius,
                    |p| segment_distance(point, *p, x.pos) <= lap.radius,
                );
                if now_inside && !inside.get(&x.index).copied().unwrap_or(false) {
                    if let Some(t0) = entered.get(&x.index) {
                        times.push(s.t - t0);
                    }
                    entered.insert(x.index, s.t);
                }
                inside.insert(x.index, now_inside);
                previous.insert(x.index, x.pos);
            }
        }
        let l = &lap.label;
        m.scalars
            .insert(format!("laps.{l}.count"), times.len() as f64);
        if !times.is_empty() {
            m.scalars
                .insert(format!("laps.{l}.mean_lap_time"), mean(&times));
            m.dists.insert(format!("laps.{l}.time"), times);
        }
    }
    for c in &scenario.collisions {
        let (Some(a), Some(b)) = (
            scenario.mobs.iter().position(|m| m.label == c.first),
            scenario.mobs.iter().position(|m| m.label == c.second),
        ) else {
            continue;
        };
        let (mut total, mut most) = (0.0_f64, 0.0_f64);
        for s in &data.snapshots {
            let first: Vec<[f64; 3]> = s
                .mobs
                .iter()
                .filter(|x| x.group == a)
                .map(|x| x.pos)
                .collect();
            let second: Vec<[f64; 3]> = s
                .mobs
                .iter()
                .filter(|x| x.group == b)
                .map(|x| x.pos)
                .collect();
            let mut pairs = 0.0;
            if a == b {
                for i in 0..first.len() {
                    for j in (i + 1)..first.len() {
                        if distance(first[i], first[j]) <= c.radius {
                            pairs += 1.0;
                        }
                    }
                }
            } else {
                for x in &first {
                    for y in &second {
                        if distance(*x, *y) <= c.radius {
                            pairs += 1.0;
                        }
                    }
                }
            }
            total += pairs;
            most = most.max(pairs);
        }
        m.scalars
            .insert(format!("collisions.{}_{}", c.first, c.second), total);
        m.scalars
            .insert(format!("collisions.{}_{}.max", c.first, c.second), most);
    }
    for label in &scenario.mob_items {
        let Some(g) = scenario.mobs.iter().position(|m| &m.label == label) else {
            continue;
        };
        let keys: BTreeSet<String> = data
            .snapshots
            .iter()
            .flat_map(|s| s.mobs.iter())
            .filter(|x| x.group == g)
            .flat_map(|x| x.items.keys().cloned())
            .collect();
        for item in keys {
            let units = |s: &Snapshot| {
                s.mobs
                    .iter()
                    .filter(|x| x.group == g)
                    .map(|x| x.items.get(&item).copied().unwrap_or(0.0))
                    .sum::<f64>()
            };
            let mut max = 0.0_f64;
            for s in &data.snapshots {
                max = max.max(units(s));
            }
            m.scalars.insert(format!("items.{label}.{item}.max"), max);
            m.scalars
                .insert(format!("items.{label}.{item}.end"), units(last));
        }
    }
    for bins in &scenario.bins {
        let Some(g) = scenario.mobs.iter().position(|m| m.label == bins.label) else {
            continue;
        };
        let mut cells = vec![0.0; bins.cols() * bins.rows()];
        for s in &data.snapshots {
            for x in s.mobs.iter().filter(|x| x.group == g) {
                if let Some(cell) = bins.cell_of(x.pos[0], x.pos[2]) {
                    cells[cell] += 1.0;
                }
            }
        }
        let (cols, rows) = (bins.cols(), bins.rows());
        for row in 0..rows {
            for col in 0..cols {
                m.scalars.insert(
                    format!("bins.{}.{col}_{row}", bins.label),
                    cells[row * cols + col],
                );
            }
        }
    }
    for b in &scenario.blocks {
        let Some((_, histogram)) = data.blocks.iter().find(|(name, _)| *name == b.name) else {
            continue;
        };
        let count: u32 = histogram
            .iter()
            .filter(|(state, _)| block_id(state).starts_with(b.prefix.as_str()))
            .map(|(_, n)| *n)
            .sum();
        m.scalars
            .insert(format!("blocks.{}.count", b.name), f64::from(count));
    }
    let mut dead = 0.0;
    for (name, events, damage, is_dead) in &data.players {
        m.scalars
            .insert(format!("player.{name}.hurt_events"), f64::from(*events));
        m.scalars.insert(format!("player.{name}.damage"), *damage);
        dead += f64::from(u8::from(*is_dead));
    }
    if !data.players.is_empty() {
        m.scalars.insert("player.dead".to_owned(), dead);
    }
    for (name, broken) in &data.watches {
        m.scalars
            .insert(format!("watch.{name}.broken"), f64::from(u8::from(*broken)));
    }
    if data.watches.len() > 1 {
        let broken = data.watches.iter().filter(|(_, b)| *b).count();
        m.scalars.insert("watches.broken".to_owned(), broken as f64);
    }
    if let Some(rod) = scenario.bolts {
        let minutes = f64::from(scenario.seconds) / 60.0;
        let at_rod = data
            .bolts
            .iter()
            .filter(|b| {
                (b[0] - (f64::from(rod[0]) + 0.5)).abs() <= BOLT_AT_ROD
                    && (b[2] - (f64::from(rod[2]) + 0.5)).abs() <= BOLT_AT_ROD
            })
            .count();
        m.scalars
            .insert("strikes.total".to_owned(), data.bolts.len() as f64);
        m.scalars.insert(
            "strikes.per_minute".to_owned(),
            data.bolts.len() as f64 / minutes,
        );
        m.scalars.insert("strikes.rod".to_owned(), at_rod as f64);
    }
    for (name, count) in &data.sounds {
        m.scalars.insert(format!("sounds.{name}"), *count);
    }
    for (name, value) in &data.extra_metrics {
        m.scalars.insert(format!("report.{name}"), *value);
    }
    if scenario.raid {
        raid_metrics(&data.snapshots, &mut m);
    }
    // A sprinted run says nothing about the server's speed: no tick rate.
    let rates: Vec<f64> = data
        .snapshots
        .windows(2)
        .filter(|_| !data.sprinted)
        .filter(|w| w[1].wall - w[0].wall > 0.2)
        .map(|w| (w[1].t - w[0].t) * 20.0 / (w[1].wall - w[0].wall))
        .collect();
    if !rates.is_empty() {
        m.scalars.insert("perf.tps".to_owned(), mean(&rates));
    }
    m
}

/// The raider kinds the census counts for the `raid` family.
const RAIDER_KINDS: [&str; 6] = [
    "minecraft:pillager",
    "minecraft:vindicator",
    "minecraft:evoker",
    "minecraft:ravager",
    "minecraft:witch",
    "minecraft:illusioner",
];

/// The `raid` metric family (see the module documentation).
fn raid_metrics(snapshots: &[Snapshot], m: &mut RunMetrics) {
    let mut wave_time: Vec<f64> = Vec::new();
    // Waves that already spawned before the first snapshot have no known time.
    let mut previous_groups = snapshots.first().map_or(0, |s| {
        s.raids.iter().map(|r| r.groups_spawned).max().unwrap_or(0)
    });
    let mut waves_max = 0;
    let mut waves_end = 0;
    let mut heroes_max = 0;
    let mut heroes_end = 0;
    let mut health_max = 0.0_f64;
    let mut ticks_end = 0;
    let mut statuses: BTreeSet<String> = BTreeSet::new();
    let mut status_end: BTreeMap<String, f64> = BTreeMap::new();
    let mut raiders_previous = 0.0;
    let mut raiders_max: f64 = 0.0;
    let (mut waves_seen, mut waves_cleared) = (0.0, 0.0);
    let mut golems_max: f64 = 0.0;
    for s in snapshots {
        let groups = s.raids.iter().map(|r| r.groups_spawned).max().unwrap_or(0);
        if groups > previous_groups {
            for _ in previous_groups..groups {
                wave_time.push(s.t);
            }
            previous_groups = groups;
        }
        waves_max = waves_max.max(groups);
        waves_end = groups;
        let heroes = s
            .raids
            .iter()
            .map(|r| i32::try_from(r.heroes).unwrap_or(i32::MAX))
            .max()
            .unwrap_or(0);
        heroes_max = heroes_max.max(heroes);
        if !s.raids.is_empty() {
            heroes_end = heroes;
            health_max = health_max.max(
                s.raids
                    .iter()
                    .map(|r| f64::from(r.total_health))
                    .sum::<f64>(),
            );
            ticks_end = s.raids.iter().map(|r| r.ticks_active).max().unwrap_or(0);
            status_end.clear();
            for raid in &s.raids {
                statuses.insert(raid.status.clone());
                status_end.insert(raid.status.clone(), 1.0);
            }
        }
        let raiders: f64 = RAIDER_KINDS
            .iter()
            .map(|kind| s.census.get(*kind).copied().unwrap_or(0.0))
            .sum();
        if raiders_previous == 0.0 && raiders > 0.0 {
            waves_seen += 1.0;
        } else if raiders_previous > 0.0 && raiders == 0.0 {
            waves_cleared += 1.0;
        }
        raiders_previous = raiders;
        raiders_max = raiders_max.max(raiders);
        golems_max = golems_max.max(s.census.get("minecraft:iron_golem").copied().unwrap_or(0.0));
    }
    m.scalars
        .insert("raid.waves.max".to_owned(), f64::from(waves_max));
    m.scalars
        .insert("raid.waves.end".to_owned(), f64::from(waves_end));
    m.scalars
        .insert("raid.heroes.max".to_owned(), f64::from(heroes_max));
    m.scalars
        .insert("raid.heroes.end".to_owned(), f64::from(heroes_end));
    m.scalars.insert("raid.health.max".to_owned(), health_max);
    m.scalars
        .insert("raid.ticks.end".to_owned(), ticks_end as f64);
    for status in statuses {
        m.scalars.insert(format!("raid.status={status}.max"), 1.0);
        m.scalars.insert(
            format!("raid.status={status}.end"),
            status_end.get(&status).copied().unwrap_or(0.0),
        );
    }
    m.scalars.insert("raid.raiders.max".to_owned(), raiders_max);
    m.scalars.insert("raid.waves_seen".to_owned(), waves_seen);
    m.scalars
        .insert("raid.waves_cleared".to_owned(), waves_cleared);
    m.scalars.insert("raid.golems.max".to_owned(), golems_max);
    if wave_time.len() >= 2 {
        let intervals: Vec<f64> = wave_time.windows(2).map(|w| w[1] - w[0]).collect();
        m.scalars
            .insert("raid.mean_interval".to_owned(), mean(&intervals));
    }
    m.dists.insert("raid.wave_time".to_owned(), wave_time);
}

// =============================================================================================
// Comparison
// =============================================================================================

/// The Kolmogorov-Smirnov distance between two samples.
pub fn ks_distance(first: &[f64], second: &[f64]) -> f64 {
    let (mut left, mut right) = (first.to_vec(), second.to_vec());
    left.sort_by(f64::total_cmp);
    right.sort_by(f64::total_cmp);
    let (n_left, n_right) = (left.len() as f64, right.len() as f64);
    let (mut at_left, mut at_right, mut distance) = (0, 0, 0.0_f64);
    while at_left < left.len() && at_right < right.len() {
        let point = left[at_left].min(right[at_right]);
        while at_left < left.len() && left[at_left] <= point {
            at_left += 1;
        }
        while at_right < right.len() && right[at_right] <= point {
            at_right += 1;
        }
        distance = distance.max((at_left as f64 / n_left - at_right as f64 / n_right).abs());
    }
    distance
}

/// The Kolmogorov-Smirnov limit for samples of `n` and `m` values.
pub fn ks_limit(n: usize, m: usize, floor: f64) -> f64 {
    KS_COEFFICIENT * ((n + m) as f64 / (n as f64 * m as f64)).sqrt() + floor
}

/// Half the sum of the absolute differences of two share vectors.
pub fn total_variation(a: &[f64], b: &[f64]) -> f64 {
    0.5 * a.iter().zip(b).map(|(x, y)| (x - y).abs()).sum::<f64>()
}

/// The floor of a scalar metric's mean test.
#[allow(
    clippy::case_sensitive_file_extension_comparisons,
    reason = "metric names, not files"
)]
fn floor_of(name: &str, t: &Tolerances) -> f64 {
    if name.ends_with(".arrived") || name.ends_with(".share") {
        t.share_floor
    } else if name.ends_with(".mean_interval")
        || name.ends_with(".first_event")
        || name.ends_with(".mean_time_to_target")
        || name.ends_with(".mean_lap_time")
        || name.ends_with(".mean_child_age")
        || name.ends_with(".alive_time")
    {
        t.time_floor
    } else if name.ends_with(".mean_dist") || name.ends_with(".mean_displacement") {
        t.disp_floor
    } else if name.ends_with(".mean_travel") {
        t.travel_floor
    } else if name.starts_with("player.") && name.ends_with(".damage") {
        t.damage_floor
    } else {
        t.count_floor
    }
}

/// Whether a scalar a run lacks counts as 0 (census entries and tracked values that never
/// showed up).
fn zero_when_absent(name: &str) -> bool {
    name.starts_with("census.")
        || name
            .rsplit_once('.')
            .is_some_and(|(_, tail)| tail == "max" || tail == "end")
}

fn values(runs: &[RunMetrics], name: &str) -> Vec<f64> {
    runs.iter()
        .filter_map(|r| {
            r.scalars
                .get(name)
                .copied()
                .or_else(|| zero_when_absent(name).then_some(0.0))
        })
        .collect()
}

/// Fisher's exact test, two-sided: the probability, given `k1 + k2` successes over the two
/// samples, of a split at most as likely as `k1` of `n1` against `k2` of `n2`.
pub fn fisher_exact(k1: usize, n1: usize, k2: usize, n2: usize) -> f64 {
    fn ln_choose(n: usize, k: usize) -> f64 {
        (1..=k)
            .map(|i| ((n + 1 - i) as f64).ln() - (i as f64).ln())
            .sum()
    }
    let (total, successes) = (n1 + n2, k1 + k2);
    if n1 == 0 || n2 == 0 || successes == 0 || successes == total {
        return 1.0;
    }
    let ln_all = ln_choose(total, successes);
    let probability = |x: usize| (ln_choose(n1, x) + ln_choose(n2, successes - x) - ln_all).exp();
    let observed = probability(k1);
    let low = successes.saturating_sub(n2);
    let high = successes.min(n1);
    let p: f64 = (low..=high)
        .map(probability)
        .filter(|&q| q <= observed * (1.0 + 1e-7))
        .sum();
    p.min(1.0)
}

fn pooled(runs: &[RunMetrics], name: &str) -> Vec<f64> {
    runs.iter()
        .filter_map(|r| r.dists.get(name))
        .flatten()
        .copied()
        .collect()
}

fn summary(values: &[f64]) -> String {
    let (m, s) = mean_sd(values);
    format!("mean {m:.2} sd {s:.2} n {}", values.len())
}

/// The mobs comparison (see the module documentation).
pub fn compare_mobs(
    scenario: &MobScenario,
    runs: u32,
    sides: (&[RunMetrics], &[RunMetrics]),
    options: &DiffOptions,
    known: &KnownDifferences,
) -> DiffReport {
    compare_metrics(
        "mobs",
        &scenario.name,
        scenario.seconds,
        &scenario.tolerances,
        runs,
        sides,
        options,
        known,
    )
}

/// The differences of the metrics a document row excuses ([`KnownDifferences::metric`]), and
/// those rows.
#[derive(Default)]
struct KnownMetrics {
    found: AddedDifferences,
    rows: Vec<KnownDifference>,
}

/// Where a failing metric's example goes: `known`'s when `row` excuses the metric, else
/// `unknown`.
fn means_for<'a>(
    row: Option<&KnownDifference>,
    unknown: &'a mut AddedDifferences,
    known: &'a mut KnownMetrics,
) -> &'a mut AddedDifferences {
    if let Some(row) = row {
        if !known.rows.contains(row) {
            known.rows.push(row.clone());
        }
        &mut known.found
    } else {
        unknown
    }
}

/// ` (DIFFERENT)` for a failing metric, with the reason when a row excuses it.
fn verdict_mark(differs: bool, row: Option<&KnownDifference>) -> String {
    match (differs, row) {
        (false, _) => String::new(),
        (true, None) => " (DIFFERENT)".to_owned(),
        (true, Some(row)) => format!(" (DIFFERENT, KNOWN: {})", row.reason),
    }
}

/// Lists the excused metrics' differences as `category` (labelled with their rows) unless an
/// unknown difference already made that category.
fn add_known_metrics(
    report: &mut DiffReport,
    category: Category,
    known: KnownMetrics,
    options: &DiffOptions,
) {
    if known.found.count == 0 || report.category(category).is_some() {
        return;
    }
    let join = |field: fn(&KnownDifference) -> &str| {
        let mut parts: Vec<&str> = Vec::new();
        for row in &known.rows {
            if !parts.contains(&field(row)) {
                parts.push(field(row));
            }
        }
        parts.join("; ")
    };
    let row = KnownDifference {
        scope: known.rows[0].scope.clone(),
        category: known
            .rows
            .iter()
            .map(|r| r.category.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        reason: join(|r| &r.reason),
        status: join(|r| &r.status),
    };
    let mut examples = known.found.examples;
    examples.truncate(options.max_examples);
    report.categories.push(CategoryDiff {
        category,
        count: known.found.count,
        chunks_affected: 0,
        known: Some(row),
        examples,
    });
    report
        .categories
        .sort_by_key(|c| Category::ALL.iter().position(|a| *a == c.category));
}

/// The comparison of two servers' run metrics under `t`: the mean test, the distribution
/// tests and the tick rate test of the module documentation. A scalar named `report.*` is
/// only printed (a note), never judged (the natural-spawn scenarios list the kinds Plank does
/// not simulate yet that way).
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "one pass per test family, over everything a comparison needs"
)]
pub fn compare_metrics(
    kind: &str,
    title: &str,
    seconds: u32,
    t: &Tolerances,
    runs: u32,
    (paper, plank): (&[RunMetrics], &[RunMetrics]),
    options: &DiffOptions,
    known: &KnownDifferences,
) -> DiffReport {
    let names: BTreeSet<&String> = paper
        .iter()
        .chain(plank)
        .flat_map(|r| r.scalars.keys())
        .collect();
    let dist_names: BTreeSet<&String> = paper
        .iter()
        .chain(plank)
        .flat_map(|r| r.dists.keys())
        .collect();
    let heat_names: BTreeSet<&String> = paper
        .iter()
        .chain(plank)
        .flat_map(|r| r.heats.keys())
        .collect();
    let mut report = empty_report(
        Scope::Net,
        &format!("Mobs after `{title}`: Paper vs Plank"),
        ("paper", "plank"),
        names.len() + dist_names.len() + heat_names.len(),
    );
    let (mut means, mut dists, mut tps) = (
        AddedDifferences::default(),
        AddedDifferences::default(),
        AddedDifferences::default(),
    );
    let (mut known_means, mut known_dists) = (KnownMetrics::default(), KnownMetrics::default());
    let anywhere = ChunkCoord::new(0, 0);
    let example = |left: String, right: String, note: String| Example {
        chunk: anywhere,
        block: None,
        section: None,
        left,
        right,
        note: Some(note),
    };
    for name in names {
        let (a, b) = (values(paper, name), values(plank, name));
        if name.starts_with("report.") {
            report.notes.push(format!(
                "{name} (reported, not judged): Paper {}; Plank {}",
                summary(&a),
                summary(&b)
            ));
            continue;
        }
        if name == "perf.tps" {
            let ((ma, sa), (mb, sb)) = (mean_sd(&a), mean_sd(&b));
            let pooled_sd = f64::midpoint(sa * sa, sb * sb).sqrt();
            let allowed = 3.0 * pooled_sd + t.tps_floor;
            let slow = !a.is_empty() && !b.is_empty() && mb < ma - allowed;
            report.notes.push(format!(
                "perf.tps: Paper {}; Plank {}; Plank may be {allowed:.2} below Paper{}",
                summary(&a),
                summary(&b),
                if slow { " (TOO SLOW)" } else { "" }
            ));
            if slow {
                tps.push(example(
                    format!("{ma:.2}"),
                    format!("{mb:.2}"),
                    format!("ticks per second, allowed gap {allowed:.2}"),
                ));
            }
            continue;
        }
        let conditional = a.len() < paper.len() || b.len() < plank.len();
        if conditional && (a.len() < MIN_DEFINED_RUNS || b.len() < MIN_DEFINED_RUNS) {
            let p = fisher_exact(a.len(), paper.len(), b.len(), plank.len());
            let differs = p < PRESENCE_ALPHA;
            let row = known.metric(kind, title, name);
            report.notes.push(format!(
                "{name}: defined in {}/{} Paper runs and {}/{} Plank runs, too few to compare                  values; presence p {p:.3}{}",
                a.len(),
                paper.len(),
                b.len(),
                plank.len(),
                verdict_mark(differs, row)
            ));
            if differs {
                means_for(row, &mut means, &mut known_means).push(example(
                    format!("{}/{} runs", a.len(), paper.len()),
                    format!("{}/{} runs", b.len(), plank.len()),
                    format!("{name} defined in a different share of runs (presence p {p:.4})"),
                ));
            }
            continue;
        }
        let floor = floor_of(name, t);
        let agree = if a.is_empty() || b.is_empty() {
            false
        } else {
            means_agree(&a, &b, floor)
        };
        let row = known.metric(kind, title, name);
        report.notes.push(format!(
            "{name}: Paper {}; Plank {}; floor {floor}{}",
            summary(&a),
            summary(&b),
            verdict_mark(!agree, row)
        ));
        if !agree {
            means_for(row, &mut means, &mut known_means).push(example(
                summary(&a),
                summary(&b),
                format!("{name} (three pooled standard deviations plus {floor})"),
            ));
        }
    }
    for name in dist_names {
        let (a, b) = (pooled(paper, name), pooled(plank, name));
        if a.len() < MIN_SAMPLES || b.len() < MIN_SAMPLES {
            report.notes.push(format!(
                "{name}: not judged, {} values on Paper and {} on Plank (fewer than {MIN_SAMPLES})",
                a.len(),
                b.len()
            ));
            continue;
        }
        let (d, limit) = (ks_distance(&a, &b), ks_limit(a.len(), b.len(), t.ks_floor));
        let fail = d > limit;
        let row = known.metric(kind, title, name);
        report.notes.push(format!(
            "{name}: KS {d:.3} of limit {limit:.3}; Paper {}; Plank {}{}",
            summary(&a),
            summary(&b),
            verdict_mark(fail, row)
        ));
        if fail {
            means_for(row, &mut dists, &mut known_dists).push(example(
                summary(&a),
                summary(&b),
                format!("{name}: KS distance {d:.3} above {limit:.3}"),
            ));
        }
    }
    for name in heat_names {
        let mean_map = |runs: &[RunMetrics]| -> Vec<f64> {
            let maps: Vec<&Vec<f64>> = runs.iter().filter_map(|r| r.heats.get(name)).collect();
            let cells = maps.iter().map(|m| m.len()).max().unwrap_or(0);
            (0..cells)
                .map(|c| {
                    mean(
                        &maps
                            .iter()
                            .filter_map(|m| m.get(c).copied())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect()
        };
        let (a, b) = (mean_map(paper), mean_map(plank));
        let tv = total_variation(&a, &b);
        let fail = tv > t.heat_tv;
        let worst = a
            .iter()
            .zip(&b)
            .enumerate()
            .max_by(|p, q| (p.1.0 - p.1.1).abs().total_cmp(&(q.1.0 - q.1.1).abs()))
            .map_or_else(String::new, |(cell, (x, y))| {
                format!("cell {cell}: Paper {x:.3}, Plank {y:.3}")
            });
        let row = |m: &[f64]| {
            m.iter()
                .map(|v| format!("{v:.2}"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let excuse = known.metric(kind, title, name);
        report.notes.push(format!(
            "heat {name}: total variation {tv:.3} of limit {}{}; largest gap {worst}; Paper [{}]; Plank [{}]",
            t.heat_tv,
            verdict_mark(fail, excuse),
            row(&a),
            row(&b)
        ));
        if fail {
            means_for(excuse, &mut dists, &mut known_dists).push(example(
                format!("heat map of {name}"),
                format!("total variation {tv:.3}"),
                format!("{name}: above {}; {worst}", t.heat_tv),
            ));
        }
    }
    for (category, found) in [
        (Category::MobsMean, means),
        (Category::MobsDistribution, dists),
        (Category::MobsTps, tps),
    ] {
        add_category(&mut report, category, found, options, known);
    }
    // Known metrics last: they only make a category of their own when no unknown metric
    // already did, so one unknown difference keeps the verdict DIFFERENT.
    for (category, found) in [
        (Category::MobsMean, known_means),
        (Category::MobsDistribution, known_dists),
    ] {
        add_known_metrics(&mut report, category, found, options);
    }
    report.notes.push(format!(
        "{runs} runs per server of {} s; floors: count {}, displacement {}, travel {}, time {}, \
         share {}, ks {}, heat tv {}, tps {}, damage {}",
        seconds,
        t.count_floor,
        t.disp_floor,
        t.travel_floor,
        t.time_floor,
        t.share_floor,
        t.ks_floor,
        t.heat_tv,
        t.tps_floor,
        t.damage_floor
    ));
    if runs < 3 {
        report.notes.push(
            "fewer than three runs: the standard deviations are unreliable, only the floors judge"
                .to_owned(),
        );
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_sit_on_a_grid_of_game_time() {
        // The first at the start, then every interval whatever a flush adds to a tick.
        assert_eq!(next_snapshot_tick(100, 40, None), 100);
        assert_eq!(next_snapshot_tick(100, 40, Some(100)), 140);
        assert_eq!(next_snapshot_tick(100, 40, Some(141)), 180);
        assert_eq!(next_snapshot_tick(100, 40, Some(179)), 180);
        assert_eq!(next_snapshot_tick(100, 40, Some(230)), 260);
    }

    #[test]
    fn a_sprinted_run_has_no_tick_rate() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        assert!(s.sprint_blocker().is_none());
        let mut snapshots = vec![Snapshot::default(), Snapshot::default()];
        snapshots[1].t = 10.0;
        snapshots[1].wall = 1.0;
        let mut data = RunData {
            snapshots,
            ..RunData::default()
        };
        assert!(derive(&s, &data).scalars.contains_key("perf.tps"));
        data.sprinted = true;
        assert!(!derive(&s, &data).scalars.contains_key("perf.tps"));
    }

    const SCENARIO: &str = "\
name test
runs 3
seconds 60
snapshot 5
stand 24 -60 24 tough
fill 14 -60 14 34 -60 14 minecraft:oak_fence
mob cows minecraft:cow 4 24 -60 24 0 6 {InLove:600}
mob zombies minecraft:zombie 2 20 -60 20 2 3
target zombies 24 -60 24 2
heat cows 14 14 20 20 4
mark 30
track cows InLove x
boss zombies
blocks field sculk 14 -61 14 20 -55 20
watch gate 14 -60 14
rate item minecraft:egg
census_track minecraft:cow variant *
census_age minecraft:cow
states hive bee_nest 14 -61 14 20 -55 20
owner cows 1 10
lap zombies 24 24 2
collide cows zombies 3
mob_items zombies
bins cows 14 14 20 20 4
at 30 time set 1000
trigger effect give @a minecraft:speed 100 1
difficulty hard
ks_floor 0.2
";

    #[test]
    fn parses_and_defaults() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        assert_eq!((s.name.as_str(), s.runs, s.seconds), ("test", 3, 60));
        assert_eq!(s.stands[0].mode, Mode::Tough);
        assert_eq!(s.mobs.len(), 2);
        assert_eq!(s.mobs[0].nbt, "InLove:600");
        assert_eq!(s.heats[0].cols() * s.heats[0].rows(), 25);
        assert_eq!(s.timed, [(30, "time set 1000".to_owned())]);
        assert_eq!(s.bosses, ["zombies"]);
        assert_eq!(
            s.blocks,
            vec![BlockCount {
                name: "field".to_owned(),
                prefix: "sculk".to_owned(),
                min: [14, -61, 14],
                max: [20, -55, 20]
            }]
        );
        assert!((s.tolerances.ks_floor - 0.2).abs() < 1e-9);
        assert!((s.tolerances.heat_tv - 0.30).abs() < 1e-9);
        assert_eq!(s.rates, ["item minecraft:egg"]);
        assert_eq!(s.census_tracks[0].entity, "minecraft:cow");
        assert_eq!(s.census_tracks[0].value, "*");
        assert_eq!(s.census_ages, ["minecraft:cow"]);
        assert_eq!(s.states[0].prefix, "bee_nest");
        assert_eq!(s.states[0].min, [14, -61, 14]);
        assert_eq!(s.owners[0].stand, 1);
        assert!((s.owners[0].jump - 10.0).abs() < 1e-9);
        assert_eq!(s.laps[0].radius, 2.0);
        assert_eq!(s.collisions[0].second, "zombies");
        assert_eq!(s.mob_items, ["zombies"]);
        assert_eq!(s.bins[0].cols() * s.bins[0].rows(), 25);
        s.check(6).unwrap();
        assert!(s.check(2).is_err());
        assert_eq!(s.built_at([20, -60, 14]), Some("minecraft:oak_fence"));
        assert_eq!(s.settings_commands().last().unwrap(), "difficulty hard");
    }

    #[test]
    fn malformed_scenarios_are_refused() {
        let error = |text: &str| format!("{:#}", MobScenario::parse(text, "x").unwrap_err());
        assert!(error(&SCENARIO.replace("seconds 60\n", "")).contains("no `seconds`"));
        assert!(error(&SCENARIO.replace("stand 24 -60 24 tough\n", "")).contains("no `stand`"));
        assert!(
            error(&SCENARIO.replace("target zombies", "target ghosts")).contains("unknown group")
        );
        assert!(error(&SCENARIO.replace("at 30", "at 90")).contains("after the end"));
        assert!(error(&format!("{SCENARIO}bogus 1\n")).contains("unknown key"));
        assert!(
            error(&format!("{SCENARIO}fill 1 -60 1 2 -60 2 minecraft:stone\n"))
                .contains("builds come first")
        );
        assert!(error(&SCENARIO.replace("{InLove:600}", "InLove:600")).contains("NBT"));
        assert!(error(&SCENARIO.replace("owner cows 1 10", "owner cows 2 10")).contains("stand 2"));
        assert!(error(&SCENARIO.replace("lap zombies", "lap ghosts")).contains("unknown group"));
        assert!(
            error(&SCENARIO.replace(
                "states hive bee_nest 14 -61 14 20 -55 20",
                "states hive bee_nest 14 -61 14"
            ))
            .contains("`states` takes")
        );
        assert!(
            error(&SCENARIO.replace("census_track minecraft:cow", "census_track cow"))
                .contains("census entity")
        );
        assert!(error(&format!("{SCENARIO}bins grid 0 0 10 10 0\n")).contains("positive size"));
    }

    #[test]
    fn summons_are_deterministic_and_inside_the_ring() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        let zombies = &s.mobs[1];
        for i in 0..zombies.count {
            let [x, _, z] = zombies.spawn_point(i);
            let r = (x - 20.5).hypot(z - 20.5);
            assert!((2.0..=3.0).contains(&r), "{r}");
        }
        assert_eq!(s.mobs[0].summon(0, 1), s.mobs[0].summon(0, 1),);
        assert!(
            s.mobs[0]
                .summon(0, 1)
                .contains("Tags:[\"wl_0_1\"],PersistenceRequired:1b,InLove:600")
        );
        assert_eq!(parse_tag("wl_3_17"), Some((3, 17)));
        assert_eq!(parse_tag("other"), None);
    }

    #[test]
    fn shipped_scenarios_parse() {
        let dir = scenarios_dir();
        let mut found = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "txt") {
                let s = MobScenario::load(&path).unwrap();
                s.check(6).unwrap();
                found += 1;
            }
        }
        assert_eq!(
            found, 14,
            "pasture, siege, maze, herd, storm, village_day, trade_hall, raid, dragon_fight, deep_dark, wither_build, farm, pets and rails"
        );
    }

    #[test]
    fn ks_and_variation() {
        let a = [1.0, 2.0, 3.0, 4.0, 5.0];
        assert!(ks_distance(&a, &a).abs() < 1e-12);
        assert!((ks_distance(&a, &[10.0, 11.0, 12.0]) - 1.0).abs() < 1e-12);
        let shifted = [3.0, 4.0, 5.0, 6.0, 7.0];
        assert!((ks_distance(&a, &shifted) - 0.4).abs() < 1e-12);
        assert!(ks_limit(10, 10, 0.1) > 0.1 + 0.8);
        assert!((total_variation(&[0.5, 0.5], &[1.0, 0.0]) - 0.5).abs() < 1e-12);
    }

    fn snapshot(t: f64, mobs: &[(usize, u32, f64, f64)]) -> Snapshot {
        Snapshot {
            t,
            wall: t,
            mobs: mobs
                .iter()
                .map(|&(group, index, x, z)| MobSample {
                    group,
                    index,
                    pos: [x, -60.0, z],
                    uuid: None,
                    strings: BTreeMap::new(),
                    nbt: Compound::new(),
                    items: BTreeMap::new(),
                })
                .collect(),
            census: BTreeMap::from([("item minecraft:egg".to_owned(), 2.0)]),
            raids: Vec::new(),
            census_samples: Vec::new(),
            stands: vec![Some([24.0, -60.0, 24.0])],
        }
    }

    #[test]
    fn derives_the_metric_families() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        let data = RunData {
            snapshots: vec![
                snapshot(
                    0.0,
                    &[(0, 0, 15.0, 15.0), (1, 0, 20.5, 20.5), (1, 1, 20.5, 21.5)],
                ),
                snapshot(
                    30.0,
                    &[(0, 0, 19.0, 15.0), (1, 0, 24.5, 24.5), (1, 1, 22.0, 22.0)],
                ),
                snapshot(60.0, &[(0, 0, 19.0, 19.0), (1, 0, 24.5, 24.5)]),
            ],
            players: vec![("Mob1".to_owned(), 2, 4.0, false)],
            watches: vec![("gate".to_owned(), true)],
            blocks: vec![(
                "field".to_owned(),
                BTreeMap::from([
                    ("minecraft:sculk".to_owned(), 3),
                    (
                        "minecraft:sculk_sensor[sculk_sensor_phase=active]".to_owned(),
                        1,
                    ),
                    ("minecraft:stone".to_owned(), 5),
                ]),
            )],
            states: Vec::new(),
            bolts: Vec::new(),
            sounds: BTreeMap::new(),
            extra_metrics: BTreeMap::new(),
            failures: Vec::new(),
            sprinted: false,
        };
        let m = derive(&s, &data);
        assert_eq!(m.scalars["cows.survivors"], 1.0);
        assert_eq!(m.scalars["zombies.survivors"], 1.0);
        assert_eq!(m.scalars["zombies.survivors@30"], 2.0);
        // The boss metrics: two summoned, one left; alive through the last snapshot.
        assert_eq!(m.scalars["zombies.destroyed"], 1.0);
        assert_eq!(m.scalars["zombies.alive_time"], 60.0);
        // The census keeps its end value and gains the maximum over the snapshots.
        assert_eq!(m.scalars["census.item minecraft:egg"], 2.0);
        assert_eq!(m.scalars["census.item minecraft:egg.max"], 2.0);
        // The block box counts every state of the prefix, properties ignored.
        assert_eq!(m.scalars["blocks.field.count"], 4.0);
        assert!((m.scalars["cows.mean_displacement"] - 4.0_f64.hypot(4.0)).abs() < 1e-9);
        assert!((m.scalars["cows.mean_travel"] - 8.0).abs() < 1e-9);
        assert_eq!(m.scalars["zombies.arrived"], 0.5);
        assert_eq!(m.dists["zombies.time_to_target"], [30.0]);
        assert_eq!(m.scalars["census.item minecraft:egg"], 2.0);
        assert_eq!(m.scalars["player.Mob1.damage"], 4.0);
        assert_eq!(m.scalars["watch.gate.broken"], 1.0);
        assert!((m.scalars["perf.tps"] - 20.0).abs() < 1e-9);
        let heat = &m.heats["cows"];
        assert_eq!(heat.len(), 25);
        assert!((heat.iter().sum::<f64>() - 1.0).abs() < 1e-9);
        // The position bins are raw counts: one cow-snapshot per visited cell.
        assert_eq!(m.scalars["bins.cows.0_0"], 1.0);
        assert_eq!(m.scalars["bins.cows.1_0"], 1.0);
        assert_eq!(m.scalars["bins.cows.1_1"], 1.0);
        // The pet distance to the stand at (24, -60, 24).
        let expected = (9.0_f64.hypot(9.0) + 5.0_f64.hypot(9.0) + 5.0_f64.hypot(5.0)) / 3.0;
        assert!((m.scalars["owner.cows.mean_dist"] - expected).abs() < 1e-9);
        assert_eq!(m.scalars["owner.cows.teleports"], 0.0);
    }

    fn census_sample(id: &str, fields: &[(&str, &str)], age: Option<f64>) -> CensusSample {
        CensusSample {
            id: id.to_owned(),
            fields: fields
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            nums: age.map_or_else(BTreeMap::new, |a| BTreeMap::from([("Age".to_owned(), a)])),
        }
    }

    #[test]
    fn derives_the_m11d_metric_families() {
        let text = format!(
            "{}lap cows 15 15 2\n",
            SCENARIO.replace("collide cows zombies 3", "collide cows zombies 10")
        );
        let s = MobScenario::parse(&text, "x").unwrap();
        let mut first = snapshot(0.0, &[(0, 0, 15.0, 15.0), (1, 0, 20.5, 20.5)]);
        first.stands = vec![Some([15.0, -60.0, 15.0])];
        first.census_samples = vec![
            census_sample("minecraft:cow", &[("variant", "temperate")], Some(-2400.0)),
            census_sample("minecraft:cow", &[("variant", "cold")], Some(-1200.0)),
        ];
        first.mobs[1].items = BTreeMap::from([("minecraft:cobblestone".to_owned(), 4.0)]);
        let mut middle = snapshot(30.0, &[(0, 0, 25.0, 15.0), (1, 0, 24.5, 24.5)]);
        middle.stands.clone_from(&first.stands);
        middle.census_samples = vec![census_sample(
            "minecraft:cow",
            &[("variant", "temperate")],
            Some(-1200.0),
        )];
        middle.mobs[1].items = BTreeMap::from([("minecraft:cobblestone".to_owned(), 8.0)]);
        let mut far = snapshot(60.0, &[(0, 0, 25.0, 25.0), (1, 0, 24.5, 24.5)]);
        far.stands.clone_from(&first.stands);
        far.census_samples = vec![census_sample(
            "minecraft:cow",
            &[("variant", "cold")],
            Some(-600.0),
        )];
        far.mobs[1].items = BTreeMap::from([("minecraft:cobblestone".to_owned(), 12.0)]);
        let mut last = snapshot(90.0, &[(0, 0, 15.0, 15.0), (1, 0, 24.5, 24.5)]);
        last.stands.clone_from(&first.stands);
        last.mobs[1].items = BTreeMap::from([("minecraft:cobblestone".to_owned(), 12.0)]);
        let data = RunData {
            snapshots: vec![first, middle, far, last],
            states: vec![(
                "hive".to_owned(),
                BTreeMap::from([
                    (
                        "minecraft:bee_nest[facing=north,honey_level=3]".to_owned(),
                        1,
                    ),
                    ("minecraft:oak_fence".to_owned(), 2),
                ]),
            )],
            ..RunData::default()
        };
        let m = derive(&s, &data);
        // Births per minute from the census maximum of a 90 s run.
        assert!((m.scalars["census.item minecraft:egg.per_minute"] - 2.0 / 1.5).abs() < 1e-9);
        // Child variants and ages (Age in ticks, the metric in seconds).
        assert_eq!(m.scalars["census.minecraft:cow.variant=temperate.max"], 1.0);
        assert_eq!(m.scalars["census.minecraft:cow.variant=temperate.end"], 0.0);
        assert_eq!(m.scalars["census.minecraft:cow.variant=cold.max"], 1.0);
        assert_eq!(m.scalars["census.minecraft:cow.children"], 2.0);
        assert!((m.scalars["census.minecraft:cow.mean_child_age"] - 67.5).abs() < 1e-9);
        // Honey level: only the bee nest state of the prefix.
        assert_eq!(
            m.scalars["states.hive.bee_nest[facing=north,honey_level=3]"],
            1.0
        );
        assert!(!m.scalars.contains_key("states.hive.oak_fence"));
        // Pet distance and teleports (the last jump of 14.1 blocks ends at the stand).
        let expected = (10.0 + 10.0_f64.hypot(10.0)) / 4.0;
        assert!((m.scalars["owner.cows.mean_dist"] - expected).abs() < 1e-9);
        assert_eq!(m.scalars["owner.cows.teleports"], 1.0);
        // One lap around (15, 15): back inside at 90 s.
        assert_eq!(m.scalars["laps.cows.count"], 1.0);
        assert_eq!(m.scalars["laps.cows.mean_lap_time"], 90.0);
        // Collision pairs: one cow-zombie pair in three snapshots.
        assert_eq!(m.scalars["collisions.cows_zombies"], 3.0);
        assert_eq!(m.scalars["collisions.cows_zombies.max"], 1.0);
        // The hopper cart's item units.
        assert_eq!(m.scalars["items.zombies.minecraft:cobblestone.max"], 12.0);
        assert_eq!(m.scalars["items.zombies.minecraft:cobblestone.end"], 12.0);
    }

    #[test]
    fn bolts_and_per_run_keys_parse() {
        let text = format!("{SCENARIO}bolts 30 -60 30\nper_run cows.travel zombies.travel\n");
        let s = MobScenario::parse(&text, "x").unwrap();
        assert_eq!(s.bolts, Some([30, -60, 30]));
        assert_eq!(s.per_run, ["cows.travel", "zombies.travel"]);
        let error = |text: &str| format!("{:#}", MobScenario::parse(text, "x").unwrap_err());
        assert!(error(&format!("{text}bolts 1 2 3\n")).contains("twice"));
        assert!(error(&format!("{SCENARIO}per_run travel\n")).contains("not a distribution"));
        assert!(MobScenario::parse(&format!("{SCENARIO}bolts 1 2\n"), "x").is_err());
    }

    #[test]
    fn per_run_distributions_are_not_pooled() {
        let text = format!("{SCENARIO}per_run cows.travel\n");
        let s = MobScenario::parse(&text, "x").unwrap();
        let data = RunData {
            snapshots: vec![
                snapshot(0.0, &[(0, 0, 15.0, 15.0), (1, 0, 20.5, 20.5)]),
                snapshot(60.0, &[(0, 0, 19.0, 15.0), (1, 0, 24.5, 24.5)]),
            ],
            ..RunData::default()
        };
        let m = derive(&s, &data);
        // The per-run mean stays, the pooled sample of the named distribution goes.
        assert!((m.scalars["cows.mean_travel"] - 4.0).abs() < 1e-9);
        assert!(!m.dists.contains_key("cows.travel"));
        assert!(m.dists.contains_key("cows.displacement"));
        assert!(m.dists.contains_key("zombies.travel"));
    }

    #[test]
    fn strikes_count_the_bolts_and_those_at_the_rod() {
        let text = format!("{SCENARIO}bolts 30 -60 30\n");
        let s = MobScenario::parse(&text, "x").unwrap();
        let data = RunData {
            snapshots: vec![snapshot(0.0, &[]), snapshot(60.0, &[])],
            bolts: vec![
                [30.5, -60.0, 30.5],
                [30.5, -60.0, 30.5],
                [31.0, -60.0, 29.9],
                [90.0, -60.0, 12.0],
            ],
            watches: vec![("a".to_owned(), true), ("b".to_owned(), false)],
            ..RunData::default()
        };
        let m = derive(&s, &data);
        assert_eq!(m.scalars["strikes.total"], 4.0);
        assert_eq!(m.scalars["strikes.rod"], 3.0);
        assert!((m.scalars["strikes.per_minute"] - 4.0).abs() < 1e-9);
        assert_eq!(m.scalars["watches.broken"], 1.0);
    }

    #[test]
    fn flags_track_as_numbers() {
        let mut sample = MobSample {
            group: 0,
            index: 0,
            pos: [0.0; 3],
            uuid: None,
            strings: BTreeMap::new(),
            nbt: Compound::new(),
            items: BTreeMap::new(),
        };
        sample.strings.insert("powered".to_owned(), "1".to_owned());
        let s = MobScenario::parse(&format!("{SCENARIO}track cows powered 1\n"), "x").unwrap();
        let mut first = snapshot(0.0, &[]);
        first.mobs.push(sample.clone());
        let mut last = snapshot(60.0, &[]);
        last.mobs.push(sample);
        let data = RunData {
            snapshots: vec![first, last],
            ..RunData::default()
        };
        let m = derive(&s, &data);
        assert_eq!(m.scalars["cows.powered=1.max"], 1.0);
        assert_eq!(m.scalars["cows.powered=1.end"], 1.0);
    }

    #[test]
    fn saved_uuid_folds_four_words() {
        assert_eq!(
            saved_uuid(&Tag::IntArray(vec![1, 2, -1, 0])),
            Some(1_u128 << 96 | 2 << 64 | 0xFFFF_FFFF_u128 << 32)
        );
        assert_eq!(saved_uuid(&Tag::IntArray(vec![1, 2])), None);
        assert_eq!(saved_uuid(&Tag::String("x".to_owned())), None);
    }

    #[test]
    fn village_keys_parse() {
        let text = format!(
            "{SCENARIO}professions cows\ntrades cows\nmemories cows home job_site\n\
             sounds block.bell.resonate event.raid.horn\nraid\ntrade Mob1 cows 3\n"
        );
        let s = MobScenario::parse(&text, "x").unwrap();
        assert_eq!(s.professions, ["cows"]);
        assert_eq!(s.trades, ["cows"]);
        assert_eq!(s.memories[0].1, ["home", "job_site"]);
        assert_eq!(
            s.sounds,
            [
                "block.bell.resonate".to_owned(),
                "event.raid.horn".to_owned()
            ]
        );
        assert!(s.raid);
        assert_eq!(s.traders[0].stand, 0);
        assert_eq!(s.traders[0].interval, 3);
        let error = |text: &str| format!("{:#}", MobScenario::parse(text, "x").unwrap_err());
        assert!(error(&format!("{SCENARIO}trade Mob2 cows\n")).contains("stand"));
        assert!(error(&format!("{SCENARIO}trade Mob1 ghosts\n")).contains("unknown group"));
        assert!(error(&format!("{SCENARIO}professions ghosts\n")).contains("unknown group"));
        assert!(error(&format!("{SCENARIO}raid\nraid\n")).contains("twice"));
        assert!(error(&format!("{SCENARIO}sounds\n")).contains("takes names"));
    }

    /// A villager sample with the saved keys the village metrics read.
    fn villager(
        index: u32,
        profession: &str,
        level: i32,
        uses: i32,
        memory: Option<&str>,
    ) -> MobSample {
        let mut nbt = Compound::new();
        nbt.insert(
            "VillagerData",
            Tag::Compound(
                Compound::new()
                    .with("profession", format!("minecraft:{profession}"))
                    .with("level", level),
            ),
        );
        nbt.insert(
            "Offers",
            Tag::Compound(Compound::new().with(
                "Recipes",
                Tag::List(vec![Tag::Compound(
                    Compound::new().with("uses", uses).with("maxUses", 12),
                )]),
            )),
        );
        nbt.insert("RestocksToday", 2);
        nbt.insert("Xp", 15);
        let mut memories = Compound::new();
        if let Some(memory) = memory {
            memories.insert(
                format!("minecraft:{memory}"),
                Tag::Compound(Compound::new().with("value", Compound::new())),
            );
        }
        nbt.insert(
            "Brain",
            Tag::Compound(Compound::new().with("memories", memories)),
        );
        MobSample {
            group: 0,
            index,
            pos: [0.0; 3],
            uuid: None,
            strings: BTreeMap::new(),
            nbt,
            items: BTreeMap::new(),
        }
    }

    #[test]
    fn village_metrics_read_nested_data() {
        let text =
            format!("{SCENARIO}professions cows\nmemories cows home job_site\ntrades cows\n");
        let s = MobScenario::parse(&text, "x").unwrap();
        let mut first = snapshot(0.0, &[]);
        first.mobs = vec![
            villager(0, "farmer", 1, 0, Some("home")),
            villager(1, "farmer", 1, 0, None),
        ];
        let mut last = snapshot(60.0, &[]);
        last.mobs = vec![
            villager(0, "farmer", 2, 5, Some("home")),
            villager(1, "librarian", 1, 2, Some("job_site")),
        ];
        let data = RunData {
            snapshots: vec![first, last],
            ..RunData::default()
        };
        let m = derive(&s, &data);
        assert_eq!(m.scalars["cows.profession=farmer.max"], 2.0);
        assert_eq!(m.scalars["cows.profession=farmer.end"], 1.0);
        assert_eq!(m.scalars["cows.profession=librarian.max"], 1.0);
        assert_eq!(m.scalars["cows.level.max"], 2.0);
        assert_eq!(m.scalars["cows.level.end"], 2.0);
        assert_eq!(m.scalars["cows.memory=home.max"], 1.0);
        assert_eq!(m.scalars["cows.memory=home.end"], 1.0);
        assert_eq!(m.scalars["cows.memory=job_site.end"], 1.0);
        assert_eq!(m.scalars["cows.trades.max"], 7.0);
        assert_eq!(m.scalars["cows.trades.end"], 7.0);
        assert_eq!(m.scalars["cows.trades.done"], 7.0);
        assert_eq!(m.scalars["cows.restocks.max"], 2.0);
        assert_eq!(m.scalars["cows.xp.end"], 15.0);
    }

    #[test]
    fn raid_metrics_read_waves_and_status() {
        let s = MobScenario::parse(&format!("{SCENARIO}raid\n"), "x").unwrap();
        let raid = |groups: i32, status: &str, heroes: usize| RaidRecord {
            id: 2,
            groups_spawned: groups,
            group_count: 5,
            status: status.to_owned(),
            heroes,
            ticks_active: 100,
            total_health: 30.0,
        };
        let mut first = snapshot(0.0, &[]);
        first.raids = vec![raid(1, "ongoing", 0)];
        first.census = BTreeMap::from([("minecraft:pillager".to_owned(), 2.0)]);
        let mut second = snapshot(30.0, &[]);
        second.raids = vec![raid(2, "ongoing", 0)];
        second.census = BTreeMap::from([("minecraft:pillager".to_owned(), 1.0)]);
        let mut third = snapshot(45.0, &[]);
        third.raids = vec![raid(3, "victory", 1)];
        third.census = BTreeMap::new();
        let data = RunData {
            snapshots: vec![first, second, third],
            ..RunData::default()
        };
        let m = derive(&s, &data);
        assert_eq!(m.scalars["raid.waves.max"], 3.0);
        assert_eq!(m.scalars["raid.waves.end"], 3.0);
        assert_eq!(m.scalars["raid.status=victory.max"], 1.0);
        assert_eq!(m.scalars["raid.status=victory.end"], 1.0);
        assert_eq!(m.scalars["raid.status=ongoing.max"], 1.0);
        assert_eq!(m.scalars["raid.status=ongoing.end"], 0.0);
        assert_eq!(m.scalars["raid.heroes.end"], 1.0);
        assert_eq!(m.scalars["raid.waves_seen"], 1.0);
        assert_eq!(m.scalars["raid.waves_cleared"], 1.0);
        assert_eq!(m.dists["raid.wave_time"], [30.0, 45.0]);
        assert!((m.scalars["raid.mean_interval"] - 15.0).abs() < 1e-9);
        assert_eq!(m.scalars["raid.golems.max"], 0.0);
    }

    fn runs(shift: f64, n: usize) -> Vec<RunMetrics> {
        (0..n)
            .map(|i| {
                let jitter = (i % 3) as f64 * 0.1;
                RunMetrics {
                    scalars: BTreeMap::from([
                        ("cows.survivors".to_owned(), 8.0 + shift + jitter),
                        ("perf.tps".to_owned(), 20.0 - shift),
                    ]),
                    dists: BTreeMap::from([(
                        "cows.displacement".to_owned(),
                        (0..10).map(|k| f64::from(k) + shift * 3.0).collect(),
                    )]),
                    heats: BTreeMap::from([(
                        "cows".to_owned(),
                        vec![0.5 + shift / 10.0, 0.5 - shift / 10.0],
                    )]),
                }
            })
            .collect()
    }

    /// Ten runs per side, each holding `metrics` (name, value) as scalars.
    fn scalar_runs(metrics: &[(&str, f64)]) -> Vec<RunMetrics> {
        (0..10)
            .map(|i| RunMetrics {
                scalars: metrics
                    .iter()
                    .map(|(n, v)| ((*n).to_owned(), v + f64::from(i) * 0.01))
                    .collect(),
                ..RunMetrics::default()
            })
            .collect()
    }

    #[test]
    fn a_known_metric_gives_known_only_and_an_unknown_one_still_fails() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        let options = DiffOptions::default();
        let known = KnownDifferences::parse(
            "## World lab\n| Scope | Category | Reason | Status |\n|---|---|---|---|\n\
             | mobs:x | `spawn.water.mean_dist` | nautiluses | M11d |\n",
        );
        let judge = |known: &KnownDifferences, scenario: &str, plank: &[(&str, f64)]| {
            compare_metrics(
                "mobs",
                scenario,
                s.seconds,
                &s.tolerances,
                10,
                (
                    &scalar_runs(&[("spawn.water.mean_dist", 50.0), ("other", 5.0)]),
                    &scalar_runs(plank),
                ),
                &options,
                known,
            )
        };
        // Only the known metric differs: KNOWN_ONLY, and it is still printed with its numbers.
        let report = judge(
            &known,
            "x",
            &[("spawn.water.mean_dist", 500.0), ("other", 5.0)],
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::KnownOnly);
        let mean = report.category(Category::MobsMean).unwrap();
        assert_eq!(mean.known.as_ref().unwrap().reason, "nautiluses");
        assert!(report.notes.iter().any(|n| {
            n.starts_with("spawn.water.mean_dist: Paper mean 50.04")
                && n.contains("(DIFFERENT, KNOWN: nautiluses)")
        }));
        // An unknown metric differing as well: DIFFERENT.
        let report = judge(
            &known,
            "x",
            &[("spawn.water.mean_dist", 500.0), ("other", 900.0)],
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::Different);
        // The row of another scenario does not apply.
        let report = judge(
            &known,
            "y",
            &[("spawn.water.mean_dist", 500.0), ("other", 5.0)],
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::Different);
        // Nothing differs: EQUAL.
        let report = judge(
            &known,
            "x",
            &[("spawn.water.mean_dist", 50.0), ("other", 5.0)],
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::Equal);
    }

    #[test]
    fn fisher_exact_matches_hand_computed_tables() {
        let close = |a: f64, b: f64| (a - b).abs() < 1e-6;
        // 0 of 10 against 7 of 10: 2 C(10,7) / C(20,7) = 240 / 77520.
        assert!(close(fisher_exact(0, 10, 7, 10), 240.0 / 77_520.0));
        // 2 of 10 against 10 of 10: 2 C(10,2) / C(20,12) = 90 / 125970.
        assert!(close(fisher_exact(2, 10, 10, 10), 90.0 / 125_970.0));
        assert!(close(fisher_exact(0, 10, 1, 10), 1.0));
        assert!(close(fisher_exact(2, 10, 0, 10), 0.473_684_2));
        assert!(close(fisher_exact(0, 10, 0, 10), 1.0));
    }

    #[test]
    fn conditional_metrics_with_few_runs_get_the_presence_test() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        let (options, known) = (DiffOptions::default(), KnownDifferences::default());
        // `share` is defined in `k` of the ten runs, always with the value 1.
        let with = |k: usize| -> Vec<RunMetrics> {
            (0..10)
                .map(|i| RunMetrics {
                    scalars: if i < k {
                        BTreeMap::from([("slime.size_0.share".to_owned(), 1.0)])
                    } else {
                        BTreeMap::new()
                    },
                    ..RunMetrics::default()
                })
                .collect()
        };
        let judge = |paper: usize, plank: usize| {
            let report = compare_mobs(&s, 10, (&with(paper), &with(plank)), &options, &known);
            report
                .categories
                .iter()
                .any(|c| c.category.token() == "mobs.mean")
        };
        // One slime in one run of ten against none: no evidence of a difference.
        assert!(!judge(0, 1));
        assert!(!judge(2, 0));
        // Slimes in seven runs of ten against none: a difference.
        assert!(judge(0, 7));
        assert!(judge(10, 2));
        // Enough runs on both sides: the values are compared (and agree).
        assert!(!judge(4, 9));
    }

    #[test]
    fn comparison_passes_equal_runs_and_flags_shifted_ones() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        let (options, known) = (DiffOptions::default(), KnownDifferences::default());
        let same = compare_mobs(&s, 6, (&runs(0.0, 6), &runs(0.0, 6)), &options, &known);
        assert!(same.categories.is_empty(), "{:?}", same.categories);
        let far = compare_mobs(&s, 6, (&runs(0.0, 6), &runs(5.0, 6)), &options, &known);
        let tokens: Vec<&str> = far.categories.iter().map(|c| c.category.token()).collect();
        assert!(tokens.contains(&"mobs.mean"), "{tokens:?}");
        assert!(tokens.contains(&"mobs.distribution"), "{tokens:?}");
        assert!(tokens.contains(&"mobs.tps"), "{tokens:?}");
    }

    fn shard_dir(tag: &str, server: &str, runs: &[RunMetrics], s: &MobScenario) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wl-shard-test-{}-{tag}-{server}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (i, metrics) in runs.iter().enumerate() {
            let shard = Shard {
                header: Header {
                    kind: "mobs".to_owned(),
                    name: s.name.clone(),
                    scenario: shard::fingerprint(s),
                    seconds: s.seconds,
                    view_distance: 6,
                    build: "b".to_owned(),
                    pace: Pace::Realtime,
                    server: server.to_owned(),
                    run: u32::try_from(i + 1).unwrap(),
                    wall: 1.0,
                    detail: String::new(),
                    failures: Vec::new(),
                },
                metrics: metrics.clone(),
            };
            shard::write(&dir, &shard, false).unwrap();
        }
        dir
    }

    #[test]
    fn merged_shards_judge_like_an_unsharded_run() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        let (options, known) = (DiffOptions::default(), KnownDifferences::default());
        for (tag, shift) in [("same", 0.0), ("far", 5.0)] {
            let (paper, plank) = (runs(0.0, 6), runs(shift, 6));
            let direct = compare_mobs(&s, 6, (&paper, &plank), &options, &known);
            let dirs = [
                shard_dir(tag, "paper", &paper, &s),
                shard_dir(tag, "plank", &plank, &s),
            ];
            let out =
                std::env::temp_dir().join(format!("wl-shard-out-{}-{tag}", std::process::id()));
            let (report, raw) = merge_mobs(&s, &dirs, &out, &options, &known, false).unwrap();
            let merged = &report.extra[0].diff;
            assert_eq!(merged.notes, direct.notes);
            assert_eq!(merged.verdict().token(), direct.verdict().token());
            assert_eq!(report.has_failures(), shift > 0.0);
            assert_eq!(
                std::fs::read_to_string(out.join("metrics.txt")).unwrap(),
                raw
            );
            for d in dirs.iter().chain([&out]) {
                std::fs::remove_dir_all(d).ok();
            }
        }
    }

    #[test]
    fn merge_refuses_another_scenario() {
        let s = MobScenario::parse(SCENARIO, "x").unwrap();
        let other = MobScenario::parse(&SCENARIO.replace("runs 3", "runs 4"), "x").unwrap();
        let dirs = [
            shard_dir("other-a", "paper", &runs(0.0, 2), &s),
            shard_dir("other-b", "plank", &runs(0.0, 2), &s),
        ];
        let out = std::env::temp_dir().join(format!("wl-shard-out-{}-other", std::process::id()));
        let err = merge_mobs(
            &other,
            &dirs,
            &out,
            &DiffOptions::default(),
            &KnownDifferences::default(),
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not of the given"), "{err}");
        for d in dirs.iter().chain([&out]) {
            std::fs::remove_dir_all(d).ok();
        }
    }
}
