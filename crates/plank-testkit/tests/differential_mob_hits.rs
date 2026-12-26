//! v1.0 mob hits: area damage that asks every living entity, against a throwaway Paper 26.3.
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal as sets. Anything a random decides
//! (drop counts and positions, orb values, an anvil's chip, sound pitches) is masked.
//!
//! * [`firework_mob_hits`]: a rocket exploding twice at a cow's feet: the cow, a zombie two
//!   blocks off and Alpha three blocks off are hurt twice; the cow dies on the second.
//! * [`anvil_mob_hits`]: anvils from 6, 7, 10 and 11 blocks on a cow (which dies), a
//!   helmeted zombie (which dies on the second), an armor stand (which refuses the
//!   falling-block damage) and an item entity in the cow's box (untouched), then a
//!   stalactite column whose tip (per-distance 6) kills a second cow.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_mob_hits::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines, clippy::cast_possible_truncation)]

use anyhow::Result;
use plank_protocol::packets::play::{ClientTickEnd, MovePlayerPos};
use plank_types::ChunkPos;

use crate::differential_mobs::{ALPHA, Lab, Style, differential, without_pickup};
use plank_testkit::comparison_rules::sound_shape;

async fn preamble(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 10.5 -60 6.5 0 0",
        "time set 18000",
        "difficulty normal",
        "gamerule spawn_mobs false",
        "fill 8 -61 4 26 -61 10 minecraft:stone",
    ])
    .await?;
    // Players heal in wall time while the game is frozen, which would add heal lines.
    lab.s
        .rule_off("minecraft:overworld", "natural_health_regeneration")
        .await
}

/// A line of the trace: sounds lose their drawn pitch, spawns their drawn position, item
/// stacks their drawn count, orbs vanish, an anvil's chipped and damaged stages read as the
/// anvil (the chip draw is unseeded on both servers) and movement is dropped.
fn line(l: &str) -> Option<String> {
    let l = &without_pickup(l)?;
    if l.contains("experience_orb") {
        return None;
    }
    if l.starts_with("add_entity") && l.contains(" item ") {
        let head = l.split(" at (").next().unwrap_or(l);
        return Some(head.to_owned());
    }
    // An item stack's count is drawn: `[8=3 beef]` and an orb's `[8=3]` both go.
    if l.starts_with("entity_data")
        && let Some(at) = l.find("[8=")
        && l[at + 3..]
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit())
    {
        return None;
    }
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("motion ") || l.starts_with("sync ") || l.starts_with("move ") {
        return None;
    }
    let l = l
        .replace("minecraft:chipped_anvil", "minecraft:anvil")
        .replace("minecraft:damaged_anvil", "minecraft:anvil")
        .replace("chipped_anvil", "anvil")
        .replace("damaged_anvil", "anvil");
    Some(l)
}

/// One explosion of a rocket with one small ball at `at`, summoned with no motion and no
/// fuse: it explodes on its first tick where it stands.
fn rocket_nbt() -> &'static str {
    "{Motion:[0.0d,0.0d,0.0d],LifeTime:0,FireworksItem:{id:\"minecraft:firework_rocket\",count:1,components:{\"minecraft:fireworks\":{flight_duration:1,explosions:[{shape:\"small_ball\",colors:[I;16711680]}]}}}}"
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn firework_mob_hits() {
    differential("mob_hits_firework", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.summon("cow", "cow", [13.5, -60.0, 6.5], "{NoAI:1b}")
                .await?;
            lab.summon("zombie", "zombie", [15.5, -60.0, 6.5], "{NoAI:1b}")
                .await?;
            lab.steps("settle", 2).await?;
            let from = lab.s.records().len();
            for round in [1, 2] {
                lab.summon(
                    &format!("rocket{round}"),
                    "firework_rocket",
                    [13.5, -60.0, 6.5],
                    rocket_nbt(),
                )
                .await?;
                lab.steps("explode", 3).await?;
            }
            // The cow's death removal and drops settle.
            lab.steps("death settles", 25).await?;
            // Labels follow the summon order: the cow is E1, the zombie E2.
            lab.require_lines(from, "the cow is hurt", |l| {
                l.contains("damage_event E1 minecraft:fireworks")
                    || l.contains("damage_event E1 fireworks")
            })?;
            lab.require_lines(from, "the zombie is hurt", |l| {
                l.contains("damage_event E2 minecraft:fireworks")
                    || l.contains("damage_event E2 fireworks")
            })?;
            lab.require_lines(from, "Alpha is hurt", |l| {
                l.contains("damage_event") && l.contains(ALPHA)
            })?;
            lab.window("firework explosions", from, Style::QUIET, &line);
            Ok(())
        })
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn anvil_mob_hits() {
    differential("mob_hits_anvil", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.summon("cow", "cow", [13.5, -60.0, 6.5], "{NoAI:1b}")
                .await?;
            lab.summon(
                "stone",
                "item",
                [13.5, -60.0, 6.5],
                "{Item:{id:\"minecraft:stone\",count:1},PickupDelay:32767}",
            )
            .await?;
            lab.summon(
                "zombie",
                "zombie",
                [16.5, -60.0, 6.5],
                "{NoAI:1b,equipment:{head:{id:\"minecraft:iron_helmet\",count:1}}}",
            )
            .await?;
            lab.summon("stand", "armor_stand", [19.5, -60.0, 6.5], "{}")
                .await?;
            lab.summon("cow2", "cow", [22.5, -60.0, 6.5], "{NoAI:1b}")
                .await?;
            lab.steps("settle", 3).await?;
            let helmet = lab
                .cmd("data get entity @e[type=zombie,limit=1] equipment")
                .await?;
            anyhow::ensure!(
                helmet.contains("minecraft:iron_helmet"),
                "the zombie has no helmet: {helmet}"
            );
            let from = lab.s.records().len();
            // A 6-block drop on the cow: counted 5, damage 10, the cow dies; the item in
            // the same box is not a living entity and stays.
            lab.cmd("setblock 13 -54 6 minecraft:anvil").await?;
            lab.steps("anvil on the cow", 40).await?;
            // Two drops on the helmeted zombie, 7 then 12 blocks: it survives the first
            // (counted 6, damage 12, less for the helmet and the armor) and dies on the second.
            lab.cmd("setblock 16 -53 6 minecraft:anvil").await?;
            lab.steps("first anvil on the zombie", 40).await?;
            lab.cmd("setblock 16 -48 6 minecraft:anvil").await?;
            lab.steps("second anvil on the zombie", 40).await?;
            // An 11-block drop on the armor stand: the fall damage type cannot break it.
            lab.cmd("setblock 19 -49 6 minecraft:anvil").await?;
            lab.steps("anvil on the stand", 40).await?;
            // A stalactite column over the second cow (frustum, middle, tip under a stone
            // cap): pulling the cap spawns the column's fall, the tip hurting at 6.0 per
            // counted block; the cow dies.
            lab.cmds(&[
                "setblock 22 -52 6 minecraft:stone",
                "setblock 22 -53 6 minecraft:pointed_dripstone[vertical_direction=down,thickness=frustum]",
                "setblock 22 -54 6 minecraft:pointed_dripstone[vertical_direction=down,thickness=middle]",
                "setblock 22 -55 6 minecraft:pointed_dripstone[vertical_direction=down,thickness=tip]",
            ])
            .await?;
            lab.steps("column hangs", 3).await?;
            lab.cmd("setblock 22 -52 6 minecraft:air").await?;
            lab.steps("stalactite falls", 40).await?;
            // Labels follow the summon order: the cow is E1, the zombie E3, the second
            // cow E5 (the item and the stand between them are E2 and E4).
            lab.require_lines(from, "the cow is hurt by the anvil", |l| {
                l.contains("damage_event E1 falling_anvil")
            })?;
            lab.require_lines(from, "the zombie is hurt by the anvil", |l| {
                l.contains("damage_event E3 falling_anvil")
            })?;
            lab.require_lines(from, "the second cow is hurt by the stalactite", |l| {
                l.contains("damage_event E5 falling_stalactite")
            })?;
            lab.window("falling damage", from, Style::QUIET, &line);
            Ok(())
        })
    });
}

/// A mace smash's area push reaches a mob bystander: Alpha falls onto the victim with a
/// mace; the cow two blocks south is thrown back (its saved motion shows it), as a player
/// bystander would be.
///
/// The victim is a chicken jockey's chicken, whose experience is fixed
/// (`Chicken.getBaseExperienceReward`: 10, orbs of 7 and 3, which never merge). An adult
/// cow's is drawn from its own random on every start (`Animal.getBaseExperienceReward`:
/// `1 + random.nextInt(3)`), and 2 makes two orbs of 1 (`ExperienceOrb.getExperienceValue`)
/// where 1 and 3 make one. The orbs are left out of the trace but take an entity label, so
/// the item drops after them were numbered one higher whenever only one server drew 2.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mace_mob_push() {
    differential("mace_mob_push", |lab| {
        Box::pin(async move {
            lab.s.set_movement_quiet(true);
            preamble(lab).await?;
            lab.cmds(&["give Alpha minecraft:mace 1", "tp Alpha 13.5 -54 6.5 0 0"])
                .await?;
            let victim = lab
                .summon(
                    "victim",
                    "chicken",
                    [13.5, -60.0, 6.5],
                    "{NoAI:1b,PersistenceRequired:1b,Silent:1b,IsChickenJockey:1b}",
                )
                .await?;
            lab.summon(
                "bystander",
                "cow",
                [13.5, -60.0, 8.5],
                "{NoAI:1b,PersistenceRequired:1b,Silent:1b}",
            )
            .await?;
            lab.steps("settle", 3).await?;
            let from = lab.s.records().len();
            // Fall in one-block steps (never on the ground), then smash the victim.
            for y in [-55.0, -56.0, -57.0, -58.0] {
                let session = lab.s.session(ALPHA)?;
                session
                    .send(&MovePlayerPos {
                        x: 13.5,
                        y,
                        z: 6.5,
                        flags: 0,
                    })
                    .await?;
                session.send(&ClientTickEnd).await?;
                lab.s.run_ticks("fall", 1).await?;
            }
            lab.attack("smash the victim", &victim).await?;
            lab.steps("pushed", 2).await?;
            // The victim took the smash; the bystander's saved motion shows the push.
            lab.require_lines(from, "the victim is smashed", |l| {
                l.contains("damage_event") && l.contains(&victim) && l.contains("mace_smash")
            })?;
            lab.window("mace smash", from, Style::QUIET, &line);
            let saved = lab.s.saved_entity_list(&[ChunkPos::new(0, 0)]).await?;
            let mut pushed = false;
            for entity in &saved {
                if entity.string("id") != Some("minecraft:cow") {
                    continue;
                }
                let pos_z =
                    entity
                        .list("Pos")
                        .and_then(|pos| pos.get(2))
                        .and_then(|tag| match tag {
                            plank_nbt::Tag::Double(value) => Some(*value),
                            _ => None,
                        });
                let motion_z = entity
                    .list("Motion")
                    .and_then(|motion| motion.get(2))
                    .and_then(|tag| match tag {
                        plank_nbt::Tag::Double(value) => Some(*value),
                        _ => None,
                    });
                if pos_z.is_some_and(|z| z > 8.0)
                    && motion_z.is_some_and(|motion| motion.abs() > 0.3)
                {
                    pushed = true;
                }
            }
            lab.out.push(format!("bystander pushed: {pushed}"));
            Ok(())
        })
    });
}
