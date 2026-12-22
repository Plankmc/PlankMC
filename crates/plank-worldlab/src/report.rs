//! Reports: `report.md`, `report.json` and `report.html` for every command.
//!
//! * **JSON:** [`RunReport`] serialized with serde (the machine-readable truth).
//! * **Markdown:** a summary table (one row per comparison: chunks compared, only-left,
//!   only-right, verdict), then per comparison a table of categories (token, count, chunks
//!   affected, `known`/`FAIL`, reason) and the examples (chunk, block, section, left, right).
//! * **HTML:** one self-contained page (inline CSS, light and dark): the same content and a
//!   chunk map per comparison (grid of chunks coloured equal / known / different / missing,
//!   from [`DiffReport::chunk_map`]).
//!
//! **Owner: WP-B.** Types are shared (run and net fill them).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::diff::{Category, CategoryDiff, DiffReport, Example, Verdict};
use crate::model::{ChunkCoord, SourceInfo};
use crate::settings::{LevelType, WorldSpec};
use crate::stats::StatsReport;

/// Facts about the Paper container that produced a world or served a comparison.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PaperRunInfo {
    /// Container name (`plank-worldlab-<n>`).
    pub container: String,
    /// Docker image.
    pub image: String,
    /// Paper version as reported by the server (`version` over RCON), if known.
    pub paper_version: Option<String>,
    /// Pregeneration strategy actually used (`chunky`, `forceload`, `chunky+forceload`).
    pub pregen: Option<String>,
    /// Chunks requested.
    pub chunks_requested: usize,
    /// Chunks FULL on disk after pregeneration.
    pub chunks_full: usize,
    /// Where the world was copied to.
    pub world_dir: Option<PathBuf>,
    /// Other facts (ports, timings, env).
    pub details: BTreeMap<String, String>,
}

/// One step of a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StageInfo {
    /// `paper-start`, `paper-gen`, `plank-gen`, `compare-disk`, `paper-ready`, `compare-net`.
    pub name: String,
    /// Wall time.
    pub seconds: f64,
    /// Whether it succeeded.
    pub ok: bool,
    /// Error or summary.
    pub detail: Option<String>,
}

/// Everything a command found. Commands fill only their parts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunReport {
    /// Title.
    pub title: String,
    /// Creation time (RFC 3339, UTC).
    pub created: String,
    /// What was generated.
    pub spec: Option<WorldSpec>,
    /// The Paper side.
    pub paper: Option<PaperRunInfo>,
    /// The Plank side.
    pub plank: Option<SourceInfo>,
    /// Disk comparison.
    pub disk: Option<DiffReport>,
    /// Network comparison.
    pub net: Option<DiffReport>,
    /// The statistical comparison of a noise world (`level-type=normal`), which replaces the
    /// exact block-level categories of the disk comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<StatsReport>,
    /// Further comparisons of a command (e.g. the light edits script's border view), each
    /// with a short name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra: Vec<NamedDiff>,
    /// Steps with timings.
    pub stages: Vec<StageInfo>,
    /// Stage failures (a failed stage does not stop the others).
    pub errors: Vec<String>,
}

impl RunReport {
    /// An empty report created now.
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            created: crate::util::now_rfc3339(),
            spec: None,
            paper: None,
            plank: None,
            disk: None,
            net: None,
            stats: None,
            extra: Vec::new(),
            stages: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Whether the run must fail: a stage error, an unknown difference anywhere, or a
    /// comparison that ran but compared nothing (`NOT_COMPARED`).
    pub fn has_failures(&self) -> bool {
        !self.errors.is_empty()
            || self
                .comparisons()
                .into_iter()
                .any(|(_, d)| matches!(d.verdict(), Verdict::Different | Verdict::NotCompared))
            || self
                .stats
                .as_ref()
                .is_some_and(|s| matches!(s.verdict(), Verdict::Different | Verdict::NotCompared))
    }

    /// The chunk comparisons that ran, with their short names (`disk`, `net`, then the
    /// extra ones).
    fn comparisons(&self) -> Vec<(&str, &DiffReport)> {
        [("disk", &self.disk), ("net", &self.net)]
            .into_iter()
            .filter_map(|(name, d)| d.as_ref().map(|d| (name, d)))
            .chain(self.extra.iter().map(|e| (e.name.as_str(), &e.diff)))
            .collect()
    }
}

/// A comparison of [`RunReport::extra`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedDiff {
    /// Short name (`border`, ...), shown like `disk` and `net`.
    pub name: String,
    /// The comparison.
    pub diff: DiffReport,
}

/// Paths of the written report files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportPaths {
    /// `report.md`.
    pub markdown: PathBuf,
    /// `report.json`.
    pub json: PathBuf,
    /// `report.html`.
    pub html: PathBuf,
}

/// Writes `report.md`, `report.json` and `report.html` into `dir` (created if needed).
pub fn write_report(report: &RunReport, dir: &Path) -> Result<ReportPaths> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let paths = ReportPaths {
        markdown: dir.join("report.md"),
        json: dir.join("report.json"),
        html: dir.join("report.html"),
    };
    let json = serde_json::to_string_pretty(report).context("serializing the report")?;
    std::fs::write(&paths.json, json + "\n")
        .with_context(|| format!("writing {}", paths.json.display()))?;
    std::fs::write(&paths.markdown, render_markdown(report))
        .with_context(|| format!("writing {}", paths.markdown.display()))?;
    std::fs::write(&paths.html, render_html(report))
        .with_context(|| format!("writing {}", paths.html.display()))?;
    Ok(paths)
}

// ---------------------------------------------------------------------------------------------
// Shared text helpers
// ---------------------------------------------------------------------------------------------

/// One line describing what was generated.
fn spec_line(spec: &WorldSpec) -> String {
    let level = match spec.level_type {
        LevelType::Flat => "flat",
        LevelType::Normal => "normal",
        LevelType::Amplified => "amplified",
        LevelType::LargeBiomes => "large_biomes",
        LevelType::SingleBiome => "single_biome",
        LevelType::Debug => "debug",
        LevelType::FlatAll => "flat_all",
    };
    let mut line = format!(
        "{level}, seed {}, chunks within {} of {} ({} chunks), structures {}",
        spec.seed,
        spec.radius,
        spec.center,
        spec.chunk_count(),
        if spec.structures { "on" } else { "off" }
    );
    if let Some(settings) = &spec.generator_settings {
        let _ = write!(line, ", generator-settings {settings}");
    }
    line
}

/// `Paper` from `paper`.
fn title_case(label: &str) -> String {
    let mut chars = label.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn block_text(block: Option<[i32; 3]>) -> String {
    block.map_or_else(String::new, |[x, y, z]| format!("{x}, {y}, {z}"))
}

fn option_text<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(String::new, |v| v.to_string())
}

fn status_text(category: &CategoryDiff) -> &'static str {
    if category.known.is_some() {
        "known"
    } else {
        "FAIL"
    }
}

fn reason_text(category: &CategoryDiff) -> String {
    category.known.as_ref().map_or_else(String::new, |k| {
        if k.status.is_empty() {
            k.reason.clone()
        } else {
            format!("{} ({})", k.reason, k.status)
        }
    })
}

// ---------------------------------------------------------------------------------------------
// Markdown
// ---------------------------------------------------------------------------------------------

/// Text for a Markdown table cell.
fn md(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
}

/// A Markdown code span for a table cell (plain text if it contains a backtick).
fn md_code(text: &str) -> String {
    if text.is_empty() {
        String::new()
    } else if text.contains('`') {
        md(text)
    } else {
        format!("`{}`", text.replace('|', "\\|").replace(['\n', '\r'], " "))
    }
}

fn md_row(out: &mut String, cells: &[String]) {
    out.push('|');
    for cell in cells {
        out.push(' ');
        out.push_str(cell);
        out.push_str(" |");
    }
    out.push('\n');
}

fn md_header(out: &mut String, headers: &[&str]) {
    md_row(
        out,
        &headers.iter().map(|h| (*h).to_owned()).collect::<Vec<_>>(),
    );
    out.push('|');
    for _ in headers {
        out.push_str("---|");
    }
    out.push('\n');
}

/// The Markdown report.
pub fn render_markdown(report: &RunReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# {}\n", report.title);
    let _ = writeln!(out, "- Created: {}", report.created);
    if let Some(spec) = &report.spec {
        let _ = writeln!(out, "- World: {}", spec_line(spec));
    }
    if let Some(paper) = &report.paper {
        let _ = writeln!(out, "- Paper: {}", paper_line(paper));
    }
    if let Some(plank) = &report.plank {
        let _ = writeln!(out, "- Plank: {}", source_line(plank));
    }
    out.push('\n');

    out.push_str("## Summary\n\n");
    let comparisons = report.comparisons();
    if comparisons.is_empty() {
        out.push_str("No comparison ran.\n\n");
    } else {
        md_header(
            &mut out,
            &[
                "Comparison",
                "Chunks compared",
                "Only left",
                "Only right",
                "Verdict",
            ],
        );
        for (_, diff) in &comparisons {
            md_row(
                &mut out,
                &[
                    md(&diff.title),
                    diff.chunks_compared.to_string(),
                    format!("{} ({})", diff.only_left.len(), md(&diff.left_label)),
                    format!("{} ({})", diff.only_right.len(), md(&diff.right_label)),
                    format!("**{}**", diff.verdict().token()),
                ],
            );
        }
        out.push('\n');
    }

    if !report.stages.is_empty() {
        out.push_str("## Stages\n\n");
        md_header(&mut out, &["Stage", "Seconds", "Result", "Detail"]);
        for stage in &report.stages {
            md_row(
                &mut out,
                &[
                    md(&stage.name),
                    format!("{:.1}", stage.seconds),
                    if stage.ok { "ok" } else { "FAILED" }.to_owned(),
                    md(stage.detail.as_deref().unwrap_or_default()),
                ],
            );
        }
        out.push('\n');
    }

    if !report.errors.is_empty() {
        out.push_str("## Errors\n\n");
        for error in &report.errors {
            let _ = writeln!(out, "- {}", error.replace('\n', " "));
        }
        out.push('\n');
    }

    for (_, diff) in &comparisons {
        markdown_diff(&mut out, diff);
    }
    if let Some(stats) = &report.stats {
        markdown_stats(&mut out, stats);
    }
    out
}

/// Number of groups listed besides the failing ones.
const STATS_ROWS: usize = 40;

#[allow(clippy::too_many_lines)] // one table after another
fn markdown_stats(out: &mut String, stats: &StatsReport) {
    let _ = writeln!(out, "## {}\n", md(&stats.title));
    let _ = writeln!(
        out,
        "Verdict: **{}**. {} chunks FULL on both sides ({} left, {} right).\n",
        stats.verdict().token(),
        stats.chunks,
        md(&stats.left_label),
        md(&stats.right_label)
    );
    let t = &stats.tolerance;
    let _ = writeln!(
        out,
        "Tolerance: area total within `{} * m + {} * sqrt(m)`, per-chunk mean absolute \
         difference within `{} * c + {} * sqrt(c)` (`m` the mean total, `c` the mean per chunk), \
         groups under {} blocks not judged; heightmap means within {} and chunk means within {} \
         blocks, at least {:.0} % of the columns equal. Ratios are the statistic over its limit \
         (1.0 = at the limit).\n",
        t.rel,
        t.z,
        t.chunk_rel,
        t.chunk_z,
        t.min_total,
        t.height_mean,
        t.height_chunk_mad,
        t.height_agreement * 100.0
    );
    let _ = writeln!(out, "{}\n", md(&stats.summary_line()));
    for note in &stats.notes {
        let _ = writeln!(out, "- {}", md(note));
    }
    if !stats.notes.is_empty() {
        out.push('\n');
    }
    md_header(
        out,
        &[
            "Heightmap",
            "Mean left",
            "Mean right",
            "Chunk mean diff",
            "Equal columns",
            "Result",
        ],
    );
    for row in &stats.heightmaps {
        md_row(
            out,
            &[
                md_code(&row.heightmap),
                format!("{:.2}", row.left_mean),
                format!("{:.2}", row.right_mean),
                format!("{:.2}", row.chunk_mad),
                format!("{:.1} %", row.agreement * 100.0),
                if row.ok { "ok" } else { "**OUT**" }.to_owned(),
            ],
        );
    }
    out.push('\n');
    md_header(
        out,
        &[
            "Group",
            "Left",
            "Right",
            "Area ratio",
            "Chunk diff",
            "Chunk ratio",
            "Result",
        ],
    );
    let mut listed = 0;
    for row in &stats.groups {
        if row.ok() && (listed >= STATS_ROWS || !row.judged) {
            continue;
        }
        if row.ok() {
            listed += 1;
        }
        md_row(
            out,
            &[
                md_code(&row.group),
                row.left.to_string(),
                row.right.to_string(),
                format!("{:.2}", row.total_ratio),
                format!("{:.1}", row.chunk_mad),
                format!("{:.2}", row.chunk_ratio),
                if row.ok() { "ok" } else { "**OUT**" }.to_owned(),
            ],
        );
    }
    let unjudged = stats.groups.iter().filter(|g| !g.judged).count();
    let _ = writeln!(
        out,
        "\n{} groups are not listed: {} have too few blocks to be judged, the rest are within \
         tolerance below the top {STATS_ROWS}.\n",
        stats
            .groups
            .len()
            .saturating_sub(listed + stats.failing().count()),
        unjudged
    );
}

fn paper_line(paper: &PaperRunInfo) -> String {
    let mut line = format!("container `{}`, image `{}`", paper.container, paper.image);
    if let Some(version) = &paper.paper_version {
        let _ = write!(line, ", {version}");
    }
    if let Some(pregen) = &paper.pregen {
        let _ = write!(line, ", pregeneration {pregen}");
    }
    if paper.chunks_requested > 0 {
        let _ = write!(
            line,
            ", {} of {} chunks full",
            paper.chunks_full, paper.chunks_requested
        );
    }
    if let Some(dir) = &paper.world_dir {
        let _ = write!(line, ", world `{}`", dir.display());
    }
    line
}

fn source_line(source: &SourceInfo) -> String {
    let mut line = format!("`{}` ({})", source.label, source.kind.name());
    for (key, value) in &source.details {
        let _ = write!(line, ", {key} {value}");
    }
    line
}

fn markdown_diff(out: &mut String, diff: &DiffReport) {
    let (left, right) = (title_case(&diff.left_label), title_case(&diff.right_label));
    let _ = writeln!(out, "## {}\n", diff.title);
    let compared: Vec<&str> = diff.compared.iter().map(|c| c.token()).collect();
    let _ = writeln!(
        out,
        "Verdict: **{}**. {} chunks compared; left = {left}, right = {right}.\n\nCompared: {}.\n",
        diff.verdict().token(),
        diff.chunks_compared,
        compared.join(", ")
    );
    if diff.categories.is_empty() {
        out.push_str("No differences.\n\n");
    } else {
        md_header(
            out,
            &["Category", "Count", "Unit", "Chunks", "Status", "Reason"],
        );
        for category in &diff.categories {
            md_row(
                out,
                &[
                    md_code(category.category.token()),
                    category.count.to_string(),
                    category.category.unit().to_owned(),
                    category.chunks_affected.to_string(),
                    status_text(category).to_owned(),
                    md(&reason_text(category)),
                ],
            );
        }
        out.push('\n');
        for category in &diff.categories {
            let _ = writeln!(
                out,
                "### `{}`: first {} of {}\n",
                category.category.token(),
                category.examples.len(),
                category.count
            );
            md_header(out, &["Chunk", "Block", "Section", &left, &right, "Note"]);
            for example in &category.examples {
                md_row(out, &example_cells(example).map(|c| c.markdown()));
            }
            out.push('\n');
        }
    }
    if !diff.notes.is_empty() {
        out.push_str("Notes:\n\n");
        for note in &diff.notes {
            let _ = writeln!(out, "- {}", note.replace('\n', " "));
        }
        out.push('\n');
    }
}

/// A table cell that is shown as code or as plain text.
enum Cell {
    Text(String),
    Code(String),
}

impl Cell {
    fn markdown(&self) -> String {
        match self {
            Self::Text(t) => md(t),
            Self::Code(c) => md_code(c),
        }
    }

    fn html(&self) -> String {
        match self {
            Self::Text(t) => esc(t),
            Self::Code(c) if c.is_empty() => String::new(),
            Self::Code(c) => format!("<code>{}</code>", esc(c)),
        }
    }
}

fn example_cells(example: &Example) -> [Cell; 6] {
    [
        Cell::Text(example.chunk.to_string()),
        Cell::Text(block_text(example.block)),
        Cell::Text(option_text(example.section)),
        Cell::Code(example.left.clone()),
        Cell::Code(example.right.clone()),
        Cell::Text(example.note.clone().unwrap_or_default()),
    ]
}

// ---------------------------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------------------------

/// HTML-escapes text (also safe inside double-quoted attributes).
fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Chunk maps larger than this many cells are left out of the page.
const MAX_MAP_CELLS: usize = 40_000;

const STYLE: &str = r#"
:root {
  color-scheme: light dark;
  --bg: #f7f7f5; --surface: #ffffff; --fg: #1d2125; --muted: #5b646e; --border: #d8dce1;
  --head: #eff1f3; --code: #eceff2; --link: #0a5fc2;
  --equal: #2f9e5d; --known: #d99a1b; --diff: #d0453a; --oneside: #8e98a3; --empty: transparent;
  --badge-fg: #ffffff; --known-fg: #1d2125;
}
@media (prefers-color-scheme: dark) {
  :root:not([data-theme="light"]) {
    --bg: #15171a; --surface: #1c1f23; --fg: #e5e8eb; --muted: #9aa4ae; --border: #30363d;
    --head: #23272c; --code: #2a3036; --link: #6db3ff;
    --equal: #3fb571; --known: #e4ae3e; --diff: #ee6157; --oneside: #6f7983;
    --badge-fg: #101214; --known-fg: #101214;
  }
}
:root[data-theme="dark"] {
  --bg: #15171a; --surface: #1c1f23; --fg: #e5e8eb; --muted: #9aa4ae; --border: #30363d;
  --head: #23272c; --code: #2a3036; --link: #6db3ff;
  --equal: #3fb571; --known: #e4ae3e; --diff: #ee6157; --oneside: #6f7983;
  --badge-fg: #101214; --known-fg: #101214;
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--bg); color: var(--fg);
  font: 15px/1.5 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; }
main { max-width: 1120px; margin: 0 auto; padding: 24px 16px 48px; }
h1 { font-size: 1.55rem; margin: 0 0 .75rem; line-height: 1.25; }
h2 { font-size: 1.2rem; margin: 2.25rem 0 .75rem; padding-bottom: .3rem;
  border-bottom: 1px solid var(--border); }
h3 { font-size: 1.02rem; margin: 1.5rem 0 .5rem; }
p { margin: .5rem 0; }
a { color: var(--link); }
code { font-family: ui-monospace, SFMono-Regular, Consolas, "Liberation Mono", monospace;
  font-size: .84em; background: var(--code); padding: 1px 5px; border-radius: 4px; }
dl.meta { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 2px 14px;
  margin: 0 0 1rem; }
dl.meta dt { color: var(--muted); }
dl.meta dd { margin: 0; overflow-wrap: anywhere; }
.scroll { overflow-x: auto; background: var(--surface); border: 1px solid var(--border);
  border-radius: 8px; margin: .5rem 0 1rem; }
table { border-collapse: collapse; width: 100%; font-size: .88rem; }
th, td { text-align: left; padding: 6px 10px; border-bottom: 1px solid var(--border);
  white-space: nowrap; vertical-align: top; }
tr:last-child td { border-bottom: 0; }
th { background: var(--head); font-weight: 600; }
td.num, th.num { text-align: right; font-variant-numeric: tabular-nums; }
td.wrap { white-space: normal; min-width: 18ch; }
.badge { display: inline-block; padding: 1px 9px; border-radius: 999px; font-size: .78rem;
  font-weight: 700; letter-spacing: .02em; color: var(--badge-fg); background: var(--oneside); }
.badge.equal { background: var(--equal); }
.badge.known_only { background: var(--known); color: var(--known-fg); }
.badge.different { background: var(--diff); }
.muted { color: var(--muted); }
ul.notes { padding-left: 1.2rem; margin: .5rem 0 1rem; }
ul.notes li { overflow-wrap: anywhere; }
.map-wrap { overflow-x: auto; margin: .5rem 0 .25rem; }
.map { display: grid; gap: 1px; width: 100%; max-width: calc(var(--cols) * 14px); }
.map > div { aspect-ratio: 1; border-radius: 1px; min-width: 2px; background: var(--empty); }
.map > .eq { background: var(--equal); }
.map > .kn { background: var(--known); }
.map > .df { background: var(--diff); }
.map > .os { background: var(--oneside); }
.legend { display: flex; flex-wrap: wrap; gap: 4px 14px; font-size: .82rem; color: var(--muted);
  margin-bottom: 1rem; }
.legend span::before { content: ""; display: inline-block; width: 10px; height: 10px;
  border-radius: 2px; margin-right: 5px; vertical-align: -1px; background: var(--c); }
.legend span.axis::before { content: none; }
"#;

/// The HTML report.
pub fn render_html(report: &RunReport) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{}</title>\n<style>{STYLE}</style>\n</head>\n<body>\n<main>\n",
        esc(&report.title)
    );
    let _ = writeln!(out, "<h1>{}</h1>", esc(&report.title));
    out.push_str("<dl class=\"meta\">\n");
    let mut meta = |key: &str, value: &str| {
        let _ = writeln!(out, "<dt>{}</dt><dd>{}</dd>", esc(key), esc(value));
    };
    meta("Created", &report.created);
    if let Some(spec) = &report.spec {
        meta("World", &spec_line(spec));
    }
    if let Some(paper) = &report.paper {
        meta("Paper", &paper_line(paper).replace('`', ""));
    }
    if let Some(plank) = &report.plank {
        meta("Plank", &source_line(plank).replace('`', ""));
    }
    out.push_str("</dl>\n");

    html_summary(&mut out, report);
    html_stages(&mut out, report);
    if !report.errors.is_empty() {
        out.push_str("<h2>Errors</h2>\n<ul class=\"notes\">\n");
        for error in &report.errors {
            let _ = writeln!(out, "<li>{}</li>", esc(error));
        }
        out.push_str("</ul>\n");
    }
    for (_, diff) in report.comparisons() {
        html_diff(&mut out, diff);
    }
    if let Some(stats) = &report.stats {
        html_stats(&mut out, stats);
    }
    out.push_str("</main>\n</body>\n</html>\n");
    out
}

fn html_stats(out: &mut String, stats: &StatsReport) {
    let _ = writeln!(out, "<h2>{}</h2>", esc(&stats.title));
    let _ = writeln!(
        out,
        "<p>{} {} chunks FULL on both sides.</p>",
        badge(stats.verdict()),
        stats.chunks
    );
    let _ = writeln!(out, "<p>{}</p>", esc(&stats.summary_line()));
    html_notes(out, &stats.notes);
    let numeric = [1, 2, 3, 4];
    html_table_start(
        out,
        &[
            "Heightmap",
            "Mean left",
            "Mean right",
            "Chunk mean diff",
            "Equal columns",
            "Result",
        ],
        &numeric,
    );
    for row in &stats.heightmaps {
        html_row(
            out,
            &[
                esc(&row.heightmap),
                format!("{:.2}", row.left_mean),
                format!("{:.2}", row.right_mean),
                format!("{:.2}", row.chunk_mad),
                format!("{:.1} %", row.agreement * 100.0),
                if row.ok { "ok" } else { "OUT" }.to_owned(),
            ],
            &numeric,
            &[],
        );
    }
    html_table_end(out);
    let numeric = [1, 2, 3, 4, 5];
    html_table_start(
        out,
        &[
            "Group",
            "Left",
            "Right",
            "Area ratio",
            "Chunk diff",
            "Chunk ratio",
            "Result",
        ],
        &numeric,
    );
    let mut listed = 0;
    for row in &stats.groups {
        if row.ok() && (listed >= STATS_ROWS || !row.judged) {
            continue;
        }
        if row.ok() {
            listed += 1;
        }
        html_row(
            out,
            &[
                esc(&row.group),
                row.left.to_string(),
                row.right.to_string(),
                format!("{:.2}", row.total_ratio),
                format!("{:.1}", row.chunk_mad),
                format!("{:.2}", row.chunk_ratio),
                if row.ok() { "ok" } else { "OUT" }.to_owned(),
            ],
            &numeric,
            &[],
        );
    }
    html_table_end(out);
}

fn badge(verdict: Verdict) -> String {
    let class = match verdict {
        Verdict::Equal => "equal",
        Verdict::KnownOnly => "known_only",
        Verdict::Different => "different",
        Verdict::NotCompared => "not_compared",
    };
    format!("<span class=\"badge {class}\">{}</span>", verdict.token())
}

/// Opens a scrollable table with a header row; `numeric` marks right-aligned columns.
fn html_table_start(out: &mut String, headers: &[&str], numeric: &[usize]) {
    out.push_str("<div class=\"scroll\"><table>\n<thead><tr>");
    for (i, header) in headers.iter().enumerate() {
        if numeric.contains(&i) {
            let _ = write!(out, "<th class=\"num\">{}</th>", esc(header));
        } else {
            let _ = write!(out, "<th>{}</th>", esc(header));
        }
    }
    out.push_str("</tr></thead>\n<tbody>\n");
}

/// One row of already-escaped cells.
fn html_row(out: &mut String, cells: &[String], numeric: &[usize], wrap: &[usize]) {
    out.push_str("<tr>");
    for (i, cell) in cells.iter().enumerate() {
        let class = if numeric.contains(&i) {
            " class=\"num\""
        } else if wrap.contains(&i) {
            " class=\"wrap\""
        } else {
            ""
        };
        let _ = write!(out, "<td{class}>{cell}</td>");
    }
    out.push_str("</tr>\n");
}

fn html_table_end(out: &mut String) {
    out.push_str("</tbody></table></div>\n");
}

fn html_notes(out: &mut String, notes: &[String]) {
    if notes.is_empty() {
        return;
    }
    out.push_str("<ul class=\"notes\">\n");
    for note in notes {
        let _ = writeln!(out, "<li>{}</li>", esc(note));
    }
    out.push_str("</ul>\n");
}

fn html_summary(out: &mut String, report: &RunReport) {
    out.push_str("<h2>Summary</h2>\n");
    let comparisons = report.comparisons();
    if comparisons.is_empty() {
        out.push_str("<p class=\"muted\">No comparison ran.</p>\n");
        return;
    }
    let numeric = [1, 2, 3];
    html_table_start(
        out,
        &[
            "Comparison",
            "Chunks compared",
            "Only left",
            "Only right",
            "Verdict",
        ],
        &numeric,
    );
    for (_, diff) in &comparisons {
        html_row(
            out,
            &[
                esc(&diff.title),
                diff.chunks_compared.to_string(),
                format!("{} {}", diff.only_left.len(), esc(&diff.left_label)),
                format!("{} {}", diff.only_right.len(), esc(&diff.right_label)),
                badge(diff.verdict()),
            ],
            &numeric,
            &[],
        );
    }
    html_table_end(out);
}

fn html_stages(out: &mut String, report: &RunReport) {
    if report.stages.is_empty() {
        return;
    }
    out.push_str("<h2>Stages</h2>\n");
    html_table_start(out, &["Stage", "Seconds", "Result", "Detail"], &[1]);
    for stage in &report.stages {
        html_row(
            out,
            &[
                esc(&stage.name),
                format!("{:.1}", stage.seconds),
                if stage.ok { "ok" } else { "FAILED" }.to_owned(),
                esc(stage.detail.as_deref().unwrap_or_default()),
            ],
            &[1],
            &[3],
        );
    }
    html_table_end(out);
}

fn html_diff(out: &mut String, diff: &DiffReport) {
    let (left, right) = (title_case(&diff.left_label), title_case(&diff.right_label));
    let _ = writeln!(out, "<h2>{}</h2>", esc(&diff.title));
    let _ = writeln!(
        out,
        "<p>{} {} chunks compared; left = {}, right = {}.</p>",
        badge(diff.verdict()),
        diff.chunks_compared,
        esc(&left),
        esc(&right)
    );
    let compared: Vec<String> = diff
        .compared
        .iter()
        .map(|c| format!("<code>{}</code>", esc(c.token())))
        .collect();
    let _ = writeln!(
        out,
        "<p class=\"muted\">Compared: {}.</p>",
        compared.join(" ")
    );
    html_chunk_map(out, diff);
    if diff.categories.is_empty() {
        out.push_str("<p>No differences.</p>\n");
    } else {
        let numeric = [1, 3];
        html_table_start(
            out,
            &["Category", "Count", "Unit", "Chunks", "Status", "Reason"],
            &numeric,
        );
        for category in &diff.categories {
            html_row(
                out,
                &[
                    format!("<code>{}</code>", esc(category.category.token())),
                    category.count.to_string(),
                    esc(category.category.unit()),
                    category.chunks_affected.to_string(),
                    esc(status_text(category)),
                    esc(&reason_text(category)),
                ],
                &numeric,
                &[5],
            );
        }
        html_table_end(out);
        for category in &diff.categories {
            let _ = writeln!(
                out,
                "<h3><code>{}</code>: first {} of {}</h3>",
                esc(category.category.token()),
                category.examples.len(),
                category.count
            );
            if category.examples.is_empty() {
                continue;
            }
            html_table_start(
                out,
                &["Chunk", "Block", "Section", &left, &right, "Note"],
                &[],
            );
            for example in &category.examples {
                html_row(out, &example_cells(example).map(|c| c.html()), &[], &[5]);
            }
            html_table_end(out);
        }
    }
    html_notes(out, &diff.notes);
}

/// The CSS class of a chunk in the map.
fn map_class(diff: &DiffReport, categories: &[Category]) -> &'static str {
    if categories.is_empty() {
        "eq"
    } else if categories
        .iter()
        .any(|c| matches!(c, Category::OnlyLeft | Category::OnlyRight))
    {
        "os"
    } else if categories
        .iter()
        .all(|&c| diff.category(c).is_some_and(|d| d.known.is_some()))
    {
        "kn"
    } else {
        "df"
    }
}

fn html_chunk_map(out: &mut String, diff: &DiffReport) {
    let cells: BTreeMap<ChunkCoord, &Vec<Category>> = diff
        .chunk_map
        .iter()
        .map(|(pos, cats)| (*pos, cats))
        .collect();
    let (Some(min_x), Some(max_x), Some(min_z), Some(max_z)) = (
        cells.keys().map(|p| p.x).min(),
        cells.keys().map(|p| p.x).max(),
        cells.keys().map(|p| p.z).min(),
        cells.keys().map(|p| p.z).max(),
    ) else {
        return;
    };
    let width = usize::try_from(i64::from(max_x) - i64::from(min_x) + 1).unwrap_or(usize::MAX);
    let height = usize::try_from(i64::from(max_z) - i64::from(min_z) + 1).unwrap_or(usize::MAX);
    if width.saturating_mul(height) > MAX_MAP_CELLS {
        let _ = writeln!(
            out,
            "<p class=\"muted\">Chunk map left out: {width} × {height} chunks.</p>"
        );
        return;
    }
    let _ = writeln!(
        out,
        "<div class=\"map-wrap\"><div class=\"map\" role=\"img\" aria-label=\"Chunk map, x from \
         {min_x} to {max_x} left to right, z from {min_z} to {max_z} top to bottom\" \
         style=\"--cols:{width};grid-template-columns:repeat({width},minmax(2px,1fr))\">"
    );
    for z in min_z..=max_z {
        for x in min_x..=max_x {
            let pos = ChunkCoord::new(x, z);
            match cells.get(&pos) {
                None => out.push_str("<div></div>"),
                Some(categories) => {
                    let what = if categories.is_empty() {
                        "equal".to_owned()
                    } else {
                        categories
                            .iter()
                            .map(|c| c.token())
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    let _ = write!(
                        out,
                        "<div class=\"{}\" title=\"{}\"></div>",
                        map_class(diff, categories),
                        esc(&format!("{pos}: {what}"))
                    );
                }
            }
        }
        out.push('\n');
    }
    out.push_str("</div></div>\n");
    let _ = writeln!(
        out,
        "<div class=\"legend\"><span style=\"--c:var(--equal)\">equal</span>\
         <span style=\"--c:var(--known)\">known differences only</span>\
         <span style=\"--c:var(--diff)\">different</span>\
         <span style=\"--c:var(--oneside)\">full on one side only</span>\
         <span class=\"axis\">x {min_x}..{max_x} left to right, z {min_z}..{max_z} top to bottom (north up)</span></div>"
    );
}

// ---------------------------------------------------------------------------------------------
// Terminal
// ---------------------------------------------------------------------------------------------

/// A few lines for the terminal: verdict per comparison, the first examples of every
/// difference, and the report location.
pub fn render_summary(report: &RunReport) -> String {
    let mut lines = Vec::new();
    for (name, diff) in report.comparisons() {
        let mut line = format!(
            "{name}: {}  {} chunks",
            diff.verdict().token(),
            diff.chunks_compared
        );
        for category in &diff.categories {
            let _ = write!(line, "; {} {}", category.category.token(), category.count);
            if category.known.is_some() {
                line.push_str(" (known)");
            }
        }
        lines.push(line);
        for category in &diff.categories {
            if category.examples.is_empty() {
                continue;
            }
            lines.push(format!(
                "  {}: {} differences, first {}:",
                category.category.token(),
                category.count,
                category.examples.len()
            ));
            for example in &category.examples {
                lines.push(format!("    {}", example_line(example)));
            }
        }
    }
    if let Some(stats) = &report.stats {
        lines.push(format!("stats: {}", stats.summary_line()));
        for line in stats.detail_lines() {
            lines.push(format!("  {line}"));
        }
    }
    if !report.errors.is_empty() {
        lines.push(format!(
            "errors: {} (first: {})",
            report.errors.len(),
            report.errors[0].replace('\n', " ")
        ));
    }
    if lines.is_empty() {
        lines.push("no comparison ran".to_owned());
    }
    lines.join("\n")
}

/// One example in the terminal: position, Paper value, Plank value (and the note).
fn example_line(example: &Example) -> String {
    let mut at = format!("chunk {}", example.chunk);
    match example.block {
        Some([x, y, z]) => {
            let _ = write!(at, " at {x}, {y}, {z}");
        }
        None => {
            if let Some(section) = example.section {
                let _ = write!(at, " section {section}");
            }
        }
    }
    let mut line = format!("{at}: Paper {} / Plank {}", example.left, example.right);
    if let Some(note) = &example.note {
        let _ = write!(line, " ({note})");
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diff::Scope;
    use crate::known::KnownDifferences;
    use crate::settings::DiffOptions;

    fn diff_report(scope: Scope) -> DiffReport {
        let mut accumulator = crate::diff::DiffAccumulator::new(5);
        accumulator.add_only_left(ChunkCoord::new(-1, 0));
        accumulator.add_only_right(ChunkCoord::new(2, 1));
        let known = KnownDifferences::parse(
            "## World lab\n| Scope | Category | Reason | Status |\n|---|---|---|---|\n\
             | net | `chunk.only_left` | loader <differs> | M3 |\n",
        );
        let mut report = accumulator.finish(
            scope,
            "Network: Paper vs Plank <packets>",
            "paper",
            "plank",
            &DiffOptions::default(),
            &known,
        );
        report.chunks_compared = 3;
        report.chunk_map.push((ChunkCoord::new(0, 0), Vec::new()));
        report
            .chunk_map
            .push((ChunkCoord::new(1, 0), vec![Category::BlockState]));
        report.categories.push(CategoryDiff {
            category: Category::BlockState,
            count: 2,
            chunks_affected: 1,
            known: None,
            examples: vec![Example {
                chunk: ChunkCoord::new(1, 0),
                block: Some([17, -61, 3]),
                section: Some(-4),
                left: "minecraft:grass_block[snowy=false]".to_owned(),
                right: "minecraft:stone|odd".to_owned(),
                note: Some("<b>note</b>".to_owned()),
            }],
        });
        report.notes.push("paper: 4 full chunks".to_owned());
        report
    }

    fn full_report() -> RunReport {
        let mut report = RunReport::new("World lab: run");
        report.spec = Some(WorldSpec {
            version: "26.3".to_owned(),
            level_type: LevelType::Flat,
            seed: 1_234_567_890,
            generator_settings: None,
            structures: false,
            center: ChunkCoord::new(0, 0),
            radius: 8,
        });
        report.paper = Some(PaperRunInfo {
            container: "plank-worldlab-1".to_owned(),
            image: "itzg/minecraft-server:java25".to_owned(),
            paper_version: Some("26.3-251".to_owned()),
            pregen: Some("chunky".to_owned()),
            chunks_requested: 289,
            chunks_full: 289,
            ..PaperRunInfo::default()
        });
        report.disk = Some(DiffReport {
            title: "Disk: Paper world vs Plank".to_owned(),
            scope: Scope::Disk,
            categories: Vec::new(),
            only_left: Vec::new(),
            only_right: Vec::new(),
            chunk_map: vec![(ChunkCoord::new(0, 0), Vec::new())],
            ..diff_report(Scope::Disk)
        });
        report.net = Some(diff_report(Scope::Net));
        report.stages.push(StageInfo {
            name: "paper-gen".to_owned(),
            seconds: 93.25,
            ok: true,
            detail: None,
        });
        report.errors.push("compare-net: <boom>".to_owned());
        report
    }

    #[test]
    fn markdown_has_every_section() {
        let md = render_markdown(&full_report());
        assert!(md.starts_with("# World lab: run\n"));
        assert!(
            md.contains("- World: flat, seed 1234567890, chunks within 8 of (0, 0) (289 chunks)")
        );
        assert!(md.contains("container `plank-worldlab-1`"));
        assert!(
            md.contains("| Disk: Paper world vs Plank | 3 | 0 (paper) | 0 (plank) | **EQUAL** |")
        );
        assert!(md.contains("**DIFFERENT** |"));
        assert!(
            md.contains("| paper-gen | 93.2 | ok |  |")
                || md.contains("| paper-gen | 93.3 | ok |  |")
        );
        assert!(md.contains("- compare-net: <boom>"));
        assert!(
            md.contains("| `chunk.only_left` | 1 | chunk | 1 | known | loader <differs> (M3) |")
        );
        assert!(md.contains("| `blocks.state` | 2 | block | 1 | FAIL |  |"));
        assert!(md.contains("| Chunk | Block | Section | Paper | Plank | Note |"));
        assert!(md.contains("| (1, 0) | 17, -61, 3 | -4 | `minecraft:grass_block[snowy=false]` | `minecraft:stone\\|odd` |"));
        assert!(md.contains("- paper: 4 full chunks"));
        assert!(md.contains("No differences."));
    }

    #[test]
    fn html_is_escaped_and_self_contained() {
        let html = render_html(&full_report());
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<meta name=\"viewport\""));
        assert!(html.contains("prefers-color-scheme: dark"));
        assert!(!html.contains("<boom>"));
        assert!(html.contains("compare-net: &lt;boom&gt;"));
        assert!(html.contains("&lt;b&gt;note&lt;/b&gt;"));
        assert!(html.contains("Network: Paper vs Plank &lt;packets&gt;"));
        assert!(!html.contains("http://") && !html.contains("https://"));
        assert!(html.contains("class=\"badge equal\""));
        assert!(html.contains("class=\"badge different\""));
        // Chunk map of the network comparison: x -1..2, z 0..1 (4 × 2 cells).
        assert!(html.contains("--cols:4;"));
        assert!(html.contains("<div class=\"os\" title=\"(-1, 0): chunk.only_left\"></div>"));
        assert!(html.contains("<div class=\"df\" title=\"(1, 0): blocks.state\"></div>"));
        assert!(html.contains("<div class=\"eq\" title=\"(0, 0): equal\"></div>"));
        let net_map = html.split("--cols:4;").nth(1).unwrap();
        let net_map = &net_map[..net_map.find("</div></div>").unwrap()];
        assert_eq!(net_map.matches("<div").count(), 8);
    }

    #[test]
    fn map_classes() {
        let mut report = diff_report(Scope::Net);
        assert_eq!(map_class(&report, &[]), "eq");
        assert_eq!(map_class(&report, &[Category::OnlyLeft]), "os");
        assert_eq!(map_class(&report, &[Category::BlockState]), "df");
        report.categories[2].known = report.categories[0].known.clone();
        assert_eq!(map_class(&report, &[Category::BlockState]), "kn");
    }

    #[test]
    fn summary_lines() {
        let summary = render_summary(&full_report());
        let lines: Vec<&str> = summary.lines().collect();
        assert_eq!(lines[0], "disk: EQUAL  3 chunks");
        assert_eq!(
            lines[1],
            "net: DIFFERENT  3 chunks; chunk.only_left 1 (known); chunk.only_right 1; blocks.state 2"
        );
        // The first examples of every kind follow their summary line: position, Paper, Plank.
        assert_eq!(lines[2], "  chunk.only_left: 1 differences, first 1:");
        assert_eq!(lines[3], "    chunk (-1, 0): Paper full / Plank -");
        assert_eq!(lines[4], "  chunk.only_right: 1 differences, first 1:");
        assert_eq!(lines[5], "    chunk (2, 1): Paper - / Plank full");
        assert_eq!(lines[6], "  blocks.state: 2 differences, first 1:");
        assert_eq!(
            lines[7],
            "    chunk (1, 0) at 17, -61, 3: Paper minecraft:grass_block[snowy=false] / \
             Plank minecraft:stone|odd (<b>note</b>)"
        );
        assert_eq!(lines[8], "errors: 1 (first: compare-net: <boom>)");
        assert_eq!(
            render_summary(&RunReport::new("empty")),
            "no comparison ran"
        );
        assert!(render_markdown(&RunReport::new("empty")).contains("No comparison ran."));
    }

    #[test]
    fn summary_examples_without_a_block_show_the_section() {
        let mut report = RunReport::new("test");
        report.disk = Some(DiffReport {
            categories: vec![CategoryDiff {
                category: Category::SkyLightState,
                count: 3,
                chunks_affected: 1,
                known: None,
                examples: vec![Example {
                    chunk: ChunkCoord::new(0, 0),
                    block: None,
                    section: Some(4),
                    left: "data".to_owned(),
                    right: "null".to_owned(),
                    note: None,
                }],
            }],
            ..diff_report(Scope::Disk)
        });
        assert!(render_summary(&report).contains(
            "\n  light.sky.state: 3 differences, first 1:\n    chunk (0, 0) section 4: Paper data / Plank null"
        ));
    }

    #[test]
    fn writes_three_files() {
        let dir =
            std::env::temp_dir().join(format!("plank-worldlab-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let report = full_report();
        let paths = write_report(&report, &dir).unwrap();
        assert_eq!(paths.html, dir.join("report.html"));
        let json = std::fs::read_to_string(&paths.json).unwrap();
        assert_eq!(serde_json::from_str::<RunReport>(&json).unwrap(), report);
        assert!(
            std::fs::read_to_string(&paths.markdown)
                .unwrap()
                .contains("## Summary")
        );
        assert!(
            std::fs::read_to_string(&paths.html)
                .unwrap()
                .contains("</html>")
        );
        assert!(report.has_failures());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn small_helpers() {
        assert_eq!(title_case("paper"), "Paper");
        assert_eq!(title_case(""), "");
        assert_eq!(md("a|b\nc"), "a\\|b c");
        assert_eq!(md_code("x`y"), "x`y");
        assert_eq!(
            esc("<a href=\"x\">'&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&#39;&amp;&#39;&lt;/a&gt;"
        );
    }

    /// A comparison that ran but compared nothing fails the run.
    #[test]
    fn not_compared_fails_the_run() {
        let mut report = RunReport::new("test");
        assert!(!report.has_failures());
        let empty = DiffReport {
            categories: Vec::new(),
            only_left: Vec::new(),
            only_right: Vec::new(),
            chunk_map: Vec::new(),
            chunks_compared: 0,
            ..diff_report(Scope::Disk)
        };
        assert_eq!(empty.verdict(), Verdict::NotCompared);
        report.disk = Some(empty);
        assert!(report.has_failures());
    }

    /// Extra comparisons (the light edits script) are rendered and judged like `disk`/`net`.
    #[test]
    fn extra_comparisons_count() {
        let mut report = RunReport::new("edits");
        let mut diff = diff_report(Scope::Net);
        diff.title = "Border view".to_owned();
        assert_eq!(diff.verdict(), Verdict::Different);
        report.extra.push(NamedDiff {
            name: "border".to_owned(),
            diff,
        });
        assert!(report.has_failures());
        assert!(render_summary(&report).starts_with("border: DIFFERENT"));
        assert!(render_markdown(&report).contains("Border view"));
        assert!(render_html(&report).contains("Border view"));
        let json = serde_json::to_string(&report).unwrap();
        let back: RunReport = serde_json::from_str(&json).unwrap();
        assert_eq!(back.extra.len(), 1);
        // Reports without extra comparisons serialize as before.
        let plain = serde_json::to_string(&RunReport::new("plain")).unwrap();
        assert!(!plain.contains("extra"));
    }
}
