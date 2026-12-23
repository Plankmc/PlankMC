//! Placing, using and digging reach as far as `block_interaction_range` says.

use plank_game::world::BlockWorld;
use plank_protocol::packets::play::{self, PlayerAction, PlayerActionKind};
use plank_types::{BlockPos, GameMode};

use super::{FLOOR, Scene, block, in_both_versions};

/// Some seven blocks from the user's eyes.
const FAR: BlockPos = BlockPos::new(0, FLOOR, 7);
const ON_FAR: BlockPos = BlockPos::new(0, FLOOR + 1, 7);

fn ranged(item: &str, mode: GameMode, range: f64) -> Scene {
    let mut scene = Scene::new(item, 1, mode);
    scene
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .attributes
        .set_base("minecraft:block_interaction_range", range);
    scene.ticks(2);
    scene
}

#[test]
fn a_longer_range_places_digs_and_uses_further() {
    in_both_versions(|version| {
        let mut scene = ranged("minecraft:stone", GameMode::Survival, 8.0);
        scene.use_item_on(FAR, 1, [0.5, 1.0, 0.5]);
        assert_eq!(scene.count(), 0, "{version}: place");

        let mut scene = ranged("minecraft:stone", GameMode::Creative, 8.0);
        let sequence = scene.next_sequence();
        scene.send(play::Serverbound::PlayerAction(PlayerAction {
            action: PlayerActionKind::StartDestroyBlock,
            pos: FAR,
            face: 1,
            sequence,
        }));
        assert_eq!(
            scene.state.level_blocks().state(FAR),
            block("minecraft:air"),
            "{version}: dig"
        );

        // A boat seven blocks away: the floor under a flat enough look.
        let mut scene = ranged("minecraft:oak_boat", GameMode::Survival, 8.0);
        scene.use_item(0.0, 13.5);
        assert_eq!(
            scene.entities("minecraft:oak_boat").len(),
            1,
            "{version}: use"
        );
    });
}

#[test]
fn a_shorter_range_refuses_what_the_default_allows() {
    in_both_versions(|version| {
        let mut scene = ranged("minecraft:stone", GameMode::Survival, 1.0);
        scene.use_item_on(BlockPos::new(0, FLOOR, 3), 1, [0.5, 1.0, 0.5]);
        assert_eq!(scene.count(), 1, "{version}");
        assert_eq!(
            scene.state.level_blocks().state(ON_FAR),
            block("minecraft:air"),
            "{version}"
        );
    });
}
