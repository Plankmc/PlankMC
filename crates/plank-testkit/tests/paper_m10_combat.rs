//! M10 W0b X3: the Paper combat spikes S16–S21 of the M10 design
//! (`reference/m10-research/M10-DESIGN.md` §3 W0b): one player-versus-player hit, attack
//! strength, critical hits, `update_attributes`, attack and interact validation, and damage
//! numbers through `/damage`.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test, driven in real
//! time through `plank_testkit::combat_cases` (players are never frozen).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only --no-capture -j 1 -E 'test(/^paper_m10_combat::/)'
//! ```
//!
//! Every test writes its report to `target/fixture-staging/m10-x3/<test>.txt` (and prints it);
//! the golden bodies go to `target/fixture-staging/m10-x3/bodies/<packet>.<case>.bin` (copied
//! to `tests/fixtures/26.3/m10/x3/`). The answers are in `reference/m10-research/spikes-m10-x3.md`.
//!
//! The arena: a flat world (feet at y -60); Attacker at (0.5, -60, 0.5) facing +x (yaw -90),
//! Victim two blocks east at (2.5, -60, 0.5) facing west, Observer at (0.5, -60, 6.5). The victim
//! is healed (`instant_health`) and left alone for 1.2 s (more than its 20 invulnerability ticks
//! and a sword's 12.5 recharge ticks) between hits.

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear research scripts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::float_cmp
)]

use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_testkit::combat_cases::{
    Act, CombatRecord, CombatScript, CombatServer, CombatSetup, Kind, healths,
};
use plank_testkit::fixtures::staging_dir;

const A: &str = "Attacker";
const V: &str = "Victim";
const O: &str = "Observer";
const W: &str = "Sweeper";
const X: &str = "Outsider";

const GROUND: f64 = -60.0;

/// S17 runs at 4 ticks per second: 250 ms per tick, so a wait of k × 250 ms crosses k tick
/// boundaries.
const TICK: u64 = 250;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

// =============================================================================================
// Reports and bodies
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

    fn record(&mut self, record: &CombatRecord) {
        self.line(record.text());
    }

    fn dir() -> PathBuf {
        staging_dir().join("m10-x3")
    }

    fn save(&self) {
        let dir = Self::dir();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}.txt", self.name)), &self.text).unwrap();
    }
}

/// Runs `body` on a fresh runtime, records a failure in the notes, saves them, then fails the
/// test if `body` did.
fn run<F>(name: &str, body: F)
where
    F: for<'n> FnOnce(&'n mut Notes) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + 'n>>,
{
    let mut notes = Notes::new(name);
    let result = runtime().block_on(body(&mut notes));
    if let Err(e) = &result {
        notes.line(format!("FAILED: {e:#}"));
    }
    notes.save();
    result.unwrap();
}

/// Writes the `nth` body of packet `id` that `player` received during `record` to
/// `bodies/<packet>.<case>.bin` (nothing when there is none).
fn stage(
    notes: &mut Notes,
    script: &mut CombatScript<'_>,
    record: &CombatRecord,
    player: &str,
    id: i32,
    nth: usize,
    file: &str,
) {
    let Some(log) = record.player(player) else {
        notes.line(format!("(stage {file}: no log of {player})"));
        return;
    };
    let (from, to) = (log.from, log.to);
    let Ok(session) = script.session(player) else {
        notes.line(format!("(stage {file}: {player} is gone)"));
        return;
    };
    let body = session.trace().packets[from..to]
        .iter()
        .filter(|p| p.state == plank_protocol::State::Play && p.id == id)
        .nth(nth)
        .map(|p| p.body.clone());
    match body {
        Some(body) => {
            let dir = Notes::dir().join("bodies");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("{file}.bin")), &body).unwrap();
            notes.line(format!("(staged {file}.bin, {} bytes)", body.len()));
        }
        None => notes.line(format!("(stage {file}: no such packet for {player})")),
    }
}

// =============================================================================================
// Shared steps
// =============================================================================================

async fn arena(script: &mut CombatScript<'_>) -> Result<()> {
    script.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    script.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    script.place(O, [0.5, GROUND, 6.5], 180.0, 0.0).await
}

/// Heals `names` to full and lets 1.2 s pass (invulnerability over, a sword recharged).
async fn heal(script: &mut CombatScript<'_>, names: &[&str]) -> Result<()> {
    for name in names {
        script.command(&format!(
            "effect give {name} minecraft:instant_health 1 5 true"
        ))?;
    }
    script.wait(Duration::from_millis(1200)).await
}

/// The victim's health change during `record` (`20 - last set_health`), or `None` when it
/// received no `set_health`.
fn dealt(record: &CombatRecord, victim: &str, before: f32) -> Option<f32> {
    let log = record.player(victim)?;
    healths(log).last().map(|h| before - h)
}

fn summary(notes: &mut Notes, record: &CombatRecord, victim: &str, expected: Option<f32>) {
    let observed = dealt(record, victim, 20.0);
    let all = record.player(victim).map_or_default(healths);
    notes.line(format!(
        "SUMMARY {}: {victim} healths {all:?} dealt {observed:?} expected {expected:?}",
        record.label
    ));
}

/// Vanilla's scaled damage of a base `base` hit at attack-strength ticker `ticker` with
/// recharge delay `delay` (float arithmetic like the server's).
fn scaled(base: f32, ticker: u32, delay: f32) -> f32 {
    let s = ((ticker as f32 + 0.5) / delay).clamp(0.0, 1.0);
    base * (0.2 + s * s * 0.8)
}

// =============================================================================================
// S16: one PvP hit
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 S16)"]
fn s16_pvp_hit() {
    run("s16_pvp_hit", |notes| Box::pin(s16(notes)));
}

async fn s16(notes: &mut Notes) -> Result<()> {
    let setup = CombatSetup::default().with_players(&[A, V, O, W, X]);
    let server = CombatServer::start(Kind::Paper, &setup)?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    s.place(W, [-6.5, GROUND, -6.5], 0.0, 0.0).await?;
    s.place(X, [-8.5, GROUND, -6.5], 0.0, 0.0).await?;
    s.command("item replace entity Attacker hotbar.0 with minecraft:diamond_sword")?;
    s.wait(Duration::from_millis(1500)).await?;
    let v = s.id(V)?;
    notes.line(format!(
        "ids: Attacker {} Victim {v} Observer {} Sweeper {} Outsider {}",
        s.id(A)?,
        s.id(O)?,
        s.id(W)?,
        s.id(X)?
    ));

    // Full strength, diamond sword, attack then punch (the order the design assumes).
    let r = s
        .act("s16_full_sword", &[Act::attack(A, v), Act::punch(A)])
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::DAMAGE_EVENT,
        0,
        "damage_event.player_attack",
    );
    stage(
        notes,
        &mut s,
        &r,
        O,
        cb::DAMAGE_EVENT,
        0,
        "damage_event.player_attack_observer",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::HURT_ANIMATION,
        0,
        "hurt_animation.player_attack",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::SET_ENTITY_MOTION,
        0,
        "set_entity_motion.knockback",
    );
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::LEVEL_PARTICLES,
        0,
        "level_particles.sweep_attack",
    );
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::LEVEL_PARTICLES,
        1,
        "level_particles.damage_indicator",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::SET_HEALTH,
        0,
        "set_health.player_attack",
    );
    heal(&mut s, &[V]).await?;

    // The same with the punch first: the punch resets the attack ticker.
    let r = s
        .act("s16_punch_then_attack", &[Act::punch(A), Act::attack(A, v)])
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(scaled(7.0, 0, 12.5)));
    heal(&mut s, &[V]).await?;

    // Sprint knockback.
    let r = s
        .act(
            "s16_sprint_knockback",
            &[
                Act::sprint(A, true),
                Act::wait_ms(150),
                Act::attack(A, v),
                Act::punch(A),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::UPDATE_ATTRIBUTES,
        0,
        "update_attributes.sprint_start",
    );
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::UPDATE_ATTRIBUTES,
        1,
        "update_attributes.sprint_stop",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::SET_ENTITY_MOTION,
        0,
        "set_entity_motion.sprint_knockback",
    );
    heal(&mut s, &[V]).await?;

    // Sweep: Sweeper inside the victim's inflated box and within 3 blocks of the attacker,
    // Outsider inside the box but 3.31 blocks away.
    s.place(W, [2.5, GROUND, 1.9], 180.0, 0.0).await?;
    s.place(X, [3.5, GROUND, -0.9], 0.0, 0.0).await?;
    s.wait(Duration::from_millis(600)).await?;
    let r = s
        .act("s16_sweep_three", &[Act::attack(A, v), Act::punch(A)])
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    summary(notes, &r, W, Some(1.0));
    summary(notes, &r, X, None);
    heal(&mut s, &[V, W, X]).await?;
    s.place(W, [-6.5, GROUND, -6.5], 0.0, 0.0).await?;
    s.place(X, [-8.5, GROUND, -6.5], 0.0, 0.0).await?;

    // Fist: full strength, then zero strength (punch and attack in one burst).
    s.command("item replace entity Attacker hotbar.0 with minecraft:air")?;
    s.wait(Duration::from_millis(1500)).await?;
    let r = s
        .act("s16_fist_full", &[Act::attack(A, v), Act::punch(A)])
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(1.0));
    heal(&mut s, &[V]).await?;
    let r = s
        .act("s16_fist_zero", &[Act::punch(A), Act::attack(A, v)])
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(scaled(1.0, 0, 5.0)));
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S17: attack strength
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 S17)"]
fn s17_attack_strength() {
    run("s17_attack_strength", |notes| Box::pin(s17(notes)));
}

async fn s17(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    for command in [
        "item replace entity Attacker hotbar.0 with minecraft:diamond_sword",
        "item replace entity Attacker hotbar.1 with minecraft:iron_sword",
        "item replace entity Attacker hotbar.2 with minecraft:diamond_sword[minecraft:damage=100]",
        "item replace entity Attacker hotbar.3 with minecraft:stick 64",
    ] {
        let answer = s.command(command)?;
        notes.line(format!("rcon {command} -> {}", answer.trim()));
    }
    let v = s.id(V)?;
    let answer = s.command("tick rate 4")?;
    notes.line(format!("tick rate 4 -> {}", answer.trim()));
    s.set_quiet(4); // 900 ms at 4 ticks a second
    s.wait(Duration::from_millis(3000)).await?;
    let heal_slow = |s: &mut CombatScript<'_>| -> Result<()> {
        s.command("effect give Victim minecraft:instant_health 1 5 true")?;
        Ok(())
    };
    // Invulnerability: 10 ticks at 250 ms, plus margin.
    let rest = Duration::from_millis(3200);

    for k in 0..=13u32 {
        let r = s
            .act(
                &format!("s17_k{k:02}"),
                &[
                    Act::punch(A),
                    Act::wait_ms(u64::from(k) * TICK),
                    Act::attack(A, v),
                ],
            )
            .await?;
        notes.record(&r);
        summary(notes, &r, V, Some(scaled(7.0, k, 12.5)));
        heal_slow(&mut s)?;
        s.wait(rest).await?;
    }

    // A different item: switched in the same burst as the attack, then two ticks before it.
    let r = s
        .act(
            "s17_hotbar_other_same_burst",
            &[
                Act::punch(A),
                Act::wait_ms(14 * TICK),
                Act::hotbar(A, 1),
                Act::attack(A, v),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, None);
    heal_slow(&mut s)?;
    s.act("s17_back_to_diamond", &[Act::hotbar(A, 0)]).await?;
    s.wait(rest).await?;
    let r = s
        .act(
            "s17_hotbar_other_wait2",
            &[
                Act::punch(A),
                Act::wait_ms(14 * TICK),
                Act::hotbar(A, 1),
                Act::wait_ms(2 * TICK),
                Act::attack(A, v),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(scaled(6.0, 2, 12.5)));
    heal_slow(&mut s)?;
    s.act("s17_back_to_diamond", &[Act::hotbar(A, 0)]).await?;
    s.wait(rest).await?;
    let r = s
        .act(
            "s17_hotbar_same_item_other_damage",
            &[
                Act::punch(A),
                Act::wait_ms(14 * TICK),
                Act::hotbar(A, 2),
                Act::wait_ms(2 * TICK),
                Act::attack(A, v),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    heal_slow(&mut s)?;
    s.act("s17_to_stick", &[Act::hotbar(A, 3)]).await?;
    s.wait(rest).await?;

    // Drops (a stick: fist delay 5 ticks).
    let r = s
        .act(
            "s17_stick_full",
            &[Act::punch(A), Act::wait_ms(8 * TICK), Act::attack(A, v)],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(1.0));
    heal_slow(&mut s)?;
    s.wait(rest).await?;
    let r = s
        .act(
            "s17_drop_same_burst",
            &[
                Act::punch(A),
                Act::wait_ms(8 * TICK),
                Act::drop_one(A),
                Act::attack(A, v),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(scaled(1.0, 0, 5.0)));
    heal_slow(&mut s)?;
    s.wait(rest).await?;
    let r = s
        .act(
            "s17_drop_wait2",
            &[
                Act::punch(A),
                Act::wait_ms(8 * TICK),
                Act::drop_one(A),
                Act::wait_ms(2 * TICK),
                Act::attack(A, v),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(scaled(1.0, 2, 5.0)));
    heal_slow(&mut s)?;
    s.wait(rest).await?;

    // Frozen game at 20 TPS: does the attack strength recharge?
    let answer = s.command("tick rate 20")?;
    notes.line(format!("tick rate 20 -> {}", answer.trim()));
    s.set_quiet(plank_testkit::combat_cases::COMBAT_QUIET_TICKS);
    s.act("s17_to_diamond", &[Act::hotbar(A, 0)]).await?;
    s.wait(Duration::from_millis(1500)).await?;
    let answer = s.command("tick freeze")?;
    notes.line(format!("tick freeze -> {}", answer.trim()));
    let r = s
        .act(
            "s17_frozen_recharge",
            &[Act::punch(A), Act::wait_ms(1500), Act::attack(A, v)],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    let r = s
        .act("s17_frozen_zero", &[Act::punch(A), Act::attack(A, v)])
        .await?;
    notes.record(&r);
    let answer = s.command("tick unfreeze")?;
    notes.line(format!("tick unfreeze -> {}", answer.trim()));
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S18: critical hits
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 S18)"]
fn s18_crits() {
    run("s18_crits", |notes| Box::pin(s18(notes)));
}

/// A jump of 0.6 then a descent of `d` while off the ground, the attack, and the landing.
fn fall_attack(target: i32, top: f64, d: f64, x: f64) -> Vec<Act> {
    vec![
        Act::move_to(A, [x, top, 0.5], false),
        Act::wait_ms(100),
        Act::move_to(A, [x, top - d, 0.5], false),
        Act::attack(A, target),
        Act::punch(A),
        Act::wait_ms(100),
        Act::move_to(A, [x, GROUND, 0.5], true),
    ]
}

async fn s18(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    s.command("item replace entity Attacker hotbar.0 with minecraft:diamond_sword")?;
    s.wait(Duration::from_millis(1500)).await?;
    let v = s.id(V)?;

    let r = s
        .act("s18_ground", &[Act::attack(A, v), Act::punch(A)])
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    heal(&mut s, &[V]).await?;

    for d in [0.0, 1e-6, 1e-4, 1e-3, 0.01, 0.1, 0.5] {
        let r = s
            .act(
                &format!("s18_fall_{d}"),
                &fall_attack(v, GROUND + 0.6, d, 0.5),
            )
            .await?;
        notes.record(&r);
        summary(notes, &r, V, None);
        heal(&mut s, &[V]).await?;
    }

    // Descending a ladder (a wall on the west, ladders facing east in the attacker's column).
    for command in [
        "setblock -1 -60 0 minecraft:stone",
        "setblock -1 -59 0 minecraft:stone",
        "setblock 0 -60 0 minecraft:ladder[facing=east]",
        "setblock 0 -59 0 minecraft:ladder[facing=east]",
    ] {
        s.command(command)?;
    }
    s.wait(Duration::from_millis(500)).await?;
    let r = s
        .act("s18_ladder", &fall_attack(v, GROUND + 0.9, 0.4, 0.5))
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    for command in [
        "setblock 0 -60 0 minecraft:air",
        "setblock 0 -59 0 minecraft:air",
        "setblock -1 -60 0 minecraft:air",
        "setblock -1 -59 0 minecraft:air",
    ] {
        s.command(command)?;
    }
    heal(&mut s, &[V]).await?;

    // In water (frozen, so the source does not spread; players still tick).
    s.command("tick freeze")?;
    s.command("setblock 0 -60 0 minecraft:water")?;
    s.command("setblock 0 -59 0 minecraft:water")?;
    // The Attacker's eyes are under water: its air supply goes out in every tick.
    s.set_endless(true);
    s.wait(Duration::from_millis(500)).await?;
    let r = s
        .act("s18_water", &fall_attack(v, GROUND + 0.6, 0.3, 0.5))
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    s.set_endless(false);
    s.command("setblock 0 -60 0 minecraft:air")?;
    s.command("setblock 0 -59 0 minecraft:air")?;
    s.command("tick unfreeze")?;
    heal(&mut s, &[V]).await?;

    // Blind.
    s.command("effect give Attacker minecraft:blindness 30 0 true")?;
    s.wait(Duration::from_millis(300)).await?;
    let r = s
        .act("s18_blind", &fall_attack(v, GROUND + 0.6, 0.1, 0.5))
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    s.command("effect clear Attacker")?;
    heal(&mut s, &[V]).await?;

    // Sprinting while falling: no crit (and sprint knockback instead).
    let mut steps = vec![Act::sprint(A, true), Act::wait_ms(100)];
    steps.extend(fall_attack(v, GROUND + 0.6, 0.1, 0.5));
    let r = s.act("s18_sprinting_fall", &steps).await?;
    notes.record(&r);
    summary(notes, &r, V, None);
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::DAMAGE_EVENT,
        0,
        "damage_event.sprint_fall",
    );
    heal(&mut s, &[V]).await?;

    // A crit at zero strength (not full: no crit).
    let mut steps = vec![Act::punch(A)];
    steps.extend(fall_attack(v, GROUND + 0.6, 0.1, 0.5));
    let r = s.act("s18_fall_zero_strength", &steps).await?;
    notes.record(&r);
    summary(notes, &r, V, None);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S19: update_attributes
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 S19)"]
fn s19_attributes() {
    run("s19_attributes", |notes| Box::pin(s19(notes)));
}

async fn s19(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    let multi = "minecraft:stick[minecraft:attribute_modifiers=[\
        {type:\"minecraft:scale\",id:\"x3:scale\",amount:0.1,operation:\"add_value\",slot:\"mainhand\"},\
        {type:\"minecraft:armor\",id:\"x3:armor\",amount:3,operation:\"add_value\",slot:\"mainhand\"},\
        {type:\"minecraft:movement_speed\",id:\"x3:speed\",amount:0.05,operation:\"add_multiplied_base\",slot:\"mainhand\"},\
        {type:\"minecraft:max_health\",id:\"x3:health\",amount:4,operation:\"add_value\",slot:\"mainhand\"},\
        {type:\"minecraft:attack_speed\",id:\"x3:attack_speed\",amount:-1,operation:\"add_value\",slot:\"mainhand\"},\
        {type:\"minecraft:gravity\",id:\"x3:gravity\",amount:-0.01,operation:\"add_value\",slot:\"mainhand\"}]]";
    for command in [
        "item replace entity Attacker hotbar.1 with minecraft:diamond_sword".to_owned(),
        format!("item replace entity Attacker hotbar.2 with {multi}"),
    ] {
        let answer = s.command(&command)?;
        notes.line(format!("rcon {command} -> {}", answer.trim()));
    }
    s.wait(Duration::from_millis(500)).await?;

    let r = s.act("s19_hotbar_sword", &[Act::hotbar(A, 1)]).await?;
    notes.record(&r);
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::UPDATE_ATTRIBUTES,
        0,
        "update_attributes.sword_hotbar",
    );
    stage(
        notes,
        &mut s,
        &r,
        O,
        cb::UPDATE_ATTRIBUTES,
        0,
        "update_attributes.sword_hotbar_observer",
    );
    let r = s.act("s19_hotbar_empty", &[Act::hotbar(A, 0)]).await?;
    notes.record(&r);

    // Timing at one tick per second.
    let answer = s.command("tick rate 1")?;
    notes.line(format!("tick rate 1 -> {}", answer.trim()));
    s.set_quiet(3); // 2500 ms at 1 tick a second
    s.wait(Duration::from_millis(2500)).await?;
    for i in 0..6 {
        let slot = i16::from(i % 2 == 0);
        let r = s
            .act(
                &format!("s19_timing_{i}_slot{slot}"),
                &[Act::hotbar(A, slot)],
            )
            .await?;
        notes.record(&r);
        s.wait(Duration::from_millis(700 + 130 * i)).await?;
    }
    let answer = s.command("tick rate 20")?;
    notes.line(format!("tick rate 20 -> {}", answer.trim()));
    s.set_quiet(plank_testkit::combat_cases::COMBAT_QUIET_TICKS);
    s.act("s19_back_to_empty", &[Act::hotbar(A, 0)]).await?;
    s.wait(Duration::from_millis(1000)).await?;

    // Several dirty attributes at once.
    for i in 0..3 {
        let r = s
            .act(&format!("s19_multi_on_{i}"), &[Act::hotbar(A, 2)])
            .await?;
        notes.record(&r);
        if i == 0 {
            // Paper sends the player a lone max_health snapshot with its set_health first.
            stage(
                notes,
                &mut s,
                &r,
                A,
                cb::UPDATE_ATTRIBUTES,
                0,
                "update_attributes.paper_max_health",
            );
            stage(
                notes,
                &mut s,
                &r,
                A,
                cb::UPDATE_ATTRIBUTES,
                1,
                "update_attributes.multi",
            );
        }
        let r = s
            .act(&format!("s19_multi_off_{i}"), &[Act::hotbar(A, 0)])
            .await?;
        notes.record(&r);
    }

    // Armor.
    let r = s
        .act(
            "s19_armor_chest",
            &[Act::command(
                "item replace entity Attacker armor.chest with minecraft:diamond_chestplate",
            )],
        )
        .await?;
    notes.record(&r);
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::UPDATE_ATTRIBUTES,
        0,
        "update_attributes.armor_chest",
    );
    let r = s
        .act(
            "s19_armor_boots_netherite",
            &[Act::command(
                "item replace entity Attacker armor.feet with minecraft:netherite_boots",
            )],
        )
        .await?;
    notes.record(&r);
    let r = s
        .act(
            "s19_armor_off",
            &[
                Act::command("item replace entity Attacker armor.chest with minecraft:air"),
                Act::command("item replace entity Attacker armor.feet with minecraft:air"),
            ],
        )
        .await?;
    notes.record(&r);

    // Game modes.
    let r = s
        .act(
            "s19_creative",
            &[Act::command("gamemode creative Attacker")],
        )
        .await?;
    notes.record(&r);
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::UPDATE_ATTRIBUTES,
        0,
        "update_attributes.creative",
    );
    let r = s
        .act(
            "s19_survival",
            &[Act::command("gamemode survival Attacker")],
        )
        .await?;
    notes.record(&r);

    // Sprinting.
    let r = s.act("s19_sprint_start", &[Act::sprint(A, true)]).await?;
    notes.record(&r);
    let r = s.act("s19_sprint_stop", &[Act::sprint(A, false)]).await?;
    notes.record(&r);
    // The sword and sprinting dirty in the same tick.
    let r = s
        .act(
            "s19_sprint_and_sword",
            &[Act::sprint(A, true), Act::hotbar(A, 1)],
        )
        .await?;
    notes.record(&r);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S20: validation
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 S20)"]
fn s20_validation() {
    run("s20_validation", |notes| Box::pin(s20(notes)));
}

async fn s20(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    s.wait(Duration::from_millis(500)).await?;
    let v = s.id(V)?;

    // Range: the eye (y -58.38) lies within the victim's box height, so the eye-to-box distance
    // is the lateral gap: victim x - 0.3 - 0.5.
    for (label, x, creative) in [
        ("s20_survival_5_9", 6.7, false),
        ("s20_survival_6_1", 6.9, false),
        ("s20_creative_7_9", 8.7, true),
        ("s20_creative_8_1", 8.9, true),
    ] {
        if creative {
            s.command("gamemode creative Attacker")?;
        }
        s.place(V, [x, GROUND, 0.5], 90.0, 0.0).await?;
        s.wait(Duration::from_millis(800)).await?;
        let r = s.act(label, &[Act::attack(A, v), Act::punch(A)]).await?;
        notes.record(&r);
        summary(notes, &r, V, None);
        heal(&mut s, &[V]).await?;
    }
    s.command("gamemode survival Attacker")?;
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;

    // Interact: a missing id with and without the sneak flag, then the victim.
    for (label, target, sneak) in [
        ("s20_interact_missing_sneak", 999_999, true),
        ("s20_interact_missing_release", 999_999, false),
        ("s20_interact_victim_sneak", v, true),
        ("s20_interact_victim_release", v, false),
    ] {
        let r = s
            .act(label, &[Act::interact(A, target, [0.0, 1.0, 0.0], sneak)])
            .await?;
        notes.record(&r);
    }
    let r = s
        .act("s20_attack_missing", &[Act::attack(A, 999_999)])
        .await?;
    notes.record(&r);

    // The interact location frame: an armor stand with a helmet and boots, hit at heights
    // relative to the stand (head, feet) and at the absolute height of its head.
    let answer = s.command(
        "summon minecraft:armor_stand 0.5 -60 3.5 {Rotation:[180f,0f],equipment:{head:{id:\"minecraft:diamond_helmet\",count:1},feet:{id:\"minecraft:diamond_boots\",count:1}}}",
    )?;
    notes.line(format!("summon stand -> {}", answer.trim()));
    let r = s.act("s20_after_summon", &[Act::wait_ms(300)]).await?;
    notes.record(&r);
    let stand = s.find_entity("armor_stand");
    notes.line(format!("stand id {stand:?}"));
    if let Some(stand) = stand {
        let r = s
            .act(
                "s20_stand_relative_head",
                &[Act::interact(A, stand, [0.0, 1.8, 0.0], false)],
            )
            .await?;
        notes.record(&r);
        s.command("item replace entity Attacker weapon.mainhand with minecraft:air")?;
        s.wait(Duration::from_millis(300)).await?;
        let r = s
            .act(
                "s20_stand_relative_feet",
                &[Act::interact(A, stand, [0.0, 0.2, 0.0], false)],
            )
            .await?;
        notes.record(&r);
        s.command("item replace entity Attacker weapon.mainhand with minecraft:air")?;
        s.command(
            "item replace entity @e[type=minecraft:armor_stand,limit=1] armor.head with minecraft:diamond_helmet",
        )?;
        s.wait(Duration::from_millis(300)).await?;
        let r = s
            .act(
                "s20_stand_absolute_head",
                &[Act::interact(A, stand, [0.5, -58.2, 3.5], false)],
            )
            .await?;
        notes.record(&r);
        s.wait(Duration::from_millis(600)).await?;
        let r = s
            .act("s20_attack_stand", &[Act::attack(A, stand), Act::punch(A)])
            .await?;
        notes.record(&r);
    }

    // An item entity: Paper kicks.
    s.command(
        "summon minecraft:item 0.5 -60 2.5 {Item:{id:\"minecraft:stone\",count:1},PickupDelay:32767}",
    )?;
    let r = s.act("s20_after_item", &[Act::wait_ms(300)]).await?;
    notes.record(&r);
    if let Some(item) = s.find_entity("item") {
        let r = s.act("s20_attack_item", &[Act::attack(A, item)]).await?;
        notes.record(&r);
        s.rejoin(A).await?;
        s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
        let r = s
            .act(
                "s20_interact_item",
                &[Act::interact(A, item, [0.0, 0.1, 0.0], false)],
            )
            .await?;
        notes.record(&r);
    }

    // Itself: Paper's kick, for attack and interact.
    let me = s.id(A)?;
    let r = s.act("s20_attack_self", &[Act::attack(A, me)]).await?;
    notes.record(&r);
    s.rejoin(A).await?;
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    let me = s.id(A)?;
    let r = s
        .act(
            "s20_interact_self",
            &[Act::interact(A, me, [0.0, 1.0, 0.0], false)],
        )
        .await?;
    notes.record(&r);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S21: damage numbers
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10 S21)"]
fn s21_damage() {
    run("s21_damage", |notes| Box::pin(s21(notes)));
}

/// Heals the victim, then runs `commands` as one action.
async fn hit(s: &mut CombatScript<'_>, label: &str, commands: &[&str]) -> Result<CombatRecord> {
    heal(s, &[V]).await?;
    let steps: Vec<Act> = commands.iter().map(|c| Act::command(c)).collect();
    s.act(label, &steps).await
}

/// Vanilla's armor formula for comparison (floats like the server).
fn after_armor(damage: f32, armor: f32, toughness: f32) -> f32 {
    let f = 2.0 + toughness / 4.0;
    let effective = (armor - damage / f).clamp(armor * 0.2, 20.0);
    damage * (1.0 - effective / 25.0)
}

async fn s21(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;

    // Generic damage and a positioned explosion source (golden bodies).
    let r = hit(&mut s, "s21_generic_10", &["damage Victim 10"]).await?;
    notes.record(&r);
    summary(notes, &r, V, Some(10.0));
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::DAMAGE_EVENT,
        0,
        "damage_event.generic",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::HURT_ANIMATION,
        0,
        "hurt_animation.generic",
    );
    let r = hit(
        &mut s,
        "s21_explosion_at",
        &["damage Victim 2 minecraft:explosion at 3.5 -60 3.5"],
    )
    .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(2.0));
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::DAMAGE_EVENT,
        0,
        "damage_event.explosion_position",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::HURT_ANIMATION,
        0,
        "hurt_animation.explosion_position",
    );

    // Diamond armor with Protection IV on every piece.
    for (slot, item) in [
        ("head", "diamond_helmet"),
        ("chest", "diamond_chestplate"),
        ("legs", "diamond_leggings"),
        ("feet", "diamond_boots"),
    ] {
        let command = format!(
            "item replace entity Victim armor.{slot} with minecraft:{item}[minecraft:enchantments={{\"minecraft:protection\":4}}]"
        );
        let answer = s.command(&command)?;
        notes.line(format!("rcon {command} -> {}", answer.trim()));
    }
    let r = hit(
        &mut s,
        "s21_prot4_diamond_10",
        &["damage Victim 10 minecraft:player_attack by Attacker"],
    )
    .await?;
    notes.record(&r);
    summary(
        notes,
        &r,
        V,
        Some(after_armor(10.0, 20.0, 8.0) * (1.0 - 16.0 / 25.0)),
    );
    s.command("clear Victim")?;

    // The armor and toughness grid through attribute bases.
    let mut table = String::from("armor toughness damage -> dealt (formula)\n");
    for armor in [0.0f32, 5.0, 10.0, 20.0, 30.0] {
        for toughness in [0.0f32, 4.0, 8.0, 12.0] {
            s.command(&format!(
                "attribute Victim minecraft:armor base set {armor}"
            ))?;
            s.command(&format!(
                "attribute Victim minecraft:armor_toughness base set {toughness}"
            ))?;
            for damage in [4.0f32, 10.0, 16.0] {
                let label = format!("s21_grid_a{armor}_t{toughness}_d{damage}");
                let command = format!("damage Victim {damage} minecraft:player_attack by Attacker");
                let r = hit(&mut s, &label, &[&command]).await?;
                let observed = dealt(&r, V, 20.0);
                let _ = writeln!(
                    table,
                    "{armor} {toughness} {damage} -> {observed:?} ({})",
                    after_armor(damage, armor, toughness)
                );
                if armor == 20.0 && toughness == 8.0 && damage == 10.0 {
                    notes.record(&r);
                }
            }
        }
    }
    notes.line(table);
    s.command("attribute Victim minecraft:armor base reset")?;
    s.command("attribute Victim minecraft:armor_toughness base reset")?;

    // Resistance I..V.
    for amplifier in 0..5 {
        s.command(&format!(
            "effect give Victim minecraft:resistance 60 {amplifier} true"
        ))?;
        let r = hit(
            &mut s,
            &format!("s21_resistance_{}", amplifier + 1),
            &["damage Victim 10 minecraft:player_attack by Attacker"],
        )
        .await?;
        notes.record(&r);
        summary(
            notes,
            &r,
            V,
            Some(10.0 * (1.0 - 0.2 * (amplifier as f32 + 1.0)).max(0.0)),
        );
        s.command("effect clear Victim minecraft:resistance")?;
    }

    // Absorption II (8 points).
    s.command("effect give Victim minecraft:absorption 60 1 true")?;
    s.wait(Duration::from_millis(300)).await?;
    let r = hit(
        &mut s,
        "s21_absorption_6",
        &["damage Victim 6 minecraft:player_attack by Attacker"],
    )
    .await?;
    notes.record(&r);
    let r = hit(
        &mut s,
        "s21_absorption_then_10",
        &["damage Victim 10 minecraft:player_attack by Attacker"],
    )
    .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(8.0));
    s.command("effect clear Victim")?;

    // Difficulty scaling of a living non-player cause (an armor stand).
    s.command("summon minecraft:armor_stand 5.5 -60 5.5 {Tags:[\"x3src\"]}")?;
    s.wait(Duration::from_millis(300)).await?;
    for (difficulty, expected) in [
        ("easy", Some(6.0)),
        ("normal", Some(10.0)),
        ("hard", Some(15.0)),
        ("peaceful", None),
    ] {
        s.command(&format!("difficulty {difficulty}"))?;
        let r = hit(
            &mut s,
            &format!("s21_mob_attack_{difficulty}"),
            &["damage Victim 10 minecraft:mob_attack by @e[tag=x3src,limit=1]"],
        )
        .await?;
        notes.record(&r);
        summary(notes, &r, V, expected);
        if difficulty == "normal" {
            stage(
                notes,
                &mut s,
                &r,
                V,
                cb::DAMAGE_EVENT,
                0,
                "damage_event.mob_attack",
            );
        }
    }
    s.command("difficulty normal")?;

    // The invulnerability window: 5, 5, 7 within 10 ticks (in one burst and 3 ticks apart).
    let r = hit(
        &mut s,
        "s21_cooldown_burst_5_5_7",
        &[
            "damage Victim 5 minecraft:player_attack by Attacker",
            "damage Victim 5 minecraft:player_attack by Attacker",
            "damage Victim 7 minecraft:player_attack by Attacker",
        ],
    )
    .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));
    heal(&mut s, &[V]).await?;
    let r = s
        .act(
            "s21_cooldown_spaced_5_5_7",
            &[
                Act::command("damage Victim 5 minecraft:player_attack by Attacker"),
                Act::wait_ms(150),
                Act::command("damage Victim 5 minecraft:player_attack by Attacker"),
                Act::wait_ms(150),
                Act::command("damage Victim 7 minecraft:player_attack by Attacker"),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, V, Some(7.0));

    // A totem against lethal damage, then /kill through a totem.
    s.command("item replace entity Victim weapon.offhand with minecraft:totem_of_undying")?;
    let r = hit(
        &mut s,
        "s21_totem_lethal",
        &["damage Victim 100 minecraft:player_attack by Attacker"],
    )
    .await?;
    notes.record(&r);
    stage(
        notes,
        &mut s,
        &r,
        O,
        cb::ENTITY_EVENT,
        0,
        "entity_event.totem_observer",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::ENTITY_EVENT,
        0,
        "entity_event.totem_self",
    );
    s.command("effect clear Victim")?;
    s.command("item replace entity Victim weapon.offhand with minecraft:totem_of_undying")?;
    let r = hit(&mut s, "s21_kill_through_totem", &["kill Victim"]).await?;
    notes.record(&r);
    stage(
        notes,
        &mut s,
        &r,
        O,
        cb::ENTITY_EVENT,
        0,
        "entity_event.death_observer",
    );
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::DAMAGE_EVENT,
        0,
        "damage_event.generic_kill",
    );
    s.finish().await?;
    server.stop()
}
