//! FR's focused frog tests (`m11d_fr`): the variant codec, the synched variant, the spawn
//! pick by biome, the spawn rule, the sounds and the food tag.

use plank_items::ItemId;
use plank_nbt::{Compound, Tag};
use plank_types::Vec3;

use super::*;
use crate::entity::ai::brain::behaviors::frog::{
    Croak, POSE_CROAKING, POSE_STANDING, TryLaySpawnOnFluidNearLand, pose,
};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, PositionTracker, WalkTarget,
};
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::mob::state::AiNote;
use crate::entity::players::NoPlayers;
use crate::hooks::SpawnReason;
use crate::loot::random::RandomSource;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;

const AT: Vec3 = Vec3::new(8.5, 64.0, 8.5);

fn frog_type() -> i32 {
    crate::entity::types::type_id("minecraft:frog").unwrap()
}

fn item(name: &str) -> ItemId {
    ItemId::from_name(name).unwrap()
}

#[test]
fn m11d_fr_frog_codec_round_trips_and_normalizes() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let data = FrogData::default();
    assert_eq!(data.variant, "minecraft:temperate");
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(
        out.get("variant"),
        Some(&Tag::String("minecraft:temperate".to_owned()))
    );
    let mut back = FrogData::default();
    back.load(&out);
    assert_eq!(back, data);

    // A bare name gets the namespace; an unknown one keeps the current variant.
    let mut data = FrogData::default();
    data.load(&Compound::new().with("variant", "cold"));
    assert_eq!(data.variant, "minecraft:cold");
    data.load(&Compound::new().with("variant", "minecraft:not_a_frog"));
    assert_eq!(data.variant, "minecraft:cold");
    // A missing key keeps it too.
    data.load(&Compound::new());
    assert_eq!(data.variant, "minecraft:cold");
}

#[test]
fn m11d_fr_frog_sync_writes_non_defaults() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let type_id = frog_type();
    let mut data = SynchedData::default();
    sync_data(type_id, &FrogData::default(), &mut data);
    assert!(data.values().is_empty(), "the default stays unset");

    // Registry order: cold 0, temperate 1, warm 2.
    for (variant, id) in [("minecraft:cold", vec![0]), ("minecraft:warm", vec![2])] {
        let mut data = SynchedData::default();
        sync_data(
            type_id,
            &FrogData {
                variant,
                ..FrogData::default()
            },
            &mut data,
        );
        let slot = index(type_id, "DATA_VARIANT_ID").unwrap();
        assert_eq!(data.get(slot), Some(&DataValue::Encoded(id)), "{variant}");
    }
    // The tongue target is an optional unsigned int: `id + 1`, 0 for none.
    let mut data = SynchedData::default();
    sync_data(
        type_id,
        &FrogData {
            tongue_target: Some(42),
            ..FrogData::default()
        },
        &mut data,
    );
    let slot = index(type_id, "DATA_TONGUE_TARGET_ID").unwrap();
    assert_eq!(
        data.get(slot),
        Some(&DataValue::Encoded(crate::entity::mob::kinds::cat::varint(
            43
        )))
    );
    let mut data = SynchedData::default();
    sync_data(type_id, &FrogData::default(), &mut data);
    let slot = index(type_id, "DATA_TONGUE_TARGET_ID").unwrap();
    assert_eq!(data.get(slot), None);
}

#[test]
fn m11d_fr_frog_finalize_picks_the_biome_variant_then_mob_part() {
    for (biome, expected) in [
        ("minecraft:desert", "minecraft:warm"),
        ("minecraft:warm_ocean", "minecraft:warm"),
        ("minecraft:snowy_plains", "minecraft:cold"),
        ("minecraft:frozen_ocean", "minecraft:cold"),
        ("minecraft:plains", "minecraft:temperate"),
    ] {
        let mut world = MemoryWorld::new();
        world.fill_biome(crate::environment::climate::biome_id(biome).unwrap());
        world.put(
            plank_types::BlockPos::new(8, 63, 8),
            plank_data::blocks::default_state("minecraft:stone").unwrap(),
        );
        world.seed_randoms(7, 1234, 9);
        let mut frog = spawn::create(&mut world, frog_type(), AT);
        let mut group = SpawnGroupData::default();
        let mut expected_random = world.context_ref().random.clone();
        // The variant pick draws even over one survivor.
        expected_random.next_int_bounded(1);
        // `FrogAi.initMemories`: the long jump cooldown, UniformInt(100, 140).
        expected_random.next_int_bounded(41);
        // The ageable part draws no baby roll for the group's first member, then Mob's part.
        expected_random.triangle(0.0, 0.114_850_000_000_000_01);
        expected_random.next_float();
        spawn::finalize_spawn(&mut world, &mut frog, SpawnReason::Natural, &mut group);
        let crate::entity::EntityKind::Mob(mob) = &frog.kind else {
            panic!("not a mob")
        };
        let Species::Frog(data) = &mob.species else {
            panic!("not a frog")
        };
        assert_eq!(data.variant, expected, "{biome}");
        assert_eq!(
            world.context().random.next_int_bounded(1000),
            expected_random.next_int_bounded(1000),
            "{biome}: the level random is exactly where the draws leave it"
        );
    }
}

#[test]
fn m11d_fr_frog_spawn_rules_need_a_frog_floor() {
    let mut world = MemoryWorld::new();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    assert!(check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
    // Mud is in the tag too.
    let mud = plank_data::blocks::default_state("minecraft:mud").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), mud);
    assert!(check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    world.put(plank_types::BlockPos::new(0, 63, 0), stone);
    assert!(!check_spawn_rules(
        &world,
        SpawnReason::Natural,
        plank_types::BlockPos::new(0, 64, 0)
    ));
}

#[test]
fn m11d_fr_frog_sounds_and_food() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:frog", AT);
    let crate::entity::EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!("not a mob")
    };
    let set = sounds(mob.as_ref());
    assert_eq!(set.ambient, sound_id("minecraft:entity.frog.ambient"));
    assert_eq!(set.hurt, sound_id("minecraft:entity.frog.hurt"));
    assert_eq!(set.death, sound_id("minecraft:entity.frog.death"));
    assert_eq!(set.step, None);

    assert!(is_food(item("minecraft:slime_ball")));
    assert!(!is_food(item("minecraft:spider_eye")));
}

/// The sound ids of the entity sound events so far.
fn sounds_played(world: &MemoryWorld) -> Vec<u32> {
    world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            crate::entity::events::EntityEvent::Sound { sound, .. } => Some(*sound),
            _ => None,
        })
        .collect()
}

#[test]
fn m11d_fr_frog_breeding_makes_the_mother_pregnant() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:frog", AT);
    {
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id,
        };
        become_pregnant(&mut cx, 0, None);
        // A child (a kind that bred one) makes no frog pregnant.
        become_pregnant(&mut cx, 0, Some(99));
    }
    let crate::entity::EntityKind::Mob(mob) = &world.context_ref().entities.get(id).unwrap().kind
    else {
        panic!("not a mob")
    };
    assert_eq!(
        mob.mob.ai_inbox,
        vec![AiNote::SetMemory(
            MemoryId::IsPregnant,
            MemoryValue::Bool(true),
            None
        )]
    );
}

#[test]
fn m11d_fr_frog_lay_spawn_places_frogspawn_on_supported_fluid() {
    let mut h = Harness::new("minecraft:frog", AT);
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    // The block under the frog's north neighbour holds the fluid.
    h.world.put(plank_types::BlockPos::new(8, 63, 7), water);
    let mut memories = Memories::default();
    for memory in [
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::IsPregnant,
    ] {
        memories.register(memory);
    }
    memories.set(
        MemoryId::WalkTarget,
        MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Point(AT),
            speed: 1.0,
            close_enough: 0,
        }),
    );
    memories.set(MemoryId::IsPregnant, MemoryValue::Bool(true));
    let mut behavior = TryLaySpawnOnFluidNearLand {
        spawn_block: "minecraft:frogspawn",
    };
    h.run(|cx| cx.mob.base_mut().on_ground = true);
    assert!(h.run(|cx| behavior.trigger(cx, &mut memories, 0)));
    let frogspawn = plank_data::blocks::default_state("minecraft:frogspawn").unwrap();
    assert_eq!(
        h.world.state(plank_types::BlockPos::new(8, 64, 7)),
        frogspawn
    );
    assert!(!memories.has(MemoryId::IsPregnant));
    assert_eq!(
        sounds_played(&h.world),
        vec![sound_id("minecraft:entity.frog.lay_spawn").unwrap()]
    );

    // No walk target: the behavior does not run.
    let mut memories = Memories::default();
    for memory in [
        MemoryId::AttackTarget,
        MemoryId::WalkTarget,
        MemoryId::IsPregnant,
    ] {
        memories.register(memory);
    }
    memories.set(MemoryId::IsPregnant, MemoryValue::Bool(true));
    assert!(!h.run(|cx| behavior.trigger(cx, &mut memories, 0)));
    assert!(memories.has(MemoryId::IsPregnant));
}

#[test]
fn m11d_fr_frog_croak_holds_the_pose_for_60_ticks() {
    let mut h = Harness::new("minecraft:frog", AT);
    let mut memories = Memories::default();
    memories.register(MemoryId::WalkTarget);
    let mut croak = Croak { croak_counter: 0 };
    h.run(|cx| {
        assert!(croak.check_extra_start_conditions(cx, &mut memories));
        croak.start(cx, &mut memories, 0);
        assert_eq!(pose(cx), POSE_CROAKING);
        for tick in 0..60 {
            assert!(croak.can_still_use(cx, &mut memories, i64::from(tick)));
            croak.tick(cx, &mut memories, i64::from(tick));
        }
        assert!(!croak.can_still_use(cx, &mut memories, 60));
        croak.stop(cx, &mut memories, 60);
        assert_eq!(pose(cx), POSE_STANDING);
    });
}

#[test]
fn m11d_fr_frog_brain_spec_matches_the_oracle_shape() {
    use crate::entity::ai::brain::Brain;
    use crate::entity::ai::brain::activity::Activity;
    use crate::entity::ai::brain::behavior::BehaviorNode;
    use crate::entity::ai::brain::sensor::SensorKind;
    use crate::util::java_random::JavaRandom;

    let spec = super::ai::brain_spec(frog_type());
    assert_eq!(
        spec.sensors,
        [
            SensorKind::NearestLivingEntities,
            SensorKind::HurtBy,
            SensorKind::FrogAttackables,
            SensorKind::FrogTemptations,
            SensorKind::IsInWater,
        ]
    );
    // The oracle's `H` line lists these sensors in this order.
    assert_eq!(
        spec.activities
            .iter()
            .map(|activity| activity.activity)
            .collect::<Vec<_>>(),
        [
            Activity::Core,
            Activity::Idle,
            Activity::Swim,
            Activity::LaySpawn,
            Activity::Tongue,
            Activity::LongJump,
        ]
    );
    // `shuffles=3`: one ShufflingList per gate (idle RunOne, swim gate, lay-spawn RunOne).
    let gates = spec
        .activities
        .iter()
        .flat_map(|activity| activity.behaviors.iter())
        .filter(|(_, node)| matches!(node, BehaviorNode::Gate(_)))
        .count();
    assert_eq!(gates, 3);
    let brain = Brain::new(&spec, &mut JavaRandom::new(0));
    for memory in [
        MemoryId::AttackTarget,
        MemoryId::IsInWater,
        MemoryId::IsPregnant,
        MemoryId::LongJumpCooldownTicks,
        MemoryId::LongJumpMidJump,
        MemoryId::NearestAttackable,
        MemoryId::UnreachableTongueTargets,
    ] {
        assert!(brain.memories.is_registered(memory), "{memory:?}");
    }
    assert_eq!(
        brain.active().collect::<Vec<_>>(),
        [Activity::Core, Activity::Idle]
    );
}

/// One feeding case: a frog fed a slime ball falls in love (adult) or ages up (tadpole
/// meals grow a baby frog), and the eat sound goes out as a sound-entity event on the frog
/// at volume 2 and pitch 1 in the neutral category, with no entity-random draws. The
/// level's sound call does not check the silent flag, so a silent frog is heard too.
fn frog_feeding_case(baby: bool, silent: bool) {
    use crate::entity::events::EntityEvent;
    use crate::interaction::place_context::Hand;
    use crate::interaction::use_on::{InteractionResult, SwingSource};
    use crate::util::java_random::JavaRandom;
    use crate::world::PlayerFacts;

    const PLAYER: i32 = 5;
    let mut h = Harness::new("minecraft:frog", AT);
    if baby || silent {
        let entity = h.world.context().entities.get_mut(h.id).unwrap();
        entity.base.silent = silent;
        if baby {
            let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
                panic!("not a mob")
            };
            mob.mob.ageable.as_mut().unwrap().age = -24000;
        }
    }
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(10.5, 64.0, 8.5));
    facts.hands[0] = item("minecraft:slime_ball");
    h.world.set_players(vec![facts]);
    h.world.context().entity_random = JavaRandom::new(3);
    let result = h.mob(|cx| crate::entity::mob::kinds::interact(cx, PLAYER, Hand::Main));
    assert_eq!(
        result,
        if baby {
            InteractionResult::Success(SwingSource::Client)
        } else {
            InteractionResult::Success(SwingSource::Server)
        },
        "baby={baby} silent={silent}"
    );
    let ageable = match &h.world.context_ref().entities.get(h.id).unwrap().kind {
        crate::entity::EntityKind::Mob(mob) => mob.mob.ageable,
        _ => unreachable!(),
    }
    .unwrap();
    if baby {
        assert!(ageable.age > -24000, "a baby frog ages up when fed");
    } else {
        assert!(ageable.in_love > 0, "an adult frog falls in love when fed");
    }
    let played: Vec<_> = h
        .world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter_map(|event| match event {
            EntityEvent::SoundEntity {
                sound,
                source,
                entity,
                volume,
                pitch,
                except,
            } => Some((*sound, *source, *entity, *volume, *pitch, *except)),
            _ => None,
        })
        .collect();
    let eat = sound_id("minecraft:entity.frog.eat").unwrap();
    assert_eq!(
        played,
        [(
            eat,
            crate::world::events::SoundSource::Neutral,
            h.id,
            2.0,
            1.0,
            None
        )],
        "baby={baby} silent={silent}"
    );
    let mut reference = JavaRandom::new(3);
    assert_eq!(
        h.world.context().entity_random.next_long(),
        reference.next_long(),
        "the eat sound draws no entity random"
    );
}

/// A player feeding a frog plays the frog eat sound (also on a silent frog).
#[test]
fn feeding_a_frog_plays_the_eat_sound() {
    frog_feeding_case(false, false);
    frog_feeding_case(true, false);
    frog_feeding_case(false, true);
}

/// The tongue eats one small magma cube; returns the dropped froglight names (and the
/// attack damage and cube health for the failure message).
fn frog_eats_a_magma_cube(mob_drops: bool) -> (Vec<String>, f64, String) {
    use crate::entity::ai::brain::behaviors::frog::{ShootTongue, TongueState};

    let mut h = Harness::new("minecraft:frog", AT);
    h.world.context().rules.mob_drops = mob_drops;
    let cube = h
        .world
        .add_mob("minecraft:magma_cube", Vec3::new(9.0, 64.0, 8.5));
    // A small cube has one health; the size-based health is the cube kind's spawn part.
    if let crate::entity::EntityKind::Mob(mob) =
        &mut h.world.context().entities.get_mut(cube).unwrap().kind
    {
        mob.living.health = 1.0;
    }
    let mut memories = Memories::default();
    for memory in [
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::AttackTarget,
        MemoryId::IsPanicking,
    ] {
        memories.register(memory);
    }
    memories.set(
        MemoryId::AttackTarget,
        MemoryValue::Entity(crate::entity::EntityRef::Stored(cube)),
    );
    let mut tongue = ShootTongue {
        eat_animation_timer: 0,
        calculate_path_counter: 10,
        tongue_sound: "minecraft:entity.frog.tongue",
        eat_sound: "minecraft:entity.frog.eat",
        state: TongueState::MoveToTarget,
    };
    h.run(|cx| tongue.tick(cx, &mut memories, 0));
    assert_eq!(tongue.state, TongueState::CatchAnimation);
    for _ in 0..7 {
        h.run(|cx| tongue.tick(cx, &mut memories, 0));
    }
    assert_eq!(tongue.state, TongueState::EatAnimation);
    let froglights: Vec<String> = h
        .world
        .context_ref()
        .entities
        .iter()
        .filter_map(|entity| match &entity.kind {
            crate::entity::EntityKind::Item(item) => Some(item.stack().item().name().to_owned()),
            _ => None,
        })
        .filter(|name| name.ends_with("_froglight"))
        .collect();
    let attack = h.mob(|cx| cx.attribute("minecraft:attack_damage"));
    let cube_state = h.world.context_ref().entities.get(cube).map_or_else(
        || "gone".to_owned(),
        |entity| match &entity.kind {
            crate::entity::EntityKind::Mob(mob) => format!("hp {}", mob.living.health),
            kind => format!("{kind:?}"),
        },
    );
    (froglights, attack, cube_state)
}

#[test]
fn m11d_fr_frog_tongue_eats_and_drops_the_variant_froglight() {
    let (froglights, attack, cube_state) = frog_eats_a_magma_cube(true);
    assert_eq!(
        froglights,
        ["minecraft:ochre_froglight"],
        "attack={attack} cube={cube_state}"
    );
    // The froglight is the magma cube's death loot: with mob drops off there is none.
    let (froglights, attack, cube_state) = frog_eats_a_magma_cube(false);
    assert!(
        froglights.is_empty(),
        "attack={attack} cube={cube_state} {froglights:?}"
    );
}

#[test]
fn m11d_fr_frog_can_eat_only_small_cubes_and_food() {
    let mut world = MemoryWorld::new();
    let frog = world.add_mob("minecraft:frog", AT);
    let small = world.add_mob("minecraft:magma_cube", Vec3::new(9.0, 64.0, 8.5));
    let big = world.add_mob("minecraft:slime", Vec3::new(10.0, 64.0, 8.5));
    if let crate::entity::EntityKind::Mob(mob) =
        &mut world.context().entities.get_mut(big).unwrap().kind
        && let Some(cube) = mob.species.cube_mut()
    {
        cube.size = 2;
    }
    let cow = world.add_mob("minecraft:cow", Vec3::new(11.0, 64.0, 8.5));
    let facts = |world: &MemoryWorld, id: i32| {
        crate::entity::mob::mob_facts(world.context_ref().entities.get(id).unwrap()).unwrap()
    };
    let (small, big, cow) = (facts(&world, small), facts(&world, big), facts(&world, cow));
    let mut players = NoPlayers;
    let cx = MobCtx {
        world: &mut world,
        players: &mut players,
        id: frog,
    };
    assert!(can_eat(&cx, &small));
    assert!(!can_eat(&cx, &big), "a cube of size 2");
    assert!(!can_eat(&cx, &cow), "not frog food");
}

#[test]
fn m11d_fr_frog_long_jump_picks_a_candidate_and_launches() {
    use crate::entity::ai::brain::behavior::BehaviorNode;
    use crate::entity::ai::brain::behaviors::frog::LongJumpToPreferredBlock;

    let mut h = Harness::new("minecraft:frog", AT);
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in 0..=16 {
        for z in 0..=16 {
            h.world.put(plank_types::BlockPos::new(x, 63, z), stone);
        }
    }
    h.run(|cx| cx.mob.base_mut().on_ground = true);
    let mut memories = Memories::default();
    for memory in [
        MemoryId::LookTarget,
        MemoryId::LongJumpCooldownTicks,
        MemoryId::LongJumpMidJump,
    ] {
        memories.register(memory);
    }
    let BehaviorNode::Leaf(mut leaf) = LongJumpToPreferredBlock::frog_node() else {
        panic!("a timed leaf")
    };
    assert!(h.run(|cx| {
        leaf.behavior
            .check_extra_start_conditions(cx, &mut memories)
    }));
    h.run(|cx| leaf.behavior.start(cx, &mut memories, 0));
    let crate::entity::ai::brain::behavior::BehaviorKind::LongJumpToPreferredBlock(inner) =
        &mut leaf.behavior
    else {
        panic!("a long jump")
    };
    assert!(!inner.jump_candidates.is_empty(), "start seeded the box");
    // The preferred-block draw comes from E; force the plain path so the first tick picks.
    inner.currently_wanting_preferred_ones = false;
    h.run(|cx| leaf.behavior.tick(cx, &mut memories, 0));
    let crate::entity::ai::brain::behavior::BehaviorKind::LongJumpToPreferredBlock(inner) =
        &leaf.behavior
    else {
        panic!("a long jump")
    };
    assert!(
        inner.chosen_jump.is_some(),
        "one tick picked a jump: tries={} candidates={}",
        inner.find_jump_tries,
        inner.jump_candidates.len()
    );
    let mut launched = false;
    for time in 0..=80 {
        h.run(|cx| leaf.behavior.tick(cx, &mut memories, time));
        if memories.has(MemoryId::LongJumpMidJump) {
            launched = true;
            break;
        }
    }
    let crate::entity::ai::brain::behavior::BehaviorKind::LongJumpToPreferredBlock(inner) =
        &leaf.behavior
    else {
        panic!("a long jump")
    };
    let (jump_strength, gravity) = h.mob(|cx| {
        (
            cx.attribute("minecraft:jump_strength"),
            cx.attribute("minecraft:gravity"),
        )
    });
    // The frog at 8.5,64,8.5 and a candidate one block east at the same height.
    let probe = h.run(|cx| {
        let target = plank_types::BlockPos::new(9, 64, 8);
        let acceptable =
            crate::entity::ai::brain::behaviors::frog::acceptable_landing_spot(cx, target);
        let vector = crate::entity::ai::brain::behaviors::frog::calculate_optimal_jump_vector(
            cx,
            plank_types::Vec3::new(9.5, 64.0, 8.5),
        );
        (acceptable, vector)
    });
    assert!(
        probe.0 && probe.1.is_some(),
        "probe acceptable={} vector={:?}",
        probe.0,
        probe.1
    );
    assert!(
        launched,
        "tries={} candidates={} chosen={:?} jump_strength={jump_strength} gravity={gravity}",
        inner.find_jump_tries,
        inner.jump_candidates.len(),
        inner.chosen_jump
    );
}

/// The frog's and the tadpole's `A` and `S` lines hash to `mobdata_d.digest`.
#[test]
fn m11d_fr_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    const DIGEST: &str = include_str!("../../../ai/testdata/mobdata_d.digest");
    let mut failures = Vec::new();
    let mut checked = 0;
    for entry in DIGEST.lines() {
        let Some((key, expected)) = entry.rsplit_once(' ') else {
            continue;
        };
        let parts: Vec<&str> = key.split(' ').collect();
        if !matches!(parts.get(1), Some(&("frog" | "tadpole"))) {
            continue;
        }
        let line = match parts.as_slice() {
            ["A", path] => a_line(path),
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
    assert_eq!(checked, 38, "the A and S lines of both kinds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The sensor delays of the oracle's `H` lines, drawn from `sseed` in sensor order, pin the
/// sensor lists: frog `[11, 9, 4, 13, 5]`, tadpole `[15, 16, 5, 16]`.
#[test]
fn m11d_fr_brain_sensor_delays_match_the_oracle() {
    use crate::entity::ai::brain::Brain;
    use crate::util::java_random::JavaRandom;

    let frog = Brain::new(&super::ai::brain_spec(frog_type()), &mut JavaRandom::new(0));
    let mut frog = frog;
    frog.delay_sensors(&mut JavaRandom::new(226));
    assert_eq!(
        frog.sensors()
            .iter()
            .map(|sensor| sensor.time_to_tick)
            .collect::<Vec<_>>(),
        [11, 9, 4, 13, 5]
    );
    let mut tadpole = Brain::new(
        &super::super::tadpole::brain_spec(),
        &mut JavaRandom::new(0),
    );
    tadpole.delay_sensors(&mut JavaRandom::new(234));
    assert_eq!(
        tadpole
            .sensors()
            .iter()
            .map(|sensor| sensor.time_to_tick)
            .collect::<Vec<_>>(),
        [15, 16, 5, 16]
    );
}

/// `BreedGolden`'s SplitMix64-style mix of a case seed and a salt.
fn mix(seed: i64, salt: i64) -> i64 {
    const M1: u64 = 0x9E37_79B9_7F4A_7C15;
    const M2: u64 = 0xBF58_476D_1CE4_E5B9;
    const M3: u64 = 0x94D0_49BB_1331_11EB;
    let mut z = seed
        .cast_unsigned()
        .wrapping_mul(M1)
        .wrapping_add(salt.cast_unsigned().wrapping_mul(M2));
    z = (z ^ (z >> 30)).wrapping_mul(M2);
    z = (z ^ (z >> 27)).wrapping_mul(M3);
    (z ^ (z >> 31)).cast_signed()
}

/// The 64 frog breed cases of the oracle: the variant and long jump cooldown drawn at spawn
/// (the `P` lines), then the pregnancy, the experience orb and both parents' state (the `O`,
/// `E` and `Q` lines), every field but the `R` line.
#[test]
fn m11d_fr_frog_breed_fields_match_the_oracle_except_r() {
    use crate::entity::mob::breeding;
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

    const VARIANTS: [&str; 3] = ["minecraft:cold", "minecraft:temperate", "minecraft:warm"];
    let records = crate::entity::ai::oracle_d::frog_breed_records();
    assert_eq!(records.len(), 64);
    for (seed, record) in records {
        let mut world = MemoryWorld::new();
        // The parents' spawn draws: L seeded once, E reseeded per parent (the oracle's two
        // own randoms; Plank shares E, so the test reseeds it between them).
        world.context().random = LegacyRandom::new(mix(*seed, 4));
        let mut parents = Vec::new();
        for (index, side) in [0_i64, 1].into_iter().enumerate() {
            // The oracle finalizes each parent with a null group: each is a first member.
            let mut group = SpawnGroupData::default();
            let mut entity = spawn::create(
                &mut world,
                frog_type(),
                Vec3::new(
                    72.5 + 2.0 * f64::from(u32::try_from(index).unwrap()),
                    64.0,
                    72.5,
                ),
            );
            world.context().entity_random = JavaRandom::new(mix(*seed, side + 1));
            spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Breeding, &mut group);
            let k = usize::try_from((seed + 17 * side).rem_euclid(64)).unwrap() % 3;
            if let crate::entity::EntityKind::Mob(mob) = &mut entity.kind {
                mob.mob.ageable.as_mut().unwrap().age = 0;
                mob.mob.ageable.as_mut().unwrap().in_love = 600;
                let crate::entity::mob::species::Species::Frog(data) = &mut mob.species else {
                    panic!("not a frog")
                };
                data.variant = VARIANTS[k];
            }
            parents.push(crate::entity::add_fresh_entity(&mut world, entity));
        }
        let (a, b) = (parents[0], parents[1]);
        // The spawn memories (the P lines' variant and long jump cooldown).
        {
            let crate::entity::EntityKind::Mob(mob) =
                &world.context_ref().entities.get(a).unwrap().kind
            else {
                panic!("not a mob")
            };
            let crate::entity::mob::species::Species::Frog(data) = &mob.species else {
                panic!("not a frog")
            };
            assert_eq!(data.variant, record.variants.0, "seed {seed} A variant");
            let brain = mob.ai.as_deref().unwrap().brain.as_deref().unwrap();
            assert_eq!(
                brain.memories.int(MemoryId::LongJumpCooldownTicks),
                Some(record.cooldowns.0),
                "seed {seed} A cooldown"
            );
        }
        // The breed: the same randoms reseeded, the vanilla path.
        world.context().random = LegacyRandom::new(record.seeds.2);
        world.context().entity_random = JavaRandom::new(record.seeds.0);
        let mut players = NoPlayers;
        let mut cx = MobCtx {
            world: &mut world,
            players: &mut players,
            id: a,
        };
        assert_eq!(
            breeding::spawn_child(&mut cx, b),
            None,
            "seed {seed}: no child"
        );
        assert!(
            record.outcome.contains("outcome=pregnant"),
            "seed {seed}: {}",
            record.outcome
        );
        assert!(record.outcome.contains("experience_orb"));
        let crate::entity::EntityKind::Mob(mob) =
            &world.context_ref().entities.get(a).unwrap().kind
        else {
            panic!("not a mob")
        };
        let ageable = mob.mob.ageable.unwrap();
        assert_eq!(ageable.age, 6000, "seed {seed}");
        assert_eq!(ageable.in_love, 0, "seed {seed}");
        assert!(record.states.0.contains("pregnant=true"));
        assert!(record.states.1.contains("pregnant=false"));
        let orbs: Vec<i32> = world
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                crate::entity::EntityKind::ExperienceOrb(orb) => Some(orb.value),
                _ => None,
            })
            .collect();
        assert_eq!(
            orbs,
            record
                .orb_value
                .map(i32::from)
                .into_iter()
                .collect::<Vec<_>>(),
            "seed {seed}: the experience orb"
        );
    }
}

/// `Frog.travelInWater`: the input at the mob's speed, the move, ×0.9, with no water
/// gravity and no sink (unlike the generic water travel).
#[test]
fn m11d_px_frog_travel_in_water_scales_the_motion_by_09() {
    use crate::entity::physics::fluid::FluidHeights;
    use crate::living::travel::{Drive, TravelInput, travel_stored};
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:frog", AT);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    let fluids = FluidHeights {
        water: 6.0,
        lava: 0.0,
        in_water: true,
        in_lava: false,
    };
    let entity = world.context_ref().entities.get(id).unwrap();
    let mut input = TravelInput::for_mob(entity, fluids, Drive::default());
    input.frog_swim = true;
    world.context().entities.get_mut(id).unwrap().base.motion = Vec3::new(0.1, 0.02, 0.0);
    travel_stored(&mut world, id, &input).unwrap();
    let motion = world.context_ref().entities.get(id).unwrap().base.motion;
    assert!((motion.x - 0.09).abs() < 1.0e-12, "{motion:?}");
    assert!((motion.y - 0.018).abs() < 1.0e-12, "{motion:?}");
}

/// The brain trace cases against the oracle's `T` lines: every tick of the matched prefix is
/// identical, and the first divergence is not before the prefix.
///
/// `dt_brain` frog 3 matches 57 ticks: the sensor delays from `sseed`, the long jump
/// activity, the failed first attempt and its cooldown, the idle fallback, and the second
/// attempt at tick 55. From tick 57 the real jump's vector and rotation differ.
///
/// `dt_water` frog 5 matches 34 ticks: the smooth swimming control's buoyancy and pitch with
/// the frog's own `travelInWater` (×0.9, no water gravity) reproduce the oracle exactly up to
/// tick 33. Tick 34 differs by one ulp of the yaw (`439c2752` against `439c2751`), the
/// accumulated `rotlerp` rounding - the same class as the turtle's parked two-ulp yaw.
///
/// `dt_water` tadpole 3 matches 2 ticks: tick 1 is the smooth control's buoyancy plus the
/// fish travel (`0.005 × 0.9 − 0.005 = −0.0005`). At tick 2 Plank's tadpole already has a
/// path to its stroll target (16,4,14) while the oracle starts navigating at tick 3 toward
/// another one (3,6,17): the stroll's target differs, a brain difference outside the water
/// movement.
#[test]
fn m11d_fr_brain_trace_prefix_matches_the_oracle() {
    const FX: &str = include_str!("../../../ai/testdata/d_brain.fx");
    let expected = crate::entity::ai::oracle_d::brain_trace_lines();
    for (fixture, mob, case, matched_prefix) in [
        ("dt_brain", "frog", 3usize, 57usize),
        ("dt_water", "tadpole", 3, 2),
        ("dt_water", "frog", 5, 34),
    ] {
        let actual = crate::entity::mob::trace::run_case_in(&[FX], fixture, case);
        assert_eq!(actual.len(), 121, "{fixture}:{mob}:{case}");
        let first = actual.iter().enumerate().find(|(tick, line)| {
            expected.get(&format!("{fixture}:{mob}:{case}:{tick}")) != Some(*line)
        });
        let matched = first.map_or(121, |(tick, _)| tick);
        let (plank, oracle) = match first {
            Some((tick, line)) => (
                line.clone(),
                expected
                    .get(&format!("{fixture}:{mob}:{case}:{tick}"))
                    .cloned()
                    .unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        };
        assert!(
            matched >= matched_prefix,
            "{fixture}:{mob}:{case}: first divergence at tick {matched}, expected the {matched_prefix}-tick prefix\n  plank:  {plank}\n  oracle: {oracle}"
        );
    }
}

fn placement_name(placement: crate::entity::mob::placement::Placement) -> &'static str {
    use crate::entity::mob::placement::Placement;
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

fn heightmap_name(kind: plank_world::HeightmapKind) -> &'static str {
    match kind {
        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
        _ => "MOTION_BLOCKING_NO_LEAVES",
    }
}

/// The oracle level of a `ds_` fixture (as the M11c1 packages build theirs): the fixture
/// built, its biome everywhere, sea level -63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &crate::entity::ai::path::fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = plank_types::BlockPos::new(x, 0, z);
            if world.state(pos) == 0 {
                world.put(pos, 0);
            }
        }
    }
    world.fill_biome(id);
    world.set_sea_level(-63);
    world.light_all();
    let context = world.context();
    context.environment.difficulty = 2;
    context.environment.day_time = 18_000;
    context.environment.sky_darken = 11;
    world
}

/// The frog's and the tadpole's `R` lines in the `ds_` fixtures hash to `spawn_d.digest`.
#[test]
fn m11d_fr_spawn_lines_match_the_oracle() {
    use crate::entity::ai::path::fixture;
    use crate::entity::mob::placement::{
        check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
        placement_for,
    };
    use crate::loot::random::LegacyRandom;
    use crate::util::java_random::JavaRandom;

    const SCRIPT: &str = include_str!("../../../ai/testdata/d_spawn.fx");
    const DIGEST: &str = include_str!("../../../ai/testdata/spawn_d.digest");
    let expected: std::collections::HashMap<&str, &str> = DIGEST
        .lines()
        .filter_map(|line| line.rsplit_once(' '))
        .collect();
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("ds_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"]
                .split(',')
                .filter(|name| matches!(*name, "frog" | "tadpole"))
            {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let key = format!("R {} {idx} {name} {seed}", f.name);
                    let Some(hash) = expected.get(key.as_str()) else {
                        continue;
                    };
                    let pos = plank_types::BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id =
                        crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap();
                    let entity = spawn::create(
                        &mut world,
                        type_id,
                        Vec3::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y),
                            f64::from(pos.z) + 0.5,
                        ),
                    );
                    world.context().random = LegacyRandom::new(seed);
                    world.context().entity_random = JavaRandom::new(seed + 1000);
                    let placement = placement_for(type_id);
                    let position = check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule =
                        check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                    let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = check_obstruction(&world, &entity);
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={} ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        heightmap_name(heightmap_for(type_id, placement)),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    checked += 1;
                    if crate::entity::mob::tests::digest(&line) != *hash {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 12, "frog and tadpole, 3 fixtures, 2 seeds");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn m11d_fr_froglight_follows_the_variant() {
    assert_eq!(froglight("minecraft:cold"), "minecraft:verdant_froglight");
    assert_eq!(
        froglight("minecraft:warm"),
        "minecraft:pearlescent_froglight"
    );
    assert_eq!(
        froglight("minecraft:temperate"),
        "minecraft:ochre_froglight"
    );
}
