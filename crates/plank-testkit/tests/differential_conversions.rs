//! Natural mob conversions from a zero counter against a throwaway Paper (26.3 and 26.4).
//!
//! Each mob is summoned with no conversion timer into the medium that converts it, so the
//! server has to find it there, count up and then count down: a zombie and a husk in water two
//! deep (600 + 300 ticks), a skeleton in powder snow two deep (140 + 300 ticks). Compared: the
//! tick after the summon at which the new mob reaches the client, the conversion's packets and
//! what the new mob kept.
//!
//! The result does not depend on random draws or wall time: the cell is one block wide and
//! closed with glass above, so the mob's eyes cannot leave the medium whatever its goals do,
//! mobs tick only on stepped ticks, and the counters count game ticks. The mob's position in
//! the cell and its drawn attributes are left out. The NBT of the summon skips the random
//! spawn set-up, so the equipment and name are exactly the given ones.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_conversions::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use anyhow::{Result, ensure};
use plank_testkit::tick_cases::Kind;

use crate::differential_block_contact::{holds, scene};
use crate::differential_mobs::{Lab, Style, preamble};

/// The ticks single-stepped around the expected conversion, half before and half after it.
const WINDOW: u32 = 80;

/// One conversion.
struct Case {
    kind: &'static str,
    target: &'static str,
    medium: &'static str,
    /// The ticks the official counters need: the affliction time and then the conversion time.
    expected: u32,
}

/// The line as the conversion compares it (`None`: left out). The new mob's spawn without its
/// position, removals, equipment and level events; its attributes, data and sounds are drawn
/// or follow its random position.
fn conversion_line(line: &str) -> Option<String> {
    match line.split(' ').next().unwrap_or("") {
        "add_entity" => Some(line.split(" at (").next().unwrap_or(line).to_owned()),
        "remove" | "equipment" | "level_event" => Some(line.to_owned()),
        _ => None,
    }
}

/// Whether record `index` holds the spawn of a `target`.
fn spawned(lab: &Lab<'_>, index: usize, target: &str) -> bool {
    lab.record_lines(index, Style::QUIET)
        .iter()
        .any(|line| line.starts_with("add_entity ") && line.split(' ').nth(2) == Some(target))
}

async fn convert(lab: &mut Lab<'_>, case: &Case) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "fill 3 -60 3 5 -58 5 minecraft:glass",
        &format!("fill 4 -60 4 4 -59 4 minecraft:{}", case.medium),
    ])
    .await?;
    lab.summon(
        case.kind,
        case.kind,
        [4.5, -60.0, 4.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,CustomName:\"Kept\",equipment:{mainhand:{id:\"minecraft:iron_sword\",count:1},head:{id:\"minecraft:iron_helmet\",count:1}}}",
    )
    .await?;
    let from = lab.s.records().len();
    let long = case.expected - WINDOW / 2;
    lab.s.run_ticks("in the medium", long).await?;
    let mut at = spawned(lab, from, case.target).then(|| format!("before tick {long}"));
    for tick in long + 1..=long + WINDOW {
        if at.is_some() {
            break;
        }
        lab.steps(&format!("tick {tick}"), 1).await?;
        if spawned(lab, lab.s.records().len() - 1, case.target) {
            at = Some(format!("at tick {tick}"));
        }
    }
    ensure!(
        lab.s.kind() != Kind::Paper || at.is_some(),
        "Paper did not turn the {} into a {}",
        case.kind,
        case.target
    );
    lab.steps("after", 3).await?;
    let at = at.unwrap_or_else(|| "never".to_owned());
    lab.out.push(format!("## {} in {}", case.kind, case.medium));
    lab.out.push(format!("  {} appeared {at}", case.target));
    lab.window("conversion", from, Style::QUIET, &|l| conversion_line(l));
    let old = holds(lab, &format!("entity @e[type=minecraft:{}]", case.kind)).await?;
    lab.out
        .push(format!("  the {} is still there: {old}", case.kind));
    for path in [
        "CustomName",
        "equipment.mainhand.id",
        "equipment.head.id",
        "PersistenceRequired",
        "Tags",
    ] {
        let answer = lab
            .cmd(&format!(
                "data get entity @e[type=minecraft:{},limit=1] {path}",
                case.target
            ))
            .await?;
        lab.out.push(format!("  kept {path}: {answer}"));
    }
    Ok(())
}

scene!(
    zombie_in_water,
    zombie_in_water_26_4,
    "conversions_zombie",
    zombie_body
);

async fn zombie_body(lab: &mut Lab<'_>) -> Result<()> {
    let case = Case {
        kind: "zombie",
        target: "drowned",
        medium: "water",
        expected: 901,
    };
    convert(lab, &case).await
}

scene!(
    husk_in_water,
    husk_in_water_26_4,
    "conversions_husk",
    husk_body
);

async fn husk_body(lab: &mut Lab<'_>) -> Result<()> {
    let case = Case {
        kind: "husk",
        target: "zombie",
        medium: "water",
        expected: 901,
    };
    convert(lab, &case).await
}

scene!(
    skeleton_in_powder_snow,
    skeleton_in_powder_snow_26_4,
    "conversions_skeleton",
    skeleton_body
);

async fn skeleton_body(lab: &mut Lab<'_>) -> Result<()> {
    let case = Case {
        kind: "skeleton",
        target: "stray",
        medium: "powder_snow",
        expected: 441,
    };
    convert(lab, &case).await
}

#[test]
fn unit_conversion_lines() {
    assert_eq!(
        conversion_line("add_entity E2 drowned at (4.5, -60, 4.5) data 0").as_deref(),
        Some("add_entity E2 drowned")
    );
    for kept in [
        "remove [E1]",
        "equipment E2 mainhand=iron_sword",
        "level_event 1040 (4, -60, 4) 0",
    ] {
        assert_eq!(conversion_line(kept).as_deref(), Some(kept));
    }
    assert_eq!(conversion_line("entity_data E2 [9=20]"), None);
    assert_eq!(conversion_line("sound minecraft:entity.drowned.step"), None);
}
