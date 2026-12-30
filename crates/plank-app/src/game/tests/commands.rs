//! Commands through the game loop (M6 W1-A): the join sequence, player, console and RCON
//! commands, feedback, suggestions, spam and pending commands.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use plank_brigadier::literal;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::command::{
    ChatCommand, CommandSuggestion, CommandSuggestions, Commands, EntityEvent,
};
use plank_protocol::packets::play::{Disconnect, Serverbound, SystemChat};
use plank_protocol::types::BoundedString;
use tracing_subscriber::fmt::MakeWriter;

use super::*;
use crate::game::commands::dispatch::Completion;
use crate::game::commands::{BuilderExt, CommandRegistry, render_english};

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

/// The English text of every `system_chat` sent so far.
fn chat_lines(recorder: &Recorder) -> Vec<String> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
        .map(|(_, body)| {
            let chat = SystemChat::decode(&mut body.as_slice()).unwrap();
            render_english(&chat.content)
        })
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

fn rcon(state: &mut ServerState, command: &str) -> flume::Receiver<String> {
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

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Logs {
    type Writer = Logs;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Runs `body` capturing the console lines it logs.
fn with_logs(body: impl FnOnce()) -> Vec<String> {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .without_time()
        .with_level(false)
        .with_target(false)
        .finish();
    super::with_subscriber(subscriber, body);
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    text.lines().map(|line| line.trim().to_owned()).collect()
}

#[test]
fn the_join_sends_the_op_level_and_the_tree_after_the_held_slot() {
    let (mut state, storage, rx) = state(2);
    let client = join(&mut state, &storage, &rx, 1, "Alex");
    let sent = packets(&client);
    let ids: Vec<i32> = sent.iter().map(|(id, _)| *id).collect();
    // M7 W4-N (spike S7): `update_recipes` sits between the held slot and the op level.
    let held = ids.iter().position(|id| *id == cb::SET_HELD_SLOT).unwrap();
    assert_eq!(ids[held + 1], cb::UPDATE_RECIPES);
    let held = held + 1;
    assert_eq!(ids[held + 1], cb::ENTITY_EVENT);
    assert_eq!(ids[held + 2], cb::COMMANDS);
    let event = EntityEvent::decode(&mut sent[held + 1].1.as_slice()).unwrap();
    let entity_id = state.players[&1].entity_id();
    assert_eq!(
        event,
        EntityEvent {
            entity_id,
            event: 24
        }
    );
    let tree = Commands::decode(&mut sent[held + 2].1.as_slice()).unwrap();
    let expected = crate::game::commands::tree::commands_packet(state.commands.dispatcher(), 0);
    assert_eq!(tree, expected);
}

#[test]
fn list_from_a_player_and_from_the_console() {
    let (mut state, storage, rx) = state(2);
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join(&mut state, &storage, &rx, 2, "Bravo");
    clear(&alpha);
    clear(&bravo);
    let logs = with_logs(|| {
        command(&mut state, 1, "list");
        command(&mut state, 1, "list uuids");
        state.handle(
            Inbound::Console {
                line: "/list".into(),
            },
            Instant::now(),
        );
    });
    let alpha_id = GameProfile::offline("Alpha").id;
    let bravo_id = GameProfile::offline("Bravo").id;
    assert_eq!(
        chat_lines(&alpha),
        [
            "There are 2 of a max of 20 players online: Alpha, Bravo".to_owned(),
            format!(
                "There are 2 of a max of 20 players online: Alpha ({alpha_id}), Bravo ({bravo_id})"
            ),
        ]
    );
    assert!(chat_lines(&bravo).is_empty(), "list is not broadcast");
    assert_eq!(
        logs,
        [
            "Alpha issued server command: /list",
            "Alpha issued server command: /list uuids",
            "System chat: There are 2 of a max of 20 players online: Alpha, Bravo",
        ]
    );
}

#[test]
fn rcon_collects_the_response() {
    let (mut state, _storage, _rx) = state(2);
    let answer = rcon(&mut state, "list");
    assert_eq!(
        answer.try_recv().unwrap(),
        "There are 0 of a max of 20 players online: "
    );
    let answer = rcon(&mut state, "/help list");
    assert_eq!(answer.try_recv().unwrap(), "/list [uuids]");
    let answer = rcon(&mut state, "nope");
    assert_eq!(
        answer.try_recv().unwrap(),
        "Unknown or incomplete command. See below for error\nnope<--[HERE]"
    );
}

#[test]
fn errors_and_permissions_for_players() {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    clear(&alex);
    // `stop` needs level 4: for a non-op it does not exist.
    command(&mut state, 1, "stop");
    command(&mut state, 1, "help nosuch");
    command(&mut state, 1, "help");
    let lines = chat_lines(&alex);
    assert_eq!(
        lines[0],
        "Unknown or incomplete command. See below for error\nstop<--[HERE]"
    );
    assert_eq!(lines[1], "Unknown command or insufficient permissions");
    assert_eq!(
        &lines[2..],
        [
            "/me <action>",
            "/help [<command>]",
            "/list [uuids]",
            "/msg <targets> <message>",
            "/tell -> msg",
            "/w -> msg",
            "/random (value|roll)",
            "/teammsg <message>",
            "/tm -> teammsg",
            "/trigger <objective> [add|set]",
        ]
    );
    // The merged parse error is one red message.
    let first = packets(&alex)
        .into_iter()
        .find(|(id, _)| *id == cb::SYSTEM_CHAT)
        .unwrap();
    let chat = SystemChat::decode(&mut first.1.as_slice()).unwrap();
    assert_eq!(
        chat.content.style.color,
        Some(plank_types::text::TextColor::Named(
            plank_types::text::NamedColor::Red
        ))
    );
}

#[test]
fn console_stop_broadcasts_and_requests_the_stop() {
    let (mut state, _storage, _rx) = state(2);
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    state.shared.stop_handler.set(move || {
        counter.fetch_add(1, AtomicOrdering::SeqCst);
    });
    let logs = with_logs(|| {
        state.handle(
            Inbound::Console {
                line: "stop".into(),
            },
            Instant::now(),
        );
    });
    assert_eq!(logs, ["System chat: Stopping the server"]);
    assert_eq!(calls.load(AtomicOrdering::SeqCst), 1);
    let answer = rcon(&mut state, "stop");
    assert_eq!(answer.try_recv().unwrap(), "Stopping the server");
    assert_eq!(calls.load(AtomicOrdering::SeqCst), 2);
}

#[test]
fn suggestions_are_answered_through_the_queue() {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    clear(&alex);
    let request = |state: &mut ServerState, id: i32, text: &str| {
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
    };
    let answers = |recorder: &Recorder| -> Vec<CommandSuggestions> {
        packets(recorder)
            .into_iter()
            .filter(|(id, _)| *id == cb::COMMAND_SUGGESTIONS)
            .map(|(_, body)| CommandSuggestions::decode(&mut body.as_slice()).unwrap())
            .collect()
    };
    // The first is answered at once; the next two coalesce until the tick.
    request(&mut state, 1, "/he");
    request(&mut state, 2, "/l");
    request(&mut state, 3, "/li");
    assert_eq!(answers(&alex).len(), 1);
    state.tick(Instant::now());
    let got = answers(&alex);
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].id.0, 1);
    assert_eq!(got[0].suggestions[0].text, "help");
    assert_eq!((got[1].id.0, got[1].start.0, got[1].length.0), (3, 1, 2));
    assert_eq!(got[1].suggestions[0].text, "list");
    // Nothing to suggest: no answer (Paper).
    state.tick(Instant::now());
    request(&mut state, 4, "/zzz");
    assert_eq!(answers(&alex).len(), 2);
}

#[test]
fn command_spam_kicks_non_ops() {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    for _ in 0..9 {
        command(&mut state, 1, "list");
    }
    assert!(!state.players[&1].is_disconnected());
    command(&mut state, 1, "list");
    assert!(state.players[&1].is_disconnected());
    let kick = packets(&alex)
        .into_iter()
        .find(|(id, _)| *id == cb::DISCONNECT)
        .unwrap();
    let reason = Disconnect::decode(&mut kick.1.as_slice()).unwrap().reason;
    assert_eq!(
        reason,
        TextComponent::translatable("disconnect.spam", vec![])
    );
}

#[test]
fn command_spam_threshold_from_settings_kicks_at_once() {
    let (mut state, storage, rx) = state_full(
        2,
        |_| {},
        info(),
        |s| {
            s.command_spam_threshold_seconds = 1;
        },
        test_ports(),
    );
    join(&mut state, &storage, &rx, 1, "Alex");
    command(&mut state, 1, "list");
    assert!(
        state.players[&1].is_disconnected(),
        "one command over a 1 s threshold kicks"
    );
}

#[test]
fn configured_command_spam_threshold_kicks() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        let (mut state, storage, rx) = state_full(
            2,
            |_| {},
            info(),
            |settings| {
                settings.command_spam_threshold_seconds = 5;
                settings.game_version = version;
            },
            test_ports(),
        );
        join(&mut state, &storage, &rx, 1, "Alex");
        for _ in 0..4 {
            command(&mut state, 1, "list");
        }
        assert!(
            !state.players[&1].is_disconnected(),
            "{version:?}: four commands are under the threshold"
        );
        command(&mut state, 1, "list");
        assert!(
            state.players[&1].is_disconnected(),
            "{version:?}: the fifth command kicks"
        );
    }
}

#[test]
fn illegal_characters_disconnect() {
    let (mut state, storage, rx) = state(2);
    join(&mut state, &storage, &rx, 1, "Alex");
    command(&mut state, 1, "list\u{a7}");
    assert!(state.players[&1].is_disconnected());
}

#[test]
fn pending_commands_finish_on_completion() {
    let (mut state, _storage, _rx) = state(2);
    let mut registry = CommandRegistry::new();
    let node = literal("wait").runs(&mut registry, |_, exec| {
        exec.success(TextComponent::text("started "), false);
        Ok(exec.pending(|exec, completion: Completion| {
            let value = *completion.downcast::<i32>().unwrap();
            exec.success(TextComponent::text(format!("finished {value}")), false);
            Ok(value.into())
        }))
    });
    registry.register(node);
    registry.finish();
    state.commands = Arc::new(registry);

    let answer = rcon(&mut state, "wait");
    assert!(answer.try_recv().is_err(), "no answer while pending");
    assert_eq!(state.pending_commands.len(), 1);
    state.complete_command(crate::game::commands::PendingToken(1), Box::new(7_i32));
    assert_eq!(answer.try_recv().unwrap(), "started finished 7");
    assert!(state.pending_commands.is_empty());
    // A second completion for the same token is ignored.
    state.complete_command(crate::game::commands::PendingToken(1), Box::new(8_i32));
}

/// A player's command that waited is dropped when they were deopped or left meanwhile, and
/// finishes when nothing changed.
#[test]
fn a_pending_command_asks_for_the_permissions_again() {
    static RAN: AtomicUsize = AtomicUsize::new(0);

    let (mut state, storage, rx) = state(4);
    for (connection, name) in [(1, "Alex"), (2, "Bea"), (3, "Cleo")] {
        join(&mut state, &storage, &rx, connection, name);
        rcon(&mut state, &format!("op {name}"));
    }
    let official = Arc::clone(&state.commands);
    let mut registry = CommandRegistry::new();
    let wait = literal("wait").runs(&mut registry, |_, exec| {
        Ok(exec.pending(|_, _: Completion| {
            RAN.fetch_add(1, AtomicOrdering::SeqCst);
            Ok(1.into())
        }))
    });
    registry.register(wait);
    registry.finish();
    state.commands = Arc::new(registry);
    for connection in 1..=3 {
        command(&mut state, connection, "wait");
    }
    assert_eq!(state.pending_commands.len(), 3);

    state.commands = official;
    rcon(&mut state, "deop Alex");
    rcon(&mut state, "kick Bea");
    let finish = |state: &mut ServerState, token| {
        state.complete_command(crate::game::commands::PendingToken(token), Box::new(()));
        RAN.load(AtomicOrdering::SeqCst)
    };
    assert_eq!(finish(&mut state, 1), 0, "deopped");
    assert_eq!(finish(&mut state, 2), 0, "kicked");
    assert_eq!(finish(&mut state, 3), 1, "nothing changed");
}

/// A command that suspends keeps its execution's quota: the command its continuation
/// dispatches is charged against what the suspended execution had left, not a fresh quota.
#[test]
fn a_pending_continuation_stays_in_its_command_execution() {
    static RAN: AtomicUsize = AtomicUsize::new(0);

    let (mut state, _storage, _rx) = state(2);
    let mut registry = CommandRegistry::new();
    let nested = literal("nested").runs(&mut registry, |_, _| {
        RAN.fetch_add(1, AtomicOrdering::SeqCst);
        Ok(1.into())
    });
    registry.register(nested);
    let wait = literal("wait").runs(&mut registry, |_, exec| {
        let source = exec.source().clone();
        Ok(exec.pending(move |exec, _completion: Completion| {
            exec.state()
                .dispatch_command(source.clone(), "nested", None);
            Ok(1.into())
        }))
    });
    registry.register(wait);
    registry.finish();
    state.commands = Arc::new(registry);

    // One entry: the waiting command uses the whole quota, so the command its continuation
    // dispatches is outside what is left.
    state
        .set_game_rule(
            "max_command_sequence_length",
            crate::game::world_state::game_rules::RuleValue::Int(1),
        )
        .unwrap();
    let _answer = rcon(&mut state, "wait");
    state.complete_command(crate::game::commands::PendingToken(1), Box::new(()));
    assert_eq!(RAN.load(AtomicOrdering::SeqCst), 0);

    // With quota to spare the continuation's command runs.
    state
        .set_game_rule(
            "max_command_sequence_length",
            crate::game::world_state::game_rules::RuleValue::Int(65536),
        )
        .unwrap();
    let _answer = rcon(&mut state, "wait");
    state.complete_command(crate::game::commands::PendingToken(2), Box::new(()));
    assert_eq!(RAN.load(AtomicOrdering::SeqCst), 1);
}

/// The body of the last `id` packet sent to `client`, as the network boundary writes it for a
/// session of `version`.
fn session_body(client: &Recorder, id: i32, version: plank_data::GameVersion) -> Vec<u8> {
    crate::install_protocol_hooks();
    let (_, body) = packets(client)
        .into_iter()
        .rev()
        .find(|(sent, _)| *sent == id)
        .expect("the packet was sent");
    let mut packet = Vec::new();
    plank_protocol::Encode::encode(&VarInt(id), &mut packet).unwrap();
    packet.extend_from_slice(&body);
    let wire = plank_protocol::version::VersionAdapter::new(version)
        .clientbound(plank_protocol::State::Play, &packet)
        .unwrap();
    plank_protocol::frame::split_packet_id(&wire)
        .unwrap()
        .1
        .to_vec()
}

/// The parser names of the registry arguments in the tree a client of `version` receives:
/// 26.3 tells an element that must exist from a bare key, 26.4 has one parser for both.
fn registry_argument_parsers(version: plank_data::GameVersion, expected: [(&str, &str); 5]) {
    use plank_protocol::packets::play::command::CommandNodeKind;
    plank_data::game_data::with_version(version, || {
        let (mut state, storage, rx) = state(2);
        let client = join(&mut state, &storage, &rx, 1, "Alex");
        // The whole tree: an operator's.
        state.handle(
            Inbound::Console {
                line: "op Alex".to_owned(),
            },
            Instant::now(),
        );
        let body = session_body(&client, cb::COMMANDS, version);
        let tree = Commands::decode_for(version, &mut body.as_slice()).unwrap();
        let parser = |path: &str| {
            let mut node = &tree.nodes[usize::try_from(tree.root_index.0).unwrap()];
            for step in path.split(' ') {
                node = node
                    .children
                    .iter()
                    .map(|child| &tree.nodes[usize::try_from(*child).unwrap()])
                    .find(|child| match &child.kind {
                        CommandNodeKind::Literal { name }
                        | CommandNodeKind::Argument { name, .. } => name == step,
                        CommandNodeKind::Root => false,
                    })
                    .unwrap_or_else(|| panic!("no {step} in {path}"));
            }
            let CommandNodeKind::Argument { parser, .. } = &node.kind else {
                panic!("{path} is not an argument");
            };
            plank_data::translation::entry_name(
                "minecraft:command_argument_type",
                version,
                parser.id,
            )
            .unwrap()
        };
        let sent = expected.map(|(path, _)| (path, parser(path)));
        assert_eq!(sent, expected, "{version}");
    });
}

#[test]
fn registry_arguments_keep_their_26_3_parsers() {
    registry_argument_parsers(
        plank_data::GameVersion::V26_3,
        [
            ("summon entity", "minecraft:resource"),
            ("effect give targets effect", "minecraft:resource"),
            ("locate biome biome", "minecraft:resource_or_tag"),
            ("place structure structure", "minecraft:resource_key"),
            (
                "locate structure structure",
                "minecraft:resource_or_tag_key",
            ),
        ],
    );
}

#[test]
fn registry_arguments_use_the_26_4_parsers() {
    registry_argument_parsers(
        plank_data::GameVersion::V26_4,
        [
            ("summon entity", "minecraft:resource"),
            ("effect give targets effect", "minecraft:resource_or_tag"),
            ("locate biome biome", "minecraft:resource_or_tag"),
            ("place structure structure", "minecraft:resource"),
            ("locate structure structure", "minecraft:resource_or_tag"),
        ],
    );
}

/// The statistics packet names blocks, items and entity types by the ids of the client's
/// version.
fn statistics_use_the_session_ids(version: plank_data::GameVersion) {
    use plank_game::stat::{StatKey, StatKind};
    use plank_protocol::packets::play::{AwardStats, ClientCommand, ClientCommandAction};
    plank_data::game_data::with_version(version, || {
        let (mut state, storage, rx) = state(2);
        let client = join(&mut state, &storage, &rx, 1, "Alex");
        let keys = [
            StatKey::new(StatKind::Mined, "minecraft:cactus"),
            StatKey::new(StatKind::Crafted, "minecraft:diamond_pickaxe"),
            StatKey::new(StatKind::Used, "minecraft:diamond_pickaxe"),
            StatKey::new(StatKind::Broken, "minecraft:diamond_pickaxe"),
            StatKey::new(StatKind::PickedUp, "minecraft:diamond_pickaxe"),
            StatKey::new(StatKind::Dropped, "minecraft:diamond_pickaxe"),
            StatKey::new(StatKind::Killed, "minecraft:zombie"),
            StatKey::new(StatKind::KilledBy, "minecraft:zombie"),
            StatKey::new(StatKind::Custom, "minecraft:walk_one_cm"),
        ];
        // An item 26.3 does not have: its statistic is sent in 26.4 mode only.
        let only_26_4 = StatKey::new(StatKind::Used, "minecraft:ice_ball");
        let player = state.players.get_mut(&1).unwrap();
        player.stats_mut().take_dirty();
        for key in keys.iter().chain(std::slice::from_ref(&only_26_4)) {
            player.stats_mut().award(key.clone(), 1);
        }
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: Serverbound::ClientCommand(ClientCommand {
                    action: ClientCommandAction::RequestStats,
                }),
            },
            Instant::now(),
        );
        let body = session_body(&client, cb::AWARD_STATS, version);
        let mut sent: Vec<String> = AwardStats::decode(&mut body.as_slice())
            .unwrap()
            .stats
            .iter()
            .filter_map(|stat| {
                let name = |registry: &str, id: VarInt| {
                    plank_data::translation::entry_name(registry, version, id.0)
                };
                let kind = StatKind::from_name(name("minecraft:stat_type", stat.stat_type)?)?;
                let value = name(kind.value_registry(), stat.value).unwrap_or("an unknown id");
                Some(format!("{} {value}", kind.name()))
            })
            .collect();
        sent.sort();
        let mut expected: Vec<String> = keys
            .iter()
            .map(|key| format!("{} {}", key.kind.name(), key.value))
            .collect();
        if version == plank_data::GameVersion::V26_4 {
            expected.push(format!("{} {}", only_26_4.kind.name(), only_26_4.value));
        }
        expected.sort();
        assert_eq!(sent, expected, "{version}");
        // A 26.4 session's bytes are the packet's own encoding.
        if version == plank_data::GameVersion::V26_4 {
            let raw = packets(&client)
                .into_iter()
                .rev()
                .find(|(sent, _)| *sent == cb::AWARD_STATS)
                .unwrap()
                .1;
            assert_eq!(body, raw, "the 26.4 wire form is the packet's own encoding");
        }
    });
}

#[test]
fn statistics_use_the_26_3_ids() {
    statistics_use_the_session_ids(plank_data::GameVersion::V26_3);
}

#[test]
fn statistics_use_the_26_4_ids() {
    statistics_use_the_session_ids(plank_data::GameVersion::V26_4);
}

/// Runs `command` on the console and returns its answer.
fn console(state: &mut ServerState, command: &str) -> String {
    rcon(state, command).recv().unwrap_or_default()
}

/// Runs `command` with `execute store result` into the `effect` objective and returns the
/// stored result and the command's answer.
fn effect_result(state: &mut ServerState, command: &str) -> (i32, String) {
    let answer = console(
        state,
        &format!("execute store result score #result effect run {command}"),
    );
    let result = state
        .scoreboard
        .board
        .score("effect", "#result")
        .map_or(i32::MIN, |score| score.value);
    (result, answer)
}

/// The result number and the one message of `/effect give` and the clears, in both versions:
/// the tracker counts what really changed, and the single message names the target that did.
#[test]
fn effect_results_and_messages_follow_the_tracker() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut state, storage, rx) = state(2);
            let _boss = join(&mut state, &storage, &rx, 1, "Boss");
            let _alex = join(&mut state, &storage, &rx, 2, "Alex");
            console(&mut state, "scoreboard objectives add effect dummy");

            // One effect on one target.
            console(&mut state, "effect give Boss minecraft:speed 60 0");
            let (result, answer) = effect_result(&mut state, "effect clear Boss minecraft:speed");
            assert_eq!(result, 1, "{version}: one cleared effect");
            assert!(answer.contains("Boss"), "{version}: {answer}");

            // Two targets, one has the effect: the single message names it.
            console(&mut state, "effect give Boss minecraft:speed 60 0");
            let (result, answer) = effect_result(&mut state, "effect clear @a minecraft:speed");
            assert_eq!(result, 1, "{version}: one target changed");
            assert!(answer.contains("Boss"), "{version}: {answer}");
            assert!(!answer.contains("Alex"), "{version}: {answer}");

            // Clear everything, one target changed.
            console(&mut state, "effect give Boss minecraft:speed 60 0");
            let (result, answer) = effect_result(&mut state, "effect clear @a");
            assert_eq!(result, 1, "{version}: one target cleared");
            assert!(answer.contains("Boss"), "{version}: {answer}");
            assert!(!answer.contains("Alex"), "{version}: {answer}");
        });
    }
}

/// A statistic's criteria is a valid objective criteria, in both game versions.
#[test]
fn custom_stat_objective_adds_and_reads() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut state, storage, rx) = state(2);
            let _alex = join(&mut state, &storage, &rx, 1, "Alex");
            let answer = console(
                &mut state,
                "scoreboard objectives add blockedstat minecraft.custom:minecraft.damage_blocked_by_shield",
            );
            assert!(
                state.scoreboard.board.objective("blockedstat").is_some(),
                "{version}: {answer}"
            );
            // Unset: vanilla errors (`commands.scoreboard.players.get.null`).
            let answer = console(&mut state, "scoreboard players get Alex blockedstat");
            assert!(
                answer.contains("Can't get value of blockedstat for Alex; none is set"),
                "{version}: {answer}"
            );
            console(&mut state, "scoreboard players set Alex blockedstat 0");
            let answer = console(&mut state, "scoreboard players get Alex blockedstat");
            assert!(
                answer.contains('0') && answer.contains("[blockedstat]"),
                "{version}: {answer}"
            );
        });
    }
}

/// The score of `holder` in `op`, when it exists.
fn op_score(state: &ServerState, holder: &str) -> Option<i32> {
    state
        .scoreboard
        .board
        .score("op", holder)
        .map(|score| score.value)
}

/// Sets `holder`'s `op` score.
fn set_op_score(state: &mut ServerState, holder: &str, value: i32) {
    console(
        state,
        &format!("scoreboard players set {holder} op {value}"),
    );
}

/// `/scoreboard players operation` follows the official integer rules in both versions:
/// floor division and positive modulo, wrapping arithmetic, the source score created at 0,
/// every source applied in turn, and a refusal on division by zero.
#[test]
fn scoreboard_operation_arithmetic_follows_the_official_rules() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut state, storage, rx) = state(2);
            let _alex = join(&mut state, &storage, &rx, 1, "Alex");
            let _bea = join(&mut state, &storage, &rx, 2, "Bea");
            console(&mut state, "scoreboard objectives add op dummy");

            // `/=` floors and `%=` keeps the divisor's sign.
            set_op_score(&mut state, "#a", -7);
            set_op_score(&mut state, "#b", 2);
            console(&mut state, "scoreboard players operation #a op /= #b op");
            assert_eq!(op_score(&state, "#a"), Some(-4), "{version}: /= floors");
            set_op_score(&mut state, "#a", -7);
            set_op_score(&mut state, "#b", 3);
            console(&mut state, "scoreboard players operation #a op %= #b op");
            assert_eq!(op_score(&state, "#a"), Some(2), "{version}: %= is positive");

            // The official edge values wrap instead of panicking.
            set_op_score(&mut state, "#a", i32::MIN);
            set_op_score(&mut state, "#b", -1);
            console(&mut state, "scoreboard players operation #a op /= #b op");
            assert_eq!(
                op_score(&state, "#a"),
                Some(i32::MIN),
                "{version}: MIN / -1"
            );
            set_op_score(&mut state, "#a", i32::MIN);
            console(&mut state, "scoreboard players operation #a op %= #b op");
            assert_eq!(op_score(&state, "#a"), Some(0), "{version}: MIN % -1");

            // A zero divisor is refused with the official message, and nothing changes.
            set_op_score(&mut state, "#a", 7);
            set_op_score(&mut state, "#b", 0);
            let answer = console(&mut state, "scoreboard players operation #a op /= #b op");
            assert_eq!(
                answer,
                plank_data::lang::get_or_key("arguments.operation.div0"),
                "{version}"
            );
            assert_eq!(op_score(&state, "#a"), Some(7), "{version}: unchanged");

            // `+=`, `-=` and `*=` wrap at 32 bits.
            set_op_score(&mut state, "#a", i32::MAX);
            set_op_score(&mut state, "#b", 1);
            console(&mut state, "scoreboard players operation #a op += #b op");
            assert_eq!(
                op_score(&state, "#a"),
                Some(i32::MIN),
                "{version}: += wraps"
            );
            set_op_score(&mut state, "#a", i32::MIN);
            console(&mut state, "scoreboard players operation #a op -= #b op");
            assert_eq!(
                op_score(&state, "#a"),
                Some(i32::MAX),
                "{version}: -= wraps"
            );
            set_op_score(&mut state, "#a", 65_536);
            set_op_score(&mut state, "#b", 65_536);
            console(&mut state, "scoreboard players operation #a op *= #b op");
            assert_eq!(op_score(&state, "#a"), Some(0), "{version}: *= wraps");
        });
    }
}

/// `/scoreboard players operation` touches every source and wraps the counters in both
/// versions: a missing source score is made at 0, each source of a selector is applied in
/// turn (the max-over-entities idiom), `><` swaps, and `players add`/`remove` and
/// `trigger ... add` wrap at 32 bits.
#[test]
fn scoreboard_operation_sources_and_counters_follow_the_official_rules() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut state, storage, rx) = state(2);
            let _alex = join(&mut state, &storage, &rx, 1, "Alex");
            let _bea = join(&mut state, &storage, &rx, 2, "Bea");
            console(&mut state, "scoreboard objectives add op dummy");

            // A missing source score is made at 0.
            assert_eq!(op_score(&state, "#missing"), None);
            set_op_score(&mut state, "#a", 5);
            console(
                &mut state,
                "scoreboard players operation #a op = #missing op",
            );
            assert_eq!(op_score(&state, "#a"), Some(0));
            assert_eq!(
                op_score(&state, "#missing"),
                Some(0),
                "{version}: the source score is created"
            );

            // Every source is applied: the max over both players.
            set_op_score(&mut state, "#max", 0);
            set_op_score(&mut state, "Alex", 5);
            set_op_score(&mut state, "Bea", 9);
            console(&mut state, "scoreboard players operation #max op > @a op");
            assert_eq!(op_score(&state, "#max"), Some(9), "{version}: every source");

            // `><` swaps target and source.
            set_op_score(&mut state, "#t", 3);
            set_op_score(&mut state, "#s", 7);
            console(&mut state, "scoreboard players operation #t op >< #s op");
            assert_eq!(op_score(&state, "#t"), Some(7));
            assert_eq!(op_score(&state, "#s"), Some(3));

            // `players add` and `remove` wrap too.
            set_op_score(&mut state, "#a", i32::MAX);
            console(&mut state, "scoreboard players add #a op 1");
            assert_eq!(
                op_score(&state, "#a"),
                Some(i32::MIN),
                "{version}: add wraps"
            );
            set_op_score(&mut state, "#a", i32::MIN);
            console(&mut state, "scoreboard players remove #a op 1");
            assert_eq!(
                op_score(&state, "#a"),
                Some(i32::MAX),
                "{version}: remove wraps"
            );

            // `trigger ... add` wraps as well.
            console(&mut state, "scoreboard objectives add trig trigger");
            console(&mut state, "scoreboard players set Alex trig 2147483647");
            console(&mut state, "scoreboard players enable Alex trig");
            command(&mut state, 1, "trigger trig add 1");
            assert_eq!(
                state
                    .scoreboard
                    .board
                    .score("trig", "Alex")
                    .map(|score| score.value),
                Some(i32::MIN),
                "{version}: trigger add wraps"
            );
        });
    }
}

/// The live criteria update is gated by the player's recorded values
/// (`ServerPlayer.lastRecorded*`): an objective added after the value was recorded stays
/// unset until the value changes.
#[test]
fn a_new_criteria_objective_waits_for_a_value_change() {
    let (mut state, storage, rx) = state(2);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    // The first update records Alex's values.
    state.update_player_criteria(1);
    console(&mut state, "scoreboard objectives add hp health");
    state.update_player_criteria(1);
    assert_eq!(
        state
            .scoreboard
            .board
            .score("hp", "Alex")
            .map(|score| score.value),
        None,
        "no score while the recorded health is unchanged"
    );
    state.players.get_mut(&1).unwrap().living_mut().health -= 1.0;
    state.update_player_criteria(1);
    assert_eq!(
        state
            .scoreboard
            .board
            .score("hp", "Alex")
            .map(|score| score.value),
        Some(19)
    );
}

/// `ServerPlayer.doTick` scores `Mth.ceil(getArmorValue())`, and `getArmorValue` is
/// `Mth.floor` of the armor attribute: 2.5 records 2.
#[test]
fn the_armor_criterion_rounds_down() {
    if plank_data::registry::static_registry("minecraft:attribute").is_none() {
        plank_mojang::testing::install_registries().expect("official server jar");
    }
    let (mut state, storage, rx) = state(2);
    let _alex = join(&mut state, &storage, &rx, 1, "Alex");
    console(&mut state, "scoreboard objectives add armor armor");
    console(&mut state, "attribute Alex minecraft:armor base set 2.5");
    state.update_player_criteria(1);
    assert_eq!(
        state
            .scoreboard
            .board
            .score("armor", "Alex")
            .map(|score| score.value),
        Some(2)
    );
}

/// Enabling a trigger score creates it (zero, locked) through the scoreboard, which sends
/// the new score to the viewers of its objective (`ScoreAccess.setLocked` with
/// `requiresSync`).
#[test]
fn enabling_a_trigger_score_sends_it_to_the_sidebar() {
    use plank_protocol::packets::play::SetScore;

    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    console(&mut state, "scoreboard objectives add t trigger");
    console(&mut state, "scoreboard objectives setdisplay sidebar t");
    alex.0.lock().unwrap().clear();
    console(&mut state, "scoreboard players enable Alex t");
    let sent: Vec<SetScore> = packets(&alex)
        .into_iter()
        .filter(|(id, _)| *id == cb::SET_SCORE)
        .filter_map(|(_, body)| SetScore::decode(&mut body.as_slice()).ok())
        .collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].owner, "Alex");
    assert_eq!(sent[0].objective, "t");
    assert_eq!(sent[0].value.0, 0);
}

/// `displayAutoUpdate` (`ScoreAccess.set`): writing a score on an objective with it
/// on copies the holder's display name onto the score first, so a team prefix
/// change shows on the next write even at the same value; with it off the stored
/// display stays; a name-only holder has no display name to copy. The per-tick
/// criteria writes follow the same rule.
#[test]
fn score_writes_follow_display_auto_update() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        plank_data::game_data::with_version(version, || {
            let (mut state, storage, rx) = state(2);
            let _alex = join(&mut state, &storage, &rx, 1, "Alex");
            let plain = |state: &ServerState, objective: &str, holder: &str| {
                state
                    .scoreboard
                    .board
                    .score(objective, holder)
                    .and_then(|score| score.display_name.clone())
                    .map(|name| name.to_plain_string())
            };
            console(&mut state, "scoreboard objectives add points dummy");
            console(
                &mut state,
                "scoreboard objectives modify points displayautoupdate true",
            );
            console(&mut state, "team add red");
            console(&mut state, r#"team modify red prefix {"text":"A:"}"#);
            console(&mut state, "team join red Alex");

            console(&mut state, "scoreboard players set Alex points 5");
            assert_eq!(
                plain(&state, "points", "Alex").as_deref(),
                Some("A:Alex"),
                "{version}: the write copied Alex's formatted display name"
            );
            // Same value, new prefix: the write still refreshes the display.
            console(&mut state, r#"team modify red prefix {"text":"B:"}"#);
            console(&mut state, "scoreboard players set Alex points 5");
            assert_eq!(
                plain(&state, "points", "Alex").as_deref(),
                Some("B:Alex"),
                "{version}: the display followed the team prefix"
            );
            // A name-only holder contributes no display name.
            console(&mut state, "scoreboard players set #fake points 5");
            assert_eq!(
                state
                    .scoreboard
                    .board
                    .score("points", "#fake")
                    .and_then(|score| score.display_name.clone()),
                None,
                "{version}: #fake has no display name to copy"
            );
            // With auto-update off, writes leave the stored display alone.
            console(
                &mut state,
                "scoreboard objectives modify points displayautoupdate false",
            );
            console(&mut state, r#"team modify red prefix {"text":"C:"}"#);
            console(&mut state, "scoreboard players set Alex points 6");
            assert_eq!(
                plain(&state, "points", "Alex").as_deref(),
                Some("B:Alex"),
                "{version}: auto-update off keeps the stored display"
            );

            // The per-tick criteria writes auto-update too, at an unchanged value.
            console(&mut state, "scoreboard objectives add hp health");
            console(
                &mut state,
                "scoreboard objectives modify hp displayautoupdate true",
            );
            state.update_player_criteria(1);
            assert_eq!(
                plain(&state, "hp", "Alex").as_deref(),
                Some("C:Alex"),
                "{version}: the criteria write copied the display name"
            );
            console(&mut state, r#"team modify red prefix {"text":"D:"}"#);
            state.update_player_criteria(1);
            assert_eq!(
                plain(&state, "hp", "Alex").as_deref(),
                Some("D:Alex"),
                "{version}: the criteria write followed the prefix at the same health"
            );
        });
    }
}

/// A chain of `execute run` as long as a packet allows is refused like an unknown command
/// instead of using up the stack; a chain no person would type by hand still runs.
#[test]
fn a_very_deep_command_is_refused_and_a_deep_one_runs() {
    // The stack of the server's game thread; a test's own is smaller.
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(deep_commands)
        .unwrap()
        .join()
        .unwrap();
}

fn deep_commands() {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    rcon(&mut state, "op Alex");
    let nested = |times: usize| format!("{}list", "execute run ".repeat(times));
    let listed = |recorder: &Recorder| {
        chat_lines(recorder)
            .iter()
            .any(|line| line.starts_with("There are"))
    };
    clear(&alex);
    command(&mut state, 1, &nested((32_767 - 4) / 12));
    assert!(!listed(&alex));
    assert!(!state.players[&1].is_disconnected());
    clear(&alex);
    command(&mut state, 1, &nested(200));
    assert!(listed(&alex), "{:?}", chat_lines(&alex));
}
