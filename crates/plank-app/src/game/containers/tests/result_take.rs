//! What a take from a station's result slot records.

use plank_game::recipe::manager;
use plank_protocol::packets::play::block::InteractionHand;
use plank_protocol::types::BlockHitResult;

use super::*;
use plank_game::advancement::AdvancementManager;

/// Menu slot of the hotbar's first stack in a station with `inputs` menu slots before the
/// player's.
fn hotbar(first_player_slot: i16) -> i16 {
    first_player_slot + 27
}

fn forget_recipes(game: &mut Game) {
    game.state.console_command("recipe take Alex *");
    game.ticks(1);
}

/// Places `block` next to Alex and right clicks it.
fn open_station(game: &mut Game, block: &str) {
    let pos = game.base;
    game.place(pos, state_of(block, &[]));
    game.packet(ALEX, play::Serverbound::PlayerLoaded(play::PlayerLoaded));
    game.packet(
        ALEX,
        play::Serverbound::UseItemOn(play::UseItemOn {
            hand: InteractionHand::MainHand,
            hit: BlockHitResult {
                pos,
                face: 1,
                cursor: [0.5, 1.0, 0.5],
                inside: false,
                world_border_hit: false,
            },
            sequence: VarInt(1),
        }),
    );
    assert!(game.open_id(ALEX).is_some(), "{block} opened");
}

fn knows(game: &Game, id: &str) -> bool {
    let recipe = manager().by_id(id).expect(id);
    game.state.players[&ALEX]
        .recipes()
        .ctx
        .lock()
        .book
        .contains(recipe)
}

#[test]
fn a_smithing_trim_learns_its_recipe_and_earns_the_trim_advancements() {
    const RECIPE: &str = "minecraft:silence_armor_trim_smithing_template_smithing_trim";
    let mut game = Game::new();
    for (slot, item) in [
        "minecraft:silence_armor_trim_smithing_template",
        "minecraft:iron_chestplate",
        "minecraft:redstone",
    ]
    .into_iter()
    .enumerate()
    {
        game.set_item(ALEX, slot, stack(item, 1));
    }
    open_station(&mut game, "minecraft:smithing_table");
    for index in 0..3 {
        game.shift_click(ALEX, hotbar(4) + index);
    }
    // Holding the template already unlocked the recipe: forget it before the take.
    forget_recipes(&mut game);
    assert!(!knows(&game, RECIPE));
    game.shift_click(ALEX, 3);
    assert!(knows(&game, RECIPE));
    let advancements = AdvancementManager::vanilla();
    let player = game.state.players[&ALEX].advancements();
    let any = advancements
        .by_id("minecraft:adventure/trim_with_any_armor_pattern")
        .unwrap();
    assert!(player.is_done(any));
    let all = advancements
        .by_id("minecraft:adventure/trim_with_all_exclusive_armor_patterns")
        .unwrap();
    assert!(player.has_criterion(all, &format!("armor_trimmed_{RECIPE}")));
}

#[test]
fn a_stonecutter_take_learns_its_recipe() {
    let mut game = Game::new();
    game.set_item(ALEX, 0, stack("minecraft:stone", 1));
    open_station(&mut game, "minecraft:stonecutter");
    game.shift_click(ALEX, hotbar(2));
    let container_id = VarInt(game.open_id(ALEX).unwrap());
    game.packet(
        ALEX,
        play::Serverbound::ContainerButtonClick(play::ContainerButtonClick {
            container_id,
            button_id: VarInt(0),
        }),
    );
    // Holding the stone already unlocked its recipes.
    forget_recipes(&mut game);
    game.shift_click(ALEX, 1);
    let result = game.state.players[&ALEX]
        .inventory()
        .items
        .stack(8)
        .expect("the result is in the last hotbar slot");
    let name = result.item().name();
    let short = name.strip_prefix("minecraft:").unwrap();
    assert!(knows(
        &game,
        &format!("minecraft:{short}_from_stone_stonecutting")
    ));
}

#[test]
fn a_craft_announces_its_advancement_only_under_the_game_rule() {
    use plank_types::text::Content;

    for (rule, announced) in [("true", true), ("false", false)] {
        let mut game = Game::new();
        game.state
            .console_command(&format!("gamerule show_advancement_messages {rule}"));
        for (slot, item) in [
            "minecraft:silence_armor_trim_smithing_template",
            "minecraft:iron_chestplate",
            "minecraft:redstone",
        ]
        .into_iter()
        .enumerate()
        {
            game.set_item(ALEX, slot, stack(item, 1));
        }
        open_station(&mut game, "minecraft:smithing_table");
        for index in 0..3 {
            game.shift_click(ALEX, hotbar(4) + index);
        }
        game.ticks(2);
        game.take(ALEX);
        game.shift_click(ALEX, 3);
        game.ticks(2);
        let chats =
            decode::<plank_protocol::packets::play::SystemChat>(&game.take(ALEX), cb::SYSTEM_CHAT);
        let announcements = chats
            .iter()
            .filter(|chat| {
                matches!(&chat.content.content, Content::Translatable { key, .. }
                    if key.starts_with("chat.type.advancement."))
            })
            .count();
        assert_eq!(
            announcements > 0,
            announced,
            "show_advancement_messages {rule}"
        );
    }
}
