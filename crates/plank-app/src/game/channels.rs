//! Plugin message channels (ADR 0022): play-state `custom_payload` packets routed by channel.
//!
//! * The registry holds the [`ChannelHandler`] of each incoming channel, taken from the
//!   [`PluginHost`](plank_ports::PluginHost) at startup. A payload on a registered channel goes
//!   to its handler, and the handler's answers are sent to their players; a payload on any other
//!   channel is dropped, as before.
//! * `minecraft:register` and `minecraft:unregister` are tracked per player as Paper tracks
//!   them: the payload is channel names separated by NUL bytes (empty names skipped); each name
//!   is validated and corrected like Paper's `StandardMessenger.validateAndCorrectChannel`
//!   (`BungeeCord` and `bungeecord:main` swap, a name needs a `:` and must be lowercase); a
//!   player may hold at most [`CHANNEL_LIMIT`] channels (Paper checks the size before every
//!   add). An invalid name or the limit kicks with Paper's `Invalid custom payload payload!`.
//! * A joining player is told the registered channels with one `minecraft:register` right
//!   after the login packet (Paper's `CraftPlayer.sendSupportedChannels`), only when there are any:
//!   without a plugin host nothing changes on the wire.
//! * [`ServerState::send_plugin_message`] sends a payload to an online player.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use bytes::Bytes;
use plank_game::hooks::{Observed, PlayerRef};
use plank_ports::{ChannelHandler, ChannelMessage, ConnectionId, PluginHost};
use plank_protocol::encode_packet;
use plank_protocol::packets::play::{CustomPayload, ServerboundCustomPayload};
use plank_protocol::types::RawBytes;
use plank_types::log_text;
use plank_types::{Identifier, TextComponent};
use rustc_hash::FxHashMap;
use tracing::{debug, warn};
use uuid::Uuid;

use super::ServerState;

/// The channel a client registers its incoming channels on.
pub(crate) const REGISTER: &str = "minecraft:register";
/// The channel a client unregisters channels on.
pub(crate) const UNREGISTER: &str = "minecraft:unregister";
/// Paper's default `paper.pluginMessageChannelLimit`.
pub(crate) const CHANNEL_LIMIT: usize = 128;
/// Paper's kick reason for a payload it cannot handle.
const INVALID_PAYLOAD: &str = "Invalid custom payload payload!";
/// Paper's maximum channel name length in UTF-16 units (`Messenger.MAX_CHANNEL_SIZE`,
/// `Short.MAX_VALUE` by default). Names on the wire are tighter still: the whole
/// `custom_payload` data is at most 32767 bytes.
const MAX_CHANNEL_NAME: usize = 32767;

/// The registered handlers and every player's registered channels.
#[derive(Default)]
pub(crate) struct Channels {
    handlers: BTreeMap<String, Arc<dyn ChannelHandler>>,
    players: FxHashMap<ConnectionId, BTreeSet<String>>,
}

impl std::fmt::Debug for Channels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Channels")
            .field("handlers", &self.handlers.keys().collect::<Vec<_>>())
            .field("players", &self.players)
            .finish()
    }
}

impl Channels {
    /// The channels of `host`; an invalid or reserved name is skipped with a warning.
    pub(crate) fn from_host(host: &dyn PluginHost) -> Self {
        let mut channels = Self::default();
        for (channel, handler) in host.channels() {
            channels.register(&channel, handler);
        }
        channels
    }

    /// Registers `handler` for `channel`; `false` (and a warning) for an invalid or reserved
    /// name.
    pub(crate) fn register(&mut self, channel: &str, handler: Arc<dyn ChannelHandler>) -> bool {
        match correct_channel(channel) {
            Some(name) if name != REGISTER && name != UNREGISTER => {
                self.handlers.insert(name, handler);
                true
            }
            _ => {
                warn!("Ignoring the invalid or reserved plugin channel {channel:?}");
                false
            }
        }
    }

    /// The `minecraft:register` payload announcing the registered channels to a joining
    /// player, `None` without any.
    pub(crate) fn announcement(&self) -> Option<Bytes> {
        if self.handlers.is_empty() {
            return None;
        }
        let mut data = Vec::new();
        for channel in self.handlers.keys() {
            data.extend_from_slice(channel.as_bytes());
            data.push(0);
        }
        payload_packet(REGISTER, data)
    }

    /// The channels `connection` registered, in order.
    #[cfg(test)]
    pub(crate) fn of_player(&self, connection: ConnectionId) -> Vec<String> {
        self.players
            .get(&connection)
            .map_or_else(Vec::new, |set| set.iter().cloned().collect())
    }

    /// Forgets a player who left.
    pub(crate) fn player_left(&mut self, connection: ConnectionId) {
        self.players.remove(&connection);
    }
}

/// What a `minecraft:register` or `minecraft:unregister` payload did.
#[derive(Debug, Default, PartialEq, Eq)]
struct Registration {
    /// The channels newly added or removed, in payload order.
    changed: Vec<String>,
    /// The payload was refused (the player is kicked).
    invalid: bool,
}

/// Applies a register (`register`) or unregister payload to `channels`, as Paper's
/// `readChannelIdentifier` does (the names before a refused one stay applied).
fn apply_registration(
    channels: &mut BTreeSet<String>,
    data: &[u8],
    register: bool,
) -> Registration {
    let mut out = Registration::default();
    for raw in data.split(|b| *b == 0) {
        if raw.is_empty() {
            continue;
        }
        // Paper reads the name as US-ASCII; a byte outside it never names a valid channel.
        let Ok(name) = std::str::from_utf8(raw) else {
            out.invalid = true;
            return out;
        };
        if register && channels.len() >= CHANNEL_LIMIT {
            out.invalid = true;
            return out;
        }
        let Some(name) = correct_channel(name) else {
            out.invalid = true;
            return out;
        };
        let changed = if register {
            channels.insert(name.clone())
        } else {
            channels.remove(&name)
        };
        if changed {
            out.changed.push(name);
        }
    }
    out
}

/// Paper's `validateAndCorrectChannel`: `BungeeCord` and `bungeecord:main` swap; otherwise a
/// name needs a `:` and must be lowercase. `None` when invalid.
fn correct_channel(channel: &str) -> Option<String> {
    match channel {
        "BungeeCord" => Some("bungeecord:main".to_owned()),
        "bungeecord:main" => Some("BungeeCord".to_owned()),
        _ if channel.encode_utf16().count() > MAX_CHANNEL_NAME => None,
        _ if !channel.contains(':') || channel.to_lowercase() != channel => None,
        _ => Some(channel.to_owned()),
    }
}

/// An encoded clientbound `custom_payload`, `None` when the channel is not an identifier.
fn payload_packet(channel: &str, data: Vec<u8>) -> Option<Bytes> {
    let channel = Identifier::parse(channel).ok()?;
    encode_packet(&CustomPayload {
        channel,
        data: RawBytes(data),
    })
    .ok()
    .map(Bytes::from)
}

impl ServerState {
    /// A play-state `custom_payload` from `connection` (see the module documentation).
    pub(crate) fn custom_payload(
        &mut self,
        connection: ConnectionId,
        packet: ServerboundCustomPayload,
    ) {
        let Some(player) = self.players.get(&connection) else {
            return;
        };
        let who = PlayerRef {
            entity_id: player.entity_id(),
            uuid: player.uuid().as_u128(),
        };
        let channel = packet.channel.as_str();
        let register = channel == REGISTER;
        if register || channel == UNREGISTER {
            let set = self.channels.players.entry(connection).or_default();
            let registration = apply_registration(set, &packet.data.0, register);
            let scope = self.hook_scope();
            let hooks = Arc::clone(&self.block_changes.context.hooks);
            for channel in registration.changed {
                hooks.tell(scope, || {
                    if register {
                        Observed::ChannelRegistered {
                            player: who,
                            channel,
                        }
                    } else {
                        Observed::ChannelUnregistered {
                            player: who,
                            channel,
                        }
                    }
                });
            }
            if registration.invalid
                && let Some(player) = self.players.get_mut(&connection)
            {
                debug!(
                    "{}: refused a plugin channel registration",
                    log_text(player.name())
                );
                player.kick(TextComponent::text(INVALID_PAYLOAD));
            }
            return;
        }
        let Some(handler) = self.channels.handlers.get(channel).cloned() else {
            return;
        };
        let message = ChannelMessage {
            player: who.uuid,
            channel: channel.to_owned(),
            data: Bytes::from(packet.data.0),
        };
        for reply in handler.on_message(&message) {
            self.send_plugin_message(Uuid::from_u128(reply.player), &reply.channel, &reply.data);
        }
    }

    /// Sends `data` on `channel` to the online player `uuid`, in any level. `false` when the
    /// player is not online or the channel is not an identifier.
    pub(crate) fn send_plugin_message(&mut self, uuid: Uuid, channel: &str, data: &[u8]) -> bool {
        let Some(packet) = payload_packet(channel, data.to_vec()) else {
            return false;
        };
        let target = self
            .players
            .values_mut()
            .chain(self.levels.away.values_mut())
            .find(|player| player.uuid() == uuid);
        match target {
            Some(player) => {
                player.send_bytes(&packet);
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn register_payloads_are_nul_separated() {
        let mut channels = BTreeSet::new();
        let out = apply_registration(&mut channels, b"a:b\0\0c:d\0", true);
        assert_eq!(out.changed, ["a:b", "c:d"]);
        assert!(!out.invalid);
        // Registering again changes nothing; unregistering removes.
        let out = apply_registration(&mut channels, b"a:b", true);
        assert!(out.changed.is_empty());
        let out = apply_registration(&mut channels, b"a:b\0x:y", false);
        assert_eq!(out.changed, ["a:b"]);
        assert_eq!(channels, set(&["c:d"]));
    }

    #[test]
    fn names_are_corrected_and_validated_like_paper() {
        assert_eq!(
            correct_channel("BungeeCord").as_deref(),
            Some("bungeecord:main")
        );
        assert_eq!(
            correct_channel("bungeecord:main").as_deref(),
            Some("BungeeCord")
        );
        assert_eq!(correct_channel("nocolon"), None);
        assert_eq!(correct_channel("Upper:case"), None);
        let mut channels = BTreeSet::new();
        // The names before the refused one stay.
        let out = apply_registration(&mut channels, b"ok:one\0Bad:two\0ok:three", true);
        assert!(out.invalid);
        assert_eq!(out.changed, ["ok:one"]);
        assert_eq!(channels, set(&["ok:one"]));
    }

    #[test]
    fn at_most_128_channels() {
        let mut channels = BTreeSet::new();
        let names: Vec<String> = (0..CHANNEL_LIMIT).map(|i| format!("p:c{i}")).collect();
        let out = apply_registration(&mut channels, names.join("\0").as_bytes(), true);
        assert!(!out.invalid);
        assert_eq!(channels.len(), CHANNEL_LIMIT);
        // Paper checks the size before every add, even for a name already registered.
        assert!(apply_registration(&mut channels, b"p:c0", true).invalid);
        assert!(!apply_registration(&mut channels, b"p:c0", false).invalid);
    }

    /// Paper's channel validation refuses names over its maximum channel size
    /// (`Short.MAX_VALUE` UTF-16 units by default); payloads on the wire are already
    /// bounded tighter by the 32767-byte payload limit.
    #[test]
    fn names_over_papers_maximum_channel_size_are_refused() {
        let at_max = format!("a:{}", "b".repeat(32767 - 2));
        assert_eq!(correct_channel(&at_max), Some(at_max.clone()));
        let over = format!("a:{}", "b".repeat(32767 - 1));
        assert_eq!(correct_channel(&over), None);
        // A long name inside a register payload is refused the same way, keeping the
        // names before it.
        let mut channels = BTreeSet::new();
        let payload = format!("ok:one\0{over}");
        let out = apply_registration(&mut channels, payload.as_bytes(), true);
        assert!(out.invalid);
        assert_eq!(channels, set(&["ok:one"]));
    }

    #[test]
    fn announcement_lists_the_registered_channels() {
        struct Echo;
        impl ChannelHandler for Echo {
            fn on_message(&self, message: &ChannelMessage) -> Vec<ChannelMessage> {
                vec![message.clone()]
            }
        }
        assert_eq!(Channels::default().announcement(), None);
        let mut channels = Channels::default();
        assert!(channels.register("test:echo", Arc::new(Echo)));
        assert!(channels.register("a:first", Arc::new(Echo)));
        assert!(!channels.register(REGISTER, Arc::new(Echo)));
        assert!(!channels.register("bad", Arc::new(Echo)));
        let packet = channels.announcement().unwrap();
        let decoded =
            plank_protocol::decode_exact::<CustomPayload>(&packet[1..]).expect("a custom payload");
        assert_eq!(decoded.channel.as_str(), REGISTER);
        assert_eq!(decoded.data.0, b"a:first\0test:echo\0");
    }
}
