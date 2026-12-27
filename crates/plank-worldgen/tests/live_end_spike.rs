//! The live feature adapter and the world seed: the features that read it (`end_spike`,
//! geodes) read the level's, and the entities a feature makes reach the world.

#![allow(missing_docs)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, OnceLock};

use plank_data::blocks::default_state;
use plank_game::entity::static_entity::end_crystal;
use plank_game::world::BlockWorld;
use plank_game::world::end_spikes::end_spikes;
use plank_game::world::features::{FeaturePlacer, FeatureRandom};
use plank_game::world::memory::MemoryWorld;
use plank_types::{BlockPos, Vec3};
use plank_worldgen::live::LiveFeatures;

fn live() -> Arc<LiveFeatures> {
    static LIVE: OnceLock<Arc<LiveFeatures>> = OnceLock::new();
    Arc::clone(LIVE.get_or_init(|| Arc::new(LiveFeatures::new().expect("features compile"))))
}

fn world_with_seed(seed: i64) -> MemoryWorld {
    plank_mojang::testing::install_templates().expect("official server jar");
    let mut world = MemoryWorld::new();
    world.context().environment.world_seed = seed;
    world.context().features = live();
    world
}

#[test]
fn an_end_spike_is_the_one_of_the_world_seed_and_brings_its_crystal() {
    let bedrock = default_state("minecraft:bedrock").unwrap();
    for seed in [5, 7_944_646_126_638_629_533] {
        let mut world = world_with_seed(seed);
        let spike = end_spikes(seed)[0];
        let origin = BlockPos::new(spike.center_x, 45, spike.center_z);
        assert!(live().place_configured(
            &mut world,
            "minecraft:end_spike",
            origin,
            FeatureRandom::Level
        ));
        let top = BlockPos::new(spike.center_x, spike.height, spike.center_z);
        assert_eq!(world.state(top), bedrock, "seed {seed}");
        let crystals: Vec<_> = world
            .context_ref()
            .entities
            .iter()
            .filter(|entity| end_crystal::is_end_crystal(entity))
            .map(|entity| {
                assert_ne!(entity.base.uuid, 0);
                (
                    entity.base.pos,
                    entity.base.invulnerable,
                    end_crystal::beam_target(entity),
                    end_crystal::generated_by_dragon_fight(entity),
                )
            })
            .collect();
        let at = Vec3::new(
            f64::from(spike.center_x) + 0.5,
            f64::from(spike.height + 1),
            f64::from(spike.center_z) + 0.5,
        );
        assert_eq!(crystals, [(at, false, None, true)], "seed {seed}");
    }
}

/// The blocks of a geode grown in a stone cube, with the level random at a fixed state.
fn geode(seed: i64) -> Vec<u16> {
    let stone = default_state("minecraft:stone").unwrap();
    let mut world = world_with_seed(seed);
    let origin = BlockPos::new(8, 64, 8);
    let cube = || {
        (-12..=28).flat_map(|x| {
            (44..=84).flat_map(move |y| (-12..=28).map(move |z| BlockPos::new(x, y, z)))
        })
    };
    for pos in cube() {
        world.put(pos, stone);
    }
    world.seed_randoms(42, 42, 42);
    assert!(live().place_configured(
        &mut world,
        "minecraft:amethyst_geode",
        origin,
        FeatureRandom::Level
    ));
    cube().map(|pos| world.state(pos)).collect()
}

#[test]
fn a_geode_is_shaped_by_the_world_seed() {
    let first = geode(1);
    assert!(first == geode(1), "the same seed gives the same geode");
    assert!(first != geode(2), "another seed gives another geode");
}
