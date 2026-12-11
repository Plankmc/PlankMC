//! The fox goal library's tests, driven through the AI harness.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test data")]

use plank_types::Vec3;

use super::*;
use crate::entity::ai::test_support::Harness;
use crate::entity::mob::kinds::fox::FoxData;

fn harness() -> Harness {
    Harness::new("minecraft:fox", Vec3::new(0.5, 64.0, 0.5))
}

fn edit(h: &mut Harness, f: impl FnOnce(&mut FoxData)) {
    let entity = h.world.context().entities.get_mut(h.id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &mut entity.kind else {
        unreachable!()
    };
    let crate::entity::mob::species::Species::Fox(data) = &mut mob.species else {
        unreachable!()
    };
    f(data);
}

fn data(h: &mut Harness) -> FoxData {
    let entity = h.world.context_ref().entities.get(h.id).unwrap();
    let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
        unreachable!()
    };
    match &mob.species {
        crate::entity::mob::species::Species::Fox(data) => data.clone(),
        _ => unreachable!(),
    }
}

#[test]
fn m11d_fo_faceplant_goal_waits_out_the_countdown() {
    let mut h = harness();
    edit(&mut h, |data| data.set_faceplanted(true));
    let mut goal = FaceplantGoal::default();
    h.run(|cx| {
        assert!(goal.can_use(cx));
        goal.start(cx);
        assert_eq!(goal.countdown, 20, "40 ticks at half rate");
        for _ in 0..19 {
            goal.tick(cx);
        }
        assert!(goal.can_continue(cx));
        goal.tick(cx);
        assert!(!goal.can_continue(cx));
        goal.stop(cx);
    });
    assert!(!data(&mut h).faceplanted(), "stop clears the faceplant");
}

#[test]
fn m11d_fo_pounce_goal_leaps_at_the_target() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(5.5, 64.0, 0.5));
    edit(&mut h, |data| data.crouch_amount = MAX_CROUCH_AMOUNT);
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        assert_eq!(cx.mob.target(), Some(EntityRef::Stored(target)));
        assert!(goal.can_use(cx), "the path over open air is clear");
        goal.start(cx);
        assert!(goal.can_continue(cx), "it is airborne after the leap");
    });
    let pounced = data(&mut h);
    assert!(pounced.pouncing());
    assert!(!pounced.crouching());
    let base = &h.world.context_ref().entities.get(h.id).unwrap().base;
    assert!(
        base.motion.y > 0.89,
        "the leap adds 0.9 up: {}",
        base.motion.y
    );
    assert!(
        base.motion.x > 0.0,
        "and towards the target: {}",
        base.motion.x
    );
}

#[test]
fn m11d_fo_pounce_goal_needs_a_full_crouch() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(5.5, 64.0, 0.5));
    edit(&mut h, |data| data.crouch_amount = 1.0);
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        assert!(!goal.can_use(cx));
    });
}

#[test]
fn m11d_fo_stalk_goal_crouches_within_six_blocks() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(20.5, 64.0, 0.5));
    let mut goal = StalkGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        assert!(goal.can_use(cx), "20 blocks away");
        goal.start(cx);
        goal.tick(cx);
    });
    assert!(
        h.nav
            .requests
            .iter()
            .any(|request| matches!(request, crate::entity::ai::NavRequest::MoveToEntity { .. })),
        "stalks towards the target"
    );
    // Close enough: the fox switches to the crouch instead of walking.
    h.nav.requests.clear();
    let entity = h.world.context().entities.get_mut(target).unwrap();
    entity.base.pos = Vec3::new(3.5, 64.0, 0.5);
    h.run(|cx| {
        goal.tick(cx);
    });
    let stalked = data(&mut h);
    assert!(stalked.interested());
    assert!(stalked.crouching());
}

#[test]
fn m11d_fo_perch_and_search_goal_sits_and_looks() {
    let mut h = harness();
    h.nav.done = true;
    let mut goal = PerchAndSearchGoal::default();
    h.run(|cx| {
        // The two percent draw eventually hits (the entity random is the level's default).
        let mut tries = 0;
        while !goal.can_use(cx) {
            tries += 1;
            assert!(tries < 5000, "the two percent draw never hit");
        }
        goal.start(cx);
        assert!(goal.looks_remaining >= 2 && goal.looks_remaining <= 4);
        assert!(goal.look_time > 0);
        let before = goal.look_time;
        goal.tick(cx);
        assert_eq!(goal.look_time, before - 1);
        goal.stop(cx);
    });
    assert!(!data(&mut h).sitting(), "stop stands it up");
}

#[test]
fn m11d_fo_sleep_goal_needs_a_roof() {
    let mut h = harness();
    // A floor to stand on and a roof: no sky above the fox.
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    h.world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    h.world.put(plank_types::BlockPos::new(0, 66, 0), stone);
    h.world
        .set_sky_light(plank_types::BlockPos::new(0, 64, 0), 0);
    let mut goal = SleepGoal {
        countdown: 0,
        initialized: true,
    };
    h.run(|cx| {
        assert!(goal.can_use(cx), "by day, sheltered, nothing alertable");
        goal.start(cx);
        assert!(goal.can_continue(cx));
    });
    let slept = data(&mut h);
    assert!(slept.sleeping());
}

#[test]
fn m11d_fo_sleep_goal_counts_down_first() {
    let mut h = harness();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    h.world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    h.world.put(plank_types::BlockPos::new(0, 66, 0), stone);
    h.world
        .set_sky_light(plank_types::BlockPos::new(0, 64, 0), 0);
    let mut goal = SleepGoal {
        countdown: 2,
        initialized: true,
    };
    h.run(|cx| {
        assert!(!goal.can_use(cx));
        assert_eq!(goal.countdown, 1);
        assert!(!goal.can_use(cx));
        assert_eq!(goal.countdown, 0);
        assert!(is_bright_outside(cx.mob), "bright outside");
        let pos = block_of(Vec3::new(
            cx.mob.base().pos.x,
            cx.mob.base().bounding_box()[4],
            cx.mob.base().pos.z,
        ));
        assert!(!can_see_sky(cx.mob.world.as_dyn(), pos), "shelter: sky");
        assert!(
            walk_target_value(cx.mob, pos) >= 0.0,
            "shelter: walk target {}",
            walk_target_value(cx.mob, pos)
        );
        assert!(!alertable(cx.mob), "nothing alertable");
        assert!(goal.can_use(cx));
    });
}

#[test]
fn m11d_fo_seek_shelter_interval() {
    let mut h = harness();
    let mut goal = SeekShelterGoal::new(1.25);
    goal.interval = 1;
    h.run(|cx| {
        assert!(!goal.can_use(cx), "the interval check runs first");
        assert_eq!(goal.interval, 0);
    });
    // The next call resets the interval and goes to the day check; the roof blocks the sky,
    // so no shelter search happens.
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(plank_types::BlockPos::new(0, 66, 0), stone);
    h.run(|cx| {
        assert!(!goal.can_use(cx));
        assert_eq!(goal.interval, 100);
    });
}

/// `Mth.rotLerp` wraps `to - from` as a float: a tiny negative delta stays negative where
/// a `rem_euclid` rounds it to a whole turn, and exactly half a turn is negative.
#[test]
fn m11d_px_rot_lerp_wraps_like_mth() {
    assert_eq!(rot_lerp(0.2, 0.0, -1.0e-7), 0.2 * -1.0e-7);
    assert_eq!(rot_lerp(0.5, 10.0, 190.0), -80.0);
}
