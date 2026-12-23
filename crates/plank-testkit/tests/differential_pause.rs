//! A server paused because it is empty (`pause-when-empty-seconds`), and a tamed animal's death
//! message, against a throwaway Paper: each script runs on Paper and on an in-process Plank and
//! produces the same lines.
//!
//! The empty server's game time stands still; a join completes anyway and the game goes on; a
//! tamed wolf killed by a command tells its owner; after the owner left, the server pauses
//! again and takes the next join.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_pause::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::fmt::Write as _;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use plank_data::GameVersion;
use plank_nbt::Tag;
use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_testkit::client::{LoginOptions, Session};
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::rcon::Rcon;
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup};
use plank_types::offline_uuid;

use crate::differential_mobs::uuid_ints;

/// Seconds the empty server waits before it pauses.
const PAUSE_AFTER: u64 = 3;

/// Long enough for the pause to have begun.
const SETTLE: Duration = Duration::from_secs(PAUSE_AFTER + 9);

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn paused_join_and_pet_death_26_3() {
    compare(GameVersion::V26_3);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn paused_join_and_pet_death_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    compare(GameVersion::V26_4);
}

fn compare(version: GameVersion) {
    let mut setup = TickSetup::default()
        .with_paper_property("pause-when-empty-seconds", &PAUSE_AFTER.to_string());
    setup.version = version;
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, &setup, || started.now()),
        || run(Kind::Plank, &setup, || {}),
    );
    let (paper, plank) = (paper.expect("Paper"), plank.expect("Plank"));
    println!("Paper:\n{}\nPlank:\n{}", paper.join("\n"), plank.join("\n"));
    assert_eq!(paper, plank);
}

fn run(kind: Kind, setup: &TickSetup, started: impl FnOnce()) -> Result<Vec<String>> {
    let server = TickServer::start(kind, setup)?;
    started();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(script(&server))
}

fn game_time(rcon: &mut Rcon) -> Result<i64> {
    let answer = rcon.command("time query gametime")?;
    answer
        .split(|c: char| !c.is_ascii_digit())
        .rfind(|part| !part.is_empty())
        .and_then(|part| part.parse().ok())
        .with_context(|| format!("no game time in {answer:?}"))
}

/// Whether the game time stands still over two seconds, and its value.
async fn stands_still(rcon: &mut Rcon) -> Result<(bool, i64)> {
    let before = game_time(rcon)?;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let after = game_time(rcon)?;
    Ok((before == after, after))
}

async fn join(server: &TickServer) -> Result<Session> {
    let login = LoginOptions::for_version(server.addr(), server.version);
    let mut session = tokio::time::timeout(
        Duration::from_secs(90),
        Session::join_login(server.addr(), "Alpha", &login),
    )
    .await
    .context("the join did not complete")??;
    session.wait_ready().await?;
    Ok(session)
}

/// `tag` with its compound keys in order.
fn canonical(tag: &Tag, out: &mut String) {
    match tag {
        Tag::Compound(compound) => {
            let mut entries: Vec<_> = compound.iter().collect();
            entries.sort_by_key(|(key, _)| *key);
            out.push('{');
            for (key, value) in entries {
                let _ = write!(out, "{key}:");
                canonical(value, out);
                out.push(',');
            }
            out.push('}');
        }
        Tag::List(list) => {
            out.push('[');
            for value in list {
                canonical(value, out);
                out.push(',');
            }
            out.push(']');
        }
        other => {
            let _ = write!(out, "{other:?}");
        }
    }
}

/// The death messages the session received.
fn death_messages(session: &Session) -> Result<Vec<String>> {
    let mut messages = Vec::new();
    for packet in session.trace().in_state(State::Play) {
        if packet.id != cb::SYSTEM_CHAT {
            continue;
        }
        let (tag, _) = plank_nbt::from_network_bytes(&packet.body)?;
        let mut text = String::new();
        canonical(&tag.context("an empty system chat")?, &mut text);
        if text.contains("death.") {
            messages.push(text);
        }
    }
    Ok(messages)
}

async fn script(server: &TickServer) -> Result<Vec<String>> {
    let mut rcon = server.connect()?;
    let mut lines = Vec::new();
    tokio::time::sleep(SETTLE).await;
    let (still, paused_at) = stands_still(&mut rcon).await?;
    lines.push(format!("empty: time stands still = {still}"));

    let mut alpha = join(server).await?;
    lines.push("join on the paused server: completed".to_owned());
    let joined_at = game_time(&mut rcon)?;
    alpha.pump_for(Duration::from_secs(3)).await?;
    let later = game_time(&mut rcon)?;
    lines.push(format!("time goes on = {}", later > joined_at));
    lines.push(format!(
        "no time passed while empty = {}",
        joined_at - paused_at < 200
    ));

    let owner = uuid_ints(offline_uuid("Alpha"));
    rcon.command(&format!(
        "summon minecraft:wolf 2.5 -60 2.5 {{Owner:{owner},UUID:[I;1,2,3,4],NoAI:1b,CustomName:\"Rex\"}}"
    ))?;
    alpha.pump_for(Duration::from_secs(2)).await?;
    rcon.command("kill @e[type=minecraft:wolf]")?;
    alpha.pump_for(Duration::from_secs(2)).await?;
    let deaths = death_messages(&alpha)?;
    ensure!(!deaths.is_empty(), "no death message");
    for message in deaths {
        lines.push(format!("owner reads: {message}"));
    }

    alpha.disconnect().await?;
    tokio::time::sleep(SETTLE).await;
    let (still, _) = stands_still(&mut rcon).await?;
    lines.push(format!("empty again: time stands still = {still}"));
    let again = join(server).await?;
    lines.push("join after the second pause: completed".to_owned());
    again.disconnect().await?;
    Ok(lines)
}
