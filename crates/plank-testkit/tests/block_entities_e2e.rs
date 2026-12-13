//! M9b W4-TB: the ticking block entities end to end on an in-process Plank (M9b design §4,
//! "End to end"; D23 and D24): a restart mid-cook, mid-brew and mid-campfire continues exactly,
//! and a reloaded chunk's hoppers tick in Paper's load order.
//!
//! * [`restart_mid_cook_and_brew_continues`]: a furnace (two iron ore, coal), a brewing stand
//!   (three water bottles, nether wart, blaze powder) and a lit campfire with beef, all filled
//!   by `setblock` NBT, run 50 ticks; a stone set in the chunk marks it unsaved (a furnace's
//!   timer ticks alone do not: the dirty rule) and `save-all flush` writes it; the server
//!   stops. A new server on the saved world must hold exactly what was saved, and each block
//!   entity must go on from its saved timers: the furnace's first ingot exactly when its saved
//!   cooking timer reaches 200, the brew (level event 1035, three awkward potions) exactly
//!   when the saved brew time runs out, the beef's drop when its saved progress reaches 600.
//! * [`reloaded_hoppers_tick_in_load_order`]: spike S1b's three groups of four hoppers around
//!   a missing chest in chunk (1, 1), each hopper with its own log; the server stops and starts
//!   again; the chests are set while frozen and one step lets every hopper push its log: each
//!   chest's slot order is its group's ticker order, which must be the order Paper showed after
//!   its restart (vanilla's fastutil block-entity map, design D24 amended after S1b): S W N T,
//!   T N W S, S W N T.
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^block_entities_e2e::/)'
//! ```

// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_nbt::{Compound, Tag};
use plank_testkit::tick_cases::{
    Kind, RenderExtras, TickScript, TickServer, TickSetup, block_entity_text, chunks_of,
    saved_block_entity,
};
use plank_types::BlockPos;

/// The in-process server answers within milliseconds.
const QUIET: Duration = Duration::from_millis(200);

/// The furnace, the brewing stand, the campfire and the stone that marks their chunk unsaved.
const FURNACE: BlockPos = BlockPos::new(4, -60, 4);
const STAND: BlockPos = BlockPos::new(6, -60, 4);
const CAMPFIRE: BlockPos = BlockPos::new(8, -60, 4);
const MARK: BlockPos = BlockPos::new(10, -60, 4);

/// Ticks before the save.
const BEFORE: u32 = 50;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_distances(3, 3)
}

fn xyz(pos: BlockPos) -> String {
    format!("{} {} {}", pos.x, pos.y, pos.z)
}

/// `{Slot:<s>b,id:"minecraft:<id>",count:<n>}` for container NBT.
fn item(slot: u8, id: &str, count: u32) -> String {
    format!("{{Slot:{slot}b,id:\"minecraft:{id}\",count:{count}}}")
}

fn water(slot: u8) -> String {
    format!(
        "{{Slot:{slot}b,id:\"minecraft:potion\",count:1,components:{{\"minecraft:potion_contents\":\
         {{potion:\"minecraft:water\"}}}}}}"
    )
}

fn build() -> Vec<String> {
    vec![
        "gamerule advance_time false".to_owned(),
        "time set 6000".to_owned(),
        format!(
            "setblock {} minecraft:furnace[facing=north]{{cooking_total_time:200,Items:[{},{}]}}",
            xyz(FURNACE),
            item(0, "iron_ore", 2),
            item(1, "coal", 1)
        ),
        format!(
            "setblock {} minecraft:brewing_stand{{Items:[{},{},{},{},{}]}}",
            xyz(STAND),
            water(0),
            water(1),
            water(2),
            item(3, "nether_wart", 1),
            item(4, "blaze_powder", 1)
        ),
        format!(
            "setblock {} minecraft:campfire[facing=north,lit=true,signal_fire=false]\
             {{Items:[{}],CookingTimes:[I;0,0,0,0],CookingTotalTimes:[I;600,0,0,0]}}",
            xyz(CAMPFIRE),
            item(0, "beef", 1)
        ),
    ]
}

/// Joins Alpha frozen and waits for the chunks.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut script = TickScript::start(server, &["Alpha"])
        .await?
        .with_quiet(QUIET);
    script.settle_chunks(Duration::from_secs(1)).await?;
    Ok(script)
}

/// The saved block entities at `positions`, after marking their chunk unsaved with a block at
/// [`MARK`] (alternating stone and air, so the command always changes something).
async fn saved(
    script: &mut TickScript<'_>,
    positions: &[BlockPos],
    mark: &str,
) -> Result<HashMap<BlockPos, Compound>> {
    script
        .command(&format!("setblock {} minecraft:{mark}", xyz(MARK)))
        .await?;
    let records = script.saved(&chunks_of(positions)).await?;
    positions
        .iter()
        .map(|&pos| {
            let entity = saved_block_entity(&records, pos)
                .with_context(|| format!("no saved block entity at {pos:?}"))?;
            Ok((pos, entity.clone()))
        })
        .collect()
}

fn int(entity: &Compound, key: &str) -> i32 {
    entity
        .int(key)
        .unwrap_or_else(|| panic!("no Int {key} in {}", block_entity_text(entity)))
}

/// The `CookingTimes` of a campfire.
fn cooking_times(entity: &Compound) -> Vec<i32> {
    match entity.get("CookingTimes") {
        Some(Tag::IntArray(times)) => times.clone(),
        other => panic!("CookingTimes is {other:?}"),
    }
}

/// The `(slot, id, count)` of a container's saved `Items`.
fn contents(entity: &Compound) -> Vec<(i64, String, i64)> {
    entity
        .list("Items")
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
        .map(|stack| {
            (
                stack.get("Slot").and_then(Tag::as_i64).unwrap_or(-1),
                stack
                    .string("id")
                    .unwrap_or("?")
                    .trim_start_matches("minecraft:")
                    .to_owned(),
                stack.get("count").and_then(Tag::as_i64).unwrap_or(-1),
            )
        })
        .collect()
}

fn print_saved(title: &str, saved: &HashMap<BlockPos, Compound>) {
    println!("{title}:");
    for pos in ALL {
        if let Some(entity) = saved.get(&pos) {
            println!("  {pos:?} {}", block_entity_text(entity));
        }
    }
}

/// The saved texts in the order of [`ALL`].
fn texts(saved: &HashMap<BlockPos, Compound>) -> Vec<String> {
    ALL.iter()
        .map(|pos| {
            saved
                .get(pos)
                .map_or_else(|| "<none>".to_owned(), block_entity_text)
        })
        .collect()
}

const ALL: [BlockPos; 3] = [FURNACE, STAND, CAMPFIRE];

/// The first run: build, [`BEFORE`] ticks, save.
async fn first_run(server: &TickServer) -> Result<HashMap<BlockPos, Compound>> {
    let mut script = start(server).await?;
    for command in build() {
        script.command(&command).await?;
    }
    script.run_ticks("before the save", BEFORE).await?;
    let saved = saved(&mut script, &ALL, "stone").await?;
    script.finish().await?;
    Ok(saved)
}

/// What the second run saw.
struct Continued {
    /// The save right after the start, before any tick.
    reloaded: HashMap<BlockPos, Compound>,
    /// The furnace one tick before its result and at it.
    furnace_before: Compound,
    furnace_at: Compound,
    /// The brewing stand one tick before the brew and at it, with the rendered lines of the
    /// brew's step.
    stand_before: Compound,
    stand_at: Compound,
    brew_lines: Vec<String>,
    /// The rendered lines of the campfire's drop step and the campfire after it.
    drop_lines: Vec<String>,
    campfire_after: Compound,
}

/// Runs ticks until `steps_run` reaches `target` (one `tick step` for the stretch).
async fn run_until(script: &mut TickScript<'_>, target: u32) -> Result<()> {
    let now = script.steps_run();
    if target > now {
        script.run_ticks("stretch", target - now).await?;
    }
    Ok(())
}

/// The second run, on the saved world: the events come in tick order (the furnace's result,
/// the brew, the campfire's drop), each checked one tick before and at its tick.
async fn second_run(
    server: &TickServer,
    before: &HashMap<BlockPos, Compound>,
) -> Result<Continued> {
    let mut script = start(server).await?;
    script.set_extras(RenderExtras {
        menus: false,
        items: true,
        item_motion: false,
        effects: false,
    });
    // Nothing ran since the save: the same block entities.
    let reloaded = saved(&mut script, &ALL, "air").await?;

    // Ticks after the restart until each event.
    let furnace = &before[&FURNACE];
    let result_in =
        u32::try_from(int(furnace, "cooking_total_time") - int(furnace, "cooking_time_spent"))?;
    let brew_in = u32::try_from(int(&before[&STAND], "BrewTime"))?;
    let drop_in = u32::try_from(600 - cooking_times(&before[&CAMPFIRE])[0])?;
    anyhow::ensure!(
        result_in < brew_in && brew_in < drop_in,
        "furnace {result_in}, brew {brew_in}, campfire {drop_in}"
    );

    run_until(&mut script, result_in - 1).await?;
    let furnace_before = saved(&mut script, &[FURNACE], "stone").await?[&FURNACE].clone();
    script.step("furnace result").await?;
    let furnace_at = saved(&mut script, &[FURNACE], "air").await?[&FURNACE].clone();

    run_until(&mut script, brew_in - 1).await?;
    let stand_before = saved(&mut script, &[STAND], "stone").await?[&STAND].clone();
    let brew = script.step("brew").await?.clone();
    let brew_lines = brew.lines("Alpha").to_vec();
    let stand_at = saved(&mut script, &[STAND], "air").await?[&STAND].clone();

    run_until(&mut script, drop_in - 1).await?;
    let drop = script.step("campfire drop").await?.clone();
    let drop_lines = drop.lines("Alpha").to_vec();
    let campfire_after = saved(&mut script, &[CAMPFIRE], "stone").await?[&CAMPFIRE].clone();
    script.finish().await?;
    Ok(Continued {
        reloaded,
        furnace_before,
        furnace_at,
        stand_before,
        stand_at,
        brew_lines,
        drop_lines,
        campfire_after,
    })
}

/// A furnace, a brewing stand and a campfire saved mid-way, a stop and a new start on the
/// saved world (see the module documentation).
#[test]
fn restart_mid_cook_and_brew_continues() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let before = runtime().block_on(first_run(&server)).unwrap();
    let world = server.stop().unwrap();
    print_saved("saved before the restart", &before);

    // The save holds the live timers of tick 50 (ignition at tick 1: timer 1, fuel 1600 not
    // yet spent; the brew started at tick 1 with 400; the beef has cooked 50 ticks).
    let furnace = &before[&FURNACE];
    assert_eq!(int(furnace, "cooking_time_spent"), 50);
    assert_eq!(int(furnace, "lit_time_remaining"), 1600 - 49);
    assert_eq!(int(&before[&STAND], "BrewTime"), 400 - 49);
    assert_eq!(int(&before[&STAND], "Fuel"), 19);
    assert_eq!(cooking_times(&before[&CAMPFIRE]), [50, 0, 0, 0]);

    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let after = runtime().block_on(second_run(&server, &before)).unwrap();
    server.stop().unwrap();
    drop(world);

    assert_eq!(
        texts(&after.reloaded),
        texts(&before),
        "the restarted server holds what was saved"
    );

    // The furnace: timer 199 one tick before, the first ingot at its tick.
    assert_eq!(int(&after.furnace_before, "cooking_time_spent"), 199);
    assert_eq!(
        contents(&after.furnace_before),
        [(0, "iron_ore".to_owned(), 2)]
    );
    assert_eq!(int(&after.furnace_at, "cooking_time_spent"), 0);
    assert_eq!(
        contents(&after.furnace_at),
        [
            (0, "iron_ore".to_owned(), 1),
            (2, "iron_ingot".to_owned(), 1)
        ]
    );

    // The campfire: the beef drops at the block centre in its tick; the slot keeps its
    // progress.
    let spawn = after
        .drop_lines
        .iter()
        .find(|l| l.starts_with("item "))
        .unwrap_or_else(|| panic!("no item spawn in {:?}", after.drop_lines));
    assert_eq!(
        spawn,
        &format!(
            "item I1 at ({:.3}, {:.3}, {:.3})",
            f64::from(CAMPFIRE.x) + 0.5,
            f64::from(CAMPFIRE.y) + 0.5,
            f64::from(CAMPFIRE.z) + 0.5
        )
    );
    assert!(contents(&after.campfire_after).is_empty());
    assert_eq!(cooking_times(&after.campfire_after)[0], 600);

    // The brewing stand: brew time 1 one tick before, then the brew.
    assert_eq!(int(&after.stand_before, "BrewTime"), 1);
    assert!(
        after
            .brew_lines
            .iter()
            .any(|l| l.starts_with("level_event 1035 ")),
        "{:?}",
        after.brew_lines
    );
    assert_eq!(int(&after.stand_at, "BrewTime"), 0);
    let potions: Vec<String> = after
        .stand_at
        .list("Items")
        .unwrap_or_default()
        .iter()
        .filter_map(Tag::as_compound)
        .map(block_entity_text)
        .collect();
    assert_eq!(potions.len(), 3, "{potions:?}");
    assert!(
        potions.iter().all(|p| p.contains("minecraft:awkward")),
        "{potions:?}"
    );
}

// =============================================================================================
// Ticker order after a restart
// =============================================================================================

/// The chest positions of spike S1b's three groups in chunk (1, 1), with the slot order Paper
/// showed after its restart (the roles of the group's hoppers, in ticker order).
const GROUPS: [(BlockPos, [&str; 4]); 3] = [
    (BlockPos::new(20, -59, 20), ["S", "W", "N", "T"]),
    (BlockPos::new(25, -59, 27), ["T", "N", "W", "S"]),
    (BlockPos::new(29, -59, 18), ["S", "W", "N", "T"]),
];

/// The placement order of each group (S1b's).
const PLACED: [[&str; 4]; 3] = [
    ["W", "S", "N", "T"],
    ["T", "W", "N", "S"],
    ["S", "T", "W", "N"],
];

/// A hopper of a group around chest `c`: its position, facing and log.
fn hopper(c: BlockPos, role: &str) -> (BlockPos, &'static str, &'static str) {
    match role {
        "T" => (BlockPos::new(c.x, c.y + 1, c.z), "down", "oak_log"),
        "N" => (BlockPos::new(c.x, c.y, c.z - 1), "south", "birch_log"),
        "S" => (BlockPos::new(c.x, c.y, c.z + 1), "north", "spruce_log"),
        _ => (BlockPos::new(c.x - 1, c.y, c.z), "east", "jungle_log"),
    }
}

/// The log of `role`.
fn log_of(role: &str) -> &'static str {
    hopper(BlockPos::new(0, 0, 0), role).2
}

async fn place_hoppers(server: &TickServer) -> Result<()> {
    let mut script = start(server).await?;
    for ((c, _), order) in GROUPS.iter().zip(PLACED) {
        for role in order {
            let (pos, facing, log) = hopper(*c, role);
            script
                .command(&format!(
                    "setblock {} minecraft:hopper[facing={facing}]{{Items:[{}]}}",
                    xyz(pos),
                    item(0, log, 1)
                ))
                .await?;
        }
    }
    script.run_ticks("hoppers idle", 3).await?;
    script.save().await?;
    script.finish().await?;
    Ok(())
}

/// The logs in each group's chest after one step, in slot order.
async fn chests_after_one_step(server: &TickServer) -> Result<Vec<Vec<String>>> {
    let mut script = start(server).await?;
    for (c, _) in GROUPS {
        script
            .command(&format!(
                "setblock {} minecraft:chest[facing=south]",
                xyz(c)
            ))
            .await?;
    }
    script.step("every hopper pushes").await?;
    let chests: Vec<BlockPos> = GROUPS.iter().map(|(c, _)| *c).collect();
    let records = script.saved(&chunks_of(&chests)).await?;
    script.finish().await?;
    chests
        .iter()
        .map(|&c| {
            let chest = saved_block_entity(&records, c)
                .with_context(|| format!("no saved chest at {c:?}"))?;
            Ok(contents(chest).into_iter().map(|(_, id, _)| id).collect())
        })
        .collect()
}

/// Spike S1b's hoppers after a restart of Plank (see the module documentation).
#[test]
fn reloaded_hoppers_tick_in_load_order() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    runtime().block_on(place_hoppers(&server)).unwrap();
    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let chests = runtime().block_on(chests_after_one_step(&server)).unwrap();
    server.stop().unwrap();
    drop(world);
    for ((c, order), logs) in GROUPS.iter().zip(&chests) {
        let expected: Vec<&str> = order.iter().map(|role| log_of(role)).collect();
        assert_eq!(logs, &expected, "the chest at {c:?} (roles {order:?})");
    }
}
