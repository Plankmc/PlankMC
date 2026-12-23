//! `worldlab run`: paper-gen + plank-gen + compare-disk + compare-net, everything under one
//! directory:
//!
//! ```text
//! <out>/paper/world/...            Paper's world (paper-gen)
//! <out>/paper/worldlab-paper.json
//! <out>/plank/                     normalized dump (plank-gen)
//! <out>/report.{md,json,html}      written by the CLI from the returned report
//! ```
//!
//! A failing stage is recorded in [`RunReport::errors`] / [`RunReport::stages`] and the
//! independent stages still run. One Paper "play" container serves compare-net and is removed
//! at the end (also on errors).
//!
//! Stages, in order (each timed into [`RunReport::stages`]):
//!
//! 1. `paper-start` (unless `--skip-net`): `docker run` of the play container. It is created
//!    first so that its startup (downloading Paper, about 40 s) overlaps the disk stages;
//! 2. `paper-gen` (unless `--skip-disk`): a throwaway container pregenerates the square and
//!    its world is copied to `<out>/paper/world`;
//! 3. `plank-gen` (unless `--skip-disk`): Plank's side, written as a dump to `<out>/plank`, or
//!    with `--plank-anvil` the real server's Anvil world in `<out>/plank/world` (by default
//!    the server runs with `[light] write-trusted`, D36, and no `light.unknown` row excuses
//!    its light; with `--no-write-trusted` the D36 pin does);
//! 4. `compare-disk` (unless `--skip-disk`, and only when 2 and 3 succeeded);
//! 5. `paper-ready`: waits for the play container;
//! 6. `compare-net`.
//!
//! A stage that panics is reported like a failing one (the play container is still removed).
//!
//! **Owner: WP-A.**

use std::any::Any;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};

use crate::diff::{DiffReport, Verdict};
use crate::known::KnownDifferences;
use crate::paper::{self, PaperContainer};
use crate::plank_source;
use crate::report::{RunReport, StageInfo};
use crate::settings::{
    CompareDiskOptions, CompareNetOptions, OVERWORLD, PaperGenOptions, PlankSource, RunOptions,
};
use crate::{disk, net, spread};

/// Runs every stage and returns the combined report (not yet written).
pub fn run(options: &RunOptions, known: &KnownDifferences) -> Result<RunReport> {
    let out = std::path::absolute(&options.out_dir)?;
    fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let world = &options.world;
    let mut report = RunReport::new("World lab: run");
    report.spec = Some(world.clone());
    println!("[run] output: {}", out.display());

    // The network comparison walks the overworld only.
    let skip_net = options.skip_net || options.dimension != OVERWORLD;
    if skip_net && !options.skip_net {
        println!(
            "[run] compare-net skipped: it only visits the overworld, not {}",
            options.dimension
        );
    }
    let play = if skip_net {
        None
    } else {
        stage(&mut report, "paper-start", || {
            let container = PaperContainer::start(world, &options.paper, false)?;
            let detail = format!("{} at {}", container.name(), container.game_addr());
            Ok((container, detail))
        })
    };

    if !options.skip_disk {
        disk_stages(options, known, &out, &mut report);
    }

    if let Some(container) = play {
        let ready = stage(&mut report, "paper-ready", || {
            container.wait_ready()?;
            Ok(((), container.name().to_owned()))
        });
        if ready.is_some() {
            net_stage(options, known, &container, &mut report);
        }
        if let Err(e) = container.remove() {
            report
                .errors
                .push(format!("removing the play container: {e:#}"));
        }
    }
    Ok(report)
}

/// paper-gen, plank-gen and compare-disk.
fn disk_stages(options: &RunOptions, known: &KnownDifferences, out: &Path, report: &mut RunReport) {
    let world = &options.world;
    let paper_dir = out.join("paper");
    let plank_dir = out.join("plank");

    let paper = stage(report, "paper-gen", || {
        let outcome = paper::paper_gen(&PaperGenOptions {
            world: world.clone(),
            dimension: options.dimension.clone(),
            paper: options.paper.clone(),
            pregen: options.pregen,
            out: paper_dir.clone(),
        })?;
        let detail = format!(
            "{} of {} chunks full ({})",
            outcome.info.chunks_full,
            outcome.info.chunks_requested,
            outcome.info.pregen.as_deref().unwrap_or("?")
        );
        Ok((outcome, detail))
    });
    let second_world = if options.paper_twice {
        stage(report, "paper-gen-2", || {
            let outcome = paper::paper_gen(&PaperGenOptions {
                world: world.clone(),
                dimension: options.dimension.clone(),
                paper: options.paper.clone(),
                pregen: options.pregen,
                out: out.join("paper2"),
            })?;
            let detail = format!("{} chunks full", outcome.info.chunks_full);
            Ok((outcome.world_dir, detail))
        })
    } else {
        None
    };
    let paper_world = paper.map(|outcome| {
        let world_dir = outcome.world_dir.clone();
        report.paper = Some(outcome.info);
        world_dir
    });

    let plank_side = if options.plank_anvil {
        PlankSource::AnvilWorld(plank_dir.join("world"))
    } else {
        PlankSource::Dump(plank_dir.clone())
    };
    let plank = stage(report, "plank-gen", || {
        if options.plank_anvil {
            plank_source::plank_server_gen(
                world,
                &options.dimension,
                &plank_dir,
                options.write_trusted,
            )?;
        } else {
            plank_source::plank_gen(world, &options.dimension, &plank_dir)?;
        }
        let (generated, _) = plank_source::load(&plank_side, &options.dimension)?;
        let detail = format!("{} chunks", generated.chunks.len());
        Ok((generated.source, detail))
    });
    let plank_ok = plank.is_some();
    if let Some(source) = plank {
        report.plank = Some(source);
    }

    // Plank's own Anvil world carries trusted light only with `write-trusted` (D36).
    let light_known;
    let known = if options.plank_anvil {
        light_known = known.clone().for_light_trust(options.write_trusted);
        &light_known
    } else {
        known
    };
    match paper_world {
        Some(paper_world) if plank_ok => {
            let comparison = stage(report, "compare-disk", || {
                let comparison = disk::compare_disk_with_stats(
                    &CompareDiskOptions {
                        paper_world,
                        plank: plank_side.clone(),
                        dimension: options.dimension.clone(),
                        filter: Some(world.clone()),
                        diff: options.diff.clone(),
                    },
                    known,
                    false,
                )?;
                let mut detail = diff_detail(&comparison.diff);
                if let Some(stats) = &comparison.stats {
                    detail = format!("{detail}; statistics {}", stats.summary_line());
                }
                Ok((comparison, detail))
            });
            if let Some(comparison) = comparison {
                report.disk = Some(comparison.diff);
                report.stats = comparison.stats;
            }
            if let Some(second_world) = second_world {
                spread_stage(options, known, second_world, plank_side.clone(), report);
            }
        }
        _ => skipped(report, "compare-disk", "paper-gen or plank-gen failed"),
    }
}

/// The table of the two Paper worlds' spread ([`spread::spread_lines`]): printed and added to
/// the statistics' notes. The verdict stays the first Paper world's.
fn spread_stage(
    options: &RunOptions,
    known: &KnownDifferences,
    second_world: PathBuf,
    plank: PlankSource,
    report: &mut RunReport,
) {
    let second = stage(report, "compare-spread", || {
        let comparison = disk::compare_disk_with_stats(
            &CompareDiskOptions {
                paper_world: second_world,
                plank,
                dimension: options.dimension.clone(),
                filter: Some(options.world.clone()),
                diff: options.diff.clone(),
            },
            known,
            true,
        )?;
        let stats = comparison.stats.context("no statistics")?;
        let detail = stats.summary_line();
        Ok((stats, detail))
    });
    if let (Some(second), Some(first)) = (second, report.stats.as_mut()) {
        let lines = spread::spread_lines(first, &second);
        for line in &lines {
            println!("{line}");
        }
        first.notes.extend(lines);
    }
}

/// compare-net with the play container.
fn net_stage(
    options: &RunOptions,
    known: &KnownDifferences,
    container: &PaperContainer,
    report: &mut RunReport,
) {
    let diff = stage(report, "compare-net", || {
        let diff = net::compare_net_with(
            &CompareNetOptions {
                world: options.world.clone(),
                positions: options.positions.clone(),
                paper: options.paper.clone(),
                diff: options.diff.clone(),
            },
            container,
            known,
        )?;
        let detail = diff_detail(&diff);
        Ok((diff, detail))
    });
    report.net = diff;
}

/// Runs one stage: times it, records it in `report.stages` and, on an error or a panic, in
/// `report.errors`. `f` returns the value and a one-line summary.
fn stage<T>(
    report: &mut RunReport,
    name: &str,
    f: impl FnOnce() -> Result<(T, String)>,
) -> Option<T> {
    println!("[run] {name} ...");
    let started = Instant::now();
    let outcome = match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(panic) => Err(anyhow::anyhow!("panicked: {}", panic_message(&*panic))),
    };
    let seconds = started.elapsed().as_secs_f64();
    match outcome {
        Ok((value, detail)) => {
            println!("[run] {name} done in {seconds:.1} s: {detail}");
            report.stages.push(StageInfo {
                name: name.to_owned(),
                seconds,
                ok: true,
                detail: Some(detail),
            });
            Some(value)
        }
        Err(e) => {
            let message = format!("{e:#}");
            println!("[run] {name} failed after {seconds:.1} s: {message}");
            report.stages.push(StageInfo {
                name: name.to_owned(),
                seconds,
                ok: false,
                detail: Some(message.clone()),
            });
            report.errors.push(format!("{name}: {message}"));
            None
        }
    }
}

/// Records a stage that did not run because an earlier one failed (the earlier failure is
/// already in `report.errors`).
fn skipped(report: &mut RunReport, name: &str, why: &str) {
    println!("[run] {name} skipped: {why}");
    report.stages.push(StageInfo {
        name: name.to_owned(),
        seconds: 0.0,
        ok: false,
        detail: Some(format!("skipped: {why}")),
    });
}

/// `equal, 289 chunks` and the like.
fn diff_detail(diff: &DiffReport) -> String {
    let verdict = match diff.verdict() {
        Verdict::Equal => "equal",
        Verdict::KnownOnly => "known differences only",
        Verdict::Different => "different",
        Verdict::NotCompared => "nothing compared",
    };
    format!(
        "{verdict}, {} chunks compared, {} only Paper, {} only Plank",
        diff.chunks_compared,
        diff.only_left.len(),
        diff.only_right.len()
    )
}

fn panic_message(panic: &(dyn Any + Send)) -> String {
    if let Some(text) = panic.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = panic.downcast_ref::<String>() {
        text.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChunkCoord;
    use crate::settings::{
        DEFAULT_SEED, DiffOptions, LevelType, PaperOptions, PregenStrategy, WorldSpec,
    };

    fn options(out: &Path) -> RunOptions {
        RunOptions {
            dimension: crate::settings::OVERWORLD.to_owned(),
            world: WorldSpec {
                version: "26.3".to_owned(),
                level_type: LevelType::Flat,
                seed: DEFAULT_SEED,
                generator_settings: None,
                structures: false,
                center: ChunkCoord::new(0, 0),
                radius: 1,
            },
            paper: PaperOptions::default(),
            pregen: PregenStrategy::Auto,
            diff: DiffOptions::default(),
            skip_disk: true,
            paper_twice: false,
            plank_anvil: false,
            write_trusted: false,
            skip_net: true,
            positions: Vec::new(),
            out_dir: out.to_path_buf(),
        }
    }

    #[test]
    fn nothing_to_do_gives_an_empty_report() {
        let out = std::env::temp_dir().join(format!("worldlab-run-test-{}", std::process::id()));
        let report = run(&options(&out), &KnownDifferences::default()).unwrap();
        assert!(out.is_dir());
        assert!(report.stages.is_empty() && report.errors.is_empty());
        assert_eq!(report.spec.as_ref().map(|s| s.radius), Some(1));
        assert!(report.disk.is_none() && report.net.is_none());
        fs::remove_dir_all(&out).ok();
    }

    #[test]
    fn stages_record_success_errors_and_panics() {
        let mut report = RunReport::new("test");
        assert_eq!(
            stage(&mut report, "ok", || Ok((7, "seven".to_owned()))),
            Some(7)
        );
        assert_eq!(
            stage::<u8>(&mut report, "err", || Err(anyhow::anyhow!("boom"))),
            None
        );
        assert_eq!(
            stage::<u8>(&mut report, "panic", || panic!("kaput {}", 1)),
            None
        );
        skipped(&mut report, "later", "err failed");
        let names: Vec<(&str, bool)> = report
            .stages
            .iter()
            .map(|s| (s.name.as_str(), s.ok))
            .collect();
        assert_eq!(
            names,
            [
                ("ok", true),
                ("err", false),
                ("panic", false),
                ("later", false)
            ]
        );
        assert_eq!(report.stages[0].detail.as_deref(), Some("seven"));
        assert_eq!(report.errors, ["err: boom", "panic: panicked: kaput 1"]);
    }
}
