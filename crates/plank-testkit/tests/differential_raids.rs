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
//!   running raid joins it, a rider too, and the raid's bar follows the hits, a fire and
//!   the deaths.
//! * [`raid_survives_a_restart`]: a raid saved and loaded again, Paper's world also opened by
//!   Plank and back.
//! * [`ridden_ravager_attacks`] and its 26.4 run: a ravager with a pillager on its back walks
//!   to an iron golem in a pen and hits it.
//! * [`zombie_breaks_a_door`]: the crack stages and the break of a zombie with
//!   `CanBreakDoors`.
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

use anyhow::{Context, Result};
use plank_protocol::packets::play::{BlockDestruction, BossEvent, BossEventOperation, LevelEvent};
use plank_testkit::client::{Captured, decode_in};
use plank_testkit::harness::TempWorld;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
use plank_types::{BlockPos, ChunkPos};

use crate::differential_mobs::{
    ALPHA, Body, Lab, NOTE, Style, diff, differential, differential_with, preamble, runtime, setup,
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
        .use_on_step_handled("ring", ALPHA, BlockPos::new(0, -60, 3), 3)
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
    alpha_packets(lab).len()
}

/// Everything Alpha received.
fn alpha_packets<'a>(lab: &'a Lab<'_>) -> &'a [Captured] {
    lab.s
        .players()
        .iter()
        .find(|player| player.name == ALPHA)
        .map_or(&[], |player| player.session.trace().packets.as_slice())
}

/// The progress the raid bar last got from the server, after Alpha's first `mark` packets
/// (`unchanged` without a packet).
fn bar_value(lab: &Lab<'_>, mark: usize) -> String {
    let version = lab.s.version();
    alpha_packets(lab)
        .iter()
        .skip(mark)
        .filter(|packet| packet.name_for(version) == "minecraft:boss_event")
        .filter_map(|packet| decode_in::<BossEvent>(version, packet).ok())
        .rev()
        .find_map(|event| match event.operation {
            BossEventOperation::Add { progress, .. }
            | BossEventOperation::UpdateProgress(progress) => Some(format!("{progress:.4}")),
            _ => None,
        })
        .unwrap_or_else(|| "unchanged".to_owned())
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
    lab.out.push(format!(
        "raid boss bar: {}",
        bar_value(lab, 0) != "unchanged"
    ));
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
    // In stretches until it is through, not one fixed length: it walks on to the bed, so a
    // late look finds it gone again.
    let door = BlockPos::new(40, -60, 0);
    let mut openings = 0;
    let mut through = false;
    for stretch in 0..30 {
        let record = lab
            .s
            .run_ticks(&format!("towards the door {stretch}"), 20)
            .await?
            .clone();
        openings += lab
            .s
            .changes(&record, ALPHA)
            .iter()
            .filter(|(pos, state)| *pos == door && state.contains("open=true"))
            .count();
        let x = entity_data(lab, "probe", "Pos[0]").await?;
        let x: f64 = x
            .trim_end_matches('d')
            .parse()
            .with_context(|| format!("the vindicator's x: {x:?}"))?;
        // West of the door block, with its whole width.
        if x < 39.0 {
            through = true;
            break;
        }
    }
    lab.out.push(format!("{NOTE}door openings: {openings}"));
    // The raider's open-door goal shuts the door at its next full goal pass, two ticks at
    // most, and may open it again while the mob is still in reach: look well after that.
    let record = lab.s.run_ticks("past the door", 40).await?.clone();
    openings += lab
        .s
        .changes(&record, ALPHA)
        .iter()
        .filter(|(pos, state)| *pos == door && state.contains("open=true"))
        .count();
    let raid = entity_data(lab, "probe", "RaidId").await?;
    anyhow::ensure!(raid != "none", "the vindicator never joined the raid");
    anyhow::ensure!(openings > 0, "the vindicator never opened the door");
    anyhow::ensure!(
        through,
        "towards the door: the vindicator was not beyond the door within 600 ticks"
    );
    lab.out.push(format!("vindicator's raid: {raid}"));
    lab.out
        .push(format!("vindicator beyond the door: {through}"));
    for (what, command) in [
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
    let tick_setup = setup().with_dimensions(FLAT);
    differential_with(&tick_setup, "raids_join_a_running_raid", |lab| {
        Box::pin(joining_raiders_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn raiders_join_a_running_raid_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup().with_dimensions(FLAT);
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "raids_join_a_running_raid_26_4", |lab| {
        Box::pin(joining_raiders_body(lab))
    });
}

/// The flat overworld with the nether and the end loaded too: a raider has to be able to
/// leave the overworld.
const FLAT: &str = "minecraft:flat";

/// The raider kinds the scene summons; the ravager carries a pillager (`rider`).
const JOINERS: [&str; 6] = [
    "pillager",
    "vindicator",
    "evoker",
    "illusioner",
    "ravager",
    "witch",
];

/// The NBT of a raider without AI, tagged `tag`.
fn raider_nbt(tag: &str, more: &str) -> String {
    format!(
        "{{Tags:[\"ours\",\"{tag}\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,CanJoinRaid:1b{more}}}"
    )
}

/// Summons one raider of each kind of [`JOINERS`] near the raid, without AI.
async fn summon_joiners(lab: &mut Lab<'_>) -> Result<()> {
    for (index, kind) in JOINERS.iter().enumerate() {
        let rider = if *kind == "ravager" {
            ",Passengers:[{id:\"minecraft:pillager\",Tags:[\"ours\",\"rider\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,CanJoinRaid:1b}]"
        } else {
            ""
        };
        let nbt = raider_nbt(kind, rider);
        lab.cmd(&format!(
            "summon minecraft:{kind} {}.5 -60 12.5 {nbt}",
            index * 3
        ))
        .await?;
    }
    Ok(())
}

/// Takes every other raider out of the raid: far above it, where the raid's cleanup drops it
/// with its health, so the raid's total health is that of the summoned ones on both servers.
async fn remove_the_wave(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmd("tp @e[tag=!ours,type=!minecraft:player,type=!minecraft:villager] 0.5 300 0.5")
        .await?;
    lab.s.run_ticks("the wave leaves", 40).await?;
    Ok(())
}

/// The raid id, wave and health of each of `tags`.
async fn membership(lab: &mut Lab<'_>, tags: &[&str]) -> Result<()> {
    for tag in tags {
        let raid = entity_data(lab, tag, "RaidId").await?;
        let wave = entity_data(lab, tag, "Wave").await?;
        let health = entity_data(lab, tag, "Health").await?;
        lab.out
            .push(format!("{tag}: raid {raid} wave {wave} health {health}"));
    }
    Ok(())
}

/// Runs `n` ticks and notes the bar's value after them.
async fn bar_after(lab: &mut Lab<'_>, what: &str, mark: usize, n: u32) -> Result<()> {
    lab.s.run_ticks(what, n).await?;
    let value = bar_value(lab, mark);
    lab.out.push(format!("bar after {what}: {value}"));
    Ok(())
}

/// One raider of each kind summoned near a running raid joins it in its latest wave, a rider
/// too; one that may not join stays out. The wave's own raiders then leave, and the bar's
/// values follow: two hits (the bar reads the health before a hit), a fire, an effect, a
/// raider that leaves for another level, and the deaths.
async fn joining_raiders_body(lab: &mut Lab<'_>) -> Result<()> {
    running_raid(lab).await?;
    let mark = received(lab);
    summon_joiners(lab).await?;
    lab.cmd(&format!(
        "summon minecraft:pillager 20.5 -60 12.5 {}",
        raider_nbt("outsider", "").replace("CanJoinRaid:1b", "CanJoinRaid:0b")
    ))
    .await?;
    lab.s.run_ticks("join", 40).await?;
    let tags: Vec<&str> = JOINERS
        .iter()
        .copied()
        .chain(["rider", "outsider"])
        .collect();
    membership(lab, &tags).await?;
    anyhow::ensure!(
        entity_data(lab, "vindicator", "RaidId").await? != "none",
        "the summoned vindicator never joined the raid"
    );
    remove_the_wave(lab).await?;
    let value = bar_value(lab, mark);
    lab.out.push(format!("bar after the wave left: {value}"));
    for (hit, amount) in [("the first hit", 10), ("the second hit", 2)] {
        let mark = received(lab);
        lab.cmd(&format!("damage @e[tag=vindicator,limit=1] {amount}"))
            .await?;
        bar_after(lab, hit, mark, 20).await?;
    }
    let mark = received(lab);
    lab.cmd("data merge entity @e[tag=evoker,limit=1] {Fire:60s}")
        .await?;
    bar_after(lab, "the fire", mark, 100).await?;
    membership(lab, &["evoker"]).await?;
    // An effect hurts from inside the body, past the command's and the fire's way in.
    let mark = received(lab);
    lab.cmd("effect give @e[tag=illusioner,limit=1] minecraft:wither 5 1")
        .await?;
    bar_after(lab, "the wither", mark, 120).await?;
    membership(lab, &["illusioner"]).await?;
    // A raider that changes level is dropped with its health, at the raid's next cleanup.
    let mark = received(lab);
    lab.cmd("execute in minecraft:the_nether run tp @e[tag=witch,limit=1] 0.5 80 0.5")
        .await?;
    bar_after(lab, "the witch leaving", mark, 40).await?;
    let gone = !passed(
        lab,
        "execute in minecraft:overworld positioned 0 -60 0 if entity @e[tag=witch,distance=..300]",
    )
    .await?;
    anyhow::ensure!(gone, "the witch never left the overworld");
    for tag in ["pillager", "vindicator", "evoker", "illusioner", "rider"] {
        let mark = received(lab);
        lab.cmd(&format!("kill @e[tag={tag}]")).await?;
        bar_after(lab, &format!("the death of the {tag}"), mark, 5).await?;
    }
    show(lab);
    Ok(())
}

// =============================================================================================
// A raid saved and loaded again
// =============================================================================================

/// The raiders of the restart scene.
const KEPT: [&str; 4] = ["vindicator", "ravager", "rider", "pillager"];

/// Phase one: a raid whose only raiders are the summoned ones, a ravager with its rider among
/// them, one of them hurt.
async fn restart_prepare_body(lab: &mut Lab<'_>) -> Result<()> {
    running_raid(lab).await?;
    summon_joiners(lab).await?;
    lab.s.run_ticks("join", 40).await?;
    remove_the_wave(lab).await?;
    for tag in ["evoker", "illusioner", "witch"] {
        lab.cmd(&format!("kill @e[tag={tag}]")).await?;
    }
    lab.cmd("damage @e[tag=vindicator,limit=1] 10").await?;
    lab.s.run_ticks("settle", 40).await?;
    membership(lab, &KEPT).await?;
    lab.s.save().await?;
    Ok(())
}

/// Phase two, on a saved world: the raiders load, rejoin and the bar shows their health; a hit
/// moves it. The raid is saved again.
async fn restart_observe_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&["gamemode creative Alpha", "tp Alpha 0.5 -60 0.5 0 0"])
        .await?;
    lab.s.run_ticks("loading", 80).await?;
    membership(lab, &KEPT).await?;
    let value = bar_value(lab, 0);
    lab.out.push(format!("bar after the load: {value}"));
    for (hit, amount) in [("a first hit", 4), ("a second hit", 1)] {
        let mark = received(lab);
        lab.cmd(&format!("damage @e[tag=rider,limit=1] {amount}"))
            .await?;
        bar_after(lab, hit, mark, 20).await?;
    }
    lab.s.save().await?;
    show(lab);
    Ok(())
}

/// Runs `body` on a `kind` server started on `world` (a new flat one for `None`) and returns
/// its lines and the world it left.
fn run_on(kind: Kind, world: Option<&TempWorld>, body: Body) -> (Vec<String>, TempWorld) {
    let mut tick_setup = setup();
    tick_setup.world = world.map(|world| world.path().to_path_buf());
    tick_setup.keep_entities = world.is_some();
    let server =
        TickServer::start(kind, &tick_setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    let out = runtime().block_on(async {
        let script = TickScript::start(&server, &[ALPHA]).await?;
        let mut lab = Lab::new(script);
        let result = body(&mut lab).await;
        let Lab { s, out } = lab;
        let _ = s.finish().await;
        result.map(|()| out)
    });
    let out = out.unwrap_or_else(|e| panic!("{kind:?} script failed: {e:#}"));
    let world = server
        .stop()
        .unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}"));
    (out, world)
}

fn equal(what: &str, expected: &[String], got: &[String]) {
    let problems = diff(expected, got);
    println!(
        "{what}: {} lines, {} differences",
        expected.len(),
        problems.len()
    );
    assert!(problems.is_empty(), "{what}: {}", problems.join("\n"));
}

#[test]
#[ignore = "Docker: throwaway Papers beside in-process Planks"]
fn raid_survives_a_restart() {
    let (paper_world, plank_world) = {
        let (paper, plank) = std::thread::scope(|scope| {
            let paper = scope
                .spawn(|| run_on(Kind::Paper, None, |lab| Box::pin(restart_prepare_body(lab))));
            let plank = run_on(Kind::Plank, None, |lab| Box::pin(restart_prepare_body(lab)));
            (paper.join().expect("the Paper run"), plank)
        });
        equal("before the restart", &paper.0, &plank.0);
        (paper.1, plank.1)
    };
    let observe: Body = |lab| Box::pin(restart_observe_body(lab));
    // Each server on the world it saved.
    let (paper, paper_saved) = run_on(Kind::Paper, Some(&paper_world), observe);
    let (own, _) = run_on(Kind::Plank, Some(&plank_world), observe);
    equal("after the restart", &paper, &own);
    // Paper's world opened by Plank, and what Plank then saved opened by Paper again.
    let (crossed, plank_saved) = run_on(Kind::Plank, Some(&paper_world), observe);
    equal("Paper's world in Plank", &paper, &crossed);
    let (back_from_paper, _) = run_on(Kind::Paper, Some(&paper_saved), observe);
    let (back_from_plank, _) = run_on(Kind::Paper, Some(&plank_saved), observe);
    equal("Plank's save in Paper", &back_from_paper, &back_from_plank);
}

// =============================================================================================
// A zombie that breaks a door
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn zombie_breaks_a_door() {
    differential("raids_zombie_breaks_a_door", |lab| {
        Box::pin(zombie_door_body(lab))
    });
}

/// A zombie with `CanBreakDoors` behind a closed wooden door on hard, angry at the player
/// behind it: it has no goal that opens a door, so it breaks it. Compared are the crack
/// stages and the break, each as ticks after the first crack.
async fn zombie_door_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "difficulty hard",
        "fill 40 -60 -1 44 -58 -1 minecraft:stone",
        "fill 40 -60 1 44 -58 1 minecraft:stone",
        "fill 44 -60 -1 44 -58 1 minecraft:stone",
        "fill 40 -58 -1 44 -58 1 minecraft:stone",
        "setblock 40 -60 0 minecraft:oak_door[facing=east,half=lower,open=false,hinge=left]",
        "setblock 40 -59 0 minecraft:oak_door[facing=east,half=upper,open=false,hinge=left]",
        "gamemode survival Alpha",
        "tp Alpha 36.5 -60 0.5 -90 0",
        "effect give Alpha minecraft:resistance 1000000 4",
        "summon minecraft:zombie 42.5 -60 0.5 {Tags:[\"probe\"],PersistenceRequired:1b,Silent:1b,CanBreakDoors:1b}",
    ])
    .await?;
    lab.cmd("damage @e[tag=probe,limit=1] 1 minecraft:player_attack by Alpha")
        .await?;
    let version = lab.s.version();
    let mut first = None;
    let mut broken = None;
    for tick in 0..700 {
        let mark = received(lab);
        lab.s.step(&format!("tick {tick}")).await?;
        let mut stages = Vec::new();
        let mut breaks = false;
        for packet in alpha_packets(lab).iter().skip(mark) {
            match packet.name_for(version) {
                "minecraft:block_destruction" => {
                    if let Ok(crack) = decode_in::<BlockDestruction>(version, packet) {
                        stages.push(crack.progress);
                    }
                }
                "minecraft:level_event" => {
                    breaks |= decode_in::<LevelEvent>(version, packet)
                        .is_ok_and(|event| event.event == 1021);
                }
                _ => {}
            }
        }
        if first.is_none() && !stages.is_empty() {
            first = Some(tick);
            println!("{:?} first crack after {tick} ticks", lab.s.server().kind());
            lab.out
                .push(format!("{NOTE}first crack after {tick} ticks"));
        }
        if tick % 50 == 49 {
            let pos = entity_data(lab, "probe", "Pos").await?;
            println!("{:?} tick {tick}: zombie at {pos}", lab.s.server().kind());
        }
        for stage in stages {
            let after = tick - first.unwrap_or(tick);
            lab.out.push(format!("crack stage {stage} at +{after}"));
        }
        if breaks {
            broken = Some(tick - first.context("broken without a crack")?);
            break;
        }
    }
    let after = broken.context("the zombie never broke the door")?;
    lab.out.push(format!("broken at +{after}"));
    let air = passed(lab, "execute if block 40 -60 0 minecraft:air").await?;
    lab.out.push(format!("door gone: {air}"));
    show(lab);
    Ok(())
}

// =============================================================================================
// A ridden ravager
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn ridden_ravager_attacks() {
    differential("raids_ridden_ravager", |lab| {
        Box::pin(ridden_ravager_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn ridden_ravager_attacks_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "raids_ridden_ravager_26_4", |lab| {
        Box::pin(ridden_ravager_body(lab))
    });
}

/// A ravager with its goals carries a pillager (without AI: it steers nothing) in a walled pen
/// whose only other mob is an iron golem without AI, ten blocks away. The ravager has to walk
/// there and hit it. Where and when differ: its paths are random.
async fn ridden_ravager_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmds(&[
        "fill 2 -60 -4 18 -57 -4 minecraft:stone",
        "fill 2 -60 4 18 -57 4 minecraft:stone",
        "fill 2 -60 -4 2 -57 4 minecraft:stone",
        "fill 18 -60 -4 18 -57 4 minecraft:stone",
        "summon minecraft:iron_golem 15.5 -60 0.5 {Tags:[\"target\"],NoAI:1b,Silent:1b}",
        "summon minecraft:ravager 5.5 -60 0.5 {Tags:[\"probe\"],PersistenceRequired:1b,Silent:1b,\
         Passengers:[{id:\"minecraft:pillager\",Tags:[\"rider\"],PersistenceRequired:1b,NoAI:1b,\
         Silent:1b}]}",
    ])
    .await?;
    let rider = "execute as @e[tag=probe] on passengers if entity @s[tag=rider]";
    anyhow::ensure!(
        passed(lab, rider).await?,
        "the pillager is not on the ravager"
    );
    let mut hit = false;
    for stretch in 0..60 {
        lab.s.run_ticks(&format!("hunt {stretch}"), 10).await?;
        if !passed(lab, "execute if entity @e[tag=target,nbt={Health:100.0f}]").await? {
            hit = true;
            break;
        }
    }
    anyhow::ensure!(hit, "the ravager never hit the golem in 600 ticks");
    anyhow::ensure!(
        passed(lab, "execute if entity @e[tag=target]").await?,
        "the golem is gone, so its health says nothing of a hit"
    );
    for (what, command) in [
        ("rider still on", rider),
        (
            "ravager left its end of the pen",
            "execute if entity @e[tag=probe,x=10,y=-61,z=-4,dx=8,dy=5,dz=8]",
        ),
    ] {
        let state = passed(lab, command).await?;
        lab.out.push(format!("{what}: {state}"));
    }
    show(lab);
    Ok(())
}
