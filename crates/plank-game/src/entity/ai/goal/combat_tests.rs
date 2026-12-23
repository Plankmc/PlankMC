//! `MeleeAttackGoal`, `RangedBowAttackGoal` and `SpearUseGoal`.

use plank_items::components::equippable::EquipmentSlot;
use plank_types::{BlockPos, Vec3};

use super::*;
use crate::entity::ai::goal::target::gl_test_support::*;
use crate::entity::ai::path::path::{Path, PathNode};
use crate::entity::ai::test_support::Harness;
use crate::entity::ai::{NavRequest, RecordingNavigator};
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;

fn path_to(x: i32, z: i32) -> Path {
    let node = PathNode {
        x,
        y: 64,
        z,
        ..PathNode::default()
    };
    Path::new(vec![node], BlockPos::new(x, 64, z), true)
}

/// A stone column at block `x` between the mob and its quarry, so the sight ray
/// to the quarry is blocked.
fn wall_at(h: &mut Harness, x: i32) {
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    for y in 63..68 {
        h.world.put(BlockPos::new(x, y, 0), stone);
    }
}

fn with_target(name: &str, at: Vec3) -> (Harness, EntityRef) {
    let mut h = harness(name, Vec3::new(0.5, 64.0, 0.5));
    let villager = add_mob(&mut h, "villager", at);
    let target = EntityRef::Stored(villager);
    set_target(&mut h, Some(target));
    (h, target)
}

#[test]
fn melee_can_use_once_per_twenty_game_ticks() {
    let (mut h, _) = with_target("zombie", Vec3::new(6.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Zombie, 1.0, false);
    h.nav.path = Some(path_to(6, 0));
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "a fresh goal waits 20 game ticks"
    );
    h.world.set_game_time(20);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert!(!h.run(|cx| goal.can_use(cx)), "checked this tick already");
    h.world.set_game_time(40);
    h.nav.path = None;
    assert!(!h.run(|cx| goal.can_use(cx)), "no path and out of reach");
}

#[test]
fn melee_in_reach_needs_no_path() {
    let (mut h, target) = with_target("zombie", Vec3::new(1.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    h.world.set_game_time(100);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert!(h.mob(|mob| within_melee_range(mob, target)));
    let (mut far, far_target) = with_target("zombie", Vec3::new(3.5, 64.0, 0.5));
    assert!(!far.mob(|mob| within_melee_range(mob, far_target)));
}

#[test]
fn melee_start_and_stop_toggle_aggression_and_the_path() {
    let (mut h, _) = with_target("skeleton", Vec3::new(6.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Skeleton, 1.2, false);
    h.nav = RecordingNavigator::accepting();
    goal.path = Some(path_to(6, 0));
    h.run(|cx| goal.start(cx));
    let id = h.id;
    assert!(mob(&h, id).mob.aggressive);
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToPath {
            some: true,
            speed: 1.2
        }]
    );
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.stop(cx));
    assert!(!mob(&h, id).mob.aggressive);
    assert_eq!(h.nav.requests.last(), Some(&NavRequest::Stop));
    assert!(!h.run(|cx| goal.can_continue(cx)), "the navigation is done");
    assert!(
        mob(&h, id).mob.target.is_some(),
        "a villager target is kept"
    );
}

#[test]
fn melee_tick_repaths_with_its_draws() {
    let (mut h, target) = with_target("zombie", Vec3::new(6.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Zombie, 1.0, false);
    h.nav = RecordingNavigator::accepting();
    h.nav.path = Some(path_to(6, 0));
    seed_e(&mut h, 11);
    h.run(|cx| goal.tick(cx));
    // Never pathed: no 5 % draw; the delay `4 + nextInt(7)` (unchanged: every tick).
    let mut reference = JavaRandom::new(11);
    let delay = 4 + reference.next_int(7);
    assert_eq!(goal.ticks_until_repath, delay);
    assert_eq!(goal.pathed_target, Vec3::new(6.5, 64.0, 0.5));
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToEntityReach {
            target,
            reach: 0,
            speed: 1.0
        }]
    );
    assert_eq!(next_e(&mut h), reference.next_int_unbounded());
    // A failed search adds 15.
    let mut goal = MeleeAttackGoal::new(MeleeKind::Zombie, 1.0, false);
    h.nav.path = None;
    seed_e(&mut h, 11);
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal.ticks_until_repath, delay + 15);
    // The zombie raises its arms only after 5 ticks.
    let id = h.id;
    assert!(!mob(&h, id).mob.aggressive);
}

#[test]
fn melee_tick_rolls_five_percent_when_the_target_stood_still() {
    let (mut h, _) = with_target("zombie", Vec3::new(6.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    goal.pathed_target = Vec3::new(6.5, 64.0, 0.5);
    seed_e(&mut h, 2);
    h.run(|cx| goal.tick(cx));
    let mut reference = JavaRandom::new(2);
    let repath = reference.next_float() < 0.05;
    if repath {
        reference.next_int(7);
    }
    assert_eq!(next_e(&mut h), reference.next_int_unbounded());
}

#[test]
fn ranged_bow_needs_a_bow_and_a_target() {
    let (mut h, _) = with_target("skeleton", Vec3::new(10.5, 64.0, 0.5));
    let mut goal = RangedBowAttackGoal::new(1.0, 20, 15.0);
    assert!(!h.run(|cx| goal.can_use(cx)));
    let id = h.id;
    mob_mut(&mut h, id).mob.equipment.set(
        EquipmentSlot::Mainhand,
        plank_items::ItemStack::of(item("bow"), 1),
    );
    assert!(h.run(|cx| goal.can_use(cx)));
    h.run(|cx| goal.start(cx));
    assert!(mob(&h, id).mob.aggressive);
}

#[test]
fn ranged_bow_draws_after_its_interval_and_strafes_after_twenty_seen_ticks() {
    let (mut h, target) = with_target("skeleton", Vec3::new(10.5, 64.0, 0.5));
    let mut goal = RangedBowAttackGoal::new(1.0, 20, 15.0);
    let id = h.id;
    mob_mut(&mut h, id).mob.equipment.set(
        EquipmentSlot::Mainhand,
        plank_items::ItemStack::of(item("bow"), 1),
    );
    h.run(|cx| goal.start(cx));
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal.see_time, 1);
    assert_eq!(goal.strafing_time, -1);
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToEntity { target, speed: 1.0 }]
    );
    // attackTime −1 → −2: the bow is raised at once.
    assert!(mob(&h, id).living.use_state.is_using());
    for _ in 0..19 {
        h.sensing.clear();
        h.run(|cx| goal.tick(cx));
    }
    assert_eq!(goal.see_time, 20);
    assert_eq!(
        goal.strafing_time, 0,
        "within 15 blocks and seen for 20 ticks"
    );
    assert_eq!(h.nav.requests.last(), Some(&NavRequest::Stop));
    h.run(|cx| goal.stop(cx));
    assert!(!mob(&h, id).living.use_state.is_using());
    assert_eq!((goal.see_time, goal.attack_time), (0, -1));
}

#[test]
fn spear_needs_a_kinetic_weapon() {
    let (mut h, _) = with_target("zombie", Vec3::new(6.5, 64.0, 0.5));
    let mut goal = SpearUseGoal::new(1.0, 1.0, 10.0, 2.0);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert!(!h.run(|cx| goal.can_continue(cx)), "no state");
    h.run(|cx| goal.start(cx));
    assert!(goal.state.is_some());
    h.run(|cx| goal.stop(cx));
    assert!(goal.state.is_none());
}

#[test]
fn mob_look_at_turns_the_body_by_at_most_the_step() {
    let (mut h, target) = with_target("skeleton", Vec3::new(0.5, 64.0, 10.5));
    h.mob(|mob| mob.base_mut().yaw = 10.0);
    h.mob(|mob| mob_look_at(mob, target, 30.0, 30.0));
    let yaw = h.mob(|mob| mob.base().yaw);
    assert!(yaw.abs() < 1e-3, "south is yaw 0, got {yaw}");
    let (mut h, target) = with_target("skeleton", Vec3::new(10.5, 64.0, 0.5));
    h.mob(|mob| mob.base_mut().yaw = 0.0);
    h.mob(|mob| mob_look_at(mob, target, 30.0, 30.0));
    let yaw = h.mob(|mob| mob.base().yaw);
    assert!(
        (yaw + 30.0).abs() < 1e-3,
        "east is −90, one 30° step: {yaw}"
    );
    let _ = h.world.game_time();
}

// =============================================================================================
// RangedZombie's ranged attack (frostbite, 26.4)
// =============================================================================================

fn ice_ball() -> plank_items::ItemId {
    plank_items::ItemId::from_name("minecraft:ice_ball").unwrap()
}

fn equip_ice_ball(h: &mut Harness) {
    let id = h.id;
    mob_mut(h, id).mob.equipment.set(
        EquipmentSlot::Mainhand,
        plank_items::ItemStack::of(ice_ball(), 1),
    );
}

fn zombie_ranged() -> crate::entity::ai::goal::ranged::RangedAttackGoal {
    crate::entity::ai::goal::ranged::RangedAttackGoal::ranged_zombie(ice_ball())
}

/// The 25 and 9 thresholds are squared distances: 4 blocks is inside both, 6 and 10 are
/// outside 25, 17 is beyond the 16-block maximum range. Without the ice ball the goal never
/// runs.
#[test]
fn ranged_zombie_window_is_squared_and_needs_the_ice_ball() {
    for (dx, expected) in [(4, false), (6, true), (10, true), (17, false)] {
        let (mut h, _) = with_target("frostbite", Vec3::new(f64::from(dx) + 0.5, 64.0, 0.5));
        let mut goal = zombie_ranged();
        h.nav.path = Some(path_to(dx, 0));
        assert!(!h.run(|cx| goal.can_use(cx)), "{dx}: no ice ball");
        equip_ice_ball(&mut h);
        assert_eq!(h.run(|cx| goal.can_use(cx)), expected, "{dx} blocks");
    }
}

/// At 4 blocks a reachable path keeps it from shooting; an unreachable one allows it.
#[test]
fn ranged_zombie_shoots_at_four_blocks_only_when_the_path_cannot_reach() {
    let (mut h, _) = with_target("frostbite", Vec3::new(4.5, 64.0, 0.5));
    equip_ice_ball(&mut h);
    let mut goal = zombie_ranged();
    h.nav.path = Some(path_to(4, 0));
    assert!(!h.run(|cx| goal.can_use(cx)), "the path reaches");
    let node = PathNode {
        x: 4,
        y: 64,
        z: 0,
        ..PathNode::default()
    };
    h.nav.path = Some(Path::new(vec![node], BlockPos::new(4, 64, 0), false));
    assert!(h.run(|cx| goal.can_use(cx)), "the path cannot reach");
}

/// Start sets the aggressive flag and the ranged state; stop clears them.
#[test]
fn ranged_zombie_start_and_stop_toggle_aggression() {
    let (mut h, _) = with_target("frostbite", Vec3::new(6.5, 64.0, 0.5));
    equip_ice_ball(&mut h);
    let mut goal = zombie_ranged();
    let id = h.id;
    h.run(|cx| goal.start(cx));
    assert!(goal.is_ranged);
    assert!(mob(&h, id).mob.aggressive);
    h.run(|cx| goal.stop(cx));
    assert!(!goal.is_ranged);
    assert!(!mob(&h, id).mob.aggressive);
}

/// In range the frostbite keeps moving to the target (its `stopWhenInRange` is false).
#[test]
fn ranged_zombie_keeps_moving_in_range() {
    let (mut h, target) = with_target("frostbite", Vec3::new(4.5, 64.0, 0.5));
    equip_ice_ball(&mut h);
    h.nav = RecordingNavigator::accepting();
    h.nav.path = Some(path_to(4, 0));
    let mut goal = zombie_ranged();
    goal.target = Some(target);
    h.run(|cx| goal.tick(cx));
    assert!(!h.nav.requests.contains(&NavRequest::Stop));
    assert!(
        h.nav
            .requests
            .iter()
            .any(|r| matches!(r, NavRequest::MoveToEntity { .. }))
    );
}

/// A target that comes inside 3 blocks with a clear path ends the goal, even though the
/// base goal would continue while the navigation runs.
#[test]
fn ranged_zombie_stops_when_the_target_is_close_and_reachable() {
    let (mut h, target) = with_target("frostbite", Vec3::new(3.5, 64.0, 0.5));
    equip_ice_ball(&mut h);
    h.nav = RecordingNavigator::accepting();
    h.nav.path = Some(path_to(3, 0));
    let mut goal = zombie_ranged();
    goal.target = Some(target);
    assert!(!h.run(|cx| goal.can_continue(cx)));
}

/// One attack sends exactly one main-hand swing event.
#[test]
fn ranged_zombie_swings_once_per_attack() {
    let (mut h, target) = with_target("frostbite", Vec3::new(6.5, 64.0, 0.5));
    equip_ice_ball(&mut h);
    h.nav = RecordingNavigator::accepting();
    let mut goal = zombie_ranged();
    goal.target = Some(target);
    goal.see_time = 5;
    goal.attack_time = 1;
    h.run(|cx| goal.tick(cx));
    let swings = h
        .world
        .context_ref()
        .events
        .entities
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                crate::entity::events::EntityEvent::SwingAnimation { .. }
            )
        })
        .count();
    assert_eq!(swings, 1);
}

/// A melee hit queues the main-hand swing before the hurt's events (vanilla's
/// `checkAndPerformAttack`: the cooldown resets, the mob swings, then `doHurtTarget` sends
/// the damage event, the hurt animation and the hurt sound).
#[test]
fn melee_swings_before_the_hurt() {
    use crate::entity::events::EntityEvent;

    let (mut h, target) = with_target("zombie", Vec3::new(1.5, 64.0, 0.5));
    h.nav = RecordingNavigator::accepting();
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    goal.ticks_until_attack = 0;
    h.run(|cx| goal.check_and_perform_attack(cx, target));
    let events = h.world.context_ref().events.entities.events();
    let swing = events
        .iter()
        .position(|event| matches!(event, EntityEvent::SwingAnimation { .. }))
        .expect("a swing");
    let hurt = events
        .iter()
        .position(|event| {
            matches!(
                event,
                EntityEvent::DamageEvent { .. }
                    | EntityEvent::EntityEvent { .. }
                    | EntityEvent::Sound { .. }
            )
        })
        .expect("the hurt's events");
    assert!(swing < hurt, "{events:?}");
    let EntityEvent::SwingAnimation {
        id,
        hand,
        kind,
        duration,
    } = &events[swing]
    else {
        unreachable!()
    };
    // The empty main hand: WHACK for 6 ticks (the mob gets no self copy, like vanilla).
    assert_eq!(
        (*id, *hand, *kind, *duration),
        (h.id, 0, 1, 6),
        "{events:?}"
    );
}

/// Gates audit: a frostbite's melee hit restarts the cooldown at its own interval, 30 ticks
/// (26.4 `MeleeAttackGoal.resetAttackCooldown`); a zombie's stays 20. The goals are the ones
/// the mobs registered.
#[test]
fn gates_frostbite_melee_cooldown_is_thirty_ticks() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        for (name, expected) in [("zombie", 20), ("frostbite", 30)] {
            let (mut h, target) = with_target(name, Vec3::new(1.5, 64.0, 0.5));
            h.nav = RecordingNavigator::accepting();
            let id = h.id;
            let mut goal = mob(&h, id)
                .ai
                .as_deref()
                .unwrap()
                .goals
                .goals
                .iter()
                .find_map(|wrapped| match &wrapped.goal {
                    crate::entity::ai::goal::GoalKind::MeleeAttack(goal) => Some(goal.clone()),
                    _ => None,
                })
                .unwrap();
            assert!(h.mob(|mob| within_melee_range(mob, target)));
            h.run(|cx| goal.tick(cx));
            assert_eq!(goal.ticks_until_attack, expected, "{name}");
        }
    });
}

/// The body turn toward an eye level target off the diagonal: the pitch is measured
/// against the ground span (3-4-5), the yaw step is capped by the first limit and the
/// pitch step by the second.
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the expected angles use the same (float) casts as the code under test"
)]
fn mob_look_at_pitch_uses_the_ground_span_and_the_limits_stay_put() {
    let (mut h, target) = with_target("skeleton", Vec3::new(3.5, 66.0, 4.5));
    let (rise, expected_yaw) = h.mob(|mob| {
        let facts = mob.living(target).expect("a living target");
        let rise = facts.eye_pos.y - mob.eye_pos().y;
        let yaw = (crate::util::mth::atan2(4.0, 3.0) * 180.0 / f64::from(std::f32::consts::PI))
            as f32
            - 90.0;
        (rise, yaw)
    });
    let expected_pitch =
        (-(crate::util::mth::atan2(rise, 5.0) * 180.0 / f64::from(std::f32::consts::PI))) as f32;
    // No yaw step allowed: the yaw stays, the pitch reaches its angle in one step.
    h.mob(|mob| {
        mob.base_mut().yaw = 0.0;
        mob.base_mut().pitch = 0.0;
        mob_look_at(mob, target, 0.0, 90.0);
    });
    assert_eq!(h.mob(|mob| mob.base().yaw), 0.0);
    let pitch = h.mob(|mob| mob.base().pitch);
    assert!(
        (pitch - expected_pitch).abs() < 1e-4,
        "pitch {pitch}, expected {expected_pitch} from a rise of {rise} over a span of 5"
    );
    // No pitch step allowed: the pitch stays, the yaw reaches its angle in one step.
    let (mut h, target) = with_target("skeleton", Vec3::new(3.5, 66.0, 4.5));
    h.mob(|mob| {
        mob.base_mut().yaw = 0.0;
        mob.base_mut().pitch = 0.0;
        mob_look_at(mob, target, 90.0, 0.0);
    });
    assert_eq!(h.mob(|mob| mob.base().pitch), 0.0);
    let yaw = h.mob(|mob| mob.base().yaw);
    assert!(
        (yaw - expected_yaw).abs() < 1e-4,
        "yaw {yaw}, expected {expected_yaw}"
    );
}

/// The check stamp is claimed before the target tests: a check that finds no target
/// still rate-limits the next twenty ticks.
#[test]
fn melee_can_use_claims_its_stamp_before_the_target_tests() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    h.world.set_game_time(100);
    assert!(!h.run(|cx| goal.can_use(cx)), "no target");
    assert_eq!(
        goal.last_can_use_check, 100,
        "the failed check still stamps"
    );
    let villager = add_mob(&mut h, "villager", Vec3::new(6.5, 64.0, 0.5));
    set_target(&mut h, Some(EntityRef::Stored(villager)));
    h.nav.path = Some(path_to(6, 0));
    h.world.set_game_time(119);
    assert!(
        !h.run(|cx| goal.can_use(cx)),
        "still inside the twenty ticks"
    );
    h.world.set_game_time(120);
    assert!(h.run(|cx| goal.can_use(cx)));
}

/// The repath pause grows with the gap (more than 32 blocks, then more than 16), a
/// moved quarry repaths with no chance draw, and an unseen quarry neither repaths
/// nor draws.
#[test]
fn melee_repath_pause_tiers_and_the_drawfree_paths() {
    for (blocks, bonus) in [(40_i32, 10), (20, 5), (6, 0)] {
        let dx = f64::from(blocks);
        let (mut h, _) = with_target("zombie", Vec3::new(dx + 0.5, 64.0, 0.5));
        let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
        h.nav = RecordingNavigator::accepting();
        h.nav.path = Some(path_to(blocks, 0));
        seed_e(&mut h, 11);
        h.run(|cx| goal.tick(cx));
        let mut reference = JavaRandom::new(11);
        let delay = 4 + reference.next_int(7) + bonus;
        assert_eq!(goal.ticks_until_repath, delay, "{dx} blocks");
        assert_eq!(
            next_e(&mut h),
            reference.next_int_unbounded(),
            "{dx} blocks"
        );
    }
    // The quarry moved a block or more: no chance draw before the interval draw.
    let (mut h, _) = with_target("zombie", Vec3::new(6.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    goal.pathed_target = Vec3::new(0.5, 64.0, 0.5);
    h.nav = RecordingNavigator::accepting();
    h.nav.path = Some(path_to(6, 0));
    seed_e(&mut h, 11);
    h.run(|cx| goal.tick(cx));
    let mut reference = JavaRandom::new(11);
    let delay = 4 + reference.next_int(7);
    assert_eq!(goal.ticks_until_repath, delay);
    assert_eq!(next_e(&mut h), reference.next_int_unbounded());
    // Unseen and not followed unseen: nothing repaths and nothing is drawn.
    let (mut h, _) = with_target("zombie", Vec3::new(6.5, 64.0, 0.5));
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    goal.pathed_target = Vec3::new(6.5, 64.0, 0.5);
    h.nav = RecordingNavigator::accepting();
    wall_at(&mut h, 3);
    seed_e(&mut h, 11);
    h.run(|cx| goal.tick(cx));
    assert!(h.nav.requests.is_empty(), "{:?}", h.nav.requests);
    assert_eq!(goal.ticks_until_repath, 0);
    assert_eq!(next_e(&mut h), JavaRandom::new(11).next_int_unbounded());
}

/// The attack check needs all three: a due cooldown alone does not swing at an
/// unseen quarry in reach, and a sighted quarry is not hit while the cooldown runs.
#[test]
fn melee_attack_check_needs_a_due_cooldown_and_sight() {
    use crate::entity::events::EntityEvent;

    let (mut h, target) = with_target("zombie", Vec3::new(1.5, 64.0, 0.5));
    h.nav = RecordingNavigator::accepting();
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    goal.ticks_until_attack = 5;
    h.run(|cx| goal.check_and_perform_attack(cx, target));
    assert_eq!(goal.ticks_until_attack, 5, "the cooldown is not restarted");
    assert!(
        !h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, EntityEvent::SwingAnimation { .. })),
        "no swing while the cooldown runs"
    );

    let (mut h, target) = with_target("zombie", Vec3::new(1.5, 64.0, 0.5));
    h.nav = RecordingNavigator::accepting();
    wall_at(&mut h, 1);
    let mut goal = MeleeAttackGoal::new(MeleeKind::Plain, 1.0, false);
    goal.ticks_until_attack = 0;
    h.run(|cx| goal.can_use(cx));
    h.run(|cx| goal.check_and_perform_attack(cx, target));
    assert_eq!(
        goal.ticks_until_attack, 0,
        "the cooldown is not restarted unseen"
    );
    assert!(
        !h.world
            .context_ref()
            .events
            .entities
            .events()
            .iter()
            .any(|event| matches!(event, EntityEvent::SwingAnimation { .. })),
        "no swing at an unseen quarry"
    );
}

/// The polar bear's kind step runs in `stop` after the shared steps: the bear
/// stands down, the aggression clears and the navigation stops.
#[test]
fn melee_stop_stands_the_polar_bear_down() {
    let (mut h, _) = with_target("polar_bear", Vec3::new(6.5, 64.0, 0.5));
    h.nav = RecordingNavigator::accepting();
    let mut goal = MeleeAttackGoal::new(MeleeKind::PolarBear, 1.25, true);
    let id = h.id;
    h.mob(|mob| crate::entity::mob::kinds::polar_bear::set_standing(mob, true));
    h.mob(|mob| mob.mob_mut().mob.aggressive = true);
    h.run(|cx| goal.stop(cx));
    let standing = matches!(
        mob(&h, id).species,
        crate::entity::mob::species::Species::PolarBear(ref data) if data.standing
    );
    assert!(!standing, "the bear stands down");
    assert!(!mob(&h, id).mob.aggressive);
    assert_eq!(h.nav.requests.last(), Some(&NavRequest::Stop));
}

/// The leap window is two to four blocks inclusive on the squared gap: both ends
/// leap, outside draws nothing, and the quarry is stored before the window test.
#[test]
fn leap_window_bounds_are_inclusive_and_drawfree_outside() {
    let hit_seed = (0..100_000_i64)
        .find(|&seed| JavaRandom::new(seed).next_int(reduced_tick_delay(5)) == 0)
        .unwrap();
    for dx in [2.0, 4.0] {
        let (mut h, target) = with_target("wolf", Vec3::new(dx + 0.5, 64.0, 0.5));
        h.mob(|mob| mob.base_mut().on_ground = true);
        let mut goal = LeapAtTargetGoal::new(0.4);
        seed_e(&mut h, hit_seed);
        assert!(
            h.run(|cx| goal.can_use(cx)),
            "{dx} blocks is inside the window"
        );
        assert_eq!(goal.target, Some(target));
    }
    for dx in [1.0, 5.0] {
        let (mut h, target) = with_target("wolf", Vec3::new(dx + 0.5, 64.0, 0.5));
        h.mob(|mob| mob.base_mut().on_ground = true);
        let mut goal = LeapAtTargetGoal::new(0.4);
        seed_e(&mut h, hit_seed);
        assert!(!h.run(|cx| goal.can_use(cx)), "{dx} blocks is outside");
        assert_eq!(goal.target, Some(target), "stored before the window test");
        assert_eq!(
            next_e(&mut h),
            JavaRandom::new(hit_seed).next_int_unbounded(),
            "no draw outside the window"
        );
    }
    // Airborne: stored, no draw.
    let (mut h, target) = with_target("wolf", Vec3::new(3.5, 64.0, 0.5));
    h.mob(|mob| mob.base_mut().on_ground = false);
    let mut goal = LeapAtTargetGoal::new(0.4);
    seed_e(&mut h, hit_seed);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.target, Some(target));
    assert_eq!(
        next_e(&mut h),
        JavaRandom::new(hit_seed).next_int_unbounded()
    );
}

/// Circling flips two chances in order (clockwise, then backwards) when the
/// circling counter reaches twenty, and the sight counter restarts through zero
/// when the quarry slips from sight.
#[test]
fn ranged_bow_flips_its_circling_chances_in_order_and_restarts_its_sight_count() {
    let (mut h, _) = with_target("skeleton", Vec3::new(10.5, 64.0, 0.5));
    let mut goal = RangedBowAttackGoal::new(1.0, 20, 15.0);
    goal.see_time = 25;
    goal.strafing_time = 19;
    goal.attack_time = 50;
    seed_e(&mut h, 7);
    h.run(|cx| goal.tick(cx));
    let mut reference = JavaRandom::new(7);
    let flip_clockwise = reference.next_float() < 0.3;
    let flip_backwards = reference.next_float() < 0.3;
    assert_eq!(goal.strafing_clockwise, flip_clockwise, "the first draw");
    assert_eq!(goal.strafing_backwards, flip_backwards, "the second draw");
    assert_eq!(goal.strafing_time, 0);
    assert_eq!(goal.see_time, 26);
    assert_eq!(goal.attack_time, 49, "counted down while not drawing");
    assert_eq!(next_e(&mut h), reference.next_int_unbounded());

    let (mut h, _) = with_target("skeleton", Vec3::new(10.5, 64.0, 0.5));
    let mut goal = RangedBowAttackGoal::new(1.0, 20, 15.0);
    goal.see_time = 5;
    goal.attack_time = 50;
    wall_at(&mut h, 5);
    seed_e(&mut h, 3);
    h.run(|cx| goal.tick(cx));
    assert_eq!(
        goal.see_time, -1,
        "restarted through zero, then one unseen tick"
    );
    assert_eq!(goal.strafing_time, -1);
    assert_eq!(next_e(&mut h), JavaRandom::new(3).next_int_unbounded());
}

/// The spear cycle: far away it repositions without engaging; inside the approach
/// distance it lowers the spear; when the engage count runs out the spear is
/// lowered and the fleeing count starts.
#[test]
fn spear_engages_inside_approach_and_lowers_the_spear_when_the_count_runs_out() {
    let equip_spear = |h: &mut Harness| {
        let id = h.id;
        mob_mut(h, id).mob.equipment.set(
            EquipmentSlot::Mainhand,
            plank_items::ItemStack::of(item("iron_spear"), 1),
        );
    };
    // Far: repositioning only.
    let (mut h, target) = with_target("zombie", Vec3::new(20.5, 64.0, 0.5));
    equip_spear(&mut h);
    h.nav = RecordingNavigator::new();
    let mut goal = SpearUseGoal::new(1.0, 1.0, 10.0, 2.0);
    h.run(|cx| goal.start(cx));
    h.run(|cx| goal.tick(cx));
    let id = h.id;
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToEntity { target, speed: 1.0 }]
    );
    assert_eq!(goal.state.as_ref().expect("a state").engage_time, -1);
    assert!(!mob(&h, id).living.use_state.is_using());

    // Inside the approach distance: the spear is raised and the count starts
    // (and already counts down this tick).
    let (mut h, _) = with_target("zombie", Vec3::new(5.5, 64.0, 0.5));
    equip_spear(&mut h);
    h.nav = RecordingNavigator::new();
    let mut goal = SpearUseGoal::new(1.0, 1.0, 10.0, 2.0);
    h.run(|cx| goal.start(cx));
    h.run(|cx| goal.tick(cx));
    let id = h.id;
    let state = goal.state.as_ref().expect("a state");
    assert!(
        state.engage_time > 0,
        "engaged for {} ticks",
        state.engage_time
    );
    assert!(
        mob(&h, id).living.use_state.is_using(),
        "the spear is raised"
    );

    // The count runs out: the spear lowers and fleeing starts at one, then ticks up.
    let mut goal = SpearUseGoal::new(1.0, 1.0, 10.0, 2.0);
    h.run(|cx| goal.start(cx));
    if let Some(state) = goal.state.as_mut() {
        state.engage_time = 1;
    }
    h.run(|cx| goal.tick(cx));
    let state = goal.state.as_ref().expect("a state");
    assert_eq!(state.engage_time, 0);
    assert!(
        !mob(&h, id).living.use_state.is_using(),
        "the spear is lowered"
    );
    assert_eq!(state.fleeing_time, 2, "set to one, then ticked once");
}

/// Gates audit: 26.4 `RangedZombie.shouldDoRangedAttack` reads the mob's own target, so the
/// ranged goal ends when the mob lost it, even with the old target alive and a path running.
#[test]
fn gates_ranged_zombie_goal_ends_without_a_target() {
    plank_data::game_data::with_version(plank_data::GameVersion::V26_4, || {
        let (mut h, _) = with_target("frostbite", Vec3::new(8.5, 64.0, 0.5));
        equip_ice_ball(&mut h);
        h.nav = RecordingNavigator::accepting();
        let mut goal = zombie_ranged();
        assert!(h.run(|cx| goal.can_use(cx)));
        h.run(|cx| goal.start(cx));
        h.run(|cx| goal.tick(cx));
        assert!(h.run(|cx| goal.can_continue(cx)), "with its target");
        set_target(&mut h, None);
        assert!(!h.run(|cx| goal.can_continue(cx)), "without a target");
    });
}

/// A zombie with an iron spear riding a mob of type `mount`, its target a villager `gap`
/// blocks east.
fn spear_rider(mount: &str, gap: f64) -> (Harness, EntityRef) {
    let (mut h, target) = with_target("zombie", Vec3::new(0.5 + gap, 64.0, 0.5));
    let id = h.id;
    mob_mut(&mut h, id).mob.equipment.set(
        EquipmentSlot::Mainhand,
        plank_items::ItemStack::of(item("iron_spear"), 1),
    );
    let vehicle = add_mob(&mut h, mount, Vec3::new(0.5, 64.0, 0.5));
    assert!(crate::entity::mount::mount(&mut h.world, id, vehicle));
    h.nav = RecordingNavigator::new();
    (h, target)
}

/// Every speed of the goal is times the mount's `chargeSpeedModifier`: repositioning,
/// charging and fleeing.
#[test]
fn a_mounted_spear_goal_moves_at_the_mounts_speed() {
    let modifier = f64::from(1.4_f32);
    let goal = || SpearUseGoal::new(1.0, 0.5, 10.0, 2.0);
    let (mut h, target) = spear_rider("zombie_horse", 20.0);
    let mut far = goal();
    h.run(|cx| far.start(cx));
    h.run(|cx| far.tick(cx));
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToEntity {
            target,
            speed: modifier * 0.5
        }]
    );

    let (mut h, target) = spear_rider("zombie_horse", 6.0);
    let mut near = goal();
    h.run(|cx| near.start(cx));
    h.run(|cx| near.tick(cx));
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToEntity {
            target,
            speed: modifier
        }]
    );
    h.nav.requests.clear();
    near.state.as_mut().expect("a state").away_pos = Some(Vec3::new(-4.5, 64.0, 0.5));
    h.run(|cx| near.tick(cx));
    assert_eq!(
        h.nav.requests,
        [NavRequest::MoveToPos {
            x: -4.5,
            y: 64.0,
            z: 0.5,
            speed: modifier * 0.5
        }]
    );
}

/// The farthest the goal picks its flee point from the mob, over many draws, in blocks on
/// either axis.
fn farthest_flee(mounted: bool) -> f64 {
    let (mut h, _) = spear_rider("pig", 1.0);
    h.nav.stable = true;
    let id = h.id;
    if !mounted {
        crate::entity::mount::dismount(&mut h.world, id);
    }
    let stone = plank_data::blocks::default_state("minecraft:stone").expect("stone");
    for x in -16..=16 {
        for z in -16..=16 {
            h.world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let mut farthest: f64 = 0.0;
    for seed in 0..200 {
        seed_e(&mut h, seed);
        let mut goal = SpearUseGoal::new(1.0, 1.0, 10.0, 2.0);
        h.run(|cx| goal.start(cx));
        goal.state.as_mut().expect("a state").engage_time = 1;
        h.run(|cx| goal.tick(cx));
        let from = h.mob(|mob| mob.base().pos);
        if let Some(away) = goal.state.as_ref().and_then(|state| state.away_pos) {
            farthest = farthest
                .max((away.x - from.x).abs())
                .max((away.z - from.z).abs());
        }
    }
    farthest
}

/// A passenger flees 2 blocks farther: 11 to 13 blocks from the quarry's side, not 9 to 11.
#[test]
fn a_mounted_spear_goal_flees_two_blocks_farther() {
    let on_foot = farthest_flee(false);
    let mounted = farthest_flee(true);
    assert!(on_foot <= 11.0, "{on_foot}");
    assert!(mounted > 11.0, "{mounted}");
}
