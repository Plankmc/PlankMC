//! The RV raider tests: per-wave membership and leaders, one raider's raid rules, the cleanup
//! and health sum behind `RaidHost`, the raid buff draw and the celebration sounds.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test data")]

use std::collections::BTreeMap;

use super::{
    RaidBuff, RaidMembership, RaidRaiders, RaiderFacts, RaiderHooks, RaiderLookup, RaiderState,
    apply_raid_buffs, can_join_raid, celebrate_sound,
};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::village::raid::{LoadedRaider, RaidHost};
use crate::village::raid_waves::RaiderKind;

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
