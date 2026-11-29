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
        [
            NavRequest::CreatePathToEntity { target, reach: 0 },
            NavRequest::MoveToPath {
                some: true,
                speed: 1.0
            }
        ]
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
