//! Sharding of the statistical scenarios (`worldlab mobs`, `worldlab spawning`).
//!
//! A scenario of ten runs per server takes hours on one machine. The runs are independent (each
//! starts a fresh server on a fixed world, and nothing in a run depends on its number), so any
//! subset of them can run anywhere: `--server paper|plank|both` and `--run-range START..END`
//! (inclusive) select which `(server, run)` pairs a process executes. Every executed pair writes
//! its raw [`RunMetrics`] to `shard-<server>-<run>.txt` in the output directory, and with
//! `--emit-shards` also prints the file as a `WLSHARD-BEGIN <name>` / `WLSHARD-END` block (gzip,
//! then base64, on one line) so a driver can pick it out of a captured log.
//!
//! `worldlab mobs merge DIR...` and `worldlab spawning merge DIR...` load every shard file found
//! in the directories, refuse a mix (a different kind, scenario, game seconds, view distance or
//! build; a repeated run; a server missing a run), and run the ordinary comparison, so the
//! verdict, `metrics.txt` and the report equal those of an unsharded run over the same runs.
//!
//! The build identity of a shard is the `WORLDLAB_BUILD` environment variable of the process that
//! ran it, else the git tree id of its checkout, else `unknown`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;

use crate::known::KnownDifferences;
use crate::mobs::{RunMetrics, Tolerances, compare_metrics};
use crate::report::{NamedDiff, RunReport, StageInfo};
use crate::settings::DiffOptions;

/// How the game time of a run advances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Pace {
    /// At the server's own tick rate (20 ticks per wall-clock second): the default, and the only
    /// pace in which wall-clock metrics (`perf.tps`) mean anything.
    #[default]
    Realtime,
    /// `/tick sprint`: the server ticks as fast as it can between the snapshots, with the game
    /// frozen while a snapshot is taken. Every measurement is on game ticks.
    Sprint,
}

impl Pace {
    /// The name in shard files and reports.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Sprint => "sprint",
        }
    }

    /// Parses [`label`](Self::label).
    ///
    /// # Errors
    ///
    /// On any other text.
    pub fn parse(text: &str) -> Result<Self> {
        match text {
            "realtime" => Ok(Self::Realtime),
            "sprint" => Ok(Self::Sprint),
            other => bail!("unknown pace `{other}`"),
        }
    }
}

/// Which servers a process runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum ServerSel {
    /// Both, Paper first in each run (the unsharded order).
    #[default]
    Both,
    /// Only Paper.
    Paper,
    /// Only Plank.
    Plank,
}

impl ServerSel {
    /// Whether `label` (`paper` or `plank`) is selected.
    #[must_use]
    pub fn includes(self, label: &str) -> bool {
        match self {
            Self::Both => true,
            Self::Paper => label.eq_ignore_ascii_case("paper"),
            Self::Plank => label.eq_ignore_ascii_case("plank"),
        }
    }
}

/// Which `(server, run)` pairs one process executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// The servers.
    pub server: ServerSel,
    /// The runs, 1-based and inclusive (`None`: all of them).
    pub range: Option<RangeInclusive<u32>>,
    /// Also print every shard as a log block.
    pub emit: bool,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            server: ServerSel::Both,
            range: None,
            emit: false,
        }
    }
}

impl Selection {
    /// The runs to execute out of `total`.
    ///
    /// # Errors
    ///
    /// When the range leaves `1..=total`.
    pub fn runs(&self, total: u32) -> Result<RangeInclusive<u32>> {
        let range = self.range.clone().unwrap_or(1..=total);
        ensure!(
            *range.start() >= 1 && range.start() <= range.end() && *range.end() <= total,
            "--run-range {}..{} is outside 1..={total}",
            range.start(),
            range.end()
        );
        Ok(range)
    }

    /// Whether this process executes every run on both servers (so it compares by itself).
    #[must_use]
    pub fn is_full(&self, total: u32) -> bool {
        self.server == ServerSel::Both
            && self
                .range
                .as_ref()
                .is_none_or(|r| *r.start() == 1 && *r.end() == total)
    }
}

/// Parses `START..END` (inclusive) or a single run number `N`.
///
/// # Errors
///
/// On anything else.
pub fn parse_range(text: &str) -> Result<RangeInclusive<u32>, String> {
    let number = |s: &str| {
        s.trim()
            .parse::<u32>()
            .map_err(|_| format!("`{s}` is not a run number"))
    };
    let (a, b) = if let Some((a, b)) = text.split_once("..") {
        (number(a)?, number(b)?)
    } else {
        let n = number(text)?;
        (n, n)
    };
    if a == 0 || a > b {
        return Err(format!(
            "`{text}` is not a range of runs (1-based, START..END)"
        ));
    }
    Ok(a..=b)
}

/// What a shard file says about where it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    /// `mobs` or `spawning`.
    pub kind: String,
    /// The scenario's name.
    pub name: String,
    /// A fingerprint of the parsed scenario.
    pub scenario: String,
    /// Game seconds per run.
    pub seconds: u32,
    /// View distance (0 when the kind has none).
    pub view_distance: u32,
    /// The build that ran it.
    pub build: String,
    /// How its game time advanced.
    pub pace: Pace,
    /// `paper` or `plank`.
    pub server: String,
    /// The run number, 1-based.
    pub run: u32,
    /// Wall-clock seconds the run took.
    pub wall: f64,
    /// For the stage line.
    pub detail: String,
    /// Replies the server refused.
    pub failures: Vec<String>,
}

/// One run's raw result.
#[derive(Debug, Clone, PartialEq)]
pub struct Shard {
    /// Where it came from.
    pub header: Header,
    /// The metrics.
    pub metrics: RunMetrics,
}

/// A fingerprint of a parsed scenario (its `Debug` form, hashed).
#[must_use]
pub fn fingerprint(parsed: &impl std::fmt::Debug) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{parsed:#?}").as_bytes());
    digest.iter().take(8).fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The build identity of this process: `WORLDLAB_BUILD`, else the tree id of the git checkout
/// it runs in (the same for every job that ships the same files), else `unknown`.
#[must_use]
pub fn build_id() -> String {
    std::env::var("WORLDLAB_BUILD")
        .ok()
        .filter(|b| !b.trim().is_empty())
        .or_else(|| {
            let out = std::process::Command::new("git")
                .args(["rev-parse", "HEAD^{tree}"])
                .output()
                .ok()?;
            let id = String::from_utf8(out.stdout).ok()?.trim().to_owned();
            (out.status.success() && !id.is_empty()).then_some(id)
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

/// The file name of a run's shard.
#[must_use]
pub fn file_name(server: &str, run: u32) -> String {
    format!("shard-{}-{run}.txt", server.to_ascii_lowercase())
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
}

/// The text form of a shard (floats are written so that they read back exactly).
#[must_use]
pub fn encode(shard: &Shard) -> String {
    let h = &shard.header;
    let mut out = String::from("worldlab-shard 1\n");
    let _ = writeln!(out, "kind: {}", h.kind);
    let _ = writeln!(out, "name: {}", one_line(&h.name));
    let _ = writeln!(out, "scenario: {}", h.scenario);
    let _ = writeln!(out, "seconds: {}", h.seconds);
    let _ = writeln!(out, "view_distance: {}", h.view_distance);
    let _ = writeln!(out, "build: {}", one_line(&h.build));
    if h.pace != Pace::Realtime {
        let _ = writeln!(out, "pace: {}", h.pace.label());
    }
    let _ = writeln!(out, "server: {}", h.server);
    let _ = writeln!(out, "run: {}", h.run);
    let _ = writeln!(out, "wall: {:?}", h.wall);
    let _ = writeln!(out, "detail: {}", one_line(&h.detail));
    for f in &h.failures {
        let _ = writeln!(out, "failure: {}", one_line(f));
    }
    out.push_str("---\n");
    let list = |values: &[f64]| {
        values
            .iter()
            .map(|v| format!("{v:?}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    for (name, v) in &shard.metrics.scalars {
        let _ = writeln!(out, "scalar\t{name}\t{v:?}");
    }
    for (name, v) in &shard.metrics.dists {
        let _ = writeln!(out, "dist\t{name}\t{}", list(v));
    }
    for (name, v) in &shard.metrics.heats {
        let _ = writeln!(out, "heat\t{name}\t{}", list(v));
    }
    out
}

fn floats(text: &str) -> Result<Vec<f64>> {
    text.split_whitespace()
        .map(|t| {
            t.parse::<f64>()
                .with_context(|| format!("`{t}` is not a number"))
        })
        .collect()
}

/// Reads a shard back.
///
/// # Errors
///
/// When the text is not a shard file.
pub fn decode(text: &str) -> Result<Shard> {
    let mut lines = text.lines();
    ensure!(
        lines.next() == Some("worldlab-shard 1"),
        "not a world lab shard file"
    );
    let mut fields: BTreeMap<&str, String> = BTreeMap::new();
    let mut failures = Vec::new();
    for line in lines.by_ref() {
        if line == "---" {
            break;
        }
        let (k, v) = line
            .split_once(": ")
            .with_context(|| format!("bad line `{line}`"))?;
        if k == "failure" {
            failures.push(v.to_owned());
        } else {
            fields.insert(k, v.to_owned());
        }
    }
    let get = |k: &str| {
        fields
            .get(k)
            .cloned()
            .with_context(|| format!("no `{k}` in the shard"))
    };
    let header = Header {
        kind: get("kind")?,
        name: get("name")?,
        scenario: get("scenario")?,
        seconds: get("seconds")?.parse()?,
        view_distance: get("view_distance")?.parse()?,
        build: get("build")?,
        pace: fields
            .get("pace")
            .map_or(Ok(Pace::Realtime), |p| Pace::parse(p))?,
        server: get("server")?,
        run: get("run")?.parse()?,
        wall: get("wall")?.parse()?,
        detail: get("detail")?,
        failures,
    };
    let mut metrics = RunMetrics::default();
    for line in lines {
        let mut parts = line.splitn(3, '\t');
        let kind = parts.next().unwrap_or_default();
        let name = parts
            .next()
            .with_context(|| format!("bad metric `{line}`"))?
            .to_owned();
        let rest = parts.next().unwrap_or_default();
        match kind {
            "scalar" => {
                metrics.scalars.insert(name, rest.parse()?);
            }
            "dist" => {
                metrics.dists.insert(name, floats(rest)?);
            }
            "heat" => {
                metrics.heats.insert(name, floats(rest)?);
            }
            other => bail!("unknown metric kind `{other}`"),
        }
    }
    Ok(Shard { header, metrics })
}

/// Writes the shard file into `dir`; with `emit`, also prints it as a log block.
///
/// # Errors
///
/// On I/O errors.
pub fn write(dir: &Path, shard: &Shard, emit: bool) -> Result<PathBuf> {
    let name = file_name(&shard.header.server, shard.header.run);
    let text = encode(shard);
    let path = dir.join(&name);
    std::fs::write(&path, &text).with_context(|| format!("writing {}", path.display()))?;
    if emit {
        println!("{}", block(&name, &text)?);
    }
    Ok(path)
}

/// The log block of a shard file.
///
/// # Errors
///
/// On compression errors.
pub fn block(name: &str, text: &str) -> Result<String> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(text.as_bytes())?;
    let packed = base64::engine::general_purpose::STANDARD.encode(gz.finish()?);
    Ok(format!("WLSHARD-BEGIN {name}\n{packed}\nWLSHARD-END"))
}

/// Reads every `shard-*.txt` of the directories.
///
/// # Errors
///
/// On unreadable or malformed files, or when nothing is found.
pub fn load_dirs(dirs: &[PathBuf]) -> Result<Vec<Shard>> {
    let mut shards = Vec::new();
    for dir in dirs {
        let entries =
            std::fs::read_dir(dir).with_context(|| format!("reading {}", dir.display()))?;
        let mut names: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
                    n.starts_with("shard-") && n.to_ascii_lowercase().ends_with(".txt")
                })
            })
            .collect();
        names.sort();
        for path in names {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            shards.push(decode(&text).with_context(|| format!("in {}", path.display()))?);
        }
    }
    ensure!(
        !shards.is_empty(),
        "no shard files in the given directories"
    );
    Ok(shards)
}

/// The shards of a scenario, checked and sorted by run.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    /// What all the shards share (`server` and `run` are those of the first).
    pub header: Header,
    /// Runs per server.
    pub runs: u32,
    /// Paper's runs, in order.
    pub paper: Vec<Shard>,
    /// Plank's runs, in order.
    pub plank: Vec<Shard>,
}

/// Checks that the shards are one population and sorts them.
///
/// # Errors
///
/// On a mix of kinds, scenarios, game seconds, view distances or builds, on a repeated run, and
/// when Paper and Plank do not both have runs `1..=N`.
pub fn merge(kind: &str, shards: Vec<Shard>) -> Result<Merged> {
    merge_with(kind, shards, false)
}

/// [`merge`], optionally accepting Paper shards of another build than Plank's (`paper_cached`).
///
/// Paper's results do not depend on the Plank checkout, only on the scenario, the game seconds,
/// the view distance and the pace, so a run of Paper made earlier (by another build of Plank) can
/// be paired with fresh Plank runs. The builds must still agree within each server's side.
///
/// # Errors
///
/// As [`merge`].
pub fn merge_with(kind: &str, shards: Vec<Shard>, paper_cached: bool) -> Result<Merged> {
    let first = shards.first().context("no shards")?.header.clone();
    ensure!(
        first.kind == kind,
        "these are `{}` shards, not `{kind}` ones",
        first.kind
    );
    for s in &shards {
        let h = &s.header;
        let at = format!("{} run {}", h.server, h.run);
        ensure!(h.kind == first.kind, "mixed kinds ({at})");
        ensure!(
            h.name == first.name && h.scenario == first.scenario,
            "mixed scenarios: `{}` ({}) and `{}` ({}) at {at}",
            first.name,
            first.scenario,
            h.name,
            h.scenario
        );
        ensure!(
            h.seconds == first.seconds,
            "mixed game seconds: {} and {} at {at}",
            first.seconds,
            h.seconds
        );
        ensure!(
            h.view_distance == first.view_distance,
            "mixed view distances: {} and {} at {at}",
            first.view_distance,
            h.view_distance
        );
        ensure!(
            h.pace == first.pace,
            "mixed paces: `{}` and `{}` at {at}",
            first.pace.label(),
            h.pace.label()
        );
        let same_side = shards
            .iter()
            .find(|o| o.header.server == h.server)
            .map_or(first.build.as_str(), |o| o.header.build.as_str());
        let reference = if paper_cached {
            same_side
        } else {
            first.build.as_str()
        };
        ensure!(
            h.build == reference,
            "mixed builds: `{reference}` and `{}` at {at}",
            h.build
        );
        ensure!(
            h.server == "paper" || h.server == "plank",
            "unknown server `{}`",
            h.server
        );
    }
    let mut sides: [BTreeMap<u32, Shard>; 2] = [BTreeMap::new(), BTreeMap::new()];
    for s in shards {
        let slot = usize::from(s.header.server == "plank");
        let (server, run) = (s.header.server.clone(), s.header.run);
        ensure!(
            sides[slot].insert(run, s).is_none(),
            "{server} run {run} appears twice"
        );
    }
    let runs = u32::try_from(sides[0].len().max(sides[1].len()))?;
    for (slot, server) in ["paper", "plank"].into_iter().enumerate() {
        let have: Vec<u32> = sides[slot].keys().copied().collect();
        ensure!(
            have == (1..=runs).collect::<Vec<_>>(),
            "{server} has runs {have:?}, expected 1..={runs} (is a shard missing?)"
        );
    }
    let [paper, plank] = sides;
    Ok(Merged {
        header: first,
        runs,
        paper: paper.into_values().collect(),
        plank: plank.into_values().collect(),
    })
}

/// The `metrics.txt` of a merged scenario: every run's rendering, in the unsharded order
/// (run by run, Paper then Plank).
#[must_use]
pub fn raw_metrics(merged: &Merged) -> String {
    let mut raw = String::new();
    for (a, b) in merged.paper.iter().zip(&merged.plank) {
        for s in [a, b] {
            raw.push_str(
                &s.metrics
                    .render(&format!("{} run {}", s.header.server, s.header.run)),
            );
        }
    }
    raw
}

/// What `worldlab mobs merge` and `worldlab spawning merge` check the shards against and judge
/// them with.
#[derive(Debug)]
pub struct MergeSpec<'a> {
    /// `mobs` or `spawning`.
    pub kind: &'a str,
    /// The scenario's name.
    pub name: &'a str,
    /// The scenario's fingerprint ([`fingerprint`]).
    pub scenario: &'a str,
    /// The scenario's floors.
    pub tolerances: &'a Tolerances,
    /// Where `metrics.txt` goes.
    pub out: &'a Path,
    /// Paper's shards may come from another build than Plank's (a result cache).
    pub paper_cached: bool,
}

/// Loads the shards of `dirs`, refuses a mix, writes `metrics.txt` and runs the ordinary
/// comparison. Returns the report and the raw metrics.
///
/// # Errors
///
/// On unreadable shards, a mix, missing runs, or shards of another scenario than `spec`'s.
pub fn merge_report(
    spec: &MergeSpec<'_>,
    dirs: &[PathBuf],
    options: &DiffOptions,
    known: &KnownDifferences,
) -> Result<(RunReport, String)> {
    let merged = merge_with(spec.kind, load_dirs(dirs)?, spec.paper_cached)?;
    let h = &merged.header;
    ensure!(
        h.name == spec.name && h.scenario == spec.scenario,
        "the shards are of scenario `{}` ({}), not of the given `{}` ({})",
        h.name,
        h.scenario,
        spec.name,
        spec.scenario
    );
    std::fs::create_dir_all(spec.out)
        .with_context(|| format!("creating {}", spec.out.display()))?;
    let mut report = RunReport::new(format!("World lab: {} ({})", spec.kind, spec.name));
    for (a, b) in merged.paper.iter().zip(&merged.plank) {
        for s in [a, b] {
            let label = &s.header.server;
            report.stages.push(StageInfo {
                name: format!("{label} run {}", s.header.run),
                seconds: s.header.wall,
                ok: true,
                detail: Some(s.header.detail.clone()),
            });
            report.errors.extend(
                s.header
                    .failures
                    .iter()
                    .map(|f| format!("{label} run {}: {f}", s.header.run)),
            );
        }
    }
    let raw = raw_metrics(&merged);
    std::fs::write(spec.out.join("metrics.txt"), &raw).context("writing metrics.txt")?;
    let metrics = |side: &[Shard]| side.iter().map(|s| s.metrics.clone()).collect::<Vec<_>>();
    let (paper, plank) = (metrics(&merged.paper), metrics(&merged.plank));
    let mut diff = compare_metrics(
        spec.kind,
        spec.name,
        h.seconds,
        spec.tolerances,
        merged.runs,
        (&paper, &plank),
        options,
        known,
    );
    if h.pace == Pace::Sprint {
        diff.notes.push(
            "pace: sprint (`/tick sprint`; every measurement is on game ticks; `perf.tps` is not \
             measured)"
                .to_owned(),
        );
    }
    if spec.paper_cached {
        let builds: std::collections::BTreeSet<&str> = merged
            .paper
            .iter()
            .map(|s| s.header.build.as_str())
            .collect();
        diff.notes.push(format!(
            "Paper's runs come from a result cache (build {builds:?}), not from this run"
        ));
    }
    for note in &diff.notes {
        println!("[{}] {note}", spec.kind);
    }
    report.extra.push(NamedDiff {
        name: spec.kind.to_owned(),
        diff,
    });
    Ok((report, raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read as _;

    pub(crate) fn shard(server: &str, run: u32, value: f64) -> Shard {
        let mut metrics = RunMetrics::default();
        metrics.scalars.insert("alive".to_owned(), value + 0.1);
        metrics.scalars.insert("perf.tps".to_owned(), 20.0);
        metrics
            .dists
            .insert("travel".to_owned(), vec![value, value + 1.0, 1.0 / 3.0]);
        metrics.heats.insert("cows".to_owned(), vec![0.25, 0.75]);
        Shard {
            header: Header {
                kind: "mobs".to_owned(),
                name: "t".to_owned(),
                scenario: "abc".to_owned(),
                seconds: 60,
                view_distance: 6,
                build: "b1".to_owned(),
                pace: Pace::Realtime,
                server: server.to_owned(),
                run,
                wall: 1.5,
                detail: "d".to_owned(),
                failures: vec!["x".to_owned()],
            },
            metrics,
        }
    }

    pub(crate) fn full(runs: u32) -> Vec<Shard> {
        (1..=runs)
            .flat_map(|r| {
                [
                    shard("paper", r, f64::from(r)),
                    shard("plank", r, f64::from(r)),
                ]
            })
            .collect()
    }

    #[test]
    fn ranges_parse() {
        assert_eq!(parse_range("3..5"), Ok(3..=5));
        assert_eq!(parse_range("4"), Ok(4..=4));
        assert!(parse_range("0..2").is_err());
        assert!(parse_range("5..2").is_err());
        assert!(parse_range("a").is_err());
        let sel = Selection {
            server: ServerSel::Plank,
            range: Some(2..=3),
            emit: false,
        };
        assert_eq!(sel.runs(10).unwrap(), 2..=3);
        assert!(sel.runs(2).is_err());
        assert!(!sel.is_full(10));
        assert!(Selection::default().is_full(10));
    }

    #[test]
    fn shards_round_trip_exactly() {
        let s = shard("paper", 2, 3.0);
        assert_eq!(decode(&encode(&s)).unwrap(), s);
    }

    #[test]
    fn blocks_carry_the_file() {
        let text = encode(&shard("plank", 1, 1.0));
        let b = block("shard-plank-1.txt", &text).unwrap();
        let lines: Vec<&str> = b.lines().collect();
        assert_eq!(lines.len(), 3);
        let raw = base64::engine::general_purpose::STANDARD
            .decode(lines[1])
            .unwrap();
        let mut back = String::new();
        flate2::read::GzDecoder::new(&raw[..])
            .read_to_string(&mut back)
            .unwrap();
        assert_eq!(back, text);
    }

    #[test]
    fn merge_sorts_and_matches_the_unsharded_order() {
        let mut shuffled = full(4);
        shuffled.reverse();
        let merged = merge("mobs", shuffled).unwrap();
        assert_eq!(merged.runs, 4);
        let runs: Vec<u32> = merged.paper.iter().map(|s| s.header.run).collect();
        assert_eq!(runs, [1, 2, 3, 4]);
        let sequential = merge("mobs", full(4)).unwrap();
        assert_eq!(raw_metrics(&merged), raw_metrics(&sequential));
    }

    #[test]
    fn pace_round_trips_and_must_not_mix() {
        let mut s = shard("paper", 1, 1.0);
        assert!(!encode(&s).contains("pace:"), "real time is the default");
        s.header.pace = Pace::Sprint;
        assert!(encode(&s).contains("pace: sprint"));
        assert_eq!(decode(&encode(&s)).unwrap(), s);
        let mut mixed = full(2);
        mixed[3].header.pace = Pace::Sprint;
        let err = merge("mobs", mixed).unwrap_err().to_string();
        assert!(err.contains("mixed paces"), "{err}");
    }

    #[test]
    fn cached_paper_may_come_from_another_build() {
        let mut shards = full(2);
        for s in &mut shards {
            if s.header.server == "paper" {
                s.header.build = "older".to_owned();
            }
        }
        let err = merge("mobs", shards.clone()).unwrap_err().to_string();
        assert!(err.contains("mixed builds"), "{err}");
        assert!(merge_with("mobs", shards.clone(), true).is_ok());
        // Within one side the builds must still agree.
        shards[0].header.build = "older still".to_owned();
        let err = merge_with("mobs", shards, true).unwrap_err().to_string();
        assert!(err.contains("mixed builds"), "{err}");
    }

    #[test]
    fn merge_refuses_mixes_and_gaps() {
        let bad = |edit: &dyn Fn(&mut Shard)| {
            let mut s = full(2);
            edit(&mut s[3]);
            merge("mobs", s).unwrap_err().to_string()
        };
        assert!(bad(&|s| s.header.scenario = "zzz".to_owned()).contains("mixed scenarios"));
        assert!(bad(&|s| s.header.build = "b2".to_owned()).contains("mixed builds"));
        assert!(bad(&|s| s.header.seconds = 61).contains("mixed game seconds"));
        assert!(bad(&|s| s.header.view_distance = 7).contains("view distances"));
        assert!(bad(&|s| s.header.run = 1).contains("twice"));
        assert!(
            merge("spawning", full(2))
                .unwrap_err()
                .to_string()
                .contains("not `spawning`")
        );
        let mut missing = full(3);
        missing.remove(2);
        assert!(
            merge("mobs", missing)
                .unwrap_err()
                .to_string()
                .contains("missing")
        );
        let only_paper: Vec<Shard> = full(2)
            .into_iter()
            .filter(|s| s.header.server == "paper")
            .collect();
        assert!(merge("mobs", only_paper).is_err());
    }
}
