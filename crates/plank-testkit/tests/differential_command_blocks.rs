//! Command blocks against a throwaway Paper 26.3 (and the 26.4 reference where the
//! harness joins): a repeating clock, an impulse by button driving a chain of five with
//! a conditional that fails and one that succeeds, comparator output from the success
//! count, the saved fields after a restart (each server on its own save and on the
//! other's), editing a block and its minecart through the editor packets (a non-operator
//! is refused), and a command minecart running on an activator rail.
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
use plank_testkit::comparison_rules::sound_shape;
use plank_types::BlockPos;

use crate::differential_mobs::{ALPHA, Lab, Style, differential, differential_with, preamble};
use plank_protocol::packets::play::InteractionHand;
use plank_testkit::harness::{TempWorld, ensure_paper_26_4};
use plank_testkit::interaction::face_centre;
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{DELIMITER_TIMEOUT, Kind, TickScript, TickServer, TickSetup};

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

/// The last answer of a `data get block` among the system chats since `mark`, in English.
fn block_data_answer(trace: &plank_testkit::client::JoinTrace, mark: usize) -> Option<String> {
    let chats = trace.system_chats_since(mark).ok()?;
    chats.iter().rev().find_map(|chat| {
        let component = plank_items::components::text::decode_component(
            &plank_items::ops::NbtOps,
            &chat.component,
            0,
        )
        .ok()?;
        let text = render_english(&component);
        text.contains("has the following block data")
            .then_some(text)
    })
}

/// Reads one block-entity field through Alpha's chat command and records its rendered
/// answer. Player chat carries the full styled result; the RCON plain rendering of a
/// long styled message is folded by Paper, which would hide the field's tail.
async fn get_field_chat(lab: &mut Lab<'_>, pos: BlockPos, path: &str) -> Result<String> {
    static LANG: std::sync::Once = std::sync::Once::new();
    LANG.call_once(|| {
        let _ = plank_mojang::testing::install_lang();
    });
    let marks = lab.s.begin();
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
    // A settled quiet and `TickScript::handled` prove nothing about a chat command, so wait
    // for the answer itself, and only then run the tick that closes the record.
    let mut found = None;
    lab.s
        .session(ALPHA)?
        .pump_until(DELIMITER_TIMEOUT, &mut |trace| {
            found = block_data_answer(trace, mark);
            found.is_some()
        })
        .await?;
    let text = found
        .with_context(|| format!("no data get answer for {path} within {DELIMITER_TIMEOUT:?}"))?;
    lab.s.run_ticks_since("chat get", 1, &marks).await?;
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
        .use_on_step_handled("press the button", ALPHA, BlockPos::new(0, -59, 10), 1)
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
        .rsplit(": ")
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

// =============================================================================================
// The editor packets: opening a block, editing it and its minecart, and the refusal
// =============================================================================================

const BETA: &str = "Beta";

/// The rendered system chats `who` received since `mark`, recorded in the output.
async fn record_chats(lab: &mut Lab<'_>, who: &str, mark: usize) -> Result<Vec<String>> {
    static LANG: std::sync::Once = std::sync::Once::new();
    LANG.call_once(|| {
        let _ = plank_mojang::testing::install_lang();
    });
    lab.s
        .run_ticks("chat settles", 1)
        .await
        .with_context(|| "chat settle tick")?;
    let chats = lab.s.session(who)?.trace().system_chats_since(mark)?;
    let mut rendered = Vec::new();
    for chat in &chats {
        let Ok(component) = plank_items::components::text::decode_component(
            &plank_items::ops::NbtOps,
            &chat.component,
            0,
        ) else {
            continue;
        };
        let text = mask_time(&render_english(&component));
        // The harness's own tick-stepping announcements race the editor's answer for
        // arrival order; they are not behaviour under test.
        if text.starts_with("[Rcon:") {
            continue;
        }
        lab.out.push(format!("chat {who} = {text}"));
        rendered.push(text);
    }
    Ok(rendered)
}

/// One `set_command_block` edit packet.
fn edit_packet(
    pos: BlockPos,
    command: &str,
    mode: plank_protocol::packets::play::CommandBlockMode,
    track_output: bool,
    conditional: bool,
    automatic: bool,
) -> plank_protocol::packets::play::SetCommandBlock {
    plank_protocol::packets::play::SetCommandBlock {
        pos,
        command: plank_protocol::types::BoundedString(command.to_owned()),
        mode,
        track_output,
        conditional,
        automatic,
    }
}

/// Sends one `set_command_block` packet as `who`.
async fn send_set_block(
    lab: &mut Lab<'_>,
    who: &str,
    packet: &plank_protocol::packets::play::SetCommandBlock,
) -> Result<()> {
    lab.s.session(who)?.send(packet).await?;
    Ok(())
}

/// Whether `who`'s trace holds a `block_entity_data` packet for `pos` since `mark`.
fn got_block_data(lab: &mut Lab<'_>, who: &str, mark: usize, pos: BlockPos) -> Result<bool> {
    let session = lab.s.session(who)?;
    let version = session.trace().version;
    for packet in &session.trace().packets[mark..] {
        if packet.name_for(version) != "minecraft:block_entity_data" {
            continue;
        }
        let Ok(data) = plank_protocol::decode_exact::<plank_protocol::packets::play::BlockEntityData>(
            &packet.body,
        ) else {
            continue;
        };
        if data.pos == pos {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Waits (briefly) for `who`'s `block_entity_data` packet for `pos` since `mark`: the
/// packet is not one of the settle signals, so a step can end before it arrives.
async fn wait_block_data(lab: &mut Lab<'_>, who: &str, mark: usize, pos: BlockPos) -> Result<bool> {
    if got_block_data(lab, who, mark, pos)? {
        return Ok(true);
    }
    let session = lab.s.session(who)?;
    let version = session.trace().version;
    let mut found = false;
    session
        .pump_until(std::time::Duration::from_secs(5), &mut |trace| {
            found = trace.packets[mark..].iter().any(|packet| {
                packet.name_for(version) == "minecraft:block_entity_data"
                    && plank_protocol::decode_exact::<
                        plank_protocol::packets::play::BlockEntityData,
                    >(&packet.body)
                    .is_ok_and(|data| data.pos == pos)
            });
            found
        })
        .await?;
    Ok(found)
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn edit_through_the_packet() {
    differential("command_blocks_editor_edit", |lab| Box::pin(edit_body(lab)));
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn edit_through_the_packet_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(&setup, "command_blocks_editor_edit_26_4", |lab| {
        Box::pin(edit_body(lab))
    });
}

/// Alpha (creative operator) opens the block (its saved fields come back), edits it to a
/// repeating conditional block, then to an untracked impulse whose new command runs on
/// power, and an empty edit stores without an answer.
async fn edit_body(lab: &mut Lab<'_>) -> Result<()> {
    use plank_protocol::packets::play::CommandBlockMode;
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add cbp dummy").await?;
    let pos = BlockPos::new(0, -60, 10);
    command_block(
        lab,
        pos,
        "minecraft:command_block[facing=east]",
        "Command:\"scoreboard players set #a cbp 111\"",
    )
    .await?;
    lab.cmd("tp Alpha 0.5 -60 8.5 0 0").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    let open_mark = lab.s.session(ALPHA)?.mark();
    lab.s
        .use_on_step_handled("open the block", ALPHA, pos, 1)
        .await?;
    ensure!(
        wait_block_data(lab, ALPHA, open_mark, pos).await?,
        "no block data on opening"
    );

    let mark = lab.s.session(ALPHA)?.mark();
    let marks = lab.s.begin();
    send_set_block(
        lab,
        ALPHA,
        &edit_packet(
            pos,
            "scoreboard players set #a cbp 222",
            CommandBlockMode::Auto,
            true,
            true,
            false,
        ),
    )
    .await?;
    lab.s.handled(ALPHA).await?;
    lab.s
        .run_ticks_since("the repeating edit", 2, &marks)
        .await?;
    let chats = record_chats(lab, ALPHA, mark).await?;
    ensure!(
        chats.iter().any(|c| c.contains("222")),
        "no success answer for the edit: {chats:?}"
    );
    get_field(lab, pos, "Command").await?;
    get_field(lab, pos, "auto").await?;
    lab.cmd("scoreboard players set #st cbp 0").await?;
    lab.cmd("execute if block 0 -60 10 minecraft:repeating_command_block[conditional=true] run scoreboard players set #st cbp 1").await?;
    get_score(lab, "cbp", "#st").await?;

    let marks = lab.s.begin();
    send_set_block(
        lab,
        ALPHA,
        &edit_packet(
            pos,
            "scoreboard players set #a cbp 333",
            CommandBlockMode::Redstone,
            false,
            false,
            true,
        ),
    )
    .await?;
    lab.s.handled(ALPHA).await?;
    lab.s.run_ticks_since("the impulse edit", 2, &marks).await?;
    get_field(lab, pos, "Command").await?;
    get_field(lab, pos, "TrackOutput").await?;
    get_field(lab, pos, "auto").await?;
    get_field(lab, pos, "LastOutput").await?;

    lab.cmd("setblock 0 -59 10 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("powered", 4).await?;
    lab.window("the edits and the run", from, Style::QUIET, &cb_line);
    let answer = get_score(lab, "cbp", "#a").await?;
    let value =
        score_of(&answer).with_context(|| format!("the edited command never ran: {answer}"))?;
    ensure!(value == 333, "the edited command set #a to {value}");
    get_field(lab, pos, "SuccessCount").await?;

    // An empty command is stored and answered with nothing.
    let mark = lab.s.session(ALPHA)?.mark();
    let marks = lab.s.begin();
    send_set_block(
        lab,
        ALPHA,
        &edit_packet(pos, "", CommandBlockMode::Sequence, true, false, false),
    )
    .await?;
    lab.s.handled(ALPHA).await?;
    lab.s.run_ticks_since("the empty edit", 2, &marks).await?;
    let chats = record_chats(lab, ALPHA, mark).await?;
    ensure!(
        chats.iter().all(|c| !c.contains("Command set")),
        "an empty edit answered: {chats:?}"
    );
    get_field(lab, pos, "SuccessCount").await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn minecart_on_activator_rail() {
    differential("command_blocks_minecart_activator", |lab| {
        Box::pin(minecart_body(lab))
    });
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn minecart_on_activator_rail_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(&setup, "command_blocks_minecart_activator_26_4", |lab| {
        Box::pin(minecart_body(lab))
    });
}

/// The entity id of the (single) command block minecart Alpha has seen spawn.
fn cart_id(lab: &mut Lab<'_>) -> Result<i32> {
    let session = lab.s.session(ALPHA)?;
    let version = session.trace().version;
    let mut found = None;
    for packet in &session.trace().packets {
        if packet.state != plank_protocol::State::Play
            || packet.name_for(version) != "minecraft:add_entity"
        {
            continue;
        }
        let Ok(add) =
            plank_protocol::decode_exact::<plank_protocol::packets::play::AddEntity>(&packet.body)
        else {
            continue;
        };
        let name = plank_data::registry::static_registry("minecraft:entity_type")
            .and_then(|registry| registry.entry(add.entity_type.0.try_into().ok()?));
        if name == Some("minecraft:command_block_minecart") {
            found = Some(add.entity_id.0);
        }
    }
    found.with_context(|| "no command block minecart spawned for Alpha")
}

/// A command minecart standing on a powered activator rail: Alpha edits it through the
/// packet and the rail runs the new command (score, count and saved command read back).
async fn minecart_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add cbm dummy").await?;
    lab.cmds(&[
        "setblock 1 -61 10 minecraft:stone",
        "setblock 0 -60 10 minecraft:activator_rail[shape=east_west]",
        "setblock 1 -60 10 minecraft:activator_rail[shape=east_west]",
        "setblock 2 -60 10 minecraft:activator_rail[shape=east_west]",
    ])
    .await?;
    lab.cmd("summon minecraft:command_block_minecart 1.5 -60 10.5 {PersistenceRequired:1b}")
        .await
        .with_context(|| "summon the cart")?;
    lab.steps("settle", 3)
        .await
        .with_context(|| "settle after summon")?;
    let id = cart_id(lab)?;
    let mark = lab.s.session(ALPHA)?.mark();
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&plank_protocol::packets::play::SetCommandMinecart {
            entity: plank_protocol::types::VarInt(id),
            command: plank_protocol::types::BoundedString(
                "scoreboard players set #m cbm 7".to_owned(),
            ),
            track_output: true,
        })
        .await?;
    lab.s.handled(ALPHA).await?;
    lab.s
        .run_ticks_since("the minecart edit", 2, &marks)
        .await
        .with_context(|| "ticks after the cart edit")?;
    let chats = record_chats(lab, ALPHA, mark).await?;
    ensure!(
        chats.iter().any(|c| c.contains("cbm 7")),
        "no success answer for the cart edit: {chats:?}"
    );
    // Power the rail: the cart activates, runs the edited command and captures its
    // output, until the power goes away again.
    lab.cmd("setblock 1 -59 10 minecraft:redstone_block")
        .await
        .with_context(|| "power the rail")?;
    lab.s
        .run_ticks("on the activator", 12)
        .await
        .with_context(|| "ticks on the activator")?;
    lab.cmd("setblock 1 -59 10 minecraft:air")
        .await
        .with_context(|| "unpower the rail")?;
    lab.steps("unpowered", 2)
        .await
        .with_context(|| "unpowered")?;
    let answer = get_score(lab, "cbm", "#m").await?;
    let value = score_of(&answer).with_context(|| format!("the cart never ran: {answer}"))?;
    ensure!(value == 7, "the cart set #m to {value}");
    for path in ["Command", "SuccessCount", "TrackOutput"] {
        let answer = lab
            .cmd(&format!(
                "data get entity @e[type=minecraft:command_block_minecart,limit=1] {path}"
            ))
            .await?;
        lab.out
            .push(format!("get_entity {path} = {}", mask_time(answer.trim())));
    }
    Ok(())
}

/// Starts a server of `kind` with both players connected and returns the body's lines.
fn run_two_players(
    kind: Kind,
    setup: &TickSetup,
    body: crate::differential_mobs::Body,
    started: Option<&dyn Fn()>,
) -> Vec<String> {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let out = crate::differential_mobs::runtime().block_on(async {
        let script = TickScript::start(&server, &[ALPHA, BETA]).await?;
        let mut lab = Lab::new(script);
        let result = body(&mut lab).await;
        let Lab { s, out } = lab;
        let _ = s.finish().await;
        result.map(|()| out)
    });
    let stopped = server.stop();
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    out.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn editor_refuses_a_non_operator() {
    let setup = TickSetup::default().with_operators(&[ALPHA]);
    let (paper, plank) = side_by_side(
        |started| run_two_players(Kind::Paper, &setup, refusal_body, Some(&|| started.now())),
        || run_two_players(Kind::Plank, &setup, refusal_body, None),
    );
    let problems = crate::differential_mobs::diff(&paper, &plank);
    assert!(
        problems.is_empty(),
        "the refusal differs (first 40):\n{}",
        problems
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

fn refusal_body<'l, 'a>(
    lab: &'l mut Lab<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'l>> {
    Box::pin(refusal_body_inner(lab))
}

/// Beta (creative, no operator level) is refused by both editor packets and gets no
/// block data on opening; Alpha (creative operator) opens and edits as usual.
async fn refusal_body_inner(lab: &mut Lab<'_>) -> Result<()> {
    use plank_protocol::packets::play::CommandBlockMode;
    lab.cmds(&[
        "gamemode creative Alpha",
        "gamemode creative Beta",
        "tp Alpha 0.5 -60 8.5 0 0",
        "tp Beta 0.5 -60 12.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let pos = BlockPos::new(0, -60, 10);
    command_block(
        lab,
        pos,
        "minecraft:command_block[facing=east]",
        "Command:\"scoreboard players set #a cbp 111\"",
    )
    .await?;
    lab.steps("settle", 2).await?;

    let mark = lab.s.session(BETA)?.mark();
    let marks = lab.s.begin();
    send_set_block(
        lab,
        BETA,
        &edit_packet(pos, "say hacked", CommandBlockMode::Auto, true, true, false),
    )
    .await?;
    // Beta may not query data, so the refusal itself is what the script waits for.
    lab.s
        .session(BETA)?
        .pump_until(DELIMITER_TIMEOUT, &mut |trace| {
            trace
                .system_chats_since(mark)
                .is_ok_and(|chats| !chats.is_empty())
        })
        .await?;
    lab.s.run_ticks_since("the refused edit", 2, &marks).await?;
    record_chats(lab, BETA, mark).await?;
    get_field(lab, pos, "Command").await?;

    let from = lab.s.records().len();
    let beta_mark = lab.s.session(BETA)?.mark();
    // Not `use_on_step_handled`: its barrier query needs operator rights, which Beta must
    // not have here. The acknowledgement of the use reaches every player, and leaves after
    // whatever the use itself sent.
    let marks = lab.s.begin();
    let sequence = lab
        .s
        .session(BETA)?
        .use_item_on(InteractionHand::MainHand, pos, 1, face_centre(1))
        .await?;
    lab.s.acked(BETA, beta_mark, sequence).await?;
    lab.s.end("beta opens", &marks).await?;
    ensure!(
        !got_block_data(lab, BETA, beta_mark, pos)?,
        "Beta received the block's data"
    );
    lab.window("beta opens", from, Style::QUIET, &cb_line);

    let from = lab.s.records().len();
    let alpha_mark = lab.s.session(ALPHA)?.mark();
    lab.s
        .use_on_step_handled("alpha opens", ALPHA, pos, 1)
        .await?;
    ensure!(
        wait_block_data(lab, ALPHA, alpha_mark, pos).await?,
        "Alpha received no block data"
    );
    lab.window("alpha opens", from, Style::QUIET, &cb_line);
    Ok(())
}

// =============================================================================================
// Fresh defaults, a saved leading slash, and the nether source level
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn fresh_defaults_and_slash() {
    differential("command_blocks_fresh_and_slash", |lab| {
        Box::pin(fresh_body(lab))
    });
}

/// Fresh blocks keep the registration defaults: a repeating block needs redstone (it does
/// not count unpowered, then counts while powered), a fresh chain block is automatic (the
/// impulse's chain runs it unpowered), and a command saved with a leading slash runs.
async fn fresh_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "scoreboard objectives add fm dummy",
        "setblock 0 -60 10 minecraft:repeating_command_block[facing=east]",
        "data merge block 0 -60 10 {Command:\"scoreboard players add #r fm 1\"}",
        "setblock 2 -60 10 minecraft:command_block[facing=east]",
        "data merge block 2 -60 10 {Command:\"scoreboard players set #i fm 1\"}",
        "setblock 3 -60 10 minecraft:chain_command_block[facing=east]",
        "data merge block 3 -60 10 {Command:\"scoreboard players set #c fm 1\"}",
    ])
    .await?;
    lab.steps("settle", 3).await?;
    // The fresh `auto` of each block type.
    for x in [0, 2, 3] {
        get_field(lab, BlockPos::new(x, -60, 10), "auto").await?;
    }
    let from = lab.s.records().len();
    lab.cmd("setblock 2 -59 10 minecraft:redstone_block")
        .await?;
    lab.s
        .run_ticks("the impulse and its fresh chain", 4)
        .await?;
    lab.window("impulse and fresh chain", from, Style::QUIET, &cb_line);
    let runs = get_score(lab, "fm", "#r").await?;
    ensure!(
        score_of(&runs).is_none(),
        "the fresh repeating block counted unpowered: {runs}"
    );
    for holder in ["#i", "#c"] {
        let answer = get_score(lab, "fm", holder).await?;
        ensure!(score_of(&answer) == Some(1), "{holder}: {answer}");
    }

    let from = lab.s.records().len();
    lab.cmd("setblock 0 -59 10 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("the powered repeating block", 5).await?;
    lab.window("powered repeating", from, Style::QUIET, &cb_line);
    let runs = get_score(lab, "fm", "#r").await?;
    let runs =
        score_of(&runs).with_context(|| format!("the repeating block never counted: {runs}"))?;
    ensure!(runs >= 1, "the repeating block counted only {runs}");

    // A saved leading slash runs.
    command_block(
        lab,
        BlockPos::new(5, -60, 10),
        "minecraft:command_block[facing=east]",
        "Command:\"/scoreboard players set #s fm 1\"",
    )
    .await?;
    let from = lab.s.records().len();
    lab.cmd("setblock 5 -59 10 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("the slashed impulse", 4).await?;
    lab.window("slashed impulse", from, Style::QUIET, &cb_line);
    let answer = get_score(lab, "fm", "#s").await?;
    ensure!(score_of(&answer) == Some(1), "the slash command: {answer}");
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn nether_source_level() {
    let setup = TickSetup {
        ..TickSetup::default()
            .with_operators(&[ALPHA])
            .with_dimensions("minecraft:flat_all_dimensions")
    };
    differential_with(&setup, "command_blocks_nether_source", |lab| {
        Box::pin(nether_level_body(lab))
    });
}

/// A command block in the nether runs with the nether as its source level: its
/// `execute if dimension` check passes only there.
async fn nether_level_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "scoreboard objectives add lvl dummy",
        "execute in minecraft:the_nether run tp Alpha 5.5 100.0 5.5",
    ])
    .await?;
    lab.steps("settle in the nether", 12).await?;
    lab.cmds(&[
        "execute in minecraft:the_nether run setblock 1 100 1 minecraft:command_block[facing=east]",
        "execute in minecraft:the_nether run data merge block 1 100 1 {Command:\"execute if dimension minecraft:the_nether run scoreboard players set #n lvl 1\"}",
    ])
    .await?;
    lab.steps("the nether block stands", 2).await?;
    let from = lab.s.records().len();
    lab.cmd("execute in minecraft:the_nether run setblock 1 101 1 minecraft:redstone_block")
        .await?;
    lab.s.run_ticks("the nether impulse", 6).await?;
    lab.window("nether impulse", from, Style::QUIET, &cb_line);
    let answer = get_score(lab, "lvl", "#n").await?;
    ensure!(
        score_of(&answer) == Some(1),
        "the nether block ran its command in the nether: {answer}"
    );
    Ok(())
}
