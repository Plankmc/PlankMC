//! Block, item and text displays, interactions and markers against a throwaway Paper, in
//! 26.3 and in 26.4.
//!
//! Each scenario is a script run on Paper and, beside it, on an in-process Plank, on the lab
//! of [`crate::differential_mobs`]; the texts must be equal. They hold what Alpha received
//! and what the data commands answered.
//!
//! * `displays`: the three displays summoned, changed by `/data` (a sheared, a mirrored and
//!   a flattened matrix among the changes), moved, and fed an item.
//! * `interaction`: attacks and uses with and without a response, and `execute on`.
//! * `marker`: everything a marker can be told, none of it sent.
//! * `reload`: the chunk of the entities left and entered again.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_display::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::future::Future;
use std::pin::Pin;

use anyhow::{Result, ensure};
use plank_testkit::comparison_rules::without_random_pitch;
use plank_testkit::harness::ensure_paper_26_4;
use plank_testkit::tick_cases::TickSetup;

use crate::differential_mobs::{ALPHA, Body, Lab, Style, differential, differential_with};

async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 10.5 -60 5.5 0 0",
        "time set 18000",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
        "scoreboard objectives add hit dummy",
    ])
    .await
}

/// A line of the trace: tick ends are left out, sounds lose a drawn pitch (the shared rule) and
/// the UUIDs each server draws are masked.
fn line(l: &str) -> Option<String> {
    if l == "~tick~" {
        return None;
    }
    Some(masked(without_random_pitch(l)))
}

/// Whether `text` is a hyphenated UUID.
fn is_uuid(text: &str) -> bool {
    text.bytes().enumerate().all(|(i, byte)| {
        if matches!(i, 8 | 13 | 18 | 23) {
            byte == b'-'
        } else {
            byte.is_ascii_hexdigit()
        }
    })
}

/// `text` with what each server draws on its own masked: UUIDs, as text or as integers.
fn masked(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        if let Some(tail) = rest.strip_prefix("[I;")
            && let Some(end) = tail.find(']')
        {
            out.push_str("[I; #]");
            rest = &tail[end + 1..];
        } else if rest.get(..36).is_some_and(is_uuid) {
            out.push('#');
            rest = &rest[36..];
        } else {
            out.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    out
}

/// Runs `command` and keeps its answer as a line of the trace.
async fn answer(lab: &mut Lab<'_>, command: &str) -> Result<()> {
    let answer = lab.cmd(command).await?;
    lab.out.push(format!("> {command}\n  {}", masked(&answer)));
    Ok(())
}

/// Runs `command`, lets two ticks pass and writes what Alpha received as `title`.
async fn traced(lab: &mut Lab<'_>, title: &str, command: &str) -> Result<()> {
    let from = lab.s.records().len();
    answer(lab, command).await?;
    lab.steps(title, 2).await?;
    lab.window(title, from, Style::QUIET, &line);
    Ok(())
}

/// The parts of the text display's resolved text: the whole of it is cut short over RCON.
const TEXT_PARTS: [&str; 6] = [
    "text.insertion",
    "text.hover_event.action",
    "text.hover_event.id",
    "text.hover_event.name",
    "text.hover_event.uuid",
    "text.translate",
];

async fn displays_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let from = lab.s.records().len();
    lab.summon(
        "block",
        "block_display",
        [8.5, -59.0, 8.5],
        "{block_state:\"minecraft:stone\",view_range:2f,Rotation:[90f,30f],Tags:[\"b\"]}",
    )
    .await?;
    lab.summon(
        "item",
        "item_display",
        [10.5, -59.0, 8.5],
        "{item:{id:\"minecraft:apple\",count:1},item_display:\"head\",\
         brightness:{block:3,sky:12},Tags:[\"i\"]}",
    )
    .await?;
    lab.summon(
        "text",
        "text_display",
        [12.5, -59.0, 8.5],
        "{text:{selector:\"@s\"},alignment:\"right\",shadow:1b,Tags:[\"t\"]}",
    )
    .await?;
    lab.steps("settle", 3).await?;
    lab.window("spawn", from, Style::QUIET, &line);
    // One part at a time where the whole answer would be cut short over RCON.
    for (tag, path) in [
        ("b", "transformation.translation"),
        ("b", "transformation.left_rotation"),
        ("b", "transformation.scale"),
        ("b", "transformation.right_rotation"),
        ("b", "block_state"),
        ("b", "view_range"),
        ("b", "billboard"),
        ("i", "item"),
        ("i", "item_display"),
        ("i", "brightness"),
        ("t", "alignment"),
        ("t", "shadow"),
    ] {
        answer(
            lab,
            &format!("data get entity @e[tag={tag},limit=1] {path}"),
        )
        .await?;
    }
    for path in TEXT_PARTS {
        answer(lab, &format!("data get entity @e[tag=t,limit=1] {path}")).await?;
    }

    for (title, matrix) in [
        (
            "shear",
            "[1f,0.5f,0f,0f,0f,1f,0f,0f,0f,0f,1f,0f,0f,0f,0f,1f]",
        ),
        (
            "mirror",
            "[-1f,0f,0f,1f,0f,2f,0f,2f,0f,0f,3f,3f,0f,0f,0f,2f]",
        ),
        (
            "flat",
            "[0f,0f,0f,0f,0f,1f,0.25f,0f,0f,0f,1f,0f,0f,0f,0f,1f]",
        ),
        ("turn", "[0f,0f,1f,0f,0f,1f,0f,0f,-1f,0f,0f,0f,0f,0f,0f,1f]"),
    ] {
        let command = format!("data merge entity @e[tag=b,limit=1] {{transformation:{matrix}}}");
        traced(lab, title, &command).await?;
        // The whole answer is cut short over RCON, so each part is asked for.
        for part in [
            ".translation",
            ".left_rotation",
            ".scale",
            ".right_rotation",
        ] {
            answer(
                lab,
                &format!("data get entity @e[tag=b,limit=1] transformation{part}"),
            )
            .await?;
        }
    }
    traced(
        lab,
        "axis angle",
        "data merge entity @e[tag=b,limit=1] {transformation:{translation:[1f,0f,0f],\
         left_rotation:{angle:1.5f,axis:[0f,1f,0f]},scale:[1f,1f,1f],\
         right_rotation:[0f,0f,0f,2f]},start_interpolation:0,interpolation_duration:20}",
    )
    .await?;
    traced(
        lab,
        "back to default",
        "data merge entity @e[tag=b,limit=1] {view_range:1f,interpolation_duration:0}",
    )
    .await?;
    traced(
        lab,
        "text kept",
        "data remove entity @e[tag=t,limit=1] text",
    )
    .await?;
    for path in TEXT_PARTS {
        answer(lab, &format!("data get entity @e[tag=t,limit=1] {path}")).await?;
    }
    traced(
        lab,
        "item replaced",
        "item replace entity @e[tag=i,limit=1] contents with minecraft:apple",
    )
    .await?;
    traced(lab, "moved", "tp @e[tag=b] 9.5 -58 9.5 45 0").await?;
    traced(lab, "damage", "damage @e[tag=b,limit=1] 5").await?;
    traced(lab, "killed", "kill @e[tag=b]").await?;
    Ok(())
}

async fn interaction_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let from = lab.s.records().len();
    let target = lab
        .summon(
            "box",
            "interaction",
            [10.5, -60.0, 7.5],
            "{width:1.5f,Tags:[\"x\"]}",
        )
        .await?;
    lab.steps("settle", 3).await?;
    lab.window("spawn", from, Style::QUIET, &line);
    for (title, response) in [("silent", "0b"), ("answering", "1b")] {
        lab.cmd(&format!(
            "data merge entity @e[tag=x,limit=1] {{response:{response}}}"
        ))
        .await?;
        lab.steps("charge", 30).await?;
        let from = lab.s.records().len();
        lab.attack(title, &target).await?;
        lab.interact(title, &target).await?;
        lab.steps(title, 2).await?;
        lab.window(title, from, Style::QUIET, &line);
        answer(lab, "data get entity @e[tag=x,limit=1] attack.player").await?;
        answer(lab, "data get entity @e[tag=x,limit=1] interaction.player").await?;
    }
    answer(
        lab,
        "execute as @e[tag=x] on attacker run scoreboard players add @s hit 1",
    )
    .await?;
    answer(
        lab,
        "execute as @e[tag=x] on target run scoreboard players add @s hit 10",
    )
    .await?;
    answer(lab, "scoreboard players get Alpha hit").await?;
    traced(
        lab,
        "cleared",
        "data remove entity @e[tag=x,limit=1] attack",
    )
    .await?;
    answer(
        lab,
        "execute as @e[tag=x] on attacker run scoreboard players add @s hit 100",
    )
    .await?;
    traced(lab, "damage", "damage @e[tag=x,limit=1] 5").await?;
    traced(
        lab,
        "resized",
        "data merge entity @e[tag=x,limit=1] {height:3f}",
    )
    .await?;
    Ok(())
}

async fn marker_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    for (title, command) in [
        (
            "summon",
            "summon marker 10.5 -59 8.5 {Tags:[\"m\"],data:{a:1}}",
        ),
        (
            "merge",
            "data merge entity @e[tag=m,limit=1] {data:{b:[1,2]}}",
        ),
        ("tp", "tp @e[tag=m] 11.5 -59 8.5 90 0"),
        ("get", "data get entity @e[tag=m,limit=1] data"),
        ("damage", "damage @e[tag=m,limit=1] 5"),
        ("spectate", "spectate @e[tag=m,limit=1] Alpha"),
        ("kill", "kill @e[tag=m]"),
    ] {
        traced(lab, title, command).await?;
    }
    Ok(())
}

/// The most ticks the chunk of the entities may take to unload once Alpha left it.
const UNLOAD_MAX_TICKS: u32 = 600;

/// Steps the game until neither server finds the tagged entities any more, then puts that on
/// the trace: what is shown on the way back is then what a load shows.
async fn away_until_unloaded(lab: &mut Lab<'_>) -> Result<()> {
    let mut ticks = 0;
    loop {
        lab.steps("away", 20).await?;
        ticks += 20;
        let answer = lab.s.query("execute if entity @e[tag=r]")?;
        if answer.starts_with("Test failed") {
            break;
        }
        ensure!(
            ticks < UNLOAD_MAX_TICKS,
            "{:?}: the chunk of the entities was not unloaded within {ticks} ticks: {answer}",
            lab.s.kind()
        );
    }
    println!("{:?}: entities hidden after {ticks} ticks", lab.s.kind());
    // Hidden entities are saved when their chunk unloads, which follows: Paper unloads at
    // least 50 queued chunks each tick, so this is enough for the chunks Alpha left.
    lab.steps("unloading", 20).await?;
    lab.out.push("unloaded once Alpha left".to_owned());
    Ok(())
}

async fn reload_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    for command in [
        "summon block_display 10.5 -59 8.5 {Tags:[\"r\"],block_state:\"minecraft:stone\"}",
        "summon interaction 11.5 -59 8.5 {Tags:[\"r\"],width:2f}",
        "summon marker 12.5 -59 8.5 {Tags:[\"r\"]}",
        "summon text_display 13.5 -59 8.5 {Tags:[\"r\"],text:\"kept\"}",
    ] {
        lab.cmd(command).await?;
    }
    lab.steps("settle", 3).await?;
    lab.cmd("tp Alpha 1000.5 -60 1000.5").await?;
    away_until_unloaded(lab).await?;
    let from = lab.s.records().len();
    lab.cmd("tp Alpha 10.5 -60 5.5 0 0").await?;
    lab.steps("back", 20).await?;
    lab.window("shown again", from, Style::QUIET, &|l| {
        (l.starts_with("add_entity ") || l.starts_with("entity_data ")).then(|| l.to_owned())
    });
    answer(lab, "execute if entity @e[tag=r]").await?;
    Ok(())
}

fn displays_script<'l>(lab: &'l mut Lab<'_>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(displays_body(lab))
}

fn interaction_script<'l>(lab: &'l mut Lab<'_>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(interaction_body(lab))
}

fn marker_script<'l>(lab: &'l mut Lab<'_>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(marker_body(lab))
}

fn reload_script<'l>(lab: &'l mut Lab<'_>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>> {
    Box::pin(reload_body(lab))
}

/// Runs `body` against the 26.4 reference server.
fn on_26_4(test: &str, body: Body) {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(&setup, test, body);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn displays() {
    differential("display_displays", displays_script);
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn displays_26_4() {
    on_26_4("display_displays_26_4", displays_script);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn interaction() {
    differential("display_interaction", interaction_script);
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn interaction_26_4() {
    on_26_4("display_interaction_26_4", interaction_script);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn marker() {
    differential("display_marker", marker_script);
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn marker_26_4() {
    on_26_4("display_marker_26_4", marker_script);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn reload() {
    differential("display_reload", reload_script);
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn reload_26_4() {
    on_26_4("display_reload_26_4", reload_script);
}
