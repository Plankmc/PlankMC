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
