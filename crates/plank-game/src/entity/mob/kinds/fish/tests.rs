//! FI's fish tests: the codec and synched data, the constructor and finalize draws, schools,
//! the flop, the air, the movement, buckets, despawning and spawn placement.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use std::f32::consts::TAU;
use std::sync::Arc;

use plank_items::ItemId;
use plank_items::components::{ComponentType, ComponentValue};
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::spawn::{self, SpawnGroupData};
use crate::entity::mob::species::{SalmonSize, TropicalFishData};
use crate::entity::nbt::{Decoded, decode_with, encode};
use crate::entity::players::NoPlayers;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{HookId, SpawnReason};
use crate::loot::random::LegacyRandom;
use crate::util::uuid::insecure_uuid;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const PLAYER: i32 = 900;

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn mob(world: &MemoryWorld, id: i32) -> &Mob {
    match &world.context_ref().entities.get(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

fn mob_mut(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => unreachable!(),
    }
}

/// A water box from (0, 0, 0) to (15, 7, 15) over stone.
fn tank() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in 0..16 {
        for z in 0..16 {
            world.put(BlockPos::new(x, -1, z), state("stone"));
            for y in 0..8 {
                world.put(BlockPos::new(x, y, z), state("water"));
            }
        }
    }
    world
}

// =============================================================================================
// Codec, synched data, dimensions
// =============================================================================================

/// The species keys round-trip; a salmon's size and a pufferfish's puff set the box; an
/// unknown size name is medium and a puff state above 2 is clamped.
#[test]
fn codec_round_trips_and_sets_the_box() {
    let mut world = MemoryWorld::new();
    let salmon = world.add_mob("minecraft:salmon", Vec3::new(0.5, 0.0, 0.5));
    if let Species::Salmon(data) = &mut mob_mut(&mut world, salmon).species {
        data.size = SalmonSize::Large;
        data.from_bucket = true;
    }
    let entity = world.context_ref().entities.get(salmon).unwrap().clone();
    let nbt = encode(&entity).unwrap();
    assert_eq!(nbt.string("type"), Some("large"));
    assert_eq!(nbt.boolean("FromBucket"), Some(true));
    let mut e = JavaRandom::new(3);
    let Decoded::Record(loaded) = decode_with(&nbt, &mut e) else {
        panic!("not a record");
    };
    let EntityKind::Mob(loaded_mob) = &loaded.kind else {
        panic!("not a mob")
    };
    assert_eq!(loaded_mob.species, mob(&world, salmon).species);
    let info = crate::entity::types::info(ty("salmon")).unwrap();
    assert_eq!(loaded.base.width, info.width * 1.5);
    assert_eq!(loaded.base.height, info.height * 1.5);

    let mut odd = nbt.clone();
    odd.insert("type", "huge");
    let Decoded::Record(medium) = decode_with(&odd, &mut e) else {
        panic!();
    };
    match &medium.kind {
        EntityKind::Mob(m) => assert!(matches!(
            &m.species,
            Species::Salmon(s) if s.size == SalmonSize::Medium
        )),
        _ => panic!(),
    }

    let puffer = world.add_mob("minecraft:pufferfish", Vec3::new(2.5, 0.0, 0.5));
    let mut nbt = encode(world.context_ref().entities.get(puffer).unwrap()).unwrap();
    assert_eq!(nbt.int("PuffState"), Some(0));
    nbt.insert("PuffState", 7);
    let Decoded::Record(full) = decode_with(&nbt, &mut e) else {
        panic!();
    };
    let info = crate::entity::types::info(ty("pufferfish")).unwrap();
    assert_eq!(full.base.width, info.width);
    match &full.kind {
        EntityKind::Mob(m) => {
            assert!(matches!(&m.species, Species::Pufferfish(p) if p.puff_state == 2));
        }
        _ => panic!(),
    }
    // A fresh pufferfish is small: half the type's box.
    let small = world.context_ref().entities.get(puffer).unwrap();
    assert_eq!(small.base.width, info.width * 0.5);

    let tropical = world.add_mob("minecraft:tropical_fish", Vec3::new(4.5, 0.0, 0.5));
    if let Species::TropicalFish(data) = &mut mob_mut(&mut world, tropical).species {
        data.variant = 118_293_505;
    }
    let nbt = encode(world.context_ref().entities.get(tropical).unwrap()).unwrap();
    assert_eq!(nbt.int("Variant"), Some(118_293_505));
    assert_eq!(nbt.boolean("FromBucket"), Some(false));
}

/// The synched values: `FROM_BUCKET` and the species' value, unset while at their defaults.
#[test]
fn synched_data() {
    use crate::entity::data::{DataValue, SynchedData, index};
    let salmon = ty("salmon");
    let mut data = SynchedData::default();
    let mut species = Species::for_type(salmon);
    sync_data(salmon, &species, &mut data);
    assert_eq!(data.get(index(salmon, "DATA_TYPE").unwrap()), None);
    assert_eq!(data.get(index(salmon, "FROM_BUCKET").unwrap()), None);
    if let Species::Salmon(s) = &mut species {
        s.size = SalmonSize::Small;
        s.from_bucket = true;
    }
    sync_data(salmon, &species, &mut data);
    assert_eq!(
        data.get(index(salmon, "DATA_TYPE").unwrap()),
        Some(&DataValue::Int(0))
    );
    assert_eq!(
        data.get(index(salmon, "FROM_BUCKET").unwrap()),
        Some(&DataValue::Boolean(true))
    );
    let tropical = ty("tropical_fish");
    let mut data = SynchedData::default();
    let species = Species::TropicalFish(TropicalFishData {
        variant: 67_371_009,
        ..TropicalFishData::default()
    });
    sync_data(tropical, &species, &mut data);
    assert_eq!(
        data.get(index(tropical, "DATA_ID_TYPE_VARIANT").unwrap()),
        Some(&DataValue::Int(67_371_009))
    );
}

// =============================================================================================
// Constructor and finalize draws
// =============================================================================================

/// D5: a schooling fish's constructor draws the UUID, the yaw, then its flock follow delay
/// (`reducedTickDelay(200 + nextInt(200) % 20)`); a pufferfish only the UUID and the yaw.
#[test]
fn constructor_draws_the_flock_delay() {
    for (name, schooling) in [
        ("cod", true),
        ("salmon", true),
        ("tropical_fish", true),
        ("pufferfish", false),
    ] {
        let mut e = JavaRandom::new(41);
        let entity = spawn::construct(1, ty(name), Vec3::ZERO, &mut e);
        let mut mirror = JavaRandom::new(41);
        assert_eq!(entity.base.uuid, insecure_uuid(&mut mirror), "{name}");
        let yaw = mirror.next_float() * TAU;
        assert_eq!(entity.base.yaw.to_bits(), yaw.to_bits(), "{name}");
        if schooling {
            let delay = reduced_tick_delay(200 + mirror.next_int(200) % 20);
            let EntityKind::Mob(m) = &entity.kind else {
                panic!()
            };
            let goal =
                m.ai.as_deref()
                    .unwrap()
                    .goals
                    .goals
                    .iter()
                    .find_map(|g| match &g.goal {
                        GoalKind::Fish(FishGoal::FollowLeader(goal)) => Some(goal.next_start_tick),
                        _ => None,
                    });
            assert_eq!(goal, Some(delay), "{name}");
        }
        assert_eq!(e.next_long(), mirror.next_long(), "{name}: E after");
    }
}

/// The goals in insertion order.
#[test]
fn goals_in_insertion_order() {
    let names = |name: &str| {
        let mut world = MemoryWorld::new();
        let id = world.add_mob(&format!("minecraft:{name}"), Vec3::ZERO);
        mob(&world, id)
            .ai
            .as_deref()
            .unwrap()
            .goals
            .goals
            .iter()
            .map(|g| (g.priority, g.goal.java_name()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names("cod"),
        [
            (0, "PanicGoal"),
            (2, "AvoidEntityGoal"),
            (4, "FishSwimGoal"),
            (5, "FollowFlockLeaderGoal"),
        ]
    );
    assert_eq!(
        names("pufferfish"),
        [
            (0, "PanicGoal"),
            (2, "AvoidEntityGoal"),
            (4, "FishSwimGoal"),
            (1, "PufferfishPuffGoal"),
        ]
    );
}

/// A group's first fish leads; the next ones follow it (the leader's school grows); a common
/// tropical variant is the group's, drawn once from `L`.
#[test]
fn finalize_groups_schools_and_shares_the_common_variant() {
    let mut world = tank();
    world.seed_randoms(1, 0, 2);
    let mut group = SpawnGroupData::default();
    let mut ids = Vec::new();
    for i in 0..3 {
        let mut entity = spawn::create(
            &mut world,
            ty("tropical_fish"),
            Vec3::new(2.5 + f64::from(i), 1.0, 2.5),
        );
        spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Natural, &mut group);
        ids.push(spawn::add_mob(&mut world, entity, SpawnReason::Natural).unwrap());
    }
    let variants: Vec<i32> = ids
        .iter()
        .map(|&id| match &mob(&world, id).species {
            Species::TropicalFish(f) => f.variant,
            _ => unreachable!(),
        })
        .collect();
    assert!(super::super::tropical_fish::COMMON_VARIANTS.contains(&variants[0]));
    assert_eq!(variants, [variants[0]; 3]);
    let school = |id: i32| *mob(&world, id).species.school().unwrap();
    assert_eq!(
        school(ids[0]),
        School {
            leader: None,
            size: 3
        }
    );
    assert_eq!(school(ids[1]).leader, Some(ids[0]));
    assert_eq!(school(ids[2]).leader, Some(ids[0]));
    assert!(is_follower(&world, &school(ids[1])));
}

/// The rare tropical branch: three more `L` draws, no school, and the group is full at once.
#[test]
fn rare_tropical_fish_ends_its_group() {
    // Seed 5 is the oracle's rare case (betty, green, gray).
    let mut world = tank();
    world.seed_randoms(1, 5, 2);
    let mut entity = spawn::create(&mut world, ty("tropical_fish"), Vec3::new(2.5, 1.0, 2.5));
    let mut group = SpawnGroupData::default();
    spawn::finalize_spawn(&mut world, &mut entity, SpawnReason::Natural, &mut group);
    let EntityKind::Mob(m) = &entity.kind else {
        panic!()
    };
    match &m.species {
        Species::TropicalFish(f) => {
            assert_eq!(f.variant, 118_293_505);
            assert!(!f.is_school);
        }
        _ => panic!(),
    }
    assert!(super::super::is_max_group_size_reached(&m.species, 1));
    assert_eq!(group.school.unwrap().variant, None);
}

/// The salmon's size is drawn from `E` (`nextInt(95)`: small below 30, medium below 80).
#[test]
fn salmon_size_weights() {
    for (roll, size) in [
        (0, SalmonSize::Small),
        (29, SalmonSize::Small),
        (30, SalmonSize::Medium),
        (79, SalmonSize::Medium),
        (80, SalmonSize::Large),
        (94, SalmonSize::Large),
    ] {
        // Find a seed whose first nextInt(95) is `roll`.
        let seed = (0..100_000)
            .find(|&seed| JavaRandom::new(seed).next_int(95) == roll)
            .unwrap();
        assert_eq!(
            super::super::salmon::draw_size(&mut JavaRandom::new(seed)),
            size,
            "{roll}"
        );
    }
}

/// Cluster and group limits: schools of 8 (salmon 5), the pufferfish's 8, others 4.
#[test]
fn spawn_cluster_and_group_limits() {
    let of = |name: &str| super::super::max_spawn_cluster_size(&Species::for_type(ty(name)));
    assert_eq!(of("cod"), 8);
    assert_eq!(of("salmon"), 5);
    assert_eq!(of("tropical_fish"), 8);
    assert_eq!(of("pufferfish"), 8);
    assert_eq!(of("zombie"), 4);
    assert!(!super::super::is_max_group_size_reached(
        &Species::for_type(ty("tropical_fish")),
        3
    ));
}

// =============================================================================================
// Schools
// =============================================================================================

/// The flock follow: a lone fish past its delay gathers the non-followers around it, up to
/// the room its school had (the leader itself, first in the query, uses one slot: 3 of the
/// salmon's 4 follow); its delay is drawn again.
#[test]
fn flock_follow_forms_a_school_up_to_its_limit() {
    let mut world = tank();
    let mut ids = Vec::new();
    for i in 0..7 {
        ids.push(world.add_mob("minecraft:salmon", Vec3::new(2.5 + f64::from(i), 1.0, 2.5)));
    }
    let mut h = Harness {
        world,
        id: ids[0],
        nav: crate::entity::ai::RecordingNavigator::new(),
        moves: MoveControl::default(),
        look: crate::entity::ai::control::LookControl::default(),
        jump: crate::entity::ai::control::JumpControl::default(),
        sensing: crate::entity::ai::sensing::Sensing::default(),
    };
    let mut goal = FollowFlockLeaderGoal::default();
    // The first fish is alone: it leads (it does not follow, so the goal is not used).
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert!(goal.next_start_tick > 0);
    let school = |world: &MemoryWorld, id: i32| *mob(world, id).species.school().unwrap();
    assert_eq!(school(&h.world, ids[0]).size, 4);
    let followers: Vec<i32> = ids
        .iter()
        .copied()
        .filter(|&id| school(&h.world, id).leader == Some(ids[0]))
        .collect();
    assert_eq!(followers, ids[1..4]);
    // A follower uses the goal while its leader is within 11 blocks; stopping leaves.
    let follower = followers[0];
    h.id = follower;
    let mut goal = FollowFlockLeaderGoal::default();
    assert!(h.run(|cx| goal.can_use(cx)));
    assert!(h.run(FollowFlockLeaderGoal::can_continue));
    h.run(|cx| {
        let mut kind = FishGoal::FollowLeader(goal.clone());
        kind.start(cx);
        kind.tick(cx);
    });
    assert!(
        h.nav.requests.iter().any(|r| matches!(
            r,
            crate::entity::ai::NavRequest::MoveToEntity { target, .. }
                if *target == EntityRef::Stored(ids[0])
        )),
        "paths to its leader: {:?}",
        h.nav.requests
    );
    h.run(|cx| FishGoal::FollowLeader(FollowFlockLeaderGoal::default()).stop(cx));
    assert_eq!(school(&h.world, follower).leader, None);
    assert_eq!(school(&h.world, ids[0]).size, 3);
    // A follower may not swim on its own.
    h.id = followers[1];
    assert!(!h.run(|cx| can_random_swim(cx.mob)));
}

/// `AbstractSchoolingFish.tick`: a leader alone draws `L.nextInt(200)` and on 1 resets its
/// school.
#[test]
fn a_lonely_leader_resets_its_school() {
    let mut world = tank();
    let id = world.add_mob("minecraft:cod", Vec3::new(4.5, 1.0, 4.5));
    if let Some(school) = mob_mut(&mut world, id).species.school_mut() {
        school.size = 3;
    }
    // A level seed whose first nextInt(200) is 1.
    let seed = (0..1_000_000)
        .find(|&seed| LegacyRandom::new(seed).next_int_bounded(200) == 1)
        .unwrap();
    world.context().random = LegacyRandom::new(seed);
    post_tick(&mut world, id);
    assert_eq!(mob(&world, id).species.school().unwrap().size, 1);
    // No followers: no draw.
    let before = world.context().random.clone();
    post_tick(&mut world, id);
    assert_eq!(world.context().random, before);
}

// =============================================================================================
// Flop, air, movement
// =============================================================================================

/// Out of water on the ground after a vertical collision a fish flops: 0.4 up, the two
/// horizontal draws, then the flop sound's pitch (two more `E` draws).
#[test]
fn flops_on_land() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, -1, 0), state("stone"));
    let id = world.add_mob("minecraft:cod", Vec3::new(0.5, 0.0, 0.5));
    {
        let base = &mut world.context().entities.get_mut(id).unwrap().base;
        base.on_ground = true;
        base.vertical_collision = true;
        base.physics.in_water = false;
    }
    world.seed_randoms(9, 0, 0);
    let mut mirror = JavaRandom::new(9);
    let x = (mirror.next_float() * 2.0 - 1.0) * 0.05;
    let z = (mirror.next_float() * 2.0 - 1.0) * 0.05;
    mirror.next_float();
    mirror.next_float();
    flop(&mut MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id,
    });
    let base = &world.context_ref().entities.get(id).unwrap().base;
    assert_eq!(
        base.motion,
        Vec3::new(f64::from(x), f64::from(0.4_f32), f64::from(z))
    );
    assert!(!base.on_ground);
    assert!(base.needs_sync);
    assert_eq!(
        world.context().entity_random.next_long(),
        mirror.next_long()
    );
    let flop_sound = crate::entity::mob::sounds::sound_id("minecraft:entity.cod.flop").unwrap();
    assert!(
        world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|e| matches!(
                e,
                crate::entity::events::EntityEvent::Sound { sound, .. } if *sound == flop_sound
            ))
    );
    // In water nothing happens.
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    let mut before = world.context().entity_random.clone();
    flop(&mut MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id,
    });
    assert_eq!(
        world.context().entity_random.next_long(),
        before.next_long()
    );
}

/// `handleAirSupply`: out of water one less air than before the tick, at −20 the air resets
/// to 0 with 2 `drown` damage; in water the air is full.
#[test]
fn dries_out_of_water() {
    let mut world = MemoryWorld::new();
    let id = world.add_mob("minecraft:cod", Vec3::new(0.5, 0.0, 0.5));
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = false;
    handle_air_supply(&mut world, id, 300);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 299);
    handle_air_supply(&mut world, id, -19);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 0);
    assert_eq!(mob(&world, id).living.health, 1.0);
    world
        .context()
        .entities
        .get_mut(id)
        .unwrap()
        .base
        .physics
        .in_water = true;
    handle_air_supply(&mut world, id, 5);
    assert_eq!(world.context_ref().entities.get(id).unwrap().base.air, 300);
}

/// `FishMoveControl`: with a wanted position the speed eases by 0.125 toward the target, the
/// fish rises toward it and turns by at most 90°; without one the speed is 0.
#[test]
fn fish_move_control() {
    let mut world = tank();
    let id = world.add_mob("minecraft:cod", Vec3::new(4.5, 2.0, 4.5));
    world.context().entities.get_mut(id).unwrap().base.yaw = 0.0;
    let mut moves = MoveControl::default();
    moves.set_wanted_position(4.5, 3.0, 10.5, 1.0);
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id,
    };
    move_control_tick(&mut moves, &mut cx, false);
    let speed_attr = cx.attribute("minecraft:movement_speed");
    #[allow(clippy::cast_possible_truncation)]
    let expected = 0.125 * (speed_attr as f32);
    assert_eq!(cx.mob().mob.body.speed, expected);
    assert_eq!(cx.mob().mob.body.zza, expected);
    let motion = cx.base().motion;
    let lift = f64::from(expected) * (1.0 / 37.0_f64.sqrt()) * 0.1;
    assert!((motion.y - (0.005 + lift)).abs() < 1e-12, "{motion:?}");
    assert_eq!(cx.base().yaw, 0.0, "facing +z");
    assert_eq!(moves.operation, MoveOperation::MoveTo, "not reset");
    move_control_tick(&mut moves, &mut cx, true);
    assert_eq!(cx.mob().mob.body.speed, 0.0);
}

/// `AbstractFish.travelInWater`: 0.01 of the input, the move, ×0.9 and a sink of 0.005
/// without a target (no water gravity rules); with a target no sink.
#[test]
fn fish_travel_in_water() {
    use crate::entity::physics::fluid::FluidHeights;
    use crate::living::travel::{Drive, TravelInput, travel_stored};
    let mut world = tank();
    let id = world.add_mob("minecraft:cod", Vec3::new(4.5, 2.0, 4.5));
    let fluids = FluidHeights {
        water: 6.0,
        lava: 0.0,
        in_water: true,
        in_lava: false,
    };
    for (target, sink) in [(false, -0.005), (true, 0.0)] {
        world.context().entities.get_mut(id).unwrap().base.motion = Vec3::new(0.1, 0.0, 0.0);
        let entity = world.context_ref().entities.get(id).unwrap();
        let mut input = TravelInput::for_mob(entity, fluids, Drive::default());
        input.fish_swim = Some(target);
        travel_stored(&mut world, id, &input).unwrap();
        let motion = world.context_ref().entities.get(id).unwrap().base.motion;
        assert!((motion.x - 0.1 * 0.9).abs() < 1e-12, "{motion:?}");
        assert_eq!(motion.y, sink, "target {target}");
    }
}

// =============================================================================================
// Buckets and despawning
// =============================================================================================

/// A water bucket catches a live fish: the hook, the pickup sound, the fish leaves; the bucket
/// keeps its data and size. A cancel fails and keeps the fish.
#[test]
fn bucket_pickup_and_stack() {
    let mut world = tank();
    let hooks = Arc::new(RecordingHooks::new());
    world.context().hooks = hooks.clone();
    let id = world.add_mob("minecraft:salmon", Vec3::new(2.5, 1.0, 2.5));
    if let Species::Salmon(s) = &mut mob_mut(&mut world, id).species {
        s.size = SalmonSize::Small;
    }
    mob_mut(&mut world, id).mob.persistence_required = true;
    let mut facts = PlayerFacts::standing(PLAYER, Vec3::new(3.5, 1.0, 2.5));
    facts.hands[0] = ItemId::from_name("minecraft:water_bucket").unwrap();
    world.set_players(vec![facts]);

    let stack = bucket_stack(world.context_ref().entities.get(id).unwrap()).unwrap();
    assert_eq!(stack.item().name(), "minecraft:salmon_bucket");
    assert_eq!(
        stack.get(ComponentType::SALMON_SIZE),
        Some(&ComponentValue::Enum(0))
    );
    let Some(ComponentValue::Nbt(data)) = stack.get(ComponentType::BUCKET_ENTITY_DATA) else {
        panic!("no bucket data");
    };
    assert_eq!(data.0.boolean("PersistenceRequired"), Some(true));
    assert_eq!(data.0.float("Health"), Some(3.0));
    assert_eq!(data.0.boolean("NoAI"), None);

    hooks.answer(HookId::BucketEntity, Answer::Cancel);
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id,
    };
    assert_eq!(
        bucket_pickup(&mut cx, PLAYER, Hand::Main),
        InteractionResult::Fail
    );
    assert!(cx.entity().is_some());
    hooks.allow(HookId::BucketEntity);
    assert_eq!(
        bucket_pickup(&mut cx, PLAYER, Hand::Off),
        InteractionResult::Pass
    );
    assert_eq!(
        bucket_pickup(&mut cx, PLAYER, Hand::Main),
        InteractionResult::Success(SwingSource::Client)
    );
    assert!(world.context_ref().entities.get(id).is_none());
    assert_eq!(hooks.calls_of(HookId::BucketEntity).len(), 2);

    // The bucket back into a new fish: from a bucket, the size and the data.
    let mut fresh = spawn::create(&mut world, ty("salmon"), Vec3::ZERO);
    load_from_bucket(&mut fresh, &stack);
    let EntityKind::Mob(m) = &fresh.kind else {
        panic!()
    };
    assert!(m.mob.persistence_required);
    assert!(
        matches!(&m.species, Species::Salmon(s) if s.from_bucket && s.size == SalmonSize::Small)
    );
}

/// The tropical fish's bucket components round-trip its variant.
#[test]
fn tropical_bucket_components() {
    plank_mojang::testing::install_registries().expect("official server jar");
    for variant in [0, 67_371_009, 118_293_505, 50_660_352] {
        let mut stack = plank_items::ItemStack::of(
            ItemId::from_name("minecraft:tropical_fish_bucket").unwrap(),
            1,
        );
        super::super::tropical_fish::write_components(variant, &mut stack);
        let mut read = 0;
        super::super::tropical_fish::read_components(&mut read, &stack);
        assert_eq!(read, variant);
    }
}

/// A fish from a bucket is persistent and never despawns; others despawn far away.
#[test]
fn bucket_fish_do_not_despawn() {
    let mut species = Species::for_type(ty("cod"));
    assert!(!requires_custom_persistence(&species));
    assert_eq!(remove_when_far_away(&species, false), Some(true));
    assert_eq!(remove_when_far_away(&species, true), Some(false));
    if let Species::Cod(c) = &mut species {
        c.from_bucket = true;
    }
    assert!(requires_custom_persistence(&species));
    assert_eq!(remove_when_far_away(&species, false), Some(false));
    assert_eq!(
        remove_when_far_away(&Species::for_type(ty("zombie")), false),
        None
    );
}

/// The surface water rule reads the fluid below and the block above, from 13 under the sea
/// level up to it.
#[test]
fn surface_water_spawn_rule() {
    use crate::entity::mob::placement::check_type_rule;
    let mut world = MemoryWorld::new();
    let sea = world.context_ref().environment.sea_level;
    for y in sea - 15..=sea {
        world.put(BlockPos::new(0, y, 0), state("water"));
    }
    let mut l = LegacyRandom::new(0);
    let at = |y: i32| BlockPos::new(0, y, 0);
    assert!(check_type_rule(
        &world,
        ty("cod"),
        SpawnReason::Natural,
        at(sea - 1),
        &mut l
    ));
    assert!(
        !check_type_rule(&world, ty("cod"), SpawnReason::Natural, at(sea), &mut l),
        "air above"
    );
    assert!(
        !check_type_rule(
            &world,
            ty("cod"),
            SpawnReason::Natural,
            at(sea - 14),
            &mut l
        ),
        "too deep"
    );
    world.put(at(sea - 3), state("stone"));
    assert!(
        check_type_rule(
            &world,
            ty("salmon"),
            SpawnReason::Natural,
            at(sea - 3),
            &mut l
        ),
        "the block itself is not read"
    );
    assert!(
        !check_type_rule(
            &world,
            ty("salmon"),
            SpawnReason::Natural,
            at(sea - 2),
            &mut l
        ),
        "stone below"
    );
}

/// The swim stroll's timing: the idle-time refusal precedes the interval draw (a
/// refused stroll draws nothing), the draw fires only when unforced, and a forced
/// stroll bypasses both gates yet still searches, assigns and clears the force.
#[test]
fn swim_stroll_timing_and_force_bypass() {
    let mut world = tank();
    let id = world.add_mob("minecraft:cod", Vec3::new(7.5, 2.5, 7.5));
    let mut nav = crate::entity::ai::RecordingNavigator::new();
    nav.stable = true;
    let mut h = Harness {
        world,
        id,
        nav,
        moves: MoveControl::default(),
        look: crate::entity::ai::control::LookControl::default(),
        jump: crate::entity::ai::control::JumpControl::default(),
        sensing: crate::entity::ai::sensing::Sensing::default(),
    };
    // A seed whose interval draw loses, so an unforced stroll is refused by the draw.
    let losing = (0..100_000_i64)
        .find(|&seed| JavaRandom::new(seed).next_int(reduced_tick_delay(40)) != 0)
        .unwrap();

    // Idle for 100 ticks: refused before any draw, wanted untouched.
    mob_mut(&mut h.world, id).mob.body.no_action_time = 100;
    h.world.seed_randoms(losing, 0, 0);
    let mut goal = FishSwimGoal::default();
    let mut expected = h.world.context().entity_random.clone();
    assert!(!h.run(|cx| goal.can_use(cx)), "idle 100 refuses");
    assert_eq!(goal.wanted, Vec3::ZERO, "no position search");
    assert_eq!(
        h.world.context().entity_random.next_long(),
        expected.next_long(),
        "the idle refusal drew nothing"
    );

    // Idle 99 with a losing draw: exactly that one draw is spent, no search.
    mob_mut(&mut h.world, id).mob.body.no_action_time = 99;
    h.world.seed_randoms(losing, 0, 0);
    let mut goal = FishSwimGoal::default();
    let mut expected = h.world.context().entity_random.clone();
    expected.next_int(reduced_tick_delay(40));
    assert!(!h.run(|cx| goal.can_use(cx)), "a losing draw refuses");
    assert_eq!(
        goal.wanted,
        Vec3::ZERO,
        "no position search after a losing draw"
    );
    assert_eq!(
        h.world.context().entity_random.next_long(),
        expected.next_long(),
        "exactly the interval draw was spent"
    );

    // Forced: the same losing seed and a huge idle time no longer refuse; the
    // position is searched and assigned, then the force flag clears.
    mob_mut(&mut h.world, id).mob.body.no_action_time = 10_000;
    h.world.seed_randoms(losing, 0, 0);
    let mut goal = FishSwimGoal {
        force_trigger: true,
        ..FishSwimGoal::default()
    };
    assert!(h.run(|cx| goal.can_use(cx)), "forced bypasses both gates");
    assert!(!goal.force_trigger, "the force flag cleared");
    assert_ne!(goal.wanted, Vec3::ZERO, "a position was assigned");
}

/// No flop without ground contact: airborne or merely touching sideways, a fish
/// keeps its motion and spends no draws.
#[test]
fn no_flop_without_ground_contact() {
    let mut world = MemoryWorld::new();
    world.put(BlockPos::new(0, -1, 0), state("stone"));
    let id = world.add_mob("minecraft:cod", Vec3::new(0.5, 0.0, 0.5));
    world.seed_randoms(9, 0, 0);
    for (on_ground, vertical_collision) in [(false, true), (true, false), (false, false)] {
        let base = &mut world.context().entities.get_mut(id).unwrap().base;
        base.on_ground = on_ground;
        base.vertical_collision = vertical_collision;
        base.physics.in_water = false;
        base.motion = Vec3::new(1.0, 2.0, 3.0);
        let mut expected = world.context().entity_random.clone();
        flop(&mut MobCtx {
            world: &mut world,
            players: &mut NoPlayers,
            id,
        });
        let base = &world.context_ref().entities.get(id).unwrap().base;
        assert_eq!(
            base.motion,
            Vec3::new(1.0, 2.0, 3.0),
            "on_ground={on_ground} vertical_collision={vertical_collision}"
        );
        assert_eq!(
            world.context().entity_random.next_long(),
            expected.next_long(),
            "no draw without ground contact"
        );
    }
}

/// The move control's phase order: the eyes-in-water lift lands before the
/// operation gate (so a waiting fish still rises), the speed easing keeps its
/// exact arithmetic from a nonzero speed, and a target at the feet neither
/// lifts vertically nor turns.
#[test]
fn fish_move_control_lifts_before_the_gate_and_eases_exactly() {
    let mut world = tank();
    let id = world.add_mob("minecraft:cod", Vec3::new(4.5, 2.0, 4.5));
    world.context().entities.get_mut(id).unwrap().base.yaw = 30.0;
    mob_mut(&mut world, id).mob.body.speed = 0.2;
    let mut moves = MoveControl::default();
    assert_eq!(moves.operation, MoveOperation::Wait);
    let mut cx = MobCtx {
        world: &mut world,
        players: &mut NoPlayers,
        id,
    };
    move_control_tick(&mut moves, &mut cx, false);
    assert_eq!(cx.mob().mob.body.speed, 0.0, "the gate zeroes the speed");
    assert_eq!(
        cx.base().motion.y,
        0.005,
        "the water lift preceded the gate"
    );

    // From a nonzero speed the easing is current + 0.125 × (target − current), bit-exact.
    cx.mob_mut().mob.body.speed = 0.2;
    moves.set_wanted_position(4.5, 2.0, 4.5, 1.0);
    move_control_tick(&mut moves, &mut cx, false);
    #[allow(clippy::cast_possible_truncation, reason = "test mirror")]
    let target = (moves.speed_modifier * cx.attribute("minecraft:movement_speed")) as f32;
    assert_eq!(
        cx.mob().mob.body.speed.to_bits(),
        (0.2 + 0.125 * (target - 0.2)).to_bits(),
        "the eased speed"
    );
    // Target at the feet: no vertical phase beyond the water lift, no turn.
    assert_eq!(
        cx.base().motion.y,
        0.005 + 0.005,
        "only the two water lifts"
    );
    assert_eq!(cx.base().yaw, 30.0, "no turn toward the feet");
}
