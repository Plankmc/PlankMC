//! M11c1 IP: the illager base goals, patrols, the pillager, the vindicator and the ravager.

use plank_items::ItemStack;
use plank_items::components::equippable::EquipmentSlot;
use plank_nbt::{Compound, Tag};
use plank_types::{BlockPos, Vec3};

use crate::entity::ai::goal::GoalKind;
use crate::entity::ai::goal::crossbow::{CrossbowAttackGoal, CrossbowState};
use crate::entity::ai::goal::patrol::{FOLLOWER_SPEED, LEADER_SPEED, PatrolGoal};
use crate::entity::ai::goal::raider::RaiderGoal;
use crate::entity::ai::path::fixture;
use crate::entity::ai::test_support::Harness;
use crate::entity::ai::{NavRequest, oracle_c1};
use crate::entity::mob::kinds::{pillager, ravager, vindicator};
use crate::entity::mob::placement::{
    Placement, check_mob_rule, check_obstruction, check_position, check_type_rule, heightmap_for,
    placement_for,
};
use crate::entity::mob::species::{RaiderData, Species};
use crate::entity::mob::{Mob, spawn};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::{SpawnReason, TargetReason};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::memory::MemoryWorld;
use crate::world::{BlockWorld, PlayerFacts};

const IP: [&str; 3] = ["pillager", "vindicator", "ravager"];
const PLAYER: i32 = 7000;

fn state(name: &str) -> u16 {
    plank_data::blocks::default_state(&format!("minecraft:{name}")).unwrap()
}

fn ty(name: &str) -> i32 {
    crate::entity::types::type_id(&format!("minecraft:{name}")).unwrap()
}

fn mob(world: &mut MemoryWorld, id: i32) -> &mut Mob {
    match &mut world.context().entities.get_mut(id).unwrap().kind {
        EntityKind::Mob(mob) => mob,
        _ => panic!("not a mob"),
    }
}

fn raider(world: &mut MemoryWorld, id: i32) -> &mut RaiderData {
    mob(world, id).species.raider_mut().unwrap()
}

fn hx(v: f64) -> String {
    format!("{:x}", v.to_bits())
}

// =============================================================================================
// Goals
// =============================================================================================

#[test]
fn raiders_register_the_patrol_and_raid_goals_first() {
    for name in ["pillager", "vindicator", "ravager", "witch"] {
        let h = Harness::new(&format!("minecraft:{name}"), Vec3::new(0.5, 64.0, 0.5));
        let mut world = h.world;
        let ai = mob(&mut world, h.id).ai.take().unwrap();
        let goals: Vec<(i32, &str)> = ai
            .goals
            .goals
            .iter()
            .map(|entry| (entry.priority, entry.goal.java_name()))
            .collect();
        assert_eq!(
            &goals[..5],
            &[
                (4, "LongDistancePatrolGoal"),
                (1, "ObtainRaidLeaderBannerGoal"),
                (3, "PathfindToRaidGoal"),
                (4, "RaiderMoveThroughVillageGoal"),
                (5, "RaiderCelebration"),
            ],
            "{name}"
        );
    }
}

/// A patrolling pillager at `pos` with a companion two blocks away.
fn patrol_harness(leader: bool, target: BlockPos) -> Harness {
    let mut h = Harness::new("minecraft:pillager", Vec3::new(0.5, 64.0, 0.5));
    h.world
        .add_mob("minecraft:pillager", Vec3::new(2.5, 64.0, 0.5));
    let data = raider(&mut h.world, h.id);
    data.patrolling = true;
    data.patrol_leader = leader;
    data.patrol_target = Some(target);
    h.nav = crate::entity::ai::RecordingNavigator::accepting();
    h.nav.done = true;
    h
}

#[test]
fn patrol_goal_needs_a_patrolling_mob_with_a_target() {
    let mut h = patrol_harness(false, BlockPos::new(100, 64, 0));
    let mut goal = PatrolGoal::default();
    assert_eq!(goal.flags(), crate::entity::ai::goal::MOVE);
    assert!(h.run(|cx| goal.can_use(cx)));
    raider(&mut h.world, h.id).patrol_target = None;
    assert!(!h.run(|cx| goal.can_use(cx)));
    raider(&mut h.world, h.id).patrol_target = Some(BlockPos::new(100, 64, 0));
    raider(&mut h.world, h.id).patrolling = false;
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn patrol_followers_walk_at_0_7_and_the_leader_at_0_595_handing_out_its_step() {
    let target = BlockPos::new(100, 64, 0);
    let mut h = patrol_harness(false, target);
    let mut goal = PatrolGoal::default();
    h.run(|cx| goal.tick(cx));
    let NavRequest::MoveToPos { x, z, speed, .. } = h.nav.requests[0].clone() else {
        panic!("a move");
    };
    assert_eq!(speed, FOLLOWER_SPEED);
    assert!(
        x > 5.0 && x < 11.0,
        "about 10 blocks towards the target: {x}"
    );
    assert!(z.abs() < 6.0, "{z}");

    let mut h = patrol_harness(true, target);
    let companion = h.id + 1;
    h.run(|cx| goal.tick(cx));
    let NavRequest::MoveToPos { x, y, z, speed } = h.nav.requests[0].clone() else {
        panic!("a move");
    };
    assert_eq!(speed, LEADER_SPEED);
    #[allow(clippy::cast_possible_truncation)]
    let step = BlockPos::new(x as i32, y as i32, z as i32);
    let follower = raider(&mut h.world, companion);
    assert_eq!(follower.patrol_target, Some(step));
    assert!(follower.patrolling);
}

#[test]
fn a_leader_near_its_target_picks_one_up_to_500_blocks_away() {
    let mut h = patrol_harness(true, BlockPos::new(3, 64, 3));
    h.world.context().entity_random = JavaRandom::new(42);
    let mut goal = PatrolGoal::default();
    h.run(|cx| goal.tick(cx));
    let mut e = JavaRandom::new(42);
    let expected = BlockPos::new(-500 + e.next_int(1000), 64, -500 + e.next_int(1000));
    assert_eq!(raider(&mut h.world, h.id).patrol_target, Some(expected));
    assert!(h.nav.requests.is_empty());
}

#[test]
fn a_lone_patroller_stops_patrolling_and_a_failed_path_cools_down() {
    let mut h = Harness::new("minecraft:pillager", Vec3::new(0.5, 64.0, 0.5));
    let data = raider(&mut h.world, h.id);
    data.patrolling = true;
    data.patrol_target = Some(BlockPos::new(100, 64, 0));
    h.nav.done = true;
    let mut goal = PatrolGoal::default();
    h.run(|cx| goal.tick(cx));
    assert!(!raider(&mut h.world, h.id).patrolling);

    let mut h = patrol_harness(false, BlockPos::new(100, 64, 0));
    h.nav.accept = false;
    h.world.set_game_time(1000);
    h.run(|cx| goal.tick(cx));
    assert_eq!(h.nav.requests.len(), 2, "the step, then the random walk");
    assert_eq!(goal.cooldown_until, 1200);
    assert!(!h.run(|cx| goal.can_use(cx)));
}

#[test]
fn hold_ground_hands_the_target_to_nearby_raiders() {
    let mut h = Harness::new("minecraft:pillager", Vec3::new(0.5, 64.0, 0.5));
    let other = h
        .world
        .add_mob("minecraft:vindicator", Vec3::new(4.5, 64.0, 0.5));
    let far = h
        .world
        .add_mob("minecraft:pillager", Vec3::new(20.5, 64.0, 0.5));
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(30.5, 64.0, 0.5)));
    raider(&mut h.world, h.id).patrolling = true;
    let target = EntityRef::Player(PLAYER);
    h.mob(|cx| cx.set_target(Some(target), TargetReason::Unknown));
    let mut goal = RaiderGoal::HoldGroundAttack;
    assert_eq!(
        goal.flags(),
        crate::entity::ai::goal::MOVE | crate::entity::ai::goal::LOOK
    );
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert_eq!(mob(&mut h.world, other).mob.target, Some(target));
    assert_eq!(mob(&mut h.world, far).mob.target, None);
    // Far from the target: it only looks; then the stop makes everyone aggressive.
    h.run(|cx| goal.tick(cx));
    assert!(!mob(&mut h.world, h.id).mob.aggressive);
    h.run(|cx| goal.stop(cx));
    assert!(mob(&mut h.world, h.id).mob.aggressive);
    assert!(mob(&mut h.world, other).mob.aggressive);
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "an aggressive mob holds no more"
    );
}

// =============================================================================================
// Pillager
// =============================================================================================

#[test]
fn pillager_crossbow_goal_charges_holds_then_shoots() {
    let mut h = Harness::new("minecraft:pillager", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 2;
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(4.5, 64.0, 0.5)));
    let id = h.id;
    mob(&mut h.world, id).mob.equipment.set(
        EquipmentSlot::Mainhand,
        ItemStack::of(
            plank_items::ItemId::from_name("minecraft:crossbow").unwrap(),
            1,
        ),
    );
    h.mob(|cx| cx.set_target(Some(EntityRef::Player(PLAYER)), TargetReason::Unknown));
    let mut goal = CrossbowAttackGoal::new(1.0);
    assert!(h.run(|cx| goal.can_use(cx)));
    // Seen for under 5 ticks: it walks first.
    for _ in 0..4 {
        h.run(|cx| goal.tick(cx));
        assert_eq!(goal.state, CrossbowState::Uncharged);
    }
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal.state, CrossbowState::Charging);
    assert!(h.mob(|cx| crate::entity::mob::crossbow::is_charging(cx)));
    let mut ticks = 0;
    while goal.state == CrossbowState::Charging {
        crate::entity::mob::living::with_living(&mut h.world, id, |state, ctx| {
            crate::inventory::use_state::updating_using_item(state, ctx);
        });
        h.run(|cx| goal.tick(cx));
        ticks += 1;
        assert!(ticks <= 30);
    }
    assert_eq!(goal.state, CrossbowState::Charged);
    assert!(
        (20..40).contains(&goal.attack_delay),
        "{}",
        goal.attack_delay
    );
    assert!(!h.mob(|cx| crate::entity::mob::crossbow::is_charging(cx)));
    let delay = goal.attack_delay;
    for _ in 0..delay {
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(goal.state, CrossbowState::ReadyToAttack);
    let before = h.world.context_ref().entities.len();
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal.state, CrossbowState::Uncharged);
    assert_eq!(h.world.context_ref().entities.len(), before + 1, "an arrow");
    // The stop drops the target and the aggression.
    h.run(|cx| goal.stop(cx));
    assert_eq!(mob(&mut h.world, id).mob.target, None);
}

#[test]
fn pillager_inventory_round_trips_and_only_banners_are_picked_up() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let mut data = pillager::PillagerData::default();
    let mut nbt = Compound::new();
    let arrow = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:arrow").unwrap(),
        3,
    )
    .to_nbt()
    .unwrap();
    nbt.insert("Inventory", Tag::List(vec![Tag::Compound(arrow)]));
    nbt.insert("PatrolLeader", true);
    nbt.insert("patrol_target", Tag::IntArray(vec![1, 2, 3]));
    data.load(&nbt);
    assert_eq!(data.inventory.len(), 1);
    assert!(data.raider.patrol_leader);
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(out.get("Inventory"), nbt.get("Inventory"));
    assert_eq!(out.get("patrol_target"), nbt.get("patrol_target"));
    let banner = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:white_banner").unwrap(),
        1,
    );
    assert!(pillager::picks_up(&banner));
    let sword = ItemStack::of(
        plank_items::ItemId::from_name("minecraft:iron_sword").unwrap(),
        1,
    );
    assert!(!pillager::picks_up(&sword));
    assert_eq!(
        crate::entity::mob::kinds::max_spawn_cluster_size(&Species::for_type(ty("pillager"))),
        1
    );
}

#[test]
fn a_leader_wears_the_ominous_banner_that_always_drops() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let mut entity = spawn::create(&mut world, ty("pillager"), Vec3::new(0.5, 64.0, 0.5));
    if let EntityKind::Mob(record) = &mut entity.kind {
        record.species.raider_mut().unwrap().patrol_leader = true;
    }
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Patrol,
        &mut spawn::SpawnGroupData::default(),
    );
    let EntityKind::Mob(record) = &entity.kind else {
        panic!()
    };
    let head = record.mob.equipment.get(EquipmentSlot::Head);
    assert_eq!(head.item().name(), "minecraft:white_banner");
    assert_eq!(record.mob.drop_chances.get(EquipmentSlot::Head), 2.0);
    let data = record.species.raider().unwrap();
    assert!(data.patrolling && data.can_join_raid);
    // A ravager never leads, even when the roll hits.
    let mut hits = 0;
    for seed in (0..200).map(|s| s * 1_000_003) {
        let mut entity = spawn::create(&mut world, ty("ravager"), Vec3::new(0.5, 64.0, 0.5));
        world.context().random = LegacyRandom::new(seed);
        spawn::finalize_spawn(
            &mut world,
            &mut entity,
            SpawnReason::Natural,
            &mut spawn::SpawnGroupData::default(),
        );
        if LegacyRandom::new(seed).next_float() < 0.06 {
            hits += 1;
        }
        let EntityKind::Mob(record) = &entity.kind else {
            panic!()
        };
        assert!(!record.species.raider().unwrap().patrol_leader);
    }
    assert!(hits > 0);
}

#[test]
fn a_patrolling_raider_stays_within_128_blocks() {
    let mut species = Species::for_type(ty("pillager"));
    assert!(!crate::entity::mob::kinds::illager::patrolling_stays(
        &species, 100.0
    ));
    species.raider_mut().unwrap().patrolling = true;
    assert!(crate::entity::mob::kinds::illager::patrolling_stays(
        &species, 16_384.0
    ));
    assert!(!crate::entity::mob::kinds::illager::patrolling_stays(
        &species, 16_385.0
    ));
}

// =============================================================================================
// Vindicator
// =============================================================================================

#[test]
fn vindicator_gets_an_iron_axe_and_johnny_round_trips() {
    let mut world = MemoryWorld::new();
    world.context().environment.difficulty = 2;
    let mut entity = spawn::create(&mut world, ty("vindicator"), Vec3::new(0.5, 64.0, 0.5));
    spawn::finalize_spawn(
        &mut world,
        &mut entity,
        SpawnReason::Natural,
        &mut spawn::SpawnGroupData::default(),
    );
    let EntityKind::Mob(record) = &entity.kind else {
        panic!()
    };
    assert_eq!(
        record
            .mob
            .equipment
            .get(EquipmentSlot::Mainhand)
            .item()
            .name(),
        "minecraft:iron_axe"
    );
    let mut data = vindicator::VindicatorData::default();
    let mut out = Compound::new();
    data.save(&mut out);
    assert!(out.get("Johnny").is_none(), "saved only when set");
    let mut nbt = Compound::new();
    nbt.insert("Johnny", true);
    data.load(&nbt);
    assert!(data.johnny);
    data.save(&mut out);
    assert_eq!(out.boolean("Johnny"), Some(true));
}

#[test]
fn only_a_johnny_vindicator_hunts_everyone() {
    let mut h = Harness::new("minecraft:vindicator", Vec3::new(0.5, 64.0, 0.5));
    h.world.add_mob("minecraft:cow", Vec3::new(3.5, 64.0, 0.5));
    let mut goal = vindicator::VindicatorGoal::JohnnyAttack(None);
    assert_eq!(goal.flags(), crate::entity::ai::goal::TARGET);
    let before = h.world.context().entity_random.clone().next_long();
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        h.world.context().entity_random.clone().next_long(),
        before,
        "no draw"
    );
    let mut door = vindicator::VindicatorGoal::BreakDoor(
        crate::entity::ai::goal::door::BreakDoorGoal::new(vindicator::DOOR_DIFFICULTIES),
    );
    assert!(!h.run(|cx| door.can_use(cx)));
}

/// `VindicatorBreakDoorGoal`: the `BreakDoorGoal` (240 ticks, the crack events) behind
/// `hasActiveRaid`, a `nextInt(reducedTickDelay(10))` draw and the normal-or-hard predicate;
/// `start` resets the no-action time and continuing needs the raid again.
#[test]
fn vindicator_break_door_needs_a_raid_and_draws_before_the_door_search() {
    use crate::entity::ai::goal::door::BreakDoorGoal;
    use crate::entity::ai::goal::target::gl_test_support::seed_e;
    use crate::entity::ai::path::path::{Path, PathNode};
    use crate::util::java_random::JavaRandom;
    use crate::village::raid::RaidData;
    use crate::village::raid_raider::join_raid;
    use crate::village::raid_store::RaidsStore;

    let door = |half: &str| {
        plank_data::blocks::block("minecraft:oak_door")
            .and_then(|b| b.state_with(&[("half", half), ("open", "false")]))
            .expect("door state")
    };
    let lower = BlockPos::new(1, 64, 0);
    let upper = BlockPos::new(1, 65, 0);
    let mut h = Harness::new("minecraft:vindicator", Vec3::new(0.5, 64.0, 0.5));
    h.world.context().environment.difficulty = 3;
    h.world.put(lower, door("lower"));
    h.world.put(upper, door("upper"));
    h.nav.path = Some(Path::new(
        vec![PathNode {
            x: 1,
            y: 64,
            z: 0,
            ..PathNode::default()
        }],
        lower,
        true,
    ));
    h.mob(|mob| mob.base_mut().horizontal_collision = true);

    let mut goal =
        vindicator::VindicatorGoal::BreakDoor(BreakDoorGoal::new(vindicator::DOOR_DIFFICULTIES));
    assert_eq!(goal.flags(), crate::entity::ai::goal::MOVE);
    assert!(goal.requires_update_every_tick());
    let draw = |seed: i64| JavaRandom::new(seed).next_int(5);
    let zero = (0..1000).find(|s| draw(*s) == 0).unwrap();
    let other = (0..1000).find(|s| draw(*s) != 0).unwrap();

    // No raid: the goal refuses before drawing.
    seed_e(&mut h, zero);
    let before = h.world.context().entity_random.clone().next_int_unbounded();
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        h.world.context().entity_random.clone().next_int_unbounded(),
        before,
        "no draw without a raid"
    );

    // Join an active raid as wave 1.
    let uuid = h.mob(|mob| mob.base().uuid);
    let mut store = RaidsStore::new();
    store.put(RaidData::create(2, BlockPos::new(0, 64, 0), 2));
    h.world.set_raids(store);
    assert!(join_raid(&mut h.world, 2, 1, uuid, false));

    // The draw comes before the door search: a non-zero draw refuses at a door.
    seed_e(&mut h, other);
    assert!(!h.run(|cx| goal.can_use(cx)), "the draw refused");
    let mut twin = JavaRandom::new(other);
    twin.next_int(5);
    assert_eq!(
        h.world.context().entity_random.clone().next_int_unbounded(),
        twin.next_int_unbounded(),
        "exactly one draw"
    );
    // The draw happens even when there is no door to break.
    h.mob(|mob| mob.base_mut().horizontal_collision = false);
    seed_e(&mut h, zero);
    assert!(!h.run(|cx| goal.can_use(cx)), "no door ahead");
    let mut twin = JavaRandom::new(zero);
    twin.next_int(5);
    assert_eq!(
        h.world.context().entity_random.clone().next_int_unbounded(),
        twin.next_int_unbounded(),
        "the draw precedes the door search"
    );
    h.mob(|mob| mob.base_mut().horizontal_collision = true);

    // A zero draw and a door: the shared break rules accept normal and hard only.
    for (difficulty, expected) in [(3, true), (2, true), (1, false), (0, false)] {
        h.world.context().environment.difficulty = difficulty;
        seed_e(&mut h, zero);
        assert_eq!(
            h.run(|cx| goal.can_use(cx)),
            expected,
            "difficulty {difficulty}"
        );
    }
    h.world.context().environment.difficulty = 3;
    h.world.context().rules.mob_griefing = false;
    seed_e(&mut h, zero);
    assert!(!h.run(|cx| goal.can_use(cx)), "no griefing");
    h.world.context().rules.mob_griefing = true;

    // The door found is kept; start resets the no-action time; continuing needs the raid.
    seed_e(&mut h, zero);
    assert!(h.run(|cx| goal.can_use(cx)));
    let vindicator::VindicatorGoal::BreakDoor(inner) = &goal else {
        panic!("the break goal")
    };
    assert_eq!(inner.door_pos, upper);
    h.mob(|mob| mob.mob_mut().mob.body.no_action_time = 37);
    h.run(|cx| goal.start(cx));
    assert_eq!(h.mob(|mob| mob.mob().mob.body.no_action_time), 0);
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.world.set_raids(RaidsStore::new());
    assert!(!h.run(|cx| goal.can_continue(cx)), "no raid, no continue");
}

// =============================================================================================
// Ravager
// =============================================================================================

fn ravager_data(world: &mut MemoryWorld, id: i32) -> &mut ravager::RavagerData {
    match &mut mob(world, id).species {
        Species::Ravager(data) => data,
        _ => panic!(),
    }
}

#[test]
fn ravager_roars_after_a_stun_hurting_and_throwing_back() {
    let mut h = Harness::new("minecraft:ravager", Vec3::new(0.5, 64.0, 0.5));
    let zombie = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    let illager = h
        .world
        .add_mob("minecraft:pillager", Vec3::new(-1.5, 64.0, 0.5));
    ravager_data(&mut h.world, h.id).stunned_tick = 1;
    assert!(ravager::is_immobile(&mob(&mut h.world, h.id).species));
    h.mob(ravager::ai_step);
    assert_eq!(ravager_data(&mut h.world, h.id).stunned_tick, 0);
    assert_eq!(ravager_data(&mut h.world, h.id).roar_tick, 20);
    for _ in 0..10 {
        h.mob(ravager::ai_step);
    }
    assert_eq!(ravager_data(&mut h.world, h.id).roar_tick, 10);
    let health = mob(&mut h.world, zombie).living.health;
    assert!(health < 20.0 - 5.0, "about 6 damage after armour: {health}");
    let pushed = h
        .world
        .context_ref()
        .entities
        .get(zombie)
        .unwrap()
        .base
        .motion;
    assert!(pushed.x > 0.5, "thrown away: {pushed:?}");
    assert_eq!(
        mob(&mut h.world, illager).living.health,
        24.0,
        "illagers are spared"
    );
    let pushed = h
        .world
        .context_ref()
        .entities
        .get(illager)
        .unwrap()
        .base
        .motion;
    assert!(pushed.x < -0.5, "but thrown back: {pushed:?}");
}

#[test]
fn ravager_saves_its_timers_and_never_leads() {
    let mut data = ravager::RavagerData {
        attack_tick: 3,
        stunned_tick: 4,
        roar_tick: 5,
        ..Default::default()
    };
    let mut out = Compound::new();
    data.save(&mut out);
    assert_eq!(
        (
            out.int("AttackTick"),
            out.int("StunTick"),
            out.int("RoarTick")
        ),
        (Some(3), Some(4), Some(5))
    );
    let mut loaded = ravager::RavagerData::default();
    loaded.load(&out);
    data.raider = loaded.raider;
    assert_eq!(loaded, data);
}

#[test]
fn ravager_breaks_leaves_it_runs_into_with_mob_griefing() {
    let mut h = Harness::new("minecraft:ravager", Vec3::new(0.5, 64.0, 0.5));
    let leaves = BlockPos::new(1, 64, 0);
    h.world.put(BlockPos::new(1, 63, 0), state("stone"));
    h.world.put(leaves, state("oak_leaves"));
    h.world
        .context()
        .entities
        .get_mut(h.id)
        .unwrap()
        .base
        .horizontal_collision = true;
    h.mob(ravager::ai_step);
    assert!(plank_data::blocks::is_air(h.world.state(leaves)));
    h.world.put(leaves, state("oak_leaves"));
    h.world.context().rules.mob_griefing = false;
    h.mob(ravager::ai_step);
    assert!(!plank_data::blocks::is_air(h.world.state(leaves)));
}

#[test]
fn a_shield_stuns_the_ravager_half_the_time() {
    let seed = (0..100)
        .map(|s| s * 1_000_003)
        .find(|s| JavaRandom::new(*s).next_double() < 0.5)
        .unwrap();
    let mut h = Harness::new("minecraft:ravager", Vec3::new(0.5, 64.0, 0.5));
    let defender = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    h.world.context().entity_random = JavaRandom::new(seed);
    let id = h.id;
    crate::entity::mob::living::with_living(&mut h.world, defender, |_, ctx| {
        ravager::blocked_by_item(ctx, id);
    });
    assert_eq!(ravager_data(&mut h.world, id).stunned_tick, 40);
    let seed = (0..100)
        .map(|s| s * 1_000_003)
        .find(|s| JavaRandom::new(*s).next_double() >= 0.5)
        .unwrap();
    let mut h = Harness::new("minecraft:ravager", Vec3::new(0.5, 64.0, 0.5));
    let defender = h
        .world
        .add_mob("minecraft:zombie", Vec3::new(2.5, 64.0, 0.5));
    h.world.context().entity_random = JavaRandom::new(seed);
    let id = h.id;
    crate::entity::mob::living::with_living(&mut h.world, defender, |_, ctx| {
        ravager::blocked_by_item(ctx, id);
    });
    assert_eq!(ravager_data(&mut h.world, id).stunned_tick, 0);
    let motion = h
        .world
        .context_ref()
        .entities
        .get(defender)
        .unwrap()
        .base
        .motion;
    assert!(motion.x > 0.5 && motion.y > 0.1, "thrown back: {motion:?}");
}

#[test]
fn ravager_attack_starts_its_attack_ticks() {
    let mut h = Harness::new("minecraft:ravager", Vec3::new(0.5, 64.0, 0.5));
    h.mob(ravager::before_hurt_target);
    assert_eq!(ravager_data(&mut h.world, h.id).attack_tick, 10);
    assert!(ravager::is_immobile(&mob(&mut h.world, h.id).species));
}

// =============================================================================================
// The oracle
// =============================================================================================

/// The `A`, `S` and `P` lines of the three kinds hash to `mobdata_c1` (`P` is vanilla's
/// `STRUCTURE`, Plank's `ChunkGen`: no leader roll).
#[test]
fn m11c1_ip_mobdata_lines_match_the_oracle() {
    use crate::entity::mob::tests::{a_line, digest, spawn_line};
    let expected = oracle_c1::entries(oracle_c1::MOBDATA);
    let mut failures = Vec::new();
    let mut checked = 0;
    for (key, hash) in &expected {
        let parts: Vec<&str> = key.split(' ').collect();
        if !parts.get(1).is_some_and(|name| IP.contains(name)) {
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
                let reason = if *tag == "P" {
                    SpawnReason::ChunkGen
                } else {
                    SpawnReason::Natural
                };
                spawn_line(
                    tag,
                    path,
                    (difficulty, level),
                    seed.parse().unwrap(),
                    reason,
                )
            }
            _ => continue,
        };
        checked += 1;
        if &digest(&line) != hash && !MOBDATA_KNOWN.contains(&key.as_str()) {
            failures.push(format!("{key}\n  plank: {line}"));
        }
    }
    assert_eq!(checked, 111, "A, S and P lines of the three kinds");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Known differences: a hit equipment enchantment roll enchants nothing yet (M11a's
/// `enchantment_rolls`).
const MOBDATA_KNOWN: [&str; 0] = [];

fn placement_name(placement: Placement) -> &'static str {
    match placement {
        Placement::NoRestrictions => "no_restrictions",
        Placement::InWater => "in_water",
        Placement::InLava => "in_lava",
        Placement::OnGround => "on_ground",
    }
}

/// The oracle level of a `c1s_` fixture (as ZF's): the fixture built, its biome everywhere,
/// sea level −63, normal difficulty at day time 18000, lit.
fn spawn_world(f: &fixture::Fixture) -> MemoryWorld {
    let mut world = f.world();
    let biome = f.biome.as_deref().unwrap_or("plains");
    let id = crate::environment::climate::biome_id(&format!("minecraft:{biome}")).unwrap();
    for x in (0..=192).step_by(16) {
        for z in (0..=160).step_by(16) {
            let pos = BlockPos::new(x, 0, z);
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

/// The three kinds' `R` lines in every `c1s_` fixture hash to `spawn_c1`.
#[test]
fn m11c1_ip_spawn_gates_match_the_oracle() {
    let digest = oracle_c1::entries(oracle_c1::SPAWN);
    let mut failures = Vec::new();
    let mut checked = 0;
    for f in fixture::parse(oracle_c1::SCRIPT)
        .iter()
        .filter(|f| f.name.starts_with("c1s_"))
    {
        let mut world = spawn_world(f);
        let cases = f.cases.iter().filter(|c| c[1] == "placement");
        for (idx, case) in cases.enumerate() {
            let cell = fixture::ints(&case[2]);
            let options = fixture::options(case, 3);
            for name in options["types"].split(',').filter(|n| IP.contains(n)) {
                for seed in options["seeds"].split(',') {
                    let seed: i64 = seed.parse().unwrap();
                    let pos = BlockPos::new(64 + cell.0, 64 + cell.1, 64 + cell.2);
                    let type_id = ty(name);
                    let entity = spawn::create(
                        &mut world,
                        type_id,
                        Vec3::new(
                            f64::from(pos.x) + 0.5,
                            f64::from(pos.y),
                            f64::from(pos.z) + 0.5,
                        ),
                    );
                    world.context().random = LegacyRandom::new(seed).with_float_double();
                    world.context().entity_random =
                        JavaRandom::new(seed + 1000).with_float_double();
                    let placement = placement_for(type_id);
                    let position = check_position(&world, type_id, placement, pos);
                    let mut l =
                        std::mem::replace(&mut world.context().random, LegacyRandom::new(0));
                    let type_rule =
                        check_type_rule(&world, type_id, SpawnReason::Natural, pos, &mut l);
                    let mob_rule = check_mob_rule(&world, &entity, SpawnReason::Natural, &mut l);
                    world.context().random = l;
                    let obstruction = check_obstruction(&world, &entity);
                    let height = match heightmap_for(type_id, placement) {
                        plank_world::HeightmapKind::OceanFloor => "OCEAN_FLOOR",
                        _ => "MOTION_BLOCKING_NO_LEAVES",
                    };
                    let line = format!(
                        "R {} {idx} {name} {seed} pos={},{},{} place={} height={height} \
                         ok={position}/{type_rule}/{mob_rule}/{obstruction} lr={:x} mr={:x}",
                        f.name,
                        cell.0,
                        cell.1,
                        cell.2,
                        placement_name(placement),
                        world.context().random.next_long(),
                        world.context().entity_random.next_long()
                    );
                    let key = line.split(' ').take(5).collect::<Vec<_>>().join(" ");
                    checked += 1;
                    if digest.get(&key) != Some(&fixture::sha16(&line)) {
                        failures.push(line);
                    }
                }
            }
        }
    }
    assert_eq!(checked, 108, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The oracle's flat level around the custom spawner fixture: bedrock, two dirt and grass
/// (top at −61), plains, the fixture origin at (64, 64, 64).
fn patrol_world(difficulty: i32, time: i64) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let layers = [
        (-64, state("bedrock")),
        (-63, state("dirt")),
        (-62, state("dirt")),
        (-61, state("grass_block")),
    ];
    for x in -32..224 {
        for z in -32..224 {
            for (y, block) in layers {
                world.put(BlockPos::new(x, y, z), block);
            }
        }
    }
    let plains = crate::environment::climate::biome_id("minecraft:plains").unwrap();
    world.fill_biome(plains);
    world.fill_sky_light(15);
    let moon = [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75];
    let context = world.context();
    context.environment.difficulty = difficulty;
    context.environment.day_time = time;
    context.environment.sky_darken = if time.rem_euclid(24_000) == 18_000 {
        11
    } else {
        0
    };
    context.environment.moon_brightness =
        moon[usize::try_from(time.div_euclid(24_000).rem_euclid(8)).unwrap()];
    world
}

/// Paper's patrol spawner on the `c1p_terrain` patrol cases: the `K` line (draws, mobs) and
/// each spawned mob's `M` line hash to `custom_spawner.digest`.
#[test]
#[allow(clippy::too_many_lines, reason = "one oracle case loop")]
fn m11c1_ip_patrol_spawner_matches_the_custom_spawner_oracle() {
    let digest = oracle_c1::entries(oracle_c1::CUSTOM_SPAWNER);
    let script = oracle_c1::script_of("c1p_");
    let cases: Vec<&str> = script
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("case "))
        .collect();
    let mut failures = Vec::new();
    let mut checked = 0;
    for (idx, case) in cases.iter().enumerate() {
        let tokens: Vec<&str> = case.split_whitespace().collect();
        if tokens[1] != "patrol" {
            continue;
        }
        let option = |key: &str, default: &str| -> String {
            tokens
                .iter()
                .find_map(|t| t.strip_prefix(&format!("{key}=")))
                .unwrap_or(default)
                .to_owned()
        };
        let seed: i64 = option("seed", "0").parse().unwrap();
        let ticks: i32 = option("ticks", "1").parse().unwrap();
        let diff = option("diff", "normal");
        let time: i64 = option("time", "126000").parse().unwrap();
        let players_text = option("players", "8,-124,8");
        let level = match diff.as_str() {
            "easy" => 1,
            "hard" => 3,
            _ => 2,
        };
        let mut world = patrol_world(level, time);
        let players: Vec<PlayerFacts> = players_text
            .split(';')
            .enumerate()
            .map(|(i, spec)| {
                let p = fixture::ints(spec.split(':').next().unwrap());
                PlayerFacts::standing(
                    PLAYER + i32::try_from(i).unwrap(),
                    Vec3::new(
                        f64::from(64 + p.0) + 0.5,
                        f64::from(64 + p.1),
                        f64::from(64 + p.2) + 0.5,
                    ),
                )
            })
            .collect();
        world.context().random = LegacyRandom::new(seed).with_float_double();
        world.context().entity_random = JavaRandom::new(seed + 1000).with_float_double();
        let mut next_tick = 0;
        for _ in 0..ticks {
            pillager::patrol_spawner_tick(&mut world, &players, &mut next_tick, true);
        }
        let lr = world.context().random.next_long();
        let er = world.context().entity_random.next_long();
        let mut mobs: Vec<&crate::entity::Entity> = world
            .context_ref()
            .entities
            .iter()
            .filter(|e| matches!(e.kind, EntityKind::Mob(_)))
            .collect();
        mobs.sort_by_key(|e| e.base.id);
        let dark = world.context_ref().environment.sky_darken;
        let mut lines: Vec<Vec<String>> = vec![vec![format!(
            "K c1p_terrain {idx} patrol {seed} ticks={ticks} diff={diff} time={time} \
             players={players_text} dark={dark} bright={} n={} lr={lr:x} er={er:x}",
            dark < 4,
            mobs.len()
        )]];
        for (k, entity) in mobs.iter().enumerate() {
            let pos = entity.base.pos;
            let nbt = crate::entity::mob::tests::vanilla_save(entity);
            lines.push(
                [&nbt]
                    .iter()
                    .map(|nbt| {
                        format!(
                            "M c1p_terrain {idx} {k} pillager pos={},{},{} nbt={}",
                            hx(pos.x - 64.0),
                            hx(pos.y - 64.0),
                            hx(pos.z - 64.0),
                            crate::entity::mob::tests::canon_compound(nbt)
                        )
                    })
                    .collect(),
            );
        }
        for candidates in lines {
            let line = &candidates[0];
            let key = line
                .split(' ')
                .take(if line.starts_with('K') { 3 } else { 4 })
                .collect::<Vec<_>>()
                .join(" ");
            checked += 1;
            if !candidates
                .iter()
                .any(|line| digest.get(&key) == Some(&fixture::sha16(line)))
            {
                failures.push(line.clone());
            }
        }
    }
    assert!(checked >= 26, "{checked} lines checked");
    assert!(
        failures.is_empty(),
        "{} differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The first tick of a trace case whose line differs from the oracle's (`None`: all match).
fn trace_divergence(fx: &str, idx: usize, ticks: usize) -> Option<(usize, String)> {
    let script = oracle_c1::script_of("c1t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], fx, idx);
    assert_eq!(lines.len(), ticks + 1);
    let expected = oracle_c1::entries(oracle_c1::TRACE);
    lines
        .into_iter()
        .enumerate()
        .find(|(tick, line)| fixture::sha16(line) != expected[&format!("{fx}:{idx}:{tick}")])
}

/// The ticks of the vindicator's trace (`c1t_flat` case 2: a melee chase of the dummy
/// villager) that match. At tick 21 the oracle's melee goal starts on a full selector tick that
/// is a partial one in Plank, one tick later: the oracle's vindicator id has the other parity,
/// because the earlier cases' projectiles (the blaze's and the ghast's) took ids there and are
/// not simulated here yet (as GS's shulker and guardian traces).
const VINDICATOR_TRACE_MATCHED: usize = 20;

#[test]
fn m11c1_ip_vindicator_trace_matches_the_oracle() {
    if let Some((tick, line)) = trace_divergence("c1t_flat", 2, 80) {
        assert!(
            tick > VINDICATOR_TRACE_MATCHED,
            "first divergence at tick {tick}:
{line}"
        );
    }
    // Plank's chase starts one tick later and goes the same way.
    let script = oracle_c1::script_of("c1t_");
    let lines = crate::entity::mob::trace::run_case_in(&[script.as_str()], "c1t_flat", 2);
    assert!(
        lines[22].contains("goals=5:MeleeAttackGoal"),
        "{}",
        lines[22]
    );
}

#[test]
fn ip_kinds_keep_their_goal_kinds() {
    // The crossbow goal is the pillager's third, the melee the vindicator's.
    let h = Harness::new("minecraft:pillager", Vec3::new(0.5, 64.0, 0.5));
    let mut world = h.world;
    let ai = mob(&mut world, h.id).ai.take().unwrap();
    assert!(
        ai.goals
            .goals
            .iter()
            .any(|e| matches!(e.goal, GoalKind::CrossbowAttack(_)) && e.priority == 3)
    );
}

/// `spawn_patrols` off (`PatrolSpawner.tick`): the spawner returns before counting its delay
/// down; on, the delay runs and restarts.
#[test]
fn spawn_patrols_gamerule_stops_the_patrol_spawner() {
    use crate::world::PlayerFacts;
    let mut world = MemoryWorld::new();
    for x in -50..=50 {
        for z in -50..=50 {
            world.put(
                BlockPos::new(x, 63, z),
                plank_data::blocks::default_state("minecraft:stone").unwrap(),
            );
        }
    }
    let player = PlayerFacts::standing(1, Vec3::new(0.5, 64.0, 0.5));
    world.add_player(player);
    world.seed_randoms(7, 8, 9);
    world.context().rules.spawn_patrols = false;
    let mut next_tick = 1;
    assert_eq!(
        pillager::patrol_spawner_tick(&mut world, &[player], &mut next_tick, true),
        0
    );
    assert_eq!(
        next_tick, 1,
        "the rule returns before the delay counts down"
    );
    world.context().rules.spawn_patrols = true;
    assert_eq!(
        pillager::patrol_spawner_tick(&mut world, &[player], &mut next_tick, true),
        0
    );
    assert!(next_tick > 1000, "the delay restarted: {next_tick}");
}

#[test]
fn no_patrolling_monster_spawns_in_peaceful() {
    let pos = plank_types::BlockPos::new(0, 64, 0);
    let mut world = MemoryWorld::new();
    world.put(
        plank_types::BlockPos::new(0, 63, 0),
        plank_data::blocks::default_state("minecraft:stone").unwrap(),
    );
    let spawns = |world: &mut MemoryWorld| {
        crate::entity::mob::kinds::pillager::spawn_patrol_member(world, pos, false)
    };
    world.context().environment.difficulty = 0;
    assert!(!spawns(&mut world));
    assert_eq!(world.context_ref().entities.len(), 0);
    world.context().environment.difficulty = 2;
    assert!(spawns(&mut world));
}
