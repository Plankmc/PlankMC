//! M11a X0: the mob spikes against Paper 26.3 (M11 plan, wave 0b): the packet sequences of a
//! zombie and a skeleton (spawn, metadata, head rotation, equipment, attributes), of a hit, of a
//! death (hurt, damage event, sounds, death event, removal timing, experience orb against item
//! order) and of a breeding; entity activation range 2 with mobs (per-axis boxes, wake-ups, the
//! inactive tick as far as packets and saved data show it); and the hash-ordered brain data
//! that can be read from outside.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test. The tests
//! assert the goldens under `tests/fixtures/26.3/m11a/x0/`. Record them with
//! `PLANK_RECORD_GOLDENS=1`, or by deleting the file: a missing golden is written and the test fails once.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --run-ignored only \
//!     -E 'test(/^paper_m11a_x0::/)'
//! ```
//!
//! Every test starts a throwaway flat Paper 26.3 through `plank_testkit::tick_cases` (view and
//! simulation distance 4, no spawning, Paper's default configuration), frozen before anyone
//! joins. It summons with RCON between ticks and steps one tick at a time (`tick step 1`) or in
//! stretches (`tick step n`). Entities are labelled by spawn order (`E1`, `E2`, ...) and players
//! by name, so ids and UUIDs never show; positions that come from a random are not rendered.
//! Each test stages `target/fixture-staging/m11a/x0/<test>/` (`timeline.txt` with every packet
//! including movement, `notes.txt` with the measurements the findings quote, `paper.log`).
//! The findings are in `dev-notes/spikes/X0.md`.
//!
//! * [`spawn`]: a zombie and a skeleton summoned bare (`finalizeSpawn` runs, random parts) and
//!   with NBT (no `finalizeSpawn`), then a few ticks.
//! * [`hit_death`]: a zombie hit, hit again to death, with a guaranteed equipment drop; then a
//!   skeleton and a zombie with their natural loot (order measured, not recorded).
//! * [`breeding`]: two cows fed wheat until the baby appears.
//! * [`ear_ranges`]: chickens, cows, zombies and skeletons at a series of offsets, counters read
//!   through saved data.
//! * [`ear_wakeup`]: many inactive mobs on a running server, the 20-tick check and the wake-up budgets.
//! * [`brain_nbt`]: the `Brain` compound of an armadillo (memory key order).

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::cast_possible_truncation)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear research scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plank_nbt::{Compound, Tag};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    Attack, Interact, InteractionHand, LevelParticles, Punch, RotateHead, UpdateAttributes,
};
use plank_protocol::types::{LpVec3, VarInt};
use plank_protocol::{Decode, decode_exact};
use plank_testkit::fixtures::{root, staging_dir};
use plank_testkit::paper::ThrowawayPaper;
use plank_testkit::tick_cases::{
    EntityRender, Kind, RenderExtras, RenderOptions, StepKind, TickScript, TickServer, TickSetup,
    render_full,
};
use plank_types::Vec3;

const ALPHA: &str = "Alpha";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// =============================================================================================
// Rendering
// =============================================================================================

/// How a section's packets are rendered.
#[derive(Clone, Copy)]
struct Style {
    entities: EntityRender,
    /// Hide what comes from a random or from the mob's own wandering: movement, head rotation,
    /// ambient sounds.
    quiet: bool,
    /// Show data values (metadata, attribute modifiers); off for bare summons whose
    /// `finalizeSpawn` draws random values.
    values: bool,
}

impl Style {
    /// Everything, motion included.
    const FULL: Self = Self {
        entities: EntityRender::PROJECTILES,
        quiet: false,
        values: true,
    };
    /// Everything deterministic: no motion values, no wandering.
    const QUIET: Self = Self {
        entities: EntityRender::PROJECTILES_NO_MOTION,
        quiet: true,
        values: true,
    };
    /// Quiet, with values hidden.
    const SHAPE: Self = Self {
        entities: EntityRender {
            entities: true,
            motion: false,
            data: false,
            projectiles: true,
        },
        quiet: false,
        values: false,
    };
    /// Like [`Style::FULL`] but without the motions and drawn values: spawns of items and
    /// orbs, whose motion is random.
    const DROPS: Self = Self {
        entities: EntityRender::PROJECTILES_NO_MOTION,
        quiet: false,
        values: true,
    };
}

fn decode<T: Decode>(body: &[u8]) -> Option<T> {
    decode_exact::<T>(body).ok()
}

fn attribute_name(id: i32) -> String {
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of("minecraft:attribute", id))
        .map_or_else(
            || format!("#{id}"),
            |n| n.trim_start_matches("minecraft:").to_owned(),
        )
}

/// Packets that are never part of a mob trace.
fn is_noise(name: &str) -> bool {
    [
        "chunk",
        "light",
        "keep_alive",
        "set_time",
        "ticking_state",
        "ping",
        "player_info",
        "tab_list",
        "set_border",
        "initialize_border",
        "set_default_spawn",
        "update_tags",
        "recipe",
        "custom_payload",
        "commands",
        "system_chat",
        "set_simulation_distance",
        "set_cursor_item",
        "set_player_inventory",
        "container_set_content",
        "player_abilities",
        "set_held_slot",
    ]
    .iter()
    .any(|n| name.contains(n))
}

/// One packet as a line (`None`: not shown).
fn packet_line(
    packet: &plank_testkit::client::Captured,
    labels: &mut plank_testkit::tick_cases::EntityLabels,
    style: Style,
) -> Option<String> {
    use plank_protocol::State;
    if packet.state != State::Play {
        return None;
    }
    let body = packet.body.as_slice();
    let own = match packet.id {
        cb::TICKING_STEP => Some("~tick~".to_owned()),
        cb::ROTATE_HEAD => {
            if style.quiet {
                return None;
            }
            decode::<RotateHead>(body).map(|r| {
                format!(
                    "head_rotation {} {}",
                    labels.label(r.entity_id.0),
                    r.head_yaw
                )
            })
        }
        cb::UPDATE_ATTRIBUTES => decode::<UpdateAttributes>(body).map(|u| {
            let parts: Vec<String> = u
                .attributes
                .iter()
                .map(|a| {
                    let mods: Vec<String> = a
                        .modifiers
                        .iter()
                        .map(|m| {
                            if style.values {
                                format!("{}:{}:{}", m.id, m.amount, m.operation.0)
                            } else {
                                format!("{}:op{}", m.id, m.operation.0)
                            }
                        })
                        .collect();
                    if style.values {
                        format!(
                            "{}={} [{}]",
                            attribute_name(a.attribute.0),
                            a.base,
                            mods.join(", ")
                        )
                    } else {
                        format!("{} [{}]", attribute_name(a.attribute.0), mods.join(", "))
                    }
                })
                .collect();
            // The order of the attributes in the packet follows a hash map: it differs between
            // runs of the same server, so the golden sorts them.
            let mut parts = parts;
            parts.sort();
            format!(
                "attributes {} [{}]",
                labels.label(u.entity_id.0),
                parts.join("; ")
            )
        }),
        cb::LEVEL_PARTICLES => decode::<LevelParticles>(body).map(|p| {
            format!(
                "particles {:?} count {} dist ({}, {}, {}) speed ({}, {}, {})",
                p.particle,
                p.count.0,
                p.x_dist,
                p.y_dist,
                p.z_dist,
                p.x_max_speed,
                p.y_max_speed,
                p.z_max_speed
            )
        }),
        _ => None,
    };
    if let Some(text) = own {
        return Some(text);
    }
    if style.quiet
        && matches!(
            packet.id,
            cb::MOVE_ENTITY_POS
                | cb::MOVE_ENTITY_POS_ROT
                | cb::MOVE_ENTITY_ROT
                | cb::ENTITY_POSITION_SYNC
                | cb::TELEPORT_ENTITY
                | cb::SET_ENTITY_MOTION
        )
    {
        return None;
    }
    let rendered = render_full(
        std::slice::from_ref(packet),
        RenderOptions {
            pitch: false,
            debug_events: false,
        },
        RenderExtras::default(),
        style.entities,
        labels,
    );
    if let Some(text) = rendered.into_iter().next() {
        if style.quiet && text.contains(".ambient") {
            return None;
        }
        return Some(text);
    }
    let name = packet.name();
    if is_noise(name) {
        None
    } else {
        Some(format!("other {name}"))
    }
}

// =============================================================================================
// Recording
// =============================================================================================

struct Lab<'a> {
    s: TickScript<'a>,
    timeline: String,
    notes: String,
    golden: String,
}

impl<'a> Lab<'a> {
    fn new(s: TickScript<'a>) -> Self {
        Self {
            s: s.with_entities(EntityRender::PROJECTILES),
            timeline: String::new(),
            notes: String::new(),
            golden: String::new(),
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

    /// A line of the golden (and the timeline).
    fn gold(&mut self, text: &str) {
        let _ = writeln!(self.golden, "{text}");
        self.line(text);
    }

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
        self.line(&format!("rcon `{command}` -> {}", answer.trim()));
        Ok(answer)
    }

    async fn summon(
        &mut self,
        label: &str,
        entity: &str,
        at: [f64; 3],
        nbt: &str,
    ) -> Result<String> {
        let got = self.s.summon(label, entity, at, nbt).await?;
        self.line(&format!(
            "summon {entity} at ({}, {}, {}) {nbt} -> {}",
            at[0],
            at[1],
            at[2],
            got.as_deref().unwrap_or("unseen")
        ));
        got.with_context(|| format!("{label}: Alpha saw no spawn"))
    }

    async fn step(&mut self, label: &str) -> Result<()> {
        self.s.step(label).await.map(|_| ())
    }

    async fn steps(&mut self, label: &str, n: u32) -> Result<()> {
        self.s.steps(label, n).await
    }

    /// `tick step n` at once.
    async fn run(&mut self, label: &str, n: u32) -> Result<()> {
        self.s.run_ticks(label, n).await.map(|_| ())
    }

    fn entity_id(&self, label: &str) -> Result<i32> {
        self.s
            .labels()
            .id_of(label)
            .with_context(|| format!("no entity labelled {label}"))
    }

    /// Alpha attacks `target` (an `Attack` and the `Punch` swing), recorded as an action.
    async fn attack(&mut self, label: &str, target: &str) -> Result<()> {
        let id = self.entity_id(target)?;
        let marks = self.s.begin();
        let session = self.s.session(ALPHA)?;
        session
            .send(&Attack {
                entity_id: VarInt(id),
            })
            .await?;
        session.send(&Punch).await?;
        self.s.end(label, &marks).await?;
        Ok(())
    }

    /// Alpha uses its main hand on `target`, recorded as an action.
    async fn interact(&mut self, label: &str, target: &str) -> Result<()> {
        let id = self.entity_id(target)?;
        let marks = self.s.begin();
        self.s
            .session(ALPHA)?
            .send(&Interact {
                entity_id: VarInt(id),
                hand: InteractionHand::MainHand,
                location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
                using_secondary_action: false,
            })
            .await?;
        self.s.end(label, &marks).await?;
        Ok(())
    }

    /// The lines of record `index` for Alpha in `style`.
    fn record_lines(&self, index: usize, style: Style) -> Vec<String> {
        let record = &self.s.records()[index];
        let Some(step) = record.players.iter().find(|p| p.name == ALPHA) else {
            return Vec::new();
        };
        let Some(player) = self.s.players().iter().find(|p| p.name == ALPHA) else {
            return Vec::new();
        };
        let mut labels = self.s.labels().clone();
        let packets = player
            .session
            .trace()
            .packets
            .get(step.start..step.end)
            .unwrap_or_default();
        packets
            .iter()
            .filter_map(|p| packet_line(p, &mut labels, style))
            .collect()
    }

    /// The names of Alpha's play packets of record `index`, noise left out.
    fn raw_names(&self, index: usize) -> Vec<String> {
        let record = &self.s.records()[index];
        let Some(step) = record.players.iter().find(|p| p.name == ALPHA) else {
            return Vec::new();
        };
        let Some(player) = self.s.players().iter().find(|p| p.name == ALPHA) else {
            return Vec::new();
        };
        player
            .session
            .trace()
            .packets
            .get(step.start..step.end)
            .unwrap_or_default()
            .iter()
            .filter(|p| p.state == plank_protocol::State::Play && !is_noise(p.name()))
            .map(|p| p.name().to_owned())
            .collect()
    }

    /// Writes records `from..` to the golden in `style` (empty records are left out) and to the
    /// timeline in full.
    fn section(&mut self, title: &str, from: usize, style: Style) {
        self.section_map(title, from, style, &|l| Some(l.to_owned()), &str::to_owned);
    }

    /// [`Lab::section`] with every golden line passed through `map` (`None` drops it) and every
    /// record label through `label`.
    fn section_map(
        &mut self,
        title: &str,
        from: usize,
        style: Style,
        map: &dyn Fn(&str) -> Option<String>,
        label_map: &dyn Fn(&str) -> String,
    ) {
        self.gold(&format!("## {title}"));
        for index in from..self.s.records().len() {
            let label = self.s.records()[index].label.clone();
            let kind = match self.s.records()[index].kind {
                StepKind::Tick => "tick",
                StepKind::Action => "action",
            };
            let full = self.record_lines(index, Style::FULL);
            self.line(&format!("-- [{kind}] {label}"));
            let raw = self.raw_names(index);
            self.line(&format!("   raw: {}", raw.join(" ")));
            for l in &full {
                self.line(&format!("   {l}"));
            }
            let lines: Vec<String> = self
                .record_lines(index, style)
                .iter()
                .filter_map(|l| map(l))
                .collect();
            // `~tick~` alone is not worth a header.
            if lines.iter().all(|l| l == "~tick~") {
                continue;
            }
            let _ = writeln!(self.golden, "[{}]", label_map(&label));
            for l in &lines {
                let _ = writeln!(self.golden, "  {l}");
            }
        }
    }

    /// Every rendered line of records `from..` (all styles' superset) with its record label.
    fn find(&self, from: usize, style: Style, needle: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for index in from..self.s.records().len() {
            let label = self.s.records()[index].label.clone();
            for l in self.record_lines(index, style) {
                if l.contains(needle) {
                    out.push((label.clone(), l));
                }
            }
        }
        out
    }

    /// The number of the record whose label is `label`.
    fn record_of(&self, label: &str) -> Option<usize> {
        self.s.records().iter().position(|r| r.label == label)
    }

    /// Entities matching `selector`, in memory.
    async fn nbt(&mut self, selector: &str) -> Result<Vec<Compound>> {
        self.s.entities_nbt(selector).await
    }
}

type Body<'l, 'a> = Pin<Box<dyn Future<Output = Result<()>> + 'l>>;

/// Checks (or records) the golden `name.txt`.
fn check_golden(name: &str, text: &str) -> Result<()> {
    let dir = root().join("m11a").join("x0");
    let path = dir.join(format!("{name}.txt"));
    if std::env::var_os("PLANK_RECORD_GOLDENS").is_some() || !path.exists() {
        fs::create_dir_all(&dir)?;
        fs::write(&path, text)?;
        println!("recorded {}", path.display());
        bail!(
            "recorded {}: run the test again to assert it",
            path.display()
        );
    }
    let want = fs::read_to_string(&path).with_context(|| {
        format!(
            "golden {} is missing (PLANK_RECORD_GOLDENS=1)",
            path.display()
        )
    })?;
    if want != text {
        let diff: Vec<String> = want
            .lines()
            .zip(text.lines())
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .take(8)
            .map(|(i, (a, b))| format!("line {}: golden `{a}` / got `{b}`", i + 1))
            .collect();
        bail!(
            "golden {name} differs ({} vs {} lines): {}",
            want.lines().count(),
            text.lines().count(),
            diff.join(" | ")
        );
    }
    Ok(())
}

/// Starts a throwaway Paper, joins Alpha, runs `body` and stages the files (also when the body
/// fails), then checks the golden `<name>.txt` when the body wrote one.
fn spike<F>(name: &str, golden: bool, body: F)
where
    F: for<'l, 'a> FnOnce(&'l mut Lab<'a>) -> Body<'l, 'a>,
{
    let dir = staging_dir().join("m11a").join("x0").join(name);
    if dir.exists() {
        fs::remove_dir_all(&dir).unwrap();
    }
    fs::create_dir_all(&dir).unwrap();
    let setup = TickSetup::default().with_operators(&[ALPHA]);
    let server = TickServer::start(Kind::Paper, &setup).unwrap();
    let (timeline, notes, golden_text, result) = runtime().block_on(async {
        let script = match TickScript::start(&server, &[ALPHA]).await {
            Ok(script) => script,
            Err(e) => return (String::new(), String::new(), String::new(), Err(e)),
        };
        let mut lab = Lab::new(script);
        let result = body(&mut lab).await;
        if let Err(e) = &result {
            lab.note(&format!("FAILED: {e:#}"));
        }
        let Lab {
            s,
            timeline,
            notes,
            golden,
            ..
        } = lab;
        let _ = s.finish().await;
        (timeline, notes, golden, result)
    });
    fs::write(dir.join("timeline.txt"), &timeline).unwrap();
    fs::write(dir.join("notes.txt"), &notes).unwrap();
    fs::write(dir.join("golden.txt"), &golden_text).unwrap();
    if let Some(Ok(log)) = server.paper().map(ThrowawayPaper::log) {
        fs::write(dir.join("paper.log"), log).unwrap();
    }
    println!("staged in {}", dir.display());
    drop(server);
    result.unwrap();
    if golden {
        check_golden(name, &golden_text).unwrap();
    }
}

/// Bare summons draw random parts: keep the packet kinds, drop the values and the movement.
fn shape_map(l: &str) -> Option<String> {
    match l.split(' ').next().unwrap_or("") {
        "bundle" | "add_entity" | "~tick~" => Some(l.to_owned()),
        "entity_data" | "attributes" | "equipment" => {
            Some(l.split(" [").next().unwrap_or(l).to_owned())
        }
        _ => None,
    }
}

/// Every entity label but `E1` replaced by `<e>` (`E12`, `E3`, ... are spawn order).
fn mask_labels(l: &str) -> String {
    let mut out = String::new();
    let mut rest = l;
    while let Some(i) = rest.find('E') {
        let digits: String = rest[i + 1..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let boundary = i == 0 || !rest[..i].ends_with(|c: char| c.is_ascii_alphanumeric());
        out.push_str(&rest[..i]);
        if boundary && !digits.is_empty() && digits != "1" {
            out.push_str("<e>");
        } else {
            out.push('E');
            out.push_str(&digits);
        }
        rest = &rest[i + 1 + digits.len()..];
    }
    out.push_str(rest);
    out
}

/// Alpha picking up orbs (their timing follows the orbs' random motion) and Alpha's own
/// bookkeeping packets (advancements, slots, attributes).
fn is_pickup(l: &str) -> bool {
    l.starts_with("take ")
        || l.starts_with("set_experience")
        || l.starts_with("entity_data @Alpha")
        || l.starts_with("remove [")
        // Alpha's own bookkeeping, on its own timers.
        || l.starts_with("attributes @Alpha")
        || l == "other minecraft:container_set_slot"
        || l == "other minecraft:update_advancements"
}

/// Replaces the text between the first `from` and the next `to` with `<mask>`.
fn mask(l: &str, from: &str, to: &str) -> String {
    match l.find(from) {
        Some(i) => {
            let start = i + from.len();
            match l[start..].find(to) {
                Some(j) => format!("{}<mask>{}", &l[..start], &l[start + j..]),
                None => l.to_owned(),
            }
        }
        None => l.to_owned(),
    }
}

fn p3(x: f64, y: f64, z: f64) -> [f64; 3] {
    [x, y, z]
}

/// A compound's number at `key`.
fn num(e: &Compound, key: &str) -> Option<i64> {
    e.get(key).and_then(Tag::as_i64)
}

/// The standing preamble: Alpha in creative at the origin, a dark frozen night, the difficulty
/// logged.
async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        "time set 18000".to_owned(),
    ])
    .await?;
    let difficulty = lab.cmd("difficulty").await?;
    lab.note(&format!("difficulty: {}", difficulty.trim()));
    Ok(())
}

// =============================================================================================
// Spawn sequences
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M11a X0); needs Docker"]
fn spawn() {
    spike("spawn", true, |lab| Box::pin(spawn_body(lab)));
}

async fn spawn_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Bare summons run `finalizeSpawn`: random equipment, baby chance, follow-range modifier.
    let from = lab.s.records().len();
    lab.summon("zombie bare", "zombie", p3(3.5, -60.0, 0.5), "{}")
        .await?;
    lab.summon("skeleton bare", "skeleton", p3(3.5, -60.0, 3.5), "{}")
        .await?;
    lab.steps("bare", 3).await?;
    lab.section_map(
        "bare summons (shape only)",
        from,
        Style::SHAPE,
        &shape_map,
        &str::to_owned,
    );

    // With NBT the summon does not call `finalizeSpawn`.
    let from = lab.s.records().len();
    lab.summon(
        "zombie nbt",
        "zombie",
        p3(6.5, -60.0, 0.5),
        "{Tags:[\"x0\"],Rotation:[90f,0f],PersistenceRequired:1b,equipment:{mainhand:{id:\"minecraft:iron_sword\",count:1},head:{id:\"minecraft:iron_helmet\",count:1}}}",
    )
    .await?;
    lab.summon(
        "skeleton nbt",
        "skeleton",
        p3(6.5, -60.0, 3.5),
        "{Tags:[\"x0\"],Rotation:[90f,0f],PersistenceRequired:1b,equipment:{mainhand:{id:\"minecraft:bow\",count:1}}}",
    )
    .await?;
    let baby = lab
        .summon(
            "zombie baby nbt",
            "zombie",
            p3(9.5, -60.0, 0.5),
            "{Tags:[\"x0\",\"baby\"],Rotation:[90f,0f],PersistenceRequired:1b,IsBaby:1b,NoAI:1b}",
        )
        .await?;
    lab.steps("nbt", 3).await?;
    lab.section("nbt summons", from, Style::QUIET);

    // Head rotation on demand: a teleport that turns a mob without AI.
    let from = lab.s.records().len();
    lab.act("tp baby", "tp @e[tag=baby,limit=1] 9.5 -60 0.5 135 20")
        .await?;
    // The other mobs have AI: their own turns and steps are random and stay out.
    lab.section_map(
        "a teleport that turns a mob (NoAI baby; the mobs with AI left out)",
        from,
        Style::FULL,
        &|l| {
            (l == "~tick~"
                || l == "bundle"
                || l.contains(&format!(" {baby} "))
                || l.ends_with(&format!(" {baby}")))
            .then(|| l.to_owned())
        },
        &str::to_owned,
    );
    lab.steps("after tp", 2).await?;

    // How the AI of the bare mobs shows over a few more ticks (not in the golden: random).
    let from = lab.s.records().len();
    lab.steps("wander", 40).await?;
    for index in from..lab.s.records().len() {
        let lines = lab.record_lines(index, Style::FULL);
        let kinds: BTreeMap<String, usize> = lines.iter().fold(BTreeMap::new(), |mut m, l| {
            *m.entry(l.split(' ').next().unwrap_or("").to_owned())
                .or_default() += 1;
            m
        });
        lab.line(&format!("wander tick {}: {kinds:?}", index - from + 1));
    }
    Ok(())
}

// =============================================================================================
// Hit and death
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M11a X0); needs Docker"]
fn hit_death() {
    spike("hit_death", true, |lab| Box::pin(hit_death_body(lab)));
}

/// A zombie in front of Alpha with a guaranteed sword drop and an empty loot table.
async fn target_zombie(lab: &mut Lab<'_>, label: &str, loot: &str) -> Result<String> {
    lab.summon(
        label,
        "zombie",
        p3(0.5, -60.0, 2.0),
        &format!(
            "{{Tags:[\"x0\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,{loot}equipment:{{mainhand:{{id:\"minecraft:golden_sword\",count:1}}}},drop_chances:{{mainhand:2.0f}}}}"
        ),
    )
    .await
}

async fn hit_death_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let z = target_zombie(lab, "zombie", "DeathLootTable:\"minecraft:empty\",").await?;
    lab.steps("settle", 2).await?;

    let from = lab.s.records().len();
    lab.attack("hit 1", &z).await?;
    // The hit itself, with its knockback (deterministic: the mob has no AI).
    lab.section_map(
        "first hit (health masked: the strength scale follows wall time)",
        from,
        Style::FULL,
        &|l| {
            if l.starts_with("entity_data E1 [9=") {
                Some("entity_data E1 [9=<health>]".to_owned())
            } else {
                Some(l.to_owned())
            }
        },
        &str::to_owned,
    );
    // The ticks after it: trackers send their updates on the wall clock, so only events.
    let from = lab.s.records().len();
    lab.steps("after hit 1", 12).await?;
    lab.section("the ticks after the first hit", from, Style::QUIET);

    // Health 0.1: any hit that passes the damage immunity kills.
    lab.act(
        "health 0.1",
        "data merge entity @e[tag=x0,limit=1] {Health:0.1f}",
    )
    .await?;
    let from = lab.s.records().len();
    lab.attack("killing hit", &z).await?;
    let kill_record = lab.s.records().len() - 1;
    for i in 1..=24 {
        lab.step(&format!("death {i}")).await?;
    }
    // The orbs' count and values are random (5 experience split into 2 or 3 orbs), and so are
    // their labels afterwards: one line stands for all of them, other labels are masked.
    let seen_orb = std::cell::Cell::new(false);
    lab.section_map(
        "killing hit and the death sequence (orbs as one line; pickups and bundles left out)",
        from,
        Style::QUIET,
        &|l| {
            if (is_pickup(l) && !l.contains("remove [E1]")) || l == "bundle" {
                return None;
            }
            if l.starts_with("add_entity") && l.contains("experience_orb") {
                return (!seen_orb.replace(true))
                    .then(|| "add_entity <orb> experience_orb at (0.5, -60, 2) data 0 (2 or 3 of them, each with entity_data [8=value])".to_owned());
            }
            if l.starts_with("entity_data") && l.contains(" [8=") {
                // An orb's value: `[8=3]` with no item name after the number.
                let tail = l.rsplit("[8=").next().unwrap_or("");
                if tail.trim_end_matches(']').chars().all(|c| c.is_ascii_digit()) {
                    return None;
                }
            }
            Some(mask_labels(l))
        },
        &str::to_owned,
    );

    // Measurements.
    let orbs = lab.find(from, Style::DROPS, "experience_orb");
    let items = lab.find(from, Style::DROPS, " item at");
    lab.note(&format!("orb spawns: {orbs:?}"));
    lab.note(&format!("item spawns: {items:?}"));
    let order = |label: &str, lab: &Lab<'_>| -> Option<usize> {
        let _ = lab;
        lab.record_of(label)
    };
    let removed = lab.find(from, Style::DROPS, "remove ");
    lab.note(&format!("removals: {removed:?}"));
    let events = lab.find(from, Style::DROPS, "entity_event");
    lab.note(&format!("entity events: {events:?}"));
    let kill_label = lab.s.records()[kill_record].label.clone();
    lab.note(&format!(
        "kill at record {kill_label} ({:?})",
        order(&kill_label, lab)
    ));
    // Orb before item (Paper), within one action.
    let first_orb = lab
        .find(from, Style::DROPS, "add_entity")
        .iter()
        .position(|(_, l)| l.contains("experience_orb"));
    let first_item = lab
        .find(from, Style::DROPS, "add_entity")
        .iter()
        .position(|(_, l)| l.contains(" item at"));
    lab.note(&format!(
        "first orb index {first_orb:?}, first item index {first_item:?}"
    ));

    // Natural loot, measured only: six zombies and six skeletons killed in one hit.
    for (kind, tag) in [
        ("zombie", "natural_zombie"),
        ("skeleton", "natural_skeleton"),
    ] {
        let mut items = 0;
        for round in 0..6 {
            let from = lab.s.records().len();
            let label = lab
                .summon(
                    &format!("{tag} {round}"),
                    kind,
                    p3(0.5, -60.0, 2.0),
                    &format!("{{Tags:[\"{tag}\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,Health:0.1f}}"),
                )
                .await?;
            lab.step("natural settle").await?;
            lab.attack(&format!("{tag} {round} kill"), &label).await?;
            lab.steps(&format!("{tag} {round} death"), 21).await?;
            let drops = lab.find(from, Style::DROPS, " item at");
            let data: Vec<String> = lab
                .find(from, Style::DROPS, "entity_data")
                .into_iter()
                .filter(|(_, l)| l.contains("[8=") && !l.contains("@Alpha"))
                .map(|(_, l)| l)
                .collect();
            items += drops.len();
            lab.note(&format!(
                "{tag} {round}: item spawns {} data {data:?}",
                drops.len()
            ));
            lab.cmd("kill @e[type=!minecraft:player]").await?;
            lab.step("natural clear").await?;
        }
        lab.note(&format!("{tag}: {items} item spawns in 6 kills"));
    }
    Ok(())
}

// =============================================================================================
// Breeding
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M11a X0); needs Docker"]
fn breeding() {
    spike("breeding", true, |lab| Box::pin(breeding_body(lab)));
}

async fn breeding_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("give Alpha minecraft:wheat 2").await?;
    let a = lab
        .summon(
            "cow a",
            "cow",
            p3(2.5, -60.0, 2.5),
            "{Tags:[\"x0\"],PersistenceRequired:1b}",
        )
        .await?;
    let b = lab
        .summon(
            "cow b",
            "cow",
            p3(4.5, -60.0, 2.5),
            "{Tags:[\"x0\"],PersistenceRequired:1b}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("feed a", &a).await?;
    lab.interact("feed b", &b).await?;
    let mut baby_tick = None;
    for i in 1..=400 {
        lab.step(&format!("breed {i}")).await?;
        let new = lab.find(lab.s.records().len() - 1, Style::QUIET, "add_entity");
        if new.iter().any(|(_, l)| l.contains(" cow ")) {
            baby_tick = Some(i);
            break;
        }
    }
    // A few ticks after the baby.
    lab.steps("after", 5).await?;
    lab.section_map(
        "feeding two cows until the baby (positions, orb value and the tick masked)",
        from,
        Style::QUIET,
        &|l| {
            if is_pickup(l) {
                return None;
            }
            let l = if l.starts_with("add_entity") {
                mask(l, " at (", ") data")
            } else if l.contains("entity_data") && l.contains("[8=") {
                mask(l, "[8=", "]")
            } else {
                l.to_owned()
            };
            Some(l)
        },
        &|label| {
            if label.starts_with("breed ") {
                "breed <n>".to_owned()
            } else {
                label.to_owned()
            }
        },
    );
    lab.note(&format!("baby spawned at breeding tick {baby_tick:?}"));
    let events = lab.find(from, Style::FULL, "entity_event");
    lab.note(&format!("entity events: {events:?}"));
    let particles = lab.find(from, Style::FULL, "particles");
    lab.note(&format!("particle packets: {}", particles.len()));
    let cows = lab.nbt("@e[type=minecraft:cow]").await?;
    for c in &cows {
        lab.note(&format!(
            "cow Age {:?} InLove {:?} ForcedAge {:?}",
            num(c, "Age"),
            num(c, "InLove"),
            num(c, "ForcedAge")
        ));
    }
    match baby_tick {
        Some(n) if (40..=250).contains(&n) => {}
        other => bail!("the baby came at {other:?}, expected between ticks 40 and 250"),
    }
    Ok(())
}

// =============================================================================================
// Entity activation range 2
// =============================================================================================

struct Probe {
    name: &'static str,
    /// Offsets from Alpha (blocks east, blocks south) and the platform height above ground.
    dx: f64,
    dz: f64,
    height: f64,
    /// The axis the entity's distance is tested on is x; the other kind is shifted on z.
    shift_z: bool,
}

const PROBES: [Probe; 16] = [
    Probe {
        name: "near_20",
        dx: 20.0,
        dz: 0.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "corner_31_31",
        dx: 31.0,
        dz: 31.0,
        height: 0.0,
        shift_z: false,
    },
    Probe {
        name: "x_30",
        dx: 30.0,
        dz: 2.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "x_32",
        dx: 32.0,
        dz: 4.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "x_32_5",
        dx: 32.5,
        dz: 6.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "x_33",
        dx: 33.0,
        dz: 8.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "x_34",
        dx: 34.0,
        dz: 10.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "x_36",
        dx: 36.0,
        dz: 12.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "z_30",
        dx: -2.0,
        dz: 30.0,
        height: 0.0,
        shift_z: false,
    },
    Probe {
        name: "z_32_5",
        dx: -4.0,
        dz: 32.5,
        height: 0.0,
        shift_z: false,
    },
    Probe {
        name: "z_34",
        dx: -6.0,
        dz: 34.0,
        height: 0.0,
        shift_z: false,
    },
    Probe {
        name: "z_36",
        dx: -8.0,
        dz: 36.0,
        height: 0.0,
        shift_z: false,
    },
    Probe {
        name: "out_31_45",
        dx: 31.0,
        dz: 45.0,
        height: 0.0,
        shift_z: false,
    },
    Probe {
        name: "west_33_5",
        dx: -33.5,
        dz: -12.0,
        height: 0.0,
        shift_z: true,
    },
    Probe {
        name: "high_20",
        dx: 20.0,
        dz: 10.0,
        height: 120.0,
        shift_z: true,
    },
    Probe {
        name: "high_36",
        dx: 36.0,
        dz: 20.0,
        height: 120.0,
        shift_z: true,
    },
];

/// The kinds probed with the saved counter each carries: an animal (the chicken's egg timer) and a monster (the endermite's lifetime, which counts up while the
/// mob is not persistent). Each counter only moves in a tick that runs `aiStep`, which an
/// inactive entity does not do; a zombie, skeleton or cow has no such counter.
const KINDS: [(&str, &str, i64); 2] = [
    ("chicken", "EggLayTime", 100_000),
    ("endermite", "Lifetime", -100_000),
];

fn probe_spawn(kind_index: usize, probe: &Probe) -> String {
    let (kind, key, value) = KINDS[kind_index];
    // Endermites despawn like any non-persistent mob, but only after 600 ticks of nobody near.
    let persistence = if kind == "endermite" {
        ""
    } else {
        "PersistenceRequired:1b,"
    };
    let (mut x, mut z) = (0.5 + probe.dx, 0.5 + probe.dz);
    // The kinds stand 1.5 blocks apart on the axis that is not the one tested, towards the
    // origin so that every one stays inside the tested box.
    let k = 1.5 * f64::from(u32::try_from(kind_index).unwrap());
    if probe.shift_z {
        z += if z > 0.0 { -k } else { k };
    } else {
        x += if x > 0.0 { -k } else { k };
    }
    let y = -60.0 + probe.height;
    // No AI, told it stands on the ground: a mob without AI never lands, and "not on ground"
    // is an immunity of the activation range.
    format!(
        "summon minecraft:{kind} {x} {y} {z} {{Tags:[\"x0\",\"{}\",\"{kind}\"],NoAI:1b,OnGround:1b,Silent:1b,{persistence}{key}:{value}}}",
        probe.name
    )
}

#[test]
#[ignore = "one-off Paper spike (M11a X0); needs Docker"]
fn ear_ranges() {
    spike("ear_ranges", true, |lab| Box::pin(ear_ranges_body(lab)));
}

async fn counters(lab: &mut Lab<'_>) -> Result<BTreeMap<String, i64>> {
    let mut out = BTreeMap::new();
    for probe in &PROBES {
        for (kind, key, _) in KINDS {
            let found = lab
                .nbt(&format!("@e[tag=x0,tag={},tag={kind}]", probe.name))
                .await?;
            let value = found.first().and_then(|e| num(e, key));
            out.insert(format!("{kind}:{}", probe.name), value.unwrap_or(i64::MIN));
        }
    }
    for tag in ["baby_near", "baby_far"] {
        let found = lab.nbt(&format!("@e[tag=x0,tag={tag}]")).await?;
        out.insert(
            format!("baby:{tag}"),
            found
                .first()
                .and_then(|e| num(e, "Age"))
                .unwrap_or(i64::MIN),
        );
    }
    Ok(out)
}

/// `A` (ticked in nearly every one of `n` ticks), `I` (at most a few times: the inactive tick
/// of Paper's 20-tick check) or `?`. Paper's activation clock is the wall-clock tick counter
/// (`MinecraftServer.currentTick` also counts frozen loop iterations), so exact counts of an
/// inactive mob's ticks vary between runs while the class does not.
fn class(delta: i64, n: i64) -> char {
    if delta >= n - 2 {
        'A'
    } else if delta <= n / 8 + 1 {
        'I'
    } else {
        '?'
    }
}

/// The table of classes (golden) and raw deltas (timeline and notes) between two readings.
fn class_table(
    lab: &mut Lab<'_>,
    title: &str,
    before: &BTreeMap<String, i64>,
    after: &BTreeMap<String, i64>,
    n: i64,
) {
    // One tick is no basis for a class: the raw deltas go to the notes only.
    let golden = n > 1;
    if golden {
        lab.gold(&format!("## {title} ({n} ticks): A active, I inactive"));
    }
    let mut raw = String::new();
    for (key, b) in before {
        let a = after.get(key).copied().unwrap_or(i64::MIN);
        // Counters count down (or, for the endermite, up) except the baby age (counts up).
        let delta = if key.starts_with("baby:") {
            a - b
        } else {
            (b - a).abs()
        };
        let _ = write!(raw, "{key}={delta} ");
        if !golden {
        } else if key.starts_with("baby:") {
            // The age grows by one in every tick, active or not.
            let _ = writeln!(lab.golden, "{key} {delta}");
        } else {
            let _ = writeln!(lab.golden, "{key} {}", class(delta, n));
        }
    }
    lab.note(&format!("{title}: {raw}"));
}

async fn ear_ranges_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Pillars for the high probes (x 17..23 and 33..39), from the ground to y = 59.
    lab.cmds(&[
        "fill 17 -61 4 23 59 16 stone".to_owned(),
        "fill 33 -61 14 39 59 26 stone".to_owned(),
    ])
    .await?;
    for probe in &PROBES {
        for kind in 0..KINDS.len() {
            let command = probe_spawn(kind, probe);
            let answer = lab.cmd(&command).await?;
            if !answer.to_ascii_lowercase().contains("summoned") {
                bail!("`{command}` answered {answer:?}");
            }
        }
    }
    lab.cmds(&[
        "summon minecraft:chicken 20.5 -60 -6.5 {Tags:[\"x0\",\"baby_near\"],NoAI:1b,OnGround:1b,Silent:1b,PersistenceRequired:1b,Age:-24000}".to_owned(),
        "summon minecraft:chicken 36.5 -60 -6.5 {Tags:[\"x0\",\"baby_far\"],NoAI:1b,OnGround:1b,Silent:1b,PersistenceRequired:1b,Age:-24000}".to_owned(),
    ])
    .await?;
    // Young entities are never throttled and a 100-tick immunity follows: age them first.
    lab.run("age 400", 400).await?;
    let base = counters(lab).await?;
    lab.run("40 ticks, Alpha at the origin", 40).await?;
    let t1 = counters(lab).await?;
    class_table(lab, "Alpha at the origin", &base, &t1, 40);

    // Alpha walks to x = 30.5: the probes at 33 to 36 are now 3 to 6 blocks away.
    lab.cmd("tp Alpha 30.5 -60 0.5 0 0").await?;
    let b1 = counters(lab).await?;
    lab.run("1 tick near", 1).await?;
    let a1 = counters(lab).await?;
    class_table(
        lab,
        "Alpha at x 30.5, the first tick after arriving",
        &b1,
        &a1,
        1,
    );
    lab.run("20 ticks near", 20).await?;
    let a20 = counters(lab).await?;
    class_table(lab, "Alpha at x 30.5, the next", &a1, &a20, 20);

    // And back.
    lab.cmd("tp Alpha 0.5 -60 0.5 0 0").await?;
    let b2 = counters(lab).await?;
    lab.run("1 tick back", 1).await?;
    let a2 = counters(lab).await?;
    class_table(lab, "Alpha back at the origin, the first tick", &b2, &a2, 1);
    lab.run("40 ticks back", 40).await?;
    let a3 = counters(lab).await?;
    class_table(lab, "Alpha back at the origin, the next", &a2, &a3, 40);
    // Keys of one chicken for the notes.
    let chickens = lab.nbt("@e[tag=near_20,tag=chicken]").await?;
    if let Some(c) = chickens.first() {
        lab.note(&format!(
            "chicken keys: {:?}",
            c.iter().map(|(k, _)| k).collect::<Vec<_>>()
        ));
    }
    Ok(())
}

#[test]
#[ignore = "one-off Paper spike (M11a X0); needs Docker"]
fn ear_wakeup() {
    spike("ear_wakeup", false, |lab| Box::pin(ear_wakeup_body(lab)));
}

async fn ear_wakeup_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Chickens (animals: budget 4 every 1200 ticks for 100) and endermites (monsters: 8, 400,
    // 100; they may despawn, 1 in 800 per tick once 600 ticks old and 32 blocks from everyone),
    // 40 blocks east, one block apart.
    for i in 0..8 {
        let z = 0.5 + f64::from(i);
        lab.cmd(&format!(
            "summon minecraft:chicken 40.5 -60 {z} {{Tags:[\"x0\",\"w_chicken\",\"c{i}\"],NoAI:1b,OnGround:1b,Silent:1b,PersistenceRequired:1b,EggLayTime:1000000}}"
        ))
        .await?;
    }
    for i in 0..10 {
        let z = 12.5 + f64::from(i);
        lab.cmd(&format!(
            "summon minecraft:endermite 40.5 -60 {z} {{Tags:[\"x0\",\"w_mite\",\"m{i}\"],NoAI:1b,OnGround:1b,Silent:1b,Lifetime:-1000000}}"
        ))
        .await?;
    }
    // Unfrozen: Paper's activation clock counts loop iterations, frozen ones included, so the
    // 1200-tick wake-up wait is only meaningful with the server running.
    lab.cmd("tick unfreeze").await?;
    let t0 = lab.s.game_time()?;
    let mut prev_c = read_all(lab, "w_chicken", "EggLayTime").await?;
    let mut prev_m = read_all(lab, "w_mite", "Lifetime").await?;
    let mut prev_t = t0;
    for sample in 1..=60 {
        lab.s.wait(Duration::from_millis(1800)).await?;
        let now_t = lab.s.game_time()?;
        let now_c = read_all(lab, "w_chicken", "EggLayTime").await?;
        let now_m = read_all(lab, "w_mite", "Lifetime").await?;
        let deltas = |prev: &BTreeMap<String, i64>, now: &BTreeMap<String, i64>| {
            let mut d: Vec<i64> = now
                .iter()
                .filter_map(|(k, v)| prev.get(k).map(|p| (p - v).abs()))
                .collect();
            d.sort_unstable();
            d
        };
        let (dc, dm) = (deltas(&prev_c, &now_c), deltas(&prev_m, &now_m));
        lab.note(&format!(
            "sample {sample} gametime +{} (dt {}): chickens {dc:?} endermites ({} left) {dm:?}",
            now_t - t0,
            now_t - prev_t,
            now_m.len()
        ));
        prev_c = now_c;
        prev_m = now_m;
        prev_t = now_t;
    }
    lab.cmd("tick freeze").await?;
    Ok(())
}

async fn read_all(lab: &mut Lab<'_>, tag: &str, key: &str) -> Result<BTreeMap<String, i64>> {
    let found = lab.nbt(&format!("@e[tag={tag}]")).await?;
    let mut rows = BTreeMap::new();
    for e in &found {
        // The entity's own tag (`c3`, `m7`) names it.
        let name = e
            .list("Tags")
            .unwrap_or_default()
            .iter()
            .filter_map(|t| t.as_str().map(str::to_owned))
            .find(|t| {
                t.len() > 1
                    && (t.starts_with('c') || t.starts_with('m'))
                    && t[1..].chars().all(|c| c.is_ascii_digit())
            })
            .unwrap_or_default();
        rows.insert(name, num(e, key).unwrap_or(i64::MIN));
    }
    Ok(rows)
}

// =============================================================================================
// Brain data
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M11a X0); needs Docker"]
fn brain_nbt() {
    spike("brain_nbt", false, |lab| Box::pin(brain_body(lab)));
}

async fn brain_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.summon(
        "armadillo",
        "armadillo",
        p3(3.5, -60.0, 0.5),
        "{Tags:[\"x0\"],PersistenceRequired:1b}",
    )
    .await?;
    lab.summon(
        "cow",
        "cow",
        p3(3.5, -60.0, 3.5),
        "{Tags:[\"x0cow\"],PersistenceRequired:1b}",
    )
    .await?;
    lab.run("30", 30).await?;
    for (selector, what) in [("@e[tag=x0]", "armadillo"), ("@e[tag=x0cow]", "cow")] {
        let found = lab.nbt(selector).await?;
        for e in &found {
            let brain = e.get("Brain");
            lab.note(&format!("{what} Brain: {brain:?}"));
            lab.note(&format!(
                "{what} keys: {:?}",
                e.iter().map(|(k, _)| k).collect::<Vec<_>>()
            ));
        }
    }
    // Brain memories after the scare (armadillo hurt).
    lab.act(
        "hurt armadillo",
        "damage @e[tag=x0,limit=1] 1 minecraft:generic",
    )
    .await?;
    lab.run("5", 5).await?;
    let found = lab.nbt("@e[tag=x0]").await?;
    for e in &found {
        lab.note(&format!("armadillo after hurt Brain: {:?}", e.get("Brain")));
    }
    Ok(())
}
