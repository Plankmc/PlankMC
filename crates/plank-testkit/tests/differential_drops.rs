//! Loot drops against a throwaway Paper: a mob's table rolls on death and the item
//! entities reach Alpha, beside an in-process Plank running the same script. The
//! compared windows keep only which drop items appeared (counts, positions and the
//! ominous bottle's amplifier are drawn at random and masked).
//!
//! * [`captain_bottle_differential`]: a pillager captain (patrol leader wearing the
//!   ominous banner) killed by Alpha drops its ominous bottle; a plain pillager does not.
//! * [`captain_bottle_differential_26_4`]: the same at 26.4.
//! * [`hoglin_baby_differential`]: a baby hoglin killed by Alpha drops no porkchops; an
//!   adult hoglin does (the leather count is drawn, so it stays out of the windows).
//! * [`captain_bottle_differential_26_4`] also reads the baby hoglin's empty drops
//!   beside an adult's porkchops at 26.4.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_drops::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::Result;
use plank_testkit::rcon::Rcon;

use crate::differential_26_4::{start_paper_26_4, start_plank_26_4};
use crate::differential_mobs::{Lab, Style, clear_victims, differential, preamble};

/// One drop line of a window: which item appeared, never its count or components.
fn drop_line(l: &str) -> Option<String> {
    if l.contains("ominous_bottle") {
        Some("drop ominous_bottle".to_owned())
    } else if l.contains("porkchop") {
        Some("drop porkchop".to_owned())
    } else {
        None
    }
}

/// The ominous banner as an item stack's NBT (`Raid.getOminousBannerInstance`): a white
/// banner with its eight pattern layers, its name, its rarity and its hidden tooltip.
const BANNER: &str = "{id:\"minecraft:white_banner\",count:1,components:{\"minecraft:banner_patterns\":[{color:\"cyan\",pattern:\"minecraft:rhombus\"},{color:\"light_gray\",pattern:\"minecraft:stripe_bottom\"},{color:\"gray\",pattern:\"minecraft:stripe_center\"},{color:\"light_gray\",pattern:\"minecraft:border\"},{color:\"black\",pattern:\"minecraft:stripe_middle\"},{color:\"light_gray\",pattern:\"minecraft:half_horizontal\"},{color:\"light_gray\",pattern:\"minecraft:circle\"},{color:\"black\",pattern:\"minecraft:border\"}],\"minecraft:item_name\":{translate:\"block.minecraft.ominous_banner\"},\"minecraft:rarity\":\"uncommon\",\"minecraft:tooltip_display\":{hidden_components:[\"minecraft:banner_patterns\"]}}}";

/// Summons a victim in front of Alpha, settles it and kills it with one hit, returning
/// the record the killing window starts at and the victim's label.
async fn kill_one(lab: &mut Lab<'_>, kind: &str, nbt: &str) -> Result<(usize, String)> {
    let v = lab.summon(kind, kind, [0.5, -60.0, 2.0], nbt).await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.attack("kill", &v).await?;
    lab.steps("death", 3).await?;
    lab.require_lines(from, "the victim is hurt", |l| {
        l.contains("damage_event") && l.contains(&v)
    })?;
    Ok((from, v))
}

fn captain_body<'l, 'a>(lab: &'l mut Lab<'a>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(captain_body_impl(lab))
}

async fn captain_body_impl(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamerule doMobSpawning false").await?;

    // The captain: a patrol leader wearing the ominous banner on its head.
    let captain = format!(
        "{{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,PatrolLeader:1b,Health:0.5f,equipment:{{head:{BANNER}}}}}"
    );
    let (from, _) = kill_one(lab, "pillager", &captain).await?;
    lab.require_lines(from, "the captain drops the ominous bottle", |l| {
        l.contains("ominous_bottle")
    })?;
    lab.window("captain drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;

    // A plain pillager: no banner, no patrol lead, no bottle.
    let plain = "{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,Health:0.5f}";
    let (from, _) = kill_one(lab, "pillager", plain).await?;
    lab.window("plain pillager drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn captain_bottle_differential() {
    differential("captain_bottle", captain_body);
}

fn hoglin_body<'l, 'a>(lab: &'l mut Lab<'a>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(hoglin_body_impl(lab))
}

async fn hoglin_body_impl(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamerule doMobSpawning false").await?;

    // A baby hoglin (an Animal in a monster category) drops no loot.
    let baby =
        "{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,Age:-24000,Health:0.5f}";
    let (from, _) = kill_one(lab, "hoglin", baby).await?;
    lab.window("baby hoglin drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;

    // An adult hoglin drops its porkchops.
    let adult = "{Tags:[\"m\"],Rotation:[180f,0f],PersistenceRequired:1b,NoAI:1b,Health:0.5f}";
    let (from, _) = kill_one(lab, "hoglin", adult).await?;
    lab.require_lines(from, "the adult drops porkchops", |l| {
        l.contains("porkchop")
    })?;
    lab.window("adult hoglin drops", from, Style::QUIET, &drop_line);
    clear_victims(lab).await?;
    lab.steps("clear", 2).await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hoglin_baby_differential() {
    differential("hoglin_baby", hoglin_body);
}

/// The item ids on the ground of the server behind `rcon`.
fn item_ids(rcon: &mut Rcon) -> BTreeSet<String> {
    let out = rcon
        .command("execute as @e[type=minecraft:item] run data get entity @s Item.id")
        .unwrap();
    out.split('"')
        .filter(|word| word.starts_with("minecraft:"))
        .map(str::to_owned)
        .collect()
}

/// Clears the ground, summons one mob of `kind` with `nbt`, kills it with `/damage` and
/// reads the item ids its death left behind.
fn drops_of(rcon: &mut Rcon, kind: &str, nbt: &str) -> BTreeSet<String> {
    rcon.command("kill @e[type=minecraft:item]").unwrap();
    rcon.command(&format!("summon minecraft:{kind} 10.5 -60 10.5 {nbt}"))
        .unwrap();
    rcon.command(&format!(
        "execute as @e[type=minecraft:{kind}] run damage @s 1000 minecraft:generic"
    ))
    .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    item_ids(rcon)
}

#[test]
#[ignore = "Docker: throwaway Paper and Plank 26.4 servers"]
fn captain_bottle_differential_26_4() {
    let (_paper, mut paper) = start_paper_26_4(4);
    let (_plank, mut plank) = start_plank_26_4(4);
    for rcon in [&mut paper, &mut plank] {
        rcon.command("gamerule doMobSpawning false").unwrap();
        rcon.command("time set 18000").unwrap();
        // No player keeps the summon chunk loaded: force it so the mob and its drops
        // are in the world the selectors search.
        rcon.command("forceload add 0 0 15 15").unwrap();
    }
    std::thread::sleep(Duration::from_millis(1000));
    let captain =
        format!("{{NoAI:1b,PersistenceRequired:1b,PatrolLeader:1b,equipment:{{head:{BANNER}}}}}");
    let plain = "{NoAI:1b,PersistenceRequired:1b}";
    for (label, rcon) in [("Paper", &mut paper), ("Plank", &mut plank)] {
        let cow_drops = drops_of(&mut *rcon, "cow", "{NoAI:1b,PersistenceRequired:1b}");
        assert!(
            cow_drops.contains("minecraft:beef"),
            "{label} cow control drops: {cow_drops:?}"
        );
        let captain_drops = drops_of(&mut *rcon, "pillager", &captain);
        assert!(
            captain_drops.contains("minecraft:ominous_bottle"),
            "{label} captain drops: {captain_drops:?}"
        );
        let plain_drops = drops_of(&mut *rcon, "pillager", plain);
        assert!(
            !plain_drops.contains("minecraft:ominous_bottle"),
            "{label} plain pillager drops: {plain_drops:?}"
        );
        let baby_drops = drops_of(
            &mut *rcon,
            "hoglin",
            "{NoAI:1b,PersistenceRequired:1b,Age:-24000}",
        );
        assert!(
            !baby_drops.contains("minecraft:porkchop") && !baby_drops.contains("minecraft:leather"),
            "{label} baby hoglin drops: {baby_drops:?}"
        );
        let adult_drops = drops_of(&mut *rcon, "hoglin", "{NoAI:1b,PersistenceRequired:1b}");
        assert!(
            adult_drops.contains("minecraft:porkchop"),
            "{label} adult hoglin drops: {adult_drops:?}"
        );
    }
}
