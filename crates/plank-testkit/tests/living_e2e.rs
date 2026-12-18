//! M10 W5-SL: a player's living state across a relog and a restart, end to end on an
//! in-process Plank (M10 design §3 W5 row SL, §4 "End to end"; D22, D27, D28, D33).
//!
//! Alpha is hurt, made hungry, given two effects and some experience; it quits and joins again,
//! and later the server stops and starts again on its saved world. Each join must send the
//! same health, food and saturation (`set_health`), the effects with the remaining duration
//! and the update flags (no blend bit: a resend is an update, D27), the same experience
//! (`set_experience`), and the effect's attribute modifier; and the effects must keep
//! counting down.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^living_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{SetExperience, SetHealth, UpdateMobEffect};
use plank_protocol::{State, decode_exact};
use plank_testkit::client::JoinTrace;
use plank_testkit::living_cases::{LivingCrew, entry};
use plank_testkit::tick_cases::{Kind, TickServer, TickSetup};

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// What a client knows of its own living state after a trace.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    /// The last `set_health`: health, food, saturation.
    health: (f32, i32, f32),
    /// The last `set_experience`: progress, level, total.
    experience: (f32, i32, i32),
    /// The effects from the `update_mob_effect`s since `from` (the last per effect): name,
    /// amplifier, duration, flags.
    effects: Vec<(String, i32, i32, u8)>,
    /// Whether an `update_attributes` since `from` carried the speed effect's modifier.
    speed_modifier: bool,
}

fn seen(trace: &JoinTrace, from: usize) -> Result<Seen> {
    let play = |id: i32| {
        trace
            .packets
            .iter()
            .filter(move |p| p.state == State::Play && p.id == id)
    };
    let health: SetHealth = decode_exact(
        &play(cb::SET_HEALTH)
            .next_back()
            .context("no set_health")?
            .body,
    )?;
    let experience: SetExperience = decode_exact(
        &play(cb::SET_EXPERIENCE)
            .next_back()
            .context("no set_experience")?
            .body,
    )?;
    let mut effects: Vec<(String, i32, i32, u8)> = Vec::new();
    for packet in trace.packets.iter().skip(from) {
        if packet.state != State::Play || packet.id != cb::UPDATE_MOB_EFFECT {
            continue;
        }
        let e: UpdateMobEffect = decode_exact(&packet.body)?;
        let name = entry("minecraft:mob_effect", e.effect.0);
        effects.retain(|(n, ..)| *n != name);
        effects.push((name, e.amplifier.0, e.duration.0, e.flags));
    }
    effects.sort();
    let speed_modifier = trace
        .packets
        .iter()
        .skip(from)
        .filter(|p| p.state == State::Play && p.id == cb::UPDATE_ATTRIBUTES)
        .any(|p| {
            p.body
                .windows(b"effect.speed".len())
                .any(|w| w == b"effect.speed")
        });
    Ok(Seen {
        health: (health.health, health.food.0, health.saturation),
        experience: (experience.progress, experience.level.0, experience.total.0),
        effects,
        speed_modifier,
    })
}

/// Hurts Alpha, drains some food, gives speed II and resistance I and experience; returns
/// what the client saw last.
async fn prepare(server: &TickServer) -> Result<Seen> {
    let mut crew = LivingCrew::join(server, &["Alpha"]).await?;
    crew.rcons(&[
        "difficulty normal",
        "gamerule natural_health_regeneration false",
        "gamerule log_admin_commands false",
    ])
    .await?;
    crew.rcon("damage Alpha 7 minecraft:generic").await?;
    crew.pump(Duration::from_millis(600)).await?;
    crew.rcon("effect give Alpha minecraft:hunger 2 255")
        .await?;
    crew.pump(Duration::from_millis(2500)).await?;
    crew.rcons(&[
        "effect give Alpha minecraft:speed 120 1",
        "effect give Alpha minecraft:resistance 90 0",
        "xp add Alpha 5 levels",
        "xp add Alpha 3 points",
    ])
    .await?;
    crew.pump(Duration::from_secs(1)).await?;
    let before = seen(crew.get("Alpha")?.trace(), 0)?;
    crew.finish();
    Ok(before)
}

/// Joins Alpha again and returns what the join sent.
async fn rejoin(server: &TickServer) -> Result<Seen> {
    let crew = LivingCrew::join(server, &["Alpha"]).await?;
    let after = seen(crew.get("Alpha")?.trace(), 0)?;
    crew.finish();
    Ok(after)
}

/// The join kept what the client saw before (effects counted down by at most `elapsed`
/// ticks plus a margin).
fn check_kept(label: &str, before: &Seen, after: &Seen, elapsed_ticks: i32) -> Result<()> {
    println!("{label}: before {before:?}\n{label}: after {after:?}");
    ensure!(
        after.health == before.health,
        "{label}: set_health {:?} became {:?}",
        before.health,
        after.health
    );
    ensure!(
        after.experience == before.experience,
        "{label}: set_experience {:?} became {:?}",
        before.experience,
        after.experience
    );
    ensure!(
        after.speed_modifier,
        "{label}: no update_attributes with the speed modifier"
    );
    let names = |s: &Seen| -> Vec<(String, i32)> {
        s.effects
            .iter()
            .filter(|(n, ..)| n == "speed" || n == "resistance")
            .map(|(n, a, ..)| (n.clone(), *a))
            .collect()
    };
    ensure!(
        names(after) == [("resistance".to_owned(), 0), ("speed".to_owned(), 1)],
        "{label}: effects after the join {:?}",
        after.effects
    );
    for (name, _, duration, flags) in &after.effects {
        let (_, _, earlier, _) = before
            .effects
            .iter()
            .find(|(n, ..)| n == name)
            .with_context(|| format!("{label}: {name} was not active before"))?;
        ensure!(
            duration <= earlier && *duration >= earlier - elapsed_ticks,
            "{label}: {name} duration {earlier} became {duration} ({elapsed_ticks} ticks allowed)"
        );
        ensure!(
            *flags == 0b0110,
            "{label}: {name} resent with flags {flags:04b} (visible and icon, no blend expected)"
        );
    }
    Ok(())
}

/// Health, food, saturation, effects and experience survive a relog and a restart.
#[test]
fn relog_and_restart_keep_health_food_effects_and_experience() {
    let setup = TickSetup::default();
    let server = TickServer::start(Kind::Plank, &setup).unwrap();
    let before = runtime().block_on(prepare(&server)).unwrap();
    assert!(
        before.health.0 < 20.0 && before.health.1 < 20,
        "the preparation changed nothing: {before:?}"
    );
    assert_eq!(before.experience.1, 5, "{before:?}");

    // A relog: the player was saved in memory and comes back as it left.
    let relogged = runtime().block_on(rejoin(&server)).unwrap();
    check_kept("relog", &before, &relogged, 200).unwrap();

    // A restart: the player was saved to disk with the world.
    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup.clone().with_world(world.path())).unwrap();
    let restarted = runtime().block_on(rejoin(&server)).unwrap();
    check_kept("restart", &relogged, &restarted, 400).unwrap();
    server.stop().unwrap();
    drop(world);
}
