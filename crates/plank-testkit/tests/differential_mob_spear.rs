//! A mob's spear charge against a throwaway Paper 26.3: a zombie with an iron spear walks up
//! to Alpha and hits him with it, standing and riding a pig.
//!
//! Each script steps tick by tick until Alpha is hurt, so the tick the goal starts in (a
//! random draw of the mob) does not matter; what is compared is the set of what the hit sends:
//! the damage event, the health, entity event 2, the zombie's using-item flags, the player's
//! hurt sound, that a knockback reached Alpha and, mounted, the emptied passenger list.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_mob_spear::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::Result;

use crate::differential_mobs::{ALPHA, Lab, Style, differential};

/// A zombie holding an iron spear, faster than usual so the charge passes the dismount speed.
const CHARGER: &str = "{equipment:{mainhand:{id:\"minecraft:iron_spear\",count:1}},IsBaby:0b,CanPickUpLoot:0b,PersistenceRequired:1b,attributes:[{id:\"minecraft:movement_speed\",base:0.35d}]}";

async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha",
        "time set 18000",
        "difficulty normal",
        "gamerule doMobSpawning false",
        "gamerule naturalRegeneration false",
        "fill 4 -61 2 30 -61 10 minecraft:stone",
        "tp Alpha 10.5 -60 6.5 -90 0",
    ])
    .await
}

/// What of the hit is compared.
fn line(l: &str) -> Option<String> {
    if l.starts_with("damage_event @Alpha") {
        // The source carries no position; drop one if a server ever adds it.
        return Some(l.split(" at (").next().unwrap_or(l).to_owned());
    }
    if l.starts_with("set_health ") || l.starts_with("passengers ") {
        return Some(l.to_owned());
    }
    if l.starts_with("entity_event E") && l.ends_with(" 2") {
        return Some(l.to_owned());
    }
    if l.starts_with("entity_data E") && l.contains("[8=") {
        return Some(l.to_owned());
    }
    if let Some(rest) = l.strip_prefix("sound ")
        && (rest.contains("player.hurt") || rest.contains("spear"))
    {
        return Some(format!(
            "sound {}",
            rest.split(" at ").next().unwrap_or(rest)
        ));
    }
    None
}

/// Steps until Alpha is hurt (200 ticks at most), then three more ticks, and writes the
/// window.
async fn charged(lab: &mut Lab<'_>, title: &str) -> Result<()> {
    let from = lab.s.records().len();
    let hurt = |lab: &Lab<'_>, index: usize| {
        lab.record_lines(index, Style::FULL)
            .iter()
            .any(|l| l.starts_with("damage_event @Alpha"))
    };
    for _ in 0..200 {
        lab.steps("charge", 1).await?;
        if hurt(lab, lab.s.records().len() - 1) {
            break;
        }
    }
    lab.require_lines(from, "Alpha is hurt by the spear", |l| {
        l.starts_with("damage_event @Alpha") && l.contains("spear")
    })?;
    lab.steps("after the hit", 3).await?;
    let pushed = (from..lab.s.records().len()).any(|index| {
        lab.record_lines(index, Style::FULL)
            .iter()
            .any(|l| l.starts_with("motion @Alpha"))
    });
    lab.window(title, from, Style::QUIET, &line);
    lab.out.push(format!("Alpha knocked back: {pushed}"));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn zombie_spear_charge_at_a_player() {
    differential("mob_spear_player", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.summon("zombie", "zombie", [18.5, -60.0, 6.5], CHARGER)
                .await?;
            charged(lab, "charge at a standing player").await
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn zombie_spear_charge_at_a_mounted_player() {
    differential("mob_spear_mounted", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.summon("pig", "pig", [10.5, -60.0, 6.5], "{NoAI:1b,Silent:1b}")
                .await?;
            lab.cmd(&format!(
                "ride {ALPHA} mount @e[type=minecraft:pig,limit=1]"
            ))
            .await?;
            lab.steps("mounted", 3).await?;
            lab.summon("zombie", "zombie", [18.5, -60.0, 6.5], CHARGER)
                .await?;
            charged(lab, "charge at a mounted player").await
        })
    });
}
