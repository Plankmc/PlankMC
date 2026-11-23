//! Death through `/kill` (M10 design D31, S9, S11, S21): Paper's order, the drops, the rules,
//! the body's removal, and `/kill` of other entities. The helpers serve the respawn and
//! `/damage` tests too.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use std::time::Instant;

use plank_ports::Outbound;
use plank_protocol::Decode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::command::EntityEvent;
use plank_protocol::packets::play::{
    ClientCommand, ClientCommandAction, PlayerCombatKill, PlayerLoaded, RemoveEntities, Serverbound,
};
use plank_protocol::types::VarInt;

use super::super::setblock::test_support::{Server, join, key, server};
use crate::game::Inbound;
use crate::game::tests::{Recorder, pump};

/// Every packet `recorder` got so far as `(id, body)`.
pub(in crate::game) fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

/// The packet ids `recorder` got so far.
pub(in crate::game) fn ids(recorder: &Recorder) -> Vec<i32> {
    packets(recorder).into_iter().map(|(id, _)| id).collect()
}

/// The packets of type `P` `recorder` got so far.
pub(in crate::game) fn decoded<P: plank_protocol::Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == P::ID)
        .filter_map(|(_, body)| plank_protocol::decode_exact::<P>(&body).ok())
        .collect()
}

/// Clears what `recorder` got.
pub(in crate::game) fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

/// One game tick with the storage completions around it.
pub(in crate::game) fn tick(server: &mut Server) {
    pump(&mut server.state, &server.storage, &server.channel);
    server.state.tick(Instant::now());
}

/// `player_loaded` from `connection` (the load window ends: hurts are accepted).
pub(in crate::game) fn loaded(server: &mut Server, connection: u64) {
    server.state.handle(
        Inbound::Packet {
            connection,
            packet: Serverbound::PlayerLoaded(PlayerLoaded),
        },
        Instant::now(),
    );
}

/// [`server`] with `Bravo` (connection 2) joined beside Alex and tracking him, both loaded.
pub(in crate::game) fn two() -> (Server, Recorder) {
    let mut server = server();
    let bravo = join(
        &mut server.state,
        &server.storage,
        &server.channel,
        2,
        "Bravo",
    );
    for _ in 0..4 {
        tick(&mut server);
    }
    loaded(&mut server, 1);
    loaded(&mut server, 2);
    clear(&server.alex);
    clear(&bravo);
    (server, bravo)
}

/// `client_command` `PERFORM_RESPAWN` from `connection`, then its `player_loaded` (as a
/// client does once the level is shown).
pub(in crate::game) fn perform_respawn(server: &mut Server, connection: u64) {
    server.state.handle(
        Inbound::Packet {
            connection,
            packet: Serverbound::ClientCommand(ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            }),
        },
        Instant::now(),
    );
    loaded(server, connection);
}

/// The entity events (`(entity, event)`) `recorder` got so far.
pub(in crate::game) fn entity_events(recorder: &Recorder) -> Vec<(i32, i8)> {
    decoded::<EntityEvent>(recorder)
        .into_iter()
        .map(|e| (e.entity_id, e.event))
        .collect()
}

fn alex_id(server: &Server) -> i32 {
    server.state.players[&1].entity_id()
}

/// The positions of the first occurrence of each id in `ids`.
fn first(ids: &[i32], id: i32) -> usize {
    ids.iter()
        .position(|i| *i == id)
        .unwrap_or_else(|| panic!("packet {id} missing in {ids:?}"))
}

#[test]
fn paper_death_order() {
    let (mut server, bravo) = two();
    server.run("give Alex minecraft:stone 10");
    server.run("give Alex minecraft:dirt 3");
    tick(&mut server);
    clear(&server.alex);
    clear(&bravo);
    server.run("kill Alex");
    let alex = alex_id(&server);
    // Bravo: damage_event, the death sound, per drop a swing then the item, the death chat,
    // entity event 3.
    let seen = ids(&bravo);
    let damage = first(&seen, cb::DAMAGE_EVENT);
    let sound = first(&seen, cb::SOUND);
    let swing = first(&seen, cb::SWING_ANIMATION);
    let item = first(&seen, cb::ADD_ENTITY);
    let chat = first(&seen, cb::SYSTEM_CHAT);
    let event = first(&seen, cb::ENTITY_EVENT);
    assert!(damage < sound && sound < swing && swing < item && item < chat && chat < event);
    assert_eq!(
        seen.iter().filter(|i| **i == cb::SWING_ANIMATION).count(),
        2
    );
    assert_eq!(seen.iter().filter(|i| **i == cb::ADD_ENTITY).count(), 2);
    assert_eq!(entity_events(&bravo), [(alex, 3)]);
    // Alex: no death sound; combat kill, the chat, event 3, then the command's feedback.
    let own = ids(&server.alex);
    assert!(!own.contains(&cb::SOUND));
    let kill = first(&own, cb::PLAYER_COMBAT_KILL);
    assert!(first(&own, cb::DAMAGE_EVENT) < kill);
    assert!(kill < first(&own, cb::ENTITY_EVENT));
    let message = &decoded::<PlayerCombatKill>(&server.alex)[0].message;
    assert_eq!(key(message), "death.attack.genericKill");
    let chats = server.chats();
    let keys: Vec<String> = chats.iter().map(key).collect();
    assert_eq!(
        keys,
        ["death.attack.genericKill", "commands.kill.success.single"]
    );
    // The inventory is empty and the two stacks are item entities.
    let living = server.state.players[&1].living();
    assert!(living.dead && living.health <= 0.0);
    assert_eq!(server.state.item_count(), 2);
    let items = &server.state.players[&1].inventory().items;
    assert!((0..=40).all(|i| items.stack(i).unwrap().is_empty()));
}

#[test]
fn vanishing_destroyed() {
    let (mut server, _bravo) = two();
    server.run(
        "give Alex minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:vanishing_curse\":1}]",
    );
    server.run("give Alex minecraft:stone 5");
    server.chats();
    server.run("kill Alex");
    assert_eq!(
        server.state.item_count(),
        1,
        "the cursed pickaxe is destroyed"
    );
    let items = &server.state.players[&1].inventory().items;
    assert!((0..=40).all(|i| items.stack(i).unwrap().is_empty()));
}

#[test]
fn keep_inventory_keeps_all() {
    let (mut server, _bravo) = two();
    server.run("gamerule keep_inventory true");
    server.run(
        "give Alex minecraft:diamond_pickaxe[minecraft:enchantments={\"minecraft:vanishing_curse\":1}]",
    );
    server.run("give Alex minecraft:stone 5");
    server
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .experience
        .level = 10;
    server.chats();
    server.run("kill Alex");
    assert_eq!(server.state.item_count(), 0);
    let count = |server: &Server| {
        let items = &server.state.players[&1].inventory().items;
        (0..=40)
            .filter(|i| !items.stack(*i).unwrap().is_empty())
            .count()
    };
    assert_eq!(count(&server), 2, "the cursed pickaxe stays too");
    tick(&mut server);
    perform_respawn(&mut server, 1);
    assert_eq!(count(&server), 2);
    assert_eq!(server.state.players[&1].living().experience.level, 10);
}

#[test]
fn combat_kill_empty_without_messages() {
    let (mut server, bravo) = two();
    server.run("gamerule show_death_messages false");
    server.chats();
    clear(&bravo);
    server.run("kill Alex");
    let kill = decoded::<PlayerCombatKill>(&server.alex);
    assert_eq!(kill.len(), 1);
    assert!(kill[0].message.to_plain_string().is_empty());
    // Neither player gets the death chat; Alex gets only the command's feedback.
    assert!(!ids(&bravo).contains(&cb::SYSTEM_CHAT));
    assert_eq!(server.only_key(), "commands.kill.success.single");
}

#[test]
fn entity_event_3_then_body_per_s9() {
    let (mut server, bravo) = two();
    let alex = alex_id(&server);
    let bravo_id = server.state.players[&2].entity_id();
    server.run("kill Alex");
    assert_eq!(entity_events(&bravo), [(alex, 3)]);
    clear(&bravo);
    clear(&server.alex);
    // The body stays 19 ticks, then event 60 and `remove_entities` (S9).
    for _ in 0..19 {
        tick(&mut server);
    }
    assert!(entity_events(&bravo).is_empty());
    assert!(decoded::<RemoveEntities>(&bravo).is_empty());
    tick(&mut server);
    assert_eq!(entity_events(&bravo), [(alex, 60)]);
    let seen = ids(&bravo);
    assert!(first(&seen, cb::ENTITY_EVENT) < first(&seen, cb::REMOVE_ENTITIES));
    assert_eq!(
        decoded::<RemoveEntities>(&bravo)[0].entity_ids,
        [VarInt(alex)]
    );
    // The dead player sees event 60 and loses every entity it saw.
    assert_eq!(entity_events(&server.alex), [(alex, 60)]);
    assert_eq!(
        decoded::<RemoveEntities>(&server.alex)[0].entity_ids,
        [VarInt(bravo_id)]
    );
    assert!(server.state.players[&1].body_removed());
    // Nobody pairs again until the respawn.
    clear(&bravo);
    clear(&server.alex);
    for _ in 0..5 {
        tick(&mut server);
    }
    assert!(!ids(&bravo).contains(&cb::ADD_ENTITY));
    assert!(!ids(&server.alex).contains(&cb::ADD_ENTITY));
}

#[test]
fn kill_living_and_others() {
    let (mut server, _bravo) = two();
    server.run("summon minecraft:item 3.5 -60 3.5 {Item:{id:\"minecraft:stone\",count:1}}");
    assert_eq!(server.state.item_count(), 1);
    server.chats();
    // Players die (creative too: `generic_kill` bypasses invulnerability), other entities are
    // removed.
    server.run("gamemode creative");
    server.chats();
    server.run("kill @e[type=minecraft:item]");
    assert_eq!(server.only_key(), "commands.kill.success.single");
    assert_eq!(server.state.item_count(), 0);
    server.run("kill @a");
    let chats = server.chats();
    let keys: Vec<String> = chats.iter().map(key).collect();
    assert!(
        keys.contains(&"commands.kill.success.multiple".to_owned()),
        "{keys:?}"
    );
    assert!(server.state.players[&1].living().dead);
    assert!(server.state.players[&2].living().dead);
    // Without targets: the source itself; a dead player's hurt is refused but still counts.
    server.run("kill");
    assert_eq!(server.only_key(), "commands.kill.success.single");
    server.run("kill @e[type=minecraft:item]");
    assert_eq!(server.only_key(), "argument.entity.notfound.entity");
}
