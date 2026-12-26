//! The world commands through the game loop (M6 W2-c): `difficulty`, `gamerule`, `seed`,
//! `version`, `setworldspawn`, `tick`, `time` and `weather` — tree shape against the data
//! generator's report, permission levels, feedback keys and arguments, broadcasts and the
//! packets and state changes behind them.

#![allow(clippy::float_cmp)] // packet values are copied or exactly representable

use std::io::Write;

use plank_ports::NameAndId;
use plank_protocol::Packet;
use plank_protocol::packets::play::command::{ChatCommand, CommandNodeKind, Commands};
use plank_protocol::packets::play::{
    ChangeDifficulty, EntityEvent, Serverbound, SetBorderCenter, SetBorderLerpSize, SetBorderSize,
    SetBorderWarningDelay, SetBorderWarningDistance, SetDefaultSpawnPosition, SetTime, SystemChat,
    TickingState, TickingStep,
};
use plank_protocol::types::BoundedString;
use plank_types::text::{ClickEvent, Content, HoverEvent, NamedColor, TextColor};
use tracing_subscriber::fmt::MakeWriter;

use super::*;
use crate::game::commands::arguments::parser_id;
use crate::game::commands::feedback::render_arg;
use crate::game::commands::render_english;
use crate::game::commands::tree::commands_packet;
use crate::game::world_state::game_rules::RuleValue;

/// The commands this wave registers.
const WORLD_COMMANDS: [&str; 8] = [
    "difficulty",
    "gamerule",
    "seed",
    "version",
    "setworldspawn",
    "tick",
    "time",
    "weather",
];

// --- helpers ----------------------------------------------------------------------------------

/// Every packet of type `P` sent to `client` so far, decoded.
fn sent<P: Packet + Decode>(client: &Recorder) -> Vec<P> {
    client
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|m| match m {
            Outbound::Packet(bytes) if packet_id(bytes) == Some(P::ID) => {
                let mut body: &[u8] = bytes;
                VarInt::decode(&mut body).ok()?;
                plank_protocol::decode_exact::<P>(body).ok()
            }
            _ => None,
        })
        .collect()
}

/// The system chat components sent so far.
fn chats(client: &Recorder) -> Vec<TextComponent> {
    sent::<SystemChat>(client)
        .into_iter()
        .map(|chat| chat.content)
        .collect()
}

/// The English text of every system chat sent so far.
fn lines(client: &Recorder) -> Vec<String> {
    chats(client).iter().map(render_english).collect()
}

fn clear(client: &Recorder) {
    client.0.lock().unwrap().clear();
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

fn rcon(state: &mut ServerState, command: &str) -> String {
    let (reply, answer) = flume::bounded(1);
    state.handle(
        Inbound::Rcon {
            id: 1,
            command: command.to_owned(),
            reply,
        },
        Instant::now(),
    );
    answer.try_recv().unwrap()
}

fn op(state: &mut ServerState, name: &str) {
    assert!(state.admin.op(NameAndId::of(&GameProfile::offline(name))));
}

/// A state with `Alpha` (connection 1) and `Bravo` (connection 2), both ops, histories
/// cleared.
fn two_ops() -> (ServerState, Recorder, Recorder) {
    let (mut state, storage, rx) = state(2);
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join(&mut state, &storage, &rx, 2, "Bravo");
    op(&mut state, "Alpha");
    op(&mut state, "Bravo");
    clear(&alpha);
    clear(&bravo);
    (state, alpha, bravo)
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

/// The translation key and the English text of each argument of a translatable component.
fn key_and_args(component: &TextComponent) -> (String, Vec<String>) {
    match &component.content {
        Content::Translatable { key, args, .. } => {
            (key.clone(), args.iter().map(render_arg).collect())
        }
        other => panic!("not translatable: {other:?}"),
    }
}

// --- tree shape -------------------------------------------------------------------------------

fn child<'a>(
    packet: &'a Commands,
    parent: i32,
    name: &str,
) -> (i32, &'a plank_protocol::packets::play::command::CommandNode) {
    let node = &packet.nodes[usize::try_from(parent).unwrap()];
    node.children
        .iter()
        .map(|&id| (id, &packet.nodes[usize::try_from(id).unwrap()]))
        .find(|(_, child)| node_name(child) == name)
        .unwrap_or_else(|| panic!("no child {name}"))
}

fn node_name(node: &plank_protocol::packets::play::command::CommandNode) -> &str {
    match &node.kind {
        CommandNodeKind::Root => "",
        CommandNodeKind::Literal { name } | CommandNodeKind::Argument { name, .. } => name,
    }
}

fn root_names(packet: &Commands) -> Vec<String> {
    packet.nodes[0]
        .children
        .iter()
        .map(|&id| node_name(&packet.nodes[usize::try_from(id).unwrap()]).to_owned())
        .collect()
}

/// The property bytes vanilla writes for the parsers these commands use (`None`: not
/// checked).
fn expected_properties(parser: &str, properties: &serde_json::Value) -> Option<Vec<u8>> {
    let flags = |min: bool, max: bool| u8::from(min) | (u8::from(max) << 1);
    match parser {
        "brigadier:integer" => {
            let min = properties.get("min").and_then(serde_json::Value::as_i64);
            let max = properties.get("max").and_then(serde_json::Value::as_i64);
            let mut out = vec![flags(min.is_some(), max.is_some())];
            for value in [min, max].into_iter().flatten() {
                out.extend(i32::try_from(value).unwrap().to_be_bytes());
            }
            Some(out)
        }
        "brigadier:float" => {
            let min = properties.get("min").and_then(serde_json::Value::as_f64);
            let max = properties.get("max").and_then(serde_json::Value::as_f64);
            let mut out = vec![flags(min.is_some(), max.is_some())];
            #[allow(clippy::cast_possible_truncation)] // the report prints the float bounds
            for value in [min, max].into_iter().flatten() {
                out.extend((value as f32).to_be_bytes());
            }
            Some(out)
        }
        "minecraft:time" => {
            let min = properties["min"].as_i64().unwrap();
            Some(i32::try_from(min).unwrap().to_be_bytes().to_vec())
        }
        "minecraft:resource" => {
            let registry = properties["registry"].as_str().unwrap();
            let mut out = vec![u8::try_from(registry.len()).unwrap()];
            out.extend(registry.as_bytes());
            Some(out)
        }
        "brigadier:bool"
        | "minecraft:block_pos"
        | "minecraft:rotation"
        | "minecraft:resource_location" => Some(Vec::new()),
        _ => None,
    }
}

fn assert_same_shape(packet: &Commands, id: i32, report: &serde_json::Value, path: &str) {
    let node = &packet.nodes[usize::try_from(id).unwrap()];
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
            let name = report["parser"].as_str().unwrap();
            let expected = i32::try_from(parser_id(name).unwrap()).unwrap();
            assert_eq!(parser.id, expected, "{path}: parser");
            let properties = report.get("properties").cloned().unwrap_or_default();
            if let Some(bytes) = expected_properties(name, &properties) {
                assert_eq!(parser.properties, bytes, "{path}: properties");
            }
        }
        (kind, other) => panic!("{path}: {kind:?} vs {other:?}"),
    }
    let empty = serde_json::Map::new();
    let children = report["children"].as_object().unwrap_or(&empty);
    let mut ours: Vec<String> = node
        .children
        .iter()
        .map(|&c| node_name(&packet.nodes[usize::try_from(c).unwrap()]).to_owned())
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
fn world_commands_match_the_generator_report() {
    let registry = crate::game::commands::CommandRegistry::vanilla();
    let packet = commands_packet(registry.dispatcher(), 4);
    let Some(path) = std::env::var_os("PLANK_REFERENCE_DIR")
        .map(std::path::PathBuf::from)
        .map(|dir| dir.join("m6-research").join("commands.json"))
        .filter(|path| path.is_file())
    else {
        return;
    };
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let mut report = report;
    // The generator enables every feature flag; a server without experiments has no
    // `max_minecart_speed` rule (`minecart_improvements`), and neither has Plank.
    let gamerule = report["children"]["gamerule"]["children"]
        .as_object_mut()
        .unwrap();
    for rule in plank_data::game_rules::GAME_RULES
        .iter()
        .filter(|rule| !rule.is_enabled_by_default())
    {
        assert!(gamerule.remove(rule.name).is_some(), "{}", rule.name);
        assert!(
            gamerule
                .remove(&format!("minecraft:{}", rule.name))
                .is_some()
        );
    }
    for name in WORLD_COMMANDS {
        let (id, _) = child(&packet, 0, name);
        assert_same_shape(&packet, id, &report["children"][name], name);
    }
}

#[test]
fn registration_order_and_permission_levels_follow_vanilla() {
    let registry = crate::game::commands::CommandRegistry::vanilla();
    let roots = root_names(&commands_packet(registry.dispatcher(), 4));
    let ours: Vec<&str> = roots
        .iter()
        .map(String::as_str)
        .filter(|name| WORLD_COMMANDS.contains(name))
        .collect();
    // `Commands` constructor order.
    assert_eq!(
        ours,
        [
            "difficulty",
            "gamerule",
            "seed",
            "version",
            "setworldspawn",
            "tick",
            "time",
            "weather"
        ]
    );
    for (level, expected) in [
        (0, vec![]),
        (
            2,
            WORLD_COMMANDS
                .iter()
                .filter(|c| **c != "tick")
                .copied()
                .collect(),
        ),
        (3, WORLD_COMMANDS.to_vec()),
    ] {
        let roots = root_names(&commands_packet(registry.dispatcher(), level));
        let visible: Vec<&str> = WORLD_COMMANDS
            .iter()
            .copied()
            .filter(|c| roots.iter().any(|r| r == c))
            .collect();
        assert_eq!(visible, expected, "level {level}");
    }
    // `time`: the default form has `query gametime`, the `of <clock>` form does not, and
    // `query` lists `time`, `timeline`, then `gametime` (vanilla merges a second
    // registration).
    let packet = commands_packet(registry.dispatcher(), 4);
    let (time, _) = child(&packet, 0, "time");
    let names = |id: i32| -> Vec<String> {
        packet.nodes[usize::try_from(id).unwrap()]
            .children
            .iter()
            .map(|&c| node_name(&packet.nodes[usize::try_from(c).unwrap()]).to_owned())
            .collect()
    };
    assert_eq!(
        names(time),
        ["set", "add", "pause", "resume", "rate", "query", "of"]
    );
    let (query, _) = child(&packet, time, "query");
    assert_eq!(names(query), ["time", "timeline", "gametime"]);
    let (tick, _) = child(&packet, 0, "tick");
    assert_eq!(
        names(tick),
        ["query", "rate", "step", "sprint", "unfreeze", "freeze"]
    );
    // The two `time` arguments keep their own literal suggestions (their provider is
    // announced as ask_server): they must not be merged into one node.
    let (step, _) = child(&packet, tick, "step");
    let (step_time, step_kind) = child(&packet, step, "time");
    let (sprint, _) = child(&packet, tick, "sprint");
    let (sprint_time, sprint_kind) = child(&packet, sprint, "time");
    assert_ne!(step_time, sprint_time, "the time nodes are not merged");
    for node in [step_kind, sprint_kind] {
        let CommandNodeKind::Argument { suggestions, .. } = &node.kind else {
            panic!("{node:?}")
        };
        assert_eq!(
            suggestions.as_ref().map(ToString::to_string).as_deref(),
            Some("minecraft:ask_server")
        );
    }
    let (gamerule, _) = child(&packet, 0, "gamerule");
    assert_eq!(
        names(gamerule)[..2],
        ["advance_time", "minecraft:advance_time"]
    );
}

#[test]
fn non_ops_cannot_run_world_commands() {
    let (mut state, storage, rx) = state(2);
    let alex = join(&mut state, &storage, &rx, 1, "Alex");
    clear(&alex);
    command(&mut state, 1, "difficulty hard");
    command(&mut state, 1, "seed");
    let lines = lines(&alex);
    assert_eq!(lines.len(), 2);
    assert!(
        lines
            .iter()
            .all(|l| l.starts_with("Unknown or incomplete command"))
    );
    assert_eq!(state.difficulty(), Difficulty::Easy);
}

// --- difficulty -------------------------------------------------------------------------------

#[test]
fn difficulty_queries_sets_and_refuses_the_same_value() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "difficulty");
    command(&mut state, 1, "difficulty hard");
    command(&mut state, 1, "difficulty hard");
    assert_eq!(
        lines(&alpha),
        [
            "The difficulty is Easy",
            "The difficulty has been set to Hard",
            "The difficulty did not change; it is already set to Hard",
        ]
    );
    let query = &chats(&alpha)[0];
    let (key, _) = key_and_args(query);
    assert_eq!(key, "commands.difficulty.query");
    match &query.content {
        Content::Translatable { args, .. } => assert_eq!(
            args[0],
            TextComponent::translatable("options.difficulty.easy", vec![]).into()
        ),
        _ => unreachable!(),
    }
    let failure = &chats(&alpha)[2];
    assert_eq!(failure.style.color, Some(TextColor::Named(NamedColor::Red)));
    assert_eq!(
        lines(&bravo),
        ["[Alpha: The difficulty has been set to Hard]"]
    );
    assert_eq!(state.difficulty(), Difficulty::Hard);
    let packets = sent::<ChangeDifficulty>(&bravo);
    assert_eq!(packets.len(), 1);
    assert_eq!(packets[0].difficulty.0, 3);
}

// --- weather ----------------------------------------------------------------------------------

#[test]
fn weather_sets_the_cycle_with_or_without_duration() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "weather rain 10s");
    assert!(state.weather().snapshot().raining);
    assert_eq!(state.weather().snapshot().rain_time, 200);
    command(&mut state, 1, "weather thunder");
    let snapshot = state.weather().snapshot();
    assert!(snapshot.raining && snapshot.thundering);
    assert!((3_600..=15_600).contains(&snapshot.thunder_time));
    command(&mut state, 1, "weather clear 1d");
    let snapshot = state.weather().snapshot();
    assert!(!snapshot.raining && !snapshot.thundering);
    assert_eq!(snapshot.clear_weather_time, 24_000);
    command(&mut state, 1, "weather clear 0");
    assert_eq!(
        lines(&alpha)[..3],
        [
            "Set the weather to rain",
            "Set the weather to rain and thunder",
            "Set the weather to clear",
        ]
    );
    let line = &lines(&alpha)[3];
    assert!(
        line.starts_with("The tick count must not be less than 1"),
        "{line}"
    );
    assert_eq!(lines(&bravo)[0], "[Alpha: Set the weather to rain]");
}

// --- gamerule ---------------------------------------------------------------------------------

#[test]
fn gamerule_queries_sets_and_applies_side_effects() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "gamerule keep_inventory");
    command(&mut state, 1, "gamerule minecraft:keep_inventory true");
    command(&mut state, 1, "gamerule keep_inventory true");
    command(&mut state, 1, "gamerule random_tick_speed 7");
    command(&mut state, 1, "gamerule max_snow_accumulation_height 9");
    command(&mut state, 1, "gamerule reduced_debug_info true");
    let got = lines(&alpha);
    assert_eq!(
        got[..4],
        [
            "Game rule keep_inventory is currently set to false",
            "Game rule keep_inventory is now set to true",
            "Game rule keep_inventory is already set to true",
            "Game rule random_tick_speed is now set to 7",
        ]
    );
    assert!(
        got[4].starts_with("Integer must not be more than 8"),
        "{}",
        got[4]
    );
    assert_eq!(got[5], "Game rule reduced_debug_info is now set to true");
    assert_eq!(
        key_and_args(&chats(&alpha)[1]),
        (
            "commands.gamerule.set".to_owned(),
            vec!["keep_inventory".to_owned(), "true".to_owned()]
        )
    );
    assert_eq!(
        state.game_rules().get("keep_inventory"),
        Some(RuleValue::Bool(true))
    );
    assert_eq!(state.game_rule_int("random_tick_speed"), Some(7));
    assert_eq!(
        lines(&bravo)[0],
        "[Alpha: Game rule keep_inventory is now set to true]"
    );
    // `reduced_debug_info` sends each player entity event 22 about itself.
    let bravo_id = state.players[&2].entity_id();
    assert!(
        sent::<EntityEvent>(&bravo)
            .iter()
            .any(|e| e.entity_id == bravo_id && e.event == 22)
    );
    // The command result is the rule's command result.
    let answer = rcon(&mut state, "gamerule random_tick_speed");
    assert_eq!(answer, "Game rule random_tick_speed is currently set to 7");
}

#[test]
fn every_available_rule_has_both_literals_with_its_type() {
    let registry = crate::game::commands::CommandRegistry::vanilla();
    let packet = commands_packet(registry.dispatcher(), 4);
    let (gamerule, _) = child(&packet, 0, "gamerule");
    let rules: Vec<_> = plank_data::game_rules::GAME_RULES
        .iter()
        .filter(|rule| rule.is_enabled_by_default())
        .collect();
    assert_eq!(
        packet.nodes[usize::try_from(gamerule).unwrap()]
            .children
            .len(),
        rules.len() * 2
    );
    let bool_id = i32::try_from(parser_id("minecraft:bool").unwrap()).unwrap();
    let int_id = i32::try_from(parser_id("minecraft:integer").unwrap()).unwrap();
    // 26.3's parser ids, from the 26.3 registry.
    let id_26_3 = |name: &str| {
        plank_data::translation::entry_id(
            "minecraft:command_argument_type",
            plank_data::GameVersion::V26_3,
            name,
        )
    };
    assert_eq!(id_26_3("brigadier:bool"), Some(0));
    assert_eq!(id_26_3("brigadier:integer"), Some(3));
    for rule in rules {
        for name in [rule.name.to_owned(), format!("minecraft:{}", rule.name)] {
            let (id, node) = child(&packet, gamerule, &name);
            assert!(node.executable);
            let (_, value) = child(&packet, id, "value");
            let CommandNodeKind::Argument { parser, .. } = &value.kind else {
                panic!("{name}: value is not an argument");
            };
            let expected = match rule.value {
                plank_data::game_rules::GameRuleValue::Bool(_) => bool_id,
                plank_data::game_rules::GameRuleValue::Int { .. } => int_id,
            };
            assert_eq!(parser.id, expected, "{name}");
        }
    }
}

// --- seed and version -------------------------------------------------------------------------

#[test]
fn seed_is_a_copy_to_clipboard_text() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "seed");
    assert_eq!(lines(&alpha), ["Seed: [5]"]);
    assert!(lines(&bravo).is_empty(), "not broadcast");
    let message = &chats(&alpha)[0];
    let Content::Translatable { key, args, .. } = &message.content else {
        panic!("not translatable");
    };
    assert_eq!(key, "commands.seed.success");
    let Content::Translatable { key, args, .. } = &args[0].as_component().unwrap().content else {
        panic!("not wrapped in brackets");
    };
    assert_eq!(key, "chat.square_brackets");
    let seed = args[0].as_component().unwrap();
    assert_eq!(seed.content, Content::Text("5".into()));
    assert_eq!(seed.style.color, Some(TextColor::Named(NamedColor::Green)));
    assert_eq!(
        seed.style.click_event,
        Some(ClickEvent::CopyToClipboard("5".into()))
    );
    assert_eq!(
        seed.style.hover_event,
        Some(HoverEvent::ShowText(Box::new(TextComponent::translatable(
            "chat.copy.click",
            vec![]
        ))))
    );
    assert_eq!(seed.style.insertion.as_deref(), Some("5"));
    assert_eq!(rcon(&mut state, "seed"), "Seed: [5]");
}

#[test]
fn version_lists_the_vanilla_facts() {
    let (mut state, _storage, _rx) = state(2);
    let answer = rcon(&mut state, "version");
    let product = format!(
        "This server is running {}",
        crate::start_lines::product("26.3")
    );
    assert_eq!(
        answer,
        [
            product.as_str(),
            "Server version info:",
            "id = 26.3",
            "name = 26.3",
            "data = 5023",
            "series = main",
            "protocol = 777 (0x309)",
            "build_time = Tue Sep 15 11:20:48 UTC 2026",
            "pack_resource = 97.1",
            "pack_data = 121.0",
            "stable = yes",
        ]
        .concat()
    );
}

#[test]
fn version_ignores_send_command_feedback_for_players() {
    let (mut state, alpha, _bravo) = two_ops();
    command(&mut state, 1, "gamerule send_command_feedback false");
    clear(&alpha);
    command(&mut state, 1, "version");
    command(&mut state, 1, "seed");
    let got = lines(&alpha);
    assert_eq!(got.len(), 11, "the version lines only: {got:?}");
    assert!(
        got[0].starts_with("This server is running Plank "),
        "{got:?}"
    );
    assert_eq!(got[1], "Server version info:");
}

// --- setworldspawn ----------------------------------------------------------------------------

#[test]
fn setworldspawn_sends_six_arguments_and_moves_the_spawn() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "setworldspawn 1 64 2");
    command(&mut state, 1, "setworldspawn 3 70 4 190 -100");
    command(&mut state, 1, "setworldspawn 0 0 30000000");
    let messages = chats(&alpha);
    assert_eq!(
        key_and_args(&messages[0]),
        (
            "commands.setworldspawn.success".to_owned(),
            ["1", "64", "2", "0.0", "0.0", "minecraft:overworld"]
                .map(String::from)
                .to_vec()
        )
    );
    // The stored (normalized) angles are reported.
    assert_eq!(
        key_and_args(&messages[1]).1,
        ["3", "70", "4", "-170.0", "-90.0", "minecraft:overworld"].map(String::from)
    );
    let line = &lines(&alpha)[2];
    assert_eq!(line, "That position is outside the allowed boundaries");
    let spawn = state.world_spawn();
    assert_eq!(spawn.pos, BlockPos::new(3, 70, 4));
    assert_eq!((spawn.yaw, spawn.pitch), (-170.0, -90.0));
    assert_eq!(sent::<SetDefaultSpawnPosition>(&bravo).len(), 2);
    assert_eq!(
        lines(&bravo)[0],
        "[Alpha: Set the world spawn point to 1, 64, 2 [0.0, 0.0] in minecraft:overworld]"
    );
    // Without arguments: the block containing the source, rotation 0 0.
    let pos = state.players[&1].pos();
    command(&mut state, 1, "setworldspawn");
    #[allow(clippy::cast_possible_truncation)]
    let expected = BlockPos::new(
        pos.x.floor() as i32,
        pos.y.floor() as i32,
        pos.z.floor() as i32,
    );
    assert_eq!(state.world_spawn().pos, expected);
    assert_eq!(state.world_spawn().yaw, 0.0);
}

// --- tick -------------------------------------------------------------------------------------

#[test]
fn tick_freeze_step_and_unfreeze() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "tick step");
    command(&mut state, 1, "tick freeze");
    command(&mut state, 1, "tick step 2s");
    command(&mut state, 1, "tick step stop");
    command(&mut state, 1, "tick step stop");
    command(&mut state, 1, "tick unfreeze");
    assert_eq!(
        lines(&alpha),
        [
            "Unable to step the game - the game must be frozen first",
            "The game is frozen",
            "Stepping 40 tick(s)",
            "Interrupted the current tick step",
            "No tick step in progress",
            "The game is running normally",
        ]
    );
    assert_eq!(
        lines(&bravo),
        [
            "[Alpha: The game is frozen]",
            "[Alpha: Stepping 40 tick(s)]",
            "[Alpha: Interrupted the current tick step]",
            "[Alpha: The game is running normally]",
        ]
    );
    let states = sent::<TickingState>(&bravo);
    assert_eq!(
        states.iter().map(|s| s.frozen).collect::<Vec<_>>(),
        [true, false]
    );
    let steps: Vec<i32> = sent::<TickingStep>(&bravo)
        .iter()
        .map(|s| s.steps.0)
        .collect();
    assert_eq!(steps, [40, 0]);
}

#[test]
fn tick_rate_and_query_are_formatted_like_vanilla() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "tick rate 40");
    command(&mut state, 1, "tick query");
    command(&mut state, 1, "tick rate 0.5");
    assert_eq!(
        lines(&alpha)[..4],
        [
            "Set the target tick rate to 40.0 per second",
            "The game is running normally",
            "Target tick rate: 40.0 per second.\nAverage time per tick: 0.0ms (Target: 25.0ms)",
            "Percentiles: P50: 0.0ms P95: 0.0ms P99: 0.0ms. Sample: 100",
        ]
    );
    let line = &lines(&alpha)[4];
    assert!(
        line.starts_with("Float must not be less than 1.0"),
        "{line}"
    );
    assert_eq!(
        lines(&bravo),
        ["[Alpha: Set the target tick rate to 40.0 per second]"]
    );
    assert_eq!(state.tick_rate().tick_rate(), 40.0);
    assert_eq!(sent::<TickingState>(&bravo)[0].tick_rate, 40.0);
    let (key, args) = key_and_args(&chats(&alpha)[3]);
    assert_eq!(key, "commands.tick.query.percentiles");
    assert_eq!(args, ["0.0", "0.0", "0.0", "100"]);
}

#[test]
fn tick_sprint_reports_from_the_server_source() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "tick sprint stop");
    command(&mut state, 1, "tick sprint 3");
    command(&mut state, 1, "tick query");
    command(&mut state, 1, "tick sprint 3");
    assert_eq!(
        lines(&alpha),
        [
            "No tick sprint in progress",
            "The game is sprinting",
            "The game is sprinting",
            "Target tick rate: 20.0 per second (ignored, reference only).\nAverage time per tick: 0.0ms",
            "Percentiles: P50: 0.0ms P95: 0.0ms P99: 0.0ms. Sample: 100",
            "Interrupted the current tick sprint",
            "The game is sprinting",
        ]
    );
    clear(&alpha);
    clear(&bravo);
    let logs = with_logs(|| {
        for _ in 0..10 {
            state.check_sprint_tick(Instant::now());
            state.tick(Instant::now());
            state.tick_rate.end_tick_work(Instant::now());
        }
    });
    assert!(!state.tick_rate().is_sprinting());
    // Sent from the server source, broadcast: the console logs it, ops see `[Server: ...]`.
    let report = logs
        .iter()
        .find(|line| line.starts_with("System chat: Sprint completed with "))
        .unwrap_or_else(|| panic!("{logs:?}"));
    assert!(report.ends_with(" ms per tick"), "{report}");
    for client in [&alpha, &bravo] {
        let got = lines(client);
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].starts_with("[Server: Sprint completed with "));
    }
}

// --- time -------------------------------------------------------------------------------------

#[test]
fn time_set_add_and_query_the_default_clock() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "time set 1000");
    command(&mut state, 1, "time set 1000");
    command(&mut state, 1, "time add 1d");
    command(&mut state, 1, "time add -100000");
    command(&mut state, 1, "time query time");
    command(&mut state, 1, "time query gametime");
    command(&mut state, 1, "time set noon");
    command(&mut state, 1, "time set minecraft:noon");
    command(&mut state, 1, "time set teatime");
    command(&mut state, 1, "time query minecraft:day");
    command(&mut state, 1, "time query day repetition");
    assert_eq!(
        lines(&alpha),
        [
            "Set minecraft:overworld to 1000 tick(s)",
            "Clock minecraft:overworld is already set to 1000 tick(s)",
            "Set minecraft:overworld to 25000 tick(s)",
            "Set minecraft:overworld to 0 tick(s)",
            "Clock minecraft:overworld is at 0 tick(s)",
            "The game time is 0 tick(s)",
            "Set minecraft:overworld to time marker minecraft:noon",
            "Clock minecraft:overworld is already at time marker minecraft:noon",
            "Time marker minecraft:teatime does not exist for clock minecraft:overworld",
            "Timeline minecraft:day is at 6000 tick(s)",
            "Timeline minecraft:day has passed 0 repetition(s)",
        ]
    );
    assert_eq!(
        state.clock_total_ticks(plank_ports::LevelId::OVERWORLD, "minecraft:overworld"),
        Some(6000)
    );
    assert_eq!(
        lines(&bravo)[0],
        "[Alpha: Set minecraft:overworld to 1000 tick(s)]"
    );
    assert!(!sent::<SetTime>(&bravo).is_empty());
}

#[test]
fn time_pause_resume_rate_and_other_clocks() {
    let (mut state, alpha, _bravo) = two_ops();
    command(&mut state, 1, "time resume");
    command(&mut state, 1, "time pause");
    command(&mut state, 1, "time pause");
    command(&mut state, 1, "time resume");
    command(&mut state, 1, "time rate 2.5");
    command(&mut state, 1, "time rate 2.5");
    command(&mut state, 1, "time rate 0.00001");
    command(&mut state, 1, "time of minecraft:the_end set 50");
    command(&mut state, 1, "time of minecraft:the_end query time");
    command(
        &mut state,
        1,
        "time of minecraft:the_end query minecraft:day",
    );
    command(&mut state, 1, "time of minecraft:nope query time");
    command(&mut state, 1, "time of the_end query gametime");
    let got = lines(&alpha);
    assert_eq!(
        got[..10],
        [
            "Clock minecraft:overworld is already running",
            "Paused clock minecraft:overworld",
            "Clock minecraft:overworld is already paused",
            "Resumed clock minecraft:overworld",
            "Clock minecraft:overworld will now advance at 2.5x normal rate",
            "Clock minecraft:overworld is already advancing at 2.5x normal rate",
            "Clock minecraft:overworld will now advance at 1.0E-5x normal rate",
            "Set minecraft:the_end to 50 tick(s)",
            "Clock minecraft:the_end is at 50 tick(s)",
            "Timeline minecraft:day is not valid for clock minecraft:the_end",
        ]
    );
    assert!(
        got[10].starts_with("Can't find element 'minecraft:nope'"),
        "{}",
        got[10]
    );
    // `gametime` only exists in the default form: here it is read as a timeline.
    assert!(
        got[11].starts_with("Can't find element 'minecraft:gametime'"),
        "{}",
        got[11]
    );
    assert_eq!(
        state.clock_total_ticks(plank_ports::LevelId::OVERWORLD, "minecraft:the_end"),
        Some(50)
    );
    assert_eq!(
        state.clock_rate_and_paused(plank_ports::LevelId::OVERWORLD, "minecraft:overworld"),
        Some((1.0e-5, false))
    );
}

#[test]
fn time_suggests_markers_and_timelines_of_the_clock() {
    let (state, _alpha, _bravo) = two_ops();
    let source = state.player_source(1).unwrap();
    let suggest = |input: &str| -> Vec<String> {
        let dispatcher = state.commands.dispatcher();
        let parse = dispatcher.parse(input, source.clone());
        dispatcher
            .completion_suggestions(&parse)
            .list()
            .iter()
            .map(|s| s.text().to_owned())
            .collect()
    };
    assert_eq!(
        suggest("time set "),
        [
            "minecraft:day",
            "minecraft:midnight",
            "minecraft:night",
            "minecraft:noon"
        ]
    );
    // `suggestResource` also matches the namespace.
    assert_eq!(suggest("time set mi").len(), 4);
    assert_eq!(suggest("time set minecraft:mi"), ["minecraft:midnight"]);
    let overworld_timelines = suggest("time query ");
    assert!(overworld_timelines.contains(&"minecraft:day".to_owned()));
    assert!(overworld_timelines.contains(&"time".to_owned()));
    assert!(overworld_timelines.contains(&"gametime".to_owned()));
    assert!(!suggest("time of minecraft:the_end query ").contains(&"minecraft:day".to_owned()));
    assert_eq!(suggest("tick rate "), ["20"]);
    assert_eq!(suggest("tick sprint "), ["1d", "3d", "60s", "stop"]);
}

// --- worldborder ------------------------------------------------------------------------------

#[test]
fn worldborder_changes_the_border_and_tells_its_players() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "worldborder get");
    command(&mut state, 1, "worldborder set 100");
    command(&mut state, 1, "worldborder center 10 -5");
    command(&mut state, 1, "worldborder add 20 100");
    command(&mut state, 1, "worldborder warning distance 12");
    command(&mut state, 1, "worldborder warning time 200");
    command(&mut state, 1, "worldborder damage amount 0.5");
    command(&mut state, 1, "worldborder damage buffer 2");
    let border = state.world.border();
    // `vec2` centres integral absolute values on the block.
    assert_eq!((border.center_x(), border.center_z()), (10.5, -4.5));
    assert_eq!(border.lerp_target(), 120.0);
    assert_eq!(border.lerp_time(), 100);
    assert_eq!(border.warning_blocks(), 12);
    assert_eq!(border.warning_time(), 200);
    assert_eq!(border.damage_per_block(), 0.5);
    assert_eq!(border.safe_zone(), 2.0);
    assert_eq!(
        lines(&alpha),
        [
            "The world border is currently 59999968 block(s) wide",
            "Set the world border to 100.0 block(s) wide",
            "Set the center of the world border to 10.50, -4.50",
            "Growing the world border to 120.0 block(s) wide over 5.00 second(s)",
            "Set the world border warning distance to 12 block(s)",
            "Set the world border warning time to 10.00 second(s)",
            "Set the world border damage to 0.50 per block each second",
            "Set the world border damage buffer to 2.00 block(s)",
        ]
    );
    let _ = &bravo;
    assert_eq!(sent::<SetBorderSize>(&bravo).len(), 1);
    assert_eq!(sent::<SetBorderCenter>(&bravo).len(), 1);
    let lerp = &sent::<SetBorderLerpSize>(&bravo)[0];
    assert_eq!(
        (lerp.old_size, lerp.new_size, lerp.lerp_time.0),
        (100.0, 120.0, 100)
    );
    assert_eq!(
        sent::<SetBorderWarningDelay>(&bravo)[0].warning_delay.0,
        200
    );
    assert_eq!(
        sent::<SetBorderWarningDistance>(&bravo)[0].warning_blocks.0,
        12
    );
}

// --- forceload --------------------------------------------------------------------------------

#[test]
fn forceload_marks_queries_and_unmarks_chunks() {
    let (mut state, alpha, _bravo) = two_ops();
    let chunk = plank_types::ChunkPos::new(0, 0);
    command(&mut state, 1, "forceload add 0 0");
    assert!(state.world.chunks.is_forced_chunk(chunk));
    command(&mut state, 1, "forceload query 0 0");
    command(&mut state, 1, "forceload add 0 0");
    command(&mut state, 1, "forceload query");
    command(&mut state, 1, "forceload remove 0 0");
    command(&mut state, 1, "forceload query 0 0");
    assert!(!state.world.chunks.is_forced_chunk(chunk));
    assert_eq!(
        lines(&alpha),
        [
            "Marked chunk [0, 0] in minecraft:overworld to be force loaded",
            "Chunk at [0, 0] in minecraft:overworld is marked for force loading",
            "No chunks were marked for force loading",
            "A force loaded chunk was found in minecraft:overworld at: [0, 0]",
            "Unmarked chunk [0, 0] in minecraft:overworld for force loading",
            "Chunk at [0, 0] in minecraft:overworld is not marked for force loading",
        ]
    );
}
