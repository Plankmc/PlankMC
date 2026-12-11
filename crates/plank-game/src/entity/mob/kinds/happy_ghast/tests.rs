//! HG's happy ghast tests: the codec, the synched flags, the baby dimensions, the harness and
//! the riders, the ridden input, the still timeout and the `mobdata_d` lines.

#![allow(clippy::unwrap_used, reason = "test data")]
#![allow(clippy::float_cmp, reason = "exact constants compared in tests")]

use plank_types::Vec3;

use super::*;
use crate::entity::EntityKind;
use crate::entity::mob::Mob;
use crate::entity::mob::tests::{a_line, digest, spawn_line};
use crate::entity::riding::RideInput;
use crate::hooks::SpawnReason;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(64.5, 64.0, 64.5);
const PLAYER: i32 = 900;

fn world_with_ghast() -> (MemoryWorld, i32) {
    let mut world = MemoryWorld::new();
    let ghast = world.add_mob("minecraft:happy_ghast", AT);
    (world, ghast)
}

fn mob_in(world: &MemoryWorld, id: i32) -> &Mob {
    let entity = world.context_ref().entities.get(id).unwrap();
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("a mob");
    };
    mob
}

fn mob_in_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    let entity = world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a mob");
    };
    mob
}

fn harness_item() -> plank_items::ItemId {
    plank_items::ItemId::from_name("minecraft:white_harness").unwrap()
}

#[test]
fn m11d_hg_nbt_round_trips_the_still_timeout() {
    let nbt = plank_nbt::Compound::new().with("still_timeout", 7);
    let mut data = HappyGhastData::default();
    data.load(&nbt);
    assert_eq!(data.still_timeout, 7);
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("still_timeout"), Some(7));
    // Absent: 0, and the key is written back anyway (vanilla's putInt).
    let mut data = HappyGhastData::default();
    data.load(&plank_nbt::Compound::new());
    assert_eq!(data.still_timeout, 0);
    let mut out = plank_nbt::Compound::new();
    data.save(&mut out);
    assert_eq!(out.int("still_timeout"), Some(0));
}

#[test]
fn m11d_hg_syncs_the_still_and_leash_holder_flags() {
    let (world, ghast) = world_with_ghast();
    let type_id = world
        .context_ref()
        .entities
        .get(ghast)
        .unwrap()
        .base
        .type_id;
    let mut data = HappyGhastData::default();
    let mut synched = crate::entity::data::SynchedData::default();
    sync_data(type_id, &data, &mut synched);
    for name in ["IS_LEASH_HOLDER", "STAYS_STILL"] {
        assert_eq!(synched.get(index(type_id, name).unwrap()), None, "{name}");
    }
    data.leash_holder_time = 5;
    data.still_timeout = 3;
    sync_data(type_id, &data, &mut synched);
    for name in ["IS_LEASH_HOLDER", "STAYS_STILL"] {
        assert_eq!(
            synched.get(index(type_id, name).unwrap()),
            Some(&crate::entity::data::DataValue::Boolean(true)),
            "{name}"
        );
    }
}

#[test]
fn m11d_hg_baby_dimensions_are_the_type_scaled() {
    let type_id = crate::entity::types::type_id("minecraft:happy_ghast").unwrap();
    let species = Species::HappyGhast(HappyGhastData::default());
    let adult = crate::entity::mob::dimensions(type_id, &species, false);
    let baby = crate::entity::mob::dimensions(type_id, &species, true);
    assert_eq!(adult, (4.0, 4.0, 2.6));
    assert_eq!(baby.0, 4.0 * BABY_SCALE);
    assert_eq!(baby.1, 4.0 * BABY_SCALE);
    assert_eq!(baby.2, BABY_EYE_HEIGHT);
}

#[test]
fn m11d_hg_harness_equips_then_mounts() {
    let (mut world, ghast) = world_with_ghast();
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(64.5, 64.0, 70.0));
    facts.hands[0] = harness_item();
    world.add_player(facts);
    let mut players = world.memory_players().clone();
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        let result = interact(&mut cx, PLAYER, Hand::Main);
        assert_eq!(result, InteractionResult::Success(SwingSource::Client));
        let body = cx.mob().mob.equipment.get(EquipmentSlot::Body).clone();
        assert_eq!(body.item(), harness_item());
        assert_eq!(
            cx.mob().mob.drop_chances.get(EquipmentSlot::Body),
            2.0,
            "a guaranteed drop"
        );
    }
    // With the harness on, a right-click with an empty hand mounts the player.
    world.set_players(vec![PlayerFacts::standing(
        PLAYER,
        Vec3::new(64.5, 64.0, 70.0),
    )]);
    {
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: ghast,
        };
        let result = interact(&mut cx, PLAYER, Hand::Main);
        assert_eq!(result, InteractionResult::Pass);
        assert_eq!(cx.players.vehicle(PLAYER), Some(ghast));
    }
}

#[test]
fn m11d_hg_takes_four_riders() {
    assert!(can_add_passenger(0));
    assert!(can_add_passenger(3));
    assert!(!can_add_passenger(4));
    let (mut world, ghast) = world_with_ghast();
    for id in [901, 902, 903, 904] {
        world.add_player(PlayerFacts::standing(
            id,
            Vec3::new(64.5 + f64::from(id), 64.0, 64.5),
        ));
    }
    let mut players = world.memory_players().clone();
    for id in [901, 902, 903, 904] {
        assert!(crate::entity::mount::mount_player(
            &mut world,
            &mut players,
            id,
            ghast
        ));
    }
    world.add_player(PlayerFacts::standing(999, AT));
    players.add(PlayerFacts::standing(999, AT));
    assert!(!crate::entity::mount::mount_player(
        &mut world,
        &mut players,
        999,
        ghast
    ));
    let entity = world.context_ref().entities.get(ghast).unwrap();
    let seats: Vec<Vec3> = (0..4)
        .map(|index| passenger_attachment(entity, index).unwrap())
        .collect();
    assert_eq!(seats[0], Vec3::new(0.0, 4.0, 1.7));
    assert_eq!(seats[1], Vec3::new(-1.7, 4.0, 0.0));
    assert_eq!(seats[2], Vec3::new(0.0, 4.0, -1.7));
    assert_eq!(seats[3], Vec3::new(1.7, 4.0, 0.0));
}

#[test]
fn m11d_hg_ridden_input_reads_the_look() {
    let (mut world, ghast) = world_with_ghast();
    if let Some(data) = data_mut(mob_in_mut(&mut world, ghast)) {
        data.rider_pitch = 30.0;
    }
    let input = RideInput {
        forward: true,
        jump: true,
        ..RideInput::default()
    };
    let mob = mob_in(&world, ghast);
    let driven = ridden_input(mob, input);
    let flying = mob.living.attributes.value("minecraft:flying_speed");
    let pitch = 30.0_f32 * (std::f32::consts::PI / 180.0);
    let factor = f64::from(RIDDEN_INPUT_SCALE) * flying;
    assert_eq!(driven.x, 0.0);
    assert!((driven.z - f64::from(crate::util::mth::cos(pitch)) * factor).abs() < 1e-9);
    assert!(
        (driven.y - f64::from(-crate::util::mth::sin(pitch) + 0.5) * factor).abs() < 1e-9,
        "{driven:?}"
    );
    // Sneak pushes down.
    let down = ridden_input(
        mob,
        RideInput {
            sneak: true,
            ..RideInput::default()
        },
    );
    assert!(down.y < 0.0);
}

#[test]
fn m11d_hg_still_timeout_counts_down_after_the_grace() {
    let (mut world, ghast) = world_with_ghast();
    if let Some(data) = data_mut(mob_in_mut(&mut world, ghast)) {
        data.still_timeout = 10;
        data.was_baby = Some(false);
        data.passengers_seen = Some(0);
    }
    let mut players = world.memory_players().clone();
    for (time, expected) in [(30_i64, 10), (61, 9)] {
        world.set_game_time(time);
        #[allow(clippy::cast_possible_truncation, reason = "a small test tick")]
        let tick_count = time as i32;
        world
            .context()
            .entities
            .get_mut(ghast)
            .unwrap()
            .base
            .tick_count = tick_count;
        {
            let mut cx = MobCtx {
                world: &mut world,
                players: &mut players,
                id: ghast,
            };
            post_tick(&mut cx);
        }
        assert_eq!(
            data(mob_in(&world, ghast)).unwrap().still_timeout,
            expected,
            "at {time}"
        );
    }
}

#[test]
fn m11d_hg_player_above_forces_still() {
    let (mut world, ghast) = world_with_ghast();
    let top = world
        .context_ref()
        .entities
        .get(ghast)
        .map(|entity| entity.base.bounding_box()[4])
        .unwrap();
    world.add_player(PlayerFacts::standing(
        PLAYER,
        Vec3::new(64.5, top + 0.5, 64.5),
    ));
    let mut players = world.memory_players().clone();
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: ghast,
    };
    post_tick(&mut cx);
    assert_eq!(data(cx.mob()).unwrap().still_timeout, MAX_STILL_TIMEOUT);
}

#[test]
fn m11d_hg_leash_distances_are_the_ghast_ones() {
    let (world, ghast) = world_with_ghast();
    let mob = mob_in(&world, ghast);
    assert_eq!(crate::entity::mob::leash::elastic_distance(mob), 10.0);
    assert_eq!(crate::entity::mob::leash::snap_distance(mob), 16.0);
    assert!(crate::entity::mob::leash::supports_quad_leash_as_holder(
        mob
    ));
}

/// The committed M11d mob data digest.
const MOBDATA_D: &str = include_str!("../../../ai/testdata/mobdata_d.digest");

/// The happy ghast's `A`, `N` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_hg_mobdata_lines_match_the_oracle() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in MOBDATA_D.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"happy_ghast") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            ["N", path] => navigation_line(path),
            ["S", path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    "S",
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if digest(&line) != expected {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 20, "A, N and 18 S lines");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The oracle `N` line of a mob: its navigation's kind, evaluator, doors, float and the
/// maluses that differ from the type defaults.
fn navigation_line(path: &str) -> String {
    use std::fmt::Write;

    use crate::entity::ai::Navigator;
    use crate::entity::ai::path::types::PathType;

    let type_id = crate::entity::types::type_id(&format!("minecraft:{path}")).unwrap();
    let entity = crate::entity::mob::spawn::create(&mut MemoryWorld::new(), type_id, AT);
    let EntityKind::Mob(mob) = &entity.kind else {
        panic!("not a mob")
    };
    let nav = &mob.ai.as_ref().unwrap().navigation;
    let mut line = format!(
        "N {path} nav={} eval={} doors={}/{} float={} malus:",
        nav.kind.java_name(),
        nav.evaluator_name(),
        nav.can_open_doors(),
        nav.can_pass_doors(),
        nav.can_float(),
    );
    for path_type in PathType::ALL {
        let value = nav.maluses().get(path_type);
        if value.to_bits() != path_type.default_malus().to_bits() {
            let _ = write!(line, " {}={:x}", path_type.java_name(), value.to_bits());
        }
    }
    line
}
