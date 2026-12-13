//! EXPERIMENTAL (lockstep differential spike, ADR 0029): can the reference server be made
//! deterministic enough that two fresh runs of one scenario give identical per-tick dumps?
//!
//! The plugin under `docker/paper/seed-plugin/` (`/lockstep begin <seed> <ticks> <name>`)
//! reseeds every random source it knows, builds a fenced pasture of cows, hens and sheep in a
//! fixed order and writes one record per entity per game tick to `plugins/PlankSeed/<name>.txt`.
//! Each test starts throwaway flat Paper servers, runs the scenario, copies the dump out and
//! compares dumps record by record, reporting the first divergence as (record, entity, field).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_lockstep_spike::/)'
//! ```
//!
//! Output: `target/fixture-staging/lockstep/<test>/` (`notes.txt`, the dumps, `paper.log`).
//!
//! * [`plank_matches_paper_pasture`] (phase 1): the same scenario in `plank-game`'s in-memory world
//!   with the lockstep seeding (`MemoryWorld::seed_lockstep`) and the same dump, diffed against one
//!   Paper run.
//! * [`two_fresh_servers_same_seed`]: the core claim. Two fresh servers running at their normal
//!   pace, same seed: the dumps must be identical. A third server with another seed must
//!   differ (the comparison is not vacuous). A fourth runs the same seed frozen and stepped
//!   with one `tick step`: reported, not asserted (Paper's loop counter runs while frozen).

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use plank_testkit::fixtures::{staging_dir, target_dir};
use plank_testkit::paper::{PaperProps, RuntimeCache, ThrowawayExtras, ThrowawayPaper};

const SEED: i64 = 20_261_212;
const PASTURE_X0: i32 = 2;
const PASTURE_Z0: i32 = 2;
const PASTURE_Y: i32 = -60;
const TICKS: usize = 1200;

/// Builds the plugin once per process (a JDK 25 container) and returns the jar.
fn plugin_jar() -> &'static [u8] {
    static JAR: OnceLock<Vec<u8>> = OnceLock::new();
    JAR.get_or_init(|| {
        let cache = RuntimeCache::ensure().unwrap();
        let script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/paper/seed-plugin/build.sh");
        let out = target_dir().join("plank-seed-plugin");
        let _ = fs::remove_dir_all(&out);
        let status = Command::new("bash")
            .arg(&script)
            .arg(&cache.dir)
            .arg(&out)
            .status()
            .unwrap();
        assert!(status.success(), "building the seed plugin failed");
        fs::read(out.join("PlankSeed.jar")).unwrap()
    })
}

fn start() -> Result<ThrowawayPaper> {
    let mut props = PaperProps::flat(4)
        .with("spawn-protection", "0")
        .with("generate-structures", "false")
        .with("pause-when-empty-seconds", "-1");
    props.simulation_distance = 4;
    let extras = ThrowawayExtras::default().file("plugins/PlankSeed.jar", plugin_jar());
    let empty = tempfile::tempdir()?;
    let paper = ThrowawayPaper::start_with(&empty.path().join("new"), &props, &extras)?;
    for rule in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule advance_weather false",
        "gamerule advance_time false",
        "gamerule random_tick_speed 0",
        "weather clear 1000000",
        "time set day",
        "difficulty normal",
    ] {
        println!("`{rule}`: {}", paper.rcon(rule)?.trim());
    }
    Ok(paper)
}

/// How a run advances the game.
#[derive(Clone, Copy, Debug)]
enum Pace {
    /// The server's own loop at 20 ticks per second.
    Free,
    /// `tick freeze`, then one `tick step` for the whole run.
    Stepped,
}

/// One run on a fresh server: the dump text and the server's log.
fn run(name: &str, seed: i64, pace: Pace, dir: &Path) -> Result<String> {
    run_with(name, seed, pace, dir, false)
}

/// [`run`], with the level random's draws counted by caller (`count`).
fn run_with(name: &str, seed: i64, pace: Pace, dir: &Path, count: bool) -> Result<String> {
    let mut paper = start()?;
    if matches!(pace, Pace::Stepped) {
        paper.freeze()?;
    }
    let answer = paper.rcon(&format!(
        "lockstep begin {seed} {TICKS} {name} pasture{}",
        if count { " count" } else { "" }
    ))?;
    ensure!(answer.contains("begun"), "lockstep begin answered {answer:?}");
    if matches!(pace, Pace::Stepped) {
        println!("tick step: {}", paper.rcon(&format!("tick step {}", TICKS + 5))?.trim());
    }
    let started = Instant::now();
    loop {
        let status = paper.rcon("lockstep status")?;
        if status.contains("done") {
            break;
        }
        ensure!(
            started.elapsed() < Duration::from_secs(180),
            "the run never finished: {status:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    let dest = dir.join(format!("{name}.copy"));
    paper.copy_out(&format!("/data/plugins/PlankSeed/{name}.txt"), &dest)?;
    let text = fs::read_to_string(&dest)?;
    fs::rename(&dest, dir.join(format!("{name}.txt")))?;
    if let Ok(log) = paper.log() {
        fs::write(dir.join(format!("{name}.log")), log)?;
    }
    Ok(text)
}

// =============================================================================================
// The diff: the first divergence as (record, entity, field)
// =============================================================================================

#[derive(Default)]
struct Dump {
    /// Comment lines (`# ...`).
    header: Vec<String>,
    /// Per record, per label (`#streams` included): the `key=value` pairs.
    records: BTreeMap<usize, BTreeMap<String, BTreeMap<String, String>>>,
}

fn parse(text: &str) -> Dump {
    let mut dump = Dump::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix('#') {
            dump.header.push(rest.trim().to_owned());
            continue;
        }
        let mut parts = line.split(' ');
        let Some(tick) = parts
            .next()
            .and_then(|t| t.strip_prefix('t'))
            .and_then(|t| t.parse::<usize>().ok())
        else {
            continue;
        };
        let Some(label) = parts.next() else { continue };
        let mut fields = BTreeMap::new();
        if label != "#streams" {
            if let Some(kind) = parts.next() {
                fields.insert("type".to_owned(), kind.to_owned());
            }
        }
        for part in parts {
            if let Some((k, v)) = part.split_once('=') {
                fields.insert(k.to_owned(), v.to_owned());
            }
        }
        dump.records
            .entry(tick)
            .or_default()
            .insert(label.to_owned(), fields);
    }
    dump
}

/// The first divergence between two dumps, readable, or `None` when they are identical.
fn first_divergence(a: &Dump, b: &Dump) -> Option<String> {
    for (tick, left) in &a.records {
        let Some(right) = b.records.get(tick) else {
            return Some(format!("record t{tick} is missing on the right"));
        };
        // Entities first, the stream line last: a moved entity names the cause better.
        let mut labels: Vec<&String> = left
            .keys()
            .chain(right.keys())
            .filter(|l| *l != "#streams")
            .collect();
        labels.sort_by_key(|l| (l.len(), l.as_str()));
        labels.dedup();
        let streams = "#streams".to_owned();
        labels.push(&streams);
        for label in labels {
            match (left.get(label), right.get(label)) {
                (Some(x), Some(y)) if x == y => {}
                (Some(x), Some(y)) => {
                    let keys: Vec<&String> = x.keys().chain(y.keys()).collect();
                    for key in keys {
                        if x.get(key) != y.get(key) {
                            return Some(format!(
                                "t{tick} {label} field {key}: {} vs {}",
                                x.get(key).map_or("-", String::as_str),
                                y.get(key).map_or("-", String::as_str)
                            ));
                        }
                    }
                }
                (Some(_), None) => return Some(format!("t{tick} {label} only on the left")),
                (None, Some(_)) => return Some(format!("t{tick} {label} only on the right")),
                (None, None) => {}
            }
        }
    }
    (a.records.len() != b.records.len()).then(|| {
        format!(
            "different record counts: {} vs {}",
            a.records.len(),
            b.records.len()
        )
    })
}

/// How many records of `a` differ from the first one (the scenario must move).
fn moving_records(a: &Dump) -> usize {
    let Some(first) = a.records.get(&0) else {
        return 0;
    };
    a.records
        .values()
        .filter(|record| {
            record
                .iter()
                .any(|(label, fields)| label != "#streams" && first.get(label) != Some(fields))
        })
        .count()
}

// =============================================================================================
// Plank's side: the same scenario and dump in plank-game's in-memory world
// =============================================================================================

/// `Double.toString`.
fn java_double(value: f64) -> String {
    java_shortest(value.is_nan(), value.is_infinite(), value < 0.0 || (value == 0.0 && value.is_sign_negative()), value == 0.0, &format!("{:e}", value.abs()), value)
}

/// `Float.toString`.
fn java_float(value: f32) -> String {
    java_shortest(value.is_nan(), value.is_infinite(), value < 0.0 || (value == 0.0 && value.is_sign_negative()), value == 0.0, &format!("{:e}", value.abs()), f64::from(value))
}

/// Java's text of a number from Rust's shortest scientific form (`d.ddde-5`): plain decimal
/// between 1e-3 and 1e7, else `d.dddE-5` with at least one digit after the point.
fn java_shortest(nan: bool, inf: bool, negative: bool, zero: bool, sci: &str, value: f64) -> String {
    if nan {
        return "NaN".to_owned();
    }
    let sign = if negative { "-" } else { "" };
    if inf {
        return format!("{sign}Infinity");
    }
    if zero {
        return format!("{sign}0.0");
    }
    let (mantissa, exp) = sci.split_once('e').expect("scientific form");
    let exp: i32 = exp.parse().expect("exponent");
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    let abs = value.abs();
    if (1e-3..1e7).contains(&abs) {
        if exp >= 0 {
            let int_len = exp as usize + 1;
            let padded = if digits.len() < int_len {
                format!("{digits}{}", "0".repeat(int_len - digits.len()))
            } else {
                digits.clone()
            };
            let (int, frac) = padded.split_at(int_len);
            format!("{sign}{int}.{}", if frac.is_empty() { "0" } else { frac })
        } else {
            format!("{sign}0.{}{digits}", "0".repeat((-exp - 1) as usize))
        }
    } else {
        let (first, rest) = digits.split_at(1);
        format!("{sign}{first}.{}E{exp}", if rest.is_empty() { "0" } else { rest })
    }
}

fn java_uuid(uuid: u128) -> String {
    let hex = format!("{uuid:032x}");
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

fn plank_dump_world(
    world: &plank_game::world::memory::MemoryWorld,
    record: usize,
    labels: &mut BTreeMap<i32, String>,
    out: &mut String,
) {
    use plank_game::entity::EntityKind;
    use plank_game::entity::mob::species::Species;
    use plank_game::world::BlockWorld;
    let context = world.context_ref();
    let mut all: Vec<_> = context.entities.iter().collect();
    all.sort_by_key(|e| e.base.id);
    let _ = writeln!(
        out,
        "t{record} #streams E={:x} L={:x} n={}",
        context.entity_random.state() as u64,
        context.random.state(),
        all.len()
    );
    for entity in all {
        let next = labels.len() + 1;
        let label = labels
            .entry(entity.base.id)
            .or_insert_with(|| format!("E{next}"))
            .clone();
        let base = &entity.base;
        let name = plank_game::entity::types::type_name(base.type_id).unwrap_or("?");
        let _ = write!(
            out,
            "t{record} {label} {} uuid={} pos={},{},{} mot={},{},{} yaw={} pitch={} ground={}",
            name.strip_prefix("minecraft:").unwrap_or(name),
            java_uuid(base.uuid),
            java_double(base.pos.x),
            java_double(base.pos.y),
            java_double(base.pos.z),
            java_double(base.motion.x),
            java_double(base.motion.y),
            java_double(base.motion.z),
            java_float(base.yaw),
            java_float(base.pitch),
            base.on_ground
        );
        if let EntityKind::Mob(mob) = &entity.kind {
            let _ = write!(
                out,
                " head={} body={} hp={}",
                java_float(mob.mob.body.head_yaw),
                java_float(mob.mob.body.body_yaw),
                java_float(mob.living.health)
            );
            let target = mob
                .ai
                .as_ref()
                .and_then(|ai| plank_game::entity::ai::Navigator::target_pos(&ai.navigation));
            match target {
                Some(t) => {
                    let _ = write!(out, " tgt={},{},{}", t.x, t.y, t.z);
                }
                None => out.push_str(" tgt=-"),
            }
            if let Some(ageable) = &mob.mob.ageable {
                let _ = write!(out, " age={} love={}", ageable.age, ageable.in_love);
            }
            if let Species::Chicken(data) = &mob.species {
                let _ = write!(out, " egg={}", data.egg_time);
            }
        }
        out.push('\n');
    }
}

fn plank_spawn(
    world: &mut plank_game::world::memory::MemoryWorld,
    name: &str,
    at: plank_types::Vec3,
) -> i32 {
    use plank_game::entity::EntityKind;
    use plank_game::entity::mob::spawn;
    use plank_game::hooks::SpawnReason;
    let type_id = plank_game::entity::types::type_id(name).unwrap();
    let mut entity = spawn::create(world, type_id, at);
    // `snapTo(.., yaw 0, pitch 0)` of the plugin's location, before `finalizeSpawn`.
    entity.base.yaw = 0.0;
    entity.base.old_yaw = 0.0;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = 0.0;
        mob.mob.body.old_head_yaw = 0.0;
        mob.mob.body.body_yaw = 0.0;
        mob.mob.body.old_body_yaw = 0.0;
    }
    spawn::finalize_spawn(
        world,
        &mut entity,
        SpawnReason::Command,
        &mut spawn::SpawnGroupData::default(),
    );
    spawn::add_mob(world, entity, SpawnReason::Command).expect("the spawn was cancelled")
}

/// The pasture on Plank: floor, fence ring, the 12 animals in the plugin's order, then the
/// dump of the setup and of every tick.
fn plank_pasture_dump(seed: i64, trace: Option<(usize, &str)>) -> String {
    use plank_game::entity::EntityKind;
    use plank_game::entity::mob::species::Species;
    use plank_game::world::BlockWorld;
    use plank_game::world::memory::MemoryWorld;
    use plank_types::{BlockPos, Vec3};
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    let fence = plank_data::blocks::default_state("minecraft:oak_fence").unwrap();
    // The superflat layers: bedrock, two dirt, grass (y -64 to -61). Candidates of a random
    // stroll that fall inside the ground are valid (the block below is not air), so a thin
    // floor changes which positions are accepted and how many strolls start.
    let bedrock = plank_data::blocks::default_state("minecraft:bedrock").unwrap();
    let dirt = plank_data::blocks::default_state("minecraft:dirt").unwrap();
    for x in -48..48 {
        for z in -48..48 {
            world.put(BlockPos::new(x, PASTURE_Y - 4, z), bedrock);
            world.put(BlockPos::new(x, PASTURE_Y - 3, z), dirt);
            world.put(BlockPos::new(x, PASTURE_Y - 2, z), dirt);
            world.put(BlockPos::new(x, PASTURE_Y - 1, z), grass);
        }
    }
    let size = 11;
    for i in 0..size {
        for (x, z) in [
            (PASTURE_X0 + i, PASTURE_Z0),
            (PASTURE_X0 + i, PASTURE_Z0 + size - 1),
            (PASTURE_X0, PASTURE_Z0 + i),
            (PASTURE_X0 + size - 1, PASTURE_Z0 + i),
        ] {
            world.put(BlockPos::new(x, PASTURE_Y, z), fence);
        }
    }
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 1000;
    world.context().rules.random_tick_speed = 0;
    // Paper's spawning-chunk shuffle drew 2 times per tick in the pasture (3 chunks).
    world.seed_lockstep(seed, 3);
    let at = |slot: i32| {
        Vec3::new(
            f64::from(PASTURE_X0) + 2.5 + f64::from(2 * (slot % 4)),
            f64::from(PASTURE_Y),
            f64::from(PASTURE_Z0) + 2.5 + f64::from(2 * (slot / 4)),
        )
    };
    let mut slot = 0;
    for i in 0..6 {
        let id = plank_spawn(&mut world, "minecraft:cow", at(slot));
        slot += 1;
        if i < 2 {
            if let Some(entity) = world.context().entities.get_mut(id) {
                if let EntityKind::Mob(mob) = &mut entity.kind {
                    if let Some(ageable) = &mut mob.mob.ageable {
                        ageable.in_love = 600;
                    }
                }
            }
        }
    }
    for i in 0..4 {
        let id = plank_spawn(&mut world, "minecraft:chicken", at(slot));
        slot += 1;
        if let Some(entity) = world.context().entities.get_mut(id) {
            if let EntityKind::Mob(mob) = &mut entity.kind {
                if let Species::Chicken(data) = &mut mob.species {
                    data.egg_time = 200 + 700 * i;
                }
            }
        }
    }
    for _ in 0..2 {
        plank_spawn(&mut world, "minecraft:sheep", at(slot));
        slot += 1;
    }
    let mut out = format!("# plank lockstep pasture seed={seed} ticks={TICKS}\n");
    let mut labels = BTreeMap::new();
    plank_dump_world(&world, 0, &mut labels, &mut out);
    for record in 1..=TICKS {
        world.step(1);
        plank_dump_world(&world, record, &mut labels, &mut out);
        if let Some((at, label)) = trace {
            if (at.saturating_sub(3)..=at).contains(&record) {
                plank_trace_ai(&world, record, &labels, label);
            }
        }
    }
    out
}

/// Debug lines of the mobs' running goals and navigation (a divergence's first ticks).
fn plank_trace_ai(
    world: &plank_game::world::memory::MemoryWorld,
    record: usize,
    labels: &BTreeMap<i32, String>,
    only: &str,
) {
    use plank_game::entity::EntityKind;
    use plank_game::entity::ai::Navigator;
    use plank_game::world::BlockWorld;
    for entity in world.context_ref().entities.iter() {
        let EntityKind::Mob(mob) = &entity.kind else { continue };
        let Some(ai) = mob.ai.as_ref() else { continue };
        if labels.get(&entity.base.id).map(String::as_str) != Some(only) {
            continue;
        }
        let goals: Vec<String> = ai
            .goals
            .running()
            .map(|(p, g)| {
                let text = format!("{g:?}");
                format!("{p}:{}", text.chars().take(28).collect::<String>())
            })
            .collect();
        let nav = &ai.navigation;
        println!(
            "note: plank trace t{record} {} goals={goals:?} nav_done={} end={:?} target={:?} look={:?} bodyctl={:?} head={} body={} cooldown={}",
            labels.get(&entity.base.id).map_or("?", String::as_str),
            nav.is_done(),
            nav.path().and_then(|p| p.end_node()).map(|n| (n.x, n.y, n.z)),
            nav.target_pos(),
            ai.look.wanted,
            ai.body,
            mob.mob.body.head_yaw,
            mob.mob.body.body_yaw,
            ai.look.look_at_cooldown
        );
    }
}

/// Up to `limit` field divergences, record by record, for a readable report.
fn divergences(a: &Dump, b: &Dump, limit: usize) -> Vec<String> {
    let mut found = Vec::new();
    let mut bad_records = 0;
    for (tick, left) in &a.records {
        let Some(right) = b.records.get(tick) else {
            found.push(format!("t{tick}: missing on the right"));
            break;
        };
        let before = found.len();
        let mut labels: Vec<&String> = left.keys().chain(right.keys()).collect();
        labels.sort_by_key(|l| (l.len(), l.as_str()));
        labels.dedup();
        for label in labels {
            match (left.get(label), right.get(label)) {
                (Some(x), Some(y)) => {
                    for key in x.keys().chain(y.keys()) {
                        if x.get(key) != y.get(key) {
                            found.push(format!(
                                "t{tick} {label} {key}: paper {} | plank {}",
                                x.get(key).map_or("-", String::as_str),
                                y.get(key).map_or("-", String::as_str)
                            ));
                        }
                    }
                }
                (Some(_), None) => found.push(format!("t{tick} {label}: only in paper")),
                (None, Some(_)) => found.push(format!("t{tick} {label}: only in plank")),
                (None, None) => {}
            }
        }
        if found.len() > before {
            bad_records += 1;
        }
        if bad_records >= 3 || found.len() >= limit {
            break;
        }
    }
    found.truncate(limit);
    found
}

#[test]
#[ignore = "lockstep phase 1: Docker, one throwaway Paper server against plank-game's in-memory world"]
fn plank_matches_paper_pasture() {
    let dir = notes_dir("plank_matches_paper_pasture");
    let plank_text = plank_pasture_dump(SEED, None);
    fs::write(dir.join("plank.txt"), &plank_text).unwrap();
    let paper_text = run_with("paper", SEED, Pace::Free, &dir, true).unwrap();
    for line in paper_text
        .lines()
        .filter(|l| l.starts_with("# L draws") || is_early_draw_line(l))
    {
        println!("note: paper {line}");
    }
    let plank = parse(&plank_text);
    let paper = parse(&paper_text);
    println!("note: paper records {}, plank records {}", paper.records.len(), plank.records.len());
    for (name, text) in [("paper", &paper_text), ("plank", &plank_text)] {
        for line in text.lines().filter(|l| !l.starts_with('#')).take(5) {
            println!("note: {name} head: {line}");
        }
    }
    println!("note: E draws per record, paper: {:?}", draws_per_record(&paper, 14));
    println!("note: E draws per record, plank: {:?}", draws_per_record(&plank, 14));
    for line in divergences(&paper, &plank, 14) {
        println!("note: DIVERGENCE {line}");
    }
    // The lines of the first divergent entity around it, and Plank's internals there.
    if let Some(first) = first_divergence(&paper, &plank) {
        let mut words = first.split(' ');
        let tick: usize = words.next().and_then(|t| t.strip_prefix('t')).and_then(|t| t.parse().ok()).unwrap_or(0);
        let label = words.next().unwrap_or("").to_owned();
        let mut labels = vec![label.clone(), "#streams".to_owned()];
        for line in divergences(&paper, &plank, 400) {
            let mut w = line.split(' ');
            if w.next() == Some(format!("t{tick}").as_str()) {
                let l = w.next().unwrap_or("").to_owned();
                if !labels.contains(&l) {
                    labels.push(l);
                }
            }
        }
        for label in &labels {
            for t in tick.saturating_sub(2)..=tick + 1 {
                for (name, text) in [("paper", &paper_text), ("plank", &plank_text)] {
                    let key = format!("t{t} {label} ");
                    if let Some(line) = text.lines().find(|l| l.starts_with(&key)) {
                        println!("note: {name} {line}");
                    }
                }
            }
        }
        let _ = plank_pasture_dump(SEED, Some((tick, label.as_str())));
    }
    let first = first_divergence(&paper, &plank);
    println!("note: first divergence: {}", first.as_deref().unwrap_or("NONE: identical"));
    if let Some(first) = first {
        panic!("plank and paper diverge: {first}");
    }
}

/// A `# t<n> E draws:` line of the first ticks (n <= 12), for the report.
fn is_early_draw_line(line: &str) -> bool {
    line.strip_prefix("# t")
        .and_then(|rest| rest.split_once(' '))
        .is_some_and(|(n, rest)| rest.starts_with("E draws") && n.parse::<usize>().is_ok_and(|n| n <= 12))
}

/// Entity-random draws made in each record, from the `#streams` states (LCG steps between two
/// states, searched up to 500), for the first `limit` records.
fn draws_per_record(dump: &Dump, limit: usize) -> Vec<Option<u32>> {
    const MULT: u64 = 0x5_DEEC_E66D;
    const MASK: u64 = (1 << 48) - 1;
    let state = |t: usize| {
        dump.records
            .get(&t)
            .and_then(|r| r.get("#streams"))
            .and_then(|f| f.get("E"))
            .and_then(|v| u64::from_str_radix(v, 16).ok())
    };
    (1..=limit)
        .map(|t| {
            let (mut s, to) = (state(t - 1)?, state(t)?);
            (0..=500_u32).find(|_| {
                if s == to {
                    return true;
                }
                s = (s.wrapping_mul(MULT).wrapping_add(11)) & MASK;
                false
            })
        })
        .collect()
}

fn notes_dir(name: &str) -> PathBuf {
    let dir = staging_dir().join("lockstep").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
#[ignore = "lockstep spike: Docker, four throwaway Paper servers"]
fn two_fresh_servers_same_seed() {
    let dir = notes_dir("two_fresh_servers_same_seed");
    let mut notes = String::new();
    let mut say = |text: String| {
        println!("note: {text}");
        let _ = writeln!(notes, "{text}");
    };
    let result = (|| -> Result<()> {
        let a = parse(&run("a", SEED, Pace::Free, &dir)?);
        let b = parse(&run("b", SEED, Pace::Free, &dir)?);
        let control = parse(&run("control", SEED + 1, Pace::Free, &dir)?);
        for h in &a.header {
            say(format!("A header: {h}"));
        }
        say(format!(
            "A: {} records, {} move the pen's animals; last entities {}",
            a.records.len(),
            moving_records(&a),
            a.records.values().last().map_or(0, |r| r.len() - 1)
        ));
        let ab = first_divergence(&a, &b);
        say(format!(
            "A vs B (fresh servers, same seed, free pace): {}",
            ab.as_deref().unwrap_or("IDENTICAL")
        ));
        let ac = first_divergence(&a, &control);
        say(format!(
            "A vs control (another seed): {}",
            ac.as_deref().unwrap_or("IDENTICAL (the comparison is vacuous!)")
        ));
        // Reported, not asserted: the frozen loop counter. Two stepped runs also say whether
        // stepping is deterministic by itself.
        let mut stepped_dumps = Vec::new();
        for name in ["stepped1", "stepped2"] {
            match run(name, SEED, Pace::Stepped, &dir) {
                Ok(text) => {
                    let d = parse(&text);
                    for h in &d.header {
                        say(format!("{name} header: {h}"));
                    }
                    say(format!(
                        "A vs {name} (same seed, frozen + one tick step): {}",
                        first_divergence(&a, &d).as_deref().unwrap_or("IDENTICAL")
                    ));
                    stepped_dumps.push(d);
                }
                Err(e) => say(format!("{name} run failed: {e:#}")),
            }
        }
        if let [s1, s2] = &stepped_dumps[..] {
            say(format!(
                "stepped1 vs stepped2: {}",
                first_divergence(s1, s2).as_deref().unwrap_or("IDENTICAL")
            ));
        }
        ensure!(moving_records(&a) > 100, "the pen's animals hardly moved");
        ensure!(ac.is_some(), "another seed gave the same dump");
        if let Some(d) = ab {
            bail!("two fresh servers with one seed diverged: {d}");
        }
        Ok(())
    })();
    if let Err(e) = &result {
        say(format!("FAILED: {e:#}"));
    }
    fs::write(dir.join("notes.txt"), &notes).unwrap();
    result.context("see notes.txt").unwrap();
}
