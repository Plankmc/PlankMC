//! The player and chat commands through the game loop (M6 W2-b): `msg`/`tell`/`w`, `say`,
//! `me`, `teleport`/`tp`, `gamemode`, `defaultgamemode`, `title` and `tellraw` — tree shapes,
//! permission levels, feedback keys and arguments, broadcasts, the chat they relay and the
//! packets and state changes behind them.

#![allow(clippy::float_cmp)] // packet values are copied or exactly representable

use std::io::Write;

use plank_ports::{JoinRequest, NameAndId, PlayerData, PlayerLoadResult, StoredPlayer};
use plank_protocol::Packet;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::configuration::ClientInformation;
use plank_protocol::packets::play::command::{ChatCommand, CommandNodeKind, Commands};
use plank_protocol::packets::play::{
    AcceptTeleportation, AddEntity, ArgumentSignatures, ChatCommandSigned, ChatTypeBound,
    ChunkBatchReceived, ClearTitles, ClientTickEnd, DisguisedChat, EntityPositionSync, GameEvent,
    LastSeenUpdate, LookAtEntity, MovePlayerPos, PlayerAbilities, PlayerChat, PlayerInfoUpdate,
    PlayerLoaded, PlayerLookAt, PlayerPosition, Serverbound, SetActionBarText, SetSubtitleText,
    SetTitleText, SetTitlesAnimation, SystemChat, game_event, move_flags, relative,
};
use plank_protocol::types::BoundedString;
use plank_types::text::{Content, TranslationArg};
use plank_types::{GameMode, Vec3};
use tracing_subscriber::fmt::MakeWriter;

use super::*;
use crate::game::chat::{chat_type_id, display_name};
use crate::game::commands::arguments::parser_id;
use crate::game::commands::render_english;
use crate::game::commands::tree::commands_packet;

/// The commands this wave registers, in vanilla's registration order.
const PLAYER_COMMANDS: [&str; 11] = [
    "defaultgamemode",
    "me",
    "gamemode",
    "msg",
    "tell",
    "w",
    "say",
    "teleport",
    "tp",
    "tellraw",
    "title",
];

// --- helpers ----------------------------------------------------------------------------------

/// Every packet sent to `client` so far as `(id, body)`.
fn packets(client: &Recorder) -> Vec<(i32, Vec<u8>)> {
    client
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

/// Every packet of type `P` sent to `client` so far, decoded.
fn sent<P: Packet + Decode>(client: &Recorder) -> Vec<P> {
    packets(client)
        .into_iter()
        .filter(|(id, _)| *id == P::ID)
        .map(|(_, body)| plank_protocol::decode_exact::<P>(&body).unwrap())
        .collect()
}

/// The ids of the packets sent so far.
fn ids(client: &Recorder) -> Vec<i32> {
    packets(client).into_iter().map(|(id, _)| id).collect()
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

/// `chat_command_signed` without argument signatures (an offline client).
fn signed_command(state: &mut ServerState, connection: ConnectionId, text: &str) {
    state.handle(
        Inbound::Packet {
            connection,
            packet: Serverbound::ChatCommandSigned(ChatCommandSigned {
                command: BoundedString(text.to_owned()),
                timestamp: 0,
                salt: 0,
                argument_signatures: ArgumentSignatures(Vec::new()),
                last_seen: LastSeenUpdate::default(),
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

/// A state with the op `Alpha` (connection 1) and the non-op `Charlie` (connection 3).
fn op_and_player() -> (ServerState, Recorder, Recorder) {
    let (mut state, storage, rx) = state(2);
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    let charlie = join(&mut state, &storage, &rx, 3, "Charlie");
    op(&mut state, "Alpha");
    clear(&alpha);
    clear(&charlie);
    (state, alpha, charlie)
}

fn display(name: &str) -> TextComponent {
    display_name(name, GameProfile::offline(name).id)
}

fn key_of(component: &TextComponent) -> &str {
    match &component.content {
        Content::Translatable { key, .. } => key,
        other => panic!("not translatable: {other:?}"),
    }
}

fn args_of(component: &TextComponent) -> &[TranslationArg] {
    match &component.content {
        Content::Translatable { args, .. } => args,
        other => panic!("not translatable: {other:?}"),
    }
}

/// A committed M6 fixture body (`tests/fixtures/26.3/m6/`).
fn fixture(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/26.3/m6")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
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

// --- tree shape -------------------------------------------------------------------------------

fn node_name(packet: &Commands, id: usize) -> String {
    match &packet.nodes[id].kind {
        CommandNodeKind::Literal { name } | CommandNodeKind::Argument { name, .. } => name.clone(),
        CommandNodeKind::Root => String::new(),
    }
}

fn child(packet: &Commands, parent: usize, name: &str) -> usize {
    packet.nodes[parent]
        .children
        .iter()
        .map(|&id| usize::try_from(id).unwrap())
        .find(|&id| node_name(packet, id) == name)
        .unwrap_or_else(|| panic!("no child {name} under node {parent}"))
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
            if report["parser"] == "minecraft:entity" {
                let single = report["properties"]["amount"] == "single";
                let players = report["properties"]["type"] == "players";
                let flags = u8::from(single) | (u8::from(players) << 1);
                assert_eq!(parser.properties, [flags], "{path}: entity flags");
            }
        }
        (kind, other) => panic!("{path}: {kind:?} vs {other:?}"),
    }
    match report["redirect"].as_array() {
        Some(target) => {
            let target = child(packet, 0, target[0].as_str().unwrap());
            assert_eq!(
                node.redirect,
                Some(i32::try_from(target).unwrap()),
                "{path}: redirect"
            );
        }
        None => assert_eq!(node.redirect, None, "{path}: redirect"),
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
        let child_id = child(packet, id, name);
        assert_same_shape(packet, child_id, child_report, &format!("{path} {name}"));
    }
}

#[test]
fn player_commands_match_the_generator_report() {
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
    for name in PLAYER_COMMANDS {
        let id = child(&packet, 0, name);
        assert_same_shape(&packet, id, &report["children"][name], name);
    }
}

#[test]
fn registration_order_and_levels() {
    let registry = crate::game::commands::CommandRegistry::vanilla();
    let roots = |level: u8| -> Vec<String> {
        let packet = commands_packet(registry.dispatcher(), level);
        packet.nodes[0]
            .children
            .iter()
            .map(|&c| node_name(&packet, usize::try_from(c).unwrap()))
            .filter(|name| PLAYER_COMMANDS.contains(&name.as_str()))
            .collect()
    };
    assert_eq!(roots(4), PLAYER_COMMANDS);
    assert_eq!(roots(2), PLAYER_COMMANDS);
    // `me`, `msg`, `tell` and `w` need no permission.
    assert_eq!(roots(0), ["me", "msg", "tell", "w"]);
}

#[test]
fn non_ops_cannot_run_level_two_commands() {
    let (mut state, alpha, charlie) = op_and_player();
    command(&mut state, 3, "gamemode creative");
    command(&mut state, 3, "say hi");
    command(&mut state, 3, "tp 0 0 0");
    assert_eq!(state.players[&3].game_mode(), GameMode::Survival);
    let lines = lines(&charlie);
    assert_eq!(lines.len(), 3);
    assert!(
        lines
            .iter()
            .all(|line| line.starts_with("Unknown or incomplete command")),
        "{lines:?}"
    );
    assert!(sent::<DisguisedChat>(&alpha).is_empty());
}

// --- gamemode ---------------------------------------------------------------------------------

#[test]
fn gamemode_self_matches_paper_bytes_and_sends_the_mode_packets() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "gamemode creative");
    assert_eq!(state.players[&1].game_mode(), GameMode::Creative);
    // Abilities, the tab list mode (to everyone), the game event, the abilities again, then
    // the feedback.
    let order: Vec<i32> = ids(&alpha)
        .into_iter()
        .filter(|id| {
            [
                cb::PLAYER_ABILITIES,
                cb::PLAYER_INFO_UPDATE,
                cb::GAME_EVENT,
                cb::SYSTEM_CHAT,
            ]
            .contains(id)
        })
        .collect();
    assert_eq!(
        order,
        [
            cb::PLAYER_ABILITIES,
            cb::PLAYER_INFO_UPDATE,
            cb::GAME_EVENT,
            cb::PLAYER_ABILITIES,
            cb::SYSTEM_CHAT,
        ]
    );
    let abilities = sent::<PlayerAbilities>(&alpha);
    assert_eq!(
        abilities[0].flags, 0b1101,
        "invulnerable, may fly, instant build"
    );
    let event = &sent::<GameEvent>(&alpha)[0];
    assert_eq!(event.event, game_event::CHANGE_GAME_MODE);
    assert_eq!(event.param, 1.0);
    let info = &sent::<PlayerInfoUpdate>(&bravo)[0];
    assert_eq!(
        info.actions,
        1 << plank_protocol::packets::play::player_info_action::UPDATE_GAME_MODE
    );
    assert_eq!(info.entries[0].game_mode, 1);
    // Paper's bytes for the feedback and the admin broadcast (spikes.md, fixtures).
    let body = |client: &Recorder| -> Vec<Vec<u8>> {
        packets(client)
            .into_iter()
            .filter(|(id, _)| *id == cb::SYSTEM_CHAT)
            .map(|(_, body)| body)
            .collect()
    };
    assert_eq!(body(&alpha), [fixture("system_chat.gamemode_self.bin")]);
    assert_eq!(body(&bravo), [fixture("admin_broadcast.gamemode_self.bin")]);
    // The same mode again: nothing happens, no feedback.
    clear(&alpha);
    command(&mut state, 1, "gamemode creative");
    assert!(ids(&alpha).is_empty(), "{:?}", ids(&alpha));
}

#[test]
fn gamemode_of_others_tells_the_target() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "gamemode spectator Bravo");
    assert_eq!(state.players[&2].game_mode(), GameMode::Spectator);
    assert_eq!(lines(&alpha), ["Set Bravo's game mode to Spectator Mode"]);
    let bravo_chats = chats(&bravo);
    assert_eq!(
        bravo_chats[0],
        TextComponent::translatable(
            "gameMode.changed",
            vec![TextComponent::translatable("gameMode.spectator", vec![])]
        )
    );
    assert_eq!(
        lines(&bravo),
        [
            "Your game mode has been updated to Spectator Mode",
            "[Alpha: Set Bravo's game mode to Spectator Mode]",
        ]
    );
    assert_eq!(
        args_of(&chats(&alpha)[0])[0],
        TranslationArg::Component(display("Bravo"))
    );
    // Several targets: one line each; `send_command_feedback` off silences the target.
    clear(&alpha);
    clear(&bravo);
    command(&mut state, 1, "gamerule send_command_feedback false");
    command(&mut state, 1, "gamemode adventure @a");
    assert!(chats(&bravo).is_empty());
    assert_eq!(state.players[&1].game_mode(), GameMode::Adventure);
    assert_eq!(state.players[&2].game_mode(), GameMode::Adventure);
}

/// Switching to spectator stops riding and stops using the item (`ServerPlayer.setGameMode`).
#[test]
fn switching_to_spectator_dismounts_and_stops_using_an_item() {
    use plank_game::interaction::place_context::Hand;
    use plank_items::{ItemId, ItemStack};

    let (mut state, _alpha, _bravo) = two_ops();
    let at = state.players[&1].pos();
    let horse = state.summon_entity("minecraft:horse", at, None).unwrap();
    let player_id = state.players[&1].entity_id();
    state
        .block_changes
        .context
        .entities
        .get_mut(horse)
        .unwrap()
        .base
        .passenger_ids
        .push(player_id);
    state.players.get_mut(&1).unwrap().set_vehicle(Some(horse));
    state
        .players
        .get_mut(&1)
        .unwrap()
        .living_mut()
        .use_state
        .start(
            Hand::Main,
            ItemStack::of(ItemId::from_name("minecraft:bow").unwrap(), 1),
            100,
        );
    assert_eq!(state.players[&1].vehicle(), Some(horse));
    assert!(state.players[&1].living().use_state.is_using());

    command(&mut state, 1, "gamemode spectator");
    assert_eq!(state.players[&1].game_mode(), GameMode::Spectator);
    assert_eq!(
        state.players[&1].vehicle(),
        None,
        "a spectator does not stay mounted"
    );
    assert!(
        !state.players[&1].living().use_state.is_using(),
        "a spectator stops using the item"
    );
    assert!(
        !state
            .block_changes
            .context
            .entities
            .get(horse)
            .unwrap()
            .base
            .passenger_ids
            .contains(&player_id),
        "the horse no longer carries the player"
    );
}

/// Switching to spectator stops the location-based enchantment effects
/// (`EnchantmentHelper.stopLocationBasedEffects`): the active soul-speed modifiers come
/// off and the location memory empties.
#[test]
fn switching_to_spectator_stops_location_based_effects() {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use plank_game::enchant::EQUIPMENT_ORDER;
    use plank_game::enchant::condition::PlayerFactsPart;
    use plank_game::enchant::location::{EnchantOutcome, run_location_changed};
    use plank_game::entity::EntityRef;
    use plank_game::util::java_random::JavaRandom;
    use plank_game::world::memory::MemoryWorld;
    use plank_items::components::equippable::EquipmentSlot;
    use plank_items::components::records::Enchantments;
    use plank_items::registry::Ref;
    use plank_items::{ComponentType, ComponentValue, ItemId, ItemStack};
    use plank_types::Vec3;

    let (mut state, _alpha, _bravo) = two_ops();
    let mut boots = ItemStack::of(ItemId::from_name("minecraft:iron_boots").unwrap(), 1);
    boots.set(
        ComponentType::ENCHANTMENTS,
        ComponentValue::Enchantments(Arc::new(Enchantments {
            levels: BTreeMap::from([(Ref::from_name("minecraft:soul_speed").unwrap(), 3)]),
        })),
    );
    state
        .players
        .get_mut(&1)
        .unwrap()
        .inventory_mut()
        .items
        .set_stack(36, boots.clone());
    // Seed the active soul-speed effects (on soul sand) and their attribute modifiers,
    // as a tick on soul sand leaves them.
    let mut world = MemoryWorld::new();
    let soul_sand = plank_data::blocks::default_state("minecraft:soul_sand").unwrap();
    for x in -2..=2 {
        for z in -2..=2 {
            world.put(BlockPos::new(x, 63, z), soul_sand);
        }
    }
    let mut facts = plank_game::enchant::condition::EntityFacts::at(
        EntityRef::Player(1),
        Vec3::new(0.5, 63.875, 0.5),
    );
    facts.on_ground = true;
    facts.player = Some(PlayerFactsPart {
        game_mode: GameMode::Survival,
        food_level: 20,
        saturation: 5.0,
        experience_level: 0,
        input: plank_game::entity::riding::RideInput::default(),
    });
    let mut equipment: [ItemStack; 8] = std::array::from_fn(|_| ItemStack::EMPTY);
    let feet = EQUIPMENT_ORDER
        .iter()
        .position(|s| *s == EquipmentSlot::Feet)
        .unwrap();
    equipment[feet] = boots;
    let player = state.players.get_mut(&1).unwrap();
    let mut level_random = JavaRandom::new(31);
    let mut entity_random = JavaRandom::new(31);
    let outcomes = run_location_changed(
        &mut world,
        &facts,
        &equipment,
        &mut player.vitals_mut().body.location,
        &mut level_random,
        &mut entity_random,
    );
    for outcome in outcomes {
        if let EnchantOutcome::AddModifier {
            attribute,
            modifier,
        } = outcome
        {
            player
                .living_mut()
                .attributes
                .add_modifier(&attribute, modifier, false);
        }
    }
    assert!(
        player.living().attributes.has_modifier(
            "minecraft:movement_speed",
            "minecraft:enchantment.soul_speed/feet"
        ),
        "soul speed is active before the switch"
    );
    assert!(!player.vitals().body.location.is_empty());

    command(&mut state, 1, "gamemode spectator");
    assert_eq!(state.players[&1].game_mode(), GameMode::Spectator);
    assert!(
        !state.players[&1].living().attributes.has_modifier(
            "minecraft:movement_speed",
            "minecraft:enchantment.soul_speed/feet"
        ),
        "the spectator switch stops the location-based effects"
    );
    assert!(
        state.players[&1].vitals().body.location.is_empty(),
        "no location effect stays active"
    );
}

#[test]
fn gamemode_from_the_console_needs_a_target() {
    let (mut state, _alpha, bravo) = two_ops();
    assert_eq!(
        rcon(&mut state, "gamemode creative"),
        "A player is required to run this command here"
    );
    assert_eq!(
        rcon(&mut state, "gamemode creative Bravo"),
        "Set Bravo's game mode to Creative Mode"
    );
    assert_eq!(
        lines(&bravo),
        [
            "Your game mode has been updated to Creative Mode",
            "[Rcon: Set Bravo's game mode to Creative Mode]",
        ]
    );
}

#[test]
fn defaultgamemode_sets_the_mode_of_new_players() {
    let (mut state, storage, rx) = state(2);
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    op(&mut state, "Alpha");
    clear(&alpha);
    command(&mut state, 1, "defaultgamemode creative");
    assert_eq!(state.settings.game_mode, GameMode::Creative);
    assert_eq!(
        lines(&alpha),
        ["The default game mode is now Creative Mode"]
    );
    assert_eq!(
        state.players[&1].game_mode(),
        GameMode::Survival,
        "no force-gamemode"
    );
    let bravo = join(&mut state, &storage, &rx, 2, "Bravo");
    assert_eq!(state.players[&2].game_mode(), GameMode::Creative);
    drop(bravo);
}

/// `force-gamemode=true`: `/defaultgamemode` also enforces the new default on every
/// online player (`enforceGameTypeForPlayers`); without the setting they keep their
/// mode (the test above).
#[test]
fn force_gamemode_enforces_the_default_on_change() {
    let (mut state, storage, rx) = state(2);
    std::sync::Arc::make_mut(&mut state.settings).force_gamemode = true;
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    op(&mut state, "Alpha");
    clear(&alpha);
    command(&mut state, 1, "defaultgamemode creative");
    assert_eq!(state.players[&1].game_mode(), GameMode::Creative);
    assert_eq!(
        lines(&alpha),
        ["The default game mode is now Creative Mode"]
    );
    // A manual change stands until the next enforcement.
    command(&mut state, 1, "gamemode survival");
    assert_eq!(state.players[&1].game_mode(), GameMode::Survival);
    command(&mut state, 1, "defaultgamemode adventure");
    assert_eq!(state.players[&1].game_mode(), GameMode::Adventure);
    drop(alpha);
}

// --- msg, say, me -----------------------------------------------------------------------------

fn bound(chat_type: &str, name: &str, target: Option<&str>) -> ChatTypeBound {
    ChatTypeBound {
        chat_type: chat_type_id(chat_type),
        name: display(name),
        target_name: target.map(display),
    }
}

#[test]
fn msg_relays_disguised_chat_for_unsigned_commands() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "msg Bravo hello there");
    let to_alpha = sent::<DisguisedChat>(&alpha);
    assert_eq!(
        to_alpha,
        [DisguisedChat {
            message: TextComponent::text("hello there"),
            chat_type: bound("minecraft:msg_command_outgoing", "Alpha", Some("Bravo")),
        }]
    );
    let to_bravo = sent::<DisguisedChat>(&bravo);
    assert_eq!(
        to_bravo,
        [DisguisedChat {
            message: TextComponent::text("hello there"),
            chat_type: bound("minecraft:msg_command_incoming", "Alpha", None),
        }]
    );
    assert!(chats(&alpha).is_empty(), "no feedback");
    // `tell` and `w` redirect to `msg`.
    command(&mut state, 1, "tell Bravo a");
    command(&mut state, 1, "w Bravo b");
    let texts: Vec<TextComponent> = sent::<DisguisedChat>(&bravo)
        .into_iter()
        .map(|chat| chat.message)
        .collect();
    assert_eq!(
        texts,
        [
            TextComponent::text("hello there"),
            TextComponent::text("a"),
            TextComponent::text("b"),
        ]
    );
}

#[test]
fn msg_from_a_signed_command_is_the_senders_player_chat() {
    let (mut state, alpha, bravo) = two_ops();
    signed_command(&mut state, 1, "msg Bravo hi @s");
    let alpha_uuid = GameProfile::offline("Alpha").id;
    let to_bravo = sent::<PlayerChat>(&bravo);
    assert_eq!(to_bravo.len(), 1);
    let chat = &to_bravo[0];
    assert_eq!(chat.sender, alpha_uuid);
    assert_eq!(chat.index.0, 0);
    assert_eq!(chat.signature, None);
    assert_eq!(chat.body.content, "hi @s");
    assert_eq!(chat.body.salt, 0);
    assert!(chat.body.last_seen.is_empty());
    // The selector is resolved in the unsigned content.
    assert_eq!(
        chat.unsigned_content,
        Some(TextComponent::text("hi ").append(display("Alpha")))
    );
    assert_eq!(
        chat.chat_type,
        bound("minecraft:msg_command_incoming", "Alpha", None)
    );
    let to_alpha = sent::<PlayerChat>(&alpha);
    assert_eq!(to_alpha.len(), 1);
    assert_eq!(
        to_alpha[0].chat_type,
        bound("minecraft:msg_command_outgoing", "Alpha", Some("Bravo"))
    );
    // Each receiver counts its own chat messages.
    signed_command(&mut state, 1, "msg Bravo again");
    let indexes: Vec<i32> = sent::<PlayerChat>(&bravo)
        .iter()
        .map(|chat| chat.global_index.0)
        .collect();
    assert_eq!(indexes, [0, 1]);
}

#[test]
fn msg_from_the_console_echoes_the_decorated_text() {
    let (mut state, _alpha, bravo) = two_ops();
    let logs = with_logs(|| console(&mut state, "msg Bravo psst"));
    assert!(
        logs.iter()
            .any(|line| line == "System chat: You whisper to Bravo: psst"),
        "{logs:?}"
    );
    let to_bravo = sent::<DisguisedChat>(&bravo);
    assert_eq!(to_bravo.len(), 1);
    assert_eq!(to_bravo[0].chat_type.name, TextComponent::text("Server"));
    assert_eq!(
        to_bravo[0].chat_type.chat_type,
        chat_type_id("minecraft:msg_command_incoming")
    );
    assert_eq!(
        rcon(&mut state, "msg Bravo hey"),
        "You whisper to Bravo: hey"
    );
    // An unknown target fails like vanilla.
    assert_eq!(rcon(&mut state, "msg Nobody hey"), "No player was found");
}

#[test]
fn say_broadcasts_and_logs_not_secure() {
    let (mut state, alpha, bravo) = two_ops();
    let logs = with_logs(|| console(&mut state, "say hello from the console"));
    assert!(
        logs.iter()
            .any(|line| line == "[Not Secure] [Server] hello from the console"),
        "{logs:?}"
    );
    for client in [&alpha, &bravo] {
        let chats = sent::<DisguisedChat>(client);
        assert_eq!(chats.len(), 1);
        assert_eq!(
            chats[0].message,
            TextComponent::text("hello from the console")
        );
        assert_eq!(
            chats[0].chat_type.chat_type,
            chat_type_id("minecraft:say_command")
        );
        assert_eq!(chats[0].chat_type.name, TextComponent::text("Server"));
    }
    assert_eq!(rcon(&mut state, "say quiet"), "", "say answers nothing");
    // A signed command from a player: the sender's player chat to everyone.
    signed_command(&mut state, 1, "say hi");
    for client in [&alpha, &bravo] {
        let chats = sent::<PlayerChat>(client);
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].body.content, "hi");
        assert_eq!(chats[0].unsigned_content, None);
        assert_eq!(
            chats[0].chat_type,
            bound("minecraft:say_command", "Alpha", None)
        );
    }
}

#[test]
fn me_is_for_everyone() {
    let (mut state, alpha, charlie) = op_and_player();
    let logs = with_logs(|| signed_command(&mut state, 3, "me waves"));
    assert!(
        logs.iter()
            .any(|line| line == "[Not Secure] * Charlie waves"),
        "{logs:?}"
    );
    let chats = sent::<PlayerChat>(&alpha);
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].sender, GameProfile::offline("Charlie").id);
    assert_eq!(
        chats[0].chat_type,
        bound("minecraft:emote_command", "Charlie", None)
    );
    // A non-op cannot use selectors: the text stays literal.
    command(&mut state, 3, "me points at @a");
    let disguised = sent::<DisguisedChat>(&charlie);
    assert_eq!(disguised.len(), 1);
    assert_eq!(disguised[0].message, TextComponent::text("points at @a"));
}

// --- tellraw and title ------------------------------------------------------------------------

#[test]
fn tellraw_sends_the_resolved_component() {
    let (mut state, alpha, bravo) = two_ops();
    command(
        &mut state,
        1,
        r#"tellraw Bravo {text:"hi ",extra:[{selector:"@s"}]}"#,
    );
    assert_eq!(
        chats(&bravo),
        [TextComponent::text("hi ").append(display("Alpha"))]
    );
    assert!(chats(&alpha).is_empty(), "no feedback");
    command(&mut state, 1, r#"tellraw @a "all""#);
    assert_eq!(chats(&alpha), [TextComponent::text("all")]);
}

/// An `nbt` component with a block source reads the block entity at the coordinates
/// (`BlockDataSource`): the path's values, `interpret` parsing them as components and
/// the separator joining several, exactly as the entity and storage sources do.
#[test]
fn tellraw_resolves_nbt_block_components() {
    let (mut state, storage, rx) = state(2);
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join(&mut state, &storage, &rx, 2, "Bravo");
    op(&mut state, "Alpha");
    op(&mut state, "Bravo");
    clear(&alpha);
    clear(&bravo);
    // Tick until the spawn chunk (and its block entities) is loaded.
    command(&mut state, 1, "forceload add 0 0");
    clear(&alpha);
    for _ in 0..10 {
        state.tick(Instant::now());
        pump(&mut state, &storage, &rx);
    }
    clear(&alpha);
    clear(&bravo);
    command(&mut state, 1, "setblock 2 -60 0 minecraft:command_block");
    clear(&alpha);
    clear(&bravo);
    command(
        &mut state,
        1,
        r#"data merge block 2 -60 0 {Command:"block-words",Words:["one","two"]}"#,
    );
    command(&mut state, 1, "data get block 2 -60 0 Command");
    assert!(
        lines(&alpha)
            .iter()
            .any(|line| line.contains("block-words")),
        "the merge landed: {:?}",
        lines(&alpha)
    );
    clear(&alpha);
    clear(&bravo);
    command(
        &mut state,
        1,
        r#"tellraw Bravo {nbt:"Command",block:"2 -60 0"}"#,
    );
    // The tag visitor quotes a string value (rich styling), as for the other sources.
    assert_eq!(lines(&bravo), ["\"block-words\""]);
    clear(&bravo);
    // `interpret` parses a compound value as a component; a string value stays
    // literal text (the component codec's string arm), JSON braces and all.
    command(
        &mut state,
        1,
        r#"data merge block 2 -60 0 {CustomName:{text:"interpreted"},Command:'{"text":"raw"}'}"#,
    );
    clear(&bravo);
    command(
        &mut state,
        1,
        r#"tellraw Bravo {nbt:"CustomName",block:"2 -60 0",interpret:true}"#,
    );
    assert_eq!(chats(&bravo), [TextComponent::text("interpreted")]);
    clear(&bravo);
    command(
        &mut state,
        1,
        r#"tellraw Bravo {nbt:"Command",block:"2 -60 0",interpret:true}"#,
    );
    assert_eq!(chats(&bravo), [TextComponent::text("{\"text\":\"raw\"}")]);
    clear(&bravo);
    // Several values join with the separator (a typed array's elements are values too).
    command(&mut state, 1, "setblock 3 -60 0 minecraft:end_gateway");
    command(
        &mut state,
        1,
        "data merge block 3 -60 0 {exit_portal:[I;1,2,3]}",
    );
    clear(&bravo);
    command(
        &mut state,
        1,
        r#"tellraw Bravo {nbt:"exit_portal[]",block:"3 -60 0",separator:{text:"|"}}"#,
    );
    assert_eq!(lines(&bravo), ["1|2|3"]);
    // A position without a block entity reads empty.
    clear(&bravo);
    clear(&alpha);
    command(
        &mut state,
        1,
        r#"tellraw Bravo {nbt:"Command",block:"2 -60 2"}"#,
    );
    assert_eq!(lines(&bravo), [""]);
    assert!(chats(&alpha).is_empty(), "no feedback");
}

#[test]
fn title_sends_the_packets_and_tracks_responses() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, r#"title Bravo title "Hello""#);
    assert_eq!(
        sent::<SetTitleText>(&bravo),
        [SetTitleText {
            text: TextComponent::text("Hello")
        }]
    );
    assert_eq!(lines(&alpha), ["Showing new title for Bravo"]);
    clear(&alpha);
    command(&mut state, 1, r#"title @a subtitle "Sub""#);
    command(&mut state, 1, r#"title @a actionbar "Bar""#);
    command(&mut state, 1, "title @a times 1s 2 3t");
    command(&mut state, 1, "title @a clear");
    command(&mut state, 1, "title @a reset");
    for client in [&alpha, &bravo] {
        assert_eq!(
            sent::<SetSubtitleText>(client),
            [SetSubtitleText {
                text: TextComponent::text("Sub")
            }]
        );
        assert_eq!(
            sent::<SetActionBarText>(client),
            [SetActionBarText {
                text: TextComponent::text("Bar")
            }]
        );
        assert_eq!(
            sent::<SetTitlesAnimation>(client),
            [SetTitlesAnimation {
                fade_in: 20,
                stay: 2,
                fade_out: 3
            }]
        );
        assert_eq!(
            sent::<ClearTitles>(client),
            [
                ClearTitles { reset_times: false },
                ClearTitles { reset_times: true }
            ]
        );
    }
    let feedback = chats(&alpha);
    let keys: Vec<&str> = feedback.iter().map(key_of).collect();
    assert_eq!(
        keys,
        [
            "commands.title.show.subtitle.multiple",
            "commands.title.show.actionbar.multiple",
            "commands.title.times.multiple",
            "commands.title.cleared.multiple",
            "commands.title.reset.multiple",
        ]
    );
    // The count is a number.
    assert_eq!(args_of(&feedback[0]), [TranslationArg::Int(2)]);
    assert_eq!(
        lines(&bravo).last().unwrap(),
        "[Alpha: Reset title options for 2 players]"
    );
}

/// A wildcard score in a title or action bar is resolved against each recipient
/// (`ResolutionContext.withEntityOverride`), not once for the source.
#[test]
fn title_scores_resolve_for_each_recipient() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "scoreboard objectives add points dummy");
    command(&mut state, 1, "scoreboard players set Alpha points 7");
    command(&mut state, 1, "scoreboard players set Bravo points 3");
    command(
        &mut state,
        1,
        r#"title @a actionbar {score:{name:"*",objective:"points"}}"#,
    );
    assert_eq!(
        sent::<SetActionBarText>(&alpha),
        [SetActionBarText {
            text: TextComponent::text("7")
        }]
    );
    assert_eq!(
        sent::<SetActionBarText>(&bravo),
        [SetActionBarText {
            text: TextComponent::text("3")
        }]
    );
}

// --- teleport ---------------------------------------------------------------------------------
#[test]
fn teleport_to_a_location_is_absolute_and_keeps_the_angles() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 1, "tp 10 70 -5");
    let teleport = sent::<PlayerPosition>(&alpha);
    assert_eq!(teleport.len(), 1);
    let teleport = &teleport[0];
    // Integral x and z are centred on the block.
    assert_eq!((teleport.x, teleport.y, teleport.z), (10.5, 70.0, -4.5));
    assert_eq!((teleport.yaw, teleport.pitch), (0.0, 0.0));
    assert_eq!(teleport.relative, relative::X_ROT | relative::Y_ROT);
    assert_eq!(state.players[&1].pos(), Vec3::new(10.5, 70.0, -4.5));
    assert_eq!(
        lines(&alpha),
        ["Teleported Alpha to 10.500000, 70.000000, -4.500000"]
    );
    assert_eq!(
        args_of(&chats(&alpha)[0])[1],
        TranslationArg::from("10.500000")
    );
    assert_eq!(
        lines(&bravo),
        ["[Alpha: Teleported Alpha to 10.500000, 70.000000, -4.500000]"]
    );
}

#[test]
fn relative_teleports_send_offsets_with_relative_flags() {
    let (mut state, alpha, _bravo) = two_ops();
    command(&mut state, 1, "tp 0 64 0");
    clear(&alpha);
    command(&mut state, 1, "tp ~1 ~ ~-2");
    let teleport = &sent::<PlayerPosition>(&alpha)[0];
    assert_eq!((teleport.x, teleport.y, teleport.z), (1.0, 0.0, -2.0));
    assert_eq!(
        teleport.relative,
        relative::X
            | relative::Y
            | relative::Z
            | relative::DELTA_X
            | relative::DELTA_Y
            | relative::DELTA_Z
            | relative::X_ROT
            | relative::Y_ROT
    );
    assert_eq!(state.players[&1].pos(), Vec3::new(1.5, 64.0, -1.5));
    // An absolute yaw and a relative pitch.
    clear(&alpha);
    command(&mut state, 1, "tp Alpha 0 64 0 270 ~10");
    let teleport = &sent::<PlayerPosition>(&alpha)[0];
    assert_eq!(teleport.relative, relative::X_ROT);
    assert_eq!((teleport.yaw, teleport.pitch), (-90.0, 10.0));
    assert_eq!(state.players[&1].yaw(), -90.0);
    assert_eq!(state.players[&1].pitch(), 10.0);
}

#[test]
fn teleport_to_an_entity_copies_its_position_and_angles() {
    let (mut state, alpha, bravo) = two_ops();
    command(&mut state, 2, "tp Bravo 3 65 4 45 20");
    clear(&alpha);
    clear(&bravo);
    command(&mut state, 1, "tp Bravo");
    let teleport = &sent::<PlayerPosition>(&alpha)[0];
    assert_eq!((teleport.x, teleport.y, teleport.z), (3.5, 65.0, 4.5));
    assert_eq!((teleport.yaw, teleport.pitch), (45.0, 20.0));
    assert_eq!(teleport.relative, 0);
    assert_eq!(lines(&alpha), ["Teleported Alpha to Bravo"]);
    clear(&alpha);
    clear(&bravo);
    command(&mut state, 2, "tp @a Alpha");
    let feedback = &chats(&bravo)[0];
    assert_eq!(
        key_of(feedback),
        "commands.teleport.success.entity.multiple"
    );
    assert_eq!(
        args_of(feedback),
        [
            TranslationArg::Int(2),
            TranslationArg::Component(display("Alpha"))
        ]
    );
}

#[test]
fn teleport_facing_turns_the_player() {
    let (mut state, alpha, _bravo) = two_ops();
    command(&mut state, 2, "tp 0 64 10");
    command(&mut state, 1, "tp Alpha 0 64 0 facing 0.5 64 10.5");
    let look = sent::<PlayerLookAt>(&alpha);
    assert_eq!(
        look,
        [PlayerLookAt {
            from_anchor: VarInt(0),
            x: 0.5,
            y: 64.0,
            z: 10.5,
            entity: None
        }]
    );
    // Facing +z is yaw 0, level is pitch 0.
    assert_eq!(state.players[&1].yaw(), 0.0);
    assert_eq!(state.players[&1].pitch(), 0.0);
    clear(&alpha);
    command(&mut state, 1, "tp Alpha 0 64 0 facing entity Bravo eyes");
    let look = &sent::<PlayerLookAt>(&alpha)[0];
    // Bravo's eye position: the float eye height 1.62 widened, as getEyeY adds it.
    assert_eq!(
        (look.x, look.y, look.z),
        (0.5, 64.0 + f64::from(1.62_f32), 10.5)
    );
    assert_eq!(
        look.entity,
        Some(LookAtEntity {
            entity_id: VarInt(state.players[&2].entity_id()),
            to_anchor: VarInt(1),
        })
    );
    assert!(state.players[&1].pitch() < 0.0, "looking up at the eyes");
}

#[test]
fn teleport_failures() {
    let (mut state, alpha, _bravo) = two_ops();
    command(&mut state, 1, "tp 0 64 40000000");
    assert_eq!(lines(&alpha), ["Invalid position for teleport"]);
    assert!(sent::<PlayerPosition>(&alpha).is_empty());
    assert_eq!(
        rcon(&mut state, "tp 0 64 0"),
        "An entity is required to run this command here"
    );
    assert_eq!(
        rcon(&mut state, "tp Alpha 1 64 1"),
        "Teleported Alpha to 1.500000, 64.000000, 1.500000"
    );
}

// --- teleport and entity tracking --------------------------------------------------------------

fn client_info() -> ClientInformation {
    ClientInformation {
        language: BoundedString("en_us".into()),
        view_distance: 10,
        chat_visibility: VarInt(0),
        chat_colors: true,
        skin_parts: 0x7F,
        main_hand: VarInt(1),
        text_filtering: false,
        allows_listing: true,
        particle_status: VarInt(0),
    }
}

/// Joins a creative player stored at `pos`, confirms the join teleport and reports it loaded.
fn join_loaded(
    state: &mut ServerState,
    storage: &plank_ports::testing::MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
    pos: [f64; 3],
) -> Recorder {
    storage.script_player(
        GameProfile::offline(name).id,
        PlayerLoadResult::Loaded(Box::new(PlayerData {
            stored: StoredPlayer {
                pos: Some(pos),
                rotation: Some([0.0, 0.0]),
                on_ground: true,
                dimension: Some("minecraft:overworld".to_owned()),
                game_type: Some(1),
                ..StoredPlayer::default()
            },
            raw: Arc::new(plank_nbt::Compound::new()),
        })),
    );
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: Some(client_info()),
            latency_ms: 0,
            address: None,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    let teleport = sent::<PlayerPosition>(&recorder).remove(0);
    let send = |state: &mut ServerState, packet| {
        state.handle(Inbound::Packet { connection, packet }, Instant::now());
    };
    send(
        state,
        Serverbound::AcceptTeleportation(AcceptTeleportation {
            teleport_id: teleport.teleport_id,
            x: teleport.x,
            y: teleport.y,
            z: teleport.z,
            yaw: teleport.yaw,
            pitch: teleport.pitch,
        }),
    );
    send(state, Serverbound::PlayerLoaded(PlayerLoaded));
    send(
        state,
        Serverbound::MovePlayerPos(MovePlayerPos {
            x: pos[0],
            y: pos[1],
            z: pos[2],
            flags: move_flags::ON_GROUND,
        }),
    );
    send(state, Serverbound::ClientTickEnd(ClientTickEnd));
    recorder
}

fn tick(state: &mut ServerState, storage: &plank_ports::testing::MemoryStorage, channel: &Channel) {
    state.tick(Instant::now());
    pump(state, storage, channel);
    let connections: Vec<ConnectionId> = state.players.keys().copied().collect();
    for connection in connections {
        state.handle(
            Inbound::Packet {
                connection,
                packet: Serverbound::ChunkBatchReceived(ChunkBatchReceived {
                    desired_chunks_per_tick: 64.0,
                }),
            },
            Instant::now(),
        );
    }
}

#[test]
fn viewers_see_a_command_teleport() {
    plank_mojang::testing::install_registries().expect("official server jar");
    let world = plank_ports::WorldInfo::transient(
        "world",
        5,
        SpawnPoint {
            pos: plank_types::BlockPos::new(8, -60, -9),
            yaw: 0.0,
            pitch: 0.0,
            ..Default::default()
        },
        plank_types::Difficulty::Easy,
        false,
    );
    let (mut state, storage, channel) = state_with(2, |_| {}, world);
    let _alpha = join_loaded(
        &mut state,
        &storage,
        &channel,
        1,
        "Alpha",
        [6.5, -60.0, 7.5],
    );
    let bravo = join_loaded(
        &mut state,
        &storage,
        &channel,
        2,
        "Bravo",
        [8.5, -60.0, -8.5],
    );
    for _ in 0..10 {
        tick(&mut state, &storage, &channel);
    }
    let entity = state.players[&1].entity_id();
    assert!(
        sent::<AddEntity>(&bravo)
            .iter()
            .any(|add| add.entity_id.0 == entity),
        "Bravo sees Alpha"
    );
    op(&mut state, "Alpha");
    let mark = packets(&bravo).len();
    command(&mut state, 1, "tp 20.5 -60 7.5");
    tick(&mut state, &storage, &channel);
    let syncs: Vec<EntityPositionSync> = packets(&bravo)
        .into_iter()
        .skip(mark)
        .filter(|(id, _)| *id == cb::ENTITY_POSITION_SYNC)
        .map(|(_, body)| plank_protocol::decode_exact::<EntityPositionSync>(&body).unwrap())
        .filter(|sync| sync.entity_id.0 == entity)
        .collect();
    assert_eq!(syncs.len(), 1, "{syncs:?}");
    assert_eq!(
        syncs[0].position.end_position(),
        Some(Vec3::new(20.5, -60.0, 7.5))
    );
}

// --- numeric feedback arguments ---------------------------------------------------------------

#[test]
fn numeric_feedback_arguments_are_numbers() {
    let (mut state, alpha, _bravo) = two_ops();
    command(&mut state, 1, "setworldspawn 1 64 2");
    // Paper's bytes (spikes.md (c)).
    let body = packets(&alpha)
        .into_iter()
        .find(|(id, _)| *id == cb::SYSTEM_CHAT)
        .unwrap()
        .1;
    assert_eq!(body, fixture("system_chat.setworldspawn.bin"));
    clear(&alpha);
    command(&mut state, 1, "list");
    let list = &chats(&alpha)[0];
    assert_eq!(args_of(list)[0], TranslationArg::Int(2));
    assert_eq!(args_of(list)[1], TranslationArg::Int(20));
    clear(&alpha);
    command(&mut state, 1, "time query gametime");
    assert!(matches!(
        args_of(&chats(&alpha)[0])[0],
        TranslationArg::Long(_)
    ));
}

/// `/plank tps` (also `/plank:plank tps`): operators get the TPS and the tick times, other
/// players cannot run it, and the console can.
#[test]
fn plank_tps_reports_the_tick_windows_to_operators_only() {
    let (mut state, alpha, charlie) = op_and_player();
    for line in ["plank tps", "plank:plank tps"] {
        command(&mut state, 1, line);
        let out = lines(&alpha);
        assert_eq!(out.len(), 2, "{line}: {out:?}");
        assert_eq!(out[0], "TPS from last 1m, 5m, 15m: 20.0, 20.0, 20.0");
        assert!(out[1].starts_with("Tick times (avg/min/max ms)"), "{out:?}");
        clear(&alpha);
    }
    command(&mut state, 3, "plank tps");
    assert!(
        lines(&charlie).iter().all(|l| l.starts_with("Unknown")),
        "{:?}",
        lines(&charlie)
    );
    let reply = rcon(&mut state, "plank tps");
    assert!(reply.contains("TPS from last 1m, 5m, 15m: 20.0"), "{reply}");
}
