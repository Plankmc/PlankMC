//! Join and quit messages, the tab list and player chat (M4 W1-C), checked against the bytes
//! of the live Paper capture (`tests/fixtures/26.3/m4/`) where the offline UUIDs match.

use std::io::Write;
use std::net::SocketAddr;

use plank_protocol::Encode;
use plank_protocol::ids::play::clientbound as cb;
use plank_protocol::packets::configuration::ClientInformation;
use plank_protocol::packets::play::{
    Chat, LastSeenUpdate, PlayerChat, PlayerInfoUpdate, SystemChat, player_info_action,
};
use plank_protocol::types::BoundedString;
use plank_types::text::{NamedColor, TextColor};
use tracing_subscriber::fmt::MakeWriter;

use super::*;

const JOINED: &[u8] =
    include_bytes!("../../../../../tests/fixtures/26.3/m4/system_chat.joined.bin");
const LEFT: &[u8] = include_bytes!("../../../../../tests/fixtures/26.3/m4/system_chat.left.bin");
const INFO_ALPHA: &[u8] =
    include_bytes!("../../../../../tests/fixtures/26.3/m4/player_info_update.alpha.bin");
const INFO_BRAVO: &[u8] =
    include_bytes!("../../../../../tests/fixtures/26.3/m4/player_info_update.bravo.bin");
const INFO_REMOVE: &[u8] =
    include_bytes!("../../../../../tests/fixtures/26.3/m4/player_info_remove.bin");
const PLAYER_CHAT: &[u8] = include_bytes!("../../../../../tests/fixtures/26.3/m4/player_chat.bin");

/// The packet ids the social views keep.
const SOCIAL: [i32; 4] = [
    cb::SYSTEM_CHAT,
    cb::PLAYER_INFO_UPDATE,
    cb::PLAYER_INFO_REMOVE,
    cb::PLAYER_CHAT,
];

/// Client information like the capture's clients (all skin parts, full chat).
fn client_info(skin_parts: u8, chat_visibility: i32) -> ClientInformation {
    ClientInformation {
        language: BoundedString("en_us".to_owned()),
        view_distance: 4,
        chat_visibility: VarInt(chat_visibility),
        chat_colors: true,
        skin_parts,
        main_hand: VarInt(1),
        text_filtering: false,
        allows_listing: true,
        particle_status: VarInt(0),
    }
}

fn address(port: u16) -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], port))
}

/// Joins `name` with client information and a socket address and places it.
fn join_with(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
    info: Option<ClientInformation>,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile: GameProfile::offline(name),
            client_info: info,
            latency_ms: 0,
            address: Some(address(50_000 + u16::try_from(connection).unwrap())),
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    pump(state, storage, channel);
    assert!(state.players.contains_key(&connection), "{name} was placed");
    recorder
}

/// A player with the capture's client settings.
fn join_full(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
) -> Recorder {
    join_with(
        state,
        storage,
        channel,
        connection,
        name,
        Some(client_info(0x7F, 0)),
    )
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

/// The chat and tab list packets sent after the first `skip` packets.
fn social_since(recorder: &Recorder, skip: usize) -> Vec<(i32, Vec<u8>)> {
    packets(recorder)
        .into_iter()
        .skip(skip)
        .filter(|(id, _)| SOCIAL.contains(id))
        .collect()
}

fn social(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    social_since(recorder, 0)
}

fn ids(packets: &[(i32, Vec<u8>)]) -> Vec<i32> {
    packets.iter().map(|(id, _)| *id).collect()
}

fn decoded<P: Decode>(body: &[u8]) -> P {
    plank_protocol::decode_exact::<P>(body).unwrap()
}

fn chats(recorder: &Recorder) -> Vec<PlayerChat> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == cb::PLAYER_CHAT)
        .map(|(_, body)| decoded(&body))
        .collect()
}

fn say(state: &mut ServerState, connection: ConnectionId, message: &str, checksum: i8) {
    let packet = play::Serverbound::Chat(Chat {
        message: BoundedString(message.to_owned()),
        timestamp: 1,
        salt: 7,
        signature: None,
        last_seen: LastSeenUpdate {
            checksum,
            ..LastSeenUpdate::default()
        },
    });
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

#[test]
fn chat_spam_threshold_from_settings_kicks_after_one_burst() {
    // A 1-second threshold allows a single burst of 19 steps... the first message adds
    // 20 and reaches the threshold of 20, kicking a non-operator at once.
    let (mut state, storage, rx) = state_full(
        2,
        |_| {},
        info(),
        |s| {
            s.chat_spam_threshold_seconds = 1;
        },
        test_ports(),
    );
    join(&mut state, &storage, &rx, 1, "Alex");
    say(&mut state, 1, "hello", 0);
    assert!(
        state.players[&1].is_disconnected(),
        "one burst over a 1 s threshold kicks"
    );
}

fn system_chat(key: &str, color: NamedColor) -> Vec<u8> {
    let mut out = Vec::new();
    SystemChat {
        content: TextComponent::translatable(key, vec![]).color(TextColor::Named(color)),
        overlay: false,
    }
    .encode(&mut out)
    .unwrap();
    out
}

/// The capture's Alpha entry with the latency Plank reports at join (0 instead of 12 ms).
fn info_alpha_at_join() -> Vec<u8> {
    let mut packet: PlayerInfoUpdate = decoded(INFO_ALPHA);
    packet.entries[0].latency = 0;
    let mut out = Vec::new();
    packet.encode(&mut out).unwrap();
    out
}

#[test]
fn offline_uuids_are_the_captured_ones() {
    let info: PlayerInfoUpdate = decoded(INFO_BRAVO);
    assert_eq!(info.entries[0].profile.id, uuid_of("Bravo"));
    let info: PlayerInfoUpdate = decoded(INFO_ALPHA);
    assert_eq!(info.entries[0].profile.id, uuid_of("Alpha"));
}

#[test]
fn a_join_sends_paper_bytes_in_paper_order() {
    let (mut state, storage, rx) = state(2);
    let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");

    // Alone: the own join message and the own entry; no empty list of others.
    let own = social(&alpha);
    assert_eq!(ids(&own), [cb::SYSTEM_CHAT, cb::PLAYER_INFO_UPDATE]);
    let joined: SystemChat = decoded(&own[0].1);
    assert_eq!(
        joined.content,
        crate::game::chat::joined_message("Alpha", uuid_of("Alpha"))
    );
    assert_eq!(own[1].1, info_alpha_at_join());

    let seen_by_alpha = packets(&alpha).len();
    let bravo = join_full(&mut state, &storage, &rx, 2, "Bravo");

    // Alpha (capture lines 264-265): the join message, then Bravo's entry, byte for byte.
    let alpha_view = social_since(&alpha, seen_by_alpha);
    assert_eq!(ids(&alpha_view), [cb::SYSTEM_CHAT, cb::PLAYER_INFO_UPDATE]);
    assert_eq!(alpha_view[0].1, JOINED);
    assert_eq!(alpha_view[1].1, INFO_BRAVO);

    // Bravo (capture B lines 22-24): its own join message, its own entry, then Alpha's.
    let bravo_view = social(&bravo);
    assert_eq!(
        ids(&bravo_view),
        [
            cb::SYSTEM_CHAT,
            cb::PLAYER_INFO_UPDATE,
            cb::PLAYER_INFO_UPDATE
        ]
    );
    assert_eq!(bravo_view[0].1, JOINED);
    assert_eq!(bravo_view[1].1, INFO_BRAVO);
    assert_eq!(bravo_view[2].1, info_alpha_at_join());

    // The tab list follows the whole join sequence, like Paper (after the chunk center).
    let order = packets(&bravo);
    let center = order
        .iter()
        .position(|(id, _)| *id == cb::SET_CHUNK_CACHE_CENTER)
        .unwrap();
    let chat = order
        .iter()
        .position(|(id, _)| *id == cb::SYSTEM_CHAT)
        .unwrap();
    assert!(center < chat, "join message after the join sequence");
}

#[test]
fn others_are_listed_in_join_order() {
    let (mut state, storage, rx) = state(2);
    for (connection, name) in [(5, "Alpha"), (3, "Bravo"), (9, "Charlie")] {
        join_full(&mut state, &storage, &rx, connection, name);
    }
    let dave = join_full(&mut state, &storage, &rx, 1, "Dave");
    let others: PlayerInfoUpdate = decoded(&social(&dave)[2].1);
    let names: Vec<&str> = others
        .entries
        .iter()
        .map(|e| e.profile.name.as_str())
        .collect();
    assert_eq!(names, ["Alpha", "Bravo", "Charlie"]);
}

#[test]
fn the_hat_follows_skin_part_0x40() {
    let (mut state, storage, rx) = state(2);
    let no_info = join_with(&mut state, &storage, &rx, 1, "Alpha", None);
    let own: PlayerInfoUpdate = decoded(&social(&no_info)[1].1);
    assert!(!own.entries[0].show_hat, "vanilla default: no skin parts");
    let bravo = join_with(
        &mut state,
        &storage,
        &rx,
        2,
        "Bravo",
        Some(client_info(0x40, 0)),
    );
    let own: PlayerInfoUpdate = decoded(&social(&bravo)[1].1);
    assert!(own.entries[0].show_hat);

    // Hiding the hat later broadcasts UPDATE_HAT to everyone; other changes send nothing.
    let before = (packets(&no_info).len(), packets(&bravo).len());
    for skin_parts in [0x3F, 0x3E] {
        state.handle(
            Inbound::Packet {
                connection: 2,
                packet: play::Serverbound::ClientInformation(play::ClientInformationPacket(
                    client_info(skin_parts, 0),
                )),
            },
            Instant::now(),
        );
    }
    for (recorder, skip) in [(&no_info, before.0), (&bravo, before.1)] {
        let update = social_since(recorder, skip);
        assert_eq!(ids(&update), [cb::PLAYER_INFO_UPDATE]);
        let update: PlayerInfoUpdate = decoded(&update[0].1);
        assert_eq!(update.actions, 1 << player_info_action::UPDATE_HAT);
        assert_eq!(update.entries[0].profile.id, uuid_of("Bravo"));
        assert!(!update.entries[0].show_hat);
    }
}

#[test]
fn a_quit_removes_the_entry_then_says_goodbye() {
    let (mut state, storage, rx) = state(2);
    let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
    let hidden = join_with(
        &mut state,
        &storage,
        &rx,
        3,
        "Charlie",
        Some(client_info(0x7F, 2)),
    );
    join_full(&mut state, &storage, &rx, 2, "Bravo");
    let seen = (packets(&alpha).len(), packets(&hidden).len());

    state.handle(Inbound::Leave { connection: 2 }, Instant::now());

    // Capture lines 867-868 (`remove_entities` comes from tracking, before both).
    let tail = social_since(&alpha, seen.0);
    assert_eq!(ids(&tail), [cb::PLAYER_INFO_REMOVE, cb::SYSTEM_CHAT]);
    assert_eq!(tail[0].1, INFO_REMOVE);
    assert_eq!(tail[1].1, LEFT);
    // Hidden chat drops system messages but still updates the tab list.
    assert_eq!(
        ids(&social_since(&hidden, seen.1)),
        [cb::PLAYER_INFO_REMOVE]
    );
}

#[test]
fn hidden_chat_does_not_receive_join_messages() {
    let (mut state, storage, rx) = state(2);
    let hidden = join_with(
        &mut state,
        &storage,
        &rx,
        1,
        "Alpha",
        Some(client_info(0x7F, 2)),
    );
    assert_eq!(ids(&social(&hidden)), [cb::PLAYER_INFO_UPDATE]);
}

#[test]
fn latencies_go_to_everyone_every_601_ticks() {
    let (mut state, storage, rx) = state(2);
    let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join_full(&mut state, &storage, &rx, 2, "Bravo");
    let latency_updates = |recorder: &Recorder| -> Vec<PlayerInfoUpdate> {
        packets(recorder)
            .into_iter()
            .filter(|(id, _)| *id == cb::PLAYER_INFO_UPDATE)
            .map(|(_, body)| decoded::<PlayerInfoUpdate>(&body))
            .filter(|p| p.actions == 1 << player_info_action::UPDATE_LATENCY)
            .collect()
    };
    for _ in 0..600 {
        state.tick(Instant::now());
    }
    assert!(latency_updates(&alpha).is_empty());
    state.tick(Instant::now());
    for recorder in [&alpha, &bravo] {
        let updates = latency_updates(recorder);
        assert_eq!(updates.len(), 1);
        let entries: Vec<(Uuid, i32)> = updates[0]
            .entries
            .iter()
            .map(|e| (e.profile.id, e.latency))
            .collect();
        assert_eq!(entries, [(uuid_of("Alpha"), 0), (uuid_of("Bravo"), 0)]);
    }
    // The wire form is action 0x10, then one (uuid, latency) per player.
    let body = packets(&alpha)
        .into_iter()
        .rfind(|(id, _)| *id == cb::PLAYER_INFO_UPDATE)
        .unwrap()
        .1;
    assert_eq!(&body[..2], [0x10, 2]);
    assert_eq!(body.len(), 2 + 2 * 17);
    for _ in 0..601 {
        state.tick(Instant::now());
    }
    assert_eq!(latency_updates(&bravo).len(), 2);
}

#[test]
fn chat_is_relayed_unsigned_to_everyone_with_per_receiver_indexes() {
    let (mut state, storage, rx) = state(2);
    let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join_full(&mut state, &storage, &rx, 2, "Bravo");
    let system_only = join_with(
        &mut state,
        &storage,
        &rx,
        3,
        "Charlie",
        Some(client_info(0x7F, 1)),
    );

    say(&mut state, 2, "hello", 1);

    // Byte-equal to the capture (line 643) once the server timestamp is copied over.
    let mut expected: PlayerChat = decoded(PLAYER_CHAT);
    for recorder in [&alpha, &bravo] {
        let received = chats(recorder);
        assert_eq!(received.len(), 1);
        expected.body.timestamp = received[0].body.timestamp;
        assert_eq!(received[0], expected);
        let mut bytes = Vec::new();
        received[0].encode(&mut bytes).unwrap();
        let mut captured = PLAYER_CHAT.to_vec();
        captured[25..33].copy_from_slice(&received[0].body.timestamp.to_be_bytes());
        assert_eq!(bytes, captured);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let stamp = u128::try_from(chats(&alpha)[0].body.timestamp).unwrap();
    assert!(
        now.abs_diff(stamp) < 60_000,
        "the server clock, not the client's 1"
    );

    // Commands-only receivers get no player chat; each full receiver counts its own index.
    assert!(chats(&system_only).is_empty());
    say(&mut state, 1, "hi", 0);
    let indexes =
        |r: &Recorder| -> Vec<i32> { chats(r).iter().map(|c| c.global_index.0).collect() };
    assert_eq!(indexes(&alpha), [0, 1]);
    assert_eq!(indexes(&bravo), [0, 1]);
    let late = join_full(&mut state, &storage, &rx, 4, "Dave");
    say(&mut state, 1, "welcome", 0);
    assert_eq!(indexes(&alpha), [0, 1, 2]);
    assert_eq!(indexes(&late), [0]);
    assert_eq!(chats(&late)[0].sender, uuid_of("Alpha"));
    assert_eq!(chats(&late)[0].chat_type.name, TextComponent::text("Alpha"));
}

/// Ordinary chat's bound sender name is Paper's default display name: the plain
/// scoreboard name, without the team's prefix, suffix or colour
/// (`ServerPlayer.java.patch`: `adventure$displayName = Component.text(getScoreboardName())`).
#[test]
fn a_team_member_chats_with_the_plain_name() {
    use plank_game::scoreboard::{Team, TeamColor};

    let (mut state, storage, rx) = state(2);
    let _alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join_full(&mut state, &storage, &rx, 2, "Bravo");
    {
        let board = state.scoreboard_change();
        board.add_team(Team::new("red"));
        board.join_team("Alpha", "red");
        let team = board.team_mut("red").unwrap();
        team.prefix = TextComponent::text("[P] ");
        team.suffix = TextComponent::text(" [S]");
        team.color = Some(TeamColor::Red);
    }
    say(&mut state, 1, "hello", 0);
    let received = chats(&bravo);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].chat_type.name, TextComponent::text("Alpha"));
}

#[test]
fn senders_with_reduced_chat_get_red_notices() {
    let (mut state, storage, rx) = state(2);
    let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
    let hidden = join_with(
        &mut state,
        &storage,
        &rx,
        2,
        "Bravo",
        Some(client_info(0x7F, 2)),
    );
    let system_only = join_with(
        &mut state,
        &storage,
        &rx,
        3,
        "Charlie",
        Some(client_info(0x7F, 1)),
    );
    let seen = (packets(&hidden).len(), packets(&system_only).len());
    say(&mut state, 2, "hello", 0);
    say(&mut state, 3, "hello", 0);
    let hidden_view = social_since(&hidden, seen.0);
    assert_eq!(hidden_view.len(), 1);
    assert_eq!(
        hidden_view[0].1,
        system_chat("chat.disabled.options", NamedColor::Red)
    );
    let system_view = social_since(&system_only, seen.1);
    assert_eq!(system_view.len(), 1);
    assert_eq!(
        system_view[0].1,
        system_chat("chat.cannotSend", NamedColor::Red)
    );
    assert!(chats(&alpha).is_empty(), "nothing was relayed");

    // An empty message is dropped with a warning.
    say(&mut state, 1, "", 0);
    assert!(chats(&alpha).is_empty());
}

#[test]
fn configured_chat_spam_threshold_kicks() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        let (mut state, storage, rx) = state_full(
            2,
            |_| {},
            info(),
            |settings| {
                settings.chat_spam_threshold_seconds = 2;
                settings.game_version = version;
            },
            test_ports(),
        );
        let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
        say(&mut state, 1, "one", 0);
        assert!(
            !state.players[&1].is_disconnected(),
            "{version:?}: one message is under the threshold"
        );
        say(&mut state, 1, "two", 0);
        assert!(
            kicked_with(
                &alpha,
                TextComponent::translatable("disconnect.spam", vec![])
            ),
            "{version:?}: the configured threshold kicks"
        );
    }
}

#[test]
fn commands_only_and_empty_messages_count_toward_spam() {
    for version in [
        plank_data::GameVersion::V26_3,
        plank_data::GameVersion::V26_4,
    ] {
        let (mut state, storage, rx) = state_full(
            2,
            |_| {},
            info(),
            |settings| {
                settings.chat_spam_threshold_seconds = 2;
                settings.game_version = version;
            },
            test_ports(),
        );
        // Commands Only: every message is refused with chat.cannotSend, but Paper still
        // counts the attempt toward the spam threshold.
        let system_only = join_with(
            &mut state,
            &storage,
            &rx,
            1,
            "Charlie",
            Some(client_info(0x7F, 1)),
        );
        say(&mut state, 1, "one", 0);
        assert!(
            !state.players[&1].is_disconnected(),
            "{version:?}: one commands-only message is under the threshold"
        );
        say(&mut state, 1, "two", 0);
        assert!(
            kicked_with(
                &system_only,
                TextComponent::translatable("disconnect.spam", vec![])
            ),
            "{version:?}: commands-only attempts count"
        );

        // An empty message is dropped with a warning, and counted too.
        let alpha = join_full(&mut state, &storage, &rx, 2, "Alpha");
        say(&mut state, 2, "", 0);
        assert!(
            !state.players[&2].is_disconnected(),
            "{version:?}: one empty message is under the threshold"
        );
        say(&mut state, 2, "", 0);
        assert!(
            kicked_with(
                &alpha,
                TextComponent::translatable("disconnect.spam", vec![])
            ),
            "{version:?}: empty attempts count"
        );
    }
}

#[test]
fn illegal_characters_and_bad_acknowledgements_kick() {
    let (mut state, storage, rx) = state(2);
    let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
    let bravo = join_full(&mut state, &storage, &rx, 2, "Bravo");
    say(&mut state, 2, "a\u{a7}cb", 0);
    assert!(kicked_with(
        &bravo,
        TextComponent::translatable("multiplayer.disconnect.illegal_characters", vec![])
    ));
    say(&mut state, 1, "hi", 5);
    assert!(kicked_with(
        &alpha,
        TextComponent::translatable("multiplayer.disconnect.chat_validation_failed", vec![])
    ));
    assert!(chats(&alpha).is_empty() && chats(&bravo).is_empty());
}

#[test]
fn a_valid_chat_ack_is_applied_without_sending_anything() {
    let (mut state, storage, rx) = state(2);
    let alpha = join_full(&mut state, &storage, &rx, 1, "Alpha");
    let seen = packets(&alpha).len();
    state.handle(
        Inbound::Packet {
            connection: 1,
            packet: play::Serverbound::ChatAck(play::ChatAck { offset: VarInt(0) }),
        },
        Instant::now(),
    );
    assert_eq!(packets(&alpha).len(), seen);
    assert!(state.players.contains_key(&1));
}

// ---------------------------------------------------------------------------------------------
// Console lines (D8)
// ---------------------------------------------------------------------------------------------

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

/// A player who drops right after joining three times in a row gets one loud line naming them
/// and the last packets sent to them (`game::join_guard`).
#[test]
fn a_join_loop_is_reported_with_the_last_packets() {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .without_time()
        .with_level(false)
        .with_target(false)
        .finish();
    super::with_subscriber(subscriber, || {
        let (mut state, storage, rx) = state(2);
        // Warm up the first join sequence (everything is built lazily) under another name so
        // it does not count towards the loop this test watches.
        join_full(&mut state, &storage, &rx, 9, "Warm");
        state.handle(Inbound::Leave { connection: 9 }, Instant::now());
        for _ in 0..2 {
            join_full(&mut state, &storage, &rx, 1, "Loop");
            state.handle(Inbound::Leave { connection: 1 }, Instant::now());
        }
        assert!(
            !String::from_utf8(logs.0.lock().unwrap().clone())
                .unwrap()
                .contains("join loop")
        );
        join_full(&mut state, &storage, &rx, 1, "Loop");
        state.handle(Inbound::Leave { connection: 1 }, Instant::now());
    });
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(
        text.contains("Loop disconnected 3 times in a row"),
        "{text}"
    );
    assert!(text.contains("last packets sent:"), "{text}");
    // The ring names the last packets (some are raw broadcasts, shown by id only).
    assert!(text.contains(" (#"), "{text}");
}

#[test]
fn console_lines_match_paper() {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .without_time()
        .with_level(false)
        .with_target(false)
        .finish();
    super::with_subscriber(subscriber, || {
        let (mut state, storage, rx) = state(2);
        join_full(&mut state, &storage, &rx, 1, "Alpha");
        join_full(&mut state, &storage, &rx, 2, "Bravo");
        say(&mut state, 2, "hello", 1);
        state.handle(Inbound::Leave { connection: 2 }, Instant::now());
    });
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let expected = [
        "System chat: Alpha joined the game",
        "Alpha[/127.0.0.1:50001] logged in with entity id 1 at ([minecraft:overworld]0.5, -60.0, 0.5)",
        "System chat: Bravo joined the game",
        "Bravo[/127.0.0.1:50002] logged in with entity id 2 at ([minecraft:overworld]0.5, -60.0, 0.5)",
        "[Not Secure] <Bravo> hello",
        "Bravo lost connection: Disconnected",
        "System chat: Bravo left the game",
    ];
    let positions: Vec<usize> = expected
        .iter()
        .map(|line| {
            lines
                .iter()
                .position(|l| l == line)
                .unwrap_or_else(|| panic!("missing {line:?} in\n{text}"))
        })
        .collect();
    assert!(
        positions.is_sorted(),
        "lines out of order: {positions:?}\n{text}"
    );
}

/// The console shows a message's English text, as Paper's does, not its translation key.
#[test]
fn translatable_announcements_are_logged_in_english() {
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .without_time()
        .with_level(false)
        .with_target(false)
        .finish();
    super::with_subscriber(subscriber, || {
        let (mut state, storage, rx) = state(2);
        join_full(&mut state, &storage, &rx, 1, "Alpha");
        state.handle(
            Inbound::Packet {
                connection: 1,
                packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
            },
            Instant::now(),
        );
        state.console_command("advancement grant Alpha only minecraft:story/mine_stone");
        pump(&mut state, &storage, &rx);
        state.console_command("random roll 5..6");
        pump(&mut state, &storage, &rx);
        state.console_command("kill Alpha");
        pump(&mut state, &storage, &rx);
    });
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let logged = |line: &str| text.lines().any(|l| l.trim() == line);
    assert!(
        logged("System chat: Alpha has made the advancement [Stone Age]"),
        "{text}"
    );
    assert!(
        logged("System chat: Server rolled 5 (from 5 to 6)")
            || logged("System chat: Server rolled 6 (from 5 to 6)"),
        "{text}"
    );
    assert!(logged("System chat: Alpha was killed"), "{text}");
}

/// The death line of a weapon whose name repeats translation arguments is cut short.
#[test]
fn a_death_line_with_a_repeating_item_name_is_short() {
    // `levels` translations, each naming its one argument ten times.
    let name = (0..5).fold("{text:\"abc\"}".to_owned(), |inner, _| {
        format!("{{translate:\"{}\",with:[{inner}]}}", "%1$s".repeat(10))
    });
    let logs = Logs::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(logs.clone())
        .with_ansi(false)
        .without_time()
        .with_level(false)
        .with_target(false)
        .finish();
    super::with_subscriber(subscriber, || {
        let (mut state, storage, rx) = state(2);
        for (connection, player) in [(1, "Alpha"), (2, "Bravo")] {
            join_full(&mut state, &storage, &rx, connection, player);
            state.handle(
                Inbound::Packet {
                    connection,
                    packet: play::Serverbound::PlayerLoaded(play::PlayerLoaded),
                },
                Instant::now(),
            );
        }
        state.console_command(&format!(
            "item replace entity Bravo weapon.mainhand with minecraft:stick[custom_name={name}]"
        ));
        state.console_command("damage Alpha 1000 minecraft:player_attack by Bravo");
        pump(&mut state, &storage, &rx);
    });
    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let line = text
        .lines()
        .find(|line| line.contains("System chat: Alpha was slain by Bravo using "))
        .unwrap_or_else(|| {
            let start: String = text.chars().take(2000).collect();
            panic!("no death line in {start}")
        });
    assert!(line.len() < 500, "{} characters", line.len());
    assert!(line.ends_with("..."), "{line}");
}
