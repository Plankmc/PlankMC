//! The `ride.digest` replay (M11d RD, after MC's minecart replay): the horse jump, the pig
//! boost, the strider boost and the camel dash cases of the ride-input oracle, replayed in
//! a [`MemoryWorld`] and compared field by field with the committed case text.
//!
//! The oracle (`RideGolden`) mounts a real, unconnected `ServerPlayer` on a saddled mob of a
//! flat stone fixture, scripts the player's `zza`/`xxa`/sprint windows and calls
//! `onPlayerJump` / `ItemSteerable.boost` directly; one `R` line per tick records the mob
//! (position, motion, rotation, speed, ground flag, saddle, jump and dash state, boost state,
//! passenger, age) and the F line the random fingerprints. The entity and level randoms are
//! seeded per case.
//!
//! The replay compares every field of the H and R lines. The F line's random values are not
//! compared: Plank follows Paper's shared entity random (the M11d ruling), so the pig's own
//! random of the oracle is not reproduced bit for bit even where the boost it draws matches.
//!
//! The golden text is the committed `ride_cases.txt` (copied from the verified two-run
//! capture; the raw capture lives off-repo).

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::print_stdout,
    reason = "test data, one fixture after the other, and the divergence report"
)]

use std::collections::BTreeMap;

/// One line's fields, in the golden's order.
type Fields = Vec<(String, String)>;
/// The R lines of one case: tick and fields.
type TickLines = Vec<(i32, Fields)>;

use plank_types::Vec3;

use super::boost_state_mut;
use crate::entity::EntityKind;
use crate::entity::mob::MobCtx;
use crate::entity::mob::spawn;
use crate::entity::mount::mount_player;
use crate::entity::players::PlayerPort;
use crate::entity::riding::RideInput;
use crate::loot::random::LegacyRandom;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

/// The fixture origin of the oracle world (`MobSupport.OX/OY/OZ`).
const OX: i32 = 64;
const OY: i32 = 64;
const OZ: i32 = 64;
/// The harness rider's entity id (any id works; it is not a level entity).
const PLAYER: i32 = 900;
/// The golden case text.
const CASES: &str = include_str!("../../ai/testdata/ride_cases.txt");

fn hx32(v: f32) -> String {
    format!("{:x}", v.to_bits())
}

fn hx64(v: f64) -> String {
    format!("{:x}", v.to_bits())
}

/// The `key=value` fields of a golden line after its prefix tokens.
fn fields(tokens: &[&str]) -> Vec<(String, String)> {
    tokens
        .iter()
        .filter_map(|token| token.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// One input window of the fixture: inclusive ticks and the bit flags (l 1, r 2, u 4, d 8,
/// s 16).
#[derive(Clone, Copy)]
struct Window {
    start: i32,
    end: i32,
    bits: u32,
}

/// What a case scripts.
struct Case {
    label: &'static str,
    mob: &'static str,
    start: (i32, i32, i32),
    yaw: f32,
    pitch: f32,
    item: Option<&'static str>,
    windows: Vec<Window>,
    jump: Option<(i32, i32)>,
    boost: Option<i32>,
    /// The golden H line's fields.
    head: Vec<(String, String)>,
    /// The golden R lines (tick, fields).
    ticks: Vec<(i32, Vec<(String, String)>)>,
}

/// Parses the committed case text into the cases.
fn cases() -> Vec<Case> {
    let mut heads: BTreeMap<String, Fields> = BTreeMap::new();
    let mut ticks: BTreeMap<String, TickLines> = BTreeMap::new();
    for line in CASES.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let tokens: Vec<&str> = line.split(' ').collect();
        let label = tokens[2].to_owned();
        match tokens[0] {
            "H" => {
                heads.insert(label, fields(&tokens[4..]));
            }
            "R" => {
                let tick: i32 = tokens[4].parse().unwrap();
                ticks
                    .entry(label)
                    .or_default()
                    .push((tick, fields(&tokens[5..])));
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    for (label, mob, start, yaw, item, windows, jump, boost) in [
        (
            "horse_jump",
            "horse",
            (6, 0, 8),
            -90.0_f32,
            None,
            vec![Window {
                start: 0,
                end: 40,
                bits: 4,
            }],
            Some((2, 90)),
            None,
        ),
        (
            "horse_jump_half",
            "horse",
            (6, 0, 8),
            -90.0_f32,
            None,
            vec![Window {
                start: 0,
                end: 40,
                bits: 4,
            }],
            Some((2, 45)),
            None,
        ),
        (
            "pig_boost",
            "pig",
            (6, 0, 14),
            0.0_f32,
            Some("carrot_on_a_stick"),
            vec![],
            None,
            Some(2),
        ),
        (
            "strider_boost",
            "strider",
            (6, 0, 20),
            0.0_f32,
            Some("warped_fungus_on_a_stick"),
            vec![],
            None,
            Some(2),
        ),
        (
            "camel_dash",
            "camel",
            (6, 0, 24),
            -90.0_f32,
            None,
            vec![Window {
                start: 0,
                end: 40,
                bits: 4,
            }],
            Some((2, 90)),
            None,
        ),
    ] {
        let label: &'static str = label;
        let head = heads.remove(label).unwrap_or_default();
        out.push(Case {
            label,
            mob,
            start,
            yaw,
            pitch: 0.0,
            item,
            windows,
            jump,
            boost,
            ticks: ticks.remove(label).unwrap_or_default(),
            head,
        });
    }
    out
}

/// The mob record of `id`.
fn mob_of(world: &MemoryWorld, id: i32) -> &crate::entity::mob::Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

/// The mob record of `id`, mutable.
fn mob_mut_of(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

/// The registry path of the type `id` (`minecraft:player` for a player port id).
fn type_path(
    world: &MemoryWorld,
    id: i32,
    players: &dyn crate::entity::players::PlayerPort,
) -> String {
    if players.living(id).is_some() {
        return "player".to_owned();
    }
    world
        .context_ref()
        .entities
        .get(id)
        .and_then(|e| u16::try_from(e.base.type_id).ok())
        .and_then(plank_data::entities::entity_type)
        .map_or("unknown", |ty| {
            ty.name.strip_prefix("minecraft:").unwrap_or(ty.name)
        })
        .to_owned()
}

/// The typed case mob in the world, as the oracle's `MobSupport.create` plus flags:
/// created by its constructor, at the fixture cell, facing `yaw`, persistent, saddled,
/// with its data synced and added.
fn place(world: &mut MemoryWorld, case: &Case) -> i32 {
    let (x, y, z) = case.start;
    let pos = Vec3::new(
        f64::from(OX + x) + 0.5,
        f64::from(OY + y),
        f64::from(OZ + z) + 0.5,
    );
    let type_id = crate::entity::types::type_id(&format!("minecraft:{}", case.mob)).unwrap();
    let mut entity = spawn::create(world, type_id, pos);
    entity.base.yaw = case.yaw;
    entity.base.old_yaw = case.yaw;
    entity.base.pitch = case.pitch;
    entity.base.old_pitch = case.pitch;
    if let EntityKind::Mob(mob) = &mut entity.kind {
        mob.mob.body.head_yaw = case.yaw;
        mob.mob.body.old_head_yaw = case.yaw;
        mob.mob.body.body_yaw = case.yaw;
        mob.mob.body.old_body_yaw = case.yaw;
        mob.mob.persistence_required = true;
        // The oracle tames a `TamableAnimal` before saddling it (the nautilus):
        // `setTame(true, true)` only flips the flag, it sets no owner.
        if let Some(base) = mob.species.nautilus_base_mut() {
            base.tame.tame = true;
        }
        mob.mob.equipment.set(
            plank_items::components::equippable::EquipmentSlot::Saddle,
            plank_items::ItemStack::of(
                plank_items::ItemId::from_name("minecraft:saddle").unwrap(),
                1,
            ),
        );
    }
    spawn::sync_data(&mut entity);
    let id = crate::entity::add_fresh_entity(world, entity);
    spawn::on_added(world, id);
    id
}

/// The input the harness applies at tick `t`: the player's `zza`, `xxa` and sprint.
fn input_at(case: &Case, t: i32) -> (f32, f32, bool) {
    let (mut xxa, mut zza, mut sprint) = (0.0_f32, 0.0_f32, false);
    for window in &case.windows {
        if t < window.start || t > window.end {
            continue;
        }
        if window.bits & 1 != 0 {
            xxa += 1.0;
        }
        if window.bits & 2 != 0 {
            xxa -= 1.0;
        }
        if window.bits & 4 != 0 {
            zza += 1.0;
        }
        if window.bits & 8 != 0 {
            zza -= 1.0;
        }
        if window.bits & 16 != 0 {
            sprint = true;
        }
    }
    (zza, xxa, sprint)
}

/// The replay of one case: our H line and R lines as field lists.
fn replay(case: &Case) -> (Fields, TickLines) {
    let mut world = MemoryWorld::new();
    // The oracle's flat stone base: one stone layer under the origin plane.
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 0..60 {
        for z in 0..40 {
            world.put(plank_types::BlockPos::new(OX + x, OY - 1, OZ + z), stone);
        }
    }
    // The water pool of the fixture (`fill 2 0 26 14 3 38 water`): the pig wades into it.
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    for x in 2..=14 {
        for y in 0..=3 {
            for z in 26..=38 {
                world.put(plank_types::BlockPos::new(OX + x, OY + y, OZ + z), water);
            }
        }
    }
    // The oracle's level has run for many ticks: the camel spawns long standing, not
    // midway through its first stand-up.
    world.set_game_time(1000);
    let id = place(&mut world, case);
    // The oracle removed every goal: the mob only has its physics, rider and leash.
    if let Some(ai) = mob_mut_of(&mut world, id).ai.as_mut() {
        ai.goals.goals.clear();
        ai.targets.goals.clear();
    }
    let hands = [
        case.item
            .and_then(|name| plank_items::ItemId::from_name(&format!("minecraft:{name}")))
            .unwrap_or(plank_items::ItemId::AIR),
        plank_items::ItemId::AIR,
    ];
    world.add_player(PlayerFacts {
        team: None,
        hands,
        ..PlayerFacts::standing(
            PLAYER,
            Vec3::new(f64::from(OX) + 6.5, 64.0, f64::from(OZ) + 14.5),
        )
    });
    let mut players = world.memory_players().clone();
    assert!(mount_player(&mut world, &mut players, PLAYER, id));
    *world.memory_players_mut() = players;
    world.context().entity_random = JavaRandom::new(0);
    world.context().random = LegacyRandom::new(12_648_430);

    let (base_x, base_y, base_z) = case.start;
    let head = vec![
        (
            "mob".to_owned(),
            format!("{}@{base_x},{base_y},{base_z}", case.mob),
        ),
        ("ticks".to_owned(), "200".to_owned()),
        ("seed".to_owned(), "0".to_owned()),
        ("lseed".to_owned(), "12648430".to_owned()),
        ("yaw".to_owned(), hx32(case.yaw)),
        ("pitch".to_owned(), hx32(case.pitch)),
        ("saddle".to_owned(), "1".to_owned()),
        ("item".to_owned(), case.item.unwrap_or("-").to_owned()),
        (
            "input".to_owned(),
            format!(
                "harness:{}",
                if case.windows.is_empty() {
                    "-".to_owned()
                } else {
                    "u:0-40".to_owned()
                }
            ),
        ),
        (
            "jump".to_owned(),
            format!(
                "harness:{}",
                case.jump
                    .map_or_else(|| "-".to_owned(), |(t, power)| format!("{t}:{power}"))
            ),
        ),
        (
            "boost".to_owned(),
            format!(
                "harness:{}",
                case.boost.map_or_else(|| "-".to_owned(), |t| t.to_string())
            ),
        ),
        ("mounted".to_owned(), "1".to_owned()),
        ("sim".to_owned(), "server-forced".to_owned()),
        (
            "dims".to_owned(),
            format!(
                "{}x{}",
                hx32(world.context_ref().entities.get(id).unwrap().base.width),
                hx32(world.context_ref().entities.get(id).unwrap().base.height)
            ),
        ),
        (
            "speedAttr".to_owned(),
            hx32(
                mob_of(&world, id)
                    .living
                    .attributes
                    .value("minecraft:movement_speed") as f32,
            ),
        ),
    ];

    let mut lines = Vec::new();
    for t in 0..=200 {
        lines.push((t, dump(&world, id, t)));
        if t == 200 {
            break;
        }
        let (zza, xxa, sprint) = input_at(case, t);
        let ride = RideInput {
            forward: zza > 0.0,
            backward: zza < 0.0,
            left: xxa < 0.0,
            right: xxa > 0.0,
            sprint,
            ..RideInput::default()
        };
        world.memory_players_mut().set_ride_input(PLAYER, ride);
        if let Some(player) = world.memory_players_mut().get_mut(PLAYER) {
            player.yaw = case.yaw;
            player.pitch = case.pitch;
        }
        if case.jump.is_some_and(|(at, _)| at == t) {
            let power = case.jump.unwrap().1;
            let mut players = world.memory_players().clone();
            {
                let mut cx = MobCtx {
                    world: &mut world,
                    players: &mut players,
                    id,
                };
                crate::entity::mob::kinds::on_player_jump(&mut cx, power);
            }
            *world.memory_players_mut() = players;
        }
        if case.boost == Some(t) {
            let context = world.context();
            let entity = context.entities.get_mut(id).unwrap();
            let EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("a mob");
            };
            assert!(
                boost_state_mut(mob)
                    .unwrap()
                    .boost(&mut context.entity_random)
            );
        }
        world.step(1);
    }
    (head, lines)
}

/// One `R` line's fields (`RideGolden.dump`).
fn dump(world: &MemoryWorld, id: i32, tick: i32) -> Vec<(String, String)> {
    let entity = world.context_ref().entities.get(id).unwrap();
    let base = &entity.base;
    let mob = mob_of(world, id);
    let players = world.memory_players();
    let player = players.living(PLAYER).unwrap();
    let ride = players.ride_input(PLAYER);
    let mut out = vec![
        (
            "pos".to_owned(),
            format!(
                "{},{},{}",
                hx64(base.pos.x),
                hx64(base.pos.y),
                hx64(base.pos.z)
            ),
        ),
        (
            "mot".to_owned(),
            format!(
                "{},{},{}",
                hx64(base.motion.x),
                hx64(base.motion.y),
                hx64(base.motion.z)
            ),
        ),
        (
            "rot".to_owned(),
            format!("{},{}", hx32(base.yaw), hx32(base.pitch)),
        ),
        ("spd".to_owned(), hx32(mob.mob.body.speed)),
        ("gnd".to_owned(), u8::from(base.on_ground).to_string()),
        (
            "in".to_owned(),
            format!(
                "{},{},{}",
                hx32(ride.zza()),
                hx32(ride.xxa()),
                u8::from(ride.sprint)
            ),
        ),
        (
            "py".to_owned(),
            format!("{},{}", hx32(player.yaw), hx32(player.pitch)),
        ),
        (
            "sad".to_owned(),
            u8::from(crate::entity::mob::saddle::is_saddled(mob)).to_string(),
        ),
        ("jmp".to_owned(), u8::from(mob.mob.body.jumping).to_string()),
        (
            "jp".to_owned(),
            if let Some(base) = mob.species.nautilus_base() {
                hx32(base.player_jump_pending_scale)
            } else {
                crate::entity::mob::kinds::camel::state(mob).map_or_else(
                    || {
                        crate::entity::mob::kinds::abstract_horse::with_horse(mob, |horse| {
                            hx32(horse.player_jump_pending_scale)
                        })
                        .unwrap_or_else(|| "-".to_owned())
                    },
                    |camel| hx32(camel.jump_pending),
                )
            },
        ),
        (
            "jc".to_owned(),
            if let Some(base) = mob.species.nautilus_base() {
                base.dash_cooldown.to_string()
            } else {
                crate::entity::mob::kinds::camel::state(mob)
                    .map_or_else(|| "-1".to_owned(), |camel| camel.dash_cooldown.to_string())
            },
        ),
        (
            "dash".to_owned(),
            if let Some(base) = mob.species.nautilus_base() {
                u8::from(base.dash).to_string()
            } else {
                crate::entity::mob::kinds::camel::state(mob).map_or_else(
                    || "-".to_owned(),
                    |camel| u8::from(camel.dashing).to_string(),
                )
            },
        ),
        (
            "bst".to_owned(),
            super::boost_state(mob).map_or_else(
                || "-/-".to_owned(),
                |boost| format!("{}/{}", u8::from(boost.boosting), boost.boost_time),
            ),
        ),
        (
            "pax".to_owned(),
            base.passenger_ids
                .first()
                .map_or_else(|| "-".to_owned(), |first| type_path(world, *first, players)),
        ),
        ("age".to_owned(), base.tick_count.to_string()),
    ];
    out.insert(0, ("_tick".to_owned(), tick.to_string()));
    out
}

/// The first field of a golden line our replay does not reproduce, as
/// `(case, tick, field, ours, golden)`, scanning tick by tick.
fn first_divergence(case: &Case) -> Option<(String, i32, String, String, String)> {
    let (our_head, our_ticks) = replay(case);
    for (key, golden) in &case.head {
        let ours = our_head
            .iter()
            .find(|(k, _)| k == key)
            .map_or_else(String::new, |(_, value)| value.clone());
        if &ours != golden {
            return Some((case.label.to_owned(), -1, key.clone(), ours, golden.clone()));
        }
    }
    for (tick, golden) in &case.ticks {
        let Some((_, ours)) = our_ticks.iter().find(|(t, _)| t == tick) else {
            return Some((
                case.label.to_owned(),
                *tick,
                "missing".to_owned(),
                String::new(),
                String::new(),
            ));
        };
        for (key, golden) in golden {
            let ours = ours
                .iter()
                .find(|(k, _)| k == key)
                .map_or_else(String::new, |(_, value)| value.clone());
            if &ours != golden {
                return Some((
                    case.label.to_owned(),
                    *tick,
                    key.clone(),
                    ours,
                    golden.clone(),
                ));
            }
        }
    }
    None
}

#[test]
fn m11d_rd_ride_replay_matches_the_oracle() {
    let mut lines = Vec::new();
    for case in cases() {
        match first_divergence(&case) {
            None => lines.push(format!("{}: full match", case.label)),
            Some((label, tick, field, ours, golden)) => {
                lines.push(format!(
                    "{label}: first divergence at tick {tick}: {field}: ours {ours}, oracle {golden}"
                ));
                // The lines around it, ours and the oracle's, for the physics hunt.
                let (_, our_ticks) = replay(&case);
                let from = (tick - 2).max(0);
                for t in from..=(tick + 3).min(200) {
                    if let Some((_, fields)) = our_ticks.iter().find(|(tick, _)| *tick == t) {
                        lines.push(format!("P {label} {t} {}", join(fields)));
                    }
                    if let Some((_, fields)) = case.ticks.iter().find(|(tick, _)| *tick == t) {
                        lines.push(format!("O {label} {t} {}", join(fields)));
                    }
                }
            }
        }
    }
    for line in &lines {
        println!("{line}");
    }
    assert!(
        lines.iter().all(|line| line.ends_with("full match")),
        "{}",
        lines.join("\n")
    );
}

/// A field list as the golden prints it.
fn join(fields: &[(String, String)]) -> String {
    fields
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(" ")
}
