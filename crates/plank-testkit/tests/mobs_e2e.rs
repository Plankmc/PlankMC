//! M11a SD: the first mobs end to end on an in-process Plank (M11 plan section 2, design D4).
//!
//! * a restart keeps a mob that is walking, a baby that is ageing and an armadillo's brain
//!   memories, and they keep running afterwards;
//! * `/summon` with NBT writes the fields the compound names and reads them back from disk;
//! * a spawn egg used on a block spawns its mob there and is consumed in survival.
//! * M11b: spawn eggs configure normal and trial spawners and spawn in water, dispensers spawn
//!   egg mobs, and spawners keep their delay and trial state across a restart;
//! * summoned mobs near a player keep wandering past their first 300 ticks (`checkDespawn`'s
//!   `noActionTime` reset).
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^mobs_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::{Context, Result, ensure};
use plank_nbt::Compound;
use plank_protocol::packets::play::block::InteractionHand;
use plank_testkit::tick_cases::{
    Kind, TickScript, TickServer, TickSetup, entity_tags, saved_block_entity, saved_block_state,
};
use plank_types::{BlockPos, ChunkPos};

const ALPHA: &str = "Alpha";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

/// The chunks around the origin, where every mob here stands.
fn chunks() -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in -1..=0 {
        for z in -1..=0 {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

fn spawning_chunks() -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in -8..=8 {
        for z in -8..=8 {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

/// The saved mob tagged `tag`.
fn find<'a>(saved: &'a [Compound], tag: &str) -> Result<&'a Compound> {
    saved
        .iter()
        .find(|e| entity_tags(e).split(',').any(|t| t == tag))
        .with_context(|| {
            let tags: Vec<String> = saved.iter().map(entity_tags).collect();
            format!("no saved entity tagged {tag} among {tags:?}")
        })
}

fn pos(e: &Compound) -> Result<[f64; 3]> {
    let p = e.numbers("Pos").context("no Pos")?;
    ensure!(p.len() == 3, "Pos {p:?}");
    Ok([p[0], p[1], p[2]])
}

fn memory_keys(e: &Compound) -> Vec<String> {
    e.compound("Brain")
        .and_then(|b| b.compound("memories"))
        .map_or_else(Vec::new, |m| m.iter().map(|(k, _)| k.to_owned()).collect())
}

async fn summon_all(script: &mut TickScript<'_>) -> Result<()> {
    script
        .commands(&[
            "gamemode creative Alpha",
            "tp Alpha 0.5 -60 0.5 0 0",
            "difficulty normal",
            "time set 18000",
            // Walls two blocks high around all three mobs: they stroll, but stay in the four
            // chunks that `chunks` reads.
            "fill -12 -60 -12 11 -59 -12 minecraft:stone",
            "fill -12 -60 11 11 -59 11 minecraft:stone",
            "fill -12 -60 -11 -12 -59 10 minecraft:stone",
            "fill 11 -60 -11 11 -59 10 minecraft:stone",
        ])
        .await?;
    script
        .summon(
            "cow",
            "cow",
            [4.5, -60.0, 4.5],
            "{Tags:[\"cow\"],PersistenceRequired:1b}",
        )
        .await?;
    script
        .summon(
            "baby cow",
            "cow",
            [-4.5, -60.0, 4.5],
            "{Tags:[\"baby\"],PersistenceRequired:1b,Age:-24000}",
        )
        .await?;
    script
        .summon(
            "armadillo",
            "armadillo",
            [4.5, -60.0, -4.5],
            "{Tags:[\"arm\"],PersistenceRequired:1b}",
        )
        .await?;
    Ok(())
}

/// A restart keeps a walking mob in place, a baby's age, and the armadillo's brain memories,
/// and all three go on afterwards.
#[test]
fn restart_keeps_a_walking_mob_a_growing_baby_and_brain_memories() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let before = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            summon_all(&mut script).await?;
            // Long enough for the cow to start a stroll and for the armadillo's brain to write
            // its memories (activation immunity covers the first 200 ticks without a player
            // nearby, and Alpha is near).
            script.run_ticks("run", 120).await?;
            let saved = script.saved_entity_list(&chunks()).await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(saved)
        })
        .unwrap();
    let cow = find(&before, "cow").unwrap();
    let baby = find(&before, "baby").unwrap();
    let arm = find(&before, "arm").unwrap();
    let cow_pos = pos(cow).unwrap();
    let baby_age = baby.int("Age").expect("a baby's Age");
    assert!(baby_age < 0, "Age {baby_age}");
    let keys = memory_keys(arm);
    println!("armadillo memories before: {keys:?}");
    assert!(
        arm.compound("Brain").is_some(),
        "the armadillo saved no Brain"
    );

    // Restart on the same world.
    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let (loaded, later) = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            let loaded = script.saved_entity_list(&chunks()).await?;
            script.run_ticks("after restart", 100).await?;
            let later = script.saved_entity_list(&chunks()).await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>((loaded, later))
        })
        .unwrap();

    // Walking: the cow is where it was (the server ran a few ticks before the script froze it).
    let cow_loaded = pos(find(&loaded, "cow").unwrap()).unwrap();
    let moved = (0..3)
        .map(|i| (cow_loaded[i] - cow_pos[i]).powi(2))
        .sum::<f64>()
        .sqrt();
    assert!(
        moved < 6.0,
        "the cow went from {cow_pos:?} to {cow_loaded:?}"
    );
    // Ageing: the baby is still a baby, and older by at least the ticks since the save.
    let age_loaded = find(&loaded, "baby").unwrap().int("Age").unwrap();
    assert!(
        age_loaded >= baby_age && age_loaded < 0,
        "Age {baby_age} became {age_loaded}"
    );
    let age_later = find(&later, "baby").unwrap().int("Age").unwrap();
    assert!(
        (age_later - age_loaded - 100).abs() <= 2,
        "100 more ticks moved Age from {age_loaded} to {age_later}"
    );
    // Memories: what the armadillo remembered is still remembered after loading.
    let kept = memory_keys(find(&loaded, "arm").unwrap());
    println!("armadillo memories after the load: {kept:?}");
    for key in &keys {
        assert!(
            kept.contains(key),
            "memory {key} lost: {keys:?} became {kept:?}"
        );
    }
    // And the mobs run: nobody vanished and the armadillo kept its brain.
    for tag in ["cow", "baby", "arm"] {
        let was = pos(find(&loaded, tag).unwrap()).unwrap();
        find(&later, tag)
            .with_context(|| format!("{tag} stood at {was:?} after the load"))
            .unwrap();
    }
    assert!(find(&later, "arm").unwrap().compound("Brain").is_some());
    drop(server.stop());
    drop(world);
}

/// `/summon` with NBT: the fields come back from disk.
#[test]
fn summon_with_nbt_keeps_its_fields() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let saved = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    // Night: by day the zombie may catch fire in the first tick (a random draw)
                    // and lose health in the second.
                    "time set 18000",
                    "gamemode creative Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                ])
                .await?;
            script
                .summon(
                    "zombie",
                    "zombie",
                    [3.5, -60.0, 3.5],
                    "{Tags:[\"z\"],Health:5f,IsBaby:1b,PersistenceRequired:1b,NoAI:1b,CustomName:\"Bob\",equipment:{mainhand:{id:\"minecraft:iron_sword\",count:1}}}",
                )
                .await?;
            script
                .summon(
                    "cow",
                    "cow",
                    [-3.5, -60.0, 3.5],
                    "{Tags:[\"c\"],InLove:100,PersistenceRequired:1b,NoAI:1b}",
                )
                .await?;
            script
                .summon(
                    "baby cow",
                    "cow",
                    [-3.5, -60.0, -3.5],
                    "{Tags:[\"b\"],Age:-1000,PersistenceRequired:1b,NoAI:1b}",
                )
                .await?;
            script
                .summon(
                    "skeleton",
                    "skeleton",
                    [3.5, -60.0, -3.5],
                    "{Tags:[\"s\"],NoAI:1b,PersistenceRequired:1b,Rotation:[90f,10f],equipment:{mainhand:{id:\"minecraft:bow\",count:1}}}",
                )
                .await?;
            script.steps("tick", 2).await?;
            let saved = script.saved_entity_list(&chunks()).await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(saved)
        })
        .unwrap();
    let z = find(&saved, "z").unwrap();
    assert_eq!(z.float("Health"), Some(5.0));
    assert_eq!(z.boolean("IsBaby"), Some(true));
    assert!(z.contains_key("CustomName"), "{z:?}");
    let sword = z
        .compound("equipment")
        .and_then(|e| e.compound("mainhand"))
        .and_then(|m| m.string("id"));
    assert_eq!(sword, Some("minecraft:iron_sword"));
    let c = find(&saved, "c").unwrap();
    assert!(c.int("InLove").unwrap() > 0);
    let b = find(&saved, "b").unwrap();
    assert!(b.int("Age").unwrap() < 0 && b.int("Age").unwrap() >= -1000);
    let s = find(&saved, "s").unwrap();
    assert_eq!(s.numbers("Rotation"), Some(vec![90.0, 10.0]));
    assert_eq!(s.boolean("NoAI"), Some(true));
    drop(server.stop());
}

#[test]
fn natural_spawning_needs_a_real_player_and_keeps_the_24_block_exclusion() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamerule spawn_mobs true",
                    "gamerule spawn_monsters true",
                    "gamemode spectator Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "difficulty normal",
                    "time set 18000",
                ])
                .await?;
            script.run_ticks("no eligible player", 80).await?;
            let without_player = script.saved_entity_list(&spawning_chunks()).await?;
            ensure!(
                without_player.is_empty(),
                "spectator spawned {} entities",
                without_player.len()
            );

            script.command("gamemode survival Alpha").await?;
            script.run_ticks("natural capacity", 1).await?;
            let spawned = script.saved_entity_list(&spawning_chunks()).await?;
            ensure!(!spawned.is_empty(), "no natural mob spawned with capacity");
            ensure!(
                spawned.len() <= 70,
                "monster cap exceeded: {}",
                spawned.len()
            );
            for entity in &spawned {
                let [x, y, z] = pos(entity)?;
                let distance_sq = (x - 0.5).powi(2) + (y + 60.0).powi(2) + (z - 0.5).powi(2);
                ensure!(
                    distance_sq > 24.0 * 24.0,
                    "natural mob spawned inside 24 blocks at {x},{y},{z}"
                );
            }
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

#[test]
fn despawn_hard_range_and_peaceful_removal_run_with_a_real_player() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "difficulty normal",
                ])
                .await?;
            script
                .summon(
                    "hard-range zombie",
                    "zombie",
                    [0.5, 69.0, 0.5],
                    "{Tags:[\"hard\"],NoAI:1b,NoGravity:1b}",
                )
                .await?;
            script
                .summon(
                    "persistent hard-range control",
                    "zombie",
                    [2.5, 69.0, 0.5],
                    "{Tags:[\"control\"],NoAI:1b,NoGravity:1b,PersistenceRequired:1b}",
                )
                .await?;
            script.run_ticks("hard despawn", 1).await?;
            let after_hard = script.saved_entity_list(&spawning_chunks()).await?;
            find(&after_hard, "control").context("hard-range chunk was not saved")?;
            ensure!(
                find(&after_hard, "hard").is_err(),
                "zombie beyond 128 blocks survived"
            );

            script
                .summon(
                    "persistent peaceful zombie",
                    "zombie",
                    [3.5, -60.0, 0.5],
                    "{Tags:[\"peaceful\"],PersistenceRequired:1b}",
                )
                .await?;
            let before_peaceful = script.saved_entity_list(&chunks()).await?;
            find(&before_peaceful, "peaceful")?;
            script.command("difficulty peaceful").await?;
            script.run_ticks("peaceful despawn", 1).await?;
            let after_peaceful = script.saved_entity_list(&spawning_chunks()).await?;
            ensure!(
                find(&after_peaceful, "peaceful").is_err(),
                "persistent monster survived peaceful"
            );
            ensure!(
                find(&after_peaceful, "control").is_err(),
                "persistent hard-range control survived peaceful"
            );
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

/// `/summon` refuses a type that is not summonable and a duplicate UUID, and says so.
#[test]
fn summon_refusals_are_reported() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            let bad = script
                .command("summon minecraft:zombie 0.5 -60 3.5 {Health:\"x\"")
                .await?;
            println!("malformed NBT: {bad}");
            ensure!(!bad.to_ascii_lowercase().contains("summoned"), "{bad}");
            let uuid = "[I;1,2,3,4]";
            let first = script
                .command(&format!("summon minecraft:cow 0.5 -60 3.5 {{UUID:{uuid}}}"))
                .await?;
            ensure!(first.to_ascii_lowercase().contains("summoned"), "{first}");
            let again = script
                .command(&format!("summon minecraft:cow 2.5 -60 3.5 {{UUID:{uuid}}}"))
                .await?;
            println!("duplicate UUID: {again}");
            ensure!(!again.to_ascii_lowercase().contains("summoned"), "{again}");
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

/// A spawn egg used on a block spawns its mob above the block and is consumed in survival.
#[test]
fn spawn_eggs_spawn_their_mob_and_are_consumed() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "difficulty normal",
                    "give Alpha minecraft:cow_spawn_egg 2",
                ])
                .await?;
            script.steps("settle", 2).await?;
            script
                .use_on_step_handled("egg", ALPHA, BlockPos::new(3, -61, 3), 1)
                .await?;
            script.steps("after", 2).await?;
            ensure!(spawned(&mut script).await?, "no cow spawned");
            let left = script
                .command("clear Alpha minecraft:cow_spawn_egg 0")
                .await?;
            println!("clear: {left}");
            ensure!(
                left.contains('1'),
                "one egg should be left, `clear` said {left:?}"
            );
            // The egg's cow stands on the clicked block's top face.
            let saved = script.saved_entity_list(&chunks()).await?;
            let cow = saved
                .iter()
                .find(|e| e.string("id") == Some("minecraft:cow"))
                .context("no saved cow")?;
            let p = pos(cow)?;
            ensure!(
                (p[0] - 3.5).abs() < 1.5 && (p[2] - 3.5).abs() < 1.5 && (p[1] + 60.0).abs() < 1.0,
                "the cow stands at {p:?}"
            );
            // The egg's mob is a fresh spawn: it ran `finalizeSpawn`, so it is not persistent
            // unless it was named (a persistent flag would stop its despawning).
            ensure!(
                cow.boolean("PersistenceRequired") != Some(true),
                "an egg spawn must not be persistent"
            );
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

/// Whether a cow is saved (the rendered records show entities only when asked).
async fn spawned(script: &mut TickScript<'_>) -> Result<bool> {
    let saved = script.saved_entity_list(&chunks()).await?;
    Ok(saved
        .iter()
        .any(|e| e.string("id") == Some("minecraft:cow")))
}

/// How many of `count` mobs of `kind` summoned around the origin, a dozen blocks from the
/// player (inside every activation range), moved more than a block in 600 ticks at `time`
/// after 300 ticks of settling, and their mean horizontal displacement.
fn stroll(kind: &str, count: u32, time: &str) -> (u32, f64) {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let out = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "tp Alpha 0.5 -60 12.5 0 0",
                    &format!("time set {time}"),
                ])
                .await?;
            for i in 0..count {
                let x = f64::from(i % 4) * 2.0 - 2.5;
                let z = f64::from(i / 4) * 2.0 - 0.5;
                script
                    .summon(
                        &format!("{kind} {i}"),
                        kind,
                        [x, -60.0, z],
                        &format!("{{Tags:[\"m{i}\"],PersistenceRequired:1b}}"),
                    )
                    .await?;
            }
            // Strolling mobs wander: 900 ticks took some 30 blocks from the origin (out of the
            // 4 x 4 chunks read before, so one went missing), hence 12 x 12 chunks.
            let mut wide = Vec::new();
            for x in -6..=5 {
                for z in -6..=5 {
                    wide.push(ChunkPos::new(x, z));
                }
            }
            // Past the activation range's 200-tick first-tick immunity and 100 idle ticks.
            script.run_ticks("settle", 300).await?;
            let before = script.saved_entity_list(&wide).await?;
            script.run_ticks("stroll", 600).await?;
            let after = script.saved_entity_list(&wide).await?;
            let mut moved = 0;
            let mut total = 0.0;
            for i in 0..count {
                let tag = format!("m{i}");
                let a = pos(find(&before, &tag)?)?;
                let b = pos(find(&after, &tag)?)?;
                println!("{kind} {tag}: {a:?} -> {b:?}");
                let d = (b[0] - a[0]).hypot(b[2] - a[2]);
                total += d;
                if d > 1.0 {
                    moved += 1;
                }
            }
            let mean = total / f64::from(count);
            println!("{kind}: {moved} of {count} moved more than a block, mean {mean:.2}");
            script.finish().await?;
            Ok::<_, anyhow::Error>((moved, mean))
        })
        .unwrap();
    drop(server.stop());
    out
}

/// Summoned mobs keep walking on the real server path, not only in plank-game's in-memory
/// replay: zombies and husks summoned a dozen blocks from the player still stroll after their
/// first 300 ticks, as on Paper. The world lab's mob scenarios saw them stop: with no
/// `checkDespawn`, `noActionTime` passed 100 and the stroll goals never started again.
#[test]
fn summoned_mobs_keep_strolling() {
    for kind in ["zombie", "husk"] {
        let (moved, mean) = stroll(kind, 8, "18000");
        assert!(
            moved >= 3,
            "only {moved} of 8 {kind}s moved more than a block in 600 ticks (mean {mean:.2})"
        );
    }
}

/// M11b BJ (design D11): with a real player, a bat under a ceiling wakes when Alpha is within
/// 4 blocks and keeps resting farther away; a summoned chicken jockey saves its rider inside
/// itself, and the pair comes back linked after a restart.
#[test]
fn bats_wake_near_a_player_and_jockeys_survive_a_restart() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let before = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "difficulty normal",
                    "setblock 3 -57 0 minecraft:stone",
                    "setblock 12 -57 0 minecraft:stone",
                ])
                .await?;
            script
                .summon(
                    "near bat",
                    "bat",
                    [3.5, -58.0, 0.5],
                    "{Tags:[\"near\"],BatFlags:1b}",
                )
                .await?;
            script
                .summon(
                    "far bat",
                    "bat",
                    [12.5, -58.0, 0.5],
                    "{Tags:[\"far\"],BatFlags:1b}",
                )
                .await?;
            script
                .summon(
                    "chicken jockey",
                    "chicken",
                    [6.5, -60.0, 4.5],
                    "{Tags:[\"mount\"],Passengers:[{id:\"minecraft:zombie\",IsBaby:1b,\
                     PersistenceRequired:1b,Tags:[\"rider\"]}]}",
                )
                .await?;
            script.run_ticks("bats and jockey", 3).await?;
            let saved = script.saved_entity_list(&chunks()).await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(saved)
        })
        .unwrap();
    assert_eq!(find(&before, "near").unwrap().byte("BatFlags"), Some(0));
    assert_eq!(find(&before, "far").unwrap().byte("BatFlags"), Some(1));
    let mount = find(&before, "mount").unwrap();
    assert_eq!(mount.boolean("IsChickenJockey"), Some(false));
    let riders = mount
        .list("Passengers")
        .expect("the rider is saved in its vehicle");
    let rider = riders[0].as_compound().unwrap();
    assert_eq!(rider.string("id"), Some("minecraft:zombie"));
    assert!(
        find(&before, "rider").is_err(),
        "the rider is not saved alone"
    );

    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let after = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script.run_ticks("after restart", 5).await?;
            let saved = script.saved_entity_list(&chunks()).await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(saved)
        })
        .unwrap();
    let mount = find(&after, "mount").unwrap();
    let riders = mount
        .list("Passengers")
        .expect("the rider still rides after the restart");
    assert_eq!(
        riders[0].as_compound().unwrap().string("id"),
        Some("minecraft:zombie")
    );
    assert!(find(&after, "rider").is_err());
    assert_eq!(find(&after, "far").unwrap().byte("BatFlags"), Some(1));
    drop(server.stop());
    drop(world);
}

/// M11b BT: a spawn egg sets a normal spawner's entity (clearing its potentials) and a trial
/// spawner's configs (back to `inactive`), and one aimed at a water source spawns its mob in
/// the water; each use takes one egg in survival.
#[test]
fn spawn_eggs_configure_spawners_and_spawn_in_water() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "difficulty normal",
                    SPAWNER_FOR_EGGS,
                    TRIAL_SPAWNER_FOR_EGGS,
                    "setblock 0 -61 2 minecraft:water",
                    "give Alpha minecraft:cow_spawn_egg 3",
                ])
                .await?;
            script.steps("settle", 2).await?;
            script
                .use_on_step_handled("egg on spawner", ALPHA, BlockPos::new(2, -60, -2), 1)
                .await?;
            let spawner = saved_be(&mut script, BlockPos::new(2, -60, -2))
                .await?
                .context("no spawner data")?;
            println!("spawner: {spawner:?}");
            ensure!(
                spawner
                    .compound("SpawnData")
                    .and_then(|d| d.compound("entity"))
                    .and_then(|e| e.string("id"))
                    == Some("minecraft:cow"),
                "the spawner should spawn cows: {spawner:?}"
            );
            // An operator's egg (`setEntityData`) writes into the spawn data, which is the
            // one-entry list's entry: the list follows the egg.
            ensure!(
                spawner.list("SpawnPotentials").is_some_and(|list| {
                    list.len() == 1
                        && matches!(&list[0], plank_nbt::Tag::Compound(entry)
                            if entry.compound("data").and_then(|d| d.compound("entity"))
                                .and_then(|e| e.string("id")) == Some("minecraft:cow"))
                }),
                "the potentials should hold the cow: {spawner:?}"
            );
            script
                .use_on_step_handled("egg on trial spawner", ALPHA, BlockPos::new(-2, -60, -2), 1)
                .await?;
            let trial = saved_be(&mut script, BlockPos::new(-2, -60, -2))
                .await?
                .context("no trial spawner data")?;
            println!("trial spawner: {trial:?}");
            let normal = trial
                .compound("normal_config")
                .context("an inline config")?;
            let ids: Vec<&str> = normal
                .list("spawn_potentials")
                .unwrap_or_default()
                .iter()
                .filter_map(|t| t.as_compound())
                .filter_map(|e| e.compound("data")?.compound("entity")?.string("id"))
                .collect();
            ensure!(ids == ["minecraft:cow"], "trial potentials {ids:?}");
            let inactive = saved_state(&mut script, BlockPos::new(-2, -60, -2)).await?;
            ensure!(
                inactive.contains("trial_spawner_state=inactive"),
                "trial state: {inactive}"
            );

            // Aimed 45 degrees down to the south: the ray meets the water source at z 2.
            let marks = script.begin();
            script
                .session(ALPHA)?
                .use_item(InteractionHand::MainHand, 0.0, 45.0)
                .await?;
            script.end("egg in water", &marks).await?;
            script.steps("after", 2).await?;
            let saved = script.saved_entity_list(&chunks()).await?;
            let cow = saved
                .iter()
                .find(|e| e.string("id") == Some("minecraft:cow"))
                .context("no cow spawned in the water")?;
            let p = pos(cow)?;
            ensure!(
                (p[0] - 0.5).abs() < 0.6 && (p[2] - 2.5).abs() < 0.6 && (p[1] + 61.0).abs() < 1.0,
                "the cow is at {p:?}"
            );
            let left = script
                .command("clear Alpha minecraft:cow_spawn_egg 0")
                .await?;
            println!("clear: {left}");
            ensure!(
                !left.contains('1') && !left.contains('2') && !left.contains('3'),
                "every egg was used: {left:?}"
            );
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

const SPAWNER_FOR_EGGS: &str =
    "setblock 2 -60 -2 minecraft:spawner{Delay:300s,SpawnData:{entity:{id:\"minecraft:pig\"}}}";
const TRIAL_SPAWNER_FOR_EGGS: &str = "setblock -2 -60 -2 minecraft:trial_spawner[trial_spawner_state=waiting_for_players]{normal_config:\"minecraft:trial_chamber/breeze/normal\"}";

/// M11b BT: a dispenser shoots a spawn egg's mob into the block in front and uses one egg.
#[test]
fn dispensers_spawn_spawn_egg_mobs() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    DISPENSER_WITH_EGGS,
                    "setblock 4 -59 4 minecraft:redstone_block",
                ])
                .await?;
            script.run_ticks("fire", 6).await?;
            let saved = script.saved_entity_list(&chunks()).await?;
            let cow = saved
                .iter()
                .find(|e| e.string("id") == Some("minecraft:cow"))
                .context("the dispenser spawned no cow")?;
            let p = pos(cow)?;
            ensure!(
                (p[0] - 5.5).abs() < 0.6 && (p[2] - 4.5).abs() < 0.6,
                "the cow is at {p:?}"
            );
            let records = script.saved(&chunks()).await?;
            let dispenser = saved_block_entity(&records, BlockPos::new(4, -60, 4))
                .context("no saved dispenser")?;
            let count = dispenser
                .list("Items")
                .and_then(|items| items.first())
                .and_then(|item| item.as_compound())
                .and_then(|item| item.int("count"));
            ensure!(count == Some(1), "one egg left: {dispenser:?}");
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

const DISPENSER_WITH_EGGS: &str = "setblock 4 -60 4 minecraft:dispenser[facing=east]{Items:[{Slot:0b,id:\"minecraft:cow_spawn_egg\",count:2}]}";

const TRIAL_SPAWNER: &str = "setblock 4 -60 0 minecraft:trial_spawner[trial_spawner_state=waiting_for_players]{normal_config:{total_mobs:1f,simultaneous_mobs:1f,total_mobs_added_per_player:0f,simultaneous_mobs_added_per_player:0f,ticks_between_spawn:5,spawn_potentials:[{weight:1,data:{entity:{id:\"minecraft:zombie\"}}}]}}";

/// M11b BT: a spawner keeps its delay and a trial spawner its detected players, spawned count,
/// config and state across a restart taken mid-delay and mid-trial.
#[test]
fn spawners_survive_a_restart_mid_delay_and_mid_trial() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let (delay, trial) = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 -90 0",
                    "difficulty normal",
                    "time set 18000",
                    // Trial spawners need `spawn_mobs`, which the tick setup turns off.
                    "gamerule spawn_mobs true",
                    "setblock -4 -60 0 minecraft:spawner{Delay:600s,SpawnData:{entity:{id:\"minecraft:cow\"}}}",
                    TRIAL_SPAWNER,
                ])
                .await?;
            script.run_ticks("run", 100).await?;
            let spawner = saved_be(&mut script, BlockPos::new(-4, -60, 0))
                .await?
                .context("no spawner data")?;
            let delay = i32::from(spawner.short("Delay").context("no Delay")?);
            ensure!(
                delay < 600 && delay > 400,
                "the spawner counted down to {delay}"
            );
            let trial = saved_be(&mut script, BlockPos::new(4, -60, 0))
                .await?
                .context("no trial spawner data")?;
            println!("trial before: {trial:?}");
            let active = saved_state(&mut script, BlockPos::new(4, -60, 0)).await?;
            ensure!(active.contains("trial_spawner_state=active"), "trial state: {active}");
            ensure!(
                trial
                    .list("registered_players")
                    .is_some_and(|l| l.len() == 1),
                "Alpha was detected: {trial:?}"
            );
            ensure!(
                trial.int("total_mobs_spawned") == Some(1),
                "one zombie spawned: {trial:?}"
            );
            script.finish().await?;
            Ok::<_, anyhow::Error>((delay, trial))
        })
        .unwrap();

    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA]).await?;
            let spawner = saved_be(&mut script, BlockPos::new(-4, -60, 0))
                .await?
                .context("no spawner data after the restart")?;
            let loaded = i32::from(spawner.short("Delay").context("no Delay")?);
            ensure!(
                loaded <= delay && loaded > delay - 60,
                "the delay went from {delay} to {loaded}"
            );
            let reloaded = saved_be(&mut script, BlockPos::new(4, -60, 0))
                .await?
                .context("no trial spawner data after the restart")?;
            println!("trial after: {reloaded:?}");
            ensure!(
                reloaded.list("registered_players") == trial.list("registered_players"),
                "detected players changed: {trial:?} -> {reloaded:?}"
            );
            ensure!(
                reloaded.int("total_mobs_spawned") == Some(1),
                "spawned count changed: {reloaded:?}"
            );
            ensure!(
                reloaded.compound("normal_config") == trial.compound("normal_config"),
                "config changed: {reloaded:?}"
            );
            let active = saved_state(&mut script, BlockPos::new(4, -60, 0)).await?;
            ensure!(
                active.contains("trial_spawner_state=active"),
                "trial state after the restart: {active}"
            );
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
    drop(world);
}

/// The saved block entity at `pos` (the server saves first).
async fn saved_be(script: &mut TickScript<'_>, pos: BlockPos) -> Result<Option<Compound>> {
    let records = script.saved(&chunks_of_pos(pos)).await?;
    Ok(saved_block_entity(&records, pos).cloned())
}

fn chunks_of_pos(pos: BlockPos) -> Vec<ChunkPos> {
    vec![ChunkPos::new(pos.x >> 4, pos.z >> 4)]
}

/// The saved block state at `pos` (the server saves first).
async fn saved_state(script: &mut TickScript<'_>, pos: BlockPos) -> Result<String> {
    let records = script.saved(&chunks_of_pos(pos)).await?;
    Ok(saved_block_state(&records, pos))
}
