//! M5 W2-2: signed chat on Plank and on an offline throwaway Paper 26.3, both trusting the same
//! fake services key (M5 design D12, D15, D18; spike B).
//!
//! The fake services are bound on `0.0.0.0`; Paper's throwaway shares the host's network
//! ([`PaperProps::with_discovery`]) and reaches them on the host's loopback (discovery URL in
//! `JVM_DD_OPTS`); the in-process Plank uses the loopback URL. Both servers are offline and
//! load the fake's
//! `/publickeys`, so a `chat_session_update` signed by the fake services key is accepted for the
//! player's offline UUID.
//!
//! One script runs on each server and records what the clients saw; the records are compared:
//! `INITIALIZE_CHAT` before the first chat, the signed relay (signature, index, packed last-seen
//! signatures of an acknowledging reply), a tampered signature (red system message, no relay, no
//! kick), a last-seen acknowledgement failure (kick), an already-expired key (no kick) and a shorter
//! key (kick).
//!
//! Paper applies `chat_session_update` on the server thread but decodes `chat` on the network
//! thread, so a chat pipelined right after the session update is decoded without the session
//! (spike B). The script therefore waits more than one tick after each session update before
//! chatting, against Paper only; Plank handles both in order on its game thread.

#![cfg(feature = "docker")]
// Test code: panicking on failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::print_stdout)]

use std::net::SocketAddr;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use plank_config::PlankConfig;
use plank_protocol::State;
use plank_protocol::ids_26_3::play::clientbound as cb;
use plank_protocol::packets::configuration::ClientInformation;
use plank_protocol::packets::play::{
    ArgumentSignature, ArgumentSignatures, Chat, ChatCommandSigned, ClientInformationPacket,
    DisguisedChat, LastSeenUpdate, MessageSignature, PackedSignature, PlayerChat, PlayerInfoUpdate,
    SystemChat, player_info_action,
};
use plank_protocol::types::{BoundedString, VarInt};
use plank_testkit::auth_server::{FakeMode, FakeServices};
use plank_testkit::client::{ChatSigner, JoinTrace, Kicked, Session, decode};
use plank_testkit::harness::{TempWorld, reference_settings, reference_world, start_plank_with};
use plank_testkit::paper::{DOCKER_HOST, PaperProps, ThrowawayPaper};
use plank_types::{TextComponent, offline_uuid};
use uuid::Uuid;

const VIEW_DISTANCE: u8 = 4;
const WAIT: Duration = Duration::from_secs(15);
/// How long "nothing happens" is observed (no relay, no kick).
const QUIET: Duration = Duration::from_secs(2);
/// More than one Paper tick (spike B used 500 ms).
const PAPER_TICK_WAIT: Duration = Duration::from_millis(600);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

// ---------------------------------------------------------------------------------------------
// What the clients saw
// ---------------------------------------------------------------------------------------------

/// A relayed `player_chat`, with the signature compared to the one the sender produced.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ChatView {
    global_index: i32,
    sender: Uuid,
    index: i32,
    signature_is_the_senders: bool,
    content: String,
    last_seen: Vec<PackedSignature>,
    chat_type: i32,
    name: TextComponent,
    unsigned_content: Option<TextComponent>,
}

/// A received `INITIALIZE_CHAT` entry, compared to what the player sent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct InitView {
    player: Uuid,
    session_id: Uuid,
    matches_the_update: bool,
}

/// Everything the script records on one server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Report {
    /// Bravo's view of Alpha's session, then Alpha's view of Bravo's.
    inits: Vec<Option<InitView>>,
    /// Alpha's first signed message as Bravo received it.
    first: Option<ChatView>,
    /// Bravo's reply, which acknowledges the first message, as Alpha received it.
    reply: Option<ChatView>,
    /// Alpha's signed `/msg Bravo` and `/me`: Bravo's copy, then Alpha's, of each.
    commands: Vec<Option<ChatView>>,
    /// The disguised chats Bravo got after Alpha's unsigned `/me`.
    unsigned_command: Vec<TextComponent>,
    /// The system messages Alpha got after its tampered message.
    tampered_feedback: Vec<TextComponent>,
    /// Whether Bravo received the tampered message.
    tampered_relayed: bool,
    /// Whether Alpha was kicked for the tampered message.
    tampered_kick: Option<String>,
    /// Bravo's kick for acknowledging an unknown message.
    ack_kick: Option<String>,
    /// Charlie's kick for a key that already expired.
    expired_kick: Option<String>,
    /// Alpha's kick for a new key that expires before its current one.
    shorter_kick: Option<String>,
}

fn count(trace: &JoinTrace, id: i32) -> usize {
    trace.in_state(State::Play).filter(|p| p.id == id).count()
}

fn player_chats(trace: &JoinTrace) -> Vec<PlayerChat> {
    trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::PLAYER_CHAT)
        .map(|p| decode(p).unwrap())
        .collect()
}

fn view(chat: &PlayerChat, sent: &MessageSignature) -> ChatView {
    ChatView {
        global_index: chat.global_index.0,
        sender: chat.sender,
        index: chat.index.0,
        signature_is_the_senders: chat.signature.as_ref() == Some(sent),
        content: chat.body.content.clone(),
        last_seen: chat.body.last_seen.clone(),
        chat_type: chat.chat_type.chat_type,
        name: chat.chat_type.name.clone(),
        unsigned_content: chat.unsigned_content.clone(),
    }
}

/// The `INITIALIZE_CHAT` entry of `player` in `trace`, if any.
fn init_entry(trace: &JoinTrace, player: Uuid) -> Option<(Uuid, Vec<u8>, i64)> {
    trace
        .in_state(State::Play)
        .filter(|p| p.id == cb::PLAYER_INFO_UPDATE)
        .filter_map(|p| decode::<PlayerInfoUpdate>(p).ok())
        .filter(|u| u.actions & (1 << player_info_action::INITIALIZE_CHAT) != 0)
        .flat_map(|u| u.entries)
        .filter(|e| e.profile.id == player)
        .find_map(|e| e.chat_session)
        .map(|s| (s.session_id, s.public_key.key.0, s.public_key.expires_at))
}

/// Pumps until `player`'s `INITIALIZE_CHAT` arrives and checks it against the update.
async fn wait_init(
    session: &mut Session,
    player: Uuid,
    session_id: Uuid,
    expires_at: i64,
) -> Result<Option<InitView>> {
    let key = ChatSigner::fixture().public_der().to_vec();
    session
        .pump_until(WAIT, &mut |t| init_entry(t, player).is_some())
        .await?;
    Ok(
        init_entry(session.trace(), player).map(|(id, sent_key, expiry)| InitView {
            player,
            session_id: id,
            matches_the_update: id == session_id && sent_key == key && expiry == expires_at,
        }),
    )
}

/// A `chat_session_update` for `name` signed by the fake services key.
async fn send_session(
    session: &mut Session,
    name: &str,
    session_id: Uuid,
    expires_at: i64,
) -> Result<()> {
    let signer = ChatSigner::fixture();
    let signature =
        FakeServices::profile_key_signature(offline_uuid(name), expires_at, signer.public_der())?;
    session
        .send(&signer.session_update(session_id, expires_at, &signature))
        .await
}

/// The kick that ends `session` within `timeout`, if any.
async fn kick_within(session: &mut Session, timeout: Duration) -> Option<String> {
    match session.pump_until(timeout, &mut |_| false).await {
        Ok(_) => None,
        Err(e) => Some(
            e.downcast_ref::<Kicked>()
                .map_or_else(|| format!("error: {e}"), |k| k.reason.clone()),
        ),
    }
}

/// The checksum of a last-seen list: Java `Arrays.hashCode` per signature, the same reduction
/// over the list, the low byte, and 0 mapped to 1 (`LastSeenMessages.computeChecksum`).
fn last_seen_checksum(signatures: &[MessageSignature]) -> i8 {
    let mut list = 1i32;
    for signature in signatures {
        let mut hash = 1i32;
        for byte in signature.0.as_slice() {
            hash = hash
                .wrapping_mul(31)
                .wrapping_add(i32::from(i8::from_ne_bytes([*byte])));
        }
        list = list.wrapping_mul(31).wrapping_add(hash);
    }
    let low = list.to_le_bytes()[0];
    i8::from_ne_bytes([if low == 0 { 1 } else { low }])
}

/// The script, identical on both servers except the tick wait against Paper.
#[allow(clippy::too_many_lines)]
async fn script(addr: SocketAddr, paper: bool) -> Result<Report> {
    let mut report = Report::default();
    let signer = ChatSigner::fixture();
    let (alpha_id, bravo_id) = (offline_uuid("Alpha"), offline_uuid("Bravo"));
    let alpha_session = Uuid::from_u128((0xA1_u128 << 64) | 1);
    let bravo_session = Uuid::from_u128((0xB2_u128 << 64) | 2);
    let expires_at = now_ms() + DAY_MS;

    let mut alpha = Session::join(addr, "Alpha").await?;
    alpha.wait_ready().await?;
    let mut bravo = Session::join(addr, "Bravo").await?;
    bravo.wait_ready().await?;
    alpha.pump_for(Duration::from_millis(500)).await?;

    // INITIALIZE_CHAT reaches the other player before any chat.
    send_session(&mut alpha, "Alpha", alpha_session, expires_at).await?;
    report
        .inits
        .push(wait_init(&mut bravo, alpha_id, alpha_session, expires_at).await?);
    send_session(&mut bravo, "Bravo", bravo_session, expires_at).await?;
    report
        .inits
        .push(wait_init(&mut alpha, bravo_id, bravo_session, expires_at).await?);
    if paper {
        alpha.pump_for(PAPER_TICK_WAIT).await?;
    }

    // Alpha's first signed message (link index 0, no last-seen entries).
    let first = signer.signed_chat(
        alpha_id,
        alpha_session,
        0,
        "first signed message",
        now_ms(),
        0x1234,
    )?;
    let first_signature = first.signature.clone().unwrap();
    alpha.send(&first).await?;
    bravo
        .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 1)
        .await?;
    alpha
        .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 1)
        .await?;
    report.first = player_chats(bravo.trace())
        .first()
        .map(|c| view(c, &first_signature));

    // Bravo replies acknowledging it: Bravo's server-side window is 20 empty slots plus the
    // first message, so the update advances by one and acknowledges the newest slot (19).
    let mut acknowledged = LastSeenUpdate {
        offset: VarInt(1),
        checksum: last_seen_checksum(std::slice::from_ref(&first_signature)),
        ..LastSeenUpdate::default()
    };
    acknowledged.acknowledged.set(19);
    let reply = signer.signed_chat_with_last_seen(
        bravo_id,
        bravo_session,
        0,
        "acknowledging reply",
        now_ms(),
        0x5678,
        std::slice::from_ref(&first_signature),
        acknowledged,
    )?;
    let reply_signature = reply.signature.clone().unwrap();
    bravo.send(&reply).await?;
    alpha
        .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 2)
        .await?;
    bravo
        .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= 2)
        .await?;
    report.reply = player_chats(alpha.trace())
        .get(1)
        .map(|c| view(c, &reply_signature));

    // Signed command arguments take the next links of Alpha's chain; an unsigned command
    // with a message argument (not enforced here) is a system message.
    for (index, command, argument, content) in [
        (1, "msg Bravo signed whisper", "message", "signed whisper"),
        (2, "me signed wave", "action", "signed wave"),
    ] {
        let sent = signer.signed_chat(alpha_id, alpha_session, index, content, now_ms(), 0x2345)?;
        let signature = sent.signature.clone().unwrap();
        let wanted = usize::try_from(index)? + 2;
        alpha
            .send(&ChatCommandSigned {
                command: BoundedString(command.to_owned()),
                timestamp: sent.timestamp,
                salt: sent.salt,
                argument_signatures: ArgumentSignatures(vec![ArgumentSignature {
                    name: BoundedString(argument.to_owned()),
                    signature: signature.clone(),
                }]),
                last_seen: LastSeenUpdate::default(),
            })
            .await?;
        for receiver in [&mut bravo, &mut alpha] {
            receiver
                .pump_until(WAIT, &mut |t| count(t, cb::PLAYER_CHAT) >= wanted)
                .await?;
            report.commands.push(
                player_chats(receiver.trace())
                    .last()
                    .map(|c| view(c, &signature)),
            );
        }
    }
    alpha.send_command("me unsigned wave").await?;
    bravo
        .pump_until(WAIT, &mut |t| count(t, cb::DISGUISED_CHAT) >= 1)
        .await?;
    report.unsigned_command = bravo
        .trace()
        .in_state(State::Play)
        .filter(|p| p.id == cb::DISGUISED_CHAT)
        .map(|p| decode::<DisguisedChat>(p).unwrap().message)
        .collect();

    // A tampered signature: a red system message for the sender, no relay, no kick.
    let mut tampered = signer.signed_chat(
        alpha_id,
        alpha_session,
        3,
        "tampered message",
        now_ms(),
        0x9abc,
    )?;
    if let Some(signature) = tampered.signature.as_mut() {
        signature.0[0] ^= 0x01;
    }
    let system_before = count(alpha.trace(), cb::SYSTEM_CHAT);
    let bravo_chats = count(bravo.trace(), cb::PLAYER_CHAT);
    alpha.send(&tampered).await?;
    report.tampered_kick = kick_within(&mut alpha, QUIET).await;
    bravo.pump_for(QUIET).await?;
    report.tampered_feedback = alpha
        .trace()
        .in_state(State::Play)
        .filter(|p| p.id == cb::SYSTEM_CHAT)
        .skip(system_before)
        .map(|p| decode::<SystemChat>(p).unwrap().content)
        .collect();
    report.tampered_relayed = count(bravo.trace(), cb::PLAYER_CHAT) > bravo_chats;

    // Acknowledging slot 0, which holds no message, fails last-seen validation: a kick.
    let mut unknown = LastSeenUpdate::default();
    unknown.acknowledged.set(0);
    bravo
        .send(&Chat {
            message: BoundedString("bad acknowledgement".to_owned()),
            timestamp: now_ms(),
            salt: 0,
            signature: None,
            last_seen: unknown,
        })
        .await?;
    report.ack_kick = kick_within(&mut bravo, WAIT).await;

    // A key that already expired: accepted, no kick (vanilla has no expiry check here).
    let mut charlie = Session::join(addr, "Charlie").await?;
    charlie.wait_ready().await?;
    send_session(
        &mut charlie,
        "Charlie",
        Uuid::from_u128((0xC3_u128 << 64) | 3),
        now_ms() - 60_000,
    )
    .await?;
    report.expired_kick = kick_within(&mut charlie, WAIT).await;

    // A new key that expires before the current one: a kick.
    send_session(
        &mut alpha,
        "Alpha",
        Uuid::from_u128((0xA1_u128 << 64) | 4),
        expires_at - 60_000,
    )
    .await?;
    report.shorter_kick = kick_within(&mut alpha, WAIT).await;
    Ok(report)
}

// ---------------------------------------------------------------------------------------------
// Servers
// ---------------------------------------------------------------------------------------------

fn on_paper(fake: &FakeServices) -> Report {
    let url = fake.url_for_host(
        &format!("{DOCKER_HOST}:{}", fake.address().port()),
        "/minecraft/client",
    );
    let empty = tempfile::tempdir().unwrap();
    let paper = ThrowawayPaper::start(
        &empty.path().join("new"),
        &PaperProps::flat(VIEW_DISTANCE).with_discovery(&url),
    )
    .unwrap();
    println!("Paper build: {}", paper.build());
    for rule in ["gamerule spawn_monsters false", "gamerule spawn_mobs false"] {
        paper.rcon(rule).unwrap();
    }
    runtime().block_on(script(paper.addr(), true)).unwrap()
}

fn on_plank(fake: &FakeServices) -> Report {
    let mut plank = PlankConfig::default();
    plank.auth.discovery_url = Some(fake.discovery_url());
    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    let keys_before = fake.requests_for("/publickeys");
    let server = start_plank_with(
        TempWorld::empty().unwrap(),
        settings,
        reference_world(Path::new("unused")),
        None,
        plank,
    )
    .unwrap();
    // The services key set loads in the background; chat sessions need it.
    let deadline = Instant::now() + WAIT;
    while fake.requests_for("/publickeys") == keys_before {
        assert!(Instant::now() < deadline, "Plank never fetched /publickeys");
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    let report = runtime().block_on(script(server.local_addr(), false));
    server.shutdown();
    report.unwrap()
}

// ---------------------------------------------------------------------------------------------
// Test
// ---------------------------------------------------------------------------------------------

#[test]
#[ignore = "starts a throwaway Paper in Docker; run with --run-ignored all"]
fn signed_chat_matches_paper() {
    let fake = FakeServices::start(SocketAddr::from(([0, 0, 0, 0], 0)), FakeMode::Online)
        .expect("starting the fake services on 0.0.0.0");
    let paper = on_paper(&fake);
    assert!(
        fake.requests_for("/publickeys") > 0,
        "Paper never fetched the fake services keys"
    );
    let plank = on_plank(&fake);
    println!("Paper: {paper:#?}");
    assert_eq!(paper, plank, "Paper vs Plank");

    // What both showed, pinned so a shared regression is caught too.
    let (alpha_id, bravo_id) = (offline_uuid("Alpha"), offline_uuid("Bravo"));
    assert_eq!(paper.inits.len(), 2);
    for (init, player) in paper.inits.iter().zip([alpha_id, bravo_id]) {
        let init = init
            .as_ref()
            .expect("INITIALIZE_CHAT before the first chat");
        assert_eq!(init.player, player);
        assert!(init.matches_the_update);
    }
    let first = paper.first.as_ref().expect("the first message was relayed");
    assert_eq!(first.sender, alpha_id);
    assert_eq!(first.index, 0);
    assert!(first.signature_is_the_senders, "relayed with the signature");
    assert!(first.last_seen.is_empty());
    let reply = paper.reply.as_ref().expect("the reply was relayed");
    assert_eq!(reply.sender, bravo_id);
    assert!(reply.signature_is_the_senders);
    // Alpha has the first signature cached, so the reply's last-seen entry is packed.
    assert_eq!(reply.last_seen, [PackedSignature::Id(0)]);
    assert_eq!(paper.commands.len(), 4);
    for (chat, index) in paper.commands.iter().zip([1, 1, 2, 2]) {
        let chat = chat.as_ref().expect("the command's message was relayed");
        assert_eq!((chat.sender, chat.index), (alpha_id, index));
        assert!(chat.signature_is_the_senders, "relayed with the signature");
    }
    assert_eq!(paper.unsigned_command.len(), 1);
    assert!(!paper.tampered_relayed);
    assert_eq!(paper.tampered_kick, None);
    assert_eq!(
        paper
            .tampered_feedback
            .iter()
            .map(TextComponent::to_plain_string)
            .collect::<Vec<_>>(),
        ["chat.disabled.invalid_signature"]
    );
    assert_eq!(
        paper.ack_kick.as_deref(),
        Some("multiplayer.disconnect.chat_validation_failed")
    );
    // An already-expired key is accepted like vanilla (Paper only logs "Player profile key
    // for <name> has expired!"); a key that expires before the current one is a kick.
    assert_eq!(paper.expired_kick, None);
    assert_eq!(
        paper.shorter_kick.as_deref(),
        Some("multiplayer.disconnect.expired_public_key")
    );
}

// ---------------------------------------------------------------------------------------------
// Chat spam
// ---------------------------------------------------------------------------------------------

/// Joins, switches to Commands Only, sends one refused chat message (waiting for its
/// `chat.cannotSend` notice), then a burst of three more; returns the kick that ends the
/// session, if any. The chat spam threshold is two seconds: the first message is under it,
/// the burst is not, so only a server that counts refused attempts kicks.
async fn spam_script(addr: SocketAddr) -> Result<Option<String>> {
    let mut session = Session::join(addr, "Spammer").await?;
    session.wait_ready().await?;
    session.pump_for(Duration::from_millis(200)).await?;
    session
        .send(&ClientInformationPacket(ClientInformation {
            language: BoundedString("en_us".to_owned()),
            view_distance: 10,
            chat_visibility: VarInt(1),
            chat_colors: true,
            skin_parts: 0x7F,
            main_hand: VarInt(1),
            text_filtering: false,
            allows_listing: true,
            particle_status: VarInt(0),
        }))
        .await?;
    let notices = count(session.trace(), cb::SYSTEM_CHAT);
    let message = |i: usize| Chat {
        message: BoundedString(format!("spam {i}")),
        timestamp: now_ms(),
        salt: 0,
        signature: None,
        last_seen: LastSeenUpdate::default(),
    };
    session.send(&message(0)).await?;
    // The refusal proves the server applied the Commands Only visibility before the burst.
    session
        .pump_until(WAIT, &mut |t| count(t, cb::SYSTEM_CHAT) > notices)
        .await?;
    let batch: Vec<Chat> = (1..4).map(message).collect();
    session.send_batch(&batch).await?;
    Ok(kick_within(&mut session, WAIT).await)
}

/// Paper counts refused chat attempts (Commands Only) toward its spam threshold, so a
/// configured threshold kicks on both servers, and the kick reason matches.
#[test]
#[ignore = "starts a throwaway Paper in Docker; run with --run-ignored all"]
fn chat_spam_kick_matches_paper() {
    let empty = tempfile::tempdir().unwrap();
    let paper = ThrowawayPaper::start(
        &empty.path().join("new"),
        &PaperProps::flat(VIEW_DISTANCE).with("chat-spam-threshold-seconds", "2"),
    )
    .unwrap();
    println!("Paper build: {}", paper.build());
    let paper_kick = runtime().block_on(spam_script(paper.addr())).unwrap();

    let mut settings = reference_settings();
    settings.view_distance = VIEW_DISTANCE;
    settings.simulation_distance = VIEW_DISTANCE;
    settings.chat_spam_threshold_seconds = 2;
    let server = start_plank_with(
        TempWorld::empty().unwrap(),
        settings,
        reference_world(Path::new("unused")),
        None,
        PlankConfig::default(),
    )
    .unwrap();
    let plank_kick = runtime()
        .block_on(spam_script(server.local_addr()))
        .unwrap();
    server.shutdown();

    assert_eq!(
        paper_kick.as_deref(),
        Some("disconnect.spam"),
        "Paper kicks a Commands Only sender for spam"
    );
    assert_eq!(plank_kick, paper_kick, "Paper vs Plank");
}
