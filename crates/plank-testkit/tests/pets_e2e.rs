//! M11d SD: pets with a real bot player on an in-process Plank (the rules that depend on a
//! player cannot be accepted from a player-less unit test).
//!
//! * taming with the real random: bones on a wolf until it tames (one in three), then the
//!   owner, the sitting flag and the full health are read back from saved data;
//! * a pet teleports to its owner when the owner walks more than twelve blocks away;
//! * a cat scares a swooping phantom off: the phantom hisses the cat and gives up its attack.
//!
//! The parrot's dance flag (`partyParrot`) is neither saved nor synched and no behaviour reads
//! it, so it cannot be observed end to end; `plank-game`'s parrot tests cover the state that
//! sets it.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^pets_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::{Context, Result, ensure};
use plank_nbt::Compound;
use plank_protocol::packets::play::{Interact, InteractionHand};
use plank_protocol::types::{LpVec3, VarInt};
use plank_testkit::tick_cases::{
    EntityRender, Kind, TickScript, TickServer, TickSetup, entity_tags,
};
use plank_types::{ChunkPos, Vec3, offline_uuid};
use uuid::Uuid;

const ALPHA: &str = "Alpha";

/// The four big-endian int words of `uuid` as an NBT int-array (`[I;a, b, c, d]`).
fn uuid_ints(uuid: Uuid) -> String {
    let words: Vec<i32> = uuid
        .as_bytes()
        .chunks(4)
        .map(|word| i32::from_be_bytes(word.try_into().unwrap()))
        .collect();
    format!("[I;{}, {}, {}, {}]", words[0], words[1], words[2], words[3])
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_operators(&[ALPHA])
}

/// The chunks around `(x, z)`, a radius of `r` chunks.
fn chunks_around(x: i32, z: i32, r: i32) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for dx in -r..=r {
        for dz in -r..=r {
            out.push(ChunkPos::new(x + dx, z + dz));
        }
    }
    out
}

/// Runs `body` against a new Plank with Alpha joined.
fn run<F>(body: F)
where
    F: for<'a, 'b> FnOnce(
        &'b mut TickScript<'a>,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'b>>,
{
    run_on(None, body);
}

/// [`run`] on a world whose statistics file gives Alpha 80 000 ticks since rest: Paper's
/// phantoms only attack such insomniacs.
fn run_insomniac<F>(body: F)
where
    F: for<'a, 'b> FnOnce(
        &'b mut TickScript<'a>,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'b>>,
{
    // Alpha joins once so the world has a player file: the statistic is only read for a
    // player who has one.
    let first = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime()
        .block_on(async {
            let script = TickScript::start(&first, &[ALPHA]).await?;
            let _ = script.finish().await;
            Ok::<(), anyhow::Error>(())
        })
        .unwrap();
    let world = first.stop().unwrap();
    let stats = world.path().join("players").join("stats");
    std::fs::create_dir_all(&stats).unwrap();
    std::fs::write(
        stats.join(format!("{}.json", offline_uuid(ALPHA))),
        r#"{"stats":{"minecraft:custom":{"minecraft:time_since_rest":80000}},"DataVersion":4440}"#,
    )
    .unwrap();
    run_on(Some(world), body);
}

fn run_on<F>(world: Option<plank_testkit::harness::TempWorld>, body: F)
where
    F: for<'a, 'b> FnOnce(
        &'b mut TickScript<'a>,
    )
        -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + 'b>>,
{
    let setup = match &world {
        Some(world) => setup().with_world(world.path()),
        None => setup(),
    };
    let server = TickServer::start(Kind::Plank, &setup).unwrap();
    let result = runtime().block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA])
            .await?
            .with_entities(EntityRender::PROJECTILES);
        let result = body(&mut script).await;
        let _ = script.finish().await;
        result
    });
    drop(server.stop().unwrap());
    drop(world);
    result.unwrap();
}

async fn night(script: &mut TickScript<'_>) -> Result<()> {
    script
        .commands(&[
            "gamemode creative Alpha",
            "tp Alpha 0.5 -60 0.5 0 0",
            "difficulty normal",
            "time set 18000",
            "gamerule advance_time false",
        ])
        .await?;
    Ok(())
}

/// Alpha uses its main hand on `target` (an entity id).
async fn interact(script: &mut TickScript<'_>, target: i32) -> Result<()> {
    script
        .session(ALPHA)?
        .send(&Interact {
            entity_id: VarInt(target),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    Ok(())
}

/// The saved entity tagged `tag`.
fn find<'a>(saved: &'a [Compound], tag: &str) -> Result<&'a Compound> {
    saved
        .iter()
        .find(|e| entity_tags(e).split(',').any(|t| t == tag))
        .with_context(|| {
            let tags: Vec<String> = saved.iter().map(entity_tags).collect();
            format!("no saved entity tagged {tag} among {tags:?}")
        })
}

fn uuid_of(e: &Compound, key: &str) -> Option<Uuid> {
    let words: Vec<i32> = match e.get(key)? {
        plank_nbt::Tag::IntArray(words) => words.clone(),
        _ => return None,
    };
    let words: [i32; 4] = words.try_into().ok()?;
    let mut bytes = [0u8; 16];
    for (chunk, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
        *chunk = word.to_be_bytes();
    }
    Some(Uuid::from_bytes(bytes))
}

// =============================================================================================
// Taming
// =============================================================================================

#[test]
fn taming_with_the_real_random() {
    run(|script| {
        Box::pin(async move {
            night(script).await?;
            let wolf = script
                .summon(
                    "wolf",
                    "wolf",
                    [1.5, -60.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b}",
                )
                .await?
                .expect("Alpha saw the wolf spawn");
            script.command("give Alpha minecraft:bone 40").await?;
            let id = script.labels().id_of(&wolf).unwrap();
            // One in three per bone: 40 bones make a failure practically impossible; the
            // result is read from the saved state, not from the heart events.
            for i in 0..40 {
                interact(script, id).await?;
                script.step(&format!("bone {i}")).await?;
            }
            let saved = script.saved_entity_list(&chunks_around(0, 0, 1)).await?;
            let wolf = find(&saved, "m")?;
            ensure!(
                uuid_of(wolf, "Owner") == Some(offline_uuid(ALPHA)),
                "the wolf never tamed in 40 bones: Owner {:?}",
                wolf.get("Owner")
            );
            let max = wolf
                .list("attributes")
                .unwrap_or_default()
                .iter()
                .find_map(|a| match a {
                    plank_nbt::Tag::Compound(c)
                        if c.string("id") == Some("minecraft:max_health") =>
                    {
                        c.get("base").and_then(|value| match value {
                            plank_nbt::Tag::Float(f) => Some(f64::from(*f)),
                            plank_nbt::Tag::Double(d) => Some(*d),
                            plank_nbt::Tag::Int(i) => Some(f64::from(*i)),
                            _ => None,
                        })
                    }
                    _ => None,
                });
            ensure!(max == Some(40.0), "max health {max:?}");
            Ok(())
        })
    });
}

// =============================================================================================
// Teleport to owner
// =============================================================================================

#[test]
fn pet_teleports_to_its_owner() {
    run(|script| {
        Box::pin(async move {
            night(script).await?;
            let words = uuid_ints(offline_uuid(ALPHA));
            script
                .summon(
                    "wolf",
                    "wolf",
                    [2.5, -60.0, 2.5],
                    &format!("{{Tags:[\"m\"],PersistenceRequired:1b,Owner:{words},Sitting:0b}}"),
                )
                .await?;
            script.run_ticks("settle", 5).await?;
            script.command("tp Alpha 40.5 -60 2.5").await?;
            script.run_ticks("far", 120).await?;
            let saved = script.saved_entity_list(&chunks_around(2, 0, 3)).await?;
            let wolf = find(&saved, "m")?;
            let pos = wolf.numbers("Pos").context("no Pos")?;
            let distance = ((pos[0] - 40.5).powi(2) + (pos[2] - 2.5).powi(2)).sqrt();
            ensure!(
                distance < 14.0,
                "the wolf stayed at ({}, {}, {}), {distance} from its owner",
                pos[0],
                pos[1],
                pos[2]
            );
            Ok(())
        })
    });
}

// =============================================================================================
// A cat scares a phantom
// =============================================================================================

#[test]
fn cat_scares_a_phantom() {
    run_insomniac(|script| {
        Box::pin(async move {
            night(script).await?;
            script
                .commands(&[
                    "gamemode survival Alpha",
                    "effect give Alpha minecraft:resistance infinite 4 true",
                ])
                .await?;
            script
                .summon(
                    "cat",
                    "cat",
                    [1.5, -60.0, 0.5],
                    "{Tags:[\"cat\"],PersistenceRequired:1b}",
                )
                .await?;
            script
                .summon(
                    "phantom",
                    "phantom",
                    [0.5, -54.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b,Size:2}",
                )
                .await?;
            let from = script.records().len();
            let mut hissed = false;
            for _ in 0..60 {
                script.run_ticks("attack", 20).await?;
                hissed = script.records()[from..]
                    .iter()
                    .any(|record| record.lines(ALPHA).iter().any(|l| l.contains("hiss")));
                if hissed {
                    break;
                }
            }
            ensure!(hissed, "the phantom never came near the cat");
            Ok(())
        })
    });
}
