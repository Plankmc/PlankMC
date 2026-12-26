//! Sleeping in a bed against a throwaway Paper 26.3 and an in-process Plank.
//!
//! [`sleeps_in_a_bed_and_skips_the_night`]: Alpha (creative) uses a bed at night (`time set
//! 13000`) with `players_sleeping_percentage 1`, then ticks past the 100-tick sleep counter.
//! Compared: the bed use's packets (the occupied bed's block update, Alpha's teleport to the
//! bed), the sleeping pose and sleeping-position synched data, the action bar, the skipped
//! night (the clock read through RCON, and the clock packet's game event when it shows) and
//! the wake-up (Alpha's animate and teleport back).
//!
//! [`a_hurt_and_a_teleport_wake_the_sleeper`]: Alpha (survival) lies down, takes one point of
//! `/damage`, lies down again and is moved by `/tp`. Compared: the wake-up's packets and
//! their order against the damage event, and where and how Alpha stands.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_sleep::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::Result;
use plank_types::BlockPos;

use crate::differential_mobs::{ALPHA, Lab, Style, differential, preamble};

/// The last integer of a command answer (`... is at 13000 ticks`).
fn last_number(answer: &str) -> u64 {
    answer
        .split(|c: char| !c.is_ascii_digit())
        .rfind(|part| !part.is_empty())
        .and_then(|part| part.parse().ok())
        .unwrap_or_else(|| panic!("no number in the answer {answer:?}"))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sleeps_in_a_bed_and_skips_the_night() {
    differential("sleep_bed_night", |lab| Box::pin(sleep_body(lab)));
}

async fn sleep_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "time set 13000",
        "gamerule players_sleeping_percentage 1",
        "setblock 2 -60 0 minecraft:red_bed[part=foot,facing=south]",
        "setblock 2 -60 1 minecraft:red_bed[part=head,facing=south]",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    let mark = lab.s.session(ALPHA)?.mark();
    let head = BlockPos::new(2, -60, 1);
    // The sleep counter runs in wall time, so the ticks the clock has made since the wake-up
    // depend on the machine: each side is checked against a range, not compared exactly.
    let before = lab.s.query("time query time")?;
    assert!(
        (13_000..=13_200).contains(&last_number(&before)),
        "the clock before the night: {before:?}"
    );
    lab.out.push("clock before skip: the night".to_owned());
    lab.s.use_on_step_handled("use bed", ALPHA, head, 1).await?;
    lab.s.run_ticks("sleeping", 105).await?;
    let after = lab.s.query("time query time")?;
    let total = last_number(&after);
    assert!(
        total >= 24_000 && total % 24_000 <= 110,
        "the clock after the night: {after:?}"
    );
    lab.out
        .push("clock after skip: the next morning".to_owned());
    // The action bars (system chats above the hotbar): "skipping night" or "x/y sleeping".
    let chats = lab.s.session(ALPHA)?.trace().system_chats_since(mark)?;
    for chat in chats {
        if chat.overlay {
            lab.out.push(format!("action bar {}", chat.plain()));
        }
    }
    // The sleep's own packets, in order: the bed's block updates, the pose and sleeping
    // position data, the teleport onto and off the bed, and the wake-up animation.
    lab.section("bed use and wake", from, Style::QUIET, &|line| {
        (line.starts_with("block_update")
            || line.starts_with("section_update")
            || line.starts_with("entity_data @Alpha")
            || line.starts_with("player_position")
            || line.starts_with("animate @Alpha")
            || line.starts_with("game_event"))
        .then(|| line.to_owned())
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn a_hurt_and_a_teleport_wake_the_sleeper() {
    differential("sleep_woken", |lab| Box::pin(woken_body(lab)));
}

async fn woken_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Players heal in wall time while the game is frozen, which would add health data lines.
    lab.s
        .rule_off("minecraft:overworld", "natural_health_regeneration")
        .await?;
    lab.cmds(&[
        "time set 13000",
        "gamerule players_sleeping_percentage 101",
        "gamemode survival Alpha",
        "setblock 2 -60 0 minecraft:red_bed[part=foot,facing=south]",
        "setblock 2 -60 1 minecraft:red_bed[part=head,facing=south]",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let head = BlockPos::new(2, -60, 1);
    for (name, wake) in [("hurt", "damage Alpha 1"), ("teleport", "tp Alpha ~1 ~ ~")] {
        lab.s.use_on_step_handled("use bed", ALPHA, head, 1).await?;
        lab.steps("lying", 5).await?;
        let from = lab.s.records().len();
        lab.cmds(&[wake]).await?;
        lab.steps("woken", 3).await?;
        lab.section(name, from, Style::QUIET, &|line| {
            (line.starts_with("block_update")
                || line.starts_with("section_update")
                || line.starts_with("entity_data @Alpha")
                || line.starts_with("player_position")
                || line.starts_with("animate @Alpha")
                || line.starts_with("damage_event"))
            .then(|| line.to_owned())
        });
    }
    Ok(())
}
