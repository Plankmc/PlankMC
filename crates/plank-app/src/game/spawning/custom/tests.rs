//! The custom spawner seam (M11c1 SK).

use plank_game::loot::random::RandomSource;
use plank_game::world::BlockWorld;
use plank_game::world::memory::MemoryWorld;

use super::{CustomSpawner, CustomSpawners, ORDER};

#[test]
fn m11c1_seam_custom_spawners_tick_in_vanilla_order_and_draw_nothing() {
    assert_eq!(ORDER, [CustomSpawner::Phantom, CustomSpawner::Patrol]);
    let mut world = MemoryWorld::new();
    world.seed_randoms(1, 2, 3);
    let mut spawners = CustomSpawners::default();
    let ticked = spawners.tick(&mut world, &[], false);
    assert_eq!(
        ticked,
        [(CustomSpawner::Phantom, 0), (CustomSpawner::Patrol, 0)]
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
