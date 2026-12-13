//! M10b W0 X2: the Paper spikes for shields, the mace and spears (combat research CB S5, S7,
//! S11 and the M10b spikes S12–S15 of `reference/m10-research/M10-DESIGN.md` §8): shield block
//! and axe disable, a partial block, mace smashes by fall height with Density, Breach and Wind
//! Burst, spear jabs (`player_action` STAB), the spear's kinetic charge and Lunge, and shields
//! against explosions, positioned `/damage` and a summoned arrow.
//!
//! One-off research runs: `#[ignore]`, Docker only, one throwaway Paper per test, driven in real
//! time through `plank_testkit::combat_cases` (players are never frozen).
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --ignore-default-filter \
//!     --run-ignored only --no-capture -j 1 -E 'test(/^paper_m10b_combat::/)'
//! ```
//!
//! Every test writes its report to `target/fixture-staging/m10b-x2/<test>.txt` (and prints it);
//! the golden bodies go to `target/fixture-staging/m10b-x2/bodies/<packet>.<case>.bin` (copied
//! to `tests/fixtures/26.3/m10b/x2/`). The answers are in `reference/m10-research/spikes-m10b-x2.md`.
//!
//! The arena (as M10's combat spikes): a flat world (feet at y -60); Attacker at (0.5, -60, 0.5)
//! facing +x (yaw -90), Victim two blocks east at (2.5, -60, 0.5) facing west (yaw 90), Observer
//! at (0.5, -60, 6.5). Victims that take large hits get 1000 maximum health first, so every
//! number stays visible; they are healed with `instant_health` and left alone for more than their
//! invulnerability and the weapon's recharge between hits.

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
use plank_protocol::packets::play::InteractionHand;
use plank_testkit::combat_cases::{
    Act, CombatRecord, CombatScript, CombatServer, CombatSetup, Kind, healths,
};
use plank_testkit::fixtures::staging_dir;

const A: &str = "Attacker";
const V: &str = "Victim";
const O: &str = "Observer";
const W: &str = "Witness";

const GROUND: f64 = -60.0;

/// The maximum health given to victims of large hits.
const TANK: f32 = 1000.0;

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
        staging_dir().join("m10b-x2")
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

/// Runs an RCON command and notes its answer.
fn cmd(notes: &mut Notes, script: &mut CombatScript<'_>, command: &str) -> Result<()> {
    let answer = script.command(command)?;
    notes.line(format!("rcon `{command}` -> {}", answer.trim()));
    Ok(())
}

async fn arena(script: &mut CombatScript<'_>) -> Result<()> {
    script.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    script.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    script.place(O, [0.5, GROUND, 6.5], 180.0, 0.0).await
}

/// Gives `name` [`TANK`] maximum health and heals it.
async fn tank(notes: &mut Notes, script: &mut CombatScript<'_>, name: &str) -> Result<()> {
    cmd(
        notes,
        script,
        &format!("attribute {name} minecraft:max_health base set {TANK}"),
    )?;
    heal(script, &[name], 600).await
}

/// Heals `names` to full (instant health 4096) and lets `ms` pass.
async fn heal(script: &mut CombatScript<'_>, names: &[&str], ms: u64) -> Result<()> {
    for name in names {
        script.command(&format!(
            "effect give {name} minecraft:instant_health 1 10 true"
        ))?;
    }
    script.wait(Duration::from_millis(ms)).await
}

/// Every health `names` received during `record`, as one line.
fn summary(notes: &mut Notes, record: &CombatRecord, names: &[&str]) {
    let mut line = format!("SUMMARY {}:", record.label);
    for name in names {
        let all = record.player(name).map_or_default(healths);
        let _ = write!(line, " {name} healths {all:?};");
    }
    notes.line(line);
}

fn hit(attacker: &str, target: i32) -> Vec<Act> {
    vec![Act::attack(attacker, target), Act::punch(attacker)]
}

/// Raises the item in `hand` facing `yaw` and waits `ms` (a shield blocks after 5 ticks).
fn raise(who: &str, hand: InteractionHand, yaw: f32, ms: u64) -> Vec<Act> {
    vec![Act::use_item(who, hand, yaw, 0.0), Act::wait_ms(ms)]
}

/// Moves `who` straight down from `top` to `bottom` in steps of at most one block, never on
/// the ground (the server adds each step to the fall distance).
fn fall_steps(who: &str, x: f64, z: f64, top: f64, bottom: f64) -> Vec<Act> {
    let mut steps = Vec::new();
    let mut y = top;
    while y > bottom {
        y = (y - 1.0).max(bottom);
        steps.push(Act::move_to(who, [x, y, z], false));
    }
    steps
}

/// A source position at `angle` degrees from the facing of a player at (`x`, `z`) whose yaw is
/// 90 (facing -x), `radius` blocks away, at feet height.
fn around(x: f64, z: f64, angle: f64, radius: f64) -> [f64; 3] {
    let a = angle.to_radians();
    [x - radius * a.cos(), GROUND, z + radius * a.sin()]
}

// =============================================================================================
// CB S5: shield block and axe disable
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b CB S5)"]
fn s5_shield_block() {
    run("s5_shield_block", |notes| Box::pin(s5(notes)));
}

async fn s5(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    s.also_record(&[cb::LEVEL_EVENT]);
    arena(&mut s).await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.0 with minecraft:diamond_sword",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.1 with minecraft:iron_axe",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Victim weapon.offhand with minecraft:shield",
    )?;
    s.wait(Duration::from_millis(1500)).await?;
    let v = s.id(V)?;
    notes.line(format!(
        "ids: Attacker {} Victim {v} Observer {}",
        s.id(A)?,
        s.id(O)?
    ));

    // Raising the shield: what everyone sees.
    let r = s
        .act("s5_raise", &raise(V, InteractionHand::OffHand, 90.0, 600))
        .await?;
    notes.record(&r);
    stage(
        notes,
        &mut s,
        &r,
        O,
        cb::SET_ENTITY_DATA,
        0,
        "set_entity_data.shield_raised",
    );

    // A full-strength sword hit on the raised shield.
    let r = s.act("s5_sword_blocked", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    stage(notes, &mut s, &r, A, cb::SOUND, 0, "sound.shield_block");
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::SET_ENTITY_MOTION,
        0,
        "set_entity_motion.blocked_attacker",
    );

    // The same 700 ms later (Paper's damage tick after a full block).
    s.wait(Duration::from_millis(700)).await?;
    let r = s.act("s5_sword_blocked_again", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);

    // A fist (1 damage, under the durability threshold of 3).
    s.act("s5_select_empty", &[Act::hotbar(A, 2), Act::wait_ms(1000)])
        .await?;
    let r = s.act("s5_fist_blocked", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);

    // The axe disables the shield: cooldown 100, use stopped, break sound.
    let r = s
        .act("s5_select_axe", &[Act::hotbar(A, 1), Act::wait_ms(1600)])
        .await?;
    notes.record(&r);
    let r = s.act("s5_axe_disable", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::COOLDOWN,
        0,
        "cooldown.shield_disabled",
    );

    // Raising it again during the cooldown.
    let r = s
        .act(
            "s5_raise_during_cooldown",
            &raise(V, InteractionHand::OffHand, 90.0, 600),
        )
        .await?;
    notes.record(&r);
    let r = s
        .act("s5_release_during_cooldown", &[Act::release(V)])
        .await?;
    notes.record(&r);
    // The cooldown ends 100 ticks after the hit.
    let r = s.act("s5_cooldown_end", &[Act::wait_ms(4500)]).await?;
    notes.record(&r);
    heal(&mut s, &[V], 300).await?;

    // An axe hit on an unraised shield: no cooldown.
    let r = s.act("s5_axe_unraised", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1600).await?;

    // The block delay: a hit 2 ticks after raising is not blocked.
    let mut steps = raise(V, InteractionHand::OffHand, 90.0, 100);
    steps.extend(hit(A, v));
    let r = s.act("s5_block_delay_2_ticks", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    let r = s.act("s5_release", &[Act::release(V)]).await?;
    notes.record(&r);
    stage(
        notes,
        &mut s,
        &r,
        O,
        cb::SET_ENTITY_DATA,
        0,
        "set_entity_data.shield_lowered",
    );
    heal(&mut s, &[V], 1600).await?;

    // From behind: the victim faces away (yaw -90).
    s.place(V, [2.5, GROUND, 0.5], -90.0, 0.0).await?;
    let mut steps = raise(V, InteractionHand::OffHand, -90.0, 600);
    steps.extend(hit(A, v));
    steps.push(Act::release(V));
    let r = s.act("s5_from_behind", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    heal(&mut s, &[V], 1600).await?;

    // A shield in the main hand, disabled by the axe.
    cmd(
        notes,
        &mut s,
        "item replace entity Victim weapon.offhand with minecraft:air",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Victim weapon.mainhand with minecraft:shield",
    )?;
    s.wait(Duration::from_millis(500)).await?;
    let mut steps = raise(V, InteractionHand::MainHand, 90.0, 600);
    steps.extend(hit(A, v));
    let r = s.act("s5_main_hand_axe_disable", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// CB S7: partial block with a custom `blocks_attacks`
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b CB S7)"]
fn s7_partial_block() {
    run("s7_partial_block", |notes| Box::pin(s7(notes)));
}

/// A shield whose only reduction blocks half of any damage within 90 degrees.
const HALF_SHIELD: &str = "minecraft:shield[minecraft:blocks_attacks={block_delay_seconds:0.25f,\
    damage_reductions:[{base:0.0f,factor:0.5f}],\
    item_damage:{threshold:3.0f,base:1.0f,factor:1.0f},\
    block_sound:\"minecraft:item.shield.block\",disabled_sound:\"minecraft:item.shield.break\"}]";

async fn s7(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.0 with minecraft:diamond_sword",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.1 with minecraft:iron_axe",
    )?;
    cmd(
        notes,
        &mut s,
        &format!("item replace entity Victim weapon.offhand with {HALF_SHIELD}"),
    )?;
    s.wait(Duration::from_millis(1500)).await?;
    let v = s.id(V)?;

    // Sword 7: half blocked.
    let mut steps = raise(V, InteractionHand::OffHand, 90.0, 600);
    steps.extend(hit(A, v));
    let r = s.act("s7_sword_half", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::SET_ENTITY_MOTION,
        0,
        "set_entity_motion.partial_block_victim",
    );
    heal(&mut s, &[V], 1300).await?;

    // Again 700 ms later, the shield still raised.
    let r = s.act("s7_sword_half_again", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 300).await?;

    // The axe on a half shield: disabled?
    s.act("s7_select_axe", &[Act::hotbar(A, 1), Act::wait_ms(1600)])
        .await?;
    let r = s.act("s7_axe_half", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    s.act("s7_release", &[Act::release(V), Act::wait_ms(5500)])
        .await?;
    heal(&mut s, &[V], 300).await?;

    // `/damage` by the attacker (no weapon involved) and at a position.
    let mut steps = raise(V, InteractionHand::OffHand, 90.0, 600);
    steps.push(Act::command(
        "damage Victim 6 minecraft:player_attack by Attacker",
    ));
    let r = s.act("s7_damage_by_attacker", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 700).await?;
    let r = s
        .act(
            "s7_damage_at_front",
            &[Act::command(
                "damage Victim 6 minecraft:mob_attack at 0.5 -60 0.5",
            )],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, &[V]);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// CB S11: the mace
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b CB S11)"]
fn s11_mace() {
    run("s11_mace", |notes| Box::pin(s11(notes)));
}

/// One smash: the attacker teleported `height` blocks up, falls in one-block steps to the
/// ground (never on it), attacks, punches, then lands.
async fn smash(
    s: &mut CombatScript<'_>,
    label: &str,
    target: i32,
    height: f64,
) -> Result<CombatRecord> {
    s.place(A, [0.5, GROUND + height, 0.5], -90.0, 0.0).await?;
    let mut steps = fall_steps(A, 0.5, 0.5, GROUND + height, GROUND);
    steps.extend(hit(A, target));
    steps.push(Act::wait_ms(150));
    steps.push(Act::move_to(A, [0.5, GROUND, 0.5], true));
    s.act(label, &steps).await
}

async fn s11(notes: &mut Notes) -> Result<()> {
    let setup = CombatSetup::default().with_players(&[A, V, O, W]);
    let server = CombatServer::start(Kind::Paper, &setup)?;
    let mut s = CombatScript::start(&server).await?;
    s.also_record(&[cb::LEVEL_EVENT, cb::EXPLODE]);
    arena(&mut s).await?;
    // Observer 2 blocks from the victim (pushed), Witness 4 blocks away (not).
    s.place(O, [2.5, GROUND, 2.5], 180.0, 0.0).await?;
    s.place(W, [2.5, GROUND, 4.5], 180.0, 0.0).await?;
    tank(notes, &mut s, V).await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.0 with minecraft:mace",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.1 with minecraft:mace[minecraft:enchantments={\"minecraft:density\":5}]",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.2 with minecraft:mace[minecraft:enchantments={\"minecraft:breach\":4}]",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.3 with minecraft:mace[minecraft:enchantments={\"minecraft:wind_burst\":1}]",
    )?;
    s.wait(Duration::from_millis(2000)).await?;
    let v = s.id(V)?;
    notes.line(format!(
        "ids: Attacker {} Victim {v} Observer {} Witness {}",
        s.id(A)?,
        s.id(O)?,
        s.id(W)?
    ));

    // On the ground: no smash.
    let r = s.act("s11_ground", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 2000).await?;

    // A fall without a hit (the attacker's own fall damage, for reference).
    s.place(A, [0.5, GROUND + 5.0, 0.5], -90.0, 0.0).await?;
    let mut steps = fall_steps(A, 0.5, 0.5, GROUND + 5.0, GROUND);
    steps.push(Act::move_to(A, [0.5, GROUND, 0.5], true));
    let r = s.act("s11_fall_5_no_hit", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[A]);
    heal(&mut s, &[A], 2000).await?;

    for height in [1.5, 1.6, 3.0, 5.0, 5.5, 10.0] {
        let label = format!("s11_smash_{height}");
        let r = smash(&mut s, &label, v, height).await?;
        notes.record(&r);
        summary(notes, &r, &[A, V, O, W]);
        if height == 3.0 {
            stage(
                notes,
                &mut s,
                &r,
                A,
                cb::LEVEL_EVENT,
                0,
                "level_event.mace_smash",
            );
            stage(
                notes,
                &mut s,
                &r,
                A,
                cb::SET_ENTITY_MOTION,
                0,
                "set_entity_motion.mace_attacker",
            );
            stage(
                notes,
                &mut s,
                &r,
                O,
                cb::SET_ENTITY_MOTION,
                0,
                "set_entity_motion.mace_area",
            );
        }
        heal(&mut s, &[A, V, O], 2000).await?;
    }

    // Density V at 3 blocks.
    s.act(
        "s11_select_density",
        &[Act::hotbar(A, 1), Act::wait_ms(2000)],
    )
    .await?;
    let r = smash(&mut s, "s11_density5_3", v, 3.0).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[A, V, O], 2000).await?;

    // Breach IV against a diamond chestplate, and the plain mace against it.
    cmd(
        notes,
        &mut s,
        "item replace entity Victim armor.chest with minecraft:diamond_chestplate",
    )?;
    s.act(
        "s11_select_breach",
        &[Act::hotbar(A, 2), Act::wait_ms(2000)],
    )
    .await?;
    let r = smash(&mut s, "s11_breach4_3_armor", v, 3.0).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[A, V, O], 300).await?;
    s.act("s11_select_plain", &[Act::hotbar(A, 0), Act::wait_ms(2000)])
        .await?;
    let r = smash(&mut s, "s11_plain_3_armor", v, 3.0).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    cmd(
        notes,
        &mut s,
        "item replace entity Victim armor.chest with minecraft:air",
    )?;
    heal(&mut s, &[A, V, O], 300).await?;

    // Wind Burst I at 3 blocks: the attacker is launched.
    s.act(
        "s11_select_wind_burst",
        &[Act::hotbar(A, 3), Act::wait_ms(2000)],
    )
    .await?;
    let r = smash(&mut s, "s11_wind_burst1_3", v, 3.0).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V, O, W]);
    stage(notes, &mut s, &r, A, cb::EXPLODE, 0, "explode.wind_burst");
    heal(&mut s, &[A, V, O], 2000).await?;

    // The smash on a victim off the ground (smash_air).
    s.act(
        "s11_select_plain_again",
        &[Act::hotbar(A, 0), Act::wait_ms(2000)],
    )
    .await?;
    s.place(V, [2.5, GROUND + 1.0, 0.5], 90.0, 0.0).await?;
    s.act(
        "s11_victim_airborne",
        &[Act::move_to(V, [2.5, GROUND + 0.5, 0.5], false)],
    )
    .await?;
    let r = smash(&mut s, "s11_smash_3_victim_in_air", v, 3.0).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S12: spear jab
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b S12)"]
fn s12_spear_jab() {
    run("s12_spear_jab", |notes| Box::pin(s12(notes)));
}

async fn s12(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    tank(notes, &mut s, V).await?;
    tank(notes, &mut s, O).await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.0 with minecraft:iron_spear",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.1 with minecraft:wooden_spear",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.2 with minecraft:netherite_spear",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.3 with minecraft:iron_spear[minecraft:enchantments={\"minecraft:lunge\":2}]",
    )?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.4 with minecraft:iron_spear[minecraft:enchantments={\"minecraft:sharpness\":5}]",
    )?;
    s.wait(Duration::from_millis(1500)).await?;
    let v = s.id(V)?;
    notes.line(format!(
        "ids: Attacker {} Victim {v} Observer {}",
        s.id(A)?,
        s.id(O)?
    ));

    // Distance: the victim's feet x (the attacker's eye is at x 0.5, the reach is 2 to 4.5).
    for x in [1.5, 2.0, 2.2, 3.5, 5.3, 5.4, 5.5] {
        s.place(V, [x, GROUND, 0.5], 90.0, 0.0).await?;
        let r = s.act(&format!("s12_stab_at_{x}"), &[Act::stab(A)]).await?;
        notes.record(&r);
        summary(notes, &r, &[A, V]);
        if x == 3.5 {
            stage(
                notes,
                &mut s,
                &r,
                O,
                cb::SWING_ANIMATION,
                0,
                "swing_animation.stab",
            );
        }
        heal(&mut s, &[V], 1300).await?;
    }
    s.place(V, [3.5, GROUND, 0.5], 90.0, 0.0).await?;

    // What the client might send around it.
    let r = s
        .act("s12_stab_then_punch", &[Act::stab(A), Act::punch(A)])
        .await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;
    let r = s
        .act("s12_punch_then_stab", &[Act::punch(A), Act::stab(A)])
        .await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;
    let r = s.act("s12_attack_with_spear", &hit(A, v)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;
    let r = s
        .act(
            "s12_attack_then_stab",
            &[Act::attack(A, v), Act::stab(A), Act::punch(A)],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;

    // Charge: a stab 300 ms after a full one (not recharged), then two stabs at once.
    let r = s
        .act(
            "s12_stab_recharging",
            &[Act::stab(A), Act::wait_ms(300), Act::stab(A)],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;
    let r = s
        .act("s12_two_stabs_at_once", &[Act::stab(A), Act::stab(A)])
        .await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;

    // Two players on the ray.
    s.place(O, [4.6, GROUND, 0.5], 90.0, 0.0).await?;
    let r = s.act("s12_two_in_line", &[Act::stab(A)]).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V, O]);
    s.place(O, [0.5, GROUND, 6.5], 180.0, 0.0).await?;
    heal(&mut s, &[V, O], 1300).await?;

    // Other spears and Sharpness.
    for (slot, name) in [(1, "wooden"), (2, "netherite"), (4, "iron_sharpness5")] {
        s.act(
            &format!("s12_select_{name}"),
            &[Act::hotbar(A, slot), Act::wait_ms(1600)],
        )
        .await?;
        let r = s.act(&format!("s12_stab_{name}"), &[Act::stab(A)]).await?;
        notes.record(&r);
        summary(notes, &r, &[A, V]);
        heal(&mut s, &[V], 1300).await?;
    }

    // Lunge II: at the victim, then into the air (the victim out of reach).
    s.act("s12_select_lunge", &[Act::hotbar(A, 3), Act::wait_ms(1600)])
        .await?;
    let r = s.act("s12_lunge_hit", &[Act::stab(A)]).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    stage(
        notes,
        &mut s,
        &r,
        A,
        cb::SET_ENTITY_MOTION,
        0,
        "set_entity_motion.lunge",
    );
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    heal(&mut s, &[V], 1300).await?;
    s.place(V, [12.5, GROUND, 0.5], 90.0, 0.0).await?;
    let r = s.act("s12_lunge_air", &[Act::stab(A)]).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.place(V, [3.5, GROUND, 0.5], 90.0, 0.0).await?;
    s.wait(Duration::from_millis(1300)).await?;

    // A stab on a raised shield.
    s.act("s12_select_iron", &[Act::hotbar(A, 0), Act::wait_ms(1600)])
        .await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Victim weapon.offhand with minecraft:shield",
    )?;
    let mut steps = raise(V, InteractionHand::OffHand, 90.0, 600);
    steps.push(Act::stab(A));
    steps.push(Act::wait_ms(300));
    steps.push(Act::release(V));
    let r = s.act("s12_stab_on_shield", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;

    // Creative reach (2 to 6.5).
    cmd(notes, &mut s, "gamemode creative Attacker")?;
    s.place(V, [6.9, GROUND, 0.5], 90.0, 0.0).await?;
    s.wait(Duration::from_millis(1300)).await?;
    let r = s.act("s12_creative_stab_at_6.9", &[Act::stab(A)]).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S13: spear kinetic charge
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b S13)"]
fn s13_spear_charge() {
    run("s13_spear_charge", |notes| Box::pin(s13(notes)));
}

/// Holds use on the spear, waits `delay_ms`, then moves `steps` client ticks of `speed`
/// blocks east (one every 50 ms), then releases.
fn charge(delay_ms: u64, speed: f64, steps: usize) -> Vec<Act> {
    let mut acts = vec![
        Act::use_item(A, InteractionHand::MainHand, -90.0, 0.0),
        Act::wait_ms(delay_ms),
    ];
    let mut x = 0.5;
    for _ in 0..steps {
        x += speed;
        acts.push(Act::move_to(A, [x, GROUND, 0.5], true));
        acts.push(Act::wait_ms(50));
    }
    acts.push(Act::release(A));
    acts
}

async fn s13(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    arena(&mut s).await?;
    tank(notes, &mut s, V).await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Attacker hotbar.0 with minecraft:iron_spear",
    )?;
    s.wait(Duration::from_millis(1500)).await?;

    // Holding use without moving: the start sound, the living flags, no hit.
    s.place(V, [4.5, GROUND, 0.5], 90.0, 0.0).await?;
    let r = s.act("s13_hold_still", &charge(1500, 0.0, 0)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;

    // Approaches at 0.2, 0.3 and 0.5 blocks per tick (4, 6, 10 blocks per second) from 8 blocks.
    for (speed, steps) in [(0.2, 30), (0.3, 22), (0.5, 13)] {
        s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
        s.place(V, [8.5, GROUND, 0.5], 90.0, 0.0).await?;
        s.wait(Duration::from_millis(1300)).await?;
        let r = s
            .act(&format!("s13_charge_{speed}"), &charge(700, speed, steps))
            .await?;
        notes.record(&r);
        summary(notes, &r, &[A, V]);
        heal(&mut s, &[V], 1300).await?;
    }

    // Moving before the delay (12 ticks for iron): no hit until it passes.
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.place(V, [4.5, GROUND, 0.5], 90.0, 0.0).await?;
    s.wait(Duration::from_millis(1300)).await?;
    let r = s.act("s13_charge_at_once_0.3", &charge(0, 0.3, 14)).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    heal(&mut s, &[V], 1300).await?;

    // Standing in reach while moving back and forth: the contact memory (one hit per target
    // per 10 ticks?).
    s.place(A, [0.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.place(V, [4.5, GROUND, 0.5], 90.0, 0.0).await?;
    s.wait(Duration::from_millis(1300)).await?;
    let mut acts = vec![
        Act::use_item(A, InteractionHand::MainHand, -90.0, 0.0),
        Act::wait_ms(700),
    ];
    for i in 0..30 {
        let x = if i % 2 == 0 { 0.8 } else { 0.5 };
        acts.push(Act::move_to(A, [x, GROUND, 0.5], true));
        acts.push(Act::wait_ms(50));
    }
    acts.push(Act::release(A));
    let r = s.act("s13_contact_memory", &acts).await?;
    notes.record(&r);
    summary(notes, &r, &[A, V]);
    s.finish().await?;
    server.stop()
}

// =============================================================================================
// S14 (and S15): shields against other sources
// =============================================================================================

#[test]
#[ignore = "one-off Paper spike (M10b S14)"]
fn s14_shield_sources() {
    run("s14_shield_sources", |notes| Box::pin(s14(notes)));
}

/// Raises the victim's shield (facing -x), runs `command`, waits, releases.
fn shielded(command: &str) -> Vec<Act> {
    let mut steps = raise(V, InteractionHand::OffHand, 90.0, 600);
    steps.push(Act::command(command));
    steps.push(Act::wait_ms(600));
    steps.push(Act::release(V));
    steps
}

async fn s14(notes: &mut Notes) -> Result<()> {
    let server = CombatServer::start(Kind::Paper, &CombatSetup::default())?;
    let mut s = CombatScript::start(&server).await?;
    s.also_record(&[cb::EXPLODE, cb::LEVEL_EVENT]);
    arena(&mut s).await?;
    tank(notes, &mut s, V).await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Victim weapon.offhand with minecraft:shield",
    )?;
    s.wait(Duration::from_millis(500)).await?;

    // The blocked angle: `/damage ... at` a point 2 blocks away at an angle from the facing.
    for angle in [0.0, 45.0, 89.0, 90.0, 91.0, 135.0, 180.0] {
        let [sx, sy, sz] = around(2.5, 0.5, angle, 2.0);
        let command = format!("damage Victim 5 minecraft:mob_attack at {sx} {sy} {sz}");
        let r = s
            .act(&format!("s14_angle_{angle}"), &shielded(&command))
            .await?;
        notes.record(&r);
        summary(notes, &r, &[V]);
        heal(&mut s, &[V], 700).await?;
    }

    // No position (never blocked), a bypassing type, `by` the attacker in front.
    for (label, command) in [
        ("s14_no_position", "damage Victim 5 minecraft:mob_attack"),
        (
            "s14_generic_at_front",
            "damage Victim 5 minecraft:generic at 0.5 -60 0.5",
        ),
        (
            "s14_by_attacker",
            "damage Victim 5 minecraft:player_attack by Attacker",
        ),
    ] {
        let r = s.act(label, &shielded(command)).await?;
        notes.record(&r);
        summary(notes, &r, &[V]);
        heal(&mut s, &[V], 700).await?;
    }

    // Durability per blocked amount (threshold 3, base 1, factor 1).
    for amount in [2.0, 2.9, 3.0, 5.0, 10.5] {
        let command = format!("damage Victim {amount} minecraft:mob_attack at 0.5 -60 0.5");
        let r = s
            .act(&format!("s14_durability_{amount}"), &shielded(&command))
            .await?;
        notes.record(&r);
        summary(notes, &r, &[V]);
        heal(&mut s, &[V], 700).await?;
    }

    // A shield 6 uses from breaking blocks 10: it breaks.
    cmd(
        notes,
        &mut s,
        "item replace entity Victim weapon.offhand with minecraft:shield[minecraft:damage=330]",
    )?;
    s.wait(Duration::from_millis(500)).await?;
    let r = s
        .act(
            "s14_shield_breaks",
            &shielded("damage Victim 10 minecraft:mob_attack at 0.5 -60 0.5"),
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, &[V]);
    heal(&mut s, &[V], 700).await?;
    cmd(
        notes,
        &mut s,
        "item replace entity Victim weapon.offhand with minecraft:shield",
    )?;

    // Explosions: TNT 2 blocks in front, then behind (the others far away).
    s.place(A, [0.5, GROUND, 14.5], 180.0, 0.0).await?;
    s.place(O, [-12.5, GROUND, 0.5], -90.0, 0.0).await?;
    s.wait(Duration::from_millis(500)).await?;
    let r = s
        .act(
            "s14_tnt_front",
            &[
                shielded("summon minecraft:tnt 0.5 -60 0.5 {fuse:1}"),
                refill_steps(),
            ]
            .concat(),
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, &[V]);
    stage(
        notes,
        &mut s,
        &r,
        V,
        cb::SOUND,
        0,
        "sound.shield_block_explosion",
    );
    refill(&mut s)?;
    heal(&mut s, &[V], 700).await?;
    s.place(V, [2.5, GROUND, 0.5], -90.0, 0.0).await?;
    let mut steps = raise(V, InteractionHand::OffHand, -90.0, 600);
    steps.push(Act::command("summon minecraft:tnt 0.5 -60 0.5 {fuse:1}"));
    steps.push(Act::wait_ms(600));
    steps.extend(refill_steps());
    steps.push(Act::release(V));
    let r = s.act("s14_tnt_behind", &steps).await?;
    notes.record(&r);
    summary(notes, &r, &[V]);
    s.place(V, [2.5, GROUND, 0.5], 90.0, 0.0).await?;
    refill(&mut s)?;
    heal(&mut s, &[V], 700).await?;

    // S15 (if trivial): a summoned arrow flying into the raised shield.
    s.place(A, [0.5, GROUND, 6.5], 180.0, 0.0).await?;
    s.wait(Duration::from_millis(500)).await?;
    let r = s
        .act(
            "s15_arrow_on_shield",
            &shielded("summon minecraft:arrow -1.5 -58.6 0.5 {Motion:[1.5d,0.0d,0.0d]}"),
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, &[V]);
    heal(&mut s, &[V], 700).await?;
    let r = s
        .act(
            "s15_arrow_unshielded",
            &[
                Act::command("summon minecraft:arrow -1.5 -58.6 0.5 {Motion:[1.5d,0.0d,0.0d]}"),
                Act::wait_ms(600),
            ],
        )
        .await?;
    notes.record(&r);
    summary(notes, &r, &[V]);
    s.finish().await?;
    server.stop()
}

/// Refills the craters the TNT left around the victim (an unsupported player is kicked for
/// flying) and removes the dropped blocks.
fn refill(script: &mut CombatScript<'_>) -> Result<()> {
    for command in REFILL {
        script.command(command)?;
    }
    Ok(())
}

/// The refill commands of [`refill`].
const REFILL: [&str; 3] = [
    "fill -5 -63 -5 6 -62 6 minecraft:dirt",
    "fill -5 -61 -5 6 -61 6 minecraft:grass_block",
    "kill @e[type=minecraft:item]",
];

/// [`refill`] as script steps, run right after an explosion.
fn refill_steps() -> Vec<Act> {
    REFILL.iter().map(|c| Act::command(c)).collect()
}
