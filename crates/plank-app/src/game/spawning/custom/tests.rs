//! The custom spawner seam (M11c1 SK; the M11e slots added by SK-W).

use plank_game::loot::random::RandomSource;
use plank_game::world::BlockWorld;
use plank_game::world::memory::MemoryWorld;

use super::{CustomSpawner, CustomSpawners, ORDER};

#[test]
fn m11c1_seam_custom_spawners_tick_in_vanilla_order_and_draw_nothing() {
    plank_mojang::testing::install_registries().expect("official server jar");
    assert_eq!(
        ORDER,
        [
            CustomSpawner::Phantom,
            CustomSpawner::Patrol,
            CustomSpawner::Cat,
            CustomSpawner::Siege,
            CustomSpawner::WanderingTrader,
        ]
    );
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 2, 3);
    let mut spawners = CustomSpawners::default();
    let ticked = spawners.tick(&mut world, &[], false);
    assert_eq!(
        ticked,
        [
            (CustomSpawner::Phantom, 0),
            (CustomSpawner::Patrol, 0),
            (CustomSpawner::Cat, 0),
            (CustomSpawner::Siege, 0),
            (CustomSpawner::WanderingTrader, 0),
        ]
    );
    // Without enemies to spawn neither spawner drew from the level or the entity random.
    let context = world.context();
    assert_eq!(
        context.random.next_long(),
        plank_game::loot::random::LegacyRandom::new(2).next_long()
    );
    assert_eq!(
        context.entity_random.next_long(),
        plank_game::util::java_random::JavaRandom::new(1).next_long()
    );
}

#[test]
fn m11e_seam_custom_spawners_include_the_village_slots() {
    // The overworld's custom spawner list: phantom, patrol, cat, siege, wandering trader.
    let names: Vec<_> = ORDER
        .into_iter()
        .map(|spawner| match spawner {
            CustomSpawner::Phantom => "phantom",
            CustomSpawner::Patrol => "patrol",
            CustomSpawner::Cat => "cat",
            CustomSpawner::Siege => "siege",
            CustomSpawner::WanderingTrader => "wandering_trader",
        })
        .collect();
    assert_eq!(
        names,
        ["phantom", "patrol", "cat", "siege", "wandering_trader"]
    );
}
