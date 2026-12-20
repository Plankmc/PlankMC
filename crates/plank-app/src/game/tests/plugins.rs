//! ADR 0022 through the game loop: the join, quit, chat and command hooks, and the plugin
//! message channels.

use plank_game::hooks::recording::{Answer, Call, RecordingHooks};
use plank_game::hooks::{HookId, Observed};
use plank_ports::{ChannelHandler, ChannelMessage, PluginHost};
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::play::{
    Chat, ChatCommand, CustomPayload, LastSeenUpdate, PlayerChat, ServerboundCustomPayload,
    SystemChat,
};
use plank_protocol::types::{BoundedRawBytes, BoundedString};
use plank_types::Identifier;

use super::*;

/// A server whose application and rules ask `hooks`.
fn hooked() -> (
    ServerState,
    Arc<MemoryStorage>,
    Channel,
    Arc<RecordingHooks>,
) {
    let (mut state, storage, channel) = state(2);
    let hooks = Arc::new(RecordingHooks::new());
    install_hooks(&mut state, hooks.clone());
    (state, storage, channel, hooks)
}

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

fn sent<P: plank_protocol::Packet + Decode>(recorder: &Recorder) -> Vec<P> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == P::ID)
        .map(|(_, body)| plank_protocol::decode_exact::<P>(&body).unwrap())
        .collect()
}

fn clear(recorder: &Recorder) {
    recorder.0.lock().unwrap().clear();
}

fn say(state: &mut ServerState, connection: ConnectionId, message: &str) {
    let packet = play::Serverbound::Chat(Chat {
        message: BoundedString(message.to_owned()),
        timestamp: 1,
        salt: 7,
        signature: None,
        last_seen: LastSeenUpdate::default(),
    });
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

fn command(state: &mut ServerState, connection: ConnectionId, line: &str) {
    let packet = play::Serverbound::ChatCommand(ChatCommand {
        command: BoundedString(line.to_owned()),
    });
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

fn payload(state: &mut ServerState, connection: ConnectionId, channel: &str, data: &[u8]) {
    let packet = play::Serverbound::CustomPayload(ServerboundCustomPayload {
        channel: Identifier::parse(channel).unwrap(),
        data: BoundedRawBytes(data.to_vec()),
    });
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

fn mentions(chat: &SystemChat, text: &str) -> bool {
    format!("{:?}", chat.content).contains(text)
}

#[test]
fn join_and_quit_messages_can_change_or_disappear() {
    let (mut state, storage, rx, hooks) = hooked();
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    assert!(
        sent::<SystemChat>(&alpha)
            .iter()
            .any(|chat| mentions(chat, "multiplayer.player.joined"))
    );
    clear(&alpha);

    hooks.answer(
        HookId::Join,
        Answer::Message(Some(TextComponent::text("Bravo is here"))),
    );
    join(&mut state, &storage, &rx, 2, "Bravo");
    let chats = sent::<SystemChat>(&alpha);
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].content, TextComponent::text("Bravo is here"));
    clear(&alpha);

    hooks.answer(HookId::Join, Answer::Message(None));
    join(&mut state, &storage, &rx, 3, "Charlie");
    assert!(sent::<SystemChat>(&alpha).is_empty());

    hooks.answer(
        HookId::Quit,
        Answer::Message(Some(TextComponent::text("Bravo left early"))),
    );
    state.handle(Inbound::Leave { connection: 2 }, Instant::now());
    let chats = sent::<SystemChat>(&alpha);
    assert_eq!(chats.len(), 1);
    assert_eq!(chats[0].content, TextComponent::text("Bravo left early"));

    assert_eq!(hooks.calls_of(HookId::Join).len(), 3);
    let quits = hooks.calls_of(HookId::Quit);
    let [Call::Quit(_, quit)] = quits.as_slice() else {
        panic!("one quit call: {quits:?}");
    };
    assert_eq!(quit.name, "Bravo");
    let observed = hooks.observed();
    assert_eq!(
        observed
            .iter()
            .filter(|e| matches!(e, Observed::Joined(_)))
            .count(),
        3
    );
    assert!(observed.iter().any(|e| matches!(e, Observed::Quit(_))));
}

#[test]
fn chat_can_be_cancelled_or_rewritten() {
    let (mut state, storage, rx, hooks) = hooked();
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join(&mut state, &storage, &rx, 2, "Bravo");

    hooks.answer(HookId::Chat, Answer::Cancel);
    say(&mut state, 1, "secret");
    assert!(sent::<PlayerChat>(&alpha).is_empty());
    assert!(sent::<PlayerChat>(&bravo).is_empty());

    // Paper sends a changed message as the unsigned content; the body keeps the original.
    hooks.answer(HookId::Chat, Answer::Text("*****".to_owned()));
    say(&mut state, 1, "rude");
    for recorder in [&alpha, &bravo] {
        let chats = sent::<PlayerChat>(recorder);
        assert_eq!(chats.len(), 1);
        assert_eq!(chats[0].body.content, "rude");
        assert_eq!(
            chats[0].unsigned_content,
            Some(TextComponent::text("*****"))
        );
    }
    let chats = hooks.calls_of(HookId::Chat);
    assert_eq!(chats.len(), 2);
    assert!(
        hooks
            .observed()
            .iter()
            .any(|e| matches!(e, Observed::ChatSent { message, .. } if message == "*****"))
    );

    // Allowed again, nothing changes.
    hooks.allow(HookId::Chat);
    clear(&bravo);
    say(&mut state, 1, "hello");
    assert_eq!(sent::<PlayerChat>(&bravo)[0].unsigned_content, None);
}

#[test]
fn commands_can_be_cancelled_or_rewritten() {
    let (mut state, storage, rx, hooks) = hooked();
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    clear(&alpha);

    hooks.answer(HookId::Command, Answer::Cancel);
    command(&mut state, 1, "list");
    assert!(sent::<SystemChat>(&alpha).is_empty());

    hooks.answer(HookId::Command, Answer::Text("list".to_owned()));
    command(&mut state, 1, "no_such_command");
    let chats = sent::<SystemChat>(&alpha);
    assert_eq!(chats.len(), 1);
    assert!(mentions(&chats[0], "commands.list.players"));
    let calls = hooks.calls_of(HookId::Command);
    let [Call::Command(_, first), Call::Command(_, second)] = calls.as_slice() else {
        panic!("two command calls: {calls:?}");
    };
    assert_eq!(
        (first.command.as_str(), second.command.as_str()),
        ("list", "no_such_command")
    );
    let run: Vec<String> = hooks
        .observed()
        .into_iter()
        .filter_map(|e| match e {
            Observed::CommandRun { command, .. } => Some(command),
            _ => None,
        })
        .collect();
    assert_eq!(run, ["list"]);
}

/// Answers every message on its channel with the same payload.
struct Echo;

impl ChannelHandler for Echo {
    fn on_message(&self, message: &ChannelMessage) -> Vec<ChannelMessage> {
        vec![message.clone()]
    }
}

/// A plugin host listening on `test:echo`.
struct EchoHost;

impl PluginHost for EchoHost {
    fn name(&self) -> &'static str {
        "echo"
    }

    fn channels(&self) -> Vec<(String, Arc<dyn ChannelHandler>)> {
        vec![("test:echo".to_owned(), Arc::new(Echo))]
    }
}

#[test]
fn without_a_plugin_host_no_payload_goes_out_and_payloads_are_dropped() {
    let (mut state, storage, rx) = state(2);
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    payload(&mut state, 1, "test:echo", b"ping");
    assert!(!alpha.packet_ids().contains(&cb::CUSTOM_PAYLOAD));
}

#[test]
fn channels_are_announced_routed_and_tracked() {
    let ports = AppPorts {
        plugins: Arc::new(EchoHost),
        ..test_ports()
    };
    let (mut state, storage, rx) = state_full(2, |_| {}, info(), |_| {}, ports);
    let alpha = join(&mut state, &storage, &rx, 1, "Alpha");
    // `minecraft:register` with the host's channels right after the login packet.
    let ids = alpha.packet_ids();
    let login = ids.iter().position(|id| *id == cb::LOGIN).unwrap();
    assert_eq!(ids[login + 1], cb::CUSTOM_PAYLOAD);
    let announced = sent::<CustomPayload>(&alpha);
    assert_eq!(announced.len(), 1);
    assert_eq!(announced[0].channel.as_str(), "minecraft:register");
    assert_eq!(announced[0].data.0, b"test:echo\0");
    clear(&alpha);

    // A message on a registered channel reaches its handler; the answer goes back.
    payload(&mut state, 1, "test:echo", b"ping");
    let answers = sent::<CustomPayload>(&alpha);
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0].channel.as_str(), "test:echo");
    assert_eq!(answers[0].data.0, b"ping");
    clear(&alpha);
    // Any other channel is dropped.
    payload(&mut state, 1, "other:channel", b"ping");
    assert!(sent::<CustomPayload>(&alpha).is_empty());

    // The client's own channels.
    payload(&mut state, 1, "minecraft:register", b"a:b\0c:d");
    assert_eq!(state.channels.of_player(1), ["a:b", "c:d"]);
    payload(&mut state, 1, "minecraft:unregister", b"a:b");
    assert_eq!(state.channels.of_player(1), ["c:d"]);
    assert!(!state.players[&1].is_disconnected());
    // An invalid name kicks, as Paper does.
    payload(&mut state, 1, "minecraft:register", b"NoNamespace");
    assert!(state.players[&1].is_disconnected());
    // The answer goes to `send_plugin_message`'s target only when online.
    assert!(!state.send_plugin_message(uuid_of("Nobody"), "test:echo", b"x"));
}
