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
fn structure_ai14_pounce_continue_needs_rise_pitch_or_air_and_no_faceplant() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(5.5, 64.0, 0.5));
    let mut goal = PounceGoal::default();
    // Grounded, still and level: no continue, with or without a target.
    h.run(|cx| {
        cx.mob.base_mut().on_ground = true;
        cx.mob.base_mut().motion.y = 0.0;
        cx.mob.base_mut().pitch = 0.0;
        assert!(!goal.can_continue(cx), "no target yet");
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        assert!(!goal.can_continue(cx), "grounded, still and level");
        // A pitch of exactly 15 degrees continues the pounce.
        cx.mob.base_mut().pitch = 15.0;
        assert!(goal.can_continue(cx), "pitched at the threshold");
        cx.mob.base_mut().pitch = 0.0;
        // Vertical speed squared at or over 0.05 continues; under it does not.
        cx.mob.base_mut().motion.y = 0.25;
        assert!(goal.can_continue(cx), "rising fast");
        cx.mob.base_mut().motion.y = 0.2;
        assert!(!goal.can_continue(cx), "the square is under the threshold");
        // Airborne continues even with no rise or pitch.
        cx.mob.base_mut().motion.y = 0.0;
        cx.mob.base_mut().on_ground = false;
        assert!(goal.can_continue(cx), "airborne");
    });
    // A faceplant vetoes the continue even while airborne.
    edit(&mut h, |data| data.set_faceplanted(true));
    h.run(|cx| {
        assert!(!goal.can_continue(cx), "faceplanted");
    });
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

fn set_base(h: &mut Harness, f: impl FnOnce(&mut crate::entity::EntityBase)) {
    let entity = h.world.context().entities.get_mut(h.id).unwrap();
    f(&mut entity.base);
}

fn base_of(h: &Harness) -> crate::entity::EntityBase {
    h.world
        .context_ref()
        .entities
        .get(h.id)
        .unwrap()
        .base
        .clone()
}

/// The six sample columns along a straight line are all open in an empty level, and a
/// stone three blocks above the fox on the middle sample closes the way.
#[test]
fn structure_ai4_path_clear_samples_every_height() {
    let mut h = harness();
    let ahead = Vec3::new(5.5, 64.0, 0.5);
    h.mob(|cx| assert!(is_path_clear(cx, ahead), "open air"));
    // Sample three (half way) sits over block x = 3; the top sample height is y = 67.
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(plank_types::BlockPos::new(3, 67, 0), stone);
    h.mob(|cx| assert!(!is_path_clear(cx, ahead), "the top cell blocks"));
    // A diagonal target follows the slope: both offsets advance together.
    let mut h2 = harness();
    let diagonal = Vec3::new(5.5, 64.0, 5.5);
    h2.mob(|cx| assert!(is_path_clear(cx, diagonal), "open diagonal"));
    h2.world.put(plank_types::BlockPos::new(3, 65, 3), stone);
    h2.mob(|cx| assert!(!is_path_clear(cx, diagonal), "the sloped sample blocks"));
}

/// A blocked pounce path turns the fox towards its route and clears the crouch and the
/// interest instead of leaping.
#[test]
fn structure_ai4_pounce_blocked_path_turns_away() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(5.5, 64.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(plank_types::BlockPos::new(3, 65, 0), stone);
    edit(&mut h, |data| {
        data.crouch_amount = MAX_CROUCH_AMOUNT;
        data.set_crouching(true);
        data.set_interested(true);
    });
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        assert!(!goal.can_use(cx), "the wall closes the path");
    });
    assert!(
        h.nav.requests.iter().any(|req| matches!(
            req,
            crate::entity::ai::NavRequest::CreatePathToEntity { .. }
        )),
        "a route to the target is requested: {:?}",
        h.nav.requests
    );
    let flags = data(&mut h);
    assert!(
        !flags.crouching() && !flags.interested(),
        "both poses cleared"
    );
}

/// Starting a pounce without a target still jumps, marks the pounce and stops the
/// navigator, but leaves the motion alone.
#[test]
fn structure_ai4_pounce_start_without_target_still_stops() {
    let mut h = harness();
    edit(&mut h, |data| data.set_interested(true));
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob.mob_mut().mob.body.jumping = false;
        goal.start(cx);
        assert!(cx.mob.mob().mob.body.jumping, "the jump flag is set first");
    });
    let flags = data(&mut h);
    assert!(flags.pouncing() && !flags.interested());
    assert_eq!(h.nav.requests, vec![crate::entity::ai::NavRequest::Stop]);
    assert_eq!(base_of(&h).motion, Vec3::ZERO, "no target, no push");
}

/// Slow vertical motion eases the pitch back towards level instead of recomputing it
/// from the direction of travel.
#[test]
fn structure_ai4_pounce_tick_eases_pitch_when_slow() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(9.5, 64.0, 0.5));
    set_base(&mut h, |base| {
        base.motion = Vec3::new(0.4, 0.1, 0.0);
        base.pitch = 20.0;
    });
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.tick(cx);
    });
    let pitch = base_of(&h).pitch;
    assert!(
        (pitch - 16.0).abs() < 1.0e-5,
        "one fifth of the way to level: {pitch}"
    );
}

/// Rising fast pitches the nose up by the angle of the travel direction.
#[test]
fn structure_ai4_pounce_tick_pitches_with_motion() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(9.5, 64.0, 0.5));
    set_base(&mut h, |base| {
        base.motion = Vec3::new(1.0, 1.0, 0.0);
        base.pitch = 0.0;
    });
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.tick(cx);
    });
    let pitch = base_of(&h).pitch;
    assert!((pitch + 45.0).abs() < 1.0e-3, "equal rise and run: {pitch}");
}

/// A faceplanted fox keeps its pitch: the tick ends before the pitch is rewritten.
#[test]
fn structure_ai4_pounce_tick_faceplanted_keeps_pitch() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(9.5, 64.0, 0.5));
    edit(&mut h, |data| data.set_faceplanted(true));
    set_base(&mut h, |base| {
        base.motion = Vec3::new(1.0, 1.0, 0.0);
        base.pitch = 20.0;
    });
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.tick(cx);
    });
    assert_eq!(base_of(&h).pitch, 20.0);
}

/// Landing nose-first in snow while pitched down faceplants: the pitch is forced, the
/// target dropped and the faceplant flag set.
#[test]
fn structure_ai4_pounce_tick_snow_faceplant() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(9.5, 64.0, 0.5));
    let snow = plank_data::blocks::default_state("minecraft:snow").unwrap();
    h.world.put(plank_types::BlockPos::new(0, 64, 0), snow);
    set_base(&mut h, |base| {
        base.motion = Vec3::new(0.3, -1.0, 0.0);
        base.pitch = 0.0;
        base.on_ground = true;
    });
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.tick(cx);
        assert_eq!(cx.mob.target(), None, "the prey is forgotten");
    });
    assert_eq!(base_of(&h).pitch, 60.0);
    assert!(data(&mut h).faceplanted());
}

/// A target within striking reach is bitten instead of triggering the faceplant branch.
#[test]
fn structure_ai4_pounce_tick_bites_close_target() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(1.5, 64.0, 0.5));
    let health_of = |h: &Harness| {
        let entity = h.world.context_ref().entities.get(target).unwrap();
        let crate::entity::EntityKind::Mob(mob) = &entity.kind else {
            unreachable!()
        };
        mob.living.health
    };
    let before = health_of(&h);
    let mut goal = PounceGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.tick(cx);
    });
    let after = health_of(&h);
    assert!(after < before, "the bite lands: {before} -> {after}");
    assert!(!data(&mut h).faceplanted());
}

/// Stopping the stalk with a clear view of the prey leaves the fox interested and
/// crouched, navigation stopped and gaze on the prey.
#[test]
fn structure_ai4_stalk_stop_clear_view_crouches() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(3.5, 64.0, 0.5));
    let mut goal = StalkGoal::default();
    let eye = h.mob(|cx| cx.living(EntityRef::Stored(target)).unwrap().eye_pos);
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.stop(cx);
    });
    let flags = data(&mut h);
    assert!(flags.interested() && flags.crouching());
    assert_eq!(h.nav.requests, vec![crate::entity::ai::NavRequest::Stop]);
    assert_eq!(h.look.wanted, eye, "the gaze rests on the prey");
}

/// Stopping the stalk with a blocked view clears interest and crouch and does not
/// touch the navigator.
#[test]
fn structure_ai4_stalk_stop_blocked_view_clears() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(3.5, 64.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    h.world.put(plank_types::BlockPos::new(2, 65, 0), stone);
    edit(&mut h, |data| {
        data.set_interested(true);
        data.set_crouching(true);
    });
    let mut goal = StalkGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.stop(cx);
    });
    let flags = data(&mut h);
    assert!(!flags.interested() && !flags.crouching());
    assert!(
        h.nav.requests.is_empty(),
        "no navigation stop: {:?}",
        h.nav.requests
    );
    assert_eq!(h.look.wanted, Vec3::ZERO, "no gaze is taken");
}

/// Within six blocks the stalk tick crouches and stops walking rather than moving on.
#[test]
fn structure_ai4_stalk_tick_close_target_stops() {
    let mut h = harness();
    let target = h
        .world
        .add_mob("minecraft:chicken", Vec3::new(3.5, 64.0, 0.5));
    let mut goal = StalkGoal::default();
    h.run(|cx| {
        cx.mob
            .set_target(Some(EntityRef::Stored(target)), TargetReason::Unknown);
        goal.tick(cx);
    });
    assert_eq!(h.nav.requests, vec![crate::entity::ai::NavRequest::Stop]);
    let flags = data(&mut h);
    assert!(flags.interested() && flags.crouching());
}

/// Starting a sleep clears every waking pose, sets sleeping, clears the jump, stops
/// the navigator and holds position at zero speed.
#[test]
fn structure_ai4_sleep_start_poses_and_holds() {
    let mut h = harness();
    edit(&mut h, |data| {
        data.set_sitting(true);
        data.set_crouching(true);
        data.set_interested(true);
    });
    let mut goal = SleepGoal::default();
    h.run(|cx| {
        cx.mob.mob_mut().mob.body.jumping = true;
        goal.start(cx);
        assert!(!cx.mob.mob().mob.body.jumping, "jumping cleared");
    });
    let flags = data(&mut h);
    assert!(!flags.sitting() && !flags.crouching() && !flags.interested());
    assert!(flags.sleeping());
    assert_eq!(h.nav.requests, vec![crate::entity::ai::NavRequest::Stop]);
    assert_eq!(h.moves.wanted, Vec3::new(0.5, 64.0, 0.5));
    assert_eq!(h.moves.speed_modifier, 0.0);
}

/// Powder snow around the fox keeps it awake even when the rest of the shelter test
/// passes, and the passed countdown is not spent.
#[test]
fn structure_ai4_sleep_powder_snow_refuses() {
    let mut h = harness();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    let grass = plank_data::blocks::default_state("minecraft:grass_block").unwrap();
    h.world.put(plank_types::BlockPos::new(0, 63, 0), grass);
    h.world.put(plank_types::BlockPos::new(0, 66, 0), stone);
    h.world
        .set_sky_light(plank_types::BlockPos::new(0, 64, 0), 0);
    set_base(&mut h, |base| base.in_powder_snow = true);
    let mut goal = SleepGoal {
        countdown: 0,
        initialized: true,
    };
    h.run(|cx| {
        assert!(!goal.can_use(cx), "powder snow refuses sleep");
        assert_eq!(goal.countdown, 0, "no countdown to spend");
    });
}

/// A thunderstorm under the sky is answered with a shelter search before the interval
/// countdown is touched.
#[test]
fn structure_ai4_seek_shelter_thunder_before_interval() {
    let mut h = harness();
    h.world.context().environment.thundering = true;
    let mut goal = SeekShelterGoal::new(1.25);
    goal.interval = 5;
    h.run(|cx| {
        // Open sky everywhere: the search finds nothing, but it ran first.
        assert!(!goal.can_use(cx));
        assert_eq!(
            goal.interval, 5,
            "the countdown is not spent on the thunder branch"
        );
    });
}

/// When the look timer runs out the perch picks a fresh direction (two draws) before
/// turning the gaze to it; while time remains the direction is kept.
#[test]
fn structure_ai4_perch_tick_refreshes_direction_first() {
    let mut h = harness();
    let mut goal = PerchAndSearchGoal {
        rel_x: 10.0,
        rel_z: 20.0,
        look_time: 1,
        looks_remaining: 2,
    };
    let eye_y = h.mob(|cx| cx.eye_pos().y);
    h.run(|cx| {
        goal.tick(cx);
        assert_eq!(goal.looks_remaining, 1);
        assert!(
            goal.look_time >= 40 && goal.look_time <= 49,
            "fresh timer: {}",
            goal.look_time
        );
        let len_sqr = goal.rel_x * goal.rel_x + goal.rel_z * goal.rel_z;
        assert!(
            (len_sqr - 1.0).abs() < 1.0e-9,
            "a unit direction: {len_sqr}"
        );
        assert_eq!(cx.look.wanted.x, 0.5 + goal.rel_x);
        assert_eq!(cx.look.wanted.z, 0.5 + goal.rel_z);
        assert_eq!(cx.look.wanted.y, eye_y, "the gaze stays at eye height");
        // Time remains now: neither direction nor remaining count changes.
        let (rel_x, rel_z, remaining) = (goal.rel_x, goal.rel_z, goal.looks_remaining);
        goal.tick(cx);
        assert_eq!(goal.rel_x, rel_x);
        assert_eq!(goal.rel_z, rel_z);
        assert_eq!(goal.looks_remaining, remaining);
    });
}

/// The berries are cleared after the harvest's draws are written back: what the block change
/// itself draws stays drawn (here a dry coral block beside the vine, which draws its die-off
/// delay at each shape update).
#[test]
fn a_glow_berry_harvest_keeps_the_draws_of_the_block_change() {
    use crate::loot::random::RandomSource;
    use crate::world::BlockWorld;
    use plank_data::blocks as data;
    use plank_types::BlockPos;

    let harvest = |coral: bool| {
        let mut h = harness();
        let vine = BlockPos::new(2, 66, 0);
        let berries = data::default_state("minecraft:cave_vines").unwrap();
        let berries = crate::blocks::families::state::with_bool(berries, "berries", true);
        h.world.put(
            BlockPos::new(2, 67, 0),
            data::default_state("minecraft:stone").unwrap(),
        );
        h.world.put(vine, berries);
        if coral {
            let coral = data::default_state("minecraft:tube_coral_block").unwrap();
            h.world.put(BlockPos::new(3, 66, 0), coral);
        }
        h.world.context().random = crate::loot::random::LegacyRandom::new(9);
        let mut goal = EatBerriesGoal::new(1.0, 12, 2);
        goal.block_pos = vine;
        h.run(|cx| goal.pick_glow_berry(cx, berries));
        assert!(!crate::blocks::families::state::get_bool(
            h.world.state(vine),
            "berries"
        ));
        h.world.context().random.next_long()
    };
    assert_ne!(harvest(false), harvest(true));
}

/// The `block_change` posts after the fox picks the block `placed` at the berry position.
fn berry_posts(h: &mut Harness, placed: u16) -> Vec<crate::world::memory::GameEventPost> {
    let pos = plank_types::BlockPos::new(1, 64, 0);
    h.world.listen(plank_types::BlockPos::new(3, 64, 3), 16);
    h.world.put(pos, placed);
    let mut goal = EatBerriesGoal::new(1.2, 12, 1);
    goal.block_pos = pos;
    h.run(|cx| goal.on_reached_target(cx));
    h.world
        .take_game_events()
        .into_iter()
        .filter(|post| post.event == crate::world::game_event::GameEvent::BLOCK_CHANGE)
        .collect()
}

/// Sweet berries post no block state, glow berries the state without them.
#[test]
fn a_fox_picking_berries_posts_block_change() {
    use crate::world::game_event::{GameEventContext, block_center};

    let at = block_center(plank_types::BlockPos::new(1, 64, 0));
    let state = |name: &str, key: &str, value: &str| {
        plank_data::blocks::block(name)
            .and_then(|block| block.state_with(&[(key, value)]))
            .unwrap()
    };

    let mut h = harness();
    let bush = state("minecraft:sweet_berry_bush", "age", "3");
    let posts = berry_posts(&mut h, bush);
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].origin, at);
    assert_eq!(
        posts[0].context,
        GameEventContext::of(EntityRef::Stored(h.id))
    );

    let mut h = harness();
    let vine = state("minecraft:cave_vines", "berries", "true");
    let posts = berry_posts(&mut h, vine);
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0].origin, at);
    assert_eq!(
        posts[0].context,
        GameEventContext::of_entity_and_state(
            EntityRef::Stored(h.id),
            state("minecraft:cave_vines", "berries", "false")
        )
    );
}

/// The berry that goes into the mouth is announced; it is not equippable, so as `unequip`.
#[test]
fn a_fox_taking_a_berry_in_its_mouth_posts_unequip() {
    use crate::world::game_event::GameEvent;

    let mut h = harness();
    h.mob(|cx| cx.base_mut().tick_count = 1);
    let pos = plank_types::BlockPos::new(1, 64, 0);
    let bush = plank_data::blocks::block("minecraft:sweet_berry_bush")
        .and_then(|block| block.state_with(&[("age", "3")]))
        .unwrap();
    h.world.listen(plank_types::BlockPos::new(3, 64, 3), 16);
    h.world.put(pos, bush);
    let mut goal = EatBerriesGoal::new(1.2, 12, 1);
    goal.block_pos = pos;
    h.run(|cx| goal.on_reached_target(cx));
    let posts = h.world.take_game_events();
    let changes: Vec<_> = posts
        .iter()
        .filter(|post| post.event == GameEvent::UNEQUIP)
        .map(|post| post.context.source)
        .collect();
    assert_eq!(changes, [Some(EntityRef::Stored(h.id))]);
}
