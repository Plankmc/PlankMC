//! `worldlab entities --scenario <file>`: the M10 entity scenarios (M10 design §3 W5-WL, §4).
//!
//! An entity scenario runs on a throwaway Paper and on Plank in-process, both started as the
//! M9/M10 tick suites start them ([`TickServer`]: classic flat, structures off, no mob
//! spawning, `random_tick_speed` 0, Paper's default configuration) and both driven over RCON.
//! Three kinds of scenario exist, each with its own comparison:
//!
//! * **`drop`** (falling blocks, frozen): strict builds lay out terrain and columns of gravity
//!   blocks resting on supports; the triggers remove the supports (all sent while the game is
//!   frozen, so they act in the same tick); `tick step N` runs; both saved worlds are compared
//!   on disk like `worldlab ticks` (blocks, heightmaps, light, block entities, saved tick
//!   lists) with one window: an anvil whose damage stage alone differs is
//!   `blocks.anvil_damage` ([`crate::known::ANVIL_DAMAGE`], the chip is random), and each
//!   server's chip rate is checked against the other's. The saved entity chunks are compared
//!   by census (see "Entities" below).
//! * **`craters`** (TNT, frozen): strict builds lay out platforms with embedded TNT at the
//!   scenario's `site`s; the triggers give every TNT the same redstone pulse; `tick step N`
//!   runs past the fuses. For every site, the blocks the builds placed within `rings` blocks
//!   that are air afterwards are counted per ring of distance (`floor` of the distance between
//!   block centres); per ring the mean over the sites must agree within three pooled standard
//!   deviations plus one block (design §4), else `craters.ring` (within the bound but unequal:
//!   `craters.ring.random`, [`crate::known::CRATER`]). Inside the crater spheres Paper's blocks
//!   stand for both, and in the chunks they touch so do its light, heightmaps and section
//!   counts; saved ticks inside the spheres are dropped on both sides; everything else is
//!   compared on disk exactly. Item totals are compared statistically (explosion drops follow a
//!   random crater, [`crate::known::RANDOM_COUNT`]).
//! * **`living`** (players, real time): players are never frozen (M10 DM §1.1), so the
//!   scenario runs at 20 ticks per second. One scripted survival client per `stand` joins
//!   ([`LivingCrew`]), is teleported onto its stand, the strict builds are placed under the
//!   players, the triggers (effects, typically) are sent and the crew is pumped for `seconds`.
//!   Each player's health and food are sampled once per second from the last `set_health` it
//!   received; the per-second means over the players, the end values and the deaths are
//!   compared within the scenario's tolerances (`living.health`, `living.food`; differences
//!   within the tolerances are `living.timing`, [`crate::known::LIVING_TIMING`]).
//! * **`gallery`** (projectiles, frozen; M10b design §3 W3-WL): strict builds lay out
//!   dispensers on redstone clocks, loaded with projectiles, firing at targets wired to lamps
//!   and at wooden buttons; the triggers start the clocks; `tick step N` runs. During the
//!   steps the observer's block updates at the scenario's `lamp`s are recorded with their
//!   arrival times (see "Lamps" below). Both saved worlds are compared on disk exactly with
//!   one window: a target that is powered on both sides at different levels (the level
//!   depends on where the projectile hit, a random spread) gets Paper's level on Plank's side,
//!   counted in a note. Projectiles on disk are compared per `zone` (see "Entities").
//!
//! # Frozen runs (`drop`, `craters`, `gallery`)
//!
//! On each server: the world rules ([`RULES`] beside the tick suites' own, then the scenario's
//! `rule`, `weather`, `time` and `difficulty`); one client ([`OBSERVER`]) joins, is made
//! creative and teleported to `player`, and waits for every chunk within `view distance - 1`;
//! every non-player entity is killed twice a second apart (Paper's flat world starts with
//! animals, and a killed animal leaves drops); `tick freeze`, and the game time must stand
//! still; the strict builds (each must succeed); the triggers; `tick step N`, polled until the
//! game time advanced by exactly N; `save-all flush`; the server is stopped and its region and
//! entity folders kept under `<out>/paper/world` and `<out>/plank/world`.
//!
//! # Entities
//!
//! The saved entity chunks of the area are read on both sides (`entities/r.*.mca`). Keys that
//! only say who wrote the file or that come from unseeded randoms are never compared
//! ([`IGNORED_KEYS`], [`IGNORED_PREFIXES`]: `UUID`, `Motion`, `Rotation`, Paper's and Bukkit's
//! own keys; Paper writes keys in hash order, so keys are compared as sets). Entities are
//! grouped into census groups: an item by its item id, a falling block by its block state, any
//! other entity by its type.
//!
//! * `entities.count`: a group whose total (items: the sum of the stack counts, else the
//!   number of entities) differs. In a `craters` scenario an item group whose totals differ by
//!   at most `3 √(a + b) + 2` is `entities.count.random` instead.
//! * `entities.position` / `entities.scatter` (not for the items of a `craters` scenario,
//!   which scatter by nature): every unit (an item stack counts once per item, so merges do
//!   not matter) is matched to the nearest unmatched unit of its group on the other side,
//!   pairs in order of distance. A unit without a counterpart within the scenario's
//!   `tolerance` is `entities.position`; a pair farther apart than 0.001 but within it is
//!   `entities.scatter` ([`crate::known::SCATTER`]). An item without a counterpart is
//!   `entities.scatter` too when its group's totals match on both sides: the random spawn
//!   motion of a merging cluster can carry one beyond the tolerance (M10b lead ruling).
//! * In a `gallery` scenario the projectiles ([`PROJECTILES`]) form one census group per type
//!   and `zone` (`minecraft:arrow in fast`; `in no zone` outside every zone). Their totals
//!   are compared statistically like a `craters` scenario's items (`entities.count.random`
//!   within `3 √(a + b) + 2`, else `entities.count`); their positions are not matched (the
//!   spread is random); the distinct rows of their deterministic values (pickup, crit,
//!   damage, pierce level, whether in the ground, the item) must be the same on both sides,
//!   else `entities.data`. A note counts them per group, in the ground and in flight.
//! * `entities.data`: a group whose key sets differ, a matched pair (not items) whose
//!   deterministic values differ ([`COMPARED_VALUES`]: block state, `Time` and the fall hurt
//!   keys of a falling block; `fuse`, `block_state` and `explosion_power` of primed TNT), or an
//!   entity saved in a chunk other than the one it stands in (M10 D9).
//!
//! # Lamps (`gallery`)
//!
//! Every `lamp` is followed through the `block_update` and `section_blocks_update` packets the
//! observer receives during the steps (`tick step N` runs them at 20 ticks per second; the
//! session is pumped without RCON calls for most of the run so arrival times stay sharp). An
//! arrival time becomes a tick through the tick length measured on that server (the wall
//! clock from the `tick step` answer to the game time reaching its target, over N). Per lamp
//! and server: the pulses (unlit to lit), the ticks lit and the median length of the closed
//! pulses. A run fails when, for a lamp, one side never lights it while the other does, the
//! pulses differ by more than `3 √(a + b) + 2`, the
//! ticks lit by more than `3 √(a + b) + 2` plus one tick per pulse (arrival jitter), or the
//! median pulse lengths by more than [`PULSE_SLACK`] ticks. Every lamp's numbers are notes
//! of the `lamps` comparison.
//!
//! # Scenario files
//!
//! Plain text like `worldlab ticks` scenarios (one key and its values per line, `#`
//! comments), in `crates/plank-worldlab/scenarios/entities/`:
//!
//! | Key | Values | |
//! |---|---|---|
//! | `name` | free text | optional; default: the file name without extension |
//! | `kind` | `drop`, `craters`, `living` or `gallery` | required |
//! | `seed` | integer | optional, default 1234567890 |
//! | `player` | `x y z` | frozen kinds: where the observer stands (feet) |
//! | `area` | `x z radius` | frozen kinds: the compared chunks, the square of `radius` chunks around the chunk of block column `(x, z)` |
//! | `set` | `x y z block` | a build: `setblock x y z block strict` |
//! | `fill` | `x1 y1 z1 x2 y2 z2 block` | a build: `fill … block strict` (at most 32768 blocks) |
//! | `trigger` | a command | at least one, after the builds, sent in file order (frozen kinds: all before the first step, so they act as one pulse; `living`: when the clock starts) |
//! | `steps` | 1..=24000 | frozen kinds, required: game ticks after the triggers |
//! | `rule` | `name value` | any number: `gamerule name value` before the build |
//! | `weather` | `clear`, `rain` or `thunder` | optional, default `clear` |
//! | `time` | 0..24000 | optional, default 6000 |
//! | `difficulty` | `peaceful`, `easy`, `normal` or `hard` | optional, default `normal` |
//! | `tolerance` | blocks | optional, default 1.5: the entity position tolerance |
//! | `site` | `x y z` | `craters`, at least two: an explosion centre (the TNT block) |
//! | `rings` | 1..=16 | `craters`, optional, default 8: rings counted, and the radius of the masked spheres |
//! | `stand` | `x y z` | `living`, one per player (at most 8): where the player stands (feet) |
//! | `seconds` | 1..=3600 | `living`, required: how long the crew is pumped after the triggers |
//! | `health_tolerance` | number | `living`, optional, default 3: health points |
//! | `food_tolerance` | number | `living`, optional, default 2: food points |
//! | `lamp` | `name x y z` | `gallery`, at least one, at most 16: a redstone lamp followed during the steps |
//! | `zone` | `name x1 y1 z1 x2 y2 z2` | `gallery`, any number: a box whose projectiles on disk are counted apart (the first zone holding a projectile wins) |
//!
//! Coordinates are absolute integers; block states are checked against Plank's block data when
//! the file is read ([`crate::ticks::check_block`]). Every build, site, stand, lamp and the area
//! must lie within `view distance - 1` chunks of the observer's chunk (`living`: of the first
//! stand).
//!
//! **Owner: M10 W5-WL; `gallery`: M10b W3-WL.**

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_nbt::{Compound, Tag};
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{BlockUpdate, SectionBlocksUpdate, SetHealth};
use plank_testkit::client::JoinTrace;
use plank_testkit::living_cases::LivingCrew;
use plank_testkit::rcon::Rcon;
use plank_testkit::session::PlaySession;
use plank_testkit::tick_cases::{
    Kind, OVERWORLD_ENTITIES, OVERWORLD_REGIONS, TickServer, TickSetup,
};
use plank_testkit::world_scan;

use crate::diff::{
    AddedDifferences, Category, DiffReport, Example, Expectations, Scope, add_category,
    diff_worlds_expecting, empty_report,
};
use crate::known::KnownDifferences;
use crate::model::{ChunkCoord, NormalizedWorld, Paletted, SECTION_BLOCKS, SourceKind};
use crate::report::{NamedDiff, RunReport, StageInfo};
use crate::settings::{ColumnPos, DEFAULT_SEED, DiffOptions, LevelType, OVERWORLD, WorldSpec};
use crate::ticks::{
    Area, Build, MAX_FILL_BLOCKS, MAX_STEPS, Weather, check_block, parse_game_time,
};

/// The client that watches a frozen scenario.
pub const OBSERVER: &str = "Watcher";
/// The world rules sent on top of the tick suites' own ([`TickServer`] sets mob spawning off,
/// `random_tick_speed` 0 and clear weather that does not advance).
pub const RULES: [&str; 3] = [
    "gamerule mob_griefing false",
    "gamerule fire_spread_radius_around_player 0",
    "gamerule advance_time false",
];
/// Removes every entity but the players (Paper's flat world starts with animals).
pub const KILL: &str = "kill @e[type=!minecraft:player]";
/// The default entity position tolerance, in blocks.
pub const DEFAULT_TOLERANCE: f64 = 1.5;
/// The default number of crater rings.
pub const DEFAULT_RINGS: u32 = 8;
/// The most crater rings.
pub const MAX_RINGS: u32 = 16;
/// The longest living scenario.
pub const MAX_SECONDS: u32 = 3600;
/// The most players of a living scenario.
pub const MAX_STANDS: usize = 8;
/// Keys never compared (who wrote the entity, or what an unseeded random decided).
pub const IGNORED_KEYS: [&str; 6] = [
    "UUID",
    "Motion",
    "Rotation",
    "Pos",
    "WorldUUIDLeast",
    "WorldUUIDMost",
];
/// Key prefixes never compared (Paper's, Bukkit's and Spigot's own keys, M10 D9).
pub const IGNORED_PREFIXES: [&str; 3] = ["Paper.", "Bukkit.", "Spigot."];
/// The most lamps of a gallery scenario.
pub const MAX_LAMPS: usize = 16;
/// How far two servers' median pulse lengths of a lamp may lie apart, in ticks (arrival
/// jitter of the two edges).
pub const PULSE_SLACK: u32 = 2;
/// The nominal length of a tick while `tick step` runs.
const TICK_MS: f64 = 50.0;
/// The share of the steps' nominal time a gallery run pumps the observer before it polls.
const QUIET_SHARE: f64 = 0.95;
/// The projectile types a gallery scenario counts per zone.
pub const PROJECTILES: [&str; 13] = [
    "minecraft:arrow",
    "minecraft:spectral_arrow",
    "minecraft:trident",
    "minecraft:snowball",
    "minecraft:egg",
    "minecraft:ender_pearl",
    "minecraft:experience_bottle",
    "minecraft:splash_potion",
    "minecraft:lingering_potion",
    "minecraft:small_fireball",
    "minecraft:fireball",
    "minecraft:wind_charge",
    "minecraft:firework_rocket",
];
/// The deterministic values compared for matched entities, per type (projectiles: as the
/// set of distinct rows of a group, see the module documentation).
pub const COMPARED_VALUES: [(&str, &[&str]); 4] = [
    (
        "minecraft:falling_block",
        &[
            "BlockState",
            "Time",
            "DropItem",
            "HurtEntities",
            "FallHurtMax",
            "FallHurtAmount",
        ],
    ),
    ("minecraft:tnt", &["fuse", "block_state", "explosion_power"]),
    (
        "minecraft:arrow",
        &[
            "pickup",
            "crit",
            "damage",
            "PierceLevel",
            "inGround",
            "item",
        ],
    ),
    (
        "minecraft:spectral_arrow",
        &[
            "pickup",
            "crit",
            "damage",
            "PierceLevel",
            "inGround",
            "item",
        ],
    ),
];
/// Frozen time after the chunks arrived and after the freeze.
const SETTLE: Duration = Duration::from_secs(2);
/// Running time between the two kills (a killed mob's drops appear when it dies; its body
/// stays for 20 ticks).
const KILL_PAUSE: Duration = Duration::from_millis(1500);
/// Frozen time after the last step, before `save-all flush`.
const AFTER_STEPS: Duration = Duration::from_secs(1);
/// How often the game time is polled while the steps run.
const POLL: Duration = Duration::from_millis(50);
/// The wall-clock budget per step.
const STEP_MS: u64 = 150;
/// The build height of the overworld.
const BUILD_HEIGHT: std::ops::RangeInclusive<i32> = -64..=319;
/// Words that mark a refused command in a reply.
const REFUSED: [&str; 5] = ["unknown", "incorrect", "invalid", "expected", "not loaded"];

/// Whether a reply reads as a refusal.
pub(crate) fn refused(reply: &str) -> bool {
    let lower = reply.to_ascii_lowercase();
    REFUSED.iter().any(|word| lower.contains(word))
}

// =============================================================================================
// Scenario files
// =============================================================================================

/// What a scenario exercises, and so how it is compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioKind {
    /// Falling blocks, frozen, compared on disk with the anvil window and an entity census.
    Drop,
    /// TNT, frozen, compared by crater statistics, item totals and on disk outside the craters.
    Craters,
    /// Players at real time, compared by health and food.
    Living,
    /// Projectiles, frozen, compared by lamp pulses, projectiles per zone and on disk.
    Gallery,
}

impl ScenarioKind {
    /// The `kind` keyword.
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Drop => "drop",
            Self::Craters => "craters",
            Self::Living => "living",
            Self::Gallery => "gallery",
        }
    }

    /// Whether the scenario runs frozen with `tick step`.
    pub const fn frozen(self) -> bool {
        !matches!(self, Self::Living)
    }
}

/// A redstone lamp a gallery scenario follows during the steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lamp {
    /// Shown in the report.
    pub name: String,
    /// The lamp's block.
    pub pos: [i32; 3],
}

/// A box of blocks whose projectiles on disk a gallery scenario counts apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zone {
    /// Shown in the census groups.
    pub name: String,
    /// The least corner block.
    pub min: [i32; 3],
    /// The greatest corner block.
    pub max: [i32; 3],
}

impl Zone {
    /// Whether a position lies in one of the zone's blocks.
    pub fn contains(&self, pos: [f64; 3]) -> bool {
        (0..3).all(|i| f64::from(self.min[i]) <= pos[i] && pos[i] < f64::from(self.max[i]) + 1.0)
    }
}

/// A parsed entity scenario (see the module documentation for the format).
#[derive(Debug, Clone, PartialEq)]
pub struct EntityScenario {
    /// Shown in the report.
    pub name: String,
    /// The kind.
    pub kind: ScenarioKind,
    /// World seed.
    pub seed: i64,
    /// Where the observer stands (frozen kinds).
    pub player: Option<[i32; 3]>,
    /// The compared chunks (frozen kinds).
    pub area: Option<Area>,
    /// The strict builds, in order.
    pub builds: Vec<Build>,
    /// The triggers, in order.
    pub triggers: Vec<String>,
    /// Game ticks after the triggers (frozen kinds).
    pub steps: Option<u32>,
    /// Game rules, in file order.
    pub rules: Vec<(String, String)>,
    /// The weather.
    pub weather: Weather,
    /// The time of day.
    pub time: i64,
    /// The difficulty keyword.
    pub difficulty: String,
    /// The entity position tolerance, in blocks.
    pub tolerance: f64,
    /// Explosion centres (`craters`).
    pub sites: Vec<[i32; 3]>,
    /// Crater rings (`craters`).
    pub rings: u32,
    /// Where each player stands (`living`).
    pub stands: Vec<[i32; 3]>,
    /// Real-time duration (`living`).
    pub seconds: Option<u32>,
    /// Health tolerance (`living`).
    pub health_tolerance: f64,
    /// Food tolerance (`living`).
    pub food_tolerance: f64,
    /// The lamps followed (`gallery`).
    pub lamps: Vec<Lamp>,
    /// The zones projectiles are counted in (`gallery`).
    pub zones: Vec<Zone>,
}

/// Exactly `N` integers.
pub(crate) fn ints<const N: usize>(words: &[&str], key: &str, line: usize) -> Result<[i32; N]> {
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

/// A key's value, set at most once.
pub(crate) fn once<T>(slot: &mut Option<T>, value: T, key: &str, line: usize) -> Result<()> {
    ensure!(slot.is_none(), "line {line}: `{key}` given twice");
    *slot = Some(value);
    Ok(())
}

/// A positive number.
pub(crate) fn number(rest: &str, key: &str, line: usize) -> Result<f64> {
    let value: f64 = rest
        .parse()
        .with_context(|| format!("line {line}: `{rest}` is not a number"))?;
    ensure!(
        value.is_finite() && value > 0.0,
        "line {line}: `{key}` must be positive"
    );
    Ok(value)
}

/// A `set` or `fill` line.
pub(crate) fn parse_build(key: &str, words: &[&str], line: usize) -> Result<Build> {
    let n = if key == "set" { 3 } else { 6 };
    ensure!(
        words.len() == n + 1,
        "line {line}: `{key}` takes {n} integers and a block state"
    );
    let block = words[n];
    check_block(block).with_context(|| format!("line {line}: block state `{block}`"))?;
    let build = if key == "set" {
        Build::Set {
            pos: ints::<3>(&words[..3], key, line)?,
            block: block.to_owned(),
        }
    } else {
        let c = ints::<6>(&words[..6], key, line)?;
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
            block: block.to_owned(),
        }
    };
    for [_, y, _] in corners(&build) {
        ensure!(
            BUILD_HEIGHT.contains(&y),
            "line {line}: `{}` leaves the build height",
            build.command()
        );
    }
    Ok(build)
}

/// The corners of a build's box.
pub(crate) fn corners(build: &Build) -> [[i32; 3]; 2] {
    match build {
        Build::Set { pos, .. } => [*pos, *pos],
        Build::Fill { from, to, .. } => [*from, *to],
    }
}

/// The block state a build places (block entity data dropped).
pub(crate) fn build_block(build: &Build) -> &str {
    let block = match build {
        Build::Set { block, .. } | Build::Fill { block, .. } => block.as_str(),
    };
    block.split('{').next().unwrap_or(block)
}

/// What a successful build reply contains.
fn success_marker(build: &Build) -> &'static str {
    match build {
        Build::Set { .. } => "Changed the block",
        Build::Fill { .. } => "Successfully filled",
    }
}

/// The values of a scenario while it is parsed.
#[derive(Default)]
struct Parsed {
    name: Option<String>,
    kind: Option<ScenarioKind>,
    seed: Option<i64>,
    player: Option<[i32; 3]>,
    area: Option<Area>,
    builds: Vec<Build>,
    triggers: Vec<String>,
    steps: Option<u32>,
    rules: Vec<(String, String)>,
    weather: Option<Weather>,
    time: Option<i64>,
    difficulty: Option<String>,
    tolerance: Option<f64>,
    sites: Vec<[i32; 3]>,
    rings: Option<u32>,
    stands: Vec<[i32; 3]>,
    seconds: Option<u32>,
    health_tolerance: Option<f64>,
    food_tolerance: Option<f64>,
    lamps: Vec<Lamp>,
    zones: Vec<Zone>,
}

/// A name and `N` integers (`lamp`, `zone`).
fn named<const N: usize>(words: &[&str], key: &str, line: usize) -> Result<(String, [i32; N])> {
    let Some((name, rest)) = words.split_first() else {
        bail!("line {line}: `{key}` takes a name and {N} integers");
    };
    ensure!(
        name.parse::<f64>().is_err(),
        "line {line}: `{key}` starts with a name, not `{name}`"
    );
    Ok(((*name).to_owned(), ints::<N>(rest, key, line)?))
}

impl Parsed {
    /// One line.
    #[allow(clippy::too_many_lines, reason = "one arm per key")]
    fn line(&mut self, key: &str, rest: &str, words: &[&str], line: usize) -> Result<()> {
        match key {
            "name" => {
                ensure!(!rest.is_empty(), "line {line}: empty `name`");
                once(&mut self.name, rest.to_owned(), key, line)?;
            }
            "kind" => {
                let kind = match rest {
                    "drop" => ScenarioKind::Drop,
                    "craters" => ScenarioKind::Craters,
                    "living" => ScenarioKind::Living,
                    "gallery" => ScenarioKind::Gallery,
                    other => bail!(
                        "line {line}: `kind` is drop, craters, living or gallery, not `{other}`"
                    ),
                };
                once(&mut self.kind, kind, key, line)?;
            }
            "seed" => {
                let value = rest
                    .parse::<i64>()
                    .with_context(|| format!("line {line}: `{rest}` is not a seed"))?;
                once(&mut self.seed, value, key, line)?;
            }
            "player" => once(&mut self.player, ints::<3>(words, key, line)?, key, line)?,
            "area" => {
                let [x, z, radius] = ints::<3>(words, key, line)?;
                let radius = u32::try_from(radius)
                    .with_context(|| format!("line {line}: negative area radius"))?;
                let area = Area {
                    column: ColumnPos { x, z },
                    radius,
                };
                once(&mut self.area, area, key, line)?;
            }
            "set" | "fill" => {
                ensure!(
                    self.triggers.is_empty(),
                    "line {line}: `{key}` after a trigger (builds come first)"
                );
                self.builds.push(parse_build(key, words, line)?);
            }
            "trigger" => {
                let command = rest.strip_prefix('/').unwrap_or(rest).trim();
                ensure!(!command.is_empty(), "line {line}: empty `trigger`");
                self.triggers.push(command.to_owned());
            }
            "steps" => {
                let value: u32 = rest
                    .parse()
                    .with_context(|| format!("line {line}: `{rest}` is not a step count"))?;
                ensure!(
                    (1..=MAX_STEPS).contains(&value),
                    "line {line}: `steps` must be 1..={MAX_STEPS}"
                );
                once(&mut self.steps, value, key, line)?;
            }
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
            "difficulty" => {
                ensure!(
                    ["peaceful", "easy", "normal", "hard"].contains(&rest),
                    "line {line}: `difficulty` is peaceful, easy, normal or hard"
                );
                once(&mut self.difficulty, rest.to_owned(), key, line)?;
            }
            "tolerance" => once(&mut self.tolerance, number(rest, key, line)?, key, line)?,
            "health_tolerance" => {
                once(
                    &mut self.health_tolerance,
                    number(rest, key, line)?,
                    key,
                    line,
                )?;
            }
            "food_tolerance" => {
                once(
                    &mut self.food_tolerance,
                    number(rest, key, line)?,
                    key,
                    line,
                )?;
            }
            "site" => self.sites.push(ints::<3>(words, key, line)?),
            "rings" => {
                let value: u32 = rest
                    .parse()
                    .with_context(|| format!("line {line}: `{rest}` is not a ring count"))?;
                ensure!(
                    (1..=MAX_RINGS).contains(&value),
                    "line {line}: `rings` must be 1..={MAX_RINGS}"
                );
                once(&mut self.rings, value, key, line)?;
            }
            "stand" => {
                ensure!(
                    self.stands.len() < MAX_STANDS,
                    "line {line}: at most {MAX_STANDS} stands"
                );
                self.stands.push(ints::<3>(words, key, line)?);
            }
            "seconds" => {
                let value: u32 = rest
                    .parse()
                    .with_context(|| format!("line {line}: `{rest}` is not a duration"))?;
                ensure!(
                    (1..=MAX_SECONDS).contains(&value),
                    "line {line}: `seconds` must be 1..={MAX_SECONDS}"
                );
                once(&mut self.seconds, value, key, line)?;
            }
            "lamp" => {
                ensure!(
                    self.lamps.len() < MAX_LAMPS,
                    "line {line}: at most {MAX_LAMPS} lamps"
                );
                let (name, pos) = named::<3>(words, key, line)?;
                ensure!(
                    !self.lamps.iter().any(|l| l.name == name || l.pos == pos),
                    "line {line}: lamp `{name}` given twice"
                );
                self.lamps.push(Lamp { name, pos });
            }
            "zone" => {
                let (name, c) = named::<6>(words, key, line)?;
                ensure!(
                    !self.zones.iter().any(|z| z.name == name),
                    "line {line}: zone `{name}` given twice"
                );
                self.zones.push(Zone {
                    name,
                    min: [c[0].min(c[3]), c[1].min(c[4]), c[2].min(c[5])],
                    max: [c[0].max(c[3]), c[1].max(c[4]), c[2].max(c[5])],
                });
            }
            other => bail!("line {line}: unknown key `{other}`"),
        }
        Ok(())
    }

    /// The scenario, with the checks that depend on its kind.
    fn finish(self, default_name: &str) -> Result<EntityScenario> {
        let kind = self.kind.context("no `kind` line")?;
        ensure!(!self.triggers.is_empty(), "no `trigger` line");
        ensure!(!self.builds.is_empty(), "no `set` or `fill` line");
        if kind.frozen() {
            ensure!(self.player.is_some(), "no `player` line");
            ensure!(self.area.is_some(), "no `area` line");
            ensure!(self.steps.is_some(), "no `steps` line");
            ensure!(
                self.stands.is_empty() && self.seconds.is_none(),
                "`stand` and `seconds` belong to living scenarios"
            );
        } else {
            ensure!(!self.stands.is_empty(), "no `stand` line");
            ensure!(self.seconds.is_some(), "no `seconds` line");
            ensure!(
                self.steps.is_none() && self.player.is_none(),
                "`steps` and `player` belong to frozen scenarios"
            );
        }
        if kind == ScenarioKind::Craters {
            ensure!(
                self.sites.len() >= 2,
                "a craters scenario needs two `site`s"
            );
        } else {
            ensure!(
                self.sites.is_empty() && self.rings.is_none(),
                "`site` and `rings` belong to craters scenarios"
            );
        }
        if kind == ScenarioKind::Gallery {
            ensure!(!self.lamps.is_empty(), "a gallery scenario needs a `lamp`");
        } else {
            ensure!(
                self.lamps.is_empty() && self.zones.is_empty(),
                "`lamp` and `zone` belong to gallery scenarios"
            );
        }
        Ok(EntityScenario {
            name: self.name.unwrap_or_else(|| default_name.to_owned()),
            kind,
            seed: self.seed.unwrap_or(DEFAULT_SEED),
            player: self.player,
            area: self.area,
            builds: self.builds,
            triggers: self.triggers,
            steps: self.steps,
            rules: self.rules,
            weather: self.weather.unwrap_or_default(),
            time: self.time.unwrap_or(crate::ticks::DEFAULT_TIME),
            difficulty: self.difficulty.unwrap_or_else(|| "normal".to_owned()),
            tolerance: self.tolerance.unwrap_or(DEFAULT_TOLERANCE),
            sites: self.sites,
            rings: self.rings.unwrap_or(DEFAULT_RINGS),
            stands: self.stands,
            seconds: self.seconds,
            health_tolerance: self.health_tolerance.unwrap_or(3.0),
            food_tolerance: self.food_tolerance.unwrap_or(2.0),
            lamps: self.lamps,
            zones: self.zones,
        })
    }
}

impl EntityScenario {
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
    pub fn parse(text: &str, default_name: &str) -> Result<Self> {
        let mut parsed = Parsed::default();
        for (index, raw) in text.lines().enumerate() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let (key, rest) = trimmed
                .split_once(char::is_whitespace)
                .map_or((trimmed, ""), |(k, r)| (k, r.trim()));
            let words: Vec<&str> = rest.split_whitespace().collect();
            parsed.line(key, rest, &words, index + 1)?;
        }
        parsed.finish(default_name)
    }

    /// The world settings sent before the build: the `rule` lines, the weather, the time and
    /// the difficulty.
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

    /// Where the run's chunks are centred: the observer, or the first stand.
    pub fn anchor(&self) -> [i32; 3] {
        self.player
            .or_else(|| self.stands.first().copied())
            .unwrap_or_default()
    }

    /// The chunk of [`EntityScenario::anchor`].
    pub fn anchor_chunk(&self) -> ChunkCoord {
        let [x, _, z] = self.anchor();
        ChunkCoord::of_block(x, z)
    }

    /// The compared square (frozen kinds; a `living` scenario's is the anchor's chunk).
    pub fn square(&self) -> WorldSpec {
        let (center, radius) = self
            .area
            .map_or((self.anchor_chunk(), 0), |a| (a.center(), a.radius));
        WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: self.seed,
            generator_settings: None,
            structures: false,
            center,
            radius,
        }
    }

    /// Checks that the builds, sites, stands and area lie within `view_distance - 1` chunks
    /// of the anchor's chunk.
    pub fn check(&self, view_distance: u8) -> Result<()> {
        ensure!(
            view_distance >= crate::ticks::MIN_VIEW_DISTANCE,
            "the entities mode needs a view distance of at least {}",
            crate::ticks::MIN_VIEW_DISTANCE
        );
        let reach = i64::from(view_distance) - 1;
        let center = self.anchor_chunk();
        let near = |x: i32, z: i32| {
            let chunk = ChunkCoord::of_block(x, z);
            (i64::from(chunk.x) - i64::from(center.x)).abs() <= reach
                && (i64::from(chunk.z) - i64::from(center.z)).abs() <= reach
        };
        for build in &self.builds {
            for [x, _, z] in corners(build) {
                ensure!(
                    near(x, z),
                    "`{}` is more than {reach} chunks from chunk {center}",
                    build.command()
                );
            }
        }
        let lamps = self.lamps.iter().map(|l| &l.pos);
        for [x, _, z] in self.sites.iter().chain(&self.stands).chain(lamps) {
            ensure!(
                near(*x, *z),
                "({x}, {z}) is more than {reach} chunks from chunk {center}"
            );
        }
        if self.area.is_some() {
            for chunk in self.square().chunks() {
                ensure!(
                    near(chunk.x * 16, chunk.z * 16),
                    "area chunk {chunk} is more than {reach} chunks from chunk {center}"
                );
            }
        }
        Ok(())
    }

    /// The block a build placed at `pos` (the last build covering it), if any.
    pub fn built_at(&self, pos: [i32; 3]) -> Option<&str> {
        self.builds.iter().rev().find_map(|build| {
            let [a, b] = corners(build);
            (0..3)
                .all(|i| a[i].min(b[i]) <= pos[i] && pos[i] <= a[i].max(b[i]))
                .then(|| build_block(build))
        })
    }

    /// The name of the first zone holding `pos`.
    pub fn zone_of(&self, pos: [f64; 3]) -> Option<&str> {
        self.zones
            .iter()
            .find(|z| z.contains(pos))
            .map(|z| z.name.as_str())
    }
}

/// The entity scenarios shipped with the crate (`crates/plank-worldlab/scenarios/entities/`).
pub fn scenarios_dir() -> PathBuf {
    crate::ticks::scenarios_dir().join("entities")
}

// =============================================================================================
// Running a scenario
// =============================================================================================

/// `worldlab entities`.
#[derive(Debug, Clone, PartialEq)]
pub struct EntitiesOptions {
    /// The scenario.
    pub scenario: EntityScenario,
    /// View and simulation distance of both servers.
    pub view_distance: u8,
    /// Differ options.
    pub diff: DiffOptions,
    /// Run this many steps instead of the scenario's (frozen kinds).
    pub steps: Option<u32>,
    /// Run this many seconds instead of the scenario's (`living`).
    pub seconds: Option<u32>,
    /// Where the report and both worlds go.
    pub out_dir: PathBuf,
}

/// What one server's frozen run gave.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrozenCapture {
    /// Replies to the settings, the kills and the freeze.
    pub setup: Vec<(String, String)>,
    /// Reply per build.
    pub builds: Vec<String>,
    /// Reply per trigger.
    pub triggers: Vec<String>,
    /// Game time before and after the steps.
    pub game_time: (i64, i64),
    /// The followed lamps' changes, in the scenario's order (`gallery`).
    pub lamps: Vec<LampTrace>,
    /// The measured length of a tick during the steps, in milliseconds (`gallery`).
    pub tick_ms: f64,
}

/// One lamp's changes as the observer received them during the steps.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LampTrace {
    /// The lamp's name.
    pub name: String,
    /// `(milliseconds after the steps started, lit)`, in arrival order.
    pub changes: Vec<(f64, bool)>,
}

/// `worldlab entities` (see the module documentation).
#[allow(clippy::too_many_lines, reason = "the two run kinds side by side")]
pub fn run_entities(options: &EntitiesOptions, known: &KnownDifferences) -> Result<RunReport> {
    let scenario = &options.scenario;
    scenario.check(options.view_distance)?;
    let out = std::path::absolute(&options.out_dir)?;
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let mut report = RunReport::new(format!(
        "World lab: entities, {} ({})",
        scenario.kind.keyword(),
        scenario.name
    ));
    let runtime = crate::util::runtime()?;
    if scenario.kind.frozen() {
        report.spec = Some(scenario.square());
        let steps = options.steps.or(scenario.steps).unwrap_or(1);
        ensure!(
            (1..=MAX_STEPS).contains(&steps),
            "steps must be 1..={MAX_STEPS}"
        );
        let mut sides = Vec::new();
        for kind in [Kind::Paper, Kind::Plank] {
            let label = side_label(kind);
            println!(
                "[entities] {}: {label}: {} builds, {} triggers, {steps} steps",
                scenario.name,
                scenario.builds.len(),
                scenario.triggers.len()
            );
            let started = Instant::now();
            let world = out.join(label).join("world");
            let capture = run_frozen(
                kind,
                scenario,
                steps,
                options.view_distance,
                &runtime,
                &world,
            )
            .with_context(|| format!("the scenario on {label}"))?;
            report.stages.push(StageInfo {
                name: label.to_owned(),
                seconds: started.elapsed().as_secs_f64(),
                ok: true,
                detail: Some(format!(
                    "{} builds, {} triggers; game time {} to {}",
                    capture.builds.len(),
                    capture.triggers.len(),
                    capture.game_time.0,
                    capture.game_time.1
                )),
            });
            sides.push((capture, world));
        }
        let started = Instant::now();
        let (paper, plank) = (&sides[0], &sides[1]);
        let (disk, entities, errors) =
            compare_frozen(options, known, (&paper.1, &plank.1)).context("the comparison")?;
        report.errors.extend(errors);
        report
            .errors
            .extend(check_captures(scenario, steps, &paper.0, &plank.0));
        report.disk = Some(disk);
        report.extra.push(NamedDiff {
            name: "entities".to_owned(),
            diff: entities,
        });
        if scenario.kind == ScenarioKind::Gallery {
            let (lamps, failures) = compare_lamps(scenario, steps, &paper.0, &plank.0);
            report.errors.extend(failures);
            report.extra.push(NamedDiff {
                name: "lamps".to_owned(),
                diff: lamps,
            });
        }
        report.stages.push(StageInfo {
            name: "compare".to_owned(),
            seconds: started.elapsed().as_secs_f64(),
            ok: true,
            detail: None,
        });
    } else {
        let seconds = options.seconds.or(scenario.seconds).unwrap_or(1);
        ensure!(
            (1..=MAX_SECONDS).contains(&seconds),
            "seconds must be 1..={MAX_SECONDS}"
        );
        let mut sides = Vec::new();
        for kind in [Kind::Paper, Kind::Plank] {
            let label = side_label(kind);
            println!(
                "[entities] {}: {label}: {} players for {seconds} s",
                scenario.name,
                scenario.stands.len()
            );
            let started = Instant::now();
            let capture = run_living(kind, scenario, seconds, options.view_distance, &runtime)
                .with_context(|| format!("the scenario on {label}"))?;
            report.stages.push(StageInfo {
                name: label.to_owned(),
                seconds: started.elapsed().as_secs_f64(),
                ok: true,
                detail: Some(capture.describe()),
            });
            report.errors.extend(capture.failures(label));
            sides.push(capture);
        }
        let living = compare_living(scenario, seconds, (&sides[0], &sides[1]), options, known);
        report.extra.push(NamedDiff {
            name: "living".to_owned(),
            diff: living,
        });
    }
    Ok(report)
}

/// `paper` or `plank`.
pub(crate) const fn side_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Paper => "paper",
        Kind::Plank => "plank",
    }
}

/// A server of a run: view and simulation distance `view_distance`, no operators (everything
/// goes through RCON).
pub(crate) fn start_server(kind: Kind, view_distance: u8) -> Result<TickServer> {
    let setup = TickSetup::default()
        .with_distances(view_distance, view_distance)
        .with_operators(&[]);
    TickServer::start(kind, &setup)
}

/// Sends `command`, failing on a refusal.
fn checked(rcon: &mut Rcon, label: &str, command: &str) -> Result<String> {
    let reply = rcon.command(command)?;
    ensure!(
        !refused(&reply),
        "`{command}` on {label} answered `{}`",
        reply.trim()
    );
    Ok(reply.trim().to_owned())
}

fn game_time(rcon: &mut Rcon, label: &str) -> Result<i64> {
    let reply = rcon.command("time query gametime")?;
    parse_game_time(&reply).with_context(|| {
        format!(
            "`time query gametime` on {label} answered `{}`",
            reply.trim()
        )
    })
}

/// One server's frozen run (see the module documentation); keeps the region and entity
/// folders in `world`.
fn run_frozen(
    kind: Kind,
    scenario: &EntityScenario,
    steps: u32,
    view_distance: u8,
    runtime: &tokio::runtime::Runtime,
    world: &Path,
) -> Result<FrozenCapture> {
    let label = side_label(kind);
    let server = start_server(kind, view_distance)?;
    let capture = (|| {
        let mut rcon = server.connect()?;
        drive_frozen(&server, &mut rcon, runtime, scenario, steps, view_distance)
    })();
    let saved = server.stop().with_context(|| format!("stopping {label}"))?;
    let capture = capture?;
    for folder in [OVERWORLD_REGIONS, OVERWORLD_ENTITIES] {
        copy_files(&saved.path().join(folder), &world.join(folder))?;
    }
    Ok(capture)
}

/// Steps 1 to 7 of a frozen run on one server.
fn drive_frozen(
    server: &TickServer,
    rcon: &mut Rcon,
    runtime: &tokio::runtime::Runtime,
    scenario: &EntityScenario,
    steps: u32,
    view_distance: u8,
) -> Result<FrozenCapture> {
    let label = side_label(server.kind());
    let mut capture = FrozenCapture::default();
    let settings: Vec<String> = RULES
        .iter()
        .map(|&r| r.to_owned())
        .chain(scenario.settings_commands())
        .collect();
    for command in settings {
        let reply = checked(rcon, label, &command)?;
        capture.setup.push((command, reply));
    }
    let mut session = crate::net::join_retrying(runtime, server.addr(), OBSERVER)?;
    ensure!(
        runtime.block_on(crate::net::wait_spawned(&mut session))?,
        "{OBSERVER} got no join teleport on {label}"
    );
    let creative = format!("gamemode creative {OBSERVER}");
    let reply = checked(rcon, label, &creative)?;
    capture.setup.push((creative, reply));
    let [x, y, z] = scenario.anchor();
    let column = ColumnPos { x, z };
    let (feet_x, feet_z) = crate::net::block_center(column);
    let reply = rcon.command(&format!("tp {OBSERVER} {feet_x} {y} {feet_z}"))?;
    ensure!(
        reply.contains("Teleported"),
        "`tp {OBSERVER}` on {label} answered `{}`",
        reply.trim()
    );
    let radius = u32::from(view_distance.saturating_sub(1));
    let visit = runtime.block_on(crate::net::wait_square(&mut session, column, radius))?;
    ensure!(
        visit.completed,
        "{label}: the chunks around the observer did not arrive: {}",
        visit.describe()
    );
    runtime.block_on(session.pump_for(SETTLE))?;
    for _ in 0..2 {
        let reply = rcon.command(KILL)?;
        capture
            .setup
            .push((KILL.to_owned(), reply.trim().to_owned()));
        runtime.block_on(session.pump_for(KILL_PAUSE))?;
    }
    let reply = checked(rcon, label, "tick freeze")?;
    capture.setup.push(("tick freeze".to_owned(), reply));
    runtime.block_on(session.pump_for(SETTLE / 2))?;
    let frozen_at = game_time(rcon, label)?;
    runtime.block_on(session.pump_for(SETTLE))?;
    let settled_at = game_time(rcon, label)?;
    ensure!(
        settled_at == frozen_at,
        "{label} is not frozen: the game time went from {frozen_at} to {settled_at}"
    );
    for build in &scenario.builds {
        capture
            .builds
            .push(rcon.command(&build.command())?.trim().to_owned());
    }
    for trigger in &scenario.triggers {
        capture
            .triggers
            .push(rcon.command(trigger)?.trim().to_owned());
    }
    run_steps(
        rcon,
        runtime,
        &mut session,
        (scenario, steps, label),
        &mut capture,
    )?;
    let saved = rcon.command("save-all flush")?;
    ensure!(
        saved.contains("Saved the game"),
        "`save-all flush` on {label} answered `{}`",
        saved.trim()
    );
    Ok(capture)
}

/// Runs the steps of a frozen run (`tick step N`) and waits for them, following the lamps
/// (most of the run without RCON calls, so arrival times stay sharp); fills the game times,
/// the tick length and the lamp traces of `capture`.
fn run_steps(
    rcon: &mut Rcon,
    runtime: &tokio::runtime::Runtime,
    session: &mut PlaySession,
    (scenario, steps, label): (&EntityScenario, u32, &str),
    capture: &mut FrozenCapture,
) -> Result<()> {
    let start = game_time(rcon, label)?;
    let mut lamps = LampRecorder::new(&scenario.lamps, session.trace().packets.len());
    let pump = |session: &mut PlaySession, lamps: &mut LampRecorder, duration: Duration| {
        runtime.block_on(session.pump_until(duration, &mut |trace| {
            lamps.scan(trace);
            false
        }))
    };
    let reply = rcon.command(&format!("tick step {steps}"))?;
    let stepping = Instant::now();
    lamps.start = stepping;
    let target = start + i64::from(steps);
    let timeout = Duration::from_millis(u64::from(steps) * STEP_MS) + Duration::from_secs(30);
    let deadline = stepping + timeout;
    if !scenario.lamps.is_empty() {
        // Most of the run without RCON calls: arrival times stay sharp.
        let quiet = f64::from(steps) * TICK_MS * QUIET_SHARE;
        pump(session, &mut lamps, Duration::from_secs_f64(quiet / 1000.0))?;
    }
    let mut reached = Instant::now();
    let mut now = game_time(rcon, label)?;
    while now < target {
        ensure!(
            Instant::now() < deadline,
            "{label}: {} of {steps} steps ran within {} s (`tick step` answered `{}`)",
            now - start,
            timeout.as_secs(),
            reply.trim()
        );
        pump(session, &mut lamps, POLL)?;
        reached = Instant::now();
        now = game_time(rcon, label)?;
    }
    pump(session, &mut lamps, AFTER_STEPS)?;
    let end = game_time(rcon, label)?;
    capture.game_time = (start, end);
    capture.tick_ms = reached.duration_since(stepping).as_secs_f64() * 1000.0 / f64::from(steps);
    capture.lamps = lamps.traces(&scenario.lamps);
    Ok(())
}

/// Copies the files of `from` (if it exists) into `to`.
pub(crate) fn copy_files(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    if !from.is_dir() {
        return Ok(());
    }
    for entry in std::fs::read_dir(from).with_context(|| format!("listing {}", from.display()))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))
                .with_context(|| format!("copying {}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Follows the lamps of a gallery scenario through the observer's block updates.
struct LampRecorder {
    /// The lamps' blocks.
    positions: Vec<[i32; 3]>,
    /// Trace packets already scanned.
    seen: usize,
    /// When the steps started.
    start: Instant,
    /// Per lamp: when it changed and whether it is lit.
    changes: Vec<Vec<(Duration, bool)>>,
}

impl LampRecorder {
    fn new(lamps: &[Lamp], seen: usize) -> Self {
        Self {
            positions: lamps.iter().map(|l| l.pos).collect(),
            seen,
            start: Instant::now(),
            changes: vec![Vec::new(); lamps.len()],
        }
    }

    /// Records the lamp changes among the packets received since the last scan, at the
    /// current time.
    fn scan(&mut self, trace: &JoinTrace) {
        if self.positions.is_empty() {
            self.seen = trace.packets.len();
            return;
        }
        let at = Instant::now().saturating_duration_since(self.start);
        for packet in trace.packets.iter().skip(self.seen) {
            if packet.state != plank_protocol::State::Play {
                continue;
            }
            for (pos, state) in block_changes(packet.id, &packet.body) {
                if let Some(lamp) = self.positions.iter().position(|p| *p == pos) {
                    let lit = u16::try_from(state)
                        .ok()
                        .and_then(crate::model::canonical_state_name)
                        .is_some_and(|name| name.contains("lit=true"));
                    self.changes[lamp].push((at, lit));
                }
            }
        }
        self.seen = trace.packets.len();
    }

    /// The traces, named after `lamps`.
    fn traces(self, lamps: &[Lamp]) -> Vec<LampTrace> {
        lamps
            .iter()
            .zip(self.changes)
            .map(|(lamp, changes)| LampTrace {
                name: lamp.name.clone(),
                changes: changes
                    .into_iter()
                    .map(|(at, lit)| (at.as_secs_f64() * 1000.0, lit))
                    .collect(),
            })
            .collect()
    }
}

/// The block changes of a `block_update` or `section_blocks_update` body (none for other
/// packets or bodies that do not decode).
pub fn block_changes(id: i32, body: &[u8]) -> Vec<([i32; 3], i32)> {
    if id == cb::BLOCK_UPDATE {
        decode_exact::<BlockUpdate>(body).map_or_else(
            |_| Vec::new(),
            |u| vec![([u.pos.x, u.pos.y, u.pos.z], u.state.0)],
        )
    } else if id == cb::SECTION_BLOCKS_UPDATE {
        decode_exact::<SectionBlocksUpdate>(body).map_or_else(
            |_| Vec::new(),
            |u| {
                let s = u.section;
                u.changes
                    .iter()
                    .map(|c| {
                        let pos = [
                            s.x * 16 + i32::from(c.x),
                            s.y * 16 + i32::from(c.y),
                            s.z * 16 + i32::from(c.z),
                        ];
                        (pos, c.state)
                    })
                    .collect()
            },
        )
    } else {
        Vec::new()
    }
}

/// The failures of two frozen runs: every build must have succeeded and both servers must
/// have run exactly `steps` ticks.
pub fn check_captures(
    scenario: &EntityScenario,
    steps: u32,
    paper: &FrozenCapture,
    plank: &FrozenCapture,
) -> Vec<String> {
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
            if !reply.contains(success_marker(build)) {
                failures.push(format!(
                    "build {} (`{}`) failed on {label}: `{reply}`",
                    i + 1,
                    build.command()
                ));
            }
        }
        for (trigger, reply) in scenario.triggers.iter().zip(&side.triggers) {
            if refused(reply) {
                failures.push(format!("trigger `{trigger}` failed on {label}: `{reply}`"));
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
    failures
}

// =============================================================================================
// Frozen comparisons
// =============================================================================================

/// The disk and entity comparisons of a frozen run, and the statistical failures.
fn compare_frozen(
    options: &EntitiesOptions,
    known: &KnownDifferences,
    (paper_world, plank_world): (&Path, &Path),
) -> Result<(DiffReport, DiffReport, Vec<String>)> {
    let scenario = &options.scenario;
    let square = scenario.square();
    let read = |world: &Path, label: &str, kind: SourceKind| -> Result<NormalizedWorld> {
        let mut normalized = crate::disk::read_world(world, OVERWORLD, Some(&square), label)?;
        normalized.source.kind = kind;
        Ok(normalized)
    };
    let paper = read(paper_world, crate::disk::PAPER_LABEL, SourceKind::PaperDisk)?;
    let mut plank = read(
        plank_world,
        crate::plank_source::LABEL,
        SourceKind::PlankAnvil,
    )?;
    let mut errors = Vec::new();
    let mut notes = Vec::new();
    let mut added = Vec::new();
    match scenario.kind {
        ScenarioKind::Drop => {
            let anvils = excuse_anvil_damage(&paper, &mut plank);
            notes.push(anvils.note());
            if let Some(failure) = anvils.failure() {
                errors.push(failure);
            }
            added.push((Category::AnvilDamage, anvils.found));
        }
        ScenarioKind::Craters => {
            let craters = crater_statistics(scenario, &paper, &plank);
            notes.extend(craters.notes);
            added.push((Category::CraterRing, craters.beyond));
            added.push((Category::CraterRingRandom, craters.within));
            let masked = mask_craters(scenario, &paper, &mut plank);
            notes.push(format!(
                "crater spheres of radius {} around {} sites: {masked} blocks taken from Paper's \
                 side; light, heightmaps and section counts of the chunks they touch not compared",
                scenario.rings,
                scenario.sites.len()
            ));
        }
        ScenarioKind::Gallery => {
            let targets = excuse_target_power(&paper, &mut plank);
            notes.push(format!(
                "targets powered on both sides at different levels (the level follows where the \
                 projectile hit): {targets}, given Paper's level on Plank's side"
            ));
            notes.push(format!(
                "fire blocks: Paper {}, Plank {} (compared on disk with every other block)",
                count_blocks(&paper, "minecraft:fire"),
                count_blocks(&plank, "minecraft:fire")
            ));
        }
        ScenarioKind::Living => {}
    }
    let known = known
        .clone()
        .for_light_trust(plank_config::LightConfig::default().write_trusted);
    let required: BTreeSet<ChunkCoord> = square.chunks().into_iter().collect();
    let mut disk = diff_worlds_expecting(
        &paper,
        &plank,
        Scope::Disk,
        &format!("Disk after `{}`: Paper vs Plank", scenario.name),
        &options.diff,
        &known,
        &Expectations {
            required,
            ..Expectations::default()
        },
    );
    for (category, found) in added {
        add_category(&mut disk, category, found, &options.diff, &known);
    }
    disk.notes.push(format!(
        "compared area: {} chunks within {} of chunk {} (scenario `area`)",
        square.chunk_count(),
        square.radius,
        square.center
    ));
    disk.notes.extend(notes);
    let chunks = square.chunks();
    let paper_entities = read_entities(paper_world, &chunks)?;
    let plank_entities = read_entities(plank_world, &chunks)?;
    let entities = compare_entities(
        scenario,
        (&paper_entities, &plank_entities),
        chunks.len(),
        &options.diff,
        &known,
    );
    Ok((disk, entities, errors))
}

/// The anvil family's damage stages, least damaged first.
pub const ANVILS: [&str; 3] = [
    "minecraft:anvil",
    "minecraft:chipped_anvil",
    "minecraft:damaged_anvil",
];

/// The damage stage and the properties of an anvil state (`None` for other blocks).
pub fn anvil_stage(state: &str) -> Option<(usize, &str)> {
    let (name, properties) = state.split_once('[').unwrap_or((state, ""));
    ANVILS
        .iter()
        .position(|a| *a == name)
        .map(|stage| (stage, properties))
}

/// The census group of anvil items of every damage stage: a falling anvil that breaks drops
/// its item, and which stage it drops is compared on its own (`entities.anvil_item`).
pub const ANVIL_ITEMS: &str = "item minecraft:anvil (any stage)";

/// What the anvil window found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AnvilWindow {
    /// The positions whose damage stage alone differs.
    pub found: AddedDifferences,
    /// Anvils per stage on Paper's side.
    pub paper: [u64; 3],
    /// Anvils per stage on Plank's side.
    pub plank: [u64; 3],
}

impl AnvilWindow {
    /// The chip rates of both servers.
    pub fn note(&self) -> String {
        let rate = |stages: &[u64; 3]| {
            let total: u64 = stages.iter().sum();
            format!(
                "{} of {total} anvils damaged ({} chipped, {} damaged)",
                stages[1] + stages[2],
                stages[1],
                stages[2]
            )
        };
        format!(
            "anvils after landing: Paper {}; Plank {}",
            rate(&self.paper),
            rate(&self.plank)
        )
    }

    /// A failure when the two chip rates differ by more than three standard deviations of a
    /// difference of proportions (plus 0.1).
    #[allow(clippy::cast_precision_loss, reason = "block counts")]
    pub fn failure(&self) -> Option<String> {
        let (np, nk) = (
            self.paper.iter().sum::<u64>(),
            self.plank.iter().sum::<u64>(),
        );
        if np == 0 || nk == 0 {
            return (np != nk).then(|| format!("anvils: Paper has {np}, Plank {nk}"));
        }
        let pa = (self.paper[1] + self.paper[2]) as f64 / np as f64;
        let pb = (self.plank[1] + self.plank[2]) as f64 / nk as f64;
        let pooled = f64::midpoint(pa, pb);
        let sigma = (pooled * (1.0 - pooled) * (1.0 / np as f64 + 1.0 / nk as f64)).sqrt();
        ((pa - pb).abs() > 3.0 * sigma + 0.1).then(|| {
            format!(
                "anvil chip rates differ beyond 3σ + 0.1: Paper {pa:.2}, Plank {pb:.2} (σ {sigma:.3})"
            )
        })
    }
}

/// The anvil window (M10 D3): counts anvils per stage on both sides and, where both sides
/// hold an anvil with the same properties whose stage alone differs, records the position and
/// gives Plank's side Paper's state, so the chunk differ does not count it as `blocks.state`.
pub fn excuse_anvil_damage(paper: &NormalizedWorld, plank: &mut NormalizedWorld) -> AnvilWindow {
    let mut window = AnvilWindow::default();
    let mut chunks = BTreeSet::new();
    for (pos, chunk) in &mut plank.chunks {
        let Some(reference) = paper.chunks.get(pos) else {
            continue;
        };
        for section in &mut chunk.sections {
            let Some(theirs) = reference.sections.iter().find(|s| s.y == section.y) else {
                continue;
            };
            let has_anvil = |p: &Paletted| p.palette.iter().any(|s| anvil_stage(s).is_some());
            if !has_anvil(&section.blocks) && !has_anvil(&theirs.blocks) {
                continue;
            }
            let mut values: Vec<String> = (0..SECTION_BLOCKS)
                .map(|i| section.blocks.get(i).to_owned())
                .collect();
            let mut changed = false;
            for (i, value) in values.iter_mut().enumerate() {
                let left = theirs.blocks.get(i);
                let (a, b) = (anvil_stage(left), anvil_stage(value));
                if let Some((stage, _)) = a {
                    window.paper[stage] += 1;
                }
                if let Some((stage, _)) = b {
                    window.plank[stage] += 1;
                }
                if let (Some((sa, pa)), Some((sb, pb))) = (a, b)
                    && sa != sb
                    && pa == pb
                {
                    let local = |v: usize| i32::try_from(v).unwrap_or_default();
                    let block = [
                        pos.x * 16 + local(i & 15),
                        section.y * 16 + local(i >> 8),
                        pos.z * 16 + local((i >> 4) & 15),
                    ];
                    window.found.push(Example {
                        chunk: *pos,
                        block: Some(block),
                        section: Some(section.y),
                        left: left.to_owned(),
                        right: value.clone(),
                        note: None,
                    });
                    left.clone_into(value);
                    chunks.insert(*pos);
                    changed = true;
                }
            }
            if changed {
                section.blocks = Paletted::from_values(&values);
            }
        }
    }
    window.found.chunks_affected = chunks.len();
    window
}

/// The power of a target block state (`None` for other blocks).
pub fn target_power(state: &str) -> Option<u8> {
    let (name, properties) = state.split_once('[').unwrap_or((state, ""));
    (name == "minecraft:target").then(|| {
        properties
            .trim_end_matches(']')
            .split(',')
            .find_map(|p| p.strip_prefix("power="))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    })
}

/// The target window (`gallery`): where both sides hold a target, both powered, at different
/// levels, Plank's side gets Paper's state. Returns the number of such targets.
pub fn excuse_target_power(paper: &NormalizedWorld, plank: &mut NormalizedWorld) -> usize {
    let mut excused = 0;
    for (pos, chunk) in &mut plank.chunks {
        let Some(reference) = paper.chunks.get(pos) else {
            continue;
        };
        for section in &mut chunk.sections {
            let Some(theirs) = reference.sections.iter().find(|s| s.y == section.y) else {
                continue;
            };
            let has_target = |p: &Paletted| p.palette.iter().any(|s| target_power(s).is_some());
            if !has_target(&section.blocks) || !has_target(&theirs.blocks) {
                continue;
            }
            let mut values: Vec<String> = (0..SECTION_BLOCKS)
                .map(|i| section.blocks.get(i).to_owned())
                .collect();
            let mut changed = false;
            for (i, value) in values.iter_mut().enumerate() {
                let left = theirs.blocks.get(i);
                if let (Some(a), Some(b)) = (target_power(left), target_power(value))
                    && a != b
                    && a > 0
                    && b > 0
                {
                    left.clone_into(value);
                    excused += 1;
                    changed = true;
                }
            }
            if changed {
                section.blocks = Paletted::from_values(&values);
            }
        }
    }
    excused
}

/// How many blocks of `block` (any state) a world holds.
pub fn count_blocks(world: &NormalizedWorld, block: &str) -> usize {
    let matches = |state: &str| state.split('[').next() == Some(block);
    world
        .chunks
        .values()
        .flat_map(|chunk| &chunk.sections)
        .filter(|section| section.blocks.palette.iter().any(|s| matches(s)))
        .map(|section| {
            (0..SECTION_BLOCKS)
                .filter(|&i| matches(section.blocks.get(i)))
                .count()
        })
        .sum()
}

/// Mean and sample standard deviation.
#[allow(clippy::cast_precision_loss, reason = "small sample sizes")]
pub fn mean_sd(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 0.0);
    }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    if values.len() < 2 {
        return (mean, 0.0);
    }
    let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0);
    (mean, var.sqrt())
}

/// Whether two samples' means agree within three pooled standard deviations plus `floor`
/// (design §4).
pub fn means_agree(a: &[f64], b: &[f64], floor: f64) -> bool {
    let ((ma, sa), (mb, sb)) = (mean_sd(a), mean_sd(b));
    let pooled = f64::midpoint(sa * sa, sb * sb).sqrt();
    (ma - mb).abs() <= 3.0 * pooled + floor
}

/// What the crater statistics found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CraterStatistics {
    /// Rings beyond the bound.
    pub beyond: AddedDifferences,
    /// Rings within the bound whose means differ.
    pub within: AddedDifferences,
    /// Per-site totals.
    pub notes: Vec<String>,
}

/// The ring of `pos` around `site` (floor of the distance between block centres).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a small non-negative distance"
)]
fn ring_of(site: [i32; 3], pos: [i32; 3]) -> u32 {
    let d2: i64 = (0..3).map(|i| i64::from(pos[i] - site[i]).pow(2)).sum();
    #[allow(clippy::cast_precision_loss, reason = "small integers")]
    let distance = (d2 as f64).sqrt();
    distance.floor() as u32
}

/// Every position within `rings` blocks of `site` (ring below `rings`).
fn sphere(site: [i32; 3], rings: u32) -> impl Iterator<Item = ([i32; 3], u32)> {
    let r = i32::try_from(rings).unwrap_or(0);
    (-r..=r).flat_map(move |dy| {
        (-r..=r).flat_map(move |dz| {
            (-r..=r).filter_map(move |dx| {
                let pos = [site[0] + dx, site[1] + dy, site[2] + dz];
                let ring = ring_of(site, pos);
                (ring < rings).then_some((pos, ring))
            })
        })
    })
}

/// The block at `pos` of a world (`None` outside its FULL chunks).
fn block_of(world: &NormalizedWorld, pos: [i32; 3]) -> Option<&str> {
    world
        .chunks
        .get(&ChunkCoord::of_block(pos[0], pos[2]))
        .and_then(|c| c.block_at(pos))
}

/// Whether a block state is air.
fn is_air(state: &str) -> bool {
    let name = state.split('[').next().unwrap_or(state);
    matches!(
        name,
        "minecraft:air" | "minecraft:cave_air" | "minecraft:void_air"
    )
}

/// Removed-block counts per site and ring: a block the builds placed (not air) that is air
/// on disk.
pub fn crater_counts(scenario: &EntityScenario, world: &NormalizedWorld) -> Vec<Vec<f64>> {
    let rings = usize::try_from(scenario.rings).unwrap_or(0);
    scenario
        .sites
        .iter()
        .map(|&site| {
            let mut counts = vec![0.0; rings];
            for (pos, ring) in sphere(site, scenario.rings) {
                let built = scenario.built_at(pos).map(crate::anvil::full_identifier);
                if built.as_deref().is_some_and(|b| !is_air(b))
                    && block_of(world, pos).is_some_and(is_air)
                {
                    counts[usize::try_from(ring).unwrap_or(0)] += 1.0;
                }
            }
            counts
        })
        .collect()
}

/// Per ring: the means over the sites compared within three pooled standard deviations plus
/// one block (design §4).
pub fn crater_statistics(
    scenario: &EntityScenario,
    paper: &NormalizedWorld,
    plank: &NormalizedWorld,
) -> CraterStatistics {
    let (a, b) = (
        crater_counts(scenario, paper),
        crater_counts(scenario, plank),
    );
    let mut statistics = CraterStatistics::default();
    let total = |counts: &[Vec<f64>]| -> Vec<String> {
        counts
            .iter()
            .map(|c| format!("{}", c.iter().sum::<f64>()))
            .collect()
    };
    statistics.notes.push(format!(
        "removed blocks per site: Paper [{}], Plank [{}]",
        total(&a).join(", "),
        total(&b).join(", ")
    ));
    let chunk = scenario
        .sites
        .first()
        .map_or(ChunkCoord::new(0, 0), |s| ChunkCoord::of_block(s[0], s[2]));
    for ring in 0..usize::try_from(scenario.rings).unwrap_or(0) {
        let column = |counts: &[Vec<f64>]| -> Vec<f64> { counts.iter().map(|c| c[ring]).collect() };
        let (left, right) = (column(&a), column(&b));
        let ((ma, sa), (mb, sb)) = (mean_sd(&left), mean_sd(&right));
        let show = |m: f64, s: f64| format!("mean {m:.2} sd {s:.2} (n {})", left.len());
        let example = Example {
            chunk,
            block: None,
            section: None,
            left: show(ma, sa),
            right: show(mb, sb),
            note: Some(format!(
                "ring {ring} ({ring}..{} blocks from the sites)",
                ring + 1
            )),
        };
        if !means_agree(&left, &right, 1.0) {
            statistics.beyond.push(example);
        } else if left != right {
            statistics.within.push(example);
        }
    }
    statistics
}

/// Paper's side stands for both inside the crater spheres: Plank's blocks there become
/// Paper's, and in every chunk a sphere touches Plank's light, heightmaps and section counts
/// become Paper's; saved ticks inside the spheres are dropped on both sides. Returns the
/// number of blocks taken from Paper.
pub fn mask_craters(
    scenario: &EntityScenario,
    paper: &NormalizedWorld,
    plank: &mut NormalizedWorld,
) -> usize {
    let mut inside: BTreeMap<ChunkCoord, BTreeSet<[i32; 3]>> = BTreeMap::new();
    for &site in &scenario.sites {
        for (pos, _) in sphere(site, scenario.rings) {
            inside
                .entry(ChunkCoord::of_block(pos[0], pos[2]))
                .or_default()
                .insert(pos);
        }
    }
    let mut masked = 0;
    for (pos, positions) in &inside {
        let (Some(reference), Some(chunk)) = (paper.chunks.get(pos), plank.chunks.get_mut(pos))
        else {
            continue;
        };
        for section in &mut chunk.sections {
            let Some(theirs) = reference.sections.iter().find(|s| s.y == section.y) else {
                continue;
            };
            let mut values: Vec<String> = (0..SECTION_BLOCKS)
                .map(|i| section.blocks.get(i).to_owned())
                .collect();
            let mut changed = false;
            for p in positions.iter().filter(|p| p[1] >> 4 == section.y) {
                let i = usize::try_from(((p[1] & 15) << 8) | ((p[2] & 15) << 4) | (p[0] & 15))
                    .unwrap_or_default();
                if values[i] != theirs.blocks.get(i) {
                    theirs.blocks.get(i).clone_into(&mut values[i]);
                    masked += 1;
                    changed = true;
                }
            }
            if changed {
                section.blocks = Paletted::from_values(&values);
            }
            section.non_air = theirs.non_air;
            section.fluids = theirs.fluids;
        }
        chunk.light.clone_from(&reference.light);
        chunk.heightmaps.clone_from(&reference.heightmaps);
    }
    let all: BTreeSet<[i32; 3]> = inside.into_values().flatten().collect();
    for lists in plank.ticks.iter_mut().flat_map(|t| t.values_mut()) {
        lists.block.retain(|t| !all.contains(&t.pos));
        lists.fluid.retain(|t| !all.contains(&t.pos));
    }
    masked
}

// =============================================================================================
// Entities
// =============================================================================================

/// One saved entity, reduced for the comparison.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedEntity {
    /// The entity chunk it was saved in.
    pub chunk: ChunkCoord,
    /// Its type.
    pub id: String,
    /// Its position.
    pub pos: [f64; 3],
    /// Its census group (`item minecraft:sand`, `falling_block minecraft:anvil[...]`, the
    /// type otherwise).
    pub group: String,
    /// The item id of an anvil item, whose group is [`ANVIL_ITEMS`] whatever its stage.
    pub stage: Option<String>,
    /// Units it stands for (an item stack's count, else 1).
    pub units: u32,
    /// Its compared keys.
    pub keys: BTreeSet<String>,
    /// Its compared values ([`COMPARED_VALUES`]), as SNBT.
    pub values: BTreeMap<String, String>,
}

/// Whether a key is compared.
fn compared_key(key: &str) -> bool {
    !IGNORED_KEYS.contains(&key) && !IGNORED_PREFIXES.iter().any(|p| key.starts_with(p))
}

/// The SNBT text of a tag (for values in examples).
fn snbt(tag: &Tag) -> String {
    plank_testkit::blocks_cases::canon(tag)
}

/// Reduces an entity compound saved in `chunk`.
pub fn saved_entity(chunk: ChunkCoord, entity: &Compound) -> SavedEntity {
    let id = entity
        .string("id")
        .map_or_else(|| "<no id>".to_owned(), crate::anvil::full_identifier);
    let pos = entity
        .numbers("Pos")
        .filter(|p| p.len() == 3)
        .map_or([f64::NAN; 3], |p| [p[0], p[1], p[2]]);
    let item = entity.compound("Item");
    let mut stage = None;
    let (group, units) = match (id.as_str(), item) {
        ("minecraft:item", Some(item)) => {
            let name = item
                .string("id")
                .map_or_else(|| "?".to_owned(), crate::anvil::full_identifier);
            let count = item
                .int("count")
                .map_or(1, |c| u32::try_from(c).unwrap_or(0));
            if ANVILS.contains(&name.as_str()) {
                stage = Some(name);
                (ANVIL_ITEMS.to_owned(), count)
            } else {
                (format!("item {name}"), count)
            }
        }
        ("minecraft:falling_block", _) => {
            let state = entity.get("BlockState").map_or_else(
                || "?".to_owned(),
                |t| t.as_str().map_or_else(|| snbt(t), str::to_owned),
            );
            (format!("falling_block {state}"), 1)
        }
        _ => (id.clone(), 1),
    };
    let keys = entity
        .iter()
        .map(|(k, _)| k)
        .filter(|k| compared_key(k))
        .map(str::to_owned)
        .collect();
    let wanted = COMPARED_VALUES
        .iter()
        .find(|(kind, _)| *kind == id)
        .map_or(&[][..], |(_, keys)| *keys);
    let values = wanted
        .iter()
        .filter_map(|k| entity.get(k).map(|t| ((*k).to_owned(), snbt(t))))
        .collect();
    SavedEntity {
        chunk,
        id,
        pos,
        group,
        stage,
        units,
        keys,
        values,
    }
}

/// Entity types left out of an end comparison: Paper spawns the dragon (and its fight's
/// crystals) while Plank has no dragon until the mob work, so the two never match.
pub const END_FIGHT_ENTITIES: [&str; 2] = ["minecraft:ender_dragon", "minecraft:end_crystal"];

/// Whether `id` is left out of the entity comparison of `dimension`: the dragon and the end
/// crystals in the end only.
pub fn excluded_entity(dimension: &str, id: &str) -> bool {
    dimension == crate::settings::END && END_FIGHT_ENTITIES.contains(&id)
}

/// The entities saved in the entity chunks `chunks` of a world folder (the overworld's).
pub fn read_entities(world: &Path, chunks: &[ChunkCoord]) -> Result<Vec<SavedEntity>> {
    read_entities_in(world, crate::settings::OVERWORLD, chunks)
}

/// The entities saved in the entity chunks `chunks` of `dimension` in a world folder, without
/// the ones [`excluded_entity`] names.
pub fn read_entities_in(
    world: &Path,
    dimension: &str,
    chunks: &[ChunkCoord],
) -> Result<Vec<SavedEntity>> {
    let (namespace, path) = dimension
        .split_once(':')
        .unwrap_or(("minecraft", dimension));
    let dir = world
        .join("dimensions")
        .join(namespace)
        .join(path)
        .join("entities");
    let mut entities = Vec::new();
    if !dir.is_dir() {
        return Ok(entities);
    }
    let regions: BTreeSet<(i32, i32)> = chunks.iter().map(|c| c.region()).collect();
    for (rx, rz) in regions {
        let path = dir.join(format!("r.{rx}.{rz}.mca"));
        if !path.is_file() {
            continue;
        }
        for record in world_scan::read_region(&path)? {
            let chunk = ChunkCoord::new(record.pos.x, record.pos.z);
            if !chunks.contains(&chunk) {
                continue;
            }
            for entity in plank_testkit::tick_cases::saved_entities(&record) {
                let saved = saved_entity(chunk, entity);
                if !excluded_entity(dimension, &saved.id) {
                    entities.push(saved);
                }
            }
        }
    }
    Ok(entities)
}

/// Census totals per group.
fn census(entities: &[SavedEntity]) -> BTreeMap<&str, u64> {
    let mut totals = BTreeMap::new();
    for entity in entities {
        *totals.entry(entity.group.as_str()).or_default() += u64::from(entity.units);
    }
    totals
}

/// Whether the items of a scenario kind scatter by nature (no position matching).
const fn items_scatter(kind: ScenarioKind) -> bool {
    matches!(kind, ScenarioKind::Craters)
}

/// The census group of a projectile in a gallery scenario (`minecraft:arrow in fast`);
/// `None` for other entities and other kinds.
pub fn projectile_group(scenario: &EntityScenario, entity: &SavedEntity) -> Option<String> {
    (scenario.kind == ScenarioKind::Gallery && PROJECTILES.contains(&entity.id.as_str())).then(
        || {
            format!(
                "{} in {}",
                entity.id,
                scenario.zone_of(entity.pos).unwrap_or("no zone")
            )
        },
    )
}

/// Whether a saved projectile is in the ground (`inGround` true).
fn in_ground(entity: &SavedEntity) -> bool {
    entity
        .values
        .get("inGround")
        .is_some_and(|v| v == "1b" || v == "true")
}

/// An entity's compared values as one line.
fn values_text(entity: &SavedEntity) -> String {
    entity
        .values
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The entity comparison (see the module documentation).
#[allow(clippy::too_many_lines, reason = "one pass per rule")]
pub fn compare_entities(
    scenario: &EntityScenario,
    (paper, plank): (&[SavedEntity], &[SavedEntity]),
    chunks: usize,
    options: &DiffOptions,
    known: &KnownDifferences,
) -> DiffReport {
    let mut report = empty_report(
        Scope::Disk,
        &format!("Saved entities after `{}`: Paper vs Plank", scenario.name),
        (crate::disk::PAPER_LABEL, crate::plank_source::LABEL),
        chunks,
    );
    let mut count = AddedDifferences::default();
    let mut count_random = AddedDifferences::default();
    let mut position = AddedDifferences::default();
    let mut scatter = AddedDifferences::default();
    let mut data = AddedDifferences::default();
    let mut anvil_items = AddedDifferences::default();
    let anywhere = ChunkCoord::new(0, 0);
    let regroup = |side: &[SavedEntity]| -> Vec<SavedEntity> {
        side.iter()
            .cloned()
            .map(|mut e| {
                if let Some(group) = projectile_group(scenario, &e) {
                    e.group = group;
                }
                e
            })
            .collect()
    };
    let (paper, plank) = (regroup(paper), regroup(plank));
    let (paper, plank) = (paper.as_slice(), plank.as_slice());
    let mut projectiles = Vec::new();
    let summary = |totals: &BTreeMap<&str, u64>| {
        totals
            .iter()
            .map(|(g, n)| format!("{g} {n}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let (left, right) = (census(paper), census(plank));
    report.notes.push(format!(
        "census: Paper {} entities [{}]; Plank {} entities [{}]",
        paper.len(),
        summary(&left),
        plank.len(),
        summary(&right)
    ));
    let stages = |side: &[SavedEntity]| -> BTreeMap<String, u64> {
        let mut totals = BTreeMap::new();
        for e in side {
            if let Some(stage) = &e.stage {
                *totals.entry(stage.clone()).or_default() += u64::from(e.units);
            }
        }
        totals
    };
    let (sa, sb) = (stages(paper), stages(plank));
    for stage in ANVILS {
        let (a, b) = (
            sa.get(stage).copied().unwrap_or(0),
            sb.get(stage).copied().unwrap_or(0),
        );
        if a != b {
            anvil_items.push(Example {
                chunk: anywhere,
                block: None,
                section: None,
                left: a.to_string(),
                right: b.to_string(),
                note: Some(format!("item {stage}: total of the anvil items")),
            });
        }
    }
    let groups: BTreeSet<&str> = left.keys().chain(right.keys()).copied().collect();
    for group in &groups {
        let (a, b) = (
            left.get(group).copied().unwrap_or(0),
            right.get(group).copied().unwrap_or(0),
        );
        let is_item = group.starts_with("item ");
        let is_projectile = paper
            .iter()
            .chain(plank)
            .any(|e| e.group == *group && projectile_group(scenario, e).is_some());
        let random_total = (is_item && items_scatter(scenario.kind)) || is_projectile;
        if a != b {
            let example = Example {
                chunk: anywhere,
                block: None,
                section: None,
                left: a.to_string(),
                right: b.to_string(),
                note: Some(format!("{group}: total")),
            };
            #[allow(clippy::cast_precision_loss, reason = "entity counts")]
            let bound = 3.0 * ((a + b) as f64).sqrt() + 2.0;
            #[allow(clippy::cast_precision_loss, reason = "entity counts")]
            let within = (a.abs_diff(b) as f64) <= bound;
            if random_total && within {
                count_random.push(example);
            } else {
                count.push(example);
            }
        }
        let members = |side: &[SavedEntity]| -> Vec<SavedEntity> {
            side.iter().filter(|e| e.group == *group).cloned().collect()
        };
        let (ours, theirs) = (members(paper), members(plank));
        let key_set = |side: &[SavedEntity]| -> BTreeSet<String> {
            side.iter().flat_map(|e| e.keys.iter().cloned()).collect()
        };
        let (ka, kb) = (key_set(&ours), key_set(&theirs));
        if !ours.is_empty() && !theirs.is_empty() && ka != kb {
            let only = |x: &BTreeSet<String>, y: &BTreeSet<String>| {
                x.difference(y).cloned().collect::<Vec<_>>().join(" ")
            };
            data.push(Example {
                chunk: anywhere,
                block: None,
                section: None,
                left: only(&ka, &kb),
                right: only(&kb, &ka),
                note: Some(format!("{group}: keys on one side only")),
            });
        }
        if is_item && items_scatter(scenario.kind) {
            continue;
        }
        if is_projectile {
            let grounded = |side: &[SavedEntity]| side.iter().filter(|e| in_ground(e)).count();
            projectiles.push(format!(
                "{group}: Paper {} ({} in the ground), Plank {} ({} in the ground)",
                ours.len(),
                grounded(&ours),
                theirs.len(),
                grounded(&theirs)
            ));
            let rows = |side: &[SavedEntity]| -> BTreeSet<String> {
                side.iter().map(values_text).collect()
            };
            let (ra, rb) = (rows(&ours), rows(&theirs));
            if !ours.is_empty() && !theirs.is_empty() && ra != rb {
                let only = |x: &BTreeSet<String>, y: &BTreeSet<String>| {
                    x.difference(y).cloned().collect::<Vec<_>>().join("; ")
                };
                data.push(Example {
                    chunk: anywhere,
                    block: None,
                    section: None,
                    left: only(&ra, &rb),
                    right: only(&rb, &ra),
                    note: Some(format!("{group}: value rows on one side only")),
                });
            }
            continue;
        }
        // Units: an item stack once per item, so merges do not matter.
        let units = |side: &[SavedEntity]| -> Vec<usize> {
            side.iter()
                .enumerate()
                .flat_map(|(i, e)| std::iter::repeat_n(i, usize::try_from(e.units).unwrap_or(0)))
                .collect()
        };
        let (ua, ub) = (units(&ours), units(&theirs));
        let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
        for (ia, &ea) in ua.iter().enumerate() {
            for (ib, &eb) in ub.iter().enumerate() {
                pairs.push((distance(ours[ea].pos, theirs[eb].pos), ia, ib));
            }
        }
        pairs.sort_by(|x, y| x.0.total_cmp(&y.0));
        let (mut used_a, mut used_b) = (vec![false; ua.len()], vec![false; ub.len()]);
        let mut checked_pairs = BTreeSet::new();
        for (d, ia, ib) in pairs {
            if used_a[ia] || used_b[ib] || d > scenario.tolerance {
                continue;
            }
            used_a[ia] = true;
            used_b[ib] = true;
            let (ea, eb) = (&ours[ua[ia]], &theirs[ub[ib]]);
            if d > 1e-3 {
                scatter.push(entity_example(
                    ea,
                    Some(eb),
                    group,
                    &format!("{d:.3} blocks apart"),
                ));
            }
            if !is_item && checked_pairs.insert((ua[ia], ub[ib])) && ea.values != eb.values {
                data.push(Example {
                    chunk: ea.chunk,
                    block: Some(block_of_pos(ea.pos)),
                    section: None,
                    left: values_text(ea),
                    right: values_text(eb),
                    note: Some(format!("{group}: values")),
                });
            }
        }
        // An item cluster's random spawn motion can carry a unit beyond the tolerance: when
        // the group's totals match, an unmatched item is scatter (M10b lead ruling).
        let unmatched_scatter = is_item && a == b;
        let (missing, extra) = if unmatched_scatter {
            (
                "no Plank counterpart within the tolerance; the totals match",
                "no Paper counterpart within the tolerance; the totals match",
            )
        } else {
            (
                "no Plank counterpart within the tolerance",
                "no Paper counterpart within the tolerance",
            )
        };
        let found = if unmatched_scatter {
            &mut scatter
        } else {
            &mut position
        };
        for (ia, used) in used_a.iter().enumerate() {
            if !used {
                found.push(entity_example(&ours[ua[ia]], None, group, missing));
            }
        }
        for (ib, used) in used_b.iter().enumerate() {
            if !used {
                let mut example = entity_example(&theirs[ub[ib]], None, group, extra);
                std::mem::swap(&mut example.left, &mut example.right);
                found.push(example);
            }
        }
    }
    if !projectiles.is_empty() {
        report.notes.push(format!(
            "projectiles on disk per zone (totals compared within 3√(a + b) + 2, positions not \
             matched): {}",
            projectiles.join("; ")
        ));
    }
    for (label, side) in [("Paper", paper), ("Plank", plank)] {
        for e in side {
            let stands = ChunkCoord::of_block(block_of_pos(e.pos)[0], block_of_pos(e.pos)[2]);
            if e.pos.iter().all(|v| v.is_finite()) && stands != e.chunk {
                let mut example = entity_example(
                    e,
                    None,
                    &e.group,
                    &format!(
                        "{label} saved it in chunk {} but it stands in {stands}",
                        e.chunk
                    ),
                );
                if label == "Plank" {
                    std::mem::swap(&mut example.left, &mut example.right);
                }
                data.push(example);
            }
        }
    }
    let chunks_of = |found: &mut AddedDifferences| {
        found.chunks_affected = found
            .examples
            .iter()
            .filter(|e| e.block.is_some())
            .map(|e| e.chunk)
            .collect::<BTreeSet<_>>()
            .len();
    };
    for (category, mut found) in [
        (Category::EntityCount, count),
        (Category::EntityCountRandom, count_random),
        (Category::EntityPosition, position),
        (Category::EntityScatter, scatter),
        (Category::EntityData, data),
        (Category::AnvilItem, anvil_items),
    ] {
        chunks_of(&mut found);
        add_category(&mut report, category, found, options, known);
    }
    report.notes.push(format!(
        "keys never compared: {} and keys starting with {}; positions matched within {} blocks{}",
        IGNORED_KEYS.join(", "),
        IGNORED_PREFIXES.join(", "),
        scenario.tolerance,
        match scenario.kind {
            ScenarioKind::Craters => {
                "; items compared by totals only (statistical bound 3√(a + b) + 2)"
            }
            ScenarioKind::Gallery => "; projectiles compared per zone by totals and value rows",
            _ => "; an unmatched item is scatter when its group's totals match",
        }
    ));
    report
}

/// Euclidean distance.
fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f64>().sqrt()
}

/// The block holding a position.
#[allow(
    clippy::cast_possible_truncation,
    reason = "positions inside the world"
)]
fn block_of_pos(pos: [f64; 3]) -> [i32; 3] {
    pos.map(|v| if v.is_finite() { v.floor() as i32 } else { 0 })
}

/// An example for an entity (Paper's side left), with its counterpart when it has one.
fn entity_example(
    entity: &SavedEntity,
    other: Option<&SavedEntity>,
    group: &str,
    note: &str,
) -> Example {
    let show = |e: &SavedEntity| {
        format!(
            "{} at ({:.3}, {:.3}, {:.3})",
            e.group, e.pos[0], e.pos[1], e.pos[2]
        )
    };
    Example {
        chunk: entity.chunk,
        block: Some(block_of_pos(entity.pos)),
        section: None,
        left: show(entity),
        right: other.map_or_else(|| "-".to_owned(), show),
        note: Some(format!("{group}: {note}")),
    }
}

// =============================================================================================
// Lamps (gallery)
// =============================================================================================

/// One lamp's pulses on one server, in ticks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LampStats {
    /// Pulses (unlit to lit).
    pub pulses: u32,
    /// Ticks lit (a pulse still lit at the end counts up to the last step).
    pub on_ticks: u32,
    /// The lengths of the closed pulses, in order.
    pub lengths: Vec<u32>,
    /// Whether the lamp was lit at the end.
    pub lit_at_end: bool,
}

impl LampStats {
    /// The median length of the closed pulses (the lower middle one; `None` without one).
    pub fn median(&self) -> Option<u32> {
        let mut sorted = self.lengths.clone();
        sorted.sort_unstable();
        sorted.get(sorted.len().saturating_sub(1) / 2).copied()
    }
}

/// A lamp's pulses from its changes (milliseconds after the steps started), with `tick_ms`
/// milliseconds per tick, over `steps` ticks. Repeated states (a lamp updated without a
/// change) are ignored.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "tick counts of a run of at most 24000 steps"
)]
pub fn lamp_stats(changes: &[(f64, bool)], tick_ms: f64, steps: u32) -> LampStats {
    let tick_ms = if tick_ms.is_finite() && tick_ms > 0.0 {
        tick_ms
    } else {
        TICK_MS
    };
    let ticks = |ms: f64| (ms / tick_ms).clamp(0.0, f64::from(steps));
    let mut stats = LampStats::default();
    let mut lit_since: Option<f64> = None;
    for &(at, lit) in changes {
        match (lit, lit_since) {
            (true, None) => {
                stats.pulses += 1;
                lit_since = Some(ticks(at));
            }
            (false, Some(since)) => {
                let length = (ticks(at) - since).round().max(0.0) as u32;
                stats.lengths.push(length);
                stats.on_ticks += length;
                lit_since = None;
            }
            _ => {}
        }
    }
    if let Some(since) = lit_since {
        stats.on_ticks += (f64::from(steps) - since).round().max(0.0) as u32;
        stats.lit_at_end = true;
    }
    stats
}

/// Whether two counts agree within `3 √(a + b) + 2 + slack`.
#[allow(clippy::cast_precision_loss, reason = "tick counts")]
fn counts_agree(a: u32, b: u32, slack: u32) -> bool {
    let bound = 3.0 * f64::from(a + b).sqrt() + 2.0 + f64::from(slack);
    f64::from(a.abs_diff(b)) <= bound
}

/// The lamp comparison of a gallery run (see the module documentation): a notes-only report
/// and the failures.
pub fn compare_lamps(
    scenario: &EntityScenario,
    steps: u32,
    paper: &FrozenCapture,
    plank: &FrozenCapture,
) -> (DiffReport, Vec<String>) {
    let mut report = empty_report(
        Scope::Disk,
        &format!("Lamps during `{}`: Paper vs Plank", scenario.name),
        (crate::disk::PAPER_LABEL, crate::plank_source::LABEL),
        scenario.lamps.len(),
    );
    let mut failures = Vec::new();
    report.notes.push(format!(
        "measured tick length during the {steps} steps: Paper {:.1} ms, Plank {:.1} ms",
        paper.tick_ms, plank.tick_ms
    ));
    let stats = |capture: &FrozenCapture, index: usize| {
        capture
            .lamps
            .get(index)
            .map_or_else(LampStats::default, |t| {
                lamp_stats(&t.changes, capture.tick_ms, steps)
            })
    };
    let show = |s: &LampStats| {
        format!(
            "{} pulses, {} ticks lit, median {}{}",
            s.pulses,
            s.on_ticks,
            s.median().map_or_else(|| "-".to_owned(), |m| m.to_string()),
            if s.lit_at_end { ", lit at the end" } else { "" }
        )
    };
    for (index, lamp) in scenario.lamps.iter().enumerate() {
        let (a, b) = (stats(paper, index), stats(plank, index));
        report.notes.push(format!(
            "lamp {} {:?}: Paper {}; Plank {}",
            lamp.name,
            lamp.pos,
            show(&a),
            show(&b)
        ));
        let name = &lamp.name;
        if (a.pulses == 0) != (b.pulses == 0) {
            failures.push(format!(
                "lamp {name}: lit on one side only: Paper {} pulses, Plank {}",
                a.pulses, b.pulses
            ));
        } else if !counts_agree(a.pulses, b.pulses, 0) {
            failures.push(format!(
                "lamp {name}: pulses differ beyond 3√(a + b) + 2: Paper {}, Plank {}",
                a.pulses, b.pulses
            ));
        }
        if !counts_agree(a.on_ticks, b.on_ticks, a.pulses.max(b.pulses)) {
            failures.push(format!(
                "lamp {name}: ticks lit differ beyond 3√(a + b) + 2 + one per pulse: Paper {}, \
                 Plank {}",
                a.on_ticks, b.on_ticks
            ));
        }
        if let (Some(ma), Some(mb)) = (a.median(), b.median())
            && ma.abs_diff(mb) > PULSE_SLACK
        {
            failures.push(format!(
                "lamp {name}: median pulse lengths differ by more than {PULSE_SLACK} ticks: \
                 Paper {ma}, Plank {mb}"
            ));
        }
    }
    (report, failures)
}

// =============================================================================================
// Living runs
// =============================================================================================

/// One player's samples: health, food and saturation per second (index 0: when the clock
/// started).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlayerSamples {
    /// The player's name.
    pub name: String,
    /// `(health, food, saturation)` at each whole second.
    pub seconds: Vec<(f32, i32, f32)>,
    /// `set_health` packets received after the clock started.
    pub updates: usize,
    /// Whether the player was dead at the end.
    pub dead: bool,
}

/// What one server's living run gave.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LivingCapture {
    /// Replies to the settings, builds and triggers, in order.
    pub replies: Vec<(String, String)>,
    /// Reply per build.
    pub builds: Vec<String>,
    /// The players' samples.
    pub players: Vec<PlayerSamples>,
}

impl LivingCapture {
    /// For the stage line.
    pub fn describe(&self) -> String {
        let end: Vec<String> = self
            .players
            .iter()
            .map(|p| {
                let (h, f, s) = p.seconds.last().copied().unwrap_or_default();
                format!(
                    "{} {h:.1}/{f}/{s:.1}{}",
                    p.name,
                    if p.dead { " dead" } else { "" }
                )
            })
            .collect();
        format!("end health/food/saturation: {}", end.join(", "))
    }

    /// Builds that failed.
    pub fn failures(&self, label: &str) -> Vec<String> {
        self.builds
            .iter()
            .filter(|reply| {
                !reply.contains("Changed the block") && !reply.contains("Successfully filled")
            })
            .map(|reply| format!("a build failed on {label}: `{reply}`"))
            .collect()
    }
}

/// The name of the `index`th player of a living scenario.
pub fn living_name(index: usize) -> String {
    format!("Soak{}", index + 1)
}

/// One server's living run (see the module documentation).
fn run_living(
    kind: Kind,
    scenario: &EntityScenario,
    seconds: u32,
    view_distance: u8,
    runtime: &tokio::runtime::Runtime,
) -> Result<LivingCapture> {
    let server = start_server(kind, view_distance)?;
    let capture = runtime.block_on(drive_living(&server, scenario, seconds));
    server.stop().map(drop).ok();
    capture
}

async fn drive_living(
    server: &TickServer,
    scenario: &EntityScenario,
    seconds: u32,
) -> Result<LivingCapture> {
    let label = side_label(server.kind());
    let names: Vec<String> = (0..scenario.stands.len()).map(living_name).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let mut crew = LivingCrew::join(server, &refs).await?;
    let mut capture = LivingCapture::default();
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
        capture.replies.push((command, reply.trim().to_owned()));
    }
    for (name, [x, y, z]) in names.iter().zip(&scenario.stands) {
        crew.teleport(
            name,
            f64::from(*x) + 0.5,
            f64::from(*y),
            f64::from(*z) + 0.5,
        )
        .await?;
    }
    for build in &scenario.builds {
        let reply = crew.rcon(&build.command()).await?;
        capture.builds.push(reply.trim().to_owned());
    }
    let marks: Vec<usize> = crew
        .players()
        .iter()
        .map(plank_testkit::living_cases::LivingPlayer::mark)
        .collect();
    let start = Instant::now();
    for trigger in &scenario.triggers {
        let reply = crew.rcon(trigger).await?;
        capture
            .replies
            .push((trigger.clone(), reply.trim().to_owned()));
    }
    crew.pump(Duration::from_secs(u64::from(seconds))).await?;
    for (player, &mark) in crew.players().iter().zip(&marks) {
        capture.players.push(samples(player, mark, start, seconds));
    }
    Ok(capture)
}

/// The per-second samples of `player` since trace index `mark` (the clock started at
/// `start`).
fn samples(
    player: &plank_testkit::living_cases::LivingPlayer,
    mark: usize,
    start: Instant,
    seconds: u32,
) -> PlayerSamples {
    let decode = |index: usize| -> Option<SetHealth> {
        let packet = player.trace().packets.get(index)?;
        (packet.state == plank_protocol::State::Play && packet.id == cb::SET_HEALTH)
            .then(|| decode_exact::<SetHealth>(&packet.body).ok())
            .flatten()
    };
    let value = |h: &SetHealth| (h.health, h.food.0, h.saturation);
    let initial = (0..mark)
        .rev()
        .find_map(decode)
        .map_or((20.0, 20, 5.0), |h| value(&h));
    let updates: Vec<(Duration, (f32, i32, f32))> = (mark..player.trace().packets.len())
        .filter_map(|i| {
            let health = decode(i)?;
            let at = player
                .arrival(i)
                .map_or(Duration::ZERO, |t| t.saturating_duration_since(start));
            Some((at, value(&health)))
        })
        .collect();
    let at = |second: u32| {
        let limit = Duration::from_secs(u64::from(second));
        updates
            .iter()
            .take_while(|(t, _)| *t <= limit)
            .last()
            .map_or(initial, |(_, v)| *v)
    };
    PlayerSamples {
        name: player.name().to_owned(),
        seconds: (0..=seconds).map(at).collect(),
        updates: updates.len(),
        dead: player.is_dead(),
    }
}

/// The living comparison (see the module documentation).
#[allow(clippy::too_many_lines, reason = "one pass per rule")]
pub fn compare_living(
    scenario: &EntityScenario,
    seconds: u32,
    (paper, plank): (&LivingCapture, &LivingCapture),
    options: &EntitiesOptions,
    known: &KnownDifferences,
) -> DiffReport {
    let mut report = empty_report(
        Scope::Net,
        &format!("Players after `{}`: Paper vs Plank", scenario.name),
        ("paper", "plank"),
        paper.players.len().min(plank.players.len()),
    );
    let mut health = AddedDifferences::default();
    let mut food = AddedDifferences::default();
    let mut timing = AddedDifferences::default();
    let anywhere = ChunkCoord::new(0, 0);
    let example = |left: String, right: String, note: String| Example {
        chunk: anywhere,
        block: None,
        section: None,
        left,
        right,
        note: Some(note),
    };
    // The per-second means over the players.
    let curve = |capture: &LivingCapture, pick: &dyn Fn(&(f32, i32, f32)) -> f64| -> Vec<f64> {
        (0..=usize::try_from(seconds).unwrap_or(0))
            .map(|s| {
                let values: Vec<f64> = capture
                    .players
                    .iter()
                    .filter_map(|p| p.seconds.get(s).map(pick))
                    .collect();
                mean_sd(&values).0
            })
            .collect()
    };
    let pick_health = |v: &(f32, i32, f32)| f64::from(v.0);
    let pick_food = |v: &(f32, i32, f32)| f64::from(v.1);
    for (what, pick, tolerance, found) in [
        (
            "health",
            &pick_health as &dyn Fn(&(f32, i32, f32)) -> f64,
            scenario.health_tolerance,
            &mut health,
        ),
        (
            "food",
            &pick_food as &dyn Fn(&(f32, i32, f32)) -> f64,
            scenario.food_tolerance,
            &mut food,
        ),
    ] {
        let (a, b) = (curve(paper, pick), curve(plank, pick));
        let worst = a
            .iter()
            .zip(&b)
            .enumerate()
            .map(|(s, (x, y))| (s, (x - y).abs(), *x, *y))
            .max_by(|p, q| p.1.total_cmp(&q.1));
        if let Some((second, gap, x, y)) = worst
            && gap > 1e-6
        {
            let found_example = example(
                format!("{x:.2}"),
                format!("{y:.2}"),
                format!(
                    "mean {what} over the players at second {second} (the largest gap of the run)"
                ),
            );
            if gap > tolerance {
                found.push(found_example);
            } else {
                timing.push(found_example);
            }
        }
        let end = |capture: &LivingCapture| -> Vec<f64> {
            capture
                .players
                .iter()
                .filter_map(|p| p.seconds.last().map(pick))
                .collect()
        };
        let (ea, eb) = (end(paper), end(plank));
        if ea != eb {
            let ((ma, sa), (mb, sb)) = (mean_sd(&ea), mean_sd(&eb));
            let found_example = example(
                format!("mean {ma:.2} sd {sa:.2}"),
                format!("mean {mb:.2} sd {sb:.2}"),
                format!("end {what} over the players"),
            );
            if means_agree(&ea, &eb, tolerance) {
                timing.push(found_example);
            } else {
                found.push(found_example);
            }
        }
        report.notes.push(format!(
            "{what} per second (mean over the players): Paper [{}]; Plank [{}]",
            a.iter()
                .map(|v| format!("{v:.1}"))
                .collect::<Vec<_>>()
                .join(" "),
            b.iter()
                .map(|v| format!("{v:.1}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
    }
    let deaths = |capture: &LivingCapture| capture.players.iter().filter(|p| p.dead).count();
    if deaths(paper) != deaths(plank) {
        health.push(example(
            deaths(paper).to_string(),
            deaths(plank).to_string(),
            "players dead at the end".to_owned(),
        ));
    }
    if paper.players.len() != plank.players.len() {
        health.push(example(
            paper.players.len().to_string(),
            plank.players.len().to_string(),
            "players sampled".to_owned(),
        ));
    }
    for (category, found) in [
        (Category::LivingHealth, health),
        (Category::LivingFood, food),
        (Category::LivingTiming, timing),
    ] {
        add_category(&mut report, category, found, &options.diff, known);
    }
    let updates = |capture: &LivingCapture| {
        capture
            .players
            .iter()
            .map(|p| p.updates.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    report.notes.push(format!(
        "{} players for {seconds} s; set_health updates per player: Paper [{}], Plank [{}]; \
         tolerances: health {}, food {}",
        scenario.stands.len(),
        updates(paper),
        updates(plank),
        scenario.health_tolerance,
        scenario.food_tolerance
    ));
    for ((command, a), (_, b)) in paper.replies.iter().zip(&plank.replies) {
        if a != b {
            report
                .notes
                .push(format!("`{command}`: Paper `{a}`, Plank `{b}`"));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    const DROP: &str = "\
kind drop
player 40 -60 40
area 16 16 1
fill 0 -62 0 2 -61 2 minecraft:water
set 5 -50 5 minecraft:glass
set 5 -49 5 minecraft:sand
trigger setblock 5 -50 5 minecraft:air
steps 100
";

    #[test]
    fn drop_scenario_and_defaults() {
        let s = EntityScenario::parse(DROP, "drop").unwrap();
        assert_eq!((s.name.as_str(), s.kind), ("drop", ScenarioKind::Drop));
        assert_eq!(s.player, Some([40, -60, 40]));
        assert_eq!(s.steps, Some(100));
        assert_eq!(s.triggers, ["setblock 5 -50 5 minecraft:air"]);
        assert!((s.tolerance - DEFAULT_TOLERANCE).abs() < 1e-9);
        assert_eq!(s.difficulty, "normal");
        assert_eq!(
            s.settings_commands(),
            [
                "weather clear 1000000",
                "time set 6000",
                "difficulty normal"
            ]
        );
        assert_eq!(s.square().chunk_count(), 9);
        assert_eq!(s.anchor_chunk(), ChunkCoord::new(2, 2));
        s.check(4).unwrap();
        assert!(s.check(2).is_err());
        assert_eq!(s.built_at([1, -61, 1]), Some("minecraft:water"));
        assert_eq!(s.built_at([5, -49, 5]), Some("minecraft:sand"));
        assert_eq!(s.built_at([9, -49, 5]), None);
    }

    #[test]
    fn malformed_scenarios_are_refused() {
        let error = |text: &str| format!("{:#}", EntityScenario::parse(text, "x").unwrap_err());
        assert!(error(&DROP.replace("kind drop\n", "")).contains("no `kind`"));
        assert!(
            error(&DROP.replace("kind drop", "kind boom"))
                .contains("drop, craters, living or gallery")
        );
        assert!(error(&DROP.replace("steps 100\n", "")).contains("no `steps`"));
        assert!(error(&format!("{DROP}set 1 -60 1 minecraft:stone\n")).contains("after a trigger"));
        assert!(error(&format!("{DROP}site 1 2 3\n")).contains("craters"));
        assert!(error(&format!("{DROP}stand 1 2 3\n")).contains("living"));
        assert!(error(&format!("{DROP}tolerance -1\n")).contains("positive"));
        assert!(error(&format!("{DROP}difficulty extreme\n")).contains("peaceful"));
        assert!(error(&format!("{DROP}colour blue\n")).contains("unknown key"));
        assert!(
            error(&DROP.replace("minecraft:sand", "minecraft:sandd")).contains("unknown block")
        );
        let craters = DROP.replace("kind drop", "kind craters");
        assert!(error(&craters).contains("two `site`"));
        let craters = format!("{craters}site 8 -53 8\nsite 24 -53 8\nrings 6\n");
        let s = EntityScenario::parse(&craters, "x").unwrap();
        assert_eq!((s.sites.len(), s.rings), (2, 6));
        assert!(error(&format!("{craters}rings 7\n")).contains("given twice"));
    }

    #[test]
    fn living_scenarios() {
        let text = "\
kind living
stand 4 -60 4
stand 8 -60 4
fill 0 -61 0 10 -61 6 minecraft:magma_block
trigger effect give @a minecraft:hunger 1000000 0 true
seconds 30
weather rain
health_tolerance 4
";
        let s = EntityScenario::parse(text, "soak").unwrap();
        assert_eq!(s.kind, ScenarioKind::Living);
        assert_eq!(s.stands.len(), 2);
        assert_eq!(s.seconds, Some(30));
        assert!((s.health_tolerance - 4.0).abs() < 1e-9);
        assert!((s.food_tolerance - 2.0).abs() < 1e-9);
        assert_eq!(s.anchor(), [4, -60, 4]);
        s.check(3).unwrap();
        assert!(EntityScenario::parse(&format!("{text}steps 3\n"), "x").is_err());
        assert!(EntityScenario::parse(&text.replace("seconds 30\n", ""), "x").is_err());
        assert_eq!(living_name(0), "Soak1");
    }

    #[test]
    fn anvil_stages() {
        assert_eq!(
            anvil_stage("minecraft:chipped_anvil[facing=north]"),
            Some((1, "facing=north]"))
        );
        assert_eq!(anvil_stage("minecraft:damaged_anvil"), Some((2, "")));
        assert_eq!(anvil_stage("minecraft:stone"), None);
        let window = AnvilWindow {
            paper: [10, 10, 0],
            plank: [11, 9, 0],
            ..AnvilWindow::default()
        };
        assert!(window.failure().is_none());
        let skewed = AnvilWindow {
            paper: [20, 0, 0],
            plank: [0, 20, 0],
            ..AnvilWindow::default()
        };
        assert!(skewed.failure().is_some());
        assert!(window.note().contains("Paper 10 of 20"));
    }

    #[test]
    fn statistics() {
        let (m, s) = mean_sd(&[2.0, 4.0, 4.0, 4.0, 5.0, 5.0, 7.0, 9.0]);
        assert!((m - 5.0).abs() < 1e-9);
        assert!((s - 2.138).abs() < 1e-3);
        assert!(means_agree(&[10.0, 12.0, 11.0], &[11.0, 13.0, 12.0], 1.0));
        assert!(!means_agree(&[10.0, 10.0, 10.0], &[20.0, 20.0, 20.0], 1.0));
        assert_eq!(ring_of([0, 0, 0], [0, 0, 0]), 0);
        assert_eq!(ring_of([0, 0, 0], [1, 1, 0]), 1);
        assert_eq!(ring_of([0, 0, 0], [2, 2, 1]), 3);
        // Ring 0 is the site itself; ring 1 the 6 + 12 + 8 neighbours with distance < 2.
        let rings: Vec<u32> = sphere([0, 0, 0], 2).map(|(_, r)| r).collect();
        assert_eq!(rings.iter().filter(|&&r| r == 0).count(), 1);
        assert_eq!(rings.iter().filter(|&&r| r == 1).count(), 26);
    }

    fn entity(group: &str, pos: [f64; 3], units: u32) -> SavedEntity {
        let id = if group.starts_with("item ") {
            "minecraft:item"
        } else {
            group
        };
        SavedEntity {
            chunk: ChunkCoord::of_block(block_of_pos(pos)[0], block_of_pos(pos)[2]),
            id: id.to_owned(),
            pos,
            group: group.to_owned(),
            units,
            stage: None,
            keys: ["Age", "Item"].into_iter().map(str::to_owned).collect(),
            values: BTreeMap::new(),
        }
    }

    #[test]
    fn entity_census_and_matching() {
        let s = EntityScenario::parse(DROP, "drop").unwrap();
        let options = DiffOptions::default();
        let known = KnownDifferences::default();
        // Two single sand items on Paper merged into one stack of two on Plank, 0.2 apart:
        // totals equal, units matched within the tolerance (scatter, known).
        let paper = [
            entity("item minecraft:sand", [5.5, -60.0, 5.5], 1),
            entity("item minecraft:sand", [5.7, -60.0, 5.5], 1),
        ];
        let plank = [entity("item minecraft:sand", [5.6, -60.0, 5.5], 2)];
        let report = compare_entities(&s, (&paper, &plank), 9, &options, &known);
        assert!(report.category(Category::EntityCount).is_none());
        assert!(report.category(Category::EntityPosition).is_none());
        assert_eq!(report.category(Category::EntityScatter).unwrap().count, 2);
        assert_eq!(report.verdict(), crate::diff::Verdict::KnownOnly);
        // A missing item fails; an item far away fails.
        let plank = [entity("item minecraft:sand", [5.6, -60.0, 5.5], 1)];
        let report = compare_entities(&s, (&paper, &plank), 9, &options, &known);
        assert_eq!(report.category(Category::EntityCount).unwrap().count, 1);
        assert_eq!(report.category(Category::EntityPosition).unwrap().count, 1);
        // Far away with matching totals: scatter (M10b lead ruling); with other totals the
        // unmatched units are positions.
        let plank = [entity("item minecraft:sand", [15.6, -60.0, 5.5], 2)];
        let report = compare_entities(&s, (&paper, &plank), 9, &options, &known);
        assert!(report.category(Category::EntityPosition).is_none());
        assert_eq!(report.category(Category::EntityScatter).unwrap().count, 4);
        assert_eq!(report.verdict(), crate::diff::Verdict::KnownOnly);
        let plank = [entity("item minecraft:sand", [15.6, -60.0, 5.5], 3)];
        let report = compare_entities(&s, (&paper, &plank), 9, &options, &known);
        assert_eq!(report.category(Category::EntityPosition).unwrap().count, 5);
        // Not for other entities: a falling block far away is a position.
        let paper_tnt = [entity("minecraft:tnt", [5.5, -60.0, 5.5], 1)];
        let plank_tnt = [entity("minecraft:tnt", [12.5, -60.0, 5.5], 1)];
        let report = compare_entities(&s, (&paper_tnt, &plank_tnt), 9, &options, &known);
        assert_eq!(report.category(Category::EntityPosition).unwrap().count, 2);
        // Saved in the wrong chunk.
        let mut wrong = entity("item minecraft:sand", [5.6, -60.0, 5.5], 2);
        wrong.chunk = ChunkCoord::new(1, 0);
        let report = compare_entities(&s, (&paper, &[wrong]), 9, &options, &known);
        assert_eq!(report.category(Category::EntityData).unwrap().count, 1);
        // Craters: item totals within the statistical bound are known.
        let craters = EntityScenario {
            kind: ScenarioKind::Craters,
            ..s.clone()
        };
        let paper = [entity("item minecraft:dirt", [5.5, -60.0, 5.5], 30)];
        let plank = [entity("item minecraft:dirt", [9.5, -60.0, 5.5], 36)];
        let report = compare_entities(&craters, (&paper, &plank), 9, &options, &known);
        assert_eq!(
            report.category(Category::EntityCountRandom).unwrap().count,
            1
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::KnownOnly);
        let plank = [entity("item minecraft:dirt", [9.5, -60.0, 5.5], 90)];
        let report = compare_entities(&craters, (&paper, &plank), 9, &options, &known);
        assert_eq!(report.verdict(), crate::diff::Verdict::Different);
    }

    const GALLERY: &str = "\
kind gallery
player 24 -60 16
area 8 16 1
steps 400
set 7 -57 5 minecraft:target[power=0]
set 7 -57 4 minecraft:redstone_lamp[lit=false]
lamp t1 7 -57 4
zone fast 2 -62 2 9 -54 15
zone slow 2 -62 18 11 -54 31
trigger setblock 4 -56 7 minecraft:redstone_block
";

    #[test]
    fn gallery_scenarios() {
        let s = EntityScenario::parse(GALLERY, "gallery").unwrap();
        assert_eq!(s.kind, ScenarioKind::Gallery);
        assert!(s.kind.frozen());
        assert_eq!(
            s.lamps,
            [Lamp {
                name: "t1".to_owned(),
                pos: [7, -57, 4]
            }]
        );
        assert_eq!(s.zones.len(), 2);
        assert_eq!(s.zone_of([7.5, -56.9, 5.1]), Some("fast"));
        assert_eq!(s.zone_of([9.99, -62.0, 31.99]), Some("slow"));
        assert_eq!(s.zone_of([12.0, -60.0, 20.0]), None);
        s.check(6).unwrap();
        let error = |text: &str| format!("{:#}", EntityScenario::parse(text, "x").unwrap_err());
        assert!(error(&GALLERY.replace("lamp t1 7 -57 4\n", "")).contains("needs a `lamp`"));
        assert!(error(&GALLERY.replace("lamp t1", "lamp")).contains("starts with a name"));
        assert!(error(&format!("{GALLERY}lamp t2 7 -57 4\n")).contains("given twice"));
        assert!(error(&format!("{GALLERY}zone fast 0 0 0 1 1 1\n")).contains("given twice"));
        assert!(error(&format!("{DROP}lamp t1 5 -50 5\n")).contains("gallery"));
        assert!(error(&format!("{DROP}zone z 0 0 0 1 1 1\n")).contains("gallery"));
        let far = GALLERY.replace("lamp t1 7 -57 4", "lamp t1 200 -57 4");
        assert!(EntityScenario::parse(&far, "x").unwrap().check(6).is_err());
    }

    #[test]
    fn lamp_pulses_from_changes() {
        // 50 ms ticks: lit at tick 10 for 24 ticks, a repeated lit update, lit again at 100
        // until the end (tick 120).
        let changes = [
            (500.0, true),
            (600.0, true),
            (1700.0, false),
            (5000.0, true),
        ];
        let stats = lamp_stats(&changes, 50.0, 120);
        assert_eq!(stats.pulses, 2);
        assert_eq!(stats.lengths, [24]);
        assert_eq!(stats.on_ticks, 24 + 20);
        assert!(stats.lit_at_end);
        assert_eq!(stats.median(), Some(24));
        // A slower server: the measured tick length converts the same changes.
        let slow = lamp_stats(&changes.map(|(t, l)| (t * 1.2, l)), 60.0, 120);
        assert_eq!(slow, stats);
        assert_eq!(lamp_stats(&[], 50.0, 10).median(), None);
        assert!(counts_agree(40, 40, 0));
        assert!(counts_agree(40, 30, 0));
        assert!(!counts_agree(40, 0, 0));
    }

    #[test]
    fn lamps_are_compared_per_lamp() {
        let s = EntityScenario::parse(GALLERY, "gallery").unwrap();
        // Twelve 24-tick pulses, every 32 ticks.
        let pulses = |count: u32, length: f64, shift: f64| -> FrozenCapture {
            let changes = (0..count)
                .flat_map(|i| {
                    let on = (f64::from(i) * 32.0 + 5.0 + shift) * 50.0;
                    [(on, true), (on + length * 50.0, false)]
                })
                .collect();
            FrozenCapture {
                lamps: vec![LampTrace {
                    name: "t1".to_owned(),
                    changes,
                }],
                tick_ms: 50.0,
                ..FrozenCapture::default()
            }
        };
        let paper = pulses(12, 24.0, 0.0);
        let (report, failures) = compare_lamps(&s, 400, &paper, &pulses(12, 24.0, 0.4));
        assert!(failures.is_empty(), "{failures:?}");
        assert!(report.notes.iter().any(|n| n.contains("12 pulses")));
        assert_eq!(report.verdict(), crate::diff::Verdict::Equal);
        // Pulses missing, or pulses of another length (a target held 8 ticks, not 20).
        let (_, failures) = compare_lamps(&s, 400, &paper, &pulses(0, 24.0, 0.0));
        assert_eq!(failures.len(), 2, "{failures:?}");
        let (_, failures) = compare_lamps(&s, 400, &paper, &pulses(12, 12.0, 0.0));
        assert!(
            failures.iter().any(|f| f.contains("median")),
            "{failures:?}"
        );
    }

    #[test]
    fn gallery_projectiles_by_zone() {
        let s = EntityScenario::parse(GALLERY, "gallery").unwrap();
        let options = DiffOptions::default();
        let known = KnownDifferences::default();
        let arrow = |pos: [f64; 3], ground: bool| {
            let mut e = entity("minecraft:arrow", pos, 1);
            e.values = [
                (
                    "inGround".to_owned(),
                    if ground { "1b" } else { "0b" }.to_owned(),
                ),
                ("pickup".to_owned(), "1b".to_owned()),
            ]
            .into_iter()
            .collect();
            e
        };
        assert_eq!(
            projectile_group(&s, &arrow([7.5, -57.0, 6.1], true)).as_deref(),
            Some("minecraft:arrow in fast")
        );
        assert_eq!(
            projectile_group(&s, &arrow([30.5, -60.0, 6.1], true)).as_deref(),
            Some("minecraft:arrow in no zone")
        );
        assert_eq!(
            projectile_group(&s, &entity("minecraft:tnt", [7.5, -57.0, 6.1], 1)),
            None
        );
        // Ten arrows in the fast zone against eleven, scattered: random counts, no positions.
        let paper: Vec<SavedEntity> = (0..10)
            .map(|i| arrow([7.5 + f64::from(i) * 0.03, -56.8, 6.05], true))
            .collect();
        let mut plank: Vec<SavedEntity> = (0..11)
            .map(|i| arrow([7.2 + f64::from(i) * 0.05, -56.6, 6.05], true))
            .collect();
        let report = compare_entities(&s, (&paper, &plank), 9, &options, &known);
        assert!(report.category(Category::EntityPosition).is_none());
        assert!(report.category(Category::EntityCount).is_none());
        assert_eq!(
            report.category(Category::EntityCountRandom).unwrap().count,
            1
        );
        assert!(
            report
                .notes
                .iter()
                .any(|n| n.contains("minecraft:arrow in fast: Paper 10 (10 in the ground)"))
        );
        assert_eq!(report.verdict(), crate::diff::Verdict::KnownOnly);
        // An arrow still flying on one side only: its value row differs.
        plank[0] = arrow([7.5, -56.6, 7.5], false);
        let report = compare_entities(&s, (&paper, &plank), 9, &options, &known);
        assert_eq!(report.category(Category::EntityData).unwrap().count, 1);
        // No arrows at all on one side: beyond the bound.
        let many: Vec<SavedEntity> = (0..30).map(|_| arrow([7.5, -56.8, 6.05], true)).collect();
        let report = compare_entities(&s, (&many, &[]), 9, &options, &known);
        assert_eq!(report.category(Category::EntityCount).unwrap().count, 1);
    }

    /// One chunk at (0, 0) of one section (y -4) holding `blocks` at local indices.
    fn section_world(blocks: &[(usize, &str)]) -> NormalizedWorld {
        let mut values = vec!["minecraft:air"; SECTION_BLOCKS];
        for &(i, state) in blocks {
            values[i] = state;
        }
        let mut world = NormalizedWorld::new(
            crate::model::SourceInfo {
                kind: SourceKind::PaperDisk,
                label: "x".to_owned(),
                details: BTreeMap::new(),
            },
            "minecraft:overworld",
            -4,
            1,
        );
        let pos = ChunkCoord::new(0, 0);
        world.chunks.insert(
            pos,
            crate::model::NormalizedChunk {
                pos,
                status: "minecraft:full".to_owned(),
                min_section_y: -4,
                sections: vec![crate::model::NormalizedSection {
                    y: -4,
                    blocks: Paletted::from_values(values),
                    biomes: Paletted::single("minecraft:plains"),
                    biome_grid: crate::model::BiomeGrid::Cells,
                    noise_biomes: None,
                    non_air: None,
                    fluids: None,
                }],
                heightmaps: BTreeMap::new(),
                light: None,
                block_entities: Vec::new(),
                pending_post_processing: 0,
            },
        );
        world
    }

    #[test]
    fn target_window_and_fire_count() {
        assert_eq!(target_power("minecraft:target[power=7]"), Some(7));
        assert_eq!(target_power("minecraft:target"), Some(0));
        assert_eq!(target_power("minecraft:stone"), None);
        let paper = section_world(&[
            (1, "minecraft:target[power=7]"),
            (2, "minecraft:target[power=3]"),
            (3, "minecraft:target[power=0]"),
            (
                4,
                "minecraft:fire[age=0,east=false,north=false,south=false,up=false,west=false]",
            ),
        ]);
        let mut plank = section_world(&[
            (1, "minecraft:target[power=15]"),
            (2, "minecraft:target[power=0]"),
            (3, "minecraft:target[power=0]"),
        ]);
        // Both powered: excused; powered on one side only: left for the differ.
        assert_eq!(excuse_target_power(&paper, &mut plank), 1);
        let chunk = &plank.chunks[&ChunkCoord::new(0, 0)];
        assert_eq!(chunk.sections[0].blocks.get(1), "minecraft:target[power=7]");
        assert_eq!(chunk.sections[0].blocks.get(2), "minecraft:target[power=0]");
        assert_eq!(count_blocks(&paper, "minecraft:fire"), 1);
        assert_eq!(count_blocks(&plank, "minecraft:fire"), 0);
    }

    #[test]
    fn block_changes_decode() {
        use plank_protocol::Encode as _;
        let mut body = Vec::new();
        BlockUpdate {
            pos: plank_types::BlockPos { x: 7, y: -57, z: 4 },
            state: plank_protocol::types::VarInt(42),
        }
        .encode(&mut body)
        .unwrap();
        assert_eq!(block_changes(cb::BLOCK_UPDATE, &body), [([7, -57, 4], 42)]);
        assert!(block_changes(cb::SET_HEALTH, &body).is_empty());
    }

    #[test]
    fn the_end_comparison_leaves_out_the_fight_entities() {
        use crate::settings::{END, NETHER, OVERWORLD};
        for id in END_FIGHT_ENTITIES {
            assert!(excluded_entity(END, id), "{id}");
            assert!(!excluded_entity(OVERWORLD, id), "{id}");
            assert!(!excluded_entity(NETHER, id), "{id}");
        }
        assert!(!excluded_entity(END, "minecraft:item"));
    }

    #[test]
    fn saved_entities_are_reduced() {
        let item = Compound::new()
            .with("id", "minecraft:item")
            .with(
                "Pos",
                Tag::List(vec![Tag::Double(1.5), Tag::Double(-60.0), Tag::Double(2.5)]),
            )
            .with("UUID", Tag::IntArray(vec![1, 2, 3, 4]))
            .with("Paper.Origin", Tag::Int(1))
            .with("Age", Tag::Short(5))
            .with(
                "Item",
                Compound::new()
                    .with("id", "minecraft:gravel")
                    .with("count", 3),
            );
        let e = saved_entity(ChunkCoord::new(0, 0), &item);
        assert_eq!(e.group, "item minecraft:gravel");
        assert_eq!(e.units, 3);
        assert_eq!(e.pos, [1.5, -60.0, 2.5]);
        assert_eq!(
            e.keys.iter().map(String::as_str).collect::<Vec<_>>(),
            ["Age", "Item", "id"]
        );
        let tnt = Compound::new()
            .with("id", "minecraft:tnt")
            .with("fuse", Tag::Short(80));
        let e = saved_entity(ChunkCoord::new(0, 0), &tnt);
        assert_eq!(e.group, "minecraft:tnt");
        assert_eq!(e.values.get("fuse").map(String::as_str), Some("80s"));
        let anvil = item.clone().with(
            "Item",
            Compound::new()
                .with("id", "minecraft:chipped_anvil")
                .with("count", 1),
        );
        let e = saved_entity(ChunkCoord::new(0, 0), &anvil);
        assert_eq!(e.group, ANVIL_ITEMS);
        assert_eq!(e.stage.as_deref(), Some("minecraft:chipped_anvil"));
    }

    /// Every shipped entity scenario parses and fits the default view distance; the set is
    /// the milestone's.
    #[test]
    fn shipped_scenarios_parse() {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(scenarios_dir()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|e| e == "txt") {
                let scenario = EntityScenario::load(&path).unwrap();
                scenario
                    .check(6)
                    .unwrap_or_else(|e| panic!("{}: {e:#}", path.display()));
                names.push(path.file_stem().unwrap().to_string_lossy().into_owned());
            }
        }
        names.sort();
        assert_eq!(names, ["drop", "gallery", "survival-soak", "tnt-field"]);
        let load = |name: &str| {
            EntityScenario::load(&scenarios_dir().join(format!("{name}.txt"))).unwrap()
        };
        let gallery = load("gallery");
        assert_eq!(gallery.kind, ScenarioKind::Gallery);
        assert_eq!(gallery.lamps.len(), 5);
        for lamp in &gallery.lamps {
            assert_eq!(
                gallery.built_at(lamp.pos),
                Some("minecraft:redstone_lamp[lit=false]"),
                "{}",
                lamp.name
            );
        }
        assert_eq!(
            gallery
                .zones
                .iter()
                .map(|z| z.name.as_str())
                .collect::<Vec<_>>(),
            ["fast", "slow"]
        );
        assert_eq!(load("drop").kind, ScenarioKind::Drop);
        let tnt = load("tnt-field");
        assert_eq!(tnt.kind, ScenarioKind::Craters);
        for site in &tnt.sites {
            assert_eq!(tnt.built_at(*site), Some("minecraft:tnt"), "{site:?}");
        }
        let soak = load("survival-soak");
        assert_eq!(
            (soak.kind, soak.weather),
            (ScenarioKind::Living, Weather::Rain)
        );
        for [x, y, z] in &soak.stands {
            assert_eq!(
                soak.built_at([*x, y - 1, *z]),
                Some("minecraft:magma_block")
            );
        }
    }
}
