//! The M11e SK-W seam tests: the world-side registries, hooks and neutral stubs.
//!
//! Every test here pins a reservation: the POI type metadata against the data registry, the
//! lossless raid records (in `raid/tests.rs`), the hook catalogue and its neutral answers,
//! and that the neutral spawner and bell steps draw nothing and change nothing.

use crate::hooks::recording::{Answer, RecordingHooks};
use crate::hooks::{
    BellResonate, BellRing, CareerChangeReason, Decision, GameHooks, HookId, NoHooks, Observed,
    PlayerRef, RaidStopReason, RaidTrigger, Scope, VillagerAcquireTrade, VillagerCareerChange,
    VillagerReplenishTrade,
};
use crate::loot::random::RandomSource;
use crate::util::java_random::JavaRandom;
use crate::world::BlockWorld;
use crate::world::Direction;
use crate::world::memory::MemoryWorld;
use plank_types::BlockPos;

use super::bell::{BellResonance, tick as bell_tick};
use super::cat_spawn::cat_spawner_tick;
use super::omen::{MAX_RAID_OMEN_LEVEL, NoOmenHooks, OmenHooks, RaidOmen};
use super::poi::{NoPoiOccupancy, PoiKind, PoiOccupancyHooks};
use super::raid_raider::{NoRaiderHooks, RaidMembership, RaiderHooks};
use super::raid_rewards::{HeroAward, NoRaidRewards, RaidRewardHooks};
use super::siege::{Siege, siege_tick};
use super::trader_spawn::{
    DEFAULT_SPAWN_CHANCE, DEFAULT_SPAWN_DELAY, TYPE as WANDERING_TRADER_TYPE, WanderingTraderData,
    wandering_trader_tick,
};

const SCOPE: Scope = Scope::level("minecraft:overworld");

fn player() -> PlayerRef {
    PlayerRef {
        entity_id: 1,
        uuid: 2,
    }
}

fn bell_pos() -> BlockPos {
    BlockPos::new(0, 64, 0)
}

// --- POI ------------------------------------------------------------------------------------

#[test]
fn m11e_seam_poi_registry_matches_the_data_registry() {
    let registry =
        plank_data::registry::static_registry("minecraft:point_of_interest_type").unwrap();
    // Every kind is a registry entry, and every entry a kind (the ids are the registry's
    // order, which the enum does not have to repeat).
    for kind in PoiKind::ALL {
        let id = registry
            .id_of(kind.name())
            .unwrap_or_else(|| panic!("{} is not in the registry", kind.name()));
        assert_eq!(registry.entry(id), Some(kind.name()));
        assert_eq!(
            PoiKind::from_name(kind.name()),
            Some(kind),
            "{}",
            kind.name()
        );
    }
    for id in 0..u32::try_from(registry.len()).unwrap() {
        let name = registry.entry(id).unwrap();
        assert!(PoiKind::from_name(name).is_some(), "{name} is not a kind");
    }
    // 26.3's ids are the enum's order (the old assertion, kept for 26.3).
    let registry_26_3 = plank_data::registry::static_registry_for(
        plank_data::GameVersion::V26_3,
        "minecraft:point_of_interest_type",
    )
    .unwrap();
    for (index, kind) in PoiKind::ALL.into_iter().enumerate() {
        assert_eq!(
            registry_26_3.entry(u32::try_from(index).unwrap()),
            Some(kind.name()),
            "26.3 id {index}"
        );
    }
    assert_eq!(PoiKind::from_name("minecraft:not_a_poi"), None);
    assert_eq!(PoiKind::from_name("home"), Some(PoiKind::Home));
}

#[test]
fn m11e_seam_poi_capacities_and_ranges() {
    for kind in PoiKind::ALL {
        let tickets = if kind == PoiKind::Meeting {
            32
        } else {
            i32::from(kind.is_job_site() || kind == PoiKind::Home)
        };
        assert_eq!(kind.max_tickets(), tickets, "{}", kind.name());
        let range = if kind == PoiKind::Meeting { 6 } else { 1 };
        assert_eq!(kind.valid_range(), range, "{}", kind.name());
    }
}

#[test]
fn m11e_seam_poi_village_membership() {
    // `#minecraft:village`: the thirteen job sites, home and meeting.
    let village: Vec<_> = PoiKind::ALL
        .into_iter()
        .filter(|kind| kind.is_village())
        .collect();
    assert_eq!(village.len(), 15);
    assert!(village.contains(&PoiKind::Home));
    assert!(village.contains(&PoiKind::Meeting));
    assert!(!village.contains(&PoiKind::Beehive));
    assert!(!village.contains(&PoiKind::NetherPortal));
    assert_eq!(PoiKind::ALL.iter().filter(|k| k.is_job_site()).count(), 13);
}

#[test]
fn m11e_seam_poi_occupancy_hooks_are_neutral() {
    let mut hooks = NoPoiOccupancy;
    for kind in PoiKind::ALL {
        assert!(hooks.can_acquire(kind, bell_pos(), 1), "{}", kind.name());
        hooks.acquired(kind, bell_pos(), 1);
        hooks.released(kind, bell_pos(), 1);
    }
}

// --- omen -----------------------------------------------------------------------------------

#[test]
fn m11e_seam_omen_level_is_capped() {
    assert_eq!(MAX_RAID_OMEN_LEVEL, 5);
    assert_eq!(RaidOmen::new(0, 10).level, 0);
    assert_eq!(RaidOmen::new(4, 10).level, 4);
    assert_eq!(RaidOmen::new(9, 10).level, 5, "the level is capped at five");
    assert_eq!(RaidOmen::new(5, 10).hero_amplifier(), 4);
    assert!(!RaidOmen::new(1, 1).is_expired());
    assert!(RaidOmen::new(1, 0).is_expired());
    let mut omen = RaidOmen::new(1, 2);
    assert!(omen.tick());
    assert!(!omen.tick(), "it expires on the second tick");
    assert!(omen.is_expired());
}

#[test]
fn m11e_seam_omen_hooks_are_neutral() {
    let mut hooks = NoOmenHooks;
    hooks.bad_omen_consumed(1, Some(2));
    hooks.raid_omen_expired(1, None);
    hooks.omen_level_changed(1, 3);
}

// --- raider membership and rewards ----------------------------------------------------------

#[test]
fn m11e_seam_raider_membership() {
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
fn m11e_seam_raider_hooks_are_neutral() {
    let mut hooks = NoRaiderHooks;
    assert!(hooks.can_join(1, 2));
    hooks.joined(1, 2);
    hooks.left(1, 2);
}

#[test]
fn m11e_seam_raid_reward_hooks_are_neutral() {
    let mut hooks = NoRaidRewards;
    let award = HeroAward {
        player: player(),
        omen_level: 2,
    };
    assert!(hooks.can_reward(1, award.player));
    hooks.rewarded(1, award);
}

// --- spawners -------------------------------------------------------------------------------

/// Pins that `tick` left the level's and the entity random untouched: both are compared to a
/// fresh random of the same seed.
fn assert_randoms_untouched(world: &mut MemoryWorld, entity_seed: i64, level_seed: i64) {
    let context = world.context();
    assert_eq!(
        context.random.next_long(),
        crate::loot::random::LegacyRandom::new(level_seed).next_long()
    );
    assert_eq!(
        context.entity_random.next_long(),
        JavaRandom::new(entity_seed).next_long()
    );
}

#[test]
fn m11e_seam_cat_spawner_without_a_player_draws_nothing() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 2, 3);
    let mut next_tick = 0;
    assert_eq!(cat_spawner_tick(&mut world, &mut next_tick), 0);
    assert_eq!(next_tick, super::cat_spawn::TICK_DELAY, "the timer reset");
    // No player: getRandomPlayer draws nothing.
    assert_randoms_untouched(&mut world, 1, 2);
}

#[test]
fn m11e_seam_siege_draws_nothing() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 2, 3);
    let mut siege = Siege::default();
    assert_eq!(siege_tick(&mut world, true, &mut siege), 0);
    assert_eq!(siege, Siege::default(), "the state is not touched");
    assert_randoms_untouched(&mut world, 1, 2);
}

#[test]
fn m11e_seam_wandering_trader_data() {
    assert_eq!(WANDERING_TRADER_TYPE, "minecraft:wandering_trader");
    let data = WanderingTraderData::new();
    assert_eq!(data.spawn_delay, DEFAULT_SPAWN_DELAY);
    assert_eq!(data.spawn_chance, DEFAULT_SPAWN_CHANCE);
    // Unknown keys survive, known ones are read and defaulted.
    let stored = plank_nbt::Compound::new()
        .with("spawn_delay", 1200i32)
        .with("PaperFuture", "kept");
    let read = WanderingTraderData::from_nbt(&stored);
    assert_eq!(read.spawn_delay, 1200);
    assert_eq!(read.spawn_chance, DEFAULT_SPAWN_CHANCE);
    let saved = read.to_nbt();
    assert_eq!(saved.string("PaperFuture"), Some("kept"));
    assert_eq!(WanderingTraderData::from_nbt(&saved), read);
}

#[test]
fn m11e_seam_wandering_trader_tick_draws_nothing() {
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 2, 3);
    let mut data = WanderingTraderData::new();
    assert_eq!(wandering_trader_tick(&mut world, &[], &mut data), 0);
    assert_eq!(data, WanderingTraderData::new());
    assert_randoms_untouched(&mut world, 1, 2);
}

// --- bell -----------------------------------------------------------------------------------

#[test]
fn m11e_seam_bell_tick_advances_the_shake() {
    let mut world = MemoryWorld::new();
    let mut bell = BellResonance {
        ticks: 7,
        shaking: true,
        ..BellResonance::default()
    };
    assert!(!bell_tick(&mut world, bell_pos(), &mut bell));
    assert_eq!(bell.ticks, 8);
}

// --- merchant -------------------------------------------------------------------------------

#[test]
fn m11e_seam_merchant_menu_type() {
    use crate::menu::{chest, merchant};
    assert_eq!(
        merchant::menu_type_id(),
        chest::menu_type_id("minecraft:merchant")
    );
    assert!(merchant::menu_type_id().is_some());
    assert_eq!(merchant::PLAYER_START, 3);
    assert_eq!(merchant::SLOT_COUNT, 39);
}

// --- hooks ----------------------------------------------------------------------------------

#[test]
fn m11e_seam_hook_names() {
    for (hook, name) in [
        (HookId::VillagerAcquireTrade, "villager.acquire_trade"),
        (HookId::VillagerReplenishTrade, "villager.replenish_trade"),
        (HookId::VillagerCareerChange, "villager.career_change"),
        (HookId::RaidTrigger, "raid.trigger"),
        (HookId::RaidSpawnWave, "raid.spawn_wave"),
        (HookId::RaidFinish, "raid.finish"),
        (HookId::RaidStop, "raid.stop"),
        (HookId::BellRing, "bell.ring"),
        (HookId::BellResonate, "bell.resonate"),
    ] {
        assert_eq!(hook.as_str(), name);
    }
}

#[test]
fn m11e_seam_hooks_are_neutral_without_plugins() {
    let ring = BellRing {
        pos: bell_pos(),
        direction: Direction::North,
        entity: None,
    };
    let resonate = BellResonate {
        pos: bell_pos(),
        entities: vec![1, 2],
    };
    assert_eq!(
        NoHooks.villager_acquire_trade(
            SCOPE,
            &VillagerAcquireTrade {
                villager: 1,
                profession: 2,
                level: 3,
                trade: 0,
            }
        ),
        Decision::Allow
    );
    assert_eq!(
        NoHooks.villager_replenish_trade(
            SCOPE,
            &VillagerReplenishTrade {
                villager: 1,
                offer: 0,
                uses: 2,
            }
        ),
        Decision::Allow
    );
    assert_eq!(
        NoHooks.villager_career_change(
            SCOPE,
            &VillagerCareerChange {
                villager: 1,
                profession: 2,
                reason: CareerChangeReason::Employed,
            }
        ),
        Decision::Allow
    );
    assert_eq!(
        NoHooks.raid_trigger(
            SCOPE,
            &RaidTrigger {
                raid: 1,
                player: player(),
                center: bell_pos(),
                omen_level: 2,
            }
        ),
        Decision::Allow
    );
    assert_eq!(NoHooks.bell_ring(SCOPE, &ring), Decision::Allow);
    assert_eq!(NoHooks.bell_resonate(SCOPE, &resonate), Decision::Allow);
}

#[test]
fn m11e_seam_recording_hooks_record_village_events() {
    let hooks = RecordingHooks::new();
    let ring = BellRing {
        pos: bell_pos(),
        direction: Direction::South,
        entity: Some(4),
    };
    let resonate = BellResonate {
        pos: bell_pos(),
        entities: vec![1, 2],
    };
    assert_eq!(hooks.bell_ring(SCOPE, &ring), Decision::Allow);
    assert_eq!(hooks.calls_of(HookId::BellRing).len(), 1);
    hooks.answer(HookId::BellRing, Answer::Cancel);
    assert_eq!(hooks.bell_ring(SCOPE, &ring), Decision::Cancel);
    hooks.answer(HookId::BellResonate, Answer::Entities(vec![7]));
    assert_eq!(
        hooks.bell_resonate(SCOPE, &resonate),
        Decision::Modify(vec![7])
    );
    assert_eq!(hooks.calls_of(HookId::BellResonate).len(), 1);
}

#[test]
fn m11e_seam_observed_raid_events() {
    let hooks = RecordingHooks::new();
    let dynamic: &dyn GameHooks = &hooks;
    dynamic.tell(SCOPE, || Observed::RaidWaveSpawned {
        raid: 1,
        wave: 0,
        leader: Some(4),
        raiders: vec![4, 5],
    });
    dynamic.tell(SCOPE, || Observed::RaidFinished {
        raid: 1,
        winners: vec![player()],
    });
    dynamic.tell(SCOPE, || Observed::RaidStopped {
        raid: 1,
        reason: RaidStopReason::Finished,
    });
    let observed = hooks.observed();
    assert_eq!(observed.len(), 3);
    assert_eq!(
        observed[0],
        Observed::RaidWaveSpawned {
            raid: 1,
            wave: 0,
            leader: Some(4),
            raiders: vec![4, 5],
        }
    );
    assert_eq!(
        observed[1],
        Observed::RaidFinished {
            raid: 1,
            winners: vec![player()],
        }
    );
    assert_eq!(
        observed[2],
        Observed::RaidStopped {
            raid: 1,
            reason: RaidStopReason::Finished,
        }
    );
}
