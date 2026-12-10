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
        ("minecraft:snowy_plains", "minecraft:cold"),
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
