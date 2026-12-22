//! A spawn egg used on a block counts the egg's use and posts `entity_place`.

use plank_types::{BlockPos, GameMode};

use super::{FLOOR, SENSOR, Scene, in_both_versions};

#[test]
fn a_spawn_egg_on_a_block_counts_its_use() {
    in_both_versions(|version| {
        let mut scene = Scene::new("minecraft:cow_spawn_egg", 2, GameMode::Survival);
        scene.set(SENSOR, "minecraft:sculk_sensor");
        scene.ticks(60);
        scene.use_item_on(BlockPos::new(0, FLOOR, 2), 1, [0.5, 1.0, 0.5]);
        assert_eq!(scene.entities("minecraft:cow").len(), 1, "{version}");
        assert_eq!(scene.used("minecraft:cow_spawn_egg"), 1, "{version}");
        assert!(scene.sensor_heard(), "{version}");
    });
}
