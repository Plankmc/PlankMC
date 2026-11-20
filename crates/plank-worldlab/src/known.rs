//! Known differences: categories listed in `docs/known-differences.md` are labelled "known"
//! instead of failing a comparison.
//!
//! The file gains a `## World lab` section with one table:
//!
//! ```markdown
//! | Scope | Category | Reason | Status |
//! |---|---|---|---|
//! | net | `chunk.only_left` | Paper sends more chunks (Moonrise loader) | To revisit (M3) |
//! ```
//!
//! `Scope` is `disk`, `net` or `*`; `Category` is a [`crate::diff::Category`] token in
//! backticks. Rows of other sections are ignored.
//!
//! Parsing is tolerant: the section ends at the next `#` or `##` heading; cells are trimmed
//! and backticks around the scope and category are dropped; the header row (recognized by
//! its `Scope` and `Category` cells, which also fix the column order) and the separator row
//! are skipped; `\|` is a literal pipe inside a cell; rows with too few cells are ignored.
//!
//! **Light pins (M8).** Three light differences are pinned here rather than in the document,
//! because they follow from the design and from how a run was set up (design §4, §5, D35,
//! D36):
//!
//! * [`LIGHT_TIMING`]: Plank sends an edit's `light_update` one tick after its block updates,
//!   Paper in the same tick before them (spike S6) or later when its light worker lags;
//! * [`LIGHT_BY_CONTENT`]: `light_update`s are compared by content (the light a client holds
//!   once every update is applied), never per packet or per tick;
//! * [`WRITE_TRUSTED_DEFAULT`]: with `[light] write-trusted` turned off (it is on by default
//!   since the M7+M8 close, D36) Plank's own Anvil worlds carry no trusted light, so their
//!   light reads as unknown on disk;
//!   [`KnownDifferences::for_light_trust`] adds the row for such runs and drops every
//!   `light.unknown` row for runs with `write-trusted` on.
//!
//! **Owner: WP-B** (this file and the `## World lab` section of the document); the light pins
//! belong to M8 W5-S.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::diff::Scope;

/// The heading of the section that holds the table.
pub const SECTION: &str = "World lab";

/// The `light.unknown` category token.
const LIGHT_UNKNOWN: &str = "light.unknown";

/// A built-in known difference (a row that does not come from the document).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pin {
    /// `disk`, `net` or `*`.
    pub scope: &'static str,
    /// Category token, or the name of the check it applies to.
    pub category: &'static str,
    /// Why it differs.
    pub reason: &'static str,
    /// Intentional / scheduled milestone.
    pub status: &'static str,
}

impl Pin {
    /// The pin as a table row.
    pub fn row(&self) -> KnownDifference {
        KnownDifference {
            scope: self.scope.to_owned(),
            category: self.category.to_owned(),
            reason: self.reason.to_owned(),
            status: self.status.to_owned(),
        }
    }
}

/// D36: Plank's computed light is saved untrusted when `[light] write-trusted` is turned off.
pub const WRITE_TRUSTED_DEFAULT: Pin = Pin {
    scope: "disk",
    category: LIGHT_UNKNOWN,
    reason: "`[light] write-trusted` is off (it is on by default, D36): Plank writes the light \
             it computed without `isLightOn` / `starlight.light_version`, so Paper relights \
             such chunks and their light reads as unknown",
    status: "By design for runs with write-trusted off (D36)",
};

/// Design §4: `light_update`s are compared by content.
pub const LIGHT_BY_CONTENT: Pin = Pin {
    scope: "net",
    category: "light_update.packets",
    reason: "`light_update`s are compared by content: the light a client holds once every \
             update is applied to its chunk packets. How many packets carry it and in which \
             tick differ, because Paper lights on worker threads (design §4, R2)",
    status: "By design (M8)",
};

/// When the `light_update`s of one edit arrived at a border player, relative to the block
/// updates of the same edit (the first packet of each kind in the edit's window).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightTiming {
    /// The first `light_update` came before the first block update (Paper, spike S6).
    BeforeBlocks,
    /// The first `light_update` came after the first block update.
    AfterBlocks,
    /// `light_update`s but no block update (the edited chunk was not sent to the player).
    LightOnly,
    /// No `light_update` in the edit's window.
    NoLight,
}

impl LightTiming {
    /// A short name for reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::BeforeBlocks => "light before blocks",
            Self::AfterBlocks => "light after blocks",
            Self::LightOnly => "light only",
            Self::NoLight => "no light",
        }
    }
}

/// A pinned timing difference: which observations each side may show when they differ.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimingPin {
    /// What Paper may show.
    pub paper: &'static [LightTiming],
    /// What Plank may show.
    pub plank: &'static [LightTiming],
    /// The row reported for it.
    pub pin: Pin,
}

impl TimingPin {
    /// Whether a step where Paper showed `paper` and Plank `plank` is fine: equal
    /// observations always are, different ones only as pinned.
    pub fn accepts(&self, paper: LightTiming, plank: LightTiming) -> bool {
        paper == plank || (self.paper.contains(&paper) && self.plank.contains(&plank))
    }
}

/// D35 / design §5 "Light timing": light follows block updates by exactly one tick in Plank.
pub const LIGHT_TIMING: TimingPin = TimingPin {
    paper: &[LightTiming::BeforeBlocks, LightTiming::AfterBlocks],
    plank: &[LightTiming::AfterBlocks],
    pin: Pin {
        scope: "net",
        category: "light_update.timing",
        reason: "Plank runs the light pass after the tick's block broadcast, so an edit's \
                 `light_update` follows its block updates by exactly one tick (D35); Paper sends \
                 it in the same tick before them (spike S6), or later when its light worker lags",
        status: "By design (M8 D35)",
    },
};

/// One row of the `## World lab` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownDifference {
    /// `disk`, `net` or `*`.
    pub scope: String,
    /// Category token.
    pub category: String,
    /// Why it differs.
    pub reason: String,
    /// Intentional / scheduled milestone.
    pub status: String,
}

/// The parsed table.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownDifferences {
    /// Rows.
    pub entries: Vec<KnownDifference>,
    /// The file they were read from.
    pub source: Option<PathBuf>,
}

/// Column positions of the table.
#[derive(Debug, Clone, Copy)]
struct Columns {
    scope: usize,
    category: usize,
    reason: usize,
    status: usize,
}

impl Default for Columns {
    fn default() -> Self {
        Self {
            scope: 0,
            category: 1,
            reason: 2,
            status: 3,
        }
    }
}

impl KnownDifferences {
    /// Reads and parses a file. A missing file is an error (callers decide to continue with
    /// [`KnownDifferences::default`]).
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading known differences {}", path.display()))?;
        let mut known = Self::parse(&text);
        known.source = Some(path.to_path_buf());
        Ok(known)
    }

    /// Parses the `## World lab` table of a Markdown document.
    pub fn parse(markdown: &str) -> Self {
        let mut entries = Vec::new();
        let mut in_section = false;
        let mut columns = Columns::default();
        for line in markdown.lines() {
            let trimmed = line.trim();
            if let Some(level) = heading_level(trimmed) {
                if level <= 2 {
                    in_section =
                        level == 2 && trimmed[level..].trim().eq_ignore_ascii_case(SECTION);
                    columns = Columns::default();
                }
                continue;
            }
            if !in_section || !trimmed.starts_with('|') {
                continue;
            }
            let cells = split_row(trimmed);
            if cells.iter().all(|c| is_separator(c)) {
                continue;
            }
            if let Some(header) = header_columns(&cells) {
                columns = header;
                continue;
            }
            let cell = |i: usize| cells.get(i).map(String::as_str);
            let (Some(scope), Some(category), Some(reason)) = (
                cell(columns.scope),
                cell(columns.category),
                cell(columns.reason),
            ) else {
                continue;
            };
            let scope = strip_ticks(scope);
            let category = strip_ticks(category);
            if scope.is_empty() || category.is_empty() {
                continue;
            }
            entries.push(KnownDifference {
                scope: scope.to_ascii_lowercase(),
                category: category.to_owned(),
                reason: reason.to_owned(),
                status: cell(columns.status).unwrap_or_default().to_owned(),
            });
        }
        Self {
            entries,
            source: None,
        }
    }

    /// The row for `token` in `scope` (or scope `*`).
    pub fn lookup(&self, scope: Scope, token: &str) -> Option<&KnownDifference> {
        self.entries
            .iter()
            .find(|e| e.category == token && (e.scope == "*" || e.scope == scope.token()))
    }

    /// The table for a comparison against light Plank saved itself, under `[light]
    /// write-trusted = write_trusted` (D36). Off: [`WRITE_TRUSTED_DEFAULT`] is added unless a
    /// disk `light.unknown` row exists. On: Plank writes trusted light, so every
    /// `light.unknown` row is dropped and light Plank's side lacks fails the comparison.
    #[must_use]
    pub fn for_light_trust(mut self, write_trusted: bool) -> Self {
        if write_trusted {
            self.entries.retain(|e| e.category != LIGHT_UNKNOWN);
        } else if self.lookup(Scope::Disk, LIGHT_UNKNOWN).is_none() {
            self.entries.push(WRITE_TRUSTED_DEFAULT.row());
        }
        self
    }
}

/// `Some(level)` for an ATX heading (`#`, `##`, ...).
fn heading_level(line: &str) -> Option<usize> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    (level > 0 && line[level..].starts_with([' ', '\t'])).then_some(level)
}

/// The cells of a table row (outer pipes removed, `\|` kept as a pipe, cells trimmed).
fn split_row(line: &str) -> Vec<String> {
    let mut cells = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                current.push('|');
                chars.next();
            }
            '|' => cells.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    cells.push(current);
    // A row starts (and normally ends) with a pipe: drop the empty outer cells.
    if cells.first().is_some_and(|c| c.trim().is_empty()) {
        cells.remove(0);
    }
    if cells.len() > 1 && cells.last().is_some_and(|c| c.trim().is_empty()) {
        cells.pop();
    }
    cells.into_iter().map(|c| c.trim().to_owned()).collect()
}

fn is_separator(cell: &str) -> bool {
    !cell.is_empty() && cell.chars().all(|c| matches!(c, '-' | ':' | ' '))
}

/// Column positions if `cells` is the header row.
fn header_columns(cells: &[String]) -> Option<Columns> {
    let find = |name: &str| cells.iter().position(|c| c.eq_ignore_ascii_case(name));
    let scope = find("scope")?;
    let category = find("category")?;
    let defaults = Columns::default();
    Some(Columns {
        scope,
        category,
        reason: find("reason").unwrap_or(defaults.reason),
        status: find("status").unwrap_or(defaults.status),
    })
}

fn strip_ticks(cell: &str) -> &str {
    cell.trim().trim_matches('`').trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOC: &str = "\
# Known differences from Paper

| Area | Paper | Plank | Status |
|---|---|---|---|
| net | `chunk.only_left` | ignored: not in the section | x |

## World lab

Some text.

| Scope | Category | Reason | Status |
|:---|---|---|---:|
| net | `chunk.only_left` | Paper sends more chunks \\| Moonrise | To revisit (M3) |
|  `disk`  |  light.sky.state  | Starlight | Intentional |
| * | `light.block.level` | Relight |
| broken |
| net | | no category | x |

### Notes inside the section

| disk | `biomes.biome` | Biome blending | M12 |

## Other section

| net | `blocks.state` | not world lab | x |
";

    #[test]
    fn parses_only_the_world_lab_section() {
        let known = KnownDifferences::parse(DOC);
        let rows: Vec<(&str, &str)> = known
            .entries
            .iter()
            .map(|e| (e.scope.as_str(), e.category.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("net", "chunk.only_left"),
                ("disk", "light.sky.state"),
                ("*", "light.block.level"),
                ("disk", "biomes.biome"),
            ]
        );
        assert_eq!(
            known.entries[0].reason,
            "Paper sends more chunks | Moonrise"
        );
        assert_eq!(known.entries[0].status, "To revisit (M3)");
        assert_eq!(known.entries[2].status, "");
    }

    #[test]
    fn lookup_honours_scope_and_wildcard() {
        let known = KnownDifferences::parse(DOC);
        assert!(known.lookup(Scope::Net, "chunk.only_left").is_some());
        assert!(known.lookup(Scope::Disk, "chunk.only_left").is_none());
        assert!(known.lookup(Scope::Disk, "light.sky.state").is_some());
        assert!(known.lookup(Scope::Disk, "light.block.level").is_some());
        assert!(known.lookup(Scope::Net, "light.block.level").is_some());
        assert!(known.lookup(Scope::Net, "blocks.state").is_none());
    }

    #[test]
    fn header_fixes_column_order() {
        let doc = "## World lab\n| Category | Scope | Status | Reason |\n|-|-|-|-|\n\
                   | `blocks.state` | disk | M12 | noise |\n";
        let known = KnownDifferences::parse(doc);
        assert_eq!(known.entries.len(), 1);
        let row = &known.entries[0];
        assert_eq!(
            (
                row.scope.as_str(),
                row.category.as_str(),
                row.reason.as_str()
            ),
            ("disk", "blocks.state", "noise")
        );
        assert_eq!(row.status, "M12");
    }

    #[test]
    fn missing_section_and_file() {
        assert!(
            KnownDifferences::parse("# Title\n| a | b | c | d |\n")
                .entries
                .is_empty()
        );
        assert!(KnownDifferences::load(Path::new("does/not/exist.md")).is_err());
    }

    #[test]
    fn light_pins_follow_write_trusted() {
        // Off: the D36 pin is added when the document has no disk row, kept otherwise.
        let empty = KnownDifferences::default().for_light_trust(false);
        let row = empty.lookup(Scope::Disk, "light.unknown").unwrap();
        assert_eq!(row, &WRITE_TRUSTED_DEFAULT.row());
        assert!(empty.lookup(Scope::Net, "light.unknown").is_none());
        let doc = "## World lab\n| Scope | Category | Reason | Status |\n|-|-|-|-|\n\
                   | disk | `light.unknown` | from the doc | x |\n| * | `light.unknown` | any | y |\n\
                   | disk | `blocks.state` | other | z |\n";
        let off = KnownDifferences::parse(doc).for_light_trust(false);
        assert_eq!(off.entries.len(), 3);
        assert_eq!(
            off.lookup(Scope::Disk, "light.unknown").unwrap().reason,
            "from the doc"
        );
        // On: no light.unknown row of any scope survives; other rows do.
        let on = KnownDifferences::parse(doc).for_light_trust(true);
        assert!(on.lookup(Scope::Disk, "light.unknown").is_none());
        assert!(on.lookup(Scope::Net, "light.unknown").is_none());
        assert!(on.lookup(Scope::Disk, "blocks.state").is_some());
    }

    #[test]
    fn light_timing_pin() {
        use LightTiming::{AfterBlocks, BeforeBlocks, LightOnly, NoLight};
        // Equal observations always pass.
        for timing in [BeforeBlocks, AfterBlocks, LightOnly, NoLight] {
            assert!(LIGHT_TIMING.accepts(timing, timing));
        }
        // Paper in the same tick (S6) or late, Plank one tick later (D35).
        assert!(LIGHT_TIMING.accepts(BeforeBlocks, AfterBlocks));
        // Anything else is a real difference.
        assert!(!LIGHT_TIMING.accepts(AfterBlocks, BeforeBlocks));
        assert!(!LIGHT_TIMING.accepts(BeforeBlocks, NoLight));
        assert!(!LIGHT_TIMING.accepts(NoLight, AfterBlocks));
        assert!(!LIGHT_TIMING.accepts(LightOnly, AfterBlocks));
        assert_eq!(LIGHT_TIMING.pin.row().scope, "net");
        assert!(!LIGHT_BY_CONTENT.reason.is_empty());
    }

    #[test]
    fn the_repository_document_parses() {
        let path = crate::util::default_known_differences();
        let known = KnownDifferences::load(&path).unwrap();
        assert_eq!(known.source.as_deref(), Some(path.as_path()));
        // Plank sends vanilla's chunk set since M3: chunk-set differences are known on the
        // network only (chunks outside the awaited squares arrive by streaming speed), never
        // on disk.
        for side in ["chunk.only_left", "chunk.only_right"] {
            assert!(known.lookup(Scope::Net, side).is_some(), "{side}");
            assert!(known.lookup(Scope::Disk, side).is_none(), "{side}");
        }
        assert!(
            known.entries.iter().all(|e| {
                ["disk", "net", "*"].contains(&e.scope.as_str()) && !e.reason.is_empty()
            })
        );
    }
}
