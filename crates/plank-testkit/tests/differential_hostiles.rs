//! M11c1 SD: the new hostile mobs against a throwaway Paper 26.3 (M11c1 plan section 4.3).
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`summons`]: the packets of a `/summon` of each new kind, with NBT (no AI, values
//!   compared) and with an empty tag (shapes only), and what eight kinds hold after a
//!   `/summon` without a tag, the only form that runs `finalizeSpawn`. The drawn set-ups
//!   (babies, jockeys, other equipment, variants, attribute modifiers) are not covered.
//! * [`hit_death`]: a fist hit and a killing hit on a representative of each family.
//! * [`conversions`]: zombie to drowned, skeleton to stray, piglin and hoglin zombification,
//!   each with a short saved timer.
//! * [`charged_creeper`]: a creeper struck by `/summon lightning_bolt`.
//! * [`fangs`]: an evoker fangs entity.
//! * [`infested_block`]: a silverfish from a broken infested block.
//! * [`elder_curse`]: an elder guardian's curse on a survival player (real ticks).
//! * [`piglin_behaviour`]: bartering gold and a piglin angered by opening a chest.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_hostiles::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss
)]

use anyhow::{Context, Result};
use plank_types::BlockPos;

use crate::differential_mobs::{
    ALPHA, Lab, Style, clear_victims, differential, finalized_mainhands, hit_line, no_graze_floor,
    preamble, shape_only, victim,
};

/// The new kinds that are plain mobs (summoned without AI in a grid). Left out: the shulker
/// (Paper keeps sending its attach and peek packets, so the lab never sees it quiet) and the
/// zombie nautilus (no runtime codec yet).
const KINDS: [&str; 28] = [
    "zombie_villager",
    "drowned",
    "zombified_piglin",
    "giant",
    "stray",
    "bogged",
    "parched",
    "wither_skeleton",
    "silverfish",
    "endermite",
    "blaze",
    "ghast",
    "strider",
    "magma_cube",
    "guardian",
    "elder_guardian",
    "piglin",
    "piglin_brute",
    "hoglin",
    "zoglin",
    "pillager",
    "vindicator",
    "evoker",
    "illusioner",
    "ravager",
    "vex",
    "phantom",
    "camel_husk",
];

/// The water kinds, summoned into a closed pool.
const AQUATIC: [&str; 2] = ["guardian", "elder_guardian"];

/// Where kind `i` of a grid stands.
fn cell(i: usize, z: f64) -> [f64; 3] {
    if let Some(k) = AQUATIC.iter().position(|a| *a == KINDS[i]) {
        return [3.5 + 3.0 * k as f64, -59.0, 12.5];
    }
    [
        3.5 + 3.0 * (i % 10) as f64,
        -60.0,
        z + 4.0 * (i / 10) as f64,
    ]
}

/// The line without the zombie villager's data, whose profession each server draws from its
/// own random.
fn without_villager_data(l: &str) -> String {
    let mut out = l.to_owned();
    // The zombie villager's data: a profession drawn from its own random.
    if let Some(i) = out.find(", 21=VillagerData {")
        && let Some(j) = out[i..].find(" }")
    {
        out.replace_range(i..i + j + 2, "");
    }
    out
}

/// The line without its position (`... at (x, y, z) ...`).
fn without_position(l: &str) -> String {
    l.split(" at (").next().unwrap_or(l).to_owned()
}

/// The line the fire a bolt starts is reduced to (where it spreads is a random roll): block
/// changes to fire dropped, the others kept.
pub(crate) fn without_fire(l: &str) -> Option<String> {
    if l.starts_with("block_update") {
        return (!l.contains(" fire[")).then(|| l.to_owned());
    }
    if let Some(rest) = l.strip_prefix("section_update [") {
        let kept: Vec<&str> = rest
            .trim_end_matches(']')
            .split("; ")
            .filter(|change| !change.contains(" fire["))
            .collect();
        return (!kept.is_empty()).then(|| format!("section_update [{}]", kept.join("; ")));
    }
    Some(l.to_owned())
}

/// Packet shapes of a coarse scenario: positions and values dropped.
fn coarse(l: &str) -> Option<String> {
    let first = l.split(' ').next().unwrap_or("");
    matches!(
        first,
        "add_entity"
            | "remove"
            | "sound"
            | "entity_event"
            | "game_event"
            | "take"
            | "update_mob_effect"
            | "remove_effect"
    )
    .then(|| without_position(l))
}

// =============================================================================================
// Summons
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn summons() {
    differential("hostiles_summons", |lab| Box::pin(summons_body(lab)));
}

async fn summons_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "fill 2 -61 11 12 -56 14 minecraft:glass",
        "fill 3 -60 12 11 -57 13 minecraft:water",
    ])
    .await?;
    // The horse family gets a floor that cannot be grazed, before the compared window.
    for (i, kind) in KINDS.iter().enumerate() {
        no_graze_floor(lab, kind, cell(i, 0.5)).await?;
    }
    lab.steps("pool", 5).await?;
    let from = lab.s.records().len();
    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b}";
    for (i, kind) in KINDS.iter().enumerate() {
        lab.summon(&format!("{kind} nbt"), kind, cell(i, 0.5), nbt)
            .await
            .with_context(|| format!("nbt summon of {kind}"))?;
    }
    lab.steps("nbt tick", 3).await?;
    lab.window("nbt summons (no AI)", from, Style::QUIET, &|l| {
        Some(without_villager_data(l))
    });

    lab.cmd("kill @e[tag=m]").await?;
    lab.steps("clear", 22).await?;
    let from_bare = lab.s.records().len();
    for (i, kind) in KINDS.iter().enumerate() {
        lab.summon(&format!("{kind} bare"), kind, cell(i, 0.5), "{}")
            .await
            .with_context(|| format!("bare summon of {kind}"))?;
    }
    lab.steps("bare tick", 3).await?;
    lab.window("bare summons (shape only)", from_bare, Style::SHAPE, &|l| {
        shape_only(l)
    });
    finalized_mainhands(
        lab,
        &[
            ("stray", "bow"),
            ("bogged", "bow"),
            ("parched", "bow"),
            ("wither_skeleton", "stone_sword"),
            ("vindicator", "iron_axe"),
            ("pillager", "crossbow"),
            ("piglin_brute", "golden_axe"),
            ("vex", "iron_sword"),
        ],
    )
    .await
}

// =============================================================================================
// Hit and death
// =============================================================================================

/// One representative of each family: the extra NBT of its victim.
const VICTIMS: [(&str, &str); 13] = [
    ("zombie_villager", ""),
    ("drowned", ""),
    ("zombified_piglin", ""),
    ("stray", ""),
    ("wither_skeleton", ""),
    ("silverfish", ""),
    ("blaze", ""),
    ("magma_cube", ",Size:0"),
    ("piglin", ""),
    ("hoglin", ""),
    ("pillager", ""),
    ("vindicator", ""),
    ("guardian", ""),
];

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hit_death() {
    differential("hostiles_hit_death", |lab| Box::pin(hit_death_body(lab)));
}

async fn hit_death_body(lab: &mut Lab<'_>) -> Result<()> {
    hits(lab, &VICTIMS).await
}

/// The ghast apart: its 4-block box stands over the player, so the knockback adds to the
/// residual motion of both the ghast's and the player's `pushEntities` (the player's only on
/// ticks that run normally) before the hit.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn hit_death_ghast() {
    differential("hostiles_hit_death_ghast", |lab| {
        Box::pin(async move { hits(lab, &[("ghast", "")]).await })
    });
}

/// The lines of a kill that were seen both in the attack's record and in "death 1": the
/// action's record ends after a quiet spell of real time. The death event and the attack's
/// sound are sent by the attack's handling itself, so the official server sends them in the
/// kill's tick; the pose with health 0 and the `max_health` attribute go out with the next
/// pass of the entity tracker.
fn kill_or_first_death_tick(l: &str) -> bool {
    (l.starts_with("entity_event ") && l.ends_with(" 3"))
        || l.starts_with("sound entity.player.attack.")
        || (l.starts_with("entity_data ") && l.contains("6=pose 7"))
        || (l.starts_with("attributes ") && l.contains("max_health="))
}

async fn hits(lab: &mut Lab<'_>, victims: &[(&str, &str)]) -> Result<()> {
    preamble(lab).await?;
    for &(kind, extra) in victims {
        let v = victim(lab, &format!("{kind} a"), kind, extra).await?;
        lab.steps("settle", 2).await?;
        let from = lab.s.records().len();
        lab.attack(&format!("{kind} hit"), &v).await?;
        let seen = std::cell::RefCell::new(std::collections::HashSet::new());
        lab.section(&format!("{kind}: first hit"), from, Style::FULL, &|l| {
            hit_line(l, &v, &seen)
        });
        clear_victims(lab).await?;
        lab.steps("clear", 23).await?;

        let health = format!(",Health:0.5f{extra}");
        let v = victim(lab, &format!("{kind} b"), kind, &health).await?;
        lab.steps("settle", 2).await?;
        let from = lab.s.records().len();
        lab.attack(&format!("{kind} kill"), &v).await?;
        for i in 1..=24 {
            lab.steps(&format!("death {i}"), 1).await?;
        }
        let seen = std::cell::RefCell::new(std::collections::HashSet::new());
        lab.section_first_two_sharing(
            &format!("{kind}: killing hit and death"),
            from,
            Style::QUIET,
            &|l| hit_line(l, &v, &seen),
            &kill_or_first_death_tick,
        );
        clear_victims(lab).await?;
        lab.steps("clear", 2).await?;
    }
    Ok(())
}

// =============================================================================================
// Conversions
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn conversions() {
    differential("hostiles_conversions", |lab| {
        Box::pin(conversions_body(lab))
    });
}

/// Each mob keeps its AI (a conversion timer does not run without it) and a timer of a few
/// ticks; what follows is the set of removals, spawns, sounds and events, positions dropped.
/// The zombie stands in a water column and the skeleton in powder snow, or the timer is
/// dropped; the skeleton gets its timer by `/data merge` once it is in the snow, because a
/// summoned one has not felt the snow on its first tick.
async fn conversions_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let nbt = "Tags:[\"m\"],PersistenceRequired:1b";
    let cases: [(&str, &str, String, &str); 4] = [
        (
            "zombie",
            "zombie",
            format!("{{{nbt},DrownedConversionTime:10}}"),
            "drowned",
        ),
        ("skeleton", "skeleton", format!("{{{nbt}}}"), "stray"),
        (
            "piglin",
            "piglin",
            format!("{{{nbt},TimeInOverworld:295}}"),
            "zombified_piglin",
        ),
        (
            "hoglin",
            "hoglin",
            format!("{{{nbt},TimeInOverworld:295}}"),
            "zoglin",
        ),
    ];
    for (label, kind, tag, expected) in &cases {
        match *label {
            "zombie" => medium(lab, "minecraft:water").await?,
            "skeleton" => medium(lab, "minecraft:powder_snow").await?,
            _ => {}
        }
        let from = lab.s.records().len();
        lab.summon(label, kind, [3.5, -60.0, 3.5], tag).await?;
        if *label == "skeleton" {
            lab.steps("into the snow", 2).await?;
            lab.cmd("data merge entity @e[type=skeleton,tag=m,limit=1] {StrayConversionTime:10}")
                .await?;
        }
        // Step until the converted mob reached the client, rather than a fixed tick count: the
        // saved timers convert at once, and without them none of the four does so this soon.
        let mut saw = false;
        for step in 1..=100 {
            lab.steps(&format!("convert {step}"), 1).await?;
            // From the record after the summon's own, which shows the mob before it converts.
            let found = (from + 1..lab.s.records().len()).any(|record| {
                lab.record_lines(record, Style::QUIET).iter().any(|line| {
                    line.starts_with("add_entity ") && line.split(' ').nth(2) == Some(*expected)
                })
            });
            if found {
                saw = true;
                break;
            }
        }
        anyhow::ensure!(
            saw,
            "{label}: no {expected} spawn reached the client within 100 ticks"
        );
        lab.window(&format!("{label} conversion"), from, Style::QUIET, &|l| {
            coarse(l)
        });
        lab.cmd("kill @e[type=!minecraft:player]").await?;
        lab.cmd("fill 2 -60 2 4 -58 4 minecraft:air").await?;
        lab.steps("clear", 22).await?;
    }
    Ok(())
}

/// A one-block shaft three blocks high at 3 -60 3, in glass, filled with `block`; what stood
/// there before is replaced.
async fn medium(lab: &mut Lab<'_>, block: &str) -> Result<()> {
    lab.cmd("fill 2 -60 2 4 -58 4 minecraft:glass").await?;
    lab.cmd(&format!("fill 3 -60 3 3 -58 3 {block}")).await?;
    Ok(())
}

// =============================================================================================
// Lightning on a creeper, fangs, infested blocks
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn charged_creeper() {
    differential("hostiles_charged_creeper", |lab| {
        Box::pin(charged_body(lab))
    });
}

async fn charged_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.summon(
        "creeper",
        "creeper",
        [3.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Health:100f,attributes:[{id:\"minecraft:max_health\",base:100.0}]}",
    )
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step("event", "summon minecraft:lightning_bolt 3.5 -60 0.5")
        .await?;
    lab.steps("strike", 6).await?;
    lab.window("creeper struck", from, Style::QUIET, &|l| {
        // The health left by the strike's damage follows its roll.
        if l.starts_with("entity_data") && l.contains("[9=") {
            return Some("entity_data <health>".to_owned());
        }
        // The bolt's life (and so its removal) is a random roll.
        if l.starts_with("remove") {
            return None;
        }
        coarse(l).or_else(|| l.starts_with("entity_data").then(|| l.to_owned()))
    });
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn fangs() {
    differential("hostiles_fangs", |lab| Box::pin(fangs_body(lab)));
}

async fn fangs_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "event",
            "summon minecraft:evoker_fangs 4.5 -60 0.5 {Warmup:0}",
        )
        .await?;
    lab.steps("fangs", 30).await?;
    lab.window("evoker fangs", from, Style::QUIET, &|l| coarse(l));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn infested_block() {
    differential("hostiles_infested_block", |lab| {
        Box::pin(infested_body(lab))
    });
}

async fn infested_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("setblock 4 -60 2 minecraft:infested_stone").await?;
    lab.steps("place", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step("event", "setblock 4 -60 2 minecraft:air destroy")
        .await?;
    lab.steps("silverfish", 5).await?;
    lab.window("infested stone broken", from, Style::SHAPE, &|l| {
        shape_only(l).or_else(|| l.starts_with("block_update").then(|| l.to_owned()))
    });
    Ok(())
}

// =============================================================================================
// Elder curse (real ticks)
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn elder_curse() {
    differential("hostiles_elder_curse", |lab| Box::pin(curse_body(lab)));
}

async fn curse_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode survival Alpha",
        "effect give Alpha minecraft:resistance infinite 4 true",
        // A closed pool holds the elder beside Alpha. On land it flops away from Alpha, and
        // the curse needs Alpha within 50 blocks at the one tick it falls on (measured: the
        // elder was 51 to 80 blocks away on some due ticks, and then the curse missed).
        "fill 1 -60 -3 15 -57 3 minecraft:glass",
        "fill 2 -60 -2 14 -57 2 minecraft:water",
    ])
    .await?;
    lab.steps("pool", 5).await?;
    lab.summon(
        "elder guardian",
        "elder_guardian",
        [4.5, -59.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
    )
    .await?;
    let from = lab.s.records().len();
    // The curse falls when `tickCount + id` is a multiple of 1200. Run in 100-tick blocks
    // until the curse reaches the client, so a delayed packet is still recorded.
    let mut cursed = false;
    for attempt in 1..=25 {
        lab.s.run_ticks(&format!("curse {attempt}"), 100).await?;
        let record = lab.s.records().len() - 1;
        let lines = lab.record_lines(record, Style::QUIET);
        if lines.iter().any(|line| {
            line.starts_with("game_event 10")
                || line.contains("elder_guardian.curse")
                || line.contains("mob_effect")
        }) {
            cursed = true;
            break;
        }
    }
    anyhow::ensure!(
        cursed,
        "the elder guardian's curse did not reach the client in 2500 ticks"
    );
    lab.window("elder curse", from, Style::QUIET, &|l| {
        (l.starts_with("game_event")
            || l.contains("mob_effect")
            || l.contains("elder_guardian.curse"))
        .then(|| without_position(l))
    });
    Ok(())
}

// =============================================================================================
// Piglins
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn piglin_behaviour() {
    differential("hostiles_piglin_behaviour", |lab| {
        Box::pin(piglin_body(lab))
    });
}

async fn piglin_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Bartering: a gold ingot at the feet of an adult piglin; what follows is the admiring
    // sound and the pickup (the thrown item is a random roll).
    lab.summon(
        "barterer",
        "piglin",
        [4.5, -60.0, 4.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,IsBaby:0b,CanPickUpLoot:1b}",
    )
    .await?;
    lab.steps("settle", 5).await?;
    let from = lab.s.records().len();
    lab.s
        .command_step(
            "gold",
            "summon minecraft:item 4.5 -60 4.5 {Item:{id:\"minecraft:gold_ingot\",count:1},PickupDelay:0s}",
        )
    .await?;
    for _ in 0..4 {
        lab.s.run_ticks("barter", 50).await?;
    }
    lab.window("barter", from, Style::QUIET, &|l| {
        if l.starts_with("sound") && l.contains("piglin") && !l.contains(".step") {
            Some(without_position(l))
        } else {
            l.starts_with("take").then(|| "take".to_owned())
        }
    });
    lab.cmd("kill @e[type=!minecraft:player]").await?;
    lab.steps("clear", 22).await?;

    // A chest opened in sight of a piglin angers it.
    lab.cmds(&["gamemode survival Alpha", "difficulty normal"])
        .await?;
    lab.cmd("setblock 2 -60 0 minecraft:chest").await?;
    lab.summon(
        "guard",
        "piglin",
        [2.5, -60.0, 5.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,IsBaby:0b}",
    )
    .await?;
    // The angry line is the FIGHT activity change (`PiglinAi.updateActivity` 303-305). A
    // piglin's ambient sound never is the angry one: `AbstractPiglin.playAmbientSound`
    // (133-137) plays only while it is idle, and an idle piglin's activity sound is not the
    // fight's. What decides the line is WHEN the change comes: the nearest-visible-entities
    // sensor (every 20 ticks, a random first tick) must have seen Alpha for the chest to
    // anger the piglin, and a piglin also attacks a player without gold on its own. So the
    // guard settles 25 ticks (the sensor ran at least once) and Alpha wears gold: the chest
    // is the only reason for the change.
    lab.cmd("item replace entity Alpha armor.head with minecraft:golden_helmet")
        .await?;
    lab.steps("settle", 25).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("open chest", ALPHA, BlockPos::new(2, -60, 0), 1)
        .await?;
    lab.steps("anger", 60).await?;
    anyhow::ensure!(
        lab.s.records()[from..]
            .iter()
            .flat_map(|record| record.lines(ALPHA))
            .any(|line| line.contains("piglin.angry")),
        "no piglin angry sound after opening the chest"
    );
    lab.window("chest opened", from, Style::QUIET, &|l| {
        (l.starts_with("sound") && l.contains("piglin.angry")).then(|| without_position(l))
    });
    Ok(())
}
