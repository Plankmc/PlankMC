//! M10 W5-SE: entities end to end on an in-process Plank (M10 design §4): a falling block, a
//! primed TNT and a merging pair of items stepped with `/tick step 1`, and the same scenes
//! saved, stopped and restarted half-way, which must continue from the saved state.
//!
//! * [`restart_mid_fall_continues`]: sand ten blocks up; after the restart it is at the saved
//!   position with the saved motion, `Time` and fall distance, moves on exactly as the run
//!   without a break and lands in the same step.
//! * [`restart_mid_fuse_continues`]: a TNT with fuse 20 on obsidian; the fuse is saved and the
//!   explosion comes in the same step as without a break, with the same lines.
//! * [`restart_mid_merge_continues`]: 10 and 20 dirt 0.3 apart; saved at tick 25 (before the
//!   40-tick merge), they merge after the restart into one stack of 30 with the smaller age
//!   carried on, 40 ticks after the load (the merge clock is the entity's tick count, which is
//!   not saved).
//!
//! ```text
//! cargo nextest run -p plank-testkit --test inprocess -E 'test(/^entities_e2e::/)'
//! ```

// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use plank_nbt::{Compound, Tag};
use plank_testkit::tick_cases::{
    EntityRender, Kind, RenderOptions, TickScript, TickServer, TickSetup, entity_tags, entity_text,
    event_lines,
};
use plank_types::ChunkPos;

/// The in-process server answers within milliseconds.
const QUIET: Duration = Duration::from_millis(200);

/// Every scene sits in chunk (0, 0).
const CHUNK: ChunkPos = ChunkPos::new(0, 0);

/// The keys compared across the restart.
const KEYS: &[&str] = &[
    "Pos",
    "Motion",
    "OnGround",
    "Time",
    "fall_distance",
    "fuse",
    "Item",
    "Age",
    "PickupDelay",
    "BlockState",
];

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn setup() -> TickSetup {
    TickSetup::default().with_distances(2, 2)
}

/// Joins Alpha (creative, frozen) and waits for the chunks; entity events rendered.
async fn start(server: &TickServer) -> Result<TickScript<'_>> {
    let mut script = TickScript::start(server, &["Alpha"])
        .await?
        .with_quiet(QUIET);
    script.settle_chunks(Duration::from_secs(1)).await?;
    script.set_options(RenderOptions {
        pitch: false,
        debug_events: false,
    });
    script.set_entities(EntityRender::NO_MOTION);
    script.set_movement_quiet(true);
    script.command("gamemode creative Alpha").await?;
    script.command("tp Alpha 0.5 -60 0.5 0 0").await?;
    Ok(script)
}

/// Runs `commands` between ticks, failing on an error answer.
async fn build(script: &mut TickScript<'_>, commands: &[&str]) -> Result<()> {
    for command in commands {
        let answer = script.command(command).await?;
        let lower = answer.to_ascii_lowercase();
        ensure!(
            !["unknown", "incorrect", "expected", "invalid"]
                .iter()
                .any(|w| lower.contains(w)),
            "`{command}` answered {answer:?}"
        );
    }
    Ok(())
}

/// The saved entities of chunk (0, 0) with tag `tag`, each as its [`KEYS`].
async fn saved(script: &mut TickScript<'_>, tag: &str) -> Result<Vec<String>> {
    let entities = script.saved_entity_list(&[CHUNK]).await?;
    let mut lines: Vec<String> = entities
        .iter()
        .filter(|e| entity_tags(e).split(',').any(|t| t == tag))
        .map(|e| entity_text(e, KEYS))
        .collect();
    lines.sort();
    Ok(lines)
}

/// The saved entities of chunk (0, 0) with tag `tag`.
async fn saved_compounds(script: &mut TickScript<'_>, tag: &str) -> Result<Vec<Compound>> {
    let entities = script.saved_entity_list(&[CHUNK]).await?;
    Ok(entities
        .into_iter()
        .filter(|e| entity_tags(e).split(',').any(|t| t == tag))
        .collect())
}

/// A line with every entity label (`E3`, `#812`) replaced by `E?`: the restarted server pairs
/// its entities at the join, before anything is recorded, so labels differ between runs.
fn unlabelled(line: &str) -> String {
    let mut out = String::new();
    let mut chars = line.chars().peekable();
    let mut prev_alnum = false;
    while let Some(c) = chars.next() {
        if (c == 'E' || c == '#') && !prev_alnum && chars.peek().is_some_and(char::is_ascii_digit) {
            while chars.peek().is_some_and(char::is_ascii_digit) {
                chars.next();
            }
            out.push_str("E?");
            prev_alnum = true;
            continue;
        }
        prev_alnum = c.is_ascii_alphanumeric();
        out.push(c);
    }
    out
}

/// Alpha's event lines of the last record, labels removed.
fn last_lines(script: &TickScript<'_>) -> Vec<String> {
    script.records().last().map_or_else(Vec::new, |r| {
        event_lines(r.lines("Alpha"))
            .iter()
            .map(|l| unlabelled(l))
            .collect()
    })
}

/// One scene run: built and summoned by `scene`, stepped `steps` times; Alpha's event lines
/// per step and the saved entities with `tag` after the steps in `snaps`.
struct Run {
    lines: Vec<Vec<String>>,
    snaps: Vec<(u32, Vec<String>)>,
}

/// Steps `from..=to` (numbered as in a run without a break), recording lines and snapshots.
async fn steps(
    script: &mut TickScript<'_>,
    from: u32,
    to: u32,
    tag: &str,
    snaps: &[u32],
    run: &mut Run,
) -> Result<()> {
    for n in from..=to {
        script.step(&format!("t={n}")).await?;
        run.lines.push(last_lines(script));
        if snaps.contains(&n) {
            let snap = saved(script, tag).await?;
            run.snaps.push((n, snap));
        }
    }
    Ok(())
}

type Scene = for<'a, 'b> fn(
    &'a mut TickScript<'b>,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + 'a>>;

/// Runs `scene` for `total` steps without a break.
fn straight(scene: Scene, total: u32, tag: &str, snaps: &[u32]) -> Run {
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let run = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            scene(&mut script).await?;
            let mut run = Run {
                lines: Vec::new(),
                snaps: Vec::new(),
            };
            steps(&mut script, 1, total, tag, snaps, &mut run).await?;
            script.finish().await?;
            anyhow::Ok(run)
        })
        .unwrap();
    server.stop().unwrap();
    run
}

/// Runs `scene` for `before` steps, saves, stops, starts again on the saved world, runs
/// `resume` (the scene's player placement: [`start`] puts the player back at the origin) and
/// runs steps `before + 1..=total`. Returns the run and the saved entities with `tag` at the
/// stop.
fn restarted(
    scene: Scene,
    resume: &[&str],
    before: u32,
    total: u32,
    tag: &str,
    snaps: &[u32],
) -> (Run, Vec<Compound>) {
    let mut run = Run {
        lines: Vec::new(),
        snaps: Vec::new(),
    };
    let server = TickServer::start(Kind::Plank, &setup()).unwrap();
    let saved_at_stop = runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            scene(&mut script).await?;
            steps(&mut script, 1, before, tag, snaps, &mut run).await?;
            let at_stop = saved_compounds(&mut script, tag).await?;
            script.finish().await?;
            anyhow::Ok(at_stop)
        })
        .unwrap();
    let world = server.stop().unwrap();
    let server = TickServer::start(Kind::Plank, &setup().with_world(world.path())).unwrap();
    runtime()
        .block_on(async {
            let mut script = start(&server).await?;
            build(&mut script, resume).await?;
            steps(&mut script, before + 1, total, tag, snaps, &mut run).await?;
            script.finish().await?;
            anyhow::Ok(())
        })
        .unwrap();
    server.stop().unwrap();
    drop(world);
    (run, saved_at_stop)
}

/// The first step (1-based) whose lines contain `needle`.
fn first_step_with(run: &Run, needle: &str) -> Option<usize> {
    run.lines
        .iter()
        .position(|lines| lines.iter().any(|l| l.contains(needle)))
        .map(|i| i + 1)
}

fn int(entity: &Compound, key: &str) -> Option<i64> {
    entity.get(key).and_then(Tag::as_i64)
}

// =============================================================================================
// Mid-fall
// =============================================================================================

fn fall_scene<'a>(
    script: &'a mut TickScript<'_>,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(async move {
        script
            .summon(
                "sand 10 up",
                "falling_block",
                [4.5, -50.0, 4.5],
                "{BlockState:\"minecraft:sand\",Time:1,Tags:[\"se\",\"fall\"]}",
            )
            .await?
            .context("the sand was not seen")?;
        Ok(())
    })
}

/// Sand saved and restarted mid-fall lands in the same step at the same place (see the module
/// documentation).
#[test]
fn restart_mid_fall_continues() {
    const BEFORE: u32 = 8;
    const TOTAL: u32 = 30;
    let snaps = [BEFORE, BEFORE + 1, BEFORE + 4, TOTAL];
    let a = straight(fall_scene, TOTAL, "fall", &snaps);
    let (b, at_stop) = restarted(fall_scene, &[], BEFORE, TOTAL, "fall", &snaps);
    let landing = "block_update (4, -60, 4) sand";
    let land_a = first_step_with(&a, landing);
    let land_b = first_step_with(&b, landing);
    println!("landing: straight {land_a:?}, restarted {land_b:?}");
    assert!(land_a.is_some_and(|n| n > BEFORE as usize), "{:?}", a.lines);
    assert_eq!(land_a, land_b, "the restarted sand landed in another step");
    assert_eq!(at_stop.len(), 1, "one falling block saved at the stop");
    assert_eq!(int(&at_stop[0], "Time"), Some(i64::from(BEFORE) + 1));
    for ((n, sa), (m, sb)) in a.snaps.iter().zip(&b.snaps) {
        assert_eq!(n, m);
        assert_eq!(sa, sb, "after step {n} the restarted sand differs");
    }
    for n in BEFORE as usize..TOTAL as usize {
        assert_eq!(
            a.lines[n],
            b.lines[n],
            "step {} differs after the restart",
            n + 1
        );
    }
}

// =============================================================================================
// Mid-fuse
// =============================================================================================

/// Where the fuse scene puts the player (out of the blast: no knockback recorded), again after
/// the restart.
const FUSE_PLAYER: &str = "tp Alpha -8.5 -60 -8.5 0 0";

fn fuse_scene<'a>(
    script: &'a mut TickScript<'_>,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(async move {
        build(
            script,
            &[
                "gamerule block_drops false",
                "fill -2 -61 -2 12 -61 12 minecraft:obsidian",
                FUSE_PLAYER,
            ],
        )
        .await?;
        script
            .summon(
                "tnt fuse 20",
                "tnt",
                [4.5, -60.0, 4.5],
                "{fuse:20s,Motion:[0.0d,0.0d,0.0d],Tags:[\"se\",\"fuse\"]}",
            )
            .await?
            .context("the TNT was not seen")?;
        Ok(())
    })
}

/// A TNT saved and restarted mid-fuse explodes in the same step with the same lines (see the
/// module documentation).
#[test]
fn restart_mid_fuse_continues() {
    const BEFORE: u32 = 8;
    const TOTAL: u32 = 24;
    let snaps = [BEFORE, BEFORE + 1, BEFORE + 4];
    let a = straight(fuse_scene, TOTAL, "fuse", &snaps);
    let (b, at_stop) = restarted(fuse_scene, &[FUSE_PLAYER], BEFORE, TOTAL, "fuse", &snaps);
    let boom_a = first_step_with(&a, "explode ");
    let boom_b = first_step_with(&b, "explode ");
    println!("explosion: straight {boom_a:?}, restarted {boom_b:?}");
    assert_eq!(boom_a, Some(20), "{:?}", a.lines);
    assert_eq!(boom_a, boom_b, "the restarted TNT exploded in another step");
    assert_eq!(at_stop.len(), 1, "one TNT saved at the stop");
    assert_eq!(int(&at_stop[0], "fuse"), Some(20 - i64::from(BEFORE)));
    for ((n, sa), (m, sb)) in a.snaps.iter().zip(&b.snaps) {
        assert_eq!(n, m);
        assert_eq!(sa, sb, "after step {n} the restarted TNT differs");
    }
    for n in BEFORE as usize..TOTAL as usize {
        assert_eq!(
            a.lines[n],
            b.lines[n],
            "step {} differs after the restart",
            n + 1
        );
    }
}

// =============================================================================================
// Mid-merge
// =============================================================================================

fn merge_scene<'a>(
    script: &'a mut TickScript<'_>,
) -> std::pin::Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(async move {
        for (x, count) in [(4.5, 10), (4.8, 20)] {
            script
                .summon(
                    &format!("{count} dirt"),
                    "item",
                    [x, -60.0, 4.5],
                    &format!(
                        "{{Item:{{id:\"minecraft:dirt\",count:{count}}},PickupDelay:6000s,Motion:[0.0d,0.0d,0.0d],Tags:[\"se\",\"merge\"]}}"
                    ),
                )
                .await?
                .context("the item was not seen")?;
        }
        Ok(())
    })
}

/// A resting pair saved before its merge merges after the restart (see the module
/// documentation).
#[test]
fn restart_mid_merge_continues() {
    const BEFORE: u32 = 25;
    const TOTAL: u32 = 70;
    let a = straight(merge_scene, 45, "merge", &[45]);
    let (b, at_stop) = restarted(merge_scene, &[], BEFORE, TOTAL, "merge", &[TOTAL]);
    let merge_a = first_step_with(&a, "remove [");
    let merge_b = first_step_with(&b, "remove [");
    println!("merge: straight {merge_a:?}, restarted {merge_b:?}");
    assert_eq!(merge_a, Some(40), "{:?}", a.lines);
    assert_eq!(at_stop.len(), 2, "both items saved at the stop");
    // The merge clock restarts with the load: 40 ticks after it.
    assert_eq!(
        merge_b,
        Some(BEFORE as usize + 40),
        "the restarted pair merged at another step"
    );
    let end_a = &a.snaps.last().unwrap().1;
    let end_b = &b.snaps.last().unwrap().1;
    assert_eq!(end_a.len(), 1, "{end_a:?}");
    assert_eq!(end_b.len(), 1, "{end_b:?}");
    assert!(end_a[0].contains("count: 30"), "{end_a:?}");
    assert!(end_b[0].contains("count: 30"), "{end_b:?}");
    // The survivor keeps the smaller age: both started at 0, so the age is the steps run.
    assert!(end_b[0].contains(&format!("Age={TOTAL}s")), "{end_b:?}");
}
