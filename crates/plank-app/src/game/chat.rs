//! Chat and the tab list: join and quit messages, tab list entries and latency, and offline
//! (unsigned) player chat, in Paper's order (M4 design D8, D12-D15).
//!
//! Plank has no language files, so the console text of a system message is written here in
//! English (`en_us`), like vanilla's `Component.getString()` on the server.

use std::net::SocketAddr;

use bytes::Bytes;
use plank_game::hooks::{self, GameHooks, Observed, PlayerRef, Scope};
use plank_game::scoreboard::Scoreboard;
use plank_ports::{ConnectionId, ProfileKeyAuthority};
use plank_protocol::encode_packet;
use plank_protocol::packets::play::{
    self, ChatTypeBound, DisguisedChat, FilterMask, MessageSignature, PackedSignature, PlayerChat,
    PlayerInfoEntry, PlayerInfoRemove, PlayerInfoUpdate, SignedMessageBody, SystemChat,
    player_info_action,
};
use plank_protocol::types::VarInt;
use plank_types::text::{ClickEvent, Content, HoverEvent, NamedColor, TextColor, TranslationArg};
use plank_types::{Identifier, TextComponent, Vec3};
use rustc_hash::FxHashMap;
use tracing::{error, info, warn};
use uuid::Uuid;

use super::ServerState;
use super::commands::signing::SignedArgument;
use super::player::Player;
use super::scoreboard::with_team_name;
use super::secure_chat::{Decoded, SessionFailure, SessionUpdate, TRACKED_CAP, is_expired};

/// Vanilla's `PlayerList.tick` sends latencies when its counter exceeds this value, then
/// resets it to 0: one broadcast every 601 ticks.
const LATENCY_COUNTER_LIMIT: u32 = 600;

/// The `minecraft:chat_type` registry id of `minecraft:chat` (written as `VarInt 1`).
const CHAT_TYPE_CHAT: i32 = 0;

/// A client's chat visibility setting (`ChatVisiblity`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChatVisibility {
    /// Id 0: every message.
    Full,
    /// Id 1: system messages only ("commands only").
    System,
    /// Id 2: overlay messages only.
    Hidden,
}

impl ChatVisibility {
    /// Vanilla's `ByIdMap.continuous(..., WRAP)`: out-of-range ids wrap around.
    pub fn from_id(id: i32) -> Self {
        match id.rem_euclid(3) {
            0 => Self::Full,
            1 => Self::System,
            _ => Self::Hidden,
        }
    }
}

/// The chat state of one receiver.
#[derive(Debug, Clone)]
pub(crate) struct ChatState {
    visibility: ChatVisibility,
    /// The next `player_chat` global index (`nextChatIndex`), per receiver from 0.
    next_index: i32,
}

impl ChatState {
    pub fn new(visibility: ChatVisibility) -> Self {
        Self {
            visibility,
            next_index: 0,
        }
    }

    pub fn visibility(&self) -> ChatVisibility {
        self.visibility
    }

    pub fn set_visibility(&mut self, visibility: ChatVisibility) {
        self.visibility = visibility;
    }

    /// `ServerPlayer.acceptsSystemMessages(false)`: hidden chat drops non-overlay messages.
    pub fn accepts_system_messages(&self) -> bool {
        self.visibility != ChatVisibility::Hidden
    }

    /// `ServerPlayer.acceptsChatMessages`: only full visibility receives player chat.
    pub fn accepts_chat_messages(&self) -> bool {
        self.visibility == ChatVisibility::Full
    }

    /// Takes the next global index (Java `int` post-increment, wrapping).
    fn take_index(&mut self) -> i32 {
        let index = self.next_index;
        self.next_index = self.next_index.wrapping_add(1);
        index
    }
}

/// The server-wide tab list latency timer (vanilla `PlayerList.sendAllPlayerInfoIn`).
#[derive(Debug, Default)]
pub(crate) struct LatencyTimer {
    counter: u32,
}

impl LatencyTimer {
    /// Advances one tick; true when the latencies are due (every 601 ticks, D14).
    pub fn tick(&mut self) -> bool {
        self.counter += 1;
        if self.counter > LATENCY_COUNTER_LIMIT {
            self.counter = 0;
            true
        } else {
            false
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Components
// ---------------------------------------------------------------------------------------------

/// `Player.getDisplayName()` with no team: the name with insertion, a `/tell` suggestion and
/// the entity hover (vanilla `Player.decorateDisplayNameComponent`, `Entity.createHoverEvent`).
pub(crate) fn display_name(name: &str, uuid: Uuid) -> TextComponent {
    TextComponent::text(name)
        .insertion(name)
        .click(ClickEvent::SuggestCommand(format!("/tell {name} ")))
        .hover(HoverEvent::ShowEntity {
            entity_type: player_type(),
            uuid,
            name: Some(Box::new(TextComponent::text(name))),
        })
}

fn player_type() -> Identifier {
    Identifier::minecraft("player").unwrap_or_else(|e| panic!("static identifier: {e}"))
}

/// `message` as the server's events hand it back: Paper gives the death, join, quit and
/// advancement lines to its events as Adventure components, which hold no child that is
/// empty altogether (empty text, no style, no children), at any depth. A styled empty child
/// stays, and so does an empty translation argument. Lines the server sends without an
/// event (commands, `/list`, `/team`) keep their empty children.
pub(crate) fn event_form(mut message: TextComponent) -> TextComponent {
    message.extra = std::mem::take(&mut message.extra)
        .into_iter()
        .map(event_form)
        .filter(|child| *child != TextComponent::text(""))
        .collect();
    if let Content::Translatable { args, .. } = &mut message.content {
        for arg in args {
            if let TranslationArg::Component(component) = arg {
                *component = event_form(std::mem::take(component));
            }
        }
    }
    if let Some(
        HoverEvent::ShowText(text)
        | HoverEvent::ShowEntity {
            name: Some(text), ..
        },
    ) = &mut message.style.hover_event
    {
        **text = event_form(std::mem::take(&mut **text));
    }
    message
}

/// The yellow `multiplayer.player.joined` message.
pub(crate) fn joined_message(name: &str, uuid: Uuid) -> TextComponent {
    TextComponent::translatable("multiplayer.player.joined", vec![display_name(name, uuid)])
        .color(TextColor::Named(NamedColor::Yellow))
}

/// The yellow `multiplayer.player.joined.renamed` message (new display name, old name).
pub(crate) fn joined_renamed_message(name: &str, uuid: Uuid, previous: &str) -> TextComponent {
    TextComponent::translatable(
        "multiplayer.player.joined.renamed",
        vec![display_name(name, uuid), TextComponent::text(previous)],
    )
    .color(TextColor::Named(NamedColor::Yellow))
}

/// The yellow `multiplayer.player.left` message.
pub(crate) fn left_message(name: &str, uuid: Uuid) -> TextComponent {
    TextComponent::translatable("multiplayer.player.left", vec![display_name(name, uuid)])
        .color(TextColor::Named(NamedColor::Yellow))
}

fn red(key: &str) -> TextComponent {
    TextComponent::translatable(key, vec![]).color(TextColor::Named(NamedColor::Red))
}

// ---------------------------------------------------------------------------------------------
// Log lines (D8)
// ---------------------------------------------------------------------------------------------

/// Java's `Double.toString` (JDK 19+, shortest round-trip digits): plain decimal with at least
/// one fractional digit for magnitudes in `[1e-3, 1e7)`, otherwise `d.dddE±n`.
pub(crate) fn java_double(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    if value.classify() == std::num::FpCategory::Zero {
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_owned();
    }
    if (1e-3..1e7).contains(&value.abs()) {
        let plain = format!("{value}");
        return if plain.contains('.') {
            plain
        } else {
            plain + ".0"
        };
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific
        .split_once('e')
        .unwrap_or((scientific.as_str(), "0"));
    if mantissa.contains('.') {
        format!("{mantissa}E{exponent}")
    } else {
        format!("{mantissa}.0E{exponent}")
    }
}

/// Java's `InetSocketAddress.toString()` for an unresolved peer: `/127.0.0.1:54321`, and
/// `/[0:0:0:0:0:0:0:1]:54321` for IPv6 (groups expanded, no `::` compression).
pub(crate) fn java_socket_address(address: SocketAddr) -> String {
    match address {
        SocketAddr::V4(v4) => format!("/{}:{}", v4.ip(), v4.port()),
        SocketAddr::V6(v6) => {
            let groups: Vec<String> = v6
                .ip()
                .segments()
                .iter()
                .map(|g| format!("{g:x}"))
                .collect();
            let scope = if v6.scope_id() == 0 {
                String::new()
            } else {
                format!("%{}", v6.scope_id())
            };
            format!("/[{}{scope}]:{}", groups.join(":"), v6.port())
        }
    }
}

/// Paper's spawn line: `Steve[/127.0.0.1:54321] logged in with entity id 1 at
/// ([minecraft:overworld]0.5, -60.0, 0.5)`. A client without a socket address (in-memory
/// tests) is shown as `local`; with `log-ips` off a present address shows as `IP hidden`,
/// as vanilla's loggable address does.
pub(crate) fn spawn_log_line(
    name: &str,
    address: Option<SocketAddr>,
    entity_id: i32,
    dimension: &str,
    pos: Vec3,
    log_ips: bool,
) -> String {
    let address = address.map_or_else(
        || "local".to_owned(),
        |address| {
            if log_ips {
                java_socket_address(address)
            } else {
                "IP hidden".to_owned()
            }
        },
    );
    format!(
        "{name}[{address}] logged in with entity id {entity_id} at ([{dimension}]{}, {}, {})",
        java_double(pos.x),
        java_double(pos.y),
        java_double(pos.z)
    )
}

// ---------------------------------------------------------------------------------------------
// Broadcasts
// ---------------------------------------------------------------------------------------------

fn encode<P: plank_protocol::Packet + plank_protocol::Encode>(packet: &P) -> Option<Bytes> {
    match encode_packet(packet) {
        Ok(bytes) => Some(Bytes::from(bytes)),
        Err(e) => {
            warn!("failed to encode {}: {e}", P::NAME);
            None
        }
    }
}

/// `PlayerList.broadcastSystemMessage(message, false)` for an advancement announcement,
/// which Paper's event hands back ([`event_form`]).
pub(crate) fn broadcast_advancement(state: &mut ServerState, message: TextComponent) {
    broadcast_announcement(state, event_form(message));
}

/// `PlayerList.broadcastSystemMessage(message, false)` for an announcement sent with no
/// event (`/random roll`), the message as it is, to every player of every level who accepts
/// system messages.
pub(crate) fn broadcast_announcement(state: &mut ServerState, message: TextComponent) {
    info!("System chat: {}", message.to_plain_string());
    state.send_to_everyone_if(
        &SystemChat {
            content: message,
            overlay: false,
        },
        |player| player.chat().accepts_system_messages(),
    );
}

/// `PlayerList.broadcastSystemMessage(message, false)`: logs `System chat: <text>` and sends
/// the message to every player that accepts system messages.
fn broadcast_system(
    players: &mut FxHashMap<ConnectionId, Player>,
    message: TextComponent,
    console: &str,
) {
    info!("System chat: {console}");
    let Some(packet) = encode(&SystemChat {
        content: message,
        overlay: false,
    }) else {
        return;
    };
    for player in players.values_mut() {
        if player.chat().accepts_system_messages() {
            player.send_bytes(&packet);
        }
    }
}

/// The chat and tab list part of Paper's `PlayerList.placeNewPlayer`, run once the newcomer
/// is in `players`: the join message to everyone (the newcomer included), the newcomer's
/// entry to everyone, then the other players' entries to the newcomer (only if there are
/// any, in join order).
///
/// ADR 0022: the `player.join` hook may replace the join message or drop it.
pub(crate) fn announce_join(
    players: &mut FxHashMap<ConnectionId, Player>,
    newcomer: ConnectionId,
    previous_name: Option<&str>,
    board: &Scoreboard,
    hooks: &dyn GameHooks,
    scope: Scope,
) {
    let Some(player) = players.get(&newcomer) else {
        return;
    };
    let name = player.name().to_owned();
    let uuid = player.uuid();
    let own_entry = player.info_packet();
    let who = PlayerRef {
        entity_id: player.entity_id(),
        uuid: uuid.as_u128(),
    };

    let message = match previous_name {
        Some(previous) if !previous.eq_ignore_ascii_case(&name) => {
            joined_renamed_message(&name, uuid, previous)
        }
        _ => joined_message(&name, uuid),
    };
    let message = event_form(with_team_name(board, message));
    let decision = hooks.ask(|hooks| {
        let event = hooks::Join {
            player: who,
            name: name.clone(),
            message: message.clone(),
        };
        hooks.join(scope, &event)
    });
    match decision.modification() {
        None => broadcast_system(players, message, &format!("{name} joined the game")),
        Some(Some(message)) => {
            let message = event_form(message);
            let console = message.to_plain_string();
            broadcast_system(players, message, &console);
        }
        Some(None) => {}
    }

    for player in players.values_mut() {
        player.send_bytes(&own_entry);
    }

    let mut others: Vec<&Player> = players
        .iter()
        .filter(|(connection, _)| **connection != newcomer)
        .map(|(_, player)| player)
        .collect();
    if others.is_empty() {
        return;
    }
    others.sort_by_key(|player| player.entity_id());
    let entries: Vec<PlayerInfoEntry> = others.iter().map(|p| p.info_entry()).collect();
    let packet = encode(&PlayerInfoUpdate {
        actions: 0xFF,
        entries,
    });
    if let (Some(packet), Some(player)) = (packet, players.get_mut(&newcomer)) {
        player.send_bytes(&packet);
    }
}

/// The tab list and chat part of Paper's quit (`PlayerList.remove`, then
/// `removePlayerFromWorld`): `player_info_remove` to the remaining players, then the left
/// message. The leaver is no longer in `players`. Entity removal comes before this, from
/// the tracking quit hook.
///
/// ADR 0022: the `player.quit` hook may replace the left message or drop it.
pub(crate) fn announce_quit(
    players: &mut FxHashMap<ConnectionId, Player>,
    leaver: &Player,
    board: &Scoreboard,
    hooks: &dyn GameHooks,
    scope: Scope,
) {
    if let Some(removal) = encode(&PlayerInfoRemove {
        profile_ids: vec![leaver.uuid()],
    }) {
        for player in players.values_mut() {
            player.send_bytes(&removal);
        }
    }
    // A kicked player's leave line has the plain name (Paper's kick event); any other quit
    // shows the display name.
    let message = if leaver.was_kicked() {
        TextComponent::translatable(
            "multiplayer.player.left",
            vec![TextComponent::text(leaver.name())],
        )
        .color(TextColor::Named(NamedColor::Yellow))
    } else {
        event_form(with_team_name(
            board,
            left_message(leaver.name(), leaver.uuid()),
        ))
    };
    let decision = hooks.ask(|hooks| {
        let event = hooks::Quit {
            player: PlayerRef {
                entity_id: leaver.entity_id(),
                uuid: leaver.uuid().as_u128(),
            },
            name: leaver.name().to_owned(),
            message: message.clone(),
        };
        hooks.quit(scope, &event)
    });
    match decision.modification() {
        None => broadcast_system(
            players,
            message,
            &format!("{} left the game", leaver.name()),
        ),
        Some(Some(message)) => {
            let message = event_form(message);
            let console = message.to_plain_string();
            broadcast_system(players, message, &console);
        }
        Some(None) => {}
    }
}

/// The periodic `player_info_update` with only `UPDATE_LATENCY` (action byte 0x10): every
/// player is one entry, in join order, and everyone receives it.
pub(crate) fn broadcast_latency(players: &mut FxHashMap<ConnectionId, Player>) {
    if players.is_empty() {
        return;
    }
    let mut entries: Vec<(i32, Uuid, i32)> = players
        .values()
        .map(|p| (p.entity_id(), p.uuid(), p.latency_ms()))
        .collect();
    entries.sort_unstable_by_key(|(entity_id, _, _)| *entity_id);
    let Some(packet) = encode(&PlayerInfoUpdate::latency(
        entries
            .into_iter()
            .map(|(_, uuid, latency)| (uuid, latency)),
    )) else {
        return;
    };
    for player in players.values_mut() {
        player.send_bytes(&packet);
    }
}

/// `UPDATE_HAT` (action byte 0x80) to everyone after a client information packet toggled the
/// player's hat layer (vanilla `handleClientInformation`'s `broadcastAll`): every player of
/// every level, the ones set aside while the sender's level is worked on included
/// (tracking review 7).
pub(crate) fn broadcast_hat(
    players: &mut FxHashMap<ConnectionId, Player>,
    away: &mut FxHashMap<ConnectionId, Player>,
    changed: ConnectionId,
) {
    let Some(entry) = players.get(&changed).map(Player::info_entry) else {
        return;
    };
    let Some(packet) = encode(&PlayerInfoUpdate {
        actions: 1 << player_info_action::UPDATE_HAT,
        entries: vec![entry],
    }) else {
        return;
    };
    for player in players.values_mut().chain(away.values_mut()) {
        player.send_bytes(&packet);
    }
}

// ---------------------------------------------------------------------------------------------
// Serverbound chat
// ---------------------------------------------------------------------------------------------

/// `StringUtil.isAllowedChatCharacter`: no section sign, no control characters, no DEL.
pub(super) fn is_allowed_chat_character(c: char) -> bool {
    c != '\u{a7}' && c >= ' ' && c != '\u{7f}'
}

/// Vanilla's cap on tracked signed messages sent to one client.
const MAX_PENDING_CHATS: usize = TRACKED_CAP;

fn kick_chat_validation(players: &mut FxHashMap<ConnectionId, Player>, connection: ConnectionId) {
    if let Some(player) = players.get_mut(&connection) {
        error!(
            "Failed to validate message acknowledgements from {}",
            player.name()
        );
        player.kick(TextComponent::translatable(
            "multiplayer.disconnect.chat_validation_failed",
            vec![],
        ));
    }
}

/// `ServerGamePacketListenerImpl.handleChat` with Paper's additions (D15): apply the last-seen
/// update first, then validate, decode and relay per receiver. `enforce` is the effective secure
/// chat flag for this packet.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "one handler mirrors vanilla's ordered checks; splitting would hide that order"
)]
pub(crate) fn handle_chat(
    players: &mut FxHashMap<ConnectionId, Player>,
    sender: ConnectionId,
    packet: &play::Chat,
    now_ms: i64,
    enforce: bool,
    is_op: bool,
    hooks: &dyn GameHooks,
    scope: Scope,
) {
    let Some(player) = players.get_mut(&sender) else {
        return;
    };
    let Ok(last_seen) = player.signed_chat_mut().apply_last_seen(packet.last_seen) else {
        kick_chat_validation(players, sender);
        return;
    };
    let message = packet.message.0.as_str();
    if !message.chars().all(is_allowed_chat_character) {
        player.kick(TextComponent::translatable(
            "multiplayer.disconnect.illegal_characters",
            vec![],
        ));
        return;
    }
    if player.chat().visibility() == ChatVisibility::Hidden {
        player.send(&SystemChat {
            content: red("chat.disabled.options"),
            overlay: false,
        });
        return;
    }
    // `tryHandleChat`: a legal message resets the idle clock before the handler runs.
    player.reset_last_action(now_ms);
    let decoded = match player
        .signed_chat_mut()
        .decode(packet, &last_seen, now_ms, enforce)
    {
        Ok(decoded) => decoded,
        Err(failure) => {
            warn!(
                "Failed to update secure chat state for {}: '{}'",
                player.name(),
                TextComponent::translatable(failure.component(), vec![]).to_plain_string()
            );
            player.send(&SystemChat {
                content: red(failure.component()),
                overlay: false,
            });
            return;
        }
    };
    // Paper's `broadcastChatMessage`: empty messages and "commands only" senders are refused
    // with a notice instead of being broadcast. Both still count below.
    if message.is_empty() {
        warn!("{} tried to send an empty message", player.name());
    } else if player.chat().visibility() == ChatVisibility::System {
        player.send(&SystemChat {
            content: red("chat.cannotSend"),
            overlay: false,
        });
    } else {
        let name = player.name().to_owned();
        let uuid = player.uuid();
        let who = PlayerRef {
            entity_id: player.entity_id(),
            uuid: uuid.as_u128(),
        };
        // ADR 0022: `player.chat`, where Paper fires its `AsyncChatEvent` (the chain is already
        // advanced). A cancel broadcasts nothing; a new text goes out as the unsigned content.
        let decision = hooks.ask(|hooks| {
            let event = hooks::Chat {
                player: who,
                message: message.to_owned(),
            };
            hooks.chat(scope, &event)
        });
        if !decision.is_cancelled() {
            let changed = decision.modification();
            let shown = changed.as_deref().unwrap_or(message);
            let (signature, index, timestamp, salt) = match decoded {
                Decoded::Unsigned => (None, 0, now_ms, 0),
                Decoded::Signed {
                    link,
                    signature,
                    older_than_five_minutes,
                } => {
                    if older_than_five_minutes {
                        warn!(
                            "Received expired chat: '{message}'. Is the client/server system time \
                             unsynchronized?"
                        );
                    }
                    (Some(signature), link.index, packet.timestamp, packet.salt)
                }
            };
            if signature.is_some() {
                info!("<{name}> {shown}");
            } else {
                info!("[Not Secure] <{name}> {shown}");
            }

            let mut chat = PlayerChat {
                global_index: VarInt(0),
                sender: uuid,
                index: VarInt(index),
                signature: signature.clone(),
                body: SignedMessageBody {
                    content: message.to_owned(),
                    timestamp,
                    salt,
                    last_seen: Vec::new(),
                },
                unsigned_content: changed
                    .as_ref()
                    .map(|text| TextComponent::text(text.clone())),
                filter_mask: FilterMask::PassThrough,
                // Paper binds the chat type to `CraftPlayer.displayName()`: the plain name.
                chat_type: ChatTypeBound {
                    chat_type: CHAT_TYPE_CHAT,
                    name: TextComponent::text(name),
                    target_name: None,
                },
            };
            for receiver in players.values_mut() {
                if receiver.chat().accepts_chat_messages() {
                    send_player_chat(receiver, &mut chat, &last_seen);
                }
            }
            hooks.tell(scope, || Observed::ChatSent {
                player: who,
                message: shown.to_owned(),
            });
        }
    }
    // Vanilla's `broadcastChatMessage` ends with `detectChatRateSpam`, which Paper runs for
    // every decoded message: the counter rises and a non-operator over the threshold is
    // kicked, also after an empty message or a "commands only" refusal and after a cancel.
    let Some(sender) = players.get_mut(&sender) else {
        return;
    };
    let under = sender.chat_spam_mut().increment_and_under_threshold();
    if !under && !is_op {
        sender.kick(TextComponent::translatable("disconnect.spam", vec![]));
    }
}

/// `ServerGamePacketListenerImpl.sendPlayerChatMessage`: `chat` with the receiver's global
/// index and, for a signed message, `last_seen` packed from the receiver's cache; the
/// signature is then tracked until the receiver acknowledges it.
fn send_player_chat(receiver: &mut Player, chat: &mut PlayerChat, last_seen: &[MessageSignature]) {
    // Pack before pushing: the ids refer to the cache state before this message.
    chat.body.last_seen = match &chat.signature {
        Some(_) => last_seen
            .iter()
            .map(|packed| {
                receiver.signed_chat().cache().pack(packed).map_or_else(
                    || PackedSignature::Full(packed.clone()),
                    PackedSignature::Id,
                )
            })
            .collect(),
        None => Vec::new(),
    };
    chat.global_index = VarInt(receiver.chat_mut().take_index());
    receiver.send(chat);
    if let Some(signature) = &chat.signature {
        receiver
            .signed_chat_mut()
            .track_sent(last_seen, signature.clone());
        if receiver.signed_chat().tracked_count() > MAX_PENDING_CHATS {
            receiver.kick(TextComponent::translatable(
                "multiplayer.disconnect.too_many_pending_chats",
                vec![],
            ));
        }
    }
}

/// `chat_ack` applies only the pending offset; failure kicks (`chat_validation_failed`).
pub(crate) fn handle_ack(
    players: &mut FxHashMap<ConnectionId, Player>,
    sender: ConnectionId,
    packet: &play::ChatAck,
) {
    let Some(player) = players.get_mut(&sender) else {
        return;
    };
    if player.signed_chat_mut().apply_ack(packet.offset.0).is_err() {
        kick_chat_validation(players, sender);
    }
}

/// `chat_session_update` in vanilla's order (D7): same session ignored, earlier expiry kicked,
/// unavailable keys ignored, Mojang signature validated, then a fresh chain and an
/// `INITIALIZE_CHAT` broadcast to everyone (the sender included).
pub(crate) fn handle_session_update(
    players: &mut FxHashMap<ConnectionId, Player>,
    sender: ConnectionId,
    packet: &play::ChatSessionUpdate,
    authority: &dyn ProfileKeyAuthority,
) {
    let Some(uuid) = players.get(&sender).map(Player::uuid) else {
        return;
    };
    let Some(player) = players.get_mut(&sender) else {
        return;
    };
    let outcome = player
        .signed_chat_mut()
        .update_session(packet.0.clone(), uuid, authority);
    match outcome {
        Ok(SessionUpdate::Unchanged) => {}
        Ok(SessionUpdate::IgnoredKeys) => {
            warn!(
                "Ignoring chat session from {} due to missing Services public key",
                player.name()
            );
        }
        Ok(SessionUpdate::Accepted) => broadcast_chat_session(players, sender),
        Err(SessionFailure::ExpiredKey) => player.kick(TextComponent::translatable(
            "multiplayer.disconnect.expired_public_key",
            vec![],
        )),
        Err(SessionFailure::InvalidSignature) => {
            warn!("Failed to validate profile key for {}", player.name());
            player.kick(TextComponent::translatable(
                "multiplayer.disconnect.invalid_public_key_signature",
                vec![],
            ));
        }
        Err(SessionFailure::MalformedKey) => player.kick(TextComponent::translatable(
            "disconnect.genericReason",
            vec![TextComponent::text(
                "Internal Exception: malformed profile public key",
            )],
        )),
    }
}

/// `PlayerList.broadcastAll(INITIALIZE_CHAT)` for one accepted session.
fn broadcast_chat_session(players: &mut FxHashMap<ConnectionId, Player>, sender: ConnectionId) {
    let Some(entry) = players.get(&sender).map(Player::info_entry) else {
        return;
    };
    let Some(packet) = encode(&PlayerInfoUpdate {
        actions: 1 << player_info_action::INITIALIZE_CHAT,
        entries: vec![entry],
    }) else {
        return;
    };
    for player in players.values_mut() {
        player.send_bytes(&packet);
    }
}

/// `chat_command_signed`, before anything else: applies its last-seen update and returns the
/// messages it acknowledges, which its argument signatures cover. `None` when the player was
/// kicked (or is gone) and the command must not run.
pub(crate) fn command_last_seen(
    players: &mut FxHashMap<ConnectionId, Player>,
    sender: ConnectionId,
    packet: &play::ChatCommandSigned,
) -> Option<Vec<MessageSignature>> {
    let player = players.get_mut(&sender)?;
    let last_seen = player.signed_chat_mut().apply_last_seen(packet.last_seen);
    if last_seen.is_err() {
        kick_chat_validation(players, sender);
    }
    last_seen.ok()
}

// ---------------------------------------------------------------------------------------------
// Chat from commands (`/msg`, `/say`, `/me`)
// ---------------------------------------------------------------------------------------------

/// The `minecraft:chat_type` registry id of `name` (e.g. `minecraft:say_command`), from the
/// synced registry order; 0 (`minecraft:chat`) for an unknown name.
pub(crate) fn chat_type_id(name: &str) -> i32 {
    plank_data::registry::synced_registry("minecraft:chat_type")
        .and_then(|registry| registry.id_of(name))
        .and_then(|id| i32::try_from(id).ok())
        .unwrap_or(CHAT_TYPE_CHAT)
}

/// A `message` argument ready to relay (the `PlayerChatMessage` vanilla's
/// `MessageArgument.resolveChatMessage` hands to `/msg`, `/say` and `/me`).
///
/// An argument a player sent with `chat_command_signed` is that player's and is relayed as
/// `player_chat`, signed when the player has a chat session. Any other (unsigned
/// `chat_command`, after `execute ... run`, console, RCON, command blocks) is a system
/// message, relayed as `disguised_chat`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CommandMessage {
    /// The player's signed-command argument, `None` for a system message.
    pub signed: Option<(Uuid, SignedArgument)>,
    /// The raw argument text (the signed body content).
    pub text: String,
    /// The argument with its selectors resolved (`Message.resolveComponent`).
    pub content: TextComponent,
}

impl CommandMessage {
    /// `withUnsignedContent(content)`: kept only when it differs from the literal text.
    fn unsigned_content(&self) -> Option<TextComponent> {
        (self.content != TextComponent::text(self.text.clone())).then(|| self.content.clone())
    }

    /// `decoratedContent()`: the unsigned content, else the literal text.
    pub fn decorated(&self) -> TextComponent {
        self.unsigned_content()
            .unwrap_or_else(|| TextComponent::text(self.text.clone()))
    }

    /// `PlayerList.verifyChatTrusted`: signed and not older than the server accepts.
    fn is_trusted(&self) -> bool {
        self.signed.as_ref().is_some_and(|(_, signed)| {
            signed.signature.is_some() && !is_expired(signed.timestamp, super::now_ms())
        })
    }
}

/// `ServerPlayer.sendChatMessage(OutgoingChatMessage.create(message), false, chat_type)`:
/// `player_chat` for a player's message, `disguised_chat` for a system one; nothing when the
/// receiver hides chat.
pub(crate) fn send_command_chat(
    receiver: &mut Player,
    message: &CommandMessage,
    chat_type: &ChatTypeBound,
) {
    if !receiver.chat().accepts_chat_messages() {
        return;
    }
    let Some((sender, signed)) = &message.signed else {
        receiver.send(&DisguisedChat {
            message: message.decorated(),
            chat_type: chat_type.clone(),
        });
        return;
    };
    let mut packet = PlayerChat {
        global_index: VarInt(0),
        sender: *sender,
        index: VarInt(signed.index),
        signature: signed.signature.clone(),
        body: SignedMessageBody {
            content: message.text.clone(),
            timestamp: signed.timestamp,
            salt: signed.salt,
            last_seen: Vec::new(),
        },
        unsigned_content: message.unsigned_content(),
        filter_mask: FilterMask::PassThrough,
        chat_type: chat_type.clone(),
    };
    send_player_chat(receiver, &mut packet, &signed.last_seen);
}

/// `PlayerList.broadcastChatMessage(message, source, chat_type)` for `/say` and `/me`: logs
/// the decorated text (`chat_key` with the sender name and the content), tagged `Not Secure`
/// unless the message is signed and recent, then sends it to every player in join order.
pub(crate) fn broadcast_command_chat(
    players: &mut FxHashMap<ConnectionId, Player>,
    message: &CommandMessage,
    chat_type: &ChatTypeBound,
    chat_key: &str,
) {
    let decorated =
        TextComponent::translatable(chat_key, vec![chat_type.name.clone(), message.decorated()]);
    let line = super::commands::render_english(&decorated);
    if message.is_trusted() {
        info!("{line}");
    } else {
        info!("[Not Secure] {line}");
    }
    let mut order: Vec<(i32, ConnectionId)> = players
        .iter()
        .map(|(connection, player)| (player.entity_id(), *connection))
        .collect();
    order.sort_unstable();
    for (_, connection) in order {
        if let Some(player) = players.get_mut(&connection) {
            send_command_chat(player, message, chat_type);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::unreadable_literal)]
    fn java_double_matches_double_to_string() {
        let cases = [
            (0.5, "0.5"),
            (64.0, "64.0"),
            (-60.0, "-60.0"),
            (100.5, "100.5"),
            (0.0, "0.0"),
            (-0.0, "-0.0"),
            (0.001, "0.001"),
            (0.0001, "1.0E-4"),
            (1.0e7, "1.0E7"),
            (9_999_999.0, "9999999.0"),
            (1.25e7, "1.25E7"),
            (-3.0e7, "-3.0E7"),
            (0.1 + 0.2, "0.30000000000000004"),
            (8.300000190734863, "8.300000190734863"),
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ];
        for (value, expected) in cases {
            assert_eq!(java_double(value), expected, "{value}");
        }
    }

    #[test]
    fn socket_addresses_print_like_java() {
        let v4: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        assert_eq!(java_socket_address(v4), "/127.0.0.1:54321");
        let v6: SocketAddr = "[::1]:25565".parse().unwrap();
        assert_eq!(java_socket_address(v6), "/[0:0:0:0:0:0:0:1]:25565");
    }

    #[test]
    fn spawn_line_has_paper_shape() {
        let address: SocketAddr = "127.0.0.1:54321".parse().unwrap();
        assert_eq!(
            spawn_log_line(
                "Steve",
                Some(address),
                123,
                "minecraft:overworld",
                Vec3::new(0.5, 64.0, 0.5),
                true
            ),
            "Steve[/127.0.0.1:54321] logged in with entity id 123 at \
             ([minecraft:overworld]0.5, 64.0, 0.5)"
        );
        // `log-ips=false`: vanilla's loggable address is "IP hidden" (a missing address
        // still prints "local").
        assert_eq!(
            spawn_log_line(
                "Steve",
                Some(address),
                123,
                "minecraft:overworld",
                Vec3::new(0.5, 64.0, 0.5),
                false
            ),
            "Steve[IP hidden] logged in with entity id 123 at \
             ([minecraft:overworld]0.5, 64.0, 0.5)"
        );
        assert_eq!(
            spawn_log_line("Steve", None, 123, "minecraft:overworld", Vec3::ZERO, false),
            "Steve[local] logged in with entity id 123 at ([minecraft:overworld]0.0, 0.0, 0.0)"
        );
    }

    #[test]
    fn visibility_ids_wrap_like_vanilla() {
        assert_eq!(ChatVisibility::from_id(0), ChatVisibility::Full);
        assert_eq!(ChatVisibility::from_id(1), ChatVisibility::System);
        assert_eq!(ChatVisibility::from_id(2), ChatVisibility::Hidden);
        assert_eq!(ChatVisibility::from_id(3), ChatVisibility::Full);
        assert_eq!(ChatVisibility::from_id(-1), ChatVisibility::Hidden);
    }

    #[test]
    fn latency_is_due_every_601_ticks() {
        let mut timer = LatencyTimer::default();
        let ticks: Vec<u32> = (1..=1202u32).filter(|_| timer.tick()).collect();
        assert_eq!(ticks, vec![601, 1202]);
    }

    #[test]
    fn command_chat_types_follow_the_registry() {
        plank_mojang::testing::install_registries().expect("official server jar");
        assert_eq!(chat_type_id("minecraft:chat"), 0);
        assert_eq!(chat_type_id("minecraft:emote_command"), 1);
        assert_eq!(chat_type_id("minecraft:msg_command_incoming"), 2);
        assert_eq!(chat_type_id("minecraft:msg_command_outgoing"), 3);
        assert_eq!(chat_type_id("minecraft:say_command"), 4);
    }

    #[test]
    fn illegal_characters() {
        assert!("hello world ~".chars().all(is_allowed_chat_character));
        assert!("é 日本 🙂".chars().all(is_allowed_chat_character));
        for bad in ['\u{a7}', '\n', '\u{0}', '\u{7f}'] {
            assert!(!is_allowed_chat_character(bad), "{bad:?}");
        }
    }
}
