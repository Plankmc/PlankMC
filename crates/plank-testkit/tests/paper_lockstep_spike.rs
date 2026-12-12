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
    let mut paper = start()?;
    if matches!(pace, Pace::Stepped) {
        paper.freeze()?;
    }
    let answer = paper.rcon(&format!("lockstep begin {seed} {TICKS} {name}"))?;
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
