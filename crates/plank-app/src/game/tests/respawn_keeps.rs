//! What a player keeps over a death and over the return from the end credits: the server keeps
//! the player and resets a short list, as measured against Paper
//! (`plank-testkit`'s `differential_respawn`).

use plank_protocol::packets::play::{
    ClientCommand, ClientCommandAction, PlayerCommand, PlayerLoaded, Serverbound,
    player_command_action,
};
use plank_protocol::types::VarInt;
use plank_types::Vec3;

use super::*;

type Game = (ServerState, Arc<MemoryStorage>, Channel, Recorder);

const HELMET: &str = "armor.head with minecraft:diamond_helmet[minecraft:enchantments={\"minecraft:aqua_affinity\":1}]";
const CHEST: &str = "armor.chest with minecraft:diamond_chestplate";
const LEGS: &str = "armor.legs with minecraft:diamond_leggings[minecraft:enchantments={\"minecraft:swift_sneak\":1}]";
const HELD: &str = "weapon.mainhand with minecraft:stick[attribute_modifiers=[{type:\"minecraft:max_health\",id:\"plank:held\",amount:4,operation:\"add_value\",slot:\"mainhand\"}]]";
const GEAR: [&str; 4] = [HELMET, CHEST, LEGS, HELD];
const CURSED_VANISHING: &str = "armor.chest with minecraft:diamond_chestplate[minecraft:enchantments={\"minecraft:vanishing_curse\":1}]";
const CURSED_BINDING: &str = "armor.head with minecraft:diamond_helmet[minecraft:enchantments={\"minecraft:binding_curse\":1}]";

/// The attributes the worn and held items change.
const WORN: [&str; 5] = [
    "minecraft:armor",
    "minecraft:armor_toughness",
    "minecraft:max_health",
    "minecraft:sneaking_speed",
    "minecraft:submerged_mining_speed",
];

fn ticks(game: &mut Game, n: u32) {
    let (state, storage, rx, _) = game;
    for _ in 0..n {
        state.tick(Instant::now());
        pump(state, storage, rx);
    }
}

fn game() -> Game {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    let mut game = (state, storage, rx, alex);
    ticks(&mut game, 8);
    loaded(&mut game);
    ticks(&mut game, 30);
    game
}

/// The client says it has loaded the level: its commands count and it can be hurt.
fn loaded(game: &mut Game) {
    game.0.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::PlayerLoaded(PlayerLoaded),
        },
        Instant::now(),
    );
}

fn run(game: &mut Game, command: &str) {
    game.0.console_command(command);
}

fn equip(game: &mut Game, items: &[&str]) {
    for item in items {
        run(game, &format!("item replace entity Alex {item}"));
    }
}

fn living(game: &Game) -> &plank_game::living::LivingState {
    game.0.players[&1].living()
}

fn worn(game: &Game) -> Vec<f64> {
    WORN.iter()
        .map(|name| living(game).attributes.value(name))
        .collect()
}

fn respawn(game: &mut Game) {
    game.0.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::ClientCommand(ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            }),
        },
        Instant::now(),
    );
    for _ in 0..40 {
        if !game.0.players[&1].is_dead() && !game.0.players[&1].won_game() {
            break;
        }
        ticks(game, 1);
    }
    assert!(!game.0.players[&1].is_dead(), "the respawn revives");
    loaded(game);
}

fn die_and_respawn(game: &mut Game) {
    run(game, "kill Alex");
    ticks(game, 30);
    respawn(game);
    ticks(game, 5);
}

/// The health a cactus hit of 10 takes, from full health.
fn hit(game: &mut Game) -> f32 {
    ticks(game, 30);
    let before = living(game).health;
    run(game, "damage Alex 10 minecraft:cactus");
    before - living(game).health
}

#[test]
fn keep_inventory_keeps_what_the_worn_and_held_items_give() {
    let mut game = game();
    run(&mut game, "gamerule keep_inventory true");
    let naked = worn(&game);
    equip(&mut game, &GEAR);
    ticks(&mut game, 5);
    let dressed = worn(&game);
    for (index, name) in WORN.iter().enumerate() {
        assert!(
            dressed[index] > naked[index],
            "{name} is given by the items"
        );
    }
    let taken = hit(&mut game);
    die_and_respawn(&mut game);
    assert_eq!(worn(&game), dressed);
    assert_eq!(living(&game).health, living(&game).max_health());
    assert_eq!(
        hit(&mut game).to_bits(),
        taken.to_bits(),
        "the armour protects"
    );
}

#[test]
fn without_keep_inventory_the_items_give_nothing_until_worn_again_and_then_once() {
    for wait in [true, false] {
        let mut game = game();
        let naked = worn(&game);
        equip(&mut game, &GEAR);
        ticks(&mut game, 5);
        let dressed = worn(&game);
        run(&mut game, "kill Alex");
        // Without a wait the respawn and the new dressing fall in the tick of the death.
        if wait {
            ticks(&mut game, 30);
        }
        respawn(&mut game);
        if wait {
            assert_eq!(worn(&game), naked);
        }
        equip(&mut game, &GEAR);
        ticks(&mut game, 5);
        assert_eq!(worn(&game), dressed, "waited: {wait}");
    }
}

#[test]
fn cursed_armour_follows_the_inventory_rule() {
    for keep in [true, false] {
        let mut game = game();
        run(&mut game, &format!("gamerule keep_inventory {keep}"));
        let naked = worn(&game);
        equip(&mut game, &[CURSED_VANISHING, CURSED_BINDING]);
        ticks(&mut game, 5);
        let dressed = worn(&game);
        die_and_respawn(&mut game);
        assert_eq!(
            worn(&game),
            if keep { dressed } else { naked },
            "keep: {keep}"
        );
    }
}

/// Measured against Paper (`differential_respawn`): the player keeps its hurt window, so a
/// `/kill` right after an immediate respawn does nothing.
#[test]
fn a_second_death_waits_for_the_hurt_window_and_goes_as_the_first() {
    let mut game = game();
    run(&mut game, "gamerule keep_inventory true");
    equip(&mut game, &GEAR);
    ticks(&mut game, 5);
    let dressed = worn(&game);
    run(&mut game, "kill Alex");
    respawn(&mut game);
    run(&mut game, "kill Alex");
    assert!(!game.0.players[&1].is_dead(), "inside the hurt window");
    ticks(&mut game, 30);
    die_and_respawn(&mut game);
    assert_eq!(worn(&game), dressed);
    run(&mut game, "gamerule keep_inventory false");
    ticks(&mut game, 30);
    die_and_respawn(&mut game);
    assert_eq!(living(&game).attributes.value("minecraft:armor"), 0.0);
    assert_eq!(living(&game).max_health().to_bits(), 20.0_f32.to_bits());
}

#[test]
fn the_return_from_the_credits_keeps_the_items_and_what_they_give() {
    let mut game = game();
    equip(&mut game, &GEAR);
    ticks(&mut game, 5);
    let dressed = worn(&game);
    game.0.players.get_mut(&1).unwrap().start_credits();
    ticks(&mut game, 5);
    respawn(&mut game);
    ticks(&mut game, 5);
    assert_eq!(worn(&game), dressed);
}

#[test]
fn a_death_keeps_score_modifiers_cooldowns_impulse_and_sprinting() {
    let mut game = game();
    run(
        &mut game,
        "attribute Alex minecraft:armor modifier add plank:perm 3 add_value",
    );
    let entity_id = game.0.players[&1].entity_id();
    game.0.handle(
        Inbound::Packet {
            connection: 1,
            packet: Serverbound::PlayerCommand(PlayerCommand {
                entity_id: VarInt(entity_id),
                action: VarInt(player_command_action::START_SPRINTING),
                data: VarInt(0),
            }),
        },
        Instant::now(),
    );
    {
        let living = game.0.players.get_mut(&1).unwrap().living_mut();
        living.experience.score = 77;
        living.cooldowns.add("plank:long", 6000);
        living.impulse.set(Vec3::new(1.0, 2.0, 3.0), 6000);
        living.arrow_count = 2;
        living.stinger_count = 2;
    }
    assert!(game.0.tracking.is_sprinting(1));
    die_and_respawn(&mut game);
    let living = living(&game);
    assert_eq!(living.experience.score, 77, "score");
    assert_eq!(living.attributes.value("minecraft:armor"), 3.0, "modifier");
    assert!(living.cooldowns.is_on_cooldown("plank:long"), "cooldown");
    assert!(living.impulse.grace > 0, "impulse");
    assert_eq!((living.arrow_count, living.stinger_count), (0, 0), "stuck");
    let speed = living
        .attributes
        .instance("minecraft:movement_speed")
        .unwrap();
    assert!(speed.modifier("minecraft:sprinting").is_some(), "modifier");
    assert!(game.0.tracking.is_sprinting(1), "flag");
}

#[test]
fn the_since_statistics_stand_still_while_the_player_is_out_of_the_level() {
    for credits in [false, true] {
        let mut game = game();
        if credits {
            game.0.players.get_mut(&1).unwrap().start_credits();
        } else {
            run(&mut game, "kill Alex");
            ticks(&mut game, 25);
        }
        let rest = game.0.players[&1].time_since_rest();
        ticks(&mut game, 20);
        assert_eq!(
            game.0.players[&1].time_since_rest(),
            rest,
            "credits: {credits}"
        );
    }
}

#[test]
fn a_death_removes_the_powder_snow_slowdown() {
    let mut game = game();
    {
        let living = game.0.players.get_mut(&1).unwrap().living_mut();
        living.attributes.add_modifier(
            "minecraft:movement_speed",
            plank_game::living::tick::powder_snow_modifier(140),
            false,
        );
    }
    run(&mut game, "kill Alex");
    let speed = living(&game)
        .attributes
        .instance("minecraft:movement_speed")
        .unwrap();
    assert!(speed.modifier("minecraft:powder_snow").is_none());
}
