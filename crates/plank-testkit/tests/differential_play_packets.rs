//! The small play packets against a throwaway Paper 26.3 and an in-process Plank, both
//! frozen and driven with `/tick step`: the same script runs on both and what the
//! clients received must be equal.
//!
//! * `seen_advancements` (opening a root tab selects it, a non-root tab clears it),
//! * `change_game_mode` (the gamemaster check, the game event and the feedback),
//! * `change_difficulty` (Paper never applies a client's difficulty) and
//!   `lock_difficulty` (gamemasters only),
//! * `teleport_to_entity` (only a spectator teleports, to the named entity).
//!
//! Alpha is an operator, Bravo is not.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_play_packets::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::time::Instant;

use anyhow::{Context, Result, ensure};
use plank_protocol::State;
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    ChangeDifficulty, ChangeGameMode, GameEvent, LockDifficulty, PlayerPosition, SeenAdvancements,
    SelectAdvancementsTab, ServerboundChangeDifficulty, TeleportToEntity, game_event,
    seen_advancements_action,
};
use plank_protocol::types::VarInt;
use plank_protocol::{Decode, Encode};
use plank_testkit::inventory_cases::{Report, side_by_side};
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
use plank_types::{GameProfile, Identifier};

const ALPHA: &str = "Alpha";
const BRAVO: &str = "Bravo";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

fn run(kind: Kind, script: Script) -> Report {
    let setup = TickSetup::default().with_operators(&[ALPHA]);
    let server =
        TickServer::start(kind, &setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    let report = runtime().block_on(script(&server));
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

fn differential(test: &str, script: Script) {
    let t0 = Instant::now();
    let (paper, plank) = side_by_side(
        |_started| run(Kind::Paper, script),
        || run(Kind::Plank, script),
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

/// Sends `packet` from `player` and records it as `label`.
async fn act<P: plank_protocol::Packet + Encode>(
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

/// Where `name`'s trace stands now.
fn mark_of(s: &TickScript<'_>, name: &str) -> usize {
    s.players()
        .iter()
        .find(|p| p.name == name)
        .map_or(0, |p| p.session.mark())
}

/// The packets `name` received since `from`, decoded as `T` at packet id `id`.
fn decoded_since<T: Decode>(s: &TickScript<'_>, name: &str, from: usize, id: i32) -> Vec<T> {
    let Some(player) = s.players().iter().find(|p| p.name == name) else {
        return Vec::new();
    };
    player
        .session
        .trace()
        .packets
        .get(from..)
        .unwrap_or_default()
        .iter()
        .filter(|p| p.state == State::Play && p.id == id)
        .filter_map(|p| decode_exact::<T>(&p.body).ok())
        .collect()
}

/// The position of a `data get entity ... Pos` answer (`[2.5d, -51.0d, 0.5d]`).
fn answer_pos(answer: &str) -> Option<[f64; 3]> {
    let start = answer.find('[')?;
    let end = start + answer[start..].find(']')?;
    let mut values = answer[start + 1..end]
        .split(',')
        .filter_map(|word| word.trim().trim_end_matches(['f', 'd']).parse::<f64>().ok());
    Some([values.next()?, values.next()?, values.next()?])
}

fn opened(tab: &str) -> SeenAdvancements {
    SeenAdvancements {
        action: VarInt(seen_advancements_action::OPENED_TAB),
        tab: Some(Identifier::parse(tab).unwrap()),
    }
}

async fn play_packets_script(server: &TickServer) -> Result<Report> {
    let mut report = Report::default();
    let mut s = TickScript::start(server, &[ALPHA, BRAVO]).await?;
    s.commands(&[
        "gamemode survival Alpha",
        "gamemode survival Bravo",
        "tp Alpha 0.5 -60 0.5 0 0",
        "tp Bravo 2.5 -60 0.5 0 0",
        "time set 6000",
    ])
    .await?;
    s.steps("settle", 5).await?;

    // seen_advancements: a root tab is selected, a non-root one clears the selection.
    let mark = mark_of(&s, ALPHA);
    act(
        &mut s,
        ALPHA,
        "open root tab",
        &opened("minecraft:story/root"),
    )
    .await?;
    let tabs: Vec<SelectAdvancementsTab> =
        decoded_since(&s, ALPHA, mark, cb::SELECT_ADVANCEMENTS_TAB);
    ensure!(tabs.len() == 1, "opening the root tab selected {tabs:?}");
    report.put(
        "select tab after the root",
        match &tabs[0].tab {
            Some(tab) => tab.to_string(),
            None => "(none)".to_owned(),
        },
    );
    act(
        &mut s,
        ALPHA,
        "open root tab again",
        &opened("minecraft:story/root"),
    )
    .await?;
    let tabs: Vec<SelectAdvancementsTab> =
        decoded_since(&s, ALPHA, mark, cb::SELECT_ADVANCEMENTS_TAB);
    report.put(
        "select tabs after reopening the root",
        tabs.len().to_string(),
    );
    act(
        &mut s,
        ALPHA,
        "open a child tab",
        &opened("minecraft:story/mine_stone"),
    )
    .await?;
    let tabs: Vec<SelectAdvancementsTab> =
        decoded_since(&s, ALPHA, mark, cb::SELECT_ADVANCEMENTS_TAB);
    ensure!(
        tabs.last().is_some_and(|tab| tab.tab.is_none()),
        "a non-root tab did not clear the selection: {tabs:?}"
    );
    report.put("select tab after a child", "(none)");

    // change_game_mode: Bravo has no gamemaster rights, Alpha does.
    let bravo_mark = mark_of(&s, BRAVO);
    act(
        &mut s,
        BRAVO,
        "bravo asks for spectator",
        &ChangeGameMode { mode: VarInt(3) },
    )
    .await?;
    let events: Vec<GameEvent> = decoded_since::<GameEvent>(&s, BRAVO, bravo_mark, cb::GAME_EVENT)
        .into_iter()
        .filter(|event| event.event == game_event::CHANGE_GAME_MODE)
        .collect();
    ensure!(
        events.is_empty(),
        "a non-operator changed game mode: {events:?}"
    );
    report.put("non-operator game mode events", events.len().to_string());
    let alpha_mark = mark_of(&s, ALPHA);
    act(
        &mut s,
        ALPHA,
        "alpha asks for spectator",
        &ChangeGameMode { mode: VarInt(3) },
    )
    .await?;
    let events: Vec<GameEvent> = decoded_since(&s, ALPHA, alpha_mark, cb::GAME_EVENT);
    let modes: Vec<f32> = events
        .iter()
        .filter(|event| event.event == game_event::CHANGE_GAME_MODE)
        .map(|event| event.param)
        .collect();
    ensure!(modes == [3.0], "the operator's switch gave {modes:?}");
    report.put("operator game mode events", modes.len().to_string());

    // teleport_to_entity: Alpha is a spectator now and Bravo stands nearby.
    let bravo_answer = s.command("data get entity Bravo Pos").await?;
    let bravo_pos =
        answer_pos(&bravo_answer).with_context(|| format!("Bravo's position: {bravo_answer:?}"))?;
    let alpha_mark = mark_of(&s, ALPHA);
    act(
        &mut s,
        ALPHA,
        "spectator teleports to Bravo",
        &TeleportToEntity {
            entity: GameProfile::offline(BRAVO).id,
        },
    )
    .await?;
    let teleports: Vec<PlayerPosition> = decoded_since(&s, ALPHA, alpha_mark, cb::PLAYER_POSITION);
    let last = teleports
        .last()
        .with_context(|| "the spectator teleport sent no position")?;
    ensure!(
        (last.x - bravo_pos[0]).abs() < 1.0e-6
            && (last.y - bravo_pos[1]).abs() < 1.0e-6
            && (last.z - bravo_pos[2]).abs() < 1.0e-6,
        "the spectator landed at {},{},{} not Bravo's {bravo_pos:?}",
        last.x,
        last.y,
        last.z
    );
    report.put("spectator teleported to Bravo", "yes");
    act(
        &mut s,
        ALPHA,
        "alpha back to survival",
        &ChangeGameMode { mode: VarInt(0) },
    )
    .await?;
    let alpha_mark = mark_of(&s, ALPHA);
    act(
        &mut s,
        ALPHA,
        "survival asks to teleport to Bravo",
        &TeleportToEntity {
            entity: GameProfile::offline(BRAVO).id,
        },
    )
    .await?;
    let teleports: Vec<PlayerPosition> = decoded_since(&s, ALPHA, alpha_mark, cb::PLAYER_POSITION);
    ensure!(
        teleports.is_empty(),
        "a non-spectator teleported: {teleports:?}"
    );
    report.put("non-spectator teleports", teleports.len().to_string());

    // change_difficulty never applies (Paper); lock_difficulty is for gamemasters.
    let alpha_mark = mark_of(&s, ALPHA);
    let bravo_mark = mark_of(&s, BRAVO);
    act(
        &mut s,
        ALPHA,
        "operator asks for hard",
        &ServerboundChangeDifficulty {
            difficulty: VarInt(3),
        },
    )
    .await?;
    let changes: Vec<ChangeDifficulty> =
        decoded_since(&s, ALPHA, alpha_mark, cb::CHANGE_DIFFICULTY);
    ensure!(
        changes.is_empty(),
        "a client difficulty change applied: {changes:?}"
    );
    report.put("client difficulty changes", changes.len().to_string());
    act(
        &mut s,
        BRAVO,
        "bravo locks",
        &LockDifficulty { locked: true },
    )
    .await?;
    let changes: Vec<ChangeDifficulty> =
        decoded_since(&s, BRAVO, bravo_mark, cb::CHANGE_DIFFICULTY);
    ensure!(changes.is_empty(), "a non-operator locked: {changes:?}");
    report.put("non-operator locks", changes.len().to_string());
    act(
        &mut s,
        ALPHA,
        "alpha locks",
        &LockDifficulty { locked: true },
    )
    .await?;
    let changes: Vec<ChangeDifficulty> =
        decoded_since(&s, ALPHA, alpha_mark, cb::CHANGE_DIFFICULTY);
    ensure!(
        changes.len() == 1 && changes[0].locked,
        "the lock broadcast: {changes:?}"
    );
    report.put(
        "difficulty after the ignored change and the lock",
        changes[0].difficulty.0.to_string(),
    );
    let bravo_changes: Vec<ChangeDifficulty> =
        decoded_since(&s, BRAVO, bravo_mark, cb::CHANGE_DIFFICULTY);
    ensure!(
        bravo_changes.len() == 1 && bravo_changes[0].locked,
        "the watcher did not get the lock: {bravo_changes:?}"
    );
    report.put("watcher lock broadcasts", bravo_changes.len().to_string());
    Ok(report)
}

fn play_packets(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(play_packets_script(server))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn small_play_packets() {
    differential("play_packets_small", play_packets);
}
