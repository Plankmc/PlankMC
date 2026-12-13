//! M10b W0-X1: the projectile spikes of the M10b design outline (`reference/m10-research/
//! M10-DESIGN.md` §8; the questions are `projectiles.md` §7.5 S1–S11 plus S12–S15 of the W0
//! brief), all on Paper.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only -E 'test(/^paper_m10b_projectiles::/)'
//! ```
//!
//! Every test starts a throwaway flat Paper 26.3 through `plank_testkit::tick_cases` (view and
//! simulation distance 4, no structures, no random ticks, Paper's default configuration), frozen
//! before anyone joins; projectiles are summoned with exact `Motion` between ticks, or thrown and
//! shot by scripted players (players are never frozen, so a bow is drawn in real time while the
//! level stays frozen and the projectile waits for the next step). Records render the entity
//! packets with [`EntityRender::PROJECTILES`] (owners, `projectile_power`, `cooldown`,
//! `game_event`, damage and health, equipment, effects, teleports) and the menu packets (slot
//! changes); the first player's packets are also listed with their arrival time after the
//! record's `ticking_step`. Watched entities are read after each record with a `tellraw` `nbt`
//! component (their in-memory NBT, exact doubles).
//!
//! Each test stages `target/fixture-staging/m10b/x1/<test>/`: `timeline.txt` (every record and
//! snapshot), `notes.txt` (the measurements the answers quote), `paper.log`, the bodies of the
//! packets M10b needs (`<packet>.<test>.<n>.<player>.bin`) and, for S1, one
//! `trajectory.<name>.txt` per projectile (the source of the replay fixtures under
//! `tests/fixtures/26.3/m10b/x1/`). The answers are in `reference/m10-research/
//! spikes-m10b-x1.md`.
//!
//! * [`s1_trajectories`] (S1): every projectile kind summoned with a fixed motion in open air,
//!   an arrow and a snowball through water; per-tick `Pos` and `Motion` until they land.
//! * [`s3_arrow_life`] (S3, despawn rules): in-ground arrows 3 and 40 blocks from the only
//!   player, preset `life`, a floating arrow past 200 ticks, an arrow whose block is removed.
//! * [`s4_arrow_hits`] (S4): an arrow at a creative player, at a survival player with an owner
//!   (game event 6, arrow count), at a player inside invulnerability frames.
//! * [`s5_bow`] (S2 bow part, S5): bow draws of several lengths, the living flags, creative and
//!   Infinity shots.
//! * [`s6_pearl`] (S6): a pearl thrown onto the ground (teleport, damage, cooldown), a throw
//!   during the cooldown, a pearl in flight across a relog and the player file.
//! * [`s7_wind_charge`] (S7): wind charges onto doors, trapdoors, gates, buttons, levers, bells,
//!   candles, a copper bulb, a cluster and a player; a thrown one (cooldown, knockback).
//! * [`s8_target`] (S8): arrows onto 9 points of target block faces, a snowball, a second hit.
//! * [`s9_firework`] (S9): firework explosions near survival players at several distances and
//!   behind a wall; a rocket used on the ground (its `LifeTime`).
//! * [`s10_crossbow`] (S10): two players charging at once, Quick Charge, Multishot, a firework
//!   from a crossbow, a partial charge.
//! * [`s11_splash_and_cloud`] (S11, S13): splash water onto fire beside a burning player, a
//!   campfire and candles; a lingering strength potion and its cloud; a lingering water potion.
//! * [`s12_throws`] (S2 throw part, S12): a survival player throws a snowball, an egg, an ender
//!   pearl, an experience bottle, splash and lingering potions and a wind charge.
//! * [`s14_trident`] (S14): a trident thrown at a player, a Loyalty trident's return, an in-ground
//!   trident picked up, a short hold, Riptide in water.
//! * [`s15_dispensers`] (S15): dispensers firing an arrow, a snowball, a fire charge and a
//!   firework rocket.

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
use plank_anvil::nbt_file::read_gzip_nbt;
use plank_nbt::{Compound, Tag};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{InteractionHand, PlayerActionKind};
use plank_testkit::client::Session;
use plank_testkit::fixtures::staging_dir;
use plank_testkit::interaction::face_centre;
use plank_testkit::paper::ThrowawayPaper;
use plank_testkit::tick_cases::{
    EntityRender, Kind, OPERATOR_LEVEL, RenderExtras, StepKind, TickScript, TickServer, TickSetup,
    entity_text,
};
use plank_types::{BlockPos, offline_uuid};

/// The packets whose bodies are staged (at most [`STAGE_PER_PACKET`] per packet and player).
const STAGED: [(i32, &str); 14] = [
    (cb::ADD_ENTITY, "add_entity"),
    (cb::SET_ENTITY_DATA, "set_entity_data"),
    (cb::SET_ENTITY_MOTION, "set_entity_motion"),
    (cb::PROJECTILE_POWER, "projectile_power"),
    (cb::COOLDOWN, "cooldown"),
    (cb::SOUND_ENTITY, "sound_entity"),
    (cb::SOUND, "sound"),
    (cb::GAME_EVENT, "game_event"),
    (cb::ENTITY_EVENT, "entity_event"),
    (cb::LEVEL_EVENT, "level_event"),
    (cb::DAMAGE_EVENT, "damage_event"),
    (cb::TAKE_ITEM_ENTITY, "take_item_entity"),
    (cb::EXPLODE, "explode"),
    (cb::SET_EQUIPMENT, "set_equipment"),
];

const STAGE_PER_PACKET: usize = 6;

/// Keys shown for watched entities.
const KEYS: [&str; 34] = [
    "Tags",
    "Pos",
    "Motion",
    "Rotation",
    "OnGround",
    "inGround",
    "life",
    "shake",
    "pickup",
    "crit",
    "damage",
    "PierceLevel",
    "HasBeenShot",
    "LeftOwner",
    "Owner",
    "Life",
    "LifeTime",
    "ShotAtAngle",
    "acceleration_power",
    "Radius",
    "RadiusOnUse",
    "RadiusPerTick",
    "Duration",
    "DurationOnUse",
    "WaitTime",
    "ReapplicationDelay",
    "Age",
    "potion_contents",
    "dealtDamage",
    "item",
    "Item",
    "Fire",
    "inBlockState",
    "custom_particle",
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

/// SNBT doubles `[x d, y d, z d]`.
fn dlist(v: [f64; 3]) -> String {
    format!("[{}d,{}d,{}d]", v[0], v[1], v[2])
}

/// An entity's `Pos` or `Motion`.
fn vec3(entity: &Compound, key: &str) -> Option<[f64; 3]> {
    let n = entity.numbers(key)?;
    (n.len() == 3).then(|| [n[0], n[1], n[2]])
}

/// The entity's second tag (the first is always `x1`).
fn name_tag(entity: &Compound) -> String {
    entity
        .list("Tags")
        .unwrap_or_default()
        .iter()
        .filter_map(|t| match t {
            Tag::String(s) => Some(s.clone()),
            _ => None,
        })
        .find(|t| t != "x1")
        .unwrap_or_else(|| "?".to_owned())
}

/// A byte, short or int key as an integer.
fn int_of(entity: &Compound, key: &str) -> Option<i64> {
    entity.get(key).and_then(Tag::as_i64)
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
    /// Entity selectors read after every record.
    watch: Vec<String>,
}

impl<'a> Lab<'a> {
    fn new(s: TickScript<'a>, name: &str, dir: PathBuf) -> Self {
        Self {
            s: s.with_entities(EntityRender::PROJECTILES)
                .with_extras(RenderExtras::ALL),
            name: name.to_owned(),
            dir,
            timeline: String::new(),
            notes: String::new(),
            staged: BTreeMap::new(),
            watch: Vec::new(),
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

    /// A set-up command (not recorded); its answer goes to the timeline.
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

    /// A recorded summon of `entity` with tags `x1` and `tag` plus `nbt` (`,Key:value` pairs);
    /// returns the label.
    async fn summon(&mut self, tag: &str, entity: &str, at: [f64; 3], nbt: &str) -> Result<String> {
        let nbt = format!("{{Tags:[\"x1\",\"{tag}\"]{nbt}}}");
        let got = self.s.summon(tag, entity, at, &nbt).await?;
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

    /// Wall time with nothing stepped, recorded (players keep ticking).
    async fn idle(&mut self, label: &str, duration: Duration) -> Result<()> {
        let marks = self.s.begin();
        self.s.wait(duration).await?;
        self.s.end(label, &marks).await?;
        self.write_last().await
    }

    /// `who` uses its main-hand item looking at `yaw`/`pitch`, holds it for `hold` (none: an
    /// instant use) and releases it; recorded as one action.
    async fn use_item(
        &mut self,
        label: &str,
        who: &str,
        yaw: f32,
        pitch: f32,
        hold: Option<Duration>,
    ) -> Result<()> {
        let marks = self.s.begin();
        self.s
            .session(who)?
            .use_item(InteractionHand::MainHand, yaw, pitch)
            .await?;
        if let Some(hold) = hold {
            self.s.wait(hold).await?;
            release(self.s.session(who)?).await?;
        }
        self.s.end(label, &marks).await?;
        self.write_last().await
    }

    /// Several players use their main-hand items at once and release together after `hold`.
    async fn use_together(
        &mut self,
        label: &str,
        who: &[(&str, f32, f32)],
        hold: Duration,
    ) -> Result<()> {
        let marks = self.s.begin();
        for &(name, yaw, pitch) in who {
            self.s
                .session(name)?
                .use_item(InteractionHand::MainHand, yaw, pitch)
                .await?;
        }
        self.s.wait(hold).await?;
        for &(name, _, _) in who {
            release(self.s.session(name)?).await?;
        }
        self.s.end(label, &marks).await?;
        self.write_last().await
    }

    /// `who` uses its main-hand item on face `face` of `pos` (recorded).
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

    /// Writes the snapshot of `selector` to the timeline and the notes.
    async fn note_snapshot(&mut self, what: &str, selector: &str) -> Result<Vec<Compound>> {
        let entities = self.s.entities_nbt(selector).await?;
        if entities.is_empty() {
            self.note(&format!("{what}: none"));
        }
        for entity in &entities {
            self.note(&format!("{what}: {}", entity_text(entity, &KEYS)));
        }
        Ok(entities)
    }

    /// Writes the last record (every player's lines, the first player's timeline), stages its
    /// bodies and the watched entities.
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
        self.stage(index)?;
        for selector in self.watch.clone() {
            let lines = self.snapshot(&selector).await?;
            for line in lines {
                self.line(&format!("  snap {line}"));
            }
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

    /// Steps until a rendered line of any player contains `needle` (at most `max` steps);
    /// returns how many steps ran.
    async fn steps_until(&mut self, label: &str, needle: &str, max: u32) -> Result<u32> {
        for i in 1..=max {
            self.step(&format!("{label} {i}")).await?;
            if self.s.records().last().is_some_and(|r| {
                r.players
                    .iter()
                    .any(|p| p.lines.iter().chain(&p.early).any(|l| l.contains(needle)))
            }) {
                return Ok(i);
            }
        }
        self.note(&format!("{label}: {needle:?} not seen within {max} steps"));
        Ok(max)
    }

    /// The UUID of player `name` as SNBT (`[I;a,b,c,d]`).
    async fn uuid(&mut self, name: &str) -> Result<String> {
        let players = self
            .s
            .entities_nbt(&format!("@a[name={name},limit=1]"))
            .await?;
        let player = players.first().context("player not found")?;
        match player.get("UUID") {
            Some(Tag::IntArray(v)) if v.len() == 4 => {
                Ok(format!("[I;{},{},{},{}]", v[0], v[1], v[2], v[3]))
            }
            other => anyhow::bail!("UUID of {name}: {other:?}"),
        }
    }

    /// Every record's label and lines of `name` containing `needle`.
    fn find_lines(&self, name: &str, needle: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for record in self.s.records() {
            if let Some(player) = record.player(name) {
                for line in player.early.iter().chain(&player.lines) {
                    if line.contains(needle) {
                        out.push((record.label.clone(), line.clone()));
                    }
                }
            }
        }
        out
    }

    /// Notes every line of `name` containing one of `needles`.
    fn note_lines(&mut self, name: &str, needles: &[&str]) {
        for needle in needles {
            for (label, line) in self.find_lines(name, needle) {
                self.note(&format!("@{name} {needle:?} in {label:?}: {line}"));
            }
        }
    }
}

/// `player_action` `RELEASE_USE_ITEM` (sequence 0, as the client sends it).
async fn release(session: &mut Session) -> Result<()> {
    session
        .player_action(PlayerActionKind::ReleaseUseItem, p(0, 0, 0), 0, 0)
        .await
}

type Body<'l, 'a> = Pin<Box<dyn Future<Output = Result<()>> + 'l>>;

/// Starts a throwaway Paper with `setup`, joins `players`, runs `body` and stages the files
/// (also when the body fails), then fails the test on the body's error.
fn spike<F>(name: &str, setup: &TickSetup, players: &[&str], body: F)
where
    F: for<'l, 'a> FnOnce(&'l mut Lab<'a>) -> Body<'l, 'a>,
{
    let dir = staging_dir().join("m10b").join("x1").join(name);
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
        let _ = lab.cmd("difficulty normal").await;
        let _ = lab.cmd("gamerule natural_health_regeneration false").await;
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

/// Item SNBT for an entity's `Item` key.
fn item(id: &str, components: &str) -> String {
    if components.is_empty() {
        format!("{{id:\"minecraft:{id}\",count:1}}")
    } else {
        format!("{{id:\"minecraft:{id}\",count:1,components:{{{components}}}}}")
    }
}

/// `item replace entity <who> weapon.mainhand with <item>`.
fn hold(who: &str, item: &str) -> String {
    format!("item replace entity {who} weapon.mainhand with minecraft:{item}")
}

// =============================================================================================
// S1: trajectories
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S1); needs Docker"]
fn s1_trajectories() {
    spike("s1", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s1_body(lab))
    });
}

/// One traced projectile: its tag, entity type, start and extra NBT.
struct Traced {
    tag: &'static str,
    entity: &'static str,
    at: [f64; 3],
    nbt: String,
}

async fn s1_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 -6.5 0 0".to_owned(),
        "gamerule mob_griefing false".to_owned(),
    ])
    .await?;
    // Two water pools for the water lanes (z = 39 and 42), three deep, open above.
    lab.cmds(&[
        fill(p(-21, -63, 38), p(1, -58, 43), "stone"),
        fill(p(-20, -62, 39), p(0, -58, 39), "water"),
        fill(p(-20, -62, 42), p(0, -58, 42), "water"),
    ])
    .await?;
    let air = [1.0, 0.5, 0.0];
    let water = [1.0, 0.0, 0.0];
    let lane = |i: i32| f64::from(i * 3) + 0.5;
    let potion = |id: &str, potion: &str| {
        format!(
            ",Item:{}",
            item(
                id,
                &format!("\"minecraft:potion_contents\":{{potion:\"minecraft:{potion}\"}}")
            )
        )
    };
    let traced = vec![
        Traced {
            tag: "arrow",
            entity: "arrow",
            at: [-19.5, -55.0, lane(0)],
            nbt: format!(",Motion:{},crit:0b,pickup:0b", dlist(air)),
        },
        Traced {
            tag: "spectral_arrow",
            entity: "spectral_arrow",
            at: [-19.5, -55.0, lane(1)],
            nbt: format!(",Motion:{},crit:0b,pickup:0b", dlist(air)),
        },
        Traced {
            tag: "trident",
            entity: "trident",
            at: [-19.5, -55.0, lane(2)],
            nbt: format!(",Motion:{},pickup:0b", dlist(air)),
        },
        Traced {
            tag: "snowball",
            entity: "snowball",
            at: [-19.5, -58.0, lane(3)],
            nbt: format!(",Motion:{}", dlist(air)),
        },
        Traced {
            tag: "egg",
            entity: "egg",
            at: [-19.5, -58.0, lane(4)],
            nbt: format!(",Motion:{}", dlist(air)),
        },
        Traced {
            tag: "ender_pearl",
            entity: "ender_pearl",
            at: [-19.5, -58.0, lane(5)],
            nbt: format!(",Motion:{}", dlist(air)),
        },
        Traced {
            tag: "splash_potion",
            entity: "splash_potion",
            at: [-19.5, -58.0, lane(6)],
            nbt: format!(",Motion:{}{}", dlist(air), potion("splash_potion", "water")),
        },
        Traced {
            tag: "lingering_potion",
            entity: "lingering_potion",
            at: [-19.5, -58.0, lane(7)],
            nbt: format!(
                ",Motion:{}{}",
                dlist(air),
                potion("lingering_potion", "water")
            ),
        },
        Traced {
            tag: "experience_bottle",
            entity: "experience_bottle",
            at: [-19.5, -58.0, lane(8)],
            nbt: format!(",Motion:{}", dlist(air)),
        },
        Traced {
            tag: "small_fireball",
            entity: "small_fireball",
            at: [-19.5, -50.0, lane(9)],
            nbt: ",Motion:[0.1d,0.0d,0.0d],acceleration_power:0.05d".to_owned(),
        },
        Traced {
            tag: "fireball",
            entity: "fireball",
            at: [-19.5, -50.0, lane(10)],
            nbt: ",Motion:[0.1d,0.0d,0.0d],acceleration_power:0.05d,ExplosionPower:1b".to_owned(),
        },
        Traced {
            tag: "wind_charge",
            entity: "wind_charge",
            at: [-19.5, -50.0, lane(11)],
            nbt: ",Motion:[0.5d,0.0d,0.0d]".to_owned(),
        },
        Traced {
            tag: "firework",
            entity: "firework_rocket",
            at: [-19.5, -59.0, lane(12)],
            nbt: format!(
                ",Motion:[0.05d,0.1d,0.0d],LifeTime:30,FireworksItem:{}",
                item("firework_rocket", "")
            ),
        },
        Traced {
            tag: "arrow_water",
            entity: "arrow",
            at: [-19.5, -59.5, 39.5],
            nbt: format!(",Motion:{},crit:0b,pickup:0b", dlist(water)),
        },
        Traced {
            tag: "snowball_water",
            entity: "snowball",
            at: [-19.5, -59.5, 42.5],
            nbt: format!(",Motion:{}", dlist(water)),
        },
    ];
    let mut rows: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut meta: BTreeMap<String, String> = BTreeMap::new();
    for t in &traced {
        let label = lab.summon(t.tag, t.entity, t.at, &t.nbt).await?;
        meta.insert(
            t.tag.to_owned(),
            format!(
                "{} summoned at ({}, {}, {}) with {{{}}} (label {label})",
                t.entity,
                t.at[0],
                t.at[1],
                t.at[2],
                t.nbt.trim_start_matches(',')
            ),
        );
    }
    let record = |rows: &mut BTreeMap<String, Vec<String>>, tick: u32, all: &[Compound]| {
        for e in all {
            let (Some(pos), Some(motion)) = (vec3(e, "Pos"), vec3(e, "Motion")) else {
                continue;
            };
            let ground = int_of(e, "inGround")
                .or_else(|| int_of(e, "OnGround"))
                .unwrap_or(0);
            rows.entry(name_tag(e)).or_default().push(format!(
                "{tick} {} {} {} {} {} {} {ground}",
                pos[0], pos[1], pos[2], motion[0], motion[1], motion[2]
            ));
        }
    };
    let start = lab.s.entities_nbt("@e[tag=x1]").await?;
    record(&mut rows, 0, &start);
    for tick in 1..=45 {
        lab.step(&format!("trajectories {tick}")).await?;
        let all = lab.s.entities_nbt("@e[tag=x1]").await?;
        for e in &all {
            lab.line(&format!("  snap {}", entity_text(e, &KEYS)));
        }
        record(&mut rows, tick, &all);
    }
    for (tag, lines) in &rows {
        let mut text = String::new();
        let _ = writeln!(
            text,
            "# Paper 26.3-259, frozen flat world, one `tick step 1` per row (M10b W0 X1 S1)."
        );
        if let Some(m) = meta.get(tag) {
            let _ = writeln!(text, "# {m}");
        }
        let _ = writeln!(
            text,
            "# tick x y z vx vy vz ground: Pos and Motion after the tick (tick 0: as summoned), \
             ground = inGround (arrows, tridents) or OnGround; rows end when the entity is gone"
        );
        for line in lines {
            let _ = writeln!(text, "{line}");
        }
        fs::write(lab.dir.join(format!("trajectory.{tag}.txt")), text)?;
        lab.note(&format!(
            "{tag}: {} rows, last {}",
            lines.len(),
            lines.last().unwrap()
        ));
    }
    lab.note_lines(
        "Alpha",
        &[
            "sound ",
            "entity_event",
            "remove [",
            "level_event",
            "explode",
        ],
    );
    Ok(())
}

// =============================================================================================
// S3: arrow life, activation range, despawn invulnerability, falling out
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S3); needs Docker"]
fn s3_arrow_life() {
    spike("s3", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s3_body(lab))
    });
}

async fn s3_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 0.5 0 0".to_owned(),
        set(p(6, -60, 0), "stone"),
        set(p(6, -59, 0), "stone"),
        set(p(41, -60, 6), "stone"),
        set(p(41, -59, 6), "stone"),
    ])
    .await?;
    let down = ",Motion:[0.0d,-0.5d,0.0d],pickup:1b,crit:0b";
    lab.summon("near", "arrow", [3.5, -59.0, 0.5], down).await?;
    lab.summon("far", "arrow", [40.5, -59.0, 0.5], down).await?;
    lab.summon(
        "near_1150",
        "arrow",
        [3.5, -59.0, 3.5],
        &format!("{down},life:1150s"),
    )
    .await?;
    lab.summon(
        "far_1150",
        "arrow",
        [40.5, -59.0, 3.5],
        &format!("{down},life:1150s"),
    )
    .await?;
    lab.summon(
        "near_float",
        "arrow",
        [3.5, -55.0, -3.5],
        ",Motion:[0.0d,0.0d,0.0d],NoGravity:1b,pickup:1b",
    )
    .await?;
    lab.summon(
        "far_float",
        "arrow",
        [40.5, -55.0, -3.5],
        ",Motion:[0.0d,0.0d,0.0d],NoGravity:1b,pickup:1b",
    )
    .await?;
    lab.summon("near_fallout", "arrow", [6.5, -57.0, 0.5], down)
        .await?;
    lab.summon("far_fallout", "arrow", [41.5, -57.0, 6.5], down)
        .await?;
    lab.watch = vec!["@e[tag=x1]".to_owned()];
    lab.steps("land", 4).await?;
    lab.watch.clear();
    lab.run("to 50", 46).await?;
    lab.note_snapshot("t=50", "@e[tag=x1]").await?;
    lab.act("remove near support", &set(p(6, -59, 0), "air"))
        .await?;
    lab.act("remove far support", &set(p(41, -59, 6), "air"))
        .await?;
    lab.watch = vec![
        "@e[tag=near_fallout]".to_owned(),
        "@e[tag=far_fallout]".to_owned(),
    ];
    lab.steps("falling out", 8).await?;
    lab.watch.clear();
    lab.note_snapshot("t=58", "@e[tag=x1]").await?;
    let mut now = 58;
    for target in [100, 150, 199, 201, 250, 400] {
        lab.run(&format!("to {target}"), target - now).await?;
        now = target;
        let game = lab.s.game_time()?;
        lab.note(&format!("t={target}: game time {game}"));
        lab.note_snapshot(&format!("t={target}"), "@e[tag=x1]")
            .await?;
    }
    lab.note_lines("Alpha", &["sound ", "remove ["]);
    Ok(())
}

// =============================================================================================
// S4: arrows hitting players
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S4); needs Docker"]
fn s4_arrow_hits() {
    spike(
        "s4",
        &setup(&["Alpha"]),
        &["Alpha", "Bravo", "Charlie", "Delta"],
        |lab| Box::pin(s4_body(lab)),
    );
}

async fn s4_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "gamemode creative Bravo".to_owned(),
        "gamemode survival Charlie".to_owned(),
        "gamemode survival Delta".to_owned(),
        "tp Alpha 15.5 -60 -5.5 0 0".to_owned(),
        "tp Bravo 10.5 -60 0.5 90 0".to_owned(),
        "tp Charlie 20.5 -60 0.5 90 0".to_owned(),
        "tp Delta 30.5 -60 0.5 90 0".to_owned(),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(500)).await?;
    let alpha = lab.uuid("Alpha").await?;
    lab.note(&format!("Alpha UUID {alpha}"));
    let straight = ",Motion:[1.0d,0.0d,0.0d],NoGravity:1b,crit:0b";

    // a: a creative player (Bravo) — the hurt fails, the arrow bounces.
    lab.watch = vec!["@e[tag=creative]".to_owned()];
    lab.summon(
        "creative",
        "arrow",
        [8.0, -59.0, 0.5],
        &format!("{straight},pickup:1b,Owner:{alpha}"),
    )
    .await?;
    lab.steps("arrow at creative Bravo", 12).await?;

    // b: a survival player (Charlie), owner Alpha: game event 6, damage, arrow count.
    lab.watch = vec!["@e[tag=survival]".to_owned()];
    lab.summon(
        "survival",
        "arrow",
        [18.0, -59.0, 0.5],
        &format!("{straight},pickup:1b,Owner:{alpha}"),
    )
    .await?;
    lab.steps("arrow at survival Charlie", 6).await?;
    lab.watch.clear();
    lab.note_snapshot("Charlie after the hit", "@a[name=Charlie]")
        .await?;

    // b2: the same without an owner, faster (damage ceil(2 * 2) = 4), crit 1b.
    lab.idle("Charlie's frames run out", Duration::from_millis(1200))
        .await?;
    lab.watch = vec!["@e[tag=ownerless]".to_owned()];
    lab.summon(
        "ownerless",
        "arrow",
        [16.5, -59.0, 0.5],
        ",Motion:[2.0d,0.0d,0.0d],NoGravity:1b,crit:1b,pickup:0b",
    )
    .await?;
    lab.steps("ownerless crit arrow at Charlie", 4).await?;

    // c: Delta inside invulnerability frames: the arrow (damage 2) is summoned one tick away,
    // `/damage Delta 10` runs right before the step (players' frames count in real time).
    lab.watch = vec!["@e[tag=frames]".to_owned()];
    lab.summon(
        "frames",
        "arrow",
        [29.6, -59.0, 0.5],
        &format!("{straight},pickup:1b"),
    )
    .await?;
    lab.s.command("damage Delta 10").await?;
    lab.steps("arrow at Delta in frames", 12).await?;
    lab.watch.clear();

    // d: a slow arrow at creative Bravo (does a bounce that leaves it almost still drop it?).
    lab.watch = vec!["@e[tag=slow]".to_owned()];
    lab.summon(
        "slow",
        "arrow",
        [10.1, -59.0, 0.5],
        ",Motion:[0.05d,0.0d,0.0d],NoGravity:1b,pickup:1b",
    )
    .await?;
    lab.steps("slow arrow at Bravo", 10).await?;
    lab.watch.clear();
    lab.note_snapshot("items after the slow bounce", "@e[type=item]")
        .await?;

    // e: arrow count decay on Charlie (real time): about 20 * (30 - count) ticks.
    lab.idle("arrow count decay", Duration::from_secs(32))
        .await?;
    for who in ["Alpha", "Bravo", "Charlie", "Delta"] {
        lab.note_lines(
            who,
            &[
                "damage_event",
                "game_event",
                "set_health",
                "hurt_animation",
                "sound ",
                "entity_data @Charlie",
                "entity_data @Delta",
                "remove [",
            ],
        );
    }
    Ok(())
}

// =============================================================================================
// S5: bow draws
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S2, S5); needs Docker"]
fn s5_bow() {
    spike(
        "s5",
        &setup(&["Alpha", "Bravo"]),
        &["Alpha", "Bravo"],
        |lab| Box::pin(s5_body(lab)),
    );
}

async fn s5_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha".to_owned(),
        "gamemode creative Bravo".to_owned(),
        "tp Alpha 0.5 -60 0.5 -90 0".to_owned(),
        "tp Bravo -3.5 -60 3.5 0 0".to_owned(),
        hold("Alpha", "bow"),
        "item replace entity Alpha hotbar.8 with minecraft:arrow 64".to_owned(),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(500)).await?;
    for (i, ms) in [100_u64, 250, 500, 750, 1000, 1500].into_iter().enumerate() {
        let tag = format!("draw {ms} ms");
        lab.use_item(&tag, "Alpha", -90.0, -10.0, Some(Duration::from_millis(ms)))
            .await?;
        let arrows = lab
            .note_snapshot(&format!("{tag}: arrow"), "@e[type=arrow]")
            .await?;
        for arrow in &arrows {
            if let Some(m) = vec3(arrow, "Motion") {
                let speed = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt();
                lab.note(&format!("{tag}: speed {speed} (power {})", speed / 3.0));
            }
        }
        if i == 2 {
            // The first tracker passes after a shot.
            lab.steps(&format!("{tag} after"), 3).await?;
        }
        lab.cmd("kill @e[type=arrow]").await?;
        lab.s.wait(Duration::from_millis(300)).await?;
    }
    // Creative and Infinity shots: pickup 2 and no arrow used.
    lab.cmd("gamemode creative Alpha").await?;
    lab.use_item(
        "creative draw",
        "Alpha",
        -90.0,
        -10.0,
        Some(Duration::from_millis(1100)),
    )
    .await?;
    lab.note_snapshot("creative shot", "@e[type=arrow]").await?;
    lab.cmds(&[
        "kill @e[type=arrow]".to_owned(),
        "gamemode survival Alpha".to_owned(),
        hold(
            "Alpha",
            "bow[enchantments={infinity:1,power:5,punch:2,flame:1}]",
        ),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(300)).await?;
    lab.use_item(
        "infinity power punch flame draw",
        "Alpha",
        -90.0,
        -10.0,
        Some(Duration::from_millis(1100)),
    )
    .await?;
    lab.note_snapshot("infinity shot", "@e[type=arrow]").await?;
    // A use that is cancelled by switching slots (stop using without release).
    lab.cmd("kill @e[type=arrow]").await?;
    let marks = lab.s.begin();
    lab.s
        .session("Alpha")?
        .use_item(InteractionHand::MainHand, -90.0, -10.0)
        .await?;
    lab.s.wait(Duration::from_millis(400)).await?;
    lab.s.session("Alpha")?.set_carried_item(1).await?;
    lab.s.end("draw then hotbar change", &marks).await?;
    lab.write_last().await?;
    lab.note_lines(
        "Bravo",
        &["entity_data @Alpha", "equipment", "sound ", "add_entity"],
    );
    lab.note_lines("Alpha", &["entity_data @Alpha", "slot w0", "sound "]);
    Ok(())
}

// =============================================================================================
// S6: ender pearls
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S6); needs Docker"]
fn s6_pearl() {
    spike(
        "s6",
        &setup(&["Alpha", "Bravo", "Delta"]),
        &["Alpha", "Bravo"],
        |lab| Box::pin(s6_body(lab)),
    );
}

async fn s6_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha".to_owned(),
        "gamemode creative Bravo".to_owned(),
        "tp Alpha 0.5 -60 0.5 -90 0".to_owned(),
        "tp Bravo -3.5 -60 3.5 0 0".to_owned(),
        hold("Alpha", "ender_pearl 4"),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(500)).await?;
    lab.watch = vec!["@e[type=ender_pearl]".to_owned()];
    lab.use_item("pearl thrown", "Alpha", -90.0, 40.0, None)
        .await?;
    // A second use inside the 20-tick cooldown.
    lab.use_item("pearl during cooldown", "Alpha", -90.0, 40.0, None)
        .await?;
    lab.steps_until("pearl flight", "player_position", 40)
        .await?;
    lab.watch.clear();
    lab.steps("after the teleport", 2).await?;
    lab.idle("cooldown ends", Duration::from_millis(1500))
        .await?;
    lab.note_snapshot("Alpha after the teleport", "@a[name=Alpha]")
        .await?;

    // Relog with a pearl in flight: Delta (not in the script) throws straight up and quits.
    let addr = lab.s.server().addr();
    let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
    lab.cmds(&[
        "gamemode survival Delta".to_owned(),
        "tp Delta 10.5 -60 10.5 0 0".to_owned(),
        hold("Delta", "ender_pearl 2"),
    ])
    .await?;
    delta.pump_for(Duration::from_millis(800)).await?;
    let marks = lab.s.begin();
    delta
        .use_item(InteractionHand::MainHand, 0.0, -90.0)
        .await?;
    delta.pump_for(Duration::from_millis(300)).await?;
    lab.s.end("Delta throws straight up", &marks).await?;
    lab.write_last().await?;
    lab.note_snapshot("Delta's pearl", "@e[type=ender_pearl]")
        .await?;
    for i in 1..=3 {
        lab.step(&format!("Delta's pearl rises {i}")).await?;
        delta.pump_for(Duration::from_millis(50)).await?;
    }
    lab.note_snapshot("Delta's pearl before the quit", "@e[type=ender_pearl]")
        .await?;
    let marks = lab.s.begin();
    drop(delta.disconnect().await?);
    lab.s.wait(Duration::from_millis(1500)).await?;
    lab.s.end("Delta quits", &marks).await?;
    lab.write_last().await?;
    lab.note_snapshot("pearls while Delta is away", "@e[type=ender_pearl]")
        .await?;
    // The player file.
    let file = lab.dir.join("delta.dat");
    let uuid = offline_uuid("Delta");
    let copied = lab
        .s
        .server()
        .paper()
        .context("paper")?
        .copy_out(&format!("/data/world/players/data/{uuid}.dat"), &file);
    match copied {
        Ok(()) => match read_gzip_nbt(&file) {
            Ok(Some(player)) => {
                let keys: Vec<String> = player.iter().map(|(k, _)| k.to_owned()).collect();
                lab.note(&format!("Delta's file keys: {}", keys.join(", ")));
                for key in keys.iter().filter(|k| k.to_lowercase().contains("pearl")) {
                    lab.note(&format!(
                        "Delta's file {key}: {}",
                        player
                            .get(key)
                            .map_or_else(String::new, |t| format!("{t:?}"))
                    ));
                }
            }
            other => lab.note(&format!("Delta's file unreadable: {other:?}")),
        },
        Err(e) => lab.note(&format!("Delta's file not copied: {e:#}")),
    }
    let marks = lab.s.begin();
    let mut delta = Session::join_op(addr, "Delta", OPERATOR_LEVEL).await?;
    lab.s.wait(Duration::from_millis(1000)).await?;
    lab.s.end("Delta rejoins", &marks).await?;
    lab.write_last().await?;
    lab.note_snapshot("pearls after the rejoin", "@e[type=ender_pearl]")
        .await?;
    let before = delta.trace().packets.len();
    for i in 1..=80 {
        lab.step(&format!("Delta's pearl after rejoin {i}")).await?;
        delta.pump_for(Duration::from_millis(30)).await?;
        if lab.s.entities_nbt("@e[type=ender_pearl]").await?.is_empty() {
            lab.note(&format!("Delta's pearl gone after {i} steps"));
            break;
        }
    }
    delta.pump_for(Duration::from_millis(500)).await?;
    let teleports: Vec<String> = delta.trace().packets[before..]
        .iter()
        .filter(|p| p.id == cb::PLAYER_POSITION || p.id == cb::SET_HEALTH)
        .map(|p| format!("{} {}", p.name(), hex_short(&p.body)))
        .collect();
    lab.note(&format!("Delta received: {}", teleports.join(" | ")));
    lab.note_snapshot("Delta at the end", "@a[name=Delta]")
        .await?;
    drop(delta.disconnect().await?);
    lab.note_lines(
        "Alpha",
        &[
            "cooldown",
            "player_position",
            "damage_event",
            "set_health",
            "sound ",
            "remove [",
            "slot w0",
        ],
    );
    lab.note_lines(
        "Bravo",
        &["sound ", "add_entity", "remove [", "damage_event"],
    );
    Ok(())
}

fn hex_short(bytes: &[u8]) -> String {
    let mut text = String::new();
    for b in bytes.iter().take(48) {
        let _ = write!(text, "{b:02x}");
    }
    text
}

// =============================================================================================
// S7: wind charges
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S7); needs Docker"]
fn s7_wind_charge() {
    spike(
        "s7",
        &setup(&["Alpha", "Charlie"]),
        &["Alpha", "Bravo", "Charlie"],
        |lab| Box::pin(s7_body(lab)),
    );
}

async fn s7_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "gamemode survival Bravo".to_owned(),
        "gamemode survival Charlie".to_owned(),
        "tp Alpha 12.5 -60 -6.5 0 0".to_owned(),
        "tp Bravo 40.5 -60 0.5 0 0".to_owned(),
        "tp Charlie 30.5 -60 10.5 0 0".to_owned(),
        "gamerule mob_griefing true".to_owned(),
    ])
    .await?;
    // One block per lane at (x, -60, 0), x = 0, 3, 6, …
    let lanes: Vec<(&str, Vec<String>)> = vec![
        (
            "door",
            vec![
                set(p(0, -60, 0), "oak_door[half=lower,facing=north]"),
                set(p(0, -59, 0), "oak_door[half=upper,facing=north]"),
            ],
        ),
        (
            "trapdoor",
            vec![set(p(3, -60, 0), "oak_trapdoor[half=bottom,facing=north]")],
        ),
        (
            "gate",
            vec![set(p(6, -60, 0), "oak_fence_gate[facing=north]")],
        ),
        (
            "stone_button",
            vec![set(p(9, -60, 0), "stone_button[face=floor,facing=north]")],
        ),
        (
            "oak_button",
            vec![set(p(12, -60, 0), "oak_button[face=floor,facing=north]")],
        ),
        (
            "lever",
            vec![set(p(15, -60, 0), "lever[face=floor,facing=north]")],
        ),
        (
            "bell",
            vec![set(p(18, -60, 0), "bell[attachment=floor,facing=north]")],
        ),
        (
            "candle",
            vec![set(p(21, -60, 0), "candle[lit=true,candles=1]")],
        ),
        ("copper_bulb", vec![set(p(24, -60, 0), "copper_bulb")]),
        (
            "iron_door",
            vec![
                set(p(27, -60, 0), "iron_door[half=lower,facing=north]"),
                set(p(27, -59, 0), "iron_door[half=upper,facing=north]"),
            ],
        ),
    ];
    for (_, commands) in &lanes {
        lab.cmds(commands).await?;
    }
    for (i, (name, _)) in lanes.iter().enumerate() {
        let x = f64::from(i32::try_from(i).unwrap() * 3) + 0.5;
        lab.summon(
            &format!("wind_{name}"),
            "wind_charge",
            [x, -57.5, 0.5],
            ",Motion:[0.0d,-0.5d,0.0d]",
        )
        .await?;
        lab.steps_until(&format!("wind onto {name}"), "explode", 12)
            .await?;
        lab.step(&format!("after {name}")).await?;
    }
    // A cluster around (6, -60, 8): the charge lands on the grass at the centre.
    lab.cmds(&[
        set(p(7, -60, 8), "lever[face=floor,facing=east]"),
        set(p(5, -60, 8), "stone_button[face=floor,facing=west]"),
        set(p(6, -60, 9), "oak_trapdoor[half=bottom,facing=south]"),
        set(p(6, -60, 7), "candle[lit=true,candles=2]"),
        set(p(7, -60, 9), "oak_fence_gate[facing=south]"),
    ])
    .await?;
    lab.summon(
        "wind_cluster",
        "wind_charge",
        [6.5, -58.5, 8.5],
        ",Motion:[0.0d,-0.5d,0.0d]",
    )
    .await?;
    lab.steps_until("wind onto the cluster", "explode", 12)
        .await?;
    lab.steps("after the cluster", 2).await?;
    // A charge landing one block from survival Bravo.
    lab.summon(
        "wind_player",
        "wind_charge",
        [41.5, -58.5, 0.5],
        ",Motion:[0.0d,-0.5d,0.0d]",
    )
    .await?;
    lab.steps_until("wind beside Bravo", "explode", 12).await?;
    lab.steps("after Bravo", 2).await?;
    // Charlie throws one at the ground at its feet (cooldown 10, knockback on the thrower).
    lab.cmd(&hold("Charlie", "wind_charge 4")).await?;
    lab.s.wait(Duration::from_millis(400)).await?;
    lab.watch = vec!["@e[type=wind_charge]".to_owned()];
    lab.use_item("Charlie throws down", "Charlie", 0.0, 90.0, None)
        .await?;
    lab.steps_until("Charlie's charge", "explode", 10).await?;
    lab.watch.clear();
    lab.steps("after Charlie's charge", 2).await?;
    lab.idle("Charlie's cooldown", Duration::from_millis(1000))
        .await?;
    for who in ["Alpha", "Bravo", "Charlie"] {
        lab.note_lines(
            who,
            &[
                "explode",
                "block_update",
                "sound ",
                "level_event",
                "cooldown",
                "motion @",
                "projectile_power",
            ],
        );
    }
    Ok(())
}

// =============================================================================================
// S8: target blocks
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S8); needs Docker"]
fn s8_target() {
    spike("s8", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s8_body(lab))
    });
}

async fn s8_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 4.5 -60 -6.5 0 0".to_owned(),
    ])
    .await?;
    // Targets at (10, -59, z), z = 0, 2, …, 16; arrows flying +x hit the west face (x = 10) at
    // (y frac, z frac).
    let points = [
        (0.5, 0.5),
        (0.5, 0.75),
        (0.5, 0.95),
        (0.3, 0.5),
        (0.3, 0.75),
        (0.3, 0.95),
        (0.1, 0.5),
        (0.1, 0.75),
        (0.02, 0.98),
    ];
    for (i, _) in points.iter().enumerate() {
        let z = i32::try_from(i).unwrap() * 2;
        lab.cmd(&set(p(10, -59, z), "target")).await?;
    }
    lab.cmd(&set(p(10, -59, 20), "target")).await?;
    lab.cmd(&set(p(10, -59, 22), "target")).await?;
    for (i, (fy, fz)) in points.iter().enumerate() {
        let z = f64::from(i32::try_from(i).unwrap() * 2);
        lab.summon(
            &format!("t{i}"),
            "arrow",
            [8.6, -59.0 + fy, z + fz],
            ",Motion:[1.0d,0.0d,0.0d],NoGravity:1b,crit:0b",
        )
        .await?;
    }
    lab.summon(
        "snow",
        "snowball",
        [8.6, -58.5, 20.5],
        ",Motion:[1.0d,0.0d,0.0d],NoGravity:1b",
    )
    .await?;
    lab.summon(
        "first",
        "arrow",
        [8.6, -58.5, 22.5],
        ",Motion:[1.0d,0.0d,0.0d],NoGravity:1b,crit:0b",
    )
    .await?;
    lab.summon(
        "second",
        "arrow",
        [3.6, -58.2, 22.2],
        ",Motion:[1.0d,0.0d,0.0d],NoGravity:1b,crit:0b",
    )
    .await?;
    lab.steps("targets", 30).await?;
    lab.note_lines("Alpha", &["target", "sound ", "remove ["]);
    Ok(())
}

// =============================================================================================
// S9: firework explosions
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S9); needs Docker"]
fn s9_firework() {
    spike(
        "s9",
        &setup(&["Alpha"]),
        &["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"],
        |lab| Box::pin(s9_body(lab)),
    );
}

async fn s9_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 -8.5 0 0".to_owned(),
        // Survival players east of the rocket at (0.5, -60, 0.5): 1.5, 3, 4 and 5.5 blocks.
        "tp Bravo 2.0 -60 0.5 90 0".to_owned(),
        "tp Charlie 3.5 -60 0.5 90 0".to_owned(),
        "tp Delta 4.5 -60 0.5 90 0".to_owned(),
        "tp Foxtrot 6.0 -60 0.5 90 0".to_owned(),
        // Echo behind a stone wall at z = 2: 3.35 blocks away.
        fill(p(-1, -60, 2), p(4, -57, 2), "stone"),
        "tp Echo 2.0 -60 3.5 180 0".to_owned(),
    ])
    .await?;
    for who in ["Bravo", "Charlie", "Delta", "Echo", "Foxtrot"] {
        lab.cmd(&format!("gamemode survival {who}")).await?;
    }
    lab.s.wait(Duration::from_millis(800)).await?;
    for (round, explosions) in [
        (1, "{shape:\"small_ball\",colors:[I;16711680]}"),
        (
            2,
            "{shape:\"small_ball\"},{shape:\"large_ball\"},{shape:\"star\"}",
        ),
    ] {
        let rocket = item(
            "firework_rocket",
            &format!("\"minecraft:fireworks\":{{flight_duration:1,explosions:[{explosions}]}}"),
        );
        lab.watch = vec!["@e[type=firework_rocket]".to_owned()];
        lab.summon(
            &format!("rocket{round}"),
            "firework_rocket",
            [0.5, -60.0, 0.5],
            &format!(",LifeTime:2,Motion:[0.0d,0.0d,0.0d],FireworksItem:{rocket}"),
        )
        .await?;
        lab.steps_until(&format!("round {round}"), "entity_event E", 6)
            .await?;
        lab.watch.clear();
        lab.idle(
            &format!("round {round} settles"),
            Duration::from_millis(1500),
        )
        .await?;
        lab.cmd("effect give @a minecraft:instant_health 1 10 true")
            .await?;
        lab.s.wait(Duration::from_millis(1200)).await?;
    }
    // A rocket used on the ground by survival Foxtrot: its LifeTime and motion.
    lab.cmds(&[
        "tp Foxtrot -6.5 -60 -6.5 0 0".to_owned(),
        hold("Foxtrot", "firework_rocket 3"),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(600)).await?;
    for i in 0..3 {
        lab.use_on(
            &format!("Foxtrot uses a rocket {i}"),
            "Foxtrot",
            p(-7, -61, -4),
            1,
        )
        .await?;
        lab.note_snapshot(&format!("used rocket {i}"), "@e[type=firework_rocket]")
            .await?;
        lab.cmd("kill @e[type=firework_rocket]").await?;
    }
    for who in ["Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot"] {
        lab.note_lines(
            who,
            &[
                "damage_event",
                "set_health",
                "entity_event",
                "sound ",
                "slot w0",
            ],
        );
    }
    Ok(())
}

// =============================================================================================
// S10: crossbows
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S10); needs Docker"]
fn s10_crossbow() {
    spike(
        "s10",
        &setup(&["Alpha", "Bravo", "Charlie"]),
        &["Alpha", "Bravo", "Charlie"],
        |lab| Box::pin(s10_body(lab)),
    );
}

async fn s10_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha".to_owned(),
        "gamemode survival Bravo".to_owned(),
        "gamemode creative Charlie".to_owned(),
        "tp Alpha 0.5 -60 0.5 -90 0".to_owned(),
        "tp Bravo 0.5 -60 4.5 -90 0".to_owned(),
        "tp Charlie -4.5 -60 2.5 -90 0".to_owned(),
        hold("Alpha", "crossbow"),
        hold("Bravo", "crossbow"),
        "item replace entity Alpha hotbar.8 with minecraft:arrow 64".to_owned(),
        "item replace entity Bravo hotbar.8 with minecraft:arrow 64".to_owned(),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(600)).await?;
    // Two players charging at once.
    lab.use_together(
        "Alpha and Bravo charge together",
        &[("Alpha", -90.0, 0.0), ("Bravo", -90.0, 0.0)],
        Duration::from_millis(1700),
    )
    .await?;
    // Alpha alone, for the sound timing of one charge.
    lab.use_item("Alpha shoots", "Alpha", -90.0, 0.0, None)
        .await?;
    lab.note_snapshot("Alpha's crossbow arrow", "@e[type=arrow]")
        .await?;
    lab.cmd("kill @e[type=arrow]").await?;
    lab.use_item(
        "Alpha charges alone",
        "Alpha",
        -90.0,
        0.0,
        Some(Duration::from_millis(1700)),
    )
    .await?;
    lab.use_item("Alpha shoots again", "Alpha", -90.0, 0.0, None)
        .await?;
    lab.cmd("kill @e[type=arrow]").await?;
    // A partial charge.
    lab.use_item(
        "partial charge",
        "Alpha",
        -90.0,
        0.0,
        Some(Duration::from_millis(500)),
    )
    .await?;
    // Quick Charge III: 10 ticks.
    lab.cmd(&hold("Alpha", "crossbow[enchantments={quick_charge:3}]"))
        .await?;
    lab.s.wait(Duration::from_millis(300)).await?;
    lab.use_item(
        "quick charge III",
        "Alpha",
        -90.0,
        0.0,
        Some(Duration::from_millis(800)),
    )
    .await?;
    lab.use_item("quick charge shot", "Alpha", -90.0, 0.0, None)
        .await?;
    lab.cmd("kill @e[type=arrow]").await?;
    // Multishot.
    lab.cmd(&hold(
        "Alpha",
        "crossbow[enchantments={multishot:1,piercing:2}]",
    ))
    .await?;
    lab.s.wait(Duration::from_millis(300)).await?;
    lab.use_item(
        "multishot charge",
        "Alpha",
        -90.0,
        0.0,
        Some(Duration::from_millis(1700)),
    )
    .await?;
    lab.use_item("multishot shot", "Alpha", -90.0, 0.0, None)
        .await?;
    lab.note_snapshot("multishot arrows", "@e[type=arrow]")
        .await?;
    lab.cmd("kill @e[type=arrow]").await?;
    // A crossbow already charged with a firework rocket.
    lab.cmd(&hold(
        "Alpha",
        "crossbow[charged_projectiles=[{id:\"minecraft:firework_rocket\",count:1,components:{\"minecraft:fireworks\":{flight_duration:1,explosions:[{shape:\"small_ball\"}]}}}]]",
    ))
    .await?;
    lab.s.wait(Duration::from_millis(300)).await?;
    lab.use_item("firework shot", "Alpha", -90.0, 0.0, None)
        .await?;
    lab.note_snapshot("crossbow firework", "@e[type=firework_rocket]")
        .await?;
    lab.steps("firework flight", 3).await?;
    for who in ["Alpha", "Bravo", "Charlie"] {
        lab.note_lines(who, &["sound ", "slot w0", "entity_data @", "add_entity"]);
    }
    Ok(())
}

// =============================================================================================
// S11 and S13: splash water, lingering potions and area effect clouds
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S11, S13); needs Docker"]
fn s11_splash_and_cloud() {
    spike("s11", &setup(&["Alpha"]), &["Alpha", "Bravo"], |lab| {
        Box::pin(s11_body(lab))
    });
}

async fn s11_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "gamemode survival Bravo".to_owned(),
        "tp Alpha -6.5 -60 0.5 -90 0".to_owned(),
        "tp Bravo 0.5 -60 0.5 0 0".to_owned(),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(500)).await?;
    // Bravo stands in fire; more fire, a lit campfire and lit candles around the impact.
    lab.cmds(&[
        set(p(0, -60, 0), "fire"),
        set(p(2, -60, 0), "fire"),
        set(p(1, -60, 2), "fire"),
        set(p(3, -60, 1), "fire"),
        set(p(1, -60, -2), "campfire[lit=true]"),
        set(p(2, -60, 2), "candle[lit=true,candles=3]"),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(1500)).await?;
    lab.note_snapshot("Bravo burning", "@a[name=Bravo]").await?;
    let water = format!(
        ",Motion:[0.0d,-0.5d,0.0d],Item:{}",
        item(
            "splash_potion",
            "\"minecraft:potion_contents\":{potion:\"minecraft:water\"}"
        )
    );
    lab.summon("splash", "splash_potion", [1.5, -58.5, 0.5], &water)
        .await?;
    lab.steps_until("splash falls", "level_event", 8).await?;
    lab.steps("after the splash", 3).await?;
    lab.idle("Bravo after the splash", Duration::from_millis(800))
        .await?;

    // S13: a lingering strength potion lands at Bravo's feet.
    lab.cmds(&[
        fill(p(-3, -60, -3), p(4, -58, 4), "air"),
        "tp Bravo 0.5 -60 0.5 0 0".to_owned(),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(600)).await?;
    let strength = format!(
        ",Motion:[0.0d,-0.5d,0.0d],Item:{}",
        item(
            "lingering_potion",
            "\"minecraft:potion_contents\":{potion:\"minecraft:strength\"}"
        )
    );
    lab.summon(
        "lingering",
        "lingering_potion",
        [1.5, -58.5, 0.5],
        &strength,
    )
    .await?;
    lab.steps_until("lingering falls", "area_effect_cloud", 8)
        .await?;
    lab.watch = vec!["@e[type=area_effect_cloud]".to_owned()];
    lab.steps("cloud", 45).await?;
    lab.watch.clear();
    lab.run("cloud to 200", 150).await?;
    lab.note_snapshot("cloud at 200", "@e[type=area_effect_cloud]")
        .await?;
    lab.note_snapshot("Bravo's effects", "@a[name=Bravo]")
        .await?;
    lab.cmd("kill @e[type=area_effect_cloud]").await?;
    // A lingering water potion (Paper: no cloud without effects).
    let water = format!(
        ",Motion:[0.0d,-0.5d,0.0d],Item:{}",
        item(
            "lingering_potion",
            "\"minecraft:potion_contents\":{potion:\"minecraft:water\"}"
        )
    );
    lab.summon(
        "lingering_water",
        "lingering_potion",
        [3.5, -58.5, 3.5],
        &water,
    )
    .await?;
    lab.steps_until("lingering water falls", "level_event", 8)
        .await?;
    lab.steps("after lingering water", 2).await?;
    lab.note_snapshot("clouds after lingering water", "@e[type=area_effect_cloud]")
        .await?;
    for who in ["Alpha", "Bravo"] {
        lab.note_lines(
            who,
            &[
                "block_update",
                "level_event",
                "sound ",
                "entity_data @Bravo",
                "effect @",
                "add_entity",
                "remove [",
            ],
        );
    }
    Ok(())
}

// =============================================================================================
// S12: thrown items
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S2, S12); needs Docker"]
fn s12_throws() {
    spike(
        "s12",
        &setup(&["Alpha", "Bravo"]),
        &["Alpha", "Bravo"],
        |lab| Box::pin(s12_body(lab)),
    );
}

async fn s12_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha".to_owned(),
        "gamemode creative Bravo".to_owned(),
        "tp Alpha 0.5 -60 0.5 -90 0".to_owned(),
        "tp Bravo -3.5 -60 3.5 0 0".to_owned(),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(500)).await?;
    let throws: [(&str, &str); 7] = [
        ("snowball", "snowball 3"),
        ("egg", "egg 3"),
        ("ender_pearl", "ender_pearl 3"),
        ("experience_bottle", "experience_bottle 3"),
        (
            "splash_potion",
            "splash_potion[potion_contents={potion:\"minecraft:water\"}]",
        ),
        (
            "lingering_potion",
            "lingering_potion[potion_contents={potion:\"minecraft:strength\"}]",
        ),
        ("wind_charge", "wind_charge 3"),
    ];
    // Yaw -90 faces +x; pitch -20 aims 20 degrees up.
    for (kind, given) in throws {
        lab.cmd(&hold("Alpha", given)).await?;
        lab.s.wait(Duration::from_millis(400)).await?;
        lab.use_item(&format!("throw {kind}"), "Alpha", -90.0, -20.0, None)
            .await?;
        let spawned = lab
            .note_snapshot(&format!("{kind} as thrown"), &format!("@e[type={kind}]"))
            .await?;
        if let Some(e) = spawned.first()
            && let (Some(pos), Some(m)) = (vec3(e, "Pos"), vec3(e, "Motion"))
        {
            let speed = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt();
            lab.note(&format!(
                "{kind}: spawn ({}, {}, {}) motion ({}, {}, {}) speed {speed}",
                pos[0], pos[1], pos[2], m[0], m[1], m[2]
            ));
        }
        lab.steps(&format!("{kind} first ticks"), 2).await?;
        lab.cmd(&format!("kill @e[type={kind}]")).await?;
        lab.idle(&format!("{kind} cooldown"), Duration::from_millis(1200))
            .await?;
    }
    lab.note_snapshot("Alpha at the end", "@a[name=Alpha]")
        .await?;
    lab.note_lines("Alpha", &["cooldown", "slot w0", "sound ", "add_entity"]);
    lab.note_lines("Bravo", &["sound ", "add_entity", "equipment", "animate"]);
    Ok(())
}

// =============================================================================================
// S14: tridents
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S14); needs Docker"]
fn s14_trident() {
    spike(
        "s14",
        &setup(&["Alpha", "Bravo"]),
        &["Alpha", "Bravo", "Charlie"],
        |lab| Box::pin(s14_body(lab)),
    );
}

async fn s14_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha".to_owned(),
        "gamemode survival Bravo".to_owned(),
        "gamemode creative Charlie".to_owned(),
        "tp Alpha 0.5 -60 0.5 -90 0".to_owned(),
        "tp Bravo 6.5 -60 0.5 90 0".to_owned(),
        "tp Charlie 0.5 -60 -6.5 0 0".to_owned(),
        hold("Alpha", "trident"),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(600)).await?;
    // A short hold (< 10 ticks): no throw.
    lab.use_item(
        "short hold",
        "Alpha",
        -90.0,
        0.0,
        Some(Duration::from_millis(300)),
    )
    .await?;
    // Thrown at Bravo.
    lab.watch = vec!["@e[type=trident]".to_owned()];
    lab.use_item(
        "trident thrown",
        "Alpha",
        -90.0,
        0.0,
        Some(Duration::from_millis(700)),
    )
    .await?;
    lab.steps_until("trident flight", "damage_event", 6).await?;
    lab.steps("trident after the hit", 25).await?;
    lab.watch.clear();
    lab.note_snapshot("trident on the ground", "@e[type=trident]")
        .await?;
    // Picked up by Alpha walking onto it (teleported there).
    let tridents = lab.s.entities_nbt("@e[type=trident]").await?;
    if let Some([x, _, z]) = tridents.first().and_then(|t| vec3(t, "Pos")) {
        lab.act("Alpha onto the trident", &format!("tp Alpha {x} -60 {z}"))
            .await?;
        lab.idle("pickup", Duration::from_millis(800)).await?;
    }
    // Loyalty III thrown at the ground.
    lab.cmds(&[
        "kill @e[type=trident]".to_owned(),
        "tp Alpha 0.5 -60 0.5 -90 0".to_owned(),
        hold("Alpha", "trident[enchantments={loyalty:3}]"),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(600)).await?;
    lab.watch = vec!["@e[type=trident]".to_owned()];
    lab.use_item(
        "loyalty thrown",
        "Alpha",
        0.0,
        50.0,
        Some(Duration::from_millis(700)),
    )
    .await?;
    for i in 1..=60 {
        lab.step(&format!("loyalty {i}")).await?;
        if lab.s.entities_nbt("@e[type=trident]").await?.is_empty() {
            lab.note(&format!("loyalty trident gone after {i} steps"));
            break;
        }
    }
    lab.watch.clear();
    lab.idle("after loyalty", Duration::from_millis(500))
        .await?;
    // Riptide in water.
    lab.cmds(&[
        set(p(10, -60, 10), "water"),
        "tp Alpha 10.5 -60 10.5 0 0".to_owned(),
        hold("Alpha", "trident[enchantments={riptide:2}]"),
    ])
    .await?;
    lab.s.wait(Duration::from_millis(800)).await?;
    lab.use_item(
        "riptide",
        "Alpha",
        0.0,
        -30.0,
        Some(Duration::from_millis(700)),
    )
    .await?;
    lab.idle("after riptide", Duration::from_millis(1500))
        .await?;
    for who in ["Alpha", "Bravo", "Charlie"] {
        lab.note_lines(
            who,
            &[
                "sound",
                "damage_event",
                "set_health",
                "take ",
                "slot w0",
                "entity_data @Alpha",
                "add_entity",
                "remove [",
            ],
        );
    }
    Ok(())
}

// =============================================================================================
// S15: dispensers
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b W0 S15); needs Docker"]
fn s15_dispensers() {
    spike("s15", &setup(&["Alpha"]), &["Alpha"], |lab| {
        Box::pin(s15_body(lab))
    });
}

async fn s15_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha".to_owned(),
        "tp Alpha 0.5 -60 -6.5 0 0".to_owned(),
    ])
    .await?;
    let firework = "{id:\"minecraft:firework_rocket\",count:2,components:{\"minecraft:fireworks\":{flight_duration:1}}}";
    let loads = [
        ("arrow", "{id:\"minecraft:arrow\",count:2}".to_owned()),
        ("snowball", "{id:\"minecraft:snowball\",count:2}".to_owned()),
        ("fire_charge", "{id:\"minecraft:fire_charge\",count:2}".to_owned()),
        ("firework_rocket", firework.to_owned()),
        (
            "splash_potion",
            "{id:\"minecraft:splash_potion\",count:1,components:{\"minecraft:potion_contents\":{potion:\"minecraft:water\"}}}".to_owned(),
        ),
        ("egg", "{id:\"minecraft:egg\",count:2}".to_owned()),
    ];
    for (i, (name, stack)) in loads.iter().enumerate() {
        let z = i32::try_from(i).unwrap() * 3;
        let flat = &stack[1..stack.len() - 1];
        lab.cmd(&format!(
            "setblock 0 -60 {z} minecraft:dispenser[facing=east]{{Items:[{{Slot:0b,{flat}}}]}}"
        ))
        .await?;
        let data = lab.s.block_data(p(0, -60, z)).await?;
        lab.note(&format!("{name} dispenser: {data:?}"));
    }
    for (i, (name, _)) in loads.iter().enumerate() {
        let z = i32::try_from(i).unwrap() * 3;
        lab.act(
            &format!("power the {name} dispenser"),
            &set(p(-1, -60, z), "redstone_block"),
        )
        .await?;
        let kind = match *name {
            "fire_charge" => "small_fireball",
            other => other,
        };
        lab.watch = vec![format!("@e[type={kind}]")];
        lab.steps_until(&format!("{name} dispenser"), "add_entity", 6)
            .await?;
        lab.steps(&format!("{name} after"), 2).await?;
        lab.watch.clear();
        lab.cmd(&format!("kill @e[type={kind}]")).await?;
    }
    lab.note_lines(
        "Alpha",
        &["level_event", "sound ", "add_entity", "block_update"],
    );
    Ok(())
}
