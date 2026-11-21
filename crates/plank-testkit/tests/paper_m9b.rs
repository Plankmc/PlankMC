//! M9b W0-X1: the block-entity spikes S1, S1b, S2, S3 and S4 of the M9b design
//! (`reference/m9-research/M9B-DESIGN.md` §3 W0-X): hoppers, the ticker order at load, furnaces,
//! smokers and blast furnaces, campfires and brewing stands on Paper.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m9b::/)'
//! ```
//!
//! Every test starts a throwaway flat Paper 26.3 through `plank_testkit::tick_cases` (view and
//! simulation distance 4, no structures, no random ticks, operators at level 4), so the game is
//! frozen before anyone joins; it builds with RCON between ticks and steps the game one tick at
//! a time (`tick step 1`) or in stretches (`tick step n`, [`TickScript::run_ticks`]). After every
//! record the scene's block entities are read with `data get block` (their in-memory NBT, with
//! numeric types). Each test stages `target/fixture-staging/m9b/<test>/`: `timeline.txt` (every
//! record: the rendered packets per player, menus and item spawns included, Alpha's
//! `neighbor_updates`, then the block entities that changed), `notes.txt` (saved NBT, per block
//! entity histories, the measurements the answers quote) and `paper.log`. The answers are in
//! `reference/m9-research/spikes-m9b-x1.md`.
//!
//! * [`s1_hoppers`] (S1): two chests-hopper-hopper-chest chains (the downstream hopper placed
//!   after, then before, the upstream one), hoppers facing a chest full of other items and one
//!   whose slots each hold a different single item, a full hopper under a chest, a failed pull
//!   with a comparator beside the source chest (Alpha's `neighbor_updates`), hoppers into a
//!   furnace from above and the side and out of its bottom (result, coal, an empty bucket, a lava
//!   bucket's remainder), a side hopper offering cobblestone, a dropper into an empty hopper;
//!   `save-all flush` mid-chain.
//! * [`s1b_ticker_order`] (S1b): three groups of four hoppers around a missing chest in one chunk;
//!   the server restarts; the chests are placed frozen and one step shows, per group, which hopper
//!   ticked first (the chest's slot order). A fourth group before the restart is the control.
//! * [`s2_furnaces`] (S2): a furnace, a smoker and a blast furnace with their menus open
//!   (`container_set_data`), a comparator and the `neighbor_updates` of the furnace, fuel running
//!   out mid-cook, the input taken while lit, a lava bucket, a wet sponge with a bucket, a furnace
//!   filled by `setblock` NBT, saved NBT at placement, mid-burn and after, and the dirty rule (is
//!   a chunk whose only change is a furnace's timers saved again?).
//! * [`s3_campfire`] (S3): food by use on a campfire and a soul campfire, the drops (item spawn
//!   position and motion), extinguishing and relighting, saved NBT.
//! * [`s4_brewing`] (S4): three water bottles, nether wart and blaze powder with the menu open,
//!   the brew, saved NBT.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear research scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play::{InteractionHand, debug_subscription};
use plank_testkit::blocks_cases::canon;
use plank_testkit::fixtures::staging_dir;
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::ThrowawayPaper;
use plank_testkit::tick_cases::{
    Kind, RenderExtras, StepKind, StepRecord, TickScript, TickServer, TickSetup, block_entity_text,
    saved_block_entities, saved_block_entity,
};
use plank_testkit::world_scan::ChunkRecord;
use plank_types::{BlockPos, ChunkPos};

const NEIGHBOR_UPDATES: i32 = debug_subscription::NEIGHBOR_UPDATES;

/// Lines of a `tick step n` record written to the timeline (first and last each).
const RUN_LINES: usize = 12;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn xyz(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

fn chunk_of(pos: BlockPos) -> ChunkPos {
    ChunkPos::new(pos.x >> 4, pos.z >> 4)
}

/// `{Slot:<s>b,id:"minecraft:<id>",count:<n>}` for container NBT.
fn item(slot: u8, id: &str, count: u32) -> String {
    format!("{{Slot:{slot}b,id:\"minecraft:{id}\",count:{count}}}")
}

/// `{Items:[...]}`.
fn items(entries: &[String]) -> String {
    format!("{{Items:[{}]}}", entries.join(","))
}

/// The setup of every test: the harness defaults with these operators.
fn setup(operators: &[&str]) -> TickSetup {
    TickSetup::default().with_operators(operators)
}

// =============================================================================================
// Recording
// =============================================================================================

/// The staged files of one test.
struct Recorder {
    dir: PathBuf,
    timeline: String,
    notes: String,
}

impl Recorder {
    fn new(name: &str) -> Self {
        let dir = staging_dir().join("m9b").join(name);
        if dir.exists() {
            fs::remove_dir_all(&dir).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        Self {
            dir,
            timeline: String::new(),
            notes: String::new(),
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

    /// Writes the files (and Paper's log) and fails the test on `result`'s error.
    fn finish(mut self, server: &TickServer, result: Result<()>) {
        if let Err(e) = &result {
            self.note(&format!("FAILED: {e:#}"));
        }
        fs::write(self.dir.join("timeline.txt"), &self.timeline).unwrap();
        fs::write(self.dir.join("notes.txt"), &self.notes).unwrap();
        if let Some(Ok(log)) = server.paper().map(ThrowawayPaper::log) {
            fs::write(self.dir.join("paper.log"), log).unwrap();
        }
        println!("staged in {}", self.dir.display());
        result.unwrap();
    }
}

/// How a probed block entity is summarised after each record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Probe {
    Hopper,
    Chest,
    Furnace,
    Brewing,
    Campfire,
    Comparator,
}

/// An `Items` list as `[slot:count id {components}, ...]`.
fn items_text(entity: &Compound) -> String {
    let Some(list) = entity.list("Items") else {
        return "[]".to_owned();
    };
    let parts: Vec<String> = list
        .iter()
        .filter_map(Tag::as_compound)
        .map(|stack| {
            let slot = stack.get("Slot").and_then(Tag::as_i64).unwrap_or(-1);
            let count = stack.get("count").and_then(Tag::as_i64).unwrap_or(1);
            let id = stack
                .string("id")
                .unwrap_or("?")
                .trim_start_matches("minecraft:");
            let components = stack
                .compound("components")
                .filter(|c| !c.is_empty())
                .map_or_default(|c| format!(" {}", canon(&Tag::Compound(c.clone()))))
                .replace("minecraft:", "");
            format!("{slot}:{count} {id}{components}")
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

/// A key's value as canonical SNBT (with its type suffix), `-` when missing.
fn value(entity: &Compound, key: &str) -> String {
    entity.get(key).map_or_else(|| "-".to_owned(), canon)
}

fn summary(kind: Probe, entity: &Compound) -> String {
    match kind {
        Probe::Hopper => format!(
            "cd={} {}",
            value(entity, "TransferCooldown"),
            items_text(entity)
        ),
        Probe::Chest => items_text(entity),
        Probe::Furnace => format!(
            "cook={}/{} lit={}/{} speed={} {}",
            value(entity, "cooking_time_spent"),
            value(entity, "cooking_total_time"),
            value(entity, "lit_time_remaining"),
            value(entity, "lit_total_time"),
            value(entity, "speed_multiplier"),
            items_text(entity)
        ),
        Probe::Brewing => format!(
            "brew={} fuel={} {}",
            value(entity, "BrewTime"),
            value(entity, "Fuel"),
            items_text(entity)
        ),
        Probe::Campfire => format!(
            "times={} totals={} stop={} {}",
            value(entity, "CookingTimes"),
            value(entity, "CookingTotalTimes"),
            value(entity, "Paper.StopCooking"),
            items_text(entity)
        ),
        Probe::Comparator => format!("out={}", value(entity, "OutputSignal")),
    }
}

/// A script with its recorder, the probed block entities and their histories.
struct Lab<'a, 'r> {
    script: TickScript<'a>,
    rec: &'r mut Recorder,
    probes: Vec<(String, BlockPos, Probe)>,
    /// The game time of tick 0 (set by [`Lab::start_clock`]).
    base: i64,
    /// Per probe, its summaries when they changed: `(tick, summary)`.
    history: BTreeMap<String, Vec<(i64, String)>>,
    /// Per position, the ticks (records) whose `neighbor_updates` reported it (Alpha).
    updates: BTreeMap<String, Vec<String>>,
}

impl<'a, 'r> Lab<'a, 'r> {
    async fn new(server: &'a TickServer, rec: &'r mut Recorder, players: &[&str]) -> Result<Self> {
        let script = TickScript::start(server, players)
            .await?
            .with_extras(RenderExtras::ALL);
        let mut lab = Self {
            script,
            rec,
            probes: Vec::new(),
            base: 0,
            history: BTreeMap::new(),
            updates: BTreeMap::new(),
        };
        lab.start_clock()?;
        Ok(lab)
    }

    fn start_clock(&mut self) -> Result<()> {
        self.base = self.script.game_time()?;
        self.rec
            .line(&format!("clock: tick 0 = game time {}", self.base));
        Ok(())
    }

    fn tick(&mut self) -> Result<i64> {
        Ok(self.script.game_time()? - self.base)
    }

    fn probe(&mut self, label: &str, pos: BlockPos, kind: Probe) {
        self.probes.push((label.to_owned(), pos, kind));
    }

    fn note(&mut self, text: &str) {
        self.rec.note(text);
    }

    /// A set-up command (settled, not recorded); its answer goes to the timeline.
    async fn cmd(&mut self, command: &str) -> Result<String> {
        let answer = self.script.command(command).await?;
        self.rec
            .line(&format!("rcon `{command}` -> {}", answer.trim()));
        Ok(answer)
    }

    async fn cmds(&mut self, commands: &[String]) -> Result<()> {
        for command in commands {
            self.cmd(command).await?;
        }
        Ok(())
    }

    fn last(&self) -> StepRecord {
        self.script.records().last().unwrap().clone()
    }

    /// A recorded command between ticks.
    async fn act(&mut self, label: &str, command: &str) -> Result<StepRecord> {
        let answer = self.script.command_step(label, command).await?;
        self.rec
            .line(&format!("\nrcon `{command}` -> {}", answer.trim()));
        let record = self.last();
        self.write(&record, false).await?;
        Ok(record)
    }

    /// `who` uses its main-hand item on the top face of `pos` between ticks (recorded).
    async fn use_on(&mut self, label: &str, who: &str, pos: BlockPos) -> Result<StepRecord> {
        let marks = self.script.begin();
        self.script
            .session(who)?
            .use_item_on(InteractionHand::MainHand, pos, 1, face_centre(1))
            .await?;
        self.script.end(label, &marks).await?;
        let record = self.last();
        self.write(&record, false).await?;
        Ok(record)
    }

    /// `who` opens the menu of `pos` (recorded); returns the container id.
    async fn open(&mut self, label: &str, who: &str, pos: BlockPos) -> Result<i32> {
        let id = self.script.open_menu(label, who, pos).await?;
        let record = self.last();
        self.write(&record, false).await?;
        Ok(id)
    }

    /// One recorded tick, labelled with its tick number.
    async fn step(&mut self) -> Result<StepRecord> {
        let next = self.tick()? + 1;
        self.script.step(&format!("t={next}")).await?;
        let record = self.last();
        self.write(&record, false).await?;
        Ok(record)
    }

    async fn steps(&mut self, n: u32) -> Result<()> {
        for _ in 0..n {
            self.step().await?;
        }
        Ok(())
    }

    /// Runs ticks at once until tick `to` (recorded as one action, its lines cut).
    async fn run_to(&mut self, to: i64) -> Result<()> {
        let now = self.tick()?;
        let n = u32::try_from(to - now).context("run_to goes backwards")?;
        if n == 0 {
            return Ok(());
        }
        self.script
            .run_ticks(&format!("t={}..={to} (tick step {n})", now + 1), n)
            .await?;
        let record = self.last();
        self.write(&record, true).await
    }

    /// Writes a record and the probes that changed.
    async fn write(&mut self, record: &StepRecord, cut: bool) -> Result<()> {
        let tick = self.tick()?;
        let kind = match record.kind {
            StepKind::Tick => "tick",
            StepKind::Action => "action",
        };
        self.rec
            .line(&format!("\n== {} [{kind}, now t={tick}]", record.label));
        for player in &record.players {
            for line in &player.early {
                self.rec.line(&format!("  {} EARLY {line}", player.name));
            }
            let lines = &player.lines;
            if cut && lines.len() > 2 * RUN_LINES {
                for line in &lines[..RUN_LINES] {
                    self.rec.line(&format!("  {} {line}", player.name));
                }
                self.rec.line(&format!(
                    "  {} ... {} lines ...",
                    player.name,
                    lines.len() - 2 * RUN_LINES
                ));
                for line in &lines[lines.len() - RUN_LINES..] {
                    self.rec.line(&format!("  {} {line}", player.name));
                }
            } else {
                for line in lines {
                    self.rec.line(&format!("  {} {line}", player.name));
                }
            }
            if player.name == "Alpha" {
                let mut seen: BTreeMap<String, usize> = BTreeMap::new();
                for line in lines {
                    if let Some(pos) = line.strip_prefix("neighbor_update ") {
                        *seen.entry(pos.to_owned()).or_default() += 1;
                    }
                }
                for (pos, n) in seen {
                    self.updates
                        .entry(pos)
                        .or_default()
                        .push(format!("{}x{n}", record.label));
                }
            }
        }
        self.snapshot(tick).await
    }

    /// Reads every probe and writes the ones whose summary changed.
    async fn snapshot(&mut self, tick: i64) -> Result<()> {
        let probes = self.probes.clone();
        for (label, pos, kind) in probes {
            let text = match self.script.block_data(pos).await? {
                Some(entity) => summary(kind, &entity),
                None => "<no block entity>".to_owned(),
            };
            let history = self.history.entry(label.clone()).or_default();
            if history.last().is_none_or(|(_, last)| *last != text) {
                history.push((tick, text.clone()));
                self.rec.line(&format!("  > {label} {text}"));
            }
        }
        Ok(())
    }

    /// The full in-memory NBT of `pos` (`data get block`) as a note.
    async fn full(&mut self, label: &str, pos: BlockPos) -> Result<()> {
        let text = match self.script.block_data(pos).await? {
            Some(entity) => block_entity_text(&entity),
            None => "<no block entity>".to_owned(),
        };
        self.note(&format!("data get {label} {}: {text}", xyz(pos)));
        Ok(())
    }

    /// `save-all flush`, then the saved records of `chunks`; notes each chunk's `LastUpdate`
    /// and record timestamp and the saved block entities at `positions`.
    async fn save(
        &mut self,
        label: &str,
        chunks: &[ChunkPos],
        positions: &[(&str, BlockPos)],
    ) -> Result<BTreeMap<ChunkPos, ChunkRecord>> {
        let tick = self.tick()?;
        let answer = self.cmd("save-all flush").await?;
        let records = self.script.server().chunk_records(chunks)?;
        self.note(&format!(
            "\n-- save `{label}` at t={tick} (save-all flush: {})",
            answer.trim()
        ));
        for chunk in chunks {
            let text = match records.get(chunk) {
                None => "<not saved>".to_owned(),
                Some(record) => format!(
                    "LastUpdate {} timestamp {} block entities {}",
                    record
                        .nbt()
                        .and_then(|r| r.get("LastUpdate"))
                        .map_or_else(|| "-".to_owned(), canon),
                    record.timestamp,
                    saved_block_entities(record).len()
                ),
            };
            self.note(&format!("chunk ({}, {}): {text}", chunk.x, chunk.z));
        }
        for (name, pos) in positions {
            let text = if records.contains_key(&chunk_of(*pos)) {
                saved_block_entity(&records, *pos)
                    .map_or_else(|| "<none>".to_owned(), block_entity_text)
            } else {
                "<chunk not saved>".to_owned()
            };
            self.note(&format!("saved {name} {}: {text}", xyz(*pos)));
        }
        Ok(records)
    }

    /// Writes the histories into the notes and lets the players quit.
    async fn finish(self) -> Result<()> {
        let Self {
            script,
            rec,
            history,
            updates,
            ..
        } = self;
        rec.note("\n-- block entity histories (tick: summary, on change)");
        for (label, entries) in &history {
            let text: Vec<String> = entries
                .iter()
                .map(|(tick, summary)| format!("t{tick}: {summary}"))
                .collect();
            rec.note(&format!("{label}: {}", text.join(" | ")));
        }
        rec.note("\n-- neighbor_updates reported to Alpha, per position (record x count)");
        for (pos, records) in &updates {
            rec.note(&format!("{pos}: {}", records.join(", ")));
        }
        script.finish().await?;
        Ok(())
    }
}

// =============================================================================================
// S1: hoppers
// =============================================================================================

/// S1 on one throwaway Paper (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn s1_hoppers() {
    let server = TickServer::start(Kind::Paper, &setup(&["Alpha"])).unwrap();
    let mut rec = Recorder::new("s1_hoppers");
    let result = runtime().block_on(s1(&server, &mut rec));
    rec.finish(&server, result);
}

async fn s1(server: &TickServer, rec: &mut Recorder) -> Result<()> {
    let mut lab = Lab::new(server, rec, &["Alpha"]).await?;
    let cobble64 = items(&[item(0, "cobblestone", 64)]);
    let cobble1 = items(&[item(0, "cobblestone", 1)]);

    // Chain A (z 4): source chest above H1A; H1A → H2A → destination chest; H1A placed first.
    // Chain B (z 6): the same, H2B placed before H1B.
    let (sc_a, h1_a, h2_a, dc_a) = (p(2, -59, 4), p(2, -60, 4), p(3, -60, 4), p(4, -60, 4));
    let (sc_b, h1_b, h2_b, dc_b) = (p(2, -59, 6), p(2, -60, 6), p(3, -60, 6), p(4, -60, 6));
    // H3 (z 8): one cobblestone, facing a chest full of dirt. H3b: facing a chest whose 27 slots
    // each hold one dirt (not full, but nothing fits).
    let (h3, full_chest) = (p(6, -60, 8), p(7, -60, 8));
    let (h3b, single_chest) = (p(10, -60, 8), p(11, -60, 8));
    // H4 (z 12): five full stacks under a chest of cobblestone (comparator CMP4 reads the chest).
    // H5: five different single items (nothing else fits) under a chest of cobblestone
    // (comparator CMP5 reads the chest): a failed pull.
    let (h4, sc4, cmp4) = (p(2, -60, 12), p(2, -59, 12), p(3, -59, 12));
    let (h5, sc5, cmp5) = (p(6, -60, 12), p(6, -59, 12), p(7, -59, 12));
    // Furnaces (z 16): FUR1 fed from above (iron ore) and the side (coal), emptied from below;
    // FUR2 holds coal as fuel only (a side hopper offers cobblestone; a bottom hopper must not
    // take the coal); FUR3 holds an empty bucket as fuel (the bottom hopper takes it); FUR4
    // burns a lava bucket on iron ore (the bucket and the ingot leave through the bottom).
    let (fur1, hf_up, cf_up, hf_side, cf_side, hf_down) = (
        p(2, -60, 16),
        p(2, -59, 16),
        p(2, -58, 16),
        p(1, -60, 16),
        p(1, -59, 16),
        p(2, -61, 16),
    );
    let (fur2, hf2_side, hf2_down) = (p(6, -60, 16), p(5, -60, 16), p(6, -61, 16));
    let (fur3, hf3_down) = (p(10, -60, 16), p(10, -61, 16));
    let (fur4, hf4_down) = (p(14, -60, 16), p(14, -61, 16));
    // Dropper (z 20) facing east into an empty hopper; powered by a redstone block later.
    let (dropper, hd, power) = (p(2, -60, 20), p(3, -60, 20), p(1, -60, 20));

    let dirt64: Vec<String> = (0..27).map(|s| item(s, "dirt", 64)).collect();
    let dirt1: Vec<String> = (0..27).map(|s| item(s, "dirt", 1)).collect();
    let full_stacks: Vec<String> = (0..5).map(|s| item(s, "stone", 64)).collect();
    let singles: Vec<String> = ["dirt", "stone", "sand", "gravel", "granite"]
        .iter()
        .zip(0..)
        .map(|(id, s)| item(s, id, 1))
        .collect();
    let build = vec![
        format!(
            "setblock {} minecraft:chest[facing=south]{cobble64}",
            xyz(sc_a)
        ),
        format!("setblock {} minecraft:chest[facing=south]", xyz(dc_a)),
        format!("setblock {} minecraft:hopper[facing=east]", xyz(h1_a)),
        format!("setblock {} minecraft:hopper[facing=east]", xyz(h2_a)),
        format!(
            "setblock {} minecraft:chest[facing=south]{cobble64}",
            xyz(sc_b)
        ),
        format!("setblock {} minecraft:chest[facing=south]", xyz(dc_b)),
        format!("setblock {} minecraft:hopper[facing=east]", xyz(h2_b)),
        format!("setblock {} minecraft:hopper[facing=east]", xyz(h1_b)),
        format!(
            "setblock {} minecraft:chest[facing=south]{}",
            xyz(full_chest),
            items(&dirt64)
        ),
        format!(
            "setblock {} minecraft:hopper[facing=east]{cobble1}",
            xyz(h3)
        ),
        format!(
            "setblock {} minecraft:chest[facing=south]{}",
            xyz(single_chest),
            items(&dirt1)
        ),
        format!(
            "setblock {} minecraft:hopper[facing=east]{cobble1}",
            xyz(h3b)
        ),
        format!(
            "setblock {} minecraft:chest[facing=south]{cobble64}",
            xyz(sc4)
        ),
        format!("setblock {} minecraft:stone", xyz(p(3, -60, 12))),
        format!(
            "setblock {} minecraft:comparator[facing=west,mode=compare,powered=false]",
            xyz(cmp4)
        ),
        format!(
            "setblock {} minecraft:hopper[facing=down]{}",
            xyz(h4),
            items(&full_stacks)
        ),
        format!(
            "setblock {} minecraft:chest[facing=south]{cobble64}",
            xyz(sc5)
        ),
        format!("setblock {} minecraft:stone", xyz(p(7, -60, 12))),
        format!(
            "setblock {} minecraft:comparator[facing=west,mode=compare,powered=false]",
            xyz(cmp5)
        ),
        format!(
            "setblock {} minecraft:hopper[facing=down]{}",
            xyz(h5),
            items(&singles)
        ),
        format!("setblock {} minecraft:furnace[facing=north]", xyz(fur1)),
        format!(
            "setblock {} minecraft:chest[facing=south]{}",
            xyz(cf_up),
            items(&[item(0, "iron_ore", 3)])
        ),
        format!("setblock {} minecraft:hopper[facing=down]", xyz(hf_up)),
        format!(
            "setblock {} minecraft:chest[facing=south]{}",
            xyz(cf_side),
            items(&[item(0, "coal", 2)])
        ),
        format!("setblock {} minecraft:hopper[facing=east]", xyz(hf_side)),
        format!("setblock {} minecraft:hopper[facing=down]", xyz(hf_down)),
        format!(
            "setblock {} minecraft:furnace[facing=north]{}",
            xyz(fur2),
            items(&[item(1, "coal", 1)])
        ),
        format!(
            "setblock {} minecraft:hopper[facing=east]{cobble1}",
            xyz(hf2_side)
        ),
        format!("setblock {} minecraft:hopper[facing=down]", xyz(hf2_down)),
        format!(
            "setblock {} minecraft:furnace[facing=north]{}",
            xyz(fur3),
            items(&[item(1, "bucket", 1)])
        ),
        format!("setblock {} minecraft:hopper[facing=down]", xyz(hf3_down)),
        format!(
            "setblock {} minecraft:furnace[facing=north]{}",
            xyz(fur4),
            items(&[item(0, "iron_ore", 1), item(1, "lava_bucket", 1)])
        ),
        format!("setblock {} minecraft:hopper[facing=down]", xyz(hf4_down)),
        format!(
            "setblock {} minecraft:dropper[facing=east,triggered=false]{}",
            xyz(dropper),
            items(&[item(0, "cobblestone", 3)])
        ),
        format!("setblock {} minecraft:hopper[facing=down]", xyz(hd)),
    ];
    lab.cmds(&build).await?;
    for (label, pos, kind) in [
        ("SC_A", sc_a, Probe::Chest),
        ("H1A", h1_a, Probe::Hopper),
        ("H2A", h2_a, Probe::Hopper),
        ("DC_A", dc_a, Probe::Chest),
        ("SC_B", sc_b, Probe::Chest),
        ("H1B", h1_b, Probe::Hopper),
        ("H2B", h2_b, Probe::Hopper),
        ("DC_B", dc_b, Probe::Chest),
        ("H3_full_target", h3, Probe::Hopper),
        ("H3b_nothing_fits", h3b, Probe::Hopper),
        ("H4_full", h4, Probe::Hopper),
        ("SC4", sc4, Probe::Chest),
        ("CMP4", cmp4, Probe::Comparator),
        ("H5_failed_pull", h5, Probe::Hopper),
        ("SC5", sc5, Probe::Chest),
        ("CMP5", cmp5, Probe::Comparator),
        ("FUR1", fur1, Probe::Furnace),
        ("HF_UP", hf_up, Probe::Hopper),
        ("HF_SIDE", hf_side, Probe::Hopper),
        ("HF_DOWN", hf_down, Probe::Hopper),
        ("FUR2", fur2, Probe::Furnace),
        ("HF2_SIDE_cobble", hf2_side, Probe::Hopper),
        ("HF2_DOWN", hf2_down, Probe::Hopper),
        ("FUR3", fur3, Probe::Furnace),
        ("HF3_DOWN", hf3_down, Probe::Hopper),
        ("FUR4", fur4, Probe::Furnace),
        ("HF4_DOWN", hf4_down, Probe::Hopper),
        ("DROPPER", dropper, Probe::Chest),
        ("HD", hd, Probe::Hopper),
    ] {
        lab.probe(label, pos, kind);
    }
    lab.script.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    lab.start_clock()?;
    lab.rec.line("\n== built (t=0)");
    lab.snapshot(0).await?;
    for (label, pos) in [("H1A", h1_a), ("FUR1", fur1), ("CMP5", cmp5)] {
        lab.full(label, pos).await?;
    }

    lab.act(
        "dropper powered",
        &format!("setblock {} minecraft:redstone_block", xyz(power)),
    )
    .await?;
    lab.steps(40).await?;
    for (label, pos) in [("H1A", h1_a), ("H2A", h2_a), ("H1B", h1_b), ("H2B", h2_b)] {
        lab.full(label, pos).await?;
    }
    let chunks = [ChunkPos::new(0, 0), ChunkPos::new(0, 1)];
    lab.save(
        "mid-chain",
        &chunks,
        &[
            ("H1A", h1_a),
            ("H2A", h2_a),
            ("H1B", h1_b),
            ("H2B", h2_b),
            ("H3", h3),
            ("H5", h5),
            ("HD", hd),
        ],
    )
    .await?;
    lab.run_to(200).await?;
    lab.steps(30).await?;
    lab.full("FUR1", fur1).await?;
    lab.full("FUR4", fur4).await?;
    lab.finish().await
}

// =============================================================================================
// S1b: ticker order after a restart
// =============================================================================================

/// The positions of a group of four hoppers around a chest at `c`: top (facing down), north
/// (facing south), south (facing north), west (facing east), each with its own log.
fn group(c: BlockPos) -> [(&'static str, BlockPos, &'static str, &'static str); 4] {
    [
        ("T", p(c.x, c.y + 1, c.z), "down", "oak_log"),
        ("N", p(c.x, c.y, c.z - 1), "south", "birch_log"),
        ("S", p(c.x, c.y, c.z + 1), "north", "spruce_log"),
        ("W", p(c.x - 1, c.y, c.z), "east", "jungle_log"),
    ]
}

/// `Vec3i.hashCode` and Java's `HashMap` spread of a block position.
fn spread(pos: BlockPos) -> u32 {
    let h = pos
        .y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x)
        .cast_unsigned();
    h ^ (h >> 16)
}

/// Java's `HashMap` iteration order of keys inserted in `inserted` order into a new map
/// (table 16, doubling past three quarters; no treeified buckets at these sizes).
fn hash_order(inserted: &[BlockPos]) -> Vec<BlockPos> {
    let mut capacity = 16_usize;
    while inserted.len() > capacity / 4 * 3 {
        capacity *= 2;
    }
    let mut order = inserted.to_vec();
    order.sort_by_key(|pos| spread(*pos) as usize & (capacity - 1));
    order
}

/// fastutil's `HashCommon.mix` of a block position's `Vec3i.hashCode`: the hash times the
/// golden-ratio constant `0x9E3779B9`, its high half folded into the low half.
fn mix(pos: BlockPos) -> u32 {
    let h = pos
        .y
        .wrapping_add(pos.z.wrapping_mul(31))
        .wrapping_mul(31)
        .wrapping_add(pos.x)
        .cast_unsigned()
        .wrapping_mul(0x9E37_79B9);
    h ^ (h >> 16)
}

/// The iteration order of a fastutil `Object2ObjectOpenHashMap` (vanilla 26.3's
/// `ChunkAccess.blockEntities`) after putting `inserted` in order into a new map: a table of
/// 32 slots (the default expected size 16 over the load factor 0.75, rounded up to a power of
/// two; these tests stay below its 24-entry fill limit), each key at `mix & 31` or the next
/// free slot (linear probing), iterated from the last slot down to the first.
fn fastutil_order(inserted: &[BlockPos]) -> Vec<BlockPos> {
    const SLOTS: usize = 32;
    assert!(inserted.len() < 24, "the model does not grow the table");
    let mut table: [Option<BlockPos>; SLOTS] = [None; SLOTS];
    for pos in inserted {
        let mut slot = mix(*pos) as usize & (SLOTS - 1);
        while table[slot].is_some() {
            slot = (slot + 1) & (SLOTS - 1);
        }
        table[slot] = Some(*pos);
    }
    table.iter().rev().flatten().copied().collect()
}

/// S1b on one throwaway Paper (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn s1b_ticker_order() {
    let mut server = TickServer::start(Kind::Paper, &setup(&["Alpha"])).unwrap();
    let mut rec = Recorder::new("s1b_ticker_order");
    let result = runtime().block_on(s1b(&mut server, &mut rec));
    rec.finish(&server, result);
}

/// Places a group's hoppers in `order` (indices into [`group`]).
fn group_commands(c: BlockPos, order: [usize; 4]) -> Vec<String> {
    let hoppers = group(c);
    order
        .iter()
        .map(|&i| {
            let (_, pos, facing, log) = hoppers[i];
            format!(
                "setblock {} minecraft:hopper[facing={facing}]{}",
                xyz(pos),
                items(&[item(0, log, 1)])
            )
        })
        .collect()
}

/// The hopper labels of a group in the order of the logs its chest received (slot order).
fn chest_order(chest: Option<&Compound>, c: BlockPos) -> String {
    let Some(chest) = chest else {
        return "<no chest>".to_owned();
    };
    let hoppers = group(c);
    let mut slots: Vec<(i64, String)> = chest
        .list("Items")
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
        .map(|stack| {
            let slot = stack.get("Slot").and_then(Tag::as_i64).unwrap_or(-1);
            let id = stack.string("id").unwrap_or("?");
            let label = hoppers
                .iter()
                .find(|(_, _, _, log)| id.ends_with(log))
                .map_or("?", |(label, ..)| label);
            (slot, label.to_owned())
        })
        .collect();
    slots.sort();
    slots
        .into_iter()
        .map(|(_, label)| label)
        .collect::<Vec<_>>()
        .join(" ")
}

/// A group's labels for these positions.
fn labels(positions: &[BlockPos], groups: &[(&str, BlockPos)]) -> String {
    positions
        .iter()
        .map(|pos| {
            groups
                .iter()
                .find_map(|(name, c)| {
                    group(*c)
                        .iter()
                        .find(|(_, at, ..)| at == pos)
                        .map(|(label, ..)| format!("{name}{label}"))
                })
                .unwrap_or_else(|| xyz(*pos))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

async fn s1b(server: &mut TickServer, rec: &mut Recorder) -> Result<()> {
    // Group G0 (the control) in chunk (-2, 1); G1..G3 in chunk (1, 1).
    let g0 = p(-20, -59, 20);
    let groups = [
        ("G1", p(20, -59, 20)),
        ("G2", p(25, -59, 27)),
        ("G3", p(29, -59, 18)),
    ];
    let orders = [[3, 2, 1, 0], [0, 3, 1, 2], [2, 0, 3, 1]];
    let test_chunk = ChunkPos::new(1, 1);
    let mut placed = Vec::new();
    {
        let mut lab = Lab::new(server, rec, &["Alpha"]).await?;
        lab.cmds(&group_commands(g0, [1, 0, 2, 3])).await?;
        for ((name, c), order) in groups.iter().zip(orders) {
            lab.cmds(&group_commands(*c, order)).await?;
            let hoppers = group(*c);
            for i in order {
                placed.push(hoppers[i].1);
            }
            lab.note(&format!(
                "{name} chest at {} placed: {}",
                xyz(*c),
                order.iter().map(|&i| hoppers[i].0).collect::<String>()
            ));
        }
        lab.note(&format!(
            "placement order in chunk (1, 1): {}",
            labels(&placed, &groups)
        ));
        // The control: the chest of G0 now, one step.
        lab.act(
            "G0 chest (control, before the restart)",
            &format!("setblock {} minecraft:chest[facing=south]", xyz(g0)),
        )
        .await?;
        lab.step().await?;
        let chest = lab.script.block_data(g0).await?;
        lab.note(&format!(
            "control G0 (placed N T S W, same session): chest slot order {}",
            chest_order(chest.as_ref(), g0)
        ));
        lab.finish().await?;
    }
    rec.note("\n== restart (clean stop saves every chunk)");
    server.restart()?;
    let records = server.chunk_records(&[test_chunk])?;
    let saved: Vec<BlockPos> = records.get(&test_chunk).map_or_default(|r| {
        saved_block_entities(r)
            .iter()
            .map(|(pos, _)| *pos)
            .collect()
    });
    rec.note(&format!(
        "saved block_entities order in chunk (1, 1): {}",
        labels(&saved, &groups)
    ));
    rec.note(&format!(
        "Java HashMap order of the saved list (insertion = saved order): {}",
        labels(&hash_order(&saved), &groups)
    ));
    rec.note(&format!(
        "fastutil Object2ObjectOpenHashMap order of the saved list: {}",
        labels(&fastutil_order(&saved), &groups)
    ));
    let detail: Vec<String> = saved
        .iter()
        .map(|pos| {
            format!(
                "{}: spread {:08x} bucket16 {} mix {:08x} slot32 {}",
                labels(&[*pos], &groups),
                spread(*pos),
                spread(*pos) & 15,
                mix(*pos),
                mix(*pos) & 31
            )
        })
        .collect();
    rec.note(&format!("hashes: {}", detail.join("; ")));

    let mut lab = Lab::new(server, rec, &["Alpha"]).await?;
    lab.script
        .settle_chunks(std::time::Duration::from_secs(2))
        .await?;
    for (name, c) in groups {
        let hoppers = group(c);
        let mut data = Vec::new();
        for (label, pos, ..) in hoppers {
            let entity = lab.script.block_data(pos).await?;
            data.push(format!(
                "{label}: {}",
                entity.map_or_else(|| "-".to_owned(), |e| summary(Probe::Hopper, &e))
            ));
        }
        lab.note(&format!("{name} after the restart: {}", data.join("; ")));
    }
    // A comparator east of each chest (on stone) hears every push into it as a neighbour
    // update (the chest's `setChanged`), in execution order: the order across the groups.
    lab.script.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    let comparator = |c: BlockPos| p(c.x + 1, c.y, c.z);
    for (name, c) in groups {
        lab.cmd(&format!(
            "setblock {} minecraft:stone",
            xyz(p(c.x + 1, c.y - 1, c.z))
        ))
        .await?;
        lab.cmd(&format!(
            "setblock {} minecraft:comparator[facing=west,mode=compare,powered=false]",
            xyz(comparator(c))
        ))
        .await?;
        lab.act(
            &format!("{name} chest"),
            &format!("setblock {} minecraft:chest[facing=south]", xyz(c)),
        )
        .await?;
    }
    let record = lab.step().await?;
    let mut observed = Vec::new();
    let mut per_group: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (name, c) in groups {
        let chest = lab.script.block_data(c).await?;
        let order = chest_order(chest.as_ref(), c);
        lab.note(&format!("{name}: chest slot order after one step: {order}"));
        observed.push(format!("{name}: {order}"));
        per_group.insert(name, order.split(' ').rev().map(str::to_owned).collect());
    }
    // The pushes in execution order. Paper marks the receiving chest changed twice per push
    // (vanilla's insertion and Paper's hopper push each call `setChanged`), so a run of equal
    // consecutive events is one push (no group pushes twice in a row in this scene); each push
    // takes its group's next hopper.
    let mut global = Vec::new();
    let mut previous = None;
    for line in record.lines("Alpha") {
        let Some(at) = line.strip_prefix("neighbor_update ") else {
            continue;
        };
        if previous == Some(at) {
            continue;
        }
        previous = Some(at);
        for (name, c) in groups {
            let cmp = comparator(c);
            if at == format!("({}, {}, {})", cmp.x, cmp.y, cmp.z) {
                let next = per_group.get_mut(name).and_then(Vec::pop);
                global.push(format!("{name}{}", next.unwrap_or_else(|| "?".to_owned())));
            }
        }
    }
    lab.note(&format!(
        "observed order across the chunk (comparator events): {}",
        global.join(" ")
    ));
    lab.note(&format!(
        "fastutil model, keys put in saved-list order: {}",
        labels(&fastutil_order(&saved), &groups)
    ));
    lab.note(&format!(
        "fastutil model, keys put in placement order: {}",
        labels(&fastutil_order(&placed), &groups)
    ));
    for (name, c) in groups {
        let in_group = |order: Vec<BlockPos>| -> Vec<BlockPos> {
            order
                .into_iter()
                .filter(|pos| group(c).iter().any(|(_, at, ..)| at == pos))
                .collect()
        };
        lab.note(&format!(
            "{name}: Java HashMap prediction {}; fastutil prediction {}",
            labels(&in_group(hash_order(&saved)), &groups),
            labels(&in_group(fastutil_order(&saved)), &groups)
        ));
        let in_saved: Vec<BlockPos> = saved
            .iter()
            .copied()
            .filter(|pos| group(c).iter().any(|(_, at, ..)| at == pos))
            .collect();
        lab.note(&format!(
            "{name}: saved-list order {}",
            labels(&in_saved, &groups)
        ));
    }
    lab.note(&format!("observed: {}", observed.join("; ")));
    lab.steps(2).await?;
    lab.finish().await
}

// =============================================================================================
// S2: furnaces, smokers, blast furnaces
// =============================================================================================

/// S2 on one throwaway Paper (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn s2_furnaces() {
    let server = TickServer::start(Kind::Paper, &setup(&["Alpha", "Bravo", "Charlie"])).unwrap();
    let mut rec = Recorder::new("s2_furnaces");
    let result = runtime().block_on(s2(&server, &mut rec));
    rec.finish(&server, result);
}

fn replace(pos: BlockPos, slot: u8, item: &str) -> String {
    format!(
        "item replace block {} container.{slot} with minecraft:{item}",
        xyz(pos)
    )
}

async fn s2(server: &TickServer, rec: &mut Recorder) -> Result<()> {
    let mut lab = Lab::new(server, rec, &["Alpha", "Bravo", "Charlie"]).await?;
    // F, S, B with menus (Alpha, Bravo, Charlie); CMP_F reads F.
    let (f, s, b, cmp_f) = (p(2, -60, 0), p(2, -60, 2), p(0, -60, 2), p(3, -60, 0));
    // F2: a stick (100 ticks) on iron ore: fuel runs out mid-cook. F3: the input is taken while
    // lit. F4: a lava bucket. F5: a wet sponge, then a bucket in the fuel slot. F6: filled by
    // setblock NBT (no cooking total).
    let (f2, f3, f4, f5, f6) = (
        p(6, -60, 0),
        p(6, -60, 2),
        p(6, -60, 4),
        p(6, -60, 6),
        p(6, -60, 8),
    );
    // F7 alone in chunk (-2, -2) (the dirty rule); a stone in chunk (-2, 1) is the control.
    let (f7, control) = (p(-24, -60, -24), p(-24, -60, 24));
    let build = vec![
        format!("setblock {} minecraft:furnace[facing=west]", xyz(f)),
        format!("setblock {} minecraft:smoker[facing=west]", xyz(s)),
        format!("setblock {} minecraft:blast_furnace[facing=north]", xyz(b)),
        format!(
            "setblock {} minecraft:comparator[facing=west,mode=compare,powered=false]",
            xyz(cmp_f)
        ),
        format!("setblock {} minecraft:furnace[facing=west]", xyz(f2)),
        format!("setblock {} minecraft:furnace[facing=west]", xyz(f3)),
        format!("setblock {} minecraft:furnace[facing=west]", xyz(f4)),
        format!("setblock {} minecraft:furnace[facing=west]", xyz(f5)),
        format!(
            "setblock {} minecraft:furnace[facing=west]{}",
            xyz(f6),
            items(&[item(0, "iron_ore", 1), item(1, "coal", 1)])
        ),
        format!("setblock {} minecraft:furnace[facing=west]", xyz(f7)),
        format!("setblock {} minecraft:stone", xyz(control)),
    ];
    lab.cmds(&build).await?;
    for (label, pos, kind) in [
        ("F", f, Probe::Furnace),
        ("S", s, Probe::Furnace),
        ("B", b, Probe::Furnace),
        ("CMP_F", cmp_f, Probe::Comparator),
        ("F2_stick", f2, Probe::Furnace),
        ("F3_input_taken", f3, Probe::Furnace),
        ("F4_lava", f4, Probe::Furnace),
        ("F5_sponge", f5, Probe::Furnace),
        ("F6_setblock_nbt", f6, Probe::Furnace),
        ("F7_dirty", f7, Probe::Furnace),
    ] {
        lab.probe(label, pos, kind);
    }
    let home = [ChunkPos::new(0, 0)];
    let dirty = [chunk_of(f7), chunk_of(control)];
    let all = [home[0], dirty[0], dirty[1]];
    let saved = [
        ("F", f),
        ("S", s),
        ("B", b),
        ("F2", f2),
        ("F3", f3),
        ("F4", f4),
        ("F5", f5),
        ("F6", f6),
        ("F7", f7),
    ];
    lab.save("at placement", &all, &saved).await?;
    for (label, pos) in [("F", f), ("S", s), ("B", b), ("F6", f6)] {
        lab.full(label, pos).await?;
    }
    lab.script.subscribe("Alpha", &[NEIGHBOR_UPDATES]).await?;
    lab.start_clock()?;
    lab.rec.line("\n== built (t=0)");
    lab.snapshot(0).await?;
    lab.open("Alpha opens F", "Alpha", f).await?;
    lab.open("Bravo opens S", "Bravo", s).await?;
    lab.open("Charlie opens B", "Charlie", b).await?;
    for (label, command) in [
        ("F input", replace(f, 0, "iron_ore 2")),
        ("F fuel", replace(f, 1, "coal 1")),
        ("S input", replace(s, 0, "beef 2")),
        ("S fuel", replace(s, 1, "coal 1")),
        ("B input", replace(b, 0, "raw_iron 2")),
        ("B fuel", replace(b, 1, "coal 1")),
        ("F2 input", replace(f2, 0, "iron_ore 1")),
        ("F2 fuel", replace(f2, 1, "stick 1")),
        ("F3 input", replace(f3, 0, "iron_ore 2")),
        ("F3 fuel", replace(f3, 1, "coal 1")),
        ("F4 input", replace(f4, 0, "iron_ore 1")),
        ("F4 fuel", replace(f4, 1, "lava_bucket 1")),
        ("F5 input", replace(f5, 0, "wet_sponge 1")),
        ("F5 fuel", replace(f5, 1, "coal 1")),
        ("F7 input", replace(f7, 0, "iron_ore 2")),
        ("F7 fuel", replace(f7, 1, "coal 1")),
    ] {
        lab.act(label, &command).await?;
    }
    lab.steps(5).await?;
    lab.save("mid-burn (t=5)", &all, &saved).await?;
    for (label, pos) in [("F", f), ("S", s), ("B", b), ("F7", f7)] {
        lab.full(label, pos).await?;
    }
    lab.act("F5 bucket into the fuel slot", &replace(f5, 1, "bucket 1"))
        .await?;
    lab.run_to(25).await?;
    lab.save(
        "dirty rule: F7's chunk changed only by timers since t=5",
        &dirty,
        &[("F7", f7)],
    )
    .await?;
    lab.full("F7", f7).await?;
    lab.act("F3 input taken while lit", &replace(f3, 0, "air"))
        .await?;
    lab.steps(5).await?;
    lab.run_to(95).await?;
    lab.steps(10).await?;
    lab.steps(10).await?;
    lab.run_to(195).await?;
    lab.steps(10).await?;
    lab.save(
        "after the first cook (F7 setChanged at its result)",
        &dirty,
        &[("F7", f7)],
    )
    .await?;
    lab.run_to(395).await?;
    lab.steps(10).await?;
    lab.run_to(795).await?;
    lab.steps(10).await?;
    lab.run_to(1595).await?;
    lab.steps(10).await?;
    lab.save("after", &all, &saved).await?;
    for (label, pos) in [("F", f), ("S", s), ("B", b), ("F5", f5)] {
        lab.full(label, pos).await?;
    }
    lab.finish().await
}

// =============================================================================================
// S3: campfires
// =============================================================================================

/// S3 on one throwaway Paper (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn s3_campfire() {
    let server = TickServer::start(Kind::Paper, &setup(&["Alpha"])).unwrap();
    let mut rec = Recorder::new("s3_campfire");
    let result = runtime().block_on(s3(&server, &mut rec));
    rec.finish(&server, result);
}

fn hand(item: &str) -> String {
    format!("item replace entity Alpha weapon.mainhand with minecraft:{item}")
}

async fn s3(server: &TickServer, rec: &mut Recorder) -> Result<()> {
    let mut lab = Lab::new(server, rec, &["Alpha"]).await?;
    let (cf, scf) = (p(2, -60, 0), p(2, -60, 2));
    lab.cmds(&[
        format!(
            "setblock {} minecraft:campfire[facing=north,lit=true,signal_fire=false]",
            xyz(cf)
        ),
        format!(
            "setblock {} minecraft:soul_campfire[facing=north,lit=true,signal_fire=false]",
            xyz(scf)
        ),
    ])
    .await?;
    lab.probe("CF", cf, Probe::Campfire);
    lab.probe("SCF", scf, Probe::Campfire);
    let chunks = [ChunkPos::new(0, 0)];
    let saved = [("CF", cf), ("SCF", scf)];
    lab.save("at placement", &chunks, &saved).await?;
    lab.full("CF", cf).await?;
    lab.start_clock()?;
    lab.rec.line("\n== built (t=0)");
    lab.snapshot(0).await?;
    lab.cmd(&hand("beef 4")).await?;
    lab.use_on("beef on CF (slot 0)", "Alpha", cf).await?;
    lab.cmd(&hand("mutton 2")).await?;
    lab.use_on("mutton on SCF (slot 0)", "Alpha", scf).await?;
    lab.steps(10).await?;
    lab.cmd(&hand("beef 3")).await?;
    lab.use_on("beef on CF (slot 1, t=10)", "Alpha", cf).await?;
    lab.save("mid-cook (t=10)", &chunks, &saved).await?;
    lab.full("CF", cf).await?;
    lab.run_to(300).await?;
    lab.cmd(&hand("wooden_shovel")).await?;
    lab.use_on("shovel puts SCF out (t=300)", "Alpha", scf)
        .await?;
    lab.steps(10).await?;
    lab.cmd(&hand("flint_and_steel")).await?;
    lab.use_on("flint and steel relights SCF (t=310)", "Alpha", scf)
        .await?;
    lab.steps(5).await?;
    lab.run_to(595).await?;
    lab.steps(20).await?;
    lab.run_to(625).await?;
    lab.steps(15).await?;
    lab.save("after", &chunks, &saved).await?;
    lab.full("CF", cf).await?;
    lab.full("SCF", scf).await?;
    lab.finish().await
}

// =============================================================================================
// S4: brewing stands
// =============================================================================================

/// S4 on one throwaway Paper (see the module documentation).
#[test]
#[ignore = "research capture: needs Docker and the Paper runtime cache"]
fn s4_brewing() {
    let server = TickServer::start(Kind::Paper, &setup(&["Alpha"])).unwrap();
    let mut rec = Recorder::new("s4_brewing");
    let result = runtime().block_on(s4(&server, &mut rec));
    rec.finish(&server, result);
}

async fn s4(server: &TickServer, rec: &mut Recorder) -> Result<()> {
    let mut lab = Lab::new(server, rec, &["Alpha"]).await?;
    let bs = p(2, -60, 0);
    lab.cmd(&format!("setblock {} minecraft:brewing_stand", xyz(bs)))
        .await?;
    lab.probe("BS", bs, Probe::Brewing);
    let chunks = [ChunkPos::new(0, 0)];
    let saved = [("BS", bs)];
    lab.save("at placement", &chunks, &saved).await?;
    lab.full("BS", bs).await?;
    lab.start_clock()?;
    lab.rec.line("\n== built (t=0)");
    lab.snapshot(0).await?;
    lab.open("Alpha opens BS", "Alpha", bs).await?;
    let water = "potion[minecraft:potion_contents={potion:\"minecraft:water\"}] 1";
    for (label, command) in [
        ("bottle 0", replace(bs, 0, water)),
        ("bottle 1", replace(bs, 1, water)),
        ("bottle 2", replace(bs, 2, water)),
        ("reagent", replace(bs, 3, "nether_wart 1")),
        ("fuel", replace(bs, 4, "blaze_powder 1")),
    ] {
        lab.act(label, &command).await?;
    }
    lab.steps(5).await?;
    lab.save("mid-brew (t=5)", &chunks, &saved).await?;
    lab.full("BS", bs).await?;
    lab.run_to(395).await?;
    lab.steps(10).await?;
    lab.save("after the brew", &chunks, &saved).await?;
    lab.full("BS", bs).await?;
    lab.finish().await
}
