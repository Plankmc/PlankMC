//! M11d SD: player riding against a throwaway Paper 26.3 and across Paper and Plank player
//! data (M11d plan section 4.3).
//!
//! The riding scenarios share the lab of [`crate::differential_mobs`]: each one is a script
//! run on Paper and, beside it, on an in-process Plank, producing the same kind of text (what
//! Alpha received, normalised), and the texts must be equal. Anything a random decides is
//! masked.
//!
//! * [`mount_screen_two_viewers`]: two players hold a horse's screen open; one takes the armour
//!   out, leaves and shears the saddle off while the other's screen stays open, clicks and
//!   closes. The equipment, both inventories and the ground must agree.
//! * [`mount_pig`]: a saddled pig entered, boosted with a carrot on a stick, left by teleport.
//! * [`mount_horse_jump`]: a saddled horse entered, its jump bar charged and released.
//! * [`mount_throw_down`]: a snowball thrown from a horse passes the horse.
//! * [`mount_camel_dash`]: a saddled camel entered, its dash charged.
//! * [`mount_camel_grazing`]: a grazing camel entered.
//! * [`rootvehicle_round_trip`]: a player riding a pig logs out on Paper; Plank loads the same
//!   world, reattaches the pig and logs out; Paper reads Plank's save and reattaches again. No
//!   vehicle is duplicated in the world. The `RootVehicle` compound's `Attach` is the UUID of
//!   the directly ridden entity and no player is under `Passengers`.
//! * [`frozen_ridden_cart`], [`frozen_ridden_mobs`]: under `/tick freeze` a ridden cart rolls,
//!   and a ridden pig and a pig beside Alpha in a boat tick; the ones without a rider do not.
//! * [`steered_horse_stays`]: a horse its rider steers is not moved by the server: lifted by a
//!   vehicle move and left alone for ten game ticks, it stays in the air.
//! * [`dismount_places`]: Alpha and a zombie get off every kind of vehicle on flat ground, beside
//!   a wall and in a corner, and a strider over lava; both servers put them in the same place.
//!
//! ```text
//! cargo nextest run -p plank-testkit --features docker --test docker --profile docker \
//!     --run-ignored all -E 'test(/^differential_mounts::/)'
//! ```

#![cfg(feature = "docker")]
// Test code: panicking on failure and printing progress are the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]
// Linear scripts.
#![allow(clippy::too_many_lines)]

use std::collections::BTreeMap;

use anyhow::{Context, Result};
use plank_anvil::nbt_file::read_gzip_nbt;
use plank_anvil::player::RootVehicle;
use plank_nbt::Compound;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::packets::play::inventory::ClickType;
use plank_protocol::packets::play::{
    ClientTickEnd, ContainerClick, Interact, MovePlayerPos, PlayerInput, ServerboundContainerClose,
    UseItem, input_flags, move_flags, player_command_action,
};
use plank_protocol::types::{HashedStack, LpVec3, VarInt};
use plank_testkit::tick_cases::{
    Kind, RenderExtras, RenderOptions, TickScript, TickServer, render_with,
};
use plank_types::{ChunkPos, Vec3, offline_uuid};

use crate::differential_mobs::{
    ALPHA, BRAVO, Lab, Style, differential, differential_two_players, differential_with_players,
    mask, no_graze_floor, setup, without_pickup,
};
use plank_testkit::comparison_rules::{data_entries, data_line, sound_shape};

/// The entity type of each label, from the spawns both players saw.
type Kinds = BTreeMap<String, String>;

/// [`Kinds`] of everything recorded so far.
fn spawned_kinds(lab: &Lab<'_>) -> Kinds {
    let mut kinds = Kinds::new();
    for player in lab.s.players() {
        for index in 0..lab.s.records().len() {
            for line in lab.record_lines_of(&player.name, index, Style::QUIET) {
                let mut words = line.split(' ');
                if let (Some("add_entity"), Some(label), Some(kind)) =
                    (words.next(), words.next(), words.next())
                {
                    kinds.entry(label.to_owned()).or_insert(kind.to_owned());
                }
            }
        }
    }
    kinds
}

/// The synched index of an entity of type `kind` whose value the two servers do not share: the
/// boost time of a pig or strider, drawn when the boost starts, and the game time of a
/// camel's last pose change.
fn unshared_index(kind: &str) -> Option<&'static str> {
    match kind {
        "pig" | "strider" => Some("18"),
        "camel" | "camel_husk" => Some("20"),
        _ => None,
    }
}

/// A line of a riding trace: sounds lose their drawn pitch, spawns their drawn position, and
/// the synched values of [`unshared_index`] their value.
fn mount_line_raw(l: &str, kinds: &Kinds) -> Option<String> {
    let l = &without_pickup(l)?;
    if let Some(sound) = sound_shape(l) {
        return Some(sound);
    }
    if l.starts_with("add_entity ") {
        return Some(mask(l, " at (", ") data"));
    }
    if let Some((label, mut entries)) = data_entries(l) {
        let unshared = kinds.get(label).and_then(|kind| unshared_index(kind));
        for entry in &mut entries {
            if Some(entry.0) == unshared {
                entry.1 = "<v>";
            }
        }
        return Some(data_line(label, &entries));
    }
    Some(l.to_owned())
}

#[test]
fn a_riding_line_hides_only_the_unshared_values() {
    let kinds = Kinds::from([
        ("E1".to_owned(), "pig".to_owned()),
        ("E2".to_owned(), "camel".to_owned()),
        ("E3".to_owned(), "horse".to_owned()),
    ]);
    for (line, shown) in [
        (
            "entity_data E1 [16=true, 18=412]",
            "entity_data E1 [16=true, 18=<v>]",
        ),
        (
            "entity_data E2 [18=b2, 19=true, 20=7321]",
            "entity_data E2 [18=b2, 19=true, 20=<v>]",
        ),
        ("entity_data E3 [18=b2]", "entity_data E3 [18=b2]"),
    ] {
        assert_eq!(mount_line_raw(line, &kinds).as_deref(), Some(shown));
    }
}

/// Alpha's main-hand item use between ticks (the carrot on a stick's boost).
async fn use_item(lab: &mut Lab<'_>) -> Result<()> {
    throw(lab, 0.0, 0.0).await
}

/// Alpha's main-hand item use between ticks, looking along `yaw` and `pitch`.
async fn throw(lab: &mut Lab<'_>, yaw: f32, pitch: f32) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&UseItem {
            hand: InteractionHand::MainHand,
            sequence: VarInt(0),
            yaw,
            pitch,
        })
        .await?;
    lab.s.end("use item", &marks).await?;
    Ok(())
}

/// Puts the only `kind` back on `at`, just before it is mounted: a stroll in the settle ticks
/// moves it on one server only, and mounting sends the rider's exact position. The game is
/// frozen between steps, so it stays there.
async fn back_to(lab: &mut Lab<'_>, kind: &str, at: [f64; 3]) -> Result<()> {
    lab.cmd(&format!(
        "tp @e[type=minecraft:{kind},limit=1] {} {} {}",
        at[0], at[1], at[2]
    ))
    .await?;
    Ok(())
}

// =============================================================================================
// Pig
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_pig() {
    differential("mounts_pig", |lab| Box::pin(pig_body(lab)));
}

async fn pig_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let pig = lab
        .summon(
            "pig",
            "pig",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    back_to(lab, "pig", [2.5, -60.0, 0.5]).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &pig).await?;
    lab.steps("mounted", 2).await?;
    lab.cmd("give Alpha minecraft:carrot_on_a_stick 1").await?;
    use_item(lab).await?;
    lab.steps("boost", 2).await?;
    lab.input(input_flags::FORWARD).await?;
    lab.steps("forward", 10).await?;
    lab.input(0).await?;
    lab.cmd("tp Alpha 0.5 -60 5.5").await?;
    lab.steps("left", 5).await?;
    let kinds = spawned_kinds(lab);
    lab.window(
        "a pig entered, boosted and left",
        from,
        Style::QUIET,
        &|l| mount_line(l, &kinds),
    );
    Ok(())
}

/// Shears on a saddled pig take the saddle off (the generic equipment path, ahead of the
/// mount): the unequip sound, the cleared equipment and the dropped saddle.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn saddle_shear() {
    differential("mounts_saddle_shear", |lab| {
        Box::pin(saddle_shear_body(lab))
    });
}

async fn saddle_shear_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let pig = lab
        .summon(
            "pig",
            "pig",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.cmd("give Alpha minecraft:shears 1").await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("shear saddle", &pig).await?;
    lab.steps("after shear", 5).await?;
    lab.window(
        "a pig's saddle sheared off",
        from,
        Style::QUIET,
        &saddle_shear_line,
    );
    Ok(())
}

/// Bravo uses the main hand on `target`, recorded as an action.
async fn bravo_interact(lab: &mut Lab<'_>, label: &str, target: &str, sneak: bool) -> Result<()> {
    let id = lab.entity_id(target)?;
    let marks = lab.s.begin();
    lab.s
        .session(BRAVO)?
        .send(&Interact {
            entity_id: VarInt(id),
            hand: InteractionHand::MainHand,
            location: LpVec3(Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: sneak,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

/// `name` clicks slot `slot` of the first container window. The state id is stale on purpose:
/// both servers then answer with the whole menu.
async fn click_mount_slot(
    lab: &mut Lab<'_>,
    name: &str,
    label: &str,
    slot: i16,
    input: ClickType,
) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(name)?
        .send(&ContainerClick {
            container_id: VarInt(1),
            state_id: VarInt(0),
            slot,
            button: 0,
            input,
            changed_slots: Vec::new(),
            carried: HashedStack::EMPTY,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

async fn close_mount_screen(lab: &mut Lab<'_>, name: &str, label: &str) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(name)?
        .send(&ServerboundContainerClose {
            container_id: VarInt(1),
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

/// The lines of a mount screen: its slots, the carried stack and its closing.
fn mount_menu_line(l: &str) -> Option<String> {
    ["content w1", "slot w1", "close w1", "cursor "]
        .iter()
        .any(|start| l.starts_with(start))
        .then(|| l.to_owned())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_screen_two_viewers() {
    differential_two_players("mounts_screen_two_viewers", |lab| {
        Box::pin(screen_two_viewers_body(lab))
    });
}

async fn screen_two_viewers_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "gamemode survival Bravo",
        "tp Alpha 0.5 -60 0.5 0 0",
        "tp Bravo 2.5 -60 2.5 180 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let horse = lab
        .summon(
            "horse",
            "horse",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Tame:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1},body:{id:\"minecraft:iron_horse_armor\",count:1}}}",
        )
        .await?;
    lab.cmd("give Bravo minecraft:shears 1").await?;
    lab.steps("settle", 2).await?;
    lab.interact_sneak("alpha opens", &horse).await?;
    bravo_interact(lab, "bravo opens", &horse, true).await?;
    lab.steps("both open", 2).await?;
    click_mount_slot(
        lab,
        BRAVO,
        "bravo takes the armour",
        1,
        ClickType::QuickMove,
    )
    .await?;
    lab.steps("armour taken", 2).await?;
    close_mount_screen(lab, BRAVO, "bravo closes").await?;
    // Bravo lets go of the sneak key and stands up before using the shears.
    lab.s
        .session(BRAVO)?
        .send(&PlayerInput { flags: 0 })
        .await?;
    lab.steps("bravo stands", 2).await?;
    bravo_interact(lab, "bravo shears", &horse, false).await?;
    lab.steps("saddle sheared", 3).await?;
    click_mount_slot(lab, ALPHA, "alpha clicks the saddle", 0, ClickType::Pickup).await?;
    click_mount_slot(lab, ALPHA, "alpha shift-clicks", 0, ClickType::QuickMove).await?;
    close_mount_screen(lab, ALPHA, "alpha closes").await?;
    lab.steps("closed", 3).await?;
    lab.out.push("## Alpha's screen".to_owned());
    for player in lab.s.players() {
        if player.name == ALPHA {
            let lines = render_with(
                &player.session.trace().packets,
                RenderOptions::default(),
                RenderExtras::MENUS,
            );
            lab.out
                .extend(lines.iter().filter_map(|l| mount_menu_line(l)));
        }
    }
    for command in [
        "data get entity @e[tag=m,limit=1] equipment",
        "clear Alpha minecraft:saddle 0",
        "clear Alpha minecraft:iron_horse_armor 0",
        "clear Bravo minecraft:saddle 0",
        "clear Bravo minecraft:iron_horse_armor 0",
        "execute if entity @e[type=item]",
    ] {
        let answer = lab.cmd(command).await?;
        lab.out.push(format!("{command} -> {answer}"));
    }
    Ok(())
}

/// A zombie rides a baby pig: the seat is the piglet's baby passenger point (0.5), not
/// the adult pig's, so the rider's `Pos` sits 0.2 below the piglet's feet (0.5 less the
/// zombie's own 0.7 vehicle point) on both servers.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn baby_pig_mount() {
    differential("mounts_baby_pig", |lab| Box::pin(baby_pig_body(lab)));
}

async fn baby_pig_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
        "fill 0 -61 -2 6 -61 4 minecraft:stone",
    ])
    .await?;
    lab.summon(
        "piglet",
        "pig",
        [2.5, -60.0, 0.5],
        "{Tags:[\"m\"],PersistenceRequired:1b,NoAI:1b,Silent:1b,Age:-24000}",
    )
    .await?;
    lab.summon(
        "zombie",
        "zombie",
        [2.5, -60.0, 0.5],
        "{Tags:[\"z\"],PersistenceRequired:1b,NoAI:1b,Silent:1b}",
    )
    .await?;
    lab.steps("settle", 3).await?;
    let from = lab.s.records().len();
    let answer = lab
        .cmd("ride @e[type=minecraft:zombie,limit=1] mount @e[type=minecraft:pig,limit=1]")
        .await?;
    anyhow::ensure!(
        !answer.contains("Only one") && !answer.to_ascii_lowercase().contains("fail"),
        "the mount was refused: {answer}"
    );
    lab.steps("mounted", 3).await?;
    let answer = lab
        .cmd("data get entity @e[type=minecraft:zombie,limit=1] Pos")
        .await?;
    anyhow::ensure!(
        answer.contains("-60.1999"),
        "the rider sits at the piglet point minus its vehicle point: {answer}"
    );
    lab.window("a zombie on a piglet", from, Style::QUIET, &|l| {
        Some(l.to_owned())
    });
    Ok(())
}

/// Only the shearing's own lines: the unequip sound, the dropped saddle and the cleared
/// equipment slot.
fn saddle_shear_line(l: &str) -> Option<String> {
    let l = &without_pickup(l)?;
    // None of these lines holds synched data.
    let kinds = Kinds::new();
    if l.starts_with("sound ") && l.contains("saddle.unequip") {
        return mount_line(l, &kinds);
    }
    if l.starts_with("add_entity ") && l.contains("saddle") {
        return mount_line(l, &kinds);
    }
    if l.starts_with("set_equipment") || l.starts_with("equipment") {
        return mount_line(l, &kinds);
    }
    None
}

// =============================================================================================
// Horse jump bar
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_horse_jump() {
    differential("mounts_horse_jump", |lab| Box::pin(horse_body(lab)));
}

async fn horse_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let mut horse_nbt = format!(
        "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,Tame:1b,Owner:{},Variant:257",
        crate::differential_mobs::uuid_ints(offline_uuid(ALPHA))
    );
    horse_nbt.push_str(",equipment:{saddle:{id:\"minecraft:saddle\",count:1}}");
    horse_nbt.push_str(",attributes:[{id:\"minecraft:jump_strength\",base:1.0}]");
    horse_nbt.push('}');
    // No grass below: a grazing draw of either server alone would resend the flags byte.
    no_graze_floor(lab, "horse", [2.5, -60.0, 0.5]).await?;
    let horse = lab
        .summon("horse", "horse", [2.5, -60.0, 0.5], &horse_nbt)
        .await?;
    lab.steps("settle", 2).await?;
    back_to(lab, "horse", [2.5, -60.0, 0.5]).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &horse).await?;
    lab.steps("mounted", 2).await?;
    lab.command_action(player_command_action::START_RIDING_JUMP, 100)
        .await?;
    lab.steps("charged", 2).await?;
    lab.command_action(player_command_action::STOP_RIDING_JUMP, 0)
        .await?;
    lab.steps("released", 5).await?;
    let kinds = spawned_kinds(lab);
    lab.window("a horse jump charged", from, Style::QUIET, &|l| {
        mount_line(l, &kinds)
    });
    Ok(())
}

// =============================================================================================
// A projectile of the rider
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_throw_down() {
    differential("mounts_throw_down", |lab| Box::pin(throw_down_body(lab)));
}

/// A snowball thrown straight down from a horse does not hit the horse; one thrown from the
/// ground at the same horse does.
async fn throw_down_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 -90 0",
        "time set 18000",
        "difficulty normal",
        "give Alpha minecraft:snowball 16",
    ])
    .await?;
    let horse_nbt = format!(
        "{{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,Tame:1b,Owner:{},Variant:257,\
         equipment:{{saddle:{{id:\"minecraft:saddle\",count:1}}}}}}",
        crate::differential_mobs::uuid_ints(offline_uuid(ALPHA))
    );
    no_graze_floor(lab, "horse", [2.5, -60.0, 0.5]).await?;
    let horse = lab
        .summon("horse", "horse", [2.5, -60.0, 0.5], &horse_nbt)
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    throw(lab, -90.0, 0.0).await?;
    lab.steps("thrown at the horse", 5).await?;
    // A hurt horse rears one time in three ([`horse_fall_line`]), and its ambient sound
    // comes when it likes: the rear bit and that sound are left out.
    let last_flags = std::cell::Cell::new(HORSE_FLAGS_AT_MOUNT);
    let line =
        |l: &str| horse_fall_line(l, &last_flags).filter(|l| !l.contains("entity.horse.ambient"));
    lab.window("a horse hit from the ground", from, Style::QUIET, &line);
    lab.steps("recovered", 20).await?;
    lab.interact("mount", &horse).await?;
    lab.steps("mounted", 2).await?;
    let from = lab.s.records().len();
    throw(lab, 0.0, 90.0).await?;
    lab.steps("thrown down", 8).await?;
    lab.window("a throw from the horse", from, Style::QUIET, &line);
    Ok(())
}

// =============================================================================================
// Camel dash
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_camel_dash() {
    differential("mounts_camel_dash", |lab| Box::pin(camel_body(lab)));
}

/// The `LastPoseTick` of a camel that took its pose 60 ticks ago: past both pose transitions
/// (40 ticks down, 52 up), in which it refuses to move and to dash, and far from the 400 ticks
/// after which it sits down or stands up by a draw of its own. A world too young for that is
/// run on first: the servers' game times differ with their start, one below 52 and one above.
async fn settled_pose_tick(lab: &mut Lab<'_>) -> Result<i64> {
    let now = lab.s.game_time()?;
    if now < 100 {
        lab.s
            .run_ticks("young world", u32::try_from(100 - now)?)
            .await?;
    }
    Ok(lab.s.game_time()? - 60)
}

async fn camel_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    // On grass a camel starts to graze by a draw of each server's own (1 in 300 a tick), and
    // mounting it then resends its flags byte (index 18) on that server alone.
    no_graze_floor(lab, "camel", [2.5, -60.0, 0.5]).await?;
    let pose = settled_pose_tick(lab).await?;
    let camel = lab
        .summon(
            "camel",
            "camel",
            [2.5, -60.0, 0.5],
            &format!(
                "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,LastPoseTick:{pose}L,\
                 equipment:{{saddle:{{id:\"minecraft:saddle\",count:1}}}}}}"
            ),
        )
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &camel).await?;
    lab.steps("mounted", 2).await?;
    lab.input(input_flags::FORWARD).await?;
    lab.command_action(player_command_action::START_RIDING_JUMP, 100)
        .await?;
    lab.steps("dash", 10).await?;
    lab.input(0).await?;
    // Two camels that both refuse the dash would agree and prove nothing.
    lab.require_lines(from, "the camel dashing", |l| {
        l.starts_with("entity_data ") && l.contains("19=true")
    })?;
    let kinds = spawned_kinds(lab);
    lab.window("a camel dash charged", from, Style::QUIET, &|l| {
        camel_line(l, &kinds)
    });
    Ok(())
}

/// A grazing camel is mounted: the meal ends and its flags byte goes out again.
#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_camel_grazing() {
    differential("mounts_camel_grazing", |lab| {
        Box::pin(camel_grazing_body(lab))
    });
}

async fn camel_grazing_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    no_graze_floor(lab, "camel", [2.5, -60.0, 0.5]).await?;
    let pose = settled_pose_tick(lab).await?;
    let camel = lab
        .summon(
            "camel",
            "camel",
            [2.5, -60.0, 0.5],
            &format!(
                "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,EatingHaystack:1b,\
                 LastPoseTick:{pose}L}}"
            ),
        )
        .await?;
    lab.steps("settle", 2).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &camel).await?;
    lab.steps("mounted", 3).await?;
    // Two traces without the flags byte would agree and prove nothing.
    lab.require_lines(from, "the camel's flags byte at the mount", |l| {
        l.starts_with("entity_data ")
            && l.split(' ').nth(1) == Some(camel.as_str())
            && (l.contains("[18=") || l.contains(" 18="))
    })?;
    let kinds = spawned_kinds(lab);
    lab.window("a grazing camel mounted", from, Style::QUIET, &|l| {
        camel_line(l, &kinds)
    });
    Ok(())
}

// =============================================================================================
// A ridden horse falls
// =============================================================================================

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn mount_horse_fall() {
    differential("mounts_horse_fall", |lab| Box::pin(horse_fall_body(lab)));
}

/// Alpha, the controlling rider, moves the vehicle it rides to `at` (`move_vehicle`, recorded
/// as one action): the lift and the drop of a client-authoritative vehicle.
async fn move_vehicle(lab: &mut Lab<'_>, label: &str, at: [f64; 3], on_ground: bool) -> Result<()> {
    let marks = lab.s.begin();
    lab.s
        .session(ALPHA)?
        .send(&plank_protocol::packets::play::MoveVehicle {
            x: at[0],
            y: at[1],
            z: at[2],
            yaw: 0.0,
            pitch: 0.0,
            on_ground,
        })
        .await?;
    lab.s.end(label, &marks).await?;
    Ok(())
}

/// The last number of a `data get entity` answer (`28.0f`), with the answer for the failure
/// message that mentions it.
fn answer_number(answer: &str) -> Option<f64> {
    answer
        .split_whitespace()
        .filter_map(|word| word.trim_end_matches(['f', 'd']).parse::<f64>().ok())
        .next_back()
}

/// The position of a `data get entity ... Pos` answer (`[2.5d, -51.0d, 0.5d]`).
fn answer_pos(answer: &str) -> Option<[f64; 3]> {
    let start = answer.find('[')?;
    let end = start + answer[start..].find(']')?;
    let mut values = answer[start + 1..end]
        .split(',')
        .filter_map(|word| word.trim().trim_end_matches(['f', 'd']).parse::<f64>().ok());
    Some([values.next()?, values.next()?, values.next()?])
}

/// Whether a trace line is Alpha's `set_health` below the full 20 (its fall hurt).
fn rider_fall_hurt(l: &str) -> bool {
    (l.starts_with("set_health ")
        && l.split_whitespace()
            .nth(1)
            .and_then(|word| word.parse::<f32>().ok())
            .is_some_and(|health| health < 20.0))
        || (l.starts_with("damage_event @Alpha ") && l.contains("minecraft:fall"))
}

/// The horse's flags byte at the start of the fall window: the summoned horse is tamed (2), and
/// mounting clears eating (16) and standing (32) (`doPlayerRide`), so no other bit is set.
const HORSE_FLAGS_AT_MOUNT: i32 = 2;

/// The raw flags byte of an `entity_data` line (`[9=12.0f, 18=b34]`).
fn horse_flags(l: &str) -> Option<i32> {
    let at = l
        .find("[18=b")
        .map(|i| i + 5)
        .or_else(|| l.find(", 18=b").map(|i| i + 6))?;
    let digits: String = l[at..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '-')
        .collect();
    digits.parse().ok()
}

/// [`mount_line`] for the horse fall: data value 18, the horse flags byte (tame 2, bred 8,
/// eating 16, standing 32, open mouth 64), is compared with only the standing bit cleared.
///
/// Both official trees move the standing bit with a random draw: a hurt horse's `hurtServer`
/// override rears it when the next of three draws is 0, `standIfPossible` sets the bit (and
/// clears eating) with a 20-tick counter, and `tick` clears the bit when that counter ends.
/// Paper keeps the logic (only its jump event calls `standIfPossible` besides) and 26.4
/// changes nothing there. An 18 entry whose masked value is the last masked value this side
/// sent therefore carries nothing but that bit and is dropped; every other bit and entry
/// still compares.
fn horse_fall_line(l: &str, last_flags: &std::cell::Cell<i32>) -> Option<String> {
    // A horse has no unshared synched value.
    mount_line(l, &Kinds::new()).and_then(|line| {
        let Some(raw) = horse_flags(l) else {
            return Some(line);
        };
        let value = raw & !32;
        if value == last_flags.get() {
            let line = crate::differential_mobs::without_data_entry(&line, "18");
            return (!line.ends_with("[]")).then_some(line);
        }
        last_flags.set(value);
        Some(line.replace(&format!("18=b{raw}"), &format!("18=b{value}")))
    })
}

/// The line `l` of the horse's data without a health value that is one point above `health`,
/// the last one: a hurt horse heals one point with a chance of 1 in 900 in each of its ticks
/// (`AbstractHorse.aiStep`, both versions), and a mob that carries a player ticks in wall time
/// while the game is frozen (`TickRateManager.isEntityFrozen`). Any other health still compares.
fn without_horse_heal(l: &str, health: &std::cell::Cell<f64>) -> Option<String> {
    let Some(value) = horse_health(l) else {
        return Some(l.to_owned());
    };
    let healed = (value - health.get() - 1.0).abs() < 1.0e-3;
    health.set(value);
    if !healed {
        return Some(l.to_owned());
    }
    let line = crate::differential_mobs::without_data_entry(l, "9");
    (!line.ends_with("[]")).then_some(line)
}

/// The health in an `entity_data` line (`[9=12.0f, 18=b34]`).
fn horse_health(l: &str) -> Option<f64> {
    l.split_once("[9=")
        .or_else(|| l.split_once(", 9="))
        .and_then(|(_, value)| value.split([',', ']']).next())
        .and_then(|value| value.trim_end_matches('f').parse().ok())
}

#[test]
fn only_a_heal_of_one_point_leaves_the_horses_health() {
    let health = std::cell::Cell::new(53.0);
    let line = |l: &str| without_horse_heal(l, &health);
    let hurt = "entity_data E1 [9=52.0f]";
    assert_eq!(line(hurt).as_deref(), Some(hurt));
    assert_eq!(line("entity_data E1 [9=53.0f]"), None);
    // Hurt again after the heal: compared, like a rise of more than one point.
    let again = "entity_data E1 [9=50.0f, 18=b34]";
    assert_eq!(line(again).as_deref(), Some(again));
    let more = "entity_data E1 [9=52.0f]";
    assert_eq!(line(more).as_deref(), Some(more));
    assert_eq!(
        line("entity_data E1 [9=53.0f, 18=b2]").as_deref(),
        Some("entity_data E1 [18=b2]")
    );
}

#[test]
fn horse_fall_flags_only_the_rear_bit_is_ignored() {
    let last = std::cell::Cell::new(HORSE_FLAGS_AT_MOUNT);
    // From the failure: the rear bit going up arrives with the health update.
    assert_eq!(
        horse_fall_line("entity_data E1 [9=12.0f]", &last),
        horse_fall_line("entity_data E1 [9=12.0f, 18=b34]", &last),
        "the rear draw is the one thing the servers do not share"
    );
    // The rear bit going down again says nothing new either, so the line disappears.
    assert_eq!(horse_fall_line("entity_data E1 [18=b2]", &last), None);
    // Another bit of the flags byte is still compared.
    assert_eq!(
        horse_fall_line("entity_data E1 [18=b6]", &last),
        Some("entity_data <e> [18=b6]".to_owned())
    );
    // And so is a rear bit around that value.
    assert_eq!(horse_fall_line("entity_data E1 [18=b38]", &last), None);
    // Another data entry is not tolerated.
    assert_ne!(
        horse_fall_line("entity_data E1 [9=12.0f]", &last),
        horse_fall_line("entity_data E1 [9=12.0f, 17=b1]", &last)
    );
}

/// What the horse fall prints when the drop did no damage: the game time and the horse's
/// position, ground flag and fall distance as the server holds them now.
async fn horse_state(lab: &mut Lab<'_>) -> Result<String> {
    let mut state = format!("game time {}", lab.s.game_time()?);
    for path in ["Health", "Pos", "OnGround", "fall_distance"] {
        let answer = lab
            .cmd(&format!(
                "execute at @a[name=Alpha] run data get entity \
                 @e[type=minecraft:horse,tag=m,distance=..15,limit=1] {path}"
            ))
            .await?;
        let value = answer
            .split_once("entity data: ")
            .map_or(answer.as_str(), |(_, value)| value);
        state = format!("{state}, {path} {value}");
    }
    Ok(state)
}

async fn horse_fall_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode survival Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    // Players heal in wall time while the game is frozen, which would add heal lines.
    lab.s
        .rule_off("minecraft:overworld", "natural_health_regeneration")
        .await?;
    let horse_nbt = format!(
        "{{Tags:[\"m\"],PersistenceRequired:1b,Tame:1b,Owner:{},Variant:257,\
         equipment:{{saddle:{{id:\"minecraft:saddle\",count:1}}}}}}",
        crate::differential_mobs::uuid_ints(offline_uuid(ALPHA))
    );
    // Mounted first, on the ground within reach; the fall is the client's lift and drop below.
    let horse = lab
        .summon("horse", "horse", [2.5, -60.0, 0.5], &horse_nbt)
        .await?;
    lab.steps("settle", 2).await?;
    lab.interact("mount", &horse).await?;
    lab.steps("mounted", 2).await?;
    let before = lab
        .cmd("execute at @a[name=Alpha] run data get entity @e[type=minecraft:horse,tag=m,distance=..15,limit=1] Health")
        .await?;
    let health_before = answer_number(&before)
        .with_context(|| format!("the horse health before the fall: {before:?}"))?;
    let from = lab.s.records().len();
    move_vehicle(lab, "lift", [2.5, -51.0, 0.5], false).await?;
    let lifted = lab
        .cmd("execute at @a[name=Alpha] run data get entity @e[type=minecraft:horse,tag=m,distance=..15,limit=1] Pos")
        .await?;
    let lifted_pos = answer_pos(&lifted)
        .with_context(|| format!("the horse position after the lift: {lifted:?}"))?;
    anyhow::ensure!(
        (lifted_pos[1] + 51.0).abs() < 0.01,
        "the lift did not put the horse at y -51: {lifted:?}"
    );
    move_vehicle(lab, "drop", [2.5, -60.0, 0.5], true).await?;
    lab.steps("landed", 4).await?;
    lab.require_lines(from, "the rider's fall damage", rider_fall_hurt)?;
    // Not the health left: one point of damage may have healed by now ([`without_horse_heal`]).
    let hurt = lab.require_lines(from, "the horse's fall damage", |l| {
        l.starts_with(&format!("damage_event {horse} "))
            || l.starts_with(&format!("hurt_animation {horse} "))
            || (l.starts_with(&format!("entity_data {horse} ["))
                && horse_health(l).is_some_and(|health| health < health_before))
    });
    if let Err(e) = hurt {
        // Asked only now: a green run has no command between the drop and the landing.
        let state = horse_state(lab).await?;
        anyhow::bail!("{e:#}; {health_before} before, afterwards: {state}");
    }
    // The flags the client holds when the window starts: the state tracked for the rear bit.
    let last_flags = std::cell::Cell::new(HORSE_FLAGS_AT_MOUNT);
    let health = std::cell::Cell::new(health_before);
    lab.window("a ridden horse fell", from, Style::QUIET, &|l| {
        if !l.starts_with(&format!("entity_data {horse} [")) {
            return horse_fall_line(l, &last_flags);
        }
        horse_fall_line(&without_horse_heal(l, &health)?, &last_flags)
    });
    Ok(())
}

// =============================================================================================
// RootVehicle across Paper and Plank
// =============================================================================================

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn chunks() -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for x in -1..=0 {
        for z in -1..=0 {
            out.push(ChunkPos::new(x, z));
        }
    }
    out
}

fn read_nbt(path: &std::path::Path) -> Compound {
    read_gzip_nbt(path)
        .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
        .unwrap_or_else(|| panic!("{} does not exist", path.display()))
}

fn player_file(world: &std::path::Path) -> std::path::PathBuf {
    world
        .join("players/data")
        .join(format!("{}.dat", offline_uuid(ALPHA)))
}

/// The `set_passengers` packets of Alpha's session trace, as text with whether Alpha is a
/// passenger. The join is not a record: the restore's packets happen before the first one.
fn join_passengers(script: &TickScript<'_>) -> Vec<String> {
    let Some(player) = script.players().first() else {
        return Vec::new();
    };
    let own = player.session.trace().own_entity_id();
    let mut out = Vec::new();
    for packet in &player.session.trace().packets {
        if packet.state != plank_protocol::State::Play
            || packet.id != plank_protocol::ids_26_3::play::clientbound::SET_PASSENGERS
        {
            continue;
        }
        let Ok(set) = plank_protocol::decode_exact::<plank_protocol::packets::play::SetPassengers>(
            &packet.body,
        ) else {
            continue;
        };
        let ridden = own.is_some_and(|own| set.passengers.iter().any(|p| p.0 == own));
        out.push(format!(
            "vehicle {} passengers {:?} ridden {ridden}",
            set.vehicle.0,
            set.passengers.iter().map(|p| p.0).collect::<Vec<_>>()
        ));
    }
    out
}

/// The pigs a save writes into [`chunks`], and the pigs in the level.
async fn saved_and_live_pigs(script: &mut TickScript<'_>) -> (usize, String) {
    let saved = script.saved_entity_list(&chunks()).await.unwrap();
    let saved = saved
        .iter()
        .filter(|e| e.string("id") == Some("minecraft:pig"))
        .count();
    let live = script
        .command("execute if entity @e[type=minecraft:pig]")
        .await
        .unwrap();
    (saved, live)
}

#[test]
#[ignore = "Docker: Paper-origin and Plank-origin player data"]
fn rootvehicle_round_trip() {
    let rt = runtime();
    let base = setup();

    // 1. Paper: Alpha rides a saddled pig and logs out.
    let server = TickServer::start(Kind::Paper, &base).unwrap();
    let paper_pigs = rt.block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
        script
            .commands(&["gamemode creative Alpha", "tp Alpha 0.5 -60 0.5 0 0"])
            .await
            .unwrap();
        let pig = script
            .summon(
                "pig",
                "pig",
                [1.5, -60.0, 0.5],
                "{Tags:[\"m\"],PersistenceRequired:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
            )
            .await
            .unwrap()
            .expect("Alpha saw the pig");
        let id = script.labels().id_of(&pig).unwrap();
        interact(&mut script, id).await.unwrap();
        script.steps("mounted", 3).await.unwrap();
        let pigs = saved_and_live_pigs(&mut script).await;
        script.finish().await.unwrap();
        pigs
    });
    // A vehicle with exactly one player rider goes with the rider's data, not with its chunk.
    assert_eq!(paper_pigs.0, 0, "Paper's saved ridden pig");
    let world = server.stop().unwrap();
    let paper = read_nbt(&player_file(world.path()));
    let root = RootVehicle::from_document(&paper).expect("Paper saved no RootVehicle");
    let attach = root.attach();
    let passengers = root.entity().list("Passengers").unwrap_or_default();
    let players: Vec<String> = passengers
        .iter()
        .filter_map(|passenger| match passenger {
            plank_nbt::Tag::Compound(c) => c.string("id").map(str::to_owned),
            _ => None,
        })
        .filter(|id| id == "minecraft:player")
        .collect();
    assert!(
        players.is_empty(),
        "a player was serialized under Passengers: {players:?}"
    );

    // 2. Plank on Paper's world: Alpha joins riding the pig, and the world holds one pig.
    let server = TickServer::start(Kind::Plank, &base.clone().with_world(world.path())).unwrap();
    let (trace, pigs) = rt.block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
        script.steps("settle", 5).await.unwrap();
        let trace = join_passengers(&script);
        let pigs = saved_and_live_pigs(&mut script).await;
        script.finish().await.unwrap();
        (trace, pigs)
    });
    println!("Plank join: {trace:?}");
    assert!(
        trace.iter().any(|l| l.contains("ridden true")),
        "Plank never put Alpha on the pig"
    );
    assert_eq!(pigs, paper_pigs, "saved and live pigs, Plank against Paper");
    assert!(pigs.1.contains('1'), "one pig in the level: {}", pigs.1);
    let world = server.stop().unwrap();

    // 3. Plank's save has the same Attach, and the pig left the world with it.
    let plank = read_nbt(&player_file(world.path()));
    let root = RootVehicle::from_document(&plank).expect("Plank saved no RootVehicle");
    assert_eq!(root.attach(), attach, "Plank's Attach");
    let pigs = stored_pigs(world.path());
    println!("pigs in Plank's saved world after the logout: {pigs}");
    assert_eq!(
        pigs, 0,
        "the logged-out vehicle stays in the world beside the saved RootVehicle"
    );

    // 4. Paper reads Plank's save: the player joins riding, and logging out writes the same
    // Attach again (the packet of the restore itself is not a record; the saved data is the
    // stable evidence).
    let server = TickServer::start(Kind::Paper, &base.with_world(world.path())).unwrap();
    let trace = rt.block_on(async {
        let mut script = TickScript::start(&server, &[ALPHA]).await.unwrap();
        script.steps("settle", 5).await.unwrap();
        let trace = join_passengers(&script);
        script.finish().await.unwrap();
        trace
    });
    println!("Paper join: {trace:?}");
    let world = server.stop().unwrap();
    let paper = read_nbt(&player_file(world.path()));
    let root =
        RootVehicle::from_document(&paper).expect("Paper saved no RootVehicle after the load");
    assert_eq!(
        root.attach(),
        attach,
        "Paper's Attach after reading Plank's save"
    );
}

/// Alpha uses its main hand on `target`, then waits a tick for the server.
async fn interact(script: &mut TickScript<'_>, target: i32) -> Result<()> {
    script
        .session(ALPHA)?
        .send(&plank_protocol::packets::play::Interact {
            entity_id: VarInt(target),
            hand: InteractionHand::MainHand,
            location: plank_protocol::types::LpVec3(plank_types::Vec3::new(0.0, 0.5, 0.0)),
            using_secondary_action: false,
        })
        .await?;
    Ok(())
}

/// The line with every entity label normalised (spawn order differs per server).
/// [`mount_line`] for the camel: the rider's seat position is left out. The seat follows the
/// camel's stand-up animation, which runs on the world's game time (the two servers do not
/// share it: the camel is mid-animation at the mount), and a small yaw the camel gets on
/// Plank before the mount is not explained yet.
fn camel_line(l: &str, kinds: &Kinds) -> Option<String> {
    if l.starts_with("player_position ") {
        return None;
    }
    mount_line(l, kinds)
}

fn mount_line(l: &str, kinds: &Kinds) -> Option<String> {
    mount_line_raw(l, kinds).map(|l| crate::differential_mobs::norm_labels(&l, "<none>"))
}

/// The pigs stored in the overworld entity records of `world`.
fn stored_pigs(world: &std::path::Path) -> usize {
    let dir = world.join("dimensions/minecraft/overworld/entities");
    if !dir.exists() {
        return 0;
    }
    let mut count = 0;
    for (_pos, record) in plank_testkit::world_scan::chunk_records(&dir).unwrap() {
        let Some(list) = record.nbt().and_then(|root| root.list("Entities")) else {
            continue;
        };
        for entity in list {
            if let plank_nbt::Tag::Compound(e) = entity
                && e.string("id") == Some("minecraft:pig")
            {
                count += 1;
            }
        }
    }
    count
}

// =============================================================================================
// The vehicle leaves under a player rider (`Entity.setRemoved` ejects every passenger)
// =============================================================================================

/// Alpha sends a plain move to `at` (one client tick).
async fn move_alpha(lab: &mut Lab<'_>, at: [f64; 3]) -> Result<()> {
    let session = lab.s.session(ALPHA)?;
    session
        .send(&MovePlayerPos {
            x: at[0],
            y: at[1],
            z: at[2],
            flags: move_flags::ON_GROUND,
        })
        .await?;
    session.send(&ClientTickEnd).await?;
    Ok(())
}

/// Alpha's position answer, rounded to a tenth (the servers' float spellings differ).
async fn alpha_pos_rounded(lab: &mut Lab<'_>) -> Result<String> {
    let answer = lab.cmd("data get entity Alpha Pos").await?;
    let nums: Vec<f64> = answer
        .split(|c: char| !c.is_ascii_digit() && c != '-' && c != '.')
        .filter_map(|part| part.parse::<f64>().ok())
        .collect();
    anyhow::ensure!(nums.len() >= 3, "no position in {answer:?}");
    Ok(format!(
        "alpha pos [{:.1}, {:.1}, {:.1}]",
        nums[nums.len() - 3],
        nums[nums.len() - 2],
        nums[nums.len() - 1]
    ))
}

/// What each of the two players received after `from`: the sorted window, then the
/// dismount's own packets in the order they arrived, repeats included (the passengers
/// of `vehicle`, the effects, the player's position and the vehicle's removal).
fn rider_packets(lab: &mut Lab<'_>, title: &str, vehicle: &str, from: usize) {
    let kinds = spawned_kinds(lab);
    for name in [ALPHA, BRAVO] {
        lab.window_of(
            name,
            &format!("{title}, {name}"),
            from,
            Style::QUIET,
            &|l| mount_line(l, &kinds),
        );
        let vehicle = crate::differential_mobs::norm_labels(vehicle, "<none>");
        let ordered: Vec<String> = (from..lab.s.records().len())
            .flat_map(|index| lab.record_lines_of(name, index, Style::QUIET))
            .filter_map(|line| mount_line(&line, &kinds))
            .filter(|line| {
                line.starts_with("player_position ")
                    || (line.contains(&vehicle)
                        && ["passengers ", "remove ", "effect ", "remove_effect "]
                            .iter()
                            .any(|kind| line.starts_with(kind)))
            })
            .collect();
        lab.out.push(format!("## {title}, {name}, in order"));
        lab.out
            .extend(ordered.into_iter().map(|line| format!("  {line}")));
    }
}

/// A saddled pig ridden by Alpha is killed: Alpha (the rider) and Bravo (the observer)
/// each see the same eject and removal packets as on Paper, and Alpha's next move must
/// land. The pig is `NoAI`: an entity carrying a player is not frozen in the source
/// (`TickRateManager.isEntityFrozen`), so an AI pig would stroll in real time.
async fn rider_pig_killed_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "tp Bravo 5.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let pig = lab
        .summon(
            "pig",
            "pig",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],NoAI:1b,PersistenceRequired:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    lab.interact("mount", &pig).await?;
    lab.steps("mounted", 2).await?;
    let from = lab.s.records().len();
    lab.cmd("kill @e[type=minecraft:pig]").await?;
    lab.steps("killed", 30).await?;
    rider_packets(lab, "the pig killed under its rider", &pig, from);
    move_alpha(lab, [3.5, -60.0, 0.5]).await?;
    lab.steps("moved", 3).await?;
    let pos = alpha_pos_rounded(lab).await?;
    lab.out.push(pos);
    Ok(())
}

/// A minecart ridden by Alpha is destroyed: same eject, removal and move checks.
async fn rider_minecart_killed_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "tp Bravo 5.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let cart = lab
        .summon(
            "cart",
            "minecart",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    lab.interact("mount", &cart).await?;
    lab.steps("mounted", 2).await?;
    let from = lab.s.records().len();
    lab.cmd("kill @e[type=minecraft:minecart]").await?;
    lab.steps("destroyed", 5).await?;
    rider_packets(lab, "the minecart destroyed under its rider", &cart, from);
    move_alpha(lab, [3.5, -60.0, 0.5]).await?;
    lab.steps("moved", 3).await?;
    let pos = alpha_pos_rounded(lab).await?;
    lab.out.push(pos);
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn rider_pig_killed() {
    differential_two_players("mounts_rider_pig_killed", |lab| {
        Box::pin(rider_pig_killed_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn rider_minecart_killed() {
    differential_two_players("mounts_rider_minecart_killed", |lab| {
        Box::pin(rider_minecart_killed_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn rider_pig_killed_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("the Paper 26.4 reference container");
    differential_with_players(
        &plank_testkit::tick_cases::TickSetup {
            version: plank_data::GameVersion::V26_4,
            ..setup()
        },
        "mounts_rider_pig_killed_26_4",
        |lab| Box::pin(rider_pig_killed_body(lab)),
        &["Alpha", "Bravo"],
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn rider_minecart_killed_26_4() {
    plank_testkit::harness::ensure_paper_26_4().expect("the Paper 26.4 reference container");
    differential_with_players(
        &plank_testkit::tick_cases::TickSetup {
            version: plank_data::GameVersion::V26_4,
            ..setup()
        },
        "mounts_rider_minecart_killed_26_4",
        |lab| Box::pin(rider_minecart_killed_body(lab)),
        &["Alpha", "Bravo"],
    );
}

// =============================================================================================
// A frozen game and entities that carry a player (`TickRateManager.isEntityFrozen`)
// =============================================================================================

/// The script's game is frozen and no scene below steps it, so only what carries a player
/// ticks, in real time: long enough for every ridden entity to reach its resting state.
const FROZEN_WAIT: std::time::Duration = std::time::Duration::from_secs(4);

/// The numbers at the end of a `data get` answer, `count` of them.
async fn data_numbers(
    lab: &mut Lab<'_>,
    target: &str,
    path: &str,
    count: usize,
) -> Result<Vec<f64>> {
    let answer = lab.cmd(&format!("data get entity {target} {path}")).await?;
    let (_, data) = answer
        .split_once(": ")
        .with_context(|| format!("no data in {answer:?}"))?;
    let nums: Vec<f64> = data
        .split(|c: char| !c.is_ascii_digit() && c != '-' && c != '.')
        .filter_map(|part| part.parse::<f64>().ok())
        .collect();
    anyhow::ensure!(nums.len() == count, "not {count} numbers in {answer:?}");
    Ok(nums)
}

async fn position(lab: &mut Lab<'_>, target: &str) -> Result<String> {
    let at = data_numbers(lab, target, "Pos", 3).await?;
    Ok(format!(
        "{target} at [{:.4}, {:.4}, {:.4}]",
        at[0], at[1], at[2]
    ))
}

/// Two carts with the same motion on two equal tracks that end in unpowered powered rails;
/// Alpha boards one. It rolls to its stop, the other never moves.
async fn frozen_cart_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 2.5 -60 2.5 0 0",
        "fill 2 -60 0 7 -60 0 minecraft:rail[shape=east_west]",
        "fill 8 -60 0 14 -60 0 minecraft:powered_rail[shape=east_west]",
        "fill 2 -60 5 7 -60 5 minecraft:rail[shape=east_west]",
        "fill 8 -60 5 14 -60 5 minecraft:powered_rail[shape=east_west]",
    ])
    .await?;
    let cart = lab
        .summon(
            "cart",
            "minecart",
            [2.5, -60.0, 0.5],
            "{Tags:[\"ridden\"],Motion:[0.3d,0.0d,0.0d]}",
        )
        .await?;
    lab.summon(
        "free",
        "minecart",
        [2.5, -60.0, 5.5],
        "{Tags:[\"free\"],Motion:[0.3d,0.0d,0.0d]}",
    )
    .await?;
    lab.interact("mount", &cart).await?;
    tokio::time::sleep(FROZEN_WAIT).await;
    for target in ["@e[tag=ridden,limit=1]", "@e[tag=free,limit=1]", "Alpha"] {
        let line = position(lab, target).await?;
        lab.out.push(line);
    }
    let ridden = data_numbers(lab, "@e[tag=ridden,limit=1]", "Pos", 3).await?;
    let free = data_numbers(lab, "@e[tag=free,limit=1]", "Pos", 3).await?;
    anyhow::ensure!(ridden[0] > 8.0, "the ridden cart did not roll: {ridden:?}");
    anyhow::ensure!(
        (free[0] - 2.5).abs() < 1e-9,
        "the free cart moved: {free:?}"
    );
    Ok(())
}

/// A damaged mob's `HurtTime` counts down only when it ticks: a saddled pig under Alpha and
/// a pig beside Alpha in a boat do, a pig without a rider does not. All are `NoAI`, so
/// nothing is left to chance.
async fn frozen_mobs_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&["gamemode creative Alpha", "tp Alpha 0.5 -60 0.5 0 0"])
        .await?;
    let pig = lab
        .summon(
            "pig",
            "pig",
            [2.5, -60.0, 0.5],
            "{Tags:[\"ridden\"],NoAI:1b,PersistenceRequired:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.summon(
        "free",
        "pig",
        [2.5, -60.0, 4.5],
        "{Tags:[\"free\"],NoAI:1b,PersistenceRequired:1b,Silent:1b}",
    )
    .await?;
    lab.interact("mount", &pig).await?;
    let targets = ["@e[tag=ridden,limit=1]", "@e[tag=free,limit=1]"];
    for target in targets {
        lab.cmd(&format!("damage {target} 1")).await?;
    }
    tokio::time::sleep(FROZEN_WAIT).await;
    let mut hurt = Vec::new();
    for target in targets {
        hurt.push(data_numbers(lab, target, "HurtTime", 1).await?[0]);
    }
    lab.out
        .push(format!("ridden pig, free pig HurtTime {hurt:?}"));
    anyhow::ensure!(hurt == [0.0, 10.0], "ridden and free pig: {hurt:?}");

    // Off the pig and into a boat, where a second pig sits beside Alpha.
    lab.cmds(&["ride Alpha dismount", "tp Alpha 0.5 -60 -3.5 0 0"])
        .await?;
    let boat = lab
        .summon("boat", "oak_boat", [2.5, -60.0, -3.5], "{}")
        .await?;
    lab.interact("board", &boat).await?;
    lab.summon(
        "beside",
        "pig",
        [2.5, -60.0, -3.5],
        "{Tags:[\"beside\"],NoAI:1b,PersistenceRequired:1b,Silent:1b}",
    )
    .await?;
    lab.cmd("ride @e[tag=beside,limit=1] mount @e[type=minecraft:oak_boat,limit=1]")
        .await?;
    lab.cmd("damage @e[tag=beside,limit=1] 1").await?;
    tokio::time::sleep(FROZEN_WAIT).await;
    let beside = data_numbers(lab, "@e[tag=beside,limit=1]", "HurtTime", 1).await?[0];
    lab.out.push(format!("pig beside Alpha HurtTime {beside}"));
    anyhow::ensure!(beside == 0.0, "the pig beside Alpha: {beside}");
    Ok(())
}

fn differential_26_4(test: &str, body: crate::differential_mobs::Body) {
    differential_26_4_with(test, body, &[ALPHA]);
}

fn differential_26_4_with(test: &str, body: crate::differential_mobs::Body, names: &[&str]) {
    plank_testkit::harness::ensure_paper_26_4().expect("the Paper 26.4 reference container");
    differential_with_players(
        &plank_testkit::tick_cases::TickSetup {
            version: plank_data::GameVersion::V26_4,
            ..setup()
        },
        test,
        body,
        names,
    );
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frozen_ridden_cart() {
    differential("mounts_frozen_cart", |lab| Box::pin(frozen_cart_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frozen_ridden_mobs() {
    differential("mounts_frozen_mobs", |lab| Box::pin(frozen_mobs_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frozen_ridden_cart_26_4() {
    differential_26_4("mounts_frozen_cart_26_4", |lab| {
        Box::pin(frozen_cart_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn frozen_ridden_mobs_26_4() {
    differential_26_4("mounts_frozen_mobs_26_4", |lab| {
        Box::pin(frozen_mobs_body(lab))
    });
}

// =============================================================================================
// A steered mob is moved by its rider's client alone
// =============================================================================================

/// Alpha lifts its saddled horse with one vehicle move and sends no other: in the running
/// game's ticks the server neither drops nor turns it (`LivingEntity.travelRidden`,
/// `canSimulateMovement`, `isEffectiveAi`).
async fn steered_horse_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&["gamemode creative Alpha", "tp Alpha 0.5 -60 0.5 0 0"])
        .await?;
    let horse = lab
        .summon(
            "horse",
            "horse",
            [2.5, -60.0, 0.5],
            "{Tags:[\"ridden\"],PersistenceRequired:1b,Tame:1b,Silent:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    lab.interact("mount", &horse).await?;
    lab.steps("mounted", 2).await?;
    move_vehicle(lab, "lift", [2.5, -55.0, 0.5], false).await?;
    lab.steps("left alone", 10).await?;
    let target = "@e[tag=ridden,limit=1]";
    for (path, count) in [("Pos", 3), ("Motion", 3)] {
        let values = data_numbers(lab, target, path, count).await?;
        lab.out.push(format!("steered horse {path} {values:?}"));
        let want = if path == "Pos" {
            [2.5, -55.0, 0.5]
        } else {
            [0.0; 3]
        };
        anyhow::ensure!(values == want, "{path}: {values:?}");
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn steered_horse_stays() {
    differential("mounts_steered_horse", |lab| {
        Box::pin(steered_horse_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn steered_horse_stays_26_4() {
    differential_26_4("mounts_steered_horse_26_4", |lab| {
        Box::pin(steered_horse_body(lab))
    });
}

// =============================================================================================
// A sitting camel under a rider
// =============================================================================================

/// Whether the server holds Alpha's last player input to have the forward key down.
async fn forward_input(lab: &mut Lab<'_>) -> Result<String> {
    let answer = lab
        .cmd(
            "execute as Alpha if predicate {type:\"minecraft:entity_properties\",entity:\"this\",predicate:{\"minecraft:type_specific/player\":{input:{forward:true}}}}",
        )
        .await?;
    lab.out.push(format!("forward input {}", answer.trim()));
    Ok(answer)
}

/// Alpha mounts a sitting camel and holds forward: what the server makes of its pose.
async fn sitting_camel_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 0.5 -60 0.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let pose = settled_pose_tick(lab).await?;
    let camel = lab
        .summon(
            "camel",
            "camel",
            [2.5, -60.0, 0.5],
            &format!(
                "{{Tags:[\"m\"],PersistenceRequired:1b,Silent:1b,LastPoseTick:-{pose}L,\
                 equipment:{{saddle:{{id:\"minecraft:saddle\",count:1}}}}}}"
            ),
        )
        .await?;
    // A negative `LastPoseTick` is a sitting camel: it sat down long enough ago.
    lab.steps("settle", 50).await?;
    let from = lab.s.records().len();
    lab.interact("mount", &camel).await?;
    lab.steps("mounted", 2).await?;
    // Alpha rides: the passenger list names it, on each server.
    let carries_alpha = |l: &str| l.starts_with("passengers ") && l.contains("@Alpha");
    lab.require_lines(from, "Alpha mounted the camel", carries_alpha)?;
    let kinds = spawned_kinds(lab);
    lab.window("the mount", from, Style::QUIET, &|l| {
        mount_line(l, &kinds).filter(|l| carries_alpha(l))
    });
    let up = forward_input(lab).await?;
    anyhow::ensure!(!up.contains("passed"), "no key is down yet: {up}");
    lab.input(input_flags::FORWARD).await?;
    lab.steps("forward held", 8).await?;
    let down = forward_input(lab).await?;
    anyhow::ensure!(down.contains("passed"), "no forward input: {down}");
    // Alpha sits where the camel carries it, not where it stood.
    let alpha = alpha_pos_rounded(lab).await?;
    lab.out.push(alpha);
    for what in ["Pos", "Rotation[0]"] {
        let answer = lab
            .cmd(&format!(
                "data get entity @e[type=camel,tag=m,limit=1] {what}"
            ))
            .await?;
        lab.out.push(answer);
    }
    let answer = lab.cmd("data get entity Alpha Pos[0]").await?;
    let x = answer_number(&answer).context("Alpha has no x")?;
    anyhow::ensure!((x - 2.5).abs() < 1.0, "Alpha is not on the camel: {answer}");
    let pose = lab
        .cmd("data get entity @e[type=camel,tag=m,limit=1] LastPoseTick")
        .await?;
    let sitting = pose
        .rsplit(' ')
        .next()
        .is_some_and(|tick| tick.starts_with('-'));
    lab.out.push(format!("camel still sitting: {sitting}"));
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sitting_camel_forward() {
    differential("mounts_sitting_camel", |lab| {
        Box::pin(sitting_camel_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn sitting_camel_forward_26_4() {
    differential_26_4("mounts_sitting_camel_26_4", |lab| {
        Box::pin(sitting_camel_body(lab))
    });
}

// =============================================================================================
// A ridden horse is heard by a second player
// =============================================================================================

fn horse_move_sound(line: &str) -> Option<String> {
    let line = mount_line_raw(line, &Kinds::new())?;
    let sound = line.starts_with("sound ")
        && (line.contains("entity.horse.step") || line.contains("entity.horse.gallop"));
    sound.then_some(line)
}

/// Alpha walks its saddled horse over flat ground in vehicle moves, with and without the
/// forward key; Bravo hears its steps and gallop.
async fn horse_sounds_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "gamemode creative Bravo",
        "tp Alpha 0.5 -60 0.5 0 0",
        "tp Bravo 10.5 -60 4.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    let horse = lab
        .summon(
            "horse",
            "horse",
            [2.5, -60.0, 0.5],
            "{Tags:[\"m\"],PersistenceRequired:1b,Tame:1b,equipment:{saddle:{id:\"minecraft:saddle\",count:1}}}",
        )
        .await?;
    lab.steps("settle", 2).await?;
    lab.interact("mount", &horse).await?;
    lab.steps("mounted", 2).await?;
    let mut x = 2.5;
    // Out with the forward key, back without it.
    for (title, keys, stride) in [
        ("forward held", input_flags::FORWARD, 0.5),
        ("no key", 0, -0.5),
    ] {
        lab.input(keys).await?;
        lab.steps("keys", 2).await?;
        let from = lab.s.records().len();
        for _ in 0..30 {
            x += stride;
            move_vehicle(lab, "walk", [x, -60.0, 0.5], true).await?;
        }
        lab.steps("heard", 2).await?;
        let mut counts = std::collections::BTreeMap::new();
        for index in from..lab.s.records().len() {
            for line in lab.record_lines_of(BRAVO, index, Style::QUIET) {
                if let Some(line) = horse_move_sound(&line) {
                    *counts.entry(line).or_insert(0) += 1;
                }
            }
        }
        anyhow::ensure!(!counts.is_empty(), "{title}: Bravo heard nothing");
        lab.out.push(format!("## {title}"));
        for (line, count) in counts {
            lab.out.push(format!("  {count} x {line}"));
        }
    }
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank, two players"]
fn ridden_horse_sounds() {
    differential_two_players("mounts_ridden_horse_sounds", |lab| {
        Box::pin(horse_sounds_body(lab))
    });
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank, two players"]
fn ridden_horse_sounds_26_4() {
    differential_26_4_with(
        "mounts_ridden_horse_sounds_26_4",
        |lab| Box::pin(horse_sounds_body(lab)),
        &[ALPHA, BRAVO],
    );
}

// =============================================================================================
// Where riders stand after getting off
// =============================================================================================

/// The vehicles of [`dismount_places`]: one of every rule, and every entity of the rules that
/// depend on its size.
const DISMOUNT_VEHICLES: [&str; 20] = [
    "minecart",
    "chest_minecart",
    "oak_boat",
    "bamboo_raft",
    "horse",
    "donkey",
    "mule",
    "skeleton_horse",
    "zombie_horse",
    "camel",
    "camel_husk",
    "llama",
    "trader_llama",
    "strider",
    "pig",
    "chicken",
    "nautilus",
    "happy_ghast",
    "spider",
    "ravager",
];

/// The vehicles that also get off beside walls and under a low ceiling: every rule, and the
/// widest and narrowest of those that reach by width.
const DISMOUNT_WALLED: [&str; 8] = [
    "minecart", "oak_boat", "horse", "camel", "llama", "strider", "pig", "ravager",
];

/// The riders: the label, and for a mob whether its main arm is the left one.
const DISMOUNT_RIDERS: [(&str, Option<bool>); 3] = [
    ("Alpha", None),
    ("zombie", Some(false)),
    ("left-handed zombie", Some(true)),
];

/// The ground around the vehicle's place, rebuilt for every case.
async fn dismount_ground(lab: &mut Lab<'_>, scene: &str) -> Result<()> {
    lab.cmds(&[
        "fill -3 -60 -5 8 -56 6 minecraft:air",
        "fill -3 -61 -5 8 -61 6 minecraft:grass_block",
    ])
    .await?;
    let extra: &[&str] = match scene {
        "flat" => &[],
        // West of the vehicle: the right arm's side of a horse facing south.
        "wall" => &["fill 1 -60 -5 1 -58 6 minecraft:stone"],
        "corner" => &[
            "fill 1 -60 -5 1 -58 6 minecraft:stone",
            "fill -3 -60 -1 8 -58 -1 minecraft:stone",
        ],
        "low" => &[
            "fill 1 -60 -5 1 -60 6 minecraft:stone",
            "fill -3 -58 -5 8 -58 6 minecraft:stone_slab[type=top]",
        ],
        // A pit of lava one block deep under the vehicle.
        "pit" => &["setblock 2 -61 0 minecraft:lava"],
        "lake" => &["fill 0 -61 -2 4 -61 2 minecraft:lava"],
        "one spot" => &[
            "fill 0 -61 -2 4 -61 2 minecraft:lava",
            "setblock 3 -61 1 minecraft:stone",
        ],
        _ => unreachable!("an unknown scene"),
    };
    lab.cmds(extra).await
}

/// One rider getting on `vehicle` and off again; the answers and the place go to the lines
/// both servers must share.
async fn dismount_case(
    lab: &mut Lab<'_>,
    scene: &str,
    vehicle: &str,
    (name, mob): (&str, Option<bool>),
) -> Result<()> {
    // A tag of its own for every case: a killed mob stays while the game is frozen.
    let case = lab.out.len();
    let ridden = format!("@e[tag=v{case},limit=1]");
    let rider = match mob {
        Some(_) => format!("@e[tag=r{case},limit=1]"),
        None => "Alpha".to_owned(),
    };
    // Out of the way first: a mob stays while it dies, and must not touch the next vehicle.
    lab.cmd("tp @e[type=!minecraft:player] 7.5 -60 5.5").await?;
    lab.cmd("kill @e[type=!minecraft:player]").await?;
    let y = if matches!(scene, "pit" | "lake" | "one spot") {
        -61.0
    } else {
        -60.0
    };
    lab.cmd(&format!(
        "summon minecraft:{vehicle} 2.5 {y} 0.5 {{Tags:[\"v{case}\"],NoAI:1b,Silent:1b,Rotation:[0f,0f]}}"
    ))
    .await?;
    match mob {
        Some(left) => {
            lab.cmd(&format!(
                "summon minecraft:zombie 5.5 -60 3.5 {{Tags:[\"r{case}\"],NoAI:1b,Silent:1b,\
                 Rotation:[0f,0f],LeftHanded:{}}}",
                u8::from(left)
            ))
            .await?;
        }
        None => {
            lab.cmd("tp Alpha 5.5 -60 3.5 0 0").await?;
        }
    }
    lab.steps("placed", 1).await?;
    let mounted = lab.cmd(&format!("ride {rider} mount {ridden}")).await?;
    lab.steps("mounted", 1).await?;
    let left = lab.cmd(&format!("ride {rider} dismount")).await?;
    let place = lab.cmd(&format!("data get entity {rider} Pos")).await?;
    lab.out.push(format!(
        "{scene}, {vehicle}, {name}: {} / {} / {}",
        mounted.trim(),
        left.trim(),
        place.trim()
    ));
    Ok(())
}

async fn dismount_body(lab: &mut Lab<'_>) -> Result<()> {
    lab.s.set_movement_quiet(true);
    lab.cmds(&[
        "gamemode creative Alpha",
        "tp Alpha 5.5 -60 3.5 0 0",
        "time set 18000",
        "difficulty normal",
    ])
    .await?;
    // The ground is built once for a scene: the vehicles change nothing in it.
    let [alpha, zombie, left_handed] = DISMOUNT_RIDERS;
    dismount_ground(lab, "flat").await?;
    for vehicle in DISMOUNT_VEHICLES {
        for rider in [alpha, zombie] {
            dismount_case(lab, "flat", vehicle, rider).await?;
        }
    }
    dismount_case(lab, "flat", "horse", left_handed).await?;
    for scene in ["wall", "corner", "low"] {
        dismount_ground(lab, scene).await?;
        for vehicle in DISMOUNT_WALLED {
            for rider in [alpha, zombie] {
                dismount_case(lab, scene, vehicle, rider).await?;
            }
        }
        dismount_case(lab, scene, "donkey", left_handed).await?;
    }
    for scene in ["pit", "lake", "one spot"] {
        dismount_ground(lab, scene).await?;
        for rider in [alpha, zombie] {
            dismount_case(lab, scene, "strider", rider).await?;
        }
    }
    // Not two silent scripts: every case named its place.
    let placed = lab
        .out
        .iter()
        .filter(|line| line.contains("has the following entity data"))
        .count();
    anyhow::ensure!(placed == lab.out.len(), "{placed} of {}", lab.out.len());
    Ok(())
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dismount_places() {
    differential("mounts_dismount_places", |lab| Box::pin(dismount_body(lab)));
}

#[test]
#[ignore = "Docker: a throwaway Paper beside an in-process Plank"]
fn dismount_places_26_4() {
    differential_26_4("mounts_dismount_places_26_4", |lab| {
        Box::pin(dismount_body(lab))
    });
}
