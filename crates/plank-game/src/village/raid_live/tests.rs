//! The live raid tick over a [`MemoryWorld`]: a wave spawns into the entity store, the boss bar
//! and the horn come out, a death leaves the raid and a won raid rewards its heroes.

use plank_types::Vec3;

use super::*;
use crate::entity::EntityRef;
use crate::entity::mob::living::{hurt_stored, with_living};
use crate::entity::mob::species::RaiderData;
use crate::entity::mob::{MobCtx, death, kinds};
use crate::entity::players::NoPlayers;
use crate::hooks::HookId;
use crate::hooks::recording::{Answer, RecordingHooks};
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
        assert_eq!(runtime.membership().wave_of(entity.base.uuid), Some(1));
        let EntityKind::Mob(mob) = &entity.kind else {
            panic!("a mob");
        };
        let raider = mob.species.raider().expect("a raider");
        assert!(raider.can_join_raid);
        assert_eq!(raider.wave, 1);
        assert_eq!(
            raider.patrolling, raider.patrol_leader,
            "`setPatrolLeader` sets patrolling too"
        );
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

// ---------------------------------------------------------------------------------------------
// `Raider.aiStep`: joining a raid that runs
// ---------------------------------------------------------------------------------------------

/// The level after its first wave, its events drained.
fn level_with_a_wave() -> MemoryWorld {
    let mut world = level();
    let _ = tick_until(&mut world, |world| !raider_ids(world).is_empty());
    let _ = world.context().events.drain().count();
    world
}

/// A raider of `kind` beside the village that may join, as a spawn egg leaves it.
fn lone_raider(world: &mut MemoryWorld, kind: &str) -> i32 {
    let id = world.add_mob(kind, Vec3::new(10.5, 64.0, 10.5));
    raider_mut(world, id).can_join_raid = true;
    id
}

fn raider_mut(world: &mut MemoryWorld, id: i32) -> &mut RaiderData {
    let entity = world.context().entities.get_mut(id).expect("raider");
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a mob");
    };
    mob.species.raider_mut().expect("a raider")
}

fn mob_of(world: &mut MemoryWorld, id: i32) -> &mut crate::entity::mob::Mob {
    let entity = world.context().entities.get_mut(id).expect("raider");
    let EntityKind::Mob(mob) = &mut entity.kind else {
        panic!("a mob");
    };
    mob
}

fn ai_step(world: &mut MemoryWorld, id: i32) {
    let mut players = NoPlayers;
    kinds::pre_ai_step(&mut MobCtx {
        world,
        players: &mut players,
        id,
    });
}

fn raid_data(world: &MemoryWorld) -> RaidData {
    world.raids().expect("store").get(1).expect("raid").clone()
}

fn member_of(world: &MemoryWorld, id: i32) -> Option<(i32, i32)> {
    let uuid = world.context_ref().entities.get(id)?.base.uuid;
    world.context_ref().raids.raider_raid(uuid)
}

fn bar_progress(world: &mut MemoryWorld) -> Vec<f32> {
    world
        .context()
        .events
        .drain()
        .filter_map(|event| match event {
            WorldEvent::RaidBarProgress { progress, .. } => Some(progress),
            _ => None,
        })
        .collect()
}

#[test]
fn every_raider_kind_joins_the_nearby_raid_on_a_twentieth_tick() {
    for kind in [
        "minecraft:pillager",
        "minecraft:vindicator",
        "minecraft:evoker",
        "minecraft:illusioner",
        "minecraft:ravager",
        "minecraft:witch",
    ] {
        let mut world = level_with_a_wave();
        let id = lone_raider(&mut world, kind);
        let before = raid_data(&world).total_health;
        world.set_game_time(39);
        ai_step(&mut world, id);
        assert_eq!(member_of(&world, id), None, "{kind}: not a 20th tick");
        assert_eq!(mob_of(&mut world, id).mob.body.no_action_time, 2, "{kind}");
        world.set_game_time(40);
        ai_step(&mut world, id);
        assert_eq!(member_of(&world, id), Some((1, 1)), "{kind}");
        let raider = *raider_mut(&mut world, id);
        assert_eq!((raider.raid, raider.wave), (Some(1), 1), "{kind}");
        assert!(!raider.patrol_leader, "{kind}: a join elects no leader");
        let health = mob_of(&mut world, id).living.health;
        let after = raid_data(&world).total_health;
        assert!((after - before - health).abs() < 1e-3, "{kind}: the health");
        assert_eq!(mob_of(&mut world, id).mob.body.no_action_time, 4, "{kind}");
    }
}

#[test]
fn a_raider_that_may_not_join_stays_out() {
    let mut world = level_with_a_wave();
    let id = lone_raider(&mut world, "minecraft:vindicator");
    raider_mut(&mut world, id).can_join_raid = false;
    world.set_game_time(40);
    ai_step(&mut world, id);
    assert_eq!(member_of(&world, id), None);
    raider_mut(&mut world, id).can_join_raid = true;
    mob_of(&mut world, id).mob.body.no_action_time = 2401;
    ai_step(&mut world, id);
    assert_eq!(member_of(&world, id), None, "stuck for too long");
}

#[test]
fn a_raider_in_a_raid_that_targets_a_player_does_not_grow_idle() {
    let mut world = level_with_a_wave();
    let id = lone_raider(&mut world, "minecraft:vindicator");
    world.set_game_time(40);
    ai_step(&mut world, id);
    world.set_game_time(41);
    mob_of(&mut world, id).mob.body.no_action_time = 500;
    ai_step(&mut world, id);
    assert_eq!(mob_of(&mut world, id).mob.body.no_action_time, 502);
    mob_of(&mut world, id).mob.target = Some(EntityRef::Player(PLAYER));
    ai_step(&mut world, id);
    assert_eq!(mob_of(&mut world, id).mob.body.no_action_time, 2);
}

#[test]
fn the_bar_follows_a_raiders_join_hurt_and_death() {
    let mut world = level_with_a_wave();
    let id = lone_raider(&mut world, "minecraft:vindicator");
    let wave = raider_ids(&world)[0];
    mob_of(&mut world, wave).living.health = 1.0;
    world.set_game_time(40);
    ai_step(&mut world, id);
    let joined = bar_progress(&mut world);
    assert_eq!(joined.len(), 1, "{joined:?}");
    assert!(joined[0] > 0.0 && joined[0] < 1.0, "{joined:?}");
    // `hurtServer` reads the health before this hit: the last one shows on the next.
    mob_of(&mut world, id).living.health = 3.0;
    let _ = hurt_stored(&mut world, id, &generic(), 1.0);
    let hurt = bar_progress(&mut world);
    assert!(hurt.len() == 1 && hurt[0] < joined[0], "{hurt:?}");
    mob_of(&mut world, id).living.health = 0.0;
    death::die(&mut world, id, &generic());
    let died = bar_progress(&mut world);
    assert!(died.len() == 1 && died[0] < hurt[0], "{died:?}");
    assert_eq!(raider_mut(&mut world, id).raid, None);
    assert_eq!(member_of(&world, id), None);
}

fn generic() -> DamageSource {
    DamageSource::of("minecraft:generic")
}

/// A vindicator that joined the raid of [`level_with_a_wave`].
fn joined_raider(world: &mut MemoryWorld) -> i32 {
    let id = lone_raider(world, "minecraft:vindicator");
    world.set_game_time(40);
    ai_step(world, id);
    let _ = bar_progress(world);
    id
}

#[test]
fn damage_from_the_surroundings_moves_the_bar_too() {
    let mut world = level_with_a_wave();
    let id = joined_raider(&mut world);
    // Fire, fall and the other surroundings go straight into the living pipeline.
    for (health, kind) in [(20.0, "minecraft:on_fire"), (10.0, "minecraft:fall")] {
        mob_of(&mut world, id).living.health = health;
        mob_of(&mut world, id).living.invulnerable_time = 0;
        let _ = with_living(&mut world, id, |state, ctx| {
            crate::living::damage::hurt(state, ctx, &DamageSource::of(kind), 1.0)
        });
        assert_eq!(bar_progress(&mut world).len(), 1, "{kind}");
    }
}

#[test]
fn a_removed_raider_takes_its_health_out_of_the_total_at_the_cleanup() {
    let mut world = level_with_a_wave();
    let id = joined_raider(&mut world);
    let total = raid_data(&world).total_health;
    let health = mob_of(&mut world, id).living.health;
    let uuid = world
        .context_ref()
        .entities
        .get(id)
        .expect("raider")
        .base
        .uuid;
    crate::entity::mob::remove_mob(&mut world, id, crate::entity::RemovalReason::Discarded);
    // Until the cleanup the raid still counts it, in the bar too.
    update_bossbar(&mut world, 1);
    assert!(bar_progress(&mut world).is_empty(), "nothing changed yet");
    let _ = tick_until(&mut world, |world| {
        !world
            .context_ref()
            .raids
            .get(1)
            .is_some_and(|runtime| runtime.membership().contains(uuid))
    });
    let after = raid_data(&world).total_health;
    assert!(
        (total - after - health).abs() < 1e-3,
        "{total} {after} {health}"
    );
    assert_eq!(world.context_ref().entities.departed_raider(uuid), None);
}

#[test]
fn a_patrol_leader_that_leaves_takes_the_waves_leader_with_it() {
    let mut world = level_with_a_wave();
    let id = joined_raider(&mut world);
    let leader = |world: &MemoryWorld| {
        world
            .context_ref()
            .raids
            .get(1)
            .and_then(|runtime| runtime.membership().leader_of_wave(1))
    };
    assert!(leader(&world).is_some(), "the wave has its leader");
    raider_mut(&mut world, id).patrol_leader = true;
    death::die(&mut world, id, &generic());
    assert_eq!(
        leader(&world),
        None,
        "another one than the listed leader died"
    );
}

#[test]
fn a_cancelled_death_has_already_left_the_raid() {
    let mut world = level_with_a_wave();
    let id = joined_raider(&mut world);
    let hooks = std::sync::Arc::new(RecordingHooks::new());
    hooks.answer(HookId::EntityDeath, Answer::Cancel);
    world.context().hooks = hooks;
    mob_of(&mut world, id).living.health = 0.0;
    death::die(&mut world, id, &generic());
    assert_eq!(member_of(&world, id), None);
    assert_eq!(raider_mut(&mut world, id).raid, None);
}
