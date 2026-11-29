//! `LookAtPlayerGoal` and `RandomLookAroundGoal`.

use plank_items::ItemId;
use plank_types::Vec3;

use super::*;
use crate::entity::ai::goal::reduced_tick_delay;
use crate::entity::ai::goal::target::gl_test_support::*;
use crate::util::java_random::JavaRandom;

/// A seed whose first `nextFloat` is under `p` (or not, when `under` is false).
fn seed_with_float(p: f32, under: bool) -> i64 {
    (0..100_000)
        .find(|seed| (JavaRandom::new(*seed).next_float() < p) == under)
        .expect("seed")
}

#[test]
fn look_at_player_rolls_then_finds_the_nearest_player() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = LookAtPlayerGoal::new(EntityClass::Player, 6.0);
    add_player(&mut h, 100, Vec3::new(4.5, 64.0, 0.5), ItemId::AIR);
    add_player(&mut h, 101, Vec3::new(2.5, 64.0, 0.5), ItemId::AIR);
    add_player(&mut h, 102, Vec3::new(20.5, 64.0, 0.5), ItemId::AIR);
    let miss = seed_with_float(0.02, false);
    seed_e(&mut h, miss);
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(
        next_e(&mut h),
        expected(miss, |r| {
            r.next_float();
        })
    );
    let hit = seed_with_float(0.02, true);
    seed_e(&mut h, hit);
    assert!(h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.look_at, Some(EntityRef::Player(101)));
    // The look time: `adjustedTickDelay(40 + nextInt(40))`, halved (not an every-tick goal).
    seed_e(&mut h, 9);
    h.run(|cx| goal.start(cx));
    let drawn = JavaRandom::new(9).next_int(40);
    assert_eq!(goal.look_time, reduced_tick_delay(40 + drawn));
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.run(|cx| goal.tick(cx));
    assert_eq!(goal.look_time, reduced_tick_delay(40 + drawn) - 1);
    assert!(h.look.is_looking_at_target());
    goal.look_time = 0;
    assert!(!h.run(|cx| goal.can_continue(cx)), "time is up");
    h.run(|cx| goal.stop(cx));
    assert_eq!(goal.look_at, None);
}

#[test]
fn look_at_player_drops_the_target_it_took_first() {
    let mut h = harness("zombie", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = LookAtPlayerGoal::new(EntityClass::Player, 8.0);
    let cow = add_mob(&mut h, "cow", Vec3::new(2.5, 64.0, 0.5));
    set_target(&mut h, Some(EntityRef::Stored(cow)));
    seed_e(&mut h, seed_with_float(0.02, true));
    // The target is overwritten by the player search, which finds nobody.
    assert!(!h.run(|cx| goal.can_use(cx)));
    assert_eq!(goal.look_at, None);
}

#[test]
fn look_at_player_leaves_a_far_player() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = LookAtPlayerGoal::new(EntityClass::Player, 6.0);
    add_player(&mut h, 100, Vec3::new(4.5, 64.0, 0.5), ItemId::AIR);
    goal.look_at = Some(EntityRef::Player(100));
    goal.look_time = 5;
    assert!(h.run(|cx| goal.can_continue(cx)));
    h.world
        .set_players(vec![crate::world::PlayerFacts::standing(
            100,
            Vec3::new(9.5, 64.0, 0.5),
        )]);
    assert!(!h.run(|cx| goal.can_continue(cx)));
}

#[test]
fn random_look_around_draws_its_angle_then_its_time() {
    let mut h = harness("cow", Vec3::new(0.5, 64.0, 0.5));
    let mut goal = RandomLookAroundGoal::default();
    let hit = seed_with_float(0.02, true);
    seed_e(&mut h, hit);
    assert!(h.run(|cx| goal.can_use(cx)));
    seed_e(&mut h, 4);
    h.run(|cx| goal.start(cx));
    let mut reference = JavaRandom::new(4);
    let angle = std::f64::consts::TAU * reference.next_double();
    let time = 20 + reference.next_int(20);
    assert_eq!(goal.look_time, time);
    assert!((goal.rel_x - angle.cos()).abs() < 1e-12);
    assert!((goal.rel_z - angle.sin()).abs() < 1e-12);
    assert_eq!(next_e(&mut h), reference.next_int_unbounded());
    for _ in 0..=time {
        assert!(h.run(|cx| goal.can_continue(cx)));
        h.run(|cx| goal.tick(cx));
    }
    assert!(
        !h.run(|cx| goal.can_continue(cx)),
        "runs until the time is below 0"
    );
}
