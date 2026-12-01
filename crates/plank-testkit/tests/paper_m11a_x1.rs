//! M11a spike X1: can a test-only plugin make Paper's mob randomness reproducible (decision U4)?
//!
//! The plugin under `docker/paper/seed-plugin/` adds `/plankseed <long> [level]` (reseeds Paper's
//! shared entity random, and with `level` the random of every world) and, in counting mode,
//! `/plankdraws` (the draws from the shared random by caller). It is built inside a JDK 25
//! container (`build.sh`, `docker cp` only) against the runtime cache of the Paper build, then
//! copied into each throwaway Paper's `plugins/`.
//!
//! Every test starts throwaway flat Paper servers (no player: the chunks around the origin are
//! force-loaded, the game is frozen with `tick freeze` and stepped with `tick step 1`, and a
//! step is complete when the game time moved). A cow and a zombie are summoned at fixed
//! positions with the AI on, and after every step their whole in-memory NBT is read with
//! `data get entity`. Traces are compared line by line.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m11a_x1::/)'
//! ```
//!
//! Output: `target/fixture-staging/m11a/x1/<test>/` (`notes.txt`, the traces, `paper.log`).
//!
//! * [`x1_same_seed_fresh_servers`]: the same seed on two fresh servers, and again on the first
//!   one after the mobs are gone; a different seed as a control.
//! * [`x1_entity_only_reseed`]: only the entity random is reseeded (no `level`): does the level
//!   random (spawn-time `finalizeSpawn` draws) break the traces?
//! * [`x1_reseed_midway`]: a reseed after 100 steps on two servers, against a server that is not
//!   reseeded.
//! * [`x1_draw_census`]: counting mode: the draws by caller for each kind of entity and for idle
//!   ticks, and a check that the counting random equals Paper's own.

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

const STEPS: usize = 200;
const SEED: i64 = 20_261_129;
const COW_AT: &str = "4.5 -60 4.5";
const ZOMBIE_AT: &str = "-4.5 -60 -4.5";

// =============================================================================================
// The plugin and the server
// =============================================================================================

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

/// A throwaway flat Paper with the plugin, frozen and cleaned of the animals the flat world
/// starts with. `counting` turns on the plugin's counting mode.
fn start(counting: bool) -> Result<ThrowawayPaper> {
    let mut props = PaperProps::flat(4)
        .with("spawn-protection", "0")
        .with("generate-structures", "false")
        .with("pause-when-empty-seconds", "-1");
    props.simulation_distance = 4;
    let mut extras = ThrowawayExtras::default().file("plugins/PlankSeed.jar", plugin_jar());
    if counting {
        extras = extras.file("plugins/PlankSeed/counting", b"1".to_vec());
    }
    let empty = tempfile::tempdir()?;
    let mut paper = ThrowawayPaper::start_with(&empty.path().join("new"), &props, &extras)?;
    for rule in [
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "gamerule advance_weather false",
        "gamerule advance_time false",
        "gamerule random_tick_speed 0",
        "weather clear 1000000",
        "time set midnight",
        "difficulty normal",
        "forceload add -16 -16 16 16",
    ] {
        println!("`{rule}`: {}", paper.rcon(rule)?.trim());
    }
    paper.rcon("kill @e[type=!minecraft:player]")?;
    paper.freeze()?;
    // The killed animals play their 20-tick death.
    for _ in 0..30 {
        step(&paper)?;
    }
    let answer = paper.rcon("plankseed 1")?;
    ensure!(
        answer.contains("seeded"),
        "the plugin did not load: {answer:?}"
    );
    Ok(paper)
}

fn game_time(paper: &ThrowawayPaper) -> Result<u64> {
    let answer = paper.rcon("time query gametime")?;
    answer
        .rsplit(|c: char| !c.is_ascii_digit())
        .find(|s| !s.is_empty())
        .and_then(|s| s.parse().ok())
        .with_context(|| format!("time query answered {answer:?}"))
}

/// `tick step 1`, returning when the stepped tick has run.
fn step(paper: &ThrowawayPaper) -> Result<()> {
    let before = game_time(paper)?;
    let answer = paper.rcon("tick step 1")?;
    let started = Instant::now();
    while game_time(paper)? <= before {
        ensure!(
            started.elapsed() < Duration::from_secs(10),
            "the step never ran ({answer:?})"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

// =============================================================================================
// Traces
// =============================================================================================

/// The keys read after every step (`data get entity` truncates a whole compound, so each key is
/// asked for on its own).
const KEYS: [&str; 10] = [
    "UUID",
    "Pos",
    "Motion",
    "Rotation",
    "OnGround",
    "Health",
    "Air",
    "FallDistance",
    "Fire",
    "IsBaby",
];

/// The watched keys of the entity tagged `tag` (one line, `Key=value` pairs).
fn nbt(paper: &ThrowawayPaper, tag: &str) -> Result<String> {
    let mut out = String::new();
    for key in KEYS {
        let answer = paper.rcon(&format!("data get entity @e[tag={tag},limit=1] {key}"))?;
        let value = answer
            .split_once("data: ")
            .map_or(answer.as_str(), |(_, v)| v);
        let _ = write!(out, "{key}={} ", value.replace('\n', " ").trim());
    }
    Ok(out)
}

/// The `Pos` and `Rotation` values of a trace line (the first mob), for the notes.
fn pos_rot(line: &str) -> String {
    let find = |key: &str| {
        line.find(key).map_or(String::new(), |i| {
            let rest = &line[i + key.len()..];
            rest[..rest.find(']').map_or(rest.len(), |j| j + 1)].to_owned()
        })
    };
    format!("Pos={} Rotation={}", find("Pos="), find("Rotation="))
}

/// Kills the tagged mobs and steps until their death animation is over.
fn clear(paper: &ThrowawayPaper) -> Result<()> {
    paper.rcon("kill @e[type=!minecraft:player]")?;
    for _ in 0..30 {
        step(paper)?;
    }
    Ok(())
}

/// Reseeds, summons the cow and the zombie, then records the NBT of both after the summon and
/// after each of `steps` steps. `reseeds` are `(step, seed)`: the seed is applied just before
/// that step (1-based). `level` also reseeds the level random.
fn trace(
    paper: &ThrowawayPaper,
    seed: i64,
    steps: usize,
    level: bool,
    reseeds: &[(usize, i64)],
) -> Result<Vec<String>> {
    let suffix = if level { " level" } else { "" };
    paper.rcon(&format!("plankseed {seed}{suffix}"))?;
    paper.rcon(&format!(
        "summon minecraft:cow {COW_AT} {{Tags:[\"x1c\",\"x1\"]}}"
    ))?;
    paper.rcon(&format!(
        "summon minecraft:zombie {ZOMBIE_AT} {{Tags:[\"x1z\",\"x1\"]}}"
    ))?;
    let mut lines = vec![format!(
        "step 0 | cow {} | zombie {}",
        nbt(paper, "x1c")?,
        nbt(paper, "x1z")?
    )];
    let mut late = false;
    for i in 1..=steps {
        for (at, s) in reseeds {
            if *at == i {
                paper.rcon(&format!("plankseed {s}{suffix}"))?;
                // A chicken summoned right after a reseed shows the new stream (UUID, egg timer).
                paper.rcon("summon minecraft:chicken 0.5 -60 8.5 {Tags:[\"x1k\",\"x1\"]}")?;
                late = true;
            }
        }
        step(paper)?;
        let mut line = format!(
            "step {i} | cow {} | zombie {}",
            nbt(paper, "x1c")?,
            nbt(paper, "x1z")?
        );
        if late {
            let _ = write!(line, " | chicken {}", nbt(paper, "x1k")?);
        }
        lines.push(line);
    }
    Ok(lines)
}

/// The first index where the traces differ (or the shorter length), with the two lines.
fn first_diff(a: &[String], b: &[String]) -> Option<(usize, String, String)> {
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i), b.get(i));
        if x != y {
            return Some((
                i,
                x.cloned().unwrap_or_default(),
                y.cloned().unwrap_or_default(),
            ));
        }
    }
    None
}

/// How many steps of the two traces are identical, and where the first difference is.
#[allow(
    clippy::many_single_char_names,
    reason = "two traces read side by side"
)]
fn compare(notes: &mut Notes, what: &str, a: &[String], b: &[String]) -> bool {
    match first_diff(a, b) {
        None => {
            notes.line(&format!("{what}: IDENTICAL over {} records", a.len()));
            true
        }
        Some((i, x, y)) => {
            let same = a.iter().zip(b).filter(|(p, q)| p == q).count();
            notes.line(&format!(
                "{what}: DIFFER, first at record {i}, {same}/{} records equal",
                a.len().max(b.len())
            ));
            notes.line(&format!("  a: {x}"));
            notes.line(&format!("  b: {y}"));
            false
        }
    }
}

struct Notes {
    dir: PathBuf,
    text: String,
}

impl Notes {
    fn new(name: &str) -> Self {
        let dir = staging_dir().join("m11a").join("x1").join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            text: String::new(),
        }
    }

    fn line(&mut self, text: &str) {
        println!("note: {text}");
        let _ = writeln!(self.text, "{text}");
    }

    fn trace(&self, name: &str, lines: &[String]) {
        fs::write(self.dir.join(format!("{name}.txt")), lines.join("\n")).unwrap();
    }

    fn finish(&self, paper: Option<&ThrowawayPaper>) {
        fs::write(self.dir.join("notes.txt"), &self.text).unwrap();
        if let Some(Ok(log)) = paper.map(ThrowawayPaper::log) {
            fs::write(self.dir.join("paper.log"), log).unwrap();
        }
    }
}

/// Runs `body` with notes, always writing them.
fn lab(name: &str, body: impl FnOnce(&mut Notes) -> Result<()>) {
    let mut notes = Notes::new(name);
    let result = body(&mut notes);
    if let Err(e) = &result {
        notes.line(&format!("FAILED: {e:#}"));
    }
    notes.finish(None);
    println!("staged in {}", notes.dir.display());
    result.unwrap();
}

// =============================================================================================
// Tests
// =============================================================================================

#[test]
#[ignore = "M11a spike X1: Docker, throwaway Paper servers"]
fn x1_same_seed_fresh_servers() {
    lab("same_seed", |notes| {
        let a = {
            let p = start(false)?;
            let t = trace(&p, SEED, STEPS, true, &[])?;
            // Again on the same server once everything is gone.
            clear(&p)?;
            let again = trace(&p, SEED, STEPS, true, &[])?;
            notes.trace("a", &t);
            notes.trace("a_again", &again);
            compare(notes, "same server, same seed, second run", &t, &again);
            let control = {
                clear(&p)?;
                trace(&p, SEED + 1, STEPS, true, &[])?
            };
            compare(notes, "control: another seed", &t, &control);
            notes.finish(Some(&p));
            t
        };
        let b = {
            let p = start(false)?;
            trace(&p, SEED, STEPS, true, &[])?
        };
        notes.trace("b", &b);
        let ok = compare(notes, "fresh servers A and B, same seed", &a, &b);
        notes.line(&format!("cow at the end: {}", pos_rot(&a[STEPS])));
        notes.line(&format!("record 0: {}", a[0]));
        ensure!(ok, "traces of the two fresh servers differ");
        Ok(())
    });
}

#[test]
#[ignore = "M11a spike X1: Docker, throwaway Paper servers"]
fn x1_entity_only_reseed() {
    lab("entity_only", |notes| {
        let a = trace(&start(false)?, SEED, STEPS, false, &[])?;
        let b = trace(&start(false)?, SEED, STEPS, false, &[])?;
        notes.trace("a", &a);
        notes.trace("b", &b);
        compare(notes, "entity random only, two fresh servers", &a, &b);
        Ok(())
    });
}

#[test]
#[ignore = "M11a spike X1: Docker, throwaway Paper servers"]
fn x1_reseed_midway() {
    lab("reseed_midway", |notes| {
        let reseed = [(101, SEED + 7)];
        let a = trace(&start(false)?, SEED, STEPS, true, &reseed)?;
        let b = trace(&start(false)?, SEED, STEPS, true, &reseed)?;
        let plain = trace(&start(false)?, SEED, STEPS, true, &[(101, SEED + 8)])?;
        notes.trace("a", &a);
        notes.trace("b", &b);
        notes.trace("no_reseed", &plain);
        compare(notes, "reseed before step 101, two fresh servers", &a, &b);
        compare(
            notes,
            "first 100 records: reseed to S+7 vs reseed to S+8 (equal before)",
            &a[..101],
            &plain[..101],
        );
        compare(
            notes,
            "after the reseed: S+7 vs S+8 (must differ)",
            &a[101..],
            &plain[101..],
        );
        Ok(())
    });
}

/// The `(caller, count)` pairs of a `/plankdraws` report and its total.
fn parse_draws(report: &str) -> (u64, Vec<(String, u64)>) {
    let mut parts = report.split(" | ");
    let total = parts
        .next()
        .and_then(|h| h.trim().strip_prefix("draws="))
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    let rows = parts
        .filter_map(|p| {
            let (who, n) = p.rsplit_once(" x")?;
            Some((who.to_owned(), n.trim().parse().ok()?))
        })
        .collect();
    (total, rows)
}

fn census(notes: &mut Notes, what: &str, report: &str) {
    let (total, rows) = parse_draws(report);
    notes.line(&format!("{what}: {total} draws"));
    for (who, n) in rows.iter().take(14) {
        notes.line(&format!("    {n:>5}  {who}"));
    }
}

#[test]
#[ignore = "M11a spike X1: Docker, throwaway Paper servers"]
fn x1_draw_census() {
    lab("draw_census", |notes| {
        // The reference traces from a server with Paper's own random.
        let plain = trace(&start(false)?, SEED, STEPS, true, &[])?;
        let p = start(true)?;
        let report = |p: &ThrowawayPaper| p.rcon("plankdraws");
        p.rcon("plankdraws on")?;
        // Idle ticks, nothing alive.
        for _ in 0..40 {
            step(&p)?;
        }
        census(notes, "idle, 40 steps, no entities", &report(&p)?);

        // Constructor and spawn draws, one entity at a time.
        p.rcon(&format!("plankseed {SEED} level"))?;
        let _ = report(&p)?;
        p.rcon(&format!(
            "summon minecraft:cow {COW_AT} {{Tags:[\"x1c\",\"x1\"]}}"
        ))?;
        census(notes, "summon cow (no step)", &report(&p)?);
        p.rcon(&format!(
            "summon minecraft:zombie {ZOMBIE_AT} {{Tags:[\"x1z\",\"x1\"]}}"
        ))?;
        census(notes, "summon zombie (no step)", &report(&p)?);

        // 200 steps with both: per-step totals and the aggregate by caller.
        let mut by_caller: BTreeMap<String, u64> = BTreeMap::new();
        let mut per_step = Vec::new();
        let mut counted = vec![format!(
            "step 0 | cow {} | zombie {}",
            nbt(&p, "x1c")?,
            nbt(&p, "x1z")?
        )];
        for i in 1..=STEPS {
            step(&p)?;
            let (total, rows) = parse_draws(&report(&p)?);
            per_step.push(format!("step {i}: {total}"));
            for (who, n) in rows {
                *by_caller.entry(who).or_default() += n;
            }
            counted.push(format!(
                "step {i} | cow {} | zombie {}",
                nbt(&p, "x1c")?,
                nbt(&p, "x1z")?
            ));
        }
        notes.trace("counted", &counted);
        notes.trace("draws_per_step", &per_step);
        notes.line("200 steps of a cow and a zombie, aggregated by caller:");
        let mut rows: Vec<_> = by_caller.into_iter().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.1));
        for (who, n) in rows.iter().take(25) {
            notes.line(&format!("    {n:>6}  {who}"));
        }
        let total: u64 = rows.iter().map(|r| r.1).sum();
        notes.line(&format!("  total {total}"));
        // The counting random must follow Paper's own algorithm.
        compare(
            notes,
            "counting random vs Paper's own random, same seed",
            &plain,
            &counted,
        );

        // Other entities.
        clear(&p)?;
        let _ = report(&p)?;
        for (label, command) in [
            (
                "item",
                "summon minecraft:item 0.5 -59 0.5 {Item:{id:\"minecraft:stone\",count:1}}",
            ),
            (
                "item with an explicit UUID",
                "summon minecraft:item 0.5 -59 0.5 {UUID:[I;1,2,3,4],Item:{id:\"minecraft:stone\",count:1}}",
            ),
            ("armor_stand", "summon minecraft:armor_stand 0.5 -60 0.5"),
            (
                "experience_orb",
                "summon minecraft:experience_orb 0.5 -59 0.5",
            ),
            ("tnt", "summon minecraft:tnt 0.5 -59 0.5 {fuse:80}"),
            (
                "falling_block",
                "summon minecraft:falling_block 0.5 -55 0.5 {BlockState:\"minecraft:sand\",Time:1}",
            ),
            (
                "arrow",
                "summon minecraft:arrow 0.5 -59 0.5 {Motion:[0.0,0.5,0.0]}",
            ),
            (
                "zombie, NBT only (NoAI)",
                "summon minecraft:zombie 0.5 -60 0.5 {NoAI:1b}",
            ),
            ("chicken", "summon minecraft:chicken 0.5 -60 0.5"),
            (
                "cow with Age:-100 (baby)",
                "summon minecraft:cow 0.5 -60 0.5 {Age:-100}",
            ),
        ] {
            p.rcon(command)?;
            census(notes, &format!("summon {label}"), &report(&p)?);
        }
        census(notes, "20 steps with all of them", &{
            for _ in 0..20 {
                step(&p)?;
            }
            report(&p)?
        });

        // Death: the loot, the drops, the experience.
        clear(&p)?;
        let _ = report(&p)?;
        p.rcon(&format!(
            "summon minecraft:zombie {ZOMBIE_AT} {{Tags:[\"x1z\"],NoAI:1b}}"
        ))?;
        let _ = report(&p)?;
        p.rcon("kill @e[tag=x1z]")?;
        census(notes, "kill a zombie (the kill command)", &report(&p)?);
        for _ in 0..25 {
            step(&p)?;
        }
        census(
            notes,
            "25 steps after: death animation, drops, orbs",
            &report(&p)?,
        );
        p.rcon("summon minecraft:cow 0.5 -60 0.5 {Tags:[\"x1c\"],NoAI:1b}")?;
        let _ = report(&p)?;
        p.rcon("damage @e[tag=x1c] 100 minecraft:generic")?;
        for _ in 0..25 {
            step(&p)?;
        }
        census(notes, "damage kill of a cow + 25 steps", &report(&p)?);
        notes.finish(Some(&p));
        if plain.len() != counted.len() {
            bail!("trace lengths differ");
        }
        Ok(())
    });
}
