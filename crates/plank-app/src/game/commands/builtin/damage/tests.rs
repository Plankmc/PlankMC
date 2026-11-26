//! `/damage` (M10 design D43, S9, S21): the forms, the feedback and the refusal.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "exact values in tests"
)]

use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::DamageEvent;

use super::super::kill::tests::{clear, decoded, ids, two};
use super::super::setblock::test_support::{Server, args, key};

fn health(server: &Server, connection: u64) -> f32 {
    server.state.players[&connection].living().health
}

/// Ends the damage cooldown so the next hurt is a full one.
fn cool_down(server: &mut Server, connection: u64) {
    server
        .state
        .players
        .get_mut(&connection)
        .unwrap()
        .living_mut()
        .damage_cooldown = 0;
}

#[test]
fn damage_command_forms_feedback() {
    let (mut server, bravo) = two();
    // `generic` by default; the feedback names the amount and the target.
    server.run("damage Alex 3");
    assert_eq!(health(&server, 1), 17.0);
    let chats = server.chats();
    assert_eq!(chats.len(), 1);
    assert_eq!(key(&chats[0]), "commands.damage.success");
    assert_eq!(args(&chats[0])[1], "Alex");
    // A smaller hit inside the cooldown is refused with no packets.
    clear(&bravo);
    server.run("damage Alex 2");
    assert_eq!(server.only_key(), "commands.damage.invulnerable");
    assert!(!ids(&bravo).contains(&cb::DAMAGE_EVENT));
    assert_eq!(health(&server, 1), 17.0);
    // A type with a position; a type with entities (`by`, `from`).
    cool_down(&mut server, 1);
    server.run("damage Alex 2 minecraft:explosion at 3 -60 3");
    assert_eq!(server.only_key(), "commands.damage.success");
    let event = decoded::<DamageEvent>(&bravo).pop().unwrap();
    assert!(event.source_position.is_some());
    assert_eq!(event.source_cause_id.0, None);
    cool_down(&mut server, 1);
    server.run("damage Alex 1 minecraft:player_attack by Bravo");
    assert_eq!(server.only_key(), "commands.damage.success");
    let bravo_id = server.state.players[&2].entity_id();
    let event = decoded::<DamageEvent>(&bravo).pop().unwrap();
    assert_eq!(event.source_cause_id.0, Some(bravo_id));
    assert_eq!(event.source_direct_id.0, Some(bravo_id));
    cool_down(&mut server, 1);
    server.run("damage Alex 1 minecraft:arrow by Bravo from Alex");
    assert_eq!(server.only_key(), "commands.damage.success");
    let alex_id = server.state.players[&1].entity_id();
    let event = decoded::<DamageEvent>(&bravo).pop().unwrap();
    assert_eq!(event.source_cause_id.0, Some(alex_id));
    assert_eq!(event.source_direct_id.0, Some(bravo_id));
    // Creative players are invulnerable to ordinary damage.
    server.run("gamemode creative");
    server.chats();
    cool_down(&mut server, 1);
    server.run("damage Alex 5");
    assert_eq!(server.only_key(), "commands.damage.invulnerable");
    // A lethal hit kills (the death follows the pipeline).
    server.run("gamemode survival");
    server.chats();
    cool_down(&mut server, 1);
    server.run("damage Alex 100");
    assert!(server.state.players[&1].living().dead);
}

/// S21 (W5 living suite): a hurt with knockback reaches the victim's trackers twice at the next
/// tracker pass (the knockback's `hasImpulse` and the hurt mark) and the victim once. The
/// players stand apart: overlapping ones push each other after the travel, which sends a third
/// motion (M10b FX2, `players_server_travel`; the differential suites pin that against Paper).
#[test]
fn damage_knockback_motion_twice_to_trackers() {
    use plank_protocol::packets::play::SetEntityMotion;

    use super::super::kill::tests::tick;

    use plank_types::Vec3;

    let (mut server, bravo) = two();
    server
        .state
        .players
        .get_mut(&1)
        .unwrap()
        .teleport_relative(Vec3::new(5.0, 0.0, 0.0));
    tick(&mut server);
    clear(&bravo);
    clear(&server.alex);
    server.run("damage Alex 2 minecraft:player_attack by Bravo");
    server.chats();
    tick(&mut server);
    let alex_id = server.state.players[&1].entity_id();
    let seen: Vec<SetEntityMotion> = decoded::<SetEntityMotion>(&bravo)
        .into_iter()
        .filter(|m| m.entity_id.0 == alex_id)
        .collect();
    assert_eq!(seen.len(), 2, "{seen:?}");
    let own: Vec<SetEntityMotion> = decoded::<SetEntityMotion>(&server.alex)
        .into_iter()
        .filter(|m| m.entity_id.0 == alex_id)
        .collect();
    assert_eq!(own.len(), 1, "{own:?}");
}
