//! What a packet handler does, against a throwaway Paper and an in-process Plank, both
//! frozen and driven with `/tick step`, in both releases:
//!
//! * a survival break of a block the piglins guard angers a piglin beside the digger;
//! * a dead player's dig, hotbar change and movement do nothing and are not acknowledged.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_handler_rules::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::future::Future;
use std::pin::Pin;

use anyhow::{Result, ensure};
use plank_data::GameVersion;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    MovePlayerPos, PlayerAction, PlayerActionKind, SetCarriedItem,
};
use plank_protocol::types::VarInt;
use plank_testkit::inventory_cases::{Report, side_by_side};
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
use plank_types::BlockPos;

const ALPHA: &str = "Alpha";

type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

fn run(kind: Kind, version: GameVersion, script: Script) -> Report {
    let mut setup = TickSetup::default().with_operators(&[ALPHA]);
    setup.version = version;
    let server =
        TickServer::start(kind, &setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let report = runtime.block_on(script(&server));
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

fn differential(version: GameVersion, script: Script) {
    if version == GameVersion::V26_4 {
        plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    }
    let (paper, plank) = side_by_side(
        |_started| run(Kind::Paper, version, script),
        || run(Kind::Plank, version, script),
    );
    println!("Paper: {:?}\nPlank: {:?}", paper.rows, plank.rows);
    assert_eq!(paper.rows, plank.rows);
}

/// Starts to dig `pos`.
async fn start_digging(s: &mut TickScript<'_>, pos: BlockPos) -> Result<()> {
    let dig = PlayerAction {
        action: PlayerActionKind::StartDestroyBlock,
        pos,
        face: 1,
        sequence: VarInt(1),
    };
    s.session(ALPHA)?.send(&dig).await
}

async fn guarded_block_script(server: &TickServer) -> Result<Report> {
    const ANGER: &str =
        r#"data get entity @e[type=piglin,limit=1] Brain.memories."minecraft:angry_at""#;
    let mut report = Report::default();
    let mut s = TickScript::start(server, &[ALPHA]).await?;
    s.commands(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 6000",
        "setblock 2 -60 0 gold_block",
        // A golden helmet keeps the piglin calm; haste makes the break instant.
        "item replace entity Alpha armor.head with golden_helmet",
        "item replace entity Alpha weapon.mainhand with netherite_pickaxe",
        "effect give Alpha haste 100000 255 true",
        "summon piglin 4.5 -60 2.5 {IsImmuneToZombification:1b,PersistenceRequired:1b}",
    ])
    .await?;
    s.steps("settle", 20).await?;
    let before = s.command(ANGER).await?;
    report.put("angry before", before.contains("entity data").to_string());
    start_digging(&mut s, BlockPos::new(2, -60, 0)).await?;
    s.steps("break", 2).await?;
    let broken = s.command("execute if block 2 -60 0 air").await?;
    ensure!(broken.contains("passed"), "the block stands: {broken}");
    let after = s.command(ANGER).await?;
    if s.kind() == Kind::Paper {
        // The scene shows nothing if Paper's piglin was not angered by the break.
        ensure!(!before.contains("entity data"), "already angry: {before}");
        ensure!(after.contains("entity data"), "not angry: {after}");
    }
    report.put("angry after", after.contains("entity data").to_string());
    Ok(report)
}

async fn dead_player_script(server: &TickServer) -> Result<Report> {
    let mut report = Report::default();
    let mut s = TickScript::start(server, &[ALPHA]).await?;
    s.commands(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "setblock 2 -60 0 stone",
    ])
    .await?;
    s.steps("settle", 5).await?;
    // The bot must not press the respawn button.
    s.session(ALPHA)?.stay_dead();
    s.command("kill Alpha").await?;
    s.steps("die", 3).await?;
    let mark = s.session(ALPHA)?.mark();
    start_digging(&mut s, BlockPos::new(2, -60, 0)).await?;
    let session = s.session(ALPHA)?;
    session.send(&SetCarriedItem { slot: 3 }).await?;
    session
        .send(&MovePlayerPos {
            x: 1.0,
            y: -60.0,
            z: 0.5,
            flags: 1,
        })
        .await?;
    s.steps("packets", 3).await?;
    let acks = s
        .session(ALPHA)?
        .trace()
        .packets
        .iter()
        .skip(mark)
        .filter(|p| p.state == plank_protocol::State::Play && p.id == cb::BLOCK_CHANGED_ACK)
        .count();
    let health = s.command("data get entity Alpha Health").await?;
    if s.kind() == Kind::Paper {
        ensure!(health.ends_with(": 0.0f"), "Alpha is not dead: {health}");
        ensure!(
            acks == 0,
            "a dead player's dig was acknowledged {acks} times"
        );
    }
    report.put("health", health);
    report.put("acknowledgements", acks.to_string());
    for (label, command) in [
        ("block", "execute if block 2 -60 0 stone"),
        ("selected slot", "data get entity Alpha SelectedItemSlot"),
        ("position", "data get entity Alpha Pos"),
    ] {
        let answer = s.command(command).await?;
        if s.kind() == Kind::Paper {
            ensure!(
                answer.contains("passed") || answer.contains("entity data"),
                "{label}: {answer}"
            );
        }
        report.put(label, answer);
    }
    Ok(report)
}

fn guarded_block(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(guarded_block_script(server))
}

fn dead_player(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(dead_player_script(server))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mined_guarded_block_26_3() {
    differential(GameVersion::V26_3, guarded_block);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mined_guarded_block_26_4() {
    differential(GameVersion::V26_4, guarded_block);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dead_player_packets_26_3() {
    differential(GameVersion::V26_3, dead_player);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dead_player_packets_26_4() {
    differential(GameVersion::V26_4, dead_player);
}
