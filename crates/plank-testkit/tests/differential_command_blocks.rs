//! Command blocks against a throwaway Paper 26.3 (and the 26.4 reference where the
//! harness joins): a repeating clock, an impulse by button driving a chain of five with
//! a conditional that fails and one that succeeds, comparator output from the success
//! count, and the saved fields after a restart (each server on its own save and on the
//! other's).
//!
//! Each scenario is a script run beside Paper on an in-process Plank; both produce the
//! same kind of text (block updates Alpha received, normalised, plus the answers of
//! `data get block` / `scoreboard players get` read over RCON) and the texts must be
//! equal. Command-block output timestamps are masked (the format is checked by the unit
//! tests). `LastOutput` is read through Alpha's chat instead: Paper folds long styled
//! messages in its RCON plain rendering, which would hide the field's tail.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_command_blocks::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::{Context as _, Result, ensure};
use plank_types::BlockPos;

use crate::differential_mobs::{ALPHA, Lab, Style, differential, differential_with, preamble};
use plank_testkit::harness::{TempWorld, ensure_paper_26_4};
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};

/// A sound line reduced to its name, source and volume (its pitch is drawn).
fn sound_shape(l: &str) -> Option<String> {
    let rest = l.strip_prefix("sound ")?;
    let (head, tail) = rest.split_once(" at ").unwrap_or((rest, ""));
    let volume = tail
        .split_once(" volume ")
        .map_or("", |(_, value)| value.split(' ').next().unwrap_or(""));
    Some(format!("sound {head} volume {volume}"))
}

/// The lines a command-block scenario compares: block updates (the blocks themselves,
/// the button, the comparator), block entity data, level events and sounds.
fn cb_line(l: &str) -> Option<String> {
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    let kept = l.starts_with("block_update ")
        || l.starts_with("section_update ")
        || l.starts_with("block_entity ")
        || l.starts_with("level_event ");
    kept.then(|| l.to_owned())
}

/// Masks the `[HH:mm:ss]` stamp of a captured command-block output.
fn mask_time(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'['
            && i + 9 < bytes.len()
            && bytes[i + 3] == b':'
            && bytes[i + 6] == b':'
            && bytes[i + 9] == b']'
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2].is_ascii_digit()
            && bytes[i + 4].is_ascii_digit()
            && bytes[i + 5].is_ascii_digit()
            && bytes[i + 7].is_ascii_digit()
            && bytes[i + 8].is_ascii_digit()
        {
            out.push_str("[time]");
            i += 10;
        } else {
            // Push one full UTF-8 char.
            let ch_len = utf8_len(bytes[i]);
            out.push_str(&text[i..i + ch_len]);
            i += ch_len;
        }
    }
    out
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else {
        2
    }
}

/// Reads one block-entity field over RCON and records the (time-masked) answer.
async fn get_field(lab: &mut Lab<'_>, pos: BlockPos, path: &str) -> Result<String> {
    let answer = lab
        .cmd(&format!(
            "data get block {} {} {} {path}",
            pos.x, pos.y, pos.z
        ))
        .await?;
    let masked = mask_time(answer.trim());
    lab.out.push(format!(
        "get {} {} {} {} = {masked}",
        pos.x, pos.y, pos.z, path
    ));
    Ok(masked)
}

/// Renders a component as plain English text (the `en_us` table, styles dropped), like
/// the game does for console text.
fn render_english(component: &plank_types::TextComponent) -> String {
    use plank_types::text::{Content, TranslationArg};
    fn arg_text(arg: &TranslationArg) -> String {
        match arg {
            TranslationArg::Component(component) => render_english(component),
            TranslationArg::Byte(v) => v.to_string(),
            TranslationArg::Short(v) => v.to_string(),
            TranslationArg::Int(v) => v.to_string(),
            TranslationArg::Long(v) => v.to_string(),
            TranslationArg::Float(v) => v.to_string(),
            TranslationArg::Double(v) => v.to_string(),
        }
    }
    let mut out = String::new();
    match &component.content {
        Content::Text(text) => out.push_str(text),
        Content::Translatable {
            key,
            args,
            fallback,
        } => {
            let template = plank_data::lang::get(key)
                .or(fallback.as_deref())
                .unwrap_or(key);
            let args: Vec<String> = args.iter().map(arg_text).collect();
            out.push_str(&plank_data::lang::format(template, &args));
        }
        other => other.write_plain(&mut out),
    }
    for child in &component.extra {
        out.push_str(&render_english(child));
    }
    out
}

/// Reads one block-entity field through Alpha's chat command and records its rendered
/// answer. Player chat carries the full styled result; the RCON plain rendering of a
/// long styled message is folded by Paper, which would hide the field's tail.
async fn get_field_chat(lab: &mut Lab<'_>, pos: BlockPos, path: &str) -> Result<String> {
    static LANG: std::sync::Once = std::sync::Once::new();
    LANG.call_once(|| {
        let _ = plank_mojang::testing::install_lang();
    });
    let mark = lab.s.session(ALPHA)?.mark();
    lab.s
        .session(ALPHA)?
        .send(&plank_protocol::packets::play::ChatCommand {
            command: plank_protocol::types::BoundedString(format!(
                "data get block {} {} {} {path}",
                pos.x, pos.y, pos.z
            )),
        })
        .await?;
    lab.s.run_ticks("chat get", 1).await?;
    let chats = lab.s.session(ALPHA)?.trace().system_chats_since(mark)?;
    let mut found = None;
    for chat in &chats {
        let Ok(component) = plank_items::components::text::decode_component(
            &plank_items::ops::NbtOps,
            &chat.component,
            0,
        ) else {
            continue;
        };
        let text = render_english(&component);
        if text.contains("has the following block data") {
            found = Some(text);
        }
    }
    let text = found.with_context(|| format!("no data get answer for {path}"))?;
    let masked = mask_time(&text);
    lab.out.push(format!(
        "get {} {} {} {} = {masked}",
        pos.x, pos.y, pos.z, path
    ));
    Ok(masked)
}

/// Reads a scoreboard holder over RCON and records the answer.
async fn get_score(lab: &mut Lab<'_>, objective: &str, holder: &str) -> Result<String> {
    let answer = lab
        .cmd(&format!("scoreboard players get {holder} {objective}"))
        .await?;
    let masked = mask_time(answer.trim());
    lab.out
        .push(format!("score {holder} {objective} = {masked}"));
    Ok(masked)
}

/// The score in a `scoreboard players get` answer (`#c has 11 [clk]` over RCON), when
/// it has one.
fn score_of(answer: &str) -> Option<i32> {
    answer
        .rsplit(" has ")
        .next()?
        .trim()
        .split(' ')
        .next()
        .and_then(|n| {
            n.trim_matches(|c: char| !c.is_ascii_digit() && c != '-')
                .parse()
                .ok()
        })
}

/// Places a command block and merges its command (and named extra keys) into it.
async fn command_block(lab: &mut Lab<'_>, pos: BlockPos, block: &str, merge: &str) -> Result<()> {
    lab.cmd(&format!("setblock {} {} {} {block}", pos.x, pos.y, pos.z))
        .await?;
    lab.cmd(&format!(
        "data merge block {} {} {} {{{merge}}}",
        pos.x, pos.y, pos.z
    ))
    .await?;
    Ok(())
}

// =============================================================================================
// Repeating clock
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn repeating_clock() {
    differential("command_blocks_repeating_clock", |lab| {
        Box::pin(clock_body(lab))
    });
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn repeating_clock_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(&setup, "command_blocks_repeating_clock_26_4", |lab| {
        Box::pin(clock_body(lab))
    });
}

/// A repeating block that needs redstone counts on a scoreboard every tick while
/// powered, and once more on the tick after the power falls.
async fn clock_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let clock = BlockPos::new(0, -60, 10);
    lab.cmds(&[
        "scoreboard objectives add clk dummy",
        "setblock 0 -60 10 minecraft:repeating_command_block[facing=east]",
        "data merge block 0 -60 10 {Command:\"scoreboard players add #c clk 1\",auto:0b}",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.cmd("setblock 0 -59 10 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("powered", 10).await?;
    lab.cmd("setblock 0 -59 10 minecraft:air").await?;
    lab.s.run_ticks("after the fall", 3).await?;
    lab.window("the clock", from, Style::QUIET, &cb_line);
    let answer = get_score(lab, "clk", "#c").await?;
    let runs = score_of(&answer).with_context(|| format!("the clock never counted: {answer}"))?;
    ensure!(runs >= 5, "the clock counted only {runs}");
    get_field(lab, clock, "SuccessCount").await?;
    get_field_chat(lab, clock, "LastOutput").await?;
    get_field(lab, clock, "auto").await?;
    get_field(lab, clock, "powered").await?;
    get_field(lab, clock, "conditionMet").await?;
    Ok(())
}

// =============================================================================================
// Impulse by button, chain of five
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn impulse_button_chain() {
    differential("command_blocks_impulse_chain", |lab| {
        Box::pin(chain_body(lab))
    });
}

/// Impulse (button) into five chain blocks facing east: an unconditional success, a
/// conditional behind it (succeeds), an unconditional whose command does nothing (an
/// `execute if` that fails), a conditional behind that (fails, runs nothing), and an
/// unconditional last block (runs anyway). Each sets one score.
async fn chain_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add cb dummy").await?;
    let at = |x: i32| BlockPos::new(x, -60, 10);
    command_block(
        lab,
        at(0),
        "minecraft:command_block[facing=east]",
        "Command:\"scoreboard players set #a cb 1\"",
    )
    .await?;
    command_block(
        lab,
        at(1),
        "minecraft:chain_command_block[facing=east]",
        "Command:\"scoreboard players set #b cb 1\",auto:1b",
    )
    .await?;
    command_block(
        lab,
        at(2),
        "minecraft:chain_command_block[facing=east,conditional=true]",
        "Command:\"scoreboard players set #c cb 1\",auto:1b",
    )
    .await?;
    command_block(
        lab,
        at(3),
        "minecraft:chain_command_block[facing=east]",
        "Command:\"execute if block 9 -60 20 minecraft:stone run scoreboard players set #d cb 1\",auto:1b",
    )
    .await?;
    command_block(
        lab,
        at(4),
        "minecraft:chain_command_block[facing=east,conditional=true]",
        "Command:\"scoreboard players set #e cb 1\",auto:1b",
    )
    .await?;
    command_block(
        lab,
        at(5),
        "minecraft:chain_command_block[facing=east]",
        "Command:\"scoreboard players set #f cb 1\",auto:1b",
    )
    .await?;
    lab.cmds(&[
        "setblock 0 -59 10 minecraft:stone_button[face=floor,facing=north,powered=false]",
        "tp Alpha 0.5 -60 8.5 0 0",
    ])
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step("press the button", ALPHA, BlockPos::new(0, -59, 10), 1)
        .await?;
    lab.s.run_ticks("the chain", 6).await?;
    lab.window("impulse and chain", from, Style::QUIET, &cb_line);
    for holder in ["#a", "#b", "#c", "#d", "#e", "#f"] {
        get_score(lab, "cb", holder).await?;
    }
    for x in 0..=5 {
        get_field(lab, at(x), "SuccessCount").await?;
    }
    get_field(lab, at(2), "conditionMet").await?;
    get_field(lab, at(4), "conditionMet").await?;
    get_field_chat(lab, at(0), "LastOutput").await?;
    lab.require_lines(from, "the button press", |l| {
        l.starts_with("block_update ") && l.contains("stone_button")
    })?;
    Ok(())
}

// =============================================================================================
// Comparator output
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn comparator_output() {
    differential("command_blocks_comparator", |lab| {
        Box::pin(comparator_body(lab))
    });
}

/// Three armor stands fork one `execute` into three successes; a comparator facing the
/// impulse block (a diode's facing points at its input) holds an output signal of 3.
async fn comparator_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "scoreboard objectives add cb2 dummy",
        "summon minecraft:armor_stand 2.5 -60 12.5 {NoGravity:1b,PersistenceRequired:1b}",
        "summon minecraft:armor_stand 3.5 -60 12.5 {NoGravity:1b,PersistenceRequired:1b}",
        "summon minecraft:armor_stand 4.5 -60 12.5 {NoGravity:1b,PersistenceRequired:1b}",
        "setblock 0 -61 10 minecraft:stone",
        "setblock 0 -60 10 minecraft:comparator[facing=east,mode=compare,powered=false]",
    ])
    .await?;
    command_block(
        lab,
        BlockPos::new(1, -60, 10),
        "minecraft:command_block[facing=east]",
        "Command:\"execute as @e[type=minecraft:armor_stand] run scoreboard players set #x cb2 1\"",
    )
    .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.cmd("setblock 1 -59 10 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("the impulse", 8).await?;
    lab.window("comparator", from, Style::QUIET, &cb_line);
    let answer = get_field(lab, BlockPos::new(0, -60, 10), "OutputSignal").await?;
    let output = answer
        .rsplitn(2, ": ")
        .next()
        .and_then(|n| n.trim().parse::<i32>().ok())
        .with_context(|| format!("no comparator output in: {answer}"))?;
    ensure!(output == 3, "the comparator output is {output}, expected 3");
    get_field(lab, BlockPos::new(1, -60, 10), "SuccessCount").await?;
    Ok(())
}

// =============================================================================================
// Saved fields after a restart
// =============================================================================================

/// Phase 1: an impulse with a command, a custom name and tracked-off output runs once,
/// then the world is saved. Phase 2 (on a restarted server): the fields are read back,
/// the score is zeroed over RCON, the impulse runs again through the same redstone
/// toggle, and the fields are read again.
async fn saved_first_half(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add cb dummy").await?;
    command_block(
        lab,
        BlockPos::new(0, -60, 10),
        "minecraft:command_block[facing=east]",
        "Command:\"scoreboard players set #a cb 1\",CustomName:'{\"text\":\"Box\"}',TrackOutput:0b",
    )
    .await?;
    lab.steps("settle", 2).await?;
    lab.cmd("setblock 0 -59 10 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("the run", 4).await?;
    lab.cmd("setblock 0 -59 10 minecraft:air").await?;
    lab.s.run_ticks("power off", 2).await?;
    read_saved_fields(lab).await?;
    lab.cmd("save-all flush").await?;
    Ok(())
}

async fn saved_second_half(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    read_saved_fields(lab).await?;
    lab.cmd("scoreboard players set #a cb 0").await?;
    lab.cmd("setblock 0 -59 10 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("the run again", 4).await?;
    lab.cmd("setblock 0 -59 10 minecraft:air").await?;
    lab.s.run_ticks("power off again", 2).await?;
    get_score(lab, "cb", "#a").await?;
    read_saved_fields(lab).await?;
    Ok(())
}

async fn read_saved_fields(lab: &mut Lab<'_>) -> Result<()> {
    let impulse = BlockPos::new(0, -60, 10);
    for path in [
        "Command",
        "SuccessCount",
        "TrackOutput",
        "UpdateLastExecution",
        "powered",
        "conditionMet",
        "auto",
        "CustomName",
        "LastOutput",
    ] {
        get_field(lab, impulse, path).await?;
    }
    Ok(())
}

fn first_half<'l, 'a>(
    lab: &'l mut Lab<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'l>> {
    Box::pin(saved_first_half(lab))
}

fn second_half<'l, 'a>(
    lab: &'l mut Lab<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'l>> {
    Box::pin(saved_second_half(lab))
}

/// Starts a server of `kind` with `setup`, runs `body` on it and returns its lines and
/// its world (stopped cleanly).
fn run_keep_saved(
    kind: Kind,
    setup: &TickSetup,
    body: crate::differential_mobs::Body,
    started: Option<&dyn Fn()>,
) -> (Vec<String>, TempWorld) {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let out = crate::differential_mobs::runtime().block_on(async {
        let script = TickScript::start(&server, &[ALPHA]).await?;
        let mut lab = Lab::new(script);
        let result = body(&mut lab).await;
        let Lab { s, out } = lab;
        let _ = s.finish().await;
        result.map(|()| out)
    });
    let world = server
        .stop()
        .unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}"));
    (
        out.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}")),
        world,
    )
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn saved_fields_after_restart() {
    let setup = TickSetup::default().with_operators(&[ALPHA]);
    // Phase 1 on both servers.
    let ((paper, paper_world), (plank, plank_world)) = side_by_side(
        |started| run_keep_saved(Kind::Paper, &setup, first_half, Some(&|| started.now())),
        || run_keep_saved(Kind::Plank, &setup, first_half, None),
    );
    let compared = crate::differential_mobs::diff(&paper, &plank);
    assert!(
        compared.is_empty(),
        "phase 1 differs:\n{}",
        compared.join("\n")
    );
    // Phase 2: each server on its own save, and across.
    let on_paper = setup.clone().with_world(paper_world.path());
    let on_plank = setup.clone().with_world(plank_world.path());
    let (paper_paper, plank_plank) = side_by_side(
        |started| run_keep_saved(Kind::Paper, &on_paper, second_half, Some(&|| started.now())),
        || run_keep_saved(Kind::Plank, &on_plank, second_half, None),
    );
    let (paper_plank, plank_paper) = side_by_side(
        |started| run_keep_saved(Kind::Paper, &on_plank, second_half, Some(&|| started.now())),
        || run_keep_saved(Kind::Plank, &on_paper, second_half, None),
    );
    drop((paper_world, plank_world));
    for (name, actual) in [
        ("Plank on its own save", &plank_plank),
        ("Paper on Plank's save", &paper_plank),
        ("Plank on Paper's save", &plank_paper),
    ] {
        let problems = crate::differential_mobs::diff(&paper_paper.0, &actual.0);
        assert!(
            problems.is_empty(),
            "{name} differs from Paper on Paper's save:\n{}",
            problems.join("\n")
        );
    }
}
