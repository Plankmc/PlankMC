//! Block changes by touch against a throwaway Paper (26.3 and 26.4).
//!
//! What entities do to the blocks they land on, stand in or drive into: the scenarios share
//! the lab of [`crate::differential_mobs`] and compare the END STATE each server holds, read
//! with `execute if` and `data get`, never how long it took. Paper's run also fails when the
//! scene did not have its effect there, so two servers that both did nothing cannot pass.
//!
//! * [`farmland_trample`]: a cow and a player fall four blocks onto farmland. Vanilla draws
//!   `nextFloat < fall distance - 0.5`, which a fall of four always passes.
//! * [`turtle_egg_trample`]: a cow, then a player, fall onto an egg until it breaks (one
//!   chance in three per landing; forty landings miss once in ten million).
//! * [`boat_lily_pad`]: a boat dropped onto a lily pad breaks it.
//! * [`ravager_crops`]: a ravager over ripe wheat, with `mob_griefing` on and off.
//! * [`bee_eyeblossom`]: a bee in an open eyeblossom is poisoned, in a closed one it is not.
//! * [`falling_block_frogspawn`]: sand falling through frogspawn destroys it. The water is
//!   two deep, so the block that lands leaves the frogspawn its support.
//! * [`budding_amethyst`]: at a high random tick speed all six faces end as clusters.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_block_contact::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::time::Duration;

use anyhow::{Result, bail, ensure};
use plank_protocol::packets::play::{ClientTickEnd, MovePlayerPos, move_flags};
use plank_testkit::tick_cases::Kind;

use crate::differential_mobs::{ALPHA, Lab, preamble};

/// Declares a scene for both versions: `$name` against Paper 26.3 and `$name_26_4` against
/// Paper 26.4, running the same `$body`.
macro_rules! scene {
    ($name:ident, $name_26_4:ident, $label:literal, $body:ident) => {
        #[test]
        #[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
        fn $name() {
            crate::differential_mobs::differential($label, |lab| Box::pin($body(lab)));
        }

        #[test]
        #[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
        fn $name_26_4() {
            plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
            let mut setup = crate::differential_mobs::setup();
            setup.version = plank_data::GameVersion::V26_4;
            crate::differential_mobs::differential_with(&setup, concat!($label, "_26_4"), |lab| {
                Box::pin($body(lab))
            });
        }
    };
}
pub(crate) use scene;

// =============================================================================================
// State queries
// =============================================================================================

/// The result of an `execute if` answer. Any other answer (a parse error, say) is an error, so
/// a condition a server cannot evaluate never reads as false.
pub(crate) fn condition_result(answer: &str) -> Option<bool> {
    if answer.contains("Test passed") {
        Some(true)
    } else if answer.contains("Test failed") {
        Some(false)
    } else {
        None
    }
}

/// Whether each `execute if <condition>` passes on this server.
pub(crate) async fn passes(lab: &mut Lab<'_>, conditions: &[String]) -> Result<Vec<bool>> {
    let commands: Vec<String> = conditions
        .iter()
        .map(|c| format!("execute if {c}"))
        .collect();
    let commands: Vec<&str> = commands.iter().map(String::as_str).collect();
    let answers = lab.s.commands(&commands).await?;
    let mut out = Vec::new();
    for (command, answer) in commands.iter().zip(&answers) {
        let Some(result) = condition_result(answer) else {
            bail!("`{command}` answered {answer:?}");
        };
        out.push(result);
    }
    Ok(out)
}

/// [`passes`] for one condition.
pub(crate) async fn holds(lab: &mut Lab<'_>, condition: &str) -> Result<bool> {
    Ok(passes(lab, &[condition.to_owned()]).await? == [true])
}

/// Writes whether `condition` holds, and fails on Paper when it is not `expected`: there the
/// scene itself would be broken.
async fn state(lab: &mut Lab<'_>, what: &str, condition: &str, expected: bool) -> Result<()> {
    let got = holds(lab, condition).await?;
    lab.out.push(format!("  {what}: {got}"));
    ensure!(
        lab.s.kind() != Kind::Paper || got == expected,
        "{what}: Paper answered {got} to `{condition}`, the scene expects {expected}"
    );
    Ok(())
}

// =============================================================================================
// Falls
// =============================================================================================

/// Alpha is put at `top` and sends one `move_player_pos` per block down to `land`, on the
/// ground only in the last. The player ticks on while the game is frozen, so no step is run.
async fn drop_player(lab: &mut Lab<'_>, x: f64, z: f64, top: f64, land: f64) -> Result<()> {
    lab.cmd(&format!("tp Alpha {x} {top} {z}")).await?;
    let mut y = top;
    while y > land {
        y = (y - 1.0).max(land);
        let session = lab.s.session(ALPHA)?;
        session
            .send(&MovePlayerPos {
                x,
                y,
                z,
                flags: if y > land { 0 } else { move_flags::ON_GROUND },
            })
            .await?;
        session.send(&ClientTickEnd).await?;
        session.pump_for(Duration::from_millis(60)).await?;
    }
    lab.s.settle().await
}

/// A survival player in daylight reach of nothing: resistance keeps the falls harmless.
async fn survival_alpha(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha",
        "effect give Alpha minecraft:resistance infinite 4 true",
    ])
    .await
}

scene!(
    farmland_trample,
    farmland_trample_26_4,
    "block_contact_farmland",
    farmland_body
);

async fn farmland_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.out.push("## farmland".to_owned());
    lab.cmds(&[
        "setblock 4 -61 4 minecraft:farmland",
        "setblock 8 -61 4 minecraft:farmland",
    ])
    .await?;
    lab.summon(
        "cow",
        "cow",
        [4.5, -56.0, 4.5],
        "{Tags:[\"m\"],PersistenceRequired:1b}",
    )
    .await?;
    lab.s.run_ticks("cow falls", 40).await?;
    state(
        lab,
        "cow: farmland is dirt",
        "block 4 -61 4 minecraft:dirt",
        true,
    )
    .await?;

    survival_alpha(lab).await?;
    // Farmland is 15/16 of a block high.
    drop_player(lab, 8.5, 4.5, -56.0625, -60.0625).await?;
    lab.s.run_ticks("after the player's fall", 2).await?;
    state(
        lab,
        "player: farmland is dirt",
        "block 8 -61 4 minecraft:dirt",
        true,
    )
    .await
}

scene!(
    turtle_egg_trample,
    turtle_egg_trample_26_4,
    "block_contact_turtle_egg",
    turtle_egg_body
);

/// The landings after which a one-egg block that still stands counts as never broken.
const EGG_LANDINGS: u32 = 40;

async fn turtle_egg_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.out.push("## turtle eggs".to_owned());
    lab.cmd("setblock 4 -60 4 minecraft:turtle_egg[eggs=1]")
        .await?;
    for _ in 0..EGG_LANDINGS {
        lab.summon(
            "cow",
            "cow",
            [4.5, -57.0, 4.5],
            "{Tags:[\"m\"],PersistenceRequired:1b}",
        )
        .await?;
        lab.s.run_ticks("cow lands", 20).await?;
        let broken = !holds(lab, "block 4 -60 4 minecraft:turtle_egg").await?;
        lab.cmd("kill @e[type=!minecraft:player]").await?;
        lab.s.run_ticks("clear", 22).await?;
        if broken {
            break;
        }
    }
    state(
        lab,
        "cow: the egg is gone",
        "block 4 -60 4 minecraft:air",
        true,
    )
    .await?;

    survival_alpha(lab).await?;
    lab.cmd("setblock 8 -60 4 minecraft:turtle_egg[eggs=1]")
        .await?;
    // A single egg is 7/16 of a block high.
    let land = -59.5625;
    for _ in 0..EGG_LANDINGS {
        drop_player(lab, 8.5, 4.5, land + 2.0, land).await?;
        lab.s.run_ticks("after a landing", 1).await?;
        if !holds(lab, "block 8 -60 4 minecraft:turtle_egg").await? {
            break;
        }
    }
    state(
        lab,
        "player: the egg is gone",
        "block 8 -60 4 minecraft:air",
        true,
    )
    .await
}

// =============================================================================================
// Lily pad, ravager, eyeblossom, frogspawn
// =============================================================================================

scene!(
    boat_lily_pad,
    boat_lily_pad_26_4,
    "block_contact_lily_pad",
    lily_pad_body
);

async fn lily_pad_body(lab: &mut Lab<'_>) -> Result<()> {
    // Both servers keep sending the boat's position while it floats, and the scene compares
    // the blocks and the item only: movement does not keep a settle waiting.
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.out.push("## boat on a lily pad".to_owned());
    lab.cmds(&[
        "fill 3 -61 3 5 -61 5 minecraft:water",
        "setblock 4 -60 4 minecraft:lily_pad",
    ])
    .await?;
    lab.summon("boat", "oak_boat", [4.5, -58.0, 4.5], "{Tags:[\"m\"]}")
        .await?;
    lab.s.run_ticks("boat falls", 40).await?;
    state(lab, "the pad is gone", "block 4 -60 4 minecraft:air", true).await?;
    state(
        lab,
        "the pad dropped",
        "entity @e[type=minecraft:item,nbt={Item:{id:\"minecraft:lily_pad\"}}]",
        true,
    )
    .await
}

scene!(
    ravager_crops,
    ravager_crops_26_4,
    "block_contact_ravager",
    ravager_body
);

async fn ravager_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    for griefing in [true, false] {
        lab.out.push(format!("## ravager, mob_griefing {griefing}"));
        // A pen of the wheat's size: the ravager (1.95 wide) covers every cell from the
        // middle, on the tick it first moves.
        lab.cmds(&[
            &format!("gamerule mob_griefing {griefing}"),
            "fill 2 -60 2 6 -57 6 minecraft:glass",
            "fill 3 -60 3 5 -57 5 minecraft:air",
            "fill 3 -61 3 5 -61 5 minecraft:farmland",
            "fill 3 -60 3 5 -60 5 minecraft:wheat[age=7]",
        ])
        .await?;
        lab.summon(
            "ravager",
            "ravager",
            [4.5, -60.0, 4.5],
            "{Tags:[\"m\"],PersistenceRequired:1b}",
        )
        .await?;
        lab.s.run_ticks("ravager in the wheat", 20).await?;
        let cells: Vec<String> = (3..=5)
            .flat_map(|x| (3..=5).map(move |z| format!("block {x} -60 {z} minecraft:wheat")))
            .collect();
        let left = passes(lab, &cells).await?.iter().filter(|&&w| w).count();
        let expected = if griefing { 0 } else { 9 };
        lab.out.push(format!("  wheat cells left: {left}"));
        ensure!(
            lab.s.kind() != Kind::Paper || left == expected,
            "Paper left {left} wheat cells with mob_griefing {griefing}"
        );
        state(
            lab,
            "wheat dropped",
            "entity @e[type=minecraft:item,nbt={Item:{id:\"minecraft:wheat\"}}]",
            griefing,
        )
        .await?;
        lab.cmd("kill @e[type=!minecraft:player]").await?;
        lab.s.run_ticks("clear", 22).await?;
        // The kill's own drops.
        lab.cmd("kill @e[type=minecraft:item]").await?;
    }
    Ok(())
}

scene!(
    bee_eyeblossom,
    bee_eyeblossom_26_4,
    "block_contact_eyeblossom",
    eyeblossom_body
);

async fn eyeblossom_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    // Random ticks are off, so neither flower opens or closes.
    for (flower, poisons) in [("open_eyeblossom", true), ("closed_eyeblossom", false)] {
        lab.out.push(format!("## bee in {flower}"));
        lab.cmds(&[
            "fill 3 -60 3 5 -59 5 minecraft:glass",
            &format!("setblock 4 -60 4 minecraft:{flower}"),
        ])
        .await?;
        lab.summon(
            "bee",
            "bee",
            [4.5, -60.0, 4.5],
            "{Tags:[\"m\"],PersistenceRequired:1b}",
        )
        .await?;
        lab.steps("in the flower", 5).await?;
        state(
            lab,
            "the bee is poisoned",
            "entity @e[type=minecraft:bee,nbt={active_effects:[{id:\"minecraft:poison\"}]}]",
            poisons,
        )
        .await?;
        state(
            lab,
            "the bee is alive",
            "entity @e[type=minecraft:bee]",
            true,
        )
        .await?;
        lab.cmd("kill @e[type=!minecraft:player]").await?;
        lab.s.run_ticks("clear", 22).await?;
    }
    Ok(())
}

scene!(
    falling_block_frogspawn,
    falling_block_frogspawn_26_4,
    "block_contact_frogspawn",
    frogspawn_body
);

async fn frogspawn_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.out.push("## sand through frogspawn".to_owned());
    lab.cmds(&[
        "setblock 4 -62 4 minecraft:water",
        "setblock 4 -61 4 minecraft:water",
        "setblock 4 -60 4 minecraft:frogspawn",
    ])
    .await?;
    state(
        lab,
        "frogspawn placed",
        "block 4 -60 4 minecraft:frogspawn",
        true,
    )
    .await?;
    lab.summon(
        "sand",
        "falling_block",
        [4.5, -56.0, 4.5],
        "{BlockState:{Name:\"minecraft:sand\"},Time:1}",
    )
    .await?;
    lab.s.run_ticks("sand falls", 40).await?;
    state(lab, "the sand landed", "block 4 -62 4 minecraft:sand", true).await?;
    state(
        lab,
        "the frogspawn is gone",
        "block 4 -60 4 minecraft:air",
        true,
    )
    .await
}

// =============================================================================================
// Budding amethyst
// =============================================================================================

scene!(
    budding_amethyst,
    budding_amethyst_26_4,
    "block_contact_budding_amethyst",
    amethyst_body
);

/// The blocks of ticks after which a face without a cluster counts as never grown. At 1000
/// random ticks per section and tick a face takes its four stages in about 500 ticks on
/// average; 4000 ticks miss a face about once in a million runs.
const GROWTH_BLOCKS: u32 = 40;

async fn amethyst_body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.out.push("## budding amethyst".to_owned());
    lab.cmd("setblock 4 -58 4 minecraft:budding_amethyst")
        .await?;
    let faces: Vec<String> = [
        ("up", (4, -57, 4)),
        ("down", (4, -59, 4)),
        ("east", (5, -58, 4)),
        ("west", (3, -58, 4)),
        ("south", (4, -58, 5)),
        ("north", (4, -58, 3)),
    ]
    .iter()
    .map(|(facing, (x, y, z))| {
        format!("block {x} {y} {z} minecraft:amethyst_cluster[facing={facing}]")
    })
    .collect();
    lab.cmd("gamerule random_tick_speed 1000").await?;
    for _ in 0..GROWTH_BLOCKS {
        lab.s.run_ticks("growing", 100).await?;
        if passes(lab, &faces).await?.iter().all(|&grown| grown) {
            break;
        }
    }
    lab.cmd("gamerule random_tick_speed 0").await?;
    for face in &faces {
        state(lab, face, face, true).await?;
    }
    Ok(())
}

#[test]
fn unit_condition_answers() {
    assert_eq!(condition_result("Test passed"), Some(true));
    assert_eq!(condition_result("Test passed, count: 2"), Some(true));
    assert_eq!(condition_result("Test failed"), Some(false));
    assert_eq!(condition_result("Unknown or incomplete command"), None);
}
