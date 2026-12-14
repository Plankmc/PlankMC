//! M11c1 SD: the new hostile mobs with a real bot player on an in-process Plank (the rules that
//! depend on a player cannot be accepted from a player-less unit test).
//!
//! * the gold rule: a piglin attacks a bare player and leaves one in golden armour alone;
//! * bartering: gold thrown at an adult piglin comes back as another item;
//! * Channeling: a trident with the enchantment strikes a mob in a thunderstorm;
//! * the elder guardian's curse reaches a survival player;
//! * an illusioner blinds a survival player.
//!
//! The phantom spawner (it reads the player's statistics) and the patrol spawner (a delay in
//! the world settings) are covered by `plank-game`'s and the app's unit tests.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^hostiles_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::{Result, ensure};
use plank_nbt::Compound;
use plank_testkit::tick_cases::{EntityRender, Kind, TickScript, TickServer, TickSetup};
use plank_types::ChunkPos;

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

fn chunks() -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in -1..=0 {
        for z in -1..=0 {
            out.push(ChunkPos::new(x, z));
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
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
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

/// Whether any line Alpha received since record `from` contains `needle`.
fn heard(script: &TickScript<'_>, from: usize, needle: &str) -> bool {
    script.records()[from..]
        .iter()
        .any(|r| r.lines(ALPHA).iter().any(|l| l.contains(needle)))
}

/// The distinct lines Alpha received since record `from` (for a failure message), without
/// ticks, movements and ambient sounds.
fn seen(script: &TickScript<'_>, from: usize) -> String {
    let mut lines: Vec<String> = script.records()[from..]
        .iter()
        .flat_map(|r| r.lines(ALPHA).iter().cloned())
        .filter(|l| {
            !l.starts_with("~tick~")
                && !l.starts_with("move ")
                && !l.starts_with("motion ")
                && !l.starts_with("entity_data @")
                && !l.contains("ambient")
        })
        .collect();
    lines.sort();
    lines.dedup();
    lines.truncate(40);
    lines.join(
        "
",
    )
}

async fn night_survival(script: &mut TickScript<'_>) -> Result<()> {
    script
        .commands(&[
            "gamemode survival Alpha",
            "tp Alpha 0.5 -60 0.5 0 0",
            "difficulty normal",
            "time set 18000",
            "gamerule advance_time false",
        ])
        .await?;
    Ok(())
}

const PIGLIN: &str = "{Tags:[\"m\"],PersistenceRequired:1b,IsBaby:0b,equipment:{mainhand:{id:\"minecraft:golden_sword\",count:1}}}";

/// A piglin hunts a bare player. (The other half of the rule, a golden helmet making the
/// piglin leave the player alone, needs `/item replace`, which Plank does not have yet.)
#[test]
fn gold_rule_bare_player_is_hunted() {
    run(|script| {
        Box::pin(async move {
            night_survival(script).await?;
            script
                .summon("guard", "piglin", [0.5, -60.0, 4.5], PIGLIN)
                .await?;
            let from = script.records().len();
            script.run_ticks("hunt", 200).await?;
            ensure!(
                heard(script, from, "damage_event @Alpha"),
                "a piglin never hit a bare player:
{}",
                seen(script, from)
            );
            Ok(())
        })
    });
}

/// Gold at the feet of an adult piglin is admired, then answered with another item.
#[test]
fn barter() {
    run(|script| {
        Box::pin(async move {
            night_survival(script).await?;
            script
                .summon("barterer", "piglin", [2.5, -60.0, 2.5], PIGLIN)
                .await?;
            script.run_ticks("settle", 5).await?;
            script
                .command("summon minecraft:item 2.5 -60 2.5 {Item:{id:\"minecraft:gold_ingot\",count:1},PickupDelay:0s}")
                .await?;
            script.run_ticks("admire and throw", 250).await?;
            let saved = script.saved_entity_list(&chunks()).await?;
            let items: Vec<&Compound> = saved
                .iter()
                .filter(|e| e.string("id") == Some("minecraft:item"))
                .collect();
            ensure!(!items.is_empty(), "no item came back from the barter");
            ensure!(
                items
                    .iter()
                    .all(|e| e.compound("Item").and_then(|i| i.string("id"))
                        != Some("minecraft:gold_ingot")),
                "the gold ingot was not taken"
            );
            Ok(())
        })
    });
}

/// A Channeling trident hitting a mob in a thunderstorm calls a bolt.
#[test]
fn channeling() {
    run(|script| {
        Box::pin(async move {
            night_survival(script).await?;
            script
                .commands(&["gamerule advance_weather true", "weather thunder 100000"])
                .await?;
            // `isThundering` needs a thunder level above 0.9, which takes 90 ticks.
            script.run_ticks("storm", 100).await?;
            script
                .summon(
                    "target",
                    "zombie",
                    [3.5, -60.0, 0.5],
                    "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Health:100f,attributes:[{id:\"minecraft:max_health\",base:100.0}]}",
                )
                .await?;
            let from = script.records().len();
            script
                .command_step("trident", "summon minecraft:trident 3.5 -57 0.5 {Motion:[0.0d,-1.0d,0.0d],item:{id:\"minecraft:trident\",count:1,components:{\"minecraft:enchantments\":{\"minecraft:channeling\":1}}}}")
                .await?;
            script.run_ticks("throw", 20).await?;
            ensure!(
                heard(script, from, "lightning_bolt"),
                "no lightning bolt after the trident hit:
{}",
                seen(script, from)
            );
            Ok(())
        })
    });
}

/// An elder guardian curses a survival player within a period of 1200 ticks.
#[test]
fn elder_curse() {
    run(|script| {
        Box::pin(async move {
            night_survival(script).await?;
            script
                .command("effect give Alpha minecraft:resistance infinite 4 true")
                .await?;
            script
                .command("summon minecraft:elder_guardian 6.5 -60 0.5 {Tags:[\"m\"],PersistenceRequired:1b}")
                .await?;
            let from = script.records().len();
            for _ in 0..13 {
                // The guardian swims away at random; keep it inside the curse's 50-block reach
                // so the periodic curse (every 1200 ticks) lands instead of missing.
                script
                    .command("tp @e[type=minecraft:elder_guardian] 6.5 -60 0.5")
                    .await?;
                script.run_ticks("curse", 100).await?;
            }
            ensure!(
                heard(script, from, "elder_guardian.curse") || heard(script, from, "game_event 10"),
                "no curse in 1300 ticks:
{}",
                seen(script, from)
            );
            Ok(())
        })
    });
}

/// An illusioner in sight of a survival player blinds it (once per target, one time in a few:
/// new illusioners are tried until one does).
#[test]
fn illusioner_blindness() {
    run(|script| {
        Box::pin(async move {
            night_survival(script).await?;
            script.command("difficulty hard").await?;
            for attempt in 0..10 {
                script
                    .summon(
                        &format!("illusioner {attempt}"),
                        "illusioner",
                        [0.5, -60.0, 8.5],
                        "{Tags:[\"m\"],PersistenceRequired:1b}",
                    )
                    .await?;
                let from = script.records().len();
                script.run_ticks("spells", 150).await?;
                if heard(script, from, "blindness") {
                    return Ok(());
                }
                script.command("kill @e[type=minecraft:illusioner]").await?;
                script.command("effect clear Alpha").await?;
                script
                    .command("effect give Alpha minecraft:instant_health 1 10 true")
                    .await?;
            }
            ensure!(false, "no illusioner blinded the player in ten tries");
            Ok(())
        })
    });
}
