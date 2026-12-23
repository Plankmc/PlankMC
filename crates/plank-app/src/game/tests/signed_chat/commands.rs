//! Signed command arguments (`chat_command_signed`), checked from the receiving side: every
//! `player_chat` a receiver gets goes through [`Client`], which applies the rules a client
//! applies to a sender whose chat session it was told about. Ordinary chat of the same sender
//! runs before and after each command, so a command that leaves the chain in a bad state shows.

use plank_data::GameVersion;
use plank_game::hooks::{Command, Decision, GameHooks, Observed, Scope};
use plank_ports::NameAndId;
use plank_protocol::crypto::PlayerKey;
use plank_protocol::packets::play::{
    ChatCommand, DisguisedChat, FilterMask, PackedSignature, PlayerChat, PlayerInfoUpdate,
    Serverbound,
};

use super::super::super::chat::{ChatVisibility, chat_type_id, display_name};
use super::super::super::scoreboard::{apply_team_format, team_for_holder};
use super::super::super::secure_chat::SignatureCache;
use super::super::commands_players::with_logs;
use super::*;

/// The sender's session as a receiver knows it, with the receiver's verdict on its chain.
struct KnownSender {
    session_id: Uuid,
    key: PlayerKey,
    expires_at: i64,
    last: Option<SignedMessage>,
    broken: bool,
}

/// Everything a client compares when it gets a message again: the link, the signature, the
/// signed body, the unsigned content and the filter.
#[derive(PartialEq)]
struct SignedMessage {
    index: i32,
    signature: Option<MessageSignature>,
    content: String,
    timestamp: i64,
    salt: i64,
    last_seen: Vec<MessageSignature>,
    unsigned_content: Option<TextComponent>,
    filter_mask: FilterMask,
}

impl SignedMessage {
    fn of(chat: &PlayerChat, last_seen: &[MessageSignature]) -> Self {
        Self {
            index: chat.index.0,
            signature: chat.signature.clone(),
            content: chat.body.content.clone(),
            timestamp: chat.body.timestamp,
            salt: chat.body.salt,
            last_seen: last_seen.to_vec(),
            unsigned_content: chat.unsigned_content.clone(),
            filter_mask: chat.filter_mask.clone(),
        }
    }
}

/// The receiving side of one connection: the sessions it was told about, its signature cache
/// and the next global index it expects.
struct Client {
    recorder: Recorder,
    seen: usize,
    senders: HashMap<Uuid, KnownSender>,
    cache: SignatureCache,
    next_global: i32,
}

impl Client {
    fn new(recorder: Recorder) -> Self {
        Self {
            recorder,
            seen: 0,
            senders: HashMap::new(),
            cache: SignatureCache::default(),
            next_global: 0,
        }
    }

    /// Takes the packets that arrived since the last call and returns the chat messages, each
    /// one accepted by the client's rules.
    #[track_caller]
    fn read(&mut self) -> Vec<PlayerChat> {
        let all = packets(&self.recorder);
        let new = all[self.seen..].to_vec();
        self.seen = all.len();
        let mut messages = Vec::new();
        for (id, body) in new {
            if id == plank_protocol::ids::play::clientbound::PLAYER_INFO_UPDATE {
                self.learn(&decoded::<PlayerInfoUpdate>(&body));
            } else if id == plank_protocol::ids::play::clientbound::PLAYER_CHAT {
                let chat = decoded::<PlayerChat>(&body);
                if let Err(reason) = self.accept(&chat) {
                    panic!("the client refuses '{}': {reason}", chat.body.content);
                }
                messages.push(chat);
            }
        }
        messages
    }

    fn learn(&mut self, update: &PlayerInfoUpdate) {
        for entry in &update.entries {
            let Some(data) = &entry.chat_session else {
                continue;
            };
            let id = entry.profile.id;
            if self
                .senders
                .get(&id)
                .is_some_and(|known| known.session_id == data.session_id)
            {
                continue;
            }
            self.senders.insert(
                id,
                KnownSender {
                    session_id: data.session_id,
                    key: PlayerKey::parse(&data.public_key.key.0).unwrap(),
                    expires_at: data.public_key.expires_at,
                    last: None,
                    broken: false,
                },
            );
        }
    }

    fn accept(&mut self, chat: &PlayerChat) -> Result<(), &'static str> {
        if chat.global_index.0 != self.next_global {
            return Err("unexpected global index");
        }
        self.next_global += 1;
        let last_seen: Vec<MessageSignature> = chat
            .body
            .last_seen
            .iter()
            .map(|packed| match packed {
                PackedSignature::Full(signature) => Ok(signature.clone()),
                PackedSignature::Id(id) => {
                    self.cache.get(*id).cloned().ok_or("unknown signature id")
                }
            })
            .collect::<Result<_, _>>()?;
        if let Some(known) = self.senders.get_mut(&chat.sender) {
            let valid = !known.broken && Self::verify(known, chat, &last_seen).is_ok();
            if !valid {
                known.broken = true;
                return Err("a sender with a session must send a valid signed chain");
            }
            known.last = Some(SignedMessage::of(chat, &last_seen));
        }
        if let Some(signature) = &chat.signature {
            self.cache.push(&last_seen, signature.clone());
        }
        Ok(())
    }

    fn verify(
        known: &KnownSender,
        chat: &PlayerChat,
        last_seen: &[MessageSignature],
    ) -> Result<(), &'static str> {
        if known.expires_at < now_ms() {
            return Err("expired key");
        }
        let signature = chat.signature.as_ref().ok_or("no signature")?;
        let link = SignedLink {
            index: chat.index.0,
            sender: chat.sender,
            session: known.session_id,
        };
        let body = SignedBody {
            content: &chat.body.content,
            timestamp: chat.body.timestamp,
            salt: chat.body.salt,
            last_seen,
        };
        if !known
            .key
            .verify_sha256(&signed_payload(link, &body), signature.0.as_slice())
        {
            return Err("bad signature");
        }
        match &known.last {
            // The same message again (several targets) is fine; otherwise the index rises.
            Some(last)
                if *last != SignedMessage::of(chat, last_seen) && chat.index.0 <= last.index =>
            {
                Err("index not after the last one")
            }
            _ => Ok(()),
        }
    }
}

const ALPHA: ConnectionId = 1;
const BRAVO: ConnectionId = 2;

/// `Alpha` (op) and `Bravo` in one server, both on red team.
struct Table {
    state: ServerState,
    alpha: Client,
    bravo: Client,
}

/// How a [`Table`] is set up.
#[derive(Clone, Copy)]
struct Setup {
    enforce: bool,
    /// Whether `Alpha` and `Bravo` send a chat session.
    sessions: bool,
}

const SIGNED: Setup = Setup {
    enforce: false,
    sessions: true,
};

fn session_of(name: &str) -> Uuid {
    Uuid::from_u128(uuid_of(name).as_u128() ^ 0x5e55)
}

impl Table {
    fn new(setup: Setup) -> Self {
        Self::with_ports(setup, |_| {})
    }

    fn with_ports(setup: Setup, change: impl FnOnce(&mut crate::AppPorts)) -> Self {
        let authority = Arc::new(TestAuthority::new(true));
        let cache = Arc::new(RecordingCache::default());
        let mut app_ports = ports(&authority, &cache);
        change(&mut app_ports);
        let (mut state, storage, channel) = state_full(
            2,
            |_| {},
            info(),
            |settings| {
                settings.proxy_online_mode = setup.enforce;
                settings.enforce_secure_profile = setup.enforce;
            },
            app_ports,
        );
        let alpha = join(&mut state, &storage, &channel, ALPHA, "Alpha");
        let bravo = join(&mut state, &storage, &channel, BRAVO, "Bravo");
        assert!(
            state
                .admin
                .op(NameAndId::of(&GameProfile::offline("Alpha")))
        );
        let mut table = Self {
            state,
            alpha: Client::new(alpha),
            bravo: Client::new(bravo),
        };
        table.console("team add red");
        table.console("team join red @a");
        if setup.sessions {
            for (connection, name) in [(ALPHA, "Alpha"), (BRAVO, "Bravo")] {
                send_session(
                    &mut table.state,
                    connection,
                    session(uuid_of(name), session_of(name), now_ms() + 600_000, true),
                );
            }
        }
        table.alpha.read();
        table.bravo.read();
        table
    }

    /// `name`'s display name as commands see it: in the red team's format.
    fn named(&self, name: &str) -> TextComponent {
        let board = &self.state.scoreboard.board;
        apply_team_format(
            &display_name(name, uuid_of(name)),
            TextComponent::text(name),
            &team_for_holder(board, name).unwrap(),
        )
    }

    fn console(&mut self, line: &str) {
        self.state.handle(
            Inbound::Console {
                line: line.to_owned(),
            },
            Instant::now(),
        );
    }

    fn chat_packet(name: &str, index: i32, content: &str, timestamp: i64) -> Chat {
        chat(
            uuid_of(name),
            session_of(name),
            index,
            content,
            timestamp,
            &[],
            LastSeenUpdate::default(),
        )
    }

    /// Ordinary chat of `name` at chain `index`; both clients must accept it.
    #[track_caller]
    fn talk(&mut self, connection: ConnectionId, name: &str, index: i32) {
        let content = format!("plain {index}");
        let packet = Self::chat_packet(name, index, &content, now_ms());
        send_chat(&mut self.state, connection, packet);
        for client in [&mut self.alpha, &mut self.bravo] {
            let got = client.read();
            assert_eq!(got.len(), 1, "ordinary chat {index} of {name} is relayed");
            assert_eq!(got[0].body.content, content);
        }
    }

    /// `chat_command_signed` with `entries` as they are.
    fn command_packet(
        &mut self,
        connection: ConnectionId,
        command: &str,
        timestamp: i64,
        entries: Vec<(&str, MessageSignature)>,
        last_seen: LastSeenUpdate,
    ) {
        send(
            &mut self.state,
            connection,
            play::Serverbound::ChatCommandSigned(ChatCommandSigned {
                command: BoundedString(command.to_owned()),
                timestamp,
                salt: 11,
                argument_signatures: ArgumentSignatures(
                    entries
                        .into_iter()
                        .map(|(name, signature)| ArgumentSignature {
                            name: BoundedString(name.to_owned()),
                            signature,
                        })
                        .collect(),
                ),
                last_seen,
            }),
        );
    }

    /// A command of `name` with its one argument signed at chain `index`, as a client does.
    fn command(
        &mut self,
        connection: ConnectionId,
        name: &str,
        command: &str,
        argument: (&str, &str),
        index: i32,
    ) -> MessageSignature {
        let timestamp = now_ms();
        let signature = sign(name, index, argument.1, timestamp, &[]);
        self.command_packet(
            connection,
            command,
            timestamp,
            vec![(argument.0, signature.clone())],
            LastSeenUpdate::default(),
        );
        signature
    }

    fn unsigned_command(&mut self, connection: ConnectionId, command: &str) {
        send(
            &mut self.state,
            connection,
            Serverbound::ChatCommand(ChatCommand {
                command: BoundedString(command.to_owned()),
            }),
        );
    }
}

fn sign(
    name: &str,
    index: i32,
    content: &str,
    timestamp: i64,
    last_seen: &[MessageSignature],
) -> MessageSignature {
    chat(
        uuid_of(name),
        session_of(name),
        index,
        content,
        timestamp,
        last_seen,
        LastSeenUpdate::default(),
    )
    .signature
    .unwrap()
}

fn disguised(recorder: &Recorder) -> Vec<DisguisedChat> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == plank_protocol::ids::play::clientbound::DISGUISED_CHAT)
        .map(|(_, body)| decoded(&body))
        .collect()
}

fn reds(recorder: &Recorder) -> Vec<TextComponent> {
    system_chats(recorder)
        .into_iter()
        .map(|chat| chat.content)
        .filter(|content| content.style.color == Some(TextColor::Named(NamedColor::Red)))
        .collect()
}

fn both_versions(test: impl Fn()) {
    for version in [GameVersion::V26_3, GameVersion::V26_4] {
        plank_data::game_data::with_version(version, &test);
    }
}

fn type_name(chat: &PlayerChat) -> i32 {
    chat.chat_type.chat_type
}

/// One relayed command message as a receiver saw it.
#[track_caller]
fn assert_signed(
    chat: &PlayerChat,
    kind: &str,
    index: i32,
    content: &str,
    signature: &MessageSignature,
) {
    assert_eq!(type_name(chat), chat_type_id(kind), "{content}");
    assert_eq!(chat.sender, uuid_of("Alpha"), "{content}");
    assert_eq!(chat.index.0, index, "{content}");
    assert_eq!(chat.body.content, content);
    assert_eq!(chat.body.salt, 11, "{content}");
    assert_eq!(chat.signature.as_ref(), Some(signature), "{content}");
}

#[test]
fn command_messages_are_relayed_signed_between_ordinary_chat() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        table.talk(ALPHA, "Alpha", 0);

        let signature = table.command(ALPHA, "Alpha", "msg Bravo hi @s", ("message", "hi @s"), 1);
        let (own, other) = (table.alpha.read(), table.bravo.read());
        assert_eq!((own.len(), other.len()), (1, 1));
        assert_signed(
            &own[0],
            "minecraft:msg_command_outgoing",
            1,
            "hi @s",
            &signature,
        );
        assert_signed(
            &other[0],
            "minecraft:msg_command_incoming",
            1,
            "hi @s",
            &signature,
        );
        assert_eq!(own[0].chat_type.target_name, Some(table.named("Bravo")));
        assert_eq!(other[0].chat_type.target_name, None);
        assert_eq!(
            other[0].unsigned_content,
            Some(TextComponent::text("hi ").append(table.named("Alpha"))),
            "the selector is resolved in the unsigned content only"
        );
        table.talk(ALPHA, "Alpha", 2);

        let mut index = 3;
        for (command, argument, content, kind) in [
            (
                "tell Bravo a",
                "message",
                "a",
                "minecraft:msg_command_incoming",
            ),
            (
                "w Bravo b",
                "message",
                "b",
                "minecraft:msg_command_incoming",
            ),
            ("me waves", "action", "waves", "minecraft:emote_command"),
            ("say all", "message", "all", "minecraft:say_command"),
            (
                "teammsg team",
                "message",
                "team",
                "minecraft:team_msg_command_incoming",
            ),
            (
                "tm again",
                "message",
                "again",
                "minecraft:team_msg_command_incoming",
            ),
        ] {
            let signature = table.command(ALPHA, "Alpha", command, (argument, content), index);
            table.alpha.read();
            let other = table.bravo.read();
            assert_eq!(other.len(), 1, "{command}");
            assert_signed(&other[0], kind, index, content, &signature);
            table.talk(ALPHA, "Alpha", index + 1);
            index += 2;
        }
        // The receiver's own chain is untouched.
        table.talk(BRAVO, "Bravo", 0);
        assert!(disguised(&table.bravo.recorder).is_empty());
        assert!(reds(&table.alpha.recorder).is_empty());
    });
}

/// What a command's signature covers includes the sender's acknowledgements, and each receiver
/// gets them packed from its own cache; several targets repeat one signed message.
#[test]
fn acknowledged_messages_are_signed_into_a_command_and_packed_per_receiver() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        send_chat(
            &mut table.state,
            ALPHA,
            Table::chat_packet("Alpha", 0, "first", now_ms()),
        );
        let first = table.alpha.read()[0].signature.clone().unwrap();
        table.bravo.read();

        let timestamp = now_ms();
        let seen = std::slice::from_ref(&first);
        let signature = sign("Alpha", 1, "both", timestamp, seen);
        table.command_packet(
            ALPHA,
            "msg @a both",
            timestamp,
            vec![("message", signature.clone())],
            ack_for(seen),
        );
        let (own, other) = (table.alpha.read(), table.bravo.read());
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].body.last_seen, [PackedSignature::Id(0)]);
        assert_eq!(own.len(), 3, "two outgoing lines and one incoming");
        assert!(
            own.iter()
                .all(|chat| chat.signature == Some(signature.clone()))
        );
    });
}

/// `/kick`, `/ban` and `/ban-ip` reasons are message arguments too: a client signs them, so
/// they take a chain link although nothing is relayed.
#[test]
fn a_reason_argument_takes_its_chain_link() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        table.command(ALPHA, "Alpha", "kick Nobody rude", ("reason", "rude"), 0);
        assert!(table.bravo.read().is_empty());
        table.talk(ALPHA, "Alpha", 1);
    });
}

#[track_caller]
fn assert_refused(table: &mut Table, key: &str) {
    assert!(table.alpha.read().is_empty(), "nothing is echoed");
    assert!(table.bravo.read().is_empty(), "nothing is relayed");
    assert!(disguised(&table.alpha.recorder).is_empty());
    assert!(disguised(&table.bravo.recorder).is_empty());
    assert_eq!(reds(&table.alpha.recorder).last(), Some(&red(key)));
}

#[test]
fn a_wrong_signature_refuses_the_command_and_breaks_the_chain() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        table.talk(ALPHA, "Alpha", 0);
        let timestamp = now_ms();
        let signature = sign("Alpha", 1, "something else", timestamp, &[]);
        table.command_packet(
            ALPHA,
            "me waves",
            timestamp,
            vec![("action", signature)],
            LastSeenUpdate::default(),
        );
        assert_refused(&mut table, "chat.disabled.invalid_signature");
        send_chat(
            &mut table.state,
            ALPHA,
            Table::chat_packet("Alpha", 1, "after", now_ms()),
        );
        assert_refused(&mut table, "chat.disabled.chain_broken");
        assert!(kick_text(&table.alpha.recorder).is_none());
    });
}

fn kick_text(recorder: &Recorder) -> Option<Vec<u8>> {
    packets(recorder)
        .into_iter()
        .find(|(id, _)| *id == plank_protocol::ids::play::clientbound::DISCONNECT)
        .map(|(_, body)| body)
}

#[test]
fn a_missing_signature_refuses_the_command_and_keeps_the_chain() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        table.talk(ALPHA, "Alpha", 0);
        table.command_packet(
            ALPHA,
            "me waves",
            now_ms(),
            Vec::new(),
            LastSeenUpdate::default(),
        );
        assert_refused(&mut table, "chat.disabled.missingProfileKey");
        table.talk(ALPHA, "Alpha", 1);
    });
}

#[test]
fn a_signature_for_another_argument_refuses_the_command_and_breaks_the_chain() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        table.command(ALPHA, "Alpha", "me waves", ("message", "waves"), 0);
        assert_refused(&mut table, "chat.disabled.invalid_command_signature");
        send_chat(
            &mut table.state,
            ALPHA,
            Table::chat_packet("Alpha", 0, "after", now_ms()),
        );
        assert_refused(&mut table, "chat.disabled.chain_broken");
    });
}

#[test]
fn an_expired_key_or_an_older_timestamp_refuses_the_command() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        send_chat(
            &mut table.state,
            ALPHA,
            Table::chat_packet("Alpha", 0, "now", now_ms()),
        );
        table.alpha.read();
        table.bravo.read();
        let timestamp = now_ms() - 60_000;
        let signature = sign("Alpha", 1, "late", timestamp, &[]);
        table.command_packet(
            ALPHA,
            "me late",
            timestamp,
            vec![("action", signature)],
            LastSeenUpdate::default(),
        );
        assert_refused(&mut table, "chat.disabled.out_of_order_chat");

        let mut table = Table::new(Setup {
            enforce: false,
            sessions: false,
        });
        send_session(
            &mut table.state,
            ALPHA,
            session(
                uuid_of("Alpha"),
                session_of("Alpha"),
                now_ms() - 1_000,
                true,
            ),
        );
        table.alpha.read();
        table.command(ALPHA, "Alpha", "me old", ("action", "old"), 0);
        assert_refused(&mut table, "chat.disabled.expiredProfileKey");
    });
}

#[test]
fn an_unsigned_command_with_a_message_is_a_system_message_or_refused_when_enforced() {
    both_versions(|| {
        // Not enforced: it runs, as a disguised chat, which every client accepts.
        let mut table = Table::new(SIGNED);
        table.talk(ALPHA, "Alpha", 0);
        table.unsigned_command(ALPHA, "me waves");
        assert!(table.alpha.read().is_empty());
        assert!(table.bravo.read().is_empty());
        assert_eq!(disguised(&table.bravo.recorder).len(), 1);
        table.talk(ALPHA, "Alpha", 1);

        // Enforced: refused; a command without a message argument still runs.
        let mut table = Table::new(Setup {
            enforce: true,
            sessions: true,
        });
        table.talk(ALPHA, "Alpha", 0);
        table.unsigned_command(ALPHA, "me waves");
        assert_refused(&mut table, "chat.disabled.invalid_command_signature");
        let before = system_chats(&table.alpha.recorder).len();
        table.unsigned_command(ALPHA, "list");
        assert_eq!(system_chats(&table.alpha.recorder).len(), before + 1);
        table.talk(ALPHA, "Alpha", 1);
    });
}

/// Without a session the sender's clients accept unsigned messages, so the signed command's
/// argument stays the sender's (unsigned) player chat; enforced, it is refused.
#[test]
fn without_a_session_the_message_is_unsigned_player_chat_or_refused_when_enforced() {
    both_versions(|| {
        let offline = Setup {
            enforce: false,
            sessions: false,
        };
        let mut table = Table::new(offline);
        let alpha_name = table.named("Alpha");
        for (command, content) in [("msg Bravo hi @s", "hi @s"), ("teammsg hello", "hello")] {
            table.command_packet(
                ALPHA,
                command,
                now_ms(),
                Vec::new(),
                LastSeenUpdate::default(),
            );
            let (own, other) = (table.alpha.read(), table.bravo.read());
            assert_eq!((own.len(), other.len()), (1, 1), "{command}");
            let chat = &other[0];
            assert_eq!(chat.sender, uuid_of("Alpha"));
            assert_eq!(chat.index.0, 0);
            assert_eq!(chat.signature, None);
            assert_eq!(chat.body.content, content);
            assert_eq!(chat.body.salt, 0);
            assert!(chat.body.last_seen.is_empty());
            if content == "hi @s" {
                assert_eq!(
                    chat.unsigned_content,
                    Some(TextComponent::text("hi ").append(alpha_name.clone()))
                );
                assert_eq!(
                    type_name(chat),
                    chat_type_id("minecraft:msg_command_incoming")
                );
                assert_eq!(chat.chat_type.name, alpha_name);
                assert_eq!(own[0].chat_type.target_name, Some(table.named("Bravo")));
            }
        }
        assert!(disguised(&table.bravo.recorder).is_empty());

        let mut table = Table::new(Setup {
            enforce: true,
            sessions: false,
        });
        table.command_packet(
            ALPHA,
            "me waves",
            now_ms(),
            Vec::new(),
            LastSeenUpdate::default(),
        );
        assert_refused(&mut table, "chat.disabled.missingProfileKey");
    });
}

/// A client does not sign what follows `execute ... run`, so it goes out as a system message.
#[test]
fn a_message_after_execute_run_is_a_system_message() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        table.talk(ALPHA, "Alpha", 0);
        for command in ["execute run say hi", "execute run msg Alpha yo"] {
            table.command_packet(
                ALPHA,
                command,
                now_ms(),
                Vec::new(),
                LastSeenUpdate::default(),
            );
            assert!(table.alpha.read().is_empty(), "{command}");
            assert!(table.bravo.read().is_empty(), "{command}");
        }
        // `say`, then both lines of the message to oneself.
        assert_eq!(disguised(&table.alpha.recorder).len(), 3);
        table.talk(ALPHA, "Alpha", 1);
    });
}

#[test]
fn a_receiver_who_hides_chat_gets_nothing_and_the_chain_goes_on() {
    both_versions(|| {
        let mut table = Table::new(SIGNED);
        table
            .state
            .players
            .get_mut(&BRAVO)
            .unwrap()
            .chat_mut()
            .set_visibility(ChatVisibility::Hidden);
        table.command(ALPHA, "Alpha", "me waves", ("action", "waves"), 0);
        assert_eq!(table.alpha.read().len(), 1);
        assert!(table.bravo.read().is_empty());
        assert_eq!(
            table.state.players[&BRAVO].signed_chat().tracked_count(),
            20
        );
    });
}

/// A plugin that replaces one command line and cancels another.
#[derive(Debug)]
struct Rewrite;

impl GameHooks for Rewrite {
    fn command(&self, _scope: Scope, event: &Command) -> Decision<String> {
        match event.command.as_str() {
            "me original" => Decision::Modify("me changed".to_owned()),
            "me cancelled" => Decision::Cancel,
            _ => Decision::Allow,
        }
    }
}

/// A changed command keeps no signature, a cancelled one shows nothing; both take their link.
#[test]
fn a_hook_that_changes_or_cancels_a_signed_command_keeps_the_chain() {
    both_versions(|| {
        let mut table = Table::with_ports(SIGNED, |ports| ports.hooks = Arc::new(Rewrite));
        table.command(ALPHA, "Alpha", "me original", ("action", "original"), 0);
        assert!(table.alpha.read().is_empty());
        assert!(table.bravo.read().is_empty());
        assert_eq!(disguised(&table.bravo.recorder).len(), 1);
        table.command(ALPHA, "Alpha", "me cancelled", ("action", "cancelled"), 1);
        assert!(table.bravo.read().is_empty());
        table.talk(ALPHA, "Alpha", 2);
    });
}

#[test]
fn a_signed_command_succeeds_under_enforcement() {
    both_versions(|| {
        let mut table = Table::new(Setup {
            enforce: true,
            sessions: true,
        });
        table.talk(ALPHA, "Alpha", 0);
        let signature = table.command(ALPHA, "Alpha", "me waves", ("action", "waves"), 1);
        assert_eq!(table.alpha.read().len(), 1);
        let other = table.bravo.read();
        assert_eq!(other.len(), 1);
        assert_signed(&other[0], "minecraft:emote_command", 1, "waves", &signature);
        table.talk(ALPHA, "Alpha", 2);
        assert!(reds(&table.alpha.recorder).is_empty());
    });
}

#[test]
fn a_signed_command_on_a_broken_chain_is_refused() {
    both_versions(|| {
        for enforce in [false, true] {
            let mut table = Table::new(Setup {
                enforce,
                sessions: true,
            });
            let timestamp = now_ms();
            let wrong = sign("Alpha", 0, "something else", timestamp, &[]);
            table.command_packet(
                ALPHA,
                "me waves",
                timestamp,
                vec![("action", wrong)],
                LastSeenUpdate::default(),
            );
            assert_refused(&mut table, "chat.disabled.invalid_signature");
            table.command(ALPHA, "Alpha", "me again", ("action", "again"), 0);
            assert_refused(&mut table, "chat.disabled.chain_broken");
        }
    });
}

/// A plugin that records the command lines it is asked about and the ones that ran, and
/// rewrites one.
#[derive(Debug, Default)]
struct Watch {
    seen: Mutex<Vec<String>>,
}

impl Watch {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().unwrap())
    }

    fn push(&self, line: String) {
        self.seen.lock().unwrap().push(line);
    }
}

impl GameHooks for Watch {
    fn observes(&self) -> bool {
        true
    }

    fn observe(&self, _scope: Scope, event: &Observed) {
        if let Observed::CommandRun { command, .. } = event {
            self.push(format!("ran {command}"));
        }
    }

    fn command(&self, _scope: Scope, event: &Command) -> Decision<String> {
        self.push(format!("asked {}", event.command));
        if event.command == "me original" {
            Decision::Modify("me changed".to_owned())
        } else {
            Decision::Allow
        }
    }
}

fn watched(setup: Setup) -> (Table, Arc<Watch>) {
    let watch = Arc::new(Watch::default());
    let hooks = Arc::clone(&watch);
    let table = Table::with_ports(setup, |ports| ports.hooks = hooks);
    watch.take();
    (table, watch)
}

fn assert_logged(logs: &[String], command: &str) {
    let line = format!("Alpha issued server command: /{command}");
    assert!(logs.iter().any(|logged| *logged == line), "{logs:?}");
}

/// The log line and the hook come before the signatures are checked, with the line as the
/// client sent it.
#[test]
fn a_signed_command_is_logged_and_shown_to_the_hook_before_it_is_verified() {
    let (mut table, watch) = watched(SIGNED);
    let logs = with_logs(|| {
        table.command(ALPHA, "Alpha", "me waves", ("message", "waves"), 0);
    });
    assert_refused(&mut table, "chat.disabled.invalid_command_signature");
    assert_eq!(watch.take(), ["asked me waves"]);
    assert_logged(&logs, "me waves");

    let (mut table, watch) = watched(SIGNED);
    let logs = with_logs(|| {
        table.command(ALPHA, "Alpha", "me original", ("action", "original"), 0);
    });
    assert_eq!(watch.take(), ["asked me original", "ran me changed"]);
    assert_logged(&logs, "me original");
}

#[test]
fn a_refused_unsigned_command_is_asked_about_but_did_not_run() {
    let (mut table, watch) = watched(Setup {
        enforce: true,
        sessions: true,
    });
    let logs = with_logs(|| table.unsigned_command(ALPHA, "me waves"));
    assert_refused(&mut table, "chat.disabled.invalid_command_signature");
    assert_eq!(watch.take(), ["asked me waves"]);
    assert_logged(&logs, "me waves");
    table.unsigned_command(ALPHA, "list");
    assert_eq!(watch.take(), ["asked list", "ran list"]);
}
