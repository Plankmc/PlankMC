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
//! **Owner: WP-B** (this file and the `## World lab` section of the document).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::diff::Scope;

/// The heading of the section that holds the table.
pub const SECTION: &str = "World lab";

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
    fn the_repository_document_parses() {
        let path = crate::util::default_known_differences();
        let known = KnownDifferences::load(&path).unwrap();
        assert_eq!(known.source.as_deref(), Some(path.as_path()));
        // Plank sends vanilla's chunk set since M3, so chunk-set differences are real failures.
        assert!(known.lookup(Scope::Net, "chunk.only_left").is_none());
        assert!(known.lookup(Scope::Net, "chunk.only_right").is_none());
        assert!(
            known.entries.iter().all(|e| {
                ["disk", "net", "*"].contains(&e.scope.as_str()) && !e.reason.is_empty()
            })
        );
    }
}
