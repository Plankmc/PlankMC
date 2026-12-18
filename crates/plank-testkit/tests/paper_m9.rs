//! M9 W0-X1: Paper captures of the debug packets and the tick harness, and the spikes S1, S6
//! and S7 of the M9 design (`reference/m9-research/M9-DESIGN.md` §3 W0-X).
//!
//! One-off research runs: `#[ignore]`, Docker only, one container at a time.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m9::/)'
//! ```
//!
//! * [`capture_m9_ticks`] starts a throwaway flat Paper 26.3 through `plank_testkit::tick_cases`
//!   (view and simulation distance 4, no random ticks, Alpha an operator, Bravo not), so the
//!   game is frozen before Alpha and Bravo join, builds a few redstone contraptions with RCON
//!   and runs S7 (frozen stepping) and S1 (`minecraft:neighbor_updates` debug events). Staged in
//!   `target/fixture-staging/m9/ticks/`: `<step>/<who>.<index>.<packet>.bin` (every body a
//!   player received during the step except chunks, keep-alives and time updates; at most five
//!   `debug/event`s per step and player), `capture.txt` (per step: RCON commands, then every
//!   packet with its arrival time after the step began, a summary and the body in hex) and
//!   `notes.txt` (the measurements the spike answers quote).
//! * [`java_hash_cases`] (S6) runs `xtask/probe/JavaHashCases.java` in a throwaway
//!   `eclipse-temurin:25-jdk` container and stages its output as
//!   `target/fixture-staging/m9/java_hash/java_hash_cases.txt`.
//!
//! A failing part is recorded in `notes.txt` and the run goes on. The answers are in
//! `reference/m9-research/spikes.md`; the fixtures cut from the staging are in
//! `tests/fixtures/26.3/m9/`.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear research script.
#![allow(clippy::too_many_lines)]

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    DebugEvent, InteractionHand, SetTime, TickingState, TickingStep, debug_subscription,
};
use plank_protocol::{decode_exact, types::VarInt};
use plank_testkit::client::{Captured, SystemMessage};
use plank_testkit::fixtures::{staging_dir, workspace_root};
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::{ThrowawayPaper, docker, docker_cp_out};
use plank_testkit::tick_cases::{
    Kind, Marks, RenderOptions, StepRecord, TickScript, TickServer, TickSetup, is_rendered, render,
};
use plank_types::BlockPos;

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// Contraption A (S1 clicks): a lever on the floor, a wire east of it at (3, -60, -3), a lamp
/// east of that at (4, -60, -3).
const LEVER: BlockPos = BlockPos::new(2, -60, -3);
/// Contraptions B, C and E: an input block west of a repeater facing west (its input side),
/// a lamp east of it. B and E have delay 1 (2 ticks), C delay 4 (8 ticks).
const INPUT_B: BlockPos = BlockPos::new(2, -60, 6);
const REPEATER_B: BlockPos = BlockPos::new(3, -60, 6);
const INPUT_C: BlockPos = BlockPos::new(2, -60, 9);
const REPEATER_C: BlockPos = BlockPos::new(3, -60, 9);
const INPUT_E: BlockPos = BlockPos::new(2, -60, 12);
/// A note block on smooth stone (basedrum), within Alpha's reach from the spawn.
const NOTE: BlockPos = BlockPos::new(-2, -60, 2);

/// The set-up commands, run frozen before anything is recorded.
const BUILD: &[&str] = &[
    "fill -16 -61 -16 16 -61 16 minecraft:smooth_stone",
    "setblock 4 -60 -3 minecraft:redstone_lamp[lit=false]",
    "setblock 3 -60 -3 minecraft:redstone_wire[east=side,west=side,north=none,south=none,power=0]",
    "setblock 2 -60 -3 minecraft:lever[face=floor,facing=north,powered=false]",
    "setblock 4 -60 6 minecraft:redstone_lamp[lit=false]",
    "setblock 3 -60 6 minecraft:repeater[facing=west,delay=1,locked=false,powered=false]",
    "setblock 4 -60 9 minecraft:redstone_lamp[lit=false]",
    "setblock 3 -60 9 minecraft:repeater[facing=west,delay=4,locked=false,powered=false]",
    "setblock 4 -60 12 minecraft:redstone_lamp[lit=false]",
    "setblock 3 -60 12 minecraft:repeater[facing=west,delay=1,locked=false,powered=false]",
    "setblock -2 -60 2 minecraft:note_block[instrument=basedrum,note=0,powered=false]",
];

/// The longest wait for the block change a lever click causes.
const CLICK_TIMEOUT: Duration = Duration::from_secs(5);

/// `debug/event` bodies staged per step and player (the rest are listed only).
const STAGED_DEBUG_EVENTS: usize = 5;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// The packet name without `minecraft:`, with `/` (in `debug/event`) as `_` so it can name a
/// file.
fn short_name(packet: &Captured) -> String {
    packet
        .name()
        .trim_start_matches("minecraft:")
        .replace('/', "_")
}

/// Packets never staged as files (still listed by name).
fn is_noise(id: i32) -> bool {
    matches!(
        id,
        cb::KEEP_ALIVE
            | cb::SET_TIME
            | cb::LEVEL_CHUNK_WITH_LIGHT
            | cb::CHUNK_BATCH_START
            | cb::CHUNK_BATCH_FINISHED
            | cb::FORGET_LEVEL_CHUNK
            | cb::LIGHT_UPDATE
            | cb::COMMANDS
            | cb::UPDATE_RECIPES
            | cb::UPDATE_TAGS
    )
}

/// A readable summary of a packet.
fn summary(packet: &Captured) -> String {
    let body = packet.body.as_slice();
    if is_rendered(packet.id, RenderOptions::default()) {
        return render(std::slice::from_ref(packet), RenderOptions::default()).join("; ");
    }
    match packet.id {
        cb::TICKING_STATE => format!("{:?}", decode_exact::<TickingState>(body)),
        cb::TICKING_STEP => format!("{:?}", decode_exact::<TickingStep>(body)),
        cb::SET_TIME => decode_exact::<SetTime>(body).map_or_else(
            |e| format!("<{e}>"),
            |t| format!("game time {}", t.game_time),
        ),
        cb::ENTITY_EVENT => format!(
            "{:?}",
            decode_exact::<plank_protocol::packets::play::EntityEvent>(body)
        ),
        cb::SYSTEM_CHAT => {
            SystemMessage::from_body(body).map_or_else(|e| format!("<{e}>"), |m| m.plain())
        }
        cb::BLOCK_CHANGED_ACK => format!("{:?}", decode_exact::<VarInt>(body)),
        _ => String::new(),
    }
}

/// The staged capture: one folder per step, `capture.txt` and `notes.txt`.
struct Recorder {
    dir: PathBuf,
    listing: String,
    notes: String,
}

impl Recorder {
    fn new(name: &str) -> Self {
        let dir = staging_dir().join("m9").join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            listing: String::new(),
            notes: String::new(),
        }
    }

    fn note(&mut self, text: &str) {
        let _ = writeln!(self.notes, "{text}");
        println!("note: {text}");
    }

    fn listing(&mut self, text: &str) {
        let _ = writeln!(self.listing, "{text}");
    }

    /// Lists and stages what every player of `script` received since `marks`, timed from
    /// `t0`.
    fn record(&mut self, step: &str, script: &TickScript<'_>, marks: &[usize], t0: Instant) {
        self.listing(&format!("\n== {step}"));
        println!("== {step}");
        let dir = self.dir.join(step);
        fs::create_dir_all(&dir).unwrap();
        for (player, &mark) in script.players().iter().zip(marks) {
            let who = player.name.to_ascii_lowercase();
            let session = &player.session;
            let packets = &session.trace().packets[mark..];
            let _ = writeln!(
                self.listing,
                "-- {} ({} packets)",
                player.name,
                packets.len()
            );
            let mut debug_events = 0;
            for (offset, packet) in packets.iter().enumerate() {
                let index = mark + offset;
                let ms = session.arrival(index).map_or(-1, |at| {
                    i64::try_from(at.saturating_duration_since(t0).as_millis()).unwrap_or(-1)
                });
                let name = short_name(packet);
                if packet.state != State::Play || is_noise(packet.id) {
                    let extra = if packet.id == cb::SET_TIME {
                        format!(" | {}", summary(packet))
                    } else {
                        String::new()
                    };
                    let _ = writeln!(
                        self.listing,
                        "{offset:04} +{ms}ms {name} {}{extra}",
                        packet.body.len()
                    );
                    continue;
                }
                let stage = packet.id != cb::DEBUG_EVENT || {
                    debug_events += 1;
                    debug_events <= STAGED_DEBUG_EVENTS
                };
                if stage {
                    fs::write(
                        dir.join(format!("{who}.{offset:04}.{name}.bin")),
                        &packet.body,
                    )
                    .unwrap();
                }
                let _ = writeln!(
                    self.listing,
                    "{offset:04} +{ms}ms {name} {} | {}\n    {}",
                    packet.body.len(),
                    summary(packet),
                    hex(&packet.body[..packet.body.len().min(512)])
                );
            }
        }
    }

    /// Records a [`StepRecord`] of the script (from its start marks).
    fn record_step(
        &mut self,
        step: &str,
        script: &TickScript<'_>,
        record: &StepRecord,
        t0: Instant,
    ) {
        let marks: Marks = record.players.iter().map(|p| p.start).collect();
        self.record(step, script, &marks, t0);
        for player in &record.players {
            if !player.early.is_empty() {
                self.note(&format!(
                    "{step}: {} received rendered packets before ticking_step: {:?}",
                    player.name, player.early
                ));
            }
        }
    }

    fn finish(&self) {
        fs::write(self.dir.join("capture.txt"), &self.listing).unwrap();
        fs::write(self.dir.join("notes.txt"), &self.notes).unwrap();
        println!("staged in {}", self.dir.display());
    }
}

/// The `neighbor_updates` positions `name` received in trace range `from..to`.
fn neighbor_updates(script: &TickScript<'_>, name: &str, from: usize, to: usize) -> Vec<BlockPos> {
    let player = script.players().iter().find(|p| p.name == name).unwrap();
    player.session.trace().packets[from..to]
        .iter()
        .filter(|p| p.state == State::Play && p.id == cb::DEBUG_EVENT)
        .filter_map(|p| {
            decode_exact::<DebugEvent>(&p.body)
                .ok()?
                .neighbor_update_pos()
        })
        .collect()
}

fn positions(list: &[BlockPos]) -> String {
    list.iter()
        .map(|p| format!("({},{},{})", p.x, p.y, p.z))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The last record of the script.
fn last(script: &TickScript<'_>) -> StepRecord {
    script.records().last().unwrap().clone()
}

/// Milliseconds from the step's `ticking_step` to the last rendered packet, per player.
fn step_spread(script: &TickScript<'_>, record: &StepRecord) -> Vec<(String, i64)> {
    record
        .players
        .iter()
        .filter_map(|p| {
            let delimiter = p.delimiter?;
            let session = &script.players().iter().find(|s| s.name == p.name)?.session;
            let start = session.arrival(delimiter)?;
            let last = (delimiter + 1..p.end)
                .filter(|&i| {
                    let packet = &session.trace().packets[i];
                    packet.state == State::Play && is_rendered(packet.id, RenderOptions::default())
                })
                .filter_map(|i| session.arrival(i))
                .max()?;
            let ms = i64::try_from(last.saturating_duration_since(start).as_millis()).ok()?;
            Some((p.name.clone(), ms))
        })
        .collect()
}

/// Alpha uses its empty hand on the top face of `pos`.
async fn click(script: &mut TickScript<'_>, pos: BlockPos) -> Result<i32> {
    script
        .session("Alpha")?
        .use_item_on(InteractionHand::MainHand, pos, 1, face_centre(1))
        .await
}

/// Runs `command` (set-up) and lists it with its answer.
async fn setup(script: &mut TickScript<'_>, rec: &mut Recorder, command: &str) -> Result<()> {
    let answer = script.command(command).await?;
    rec.listing(&format!("rcon `{command}` -> {}", answer.trim()));
    Ok(())
}

/// Runs one recorded step and lists it.
async fn step(script: &mut TickScript<'_>, rec: &mut Recorder, label: &str) -> Result<StepRecord> {
    let t0 = Instant::now();
    script.step(label).await?;
    let record = last(script);
    rec.record_step(label, script, &record, t0);
    Ok(record)
}

/// Runs one recorded RCON command between ticks and lists it.
async fn action(
    script: &mut TickScript<'_>,
    rec: &mut Recorder,
    label: &str,
    command: &str,
) -> Result<StepRecord> {
    let t0 = Instant::now();
    let answer = script.command_step(label, command).await?;
    rec.listing(&format!("\nrcon `{command}` -> {}", answer.trim()));
    let record = last(script);
    rec.record_step(label, script, &record, t0);
    Ok(record)
}

/// Alpha clicks `pos` between ticks; the click is recorded as an action.
async fn click_action(
    script: &mut TickScript<'_>,
    rec: &mut Recorder,
    label: &str,
    pos: BlockPos,
) -> Result<StepRecord> {
    let t0 = Instant::now();
    let marks = script.begin();
    click(script, pos).await?;
    script.end(label, &marks).await?;
    let record = last(script);
    rec.record_step(label, script, &record, t0);
    Ok(record)
}

fn count_updates(record: &StepRecord, name: &str) -> usize {
    record
        .lines(name)
        .iter()
        .filter(|l| l.starts_with("neighbor_update"))
        .count()
}

/// S7 and S1 on one throwaway Paper (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn capture_m9_ticks() {
    let server = TickServer::start(Kind::Paper, &TickSetup::default()).unwrap();
    let mut rec = Recorder::new("ticks");
    let result = runtime().block_on(run(&server, &mut rec));
    if let Err(e) = &result {
        rec.note(&format!("FAILED: {e:#}"));
    }
    rec.finish();
    if let Some(Ok(log)) = server.paper().map(ThrowawayPaper::log) {
        fs::write(rec.dir.join("paper.log"), log).unwrap();
    }
    drop(server);
    result.unwrap();
}

async fn run(server: &TickServer, rec: &mut Recorder) -> Result<()> {
    let t0 = Instant::now();
    let mut script = TickScript::start(server, &["Alpha", "Bravo"]).await?;
    rec.record("00_join", &script, &[0, 0], t0);
    for player in script.players() {
        let trace = player.session.trace();
        rec.note(&format!(
            "join {}: permission level {:?}, ticking_state {:?}, ticking_step {:?}",
            player.name,
            trace.permission_level()?,
            trace.ticking_states()?,
            trace.ticking_steps()?
        ));
    }

    rec.listing("\n== build");
    for command in BUILD {
        setup(&mut script, rec, command).await?;
    }

    // ---------------------------------------------------------------------------------------
    // S7: frozen stepping
    // ---------------------------------------------------------------------------------------
    rec.note("\n## S7 frozen stepping");

    // Game time while frozen: time updates every 20 wall ticks, game time constant.
    let marks = script.begin();
    let t0 = Instant::now();
    script.wait(Duration::from_secs(3)).await?;
    rec.record("s7_01_frozen_wait", &script, &marks, t0);
    let times = |script: &TickScript<'_>, from: usize| -> Vec<i64> {
        script.players()[0]
            .session
            .trace()
            .play_since(from, cb::SET_TIME)
            .filter_map(|p| decode_exact::<SetTime>(&p.body).ok())
            .map(|t| t.game_time)
            .collect()
    };
    let frozen_times = times(&script, marks[0]);
    rec.note(&format!(
        "s7 frozen 3 s: set_time game times {frozen_times:?}"
    ));
    let rendered = render(
        &script.players()[0].session.trace().packets[marks[0]..],
        RenderOptions::default(),
    );
    rec.note(&format!("s7 frozen 3 s: rendered packets {rendered:?}"));

    // A note block clicked while frozen.
    let record = click_action(&mut script, rec, "s7_02_note_click", NOTE).await?;
    rec.note(&format!(
        "s7 note click (frozen) @Alpha: {:?}",
        record.lines("Alpha")
    ));
    rec.note(&format!(
        "s7 note click (frozen) @Bravo: {:?}",
        record.lines("Bravo")
    ));
    for i in 1..=2 {
        let record = step(&mut script, rec, &format!("s7_03_note_step{i}")).await?;
        rec.note(&format!(
            "s7 note step {i} @Alpha: {:?} | @Bravo: {:?} | spread {:?}",
            record.lines("Alpha"),
            record.lines("Bravo"),
            step_spread(&script, &record)
        ));
    }

    // Ticks scheduled while frozen: repeater B (2 ticks) and C (8 ticks) get their input.
    for (label, pos) in [("s7_04_input_b", INPUT_B), ("s7_04_input_c", INPUT_C)] {
        let command = format!(
            "setblock {} {} {} minecraft:redstone_block",
            pos.x, pos.y, pos.z
        );
        let record = action(&mut script, rec, label, &command).await?;
        rec.note(&format!("{label} @Alpha: {:?}", record.lines("Alpha")));
    }
    for i in 1..=9 {
        let record = step(&mut script, rec, &format!("s7_05_repeaters_step{i}")).await?;
        let lines = record.lines("Alpha");
        let b = lines.iter().any(|l| {
            l.contains(&format!(
                "({}, {}, {}) repeater",
                REPEATER_B.x, REPEATER_B.y, REPEATER_B.z
            ))
        });
        let c = lines.iter().any(|l| {
            l.contains(&format!(
                "({}, {}, {}) repeater",
                REPEATER_C.x, REPEATER_C.y, REPEATER_C.z
            ))
        });
        let blocks: Vec<&String> = lines
            .iter()
            .filter(|l| !l.starts_with("neighbor_update"))
            .collect();
        rec.note(&format!(
            "s7 repeaters step {i}: B changed {b}, C changed {c}; @Alpha {blocks:?}; spread {:?}",
            step_spread(&script, &record)
        ));
    }

    // Frozen with a pending tick: nothing rendered between steps.
    let record = action(
        &mut script,
        rec,
        "s7_06_input_b_off",
        "setblock 2 -60 6 minecraft:air",
    )
    .await?;
    rec.note(&format!(
        "s7 input B removed @Alpha: {:?}",
        record.lines("Alpha")
    ));
    let marks = script.begin();
    let t0 = Instant::now();
    script.wait(Duration::from_secs(2)).await?;
    rec.record("s7_07_pending_wait", &script, &marks, t0);
    let idle = render(
        &script.players()[0].session.trace().packets[marks[0]..],
        RenderOptions::default(),
    );
    rec.note(&format!(
        "s7 2 s frozen with a pending tick: rendered {idle:?}"
    ));
    for i in 1..=7 {
        let record = step(&mut script, rec, &format!("s7_08_b_off_step{i}")).await?;
        let blocks: Vec<&String> = record
            .lines("Alpha")
            .iter()
            .filter(|l| !l.starts_with("neighbor_update"))
            .collect();
        rec.note(&format!("s7 B off step {i}: @Alpha {blocks:?}"));
    }

    // `tick step 3` at once: one ticking_step for three ticks.
    let record = action(
        &mut script,
        rec,
        "s7_09_input_b_on",
        "setblock 2 -60 6 minecraft:redstone_block",
    )
    .await?;
    rec.note(&format!(
        "s7 input B again @Alpha: {:?}",
        record.lines("Alpha")
    ));
    let mark = script.players()[0].session.mark();
    let record = action(&mut script, rec, "s7_10_step3_at_once", "tick step 3").await?;
    let steps: Vec<i32> = script.players()[0]
        .session
        .trace()
        .play_since(mark, cb::TICKING_STEP)
        .filter_map(|p| decode_exact::<VarInt>(&p.body).ok())
        .map(|v| v.0)
        .collect();
    rec.note(&format!(
        "s7 tick step 3: ticking_step values {steps:?}; @Alpha {:?}",
        record.lines("Alpha")
    ));
    let marks = script.begin();
    let t0 = Instant::now();
    script.wait(Duration::from_secs(2)).await?;
    rec.record("s7_11_after_step3", &script, &marks, t0);
    let late: Vec<i32> = script.players()[0]
        .session
        .trace()
        .play_since(marks[0], cb::TICKING_STEP)
        .filter_map(|p| decode_exact::<VarInt>(&p.body).ok())
        .map(|v| v.0)
        .collect();
    rec.note(&format!(
        "s7 2 s after the three steps: ticking_step values {late:?}"
    ));
    let marks = script.begin();
    script.wait(Duration::from_millis(1500)).await?;
    let stepped_times = times(&script, marks[0]);
    rec.note(&format!(
        "s7 game time: frozen {frozen_times:?}, after {} single steps and one `tick step 3`: {stepped_times:?}",
        script.steps_run()
    ));
    let all_steps: Vec<i32> = script.players()[1]
        .session
        .trace()
        .ticking_steps()?
        .iter()
        .map(|s| s.steps.0)
        .collect();
    rec.note(&format!(
        "s7 every ticking_step Bravo received: {all_steps:?}"
    ));

    // ---------------------------------------------------------------------------------------
    // S1: neighbor_updates debug events
    // ---------------------------------------------------------------------------------------
    rec.note("\n## S1 neighbor_updates");

    // Before any subscription.
    let record = click_action(&mut script, rec, "s1_01_click_unsubscribed", LEVER).await?;
    rec.note(&format!(
        "s1 click without subscription: neighbor updates @Alpha {}, lines {:?}",
        count_updates(&record, "Alpha"),
        record.lines("Alpha")
    ));

    // Clicks in consecutive gaps between frozen ticks: the first one is sent together with
    // both subscription requests, each next one as soon as the previous click's block change
    // arrived (the end of the tick after it).
    let loop_marks = script.begin();
    let t0 = Instant::now();
    let mut clicks = Vec::new();
    for k in 0..10 {
        let mark = script.players()[0].session.mark();
        let sent = Instant::now();
        if k == 0 {
            script
                .session("Alpha")?
                .request_debug_subscriptions(&[NEIGHBOR_UPDATES])
                .await?;
            script
                .session("Bravo")?
                .request_debug_subscriptions(&[NEIGHBOR_UPDATES])
                .await?;
        }
        click(&mut script, LEVER).await?;
        // The handler answers at once with `block_update`s of the clicked block and the one
        // above it; the tick after the click broadcasts the lever and the wire (and the lamp
        // when it lights) as one `section_blocks_update`: its arrival ends that tick.
        let mut changed = None;
        script
            .session("Alpha")?
            .pump_until(CLICK_TIMEOUT, &mut |t| {
                changed = t.packets[mark..]
                    .iter()
                    .position(|p| p.state == State::Play && p.id == cb::SECTION_BLOCKS_UPDATE)
                    .map(|i| mark + i);
                changed.is_some()
            })
            .await?;
        let changed = changed.context("no block change after a lever click")?;
        clicks.push((k, mark, changed, sent));
    }
    script.settle().await?;
    rec.record("s1_02_click_loop", &script, &loop_marks, t0);
    let alpha_end = script.players()[0].session.mark();
    for (i, &(k, mark, changed, sent)) in clicks.iter().enumerate() {
        let updates = neighbor_updates(&script, "Alpha", mark, changed + 1);
        let next = clicks.get(i + 1).map_or(alpha_end, |c| c.1);
        let between = neighbor_updates(&script, "Alpha", changed + 1, next);
        let session = &script.players()[0].session;
        let change_ms = session
            .arrival(changed)
            .map(|at| at.saturating_duration_since(sent).as_millis());
        rec.note(&format!(
            "s1 click {k} (gap {k} after the subscription): {} neighbor updates before its block change \
             (+{change_ms:?} ms), {} after it",
            updates.len(),
            between.len()
        ));
    }
    let bravo = &script.players()[1].session;
    let bravo_updates = bravo.trace().neighbor_updates_since(loop_marks[1])?;
    rec.note(&format!(
        "s1 click loop: Bravo (no operator) received {} neighbor updates",
        bravo_updates.len()
    ));
    // The full streams of the last two clicks (one lever off, one lever on).
    for &(k, mark, changed, _) in clicks.iter().rev().take(2).rev() {
        let updates = neighbor_updates(&script, "Alpha", mark, changed + 1);
        rec.note(&format!(
            "s1 click {k} stream ({}): {}",
            updates.len(),
            positions(&updates)
        ));
    }
    // Framing: every packet kind Alpha received during the loop.
    let mut kinds = std::collections::BTreeMap::<String, usize>::new();
    for packet in &script.players()[0].session.trace().packets[loop_marks[0]..] {
        *kinds.entry(short_name(packet)).or_default() += 1;
    }
    rec.note(&format!("s1 click loop packet kinds @Alpha: {kinds:?}"));

    // Tick phase: a repeater tick traced in a step.
    let record = action(
        &mut script,
        rec,
        "s1_03_input_e",
        &format!(
            "setblock {} {} {} minecraft:redstone_block",
            INPUT_E.x, INPUT_E.y, INPUT_E.z
        ),
    )
    .await?;
    rec.note(&format!(
        "s1 input E (RCON between ticks): {} neighbor updates: {:?}",
        count_updates(&record, "Alpha"),
        record.lines("Alpha")
    ));
    for i in 1..=3 {
        let record = step(&mut script, rec, &format!("s1_04_e_step{i}")).await?;
        rec.note(&format!(
            "s1 E step {i}: {} neighbor updates @Alpha, {} @Bravo: {:?}",
            count_updates(&record, "Alpha"),
            count_updates(&record, "Bravo"),
            record.lines("Alpha")
        ));
    }

    // Operator status is checked every tick.
    setup(&mut script, rec, "deop Alpha").await?;
    script.wait(Duration::from_millis(500)).await?;
    let record = click_action(&mut script, rec, "s1_05_click_deopped", LEVER).await?;
    rec.note(&format!(
        "s1 click after deop (no new request): {} neighbor updates",
        count_updates(&record, "Alpha")
    ));
    setup(&mut script, rec, "op Alpha").await?;
    script.wait(Duration::from_millis(500)).await?;
    let record = click_action(&mut script, rec, "s1_06_click_reopped", LEVER).await?;
    rec.note(&format!(
        "s1 click after op again (no new request): {} neighbor updates",
        count_updates(&record, "Alpha")
    ));

    // An empty request cancels.
    script
        .session("Alpha")?
        .request_debug_subscriptions(&[])
        .await?;
    script.wait(Duration::from_millis(500)).await?;
    let record = click_action(&mut script, rec, "s1_07_click_cancelled", LEVER).await?;
    rec.note(&format!(
        "s1 click after an empty request: {} neighbor updates",
        count_updates(&record, "Alpha")
    ));

    // Subscribing through the harness (request, then SUBSCRIBE_WAIT of frozen ticks).
    script.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    let record = click_action(&mut script, rec, "s1_08_click_harness", LEVER).await?;
    rec.note(&format!(
        "s1 click after TickScript::subscribe: {} neighbor updates",
        count_updates(&record, "Alpha")
    ));

    let report = script.finish().await?;
    let mut rows = String::new();
    for (label, value) in &report.rows {
        let _ = writeln!(rows, "{label}: {value}");
    }
    fs::write(rec.dir.join("report.txt"), rows)?;
    Ok(())
}

/// S6: the JDK's `HashSet`/`HashMap` orders of block positions (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker"]
fn java_hash_cases() {
    const JDK_IMAGE: &str = "eclipse-temurin:25-jdk";
    let work = tempfile::tempdir().unwrap();
    let dir = work.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    fs::copy(
        workspace_root().join("xtask/probe/JavaHashCases.java"),
        dir.join("JavaHashCases.java"),
    )
    .unwrap();
    let name = format!("plank-javahash-{}", std::process::id());
    let id = docker([
        "create",
        "--name",
        name.as_str(),
        "--label",
        "plank.throwaway=1",
        "-w",
        "/work",
        JDK_IMAGE,
        "java",
        "--add-opens",
        "java.base/java.util=ALL-UNNAMED",
        "JavaHashCases.java",
        "/work/java_hash_cases.txt",
    ])
    .unwrap()
    .trim()
    .to_owned();
    let result = (|| -> Result<()> {
        // `<dir>/.` copies the contents: `-w` already created /work in the container.
        let source = dir.join(".").to_string_lossy().into_owned();
        docker(["cp".to_owned(), source, format!("{id}:/work")])?;
        let out = docker(["start", "-a", id.as_str()])?;
        println!("{out}");
        let code = docker(["inspect", "--format", "{{.State.ExitCode}}", id.as_str()])?;
        anyhow::ensure!(code.trim() == "0", "JavaHashCases exited with {code}");
        let dest = staging_dir().join("m9").join("java_hash");
        if dest.exists() {
            fs::remove_dir_all(&dest)?;
        }
        fs::create_dir_all(&dest)?;
        docker_cp_out(
            &id,
            "/work/java_hash_cases.txt",
            &dest.join("java_hash_cases.txt"),
        )?;
        let text = fs::read_to_string(dest.join("java_hash_cases.txt"))?;
        let sets = text.lines().filter(|l| l.starts_with("set ")).count();
        let maps = text.lines().filter(|l| l.starts_with("map ")).count();
        let trees = text.lines().filter(|l| l.ends_with(" tree")).count();
        println!(
            "staged {}: {} bytes, {sets} set cases, {maps} map cases ({trees} treeified)",
            dest.display(),
            text.len()
        );
        for line in text.lines().filter(|l| l.starts_with('#')).take(3) {
            println!("{line}");
        }
        // The design's worked examples (RS §1.6.4).
        anyhow::ensure!(text.contains("\nset 0 64 0 0146235\n"), "(0, 64, 0) order");
        anyhow::ensure!(
            text.contains("\nset -1 64 -1 2350146\n"),
            "(-1, 64, -1) order"
        );
        Ok(())
    })();
    docker(["rm", "-f", "-v", id.as_str()]).unwrap();
    result.unwrap();
}
