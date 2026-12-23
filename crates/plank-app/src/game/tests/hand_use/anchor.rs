//! `RespawnAnchorBlock.useItemOn` passes a main-hand click on to the off hand's glowstone.

use plank_game::blocks::families::state;
use plank_game::world::BlockWorld;
use plank_protocol::packets::play::{self, InteractionHand, UseItemOn};
use plank_protocol::types::BlockHitResult;
use plank_types::{BlockPos, GameMode};

use super::{FLOOR, Scene, block, in_both_versions, stack};

const ANCHOR: BlockPos = BlockPos::new(0, FLOOR + 1, 2);

#[test]
fn glowstone_in_the_off_hand_charges_the_anchor() {
    in_both_versions(|version| {
        for held in ["minecraft:stick", "minecraft:air"] {
            let mut scene = Scene::new("minecraft:stick", 1, GameMode::Survival);
            if held == "minecraft:air" {
                scene.hold_stack(0, plank_items::ItemStack::EMPTY);
            }
            scene.hold_stack(40, stack("minecraft:glowstone", 2));
            let charged = state::with(block("minecraft:respawn_anchor"), "charges", "1");
            scene.state.level_blocks().set_block_default(
                ANCHOR,
                charged,
                plank_game::world::flags::UpdateFlags::ALL,
            );
            // The client clicks with the main hand, and with the off hand when that passed.
            for hand in [InteractionHand::MainHand, InteractionHand::OffHand] {
                let sequence = scene.next_sequence();
                scene.send(play::Serverbound::UseItemOn(UseItemOn {
                    hand,
                    hit: BlockHitResult {
                        pos: ANCHOR,
                        face: 1,
                        cursor: [0.5, 1.0, 0.5],
                        inside: false,
                        world_border_hit: false,
                    },
                    sequence,
                }));
            }
            let found = scene.state.level_blocks().state(ANCHOR);
            assert_eq!(state::get(found, "charges"), Some("2"), "{version} {held}");
        }
    });
}
