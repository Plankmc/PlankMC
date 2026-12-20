//! Dispenser equipment behaviours against a throwaway Paper (26.3, and Paper 26.4 in
//! [`dispensers_equip_26_4`]) and an in-process Plank, both frozen and driven with
//! `/tick step`, on the model of `differential_projectiles::projectiles_dispensers` and
//! `differential_growth`.
//!
//! One lane per behaviour (dispenser facing east at `(0, -60, z)`, its power block west of
//! it, the entity in the block in front): armour onto a zombie picking up loot, a helmet
//! onto an armor stand, a head onto a skeleton, wolf armour onto a tamed wolf that may pick
//! up loot, a chest onto a tamed donkey and a tamed llama, a chest refused by an untamed
//! donkey (dropped), a carved pumpkin completing a snow golem, a carved pumpkin with no
//! pattern equipped onto a zombie, a wither skeleton skull completing the wither, and one
//! that only completes the base (placed with the facing rotation, no wither).
//!
//! Compared per lane: the level-event, sound and block-change lines decoded from Alpha's
//! trace with the running version's packet ids (the harness render reads 26.3 ids, which
//! misdecodes a 26.4 session, so its step rows are dropped), a merged saved row per tagged
//! entity (equipment id and count per slot, `PersistenceRequired`, `ChestedHorse`, the saved
//! `drop_chances`), what stays in each dispenser, and the counts of spawned snow golems,
//! withers and the one dropped chest.
//!
//! Masks, each for a drawn random: sound pitches are left out of the trace lines (the level
//! random differs between servers; the 26.4 chest equip sound draws its pitch from it), and
//! the snow golem's and the wither's ambient-timer sounds are left out (which of them land
//! in a lane's window is drawn).
//! Saved rows extract only the behaviour fields above: entity UUIDs, positions and item
//! component encodings are identity or representation, not behaviour, and are not compared.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_dispensers::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines, clippy::cast_possible_truncation)]

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use anyhow::{Result, bail};
use plank_nbt::Compound;
use plank_protocol::packets::play::{BlockUpdate, LevelEvent, SectionBlocksUpdate, Sound};
use plank_protocol::{State, decode_exact};
use plank_testkit::blocks_cases::{pos_text, state_name};
use plank_testkit::client::Captured;
use plank_testkit::harness::ensure_paper_26_4;
use plank_testkit::inventory_cases::{Known, Report, clip, compare, rows, side_by_side};
use plank_testkit::tick_cases::{
    Kind, RenderOptions, TickScript, TickServer, TickSetup, saved_block_entity,
};
use plank_types::{BlockPos, ChunkPos};

// =============================================================================================
// Running and comparing (the growth suite's shape)
// =============================================================================================

/// Rows starting with this hold a property that must be `true` on both servers.
const CHECK: &str = "check: ";

/// How long a teleport's or a join's chunks may pause before their loading counts as done.
const CHUNK_QUIET: Duration = Duration::from_millis(1500);

/// Deliberate differences, pinned with their reason; empty while every row matches.
const KNOWN_DISPENSERS: &[(&str, Known)] = &[];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// A script: runs on a started server and returns its rows.
type Script = for<'a> fn(&'a TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + 'a>>;

/// Starts a server of `kind` with `setup`, runs `script` on it and stops it.
fn run(kind: Kind, setup: &TickSetup, script: Script, started: Option<&dyn Fn()>) -> Report {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let report = runtime().block_on(script(&server));
    let stopped = server.stop();
    let report = report.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    report
}

/// Runs `script` on Paper and, at the same time, on Plank (once Paper is up), prints every row
/// and panics with every problem: rows that differ outside the pins, pins that changed or cover
/// nothing, and `check:` rows that are not `true` on a side.
fn differential(test: &str, setup: &TickSetup, script: Script) {
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, setup, script, Some(&|| started.now())),
        || run(Kind::Plank, setup, script, None),
    );
    let rows = rows(&paper, &plank);
    for row in &rows {
        let mark = if row.paper == row.plank { " " } else { "!" };
        println!(
            "{mark} {}\n    Paper: {}\n    Plank: {}",
            row.label,
            clip(&row.paper, 1500),
            clip(&row.plank, 1500)
        );
    }
    let known: Vec<Known> = KNOWN_DISPENSERS
        .iter()
        .filter(|(t, _)| *t == test)
        .map(|(_, k)| *k)
        .collect();
    let mut failures = compare(&rows, &known);
    for row in rows.iter().filter(|r| r.label.starts_with(CHECK)) {
        if known.iter().any(|k| k.label == row.label) {
            continue;
        }
        for (side, value) in [("Paper", &row.paper), ("Plank", &row.plank)] {
            if value != "true" {
                failures.push(format!("CHECK FAILED ON {side} {}: {value}", row.label));
            }
        }
    }
    println!(
        "{test}: {} rows compared, {} problems",
        rows.len(),
        failures.len()
    );
    assert!(
        failures.is_empty(),
        "{test}: {} problems\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}

// =============================================================================================
// Script helpers
// =============================================================================================

const fn p(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(x, y, z)
}

fn at(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

/// The chunks of the box `min..=max` (x and z).
fn chunks_between(min: BlockPos, max: BlockPos) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for cz in (min.z >> 4)..=(max.z >> 4) {
        for cx in (min.x >> 4)..=(max.x >> 4) {
            out.push(ChunkPos::new(cx, cz));
        }
    }
    out
}

/// `setblock` of `minecraft:<block>`, with any `[state]` and `{nbt}` the string carries.
fn setb(pos: BlockPos, block: &str) -> String {
    format!("setblock {} minecraft:{block}", at(pos))
}

/// Whether an RCON answer refused the command.
fn refused(answer: &str) -> bool {
    let lower = answer.to_ascii_lowercase();
    [
        "unknown",
        "incorrect",
        "not loaded",
        "expected",
        "invalid",
        "too many",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// Runs `commands` between ticks (nothing recorded), failing on a refused one.
async fn build(s: &mut TickScript<'_>, commands: &[String]) -> Result<()> {
    for (i, command) in commands.iter().enumerate() {
        let answer = s.query(command)?;
        if refused(&answer) {
            bail!("{:?}: `{command}` answered {answer:?}", s.kind());
        }
        if i % 32 == 31 {
            s.session("Alpha")?
                .pump_for(Duration::from_millis(5))
                .await?;
        }
    }
    s.settle().await
}

/// Joins Alpha (frozen), waits for its chunks and sets the shared rules: midnight (zombies
/// do not burn), no natural spawning, motes hidden as described in the module documentation.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    s.set_options(RenderOptions {
        pitch: false,
        debug_events: false,
    });
    s.set_movement_quiet(true);
    build(
        &mut s,
        &[
            "gamerule advance_time false".to_owned(),
            "time set 18000".to_owned(),
            "difficulty normal".to_owned(),
            "tp Alpha 0.5 -60 15".to_owned(),
        ],
    )
    .await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    Ok(s)
}

/// Whether the saved entity carries `tag`.
fn tagged(entity: &Compound, tag: &str) -> bool {
    entity
        .list("Tags")
        .is_some_and(|tags| tags.iter().any(|t| t.as_str() == Some(tag)))
}

/// The saved `equipment` compound as `slot=shortidxcount` fields (or `-`).
fn equip_text(entity: &Compound) -> String {
    let Some(equipment) = entity.compound("equipment") else {
        return "-".to_owned();
    };
    let mut parts = Vec::new();
    for slot in [
        "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
    ] {
        if let Some(stack) = equipment.compound(slot) {
            let id = stack.string("id").unwrap_or("?");
            let id = id.strip_prefix("minecraft:").unwrap_or(id);
            let count = stack.int("count").unwrap_or(1);
            parts.push(format!("{slot}={id}x{count}"));
        }
    }
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join(" ")
    }
}

/// The saved non-default `drop_chances` entries as `slot=value` fields (or `-`).
fn drops_text(entity: &Compound) -> String {
    let Some(drops) = entity.compound("drop_chances") else {
        return "-".to_owned();
    };
    let mut parts = Vec::new();
    for slot in [
        "mainhand", "offhand", "feet", "legs", "chest", "head", "body", "saddle",
    ] {
        if let Some(chance) = drops.float(slot) {
            parts.push(format!("{slot}={chance}"));
        }
    }
    if parts.is_empty() {
        "-".to_owned()
    } else {
        parts.join(" ")
    }
}

/// One merged saved row for a tagged entity.
fn saved_row(entity: &Compound) -> String {
    format!(
        "{} equip {} persistence {} chested {} drop {}",
        entity.string("id").unwrap_or("?"),
        equip_text(entity),
        entity.boolean("PersistenceRequired").unwrap_or(false),
        entity.boolean("ChestedHorse").unwrap_or(false),
        drops_text(entity),
    )
}

/// A sound-event registry entry name (`minecraft:` dropped), or `#id`.
fn sound_name(id: i32) -> String {
    u32::try_from(id)
        .ok()
        .and_then(|id| plank_items::registry::entry_of("minecraft:sound_event", id))
        .map_or_else(
            || format!("#{id}"),
            |name| name.trim_start_matches("minecraft:").to_owned(),
        )
}

/// The clientbound play ids of the packets the trace rows decode, for `version`.
fn trace_ids(version: plank_data::GameVersion) -> (i32, i32, i32, i32) {
    use plank_data::GameVersion::V26_4;
    if version == V26_4 {
        use plank_protocol::ids::play::clientbound as cb;
        (
            cb::LEVEL_EVENT,
            cb::SOUND,
            cb::BLOCK_UPDATE,
            cb::SECTION_BLOCKS_UPDATE,
        )
    } else {
        use plank_protocol::ids_26_3::play::clientbound as cb;
        (
            cb::LEVEL_EVENT,
            cb::SOUND,
            cb::BLOCK_UPDATE,
            cb::SECTION_BLOCKS_UPDATE,
        )
    }
}

/// The level-event, sound and block-change lines of `packets` inside one lane's box, in
/// arrival order, decoded with `version`'s packet ids (the harness render reads 26.3 ids,
/// which misdecodes a 26.4 session). Sound pitches are left out (drawn from the level
/// random, which differs between servers).
fn lane_trace_lines(packets: &[Captured], version: plank_data::GameVersion, z: i32) -> Vec<String> {
    let (level_event, sound, block_update, section_update) = trace_ids(version);
    let in_lane = |pos: BlockPos| {
        (-1..=2).contains(&pos.x)
            && (-62..=-59).contains(&pos.y)
            && (z - 1..=z + 1).contains(&pos.z)
    };
    let mut lines = Vec::new();
    for packet in packets {
        if packet.state != State::Play {
            continue;
        }
        if packet.id == level_event {
            if let Ok(event) = decode_exact::<LevelEvent>(&packet.body)
                && event.pos == BlockPos::new(0, -60, z)
            {
                let data = if event.event == 2001 {
                    state_name(event.data)
                } else {
                    event.data.to_string()
                };
                lines.push(format!(
                    "level_event {} {} {data}{}",
                    event.event,
                    pos_text(event.pos),
                    if event.global { " global" } else { "" }
                ));
            }
        } else if packet.id == sound {
            if let Ok(sound) = decode_exact::<Sound>(&packet.body) {
                let at = BlockPos::new(
                    (f64::from(sound.x) / 8.0).floor() as i32,
                    (f64::from(sound.y) / 8.0).floor() as i32,
                    (f64::from(sound.z) / 8.0).floor() as i32,
                );
                // The snow golem's own ambient and shoot sounds and the wither's ambient
                // sound fire on their ambient timers, not on the dispenser: which of
                // them land in the window is drawn (the ambient roll against the
                // counting-up timer over the few ticks the window holds), so they are
                // left out (their spawns and the pattern clearing are compared).
                let drawn_sound = matches!(
                    &sound.sound,
                    plank_protocol::packets::play::SoundEventRef::Registry(id)
                        if sound_name(*id).starts_with("entity.snow_golem.")
                            || sound_name(*id) == "entity.wither.ambient"
                );
                if in_lane(at) && !drawn_sound {
                    let name = match &sound.sound {
                        plank_protocol::packets::play::SoundEventRef::Registry(id) => {
                            sound_name(*id)
                        }
                        plank_protocol::packets::play::SoundEventRef::Direct {
                            location, ..
                        } => location.to_string(),
                    };
                    lines.push(format!(
                        "sound {name} source{} at ({}, {}, {}) volume {}",
                        sound.source.0,
                        f64::from(sound.x) / 8.0,
                        f64::from(sound.y) / 8.0,
                        f64::from(sound.z) / 8.0,
                        sound.volume,
                    ));
                }
            }
        } else if packet.id == block_update {
            if let Ok(update) = decode_exact::<BlockUpdate>(&packet.body)
                && in_lane(update.pos)
            {
                lines.push(format!(
                    "block_update {} {}",
                    pos_text(update.pos),
                    state_name(update.state.0)
                ));
            }
        } else if packet.id == section_update
            && let Ok(update) = decode_exact::<SectionBlocksUpdate>(&packet.body)
        {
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
                .filter(|(pos, _)| in_lane(*pos))
                .collect();
            changes.sort_unstable_by_key(|(pos, _)| (pos.x, pos.y, pos.z));
            for (pos, state) in changes {
                lines.push(format!(
                    "block_update {} {}",
                    pos_text(pos),
                    state_name(state)
                ));
            }
        }
    }
    // Runs of consecutive block updates are sorted, as the harness render sorts them: the
    // broadcast order inside one batch (the placed redstone block against the dispenser's
    // triggered update) is server-internal, not behaviour.
    let mut sorted: Vec<String> = Vec::with_capacity(lines.len());
    let mut run: Vec<String> = Vec::new();
    for line in lines {
        if line.starts_with("block_update ") {
            run.push(line);
        } else {
            run.sort();
            sorted.append(&mut run);
            sorted.push(line);
        }
    }
    run.sort();
    sorted.append(&mut run);
    sorted
}

// =============================================================================================
// The lanes
// =============================================================================================

/// A lane: its name, its z, the dispenser item and the mobile it equips (kind, summon data),
/// or an empty kind for a structure-only lane.
struct Lane {
    name: &'static str,
    z: i32,
    item: &'static str,
    kind: &'static str,
    nbt: &'static str,
}

const LANES: &[Lane] = &[
    Lane {
        name: "zombie armour",
        z: 0,
        item: "iron_chestplate",
        kind: "zombie",
        nbt: "{Tags:[\"eql0\"],Silent:1b,NoAI:1b,CanPickUpLoot:1b,Profession:0}",
    },
    Lane {
        name: "stand helmet",
        z: 3,
        item: "iron_helmet",
        kind: "armor_stand",
        nbt: "{Tags:[\"eql1\"],Silent:1b,NoGravity:1b}",
    },
    Lane {
        name: "skeleton head",
        z: 6,
        item: "skeleton_skull",
        kind: "skeleton",
        nbt: "{Tags:[\"eql2\"],Silent:1b,NoAI:1b,CanPickUpLoot:1b}",
    },
    Lane {
        name: "wolf armour",
        z: 9,
        item: "wolf_armor",
        kind: "wolf",
        nbt: "{Tags:[\"eql3\"],Silent:1b,NoAI:1b,Tame:1b,CanPickUpLoot:1b,variant:\"minecraft:pale\",sound_variant:\"minecraft:classic\"}",
    },
    Lane {
        name: "chest donkey",
        z: 12,
        item: "chest",
        kind: "donkey",
        nbt: "{Tags:[\"eql4\"],Silent:1b,NoAI:1b,Tame:1b,Variant:0}",
    },
    Lane {
        name: "chest llama",
        z: 15,
        item: "chest",
        kind: "llama",
        nbt: "{Tags:[\"eql5\"],Silent:1b,NoAI:1b,Tame:1b,Variant:0,Strength:3}",
    },
    Lane {
        name: "chest untamed donkey",
        z: 18,
        item: "chest",
        kind: "donkey",
        nbt: "{Tags:[\"eql6\"],Silent:1b,NoAI:1b,Variant:0}",
    },
    Lane {
        name: "pumpkin golem",
        z: 21,
        item: "carved_pumpkin",
        kind: "",
        nbt: "",
    },
    Lane {
        name: "pumpkin equipped",
        z: 24,
        item: "carved_pumpkin",
        kind: "zombie",
        nbt: "{Tags:[\"eql8\"],Silent:1b,NoAI:1b,CanPickUpLoot:1b,Profession:0}",
    },
    Lane {
        name: "wither complete",
        z: 27,
        item: "wither_skeleton_skull",
        kind: "",
        nbt: "",
    },
    Lane {
        name: "wither incomplete",
        z: 30,
        item: "wither_skeleton_skull",
        kind: "",
        nbt: "",
    },
];

fn script(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(async move {
        let mut s = start(server).await?;
        let mut scene = Vec::new();
        for lane in LANES {
            scene.push(setb(
                p(0, -60, lane.z),
                &format!(
                    "dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:{}\",count:1}}]}}",
                    lane.item
                ),
            ));
            match lane.name {
                "pumpkin golem" => {
                    scene.push(setb(p(1, -61, lane.z), "snow_block"));
                    scene.push(setb(p(1, -62, lane.z), "snow_block"));
                }
                "wither complete" | "wither incomplete" => {
                    for dz in [-1, 0, 1] {
                        scene.push(setb(p(1, -61, lane.z + dz), "soul_sand"));
                    }
                    scene.push(setb(p(1, -62, lane.z), "soul_sand"));
                    // The bottom row's side cells are air in the pattern (the flat
                    // world's ground is overwritten there).
                    for dz in [-1, 1] {
                        scene.push(setb(p(1, -62, lane.z + dz), "air"));
                    }
                    if lane.name == "wither complete" {
                        for dz in [-1, 1] {
                            scene.push(setb(
                                p(1, -60, lane.z + dz),
                                "wither_skeleton_skull[rotation=0]",
                            ));
                        }
                    } else {
                        for dz in [-1, 1] {
                            scene.push(setb(p(1, -60, lane.z + dz), "stone"));
                        }
                    }
                }
                _ => {}
            }
        }
        build(&mut s, &scene).await?;
        for lane in LANES {
            if !lane.kind.is_empty() {
                s.summon(
                    &format!("summon {}", lane.name),
                    lane.kind,
                    [1.5, -60.0, f64::from(lane.z)],
                    lane.nbt,
                )
                .await?;
            }
        }
        s.run_ticks("settle", 2).await?;
        for lane in LANES {
            s.command_step(
                &format!("power {}", lane.name),
                &setb(p(-1, -60, lane.z), "redstone_block"),
            )
            .await?;
            s.run_ticks(&format!("fire {}", lane.name), 6).await?;
        }
        // The trace rows: level events, sounds and block changes per lane, decoded from
        // Alpha's packets since the first firing (the harness's own render reads 26.3
        // packet ids and misdecodes a 26.4 session, so the rendered step rows are dropped
        // at finish; the saved rows below carry the entity truth on both versions).
        let trace_from = s
            .records()
            .iter()
            .find(|record| record.label.starts_with("fire zombie armour"))
            .and_then(|record| record.player("Alpha"))
            .map_or(0, |step| step.start);
        let version = s.server().version;
        let trace_rows: Vec<String> = {
            let session = s.session("Alpha")?;
            let packets = &session.trace().packets[trace_from..];
            LANES
                .iter()
                .map(|lane| {
                    let lines = lane_trace_lines(packets, version, lane.z);
                    if lines.is_empty() {
                        "-".to_owned()
                    } else {
                        lines.join(" | ")
                    }
                })
                .collect()
        };
        for (lane, row) in LANES.iter().zip(trace_rows) {
            s.put(format!("{}: trace", lane.name), row);
        }
        // The saved truth: equipment, flags and drop chances per tagged entity, what stays
        // in each dispenser, and the spawned golem, wither and dropped chest counts.
        let chunks = chunks_between(p(-2, -62, -2), p(2, -60, 32));
        let entities = s.saved_entity_list(&chunks).await?;
        for (i, lane) in LANES.iter().enumerate() {
            // The summoned lanes carry eql<i> (the structure lanes carry none).
            let tag = format!("eql{i}");
            if let Some(entity) = entities.iter().find(|e| tagged(e, &tag)) {
                s.put(format!("saved {}", lane.name), saved_row(entity));
            }
        }
        let count_of = |id: &str| {
            entities
                .iter()
                .filter(|e| e.string("id") == Some(id))
                .count()
                .to_string()
        };
        s.put("saved snow golems", count_of("minecraft:snow_golem"));
        s.put("saved withers", count_of("minecraft:wither"));
        let dropped_chests = entities
            .iter()
            .filter(|e| {
                e.string("id") == Some("minecraft:item")
                    && e.compound("Item").and_then(|item| item.string("id"))
                        == Some("minecraft:chest")
            })
            .count();
        s.put("saved dropped chests", dropped_chests.to_string());
        let records = s.saved(&chunks).await?;
        for lane in LANES {
            let left: Vec<String> = saved_block_entity(&records, p(0, -60, lane.z))
                .and_then(|be| be.list("Items"))
                .unwrap_or_default()
                .iter()
                .filter_map(plank_nbt::Tag::as_compound)
                .map(|item| {
                    let id = item.string("id").unwrap_or("?");
                    let id = id.strip_prefix("minecraft:").unwrap_or(id);
                    format!("{}x{}", id, item.int("count").unwrap_or(1))
                })
                .collect();
            s.put(
                format!("{}: dispenser left", lane.name),
                if left.is_empty() {
                    "-".to_owned()
                } else {
                    left.join(", ")
                },
            );
        }
        s.finish_with(|_| Vec::new()).await
    })
}

// =============================================================================================
// The dispensers-3 lanes: flint failures and sulfur priming, the 26.4 exhausted-chain
// order, the 26.3 stale brush flag, minecart placement and dispensed TNT.
// =============================================================================================

/// A dispensers-3 lane: its name, its z, the dispenser item, the blocks below and in front
/// (`""` leaves the flat air), and an optional summon in the front block (kind, NBT).
struct Lane3 {
    name: &'static str,
    z: i32,
    item: &'static str,
    front: &'static str,
    below: &'static str,
    summon: Option<(&'static str, &'static str)>,
}

const LANES3: &[Lane3] = &[
    Lane3 {
        name: "brush fail",
        z: 0,
        item: "brush",
        front: "",
        below: "",
        summon: None,
    },
    Lane3 {
        name: "brush success after fail",
        z: 3,
        item: "brush",
        front: "",
        below: "",
        summon: Some(("armadillo", "{Tags:[\"arm0\"],Silent:1b,NoAI:1b}")),
    },
    Lane3 {
        name: "flint nothing",
        z: 6,
        item: "flint_and_steel",
        front: "stone",
        below: "",
        summon: None,
    },
    Lane3 {
        name: "flint fire",
        z: 9,
        item: "flint_and_steel",
        front: "",
        below: "stone",
        summon: None,
    },
    Lane3 {
        name: "bone meal nothing",
        z: 12,
        item: "bone_meal",
        front: "stone",
        below: "",
        summon: None,
    },
    Lane3 {
        name: "shulker blocked",
        z: 15,
        item: "red_shulker_box",
        front: "stone",
        below: "",
        summon: None,
    },
    Lane3 {
        name: "minecart on rail",
        z: 18,
        item: "minecart",
        front: "rail",
        below: "",
        summon: None,
    },
    Lane3 {
        name: "flint sulfur cube",
        z: 21,
        item: "flint_and_steel",
        front: "",
        below: "stone",
        summon: Some((
            "sulfur_cube",
            "{Tags:[\"sq0\"],Silent:1b,NoAI:1b,equipment:{body:{id:\"minecraft:tnt\",count:1}}}",
        )),
    },
    Lane3 {
        name: "tnt item",
        z: 24,
        item: "tnt",
        front: "",
        below: "",
        summon: None,
    },
];

fn script3(server: &TickServer) -> Pin<Box<dyn Future<Output = Result<Report>> + '_>> {
    Box::pin(async move {
        let mut s = start(server).await?;
        let mut scene = Vec::new();
        for lane in LANES3 {
            scene.push(setb(
                p(0, -60, lane.z),
                &format!(
                    "dispenser[facing=east]{{Items:[{{Slot:0b,id:\"minecraft:{}\",count:1}}]}}",
                    lane.item
                ),
            ));
            if !lane.front.is_empty() {
                scene.push(setb(p(1, -60, lane.z), lane.front));
            }
            if !lane.below.is_empty() {
                scene.push(setb(p(1, -61, lane.z), lane.below));
            }
        }
        build(&mut s, &scene).await?;
        for lane in LANES3 {
            if let Some((kind, nbt)) = lane.summon {
                s.summon(
                    &format!("summon {}", lane.name),
                    kind,
                    [1.5, -60.0, f64::from(lane.z)],
                    nbt,
                )
                .await?;
            }
        }
        s.run_ticks("settle", 2).await?;
        for lane in LANES3 {
            s.command_step(
                &format!("power {}", lane.name),
                &setb(p(-1, -60, lane.z), "redstone_block"),
            )
            .await?;
            s.run_ticks(&format!("fire {}", lane.name), 6).await?;
        }
        let trace_from = s
            .records()
            .iter()
            .find(|record| record.label.starts_with("fire brush fail"))
            .and_then(|record| record.player("Alpha"))
            .map_or(0, |step| step.start);
        let version = s.server().version;
        let trace_rows: Vec<String> = {
            let session = s.session("Alpha")?;
            let packets = &session.trace().packets[trace_from..];
            LANES3
                .iter()
                .map(|lane| {
                    let lines = lane_trace_lines(packets, version, lane.z);
                    if lines.is_empty() {
                        "-".to_owned()
                    } else {
                        lines.join(" | ")
                    }
                })
                .collect()
        };
        for (lane, row) in LANES3.iter().zip(trace_rows) {
            s.put(format!("{}: trace", lane.name), row);
        }
        let chunks = chunks_between(p(-2, -62, -2), p(2, -60, 26));
        let entities = s.saved_entity_list(&chunks).await?;
        let count_of = |id: &str| {
            entities
                .iter()
                .filter(|e| e.string("id") == Some(id))
                .count()
                .to_string()
        };
        s.put("saved primed tnts", count_of("minecraft:tnt"));
        s.put("saved minecarts", count_of("minecraft:minecart"));
        s.put("saved armadillos", count_of("minecraft:armadillo"));
        let sulfur_front = p(1, -60, 21);
        let states = s.saved_states(&[sulfur_front]).await?;
        let front_text = states.get(&sulfur_front).cloned().unwrap_or_default();
        s.put("saved sulfur front".to_owned(), front_text.clone());
        s.put(
            "check: sulfur front has no fire".to_owned(),
            (!front_text.contains("fire")).to_string(),
        );
        let records = s.saved(&chunks).await?;
        for lane in LANES3 {
            let left: Vec<String> = saved_block_entity(&records, p(0, -60, lane.z))
                .and_then(|be| be.list("Items"))
                .unwrap_or_default()
                .iter()
                .filter_map(plank_nbt::Tag::as_compound)
                .map(|item| {
                    let id = item.string("id").unwrap_or("?");
                    let id = id.strip_prefix("minecraft:").unwrap_or(id);
                    format!("{}x{}", id, item.int("count").unwrap_or(1))
                })
                .collect();
            s.put(
                format!("{}: dispenser left", lane.name),
                if left.is_empty() {
                    "-".to_owned()
                } else {
                    left.join(", ")
                },
            );
        }
        s.finish_with(|_| Vec::new()).await
    })
}

/// Dispenser equipment behaviours on Paper 26.3.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn dispensers_equip() {
    differential("dispensers_equip", &TickSetup::default(), script);
}

/// The same lanes on Paper 26.4 (the chest equip sound and the exhausted-chain order are
/// 26.4's).
#[test]
#[ignore = "differential: needs Docker (throwaway Paper 26.4)"]
fn dispensers_equip_26_4() {
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default()
    };
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential("dispensers_equip_26_4", &setup, script);
}

/// The dispensers-3 lanes on Paper 26.3.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn dispensers3() {
    differential("dispensers3", &TickSetup::default(), script3);
}

/// The dispensers-3 lanes on Paper 26.4.
#[test]
#[ignore = "differential: needs Docker (throwaway Paper 26.4)"]
fn dispensers3_26_4() {
    let setup = TickSetup {
        version: plank_data::GameVersion::V26_4,
        ..TickSetup::default()
    };
    ensure_paper_26_4().expect("Paper 26.4 reference server");
    differential("dispensers3_26_4", &setup, script3);
}
