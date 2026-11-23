//! M10 W0b X2: the living Paper spikes S9–S15 of the M10 design
//! (`reference/m10-research/M10-DESIGN.md` §3 W0b; the research is `damage.md` §7): death and
//! respawn, the `set_health` cadence, the death packet order, contact damage, scripted falls,
//! status effects and eating.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test, players at the
//! real 20 TPS (players are never frozen, so nothing here uses `/tick freeze`).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only --no-capture -j 1 -E 'test(/^paper_m10_living::/)'
//! ```
//!
//! Every test writes its report to `target/fixture-staging/m10-x2/<test>.txt` (and prints it):
//! one section per case with the timeline of every player (milliseconds since the crew joined,
//! one decoded line per packet, see `plank_testkit::living_cases`). The raw bodies of the living
//! packets of each case go to `target/fixture-staging/m10-x2/<test>/<case>/`, from which the
//! golden fixtures under `tests/fixtures/26.3/m10/x2/` were copied. The answers are in
//! `reference/m10-research/spikes-m10-x2.md`.
//!
//! * [`s9_death_respawn`]: Alpha dies (`kill`) while Bravo watches; respawns at the world spawn,
//!   with `player_loaded` held back (damage in the load window), at a plain `/spawnpoint`, at a
//!   bed, at a missing bed, at an overworld anchor, at a charged anchor in the nether, and with
//!   `immediate_respawn`.
//! * [`s10_set_health`]: the join, a hurt, instant health, regeneration, hunger (food and
//!   saturation decrements), natural regeneration and starvation.
//! * [`s11_death_order`]: a full inventory, armor, experience and an open chest; then
//!   `keep_inventory`, `show_death_messages false`, a plain fall death and a ladder fall death.
//! * [`s12_contact`]: fire, soul fire, lava, cactus, sweet berry bush (still and moving), magma
//!   (sneaking and not), lit campfire, powder snow (with and without leather boots), water and
//!   rain extinguishing, drowning, suffocation in sand and glass, the void in creative.
//! * [`s13_falls`]: 3, 4, 10 and 23.5 blocks onto stone, hay, slime, a bed, water, honey, powder
//!   snow and an upward pointed dripstone; the landing move's own delta; Feather Falling IV;
//!   `fall_damage false`; creative; sneaking onto slime.
//! * [`s14_effects`]: `/effect give` flags, an infinite effect, the 600-tick refresh, the hidden
//!   chain, absorption removal, poison at low health, instant health and damage, a totem in each
//!   hand, weaving on death, and the order of two effects ticking together across restarts.
//! * [`s15_eating`]: bread from food 10, a release mid-use, golden apple, chorus fruit, honey
//!   bottle, milk, suspicious stew, a cake slice and an ender pearl's cooldown.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear research scripts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation
)]

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use plank_protocol::packets::play::{InteractionHand, input_flags};
use plank_testkit::fixtures::staging_dir;
use plank_testkit::living_cases::{LivingCrew, LivingPlayer, LoadedPolicy, Marks, RespawnPolicy};
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup};
use plank_types::BlockPos;

const SECOND: Duration = Duration::from_secs(1);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn secs(s: f64) -> Duration {
    Duration::from_secs_f64(s)
}

// =============================================================================================
// Reports
// =============================================================================================

/// A test's report: printed as it grows, written to the staging folder at the end (also when
/// the test fails).
struct Notes {
    name: String,
    text: String,
}

impl Notes {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            text: String::new(),
        }
    }

    fn line(&mut self, text: impl AsRef<str>) {
        println!("{}", text.as_ref());
        let _ = writeln!(self.text, "{}", text.as_ref());
    }

    fn dir() -> PathBuf {
        staging_dir().join("m10-x2")
    }

    fn save(&self) {
        let dir = Self::dir();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}.txt", self.name)), &self.text).unwrap();
    }

    /// One case: the timeline of each of `names` since `marks`, and their living bodies saved
    /// under `<test>/<case>/`.
    fn case(&mut self, crew: &LivingCrew, marks: &Marks, case: &str, names: &[&str]) {
        self.line(format!("\n=== {case} (t={} ms)", crew.now_ms()));
        let bodies = Self::dir().join(&self.name).join(case);
        for name in names {
            self.line(format!("--- {name}"));
            for line in crew.timeline(marks, name).unwrap() {
                self.line(format!("  {line}"));
            }
            crew.save_bodies(marks, name, &bodies, 64).unwrap();
        }
    }
}

/// Runs `body` with the notes saved whatever happens.
fn with_notes(name: &str, body: impl FnOnce(&mut Notes) -> Result<()>) {
    let mut notes = Notes::new(name);
    let result = body(&mut notes);
    if let Err(e) = &result {
        notes.line(format!("FAILED: {e:#}"));
    }
    notes.save();
    result.unwrap();
}

/// A throwaway Paper (flat, no structures, operators Alpha and Bravo) with difficulty normal.
fn server() -> Result<TickServer> {
    let setup = TickSetup::default().with_operators(&["Alpha", "Bravo"]);
    let server = TickServer::start(Kind::Paper, &setup)?;
    let mut rcon = server.connect()?;
    for command in [
        "difficulty normal",
        "gamerule natural_health_regeneration false",
    ] {
        println!("`{command}`: {}", rcon.command(command)?.trim());
    }
    Ok(server)
}

/// Builds a scene with RCON once the crew is online (chunks load only around players; a
/// force-loaded chunk loads asynchronously), retrying a command while its area is not loaded.
async fn build(crew: &mut LivingCrew, notes: &mut Notes, commands: &[&str]) -> Result<()> {
    for command in commands {
        let mut answer = String::new();
        for _ in 0..40 {
            answer = crew.rcon(command).await?;
            if !answer.contains("not loaded") {
                break;
            }
            crew.pump(secs(0.25)).await?;
        }
        notes.line(format!("build `{command}`: {}", answer.trim()));
    }
    Ok(())
}

/// Runs RCON commands during a script and notes the answers.
async fn run(crew: &mut LivingCrew, notes: &mut Notes, commands: &[&str]) -> Result<()> {
    for command in commands {
        let answer = crew.rcon(command).await?;
        notes.line(format!(
            "rcon `{command}` @{}: {}",
            crew.now_ms(),
            answer.trim()
        ));
    }
    Ok(())
}

/// Full health again (instant health V), no effects left but the ones `keep` names.
async fn heal(crew: &mut LivingCrew, name: &str) -> Result<()> {
    crew.rcon(&format!("effect give {name} minecraft:instant_health 1 5"))
        .await?;
    crew.pump(secs(0.6)).await
}

/// Between S12 scenes: extinguished in the water hole at (32, -62, 10), full health, no effects.
async fn reset_contact(crew: &mut LivingCrew, name: &str) -> Result<()> {
    crew.teleport(name, 32.5, -62.0, 10.5).await?;
    crew.pump(secs(0.5)).await?;
    crew.rcon(&format!("effect clear {name}")).await?;
    heal(crew, name).await
}

/// The health values of the `set_health`s `name` received since `marks`.
fn healths(crew: &LivingCrew, marks: &Marks, name: &str) -> Vec<String> {
    crew.timeline(marks, name)
        .unwrap()
        .iter()
        .filter_map(|l| {
            let rest = l.split_once("set_health ")?.1;
            Some(rest.split(" sat").next().unwrap_or(rest).to_owned())
        })
        .collect()
}

/// Drains food with hunger until the food level is at most `target`.
async fn drain_food(
    crew: &mut LivingCrew,
    notes: &mut Notes,
    name: &str,
    target: i32,
) -> Result<()> {
    let food = |crew: &LivingCrew| {
        crew.get(name)
            .ok()
            .and_then(LivingPlayer::last_set_health)
            .map_or(20, |h| h.food.0)
    };
    if food(crew) <= target {
        return Ok(());
    }
    crew.rcon(&format!("effect give {name} minecraft:hunger 60 255"))
        .await?;
    let index = crew
        .players()
        .iter()
        .position(|p| p.name() == name)
        .unwrap();
    crew.pump_until(Duration::from_secs(60), &mut |players| {
        players[index]
            .last_set_health()
            .is_some_and(|h| h.food.0 <= target)
    })
    .await?;
    crew.rcon(&format!("effect clear {name} minecraft:hunger"))
        .await?;
    crew.pump(secs(0.5)).await?;
    notes.line(format!(
        "drained {name} to {:?}",
        crew.get(name)?.last_set_health()
    ));
    Ok(())
}

/// Waits until `name` is dead (a `set_health` of 0 or less) or `timeout` elapses.
async fn until_dead(crew: &mut LivingCrew, name: &str, timeout: Duration) -> Result<bool> {
    let index = crew
        .players()
        .iter()
        .position(|p| p.name() == name)
        .unwrap();
    crew.pump_until(timeout, &mut |players| players[index].is_dead())
        .await
}

/// Respawns a dead `name` and waits until it loaded again.
async fn respawn(crew: &mut LivingCrew, name: &str) -> Result<()> {
    crew.player(name)?.respawn().await?;
    let index = crew
        .players()
        .iter()
        .position(|p| p.name() == name)
        .unwrap();
    crew.pump_until(Duration::from_secs(20), &mut |players| {
        let p = &players[index];
        !p.is_dead() && (p.is_loaded() || p.loaded == LoadedPolicy::Hold)
    })
    .await?;
    crew.pump(SECOND).await
}

// =============================================================================================
// S9: death and respawn
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S9)"]
fn s9_death_respawn() {
    with_notes("s9_death_respawn", |notes| {
        let server = server()?;
        runtime().block_on(async {
            let mut crew = LivingCrew::join(&server, &["Alpha", "Bravo"]).await?;
            build(&mut crew, notes, &[
                "setblock 6 -60 6 minecraft:red_bed[facing=south,part=foot]",
                "setblock 6 -60 7 minecraft:red_bed[facing=south,part=head]",
                "setblock 12 -60 12 minecraft:respawn_anchor[charges=2]",
            ]).await?;
            crew.teleport("Bravo", 3.5, -60.0, 0.5).await?;
            crew.pump(SECOND).await?;

            // 1. World spawn: the body stays watched for 3 s, then the respawn.
            let m = crew.marks();
            run(&mut crew, notes, &["kill Alpha"]).await?;
            crew.pump(secs(3.0)).await?;
            notes.case(&crew, &m, "world_spawn_death", &["Alpha", "Bravo"]);
            let m = crew.marks();
            respawn(&mut crew, "Alpha").await?;
            crew.pump(secs(2.0)).await?;
            notes.case(&crew, &m, "world_spawn_respawn", &["Alpha", "Bravo"]);

            // 2. The load window: no player_loaded after the respawn.
            run(&mut crew, notes, &["kill Alpha"]).await?;
            crew.pump(SECOND).await?;
            crew.player("Alpha")?.loaded = LoadedPolicy::Hold;
            let m = crew.marks();
            respawn(&mut crew, "Alpha").await?;
            run(&mut crew, notes, &["damage Alpha 2 minecraft:generic"]).await?;
            crew.pump(secs(1.0)).await?;
            run(&mut crew, notes, &["damage Alpha 2 minecraft:generic"]).await?;
            crew.pump(secs(2.5)).await?;
            // Past 60 ticks without player_loaded.
            run(&mut crew, notes, &["damage Alpha 2 minecraft:generic"]).await?;
            crew.pump(SECOND).await?;
            crew.player("Alpha")?.send_loaded().await?;
            crew.player("Alpha")?.loaded = LoadedPolicy::Auto;
            crew.pump(SECOND).await?;
            run(&mut crew, notes, &["damage Alpha 2 minecraft:generic"]).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "load_window", &["Alpha"]);

            // 3. A plain /spawnpoint with an angle.
            run(&mut crew, notes, &["spawnpoint Alpha 10 -60 10 90 0", "kill Alpha"]).await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            respawn(&mut crew, "Alpha").await?;
            notes.case(&crew, &m, "spawnpoint_plain", &["Alpha", "Bravo"]);

            // 4. A bed.
            run(&mut crew, notes, &["spawnpoint Alpha 6 -60 6", "kill Alpha"]).await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            respawn(&mut crew, "Alpha").await?;
            notes.case(&crew, &m, "bed", &["Alpha"]);

            // 5. The bed is gone.
            run(
                &mut crew,
                notes,
                &[
                    "setblock 6 -60 7 minecraft:air",
                    "setblock 6 -60 6 minecraft:air",
                    "kill Alpha",
                ],
            )
            .await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            respawn(&mut crew, "Alpha").await?;
            notes.case(&crew, &m, "missing_bed", &["Alpha"]);

            // 6. A charged anchor in the overworld.
            run(&mut crew, notes, &["spawnpoint Alpha 12 -60 12", "kill Alpha"]).await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            respawn(&mut crew, "Alpha").await?;
            run(&mut crew, notes, &[
                "execute if block 12 -60 12 minecraft:respawn_anchor[charges=2] run say overworld anchor still 2",
            ])
            .await?;
            notes.case(&crew, &m, "anchor_overworld", &["Alpha"]);

            // 7. (A charged anchor in the nether needs `allow-nether`, which throwaways turn off.)
            run(
                &mut crew,
                notes,
                &[
                    "spawnpoint Alpha 0 -60 0",
                    "tp Alpha 0.5 -60 0.5",
                ],
            )
            .await?;
            crew.pump(secs(3.0)).await?;

            // 8. immediate_respawn.
            crew.player("Alpha")?.respawn = RespawnPolicy::Immediate;
            let m = crew.marks();
            run(&mut crew, notes, &["gamerule immediate_respawn true"]).await?;
            crew.pump(SECOND).await?;
            run(&mut crew, notes, &["kill Alpha"]).await?;
            crew.pump(secs(3.0)).await?;
            run(&mut crew, notes, &["gamerule immediate_respawn false"]).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "immediate_respawn", &["Alpha", "Bravo"]);
            crew.finish();
            Ok(())
        })
    });
}

// =============================================================================================
// S10: set_health cadence
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S10)"]
fn s10_set_health() {
    with_notes("s10_set_health", |notes| {
        let server = server()?;
        runtime().block_on(async {
            let mut crew = LivingCrew::join(&server, &["Alpha"]).await?;
            notes.case(&crew, &Marks::default(), "join", &["Alpha"]);

            let m = crew.marks();
            run(&mut crew, notes, &["damage Alpha 3 minecraft:generic"]).await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "hurt", &["Alpha"]);

            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &["effect give Alpha minecraft:instant_health 1 0"],
            )
            .await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "instant_health", &["Alpha"]);

            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &["effect give Alpha minecraft:instant_health 1 0"],
            )
            .await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "instant_health_at_full", &["Alpha"]);

            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &[
                    "damage Alpha 6 minecraft:generic",
                    "effect give Alpha minecraft:regeneration 4 1",
                ],
            )
            .await?;
            crew.pump(secs(5.0)).await?;
            notes.case(&crew, &m, "regeneration", &["Alpha"]);

            // Hunger 50: 0.25 exhaustion per tick, a 4.0 chunk every 16 ticks.
            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &["effect give Alpha minecraft:hunger 20 49"],
            )
            .await?;
            crew.pump(secs(21.0)).await?;
            notes.case(&crew, &m, "hunger", &["Alpha"]);

            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &[
                    "effect give Alpha minecraft:saturation 1 19",
                    "damage Alpha 6 minecraft:generic",
                    "gamerule natural_health_regeneration true",
                ],
            )
            .await?;
            crew.pump(secs(8.0)).await?;
            notes.case(&crew, &m, "natural_regeneration", &["Alpha"]);

            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &["effect give Alpha minecraft:hunger 8 255"],
            )
            .await?;
            crew.pump(secs(12.0)).await?;
            notes.case(&crew, &m, "starvation", &["Alpha"]);
            crew.finish();
            Ok(())
        })
    });
}

// =============================================================================================
// S11: death packet order
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S11)"]
fn s11_death_order() {
    with_notes("s11_death_order", |notes| {
        let server = server()?;
        runtime().block_on(async {
            let mut crew = LivingCrew::join(&server, &["Alpha", "Bravo"]).await?;
            build(&mut crew, notes, &[
                "setblock 2 -60 2 minecraft:chest",
                "fill 21 -60 0 21 -34 0 minecraft:stone",
                "fill 20 -60 0 20 -35 0 minecraft:ladder[facing=west]",
            ]).await?;
            crew.teleport("Bravo", 4.5, -60.0, 0.5).await?;

            // 1. Full inventory, armor, experience, an open chest.
            let mut fill = vec![
                "item replace entity Alpha container.0 with minecraft:diamond_sword".to_owned(),
                "item replace entity Alpha container.1 with minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:vanishing_curse\":1}]".to_owned(),
                "item replace entity Alpha armor.head with minecraft:iron_helmet".to_owned(),
                "item replace entity Alpha armor.chest with minecraft:iron_chestplate".to_owned(),
                "item replace entity Alpha armor.legs with minecraft:iron_leggings".to_owned(),
                "item replace entity Alpha armor.feet with minecraft:iron_boots".to_owned(),
                "item replace entity Alpha weapon.offhand with minecraft:shield".to_owned(),
                "xp add Alpha 10 levels".to_owned(),
            ];
            for slot in 2..36 {
                let item = if slot % 2 == 0 { "cobblestone" } else { "oak_planks" };
                fill.push(format!(
                    "item replace entity Alpha container.{slot} with minecraft:{item} {}",
                    slot + 20
                ));
            }
            let fill: Vec<&str> = fill.iter().map(String::as_str).collect();
            run(&mut crew, notes, &fill).await?;
            crew.pump(SECOND).await?;
            crew.player("Alpha")?
                .use_item_on(InteractionHand::MainHand, BlockPos::new(2, -60, 2))
                .await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            run(&mut crew, notes, &["kill Alpha"]).await?;
            crew.pump(secs(3.0)).await?;
            notes.case(&crew, &m, "full_inventory", &["Alpha", "Bravo"]);
            respawn(&mut crew, "Alpha").await?;
            run(
                &mut crew,
                notes,
                &["kill @e[type=minecraft:item]", "kill @e[type=minecraft:experience_orb]"],
            )
            .await?;

            // 2. keep_inventory.
            run(
                &mut crew,
                notes,
                &[
                    "gamerule keep_inventory true",
                    "item replace entity Alpha container.0 with minecraft:bread 5",
                    "item replace entity Alpha armor.head with minecraft:iron_helmet",
                    "xp add Alpha 5 levels",
                ],
            )
            .await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            run(&mut crew, notes, &["kill Alpha"]).await?;
            crew.pump(secs(2.0)).await?;
            respawn(&mut crew, "Alpha").await?;
            notes.case(&crew, &m, "keep_inventory", &["Alpha", "Bravo"]);
            run(
                &mut crew,
                notes,
                &["gamerule keep_inventory false", "clear Alpha", "xp set Alpha 0 levels", "xp set Alpha 0 points"],
            )
            .await?;

            // 3. No death messages.
            run(&mut crew, notes, &["gamerule show_death_messages false"]).await?;
            let m = crew.marks();
            run(&mut crew, notes, &["kill Alpha"]).await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "no_death_messages", &["Alpha", "Bravo"]);
            respawn(&mut crew, "Alpha").await?;
            run(&mut crew, notes, &["gamerule show_death_messages true"]).await?;

            // 4. A plain fall of 25 blocks.
            let m = crew.marks();
            crew.fall("Alpha", 15.5, 0.5, -35.0, -60.0, 1.0, false).await?;
            until_dead(&mut crew, "Alpha", secs(2.0)).await?;
            notes.case(&crew, &m, "fall_plain", &["Alpha", "Bravo"]);
            respawn(&mut crew, "Alpha").await?;

            // 5. Off a ladder: climb at the top, step off sideways, fall 25 blocks.
            let m = crew.marks();
            crew.teleport("Alpha", 20.5, -35.0, 0.5).await?;
            for _ in 0..5 {
                crew.player("Alpha")?
                    .move_to(20.5, -35.0, 0.5, false)
                    .await?;
                crew.ticks(1).await?;
            }
            crew.player("Alpha")?
                .move_to(19.5, -35.0, 0.5, false)
                .await?;
            crew.ticks(1).await?;
            let mut y = -35.0;
            while y > -60.0 {
                y = f64::max(y - 1.0, -60.0);
                crew.player("Alpha")?.move_to(19.5, y, 0.5, false).await?;
                crew.ticks(1).await?;
            }
            crew.player("Alpha")?.move_to(19.5, -60.0, 0.5, true).await?;
            until_dead(&mut crew, "Alpha", secs(2.0)).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "fall_ladder", &["Alpha", "Bravo"]);
            crew.finish();
            Ok(())
        })
    });
}

// =============================================================================================
// S12: contact cadences
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S12)"]
fn s12_contact() {
    with_notes("s12_contact", |notes| {
        let server = server()?;
        runtime().block_on(async {
            let mut crew = LivingCrew::join(&server, &["Alpha"]).await?;
            build(
                &mut crew,
                notes,
                &[
                    "setblock 0 -61 10 minecraft:netherrack",
                    "setblock 0 -60 10 minecraft:fire",
                    "setblock 4 -61 10 minecraft:soul_soil",
                    "setblock 4 -60 10 minecraft:soul_fire",
                    "setblock 8 -61 10 minecraft:lava",
                    "setblock 12 -61 10 minecraft:sand",
                    "setblock 12 -60 10 minecraft:cactus",
                    "setblock 16 -60 10 minecraft:sweet_berry_bush[age=3]",
                    "setblock 20 -61 10 minecraft:magma_block",
                    "setblock 24 -60 10 minecraft:campfire[lit=true]",
                    "fill 28 -60 10 28 -59 10 minecraft:powder_snow",
                    "fill 32 -62 10 32 -61 10 minecraft:water",
                    "fill 35 -63 9 37 -57 11 minecraft:glass",
                    "fill 36 -63 10 36 -58 10 minecraft:water",
                    "fill 40 -60 10 40 -59 10 minecraft:sand",
                    "fill 44 -60 10 44 -59 10 minecraft:glass",
                ],
            )
            .await?;
            let a = "Alpha";
            let out = (2.5, -60.0, 14.5);
            let water = (32.5, -62.0, 10.5);

            // Fire: in 2 s, out 9 s, in again 2 s, out 9 s.
            let m = crew.marks();
            crew.teleport(a, 0.5, -60.0, 10.5).await?;
            crew.pump(secs(2.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(9.0)).await?;
            crew.teleport(a, 0.5, -60.0, 10.5).await?;
            crew.pump(secs(2.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(9.0)).await?;
            notes.case(&crew, &m, "fire", &[a]);
            reset_contact(&mut crew, a).await?;

            // Fire again, briefly: re-entering within the grace after leaving.
            let m = crew.marks();
            crew.teleport(a, 0.5, -60.0, 10.5).await?;
            crew.pump(secs(0.3)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(0.4)).await?;
            crew.teleport(a, 0.5, -60.0, 10.5).await?;
            crew.pump(secs(1.0)).await?;
            crew.teleport(a, water.0, water.1, water.2).await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "fire_reentry_and_water_extinguish", &[a]);
            reset_contact(&mut crew, a).await?;

            let m = crew.marks();
            crew.teleport(a, 4.5, -60.0, 10.5).await?;
            crew.pump(secs(2.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(4.0)).await?;
            crew.teleport(a, water.0, water.1, water.2).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "soul_fire", &[a]);
            reset_contact(&mut crew, a).await?;

            let m = crew.marks();
            crew.teleport(a, 8.5, -61.0, 10.5).await?;
            crew.pump(secs(2.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(4.0)).await?;
            crew.teleport(a, water.0, water.1, water.2).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "lava", &[a]);
            reset_contact(&mut crew, a).await?;

            // Cactus: overlapping its cell by 0.05, outside its collision box.
            let m = crew.marks();
            crew.teleport(a, 11.75, -60.0, 10.5).await?;
            crew.pump(secs(3.0)).await?;
            notes.case(&crew, &m, "cactus", &[a]);
            reset_contact(&mut crew, a).await?;

            // Sweet berry bush: still 3 s, then moving 0.05 per tick for 3 s.
            let m = crew.marks();
            crew.teleport(a, 16.5, -60.0, 10.5).await?;
            crew.pump(secs(3.0)).await?;
            for i in 0..60 {
                let x = if i % 2 == 0 { 16.55 } else { 16.5 };
                crew.player(a)?.move_to(x, -60.0, 10.5, true).await?;
                crew.ticks(1).await?;
            }
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "sweet_berry_bush", &[a]);
            reset_contact(&mut crew, a).await?;

            // Magma: standing 3 s, then sneaking 3 s.
            let m = crew.marks();
            crew.teleport(a, 20.5, -60.0, 10.5).await?;
            crew.pump(secs(3.0)).await?;
            crew.player(a)?.input(input_flags::SHIFT).await?;
            crew.pump(secs(3.0)).await?;
            crew.player(a)?.input(0).await?;
            crew.pump(secs(0.5)).await?;
            notes.case(&crew, &m, "magma", &[a]);
            reset_contact(&mut crew, a).await?;

            let m = crew.marks();
            crew.teleport(a, 24.5, -59.5625, 10.5).await?;
            crew.pump(secs(3.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "campfire", &[a]);
            reset_contact(&mut crew, a).await?;

            // Powder snow: 12 s inside, out, then with leather boots 4 s.
            let m = crew.marks();
            crew.teleport(a, 28.5, -60.0, 10.5).await?;
            crew.pump(secs(12.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(3.0)).await?;
            notes.case(&crew, &m, "powder_snow", &[a]);
            reset_contact(&mut crew, a).await?;
            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &["item replace entity Alpha armor.feet with minecraft:leather_boots"],
            )
            .await?;
            crew.teleport(a, 28.5, -60.0, 10.5).await?;
            crew.pump(secs(4.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            run(
                &mut crew,
                notes,
                &["item replace entity Alpha armor.feet with minecraft:air"],
            )
            .await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "powder_snow_leather_boots", &[a]);
            reset_contact(&mut crew, a).await?;

            // Rain: burning in the open while it rains.
            let m = crew.marks();
            run(&mut crew, notes, &["weather rain 1000"]).await?;
            crew.pump(SECOND).await?;
            crew.teleport(a, 0.5, -60.0, 10.5).await?;
            crew.pump(secs(1.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(4.0)).await?;
            run(&mut crew, notes, &["weather clear 1000000"]).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "rain_extinguish", &[a]);
            reset_contact(&mut crew, a).await?;

            // Drowning: 20 s at the bottom of a column, then 4 s out.
            let m = crew.marks();
            crew.teleport(a, 36.5, -63.0, 10.5).await?;
            crew.pump(secs(20.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(secs(4.0)).await?;
            notes.case(&crew, &m, "drowning", &[a]);
            reset_contact(&mut crew, a).await?;

            let m = crew.marks();
            crew.teleport(a, 40.5, -60.0, 10.5).await?;
            crew.pump(secs(3.0)).await?;
            crew.teleport(a, 44.5, -60.0, 10.5).await?;
            crew.pump(secs(3.0)).await?;
            crew.teleport(a, out.0, out.1, out.2).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "suffocation_sand_then_glass", &[a]);
            reset_contact(&mut crew, a).await?;

            // The void in creative.
            let m = crew.marks();
            run(&mut crew, notes, &["gamemode creative Alpha"]).await?;
            crew.pump(secs(0.5)).await?;
            run(&mut crew, notes, &["tp Alpha 0.5 -130 0.5"]).await?;
            until_dead(&mut crew, a, secs(10.0)).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "void_creative", &[a]);
            respawn(&mut crew, a).await?;
            crew.finish();
            Ok(())
        })
    });
}

// =============================================================================================
// S13: scripted falls
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S13)"]
fn s13_falls() {
    with_notes("s13_falls", |notes| {
        let server = server()?;
        runtime().block_on(async {
            let mut crew = LivingCrew::join(&server, &["Alpha"]).await?;
            build(&mut crew, notes, &[
                "setblock 0 -60 -10 minecraft:stone",
                "setblock 4 -60 -10 minecraft:hay_block",
                "setblock 8 -60 -10 minecraft:slime_block",
                "setblock 12 -60 -10 minecraft:red_bed[facing=south,part=foot]",
                "setblock 12 -60 -9 minecraft:red_bed[facing=south,part=head]",
                "fill 16 -62 -10 16 -61 -10 minecraft:water",
                "setblock 20 -60 -10 minecraft:honey_block",
                "setblock 24 -60 -10 minecraft:powder_snow",
                "setblock 28 -60 -10 minecraft:pointed_dripstone[vertical_direction=up,thickness=tip]",
            ]).await?;
            let a = "Alpha";
            run(&mut crew, notes, &["effect give Alpha minecraft:health_boost infinite 4 true"])
                .await?;
            heal(&mut crew, a).await?;
            // (name, x, landing height)
            let surfaces: [(&str, f64, f64); 8] = [
                ("stone", 0.5, -59.0),
                ("hay", 4.5, -59.0),
                ("slime", 8.5, -59.0),
                ("bed", 12.5, -59.4375),
                ("water", 16.5, -62.0),
                ("honey", 20.5, -59.0625),
                ("powder_snow", 24.5, -59.1),
                ("dripstone", 28.5, -59.3125),
            ];
            let mut summary = Vec::new();
            for (surface, x, land) in surfaces {
                for height in [3.0, 4.0, 10.0, 23.5] {
                    heal(&mut crew, a).await?;
                    crew.pump(secs(0.6)).await?;
                    let m = crew.marks();
                    crew.fall(a, x, -9.5, land + height, land, 1.0, false).await?;
                    let case = format!("{surface}_{height}");
                    notes.case(&crew, &m, &case, &[a]);
                    summary.push(format!("{case}: {:?}", healths(&crew, &m, a)));
                }
            }

            // The landing move carries the last 1-block delta.
            heal(&mut crew, a).await?;
            let m = crew.marks();
            crew.fall(a, 0.5, -9.5, -55.0, -59.0, 1.0, true).await?;
            notes.case(&crew, &m, "stone_4_landing_delta", &[a]);
            summary.push(format!("stone_4_landing_delta: {:?}", healths(&crew, &m, a)));

            // Feather Falling IV boots.
            run(
                &mut crew,
                notes,
                &["item replace entity Alpha armor.feet with minecraft:diamond_boots[minecraft:enchantments={\"minecraft:feather_falling\":4}]"],
            )
            .await?;
            for height in [10.0, 23.5] {
                heal(&mut crew, a).await?;
                let m = crew.marks();
                crew.fall(a, 0.5, -9.5, -59.0 + height, -59.0, 1.0, false).await?;
                let case = format!("feather_falling_4_stone_{height}");
                notes.case(&crew, &m, &case, &[a]);
                summary.push(format!("{case}: {:?}", healths(&crew, &m, a)));
            }
            run(&mut crew, notes, &["item replace entity Alpha armor.feet with minecraft:air"])
                .await?;

            // Sneaking onto slime.
            heal(&mut crew, a).await?;
            crew.player(a)?.input(input_flags::SHIFT).await?;
            let m = crew.marks();
            crew.fall(a, 8.5, -9.5, -49.0, -59.0, 1.0, false).await?;
            crew.player(a)?.input(0).await?;
            notes.case(&crew, &m, "slime_10_sneaking", &[a]);
            summary.push(format!("slime_10_sneaking: {:?}", healths(&crew, &m, a)));

            // fall_damage false.
            heal(&mut crew, a).await?;
            run(&mut crew, notes, &["gamerule fall_damage false"]).await?;
            let m = crew.marks();
            crew.fall(a, 0.5, -9.5, -49.0, -59.0, 1.0, false).await?;
            notes.case(&crew, &m, "stone_10_fall_damage_false", &[a]);
            summary.push(format!("stone_10_fall_damage_false: {:?}", healths(&crew, &m, a)));
            run(&mut crew, notes, &["gamerule fall_damage true"]).await?;

            // Creative.
            run(&mut crew, notes, &["gamemode creative Alpha"]).await?;
            crew.pump(secs(0.5)).await?;
            let m = crew.marks();
            crew.fall(a, 0.5, -9.5, -49.0, -59.0, 1.0, false).await?;
            notes.case(&crew, &m, "stone_10_creative", &[a]);
            summary.push(format!("stone_10_creative: {:?}", healths(&crew, &m, a)));
            run(&mut crew, notes, &["gamemode survival Alpha"]).await?;

            notes.line("\n=== summary (set_health values per fall)");
            for line in summary {
                notes.line(line);
            }
            crew.finish();
            Ok(())
        })
    });
}

// =============================================================================================
// S14: effects
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S14)"]
fn s14_effects() {
    with_notes("s14_effects", |notes| {
        let mut server = server()?;
        runtime().block_on(async {
            let mut crew = LivingCrew::join(&server, &["Alpha", "Bravo"]).await?;
            crew.teleport("Bravo", 3.5, -60.0, 0.5).await?;
            let a = "Alpha";
            let both = ["Alpha", "Bravo"];

            let m = crew.marks();
            run(&mut crew, notes, &["effect give Alpha minecraft:speed 30 1"]).await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "give_speed_default_flags", &both);

            let m = crew.marks();
            run(&mut crew, notes, &["effect give Alpha minecraft:jump_boost 30 0 true"]).await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "give_hidden_particles", &both);

            let m = crew.marks();
            run(&mut crew, notes, &["effect give Alpha minecraft:haste infinite 0"]).await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "give_infinite", &both);

            let m = crew.marks();
            run(&mut crew, notes, &["effect give Alpha minecraft:speed 10 0"]).await?;
            crew.pump(secs(1.0)).await?;
            notes.case(&crew, &m, "give_weaker_shorter_while_stronger", &both);

            let m = crew.marks();
            run(&mut crew, notes, &["effect clear Alpha"]).await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "clear_all", &both);

            // The 600-tick refresh and the hidden chain: luck 60 s; strength II 5 s over a
            // hidden strength I 40 s.
            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &[
                    "effect give Alpha minecraft:luck 60 0",
                    "effect give Alpha minecraft:strength 40 0",
                    "effect give Alpha minecraft:strength 5 1",
                ],
            )
            .await?;
            crew.pump(secs(33.0)).await?;
            notes.case(&crew, &m, "refresh_600_and_hidden_chain", &[a]);
            run(&mut crew, notes, &["effect clear Alpha"]).await?;

            let m = crew.marks();
            run(&mut crew, notes, &["effect give Alpha minecraft:absorption 60 0"]).await?;
            crew.pump(SECOND).await?;
            run(&mut crew, notes, &["damage Alpha 5 minecraft:generic"]).await?;
            crew.pump(secs(2.0)).await?;
            notes.case(&crew, &m, "absorption_removed_at_zero", &both);
            run(&mut crew, notes, &["effect clear Alpha"]).await?;
            heal(&mut crew, a).await?;

            let m = crew.marks();
            run(&mut crew, notes, &["damage Alpha 17 minecraft:generic"]).await?;
            crew.pump(SECOND).await?;
            run(&mut crew, notes, &["effect give Alpha minecraft:poison 6 1"]).await?;
            crew.pump(secs(6.5)).await?;
            notes.case(&crew, &m, "poison_down_to_one", &[a]);
            run(&mut crew, notes, &["effect clear Alpha"]).await?;
            heal(&mut crew, a).await?;
            crew.pump(SECOND).await?;

            let m = crew.marks();
            run(&mut crew, notes, &["effect give Alpha minecraft:instant_health 1 0"]).await?;
            crew.pump(SECOND).await?;
            run(&mut crew, notes, &["effect give Alpha minecraft:instant_damage 1 0"]).await?;
            crew.pump(SECOND).await?;
            notes.case(&crew, &m, "instant_health_full_then_instant_damage", &both);
            heal(&mut crew, a).await?;
            crew.pump(SECOND).await?;

            // Totems.
            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &[
                    "item replace entity Alpha weapon.mainhand with minecraft:totem_of_undying",
                    "damage Alpha 100 minecraft:generic",
                ],
            )
            .await?;
            crew.pump(secs(2.0)).await?;
            notes.case(&crew, &m, "totem_main_hand", &both);
            run(&mut crew, notes, &["effect clear Alpha"]).await?;
            heal(&mut crew, a).await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &[
                    "item replace entity Alpha weapon.offhand with minecraft:totem_of_undying",
                    "damage Alpha 100 minecraft:generic",
                ],
            )
            .await?;
            crew.pump(secs(2.0)).await?;
            notes.case(&crew, &m, "totem_off_hand", &both);
            run(&mut crew, notes, &["effect clear Alpha"]).await?;
            heal(&mut crew, a).await?;

            // Weaving on death.
            let m = crew.marks();
            run(
                &mut crew,
                notes,
                &["effect give Alpha minecraft:weaving 60 0", "kill Alpha"],
            )
            .await?;
            crew.pump(secs(2.0)).await?;
            notes.case(&crew, &m, "weaving_death", &both);
            respawn(&mut crew, a).await?;

            // Two effects ticking together: a suspicious stew with poison and regeneration
            // (intervals 25 and 50, same phase) at 1 health.
            drain_food(&mut crew, notes, a, 14).await?;
            run(
                &mut crew,
                notes,
                &[
                    "item replace entity Alpha weapon.mainhand with minecraft:suspicious_stew[minecraft:suspicious_stew_effects=[{id:\"minecraft:poison\",duration:2400},{id:\"minecraft:regeneration\",duration:2400}]]",
                    "damage Alpha 19 minecraft:generic",
                ],
            )
            .await?;
            crew.pump(SECOND).await?;
            let m = crew.marks();
            crew.player(a)?.select(0).await?;
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(8.0)).await?;
            notes.case(&crew, &m, "two_effects_order_run_1", &[a]);
            crew.finish();
            Ok::<(), anyhow::Error>(())
        })?;
        for run_index in 2..=3 {
            server.restart()?;
            runtime().block_on(async {
                let mut crew = LivingCrew::join(&server, &["Alpha"]).await?;
                let m = crew.marks();
                crew.pump(secs(6.0)).await?;
                notes.case(
                    &crew,
                    &m,
                    &format!("two_effects_order_run_{run_index}"),
                    &["Alpha"],
                );
                notes.case(
                    &crew,
                    &Marks::default(),
                    &format!("two_effects_rejoin_{run_index}"),
                    &["Alpha"],
                );
                crew.finish();
                Ok::<(), anyhow::Error>(())
            })?;
        }
        Ok(())
    });
}

// =============================================================================================
// S15: eating
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 W0b S15)"]
fn s15_eating() {
    with_notes("s15_eating", |notes| {
        let server = server()?;
        runtime().block_on(async {
            let mut crew = LivingCrew::join(&server, &["Alpha", "Bravo"]).await?;
            build(&mut crew, notes, &["setblock 2 -60 2 minecraft:cake"]).await?;
            crew.teleport("Bravo", 3.5, -60.0, 0.5).await?;
            let a = "Alpha";
            let both = ["Alpha", "Bravo"];
            run(
                &mut crew,
                notes,
                &[
                    "item replace entity Alpha hotbar.0 with minecraft:bread 4",
                    "item replace entity Alpha hotbar.1 with minecraft:golden_apple 2",
                    "item replace entity Alpha hotbar.2 with minecraft:chorus_fruit 4",
                    "item replace entity Alpha hotbar.3 with minecraft:honey_bottle 1",
                    "item replace entity Alpha hotbar.4 with minecraft:milk_bucket 1",
                    "item replace entity Alpha hotbar.5 with minecraft:suspicious_stew[minecraft:suspicious_stew_effects=[{id:\"minecraft:night_vision\",duration:100}]]",
                    "item replace entity Alpha hotbar.6 with minecraft:ender_pearl 2",
                ],
            )
            .await?;
            crew.pump(SECOND).await?;

            drain_food(&mut crew, notes, a, 10).await?;
            let m = crew.marks();
            crew.player(a)?.select(0).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(2.5)).await?;
            notes.case(&crew, &m, "bread", &both);

            let m = crew.marks();
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.ticks(10).await?;
            crew.player(a)?.release_use().await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "bread_released_after_10_ticks", &both);

            let m = crew.marks();
            crew.player(a)?.select(1).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(2.5)).await?;
            notes.case(&crew, &m, "golden_apple", &both);
            run(&mut crew, notes, &["effect clear Alpha"]).await?;

            crew.player(a)?.select(2).await?;
            crew.pump(secs(0.3)).await?;
            for i in 0..3 {
                let m = crew.marks();
                crew.player(a)?.use_item(InteractionHand::MainHand).await?;
                crew.pump(secs(2.3)).await?;
                notes.case(&crew, &m, &format!("chorus_fruit_{i}"), &both);
                crew.teleport(a, 0.5, -60.0, 0.5).await?;
            }

            drain_food(&mut crew, notes, a, 12).await?;
            let m = crew.marks();
            crew.player(a)?.select(3).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(2.5)).await?;
            notes.case(&crew, &m, "honey_bottle", &both);

            run(&mut crew, notes, &["effect give Alpha minecraft:speed 30 0"]).await?;
            let m = crew.marks();
            crew.player(a)?.select(4).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(2.5)).await?;
            notes.case(&crew, &m, "milk", &both);

            drain_food(&mut crew, notes, a, 12).await?;
            let m = crew.marks();
            crew.player(a)?.select(5).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(2.5)).await?;
            notes.case(&crew, &m, "suspicious_stew", &both);

            drain_food(&mut crew, notes, a, 12).await?;
            let m = crew.marks();
            crew.player(a)?.select(7).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?
                .use_item_on(InteractionHand::MainHand, BlockPos::new(2, -60, 2))
                .await?;
            crew.pump(secs(1.5)).await?;
            notes.case(&crew, &m, "cake_slice", &both);

            let m = crew.marks();
            crew.player(a)?.select(6).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?.set_look(0.0, -90.0);
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(0.3)).await?;
            crew.player(a)?.use_item(InteractionHand::MainHand).await?;
            crew.pump(secs(4.0)).await?;
            notes.case(&crew, &m, "ender_pearl_cooldown", &both);
            crew.finish();
            Ok(())
        })
    });
}
