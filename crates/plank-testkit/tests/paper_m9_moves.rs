//! M9 W0-X3: piston moves, chest lids and opener rechecks, a comparator reading a chest, lava
//! re-tick delays and a sponge in a lake, captured tick by tick on Paper 26.3 and on the vanilla
//! 26.3 server (spikes S3, S4, S9, S10, SP1 and SP2 of the M9 design, §3 W0-X).
//!
//! One-off research run: `#[ignore]`, Docker only.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m9_moves::/)'
//! ```
//!
//! [`capture_paper`] starts a throwaway flat Paper (offline, view and simulation distance 8,
//! spawn protection off, no structures). [`capture_vanilla`] starts the official server jar in an
//! `eclipse-temurin:25-jdk` container named `plank-m9-vanilla-*`, removed when the test ends; the
//! jar is the one `cargo xtask extract-data` caches (`xtask-cache/mojang-26.3/server.jar` under
//! `CARGO_TARGET_DIR`, then under the workspace's `target/`, or the file named by
//! `PLANK_VANILLA_JAR`), and its SHA-1 must be the one Mojang's version manifest gives.
//!
//! Both servers run the same script with one scripted player (Alpha) on a frozen server: each
//! scene is built with `strict` commands (no updates), triggered by one action (a non-strict
//! `/setblock`, a menu action or a placement) and then driven with `/tick step 1`. Every window
//! lists what Alpha received (block updates, block events, sounds, level events, menus) with the
//! arrival time after the window began. A frozen server still broadcasts block changes every
//! tick, so the window of the step that runs game tick T also holds the broadcast of the frozen
//! tick after it: the broadcast a running server sends at T+1.
//!
//! Output in `target/fixture-staging/m9-moves/<server>/`: `capture.txt` (every window) and
//! `notes.txt` (the summaries: lava ring timings, saved fluid ticks, sponge removals). The
//! answers are in `reference/m9-research/spikes-x3.md`.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear research script.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use plank_items::ItemStack;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{BlockUpdate, InteractionHand, SectionBlocksUpdate};
use plank_protocol::types::direction;
use plank_protocol::{State, decode_exact};
use plank_testkit::blocks_cases::{self, pos_text, state_name};
use plank_testkit::client::{Captured, Session};
use plank_testkit::fixtures::{staging_dir, target_dir, workspace_root};
use plank_testkit::interaction::Click;
use plank_testkit::paper::{
    self, DoneEvent, DoneWatch, PaperProps, TarPlan, ThrowawayExtras, ThrowawayPaper,
};
use plank_testkit::rcon::{RconTarget, strip_colours};
use plank_testkit::{stacks, world_scan};
use plank_types::{BlockPos, ChunkPos};

/// Quiet period after an action or a step before its packets count as complete.
const QUIET: Duration = Duration::from_millis(300);
/// Upper bound of one drain.
const MAX: Duration = Duration::from_secs(5);
/// View and simulation distance of both servers.
const VIEW: u8 = 8;
/// SHA-1 of the 26.3 `server.jar` in Mojang's version manifest.
const MOJANG_SERVER_SHA1: &str = "33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c";
/// The JDK image of the vanilla server (the data probe's image).
const VANILLA_IMAGE: &str = "eclipse-temurin:25-jdk";
const VANILLA_RCON_PASSWORD: &str = "plank-vanilla";
/// The vanilla server's region folder (26.3 dimension layout); Paper uses the same.
const REGION_DIR: &str = "/data/world/dimensions/minecraft/overworld/region";

/// The first air layer of the classic flat world (grass top at -61).
const GROUND: i32 = -60;
/// The height of the floating piston lanes (air below them, so slime never sticks to a floor).
const PISTON_Y: i32 = -57;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

// ---------------------------------------------------------------------------------------------
// Servers
// ---------------------------------------------------------------------------------------------

/// What the script needs from a server.
trait Server {
    fn label(&self) -> &'static str;
    fn addr(&self) -> SocketAddr;
    fn rcon(&self, cmd: &str) -> Result<String>;
    fn copy_out(&self, path: &str, dest: &Path) -> Result<()>;
}

impl Server for ThrowawayPaper {
    fn label(&self) -> &'static str {
        "paper"
    }

    fn addr(&self) -> SocketAddr {
        ThrowawayPaper::addr(self)
    }

    fn rcon(&self, cmd: &str) -> Result<String> {
        ThrowawayPaper::rcon(self, cmd)
    }

    fn copy_out(&self, path: &str, dest: &Path) -> Result<()> {
        ThrowawayPaper::copy_out(self, path, dest)
    }
}

/// The official 26.3 server in a throwaway JDK container (removed on drop).
struct Vanilla {
    id: String,
    name: String,
    addr: SocketAddr,
    rcon: RconTarget,
}

/// `server.properties` of the vanilla server: offline, flat, RCON on, the same distances as the
/// Paper throwaway, no spawn protection, never paused, no allow list (the 26.3 server enables
/// one by default).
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
        let name = format!("plank-m9-vanilla-{}-{nanos:08x}", std::process::id());
        let id = paper::docker([
            "create",
            "--name",
            &name,
            "--label",
            "plank.m9.vanilla=1",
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
        server.rcon.wait_ready(Duration::from_secs(60))?;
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

impl Server for Vanilla {
    fn label(&self) -> &'static str {
        "vanilla"
    }

    fn addr(&self) -> SocketAddr {
        self.addr
    }

    fn rcon(&self, cmd: &str) -> Result<String> {
        Ok(strip_colours(&self.rcon.run(cmd)?).trim().to_owned())
    }

    fn copy_out(&self, path: &str, dest: &Path) -> Result<()> {
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        paper::docker_cp_out(&self.id, path, dest)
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

// ---------------------------------------------------------------------------------------------
// Capture driver
// ---------------------------------------------------------------------------------------------

/// A window being recorded: where the trace stood and when it began.
#[derive(Clone, Copy)]
struct Mark {
    index: usize,
    t0: Instant,
}

/// The player, the server and the capture text.
struct Run<'s> {
    server: &'s dyn Server,
    a: Session,
    players: BTreeMap<i32, String>,
    capture: String,
    notes: String,
}

/// Whether a packet ends a quiet period (block, sound, menu and step packets do; connection
/// noise and light do not).
fn is_signal(packet: &Captured) -> bool {
    packet.state == State::Play
        && !blocks_cases::is_noise(packet.id)
        && packet.id != cb::LIGHT_UPDATE
}

impl Run<'_> {
    fn rcon(&mut self, cmd: &str) -> String {
        let reply = self
            .server
            .rcon(cmd)
            .unwrap_or_else(|e| format!("<rcon error: {e:#}>"));
        let reply = reply.trim().to_owned();
        let _ = writeln!(self.capture, "   > {cmd} -> {reply}");
        reply
    }

    fn section(&mut self, title: &str) {
        let _ = writeln!(self.capture, "\n== {title}");
        let _ = writeln!(self.notes, "\n== {title}");
        println!("== {title}");
    }

    fn note(&mut self, text: &str) {
        let _ = writeln!(self.notes, "{text}");
        println!("note: {text}");
    }

    fn outcome(&mut self, step: &str, result: Result<()>) {
        if let Err(e) = result {
            self.note(&format!("{step}: FAILED: {e:#}"));
        }
    }

    async fn settle(&mut self) {
        let _ = self
            .a
            .pump_until_signal_quiet(QUIET, MAX, &mut is_signal)
            .await;
    }

    /// Starts a window: its header line and the trace mark.
    fn begin(&mut self, label: &str) -> Mark {
        let _ = writeln!(self.capture, "-- {label}");
        Mark {
            index: self.a.mark(),
            t0: Instant::now(),
        }
    }

    /// What Alpha received since `mark`, one line per block, sound or menu fact, with the
    /// arrival time after the window began.
    fn lines(&self, mark: Mark) -> Vec<String> {
        let packets = &self.a.trace().packets;
        let mut out = Vec::new();
        for i in mark.index..packets.len() {
            if !is_signal(&packets[i]) {
                continue;
            }
            let view = blocks_cases::step_view(&packets[..=i], i, &self.players);
            let ms = self.a.arrival(i).map_or(-1, |at| {
                i64::try_from(at.saturating_duration_since(mark.t0).as_millis()).unwrap_or(-1)
            });
            for line in view.blocks.into_iter().chain(view.menus) {
                out.push(format!("+{ms}ms {line}"));
            }
        }
        out
    }

    /// Ends a window: settles and writes its lines.
    async fn finish(&mut self, mark: Mark) -> Vec<String> {
        self.settle().await;
        let lines = self.lines(mark);
        for line in &lines {
            let _ = writeln!(self.capture, "     {line}");
        }
        lines
    }

    /// One window: `cmds` through RCON on the frozen server, then what arrived.
    async fn act(&mut self, label: &str, cmds: &[String]) -> Vec<String> {
        let mark = self.begin(label);
        for cmd in cmds {
            self.rcon(cmd);
        }
        self.finish(mark).await
    }

    /// `/tick step 1` and what arrived. With `verbose` false the window is written only when
    /// more than the `ticking_step` arrived.
    async fn step(&mut self, label: &str, verbose: bool) -> (Mark, Vec<String>) {
        let mark = Mark {
            index: self.a.mark(),
            t0: Instant::now(),
        };
        let reply = self
            .server
            .rcon("tick step 1")
            .unwrap_or_else(|e| format!("<rcon error: {e:#}>"));
        self.settle().await;
        let lines = self.lines(mark);
        if verbose || lines.len() > 1 {
            let _ = writeln!(self.capture, "-- {label} [tick step 1 -> {}]", reply.trim());
            for line in &lines {
                let _ = writeln!(self.capture, "     {line}");
            }
        }
        (mark, lines)
    }

    /// `n` steps labelled from tick T.
    async fn steps(&mut self, n: usize) {
        for k in 0..n {
            let label = if k == 0 {
                "step 1 = tick T".to_owned()
            } else {
                format!("step {} = tick T+{k}", k + 1)
            };
            self.step(&label, true).await;
        }
    }

    /// Every block change Alpha received since `mark`, in arrival order.
    fn changes_since(&self, mark: Mark) -> Vec<(BlockPos, i32)> {
        let mut out = Vec::new();
        for p in &self.a.trace().packets[mark.index..] {
            if p.state != State::Play {
                continue;
            }
            match p.id {
                cb::BLOCK_UPDATE => {
                    if let Ok(u) = decode_exact::<BlockUpdate>(&p.body) {
                        out.push((u.pos, u.state.0));
                    }
                }
                cb::SECTION_BLOCKS_UPDATE => {
                    if let Ok(u) = decode_exact::<SectionBlocksUpdate>(&p.body) {
                        for c in &u.changes {
                            out.push((
                                pos(
                                    (u.section.x << 4) + i32::from(c.x),
                                    (u.section.y << 4) + i32::from(c.y),
                                    (u.section.z << 4) + i32::from(c.z),
                                ),
                                c.state,
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    async fn tp(&mut self, x: f64, y: f64, z: f64) {
        self.rcon(&format!("tp Alpha {x} {y} {z} 0 0"));
        self.settle().await;
    }
}

// ---------------------------------------------------------------------------------------------
// S3 / S4: pistons
// ---------------------------------------------------------------------------------------------

async fn pistons(run: &mut Run<'_>) {
    run.tp(3.5, f64::from(GROUND), -4.5).await;
    let y = PISTON_Y;
    let lanes = [
        (
            "normal piston, stone, oak planks",
            0,
            "piston",
            "stone",
            "oak_planks",
        ),
        (
            "sticky piston, stone, oak planks",
            4,
            "sticky_piston",
            "stone",
            "oak_planks",
        ),
        (
            "sticky piston, slime block, stone",
            8,
            "sticky_piston",
            "slime_block",
            "stone",
        ),
    ];
    for (title, z, piston, first, second) in lanes {
        run.section(&format!(
            "S3/S4 {}: {title} (piston at (0, {y}, {z}) facing east, power at x = -1)",
            run.server.label()
        ));
        run.act(
            "build (strict)",
            &[
                format!("setblock 0 {y} {z} minecraft:{piston}[facing=east] strict"),
                format!("setblock 1 {y} {z} minecraft:{first} strict"),
                format!("setblock 2 {y} {z} minecraft:{second} strict"),
            ],
        )
        .await;
        run.act(
            "extend: redstone block behind the piston (non-strict, frozen)",
            &[format!("setblock -1 {y} {z} minecraft:redstone_block")],
        )
        .await;
        run.steps(5).await;
        run.act(
            "retract: redstone block removed (non-strict, frozen)",
            &[format!("setblock -1 {y} {z} minecraft:air")],
        )
        .await;
        run.steps(5).await;
    }
}

// ---------------------------------------------------------------------------------------------
// S9 / S10: chests
// ---------------------------------------------------------------------------------------------

/// Opens the chest at `at` by using the main hand on its top face; returns the menu id.
async fn open_chest(run: &mut Run<'_>, label: &str, at: BlockPos) -> Result<i32> {
    let mark = run.begin(label);
    run.a
        .use_item_on(
            InteractionHand::MainHand,
            at,
            direction::UP,
            [0.5, 0.875, 0.5],
        )
        .await?;
    run.finish(mark).await;
    run.a
        .menu_view()?
        .open
        .context("no menu opened by the chest")
}

async fn close_menu(run: &mut Run<'_>, label: &str, window: i32) -> Result<()> {
    let mark = run.begin(label);
    run.a.close(window).await?;
    run.finish(mark).await;
    Ok(())
}

async fn comparator(run: &mut Run<'_>) -> Result<()> {
    run.section(&format!(
        "S9 {}: comparator reading a chest edited through a menu",
        run.server.label()
    ));
    let g = GROUND;
    run.act(
        "build (strict): chest (0, -60, -10), comparator (1, -60, -10) facing west (input from the chest), lamp (2, -60, -10)",
        &[
            format!("setblock 0 {g} -10 minecraft:chest[facing=north] strict"),
            format!("setblock 1 {g} -10 minecraft:comparator[facing=west] strict"),
            format!("setblock 2 {g} -10 minecraft:redstone_lamp strict"),
            "item replace entity Alpha hotbar.0 with minecraft:stone 64".to_owned(),
        ],
    )
    .await;
    run.a.set_carried_item(0).await?;
    run.tp(0.5, f64::from(g), -12.5).await;
    let chest = pos(0, g, -10);
    let window = open_chest(run, "open the chest (use_item_on, frozen)", chest).await?;
    let stone = stacks::stack("stone", 64)?;
    let mark = run.begin("click: pick up the stone of hotbar slot 0 (menu slot 54)");
    run.a
        .click(
            &Click::pickup(window, 54, 0)
                .changed(54, ItemStack::EMPTY)
                .carrying(stone.clone()),
        )
        .await?;
    run.finish(mark).await;
    let mark = run.begin("click: put it into chest slot 0 (the chest changes here)");
    run.a
        .click(
            &Click::pickup(window, 0, 0)
                .changed(0, stone)
                .carrying(ItemStack::EMPTY),
        )
        .await?;
    run.finish(mark).await;
    run.steps(6).await;
    close_menu(run, "close the chest menu (frozen)", window).await?;
    run.steps(6).await;

    run.section(&format!(
        "S9 {}: trapped chest opened (lamps beside it and beside the block below it)",
        run.server.label()
    ));
    let x = 10;
    run.act(
        "build (strict): trapped chest (10, -60, -10); lamps E, W, S of it; lamps E, W, S, N and below the grass block under it",
        &[
            format!("setblock {x} {g} -10 minecraft:trapped_chest[facing=north] strict"),
            format!("setblock {} {g} -10 minecraft:redstone_lamp strict", x + 1),
            format!("setblock {} {g} -10 minecraft:redstone_lamp strict", x - 1),
            format!("setblock {x} {g} -9 minecraft:redstone_lamp strict"),
            format!("setblock {} {} -10 minecraft:redstone_lamp strict", x + 1, g - 1),
            format!("setblock {} {} -10 minecraft:redstone_lamp strict", x - 1, g - 1),
            format!("setblock {x} {} -9 minecraft:redstone_lamp strict", g - 1),
            format!("setblock {x} {} -11 minecraft:redstone_lamp strict", g - 1),
            format!("setblock {x} {} -10 minecraft:redstone_lamp strict", g - 2),
        ],
    )
    .await;
    run.tp(f64::from(x) + 0.5, f64::from(g), -12.5).await;
    let window = open_chest(run, "open the trapped chest (frozen)", pos(x, g, -10)).await?;
    // Two unlit lamps that already have power (written without updates): any neighbour update
    // that reaches them lights them, so they show whether the 5-tick recheck, which finds the
    // count unchanged, still updates the neighbours of the chest and of the block below it.
    run.act(
        "bud lamps (strict): (10, -60, -11) north of the chest, (10, -62, -10) below the grass block",
        &[
            format!("setblock {x} {g} -11 minecraft:redstone_lamp strict"),
            format!("setblock {x} {} -10 minecraft:redstone_lamp strict", g - 2),
        ],
    )
    .await;
    run.steps(6).await;
    close_menu(run, "close the trapped chest menu (frozen)", window).await?;
    run.steps(10).await;
    Ok(())
}

/// The game time from `time query gametime` (`The time is <n>`).
fn game_time(run: &mut Run<'_>) -> Option<i64> {
    run.rcon("time query gametime")
        .split_whitespace()
        .filter_map(|word| word.parse::<i64>().ok())
        .next_back()
}

/// S9 while the server runs at one tick per second: the game time when a click changes the
/// chest (queried right after the click, both handled between two ticks) and when the
/// comparator's new state arrives. Two ticks apart means the click handler itself sent the
/// comparator its neighbour update (comparator delay 2); three would mean a deferred update.
async fn comparator_timing(run: &mut Run<'_>) -> Result<()> {
    run.section(&format!(
        "S9 {}: comparator timing while running at one tick per second",
        run.server.label()
    ));
    let g = GROUND;
    let x = -10;
    run.act(
        "build (strict): chest (-10, -60, -10), comparator (-9, -60, -10) facing west, lamp (-8, -60, -10)",
        &[
            format!("setblock {x} {g} -10 minecraft:chest[facing=north] strict"),
            format!("setblock {} {g} -10 minecraft:comparator[facing=west] strict", x + 1),
            format!("setblock {} {g} -10 minecraft:redstone_lamp strict", x + 2),
            "item replace entity Alpha hotbar.0 with minecraft:stone 64".to_owned(),
        ],
    )
    .await;
    run.a.set_carried_item(0).await?;
    run.tp(f64::from(x) + 0.5, f64::from(g), -12.5).await;
    let window = open_chest(run, "open the chest (frozen)", pos(x, g, -10)).await?;
    let stone = stacks::stack("stone", 64)?;
    let mark = run.begin("click: pick up the stone of hotbar slot 0 (frozen)");
    run.a
        .click(
            &Click::pickup(window, 54, 0)
                .changed(54, ItemStack::EMPTY)
                .carrying(stone.clone()),
        )
        .await?;
    run.finish(mark).await;
    run.act(
        "run at one tick per second",
        &["tick rate 1".to_owned(), "tick unfreeze".to_owned()],
    )
    .await;
    let comparator = pos(x + 1, g, -10);
    let clicks = [
        (
            "put the stone into chest slot 0",
            stone.clone(),
            ItemStack::EMPTY,
        ),
        ("take it back", ItemStack::EMPTY, stone.clone()),
        ("put it back", stone.clone(), ItemStack::EMPTY),
    ];
    for (label, slot, carried) in clicks {
        let mark = run.begin(&format!("click: {label} (running, 1 tick/s)"));
        run.a
            .click(
                &Click::pickup(window, 0, 0)
                    .changed(0, slot)
                    .carrying(carried),
            )
            .await?;
        let clicked = game_time(run);
        let start = mark.index;
        let arrived = run
            .a
            .pump_until(Duration::from_secs(10), &mut |t| {
                t.packets[start..].iter().any(|p| touches(p, comparator))
            })
            .await?;
        let updated = game_time(run);
        run.finish(mark).await;
        run.note(&format!(
            "S9 {label}: game time {clicked:?} right after the click, {updated:?} right after \
             the comparator's block change arrived (arrived: {arrived})"
        ));
    }
    run.act(
        "freeze again at 20 ticks per second",
        &["tick freeze".to_owned(), "tick rate 20".to_owned()],
    )
    .await;
    close_menu(run, "close the chest menu (frozen)", window).await?;
    Ok(())
}

/// Whether a captured packet is a block change at `at`.
fn touches(packet: &Captured, at: BlockPos) -> bool {
    if packet.state != State::Play {
        return false;
    }
    match packet.id {
        cb::BLOCK_UPDATE => decode_exact::<BlockUpdate>(&packet.body).is_ok_and(|u| u.pos == at),
        cb::SECTION_BLOCKS_UPDATE => {
            decode_exact::<SectionBlocksUpdate>(&packet.body).is_ok_and(|u| {
                u.changes.iter().any(|c| {
                    (u.section.x << 4) + i32::from(c.x) == at.x
                        && (u.section.y << 4) + i32::from(c.y) == at.y
                        && (u.section.z << 4) + i32::from(c.z) == at.z
                })
            })
        }
        _ => false,
    }
}

async fn chest_lids(run: &mut Run<'_>) -> Result<()> {
    run.section(&format!(
        "S10 {}: chest opened, three steps, closed while frozen",
        run.server.label()
    ));
    let g = GROUND;
    let x = 20;
    run.act(
        "build (strict): chest (20, -60, -10)",
        &[format!(
            "setblock {x} {g} -10 minecraft:chest[facing=north] strict"
        )],
    )
    .await;
    run.tp(f64::from(x) + 0.5, f64::from(g), -12.5).await;
    let chest = pos(x, g, -10);
    let window = open_chest(run, "open (frozen, game time G)", chest).await?;
    run.steps(3).await;
    close_menu(run, "close (frozen, game time G+3)", window).await?;
    run.steps(7).await;

    run.section(&format!(
        "S10 {}: chest opened and closed in the same frozen tick",
        run.server.label()
    ));
    let window = open_chest(run, "open (frozen, game time G')", chest).await?;
    close_menu(run, "close (frozen, still G')", window).await?;
    run.steps(7).await;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// SP1: lava
// ---------------------------------------------------------------------------------------------

/// The lava lanes: `(x of the source, z)`; the cell east of the source starts as flowing lava
/// of amount 4 (`level=4`).
fn lava_lanes(z: i32) -> Vec<(i32, i32)> {
    (0..LANES).map(|i| (30 + 6 * i, z)).collect()
}

/// Lanes of each kind (the stale delay is 30 or 120 by a 1-in-4 draw).
const LANES: i32 = 16;

const RING_SOURCE: (i32, i32) = (45, -20);
const RISE_Z: i32 = 0;
const STALE_Z: i32 = 30;

/// One saved tick: type, position, delay.
type SavedTick = (String, (i32, i32, i32), i32);

/// The saved tick lists of `chunks` after `save-all flush`, one line per entry in list order,
/// and the fluid ticks.
fn saved_ticks(run: &mut Run<'_>, chunks: &[(i32, i32)]) -> Result<(String, Vec<SavedTick>)> {
    let reply = run.rcon("save-all flush");
    if !reply.contains("Saved the game") {
        bail!("save-all flush answered {reply:?}");
    }
    let tmp = tempfile::tempdir()?;
    let dest = tmp.path().join("region");
    run.server.copy_out(REGION_DIR, &dest)?;
    let records = world_scan::chunk_records(&dest)?;
    let mut text = String::new();
    let mut fluid = Vec::new();
    for &(cx, cz) in chunks {
        let Some(record) = records.get(&ChunkPos::new(cx, cz)) else {
            let _ = writeln!(text, "chunk ({cx}, {cz}): not saved");
            continue;
        };
        let Some(nbt) = record.nbt() else {
            let _ = writeln!(text, "chunk ({cx}, {cz}): undecodable record");
            continue;
        };
        for key in ["fluid_ticks", "block_ticks"] {
            let list = nbt.list(key).unwrap_or_default();
            let _ = writeln!(text, "chunk ({cx}, {cz}) {key}: {} entries", list.len());
            for tag in list {
                let Some(c) = tag.as_compound() else {
                    continue;
                };
                let int = |k: &str| c.int(k).map_or_else(|| "?".to_owned(), |v| v.to_string());
                if key == "fluid_ticks"
                    && let (Some(i), Some(x), Some(y), Some(z), Some(t)) = (
                        c.string("i"),
                        c.int("x"),
                        c.int("y"),
                        c.int("z"),
                        c.int("t"),
                    )
                {
                    fluid.push((i.to_owned(), (x, y, z), t));
                }
                let _ = writeln!(
                    text,
                    "  {} ({}, {}, {}) t={} p={}",
                    c.string("i").unwrap_or("?"),
                    int("x"),
                    int("y"),
                    int("z"),
                    int("t"),
                    int("p")
                );
            }
        }
    }
    Ok((text, fluid))
}

/// The saved `flowing_lava` delays at the lane cells of `z`, as `(delay, count)`.
fn cell_delays(fluid: &[SavedTick], z: i32) -> BTreeMap<i32, usize> {
    let cells: BTreeSet<(i32, i32, i32)> = lava_lanes(z)
        .into_iter()
        .map(|(x, z)| (x + 1, GROUND, z))
        .collect();
    let mut delays = BTreeMap::new();
    for (kind, at, t) in fluid {
        if kind == "minecraft:flowing_lava" && cells.contains(at) {
            *delays.entry(*t).or_insert(0) += 1;
        }
    }
    delays
}

async fn lava(run: &mut Run<'_>) {
    run.section(&format!(
        "SP1 {}: lava ring on grass, rising flowing lava, stale lava ticks on cobblestone",
        run.server.label()
    ));
    let g = GROUND;
    run.tp(45.5, f64::from(g), 15.5).await;
    let mut cmds = vec![format!(
        "setblock {} {g} {} minecraft:lava",
        RING_SOURCE.0, RING_SOURCE.1
    )];
    // Rising cells: amount 4, then a source beside them (its neighbour update schedules the
    // cell's tick; at T+30 the cell rises to amount 6, the case of the dead x4 delay).
    for (x, z) in lava_lanes(RISE_Z) {
        cmds.push(format!(
            "setblock {} {g} {z} minecraft:lava[level=4] strict",
            x + 1
        ));
        cmds.push(format!("setblock {x} {g} {z} minecraft:lava"));
    }
    // The same with a water source put above the cell afterwards without updates: the rise at
    // T+30 converts the cell to cobblestone in its own onPlace, before the tick's schedule.
    for (x, z) in lava_lanes(STALE_Z) {
        cmds.push(format!(
            "setblock {} {g} {z} minecraft:lava[level=4] strict",
            x + 1
        ));
        cmds.push(format!("setblock {x} {g} {z} minecraft:lava"));
        cmds.push(format!(
            "setblock {} {} {z} minecraft:water strict",
            x + 1,
            g + 1
        ));
    }
    run.act(
        &format!(
            "build and trigger (frozen, game time G): ring source, {LANES} rising lanes \
             (z = {RISE_Z}), {LANES} stale lanes (z = {STALE_Z})"
        ),
        &cmds,
    )
    .await;
    let ring = |p: BlockPos| {
        p.y == g
            && (RING_SOURCE.0 - 5..=RING_SOURCE.0 + 5).contains(&p.x)
            && (RING_SOURCE.1 - 5..=RING_SOURCE.1 + 5).contains(&p.z)
    };
    let lane_cells: BTreeSet<(i32, i32)> = lava_lanes(RISE_Z)
        .into_iter()
        .chain(lava_lanes(STALE_Z))
        .map(|(x, z)| (x + 1, z))
        .collect();
    let mut ring_changes = Vec::new();
    let mut cell_changes = Vec::new();
    for k in 1..=100 {
        let (mark, _) = run.step(&format!("step {k} = tick G+{k}"), false).await;
        for (p, state) in run.changes_since(mark) {
            if ring(p) {
                ring_changes.push(format!(
                    "G+{k}: ({}, {}) {}",
                    p.x - RING_SOURCE.0,
                    p.z - RING_SOURCE.1,
                    state_name(state)
                ));
            }
            if p.y == g && lane_cells.contains(&(p.x, p.z)) {
                cell_changes.push(format!("G+{k}: {} {}", pos_text(p), state_name(state)));
            }
        }
        if k == 30 {
            let chunks: Vec<(i32, i32)> = (1..=7).flat_map(|cx| [(cx, 0), (cx, 1)]).collect();
            match saved_ticks(run, &chunks) {
                Ok((text, fluid)) => {
                    let rising = cell_delays(&fluid, RISE_Z);
                    let stale = cell_delays(&fluid, STALE_Z);
                    run.note(&format!(
                        "SP1 saved flowing_lava delays at the {LANES} rising cells (delay: count) \
                         {rising:?}; at the {LANES} cells turned to cobblestone {stale:?}\n\
                         SP1 saved tick lists right after the step that ran G+30 (frozen):\n{text}"
                    ));
                }
                Err(e) => run.note(&format!("SP1 saved ticks: FAILED: {e:#}")),
            }
        }
    }
    run.note(&format!(
        "SP1 ring around the source at ({}, {g}, {}), changes relative to the source:\n  {}",
        RING_SOURCE.0,
        RING_SOURCE.1,
        ring_changes.join("\n  ")
    ));
    run.note(&format!(
        "SP1 lane cells (rising z = {RISE_Z}, stale z = {STALE_Z}):\n  {}",
        cell_changes.join("\n  ")
    ));
}

// ---------------------------------------------------------------------------------------------
// SP2: sponge
// ---------------------------------------------------------------------------------------------

/// The lake: x -40..=-21, y -60..=-56, z 20..=39 (20 × 5 × 20 water sources).
const LAKE_X: (i32, i32) = (-40, -21);
const LAKE_Y: (i32, i32) = (-60, -56);
const LAKE_Z: (i32, i32) = (20, 39);
const SPONGE: (i32, i32, i32) = (-31, -58, 29);

fn in_lake(p: BlockPos) -> bool {
    (LAKE_X.0..=LAKE_X.1).contains(&p.x)
        && (LAKE_Y.0..=LAKE_Y.1).contains(&p.y)
        && (LAKE_Z.0..=LAKE_Z.1).contains(&p.z)
}

/// The cells one breadth-first absorption removes from the full lake: neighbours in
/// D, U, N, S, W, E order, depth at most 6, stopping once 65 nodes (the sponge included) were
/// accepted; a non-water node is skipped and not expanded.
fn single_pass(sponge: BlockPos) -> Vec<BlockPos> {
    let mut queue = VecDeque::from([(sponge, 0)]);
    let mut visited = BTreeSet::new();
    let mut accepted = 0;
    let mut removed = Vec::new();
    while let Some((p, depth)) = queue.pop_front() {
        if !visited.insert((p.x, p.y, p.z)) {
            continue;
        }
        if p != sponge {
            if !in_lake(p) {
                continue;
            }
            removed.push(p);
        }
        accepted += 1;
        if accepted >= 65 {
            break;
        }
        if depth < 6 {
            for (dx, dy, dz) in [
                (0, -1, 0),
                (0, 1, 0),
                (0, 0, -1),
                (0, 0, 1),
                (-1, 0, 0),
                (1, 0, 0),
            ] {
                queue.push_back((pos(p.x + dx, p.y + dy, p.z + dz), depth + 1));
            }
        }
    }
    removed
}

fn layer_maps(removed: &BTreeSet<(i32, i32, i32)>, sponge: BlockPos) -> String {
    let mut text = String::new();
    for y in (LAKE_Y.0..=LAKE_Y.1).rev() {
        let _ = writeln!(
            text,
            "  y = {y} (rows z {}..{}, columns x {}..{}; S sponge, . removed, ~ water)",
            LAKE_Z.0, LAKE_Z.1, LAKE_X.0, LAKE_X.1
        );
        for z in LAKE_Z.0..=LAKE_Z.1 {
            let row: String = (LAKE_X.0..=LAKE_X.1)
                .map(|x| {
                    if (x, y, z) == (sponge.x, sponge.y, sponge.z) {
                        'S'
                    } else if removed.contains(&(x, y, z)) {
                        '.'
                    } else {
                        '~'
                    }
                })
                .collect();
            let _ = writeln!(text, "    {row}");
        }
    }
    text
}

async fn sponge(run: &mut Run<'_>) -> Result<()> {
    run.section(&format!(
        "SP2 {}: sponge in a 20 x 20 x 5 lake of sources",
        run.server.label()
    ));
    let (x0, x1) = LAKE_X;
    let (y0, y1) = LAKE_Y;
    let (z0, z1) = LAKE_Z;
    let sponge_at = pos(SPONGE.0, SPONGE.1, SPONGE.2);
    let fill_water = format!("fill {x0} {y0} {z0} {x1} {y1} {z1} minecraft:water strict");
    run.act(
        "build (strict): stone box, then the water",
        &[
            format!(
                "fill {} {y0} {} {} {y1} {} minecraft:stone strict",
                x0 - 1,
                z0 - 1,
                x1 + 1,
                z1 + 1
            ),
            fill_water.clone(),
        ],
    )
    .await;
    // Floating above the lake (no movement packets are sent, so the server never sees it fly),
    // close enough to use the water cell where the sponge goes.
    run.tp(-30.5, -55.0, 31.5).await;
    let expected = single_pass(sponge_at);
    let expected: BTreeSet<(i32, i32, i32)> = expected.iter().map(|p| (p.x, p.y, p.z)).collect();
    run.note(&format!(
        "SP2 one breadth-first pass from {} removes {} cells",
        pos_text(sponge_at),
        expected.len()
    ));
    for case in ["setblock", "player"] {
        let (mark, lines) = if case == "setblock" {
            let mark = run.begin(&format!(
                "setblock {} {} {} minecraft:sponge (non-strict, frozen)",
                SPONGE.0, SPONGE.1, SPONGE.2
            ));
            run.rcon(&format!(
                "setblock {} {} {} minecraft:sponge",
                SPONGE.0, SPONGE.1, SPONGE.2
            ));
            (mark, run.finish(mark).await)
        } else {
            run.act(
                "refill the lake (strict) and give Alpha sponges",
                &[
                    fill_water.clone(),
                    "item replace entity Alpha hotbar.0 with minecraft:sponge 8".to_owned(),
                ],
            )
            .await;
            run.a.set_carried_item(0).await?;
            run.settle().await;
            let mark = run.begin("Alpha places the sponge on the water cell (use_item_on, frozen)");
            run.a
                .use_item_on(
                    InteractionHand::MainHand,
                    sponge_at,
                    direction::UP,
                    [0.5, 1.0, 0.5],
                )
                .await?;
            (mark, run.finish(mark).await)
        };
        let changes = run.changes_since(mark);
        let mut removed = BTreeSet::new();
        let mut sponge_states = Vec::new();
        let mut order = Vec::new();
        for (p, state) in &changes {
            if *p == sponge_at {
                sponge_states.push(state_name(*state));
            } else if in_lake(*p) && *state == 0 && removed.insert((p.x, p.y, p.z)) {
                order.push(format!(
                    "{},{},{}",
                    p.x - sponge_at.x,
                    p.y - sponge_at.y,
                    p.z - sponge_at.z
                ));
            }
        }
        let other: Vec<String> = changes
            .iter()
            .filter(|(p, state)| *p != sponge_at && !(in_lake(*p) && *state == 0))
            .map(|(p, state)| format!("{} {}", pos_text(*p), state_name(*state)))
            .collect();
        let sounds: Vec<String> = lines
            .iter()
            .filter(|l| l.contains(" sound "))
            .cloned()
            .collect();
        let absorb = sounds
            .iter()
            .filter(|l| l.contains("sponge.absorb"))
            .count();
        let max_distance = removed
            .iter()
            .map(|(x, y, z)| {
                (x - sponge_at.x).abs() + (y - sponge_at.y).abs() + (z - sponge_at.z).abs()
            })
            .max()
            .unwrap_or(0);
        let missing = expected.difference(&removed).count();
        let extra = removed.difference(&expected).count();
        run.note(&format!(
            "SP2 {case}: {} cells removed (max Manhattan distance {max_distance}); sponge cell \
             states {sponge_states:?}; {} sounds ({absorb} block.sponge.absorb); versus one \
             pass: {missing} of its cells kept, {extra} cells beyond it; other changes {other:?}\n\
             sounds:\n  {}\nremoved (dx,dy,dz relative to the sponge, packet order):\n  {}\n{}",
            removed.len(),
            sounds.len(),
            sounds.join("\n  "),
            order.join(" "),
            layer_maps(&removed, sponge_at)
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The script
// ---------------------------------------------------------------------------------------------

async fn script(server: &dyn Server) {
    stacks::install();
    let dir = staging_dir().join("m9-moves").join(server.label());
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    for cmd in [
        "gamerule random_tick_speed 0",
        "gamerule spawn_mobs false",
        "gamerule spawn_monsters false",
        "weather clear 1000000",
        "kill @e[type=!minecraft:player]",
    ] {
        let reply = server.rcon(cmd).unwrap_or_else(|e| format!("<{e:#}>"));
        println!("{cmd}: {}", reply.trim());
    }
    let mut a = Session::join(server.addr(), "Alpha").await.unwrap();
    a.wait_ready().await.unwrap();
    a.pump_until_quiet(Duration::from_millis(1500), Duration::from_secs(30))
        .await
        .unwrap();
    let mut players = BTreeMap::new();
    if let Some(id) = a.trace().own_entity_id() {
        players.insert(id, "Alpha".to_owned());
    }
    let mut run = Run {
        server,
        a,
        players,
        capture: String::new(),
        notes: String::new(),
    };
    run.note(&format!("server: {}", server.label()));
    run.rcon("kill @e[type=!minecraft:player]");
    run.rcon("tick freeze");
    run.settle().await;

    pistons(&mut run).await;
    let r = comparator(&mut run).await;
    run.outcome("comparator", r);
    let r = comparator_timing(&mut run).await;
    run.outcome("comparator timing", r);
    let r = chest_lids(&mut run).await;
    run.outcome("chest lids", r);
    lava(&mut run).await;
    let r = sponge(&mut run).await;
    run.outcome("sponge", r);

    fs::write(dir.join("capture.txt"), &run.capture).unwrap();
    fs::write(dir.join("notes.txt"), &run.notes).unwrap();
    println!("capture written to {}", dir.display());
    let _ = run.a.disconnect().await;
}

#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn capture_paper() {
    runtime().block_on(async {
        let world = tempfile::tempdir().unwrap();
        // No structures: the flat preset's villages bring trees whose leaves tick.
        let props = PaperProps::flat(VIEW)
            .with("spawn-protection", "0")
            .with("generate-structures", "false");
        let paper = ThrowawayPaper::start_with(
            &world.path().join("new"),
            &props,
            &ThrowawayExtras::default(),
        )
        .unwrap();
        println!("Paper build: {}", paper.build());
        script(&paper).await;
        drop(paper);
    });
}

#[test]
#[ignore = "research capture: needs Docker and the cached vanilla 26.3 server.jar"]
fn capture_vanilla() {
    runtime().block_on(async {
        let vanilla = Vanilla::start().unwrap();
        script(&vanilla).await;
        drop(vanilla);
    });
}
