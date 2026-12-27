//! What a dying creature leaves behind, beyond its random drops: its lead, its worn chest,
//! everything a player can put on it or into its hands, and its experience.
//!
//! Each scene runs on Paper and on an in-process Plank, in both versions. The things a
//! creature was given are counted as item entities where it died; the orbs' values are
//! summed (1 to 3, a mob's random reward, is compared as one class). The loot tables'
//! drops are not looked at. The first scene also lets the wither effect kill: what that
//! leaves, its sounds and messages, and where poison stops.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_death_loot::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used)]
// A linear script and a table.
#![allow(clippy::too_many_lines)]

use std::fmt::Write as _;

use anyhow::{Context as _, Result, ensure};
use plank_testkit::comparison_rules::sound_shape;
use plank_types::offline_uuid;

use crate::differential_mobs::{ALPHA, Lab, Style, differential_with, preamble, setup, uuid_ints};

/// The living types that are not killed here, and why.
const SKIPPED: [(&str, &str); 3] = [
    ("ender_dragon", "dies over its own long animation"),
    ("mannequin", "Plank's /summon refuses it"),
    ("player", "cannot be summoned"),
];

/// Every other living type with what a player can put on it: the worn slots. A new type
/// fails the scene until it is listed here or in [`SKIPPED`].
const TYPES: &[(&str, &[(&str, &str)])] = &[
    ("allay", &[]),
    ("armadillo", &[]),
    ("armor_stand", &[("head", "iron_helmet")]),
    ("axolotl", &[]),
    ("bat", &[]),
    ("bee", &[]),
    ("blaze", &[]),
    ("bogged", &[]),
    ("breeze", &[]),
    ("camel", &[("saddle", "saddle")]),
    ("camel_husk", &[("saddle", "saddle")]),
    ("cat", &[]),
    ("cave_spider", &[]),
    ("chicken", &[]),
    ("cod", &[]),
    ("copper_golem", &[]),
    ("cow", &[]),
    ("creaking", &[]),
    ("creeper", &[]),
    ("dolphin", &[]),
    ("donkey", &[("saddle", "saddle")]),
    ("drowned", &[]),
    ("elder_guardian", &[]),
    ("enderman", &[]),
    ("endermite", &[]),
    ("evoker", &[]),
    ("fox", &[]),
    ("frog", &[]),
    ("frostbite", &[]),
    ("ghast", &[]),
    ("giant", &[]),
    ("glow_squid", &[]),
    ("goat", &[]),
    ("guardian", &[]),
    ("happy_ghast", &[("body", "white_harness")]),
    ("hoglin", &[]),
    (
        "horse",
        &[("saddle", "saddle"), ("body", "diamond_horse_armor")],
    ),
    ("husk", &[]),
    ("illusioner", &[]),
    ("iron_golem", &[]),
    ("llama", &[("body", "white_carpet")]),
    ("magma_cube", &[]),
    ("mooshroom", &[]),
    ("mule", &[("saddle", "saddle")]),
    (
        "nautilus",
        &[("saddle", "saddle"), ("body", "diamond_nautilus_armor")],
    ),
    ("ocelot", &[]),
    ("panda", &[]),
    ("parched", &[]),
    ("parrot", &[]),
    ("phantom", &[]),
    ("pig", &[("saddle", "saddle")]),
    ("piglin", &[]),
    ("piglin_brute", &[]),
    ("pillager", &[]),
    ("polar_bear", &[]),
    ("pufferfish", &[]),
    ("rabbit", &[]),
    ("ravager", &[]),
    ("salmon", &[]),
    ("sheep", &[]),
    ("shulker", &[]),
    ("silverfish", &[]),
    ("skeleton", &[]),
    ("skeleton_horse", &[("saddle", "saddle")]),
    ("slime", &[]),
    ("sniffer", &[]),
    ("snow_golem", &[]),
    ("spider", &[]),
    ("squid", &[]),
    ("stray", &[]),
    ("strider", &[("saddle", "saddle")]),
    ("sulfur_cube", &[]),
    ("tadpole", &[]),
    ("trader_llama", &[("body", "white_carpet")]),
    ("tropical_fish", &[]),
    ("turtle", &[]),
    ("vex", &[]),
    ("villager", &[]),
    ("vindicator", &[]),
    ("wandering_trader", &[]),
    ("warden", &[]),
    ("witch", &[]),
    ("wither", &[]),
    ("wither_skeleton", &[]),
    ("wolf", &[("body", "wolf_armor")]),
    ("zoglin", &[]),
    ("zombie", &[]),
    (
        "zombie_horse",
        &[("saddle", "saddle"), ("body", "diamond_horse_armor")],
    ),
    (
        "zombie_nautilus",
        &[("saddle", "saddle"), ("body", "diamond_nautilus_armor")],
    ),
    ("zombie_villager", &[]),
    ("zombified_piglin", &[]),
];

/// The types that wear a chest.
const CHESTED: [&str; 4] = ["donkey", "mule", "llama", "trader_llama"];

/// The types that only the newer release has.
const NEWER: [&str; 1] = ["frostbite"];

/// The creatures killed side by side, in rows of [`ROW`], and the blocks between two.
const BATCH: usize = 16;
const ROW: usize = 8;
const SPACING: i32 = 8;

/// Where the creature of place `spot` stands (block coordinates), away from Alpha.
fn place(spot: usize) -> (i32, i32) {
    let row = i32::try_from(spot / ROW).expect("a small index");
    let column = i32::try_from(spot % ROW).expect("a small index");
    (16 + row * SPACING, column * SPACING - 28)
}

/// The selector arguments of what lies within reach of place `spot`.
fn near(spot: usize) -> String {
    let (x, z) = place(spot);
    format!("x={x}.5,y=-60,z={z}.5,distance=..3.5")
}

/// Runs the commands in one tick and returns their answers.
async fn batch(lab: &mut Lab<'_>, commands: &[String]) -> Result<Vec<String>> {
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    lab.s.commands(&commands).await
}

/// The preparation shared by the scenes.
async fn prepare(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "gamerule spawn_mobs false",
        "gamerule mob_griefing false",
        "gamemode survival Alpha",
        "effect give Alpha minecraft:resistance infinite 4 true",
        "scoreboard objectives add xp dummy",
        "scoreboard objectives add orbs dummy",
    ])
    .await?;
    lab.steps("prepare", 5).await
}

/// The commands that sum the experience lying at place `spot`, the last one answering it.
fn experience_commands(spot: usize) -> Vec<String> {
    experience_at(&near(spot))
}

/// [`experience_commands`] for the reach the selector arguments `at` give.
fn experience_at(at: &str) -> Vec<String> {
    let orbs = format!("@e[type=experience_orb,{at}]");
    vec![
        format!("execute as {orbs} store result score @s xp run data get entity @s Value"),
        format!("execute as {orbs} store result score @s orbs run data get entity @s Count"),
        format!("execute as {orbs} run scoreboard players operation @s xp *= @s orbs"),
        "scoreboard players set #sum xp 0".to_owned(),
        format!("execute as {orbs} run scoreboard players operation #sum xp += @s xp"),
        "scoreboard players get #sum xp".to_owned(),
    ]
}

/// The experience of those answers, the random 1 to 3 as one class.
fn experience(answers: &[String]) -> Result<String> {
    let last = answers.last().context("no answer")?;
    let sum: i32 = last
        .split_whitespace()
        .skip_while(|word| *word != "has")
        .nth(1)
        .and_then(|word| word.parse().ok())
        .with_context(|| format!("no score in {last:?}"))?;
    Ok(match sum {
        1..=3 => "1-3".to_owned(),
        _ => sum.to_string(),
    })
}

/// Two commands for each item: whether any of it lies at place `spot`, and whether a single
/// one does.
fn item_commands(spot: usize, names: &[&str]) -> Vec<String> {
    let at = near(spot);
    let mut commands = Vec::new();
    for name in names {
        for count in ["", ",count:1"] {
            commands.push(format!(
                "execute if entity @e[type=item,{at},nbt={{Item:{{id:\"minecraft:{name}\"{count}}}}}]"
            ));
        }
    }
    commands
}

/// `name=1` for one single item, `name=0` for none, else `name=many`.
fn items(names: &[&str], answers: &[String]) -> String {
    let mut seen = Vec::new();
    for (name, pair) in names.iter().zip(answers.chunks(2)) {
        let any = pair[0].contains("passed");
        let one = pair[1].contains("passed")
            && pair[0]
                .trim_end()
                .to_ascii_lowercase()
                .ends_with("count: 1");
        let count = match (any, one) {
            (false, _) => "0",
            (true, true) => "1",
            (true, false) => "many",
        };
        seen.push(format!("{name}={count}"));
    }
    seen.join(" ")
}

/// Whether the command says its test passed.
async fn passes(lab: &mut Lab<'_>, command: &str) -> Result<bool> {
    Ok(lab.s.commands(&[command]).await?[0].contains("passed"))
}

/// Removes everything but Alpha.
async fn sweep(lab: &mut Lab<'_>) -> Result<()> {
    // Twice: the first kill makes the mobs drop, the second takes the drops.
    lab.cmd("kill @e[type=!player]").await?;
    lab.steps("sweep", 25).await?;
    lab.cmd("kill @e[type=!player]").await?;
    lab.steps("swept", 2).await
}

/// One creature to summon and kill.
struct Victim {
    /// The type, without its namespace.
    kind: &'static str,
    /// What the line of the result calls the case.
    state: &'static str,
    /// The entity tag of the summon.
    nbt: String,
    /// Whether a lead is tied to a fence beside it.
    leashed: bool,
    /// The items to count where it died.
    count: Vec<&'static str>,
}

/// The three states of a type.
fn states(kind: &'static str, worn: &'static [(&str, &str)], spot: usize) -> Victim {
    let state = ["plain", "geared", "holding"][spot % 3];
    victim(kind, worn, state)
}

/// The creature of type `kind` in `state`.
fn victim(kind: &'static str, worn: &'static [(&str, &str)], state: &'static str) -> Victim {
    let mut tags = vec![
        "PersistenceRequired:1b".to_owned(),
        "Silent:1b".to_owned(),
        "NoAI:1b".to_owned(),
    ];
    let mut slots: Vec<(&str, &str)> = Vec::new();
    let mut count = vec!["lead"];
    let mut leashed = false;
    let chested = CHESTED.contains(&kind);
    match state {
        "geared" => {
            slots.extend_from_slice(worn);
            count.extend(worn.iter().map(|&(_, item)| item));
            tags.push("CustomName:\"Named\"".to_owned());
            leashed = kind != "armor_stand";
            if chested {
                tags.push("ChestedHorse:1b,Tame:1b".to_owned());
                count.push("chest");
            }
        }
        "holding" => {
            slots.push(("mainhand", "netherite_hoe"));
            slots.push(("offhand", "recovery_compass"));
            count.extend(["netherite_hoe", "recovery_compass"]);
        }
        _ => {
            if chested {
                count.push("chest");
            }
        }
    }
    if !slots.is_empty() {
        let equipment: Vec<String> = slots
            .iter()
            .map(|(slot, item)| format!("{slot}:{{id:\"minecraft:{item}\",count:1}}"))
            .collect();
        let chances: Vec<String> = slots
            .iter()
            .map(|(slot, _)| format!("{slot}:2.0f"))
            .collect();
        tags.push(format!("equipment:{{{}}}", equipment.join(",")));
        tags.push(format!("drop_chances:{{{}}}", chances.join(",")));
    }
    Victim {
        kind,
        state,
        nbt: tags.join(","),
        leashed,
        count,
    }
}

/// Summons the victims side by side, has Alpha kill them and writes one line for each. The
/// number of them that left what they held and that left experience.
async fn kill(lab: &mut Lab<'_>, victims: &[Victim]) -> Result<(usize, usize)> {
    let mut summons = Vec::new();
    for (spot, victim) in victims.iter().enumerate() {
        let (x, z) = place(spot);
        let mut nbt = format!("Tags:[\"v\",\"s{spot}\"],{}", victim.nbt);
        if victim.leashed {
            let fence = x + 2;
            summons.push(format!("setblock {fence} -60 {z} minecraft:oak_fence"));
            let _ = write!(nbt, ",leash:[I;{fence},-60,{z}]");
        }
        summons.push(format!(
            "summon minecraft:{} {x}.5 -60 {z}.5 {{{nbt}}}",
            victim.kind
        ));
    }
    let answers = batch(lab, &summons).await?;
    for (command, answer) in summons.iter().zip(&answers) {
        ensure!(
            !command.starts_with("summon") || answer.contains("Summoned"),
            "{command}: {answer}"
        );
    }
    lab.steps("summoned", 5).await?;

    let mut checks = Vec::new();
    let mut hits = Vec::new();
    for (spot, victim) in victims.iter().enumerate() {
        checks.push(format!("execute if entity @e[tag=s{spot}]"));
        if victim.leashed {
            checks.push(format!(
                "execute if data entity @e[tag=s{spot},limit=1] leash"
            ));
        }
        // An armour stand breaks at its second hit; a wolf's armour takes a player's hits.
        let damage = if victim.kind == "armor_stand" {
            "minecraft:player_attack"
        } else {
            "minecraft:generic_kill"
        };
        let hit = format!("damage @e[tag=s{spot},limit=1] 10000 {damage} by Alpha");
        if victim.kind == "armor_stand" {
            hits.push(hit.clone());
        }
        hits.push(hit);
    }
    let answers = batch(lab, &checks).await?;
    for (command, answer) in checks.iter().zip(&answers) {
        ensure!(answer.contains("passed"), "{command}: {answer}");
    }
    batch(lab, &hits).await?;
    // The drops are there at once, a lead a tick later; the orbs have not gone far yet.
    lab.steps("hit", 3).await?;

    let mut queries = Vec::new();
    for (spot, victim) in victims.iter().enumerate() {
        queries.extend(item_commands(spot, &victim.count));
        queries.extend(experience_commands(spot));
    }
    let answers = batch(lab, &queries).await?;
    let mut rest = answers.as_slice();
    let (mut held, mut rewarded) = (0, 0);
    for (spot, victim) in victims.iter().enumerate() {
        let (items_answers, after) = rest.split_at(2 * victim.count.len());
        let (xp_answers, after) = after.split_at(experience_commands(spot).len());
        rest = after;
        let seen = items(&victim.count, items_answers);
        let points = experience(xp_answers)?;
        held += usize::from(seen.contains("netherite_hoe=1"));
        rewarded += usize::from(points != "0");
        lab.out.push(format!(
            "{} {}: {seen} xp={points}",
            victim.kind, victim.state
        ));
    }
    // Past the twenty ticks of a death.
    lab.steps("died", 27).await?;
    for (spot, victim) in victims.iter().enumerate() {
        let left = passes(lab, &format!("execute if entity @e[tag=s{spot}]")).await?;
        ensure!(!left, "{} {} did not die", victim.kind, victim.state);
    }
    Ok((held, rewarded))
}

/// Who holds a lead, the rules that stop it, and a chest with cargo behind it.
async fn leads_and_chests(lab: &mut Lab<'_>) -> Result<()> {
    prepare(lab).await?;
    let still = "PersistenceRequired:1b,Silent:1b,NoAI:1b";
    let owner = uuid_ints(offline_uuid(ALPHA));

    // Held by a player, by another mob, and tied to a knot under each rule.
    lab.cmd(&format!(
        "summon minecraft:wolf 10.5 -60 0.5 {{Tags:[\"w\"],{still},leash:{{UUID:{owner}}}}}"
    ))
    .await?;
    lab.cmd(&format!(
        "summon minecraft:chicken 16.5 -60 14.5 {{UUID:[I;1,2,3,4],{still}}}"
    ))
    .await?;
    lab.cmd(&format!(
        "summon minecraft:llama 16.5 -60 10.5 {{Tags:[\"l\"],{still},leash:{{UUID:[I;1,2,3,4]}}}}"
    ))
    .await?;
    lab.steps("held", 5).await?;
    let mut leads = Vec::new();
    for (tag, at) in [("w", "x=10.5,y=-60,z=0.5"), ("l", "x=16.5,y=-60,z=10.5")] {
        let tied = passes(
            lab,
            &format!("execute if data entity @e[tag={tag},limit=1] leash"),
        )
        .await?;
        ensure!(tied, "the {tag} is not on a lead");
        lab.cmd(&format!(
            "damage @e[tag={tag},limit=1] 10000 minecraft:player_attack by Alpha"
        ))
        .await?;
        lab.steps("died", 30).await?;
        let count = passes(
            lab,
            &format!(
                "execute if entity @e[type=item,{at},distance=..3.5,nbt={{Item:{{id:\"minecraft:lead\",count:1}}}}]"
            ),
        )
        .await?;
        leads.push(count);
        lab.out.push(format!("held {tag}: lead {count}"));
    }
    sweep(lab).await?;

    for rule in ["mob_drops", "entity_drops"] {
        lab.cmd(&format!("gamerule {rule} false")).await?;
        let cow = victim("cow", &[], "geared");
        lab.out.push(format!("without {rule}"));
        kill(lab, &[cow]).await?;
        let knot = passes(lab, "execute if entity @e[type=leash_knot]").await?;
        lab.out.push(format!("a knot stays: {knot}"));
        lab.cmd(&format!("gamerule {rule} true")).await?;
        sweep(lab).await?;
    }

    // The chest and the cargo of a chested animal that a command kills.
    for (spot, kind) in CHESTED.iter().enumerate() {
        let (x, z) = place(spot);
        lab.cmd(&format!(
            "summon minecraft:{kind} {x}.5 -60 {z}.5 {{Tags:[\"c\"],{still},Tame:1b,\
             ChestedHorse:1b,Strength:3,Items:[{{Slot:0b,id:\"minecraft:emerald\",count:1}}]}}"
        ))
        .await?;
    }
    lab.steps("chested", 5).await?;
    lab.cmd("kill @e[tag=c]").await?;
    lab.steps("died", 30).await?;
    for (spot, kind) in CHESTED.iter().enumerate() {
        let names = ["chest", "emerald"];
        let answers = batch(lab, &item_commands(spot, &names)).await?;
        let seen = items(&names, &answers);
        ensure!(
            seen.contains("emerald=1"),
            "the {kind} dropped no cargo: {seen} {answers:?}"
        );
        lab.out.push(format!("{kind} killed by command: {seen}"));
    }
    sweep(lab).await?;
    withered(lab, &owner).await
}

/// Where the withered creatures die: within earshot of Alpha, past the reach of the orbs.
const WITHERED: &str = "x=12.5,y=-60,z=0.5,distance=..3.5";

/// Creatures the wither effect kills, one at a time: what they leave, the experience with and
/// without a player's hit before, their death sounds and the owner's message. Then poison,
/// which stops at one health.
async fn withered(lab: &mut Lab<'_>, owner: &str) -> Result<()> {
    let tame = format!("Tame:1b,Owner:{owner}");
    let held = |item: &str| {
        format!(
            "equipment:{{mainhand:{{id:\"minecraft:{item}\",count:1}}}},drop_chances:{{mainhand:2.0f}}"
        )
    };
    let zombie = "equipment:{head:{id:\"minecraft:iron_helmet\",count:1}},drop_chances:{head:2.0f}";
    let cases: [(&str, &str, String, &[&str], bool); 7] = [
        ("cow", "cow", String::new(), &["beef"], false),
        ("cow", "cow hit by Alpha", String::new(), &["beef"], true),
        (
            "zombie",
            "zombie",
            zombie.to_owned(),
            &["iron_helmet"],
            false,
        ),
        ("slime", "slime", "Size:0".to_owned(), &[], false),
        ("wolf", "pet", tame, &[], false),
        ("villager", "villager", String::new(), &[], false),
        ("pillager", "raider", held("diamond"), &["diamond"], false),
    ];
    // Who the server counts the cows' deaths for.
    lab.cmds(&[
        "scoreboard objectives add cows minecraft.killed:minecraft.cow",
        "scoreboard objectives add mobs minecraft.custom:minecraft.mob_kills",
        "scoreboard objectives add total totalKillCount",
    ])
    .await?;
    for (kind, name, nbt, drops, hit) in cases {
        let health = if hit { "2.0f" } else { "1.0f" };
        lab.cmd(&format!(
            "summon minecraft:{kind} 12.5 -60 0.5 {{Tags:[\"d\"],PersistenceRequired:1b,NoAI:1b,\
             Health:{health},{nbt}}}"
        ))
        .await?;
        lab.steps("summoned", 5).await?;
        if hit {
            lab.cmd("damage @e[tag=d,limit=1] 1 minecraft:player_attack by Alpha")
                .await?;
            // Past the cooldown of the hit, within the memory of who dealt it.
            lab.steps("cooled", 25).await?;
        }
        ensure!(
            passes(lab, "execute if entity @e[tag=d]").await?,
            "{name} is gone before the effect"
        );
        let from = lab.s.records().len();
        let chats = lab.s.session(ALPHA)?.mark();
        lab.cmd("effect give @e[tag=d] minecraft:wither 30").await?;
        lab.steps("withered", 3).await?;
        let mut queries: Vec<String> = drops
            .iter()
            .map(|item| {
                format!(
                    "execute if entity @e[type=item,{WITHERED},nbt={{Item:{{id:\"minecraft:{item}\"}}}}]"
                )
            })
            .collect();
        queries.extend(experience_at(WITHERED));
        let answers = batch(lab, &queries).await?;
        let (found, points) = answers.split_at(drops.len());
        let found: Vec<String> = drops
            .iter()
            .zip(found)
            .map(|(item, answer)| format!("{item}={}", answer.contains("passed")))
            .collect();
        lab.out.push(format!(
            "withered {name}: {} xp={}",
            found.join(" "),
            experience(points)?
        ));
        lab.steps("died", 27).await?;
        let left = passes(lab, "execute if entity @e[tag=d]").await?;
        lab.out.push(format!("withered {name} still there: {left}"));
        // The records leave chat out: the death messages are read from the connection.
        let messages = lab.s.session(ALPHA)?.trace().system_chats_since(chats)?;
        for message in messages {
            if message
                .translate_key()
                .is_some_and(|key| key.starts_with("death."))
            {
                lab.out
                    .push(format!("withered {name} told: {}", message.plain()));
            }
        }
        lab.window(&format!("withered {name}"), from, Style::QUIET, &|line| {
            sound_shape(line).filter(|s| s.contains(".hurt") || s.contains(".death"))
        });
        if kind == "cow" {
            for objective in ["cows", "mobs", "total"] {
                let kills = lab
                    .cmd(&format!("scoreboard players get Alpha {objective}"))
                    .await?;
                lab.out.push(format!("withered {name} counted: {kills}"));
            }
        }
        sweep(lab).await?;
    }

    lab.cmd(
        "summon minecraft:cow 12.5 -60 0.5 {Tags:[\"p\"],PersistenceRequired:1b,NoAI:1b,\
         Health:3.0f}",
    )
    .await?;
    lab.steps("summoned", 5).await?;
    lab.cmd("effect give @e[tag=p] minecraft:poison 30").await?;
    lab.steps("poisoned", 80).await?;
    let health = lab.cmd("data get entity @e[tag=p,limit=1] Health").await?;
    lab.out.push(format!("poisoned cow: {health}"));
    sweep(lab).await
}

/// Every living type in three states.
async fn every_mob(lab: &mut Lab<'_>, newer: bool) -> Result<()> {
    for id in 0.. {
        let Some(entity) = plank_data::entities::entity_type(id) else {
            break;
        };
        let name = entity.name.trim_start_matches("minecraft:");
        let listed = TYPES.iter().any(|(kind, _)| *kind == name)
            || SKIPPED.iter().any(|(kind, _)| *kind == name);
        ensure!(
            listed || !entity.is_living(),
            "{name} is a living type in neither list"
        );
    }
    prepare(lab).await?;
    for (kind, why) in SKIPPED {
        lab.out.push(format!("{kind} skipped: {why}"));
    }
    let victims: Vec<Victim> = TYPES
        .iter()
        .filter(|(kind, _)| newer || !NEWER.contains(kind))
        .flat_map(|&(kind, worn)| (0..3).map(move |state| states(kind, worn, state)))
        .collect();
    let (mut held, mut rewarded) = (0, 0);
    for batch in victims.chunks(BATCH) {
        let (kept, paid) = kill(lab, batch).await?;
        held += kept;
        rewarded += paid;
        sweep(lab).await?;
    }
    ensure!(held > 0, "no creature left what it held");
    ensure!(rewarded > 0, "no creature left experience");
    Ok(())
}

fn run(newer: bool, name: &str, body: crate::differential_mobs::Body) {
    let mut setup = setup();
    if newer {
        plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
        setup.version = plank_data::GameVersion::V26_4;
    }
    differential_with(&setup, name, body);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn leads_and_chests_at_death() {
    run(false, "leads_and_chests_at_death", |lab| {
        Box::pin(leads_and_chests(lab))
    });
}

/// The same scenes on the official 26.4 server.
#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn leads_and_chests_at_death_26_4() {
    run(true, "leads_and_chests_at_death_26_4", |lab| {
        Box::pin(leads_and_chests(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn every_creature_killed() {
    run(false, "every_creature_killed", |lab| {
        Box::pin(every_mob(lab, false))
    });
}

/// The same scenes on the official 26.4 server.
#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn every_creature_killed_26_4() {
    run(true, "every_creature_killed_26_4", |lab| {
        Box::pin(every_mob(lab, true))
    });
}
