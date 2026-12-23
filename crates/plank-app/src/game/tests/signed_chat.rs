//! Signed chat through the game loop and the relay (M5 W1-C).
//!
//! These tests use the frozen auth ports with a real SHA-1 verifier and the project's fixture
//! RSA keys, so a valid session/message is checked exactly like production; no network or
//! testkit client is involved.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use plank_ports::testing::MemoryStorage;
use plank_ports::{ConnectionId, JoinRequest, Outbound, ProfileKeyAuthority, UserCache};
use plank_protocol::Decode;
use plank_protocol::crypto::{sign_sha1, sign_sha256};
use plank_protocol::packets::play::{
    self, ArgumentSignature, ArgumentSignatures, Chat, ChatAck, ChatCommandSigned,
    ChatSessionUpdate, LastSeenUpdate, MessageSignature, PlayerChat, PlayerInfoUpdate,
    ProfilePublicKeyData, RemoteChatSessionData, SystemChat, player_info_action,
};
use plank_protocol::types::{BoundedByteArray, BoundedString, FixedBitSet, VarInt};
use plank_types::text::{NamedColor, TextColor};
use plank_types::{GameProfile, ProfileProperty, TextComponent};
use uuid::Uuid;

use super::super::ServerState;
use super::super::chat;
use super::super::secure_chat::{
    SignedBody, SignedLink, checksum, profile_key_payload, signed_payload,
};
use super::{Channel, Recorder, info, pump, state_full};
use crate::Inbound;

mod commands;

const PLAYER_PRIV: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/player_priv.der");
const PLAYER_PUB: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/player_pub.der");
const MOJANG_PRIV: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/mojang_priv.der");
const MOJANG_PUB: &[u8] = include_bytes!("../../../tests/fixtures/m5/keys/mojang_pub.der");

struct TestAuthority {
    available: AtomicBool,
}

impl TestAuthority {
    fn new(available: bool) -> Self {
        Self {
            available: AtomicBool::new(available),
        }
    }
}

impl ProfileKeyAuthority for TestAuthority {
    fn available(&self) -> bool {
        self.available.load(Ordering::SeqCst)
    }

    fn verify_profile_key(&self, payload: &[u8], signature: &[u8]) -> bool {
        plank_protocol::crypto::verify_sha1(MOJANG_PUB, payload, signature)
    }
}

#[derive(Default)]
struct RecordingCache {
    previous: Mutex<HashMap<Uuid, String>>,
    recorded: Mutex<Vec<(String, Uuid)>>,
}

impl RecordingCache {
    fn with_previous(pairs: &[(Uuid, &str)]) -> Self {
        let cache = Self::default();
        for (uuid, name) in pairs {
            cache
                .previous
                .lock()
                .unwrap()
                .insert(*uuid, (*name).to_owned());
        }
        cache
    }

    fn recorded(&self) -> Vec<(String, Uuid)> {
        self.recorded.lock().unwrap().clone()
    }
}

impl UserCache for RecordingCache {
    fn previous_name(&self, uuid: Uuid) -> Option<String> {
        self.previous.lock().unwrap().get(&uuid).cloned()
    }

    fn record(&self, name: &str, uuid: Uuid) {
        self.recorded.lock().unwrap().push((name.to_owned(), uuid));
    }
}

fn ports(authority: &Arc<TestAuthority>, cache: &Arc<RecordingCache>) -> crate::AppPorts {
    crate::AppPorts {
        profile_keys: authority.clone(),
        user_cache: cache.clone(),
        hooks: Arc::new(plank_game::hooks::NoHooks),
        plugins: Arc::new(plank_ports::NoPlugins),
        profile_resolver: Arc::new(plank_ports::NoNetworkProfileLookup),
    }
}

fn signed_state(
    authority: &Arc<TestAuthority>,
    cache: &Arc<RecordingCache>,
    configure: impl FnOnce(&mut crate::ServerSettings),
) -> (ServerState, Arc<MemoryStorage>, Channel) {
    state_full(2, |_| {}, info(), configure, ports(authority, cache))
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap_or(i64::MAX)
}

fn session(
    player: Uuid,
    session_id: Uuid,
    expires_at: i64,
    valid_signature: bool,
) -> RemoteChatSessionData {
    let payload = profile_key_payload(player, expires_at, PLAYER_PUB);
    let mut signature = sign_sha1(MOJANG_PRIV, &payload).unwrap();
    if !valid_signature {
        signature[0] ^= 0xff;
    }
    RemoteChatSessionData {
        session_id,
        public_key: ProfilePublicKeyData {
            expires_at,
            key: BoundedByteArray(PLAYER_PUB.to_vec()),
            key_signature: BoundedByteArray(signature),
        },
    }
}

fn signature(byte: u8) -> MessageSignature {
    MessageSignature(Box::new([byte; 256]))
}

fn chat(
    player: Uuid,
    session_id: Uuid,
    index: i32,
    content: &str,
    timestamp: i64,
    last_seen: &[MessageSignature],
    update: LastSeenUpdate,
) -> Chat {
    let link = SignedLink {
        index,
        sender: player,
        session: session_id,
    };
    let body = SignedBody {
        content,
        timestamp,
        salt: 11,
        last_seen,
    };
    let signature = sign_sha256(PLAYER_PRIV, &signed_payload(link, &body)).unwrap();
    Chat {
        message: BoundedString(content.to_owned()),
        timestamp,
        salt: 11,
        signature: Some(MessageSignature(Box::new(signature.try_into().unwrap()))),
        last_seen: update,
    }
}

fn unsigned_chat(content: &str) -> Chat {
    Chat {
        message: BoundedString(content.to_owned()),
        timestamp: now_ms(),
        salt: 0,
        signature: None,
        last_seen: LastSeenUpdate::default(),
    }
}

fn ack_for(signatures: &[MessageSignature]) -> LastSeenUpdate {
    let mut acknowledged = FixedBitSet::default();
    acknowledged.set(19);
    LastSeenUpdate {
        offset: VarInt(1),
        acknowledged,
        checksum: i8::from_ne_bytes([checksum(signatures)]),
    }
}

fn request_join(
    state: &mut ServerState,
    connection: ConnectionId,
    profile: GameProfile,
    address: Option<SocketAddr>,
) -> Recorder {
    let recorder = Recorder::default();
    state.handle(
        Inbound::Join(JoinRequest {
            connection,
            profile,
            client_info: None,
            latency_ms: 0,
            address,
            sink: Box::new(recorder.clone()),
        }),
        Instant::now(),
    );
    recorder
}

fn join(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    name: &str,
) -> Recorder {
    let profile = GameProfile::offline(name);
    join_profile(state, storage, channel, connection, profile, None)
}

fn join_profile(
    state: &mut ServerState,
    storage: &MemoryStorage,
    channel: &Channel,
    connection: ConnectionId,
    profile: GameProfile,
    address: Option<SocketAddr>,
) -> Recorder {
    let recorder = request_join(state, connection, profile, address);
    pump(state, storage, channel);
    assert!(state.players.contains_key(&connection), "player was placed");
    recorder
}

fn send(state: &mut ServerState, connection: ConnectionId, packet: play::Serverbound) {
    state.handle(Inbound::Packet { connection, packet }, Instant::now());
}

fn send_session(state: &mut ServerState, connection: ConnectionId, data: RemoteChatSessionData) {
    send(
        state,
        connection,
        play::Serverbound::ChatSessionUpdate(ChatSessionUpdate(data)),
    );
}

fn send_chat(state: &mut ServerState, connection: ConnectionId, packet: Chat) {
    send(state, connection, play::Serverbound::Chat(packet));
}

fn packets(recorder: &Recorder) -> Vec<(i32, Vec<u8>)> {
    recorder
        .0
        .lock()
        .unwrap()
        .iter()
        .filter_map(|message| match message {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                Some((id, body.to_vec()))
            }
            _ => None,
        })
        .collect()
}

fn decoded<P: Decode>(body: &[u8]) -> P {
    plank_protocol::decode_exact::<P>(body).unwrap()
}

fn chats(recorder: &Recorder) -> Vec<PlayerChat> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == plank_protocol::ids::play::clientbound::PLAYER_CHAT)
        .map(|(_, body)| decoded(&body))
        .collect()
}

fn system_chats(recorder: &Recorder) -> Vec<SystemChat> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == plank_protocol::ids::play::clientbound::SYSTEM_CHAT)
        .map(|(_, body)| decoded(&body))
        .collect()
}

fn initialize_updates(recorder: &Recorder) -> Vec<PlayerInfoUpdate> {
    packets(recorder)
        .into_iter()
        .filter(|(id, _)| *id == plank_protocol::ids::play::clientbound::PLAYER_INFO_UPDATE)
        .map(|(_, body)| decoded::<PlayerInfoUpdate>(&body))
        .filter(|update| update.actions & (1 << player_info_action::INITIALIZE_CHAT) != 0)
        .collect()
}

fn session_broadcasts(recorder: &Recorder) -> Vec<PlayerInfoUpdate> {
    initialize_updates(recorder)
        .into_iter()
        .filter(|update| update.actions == 1 << player_info_action::INITIALIZE_CHAT)
        .collect()
}

fn red(key: &str) -> TextComponent {
    TextComponent::translatable(key, vec![]).color(TextColor::Named(NamedColor::Red))
}

fn assert_last_red(recorder: &Recorder, key: &str) {
    let chats = system_chats(recorder);
    assert_eq!(
        chats.last().map(|chat| chat.content.clone()),
        Some(red(key)),
        "expected the red {key} message"
    );
}

fn uuid_of(name: &str) -> Uuid {
    GameProfile::offline(name).id
}

#[test]
fn a_session_is_broadcast_before_the_signed_chat_and_relayed() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");

    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(0xabc);
    let data = session(player, session_id, now_ms() + 60_000, true);
    send_session(&mut state, 1, data.clone());

    for recorder in [&alpha, &bravo] {
        let updates = session_broadcasts(recorder);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].entries[0].profile.id, player);
        assert_eq!(updates[0].entries[0].chat_session.as_ref(), Some(&data));
    }

    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            0,
            "hello",
            now_ms(),
            &[],
            LastSeenUpdate::default(),
        ),
    );

    for recorder in [&alpha, &bravo] {
        let received = chats(recorder);
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].sender, player);
        assert_eq!(received[0].index, VarInt(0));
        assert_eq!(received[0].body.content, "hello");
        assert!(
            received[0].signature.is_some(),
            "signed chat keeps its signature"
        );
        let init = packets(recorder)
            .iter()
            .position(|(id, _)| *id == plank_protocol::ids::play::clientbound::PLAYER_INFO_UPDATE)
            .unwrap();
        let chat = packets(recorder)
            .iter()
            .position(|(id, _)| *id == plank_protocol::ids::play::clientbound::PLAYER_CHAT)
            .unwrap();
        assert!(
            init < chat,
            "INITIALIZE_CHAT must precede the first signed chat"
        );
    }
}

#[test]
fn receivers_pack_last_seen_from_their_own_cache() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(1);
    send_session(
        &mut state,
        1,
        session(player, session_id, now_ms() + 60_000, true),
    );

    let first_time = now_ms();
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            0,
            "first",
            first_time,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    let first_signature = chats(&bravo)[0].signature.clone().unwrap();

    // A late receiver has learned the sender's key through its join entry but has an empty
    // signature cache: the same last-seen entry must be sent full to it.
    let charlie = join(&mut state, &storage, &channel, 3, "Charlie");
    let alpha_entry = initialize_updates(&charlie)
        .into_iter()
        .flat_map(|update| update.entries)
        .find(|entry| entry.profile.id == player)
        .expect("the late receiver learns the sender's session at join");
    assert!(alpha_entry.chat_session.is_some());

    let update = ack_for(std::slice::from_ref(&first_signature));
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            1,
            "second",
            first_time + 1,
            std::slice::from_ref(&first_signature),
            update,
        ),
    );

    let alpha_second = &chats(&alpha)[1];
    let bravo_second = &chats(&bravo)[1];
    let charlie_first = &chats(&charlie)[0];
    assert_eq!(
        bravo_second.body.last_seen,
        [play::PackedSignature::Id(0)],
        "a receiver that saw the first message uses the cache id"
    );
    assert_eq!(
        charlie_first.body.last_seen,
        [play::PackedSignature::Full(first_signature.clone())],
        "a receiver that did not see it gets the full signature"
    );
    assert_eq!(alpha_second.body.last_seen, bravo_second.body.last_seen);
    assert_eq!(charlie_first.body.content, "second");
}

#[test]
fn last_seen_and_ack_failures_kick_with_chat_validation_failed() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");

    let mut bad = unsigned_chat("hello");
    bad.last_seen.checksum = 9;
    send_chat(&mut state, 1, bad);
    assert!(super::kicked_with(
        &alpha,
        TextComponent::translatable("multiplayer.disconnect.chat_validation_failed", vec![])
    ));

    send(
        &mut state,
        2,
        play::Serverbound::ChatAck(ChatAck { offset: VarInt(1) }),
    );
    assert!(super::kicked_with(
        &bravo,
        TextComponent::translatable("multiplayer.disconnect.chat_validation_failed", vec![])
    ));
}

#[test]
fn a_tampered_signature_is_red_and_breaks_the_chain() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(2);
    send_session(
        &mut state,
        1,
        session(player, session_id, now_ms() + 60_000, true),
    );

    let time = now_ms();
    let mut packet = chat(
        player,
        session_id,
        0,
        "bad",
        time,
        &[],
        LastSeenUpdate::default(),
    );
    if let Some(signature) = &mut packet.signature {
        signature.0[0] ^= 0xff;
    }
    send_chat(&mut state, 1, packet);
    assert_last_red(&alpha, "chat.disabled.invalid_signature");
    assert!(chats(&bravo).is_empty(), "a bad signature is not relayed");

    // The chain stays broken until a new session; a correct next signature is also rejected.
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            1,
            "after",
            time,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert_last_red(&alpha, "chat.disabled.chain_broken");
    assert!(chats(&bravo).is_empty());
}

#[test]
fn a_replay_or_out_of_order_message_is_dropped_without_a_kick() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(3);
    send_session(
        &mut state,
        1,
        session(player, session_id, now_ms() + 60_000, true),
    );
    let time = now_ms();
    let first = chat(
        player,
        session_id,
        0,
        "one",
        time,
        &[],
        LastSeenUpdate::default(),
    );
    send_chat(&mut state, 1, first.clone());
    assert_eq!(chats(&alpha).len(), 1);

    send_chat(&mut state, 1, first);
    assert_last_red(&alpha, "chat.disabled.invalid_signature");

    // Out-of-order breaks the chain too; use a new session to observe the timestamp rule.
    let session_id = Uuid::from_u128(4);
    send_session(
        &mut state,
        1,
        session(player, session_id, now_ms() + 60_000, true),
    );
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            0,
            "a",
            time,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            1,
            "b",
            time - 1,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert_last_red(&alpha, "chat.disabled.out_of_order_chat");
    assert_eq!(
        chats(&alpha).len(),
        2,
        "only the valid messages were relayed"
    );
}

#[test]
fn the_same_session_keeps_the_chain_and_a_new_one_restarts_it() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let player = uuid_of("Alpha");
    let time = now_ms();
    let first_id = Uuid::from_u128(5);
    let first = session(player, first_id, time + 60_000, true);
    send_session(&mut state, 1, first.clone());
    assert_eq!(session_broadcasts(&alpha).len(), 1);

    send_chat(
        &mut state,
        1,
        chat(
            player,
            first_id,
            0,
            "a",
            time,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    send_session(&mut state, 1, first);
    assert_eq!(
        session_broadcasts(&alpha).len(),
        1,
        "resending the same session does nothing"
    );
    send_chat(
        &mut state,
        1,
        chat(
            player,
            first_id,
            1,
            "b",
            time + 1,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert_eq!(chats(&alpha).len(), 2, "the chain was not reset");

    let second_id = Uuid::from_u128(6);
    send_session(
        &mut state,
        1,
        session(player, second_id, time + 120_000, true),
    );
    assert_eq!(session_broadcasts(&alpha).len(), 2);
    send_chat(
        &mut state,
        1,
        chat(
            player,
            second_id,
            0,
            "c",
            time + 2,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert_eq!(chats(&alpha).len(), 3, "a new session restarts at index 0");
}

#[test]
fn invalid_sessions_and_shorter_expiries_kick() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    let time = now_ms();

    send_session(
        &mut state,
        1,
        session(uuid_of("Alpha"), Uuid::from_u128(7), time + 60_000, false),
    );
    assert!(super::kicked_with(
        &alpha,
        TextComponent::translatable(
            "multiplayer.disconnect.invalid_public_key_signature",
            vec![]
        )
    ));

    send_session(
        &mut state,
        2,
        session(uuid_of("Bravo"), Uuid::from_u128(8), time + 60_000, true),
    );
    send_session(
        &mut state,
        2,
        session(uuid_of("Bravo"), Uuid::from_u128(9), time + 30_000, true),
    );
    assert!(super::kicked_with(
        &bravo,
        TextComponent::translatable("multiplayer.disconnect.expired_public_key", vec![])
    ));
}

#[test]
fn unavailable_keys_ignore_the_session_and_keep_chat_unsigned() {
    let authority = Arc::new(TestAuthority::new(false));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |settings| {
        settings.proxy_online_mode = true;
        settings.enforce_secure_profile = true;
    });
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(10);
    send_session(
        &mut state,
        1,
        session(player, session_id, now_ms() + 60_000, true),
    );
    assert!(session_broadcasts(&alpha).is_empty());
    assert!(state.players.contains_key(&1), "no kick without keys");

    // The client's signature is ignored: the message is relayed unsigned at the server clock.
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            0,
            "unsigned",
            now_ms(),
            &[],
            LastSeenUpdate::default(),
        ),
    );
    let received = chats(&alpha);
    assert_eq!(received.len(), 1);
    assert!(received[0].signature.is_none());
    assert_eq!(received[0].body.content, "unsigned");
    assert_eq!(chats(&bravo).len(), 1);
    assert!(!super::kicked_with(
        &alpha,
        TextComponent::translatable("multiplayer.disconnect.chat_validation_failed", vec![])
    ));
}

#[test]
fn enforcement_without_a_session_is_a_red_message_not_a_kick() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |settings| {
        settings.proxy_online_mode = true;
        settings.enforce_secure_profile = true;
    });
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    send_chat(&mut state, 1, unsigned_chat("hello"));
    assert_last_red(&alpha, "chat.disabled.missingProfileKey");
    assert!(chats(&bravo).is_empty());
    assert!(state.players.contains_key(&1), "missing key is not a kick");
}

#[test]
fn a_chat_resets_the_idle_clock() {
    let authority = Arc::new(TestAuthority::new(false));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let _alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let old = now_ms() - 120_000;
    state.players.get_mut(&1).unwrap().set_last_action_ms(old);
    send_chat(&mut state, 1, unsigned_chat("hello"));
    assert!(state.players[&1].last_action_ms() > old);
}

#[test]
fn the_pending_cap_kicks_after_4097_tracked_messages() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(11);
    send_session(
        &mut state,
        1,
        session(player, session_id, now_ms() + 60_000, true),
    );

    {
        let receiver = state.players.get_mut(&2).unwrap();
        for index in 0..(super::super::secure_chat::TRACKED_CAP - 20) {
            receiver
                .signed_chat_mut()
                .track_sent(&[], signature(u8::try_from(index % 2 + 1).unwrap_or(1)));
        }
        assert_eq!(receiver.signed_chat().tracked_count(), 4096);
    }
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            0,
            "one more",
            now_ms(),
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert!(super::kicked_with(
        &bravo,
        TextComponent::translatable("multiplayer.disconnect.too_many_pending_chats", vec![])
    ));
}

#[test]
fn a_signed_command_advances_the_chain_for_the_next_chat() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(12);
    let time = now_ms();
    send_session(
        &mut state,
        1,
        session(player, session_id, time + 60_000, true),
    );
    send(
        &mut state,
        1,
        play::Serverbound::ChatCommandSigned(ChatCommandSigned {
            command: BoundedString("msg Alex hi".to_owned()),
            timestamp: time,
            salt: 3,
            argument_signatures: ArgumentSignatures(vec![ArgumentSignature {
                name: BoundedString("Alex".to_owned()),
                signature: signature(9),
            }]),
            last_seen: LastSeenUpdate::default(),
        }),
    );
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            1,
            "after command",
            time + 1,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert_eq!(chats(&alpha).len(), 1);
    assert_eq!(chats(&alpha)[0].body.content, "after command");
}

#[test]
fn a_rename_is_announced_and_only_recorded_after_the_join_is_accepted() {
    let authority = Arc::new(TestAuthority::new(true));
    let uuid = uuid_of("Alpha");
    let cache = Arc::new(RecordingCache::with_previous(&[(uuid, "OldAlpha")]));
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let recorder = request_join(&mut state, 1, GameProfile::offline("Alpha"), None);
    assert!(
        cache.recorded().is_empty(),
        "a join waiting for data records nothing"
    );
    pump(&mut state, &storage, &channel);
    assert_eq!(cache.recorded(), [("Alpha".to_owned(), uuid)]);

    let joined = system_chats(&recorder);
    assert!(
        joined
            .iter()
            .any(|chat| chat.content == chat::joined_renamed_message("Alpha", uuid, "OldAlpha")),
        "the renamed join message was not announced"
    );
}

#[test]
fn a_duplicate_name_kicks_only_in_proxy_online_mode_and_keeps_the_forwarded_profile() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |settings| {
        settings.proxy_online_mode = true;
        settings.online_mode = false;
    });
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let forwarded = GameProfile {
        id: Uuid::from_u128(0xfeed),
        name: "alpha".to_owned(),
        properties: vec![ProfileProperty {
            name: "textures".to_owned(),
            value: "dGV4dHVyZXM=".to_owned(),
            signature: Some("c2ln".to_owned()),
        }],
    };
    let address: SocketAddr = "10.1.2.3:25565".parse().unwrap();
    join_profile(
        &mut state,
        &storage,
        &channel,
        2,
        forwarded.clone(),
        Some(address),
    );

    assert!(super::kicked_with(
        &alpha,
        TextComponent::translatable("multiplayer.disconnect.duplicate_login", vec![])
    ));
    let player = &state.players[&2];
    assert_eq!(player.name(), "alpha");
    assert_eq!(player.uuid(), forwarded.id);
    assert_eq!(player.address(), Some(address));

    // Offline mode without a proxy keeps both case variants.
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    join(&mut state, &storage, &channel, 1, "Alpha");
    let other = join(&mut state, &storage, &channel, 2, "alpha");
    assert!(
        state.players.contains_key(&1),
        "no duplicate-name kick offline"
    );
    assert!(!super::kicked_with(
        &other,
        TextComponent::translatable("multiplayer.disconnect.duplicate_login", vec![])
    ));
}

#[test]
fn the_play_login_flag_uses_keys_and_proxy_online_mode() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |settings| {
        settings.proxy_online_mode = true;
        settings.enforce_secure_profile = true;
    });
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let login = alpha
        .0
        .lock()
        .unwrap()
        .iter()
        .find_map(|message| match message {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                (id == plank_protocol::ids::play::clientbound::LOGIN)
                    .then(|| decoded::<play::Login>(body))
            }
            _ => None,
        })
        .expect("a play login packet");
    assert!(login.enforces_secure_chat);

    // With no keys the same settings flip the flag off at send time.
    let no_keys = Arc::new(TestAuthority::new(false));
    let (mut state, storage, channel) = signed_state(&no_keys, &cache, |settings| {
        settings.proxy_online_mode = true;
        settings.enforce_secure_profile = true;
    });
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let login = alpha
        .0
        .lock()
        .unwrap()
        .iter()
        .find_map(|message| match message {
            Outbound::Packet(bytes) => {
                let mut body: &[u8] = bytes;
                let id = VarInt::decode(&mut body).ok()?.0;
                (id == plank_protocol::ids::play::clientbound::LOGIN)
                    .then(|| decoded::<play::Login>(body))
            }
            _ => None,
        })
        .expect("a play login packet");
    assert!(!login.enforces_secure_chat);
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "one regression covers the four chat packets a kicked connection could still send"
)]
fn a_kicked_player_cannot_drive_chat_state_or_relay() {
    let authority = Arc::new(TestAuthority::new(true));
    let cache = Arc::new(RecordingCache::default());
    let (mut state, storage, channel) = signed_state(&authority, &cache, |_| {});
    let alpha = join(&mut state, &storage, &channel, 1, "Alpha");
    let bravo = join(&mut state, &storage, &channel, 2, "Bravo");
    let player = uuid_of("Alpha");
    let session_id = Uuid::from_u128(20);
    let time = now_ms();
    send_session(
        &mut state,
        1,
        session(player, session_id, time + 60_000, true),
    );
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            0,
            "before kick",
            time,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert_eq!(chats(&bravo).len(), 1);

    // Kick through the illegal-character path, after a valid last-seen update.
    let mut illegal = unsigned_chat("bad\u{a7}");
    illegal.timestamp = time;
    send_chat(&mut state, 1, illegal);
    assert!(super::kicked_with(
        &alpha,
        TextComponent::translatable("multiplayer.disconnect.illegal_characters", vec![])
    ));

    let alpha_state = |state: &ServerState| {
        let chat = state.players[&1].signed_chat();
        (
            chat.tracked_count(),
            chat.cached_count(),
            chat.next_index(),
            chat.session_data(now_ms())
                .map(|session| session.session_id),
        )
    };
    let bravo_state = |state: &ServerState| {
        let chat = state.players[&2].signed_chat();
        (chat.tracked_count(), chat.cached_count())
    };
    let alpha_before = alpha_state(&state);
    let bravo_before = bravo_state(&state);
    let chats_before = chats(&bravo).len();
    let sessions_before = session_broadcasts(&bravo).len();

    // 1. A valid signed chat after the kick.
    send_chat(
        &mut state,
        1,
        chat(
            player,
            session_id,
            1,
            "after kick",
            time + 1,
            &[],
            LastSeenUpdate::default(),
        ),
    );
    assert_eq!(
        chats(&bravo).len(),
        chats_before,
        "a kicked player's chat must not be relayed"
    );
    assert_eq!(
        alpha_state(&state),
        alpha_before,
        "a kicked player's chat must not touch its cache/chain/last-seen"
    );
    assert_eq!(
        bravo_state(&state),
        bravo_before,
        "a kicked player's chat must not touch a receiver's state"
    );

    // 2. A chat acknowledgement after the kick.
    send(
        &mut state,
        1,
        play::Serverbound::ChatAck(ChatAck { offset: VarInt(1) }),
    );
    assert_eq!(
        alpha_state(&state),
        alpha_before,
        "a kicked player's ack must not advance the last-seen window"
    );
    assert_eq!(bravo_state(&state), bravo_before);

    // 3. A new chat session after the kick (different expiry is always a new key).
    send_session(
        &mut state,
        1,
        session(player, Uuid::from_u128(21), time + 120_000, true),
    );
    assert_eq!(
        session_broadcasts(&bravo).len(),
        sessions_before,
        "a kicked player's session must not broadcast INITIALIZE_CHAT"
    );
    assert_eq!(
        alpha_state(&state),
        alpha_before,
        "a kicked player's session must not replace its stored key"
    );

    // 4. A signed command after the kick.
    send(
        &mut state,
        1,
        play::Serverbound::ChatCommandSigned(ChatCommandSigned {
            command: BoundedString("msg Alex hi".to_owned()),
            timestamp: time + 2,
            salt: 3,
            argument_signatures: ArgumentSignatures(vec![ArgumentSignature {
                name: BoundedString("Alex".to_owned()),
                signature: signature(9),
            }]),
            last_seen: LastSeenUpdate::default(),
        }),
    );
    assert_eq!(
        alpha_state(&state),
        alpha_before,
        "a kicked player's signed command must not advance the chain"
    );
    assert_eq!(bravo_state(&state), bravo_before);
}
