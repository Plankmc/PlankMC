//! RB's tests for the villager raid reactions (`m11e_rb_*`): panic, calming, the bell, the
//! raid status switches, hiding and the celebration.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp,
    reason = "test data"
)]

use plank_types::{BlockPos, Vec3};

use super::super::villager::VillagerBehavior;
use super::*;
use crate::entity::ai::brain::activity::ActivitySpec;
use crate::entity::ai::brain::{Brain, BrainSpec};
use crate::entity::ai::test_support::Harness;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::util::java_random::JavaRandom;
use crate::village::poi::PoiManager;
use crate::village::raid::{RaidData, RaidStatus};
use crate::village::raid_store::RaidsStore;
use crate::world::BlockWorld;

fn harness() -> Harness {
    let mut h = Harness::new("minecraft:villager", Vec3::new(8.5, 64.0, 8.5));
    h.world.seed_randoms(11, 22, 33);
    h
}

fn memories(ids: &[MemoryId]) -> Memories {
    let mut memories = Memories::default();
    for &id in ids {
        memories.register(id);
    }
    memories
}

fn global(pos: BlockPos) -> MemoryValue {
    MemoryValue::GlobalPos {
        dimension: "minecraft:overworld".to_owned(),
        pos,
    }
}

/// Installs a raid store holding `raid`.
fn put_raid(h: &mut Harness, raid: RaidData) {
    let mut store = RaidsStore::new();
    store.put(raid);
    h.world.set_raids(store);
}

/// Joins `uuid` to the runtime membership of `raid`.
fn join_raider(h: &mut Harness, raid: i32, uuid: u128) {
    h.world
        .context()
        .raids
        .entry(raid, || i64::from(raid))
        .membership_mut()
        .join(uuid, false);
}

/// Removes `uuid` from the runtime membership of `raid`.
fn leave_raider(h: &mut Harness, raid: i32, uuid: u128) {
    if let Some(runtime) = h.world.context().raids.get_mut(raid) {
        let _ = runtime.membership_mut().leave(uuid);
    }
}

/// A level-random seed whose first `nextInt(bound)` is `want`.
fn seed_for_int(h: &mut Harness, bound: i32, want: i32) {
    for seed in 0..10_000 {
        let mut random = LegacyRandom::new(seed);
        if random.next_int_bounded(bound) == want {
            h.world.seed_randoms(11, seed, 33);
            return;
        }
    }
    panic!("no seed for nextInt({bound}) == {want}");
}

/// A level-random seed whose first `nextFloat()` is above (or at most) `limit`.
fn seed_for_float(h: &mut Harness, above: bool, limit: f32) {
    for seed in 0..10_000 {
        let mut random = LegacyRandom::new(seed);
        let value = random.next_float();
        if (above && value > limit) || (!above && value <= limit) {
            h.world.seed_randoms(11, seed, 33);
            return;
        }
    }
    panic!(
        "no seed for a float {} {limit}",
        if above { "above" } else { "at most" }
    );
}

/// The block position of the walk target.
fn walk_pos(memories: &Memories) -> Option<BlockPos> {
    match memories.get(MemoryId::WalkTarget) {
        Some(MemoryValue::WalkTarget(WalkTarget {
            target: PositionTracker::Block(pos),
            ..
        })) => Some(*pos),
        _ => None,
    }
}

// =============================================================================================
// Panic
// =============================================================================================

#[test]
fn m11e_rb_panic_switches_to_panic_and_erases_targets() {
    let mut h = harness();
    let mut m = memories(&[
        MemoryId::HurtBy,
        MemoryId::Path,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::BreedTarget,
        MemoryId::InteractionTarget,
    ]);
    m.set(
        MemoryId::HurtBy,
        MemoryValue::Entity(crate::entity::EntityRef::Player(1)),
    );
    m.set(MemoryId::Path, MemoryValue::Pos(BlockPos::new(1, 2, 3)));
    m.set(
        MemoryId::WalkTarget,
        walk_to_point(Vec3::new(1.0, 64.0, 2.0), 0.5, 1),
    );
    m.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Block(BlockPos::new(1, 64, 2))),
    );
    m.set(
        MemoryId::BreedTarget,
        MemoryValue::Entity(crate::entity::EntityRef::Player(2)),
    );
    m.set(
        MemoryId::InteractionTarget,
        MemoryValue::Entity(crate::entity::EntityRef::Player(3)),
    );
    h.run(|cx| start(&mut VillagerBehavior::VillagerPanicTrigger, cx, &mut m, 0));
    assert_eq!(m.take_activity_request(), Some(Activity::Panic));
    for memory in [
        MemoryId::Path,
        MemoryId::WalkTarget,
        MemoryId::LookTarget,
        MemoryId::BreedTarget,
        MemoryId::InteractionTarget,
    ] {
        assert!(!m.has(memory), "{} erased", memory.name());
    }
}

#[test]
fn m11e_rb_panic_keeps_memories_when_already_panicking() {
    let mut h = harness();
    let mut m = memories(&[MemoryId::HurtBy, MemoryId::WalkTarget, MemoryId::LookTarget]);
    m.set_active_activities(Activity::Core.bit() | Activity::Panic.bit());
    m.set(
        MemoryId::HurtBy,
        MemoryValue::Entity(crate::entity::EntityRef::Player(1)),
    );
    m.set(
        MemoryId::WalkTarget,
        walk_to_point(Vec3::new(1.0, 64.0, 2.0), 0.5, 1),
    );
    m.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Block(BlockPos::new(1, 64, 2))),
    );
    h.run(|cx| start(&mut VillagerBehavior::VillagerPanicTrigger, cx, &mut m, 0));
    assert_eq!(m.take_activity_request(), Some(Activity::Panic));
    assert!(m.has(MemoryId::WalkTarget), "not erased while panicking");
    assert!(m.has(MemoryId::LookTarget));
}

#[test]
fn m11e_rb_panic_needs_a_danger_to_start() {
    let mut h = harness();
    let mut m = memories(&[MemoryId::WalkTarget]);
    m.set(
        MemoryId::WalkTarget,
        walk_to_point(Vec3::new(1.0, 64.0, 2.0), 0.5, 1),
    );
    h.run(|cx| start(&mut VillagerBehavior::VillagerPanicTrigger, cx, &mut m, 0));
    assert_eq!(m.take_activity_request(), None);
    assert!(m.has(MemoryId::WalkTarget));
}

#[test]
fn m11e_rb_panic_can_still_use_while_hurt_or_hostile() {
    let mut h = harness();
    let mut m = memories(&[MemoryId::HurtBy, MemoryId::NearestHostile]);
    h.run(|cx| {
        assert!(!can_still_use(
            &mut VillagerBehavior::VillagerPanicTrigger,
            cx,
            &mut m,
            0
        ));
        m.set(
            MemoryId::HurtBy,
            MemoryValue::Entity(crate::entity::EntityRef::Player(1)),
        );
        assert!(can_still_use(
            &mut VillagerBehavior::VillagerPanicTrigger,
            cx,
            &mut m,
            0
        ));
        m.erase(MemoryId::HurtBy);
        m.set(
            MemoryId::NearestHostile,
            MemoryValue::Entity(crate::entity::EntityRef::Stored(7)),
        );
        assert!(can_still_use(
            &mut VillagerBehavior::VillagerPanicTrigger,
            cx,
            &mut m,
            0
        ));
        assert!(check_extra(
            &mut VillagerBehavior::VillagerPanicTrigger,
            cx,
            &mut m
        ));
    });
}

// =============================================================================================
// Calming down
// =============================================================================================

#[test]
fn m11e_rb_calm_down_erases_only_when_safe() {
    let mut h = harness();
    let far = h
        .world
        .add_mob("minecraft:villager", Vec3::new(18.5, 64.0, 8.5));
    let mut m = memories(&[MemoryId::HurtBy, MemoryId::HurtByEntity]);
    m.set(
        MemoryId::HurtBy,
        MemoryValue::Entity(crate::entity::EntityRef::Player(1)),
    );
    h.run(|cx| assert!(villager_calm_down(cx, &mut m)));
    assert!(m.has(MemoryId::HurtBy), "an attacker keeps it scared");
    assert!(!m.take_schedule_update());

    m.erase(MemoryId::HurtBy);
    m.set(
        MemoryId::HurtByEntity,
        MemoryValue::Entity(crate::entity::EntityRef::Stored(far)),
    );
    h.run(|cx| assert!(villager_calm_down(cx, &mut m)));
    assert!(!m.has(MemoryId::HurtByEntity), "ten blocks away is safe");
    assert!(m.take_schedule_update());

    // Within six blocks it stays scared.
    let near = h
        .world
        .add_mob("minecraft:villager", Vec3::new(12.5, 64.0, 8.5));
    m.set(
        MemoryId::HurtByEntity,
        MemoryValue::Entity(crate::entity::EntityRef::Stored(near)),
    );
    h.run(|cx| assert!(villager_calm_down(cx, &mut m)));
    assert!(m.has(MemoryId::HurtByEntity));
    assert!(!m.take_schedule_update());
}

// =============================================================================================
// Bell and raid status
// =============================================================================================

#[test]
fn m11e_rb_react_to_bell_hides_only_without_a_raid() {
    let mut h = harness();
    let mut m = memories(&[MemoryId::HeardBellTime]);
    h.run(|cx| assert!(!react_to_bell(cx, &mut m)));
    m.set(MemoryId::HeardBellTime, MemoryValue::Long(0));
    h.run(|cx| assert!(react_to_bell(cx, &mut m)));
    assert_eq!(m.take_activity_request(), Some(Activity::Hide));

    let center = h.mob(|mob| mob.base().block_pos());
    put_raid(&mut h, RaidData::create(2, center, 2));
    h.run(|cx| assert!(react_to_bell(cx, &mut m)));
    assert_eq!(m.take_activity_request(), None, "a raid nearby: no hide");
}

#[test]
fn m11e_rb_set_raid_status_switches_default_and_active() {
    let mut h = harness();
    let center = h.mob(|mob| mob.base().block_pos());
    let mut raid = RaidData::create(2, center, 2);
    raid.groups_spawned = 1;
    raid.cooldown_ticks = 0;
    put_raid(&mut h, raid);
    join_raider(&mut h, 2, 100);
    let mut m = Memories::default();
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(set_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), Some(Activity::Raid));
    assert_eq!(m.take_activity_request(), Some(Activity::Raid));

    // Between waves (first wave spawned, no raider left, cooldown): pre-raid.
    leave_raider(&mut h, 2, 100);
    let raid = h.world.raids_mut().unwrap().get_mut(2).unwrap();
    raid.cooldown_ticks = 100;
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(set_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), Some(Activity::PreRaid));
    assert_eq!(m.take_activity_request(), Some(Activity::PreRaid));

    // No first wave yet: pre-raid.
    let raid = h.world.raids_mut().unwrap().get_mut(2).unwrap();
    raid.groups_spawned = 0;
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(set_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), Some(Activity::PreRaid));
}

#[test]
fn m11e_rb_between_waves_counts_the_runtime_membership() {
    let mut h = harness();
    let center = h.mob(|mob| mob.base().block_pos());
    let mut raid = RaidData::create(2, center, 2);
    raid.groups_spawned = 1;
    raid.cooldown_ticks = 100;
    raid.total_health = 20.0;
    put_raid(&mut h, raid);
    let mut m = Memories::default();
    // Summed health is positive but no raider is a member: between waves.
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(set_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), Some(Activity::PreRaid));
    // A member with zero summed health: not between waves.
    join_raider(&mut h, 2, 100);
    h.world
        .raids_mut()
        .unwrap()
        .get_mut(2)
        .unwrap()
        .total_health = 0.0;
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(set_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), Some(Activity::Raid));
    assert_eq!(h.run(|cx| raiders_alive(cx.mob.world, 2)), 1);
    assert_eq!(h.run(|cx| raiders_alive(cx.mob.world, 7)), 0, "no runtime");
}

#[test]
fn m11e_rb_set_raid_status_draws_the_level_random_first() {
    let mut h = harness();
    let mut m = Memories::default();
    // A non-zero roll: false, nothing requested (the raid does not even matter).
    seed_for_int(&mut h, 20, 7);
    h.run(|cx| assert!(!set_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), None);
    assert_eq!(m.take_activity_request(), None);

    // The zero roll without a raid: true, nothing requested.
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(set_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), None);
    assert_eq!(m.take_activity_request(), None);
}

#[test]
fn m11e_rb_reset_raid_status_returns_to_idle() {
    let mut h = harness();
    let mut m = Memories::default();
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(reset_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), Some(Activity::Idle));
    assert!(m.take_schedule_update());

    // An ongoing raid keeps the status.
    let center = h.mob(|mob| mob.base().block_pos());
    put_raid(&mut h, RaidData::create(2, center, 2));
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(reset_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), None);
    assert!(!m.take_schedule_update());

    // A stopped raid resets again.
    h.world.raids_mut().unwrap().get_mut(2).unwrap().status = RaidStatus::Stopped;
    seed_for_int(&mut h, 20, 0);
    h.run(|cx| assert!(reset_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), Some(Activity::Idle));
    assert!(m.take_schedule_update());

    // A non-zero roll: false and nothing.
    seed_for_int(&mut h, 20, 5);
    h.run(|cx| assert!(!reset_raid_status(cx, &mut m)));
    assert_eq!(m.take_default_activity_request(), None);
}

#[test]
fn m11e_rb_ring_bell_rings_at_the_meeting_point() {
    use crate::redstone::interact::testing::{p, set, sw};

    let mut h = harness();
    let bell = p(8, 64, 10);
    set(
        &mut h.world,
        bell,
        sw("bell", &[("attachment", "floor"), ("facing", "north")]),
    );
    assert!(h.world.block_entity(bell).is_some());
    let mut m = memories(&[MemoryId::MeetingPoint]);
    m.set(MemoryId::MeetingPoint, global(bell));

    // Five percent of the floats: above 0.95 rings.
    seed_for_float(&mut h, true, 0.95);
    h.run(|cx| assert!(ring_bell(cx, &mut m)));
    assert_eq!(h.world.context_ref().block_events.records().len(), 1);

    // At or below: false, nothing rung.
    let mut h = harness();
    set(
        &mut h.world,
        bell,
        sw("bell", &[("attachment", "floor"), ("facing", "north")]),
    );
    let mut m = memories(&[MemoryId::MeetingPoint]);
    m.set(MemoryId::MeetingPoint, global(bell));
    seed_for_float(&mut h, false, 0.95);
    h.run(|cx| assert!(!ring_bell(cx, &mut m)));
    assert!(h.world.context_ref().block_events.is_empty());

    // Too far: true but no ring.
    let far = p(30, 64, 30);
    set(
        &mut h.world,
        far,
        sw("bell", &[("attachment", "floor"), ("facing", "north")]),
    );
    m.set(MemoryId::MeetingPoint, global(far));
    seed_for_float(&mut h, true, 0.95);
    h.run(|cx| assert!(ring_bell(cx, &mut m)));
    assert!(h.world.context_ref().block_events.is_empty());
}

#[test]
fn m11e_bell_raid_strolls_use_the_packages_speed_modifiers() {
    use super::super::villager_daily::VillageStroll;

    // `getPreRaidPackage` strolls at `speedModifier * 1.5`, `getRaidPackage` at `* 1.1`, both
    // from the villagers' 0.5 base (the daily packages use the plain 0.5).
    assert!((VillageStroll::PRE_RAID.speed() - 0.75).abs() < 1e-6);
    assert!((VillageStroll::RAID.speed() - 0.55).abs() < 1e-6);
    assert!((VillageStroll::INITIAL.speed() - 0.5).abs() < 1e-6);
    assert_eq!(VillageStroll::PRE_RAID.max_xz(), 10);
    assert_eq!(VillageStroll::RAID.max_y(), 7);
}

// =============================================================================================
// Sky and hiding
// =============================================================================================

#[test]
fn m11e_rb_move_to_sky_seeing_spot_walks_out_of_cover() {
    let mut h = harness();
    let mut m = memories(&[MemoryId::WalkTarget]);
    // Under the open sky: false, no draw.
    let before = h.run(|cx| cx.mob.e().clone());
    h.run(|cx| assert!(!move_to_sky_seeing_spot(cx, &mut m)));
    let after = h.run(|cx| cx.mob.e().clone());
    let (mut a, mut b) = (before, after);
    assert_eq!(a.next_int_unbounded(), b.next_int_unbounded(), "no draw");

    // Covered at the body: it looks for an outdoor spot (three draws per try).
    let body = h.mob(|mob| mob.base().block_pos());
    h.world.set_sky_light(body, 0);
    h.run(|cx| assert!(move_to_sky_seeing_spot(cx, &mut m)));
    let walk = walk_pos(&m).expect("an outdoor walk target");
    assert_ne!(walk, body);
    let target = walk;
    assert!(
        crate::entity::ai::navigation::ground::can_see_sky(&h.world, target),
        "the target sees the sky"
    );

    // With a walk target the one-shot refuses (absent accessor).
    h.run(|cx| assert!(!move_to_sky_seeing_spot(cx, &mut m)));
}

#[test]
fn m11e_rb_sky_search_draws_x_y_z_per_try_and_stops_at_the_first_open_spot() {
    let mut h = harness();
    let mut m = memories(&[MemoryId::WalkTarget]);
    let body = h.mob(|mob| mob.base().block_pos());
    // Cover every candidate the search can reach and note the spots it draws,
    // from a copy of the entity random in its current state.
    let start_rng = h.run(|cx| cx.mob.e().clone());
    let mut probe = start_rng.clone();
    let mut candidates = Vec::new();
    for _ in 0..10 {
        let dx = probe.next_int(20) - 10;
        let dy = probe.next_int(6) - 3;
        let dz = probe.next_int(20) - 10;
        candidates.push(BlockPos::new(
            body.x.wrapping_add(dx),
            body.y.wrapping_add(dy),
            body.z.wrapping_add(dz),
        ));
    }
    for x in body.x - 10..=body.x + 10 {
        for y in body.y - 3..=body.y + 3 {
            for z in body.z - 10..=body.z + 10 {
                h.world.set_sky_light(BlockPos::new(x, y, z), 0);
            }
        }
    }
    // Only the fourth drawn spot is open, so the search stops there. (If an
    // earlier draw repeated it, take the next spot with no repeat before it.)
    let open_index = (3..candidates.len())
        .chain(0..3)
        .find(|&i| !candidates[..i].contains(&candidates[i]))
        .expect("a spot without an earlier repeat");
    let open_try = open_index + 1;
    let open = candidates[open_index];
    h.world.set_sky_light(open, 15);
    h.run(|cx| assert!(move_to_sky_seeing_spot(cx, &mut m)));
    assert_eq!(
        walk_pos(&m),
        Some(open),
        "the first open spot in draw order"
    );
    // One set of three draws per try up to the success was consumed, no more.
    let mut expected = start_rng;
    for _ in 0..open_try {
        let _ = expected.next_int(20);
        let _ = expected.next_int(6);
        let _ = expected.next_int(20);
    }
    let actual = h.run(|cx| cx.mob.e().clone());
    let (mut actual, mut expected) = (actual, expected);
    assert_eq!(
        actual.next_int_unbounded(),
        expected.next_int_unbounded(),
        "three draws per try, stopping at the first success"
    );
}

#[test]
fn m11e_rb_locate_hiding_place_prefers_the_near_home() {
    let mut h = harness();
    let near = BlockPos::new(9, 64, 8);
    let mut poi = PoiManager::new();
    let _ = poi.add(near, PoiKind::Home);
    h.world.set_poi_manager(poi);
    let mut m = memories(&[
        MemoryId::WalkTarget,
        MemoryId::Home,
        MemoryId::HidingPlace,
        MemoryId::Path,
        MemoryId::LookTarget,
        MemoryId::BreedTarget,
        MemoryId::InteractionTarget,
    ]);
    m.set(MemoryId::Path, MemoryValue::Pos(BlockPos::new(1, 2, 3)));
    m.set(
        MemoryId::LookTarget,
        MemoryValue::Look(PositionTracker::Block(BlockPos::new(1, 64, 2))),
    );
    let mut state = LocateHidingPlace::HIDE;
    h.run(|cx| assert!(locate_hiding_place(&mut state, cx, &mut m)));
    assert_eq!(
        m.get(MemoryId::HidingPlace),
        Some(&global(near)),
        "the near home is the hiding place"
    );
    assert!(!m.has(MemoryId::WalkTarget), "already close enough");
    assert!(!m.has(MemoryId::Path));
    assert!(!m.has(MemoryId::LookTarget));
    assert!(!m.has(MemoryId::BreedTarget));
    assert!(!m.has(MemoryId::InteractionTarget));

    // A far home is walked to.
    let far = BlockPos::new(13, 64, 8);
    let _ = h.world.poi_mut().add(far, PoiKind::Home);
    let _ = h.world.poi_mut().remove(near);
    m.erase(MemoryId::HidingPlace);
    h.run(|cx| assert!(locate_hiding_place(&mut state, cx, &mut m)));
    assert_eq!(m.get(MemoryId::HidingPlace), Some(&global(far)));
    assert_eq!(walk_pos(&m), Some(far));
    let Some(MemoryValue::WalkTarget(walk)) = m.get(MemoryId::WalkTarget) else {
        panic!("a walk target");
    };
    assert_eq!(walk.speed, 0.625);
    assert_eq!(walk.close_enough, 2);
}

#[test]
fn m11e_rb_locate_hiding_place_falls_back_to_the_home_memory() {
    let mut h = harness();
    let home = BlockPos::new(20, 64, 8);
    let mut m = memories(&[
        MemoryId::WalkTarget,
        MemoryId::Home,
        MemoryId::HidingPlace,
        MemoryId::Path,
        MemoryId::LookTarget,
        MemoryId::BreedTarget,
        MemoryId::InteractionTarget,
    ]);
    m.set(MemoryId::Home, global(home));
    let mut state = LocateHidingPlace::RAID;
    h.run(|cx| assert!(locate_hiding_place(&mut state, cx, &mut m)));
    assert_eq!(m.get(MemoryId::HidingPlace), Some(&global(home)));
    assert_eq!(walk_pos(&m), Some(home));

    // No home memory either: nothing is set, but the one-shot still ran.
    m.erase(MemoryId::Home);
    m.erase(MemoryId::HidingPlace);
    m.erase(MemoryId::WalkTarget);
    h.run(|cx| assert!(locate_hiding_place(&mut state, cx, &mut m)));
    assert!(!m.has(MemoryId::HidingPlace));
    assert!(!m.has(MemoryId::WalkTarget));
}

#[test]
fn m11e_rb_set_hidden_state_counts_and_times_out() {
    let mut h = harness();
    let body = h.mob(|mob| mob.base().block_pos());
    let mut m = memories(&[MemoryId::HidingPlace, MemoryId::HeardBellTime]);
    let mut state = SetHiddenStateState::NEW;
    h.run(|cx| {
        assert!(!set_hidden_state(&mut state, cx, &mut m, 0));
    });
    m.set(MemoryId::HidingPlace, global(body));
    m.set(MemoryId::HeardBellTime, MemoryValue::Long(0));
    for _ in 0..=300 {
        h.run(|cx| assert!(set_hidden_state(&mut state, cx, &mut m, 0)));
    }
    assert_eq!(state.ticks_hidden, 301);
    assert!(m.has(MemoryId::HidingPlace), "still hiding");
    h.run(|cx| assert!(set_hidden_state(&mut state, cx, &mut m, 0)));
    assert!(!m.has(MemoryId::HidingPlace));
    assert!(!m.has(MemoryId::HeardBellTime));
    assert!(m.take_schedule_update());
    assert_eq!(state.ticks_hidden, 0);

    // 300 ticks after the bell it gives up even without having hidden long.
    m.set(MemoryId::HidingPlace, global(body));
    m.set(MemoryId::HeardBellTime, MemoryValue::Long(0));
    h.run(|cx| assert!(set_hidden_state(&mut state, cx, &mut m, 300)));
    assert!(!m.has(MemoryId::HidingPlace));
    assert!(m.take_schedule_update());
}

// =============================================================================================
// Celebration
// =============================================================================================

#[test]
fn m11e_rb_celebrate_needs_a_victory_raid_under_the_sky() {
    let mut h = harness();
    let mut m = Memories::default();
    let mut state = CelebrateState::NEW;
    h.run(|cx| assert!(!celebrate_check_extra(&mut state, cx, &mut m)));
    assert_eq!(state.current_raid, None);

    let center = h.mob(|mob| mob.base().block_pos());
    let mut raid = RaidData::create(2, center, 2);
    raid.status = RaidStatus::Victory;
    put_raid(&mut h, raid);
    h.run(|cx| assert!(celebrate_check_extra(&mut state, cx, &mut m)));
    assert_eq!(state.current_raid, Some(2));
    h.run(|cx| assert!(celebrate_can_still_use(&mut state, cx)));

    // A stopped raid ends the celebration.
    h.world.raids_mut().unwrap().get_mut(2).unwrap().status = RaidStatus::Stopped;
    h.run(|cx| assert!(!celebrate_can_still_use(&mut state, cx)));

    // A removed record ends it too: `Raids.tick` removes a raid only after `Raid.stop`
    // marked it stopped, so vanilla's remembered reference reads `isStopped()` as well.
    h.world.raids_mut().unwrap().get_mut(2).unwrap().status = RaidStatus::Victory;
    h.run(|cx| assert!(celebrate_can_still_use(&mut state, cx)));
    let _ = h.world.raids_mut().unwrap().remove(2);
    h.run(|cx| assert!(!celebrate_can_still_use(&mut state, cx)));

    celebrate_stop(&mut state, &mut m);
    assert_eq!(state.current_raid, None);
    assert!(m.take_schedule_update());
}

#[test]
fn m11e_rb_celebrate_ticks_the_entity_random() {
    let mut h = harness();
    let mut state = CelebrateState::NEW;
    // A seed whose first two draws are non-zero: no sound, no firework.
    let mut seed = None;
    for candidate in 0..10_000 {
        let mut random = JavaRandom::new(candidate);
        if random.next_int(100) != 0 && random.next_int(200) != 0 {
            seed = Some(candidate);
            break;
        }
    }
    let seed = seed.expect("a quiet seed");
    h.world.seed_randoms(seed, 22, 33);
    let mut expected = JavaRandom::new(seed);
    let _ = expected.next_int(100);
    let _ = expected.next_int(200);
    h.run(|cx| celebrate_tick(&mut state, cx));
    let actual = h.mob(|mob| mob.e().clone());
    let (mut actual, mut expected) = (actual, expected);
    assert_eq!(actual.next_int_unbounded(), expected.next_int_unbounded());
    assert!(
        h.world.context_ref().entities.iter().all(
            |entity| !matches!(&entity.kind, crate::entity::EntityKind::Projectile(p)
                if matches!(&p.kind, crate::entity::projectile::ProjectileKind::FireworkRocket(_)))
        ),
        "no firework on a quiet tick"
    );
}

// =============================================================================================
// Predicates and the brain request
// =============================================================================================

#[test]
fn m11e_rb_raid_predicates_match_the_source() {
    let mut h = harness();
    let mut m = Memories::default();
    h.run(|cx| {
        assert!(!raid_exists_and_active(cx, &mut m));
        assert!(!raid_exists_and_not_victory(cx, &mut m));
    });
    let center = h.mob(|mob| mob.base().block_pos());
    put_raid(&mut h, RaidData::create(2, center, 2));
    h.run(|cx| {
        assert!(raid_exists_and_active(cx, &mut m));
        assert!(!raid_exists_and_not_victory(cx, &mut m));
    });
    h.world.raids_mut().unwrap().get_mut(2).unwrap().status = RaidStatus::Victory;
    h.run(|cx| {
        assert!(!raid_exists_and_active(cx, &mut m));
        assert!(
            raid_exists_and_not_victory(cx, &mut m),
            "the source's quirk"
        );
    });
    // A raid far away is not at the body.
    h.world.raids_mut().unwrap().get_mut(2).unwrap().center = BlockPos::new(1000, 64, 1000);
    h.run(|cx| {
        assert!(!raid_exists_and_active(cx, &mut m));
        assert!(!raid_exists_and_not_victory(cx, &mut m));
    });
}

#[test]
fn m11e_rb_brain_applies_the_activity_request_from_the_behavior() {
    let mut h = harness();
    let spec = BrainSpec {
        sensors: &[],
        activities: vec![
            ActivitySpec::new(
                Activity::Core,
                vec![(0, VillagerBehavior::ReactToBell.node())],
            ),
            ActivitySpec::new(Activity::Hide, vec![]),
        ],
        core: Activity::Core,
        default: Activity::Idle,
    };
    let mut brain = Brain::new(&spec, &mut JavaRandom::new(0));
    brain
        .memories
        .set(MemoryId::HeardBellTime, MemoryValue::Long(0));
    h.run(|cx| brain.tick(cx));
    assert!(
        brain.is_active(Activity::Hide),
        "the bell request applied at its point in the start pass"
    );
}
