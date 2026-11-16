//! Chat and the tab list: join and quit messages, tab list entries and latency, and offline
//! (unsigned) player chat, in Paper's order (M4 design D8, D12-D15).
//!
//! Plank has no language files, so the console text of a system message is written here in
//! English (`en_us`), like vanilla's `Component.getString()` on the server.

use std::net::SocketAddr;

use bytes::Bytes;
use plank_ports::ConnectionId;
use plank_protocol::encode_packet;
use plank_protocol::packets::play::{
    self, ChatTypeBound, FilterMask, PlayerChat, PlayerInfoEntry, PlayerInfoRemove,
    PlayerInfoUpdate, SignedMessageBody, SystemChat, player_info_action,
};
use plank_protocol::types::VarInt;
use plank_types::text::{ClickEvent, HoverEvent, NamedColor, TextColor};
use plank_types::{Identifier, TextComponent, Vec3};
use rustc_hash::FxHashMap;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use super::player::Player;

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

/// The yellow `multiplayer.player.joined` message.
pub(crate) fn joined_message(name: &str, uuid: Uuid) -> TextComponent {
    TextComponent::translatable("multiplayer.player.joined", vec![display_name(name, uuid)])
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
/// tests) is shown as `local`.
pub(crate) fn spawn_log_line(
    name: &str,
    address: Option<SocketAddr>,
    entity_id: i32,
    dimension: &str,
    pos: Vec3,
) -> String {
    let address = address.map_or_else(|| "local".to_owned(), java_socket_address);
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
pub(crate) fn announce_join(players: &mut FxHashMap<ConnectionId, Player>, newcomer: ConnectionId) {
    let Some(player) = players.get(&newcomer) else {
        return;
    };
    let name = player.name().to_owned();
    let uuid = player.uuid();
    let own_entry = player.info_packet();

    broadcast_system(
        players,
        joined_message(&name, uuid),
        &format!("{name} joined the game"),
    );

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
pub(crate) fn announce_quit(players: &mut FxHashMap<ConnectionId, Player>, leaver: &Player) {
    if let Some(removal) = encode(&PlayerInfoRemove {
        profile_ids: vec![leaver.uuid()],
    }) {
        for player in players.values_mut() {
            player.send_bytes(&removal);
        }
    }
    broadcast_system(
        players,
        left_message(leaver.name(), leaver.uuid()),
        &format!("{} left the game", leaver.name()),
    );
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
/// player's hat layer (vanilla `handleClientInformation`).
pub(crate) fn broadcast_hat(players: &mut FxHashMap<ConnectionId, Player>, changed: ConnectionId) {
    let Some(entry) = players.get(&changed).map(Player::info_entry) else {
        return;
    };
    let Some(packet) = encode(&PlayerInfoUpdate {
        actions: 1 << player_info_action::UPDATE_HAT,
        entries: vec![entry],
    }) else {
        return;
    };
    for player in players.values_mut() {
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

/// Vanilla's `LastSeenMessagesValidator.applyUpdate` for a client that was never sent a
/// signed message (Plank relays chat unsigned): the offset must be 0, nothing may be
/// acknowledged, and the checksum must be 0 ("unchecked") or 1 (the empty list's checksum).
pub(super) fn last_seen_is_valid(update: play::LastSeenUpdate) -> bool {
    update.offset.0 == 0
        && update.acknowledged.0.iter().all(|byte| *byte == 0)
        && matches!(update.checksum, 0 | 1)
}

/// `ServerGamePacketListenerImpl.handleChat` for offline mode, with Paper's additions (D15):
/// validate, then relay the message unsigned as `player_chat` to every player with full chat
/// visibility, the sender included. `now_ms` is the server's clock (the body's timestamp).
pub(crate) fn handle_chat(
    players: &mut FxHashMap<ConnectionId, Player>,
    sender: ConnectionId,
    packet: &play::Chat,
    now_ms: i64,
) {
    let Some(player) = players.get_mut(&sender) else {
        return;
    };
    let message = packet.message.0.as_str();
    if !last_seen_is_valid(packet.last_seen) {
        error!(
            "Failed to validate message acknowledgements from {}",
            player.name()
        );
        player.kick(TextComponent::translatable(
            "multiplayer.disconnect.chat_validation_failed",
            vec![],
        ));
        return;
    }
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
    // Paper's `broadcastChatMessage`: empty messages and "commands only" senders.
    if message.is_empty() {
        warn!("{} tried to send an empty message", player.name());
        return;
    }
    if player.chat().visibility() == ChatVisibility::System {
        player.send(&SystemChat {
            content: red("chat.cannotSend"),
            overlay: false,
        });
        return;
    }

    let name = player.name().to_owned();
    let uuid = player.uuid();
    info!("[Not Secure] <{name}> {message}");
    let mut chat = PlayerChat {
        global_index: VarInt(0),
        sender: uuid,
        index: VarInt(0),
        signature: None,
        body: SignedMessageBody {
            content: message.to_owned(),
            timestamp: now_ms,
            salt: 0,
            last_seen: Vec::new(),
        },
        unsigned_content: None,
        filter_mask: FilterMask::PassThrough,
        // Paper binds the chat type to `CraftPlayer.displayName()`: the plain name.
        chat_type: ChatTypeBound {
            chat_type: CHAT_TYPE_CHAT,
            name: TextComponent::text(name),
            target_name: None,
        },
    };
    for receiver in players.values_mut() {
        if !receiver.chat().accepts_chat_messages() {
            continue;
        }
        chat.global_index = VarInt(receiver.chat_mut().take_index());
        receiver.send(&chat);
    }
}

/// `chat_ack` and `chat_session_update` are decoded and ignored until signed chat (M5): no
/// signed message is ever relayed, and the session is not validated.
pub(crate) fn ignore(player: &Player, packet: &play::Serverbound) {
    debug!(
        "{}: ignoring {packet:?} (signed chat is not supported)",
        player.name()
    );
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
                Vec3::new(0.5, 64.0, 0.5)
            ),
            "Steve[/127.0.0.1:54321] logged in with entity id 123 at \
             ([minecraft:overworld]0.5, 64.0, 0.5)"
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
    fn last_seen_validation() {
        let mut update = play::LastSeenUpdate::default();
        assert!(last_seen_is_valid(update));
        update.checksum = 1;
        assert!(last_seen_is_valid(update));
        update.checksum = 2;
        assert!(!last_seen_is_valid(update));
        update.checksum = 0;
        update.offset = VarInt(1);
        assert!(!last_seen_is_valid(update));
        update.offset = VarInt(0);
        update.acknowledged.set(21);
        assert!(!last_seen_is_valid(update));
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
