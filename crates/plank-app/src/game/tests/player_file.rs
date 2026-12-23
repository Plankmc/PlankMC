//! The player file's flags on the live player, the data a command reads of a player, and the
//! keys and attributes a save writes (`differential_player_file` compares them with Paper).

use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play::{ChatCommand, SetCarriedItem, SetEntityData};
use plank_protocol::types::BoundedString;

use super::*;
use crate::game::commands::builtin::data::player_data;

/// A survival player whose file holds `raw`, loaded and ready to be hurt.
fn join_with_raw(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
    raw: Compound,
) -> Recorder {
    let mut stored = stored_player();
    stored.game_type = Some(0);
    stored.previous_game_type = None;
    stored.abilities = plank_ports::StoredAbilities::default();
    stored.health = None;
    storage.script_player(
        uuid_of(name),
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored,
            raw: Arc::new(raw),
        })),
    );
    let recorder = join(state, storage, channel, connection, name);
    let at = state.players[&connection].pos();
    for packet in [
        play::Serverbound::AcceptTeleportation(play::AcceptTeleportation {
            teleport_id: VarInt(1),
            x: at.x,
            y: at.y,
            z: at.z,
            yaw: 90.0,
            pitch: 20.0,
        }),
        play::Serverbound::PlayerLoaded(play::PlayerLoaded),
    ] {
        state.handle(Inbound::Packet { connection, packet }, Instant::now());
    }
    state.tick(Instant::now());
    pump(state, storage, channel);
    recorder
}

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

fn flagged() -> Compound {
    Compound::new()
        .with("Invulnerable", true)
        .with("CustomName", "Flagged")
        .with("CustomNameVisible", true)
        .with("Silent", true)
        .with("NoGravity", true)
        .with("Glowing", true)
}

#[test]
fn an_invulnerable_player_takes_only_what_bypasses_the_flag() {
    let (mut state, storage, rx) = state(2);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", flagged());
    console(&mut state, "damage Alex 3 minecraft:cactus");
    assert!((state.players[&1].living().health - 20.0).abs() < f32::EPSILON);
    console(&mut state, "damage Alex 3 minecraft:out_of_world");
    assert!((state.players[&1].living().health - 17.0).abs() < f32::EPSILON);
}

#[test]
fn the_flags_of_the_file_reach_the_other_players() {
    let (mut state, storage, rx) = state(2);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", flagged());
    let bob = join_with_raw(&mut state, &storage, &rx, 2, "Bob", Compound::new());
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let id = state.players[&1].entity_id();
    let mut seen = std::collections::BTreeMap::new();
    for data in decoded::<SetEntityData>(&bob) {
        if data.entity_id.0 == id {
            for item in data.items {
                seen.insert(item.index, format!("{:?}", item.value));
            }
        }
    }
    assert_eq!(
        seen.get(&0).map(String::as_str),
        Some("Byte(64)"),
        "{seen:?}"
    );
    assert!(
        seen.get(&2).is_some_and(|v| v.contains("Flagged")),
        "{seen:?}"
    );
    for index in 3..=5 {
        assert_eq!(
            seen.get(&index).map(String::as_str),
            Some("Boolean(true)"),
            "{index}: {seen:?}"
        );
    }
}

/// `data get` and `nbt=` read the live player through the writer of the file.
#[test]
fn a_live_players_data_holds_what_its_save_holds() {
    let (mut state, storage, rx) = state(2);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", Compound::new());
    console(&mut state, "gamemode creative Alex");
    console(&mut state, "gamemode survival Alex");
    console(&mut state, "give Alex minecraft:stone 3");
    console(
        &mut state,
        "item replace entity Alex enderchest.0 with minecraft:dirt",
    );
    console(&mut state, "recipe give Alex minecraft:beacon");
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::SetCarriedItem(SetCarriedItem { slot: 2 }),
        },
        Instant::now(),
    );

    let data = player_data(&mut state, 1);
    assert_eq!(data.int("SelectedItemSlot"), Some(2));
    assert_eq!(data.int("previousPlayerGameType"), Some(1));
    assert_eq!(data.list("Inventory").map(<[Tag]>::len), Some(1));
    assert_eq!(data.list("EnderItems").map(<[Tag]>::len), Some(1));
    let recipes = data
        .compound("recipeBook")
        .and_then(|book| book.list("recipes"))
        .unwrap_or_default();
    assert!(recipes.contains(&Tag::String("minecraft:beacon".to_owned())));

    let save = state.players[&1].save_request(None).unwrap();
    let file = plank_anvil::player::merge_player(&save, uuid_of("Alex"), 0);
    for (key, value) in file.iter() {
        let key: &str = key;
        // The two hold the time of the call.
        if !matches!(key, "bukkit" | "Paper") {
            assert_eq!(data.get(key), Some(value), "{key}");
        }
    }

    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::ChatCommand(ChatCommand {
                command: BoundedString("list".to_owned()),
            }),
        },
        Instant::now(),
    );
    console(
        &mut state,
        "tag @a[nbt={SelectedItemSlot:2,Inventory:[{id:\"minecraft:stone\"}]}] add picked",
    );
    assert_eq!(state.players[&1].tags(), ["picked".to_owned()]);
}

/// The keys the official save always writes, and the attribute instances it has: the waypoint
/// range of every player, the two conversions of legacy keys.
#[test]
fn a_save_writes_the_official_keys() {
    let (mut state, storage, rx) = state(2);
    let raw = Compound::new()
        .with("Bukkit.MaxHealth", 30.0f64)
        .with("Bukkit.MaxAirSupply", 600i32)
        .with("Air", 300i16)
        .with("Team", "red");
    console(&mut state, "team add red");
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", raw);
    let data = player_data(&mut state, 1);
    for key in [
        "Invulnerable",
        "FallFlying",
        "SleepTimer",
        "Brain",
        "post_effects",
        "spawn_extra_particles_on_fall",
    ] {
        assert!(data.contains_key(key), "{key}");
    }
    assert!(!data.contains_key("Team"));
    assert!(!data.contains_key("Bukkit.MaxHealth"));
    assert_eq!(data.int("Bukkit.MaxAirSupply"), Some(600));
    assert!((state.players[&1].living().max_health() - 30.0).abs() < f32::EPSILON);
    // The air fills up to Paper's maximum for this player.
    assert!(state.players[&1].living().air > 300);
    let team = state.scoreboard.board.team("red").unwrap();
    assert!(
        team.players
            .contains(&uuid_of("Alex").hyphenated().to_string())
    );
    let ids: Vec<&str> = data
        .list("attributes")
        .unwrap()
        .iter()
        .filter_map(|tag| tag.as_compound()?.string("id"))
        .collect();
    assert!(
        ids.contains(&"minecraft:waypoint_transmit_range"),
        "{ids:?}"
    );
}

/// A `Team` the scoreboard does not have joins nothing, so no save may drop it.
#[test]
fn a_team_that_does_not_exist_keeps_its_key() {
    let (mut state, storage, rx) = state(2);
    let raw = Compound::new().with("Team", "gone");
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", raw);
    assert_eq!(player_data(&mut state, 1).string("Team"), Some("gone"));
}

#[test]
fn a_spectator_carries_the_invisible_flag() {
    let (mut state, storage, rx) = state(2);
    let alex = join_with_raw(&mut state, &storage, &rx, 1, "Alex", Compound::new());
    console(&mut state, "gamemode spectator Alex");
    for _ in 0..2 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let id = state.players[&1].entity_id();
    let flags = decoded::<SetEntityData>(&alex)
        .into_iter()
        .filter(|data| data.entity_id.0 == id)
        .flat_map(|data| data.items)
        .filter(|item| item.index == 0)
        .map(|item| format!("{:?}", item.value))
        .next_back();
    assert_eq!(flags.as_deref(), Some("Byte(32)"));
}
