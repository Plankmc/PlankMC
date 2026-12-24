//! M9b W0-X2: the Paper spikes S5, S6 and S7 of the M9b design
//! (`reference/m9-research/M9B-DESIGN.md` §3 W0-X): growth packets and the statistics method,
//! fire, and precipitation with biome temperature.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only --no-capture -E 'test(/^paper_m9b_world::/)'
//! ```
//!
//! Every test writes its report to `target/fixture-staging/m9b-world/<test>.txt` (and prints it);
//! the eyeblossom bodies go to `target/fixture-staging/m9b-world/eyeblossom/`. The answers are in
//! `reference/m9-research/spikes-m9b-x2.md`.
//!
//! * [`s5_growth`]: `plank_testkit::tick_cases` (frozen, flat, no structures, view and simulation
//!   distance 4). 256 wheat on hydrated farmland in isolated rows (growth speed 10, chance 1/3)
//!   and 256 in a dense 16 × 16 field on dry farmland ringed by fence gates (speed 2, chance
//!   1/13), sugar cane on sand by water, oak saplings under glass (the tree cannot grow) and fires
//!   on netherrack. At `random_tick_speed` 4096: 160 single steps, each step's block changes and
//!   their arrival after the step's `ticking_step`, and every 20 steps a `save-all flush` with the
//!   region read back (age histograms against the binomial expectation, the packet-derived states
//!   against the saved ones, cane ages, sapling stages and fire ages that were never sent). Then
//!   growth rates at speeds 1024 and 64 by bulk `tick step`, and Paper's tick time at 64, 1024 and
//!   4096 (`tick query` after a bulk step of 100).
//! * [`s5_eyeblossom`]: closed eyeblossoms (one potted) at `time set 12600` with
//!   `random_tick_speed` 64 until the first flips, then 0, so the rest flip by the cascade's
//!   scheduled ticks; the same back at `time set 23500`. The `level_particles` bodies and the
//!   sounds are staged.
//! * [`s6_fire`]: radius 0 (saved delays, ages, packets), radius 128 with Bravo at 128.1 and 127.9
//!   blocks from the fires' corner and a spectator beside them, flint and steel (stone, a plank
//!   wall's side, soul soil, TNT), a fire charge, portal frames (2 × 3, 21 × 21, 22 wide, a cross)
//!   and a frame broken under a portal, and level event 1009 when Alpha breaks a fire.
//! * [`s6_fire_burn`]: radius −1, difficulty normal: five 9 × 9 × 3 oak-plank boxes lit at the top
//!   centre, burnt counts every 100 steps up to 600, two rounds (ten runs); [`s6_fire_burn_wool`]
//!   the same with white wool, [`s6_fire_burn_wool_top`] with the whole top of each box lit.
//! * [`s7_windswept_hills`], [`s7_frozen_ocean`], [`s7_snowy_plains`]: single-biome flat worlds
//!   (`generator-settings`), `random_tick_speed` 4096: a 16 × 16 grid of water sources at heights
//!   −30..20 in stone pillars (freezing without rain, then snow under rain) and cauldrons at three
//!   heights; rows of water at the surface of a frozen ocean; snow layers under
//!   `max_snow_accumulation_height` 1, 3 and 8, and cauldrons under snow.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear research scripts with statistics on small counts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_nbt::{Compound, Tag};
use plank_protocol::State;
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockUpdate, InteractionHand, LevelParticles, ParticleOptions, SectionBlocksUpdate,
};
use plank_protocol::types::direction;
use plank_testkit::blocks_cases::{pos_text, state_name};
use plank_testkit::client::{Captured, Session};
use plank_testkit::fixtures::staging_dir;
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::{PaperProps, ThrowawayPaper};
use plank_testkit::rcon::Rcon;
use plank_testkit::tick_cases::{
    Kind, Marks, OVERWORLD_REGIONS, RenderOptions, StepRecord, TickScript, TickServer, TickSetup,
    render, saved_ticks,
};
use plank_testkit::world_scan::{self, ChunkRecord};
use plank_types::{BlockPos, ChunkPos};

/// The longest a bulk `tick step` may take.
const BULK_MAX: Duration = Duration::from_mins(10);

/// How long a teleport's chunks may keep arriving before the script goes on.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

type Key = (i32, i32, i32);

fn key(pos: BlockPos) -> Key {
    (pos.x, pos.y, pos.z)
}

fn at((x, y, z): Key) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// =============================================================================================
// Reports
// =============================================================================================

/// A test's report: printed as it grows, written to the staging folder at the end (also when
/// the test fails).
struct Notes {
    name: String,
    text: String,
}

impl Notes {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            text: String::new(),
        }
    }

    fn line(&mut self, text: impl AsRef<str>) {
        println!("{}", text.as_ref());
        let _ = writeln!(self.text, "{}", text.as_ref());
    }

    fn dir() -> PathBuf {
        staging_dir().join("m9b-world")
    }

    fn save(&self) {
        let dir = Self::dir();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}.txt", self.name)), &self.text).unwrap();
    }
}

/// Runs `body` on a fresh runtime, records a failure in the notes, saves them, then fails the
/// test if `body` did.
fn run<F>(name: &str, body: F)
where
    F: for<'n> FnOnce(&'n mut Notes) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + 'n>>,
{
    let mut notes = Notes::new(name);
    let result = runtime().block_on(body(&mut notes));
    if let Err(e) = &result {
        notes.line(format!("FAILED: {e:#}"));
    }
    notes.save();
    result.unwrap();
}

/// A value of `name[...]` (`state_name` form), for example `age` of `wheat[age=3]`.
fn prop<'a>(state: &'a str, name: &str) -> Option<&'a str> {
    let inner = state.split_once('[')?.1.strip_suffix(']')?;
    inner
        .split(',')
        .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
}

fn block_of(state: &str) -> &str {
    state.split('[').next().unwrap_or(state)
}

fn histogram<'a>(values: impl IntoIterator<Item = &'a String>) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for value in values {
        *counts.entry(value.as_str()).or_default() += 1;
    }
    counts
        .iter()
        .map(|(v, n)| format!("{v} ×{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// =============================================================================================
// Saved chunks
// =============================================================================================

/// The chunks holding `positions`.
fn chunks_of<'a>(positions: impl IntoIterator<Item = &'a Key>) -> Vec<ChunkPos> {
    let set: BTreeSet<ChunkPos> = positions
        .into_iter()
        .map(|&(x, _, z)| ChunkPos::new(x >> 4, z >> 4))
        .collect();
    set.into_iter().collect()
}

/// A saved palette entry in `state_name` form. 26.3 writes a block's default state as a bare
/// String and any other state as `{id, properties}`; in a list that mixes both, the Strings are
/// wrapped as `{"": name}`.
fn palette_name(entry: &Tag) -> String {
    let (name, mut props): (&str, Vec<(String, String)>) = match entry {
        Tag::String(name) => (name.as_str(), Vec::new()),
        Tag::Compound(c) => {
            if let Some(name) = c.get("").and_then(Tag::as_str) {
                (name, Vec::new())
            } else {
                let name = c.get("id").and_then(Tag::as_str).unwrap_or("?");
                let props = match c.get("properties") {
                    Some(Tag::Compound(p)) => p
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|v| (k.to_owned(), v.to_owned())))
                        .collect(),
                    _ => Vec::new(),
                };
                (name, props)
            }
        }
        other => return format!("<palette entry {other:?}>"),
    };
    let overrides: Vec<(&str, &str)> = props
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    if let Some(state) = plank_data::blocks::block(name).and_then(|b| b.state_with(&overrides)) {
        return state_name(i32::from(state));
    }
    props.sort();
    let short = name.trim_start_matches("minecraft:");
    if props.is_empty() {
        short.to_owned()
    } else {
        let props: Vec<String> = props.iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("{short}[{}]", props.join(","))
    }
}

/// The block state at `pos` in a saved chunk (`sections[].block_states`: palette and packed
/// indices, at least 4 bits, entries never spanning two longs).
fn saved_state(root: &Compound, pos: BlockPos) -> Option<String> {
    let Some(Tag::List(sections)) = root.get("sections") else {
        return None;
    };
    let section = sections
        .iter()
        .filter_map(Tag::as_compound)
        .find(|s| s.get("Y").and_then(Tag::as_i64) == Some(i64::from(pos.y >> 4)))?;
    let states = section.get("block_states")?.as_compound()?;
    let Some(Tag::List(palette)) = states.get("palette") else {
        return None;
    };
    let index = if palette.len() <= 1 {
        0
    } else {
        let Some(Tag::LongArray(data)) = states.get("data") else {
            return None;
        };
        let bits = ((palette.len() - 1).bit_width() as usize).max(4);
        let per_long = 64 / bits;
        let i = (((pos.y & 15) << 8) | ((pos.z & 15) << 4) | (pos.x & 15)) as usize;
        let word = *data.get(i / per_long)? as u64;
        ((word >> ((i % per_long) * bits)) & ((1u64 << bits) - 1)) as usize
    };
    Some(palette_name(palette.get(index)?))
}

/// The saved states of `positions` (`<not saved>` when the chunk or section is missing).
fn states_at(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    positions: &[Key],
) -> BTreeMap<Key, String> {
    positions
        .iter()
        .map(|&k| {
            let chunk = ChunkPos::new(k.0 >> 4, k.2 >> 4);
            let state = records
                .get(&chunk)
                .and_then(ChunkRecord::nbt)
                .and_then(|root| saved_state(root, at(k)))
                .unwrap_or_else(|| "<not saved>".to_owned());
            (k, state)
        })
        .collect()
}

/// The saved `block_ticks` entries of `chunks` whose block is `block` (no `minecraft:`).
fn saved_block_ticks(
    records: &BTreeMap<ChunkPos, ChunkRecord>,
    chunks: &[ChunkPos],
    block: &str,
) -> Vec<String> {
    let prefix = format!("{block} ");
    chunks
        .iter()
        .filter_map(|c| records.get(c).and_then(ChunkRecord::nbt))
        .flat_map(|root| saved_ticks(root, "block_ticks"))
        .filter(|t| t.starts_with(&prefix))
        .collect()
}

/// The `t=` of a [`saved_ticks`] entry.
fn tick_delay(entry: &str) -> Option<i32> {
    entry
        .split_whitespace()
        .find_map(|w| w.strip_prefix("t=")?.parse().ok())
}

// =============================================================================================
// Packets
// =============================================================================================

/// The block changes in `packets` (`block_update` and every entry of `section_blocks_update`),
/// with the index of their packet.
fn block_changes(packets: &[(f64, Captured)]) -> Vec<(f64, Key, i32)> {
    let mut out = Vec::new();
    for (ms, packet) in packets {
        if packet.state != State::Play {
            continue;
        }
        match packet.id {
            cb::BLOCK_UPDATE => {
                if let Ok(u) = decode_exact::<BlockUpdate>(&packet.body) {
                    out.push((*ms, key(u.pos), u.state.0));
                }
            }
            cb::SECTION_BLOCKS_UPDATE => {
                if let Ok(u) = decode_exact::<SectionBlocksUpdate>(&packet.body) {
                    for c in &u.changes {
                        out.push((
                            *ms,
                            (
                                (u.section.x << 4) + i32::from(c.x),
                                (u.section.y << 4) + i32::from(c.y),
                                (u.section.z << 4) + i32::from(c.z),
                            ),
                            c.state,
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Milliseconds from `origin` to `arrival` (negative when it arrived before).
fn signed_ms(origin: Option<Instant>, arrival: Option<Instant>) -> f64 {
    match (origin, arrival) {
        (Some(o), Some(a)) if a >= o => a.duration_since(o).as_secs_f64() * 1000.0,
        (Some(o), Some(a)) => -(o.duration_since(a).as_secs_f64() * 1000.0),
        _ => f64::NAN,
    }
}

/// The packets `name` received during `record` (from its start, so a tick's packets that came
/// before its `ticking_step` are included, the delimiter excluded), each with its arrival in
/// milliseconds after the `ticking_step` (a tick) or after the record's first packet (an
/// action).
fn record_packets(
    script: &TickScript<'_>,
    record: &StepRecord,
    name: &str,
) -> Vec<(f64, Captured)> {
    let Some(player) = record.player(name) else {
        return Vec::new();
    };
    let Some(tick_player) = script.players().iter().find(|p| p.name == name) else {
        return Vec::new();
    };
    let session = &tick_player.session;
    let origin = player
        .delimiter
        .and_then(|d| session.arrival(d))
        .or_else(|| session.arrival(player.start));
    (player.start..player.end)
        .filter(|&i| Some(i) != player.delimiter)
        .filter_map(|i| {
            let packet = session.trace().packets.get(i)?.clone();
            Some((signed_ms(origin, session.arrival(i)), packet))
        })
        .collect()
}

/// The packets `name` received since `mark` (trace index), with their arrival after the first.
fn packets_since(session: &Session, mark: usize) -> Vec<(f64, Captured)> {
    let origin = session.arrival(mark);
    (mark..session.trace().packets.len())
        .filter_map(|i| {
            let packet = session.trace().packets.get(i)?.clone();
            Some((signed_ms(origin, session.arrival(i)), packet))
        })
        .collect()
}

/// The packet names of a record, in order, with chunk and keep-alive noise left out.
fn packet_names(packets: &[(f64, Captured)]) -> String {
    packets
        .iter()
        .filter(|(_, p)| {
            !matches!(
                p.id,
                cb::KEEP_ALIVE
                    | cb::SET_TIME
                    | cb::LEVEL_CHUNK_WITH_LIGHT
                    | cb::CHUNK_BATCH_START
                    | cb::CHUNK_BATCH_FINISHED
                    | cb::LIGHT_UPDATE
            )
        })
        .map(|(ms, p)| format!("{}@{ms:.0}", p.name().trim_start_matches("minecraft:")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// A decoded `level_particles` in one line.
fn particle_line(body: &[u8]) -> String {
    match decode_exact::<LevelParticles>(body) {
        Ok(p) => {
            let ParticleOptions::Trail(trail) = p.particle else {
                return format!("level_particles {:?}", p.particle);
            };
            format!(
                "level_particles trail target ({}, {}, {}) color {:#08x} duration {} at ({}, {}, {}) \
                 dist ({}, {}, {}) speed ({}, {}, {}) count {} override {} always {} randomization {}",
                trail.target.x,
                trail.target.y,
                trail.target.z,
                trail.color,
                trail.duration.0,
                p.x,
                p.y,
                p.z,
                p.x_dist,
                p.y_dist,
                p.z_dist,
                p.x_max_speed,
                p.y_max_speed,
                p.z_max_speed,
                p.count.0,
                p.override_limiter,
                p.always_show,
                p.randomization.0
            )
        }
        Err(e) => format!("level_particles <undecodable: {e}> {}", hex(body)),
    }
}

// =============================================================================================
// Servers and stepping
// =============================================================================================

/// The game time (`time query gametime`).
fn gametime(rcon: &mut Rcon) -> Result<i64> {
    let answer = rcon.command("time query gametime")?;
    answer
        .split(|c: char| !c.is_ascii_digit() && c != '-')
        .rfind(|s| !s.is_empty() && *s != "-")
        .and_then(|s| s.parse().ok())
        .with_context(|| format!("time query gametime answered {answer:?}"))
}

/// `tick step n` and waits (reading every player) until the game time advanced by `n`, then
/// settles. Returns the wall time until the last tick ran.
async fn bulk(script: &mut TickScript<'_>, rcon: &mut Rcon, n: u32) -> Result<Duration> {
    let names: Vec<String> = script.players().iter().map(|p| p.name.clone()).collect();
    let start = gametime(rcon)?;
    let t0 = Instant::now();
    let answer = rcon.command(&format!("tick step {n}"))?;
    ensure!(
        answer.contains("Stepping"),
        "tick step {n} answered {answer:?}"
    );
    let target = start + i64::from(n);
    loop {
        for name in &names {
            script
                .session(name)?
                .pump_for(Duration::from_millis(40))
                .await?;
        }
        if gametime(rcon)? >= target {
            break;
        }
        ensure!(
            t0.elapsed() < BULK_MAX,
            "tick step {n} still running after {BULK_MAX:?}"
        );
    }
    let wall = t0.elapsed();
    script.settle().await?;
    Ok(wall)
}

/// `save-all flush`, then the saved records of `chunks`, with the wall time of both.
fn saved(
    script: &TickScript<'_>,
    rcon: &mut Rcon,
    chunks: &[ChunkPos],
) -> Result<(BTreeMap<ChunkPos, ChunkRecord>, Duration)> {
    let t0 = Instant::now();
    let answer = rcon.command("save-all flush")?;
    ensure!(
        answer.to_ascii_lowercase().contains("saved"),
        "save-all flush answered {answer:?}"
    );
    let records = script.server().chunk_records(chunks)?;
    Ok((records, t0.elapsed()))
}

/// Runs `commands` on `rcon` and checks none was refused.
fn build(rcon: &mut Rcon, commands: &[String]) -> Result<()> {
    for command in commands {
        let answer = rcon.command(command)?;
        let lower = answer.to_ascii_lowercase();
        if lower.contains("unknown")
            || lower.contains("incorrect")
            || lower.contains("not loaded")
            || lower.contains("expected")
            || lower.contains("invalid")
            || lower.contains("too many")
        {
            bail!("`{command}` answered {answer:?}");
        }
    }
    Ok(())
}

// =============================================================================================
// Statistics
// =============================================================================================

/// `P(X = k)` for `k < cap` and `P(X ≥ cap)` last, for `X ~ Binomial(n, q)`.
fn capped_binomial(n: u64, q: f64, cap: usize) -> Vec<f64> {
    let mut probs = Vec::with_capacity(cap + 1);
    let mut p = ((1.0 - q).ln() * n as f64).exp();
    let mut total = 0.0;
    for k in 0..cap {
        probs.push(p);
        total += p;
        p *= (n as f64 - k as f64) / (k as f64 + 1.0) * q / (1.0 - q);
    }
    probs.push((1.0 - total).max(0.0));
    probs
}

fn mean_var(probs: &[f64]) -> (f64, f64) {
    let mean: f64 = probs.iter().enumerate().map(|(k, p)| k as f64 * p).sum();
    let var: f64 = probs
        .iter()
        .enumerate()
        .map(|(k, p)| (k as f64 - mean).powi(2) * p)
        .sum();
    (mean, var)
}

/// One field's ages against `K` blocks of `min(7, Binomial(steps · speed, p / 4096))`.
fn field_line(label: &str, ages: &[u32], steps: u64, speed: u64, p: f64) -> String {
    let k = ages.len() as f64;
    let probs = capped_binomial(steps * speed, p / 4096.0, 7);
    let (mean, var) = mean_var(&probs);
    let mut observed = [0usize; 8];
    for &a in ages {
        observed[(a as usize).min(7)] += 1;
    }
    let total: u32 = ages.iter().sum();
    let expected_total = k * mean;
    let sigma = (k * var).sqrt();
    let z = if sigma > 0.0 {
        (f64::from(total) - expected_total) / sigma
    } else {
        0.0
    };
    let expected: Vec<String> = probs.iter().map(|p| format!("{:.1}", p * k)).collect();
    format!(
        "{label}: ages 0..7 observed {observed:?}, expected [{}]; sum {total} vs {expected_total:.1} ± \
         {sigma:.1} (z = {z:+.2})",
        expected.join(", ")
    )
}

// =============================================================================================
// S5: growth
// =============================================================================================

/// The first water line of the wet field (more every 8 blocks south).
const WET_Z0: i32 = -40;

/// The eight wheat rows of the wet field: three per 8-block band between water lines.
fn wet_rows() -> Vec<i32> {
    (0..3)
        .flat_map(|b| [2, 4, 6].map(|k| WET_Z0 + 8 * b + k))
        .take(8)
        .collect()
}

fn wet_wheat() -> Vec<Key> {
    wet_rows()
        .into_iter()
        .flat_map(|z| (-36..=-5).map(move |x| (x, -60, z)))
        .collect()
}

fn dry_wheat() -> Vec<Key> {
    (8..=23)
        .flat_map(|z| (8..=23).map(move |x| (x, -60, z)))
        .collect()
}

fn canes() -> Vec<Key> {
    (-8..=7)
        .flat_map(|x| (-60..=-58).map(move |y| (x, y, 40)))
        .collect()
}

fn saplings() -> Vec<Key> {
    (-8..=7).map(|x| (x, -60, 48)).collect()
}

fn s5_fires() -> Vec<Key> {
    (-8..=6).step_by(2).map(|x| (x, -60, 56)).collect()
}

fn s5_build() -> Vec<String> {
    let mut c = vec!["fill -37 -61 -39 -4 -61 -17 minecraft:farmland[moisture=7]".to_owned()];
    for b in 0..4 {
        let z = WET_Z0 + 8 * b;
        c.push(format!("fill -37 -61 {z} -4 -61 {z} minecraft:water"));
    }
    for z in wet_rows() {
        c.push(format!(
            "fill -36 -60 {z} -5 -60 {z} minecraft:wheat[age=0]"
        ));
    }
    c.extend(
        [
            "fill 7 -61 7 24 -61 24 minecraft:farmland[moisture=0]",
            "fill 7 -60 7 24 -60 24 minecraft:oak_fence_gate",
            "fill 8 -60 8 23 -60 23 minecraft:wheat[age=0]",
            "fill -8 -61 40 7 -61 40 minecraft:sand",
            "fill -8 -61 41 7 -61 41 minecraft:water",
            "fill -8 -60 40 7 -60 40 minecraft:sugar_cane",
            "fill -8 -60 48 7 -60 48 minecraft:oak_sapling",
            "fill -8 -59 48 7 -59 48 minecraft:glass",
            "fill -8 -61 56 7 -61 56 minecraft:netherrack",
        ]
        .map(str::to_owned),
    );
    for (x, y, z) in s5_fires() {
        c.push(format!("setblock {x} {y} {z} minecraft:fire"));
    }
    c
}

/// Resets every wheat of both fields to age 0.
const RESET_WHEAT: [&str; 2] = [
    "fill -36 -60 -38 -5 -60 -18 minecraft:wheat[age=0] replace minecraft:wheat",
    "fill 8 -60 8 23 -60 23 minecraft:wheat[age=0] replace minecraft:wheat",
];

fn ages(states: &BTreeMap<Key, String>, keys: &[Key]) -> Vec<u32> {
    keys.iter()
        .map(|k| {
            states
                .get(k)
                .and_then(|s| prop(s, "age"))
                .and_then(|a| a.parse().ok())
                .unwrap_or(99)
        })
        .collect()
}

#[test]
#[ignore = "M9b W0-X2 spike S5; Docker"]
fn s5_growth() {
    run("s5_growth", |notes| Box::pin(s5_growth_body(notes)));
}

async fn s5_growth_body(notes: &mut Notes) -> Result<()> {
    let server = TickServer::start(Kind::Paper, &TickSetup::default())?;
    let mut script = TickScript::start(&server, &["Alpha"]).await?;
    let mut rcon = server.connect()?;
    notes.line(format!(
        "s5_growth: Paper {}",
        server.paper().map_or("?", ThrowawayPaper::build)
    ));
    let wet = wet_wheat();
    let dry = dry_wheat();
    let cane = canes();
    let sap = saplings();
    let fires = s5_fires();
    let all: Vec<Key> = wet
        .iter()
        .chain(&dry)
        .chain(&cane)
        .chain(&sap)
        .chain(&fires)
        .copied()
        .collect();
    let chunks = chunks_of(&all);
    let wet_set: BTreeSet<Key> = wet.iter().copied().collect();
    let dry_set: BTreeSet<Key> = dry.iter().copied().collect();
    let cane_set: BTreeSet<Key> = cane.iter().copied().collect();
    let sap_set: BTreeSet<Key> = sap.iter().copied().collect();
    let fire_set: BTreeSet<Key> = fires.iter().copied().collect();

    for rule in [
        "gamerule advance_time false",
        "time set 6000",
        "difficulty normal",
        "gamerule fire_spread_radius_around_player 128",
    ] {
        let answer = script.command(rule).await?;
        notes.line(format!("  > {rule} -> {}", answer.trim()));
    }
    build(&mut rcon, &s5_build())?;
    script.settle().await?;
    script.step("light").await?;
    let (records, took) = saved(&script, &mut rcon, &chunks)?;
    let states = states_at(&records, &all);
    notes.line(format!(
        "checkpoint 0 (save-all flush + region read {:.2} s): wet {} | dry {} | cane {} | saplings {} | fires {}",
        took.as_secs_f64(),
        histogram(wet.iter().map(|k| &states[k])),
        histogram(dry.iter().map(|k| &states[k])),
        histogram(cane.iter().map(|k| &states[k])),
        histogram(sap.iter().map(|k| &states[k])),
        histogram(fires.iter().map(|k| &states[k])),
    ));

    // The packet-derived state of every watched position, from the saved start.
    let mut derived: BTreeMap<Key, String> = states.clone();
    let speed = 4096u64;
    let answer = script
        .command(&format!("gamerule random_tick_speed {speed}"))
        .await?;
    notes.line(format!(
        "  > gamerule random_tick_speed {speed} -> {}",
        answer.trim()
    ));
    let mut step_walls = Vec::new();
    let mut max_offset = 0.0f64;
    // Per step with wheat changes: (first, last) arrival after the step's `ticking_step`.
    let mut bursts: Vec<(f64, f64)> = Vec::new();
    let mut violations: Vec<String> = Vec::new();
    let mut cane_new_blocks: Vec<String> = Vec::new();
    let mut other_changes = 0usize;
    let mut early_lines = 0usize;
    for checkpoint in 1..=8u64 {
        let mut wet_inc = Vec::new();
        let mut dry_inc = Vec::new();
        for s in 1..=20u64 {
            let index = (checkpoint - 1) * 20 + s;
            let t0 = Instant::now();
            let record = script.step(&format!("growth {index}")).await?.clone();
            step_walls.push(t0.elapsed().as_secs_f64());
            early_lines += record.player("Alpha").map_or(0, |p| p.early.len());
            let packets = record_packets(&script, &record, "Alpha");
            let (mut w, mut d) = (0i64, 0i64);
            let mut burst: Option<(f64, f64)> = None;
            for (ms, k, state) in block_changes(&packets) {
                let name = state_name(state);
                let old = derived.get(&k).cloned().unwrap_or_default();
                let age = |s: &str| prop(s, "age").and_then(|a| a.parse::<i64>().ok());
                if wet_set.contains(&k) || dry_set.contains(&k) {
                    max_offset = max_offset.max(ms);
                    burst = Some(burst.map_or((ms, ms), |(a, b)| (a.min(ms), b.max(ms))));
                    let inc = age(&name).unwrap_or(0) - age(&old).unwrap_or(0);
                    if wet_set.contains(&k) {
                        w += inc;
                    } else {
                        d += inc;
                    }
                } else if cane_set.contains(&k) {
                    if k.1 > -60 && block_of(&old) != "sugar_cane" {
                        cane_new_blocks.push(name.clone());
                    } else {
                        violations.push(format!(
                            "step {index}: cane {} {old} -> {name}",
                            pos_text(at(k))
                        ));
                    }
                } else if sap_set.contains(&k) || fire_set.contains(&k) {
                    violations.push(format!("step {index}: {} {old} -> {name}", pos_text(at(k))));
                } else {
                    other_changes += 1;
                }
                derived.insert(k, name);
            }
            wet_inc.push(w);
            dry_inc.push(d);
            bursts.extend(burst);
        }
        let (records, took) = saved(&script, &mut rcon, &chunks)?;
        let states = states_at(&records, &all);
        let steps = checkpoint * 20;
        notes.line(format!(
            "checkpoint {checkpoint} after {steps} steps at speed {speed} (save + read {:.2} s)",
            took.as_secs_f64()
        ));
        notes.line(format!("  per-step wet increments (packets): {wet_inc:?}"));
        notes.line(format!("  per-step dry increments (packets): {dry_inc:?}"));
        notes.line(format!(
            "  {}",
            field_line("wet (p 1/3)", &ages(&states, &wet), steps, speed, 1.0 / 3.0)
        ));
        notes.line(format!(
            "  {}",
            field_line(
                "dry (p 1/13)",
                &ages(&states, &dry),
                steps,
                speed,
                1.0 / 13.0
            )
        ));
        let mismatches: Vec<String> = wet
            .iter()
            .chain(&dry)
            .filter(|k| derived.get(k) != states.get(k))
            .map(|k| {
                format!(
                    "{} packets {:?} saved {:?}",
                    pos_text(at(*k)),
                    derived.get(k),
                    states.get(k)
                )
            })
            .collect();
        notes.line(format!(
            "  wheat packet-derived vs saved: {} mismatches {:?}",
            mismatches.len(),
            mismatches.iter().take(5).collect::<Vec<_>>()
        ));
        let cane_saved: Vec<String> = (-8..=7)
            .map(|x| {
                let column: Vec<&str> = (-60..=-58)
                    .map(|y| states.get(&(x, y, 40)).map_or("?", String::as_str))
                    .collect();
                column.join("/")
            })
            .collect();
        notes.line(format!(
            "  cane columns (saved, y -60/-59/-58): {}",
            cane_saved.join(" | ")
        ));
        let cane_seen: Vec<String> = (-8..=7)
            .map(|x| {
                let column: Vec<&str> = (-60..=-58)
                    .map(|y| derived.get(&(x, y, 40)).map_or("?", String::as_str))
                    .collect();
                column.join("/")
            })
            .collect();
        notes.line(format!(
            "  cane columns (as sent): {}",
            cane_seen.join(" | ")
        ));
        notes.line(format!(
            "  saplings saved: {}",
            histogram(sap.iter().map(|k| &states[k]))
        ));
        notes.line(format!(
            "  fires saved: {}; saved fire ticks {:?}",
            histogram(fires.iter().map(|k| &states[k])),
            saved_block_ticks(&records, &chunks_of(&fires), "fire")
        ));
    }
    let mean_wall = step_walls.iter().sum::<f64>() / step_walls.len() as f64;
    notes.line(format!(
        "growth steps: {} single steps, mean wall {mean_wall:.3} s, max wheat change arrival {max_offset:.1} ms \
         after ticking_step, rendered lines before a delimiter {early_lines}",
        step_walls.len()
    ));
    let late = bursts.iter().filter(|(a, _)| *a > 50.0).count();
    let span = bursts.iter().map(|(a, b)| b - a).fold(0.0f64, f64::max);
    let mut firsts: Vec<f64> = bursts.iter().map(|(a, _)| *a).collect();
    firsts.sort_by(f64::total_cmp);
    notes.line(format!(
        "wheat change arrival per step: first change at P50 {:.1} / P90 {:.1} / max {:.1} ms after          ticking_step, {late} of {} steps with the first change after 50 ms, widest burst {span:.1} ms",
        firsts.get(firsts.len() / 2).copied().unwrap_or(f64::NAN),
        firsts.get(firsts.len() * 9 / 10).copied().unwrap_or(f64::NAN),
        firsts.last().copied().unwrap_or(f64::NAN),
        bursts.len()
    ));
    notes.line(format!(
        "invisible writes: {} new cane blocks sent ({}), {other_changes} other block changes, {}          violations (a sent change of an existing cane, sapling or fire) {:?}",
        cane_new_blocks.len(),
        histogram(&cane_new_blocks),
        violations.len(),
        violations.iter().take(10).collect::<Vec<_>>()
    ));

    // Growth rates by bulk stepping (the suite's statistical method).
    for (speed, steps) in [(1024u64, 20u32), (64, 200), (1024, 20)] {
        build(&mut rcon, &RESET_WHEAT.map(str::to_owned))?;
        script
            .command(&format!("gamerule random_tick_speed {speed}"))
            .await?;
        script.settle().await?;
        let (records, _) = saved(&script, &mut rcon, &chunks)?;
        let before = states_at(&records, &all);
        let zero = ages(&before, &wet)
            .iter()
            .chain(&ages(&before, &dry))
            .all(|&a| a == 0);
        let wall = bulk(&mut script, &mut rcon, steps).await?;
        let (records, took) = saved(&script, &mut rcon, &chunks)?;
        let after = states_at(&records, &all);
        notes.line(format!(
            "rate at speed {speed}, {steps} steps by `tick step {steps}` ({:.2} s wall, save + read {:.2} s, \
             all age 0 before: {zero})",
            wall.as_secs_f64(),
            took.as_secs_f64()
        ));
        notes.line(format!(
            "  {}",
            field_line(
                "wet",
                &ages(&after, &wet),
                u64::from(steps),
                speed,
                1.0 / 3.0
            )
        ));
        notes.line(format!(
            "  {}",
            field_line(
                "dry",
                &ages(&after, &dry),
                u64::from(steps),
                speed,
                1.0 / 13.0
            )
        ));
    }

    // Paper's tick time.
    for speed in [64u64, 1024, 4096] {
        build(&mut rcon, &RESET_WHEAT.map(str::to_owned))?;
        script
            .command(&format!("gamerule random_tick_speed {speed}"))
            .await?;
        let wall = bulk(&mut script, &mut rcon, 100).await?;
        let query = rcon.command("tick query")?.replace('\n', " / ");
        let mspt = rcon.command("mspt")?.replace('\n', " / ");
        notes.line(format!(
            "tick time at speed {speed}: `tick step 100` took {:.2} s; tick query: {query}; mspt: {mspt}",
            wall.as_secs_f64()
        ));
        let t0 = Instant::now();
        script.steps(&format!("harness at {speed}"), 5).await?;
        notes.line(format!(
            "  five harness steps at speed {speed}: {:.2} s",
            t0.elapsed().as_secs_f64()
        ));
    }
    script.command("gamerule random_tick_speed 0").await?;
    script.finish().await?;
    server.stop()?;
    Ok(())
}

/// The eyeblossoms of `s5_eyeblossom` (all closed at the start; the one at (4, -59, 2) stands on
/// a dirt block; (8, -60, 4) is outside the 7 × 5 × 7 box of (4, -60, 4)).
const BLOSSOMS: [Key; 7] = [
    (4, -60, 4),
    (5, -60, 4),
    (6, -60, 4),
    (4, -60, 7),
    (7, -60, 7),
    (4, -59, 2),
    (8, -60, 4),
];

/// A potted closed eyeblossom beside them.
const POT: Key = (3, -60, 4);

#[test]
#[ignore = "M9b W0-X2 spike S5; Docker"]
fn s5_eyeblossom() {
    run("s5_eyeblossom", |notes| Box::pin(s5_eyeblossom_body(notes)));
}

async fn s5_eyeblossom_body(notes: &mut Notes) -> Result<()> {
    let server = TickServer::start(Kind::Paper, &TickSetup::default())?;
    let mut script = TickScript::start(&server, &["Alpha"]).await?;
    let mut rcon = server.connect()?;
    notes.line(format!(
        "s5_eyeblossom: Paper {}",
        server.paper().map_or("?", ThrowawayPaper::build)
    ));
    let mut commands = vec![
        "gamerule advance_time false".to_owned(),
        "time set 6000".to_owned(),
        "setblock 4 -60 2 minecraft:dirt".to_owned(),
    ];
    for (x, y, z) in BLOSSOMS {
        commands.push(format!("setblock {x} {y} {z} minecraft:closed_eyeblossom"));
    }
    commands.push(format!(
        "setblock {} {} {} minecraft:potted_closed_eyeblossom",
        POT.0, POT.1, POT.2
    ));
    build(&mut rcon, &commands)?;
    script.settle().await?;
    script.step("light").await?;
    let watched: BTreeSet<Key> = BLOSSOMS.iter().copied().chain([POT]).collect();
    let staging = Notes::dir().join("eyeblossom");
    fs::create_dir_all(&staging)?;

    for (label, times) in [("open", [12600, 13000]), ("close", [23500, 23500])] {
        let mut time_index = 0;
        let answer = script.command(&format!("time set {}", times[0])).await?;
        notes.line(format!(
            "{label}: time set {} -> {}",
            times[0],
            answer.trim()
        ));
        script.command("gamerule random_tick_speed 64").await?;
        let mut first: Option<u32> = None;
        let mut flips: BTreeMap<Key, (u32, String)> = BTreeMap::new();
        let mut staged = 0;
        for i in 0..400u32 {
            let record = script.step(&format!("{label} {i}")).await?.clone();
            let packets = record_packets(&script, &record, "Alpha");
            let changes: Vec<(f64, Key, i32)> = block_changes(&packets)
                .into_iter()
                .filter(|(_, k, _)| watched.contains(k))
                .collect();
            let particles: Vec<&(f64, Captured)> = packets
                .iter()
                .filter(|(_, p)| p.state == State::Play && p.id == cb::LEVEL_PARTICLES)
                .collect();
            if !changes.is_empty() || !particles.is_empty() {
                notes.line(format!("  step {i}: {}", packet_names(&packets)));
                for (ms, k, state) in &changes {
                    notes.line(format!(
                        "    block {} -> {} @{ms:.0}",
                        pos_text(at(*k)),
                        state_name(*state)
                    ));
                    flips.entry(*k).or_insert((i, state_name(*state)));
                }
                for (ms, p) in &particles {
                    notes.line(format!("    {} @{ms:.0}", particle_line(&p.body)));
                    notes.line(format!("      body {}", hex(&p.body)));
                    if staged < 4 {
                        fs::write(
                            staging.join(format!("level_particles.{label}.{staged}.bin")),
                            &p.body,
                        )?;
                    }
                    staged += 1;
                }
                for line in render(&record_packets_only(&packets), RenderOptions::default()) {
                    if line.starts_with("sound") {
                        notes.line(format!("    {line}"));
                    }
                }
                for (n, (_, p)) in packets
                    .iter()
                    .filter(|(_, p)| p.state == State::Play && p.id == cb::SOUND)
                    .enumerate()
                {
                    fs::write(staging.join(format!("sound.{label}.{i}.{n}.bin")), &p.body)?;
                }
            }
            if first.is_none() && !changes.is_empty() {
                first = Some(i);
                script.command("gamerule random_tick_speed 0").await?;
                notes.line(format!(
                    "  first flip at step {i}; random_tick_speed 0 from here"
                ));
            }
            if let Some(f) = first {
                if i >= f + 60 {
                    break;
                }
            } else if i == 199 && time_index == 0 {
                time_index = 1;
                let answer = script.command(&format!("time set {}", times[1])).await?;
                notes.line(format!(
                    "  nothing flipped in 200 steps at {}: time set {} -> {}",
                    times[0],
                    times[1],
                    answer.trim()
                ));
            }
        }
        // Distances from the first flipped block(s).
        if let Some(f) = first {
            let sources: Vec<Key> = flips
                .iter()
                .filter(|(_, (s, _))| *s == f)
                .map(|(k, _)| *k)
                .collect();
            for (k, (s, state)) in &flips {
                let d = sources
                    .iter()
                    .map(|src| {
                        let dx = f64::from(k.0 - src.0);
                        let dy = f64::from(k.1 - src.1);
                        let dz = f64::from(k.2 - src.2);
                        (dx * dx + dy * dy + dz * dz).sqrt()
                    })
                    .fold(f64::INFINITY, f64::min);
                notes.line(format!(
                    "  {label} flip {} -> {state} at step {s} (+{} after the first), distance {d:.3} \
                     from the first ({}..{} by 5d..10d)",
                    pos_text(at(*k)),
                    s - f,
                    (d * 5.0).floor(),
                    (d * 10.0).floor()
                ));
            }
            let missing: Vec<String> = watched
                .iter()
                .filter(|k| !flips.contains_key(k))
                .map(|k| pos_text(at(*k)))
                .collect();
            notes.line(format!("  {label}: not flipped: {missing:?}"));
        } else {
            notes.line(format!("  {label}: nothing flipped in 400 steps"));
        }
    }
    script.finish().await?;
    server.stop()?;
    Ok(())
}

/// The captured packets of `packets` without their arrival times.
fn record_packets_only(packets: &[(f64, Captured)]) -> Vec<Captured> {
    packets.iter().map(|(_, p)| p.clone()).collect()
}

// =============================================================================================
// S6: fire
// =============================================================================================

/// Uses the main-hand item of `name` on `face` of `pos` and records the action.
async fn use_on(
    script: &mut TickScript<'_>,
    name: &str,
    label: &str,
    pos: BlockPos,
    face: u8,
) -> Result<StepRecord> {
    let marks: Marks = script.begin();
    script
        .session(name)?
        .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
        .await?;
    Ok(script.end(label, &marks).await?.clone())
}

/// Every player's rendered lines and Alpha's packet names of an action.
fn action_lines(script: &TickScript<'_>, record: &StepRecord) -> Vec<String> {
    let mut out = Vec::new();
    for player in &record.players {
        out.push(format!(
            "    @{}: {}",
            player.name,
            if player.lines.is_empty() {
                "-".to_owned()
            } else {
                player.lines.join(" | ")
            }
        ));
    }
    out.push(format!(
        "    Alpha packets: {}",
        packet_names(&record_packets(script, record, "Alpha"))
    ));
    out
}

/// Block changes received by `name` since `mark` at `keys`.
fn changes_at(
    script: &mut TickScript<'_>,
    name: &str,
    mark: usize,
    keys: &BTreeSet<Key>,
) -> Vec<String> {
    let Ok(session) = script.session(name) else {
        return Vec::new();
    };
    block_changes(&packets_since(session, mark))
        .into_iter()
        .filter(|(_, k, _)| keys.contains(k))
        .map(|(_, k, s)| format!("{} {}", pos_text(at(k)), state_name(s)))
        .collect()
}

#[test]
#[ignore = "M9b W0-X2 spike S6; Docker"]
fn s6_fire() {
    run("s6_fire", |notes| Box::pin(s6_fire_body(notes)));
}

async fn s6_fire_body(notes: &mut Notes) -> Result<()> {
    let server = TickServer::start(Kind::Paper, &TickSetup::default())?;
    let mut script = TickScript::start(&server, &["Alpha", "Bravo"]).await?;
    let mut rcon = server.connect()?;
    notes.line(format!(
        "s6_fire: Paper {}",
        server.paper().map_or("?", ThrowawayPaper::build)
    ));
    for rule in [
        "gamerule advance_time false",
        "time set 6000",
        "difficulty normal",
        "gamerule fire_spread_radius_around_player 0",
    ] {
        let answer = script.command(rule).await?;
        notes.line(format!("  > {rule} -> {}", answer.trim()));
    }

    // --- Radius 0: static fires on planks and on netherrack.
    let on_planks: Vec<Key> = (-8..=6).step_by(2).map(|x| (x, -60, 20)).collect();
    let on_rack: Vec<Key> = (-8..=6).step_by(2).map(|x| (x, -60, 22)).collect();
    let statics: Vec<Key> = on_planks.iter().chain(&on_rack).copied().collect();
    let static_set: BTreeSet<Key> = statics.iter().copied().collect();
    let mut commands = vec![
        "fill -8 -61 20 7 -61 20 minecraft:oak_planks".to_owned(),
        "fill -8 -61 22 7 -61 22 minecraft:netherrack".to_owned(),
    ];
    for (x, y, z) in &statics {
        commands.push(format!("setblock {x} {y} {z} minecraft:fire"));
    }
    build(&mut rcon, &commands)?;
    script.settle().await?;
    let chunks = chunks_of(&statics);
    let alpha_mark = script.session("Alpha")?.mark();
    for (label, steps) in [
        ("placed", 0u32),
        ("after 45 steps", 45),
        ("after 145 steps", 100),
    ] {
        if steps > 0 {
            bulk(&mut script, &mut rcon, steps).await?;
        }
        let (records, _) = saved(&script, &mut rcon, &chunks)?;
        let states = states_at(&records, &statics);
        let ticks = saved_block_ticks(&records, &chunks, "fire");
        let delays: Vec<i32> = ticks.iter().filter_map(|t| tick_delay(t)).collect();
        notes.line(format!(
            "radius 0, {label}: states {}; {} saved fire ticks, t {:?}",
            histogram(statics.iter().map(|k| &states[k])),
            ticks.len(),
            delays
        ));
    }
    let seen = changes_at(&mut script, "Alpha", alpha_mark, &static_set);
    notes.line(format!(
        "radius 0: block changes at the fires while stepping: {seen:?}"
    ));
    build(
        &mut rcon,
        &[
            "fill -8 -60 20 7 -60 22 minecraft:air".to_owned(),
            "fill -8 -61 20 7 -61 22 minecraft:grass_block".to_owned(),
        ],
    )?;
    script.settle().await?;

    // --- Radius 128: five fires on netherrack, Alpha a spectator beside them, Bravo at 128.1
    // and then 127.9 blocks from the middle fire's corner (-40, -60, -40).
    let far: Vec<Key> = (-42..=-38).map(|z| (-40, -60, z)).collect();
    let far_set: BTreeSet<Key> = far.iter().copied().collect();
    let mut commands = vec!["fill -40 -61 -42 -40 -61 -38 minecraft:netherrack".to_owned()];
    for (x, y, z) in &far {
        commands.push(format!("setblock {x} {y} {z} minecraft:fire"));
    }
    commands.push("gamemode spectator Alpha".to_owned());
    commands.push("tp Alpha -37.5 -60 -39.5".to_owned());
    commands.push("tp Bravo 88.1 -60 -40.0".to_owned());
    build(&mut rcon, &commands)?;
    script.settle_chunks(CHUNK_QUIET).await?;
    script
        .command("gamerule fire_spread_radius_around_player 128")
        .await?;
    let far_chunks = chunks_of(&far);
    let bravo_mark = script.session("Bravo")?.mark();
    for (label, bravo_x) in [("Bravo at 128.1", "88.1"), ("Bravo at 127.9", "87.9")] {
        let answer = script
            .command(&format!("tp Bravo {bravo_x} -60 -40.0"))
            .await?;
        let (records, _) = saved(&script, &mut rcon, &far_chunks)?;
        let before = states_at(&records, &far);
        bulk(&mut script, &mut rcon, 400).await?;
        let (records, _) = saved(&script, &mut rcon, &far_chunks)?;
        let after = states_at(&records, &far);
        let ticks = saved_block_ticks(&records, &far_chunks, "fire");
        notes.line(format!(
            "radius 128, {label} ({}), Alpha spectator at 2.5 blocks: before {} | after 400 steps {}; saved \
             fire ticks {ticks:?}",
            answer.trim(),
            histogram(far.iter().map(|k| &before[k])),
            histogram(far.iter().map(|k| &after[k]))
        ));
    }
    let seen = changes_at(&mut script, "Alpha", alpha_mark, &far_set);
    notes.line(format!(
        "radius 128: block changes at the fires seen by Alpha: {seen:?}"
    ));
    let seen = changes_at(&mut script, "Bravo", bravo_mark, &far_set);
    notes.line(format!(
        "radius 128: block changes at the fires seen by Bravo: {seen:?}"
    ));
    for command in [
        "gamerule fire_spread_radius_around_player 0",
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5",
        "tp Bravo 0.5 -60 3.5",
    ] {
        rcon.command(command)?;
    }
    script.settle_chunks(CHUNK_QUIET).await?;

    // --- Flint and steel and a fire charge.
    build(
        &mut rcon,
        &[
            "setblock 2 -61 -3 minecraft:stone".to_owned(),
            "setblock 4 -58 -3 minecraft:oak_planks".to_owned(),
            "setblock -2 -61 -3 minecraft:soul_soil".to_owned(),
            "setblock -4 -60 -3 minecraft:tnt".to_owned(),
            "setblock 0 -61 -5 minecraft:stone".to_owned(),
        ],
    )?;
    script.settle().await?;
    let cases: [(&str, &str, BlockPos, u8); 5] = [
        (
            "flint and steel on stone (top)",
            "minecraft:flint_and_steel",
            BlockPos::new(2, -61, -3),
            direction::UP,
        ),
        (
            "flint and steel on a plank's west side",
            "minecraft:flint_and_steel",
            BlockPos::new(4, -58, -3),
            direction::WEST,
        ),
        (
            "flint and steel on soul soil (top)",
            "minecraft:flint_and_steel",
            BlockPos::new(-2, -61, -3),
            direction::UP,
        ),
        (
            "flint and steel on TNT (top)",
            "minecraft:flint_and_steel",
            BlockPos::new(-4, -60, -3),
            direction::UP,
        ),
        (
            "fire charge on stone (top)",
            "minecraft:fire_charge 4",
            BlockPos::new(0, -61, -5),
            direction::UP,
        ),
    ];
    for (label, item, pos, face) in cases {
        script
            .command(&format!(
                "item replace entity Alpha weapon.mainhand with {item}"
            ))
            .await?;
        let record = use_on(&mut script, "Alpha", label, pos, face).await?;
        notes.line(format!("{label}:"));
        for line in action_lines(&script, &record) {
            notes.line(line);
        }
        if label.contains("TNT") {
            let entities = rcon.command("execute if entity @e[type=minecraft:tnt]")?;
            let block = rcon.command("execute if block -4 -60 -3 minecraft:tnt")?;
            notes.line(format!(
                "    tnt entity: {}; tnt block still there: {}",
                entities.trim(),
                block.trim()
            ));
            rcon.command("kill @e[type=minecraft:tnt]")?;
            script.settle().await?;
        }
        // Only printed, so a cut answer is fine.
        let held = rcon.command_cut_ok("data get entity Alpha Inventory[{Slot:0b}]")?;
        notes.line(format!("    held after: {}", held.trim()));
    }

    // --- Portals: frames in the plane z = const (X axis) unless noted, lit by flint and steel on
    // the top of the bottom-left obsidian.
    let portal_frames: [(&str, Vec<String>, BlockPos, &str); 4] = [
        (
            "portal 2 x 3",
            vec![
                "fill 20 -60 30 21 -60 30 minecraft:obsidian".to_owned(),
                "fill 20 -56 30 21 -56 30 minecraft:obsidian".to_owned(),
                "fill 19 -59 30 19 -57 30 minecraft:obsidian".to_owned(),
                "fill 22 -59 30 22 -57 30 minecraft:obsidian".to_owned(),
            ],
            BlockPos::new(20, -60, 30),
            "tp Alpha 20.5 -60 32.5",
        ),
        (
            "portal 21 x 21",
            vec![
                "fill 20 -60 36 40 -60 36 minecraft:obsidian".to_owned(),
                "fill 20 -38 36 40 -38 36 minecraft:obsidian".to_owned(),
                "fill 19 -59 36 19 -39 36 minecraft:obsidian".to_owned(),
                "fill 41 -59 36 41 -39 36 minecraft:obsidian".to_owned(),
            ],
            BlockPos::new(20, -60, 36),
            "tp Alpha 20.5 -60 38.5",
        ),
        (
            "portal 22 x 3 (too wide)",
            vec![
                "fill 20 -60 42 41 -60 42 minecraft:obsidian".to_owned(),
                "fill 20 -56 42 41 -56 42 minecraft:obsidian".to_owned(),
                "fill 19 -59 42 19 -57 42 minecraft:obsidian".to_owned(),
                "fill 42 -59 42 42 -57 42 minecraft:obsidian".to_owned(),
            ],
            BlockPos::new(20, -60, 42),
            "tp Alpha 20.5 -60 44.5",
        ),
        (
            "portal cross (an X frame and a Z frame sharing the lit column)",
            vec![
                "fill 50 -60 30 51 -60 30 minecraft:obsidian".to_owned(),
                "fill 50 -56 30 51 -56 30 minecraft:obsidian".to_owned(),
                "fill 49 -59 30 49 -57 30 minecraft:obsidian".to_owned(),
                "fill 52 -59 30 52 -57 30 minecraft:obsidian".to_owned(),
                "fill 50 -60 31 50 -60 31 minecraft:obsidian".to_owned(),
                "fill 50 -56 31 50 -56 31 minecraft:obsidian".to_owned(),
                "fill 50 -59 29 50 -57 29 minecraft:obsidian".to_owned(),
                "fill 50 -59 32 50 -57 32 minecraft:obsidian".to_owned(),
            ],
            BlockPos::new(50, -60, 30),
            "tp Alpha 48.5 -60 32.5",
        ),
    ];
    for (label, frame, pos, tp) in portal_frames {
        build(&mut rcon, &frame)?;
        rcon.command(tp)?;
        script.settle_chunks(Duration::from_millis(600)).await?;
        script
            .command("item replace entity Alpha weapon.mainhand with minecraft:flint_and_steel")
            .await?;
        let record = use_on(&mut script, "Alpha", label, pos, direction::UP).await?;
        let changes = block_changes(&record_packets(&script, &record, "Alpha"));
        let portal: Vec<&(f64, Key, i32)> = changes
            .iter()
            .filter(|(_, _, s)| state_name(*s).starts_with("nether_portal"))
            .collect();
        let axes: BTreeSet<String> = portal.iter().map(|(_, _, s)| state_name(*s)).collect();
        let xs: BTreeSet<i32> = portal.iter().map(|(_, k, _)| k.0).collect();
        let ys: BTreeSet<i32> = portal.iter().map(|(_, k, _)| k.1).collect();
        let unique: BTreeSet<Key> = portal.iter().map(|(_, k, _)| *k).collect();
        let zs: BTreeSet<i32> = portal.iter().map(|(_, k, _)| k.2).collect();
        notes.line(format!(
            "{label}: {} portal blocks {axes:?}, x {:?}..{:?}, y {:?}..{:?}, z {zs:?}; other changes {:?}",
            unique.len(),
            xs.first(),
            xs.last(),
            ys.first(),
            ys.last(),
            changes
                .iter()
                .filter(|(_, _, s)| !state_name(*s).starts_with("nether_portal"))
                .map(|(_, k, s)| format!("{} {}", pos_text(at(*k)), state_name(*s)))
                .collect::<Vec<_>>()
        ));
        notes.line(format!(
            "    Alpha packets: {}",
            packet_names(&record_packets(&script, &record, "Alpha"))
        ));
    }
    rcon.command("tp Alpha 20.5 -60 32.5")?;
    script.settle_chunks(Duration::from_millis(600)).await?;
    script
        .command_step("break the 2 x 3 frame", "setblock 22 -58 30 minecraft:air")
        .await?;
    let record = script.records().last().cloned().context("no record")?;
    let changes = block_changes(&record_packets(&script, &record, "Alpha"));
    notes.line(format!(
        "frame block (22, -58, 30) removed by setblock: {} changes {}",
        changes.len(),
        histogram(
            changes
                .iter()
                .map(|(_, _, s)| state_name(*s))
                .collect::<Vec<_>>()
                .iter()
        )
    ));

    // --- Level event 1009: Alpha breaks the fire on stone; Bravo watches.
    rcon.command("tp Alpha 1.5 -60 -0.5")?;
    rcon.command("tp Bravo 0.5 -60 3.5")?;
    script.settle_chunks(Duration::from_millis(600)).await?;
    let fire_state = rcon.command("execute if block 2 -60 -3 minecraft:fire")?;
    notes.line(format!(
        "fire at (2, -60, -3) before breaking: {}",
        fire_state.trim()
    ));
    let marks = script.begin();
    script
        .session("Alpha")?
        .start_dig(BlockPos::new(2, -60, -3), direction::UP)
        .await?;
    let record = script.end("Alpha breaks the fire", &marks).await?.clone();
    notes.line("Alpha breaks the fire at (2, -60, -3) (survival, START_DESTROY_BLOCK):");
    for line in action_lines(&script, &record) {
        notes.line(line);
    }
    script.finish().await?;
    server.stop()?;
    Ok(())
}

/// The origins (north-west bottom corner) of the five boxes of `s6_fire_burn`.
const BOXES: [(i32, i32); 5] = [(-48, -48), (-16, -48), (16, -48), (-48, 16), (16, 16)];

fn box_planks((x0, z0): (i32, i32)) -> Vec<Key> {
    (-60..=-58)
        .flat_map(|y| (z0..=z0 + 8).flat_map(move |z| (x0..=x0 + 8).map(move |x| (x, y, z))))
        .collect()
}

/// The air around and above a box where fire can stand.
fn box_shell((x0, z0): (i32, i32)) -> Vec<Key> {
    (-60..=-55)
        .flat_map(|y| {
            (z0 - 1..=z0 + 9).flat_map(move |z| (x0 - 1..=x0 + 9).map(move |x| (x, y, z)))
        })
        .collect()
}

#[test]
#[ignore = "M9b W0-X2 spike S6; Docker"]
fn s6_fire_burn() {
    run("s6_fire_burn", |notes| {
        Box::pin(s6_fire_burn_body(
            notes,
            "s6_fire_burn",
            "oak_planks",
            false,
        ))
    });
}

/// `s6_fire_burn` with white wool (ignite 30, burn 60 against the planks' 5 and 20): a box that
/// burns within the suite's budget.
#[test]
#[ignore = "M9b W0-X2 spike S6; Docker"]
fn s6_fire_burn_wool() {
    run("s6_fire_burn_wool", |notes| {
        Box::pin(s6_fire_burn_body(
            notes,
            "s6_fire_burn_wool",
            "white_wool",
            false,
        ))
    });
}

/// `s6_fire_burn_wool` with the whole top of each box set on fire (81 fires), so no run dies out
/// at the start.
#[test]
#[ignore = "M9b W0-X2 spike S6; Docker"]
fn s6_fire_burn_wool_top() {
    run("s6_fire_burn_wool_top", |notes| {
        Box::pin(s6_fire_burn_body(
            notes,
            "s6_fire_burn_wool_top",
            "white_wool",
            true,
        ))
    });
}

async fn s6_fire_burn_body(
    notes: &mut Notes,
    name: &str,
    fuel: &str,
    whole_top: bool,
) -> Result<()> {
    let server = TickServer::start(Kind::Paper, &TickSetup::default())?;
    let mut script = TickScript::start(&server, &["Alpha"]).await?;
    let mut rcon = server.connect()?;
    notes.line(format!(
        "{name} ({fuel}): Paper {}",
        server.paper().map_or("?", ThrowawayPaper::build)
    ));
    for rule in [
        "gamerule advance_time false",
        "time set 6000",
        "difficulty normal",
        "gamerule fire_spread_radius_around_player -1",
    ] {
        let answer = script.command(rule).await?;
        notes.line(format!("  > {rule} -> {}", answer.trim()));
    }
    let shells: Vec<Vec<Key>> = BOXES.iter().map(|&b| box_shell(b)).collect();
    let planks: Vec<Vec<Key>> = BOXES.iter().map(|&b| box_planks(b)).collect();
    let all: Vec<Key> = shells.iter().flatten().copied().collect();
    let chunks = chunks_of(&all);
    // burnt[round][box][checkpoint]
    let mut burnt: Vec<Vec<Vec<usize>>> = Vec::new();
    for round in 0..2 {
        let mut commands = Vec::new();
        for &(x0, z0) in &BOXES {
            commands.push(format!(
                "fill {} -60 {} {} -50 {} minecraft:air",
                x0 - 3,
                z0 - 3,
                x0 + 11,
                z0 + 11
            ));
            commands.push(format!(
                "fill {x0} -60 {z0} {} -58 {} minecraft:{fuel}",
                x0 + 8,
                z0 + 8
            ));
        }
        for &(x0, z0) in &BOXES {
            if whole_top {
                commands.push(format!(
                    "fill {x0} -57 {z0} {} -57 {} minecraft:fire",
                    x0 + 8,
                    z0 + 8
                ));
            } else {
                commands.push(format!("setblock {} -57 {} minecraft:fire", x0 + 4, z0 + 4));
            }
        }
        build(&mut rcon, &commands)?;
        script.settle().await?;
        let mut per_box: Vec<Vec<usize>> = vec![Vec::new(); BOXES.len()];
        for checkpoint in 0..=6u32 {
            let wall = if checkpoint > 0 {
                Some(bulk(&mut script, &mut rcon, 100).await?)
            } else {
                None
            };
            let (records, _) = saved(&script, &mut rcon, &chunks)?;
            let states = states_at(&records, &all);
            let mut row = Vec::new();
            for (b, shell) in shells.iter().enumerate() {
                let left = planks[b]
                    .iter()
                    .filter(|k| states.get(k).is_some_and(|s| s == fuel))
                    .count();
                let fire = shell
                    .iter()
                    .filter(|k| states.get(k).is_some_and(|s| block_of(s) == "fire"))
                    .count();
                per_box[b].push(planks[b].len() - left);
                row.push(format!(
                    "box {b}: burnt {} fire {fire}",
                    planks[b].len() - left
                ));
            }
            notes.line(format!(
                "round {round} step {}{}: {}",
                checkpoint * 100,
                wall.map_or(String::new(), |w| format!(" ({:.1} s)", w.as_secs_f64())),
                row.join(", ")
            ));
        }
        burnt.push(per_box);
    }
    for checkpoint in 1..=6usize {
        let values: Vec<f64> = burnt
            .iter()
            .flatten()
            .map(|b| b[checkpoint] as f64 / 243.0)
            .collect();
        let n = values.len() as f64;
        let mean = values.iter().sum::<f64>() / n;
        let sd = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
        notes.line(format!(
            "burnt fraction at step {}: mean {mean:.4} sd {sd:.4} over {} runs {:?}",
            checkpoint * 100,
            values.len(),
            values.iter().map(|v| format!("{v:.3}")).collect::<Vec<_>>()
        ));
    }
    script.finish().await?;
    server.stop()?;
    Ok(())
}

// =============================================================================================
// S7: precipitation and temperature
// =============================================================================================

/// A throwaway flat Paper with one biome, frozen, with Alpha at the world spawn.
struct Flat {
    paper: ThrowawayPaper,
    rcon: Rcon,
    alpha: Session,
}

impl Flat {
    async fn start(notes: &mut Notes, biome: &str) -> Result<Self> {
        let settings = format!(
            "{{\"biome\":\"minecraft:{biome}\",\"features\":false,\"lakes\":false,\"layers\":[\
             {{\"block\":\"minecraft:bedrock\",\"height\":1}},{{\"block\":\"minecraft:dirt\",\"height\":2}},\
             {{\"block\":\"minecraft:grass_block\",\"height\":1}}],\"structure_overrides\":[]}}"
        );
        let props = PaperProps::flat(4)
            .with("spawn-protection", "0")
            .with("generate-structures", "false")
            .with_env("GENERATOR_SETTINGS", &settings);
        let empty = tempfile::tempdir()?;
        let paper = ThrowawayPaper::start(&empty.path().join("new"), &props)?;
        notes.line(format!(
            "{biome}: Paper {}, generator-settings {settings}",
            paper.build()
        ));
        let mut rcon = paper.rcon_target().wait_ready(Duration::from_mins(1))?;
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule advance_weather false",
            "gamerule advance_time false",
            "gamerule random_tick_speed 0",
            "weather clear 1000000",
            "time set 6000",
            "setworldspawn 0 -60 0",
            "kill @e[type=!minecraft:player]",
            "tick freeze",
        ] {
            let answer = rcon.command(rule)?;
            notes.line(format!("  > {rule} -> {}", answer.trim()));
        }
        let mut alpha = Session::join(paper.addr(), "Alpha").await?;
        alpha.wait_ready().await?;
        alpha
            .pump_until_signal_quiet(CHUNK_QUIET, Duration::from_mins(1), &mut |p| {
                p.state == State::Play && p.id == cb::LEVEL_CHUNK_WITH_LIGHT
            })
            .await?;
        let mut flat = Self { paper, rcon, alpha };
        let check = flat
            .cmd(&format!("execute if biome 20 -60 0 minecraft:{biome}"))
            .await?;
        notes.line(format!("  biome check at (20, -60, 0): {check}"));
        ensure!(
            check.starts_with("Test passed"),
            "the world is not {biome}: {check}"
        );
        Ok(flat)
    }

    async fn cmd(&mut self, command: &str) -> Result<String> {
        let answer = self.rcon.command(command)?;
        self.alpha.pump_for(Duration::from_millis(5)).await?;
        Ok(answer.trim().to_owned())
    }

    async fn build(&mut self, commands: &[String]) -> Result<()> {
        for (i, command) in commands.iter().enumerate() {
            let answer = self.rcon.command(command)?;
            let lower = answer.to_ascii_lowercase();
            if lower.contains("unknown")
                || lower.contains("not loaded")
                || lower.contains("invalid")
            {
                bail!("`{command}` answered {answer:?}");
            }
            if i % 32 == 31 {
                self.alpha.pump_for(Duration::from_millis(5)).await?;
            }
        }
        self.alpha.pump_for(Duration::from_millis(500)).await
    }

    /// `tick step n`, then waits until the game time advanced by `n`.
    async fn bulk(&mut self, n: u32) -> Result<Duration> {
        let start = gametime(&mut self.rcon)?;
        let t0 = Instant::now();
        let answer = self.rcon.command(&format!("tick step {n}"))?;
        ensure!(
            answer.contains("Stepping"),
            "tick step {n} answered {answer:?}"
        );
        while gametime(&mut self.rcon)? < start + i64::from(n) {
            self.alpha.pump_for(Duration::from_millis(100)).await?;
            ensure!(t0.elapsed() < BULK_MAX, "tick step {n} still running");
        }
        let wall = t0.elapsed();
        self.alpha.pump_for(Duration::from_millis(300)).await?;
        Ok(wall)
    }

    /// `save-all flush`, then the saved states of `positions`.
    async fn saved(&mut self, positions: &[Key]) -> Result<BTreeMap<Key, String>> {
        let answer = self.rcon.command("save-all flush")?;
        ensure!(
            answer.to_ascii_lowercase().contains("saved"),
            "save-all answered {answer:?}"
        );
        let chunks = chunks_of(positions);
        let regions: BTreeSet<(i32, i32)> = chunks.iter().map(|c| (c.x >> 5, c.z >> 5)).collect();
        let copies = tempfile::tempdir()?;
        let mut records = BTreeMap::new();
        for (rx, rz) in regions {
            let name = format!("r.{rx}.{rz}.mca");
            let dest = copies.path().join(&name);
            self.paper
                .copy_out(&format!("/data/world/{OVERWORLD_REGIONS}/{name}"), &dest)?;
            for record in world_scan::read_region(&dest)? {
                if chunks.contains(&record.pos) {
                    records.insert(record.pos, record);
                }
            }
        }
        self.alpha.pump_for(Duration::from_millis(5)).await?;
        Ok(states_at(&records, positions))
    }

    async fn finish(self) -> Result<()> {
        self.alpha.disconnect().await?;
        drop(self.paper);
        Ok(())
    }
}

/// The cauldrons of the S7 worlds: on the ground at y -60 and on stone pillars topped at -40
/// and 15.
const CAULDRONS: [Key; 4] = [(-6, -60, 10), (-10, -60, 10), (-6, -40, 14), (-6, 15, 18)];

fn cauldron_build() -> Vec<String> {
    let mut c = Vec::new();
    for (x, y, z) in CAULDRONS {
        if y > -60 {
            c.push(format!(
                "fill {x} -60 {z} {x} {} {z} minecraft:stone",
                y - 1
            ));
        }
        c.push(format!("setblock {x} {y} {z} minecraft:cauldron"));
    }
    c
}

fn cauldron_line(states: &BTreeMap<Key, String>) -> String {
    CAULDRONS
        .iter()
        .map(|k| format!("{} {}", pos_text(at(*k)), states[k]))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The windswept-hills grid: cell `(i, j)` has its water source at `(9 + 3i, h, -23 + 3j)` with
/// `h = -30 + (7i + 11j) mod 51`, in a 3 × 3 stone pillar topped at `h`.
fn grid_cells() -> Vec<(usize, usize, Key)> {
    let mut cells = Vec::new();
    for j in 0..16usize {
        for i in 0..16usize {
            let h = -30 + ((7 * i + 11 * j) % 51) as i32;
            cells.push((i, j, (9 + 3 * i as i32, h, -23 + 3 * j as i32)));
        }
    }
    cells
}

fn ring((x, h, z): Key) -> Vec<Key> {
    let mut out = Vec::new();
    for dz in -1..=1 {
        for dx in -1..=1 {
            if dx != 0 || dz != 0 {
                out.push((x + dx, h + 1, z + dz));
            }
        }
    }
    out
}

#[test]
#[ignore = "M9b W0-X2 spike S7; Docker"]
fn s7_windswept_hills() {
    run("s7_windswept_hills", |notes| {
        Box::pin(s7_windswept_body(notes))
    });
}

async fn s7_windswept_body(notes: &mut Notes) -> Result<()> {
    let mut flat = Flat::start(notes, "windswept_hills").await?;
    let cells = grid_cells();
    let mut commands = Vec::new();
    for (_, _, (x, h, z)) in &cells {
        commands.push(format!(
            "fill {} -60 {} {} {h} {} minecraft:stone",
            x - 1,
            z - 1,
            x + 1,
            z + 1
        ));
        commands.push(format!("setblock {x} {h} {z} minecraft:water"));
    }
    commands.extend(cauldron_build());
    flat.build(&commands).await?;
    flat.bulk(1).await?;
    let mut positions: Vec<Key> = Vec::new();
    for (_, _, k) in &cells {
        positions.push(*k);
        positions.extend(ring(*k));
    }
    positions.extend(CAULDRONS);
    for (phase, weather, steps) in [
        ("clear", "weather clear 1000000", 200u32),
        ("rain", "weather rain 1000000", 300),
    ] {
        flat.cmd(weather).await?;
        flat.cmd("gamerule random_tick_speed 4096").await?;
        let wall = flat.bulk(steps).await?;
        let states = flat.saved(&positions).await?;
        notes.line(format!(
            "{phase}: {steps} steps at speed 4096 ({:.1} s)",
            wall.as_secs_f64()
        ));
        let mut map = String::from(
            "  freeze map (rows j = 0..15 north to south, columns i = 0..15; I ice, W water, ? other), then ring snow 0-8:\n",
        );
        let mut frozen_heights: BTreeMap<i32, (usize, usize)> = BTreeMap::new();
        for j in 0..16 {
            let mut row = String::from("  ");
            let mut snow_row = String::from("   | ");
            for i in 0..16 {
                let (_, _, k) = cells
                    .iter()
                    .find(|(ci, cj, _)| *ci == i && *cj == j)
                    .unwrap();
                let state = &states[k];
                let c = match block_of(state) {
                    "ice" => 'I',
                    "water" => 'W',
                    _ => '?',
                };
                row.push(c);
                let snow = ring(*k)
                    .iter()
                    .filter(|r| states.get(r).is_some_and(|s| block_of(s) == "snow"))
                    .count();
                snow_row.push(char::from_digit(snow as u32, 10).unwrap_or('+'));
                let entry = frozen_heights.entry(k.1).or_default();
                entry.1 += 1;
                if c == 'I' {
                    entry.0 += 1;
                }
            }
            map.push_str(&row);
            map.push_str(&snow_row);
            map.push('\n');
        }
        notes.line(map.trim_end());
        notes.line(format!(
            "  frozen per height (h: frozen/cells): {}",
            frozen_heights
                .iter()
                .map(|(h, (f, n))| format!("{h}:{f}/{n}"))
                .collect::<Vec<_>>()
                .join(" ")
        ));
        let mut list = String::from("  cells (i, j, x, h, z, water state, ring snow):");
        for (i, j, k) in &cells {
            let snow = ring(*k)
                .iter()
                .filter(|r| states.get(r).is_some_and(|s| block_of(s) == "snow"))
                .count();
            let _ = write!(
                list,
                " [{i},{j},{},{},{},{},{snow}]",
                k.0, k.1, k.2, states[k]
            );
        }
        notes.line(list);
        notes.line(format!("  cauldrons: {}", cauldron_line(&states)));
    }
    flat.finish().await
}

#[test]
#[ignore = "M9b W0-X2 spike S7; Docker"]
fn s7_frozen_ocean() {
    run("s7_frozen_ocean", |notes| {
        Box::pin(s7_frozen_ocean_body(notes))
    });
}

async fn s7_frozen_ocean_body(notes: &mut Notes) -> Result<()> {
    let mut flat = Flat::start(notes, "frozen_ocean").await?;
    let mut commands = vec!["fill 8 -61 -32 71 -61 31 minecraft:stone".to_owned()];
    for z in (-32..=31).step_by(2) {
        commands.push(format!("fill 8 -61 {z} 71 -61 {z} minecraft:water"));
    }
    flat.build(&commands).await?;
    flat.bulk(1).await?;
    let positions: Vec<Key> = (-32..=31)
        .step_by(2)
        .flat_map(|z| (8..=71).map(move |x| (x, -61, z)))
        .collect();
    flat.cmd("gamerule random_tick_speed 4096").await?;
    let wall = flat.bulk(200).await?;
    let states = flat.saved(&positions).await?;
    notes.line(format!(
        "clear weather, 200 steps at speed 4096 ({:.1} s): {}",
        wall.as_secs_f64(),
        histogram(positions.iter().map(|k| &states[k]))
    ));
    let mut map = String::from(
        "  map of the water rows (z = -32, -30, ..., 30 top to bottom; x = 8..71 left to right; I ice, W water):\n",
    );
    for z in (-32..=31).step_by(2) {
        let _ = write!(map, "  z={z:>3} ");
        for x in 8..=71 {
            map.push(match block_of(&states[&(x, -61, z)]) {
                "ice" => 'I',
                "water" => 'W',
                _ => '?',
            });
        }
        map.push('\n');
    }
    notes.line(map.trim_end());
    flat.finish().await
}

#[test]
#[ignore = "M9b W0-X2 spike S7; Docker"]
fn s7_snowy_plains() {
    run("s7_snowy_plains", |notes| {
        Box::pin(s7_snowy_plains_body(notes))
    });
}

async fn s7_snowy_plains_body(notes: &mut Notes) -> Result<()> {
    let mut flat = Flat::start(notes, "snowy_plains").await?;
    flat.build(&cauldron_build()).await?;
    flat.bulk(1).await?;
    let ground: Vec<Key> = (-16..=15)
        .flat_map(|z| (8..=39).map(move |x| (x, -60, z)))
        .collect();
    let above: Vec<Key> = ground.iter().map(|&(x, _, z)| (x, -59, z)).collect();
    let mut positions: Vec<Key> = ground.iter().chain(&above).copied().collect();
    positions.extend(CAULDRONS);
    flat.cmd("weather rain 1000000").await?;
    flat.cmd("gamerule random_tick_speed 4096").await?;
    for (rule, steps) in [(1, 150u32), (3, 200), (8, 300)] {
        let answer = flat
            .cmd(&format!("gamerule max_snow_accumulation_height {rule}"))
            .await?;
        let wall = flat.bulk(steps).await?;
        let states = flat.saved(&positions).await?;
        notes.line(format!(
            "max_snow_accumulation_height {rule} ({answer}), {steps} more steps ({:.1} s): y -60 {} | y -59 {}",
            wall.as_secs_f64(),
            histogram(ground.iter().map(|k| &states[k])),
            histogram(above.iter().map(|k| &states[k]))
        ));
        notes.line(format!("  cauldrons: {}", cauldron_line(&states)));
    }
    flat.finish().await
}
