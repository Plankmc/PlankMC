//! Items used by hand against a throwaway Paper, under both versions.
//!
//! The scenarios share the lab of [`crate::differential_mobs`]: each one is a script run on
//! Paper and, beside it, on an in-process Plank, producing the same kind of text (what Alpha
//! received, normalised), and the texts must be equal. Every use goes through the packets a
//! client sends for a right click; nothing is summoned in the item's place.
//!
//! * `boats_by_hand`: boats and rafts on the ground, on water, at the edge of reach and
//!   where there is no room.
//! * `items_by_hand`: every minecart on a rail and a slope, buckets filled and emptied, fish
//!   buckets, and the block uses of a few tools.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_hand_use::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::future::Future;
use std::pin::Pin;

use anyhow::Result;
use plank_protocol::packets::play::InteractionHand;
use plank_testkit::comparison_rules::without_random_pitch;
use plank_testkit::interaction::face_centre;
use plank_types::BlockPos;

use crate::differential_mobs::{
    ALPHA, Lab, Style, differential, differential_with, setup, without_data_entry, without_pickup,
};

/// `Direction` ids of the wire.
const UP: u8 = 1;
const NORTH: u8 = 2;

/// The floor block a click on the ground hits (Alpha at 10.5 -60 6.5, looking south and 35
/// degrees down).
const GROUND: BlockPos = BlockPos::new(10, -61, 8);

/// A line of the trace. A sound loses only a drawn pitch (the shared rule); where sounds play
/// and where boats, carts and mobs appear is compared. Motion is left out.
fn line(l: &str) -> Option<String> {
    let l = without_pickup(l)?;
    if l.starts_with("motion ") || l.starts_with("sync ") || l.starts_with("move ") {
        return None;
    }
    Some(without_random_pitch(&l).to_owned())
}

/// The mobs a bucket pours out, whose yaw is drawn (`EntityType.create`).
const BUCKET_MOBS: [&str; 3] = ["cod", "axolotl", "tadpole"];

/// The pouring block's acknowledgement.
const ACK: &str = "  other minecraft:block_changed_ack";

/// Puts Alpha's `attribute` line before the block acknowledgement where the two stand
/// exchanged, so that the pair compares without its order. The order is one of wall time: the
/// acknowledgement goes out with the connection's next tick after the click, the attributes
/// (the damaged tool's modifiers applied again) with the player's next tracker pass, and
/// which of the two comes first depends on where in a frozen server's tick the click
/// arrives.
fn without_ack_order(lines: &mut [String], attribute: &str) {
    let attribute = format!("  {attribute}");
    for i in 1..lines.len() {
        if lines[i - 1] == ACK && lines[i] == attribute {
            lines.swap(i - 1, i);
        }
    }
}

/// The tools whose use sends both, and the attribute line each sends.
const TOOL_ATTRIBUTES: [(&str, &str); 3] = [
    (
        "iron_axe",
        "attributes @Alpha [attack_speed=4 [minecraft:base_attack_speed:-3.0999999046325684:0]]",
    ),
    (
        "iron_hoe",
        "attributes @Alpha [attack_speed=4 [minecraft:base_attack_speed:-1:0]]",
    ),
    (
        "iron_shovel",
        "attributes @Alpha [attack_speed=4 [minecraft:base_attack_speed:-3:0]]",
    ),
];

#[test]
fn only_the_tool_attribute_and_the_acknowledgement_compare_without_order() {
    let attribute = TOOL_ATTRIBUTES[0].1;
    let line = format!("  {attribute}");
    let other = "  block_update (1, 2, 3) air".to_owned();
    let mut lines = vec![other.clone(), ACK.to_owned(), line.clone()];
    without_ack_order(&mut lines, attribute);
    assert_eq!(lines, [other.clone(), line.clone(), ACK.to_owned()]);
    // Another line between the two, or another attribute, keeps its place.
    let kept = vec![ACK.to_owned(), other.clone(), line];
    let mut lines = kept.clone();
    without_ack_order(&mut lines, attribute);
    assert_eq!(lines, kept);
    let mut lines = vec![ACK.to_owned(), format!("  {}", TOOL_ATTRIBUTES[1].1)];
    without_ack_order(&mut lines, attribute);
    assert_eq!(lines[0], ACK);
}

/// [`line`] for a fish poured from its bucket: its AI draws its first swim at once, so the
/// splash it makes has a drawn volume, and `finalizeSpawn` draws its left hand (entry 15,
/// the mob flags).
fn fish_line(l: &str) -> Option<String> {
    if l.starts_with("sound entity.generic.splash ambient ") {
        return None;
    }
    if l.starts_with("entity_data ") {
        return line(&without_data_entry(l, "15"));
    }
    if l.starts_with("add_entity ")
        && l.split(' ')
            .nth(2)
            .is_some_and(|kind| BUCKET_MOBS.contains(&kind))
    {
        return line(l).map(|l| crate::differential_spawning::drawn_yaw(&l, false));
    }
    line(l)
}

/// Puts `item` in the held slot.
async fn hold(lab: &mut Lab<'_>, item: &str) -> Result<()> {
    lab.cmd(&format!(
        "item replace entity Alpha hotbar.0 with minecraft:{item}"
    ))
    .await?;
    lab.steps("hold", 2).await
}

async fn use_on(lab: &mut Lab<'_>, label: &str, pos: BlockPos, face: u8) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
        .await?;
    lab.s.end(label, &marks).await?;
    lab.steps(label, 3).await
}

async fn use_air(lab: &mut Lab<'_>, label: &str, pitch: f32) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .use_item(InteractionHand::MainHand, 0.0, pitch)
        .await?;
    lab.s.end(label, &marks).await?;
    lab.steps(label, 3).await
}

/// A right click on a block: the click on it, then the use of the item, each in a record of
/// its own so that the second answer cannot fall on either side of the first one's end.
async fn click(lab: &mut Lab<'_>, label: &str, pos: BlockPos, face: u8, pitch: f32) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .use_item_on(InteractionHand::MainHand, pos, face, face_centre(face))
        .await?;
    lab.s.end(label, &marks).await?;
    use_air(lab, label, pitch).await
}

/// Adds the answer of a command to the compared lines.
async fn answer(lab: &mut Lab<'_>, command: &str) -> Result<()> {
    let answer = lab.cmd(command).await?;
    lab.out.push(format!("{command}: {answer}"));
    Ok(())
}

/// Ends a part: compares its packets and removes what it put down.
async fn part(lab: &mut Lab<'_>, title: &str, from: usize) -> Result<usize> {
    part_with(lab, title, from, &line).await
}

async fn part_with(
    lab: &mut Lab<'_>,
    title: &str,
    from: usize,
    map: &dyn Fn(&str) -> Option<String>,
) -> Result<usize> {
    lab.section(title, from, Style::QUIET, map);
    lab.cmd("kill @e[type=!minecraft:player]").await?;
    lab.steps("clear", 25).await?;
    Ok(lab.s.records().len())
}

async fn preamble(lab: &mut Lab<'_>) -> Result<usize> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "clear Alpha",
        "tp Alpha 10.5 -60 6.5 0 0",
        "time set 18000",
        "difficulty peaceful",
        "gamerule spawn_mobs false",
        "scoreboard objectives add boats minecraft.used:minecraft.oak_boat",
        "scoreboard objectives add carts minecraft.used:minecraft.minecart",
        "scoreboard objectives add buckets minecraft.used:minecraft.water_bucket",
    ])
    .await?;
    lab.steps("settle", 10).await?;
    Ok(lab.s.records().len())
}

async fn boats(lab: &mut Lab<'_>) -> Result<()> {
    let from = preamble(lab).await?;
    hold(lab, "oak_boat 3").await?;
    click(lab, "on the ground", GROUND, UP, 35.0).await?;
    answer(lab, "data get entity @e[type=oak_boat,limit=1] Rotation").await?;
    click(lab, "onto that boat", GROUND, UP, 35.0).await?;
    answer(lab, "scoreboard players get Alpha boats").await?;
    let from = part(lab, "on the ground", from).await?;

    hold(lab, "oak_boat").await?;
    use_air(lab, "at the feet", 90.0).await?;
    use_air(lab, "past the reach", 20.8).await?;
    use_air(lab, "at the reach", 21.4).await?;
    let from = part(lab, "feet and reach", from).await?;

    lab.cmd("gamemode creative Alpha").await?;
    hold(lab, "oak_boat").await?;
    click(lab, "in creative", GROUND, UP, 35.0).await?;
    answer(lab, "clear Alpha minecraft:oak_boat 0").await?;
    lab.cmd("gamemode survival Alpha").await?;
    let from = part(lab, "creative", from).await?;

    hold(lab, "oak_chest_boat").await?;
    click(lab, "a chest boat", GROUND, UP, 35.0).await?;
    let from = part(lab, "chest boat", from).await?;
    hold(lab, "bamboo_raft").await?;
    click(lab, "a raft", GROUND, UP, 35.0).await?;
    let from = part(lab, "raft", from).await?;

    // Labelled, so that its packets do not depend on the entity ids.
    lab.summon("cow", "cow", [10.5, -60.0, 8.8], "{NoAI:1b,Silent:1b}")
        .await?;
    hold(lab, "oak_boat").await?;
    click(lab, "into a cow", GROUND, UP, 35.0).await?;
    part(lab, "no room", from).await?;

    lab.cmd("fill 8 -61 8 13 -61 12 minecraft:water").await?;
    // The splashes of the water's arrival are not the boat's.
    lab.steps("water", 40).await?;
    let from = lab.s.records().len();
    hold(lab, "oak_boat").await?;
    use_air(lab, "on water", 35.0).await?;
    answer(lab, "scoreboard players get Alpha boats").await?;
    part(lab, "on water", from).await?;
    Ok(())
}

const CARTS: [&str; 7] = [
    "minecart",
    "chest_minecart",
    "furnace_minecart",
    "hopper_minecart",
    "tnt_minecart",
    "command_block_minecart",
    "spawner_minecart",
];

async fn items(lab: &mut Lab<'_>) -> Result<()> {
    let mut from = preamble(lab).await?;
    let rail = BlockPos::new(10, -60, 8);
    lab.cmd("setblock 10 -60 8 minecraft:rail[shape=east_west]")
        .await?;
    for cart in CARTS {
        hold(lab, cart).await?;
        use_on(lab, cart, rail, UP).await?;
        from = part(lab, cart, from).await?;
    }
    answer(lab, "scoreboard players get Alpha carts").await?;
    lab.cmd("setblock 10 -60 9 minecraft:stone").await?;
    lab.cmd("setblock 10 -60 8 minecraft:rail[shape=ascending_south]")
        .await?;
    hold(lab, "minecart").await?;
    use_on(lab, "on a slope", rail, UP).await?;
    answer(lab, "data get entity @e[type=minecart,limit=1] Pos").await?;
    from = part(lab, "slope", from).await?;
    lab.cmd("fill 10 -60 8 10 -60 9 minecraft:air").await?;

    // A hole in the floor: the ray ends on its far side.
    lab.cmd("setblock 10 -61 8 minecraft:air").await?;
    let wall = BlockPos::new(10, -61, 9);
    for bucket in [
        "water_bucket",
        "lava_bucket",
        "cod_bucket",
        "axolotl_bucket",
        "tadpole_bucket",
    ] {
        hold(lab, bucket).await?;
        click(lab, "pour", wall, NORTH, 35.0).await?;
        lab.cmd("kill @e[type=!minecraft:player]").await?;
        // A killed fish still flops while it dies.
        lab.steps("gone", 25).await?;
        hold(lab, "bucket").await?;
        use_air(lab, "take back", 35.0).await?;
        lab.cmd("setblock 10 -61 8 minecraft:air").await?;
        from = part_with(lab, bucket, from, &fish_line).await?;
    }
    answer(lab, "scoreboard players get Alpha buckets").await?;
    hold(lab, "powder_snow_bucket").await?;
    use_on(lab, "powder snow", wall, NORTH).await?;
    hold(lab, "bucket").await?;
    use_air(lab, "take the snow", 35.0).await?;
    from = part(lab, "powder snow", from).await?;
    hold(lab, "water_bucket").await?;
    click(lab, "water again", wall, NORTH, 35.0).await?;
    hold(lab, "glass_bottle").await?;
    use_air(lab, "a bottle", 35.0).await?;
    hold(lab, "lily_pad").await?;
    use_air(lab, "a lily pad", 35.0).await?;
    from = part(lab, "bottle and lily pad", from).await?;
    lab.cmd("fill 10 -61 8 10 -60 8 minecraft:air").await?;
    lab.cmd("setblock 10 -61 8 minecraft:grass_block").await?;

    for (item, block) in [
        ("flint_and_steel", "air"),
        ("fire_charge", "air"),
        ("honeycomb", "copper_block"),
        ("iron_axe", "oak_log"),
        ("bone_meal", "farmland"),
        ("iron_hoe", "dirt"),
        ("iron_shovel", "dirt"),
    ] {
        let above = BlockPos::new(10, -60, 8);
        let target = if block == "air" {
            GROUND
        } else {
            lab.cmd(&format!("setblock 10 -60 8 minecraft:{block}"))
                .await?;
            above
        };
        hold(lab, item).await?;
        use_on(lab, item, target, UP).await?;
        lab.cmd("setblock 10 -60 8 minecraft:air").await?;
        let start = lab.out.len();
        from = part(lab, item, from).await?;
        if let Some((_, attribute)) = TOOL_ATTRIBUTES.iter().find(|(tool, _)| *tool == item) {
            without_ack_order(&mut lab.out[start..], attribute);
        }
    }
    Ok(())
}

type Script = for<'l, 'a> fn(&'l mut Lab<'a>) -> Pin<Box<dyn Future<Output = Result<()>> + 'l>>;

fn on_26_4(test: &str, script: Script) {
    plank_testkit::harness::ensure_paper_26_4().expect("Paper 26.4 reference server");
    let mut newer = setup();
    newer.version = plank_data::GameVersion::V26_4;
    differential_with(&newer, test, script);
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn boats_by_hand() {
    differential("hand_boats", |lab| Box::pin(boats(lab)));
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn boats_by_hand_26_4() {
    on_26_4("hand_boats_26_4", |lab| Box::pin(boats(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn items_by_hand() {
    differential("hand_items", |lab| Box::pin(items(lab)));
}

#[test]
#[ignore = "Docker: Paper 26.4 beside an in-process Plank in 26.4 mode"]
fn items_by_hand_26_4() {
    on_26_4("hand_items_26_4", |lab| Box::pin(items(lab)));
}
