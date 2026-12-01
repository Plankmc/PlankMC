//! Behavior library tests (M11a design §5 BH gate): entry conditions, durations and their `L`
//! draws, memory effects, the other draws in vanilla order, and the navigator requests on
//! [`RecordingNavigator`](crate::entity::ai::RecordingNavigator).

use std::sync::Arc;

use plank_types::{BlockPos, Vec3};

use super::cooldown::CountDownCooldownTicks;
use super::idle::DoNothing;
use super::look::{
    LookAtTargetSink, RandomLookAround, SetEntityLookTargetSometimes, direction_from_rotation,
    player_type,
};
use super::love::AnimalMakeLove;
use super::panic::{AnimalPanic, PanicCauses, manhattan_box};
use super::stroll::RandomStroll;
use super::swim::Swim;
use super::temptation::FollowTemptation;
use super::walk::{BabyFollowAdult, MoveToTargetSink, SetWalkTargetFromLookTarget};
use super::{NO_TIMEOUT, walk_target};
use crate::entity::ai::NavRequest;
use crate::entity::ai::brain::activity::{Activity, ActivitySpec};
use crate::entity::ai::brain::behavior::{BehaviorKind, BehaviorNode, BehaviorStatus};
use crate::entity::ai::brain::memory::{
    Memories, MemoryId, MemoryValue, NearestVisible, PositionTracker, WalkTarget,
};
use crate::entity::ai::brain::sensor::SensorKind;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::control::wrap_degrees;
use crate::entity::ai::path::path::Path;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::species::{ArmadilloState, Species};
use crate::entity::{EntityKind, EntityRef};
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
use crate::living::damage::DamageSource;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::world::{BlockWorld, PlayerFacts};

use MemoryId::{
    BreedTarget, CantReachWalkTargetSince, GazeCooldownTicks, HurtBy, IsPanicking, LookTarget,
    NearestVisibleAdult, NearestVisibleLivingEntities, TemptationCooldownTicks, TemptingPlayer,
    WalkTarget as Walk,
};

const E_SEED: i64 = 11;
const L_SEED: i64 = 22;
const PLAYER: i32 = 900;

/// An armadillo at (0.5, 64, 0.5) in an empty level with seeded randoms.
fn harness() -> Harness {
    let mut h = Harness::new("minecraft:armadillo", Vec3::new(0.5, 64.0, 0.5));
    h.world.seed_randoms(E_SEED, L_SEED, 33);
    h
}

/// Memories with `ids` registered.
fn memories(ids: &[MemoryId]) -> Memories {
    let mut memories = Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

fn armadillo_type() -> i32 {
    crate::entity::types::type_id("minecraft:armadillo").unwrap()
}

/// Another armadillo of the level; its id.
fn add_armadillo(h: &mut Harness, pos: Vec3) -> i32 {
    let id = h.world.add_mob("minecraft:armadillo", pos);
    h.world.seed_randoms(E_SEED, L_SEED, 33);
    id
}

/// Runs `f` on the record of mob `id`.
fn with_mob(h: &mut Harness, id: i32, f: impl FnOnce(&mut crate::entity::mob::Mob)) {
    let entity = h.world.context().entities.get_mut(id).unwrap();
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("not a mob");
    };
    f(mob);
}

fn set_in_love(h: &mut Harness, id: i32) {
    with_mob(h, id, |mob| {
        mob.mob.ageable.as_mut().unwrap().in_love = 600;
    });
}

fn set_baby(h: &mut Harness, id: i32) {
    with_mob(h, id, |mob| mob.mob.ageable.as_mut().unwrap().age = -24000);
}

fn visible(entities: Vec<EntityRef>) -> MemoryValue {
    MemoryValue::Visible(NearestVisible::new(entities))
}

fn add_player(h: &mut Harness, pos: Vec3) -> EntityRef {
    h.world.add_player(PlayerFacts::standing(PLAYER, pos));
    EntityRef::Player(PLAYER)
}

fn leaf_end(node: &BehaviorNode) -> i64 {
    match node {
        BehaviorNode::Leaf(leaf) => leaf.end_timestamp,
        _ => panic!("not a leaf"),
    }
}

/// The reference `L` stream.
fn l() -> LegacyRandom {
    LegacyRandom::new(L_SEED)
}

/// The reference `E` stream.
fn e() -> JavaRandom {
    JavaRandom::new(E_SEED)
}

fn next_l(h: &mut Harness) -> i32 {
    h.mob(|mob| mob.l().next_int())
}

fn next_e(h: &mut Harness) -> i32 {
    h.mob(|mob| mob.e().next_int_unbounded())
}

// ---- helpers ----

#[test]
fn manhattan_box_follows_vanillas_order() {
    let o = BlockPos::new(10, 20, 30);
    let all = manhattan_box(o, 5, 1, 5);
    assert_eq!(all.len(), 11 * 3 * 11);
    let rel: Vec<(i32, i32, i32)> = all[..7]
        .iter()
        .map(|p| (p.x - o.x, p.y - o.y, p.z - o.z))
        .collect();
    assert_eq!(
        rel,
        [
            (0, 0, 0),
            (-1, 0, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
            (1, 0, 0)
        ]
    );
}

#[test]
fn delay_sensors_redraws_in_list_order() {
    let spec = BrainSpec {
        sensors: &[SensorKind::NearestLivingEntities, SensorKind::HurtBy],
        activities: Vec::new(),
        core: Activity::Core,
        default: Activity::Idle,
    };
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    brain.delay_sensors(&mut JavaRandom::new(5));
    let mut reference = JavaRandom::new(5);
    let expected: Vec<i64> = spec
        .sensors
        .iter()
        .map(|kind| i64::from(reference.next_int(kind.scan_rate())))
        .collect();
    let got: Vec<i64> = brain.sensors().iter().map(|s| s.time_to_tick).collect();
    assert_eq!(got, expected);
}

#[test]
fn direction_from_rotation_points_south_at_zero() {
    let v = direction_from_rotation(0.0, 0.0);
    assert!(
        v.x.abs() < 1e-6 && v.y.abs() < 1e-6 && (v.z - 1.0).abs() < 1e-6,
        "{v:?}"
    );
    let up = direction_from_rotation(-90.0, 0.0);
    assert!((up.y - 1.0).abs() < 1e-6, "{up:?}");
}

// ---- Swim ----

#[test]
fn swim_runs_in_water_and_jumps_with_its_e_chance() {
    let mut h = harness();
    let mut node = Swim::node(1.0);
    let mut m = Memories::default();
    assert!(node.required_memories_list().is_empty());
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)), "dry land");
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    h.world.put(BlockPos::new(0, 64, 0), water);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    // The duration draw is one L `nextInt(1)`.
    let mut l = l();
    l.next_int_bounded(1);
    assert_eq!(leaf_end(&node), 60);
    h.run(|cx| node.tick_or_stop(cx, &mut m, 1));
    assert!(h.jump.jump, "chance 1 always jumps");
    assert_eq!(node.status(), BehaviorStatus::Running);
    // One E float per tick, even when it does not jump.
    let mut quiet = Swim::node(0.0);
    h.jump.jump = false;
    h.world.seed_randoms(E_SEED, L_SEED, 33);
    assert!(h.run(|cx| quiet.try_start(cx, &mut m, 0)));
    h.run(|cx| quiet.tick_or_stop(cx, &mut m, 1));
    assert!(!h.jump.jump);
    let mut e = e();
    e.next_float();
    assert_eq!(next_e(&mut h), e.next_int_unbounded());
    assert_eq!(next_l(&mut h), l.next_int());
}

// ---- AnimalPanic ----

fn panic_memories() -> Memories {
    memories(&[IsPanicking, HurtBy, Walk])
}

#[test]
fn animal_panic_starts_on_its_damage_tag_or_the_panicking_flag() {
    let mut h = harness();
    // Unregistered memories fail the entry conditions.
    let mut node = AnimalPanic::node(2.0, PanicCauses::Environmental);
    let mut bare = Memories::default();
    assert!(!h.run(|cx| node.try_start(cx, &mut bare, 0)));

    let mut m = panic_memories();
    assert!(
        !h.run(|cx| node.try_start(cx, &mut m, 0)),
        "nothing happened"
    );
    let melee = DamageSource::of("minecraft:mob_attack");
    assert!(melee.is_tagged(PanicCauses::All.tag()));
    assert!(!melee.is_tagged(PanicCauses::Environmental.tag()));
    m.set(HurtBy, MemoryValue::Damage(melee.clone()));
    assert!(
        !h.run(|cx| node.try_start(cx, &mut m, 0)),
        "melee is not environmental"
    );
    let mut any = AnimalPanic::node(2.0, PanicCauses::All);
    m.set(Walk, MemoryValue::Bool(true));
    assert!(h.run(|cx| any.try_start(cx, &mut m, 5)));
    // Duration 100..=120 from L.
    assert_eq!(
        leaf_end(&any),
        5 + 100 + i64::from(l().next_int_bounded(21))
    );
    assert_eq!(m.bool(IsPanicking), Some(true));
    assert!(!m.has(Walk));
    assert_eq!(h.nav.requests, [NavRequest::Stop]);

    // The flag alone also starts it (the armadillo's environmental variant).
    let mut flagged = panic_memories();
    flagged.set(IsPanicking, MemoryValue::Bool(true));
    assert!(h.run(|cx| node.try_start(cx, &mut flagged, 0)));

    // It runs to its end, then stop forgets the flag.
    h.nav.done = false;
    h.run(|cx| any.tick_or_stop(cx, &mut m, 6));
    assert_eq!(any.status(), BehaviorStatus::Running);
    assert!(!m.has(Walk), "navigation busy: no new walk target");
    let end = leaf_end(&any);
    h.run(|cx| any.tick_or_stop(cx, &mut m, end + 1));
    assert_eq!(any.status(), BehaviorStatus::Stopped);
    assert!(!m.has(IsPanicking));
}

#[test]
fn animal_panic_runs_to_water_while_burning() {
    let mut h = harness();
    let water = plank_data::blocks::default_state("minecraft:water").unwrap();
    h.world.put(BlockPos::new(3, 64, 0), water);
    h.mob(|mob| mob.base_mut().remaining_fire_ticks = 100);
    let mut node = AnimalPanic::node(2.0, PanicCauses::All);
    let mut m = panic_memories();
    m.set(IsPanicking, MemoryValue::Bool(true));
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    h.nav.done = true;
    h.run(|cx| node.tick_or_stop(cx, &mut m, 1));
    assert_eq!(
        walk_target(&m),
        Some(WalkTarget {
            target: PositionTracker::Block(BlockPos::new(3, 64, 0)),
            speed: 2.0,
            close_enough: 0,
        })
    );
}

// ---- LookAtTargetSink ----

#[test]
fn look_at_target_sink_looks_while_visible_and_forgets_on_stop() {
    let mut h = harness();
    let mut node = LookAtTargetSink::node(45, 90);
    let mut m = memories(&[LookTarget, NearestVisibleLivingEntities]);
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)), "no look target");
    let point = Vec3::new(4.0, 65.0, 2.0);
    m.set(LookTarget, MemoryValue::Look(PositionTracker::Point(point)));
    assert!(h.run(|cx| node.try_start(cx, &mut m, 10)));
    assert_eq!(
        leaf_end(&node),
        10 + 45 + i64::from(l().next_int_bounded(46))
    );
    h.run(|cx| node.tick_or_stop(cx, &mut m, 11));
    assert_eq!(h.look.wanted, point);
    assert_eq!(h.look.look_at_cooldown, 2);

    // An entity that is not in the visible list stops it, and stop forgets the target.
    let other = add_armadillo(&mut h, Vec3::new(3.5, 64.0, 0.5));
    m.set(
        LookTarget,
        MemoryValue::Look(PositionTracker::Entity(EntityRef::Stored(other), true)),
    );
    m.set(NearestVisibleLivingEntities, visible(Vec::new()));
    h.run(|cx| node.tick_or_stop(cx, &mut m, 12));
    assert_eq!(node.status(), BehaviorStatus::Stopped);
    assert!(!m.has(LookTarget));
}

// ---- MoveToTargetSink ----

fn move_memories() -> Memories {
    memories(&[CantReachWalkTargetSince, MemoryId::Path, Walk])
}

fn walk_to(pos: BlockPos, close: i32) -> MemoryValue {
    MemoryValue::WalkTarget(WalkTarget {
        target: PositionTracker::Block(pos),
        speed: 1.5,
        close_enough: close,
    })
}

fn reaching_path(target: BlockPos) -> Path {
    Path::new(Vec::new(), target, true)
}

/// A stop short of the target while the navigation is stuck draws the retry cooldown from
/// `L`; a stop that is not stuck draws nothing.
#[test]
fn move_to_target_sink_draws_its_retry_cooldown_on_a_stuck_stop() {
    let mut h = harness();
    let far = BlockPos::new(10, 64, 0);
    let mut sink = MoveToTargetSink::new();
    let mut m = move_memories();
    m.set(Walk, walk_to(far, 0));
    h.run(|cx| sink.stop(cx, &mut m, 0));
    assert_eq!(sink.remaining_cooldown, 0);
    assert_eq!(h.world.context().random.next_int(), l().next_int());
    h.world.seed_randoms(E_SEED, L_SEED, 33);
    h.nav.stuck = true;
    m.set(Walk, walk_to(far, 0));
    h.run(|cx| sink.stop(cx, &mut m, 0));
    let mut reference = l();
    assert_eq!(sink.remaining_cooldown, reference.next_int_bounded(40));
    assert_eq!(h.world.context().random.next_int(), reference.next_int());
    assert!(!m.has(Walk));
}

#[test]
fn move_to_target_sink_paths_to_the_walk_target() {
    let mut h = harness();
    h.nav = crate::entity::ai::RecordingNavigator::accepting();
    let target = BlockPos::new(10, 64, 0);
    h.nav.path = Some(reaching_path(target));
    let mut node = MoveToTargetSink::node(150, 250);
    let mut m = move_memories();
    m.set(Walk, walk_to(target, 0));
    m.set(CantReachWalkTargetSince, MemoryValue::Long(3));
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert_eq!(leaf_end(&node), 150 + i64::from(l().next_int_bounded(101)));
    assert!(
        !m.has(CantReachWalkTargetSince),
        "a reaching path clears it"
    );
    assert_eq!(m.bool(MemoryId::Path), Some(true));
    assert_eq!(
        h.nav.requests,
        [
            NavRequest::CreatePathToPos {
                pos: target,
                reach: 0
            },
            NavRequest::MoveToPath {
                some: true,
                speed: 1.5
            },
        ]
    );
    // The PATH memory now blocks a second start.
    let mut again = MoveToTargetSink::node(150, 250);
    assert!(!h.run(|cx| again.try_start(cx, &mut m, 0)));

    // Running while the navigation goes on; a moved target repaths and restarts.
    h.nav.requests.clear();
    h.run(|cx| node.tick_or_stop(cx, &mut m, 1));
    assert_eq!(node.status(), BehaviorStatus::Running);
    assert!(h.nav.requests.is_empty());
    let moved = BlockPos::new(13, 64, 0);
    m.set(Walk, walk_to(moved, 0));
    h.run(|cx| node.tick_or_stop(cx, &mut m, 2));
    assert_eq!(
        h.nav.requests,
        [
            NavRequest::CreatePathToPos {
                pos: moved,
                reach: 0
            },
            NavRequest::MoveToPath {
                some: true,
                speed: 1.5
            },
        ]
    );

    // Navigation done: it stops, stops the navigation and forgets the walk target and path.
    h.nav.requests.clear();
    h.nav.done = true;
    h.run(|cx| node.tick_or_stop(cx, &mut m, 3));
    assert_eq!(node.status(), BehaviorStatus::Stopped);
    assert_eq!(h.nav.requests, [NavRequest::Stop]);
    assert!(!m.has(Walk) && !m.has(MemoryId::Path));
}

#[test]
fn move_to_target_sink_forgets_unreachable_and_reached_targets() {
    let mut h = harness();
    h.world.set_game_time(77);
    let mut node = MoveToTargetSink::node(150, 250);
    // No path at all: the can't-reach time is set and the walk target forgotten.
    let mut m = move_memories();
    m.set(Walk, walk_to(BlockPos::new(10, 64, 0), 0));
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 77)));
    assert_eq!(m.long(CantReachWalkTargetSince), Some(77));
    assert!(!m.has(Walk));
    // Reached (within close enough): no path asked, the can't-reach time cleared.
    h.nav.requests.clear();
    m.set(Walk, walk_to(BlockPos::new(1, 64, 1), 2));
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 78)));
    assert!(!m.has(Walk));
    assert!(!m.has(CantReachWalkTargetSince));
    assert!(h.nav.requests.is_empty());
    // No L draw for any of it.
    assert_eq!(next_l(&mut h), l().next_int());
}

#[test]
fn move_to_target_sink_cooldown_and_the_armadillo_refusal() {
    let mut h = harness();
    let mut behavior = MoveToTargetSink::new();
    behavior.remaining_cooldown = 2;
    behavior.refuse_while_scared = true;
    let mut node = MoveToTargetSink::node_with(behavior, 150, 250);
    let mut m = move_memories();
    m.set(Walk, walk_to(BlockPos::new(10, 64, 0), 0));
    // Scared: refused without counting the cooldown down.
    h.mob(|mob| {
        if let Species::Armadillo(data) = &mut mob.mob_mut().species {
            data.state = ArmadilloState::Scared;
        }
    });
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
    let BehaviorNode::Leaf(leaf) = &node else {
        unreachable!()
    };
    let BehaviorKind::MoveToTargetSink(sink) = &leaf.behavior else {
        unreachable!()
    };
    assert_eq!(sink.remaining_cooldown, 2);
    h.mob(|mob| {
        if let Species::Armadillo(data) = &mut mob.mob_mut().species {
            data.state = ArmadilloState::Idle;
        }
    });
    // Two attempts burn the cooldown; the walk target stays and nothing is asked.
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 1)));
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 2)));
    assert!(m.has(Walk));
    assert!(h.nav.requests.is_empty());
    // Then it tries again.
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 3)));
    assert!(!h.nav.requests.is_empty());
}

// ---- CountDownCooldownTicks ----

#[test]
fn count_down_cooldown_ticks_counts_to_zero_then_erases() {
    let mut h = harness();
    let mut node = CountDownCooldownTicks::node(GazeCooldownTicks);
    let mut m = memories(&[GazeCooldownTicks, TemptationCooldownTicks]);
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)), "no value");
    m.set(GazeCooldownTicks, MemoryValue::Int(3));
    m.set(TemptationCooldownTicks, MemoryValue::Int(9));
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert_eq!(leaf_end(&node), i64::from(NO_TIMEOUT));
    let mut seen = Vec::new();
    for t in 0..5 {
        h.run(|cx| node.tick_or_stop(cx, &mut m, t));
        seen.push(m.int(GazeCooldownTicks));
    }
    assert_eq!(seen, [Some(2), Some(1), Some(0), None, None]);
    assert_eq!(node.status(), BehaviorStatus::Stopped);
    assert_eq!(
        m.int(TemptationCooldownTicks),
        Some(9),
        "only its own memory"
    );
    // The start drew exactly one L `nextInt(1)`.
    let mut l = l();
    l.next_int_bounded(1);
    assert_eq!(next_l(&mut h), l.next_int());
}

#[test]
fn count_down_never_times_out() {
    let mut h = harness();
    let mut node = CountDownCooldownTicks::node(TemptationCooldownTicks);
    let mut m = memories(&[TemptationCooldownTicks]);
    m.set(TemptationCooldownTicks, MemoryValue::Int(1000));
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    h.run(|cx| node.tick_or_stop(cx, &mut m, 500));
    assert_eq!(node.status(), BehaviorStatus::Running);
    assert_eq!(m.int(TemptationCooldownTicks), Some(999));
}

// ---- DoNothing ----

#[test]
fn do_nothing_lasts_its_l_duration() {
    let mut h = harness();
    let mut node = DoNothing::node(30, 60);
    let mut m = Memories::default();
    assert!(h.run(|cx| node.try_start(cx, &mut m, 100)));
    let end = 100 + 30 + i64::from(l().next_int_bounded(31));
    assert_eq!(leaf_end(&node), end);
    h.run(|cx| node.tick_or_stop(cx, &mut m, end));
    assert_eq!(node.status(), BehaviorStatus::Running);
    h.run(|cx| node.tick_or_stop(cx, &mut m, end + 1));
    assert_eq!(node.status(), BehaviorStatus::Stopped);
}

// ---- SetEntityLookTargetSometimes ----

#[test]
fn set_entity_look_target_sometimes_waits_for_its_l_ticker() {
    let mut h = harness();
    let player = add_player(&mut h, Vec3::new(3.5, 64.0, 0.5));
    let mut node = SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60));
    let mut m = memories(&[LookTarget, NearestVisibleLivingEntities]);
    // No candidate: fails without touching the ticker.
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
    m.set(NearestVisibleLivingEntities, visible(vec![player]));
    let wait = l().next_int_bounded(31) + 30;
    let mut fired_at = None;
    for call in 1..=wait + 1 {
        if h.run(|cx| node.try_start(cx, &mut m, 0)) {
            fired_at = Some(call);
            break;
        }
        assert!(!m.has(LookTarget));
    }
    assert_eq!(fired_at, Some(wait));
    assert_eq!(
        m.get(LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(player, true)))
    );
    // A look target blocks it.
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
}

#[test]
fn set_entity_look_target_sometimes_respects_type_and_distance() {
    let mut h = harness();
    let player = add_player(&mut h, Vec3::new(7.5, 64.0, 0.5));
    let other = EntityRef::Stored(add_armadillo(&mut h, Vec3::new(2.5, 64.0, 0.5)));
    let mut node = SetEntityLookTargetSometimes::node(player_type(), 6.0, (30, 60));
    let mut m = memories(&[LookTarget, NearestVisibleLivingEntities]);
    m.set(NearestVisibleLivingEntities, visible(vec![other, player]));
    for _ in 0..100 {
        assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
    }
    // No ticker draw: the player is too far and the armadillo the wrong type.
    assert_eq!(next_l(&mut h), l().next_int());
}

// ---- RandomLookAround ----

#[test]
fn random_look_around_draws_pitch_yaw_and_cooldown_from_e() {
    let mut h = harness();
    let yaw = h.mob(|mob| mob.base().yaw);
    let eyes = h.mob(|mob| mob.eye_pos());
    let mut node = RandomLookAround::node((150, 250), 30.0, 0.0, 0.0);
    let mut m = memories(&[LookTarget, GazeCooldownTicks]);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    let mut e = e();
    let pitch = (e.next_float() * 0.0 + 0.0).clamp(-90.0, 90.0);
    let rotation = wrap_degrees(yaw + 2.0 * e.next_float() * 30.0 - 30.0);
    let dir = direction_from_rotation(pitch, rotation);
    let cooldown = e.next_int(101) + 150;
    assert_eq!(
        m.get(LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Point(Vec3::new(
            eyes.x + dir.x,
            eyes.y + dir.y,
            eyes.z + dir.z
        ))))
    );
    assert_eq!(m.int(GazeCooldownTicks), Some(cooldown));
    // It ends in the tick pass of its own start tick.
    h.run(|cx| node.tick_or_stop(cx, &mut m, 0));
    assert_eq!(node.status(), BehaviorStatus::Stopped);
    // A gaze cooldown (or a look target) keeps it from starting.
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 1)));
}

// ---- AnimalMakeLove ----

/// Gives mob `id` a brain with `ids` registered.
fn give_brain(h: &mut Harness, id: i32, ids: &[MemoryId]) {
    with_mob(h, id, |mob| {
        let mut brain = Brain::default();
        for &memory in ids {
            brain.memories.register(memory);
        }
        mob.ai.as_mut().unwrap().brain = Some(Box::new(brain));
    });
}

fn partner_memories(h: &mut Harness, id: i32) -> Memories {
    let mut out = Memories::default();
    with_mob(h, id, |mob| {
        out = mob
            .ai
            .as_ref()
            .unwrap()
            .brain
            .as_ref()
            .unwrap()
            .memories
            .clone();
    });
    out
}

const LOVE_IDS: &[MemoryId] = &[
    NearestVisibleLivingEntities,
    BreedTarget,
    Walk,
    LookTarget,
    IsPanicking,
];

#[test]
fn animal_make_love_pairs_both_partners_and_spawns_at_its_e_time() {
    let mut h = harness();
    let partner_id = add_armadillo(&mut h, Vec3::new(2.5, 64.0, 0.5));
    let partner = EntityRef::Stored(partner_id);
    let me = EntityRef::Stored(h.id);
    give_brain(&mut h, partner_id, LOVE_IDS);
    let mut node = AnimalMakeLove::node(armadillo_type(), 1.0, 1);
    let mut m = memories(LOVE_IDS);
    m.set(NearestVisibleLivingEntities, visible(vec![partner]));
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)), "not in love");
    let me_id = h.id;
    set_in_love(&mut h, me_id);
    assert!(
        !h.run(|cx| node.try_start(cx, &mut m, 0)),
        "partner not in love"
    );
    set_in_love(&mut h, partner_id);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 10)));
    // Duration 110 (L nextInt(1)), then the child time from E.
    assert_eq!(leaf_end(&node), 120);
    let child_at = 10 + 60 + i64::from(e().next_int(50));
    let BehaviorNode::Leaf(leaf) = &node else {
        unreachable!()
    };
    let BehaviorKind::AnimalMakeLove(love) = &leaf.behavior else {
        unreachable!()
    };
    assert_eq!(love.spawn_child_at, child_at);
    assert_eq!(m.entity(BreedTarget), Some(partner));
    assert_eq!(
        walk_target(&m),
        Some(WalkTarget {
            target: PositionTracker::Entity(partner, true),
            speed: 1.0,
            close_enough: 1
        })
    );
    let other = partner_memories(&mut h, partner_id);
    assert_eq!(other.entity(BreedTarget), Some(me));
    assert_eq!(
        other.get(LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(me, true)))
    );

    // Before the child time it keeps going; at it (within 3 blocks) both targets clear.
    h.run(|cx| node.tick_or_stop(cx, &mut m, child_at - 1));
    assert_eq!(m.entity(BreedTarget), Some(partner));
    h.run(|cx| node.tick_or_stop(cx, &mut m, child_at));
    assert!(!m.has(BreedTarget));
    assert!(!partner_memories(&mut h, partner_id).has(BreedTarget));
    // Without a breed target it stops and forgets walk and look targets.
    h.run(|cx| node.tick_or_stop(cx, &mut m, child_at + 1));
    assert_eq!(node.status(), BehaviorStatus::Stopped);
    assert!(!m.has(Walk) && !m.has(LookTarget));
}

#[test]
fn animal_make_love_skips_a_panicking_partner() {
    let mut h = harness();
    let partner_id = add_armadillo(&mut h, Vec3::new(2.5, 64.0, 0.5));
    give_brain(&mut h, partner_id, LOVE_IDS);
    let me_id = h.id;
    set_in_love(&mut h, me_id);
    set_in_love(&mut h, partner_id);
    with_mob(&mut h, partner_id, |mob| {
        let brain = mob.ai.as_mut().unwrap().brain.as_mut().unwrap();
        brain.memories.set(IsPanicking, MemoryValue::Bool(true));
    });
    let mut node = AnimalMakeLove::node(armadillo_type(), 1.0, 1);
    let mut m = memories(LOVE_IDS);
    m.set(
        NearestVisibleLivingEntities,
        visible(vec![EntityRef::Stored(partner_id)]),
    );
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
}

// ---- FollowTemptation ----

const TEMPT_IDS: &[MemoryId] = &[
    LookTarget,
    Walk,
    TemptationCooldownTicks,
    TemptingPlayer,
    BreedTarget,
    IsPanicking,
];

#[test]
fn follow_temptation_follows_until_close_and_cools_down() {
    let mut h = harness();
    let player = add_player(&mut h, Vec3::new(6.5, 64.0, 0.5));
    let mut behavior = FollowTemptation::new(1.25, 2.0);
    behavior.baby_close_enough = 1.0;
    let mut node = FollowTemptation::node(behavior);
    let mut m = memories(TEMPT_IDS);
    assert!(
        !h.run(|cx| node.try_start(cx, &mut m, 0)),
        "no tempting player"
    );
    m.set(TemptingPlayer, MemoryValue::Entity(player));
    m.set(TemptationCooldownTicks, MemoryValue::Int(5));
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)), "cooling down");
    m.erase(TemptationCooldownTicks);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert_eq!(leaf_end(&node), i64::from(NO_TIMEOUT));
    h.run(|cx| node.tick_or_stop(cx, &mut m, 1));
    assert_eq!(
        m.get(LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(player, true)))
    );
    assert_eq!(
        walk_target(&m),
        Some(WalkTarget {
            target: PositionTracker::Entity(player, false),
            speed: 1.25,
            close_enough: 2
        })
    );
    // Within the adult close-enough distance the walk target goes.
    h.world
        .add_player(PlayerFacts::standing(PLAYER, Vec3::new(2.0, 64.0, 0.5)));
    h.run(|cx| node.tick_or_stop(cx, &mut m, 2));
    assert!(!m.has(Walk));
    // A baby uses its own (smaller) distance: 1.5 blocks away it still walks.
    let me_id = h.id;
    set_baby(&mut h, me_id);
    h.run(|cx| node.tick_or_stop(cx, &mut m, 3));
    assert!(m.has(Walk));
    // A breed target stops it: cooldown 100, walk and look targets forgotten.
    m.set(BreedTarget, MemoryValue::Entity(player));
    h.run(|cx| node.tick_or_stop(cx, &mut m, 4));
    assert_eq!(node.status(), BehaviorStatus::Stopped);
    assert_eq!(m.int(TemptationCooldownTicks), Some(100));
    assert!(!m.has(Walk) && !m.has(LookTarget));
}

// ---- BabyFollowAdult ----

const ADULT_IDS: &[MemoryId] = &[NearestVisibleAdult, LookTarget, Walk];

#[test]
fn baby_follow_adult_walks_a_baby_to_a_distant_adult() {
    let mut h = harness();
    let adult = EntityRef::Stored(add_armadillo(&mut h, Vec3::new(8.5, 64.0, 0.5)));
    let mut node = BabyFollowAdult::node((5, 16), 1.25);
    let mut m = memories(ADULT_IDS);
    m.set(NearestVisibleAdult, MemoryValue::Entity(adult));
    assert!(
        !h.run(|cx| node.try_start(cx, &mut m, 0)),
        "an adult does not follow"
    );
    let me_id = h.id;
    set_baby(&mut h, me_id);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert_eq!(
        walk_target(&m),
        Some(WalkTarget {
            target: PositionTracker::Entity(adult, false),
            speed: 1.25,
            close_enough: 4
        })
    );
    assert_eq!(
        m.get(LookTarget),
        Some(&MemoryValue::Look(PositionTracker::Entity(adult, true)))
    );
    // A walk target blocks it; an adult closer than 5 is not followed.
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
    m.erase(Walk);
    h.mob(|mob| mob.base_mut().pos = Vec3::new(5.0, 64.0, 0.5));
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
}

#[test]
fn baby_follow_adult_asks_entity_target_follow_leader() {
    let mut h = harness();
    let hooks = Arc::new(RecordingHooks::new());
    h.world.context().hooks = hooks.clone();
    let adult = EntityRef::Stored(add_armadillo(&mut h, Vec3::new(8.5, 64.0, 0.5)));
    let me_id = h.id;
    set_baby(&mut h, me_id);
    let mut node = BabyFollowAdult::node((5, 16), 1.25);
    let mut m = memories(ADULT_IDS);
    m.set(NearestVisibleAdult, MemoryValue::Entity(adult));
    hooks.answer(HookId::EntityTarget, Answer::Cancel);
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert!(!m.has(Walk));
    hooks.answer(HookId::EntityTarget, Answer::Target(None));
    assert!(
        h.run(|cx| node.try_start(cx, &mut m, 0)),
        "no target: succeeds"
    );
    assert!(!m.has(Walk) && !m.has(LookTarget));
    assert_eq!(hooks.calls_of(HookId::EntityTarget).len(), 2);
}

// ---- RandomStroll and SetWalkTargetFromLookTarget ----

#[test]
fn random_stroll_needs_no_walk_target_and_respects_water() {
    let mut h = harness();
    let mut node = RandomStroll::node(1.0);
    let mut m = memories(&[Walk]);
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    if let Some(walk) = walk_target(&m) {
        assert_eq!((walk.speed, walk.close_enough), (1.0, 0));
        assert!(
            !h.run(|cx| node.try_start(cx, &mut m, 0)),
            "a walk target blocks it"
        );
    }
    let mut dry = RandomStroll::new(1.0);
    dry.may_stroll_from_water = false;
    let mut dry = RandomStroll::node_with(dry);
    let mut m = memories(&[Walk]);
    h.mob(|mob| mob.base_mut().physics.in_water = true);
    assert!(!h.run(|cx| dry.try_start(cx, &mut m, 0)));
    // A one-shot never shows as running.
    assert_eq!(dry.status(), BehaviorStatus::Stopped);
}

#[test]
fn set_walk_target_from_look_target_copies_the_tracker() {
    let mut h = harness();
    let mut node = SetWalkTargetFromLookTarget::node(1.0, 3);
    let mut m = memories(&[Walk, LookTarget]);
    assert!(!h.run(|cx| node.try_start(cx, &mut m, 0)), "no look target");
    let look = PositionTracker::Point(Vec3::new(3.2, 64.0, 9.9));
    m.set(LookTarget, MemoryValue::Look(look));
    assert!(h.run(|cx| node.try_start(cx, &mut m, 0)));
    assert_eq!(
        walk_target(&m),
        Some(WalkTarget {
            target: look,
            speed: 1.0,
            close_enough: 3
        })
    );
}

// ---- in a brain: priorities and the L draw order ----

#[test]
fn a_brain_starts_leaves_in_priority_order_drawing_l_in_that_order() {
    let mut h = harness();
    let spec = BrainSpec {
        sensors: &[],
        activities: vec![ActivitySpec {
            activity: Activity::Core,
            behaviors: vec![
                (2, DoNothing::node(30, 60)),
                (0, LookAtTargetSink::node(45, 90)),
                (1, CountDownCooldownTicks::node(GazeCooldownTicks)),
            ],
            requirements: Vec::new(),
            erase_on_stop: Vec::new(),
        }],
        core: Activity::Core,
        default: Activity::Idle,
    };
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    brain.memories.set(
        LookTarget,
        MemoryValue::Look(PositionTracker::Point(Vec3::new(1.0, 65.0, 1.0))),
    );
    brain.memories.set(GazeCooldownTicks, MemoryValue::Int(10));
    h.world.set_game_time(50);
    h.run(|cx| brain.tick(cx));
    let ends: Vec<(i32, i64)> = brain
        .running()
        .map(|(priority, _, node)| (priority, leaf_end(node)))
        .collect();
    let mut l = l();
    let look = 50 + 45 + i64::from(l.next_int_bounded(46));
    let cooldown = 50 + i64::from(NO_TIMEOUT + l.next_int_bounded(1));
    let idle = 50 + 30 + i64::from(l.next_int_bounded(31));
    assert_eq!(ends, [(0, look), (1, cooldown), (2, idle)]);
}

impl BehaviorNode {
    /// The memories the node registers.
    fn required_memories_list(&self) -> Vec<MemoryId> {
        let mut out = Vec::new();
        self.required_memories(&mut |m| out.push(m));
        out
    }
}
