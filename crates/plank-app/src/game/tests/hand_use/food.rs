//! Food that is also a block item, clicked on a block (`BlockItem.useOn`): when nothing is
//! placed, the click starts eating.

use std::sync::Arc;

use plank_game::hooks::HookId;
use plank_game::hooks::recording::{Answer, RecordingHooks};
use plank_game::world::BlockWorld;
use plank_protocol::packets::play::{self, InteractionHand, UseItem, UseItemOn};
use plank_protocol::types::BlockHitResult;
use plank_types::{BlockPos, GameMode};

use super::super::install_hooks;
use super::{FLOOR, Scene, block, in_both_versions, stack};

const TARGET: BlockPos = BlockPos::new(0, FLOOR, 2);
const ABOVE: BlockPos = BlockPos::new(0, FLOOR + 1, 2);
const FOODS: [&str; 4] = [
    "minecraft:carrot",
    "minecraft:potato",
    "minecraft:sweet_berries",
    "minecraft:glow_berries",
];

/// A survival player holding two of `item`, at food 10 without saturation.
fn hungry(item: &str) -> Scene {
    let mut scene = Scene::new(item, 2, GameMode::Survival);
    feed(&mut scene, 10);
    scene
}

fn feed(scene: &mut Scene, level: i32) {
    let living = scene.state.players.get_mut(&1).unwrap().living_mut();
    living.food.food_level = level;
    living.food.saturation = 0.0;
}

fn eating(scene: &Scene) -> bool {
    scene.state.players[&1].living().use_state.is_using()
}

/// Eats to the end and returns how much of the stack is left.
fn finish(scene: &mut Scene) -> i32 {
    scene.ticks(45);
    scene.count()
}

/// The click passed to eating: one is eaten, and the use is counted by the click and by the
/// meal.
fn assert_eats(scene: &mut Scene, item: &str, case: &str) {
    assert!(eating(scene), "{case}: not eating");
    assert_eq!(finish(scene), 1, "{case}");
    assert!(
        scene.state.players[&1].living().food.food_level > 10,
        "{case}"
    );
    assert_eq!(scene.used(item), 2, "{case}");
}

#[test]
fn food_that_cannot_be_planted_there_is_eaten() {
    in_both_versions(|version| {
        for item in FOODS {
            let case = format!("{version} {item}");
            let mut scene = hungry(item);
            // None of the four grows on stone.
            scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
            assert_eats(&mut scene, item, &case);
        }
    });
}

#[test]
fn a_full_player_does_not_eat_by_a_click() {
    in_both_versions(|version| {
        for item in FOODS {
            let case = format!("{version} {item}");
            let mut scene = hungry(item);
            feed(&mut scene, 20);
            scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
            assert!(!eating(&scene), "{case}");
            assert_eq!(finish(&mut scene), 2, "{case}");
            assert_eq!(scene.used(item), 0, "{case}");
        }
    });
}

#[test]
fn a_click_that_plants_does_not_eat() {
    in_both_versions(|version| {
        for (item, soil, crop) in [
            (
                "minecraft:carrot",
                "minecraft:farmland",
                "minecraft:carrots",
            ),
            (
                "minecraft:potato",
                "minecraft:farmland",
                "minecraft:potatoes",
            ),
            (
                "minecraft:sweet_berries",
                "minecraft:grass_block",
                "minecraft:sweet_berry_bush",
            ),
        ] {
            let case = format!("{version} {item}");
            let mut scene = hungry(item);
            scene.set(TARGET, soil);
            scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
            assert_eq!(
                scene.state.level_blocks().state(ABOVE),
                block(crop),
                "{case}"
            );
            assert!(!eating(&scene), "{case}");
            assert_eq!((finish(&mut scene), scene.used(item)), (1, 1), "{case}");
        }
    });
}

/// No room for the block, no right to build it (adventure mode sends the use on) and the off
/// hand: eaten all the same.
#[test]
fn food_is_eaten_without_room_in_adventure_mode_and_from_the_off_hand() {
    in_both_versions(|version| {
        for item in FOODS {
            let mut scene = hungry(item);
            scene.set(ABOVE, "minecraft:stone");
            scene.set(BlockPos::new(0, FLOOR + 2, 2), "minecraft:stone");
            scene.use_item_on(ABOVE, 1, [0.5, 1.0, 0.5]);
            assert_eats(&mut scene, item, &format!("{version} {item}: no room"));

            let mut scene = hungry(item);
            scene
                .state
                .players
                .get_mut(&1)
                .unwrap()
                .change_game_mode(GameMode::Adventure);
            scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
            assert!(!eating(&scene), "{version} {item}: the click itself passes");
            scene.use_item(0.0, 35.0);
            assert!(eating(&scene), "{version} {item}: adventure");

            let mut scene = hungry(item);
            scene.hold_stack(0, plank_items::ItemStack::EMPTY);
            scene.hold_stack(40, stack(item, 2));
            let sequence = scene.next_sequence();
            scene.send(play::Serverbound::UseItemOn(UseItemOn {
                hand: InteractionHand::OffHand,
                hit: BlockHitResult {
                    pos: TARGET,
                    face: 1,
                    cursor: [0.5, 1.0, 0.5],
                    inside: false,
                    world_border_hit: false,
                },
                sequence,
            }));
            assert!(eating(&scene), "{version} {item}: off hand");
        }
    });
}

/// Golden carrots are no block item: the click passes and the client uses the item.
#[test]
fn a_food_that_is_no_block_is_eaten_by_the_use_after_the_click() {
    in_both_versions(|version| {
        let mut scene = hungry("minecraft:golden_carrot");
        scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
        let sequence = scene.next_sequence();
        scene.send(play::Serverbound::UseItem(UseItem {
            hand: InteractionHand::MainHand,
            sequence,
            yaw: 0.0,
            pitch: 35.0,
        }));
        assert!(eating(&scene), "{version}");
        assert_eq!(finish(&mut scene), 1, "{version}");
    });
}

/// Paper asks `block.place` once `useOn` has succeeded: a refused planting starts no meal.
#[test]
fn a_cancelled_planting_is_not_eaten() {
    in_both_versions(|version| {
        for (item, soil) in [
            ("minecraft:carrot", "minecraft:farmland"),
            ("minecraft:potato", "minecraft:farmland"),
            ("minecraft:sweet_berries", "minecraft:grass_block"),
        ] {
            let case = format!("{version} {item}");
            let mut scene = hungry(item);
            scene.set(TARGET, soil);
            let hooks = Arc::new(RecordingHooks::new());
            install_hooks(&mut scene.state, hooks.clone());
            hooks.answer(HookId::BlockPlace, Answer::Cancel);
            scene.use_item_on(TARGET, 1, [0.5, 1.0, 0.5]);
            assert_eq!(
                scene.state.level_blocks().state(ABOVE),
                block("minecraft:air"),
                "{case}"
            );
            assert!(!eating(&scene), "{case}");
            assert_eq!((finish(&mut scene), scene.used(item)), (2, 0), "{case}");
        }
    });
}
