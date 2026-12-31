//! Paper's `unsupported-settings` keys that Plank follows: one scene per key on a throwaway
//! Paper with the key on and an in-process Plank with it on, both frozen and stepped. Each scene
//! asks both servers the same questions; the answers must be equal and show the technique open.
//! The rules are the same code in both releases; the scenes run on 26.3, the release whose
//! reference container every Docker run has.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_technical::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::time::Duration;

use anyhow::Result;
use plank_testkit::inventory_cases::side_by_side;
use plank_testkit::tick_cases::{Kind, TickScript, TickServer, TickSetup};
use plank_types::UnsupportedSettings;

const CHUNK_QUIET: Duration = Duration::from_millis(1500);
const YES: &str = "Test passed";
const NO: &str = "Test failed";

/// A scene: the commands that build and trigger it, the ticks it runs, and each question with
/// the start of the answer an open technique gives.
struct Scene {
    build: &'static [&'static str],
    steps: u32,
    ask: &'static [(&'static str, &'static str)],
}

async fn play(server: &TickServer, scene: &Scene) -> Result<Vec<String>> {
    let mut s = TickScript::start(server, &["Alpha"]).await?;
    s.settle_chunks(CHUNK_QUIET).await?;
    for command in scene.build {
        let answer = s.command(command).await?;
        println!("{:?} `{command}`: {}", s.kind(), answer.trim());
    }
    s.steps("run", scene.steps).await?;
    let mut answers = Vec::new();
    for (question, _) in scene.ask {
        let answer = s.command(question).await?;
        println!("{:?} `{question}`: {}", s.kind(), answer.trim());
        answers.push(answer.trim().to_owned());
    }
    Ok(answers)
}

fn run(kind: Kind, setup: &TickSetup, scene: &Scene, started: Option<&dyn Fn()>) -> Vec<String> {
    let server =
        TickServer::start(kind, setup).unwrap_or_else(|e| panic!("starting {kind:?}: {e:#}"));
    if let Some(started) = started {
        started();
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let answers = runtime.block_on(play(&server, scene));
    let stopped = server.stop();
    let answers = answers.unwrap_or_else(|e| panic!("{kind:?} scene failed: {e:#}"));
    drop(stopped.unwrap_or_else(|e| panic!("stopping {kind:?}: {e:#}")));
    answers
}

/// Plays `scene` with `unsupported` on both servers.
fn compare(unsupported: UnsupportedSettings, dimensions: bool, scene: &Scene) {
    let setup = TickSetup {
        unsupported,
        dimensions: dimensions.then(|| "minecraft:flat".to_owned()),
        ..TickSetup::default()
    };
    let (paper, plank) = side_by_side(
        |started| run(Kind::Paper, &setup, scene, Some(&|| started.now())),
        || run(Kind::Plank, &setup, scene, None),
    );
    for ((question, open), answer) in scene.ask.iter().zip(&paper) {
        assert!(answer.starts_with(open), "Paper, `{question}`: {answer}");
    }
    assert_eq!(paper, plank, "Paper | Plank");
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn a_pushed_block_is_carried_as_read_before_the_move() {
    compare(
        UnsupportedSettings {
            allow_piston_duplication: true,
            ..UnsupportedSettings::default()
        },
        false,
        &Scene {
            build: &[
                "setblock 0 -60 0 minecraft:piston[facing=east] strict",
                "setblock 1 -60 0 minecraft:oak_fence[east=true] strict",
                "setblock 2 -60 0 minecraft:stone strict",
                "setblock -1 -60 0 minecraft:redstone_block",
            ],
            steps: 1,
            ask: &[(
                "data get block 2 -60 0 blockState.properties.east",
                "2, -60, 0 has the following block data: \"true\"",
            )],
        },
    );
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn a_blast_on_a_moving_head_leaves_what_is_behind_it() {
    compare(
        UnsupportedSettings {
            allow_headless_pistons: true,
            ..UnsupportedSettings::default()
        },
        false,
        &Scene {
            build: &[
                "setblock 0 -60 0 minecraft:obsidian strict",
                "setblock 1 -60 0 minecraft:moving_piston[facing=east]{source:1b,extending:1b,\
                 facing:5,progress:0.0f,blockState:{id:\"minecraft:piston_head\",\
                 properties:{facing:\"east\"}}} strict",
                "summon minecraft:tnt 2.5 -60 0.5 {fuse:1}",
            ],
            steps: 2,
            ask: &[
                ("execute if block 0 -60 0 minecraft:obsidian", YES),
                ("execute if block 1 -60 0 minecraft:moving_piston", NO),
            ],
        },
    );
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn open_block_breaking_retracts_a_piston_into_bedrock() {
    compare(
        UnsupportedSettings {
            allow_permanent_block_break_exploits: true,
            ..UnsupportedSettings::default()
        },
        false,
        &Scene {
            build: &[
                "setblock 0 -60 0 minecraft:piston[facing=east,extended=true] strict",
                "setblock 1 -60 0 minecraft:bedrock strict",
                "setblock 0 -59 0 minecraft:stone",
            ],
            steps: 4,
            ask: &[
                (
                    "execute if block 0 -60 0 minecraft:piston[extended=false]",
                    YES,
                ),
                ("execute if block 1 -60 0 minecraft:air", YES),
            ],
        },
    );
}

#[test]
#[ignore = "differential: needs Docker (throwaway Paper)"]
fn a_block_crossing_an_end_portal_lands_and_travels() {
    compare(
        UnsupportedSettings {
            allow_unsafe_end_portal_teleportation: true,
            ..UnsupportedSettings::default()
        },
        true,
        &Scene {
            build: &[
                "setblock 1 -60 0 minecraft:end_portal strict",
                "summon minecraft:falling_block 0.6 -58 0.5 \
                 {BlockState:{id:\"minecraft:sand\"},Time:1,Motion:[0.0,-2.0,0.0]}",
            ],
            steps: 20,
            ask: &[
                ("execute if block 0 -60 0 minecraft:sand", YES),
                (
                    "execute in minecraft:the_end if block 100 49 0 minecraft:sand",
                    YES,
                ),
            ],
        },
    );
}
