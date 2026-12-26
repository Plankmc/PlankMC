//! Maps against a throwaway Paper 26.3: a player creates a filled map from an empty map in a
//! fixed area of the flat world and holds it, and the `map_item_data` packets the two servers
//! send are compared (colours and decorations).
//!
//! The map id is left out (both counters start at 0, but the id is not a fact of the map's
//! content). A colour patch is compared by an FNV-1a hash of its bytes and their histogram,
//! and the decoration list as a set: Paper's ordered map order is not a fact of the map.
//!
//! ```text
//! cargo nextest run -p plank-testkit \
//!     --features docker --test docker --profile docker --run-ignored all \
//!     -E 'test(/^differential_maps::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::future::Future;
use std::pin::Pin;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use plank_protocol::packets::play::{Interact, InteractionHand, UseItem};
use plank_protocol::types::{LpVec3, VarInt};
use plank_testkit::client::{JoinTrace, Session};
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{EntityLabels, Kind, TickScript, TickServer, TickSetup};
use plank_types::{BlockPos, Vec3};

use crate::differential_mobs::{ALPHA, Lab, Style, diff, differential, packet_line, runtime};

const BRAVO: &str = "Bravo";

async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 6000",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
    ])
    .await
}

/// Alpha uses its main hand on the entity labelled `target`, recorded as an action.
async fn interact(lab: &mut Lab<'_>, label: &str, target: &str) -> Result<()> {
    let id = lab.entity_id(target)?;
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&Interact {
            entity_id: VarInt(id),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

/// A map put in an item frame becomes the frame's marker on the map data sent to viewers.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn framed_map_shows_its_marker() {
    differential("maps_frame", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "tp Alpha 3.5 -60 2.5 0 0",
                "setblock 4 -60 4 minecraft:stone",
                "give Alpha minecraft:map 1",
            ])
            .await?;
            lab.steps("settle", 5).await?;
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            let frame = lab
                .summon("frame", "item_frame", [3.5, -59.5, 4.03125], "{Facing:2b}")
                .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            interact(lab, "put the map in the frame", &frame).await?;
            lab.steps("hold", 30).await?;
            let before = lab.out.len();
            lab.window("map data", from, Style::QUIET, &|line| {
                line.starts_with("map ").then(|| line.to_owned())
            });
            assert!(
                lab.out.len() > before + 1,
                "no map_item_data line was compared"
            );
            Ok(())
        })
    });
}

/// A framed map's marker goes when the frame is destroyed (a kill here, the same destroying
/// removal as an explosion's): the map held by the player shows the frame decoration before,
/// not after.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frame_marker_removed_when_the_frame_is_destroyed() {
    differential("maps_frame_removal", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "tp Alpha 3.5 -60 2.5 0 0",
                "setblock 4 -60 4 minecraft:stone",
                "give Alpha minecraft:map 1",
            ])
            .await?;
            lab.steps("settle", 5).await?;
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            // A second copy of the same map stays in the hand while one goes to the frame.
            lab.cmd("give Alpha minecraft:filled_map[minecraft:map_id=0] 1")
                .await?;
            let frame = lab
                .summon(
                    "frame",
                    "item_frame",
                    [3.5, -59.5, 4.03125],
                    "{Facing:2b,Tags:[\"f\"]}",
                )
                .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            interact(lab, "put the map in the frame", &frame).await?;
            lab.steps("hold", 25).await?;
            // Destroy the frame (a kill is a destroying removal like an explosion's).
            lab.cmd("kill @e[type=item_frame,tag=f]").await?;
            lab.steps("gone", 40).await?;
            let before = lab.out.len();
            lab.window("map data", from, Style::QUIET, &|line| {
                line.starts_with("map ").then(|| line.to_owned())
            });
            assert!(
                lab.out.len() > before + 1,
                "no map_item_data line was compared"
            );
            Ok(())
        })
    });
}

/// An explorer map held (not framed) sends its target destination decoration to the holder.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn carried_explorer_map_shows_its_target() {
    differential("maps_explorer_carried", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmd("give Alpha minecraft:map 1").await?;
            lab.steps("settle", 10).await?;
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            lab.steps("paint", 15).await?;
            // A copy of the same map carrying a mansion target at (10, 10): on the map
            // (centre 0, scale 0) that is the decoration at (20, 20). His first packet can
            // follow within a tick of the give, so collect from the trace at the give.
            let mark = lab.s.session(ALPHA)?.mark();
            lab.cmd(
                "give Alpha minecraft:filled_map[minecraft:map_id=0,minecraft:map_decorations={\"+\":{type:\"minecraft:mansion\",x:10.0f,z:10.0f,rotation:180.0f}}] 1",
            )
            .await?;
            lab.steps("hold", 25).await?;
            let mut labels = lab.s.labels().clone();
            let lines = trace_lines(lab.s.session(ALPHA)?.trace(), mark, &mut labels, |line| {
                line.starts_with("map ")
            });
            assert!(
                lines.iter().any(|line| line.contains("@20,20:")),
                "no target decoration line was compared: {lines:?}"
            );
            for line in &lines {
                lab.out.push(format!("explorer {line}"));
            }
            Ok(())
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn held_map_paints_the_flat_world() {
    differential("maps_held", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmd("give Alpha minecraft:map 1").await?;
            // The scan reads loaded chunks: let the spawn area load first.
            lab.steps("settle", 10).await?;
            let from = lab.s.records().len();
            let marks = lab.s.begin();
            lab.s
                .session(ALPHA)?
                .send(&UseItem {
                    hand: InteractionHand::MainHand,
                    sequence: VarInt(0),
                    yaw: 0.0,
                    pitch: 0.0,
                })
                .await?;
            lab.s.end("use the empty map", &marks).await?;
            // Hold the filled map: the scan runs every tick and its patches go out.
            lab.steps("hold", 40).await?;
            let before = lab.out.len();
            lab.window("map data", from, Style::QUIET, &|line| {
                line.starts_with("map ").then(|| line.to_owned())
            });
            assert!(
                lab.out.len() > before + 1,
                "no map_item_data line was compared"
            );
            Ok(())
        })
    });
}

// =============================================================================================
// Two players (the nether row, the empty-map sound and the disconnect row)
// =============================================================================================

/// A two-player script: runs on a started server and returns its compared lines.
type TwoScript =
    for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Vec<String>>> + 'a>>;

/// Starts a server of `kind`, runs `script` on it with Alpha and Bravo joined, stops it.
fn run_two(
    kind: Kind,
    setup: &TickSetup,
    script: TwoScript,
    started: Option<&dyn Fn()>,
) -> Vec<String> {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let result = runtime().block_on(script(&server));
    let stopped = server.stop();
    let lines = result.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    lines
}

/// Runs `script` on Paper and Plank beside each other and fails with every differing line.
fn differential_two(test: &str, setup: &TickSetup, script: TwoScript) {
    let setup = setup.clone();
    let (paper, plank) = side_by_side(
        |started| run_two(Kind::Paper, &setup, script, Some(&|| started.now())),
        || run_two(Kind::Plank, &setup, script, None),
    );
    let problems = diff(&paper, &plank);
    println!(
        "{test}: Paper {} lines, Plank {} lines, {} differences",
        paper.len(),
        plank.len(),
        problems.len()
    );
    assert!(
        problems.is_empty(),
        "{test}: {} differences\n{}",
        problems.len(),
        problems.join("\n")
    );
}

/// No packet but the heartbeats for this long means an action's packets are complete.
const QUIET: std::time::Duration = std::time::Duration::from_millis(900);
/// The longest one drain reads (a dimension change streams a whole view of chunks).
const DRAIN_MAX: std::time::Duration = std::time::Duration::from_secs(15);

/// The chunks of the view around chunk (0, 0), where every drained player of this file
/// stands: vanilla's tracking view at the view distance of [`TickSetup::default`], 4.
fn view_chunks() -> impl Iterator<Item = (i32, i32)> {
    (-5..=5i32)
        .flat_map(|x| (-5..=5i32).map(move |z| (x, z)))
        .filter(|(x, z)| {
            let beyond = |d: i32| (d.abs() - 2).max(0);
            beyond(*x).pow(2) + beyond(*z).pow(2) < 16
        })
}

/// How many chunks of the view the client still lacks in the level it is in now.
fn view_missing(trace: &JoinTrace) -> usize {
    let mut held = BTreeSet::new();
    for packet in &trace.packets {
        match packet.name() {
            "minecraft:respawn" => held.clear(),
            "minecraft:level_chunk_with_light" => {
                if let (Some(x), Some(z)) = (packet.body.get(0..4), packet.body.get(4..8)) {
                    held.insert((
                        i32::from_be_bytes(x.try_into().unwrap()),
                        i32::from_be_bytes(z.try_into().unwrap()),
                    ));
                }
            }
            _ => {}
        }
    }
    view_chunks().filter(|chunk| !held.contains(chunk)).count()
}

/// The sorted, deduplicated rendered lines of `trace[from..]` that `keep` accepts.
fn trace_lines(
    trace: &plank_testkit::client::JoinTrace,
    from: usize,
    labels: &mut EntityLabels,
    keep: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for packet in trace.packets.get(from..).unwrap_or_default() {
        if let Some(line) = packet_line(packet, labels, Style::QUIET)
            && keep(&line)
            && line != "~tick~"
            && line != "bundle"
        {
            lines.push(line);
        }
    }
    lines.sort();
    lines.dedup();
    lines
}

/// The packets received since `mark`, counted by name and the most frequent first: what kept
/// a drain from getting quiet.
fn noisy(session: &Session, mark: usize) -> String {
    let mut counts = BTreeMap::<&str, usize>::new();
    for packet in &session.trace().packets[mark..] {
        *counts.entry(packet.name()).or_default() += 1;
    }
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    format!("{counts:?}")
}

/// Reads until the client holds its whole view and then, for [`QUIET`], nothing but the
/// heartbeats arrived; `false` when that does not happen within [`DRAIN_MAX`].
///
/// `set_time` and `keep_alive` cannot end a drain: Paper sends each about once a second, so
/// whether 900 ms ever lie between two of them depends on how their phases happen to fall.
/// No scene compares either.
async fn settle(session: &mut Session) -> Result<bool> {
    let deadline = std::time::Instant::now() + DRAIN_MAX;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let quiet = session
            .pump_until_signal_quiet(QUIET, left, &mut |p| {
                !matches!(p.name(), "minecraft:set_time" | "minecraft:keep_alive")
            })
            .await?;
        if quiet && view_missing(session.trace()) == 0 {
            return Ok(true);
        }
        if std::time::Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

/// [`settle`]s both players; fails, naming the calling line, when either does not.
#[track_caller]
fn drain<'a>(
    alpha: &'a mut Session,
    bravo: &'a mut Session,
) -> impl Future<Output = Result<()>> + 'a {
    let step = std::panic::Location::caller();
    async move {
        let marks = (alpha.mark(), bravo.mark());
        let (a, b) = tokio::join!(settle(alpha), settle(bravo));
        for (name, quiet, session, mark) in
            [(ALPHA, a?, alpha, marks.0), (BRAVO, b?, bravo, marks.1)]
        {
            assert!(
                quiet,
                "{step}: {name} not settled within {DRAIN_MAX:?}, {} view chunks missing: {}",
                view_missing(session.trace()),
                noisy(session, mark)
            );
        }
        Ok(())
    }
}

/// Both players joined on a running (unfrozen) server, the setup commands sent, and both
/// traces drained ([`drain`]).
async fn joined_pair(
    server: &TickServer,
    setup_commands: &[&str],
) -> Result<(Session, Session, plank_testkit::rcon::Rcon)> {
    let mut rcon = server.connect()?;
    let mut alpha = Session::join(server.addr(), ALPHA).await?;
    alpha.wait_ready().await?;
    let mut bravo = Session::join(server.addr(), BRAVO).await?;
    bravo.wait_ready().await?;
    for command in setup_commands {
        rcon.command(command)?;
    }
    drain(&mut alpha, &mut bravo).await?;
    Ok((alpha, bravo, rcon))
}

/// Labels naming both players by their entity ids.
fn pair_labels(alpha: &Session, bravo: &Session) -> EntityLabels {
    let mut labels = EntityLabels::default();
    if let Some(id) = alpha.trace().own_entity_id() {
        labels.player(id, ALPHA);
    }
    if let Some(id) = bravo.trace().own_entity_id() {
        labels.player(id, BRAVO);
    }
    labels
}

/// A map made (and painted) in the overworld is shown to Bravo holding a copy in the nether:
/// Bravo's first map data carries the full painted image even though the map's dimension is
/// the overworld (the store is server-wide; the nether terrain is not painted onto it).
///
/// Both stand at y 4: in this level type the overworld is solid up to y 3, and a player
/// lower down suffocates.
async fn overworld_map_in_nether(server: &TickServer) -> Result<Vec<String>> {
    let (mut alpha, mut bravo, mut rcon) = joined_pair(
        server,
        &[
            "gamemode survival Alpha",
            "gamemode creative Bravo",
            "tp Alpha 0.5 4 0.5 0 0",
            // Paper keeps one set of rules per level: left on, magma cubes spawn around Bravo
            // and their moves never stop.
            "execute in minecraft:the_nether run gamerule spawn_mobs false",
            "execute in minecraft:the_nether run tp Bravo 0.5 4 0.5 0 0",
            "time set 6000",
            "difficulty peaceful",
            "gamerule spawn_mobs false",
            "gamerule advance_time false",
        ],
    )
    .await?;
    drain(&mut alpha, &mut bravo).await?;
    rcon.command("give Alpha minecraft:map 1")?;
    alpha
        .pump_for(std::time::Duration::from_millis(400))
        .await?;
    alpha
        .send(&UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(0),
            yaw: 0.0,
            pitch: 0.0,
        })
        .await?;
    // Paint in real time; the flat image is steady once every column was scanned.
    let (a, b) = tokio::join!(
        alpha.pump_for(std::time::Duration::from_secs(5)),
        bravo.pump_for(std::time::Duration::from_secs(5))
    );
    a?;
    b?;
    drain(&mut alpha, &mut bravo).await?;
    // Bravo gets a copy of Alpha's actual stack (whatever id the server handed out); the
    // mark comes first because his first map packet follows within a tick of the copy.
    let mark = bravo.mark();
    rcon.command("item replace entity Bravo weapon.mainhand from entity Alpha weapon.mainhand")?;
    bravo.pump_for(std::time::Duration::from_secs(3)).await?;
    let mut labels = pair_labels(&alpha, &bravo);
    let lines = trace_lines(bravo.trace(), mark, &mut labels, |line| {
        line.starts_with("map ")
    });
    ensure!(
        lines.iter().any(|line| line.contains("patch")),
        "Bravo got no map image in the nether: {lines:?}"
    );
    let _ = alpha.disconnect().await;
    let _ = bravo.disconnect().await;
    Ok(lines)
}

fn overworld_map_in_nether_boxed(
    server: &TickServer,
) -> Pin<Box<dyn Future<Output = Result<Vec<String>>> + '_>> {
    Box::pin(overworld_map_in_nether(server))
}

/// Opening an empty map plays its sound to the nearby players (Bravo beside Alpha hears the
/// entity sound on Alpha), not only to the holder.
async fn empty_map_sound(server: &TickServer) -> Result<Vec<String>> {
    let (mut alpha, mut bravo, mut rcon) = joined_pair(
        server,
        &[
            "gamemode survival Alpha",
            "gamemode survival Bravo",
            "tp Alpha 0.5 -60 0.5 0 0",
            "tp Bravo 2.5 -60 0.5 0 0",
            "time set 6000",
            "difficulty peaceful",
            "gamerule spawn_mobs false",
            "gamerule advance_time false",
        ],
    )
    .await?;
    rcon.command("give Alpha minecraft:map 1")?;
    let (a, b) = tokio::join!(
        alpha.pump_for(std::time::Duration::from_millis(400)),
        bravo.pump_for(std::time::Duration::from_millis(400))
    );
    a?;
    b?;
    let alpha_mark = alpha.mark();
    let bravo_mark = bravo.mark();
    alpha
        .send(&UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(0),
            yaw: 0.0,
            pitch: 0.0,
        })
        .await?;
    let (a, b) = tokio::join!(
        alpha.pump_for(std::time::Duration::from_secs(2)),
        bravo.pump_for(std::time::Duration::from_secs(2))
    );
    a?;
    b?;
    let mut labels = pair_labels(&alpha, &bravo);
    let mut out: Vec<String> = trace_lines(alpha.trace(), alpha_mark, &mut labels, |line| {
        line.contains("cartography_table.take_result")
    })
    .into_iter()
    .map(|line| format!("Alpha {line}"))
    .collect();
    let bravo_lines = trace_lines(bravo.trace(), bravo_mark, &mut labels, |line| {
        line.contains("cartography_table.take_result")
    });
    ensure!(
        !bravo_lines.is_empty(),
        "Bravo did not hear the empty-map sound: {bravo_lines:?}"
    );
    out.extend(bravo_lines.into_iter().map(|line| format!("Bravo {line}")));
    out.sort();
    let _ = alpha.disconnect().await;
    let _ = bravo.disconnect().await;
    Ok(out)
}

fn empty_map_sound_boxed(
    server: &TickServer,
) -> Pin<Box<dyn Future<Output = Result<Vec<String>>> + '_>> {
    Box::pin(empty_map_sound(server))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn opening_empty_map_sounds_to_nearby_players() {
    let setup = TickSetup::default().with_operators(&[ALPHA, BRAVO]);
    differential_two("maps_sound", &setup, empty_map_sound_boxed);
}

/// When Bravo (holding a copy of Alpha's map) disconnects, his player marker leaves the
/// decorations Alpha receives; before that both markers are on Alpha's map.
async fn marker_removed_on_disconnect(server: &TickServer) -> Result<Vec<String>> {
    let (mut alpha, mut bravo, mut rcon) = joined_pair(
        server,
        &[
            "gamemode survival Alpha",
            "gamemode survival Bravo",
            "tp Alpha 0.5 -60 0.5 0 0",
            "tp Bravo 10.5 -60 10.5 0 0",
            "time set 6000",
            "difficulty peaceful",
            "gamerule spawn_mobs false",
            "gamerule advance_time false",
        ],
    )
    .await?;
    rcon.command("give Alpha minecraft:map 1")?;
    let (a, b) = tokio::join!(
        alpha.pump_for(std::time::Duration::from_millis(400)),
        bravo.pump_for(std::time::Duration::from_millis(400))
    );
    a?;
    b?;
    alpha
        .send(&UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(0),
            yaw: 0.0,
            pitch: 0.0,
        })
        .await?;
    let (a, b) = tokio::join!(
        alpha.pump_for(std::time::Duration::from_secs(3)),
        bravo.pump_for(std::time::Duration::from_secs(3))
    );
    a?;
    b?;
    let pre_mark = alpha.mark();
    rcon.command("item replace entity Bravo weapon.mainhand from entity Alpha weapon.mainhand")?;
    let (a, b) = tokio::join!(
        alpha.pump_for(std::time::Duration::from_secs(3)),
        bravo.pump_for(std::time::Duration::from_secs(3))
    );
    a?;
    b?;
    let mut labels = pair_labels(&alpha, &bravo);
    let keep_decorations = |line: &str| {
        line.starts_with("map ")
            && line.contains("decorations [")
            && !line.contains("decorations []")
    };
    let pre = trace_lines(alpha.trace(), pre_mark, &mut labels, keep_decorations);
    ensure!(
        pre.iter().any(|line| line.contains("@21,21:")),
        "Bravo's marker was not on Alpha's map before he left: {pre:?}"
    );
    let post_mark = alpha.mark();
    rcon.command("kick Bravo")?;
    let _ = bravo.pump_for(std::time::Duration::from_millis(500)).await;
    alpha.pump_for(std::time::Duration::from_secs(2)).await?;
    // Move Alpha so his own marker moves: the decorations update that follows must list his
    // marker (at its new place) and no longer Bravo's.
    rcon.command("tp Alpha 20.5 -60 0.5 0 0")?;
    alpha.pump_for(std::time::Duration::from_secs(3)).await?;
    // The compared state is the final decorations list (Alpha's marker at its new place):
    // a server may also send the removal-only update on the way, which is not compared.
    let post: Vec<String> = trace_lines(alpha.trace(), post_mark, &mut labels, keep_decorations)
        .into_iter()
        .filter(|line| line.contains("@41,1:"))
        .collect();
    ensure!(
        !post.is_empty(),
        "Alpha got no decorations update after Bravo left"
    );
    ensure!(
        !post.iter().any(|line| line.contains("@21,21:")),
        "Bravo's marker stayed after he disconnected: {post:?}"
    );
    let mut out: Vec<String> = pre
        .into_iter()
        .map(|line| format!("before {line}"))
        .collect();
    out.extend(post.into_iter().map(|line| format!("after {line}")));
    out.sort();
    let _ = alpha.disconnect().await;
    Ok(out)
}

fn marker_removed_on_disconnect_boxed(
    server: &TickServer,
) -> Pin<Box<dyn Future<Output = Result<Vec<String>>> + '_>> {
    Box::pin(marker_removed_on_disconnect(server))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn player_marker_removed_on_disconnect() {
    let setup = TickSetup::default().with_operators(&[ALPHA, BRAVO]);
    differential_two(
        "maps_disconnect",
        &setup,
        marker_removed_on_disconnect_boxed,
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn map_made_in_overworld_shown_in_nether() {
    let setup = TickSetup::default()
        .with_operators(&[ALPHA, BRAVO])
        .with_dimensions("minecraft:flat_all_dimensions");
    differential_two("maps_nether", &setup, overworld_map_in_nether_boxed);
}

// =============================================================================================
// A banner marker after a restart
// =============================================================================================

/// The rendered lines of `name` in `TickScript` records `from..` that `keep` accepts (sorted).
fn script_lines(
    s: &TickScript<'_>,
    from: usize,
    name: &str,
    keep: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for index in from..s.records().len() {
        let record = &s.records()[index];
        let Some(step) = record.player(name) else {
            continue;
        };
        let Some(player) = s.players().iter().find(|p| p.name == name) else {
            continue;
        };
        let mut labels = s.labels().clone();
        for packet in player
            .session
            .trace()
            .packets
            .get(step.start..step.end)
            .unwrap_or_default()
        {
            if let Some(line) = packet_line(packet, &mut labels, Style::QUIET)
                && keep(&line)
            {
                lines.push(line);
            }
        }
    }
    lines.sort();
    lines.dedup();
    lines.retain(|line| line != "~tick~" && line != "bundle");
    lines
}

/// Alpha creates a map, paints a little, and marks the banner at (2, -60, 2) on it.
async fn mark_banner_phase_a(server: &TickServer) -> Result<()> {
    let mut s = TickScript::start(server, &[ALPHA]).await?;
    s.set_movement_quiet(true);
    s.commands(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 6000",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
        "setblock 2 -60 2 minecraft:white_banner",
        "give Alpha minecraft:map 1",
    ])
    .await?;
    s.steps("settle", 10).await?;
    let marks = s.begin();
    s.session(ALPHA)?
        .send(&UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(0),
            yaw: 0.0,
            pitch: 0.0,
        })
        .await?;
    s.end("use the empty map", &marks).await?;
    s.steps("paint", 20).await?;
    let from_mark = s.records().len();
    s.use_on_step_handled("mark the banner", ALPHA, BlockPos::new(2, -60, 2), 1)
        .await?;
    s.steps("marked", 15).await?;
    let marked = script_lines(&s, from_mark, ALPHA, |line| line.starts_with("map "));
    ensure!(
        marked.iter().any(|line| line.contains("@5,5:")),
        "phase A did not mark the banner: {marked:?}"
    );
    s.finish().await?;
    Ok(())
}

/// Alpha rejoins holding the same map: its banner decoration is sent again after the restart.
async fn banner_after_restart_phase_b(server: &TickServer) -> Result<Vec<String>> {
    let mut s = TickScript::start(server, &[ALPHA]).await?;
    s.set_movement_quiet(true);
    // Alpha's first map packet can follow within a tick of joining (before any step), so
    // collect from the whole trace instead of from the step records.
    let mark = 0;
    s.commands(&["gamemode survival Alpha", "tp Alpha 0.5 -60 0.5 0 0"])
        .await?;
    s.steps("hold", 20).await?;
    let mut labels = s.labels().clone();
    let alpha = s.players().iter().find(|p| p.name == ALPHA).unwrap();
    let lines = trace_lines(alpha.session.trace(), mark, &mut labels, |line| {
        line.starts_with("map ")
            && line.contains("decorations [")
            && !line.contains("decorations []")
    });
    ensure!(
        lines.iter().any(|line| line.contains("@4,4:")),
        "no banner decoration after the restart: {lines:?}"
    );
    s.finish().await?;
    Ok(lines)
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank, each restarted once"]
fn banner_marker_survives_restart() {
    let rt = runtime();
    let setup = TickSetup::default().with_operators(&[ALPHA]);
    let mut sides: Vec<Vec<String>> = Vec::new();
    for kind in [Kind::Paper, Kind::Plank] {
        let server = TickServer::start(kind, &setup).unwrap();
        rt.block_on(mark_banner_phase_a(&server))
            .unwrap_or_else(|e| panic!("{kind:?} phase A failed: {e:#}"));
        let world = server.stop().unwrap();
        let setup_b = setup.clone().with_world(world.path());
        let server = TickServer::start(kind, &setup_b).unwrap();
        let lines = rt
            .block_on(banner_after_restart_phase_b(&server))
            .unwrap_or_else(|e| panic!("{kind:?} phase B failed: {e:#}"));
        drop(server.stop().unwrap());
        sides.push(lines);
    }
    let problems = diff(&sides[0], &sides[1]);
    println!(
        "banner_marker_survives_restart: Paper {} lines, Plank {} lines, {} differences",
        sides[0].len(),
        sides[1].len(),
        problems.len()
    );
    assert!(
        problems.is_empty(),
        "banner marker after restart differs:\n{}",
        problems.join("\n")
    );
}
