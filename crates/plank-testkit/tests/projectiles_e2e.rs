//! M10b W4-SQb: projectiles end to end on an in-process Plank (M10b design §4): arrows and a
//! cloud saved, stopped and restarted half-way must continue exactly as without a break, a
//! thrown pearl stays with its owner across a relog and a crossbow charged by a player is
//! still charged afterwards.
//!
//! * [`restart_arrow_in_flight_continues`]: an arrow summoned in the air; saved after 5 steps,
//!   it lands in the same step with the same snapshots and event lines as the run without a
//!   break.
//! * [`restart_arrow_in_ground_continues`]: an arrow stuck in the floor with `life` 1180; the
//!   saved `life`, `inGround` and block state bring it down in the same step.
//! * [`restart_cloud_mid_life_continues`]: an area effect cloud with a wait time, a shrinking
//!   radius and a duration; its age, radius and duration are saved and it disappears in the
//!   same step.
//! * [`pearl_relog_in_flight_continues`]: a survival player throws a pearl at a wall, quits
//!   with it in flight and joins again: the pearl is gone while the player is away (it is in
//!   the player's file), comes back where and how it was and teleports its owner on impact.
//! * [`crossbow_charge_survives_a_relog`]: a crossbow charged by a player is still charged
//!   after the player quit and joined again; the next use shoots the arrow.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^projectiles_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use plank_nbt::Compound;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{InteractionHand, PlayerActionKind};
use plank_testkit::client::Session;
use plank_testkit::tick_cases::{
    EntityRender, Kind, OPERATOR_LEVEL, RenderOptions, TickScript, TickServer, TickSetup,
    entity_tags, entity_text, projectile_event_lines,
};
use plank_types::{BlockPos, ChunkPos};

/// The in-process server answers within milliseconds.
const QUIET: Duration = Duration::from_millis(200);

/// The chunks every scene reads back (the scenes stay within them).
const CHUNKS: [ChunkPos; 4] = [
    ChunkPos::new(-1, -1),
    ChunkPos::new(-1, 0),
    ChunkPos::new(0, -1),
    ChunkPos::new(0, 0),
];

/// The keys compared across the restarts.
const KEYS: &[&str] = &[
    "Pos",
    "Motion",
    "Rotation",
    "OnGround",
    "inGround",
    "inBlockState",
    "life",
    "shake",
    "crit",
    "pickup",
    "PierceLevel",
    "HasBeenShot",
    "LeftOwner",
    "Age",
    "Radius",
    "RadiusPerTick",
    "Duration",
    "WaitTime",
    "ReapplicationDelay",
    "potion_contents",
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default()
        .with_distances(2, 2)
        .with_operators(&["Delta"])
}

/// Joins Alpha (creative, frozen, far from every scene) and waits for the chunks.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut script = TickScript::start(server, &["Alpha"])
        .await?
        .with_quiet(QUIET);
    script.settle_chunks(Duration::from_secs(1)).await?;
    script.set_options(RenderOptions {
        pitch: false,
        debug_events: false,
    });
    script.set_entities(EntityRender::PROJECTILES);
    script.set_movement_quiet(true);
    script.command("gamemode creative Alpha").await?;
    script.command("tp Alpha 0.5 -60 -6.5 0 0").await?;
    Ok(script)
}

/// Runs `commands` between ticks, failing on an error answer.
async fn build(script: &mut TickScript<'_>, commands: &[&str]) -> Result<()> {
    for command in commands {
        let answer = script.command(command).await?;
        let lower = answer.to_ascii_lowercase();
        ensure!(
            !["unknown", "incorrect", "expected", "invalid"]
                .iter()
                .any(|w| lower.contains(w)),
            "`{command}` answered {answer:?}"
        );
    }
    Ok(())
}

/// The saved entities of chunk (0, 0) with tag `tag`.
async fn saved_compounds(script: &mut TickScript<'_>, tag: &str) -> Result<Vec<Compound>> {
    let entities = script.saved_entity_list(&CHUNKS).await?;
    Ok(entities
        .into_iter()
        .filter(|e| entity_tags(e).split(',').any(|t| t == tag))
        .collect())
}

/// The saved entities with `tag`, each as its [`KEYS`], sorted.
async fn saved(script: &mut TickScript<'_>, tag: &str) -> Result<Vec<String>> {
    let mut lines: Vec<String> = saved_compounds(script, tag)
        .await?
        .iter()
        .map(|e| entity_text(e, KEYS))
        .collect();
    lines.sort();
    Ok(lines)
}

/// A line with every entity label (`E3`, `#812`) replaced by `E?`: the restarted server pairs
/// its entities at the join, before anything is recorded, so labels differ between runs.
fn unlabelled(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    let mut prev_alnum = false;
    while let Some(c) = chars.next() {
        if (c == 'E' || c == '#') && !prev_alnum && chars.peek().is_some_and(char::is_ascii_digit) {
            while chars.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
            out.push_str("E?");
            prev_alnum = true;
            continue;
        }
        prev_alnum = c.is_ascii_alphanumeric();
        out.push(c);
    }
    out
}

/// Alpha's projectile event lines of the last record, labels removed.
fn last_lines(script: &TickScript<'_>) -> Vec<String> {
    script.records().last().map_or_else(Vec::new, |r| {
        projectile_event_lines(r.lines("Alpha"))
            .iter()
            .map(|l| unlabelled(l))
            .collect()
    })
}

/// One scene run: Alpha's event lines per step and the saved entities with the tag after the
/// steps in `snaps`.
struct Run {
    lines: Vec<Vec<String>>,
    snaps: Vec<(u32, Vec<String>)>,
}

/// Steps `from..=to` (numbered as in a run without a break), recording lines and snapshots.
async fn steps(
    script: &mut TickScript<'_>,
    from: u32,
    to: u32,
    tag: &str,
    snaps: &[u32],
    run: &mut Run,
) -> Result<()> {
    for n in from..=to {
        script.step(&format!("t={n}")).await?;
        run.lines.push(last_lines(script));
        if snaps.contains(&n) {
            let snap = saved(script, tag).await?;
            run.snaps.push((n, snap));
        }
    }
    Ok(())
}

type Scene =
    for<'a, 'b> fn(&'a mut TickScript<'b>) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>>;

/// Runs `scene` for `total` steps without a break.
fn straight(scene: Scene, total: u32, tag: &str, snaps: &[u32]) -> Run {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let run = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            scene(&mut script).await?;
            let mut run = Run {
                lines: Vec::new(),
                snaps: Vec::new(),
            };
            steps(&mut script, 1, total, tag, snaps, &mut run).await?;
            script.finish().await?;
            anyhow::Ok(run)
        })
        .unwrap();
    server.stop().unwrap();
    run
}

/// Runs `scene` for `before` steps, saves, stops, starts again on the saved world and runs
/// steps `before + 1..=total`. Returns the run and the saved entities with `tag` at the stop.
fn restarted(
    scene: Scene,
    before: u32,
    total: u32,
    tag: &str,
    snaps: &[u32],
) -> (Run, Vec<Compound>) {
    let mut run = Run {
        lines: Vec::new(),
        snaps: Vec::new(),
    };
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let saved_at_stop = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            scene(&mut script).await?;
            steps(&mut script, 1, before, tag, snaps, &mut run).await?;
            let at_stop = saved_compounds(&mut script, tag).await?;
            script.finish().await?;
            anyhow::Ok(at_stop)
        })
        .unwrap();
    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            steps(&mut script, before + 1, total, tag, snaps, &mut run).await?;
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    server.stop().unwrap();
    drop(world);
    (run, saved_at_stop)
}

/// The first step (1-based) whose lines contain `needle`.
fn first_step_with(run: &Run, needle: &str) -> Option<usize> {
    run.lines
        .iter()
        .position(|lines| lines.iter().any(|l| l.contains(needle)))
        .map(|i| i + 1)
}

/// The run without a break and the restarted run must agree on every snapshot and every step's
/// lines after the break; returns both steps of `needle`.
fn assert_same_run(a: &Run, b: &Run, before: u32, needle: &str) -> (Option<usize>, Option<usize>) {
    let (first_a, first_b) = (first_step_with(a, needle), first_step_with(b, needle));
    println!("{needle:?}: straight {first_a:?}, restarted {first_b:?}");
    assert_eq!(first_a, first_b, "{needle:?} came in another step");
    assert_eq!(a.snaps.len(), b.snaps.len());
    for ((n, sa), (m, sb)) in a.snaps.iter().zip(&b.snaps) {
        assert_eq!(n, m);
        assert_eq!(sa, sb, "after step {n} the restarted run differs");
    }
    for n in before as usize..a.lines.len() {
        assert_eq!(
            a.lines[n],
            b.lines[n],
            "step {} differs after the restart",
            n + 1
        );
    }
    (first_a, first_b)
}

// =============================================================================================
// An arrow in flight
// =============================================================================================

fn flight_scene<'a>(
    script: &'a mut TickScript<'_>,
) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(async move {
        build(script, &["gamerule block_drops false"]).await?;
        script
            .summon(
                "arrow in the air",
                "arrow",
                [4.5, -58.0, 4.5],
                "{Motion:[-0.3d,0.2d,0.0d],crit:0b,pickup:0b,Tags:[\"pe\",\"fly\"]}",
            )
            .await?
            .context("the arrow was not seen")?;
        Ok(())
    })
}

/// An arrow saved and restarted in flight lands in the same step at the same place (see the
/// module documentation).
#[test]
fn restart_arrow_in_flight_continues() {
    const BEFORE: u32 = 5;
    const TOTAL: u32 = 30;
    let snaps = [BEFORE, BEFORE + 1, BEFORE + 3, 12, TOTAL];
    let a = straight(flight_scene, TOTAL, "fly", &snaps);
    let (b, at_stop) = restarted(flight_scene, BEFORE, TOTAL, "fly", &snaps);
    assert_eq!(at_stop.len(), 1, "one arrow saved at the stop");
    let before = a.snaps.iter().find(|(n, _)| *n == BEFORE).map(|(_, s)| s);
    assert_eq!(
        before.map(Vec::len),
        Some(1),
        "the arrow was in the air at the stop"
    );
    let text = before.and_then(|s| s.first()).unwrap();
    assert!(text.contains("inGround=0"), "still flying: {text}");
    let (landed, _) = assert_same_run(&a, &b, BEFORE, "sound entity.arrow.hit");
    assert!(
        landed.is_some_and(|n| n > BEFORE as usize),
        "the arrow landed after the stop: {:?}",
        a.lines
    );
}

// =============================================================================================
// An arrow in the ground
// =============================================================================================

fn ground_scene<'a>(
    script: &'a mut TickScript<'_>,
) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(async move {
        script
            .summon(
                "arrow into the floor",
                "arrow",
                [4.5, -58.0, 4.5],
                "{Motion:[0.0d,-0.5d,0.0d],crit:0b,pickup:0b,life:1180s,Tags:[\"pe\",\"ground\"]}",
            )
            .await?
            .context("the arrow was not seen")?;
        Ok(())
    })
}

/// An arrow stuck in the floor saved and restarted counts its `life` on and goes in the same
/// step (see the module documentation).
#[test]
fn restart_arrow_in_ground_continues() {
    const BEFORE: u32 = 8;
    const TOTAL: u32 = 40;
    let snaps = [BEFORE, BEFORE + 1, 20, TOTAL];
    let a = straight(ground_scene, TOTAL, "ground", &snaps);
    let (b, at_stop) = restarted(ground_scene, BEFORE, TOTAL, "ground", &snaps);
    assert_eq!(at_stop.len(), 1, "one arrow saved at the stop");
    let text = entity_text(&at_stop[0], KEYS);
    assert!(text.contains("inGround=1"), "stuck at the stop: {text}");
    let (gone, _) = assert_same_run(&a, &b, BEFORE, "remove [");
    assert!(
        gone.is_some_and(|n| n > BEFORE as usize),
        "the arrow despawned after the stop: {:?}",
        a.lines
    );
}

// =============================================================================================
// A cloud
// =============================================================================================

fn cloud_scene<'a>(
    script: &'a mut TickScript<'_>,
) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(async move {
        script
            .summon(
                "cloud",
                "area_effect_cloud",
                [8.5, -60.0, 8.5],
                "{Duration:60,WaitTime:10,Radius:2.5f,RadiusPerTick:-0.02f,ReapplicationDelay:20,potion_contents:{potion:\"minecraft:strength\"},Tags:[\"pe\",\"cloud\"]}",
            )
            .await?
            .context("the cloud was not seen")?;
        Ok(())
    })
}

/// A cloud saved and restarted in the middle of its life shrinks and ends in the same step
/// (see the module documentation).
#[test]
fn restart_cloud_mid_life_continues() {
    const BEFORE: u32 = 25;
    const TOTAL: u32 = 80;
    let snaps = [BEFORE, BEFORE + 1, 40, 59, 60, 61];
    let a = straight(cloud_scene, TOTAL, "cloud", &snaps);
    let (b, at_stop) = restarted(cloud_scene, BEFORE, TOTAL, "cloud", &snaps);
    assert_eq!(at_stop.len(), 1, "the cloud was saved at the stop");
    let (gone, _) = assert_same_run(&a, &b, BEFORE, "remove [");
    assert!(
        gone.is_some_and(|n| n > BEFORE as usize),
        "the cloud ended after the stop: {:?}",
        a.lines
    );
}

// =============================================================================================
// A pearl across a relog
// =============================================================================================

/// The wall the pearl flies at: obsidian at x = 12.
fn wall() -> &'static str {
    "fill 12 -61 -6 12 -50 6 minecraft:obsidian"
}

/// `player_action` `RELEASE_USE_ITEM`.
async fn release(session: &mut Session) -> Result<()> {
    session
        .player_action(
            PlayerActionKind::ReleaseUseItem,
            BlockPos::new(0, 0, 0),
            0,
            0,
        )
        .await
}

/// A pearl thrown at a wall and a relog in flight (see the module documentation).
#[test]
fn pearl_relog_in_flight_continues() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            let addr = server.addr();
            let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
            build(
                &mut script,
                &[
                    wall(),
                    "gamemode survival Delta",
                    "tp Delta 1.3 -60 0.5 -90 0",
                    "give Delta minecraft:ender_pearl 2",
                ],
            )
            .await?;
            delta.pump_for(Duration::from_millis(500)).await?;
            delta
                .use_item(InteractionHand::MainHand, -90.0, 0.0)
                .await?;
            delta.pump_for(Duration::from_millis(200)).await?;
            for i in 1..=3 {
                script.step(&format!("flight {i}")).await?;
                delta.pump_for(Duration::from_millis(30)).await?;
            }
            let pearls = |entities: Vec<Compound>| -> Vec<String> {
                entities
                    .iter()
                    .filter(|e| e.string("id") == Some("minecraft:ender_pearl"))
                    .map(|e| entity_text(e, &["Pos", "Motion", "LeftOwner"]))
                    .collect()
            };
            let before = pearls(script.saved_entity_list(&CHUNKS).await?);
            ensure!(before.len() == 1, "one pearl in flight: {before:?}");

            // Quit: the pearl goes with its owner.
            drop(delta.disconnect().await?);
            script.wait(Duration::from_millis(600)).await?;
            let away = pearls(script.saved_entity_list(&CHUNKS).await?);
            ensure!(away.is_empty(), "pearls while the owner is away: {away:?}");

            // Rejoin: back where and how it was.
            let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
            script.wait(Duration::from_millis(600)).await?;
            let after = pearls(script.saved_entity_list(&CHUNKS).await?);
            ensure!(
                after == before,
                "the pearl came back as {after:?}, was {before:?}"
            );

            // It flies on, hits the wall and teleports its owner (5 damage).
            let mark = delta.mark();
            for i in 4..=14 {
                script.step(&format!("flight {i}")).await?;
                delta.pump_for(Duration::from_millis(30)).await?;
            }
            delta.pump_for(Duration::from_millis(300)).await?;
            let trace = delta.trace();
            let teleports = trace.play_since(mark, cb::PLAYER_POSITION).count();
            let hurt = trace.play_since(mark, cb::DAMAGE_EVENT).count();
            ensure!(teleports >= 1, "no teleport after the relog");
            ensure!(hurt == 1, "{hurt} damage events after the relog");
            let gone = pearls(script.saved_entity_list(&CHUNKS).await?);
            ensure!(gone.is_empty(), "the pearl is still there: {gone:?}");
            drop(delta.disconnect().await?);
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    server.stop().unwrap();
}

// =============================================================================================
// A crossbow charged across a relog
// =============================================================================================

/// A crossbow charged by a player is charged after a relog and the next use shoots (see the
/// module documentation).
#[test]
fn crossbow_charge_survives_a_relog() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            let addr = server.addr();
            let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
            build(
                &mut script,
                &[
                    "gamemode survival Delta",
                    "tp Delta 0.5 -60 0.5 -90 0",
                    "give Delta minecraft:crossbow",
                    "give Delta minecraft:arrow 8",
                ],
            )
            .await?;
            delta.pump_for(Duration::from_millis(500)).await?;
            let arrows = |entities: Vec<Compound>| {
                entities
                    .iter()
                    .filter(|e| e.string("id") == Some("minecraft:arrow"))
                    .count()
            };

            // A full charge: use, hold 1.4 s, release. Nothing is shot yet.
            delta
                .use_item(InteractionHand::MainHand, -90.0, 0.0)
                .await?;
            delta.pump_for(Duration::from_millis(1400)).await?;
            release(&mut delta).await?;
            delta.pump_for(Duration::from_millis(300)).await?;
            let shot = arrows(script.saved_entity_list(&CHUNKS).await?);
            ensure!(shot == 0, "{shot} arrows after the charge");

            // Relog: the crossbow is still charged.
            drop(delta.disconnect().await?);
            script.wait(Duration::from_millis(500)).await?;
            let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
            script.wait(Duration::from_millis(500)).await?;
            delta.pump_for(Duration::from_millis(500)).await?;
            let mark = delta.mark();
            delta
                .use_item(InteractionHand::MainHand, -90.0, 0.0)
                .await?;
            delta.pump_for(Duration::from_millis(400)).await?;
            let shot = arrows(script.saved_entity_list(&CHUNKS).await?);
            ensure!(shot == 1, "{shot} arrows after the shot, expected 1");
            let sounds = delta.trace().play_since(mark, cb::SOUND).count();
            ensure!(sounds >= 1, "no shooting sound");

            // And empty again: another use starts a new charge instead of shooting.
            delta.pump_for(Duration::from_millis(200)).await?;
            let mark = delta.mark();
            delta
                .use_item(InteractionHand::MainHand, -90.0, 0.0)
                .await?;
            delta.pump_for(Duration::from_millis(300)).await?;
            release(&mut delta).await?;
            delta.pump_for(Duration::from_millis(300)).await?;
            let shot = arrows(script.saved_entity_list(&CHUNKS).await?);
            ensure!(shot == 1, "{shot} arrows after a second use, expected 1");
            let _ = mark;
            drop(delta.disconnect().await?);
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    server.stop().unwrap();
}
