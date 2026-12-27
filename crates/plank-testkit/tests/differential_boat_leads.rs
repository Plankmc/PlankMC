//! Leads on boats and rafts: the player's clicks, the fence knot, shears, towing and the
//! destruction of a led boat.
//!
//! Each scene runs on Paper and on an in-process Plank, in both versions, and checks that the
//! thing it is about happened. The answers and the leash links are compared line by line; where
//! a towed boat comes to rest is compared within a bound.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_boat_leads::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]
// A linear script.
#![allow(clippy::too_many_lines)]

use anyhow::{Context, Result, ensure};
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{Kind, TickSetup};
use plank_types::{BlockPos, offline_uuid};

use crate::differential_mobs::{
    ALPHA, Body, Lab, Style, diff, differential_with, preamble, run_with_names, setup, uuid_ints,
};

/// Marks a line holding numbers that are compared within [`BOUND`].
const REST: &str = "rest ";
/// How far apart the two servers' rest positions (blocks) and yaws (degrees) may be.
const BOUND: f64 = 0.25;

fn in_26_4() -> TickSetup {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    tick_setup
}

async fn start(lab: &mut Lab<'_>, mode: &str) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "gamerule spawn_mobs false",
        "difficulty peaceful",
        &format!("gamemode {mode} Alpha"),
        "tp Alpha 0.5 -60 0.5 -90 0",
    ])
    .await
}

/// Summons a boat tagged `b` with a fixed UUID named after `label`, plus `extra` data.
async fn boat(lab: &mut Lab<'_>, label: &str, kind: &str, x: f64, extra: &str) -> Result<String> {
    let ints = uuid_ints(offline_uuid(label));
    let summoned = lab
        .summon(
            label,
            kind,
            [x, -60.0, 0.5],
            &format!("{{Tags:[\"b\"],UUID:{ints}{extra}}}"),
        )
        .await?;
    lab.steps("settle", 3).await?;
    Ok(summoned)
}

/// The NBT of a leash on Alpha.
fn on_alpha() -> String {
    format!(",leash:{{UUID:{}}}", uuid_ints(offline_uuid(ALPHA)))
}

async fn hold(lab: &mut Lab<'_>, stack: &str) -> Result<()> {
    lab.cmd(&format!(
        "item replace entity Alpha weapon.mainhand with minecraft:{stack}"
    ))
    .await?;
    lab.steps("hold", 2).await
}

/// What both servers answer about the boats, leads and knots after `label`.
struct Seen {
    leash: String,
    ridden: bool,
    leads: String,
    knots: String,
}

async fn seen(lab: &mut Lab<'_>, label: &str) -> Result<Seen> {
    let mut answers = Vec::new();
    for query in [
        "data get entity @e[tag=b,limit=1] leash",
        "execute if data entity @e[tag=b,limit=1] Passengers",
        "execute if entity @e[type=minecraft:item,nbt={Item:{id:\"minecraft:lead\"}}]",
        "execute if entity @e[type=minecraft:leash_knot]",
        "data get entity Alpha SelectedItem.count",
    ] {
        let answer = lab.cmd(query).await?;
        lab.out.push(format!("[{label}] {query} -> {answer}"));
        answers.push(answer);
    }
    Ok(Seen {
        leash: answers[0].clone(),
        ridden: answers[1].contains("passed"),
        leads: answers[2].clone(),
        knots: answers[3].clone(),
    })
}

impl Seen {
    fn leashed(&self) -> bool {
        self.leash.contains("has the following")
    }

    fn one_lead_dropped(&self) -> bool {
        self.leads.to_ascii_lowercase().contains("count: 1")
    }

    fn no_knot(&self) -> bool {
        self.knots.contains("failed")
    }
}

/// Removes the boats, the animals and what they dropped.
async fn clear(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&["ride Alpha dismount", "kill @e[type=!minecraft:player]"])
        .await?;
    lab.steps("clear", 3).await?;
    lab.cmd("kill @e[type=!minecraft:player]").await?;
    lab.steps("cleared", 22).await
}

/// The leash links Alpha saw since record `from`.
fn links(lab: &mut Lab<'_>, from: usize) {
    lab.window("leash links", from, Style::QUIET, &|l| {
        l.starts_with("leash ").then(|| l.to_owned())
    });
}

/// The label of the newest knot Alpha saw appear since record `from`.
fn knot_label(lab: &Lab<'_>, from: usize) -> Result<String> {
    (from..lab.s.records().len())
        .rev()
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .find(|l| l.starts_with("add_entity") && l.contains("leash_knot"))
        .and_then(|l| l.split(' ').nth(1).map(str::to_owned))
        .context("Alpha saw no knot")
}

// =============================================================================================
// The clicks on a boat
// =============================================================================================

async fn interaction_body(lab: &mut Lab<'_>) -> Result<()> {
    start(lab, "survival").await?;
    for (kind, sneaking) in [
        ("oak_boat", false),
        ("bamboo_raft", false),
        ("spruce_chest_boat", false),
        ("cherry_chest_boat", true),
    ] {
        let from = lab.s.records().len();
        let target = boat(lab, kind, kind, 3.0, "").await?;
        hold(lab, "lead 3").await?;
        if sneaking {
            lab.interact_sneak("tie", &target).await?;
        } else {
            lab.interact("tie", &target).await?;
        }
        lab.steps("tied", 3).await?;
        let tied = seen(lab, "tie").await?;
        ensure!(tied.leashed() && !tied.ridden, "{kind}: not tied");
        lab.interact("untie", &target).await?;
        lab.steps("untied", 3).await?;
        let freed = seen(lab, "untie").await?;
        ensure!(
            !freed.leashed() && freed.one_lead_dropped(),
            "{kind}: not freed"
        );
        links(lab, from);
        clear(lab).await?;
    }

    // A held cow and a held raft are passed to a boat.
    let from = lab.s.records().len();
    let target = boat(lab, "target", "oak_boat", 3.0, "").await?;
    let ints = uuid_ints(offline_uuid("a cow"));
    lab.summon(
        "cow",
        "cow",
        [2.5, -60.0, 2.5],
        &format!(
            "{{Tags:[\"cow\"],UUID:{ints},NoAI:1b,Silent:1b{}}}",
            on_alpha()
        ),
    )
    .await?;
    let raft = uuid_ints(offline_uuid("a raft"));
    lab.summon(
        "raft",
        "bamboo_raft",
        [2.5, -60.0, -2.5],
        &format!("{{Tags:[\"raft\"],UUID:{raft}{}}}", on_alpha()),
    )
    .await?;
    hold(lab, "stick").await?;
    lab.interact_sneak("pass", &target).await?;
    lab.steps("passed", 3).await?;
    for query in [
        "data get entity @e[tag=cow,limit=1] leash",
        "data get entity @e[tag=raft,limit=1] leash",
    ] {
        let answer = lab.cmd(query).await?;
        ensure!(
            answer.contains(&ints_of("target")),
            "not passed to the boat: {answer}"
        );
        lab.out.push(format!("[pass] {query} -> {answer}"));
    }
    seen(lab, "pass").await?;
    links(lab, from);
    Ok(())
}

/// How `data get` writes the UUID named after `label`.
fn ints_of(label: &str) -> String {
    uuid_ints(offline_uuid(label)).replace("[I;", "[I; ")
}

// =============================================================================================
// The fence knot
// =============================================================================================

async fn knot_body(lab: &mut Lab<'_>) -> Result<()> {
    start(lab, "survival").await?;
    lab.cmd("setblock 2 -60 2 minecraft:oak_fence").await?;
    for kind in ["oak_boat", "birch_chest_boat"] {
        let from = lab.s.records().len();
        let target = boat(lab, kind, kind, 3.0, "").await?;
        hold(lab, "lead 3").await?;
        lab.interact("tie", &target).await?;
        lab.steps("tied", 3).await?;
        lab.s
            .use_on_step_handled("fence", ALPHA, BlockPos::new(2, -60, 2), 1)
            .await?;
        lab.steps("on the fence", 3).await?;
        let fenced = seen(lab, "fence").await?;
        ensure!(
            fenced.leash.contains("[I; 2, -60, 2]") && !fenced.no_knot(),
            "{kind}: not on the fence: {}",
            fenced.leash
        );
        let knot = knot_label(lab, from)?;
        hold(lab, "stick").await?;
        lab.interact("take back", &knot).await?;
        lab.steps("taken back", 3).await?;
        let back = seen(lab, "take back").await?;
        ensure!(
            back.leashed() && back.no_knot(),
            "{kind}: not taken back: {}",
            back.leash
        );
        links(lab, from);
        clear(lab).await?;
    }

    // A lead used on a boat that hangs on a knot takes it off the fence.
    let from = lab.s.records().len();
    let target = boat(lab, "knotted", "oak_boat", 3.0, ",leash:[I;2,-60,2]").await?;
    hold(lab, "lead 3").await?;
    lab.interact("retie", &target).await?;
    lab.steps("retied", 3).await?;
    let retied = seen(lab, "retie").await?;
    ensure!(
        retied.leashed() && retied.no_knot() && retied.one_lead_dropped(),
        "not retied: {}",
        retied.leash
    );
    links(lab, from);
    Ok(())
}

// =============================================================================================
// Shears
// =============================================================================================

async fn shears_body(lab: &mut Lab<'_>) -> Result<()> {
    start(lab, "survival").await?;
    lab.cmd("setblock 2 -60 2 minecraft:oak_fence").await?;
    let held = on_alpha();
    for (label, leash, at_knot) in [
        ("held", held.as_str(), false),
        ("fenced", ",leash:[I;2,-60,2]", false),
        ("at the knot", ",leash:[I;2,-60,2]", true),
    ] {
        let from = lab.s.records().len();
        let target = boat(lab, label, "oak_boat", 3.0, leash).await?;
        hold(lab, "shears").await?;
        ensure!(seen(lab, "before").await?.leashed(), "{label}: no leash");
        let clicked = if at_knot {
            knot_label(lab, from)?
        } else {
            target
        };
        lab.interact("cut", &clicked).await?;
        lab.steps("cut", 3).await?;
        let cut = seen(lab, "cut").await?;
        ensure!(
            !cut.leashed() && cut.one_lead_dropped() && cut.no_knot() && !cut.ridden,
            "{label}: not cut"
        );
        let worn = lab
            .cmd("data get entity Alpha SelectedItem.components")
            .await?;
        lab.out.push(format!("[{label}] shears {worn}"));
        links(lab, from);
        clear(lab).await?;
    }
    Ok(())
}

// =============================================================================================
// Towing
// =============================================================================================

/// Where the boat is and how it is turned, for the comparison within the bound.
async fn rest(lab: &mut Lab<'_>, label: &str) -> Result<Vec<f64>> {
    let mut all = Vec::new();
    for path in ["Pos", "Rotation"] {
        let answer = lab
            .cmd(&format!("data get entity @e[tag=b,limit=1] {path}"))
            .await?;
        let list = answer
            .split_once('[')
            .with_context(|| format!("no list: {answer}"))?
            .1;
        for number in list.trim_end_matches(']').split(',') {
            all.push(number.trim().trim_end_matches(['d', 'f']).parse::<f64>()?);
        }
    }
    let figures: Vec<String> = all.iter().map(f64::to_string).collect();
    lab.out.push(format!("{REST}{label} {}", figures.join(" ")));
    Ok(all)
}

async fn towing_body(lab: &mut Lab<'_>) -> Result<()> {
    start(lab, "creative").await?;

    // A walking player (one block at a time) tows the boat.
    let from = lab.s.records().len();
    boat(lab, "towed", "oak_boat", 3.0, &on_alpha()).await?;
    for x in 1..=14 {
        lab.cmd(&format!("tp Alpha {}.5 -60 0.5 -90 0", -x)).await?;
        lab.steps("walk", 6).await?;
    }
    lab.steps("rest", 60).await?;
    let towed = rest(lab, "towed").await?;
    ensure!(towed[0] < -3.0, "the boat was not towed: {towed:?}");
    ensure!(seen(lab, "towed").await?.leashed(), "the lead broke");

    // Too far: the lead breaks and drops.
    lab.cmd("tp Alpha 20.5 -60 0.5 -90 0").await?;
    lab.steps("break", 5).await?;
    let broken = seen(lab, "too far").await?;
    ensure!(
        !broken.leashed() && broken.one_lead_dropped(),
        "the lead did not break"
    );
    links(lab, from);
    clear(lab).await?;

    // A knot pulls a boat in from 8.5 blocks, and lets go of one 14 blocks away.
    lab.cmds(&[
        "tp Alpha 0.5 -60 4.5 -90 0",
        "setblock 10 -60 0 minecraft:oak_fence",
    ])
    .await?;
    let from = lab.s.records().len();
    boat(lab, "pulled", "spruce_boat", 2.0, ",leash:[I;10,-60,0]").await?;
    lab.steps("pull", 80).await?;
    let pulled = rest(lab, "pulled").await?;
    ensure!(pulled[0] > 2.5, "the knot did not pull: {pulled:?}");
    ensure!(seen(lab, "pulled").await?.leashed(), "the lead broke");
    links(lab, from);
    clear(lab).await?;
    let from = lab.s.records().len();
    boat(lab, "far", "spruce_boat", -4.0, ",leash:[I;10,-60,0]").await?;
    lab.steps("break", 5).await?;
    let broken = seen(lab, "far from the knot").await?;
    ensure!(
        !broken.leashed() && broken.one_lead_dropped() && broken.no_knot(),
        "the knot held a boat too far"
    );
    links(lab, from);
    Ok(())
}

/// The difference at the boat tied to a fence too far away: its knot is made and gone within
/// one tick. The official server shows the viewer the knot (`E6`) and then the lead to it;
/// Plank sends the lead to a knot (`#<id>`) the viewer never saw.
fn is_short_lived_knot(problem: &str) -> bool {
    problem
        .split_once("Paper `  leash E5 -> E6` / Plank `  leash E5 -> #")
        .and_then(|(_, rest)| rest.strip_suffix('`'))
        .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
}

/// [`crate::differential_mobs::differential_with`], but the [`REST`] lines are compared within
/// [`BOUND`].
#[allow(
    clippy::print_stdout,
    reason = "the figures of both servers are part of the report"
)]
fn differential_towing(tick_setup: &TickSetup, test: &str, body: Body) {
    let (paper, plank) = side_by_side(
        |started| {
            run_with_names(
                tick_setup,
                Kind::Paper,
                body,
                Some(&|| started.now()),
                &[ALPHA],
            )
        },
        || run_with_names(tick_setup, Kind::Plank, body, None, &[ALPHA]),
    );
    let split = |lines: Vec<String>| -> (Vec<String>, Vec<String>) {
        lines.into_iter().partition(|l| l.starts_with(REST))
    };
    let ((paper_rest, paper), (plank_rest, plank)) = (split(paper), split(plank));
    let mut problems = diff(&paper, &plank);
    // The one difference there is, with what each server says: a change on either side, or a
    // second one, fails.
    let short_lived: Vec<usize> = (0..problems.len())
        .filter(|&i| is_short_lived_knot(&problems[i]))
        .collect();
    assert_eq!(short_lived.len(), 1, "{test}: {problems:#?}");
    problems.remove(short_lived[0]);
    assert_eq!(paper_rest.len(), plank_rest.len(), "{test}: rest lines");
    let figures = |line: &str| -> Vec<f64> {
        line.split(' ')
            .filter_map(|word| word.parse().ok())
            .collect()
    };
    for (a, b) in paper_rest.iter().zip(&plank_rest) {
        println!("{test}: Paper {a} / Plank {b}");
        let (left, right) = (figures(a), figures(b));
        if left.len() != right.len() || left.iter().zip(&right).any(|(x, y)| (x - y).abs() > BOUND)
        {
            problems.push(format!("Paper `{a}` / Plank `{b}`"));
        }
    }
    assert!(
        problems.is_empty(),
        "{test}: {} differences\n{}",
        problems.len(),
        problems.join("\n")
    );
}

// =============================================================================================
// Destroying a led boat
// =============================================================================================

async fn destruction_body(lab: &mut Lab<'_>) -> Result<()> {
    start(lab, "creative").await?;
    lab.cmd("setblock 2 -60 2 minecraft:oak_fence").await?;
    let held = on_alpha();
    let fenced = ",leash:[I;2,-60,2]";
    let target = "@e[tag=b,limit=1]";
    for (label, kind, leash, mode, how) in [
        ("hit", "oak_boat", held.as_str(), "creative", ""),
        (
            "damage",
            "acacia_boat",
            fenced,
            "survival",
            "damage {t} 10 minecraft:player_attack by Alpha",
        ),
        ("kill", "bamboo_chest_raft", fenced, "survival", "kill {t}"),
        (
            "explosion",
            "oak_chest_boat",
            fenced,
            "survival",
            "damage {t} 10 minecraft:explosion",
        ),
    ] {
        lab.cmd(&format!("gamemode {mode} Alpha")).await?;
        let from = lab.s.records().len();
        let summoned = boat(lab, label, kind, 3.0, leash).await?;
        ensure!(seen(lab, "before").await?.leashed(), "{label}: no leash");
        if how.is_empty() {
            lab.attack("attack", &summoned).await?;
        } else {
            lab.cmd(&how.replace("{t}", target)).await?;
        }
        lab.steps("destroyed", 3).await?;
        let gone = lab.cmd(&format!("execute if entity {target}")).await?;
        ensure!(gone.contains("failed"), "{label}: the boat survived");
        lab.out.push(format!("[{label}] boat {gone}"));
        let after = seen(lab, label).await?;
        ensure!(
            after.one_lead_dropped() && after.no_knot(),
            "{label}: no lead or the knot stayed: {} {}",
            after.leads,
            after.knots
        );
        let items = lab.cmd("execute if entity @e[type=minecraft:item]").await?;
        lab.out.push(format!("[{label}] items {items}"));
        links(lab, from);
        clear(lab).await?;
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn interaction() {
    differential_with(&setup(), "boat_leads_interaction", |lab| {
        Box::pin(interaction_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn interaction_26_4() {
    differential_with(&in_26_4(), "boat_leads_interaction_26_4", |lab| {
        Box::pin(interaction_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn knot() {
    differential_with(&setup(), "boat_leads_knot", |lab| Box::pin(knot_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn knot_26_4() {
    differential_with(&in_26_4(), "boat_leads_knot_26_4", |lab| {
        Box::pin(knot_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn shears() {
    differential_with(&setup(), "boat_leads_shears", |lab| {
        Box::pin(shears_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn shears_26_4() {
    differential_with(&in_26_4(), "boat_leads_shears_26_4", |lab| {
        Box::pin(shears_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn towing() {
    differential_towing(&setup(), "boat_leads_towing", |lab| {
        Box::pin(towing_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn towing_26_4() {
    differential_towing(&in_26_4(), "boat_leads_towing_26_4", |lab| {
        Box::pin(towing_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn destruction() {
    differential_with(&setup(), "boat_leads_destruction", |lab| {
        Box::pin(destruction_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn destruction_26_4() {
    differential_with(&in_26_4(), "boat_leads_destruction_26_4", |lab| {
        Box::pin(destruction_body(lab))
    });
}
