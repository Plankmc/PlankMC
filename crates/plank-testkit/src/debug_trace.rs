//! `minecraft:neighbor_updates` traces (M9 design D30, spike S1): the positions the neighbour
//! updater reports as each update starts, as Paper and Plank send them to a subscribed operator
//! (one `debug/event` per position).
//!
//! What a server reports, in order (S1): a six-neighbour update (`updateNeighborsAt`) its
//! targets in W E D U N S order, without a skipped face, again in full each time it resumes
//! after a nested cascade; a shape update the position being updated; a single neighbour update
//! its position.
//!
//! * **Collecting.** [`of_lines`] reads the `neighbor_update (x, y, z)` lines of a step rendered
//!   by [`tick_cases::render`](crate::tick_cases::render), [`of_record`] one player's lines of a
//!   [`StepRecord`], [`per_record`] every record of a script, and [`of_trace`] a raw
//!   [`JoinTrace`] from an index on ([`JoinTrace::neighbor_updates_since`]). [`without_updates`]
//!   keeps a step's other lines, so a suite can compare the update stream and the packets
//!   separately.
//! * **Expecting.** [`Expected`] writes a trace the way the updater reports it
//!   ([`Expected::multi`], [`Expected::multi_except`], [`Expected::shapes`],
//!   [`Expected::single`], and [`Expected::set_block`] for a block set with flags 3), and
//!   [`parse`] reads positions written as `(x,y,z)` lists, the notation of the spike notes.
//! * **Comparing.** [`compare`] finds the first difference of two traces and shows the entries
//!   around it ([`annotate`] groups a trace into the six-neighbour entries it contains, so a
//!   diff reads like the spike's annotated streams); [`compare_records`] compares two scripts
//!   step by step, by label (Paper against Plank).

use std::fmt;

use anyhow::{Context, Result, bail};
use plank_types::BlockPos;

use crate::blocks_cases::pos_text;
use crate::client::JoinTrace;
use crate::tick_cases::StepRecord;

/// The start of a rendered `neighbor_updates` line.
pub const LINE_PREFIX: &str = "neighbor_update ";

// =============================================================================================
// Collecting
// =============================================================================================

/// A position written `(x, y, z)` or `(x,y,z)`.
pub fn parse_pos(text: &str) -> Option<BlockPos> {
    let inner = text.trim().strip_prefix('(')?.strip_suffix(')')?;
    let mut parts = inner.split(',').map(|part| part.trim().parse::<i32>());
    let pos = BlockPos::new(
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    parts.next().is_none().then_some(pos)
}

/// Every `(x, y, z)` group of `text`, in order (anything between the groups is ignored, so
/// annotated notes can be pasted as they are).
pub fn parse(text: &str) -> Result<Vec<BlockPos>> {
    let mut positions = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find('(') {
        let end = rest[start..]
            .find(')')
            .with_context(|| format!("unclosed position in {:?}", &rest[start..]))?;
        let group = &rest[start..=start + end];
        positions.push(parse_pos(group).with_context(|| format!("bad position {group:?}"))?);
        rest = &rest[start + end + 1..];
    }
    Ok(positions)
}

/// The positions of the `neighbor_update` lines among `lines`, in order.
pub fn of_lines(lines: &[String]) -> Vec<BlockPos> {
    lines
        .iter()
        .filter_map(|line| line.strip_prefix(LINE_PREFIX))
        .filter_map(parse_pos)
        .collect()
}

/// The lines that are not `neighbor_update` lines, in order.
pub fn without_updates(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .filter(|line| !line.starts_with(LINE_PREFIX))
        .cloned()
        .collect()
}

/// The positions `player` received during `record` (empty when the player was not online).
pub fn of_record(record: &StepRecord, player: &str) -> Vec<BlockPos> {
    of_lines(record.lines(player))
}

/// Every record's label with the positions `player` received during it, in order.
pub fn per_record(records: &[StepRecord], player: &str) -> Vec<(String, Vec<BlockPos>)> {
    records
        .iter()
        .map(|record| (record.label.clone(), of_record(record, player)))
        .collect()
}

/// The positions of the `neighbor_updates` events of `trace` at or after index `from`.
pub fn of_trace(trace: &JoinTrace, from: usize) -> Result<Vec<BlockPos>> {
    trace.neighbor_updates_since(from)
}

// =============================================================================================
// Expecting
// =============================================================================================

/// A neighbour of a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)] // the six directions
pub enum Face {
    West,
    East,
    Down,
    Up,
    North,
    South,
}

/// `NeighborUpdater.UPDATE_ORDER`: the targets of a six-neighbour update.
pub const UPDATE_ORDER: [Face; 6] = [
    Face::West,
    Face::East,
    Face::Down,
    Face::Up,
    Face::North,
    Face::South,
];

/// The order of the six shape updates around a changed block.
pub const SHAPE_ORDER: [Face; 6] = [
    Face::West,
    Face::East,
    Face::North,
    Face::South,
    Face::Down,
    Face::Up,
];

impl Face {
    /// The step from a block to this neighbour.
    pub const fn offset(self) -> (i32, i32, i32) {
        match self {
            Face::West => (-1, 0, 0),
            Face::East => (1, 0, 0),
            Face::Down => (0, -1, 0),
            Face::Up => (0, 1, 0),
            Face::North => (0, 0, -1),
            Face::South => (0, 0, 1),
        }
    }

    /// The neighbour of `pos` on this side.
    pub const fn of(self, pos: BlockPos) -> BlockPos {
        let (dx, dy, dz) = self.offset();
        BlockPos::new(pos.x + dx, pos.y + dy, pos.z + dz)
    }

    /// The letter of the spike notes (W E D U N S).
    pub const fn letter(self) -> char {
        match self {
            Face::West => 'W',
            Face::East => 'E',
            Face::Down => 'D',
            Face::Up => 'U',
            Face::North => 'N',
            Face::South => 'S',
        }
    }
}

/// An expected trace, written entry by entry the way the updater reports them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Expected(Vec<BlockPos>);

impl Expected {
    /// An empty trace.
    pub fn new() -> Self {
        Self::default()
    }

    /// A six-neighbour update of `source` (or its resumption): its six targets, W E D U N S.
    #[must_use]
    pub fn multi(mut self, source: BlockPos) -> Self {
        self.0.extend(UPDATE_ORDER.map(|face| face.of(source)));
        self
    }

    /// A six-neighbour update of `source` that skips the `skip` face: five targets.
    #[must_use]
    pub fn multi_except(mut self, source: BlockPos, skip: Face) -> Self {
        self.0.extend(
            UPDATE_ORDER
                .into_iter()
                .filter(|face| *face != skip)
                .map(|face| face.of(source)),
        );
        self
    }

    /// The six shape updates around a changed block, each its own entry (W E N S D U).
    #[must_use]
    pub fn shapes(mut self, changed: BlockPos) -> Self {
        self.0.extend(SHAPE_ORDER.map(|face| face.of(changed)));
        self
    }

    /// A single neighbour update or shape update of `pos`.
    #[must_use]
    pub fn single(mut self, pos: BlockPos) -> Self {
        self.0.push(pos);
        self
    }

    /// A block set with flags 3 and nothing reacting: its six-neighbour update, then its six
    /// shape updates.
    #[must_use]
    pub fn set_block(self, pos: BlockPos) -> Self {
        self.multi(pos).shapes(pos)
    }

    /// Positions given as they are.
    #[must_use]
    pub fn positions(mut self, positions: impl IntoIterator<Item = BlockPos>) -> Self {
        self.0.extend(positions);
        self
    }

    /// The trace.
    pub fn build(self) -> Vec<BlockPos> {
        self.0
    }
}

// =============================================================================================
// Comparing
// =============================================================================================

/// A group of reported positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Entry {
    /// The targets of a six-neighbour update of `source` (without `skip`).
    Multi {
        /// The updated block's position.
        source: BlockPos,
        /// The skipped face, if any.
        skip: Option<Face>,
    },
    /// One position (a single neighbour update or a shape update).
    Single(BlockPos),
}

impl Entry {
    /// How many positions the entry covers.
    pub fn len(&self) -> usize {
        match self {
            Entry::Multi { skip: None, .. } => 6,
            Entry::Multi { skip: Some(_), .. } => 5,
            Entry::Single(_) => 1,
        }
    }

    /// Whether the entry covers nothing (never).
    pub fn is_empty(&self) -> bool {
        false
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Entry::Multi { source, skip: None } => write!(f, "multi at {}", pos_text(*source)),
            Entry::Multi {
                source,
                skip: Some(skip),
            } => write!(f, "multi at {} except {}", pos_text(*source), skip.letter()),
            Entry::Single(pos) => write!(f, "{}", pos_text(*pos)),
        }
    }
}

/// The six-neighbour entry starting at `trace[0]`, if the positions are one.
fn multi_at(trace: &[BlockPos]) -> Option<Entry> {
    let first = *trace.first()?;
    let skips = std::iter::once(None).chain(UPDATE_ORDER.map(Some));
    skips.into_iter().find_map(|skip| {
        let faces: Vec<Face> = UPDATE_ORDER
            .into_iter()
            .filter(|face| Some(*face) != skip)
            .collect();
        let (dx, dy, dz) = faces[0].offset();
        let source = BlockPos::new(first.x - dx, first.y - dy, first.z - dz);
        let fits = trace.len() >= faces.len()
            && faces
                .iter()
                .zip(trace)
                .all(|(face, pos)| face.of(source) == *pos);
        fits.then_some(Entry::Multi { source, skip })
    })
}

/// `trace` grouped into entries: each run of positions that is a whole six-neighbour update
/// (W E D U N S around one block, possibly without one face) becomes one entry, every other
/// position is a single one. A reading aid: shape updates around a block never form a
/// six-neighbour pattern, but unrelated single updates may by chance.
pub fn annotate(trace: &[BlockPos]) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut index = 0;
    while index < trace.len() {
        let entry = multi_at(&trace[index..]).unwrap_or(Entry::Single(trace[index]));
        index += entry.len();
        entries.push(entry);
    }
    entries
}

/// `trace` as its entries joined by ` | `.
pub fn render(trace: &[BlockPos]) -> String {
    let entries: Vec<String> = annotate(trace).iter().map(ToString::to_string).collect();
    entries.join(" | ")
}

/// How two traces differ: the index of the first difference and both traces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceDiff {
    /// The first index where the traces differ (the shorter length when one is a prefix).
    pub index: usize,
    /// The expected trace.
    pub expected: Vec<BlockPos>,
    /// The trace received.
    pub actual: Vec<BlockPos>,
}

/// How many positions around the first difference a [`TraceDiff`] shows.
const CONTEXT: usize = 12;

impl TraceDiff {
    fn window(trace: &[BlockPos], index: usize) -> String {
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT).min(trace.len());
        let shown = trace.get(start..end).unwrap_or_default();
        let positions: Vec<String> = shown.iter().map(|p| pos_text(*p)).collect();
        format!(
            "[{start}..{end}] {}{}",
            positions.join(" "),
            if end < trace.len() { " …" } else { "" }
        )
    }
}

impl fmt::Display for TraceDiff {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "neighbor_updates traces differ at index {} (expected {} positions, got {})",
            self.index,
            self.expected.len(),
            self.actual.len()
        )?;
        writeln!(f, "  expected {}", Self::window(&self.expected, self.index))?;
        writeln!(f, "  got      {}", Self::window(&self.actual, self.index))?;
        writeln!(f, "  expected entries: {}", render(&self.expected))?;
        write!(f, "  got entries:      {}", render(&self.actual))
    }
}

impl std::error::Error for TraceDiff {}

/// `Ok` when the traces are equal, else where they first differ.
pub fn compare(expected: &[BlockPos], actual: &[BlockPos]) -> Result<(), TraceDiff> {
    if expected == actual {
        return Ok(());
    }
    let index = expected
        .iter()
        .zip(actual)
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| expected.len().min(actual.len()));
    Err(TraceDiff {
        index,
        expected: expected.to_vec(),
        actual: actual.to_vec(),
    })
}

/// Panics with the [`TraceDiff`] when the traces differ.
#[track_caller]
pub fn assert_trace(expected: &[BlockPos], actual: &[BlockPos]) {
    if let Err(diff) = compare(expected, actual) {
        panic!("{diff}");
    }
}

/// Compares `player`'s traces of two scripts record by record, matching records by label in
/// `expected`'s order: the labels whose traces differ, with the difference. A label missing
/// from `actual` counts as an empty trace there.
pub fn compare_records(
    expected: &[StepRecord],
    actual: &[StepRecord],
    player: &str,
) -> Vec<(String, TraceDiff)> {
    expected
        .iter()
        .filter_map(|record| {
            let theirs = actual
                .iter()
                .find(|r| r.label == record.label)
                .map_or_else(Vec::new, |r| of_record(r, player));
            compare(&of_record(record, player), &theirs)
                .err()
                .map(|diff| (record.label.clone(), diff))
        })
        .collect()
}

/// `Ok` when [`compare_records`] finds nothing, else every difference in one error.
pub fn check_records(expected: &[StepRecord], actual: &[StepRecord], player: &str) -> Result<()> {
    let differences = compare_records(expected, actual, player);
    if differences.is_empty() {
        return Ok(());
    }
    let text: Vec<String> = differences
        .iter()
        .map(|(label, diff)| format!("{label} @{player}: {diff}"))
        .collect();
    bail!("{}", text.join("\n"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use plank_protocol::packets::play::{BlockUpdate, DebugEvent, debug_subscription};
    use plank_protocol::types::VarInt;
    use plank_protocol::{Encode, Packet, State};

    use super::*;
    use crate::client::Captured;
    use crate::tick_cases::{
        Kind, PlayerStep, RenderOptions, StepKind, TickScript, TickServer, TickSetup,
    };

    fn p(x: i32, y: i32, z: i32) -> BlockPos {
        BlockPos::new(x, y, z)
    }

    /// Paper's stream of one lever click in spike S1 (lever at (2, -60, -3), wire east of it,
    /// lamp east of the wire), as recorded in the spike's notes.
    const S1_LEVER_CLICK: &str = "(1,-60,-3) (3,-60,-3) (2,-61,-3) (2,-59,-3) (2,-60,-4) \
        (2,-60,-2) (2,-60,-3) (4,-60,-3) (3,-60,-4) (3,-60,-2) (3,-61,-3) (3,-59,-3) (2,-61,-3) \
        (4,-61,-3) (3,-62,-3) (3,-60,-3) (3,-61,-4) (3,-61,-2) (2,-60,-2) (4,-60,-2) (3,-61,-2) \
        (3,-59,-2) (3,-60,-3) (3,-60,-1) (3,-60,-3) (5,-60,-3) (4,-61,-3) (4,-59,-3) (4,-60,-4) \
        (4,-60,-2) (2,-60,-3) (4,-60,-3) (3,-61,-3) (3,-59,-3) (3,-60,-4) (3,-60,-2) (2,-59,-3) \
        (4,-59,-3) (3,-60,-3) (3,-58,-3) (3,-59,-4) (3,-59,-2) (2,-60,-4) (4,-60,-4) (3,-61,-4) \
        (3,-59,-4) (3,-60,-5) (3,-60,-3) (1,-60,-3) (3,-60,-3) (2,-61,-3) (2,-59,-3) (2,-60,-4) \
        (2,-60,-2) (1,-60,-3) (3,-60,-3) (2,-61,-3) (2,-59,-3) (2,-60,-4) (2,-60,-2) (1,-60,-3) \
        (3,-60,-3) (2,-60,-4) (2,-60,-2) (2,-61,-3) (2,-59,-3) (1,-60,-3) (3,-60,-3) (2,-61,-3) \
        (2,-59,-3) (2,-60,-4) (2,-60,-2) (1,-61,-3) (3,-61,-3) (2,-62,-3) (2,-60,-3) (2,-61,-4) \
        (2,-61,-2)";

    /// The S1 lever stream written with [`Expected`]: the lever's six-neighbour update is
    /// interrupted at its east target by the wire, whose shape updates and seven
    /// six-neighbour updates (in the `HashSet` order D, S, E, centre, U, N, W) run before the
    /// lever's entry resumes and is reported again in full.
    fn s1_expected() -> Vec<BlockPos> {
        let lever = p(2, -60, -3);
        let wire = p(3, -60, -3);
        let mut expected = Expected::new().multi(lever).shapes(wire);
        for face in [
            Some(Face::Down),
            Some(Face::South),
            Some(Face::East),
            None,
            Some(Face::Up),
            Some(Face::North),
            Some(Face::West),
        ] {
            expected = expected.multi(face.map_or(wire, |f| f.of(wire)));
        }
        expected
            .multi(lever)
            .shapes(lever)
            .multi(lever)
            .multi(Face::Down.of(lever))
            .build()
    }

    #[test]
    fn m9_expected_matches_the_s1_lever_stream() {
        let paper = parse(S1_LEVER_CLICK).unwrap();
        assert_eq!(paper.len(), 78);
        assert_trace(&s1_expected(), &paper);
        // The annotation finds the lever's entries and the wire's seven.
        let entries = annotate(&paper);
        assert_eq!(
            entries[0],
            Entry::Multi {
                source: p(2, -60, -3),
                skip: None
            }
        );
        assert_eq!(entries[1], Entry::Single(p(2, -60, -3)));
        let multis = entries
            .iter()
            .filter(|e| matches!(e, Entry::Multi { .. }))
            .count();
        assert_eq!(multis, 1 + 7 + 1 + 1 + 1);
        assert!(render(&paper).starts_with("multi at (2, -60, -3) | (2, -60, -3) | (4, -60, -3)"));
    }

    #[test]
    fn m9_parse_positions() {
        assert_eq!(parse_pos("(1, -60, 12)"), Some(p(1, -60, 12)));
        assert_eq!(parse_pos(" (1,-60,12) "), Some(p(1, -60, 12)));
        assert_eq!(parse_pos("(1,2)"), None);
        assert_eq!(parse_pos("(1,2,3,4)"), None);
        assert_eq!(parse_pos("1,2,3"), None);
        assert_eq!(
            parse("multi at D: (0,1,2) (3,4,5) then (-6, -7, -8)").unwrap(),
            [p(0, 1, 2), p(3, 4, 5), p(-6, -7, -8)]
        );
        assert!(parse("(1,2,3) (4,5").is_err());
        assert!(parse("(1,x,3)").is_err());
    }

    #[test]
    fn m9_multi_except_and_annotation_of_a_skipped_face() {
        // The repeater tick of S1: a single update of the lamp in front, the lamp's six shape
        // updates, the multi at the lamp without its west face, the repeater's shape updates.
        let lamp = p(4, -60, 12);
        let repeater = p(3, -60, 12);
        let expected = Expected::new()
            .single(lamp)
            .shapes(lamp)
            .multi_except(lamp, Face::West)
            .shapes(repeater)
            .build();
        assert_eq!(expected.len(), 18);
        let entries = annotate(&expected);
        assert!(entries.contains(&Entry::Multi {
            source: lamp,
            skip: Some(Face::West)
        }));
        assert_eq!(entries.iter().map(Entry::len).sum::<usize>(), 18);
        assert_eq!(
            Entry::Multi {
                source: lamp,
                skip: Some(Face::West)
            }
            .to_string(),
            "multi at (4, -60, 12) except W"
        );
    }

    #[test]
    fn m9_compare_reports_the_first_difference() {
        let expected = Expected::new().set_block(p(0, 0, 0)).build();
        assert!(compare(&expected, &expected).is_ok());
        let mut actual = expected.clone();
        actual.swap(7, 8);
        let diff = compare(&expected, &actual).unwrap_err();
        assert_eq!(diff.index, 7);
        let text = diff.to_string();
        assert!(text.contains("differ at index 7"), "{text}");
        assert!(
            text.contains("expected entries: multi at (0, 0, 0)"),
            "{text}"
        );
        // A prefix differs at its end.
        let diff = compare(&expected, &expected[..6]).unwrap_err();
        assert_eq!(diff.index, 6);
        let diff = compare(&[], &expected).unwrap_err();
        assert_eq!(diff.index, 0);
    }

    fn captured<P: Packet + Encode>(packet: &P) -> Captured {
        // The trace exposes canonical bodies under the 26.3 session's packet id.
        let mut body = Vec::new();
        packet.encode(&mut body).unwrap();
        let name =
            plank_protocol::version_ids::table(plank_data::version::NAME, "play", "clientbound")
                .unwrap()
                .name_of(P::ID)
                .unwrap();
        let id = plank_protocol::version_ids::table("26.3", "play", "clientbound")
            .unwrap()
            .id_of(name)
            .unwrap();
        Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }
    }

    fn record(label: &str, lines: Vec<String>) -> StepRecord {
        StepRecord {
            label: label.to_owned(),
            kind: StepKind::Tick,
            index: 0,
            players: vec![PlayerStep {
                name: "Alpha".to_owned(),
                start: 0,
                delimiter: Some(0),
                end: 0,
                early: Vec::new(),
                lines,
            }],
        }
    }

    #[test]
    fn m9_lines_records_and_record_comparison() {
        let packets = [
            captured(&DebugEvent::neighbor_update(p(1, -60, 12))),
            captured(&BlockUpdate {
                pos: p(2, -60, 12),
                state: VarInt(1),
            }),
            captured(&DebugEvent::neighbor_update(p(3, -60, 12))),
        ];
        let lines = crate::tick_cases::render(&packets, RenderOptions::default());
        assert_eq!(of_lines(&lines), [p(1, -60, 12), p(3, -60, 12)]);
        assert_eq!(without_updates(&lines).len(), 1);
        assert!(without_updates(&lines)[0].starts_with("block_update"));

        let paper = vec![record("a", lines.clone()), record("b", Vec::new())];
        let same = vec![record("b", Vec::new()), record("a", lines.clone())];
        assert!(compare_records(&paper, &same, "Alpha").is_empty());
        assert!(check_records(&paper, &same, "Alpha").is_ok());
        let missing = vec![record("b", Vec::new())];
        let differences = compare_records(&paper, &missing, "Alpha");
        assert_eq!(differences.len(), 1);
        assert_eq!(differences[0].0, "a");
        assert!(check_records(&paper, &missing, "Alpha").is_err());
        assert_eq!(
            per_record(&paper, "Alpha"),
            [
                ("a".to_owned(), vec![p(1, -60, 12), p(3, -60, 12)]),
                ("b".to_owned(), Vec::new())
            ]
        );
        assert!(of_record(&paper[0], "Bravo").is_empty());
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    /// An in-process Plank serves the oracle like Paper did in S1: an operator subscribed
    /// three ticks earlier gets the `/setblock` cascade (six shape updates, then the
    /// six-neighbour update of the block), a player who is not an operator gets nothing.
    #[test]
    fn m9_plank_serves_neighbor_updates() {
        let setup = TickSetup::default().with_distances(2, 2);
        let server = TickServer::start(Kind::Plank, &setup).unwrap();
        let report = runtime()
            .block_on(async {
                let mut script = TickScript::start(&server, &["Alpha", "Bravo"])
                    .await?
                    .with_quiet(Duration::from_millis(200));
                script
                    .subscribe("Alpha", &[debug_subscription::NEIGHBOR_UPDATES])
                    .await?;
                script
                    .subscribe("Bravo", &[debug_subscription::NEIGHBOR_UPDATES])
                    .await?;
                script
                    .command_step("input", "setblock 2 -60 12 minecraft:redstone_block")
                    .await?;
                let record = script.records().last().unwrap().clone();
                let block = p(2, -60, 12);
                let expected = Expected::new().shapes(block).multi(block).build();
                compare(&expected, &of_record(&record, "Alpha"))?;
                anyhow::ensure!(of_record(&record, "Bravo").is_empty());
                // The events precede the block change they belong to.
                let lines = record.lines("Alpha");
                anyhow::ensure!(
                    lines.last().is_some_and(|l| !l.starts_with(LINE_PREFIX)),
                    "{lines:?}"
                );
                script.finish().await
            })
            .unwrap();
        server.stop().unwrap();
        assert!(report.get("input @Alpha").is_some());
    }
}
