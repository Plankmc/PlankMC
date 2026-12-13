//! M7 W2-X: Paper captures of the block, inventory, recipe and light packets, and the spikes
//! S1–S8 of the M7/M8 design (`reference/m7-research/M7-M8-DESIGN.md` §3 W2).
//!
//! One-off research run: `#[ignore]`, Docker only, one Paper at a time.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m7::/)'
//! ```
//!
//! [`capture_m7`] starts a throwaway flat Paper 26.3 (offline, view distance 4, simulation
//! distance 2, spawn protection off, no mobs), joins Alpha (the actor) and Bravo (an observer)
//! and runs one script per spike with the scripted client actions of
//! `plank_testkit::interaction`. Every step is staged in `target/fixture-staging/m7/`:
//!
//! * `<step>/<who>.<index>.<packet>.bin`: every packet body each player received during the
//!   step, except chunks, keep-alives and time updates (pipeline step 1 of
//!   `tests/fixtures/26.3/README.md`; the fixtures in `tests/fixtures/26.3/m7/` are copies);
//! * `capture.txt`: per step, the RCON commands, then every packet each player received with
//!   its arrival time after the step began, a decoded summary and the body in hex;
//! * `notes.txt`: the spike measurements (dig acceptance by elapsed time, hash checks, border
//!   chunks, timings).
//!
//! A failing step is recorded in `notes.txt` and the run goes on. The answers are in
//! `reference/m7-research/spikes.md`.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// One linear research script.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use plank_items::ItemStack;
use plank_items::hash::component_hash;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    BlockChangedAck, BlockDestruction, BlockEntityData, BlockEvent, BlockUpdate, ContainerClose,
    ContainerSetData, InteractionHand, LevelEvent, LightUpdate, OpenScreen, OpenSignEditor,
    PlaceGhostRecipe, RecipeBookAdd, RecipeBookRemove, RecipeBookSettings, SectionBlocksUpdate,
    SetEntityData, SetEntityMotion, Sound, SystemChat, TakeItemEntity, UpdateRecipes,
};
use plank_protocol::types::direction;
use plank_protocol::{Decode, State, decode_exact};
use plank_testkit::client::{Captured, Session};
use plank_testkit::fixtures::staging_dir;
use plank_testkit::interaction::Click;
use plank_testkit::paper::{PaperProps, ThrowawayExtras, ThrowawayPaper};
use plank_testkit::stacks::{self, MenuView};
use plank_types::BlockPos;

/// Quiet period after an action before its packets count as complete.
const QUIET: Duration = Duration::from_millis(700);
/// Upper bound of one drain.
const MAX: Duration = Duration::from_secs(5);

/// Player feet height on the classic flat world (grass top at -61).
const FLOOR: i32 = -60;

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

fn short_name(packet: &Captured) -> String {
    packet.name().trim_start_matches("minecraft:").to_owned()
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
    )
}

fn clip(text: String, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &text[..end])
}

fn dbg<T: Decode + std::fmt::Debug>(body: &[u8]) -> String {
    match decode_exact::<T>(body) {
        Ok(v) => format!("{v:?}"),
        Err(e) => format!("<decode error: {e}>"),
    }
}

fn stack_text(stack: &plank_protocol::types::EncodedStack) -> String {
    match stacks::decode_stack(stack) {
        Ok(s) if s.is_empty() => "-".to_owned(),
        Ok(s) => format!("{s:?}"),
        Err(e) => format!("<{e}> {}", hex(stack.as_bytes())),
    }
}

/// A readable summary of a packet (stacks through `plank-items`).
fn summary(packet: &Captured) -> String {
    let body = packet.body.as_slice();
    let text = match packet.id {
        cb::BLOCK_CHANGED_ACK => dbg::<BlockChangedAck>(body),
        cb::BLOCK_UPDATE => dbg::<BlockUpdate>(body),
        cb::SECTION_BLOCKS_UPDATE => dbg::<SectionBlocksUpdate>(body),
        cb::BLOCK_DESTRUCTION => dbg::<BlockDestruction>(body),
        cb::BLOCK_ENTITY_DATA => dbg::<BlockEntityData>(body),
        cb::BLOCK_EVENT => dbg::<BlockEvent>(body),
        cb::LEVEL_EVENT => dbg::<LevelEvent>(body),
        cb::SOUND => dbg::<Sound>(body),
        cb::OPEN_SIGN_EDITOR => dbg::<OpenSignEditor>(body),
        cb::OPEN_SCREEN => dbg::<OpenScreen>(body),
        cb::CONTAINER_CLOSE => dbg::<ContainerClose>(body),
        cb::CONTAINER_SET_DATA => dbg::<ContainerSetData>(body),
        cb::CONTAINER_SET_CONTENT => match stacks::decode_container_set_content(body) {
            Ok(c) => {
                let items: Vec<String> = c
                    .items
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| !s.is_empty())
                    .map(|(i, s)| format!("{i}={}", stack_text(s)))
                    .collect();
                format!(
                    "window {} stateId {} slots {} [{}] carried {}",
                    c.container_id.0,
                    c.state_id.0,
                    c.items.len(),
                    items.join(", "),
                    stack_text(&c.carried)
                )
            }
            Err(e) => format!("<{e}>"),
        },
        cb::CONTAINER_SET_SLOT => match stacks::decode_container_set_slot(body) {
            Ok(s) => format!(
                "window {} stateId {} slot {} {}",
                s.container_id.0,
                s.state_id.0,
                s.slot,
                stack_text(&s.stack)
            ),
            Err(e) => format!("<{e}>"),
        },
        cb::SET_CURSOR_ITEM => match stacks::decode_set_cursor_item(body) {
            Ok(s) => format!("cursor {}", stack_text(&s.stack)),
            Err(e) => format!("<{e}>"),
        },
        cb::SET_PLAYER_INVENTORY => match stacks::decode_set_player_inventory(body) {
            Ok(s) => format!("inventory {} {}", s.slot.0, stack_text(&s.stack)),
            Err(e) => format!("<{e}>"),
        },
        cb::SET_EQUIPMENT => match stacks::decode_set_equipment(body) {
            Ok(s) => format!(
                "entity {} {}",
                s.entity_id.0,
                s.entries
                    .iter()
                    .map(|e| format!("slot {} {}", e.slot, stack_text(&e.stack)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Err(e) => format!("<{e}>"),
        },
        cb::SET_ENTITY_DATA => dbg::<SetEntityData>(body),
        cb::SET_ENTITY_MOTION => dbg::<SetEntityMotion>(body),
        cb::TAKE_ITEM_ENTITY => dbg::<TakeItemEntity>(body),
        cb::ADD_ENTITY => dbg::<plank_protocol::packets::play::AddEntity>(body),
        cb::REMOVE_ENTITIES => dbg::<plank_protocol::packets::play::RemoveEntities>(body),
        cb::LIGHT_UPDATE => match decode_exact::<LightUpdate>(body) {
            Ok(l) => format!(
                "chunk ({}, {}) sky arrays {} block arrays {} {:?}",
                l.x.0,
                l.z.0,
                l.light.sky_light.len(),
                l.light.block_light.len(),
                (
                    &l.light.sky_mask,
                    &l.light.block_mask,
                    &l.light.empty_sky_mask,
                    &l.light.empty_block_mask
                )
            ),
            Err(e) => format!("<decode error: {e}>"),
        },
        cb::RECIPE_BOOK_ADD => match decode_exact::<RecipeBookAdd>(body) {
            Ok(r) => format!(
                "replace {} entries {} ids {:?} flags {:?}",
                r.replace,
                r.entries.len(),
                r.entries
                    .iter()
                    .map(|e| e.contents.id.0)
                    .take(40)
                    .collect::<Vec<_>>(),
                r.entries.iter().map(|e| e.flags).collect::<BTreeSet<_>>()
            ),
            Err(e) => format!("<decode error: {e}>"),
        },
        cb::RECIPE_BOOK_REMOVE => dbg::<RecipeBookRemove>(body),
        cb::RECIPE_BOOK_SETTINGS => dbg::<RecipeBookSettings>(body),
        cb::PLACE_GHOST_RECIPE => dbg::<PlaceGhostRecipe>(body),
        cb::UPDATE_RECIPES => match decode_exact::<UpdateRecipes>(body) {
            Ok(u) => format!(
                "property sets {:?}, stonecutter recipes {}",
                u.property_sets
                    .iter()
                    .map(|p| format!("{}({})", p.key, p.items.len()))
                    .collect::<Vec<_>>(),
                u.stonecutter.len()
            ),
            Err(e) => format!("<decode error: {e}>"),
        },
        cb::SYSTEM_CHAT => match decode_exact::<SystemChat>(body) {
            Ok(c) => format!("{c:?}"),
            Err(e) => format!("<decode error: {e}>"),
        },
        cb::SET_HELD_SLOT => dbg::<plank_protocol::packets::play::SetHeldSlot>(body),
        cb::ENTITY_EVENT => dbg::<plank_protocol::packets::play::EntityEvent>(body),
        _ => String::new(),
    };
    clip(text, 600)
}

/// The staged capture: one folder per step, `capture.txt` and `notes.txt`.
struct Recorder {
    dir: PathBuf,
    listing: String,
    notes: String,
}

impl Recorder {
    fn new() -> Self {
        let dir = staging_dir().join("m7");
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

    /// Lists and stages what `who` received since `mark`, timed from `t0`.
    fn record(&mut self, step: &str, who: &str, session: &Session, mark: usize, t0: Instant) {
        let dir = self.dir.join(step);
        fs::create_dir_all(&dir).unwrap();
        let packets = &session.trace().packets[mark..];
        let _ = writeln!(self.listing, "-- {who} ({} packets)", packets.len());
        for (offset, packet) in packets.iter().enumerate() {
            let index = mark + offset;
            let ms = session.arrival(index).map_or(-1, |at| {
                i64::try_from(at.saturating_duration_since(t0).as_millis()).unwrap_or(-1)
            });
            let name = short_name(packet);
            if packet.state != State::Play || is_noise(packet.id) {
                let _ = writeln!(
                    self.listing,
                    "{offset:03} +{ms}ms {name} {}",
                    packet.body.len()
                );
                continue;
            }
            fs::write(
                dir.join(format!("{who}.{offset:03}.{name}.bin")),
                &packet.body,
            )
            .unwrap();
            let shown = if packet.body.len() > 4096 {
                format!(
                    "{}... ({} bytes)",
                    hex(&packet.body[..512]),
                    packet.body.len()
                )
            } else {
                hex(&packet.body)
            };
            let _ = writeln!(
                self.listing,
                "{offset:03} +{ms}ms {name} {} | {}\n    {shown}",
                packet.body.len(),
                summary(packet)
            );
        }
    }

    fn finish(&self) {
        fs::write(self.dir.join("capture.txt"), &self.listing).unwrap();
        fs::write(self.dir.join("notes.txt"), &self.notes).unwrap();
    }
}

/// The two players and the server.
struct Run {
    paper: ThrowawayPaper,
    a: Session,
    b: Session,
    rec: Recorder,
    /// Step marks: (name, Alpha's mark, Bravo's mark, start).
    step: Option<(String, usize, usize, Instant)>,
}

impl Run {
    fn rcon(&mut self, cmd: &str) -> String {
        let reply = match self.paper.rcon(cmd) {
            Ok(r) => r,
            Err(e) => format!("<rcon error: {e:#}>"),
        };
        self.rec
            .listing(&format!("rcon `{cmd}` -> {}", reply.trim()));
        reply
    }

    fn begin(&mut self, name: &str) {
        assert!(self.step.is_none(), "step {name} begun inside another");
        self.rec.listing(&format!("\n== {name}"));
        println!("== {name}");
        self.step = Some((
            name.to_owned(),
            self.a.mark(),
            self.b.mark(),
            Instant::now(),
        ));
    }

    /// Drains both players until quiet.
    async fn settle(&mut self) {
        let _ = self.a.pump_until_quiet(QUIET, MAX).await;
        let _ = self.b.pump_until_quiet(QUIET, MAX).await;
    }

    async fn end(&mut self) {
        self.settle().await;
        let (name, ma, mb, t0) = self.step.take().expect("no step");
        self.rec.record(&name, "a", &self.a, ma, t0);
        self.rec.record(&name, "b", &self.b, mb, t0);
    }

    fn outcome(&mut self, step: &str, result: Result<()>) {
        if let Err(e) = result {
            self.rec.note(&format!("{step}: FAILED: {e:#}"));
        }
    }

    /// The packets with `id` Alpha received since `mark`.
    fn a_since(&self, mark: usize, id: i32) -> Vec<Captured> {
        self.a.trace().play_since(mark, id).cloned().collect()
    }
}

/// Joins `name` while `other` keeps answering keep-alives.
async fn join_while(addr: std::net::SocketAddr, name: &str, other: &mut Session) -> Session {
    let joined = std::sync::atomic::AtomicBool::new(false);
    let join = async {
        let mut session = Session::join(addr, name).await.unwrap();
        session.wait_ready().await.unwrap();
        joined.store(true, std::sync::atomic::Ordering::SeqCst);
        session
    };
    let mut done =
        |_: &plank_testkit::client::JoinTrace| joined.load(std::sync::atomic::Ordering::SeqCst);
    let pump = other.pump_until(Duration::from_secs(120), &mut done);
    let (session, pumped) = tokio::join!(join, pump);
    pumped.unwrap();
    session
}

fn pos(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

/// The window-0 slot holding `item` according to the client's view.
fn find_slot(view: &MenuView, item: &str) -> Option<usize> {
    let id = stacks::item_id(item).ok()?;
    view.menus
        .get(&0)?
        .slots
        .iter()
        .position(|s| !s.is_empty() && i32::from(s.item().raw()) == id)
}

/// When Alpha saw `target` change and which acks arrived, timed from `t0`.
fn dig_outcome(run: &Run, mark: usize, target: BlockPos, t0: Instant) -> String {
    let mut out = Vec::new();
    for (offset, p) in run.a.trace().packets[mark..].iter().enumerate() {
        let at = run
            .a
            .arrival(mark + offset)
            .map_or(0, |a| a.saturating_duration_since(t0).as_millis());
        match p.id {
            cb::BLOCK_CHANGED_ACK => out.push(format!("+{at}ms {}", summary(p))),
            cb::BLOCK_UPDATE => {
                if let Ok(update) = decode_exact::<BlockUpdate>(&p.body)
                    && update.pos == target
                {
                    out.push(format!("+{at}ms block_update state {}", update.state.0));
                }
            }
            _ => {}
        }
    }
    out.join(", ")
}

/// Whether any of `ids` arrived for Alpha since `mark`.
fn resynced(run: &Run, mark: usize) -> Vec<String> {
    run.a
        .trace()
        .packets
        .get(mark..)
        .unwrap_or_default()
        .iter()
        .filter(|p| {
            matches!(
                p.id,
                cb::CONTAINER_SET_SLOT | cb::CONTAINER_SET_CONTENT | cb::SET_CURSOR_ITEM
            )
        })
        .map(|p| format!("{} {}", short_name(p), summary(p)))
        .collect()
}

#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn capture_m7() {
    stacks::install();
    runtime().block_on(async {
        let world = tempfile::tempdir().unwrap();
        let mut props = PaperProps::flat(4).with("spawn-protection", "0");
        props.simulation_distance = 2;
        let paper = ThrowawayPaper::start_with(
            &world.path().join("new"),
            &props,
            &ThrowawayExtras::default(),
        )
        .unwrap();
        for rule in [
            "gamerule spawn_mobs false",
            "gamerule spawn_monsters false",
            "gamerule respawn_radius 0",
            "weather clear 1000000",
            "kill @e[type=!minecraft:player]",
        ] {
            println!("{rule}: {}", paper.rcon(rule).unwrap_or_default().trim());
        }
        std::thread::sleep(Duration::from_secs(2));
        let _ = paper.rcon("kill @e[type=!minecraft:player]");

        let mut rec = Recorder::new();
        rec.note(&format!("Paper build: {}", paper.build()));

        // ---- Join (S7: recipe join packets and the first-tick unlock) ----------------------
        let join_start = Instant::now();
        let mut a = Session::join(paper.addr(), "Alpha").await.unwrap();
        a.wait_ready().await.unwrap();
        a.pump_until_quiet(Duration::from_millis(1500), Duration::from_secs(20))
            .await
            .unwrap();
        rec.listing("== join");
        rec.record("join", "a", &a, 0, join_start);
        let b_start = Instant::now();
        let mut b = join_while(paper.addr(), "Bravo", &mut a).await;
        b.pump_until_quiet(Duration::from_millis(1500), Duration::from_secs(20))
            .await
            .unwrap();
        rec.record("join", "b", &b, 0, b_start);
        let mut run = Run {
            paper,
            a,
            b,
            rec,
            step: None,
        };
        {
            let login = run.a.trace().packets.iter().position(|p| {
                p.state == State::Play && p.id == cb::LOGIN
            });
            let t_login = login.and_then(|i| run.a.arrival(i));
            let mut line = String::from("S7 join order (Alpha):");
            for (i, p) in run.a.trace().packets.iter().enumerate() {
                if p.state != State::Play
                    || !matches!(
                        p.id,
                        cb::LOGIN
                            | cb::UPDATE_RECIPES
                            | cb::RECIPE_BOOK_SETTINGS
                            | cb::RECIPE_BOOK_ADD
                            | cb::CONTAINER_SET_CONTENT
                            | cb::CONTAINER_SET_SLOT
                            | cb::SET_HELD_SLOT
                            | cb::PLAYER_POSITION
                            | cb::SET_TIME
                            | cb::GAME_EVENT
                            | cb::UPDATE_ADVANCEMENTS
                    )
                {
                    continue;
                }
                let ms = match (t_login, run.a.arrival(i)) {
                    (Some(t), Some(at)) => at.saturating_duration_since(t).as_millis(),
                    _ => 0,
                };
                let _ = write!(line, "\n  #{i} +{ms}ms {} {}", short_name(p), summary(p));
            }
            run.rec.note(&line);
            let chunks = run.a.chunk_positions();
            run.rec.note(&format!("Alpha received {} chunks", chunks.len()));
        }
        run.rcon("tp Alpha 0.5 -60 0.5 0 0");
        run.rcon("tp Bravo 3.5 -60 0.5 90 0");
        run.settle().await;

        // ---- S1: placement in creative ---------------------------------------------------
        run.rcon("gamemode creative Alpha");
        run.settle().await;
        let r: Result<()> = async {
            run.begin("s1_creative_slots");
            run.a.creative_slot(36, &stacks::stack("stone", 64)?).await?;
            run.a.creative_slot(37, &stacks::stack("oak_door", 64)?).await?;
            run.a.creative_slot(38, &stacks::stack("oak_sign", 16)?).await?;
            run.a.creative_slot(39, &stacks::stack("glowstone", 64)?).await?;
            run.a.set_carried_item(0).await?;
            run.end().await;

            run.begin("s1_place_stone");
            run.a.look(0.0, 60.0).await?;
            let seq = run.a.place_against(pos(0, FLOOR - 1, 2), direction::UP).await?;
            run.rec.note(&format!("s1_place_stone: sequence {seq}"));
            run.end().await;

            run.begin("s1_place_door");
            run.a.set_carried_item(1).await?;
            run.a.place_against(pos(2, FLOOR - 1, 2), direction::UP).await?;
            run.end().await;

            run.begin("s1_place_sign");
            run.a.set_carried_item(2).await?;
            run.a.place_against(pos(-2, FLOOR - 1, 2), direction::UP).await?;
            run.end().await;

            run.begin("s1_sign_text");
            run.a
                .sign_update(pos(-2, FLOOR, 2), true, ["Hello", "Plank", "", "M7"])
                .await?;
            run.end().await;

            run.begin("s1_place_on_side");
            run.a.set_carried_item(0).await?;
            // Against the east face of the placed stone: placed at (1, -60, 2), sound position
            // shows the clicked-pos quirk on a horizontal face.
            run.a.place_against(pos(0, FLOOR, 2), direction::EAST).await?;
            run.end().await;
            Ok(())
        }
        .await;
        run.outcome("s1", r);

        // ---- S2: build limit -----------------------------------------------------------
        let r: Result<()> = async {
            run.rcon("setblock 0 319 10 minecraft:stone");
            run.rcon("tp Alpha 0.5 317 11.5 180 -60");
            run.settle().await;
            run.begin("s2_build_limit");
            let mark = run.a.mark();
            run.a.place_against(pos(0, 319, 10), direction::UP).await?;
            run.end().await;
            let overlays = run.a_since(mark, cb::SYSTEM_CHAT);
            run.rec.note(&format!(
                "S2: {} system_chat after a top-face placement at y=319: {:?}",
                overlays.len(),
                overlays.iter().map(summary).collect::<Vec<_>>()
            ));
            run.begin("s2_build_limit_side");
            let mark = run.a.mark();
            run.a.place_against(pos(0, 319, 10), direction::SOUTH).await?;
            run.end().await;
            let overlays = run.a_since(mark, cb::SYSTEM_CHAT);
            run.rec.note(&format!(
                "S2: {} system_chat after a side-face placement at y=319 (allowed)",
                overlays.len()
            ));
            run.rcon("tp Alpha 0.5 -60 0.5 0 0");
            run.settle().await;
            Ok(())
        }
        .await;
        run.outcome("s2", r);

        // ---- S8 and creative breaking ----------------------------------------------------
        let r: Result<()> = async {
            run.begin("s8_break_door_lower");
            run.a.start_dig(pos(2, FLOOR, 2), direction::UP).await?;
            run.end().await;

            run.rcon("setblock 4 -60 2 minecraft:oak_door[half=lower]");
            run.rcon("setblock 4 -59 2 minecraft:oak_door[half=upper]");
            run.settle().await;
            run.begin("s8_break_door_upper");
            run.a.start_dig(pos(4, FLOOR + 1, 2), direction::NORTH).await?;
            run.end().await;

            run.begin("creative_break_stone");
            run.a.start_dig(pos(1, FLOOR, 2), direction::UP).await?;
            run.end().await;
            Ok(())
        }
        .await;
        run.outcome("s8", r);

        // ---- Pick block in creative --------------------------------------------------------
        let r: Result<()> = async {
            run.rcon("setblock -3 -60 -1 minecraft:furnace");
            run.settle().await;
            run.begin("creative_pick_block");
            run.a.set_carried_item(5).await?;
            run.a.pick_block(pos(-3, FLOOR, -1), false).await?;
            run.end().await;
            Ok(())
        }
        .await;
        run.outcome("pick", r);

        // ---- Section updates ----------------------------------------------------------
        run.begin("fill_section_blocks");
        run.rcon("fill 5 -60 5 7 -60 7 minecraft:stone");
        run.end().await;

        // ---- S6: light -----------------------------------------------------------------
        let r: Result<()> = async {
            let chunks = run.a.chunk_positions();
            let border: BTreeSet<(i32, i32)> = chunks
                .iter()
                .copied()
                .filter(|&(x, z)| {
                    (-1..=1).any(|dx| {
                        (-1..=1).any(|dz| !chunks.contains(&(x + dx, z + dz)))
                    })
                })
                .collect();
            // The border chunk straight east of the player at z = 0.
            let east = border
                .iter()
                .filter(|&&(_, z)| z == 0)
                .max_by_key(|&&(x, _)| x)
                .copied()
                .context("no border chunk at z = 0")?;
            let inner = (east.0 - 1, 0);
            run.rec.note(&format!(
                "S6: Alpha has {} chunks, {} on the border; east border chunk {east:?} (interior \
                 neighbour {inner:?} is border: {})",
                chunks.len(),
                border.len(),
                border.contains(&inner)
            ));

            run.begin("s6_interior_glowstone");
            run.rcon("setblock 8 -60 8 minecraft:glowstone");
            run.end().await;

            let (bx, bz) = (east.0 * 16 + 8, 8);
            run.begin("s6_border_glowstone_not_ticking");
            run.rcon(&format!("setblock {bx} -60 {bz} minecraft:glowstone"));
            run.end().await;

            let (ix, iz) = (inner.0 * 16 + 8, 8);
            run.begin("s6_inner_ring_glowstone");
            run.rcon(&format!("setblock {ix} -60 {iz} minecraft:glowstone"));
            run.end().await;

            // Bravo next to the border chunk makes it ticking (simulation distance 2).
            run.rcon(&format!("tp Bravo {} -60 {} 0 0", bx, bz + 3));
            run.b
                .pump_until_quiet(Duration::from_millis(1500), Duration::from_secs(20))
                .await?;
            let _ = run.a.pump_until_quiet(QUIET, MAX).await;
            run.begin("s6_border_glowstone_ticking");
            run.rcon(&format!("setblock {bx} -60 {} minecraft:glowstone", bz - 2));
            run.end().await;

            run.begin("s6_border_glowstone_removed");
            run.rcon(&format!("setblock {bx} -60 {bz} minecraft:air"));
            run.end().await;

            run.rcon("tp Bravo 3.5 -60 0.5 90 0");
            run.b
                .pump_until_quiet(Duration::from_millis(1500), Duration::from_secs(20))
                .await?;
            run.settle().await;
            Ok(())
        }
        .await;
        run.outcome("s6", r);

        // ---- S3: digging in survival ---------------------------------------------------
        run.rcon("gamemode survival Alpha");
        run.rcon("clear Alpha");
        run.settle().await;
        let r: Result<()> = async {
            run.a.set_carried_item(8).await?;
            run.rcon("setblock 1 -60 -2 minecraft:torch");
            for (x, block) in [(-1, "stone"), (0, "stone"), (2, "stone"), (3, "stone")] {
                run.rcon(&format!("setblock {x} -60 -3 minecraft:{block}"));
            }
            run.settle().await;

            // Insta-mine (destroy time 0): START alone breaks it; the torch drops (S5).
            run.begin("s3_insta_torch");
            run.a.start_dig(pos(1, FLOOR, -2), direction::UP).await?;
            run.end().await;

            // S5: pick the torch up (block drops have a 10-tick pickup delay).
            run.begin("s5_pickup_block_drop");
            run.rcon(
                "execute as Alpha at @s run tp @s @e[type=minecraft:item,sort=nearest,limit=1]",
            );
            run.end().await;
            run.rcon("tp Alpha 0.5 -60 0.5 0 0");
            run.settle().await;

            // Stone by hand: 1.5 hardness, no correct tool -> 150 ticks; STOP accepted from
            // progress 0.7 (105 ticks = 5.25 s).
            for (step, x, hold_ms) in [
                ("s3_stone_stop_4000ms", -1, 4000_u64),
                ("s3_stone_stop_5600ms", 0, 5600),
            ] {
                run.begin(step);
                let start = run.a.mark();
                let t = Instant::now();
                run.a
                    .dig_for(pos(x, FLOOR, -3), direction::NORTH, Duration::from_millis(hold_ms))
                    .await?;
                let held = t.elapsed();
                run.a.pump_for(Duration::from_secs(4)).await?;
                run.end().await;
                run.rec.note(&format!(
                    "S3 {step}: STOP sent {} ms after START; {}",
                    held.as_millis(),
                    dig_outcome(&run, start, pos(x, FLOOR, -3), t)
                ));
            }

            // Wall clock vs ticks: at tick rate 5 a 5.6 s hold is only 28 ticks.
            run.rcon("tick rate 5");
            run.settle().await;
            run.begin("s3_stone_stop_5600ms_rate5");
            let start = run.a.mark();
            let t = Instant::now();
            run.a
                .dig_for(pos(2, FLOOR, -3), direction::NORTH, Duration::from_millis(5600))
                .await?;
            let held = t.elapsed();
            run.a.pump_for(Duration::from_secs(2)).await?;
            run.end().await;
            run.rec.note(&format!(
                "S3 tick rate 5: STOP sent {} ms after START; {}",
                held.as_millis(),
                dig_outcome(&run, start, pos(2, FLOOR, -3), t)
            ));
            run.rcon("tick rate 20");
            run.settle().await;

            // Abort halfway: Bravo sees the crack stages and their removal.
            run.begin("s3_abort");
            run.a.start_dig(pos(3, FLOOR, -3), direction::NORTH).await?;
            run.a.pump_for(Duration::from_millis(2500)).await?;
            run.a.abort(pos(3, FLOOR, -3), direction::NORTH).await?;
            run.end().await;
            let stages: Vec<String> = run
                .b
                .trace()
                .play_since(0, cb::BLOCK_DESTRUCTION)
                .map(summary)
                .collect();
            run.rec.note(&format!("S3 abort: Bravo's block_destruction so far: {stages:?}"));
            Ok(())
        }
        .await;
        run.outcome("s3", r);

        // ---- S5: Q-drop and pickup ------------------------------------------------------
        let r: Result<()> = async {
            run.rcon("give Alpha minecraft:dirt 5");
            run.settle().await;
            let view = run.a.menu_view()?;
            let slot = find_slot(&view, "dirt").context("dirt not in Alpha's inventory")?;
            let hotbar = i16::try_from(slot).unwrap_or(36) - 36;
            run.begin("s5_drop_one");
            run.a.set_carried_item(hotbar).await?;
            run.a.drop_item(false).await?;
            run.end().await;
            // Thrown items wait 40 ticks before anyone may pick them up.
            run.a.pump_for(Duration::from_millis(2200)).await?;
            run.begin("s5_pickup_thrown");
            run.rcon(
                "execute as Alpha at @s run tp @s @e[type=minecraft:item,sort=nearest,limit=1]",
            );
            run.end().await;
            run.begin("s5_drop_stack");
            run.a.drop_item(true).await?;
            run.end().await;
            run.rcon("tp Alpha 0.5 -60 0.5 0 0");
            run.rcon("kill @e[type=minecraft:item]");
            run.settle().await;
            Ok(())
        }
        .await;
        run.outcome("s5", r);

        // ---- Hashes: clicks on stacks with components ----------------------------------
        run.rcon("clear Alpha");
        run.settle().await;
        let items = [
            ("damage", "minecraft:diamond_sword[minecraft:damage=5]"),
            ("repair_cost", "minecraft:diamond_sword[minecraft:repair_cost=3]"),
            (
                "enchantments",
                "minecraft:diamond_sword[minecraft:enchantments={\"minecraft:sharpness\":3,\"minecraft:unbreaking\":1}]",
            ),
            ("custom_name", "minecraft:stone[minecraft:custom_name=\"Blade\"]"),
            (
                "custom_name_styled",
                "minecraft:stone[minecraft:custom_name={text:\"Red\",color:\"red\",bold:true}]",
            ),
            ("lore", "minecraft:stone[minecraft:lore=[\"one\",\"two\"]]"),
            ("unbreakable", "minecraft:diamond_sword[minecraft:unbreakable={}]"),
            ("max_stack_size", "minecraft:stone[minecraft:max_stack_size=16]"),
            ("rarity", "minecraft:stone[minecraft:rarity=\"epic\"]"),
            ("dyed_color", "minecraft:leather_helmet[minecraft:dyed_color=16711680]"),
            ("custom_data", "minecraft:stone[minecraft:custom_data={a:1b,b:\"x\",c:[1,2]}]"),
            ("removed_food", "minecraft:apple[!minecraft:food]"),
            (
                "enchantment_glint_override",
                "minecraft:stone[minecraft:enchantment_glint_override=true]",
            ),
            // Types of wave W2-E (kept raw by plank-items until then): staged for their wire
            // and hash vectors; the click fails locally when the value cannot be hashed.
            (
                "potion_contents",
                "minecraft:potion[minecraft:potion_contents={potion:\"minecraft:swiftness\"}]",
            ),
            (
                "attribute_modifiers",
                "minecraft:stone[minecraft:attribute_modifiers=[{type:\"minecraft:attack_damage\",amount:2.0,operation:\"add_value\",id:\"plank:test\",slot:\"mainhand\"}]]",
            ),
            (
                "written_book_content",
                "minecraft:written_book[minecraft:written_book_content={title:\"T\",author:\"A\",pages:[\"p\"]}]",
            ),
            (
                "tool",
                "minecraft:stick[minecraft:tool={rules:[],default_mining_speed:2.0,damage_per_block:1}]",
            ),
            (
                "fireworks",
                "minecraft:firework_rocket[minecraft:fireworks={flight_duration:2,explosions:[{shape:\"star\",colors:[16711680]}]}]",
            ),
        ];
        for (label, spec) in items {
            let r: Result<()> = async {
                run.rcon("clear Alpha");
                run.settle().await;
                run.begin(&format!("give_{label}"));
                run.rcon(&format!("give Alpha {spec} 1"));
                run.end().await;
                let view = run.a.menu_view()?;
                let item = spec
                    .split('[')
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches("minecraft:");
                let Some(slot) = find_slot(&view, item) else {
                    run.rec.note(&format!(
                        "hash {label} ({spec}): not readable by plank-items yet, staged only: {:?}",
                        view.skipped.last()
                    ));
                    return Ok(());
                };
                let stack = view.slot(0, slot);
                let mut hashes = Vec::new();
                for (ty, value) in stack.patch().added() {
                    hashes.push(format!(
                        "{} = {value:?} -> {:?}",
                        ty.name(),
                        component_hash(ty, value)
                    ));
                }
                let removed: Vec<_> = stack.patch().removed().map(plank_items::ComponentType::name).collect();
                let slot = i16::try_from(slot)?;
                let step = format!("hash_{label}");
                run.begin(&step);
                let mark = run.a.mark();
                run.a
                    .click(&Click::pickup(0, slot, 0).changed(slot, ItemStack::EMPTY).carrying(stack.clone()))
                    .await?;
                run.a.pump_until_quiet(QUIET, MAX).await?;
                let after_pickup = resynced(&run, mark);
                let mark2 = run.a.mark();
                run.a
                    .click(&Click::pickup(0, slot, 0).changed(slot, stack.clone()).carrying(ItemStack::EMPTY))
                    .await?;
                run.end().await;
                let after_putback = resynced(&run, mark2);
                run.rec.note(&format!(
                    "hash {label} ({spec}): components [{}] removed {removed:?}; resync after \
                     pickup: {after_pickup:?}; after put back: {after_putback:?}",
                    hashes.join("; ")
                ));
                Ok(())
            }
            .await;
            run.outcome(&format!("hash {label}"), r);
        }

        // ---- Inventory clicks: cursor resync, stale state id, grid return, swap ------------
        let r: Result<()> = async {
            run.rcon("clear Alpha");
            run.rcon("give Alpha minecraft:stone 64");
            run.settle().await;
            let view = run.a.menu_view()?;
            let slot = i16::try_from(find_slot(&view, "stone").context("no stone")?)?;
            let stone = view.slot(0, usize::try_from(slot)?);

            // A wrong carried prediction: the server resends the cursor.
            run.begin("click_wrong_carried");
            let mut wrong = stone.clone();
            wrong.set_count(63);
            run.a
                .click(&Click::pickup(0, slot, 0).changed(slot, ItemStack::EMPTY).carrying(wrong))
                .await?;
            run.end().await;

            // Put it back, then a click with a stale state id.
            run.begin("click_put_back");
            run.a
                .click(&Click::pickup(0, slot, 0).changed(slot, stone.clone()).carrying(ItemStack::EMPTY))
                .await?;
            run.end().await;
            run.begin("click_stale_state_id");
            let stale = run.a.menu_view()?.state_id(0) - 1;
            run.a
                .click(
                    &Click::pickup(0, slot, 0)
                        .changed(slot, ItemStack::EMPTY)
                        .carrying(stone.clone())
                        .state_id(stale),
                )
                .await?;
            run.end().await;

            // Carrying the stack now: one into crafting grid slot 1 (right click), the rest back.
            run.begin("click_into_grid");
            let mut one = stone.clone();
            one.set_count(1);
            let mut rest = stone.clone();
            rest.set_count(63);
            run.a
                .click(&Click::pickup(0, 1, 1).changed(1, one).carrying(rest.clone()))
                .await?;
            run.a
                .click(&Click::pickup(0, slot, 0).changed(slot, rest).carrying(ItemStack::EMPTY))
                .await?;
            run.end().await;
            run.begin("close_inventory_returns_grid");
            run.a.close(0).await?;
            run.end().await;

            run.begin("set_carried_item");
            run.a.set_carried_item(slot - 36).await?;
            run.end().await;
            run.begin("swap_hands");
            run.a.swap_hands().await?;
            run.end().await;
            run.begin("swap_hands_back");
            run.a.swap_hands().await?;
            run.end().await;
            Ok(())
        }
        .await;
        run.outcome("clicks", r);

        // ---- S4: containers ----------------------------------------------------------------
        let r: Result<()> = async {
            run.rcon("setblock -2 -60 -2 minecraft:chest");
            run.rcon("item replace block -2 -60 -2 container.4 with minecraft:oak_log 7");
            run.a.set_carried_item(8).await?;
            run.settle().await;
            run.begin("s4_open_chest");
            run.a
                .use_item_on(InteractionHand::MainHand, pos(-2, FLOOR, -2), direction::UP, [0.5, 1.0, 0.5])
                .await?;
            run.end().await;
            run.begin("s4_open_furnace_while_open");
            run.a
                .use_item_on(InteractionHand::MainHand, pos(-3, FLOOR, -1), direction::UP, [0.5, 1.0, 0.5])
                .await?;
            run.end().await;
            let view = run.a.menu_view()?;
            run.rec.note(&format!(
                "S4: open container after the second use: {:?}, state ids {:?}",
                view.open,
                view.menus.iter().map(|(id, m)| (*id, m.state_id)).collect::<Vec<_>>()
            ));
            let open = view.open.unwrap_or(0);
            run.begin("s4_close_furnace");
            run.a.close(open).await?;
            run.end().await;
            run.begin("s4_reopen_chest");
            run.a
                .use_item_on(InteractionHand::MainHand, pos(-2, FLOOR, -2), direction::UP, [0.5, 1.0, 0.5])
                .await?;
            run.end().await;
            run.begin("s4_chest_removed_while_open");
            run.rcon("setblock -2 -60 -2 minecraft:air");
            run.end().await;
            run.rcon("kill @e[type=minecraft:item]");
            run.settle().await;
            Ok(())
        }
        .await;
        run.outcome("s4", r);

        // ---- S7: crafting table, recipe book -------------------------------------------
        let r: Result<()> = async {
            run.rcon("clear Alpha");
            run.rcon("setblock 3 -60 -1 minecraft:crafting_table");
            run.settle().await;
            run.begin("s7_open_crafting_table");
            run.a
                .use_item_on(InteractionHand::MainHand, pos(3, FLOOR, -1), direction::UP, [0.5, 1.0, 0.5])
                .await?;
            run.end().await;
            let container = run.a.menu_view()?.open.context("no crafting menu")?;
            run.begin("s7_recipe_give_stick");
            let mark = run.a.mark();
            run.rcon("recipe give Alpha minecraft:stick");
            run.end().await;
            let added = run.a_since(mark, cb::RECIPE_BOOK_ADD);
            let add: RecipeBookAdd = decode_exact(&added.first().context("no recipe_book_add")?.body)?;
            let display = add.entries.first().context("empty recipe_book_add")?.contents.id.0;
            run.rec.note(&format!("S7: stick display id {display}"));
            run.begin("s7_place_recipe_ghost");
            run.a.place_recipe(container, display, false).await?;
            run.end().await;
            run.rcon("give Alpha minecraft:oak_planks 4");
            run.settle().await;
            run.begin("s7_place_recipe_filled");
            run.a.place_recipe(container, display, false).await?;
            run.end().await;
            run.begin("s7_recipe_take_stick");
            run.rcon("recipe take Alpha minecraft:stick");
            run.end().await;
            run.begin("s7_close_crafting");
            run.a.close(container).await?;
            run.end().await;
            Ok(())
        }
        .await;
        run.outcome("s7", r);

        // ---- Bravo's view of Alpha's equipment --------------------------------------------
        let r: Result<()> = async {
            run.rcon("give Alpha minecraft:diamond_sword[minecraft:damage=7] 1");
            run.settle().await;
            let view = run.a.menu_view()?;
            let slot = find_slot(&view, "diamond_sword").context("no sword")?;
            run.begin("equipment_select_sword");
            run.a.set_carried_item(i16::try_from(slot)? - 36).await?;
            run.end().await;
            Ok(())
        }
        .await;
        run.outcome("equipment", r);

        let log = run.paper.log().unwrap_or_default();
        let tail: Vec<&str> = log.lines().rev().take(60).collect();
        run.rec.note(&format!(
            "Paper log tail:\n{}",
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        ));
        run.rec.finish();
        if run.rec.notes.contains("FAILED") {
            println!("some steps failed; see notes.txt");
        }
        let _ = run.a.disconnect().await;
        let _ = run.b.disconnect().await;
        drop(run.paper);
    });
}
