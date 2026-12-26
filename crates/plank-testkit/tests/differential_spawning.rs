//! M11b SD: spawning, despawning and the fifteen new mobs against a throwaway Paper 26.3.
//!
//! The structural scenarios use the lab of `differential_mobs` (both servers run the same
//! script, what Alpha received is normalised, the texts must be equal):
//!
//! * [`new_kinds_summons`]: `/summon` with NBT (values compared) and with an empty tag
//!   (shapes) of the fifteen new kinds: pairing metadata, attributes as sets, equipment.
//!   Neither form runs `finalizeSpawn`: the drawn set-ups (variants, babies, jockeys,
//!   equipment, attribute modifiers) are not covered.
//! * [`creeper_explosion`]: an ignited creeper's wire sequence (no block damage).
//! * [`slime_split`]: a killed slime's children.
//! * [`sheep_shear_and_dye`]: shearing, dyeing and the entity data they change.
//! * [`spawner_spawns`]: a normal spawner's saved block entity and its spawn packets.
//! * [`trial_spawner_spawns`]: a trial spawner's state, saved shape and spawn packets.
//! * [`spawn_egg_on_spawner`]: a spawn egg on a spawner and on a block.
//! * [`despawn_ranges`]: which mobs a hard despawn range removes and which stay.
//!
//! The natural cases cannot be exact (both servers draw their own random numbers) and compare
//! numbers: [`natural_spawning_one_player`] and [`natural_spawning_two_players`] count what a
//! real bot player has around it after N ticks per kind and check the per-player cap;
//! [`soft_despawn_rate`] compares the share of far mobs that vanish after 1300 ticks.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_spawning::/)'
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

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use plank_nbt::Compound;
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{
    Kind, TickScript, TickServer, TickSetup, block_entity_text, saved_block_entity,
    saved_block_state,
};
use plank_types::{BlockPos, ChunkPos};

use crate::differential_mobs::{
    ALPHA, Body, Lab, Style, diff, mask, norm_labels, preamble, runtime, without_pickup,
};

const POOL_KINDS: [&str; 6] = [
    "squid",
    "glow_squid",
    "cod",
    "salmon",
    "pufferfish",
    "tropical_fish",
];

/// The land kinds of the milestone.
const LAND_KINDS: [&str; 9] = [
    "enderman",
    "slime",
    "creeper",
    "spider",
    "cave_spider",
    "bat",
    "witch",
    "pig",
    "sheep",
];

// =============================================================================================
// Running a scenario with its own settings
// =============================================================================================

fn run_with(kind: Kind, setup: &TickSetup, body: Body, started: Option<&dyn Fn()>) -> Vec<String> {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let players: Vec<&str> = setup.operators.iter().map(String::as_str).collect();
    let result = runtime().block_on(async {
        let script = TickScript::start(&server, &players).await?;
        let mut lab = Lab::new(script);
        let result = body(&mut lab).await;
        let Lab { s, out } = lab;
        let _ = s.finish().await;
        result.map(|()| out)
    });
    let stopped = server.stop();
    let out = result.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    out
}

/// Both servers' lines.
pub(crate) fn both(setup: &TickSetup, body: Body) -> (Vec<String>, Vec<String>) {
    side_by_side(
        |started| run_with(Kind::Paper, setup, body, Some(&|| started.now())),
        || run_with(Kind::Plank, setup, body, None),
    )
}

/// Runs `body` on both servers and fails with every differing line.
fn differential(test: &str, setup: &TickSetup, body: Body) {
    let (paper, plank) = both(setup, body);
    let problems = diff(&paper, &plank);
    println!(
        "{test}: Paper {} lines, Plank {} lines, {} differences",
        paper.len(),
        plank.len(),
        problems.len()
    );
    if !problems.is_empty() {
        for line in &paper {
            println!("PAPER {line}");
        }
        for line in &plank {
            println!("PLANK {line}");
        }
    }
    assert!(
        problems.is_empty(),
        "{test}: Plank differs from Paper:\n{}",
        problems.join("\n")
    );
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

// =============================================================================================
// Line helpers
// =============================================================================================

/// Pickups and Alpha's own bookkeeping.
fn is_own(l: &str) -> bool {
    l.starts_with("take ")
        || l.starts_with("set_experience")
        || l.starts_with("entity_data @Alpha")
        || l.starts_with("attributes @Alpha")
        || l == "other minecraft:container_set_slot"
        || l == "other minecraft:update_advancements"
}

/// An `add_entity` line whose yaw the official server draws at the spawn: the yaw shows `~`,
/// the pitch stays. A head yaw equal to the drawn yaw shows `=yaw`, a compared fact; any other
/// head yaw shows its value, unless `head_drawn` says the head has a draw of its own (`~`). A
/// line without a rotation is one whose three values are zero (the draw can give a zero yaw),
/// so it gets the same form.
///
/// * Spawners and trial spawners turn the mob by a random yaw after loading it
///   (`BaseSpawner.serverTick`, `TrialSpawner.spawnMob`), and Paper's `Entity.snapTo` copies
///   that yaw to the head (its "Update head rotation" change).
/// * A spawn egg and a mob bucket draw the yaw and copy it to the head (`EntityType.create`).
/// * A slime split draws the yaw (`AbstractCubeMob.setUpSplitCube`). Paper's `snapTo` copies
///   it to the head, Plank keeps the yaw the new mob's constructor drew: an open difference
///   (known-differences: `Head yaw of split slime children`), so the head stays hidden.
pub(crate) fn drawn_yaw(line: &str, head_drawn: bool) -> String {
    let (spawn, rotation) = line.split_once(" rot ").unwrap_or((line, "0 0 head 0"));
    let words: Vec<&str> = rotation.split(' ').collect();
    let [yaw, pitch, "head", head_yaw] = words[..] else {
        return line.to_owned();
    };
    let head_yaw = if head_drawn {
        "~"
    } else if head_yaw == yaw {
        "=yaw"
    } else {
        head_yaw
    };
    format!("{spawn} rot ~ {pitch} head {head_yaw}")
}

/// Lines both servers send for a spawn whose position, motion and values are random: the
/// positions masked, labels collapsed.
fn spawn_shape(l: &str) -> Option<String> {
    let line = mob_shape(l)?;
    Some(if line.starts_with("add_entity") {
        drawn_yaw(&line, false)
    } else {
        line
    })
}

fn mob_shape(l: &str) -> Option<String> {
    if is_own(l) || l == "bundle" || l == "~tick~" {
        return None;
    }
    let l = norm_labels(l, "none");
    if l.starts_with("add_entity") {
        return Some(mask(&l, " at (", ") data"));
    }
    if l.starts_with("entity_data") {
        return Some(l.split(" [").next().unwrap_or(&l).to_owned());
    }
    if l.starts_with("attributes") || l.starts_with("equipment") {
        return Some(l.split(" [").next().unwrap_or(&l).to_owned());
    }
    None
}

fn saved_kind(e: &Compound) -> String {
    e.string("id")
        .unwrap_or("?")
        .trim_start_matches("minecraft:")
        .to_owned()
}

fn has_tag(e: &Compound, tag: &str) -> bool {
    plank_testkit::tick_cases::entity_tags(e)
        .split(',')
        .any(|t| t == tag)
}

/// Every chunk in the square of `radius` chunks around chunk `(cx, cz)`.
fn square(cx: i32, cz: i32, radius: i32) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in cx - radius..=cx + radius {
        for z in cz - radius..=cz + radius {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

// =============================================================================================
// Summons and pairing of the fifteen kinds
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn new_kinds_summons() {
    differential("new_kinds_summons", &setup(), |lab| {
        Box::pin(summons_body(lab))
    });
}

fn extras_of(kind: &str) -> &'static str {
    match kind {
        "slime" => ",Size:2",
        "sheep" => ",Color:11b,Sheared:1b",
        "creeper" => ",powered:1b,ExplosionRadius:2b,Fuse:20s",
        "pig" => ",equipment:{saddle:{id:\"minecraft:saddle\",count:1}}",
        "witch" => ",equipment:{mainhand:{id:\"minecraft:potion\",count:1}}",
        "enderman" => ",carriedBlockState:{Name:\"minecraft:dirt\"}",
        "bat" => ",BatFlags:0b",
        "pufferfish" => ",PuffState:1",
        "tropical_fish" => ",Variant:65536",
        "salmon" => ",type:\"small\"",
        _ => "",
    }
}

async fn summons_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "fill 1 -60 -9 24 -57 -3 minecraft:glass",
        "fill 2 -60 -8 23 -57 -4 minecraft:water",
    ])
    .await?;
    lab.steps("pool", 5).await?;
    let from = lab.s.records().len();
    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b";
    for (i, kind) in LAND_KINDS.iter().enumerate() {
        let x = 3.5 + 2.0 * i as f64;
        let tag = format!("{nbt}{}}}", extras_of(kind));
        lab.summon(&format!("{kind} nbt"), kind, [x, -60.0, 3.5], &tag)
            .await?;
    }
    for (i, kind) in POOL_KINDS.iter().enumerate() {
        let x = 3.5 + 3.0 * i as f64;
        let tag = format!("{nbt}{}}}", extras_of(kind));
        lab.summon(&format!("{kind} nbt"), kind, [x, -59.0, -6.0], &tag)
            .await?;
    }
    // A baby sheep and a baby pig.
    lab.summon(
        "baby sheep",
        "sheep",
        [3.5, -60.0, 6.5],
        &format!("{nbt},Age:-24000}}"),
    )
    .await?;
    lab.summon(
        "baby pig",
        "pig",
        [5.5, -60.0, 6.5],
        &format!("{nbt},Age:-24000}}"),
    )
    .await?;
    lab.steps("nbt tick", 3).await?;
    lab.window("nbt summons of the new kinds", from, Style::QUIET, &|l| {
        if is_own(l) {
            return None;
        }
        Some(l.to_owned())
    });

    lab.cmd("kill @e[tag=m]").await?;
    lab.steps("clear", 22).await?;
    let from_bare = lab.s.records().len();
    for (i, kind) in LAND_KINDS.iter().enumerate() {
        let x = 3.5 + 2.0 * i as f64;
        lab.summon(&format!("{kind} bare"), kind, [x, -60.0, 3.5], "{}")
            .await?;
    }
    for (i, kind) in POOL_KINDS.iter().enumerate() {
        let x = 3.5 + 3.0 * i as f64;
        lab.summon(&format!("{kind} bare"), kind, [x, -59.0, -6.0], "{}")
            .await?;
    }
    lab.steps("bare tick", 3).await?;
    // Labels are spawn order, which differs (Paper's earlier summons left more behind).
    lab.window("bare summons (shape only)", from_bare, Style::SHAPE, &|l| {
        crate::differential_mobs::shape_only(&norm_labels(l, "none"))
    });
    Ok(())
}

// =============================================================================================
// Creeper
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn creeper_explosion() {
    differential("creeper_explosion", &setup(), |lab| {
        Box::pin(creeper_body::<false>(lab))
    });
}

/// Strict: the explosion packet's block count is compared too: with `mob_griefing` off it
/// counts the non-air blocks the rays reached (Paper's ray walk lists no air).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn creeper_explosion_block_list() {
    differential("creeper_explosion_block_list", &setup(), |lab| {
        Box::pin(creeper_body::<true>(lab))
    });
}

async fn creeper_body<const STRICT: bool>(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamerule mob_griefing false").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    let v = lab
        .summon(
            "creeper",
            "creeper",
            [4.5, -60.0, 0.5],
            "{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,ignited:1b,Fuse:8s,ExplosionRadius:3b}",
        )
        .await?;
    for i in 1..=14 {
        lab.steps(&format!("fuse {i}"), 1).await?;
    }
    lab.section("an ignited creeper", from, Style::QUIET, &|l| {
        if is_own(l) || l == "bundle" {
            return None;
        }
        if ["motion", "sync", "move", "teleport", "rot"]
            .iter()
            .any(|p| l.starts_with(&format!("{p} ")))
        {
            return None;
        }
        let l = norm_labels(l, &v);
        Some(if !l.starts_with("explode") {
            l
        } else if STRICT {
            explode_count_band(&l)
        } else {
            mask(&l, " blocks ", " knockback")
        })
    });
    Ok(())
}

/// The strict creeper's `explode` line with its block count replaced by the band it falls in:
/// the count follows the level random's ray powers (Paper lists 43 to 46 blocks of the floor
/// here), and air is never counted.
fn explode_count_band(line: &str) -> String {
    let count = line
        .split(" blocks ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .and_then(|n| n.parse::<u32>().ok());
    let band = match count {
        Some(n) if (30..=60).contains(&n) => "30..=60".to_owned(),
        Some(n) => format!("{n} (outside 30..=60)"),
        None => "?".to_owned(),
    };
    let masked = mask(line, " blocks ", " knockback");
    masked.replacen("<mask>", &band, 1)
}

// =============================================================================================
// Slime
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn slime_split() {
    differential("slime_split", &setup(), |lab| Box::pin(slime_body(lab)));
}

async fn slime_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    for (size, name) in [(3, "size 4"), (1, "size 2")] {
        let v = lab
            .summon(
                name,
                "slime",
                [0.5, -60.0, 3.0],
                &format!(
                    "{{Tags:[\"m\"],Size:{size},NoAI:1b,PersistenceRequired:1b,Health:0.5f,Rotation:[180f,0f]}}"
                ),
            )
            .await?;
        lab.steps("settle", 2).await?;
        let from = lab.s.records().len();
        lab.attack(&format!("{name} kill"), &v).await?;
        lab.steps("after", 24).await?;
        // The children: their number is random (2 to 4), their positions too.
        let children = (from..lab.s.records().len())
            .flat_map(|i| lab.record_lines(i, Style::QUIET))
            .filter(|l| l.starts_with("add_entity") && l.contains(" slime "))
            .count();
        lab.out.push(format!(
            "{name}: children in {}: {}",
            if size == 3 { "2..=4" } else { "0" },
            if size == 3 {
                (2..=4).contains(&children)
            } else {
                children == 0
            }
        ));
        lab.window(&format!("{name}: the split"), from, Style::QUIET, &|l| {
            if is_own(l) {
                return None;
            }
            let l = norm_labels(l, &v);
            if l.starts_with("add_entity") {
                let l = mask(&l, " at (", ") data");
                // The split's slime balls and orbs keep their own rotation rule.
                let child = l.contains(" slime ");
                return Some(if child { drawn_yaw(&l, true) } else { l });
            }
            if l.starts_with("remove") || l.starts_with("entity_event") {
                return Some(l);
            }
            // A child's size (the first entity data after its spawn) and nothing random.
            if l.starts_with("entity_data <e>") && l.contains("16=") && !l.contains("9=") {
                return Some(l);
            }
            None
        });
        lab.cmd("kill @e[tag=m]").await?;
        lab.cmd("kill @e[type=minecraft:slime]").await?;
        lab.steps("clear", 22).await?;
    }
    Ok(())
}

// =============================================================================================
// Sheep
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sheep_shear_and_dye() {
    differential("sheep_shear_and_dye", &setup(), |lab| {
        Box::pin(sheep_body::<false>(lab))
    });
}

/// Strict: the shear sound's packet kind, bound to the sheep
/// (`sound_entity entity.sheep.shear player at E1 volume 1`).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sheep_shear_sound_packet() {
    differential("sheep_shear_sound_packet", &setup(), |lab| {
        Box::pin(sheep_body::<true>(lab))
    });
}

async fn sheep_body<const STRICT: bool>(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let sheep = lab
        .summon(
            "sheep",
            "sheep",
            [0.5, -60.0, 2.0],
            "{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,Color:0b,Rotation:[180f,0f]}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    lab.cmd("give Alpha minecraft:shears").await?;
    let from = lab.s.records().len();
    lab.interact("shear", &sheep).await?;
    lab.steps("after shear", 3).await?;
    lab.window("shearing", from, Style::QUIET, &|l| {
        sheep_line::<STRICT>(l, &sheep)
    });
    // Shearing again does nothing; dyeing changes the colour of a sheared sheep too.
    lab.cmds(&["clear Alpha", "give Alpha minecraft:red_dye"])
        .await?;
    let from = lab.s.records().len();
    lab.interact("dye", &sheep).await?;
    lab.steps("after dye", 3).await?;
    lab.window("dyeing", from, Style::QUIET, &|l| {
        sheep_line::<STRICT>(l, &sheep)
    });
    // A woolly sheep dyed blue: shears again after the wool grew back (`Sheared` cleared).
    lab.cmd("data merge entity @e[tag=m,limit=1] {Sheared:0b}")
        .await
        .ok();
    Ok(())
}

fn sheep_line<const STRICT: bool>(l: &str, victim: &str) -> Option<String> {
    // The dropped wool that Alpha picks up (the timing is its random motion).
    if is_own(l) || l == "bundle" {
        return None;
    }
    let l = &without_pickup(l)?;
    if !STRICT && l.starts_with("sound") {
        let name = l.split(' ').nth(1).unwrap_or("");
        return Some(format!("sound {name}"));
    }
    let l = norm_labels(l, victim);
    if ["motion", "sync", "move", "teleport", "rot"]
        .iter()
        .any(|p| l.starts_with(&format!("{p} ")))
    {
        return None;
    }
    if l.starts_with("add_entity") {
        return Some(mask(&l, " at (", ") data"));
    }
    if l.contains("[8=") && !l.starts_with("entity_data E1") {
        // A dropped wool stack: its count is random.
        return Some(mask(&l, "[8=", "]"));
    }
    Some(l)
}

// =============================================================================================
// Spawners
// =============================================================================================

const SPAWNER: BlockPos = BlockPos { x: 6, y: -60, z: 0 };

/// A saved block entity as canonical text with the fields time and chance decide masked.
async fn spawner_text(lab: &mut Lab<'_>, pos: BlockPos, mask_keys: &[&str]) -> Result<String> {
    lab.s.save().await?;
    let chunk = ChunkPos::new(pos.x >> 4, pos.z >> 4);
    let records = lab.s.server().chunk_records(&[chunk])?;
    let Some(entity) = saved_block_entity(&records, pos) else {
        return Ok("<no block entity>".to_owned());
    };
    let mut entity = entity.clone();
    for key in mask_keys {
        entity.remove(key);
    }
    Ok(format!(
        "{} [state {}]",
        block_entity_text(&entity),
        saved_block_state(&records, pos)
    ))
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn spawner_spawns() {
    differential("spawner_spawns", &setup(), |lab| {
        Box::pin(spawner_body::<false>(lab))
    });
}

/// Strict: `SpawnPotentials` is compared. A spawner set with only `SpawnData` saves a one-entry
/// `SpawnPotentials`.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn spawner_saves_spawn_potentials() {
    differential("spawner_saves_spawn_potentials", &setup(), |lab| {
        Box::pin(spawner_body::<true>(lab))
    });
}

async fn spawner_body<const STRICT: bool>(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Daylight and grass: a pig's spawn rule.
    lab.cmd("time set 6000").await?;
    lab.cmd("gamemode survival Alpha").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.cmd(
        "setblock 6 -60 0 minecraft:spawner{SpawnData:{entity:{id:\"minecraft:pig\"}},Delay:10s,\
         MinSpawnDelay:400s,MaxSpawnDelay:800s,SpawnCount:2s,SpawnRange:4s,\
         RequiredPlayerRange:16s,MaxNearbyEntities:6s}",
    )
    .await?;
    for i in 1..=40 {
        lab.steps(&format!("spawner {i}"), 1).await?;
    }
    let pigs = (from..lab.s.records().len())
        .flat_map(|i| lab.record_lines(i, Style::QUIET))
        .filter(|l| l.starts_with("add_entity") && l.contains(" pig "))
        .count();
    lab.out
        .push(format!("pigs spawned (1..=2): {}", (1..=2).contains(&pigs)));
    lab.window("the spawner's spawn packets", from, Style::QUIET, &|l| {
        spawn_shape(l)
    });
    let masked: &[&str] = if STRICT {
        &["Delay"]
    } else {
        &["Delay", "SpawnPotentials"]
    };
    let text = spawner_text(lab, SPAWNER, masked).await?;
    lab.out.push(format!("## saved spawner\n  {text}"));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn trial_spawner_spawns() {
    differential("trial_spawner_spawns", &setup(), |lab| {
        Box::pin(trial_body::<false>(lab))
    });
}

/// Strict: default-valued fields are compared. The codec leaves out `required_player_range`
/// 14 and `simultaneous_mobs` 2 when they equal their defaults.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn trial_spawner_saved_defaults() {
    differential("trial_spawner_saved_defaults", &setup(), |lab| {
        Box::pin(trial_body::<true>(lab))
    });
}

/// The spawn placement's line of sight uses visual shapes: a spawn behind glass happens, one
/// behind stone does not (the same fixed spawn position, one wall each).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn trial_spawner_sight_uses_visual_shapes() {
    differential("trial_spawner_sight_uses_visual_shapes", &setup(), |lab| {
        Box::pin(async {
            preamble(lab).await?;
            // Night, as the preamble leaves it: the sun would wear a zombie's helmet down at random.
            lab.cmd("gamerule spawn_mobs true").await?;
            lab.cmd("gamemode survival Alpha").await?;
            settle_at(lab, 18).await?;
            let from = lab.s.records().len();
            for (z, wall) in [(0, "glass"), (6, "stone")] {
                lab.cmd(&format!(
                        "setblock 4 -60 {z} minecraft:trial_spawner[trial_spawner_state=waiting_for_players]{{required_player_range:14,\
                         normal_config:{{spawn_range:3,total_mobs:1.0f,simultaneous_mobs:1.0f,\
                         total_mobs_added_per_player:0.0f,simultaneous_mobs_added_per_player:0.0f,\
                         ticks_between_spawn:5,spawn_potentials:[{{weight:1,data:{{entity:{{id:\"minecraft:zombie\",Pos:[7.5d,-60d,{}d]}}}}}}]}}}}",
                        f64::from(z) + 0.5
                    ))
                    .await?;
                lab.cmd(&format!("setblock 6 -60 {z} minecraft:{wall}"))
                    .await?;
            }
            // A spawn comes forty ticks after the look at the earliest.
            for i in 1..=70 {
                lab.steps(&format!("sight {i}"), 1).await?;
            }
            ensure!(spawned_since(lab, from), "nothing spawned behind the glass");
            lab.window("the spawns through the walls", from, Style::QUIET, &|l| {
                spawn_shape(l)
            });
            Ok(())
        })
    });
}

/// The spawn data's equipment table equips the spawned mob: the same loot sequence on both
/// sides gives the same equipment in the spawn packets.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn trial_spawner_equipment() {
    differential("trial_spawner_equipment", &setup(), |lab| {
        Box::pin(async {
            preamble(lab).await?;
            // Night, as the preamble leaves it: the sun would wear a zombie's helmet down at random.
            lab.cmd("gamerule spawn_mobs true").await?;
            lab.cmd("gamemode survival Alpha").await?;
            settle_at(lab, 18).await?;
            let from = lab.s.records().len();
            lab.cmd(
                "setblock 6 -60 0 minecraft:trial_spawner{required_player_range:14,\
                 normal_config:{spawn_range:3,total_mobs:1.0f,simultaneous_mobs:1.0f,\
                 total_mobs_added_per_player:0.0f,simultaneous_mobs_added_per_player:0.0f,\
                 ticks_between_spawn:5,spawn_potentials:[{weight:1,data:{entity:{id:\"minecraft:zombie\"},\
                 equipment:{loot_table:\"minecraft:equipment/trial_chamber_melee\",slot_drop_chances:0.0f}}}]}}",
            )
            .await?;
            // A spawn comes forty ticks after the look at the earliest.
            for i in 1..=70 {
                lab.steps(&format!("equip {i}"), 1).await?;
            }
            ensure!(spawned_since(lab, from), "the spawner spawned nothing");
            lab.window("the equipped spawn packets", from, Style::QUIET, &|l| {
                spawn_shape(l)
            });
            Ok(())
        })
    });
}

/// Whether an entity spawned in a record from index `from` on.
fn spawned_since(lab: &Lab<'_>, from: usize) -> bool {
    (from..lab.s.records().len()).any(|index| {
        lab.record_lines(index, Style::QUIET)
            .iter()
            .filter_map(|l| spawn_shape(l))
            .any(|l| l.starts_with("add_entity "))
    })
}

/// Settles for two to twenty-one ticks until the game time is `phase` ticks past a multiple of
/// twenty. A trial spawner looks for players in every twentieth game tick only, and the two
/// servers are frozen at different game times: without this the look comes at another step on
/// each of them. The spawner at [`SPAWNER`] looks when the game time is a multiple of twenty.
async fn settle_at(lab: &mut Lab<'_>, phase: i64) -> Result<()> {
    let now = lab.s.game_time()?;
    let ticks = 2 + (phase - 2 - now).rem_euclid(20);
    lab.s.run_ticks("settle", u32::try_from(ticks)?).await?;
    Ok(())
}

async fn trial_body<const STRICT: bool>(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 6000").await?;
    // A trial spawner only runs with `spawn_mobs` on.
    lab.cmd("gamerule spawn_mobs true").await?;
    // Trial spawners ignore creative players.
    lab.cmd("gamemode survival Alpha").await?;
    settle_at(lab, 5).await?;
    let from = lab.s.records().len();
    lab.cmd(
        "setblock 6 -60 0 minecraft:trial_spawner{required_player_range:14,\
         normal_config:{spawn_range:3,total_mobs:3.0f,simultaneous_mobs:2.0f,\
         total_mobs_added_per_player:1.0f,simultaneous_mobs_added_per_player:0.5f,\
         ticks_between_spawn:20,spawn_potentials:[{weight:1,data:{entity:{id:\"minecraft:pig\"}}}]}}",
    )
    .await?;
    // The spawner looks at step 15: still waiting at the first sample, active at the second.
    let mut states = Vec::new();
    for i in 1..=80 {
        lab.steps(&format!("trial {i}"), 1).await?;
        if i % 10 == 0 {
            lab.s.save().await?;
            let chunk = ChunkPos::new(0, 0);
            let records = lab.s.server().chunk_records(&[chunk])?;
            states.push(saved_block_state(&records, SPAWNER));
        }
    }
    // The spawn position among the candidates is drawn from the level random: step on in tens
    // until the spawner has spawned, so a first miss is not a difference.
    for _ in 0..20 {
        if spawned_since(lab, from) {
            break;
        }
        lab.steps("trial extra", 10).await?;
    }
    lab.out
        .push(format!("## states every 10 ticks\n  {states:?}"));
    lab.window(
        "the trial spawner's spawn packets",
        from,
        Style::QUIET,
        &|l| spawn_shape(l),
    );
    // The saved block entity: keys, and the configuration it kept.
    lab.s.save().await?;
    let records = lab.s.server().chunk_records(&[ChunkPos::new(0, 0)])?;
    let text = match saved_block_entity(&records, SPAWNER) {
        None => "<no block entity>".to_owned(),
        Some(e) => {
            let mut keys: Vec<String> = e.iter().map(|(k, _)| k.to_owned()).collect();
            keys.sort();
            let mut config = Compound::new();
            if let Some(c) = e.compound("normal_config") {
                config.insert("normal_config", c.clone());
            }
            if !STRICT {
                keys.retain(|k| k != "required_player_range");
                if let Some(c) = config.compound_mut("normal_config") {
                    c.remove("simultaneous_mobs");
                }
            }
            format!("keys {keys:?}; {}", block_entity_text(&config))
        }
    };
    lab.out.push(format!("## saved trial spawner\n  {text}"));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn spawn_egg_on_spawner() {
    differential("spawn_egg_on_spawner", &setup(), |lab| {
        Box::pin(egg_body::<false>(lab))
    });
}

/// Strict: `SpawnPotentials` after an operator's egg: the one-entry list of the new mob.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn spawn_egg_on_spawner_potentials() {
    differential("spawn_egg_on_spawner_potentials", &setup(), |lab| {
        Box::pin(egg_body::<true>(lab))
    });
}

/// Close enough for a survival player's reach.
const EGG_SPAWNER: BlockPos = BlockPos { x: 3, y: -60, z: 0 };

async fn egg_body<const STRICT: bool>(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamemode survival Alpha").await?;
    lab.cmd("time set 6000").await?;
    lab.steps("settle", 2).await?;
    lab.cmd(
        "setblock 3 -60 0 minecraft:spawner{SpawnData:{entity:{id:\"minecraft:zombie\"}},Delay:600s,\
         MinSpawnDelay:600s,MaxSpawnDelay:800s,SpawnCount:2s,SpawnRange:4s,\
         RequiredPlayerRange:1s,MaxNearbyEntities:6s}",
    )
    .await?;
    lab.cmd("give Alpha minecraft:pig_spawn_egg 4").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("egg on the spawner", ALPHA, EGG_SPAWNER, 1)
        .await?;
    lab.steps("after", 2).await?;
    lab.window("an egg on a spawner", from, Style::QUIET, &|l| {
        spawn_shape(l)
    });
    let masked: &[&str] = if STRICT {
        &["Delay"]
    } else {
        &["Delay", "SpawnPotentials"]
    };
    let text = spawner_text(lab, EGG_SPAWNER, masked).await?;
    lab.out
        .push(format!("## saved spawner after the egg\n  {text}"));
    // An egg on a plain block spawns its mob on top.
    let from = lab.s.records().len();
    lab.s
        .use_on_step_handled("egg on grass", ALPHA, BlockPos { x: 5, y: -61, z: 1 }, 1)
        .await?;
    lab.steps("after", 3).await?;
    lab.window("an egg on grass", from, Style::QUIET, &|l| spawn_shape(l));
    Ok(())
}

// =============================================================================================
// Despawn
// =============================================================================================

const DESPAWN_KINDS: [&str; 12] = [
    "zombie", "creeper", "skeleton", "spider", "slime", "witch", "enderman", "bat", "cow", "pig",
    "sheep", "chicken",
];

fn despawn_setup() -> TickSetup {
    TickSetup::default()
        .with_operators(&[ALPHA])
        .with_distances(12, 12)
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn despawn_ranges() {
    differential("despawn_ranges", &despawn_setup(), |lab| {
        Box::pin(despawn_body::<false>(lab))
    });
}

/// Strict: a mob with a `CustomName` in its NBT (no name tag item) despawns beyond 128 blocks:
/// a name is not persistence (only fish and axolotls read it).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn despawn_named_mob() {
    differential("despawn_named_mob", &despawn_setup(), |lab| {
        Box::pin(despawn_body::<true>(lab))
    });
}

async fn despawn_body<const STRICT: bool>(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamemode survival Alpha").await?;
    lab.steps("settle", 5).await?;
    // Far (140 blocks east: beyond the hard range) and near (100 blocks: neither range).
    for (i, kind) in DESPAWN_KINDS.iter().enumerate() {
        let z = 0.5 + 2.0 * i as f64;
        lab.summon(
            &format!("far {kind}"),
            kind,
            [140.5, -60.0, z],
            &format!("{{Tags:[\"far_{kind}\"]}}"),
        )
        .await
        .ok();
        lab.summon(
            &format!("near {kind}"),
            kind,
            [100.5, -60.0, z],
            &format!("{{Tags:[\"near_{kind}\"]}}"),
        )
        .await
        .ok();
    }
    lab.summon(
        "far named",
        "zombie",
        [140.5, -60.0, 40.5],
        "{Tags:[\"far_named\"],CustomName:\"Bob\"}",
    )
    .await
    .ok();
    lab.summon(
        "far persistent",
        "zombie",
        [140.5, -60.0, 42.5],
        "{Tags:[\"far_persistent\"],PersistenceRequired:1b}",
    )
    .await
    .ok();
    lab.summon(
        "far leashed-like (noai)",
        "zombie",
        [140.5, -60.0, 44.5],
        "{Tags:[\"far_noai\"],NoAI:1b}",
    )
    .await
    .ok();
    lab.steps("despawn", 5).await?;
    lab.s.save().await?;
    let mut all = Vec::new();
    let chunks: Vec<ChunkPos> = (5..=10)
        .flat_map(|x| (-1..=3).map(move |z| ChunkPos::new(x, z)))
        .collect();
    for chunk in lab.s.server().entity_records(&chunks)?.values() {
        for e in plank_testkit::tick_cases::saved_entities(chunk) {
            all.push(e.clone());
        }
    }
    let mut tags: Vec<String> = DESPAWN_KINDS
        .iter()
        .flat_map(|k| [format!("far_{k}"), format!("near_{k}")])
        .collect();
    tags.extend(["far_persistent", "far_noai"].map(str::to_owned));
    if STRICT {
        tags.push("far_named".to_owned());
    }
    lab.out.push("## who survived five ticks".to_owned());
    for tag in tags {
        let alive = all.iter().any(|e| has_tag(e, &tag));
        lab.out
            .push(format!("  {tag}: {}", if alive { "stays" } else { "gone" }));
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn soft_despawn_rate() {
    let (paper, plank) = both(&despawn_setup(), |lab| Box::pin(soft_body(lab)));
    let share = |lines: &[String]| -> f64 {
        let n: f64 = lines
            .iter()
            .find_map(|l| l.strip_prefix("gone "))
            .and_then(|s| s.parse().ok())
            .expect("a `gone` line");
        n / 60.0
    };
    let (p, k) = (share(&paper), share(&plank));
    println!("soft despawn: Paper {p:.2}, Plank {k:.2} of 60 far zombies gone after 1300 ticks");
    // The per-tick chance after 600 ticks without action is 1/800: about 58% after 700 more.
    assert!(
        (0.30..=0.85).contains(&k),
        "Plank: {k:.2} of the far zombies vanished (expected about 0.58); Paper {p:.2}"
    );
    assert!(
        (k - p).abs() <= 0.30,
        "soft despawn share differs: Paper {p:.2}, Plank {k:.2}"
    );
}

async fn soft_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("gamemode survival Alpha").await?;
    lab.cmd("gamerule advance_time false").await.ok();
    lab.steps("settle", 5).await?;
    for i in 0..60 {
        let z = -29.5 + f64::from(i);
        lab.summon(
            &format!("far {i}"),
            "zombie",
            [50.5, -60.0, z],
            "{Tags:[\"s\"]}",
        )
        .await
        .ok();
    }
    // Zombies in range of nobody stand around; keep Alpha safe from stragglers.
    lab.cmd("effect give Alpha minecraft:resistance 1000 4 true")
        .await
        .ok();
    for i in 0..13 {
        lab.s.run_ticks(&format!("wait {i}"), 100).await?;
    }
    lab.s.save().await?;
    let chunks: Vec<ChunkPos> = (2..=4)
        .flat_map(|x| (-3..=3).map(move |z| ChunkPos::new(x, z)))
        .collect();
    let mut alive = 0;
    for chunk in lab.s.server().entity_records(&chunks)?.values() {
        alive += plank_testkit::tick_cases::saved_entities(chunk)
            .iter()
            .filter(|e| has_tag(e, "s"))
            .count();
    }
    lab.out
        .push(format!("gone {}", 60usize.saturating_sub(alive)));
    Ok(())
}

// =============================================================================================
// Natural spawning
// =============================================================================================

fn natural_setup() -> TickSetup {
    TickSetup::default()
        .with_operators(&[ALPHA, "Beta"])
        .with_distances(8, 8)
}

const MONSTERS: [&str; 12] = [
    "zombie",
    "zombie_villager",
    "skeleton",
    "creeper",
    "spider",
    "cave_spider",
    "enderman",
    "witch",
    "slime",
    "husk",
    "drowned",
    "stray",
];

/// One sample of the monsters around `center`: `s <tick> <player> <kind> <n>` lines and a
/// `s <tick> <player> total <n>` line. Slimes depend on the world seed and are left out.
async fn census(lab: &mut Lab<'_>, tick: u32, player: &str, center: (i32, i32)) -> Result<()> {
    let chunks = square(center.0, center.1, 8);
    let saved = lab.s.saved_entity_list(&chunks).await?;
    let mut counts: BTreeMap<String, u32> = BTreeMap::new();
    for e in &saved {
        let kind = saved_kind(e);
        if MONSTERS.contains(&kind.as_str()) && kind != "slime" {
            *counts.entry(kind).or_default() += 1;
        }
    }
    let total: u32 = counts.values().sum();
    for (kind, n) in &counts {
        lab.out.push(format!("s {tick} {player} {kind} {n}"));
    }
    lab.out.push(format!("s {tick} {player} total {total}"));
    Ok(())
}

fn samples(lines: &[String]) -> BTreeMap<(u32, String, String), u32> {
    lines
        .iter()
        .filter_map(|l| {
            let mut it = l.strip_prefix("s ")?.split(' ');
            let tick = it.next()?.parse().ok()?;
            let player = it.next()?.to_owned();
            let kind = it.next()?.to_owned();
            let n = it.next()?.parse().ok()?;
            Some(((tick, player, kind), n))
        })
        .collect()
}

async fn natural_body(lab: &mut Lab<'_>, two: bool) -> Result<()> {
    // Only saved entities are read, and a full night of walking mobs never falls quiet.
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "gamerule advance_time false",
        "difficulty normal",
        "gamerule spawn_mobs true",
        "gamerule spawn_monsters true",
    ])
    .await?;
    if two {
        lab.cmds(&["gamemode creative Beta", "tp Beta 600.5 -60 0.5 0 0"])
            .await?;
    }
    lab.steps("settle", 5).await?;
    // Entities of the freshly generated chunks (animals) and the flat world's leftovers.
    lab.cmd("kill @e[type=!minecraft:player]").await?;
    let mut tick = 0;
    for _ in 0..3 + EXTRA_LOOKS {
        lab.s.run_ticks("spawning", 200).await?;
        tick += 200;
        census(lab, tick, "Alpha", (0, 0)).await?;
        if two {
            census(lab, tick, "Beta", (37, 0)).await?;
        }
    }
    Ok(())
}

/// How many censuses follow the one at 600 ticks, 200 ticks apart. Both servers always take
/// all of them.
const EXTRA_LOOKS: u32 = 3;

fn check_natural(paper: &[String], plank: &[String], players: &[&str]) {
    let (p, k) = (samples(paper), samples(plank));
    for player in players {
        for tick in [200u32, 400, 600] {
            let key = (tick, (*player).to_owned(), "total".to_owned());
            let (pn, kn) = (
                p.get(&key).copied().unwrap_or(0),
                k.get(&key).copied().unwrap_or(0),
            );
            println!("natural {player} t={tick}: Paper {pn} monsters, Plank {kn}");
        }
        let key = (600, (*player).to_owned(), "total".to_owned());
        let (pn, kn) = (p[&key], k.get(&key).copied().unwrap_or(0));
        // The per-player cap (70 monsters at full simulation distance) is respected by both,
        // with the slack of the last pack.
        assert!(pn <= 78, "{player}: Paper holds {pn} monsters");
        assert!(
            kn <= 78,
            "{player}: Plank holds {kn} monsters, over the cap"
        );
        assert!(pn >= 10, "{player}: Paper spawned only {pn} monsters");
        assert!(
            kn * 2 >= pn && kn <= pn * 2,
            "{player} at 600 ticks: Plank {kn} monsters against Paper {pn}"
        );
        // A kind that makes up a tenth of one server's monsters at 600 ticks shows on the other
        // too, there or at one of the extra looks: a kind that comes in packs can be a tenth on
        // one server while the other has not rolled it yet, but not never.
        for (own, other, name) in [(&p, &k, "Paper"), (&k, &p, "Plank")] {
            let total = own[&key];
            for ((tick, who, kind), n) in own {
                if *tick == 600 && who == player && kind != "total" && *n * 10 >= total {
                    let there = (0..=EXTRA_LOOKS).any(|look| {
                        other.contains_key(&(600 + 200 * look, who.clone(), kind.clone()))
                    });
                    assert!(
                        there,
                        "{player}: {name} has {n} {kind} and the other server none"
                    );
                }
            }
        }
    }
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn natural_spawning_one_player() {
    let (paper, plank) = both(
        &TickSetup::default()
            .with_operators(&[ALPHA])
            .with_distances(8, 8),
        |lab| Box::pin(natural_body(lab, false)),
    );
    check_natural(&paper, &plank, &[ALPHA]);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn natural_spawning_two_players() {
    let (paper, plank) = both(&natural_setup(), |lab| Box::pin(natural_body(lab, true)));
    check_natural(&paper, &plank, &[ALPHA, "Beta"]);
    // Both players have their own cap: the sum goes past a single cap on both servers.
    for (name, lines) in [("Paper", &paper), ("Plank", &plank)] {
        let s = samples(lines);
        let sum = s[&(600, ALPHA.to_owned(), "total".to_owned())]
            + s[&(600, "Beta".to_owned(), "total".to_owned())];
        println!("{name}: {sum} monsters around two players");
        assert!(sum <= 156, "{name}: {sum} monsters");
    }
}

// =============================================================================================
// Spawner mobs and the caps
// =============================================================================================

/// Cow spawners fill the creature cap many times over (more than ten cows alive), yet natural
/// animals still spawn beside them: Paper counts only natural and chunk-generation spawns
/// toward the caps (`count-all-mobs-for-spawning` false by default).
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn spawner_mobs_do_not_fill_natural_caps() {
    let (paper, plank) = both(
        &TickSetup::default()
            .with_operators(&[ALPHA])
            .with_distances(8, 8),
        |lab| Box::pin(spawner_caps_body(lab)),
    );
    let count = |lines: &[String], prefix: &str| -> u32 {
        lines
            .iter()
            .find_map(|l| l.strip_prefix(prefix))
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or_else(|| panic!("no `{prefix}` line in {lines:?}"))
    };
    for (name, lines) in [("Paper", &paper), ("Plank", &plank)] {
        let cows = count(lines, "spawner cows ");
        let other = count(lines, "other animals ");
        println!("{name}: {cows} spawner cows, {other} natural animals");
        assert!(cows >= 11, "{name}: only {cows} spawner cows (cap is 10)");
        assert!(
            other >= 1,
            "{name}: no natural animal beside {cows} spawner cows"
        );
    }
}

async fn spawner_caps_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 6000",
        "gamerule advance_time false",
        "difficulty normal",
        "gamerule spawn_mobs true",
    ])
    .await?;
    lab.steps("settle", 5).await?;
    lab.cmd("kill @e[type=!minecraft:player]").await?;
    for x in 4..=13 {
        lab.cmd(&format!(
            "setblock {x} -60 0 minecraft:spawner{{SpawnData:{{entity:{{id:\"minecraft:cow\",\
             Silent:1b,NoAI:1b}}}},Delay:10s,MinSpawnDelay:40s,MaxSpawnDelay:40s,SpawnCount:4s,\
             SpawnRange:2s,RequiredPlayerRange:16s,MaxNearbyEntities:6s}}"
        ))
        .await?;
    }
    for _ in 0..6 {
        lab.s.run_ticks("farm", 200).await?;
    }
    lab.s.save().await?;
    let chunks = square(0, 0, 10);
    let mut cows = 0_u32;
    let mut other = 0_u32;
    for chunk in lab.s.server().entity_records(&chunks)?.values() {
        for e in plank_testkit::tick_cases::saved_entities(chunk) {
            match saved_kind(e).as_str() {
                "cow" => cows += 1,
                "pig" | "sheep" | "chicken" | "horse" | "donkey" | "mule" | "llama" | "goat"
                | "rabbit" | "fox" | "cat" => other += 1,
                _ => {}
            }
        }
    }
    lab.out.push(format!("spawner cows {cows}"));
    lab.out.push(format!("other animals {other}"));
    Ok(())
}

// =============================================================================================
// InhabitedTime
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn inhabited_time_follows_players() {
    differential("inhabited_time_follows_players", &setup(), |lab| {
        Box::pin(inhabited_body(lab))
    });
}

/// The saved `InhabitedTime` of the chunk under Alpha after 100 ticks with `spawn_mobs` off and
/// 100 with it on: the rule gates spawning, not the clock. A block change makes the chunk
/// worth saving.
async fn inhabited_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.steps("settle", 3).await?;
    let mut last = 0_i64;
    for (i, rule) in [false, true].into_iter().enumerate() {
        lab.cmd(&format!("gamerule spawn_mobs {rule}")).await?;
        for _ in 0..2 {
            lab.s.run_ticks("age", 50).await?;
        }
        lab.cmd(&format!("setblock {} -55 3 minecraft:stone", 3 + i))
            .await?;
        lab.s.save().await?;
        let chunk = ChunkPos::new(0, 0);
        let records = lab.s.server().chunk_records(&[chunk])?;
        let now = records
            .get(&chunk)
            .and_then(plank_testkit::world_scan::ChunkRecord::nbt)
            .and_then(|n| n.long("InhabitedTime"))
            .context("no InhabitedTime saved")?;
        println!("spawn_mobs {rule}: InhabitedTime {last} -> {now}");
        lab.out.push(format!(
            "spawn_mobs {rule}: gained 90..=130 ticks: {}",
            (90..=130).contains(&(now - last))
        ));
        last = now;
    }
    Ok(())
}

#[test]
fn only_the_drawn_parts_of_a_spawn_rotation_are_hidden() {
    let spawn = "add_entity <e> pig at (<mask>) data 0";
    // The head equals the drawn yaw: hidden value, compared equality.
    assert_eq!(
        drawn_yaw(&format!("{spawn} rot 90 0 head 90"), false),
        format!("{spawn} rot ~ 0 head =yaw")
    );
    // A drawn yaw of zero leaves no rotation on the line.
    assert_eq!(
        drawn_yaw(spawn, false),
        format!("{spawn} rot ~ 0 head =yaw")
    );
    // A head that differs from the yaw and a pitch still show.
    assert_eq!(
        drawn_yaw(&format!("{spawn} rot 90 0 head 0"), false),
        format!("{spawn} rot ~ 0 head 0")
    );
    assert_eq!(
        drawn_yaw(&format!("{spawn} rot 90 45 head -90"), false),
        format!("{spawn} rot ~ 45 head -90")
    );
    assert_eq!(
        drawn_yaw(&format!("{spawn} rot 90 0 head 90"), true),
        format!("{spawn} rot ~ 0 head ~")
    );
}
