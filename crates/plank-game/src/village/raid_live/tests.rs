//! The live raid tick over a [`MemoryWorld`]: a wave spawns into the entity store, the boss bar
//! and the horn come out, a death leaves the raid and a won raid rewards its heroes.

use plank_types::Vec3;

use super::*;
use crate::entity::EntityRef;
use crate::entity::mob::death;
use crate::living::damage::DamageSource;
use crate::village::poi::PoiKind;
use crate::village::raid::{RaidData, RaidStatus};
use crate::village::raid_store::RaidsStore;
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

const PLAYER: i32 = 1;

fn stone() -> u16 {
    plank_data::blocks::default_state("minecraft:stone").expect("stone")
}

/// A flat stone floor under a village with one raid at the origin whose pre-raid cooldown is
/// about to end, one player and seeded randoms.
fn level() -> MemoryWorld {
    let mut world = MemoryWorld::new();
    for x in -40..=40 {
        for z in -40..=40 {
            world.put(BlockPos::new(x, 63, z), stone());
        }
    }
    let bell = BlockPos::new(2, 64, 2);
    world.poi_mut().add(bell, PoiKind::Meeting);
    assert!(
        world
            .poi_mut()
            .take(|kind| kind == PoiKind::Meeting, |_, _| true, bell, 2, 0)
            .is_some()
    );
    world.add_player(PlayerFacts::standing(PLAYER, Vec3::new(0.5, 64.0, 0.5)));
    world.seed_randoms(5, 6, 7);
    world.context().environment.difficulty = 2;
    world.context().rules.mob_drops = false;
    let mut store = RaidsStore::new();
    let mut raid = RaidData::create(1, BlockPos::new(0, 64, 0), 2);
    raid.cooldown_ticks = 1;
    raid.group_count = 1;
    store.put(raid);
    world.set_raids(store);
    world
}

fn raider_ids(world: &MemoryWorld) -> Vec<i32> {
    world
        .context_ref()
        .entities
        .iter()
        .filter(
            |entity| matches!(&entity.kind, EntityKind::Mob(mob) if mob.species.raider().is_some()),
        )
        .map(|entity| entity.base.id)
        .collect()
}

/// Ticks until `done` or 200 ticks, collecting the outputs.
fn tick_until(world: &mut MemoryWorld, done: impl Fn(&MemoryWorld) -> bool) -> Vec<RaidOutput> {
    let mut all = Vec::new();
    for _ in 0..200 {
        all.extend(tick_level_raids(world));
        if done(world) {
            break;
        }
    }
    all
}

#[test]
fn the_first_wave_spawns_raiders_that_join_the_raid() {
    let mut world = level();
    let outputs = tick_until(&mut world, |world| {
        world
            .raids()
            .is_some_and(|raids| raids.get(1).is_some_and(|raid| raid.groups_spawned == 1))
    });
    let raid = world
        .raids()
        .expect("the store")
        .get(1)
        .expect("raid")
        .clone();
    assert_eq!(raid.groups_spawned, 1);
    assert!(raid.started);
    assert!(raid.total_health > 0.0);
    let spawned = raider_ids(&world);
    assert!(!spawned.is_empty());
    let runtime = world.context_ref().raids.get(1).expect("runtime");
    assert_eq!(runtime.membership().len(), spawned.len());
    for id in &spawned {
        let entity = world.context_ref().entities.get(*id).expect("raider");
        assert!(runtime.membership().contains(entity.base.uuid));
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("a mob");
        };
        let raider = mob.species.raider().expect("a raider");
        assert!(raider.can_join_raid);
        assert_eq!(raider.wave, 1);
    }
    // One of them leads its wave with the ominous banner.
    let leaders = spawned
        .iter()
        .filter(|id| {
            let entity = world.context_ref().entities.get(**id).expect("raider");
            matches!(&entity.kind, EntityKind::Mob(mob) if mob.species.raider().is_some_and(|r| r.patrol_leader))
        })
        .count();
    assert_eq!(leaders, 1);
    // The horn plays once.
    assert_eq!(
        outputs
            .iter()
            .filter(|output| matches!(output, RaidOutput::Horn { .. }))
            .count(),
        1
    );
    assert!(world.raids_dirty());
}

#[test]
fn the_bar_reaches_a_player_inside_the_raid() {
    let mut world = level();
    let outputs = tick_until(&mut world, |world| {
        world
            .context_ref()
            .raids
            .get(1)
            .is_some_and(|runtime| runtime.boss_bar().players().len() == 1)
    });
    let bar = world
        .context_ref()
        .raids
        .get(1)
        .expect("runtime")
        .boss_bar()
        .id();
    assert!(outputs.iter().any(|output| matches!(
        output,
        RaidOutput::BarAdd { player, bar: id, .. } if *player == u128::from(PLAYER.cast_unsigned()) && *id == bar
    )));
}

#[test]
fn killing_the_wave_wins_the_raid_and_rewards_the_killing_player() {
    let mut world = level();
    let mut outputs = tick_until(&mut world, |world| !raider_ids(world).is_empty());
    let raiders = raider_ids(&world);
    assert!(!raiders.is_empty());
    let uuid = u128::from(PLAYER.cast_unsigned());
    for id in raiders {
        let source = DamageSource {
            kind: "minecraft:player_attack".to_owned(),
            direct: Some(EntityRef::Player(PLAYER)),
            causing: Some(EntityRef::Player(PLAYER)),
            position: None,
        };
        if let Some(entity) = world.context().entities.get_mut(id)
            && let EntityKind::Mob(mob) = &mut entity.kind
        {
            mob.living.health = 0.0;
        }
        death::die(&mut world, id, &source);
    }
    assert!(
        world
            .context_ref()
            .raids
            .get(1)
            .expect("runtime")
            .membership()
            .is_empty()
    );
    assert!(
        world
            .raids()
            .expect("store")
            .get(1)
            .expect("raid")
            .is_hero(uuid)
    );
    outputs.extend(tick_until(&mut world, |world| {
        world.raids().is_none_or(|raids| {
            raids
                .get(1)
                .is_none_or(|raid| raid.status != RaidStatus::Ongoing)
        })
    }));
    assert!(outputs.iter().any(|output| matches!(
        output,
        RaidOutput::Hero { player, .. } if player.uuid == uuid
    )));
    let status = world.raids().expect("store").get(1).map(|raid| raid.status);
    assert_eq!(status, Some(RaidStatus::Victory));
}

#[test]
fn a_removed_raider_is_dropped_from_the_membership() {
    let mut world = level();
    let _ = tick_until(&mut world, |world| !raider_ids(world).is_empty());
    let raiders = raider_ids(&world);
    let victim = raiders[0];
    let uuid = world
        .context_ref()
        .entities
        .get(victim)
        .expect("raider")
        .base
        .uuid;
    crate::entity::mob::remove_mob(&mut world, victim, crate::entity::RemovalReason::Discarded);
    // The cleanup runs every 20 ticks.
    let _ = tick_until(&mut world, |world| {
        !world
            .context_ref()
            .raids
            .get(1)
            .is_some_and(|runtime| runtime.membership().contains(uuid))
    });
    assert!(
        !world
            .context_ref()
            .raids
            .get(1)
            .expect("runtime")
            .membership()
            .contains(uuid)
    );
    assert_eq!(
        world
            .context_ref()
            .raids
            .get(1)
            .expect("runtime")
            .membership()
            .len(),
        raiders.len() - 1
    );
}

#[test]
fn a_level_without_a_store_ticks_nothing() {
    let mut world = MemoryWorld::new();
    assert!(tick_level_raids(&mut world).is_empty());
}

#[test]
fn the_raids_rule_off_stops_the_raid() {
    let mut world = level();
    world.context().rules.raids = false;
    let _ = tick_level_raids(&mut world);
    assert!(world.raids().expect("store").get(1).is_none());
}
