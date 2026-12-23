//! Camel husk tests (M11c1 MR): the camel base, the husk's jockey roll and the oracle lines.

use plank_types::{BlockPos, ChunkPos, Vec3};

use super::super::super::species::Species;
use super::super::camel::{self, CamelState};
use crate::entity::index::Visibility;
use crate::entity::mob::Mob;
use crate::entity::mob::spawn::{self, SpawnGroupData, ZombieGroup};
use crate::entity::{Entity, EntityKind};
use crate::hooks::SpawnReason;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn world() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let sand = plank_data::blocks::default_state("minecraft:sand").unwrap();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, 63, z), sand);
        }
    }
    world
        .context()
        .entities
        .set_chunk_level(ChunkPos::new(0, 0), Visibility::Ticking);
    world
}

fn type_of(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn entity(world: &MemoryWorld, id: i32) -> &Entity {
    world.context_ref().entities.get(id).unwrap()
}

fn mob(world: &MemoryWorld, id: i32) -> &Mob {
    match &entity(world, id).kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("a mob"),
    }
}

fn camel_of(world: &MemoryWorld, id: i32) -> CamelState {
    camel::state(mob(world, id)).cloned().unwrap()
}

#[test]
fn a_camel_husk_is_a_monster_category_animal_that_never_breeds() {
    let mut world = world();
    let id = world.add_mob("minecraft:camel_husk", AT);
    let husk = mob(&world, id);
    assert!(husk.species.has_runtime_codec());
    assert!(husk.species.is_ageable());
    assert!(!husk.species.is_monster(), "an `Animal`");
    assert!(!husk.species.despawns_in_peaceful());
    assert!(!husk.species.can_be_a_baby());
    assert!(!husk.is_baby());
    assert!(!super::super::can_fall_in_love(husk));
    assert_eq!(
        super::super::remove_when_far_away(&husk.species, false, 0),
        Some(true)
    );
    assert!((super::super::max_head_yaw(husk) - 30.0).abs() < f32::EPSILON);
    let sounds = super::sounds(husk, type_of("camel_husk"));
    assert_eq!(
        sounds.ambient,
        crate::entity::mob::sounds::sound_id("minecraft:entity.camel_husk.ambient")
    );
    assert!(super::is_food(
        plank_items::ItemId::from_name("minecraft:rabbit_foot").unwrap()
    ));
    // A player's interaction makes it persistent.
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let _ = super::interact(&mut cx, 1, crate::interaction::place_context::Hand::Main);
    assert!(mob(&world, id).mob.persistence_required);
}

#[test]
fn the_camel_husk_saves_its_horse_and_pose_keys_and_loads_a_sitting_pose() {
    let mut world = world();
    let id = world.add_mob("minecraft:camel_husk", AT);
    let mut out = plank_nbt::Compound::new();
    mob(&world, id).species.save(&mut out);
    assert_eq!(out.boolean("Tame"), Some(true), "a camel is always tamed");
    assert_eq!(out.boolean("EatingHaystack"), Some(false));
    assert_eq!(out.boolean("Bred"), Some(false));
    assert_eq!(out.int("Temper"), Some(0));
    assert_eq!(out.long("LastPoseTick"), Some(0));
    let mut encoded = plank_nbt::Compound::new();
    crate::entity::mob::nbt::encode(&mut encoded, &entity(&world, id).base, mob(&world, id));
    assert!(encoded.int("Age").is_none(), "never a baby: no age keys");
    assert_eq!(encoded.int("InLove"), Some(0));

    let mut loaded = Species::for_type(type_of("camel_husk"));
    let mut stored = plank_nbt::Compound::new();
    stored.insert("LastPoseTick", -40_i64);
    stored.insert("Temper", 7);
    loaded.load(&stored);
    let Species::CamelHusk(data) = &loaded else {
        panic!("a camel husk");
    };
    assert!(data.camel.sitting());
    assert_eq!(data.camel.temper, 7);
    let (w, h, eye) = crate::entity::mob::dimensions(type_of("camel_husk"), &loaded, false);
    assert_eq!((w, h, eye), (1.7, 2.375 - 1.43, 0.845));
}

#[test]
fn a_sitting_camel_refuses_to_walk_and_stands_up_when_sent_somewhere() {
    let mut world = world();
    let id = world.add_mob("minecraft:camel_husk", AT);
    world.step(50);
    // Sitting since long ago.
    if let Species::CamelHusk(data) = &mut mob_mut(&mut world, id).species {
        data.camel.last_pose_tick = -1;
    }
    let time = world.game_time();
    assert!(camel::refuses_to_move(mob(&world, id), time));
    assert!(camel::refuse_travel(mob(&world, id), true, time));
    assert!(!camel::refuse_travel(mob(&world, id), false, time));
    // A wanted position stands it up (with the stand sound).
    let mut moves = crate::entity::ai::control::MoveControl::default();
    moves.set_wanted_position(12.5, 64.0, 8.5, 1.0);
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    camel::move_control_tick(&mut cx, &moves);
    let state = camel_of(&world, id);
    assert!(!state.sitting());
    assert_eq!(state.last_pose_tick, time);
    assert!(state.in_pose_transition(time), "standing up for 52 ticks");
    assert!((entity(&world, id).base.height - 2.375).abs() < f32::EPSILON);
}

#[test]
fn a_hurt_camel_stands_up_at_once() {
    let mut world = world();
    let id = world.add_mob("minecraft:camel_husk", AT);
    if let Species::CamelHusk(data) = &mut mob_mut(&mut world, id).species {
        data.camel.last_pose_tick = -1;
    }
    let mut players = crate::entity::players::NoPlayers;
    let mut cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id,
    };
    let outcome = crate::living::damage::HurtOutcome {
        hurt: true,
        ..Default::default()
    };
    camel::on_hurt(&mut cx, &outcome);
    let time = world.game_time();
    let state = camel_of(&world, id);
    assert!(!state.sitting());
    assert!(!state.in_pose_transition(time.max(53)));
}

#[test]
fn a_husk_controls_its_camel_husk_and_a_parched_rides_behind() {
    let mut world = world();
    let camel_id = world.add_mob("minecraft:camel_husk", AT);
    // Past the standing-up transition of a fresh camel.
    world.step(60);
    let husk = world.add_mob("minecraft:husk", AT);
    let parched = world.add_mob("minecraft:parched", AT);
    let third = world.add_mob("minecraft:husk", AT);
    let fourth = world.add_mob("minecraft:husk", AT);
    assert!(crate::entity::mount::mount(&mut world, husk, camel_id));
    assert!(crate::entity::mount::mount(&mut world, parched, camel_id));
    assert!(crate::entity::mount::mount(&mut world, third, camel_id));
    assert!(
        !crate::entity::mount::mount(&mut world, fourth, camel_id),
        "three at most"
    );
    assert_eq!(
        crate::entity::mount::controlling_passenger(&world, camel_id),
        Some(husk)
    );
    let mut players = crate::entity::players::NoPlayers;
    let cx = crate::entity::mob::MobCtx {
        world: &mut world,
        players: &mut players,
        id: camel_id,
    };
    assert!(camel::is_mob_controlled(&cx));
    // The driver sits at the front, the others behind, at the standing body anchor.
    world.context().entities.get_mut(camel_id).unwrap().base.yaw = 0.0;
    let at = entity(&world, camel_id).base.pos;
    crate::entity::mount::position_rider(&mut world, camel_id, husk);
    crate::entity::mount::position_rider(&mut world, camel_id, parched);
    let anchor = f64::from(2.375_f32) - 0.375;
    let rider = entity(&world, husk).base.pos;
    let behind = entity(&world, parched).base.pos;
    assert!((rider.z - (at.z + 0.5)).abs() < 1e-6, "{rider:?}");
    assert!(
        (behind.z - (at.z + f64::from(-0.7_f32))).abs() < 1e-6,
        "{behind:?}"
    );
    assert!((rider.y - (at.y + anchor - f64::from(0.7_f32))).abs() < 1e-6);
    assert!((behind.y - (at.y + anchor - f64::from(0.7_f32))).abs() < 1e-6);
}

/// A natural husk finalized at `AT` with level seed `seed` and a zombie group (the camel husk
/// roll runs). The world and the husk record (not added).
fn natural_husk(seed: i64) -> (MemoryWorld, Entity) {
    let mut world = world();
    world.seed_randoms(seed, seed, 2);
    let mut husk = spawn::create(&mut world, type_of("husk"), AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup::default()),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut world, &mut husk, SpawnReason::Natural, &mut group);
    (world, husk)
}

#[test]
fn a_natural_husk_rolls_a_camel_husk_jockey_with_a_parched_behind() {
    let (mut world, husk) = (0..400)
        .map(natural_husk)
        .find(|(world, _)| world.context_ref().entities.iter().count() > 0)
        .expect("a seed below 400 rolls the camel husk");
    let husk_id = husk.base.id;
    let ids: Vec<i32> = world
        .context_ref()
        .entities
        .iter()
        .map(|e| e.base.id)
        .collect();
    assert_eq!(ids.len(), 2, "the camel husk and the parched");
    let camel_id = husk.base.vehicle.expect("the husk rides");
    let camel = entity(&world, camel_id);
    assert_eq!(camel.base.type_id, type_of("camel_husk"));
    let parched = camel.base.passenger_ids[1];
    assert_eq!(camel.base.passenger_ids, vec![husk_id, parched]);
    assert_eq!(entity(&world, parched).base.type_id, type_of("parched"));
    assert_eq!(entity(&world, parched).base.vehicle, Some(camel_id));
    let EntityKind::Mob(husk_mob) = &husk.kind else {
        panic!("a mob");
    };
    assert_eq!(
        husk_mob
            .mob
            .equipment
            .get(plank_items::components::equippable::EquipmentSlot::Mainhand)
            .item(),
        plank_items::ItemId::from_name("minecraft:iron_spear").unwrap()
    );
    // Added with its rider: the husk controls the camel once it is in the level.
    let added = spawn::add_mob(&mut world, husk, SpawnReason::Natural).unwrap();
    assert_eq!(
        crate::entity::mount::controlling_passenger(&world, camel_id),
        Some(added)
    );
    // A spawn egg's (or a command's) husk never rolls.
    let mut world = self::world();
    let mut husk = spawn::create(&mut world, type_of("husk"), AT);
    let mut group = SpawnGroupData {
        zombie: Some(ZombieGroup::default()),
        ..SpawnGroupData::default()
    };
    spawn::finalize_spawn(&mut world, &mut husk, SpawnReason::Command, &mut group);
    assert_eq!(world.context_ref().entities.iter().count(), 0);
}

/// The camel husk's `A` and `S` lines hash to `mobdata_c1.digest`.
#[test]
fn m11c1_mr_camel_husk_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = crate::entity::ai::oracle_c1::entries(crate::entity::ai::oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if parts.get(1) != Some(&"camel_husk") {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
            [tag @ ("S" | "P"), path, difficulty, seed] => {
                let level = match *difficulty {
                    "easy" => 1,
                    "normal" => 2,
                    _ => 3,
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    SpawnReason::Natural,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert!(checked >= 19, "the A line and the S lines ({checked})");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn only_an_accepted_hit_posts_the_camels_entity_action() {
    let source = crate::living::damage::DamageSource::of("minecraft:generic");
    for name in ["minecraft:camel", "minecraft:camel_husk"] {
        let mut world = world();
        world.listen(BlockPos::new(8, 64, 8), 16);
        let id = world.add_mob(name, AT);
        let invulnerable = world.add_mob(name, AT);
        world
            .context()
            .entities
            .get_mut(invulnerable)
            .unwrap()
            .base
            .invulnerable = true;
        world.take_game_events();
        let hit = |world: &mut MemoryWorld, id: i32| {
            crate::entity::mob::living::hurt_stored(world, id, &source, 1.0);
            world
                .take_game_events()
                .iter()
                .filter(|post| post.event == crate::world::game_event::GameEvent::ENTITY_ACTION)
                .count()
        };
        assert_eq!(hit(&mut world, id), 1, "{name}");
        assert_eq!(hit(&mut world, id), 0, "{name}: inside the cooldown");
        assert_eq!(hit(&mut world, invulnerable), 0, "{name}: invulnerable");
    }
}

/// Both camels path over a fence line: a node on the far side is reached
/// (`setCanWalkOverFences`).
#[test]
fn camels_path_over_a_fence_line() {
    use crate::entity::ai::Navigator;
    for name in ["minecraft:camel", "minecraft:camel_husk"] {
        let mut h = crate::entity::ai::test_support::Harness::new(name, Vec3::new(4.5, 64.0, 8.5));
        let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
        let fence = plank_data::blocks::block_of_state(
            plank_data::blocks::default_state("minecraft:oak_fence").unwrap(),
        )
        .unwrap()
        .state_with(&[
            ("east", "false"),
            ("north", "true"),
            ("south", "true"),
            ("waterlogged", "false"),
            ("west", "false"),
        ])
        .unwrap();
        for x in -4..=24 {
            for z in -16..=32 {
                h.world.put(BlockPos::new(x, 63, z), stone);
            }
        }
        for z in -16..=32 {
            h.world.put(BlockPos::new(8, 64, z), fence);
        }
        let id = h.id;
        let entity = h.world.context().entities.get_mut(id).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
            panic!("not a mob");
        };
        entity.base.on_ground = true;
        let mut navigation = std::mem::take(&mut mob.ai.as_mut().unwrap().navigation);
        let end = h.run(|cx| {
            navigation
                .create_path_to_pos(cx.mob, BlockPos::new(13, 64, 8), 0)
                .and_then(|path| path.end_node().map(|node| node.x))
        });
        assert_eq!(end, Some(13), "{name}");
    }
}
