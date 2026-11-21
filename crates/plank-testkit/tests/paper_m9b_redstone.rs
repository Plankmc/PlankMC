//! M9b W0-X3: rails (spike S8) and the daylight detector with sky darkening (spike S9) of the
//! M9b design (`reference/m9-research/M9B-DESIGN.md` §3 W0-X), captured frozen and stepped with
//! an operator subscribed to `minecraft:neighbor_updates`.
//!
//! One-off research runs: `#[ignore]`, Docker only, one container at a time per test.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m9b_redstone::/)'
//! ```
//!
//! * [`spike_s8_rails`] builds every rail scene with `/setblock` on a throwaway Paper 26.3
//!   (`plank_testkit::tick_cases::TickServer`: flat, no structures, view and simulation distance
//!   4, Alpha an operator), triggers it with one action (a non-strict `/setblock`, a lever click
//!   or a placement) and steps once after it. The same script then runs on the official 26.3
//!   server (`server.jar` from the `cargo xtask extract-data` cache, or the file named by
//!   `PLANK_VANILLA_JAR`, SHA-1 checked) in an `eclipse-temurin:25-jdk` container, so the cases
//!   where Paper's "Fix some rails connecting improperly" changes the outcome are measured on both
//!   sides; `compare.txt` lists, per record, whether the block packets and the update trace
//!   match.
//! * [`spike_s9_daylight`] (Paper only) places daylight detectors (normal and inverted, under
//!   open sky and with sky light 14), stops the day clock (`advance_time false`) and sweeps
//!   `time set t` (every 500 ticks and the sky keyframes 133, 11867, 13670, 22330) followed by
//!   `tick step 20` under clear weather, rain and thunder; it samples the rain and thunder ramps
//!   tick by tick by toggling a detector twice between steps (the toggle recomputes at once),
//!   finds the first tick of the day where the darkening reaches 1 and checks, with the clock
//!   running, whether a detector update uses the clock of its own tick.
//! * [`spike_s9_weather_tick`] (Paper only) starts rain, then thunder, so that a weather-level
//!   step that changes the darkening falls on a detector update tick: whether the update uses the
//!   weather level of its own tick.
//!
//! Output in `target/fixture-staging/m9b/{rails/{paper,vanilla},daylight,weather_tick}/`: `capture.txt`
//! (every window: commands, rendered packets, the annotated `neighbor_updates` trace, other
//! packet names), `notes.txt` (the summaries and tables the answers quote) and, for the rails,
//! `compare.txt`. A failing scene is recorded in `notes.txt` and the run goes on. The answers are
//! in `reference/m9-research/spikes-m9b-x3.md`.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear research script.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail, ensure};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockUpdate, GameEvent, InteractionHand, SectionBlocksUpdate, debug_subscription, game_event,
};
use plank_protocol::types::direction;
use plank_protocol::{State, decode_exact};
use plank_testkit::blocks_cases::{pos_text, state_name};
use plank_testkit::client::{Captured, Session, operators_json};
use plank_testkit::debug_trace;
use plank_testkit::fixtures::{staging_dir, target_dir, workspace_root};
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::{self, DoneEvent, DoneWatch, TarPlan};
use plank_testkit::rcon::{Rcon, RconTarget};
use plank_testkit::tick_cases::{
    Kind, OPERATOR_LEVEL, RenderOptions, SUBSCRIBE_WAIT, TickServer, TickSetup, find_ticking_step,
    is_rendered, render,
};
use plank_types::BlockPos;

/// Quiet period (no rendered packet) that ends a window.
const QUIET: Duration = Duration::from_millis(300);
/// The longest a window may keep receiving rendered packets.
const MAX: Duration = Duration::from_secs(10);
/// How long the `ticking_step` of a step may take to arrive.
const DELIMITER_TIMEOUT: Duration = Duration::from_secs(10);
/// What the windows render: pitches and the `neighbor_update` lines.
const OPTIONS: RenderOptions = RenderOptions {
    pitch: true,
    debug_events: true,
};
/// View and simulation distance of both servers (the `TickSetup` default).
const VIEW: u8 = 4;

/// SHA-1 of the 26.3 `server.jar` in Mojang's version manifest.
const MOJANG_SERVER_SHA1: &str = "33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c";
/// The JDK image of the vanilla server (the data probe's image).
const VANILLA_IMAGE: &str = "eclipse-temurin:25-jdk";
const VANILLA_RCON_PASSWORD: &str = "plank-vanilla";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// `/setblock` of `state` (without `minecraft:`) at `pos`.
fn sb(pos: BlockPos, state: &str) -> String {
    format!("setblock {} {} {} minecraft:{state}", pos.x, pos.y, pos.z)
}

/// A position as a map key (`BlockPos` has no order).
fn key(pos: BlockPos) -> (i32, i32, i32) {
    (pos.x, pos.y, pos.z)
}

fn positions(list: &[BlockPos]) -> String {
    list.iter()
        .map(|p| format!("({},{},{})", p.x, p.y, p.z))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The last integer in an RCON answer (`The time is 1234`).
fn last_int(text: &str) -> Result<i64> {
    text.split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .rfind(|part| !part.is_empty() && part != &"-")
        .and_then(|part| part.parse().ok())
        .with_context(|| format!("no number in {text:?}"))
}

/// Packets never listed by name (periodic or chunk traffic).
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
            | cb::SYSTEM_CHAT
            | cb::TICKING_STEP
    )
}

/// The names (with counts) of the play packets of a window that are neither rendered nor noise.
fn other_packets(packets: &[Captured]) -> String {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for packet in packets {
        if packet.state != State::Play || is_rendered(packet.id, OPTIONS) || is_noise(packet.id) {
            continue;
        }
        let name = packet.name().trim_start_matches("minecraft:").to_owned();
        match counts.iter_mut().find(|(n, _)| *n == name) {
            Some((_, count)) => *count += 1,
            None => counts.push((name, 1)),
        }
    }
    counts
        .iter()
        .map(|(name, count)| {
            if *count == 1 {
                name.clone()
            } else {
                format!("{name}x{count}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

// =============================================================================================
// The vanilla server
// =============================================================================================

/// The official 26.3 server in a throwaway JDK container (removed on drop), Alpha an operator.
struct Vanilla {
    id: String,
    name: String,
    addr: SocketAddr,
    rcon: RconTarget,
}

/// `server.properties` of the vanilla server: offline, flat, no structures, RCON on, the
/// distances of the Paper throwaway, no spawn protection, never paused, no allow list.
fn vanilla_properties() -> String {
    format!(
        "online-mode=false\n\
         white-list=false\n\
         enforce-whitelist=false\n\
         enforce-secure-profile=false\n\
         enable-rcon=true\n\
         rcon.port=25575\n\
         rcon.password={VANILLA_RCON_PASSWORD}\n\
         server-port=25565\n\
         level-type=minecraft\\:flat\n\
         level-seed=1234567890\n\
         generate-structures=false\n\
         view-distance={VIEW}\n\
         simulation-distance={VIEW}\n\
         spawn-protection=0\n\
         pause-when-empty-seconds=-1\n\
         max-tick-time=-1\n\
         sync-chunk-writes=true\n"
    )
}

impl Vanilla {
    /// The cached server jar (see the module documentation).
    fn jar() -> Result<PathBuf> {
        if let Some(path) = std::env::var_os("PLANK_VANILLA_JAR").filter(|v| !v.is_empty()) {
            return Ok(PathBuf::from(path));
        }
        let relative = Path::new("xtask-cache")
            .join("mojang-26.3")
            .join("server.jar");
        [
            target_dir().join(&relative),
            workspace_root().join("target").join(&relative),
        ]
        .into_iter()
        .find(|p| p.is_file())
        .context(
            "no cached vanilla server.jar: run `cargo xtask extract-data` or set PLANK_VANILLA_JAR",
        )
    }

    fn start() -> Result<Self> {
        let jar = Self::jar()?;
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let name = format!("plank-m9b-vanilla-{}-{nanos:08x}", std::process::id());
        let id = paper::docker([
            "create",
            "--name",
            &name,
            "--label",
            "plank.m9b.vanilla=1",
            "-p",
            "127.0.0.1::25565",
            "-p",
            "127.0.0.1::25575",
            "-w",
            "/data",
            VANILLA_IMAGE,
            "java",
            "-Xms1G",
            "-Xmx1G",
            "-jar",
            "server.jar",
            "nogui",
        ])
        .context("creating the vanilla server container")?
        .trim()
        .to_owned();
        let unbound = SocketAddr::from(([127, 0, 0, 1], 0));
        // From here on, `Drop` removes the container whatever fails.
        let mut server = Self {
            id,
            name,
            addr: unbound,
            rcon: RconTarget::new(unbound, VANILLA_RCON_PASSWORD),
        };
        let mut plan = TarPlan::new(0, 0);
        plan.add_dir("data");
        plan.add_file("data/server.jar", &jar)?;
        plan.add_bytes("data/eula.txt", "eula=true\n");
        plan.add_bytes("data/server.properties", vanilla_properties());
        plan.add_bytes(
            "data/ops.json",
            operators_json(&["Alpha"], OPERATOR_LEVEL).into_bytes(),
        );
        plan.copy_into(&server.id, "/")?;
        let started = Instant::now();
        paper::docker(["start", server.id.as_str()])?;
        let watch = DoneWatch::follow(&server.id)?;
        match watch.next(Duration::from_secs(300)) {
            DoneEvent::Done => {}
            other => bail!(
                "the vanilla server did not log Done ({other:?}): {}",
                server.log_tail()
            ),
        }
        let sha1 = paper::docker(["exec", server.id.as_str(), "sha1sum", "/data/server.jar"])?;
        if !sha1.starts_with(MOJANG_SERVER_SHA1) {
            bail!("server.jar SHA-1 {sha1:?} is not Mojang's {MOJANG_SERVER_SHA1}");
        }
        let ports = paper::docker(["port", server.id.as_str()])?;
        server.addr = published(&ports, 25565)?;
        server.rcon = RconTarget::new(published(&ports, 25575)?, VANILLA_RCON_PASSWORD);
        let mut rcon = server.rcon.wait_ready(Duration::from_secs(60))?;
        // The world rules `TickServer` applies to Paper.
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule respawn_radius 0",
            "gamerule random_tick_speed 0",
            "gamerule advance_weather false",
            "weather clear 1000000",
            "setworldspawn 0 -60 0",
            "kill @e[type=!minecraft:player]",
        ] {
            let answer = rcon.command(rule)?;
            println!("vanilla `{rule}`: {}", answer.trim());
        }
        println!(
            "[vanilla] {} ready after {:.1} s (server.jar SHA-1 {MOJANG_SERVER_SHA1})",
            server.name,
            started.elapsed().as_secs_f64()
        );
        Ok(server)
    }

    fn log_tail(&self) -> String {
        match paper::docker(["logs", "--tail", "40", self.id.as_str()]) {
            Ok(text) => text,
            Err(e) => format!("(docker logs failed: {e:#})"),
        }
    }
}

impl Drop for Vanilla {
    fn drop(&mut self) {
        if let Err(e) = paper::docker(["rm", "-f", "-v", self.id.as_str()]) {
            println!("warning: could not remove {}: {e:#}", self.name);
        }
    }
}

/// The IPv4 host address `port/tcp` is published on, from `docker port` output.
fn published(text: &str, port: u16) -> Result<SocketAddr> {
    let wanted = format!("{port}/tcp");
    text.lines()
        .filter_map(|line| {
            let (container, host) = line.split_once("->")?;
            (container.trim() == wanted)
                .then(|| host.trim().parse::<SocketAddr>().ok())
                .flatten()
        })
        .find(SocketAddr::is_ipv4)
        .with_context(|| format!("port {port} not published: {text:?}"))
}

// =============================================================================================
// The driver
// =============================================================================================

/// One recorded window.
#[derive(Debug, Clone)]
struct Rec {
    label: String,
    /// Rendered packets before the step's `ticking_step` (steps only; normally empty).
    early: Vec<String>,
    /// Rendered packets of the window (after the delimiter for a step).
    lines: Vec<String>,
    /// The other packets of the window, by name.
    others: String,
}

impl Rec {
    fn trace(&self) -> Vec<BlockPos> {
        debug_trace::of_lines(&self.lines)
    }

    fn blocks(&self) -> Vec<String> {
        debug_trace::without_updates(&self.lines)
    }
}

/// One frozen server driven by RCON and Alpha (an operator subscribed to `neighbor_updates`).
/// Like `tick_cases::TickScript`, but over any server address, so the vanilla server runs the
/// same script.
struct Run {
    server: &'static str,
    rcon: Rcon,
    alpha: Session,
    listing: String,
    notes: String,
    records: Vec<Rec>,
}

impl Run {
    /// Freezes the game, joins Alpha as an operator and subscribes it to `neighbor_updates`.
    async fn start(server: &'static str, addr: SocketAddr, target: &RconTarget) -> Result<Self> {
        let mut rcon = target.wait_ready(Duration::from_secs(60))?;
        let frozen = rcon.command("tick freeze")?;
        ensure!(
            frozen.to_ascii_lowercase().contains("frozen"),
            "tick freeze answered {frozen:?}"
        );
        let alpha = Session::join_op(addr, "Alpha", OPERATOR_LEVEL).await?;
        let mut run = Self {
            server,
            rcon,
            alpha,
            listing: String::new(),
            notes: String::new(),
            records: Vec::new(),
        };
        run.settle().await?;
        run.alpha
            .request_debug_subscriptions(&[debug_subscription::NEIGHBOR_UPDATES])
            .await?;
        run.alpha.pump_for(SUBSCRIBE_WAIT).await?;
        run.settle().await?;
        run.note(&format!(
            "joined: Alpha at {:?}, permission level {:?}",
            run.alpha.position(),
            run.alpha.trace().permission_level()?
        ));
        Ok(run)
    }

    fn note(&mut self, text: &str) {
        let _ = writeln!(self.notes, "{text}");
        println!("[{}] {text}", self.server);
    }

    fn outcome(&mut self, scene: &str, result: Result<()>) {
        if let Err(e) = result {
            self.note(&format!("SCENE {scene} FAILED: {e:#}"));
        }
    }

    /// Runs `command` through RCON and lists it.
    fn rc(&mut self, command: &str) -> Result<String> {
        let answer = self.rcon.command(command)?;
        let _ = writeln!(self.listing, "rcon `{command}` -> {}", answer.trim());
        Ok(answer)
    }

    /// Runs `command` through RCON without listing it (probes and time queries).
    fn query(&mut self, command: &str) -> Result<String> {
        self.rcon.command(command)
    }

    /// Reads Alpha until no rendered packet arrived for [`QUIET`].
    async fn settle(&mut self) -> Result<()> {
        let quiet = self
            .alpha
            .pump_until_signal_quiet(QUIET, MAX, &mut |p| {
                p.state == State::Play && is_rendered(p.id, OPTIONS)
            })
            .await?;
        ensure!(quiet, "{} was not quiet within {MAX:?}", self.server);
        Ok(())
    }

    /// Lets `duration` of wall time pass (frozen ticks keep running), then settles.
    async fn wait(&mut self, duration: Duration) -> Result<()> {
        self.alpha.pump_for(duration).await?;
        self.settle().await
    }

    /// Set-up commands: run, listed, not recorded.
    async fn setup(&mut self, commands: &[String]) -> Result<()> {
        let _ = writeln!(self.listing, "\n-- setup");
        for command in commands {
            self.rc(command)?;
        }
        self.settle().await
    }

    /// Commands between ticks, recorded as one window.
    async fn act(&mut self, label: &str, commands: &[String]) -> Result<Rec> {
        let mark = self.alpha.mark();
        let _ = writeln!(self.listing, "\n== {label} (action)");
        for command in commands {
            self.rc(command)?;
        }
        self.settle().await?;
        Ok(self.record(label, mark, None))
    }

    /// Alpha uses its empty hand on the top face of `pos` between ticks.
    async fn click(&mut self, label: &str, pos: BlockPos) -> Result<Rec> {
        let mark = self.alpha.mark();
        let _ = writeln!(
            self.listing,
            "\n== {label} (Alpha uses its empty hand on the top of {})",
            pos_text(pos)
        );
        self.alpha
            .use_item_on(
                InteractionHand::MainHand,
                pos,
                direction::UP,
                face_centre(direction::UP),
            )
            .await?;
        self.settle().await?;
        Ok(self.record(label, mark, None))
    }

    /// Alpha places its main-hand item on top of `below` between ticks.
    async fn place_on(&mut self, label: &str, below: BlockPos) -> Result<Rec> {
        let mark = self.alpha.mark();
        let _ = writeln!(
            self.listing,
            "\n== {label} (Alpha places its main-hand item on top of {})",
            pos_text(below)
        );
        self.alpha.place_against(below, direction::UP).await?;
        self.settle().await?;
        Ok(self.record(label, mark, None))
    }

    /// One `tick step 1`, delimited by its `ticking_step`.
    async fn step(&mut self, label: &str) -> Result<Rec> {
        let mark = self.alpha.mark();
        let _ = writeln!(self.listing, "\n== {label} (tick step 1)");
        let answer = self.rcon.command("tick step 1")?;
        ensure!(
            !answer.to_ascii_lowercase().contains("unable"),
            "tick step 1 answered {answer:?}"
        );
        let mut found = None;
        self.alpha
            .pump_until(DELIMITER_TIMEOUT, &mut |t| {
                found = find_ticking_step(t, mark, 1);
                found.is_some()
            })
            .await?;
        let delimiter = found.context("no ticking_step after tick step 1")?;
        self.settle().await?;
        Ok(self.record(label, mark, Some(delimiter)))
    }

    /// One `tick step n` as one window: waits until the game time advanced by `n`, then settles.
    async fn step_many(&mut self, label: &str, n: u32) -> Result<Rec> {
        let mark = self.alpha.mark();
        let before = self.game_time()?;
        let _ = writeln!(
            self.listing,
            "\n== {label} (tick step {n} from game time {before})"
        );
        let answer = self.rcon.command(&format!("tick step {n}"))?;
        ensure!(
            !answer.to_ascii_lowercase().contains("unable"),
            "tick step {n} answered {answer:?}"
        );
        let deadline = Instant::now() + Duration::from_secs(20 + u64::from(n) / 10);
        loop {
            if self.game_time()? >= before + i64::from(n) {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "tick step {n} from {before} did not finish"
            );
            self.alpha.pump_for(Duration::from_millis(50)).await?;
        }
        self.settle().await?;
        Ok(self.record(label, mark, None))
    }

    fn game_time(&mut self) -> Result<i64> {
        last_int(&self.query("time query gametime")?)
    }

    fn day_time(&mut self) -> Result<i64> {
        last_int(&self.query("time query time")?)
    }

    /// Whether the block at `pos` matches `predicate` (`name[props]`, partial states allowed).
    fn is_block(&mut self, pos: BlockPos, predicate: &str) -> Result<bool> {
        let answer = self.query(&format!(
            "execute if block {} {} {} minecraft:{predicate}",
            pos.x, pos.y, pos.z
        ))?;
        Ok(answer.to_ascii_lowercase().contains("passed"))
    }

    /// The `power` of the daylight detector at `pos` (`None` when no state matched).
    fn power(&mut self, pos: BlockPos) -> Result<Option<u8>> {
        for power in 0..=15u8 {
            if self.is_block(pos, &format!("daylight_detector[power={power}]"))? {
                return Ok(Some(power));
            }
        }
        Ok(None)
    }

    /// The last rain and thunder levels (`game_event` 7 and 8) Alpha received since `mark`.
    fn weather_levels(&self, mark: usize) -> (Option<f32>, Option<f32>) {
        let mut rain = None;
        let mut thunder = None;
        for packet in self.alpha.trace().play_since(mark, cb::GAME_EVENT) {
            if let Ok(event) = decode_exact::<GameEvent>(&packet.body) {
                match event.event {
                    game_event::RAIN_LEVEL_CHANGE => rain = Some(event.param),
                    game_event::THUNDER_LEVEL_CHANGE => thunder = Some(event.param),
                    _ => {}
                }
            }
        }
        (rain, thunder)
    }

    fn record(&mut self, label: &str, mark: usize, delimiter: Option<usize>) -> Rec {
        let rec = {
            let packets = &self.alpha.trace().packets;
            let (early, lines) = match delimiter {
                Some(d) => (
                    render(packets.get(mark..d).unwrap_or_default(), OPTIONS),
                    render(packets.get(d + 1..).unwrap_or_default(), OPTIONS),
                ),
                None => (
                    Vec::new(),
                    render(packets.get(mark..).unwrap_or_default(), OPTIONS),
                ),
            };
            Rec {
                label: label.to_owned(),
                early,
                lines,
                others: other_packets(packets.get(mark..).unwrap_or_default()),
            }
        };
        let out = &mut self.listing;
        if !rec.early.is_empty() {
            let _ = writeln!(
                out,
                "   early (before ticking_step): {}",
                rec.early.join(" | ")
            );
        }
        for line in rec.blocks() {
            let _ = writeln!(out, "   {line}");
        }
        let trace = rec.trace();
        if !trace.is_empty() {
            let _ = writeln!(
                out,
                "   neighbor_updates ({}): {}",
                trace.len(),
                debug_trace::render(&trace)
            );
            let _ = writeln!(out, "   positions: {}", positions(&trace));
        }
        if !rec.others.is_empty() {
            let _ = writeln!(out, "   other packets: {}", rec.others);
        }
        self.records.push(rec.clone());
        rec
    }

    /// The last state Alpha received for every block position since the join.
    fn view(&self) -> BTreeMap<(i32, i32, i32), String> {
        let mut view = BTreeMap::new();
        for packet in &self.alpha.trace().packets {
            if packet.state != State::Play {
                continue;
            }
            match packet.id {
                cb::BLOCK_UPDATE => {
                    if let Ok(update) = decode_exact::<BlockUpdate>(&packet.body) {
                        view.insert(key(update.pos), state_name(update.state.0));
                    }
                }
                cb::SECTION_BLOCKS_UPDATE => {
                    if let Ok(update) = decode_exact::<SectionBlocksUpdate>(&packet.body) {
                        for change in &update.changes {
                            let pos = p(
                                (update.section.x << 4) + i32::from(change.x),
                                (update.section.y << 4) + i32::from(change.y),
                                (update.section.z << 4) + i32::from(change.z),
                            );
                            view.insert(key(pos), state_name(change.state));
                        }
                    }
                }
                _ => {}
            }
        }
        view
    }

    /// `name (x, y, z) = state` for each position, from [`Run::view`].
    fn states(&self, named: &[(&str, BlockPos)]) -> String {
        let view = self.view();
        named
            .iter()
            .map(|(name, pos)| {
                format!(
                    "{name} {} = {}",
                    pos_text(*pos),
                    view.get(&key(*pos)).map_or("?", String::as_str)
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Notes a record's packets and annotated trace.
    fn note_rec(&mut self, rec: &Rec) {
        let blocks = rec.blocks();
        let trace = rec.trace();
        let text = format!(
            "{}: blocks [{}]; {} updates: {}{}",
            rec.label,
            blocks.join(" | "),
            trace.len(),
            debug_trace::render(&trace),
            if rec.others.is_empty() {
                String::new()
            } else {
                format!("; others: {}", rec.others)
            }
        );
        self.note(&text);
    }

    fn write(&self, dir: &Path) -> Result<()> {
        if dir.exists() {
            fs::remove_dir_all(dir)?;
        }
        fs::create_dir_all(dir)?;
        fs::write(dir.join("capture.txt"), &self.listing)?;
        fs::write(dir.join("notes.txt"), &self.notes)?;
        println!("staged in {}", dir.display());
        Ok(())
    }

    /// Alpha quits; returns the records.
    async fn close(self) -> Vec<Rec> {
        let Self { alpha, records, .. } = self;
        if let Err(e) = alpha.disconnect().await {
            println!("warning: Alpha's quit failed: {e:#}");
        }
        records
    }
}

// =============================================================================================
// S8: rails
// =============================================================================================

/// The rail scenes of S8 (see the module documentation). Each scene sits in its own area.
async fn rails(run: &mut Run) -> Result<()> {
    run.note("## S8 rails");
    let result = curve_by_command(run).await;
    run.outcome("A curve by command", result);
    let result = curve_by_player(run).await;
    run.outcome("A2 curve by a player", result);
    let result = t_switch(run).await;
    run.outcome("T switch", result);
    let result = slope(run).await;
    run.outcome("B slope", result);
    let result = powered_line(run).await;
    run.outcome("C powered line", result);
    let result = activator_beside_powered(run).await;
    run.outcome("D activator beside powered", result);
    let result = slope_losing_support(run).await;
    run.outcome("E slope losing support", result);
    let result = fix_removed_while_placing(run).await;
    run.outcome("G Paper fix: removed while placing", result);
    let result = fix_stale_power(run).await;
    run.outcome("H Paper fix: stale power", result);
    let result = self_removal_on_slope(run).await;
    run.outcome("I self-removal on a slope", result);
    let result = detector_neighbour(run).await;
    run.outcome("J detector rail as a neighbour", result);
    Ok(())
}

/// A: a plain rail placed between a rail to its west and one to its south becomes a curve.
async fn curve_by_command(run: &mut Run) -> Result<()> {
    let west = p(-21, -60, -20);
    let south = p(-20, -60, -19);
    let centre = p(-20, -60, -20);
    run.setup(&[
        sb(west, "rail[shape=east_west]"),
        sb(south, "rail[shape=north_south]"),
    ])
    .await?;
    let rec = run.act("s8_a_curve_place", &[sb(centre, "rail")]).await?;
    run.note_rec(&rec);
    let rec = run.step("s8_a_curve_step").await?;
    run.note_rec(&rec);
    let states = run.states(&[("west", west), ("south", south), ("centre", centre)]);
    run.note(&format!("A final: {states}"));
    Ok(())
}

/// A2: the same curve placed by Alpha with a rail item (a real placement: flags 11).
async fn curve_by_player(run: &mut Run) -> Result<()> {
    let west = p(-4, -60, -2);
    let south = p(-3, -60, -1);
    let centre = p(-3, -60, -2);
    run.setup(&[
        sb(west, "rail[shape=east_west]"),
        sb(south, "rail[shape=north_south]"),
        "give Alpha minecraft:rail 1".to_owned(),
    ])
    .await?;
    let rec = run.place_on("s8_a2_curve_player", p(-3, -61, -2)).await?;
    run.note_rec(&rec);
    let rec = run.step("s8_a2_curve_step").await?;
    run.note_rec(&rec);
    let states = run.states(&[("west", west), ("south", south), ("centre", centre)]);
    run.note(&format!("A2 final: {states}"));
    Ok(())
}

/// T: a plain rail with rails to its north, south and east (a T), switched by a lever west of it.
async fn t_switch(run: &mut Run) -> Result<()> {
    let centre = p(3, -60, -2);
    let north = p(3, -60, -3);
    let south = p(3, -60, -1);
    let east = p(4, -60, -2);
    let lever = p(2, -60, -2);
    run.setup(&[
        sb(north, "rail[shape=north_south]"),
        sb(south, "rail[shape=north_south]"),
        sb(east, "rail[shape=east_west]"),
    ])
    .await?;
    let named = [
        ("centre", centre),
        ("north", north),
        ("south", south),
        ("east", east),
        ("lever", lever),
    ];
    let rec = run.act("s8_t_centre_place", &[sb(centre, "rail")]).await?;
    run.note_rec(&rec);
    let rec = run
        .act(
            "s8_t_lever_place",
            &[sb(lever, "lever[face=floor,facing=north,powered=false]")],
        )
        .await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("T after placing: {states}"));
    let rec = run.click("s8_t_lever_on", lever).await?;
    run.note_rec(&rec);
    let rec = run.step("s8_t_on_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("T lever on: {states}"));
    let rec = run.click("s8_t_lever_off", lever).await?;
    run.note_rec(&rec);
    let rec = run.step("s8_t_off_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("T lever off: {states}"));
    Ok(())
}

/// B: a plain rail placed south of a block carrying a rail ascends north; its removal updates the
/// block above it. A powered rail on the same layout, then powered from the side.
async fn slope(run: &mut Run) -> Result<()> {
    let block = p(-20, -60, -11);
    let upper = p(-20, -59, -11);
    let lower = p(-20, -60, -10);
    run.setup(&[sb(block, "stone"), sb(upper, "rail[shape=north_south]")])
        .await?;
    let rec = run.act("s8_b_slope_place", &[sb(lower, "rail")]).await?;
    run.note_rec(&rec);
    let rec = run.step("s8_b_slope_step").await?;
    run.note_rec(&rec);
    let states = run.states(&[("upper", upper), ("lower", lower)]);
    run.note(&format!("B placed: {states}"));
    let rec = run.act("s8_b_slope_remove", &[sb(lower, "air")]).await?;
    run.note_rec(&rec);
    let rec = run.step("s8_b_slope_remove_step").await?;
    run.note_rec(&rec);
    let states = run.states(&[("upper", upper), ("lower", lower)]);
    run.note(&format!("B removed: {states}"));

    let block = p(-24, -60, -11);
    let upper = p(-24, -59, -11);
    let lower = p(-24, -60, -10);
    let power = p(-25, -60, -10);
    run.setup(&[
        sb(block, "stone"),
        sb(upper, "powered_rail[shape=north_south]"),
    ])
    .await?;
    let rec = run
        .act("s8_b_powered_slope_place", &[sb(lower, "powered_rail")])
        .await?;
    run.note_rec(&rec);
    let rec = run
        .act("s8_b_powered_slope_on", &[sb(power, "redstone_block")])
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_b_powered_slope_on_step").await?;
    run.note_rec(&rec);
    let states = run.states(&[("upper", upper), ("lower", lower)]);
    run.note(&format!("B powered slope on: {states}"));
    let rec = run
        .act("s8_b_powered_slope_off", &[sb(power, "air")])
        .await?;
    run.note_rec(&rec);
    let states = run.states(&[("upper", upper), ("lower", lower)]);
    run.note(&format!("B powered slope off: {states}"));
    Ok(())
}

/// C: ten powered rails in a line fed by a redstone block at the west end.
async fn powered_line(run: &mut Run) -> Result<()> {
    let rails: Vec<BlockPos> = (10..20).map(|x| p(x, -60, -20)).collect();
    let feed = p(9, -60, -20);
    let build: Vec<String> = rails
        .iter()
        .map(|&pos| sb(pos, "powered_rail[shape=east_west]"))
        .collect();
    run.setup(&build).await?;
    let names: Vec<String> = (0..rails.len()).map(|i| format!("rail{i}")).collect();
    let named: Vec<(&str, BlockPos)> = names
        .iter()
        .map(String::as_str)
        .zip(rails.iter().copied())
        .collect();
    let rec = run
        .act("s8_c_line_on", &[sb(feed, "redstone_block")])
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_c_line_on_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("C on: {states}"));
    let rec = run.act("s8_c_line_off", &[sb(feed, "air")]).await?;
    run.note_rec(&rec);
    let rec = run.step("s8_c_line_off_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("C off: {states}"));
    Ok(())
}

/// D: two powered rails, then two activator rails on the same line, and an activator rail beside
/// the first powered rail; fed from the west, then from the east.
async fn activator_beside_powered(run: &mut Run) -> Result<()> {
    let powered = [p(10, -60, -12), p(11, -60, -12)];
    let activators = [p(12, -60, -12), p(13, -60, -12)];
    let beside = p(10, -60, -11);
    let west = p(9, -60, -12);
    let east = p(14, -60, -12);
    run.setup(&[
        sb(powered[0], "powered_rail[shape=east_west]"),
        sb(powered[1], "powered_rail[shape=east_west]"),
        sb(activators[0], "activator_rail[shape=east_west]"),
        sb(activators[1], "activator_rail[shape=east_west]"),
        sb(beside, "activator_rail[shape=east_west]"),
    ])
    .await?;
    let named = [
        ("powered0", powered[0]),
        ("powered1", powered[1]),
        ("activator0", activators[0]),
        ("activator1", activators[1]),
        ("beside", beside),
    ];
    let states = run.states(&named);
    run.note(&format!("D built: {states}"));
    let rec = run
        .act("s8_d_feed_west", &[sb(west, "redstone_block")])
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_d_feed_west_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("D fed from the west: {states}"));
    let rec = run
        .act("s8_d_feed_east", &[sb(east, "redstone_block")])
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_d_feed_east_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("D fed from both ends: {states}"));
    Ok(())
}

/// E: an ascending rail whose high side loses its block (the block also carried the upper rail);
/// plain rails, then powered rails.
async fn slope_losing_support(run: &mut Run) -> Result<()> {
    for (label, x, block_name) in [
        ("s8_e_plain", 20, "rail"),
        ("s8_e_powered", 24, "powered_rail"),
    ] {
        let block = p(x, -60, -1);
        let upper = p(x, -59, -1);
        let lower = p(x, -60, 0);
        run.setup(&[
            sb(block, "stone"),
            sb(upper, &format!("{block_name}[shape=north_south]")),
            sb(lower, block_name),
        ])
        .await?;
        let states = run.states(&[("upper", upper), ("lower", lower)]);
        run.note(&format!("{label} built: {states}"));
        let rec = run
            .act(&format!("{label}_support_removed"), &[sb(block, "air")])
            .await?;
        run.note_rec(&rec);
        let rec = run.step(&format!("{label}_step")).await?;
        run.note_rec(&rec);
        let states = run.states(&[("block", block), ("upper", upper), ("lower", lower)]);
        run.note(&format!("{label} after: {states}"));
    }
    Ok(())
}

/// G (Paper fix): a powered rail set floating (air below) between a powered rail to its north and
/// a plain east-west rail to its south, with a redstone block east of it. Its own shape write
/// powers the north rail, whose update removes the floating rail before it connects its
/// neighbours: Paper stops there; vanilla goes on and turns the south rail toward the removed
/// rail.
async fn fix_removed_while_placing(run: &mut Run) -> Result<()> {
    let north = p(-20, -59, 9);
    let centre = p(-20, -59, 10);
    let south = p(-20, -59, 11);
    let power = p(-19, -59, 10);
    run.setup(&[
        sb(p(-20, -60, 9), "stone"),
        sb(p(-20, -60, 11), "stone"),
        sb(north, "powered_rail[shape=north_south]"),
        sb(south, "rail[shape=east_west]"),
        sb(power, "redstone_block"),
    ])
    .await?;
    let named = [("north", north), ("centre", centre), ("south", south)];
    let states = run.states(&named);
    run.note(&format!("G built: {states}"));
    let rec = run
        .act(
            "s8_g_fix_floating_place",
            &[sb(centre, "powered_rail[shape=east_west,powered=true]")],
        )
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_g_fix_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("G final: {states}"));
    for (name, pos) in named {
        let rail = run.is_block(pos, "rail[shape=north_south]")?;
        let powered = run.is_block(pos, "powered_rail")?;
        let air = run.is_block(pos, "air")?;
        run.note(&format!(
            "G probe {name}: rail[north_south] {rail}, powered_rail {powered}, air {air}"
        ));
    }
    Ok(())
}

/// H (Paper fix): a powered rail placed south of a powered east-west rail that a redstone block
/// powers. Connecting turns the north rail north-south, whose update powers the new rail while
/// it is still being placed; vanilla then runs the new rail's own step on its stale unpowered
/// state (an extra update of the block below), Paper on the world's state.
async fn fix_stale_power(run: &mut Run) -> Result<()> {
    let power = p(10, -60, 8);
    let north = p(10, -60, 9);
    let centre = p(10, -60, 10);
    run.setup(&[
        sb(power, "redstone_block"),
        sb(north, "powered_rail[shape=east_west]"),
    ])
    .await?;
    let named = [("north", north), ("centre", centre)];
    let states = run.states(&named);
    run.note(&format!("H built: {states}"));
    let rec = run
        .act("s8_h_fix_stale_power_place", &[sb(centre, "powered_rail")])
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_h_fix_step").await?;
    run.note_rec(&rec);
    let states = run.states(&named);
    run.note(&format!("H final: {states}"));
    Ok(())
}

/// I (the design's example): a powered rail placed south of a floating rail one block up
/// ascends north toward an unsupported high side and removes itself in its own neighbour step;
/// its removal then updates the floating rail.
async fn self_removal_on_slope(run: &mut Run) -> Result<()> {
    let upper = p(20, -59, 9);
    let lower = p(20, -60, 10);
    run.setup(&[sb(upper, "rail[shape=north_south]")]).await?;
    let rec = run
        .act("s8_i_self_removal_place", &[sb(lower, "powered_rail")])
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_i_step").await?;
    run.note_rec(&rec);
    let states = run.states(&[("upper", upper), ("lower", lower)]);
    run.note(&format!("I final: {states}"));
    Ok(())
}

/// J: a plain rail placed between a detector rail to its west and a rail to its south curves
/// toward the detector rail, which connects back.
async fn detector_neighbour(run: &mut Run) -> Result<()> {
    let detector = p(-21, -60, 20);
    let south = p(-20, -60, 21);
    let centre = p(-20, -60, 20);
    run.setup(&[
        sb(detector, "detector_rail[shape=north_south]"),
        sb(south, "rail[shape=north_south]"),
    ])
    .await?;
    let rec = run
        .act("s8_j_detector_place", &[sb(centre, "rail")])
        .await?;
    run.note_rec(&rec);
    let rec = run.step("s8_j_step").await?;
    run.note_rec(&rec);
    let states = run.states(&[("detector", detector), ("south", south), ("centre", centre)]);
    run.note(&format!("J final: {states}"));
    Ok(())
}

async fn capture_rails(
    server: &'static str,
    addr: SocketAddr,
    target: &RconTarget,
    dir: &Path,
) -> Result<Vec<Rec>> {
    let mut run = Run::start(server, addr, target).await?;
    let result = rails(&mut run).await;
    if let Err(e) = &result {
        run.note(&format!("FAILED: {e:#}"));
    }
    run.write(dir)?;
    let records = run.close().await;
    result.map(|()| records)
}

/// Per record of `paper`, whether `vanilla`'s record of the same label has the same block
/// packets and the same `neighbor_updates` trace.
fn compare_runs(paper: &[Rec], vanilla: &[Rec]) -> String {
    let mut out = String::new();
    let mut differ = 0;
    for rec in paper {
        let Some(other) = vanilla.iter().find(|r| r.label == rec.label) else {
            let _ = writeln!(out, "{}: missing on vanilla", rec.label);
            differ += 1;
            continue;
        };
        let blocks_same = rec.blocks() == other.blocks() && rec.early == other.early;
        let trace = debug_trace::compare(&other.trace(), &rec.trace());
        if blocks_same && trace.is_ok() {
            let _ = writeln!(
                out,
                "{}: same ({} block lines, {} updates)",
                rec.label,
                rec.blocks().len(),
                rec.trace().len()
            );
            continue;
        }
        differ += 1;
        let _ = writeln!(out, "{}: DIFFERENT", rec.label);
        if !blocks_same {
            let _ = writeln!(out, "  paper blocks:   {}", rec.blocks().join(" | "));
            let _ = writeln!(out, "  vanilla blocks: {}", other.blocks().join(" | "));
        }
        if let Err(diff) = trace {
            let _ = writeln!(out, "  (expected = vanilla, got = paper)\n  {diff}");
        }
    }
    for rec in vanilla {
        if !paper.iter().any(|r| r.label == rec.label) {
            let _ = writeln!(out, "{}: missing on paper", rec.label);
            differ += 1;
        }
    }
    let _ = writeln!(out, "\n{differ} record(s) differ");
    out
}

/// S8 on a throwaway Paper, then on the vanilla server (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker, the Paper runtime cache and the vanilla server.jar"]
fn spike_s8_rails() {
    let base = staging_dir().join("m9b").join("rails");
    fs::create_dir_all(&base).unwrap();
    let paper = {
        let server = TickServer::start(Kind::Paper, &TickSetup::default()).unwrap();
        let target = server.rcon_target().unwrap();
        let result = runtime().block_on(capture_rails(
            "paper",
            server.addr(),
            &target,
            &base.join("paper"),
        ));
        if let Some(Ok(log)) = server.paper().map(paper::ThrowawayPaper::log) {
            let _ = fs::write(base.join("paper").join("paper.log"), log);
        }
        drop(server);
        result
    };
    let vanilla = match Vanilla::start() {
        Ok(server) => {
            let result = runtime().block_on(capture_rails(
                "vanilla",
                server.addr,
                &server.rcon,
                &base.join("vanilla"),
            ));
            drop(server);
            result
        }
        Err(e) => Err(e),
    };
    match (&paper, &vanilla) {
        (Ok(paper), Ok(vanilla)) => {
            let text = compare_runs(paper, vanilla);
            println!("{text}");
            fs::write(base.join("compare.txt"), text).unwrap();
        }
        _ => println!(
            "no comparison: paper {:?}, vanilla {:?}",
            paper.is_ok(),
            vanilla.is_ok()
        ),
    }
    paper.unwrap();
    vanilla.unwrap();
}

// =============================================================================================
// S9: daylight detector and sky darkening
// =============================================================================================

/// Normal detector under open sky.
const DN: BlockPos = p(2, -60, 2);
/// Inverted detector under open sky.
const DI: BlockPos = p(4, -60, 2);
/// Normal detector with sky light 14 (a stone block on top, open sides).
const D14N: BlockPos = p(6, -60, 2);
/// Inverted detector with sky light 14.
const D14I: BlockPos = p(8, -60, 2);
/// The detector Alpha toggles between steps during the weather ramps.
const DC: BlockPos = p(1, -60, -2);

/// The `minecraft:day` timeline's `sky_light_level` keyframes (multiplying the default 15).
const SKY_KEYS: [(i64, f32); 4] = [
    (133, 1.0),
    (11867, 1.0),
    (13670, 0.266_666_68),
    (22330, 0.266_666_68),
];
const DAY: i64 = 24000;

fn lerp(delta: f32, from: f32, to: f32) -> f32 {
    from + delta * (to - from)
}

/// The day track's `sky_light_level` factor at clock `t`: linear between the keyframes, wrapping
/// over the 24000-tick period (D6).
fn sky_factor(t: i64) -> f32 {
    let t = t.rem_euclid(DAY);
    // Segments: last keyframe one period back → first; the pairs; last → first one period on.
    let mut segments = vec![(
        SKY_KEYS[3].0 - DAY,
        SKY_KEYS[3].1,
        SKY_KEYS[0].0,
        SKY_KEYS[0].1,
    )];
    for pair in SKY_KEYS.windows(2) {
        segments.push((pair[0].0, pair[0].1, pair[1].0, pair[1].1));
    }
    segments.push((
        SKY_KEYS[3].0,
        SKY_KEYS[3].1,
        SKY_KEYS[0].0 + DAY,
        SKY_KEYS[0].1,
    ));
    let (from, from_value, to, to_value) = segments
        .iter()
        .copied()
        .find(|s| t < s.2)
        .unwrap_or(segments[segments.len() - 1]);
    if t <= from {
        return from_value;
    }
    if t >= to {
        return to_value;
    }
    #[allow(clippy::cast_precision_loss)]
    let alpha = (t - from) as f32 / (to - from) as f32;
    lerp(alpha, from_value, to_value)
}

/// `sky_light_level` with the weather layer (D6): rain blends toward 4 by 0.3125 scaled by the
/// rain level less the effective thunder level, then thunder (thunder × rain) by 0.52734375.
fn sky_level(t: i64, rain: f32, thunder: f32) -> f32 {
    let mut level = 15.0 * sky_factor(t);
    let thunder_level = thunder * rain;
    let rain_level = rain - thunder_level;
    if rain_level > 0.0 {
        level = lerp(rain_level, level, lerp(0.3125, level, 4.0));
    }
    if thunder_level > 0.0 {
        level = lerp(thunder_level, level, lerp(0.527_343_75, level, 4.0));
    }
    level
}

/// `sky_darken = (int)(15 − sky_light_level)` (D6).
#[allow(clippy::cast_possible_truncation)]
fn darken(t: i64, rain: f32, thunder: f32) -> i32 {
    (15.0 - sky_level(t, rain, thunder)) as i32
}

/// The `visual/sun_angle` track in degrees: 0 at 6000, a cubic Bézier ease (0.362, 0.241, 0.638,
/// 0.759) over the day to 360 (D6).
fn sun_angle(t: i64) -> f32 {
    let since_noon = (t - 6000).rem_euclid(DAY);
    if since_noon == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)]
    let alpha = since_noon as f32 / DAY as f32;
    lerp(bezier(alpha, 0.362, 0.241, 0.638, 0.759), 0.0, 360.0)
}

/// A CSS-style cubic Bézier ease of `x` (Newton steps, then bisection).
fn bezier(x: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let curve = |v1: f32, v2: f32| (3.0 * v1 - 3.0 * v2 + 1.0, -6.0 * v1 + 3.0 * v2, 3.0 * v1);
    let (ax, bx, cx) = curve(x1, x2);
    let (ay, by, cy) = curve(y1, y2);
    let sample = |a: f32, b: f32, c: f32, t: f32| ((a * t + b) * t + c) * t;
    let gradient = |t: f32| (3.0 * ax * t + 2.0 * bx) * t + cx;
    let mut t = x;
    let mut solved = false;
    for _ in 0..4 {
        let error = sample(ax, bx, cx, t) - x;
        if error.abs() < 1.0e-5 {
            solved = true;
            break;
        }
        let slope = gradient(t);
        if slope < 1.0e-5 {
            break;
        }
        t -= (error / slope).clamp(-0.25, 0.25);
    }
    if !solved {
        let (mut t0, mut t1) = (0.0f32, 1.0f32);
        while t0 < t1 {
            let error = sample(ax, bx, cx, t) - x;
            if error.abs() < 1.0e-5 {
                break;
            }
            if error < 0.0 {
                t0 = t;
            } else {
                t1 = t;
            }
            t = f32::midpoint(t0, t1);
        }
    }
    sample(ay, by, cy, t)
}

/// The table cosine of `x` radians (65536 entries).
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn table_cos(x: f32) -> f32 {
    let index = ((f64::from(x) * 10_430.378_350_470_453 + 16384.0) as i64) & 65535;
    (index as f64 * std::f64::consts::TAU / 65536.0).sin() as f32
}

/// The detector's power (D31) for sky light `sky` at clock `t`.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn detector_power(sky: i32, t: i64, rain: f32, thunder: f32, inverted: bool) -> i32 {
    let mut target = (sky - darken(t, rain, thunder)).max(0);
    if inverted {
        target = 15 - target;
    } else if target > 0 {
        let mut angle = sun_angle(t) * (std::f32::consts::PI / 180.0);
        let offset = if angle < std::f32::consts::PI {
            0.0
        } else {
            std::f32::consts::TAU
        };
        angle += (offset - angle) * 0.2;
        target = (target as f32 * table_cos(angle) + 0.5).floor() as i32;
    }
    target.clamp(0, 15)
}

fn show(power: Option<u8>) -> String {
    power.map_or_else(|| "?".to_owned(), |p| p.to_string())
}

/// `observed` with a `!` when it differs from `expected`.
fn flag(observed: Option<u8>, expected: i32) -> String {
    let differs = observed.is_none_or(|o| i32::from(o) != expected);
    format!("{}{}", show(observed), if differs { "!" } else { "" })
}

/// The four fixed detectors' powers.
fn readings(run: &mut Run) -> Result<[Option<u8>; 4]> {
    Ok([
        run.power(DN)?,
        run.power(DI)?,
        run.power(D14N)?,
        run.power(D14I)?,
    ])
}

/// `time set` over the day, each followed by `tick step 20` (one detector update), under the
/// current weather (`rain`, `thunder`: the settled levels, for the predictions).
async fn sweep(run: &mut Run, weather: &str, rain: f32, thunder: f32) -> Result<()> {
    let mut times: Vec<i64> = (0..DAY).step_by(500).collect();
    times.extend([133, 11867, 13670, 22330]);
    times.sort_unstable();
    run.note(&format!(
        "\n### sweep: {weather} (rain {rain}, thunder {thunder})"
    ));
    run.note(
        "| t | day time | DN | DI | D14N | D14I | darken (D6) | DN (D31) | D14N (D31) | sun angle (D6) |",
    );
    run.note("|---|---|---|---|---|---|---|---|---|---|");
    let mismatches_before = run.notes.matches('!').count();
    for t in times {
        run.rc(&format!("time set {t}"))?;
        run.settle().await?;
        run.step_many(&format!("s9_{weather}_t{t}"), 20).await?;
        let day = run
            .day_time()
            .map_or_else(|_| "?".to_owned(), |d| d.to_string());
        let [dn, di, d14n, d14i] = readings(run)?;
        let dk = darken(t, rain, thunder);
        let row = format!(
            "| {t} | {day} | {} | {} | {} | {} | {dk} | {} | {} | {:.3} |",
            flag(dn, detector_power(15, t, rain, thunder, false)),
            flag(di, detector_power(15, t, rain, thunder, true)),
            flag(d14n, detector_power(14, t, rain, thunder, false)),
            flag(d14i, detector_power(14, t, rain, thunder, true)),
            detector_power(15, t, rain, thunder, false),
            detector_power(14, t, rain, thunder, false),
            sun_angle(t),
        );
        run.note(&row);
    }
    let mismatches = run.notes.matches('!').count() - mismatches_before;
    run.note(&format!(
        "{weather} sweep: {mismatches} reading(s) differ from the D6/D31 predictions (marked !)"
    ));
    Ok(())
}

/// Starts `command` (`weather rain` / `weather thunder`) at noon and samples every tick for `n`
/// steps: the levels the clients get, the toggled detector's inverted then normal power (each
/// toggle recomputes at once) and the fixed detectors. `levels`: the rain and thunder levels
/// before the command (a level the server does not change is never sent).
async fn ramp(run: &mut Run, name: &str, command: &str, n: u32, levels: (f32, f32)) -> Result<()> {
    run.rc("time set 6000")?;
    run.settle().await?;
    let mark0 = run.alpha.mark();
    let rec = run
        .act(&format!("s9_{name}_start"), &[command.to_owned()])
        .await?;
    run.note_rec(&rec);
    let (mut rain, mut thunder) = levels;
    let (r, th) = run.weather_levels(mark0);
    if let Some(r) = r {
        rain = r;
    }
    if let Some(th) = th {
        thunder = th;
    }
    run.note(&format!("\n### ramp: {name} (`{command}` at time 6000)"));
    run.note("| step | game time | rain | thunder | DC inverted | DC normal | DN | DI | darken (D6) | DC normal (D31) |");
    run.note("|---|---|---|---|---|---|---|---|---|---|");
    for i in 1..=n {
        let mark = run.alpha.mark();
        run.step(&format!("s9_{name}_ramp_{i}")).await?;
        let (r, th) = run.weather_levels(mark);
        if let Some(r) = r {
            rain = r;
        }
        if let Some(th) = th {
            thunder = th;
        }
        let game = run.game_time()?;
        let toggled = run.click(&format!("s9_{name}_toggle_{i}a"), DC).await?;
        if i <= 3 {
            run.note_rec(&toggled);
        }
        let inverted = run.power(DC)?;
        let toggled = run.click(&format!("s9_{name}_toggle_{i}b"), DC).await?;
        if i <= 3 {
            run.note_rec(&toggled);
        }
        let normal = run.power(DC)?;
        let dn = run.power(DN)?;
        let di = run.power(DI)?;
        let dk = darken(6000, rain, thunder);
        run.note(&format!(
            "| {i} | {game} | {rain} | {thunder} | {} | {} | {} | {} | {dk} | {} |",
            flag(inverted, detector_power(15, 6000, rain, thunder, true)),
            flag(normal, detector_power(15, 6000, rain, thunder, false)),
            show(dn),
            show(di),
            detector_power(15, 6000, rain, thunder, false),
        ));
    }
    Ok(())
}

/// The first clock value (between `lo`, darken 0, and `hi`, darken ≥ 1) where the inverted
/// detector reads 1 or more, with the day clock stopped.
async fn first_dark_tick(run: &mut Run, mut lo: i64, mut hi: i64) -> Result<i64> {
    while hi - lo > 1 {
        let mid = i64::midpoint(lo, hi);
        run.rc(&format!("time set {mid}"))?;
        run.settle().await?;
        run.step_many(&format!("s9_search_t{mid}"), 20).await?;
        let di = run.power(DI)?;
        run.note(&format!(
            "search: t {mid} → DI {} (D6 darken {})",
            show(di),
            darken(mid, 0.0, 0.0)
        ));
        if di.is_some_and(|d| d >= 1) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Ok(hi)
}

/// With the day clock running, sets the clock so that it reads `target` in the tick where the
/// detectors update (the next game time multiple of 20) and returns the inverted detector.
async fn clock_probe(run: &mut Run, target: i64) -> Result<String> {
    let game = run.game_time()?;
    let k = 20 - game.rem_euclid(20);
    run.rc(&format!("time set {}", target - k))?;
    run.settle().await?;
    let before = run.day_time()?;
    run.step_many(&format!("s9_clock_target{target}"), u32::try_from(k)?)
        .await?;
    let after = run.day_time()?;
    let game_after = run.game_time()?;
    let di = run.power(DI)?;
    Ok(format!(
        "| {target} | {game} | {k} | {before} | {after} | {game_after} | {} | {} | {} |",
        show(di),
        darken(target, 0.0, 0.0),
        darken(target - 1, 0.0, 0.0)
    ))
}

async fn daylight(run: &mut Run) -> Result<()> {
    run.note("## S9 daylight detector and sky darkening");
    run.setup(&[
        "gamerule advance_time false".to_owned(),
        "time set 6000".to_owned(),
        sb(DN, "daylight_detector[inverted=false,power=0]"),
        sb(DI, "daylight_detector[inverted=true,power=0]"),
        sb(D14N, "daylight_detector[inverted=false,power=0]"),
        sb(p(6, -59, 2), "stone"),
        sb(D14I, "daylight_detector[inverted=true,power=0]"),
        sb(p(8, -59, 2), "stone"),
        sb(DC, "daylight_detector[inverted=false,power=0]"),
    ])
    .await?;
    // Light is computed off the main thread: let it settle before the first update.
    run.wait(Duration::from_secs(3)).await?;
    let rec = run.step_many("s9_first_update", 20).await?;
    run.note_rec(&rec);
    let [dn, di, d14n, d14i] = readings(run)?;
    run.note(&format!(
        "first update at noon (clear): DN {} DI {} D14N {} D14I {}",
        show(dn),
        show(di),
        show(d14n),
        show(d14i)
    ));
    // A toggle and back, recorded: flags 2 for the toggle, then the recompute.
    let rec = run.click("s9_toggle_noon_a", DC).await?;
    run.note_rec(&rec);
    let rec = run.click("s9_toggle_noon_b", DC).await?;
    run.note_rec(&rec);

    let result = sweep(run, "clear", 0.0, 0.0).await;
    run.outcome("clear sweep", result);
    let result = ramp(run, "rain", "weather rain", 105, (0.0, 0.0)).await;
    run.outcome("rain ramp", result);
    let result = sweep(run, "rain", 1.0, 0.0).await;
    run.outcome("rain sweep", result);
    let result = ramp(run, "thunder", "weather thunder", 105, (1.0, 0.0)).await;
    run.outcome("thunder ramp", result);
    let result = sweep(run, "thunder", 1.0, 1.0).await;
    run.outcome("thunder sweep", result);

    // Back to clear weather (the levels fall by 0.01 per tick).
    run.rc("weather clear")?;
    let mark = run.alpha.mark();
    run.step_many("s9_clear_down", 110).await?;
    let levels = run.weather_levels(mark);
    run.note(&format!(
        "\nafter `weather clear` + 110 steps: last levels {levels:?}"
    ));

    // Which clock the darkening uses: the first dark tick with the clock stopped, then probes
    // with the clock running.
    run.note("\n### first tick of darkening 1 (clock stopped)");
    let first = first_dark_tick(run, 11867, 12300).await?;
    for t in [first - 2, first - 1, first, first + 1] {
        run.rc(&format!("time set {t}"))?;
        run.settle().await?;
        run.step_many(&format!("s9_edge_t{t}"), 20).await?;
        let di = run.power(DI)?;
        run.note(&format!(
            "edge: t {t} → DI {} (D6 darken {})",
            show(di),
            darken(t, 0.0, 0.0)
        ));
    }
    run.note(&format!("first dark tick: {first}"));
    run.note("\n### clock running: the clock reads `target` in the updating tick");
    run.rc("gamerule advance_time true")?;
    run.note("| target | game time before | steps k | day time after `time set` | day time after | game time after | DI | darken(target) | darken(target − 1) |");
    run.note("|---|---|---|---|---|---|---|---|---|");
    for target in [first, first - 1, first + 1, first] {
        let row = clock_probe(run, target).await?;
        run.note(&row);
    }
    run.rc("gamerule advance_time false")?;
    Ok(())
}

/// S9 on a throwaway Paper (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn spike_s9_daylight() {
    check_predictions();
    let dir = staging_dir().join("m9b").join("daylight");
    let server = TickServer::start(Kind::Paper, &TickSetup::default()).unwrap();
    let target = server.rcon_target().unwrap();
    let result = runtime().block_on(async {
        let mut run = Run::start("paper", server.addr(), &target).await?;
        let result = daylight(&mut run).await;
        if let Err(e) = &result {
            run.note(&format!("FAILED: {e:#}"));
        }
        run.write(&dir)?;
        run.close().await;
        result
    });
    drop(server);
    result.unwrap();
}

/// Starts `command` at noon so that the `steps`-th stepped tick after it is a detector update
/// tick (game time multiple of 20), steps `steps` ticks and reads the inverted detector: it
/// shows whether the update uses the weather level of its own tick or of the tick before.
async fn weather_edge(
    run: &mut Run,
    command: &str,
    steps: u32,
    before: (f32, f32),
    level_at: impl Fn(u32) -> (f32, f32),
) -> Result<String> {
    let game = run.game_time()?;
    let pad = (20 - (game + i64::from(steps)).rem_euclid(20)).rem_euclid(20);
    if pad > 0 {
        run.step_many(&format!("s9_edge_pad_{steps}"), u32::try_from(pad)?)
            .await?;
    }
    let mark = run.alpha.mark();
    run.act(&format!("s9_edge_{command}_{steps}"), &[command.to_owned()])
        .await?;
    run.step_many(&format!("s9_edge_{command}_{steps}_steps"), steps)
        .await?;
    let game_after = run.game_time()?;
    let (rain, thunder) = run.weather_levels(mark);
    let di = run.power(DI)?;
    let (r, t) = level_at(steps);
    let (pr, pt) = if steps > 1 {
        level_at(steps - 1)
    } else {
        before
    };
    Ok(format!(
        "| `{command}` | {steps} | {game_after} | {rain:?} / {thunder:?} | {} | {} | {} |",
        show(di),
        darken(6000, r, t),
        darken(6000, pr, pt)
    ))
}

/// Brings both weather levels back to 0 (clear weather, 110 steps).
async fn clear_weather(run: &mut Run, label: &str) -> Result<()> {
    run.rc("weather clear")?;
    run.step_many(label, 110).await?;
    Ok(())
}

/// The weather part of D4: whether a detector update uses the rain and thunder levels of its own
/// tick (S9 complement, Paper only).
async fn weather_tick(run: &mut Run) -> Result<()> {
    run.note("## S9b weather level used by the detector update");
    run.setup(&[
        "gamerule advance_time false".to_owned(),
        "time set 6000".to_owned(),
        sb(DN, "daylight_detector[inverted=false,power=0]"),
        sb(DI, "daylight_detector[inverted=true,power=0]"),
    ])
    .await?;
    run.wait(Duration::from_secs(3)).await?;
    run.note("| command | steps (update in the last) | game time after | levels sent last (rain / thunder) | DI | darken(own tick) | darken(tick before) |");
    run.note("|---|---|---|---|---|---|---|");
    #[allow(clippy::cast_precision_loss)]
    let rain_at = |i: u32| ((i as f32 * 0.01).min(1.0), 0.0);
    #[allow(clippy::cast_precision_loss)]
    let thunder_at = |i: u32| (1.0, (i as f32 * 0.01).min(1.0));
    for steps in [29, 30, 58, 59] {
        clear_weather(run, &format!("s9_edge_clear_{steps}")).await?;
        let row = weather_edge(run, "weather rain", steps, (0.0, 0.0), rain_at).await?;
        run.note(&row);
    }
    for steps in [42, 43, 78, 79] {
        clear_weather(run, &format!("s9_edge_clear_t{steps}")).await?;
        run.rc("weather rain")?;
        run.step_many(&format!("s9_edge_rain_t{steps}"), 110)
            .await?;
        let row = weather_edge(run, "weather thunder", steps, (1.0, 0.0), thunder_at).await?;
        run.note(&row);
    }
    Ok(())
}

/// S9b on a throwaway Paper (see [`weather_tick`]).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn spike_s9_weather_tick() {
    let dir = staging_dir().join("m9b").join("weather_tick");
    let server = TickServer::start(Kind::Paper, &TickSetup::default()).unwrap();
    let target = server.rcon_target().unwrap();
    let result = runtime().block_on(async {
        let mut run = Run::start("paper", server.addr(), &target).await?;
        let result = weather_tick(&mut run).await;
        if let Err(e) = &result {
            run.note(&format!("FAILED: {e:#}"));
        }
        run.write(&dir)?;
        run.close().await;
        result
    });
    drop(server);
    result.unwrap();
}

/// Sanity checks of the prediction helpers against values worked out by hand from D6 and D31.
fn check_predictions() {
    // The keyframes and the wrap.
    assert!((sky_factor(6000) - 1.0).abs() < 1e-6);
    assert!((sky_factor(18000) - 0.266_666_68).abs() < 1e-6);
    assert_eq!(darken(6000, 0.0, 0.0), 0);
    assert_eq!(darken(18000, 0.0, 0.0), 11);
    // Full rain at noon: 15 − 11 × 0.3125 = 11.5625 → 3; full thunder: 15 − 11 × 0.52734375.
    assert_eq!(darken(6000, 1.0, 0.0), 3);
    assert_eq!(darken(6000, 1.0, 1.0), 5);
    // The darkening reaches 1 at 12031 with the linear segment 11867 → 13670.
    assert_eq!(darken(12030, 0.0, 0.0), 0);
    assert_eq!(darken(12031, 0.0, 0.0), 1);
    // The sun angle: 0 at noon, 180 at midnight.
    assert!(sun_angle(6000).abs() < 1e-3);
    assert!((sun_angle(18000) - 180.0).abs() < 1e-2);
    assert_eq!(detector_power(15, 6000, 0.0, 0.0, false), 15);
    assert_eq!(detector_power(15, 18000, 0.0, 0.0, true), 11);
    assert_eq!(last_int("The time is 12345").unwrap(), 12345);
}
