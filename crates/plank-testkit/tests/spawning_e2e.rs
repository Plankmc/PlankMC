//! M11b SD: natural spawning, despawning and the generation clock with real bot players on an
//! in-process Plank (design D3, D7, D8; the player-dependent rules cannot be accepted from a
//! player-less unit test).
//!
//! * per-player caps: two players far apart each get their own monsters, each under the cap;
//! * spectators get no spawns;
//! * despawn: the hard range, persistence, a custom name, animals, bats and the peaceful sweep;
//! * peaceful difficulty spawns no monsters;
//! * `InhabitedTime` of the chunks around a player advances, far chunks stay at zero, and the
//!   value survives a restart;
//! * a spider jockey keeps its rider through a restart;
//! * slimes spawn naturally only in slime chunks.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^spawning_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
#![allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]

use anyhow::{Context, Result, ensure};
use plank_game::entity::mob::kinds::slime::is_slime_chunk;
use plank_nbt::Compound;
use plank_testkit::tick_cases::{
    EntityRender, Kind, TickScript, TickServer, TickSetup, entity_tags,
};
use plank_types::ChunkPos;

const ALPHA: &str = "Alpha";
const BETA: &str = "Beta";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default()
        .with_operators(&[ALPHA, BETA])
        .with_distances(12, 12)
}

fn square(cx: i32, cz: i32, radius: i32) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in cx - radius..=cx + radius {
        for z in cz - radius..=cz + radius {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

fn kind(e: &Compound) -> &str {
    e.string("id")
        .unwrap_or("?")
        .trim_start_matches("minecraft:")
}

fn tagged(saved: &[Compound], tag: &str) -> bool {
    saved
        .iter()
        .any(|e| entity_tags(e).split(',').any(|t| t == tag))
}

const MONSTERS: [&str; 10] = [
    "zombie",
    "zombie_villager",
    "skeleton",
    "creeper",
    "spider",
    "cave_spider",
    "enderman",
    "witch",
    "husk",
    "drowned",
];

fn monsters(saved: &[Compound]) -> usize {
    saved.iter().filter(|e| MONSTERS.contains(&kind(e))).count()
}

/// `n` ticks in steps of 50: a debug-build Plank with natural spawning may run slower than
/// `tick step`'s own deadline allows for one long step.
async fn advance(script: &mut TickScript<'_>, label: &str, n: u32) -> Result<()> {
    for _ in 0..n / 50 {
        script.run_ticks(label, 50).await?;
    }
    Ok(())
}

/// Night, spawning on, `players` creative and 600 blocks apart along x (the first at the
/// origin), the world empty of mobs.
async fn night(script: &mut TickScript<'_>, players: &[&str]) -> Result<()> {
    script
        .commands(&[
            "time set 18000",
            "gamerule advance_time false",
            "difficulty normal",
            "gamerule spawn_mobs true",
            "gamerule spawn_monsters true",
        ])
        .await?;
    for (i, player) in players.iter().enumerate() {
        let tp = format!("tp {player} {}.5 -60 0.5 0 0", 600 * i);
        script
            .commands(&[&format!("gamemode creative {player}"), &tp])
            .await?;
    }
    script.steps("settle", 5).await?;
    script.command("kill @e[type=!minecraft:player]").await?;
    Ok(())
}

/// Two players 600 blocks apart each get monsters of their own and neither area goes past the
/// per-player cap (70 at full simulation distance, plus the last pack).
#[test]
fn caps_are_per_player() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            night(&mut script, &[ALPHA, BETA]).await?;
            for round in 1..=4 {
                advance(&mut script, "spawning", 200).await?;
                let a = monsters(&script.saved_entity_list(&square(0, 0, 8)).await?);
                let b = monsters(&script.saved_entity_list(&square(37, 0, 8)).await?);
                println!(
                    "after {} ticks: {a} monsters around Alpha, {b} around Beta",
                    round * 200
                );
                ensure!(a <= 78 && b <= 78, "over the cap: {a} and {b}");
                if round == 4 {
                    ensure!(a >= 10 && b >= 10, "too few monsters: {a} and {b}");
                }
            }
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

/// With Alpha the only eligible player the monsters stay around Alpha: none near a spectator.
#[test]
fn spectators_get_no_spawns() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            night(&mut script, &[ALPHA, BETA]).await?;
            script.command("gamemode spectator Beta").await?;
            advance(&mut script, "spawning", 400).await?;
            let a = monsters(&script.saved_entity_list(&square(0, 0, 8)).await?);
            let b = monsters(&script.saved_entity_list(&square(37, 0, 8)).await?);
            println!("{a} monsters around Alpha, {b} around the spectator");
            ensure!(a > 0, "nothing spawned around Alpha");
            ensure!(b == 0, "{b} monsters around a spectator");
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

/// Far from every player (140 blocks) a mob goes at once unless it is persistent or an
/// animal (a `CustomName` from `/summon` keeps nothing); at 100 blocks nothing goes yet; the peaceful sweep takes monsters (persistent
/// ones too) and spares animals.
#[test]
fn despawn_ranges_persistence_names_and_peaceful() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    // Beta is far away: only the distance to the nearest player counts.
                    "gamemode creative Beta",
                    "tp Beta 0.5 -60 1000.5 0 0",
                    "difficulty normal",
                    "time set 18000",
                    "gamerule advance_time false",
                ])
                .await?;
            script.steps("settle", 5).await?;
            let cases = [
                ("far_zombie", "zombie", 140.5, ""),
                ("far_creeper", "creeper", 140.5, ""),
                ("far_slime", "slime", 140.5, ""),
                ("far_bat", "bat", 140.5, ""),
                ("far_cow", "cow", 140.5, ""),
                ("far_named", "zombie", 140.5, ",CustomName:\"Bob\""),
                ("far_persistent", "zombie", 140.5, ",PersistenceRequired:1b"),
                ("near_zombie", "zombie", 100.5, ""),
                ("near_cow", "cow", 100.5, ""),
            ];
            for (i, (tag, entity, x, extra)) in cases.iter().enumerate() {
                let z = 0.5 + 2.0 * i as f64;
                // Alpha is too far to see the spawn: the answer is what counts.
                let _ = script
                    .summon(
                        tag,
                        entity,
                        [*x, -60.0, z],
                        &format!("{{Tags:[\"{tag}\"]{extra}}}"),
                    )
                    .await;
            }
            script.run_ticks("hard range", 5).await?;
            let chunks: Vec<ChunkPos> = (5..=10)
                .flat_map(|x| (-1..=2).map(move |z| ChunkPos::new(x, z)))
                .collect();
            let saved = script.saved_entity_list(&chunks).await?;
            // A `CustomName` is not persistence (Paper removes the named zombie too).
            for gone in [
                "far_zombie",
                "far_creeper",
                "far_slime",
                "far_bat",
                "far_named",
            ] {
                ensure!(!tagged(&saved, gone), "{gone} survived beyond 128 blocks");
            }
            for stays in ["far_cow", "far_persistent", "near_zombie", "near_cow"] {
                ensure!(tagged(&saved, stays), "{stays} was removed");
            }

            // Peaceful: monsters go, persistent and named included; the cows stay.
            script.command("difficulty peaceful").await?;
            script.run_ticks("peaceful", 5).await?;
            let saved = script.saved_entity_list(&chunks).await?;
            for gone in ["far_persistent", "near_zombie"] {
                ensure!(!tagged(&saved, gone), "{gone} survived peaceful");
            }
            for stays in ["far_cow", "near_cow"] {
                ensure!(tagged(&saved, stays), "{stays} was removed by peaceful");
            }
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

/// Peaceful difficulty spawns no monsters in 300 ticks at night.
#[test]
fn peaceful_spawns_no_monsters() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            night(&mut script, &[ALPHA]).await?;
            script.command("difficulty peaceful").await?;
            advance(&mut script, "peaceful", 300).await?;
            let saved = script.saved_entity_list(&square(0, 0, 8)).await?;
            ensure!(
                monsters(&saved) == 0,
                "{} monsters in peaceful",
                monsters(&saved)
            );
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    drop(server.stop());
}

/// `InhabitedTime` of `chunk` as the stopped server left it in `world` (a chunk's counter does
/// not make it dirty: it is written when the chunk is saved at the stop).
fn inhabited(world: &std::path::Path, chunk: ChunkPos) -> i64 {
    let dir = world.join("dimensions/minecraft/overworld/region");
    plank_testkit::world_scan::chunk_records(&dir)
        .unwrap()
        .get(&chunk)
        .and_then(plank_testkit::world_scan::ChunkRecord::nbt)
        .and_then(|n| n.long("InhabitedTime"))
        .unwrap_or(-1)
}

/// The chunks inside a player's simulation distance (6 here) collect `InhabitedTime` once per
/// tick, chunks that are only loaded do not, and a restart keeps the value.
fn inhabited_case(spawn_mobs: bool) {
    let setup = || setup().with_distances(12, 6);
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let rule = format!("gamerule spawn_mobs {spawn_mobs}");
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "gamemode creative Beta",
                    "tp Beta 0.5 -60 1000.5 0 0",
                    rule.as_str(),
                ])
                .await?;
            script.steps("settle", 3).await?;
            advance(&mut script, "inhabited", 200).await?;
            // A block change at the end makes each chunk worth saving at the stop (the counter
            // alone does not mark a chunk unsaved).
            script
                .commands(&[
                    "setblock 3 -55 3 minecraft:stone",
                    "setblock 83 -55 3 minecraft:stone",
                    "setblock 147 -55 3 minecraft:stone",
                ])
                .await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    let world = server.stop().unwrap();
    let near = inhabited(world.path(), ChunkPos::new(0, 0));
    let edge = inhabited(world.path(), ChunkPos::new(5, 0));
    let far = inhabited(world.path(), ChunkPos::new(9, 0));
    println!("InhabitedTime: near {near}, edge {edge}, loaded but beyond simulation {far}");
    if spawn_mobs {
        assert!(near >= 180, "the chunk under the player collected {near}");
        assert!(
            edge >= 180,
            "a chunk inside the simulation distance collected {edge}"
        );
    } else {
        // The clock runs with the spawn pass: with `spawn_mobs` off no chunk ages, on Paper
        // too (the differential `inhabited_time_follows_players` shows the same 0).
        assert!(
            near == 0 && edge == 0,
            "aged with spawn_mobs off: {near} {edge}"
        );
    }
    assert!(
        far == 0,
        "a chunk beyond the simulation distance collected {far}"
    );
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            script.run_ticks("after restart", 20).await?;
            script.command("setblock 3 -55 4 minecraft:stone").await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(())
        })
        .unwrap();
    let world2 = server.stop().unwrap();
    let later = inhabited(world2.path(), ChunkPos::new(0, 0));
    assert!(later >= near, "the value went from {near} back to {later}");
    drop(world);
    drop(world2);
}

#[test]
fn inhabited_time_is_collected_saved_and_kept() {
    inhabited_case(true);
}

/// With `spawn_mobs` off nothing ages, on Paper too (see `inhabited_case`).
#[test]
fn inhabited_time_waits_for_the_spawn_rule() {
    inhabited_case(false);
}

/// A spider jockey (a spider with a skeleton rider) saves as one vehicle with its passenger
/// and still has the rider after a restart.
#[test]
fn spider_jockey_survives_a_restart() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let chunks = square(0, 0, 1);
    let before = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "tp Alpha 0.5 -60 0.5 0 0",
                    "difficulty normal",
                    "time set 6000",
                ])
                .await?;
            script
                .summon(
                    "jockey",
                    "spider",
                    [6.5, -60.0, 4.5],
                    "{Tags:[\"mount\"],PersistenceRequired:1b,Passengers:[{id:\"minecraft:skeleton\",\
                     PersistenceRequired:1b,Tags:[\"rider\"]}]}",
                )
                .await?;
            script.run_ticks("jockey", 20).await?;
            let saved = script.saved_entity_list(&chunks).await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(saved)
        })
        .unwrap();
    let mount = before
        .iter()
        .find(|e| entity_tags(e).contains("mount"))
        .expect("the spider is saved");
    let riders = mount
        .list("Passengers")
        .expect("the rider is saved in its vehicle");
    assert_eq!(
        riders[0].as_compound().unwrap().string("id"),
        Some("minecraft:skeleton")
    );
    assert!(!tagged(&before, "rider"), "the rider is saved alone too");
    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let after = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            script.run_ticks("after restart", 20).await?;
            let saved = script.saved_entity_list(&chunks).await?;
            script.finish().await?;
            Ok::<_, anyhow::Error>(saved)
        })
        .unwrap();
    let mount = after
        .iter()
        .find(|e| entity_tags(e).contains("mount"))
        .expect("the spider is back");
    let riders = mount.list("Passengers").expect("the rider still rides");
    assert_eq!(
        riders[0].as_compound().unwrap().string("id"),
        Some("minecraft:skeleton")
    );
    drop(server.stop());
    drop(world);
}

/// Whether a first-seen slime position is where a natural spawn puts it: the centre of a
/// block, on the block's top. A slime first seen anywhere else has moved since it spawned
/// (the tracker runs after the entity tick, and a slime that spawned beyond the tracking range
/// is immune for its first 200 ticks and can bounce into view), so that position's chunk is
/// not the chunk it spawned in.
fn at_spawn([x, y, z]: [f64; 3]) -> bool {
    #[allow(
        clippy::float_cmp,
        reason = "a spawn position is an exact block centre, not a measured value"
    )]
    {
        x.fract().abs() == 0.5 && z.fract().abs() == 0.5 && y.fract() == 0.0
    }
}

/// Natural slimes appear only in slime chunks (the seed formula), and some appear. The mobs
/// are cleared every 40 ticks so the monster cap never stops the attempts (a slime needs a
/// slime chunk, a one in ten roll and a dark enough spot: rare). A slime is judged where Alpha
/// first sees it (its spawn position, in the window of the tick that spawned it), which is
/// only a spawn position when [`at_spawn`] holds.
///
/// Before the clear every slime is shrunk to the smallest size, which never splits: a dying
/// larger slime spawns its halves at its death spot (possibly outside a slime chunk, and their
/// spawn packets can arrive after the kill's settle under load), and those are not natural
/// spawns.
#[test]
fn slimes_spawn_only_in_slime_chunks() {
    let server = TickServer::start(Kind::Plank, &setup().with_distances(8, 8)).unwrap();
    let (seed, slimes) = runtime()
        .block_on(async {
            let mut script = TickScript::start(&server, &[ALPHA, BETA]).await?;
            script.set_entities(EntityRender::PROJECTILES);
            night(&mut script, &[ALPHA]).await?;
            let answer = script.command("seed").await?;
            let seed: i64 = answer
                .split(|c: char| !c.is_ascii_digit() && c != '-')
                .filter_map(|t| t.parse().ok())
                .next_back()
                .with_context(|| format!("`seed` answered {answer:?}"))?;
            println!("world seed {seed}");
            let mut all: Vec<[f64; 3]> = Vec::new();
            for _ in 0..50 {
                let record = script.run_ticks("spawning", 40).await?;
                for line in record.lines(ALPHA) {
                    if line.starts_with("add_entity") && line.contains(" slime ") {
                        println!("{line}");
                        let at = line.split(" at (").nth(1).unwrap_or("");
                        let n: Vec<f64> = at
                            .split(')')
                            .next()
                            .unwrap_or("")
                            .split(',')
                            .filter_map(|v| v.trim().parse().ok())
                            .collect();
                        ensure!(n.len() == 3, "cannot read the position of `{line}`");
                        all.push([n[0], n[1], n[2]]);
                    }
                }
                script
                    .command(
                        "execute as @e[type=minecraft:slime] run data merge entity @s {Size:0}",
                    )
                    .await?;
                script.command("kill @e[type=!minecraft:player]").await?;
            }
            script.finish().await?;
            Ok::<_, anyhow::Error>((seed, all))
        })
        .unwrap();
    println!("{} slimes seen in 2000 ticks", slimes.len());
    assert!(!slimes.is_empty(), "no slime spawned in 2000 ticks");
    let spawns: Vec<[f64; 3]> = slimes.iter().copied().filter(|p| at_spawn(*p)).collect();
    assert!(
        !spawns.is_empty(),
        "none of the {} slimes was first seen at a spawn position: the chunk check would be vacuous",
        slimes.len()
    );
    let outside: Vec<String> = spawns
        .iter()
        .filter(|[x, _, z]| {
            let chunk = ChunkPos::new((x.floor() as i32) >> 4, (z.floor() as i32) >> 4);
            !is_slime_chunk(seed, chunk)
        })
        .map(|[x, y, z]| format!("({x:.1}, {y:.1}, {z:.1})"))
        .collect();
    assert!(
        outside.is_empty(),
        "{} of {} slimes stand outside slime chunks of seed {seed}: {outside:?} ({} seen)",
        outside.len(),
        spawns.len(),
        slimes.len()
    );
    drop(server.stop());
}
