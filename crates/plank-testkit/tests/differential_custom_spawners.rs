//! The level's custom spawners against a throwaway Paper (26.3 and 26.4): phantoms, village
//! cats and the night siege. Each scene sets up the world state its spawner reads and compares
//! what must follow (the kind, and the count or its official bounds), never the drawn places.
//!
//! The world is flat with the one biome `the_void`, which has no natural spawns, while the
//! custom spawners only run with `spawn_mobs` on. None of the three reads the biome's spawn
//! list.
//!
//! * [`phantoms_after_no_sleep`] and [`no_phantoms_when_rested`]: the statistic
//!   `time_since_rest` comes from the player's saved statistics file. An attempt comes at most
//!   119 s after the spawner runs. On hard at day 96 under a full moon the local difficulty is
//!   above 3, so the difficulty draw cannot fail, and the insomnia draw with two thousand
//!   million ticks of no rest fails about once in 28,000 attempts. A rested player can never
//!   pass it. The group is 1 to 4 (drawn).
//! * [`village_cats`]: an attempt at least every 1200 ticks. With four claimed beds no cat can
//!   spawn (more than four are required). With five, any drawn position is within reach of all
//!   of them and on the floor, so the first attempt spawns one cat.
//! * [`night_siege`]: one roll in ten each night at the official time marker; the scene returns
//!   the clock to the marker up to 150 times (all fail about once in seven million). Nine
//!   claimed beds make every siege position part of the village. The siege then tries twenty
//!   zombies; each finds no dark enough place about once in twenty times, so fewer than twelve
//!   is about once in ten million.
//!
//! Not here, because no scene of a few minutes of ticks can be certain of them:
//!
//! * patrols: one attempt per 12,000 to 13,199 ticks with one chance in five;
//! * the wandering trader: one attempt per 24,000 ticks with at most three chances in four
//!   times one in ten, and Paper overwrites the saved delay and chance with its configured
//!   ones at the first tick, so saved data cannot shorten either.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_custom_spawners::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::{Context, Result, bail, ensure};
use plank_data::GameVersion;
use plank_testkit::harness::{ensure_paper_26_4, reference_settings, reference_world};
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{Kind, TickSetup};
use tempfile::TempDir;

use crate::differential_mobs::{ALPHA, Body, Lab, Style, diff, preamble, run_with_names, setup};

/// The one biome of the scenes' worlds.
const BIOME: &str = "minecraft:the_void";

/// A new flat world of [`BIOME`] holding Alpha's statistics file, for Plank to start from
/// (Paper creates its world itself and takes the file beforehand).
fn plank_world(statistics: (&str, &str)) -> Result<TempDir> {
    use plank_ports::ChunkGenerator as _;

    plank_mojang::testing::install_registries()?;
    let dir = tempfile::tempdir().context("creating a temporary world")?;
    let overworld = plank_data::dimension::dimension_type("minecraft:overworld")
        .context("the generated data lacks the overworld dimension type")?;
    let settings = reference_settings();
    let new_world = plank_anvil::NewWorldOptions {
        seed: settings.seed,
        game_mode: settings.game_mode,
        difficulty: settings.difficulty,
        hardcore: settings.hardcore,
        preset: plank_anvil::WorldPreset::Flat(plank_ports::FlatSettings {
            biome: BIOME.to_owned(),
            ..plank_ports::FlatSettings::classic()
        }),
        generate_structures: false,
        spawn_y: plank_worldgen::FlatGenerator::classic().spawn_height(overworld),
    };
    let level_name = reference_world(dir.path()).level_name;
    let options = plank_anvil::AnvilOptions::new(dir.path().to_path_buf(), level_name, new_world);
    drop(plank_anvil::open_world(options).context("creating the flat world")?);
    let (path, contents) = statistics;
    let path = dir.path().join(path);
    std::fs::create_dir_all(
        path.parent()
            .context("a statistics path without a folder")?,
    )?;
    std::fs::write(path, contents)?;
    Ok(dir)
}

/// Alpha's statistics file in the world folder, saying it has not rested for `ticks`.
fn statistics(version: GameVersion, ticks: i32) -> (String, String) {
    let uuid = plank_types::offline_uuid(ALPHA);
    (
        format!("players/stats/{uuid}.json"),
        format!(
            "{{\"stats\":{{\"minecraft:custom\":{{\"minecraft:time_since_rest\":{ticks}}}}},\"DataVersion\":{}}}",
            version.data_version()
        ),
    )
}

/// Runs `body` on both servers in worlds of [`BIOME`], Alpha with `rest` ticks without rest
/// in its saved statistics when given, and fails with every differing line.
fn void_differential(test: &str, version: GameVersion, rest: Option<i32>, body: Body) {
    if version == GameVersion::V26_4 {
        ensure_paper_26_4().expect("Paper 26.4 reference server");
    }
    let mut base = setup();
    base.version = version;
    let mut paper_setup = base.clone().with_biome(BIOME);
    let mut plank_setup = paper_setup.clone();
    let mut template = None;
    if let Some(ticks) = rest {
        let (path, contents) = statistics(version, ticks);
        let world = plank_world((&path, &contents)).expect("Plank's world");
        paper_setup = paper_setup.with_paper_file(&format!("world/{path}"), contents);
        plank_setup = TickSetup {
            biome: None,
            ..plank_setup.with_world(world.path())
        };
        template = Some(world);
    }
    let (paper, plank) = side_by_side(
        |started| {
            run_with_names(
                &paper_setup,
                Kind::Paper,
                body,
                Some(&|| started.now()),
                &[ALPHA],
            )
        },
        || run_with_names(&plank_setup, Kind::Plank, body, None, &[ALPHA]),
    );
    drop(template);
    let problems = diff(&paper, &plank);
    println!(
        "{test}: Paper {} lines, Plank {} lines, {} differences",
        paper.len(),
        plank.len(),
        problems.len()
    );
    assert!(
        problems.is_empty(),
        "{test}: Plank differs from Paper:\n{}\n\nPAPER\n{}\n\nPLANK\n{}",
        problems.join("\n"),
        paper.join("\n"),
        plank.join("\n"),
    );
}

macro_rules! spawner_scene {
    ($name:ident, $name_26_4:ident, $label:literal, $rest:expr, $body:ident) => {
        #[test]
        #[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
        fn $name() {
            void_differential($label, GameVersion::V26_3, $rest, |lab| {
                Box::pin($body(lab))
            });
        }

        #[test]
        #[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
        fn $name_26_4() {
            void_differential(concat!($label, "_26_4"), GameVersion::V26_4, $rest, |lab| {
                Box::pin($body(lab))
            });
        }
    };
}

/// The `add_entity` packets of `kind` Alpha received in the records from `from`.
fn spawns_of(lab: &Lab<'_>, from: usize, kind: &str) -> usize {
    (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines(index, Style::QUIET))
        .filter(|line| line.starts_with("add_entity ") && line.split(' ').nth(2) == Some(kind))
        .count()
}

/// Runs blocks of 100 ticks until a `kind` spawns, at most `blocks` of them.
async fn run_until_spawn(lab: &mut Lab<'_>, from: usize, kind: &str, blocks: u32) -> Result<usize> {
    for _ in 0..blocks {
        lab.s.run_ticks("waiting for the spawner", 100).await?;
        if spawns_of(lab, from, kind) > 0 {
            break;
        }
    }
    Ok(spawns_of(lab, from, kind))
}

// =============================================================================================
// Phantoms
// =============================================================================================

/// The 100-tick blocks that hold at least one attempt (at most 2380 ticks apart).
const ONE_ATTEMPT: u32 = 25;

/// A survival player under the open night sky of day 96, on hard. The clock stands still.
async fn insomnia_night(lab: &mut Lab<'_>) -> Result<usize> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamerule advance_time false",
        // Day 96 at midnight: a full moon.
        "time set 2322000",
        "difficulty hard",
        "gamemode survival Alpha",
        "effect give Alpha minecraft:resistance infinite 4 true",
    ])
    .await?;
    let from = lab.s.records().len();
    lab.cmds(&["gamerule spawn_monsters true", "gamerule spawn_mobs true"])
        .await?;
    Ok(from)
}

spawner_scene!(
    phantoms_after_no_sleep,
    phantoms_after_no_sleep_26_4,
    "custom_spawners_phantoms",
    Some(2_000_000_000),
    phantom_body
);

async fn phantom_body(lab: &mut Lab<'_>) -> Result<()> {
    let from = insomnia_night(lab).await?;
    // Two attempts, though the first is all but certain.
    let phantoms = run_until_spawn(lab, from, "phantom", 2 * ONE_ATTEMPT).await?;
    println!("{:?}: {phantoms} phantoms", lab.s.kind());
    let within = (1..=4).contains(&phantoms);
    lab.out.push("## phantoms".to_owned());
    lab.out.push(format!("  one group of 1 to 4: {within}"));
    ensure!(
        lab.s.kind() != Kind::Paper || within,
        "Paper spawned {phantoms} phantoms"
    );
    Ok(())
}

spawner_scene!(
    no_phantoms_when_rested,
    no_phantoms_when_rested_26_4,
    "custom_spawners_rested",
    None,
    rested_body
);

async fn rested_body(lab: &mut Lab<'_>) -> Result<()> {
    let from = insomnia_night(lab).await?;
    let phantoms = run_until_spawn(lab, from, "phantom", ONE_ATTEMPT).await?;
    lab.out.push("## a rested player".to_owned());
    lab.out.push(format!("  phantoms: {phantoms}"));
    ensure!(
        lab.s.kind() != Kind::Paper || phantoms == 0,
        "Paper spawned {phantoms} phantoms for a rested player"
    );
    Ok(())
}

// =============================================================================================
// Villages
// =============================================================================================

/// A bed with its foot at `(x, -60, z)` and an unemployed villager beside it, until the
/// villager has claimed it as its home.
async fn claimed_bed(lab: &mut Lab<'_>, tag: &str, x: i32, z: i32) -> Result<()> {
    lab.cmds(&[
        &format!("setblock {x} -60 {z} minecraft:red_bed[facing=south,part=foot]"),
        &format!(
            "setblock {x} -60 {} minecraft:red_bed[facing=south,part=head]",
            z + 1
        ),
    ])
    .await?;
    lab.summon(
        tag,
        "villager",
        [f64::from(x) + 1.5, -60.0, f64::from(z) + 0.5],
        &format!("{{Tags:[\"{tag}\"],PersistenceRequired:1b,Silent:1b}}"),
    )
    .await?;
    let query = format!("data get entity @e[tag={tag},limit=1] Brain.memories.\"minecraft:home\"");
    for _ in 0..60 {
        if lab.cmd(&query).await?.contains("[I; ") {
            return Ok(());
        }
        lab.s.run_ticks("claiming a bed", 20).await?;
    }
    bail!("{tag} claimed no bed in 1200 ticks")
}

spawner_scene!(
    village_cats,
    village_cats_26_4,
    "custom_spawners_cats",
    None,
    cats_body
);

/// The ticks that hold at least one cat attempt, in blocks of 100.
const CAT_ATTEMPT: u32 = 13;

async fn cats_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmd("time set 1000").await?;
    // All within three blocks of Alpha.
    let beds = [(-3, -3), (-1, -3), (1, -3), (-3, 1), (-1, 1)];
    for (i, &(x, z)) in beds.iter().take(4).enumerate() {
        claimed_bed(lab, &format!("v{i}"), x, z).await?;
    }
    let from = lab.s.records().len();
    lab.cmd("gamerule spawn_mobs true").await?;
    for _ in 0..CAT_ATTEMPT {
        lab.s.run_ticks("four beds", 100).await?;
    }
    let with_four = spawns_of(lab, from, "cat");
    lab.out.push("## village cats".to_owned());
    lab.out
        .push(format!("  cats with four claimed beds: {with_four}"));
    lab.cmd("gamerule spawn_mobs false").await?;

    let (x, z) = beds[4];
    claimed_bed(lab, "v4", x, z).await?;
    let from = lab.s.records().len();
    lab.cmd("gamerule spawn_mobs true").await?;
    let with_five = run_until_spawn(lab, from, "cat", CAT_ATTEMPT).await?;
    lab.out
        .push(format!("  cats with five claimed beds: {with_five}"));
    ensure!(
        lab.s.kind() != Kind::Paper || (with_four == 0 && with_five == 1),
        "Paper spawned {with_four} cats with four beds and {with_five} with five"
    );
    Ok(())
}

spawner_scene!(
    night_siege,
    night_siege_26_4,
    "custom_spawners_siege",
    None,
    siege_body
);

/// The most nights the scene rolls for a siege.
const NIGHTS: u32 = 150;

async fn siege_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Day 96, so that the clock set below only ever moves within one day.
    lab.cmd("time set 2305000").await?;
    for (i, x) in [-32, 0, 32].into_iter().enumerate() {
        for (j, z) in [-32, 0, 32].into_iter().enumerate() {
            claimed_bed(lab, &format!("v{i}{j}"), x + 2, z + 2).await?;
        }
    }
    lab.cmds(&["gamerule spawn_monsters true", "gamerule spawn_mobs true"])
        .await?;
    let from = lab.s.records().len();
    let mut nights = 0;
    while nights < NIGHTS && spawns_of(lab, from, "zombie") == 0 {
        nights += 1;
        // One tick before the marker at midnight (18000); the siege, once rolled, lasts past
        // it.
        lab.cmd("time set 2321999").await?;
        lab.s.run_ticks("a night", 4).await?;
    }
    // Twenty zombies, one every third tick.
    lab.s.run_ticks("the siege", 80).await?;
    lab.cmd("gamerule spawn_mobs false").await?;
    let zombies = spawns_of(lab, from, "zombie");
    println!(
        "{:?}: {zombies} zombies after {nights} nights",
        lab.s.kind()
    );
    let within = (12..=20).contains(&zombies);
    lab.out.push("## night siege".to_owned());
    lab.out.push(format!("  12 to 20 zombies: {within}"));
    ensure!(
        lab.s.kind() != Kind::Paper || within,
        "Paper spawned {zombies} siege zombies in {nights} nights"
    );
    Ok(())
}
