//! M10 W0b-X1: the entity spikes S1 to S8 of the M10 design (`reference/m10-research/
//! M10-DESIGN.md` §3 W0b): tick order with entities, explosions, item merging, activation
//! range, hopper pickup and contact damage, experience, collisions and falling blocks, and
//! entities across chunk unloads, all on Paper.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m10_entities::/)'
//! ```
//!
//! Every test starts a throwaway flat Paper 26.3 through `plank_testkit::tick_cases` (view and
//! simulation distance 4, no structures, no random ticks, Paper's default configuration), so
//! the game is frozen before anyone joins; it builds and summons with RCON between ticks and
//! steps one tick at a time (`tick step 1`) or in stretches (`tick step n`). Every record is
//! rendered with the entity packets ([`EntityRender::ALL`]), entities labelled by spawn order
//! (`E1`, `E2`, …) and players by name; Alpha's packets are also listed with their arrival time
//! after the record's `ticking_step` (a stepped tick's packets arrive within about 50 ms, later
//! ones come from the frozen ticks after it). Watched entities are read after each record with
//! a `tellraw` `nbt` component (their in-memory NBT).
//!
//! Each test stages `target/fixture-staging/m10/x1/<test>/`: `timeline.txt` (every record and
//! snapshot), `notes.txt` (the measurements the answers quote), `paper.log` and the bodies of
//! the new M10 packets (`<packet>.<test>.<n>.<player>.bin`, the source of the goldens under
//! `tests/fixtures/26.3/m10/x1/`). The answers are in `reference/m10-research/spikes-m10-x1.md`.
//!
//! * [`s1_tick_order`] (S1): a repeater line switching every 2 ticks, falling sand summoned at
//!   12 heights, sand that falls from a placed block, items gliding on ice, an item at Alpha's
//!   feet with a pickup delay; frozen wall time with nothing stepped; a `/tp` of an item and an
//!   `op` (entity event) at the end.
//! * [`s2_explosions`] (S2): TNT primed by a lever with players at 3 and 6 blocks, by fire, by
//!   flint and steel (survival), a 5-TNT chain, TNT in water, TNT between obsidian and bedrock;
//!   items beside a blast.
//! * [`s3_merge`] (S3): item pairs of equal counts, 10 + 20 and 20 + 10, different
//!   components, the infinite pickup delay, an item gliding into a resting one, ages and pickup
//!   delays carried, items dropped into water from 3 and 10 blocks (splash).
//! * [`s4_activation`] (S4): items, an orb, TNT and a falling block 20 and 40 blocks from the
//!   only player, against controls at 10 blocks, before and after the 200-tick immunity.
//! * [`s5_hopper`] (S5): items landing on hoppers with and without a transfer cooldown, an item
//!   in a hopper's bowl under a full block, items in lava, fire and against cactus, netherite in
//!   lava.
//! * [`s6_experience`] (S6): 20 orbs at a survival player, 20 orbs merging away from players,
//!   Mending, an ore dug by the player and one broken by `setblock … destroy`, a furnace result
//!   taken and a furnace broken.
//! * [`s7_movement`] (S7): items gliding on ice, blue ice, soul sand, honey and slime, boxes
//!   exactly touching a wall and 1e-7 away, sand onto a torch, a slab, water and a fence,
//!   concrete powder into water fast and slowly, 50 anvils falling 5 blocks (with the natural
//!   anvil's 2 damage per block: a summoned falling block hurts for 0), a gravel column, an
//!   item dropped into water near Alpha (splash).
//! * [`s8_chunks`] (S8): an item thrown out of the simulated area, a chunk (8, 8) holding an
//!   item, an orb, a primed TNT and a falling block unloaded and loaded again (saved keys,
//!   ticking).

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear research scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_nbt::{Compound, Tag};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{ClickType, InteractionHand};
use plank_testkit::fixtures::staging_dir;
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::blind;
use plank_testkit::paper::ThrowawayPaper;
use plank_testkit::tick_cases::{
    EntityRender, Kind, RenderExtras, StepKind, TickScript, TickServer, TickSetup, entity_text,
    saved_entities,
};
use plank_types::{BlockPos, ChunkPos};

/// The packets whose bodies are staged (at most [`STAGE_PER_PACKET`] per packet and player).
const STAGED: [(i32, &str); 11] = [
    (cb::ENTITY_EVENT, "entity_event"),
    (cb::EXPLODE, "explode"),
    (cb::TELEPORT_ENTITY, "teleport_entity"),
    (cb::ADD_TRANSIENT_BLOCK, "add_transient_block"),
    (cb::ADD_ENTITY, "add_entity"),
    (cb::REMOVE_ENTITIES, "remove_entities"),
    (cb::TAKE_ITEM_ENTITY, "take_item_entity"),
    (cb::SET_ENTITY_MOTION, "set_entity_motion"),
    (cb::SET_ENTITY_DATA, "set_entity_data"),
    (cb::SET_EXPERIENCE, "set_experience"),
    (cb::ENTITY_POSITION_SYNC, "entity_position_sync"),
];

const STAGE_PER_PACKET: usize = 8;

/// Keys shown for watched entities.
const KEYS: [&str; 12] = [
    "Tags",
    "Pos",
    "Motion",
    "OnGround",
    "Age",
    "PickupDelay",
    "Health",
    "Item",
    "fuse",
    "Time",
    "Value",
    "Count",
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn chunk_of(pos: BlockPos) -> ChunkPos {
    ChunkPos::new(pos.x >> 4, pos.z >> 4)
}

/// `setblock x y z <state>`.
fn set(pos: BlockPos, state: &str) -> String {
    format!("setblock {} {} {} minecraft:{state}", pos.x, pos.y, pos.z)
}

/// `fill a b <state>`.
fn fill(a: BlockPos, b: BlockPos, state: &str) -> String {
    format!(
        "fill {} {} {} {} {} {} minecraft:{state}",
        a.x, a.y, a.z, b.x, b.y, b.z
    )
}

/// The NBT of an item entity: `count` × `id`, tags `x1` and `tag`, motion, pickup delay.
fn item_nbt(id: &str, count: u32, tag: &str, motion: [f64; 3], pickup_delay: i32) -> String {
    format!(
        "{{Item:{{id:\"minecraft:{id}\",count:{count}}},Tags:[\"x1\",\"{tag}\"],Motion:[{}d,{}d,{}d],PickupDelay:{pickup_delay}s}}",
        motion[0], motion[1], motion[2]
    )
}

/// The NBT of a falling block of block `name` (default state), tags `x1` and `tag`, plus
/// `extra` (`,Key:value` pairs or empty). 26.3 reads and writes `BlockState` as a block state
/// string (`"minecraft:anvil"`); a compound (`{Name:…}`) is ignored and the block is sand.
fn falling_nbt(name: &str, tag: &str, extra: &str) -> String {
    format!("{{BlockState:\"minecraft:{name}\",Time:1,Tags:[\"x1\",\"{tag}\"]{extra}}}")
}

// =============================================================================================
// Recording
// =============================================================================================

/// A script with the files it stages.
struct Lab<'a> {
    s: TickScript<'a>,
    name: String,
    dir: PathBuf,
    timeline: String,
    notes: String,
    /// Staged bodies per `(packet, player)`.
    staged: BTreeMap<(String, String), usize>,
    /// Entity selectors read after every record, with the keys shown.
    watch: Vec<String>,
    /// Block positions read after every record (block entities), with a label.
    watch_blocks: Vec<(String, BlockPos)>,
    /// Whether Alpha's packets are listed with their arrival times.
    times: bool,
}

impl<'a> Lab<'a> {
    fn new(s: TickScript<'a>, name: &str, dir: PathBuf) -> Self {
        Self {
            s: s.with_entities(EntityRender::ALL)
                .with_extras(RenderExtras::ALL),
            name: name.to_owned(),
            dir,
            timeline: String::new(),
            notes: String::new(),
            staged: BTreeMap::new(),
            watch: Vec::new(),
            watch_blocks: Vec::new(),
            times: true,
        }
    }

    fn line(&mut self, text: &str) {
        let _ = writeln!(self.timeline, "{text}");
    }

    fn note(&mut self, text: &str) {
        let _ = writeln!(self.notes, "{text}");
        let _ = writeln!(self.timeline, "NOTE {text}");
        println!("note: {text}");
    }

    /// A set-up command (settled, not recorded); its answer goes to the timeline.
    async fn cmd(&mut self, command: &str) -> Result<String> {
        let answer = self.s.command(command).await?;
        self.line(&format!("rcon `{command}` -> {}", answer.trim()));
        Ok(answer)
    }

    async fn cmds(&mut self, commands: &[String]) -> Result<()> {
        for command in commands {
            self.cmd(command).await?;
        }
        Ok(())
    }

    /// A recorded command between ticks.
    async fn act(&mut self, label: &str, command: &str) -> Result<String> {
        let answer = self.s.command_step(label, command).await?;
        self.line(&format!("\nrcon `{command}` -> {}", answer.trim()));
        self.write_last().await?;
        Ok(answer)
    }

    /// A recorded summon; returns the label.
    async fn summon(
        &mut self,
        label: &str,
        entity: &str,
        at: [f64; 3],
        nbt: &str,
    ) -> Result<String> {
        let got = self.s.summon(label, entity, at, nbt).await?;
        self.line(&format!(
            "\nsummon {entity} at ({}, {}, {}) {nbt} -> {}",
            at[0],
            at[1],
            at[2],
            got.as_deref().unwrap_or("unseen")
        ));
        self.write_last().await?;
        Ok(got.unwrap_or_else(|| "unseen".to_owned()))
    }

    async fn step(&mut self, label: &str) -> Result<()> {
        self.s.step(label).await?;
        self.write_last().await
    }

    async fn steps(&mut self, label: &str, n: u32) -> Result<()> {
        for i in 1..=n {
            self.step(&format!("{label} {i}/{n}")).await?;
        }
        Ok(())
    }

    /// `tick step n` at once, recorded as one action.
    async fn run(&mut self, label: &str, n: u32) -> Result<()> {
        self.s.run_ticks(label, n).await?;
        self.write_last().await
    }

    /// Frozen wall time with nothing stepped, recorded.
    async fn idle(&mut self, label: &str, duration: Duration) -> Result<()> {
        let marks = self.s.begin();
        self.s.wait(duration).await?;
        self.s.end(label, &marks).await?;
        self.write_last().await
    }

    /// `who` uses its main-hand item on face `face` of `pos` between ticks (recorded).
    async fn use_on(&mut self, label: &str, who: &str, pos: BlockPos, face: u8) -> Result<()> {
        let marks = self.s.begin();
        self.s
            .session(who)?
            .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
            .await?;
        self.s.end(label, &marks).await?;
        self.write_last().await
    }

    /// The entities `selector` matches, one line each.
    async fn snapshot(&mut self, selector: &str) -> Result<Vec<String>> {
        let entities = self.s.entities_nbt(selector).await?;
        Ok(entities.iter().map(|e| entity_text(e, &KEYS)).collect())
    }

    async fn snapshot_full(&mut self, selector: &str) -> Result<Vec<Compound>> {
        self.s.entities_nbt(selector).await
    }

    /// Writes the last record (every player's lines, Alpha's timeline), stages its bodies and
    /// the watched entities.
    async fn write_last(&mut self) -> Result<()> {
        let index = self.s.records().len() - 1;
        let record = self.s.records()[index].clone();
        let tick = match record.kind {
            StepKind::Tick => format!("tick {}", record.index + 1),
            StepKind::Action => format!("between ticks (after {})", record.index),
        };
        self.line(&format!("\n== {} [{tick}]", record.label));
        for player in &record.players {
            if !player.early.is_empty() {
                let text = player.early.join(" | ");
                self.line(&format!("  @{} early: {text}", player.name));
            }
            let text = if player.lines.is_empty() {
                "-".to_owned()
            } else {
                player.lines.join(" | ")
            };
            self.line(&format!("  @{}: {text}", player.name));
        }
        if self.times {
            let first = record.players.first().map(|p| p.name.clone());
            if let Some(first) = first {
                let entries = self.s.timeline(index, &first);
                let mut text = String::new();
                for entry in entries {
                    match entry.line {
                        Some(line) => {
                            let _ = write!(text, "\n    +{}ms {line}", entry.millis);
                        }
                        None => {
                            let _ = write!(text, "\n    +{}ms ({})", entry.millis, entry.name);
                        }
                    }
                }
                if !text.is_empty() {
                    self.line(&format!("  @{first} timeline:{text}"));
                }
            }
        }
        self.stage(index)?;
        for selector in self.watch.clone() {
            let lines = self.snapshot(&selector).await?;
            for line in lines {
                self.line(&format!("  snap {line}"));
            }
        }
        for (label, pos) in self.watch_blocks.clone() {
            let data = self.s.block_data(pos).await?;
            let text = data.map_or_else(|| "-".to_owned(), |c| block_summary(&c));
            self.line(&format!("  block {label}: {text}"));
        }
        Ok(())
    }

    /// Stages the bodies of [`STAGED`] packets of record `index`.
    fn stage(&mut self, index: usize) -> Result<()> {
        let record = self.s.records()[index].clone();
        for step in &record.players {
            let player = self
                .s
                .players()
                .iter()
                .find(|pl| pl.name == step.name)
                .context("player")?;
            let packets = player.session.trace().packets[step.start..step.end].to_vec();
            for packet in packets {
                let Some((_, name)) = STAGED.iter().find(|(id, _)| *id == packet.id) else {
                    continue;
                };
                let key = ((*name).to_owned(), step.name.clone());
                let n = self.staged.entry(key).or_default();
                if *n >= STAGE_PER_PACKET {
                    continue;
                }
                *n += 1;
                let file = format!(
                    "{name}.{}.{}.{}.bin",
                    self.name,
                    *n - 1,
                    step.name.to_lowercase()
                );
                fs::write(self.dir.join(&file), &packet.body)?;
                let _ = writeln!(self.timeline, "  staged {file} (record {:?})", record.label);
            }
        }
        Ok(())
    }
}

/// A block entity as a short line (hopper items and cooldown).
fn block_summary(entity: &Compound) -> String {
    let cooldown = entity
        .get("TransferCooldown")
        .map_or_else(|| "-".to_owned(), |t| format!("{t:?}"));
    let items: Vec<String> = entity
        .list("Items")
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
        .map(|stack| {
            format!(
                "{}:{} {}",
                stack.get("Slot").and_then(Tag::as_i64).unwrap_or(-1),
                stack.get("count").and_then(Tag::as_i64).unwrap_or(1),
                stack
                    .string("id")
                    .unwrap_or("?")
                    .trim_start_matches("minecraft:")
            )
        })
        .collect();
    format!("cd={cooldown} [{}]", items.join(", "))
}

type Body<'l, 'a> = Pin<Box<dyn Future<Output = Result<()>> + 'l>>;

/// Starts a throwaway Paper with `setup`, joins `players`, runs `body` and stages the files
/// (also when the body fails), then fails the test on the body's error.
fn spike<F>(name: &str, setup: &TickSetup, players: &[&str], body: F)
where
    F: for<'l, 'a> FnOnce(&'l mut Lab<'a>) -> Body<'l, 'a>,
{
    let dir = staging_dir().join("m10").join("x1").join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    let server = TickServer::start(Kind::Paper, setup).unwrap();
    let (timeline, notes, result) = runtime().block_on(async {
        let script = match TickScript::start(&server, players).await {
            Ok(script) => script,
            Err(e) => return (String::new(), String::new(), Err(e)),
        };
        let mut lab = Lab::new(script, name, dir.clone());
        let result = body(&mut lab).await;
        if let Err(e) = &result {
            lab.note(&format!("FAILED: {e:#}"));
        }
        let Lab {
            s, timeline, notes, ..
        } = lab;
        let _ = s.finish().await;
        (timeline, notes, result)
    });
    fs::write(dir.join("timeline.txt"), &timeline).unwrap();
    fs::write(dir.join("notes.txt"), &notes).unwrap();
    if let Some(Ok(log)) = server.paper().map(ThrowawayPaper::log) {
        fs::write(dir.join("paper.log"), log).unwrap();
    }
    println!("staged in {}", dir.display());
    drop(server);
    result.unwrap();
}

fn setup(operators: &[&str]) -> TickSetup {
    TickSetup::default().with_operators(operators)
}

/// The rendered lines of the last record for `name` that contain `needle`.
fn last_lines(lab: &Lab<'_>, name: &str, needle: &str) -> Vec<String> {
    lab.s.records().last().map_or_else(Vec::new, |r| {
        r.lines(name)
            .iter()
            .filter(|l| l.contains(needle))
            .cloned()
            .collect()
    })
}

/// Every record's tick number and lines for `name` containing `needle`.
fn find_lines(lab: &Lab<'_>, name: &str, needle: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for record in lab.s.records() {
        for line in record.lines(name) {
            if line.contains(needle) {
                out.push((record.label.clone(), line.clone()));
            }
        }
    }
    out
}

// =============================================================================================
// S1: one tick with a landing, a scheduled change, moving items and a pickup
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S1); needs Docker"]
fn s1_tick_order() {
    spike("s1", &setup(&["Alpha"]), &["Alpha", "Bravo"], |lab| {
        Box::pin(s1_body(lab))
    });
}

async fn s1_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        "tp Bravo -3.5 -60 0.5 0 0".to_owned(),
    ])
    .await?;
    // The repeater line (z = 6): input at x = 15, repeaters facing west from 14 down to 2.
    let mut build = Vec::new();
    for x in 2..=14 {
        build.push(set(
            p(x, -60, 6),
            "repeater[facing=west,delay=1,locked=false,powered=false]",
        ));
    }
    // Ice under the gliding items (z = 13 and 14).
    build.push(fill(p(1, -61, 13), p(15, -61, 14), "ice"));
    lab.cmds(&build).await?;

    // Frozen wall time with nothing in it: does anything arrive?
    lab.idle("frozen, empty", Duration::from_secs(2)).await?;

    // Falling sand at 12 heights (z = 9), summoned in one action each.
    for (i, x) in (2..=13).enumerate() {
        let h = f64::from(u32::try_from(i).unwrap() + 1);
        lab.summon(
            &format!("sand h={h}"),
            "falling_block",
            [f64::from(x) + 0.5, -60.0 + h, 9.5],
            &falling_nbt("sand", &format!("sand{x}"), ""),
        )
        .await?;
    }
    // Items gliding east on ice.
    for (z, tag) in [(13, "glide_a"), (14, "glide_b")] {
        lab.summon(
            &format!("item {tag}"),
            "item",
            [1.5, -60.0, f64::from(z) + 0.5],
            &item_nbt("cobblestone", 1, tag, [0.3, 0.0, 0.0], 32767),
        )
        .await?;
    }
    // An item at Alpha's feet with a pickup delay of 10.
    lab.summon(
        "item at Alpha",
        "item",
        [0.5, -60.0, 1.0],
        &item_nbt("stone", 1, "pickup", [0.0, 0.0, 0.0], 10),
    )
    .await?;
    lab.watch = vec!["@e[tag=glide_a]".to_owned(), "@e[tag=pickup]".to_owned()];
    // Sand placed in the air (z = 11): falls from a block after 2 ticks.
    lab.act("sand block placed", &set(p(4, -56, 11), "sand"))
        .await?;
    // The repeater input.
    lab.act(
        "repeater input placed",
        &set(p(15, -60, 6), "redstone_block"),
    )
    .await?;
    lab.steps("s1", 40).await?;
    lab.idle("frozen after 40 steps", Duration::from_secs(3))
        .await?;
    lab.steps("s1 more", 25).await?;

    // A teleport of an item (`teleport_entity`) and an op change (`entity_event` 24..28).
    lab.watch.clear();
    lab.act("tp item", "tp @e[tag=glide_b,limit=1] 3.5 -60 3.5")
        .await?;
    lab.step("after tp").await?;
    lab.act("op Bravo", "op Bravo").await?;
    lab.act("deop Bravo", "deop Bravo").await?;

    // Summary rows.
    for needle in ["transient_block", "take ", "add_entity", "remove ["] {
        for (label, line) in find_lines(lab, "Alpha", needle) {
            lab.note(&format!("{needle:?} in {label:?}: {line}"));
        }
    }
    Ok(())
}

// =============================================================================================
// S2: explosions
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S2); needs Docker"]
fn s2_explosions() {
    spike(
        "s2",
        &setup(&["Alpha"]),
        &["Alpha", "Bravo", "Charlie"],
        |lab| Box::pin(s2_body(lab)),
    );
}

/// Steps until a rendered line of Alpha's contains `needle` (at most `max` steps); returns
/// how many steps ran.
async fn steps_until(lab: &mut Lab<'_>, label: &str, needle: &str, max: u32) -> Result<u32> {
    for i in 1..=max {
        lab.step(&format!("{label} {i}")).await?;
        if lab.s.records().last().is_some_and(|r| {
            r.players
                .iter()
                .any(|p| p.lines.iter().any(|l| l.contains(needle)))
        }) {
            return Ok(i);
        }
    }
    anyhow::bail!("{needle:?} not seen within {max} steps")
}

async fn s2_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "gamemode creative Bravo".to_owned(),
        "gamemode survival Charlie".to_owned(),
        "gamerule mob_griefing true".to_owned(),
        "difficulty normal".to_owned(),
    ])
    .await?;

    // --- a: a lever next to TNT at (20, -60, 0); Alpha 6 blocks west, Bravo 3 blocks east.
    let tnt = p(20, -60, 0);
    lab.cmds(&[
        set(tnt, "tnt"),
        set(p(19, -60, 0), "lever[face=floor,facing=east,powered=false]"),
        "tp Alpha 14.5 -60 0.5 -90 0".to_owned(),
        "tp Bravo 23.5 -60 0.5 90 0".to_owned(),
        "tp Charlie -40.5 -60 0.5 0 0".to_owned(),
    ])
    .await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    // Items beside the blast (pushed).
    for (i, x) in [22.5, 18.5].into_iter().enumerate() {
        lab.summon(
            &format!("item near tnt {i}"),
            "item",
            [x, -60.0, 3.5],
            &item_nbt("dirt", 1, &format!("near{i}"), [0.0, 0.0, 0.0], 32767),
        )
        .await?;
    }
    lab.use_on("a: Alpha flips the lever", "Alpha", p(19, -60, 0), 1)
        .await?;
    for line in last_lines(lab, "Alpha", "") {
        lab.note(&format!("a: lever record: {line}"));
    }
    lab.watch = vec!["@e[type=tnt]".to_owned()];
    lab.steps("a fuse", 3).await?;
    lab.watch.clear();
    lab.run("a fuse 4..74", 71).await?;
    lab.watch = vec![
        "@e[type=tnt]".to_owned(),
        "@e[tag=near0]".to_owned(),
        "@e[tag=near1]".to_owned(),
    ];
    let n = steps_until(lab, "a fuse", "explode", 12).await?;
    lab.note(&format!("a: explode after 74 + {n} ticks"));
    for player in ["Alpha", "Bravo", "Charlie"] {
        for line in last_lines(lab, player, "") {
            lab.note(&format!("a: explosion tick @{player}: {line}"));
        }
    }
    lab.steps("a after", 4).await?;
    lab.watch.clear();

    // --- c: flint and steel by Charlie (survival) on TNT at (-42, -60, 0).
    lab.cmds(&[
        set(p(-42, -60, 0), "tnt"),
        "item replace entity Charlie hotbar.0 with minecraft:flint_and_steel".to_owned(),
    ])
    .await?;
    lab.use_on("c: Charlie lights the TNT", "Charlie", p(-42, -60, 0), 1)
        .await?;
    for line in last_lines(lab, "Charlie", "") {
        lab.note(&format!("c: flint and steel @Charlie: {line}"));
    }
    lab.cmd("tp Charlie -42.5 -60 -40.5 0 0").await?;
    lab.run("c fuse", 76).await?;
    let n = steps_until(lab, "c fuse", "explode", 10).await?;
    lab.note(&format!("c: explode after 76 + {n} ticks"));
    lab.steps("c after", 2).await?;

    // --- d: a chain of 5 TNT at (0..4, -60, -30) primed by a redstone block at (-1, -60, -30).
    let mut chain = Vec::new();
    for x in 0..5 {
        chain.push(set(p(x, -60, -30), "tnt"));
    }
    lab.cmds(&chain).await?;
    lab.cmd("tp Alpha 2.5 -60 -20.5 180 0").await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    lab.act(
        "d: prime the first",
        &set(p(-1, -60, -30), "redstone_block"),
    )
    .await?;
    lab.run("d fuse", 76).await?;
    lab.watch = vec!["@e[type=tnt]".to_owned()];
    let n = steps_until(lab, "d fuse", "explode", 10).await?;
    lab.note(&format!("d: first explode after 76 + {n} ticks"));
    for line in last_lines(lab, "Alpha", "") {
        lab.note(&format!("d: first explosion tick: {line}"));
    }
    // The chained ones: 10..29 ticks.
    for i in 1..=35 {
        lab.step(&format!("d chain {i}")).await?;
    }
    lab.watch.clear();
    for (label, line) in find_lines(lab, "Alpha", "explode at") {
        if label.starts_with("d ") {
            lab.note(&format!("d: {label}: {line}"));
        }
    }

    // --- e: TNT in water (a 5 × 5 × 3 pool at (10..14, -63..-61, -50..-46)).
    lab.cmds(&[
        fill(p(10, -63, -50), p(14, -61, -46), "water"),
        "tp Alpha 12.5 -60 -40.5 180 0".to_owned(),
    ])
    .await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    lab.summon(
        "e: tnt in water",
        "tnt",
        [12.5, -62.0, -47.5],
        "{fuse:4s,Tags:[\"x1\",\"wet\"]}",
    )
    .await?;
    lab.watch = vec!["@e[tag=wet]".to_owned()];
    let n = steps_until(lab, "e fuse", "explode", 8).await?;
    lab.note(&format!("e: explode after {n} ticks"));
    for line in last_lines(lab, "Alpha", "") {
        lab.note(&format!("e: water explosion tick: {line}"));
    }
    lab.watch.clear();
    lab.steps("e after", 2).await?;

    // --- f: TNT between obsidian (x + 2) and bedrock (x - 2) at (30, -60, -50).
    lab.cmds(&[
        fill(p(32, -61, -52), p(32, -58, -48), "obsidian"),
        fill(p(28, -61, -52), p(28, -58, -48), "bedrock"),
        "tp Alpha 30.5 -60 -40.5 180 0".to_owned(),
    ])
    .await?;
    lab.summon(
        "f: tnt by obsidian",
        "tnt",
        [30.5, -60.0, -49.5],
        "{fuse:3s,Tags:[\"x1\",\"walls\"]}",
    )
    .await?;
    let n = steps_until(lab, "f fuse", "explode", 6).await?;
    lab.note(&format!("f: explode after {n} ticks"));
    for line in last_lines(lab, "Alpha", "explode") {
        lab.note(&format!("f: {line}"));
    }
    lab.steps("f after", 2).await?;
    let mut kept = Vec::new();
    for y in -61..=-58 {
        for z in -52..=-48 {
            kept.push(p(32, y, z));
            kept.push(p(28, y, z));
        }
    }
    let states = lab.s.saved_states(&kept).await?;
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for state in states.values() {
        *counts.entry(state.clone()).or_default() += 1;
    }
    lab.note(&format!("f: walls after the blast: {counts:?}"));

    // --- b: fire next to TNT at (-20, -60, 30); waits for the fire to light it.
    lab.cmds(&[
        set(p(-20, -60, 30), "tnt"),
        set(p(-20, -59, 30), "fire"),
        "tp Alpha -20.5 -60 20.5 0 0".to_owned(),
    ])
    .await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    let mut lit = None;
    lab.times = false;
    for round in 1..=30 {
        lab.run(&format!("b: fire round {round} (20 ticks)"), 20)
            .await?;
        if !last_lines(lab, "Alpha", "add_entity").is_empty() {
            lit = Some(round);
            break;
        }
    }
    lab.times = true;
    lab.note(&format!("b: TNT lit by fire in round {lit:?}"));
    for line in last_lines(lab, "Alpha", "") {
        lab.note(&format!("b: lighting record: {line}"));
    }
    if lit.is_some() {
        lab.run("b fuse", 70).await?;
        let n = steps_until(lab, "b fuse", "explode", 15).await;
        lab.note(&format!("b: explode after 70 + {n:?} ticks"));
    }
    Ok(())
}

// =============================================================================================
// S3: item merging
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S3); needs Docker"]
fn s3_merge() {
    spike("s3", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s3_body(lab))
    });
}

async fn s3_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        fill(p(8, -61, 14), p(16, -61, 14), "ice"),
        set(p(14, -61, 10), "water"),
        set(p(14, -62, 10), "water"),
    ])
    .await?;
    let none = [0.0, 0.0, 0.0];
    // a: equal counts, b: 10 then 20, b2: 20 then 10, c: different components.
    let pairs: [(&str, i32, u32, u32); 3] =
        [("eq", 6, 10, 10), ("b", 8, 10, 20), ("b2", 10, 20, 10)];
    for (tag, z, first, second) in pairs {
        let zf = f64::from(z) + 0.5;
        lab.summon(
            &format!("{tag} first"),
            "item",
            [6.5, -60.0, zf],
            &item_nbt("dirt", first, &format!("{tag}1"), none, 6000),
        )
        .await?;
        lab.summon(
            &format!("{tag} second"),
            "item",
            [6.8, -60.0, zf],
            &item_nbt("dirt", second, &format!("{tag}2"), none, 6000),
        )
        .await?;
    }
    lab.summon(
        "c named",
        "item",
        [6.5, -60.0, 12.5],
        "{Item:{id:\"minecraft:dirt\",count:10,components:{\"minecraft:custom_name\":\"x\"}},Tags:[\"x1\",\"c1\"],PickupDelay:6000s}",
    )
    .await?;
    lab.summon(
        "c plain",
        "item",
        [6.8, -60.0, 12.5],
        &item_nbt("dirt", 10, "c2", none, 6000),
    )
    .await?;
    // inf: a pair with the infinite pickup delay (never mergeable).
    lab.summon(
        "inf first",
        "item",
        [3.5, -60.0, 12.5],
        &item_nbt("dirt", 10, "inf1", none, 32767),
    )
    .await?;
    lab.summon(
        "inf second",
        "item",
        [3.8, -60.0, 12.5],
        &item_nbt("dirt", 10, "inf2", none, 32767),
    )
    .await?;
    // e: ages and pickup delays carried (5 + 5 apart from the rest).
    lab.summon(
        "e first",
        "item",
        [3.5, -60.0, 8.5],
        "{Item:{id:\"minecraft:sand\",count:5},Tags:[\"x1\",\"e1\"],Age:100s,PickupDelay:200s}",
    )
    .await?;
    lab.summon(
        "e second",
        "item",
        [3.8, -60.0, 8.5],
        "{Item:{id:\"minecraft:sand\",count:5},Tags:[\"x1\",\"e2\"],Age:500s,PickupDelay:50s}",
    )
    .await?;
    // d: an item gliding on ice into a resting one (z = 14).
    lab.summon(
        "d resting",
        "item",
        [13.5, -60.0, 14.5],
        &item_nbt("gravel", 3, "d1", none, 6000),
    )
    .await?;
    lab.summon(
        "d gliding",
        "item",
        [8.5, -60.0, 14.5],
        &item_nbt("gravel", 3, "d2", [0.3, 0.0, 0.0], 6000),
    )
    .await?;
    // f: an item dropped into water from 3 blocks.
    lab.summon(
        "f falling into water",
        "item",
        [14.5, -57.0, 10.5],
        &item_nbt("oak_log", 1, "f1", none, 6000),
    )
    .await?;
    lab.summon(
        "f2 falling 10 blocks into water",
        "item",
        [14.5, -50.0, 10.5],
        &item_nbt("oak_log", 1, "f2", none, 6000),
    )
    .await?;
    lab.watch = vec!["@e[type=item]".to_owned()];
    lab.steps("s3", 45).await?;
    lab.watch.clear();
    lab.steps("s3 more", 40).await?;
    let all = lab.snapshot("@e[type=item]").await?;
    for line in &all {
        lab.note(&format!("end: {line}"));
    }
    for needle in ["remove [", "sound "] {
        for (label, line) in find_lines(lab, "Alpha", needle) {
            lab.note(&format!("{label}: {line}"));
        }
    }
    Ok(())
}

// =============================================================================================
// S4: activation range
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S4); needs Docker"]
fn s4_activation() {
    spike("s4", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s4_body(lab))
    });
}

async fn s4_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        // Ice strips for gliding items, 10 and 20 blocks away.
        fill(p(10, -61, -10), p(10, -61, 30), "ice"),
        fill(p(20, -61, -10), p(20, -61, 30), "ice"),
    ])
    .await?;
    let none = [0.0, 0.0, 0.0];
    // Young entities (tick count < 200): jumping and gliding items at 10 and 20 blocks.
    for (x, tag) in [(10.5, "near_young"), (20.5, "far_young")] {
        lab.summon(
            &format!("{tag} jump"),
            "item",
            [x, -60.0, 5.5],
            &item_nbt("stone", 1, &format!("{tag}_jump"), [0.0, 0.6, 0.0], 32767),
        )
        .await?;
        lab.summon(
            &format!("{tag} glide"),
            "item",
            [x, -60.0, -9.5],
            &item_nbt("stone", 1, &format!("{tag}_glide"), [0.0, 0.0, 0.5], 32767),
        )
        .await?;
    }
    lab.watch = vec![
        "@e[tag=near_young_jump]".to_owned(),
        "@e[tag=far_young_jump]".to_owned(),
        "@e[tag=far_young_glide]".to_owned(),
    ];
    lab.steps("young", 30).await?;
    lab.watch.clear();

    // Old entities: summoned now, aged past 200 ticks, then kicked.
    for (x, tag) in [(10.5, "near"), (20.5, "far")] {
        lab.summon(
            &format!("{tag} item"),
            "item",
            [x, -60.0, 10.5],
            &item_nbt("stone", 1, &format!("{tag}_item"), none, 32767),
        )
        .await?;
        lab.summon(
            &format!("{tag} orb"),
            "experience_orb",
            [x, -60.0, 14.5],
            &format!("{{Value:1s,Tags:[\"x1\",\"{tag}_orb\"]}}"),
        )
        .await?;
        lab.summon(
            &format!("{tag} glide item"),
            "item",
            [x, -60.0, 18.5],
            &item_nbt("stone", 1, &format!("{tag}_old_glide"), none, 32767),
        )
        .await?;
    }
    lab.times = false;
    lab.run("age 220", 220).await?;
    lab.times = true;
    let kicks: Vec<String> = ["near_item", "far_item", "near_orb", "far_orb"]
        .iter()
        .map(|tag| format!("data merge entity @e[tag={tag},limit=1] {{Motion:[0.0d,0.6d,0.0d]}}"))
        .chain(["near_old_glide", "far_old_glide"].iter().map(|tag| {
            format!("data merge entity @e[tag={tag},limit=1] {{Motion:[0.0d,0.0d,0.5d]}}")
        }))
        .collect();
    for kick in &kicks {
        lab.act(&format!("kick: {kick}"), kick).await?;
    }
    lab.watch = vec![
        "@e[tag=near_item]".to_owned(),
        "@e[tag=far_item]".to_owned(),
        "@e[tag=near_orb]".to_owned(),
        "@e[tag=far_orb]".to_owned(),
        "@e[tag=near_old_glide]".to_owned(),
        "@e[tag=far_old_glide]".to_owned(),
    ];
    lab.steps("old", 40).await?;
    lab.watch.clear();

    // TNT and a falling block 40 blocks away, summoned after the server ran 250 ticks.
    lab.cmd(&fill(p(38, -61, -2), p(42, -61, 2), "obsidian"))
        .await?;
    lab.summon(
        "far tnt",
        "tnt",
        [40.5, -60.0, 0.5],
        "{fuse:20s,Tags:[\"x1\",\"far_tnt\"]}",
    )
    .await?;
    lab.summon(
        "far sand",
        "falling_block",
        [44.5, -40.0, 0.5],
        &falling_nbt("sand", "far_sand", ""),
    )
    .await?;
    lab.watch = vec!["@e[tag=far_tnt]".to_owned(), "@e[tag=far_sand]".to_owned()];
    lab.steps("far", 30).await?;
    lab.watch.clear();
    for needle in ["explode", "transient_block"] {
        for (label, line) in find_lines(lab, "Alpha", needle) {
            lab.note(&format!("{label}: {line}"));
        }
    }
    Ok(())
}

// =============================================================================================
// S5: hoppers, lava, fire, cactus
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S5); needs Docker"]
fn s5_hopper() {
    spike("s5", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s5_body(lab))
    });
}

async fn s5_body(lab: &mut Lab<'_>) -> Result<()> {
    let h1 = p(6, -60, 6);
    let h2 = p(8, -60, 6);
    let h3 = p(10, -60, 6);
    let h4 = p(12, -60, 6);
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        set(h1, "hopper[facing=down,enabled=true]"),
        format!(
            "{}{{TransferCooldown:6}}",
            set(h2, "hopper[facing=down,enabled=true]")
        ),
        set(h3, "hopper[facing=down,enabled=true]"),
        set(p(10, -59, 6), "stone"),
        set(h4, "hopper[facing=down,enabled=true]"),
        set(p(12, -59, 6), "glass"),
        // Lava, fire and cactus (z = 10), netherite in lava (z = 12).
        set(p(6, -60, 10), "lava"),
        set(p(8, -60, 10), "fire"),
        set(p(10, -61, 10), "sand"),
        set(p(10, -60, 10), "cactus"),
        set(p(6, -60, 12), "lava"),
    ])
    .await?;
    let none = [0.0, 0.0, 0.0];
    lab.watch_blocks = vec![
        ("h1".to_owned(), h1),
        ("h2 cooldown 6".to_owned(), h2),
        ("h3 under stone".to_owned(), h3),
        ("h4 under glass".to_owned(), h4),
    ];
    lab.summon(
        "item onto h1",
        "item",
        [6.5, -58.5, 6.5],
        &item_nbt("dirt", 3, "h1", none, 0),
    )
    .await?;
    lab.summon(
        "item onto h2",
        "item",
        [8.5, -58.5, 6.5],
        &item_nbt("dirt", 3, "h2", none, 0),
    )
    .await?;
    lab.summon(
        "item in h3 bowl",
        "item",
        [10.5, -59.3, 6.5],
        &item_nbt("dirt", 3, "h3", none, 0),
    )
    .await?;
    lab.summon(
        "item in h4 bowl",
        "item",
        [12.5, -59.3, 6.5],
        &item_nbt("dirt", 3, "h4", none, 0),
    )
    .await?;
    lab.summon(
        "item in lava",
        "item",
        [6.5, -60.0, 10.5],
        &item_nbt("oak_planks", 1, "lava", none, 32767),
    )
    .await?;
    lab.summon(
        "item in fire",
        "item",
        [8.5, -60.0, 10.5],
        &item_nbt("oak_planks", 1, "fire", none, 32767),
    )
    .await?;
    lab.summon(
        "item at cactus",
        "item",
        [11.1, -60.0, 10.5],
        &item_nbt("oak_planks", 1, "cactus", none, 32767),
    )
    .await?;
    lab.summon(
        "netherite in lava",
        "item",
        [6.5, -60.0, 12.5],
        &item_nbt("netherite_ingot", 1, "netherite", none, 32767),
    )
    .await?;
    lab.watch = vec![
        "@e[tag=h1]".to_owned(),
        "@e[tag=h2]".to_owned(),
        "@e[tag=h3]".to_owned(),
        "@e[tag=h4]".to_owned(),
        "@e[tag=lava]".to_owned(),
        "@e[tag=fire]".to_owned(),
        "@e[tag=cactus]".to_owned(),
        "@e[tag=netherite]".to_owned(),
    ];
    lab.steps("s5", 40).await?;
    lab.watch.clear();
    lab.watch_blocks.clear();
    lab.run("s5 run", 100).await?;
    let left = lab.snapshot("@e[type=item]").await?;
    for line in &left {
        lab.note(&format!("after 140 ticks: {line}"));
    }
    for needle in ["remove [", "sound "] {
        for (label, line) in find_lines(lab, "Alpha", needle) {
            lab.note(&format!("{label}: {line}"));
        }
    }
    Ok(())
}

// =============================================================================================
// S6: experience
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S6); needs Docker"]
fn s6_experience() {
    spike("s6", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s6_body(lab))
    });
}

async fn s6_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        "xp set Alpha 0 points".to_owned(),
        "xp set Alpha 0 levels".to_owned(),
    ])
    .await?;
    // a: 20 orbs of 1 at Alpha, summoned between two ticks.
    for i in 0..20 {
        lab.summon(
            &format!("orb {i} at Alpha"),
            "experience_orb",
            [0.5, -60.0, 0.5],
            &format!("{{Value:1s,Tags:[\"x1\",\"a{i}\"]}}"),
        )
        .await?;
    }
    // b: 20 orbs of 3 away from players (merge groups).
    for i in 0..20 {
        lab.summon(
            &format!("orb {i} away"),
            "experience_orb",
            [14.5, -60.0, 14.5],
            &format!("{{Value:3s,Tags:[\"x1\",\"b{i}\"]}}"),
        )
        .await?;
    }
    lab.watch = vec!["@e[type=experience_orb,x=14,y=-60,z=14,distance=..6]".to_owned()];
    lab.steps("a+b", 50).await?;
    lab.watch.clear();
    let left = lab.snapshot("@e[type=experience_orb]").await?;
    for line in &left {
        lab.note(&format!("orbs after 50 ticks: {line}"));
    }
    for (label, line) in find_lines(lab, "Alpha", "set_experience") {
        lab.note(&format!("a: {label}: {line}"));
    }
    lab.cmd("kill @e[type=experience_orb]").await?;

    // c: Mending: a damaged mending pickaxe in the main hand, 5 orbs of 5.
    lab.cmd(
        "item replace entity Alpha weapon.mainhand with minecraft:diamond_pickaxe[damage=100,enchantments={\"minecraft:mending\":1}]",
    )
    .await?;
    for i in 0..5 {
        lab.summon(
            &format!("mending orb {i}"),
            "experience_orb",
            [0.5, -60.0, 0.5],
            &format!("{{Value:5s,Tags:[\"x1\",\"m{i}\"]}}"),
        )
        .await?;
    }
    lab.steps("mending", 15).await?;
    lab.cmd("kill @e[type=experience_orb]").await?;

    // d: an ore dug by Alpha (diamond ore, 3..7), then one broken by `setblock … destroy`.
    lab.cmds(&[
        "item replace entity Alpha weapon.mainhand with minecraft:diamond_pickaxe".to_owned(),
        set(p(2, -60, 0), "diamond_ore"),
        set(p(6, -60, 6), "diamond_ore"),
        "tp Alpha 0.5 -60 0.5 -90 30".to_owned(),
    ])
    .await?;
    let marks = lab.s.begin();
    lab.s
        .session("Alpha")?
        .dig_for(p(2, -60, 0), 4, Duration::from_millis(1500))
        .await?;
    lab.s.end("d: Alpha digs diamond ore", &marks).await?;
    lab.write_last().await?;
    lab.steps("d after dig", 10).await?;
    lab.act(
        "d: setblock destroy diamond ore",
        "setblock 6 -60 6 minecraft:air destroy",
    )
    .await?;
    let orbs = lab.snapshot("@e[type=experience_orb]").await?;
    for line in &orbs {
        lab.note(&format!("d: orbs after setblock destroy: {line}"));
    }
    lab.steps("d after destroy", 5).await?;
    lab.cmd("kill @e[type=experience_orb]").await?;
    lab.cmd("kill @e[type=item]").await?;

    // e: a furnace result taken (3 iron ingots, 0.7 each) and a furnace broken (10 ingots).
    let f1 = p(-3, -60, 0);
    let f2 = p(-6, -60, 6);
    lab.cmds(&[
        format!(
            "{}{{Items:[{{Slot:2b,id:\"minecraft:iron_ingot\",count:3}}],RecipesUsed:{{\"minecraft:iron_ingot_from_smelting_raw_iron\":3}}}}",
            set(f1, "furnace[facing=east]")
        ),
        format!(
            "{}{{RecipesUsed:{{\"minecraft:iron_ingot_from_smelting_raw_iron\":10}}}}",
            set(f2, "furnace[facing=east]")
        ),
        "tp Alpha -1.5 -60 0.5 90 0".to_owned(),
        "xp set Alpha 0 points".to_owned(),
    ])
    .await?;
    let window = lab.s.open_menu("e: open furnace", "Alpha", f1).await?;
    lab.write_last().await?;
    lab.s
        .click_step_handled(
            "e: take the result",
            "Alpha",
            &blind(window, 2, 0, ClickType::QuickMove),
        )
        .await?;
    lab.write_last().await?;
    let orbs = lab.snapshot("@e[type=experience_orb]").await?;
    for line in &orbs {
        lab.note(&format!("e: orbs after taking 3 ingots: {line}"));
    }
    lab.steps("e after take", 10).await?;
    lab.act(
        "e: break furnace",
        "setblock -6 -60 6 minecraft:air destroy",
    )
    .await?;
    let orbs = lab.snapshot("@e[type=experience_orb]").await?;
    for line in &orbs {
        lab.note(&format!("e: orbs after breaking a furnace with 10: {line}"));
    }
    for needle in ["add_entity", "set_experience", "take "] {
        for (label, line) in find_lines(lab, "Alpha", needle) {
            if label.starts_with('d') || label.starts_with('e') {
                lab.note(&format!("{label}: {line}"));
            }
        }
    }
    Ok(())
}

// =============================================================================================
// S7: collisions, block movement and falling blocks
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S7); needs Docker"]
fn s7_movement() {
    spike("s7", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s7_body(lab))
    });
}

async fn s7_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
    ])
    .await?;
    // a: strips (x 2..16) of five blocks; items start at x = 2.5 with 0.3 east.
    let strips = [
        (4, "ice", -60.0),
        (6, "blue_ice", -60.0),
        (8, "soul_sand", -60.125),
        (10, "honey_block", -60.0625),
        (12, "slime_block", -60.0),
    ];
    let mut build = Vec::new();
    for (z, block, _) in strips {
        build.push(fill(p(2, -61, z), p(16, -61, z), block));
    }
    // b: a stone wall at x = 16 (z 18..22) and items touching it.
    build.push(fill(p(16, -60, 18), p(16, -59, 22), "stone"));
    // c: a torch, a bottom slab, water in a hole and a fence (z = -6).
    build.push(set(p(2, -60, -6), "torch"));
    build.push(set(p(4, -60, -6), "stone_slab[type=bottom]"));
    build.push(set(p(6, -61, -6), "water"));
    build.push(set(p(8, -60, -6), "oak_fence"));
    // d: two pools 3 deep (x 10..12 and 14..16, z -8..-6).
    build.push(fill(p(10, -63, -8), p(12, -61, -6), "water"));
    build.push(fill(p(14, -63, -8), p(16, -61, -6), "water"));
    lab.cmds(&build).await?;
    for (z, block, y) in strips {
        lab.summon(
            &format!("a: item on {block}"),
            "item",
            [2.5, y, f64::from(z) + 0.5],
            &item_nbt("stone", 1, block, [0.3, 0.0, 0.0], 32767),
        )
        .await?;
    }
    // b: the item box is 0.25 wide: x = 15.875 touches the wall exactly.
    let touching: [(&str, f64, i32); 3] = [
        ("touch", 15.875, 18),
        ("gap", 15.875 - 1e-7, 20),
        ("overlap", 15.875 + 1e-7, 22),
    ];
    for (tag, x, z) in touching {
        lab.summon(
            &format!("b: item {tag}"),
            "item",
            [x, -60.0, f64::from(z) + 0.5],
            &item_nbt("stone", 1, tag, [0.1, 0.0, 0.0], 32767),
        )
        .await?;
    }
    lab.watch = strips
        .iter()
        .map(|(_, block, _)| format!("@e[tag={block}]"))
        .chain(touching.iter().map(|(tag, _, _)| format!("@e[tag={tag}]")))
        .collect();
    lab.steps("a+b", 40).await?;
    lab.watch.clear();

    // g: an item dropped 6 blocks into water 4 blocks from Alpha (the splash sound).
    lab.cmds(&[set(p(3, -61, -3), "water"), set(p(3, -62, -3), "water")])
        .await?;
    lab.summon(
        "g: item into water",
        "item",
        [3.5, -55.0, -2.5],
        &item_nbt("oak_log", 1, "splash", [0.0, 0.0, 0.0], 6000),
    )
    .await?;
    // c: sand onto the torch, the slab, the water and the fence.
    for (x, tag) in [(2, "torch"), (4, "slab"), (6, "water"), (8, "fence")] {
        lab.summon(
            &format!("c: sand onto {tag}"),
            "falling_block",
            [f64::from(x) + 0.5, -56.0, -5.5],
            &falling_nbt("sand", &format!("onto_{tag}"), ""),
        )
        .await?;
    }
    // d: concrete powder into the pools, fast and slowly.
    lab.summon(
        "d: fast powder",
        "falling_block",
        [11.5, -50.0, -6.5],
        &falling_nbt("white_concrete_powder", "fast", ",Motion:[0.0d,-2.0d,0.0d]"),
    )
    .await?;
    lab.summon(
        "d: slow powder",
        "falling_block",
        [15.5, -56.0, -6.5],
        &falling_nbt("white_concrete_powder", "slow", ""),
    )
    .await?;
    lab.watch = vec![
        "@e[tag=onto_torch]".to_owned(),
        "@e[tag=onto_slab]".to_owned(),
        "@e[tag=onto_water]".to_owned(),
        "@e[tag=onto_fence]".to_owned(),
        "@e[tag=fast]".to_owned(),
        "@e[tag=slow]".to_owned(),
    ];
    lab.steps("c+d", 25).await?;
    lab.watch.clear();
    let mut places = Vec::new();
    for x in [2, 4, 6, 8] {
        for y in -62..=-59 {
            places.push(p(x, y, -6));
        }
    }
    for x in [11, 15] {
        for y in -63..=-58 {
            places.push(p(x, y, -7));
        }
    }
    let states = lab.s.saved_states(&places).await?;
    for pos in &places {
        let state = states.get(pos).cloned().unwrap_or_default();
        lab.note(&format!("c/d: ({}, {}, {}) = {state}", pos.x, pos.y, pos.z));
    }
    for (label, line) in find_lines(lab, "Alpha", "sound ") {
        if label.starts_with("c+d") {
            lab.note(&format!("g: {label}: {line}"));
        }
    }
    let items = lab.snapshot("@e[type=item]").await?;
    for line in items.iter().filter(|l| !l.contains("\"x1\"")) {
        lab.note(&format!("c: dropped item: {line}"));
    }

    // f: a gravel column of 5 at (-3, -59..-55, 6) over air.
    lab.act(
        "f: gravel column",
        &fill(p(-3, -59, 6), p(-3, -55, 6), "gravel"),
    )
    .await?;
    lab.steps("f", 25).await?;
    for (label, line) in find_lines(lab, "Alpha", "add_entity") {
        if label.starts_with('f') {
            lab.note(&format!("f: {label}: {line}"));
        }
    }
    for (label, line) in find_lines(lab, "Alpha", "transient_block") {
        if label.starts_with('f') {
            lab.note(&format!("f: {label}: {line}"));
        }
    }

    // e: 50 anvils falling 5 blocks (x -14..-5, z -14..-10).
    lab.times = false;
    let mut anvils = Vec::new();
    for i in 0..50 {
        let x = -14 + i % 10;
        let z = -14 + i / 10;
        anvils.push(p(x, -60, z));
        lab.cmd(&format!(
            "summon minecraft:falling_block {} -55.0 {} {}",
            f64::from(x) + 0.5,
            f64::from(z) + 0.5,
            falling_nbt(
                "anvil",
                "anvil",
                ",HurtEntities:1b,FallHurtAmount:2.0f,FallHurtMax:40",
            )
        ))
        .await?;
    }
    lab.steps("e anvils", 25).await?;
    lab.times = true;
    let states = lab.s.saved_states(&anvils).await?;
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for state in states.values() {
        let name = state.split('[').next().unwrap_or_default().to_owned();
        *counts.entry(name).or_default() += 1;
    }
    lab.note(&format!("e: 50 anvils after a 5-block fall: {counts:?}"));
    let events: Vec<(String, String)> = find_lines(lab, "Alpha", "level_event")
        .into_iter()
        .filter(|(label, _)| label.starts_with("e anvils"))
        .collect();
    let mut kinds: BTreeMap<String, u32> = BTreeMap::new();
    for (_, line) in &events {
        let kind = line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        *kinds.entry(kind).or_default() += 1;
    }
    lab.note(&format!("e: level events in the anvil ticks: {kinds:?}"));
    Ok(())
}

// =============================================================================================
// S8: entities and chunks
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S8); needs Docker"]
fn s8_chunks() {
    spike("s8", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s8_body(lab))
    });
}

/// Writes the saved entities of `chunks` as notes.
async fn saved_entity_notes(lab: &mut Lab<'_>, what: &str, chunks: &[ChunkPos]) -> Result<()> {
    lab.s.save().await?;
    let records = lab.s.server().entity_records(chunks)?;
    if records.is_empty() {
        lab.note(&format!("{what}: no saved entity chunk among {chunks:?}"));
    }
    for (pos, record) in &records {
        let entities = saved_entities(record);
        lab.note(&format!(
            "{what}: entity chunk ({}, {}): {} entities, root keys {:?}",
            pos.x,
            pos.z,
            entities.len(),
            record
                .nbt()
                .map(|c| c.iter().map(|(k, _)| k.to_owned()).collect::<Vec<_>>())
        ));
        for entity in entities {
            let keys: Vec<&str> = entity.iter().map(|(k, _)| k).collect();
            lab.note(&format!("  keys in order: {keys:?}"));
            lab.note(&format!("  {}", entity_text(entity, &[])));
        }
    }
    Ok(())
}

async fn s8_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
    ])
    .await?;
    // a: an item thrown east from x = 60.5 at 3 blocks per tick, 10 blocks up.
    lab.summon(
        "a: thrown item",
        "item",
        [60.5, -50.0, 0.5],
        &item_nbt("diamond", 1, "thrown", [3.0, 0.0, 0.0], 32767),
    )
    .await?;
    lab.watch = vec!["@e[tag=thrown]".to_owned()];
    lab.steps("a", 30).await?;
    lab.watch.clear();
    let chunks: Vec<ChunkPos> = (3..=12).map(|x| ChunkPos::new(x, 0)).collect();
    saved_entity_notes(lab, "a: after 30 ticks", &chunks).await?;
    let seen = lab.snapshot("@e[tag=thrown]").await?;
    lab.note(&format!("a: the thrown item as selectors see it: {seen:?}"));
    // Alpha walks over (teleports) to the item's area and back.
    lab.cmd("tp Alpha 120.5 -60 0.5 0 0").await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    let seen = lab.snapshot("@e[tag=thrown]").await?;
    lab.note(&format!("a: with Alpha at x = 120: {seen:?}"));
    lab.watch = vec!["@e[tag=thrown]".to_owned()];
    lab.steps("a near", 10).await?;
    lab.watch.clear();
    lab.cmd("tp Alpha 0.5 -60 0.5 0 0").await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;

    // b: chunk (8, 8), away from the spawn chunks, holds an item, an orb, a primed TNT and a falling block without
    // gravity; it unloads and loads again.
    let base = [136.5, -60.0, 136.5];
    lab.cmd("tp Alpha 124.5 -60 124.5 0 0").await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    lab.cmd(&fill(p(128, -61, 128), p(143, -61, 143), "obsidian"))
        .await?;
    lab.summon(
        "b: item",
        "item",
        base,
        &item_nbt("emerald", 2, "kept_item", [0.0, 0.0, 0.0], 32767),
    )
    .await?;
    lab.summon(
        "b: orb",
        "experience_orb",
        [base[0] + 2.0, base[1], base[2]],
        "{Value:7s,Tags:[\"x1\",\"kept_orb\"]}",
    )
    .await?;
    lab.summon(
        "b: tnt",
        "tnt",
        [base[0] + 4.0, base[1], base[2]],
        "{fuse:200s,Tags:[\"x1\",\"kept_tnt\"]}",
    )
    .await?;
    lab.summon(
        "b: falling block",
        "falling_block",
        [base[0] + 6.0, base[1] + 3.0, base[2]],
        &falling_nbt("red_sand", "kept_sand", ",NoGravity:1b"),
    )
    .await?;
    lab.watch = vec!["@e[tag=x1,x=128,y=-64,z=128,dx=16,dy=20,dz=16]".to_owned()];
    lab.steps("b before", 5).await?;
    lab.watch.clear();
    let before = lab
        .snapshot_full("@e[tag=x1,x=128,y=-64,z=128,dx=16,dy=20,dz=16]")
        .await?;
    for entity in &before {
        let keys: Vec<&str> = entity.iter().map(|(k, _)| k).collect();
        lab.note(&format!("b: in memory before the unload, keys {keys:?}"));
    }
    let chunk = chunk_of(p(136, -60, 136));
    lab.cmd("tp Alpha 2000.5 -60 2000.5 0 0").await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    lab.idle("b: Alpha far away", Duration::from_secs(20))
        .await?;
    let seen = lab
        .snapshot("@e[tag=x1,x=128,y=-64,z=128,dx=16,dy=20,dz=16]")
        .await?;
    lab.note(&format!(
        "b: selectors after 20 s frozen with Alpha away: {seen:?}"
    ));
    // Frozen, the chunk stayed loaded: let the server run 30 s (600 ticks) unfrozen.
    lab.cmd("tick unfreeze").await?;
    lab.idle("b: Alpha far away, unfrozen", Duration::from_secs(30))
        .await?;
    lab.cmd("tick freeze").await?;
    let seen = lab
        .snapshot("@e[tag=x1,x=128,y=-64,z=128,dx=16,dy=20,dz=16]")
        .await?;
    lab.note(&format!(
        "b: selectors after 30 s unfrozen with Alpha away: {seen:?}"
    ));
    saved_entity_notes(lab, "b: unloaded", &[chunk]).await?;
    lab.cmd("tp Alpha 124.5 -60 124.5 0 0").await?;
    lab.s.settle_chunks(Duration::from_secs(2)).await?;
    let after = lab
        .snapshot_full("@e[tag=x1,x=128,y=-64,z=128,dx=16,dy=20,dz=16]")
        .await?;
    for entity in &after {
        lab.note(&format!(
            "b: in memory after the reload: {}",
            entity_text(entity, &[])
        ));
    }
    lab.watch = vec!["@e[tag=x1,x=128,y=-64,z=128,dx=16,dy=20,dz=16]".to_owned()];
    lab.steps("b after reload", 5).await?;
    Ok(())
}
