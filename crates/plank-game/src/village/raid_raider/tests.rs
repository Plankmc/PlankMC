//! The RV raider tests: per-wave membership and leaders, one raider's raid rules, the cleanup
//! and health sum behind `RaidHost`, the raid buff draw and the celebration sounds.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test data")]

use std::collections::BTreeMap;

use super::{
    CurrentRaid, GoalRaid, RaidBuff, RaidMembership, RaidRaiders, RaiderFacts, RaiderHooks,
    RaiderLookup, RaiderState, apply_raid_buffs, can_join_raid, cannot_pick_up_banner,
    celebrate_sound, celebration_can_use, current_raid, is_village, join_raid, leave_raid,
    move_through_village_raid_ok, nearby_active_raid, pathfind_to_raid_can_continue,
    pathfind_to_raid_can_use, raid_of, wave_leader,
};
use crate::entity::ai::test_support::Harness;
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::village::poi::PoiKind;
use crate::village::raid::{LoadedRaider, RaidData, RaidHost, RaidRuntimes};
use crate::village::raid_store::RaidsStore;
use crate::village::raid_waves::RaiderKind;
use crate::world::BlockWorld;
use crate::world::memory::MemoryWorld;
use plank_types::{BlockPos, Vec3};

// --- membership -----------------------------------------------------------------------------

#[test]
fn m11e_rv_membership_tracks_waves_and_leaders() {
    let mut membership = RaidMembership::new();
    assert!(membership.join_in_wave(7, 1, false));
    assert!(membership.join_in_wave(9, 2, true));
    assert_eq!(membership.wave_of(7), Some(1));
    assert_eq!(membership.wave_of(9), Some(2));
    assert_eq!(membership.raiders_of_wave(1).collect::<Vec<_>>(), [7]);
    assert_eq!(membership.raiders_of_wave(2).collect::<Vec<_>>(), [9]);
    assert_eq!(membership.leader_of_wave(2), Some(9));
    assert_eq!(membership.leader(), Some(9));
    // An existing member moves wave; it is not a new join.
    assert!(!membership.join_in_wave(9, 3, false));
    assert_eq!(membership.wave_of(9), Some(3));
    assert_eq!(membership.raiders_of_wave(2).count(), 0);
    // Leaving drops the wave's leader.
    assert!(membership.leave(9));
    assert_eq!(membership.leader_of_wave(3), None);
    assert_eq!(membership.leader(), None);
    assert!(!membership.leave(9));
}

#[test]
fn m11e_rv_membership_keeps_the_sk_seam_contract() {
    let mut membership = RaidMembership::new();
    assert!(membership.is_empty());
    assert!(membership.join(9, true));
    assert!(!membership.join(9, false), "joining twice is refused");
    assert!(membership.join(4, false));
    assert_eq!(membership.len(), 2);
    assert_eq!(membership.leader(), Some(9));
    assert_eq!(membership.raiders().collect::<Vec<_>>(), [4, 9]);
    assert!(membership.leave(9));
    assert_eq!(membership.leader(), None);
    assert!(!membership.leave(9));
}

#[test]
fn m11e_rv_membership_join_loaded_keeps_the_saved_wave() {
    let raider = LoadedRaider {
        uuid: 5,
        entity: 12,
        raid_id: Some(3),
        wave: 4,
        patrol_leader: true,
    };
    let mut membership = RaidMembership::new();
    assert!(membership.join_loaded(&raider));
    assert_eq!(membership.wave_of(5), Some(4));
    assert_eq!(membership.leader_of_wave(4), Some(5));
}

#[test]
fn m11e_rv_reconcile_keeps_the_saved_wave_after_reload() {
    let mut store = RaidsStore::new();
    store.put(RaidData::create(3, BlockPos::new(0, 64, 0), 2));
    // Save and reload the raids data, as a restart does.
    let reloaded = RaidsStore::from_nbt(&store.to_nbt());
    let mut runtimes = RaidRuntimes::load(&reloaded, |_| 1);
    let raider = LoadedRaider {
        uuid: 11,
        entity: 40,
        raid_id: Some(3),
        wave: 4,
        patrol_leader: true,
    };
    assert_eq!(runtimes.reconcile_raider(&reloaded, &raider), Some(3));
    let membership = runtimes.get(3).unwrap().membership();
    assert_eq!(membership.wave_of(11), Some(4));
    assert_eq!(membership.leader_of_wave(4), Some(11));
    assert_eq!(membership.raiders_of_wave(4).collect::<Vec<_>>(), [11]);
    // Another raider of another wave keeps its own wave and does not lead it.
    let other = LoadedRaider {
        uuid: 12,
        entity: 41,
        raid_id: Some(3),
        wave: 2,
        patrol_leader: false,
    };
    assert_eq!(runtimes.reconcile_raider(&reloaded, &other), Some(3));
    let membership = runtimes.get(3).unwrap().membership();
    assert_eq!(membership.wave_of(12), Some(2));
    assert_eq!(membership.leader_of_wave(2), None);
    assert_eq!(membership.leader_of_wave(4), Some(11));
}

// --- one raider's state ---------------------------------------------------------------------

#[test]
fn m11e_rv_can_join_raid() {
    assert!(can_join_raid(true, true, 0));
    assert!(can_join_raid(true, true, 2400));
    assert!(!can_join_raid(true, true, 2401));
    assert!(!can_join_raid(true, false, 0));
    assert!(!can_join_raid(false, true, 0));
}

#[test]
fn m11e_rv_raider_state_join_and_leave() {
    let mut state = RaiderState {
        ticks_outside_raid: 12,
        patrol_leader: true,
        ..RaiderState::default()
    };
    state.join(2, 4);
    assert_eq!(state.raid, Some(2));
    assert_eq!(state.wave, 4);
    assert!(state.can_join_raid);
    assert_eq!(state.ticks_outside_raid, 0);
    assert!(state.has_raid(None));
    assert!(state.has_active_raid(true));
    assert!(!state.has_active_raid(false));
    state.leave();
    assert_eq!(state.raid, None);
    assert!(!state.has_active_raid(true));
}

#[test]
fn m11e_rv_raider_state_joins_a_nearby_raid_every_twenty_ticks() {
    let mut state = RaiderState {
        can_join_raid: true,
        ..RaiderState::default()
    };
    // Not on the 20-tick boundary, no nearby raid, or already in one: no join.
    assert_eq!(state.nearby_raid_to_join(19, Some(3), true, 0), None);
    assert_eq!(state.nearby_raid_to_join(20, None, true, 0), None);
    state.raid = Some(1);
    assert_eq!(state.nearby_raid_to_join(20, Some(3), true, 0), None);
    state.raid = None;
    assert_eq!(state.nearby_raid_to_join(20, Some(3), true, 0), Some(3));
    // Too long without action, or dead: refused.
    assert_eq!(state.nearby_raid_to_join(40, Some(3), true, 2401), None);
    assert_eq!(state.nearby_raid_to_join(40, Some(3), false, 0), None);
    assert_eq!(state.nearby_raid_to_join(40, Some(3), true, 2400), Some(3));
}

#[test]
fn m11e_rv_raider_state_target_resets_no_action() {
    let mut state = RaiderState {
        can_join_raid: true,
        ..RaiderState::default()
    };
    assert!(!state.target_resets_no_action(true), "no raid yet");
    state.raid = Some(1);
    assert!(state.target_resets_no_action(true));
    assert!(!state.target_resets_no_action(false));
    state.can_join_raid = false;
    assert!(!state.target_resets_no_action(true));
}

#[test]
fn m11e_rv_raider_state_death() {
    let state = RaiderState {
        raid: Some(1),
        wave: 3,
        patrol_leader: true,
        ..RaiderState::default()
    };
    let death = state.die(true);
    assert!(death.credit_hero);
    assert_eq!(death.remove_leader_wave, Some(3));
    assert!(!death.remove_from_total_health, "die passes false");
    let plain = RaiderState {
        raid: Some(1),
        wave: 3,
        ..RaiderState::default()
    };
    let death = plain.die(false);
    assert!(!death.credit_hero);
    assert_eq!(death.remove_leader_wave, None);
}

#[test]
fn m11e_rv_raider_state_persistence_rules() {
    let mut state = RaiderState::default();
    assert!(state.remove_when_far_away(true));
    assert!(!state.remove_when_far_away(false));
    assert!(!state.requires_custom_persistence(false));
    state.raid = Some(2);
    assert!(
        !state.remove_when_far_away(true),
        "never far away in a raid"
    );
    assert!(state.requires_custom_persistence(false));
    assert!(state.requires_custom_persistence(true));
}

#[test]
fn m11e_rv_witch_spawn_can_join() {
    assert!(RaiderState::can_join_from_spawn(false, true));
    assert!(RaiderState::can_join_from_spawn(false, false));
    assert!(!RaiderState::can_join_from_spawn(true, true));
    assert!(RaiderState::can_join_from_spawn(true, false));
}

// --- the cleanup and the health sum ---------------------------------------------------------

/// A level lookup over a fixed set of raiders.
#[derive(Default)]
struct FakeLookup {
    raiders: BTreeMap<u128, RaiderFacts>,
    level: &'static str,
}

impl RaiderLookup for FakeLookup {
    fn level_key(&self) -> &'static str {
        self.level
    }

    fn raider(&self, uuid: u128) -> Option<RaiderFacts> {
        self.raiders.get(&uuid).copied()
    }
}

/// A healthy raider at the centre of its raid.
fn facts(entity: i32) -> RaiderFacts {
    RaiderFacts {
        entity,
        health: 10.0,
        removed: false,
        dimension: "minecraft:overworld",
        distance_to_center_sqr: 0.0,
        tick_count: 0,
        entity_in_level: true,
        no_action_time: 0,
        in_village: true,
    }
}

/// A book with one raid `1` whose members are `raiders` (uuid, facts).
fn book(raiders: &[(u128, RaiderFacts)]) -> (RaidRaiders<FakeLookup>, RaidMembership) {
    let mut lookup = FakeLookup {
        level: "minecraft:overworld",
        ..FakeLookup::default()
    };
    let mut membership = RaidMembership::new();
    for (uuid, facts) in raiders {
        lookup.raiders.insert(*uuid, *facts);
        membership.join_in_wave(*uuid, 1, false);
    }
    (RaidRaiders::new(lookup), membership)
}

#[test]
fn m11e_rv_cleanup_drops_removed_far_and_other_dimension() {
    let mut removed = facts(1);
    removed.removed = true;
    let mut far = facts(2);
    far.distance_to_center_sqr = 12544.0;
    let mut other = facts(3);
    other.dimension = "minecraft:the_nether";
    let mut near = facts(4);
    near.distance_to_center_sqr = 12543.5;
    let (mut book, membership) = book(&[(1, removed), (2, far), (3, other), (4, near)]);
    let losses = book.cleanup(1, &membership);
    assert_eq!(
        losses.iter().map(|loss| loss.uuid).collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert_eq!(losses[0].entity, 1);
    assert_eq!(losses[0].health, 10.0);
    assert_eq!(book.aux(1).unwrap().ticks_outside_raid(4), 0);
}

#[test]
fn m11e_rv_cleanup_counts_ticks_outside_the_raid() {
    let mut outside = facts(1);
    outside.tick_count = 601;
    outside.in_village = false;
    outside.no_action_time = 2401;
    let (mut book, membership) = book(&[(1, outside)]);
    for tick in 1..30 {
        assert!(book.cleanup(1, &membership).is_empty(), "tick {tick}");
        assert_eq!(book.aux(1).unwrap().ticks_outside_raid(1), tick);
    }
    let losses = book.cleanup(1, &membership);
    assert_eq!(losses.len(), 1, "the 30th tick drops it");
    assert_eq!(losses[0].uuid, 1);
    assert_eq!(book.aux(1).unwrap().ticks_outside_raid(1), 0);
}

#[test]
fn m11e_rv_cleanup_keeps_raiders_in_a_village() {
    let mut inside = facts(1);
    inside.tick_count = 601;
    inside.no_action_time = 2401;
    let (mut book, membership) = book(&[(1, inside)]);
    for _ in 0..40 {
        assert!(book.cleanup(1, &membership).is_empty());
    }
    assert_eq!(book.aux(1).unwrap().ticks_outside_raid(1), 0);
}

#[test]
fn m11e_rv_cleanup_waits_600_ticks_before_the_bounds_checks() {
    let mut young = facts(1);
    young.tick_count = 600;
    young.entity_in_level = false;
    young.in_village = false;
    young.no_action_time = 2401;
    let (mut book, membership) = book(&[(1, young)]);
    for _ in 0..40 {
        assert!(book.cleanup(1, &membership).is_empty());
    }
    assert_eq!(book.aux(1).unwrap().ticks_outside_raid(1), 0);
}

#[test]
fn m11e_rv_cleanup_drops_a_missing_entity_after_600_ticks() {
    let mut missing = facts(1);
    missing.tick_count = 601;
    missing.entity_in_level = false;
    let (mut book, membership) = book(&[(1, missing)]);
    let losses = book.cleanup(1, &membership);
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0].uuid, 1);
}

#[test]
fn m11e_rv_living_health_sums_the_members() {
    let mut a = facts(1);
    a.health = 3.5;
    let mut b = facts(2);
    b.health = 6.25;
    let (mut book, membership) = book(&[(1, a), (2, b)]);
    assert_eq!(book.living_health(1, &membership), 9.75);
    // A member the level no longer knows adds nothing.
    let mut extra = membership.clone();
    extra.join_in_wave(3, 1, false);
    assert_eq!(book.living_health(1, &extra), 9.75);
}

#[test]
fn m11e_rv_raider_hooks_keep_the_joined_entities() {
    let mut book = RaidRaiders::new(FakeLookup::default());
    book.joined(1, 7);
    book.joined(1, 8);
    assert_eq!(book.aux(1).unwrap().joined().collect::<Vec<_>>(), [7, 8]);
    book.left(1, 7);
    assert_eq!(book.aux(1).unwrap().joined().collect::<Vec<_>>(), [8]);
    book.set_celebrating(1, 42, true);
    assert!(book.is_celebrating(1, 42));
    book.set_celebrating(1, 42, false);
    assert!(!book.is_celebrating(1, 42));
    assert!(book.remove_raid(1).is_some());
    assert!(book.aux(1).is_none());
}

// --- raid buffs and celebration -------------------------------------------------------------

/// A random that answers a fixed float and counts the float draws.
struct FixedFloat {
    inner: LegacyRandom,
    value: f32,
    floats: usize,
}

impl FixedFloat {
    fn new(value: f32) -> Self {
        Self {
            inner: LegacyRandom::new(0),
            value,
            floats: 0,
        }
    }
}

impl RandomSource for FixedFloat {
    fn next_long(&mut self) -> i64 {
        self.inner.next_long()
    }

    fn next_int(&mut self) -> i32 {
        self.inner.next_int()
    }

    fn next_int_bounded(&mut self, bound: i32) -> i32 {
        self.inner.next_int_bounded(bound)
    }

    fn next_float(&mut self) -> f32 {
        self.floats += 1;
        self.value
    }

    fn next_double(&mut self) -> f64 {
        self.inner.next_double()
    }
}

#[test]
fn m11e_rv_raid_buffs_draw_only_for_pillager_and_vindicator() {
    let mut random = FixedFloat::new(0.0);
    for kind in RaiderKind::ALL {
        let _ = apply_raid_buffs(kind, 2, 5, &mut random);
    }
    assert_eq!(
        random.floats, 2,
        "one draw each for pillager and vindicator"
    );
}

#[test]
fn m11e_rv_raid_buffs_compare_with_the_enchant_odds() {
    // Omen level 5: odds 0.75. A draw below it enchants, above it does not.
    let mut lucky = FixedFloat::new(0.5);
    let buff = apply_raid_buffs(RaiderKind::Vindicator, 1, 5, &mut lucky);
    assert_eq!(
        buff,
        RaidBuff {
            enchant: true,
            provider: Some("minecraft:raid/vindicator"),
        }
    );
    let mut unlucky = FixedFloat::new(0.8);
    let buff = apply_raid_buffs(RaiderKind::Pillager, 6, 5, &mut unlucky);
    assert_eq!(
        buff,
        RaidBuff {
            enchant: false,
            provider: None,
        }
    );
    // Omen level 1: odds 0, so even a zero draw does not enchant (`0.0 <= 0.0` does!).
    let mut zero = FixedFloat::new(0.0);
    assert!(apply_raid_buffs(RaiderKind::Pillager, 6, 1, &mut zero).enchant);
    let mut any = FixedFloat::new(0.1);
    assert!(!apply_raid_buffs(RaiderKind::Pillager, 6, 1, &mut any).enchant);
}

#[test]
fn m11e_rv_raid_buff_providers_follow_the_wave() {
    let buff = |kind, wave| {
        let mut random = FixedFloat::new(0.0);
        apply_raid_buffs(kind, wave, 5, &mut random).provider
    };
    assert_eq!(buff(RaiderKind::Pillager, 2), None);
    assert_eq!(
        buff(RaiderKind::Pillager, 4),
        Some("minecraft:raid/pillager_post_wave_3")
    );
    assert_eq!(
        buff(RaiderKind::Pillager, 6),
        Some("minecraft:raid/pillager_post_wave_5")
    );
    assert_eq!(
        buff(RaiderKind::Vindicator, 3),
        Some("minecraft:raid/vindicator")
    );
    assert_eq!(
        buff(RaiderKind::Vindicator, 6),
        Some("minecraft:raid/vindicator_post_wave_5")
    );
    assert_eq!(buff(RaiderKind::Evoker, 6), None);
}

#[test]
fn m11e_rv_celebrate_sounds() {
    for kind in RaiderKind::ALL {
        let sound = celebrate_sound(kind);
        assert!(sound.starts_with("minecraft:entity."));
        assert!(sound.ends_with(".celebrate"));
    }
    assert_ne!(
        celebrate_sound(RaiderKind::Pillager),
        celebrate_sound(RaiderKind::Witch)
    );
}

// --- the raider goals' raid view ------------------------------------------------------------

/// A world with one active raid 2 at `center` in its saved data.
fn raid_world(center: BlockPos) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let mut store = RaidsStore::new();
    store.put(RaidData::create(2, center, 2));
    world.set_raids(store);
    world
}

#[test]
fn m11e_rv_goal_raid_reads_the_store_by_id() {
    let mut world = raid_world(BlockPos::new(100, 64, -5));
    let raid = raid_of(&mut world, 2).expect("the raid is loaded");
    assert_eq!(raid.id, 2);
    assert!(raid.active && !raid.over && !raid.loss && !raid.victory);
    assert_eq!(raid.center, BlockPos::new(100, 64, -5));
    assert_eq!(raid.groups_spawned, 0);
    assert!(raid.is_active_and_not_over());
    assert_eq!(raid.bottom_center(), Vec3::new(100.5, f64::from(64), -4.5));
    assert_eq!(raid_of(&mut world, 99), None);
    // No raid level at all: no raid either.
    let mut plain = MemoryWorld::new();
    assert_eq!(raid_of(&mut plain, 2), None);
}

#[test]
fn m11e_rv_goal_nearby_raid_uses_the_store_index() {
    let mut world = raid_world(BlockPos::new(0, 64, 0));
    assert_eq!(
        nearby_active_raid(&mut world, BlockPos::new(1, 64, 1)),
        Some(2)
    );
    assert_eq!(
        nearby_active_raid(&mut world, BlockPos::new(200, 64, 0)),
        None,
        "beyond the 96-block raid radius"
    );
    world.raids_mut().unwrap().get_mut(2).unwrap().active = false;
    assert_eq!(
        nearby_active_raid(&mut world, BlockPos::new(1, 64, 1)),
        None
    );
}

#[test]
fn m11e_rv_goal_join_leave_and_leader() {
    let mut world = raid_world(BlockPos::new(0, 64, 0));
    assert!(join_raid(&mut world, 2, 1, 9, false));
    assert!(join_raid(&mut world, 2, 1, 10, true));
    assert_eq!(wave_leader(&mut world, 2, 1), Some(10));
    assert_eq!(wave_leader(&mut world, 2, 2), None);
    let current = current_raid(&mut world, 9).expect("9 joined");
    assert_eq!(current.wave, 1);
    assert_eq!(current.raid.id, 2);
    assert_eq!(current_raid(&mut world, 11), None);
    // An existing member moves wave; the old wave loses its leader.
    assert!(!join_raid(&mut world, 2, 3, 10, false));
    assert_eq!(wave_leader(&mut world, 2, 1), None);
    assert_eq!(current_raid(&mut world, 10).unwrap().wave, 3);
    assert!(leave_raid(&mut world, 2, 9));
    assert_eq!(current_raid(&mut world, 9), None);
    assert!(!leave_raid(&mut world, 2, 9));
    // No such raid: no join.
    assert!(!join_raid(&mut world, 99, 1, 9, false));
}

#[test]
fn m11e_rv_goal_is_village_is_within_one_section() {
    let mut world = MemoryWorld::new();
    assert!(!is_village(&mut world, BlockPos::new(0, 64, 0)));
    // An occupied meeting point is a village centre.
    let bell = BlockPos::new(8, 64, 8);
    {
        let manager = world.poi_mut();
        manager.add(bell, PoiKind::Meeting);
        manager.take(|kind| kind == PoiKind::Meeting, |_, _| true, bell, 8, 1);
    }
    assert!(is_village(&mut world, BlockPos::new(1, 64, 1)));
    assert!(is_village(&mut world, BlockPos::new(15, 64, 15)));
    // One section away is still close (distance 1); two is not.
    assert!(is_village(&mut world, BlockPos::new(16, 64, 0)));
    assert!(!is_village(&mut world, BlockPos::new(32, 64, 0)));
}

/// A raider's view of one active, ongoing raid 2 in wave 1.
fn active_current_raid() -> CurrentRaid {
    CurrentRaid {
        wave: 1,
        raid: GoalRaid {
            id: 2,
            active: true,
            started: true,
            over: false,
            loss: false,
            victory: false,
            center: BlockPos::new(0, 64, 0),
            groups_spawned: 1,
            omen_level: 2,
        },
    }
}

#[test]
fn m11e_rv_goal_predicates() {
    let active = active_current_raid();
    let lost = CurrentRaid {
        raid: GoalRaid {
            loss: true,
            over: true,
            ..active.raid
        },
        ..active
    };
    let inactive = CurrentRaid {
        raid: GoalRaid {
            active: false,
            ..active.raid
        },
        ..active
    };
    // Pathfind.
    assert!(pathfind_to_raid_can_use(false, false, Some(&active), false));
    assert!(!pathfind_to_raid_can_use(true, false, Some(&active), false));
    assert!(!pathfind_to_raid_can_use(false, true, Some(&active), false));
    assert!(!pathfind_to_raid_can_use(false, false, Some(&active), true));
    assert!(!pathfind_to_raid_can_use(false, false, Some(&lost), false));
    assert!(!pathfind_to_raid_can_use(
        false,
        false,
        Some(&inactive),
        false
    ));
    assert!(!pathfind_to_raid_can_use(false, false, None, false));
    assert!(pathfind_to_raid_can_continue(Some(&active), false));
    assert!(!pathfind_to_raid_can_continue(Some(&active), true));
    assert!(!pathfind_to_raid_can_continue(Some(&lost), false));
    // Celebration is for a lost raid.
    assert!(celebration_can_use(true, false, Some(&lost)));
    assert!(!celebration_can_use(true, true, Some(&lost)));
    assert!(!celebration_can_use(false, false, Some(&lost)));
    assert!(!celebration_can_use(true, false, Some(&active)));
    // Move through village follows an active raid.
    assert!(move_through_village_raid_ok(Some(&active)));
    assert!(!move_through_village_raid_ok(Some(&lost)));
    assert!(!move_through_village_raid_ok(None));
}

#[test]
fn m11e_rv_goal_captain_gate() {
    let active = active_current_raid();
    // Paper's mob-griefing rule first: off means no pickup at all.
    assert!(cannot_pick_up_banner(
        false,
        Some(&active),
        true,
        false,
        false
    ));
    // A raider that can lead, without a banner, in an active raid, with no leader.
    assert!(!cannot_pick_up_banner(
        true,
        Some(&active),
        true,
        false,
        false
    ));
    assert!(cannot_pick_up_banner(
        true,
        Some(&active),
        true,
        false,
        true
    ));
    assert!(cannot_pick_up_banner(
        true,
        Some(&active),
        false,
        false,
        false
    ));
    assert!(cannot_pick_up_banner(
        true,
        Some(&active),
        true,
        true,
        false
    ));
    assert!(cannot_pick_up_banner(true, None, true, false, false));
    let over = CurrentRaid {
        raid: GoalRaid {
            over: true,
            ..active.raid
        },
        ..active
    };
    assert!(cannot_pick_up_banner(true, Some(&over), true, false, false));
}

// --- the raid goals on a real mob ------------------------------------------------------------

/// A pillager harness in a raid 2 at x=100, as a member of wave 1, with a stone floor and an
/// accepting navigator.
fn raid_harness(status: crate::village::raid::RaidStatus) -> Harness {
    let mut harness = Harness::new("minecraft:pillager", Vec3::new(0.5, 64.0, 0.5));
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -16..=16 {
        for z in -16..=16 {
            harness.world.put(BlockPos::new(x, 63, z), stone);
        }
    }
    let mut raid = RaidData::create(2, BlockPos::new(100, 64, 0), 2);
    raid.status = status;
    let mut store = RaidsStore::new();
    store.put(raid);
    harness.world.set_raids(store);
    let uuid = harness
        .world
        .context()
        .entities
        .get(harness.id)
        .unwrap()
        .base
        .uuid;
    harness
        .world
        .context()
        .raids
        .entry(2, || 1)
        .membership_mut()
        .join_in_wave(uuid, 1, false);
    harness.nav = crate::entity::ai::RecordingNavigator::accepting();
    harness.nav.done = true;
    harness.nav.stable = true;
    harness
}

#[test]
fn m11e_rv_pathfind_goal_moves_toward_the_raid_center() {
    use crate::entity::ai::NavRequest;
    use crate::entity::ai::goal::raider::{PathfindToRaid, RaiderGoal};

    let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
    let mut goal = RaiderGoal::PathfindToRaid(PathfindToRaid::new());
    assert!(
        harness.run(|cx| goal.can_use(cx)),
        "outside a village, in an active raid"
    );
    harness.run(|cx| goal.tick(cx));
    let moved = harness
        .nav
        .requests
        .iter()
        .find_map(|request| match request {
            NavRequest::MoveToPos { x, z, speed, .. } => Some((*x, *z, *speed)),
            _ => None,
        });
    let (x, z, speed) = moved.expect("a move request");
    assert!(x > 0.5, "towards the raid at x=100: {x}");
    assert!(z.abs() < 32.0, "{z}");
    assert_eq!(speed, 1.0);
}

#[test]
fn m11e_rv_pathfind_goal_recruits_nearby_raiders() {
    use crate::entity::ai::goal::raider::{PathfindToRaid, RaiderGoal};

    let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
    let other = harness
        .world
        .add_mob("minecraft:vindicator", Vec3::new(3.0, 64.0, 0.5));
    {
        let entity = harness.world.context().entities.get_mut(other).unwrap();
        entity.base.tick_count = 10;
        match &mut entity.kind {
            crate::entity::EntityKind::Mob(mob) => {
                mob.species.raider_mut().unwrap().can_join_raid = true;
            }
            _ => panic!("not a mob"),
        }
    }
    harness
        .world
        .context()
        .entities
        .get_mut(harness.id)
        .unwrap()
        .base
        .tick_count = 25;
    let other_uuid = harness
        .world
        .context()
        .entities
        .get(other)
        .unwrap()
        .base
        .uuid;
    let mut goal = RaiderGoal::PathfindToRaid(PathfindToRaid::new());
    harness.run(|cx| goal.tick(cx));
    let membership = harness.world.context().raids.get(2).unwrap().membership();
    assert!(membership.contains(other_uuid));
    // The source joins recruits to the wave being spawned (`getGroupsSpawned`).
    assert_eq!(membership.wave_of(other_uuid), Some(0));
}

#[test]
fn m11e_rv_celebration_goal_follows_a_lost_raid() {
    use crate::entity::ai::goal::raider::{RaiderCelebration, RaiderGoal};

    let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
    let mut goal = RaiderGoal::RaiderCelebration(RaiderCelebration::new());
    assert!(!harness.run(|cx| goal.can_use(cx)));
    harness
        .world
        .raids_mut()
        .unwrap()
        .get_mut(2)
        .unwrap()
        .status = crate::village::raid::RaidStatus::Loss;
    assert!(harness.run(|cx| goal.can_use(cx)));
    harness.run(|cx| goal.start(cx));
    let RaiderGoal::RaiderCelebration(state) = &goal else {
        panic!("celebration")
    };
    assert!(state.is_celebrating());
    assert!(celebrating_flag(&mut harness), "IS_CELEBRATING is synched");
    harness.run(|cx| goal.tick(cx));
    harness.run(|cx| goal.stop(cx));
    assert!(!celebrating_flag(&mut harness));
    let RaiderGoal::RaiderCelebration(state) = &goal else {
        panic!("celebration")
    };
    assert!(!state.is_celebrating());
}

/// The synched `IS_CELEBRATING` of the harness's mob.
fn celebrating_flag(harness: &mut Harness) -> bool {
    harness.mob(|mob| {
        let slot = crate::entity::data::index(mob.type_id(), "IS_CELEBRATING").unwrap();
        matches!(
            mob.base().data.get(slot),
            Some(crate::entity::data::DataValue::Boolean(true))
        )
    })
}

/// `Raider.canJoinPatrol`: a raider in an active raid is no patrol companion, so a patroller
/// with only such a neighbour stops patrolling.
#[test]
fn a_raider_in_an_active_raid_is_no_patrol_companion() {
    use crate::entity::ai::goal::patrol::PatrolGoal;

    for (in_raid, patrolling) in [(true, false), (false, true)] {
        let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
        let other = harness
            .world
            .add_mob("minecraft:vindicator", Vec3::new(3.0, 64.0, 0.5));
        if in_raid {
            let uuid = harness
                .world
                .context()
                .entities
                .get(other)
                .unwrap()
                .base
                .uuid;
            assert!(join_raid(&mut harness.world, 2, 1, uuid, false));
        }
        harness.mob(|mob| {
            let data = mob.mob_mut().species.raider_mut().unwrap();
            data.patrolling = true;
            data.patrol_target = Some(BlockPos::new(200, 64, 0));
        });
        let mut goal = PatrolGoal::default();
        harness.run(|cx| goal.tick(cx));
        let now = harness.mob(|mob| mob.mob().species.raider().unwrap().patrolling);
        assert_eq!(now, patrolling, "companion in a raid: {in_raid}");
    }
}

/// `Raider.pickUpItem`: a raider of an active raid that walks over the ominous banner leads
/// its wave when the wave has no leader, and only picks it up as any mob would when it has.
#[test]
fn a_raider_that_picks_up_the_banner_leads_a_leaderless_wave() {
    use crate::entity::add_fresh_entity;
    use crate::entity::item::{SpawnSpec, new_entity};
    use crate::village::raid_raider::{set_wave_leader, wave_leader};

    for leader_before in [None, Some(99_u128)] {
        let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
        if let Some(leader) = leader_before {
            let _ = set_wave_leader(&mut harness.world, 2, 1, leader);
        }
        let id = harness.world.context().entity_ids.next();
        let spawn = SpawnSpec {
            pos: [0.5, 64.0, 0.5],
            motion: [0.0; 3],
            pickup_delay: 0,
            thrower: None,
        };
        let banner = crate::entity::mob::kinds::illager::ominous_banner();
        let item = add_fresh_entity(&mut harness.world, new_entity(id, 7, banner, &spawn, 0.0));
        harness.mob(|mob| crate::entity::mob::pickup::pick_up_item(mob, item));
        let uuid = harness.mob(|mob| mob.base().uuid);
        let leads = leader_before.is_none();
        assert_eq!(
            wave_leader(&mut harness.world, 2, 1),
            Some(leader_before.unwrap_or(uuid))
        );
        let (flag, patrolling) = harness.mob(|mob| {
            let raider = mob.mob().species.raider().unwrap();
            (raider.patrol_leader, raider.patrolling)
        });
        assert_eq!(flag, leads, "leader before: {leader_before:?}");
        assert_eq!(patrolling, leads, "`setPatrolLeader` sets patrolling");
    }
}

/// `HoldGroundAttackGoal.canUse` asks for no current raid: a patrol member that joined a
/// raid shoots and advances like any raider.
#[test]
fn a_patrolling_raider_holds_its_ground_only_without_a_raid() {
    use crate::entity::ai::goal::raider::RaiderGoal;

    for (raid, holds) in [(Some(2), false), (None, true)] {
        let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
        harness
            .world
            .add_player(crate::world::PlayerFacts::standing(
                1,
                Vec3::new(8.5, 64.0, 0.5),
            ));
        harness.mob(|mob| {
            mob.mob_mut().mob.target = Some(crate::entity::EntityRef::Player(1));
            let data = mob.mob_mut().species.raider_mut().unwrap();
            data.patrolling = true;
            data.raid = raid;
        });
        let mut goal = RaiderGoal::HoldGroundAttack;
        assert_eq!(harness.run(|cx| goal.can_use(cx)), holds, "raid {raid:?}");
    }
}

#[test]
fn m11e_rv_banner_goal_finds_takes_and_leads() {
    use crate::entity::add_fresh_entity;
    use crate::entity::ai::NavRequest;
    use crate::entity::ai::goal::raider::{ObtainBanner, RaiderGoal};
    use crate::entity::ai::path::path::{Path, PathNode};
    use crate::entity::item::{SpawnSpec, new_entity};
    use plank_items::components::equippable::EquipmentSlot;

    let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
    let banner = crate::entity::mob::kinds::illager::ominous_banner();
    let banner_id = {
        let id = harness.world.context().entity_ids.next();
        let spawn = SpawnSpec {
            pos: [2.5, 64.0, 0.5],
            motion: [0.0; 3],
            pickup_delay: 0,
            thrower: None,
        };
        add_fresh_entity(
            &mut harness.world,
            new_entity(id, 0x2000, banner.clone(), &spawn, 0.0),
        )
    };
    // The navigator answers a path that reaches the banner.
    let node = PathNode {
        x: 2,
        y: 64,
        z: 0,
        ..PathNode::default()
    };
    harness.nav.path = Some(Path::new(vec![node], BlockPos::new(2, 64, 0), true));

    let mut goal = RaiderGoal::ObtainRaidLeaderBanner(ObtainBanner::new());
    assert!(harness.run(|cx| goal.can_use(cx)));
    let RaiderGoal::ObtainRaidLeaderBanner(state) = &goal else {
        panic!("banner goal")
    };
    assert_eq!(state.pursued_banner(), Some(banner_id));
    harness.run(|cx| goal.start(cx));
    let Some(NavRequest::MoveToPath { some: true, speed }) = harness.nav.requests.last() else {
        panic!("a path was followed: {:?}", harness.nav.requests.last());
    };
    assert!((*speed - 1.15).abs() < 1e-12);

    // Within 1.414 blocks: the banner goes to the head, the taker leads the wave.
    harness
        .world
        .context()
        .entities
        .get_mut(harness.id)
        .unwrap()
        .base
        .pos = Vec3::new(1.5, 64.0, 0.5);
    harness.run(|cx| goal.tick(cx));
    let mob = &harness
        .world
        .context_ref()
        .entities
        .get(harness.id)
        .unwrap();
    let uuid = mob.base.uuid;
    let crate::entity::EntityKind::Mob(mob) = &mob.kind else {
        panic!("mob")
    };
    assert_eq!(mob.mob.equipment.get(EquipmentSlot::Head), &banner);
    assert_eq!(mob.mob.drop_chances.get(EquipmentSlot::Head), 2.0);
    assert!(mob.species.raider().unwrap().patrol_leader);
    assert_eq!(
        harness
            .world
            .context()
            .raids
            .get(2)
            .unwrap()
            .membership()
            .leader_of_wave(1),
        Some(uuid)
    );
    assert!(
        harness
            .world
            .context_ref()
            .entities
            .get(banner_id)
            .is_none(),
        "the banner item was taken"
    );
}

#[test]
fn m11e_rv_banner_goal_caches_unreachable_banners_for_600_ticks() {
    use crate::entity::add_fresh_entity;
    use crate::entity::ai::NavRequest;
    use crate::entity::ai::goal::raider::{ObtainBanner, RaiderGoal};
    use crate::entity::item::{SpawnSpec, new_entity};

    let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
    let banner = crate::entity::mob::kinds::illager::ominous_banner();
    {
        let id = harness.world.context().entity_ids.next();
        let spawn = SpawnSpec {
            pos: [2.5, 64.0, 0.5],
            motion: [0.0; 3],
            pickup_delay: 0,
            thrower: None,
        };
        add_fresh_entity(
            &mut harness.world,
            new_entity(id, 0x3000, banner, &spawn, 0.0),
        );
    }
    harness.nav.path = None;
    let mut goal = RaiderGoal::ObtainRaidLeaderBanner(ObtainBanner::new());
    assert!(!harness.run(|cx| goal.can_use(cx)));
    let searches = harness
        .nav
        .requests
        .iter()
        .filter(|request| matches!(request, NavRequest::CreatePathToEntity { .. }))
        .count();
    assert_eq!(searches, 1);
    // Cached: the same banner is not searched again before 600 ticks.
    assert!(!harness.run(|cx| goal.can_use(cx)));
    assert_eq!(
        harness
            .nav
            .requests
            .iter()
            .filter(|request| matches!(request, NavRequest::CreatePathToEntity { .. }))
            .count(),
        searches
    );
    harness.world.set_game_time(600);
    assert!(!harness.run(|cx| goal.can_use(cx)));
    assert_eq!(
        harness
            .nav
            .requests
            .iter()
            .filter(|request| matches!(request, NavRequest::CreatePathToEntity { .. }))
            .count(),
        searches + 1
    );
}

/// Holding ground: a target inside the hostile radius turns the raider aggressive without a
/// draw; a farther one is only looked at, after one `nextInt(50)`.
#[test]
fn holding_ground_draws_only_for_a_distant_target() {
    use crate::entity::ai::goal::raider::RaiderGoal;
    use crate::util::java_random::JavaRandom;

    for (x, near) in [(8.5, true), (30.5, false)] {
        let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
        harness
            .world
            .add_player(crate::world::PlayerFacts::standing(
                1,
                Vec3::new(x, 64.0, 0.5),
            ));
        harness.mob(|mob| {
            mob.mob_mut().mob.target = Some(crate::entity::EntityRef::Player(1));
        });
        let seed = (0..1000)
            .find(|seed| JavaRandom::new(*seed).next_int(50) != 0)
            .expect("a seed without the ambient sound");
        harness.world.context().entity_random = JavaRandom::new(seed);
        let mut goal = RaiderGoal::HoldGroundAttack;
        harness.run(|cx| goal.tick(cx));
        assert_eq!(harness.mob(|mob| mob.mob().mob.aggressive), near, "x {x}");
        let mut expected = JavaRandom::new(seed);
        if !near {
            let _ = expected.next_int(50);
        }
        assert_eq!(harness.world.context_ref().entity_random, expected, "x {x}");
    }
}

/// The celebration: silence gates the sound's draw, riding gates the jump's, and the sound
/// draws first.
#[test]
fn celebration_draws_the_sound_before_the_jump() {
    use crate::entity::ai::goal::raider::{RaiderCelebration, RaiderGoal};
    use crate::entity::events::EntityEvent;
    use crate::util::java_random::JavaRandom;

    // The first draw picks the sound, and the second one picks no jump.
    let seed = (0..100_000)
        .find(|seed| {
            let mut random = JavaRandom::new(*seed);
            random.next_int(50) == 0 && random.next_int(25) != 0
        })
        .expect("a seed for a sound and no jump");
    for (silent, riding) in [(false, false), (true, false), (false, true), (true, true)] {
        let mut harness = raid_harness(crate::village::raid::RaidStatus::Ongoing);
        harness.mob(|mob| {
            mob.base_mut().silent = silent;
            mob.base_mut().vehicle = riding.then_some(999);
        });
        let _ = harness.world.context().events.entities.take();
        harness.world.context().entity_random = JavaRandom::new(seed);
        let mut goal = RaiderGoal::RaiderCelebration(RaiderCelebration::default());
        harness.run(|cx| goal.tick(cx));
        let sounds = harness
            .world
            .context()
            .events
            .entities
            .take()
            .iter()
            .filter(|event| matches!(event, EntityEvent::Sound { .. }))
            .count();
        assert_eq!(sounds, usize::from(!silent), "{silent} {riding}");
        // Without the sound draw the jump takes the first one.
        let mut expected = JavaRandom::new(seed);
        if !silent {
            let _ = expected.next_int(50);
        }
        let jumped = !riding && expected.next_int(25) == 0;
        assert_eq!(harness.jump.jump, jumped, "{silent} {riding}");
        assert_eq!(harness.world.context_ref().entity_random, expected);
    }
}
