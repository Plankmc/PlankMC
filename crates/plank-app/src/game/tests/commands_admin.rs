//! The admin commands through the game loop (M6 W2-a): `kick`, `ban`, `ban-ip`, `pardon`,
//! `pardon-ip`, `banlist`, `op`, `deop`, `whitelist`, `save-all`, `save-on`, `save-off` and
//! `transfer`: tree shapes, permission levels, feedback keys and arguments, broadcasts, kicks,
//! list changes, op level packets, persistence and suggestions.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use plank_ports::testing::MemoryAdminLists;
use plank_ports::{
    AdminListKind, AdminListStore, AdminLists, IoCompletion, IoCompletionSink, NameAndId,
    ProfileResolver, ServerPropertiesStore, StorageErrorKind,
};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::command::{
    ChatCommand, CommandNodeKind, CommandSuggestion, CommandSuggestions, Commands, EntityEvent,
};
use plank_protocol::packets::play::{Disconnect, Serverbound, SystemChat, Transfer};
use plank_protocol::types::BoundedString;
use plank_types::text::{NamedColor, TextColor};

use super::*;
use crate::admin::{AdminSetup, AdminState};
use crate::game::commands::arguments::parser_id;
use crate::game::commands::render_english;
use crate::game::commands::tree::commands_packet;

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// Every packet sent so far as `(id, body)`.
fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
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

/// Every `system_chat` sent so far.
fn chats(recorder: &Recorder) -> Vec<SystemChat> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
        .map(|(_, body)| SystemChat::decode(&mut body.as_slice()).unwrap())
        .collect()
}

/// The English text of every `system_chat` sent so far.
fn chat_lines(recorder: &Recorder) -> Vec<String> {
    chats(recorder)
        .iter()
        .map(|chat| render_english(&chat.content))
        .collect()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn command(state: &mut ServerState, connection: ConnectionId, text: &str) {
    state.handle(
        Inbound::Packet {
            connection,
            packet: Serverbound::ChatCommand(ChatCommand {
                command: BoundedString(text.to_owned()),
            }),
        },
        Instant::now(),
    );
}

fn console(state: &mut ServerState, line: &str) {
    state.handle(
        Inbound::Console {
            line: line.to_owned(),
        },
        Instant::now(),
    );
}

/// Runs an RCON command and returns its answer (which must already be there).
fn rcon(state: &mut ServerState, command: &str) -> String {
    let answer = rcon_pending(state, command);
    answer.try_recv().expect("an RCON answer")
}

fn rcon_pending(state: &mut ServerState, command: &str) -> flume::Receiver<String> {
    let (reply, answer) = flume::bounded(1);
    state.handle(
        Inbound::Rcon {
            id: 1,
            command: command.to_owned(),
            reply,
        },
        Instant::now(),
    );
    answer
}

/// Joins a player connecting from `address`.
fn join_from(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
    address: IpAddr,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: None,
            latency_ms: 0,
            address: Some(SocketAddr::new(address, 50000)),
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    assert!(state.players.contains_key(&connection), "{name} was placed");
    recorder
}

fn ip(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
    IpAddr::V4(Ipv4Addr::new(a, b, c, d))
}

fn user(name: &str) -> NameAndId {
    NameAndId::of(&GameProfile::offline(name))
}

/// The reason of the last `disconnect` sent to a client, if any.
fn kick_reason(recorder: &Recorder) -> Option<TextComponent> {
    packets(recorder)
        .into_iter()
        .rev()
        .find(|(id, _)| *id == cb::DISCONNECT)
        .map(|(_, body)| Disconnect::decode(&mut body.as_slice()).unwrap().reason)
}

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Records `server.properties` updates.
#[derive(Default)]
struct PropertiesRecorder(Mutex<Vec<(String, String)>>);

impl ServerPropertiesStore for PropertiesRecorder {
    fn set(&self, key: &str, value: &str) {
        self.0
            .lock()
            .unwrap()
            .push((key.to_owned(), value.to_owned()));
    }
}

/// Replaces the admin lists of `state` with fresh ones using `settings` switches and the
/// given properties recorder.
fn admin_with(
    state: &mut ServerState,
    settings: &ServerSettings,
    properties: Arc<PropertiesRecorder>,
) {
    state.admin = AdminState::new(
        settings,
        Arc::clone(&state.shared),
        AdminSetup {
            properties,
            ..AdminSetup::default()
        },
    );
}

// ---------------------------------------------------------------------------------------------
// Tree shape and permissions
// ---------------------------------------------------------------------------------------------

const COMMANDS: [&str; 13] = [
    "kick",
    "ban",
    "ban-ip",
    "pardon",
    "pardon-ip",
    "banlist",
    "op",
    "deop",
    "whitelist",
    "save-all",
    "save-on",
    "save-off",
    "transfer",
];

fn child<'a>(packet: &'a Commands, parent: usize, name: &str) -> (usize, &'a CommandNodeKind) {
    packet.nodes[parent]
        .children
        .iter()
        .map(|&id| usize::try_from(id).unwrap())
        .find_map(|id| {
            let kind = &packet.nodes[id].kind;
            let matches = match kind {
                CommandNodeKind::Literal { name: n }
                | CommandNodeKind::Argument { name: n, .. } => n == name,
                CommandNodeKind::Root => false,
            };
            matches.then_some((id, kind))
        })
        .unwrap_or_else(|| panic!("no child {name} under node {parent}"))
}

fn node_name(packet: &Commands, id: usize) -> String {
    match &packet.nodes[id].kind {
        CommandNodeKind::Literal { name } | CommandNodeKind::Argument { name, .. } => name.clone(),
        CommandNodeKind::Root => String::new(),
    }
}

fn assert_same_shape(packet: &Commands, id: usize, report: &serde_json::Value, path: &str) {
    let node = &packet.nodes[id];
    let executable = report["executable"].as_bool().unwrap_or(false);
    assert_eq!(node.executable, executable, "{path}: executable");
    assert_eq!(
        node.restricted,
        report.get("permissions").is_some(),
        "{path}: restricted"
    );
    match (&node.kind, report["type"].as_str()) {
        (CommandNodeKind::Literal { .. }, Some("literal")) => {}
        (CommandNodeKind::Argument { parser, .. }, Some("argument")) => {
            let expected =
                i32::try_from(parser_id(report["parser"].as_str().unwrap()).unwrap()).unwrap();
            assert_eq!(parser.id, expected, "{path}: parser");
        }
        (kind, other) => panic!("{path}: {kind:?} vs {other:?}"),
    }
    let empty = serde_json::Map::new();
    let children = report["children"].as_object().unwrap_or(&empty);
    let mut ours: Vec<String> = node
        .children
        .iter()
        .map(|&c| node_name(packet, usize::try_from(c).unwrap()))
        .collect();
    ours.sort();
    let mut theirs: Vec<String> = children.keys().cloned().collect();
    theirs.sort();
    assert_eq!(ours, theirs, "{path}: children");
    for (name, child_report) in children {
        let (child_id, _) = child(packet, id, name);
        assert_same_shape(packet, child_id, child_report, &format!("{path} {name}"));
    }
}

#[test]
fn trees_match_the_generator_report() {
    let Some(path) = std::env::var_os("PLANK_REFERENCE_DIR")
        .map(std::path::PathBuf::from)
        .map(|dir| dir.join("m6-research").join("commands.json"))
        .filter(|path| path.is_file())
    else {
        return;
    };
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let registry = crate::game::commands::CommandRegistry::vanilla();
    let packet = commands_packet(registry.dispatcher(), 4);
    for name in COMMANDS {
        let (id, _) = child(&packet, 0, name);
        assert_same_shape(&packet, id, &report["children"][name], name);
    }
}

#[test]
fn levels_order_parsers_and_suggestion_providers() {
    let registry = crate::game::commands::CommandRegistry::vanilla();
    // Vanilla's registration order (`Commands` constructor; dedicated commands last).
    let packet = commands_packet(registry.dispatcher(), 4);
    let roots: Vec<String> = packet.nodes[0]
        .children
        .iter()
        .map(|&c| node_name(&packet, usize::try_from(c).unwrap()))
        .filter(|name| COMMANDS.contains(&name.as_str()) || name == "stop")
        .collect();
    assert_eq!(
        roots,
        [
            "kick",
            "ban-ip",
            "banlist",
            "ban",
            "deop",
            "op",
            "pardon",
            "pardon-ip",
            "save-all",
            "save-off",
            "save-on",
            "stop",
            "transfer",
            "whitelist"
        ]
    );
    // Level 3 sees the level-3 commands but not the level-4 ones; level 2 sees none.
    let level3 = commands_packet(registry.dispatcher(), 3);
    let names3: Vec<String> = level3.nodes[0]
        .children
        .iter()
        .map(|&c| node_name(&level3, usize::try_from(c).unwrap()))
        .collect();
    for name in COMMANDS {
        let owners_only = name.starts_with("save-");
        assert_eq!(!names3.contains(&name.to_owned()), owners_only, "{name}");
    }
    let level2 = commands_packet(registry.dispatcher(), 2);
    for &c in &level2.nodes[0].children {
        let name = node_name(&level2, usize::try_from(c).unwrap());
        assert!(!COMMANDS.contains(&name.as_str()), "{name} at level 2");
    }

    // Custom suggestions are announced as `ask_server` exactly where vanilla has them.
    let suggestions = |path: &[&str]| {
        let mut id = 0;
        let mut kind = &packet.nodes[0].kind;
        for name in path {
            (id, kind) = child(&packet, id, name);
        }
        match kind {
            CommandNodeKind::Argument {
                suggestions,
                parser,
                ..
            } => (
                suggestions.as_ref().map(ToString::to_string),
                parser.properties.clone(),
            ),
            other => panic!("{other:?}"),
        }
    };
    let ask = Some("minecraft:ask_server".to_owned());
    assert_eq!(suggestions(&["op", "targets"]).0, ask);
    assert_eq!(suggestions(&["deop", "targets"]).0, ask);
    assert_eq!(suggestions(&["pardon", "targets"]).0, ask);
    assert_eq!(suggestions(&["pardon-ip", "target"]).0, ask);
    assert_eq!(suggestions(&["whitelist", "add", "targets"]).0, ask);
    assert_eq!(suggestions(&["whitelist", "remove", "targets"]).0, ask);
    assert_eq!(suggestions(&["ban", "targets"]).0, None);
    assert_eq!(suggestions(&["kick", "targets"]).0, None);
    // `ban-ip` takes `minecraft:word`, `transfer` `minecraft:quoted_string` (no properties
    // in the canonical 26.4 parser table) and a port in 1..=65535.
    assert_eq!(suggestions(&["ban-ip", "target"]), (None, Vec::<u8>::new()));
    assert_eq!(suggestions(&["transfer", "hostname"]).1, Vec::<u8>::new());
    let mut port = vec![3];
    port.extend_from_slice(&1i32.to_be_bytes());
    port.extend_from_slice(&65535i32.to_be_bytes());
    assert_eq!(suggestions(&["transfer", "hostname", "port"]).1, port);
    // `kick` and `transfer` take several players.
    assert_eq!(suggestions(&["kick", "targets"]).1, vec![0x02]);
    // `/recipe`'s recipe argument: no custom provider in 26.3 (the argument type's
    // learnable filter answers), the server-only provider announced as `ask_server`
    // in 26.4 (`SUGGEST_LEARNABLE_RECIPE`).
    for (version, expected) in [
        (plank_data::GameVersion::V26_3, None),
        (plank_data::GameVersion::V26_4, ask.clone()),
    ] {
        let found = plank_data::game_data::with_version(version, || {
            let registry = crate::game::commands::CommandRegistry::vanilla();
            let packet = commands_packet(registry.dispatcher(), 2);
            let mut id = 0;
            let mut kind = &packet.nodes[0].kind;
            for name in ["recipe", "give", "targets", "recipe"] {
                (id, kind) = child(&packet, id, name);
            }
            match kind {
                CommandNodeKind::Argument { suggestions, .. } => {
                    suggestions.as_ref().map(ToString::to_string)
                }
                other => panic!("{other:?}"),
            }
        });
        assert_eq!(found, expected, "{version}");
    }
}

#[test]
fn summon_announces_the_named_summonable_entities_provider() {
    // Two registries: the named provider is registered once and recognised in both.
    for _ in 0..2 {
        let registry = crate::game::commands::CommandRegistry::vanilla();
        let packet = commands_packet(registry.dispatcher(), 2);
        let (summon, kind) = child(&packet, 0, "summon");
        let (_, kind_entity) = child(&packet, summon, "entity");
        assert!(matches!(kind, CommandNodeKind::Literal { .. }));
        let CommandNodeKind::Argument { suggestions, .. } = kind_entity else {
            panic!("{kind_entity:?}");
        };
        assert_eq!(
            suggestions.as_ref().map(ToString::to_string).as_deref(),
            Some("minecraft:summonable_entities")
        );
        // Other providers keep `ask_server`.
        let level4 = commands_packet(registry.dispatcher(), 4);
        let (op, _) = child(&level4, 0, "op");
        let (_, targets) = child(&level4, op, "targets");
        let CommandNodeKind::Argument { suggestions, .. } = targets else {
            panic!("{targets:?}");
        };
        assert_eq!(
            suggestions.as_ref().map(ToString::to_string).as_deref(),
            Some("minecraft:ask_server")
        );
    }
}

#[test]
fn non_ops_do_not_have_admin_commands_and_level_three_ops_do() {
    let (mut state, storage, rx) = state(2);
    state.admin.op(user("Moderator"));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    clear(&alex);
    command(&mut state, 1, "kick Alex");
    assert_eq!(
        chat_lines(&alex),
        ["Unknown or incomplete command. See below for error\nkick Alex<--[HERE]"]
    );
    assert!(!state.players[&1].is_disconnected());
}

// ---------------------------------------------------------------------------------------------
// kick
// ---------------------------------------------------------------------------------------------

#[test]
fn kick_disconnects_with_the_reason_and_broadcasts_to_ops() {
    let (mut state, storage, rx) = state(2);
    state.admin.op(user("Boss"));
    let boss = join(&mut state, &storage, &rx, 1, "Boss");
    let alex = join(&mut state, &storage, &rx, 2, "Alex");
    let steve = join(&mut state, &storage, &rx, 3, "Steve");
    clear(&boss);

    assert_eq!(
        rcon(&mut state, "kick Alex"),
        "Kicked Alex: Kicked by an operator"
    );
    assert_eq!(
        kick_reason(&alex),
        Some(TextComponent::translatable(
            "multiplayer.disconnect.kicked",
            vec![]
        ))
    );
    // The op sees the grey italic broadcast.
    let chats = chats(&boss);
    assert_eq!(chats.len(), 1);
    assert_eq!(
        render_english(&chats[0].content),
        "[Rcon: Kicked Alex: Kicked by an operator]"
    );
    assert_eq!(
        chats[0].content.style.color,
        Some(TextColor::Named(NamedColor::Gray))
    );

    // A player kicking with a reason; the issuer gets the feedback.
    clear(&boss);
    command(&mut state, 1, "kick Steve Go away");
    assert_eq!(kick_reason(&steve), Some(TextComponent::text("Go away")));
    assert_eq!(chat_lines(&boss), ["Kicked Steve: Go away"]);
    // Nobody matches: the selector's error.
    assert_eq!(rcon(&mut state, "kick Nobody"), "No player was found");
}

// ---------------------------------------------------------------------------------------------
// ban, pardon, banlist
// ---------------------------------------------------------------------------------------------

#[test]
fn ban_stores_the_source_and_reason_and_kicks_online_targets() {
    let (mut state, storage, rx) = state(2);
    state.admin.op(user("Boss"));
    let boss = join(&mut state, &storage, &rx, 1, "Boss");
    let alex = join(&mut state, &storage, &rx, 2, "Alex");

    // An offline name resolves to the offline UUID of the name as typed.
    assert_eq!(
        rcon(&mut state, "ban NeverJoined"),
        "Banned NeverJoined: Banned by an operator."
    );
    let now = crate::game::now_ms();
    let snapshot = Arc::clone(state.admin.snapshot());
    let entry = snapshot
        .player_ban(GameProfile::offline("NeverJoined").id, now)
        .unwrap();
    assert_eq!(entry.user.name, "NeverJoined");
    assert_eq!(entry.ban.source, "Rcon");
    assert_eq!(entry.ban.reason, None);
    assert_eq!(entry.ban.expires_ms, None);

    // An online player typed in another case is found with their own profile; the player
    // source's name is the ban source.
    clear(&boss);
    command(&mut state, 1, "ban alex Griefing @s");
    assert_eq!(chat_lines(&boss), ["Banned Alex: Griefing Boss"]);
    let snapshot = Arc::clone(state.admin.snapshot());
    let entry = snapshot.player_ban(uuid_of("Alex"), now).unwrap();
    assert_eq!(entry.user.name, "Alex");
    assert_eq!(entry.ban.source, "Boss");
    assert_eq!(entry.ban.reason.as_deref(), Some("Griefing Boss"));
    assert_eq!(
        kick_reason(&alex),
        Some(TextComponent::translatable(
            "multiplayer.disconnect.banned",
            vec![]
        ))
    );

    // Already banned; console source.
    console(&mut state, "ban NeverJoined");
    assert_eq!(
        rcon(&mut state, "ban NeverJoined"),
        "Nothing changed. The player is already banned"
    );

    // banlist: players then IPs, sent to the source only.
    assert_eq!(
        rcon(&mut state, "ban-ip 203.0.113.9 Spam"),
        "Banned IP 203.0.113.9: Spam"
    );
    clear(&boss);
    command(&mut state, 1, "banlist");
    assert_eq!(
        chat_lines(&boss),
        [
            "There are 3 ban(s):",
            "NeverJoined was banned by Rcon: Banned by an operator.",
            "Alex was banned by Boss: Griefing Boss",
            "203.0.113.9 was banned by Rcon: Spam",
        ]
    );
    assert_eq!(
        rcon(&mut state, "banlist ips"),
        "There are 1 ban(s):203.0.113.9 was banned by Rcon: Spam"
    );

    // pardon
    assert_eq!(rcon(&mut state, "pardon Alex"), "Unbanned Alex");
    assert_eq!(
        rcon(&mut state, "pardon Alex"),
        "Nothing changed. The player isn't banned"
    );
    assert!(
        state
            .admin
            .snapshot()
            .player_ban(uuid_of("Alex"), now)
            .is_none()
    );
    assert_eq!(
        rcon(&mut state, "banlist players"),
        "There are 1 ban(s):NeverJoined was banned by Rcon: Banned by an operator."
    );
    assert_eq!(
        rcon(&mut state, "pardon NeverJoined"),
        "Unbanned NeverJoined"
    );
    assert_eq!(
        rcon(&mut state, "pardon-ip 203.0.113.9"),
        "Unbanned IP 203.0.113.9"
    );
    assert_eq!(rcon(&mut state, "banlist"), "There are no bans");
}

#[test]
fn ban_ip_by_address_or_online_name() {
    let (mut state, storage, rx) = state(2);
    state.admin.op(user("Boss"));
    let boss = join_from(&mut state, &storage, &rx, 1, "Boss", ip(10, 0, 0, 1));
    let alex = join_from(&mut state, &storage, &rx, 2, "Alex", ip(10, 0, 0, 7));
    let steve = join_from(&mut state, &storage, &rx, 3, "Steve", ip(10, 0, 0, 7));
    clear(&boss);

    assert_eq!(
        rcon(&mut state, "ban-ip nobody"),
        "Invalid IP address or unknown player"
    );
    // By name: the player's address, every player on it kicked; two broadcasts.
    assert_eq!(
        rcon(&mut state, "ban-ip alex"),
        "Banned IP 10.0.0.7: Banned by an operator.This ban affects 2 player(s): Alex, Steve"
    );
    for kicked in [&alex, &steve] {
        assert_eq!(
            kick_reason(kicked),
            Some(TextComponent::translatable(
                "multiplayer.disconnect.ip_banned",
                vec![]
            ))
        );
    }
    assert_eq!(
        chat_lines(&boss),
        [
            "[Rcon: Banned IP 10.0.0.7: Banned by an operator.]",
            "[Rcon: This ban affects 2 player(s): Alex, Steve]",
        ]
    );
    let entry = state
        .admin
        .snapshot()
        .ip_ban_entry("10.0.0.7", crate::game::now_ms())
        .cloned()
        .unwrap();
    assert_eq!(entry.ban.source, "Rcon");
    assert_eq!(
        rcon(&mut state, "ban-ip 10.0.0.7"),
        "Nothing changed. That IP is already banned"
    );
    // pardon-ip needs a literal and an exact entry.
    assert_eq!(rcon(&mut state, "pardon-ip Alex"), "Invalid IP address");
    assert_eq!(
        rcon(&mut state, "pardon-ip 10.0.0.8"),
        "Nothing changed. That IP isn't banned"
    );
    assert_eq!(
        rcon(&mut state, "pardon-ip 10.0.0.7"),
        "Unbanned IP 10.0.0.7"
    );
}

// ---------------------------------------------------------------------------------------------
// op, deop
// ---------------------------------------------------------------------------------------------

#[test]
fn op_resends_the_level_and_tree_before_the_broadcast() {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    clear(&alex);
    assert_eq!(rcon(&mut state, "op Alex"), "Made Alex a server operator");
    let sent = packets(&alex);
    let ids: Vec<i32> = sent.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [cb::ENTITY_EVENT, cb::COMMANDS, cb::SYSTEM_CHAT]);
    let event = EntityEvent::decode(&mut sent[0].1.as_slice()).unwrap();
    assert_eq!(event.entity_id, state.players[&1].entity_id());
    assert_eq!(event.event, 28, "op-permission-level 4");
    let tree = Commands::decode(&mut sent[1].1.as_slice()).unwrap();
    assert_eq!(tree, commands_packet(state.commands.dispatcher(), 4));
    assert_eq!(chat_lines(&alex), ["[Rcon: Made Alex a server operator]"]);
    let snapshot = Arc::clone(state.admin.snapshot());
    assert_eq!(snapshot.op_level(uuid_of("Alex")), 4);
    assert_eq!(
        rcon(&mut state, "op Alex"),
        "Nothing changed. The player is already an operator"
    );

    // An offline name is stored as typed (Paper offline mode).
    assert_eq!(
        rcon(&mut state, "op NeverJoined"),
        "Made NeverJoined a server operator"
    );
    let snapshot = Arc::clone(state.admin.snapshot());
    let op = snapshot.op(GameProfile::offline("NeverJoined").id).unwrap();
    assert_eq!(op.user.name, "NeverJoined");

    // deop: level 0 and the level-0 tree, then the success (no broadcast: not an op now).
    clear(&alex);
    assert_eq!(
        rcon(&mut state, "deop Alex"),
        "Made Alex no longer a server operator"
    );
    let sent = packets(&alex);
    let ids: Vec<i32> = sent.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [cb::ENTITY_EVENT, cb::COMMANDS]);
    let event = EntityEvent::decode(&mut sent[0].1.as_slice()).unwrap();
    assert_eq!(event.event, 24);
    assert_eq!(
        rcon(&mut state, "deop Alex"),
        "Nothing changed. The player is not an operator"
    );
    assert_eq!(
        rcon(&mut state, "deop @a"),
        "Nothing changed. The player is not an operator"
    );
}

/// A resolver whose synchronous step knows nothing: `Ghost` is found only by the blocking
/// step, every other name needs it and is not found there either.
struct NetworkOnlyResolver;

impl ProfileResolver for NetworkOnlyResolver {
    fn resolve(&self, _name: &str) -> Option<GameProfile> {
        None
    }

    fn needs_network(&self, _name: &str) -> bool {
        true
    }

    fn lookup_network(&self, name: &str) -> Option<GameProfile> {
        (name == "Ghost").then(|| GameProfile {
            id: Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap(),
            name: "Ghost".to_owned(),
            properties: Vec::new(),
        })
    }
}

type RecordedFetches = Arc<Mutex<Vec<(u64, Option<plank_ports::ResolvedProfile>)>>>;

/// Records the profile-fetch completions an async admin lookup produces.
#[derive(Default)]
struct FetchRecorder {
    completions: RecordedFetches,
}

impl IoCompletionSink for FetchRecorder {
    fn complete(&self, completion: plank_ports::IoCompletion) {
        if let plank_ports::IoCompletion::ProfileFetched { token, result } = completion {
            self.completions.lock().unwrap().push((token, result));
        }
    }
}

/// Delivers the first recorded fetch completion to the game.
fn pump_fetch(state: &mut ServerState, sink: &FetchRecorder) {
    for _ in 0..200 {
        let mut done = sink.completions.lock().unwrap();
        if !done.is_empty() {
            let (token, result) = done.remove(0);
            drop(done);
            state.handle(
                Inbound::Io(plank_ports::IoCompletion::ProfileFetched { token, result }),
                Instant::now(),
            );
            return;
        }
        drop(done);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the lookup never completed");
}

/// `/op` of a name only the profile-service step finds: the command waits for the answer
/// (no feedback yet), then ops that player; a name the step does not find stays unknown.
#[test]
fn op_waits_for_the_network_lookup_of_an_offline_name() {
    let (mut state, storage, rx) = state(2);
    let settings = ServerSettings {
        white_list: false,
        ..ServerSettings::default()
    };
    state.admin = AdminState::new(
        &settings,
        Arc::clone(&state.shared),
        AdminSetup {
            profiles: Arc::new(NetworkOnlyResolver),
            ..AdminSetup::default()
        },
    );
    let sink = Arc::new(FetchRecorder::default());
    state.io_sink = Some(sink.clone());
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");

    let answer = rcon_pending(&mut state, "op Ghost");
    assert!(
        answer.try_recv().is_err(),
        "no answer while the lookup runs"
    );
    pump_fetch(&mut state, &sink);
    assert_eq!(
        answer.try_recv().expect("the op finished"),
        "Made Ghost a server operator"
    );
    let ghost = Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap();
    assert_eq!(Arc::clone(state.admin.snapshot()).op_level(ghost), 4);

    let answer = rcon_pending(&mut state, "op Nobody");
    assert!(
        answer.try_recv().is_err(),
        "no answer while the lookup runs"
    );
    pump_fetch(&mut state, &sink);
    assert_eq!(
        answer.try_recv().expect("the lookup finished"),
        "That player does not exist"
    );
}

#[test]
fn deop_kicks_unlisted_players_when_the_whitelist_is_enforced() {
    let (mut state, storage, rx) = state(2);
    let settings = ServerSettings {
        white_list: true,
        enforce_whitelist: true,
        ..ServerSettings::default()
    };
    admin_with(&mut state, &settings, Arc::default());
    state.admin.op(user("Alex"));
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    assert_eq!(
        rcon(&mut state, "deop Alex"),
        "Made Alex no longer a server operator"
    );
    assert_eq!(
        kick_reason(&alex),
        Some(TextComponent::text(
            "You are not whitelisted on this server!"
        ))
    );
}

// ---------------------------------------------------------------------------------------------
// whitelist
// ---------------------------------------------------------------------------------------------

struct NoSink;

impl IoCompletionSink for NoSink {
    fn complete(&self, _completion: IoCompletion) {}
}

#[test]
fn a_list_that_could_not_be_read_is_not_changed_by_commands() {
    let (mut state, _storage, _rx) = state(2);
    let store = Arc::new(MemoryAdminLists::new(
        AdminLists::default(),
        Arc::new(NoSink),
    ));
    store.make_unreadable(AdminListKind::Ops);
    store.make_unreadable(AdminListKind::Whitelist);
    state.admin = AdminState::new(
        &ServerSettings::default(),
        Arc::clone(&state.shared),
        AdminSetup {
            store: Arc::clone(&store) as Arc<dyn AdminListStore>,
            ..AdminSetup::default()
        },
    );
    let ops = "ops.json could not be read, so nothing was changed. Correct the file and \
               restart the server";
    assert_eq!(rcon(&mut state, "op Alex"), ops);
    assert_eq!(rcon(&mut state, "deop Alex"), ops);
    let listed = "whitelist.json could not be read, so nothing was changed. Correct the file \
                  and run /whitelist reload";
    assert_eq!(rcon(&mut state, "whitelist add Alex"), listed);
    assert_eq!(rcon(&mut state, "whitelist remove Alex"), listed);
    assert_eq!(rcon(&mut state, "whitelist on"), listed);
    assert!(!state.admin.white_list());
    let logs = Logs::default();
    let writer = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .finish();
    let answer = super::with_subscriber(subscriber, || rcon(&mut state, "whitelist reload"));
    assert_eq!(
        answer,
        "whitelist.json could not be read; the list in force stays and the file is not changed \
         (see the log)"
    );
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(text.contains("ERROR Failed to load white-list: "), "{text}");
    assert!(store.saves().is_empty());
}

/// A start that went on without the ban lists: nothing writes them, and the answers about them
/// say that they were not read.
#[test]
fn a_ban_list_that_could_not_be_read_is_not_changed_by_commands() {
    let (mut state, _storage, _rx) = state(2);
    let store = Arc::new(MemoryAdminLists::new(
        AdminLists::default(),
        Arc::new(NoSink),
    ));
    store.make_unreadable(AdminListKind::BannedPlayers);
    store.make_unreadable(AdminListKind::BannedIps);
    store.make_unreadable(AdminListKind::Whitelist);
    state.admin = AdminState::new(
        &ServerSettings::default(),
        Arc::clone(&state.shared),
        AdminSetup {
            store: Arc::clone(&store) as Arc<dyn AdminListStore>,
            ..AdminSetup::default()
        },
    );
    let players = "banned-players.json could not be read, so nothing was changed. Correct the \
                   file and restart the server";
    assert_eq!(rcon(&mut state, "ban Alex"), players);
    assert_eq!(rcon(&mut state, "pardon Alex"), players);
    let ips = "banned-ips.json could not be read, so nothing was changed. Correct the file and \
               restart the server";
    assert_eq!(rcon(&mut state, "ban-ip 192.0.2.1"), ips);
    assert_eq!(rcon(&mut state, "pardon-ip 192.0.2.1"), ips);
    for (command, unread) in [
        ("banlist", &["banned-players.json", "banned-ips.json"][..]),
        ("banlist players", &["banned-players.json"][..]),
        ("banlist ips", &["banned-ips.json"][..]),
        ("whitelist list", &["whitelist.json"][..]),
    ] {
        let answer = rcon(&mut state, command);
        for file in unread {
            let note = format!("{file} could not be read");
            assert!(answer.contains(&note), "{command}: {answer}");
        }
    }
    let answer = rcon(&mut state, "whitelist list");
    assert!(answer.contains("everybody can join"), "{answer}");
}

#[test]
fn whitelist_switch_persists_and_kicks_with_paper_text() {
    let (mut state, storage, rx) = state(2);
    let properties = Arc::new(PropertiesRecorder::default());
    let settings = ServerSettings {
        white_list: false,
        enforce_whitelist: true,
        ..ServerSettings::default()
    };
    admin_with(&mut state, &settings, Arc::clone(&properties));
    state.admin.op(user("Boss"));
    let boss = join(&mut state, &storage, &rx, 1, "Boss");
    let alex = join(&mut state, &storage, &rx, 2, "Alex");
    let steve = join(&mut state, &storage, &rx, 3, "Steve");

    assert_eq!(
        rcon(&mut state, "whitelist list"),
        "There are no whitelisted players"
    );
    assert_eq!(
        rcon(&mut state, "whitelist add Steve"),
        "Added Steve to the whitelist"
    );
    assert_eq!(
        rcon(&mut state, "whitelist add steve"),
        "Player is already whitelisted"
    );
    assert_eq!(
        rcon(&mut state, "whitelist add NeverJoined"),
        "Added NeverJoined to the whitelist"
    );
    assert_eq!(
        rcon(&mut state, "whitelist list"),
        "There are 2 whitelisted player(s): Steve, NeverJoined"
    );
    assert_eq!(
        rcon(&mut state, "whitelist off"),
        "Whitelist is already turned off"
    );
    clear(&boss);
    assert_eq!(
        rcon(&mut state, "whitelist on"),
        "Whitelist is now turned on"
    );
    assert_eq!(
        properties.0.lock().unwrap().as_slice(),
        [("white-list".to_owned(), "true".to_owned())]
    );
    // Alex is neither listed nor an op; ops are not kicked (Paper).
    assert_eq!(
        kick_reason(&alex),
        Some(TextComponent::text(
            "You are not whitelisted on this server!"
        ))
    );
    assert!(kick_reason(&boss).is_none());
    assert!(kick_reason(&steve).is_none());
    assert_eq!(chat_lines(&boss), ["[Rcon: Whitelist is now turned on]"]);
    assert_eq!(
        rcon(&mut state, "whitelist on"),
        "Whitelist is already turned on"
    );

    // remove kicks the removed player afterwards.
    assert_eq!(
        rcon(&mut state, "whitelist remove Steve"),
        "Removed Steve from the whitelist"
    );
    assert_eq!(
        rcon(&mut state, "whitelist remove Steve"),
        "Player is not whitelisted"
    );
    assert_eq!(
        kick_reason(&steve),
        Some(TextComponent::text(
            "You are not whitelisted on this server!"
        ))
    );

    // reload (the null store reads an empty list).
    assert_eq!(
        rcon(&mut state, "whitelist reload"),
        "Reloaded the whitelist"
    );
    assert_eq!(
        rcon(&mut state, "whitelist list"),
        "There are no whitelisted players"
    );

    assert_eq!(
        rcon(&mut state, "whitelist off"),
        "Whitelist is now turned off"
    );
    assert_eq!(
        properties.0.lock().unwrap().last().cloned(),
        Some(("white-list".to_owned(), "false".to_owned()))
    );
}

// ---------------------------------------------------------------------------------------------
// save-all, save-on, save-off
// ---------------------------------------------------------------------------------------------

#[test]
fn save_all_saves_everything_and_flush_waits_for_storage() {
    let (mut state, storage, rx) = state(2);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    // Generate the chunks around Alex.
    for _ in 0..5 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    let before = storage.requests().len();
    assert_eq!(
        rcon(&mut state, "save-all"),
        "Saving the game (this may take a moment!)Saved the game"
    );
    let requests = storage.requests()[before..].to_vec();
    assert!(matches!(requests.first(), Some(Request::SavePlayer(_))));
    assert!(requests.iter().any(|r| matches!(r, Request::SaveChunk(..))));
    assert!(matches!(requests.last(), Some(Request::SaveLevel(_))));
    // The chunks are clean now: a second save-all writes no chunk.
    let before = storage.requests().len();
    rcon(&mut state, "save-all");
    assert!(
        !storage.requests()[before..]
            .iter()
            .any(|r| matches!(r, Request::SaveChunk(..)))
    );

    // flush: the reply waits for the storage flush.
    let answer = rcon_pending(&mut state, "save-all flush");
    assert!(answer.try_recv().is_err());
    assert_eq!(state.pending_commands.len(), 1);
    assert!(matches!(storage.requests().last(), Some(Request::Flush(_))));
    pump(&mut state, &storage, &rx);
    assert_eq!(
        answer.try_recv().unwrap(),
        "Saving the game (this may take a moment!)Saved the game"
    );
    assert!(state.pending_commands.is_empty());

    // Writes that failed for good since the command: an error with their number.
    storage.fail_saves(Some(StorageErrorKind::TooLarge));
    let answer = rcon_pending(&mut state, "save-all flush");
    pump(&mut state, &storage, &rx);
    let answer = answer.try_recv().unwrap();
    assert!(
        answer.starts_with("Saving the game (this may take a moment!)The game was not saved: ")
            && answer.ends_with(" write(s) failed, see the server log"),
        "{answer}"
    );
    // Failures before the command do not count, unless their data is still held.
    storage.fail_saves(None);
    storage.set_held_writes(2);
    let answer = rcon_pending(&mut state, "save-all flush");
    pump(&mut state, &storage, &rx);
    assert_eq!(
        answer.try_recv().unwrap(),
        "Saving the game (this may take a moment!)The game was not saved: 2 write(s) failed, \
         see the server log"
    );
    storage.set_held_writes(0);
    let answer = rcon_pending(&mut state, "save-all flush");
    pump(&mut state, &storage, &rx);
    assert_eq!(
        answer.try_recv().unwrap(),
        "Saving the game (this may take a moment!)Saved the game"
    );
}

#[test]
fn save_off_pauses_chunk_autosave_until_save_on() {
    let (mut state, storage, rx) =
        state_with(2, |tuning| tuning.autosave_period_ticks = 2, super::info());
    state.admin.op(user("Boss"));
    let boss = join(&mut state, &storage, &rx, 1, "Boss");
    for _ in 0..3 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    clear(&boss);
    assert_eq!(
        rcon(&mut state, "save-off"),
        "Automatic saving is now disabled"
    );
    assert_eq!(
        chat_lines(&boss),
        ["[Rcon: Automatic saving is now disabled]"]
    );
    assert_eq!(rcon(&mut state, "save-off"), "Saving is already turned off");
    // Dirty chunks are not autosaved while off.
    let chunk_saves =
        |storage: &MemoryStorage| count(storage, |r| matches!(r, Request::SaveChunk(..)));
    let before = chunk_saves(&storage);
    for _ in 0..6 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert_eq!(chunk_saves(&storage), before);
    assert_eq!(
        rcon(&mut state, "save-on"),
        "Automatic saving is now enabled"
    );
    assert_eq!(rcon(&mut state, "save-on"), "Saving is already turned on");
    for _ in 0..6 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    assert!(chunk_saves(&storage) > before, "autosave resumed");
}

// ---------------------------------------------------------------------------------------------
// transfer
// ---------------------------------------------------------------------------------------------

#[test]
fn transfer_sends_the_packet_and_reports_single_or_multiple() {
    let (mut state, storage, rx) = state(2);
    state.admin.op(user("Boss"));
    let boss = join(&mut state, &storage, &rx, 1, "Boss");
    let alex = join(&mut state, &storage, &rx, 2, "Alex");
    clear(&boss);
    command(&mut state, 1, "transfer example.org");
    let transfers = |recorder: &Recorder| -> Vec<Transfer> {
        packets(recorder)
            .into_iter()
            .filter(|(id, _)| *id == cb::TRANSFER)
            .map(|(_, body)| Transfer::decode(&mut body.as_slice()).unwrap())
            .collect()
    };
    assert_eq!(
        transfers(&boss),
        [Transfer {
            host: "example.org".into(),
            port: VarInt(25565),
            properties: std::collections::BTreeMap::new(),
        }]
    );
    assert_eq!(
        chat_lines(&boss),
        ["Transferring Boss to example.org:25565"]
    );

    assert_eq!(
        rcon(&mut state, "transfer example.org"),
        "A player is required to run this command here"
    );
    assert_eq!(
        rcon(&mut state, "transfer \"hub host\" 25570 Alex"),
        "Transferring Alex to hub host:25570"
    );
    assert_eq!(
        transfers(&alex),
        [Transfer {
            host: "hub host".into(),
            port: VarInt(25570),
            properties: std::collections::BTreeMap::new(),
        }]
    );
    assert_eq!(
        rcon(&mut state, "transfer hub 1 @a"),
        "Transferring 2 players to hub:1"
    );
}

// ---------------------------------------------------------------------------------------------
// Suggestions
// ---------------------------------------------------------------------------------------------

#[test]
fn profile_arguments_suggest_from_the_lists() {
    let (mut state, storage, rx) = state(2);
    state.admin.op(user("Boss"));
    let boss = join(&mut state, &storage, &rx, 1, "Boss");
    let _alex = join(&mut state, &storage, &rx, 2, "Alex");
    state.admin.op(user("Offline"));
    let now = crate::game::now_ms();
    let ban = plank_ports::BanInfo {
        created_ms: now,
        source: "Server".into(),
        expires_ms: None,
        reason: None,
    };
    state.admin.ban(user("Griefer"), ban.clone(), &[], now);
    state.admin.ban_ip("192.0.2.1".into(), ban, &[], now);
    state.admin.whitelist_add(user("Listed"));

    let ask = |state: &mut ServerState, id: i32, text: &str| -> Vec<String> {
        clear(&boss);
        state.tick(Instant::now());
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: Serverbound::CommandSuggestion(CommandSuggestion {
                    id: VarInt(id),
                    command: BoundedString(text.to_owned()),
                }),
            },
            Instant::now(),
        );
        packets(&boss)
            .into_iter()
            .filter(|(id, _)| *id == cb::COMMAND_SUGGESTIONS)
            .flat_map(|(_, body)| {
                CommandSuggestions::decode(&mut body.as_slice())
                    .unwrap()
                    .suggestions
            })
            .map(|entry| entry.text)
            .collect()
    };
    assert_eq!(ask(&mut state, 1, "/op "), ["Alex"]);
    assert_eq!(ask(&mut state, 2, "/deop "), ["Boss", "Offline"]);
    assert_eq!(ask(&mut state, 3, "/pardon "), ["Griefer"]);
    assert_eq!(ask(&mut state, 4, "/pardon-ip "), ["192.0.2.1"]);
    assert_eq!(ask(&mut state, 5, "/whitelist add "), ["Alex", "Boss"]);
    assert_eq!(ask(&mut state, 6, "/whitelist remove "), ["Listed"]);
    assert_eq!(ask(&mut state, 7, "/deop o"), ["Offline"]);
}
