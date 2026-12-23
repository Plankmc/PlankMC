//! M11e SD: raids, omen effects and the bell against a throwaway Paper 26.3.
//!
//! Shares the lab of [`crate::differential_mobs`] (see [`crate::differential_villages`]).
//!
//! * [`bell_reveal`]: ringing a bell with a raider inside 32 blocks (and one outside) makes
//!   it glow for 60 ticks; the glow packets, the bell sounds and the block events are
//!   compared.
//! * [`omen_effects`]: bad omen, raid omen and hero of the village on a player far from any
//!   village: the effect packets, the omen sounds and the synched effect particles.
//! * [`raiders_stay_far_away`]: in a raid that has started, the player moves beyond the hard
//!   despawn range; the wave's raiders stay (a raider in a raid never despawns).
//! * [`vindicator_door`]: a vindicator summoned in a corridor behind a closed wooden door
//!   during a raid joins it, walks out through the door (the raider open-door goal opens it,
//!   so the break goal cannot finish) and leaves it shut and whole.
//! * [`raiders_join_a_running_raid`] and its 26.4 run: every raider kind summoned near a
//!   running raid joins it, and the raid's bar follows the joins, hits and deaths.
//!
//! The raid itself (bad omen converting to raid omen in a village, the raid's start, its
//! waves, the boss bar, victory and hero rewards) has no Paper differential here: wave spawn
//! positions are random. The in-process case `villages_e2e::raid`, the `Raid` unit tests, the
//! `m11e_raid.digest` lines and the world-lab scenario `mobs/raid` cover it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_raids::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use anyhow::Result;
use plank_testkit::tick_cases::TickSetup;
use plank_types::{BlockPos, ChunkPos};

use crate::differential_mobs::{
    ALPHA, Lab, NOTE, Style, differential, differential_with, preamble, setup,
};
use crate::differential_villages::{saved_with_tag, square};

// =============================================================================================
// Bell
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn bell_reveal() {
    differential("raids_bell_reveal", |lab| Box::pin(bell_body(lab)));
}

async fn bell_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "time set 1000",
        "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
    ])
    .await?;
    // One raider in range of the bell (32), one outside it, both still.
    lab.summon(
        "near",
        "pillager",
        [3.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.summon(
        "far",
        "pillager",
        [55.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    // A proper hit on the south face of the north-facing floor bell.
    lab.s
        .use_on_step("ring", ALPHA, BlockPos::new(0, -60, 3), 3)
        .await?;
    lab.s.run_ticks("shake and resonate", 80).await?;
    lab.window("bell", from, Style::QUIET, &|l| Some(l.to_owned()));
    let saved = saved_with_tag(lab, "m").await?;
    let mut effects: Vec<String> = saved
        .iter()
        .flat_map(crate::differential_villages::active_effect_ids)
        .collect();
    effects.sort();
    crate::differential_villages::push(lab, "saved raider effects", effects);
    Ok(())
}

// =============================================================================================
// Omen effects
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn omen_effects() {
    differential("raids_omen_effects", |lab| Box::pin(omen_body(lab)));
}

async fn omen_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 1000").await?;
    let from = lab.s.records().len();
    lab.cmds(&[
        "effect give Alpha minecraft:bad_omen 600 0",
        "effect give Alpha minecraft:raid_omen 600 2",
        "effect give Alpha minecraft:hero_of_the_village 600 1",
    ])
    .await?;
    lab.steps("omen", 5).await?;
    lab.window("omen effects", from, Style::QUIET, &|l| Some(l.to_owned()));
    // The synched particles of the effect list (Alpha's own entity data).
    lab.window("omen particles", from, Style::QUIET, &|l| {
        l.starts_with("entity_data @").then(|| l.to_owned())
    });
    Ok(())
}

// =============================================================================================
// Raiders far away
// =============================================================================================

/// A started raid's wave keeps its raiders when the nearest player stands beyond the hard
/// despawn range (140 blocks east, inside the tick distance at 12/12): the raid pillagers
/// around the village are still there twenty ticks later, on both servers.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn raiders_stay_far_away() {
    let (paper, plank) = crate::differential_spawning::both(
        &TickSetup::default()
            .with_operators(&[ALPHA])
            .with_distances(12, 12),
        |lab| Box::pin(raiders_far_body(lab)),
    );
    let count = |lines: &[String], prefix: &str| -> u32 {
        lines
            .iter()
            .find_map(|l| l.strip_prefix(prefix))
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or_else(|| panic!("no `{prefix}` line in {lines:?}"))
    };
    for (name, lines) in [("Paper", &paper), ("Plank", &plank)] {
        let before = count(lines, "raid pillagers before ");
        let after = count(lines, "raid pillagers after ");
        println!("{name}: {before} raid pillagers before, {after} after");
        assert!(before >= 1, "{name}: no raid pillager spawned");
        assert!(
            after >= 1,
            "{name}: the raid's pillagers despawned far away ({before} before)"
        );
    }
}

async fn raid_pillagers(lab: &mut Lab<'_>) -> Result<u32> {
    lab.s.save().await?;
    let chunks: Vec<ChunkPos> = square(8);
    let mut raiders = 0_u32;
    for chunk in lab.s.server().entity_records(&chunks)?.values() {
        for e in plank_testkit::tick_cases::saved_entities(chunk) {
            if e.string("id") == Some("minecraft:pillager") && e.int("RaidId").is_some() {
                raiders += 1;
            }
        }
    }
    Ok(raiders)
}

async fn raiders_far_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode creative Alpha",
        "difficulty hard",
        "gamerule advance_time false",
        "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 2 -60 4 minecraft:composter",
        "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
        "summon minecraft:villager 3.5 -60 2.5 {Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
    ])
    .await?;
    lab.steps("settle", 40).await?;
    lab.cmd("effect give Alpha minecraft:bad_omen 1000000 0")
        .await?;
    // The omen converts in the village, the raid forms and its first wave spawns.
    let mut wave = false;
    for i in 0..16 {
        lab.s.run_ticks(&format!("raid {i}"), 200).await?;
        if raid_pillagers(lab).await? >= 1 {
            wave = true;
            break;
        }
    }
    anyhow::ensure!(wave, "the first raid wave never spawned");
    let before = raid_pillagers(lab).await?;
    // Beyond the hard despawn range from every raider, still ticking their chunks.
    lab.cmd("tp Alpha 140.5 -60 0.5 0 0").await?;
    lab.s.run_ticks("far away", 20).await?;
    let after = raid_pillagers(lab).await?;
    lab.out.push(format!("raid pillagers before {before}"));
    lab.out.push(format!("raid pillagers after {after}"));
    Ok(())
}

// =============================================================================================
// A vindicator at a closed door in a raid
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn vindicator_door() {
    differential("raids_vindicator_door", |lab| {
        Box::pin(vindicator_door_body(lab))
    });
}

/// A village (bell, bed, villager), bad omen on Alpha, and the raid with its first wave. The
/// villager cannot be hurt, so the raid is not lost while the scene runs. Movement packets do
/// not keep the settle going (nothing compares them).
async fn running_raid(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "difficulty hard",
        "setblock 4 -60 0 minecraft:red_bed[part=head,facing=north]",
        "setblock 4 -60 1 minecraft:red_bed[part=foot,facing=north]",
        "setblock 0 -60 3 minecraft:bell[attachment=floor,facing=north]",
        "summon minecraft:villager 3.5 -60 2.5 {Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,Invulnerable:1b}",
    ])
    .await?;
    lab.steps("village", 5).await?;
    lab.cmd("effect give Alpha minecraft:bad_omen 1000000 0")
        .await?;
    // The omen becomes a raid omen (30 s), which expires into the raid and its pre-raid
    // cooldown (15 s) before the first wave.
    for stretch in 0..16 {
        lab.s
            .run_ticks(
                &format!("raid {stretch}"),
                if stretch == 0 { 900 } else { 100 },
            )
            .await?;
        if passed(lab, "execute if entity @e[type=minecraft:pillager]").await? {
            return Ok(());
        }
    }
    anyhow::bail!("the first raid wave never spawned")
}

/// Whether the `execute if` command `command` passed.
async fn passed(lab: &mut Lab<'_>, command: &str) -> Result<bool> {
    Ok(!lab
        .cmd(command)
        .await?
        .to_ascii_lowercase()
        .contains("failed"))
}

/// The value `data get entity` gives for `path` of the mob tagged `tag`, `none` without one.
async fn entity_data(lab: &mut Lab<'_>, tag: &str, path: &str) -> Result<String> {
    let answer = lab
        .cmd(&format!("data get entity @e[tag={tag},limit=1] {path}"))
        .await?;
    Ok(answer
        .split_once("data: ")
        .map_or_else(|| "none".to_owned(), |(_, value)| value.to_owned()))
}

/// Prints what this server's run compares, so a green run shows the values too.
fn show(lab: &Lab<'_>) {
    for line in &lab.out {
        println!("{:?} {line}", lab.s.server().kind());
    }
}

/// How many packets Alpha has received.
fn received(lab: &Lab<'_>) -> usize {
    lab.s
        .players()
        .iter()
        .filter(|player| player.name == ALPHA)
        .map(|player| player.session.trace().packets.len())
        .sum()
}

/// How many boss bar packets Alpha received after its first `mark` packets.
fn bar_packets(lab: &Lab<'_>, mark: usize) -> usize {
    let version = lab.s.version();
    lab.s
        .players()
        .iter()
        .filter(|player| player.name == ALPHA)
        .flat_map(|player| player.session.trace().packets.iter().skip(mark))
        .filter(|packet| packet.name_for(version) == "minecraft:boss_event")
        .count()
}

/// Beside a running raid, a one-wide corridor whose only exit is a closed wooden door, and a
/// vindicator summoned inside. It joins the raid, walks towards the raid's centre and reaches
/// the door with no target. The raider open-door goal opens it on the collision and closes it
/// again at once, so the break goal (which needs a closed door) cannot finish and the
/// vindicator gets through: compared are that it joined, that the door was opened, that it is
/// shut and whole afterwards, and that the vindicator is beyond it (a mob standing against the
/// shut door does not count as beyond).
async fn vindicator_door_body(lab: &mut Lab<'_>) -> Result<()> {
    running_raid(lab).await?;
    lab.out
        .push(format!("raid boss bar: {}", bar_packets(lab, 0) > 0));
    lab.cmds(&[
        "fill 40 -60 -1 44 -58 -1 minecraft:stone",
        "fill 40 -60 1 44 -58 1 minecraft:stone",
        "fill 44 -60 -1 44 -58 1 minecraft:stone",
        "fill 40 -58 -1 44 -58 1 minecraft:stone",
        "setblock 40 -60 0 minecraft:oak_door[facing=east,half=lower,open=false,hinge=left]",
        "setblock 40 -59 0 minecraft:oak_door[facing=east,half=upper,open=false,hinge=left]",
        "summon minecraft:vindicator 42.5 -60 0.5 {Tags:[\"m\",\"probe\"],PersistenceRequired:1b,CanJoinRaid:1b}",
    ])
    .await?;
    let record = lab.s.run_ticks("towards the door", 400).await?.clone();
    let door = BlockPos::new(40, -60, 0);
    let openings = lab
        .s
        .changes(&record, ALPHA)
        .iter()
        .filter(|(pos, state)| *pos == door && state.contains("open=true"))
        .count();
    lab.out.push(format!("{NOTE}door openings: {openings}"));
    let raid = entity_data(lab, "probe", "RaidId").await?;
    anyhow::ensure!(raid != "none", "the vindicator never joined the raid");
    anyhow::ensure!(openings > 0, "the vindicator never opened the door");
    lab.out.push(format!("vindicator's raid: {raid}"));
    for (what, command) in [
        (
            "vindicator beyond the door",
            "execute if entity @e[tag=probe,x=30,y=-61,z=-4,dx=8,dy=5,dz=8]",
        ),
        (
            "door open after the run",
            "execute if block 40 -60 0 minecraft:oak_door[open=true]",
        ),
        (
            "door broken after the run",
            "execute if block 40 -60 0 minecraft:air",
        ),
    ] {
        let state = passed(lab, command).await?;
        lab.out.push(format!("{what}: {state}"));
    }
    show(lab);
    Ok(())
}

// =============================================================================================
// Raiders summoned beside a running raid
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn raiders_join_a_running_raid() {
    differential("raids_join_a_running_raid", |lab| {
        Box::pin(joining_raiders_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn raiders_join_a_running_raid_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "raids_join_a_running_raid_26_4", |lab| {
        Box::pin(joining_raiders_body(lab))
    });
}

/// The raider kinds the scene summons.
const JOINERS: [&str; 6] = [
    "pillager",
    "vindicator",
    "evoker",
    "illusioner",
    "ravager",
    "witch",
];

/// One raider of each kind summoned (without AI) near a running raid joins it in its latest
/// wave; one that may not join stays out. The bar, lowered by a hit on a raider of the wave,
/// moves at every join, at a joiner's second hit (the bar reads the health before the hit) and
/// at every death.
async fn joining_raiders_body(lab: &mut Lab<'_>) -> Result<()> {
    running_raid(lab).await?;
    lab.cmd("damage @e[type=minecraft:pillager,limit=1] 10")
        .await?;
    let mark = received(lab);
    for (index, kind) in JOINERS.iter().enumerate() {
        lab.cmd(&format!(
            "summon minecraft:{kind} {}.5 -60 12.5 {{Tags:[\"joiner\",\"{kind}\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,CanJoinRaid:1b}}",
            index * 2
        ))
        .await?;
    }
    lab.cmd(
        "summon minecraft:pillager 14.5 -60 12.5 {Tags:[\"outsider\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,CanJoinRaid:0b}",
    )
    .await?;
    lab.s.run_ticks("join", 40).await?;
    lab.out.push(format!(
        "bar packets at the joins: {}",
        bar_packets(lab, mark)
    ));
    for tag in JOINERS.iter().chain(&["outsider"]) {
        let raid = entity_data(lab, tag, "RaidId").await?;
        let wave = entity_data(lab, tag, "Wave").await?;
        lab.out.push(format!("{tag}: raid {raid} wave {wave}"));
    }
    anyhow::ensure!(
        entity_data(lab, "vindicator", "RaidId").await? != "none",
        "the summoned vindicator never joined the raid"
    );
    for hit in ["first", "second"] {
        let mark = received(lab);
        lab.cmd("damage @e[tag=vindicator,limit=1] 2").await?;
        lab.s.run_ticks(hit, 20).await?;
        lab.out.push(format!(
            "bar packets at the {hit} hit: {}",
            bar_packets(lab, mark)
        ));
    }
    let mark = received(lab);
    lab.cmd("kill @e[tag=joiner]").await?;
    lab.s.run_ticks("deaths", 30).await?;
    lab.out.push(format!(
        "bar packets at the deaths: {}",
        bar_packets(lab, mark)
    ));
    show(lab);
    Ok(())
}
