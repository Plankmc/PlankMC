//! v1.0: item frames, paintings and armor stands against a throwaway Paper 26.3.
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Anything a random decides is masked.
//!
//! * [`frame_use`]: a frame placed from its item on a wall, filled, rotated, hit twice.
//! * [`painting_variant`]: paintings placed on wall spaces of different sizes; the size
//!   decides the variants that fit (the drawn one among equals is masked).
//! * [`armor_stand`]: a stand placed from its item, equipped by click height, hit until broken.
//! * [`piston_statics`]: pistons facing a stand, a stand without gravity, an end crystal, a
//!   marker stand and an area effect cloud; where each is afterwards, for the server and for a
//!   client that sees it anew. Also on 26.4.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_statics::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines, clippy::cast_possible_truncation)]

use anyhow::Result;
use plank_protocol::packets::play::{Attack, Interact, InteractionHand, Punch};
use plank_protocol::types::{LpVec3, VarInt};
use plank_testkit::interaction::face_centre;
use plank_types::{BlockPos, Vec3};

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, mask, setup, without_pickup,
};
use plank_testkit::comparison_rules::sound_shape;

/// `Direction` ids of the wire.
const SOUTH: u8 = 3;
const UP: u8 = 1;

async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 10.5 -60 6.5 0 0",
        "time set 18000",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
    ])
    .await
}

/// A line of the trace: sounds lose their drawn pitch, spawns their drawn position, and the
/// items a break drops their random motion and position.
fn line(l: &str) -> Option<String> {
    let l = &without_pickup(l)?;
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    // A painting's `data` is its direction, which the labels read as an entity id when one
    // happens to have it: not a fact of the servers.
    let l = if l.starts_with("add_entity ") && l.contains("item") {
        mask(l, " at (", ") data")
    } else {
        l.to_owned()
    };
    if let Some(at) = l.find(" (owner ") {
        return Some(l[..at].to_owned());
    }
    if l.starts_with("motion ") || l.starts_with("sync ") || l.starts_with("move ") {
        return None;
    }
    Some(l)
}

async fn use_on(lab: &mut Lab<'_>, label: &str, pos: BlockPos, face: u8) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

async fn hit(lab: &mut Lab<'_>, label: &str, target: &str) -> Result<()> {
    let id = lab.entity_id(target)?;
    let marks = lab.s.begin();
    let session = lab.s.session(ALPHA)?;
    session
        .send(&Attack {
            entity_id: VarInt(id),
        })
        .await?;
    session.send(&Punch).await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

async fn interact_at(lab: &mut Lab<'_>, label: &str, target: &str, at: [f64; 3]) -> Result<()> {
    let id = lab.entity_id(target)?;
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&Interact {
            entity_id: VarInt(id),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(at[0], at[1], at[2])),
            using_secondary_action: false,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frame_use() {
    differential("statics_frame_use", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "fill 8 -60 4 14 -58 4 minecraft:stone",
                "give Alpha minecraft:item_frame 2",
            ])
            .await?;
            lab.steps("settle", 3).await?;
            let from = lab.s.records().len();
            // A frame from its item on the wall's south face, then a second on the same face.
            use_on(lab, "place a frame", BlockPos::new(10, -59, 4), SOUTH).await?;
            use_on(
                lab,
                "place on the same face",
                BlockPos::new(10, -59, 4),
                SOUTH,
            )
            .await?;
            // The top of a block takes a frame too (facing up).
            use_on(lab, "place on top", BlockPos::new(10, -58, 4), UP).await?;
            lab.steps("tick", 3).await?;
            lab.section("frame placement", from, Style::QUIET, &line);

            // A summoned frame: fill, rotate twice, hit (the item pops), hit (it breaks).
            lab.cmd("give Alpha minecraft:apple 8").await?;
            let frame = lab
                .summon(
                    "frame",
                    "item_frame",
                    [12.5, -58.5, 5.03125],
                    "{Tags:[\"f\"],Facing:3b}",
                )
                .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            // A tick step after each action: the tracker flushes that action before the
            // next one is sent, on both servers however loaded the host is (without it,
            // a lagging server batches the fill and the first rotate into one packet
            // while the other sends them apart).
            interact_at(lab, "fill", &frame, [0.0, 0.0, 0.0]).await?;
            lab.steps("tick", 1).await?;
            interact_at(lab, "rotate", &frame, [0.0, 0.0, 0.0]).await?;
            lab.steps("tick", 1).await?;
            interact_at(lab, "rotate again", &frame, [0.0, 0.0, 0.0]).await?;
            lab.steps("tick", 1).await?;
            hit(lab, "hit the item out", &frame).await?;
            lab.steps("tick", 1).await?;
            hit(lab, "break the frame", &frame).await?;
            lab.steps("drops", 3).await?;
            // What a break drops reaches the trackers in the action or a tick later: a set.
            lab.window("frame use and break", from, Style::QUIET, &line);
            Ok(())
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn painting_variant() {
    differential("statics_painting_variant", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                // A 1 by 1 space, then a 2 wide by 1 high one, then a 3 by 3 wall.
                "setblock 4 -60 4 minecraft:stone",
                "fill 7 -60 4 8 -60 4 minecraft:stone",
                "fill 12 -60 4 14 -58 4 minecraft:stone",
                "give Alpha minecraft:painting 8",
            ])
            .await?;
            lab.steps("settle", 3).await?;
            for (label, at) in [
                ("1x1 space", BlockPos::new(4, -60, 4)),
                ("2x1 space", BlockPos::new(7, -60, 4)),
                ("3x3 wall", BlockPos::new(13, -59, 4)),
            ] {
                // Stand within the block reach of the wall: the first spaces are far from the
                // preamble position, and a use that is out of reach changes nothing on either
                // server (an empty comparison).
                lab.cmd(&format!("tp Alpha {}.5 -60 {}.5 0 0", at.x + 2, at.z + 2))
                    .await?;
                let from = lab.s.records().len();
                use_on(lab, label, at, SOUTH).await?;
                lab.steps("tick", 3).await?;
                // The drawn variant among equals is masked; the shape of the trace is not.
                lab.section(label, from, Style::QUIET, &|l| {
                    let l = line(l)?;
                    // The variant's metadata is the only entity_data here and its value is
                    // random per server: whether it equals the default (and so is sent or
                    // skipped, vanilla's getNonDefaultValues) is random too. The spawn, the
                    // block updates and the ack still prove the placement.
                    if l.starts_with("entity_data ") {
                        None
                    } else {
                        Some(l)
                    }
                });
                lab.require_lines(from, label, |l| {
                    l.starts_with("add_entity") && l.contains("painting")
                })?;
            }
            Ok(())
        })
    });
}

/// A painting with its variant fixed by the item's component (kebab on a 1x1 space,
/// aztec on a 3x3 wall): the `entity_data` line carries the variant id, compared
/// unmasked — a holder raised twice on either side shows a different id here.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn painting_variant_fixed() {
    differential("statics_painting_variant_fixed", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "setblock 4 -60 4 minecraft:stone",
                "fill 12 -60 4 14 -58 4 minecraft:stone",
            ])
            .await?;
            lab.steps("settle", 3).await?;
            for (label, give, at) in [
                (
                    "kebab 1x1",
                    "give Alpha minecraft:painting[painting/variant=kebab] 1",
                    BlockPos::new(4, -60, 4),
                ),
                (
                    "aztec 3x3",
                    "give Alpha minecraft:painting[painting/variant=aztec] 1",
                    BlockPos::new(13, -59, 4),
                ),
            ] {
                lab.cmd(give).await?;
                lab.cmd(&format!("tp Alpha {}.5 -60 {}.5 0 0", at.x + 2, at.z + 2))
                    .await?;
                lab.steps("stand", 2).await?;
                let from = lab.s.records().len();
                use_on(lab, label, at, SOUTH).await?;
                lab.steps("tick", 3).await?;
                lab.section(label, from, Style::QUIET, &line);
                lab.require_lines(from, label, |l| {
                    l.starts_with("add_entity") && l.contains("painting")
                })?;
            }
            Ok(())
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn name_tag() {
    differential("statics_name_tag", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&["fill 8 -61 8 14 -61 8 minecraft:stone"]).await?;
            // A cow that stays put, and a stand beside it.
            let cow = lab
                .summon(
                    "cow",
                    "cow",
                    [10.5, -60.0, 8.5],
                    "{NoAI:1b,Silent:1b,Tags:[\"c\"]}",
                )
                .await?;
            let stand = lab
                .summon(
                    "stand2",
                    "armor_stand",
                    [12.5, -60.0, 8.5],
                    "{Tags:[\"s2\"],Rotation:[0f,0f]}",
                )
                .await?;
            lab.steps("settle", 2).await?;

            // Survival: the tag is consumed and the entity gets the name.
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:name_tag[custom_name='Bob'] 2")
                .await?;
            let from = lab.s.records().len();
            interact_at(lab, "name the cow", &cow, [0.0, 0.5, 0.0]).await?;
            interact_at(lab, "name the stand", &stand, [0.0, 1.0, 0.0]).await?;
            lab.steps("window", 2).await?;
            lab.window("name tags in survival", from, Style::QUIET, &line);
            let named = lab
                .cmd("data get entity @e[type=cow,tag=c,limit=1] CustomName")
                .await?;
            anyhow::ensure!(named.contains("Bob"), "the cow was not named: {named}");
            let named = lab
                .cmd("data get entity @e[type=armor_stand,tag=s2,limit=1] CustomName")
                .await?;
            anyhow::ensure!(named.contains("Bob"), "the stand was not named: {named}");

            // An empty name is still a name (Paper applies it); the data changes.
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:name_tag[custom_name=''] 2")
                .await?;
            let from = lab.s.records().len();
            interact_at(lab, "empty name on the cow", &cow, [0.0, 0.5, 0.0]).await?;
            lab.steps("window", 2).await?;
            lab.window("empty name tag", from, Style::QUIET, &line);
            let emptied = lab
                .cmd("data get entity @e[type=cow,tag=c,limit=1] CustomName")
                .await?;
            anyhow::ensure!(
                !emptied.contains("Bob"),
                "the empty name tag did not replace the cow's name: {emptied}"
            );

            // Creative keeps the tag.
            lab.cmd("gamemode creative Alpha").await?;
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:name_tag[custom_name='Kim'] 2")
                .await?;
            let from = lab.s.records().len();
            interact_at(lab, "rename the cow", &cow, [0.0, 0.5, 0.0]).await?;
            lab.steps("window", 2).await?;
            lab.window("name tag in creative", from, Style::QUIET, &line);
            let renamed = lab
                .cmd("data get entity @e[type=cow,tag=c,limit=1] CustomName")
                .await?;
            anyhow::ensure!(
                renamed.contains("Kim"),
                "the creative name tag did not rename the cow: {renamed}"
            );
            Ok(())
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn armor_stand() {
    differential("statics_armor_stand", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&[
                "fill 8 -61 8 14 -61 8 minecraft:stone",
                "give Alpha minecraft:armor_stand 1",
            ])
            .await?;
            lab.steps("settle", 3).await?;
            let from = lab.s.records().len();
            use_on(lab, "place a stand", BlockPos::new(10, -61, 8), UP).await?;
            lab.steps("tick", 3).await?;
            lab.window("stand placement", from, Style::QUIET, &line);

            // A summoned stand with arms: equip by click height, take back, hit, hit.
            lab.cmd("give Alpha minecraft:iron_helmet 1").await?;
            let stand = lab
                .summon(
                    "stand",
                    "armor_stand",
                    [12.5, -60.0, 8.5],
                    "{Tags:[\"s\"],ShowArms:1b,Rotation:[0f,0f]}",
                )
                .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:iron_helmet")
                .await?;
            interact_at(lab, "put a helmet", &stand, [0.0, 1.7, 0.0]).await?;
            lab.steps("flush", 5).await?;
            let equipped = lab
                .cmd("data get entity @e[type=armor_stand,tag=s,limit=1] equipment.head")
                .await?;
            anyhow::ensure!(
                equipped.contains("iron_helmet"),
                "the helmet was not equipped: {equipped}"
            );
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:air")
                .await?;
            interact_at(lab, "take it back", &stand, [0.0, 1.7, 0.0]).await?;
            lab.steps("flush", 5).await?;
            let taken = lab
                .cmd("data get entity @e[type=armor_stand,tag=s,limit=1] equipment.head")
                .await?;
            anyhow::ensure!(
                !taken.contains("iron_helmet"),
                "the helmet was not taken back: {taken}"
            );
            // A sword in the hand: its attribute modifier changes the stand's attributes.
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:diamond_sword")
                .await?;
            interact_at(lab, "put a sword", &stand, [0.0, 1.1, 0.0]).await?;
            lab.steps("flush", 5).await?;
            let armed = lab
                .cmd("data get entity @e[type=armor_stand,tag=s,limit=1] equipment.mainhand")
                .await?;
            anyhow::ensure!(
                armed.contains("diamond_sword"),
                "the sword was not equipped: {armed}"
            );
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:air")
                .await?;
            interact_at(lab, "take the sword back", &stand, [0.0, 1.1, 0.0]).await?;
            lab.steps("flush", 5).await?;
            let disarmed = lab
                .cmd("data get entity @e[type=armor_stand,tag=s,limit=1] equipment.mainhand")
                .await?;
            anyhow::ensure!(
                !disarmed.contains("diamond_sword"),
                "the sword was not taken back: {disarmed}"
            );
            // An empty hand for the hits below (a sword's would sweep).
            lab.cmd("item replace entity Alpha weapon.mainhand with minecraft:air")
                .await?;
            // An operator's data merge changes the pose; viewers get the new value.
            lab.cmd(
                "data merge entity @e[type=armor_stand,tag=s,limit=1] {Pose:{Head:[10f,20f,30f]}}",
            )
            .await?;
            lab.steps("pose", 2).await?;
            hit(lab, "first hit wobbles", &stand).await?;
            lab.steps("window", 2).await?;
            hit(lab, "second hit breaks", &stand).await?;
            lab.steps("drops", 3).await?;
            lab.window("stand equip and break", from, Style::QUIET, &line);
            Ok(())
        })
    });
}

/// What stands before each piston: the tag, the entity, its x and its data.
const PUSHED: [(&str, &str, f64, &str); 5] = [
    ("stand", "armor_stand", 3.5, ""),
    ("floating", "armor_stand", 3.5, ",NoGravity:1b"),
    ("crystal", "end_crystal", 4.2, ",ShowBottom:0b"),
    ("marker", "armor_stand", 3.5, ",Marker:1b"),
    (
        "cloud",
        "area_effect_cloud",
        3.5,
        ",Duration:100000,Radius:0.5f",
    ),
];

/// A pairing of the pushed entities keeps its position; every other line is left out.
fn paired(l: &str) -> Option<String> {
    (l.starts_with("add_entity ") && !l.contains("player")).then(|| l.to_owned())
}

async fn piston_statics_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    preamble(lab).await?;
    lab.cmd("gamemode creative Alpha").await?;
    let lanes = || (0..).step_by(4).zip(PUSHED);
    for (z, (tag, kind, x, extra)) in lanes() {
        lab.cmd(&format!("setblock 2 -60 {z} minecraft:piston[facing=east]"))
            .await?;
        lab.summon(
            tag,
            kind,
            [x, -60.0, f64::from(z) + 0.5],
            &format!("{{Tags:[\"{tag}\"]{extra}}}"),
        )
        .await?;
    }
    lab.steps("settle", 3).await?;
    for (z, _) in lanes() {
        lab.cmd(&format!("setblock 1 -60 {z} minecraft:redstone_block"))
            .await?;
    }
    lab.steps("push", 8).await?;
    for (tag, ..) in PUSHED {
        let at = lab
            .cmd(&format!("data get entity @e[tag={tag},limit=1] Pos"))
            .await?;
        lab.out.push(format!("{tag}: {at}"));
    }
    // Alpha leaves and comes back: the pairing says where each entity is now.
    lab.cmd("tp Alpha 1000.5 -60 6.5").await?;
    lab.steps("away", 20).await?;
    let from = lab.s.records().len();
    // Recorded: the pairings may arrive while the command settles.
    lab.s
        .command_step("tp back", "tp Alpha 10.5 -60 6.5 0 0")
        .await?;
    lab.steps("back", 20).await?;
    lab.window("the pairings after the push", from, Style::QUIET, &paired);
    lab.require_lines(from, "an entity paired again", |l| {
        l.starts_with("add_entity ")
    })?;
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn piston_statics() {
    differential("statics_piston", |lab| Box::pin(piston_statics_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper 26.4 beside an in-process Plank"]
fn piston_statics_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut tick_setup = setup();
    tick_setup.version = plank_data::GameVersion::V26_4;
    differential_with(&tick_setup, "statics_piston_26_4", |lab| {
        Box::pin(piston_statics_body(lab))
    });
}
