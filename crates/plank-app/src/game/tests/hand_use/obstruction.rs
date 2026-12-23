//! Placement obstruction uses a player's live box, and no removed body
//! (`Level.isUnobstructed`).

use plank_game::world::BlockWorld;
use plank_types::{BlockPos, GameMode, Vec3};

use super::{FLOOR, Scene, block, in_both_versions};

/// The cell over the floor where the other player stands, and the cell above it.
const FEET_CELL: BlockPos = BlockPos::new(0, FLOOR + 1, 2);
const HEAD_CELL: BlockPos = BlockPos::new(0, FLOOR + 2, 2);

fn with_other() -> Scene {
    let mut scene = Scene::new("minecraft:stone", 2, GameMode::Survival);
    scene.other_player(Vec3::new(0.5, -59.0, 2.5));
    // A pillar beside the other player, whose sides are clicked.
    for y in [FLOOR + 1, FLOOR + 2] {
        scene.set(BlockPos::new(1, y, 2), "minecraft:stone");
    }
    scene
}

/// A click on the pillar's side towards the other player, at the height of `cell`.
fn place(scene: &mut Scene, cell: BlockPos) {
    scene.use_item_on(BlockPos::new(1, cell.y, 2), 4, [0.0, 0.5, 0.5]);
}

#[test]
fn a_small_player_blocks_only_the_cells_its_box_is_in() {
    in_both_versions(|version| {
        let mut scene = with_other();
        scene
            .state
            .players
            .get_mut(&2)
            .unwrap()
            .living_mut()
            .attributes
            .set_base("minecraft:scale", 0.5);
        scene.ticks(2);
        place(&mut scene, HEAD_CELL);
        assert_eq!(
            scene.state.level_blocks().state(HEAD_CELL),
            block("minecraft:stone"),
            "{version}"
        );
    });
}

#[test]
fn a_dead_body_stops_blocking_once_it_is_removed() {
    in_both_versions(|version| {
        let mut scene = with_other();
        place(&mut scene, FEET_CELL);
        assert_eq!(scene.count(), 2, "{version}: alive");
        scene.state.players.get_mut(&2).unwrap().living_mut().health = 0.0;
        scene.ticks(25);
        place(&mut scene, FEET_CELL);
        assert_eq!(scene.count(), 1, "{version}: dead");
    });
}
