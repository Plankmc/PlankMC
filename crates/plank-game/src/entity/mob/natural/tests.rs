use std::cell::RefCell;
use std::sync::Arc;

use plank_data::entities::MobCategory;
use plank_types::{BlockPos, ChunkPos, Vec3};

use super::*;
use crate::entity::EntityKind;
use crate::entity::mob::spawn;
use crate::entity::types::type_id;
use crate::hooks::{GameHooks, PreEntitySpawn, PreSpawnDecision, Scope};
use crate::loot::random::{LegacyRandom, RandomSource};
use crate::world::PlayerFacts;
use crate::world::memory::MemoryWorld;

#[derive(Default)]
struct Nearby {
    owners: Vec<usize>,
    existing: RefCell<Vec<(usize, MobCategory)>>,
    backoff: i32,
}

impl NearbyPlayerAccess for Nearby {
    fn owners(&self, _chunk: ChunkPos) -> &[usize] {
        &self.owners
    }

    fn allowance(&self, _chunk: ChunkPos, _category: MobCategory) -> i32 {
        70
    }

    fn record_existing(&self, owner: usize, category: MobCategory) {
        self.existing.borrow_mut().push((owner, category));
    }

    fn record_spawn(&mut self, _chunk: ChunkPos, _category: MobCategory) {}

    fn record_backoff(&mut self, _chunk: ChunkPos, _category: MobCategory) {
        self.backoff += 1;
    }
}

#[derive(Debug)]
struct PreHooks(PreSpawnDecision);

impl GameHooks for PreHooks {
    fn active(&self) -> bool {
        true
    }

    fn pre_entity_spawn(&self, _scope: Scope, _event: &PreEntitySpawn) -> PreSpawnDecision {
        self.0
    }
}

fn add(world: &mut MemoryWorld, name: &str, x: f64) -> i32 {
    let ty = type_id(&format!("minecraft:{name}")).unwrap();
    let entity = spawn::create(world, ty, Vec3::new(x, 64.0, 0.5));
    crate::entity::add_fresh_entity(world, entity)
}

#[test]
fn m11b_spawn_state_build_counts_the_store_once_and_seeds_every_owner() {
    let mut world = MemoryWorld::new();
    let zombie = add(&mut world, "zombie", 0.5);
    let cow = add(&mut world, "cow", 16.5);
    if let EntityKind::Mob(mob) = &mut world.context().entities.get_mut(cow).unwrap().kind {
        mob.mob.persistence_required = true;
    }
    assert!(world.context_ref().entities.get(zombie).is_some());

    let nearby = Nearby {
        owners: vec![0, 1],
        ..Nearby::default()
    };
    let state = SpawnState::build(
        &mut world,
        &[ChunkPos::new(0, 0), ChunkPos::new(1, 0)],
        &nearby,
    );

    assert_eq!(state.category_counts[0], 1);
    assert_eq!(state.category_counts[1], 0);
    assert_eq!(
        *nearby.existing.borrow(),
        vec![(0, MobCategory::Monster), (1, MobCategory::Monster),]
    );
}

#[test]
fn m11b_spawn_state_build_does_not_seed_caps_for_unowned_chunks() {
    let mut world = MemoryWorld::new();
    add(&mut world, "zombie", 0.5);

    let nearby = Nearby::default();
    let state = SpawnState::build(&mut world, &[ChunkPos::new(0, 0)], &nearby);
    assert_eq!(state.category_counts[0], 1);
    assert!(nearby.existing.borrow().is_empty());
}

fn pack_world(decision: PreSpawnDecision) -> MemoryWorld {
    let mut world = MemoryWorld::new();
    let stone = plank_data::blocks::default_state("minecraft:stone").unwrap();
    for x in -32..=32 {
        for z in -32..=32 {
            world.put(BlockPos::new(x, -1, z), stone);
        }
    }
    world.set_players(vec![PlayerFacts::standing(100, Vec3::new(40.0, 0.0, 8.0))]);
    world.context().environment.difficulty = 2;
    world.context().environment.day_time = 18_000;
    world.context().environment.sky_darken = 11;
    world.context().hooks = Arc::new(PreHooks(decision));
    world
}

fn one(name: &str) -> SpawnEntry {
    SpawnEntry {
        type_id: type_id(&format!("minecraft:{name}")).unwrap(),
        weight: 1,
        min_count: 1,
        max_count: 1,
    }
}

fn replay_three_aborted_packs(random: &mut dyn RandomSource) {
    for _ in 0..3 {
        let _ = random.next_float();
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(6);
        let _ = random.next_int_bounded(1);
    }
}

#[test]
fn m11b_natural_three_pack_abort_preserves_level_random_order_and_backoff() {
    let mut world = pack_world(PreSpawnDecision::Abort);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut actual = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        &[one("zombie")],
        &mut state,
        &mut nearby,
        BlockPos::new(1_000, 0, 1_000),
        &mut actual,
    );

    let mut expected = LegacyRandom::new(0);
    replay_three_aborted_packs(&mut expected);
    assert_eq!(actual.next_long(), expected.next_long());
    assert_eq!(
        outcome,
        SpawnOutcome {
            spawned: 0,
            cancelled: 3,
            attempted: 3,
        }
    );
    assert_eq!(nearby.backoff, 3);
}

#[test]
fn m11b_natural_unsupported_selection_consumes_selection_and_group_draws() {
    let mut world = pack_world(PreSpawnDecision::Allow);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut actual = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        &[one("drowned")],
        &mut state,
        &mut nearby,
        BlockPos::new(1_000, 0, 1_000),
        &mut actual,
    );

    let mut expected = LegacyRandom::new(0);
    replay_three_aborted_packs(&mut expected);
    assert_eq!(actual.next_long(), expected.next_long());
    assert_eq!(outcome.spawned, 0);
    assert_eq!(outcome.attempted, 3);
    assert_eq!(world.context_ref().entities.len(), 0);
}

#[test]
fn m11b_natural_pre_spawn_cancel_continues_each_pack_and_records_backoff() {
    let mut world = pack_world(PreSpawnDecision::Cancel);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut actual = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        &[one("zombie")],
        &mut state,
        &mut nearby,
        BlockPos::new(1_000, 0, 1_000),
        &mut actual,
    );

    let mut expected = LegacyRandom::new(0);
    replay_three_aborted_packs(&mut expected);
    assert_eq!(actual.next_long(), expected.next_long());
    assert_eq!(outcome.cancelled, 3);
    assert_eq!(outcome.attempted, 3);
    assert_eq!(nearby.backoff, 3);
}

#[test]
fn m11b_natural_pre_spawn_allow_constructs_and_counts_supported_mobs() {
    let mut world = pack_world(PreSpawnDecision::Allow);
    let mut state = SpawnState::default();
    let mut nearby = Nearby {
        owners: vec![0],
        ..Nearby::default()
    };
    let mut random = LegacyRandom::new(0);
    let outcome = spawn_packs_for_entries(
        &mut world,
        BlockPos::new(8, 0, 8),
        MobCategory::Monster,
        &[one("zombie")],
        &mut state,
        &mut nearby,
        BlockPos::new(1_000, 0, 1_000),
        &mut random,
    );

    assert!(outcome.spawned > 0, "{outcome:?}");
    assert_eq!(
        usize::try_from(outcome.spawned).unwrap(),
        world.context_ref().entities.len()
    );
    assert_eq!(state.category_counts[0], outcome.spawned);
}

/// M11b FI: a natural salmon pack spawns as schools (each group's first fish leads the rest)
/// and stops at the salmon's cluster size of 5.
#[test]
fn m11b_natural_fish_packs_school_and_stop_at_the_cluster_size() {
    let pool = || {
        let mut world = pack_world(PreSpawnDecision::Allow);
        let sea = world.context_ref().environment.sea_level;
        let water = plank_data::blocks::default_state("minecraft:water").unwrap();
        for x in -32..=32 {
            for z in -32..=32 {
                for y in sea - 6..=sea {
                    world.put(BlockPos::new(x, y, z), water);
                }
            }
        }
        (world, sea)
    };
    let salmon = SpawnEntry {
        type_id: type_id("minecraft:salmon").unwrap(),
        weight: 1,
        min_count: 8,
        max_count: 8,
    };
    let mut spawned_any = false;
    for seed in 0..8 {
        let (mut fresh, sea) = pool();
        let mut state = SpawnState::default();
        let mut nearby = Nearby {
            owners: vec![0],
            ..Nearby::default()
        };
        let mut random = LegacyRandom::new(seed);
        let outcome = spawn_packs_for_entries(
            &mut fresh,
            BlockPos::new(8, sea - 2, 8),
            MobCategory::WaterAmbient,
            std::slice::from_ref(&salmon),
            &mut state,
            &mut nearby,
            BlockPos::new(1_000, 0, 1_000),
            &mut random,
        );
        assert!(outcome.spawned <= 5, "seed {seed}: {outcome:?}");
        spawned_any |= outcome.spawned > 1;
        let schools: Vec<_> = fresh
            .context_ref()
            .entities
            .iter()
            .filter_map(|entity| match &entity.kind {
                EntityKind::Mob(mob) => mob.species.school().map(|s| (entity.base.id, *s)),
                _ => None,
            })
            .collect();
        let leaders: i32 = schools
            .iter()
            .filter(|(_, school)| school.leader.is_none())
            .map(|(_, school)| school.size)
            .sum();
        assert_eq!(
            usize::try_from(leaders).unwrap(),
            schools.len(),
            "seed {seed}"
        );
        for (_, school) in &schools {
            if let Some(leader) = school.leader {
                assert!(schools.iter().any(|(id, _)| *id == leader));
            }
        }
    }
    assert!(spawned_any, "no seed spawned a school");
}
