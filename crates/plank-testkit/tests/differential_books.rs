//! Books against a throwaway Paper 26.3 and an in-process Plank, both frozen and driven with
//! `/tick step`: the same script runs on both and what the clients received must be equal.
//!
//! Only the book-relevant packets are rendered, as a sorted set per player and per case (the
//! two servers may send a packet in the neighbouring tick): `open_book` with its hand, the
//! `swing_animation` of the arm (the user does not get one: the client predicted it), the
//! window-0 `container_set_slot` with the whole stack (every component), the `set_equipment`
//! and item `set_entity_data` other players see of the held book, and `disconnect` with its
//! text.
//!
//! * [`books_open_write_sign`]: a book and quill is written and then signed by Alpha; the slot
//!   the client gets and Bravo's view of the hand are compared, then the signed book is opened
//!   from the main hand, swapped to the off hand and opened from there.
//! * [`books_too_large`]: an edit whose pages are over Paper's size allowance kicks Alpha.
//! * [`books_edited_too_quickly`]: a second edit less than 20 ticks after the first kicks.
//! * [`books_resolved_false`]: a written book from `/give` with `resolved:false` and a selector
//!   on its page, opened: Paper does not resolve it, so the item does not change.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_books::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    Disconnect, EditBook, EntityDataValue, InteractionHand, OpenBook, PlayerAction,
    PlayerActionKind, SetEntityData, SwingAnimation, UseItem,
};
use plank_protocol::types::VarInt;
use plank_protocol::{State, decode_exact};
use plank_testkit::client::Captured;
use plank_testkit::inventory_cases::{Report, encoded_text, side_by_side};
use plank_testkit::stacks;
use plank_testkit::tick_cases::{EntityLabels, Kind, TickScript, TickServer, TickSetup};
use plank_types::BlockPos;

const ALPHA: &str = "Alpha";
const BRAVO: &str = "Bravo";
/// How long a join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);
/// How long a kick may take to arrive after the packet that causes it.
const KICK_WAIT: Duration = Duration::from_secs(10);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

/// A script: runs on a started server and returns its rows.
type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

/// Starts a server of `kind` with `setup`, runs `script` on it and stops it.
fn run(kind: Kind, setup: &TickSetup, script: Script, started: Option<&dyn Fn()>) -> Report {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let report = runtime().block_on(script(&server));
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

/// Runs `script` on Paper and, at the same time, on Plank (once Paper is up) and fails with
/// every differing row.
fn differential(test: &str, setup: &TickSetup, script: Script) {
    let t0 = Instant::now();
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    );
    let paper_rows: BTreeMap<&str, &str> = paper
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let plank_rows: BTreeMap<&str, &str> = plank
        .rows
        .iter()
        .map(|(l, v)| (l.as_str(), v.as_str()))
        .collect();
    let mut problems: Vec<String> = Vec::new();
    for label in paper_rows.keys().chain(plank_rows.keys()) {
        let (a, b) = (paper_rows.get(label), plank_rows.get(label));
        if a != b {
            problems.push(format!(
                "{label}:\n  Paper: {}\n  Plank: {}",
                a.map_or("(none)", |v| *v),
                b.map_or("(none)", |v| *v)
            ));
        }
    }
    problems.sort();
    problems.dedup();
    println!(
        "{test}: Paper {} rows, Plank {} rows, {} differences, {:.1} s",
        paper.rows.len(),
        plank.rows.len(),
        problems.len(),
        t0.elapsed().as_secs_f64()
    );
    assert!(
        problems.is_empty(),
        "{test}: {} differences\n\n{}",
        problems.len(),
        problems.join("\n\n")
    );
}

// =============================================================================================
// Rendering
// =============================================================================================

/// One received packet as a book line, or `None` when it is not compared.
fn book_line(packet: &Captured, labels: &EntityLabels) -> Option<String> {
    if packet.state != State::Play {
        return None;
    }
    let body = packet.body.as_slice();
    let n = |id: i32| labels.label(id);
    match packet.id {
        cb::OPEN_BOOK => decode_exact::<OpenBook>(body)
            .ok()
            .map(|open| format!("open_book hand {}", open.hand.id())),
        cb::SWING_ANIMATION => decode_exact::<SwingAnimation>(body).ok().map(|swing| {
            format!(
                "swing {} hand {} type {} duration {}",
                n(swing.entity_id.0),
                swing.hand.0,
                swing.kind.0,
                swing.duration.0
            )
        }),
        cb::CONTAINER_SET_SLOT => stacks::decode_container_set_slot(body).ok().map(|set| {
            format!(
                "slot w{} s{} #{} {}",
                set.container_id.0,
                set.state_id.0,
                set.slot,
                encoded_text(&set.stack)
            )
        }),
        cb::SET_EQUIPMENT => {
            stacks::install();
            stacks::decode_set_equipment(body).ok().map(|equipment| {
                let entries: Vec<String> = equipment
                    .entries
                    .iter()
                    .map(|entry| format!("{}={}", entry.slot, encoded_text(&entry.stack)))
                    .collect();
                format!(
                    "equipment {} {}",
                    n(equipment.entity_id.0),
                    entries.join(" ")
                )
            })
        }
        cb::SET_ENTITY_DATA => decode_exact::<SetEntityData>(body).ok().and_then(|data| {
            let values: Vec<String> = data
                .items
                .iter()
                .filter_map(|item| match &item.value {
                    EntityDataValue::ItemStack(stack) => {
                        Some(format!("{}={}", item.index, encoded_text(stack)))
                    }
                    _ => None,
                })
                .collect();
            (!values.is_empty()).then(|| {
                format!(
                    "entity_data {} [{}]",
                    n(data.entity_id.0),
                    values.join(", ")
                )
            })
        }),
        cb::DISCONNECT => decode_exact::<Disconnect>(body)
            .ok()
            .map(|disconnect| format!("disconnect {:?}", disconnect.reason.to_plain_string())),
        _ => None,
    }
}

/// The compared lines of `name` in record `index`.
fn lines(s: &TickScript<'_>, index: usize, name: &str) -> Vec<String> {
    let record = &s.records()[index];
    let Some(step) = record.player(name) else {
        return Vec::new();
    };
    let Some(player) = s.players().iter().find(|p| p.name == name) else {
        return Vec::new();
    };
    let labels = s.labels();
    player
        .session
        .trace()
        .packets
        .get(step.start..step.end)
        .unwrap_or_default()
        .iter()
        .filter_map(|packet| book_line(packet, labels))
        .collect()
}

/// One row per player with the sorted set of book lines in records `from..to`; fails when a
/// player in `must` recorded nothing (two empty traces are equal but prove nothing).
fn window(
    s: &TickScript<'_>,
    report: &mut Report,
    from: usize,
    to: usize,
    title: &str,
    must: &[&str],
) -> Result<BTreeMap<String, Vec<String>>> {
    let mut by_player: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for name in [ALPHA, BRAVO] {
        let mut found: Vec<String> = (from..to).flat_map(|i| lines(s, i, name)).collect();
        found.sort();
        if must.contains(&name) {
            ensure!(!found.is_empty(), "{title}: {name} recorded nothing");
        }
        report.put(
            format!("{title} @{name}"),
            if found.is_empty() {
                "-".to_owned()
            } else {
                found.join(" | ")
            },
        );
        by_player.insert(name.to_owned(), found);
    }
    Ok(by_player)
}

// =============================================================================================
// The scripts
// =============================================================================================

/// Joins both players, sets the flat world up and settles the chunks.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut s = TickScript::start(server, &[ALPHA, BRAVO]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.commands(&[
        "gamemode survival Alpha",
        "gamemode survival Bravo",
        "tp Alpha 0.5 -60 0.5 0 0",
        "tp Bravo 2.5 -60 0.5 0 0",
        "time set 6000",
        "difficulty peaceful",
    ])
    .await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    Ok(s)
}

/// Sends `packet` from `player` and records it as `label`.
async fn act<P: plank_protocol::Packet + plank_protocol::Encode>(
    s: &mut TickScript<'_>,
    player: &str,
    label: &str,
    packet: &P,
) -> Result<()> {
    let marks = s.begin();
    s.session(player)?.send(packet).await?;
    s.end(label, &marks).await?;
    Ok(())
}

/// Sends `packet` from `player`, expects the server to kick it, and puts the book lines of
/// its trace since the send as one row. The settle fails on the closed connection, so the
/// trace is read directly.
async fn expect_kick<P: plank_protocol::Packet + plank_protocol::Encode>(
    s: &mut TickScript<'_>,
    report: &mut Report,
    player: &str,
    label: &str,
    packet: &P,
) -> Result<()> {
    let index = s
        .players()
        .iter()
        .position(|p| p.name == player)
        .with_context(|| format!("no player {player} in the script"))?;
    let start = s.players()[index].session.mark();
    s.session(player)?.send(packet).await?;
    // The wait and the settle may end with the closed connection: the trace decides.
    let _ = s
        .session(player)?
        .pump_until(KICK_WAIT, &mut |trace| {
            trace
                .packets
                .iter()
                .skip(start)
                .any(|p| p.state == State::Play && p.id == cb::DISCONNECT)
        })
        .await;
    let _ = s.settle().await;
    let labels = s.labels();
    let lines: Vec<String> = s.players()[index]
        .session
        .trace()
        .packets
        .get(start..)
        .unwrap_or_default()
        .iter()
        .filter_map(|packet| book_line(packet, labels))
        .collect();
    ensure!(
        lines.iter().any(|line| line.starts_with("disconnect ")),
        "{label}: no kick within {KICK_WAIT:?}: {lines:?}"
    );
    report.put(format!("{label} @{player}"), lines.join(" | "));
    Ok(())
}

fn use_item(hand: InteractionHand, sequence: i32) -> UseItem {
    UseItem {
        hand,
        sequence: VarInt(sequence),
        yaw: 0.0,
        pitch: 0.0,
    }
}

/// A book and quill is written, signed, then the signed book opened from each hand.
async fn open_write_sign_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    let mut report = Report::default();
    s.commands(&["clear Alpha", "give Alpha minecraft:writable_book 1"])
        .await?;
    s.steps("settle", 5).await?;

    // Write: the pages replace the writable content, the slot goes to the client.
    let from = s.records().len();
    act(
        &mut s,
        ALPHA,
        "write",
        &EditBook {
            slot: VarInt(0),
            pages: vec!["first page".to_owned(), "second page".to_owned()],
            title: None,
        },
    )
    .await?;
    s.steps("after write", 2).await?;
    let to = s.records().len();
    let seen = window(&s, &mut report, from, to, "write", &[ALPHA])?;
    ensure!(
        seen[ALPHA].iter().any(|l| l.starts_with("slot ")),
        "the written pages never reached the client"
    );
    ensure!(
        seen[ALPHA]
            .iter()
            .any(|l| l.contains("writable_book_content")),
        "the written pages are not in the sent stack: {seen:?}"
    );

    // Sign, 20 ticks later (the edit rate limit): the stack becomes a written book.
    s.steps("wait", 20).await?;
    let from = s.records().len();
    act(
        &mut s,
        ALPHA,
        "sign",
        &EditBook {
            slot: VarInt(0),
            pages: vec!["final page".to_owned()],
            title: Some("My Title".to_owned()),
        },
    )
    .await?;
    s.steps("after sign", 3).await?;
    let to = s.records().len();
    let seen = window(&s, &mut report, from, to, "sign", &[ALPHA, BRAVO])?;
    ensure!(
        seen[ALPHA]
            .iter()
            .any(|l| l.contains("written_book_content") && l.contains("My Title")),
        "the signed book never reached the client: {seen:?}"
    );
    ensure!(
        seen[BRAVO].iter().any(|l| l.contains("final page")),
        "the other player never saw the signed book in the hand: {seen:?}"
    );

    // Open from the main hand.
    let from = s.records().len();
    act(
        &mut s,
        ALPHA,
        "open main",
        &use_item(InteractionHand::MainHand, 1),
    )
    .await?;
    s.steps("after open main", 2).await?;
    let to = s.records().len();
    let seen = window(&s, &mut report, from, to, "open main hand", &[ALPHA, BRAVO])?;
    ensure!(
        seen[ALPHA].iter().any(|l| l == "open_book hand 0"),
        "the main hand book did not open: {seen:?}"
    );

    // Swap the hands and open from the off hand.
    act(
        &mut s,
        ALPHA,
        "swap",
        &PlayerAction {
            action: PlayerActionKind::SwapItemWithOffhand,
            pos: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: VarInt(2),
        },
    )
    .await?;
    s.steps("after swap", 2).await?;
    let from = s.records().len();
    act(
        &mut s,
        ALPHA,
        "open off hand",
        &use_item(InteractionHand::OffHand, 3),
    )
    .await?;
    s.steps("after open off hand", 2).await?;
    let to = s.records().len();
    let seen = window(&s, &mut report, from, to, "open off hand", &[ALPHA, BRAVO])?;
    ensure!(
        seen[ALPHA].iter().any(|l| l == "open_book hand 1"),
        "the off hand book did not open: {seen:?}"
    );

    // A book and quill in the off hand (slot 40): written and signed there too.
    s.commands(&[
        "clear Alpha",
        "item replace entity Alpha weapon.offhand with minecraft:writable_book 1",
    ])
    .await?;
    s.steps("wait off hand", 21).await?;
    let from = s.records().len();
    act(
        &mut s,
        ALPHA,
        "write off hand",
        &EditBook {
            slot: VarInt(40),
            pages: vec!["off page".to_owned()],
            title: None,
        },
    )
    .await?;
    s.steps("after write off hand", 2).await?;
    let to = s.records().len();
    let seen = window(&s, &mut report, from, to, "write off hand", &[ALPHA, BRAVO])?;
    ensure!(
        seen[ALPHA]
            .iter()
            .any(|l| l.starts_with("slot w0") && l.contains("#45") && l.contains("off page")),
        "the off hand pages never reached the client: {seen:?}"
    );

    s.steps("wait sign off hand", 20).await?;
    let from = s.records().len();
    act(
        &mut s,
        ALPHA,
        "sign off hand",
        &EditBook {
            slot: VarInt(40),
            pages: vec!["off final".to_owned()],
            title: Some("Off Title".to_owned()),
        },
    )
    .await?;
    s.steps("after sign off hand", 3).await?;
    let to = s.records().len();
    let seen = window(&s, &mut report, from, to, "sign off hand", &[ALPHA, BRAVO])?;
    ensure!(
        seen[ALPHA]
            .iter()
            .any(|l| l.contains("written_book_content") && l.contains("Off Title")),
        "the off hand book was not signed: {seen:?}"
    );
    ensure!(
        seen[BRAVO]
            .iter()
            .any(|l| l.contains("equipment") && l.contains("off final")),
        "the second player did not see the off hand book: {seen:?}"
    );

    s.finish().await?;
    Ok(report)
}

/// An edit over Paper's size allowance kicks, with Paper's text.
async fn too_large_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    let mut report = Report::default();
    s.commands(&["clear Alpha", "give Alpha minecraft:writable_book 1"])
        .await?;
    // Past the edit rate limit, so only the size check can fire.
    s.steps("wait", 25).await?;

    expect_kick(
        &mut s,
        &mut report,
        ALPHA,
        "too large",
        &EditBook {
            slot: VarInt(0),
            pages: vec!["é".repeat(1024); 5],
            title: None,
        },
    )
    .await?;

    let _ = s.finish().await;
    Ok(report)
}

/// A second edit less than 20 ticks after the first kicks, with `CraftBukkit`'s text.
async fn too_quickly_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    let mut report = Report::default();
    s.commands(&["clear Alpha", "give Alpha minecraft:writable_book 1"])
        .await?;
    s.steps("wait", 25).await?;

    // The first edit passes and starts the delay. Only the server's own echo of the edited
    // slot is awaited before the second, so no command and no quiet stands between them.
    let mark = s.session(ALPHA)?.mark();
    s.session(ALPHA)?
        .send(&EditBook {
            slot: VarInt(0),
            pages: vec!["one".to_owned()],
            title: None,
        })
        .await?;
    let echoed = s
        .session(ALPHA)?
        .pump_until(KICK_WAIT, &mut |trace| {
            trace
                .packets
                .iter()
                .skip(mark)
                .any(|p| p.state == State::Play && p.id == cb::CONTAINER_SET_SLOT)
        })
        .await?;
    ensure!(echoed, "first edit: the edited slot never came back");
    // Immediately again: less than 20 ticks after the first edit.
    expect_kick(
        &mut s,
        &mut report,
        ALPHA,
        "second edit",
        &EditBook {
            slot: VarInt(0),
            pages: vec!["two".to_owned()],
            title: None,
        },
    )
    .await?;

    let _ = s.finish().await;
    Ok(report)
}

/// A written book with `resolved:false` and a selector page, opened: Paper does not resolve
/// it, so the item does not change and no slot is sent.
async fn resolved_false_script(server: &TickServer) -> Result<Report> {
    let mut s = start(server).await?;
    let mut report = Report::default();
    s.commands(&[
        "clear Alpha",
        "give Alpha minecraft:written_book[minecraft:written_book_content={title:\"Sel\",author:\"A\",pages:[{selector:\"@p\"}],resolved:false}] 1",
    ])
    .await?;
    s.steps("settle", 5).await?;

    let from = s.records().len();
    act(
        &mut s,
        ALPHA,
        "open",
        &use_item(InteractionHand::MainHand, 1),
    )
    .await?;
    s.steps("after open", 3).await?;
    let to = s.records().len();
    let seen = window(&s, &mut report, from, to, "unresolved book", &[ALPHA])?;
    ensure!(
        seen[ALPHA].iter().any(|l| l == "open_book hand 0"),
        "the unresolved book did not open: {seen:?}"
    );
    ensure!(
        !seen[ALPHA].iter().any(|l| l.starts_with("slot ")),
        "the unresolved book was sent back changed: {seen:?}"
    );

    s.finish().await?;
    Ok(report)
}

fn open_write_sign(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(open_write_sign_script(server))
}

fn too_large(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(too_large_script(server))
}

fn too_quickly(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(too_quickly_script(server))
}

fn resolved_false(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(resolved_false_script(server))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn books_open_write_sign() {
    differential("books_open_write_sign", &setup(), open_write_sign);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn books_too_large() {
    differential("books_too_large", &setup(), too_large);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn books_edited_too_quickly() {
    differential("books_edited_too_quickly", &setup(), too_quickly);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn books_resolved_false() {
    differential("books_resolved_false", &setup(), resolved_false);
}
