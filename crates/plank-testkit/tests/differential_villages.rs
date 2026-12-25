//! M11e SD: villages against a throwaway Paper 26.3.
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal.
//!
//! * [`summons`]: the packets of a `/summon` of villagers (professions, types, levels, a baby)
//!   and a wandering trader, with NBT (values compared) and with an empty tag (shapes only).
//!   `finalizeSpawn` (only a `/summon` without a tag runs it) is not covered here, so the
//!   drawn set-ups (type by biome, trader and villager attributes) are not either.
//! * [`saved_data`]: the saved NBT of a villager and a trader summoned with every persisted
//!   field (offers, gossip, inventory, xp, restock counters), read back from `save-all`.
//! * [`poi_memories`]: beds, job sites and a bell around three villagers; after a day of
//!   brain ticks their saved memories (home, job site, meeting point, heard bell, last slept)
//!   are compared.
//! * [`poi_professions`]: workstation claims by profession (a nitwit and a farmer refuse a
//!   lectern, an unemployed villager takes it, and losing the lectern frees the place again);
//! * [`farms_outside_the_activation_range`]: farmers and scared villagers 40 to 60 blocks from
//!   the only player keep harvesting and calling iron golems.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_villages::/)'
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

use anyhow::{Result, ensure};
use plank_nbt::Compound;
use plank_testkit::tick_cases::entity_tags;
use plank_types::ChunkPos;

use crate::differential_mobs::{
    ALPHA, Lab, NOTE, Style, differential, differential_with, preamble, setup, shape_only,
};

// =============================================================================================
// Shared helpers (also used by differential_trades and differential_raids)
// =============================================================================================

/// A square of chunks around the origin, so a wandering mob stays in the saved area.
pub(crate) fn square(radius: i32) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in -radius..=radius {
        for z in -radius..=radius {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

/// The saved entities of the loaded chunks carrying `tag`, after a `save-all flush`.
pub(crate) async fn saved_with_tag(lab: &mut Lab<'_>, tag: &str) -> Result<Vec<Compound>> {
    saved_with_tag_within(lab, tag, 2).await
}

/// [`saved_with_tag`] over the chunks within `radius` of the origin chunk.
async fn saved_with_tag_within(lab: &mut Lab<'_>, tag: &str, radius: i32) -> Result<Vec<Compound>> {
    let entities = lab.s.saved_entity_list(&square(radius)).await?;
    Ok(entities
        .into_iter()
        .filter(|e| entity_tags(e).split(',').any(|t| t == tag))
        .collect())
}

/// A saved entity's field at `path`, canonical SNBT (`None` when absent).
pub(crate) fn field(entity: &Compound, path: &[&str]) -> Option<String> {
    let mut tag = entity.get(path[0])?;
    for key in &path[1..] {
        tag = tag.as_compound()?.get(key)?;
    }
    Some(plank_testkit::blocks_cases::canon(tag))
}

/// Appends a titled block of lines to the lab's output.
pub(crate) fn push(lab: &mut Lab<'_>, title: &str, lines: Vec<String>) {
    lab.out.push(format!("## {title}"));
    lab.out
        .extend(lines.into_iter().map(|line| format!("  {line}")));
}

/// One `key=value` line per `key` the entity has, prefixed by its kind.
pub(crate) fn key_lines(entity: &Compound, keys: &[&str]) -> Vec<String> {
    let kind = entity
        .string("id")
        .unwrap_or("?")
        .trim_start_matches("minecraft:");
    keys.iter()
        .filter_map(|key| field(entity, &[key]).map(|value| format!("{kind} {key}={value}")))
        .collect()
}

/// The saved keys both servers write: Paper's own keys (`Paper.*`, `Bukkit.*`, `Spigot.*`,
/// `WorldUUID*`) are left out by [`plank_testkit::tick_cases::vanilla_keys`].
pub(crate) fn comparable_keys(entity: &Compound) -> Vec<String> {
    plank_testkit::tick_cases::vanilla_keys(entity)
}

/// The entity's gossip list with its entries sorted: Paper writes the JVM identity-hash order
/// of its inner map, which changes between runs, so only the set is comparable.
pub(crate) fn gossips_field(entity: &Compound) -> Option<String> {
    let list = entity.list("Gossips")?;
    let mut entries: Vec<String> = list
        .iter()
        .map(plank_testkit::blocks_cases::canon)
        .collect();
    entries.sort();
    Some(format!("Gossips=[{}]", entries.join(", ")))
}

// =============================================================================================
// Summons
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn summons() {
    differential("villages_summons", |lab| Box::pin(summons_body(lab)));
}

async fn summons_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let nbt = "{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b,Silent:1b";
    let cases: [(&str, &str, String); 8] = [
        (
            "farmer",
            "villager",
            format!(
                "{nbt},VillagerData:{{type:\"minecraft:plains\",profession:\"minecraft:farmer\",level:1}}}}"
            ),
        ),
        (
            "librarian",
            "villager",
            format!(
                "{nbt},VillagerData:{{type:\"minecraft:desert\",profession:\"minecraft:librarian\",level:3}}}}"
            ),
        ),
        (
            "nitwit",
            "villager",
            format!(
                "{nbt},VillagerData:{{type:\"minecraft:snow\",profession:\"minecraft:nitwit\",level:1}}}}"
            ),
        ),
        (
            "unemployed",
            "villager",
            format!(
                "{nbt},VillagerData:{{type:\"minecraft:jungle\",profession:\"minecraft:none\",level:1}}}}"
            ),
        ),
        (
            "baby farmer",
            "villager",
            format!(
                "{nbt},Age:-12000,VillagerData:{{type:\"minecraft:taiga\",profession:\"minecraft:farmer\",level:2}}}}"
            ),
        ),
        (
            "weaponsmith",
            "villager",
            format!(
                "{nbt},VillagerData:{{type:\"minecraft:savanna\",profession:\"minecraft:weaponsmith\",level:5}}}}"
            ),
        ),
        (
            "trader",
            "wandering_trader",
            format!("{nbt},DespawnDelay:1234}}"),
        ),
        ("trader llammas", "wandering_trader", format!("{nbt}}}")),
    ];
    let from = lab.s.records().len();
    for (i, (label, kind, tag)) in cases.iter().enumerate() {
        let x = 3.5 + 2.5 * i as f64;
        lab.summon(label, kind, [x, -60.0, 0.5], tag).await?;
    }
    lab.steps("nbt tick", 3).await?;
    lab.window("villager nbt summons (no AI)", from, Style::QUIET, &|l| {
        Some(l.to_owned())
    });

    lab.cmd("kill @e[tag=m]").await?;
    lab.steps("clear", 22).await?;
    let from_bare = lab.s.records().len();
    let kinds = ["villager", "wandering_trader"];
    for (i, kind) in kinds.iter().enumerate() {
        let x = 3.5 + 3.0 * i as f64;
        lab.summon(&format!("{kind} bare"), kind, [x, -60.0, 3.5], "{}")
            .await?;
    }
    lab.steps("bare tick", 3).await?;
    lab.window("bare summons (shape only)", from_bare, Style::SHAPE, &|l| {
        shape_only(l)
    });
    Ok(())
}

// =============================================================================================
// Saved NBT
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn saved_data() {
    differential("villages_saved_data", |lab| Box::pin(saved_data_body(lab)));
}

async fn saved_data_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    let owner = plank_testkit::tick_cases::owner_snbt(ALPHA);
    let rich = format!(
        "{{Tags:[\"m\"],Rotation:[90f,0f],PersistenceRequired:1b,NoAI:1b,Silent:1b,\
         VillagerData:{{type:\"minecraft:taiga\",profession:\"minecraft:weaponsmith\",level:4}},\
         VillagerDataFinalized:1b,FoodLevel:7b,Xp:42,LastRestock:1234L,LastGossipDecay:5678L,\
         RestocksToday:2,\
         Inventory:[{{id:\"minecraft:wheat\",count:3}},{{id:\"minecraft:emerald\",count:5}}],\
         Gossips:[{{Target:{owner},Type:\"major_positive\",Value:20}},\
         {{Target:{owner},Type:\"trading\",Value:7}},\
         {{Target:{owner},Type:\"minor_positive\",Value:25}},\
         {{Target:{owner},Type:\"minor_negative\",Value:25}},\
         {{Target:{owner},Type:\"major_negative\",Value:25}}],\
         Offers:{{Recipes:[{{buy:{{id:\"minecraft:emerald\",count:2}},\
         sell:{{id:\"minecraft:iron_axe\",count:1}},maxUses:7,xp:3,priceMultiplier:0.05f,\
         demand:2,specialPrice:-1}},{{buy:{{id:\"minecraft:wheat\",count:20}},\
         sell:{{id:\"minecraft:bread\",count:6}}}}]}}}}"
    );
    let trader = "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,DespawnDelay:1234,\
                  wander_target:[I;3,-60,4],Offers:{Recipes:[{buy:{id:\"minecraft:emerald\",\
                  count:1},sell:{id:\"minecraft:oak_sapling\",count:2},maxUses:3,xp:1}]}}";
    lab.summon("rich", "villager", [2.5, -60.0, 0.5], &rich)
        .await?;
    lab.summon("trader", "wandering_trader", [6.5, -60.0, 0.5], trader)
        .await?;
    lab.summon(
        "plain",
        "villager",
        [10.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.steps("settle", 3).await?;
    let saved = saved_with_tag(lab, "m").await?;
    ensure!(
        saved.len() == 3,
        "{} entities saved, expected 3",
        saved.len()
    );
    let mut lines = Vec::new();
    for entity in &saved {
        let kind = entity.string("id").unwrap_or("?");
        lines.extend(key_lines(
            entity,
            &[
                "VillagerData",
                "VillagerDataFinalized",
                "FoodLevel",
                "Xp",
                "LastRestock",
                "RestocksToday",
                "Inventory",
                "Offers",
                "DespawnDelay",
                "wander_target",
            ],
        ));
        if let Some(gossips) = gossips_field(entity) {
            lines.push(format!("{kind} {gossips}"));
        }
        // The gossip decay clock is the game time (the two servers' clocks differ by their
        // startup ticks): only its presence is compared.
        if field(entity, &["LastGossipDecay"]).is_some() {
            lines.push(format!("{kind} LastGossipDecay=present"));
        }
        lines.push(format!("{kind} keys={:?}", comparable_keys(entity)));
        lines.push(format!(
            "{kind} brain_keys={:?}",
            entity
                .compound("Brain")
                .and_then(|brain| brain.compound("memories"))
                .map_or_default(|memories| {
                    let mut keys: Vec<&str> = memories.iter().map(|(key, _)| key).collect();
                    keys.sort_unstable();
                    keys
                })
        ));
    }
    lines.sort();
    push(lab, "saved villagers", lines);
    Ok(())
}

// =============================================================================================
// POI, brain memories, bell and sleep
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn poi_memories() {
    differential("villages_poi_memories", |lab| {
        Box::pin(poi_memories_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn poi_professions() {
    differential("villages_poi_professions", |lab| {
        Box::pin(poi_professions_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn poi_professions_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "villages_poi_professions_26_4", |lab| {
        Box::pin(poi_professions_body(lab))
    });
}

/// A villager that walks for the whole profession scene can get far from its lectern, but it
/// stops where entities stop ticking: at the simulation distance (4 chunks) around the player
/// at the origin. Two chunks more than that are read.
const WALK_RADIUS: i32 = 6;

/// The profession data and the job-site memories of the villager carrying `tag`, one line
/// each, in a fixed order.
async fn poi_profession_lines(lab: &mut Lab<'_>, tag: &str) -> Result<Vec<String>> {
    let saved = saved_with_tag_within(lab, tag, WALK_RADIUS).await?;
    anyhow::ensure!(
        saved.len() == 1,
        "tag {tag}: {} villagers saved",
        saved.len()
    );
    let entity = &saved[0];
    let mut lines = vec![format!(
        "{tag} data={}",
        field(entity, &["VillagerData"]).unwrap_or_default()
    )];
    let memories = entity
        .compound("Brain")
        .and_then(|brain| brain.compound("memories"));
    for key in ["minecraft:job_site", "minecraft:potential_job_site"] {
        let value = memories
            .and_then(|memories| memories.get(key))
            .map_or_else(|| "absent".to_owned(), plank_testkit::blocks_cases::canon);
        lines.push(format!("{tag} {key}={value}"));
    }
    Ok(lines)
}

/// Runs ticks in chunks of twenty until `tag`'s `memory` is present (or absent when
/// `present` is false), so the compared stages do not depend on the scan jitter.
async fn until_poi_memory(lab: &mut Lab<'_>, tag: &str, memory: &str, present: bool) -> Result<()> {
    for _ in 0..60 {
        let answers = lab
            .s
            .commands(&[&format!(
                "data get entity @e[tag={tag},limit=1] Brain.memories.\"{memory}\""
            )])
            .await?;
        if answers[0].contains("[I; ") == present {
            return Ok(());
        }
        lab.s.run_ticks("waiting for a job site", 20).await?;
    }
    anyhow::bail!(
        "tag {tag}: {memory} never became {}",
        if present { "present" } else { "absent" }
    )
}

/// Workstation claims by profession (`VillagerProfession.acquirableJobSite`): a nitwit
/// beside a lectern takes nothing, a farmer does not take a lectern, an unemployed villager
/// takes it (and becomes a librarian), and a librarian that loses its lectern forgets it and
/// takes the replacement at the same place.
async fn poi_professions_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "time set 1000",
        "setblock -24 -60 6 minecraft:lectern",
        "setblock 0 -60 6 minecraft:lectern",
        "setblock 24 -60 6 minecraft:lectern",
    ])
    .await?;
    // The farmer is level 2: a level-1 villager with no job site and no XP is fired to
    // `none` at once (`ResetProfession`) and would then take a lectern as an unemployed
    // villager, which is not the refusal under test.
    for (tag, profession, level, x) in [
        ("nit", "minecraft:nitwit", 1, -24.5),
        ("far", "minecraft:farmer", 2, 0.5),
        ("uno", "minecraft:none", 1, 24.5),
    ] {
        // `uno` starts on the ground: a scan by a villager still falling finds no path, each
        // lectern then gets its own drawn retry time and a far one can be claimed first.
        let grounded = if tag == "uno" {
            "OnGround:1b,Motion:[0.0d,-0.0784d,0.0d],"
        } else {
            ""
        };
        lab.summon(
            tag,
            "villager",
            [x, -60.0, 3.5],
            &format!(
                "{{{grounded}Tags:[\"{tag}\"],PersistenceRequired:1b,Silent:1b,VillagerData:{{type:\"minecraft:plains\",profession:\"{profession}\",level:{level}}},VillagerDataFinalized:1b}}"
            ),
        )
        .await?;
    }
    lab.steps("settle", 5).await?;
    until_poi_memory(lab, "uno", "minecraft:job_site", true).await?;
    // Time for the nitwit and the farmer to have scanned (and refused) their lecterns.
    lab.s.run_ticks("refusals", 100).await?;

    let mut lines = Vec::new();
    for tag in ["nit", "far", "uno"] {
        lines.extend(poi_profession_lines(lab, tag).await?);
    }
    push(lab, "first claims", lines);

    // The librarian loses its lectern: within reach, the held site is forgotten, and the
    // level-1 villager with no job loses the profession again. Every lectern goes, so the
    // unemployed villager has nothing else to acquire before its own is replaced; the stage
    // is sampled right after the loss.
    lab.cmds(&[
        "setblock 24 -60 6 minecraft:air",
        "setblock 0 -60 6 minecraft:air",
        "setblock -24 -60 6 minecraft:air",
    ])
    .await?;
    until_poi_memory(lab, "uno", "minecraft:job_site", false).await?;
    let mut lines = Vec::new();
    for tag in ["nit", "far", "uno"] {
        lines.extend(poi_profession_lines(lab, tag).await?);
    }
    push(lab, "lectern broken", lines);

    // The replacement at the same place is free again: stand the villager beside it (its
    // walk is random) and it takes it again.
    lab.cmd("tp @e[tag=uno] 24.5 -60 3.5").await?;
    lab.cmd("setblock 24 -60 6 minecraft:lectern").await?;
    until_poi_memory(lab, "uno", "minecraft:job_site", true).await?;
    lab.s.run_ticks("retaken", 40).await?;
    let mut lines = Vec::new();
    for tag in ["nit", "far", "uno"] {
        lines.extend(poi_profession_lines(lab, tag).await?);
    }
    push(lab, "lectern replaced", lines);
    Ok(())
}

// =============================================================================================
// Villages outside the activation range
// =============================================================================================

/// The centres `(x, z)` of the eight farms: all 39 blocks or more from the player.
const FARMS: [(i32, i32); 8] = [
    (42, -24),
    (42, -8),
    (42, 8),
    (42, 24),
    (-42, -24),
    (-42, -8),
    (-42, 8),
    (-42, 24),
];
/// The x centres of the two villager pens with a zombie, at z 42.
const SCARES: [i32; 2] = [-22, 22];
/// The top of a farm's glass wall. A farmer can climb its composter, a block high, in the
/// corner of the pen: from there a wall two blocks high is one jump, and a farmer that got over
/// it harvests nothing more. Measured with such walls: a third of the farms ended with at most
/// two crops harvested, on the official server as on Plank (41 and 43 of 120), and in forty
/// runs on Plank every one of those 110 farms had its farmer outside at the end. One run lost
/// all eight farms like this. With a third block no farmer gets out.
const FARM_WALL_TOP: i32 = -58;
/// The top of a villager pen's glass wall.
const SCARE_WALL_TOP: i32 = -59;
/// The ticks the farmers work and the villagers are frightened.
const WORK_TICKS: u32 = 4800;
/// The crops the farms must have harvested together by then. Both limits come from the
/// official server's own spread: with the walls of [`FARM_WALL_TOP`] it harvested 112, 119 and
/// 108 crops and all eight farmers held their job site in each of three runs. The limit is
/// about half of that.
const LEAST_HARVEST: u32 = 60;
/// The farmers that must still hold their job site by then.
const LEAST_HOLDING: u32 = 6;

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn farms_outside_the_activation_range() {
    differential("villages_outside_the_activation_range", |lab| {
        Box::pin(outside_body(lab))
    });
}

/// A glass pen up to the layer `top` around the 5 × 5 columns centred on `(x, z)`.
fn pen(x: i32, z: i32, top: i32) -> [String; 2] {
    [
        format!(
            "fill {} -60 {} {} {top} {} minecraft:glass",
            x - 3,
            z - 3,
            x + 3,
            z + 3
        ),
        format!(
            "fill {} -60 {} {} {top} {} minecraft:air",
            x - 2,
            z - 2,
            x + 2,
            z + 2
        ),
    ]
}

/// The number a `fill` or `execute if entity` answer reports (0 when it reports none).
fn answered_count(answer: &str) -> u32 {
    answer
        .split(|c: char| !c.is_ascii_digit())
        .find_map(|word| word.parse().ok())
        .unwrap_or(0)
}

async fn outside_body(lab: &mut Lab<'_>) -> Result<()> {
    // Many walking villagers: their moves must not keep a settle going.
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    // Work hours for the whole scenario.
    lab.cmd("time set 2000").await?;
    for (x, z) in FARMS {
        for command in pen(x, z, FARM_WALL_TOP) {
            lab.cmd(&command).await?;
        }
        lab.cmd(&format!(
            "fill {} -61 {} {} -61 {} minecraft:farmland",
            x - 2,
            z - 2,
            x + 2,
            z + 2
        ))
        .await?;
        lab.cmd(&format!(
            "setblock {} -60 {} minecraft:composter",
            x - 2,
            z - 2
        ))
        .await?;
    }
    for x in SCARES {
        for command in pen(x, 42, SCARE_WALL_TOP) {
            lab.cmd(&command).await?;
        }
    }
    let answer = lab.cmd("time query gametime").await?;
    let slept = plank_testkit::tick_cases::parse_game_time(&answer)?;
    let common = "PersistenceRequired:1b,Silent:1b,VillagerDataFinalized:1b";
    for (i, (x, z)) in FARMS.into_iter().enumerate() {
        lab.cmd(&format!(
            "summon minecraft:villager {x}.5 -60 {z}.5 {{Tags:[\"farm{i}\"],{common},VillagerData:{{type:\"minecraft:plains\",profession:\"minecraft:farmer\",level:2}}}}"
        ))
        .await?;
    }
    for x in SCARES {
        for dx in -1..=1 {
            lab.cmd(&format!(
                "summon minecraft:villager {}.5 -60 41.5 {{{common},VillagerData:{{type:\"minecraft:plains\",profession:\"minecraft:nitwit\",level:1}},Brain:{{memories:{{\"minecraft:last_slept\":{{value:{slept}L}}}}}}}}",
                x + dx
            ))
            .await?;
        }
    }
    // Past the 200 ticks in which a new entity is always active.
    lab.s.run_ticks("past the first ticks", 240).await?;
    for (x, z) in FARMS {
        lab.cmd(&format!(
            "fill {} -60 {} {} -60 {} minecraft:wheat[age=7] replace minecraft:air",
            x - 2,
            z - 2,
            x + 2,
            z + 2
        ))
        .await?;
    }
    for x in SCARES {
        lab.cmd(&format!(
            "summon minecraft:zombie {x}.5 -60 44.5 {{NoAI:1b,PersistenceRequired:1b,Silent:1b,equipment:{{head:{{id:\"minecraft:iron_helmet\"}}}}}}"
        ))
        .await?;
    }
    lab.s.run_ticks("work and fright", WORK_TICKS).await?;

    let mut lines = Vec::new();
    let mut total = 0;
    let mut holding = 0;
    for (i, (x, z)) in FARMS.into_iter().enumerate() {
        let job_site = lab
            .cmd(&format!(
                "data get entity @e[tag=farm{i},limit=1] Brain.memories.\"minecraft:job_site\""
            ))
            .await?;
        holding += u32::from(job_site.contains("[I; "));
        let ripe = lab
            .cmd(&format!(
                "fill {} -60 {} {} -60 {} minecraft:air replace minecraft:wheat[age=7]",
                x - 2,
                z - 2,
                x + 2,
                z + 2
            ))
            .await?;
        let harvested = 24_u32.saturating_sub(answered_count(&ripe));
        total += harvested;
        // Where the farmer ended up, for the reader of a red run.
        let position = lab
            .cmd(&format!("data get entity @e[tag=farm{i},limit=1] Pos"))
            .await?;
        lab.out.push(format!(
            "{NOTE}farm {i}: {harvested} of 24 crops harvested, farmer at {}",
            position.split("data: ").last().unwrap_or("?")
        ));
    }
    lab.out.push(format!(
        "{NOTE}{total} crops harvested, {holding} farmers hold their job site"
    ));
    lines.push(format!(
        "at least {LEAST_HARVEST} crops harvested on the farms: {}",
        total >= LEAST_HARVEST
    ));
    lines.push(format!(
        "at least {LEAST_HOLDING} farmers hold their job site: {}",
        holding >= LEAST_HOLDING
    ));
    let golems = lab
        .cmd("execute if entity @e[type=minecraft:iron_golem]")
        .await?;
    let golems = if golems.contains("passed") {
        answered_count(&golems)
    } else {
        0
    };
    lab.out.push(format!("{NOTE}iron golems: {golems}"));
    lines.push(format!("an iron golem was called: {}", golems > 0));
    push(lab, "outside the activation range", lines);
    Ok(())
}

/// The effect ids of a saved entity's `active_effects`, in stored order.
pub(crate) fn active_effect_ids(entity: &Compound) -> Vec<String> {
    entity.list("active_effects").map_or_else(Vec::new, |list| {
        list.iter()
            .filter_map(plank_nbt::Tag::as_compound)
            .filter_map(|effect| effect.string("id").map(str::to_owned))
            .collect()
    })
}

async fn poi_memories_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // A village: a bell, two beds (head blocks) and two job sites.
    lab.cmds(&[
        "time set 1000",
        "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
        "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 7 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 7 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 2 -60 4 minecraft:composter",
        "setblock -2 -60 4 minecraft:lectern",
    ])
    .await?;
    for (label, at) in [
        ("a", [3.5, -60.0, 2.5]),
        ("b", [5.5, -60.0, 2.5]),
        ("c", [8.5, -60.0, 2.5]),
    ] {
        lab.summon(
            label,
            "villager",
            at,
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
        )
        .await?;
    }
    lab.steps("settle", 5).await?;
    lab.s.run_ticks("day", 200).await?;
    // Ringing the bell: a proper hit on the south face of the north-facing floor bell.
    lab.s
        .use_on_step_handled("ring", ALPHA, plank_types::BlockPos::new(0, -60, 3), 3)
        .await?;
    lab.s.run_ticks("resonance", 80).await?;
    lab.cmd("time set 18000").await?;
    // The villagers' decision to sleep comes from their random AI: let it happen before the
    // stages are sampled, or a sleep lands in a different stage on each server.
    until_slept(lab).await?;

    let mut lines = Vec::new();
    for (stage, ticks) in [("t50", 50), ("t150", 100), ("t400", 250)] {
        lab.s.run_ticks(stage, ticks).await?;
        dump_memories(lab, stage, &mut lines).await?;
    }
    lines.sort();
    push(lab, "villager memories", lines);
    Ok(())
}

/// Runs ticks until a tagged villager has slept (`last_slept` in its brain memories): the
/// decision comes from the random AI, so a fixed length samples a different state per server.
async fn until_slept(lab: &mut Lab<'_>) -> Result<()> {
    for _ in 0..40 {
        let saved = saved_with_tag(lab, "m").await?;
        let slept = saved.iter().any(|entity| {
            entity
                .compound("Brain")
                .and_then(|brain| brain.compound("memories"))
                .is_some_and(|memories| memories.get("minecraft:last_slept").is_some())
        });
        if slept {
            return Ok(());
        }
        lab.s.run_ticks("waiting to sleep", 20).await?;
    }
    anyhow::bail!(
        "no tagged villager slept within 800 ticks: the brain memories would be compared before any sleep"
    )
}

/// Appends every saved memory of every tagged villager, prefixed by `stage`.
async fn dump_memories(lab: &mut Lab<'_>, stage: &str, lines: &mut Vec<String>) -> Result<()> {
    let saved = saved_with_tag(lab, "m").await?;
    for entity in &saved {
        let data = field(entity, &["VillagerData"]).unwrap_or_default();
        lines.push(format!("{stage} data={data}"));
        if let Some(memories) = entity
            .compound("Brain")
            .and_then(|brain| brain.compound("memories"))
        {
            for (key, value) in memories.iter() {
                // A game time is not part of the behaviour compared here.
                let timed = key.ends_with("_time")
                    || matches!(
                        key,
                        "minecraft:last_slept"
                            | "minecraft:last_woken"
                            | "minecraft:last_worked_at_poi"
                    );
                let value = if timed {
                    "present".to_owned()
                } else {
                    plank_testkit::blocks_cases::canon(value)
                };
                lines.push(format!("{stage} {key}={value}"));
            }
        }
    }
    Ok(())
}

/// The first int array of a command answer (`pos: [I; x, y, z]`).
fn int_array(text: &str) -> Option<[i32; 3]> {
    let start = text.find("[I; ")?;
    let nums = &text[start + 4..];
    let end = nums.find(']')?;
    let parts: Vec<i32> = nums[..end]
        .split(',')
        .filter_map(|p| p.trim().parse().ok())
        .collect();
    (parts.len() == 3).then(|| [parts[0], parts[1], parts[2]])
}

// =============================================================================================
// Sleeping and the outfit
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sleep_and_outfit() {
    differential("villages_sleep_and_outfit", |lab| {
        Box::pin(sleep_and_outfit_body(lab))
    });
}

/// An unemployed villager beside a lectern and a bed: it takes the job in the day (the
/// `VILLAGER_DATA` update) and lies down at night (the pose, the sleeping position and the
/// bed's occupied state). The morning runs until both claims exist and the villager is stood
/// beside its bed, so the evening's sleep does not depend on the random walk home. The
/// metadata updates of the whole run are compared as a set, then the saved sleeping position
/// and the lying height.
async fn sleep_and_outfit_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "time set 1000",
        "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 2 -60 3 minecraft:lectern",
    ])
    .await?;
    let from = lab.s.records().len();
    lab.summon(
        "v",
        "villager",
        [3.5, -60.0, 2.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
    )
    .await?;
    lab.steps("settle", 5).await?;
    // The bed and the job site are claimed after the villager's random AI decides to scan
    // for them (every twenty ticks, with a jitter and a retry back-off after a failed path):
    // run in short chunks until both are claimed, so the evening starts with the villager
    // owning what it is about to use instead of depending on a fixed morning length.
    let mut bed = None;
    let mut employed = false;
    for _ in 0..40 {
        let answers = lab
            .s
            .commands(&[
                "data get entity @e[tag=m,limit=1] Brain.memories.\"minecraft:home\"",
                "data get entity @e[tag=m,limit=1] Brain.memories.\"minecraft:job_site\"",
            ])
            .await?;
        bed = int_array(&answers[0]);
        employed = answers[1].contains("[I; ");
        if bed.is_some() && employed {
            break;
        }
        lab.s.run_ticks("morning", 20).await?;
    }
    let Some(bed) = bed else {
        anyhow::bail!("the villager never claimed a bed in the morning");
    };
    anyhow::ensure!(
        employed,
        "the villager never took the lectern as its job site"
    );
    // The walk home is random too (a stroll can leave the villager far from its bed): stand
    // it beside the claimed bed, still within the reach `SleepInBed` asks, so the sleep rows
    // exist without depending on that walk.
    lab.cmd(&format!(
        "tp @e[tag=m,limit=1] {}.5 {} {}.5",
        bed[0] - 1,
        bed[1],
        bed[2]
    ))
    .await?;
    lab.cmd("time set 13000").await?;
    // Whether the villager lies down quickly depends on its random AI choices: run in short
    // chunks until it lies down (the sleeping pose in its metadata), so both servers are
    // compared with the sleep having happened.
    let mut slept = false;
    for _ in 0..60 {
        lab.s.run_ticks("evening", 20).await?;
        slept = (from..lab.s.records().len()).any(|index| {
            lab.record_lines(index, Style::QUIET)
                .iter()
                .any(|l| l.starts_with("entity_data") && l.contains("pose 2"))
        });
        if slept {
            break;
        }
    }
    anyhow::ensure!(
        slept,
        "the villager never lay down within 1200 evening ticks: the pose and bed rows would be compared without a sleep"
    );
    // Let the lying height settle: it is still easing when the villager just lay down.
    lab.s.run_ticks("settle in bed", 100).await?;
    lab.window("metadata of the run", from, Style::QUIET, &|l| {
        l.starts_with("entity_data").then(|| l.to_owned())
    });

    let saved = saved_with_tag(lab, "m").await?;
    let mut lines = Vec::new();
    for entity in &saved {
        lines.push(format!(
            "data={}",
            field(entity, &["VillagerData"]).unwrap_or_default()
        ));
        lines.push(format!(
            "sleeping_pos={}",
            field(entity, &["sleeping_pos"]).unwrap_or_default()
        ));
        let y = entity
            .list("Pos")
            .and_then(|pos| pos.get(1))
            .and_then(plank_nbt::Tag::to_double)
            .unwrap_or(f64::NAN);
        lines.push(format!("pos.y={y:.3}"));
    }
    push(lab, "saved villager", lines);
    Ok(())
}
