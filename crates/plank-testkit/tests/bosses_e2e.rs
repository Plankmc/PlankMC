//! M11c2 SD: the bosses with a real bot player on an in-process Plank (M11c2 plan section 4.3).
//!
//! The rules that need a client are checked here: the boss bar packets (`boss_event`, decoded
//! from the raw trace) of a wither built by Alpha, and of the end dragon fight Alpha enters,
//! destroys the crystals of and ends.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^bosses_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::future::Future;
use std::pin::Pin;

use anyhow::{Result, ensure};
use plank_protocol::decode_exact;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::play::{
    AddEntity, Attack, BossBarColor, BossEvent, BossEventOperation, Punch,
};
use plank_protocol::types::VarInt;
use plank_testkit::tick_cases::{EntityRender, Kind, TickScript, TickServer, TickSetup};
use plank_types::BlockPos;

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

/// Runs `body` against a new Plank with Alpha joined.
fn run<F>(setup: &TickSetup, body: F)
where
    F: for<'a, 'b> FnOnce(&'b mut TickScript<'a>) -> Pin<Box<dyn Future<Output = Result<()>> + 'b>>,
{
    let server = TickServer::start(Kind::Plank, setup).unwrap();
    let result = runtime().block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA])
            .await?
            .with_entities(EntityRender::PROJECTILES);
        let result = body(&mut script).await;
        let _ = script.finish().await;
        result
    });
    drop(server.stop().unwrap());
    result.unwrap();
}

/// The boss bar operations Alpha received since record `from`, decoded from the raw trace.
fn boss_events(script: &TickScript<'_>, from: usize) -> Vec<BossEventOperation> {
    let Some(player) = script.players().iter().find(|p| p.name == ALPHA) else {
        return Vec::new();
    };
    let packets = &player.session.trace().packets;
    let mut out = Vec::new();
    for record in &script.records()[from..] {
        let Some(step) = record.players.iter().find(|p| p.name == ALPHA) else {
            continue;
        };
        for packet in packets.get(step.start..step.end).unwrap_or_default() {
            if packet.id != cb::BOSS_EVENT {
                continue;
            }
            if let Ok(event) = decode_exact::<BossEvent>(packet.body.as_slice()) {
                out.push(event.operation);
            }
        }
    }
    out
}

/// The add operation of a bar whose name mentions `name`.
fn added(ops: &[BossEventOperation], name: &str) -> Option<(String, f32, BossBarColor)> {
    ops.iter().find_map(|op| match op {
        BossEventOperation::Add {
            name: title,
            progress,
            color,
            ..
        } => {
            let text = title.to_plain_string();
            text.contains(name).then_some((text, *progress, *color))
        }
        _ => None,
    })
}

/// The entities of `kind` the client was sent (id, position).
fn spawned(script: &TickScript<'_>, kind: &str) -> Vec<(i32, [f64; 3])> {
    let want = plank_data::entities::entity_type_id(kind).expect("a known entity type");
    let mut out = Vec::new();
    for packet in &script.players()[0].session.trace().packets {
        if packet.id != cb::ADD_ENTITY {
            continue;
        }
        if let Ok(add) = decode_exact::<AddEntity>(packet.body.as_slice())
            && add.entity_type.0 == i32::from(want)
        {
            out.push((add.entity_id.0, [add.x, add.y, add.z]));
        }
    }
    out
}

/// Whether the client was told entity `id` was removed.
fn removed(script: &TickScript<'_>, id: i32) -> bool {
    script.players()[0]
        .session
        .trace()
        .packets
        .iter()
        .filter(|packet| packet.id == cb::REMOVE_ENTITIES)
        .any(|packet| {
            decode_exact::<plank_protocol::packets::play::RemoveEntities>(packet.body.as_slice())
                .is_ok_and(|r| r.entity_ids.iter().any(|e| e.0 == id))
        })
}

/// Alpha punches entity `id`.
async fn punch(script: &mut TickScript<'_>, id: i32) -> Result<()> {
    let session = script.session(ALPHA)?;
    session
        .send(&Attack {
            entity_id: VarInt(id),
        })
        .await?;
    session.send(&Punch).await?;
    Ok(())
}

// =============================================================================================
// Wither
// =============================================================================================

/// Alpha builds a wither out of soul sand and three skulls (a player's placement is what
/// checks the pattern) and its boss bar is added with progress updates.
#[test]
fn wither_boss_bar() {
    run(&setup(), |script| {
        Box::pin(async move {
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "tp Alpha 3.5 -60 3.5 0 0",
                    "setblock 4 -60 2 minecraft:soul_sand",
                    "setblock 3 -59 2 minecraft:soul_sand",
                    "setblock 4 -59 2 minecraft:soul_sand",
                    "setblock 5 -59 2 minecraft:soul_sand",
                    "give Alpha minecraft:wither_skeleton_skull 3",
                ])
                .await?;
            script.run_ticks("settle", 2).await?;
            let from = script.records().len();
            for x in 3..=5 {
                script
                    .use_on_step_handled(&format!("skull {x}"), ALPHA, BlockPos::new(x, -59, 2), 1)
                    .await?;
            }
            script.run_ticks("charge", 40).await?;
            let ops = boss_events(script, from);
            let Some((title, progress, color)) = added(&ops, "wither") else {
                panic!("no wither boss bar was added: {ops:?}");
            };
            ensure!(color == BossBarColor::Purple, "wither bar color {color:?}");
            ensure!(progress < 0.1, "wither bar starts at {progress}");
            ensure!(
                ops.iter()
                    .any(|op| matches!(op, BossEventOperation::UpdateProgress(_))),
                "no charge progress updates: {ops:?}"
            );
            ensure!(
                spawned(script, "minecraft:wither").len() == 1,
                "the wither was not spawned"
            );
            ensure!(title.contains("wither"), "wither bar title {title:?}");
            script.command("kill @e[type=minecraft:wither]").await?;
            Ok(())
        })
    });
}

// =============================================================================================
// Dragon
// =============================================================================================

/// The fight's settings: the nether and the end loaded, all three levels flat, and a view
/// distance that holds the dragon's whole flight ring (radius 60).
fn end_setup() -> TickSetup {
    setup()
        .with_distances(10, 10)
        .with_dimensions("minecraft:flat_all_dimensions")
}

/// Alpha enters the end (the fight's boss bar is added), destroys three end crystals it
/// summoned and the dragon is killed: the bar is removed.
#[test]
fn dragon_fight_boss_bar() {
    run(&end_setup(), |script| {
        Box::pin(async move {
            script
                .commands(&[
                    "gamemode creative Alpha",
                    "execute in minecraft:the_end run gamerule spawn_monsters false",
                    "execute in minecraft:the_end run gamerule spawn_mobs false",
                    "execute in minecraft:the_end run gamerule mob_drops false",
                    "time set 18000",
                ])
                .await?;
            let from = script.records().len();
            script
                .command("execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0")
                .await?;
            script.run_ticks("arrival", 80).await?;
            let ops = boss_events(script, from);
            let Some((title, progress, color)) = added(&ops, "ender_dragon") else {
                panic!("no dragon boss bar was added: {ops:?}");
            };
            ensure!(color == BossBarColor::Pink, "dragon bar color {color:?}");
            ensure!(progress <= 1.0, "dragon bar progress {progress}");
            ensure!(title.contains("ender_dragon"), "dragon bar title {title:?}");
            ensure!(
                !spawned(script, "minecraft:ender_dragon").is_empty(),
                "the dragon was not spawned"
            );

            // Three crystals beside Alpha (relative to its position: the end's build height
            // is not the overworld's), each destroyed by a punch.
            for _ in 0..3 {
                script
                    .command("execute at Alpha run summon minecraft:end_crystal ~1 ~ ~1")
                    .await?;
            }
            let crystals = spawned(script, "minecraft:end_crystal");
            ensure!(crystals.len() >= 3, "{} crystals spawned", crystals.len());
            let ids: Vec<i32> = crystals.iter().map(|(id, _)| *id).collect();
            for id in &ids {
                punch(script, *id).await?;
            }
            script.run_ticks("burst", 5).await?;
            for id in ids {
                ensure!(removed(script, id), "crystal {id} was not destroyed");
            }

            // A real killing blow (a player-caused damage), not `/kill`: the dying phase
            // signals the fight, which hides the bar. The dragon first flies to the podium
            // (its death phase sets health 1 until it is there), then the 200-tick animation
            // runs, so the remove is waited for. The parts share its type, so the selector
            // takes the nearest one (a part hit routes to the parent).
            let answer = script
                .command(
                    "damage @e[type=minecraft:ender_dragon,limit=1] 1000 minecraft:player_attack by Alpha",
                )
                .await?;
            let mut ops = Vec::new();
            for _ in 0..10 {
                script.run_ticks("dying", 100).await?;
                ops = boss_events(script, from);
                if ops
                    .iter()
                    .any(|op| matches!(op, BossEventOperation::Remove))
                {
                    break;
                }
            }
            ensure!(
                ops.iter()
                    .any(|op| matches!(op, BossEventOperation::Remove)),
                "the dragon bar was never removed (damage answered {answer:?}): {ops:?}"
            );
            Ok(())
        })
    });
}

/// A 26.4 script steps one tick at a time after a dimension change: the `ticking_step`
/// delimiter must arrive in the new dimension too.
#[test]
fn steps_after_a_dimension_change_26_4() {
    let mut setup = end_setup();
    setup.version = plank_data::GameVersion::V26_4;
    run(&setup, |script| {
        Box::pin(async move {
            script.command("gamemode creative Alpha").await?;
            script
                .command("execute in minecraft:the_end run tp Alpha 10.5 80.0 10.5 0 0")
                .await?;
            script
                .settle_chunks(std::time::Duration::from_secs(1))
                .await?;
            script.step("after the dimension change").await?;
            Ok(())
        })
    });
}
