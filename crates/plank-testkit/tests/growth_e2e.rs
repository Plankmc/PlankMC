//! M9b W3-TG: growth end to end on an in-process Plank (M9b design §4, "End to end"): a
//! restart mid-growth continues.
//!
//! A small farm in chunk (0, 0) — wheat on hydrated farmland, sugar cane by water, an oak
//! sapling under glass and frosted ice in the ground — grows for a few ticks at
//! `random_tick_speed` 4096, is saved with `save-all flush` and the server stops. A new server
//! on the saved world must hold exactly what was saved (every block state, the invisible cane
//! ages and sapling stage included, and the frosted ice's pending tick), the frosted ice must
//! change exactly at its saved delay, and the growth must go on to its end (wheat at age 7,
//! cane 3 high, the sapling at stage 1).
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^growth_e2e::/)'
//! ```

// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Context, Result};
use plank_testkit::tick_cases::{
    Kind, TickScript, TickServer, TickSetup, chunks_of, saved_states, saved_tick_entries,
    tick_list_rows,
};
use plank_types::{BlockPos, ChunkPos};

/// The in-process server answers within milliseconds.
const QUIET: Duration = Duration::from_millis(200);

/// The chunk of the farm.
const CHUNK: ChunkPos = ChunkPos::new(0, 0);

/// The frosted ice, in the ground.
const FROSTED: BlockPos = BlockPos::new(9, -61, 10);

/// The sapling, under glass.
const SAPLING: BlockPos = BlockPos::new(7, -60, 10);

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_distances(2, 2)
}

fn wheat() -> Vec<BlockPos> {
    (2..=9).map(|x| BlockPos::new(x, -60, 6)).collect()
}

fn cane_bases() -> Vec<BlockPos> {
    (2..=5).map(|x| BlockPos::new(x, -60, 10)).collect()
}

/// Every position the test reads: the wheat, the cane columns, the sapling, the frosted ice.
fn positions() -> Vec<BlockPos> {
    let mut v = wheat();
    for base in cane_bases() {
        v.extend((0..4).map(|dy| BlockPos::new(base.x, base.y + dy, base.z)));
    }
    v.push(SAPLING);
    v.push(FROSTED);
    v
}

fn build() -> Vec<String> {
    vec![
        "gamerule advance_time false".to_owned(),
        "time set 6000".to_owned(),
        "fill 2 -61 6 9 -61 6 minecraft:farmland[moisture=7]".to_owned(),
        "fill 2 -61 7 9 -61 7 minecraft:water".to_owned(),
        "fill 2 -60 6 9 -60 6 minecraft:wheat".to_owned(),
        "fill 2 -61 10 5 -61 10 minecraft:sand".to_owned(),
        "fill 2 -61 11 5 -61 11 minecraft:water".to_owned(),
        "fill 2 -60 10 5 -60 10 minecraft:sugar_cane".to_owned(),
        "setblock 7 -60 10 minecraft:oak_sapling".to_owned(),
        "setblock 7 -59 10 minecraft:glass".to_owned(),
        // Not strict: its `onPlace` schedules the first melt 60..120 ticks ahead.
        "setblock 9 -61 10 minecraft:frosted_ice".to_owned(),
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

/// What a save holds: every read position's state and the chunk's tick lists.
#[derive(Debug, PartialEq, Eq)]
struct Saved {
    states: HashMap<BlockPos, String>,
    ticks: Vec<(String, String)>,
    frosted_delay: Option<i32>,
}

async fn saved(script: &mut TickScript<'_>) -> Result<Saved> {
    let positions = positions();
    let records = script.saved(&chunks_of(&positions)).await?;
    let frosted_delay = saved_tick_entries(&records, "block_ticks")
        .iter()
        .find(|t| t.pos == FROSTED)
        .map(|t| t.delay);
    Ok(Saved {
        states: saved_states(&records, &positions),
        ticks: tick_list_rows(&records, "saved", &[("farm", CHUNK)]),
        frosted_delay,
    })
}

fn age(state: &str) -> Option<u32> {
    state
        .split_once("age=")?
        .1
        .split([',', ']'])
        .next()?
        .parse()
        .ok()
}

/// Prints a save, positions in the order of [`positions`].
fn print_saved(title: &str, saved: &Saved) {
    println!("{title}:");
    for pos in positions() {
        println!("  ({}, {}, {}) {}", pos.x, pos.y, pos.z, saved.states[&pos]);
    }
    for (label, value) in &saved.ticks {
        println!("  {label}: {value}");
    }
}

/// The first run: build, a few ticks of growth, save.
async fn first_run(server: &TickServer) -> Result<Saved> {
    let mut script = start(server).await?;
    for command in build() {
        script.command(&command).await?;
    }
    script.wait(Duration::from_secs(1)).await?;
    script.run_ticks("light", 2).await?;
    script.command("gamerule random_tick_speed 4096").await?;
    script.run_ticks("growth", 5).await?;
    script.command("gamerule random_tick_speed 0").await?;
    let saved = saved(&mut script).await?;
    script.finish().await?;
    Ok(saved)
}

/// What the second run saw.
struct Continued {
    /// The save right after the start, before any tick.
    reloaded: Saved,
    /// The changes at the frosted ice until one step before its saved delay.
    before_delay: Vec<String>,
    /// The changes at the frosted ice in the step of its saved delay.
    at_delay: Vec<String>,
    /// The save after 300 more ticks of growth.
    end: Saved,
}

/// The changes at the frosted ice in `changes`.
fn at_frosted(changes: &[(BlockPos, String)]) -> Vec<String> {
    changes
        .iter()
        .filter(|(pos, _)| *pos == FROSTED)
        .map(|(_, s)| s.clone())
        .collect()
}

/// The second run, on the saved world.
async fn second_run(server: &TickServer) -> Result<Continued> {
    let mut script = start(server).await?;
    // Nothing ran since the save: the same states, ticks and delays.
    let reloaded = saved(&mut script).await?;
    // The frosted ice changes exactly at its saved delay.
    let delay = u32::try_from(reloaded.frosted_delay.context("no frosted tick")?)?;
    let mut before_delay = Vec::new();
    if delay > 1 {
        let wait = script.run_ticks("frosted wait", delay - 1).await?.clone();
        before_delay = at_frosted(&script.changes(&wait, "Alpha"));
    }
    let step = script.step("frosted step").await?.clone();
    let at_delay = at_frosted(&script.changes(&step, "Alpha"));
    // The growth goes on to its end.
    script.command("gamerule random_tick_speed 4096").await?;
    script.run_ticks("growth after the restart", 300).await?;
    script.command("gamerule random_tick_speed 0").await?;
    let end = saved(&mut script).await?;
    script.finish().await?;
    Ok(Continued {
        reloaded,
        before_delay,
        at_delay,
        end,
    })
}

/// Growth saved mid-way, a stop and a new start on the saved world (see the module
/// documentation).
#[test]
fn restart_mid_growth_continues() {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let before = runtime().block_on(first_run(&server)).unwrap();
    let world = server.stop().unwrap();
    print_saved("saved before the restart", &before);
    let wheat_ages: Vec<u32> = wheat()
        .iter()
        .map(|pos| age(&before.states[pos]).unwrap())
        .collect();
    assert!(
        wheat_ages.iter().any(|&a| a > 0) && wheat_ages.iter().all(|&a| a < 7),
        "the wheat is mid-growth: {wheat_ages:?}"
    );
    let delay = before
        .frosted_delay
        .expect("the frosted ice has a pending tick");
    assert!(
        (1..=120).contains(&delay),
        "the frosted ice's delay is {delay}"
    );

    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    let after = runtime().block_on(second_run(&server)).unwrap();
    server.stop().unwrap();
    drop(world);

    assert_eq!(
        after.reloaded, before,
        "the restarted server holds what was saved"
    );
    assert!(
        after.before_delay.is_empty(),
        "nothing at the frosted ice before its delay: {:?}",
        after.before_delay
    );
    assert_eq!(
        after.at_delay,
        ["frosted_ice[age=1]"],
        "the frosted ice melts one stage at its saved delay"
    );
    let end = &after.end;
    for pos in wheat() {
        assert_eq!(end.states[&pos], "wheat[age=7]", "wheat at {pos:?}");
    }
    for base in cane_bases() {
        let column: Vec<&str> = (0..4)
            .map(|dy| end.states[&BlockPos::new(base.x, base.y + dy, base.z)].as_str())
            .collect();
        assert_eq!(
            column,
            [
                "sugar_cane[age=0]",
                "sugar_cane[age=0]",
                "sugar_cane[age=0]",
                "air"
            ],
            "cane at {base:?}"
        );
    }
    assert_eq!(end.states[&SAPLING], "oak_sapling[stage=1]");
    assert_ne!(
        end.states[&FROSTED], "frosted_ice[age=1]",
        "the frosted ice melted on"
    );
}
