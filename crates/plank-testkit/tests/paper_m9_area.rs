//! M9 W0-X2: the Paper spikes S2, S5 and S8 of the M9 design
//! (`reference/m9-research/M9-DESIGN.md` §3 W0-X): which chunks tick, whether block changes in
//! chunks that do not tick reach clients, and what a chunk's saved tick lists hold.
//!
//! One-off research run: `#[ignore]`, Docker only, one Paper per test.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m9_area::/)'
//! ```
//!
//! Every test starts a throwaway flat Paper 26.3 (offline, spawn protection off, no mobs, no
//! weather or daylight cycle), joins Alpha and teleports it to chunk (64, 64), far from the world
//! spawn, so that only Alpha's tickets shape the areas. Each test writes a report to
//! `target/fixture-staging/m9-area/<test>.txt` and prints it; the answers are in
//! `reference/m9-research/spikes.md`.
//!
//! * `area_*` (S5, and S2 at view distance 10): per chunk offset from Alpha's chunk, while
//!   frozen, a farmland block gets a stone block on top (the farmland then schedules a one-tick
//!   tick that turns it into dirt): dirt after `/tick step 2` means block ticking. Then a lit
//!   redstone ore (a random tick turns it unlit; `random_tick_speed` 4096) and an item entity of
//!   age 5999 (one entity tick despawns it): after `/tick step 20` an unlit ore means random
//!   ticks, a missing item means entity ticking. The block changes the setblocks produced, and a
//!   rejoin, answer S2.
//! * `saved_ticks` (S8): block and fluid ticks in a chunk that is loaded but not block ticking
//!   (negative, zero and positive delays, two priorities), a leaves wave and a water flow in a
//!   ticking chunk; `save-all flush` and a server restart (Paper unloads nothing while frozen),
//!   read back from the region file; the reloaded chunk's pending ticks; then the chunk starts
//!   block ticking while the game runs, and the client's block changes show in which tick each
//!   saved tick ran. Last, a second wave is unloaded for real while the game runs.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear research scripts.
#![allow(clippy::too_many_lines)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use plank_nbt::Tag;
use plank_protocol::State;
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{BlockUpdate, SectionBlocksUpdate};
use plank_testkit::blocks_cases::{block_at, current_chunks, state_name};
use plank_testkit::client::Session;
use plank_testkit::compare::{OVERWORLD_SECTIONS, chunk_views};
use plank_testkit::fixtures::staging_dir;
use plank_testkit::paper::{PaperProps, ThrowawayPaper};
use plank_testkit::rcon::Rcon;
use plank_testkit::world_scan;
use plank_types::{BlockPos, ChunkPos};

/// Alpha's chunk during the probes, far from the world spawn.
const CENTER: (i32, i32) = (64, 64);
/// Player feet height on the classic flat world (grass top at -61).
const FLOOR: i32 = -60;
/// The overworld's region folder in the container.
const REGION: &str = "/data/world/dimensions/minecraft/overworld/region";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// The north-west block corner of the chunk at `offset` from [`CENTER`].
fn origin((dx, dz): (i32, i32)) -> (i32, i32) {
    ((CENTER.0 + dx) * 16, (CENTER.1 + dz) * 16)
}

/// A block of the chunk at `offset` from [`CENTER`], by local x and z.
fn at(offset: (i32, i32), x: i32, y: i32, z: i32) -> BlockPos {
    let (ox, oz) = origin(offset);
    BlockPos::new(ox + x, y, oz + z)
}

fn xyz(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

/// The chunk offset from [`CENTER`] of a block.
fn offset_of(pos: BlockPos) -> (i32, i32) {
    ((pos.x >> 4) - CENTER.0, (pos.z >> 4) - CENTER.1)
}

/// `ChunkTrackingView.isWithinDistance`: per axis the distance minus `buffer` (never below 0),
/// squared, summed and compared with `radius²`.
fn within(dx: i32, dz: i32, radius: i32, buffer: i32) -> bool {
    let axis = |d: i32| (i64::from(d).abs() - i64::from(buffer)).max(0);
    axis(dx) * axis(dx) + axis(dz) * axis(dz) < i64::from(radius) * i64::from(radius)
}

/// The class D5 predicts for a chunk offset: `E` entity ticking, `B` block ticking only, `F`
/// loaded only, `.` not loaded.
fn predicted(view: i32, simulation: i32, dx: i32, dz: i32) -> char {
    let tick = simulation.min(view);
    let loaded = |x: i32, z: i32| within(x, z, view + 1, 2);
    let entity = |x: i32, z: i32| {
        x.abs().max(z.abs()) <= tick && (-2..=2).all(|ox| (-2..=2).all(|oz| loaded(x + ox, z + oz)))
    };
    if entity(dx, dz) {
        'E'
    } else if (-1..=1).any(|ox| (-1..=1).any(|oz| entity(dx + ox, dz + oz))) {
        'B'
    } else if loaded(dx, dz) {
        'F'
    } else {
        '.'
    }
}

/// A square grid of cells over chunk offsets `-r..=r`, `dz` down and `dx` across.
fn grid(r: i32, cell: impl Fn(i32, i32) -> char) -> String {
    let mut out = String::from("  dz\\dx");
    for dx in -r..=r {
        let _ = write!(out, "{:>2}", dx.unsigned_abs() % 10);
    }
    out.push('\n');
    for dz in -r..=r {
        let _ = write!(out, "{dz:>7}");
        for dx in -r..=r {
            let _ = write!(out, " {}", cell(dx, dz));
        }
        out.push('\n');
    }
    out
}

/// Per row `dz` (0..=r), the `dx` values in `set`, as `|dx| <= m` when they are exactly
/// `-m..=m`.
fn rows(r: i32, set: &BTreeSet<(i32, i32)>) -> String {
    let mut out = String::new();
    for dz in 0..=r {
        let xs: Vec<i32> = (-r..=r).filter(|dx| set.contains(&(*dx, dz))).collect();
        if xs.is_empty() {
            continue;
        }
        let m = xs.last().copied().unwrap_or(0);
        let symmetric = xs.len() == usize::try_from(2 * m + 1).unwrap_or(0) && xs[0] == -m;
        let mirrored = (-r..=r).all(|dx| set.contains(&(dx, dz)) == set.contains(&(dx, -dz)));
        if symmetric {
            let _ = write!(out, "dz=±{dz}: |dx|<={m}");
        } else {
            let _ = write!(out, "dz=±{dz}: dx in {xs:?}");
        }
        if !mirrored {
            out.push_str(" (NOT mirrored in dz)");
        }
        out.push('\n');
    }
    out
}

/// The time a step of `n` ticks needs at most before giving up.
fn step_timeout(n: i64) -> Duration {
    Duration::from_secs(30 + u64::try_from(n).unwrap_or(0))
}

/// The test's server, RCON connection and player, plus its report.
struct Ctx {
    name: String,
    paper: ThrowawayPaper,
    rcon: Rcon,
    a: Option<Session>,
    commands: usize,
    report: String,
}

impl Ctx {
    /// Starts Paper at the given distances, quiets the world, joins Alpha, teleports it to
    /// [`CENTER`] and waits until the chunks stop arriving.
    async fn start(name: &str, view: u8, simulation: u8, world: &Path) -> Self {
        let mut props = PaperProps::flat(view).with("spawn-protection", "0");
        props.simulation_distance = simulation;
        let paper = ThrowawayPaper::start(world, &props).unwrap();
        let rcon = paper.rcon_target().connect().unwrap();
        let mut ctx = Self {
            name: name.to_owned(),
            paper,
            rcon,
            a: None,
            commands: 0,
            report: String::new(),
        };
        ctx.line(&format!(
            "{name}: Paper build {}, view-distance {view}, simulation-distance {simulation}",
            ctx.paper.build()
        ));
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule advance_weather false",
            "gamerule advance_time false",
            "gamerule random_tick_speed 0",
            "weather clear",
            "kill @e[type=!minecraft:player]",
        ] {
            ctx.logged(rule).await;
        }
        let mut a = Session::join(ctx.paper.addr(), "Alpha").await.unwrap();
        a.wait_ready().await.unwrap();
        ctx.a = Some(a);
        ctx.teleport(CENTER, 8, 8).await;
        ctx
    }

    fn a(&mut self) -> &mut Session {
        self.a.as_mut().expect("Alpha is connected")
    }

    fn line(&mut self, text: &str) {
        println!("{text}");
        let _ = writeln!(self.report, "{text}");
    }

    /// Runs an RCON command on the kept connection (reconnecting once), answering Alpha's
    /// keep-alives every few dozen commands.
    async fn cmd(&mut self, command: &str) -> String {
        let reply = if let Ok(reply) = self.rcon.command(command) {
            reply
        } else {
            self.rcon = self.paper.rcon_target().connect().unwrap();
            self.rcon
                .command(command)
                .unwrap_or_else(|e| format!("<rcon error: {e:#}>"))
        };
        self.commands += 1;
        if self.commands.is_multiple_of(48)
            && let Some(a) = self.a.as_mut()
        {
            let _ = a.pump_for(Duration::from_millis(5)).await;
        }
        reply.trim().to_owned()
    }

    /// [`Ctx::cmd`], recorded in the report.
    async fn logged(&mut self, command: &str) -> String {
        let reply = self.cmd(command).await;
        self.line(&format!("  > {command}  ->  {reply}"));
        reply
    }

    async fn passes(&mut self, test: &str) -> bool {
        self.cmd(&format!("execute {test}"))
            .await
            .starts_with("Test passed")
    }

    /// Whether the chunk holding `pos` is loaded at FULL: a block test there does not answer
    /// "That position is not loaded". (`execute if loaded` instead requires entity ticking.)
    async fn full_loaded(&mut self, pos: BlockPos) -> bool {
        !self
            .cmd(&format!("execute if block {} minecraft:air", xyz(pos)))
            .await
            .contains("not loaded")
    }

    async fn game_time(&mut self) -> i64 {
        let reply = self.cmd("time query gametime").await;
        reply
            .split_whitespace()
            .find_map(|t| t.parse().ok())
            .unwrap_or_else(|| panic!("unexpected gametime reply {reply:?}"))
    }

    /// `/tick step n` and waits until the game time advanced by `n`; returns the game time
    /// before and after.
    async fn step(&mut self, n: i64) -> (i64, i64) {
        let before = self.game_time().await;
        let reply = self.cmd(&format!("tick step {n}")).await;
        let deadline = Instant::now() + step_timeout(n);
        let mut after = before;
        while after < before + n && Instant::now() < deadline {
            let _ = self.a().pump_for(Duration::from_millis(100)).await;
            after = self.game_time().await;
        }
        // The step's last packets.
        let _ = self.a().pump_for(Duration::from_millis(300)).await;
        self.line(&format!(
            "  > tick step {n}  ->  {reply}  (game time {before} -> {after})"
        ));
        (before, after)
    }

    /// Reads until no chunk arrived for 3 s, then 3 s more so the tick tickets settle.
    async fn settle_chunks(&mut self) {
        let a = self.a();
        let _ = a
            .pump_until_signal_quiet(Duration::from_secs(3), Duration::from_secs(120), &mut |p| {
                p.state == State::Play && p.id == cb::LEVEL_CHUNK_WITH_LIGHT
            })
            .await;
        let _ = a.pump_for(Duration::from_secs(3)).await;
    }

    /// Teleports Alpha to local `(x, z)` of `chunk` (absolute) on the floor and settles.
    async fn teleport(&mut self, chunk: (i32, i32), x: i32, z: i32) {
        let bx = f64::from(chunk.0 * 16 + x) + 0.5;
        let bz = f64::from(chunk.1 * 16 + z) + 0.5;
        self.logged(&format!("tp Alpha {bx} {FLOOR} {bz}")).await;
        self.settle_chunks().await;
    }

    /// The chunk offsets (from [`CENTER`]) Alpha currently has.
    fn sent(&self) -> BTreeSet<(i32, i32)> {
        current_chunks(self.a.as_ref().expect("Alpha is connected").trace())
            .into_iter()
            .map(|(x, z)| (x - CENTER.0, z - CENTER.1))
            .collect()
    }

    /// The chunk offsets with a `block_update` or `section_blocks_update` since `mark`.
    fn updated_since(&self, mark: usize) -> BTreeSet<(i32, i32)> {
        let a = self.a.as_ref().expect("Alpha is connected");
        let mut out = BTreeSet::new();
        for p in a.trace().packets.get(mark..).unwrap_or_default() {
            if p.state != State::Play {
                continue;
            }
            if p.id == cb::BLOCK_UPDATE
                && let Ok(u) = decode_exact::<BlockUpdate>(&p.body)
            {
                out.insert(offset_of(u.pos));
            }
            if p.id == cb::SECTION_BLOCKS_UPDATE
                && let Ok(u) = decode_exact::<SectionBlocksUpdate>(&p.body)
            {
                out.insert((u.section.x - CENTER.0, u.section.z - CENTER.1));
            }
        }
        out
    }

    /// Every block change Alpha received since `mark` inside the chunk at `offset`, one line
    /// per packet with its arrival time after `t0` and the changes as `local(x,y,z)=state`.
    fn changes_in(&self, mark: usize, offset: (i32, i32), t0: Instant) -> Vec<String> {
        let a = self.a.as_ref().expect("Alpha is connected");
        let (ox, oz) = origin(offset);
        let mut out = Vec::new();
        for (i, p) in a
            .trace()
            .packets
            .iter()
            .enumerate()
            .skip(mark)
            .filter(|(_, p)| p.state == State::Play)
        {
            let ms = a.arrival(i).map_or(-1, |at| {
                i64::try_from(at.saturating_duration_since(t0).as_millis()).unwrap_or(-1)
            });
            if p.id == cb::BLOCK_UPDATE
                && let Ok(u) = decode_exact::<BlockUpdate>(&p.body)
                && offset_of(u.pos) == offset
            {
                out.push(format!(
                    "+{ms}ms block_update ({},{},{})={}",
                    u.pos.x - ox,
                    u.pos.y,
                    u.pos.z - oz,
                    state_name(u.state.0)
                ));
            }
            if p.id == cb::SECTION_BLOCKS_UPDATE
                && let Ok(u) = decode_exact::<SectionBlocksUpdate>(&p.body)
                && (u.section.x - CENTER.0, u.section.z - CENTER.1) == offset
            {
                let changes: Vec<String> = u
                    .changes
                    .iter()
                    .map(|c| {
                        format!(
                            "({},{},{})={}",
                            c.x,
                            u.section.y * 16 + i32::from(c.y),
                            c.z,
                            state_name(c.state)
                        )
                    })
                    .collect();
                out.push(format!(
                    "+{ms}ms section_blocks_update {} changes: {}",
                    changes.len(),
                    changes.join(" ")
                ));
            }
        }
        out
    }

    /// Copies the region files holding `chunks` (labels and offsets) out of the container and
    /// renders each chunk's `block_ticks` and `fluid_ticks` as stored, positions local to the
    /// chunk and named through `labels`.
    fn tick_lists(
        &mut self,
        chunks: &[(&str, (i32, i32))],
        labels: &BTreeMap<(i32, i32, i32), &str>,
    ) -> String {
        let dir = tempfile::tempdir().unwrap();
        let mut out = String::new();
        let mut regions: BTreeMap<(i32, i32), Vec<world_scan::ChunkRecord>> = BTreeMap::new();
        for (label, offset) in chunks {
            let chunk = (CENTER.0 + offset.0, CENTER.1 + offset.1);
            let region = (chunk.0 >> 5, chunk.1 >> 5);
            let records = regions.entry(region).or_insert_with(|| {
                let dest = dir.path().join(format!("r.{}.{}.mca", region.0, region.1));
                self.paper
                    .copy_out(&format!("{REGION}/r.{}.{}.mca", region.0, region.1), &dest)
                    .unwrap();
                world_scan::read_region(&dest).unwrap()
            });
            let Some(record) = records
                .iter()
                .find(|r| r.pos == ChunkPos::new(chunk.0, chunk.1))
            else {
                let _ = writeln!(out, "  {label} chunk {chunk:?}: not in the region file");
                continue;
            };
            let Some(root) = record.nbt() else {
                let _ = writeln!(out, "  {label} chunk {chunk:?}: undecodable record");
                continue;
            };
            let (ox, oz) = origin(*offset);
            let _ = writeln!(
                out,
                "  {label} chunk {chunk:?} (Status {:?}):",
                record.status().unwrap_or("?")
            );
            for key in ["block_ticks", "fluid_ticks"] {
                let entries: Vec<String> = match root.get(key) {
                    Some(Tag::List(list)) => list
                        .iter()
                        .map(|entry| {
                            let Tag::Compound(c) = entry else {
                                return format!("<{entry:?}>");
                            };
                            let int = |k: &str| match c.get(k) {
                                Some(Tag::Int(v)) => *v,
                                _ => i32::MIN,
                            };
                            let id = c
                                .get("i")
                                .and_then(Tag::as_str)
                                .unwrap_or("?")
                                .trim_start_matches("minecraft:");
                            let pos = BlockPos::new(int("x"), int("y"), int("z"));
                            let name = labels.get(&(pos.x, pos.y, pos.z)).copied().unwrap_or("");
                            format!(
                                "{id}{}{name} ({},{},{}) t={} p={}",
                                if name.is_empty() { "" } else { " " },
                                pos.x - ox,
                                pos.y,
                                pos.z - oz,
                                int("t"),
                                int("p")
                            )
                        })
                        .collect(),
                    Some(other) => vec![format!("<{other:?}>")],
                    None => vec!["<absent>".to_owned()],
                };
                let _ = writeln!(out, "    {key} ({}):", entries.len());
                for entry in entries {
                    let _ = writeln!(out, "      {entry}");
                }
            }
        }
        out
    }

    fn finish(self) {
        let dir = staging_dir().join("m9-area");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}.txt", self.name)), &self.report).unwrap();
        // Dropping the throwaway removes the container.
    }
}

/// What one chunk offset showed.
#[allow(clippy::struct_excessive_bools, reason = "one flag per probe")]
#[derive(Debug, Default, Clone)]
struct Probe {
    /// `/setblock` worked there (the chunk is loaded at FULL).
    loaded: bool,
    /// The setblock reply when it did not work.
    refusal: String,
    /// Alpha had the chunk when the probes were placed.
    sent: bool,
    /// Alpha received a block change for the chunk after the setblocks (frozen, before any
    /// step).
    updated_on_set: bool,
    /// The farmland turned to dirt after `/tick step 2`.
    block_ticked: bool,
    /// The lit redstone ore turned unlit after `/tick step 20`.
    random_ticked: bool,
    /// The item entity despawned during `/tick step 20`.
    entity_ticked: bool,
    /// `execute if loaded` passed (vanilla: the chunk is entity ticking and its entities are
    /// loaded).
    if_loaded: bool,
    /// After a rejoin, the chunk Alpha received shows the probe's stone.
    rejoin_stone: Option<bool>,
}

impl Probe {
    fn class(&self) -> char {
        match (
            self.loaded,
            self.block_ticked,
            self.random_ticked,
            self.entity_ticked,
        ) {
            (false, ..) => '.',
            (true, false, false, false) => {
                if self.sent {
                    'F'
                } else {
                    'f'
                }
            }
            (true, true, false, false) => 'B',
            (true, true, true, true) => 'E',
            (true, true, true, false) => 'r',
            (true, true, false, true) => 'i',
            (true, false, ..) => '!',
        }
    }
}

/// S5 (and S2 when `s2`): the ticking areas at one view and simulation distance.
async fn area(view: u8, simulation: u8, s2: bool) {
    let name = format!("area_vd{view}_sd{simulation}");
    let world = tempfile::tempdir().unwrap();
    let mut ctx = Ctx::start(&name, view, simulation, &world.path().join("new")).await;
    let r = i32::from(view) + 6;
    let offsets: Vec<(i32, i32)> = (-r..=r)
        .flat_map(|dz| (-r..=r).map(move |dx| (dx, dz)))
        .collect();
    let sent = ctx.sent();
    let mut probes: BTreeMap<(i32, i32), Probe> = offsets
        .iter()
        .map(|o| {
            (
                *o,
                Probe {
                    sent: sent.contains(o),
                    ..Probe::default()
                },
            )
        })
        .collect();
    ctx.line(&format!("Alpha has {} chunks", sent.len()));
    ctx.logged("tick freeze").await;

    // Phase A: farmland under stone, frozen.
    let mark = ctx.a().mark();
    for &o in &offsets {
        let farmland = at(o, 4, FLOOR - 1, 4);
        let reply = ctx
            .cmd(&format!("setblock {} minecraft:farmland", xyz(farmland)))
            .await;
        let probe = probes.get_mut(&o).unwrap();
        if reply.contains("Changed the block") {
            probe.loaded = true;
            ctx.cmd(&format!(
                "setblock {} minecraft:stone",
                xyz(at(o, 4, FLOOR, 4))
            ))
            .await;
        } else {
            probe.refusal = reply;
        }
    }
    let _ = ctx
        .a()
        .pump_until_signal_quiet(
            Duration::from_millis(1500),
            Duration::from_secs(20),
            &mut |p| {
                p.state == State::Play
                    && (p.id == cb::BLOCK_UPDATE || p.id == cb::SECTION_BLOCKS_UPDATE)
            },
        )
        .await;
    let updated = ctx.updated_since(mark);
    for (o, probe) in &mut probes {
        probe.updated_on_set = updated.contains(o);
    }
    let refusals: BTreeSet<String> = probes
        .values()
        .filter(|p| !p.loaded)
        .map(|p| p.refusal.clone())
        .collect();
    ctx.line(&format!("setblock refusals: {refusals:?}"));
    let loaded: Vec<(i32, i32)> = offsets
        .iter()
        .copied()
        .filter(|o| probes[o].loaded)
        .collect();
    ctx.step(2).await;
    for &o in &loaded {
        let dirt = ctx
            .passes(&format!(
                "if block {} minecraft:dirt",
                xyz(at(o, 4, FLOOR - 1, 4))
            ))
            .await;
        probes.get_mut(&o).unwrap().block_ticked = dirt;
    }

    // Phase B: lit redstone ore and an item about to despawn, random ticks on.
    ctx.logged("gamerule random_tick_speed 4096").await;
    for &o in &loaded {
        ctx.cmd(&format!(
            "setblock {} minecraft:redstone_ore[lit=true]",
            xyz(at(o, 12, 0, 12))
        ))
        .await;
        let (x, z) = origin(o);
        let reply = ctx
            .cmd(&format!(
                "summon minecraft:item {}.5 20 {}.5 {{Item:{{id:\"minecraft:stone\",count:1}},\
                 Age:5999s,Tags:[\"m9_{}_{}\"]}}",
                x + 4,
                z + 12,
                o.0,
                o.1
            ))
            .await;
        if !reply.starts_with("Summoned") {
            ctx.line(&format!("summon at {o:?}: {reply}"));
        }
    }
    ctx.step(20).await;
    ctx.logged("gamerule random_tick_speed 0").await;
    for &o in &loaded {
        let unlit = ctx
            .passes(&format!(
                "if block {} minecraft:redstone_ore[lit=false]",
                xyz(at(o, 12, 0, 12))
            ))
            .await;
        let item = ctx
            .passes(&format!(
                "if entity @e[type=minecraft:item,tag=m9_{}_{}]",
                o.0, o.1
            ))
            .await;
        let if_loaded = ctx
            .passes(&format!("if loaded {}", xyz(at(o, 8, 0, 8))))
            .await;
        let probe = probes.get_mut(&o).unwrap();
        probe.random_ticked = unlit;
        probe.entity_ticked = !item;
        probe.if_loaded = if_loaded;
    }

    // S2: a rejoin sends every chunk again.
    if s2 {
        let old = ctx.a.take().unwrap();
        let _ = old.disconnect().await;
        // Paper's connection throttle is 4 s.
        std::thread::sleep(Duration::from_secs(5));
        let mut a = Session::join(ctx.paper.addr(), "Alpha").await.unwrap();
        a.wait_ready().await.unwrap();
        ctx.a = Some(a);
        ctx.settle_chunks().await;
        let views = chunk_views(ctx.a().trace(), OVERWORLD_SECTIONS).unwrap();
        for &o in &loaded {
            let chunk = (CENTER.0 + o.0, CENTER.1 + o.1);
            if let Some(view) = views.get(&chunk) {
                let state = block_at(view, at(o, 4, FLOOR, 4))
                    .and_then(|s| i32::try_from(s).ok())
                    .map(state_name);
                probes.get_mut(&o).unwrap().rejoin_stone = Some(state.as_deref() == Some("stone"));
            }
        }
    }

    // Report.
    let class = |dx: i32, dz: i32| probes[&(dx, dz)].class();
    let (vd, sd) = (i32::from(view), i32::from(simulation));
    ctx.line(&format!(
        "\nObserved class per chunk offset (E entity ticking: item ticked and random ticks; B \
         block ticking only; F loaded and sent, nothing ticks; f loaded, not sent; . not loaded; \
         r/i/! inconsistent):\n{}",
        grid(r, class)
    ));
    ctx.line(&format!(
        "D5 prediction (E, B, F loaded, .):\n{}",
        grid(r, |dx, dz| predicted(vd, sd, dx, dz))
    ));
    let mut mismatches = Vec::new();
    for &(dx, dz) in &offsets {
        let observed = match class(dx, dz) {
            'f' => 'F',
            c => c,
        };
        let expected = predicted(vd, sd, dx, dz);
        if observed != expected {
            mismatches.push(format!(
                "({dx},{dz}) observed {observed} predicted {expected}"
            ));
        }
    }
    ctx.line(&format!("D5 mismatches: {}", mismatches.len()));
    for m in &mismatches {
        ctx.line(&format!("  {m}"));
    }
    let set = |pred: &dyn Fn(&Probe) -> bool| -> BTreeSet<(i32, i32)> {
        probes
            .iter()
            .filter(|(_, p)| pred(p))
            .map(|(o, _)| *o)
            .collect()
    };
    let entity = set(&|p| p.entity_ticked);
    let random = set(&|p| p.random_ticked);
    let block = set(&|p| p.block_ticked);
    let loaded_set = set(&|p| p.loaded);
    let sent_loaded = set(&|p| p.sent);
    ctx.line(&format!(
        "counts: entity ticking {}, random ticked {}, block ticking {}, loaded {}, sent {}",
        entity.len(),
        random.len(),
        block.len(),
        loaded_set.len(),
        sent_loaded.len()
    ));
    let if_loaded = set(&|p| p.if_loaded);
    ctx.line(&format!(
        "`execute if loaded` set == entity-ticking set: {} ({} chunks)",
        if_loaded == entity,
        if_loaded.len()
    ));
    ctx.line(&format!(
        "random-tick set == entity-ticking set: {}",
        random == entity
    ));
    ctx.line(&format!("Entity ticking rows:\n{}", rows(r, &entity)));
    ctx.line(&format!("Block ticking rows:\n{}", rows(r, &block)));
    ctx.line(&format!("Loaded rows:\n{}", rows(r, &loaded_set)));
    ctx.line(&format!("Sent rows:\n{}", rows(r, &sent_loaded)));
    let sent_mismatch: Vec<(i32, i32)> = offsets
        .iter()
        .copied()
        .filter(|&(dx, dz)| sent_loaded.contains(&(dx, dz)) != within(dx, dz, vd, 2))
        .collect();
    ctx.line(&format!(
        "sent != ViewArea(center, view distance).contains: {sent_mismatch:?}"
    ));
    ctx.line(&format!(
        "\nS2: block changes received for the frozen setblocks (U sent and updated; s sent, no \
         update; n loaded, not sent, no update; ? not sent but updated; . not loaded):\n{}",
        grid(r, |dx, dz| {
            let p = &probes[&(dx, dz)];
            match (p.loaded, p.sent, p.updated_on_set) {
                (false, ..) => '.',
                (true, true, true) => 'U',
                (true, true, false) => 's',
                (true, false, false) => 'n',
                (true, false, true) => '?',
            }
        })
    ));
    let updated_but_not_block = set(&|p| p.updated_on_set && !p.block_ticked);
    let block_sent_not_updated = set(&|p| p.block_ticked && p.sent && !p.updated_on_set);
    ctx.line(&format!(
        "S2: updated chunks that are not block ticking: {updated_but_not_block:?}"
    ));
    ctx.line(&format!(
        "S2: sent block-ticking chunks without an update: {block_sent_not_updated:?}"
    ));
    for probe_at in [
        (9, 9),
        (7, 7),
        (8, 8),
        (10, 4),
        (11, 0),
        (9, 8),
        (sd, 0),
        (sd + 1, 0),
    ] {
        if let Some(p) = probes.get(&probe_at) {
            ctx.line(&format!(
                "  chunk {probe_at:?}: class {} sent {} update on setblock {} rejoin shows \
                 stone {:?}",
                p.class(),
                p.sent,
                p.updated_on_set,
                p.rejoin_stone
            ));
        }
    }
    if s2 {
        let stale = set(&|p| p.loaded && p.sent && !p.updated_on_set);
        let shown: BTreeSet<(i32, i32)> = stale
            .iter()
            .copied()
            .filter(|o| probes[o].rejoin_stone == Some(true))
            .collect();
        ctx.line(&format!(
            "S2 rejoin: {} of {} sent chunks without an update show the stone after the rejoin; \
             missing: {:?}",
            shown.len(),
            stale.len(),
            stale.difference(&shown).collect::<Vec<_>>()
        ));
    }
    ctx.finish();
}

#[test]
#[ignore = "research spike: needs Docker and the Paper runtime cache"]
fn area_vd10_sd10() {
    runtime().block_on(area(10, 10, true));
}

#[test]
#[ignore = "research spike: needs Docker and the Paper runtime cache"]
fn area_vd10_sd4() {
    runtime().block_on(area(10, 4, true));
}

#[test]
#[ignore = "research spike: needs Docker and the Paper runtime cache"]
fn area_vd6_sd6() {
    runtime().block_on(area(6, 6, false));
}

#[test]
#[ignore = "research spike: needs Docker and the Paper runtime cache"]
fn area_vd2_sd2() {
    runtime().block_on(area(2, 2, false));
}

/// Builds, frozen, a log with nine oak leaves east of it (local z 2) and a water source at local
/// (12, 12) in `chunk`, and steps until the leaves settled. Returns the log's position.
async fn build_wave(ctx: &mut Ctx, chunk: (i32, i32)) -> BlockPos {
    let log = at(chunk, 0, FLOOR, 2);
    ctx.logged(&format!("setblock {} minecraft:oak_log[axis=x]", xyz(log)))
        .await;
    for i in 1..=9 {
        ctx.cmd(&format!(
            "setblock {} minecraft:oak_leaves",
            xyz(at(chunk, i, FLOOR, 2))
        ))
        .await;
    }
    ctx.logged(&format!(
        "setblock {} minecraft:water",
        xyz(at(chunk, 12, FLOOR, 12))
    ))
    .await;
    ctx.step(12).await;
    let distances = leaves_distances(ctx, chunk).await;
    ctx.line(&format!("leaves distances after settling: {distances:?}"));
    log
}

/// The `distance` of the nine leaves of [`build_wave`].
async fn leaves_distances(ctx: &mut Ctx, chunk: (i32, i32)) -> Vec<Option<i32>> {
    let mut distances = Vec::new();
    for i in 1..=9 {
        let pos = at(chunk, i, FLOOR, 2);
        let mut found = None;
        for d in 1..=7 {
            if ctx
                .passes(&format!(
                    "if block {} minecraft:oak_leaves[distance={d}]",
                    xyz(pos)
                ))
                .await
            {
                found = Some(d);
            }
        }
        distances.push(found);
    }
    distances
}

/// Whether the water of [`build_wave`] in `chunk` reached seven blocks west (level 7).
async fn water_spread(ctx: &mut Ctx, chunk: (i32, i32)) -> bool {
    ctx.passes(&format!(
        "if block {} minecraft:water[level=7]",
        xyz(at(chunk, 12 - 7, FLOOR, 12))
    ))
    .await
}

/// The S8 probes of a chunk that is loaded but not block ticking, by local position: two
/// repeaters (a redstone block behind each schedules a two-tick tick of priority -1), five
/// farmland blocks (stone on top schedules a one-tick tick) and a water source (a five-tick
/// fluid tick).
#[derive(Clone, Copy)]
struct Probes {
    chunk: (i32, i32),
}

impl Probes {
    fn r1(self) -> BlockPos {
        at(self.chunk, 3, FLOOR, 3)
    }
    fn r2(self) -> BlockPos {
        at(self.chunk, 3, FLOOR, 6)
    }
    fn a(self) -> BlockPos {
        at(self.chunk, 9, FLOOR - 1, 3)
    }
    fn b(self) -> BlockPos {
        at(self.chunk, 6, FLOOR - 1, 3)
    }
    fn c(self) -> BlockPos {
        at(self.chunk, 6, FLOOR - 1, 6)
    }
    fn d(self) -> BlockPos {
        at(self.chunk, 9, FLOOR - 1, 6)
    }
    fn e(self) -> BlockPos {
        at(self.chunk, 6, FLOOR - 1, 9)
    }
    fn water(self) -> BlockPos {
        at(self.chunk, 12, FLOOR, 12)
    }

    fn label(self, labels: &mut BTreeMap<(i32, i32, i32), &'static str>) {
        for (pos, name) in [
            (self.r1(), "R1"),
            (self.r2(), "R2"),
            (self.a(), "A"),
            (self.b(), "B"),
            (self.c(), "C"),
            (self.d(), "D"),
            (self.e(), "E"),
            (self.water(), "Fw"),
        ] {
            labels.insert((pos.x, pos.y, pos.z), name);
        }
    }

    async fn repeater(ctx: &mut Ctx, pos: BlockPos) {
        ctx.logged(&format!(
            "setblock {} minecraft:repeater[facing=west]",
            xyz(pos)
        ))
        .await;
        ctx.logged(&format!(
            "setblock {} minecraft:redstone_block",
            xyz(BlockPos::new(pos.x - 1, pos.y, pos.z))
        ))
        .await;
    }

    async fn farmland(ctx: &mut Ctx, pos: BlockPos) {
        ctx.logged(&format!("setblock {} minecraft:farmland", xyz(pos)))
            .await;
        ctx.logged(&format!(
            "setblock {} minecraft:stone",
            xyz(BlockPos::new(pos.x, pos.y + 1, pos.z))
        ))
        .await;
    }

    /// Stage 0 (at Gp - 3): R1, A, B, Fw; stage 1 (Gp - 1): C; stage 2 (Gp): D, R2.
    async fn schedule(self, ctx: &mut Ctx, stage: u8) {
        match stage {
            0 => {
                Self::repeater(ctx, self.r1()).await;
                Self::farmland(ctx, self.a()).await;
                Self::farmland(ctx, self.b()).await;
                ctx.logged(&format!("setblock {} minecraft:water", xyz(self.water())))
                    .await;
            }
            1 => Self::farmland(ctx, self.c()).await,
            _ => {
                Self::farmland(ctx, self.d()).await;
                Self::repeater(ctx, self.r2()).await;
            }
        }
    }

    /// Which probes have run: farmland turned to dirt, repeaters powered, water spread.
    async fn ran(self, ctx: &mut Ctx) -> String {
        let mut out = Vec::new();
        for (name, pos, block) in [
            ("R1", self.r1(), "minecraft:repeater[powered=true]"),
            ("A", self.a(), "minecraft:dirt"),
            ("B", self.b(), "minecraft:dirt"),
            ("C", self.c(), "minecraft:dirt"),
            ("D", self.d(), "minecraft:dirt"),
            ("E", self.e(), "minecraft:dirt"),
            ("R2", self.r2(), "minecraft:repeater[powered=true]"),
            (
                "Fw",
                BlockPos::new(self.water().x - 1, FLOOR, self.water().z),
                "minecraft:water[level=1]",
            ),
        ] {
            if ctx.passes(&format!("if block {} {block}", xyz(pos))).await {
                out.push(name);
            }
        }
        format!("ran: {}", out.join(" "))
    }
}

/// S8: saved tick lists, reloading and unpacking.
///
/// Paper does not unload chunks while the game is frozen (stale tickets are only purged while
/// it runs), so the controlled save of not-ticking chunks goes through a server restart (the
/// stop packs every chunk at the frozen game time); a real unload while running is tested on a
/// second wave at the end.
#[test]
#[ignore = "research spike: needs Docker and the Paper runtime cache"]
fn saved_ticks() {
    runtime().block_on(async {
        let world = tempfile::tempdir().unwrap();
        let mut ctx = Ctx::start("saved_ticks", 6, 2, &world.path().join("new")).await;
        // W: entity ticking next to Alpha; F and F2: loaded and sent, not block ticking (block
        // ticking ends at Chebyshev 3 with simulation distance 2).
        let w = (1, 0);
        let f = Probes { chunk: (5, 0) };
        let f2 = Probes { chunk: (-5, 0) };
        let sent = ctx.sent();
        ctx.line(&format!(
            "W {w:?} sent {}, F {:?} sent {}, F2 {:?} sent {}",
            sent.contains(&w),
            f.chunk,
            sent.contains(&f.chunk),
            f2.chunk,
            sent.contains(&f2.chunk)
        ));
        let mut labels: BTreeMap<(i32, i32, i32), &'static str> = BTreeMap::new();
        f.label(&mut labels);
        f2.label(&mut labels);
        let chunks = [("W", w), ("F", f.chunk), ("F2", f2.chunk)];

        ctx.logged("tick freeze").await;
        let g0 = ctx.game_time().await;
        ctx.line(&format!(
            "\n== W setup at game time {g0}: log, nine leaves, water source"
        ));
        let log = build_wave(&mut ctx, w).await;

        let ga = ctx.game_time().await;
        ctx.line(&format!(
            "\n== F and F2 schedule at Ga = {ga}: R1 (repeater, redstone block behind), A, B \
             (farmland under stone), Fw (water source); W: log removed"
        ));
        f.schedule(&mut ctx, 0).await;
        f2.schedule(&mut ctx, 0).await;
        ctx.logged(&format!("setblock {} minecraft:air", xyz(log)))
            .await;
        ctx.step(2).await;
        ctx.line("== F and F2 schedule C at Gp - 1");
        f.schedule(&mut ctx, 1).await;
        f2.schedule(&mut ctx, 1).await;
        ctx.step(1).await;
        let gp = ctx.game_time().await;
        ctx.line(&format!("== F and F2 schedule D and R2 at Gp = {gp}"));
        f.schedule(&mut ctx, 2).await;
        f2.schedule(&mut ctx, 2).await;
        ctx.line(
            "expected F block_ticks by sub-tick: R1 t=-1 p=-1, A t=-2, B t=-2, C t=0, D t=1, R2 \
             t=2 p=-1; fluid Fw t=2 (Ga + 5 - Gp)",
        );

        ctx.line(&format!(
            "\n== save-all flush at game time {gp} (all loaded)"
        ));
        ctx.logged("save-all flush").await;
        let lists = ctx.tick_lists(&chunks, &labels);
        ctx.line(&lists);

        ctx.line("== Alpha quits; Paper restarts (the stop saves every chunk while frozen)");
        let old = ctx.a.take().unwrap();
        let _ = old.disconnect().await;
        ctx.paper.restart().unwrap();
        ctx.rcon = ctx.paper.rcon_target().connect().unwrap();
        let lists_disk = ctx.tick_lists(&chunks, &labels);
        ctx.line("from disk after the restart, before anything loads them:");
        ctx.line(&lists_disk);
        ctx.line(&format!(
            "stop lists == save-all lists: {}",
            lists_disk == lists
        ));
        let gr0 = ctx.game_time().await;
        ctx.logged("tick freeze").await;
        let gr = ctx.game_time().await;
        ctx.line(&format!(
            "game time after the restart {gr0}, frozen at {gr}"
        ));

        ctx.line(
            "\n== Alpha rejoins at the center, frozen: W ticks again, F and F2 load FULL only",
        );
        let mut a = Session::join(ctx.paper.addr(), "Alpha").await.unwrap();
        a.wait_ready().await.unwrap();
        let mark_back = a.mark();
        let t_back = Instant::now();
        ctx.a = Some(a);
        ctx.settle_chunks().await;
        let pos = ctx.a().position();
        let f_loaded = ctx.full_loaded(at(f.chunk, 8, FLOOR, 8)).await;
        let f_if_loaded = ctx
            .passes(&format!("if loaded {}", xyz(at(f.chunk, 8, FLOOR, 8))))
            .await;
        let sent = ctx.sent();
        ctx.line(&format!(
            "Alpha at {pos:?}; F loaded {f_loaded} (execute if loaded: {f_if_loaded}), sent {}; \
             F2 sent {}; W sent {}",
            sent.contains(&f.chunk),
            sent.contains(&f2.chunk),
            sent.contains(&w)
        ));
        ctx.step(4).await;
        ctx.line(
            "== F schedules E at Gr + 4; A's stone removed and put back (a second farmland tick \
             at A, while A's saved tick is pending)",
        );
        Probes::farmland(&mut ctx, f.e()).await;
        let above_a = BlockPos::new(f.a().x, FLOOR, f.a().z);
        ctx.logged(&format!("setblock {} minecraft:air", xyz(above_a)))
            .await;
        ctx.logged(&format!("setblock {} minecraft:stone", xyz(above_a)))
            .await;
        ctx.step(2).await;
        let ran = f.ran(&mut ctx).await;
        ctx.line(&format!("F after 6 frozen steps, {ran}"));
        let now = ctx.game_time().await;
        ctx.line(&format!(
            "== save-all flush at game time {now} (Gr + 6); expected F: the six pending ticks \
             unchanged, then E t=-1; Fw t=2; F2 unchanged"
        ));
        ctx.logged("save-all flush").await;
        let lists_reloaded = ctx.tick_lists(&chunks, &labels);
        ctx.line(&lists_reloaded);
        ctx.line("W block changes since Alpha rejoined (frozen steps):");
        for line in ctx.changes_in(mark_back, w, t_back) {
            ctx.line(&format!("  {line}"));
        }
        ctx.line("F block changes since Alpha rejoined (only the setblocks expected):");
        for line in ctx.changes_in(mark_back, f.chunk, t_back) {
            ctx.line(&format!("  {line}"));
        }

        ctx.line(
            "\n== running: tick unfreeze, Alpha moves two chunks east (F at Chebyshev 3: block \
             ticking); F's block changes per packet",
        );
        let mark_run = ctx.a().mark();
        let t_run = Instant::now();
        ctx.logged("tick unfreeze").await;
        ctx.logged(&format!(
            "tp Alpha {}.5 {FLOOR} {}.5",
            (CENTER.0 + 2) * 16 + 8,
            CENTER.1 * 16 + 8
        ))
        .await;
        let _ = ctx.a().pump_for(Duration::from_secs(3)).await;
        ctx.logged("tick freeze").await;
        for line in ctx.changes_in(mark_run, f.chunk, t_run) {
            ctx.line(&format!("  {line}"));
        }
        ctx.line(
            "expected if a saved tick runs at N + max(t, 1): one packet with R1 powered and A B \
             C D E dirt, the next tick R2 powered and Fw's first spread (level 1)",
        );
        let ran = f.ran(&mut ctx).await;
        ctx.line(&format!("F at the end, {ran}"));
        let distances = leaves_distances(&mut ctx, w).await;
        ctx.line(&format!("W leaves after the wave: {distances:?}"));
        let spread = water_spread(&mut ctx, w).await;
        ctx.line(&format!(
            "W water reached 7 blocks west (level 7): {spread}"
        ));

        ctx.line(
            "\n== frozen: Alpha moves to chunk (-2, 0) (F2 at Chebyshev 3: block ticking while \
             frozen), then single steps",
        );
        let ran = f2.ran(&mut ctx).await;
        ctx.line(&format!("F2 before, {ran}"));
        let mark_f2 = ctx.a().mark();
        let t_f2 = Instant::now();
        ctx.teleport((CENTER.0 - 2, CENTER.1), 8, 8).await;
        let ran = f2.ran(&mut ctx).await;
        ctx.line(&format!("F2 after the move (no step yet), {ran}"));
        for step in 1..=3 {
            ctx.step(1).await;
            let ran = f2.ran(&mut ctx).await;
            ctx.line(&format!("F2 after step {step}, {ran}"));
        }
        for line in ctx.changes_in(mark_f2, f2.chunk, t_f2) {
            ctx.line(&format!("  {line}"));
        }

        // A real unload while the game runs. Alpha stands in chunk (-2, 0).
        let w2 = (-2, -1);
        let player = (CENTER.0 - 2, CENTER.1);
        ctx.line(&format!(
            "\n== W2 {w2:?} (entity ticking): a second wave and an observer clock, then a real \
             unload while running"
        ));
        let log2 = build_wave(&mut ctx, w2).await;
        ctx.logged(&format!(
            "setblock {} minecraft:observer[facing=east]",
            xyz(at(w2, 8, FLOOR, 6))
        ))
        .await;
        ctx.logged(&format!(
            "setblock {} minecraft:observer[facing=west]",
            xyz(at(w2, 9, FLOOR, 6))
        ))
        .await;
        ctx.logged(&format!("setblock {} minecraft:air", xyz(log2)))
            .await;
        ctx.step(3).await;
        let gm = ctx.game_time().await;
        ctx.line(&format!("== save-all flush at game time {gm}, mid-wave"));
        ctx.logged("save-all flush").await;
        let w2_chunks = [("W2", w2)];
        let w2_lists = ctx.tick_lists(&w2_chunks, &labels);
        ctx.line(&w2_lists);
        ctx.line("== Alpha leaves (42 chunks east); the game runs 1 s");
        ctx.logged(&format!(
            "tp Alpha {}.5 {FLOOR} {}.5",
            (CENTER.0 + 42) * 16 + 8,
            CENTER.1 * 16 + 8
        ))
        .await;
        ctx.logged("tick unfreeze").await;
        let _ = ctx.a().pump_for(Duration::from_secs(1)).await;
        ctx.logged("tick freeze").await;
        let gx = ctx.game_time().await;
        let w2_loaded = ctx.full_loaded(at(w2, 8, FLOOR, 8)).await;
        ctx.line(&format!(
            "== save-all flush at game time {gx}; W2 still loaded: {w2_loaded}"
        ));
        ctx.logged("save-all flush").await;
        let w2_away = ctx.tick_lists(&w2_chunks, &labels);
        ctx.line(&w2_away);
        ctx.line("== the game runs until W2 unloads");
        ctx.logged("tick unfreeze").await;
        let t_unfreeze = Instant::now();
        let mut unloaded_after = None;
        while t_unfreeze.elapsed() < Duration::from_secs(60) {
            if !ctx.full_loaded(at(w2, 8, FLOOR, 8)).await {
                unloaded_after = Some(t_unfreeze.elapsed());
                break;
            }
            let _ = ctx.a().pump_for(Duration::from_millis(100)).await;
        }
        ctx.logged("tick freeze").await;
        let gu = ctx.game_time().await;
        ctx.line(&format!(
            "W2 unloaded after {unloaded_after:?} more running; frozen again at game time {gu}"
        ));
        ctx.logged("save-all flush").await;
        let w2_unloaded = ctx.tick_lists(&w2_chunks, &labels);
        ctx.line(&w2_unloaded);
        ctx.line("== Alpha back next to W2, frozen; 30 steps finish the wave");
        ctx.teleport(player, 8, 8).await;
        ctx.step(30).await;
        let distances = leaves_distances(&mut ctx, w2).await;
        ctx.line(&format!("W2 leaves after the wave: {distances:?}"));
        let spread = water_spread(&mut ctx, w2).await;
        ctx.line(&format!(
            "W2 water reached 7 blocks west (level 7): {spread}"
        ));
        ctx.finish();
    });
}
