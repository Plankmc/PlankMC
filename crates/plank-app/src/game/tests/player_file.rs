//! The player file's flags on the live player, the data a command reads of a player, and the
//! keys and attributes a save writes (`differential_player_file` compares them with Paper).

use plank_data::GameVersion;
use plank_nbt::{Compound, Tag};
use plank_protocol::packets::play::{ChatCommand, SetCarriedItem, SetEntityData};
use plank_protocol::types::BoundedString;
use plank_types::GameProfile;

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

/// Kills and respawns the player on connection 1.
fn die_and_respawn(state: &mut ServerState, storage: &MemoryStorage, channel: &Channel) {
    console(state, "kill Alex");
    state.tick(Instant::now());
    pump(state, storage, channel);
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::ClientCommand(play::ClientCommand {
                action: play::ClientCommandAction::PerformRespawn,
            }),
        },
        Instant::now(),
    );
    // The respawn waits for the chunks of its place.
    for _ in 0..100 {
        if !state.players[&1].is_dead() {
            break;
        }
        state.tick(Instant::now());
        pump(state, storage, channel);
    }
    assert!(!state.players[&1].is_dead(), "respawned");
}

/// `resetPlayerState`: the air after a respawn is the player's own maximum.
#[test]
fn a_respawn_keeps_the_maximum_air() {
    for maximum in [600, 100] {
        let (mut state, storage, rx) = state(2);
        let raw = Compound::new().with("Bukkit.MaxAirSupply", maximum);
        join_with_raw(&mut state, &storage, &rx, 1, "Alex", raw);
        die_and_respawn(&mut state, &storage, &rx);
        let living = state.players[&1].living();
        assert_eq!(living.air, maximum);
    }
}

#[test]
fn a_saved_health_that_is_no_number_reads_as_the_maximum() {
    let (mut state, storage, rx) = state(2);
    let raw = Compound::new()
        .with("Bukkit.MaxHealth", 30.0f64)
        .with("Health", f32::NAN);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", raw);
    assert!((state.players[&1].living().health - 30.0).abs() < f32::EPSILON);
}

/// The document `connection`'s player would save.
fn saved(state: &ServerState, connection: ConnectionId, name: &str) -> Compound {
    let save = state.players[&connection].save_request(None).unwrap();
    plank_anvil::player::merge_player(&save, uuid_of(name), 0)
}

/// A player placed from `document` as a load reads it, before any tick.
fn join_document(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    document: &Compound,
) -> Recorder {
    storage.script_player(
        uuid_of("Alex"),
        PlayerLoadResult::Loaded(Box::new(plank_ports::PlayerData {
            stored: plank_anvil::player::extract_stored(document),
            raw: Arc::new(document.clone()),
        })),
    );
    join(state, storage, channel, 1, "Alex")
}

/// A full player written, loaded and written again is the same document, with what the load
/// folds into the player: the maximum health and the team.
#[test]
fn a_saved_player_loads_and_saves_the_same_document() {
    let (mut state, storage, rx) = state(2);
    console(&mut state, "team add red");
    let raw = flagged()
        .with("Bukkit.MaxHealth", 30.0f64)
        .with("Bukkit.MaxAirSupply", 600i32)
        .with("Team", "red")
        .with("FallFlying", true)
        .with("SleepTimer", 50i16)
        .with("Paper.FireOverride", "FALSE")
        .with(
            "post_effects",
            Tag::List(vec![Tag::String("minecraft:creeper".to_owned())]),
        );
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", raw);
    console(&mut state, "give Alex minecraft:stone 3");
    console(
        &mut state,
        "item replace entity Alex armor.head with minecraft:iron_helmet",
    );
    console(
        &mut state,
        "item replace entity Alex enderchest.0 with minecraft:dirt",
    );
    console(&mut state, "recipe give Alex minecraft:beacon");
    console(&mut state, "effect give Alex minecraft:speed infinite 1");
    console(&mut state, "xp add Alex 5 levels");
    console(&mut state, "tag Alex add kept");
    console(&mut state, "spawnpoint Alex 5 -60 5");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    let first = saved(&state, 1, "Alex");

    let (mut again, storage, rx) = self::state(2);
    console(&mut again, "team add red");
    join_document(&mut again, &storage, &rx, &first);
    let second = saved(&again, 1, "Alex");

    let keys = |doc: &Compound| {
        let mut keys: Vec<String> = doc.iter().map(|(key, _)| key.to_string()).collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&second), keys(&first));
    for (key, value) in first.iter() {
        let key: &str = key;
        // The time of the save; `OnGround` follows the load's own placement.
        if !matches!(key, "bukkit" | "Paper") {
            assert_eq!(second.get(key), Some(value), "{key}");
        }
    }
    assert!((again.players[&1].living().max_health() - 30.0).abs() < f32::EPSILON);
    // The consumed team left the file and lives in the scoreboard, under the UUID.
    assert!(!first.contains_key("Team"));
    let team = state.scoreboard.board.team("red").unwrap();
    assert!(
        team.players
            .contains(&uuid_of("Alex").hyphenated().to_string())
    );
}

#[test]
fn a_load_reads_the_glide_the_sleep_counter_and_the_post_effects() {
    let (mut state, storage, rx) = state(2);
    let raw = Compound::new()
        .with("FallFlying", true)
        .with("SleepTimer", 50i16)
        .with(
            "post_effects",
            Tag::List(vec![Tag::String("minecraft:creeper".to_owned())]),
        );
    let client = join_document(&mut state, &storage, &rx, &raw);
    assert!(state.players[&1].living().fall_flying);
    assert_eq!(saved(&state, 1, "Alex").short("SleepTimer"), Some(50));
    let effects: Vec<Vec<String>> = decoded::<play::PostEffects>(&client)
        .into_iter()
        .map(|packet| packet.effects.iter().map(ToString::to_string).collect())
        .collect();
    assert_eq!(effects, [vec!["minecraft:creeper".to_owned()]]);
}

/// `Paper.FireOverride` `FALSE` hides the flames of a burning player and is written back.
#[test]
fn a_visual_fire_override_hides_the_fire() {
    let (mut state, storage, rx) = state(2);
    let raw = Compound::new()
        .with("Fire", 200i16)
        .with("Invulnerable", true)
        .with("Paper.FireOverride", "FALSE");
    let alex = join_with_raw(&mut state, &storage, &rx, 1, "Alex", raw);
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let id = state.players[&1].entity_id();
    let burning = decoded::<SetEntityData>(&alex)
        .into_iter()
        .filter(|data| data.entity_id.0 == id)
        .flat_map(|data| data.items)
        .filter(|item| item.index == 0)
        .any(|item| format!("{:?}", item.value) == "Byte(1)");
    assert!(!burning);
    let doc = saved(&state, 1, "Alex");
    assert_eq!(doc.string("Paper.FireOverride"), Some("FALSE"));
}

/// How many sounds Alex hears for `command` in 26.4.
fn sounds_of_26_4(silent: bool, command: &str) -> usize {
    let (mut state, storage, rx) = state(2);
    let raw = Compound::new().with("Silent", silent);
    let alex = join_with_raw(&mut state, &storage, &rx, 1, "Alex", raw);
    let before = decoded::<play::Sound>(&alex).len();
    plank_data::game_data::with_version(GameVersion::V26_4, || {
        console(&mut state, command);
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    });
    decoded::<play::Sound>(&alex).len() - before
}

/// Both player ports (the living one behind `/damage`, the command one behind `/effect`)
/// answer the one silence question.
#[test]
fn a_silent_players_ports_mute_the_26_4_sounds() {
    for command in [
        "damage Alex 1 minecraft:thorns",
        "effect give Alex minecraft:bad_omen 100",
    ] {
        assert_eq!(sounds_of_26_4(false, command), 1, "{command}");
        assert_eq!(sounds_of_26_4(true, command), 0, "{command}");
    }
}

/// A player's document is built for a suggestion only when a selector reads it, once per
/// player.
#[test]
fn suggestions_build_no_player_document_they_do_not_read() {
    use crate::game::player::document_builds;
    use plank_protocol::packets::play::command::CommandSuggestion;

    let (mut state, storage, rx) = state(2);
    state
        .admin
        .op(plank_ports::NameAndId::of(&GameProfile::offline("Alex")));
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", Compound::new());
    for (connection, name) in [(2, "Bob"), (3, "Cleo"), (4, "Dan")] {
        join_with_raw(&mut state, &storage, &rx, connection, name, Compound::new());
    }
    let mut request = |id: i32, text: &str| {
        let before = document_builds();
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::CommandSuggestion(CommandSuggestion {
                    id: VarInt(id),
                    command: BoundedString(text.to_owned()),
                }),
            },
            Instant::now(),
        );
        state.tick(Instant::now());
        document_builds() - before
    };
    assert_eq!(request(1, "/tp "), 0);
    assert_eq!(request(2, "/tag Alex remove "), 0);
    assert_eq!(request(3, "/tag @a[nbt={Silent:1b}] remove "), 4);
}

/// `attribute ... modifier value get` asks `hasModifier`, which creates no instance; the save
/// has none that nothing else looked up.
#[test]
fn reading_a_modifier_creates_no_attribute_instance() {
    let (mut state, storage, rx) = state(2);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", Compound::new());
    console(
        &mut state,
        "attribute Alex minecraft:attack_damage modifier value get plank:none",
    );
    let data = player_data(&mut state, 1);
    let ids: Vec<&str> = data
        .list("attributes")
        .unwrap()
        .iter()
        .filter_map(|tag| tag.as_compound()?.string("id"))
        .collect();
    assert!(!ids.contains(&"minecraft:attack_damage"), "{ids:?}");
}

/// `PlayerEquipment.isEmpty` also looks at the held stack, so a player holding something and
/// wearing nothing saves an empty `equipment`.
#[test]
fn a_held_stack_alone_writes_an_empty_equipment() {
    let (mut state, storage, rx) = state(2);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", Compound::new());
    assert!(!saved(&state, 1, "Alex").contains_key("equipment"));
    console(
        &mut state,
        "item replace entity Alex weapon.mainhand with minecraft:stone",
    );
    assert_eq!(
        saved(&state, 1, "Alex").compound("equipment"),
        Some(&Compound::new())
    );
}

/// The ground flag of a player who never sent a move is what the server's own travel found
/// (`Entity.move` writes the same `onGround` a client's move does), for a command's data and
/// for the save.
#[test]
fn a_still_player_on_a_floor_is_on_the_ground() {
    let (mut state, storage, rx) = state(2);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", Compound::new());
    // The player's chunks arrive before the floor can be placed.
    for _ in 0..5 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    console(&mut state, "fill 99 69 -32 102 69 -29 minecraft:stone");
    // The stored player of the test stands on the ground already: clear the flag, so that
    // only the server's travel can set it.
    state.players.get_mut(&1).unwrap().ride_tick();
    assert!(!state.players[&1].on_ground());
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    console(
        &mut state,
        "execute as @a[nbt={OnGround:1b}] run tag @s add grounded",
    );
    assert_eq!(state.players[&1].tags(), ["grounded"]);
    assert_eq!(saved(&state, 1, "Alex").boolean("OnGround"), Some(true));
}

/// `Player.tick` clears the ground flag of a spectator at the start of every tick, and a
/// travel with no physics never sets it again, so what the travel found before the change of
/// game mode does not stay.
#[test]
fn a_spectator_over_a_floor_is_not_on_the_ground() {
    let (mut state, storage, rx) = state(2);
    join_with_raw(&mut state, &storage, &rx, 1, "Alex", Compound::new());
    for _ in 0..5 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    console(&mut state, "fill 99 69 -32 102 69 -29 minecraft:stone");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(state.players[&1].facts_on_ground());

    console(&mut state, "gamemode spectator Alex");
    state.tick(Instant::now());
    pump(&mut state, &storage, &rx);
    console(
        &mut state,
        "execute as @a[nbt={OnGround:1b}] run tag @s add grounded",
    );
    assert!(!state.players[&1].facts_on_ground());
    assert!(state.players[&1].tags().is_empty());
    assert_eq!(saved(&state, 1, "Alex").boolean("OnGround"), Some(false));

    console(&mut state, "gamemode survival Alex");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(state.players[&1].facts_on_ground());
}
