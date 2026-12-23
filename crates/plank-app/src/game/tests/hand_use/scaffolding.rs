//! Scaffolding placed where an entity stands (`BlockItem.canPlace` with a placement
//! context, in which scaffolding has no collision shape).

use plank_game::world::BlockWorld;
use plank_types::{BlockPos, GameMode, Vec3};

use super::{FLOOR, Scene, in_both_versions};

#[test]
fn scaffolding_is_placed_into_the_user_and_into_others() {
    in_both_versions(|version| {
        // Under the user's own feet.
        let mut scene = Scene::new("minecraft:scaffolding", 2, GameMode::Survival);
        scene.use_item_on(BlockPos::new(0, FLOOR, 0), 1, [0.5, 1.0, 0.5]);
        let placed = scene
            .state
            .level_blocks()
            .state(BlockPos::new(0, FLOOR + 1, 0));
        let name = plank_data::blocks::block_of_state(placed).map(|block| block.name);
        assert_eq!(name, Some("minecraft:scaffolding"), "{version}: user");
        assert_eq!(scene.count(), 1, "{version}: user");

        // Where another player stands.
        let mut scene = Scene::new("minecraft:scaffolding", 2, GameMode::Survival);
        scene.other_player(Vec3::new(0.5, -59.0, 2.5));
        scene.use_item_on(BlockPos::new(0, FLOOR, 2), 1, [0.5, 1.0, 0.5]);
        assert_eq!(scene.count(), 1, "{version}: other player");

        // A full block is still refused there.
        let mut scene = Scene::new("minecraft:stone", 2, GameMode::Survival);
        scene.use_item_on(BlockPos::new(0, FLOOR, 0), 1, [0.5, 1.0, 0.5]);
        assert_eq!(scene.count(), 2, "{version}: stone");
    });
}
