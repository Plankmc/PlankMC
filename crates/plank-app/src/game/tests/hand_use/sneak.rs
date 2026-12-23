//! A click with a held block reads the shift key (`isSecondaryUseActive`), not the pose.

use plank_game::world::BlockWorld;
use plank_protocol::packets::play::{self, PlayerInput, ServerboundPlayerAbilities, input_flags};
use plank_types::{BlockPos, GameMode};

use super::{FLOOR, Scene, block, in_both_versions};

const CHEST: BlockPos = BlockPos::new(0, FLOOR + 1, 2);
const ON_CHEST: BlockPos = BlockPos::new(0, FLOOR + 2, 2);

fn scene(mode: GameMode) -> Scene {
    let mut scene = Scene::new("minecraft:stone", 2, mode);
    scene.set(CHEST, "minecraft:chest");
    scene
}

fn shift(scene: &mut Scene) {
    scene.send(play::Serverbound::PlayerInput(PlayerInput {
        flags: input_flags::SHIFT,
    }));
}

#[test]
fn shift_places_against_a_chest_while_flying() {
    in_both_versions(|version| {
        let mut scene = scene(GameMode::Creative);
        scene.send(play::Serverbound::PlayerAbilities(
            ServerboundPlayerAbilities { flags: 2 },
        ));
        shift(&mut scene);
        scene.ticks(2);
        scene.use_item_on(CHEST, 1, [0.5, 1.0, 0.5]);
        assert_eq!(
            scene.state.level_blocks().state(ON_CHEST),
            block("minecraft:stone"),
            "{version}"
        );
    });
}

#[test]
fn a_low_ceiling_without_shift_opens_the_chest() {
    in_both_versions(|version| {
        let mut scene = scene(GameMode::Survival);
        // A top slab over the head leaves room for the crouching pose only.
        let slab =
            plank_game::blocks::families::state::with(block("minecraft:stone_slab"), "type", "top");
        scene.state.level_blocks().set_block_default(
            BlockPos::new(0, FLOOR + 2, 0),
            slab,
            plank_game::world::flags::UpdateFlags::ALL,
        );
        scene.ticks(3);
        scene.use_item_on(CHEST, 1, [0.5, 1.0, 0.5]);
        assert_eq!(
            scene.state.level_blocks().state(ON_CHEST),
            block("minecraft:air"),
            "{version}"
        );
        assert_eq!(scene.count(), 2, "{version}");
    });
}
