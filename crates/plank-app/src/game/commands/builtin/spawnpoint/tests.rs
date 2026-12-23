//! Respawn and spawn points (M10 design D32, S9): `/spawnpoint`, `PERFORM_RESPAWN`, the
//! respawn position and sequence, `restoreFrom` and `immediate_respawn`.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use plank_game::living::respawn::RespawnConfig;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    GameEvent, PlayerPosition, RemoveEntities, Respawn, SetHealth,
};
use plank_protocol::types::VarInt;
use plank_types::{BlockPos, Vec3};

use super::super::kill::tests::{clear, decoded, entity_events, ids, perform_respawn, tick, two};
use super::super::setblock::test_support::{Server, args, key, server};

fn position(server: &Server) -> Vec3 {
    server.state.players[&1].pos()
}

/// Kills Alex, lets one tick pass and clears both recordings.
fn die(server: &mut Server, bravo: &crate::game::tests::Recorder) {
    // A player keeps its hurt window over a respawn: `/kill` waits it out.
    for _ in 0..20 {
        tick(server);
    }
    server.run("kill Alex");
    tick(server);
    clear(&server.alex);
    clear(bravo);
}

fn game_events(server: &Server) -> Vec<(u8, f32)> {
    decoded::<GameEvent>(&server.alex)
        .into_iter()
        .map(|e| (e.event, e.param))
        .collect()
}

#[test]
fn spawnpoint_command_sets_a_forced_point() {
    let mut server = server();
    server.run("spawnpoint Alex 10 -60 10 90 0");
    let chats = server.chats();
    assert_eq!(key(&chats[0]), "commands.spawnpoint.success.single");
    assert_eq!(
        args(&chats[0]),
        [
            "10",
            "-60",
            "10",
            "90.0",
            "0.0",
            "minecraft:overworld",
            "Alex"
        ]
    );
    assert_eq!(
        server.state.players[&1].living().respawn.config,
        Some(RespawnConfig {
            pos: BlockPos::new(10, -60, 10),
            yaw: 90.0,
            pitch: 0.0,
            forced: true,
        })
    );
    // Without arguments: the source's block, angles 0.
    server.run("spawnpoint");
    assert_eq!(server.only_key(), "commands.spawnpoint.success.single");
    let config = server.state.players[&1].living().respawn.config.unwrap();
    assert_eq!(config.pos, BlockPos::new(0, -60, 0));
    assert!(config.forced);
}

#[test]
fn respawn_refused_while_alive() {
    let (mut server, _bravo) = two();
    perform_respawn(&mut server, 1);
    assert!(!ids(&server.alex).contains(&cb::RESPAWN));
}

#[test]
fn respawn_sequence_per_s9() {
    let (mut server, bravo) = two();
    server.run("spawnpoint Alex 10 -60 10 90 0");
    die(&mut server, &bravo);
    perform_respawn(&mut server, 1);
    let seen = ids(&server.alex);
    let at = |id: i32| seen.iter().position(|i| *i == id).unwrap();
    // Abilities, the max health snapshot, `respawn`, the position, the world spawn, …
    assert!(at(cb::PLAYER_ABILITIES) < at(cb::UPDATE_ATTRIBUTES));
    assert!(at(cb::UPDATE_ATTRIBUTES) < at(cb::RESPAWN));
    assert!(at(cb::RESPAWN) < at(cb::PLAYER_POSITION));
    assert!(at(cb::PLAYER_POSITION) < at(cb::SET_DEFAULT_SPAWN_POSITION));
    assert!(at(cb::SET_DEFAULT_SPAWN_POSITION) < at(cb::CHANGE_DIFFICULTY));
    assert!(at(cb::CHANGE_DIFFICULTY) < at(cb::SET_EXPERIENCE));
    let respawn = &decoded::<Respawn>(&server.alex)[0];
    assert_eq!(respawn.data_to_keep, 0);
    assert_eq!(
        respawn.spawn.last_death_location.as_ref().map(|l| l.pos),
        Some(BlockPos::new(0, -60, 0))
    );
    // A plain forced point: +(0.5, 0.1, 0.5) with its yaw (S9).
    let teleport = decoded::<PlayerPosition>(&server.alex).pop().unwrap();
    assert_eq!(
        (teleport.x, teleport.y, teleport.z, teleport.yaw),
        (10.5, -59.9, 10.5, 90.0)
    );
    assert_eq!(position(&server), Vec3::new(10.5, -59.9, 10.5));
    // `game_event` 11 with the rule; no `game_event` 0 for a forced point.
    let events = game_events(&server);
    assert!(events.contains(&(11, 0.0)));
    assert!(!events.iter().any(|(e, _)| *e == 0));
    // Full health; the sentinels send `set_health` 20/20/5 with the next living tick; the
    // others see the player again.
    assert_eq!(server.state.players[&1].living().health, 20.0);
    tick(&mut server);
    let healths = decoded::<SetHealth>(&server.alex);
    assert_eq!(
        healths.last().map(|h| (h.health, h.food, h.saturation)),
        Some((20.0, VarInt(20), 5.0))
    );
    for _ in 0..3 {
        tick(&mut server);
    }
    assert!(ids(&bravo).contains(&cb::ADD_ENTITY));
    // A second respawn request is refused (alive again).
    clear(&server.alex);
    perform_respawn(&mut server, 1);
    assert!(!ids(&server.alex).contains(&cb::RESPAWN));
}

#[test]
fn missing_spawn_game_event_0() {
    // A bed set by use whose bed is gone: `game_event` 0 before `respawn`, the world spawn.
    let (mut server, bravo) = two();
    // No fuzz: the anchor placed below would be the only surface to stand on.
    server.run("gamerule respawn_radius 0");
    server.chats();
    server
        .state
        .set_respawn_from_block(1, BlockPos::new(6, -60, 6), false);
    assert_eq!(server.only_key(), "block.minecraft.set_spawn");
    die(&mut server, &bravo);
    perform_respawn(&mut server, 1);
    let seen = ids(&server.alex);
    let game_event = seen.iter().position(|i| *i == cb::GAME_EVENT).unwrap();
    assert!(game_event < seen.iter().position(|i| *i == cb::RESPAWN).unwrap());
    assert_eq!(game_events(&server)[0], (0, 0.0));
    // The world spawn fallback is `fixupSpawnHeight`: down the empty column to the floor.
    assert_eq!(position(&server), Vec3::new(0.5, -63.0, 0.5));
    // A forced point whose block is gone is a plain point: no `game_event` 0.
    server.run("spawnpoint Alex 6 -60 6");
    die(&mut server, &bravo);
    perform_respawn(&mut server, 1);
    assert!(!game_events(&server).iter().any(|(e, _)| *e == 0));
    assert_eq!(position(&server), Vec3::new(6.5, -59.9, 6.5));
    // An overworld anchor, even forced and charged: `game_event` 0, the world spawn, its
    // charges kept.
    server.run("setblock 3 -60 3 minecraft:respawn_anchor[charges=2]");
    server.run("spawnpoint Alex 3 -60 3");
    die(&mut server, &bravo);
    perform_respawn(&mut server, 1);
    assert_eq!(game_events(&server)[0], (0, 0.0));
    assert_eq!(position(&server), Vec3::new(0.5, -63.0, 0.5));
    let anchor = server.block(BlockPos::new(3, -60, 3));
    assert_eq!(
        plank_game::blocks::families::state::get_int(anchor, "charges"),
        Some(2)
    );
}

#[test]
fn immediate_respawn_game_event_11() {
    let (mut server, bravo) = two();
    let alex = server.state.players[&1].entity_id();
    server.run("gamerule immediate_respawn true");
    assert!(game_events(&server).contains(&(11, 1.0)));
    server.chats();
    clear(&bravo);
    // The client respawns at once: the body goes without event 60 (S9).
    server.run("kill Alex");
    perform_respawn(&mut server, 1);
    assert!(!entity_events(&bravo).contains(&(alex, 60)));
    assert!(
        decoded::<RemoveEntities>(&bravo)
            .iter()
            .any(|r| r.entity_ids == [VarInt(alex)])
    );
    assert!(game_events(&server).contains(&(11, 1.0)));
    assert!(!server.state.players[&1].living().dead);
    for _ in 0..3 {
        tick(&mut server);
    }
    assert!(ids(&bravo).contains(&cb::ADD_ENTITY));
}

#[test]
fn restore_from_rules() {
    let (mut server, bravo) = two();
    server.run("give Alex minecraft:stone 5");
    server.run("effect give Alex minecraft:speed 60");
    {
        let living = server.state.players.get_mut(&1).unwrap().living_mut();
        living.experience.level = 3;
        living.experience.seed = 1234;
        living.food.food_level = 5;
    }
    server.chats();
    die(&mut server, &bravo);
    perform_respawn(&mut server, 1);
    let player = &server.state.players[&1];
    let living = player.living();
    // Fresh: full health, new food, no effects, no experience; the seed and the respawn data
    // stay.
    assert_eq!(living.health, 20.0);
    assert_eq!(living.food.food_level, 20);
    assert!(living.effects.iter().next().is_none());
    assert_eq!(living.experience.level, 0);
    assert_eq!(living.experience.seed, 1234);
    assert_eq!(living.respawn.last_death, Some(BlockPos::new(0, -60, 0)));
    assert!(!living.dead);
    let items = &player.inventory().items;
    assert!((0..=42).all(|i| items.stack(i).unwrap().is_empty()));
    // With `keep_inventory` the experience stays.
    server.run("gamerule keep_inventory true");
    server
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .experience
        .level = 7;
    die(&mut server, &bravo);
    perform_respawn(&mut server, 1);
    assert_eq!(server.state.players[&1].living().experience.level, 7);
}
