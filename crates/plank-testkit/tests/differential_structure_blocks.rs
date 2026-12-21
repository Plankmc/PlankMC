//! Structure blocks against a throwaway Paper 26.3 (and the 26.4 reference where the
//! harness joins): a small build saved through the structure screen, detected with
//! corners, loaded rotated and mirrored at integrity 1.0, loaded again by redstone, and
//! the saved template file compared between the servers (each UUID in an entity entry
//! aside, since both servers assign their own) and loaded across.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_structure_blocks::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::io::Read as _;
use std::path::Path;

use anyhow::{Context as _, Result, ensure};
use flate2::read::MultiGzDecoder;
use plank_nbt::{Compound, Tag};
use plank_protocol::Decode;
use plank_protocol::packets::play::{
    BlockEntityData, BlockUpdate, JigsawGenerate, JigsawJoint, SectionBlocksUpdate, SetJigsawBlock,
    SetStructureBlock, StructureMirror, StructureModeKind, StructureRotation, StructureUpdateType,
};
use plank_types::BlockPos;
use plank_types::text::{Content, TranslationArg};

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, plugin_jar, preamble,
};
use plank_testkit::harness::{TempWorld, ensure_paper_26_4};
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};

fn sb_line(l: &str) -> Option<String> {
    let kept = l.starts_with("block_update ")
        || l.starts_with("section_update ")
        || l.starts_with("block_entity ")
        || l.starts_with("level_event ");
    kept.then(|| l.to_owned())
}

fn packet(pos: BlockPos, update_type: StructureUpdateType) -> SetStructureBlock {
    SetStructureBlock {
        pos,
        update_type,
        mode: StructureModeKind::Load,
        name: "test:build".to_owned(),
        offset: (0, 0, 0),
        size: (0, 0, 0),
        mirror: StructureMirror::None,
        rotation: StructureRotation::None,
        data: String::new(),
        integrity: 1.0,
        seed: 0,
        ignore_entities: false,
        show_air: false,
        show_bounding_box: true,
        strict: false,
    }
}

/// Sends one structure packet and records the chat answers (translatable key and its
/// rendered arguments) it drew.
async fn structure_packet(lab: &mut Lab<'_>, packet: &SetStructureBlock) -> Result<()> {
    static LANG: std::sync::Once = std::sync::Once::new();
    LANG.call_once(|| {
        let _ = plank_mojang::testing::install_lang();
    });
    let mark = lab.s.session(ALPHA)?.mark();
    lab.s.session(ALPHA)?.send(packet).await?;
    lab.s.run_ticks("structure packet", 1).await?;
    let chats = lab.s.session(ALPHA)?.trace().system_chats_since(mark)?;
    for chat in &chats {
        let Ok(component) = plank_items::components::text::decode_component(
            &plank_items::ops::NbtOps,
            &chat.component,
            0,
        ) else {
            continue;
        };
        let (key, args) = match &component.content {
            Content::Translatable { key, args, .. } => {
                let args: Vec<String> = args
                    .iter()
                    .map(|arg| match arg {
                        TranslationArg::Component(inner) => match &inner.content {
                            Content::Text(text) => text.clone(),
                            _ => String::new(),
                        },
                        TranslationArg::Int(v) => v.to_string(),
                        _ => String::new(),
                    })
                    .collect();
                (key.clone(), args.join("|"))
            }
            _ => continue,
        };
        // RCON command echoes ("chat.type.admin") reach an operator Alpha on their own
        // schedule; only the structure messages belong to the packet.
        if !key.starts_with("structure_block.") {
            continue;
        }
        lab.out.push(format!("chat {key} {args}"));
    }
    Ok(())
}

/// Records one `data get block` answer.
async fn get_field(lab: &mut Lab<'_>, pos: BlockPos, path: &str) -> Result<String> {
    let answer = lab
        .cmd(&format!(
            "data get block {} {} {} {path}",
            pos.x, pos.y, pos.z
        ))
        .await?;
    let answer = answer.trim().to_owned();
    lab.out.push(format!(
        "get {} {} {} {} = {answer}",
        pos.x, pos.y, pos.z, path
    ));
    Ok(answer)
}

/// Reads one scoreboard holder over RCON and records the answer.
async fn get_score(lab: &mut Lab<'_>, holder: &str) -> Result<i32> {
    let answer = lab
        .cmd(&format!("scoreboard players get {holder} sbx"))
        .await?;
    lab.out.push(format!("score {holder} = {}", answer.trim()));
    answer
        .rsplit(" has ")
        .next()
        .and_then(|text| text.trim().split(' ').next())
        .and_then(|num| num.parse::<i32>().ok())
        .with_context(|| format!("no score in: {answer}"))
}

/// The small build at (2,-60,2), 3x2x2: stone, dirt, stairs, glass, a structure void and
/// a chest, plus a named armor stand. Relative cells are named in the checks.
async fn build(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "setblock 2 -60 2 minecraft:stone",
        "setblock 3 -60 2 minecraft:dirt",
        "setblock 4 -60 2 minecraft:oak_stairs[facing=east,half=bottom,shape=straight,waterlogged=false]",
        "setblock 4 -60 3 minecraft:glass",
        "setblock 3 -60 3 minecraft:structure_void",
        "setblock 2 -59 3 minecraft:chest[facing=north,type=single,waterlogged=false]",
        "summon minecraft:pig 2.25 -59 3.75 {NoAI:1b,PersistenceRequired:1b,Tags:[\"SBPlaced\"]}",
        "setblock 0 -60 0 minecraft:structure_block[mode=save]",
    ])
    .await
}

/// The placed-cell checks after the rotated+mirrored load at (20,-60,20) (the transform
/// is (x,z) -> (z,x) under left-right mirror then clockwise 90).
async fn check_loaded(lab: &mut Lab<'_>) -> Result<()> {
    for (holder, command) in [
        (
            "#stone",
            "execute if block 20 -60 20 minecraft:stone run scoreboard players set #stone sbx 1",
        ),
        (
            "#dirt",
            "execute if block 20 -60 21 minecraft:dirt run scoreboard players set #dirt sbx 1",
        ),
        (
            "#stairs",
            "execute if block 20 -60 22 minecraft:oak_stairs[facing=south] run scoreboard players set #stairs sbx 1",
        ),
        (
            "#glass",
            "execute if block 21 -60 22 minecraft:glass run scoreboard players set #glass sbx 1",
        ),
        (
            "#chest",
            "execute if block 21 -59 20 minecraft:chest[facing=west] run scoreboard players set #chest sbx 1",
        ),
    ] {
        lab.cmd(command).await?;
        let value = get_score(lab, holder).await?;
        ensure!(value == 1, "{holder} check failed (got {value})");
    }
    let there_pos = lab
        .cmd("data get entity @e[type=minecraft:pig,tag=SBPlaced,x=21.75,y=-59,z=20.25,distance=..1,limit=1] Pos")
        .await?;
    lab.out.push(format!("stand there = {there_pos}"));
    // The stand's own answer carries its position: parse the position-scoped query
    // rather than trusting a selector distance check (the recorded lines are compared
    // either way).
    let coords: Vec<f64> = there_pos
        .split(['[', ']', ','])
        .filter_map(|part| part.trim().trim_end_matches('d').parse::<f64>().ok())
        .collect();
    ensure!(
        coords.len() == 3
            && (coords[0] - 21.75).abs() < 0.01
            && (coords[1] + 59.0).abs() < 0.01
            && (coords[2] - 20.25).abs() < 0.01,
        "stand check failed; there: {there_pos}"
    );
    Ok(())
}

async fn save_load_detect_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add sbx dummy").await?;
    build(lab).await?;

    // Detect: a save block at (10,-60,10) and two corners of its name.
    lab.cmds(&[
        "setblock 10 -60 10 minecraft:structure_block[mode=save]",
        "setblock 11 -60 11 minecraft:structure_block[mode=corner]",
        "data merge block 11 -60 11 {name:\"test:scan\"}",
        "setblock 14 -58 14 minecraft:structure_block[mode=corner]",
        "data merge block 14 -58 14 {name:\"test:scan\"}",
    ])
    .await?;
    let mut scan = packet(BlockPos::new(10, -60, 10), StructureUpdateType::ScanArea);
    scan.mode = StructureModeKind::Save;
    scan.name.clear();
    scan.name.push_str("test:scan");
    structure_packet(lab, &scan).await?;
    for path in ["posX", "posY", "posZ", "sizeX", "sizeY", "sizeZ"] {
        get_field(lab, BlockPos::new(10, -60, 10), path).await?;
    }

    // Save the build (entities included).
    let mut save = packet(BlockPos::new(0, -60, 0), StructureUpdateType::SaveArea);
    save.mode = StructureModeKind::Save;
    save.offset = (2, 0, 2);
    save.size = (3, 2, 2);
    structure_packet(lab, &save).await?;

    // Clear the build (and the original stand), then load rotated and mirrored.
    lab.cmds(&[
        "fill 2 -60 2 4 -59 3 minecraft:air",
        "kill @e[type=minecraft:pig,tag=SBPlaced]",
        "setblock 20 -60 20 minecraft:structure_block[mode=load]",
    ])
    .await?;
    lab.steps("settled", 1).await?;
    let from = lab.s.records().len();
    let mut load = packet(BlockPos::new(20, -60, 20), StructureUpdateType::LoadArea);
    load.offset = (0, 0, 0);
    load.size = (3, 2, 2);
    load.rotation = StructureRotation::Clockwise90;
    load.mirror = StructureMirror::LeftRight;
    load.seed = 999;
    structure_packet(lab, &load).await?;
    lab.s.run_ticks("the load", 3).await?;
    lab.window("rotated load", from, Style::QUIET, &sb_line);
    check_loaded(lab).await?;

    // A redstone-triggered load of the same template, unrotated.
    lab.cmds(&["setblock 30 -60 20 minecraft:structure_block[mode=load]"])
        .await?;
    let mut wire = packet(BlockPos::new(30, -60, 20), StructureUpdateType::UpdateData);
    wire.offset = (0, 0, 0);
    wire.size = (3, 2, 2);
    structure_packet(lab, &wire).await?;
    // Alpha places the redstone block on the ground beside the loader (clicking the
    // structure block itself would open its screen instead), so the placement (and the
    // trigger it fires) lands inside a tick step's records.
    lab.cmds(&[
        "tp Alpha 30.5 -60 17.5 0 0",
        "item replace entity Alpha hotbar.0 with minecraft:redstone_block",
    ])
    .await?;
    lab.steps("at the loader", 1).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step("power the loader", ALPHA, BlockPos::new(30, -61, 19), 1)
        .await?;
    lab.s.run_ticks("the trigger", 4).await?;
    lab.window("redstone load", from, Style::QUIET, &sb_line);
    lab.cmd("execute if block 30 -60 20 minecraft:stone run scoreboard players set #wire sbx 1")
        .await?;
    let wire_score = get_score(lab, "#wire").await?;
    ensure!(wire_score == 1, "the redstone load placed nothing");
    let trigger_lines: Vec<String> = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .collect();
    // The trigger load is visible as its block updates, or (where the harness renders
    // the batched section update differently) as the pig it placed at the loader.
    ensure!(
        trigger_lines.iter().any(|l| {
            ((l.starts_with("block_update ") || l.starts_with("section_update "))
                && l.contains("stone"))
                || l.contains("pig at (30.25, -59, 21.75)")
        }),
        "the trigger load: no stone block update; lines were: {}",
        trigger_lines.join(" | ")
    );
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn save_load_detect() {
    differential("structure_blocks_save_load_detect", |lab| {
        Box::pin(save_load_detect_body(lab))
    });
}

// =============================================================================================
// Jigsaw blocks: edit through the packet, generate from the block
// =============================================================================================

/// The seed both level randoms restart from right before the generate packet, so the
/// generation draws line up draw for draw.
const JIGSAW_SEED: i64 = 424_242;

/// Edits a jigsaw through `set_jigsaw_block`, then generates from it (levels 3, jigsaws
/// not kept) from a pool of the game's data: the edited fields read back, and every
/// placed block compared.
async fn jigsaw_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add sbx dummy").await?;
    lab.cmd("setblock 0 -60 0 minecraft:jigsaw").await?;

    let edit = SetJigsawBlock {
        pos: BlockPos::new(0, -60, 0),
        name: "minecraft:anchor".parse()?,
        target: "minecraft:bottom".parse()?,
        pool: "minecraft:village/plains/town_centers".parse()?,
        final_state: "minecraft:air".to_owned(),
        joint: JigsawJoint::Aligned,
        selection_priority: 5,
        placement_priority: 7,
    };
    let mark = lab.s.session(ALPHA)?.mark();
    lab.s.session(ALPHA)?.send(&edit).await?;
    lab.s.run_ticks("the jigsaw edit", 1).await?;
    // The edit answers nothing (RCON echoes of earlier commands land here too; they
    // are recorded when they are not the admin echo, keeping the comparison honest).
    for chat in lab.s.session(ALPHA)?.trace().system_chats_since(mark)? {
        let Ok(component) = plank_items::components::text::decode_component(
            &plank_items::ops::NbtOps,
            &chat.component,
            0,
        ) else {
            continue;
        };
        if let Content::Translatable { key, .. } = &component.content
            && !key.starts_with("chat.type.admin")
        {
            lab.out.push(format!("chat {key}"));
        }
    }
    for path in [
        "name",
        "target",
        "pool",
        "final_state",
        "joint",
        "placement_priority",
        "selection_priority",
    ] {
        get_field(lab, BlockPos::new(0, -60, 0), path).await?;
    }

    // Restart both level randoms, then generate.
    lab.cmd(&format!("lockstep seed {JIGSAW_SEED}")).await?;
    let state = lab.cmd("lockstep levelstate").await?;
    lab.out.push(format!("before generate: {}", state.trim()));
    let from = lab.s.records().len();
    lab.s
        .session(ALPHA)?
        .send(&JigsawGenerate {
            pos: BlockPos::new(0, -60, 0),
            levels: 3,
            keep_jigsaws: false,
        })
        .await?;
    // Step one tick at a time until the generation is visible: the packet is handled
    // on a poll of its own, so a sprint of ticks can finish before it lands (the
    // placement then happens in unrecorded settle time on either server). The layout
    // pick itself comes from the position's positional random (vanilla's
    // `GenerationContext.random`), so it does not depend on how many level-random
    // draws happened before; only the packet's arrival does, hence the long poll
    // under load. The placed blocks are still compared exactly below.
    for _ in 0..120 {
        lab.steps("the generate", 1).await?;
        if block_lines(lab, from)
            .iter()
            .any(|line| line.contains("dirt_path"))
        {
            break;
        }
    }
    lab.window("jigsaw generate", from, Style::QUIET, &sb_line);
    // On 26.4 the session ids of the block packets sit past the 26.3 table the trace
    // renderer matches on, so those three are decoded here in the same line format.
    if lab.s.version() == plank_data::GameVersion::V26_4 {
        // Sorted: the servers flush their section updates in different groupings
        // (transport detail); the placed cells themselves are compared exactly.
        let mut extra = block_lines_26_4(lab, from);
        extra.sort();
        lab.out.extend(extra);
    }
    ensure!(
        block_lines(lab, from)
            .iter()
            .any(|line| line.contains("dirt_path")),
        "the generate: no dirt_path was placed"
    );
    Ok(())
}

/// The block lines of the records from `from`: the trace-rendered ones on 26.3, the
/// body-decoded ones on 26.4 (see [`block_lines_26_4`]).
fn block_lines(lab: &mut Lab<'_>, from: usize) -> Vec<String> {
    if lab.s.version() == plank_data::GameVersion::V26_4 {
        block_lines_26_4(lab, from)
    } else {
        (from..lab.s.records().len())
            .flat_map(|index| lab.record_lines(index, Style::QUIET))
            .filter(|line| sb_line(line).is_some())
            .collect()
    }
}

/// The `block_update`, `section_update` and `block_entity` lines of the records from
/// `from`, decoded from the 26.4 session ids (9, 87 and 7) the trace renderer does not
/// match, in the same format it renders on 26.3.
fn block_lines_26_4(lab: &mut Lab<'_>, from: usize) -> Vec<String> {
    use plank_testkit::blocks_cases::{canon, pos_text, state_name};

    let ranges: Vec<(usize, usize)> = lab
        .s
        .records()
        .iter()
        .skip(from)
        .filter_map(|record| {
            record
                .players
                .iter()
                .find(|p| p.name == ALPHA)
                .map(|step| (step.start, step.end))
        })
        .collect();
    let Ok(session) = lab.s.session(ALPHA) else {
        return Vec::new();
    };
    let trace = session.trace();
    let mut lines = Vec::new();
    for (start, end) in ranges {
        for packet in trace.packets.get(start..end).unwrap_or(&[]) {
            let body: &[u8] = &packet.body;
            match packet.id {
                9 => {
                    if let Ok(update) = BlockUpdate::decode(&mut &body[..]) {
                        lines.push(format!(
                            "block_update {} {}",
                            pos_text(update.pos),
                            state_name(update.state.0)
                        ));
                    }
                }
                87 => {
                    if let Ok(update) = SectionBlocksUpdate::decode(&mut &body[..]) {
                        let mut changes: Vec<(BlockPos, i32)> = update
                            .changes
                            .iter()
                            .map(|c| {
                                (
                                    BlockPos::new(
                                        (update.section.x << 4) + i32::from(c.x),
                                        (update.section.y << 4) + i32::from(c.y),
                                        (update.section.z << 4) + i32::from(c.z),
                                    ),
                                    c.state,
                                )
                            })
                            .collect();
                        changes.sort_unstable_by_key(|(p, s)| (p.x, p.y, p.z, *s));
                        let changes: Vec<String> = changes
                            .iter()
                            .map(|(p, s)| format!("{} {}", pos_text(*p), state_name(*s)))
                            .collect();
                        lines.push(format!("section_update [{}]", changes.join("; ")));
                    }
                }
                7 => {
                    if let Ok(data) = BlockEntityData::decode(&mut &body[..]) {
                        let kind =
                            plank_data::registry::static_registry("minecraft:block_entity_type")
                                .and_then(|registry| {
                                    registry.entry(u32::try_from(data.kind.0).unwrap_or(0))
                                })
                                .unwrap_or("unknown");
                        let tag = data.data.0.as_ref().map_or_else(|| "-".to_owned(), canon);
                        lines.push(format!("block_entity {} {kind} {tag}", pos_text(data.pos)));
                    }
                }
                _ => {}
            }
        }
    }
    lines
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn jigsaw_edit_generate() {
    let setup = TickSetup {
        lockstep: true,
        ..TickSetup::default().with_operators(&[ALPHA])
    }
    .with_paper_file("plugins/PlankSeed.jar", plugin_jar());
    differential_with(&setup, "structure_blocks_jigsaw_edit_generate", |lab| {
        Box::pin(jigsaw_body(lab))
    });
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn jigsaw_edit_generate_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        lockstep: true,
        ..TickSetup::default().with_operators(&[ALPHA])
    }
    .with_paper_file("plugins/PlankSeed.jar", plugin_jar());
    differential_with(
        &setup,
        "structure_blocks_jigsaw_edit_generate_26_4",
        |lab| Box::pin(jigsaw_body(lab)),
    );
}

/// A 48-block wall saved through a structure block and loaded at the east edge of chunk
/// (0, 0), so it spans chunks (0, 0) to (3, 0): the far cells are checked by name, past
/// the origin chunk's neighbours.
async fn large_wall_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add sbx dummy").await?;
    lab.cmds(&[
        "fill 2 -60 2 49 -60 2 minecraft:stone",
        "setblock 0 -60 0 minecraft:structure_block[mode=save]",
    ])
    .await?;
    let mut save = packet(BlockPos::new(0, -60, 0), StructureUpdateType::SaveArea);
    save.mode = StructureModeKind::Save;
    "test:wall".clone_into(&mut save.name);
    save.offset = (2, 0, 2);
    save.size = (48, 1, 1);
    save.ignore_entities = true;
    structure_packet(lab, &save).await?;

    lab.cmds(&[
        "fill 2 -60 2 49 -60 2 minecraft:air",
        "setblock 14 -60 0 minecraft:structure_block[mode=load]",
    ])
    .await?;
    lab.steps("settled", 1).await?;
    let from = lab.s.records().len();
    let mut load = packet(BlockPos::new(14, -60, 0), StructureUpdateType::LoadArea);
    "test:wall".clone_into(&mut load.name);
    load.offset = (0, 0, 0);
    load.size = (48, 1, 1);
    structure_packet(lab, &load).await?;
    lab.s.run_ticks("the large load", 3).await?;
    lab.window("large wall load", from, Style::QUIET, &sb_line);
    for (holder, x) in [
        ("#w0", 14),
        ("#w1", 31),
        ("#w2", 32),
        ("#w3", 47),
        ("#w4", 61),
    ] {
        lab.cmd(&format!(
            "execute if block {x} -60 0 minecraft:stone run scoreboard players set {holder} sbx 1"
        ))
        .await?;
        let value = get_score(lab, holder).await?;
        ensure!(value == 1, "{holder} at x={x} is not stone (got {value})");
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn large_template_wall() {
    differential("structure_blocks_large_template_wall", |lab| {
        Box::pin(large_wall_body(lab))
    });
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn large_template_wall_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(&setup, "structure_blocks_large_template_wall_26_4", |lab| {
        Box::pin(large_wall_body(lab))
    });
}

/// A build saved by a structure block places through `/place template`: the command
/// resolves it from the world's generated folder like the block does.
async fn place_template_generated_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add sbx dummy").await?;
    lab.cmds(&[
        "setblock 2 -60 2 minecraft:stone",
        "setblock 3 -60 2 minecraft:dirt",
        "setblock 0 -60 0 minecraft:structure_block[mode=save]",
    ])
    .await?;
    let mut save = packet(BlockPos::new(0, -60, 0), StructureUpdateType::SaveArea);
    save.mode = StructureModeKind::Save;
    save.offset = (2, 0, 2);
    save.size = (2, 1, 1);
    save.ignore_entities = true;
    structure_packet(lab, &save).await?;

    lab.cmds(&[
        "setblock 2 -60 2 minecraft:air",
        "setblock 3 -60 2 minecraft:air",
    ])
    .await?;
    lab.steps("settled", 1).await?;
    let from = lab.s.records().len();
    let answer = lab.cmd("place template test:build 30 -60 30").await?;
    lab.out.push(format!("place answer = {}", answer.trim()));
    lab.steps("placed", 1).await?;
    lab.window("place template saved build", from, Style::QUIET, &sb_line);
    lab.cmd("execute if block 30 -60 30 minecraft:stone run scoreboard players set #mark sbx 1")
        .await?;
    let value = get_score(lab, "#mark").await?;
    ensure!(value == 1, "the saved build did not place (got {value})");
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn place_template_generated() {
    differential("structure_blocks_place_template_generated", |lab| {
        Box::pin(place_template_generated_body(lab))
    });
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn place_template_generated_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(
        &setup,
        "structure_blocks_place_template_generated_26_4",
        |lab| Box::pin(place_template_generated_body(lab)),
    );
}

/// The full extended `/place template` form (rotation, mirror, integrity, seed and
/// `strict`) places at its explicit position, rotated, not at Alpha's position. The
/// seed is fixed so the chest's loot seed agrees on both servers.
async fn place_template_extended_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add sbx dummy").await?;
    build(lab).await?;
    let mut save = packet(BlockPos::new(0, -60, 0), StructureUpdateType::SaveArea);
    save.mode = StructureModeKind::Save;
    save.offset = (2, 0, 2);
    save.size = (3, 2, 2);
    structure_packet(lab, &save).await?;

    lab.cmds(&[
        "fill 2 -60 2 4 -59 3 minecraft:air",
        "kill @e[type=minecraft:pig,tag=SBPlaced]",
    ])
    .await?;
    lab.steps("settled", 1).await?;
    let from = lab.s.records().len();
    let answer = lab
        .cmd("place template test:build 30 -60 30 clockwise_90 none 1.0 999 strict")
        .await?;
    lab.out.push(format!("place answer = {}", answer.trim()));
    lab.steps("placed", 1).await?;
    lab.window("place template extended", from, Style::QUIET, &sb_line);
    // Clockwise 90 maps the build's stone (0,0,0) to the origin and its dirt (1,0,0) to
    // (0,0,1) relative to it.
    for (holder, x, z, block) in [
        ("#stone", 30, 30, "minecraft:stone"),
        ("#dirt", 30, 31, "minecraft:dirt"),
    ] {
        lab.cmd(&format!(
            "execute if block {x} -60 {z} {block} run scoreboard players set {holder} sbx 1"
        ))
        .await?;
        let value = get_score(lab, holder).await?;
        ensure!(value == 1, "{holder} check failed (got {value})");
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn place_template_extended() {
    differential("structure_blocks_place_template_extended", |lab| {
        Box::pin(place_template_extended_body(lab))
    });
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn place_template_extended_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(
        &setup,
        "structure_blocks_place_template_extended_26_4",
        |lab| Box::pin(place_template_extended_body(lab)),
    );
}

/// `/place structure` allows any biome: a desert pyramid places on the plains flat
/// world, where natural generation would refuse it for its biome.
async fn place_structure_desert_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add sbx dummy").await?;
    // Restart both level randoms: the pyramid's height offset and its chest loot seeds
    // draw from the live stream, so the placements line up draw for draw.
    lab.cmd("lockstep seed 424242").await?;
    let state = lab.cmd("lockstep levelstate").await?;
    lab.out.push(format!("before place: {}", state.trim()));
    let from = lab.s.records().len();
    lab.cmd("place structure minecraft:desert_pyramid 24 -60 24")
        .await?;
    lab.steps("placed", 1).await?;
    lab.window("desert pyramid on plains", from, Style::QUIET, &sb_line);
    let mut found = 0;
    for (holder, x, y, z) in [
        ("#c0", 24, -62, 24),
        ("#c1", 24, -61, 24),
        ("#c2", 24, -60, 24),
        ("#c3", 24, -59, 24),
        ("#c4", 24, -58, 24),
    ] {
        lab.cmd(&format!("scoreboard players set {holder} sbx 0"))
            .await?;
        lab.cmd(&format!(
            "execute if block {x} {y} {z} minecraft:sandstone run scoreboard players set {holder} sbx 1"
        ))
        .await?;
        found += i32::from(get_score(lab, holder).await? == 1);
    }
    ensure!(found > 0, "no sandstone of the pyramid was placed");
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn place_structure_desert() {
    let setup = TickSetup {
        lockstep: true,
        ..TickSetup::default().with_operators(&[ALPHA])
    }
    .with_paper_file("plugins/PlankSeed.jar", plugin_jar());
    differential_with(&setup, "structure_blocks_place_structure_desert", |lab| {
        Box::pin(place_structure_desert_body(lab))
    });
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn place_structure_desert_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        lockstep: true,
        ..TickSetup::default().with_operators(&[ALPHA])
    }
    .with_paper_file("plugins/PlankSeed.jar", plugin_jar());
    differential_with(
        &setup,
        "structure_blocks_place_structure_desert_26_4",
        |lab| Box::pin(place_structure_desert_body(lab)),
    );
}

#[test]
#[ignore = "Docker: the official 26.4 reference beside an in-process Plank"]
fn save_load_detect_26_4() {
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default().with_operators(&[ALPHA])
    };
    differential_with(&setup, "structure_blocks_save_load_detect_26_4", |lab| {
        Box::pin(save_load_detect_body(lab))
    });
}

// =============================================================================================
// The saved file, compared, and loaded across
// =============================================================================================

async fn save_only_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    build(lab).await?;
    let mut save = packet(BlockPos::new(0, -60, 0), StructureUpdateType::SaveArea);
    save.mode = StructureModeKind::Save;
    save.offset = (2, 0, 2);
    save.size = (3, 2, 2);
    structure_packet(lab, &save).await?;
    Ok(())
}

async fn load_only_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("scoreboard objectives add sbx dummy").await?;
    lab.cmd("setblock 20 -60 20 minecraft:structure_block[mode=load]")
        .await?;
    lab.steps("settled", 1).await?;
    // The phase-1 build (and its pig) is still in the saved world: try to clear it; the
    // checks below scope by the loaded pig's position either way.
    lab.cmd("kill @e[type=minecraft:pig,tag=SBPlaced]").await?;
    lab.steps("cleared", 1).await?;
    let from = lab.s.records().len();
    let mut load = packet(BlockPos::new(20, -60, 20), StructureUpdateType::LoadArea);
    load.offset = (0, 0, 0);
    load.size = (3, 2, 2);
    load.rotation = StructureRotation::Clockwise90;
    load.mirror = StructureMirror::LeftRight;
    load.seed = 999;
    structure_packet(lab, &load).await?;
    lab.s.run_ticks("the load", 3).await?;
    lab.window("cross load", from, Style::QUIET, &sb_line);
    check_loaded(lab).await?;
    Ok(())
}

fn first_half<'l, 'a>(
    lab: &'l mut Lab<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'l>> {
    Box::pin(save_only_body(lab))
}

fn second_half<'l, 'a>(
    lab: &'l mut Lab<'a>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'l>> {
    Box::pin(load_only_body(lab))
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

/// Finds the template file a server saved (`generated/<namespace>/structure/...`),
/// reading the gzip NBT. The expected place is tried first; a miss lists what the world
/// folder actually holds.
fn read_template_file(world: &Path) -> Result<Compound> {
    let expected = world.join("generated/minecraft/structure/test/build.nbt");
    let path = if expected.is_file() {
        expected
    } else {
        let mut found = Vec::new();
        let mut stack = vec![world.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir)?.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.file_name().is_some_and(|name| name == "build.nbt") {
                    found.push(path);
                }
            }
        }
        if found.len() != 1 {
            anyhow::bail!(
                "expected the template at {}; the world holds: {}",
                expected.display(),
                match std::fs::read_dir(world) {
                    Ok(entries) => entries
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join(", "),
                    Err(_) => String::new(),
                }
            );
        }
        found.into_iter().next().unwrap()
    };
    let bytes = std::fs::read(&path)?;
    let mut raw = Vec::new();
    MultiGzDecoder::new(&bytes[..])
        .read_to_end(&mut raw)
        .context("gunzipping the template file")?;
    let (_, tag) = plank_nbt::from_file_bytes(&raw).context("reading the template NBT")?;
    Ok(tag)
}

/// Removes the keys no two servers can agree on: each server's own entity UUID (assigned
/// at summon), the world UUIDs and the Paper runtime metadata Paper stamps on every
/// entity save (its origin world and spawn reason, the tick counters). Everything the
/// template format itself writes is compared exactly.
fn normalize(tag: &mut Tag) {
    const SERVER_META: [&str; 8] = [
        "UUID",
        "WorldUUIDLeast",
        "WorldUUIDMost",
        "Paper.Origin",
        "Paper.OriginWorld",
        "Paper.SpawnReason",
        "Bukkit.updateLevel",
        "Spigot.ticksLived",
    ];
    match tag {
        Tag::Compound(compound) => {
            compound.retain(|key, value| {
                if SERVER_META.contains(&key) {
                    return false;
                }
                normalize(value);
                true
            });
        }
        Tag::List(items) => {
            for item in items {
                normalize(item);
            }
        }
        _ => {}
    }
}

/// Every place `a` and `b` differ, as dotted paths (for the failure message), capped so
/// a wholly different file does not flood the log.
fn all_differences(left: &Tag, right: &Tag, path: &str, out: &mut Vec<String>) {
    if out.len() >= 40 {
        return;
    }
    match (left, right) {
        (Tag::Compound(left_map), Tag::Compound(right_map)) => {
            let mut keys: Vec<String> = left_map
                .iter()
                .map(|(key, _)| key.to_owned())
                .chain(right_map.iter().map(|(key, _)| key.to_owned()))
                .collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let here = format!("{path}/{key}");
                match (left_map.get(key.as_str()), right_map.get(key.as_str())) {
                    (Some(left_value), Some(right_value)) => {
                        all_differences(left_value, right_value, &here, out);
                    }
                    (Some(_), None) => out.push(format!("{here}: only in the first")),
                    (None, Some(_)) => out.push(format!("{here}: only in the second")),
                    (None, None) => {}
                }
            }
        }
        (Tag::List(left_list), Tag::List(right_list)) => {
            if left_list.len() != right_list.len() {
                out.push(format!(
                    "{path}: {} entries against {}",
                    left_list.len(),
                    right_list.len()
                ));
                return;
            }
            for (index, (left_item, right_item)) in left_list.iter().zip(right_list).enumerate() {
                all_differences(left_item, right_item, &format!("{path}[{index}]"), out);
            }
        }
        _ if left == right => {}
        _ => out.push(format!("{path}: {left:?} against {right:?}")),
    }
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn saved_file_matches_and_cross_loads() {
    let setup = TickSetup::default().with_operators(&[ALPHA]);
    // Phase 1: save on both servers.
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

    // The saved files, read back: equal NBT once each server's own entity UUID is out.
    let mut paper_tag =
        Tag::Compound(read_template_file(paper_world.path()).expect("Paper's template file"));
    let mut plank_tag =
        Tag::Compound(read_template_file(plank_world.path()).expect("Plank's template file"));
    normalize(&mut paper_tag);
    normalize(&mut plank_tag);
    let mut diffs = Vec::new();
    all_differences(&paper_tag, &plank_tag, "", &mut diffs);
    assert!(
        diffs.is_empty(),
        "the saved template files differ:\n{}",
        diffs.join("\n")
    );
    assert_eq!(paper_tag, plank_tag, "the saved template files differ");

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
