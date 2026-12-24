//! What a player keeps over a death and over the return from the end credits: the server keeps
//! the player and resets a short list, as measured against Paper
//! (`plank-testkit`'s `differential_respawn`).

use plank_game::hooks::DeathChange;
use plank_game::hooks::HookId;
use plank_game::hooks::recording::{Answer, RecordingHooks};
use plank_game::stat::{StatKey, custom};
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
    // The player comes back where it died: it must not collect its own drops again, so that
    // what it has afterwards is what the server kept.
    run(game, "kill @e[type=minecraft:item]");
    run(game, "kill @e[type=minecraft:experience_orb]");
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

/// The statistics `doTick` awards, which Paper does not run for a player out of its level.
const TIME_STATISTICS: [&str; 5] = [
    custom::PLAY_TIME,
    custom::TOTAL_WORLD_TIME,
    custom::TIME_SINCE_DEATH,
    custom::TIME_SINCE_REST,
    plank_game::award::stat::SNEAK_TIME,
];

fn time_statistics(game: &Game) -> Vec<i32> {
    TIME_STATISTICS
        .iter()
        .map(|id| game.0.players[&1].stats().get(&StatKey::custom(*id)))
        .chain([game.0.players[&1].time_since_rest()])
        .collect()
}

/// One common tick of a sneaking player: the statistics it adds.
fn sneaking_tick(game: &mut Game) -> Vec<i32> {
    let before = time_statistics(game);
    game.0
        .players
        .get_mut(&1)
        .unwrap()
        .set_movement_pose(true, false);
    game.0.players_common_tick();
    time_statistics(game)
        .iter()
        .zip(before)
        .map(|(after, before)| after - before)
        .collect()
}

#[test]
fn the_time_statistics_stand_still_while_the_player_is_out_of_the_level() {
    for credits in [false, true] {
        let mut game = game();
        assert_eq!(sneaking_tick(&mut game), [1; 6], "in the level");
        if credits {
            game.0.players.get_mut(&1).unwrap().start_credits();
        } else {
            run(&mut game, "kill Alex");
            ticks(&mut game, 25);
        }
        assert_eq!(sneaking_tick(&mut game), [0; 6], "credits: {credits}");
    }
}

/// `Entity.commonTick` (`tickCount`, the invulnerable time) runs only for entities of the
/// level: `ServerLevel.tickNonPassenger` and `tickPassenger` call it, `ServerPlayer.doTick`
/// does not. So both stand still for a player in the end credits or whose dead body is
/// removed. Freeze damage is `tickCount % 40` in `LivingEntity.aiStep`, which Paper's
/// `doTick` does not reach for such a player: none comes while the count stands, and after
/// the return the next one is at the next multiple of 40 of the resumed count.
#[test]
fn the_tick_count_stands_still_while_the_player_is_out_of_the_level() {
    for case in ["living", "sleeping", "riding", "credits", "removed body"] {
        let mut game = game();
        let player = game.0.players.get_mut(&1).unwrap();
        match case {
            "sleeping" => {
                let pos = plank_types::BlockPos::new(0, -60, 0);
                let sleep = plank_game::entity::players::SleepInfo { pos, timer: 0 };
                player.set_sleeping(Some(sleep));
            }
            "riding" => player.set_vehicle(Some(999)),
            "credits" => player.start_credits(),
            "removed body" => {
                player.living_mut().health = 0.0;
                player.living_mut().dead = true;
                player.living_mut().death_time = 20;
            }
            _ => {}
        }
        player.living_mut().invulnerable_time = 10;
        player.living_mut().damage_cooldown = 10;
        let count = player.tick_count();
        for _ in 0..3 {
            game.0.players_common_tick();
        }
        let player = &game.0.players[&1];
        let ran = if matches!(case, "credits" | "removed body") {
            0
        } else {
            3
        };
        assert_eq!(player.tick_count(), count + ran, "{case}");
        let left = (
            player.living().invulnerable_time,
            player.living().damage_cooldown,
        );
        assert_eq!(left, (10 - ran, 10 - ran), "{case}");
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

/// What the player carries: `(slot, item, count)`.
fn carried(game: &Game) -> Vec<(usize, String, i32)> {
    (0..=42)
        .filter_map(|slot| {
            let stack = game.0.players[&1].inventory().items.stack(slot)?;
            (!stack.is_empty()).then(|| (slot, stack.item().name().to_owned(), stack.count()))
        })
        .collect()
}

/// A player with three diamonds and ten levels, the rule as `keep`.
fn carrying(keep: bool) -> Game {
    let mut game = game();
    run(&mut game, &format!("gamerule keep_inventory {keep}"));
    equip(&mut game, &["hotbar.0 with minecraft:diamond 3"]);
    run(&mut game, "xp add Alex 10 levels");
    ticks(&mut game, 5);
    game
}

/// Alex leaves on the death screen, joins again from what was saved and respawns.
fn rejoin_dead_and_respawn(game: &mut Game) {
    game.0
        .handle(Inbound::Leave { connection: 1 }, Instant::now());
    ticks(game, 5);
    game.1.complete_all();
    game.3 = join(&mut game.0, &game.1, &game.2, 1, "Alex");
    ticks(game, 8);
    loaded(game);
    assert!(game.0.players[&1].is_dead(), "joins on the death screen");
    respawn(game);
    ticks(game, 5);
}

/// Paper decides at the death and drops there: the respawn reads no rule and empties nothing.
#[test]
fn the_death_decides_what_the_respawn_keeps() {
    for (at_death, at_respawn) in [(true, false), (false, true)] {
        let mut game = carrying(at_death);
        let before = carried(&game);
        run(&mut game, "kill Alex");
        ticks(&mut game, 30);
        run(&mut game, &format!("gamerule keep_inventory {at_respawn}"));
        respawn(&mut game);
        ticks(&mut game, 5);
        let (items, level) = if at_death {
            (before, 10)
        } else {
            (Vec::new(), 0)
        };
        assert_eq!(carried(&game), items, "kept at the death: {at_death}");
        assert_eq!(living(&game).experience.level, level, "kept: {at_death}");
    }
}

#[test]
fn a_switch_to_spectator_on_the_death_screen_keeps_nothing_more() {
    let mut game = carrying(false);
    run(&mut game, "kill Alex");
    ticks(&mut game, 30);
    run(&mut game, "gamemode spectator Alex");
    respawn(&mut game);
    ticks(&mut game, 5);
    assert_eq!(carried(&game), Vec::new());
    assert_eq!(living(&game).experience.level, 0);
}

#[test]
fn items_given_on_the_death_screen_stay() {
    let mut game = carrying(false);
    run(&mut game, "kill Alex");
    ticks(&mut game, 30);
    equip(&mut game, &["hotbar.1 with minecraft:emerald 2", CHEST]);
    respawn(&mut game);
    ticks(&mut game, 5);
    let names: Vec<String> = carried(&game)
        .into_iter()
        .map(|(_, name, _)| name)
        .collect();
    assert_eq!(names, ["minecraft:emerald", "minecraft:diamond_chestplate"]);
    assert_eq!(living(&game).attributes.value("minecraft:armor"), 8.0);
}

/// A death hook that keeps the inventory keeps the items; the level follows the rule, as
/// Paper's `setKeepInventory` leaves `keepLevel` alone.
#[test]
fn a_death_hook_that_keeps_the_inventory_keeps_the_items() {
    let mut game = carrying(false);
    let hooks = Arc::new(RecordingHooks::new());
    hooks.answer(
        HookId::Death,
        Answer::Death(DeathChange {
            message: None,
            keep_inventory: true,
            experience: 0,
        }),
    );
    install_hooks(&mut game.0, hooks);
    equip(&mut game, &[CHEST]);
    ticks(&mut game, 5);
    let before = carried(&game);
    die_and_respawn(&mut game);
    assert_eq!(carried(&game), before);
    assert_eq!(living(&game).attributes.value("minecraft:armor"), 8.0);
    assert_eq!(living(&game).experience.level, 0);
}

#[test]
fn quitting_on_the_death_screen_loses_and_doubles_nothing() {
    for keep in [true, false] {
        let mut game = carrying(keep);
        equip(&mut game, &[CHEST]);
        ticks(&mut game, 5);
        let before = carried(&game);
        run(&mut game, "kill Alex");
        ticks(&mut game, 30);
        rejoin_dead_and_respawn(&mut game);
        let (items, level, armor) = if keep {
            (before, 10, 8.0)
        } else {
            (Vec::new(), 0, 0.0)
        };
        assert_eq!(carried(&game), items, "keep: {keep}");
        assert_eq!(living(&game).experience.level, level, "keep: {keep}");
        assert_eq!(
            living(&game).attributes.value("minecraft:armor"),
            armor,
            "keep: {keep}"
        );
    }
}
