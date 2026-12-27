//! What a second player gets of stacks he only sees, beside what Paper sends him (26.3 and
//! 26.4): dropped items, frames, stands, mobs, displays, thrown items, a shelf and the other
//! player's hands and head, each with a filled shulker box, a filled bundle and a loaded
//! crossbow, compared component by component. Per case the distinct stacks and tags he is
//! sent are compared, not how often or in which step the same one comes again.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_item_views::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// A linear script.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use plank_testkit::comparison_rules::{data_entries, data_line};

use crate::differential_mobs::{
    ALPHA, BRAVO, Lab, Style, differential_two_players, differential_with_players, preamble, setup,
};

/// The three stacks, as NBT and in the command item syntax.
const STACKS: [(&str, &str, &str); 3] = [
    (
        "box",
        "{id:\"minecraft:shulker_box\",count:1,components:{\"minecraft:container\":[{slot:0,\
         item:{id:\"minecraft:diamond\",count:64}}]}}",
        "shulker_box[container=[{slot:0,item:{id:\"minecraft:diamond\",count:64}}]]",
    ),
    (
        "bundle",
        "{id:\"minecraft:bundle\",count:1,components:{\"minecraft:bundle_contents\":\
         [{id:\"minecraft:stone\",count:32}]}}",
        "bundle[bundle_contents=[{id:\"minecraft:stone\",count:32}]]",
    ),
    (
        "crossbow",
        "{id:\"minecraft:crossbow\",count:1,components:{\"minecraft:charged_projectiles\":\
         [{id:\"minecraft:spectral_arrow\",count:1},{id:\"minecraft:arrow\",count:1},\
         {id:\"minecraft:arrow\",count:1}]}}",
        "crossbow[charged_projectiles=[{id:\"minecraft:spectral_arrow\",count:1},\
         {id:\"minecraft:arrow\",count:1},{id:\"minecraft:arrow\",count:1}]]",
    ),
];

/// Each entity that shows a stack: its label, its type and its data with `%` for the stack.
const SENDERS: [(&str, &str, &str); 8] = [
    ("dropped", "item", "Item:%,PickupDelay:32767s"),
    ("frame", "item_frame", "Item:%,Facing:1b,Fixed:1b"),
    ("stand", "armor_stand", "equipment:{mainhand:%}"),
    (
        "mob",
        "zombie",
        "equipment:{mainhand:%},NoAI:1b,PersistenceRequired:1b",
    ),
    ("display", "item_display", "item:%"),
    ("thrown", "snowball", "Item:%"),
    ("fireball", "small_fireball", "Item:%"),
    ("rocket", "firework_rocket", "FireworksItem:%,LifeTime:1000"),
];

/// What of `line` shows one of the stacks; `None` for any other line.
fn shown(line: &str) -> Option<String> {
    let of_a_stack = |text: &str| {
        ["shulker_box", "bundle", "crossbow"]
            .iter()
            .any(|name| text.contains(name))
    };
    if line.starts_with("equipment ") || line.starts_with("block_entity ") {
        return of_a_stack(line).then(|| line.to_owned());
    }
    let (label, mut entries) = data_entries(line)?;
    entries.retain(|(_, value)| of_a_stack(value));
    (!entries.is_empty()).then(|| data_line(label, &entries))
}

/// Writes under `title` the distinct stacks and tags Bravo is sent from record `from` on.
fn collect(lab: &mut Lab<'_>, title: &str, from: usize) {
    let lines: BTreeSet<String> = (from..lab.s.records().len())
        .flat_map(|index| lab.record_lines_of(BRAVO, index, Style::QUIET))
        .filter_map(|line| shown(&line))
        .collect();
    lab.out.push(format!("## {title}"));
    lab.out.extend(lines);
}

async fn body(lab: &mut Lab<'_>) -> Result<()> {
    preamble(lab).await?;
    lab.cmds(&[
        "gamemode creative Bravo",
        "fill -5 -61 -5 9 -61 9 minecraft:stone",
        "tp Bravo 0.5 -60 -2.5 0 0",
    ])
    .await?;
    lab.steps("in place", 5).await?;
    for (stack, nbt, held) in STACKS {
        for (name, kind, data) in SENDERS {
            let label = format!("{name} {stack}");
            let from = lab.s.records().len();
            let data = format!(
                "{{Tags:[\"v\"],NoGravity:1b,Silent:1b,{}}}",
                data.replace('%', nbt)
            );
            lab.summon(&label, kind, [2.5, -60.0, 2.5], &data).await?;
            lab.steps(&format!("{label} summoned"), 3).await?;
            lab.require_lines(from, &label, |line| shown(line).is_some())?;
            collect(lab, &label, from);
            lab.cmd("kill @e[tag=v]").await?;
            // A killed mob stays for its death animation.
            lab.steps(&format!("{label} gone"), 25).await?;
        }
        // A command records nothing by itself: the marks take in what it sends at once.
        let from = lab.s.records().len();
        let replaced = lab.s.begin();
        lab.cmd(&format!(
            "item replace entity Alpha weapon.mainhand with {held}"
        ))
        .await?;
        lab.cmd(&format!("item replace entity Alpha armor.head with {held}"))
            .await?;
        lab.s.end(&format!("{stack} replaced"), &replaced).await?;
        lab.steps(&format!("{stack} held"), 3).await?;
        let placed = lab.s.begin();
        lab.cmd(&format!(
            "setblock 2 -60 4 oak_shelf{{Items:[{}]}}",
            nbt.replacen('{', "{Slot:0b,", 1)
        ))
        .await?;
        lab.s.end(&format!("{stack} placed"), &placed).await?;
        lab.steps(&format!("{stack} on a shelf"), 3).await?;
        // Bravo has to be told of both, or two silent servers would compare equal.
        for event in ["equipment ", "block_entity "] {
            let told = (from..lab.s.records().len())
                .flat_map(|index| lab.record_lines_of(BRAVO, index, Style::QUIET))
                .any(|line| line.starts_with(event) && shown(&line).is_some());
            ensure!(told, "{stack}: Bravo got no {event}of it");
        }
        collect(lab, &format!("{stack} held and on a shelf"), from);
        lab.cmds(&[
            "setblock 2 -60 4 air",
            "item replace entity Alpha weapon.mainhand with air",
            "item replace entity Alpha armor.head with air",
        ])
        .await?;
        lab.steps(&format!("{stack} cleared"), 3).await?;
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank, two clients"]
fn item_views() {
    differential_two_players("item_views", |lab| Box::pin(body(lab)));
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode, two clients"]
fn item_views_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut later = setup();
    later.version = plank_data::GameVersion::V26_4;
    differential_with_players(
        &later,
        "item_views_26_4",
        |lab| Box::pin(body(lab)),
        &[ALPHA, BRAVO],
    );
}
