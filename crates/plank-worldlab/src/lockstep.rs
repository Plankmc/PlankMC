//! `worldlab mobs --scenario S --lockstep [--seed N] [--ticks T]`: the deterministic per-tick
//! differential of ADR 0029 on real servers.
//!
//! One Paper (with the seed plugin) and one Plank (in-process, lockstep test mode,
//! `ServerSettings::lockstep`) run the scenario's setup with no client at all, in the frozen
//! state, then step `T` ticks; each server writes one record per entity per tick, and the two
//! dumps are compared record by record. The run is explicit about everything a client would
//! otherwise decide:
//!
//! 1. `lockstep init`: every activation range 0 (Paper) / no activation check (Plank), before any
//!    entity exists.
//! 2. `tick freeze`, then `lockstep force`: the chunks of a square of radius 2 around the
//!    scenario's first stand are loaded and entity ticking without a player (Paper:
//!    force-loaded; Plank: a ticket asked for every tick). Entities only tick there.
//! 3. The scenario's game rules, weather, time and difficulty, the `fill`/`set` builds and the
//!    `mob` lines (each `summon` preceded by `lockstep seed <seed + k>`, so the randoms each
//!    summon draws from are the same on both servers whatever the summons before drew), then
//!    the `trigger`s. `at` lines are not run.
//! 4. `lockstep begin <seed> <T>`: the entity, level and random-tick randoms restart from the
//!    seed and record 0 is taken; then `tick step T`.
//!
//! Output (`--out`): `lockstep/paper.txt`, `lockstep/plank.txt` and `lockstep/report.md` with the
//! first divergence (tick, entity, field) and the records around it. `--server paper|plank` runs
//! one side only (one unit for a shard); when the other side's dump is already in the output
//! folder the comparison runs too. `--compare-only` compares two dumps already there.
//!
//! `--against <dump>` needs no Paper: Plank's dump (of this run, or the one already in `--out`
//! with `--compare-only`) is compared with another Plank dump, for example the last good
//! build's. That comparison is strict: every field counts, the UUIDs included, and both dumps
//! must hold all `T + 1` records.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use plank_testkit::fixtures::target_dir;
use plank_testkit::paper::RuntimeCache;
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup};

use crate::entities::{KILL, RULES, refused, side_label};
use crate::mobs::MobScenario;
use crate::shard::ServerSel;

/// Chunks around the first stand's chunk that are forced, per axis.
const FORCE_RADIUS: i32 = 2;
/// The default seed.
pub const DEFAULT_SEED: i64 = 20_261_212;
/// The default number of ticks.
pub const DEFAULT_TICKS: u32 = 1200;
/// How long the chunks may take to become entity ticking.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
/// How long the stepped run may take.
const RUN_TIMEOUT: Duration = Duration::from_secs(600);

/// What `worldlab mobs --lockstep` was asked.
#[derive(Debug, Clone)]
pub struct LockstepOptions {
    /// The scenario.
    pub scenario: MobScenario,
    /// The seed of the randoms.
    pub seed: i64,
    /// Ticks recorded after the setup.
    pub ticks: u32,
    /// The output folder (`lockstep/` is created inside).
    pub out: PathBuf,
    /// Which servers run.
    pub servers: ServerSel,
    /// Only compare the two dumps already in the folder.
    pub compare_only: bool,
    /// Compare Plank's dump with this Plank dump instead of with Paper's.
    pub against: Option<PathBuf>,
    /// Debugging aid: the seed plugin counts the level and entity randoms' draws by caller,
    /// printed after the run.
    pub count_draws: bool,
}

/// The seed plugin's jar, built once per process (a JDK container).
fn plugin_jar() -> Result<&'static [u8]> {
    static JAR: OnceLock<Vec<u8>> = OnceLock::new();
    if let Some(jar) = JAR.get() {
        return Ok(jar);
    }
    let cache = RuntimeCache::ensure()?;
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docker/paper/seed-plugin/build.sh");
    let out = target_dir().join("plank-seed-plugin");
    let _ = std::fs::remove_dir_all(&out);
    let status = Command::new("bash")
        .arg(&script)
        .arg(&cache.dir)
        .arg(&out)
        .status()
        .context("running the seed plugin build")?;
    ensure!(status.success(), "building the seed plugin failed");
    let jar = std::fs::read(out.join("PlankSeed.jar")).context("reading PlankSeed.jar")?;
    Ok(JAR.get_or_init(|| jar))
}

fn start(kind: Kind, view_distance: u8) -> Result<TickServer> {
    let mut setup = TickSetup::default()
        .with_distances(view_distance, view_distance)
        .with_operators(&[])
        .with_paper_property("pause-when-empty-seconds", "-1");
    match kind {
        Kind::Paper => {
            setup
                .paper_files
                .push(("plugins/PlankSeed.jar".to_owned(), plugin_jar()?.to_vec()));
        }
        Kind::Plank => setup.lockstep = true,
    }
    TickServer::start(kind, &setup)
}

/// The command and its refusal check.
fn send(rcon: &mut plank_testkit::rcon::Rcon, label: &str, command: &str) -> Result<String> {
    let reply = rcon.command(command)?;
    ensure!(
        !refused(&reply) && !reply.starts_with("error"),
        "`{command}` on {label} answered `{}`",
        reply.trim()
    );
    Ok(reply)
}

/// One side: the setup, the stepped run and the dump text.
#[allow(
    clippy::too_many_lines,
    reason = "the setup and the stepped run share one server session"
)]
fn run_side(kind: Kind, options: &LockstepOptions) -> Result<String> {
    let scenario = &options.scenario;
    let label = side_label(kind);
    let server = start(kind, 6)?;
    let mut rcon = server.connect()?;
    let name = "run";
    send(&mut rcon, label, "lockstep init")?;
    send(&mut rcon, label, "tick freeze")?;
    let anchor = scenario.anchor_chunk();
    send(
        &mut rcon,
        label,
        &format!(
            "lockstep force {} {} {} {}",
            anchor.x - FORCE_RADIUS,
            anchor.z - FORCE_RADIUS,
            anchor.x + FORCE_RADIUS,
            anchor.z + FORCE_RADIUS
        ),
    )?;
    let started = Instant::now();
    loop {
        let status = rcon.command("lockstep status")?;
        let status = status.trim();
        let ready = match status
            .strip_prefix("forced ")
            .and_then(|s| s.split_once('/'))
        {
            Some((ready, total)) => ready == total,
            None => status == "idle",
        };
        if ready {
            break;
        }
        ensure!(
            started.elapsed() < READY_TIMEOUT,
            "the forced chunks never became entity ticking on {label}: `{status}`"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    for command in RULES
        .iter()
        .map(|r| (*r).to_owned())
        .chain(scenario.settings_commands())
        .chain(std::iter::once(KILL.to_owned()))
    {
        send(&mut rcon, label, &command)?;
    }
    for build in &scenario.builds {
        let command = build.command();
        let reply = send(&mut rcon, label, &command)?;
        ensure!(
            reply.contains("Changed the block") || reply.contains("Successfully filled"),
            "`{command}` on {label} answered `{}`",
            reply.trim()
        );
    }
    let mut k = 0_i64;
    for (g, group) in scenario.mobs.iter().enumerate() {
        for index in 0..group.count {
            k += 1;
            send(
                &mut rcon,
                label,
                &format!("lockstep seed {}", options.seed + k),
            )?;
            let command = group.summon(g, index);
            let reply = send(&mut rcon, label, &command)?;
            ensure!(
                reply.to_ascii_lowercase().contains("summoned"),
                "`{command}` on {label} answered `{}`",
                reply.trim()
            );
        }
    }
    for trigger in &scenario.triggers {
        send(&mut rcon, label, trigger)?;
    }
    let begin = match kind {
        Kind::Paper => format!(
            "lockstep begin {} {} {name} setup{}",
            options.seed,
            options.ticks,
            // Debugging aid: the plugin counts the level random's draws by caller.
            if options.count_draws { " count" } else { "" }
        ),
        Kind::Plank => format!("lockstep begin {} {} {name}", options.seed, options.ticks),
    };
    let reply = send(&mut rcon, label, &begin)?;
    ensure!(
        reply.contains("begun"),
        "`{begin}` on {label} answered `{}`",
        reply.trim()
    );
    send(&mut rcon, label, &format!("tick step {}", options.ticks))?;
    let started = Instant::now();
    loop {
        let status = rcon.command("lockstep status")?;
        if status.contains("done") {
            break;
        }
        ensure!(
            started.elapsed() < RUN_TIMEOUT,
            "the stepped run never finished on {label}: `{}`",
            status.trim()
        );
        std::thread::sleep(Duration::from_millis(300));
    }
    let text = server.lockstep_dump(name)?;
    drop(rcon);
    server.stop().map(drop).ok();
    Ok(text)
}

/// Runs what `options` asks and writes the folder; returns whether the dumps are identical (or
/// only one side ran).
///
/// # Errors
///
/// A refused command, a timeout or an unreadable file.
pub fn run(options: &LockstepOptions) -> Result<bool> {
    let dir = std::path::absolute(&options.out)?.join("lockstep");
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    options.scenario.check(6)?;
    ensure!(
        options.against.is_none() || options.compare_only || options.servers == ServerSel::Plank,
        "--against compares two Plank dumps: add --server plank or --compare-only"
    );
    if !options.compare_only {
        for kind in [Kind::Paper, Kind::Plank] {
            let label = side_label(kind);
            if !options.servers.includes(label) {
                continue;
            }
            println!(
                "[lockstep] {}: {label}, seed {}, {} ticks",
                options.scenario.name, options.seed, options.ticks
            );
            let text =
                run_side(kind, options).with_context(|| format!("lockstep run on {label}"))?;
            if options.count_draws {
                for line in text
                    .lines()
                    .filter(|l| l.starts_with("# L draws") || l.contains(" E draws"))
                {
                    println!("{line}");
                }
            }
            std::fs::write(dir.join(format!("{label}.txt")), text)?;
        }
    }
    if let Some(base) = &options.against {
        let read = |path: &Path| {
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
        };
        let report = compare_builds(
            &read(base)?,
            &read(&dir.join("plank.txt"))?,
            &options.scenario.name,
            options.seed,
            options.ticks,
        )?;
        std::fs::write(dir.join("report.md"), &report.text)?;
        println!("{}", report.text);
        return Ok(report.identical);
    }
    let (paper, plank) = (dir.join("paper.txt"), dir.join("plank.txt"));
    if !(paper.is_file() && plank.is_file()) {
        println!(
            "[lockstep] one side only: dump written to {}",
            dir.display()
        );
        return Ok(true);
    }
    let report = compare(
        &std::fs::read_to_string(&paper)?,
        &std::fs::read_to_string(&plank)?,
        &options.scenario.name,
        options.seed,
        options.ticks,
    );
    std::fs::write(dir.join("report.md"), &report.text)?;
    println!("{}", report.text);
    Ok(report.identical)
}

// =============================================================================================
// The diff
// =============================================================================================

/// The fields compared: all but those the two servers cannot share (the UUIDs come from a
/// random the setup drew before the reseed).
const SKIPPED: [&str; 1] = ["uuid"];

#[derive(Default)]
struct Dump {
    /// Per record, per label (`#streams` included): the `key=value` pairs.
    records: BTreeMap<usize, BTreeMap<String, BTreeMap<String, String>>>,
}

fn parse(text: &str, skipped: &[&str]) -> Dump {
    let mut dump = Dump::default();
    for line in text.lines() {
        if line.starts_with('#') {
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
        if label != "#streams"
            && let Some(kind) = parts.next()
        {
            fields.insert("type".to_owned(), kind.to_owned());
        }
        for part in parts {
            if let Some((k, v)) = part.split_once('=')
                && !skipped.contains(&k)
            {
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

fn differing(
    left: Option<&BTreeMap<String, String>>,
    right: Option<&BTreeMap<String, String>>,
    sides: [&str; 2],
) -> Vec<String> {
    match (left, right) {
        (Some(x), Some(y)) => x
            .keys()
            .chain(y.keys())
            .filter(|key| x.get(*key) != y.get(*key))
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect(),
        (Some(_), None) => vec![format!("only in {}", sides[0])],
        (None, Some(_)) => vec![format!("only in {}", sides[1])],
        (None, None) => Vec::new(),
    }
}

fn line(fields: Option<&BTreeMap<String, String>>) -> String {
    fields.map_or_else(
        || "(absent)".to_owned(),
        |f| {
            f.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        },
    )
}

/// The differing fields of each label of one record.
type Found = Vec<(String, Vec<String>)>;

/// The outcome of a comparison.
pub struct Comparison {
    /// Whether every record is identical.
    pub identical: bool,
    /// The markdown report.
    pub text: String,
}

/// Compares two dumps (Paper's, Plank's).
#[must_use]
pub fn compare(paper: &str, plank: &str, name: &str, seed: i64, ticks: u32) -> Comparison {
    let dumps = (parse(paper, &SKIPPED), parse(plank, &SKIPPED));
    compare_dumps(&dumps.0, &dumps.1, ["paper", "plank"], name, seed, ticks)
}

/// Compares the dumps of two Plank builds, every field included.
///
/// # Errors
///
/// A dump without all `ticks + 1` records or without entities: it would prove nothing.
pub fn compare_builds(
    base: &str,
    candidate: &str,
    name: &str,
    seed: i64,
    ticks: u32,
) -> Result<Comparison> {
    let sides = ["base", "candidate"];
    let dumps = [parse(base, &[]), parse(candidate, &[])];
    for (dump, side) in dumps.iter().zip(sides) {
        let records = dump.records.len();
        ensure!(
            u32::try_from(records).is_ok_and(|n| n == ticks.saturating_add(1)),
            "the {side} dump holds {records} records, not {ticks} + 1"
        );
        ensure!(
            dump.records.get(&0).is_some_and(|r| r.len() > 1),
            "the {side} dump holds no entity at record 0"
        );
    }
    Ok(compare_dumps(
        &dumps[0], &dumps[1], sides, name, seed, ticks,
    ))
}

fn compare_dumps(
    a: &Dump,
    b: &Dump,
    sides: [&str; 2],
    name: &str,
    seed: i64,
    ticks: u32,
) -> Comparison {
    let [left_side, right_side] = sides;
    let mut text = format!(
        "# Lockstep: {name}\n\nseed {seed}, {ticks} ticks; records: {left_side} {}, {right_side} {}.\n\n",
        a.records.len(),
        b.records.len()
    );
    let mut first: Option<(usize, Found)> = None;
    let mut bad_records = 0_usize;
    for (tick, left) in &a.records {
        let Some(right) = b.records.get(tick) else {
            first.get_or_insert((
                *tick,
                vec![(
                    "(record)".to_owned(),
                    vec![format!("missing in {right_side}")],
                )],
            ));
            bad_records += 1;
            continue;
        };
        let mut labels: Vec<&String> = left.keys().chain(right.keys()).collect();
        labels.sort_by_key(|l| (l.as_str() == "#streams", l.len(), l.as_str()));
        labels.dedup();
        let mut found = Vec::new();
        for label in labels {
            let keys = differing(left.get(label), right.get(label), sides);
            if !keys.is_empty() {
                found.push((label.clone(), keys));
            }
        }
        if !found.is_empty() {
            bad_records += 1;
            first.get_or_insert((*tick, found));
        }
    }
    let identical = first.is_none() && a.records.len() == b.records.len();
    let entities = a.records.get(&0).map_or(0, |r| r.len().saturating_sub(1));
    let moving = a
        .records
        .values()
        .filter(|record| {
            record.iter().any(|(label, fields)| {
                label != "#streams" && a.records.get(&0).and_then(|r| r.get(label)) != Some(fields)
            })
        })
        .count();
    let _ = writeln!(
        text,
        "{entities} entities at record 0; {moving} of {} records differ from record 0 on {left_side} (the scenario moves).\n",
        a.records.len()
    );
    if identical {
        let _ = writeln!(text, "**Identical**: every field of every record matches.");
        return Comparison { identical, text };
    }
    let Some((tick, found)) = first else {
        let _ = writeln!(text, "**Different record counts.**");
        return Comparison { identical, text };
    };
    let _ = writeln!(
        text,
        "**First divergence at t{tick}**; {bad_records} records differ.\n"
    );
    for (label, keys) in &found {
        let _ = writeln!(text, "* `{label}`: {}", keys.join(", "));
    }
    let _ = writeln!(text, "\n## Records around t{tick}\n");
    for (label, _) in found.iter().take(6) {
        let _ = writeln!(text, "### {label}\n\n```text");
        for t in tick.saturating_sub(3)..=tick + 3 {
            let _ = writeln!(
                text,
                "t{t} {left_side} {}",
                line(a.records.get(&t).and_then(|r| r.get(label)))
            );
            let _ = writeln!(
                text,
                "t{t} {right_side} {}",
                line(b.records.get(&t).and_then(|r| r.get(label)))
            );
        }
        let _ = writeln!(text, "```\n");
    }
    Comparison { identical, text }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_dumps_and_the_first_divergence() {
        let one = "t0 #streams E=1 L=2 n=1\nt0 E1 cow uuid=a pos=1,2,3\nt1 #streams E=1 L=2 n=1\nt1 E1 cow uuid=a pos=1,2,3\n";
        let other_uuid = one.replace("uuid=a", "uuid=b");
        assert!(compare(one, &other_uuid, "x", 1, 1).identical);
        let moved = one.replace("t1 E1 cow uuid=a pos=1,2,3", "t1 E1 cow uuid=a pos=1,2,4");
        let result = compare(one, &moved, "x", 1, 1);
        assert!(!result.identical);
        assert!(
            result.text.contains("First divergence at t1"),
            "{}",
            result.text
        );
        assert!(result.text.contains("`E1`: pos"), "{}", result.text);
    }

    #[test]
    fn two_builds_are_compared_strictly() {
        let one = "t0 #streams E=1 L=2 n=1\nt0 E1 cow uuid=a pos=1,2,3\nt1 #streams E=1 L=2 n=1\nt1 E1 cow uuid=a pos=1,2,3\n";
        assert!(compare_builds(one, one, "x", 1, 1).unwrap().identical);
        // A UUID is a draw of the entity random: between two builds it must match too.
        let other_uuid = one.replace("uuid=a", "uuid=b");
        let result = compare_builds(one, &other_uuid, "x", 1, 1).unwrap();
        assert!(!result.identical);
        assert!(result.text.contains("`E1`: uuid"), "{}", result.text);
        assert!(result.text.contains("t0 candidate "), "{}", result.text);
        let other_stream = one.replace("t1 #streams E=1", "t1 #streams E=3");
        assert!(
            !compare_builds(one, &other_stream, "x", 1, 1)
                .unwrap()
                .identical
        );
        // Dumps that cannot prove anything are refused.
        assert!(compare_builds("", "", "x", 1, 1).is_err());
        assert!(compare_builds(one, one, "x", 1, 2).is_err());
        let empty = "t0 #streams E=1 L=2 n=0\nt1 #streams E=1 L=2 n=0\n";
        assert!(compare_builds(empty, empty, "x", 1, 1).is_err());
    }
}
