//! A scripted headless client.
//!
//! * [`TestClient`]: one-shot joins (join, receive N chunks, done) and status pings.
//! * [`Session`]: an online player that stays connected, can move and quits cleanly, for the
//!   M3 persistence and differential tests (quit saves, rejoins, captures at a stored
//!   position).
//!
//! Both answer the server through the same `Responder`, so they behave identically
//! towards Paper and Plank: keep-alives, teleport confirmations, chunk batch acknowledgements
//! and `player_loaded`. Only what must be answered is decoded, so traces captured from Paper
//! stay independent of Plank's clientbound codecs.
//!
//! Command helpers (M6): [`Session::send_command`], [`Session::send_signed_command`],
//! [`Session::suggest`] and [`Session::run_command`] drive the server; [`JoinTrace`] reads back
//! what arrived ([`JoinTrace::system_chats_since`], [`JoinTrace::commands_trees`],
//! [`JoinTrace::entity_events`], [`JoinTrace::permission_level`], [`JoinTrace::ticking_states`],
//! [`JoinTrace::ticking_steps`], [`JoinTrace::suggestions`], [`JoinTrace::disconnect`]).
//! System chat stays raw network NBT ([`SystemMessage`]); the tree and suggestions are decoded
//! with `plank-protocol`'s neutral structs, which keep every byte (they re-encode losslessly).
//! A refused login is a [`Kicked`] error in the login state, with the JSON reason.
//!
//! Operators and debug subscriptions (M9): [`operators_json`] writes the `ops.json` a server
//! reads at start, [`Session::join_op`] joins as one of those operators and waits for the
//! granted permission level, [`Session::request_debug_subscriptions`] sends
//! `debug_subscription_request` and [`JoinTrace::neighbor_updates_since`] reads back the
//! positions of the `minecraft:neighbor_updates` debug events.
//!
//! [`LoginOptions`] selects the login shape: online-mode encryption (RSA key exchange plus
//! CFB8 on every read and write), a Velocity `velocity:player_info` answer, and/or a
//! `BungeeCord` forwarding suffix in the handshake host. The offline constructors keep their old
//! behaviour. [`TestClient::bad_challenge_login`] deliberately sends a wrong challenge and
//! never installs the cipher, so the server's plaintext kick stays readable.
//!
//! [`TestClient::join_with_login_observed`] reports the signed server hash before `key` (for an
//! opt-in strict fake registry), and [`ChatSigner`] builds `chat_session_update` plus signed
//! `chat` packets from the testkit-owned player-key fixture.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plank_protocol::crypto::{Cfb8, random_bytes, server_hash, sign_sha256};
use plank_protocol::frame::{FrameDecoder, FrameEncoder, split_packet_id};
use plank_protocol::ids_26_3 as ids;
use plank_protocol::packets::configuration::{
    ClientInformation, ClientInformationPacket, FinishConfigurationAck, KeepAliveResponse,
    ResourcePackPush, ResourcePackResponse, SelectKnownPacksRequest, SelectKnownPacksResponse,
};
use plank_protocol::packets::handshake::{Intent, Intention};
use plank_protocol::packets::login::{
    self, CustomQuery, CustomQueryAnswer, EncryptionRequest, Hello, Key, LoginAcknowledged, v26_4,
};
use plank_protocol::packets::play::{
    self, AcceptTeleportation, ArgumentSignatures, Chat, ChatCommand, ChatCommandSigned,
    ChatSessionUpdate, ChunkBatchReceived, ClientCommand, ClientCommandAction, CommandSuggestion,
    CommandSuggestions, Commands, DebugEvent, DebugSubscriptionRequest, EntityEvent,
    LastSeenUpdate, MessageSignature, PlayerLoaded, ProfilePublicKeyData, RemoteChatSessionData,
    TickingState, TickingStep,
};
use plank_protocol::packets::status::{PingRequest, StatusRequest};
use plank_protocol::session_crypto::{
    PublicPeerInfo, SessionCommonInfo, SessionKeyPair, SessionKeys, Side,
};
use plank_protocol::types::{BoundedByteArray, BoundedRawBytes, BoundedString, ByteArray, VarInt};
use plank_protocol::version::VersionAdapter;
use plank_protocol::{Decode, Encode, Packet, State, decode_exact, encode_packet, version_ids};
use rsa::pkcs8::DecodePublicKey;
use rsa::rand_core::OsRng;
use rsa::{Pkcs1v15Encrypt, RsaPublicKey};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use uuid::Uuid;

/// Reader ids of the packets only 26.4 has start here: the packet's 26.4 number plus this.
const ONLY_26_4: i32 = 1 << 16;

/// Reader ids of numbers the session's tables do not list: that number plus this.
const UNLISTED: i32 = 1 << 17;

/// The [`Captured::id`] of `add_entity_motion`, which only 26.4 has.
pub const ADD_ENTITY_MOTION: i32 = ONLY_26_4 + 2;

/// The [`Captured::id`] of the clientbound packet a `version` session receives as `wire`.
///
/// The trace readers and the tests match on one table, `plank_protocol::ids_26_3`, so a packet
/// 26.3 has is numbered as there, found by its name. A packet only 26.4 has is numbered apart,
/// so that it matches no 26.3 constant and keeps its name.
fn reader_id(version: plank_data::GameVersion, state: State, wire: i32) -> i32 {
    if version == plank_data::GameVersion::V26_3 {
        return wire;
    }
    let state = plank_protocol::version::state_name(state);
    let Some(name) = version_ids::table(version.family(), state, "clientbound")
        .and_then(|table| table.name_of(wire))
    else {
        return UNLISTED.saturating_add(wire);
    };
    version_ids::table("26.3", state, "clientbound")
        .and_then(|table| table.id_of(name))
        .unwrap_or_else(|| ONLY_26_4.saturating_add(wire))
}

/// The name of the clientbound packet with the reader id `id` (see [`reader_id`]).
fn reader_name(state: State, id: i32) -> Option<&'static str> {
    let (version, id) = match id {
        UNLISTED.. => return None,
        ONLY_26_4.. => ("26.4", id - ONLY_26_4),
        _ => ("26.3", id),
    };
    version_ids::table(
        version,
        plank_protocol::version::state_name(state),
        "clientbound",
    )
    .and_then(|table| table.name_of(id))
}

/// A packet received from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    /// Connection state when it was received.
    pub state: State,
    /// The packet's number in the 26.3 tables (`plank_protocol::ids_26_3`), whatever version
    /// the session speaks. A packet only 26.4 has is numbered outside them.
    pub id: i32,
    /// Packet body (after the id).
    pub body: Vec<u8>,
    /// The version of the session that received it.
    pub version: plank_data::GameVersion,
}

impl Captured {
    /// The vanilla packet name, for readable diffs.
    pub fn name(&self) -> &'static str {
        reader_name(self.state, self.id).unwrap_or("unknown")
    }

    /// [`Captured::name`]: the name is the same whatever version the caller has at hand.
    pub fn name_for(&self, _version: plank_data::GameVersion) -> &'static str {
        self.name()
    }

    /// Decodes a packet whose layout the session's version decides (`login`, `respawn` and
    /// `explode`): 26.4 sessions keep the 26.4 wire form, 26.3 sessions the in-process one.
    pub fn decode_spawn_form<T: Decode>(&self) -> Result<T, plank_protocol::DecodeError> {
        let version = (self.version == plank_data::GameVersion::V26_4).then_some(self.version);
        plank_protocol::types::with_stack_decode_version(version, || decode_exact(&self.body))
    }
}

/// How the client answers the server's known-packs request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownPacks {
    /// Echo the offer, like a vanilla client of the same version.
    Echo,
    /// Claim to know no pack, like some modded or third-party clients; the server must then
    /// send every registry entry with its data.
    None,
}

/// How a test client answers the server's Velocity `velocity:player_info` query.
///
/// The forwarding body (the bytes after the HMAC) is built by the proxy caller, not by the
/// client: proxy tests own the wire format and can send malformed/unknown-version bodies
/// through [`VelocityAnswer::Payload`]. The client only owns the transaction id and the
/// `custom_query_answer` envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VelocityAnswer {
    /// The exact answer payload (`HMAC-SHA256 || forwarding body`) to send.
    Payload(Vec<u8>),
    /// Answer with a null payload, like a client that does not understand the channel.
    NoPayload,
    /// Send the payload with `transaction_id + 1`, so the server's transaction validation
    /// (owned by `plank-net`) can reject it. `None` sends both the wrong id and no payload.
    WrongTransaction {
        /// Payload to send, if any.
        payload: Option<Vec<u8>>,
    },
    /// Do not answer at all; the server's login deadline decides.
    Silent,
}

/// Login knobs for [`TestClient`] and [`Session`].
///
/// The existing offline constructors ([`TestClient::join`], [`Session::join`], ...) use
/// [`LoginOptions::for_addr`] and are unchanged. Encrypted, Velocity and `BungeeCord` logins use
/// the `*_with_login` variants.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoginOptions {
    /// Handshake host string. In `BungeeCord` mode this is the part before the first NUL.
    pub host: String,
    /// The protocol version the client speaks.
    pub version: plank_data::GameVersion,
    /// The protocol number announced in the handshake when it is not the version's own: the
    /// 26.4 mode also serves a 26.4 client (778) next to the 26.4.1 one (779).
    pub protocol: Option<i32>,
    /// Answer an encryption request and put CFB8 on every later read and write. When false,
    /// an encryption request is an error (offline servers never send one).
    pub encryption: bool,
    /// Fixed X25519 secret for a 26.4 key exchange, for deterministic captures. `None` uses
    /// the OS random source.
    pub client_key: Option<[u8; 32]>,
    /// How to answer a Velocity `velocity:player_info` query, if the server asks.
    pub velocity: Option<VelocityAnswer>,
    /// `BungeeCord` forwarding suffix. When set, the handshake host becomes
    /// `"{host}\0{bungee}"`; the suffix carries the forwarded address, UUID and properties
    /// (including malformed variants) exactly as the caller wrote them.
    pub bungee: Option<String>,
    /// Raw bytes written before the Minecraft handshake, for a server with
    /// `proxies.proxy-protocol` on. Build one with [`proxy_v1_header`] or [`proxy_v2_header`];
    /// malformed headers can be passed as is.
    pub proxy_header: Option<Vec<u8>>,
    /// The resource pack action ordinal answered to a server pack push in configuration
    /// (`ServerboundResourcePackPacket.Action`); `None` answers `SUCCESSFULLY_LOADED`.
    pub resource_pack_action: Option<i32>,
}

impl LoginOptions {
    /// Offline options for a direct connection to `addr` (its IP as the handshake host).
    pub fn for_addr(addr: SocketAddr) -> Self {
        Self::offline(addr.ip().to_string())
    }

    /// Offline options with an explicit handshake host.
    pub fn offline(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            ..Self::default()
        }
    }

    /// Offline options for `addr` speaking `version`.
    pub fn for_version(addr: SocketAddr, version: plank_data::GameVersion) -> Self {
        Self {
            version,
            ..Self::offline(addr.ip().to_string())
        }
    }

    /// The same options, speaking `version`.
    #[must_use]
    pub fn with_version(mut self, version: plank_data::GameVersion) -> Self {
        self.version = version;
        self
    }

    /// The same options, announcing `protocol` in the handshake (and deriving its keys with it)
    /// instead of the version's own.
    #[must_use]
    pub fn with_protocol(mut self, protocol: i32) -> Self {
        self.protocol = Some(protocol);
        self
    }

    /// The same options, with a fixed X25519 secret for a deterministic capture.
    #[must_use]
    pub fn with_client_key(mut self, secret: [u8; 32]) -> Self {
        self.client_key = Some(secret);
        self
    }

    /// Online-mode options with an explicit handshake host.
    pub fn encrypted(host: impl Into<String>) -> Self {
        Self {
            encryption: true,
            ..Self::offline(host)
        }
    }

    /// The host string written to the handshake, including the `BungeeCord` suffix.
    pub fn handshake_host(&self) -> String {
        self.bungee.as_ref().map_or_else(
            || self.host.clone(),
            |suffix| format!("{}\0{suffix}", self.host),
        )
    }
}

/// A PROXY protocol v1 header for a forwarded TCP connection from `source` to `destination`
/// (both must be the same address family), for [`LoginOptions::proxy_header`].
pub fn proxy_v1_header(source: SocketAddr, destination: SocketAddr) -> Result<Vec<u8>> {
    let command = match (source.ip(), destination.ip()) {
        (std::net::IpAddr::V4(_), std::net::IpAddr::V4(_)) => "TCP4",
        (std::net::IpAddr::V6(_), std::net::IpAddr::V6(_)) => "TCP6",
        _ => bail!("a PROXY v1 header needs two addresses of the same family"),
    };
    Ok(format!(
        "PROXY {command} {} {} {} {}\r\n",
        source.ip(),
        destination.ip(),
        source.port(),
        destination.port()
    )
    .into_bytes())
}

/// A PROXY protocol v2 header with the `PROXY` command and a TCP IPv4/IPv6 address block,
/// followed by `tlvs` (already encoded), for [`LoginOptions::proxy_header`].
pub fn proxy_v2_header(
    source: SocketAddr,
    destination: SocketAddr,
    tlvs: &[u8],
) -> Result<Vec<u8>> {
    let (family, addresses) = match (source.ip(), destination.ip()) {
        (std::net::IpAddr::V4(source), std::net::IpAddr::V4(destination)) => {
            let mut bytes = source.octets().to_vec();
            bytes.extend_from_slice(&destination.octets());
            (0x11, bytes)
        }
        (std::net::IpAddr::V6(source), std::net::IpAddr::V6(destination)) => {
            let mut bytes = source.octets().to_vec();
            bytes.extend_from_slice(&destination.octets());
            (0x21, bytes)
        }
        _ => bail!("a PROXY v2 header needs two addresses of the same family"),
    };
    let length = u16::try_from(addresses.len() + 4 + tlvs.len())
        .context("the PROXY v2 address block is too long")?;
    let mut header = Vec::with_capacity(16 + usize::from(length));
    header.extend_from_slice(b"\r\n\r\n\0\r\nQUIT\n");
    header.push(0x21);
    header.push(family);
    header.extend_from_slice(&length.to_be_bytes());
    header.extend_from_slice(&addresses);
    header.extend_from_slice(&source.port().to_be_bytes());
    header.extend_from_slice(&destination.port().to_be_bytes());
    header.extend_from_slice(tlvs);
    Ok(header)
}

/// A PROXY protocol v2 `LOCAL` header (a health check from the proxy itself).
pub fn proxy_v2_local_header() -> Vec<u8> {
    let mut header = b"\r\n\r\n\0\r\nQUIT\n".to_vec();
    header.extend_from_slice(&[0x20, 0x00, 0x00, 0x00]);
    header
}

/// Result of a server list ping.
#[derive(Debug, Clone)]
pub struct StatusResult {
    /// The parsed status JSON.
    pub json: serde_json::Value,
    /// Whether the pong echoed the ping payload.
    pub pong_matches: bool,
}

/// What [`TestClient::join`] observed.
#[derive(Debug, Clone, Default)]
pub struct JoinTrace {
    /// Every packet received, in order.
    pub packets: Vec<Captured>,
    /// The protocol version the client spoke.
    pub version: plank_data::GameVersion,
    /// The final profile UUID from `login_finished`.
    pub uuid: Option<Uuid>,
    /// Number of chunks received.
    pub chunks: usize,
}

impl JoinTrace {
    /// Packets received in one state.
    pub fn in_state(&self, state: State) -> impl Iterator<Item = &Captured> {
        self.packets.iter().filter(move |p| p.state == state)
    }

    /// The first packet with the given state and id.
    pub fn first(&self, state: State, id: i32) -> Option<&Captured> {
        self.packets.iter().find(|p| p.state == state && p.id == id)
    }

    /// Play packets with the given id received at or after index `from` of
    /// [`JoinTrace::packets`] (use `packets.len()` before an action as the mark).
    pub fn play_since(&self, from: usize, id: i32) -> impl Iterator<Item = &Captured> {
        self.packets
            .iter()
            .skip(from)
            .filter(move |p| p.state == State::Play && p.id == id)
    }

    /// The first packet of `state` with the given vanilla name, in the version this trace was
    /// captured with.
    pub fn first_named(&self, state: State, name: &str) -> Option<&Captured> {
        self.packets
            .iter()
            .find(|p| p.state == state && p.name_for(self.version) == name)
    }

    /// Play packets with the given vanilla name at or after index `from`, in the
    /// version this trace was captured with.
    pub fn play_since_name(
        &self,
        from: usize,
        name: &'static str,
    ) -> impl Iterator<Item = &Captured> {
        let version = self.version;
        self.packets
            .iter()
            .skip(from)
            .filter(move |p| p.state == State::Play && p.name_for(version) == name)
    }

    /// The player's own entity id, from the play `login` packet (its first field).
    pub fn own_entity_id(&self) -> Option<i32> {
        let login = self.play_since_name(0, "minecraft:login").next()?;
        Some(i32::from_be_bytes(login.body.get(0..4)?.try_into().ok()?))
    }

    /// Every `system_chat` received at or after index `from`, in order.
    pub fn system_chats_since(&self, from: usize) -> Result<Vec<SystemMessage>> {
        self.play_since_name(from, "minecraft:system_chat")
            .map(|p| SystemMessage::from_body(&p.body))
            .collect()
    }

    /// Every `system_chat` received in play.
    pub fn system_chats(&self) -> Result<Vec<SystemMessage>> {
        self.system_chats_since(0)
    }

    /// Every `commands` tree received, in order (one per join, op change, respawn...).
    pub fn commands_trees(&self) -> Result<Vec<Commands>> {
        self.decode_all_name("minecraft:commands")
    }

    /// The last `commands` tree received, if any.
    pub fn last_commands(&self) -> Result<Option<Commands>> {
        Ok(self.commands_trees()?.pop())
    }

    /// Every `entity_event` received (any entity), in order.
    pub fn entity_events(&self) -> Result<Vec<EntityEvent>> {
        self.decode_all_name("minecraft:entity_event")
    }

    /// The permission level (0-4) of the last permission entity event (24-28) about the
    /// player's own entity.
    pub fn permission_level(&self) -> Result<Option<u8>> {
        let Some(own) = self.own_entity_id() else {
            return Ok(None);
        };
        Ok(self
            .entity_events()?
            .iter()
            .rev()
            .filter(|e| e.entity_id == own)
            .find_map(|e| {
                let level = e
                    .event
                    .checked_sub(play::command::entity_event::PERMISSION_LEVEL_ALL)?;
                u8::try_from(level).ok().filter(|l| *l <= 4)
            }))
    }

    /// Every `ticking_state` received, in order.
    pub fn ticking_states(&self) -> Result<Vec<TickingState>> {
        self.decode_all_name("minecraft:ticking_state")
    }

    /// Every `ticking_step` received, in order.
    pub fn ticking_steps(&self) -> Result<Vec<TickingStep>> {
        self.decode_all_name("minecraft:ticking_step")
    }

    /// The positions of the `minecraft:neighbor_updates` `debug/event`s received at or after
    /// index `from`, in order (events of other subscriptions are skipped).
    pub fn neighbor_updates_since(&self, from: usize) -> Result<Vec<plank_types::BlockPos>> {
        self.play_since_name(from, "minecraft:debug/event")
            .map(|p| decode_exact::<DebugEvent>(&p.body).context("decoding debug/event"))
            .filter_map(|event| event.map(|e| e.neighbor_update_pos()).transpose())
            .collect()
    }

    /// Every `command_suggestions` answer received, in order.
    pub fn suggestions(&self) -> Result<Vec<CommandSuggestions>> {
        self.decode_all_name("minecraft:command_suggestions")
    }

    /// The answer to suggestion request `id`, if it arrived.
    pub fn suggestions_for(&self, id: i32) -> Result<Option<CommandSuggestions>> {
        Ok(self.suggestions()?.into_iter().find(|s| s.id.0 == id))
    }

    /// The play `disconnect` received, if any (a kick).
    pub fn disconnect(&self) -> Option<Kicked> {
        self.play_since_name(0, "minecraft:disconnect")
            .next()
            .map(|p| Kicked::from_body(State::Play, &p.body))
    }

    fn decode_all_name<T: Decode>(&self, name: &'static str) -> Result<Vec<T>> {
        self.play_since_name(0, name)
            .map(|p| decode_exact(&p.body).with_context(|| format!("decoding {name}")))
            .collect()
    }
}

/// A `system_chat` as received: the component stays raw network NBT, so assertions do not
/// depend on Plank's text codec.
#[derive(Debug, Clone, PartialEq)]
pub struct SystemMessage {
    /// The content component.
    pub component: plank_nbt::Tag,
    /// Shown above the hotbar instead of in chat.
    pub overlay: bool,
    /// The packet body exactly as received.
    pub body: Vec<u8>,
}

impl SystemMessage {
    /// Reads a `system_chat` body (network NBT component, then the overlay flag).
    pub fn from_body(body: &[u8]) -> Result<Self> {
        let (component, used) =
            plank_nbt::from_network_bytes(body).context("system_chat component")?;
        let component = component.context("system_chat without a component")?;
        let overlay = match &body[used..] {
            [0] => false,
            [1] => true,
            rest => bail!(
                "system_chat: {} unexpected bytes after the component",
                rest.len()
            ),
        };
        Ok(Self {
            component,
            overlay,
            body: body.to_vec(),
        })
    }

    /// The plain text of the component (see [`plain_text`]: keys are not translated).
    pub fn plain(&self) -> String {
        plain_text(&self.component)
    }

    /// The `translate` key of the root component, if it is a translatable.
    pub fn translate_key(&self) -> Option<&str> {
        match &self.component {
            plank_nbt::Tag::Compound(c) => match c.get("translate") {
                Some(plank_nbt::Tag::String(key)) => Some(key),
                _ => None,
            },
            _ => None,
        }
    }
}

/// One observation from an encrypted login, delivered **before** the client sends `key`.
///
/// This is the hook W1-D uses to register the server hash with the fake session server before
/// the server can call `hasJoined`, and to observe the handshake/encryption exchange. It fires
/// only after a real encryption request, so a successful callback proves the exchange was
/// reached; [`TestClient::bad_challenge_login`] does not call it, because its F1 early-kick
/// error is the structural guard on that path.
#[derive(Clone, PartialEq, Eq)]
pub struct LoginObservation {
    /// The signed server hash the server will send to the session server.
    pub server_hash: String,
    /// The `server_id` from the encryption request (empty for a vanilla Plank server).
    pub server_id: String,
    /// Length of the server's X.509 public key, proving an encryption request arrived.
    pub public_key_len: usize,
    /// The handshake host this login sent, including a `BungeeCord` suffix when configured.
    ///
    /// The full value stays available to the callback; [`Debug`] redacts the suffix.
    pub handshake_host: String,
}

impl std::fmt::Debug for LoginObservation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoginObservation")
            .field("server_hash", &self.server_hash)
            .field("server_id", &self.server_id)
            .field("public_key_len", &self.public_key_len)
            .field("handshake_host", &RedactedHost(&self.handshake_host))
            .finish()
    }
}

/// Prints only the host part of a handshake host; a Bungee suffix (IP, UUID, properties) is never
/// shown by `Debug`.
struct RedactedHost<'a>(&'a str);

impl std::fmt::Debug for RedactedHost<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0.split_once('\0') {
            Some((host, _)) => {
                f.write_str(host)?;
                f.write_str("\\0<redacted>")
            }
            None => f.write_str(self.0),
        }
    }
}

/// The synthetic RSA-2048 player key used by signed-chat test clients.
///
/// The pair is a throwaway M5 spike fixture (see `tests/fixtures/m5/keys/README.md`), not a
/// Mojang or production key. It deliberately implements no `Debug`: chat signatures are
/// test-only material and the private half is never printed.
pub struct ChatSigner {
    private_der: &'static [u8],
    public_der: &'static [u8],
}

impl ChatSigner {
    /// The shared test player key pair.
    pub fn fixture() -> Self {
        Self {
            private_der: PLAYER_PRIVATE_KEY_DER,
            public_der: PLAYER_PUBLIC_KEY_DER,
        }
    }

    /// The player's public key as X.509 SPKI DER (RSA-2048, 294 bytes).
    pub fn public_der(&self) -> &'static [u8] {
        self.public_der
    }

    /// Builds `chat_session_update` for `session_id`, with Mojang's profile-key signature
    /// supplied by the caller (the fake services key in tests).
    pub fn session_update(
        &self,
        session_id: Uuid,
        expires_at: i64,
        services_signature: &[u8],
    ) -> ChatSessionUpdate {
        ChatSessionUpdate(RemoteChatSessionData {
            session_id,
            public_key: ProfilePublicKeyData {
                expires_at,
                key: BoundedByteArray(self.public_der.to_vec()),
                key_signature: BoundedByteArray(services_signature.to_vec()),
            },
        })
    }

    /// Builds a signed `chat` packet with no last-seen entries (the first message of a chain).
    pub fn signed_chat(
        &self,
        sender: Uuid,
        session_id: Uuid,
        index: i32,
        content: &str,
        timestamp: i64,
        salt: i64,
    ) -> Result<Chat> {
        self.signed_chat_with_last_seen(
            sender,
            session_id,
            index,
            content,
            timestamp,
            salt,
            &[],
            LastSeenUpdate::default(),
        )
    }

    /// Builds a signed `chat` packet over the documented payload and the given last-seen list.
    ///
    /// The caller owns the client-side tracking state and provides **both** halves:
    ///
    /// - `last_seen`: the full signatures the server's validator will reconstruct (from
    ///   `player_chat` packets, resolving packed ids through the caller's cache);
    /// - `update`: the wire acknowledgement (`offset`, 20 ack bits, checksum) that makes the
    ///   server reconstruct that same list. This helper does not invent ack bits or a checksum.
    ///
    /// `signed_chat` is the first/no-ack case; a multi-message caller must build a coherent
    /// `update` for its `last_seen` list.
    #[allow(clippy::too_many_arguments)]
    pub fn signed_chat_with_last_seen(
        &self,
        sender: Uuid,
        session_id: Uuid,
        index: i32,
        content: &str,
        timestamp: i64,
        salt: i64,
        last_seen: &[MessageSignature],
        update: LastSeenUpdate,
    ) -> Result<Chat> {
        let payload = chat_signing_payload(
            sender, session_id, index, salt, timestamp, content, last_seen,
        );
        let signature = sign_sha256(self.private_der, &payload)
            .context("signing the chat payload with the test player key")?;
        let signature: [u8; 256] = signature
            .as_slice()
            .try_into()
            .context("the player key did not produce a 256-byte signature")?;
        Ok(Chat {
            message: BoundedString(content.to_owned()),
            timestamp,
            salt,
            signature: Some(MessageSignature(Box::new(signature))),
            last_seen: update,
        })
    }
}

/// The exact `SHA256withRSA` payload of a signed chat message.
///
/// `version=1`, link (`sender`, `session`, `index`), `salt`, timestamp **seconds**,
/// content and the last-seen signatures, in that order. This mirrors the server's verifier and
/// is public so an e2e can pin the bytes it signs.
#[allow(clippy::too_many_arguments)]
pub fn chat_signing_payload(
    sender: Uuid,
    session_id: Uuid,
    index: i32,
    salt: i64,
    timestamp: i64,
    content: &str,
    last_seen: &[MessageSignature],
) -> Vec<u8> {
    let content = content.as_bytes();
    let mut payload =
        Vec::with_capacity(4 + 16 + 16 + 4 + 8 + 8 + 4 + content.len() + 4 + last_seen.len() * 256);
    payload.extend_from_slice(&1i32.to_be_bytes());
    payload.extend_from_slice(sender.as_bytes());
    payload.extend_from_slice(session_id.as_bytes());
    payload.extend_from_slice(&index.to_be_bytes());
    payload.extend_from_slice(&salt.to_be_bytes());
    payload.extend_from_slice(&timestamp.div_euclid(1000).to_be_bytes());
    payload.extend_from_slice(
        &i32::try_from(content.len())
            .unwrap_or(i32::MAX)
            .to_be_bytes(),
    );
    payload.extend_from_slice(content);
    payload.extend_from_slice(
        &i32::try_from(last_seen.len())
            .unwrap_or(i32::MAX)
            .to_be_bytes(),
    );
    for signature in last_seen {
        payload.extend_from_slice(signature.0.as_slice());
    }
    payload
}

/// The test player key pair, included from the testkit-owned fixture directory.
const PLAYER_PRIVATE_KEY_DER: &[u8] = include_bytes!("../tests/fixtures/m5/keys/player_priv.der");
const PLAYER_PUBLIC_KEY_DER: &[u8] = include_bytes!("../tests/fixtures/m5/keys/player_pub.der");

/// A connected client.
pub struct TestClient {
    stream: TcpStream,
    decoder: FrameDecoder,
    encoder: FrameEncoder,
    /// Installed only after a successful `key` exchange; `None` on offline and rejected
    /// connections.
    cipher: Option<Cfb8>,
    addr: SocketAddr,
    buf: Vec<u8>,
    /// The connection state, which selects the session packet id tables when sending.
    state: State,
    /// Canonical <-> session translation at the session boundary (ids and payload).
    adapter: VersionAdapter,
    /// The protocol version this client speaks.
    version: plank_data::GameVersion,
    /// The protocol number this client announced.
    protocol: i32,
    /// Session keys after a 26.4 key exchange, until the options are applied.
    pending_keys: Option<SessionKeys>,
    /// Compression threshold announced by 26.4's setup-compression.
    pending_compression: Option<usize>,
    /// The player name sent in `hello`, used as the client's peer name in 26.4's key derivation.
    player_name: String,
    /// The action ordinal answered to a configuration resource pack push (0 = loaded).
    resource_pack_action: i32,
}

const TIMEOUT: Duration = Duration::from_secs(20);

/// How long a real client needs to apply a teleport before confirming it: answering before
/// the server's next tick trips vanilla's movement checks, and two position packets in one
/// tick are rejected (26.x).
const TELEPORT_CONFIRM_DELAY: Duration = Duration::from_millis(100);

impl TestClient {
    /// Connects to `addr`.
    pub async fn connect(addr: SocketAddr) -> Result<Self> {
        // Stack components in session packets need the component length measure to decode
        // before they can be translated to the canonical wire, and the translator itself.
        crate::stacks::install();
        plank_app::install_protocol_hooks();
        let stream = tokio::time::timeout(TIMEOUT, TcpStream::connect(addr))
            .await
            .context("connect timed out")??;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            decoder: FrameDecoder::new(),
            encoder: FrameEncoder::new(),
            cipher: None,
            addr,
            buf: vec![0; 16 * 1024],
            state: State::Handshake,
            adapter: VersionAdapter::new(plank_data::GameVersion::V26_3),
            version: plank_data::GameVersion::V26_3,
            protocol: plank_data::GameVersion::V26_3.protocol(),
            pending_keys: None,
            pending_compression: None,
            player_name: String::new(),
            resource_pack_action: 0,
        })
    }

    /// Writes raw bytes before the Minecraft handshake, for a server whose
    /// `proxies.proxy-protocol` is on (see [`LoginOptions::proxy_header`]).
    pub async fn send_proxy_header(&mut self, header: &[u8]) -> Result<()> {
        self.stream.write_all(header).await?;
        Ok(())
    }

    /// Writes one encoded frame, encrypting it first when the connection cipher is installed.
    async fn write_frame(&mut self, mut frame: Vec<u8>) -> Result<()> {
        if let Some(cipher) = &mut self.cipher {
            cipher.encrypt(&mut frame);
        }
        self.stream.write_all(&frame).await?;
        Ok(())
    }

    pub(crate) async fn send<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
        let packet = self.session_packet(packet)?;
        let mut frame = Vec::new();
        self.encoder.encode(&packet, &mut frame)?;
        self.write_frame(frame).await
    }

    /// The packet as the session's version writes it: the canonical packet is encoded and
    /// passed through the version adapter (id table and payload ids) to the 26.3 session.
    fn session_packet<P: Packet + Encode>(&self, packet: &P) -> Result<Vec<u8>> {
        let canonical = encode_packet(packet)?;
        Ok(self
            .adapter
            .serverbound_to_session(self.state, &canonical)?)
    }

    /// Sends `packets` in one socket write, so the server reads them together instead of as
    /// separate segments: it then nearly always handles them in the same tick (each is queued
    /// for the server thread on its own, so a tick can still fall between them).
    pub(crate) async fn send_batch<P: Packet + Encode>(&mut self, packets: &[P]) -> Result<()> {
        let mut frames = Vec::new();
        for packet in packets {
            self.encoder
                .encode(&self.session_packet(packet)?, &mut frames)?;
        }
        // The cipher is a stream cipher: one call over the frames equals one call per frame.
        self.write_frame(frames).await
    }

    /// [`Self::send_batch`] for two packets of different kinds.
    pub(crate) async fn send_two<A: Packet + Encode, B: Packet + Encode>(
        &mut self,
        first: &A,
        second: &B,
    ) -> Result<()> {
        let mut frames = Vec::new();
        self.encoder
            .encode(&self.session_packet(first)?, &mut frames)?;
        self.encoder
            .encode(&self.session_packet(second)?, &mut frames)?;
        self.write_frame(frames).await
    }

    /// Sends a packet given as its id and body bytes, for the serverbound packets
    /// `plank-protocol` does not model yet.
    async fn send_raw(&mut self, id: i32, body: &[u8]) -> Result<()> {
        let mut packet = Vec::with_capacity(body.len() + 5);
        let mut value = id.cast_unsigned();
        loop {
            let byte = u8::try_from(value & 0x7F)?;
            value >>= 7;
            if value == 0 {
                packet.push(byte);
                break;
            }
            packet.push(byte | 0x80);
        }
        packet.extend_from_slice(body);
        let mut frame = Vec::new();
        self.encoder.encode(&packet, &mut frame)?;
        self.write_frame(frame).await
    }

    /// Sends a packet by its vanilla name and raw body, using the session's id table.
    async fn send_named(&mut self, name: &str, body: &[u8]) -> Result<()> {
        let state = plank_protocol::version::state_name(self.state);
        let id = version_ids::table(self.version.family(), state, "serverbound")
            .and_then(|table| table.id_of(name))
            .with_context(|| {
                format!("{} has no serverbound {state} packet {name}", self.version)
            })?;
        let mut packet = Vec::with_capacity(body.len() + 5);
        VarInt(id).encode(&mut packet)?;
        packet.extend_from_slice(body);
        let mut frame = Vec::new();
        self.encoder.encode(&packet, &mut frame)?;
        self.write_frame(frame).await
    }

    /// Turns compression on for both directions.
    fn enable_compression(&mut self, threshold: usize) {
        self.decoder.set_compression(Some(threshold));
        self.encoder.set_compression(Some(threshold));
    }

    /// The protocol version this client speaks.
    pub(crate) fn version(&self) -> plank_data::GameVersion {
        self.version
    }

    /// Reads the next packet as `(reader id, body)` (see [`reader_id`]): every capture and every
    /// match on a received packet's number goes through here.
    ///
    /// Cancel safe: it only awaits the socket read, which loses no data when dropped, and
    /// queues the bytes synchronously afterwards.
    pub(crate) async fn read(&mut self) -> Result<(i32, Vec<u8>)> {
        let (wire, body) = self.read_wire().await?;
        Ok((reader_id(self.version, self.state, wire), body))
    }

    /// The next packet as `(wire id, body)`, its body in the canonical form where the version
    /// adapter can translate it. Cancel safe like [`TestClient::read`].
    async fn read_wire(&mut self) -> Result<(i32, Vec<u8>)> {
        loop {
            if let Some(packet) = self.decoder.next_packet()? {
                let (id, body) = split_packet_id(&packet)?;
                // Play packets the 26.3 session receives are normalized to the canonical
                // tables: the tests and trace readers decode canonical bodies.
                if self.state == State::Play && !self.adapter.is_identity() {
                    let name = version_ids::table("26.3", "play", "clientbound")
                        .and_then(|table| table.name_of(id))
                        .unwrap_or("unknown");
                    if let Ok(translated) =
                        self.adapter.clientbound_from_session(State::Play, &packet)
                    {
                        let (_, canonical_body) = split_packet_id(&translated)?;
                        return Ok((id, canonical_body.to_vec()));
                    }
                    // A container holding a locked stack cannot be decoded component by
                    // component; normalize the stacks that do translate and keep the locked
                    // bytes raw.
                    if name == "minecraft:container_set_content"
                        && let Some(canonical) = crate::stacks::normalize_container_set_content(
                            body,
                            self.adapter.session(),
                            self.adapter.canonical(),
                        )
                    {
                        return Ok((id, canonical));
                    }
                    // A packet family outside the modelled set (for example a particle option
                    // Plank does not model) stays in its session bytes for the trace; tests that
                    // inspect it decode it themselves. `name` keeps the packet name available
                    // to debuggers.
                    let _ = name;
                }
                return Ok((id, body.to_vec()));
            }
            let n = tokio::time::timeout(TIMEOUT, self.stream.read(&mut self.buf))
                .await
                .context("read timed out")??;
            if n == 0 {
                bail!("server closed the connection");
            }
            let (head, _) = self.buf.split_at_mut(n);
            // Decrypt each socket read before queueing: CFB8 state persists across chunks, so
            // this handles frames split anywhere, including inside the length prefix.
            if let Some(cipher) = &mut self.cipher {
                cipher.decrypt(head);
            }
            self.decoder.queue(head);
        }
    }

    async fn handshake_with(&mut self, intent: Intent, login: &LoginOptions) -> Result<()> {
        self.version = login.version;
        self.protocol = login.protocol.unwrap_or_else(|| login.version.protocol());
        self.adapter = VersionAdapter::new(login.version).with_client_protocol(self.protocol);
        self.send(&Intention {
            protocol_version: VarInt(self.protocol),
            host: BoundedString(login.handshake_host()),
            port: self.addr.port(),
            intent,
        })
        .await?;
        self.state = match intent {
            Intent::Status => State::Status,
            Intent::Login | Intent::Transfer => State::Login,
        };
        Ok(())
    }

    /// Performs a server list ping.
    pub async fn status(addr: SocketAddr) -> Result<StatusResult> {
        Self::status_with(addr, &LoginOptions::for_addr(addr)).await
    }

    /// Like [`TestClient::status`], with a configurable handshake host (for example a
    /// `BungeeCord`-forwarded status ping). Status is never encrypted, so `encryption` is
    /// ignored.
    pub async fn status_with(addr: SocketAddr, login: &LoginOptions) -> Result<StatusResult> {
        let mut client = Self::connect(addr).await?;
        if let Some(header) = &login.proxy_header {
            client.send_proxy_header(header).await?;
        }
        client.handshake_with(Intent::Status, login).await?;
        client.send(&StatusRequest).await?;
        let (id, body) = client.read().await?;
        if id != ids::status::clientbound::STATUS_RESPONSE {
            bail!("expected status_response, got {id:#04x}");
        }
        let json: String = decode_exact(&body)?;
        let payload = 0x1234_5678_9abc_def0;
        client.send(&PingRequest { payload }).await?;
        let (id, body) = client.read().await?;
        if id != ids::status::clientbound::PONG_RESPONSE {
            bail!("expected pong_response, got {id:#04x}");
        }
        let pong: i64 = decode_exact(&body)?;
        Ok(StatusResult {
            json: serde_json::from_str(&json)?,
            pong_matches: pong == payload,
        })
    }

    /// Logs in offline as `name`, completes configuration (echoing the offered known packs)
    /// and plays until `chunks` chunks were received, answering keep-alives, teleports and
    /// chunk batches like a real client. Records every packet.
    pub async fn join(addr: SocketAddr, name: &str, chunks: usize) -> Result<JoinTrace> {
        Self::join_with(addr, name, chunks, KnownPacks::Echo).await
    }

    /// Like [`TestClient::join`], choosing how to answer the known-packs request.
    pub async fn join_with(
        addr: SocketAddr,
        name: &str,
        chunks: usize,
        known_packs: KnownPacks,
    ) -> Result<JoinTrace> {
        let login = LoginOptions::for_addr(addr);
        Self::join_with_login(addr, name, chunks, known_packs, &login).await
    }

    /// Joins a 26.4 server offline, echoing the offered known packs.
    pub async fn join_26_4(addr: SocketAddr, name: &str, chunks: usize) -> Result<JoinTrace> {
        let login = LoginOptions::for_version(addr, plank_data::GameVersion::V26_4);
        Self::join_with_login(addr, name, chunks, KnownPacks::Echo, &login).await
    }

    /// Joins with explicit [`LoginOptions`] (online-mode encryption, Velocity/`BungeeCord`
    /// forwarding) and a known-packs choice.
    pub async fn join_with_login(
        addr: SocketAddr,
        name: &str,
        chunks: usize,
        known_packs: KnownPacks,
        login: &LoginOptions,
    ) -> Result<JoinTrace> {
        Self::join_with_login_observed(addr, name, chunks, known_packs, login, |_| {}).await
    }

    /// Like [`TestClient::join_with_login`], reporting the encrypted login
    /// [`LoginObservation`] **before** the `key` packet is sent.
    ///
    /// The callback runs before the server can call `hasJoined`, which makes an opt-in fake
    /// hash registry deterministic. Offline logins never call it.
    pub async fn join_with_login_observed(
        addr: SocketAddr,
        name: &str,
        chunks: usize,
        known_packs: KnownPacks,
        login: &LoginOptions,
        mut observer: impl FnMut(&LoginObservation) + Send,
    ) -> Result<JoinTrace> {
        let mut trace = JoinTrace::default();
        let mut client = Self::login_and_configure_with_observer(
            addr,
            name,
            &mut trace,
            known_packs,
            login,
            &mut observer,
        )
        .await?;
        client.play(&mut trace, chunks, None).await?;
        Ok(trace)
    }

    /// Like [`TestClient::join_with_login`], echoing the offered known packs.
    pub async fn join_login(
        addr: SocketAddr,
        name: &str,
        chunks: usize,
        login: &LoginOptions,
    ) -> Result<JoinTrace> {
        Self::join_with_login(addr, name, chunks, KnownPacks::Echo, login).await
    }

    /// Like [`TestClient::join`], then stays online for `idle` answering keep-alives (for
    /// load and memory measurements). Returns the number of chunks received.
    pub async fn join_and_idle(
        addr: SocketAddr,
        name: &str,
        chunks: usize,
        idle: Duration,
    ) -> Result<usize> {
        let mut trace = JoinTrace::default();
        let login = LoginOptions::for_addr(addr);
        let mut client =
            Self::login_and_configure_with(addr, name, &mut trace, KnownPacks::Echo, &login)
                .await?;
        let until = tokio::time::Instant::now() + idle;
        client.play(&mut trace, chunks, Some(until)).await?;
        Ok(trace.chunks)
    }

    /// Like [`TestClient::join_with_login`], then stays online for `idle` answering keep-alives
    /// and collecting what the server sends, so a test sees the players that join meanwhile.
    pub async fn join_idle_with_login(
        addr: SocketAddr,
        name: &str,
        chunks: usize,
        idle: Duration,
        login: &LoginOptions,
    ) -> Result<JoinTrace> {
        let mut trace = JoinTrace::default();
        let mut client =
            Self::login_and_configure_with(addr, name, &mut trace, KnownPacks::Echo, login).await?;
        let until = tokio::time::Instant::now() + idle;
        client
            .play_keeping(&mut trace, chunks, Some(until), true)
            .await?;
        Ok(trace)
    }

    /// The offline-compatible form: connects with [`LoginOptions::for_addr`].
    pub(crate) async fn login_and_configure(
        addr: SocketAddr,
        name: &str,
        trace: &mut JoinTrace,
        known_packs: KnownPacks,
    ) -> Result<Self> {
        let login = LoginOptions::for_addr(addr);
        Self::login_and_configure_with(addr, name, trace, known_packs, &login).await
    }

    pub(crate) async fn login_and_configure_with(
        addr: SocketAddr,
        name: &str,
        trace: &mut JoinTrace,
        known_packs: KnownPacks,
        login: &LoginOptions,
    ) -> Result<Self> {
        Self::login_and_configure_with_observer(addr, name, trace, known_packs, login, &mut |_| {})
            .await
    }

    async fn login_and_configure_with_observer(
        addr: SocketAddr,
        name: &str,
        trace: &mut JoinTrace,
        known_packs: KnownPacks,
        login: &LoginOptions,
        observer: &mut (dyn FnMut(&LoginObservation) + Send),
    ) -> Result<Self> {
        // Reading the server's packets translates them into this client's version
        // space through the registries read from the official server jars.
        plank_mojang::testing::install_registries()?;
        let mut client = Self::connect(addr).await?;
        if let Some(header) = &login.proxy_header {
            client.send_proxy_header(header).await?;
        }
        client.handshake_with(Intent::Login, login).await?;
        trace.version = client.version;
        client.player_name = name.to_owned();
        client
            .send(&Hello {
                name: BoundedString(name.to_owned()),
                profile_id: Uuid::nil(),
            })
            .await?;
        client.login_with_observer(trace, login, observer).await?;
        client.resource_pack_action = login.resource_pack_action.unwrap_or(0);
        client.configure(trace, known_packs).await?;
        Ok(client)
    }

    #[cfg(test)]
    async fn login_with(&mut self, trace: &mut JoinTrace, login: &LoginOptions) -> Result<()> {
        self.login_with_observer(trace, login, &mut |_| {}).await
    }

    async fn login_with_observer(
        &mut self,
        trace: &mut JoinTrace,
        login: &LoginOptions,
        observer: &mut (dyn FnMut(&LoginObservation) + Send),
    ) -> Result<()> {
        if self.version == plank_data::GameVersion::V26_4 {
            return self.login_26_4(trace, login, observer).await;
        }
        let client = self;
        loop {
            let (id, body) = client.read().await?;
            trace.packets.push(Captured {
                state: State::Login,
                id,
                body: body.clone(),
                version: client.version,
            });
            match id {
                ids::login::clientbound::HELLO => {
                    if !login.encryption {
                        bail!(
                            "the server asked for encryption but LoginOptions.encryption is false"
                        );
                    }
                    let request: EncryptionRequest = decode_exact(&body)?;
                    let handshake_host = login.handshake_host();
                    let secret = client
                        .answer_encryption(&request, &handshake_host, observer)
                        .await?;
                    client.enable_encryption(&secret)?;
                }
                ids::login::clientbound::CUSTOM_QUERY => {
                    let query: CustomQuery = decode_exact(&body)?;
                    client.answer_custom_query(login, &query).await?;
                }
                ids::login::clientbound::LOGIN_COMPRESSION => {
                    let threshold = decode_exact::<VarInt>(&body)?.0;
                    let threshold = usize::try_from(threshold).ok();
                    client.decoder.set_compression(threshold);
                    client.encoder.set_compression(threshold);
                }
                ids::login::clientbound::LOGIN_FINISHED => {
                    let finished: login::LoginFinished = decode_exact(&body)?;
                    trace.uuid = Some(finished.profile.id);
                    client.send(&LoginAcknowledged).await?;
                    client.state = State::Configuration;
                    return Ok(());
                }
                ids::login::clientbound::LOGIN_DISCONNECT => {
                    return Err(Kicked::from_login_body(&body).into());
                }
                other => bail!("unexpected login packet {other:#04x}"),
            }
        }
    }

    /// The 26.4 login: key exchange, options, compression and the final profile.
    async fn login_26_4(
        &mut self,
        trace: &mut JoinTrace,
        login: &LoginOptions,
        observer: &mut (dyn FnMut(&LoginObservation) + Send),
    ) -> Result<()> {
        loop {
            let (id, body) = self.read().await?;
            trace.packets.push(Captured {
                state: State::Login,
                id,
                body: body.clone(),
                version: self.version,
            });
            match reader_name(State::Login, id) {
                Some("minecraft:key") => {
                    if !login.encryption {
                        bail!(
                            "the server asked for a 26.4 key exchange but LoginOptions.encryption is false"
                        );
                    }
                    let request: v26_4::KeyRequest = decode_exact(&body)?;
                    let pair = match login.client_key {
                        Some(secret) => SessionKeyPair::from_secret(secret),
                        None => SessionKeyPair::generate()?,
                    };
                    let server = PublicPeerInfo::from_der("server", &request.public_key.0)?;
                    let client = PublicPeerInfo {
                        name: self.player_name.clone(),
                        public_key: pair.public_key(),
                    };
                    let shared = pair.shared_secret(&server.public_key);
                    let keys = SessionKeys::derive(
                        &shared,
                        SessionCommonInfo {
                            protocol_version: self.protocol,
                            salt: request.salt,
                            authentication_requested: request.should_authenticate,
                        },
                        server,
                        client,
                    )?;
                    observer(&LoginObservation {
                        server_hash: keys.authentication_digest(),
                        server_id: request.server_id.0.clone(),
                        public_key_len: request.public_key.0.len(),
                        handshake_host: login.handshake_host(),
                    });
                    let response = v26_4::Serverbound::Key(v26_4::KeyResponse {
                        client_key: BoundedByteArray(pair.public_key_der()),
                        signature: keys.integrity_digest(),
                    });
                    self.send_named(response.name(), &response.body()?).await?;
                    self.pending_keys = Some(keys);
                }
                Some("minecraft:custom_query") => {
                    let query: CustomQuery = decode_exact(&body)?;
                    self.answer_custom_query(login, &query).await?;
                }
                Some("minecraft:setup_compression") => {
                    let setup: v26_4::SetupCompression = decode_exact(&body)?;
                    self.pending_compression = usize::try_from(setup.threshold.0).ok();
                }
                Some("minecraft:apply_options") => {
                    let apply: v26_4::ApplyOptions = decode_exact(&body)?;
                    self.send_named("minecraft:options_applied", &[]).await?;
                    self.apply_options(apply.options)?;
                }
                Some("minecraft:login_finished") => {
                    let finished: v26_4::LoginFinished = decode_exact(&body)?;
                    trace.uuid = Some(finished.profile.id);
                    self.send_named("minecraft:login_acknowledged", &[]).await?;
                    self.apply_options(finished.options)?;
                    self.state = State::Configuration;
                    return Ok(());
                }
                Some("minecraft:login_disconnect") => {
                    return Err(Kicked::from_login_body(&body).into());
                }
                Some(other) => bail!("unexpected 26.4 login packet {other}"),
                None => bail!("unknown 26.4 login packet {id:#04x}"),
            }
        }
    }

    /// Applies the options a 26.4 server enabled after the acknowledgement was sent.
    fn apply_options(&mut self, options: v26_4::Options) -> Result<()> {
        if options.is_encryption() {
            let keys = self
                .pending_keys
                .take()
                .context("encryption was enabled before the key exchange")?;
            self.cipher = Some(keys.connection_cipher(Side::Client));
        }
        if options.is_compression() {
            let threshold = self
                .pending_compression
                .context("compression was enabled before setup_compression")?;
            self.enable_compression(threshold);
        }
        Ok(())
    }

    /// Answers a login custom query (Velocity's `velocity:player_info` and any other channel).
    async fn answer_custom_query(
        &mut self,
        login: &LoginOptions,
        query: &CustomQuery,
    ) -> Result<()> {
        let transaction_id = query.transaction_id;
        let payload = match (
            login.velocity.as_ref(),
            query.channel.as_str() == "velocity:player_info",
        ) {
            (Some(VelocityAnswer::Payload(bytes)), true) => Some(bytes.clone()),
            (Some(VelocityAnswer::WrongTransaction { payload }), true) => {
                return self
                    .send(&CustomQueryAnswer {
                        transaction_id: VarInt(transaction_id.0.wrapping_add(1)),
                        payload: payload.clone().map(BoundedRawBytes),
                    })
                    .await;
            }
            (Some(VelocityAnswer::Silent), true) => return Ok(()),
            // Unknown channels, and Velocity queries on a client not configured as a proxy, get
            // the vanilla client's null answer with the request's transaction id.
            _ => None,
        };
        self.send(&CustomQueryAnswer {
            transaction_id,
            payload: payload.map(BoundedRawBytes),
        })
        .await
    }

    /// Encrypts a fresh 16-byte secret and the challenge with the server's public key, reports
    /// the signed server hash to `observer`, sends `key`, and returns the secret for
    /// [`TestClient::enable_encryption`].
    ///
    /// The observation happens before `key`, so a fake session server can register the hash
    /// before the server calls `hasJoined`. Callers that deliberately send a wrong challenge
    /// (the bad-challenge test) skip the second step: the server rejects the packet and sends
    /// its kick unencrypted.
    async fn answer_encryption(
        &mut self,
        request: &EncryptionRequest,
        handshake_host: &str,
        observer: &mut (dyn FnMut(&LoginObservation) + Send),
    ) -> Result<[u8; 16]> {
        let public = RsaPublicKey::from_public_key_der(&request.public_key.0)
            .context("parsing the server's X.509 public key")?;
        let secret = random_bytes::<16>().context("generating the shared secret")?;
        observer(&LoginObservation {
            server_hash: server_hash(&request.server_id.0, &secret, &request.public_key.0),
            server_id: request.server_id.0.clone(),
            public_key_len: request.public_key.0.len(),
            handshake_host: handshake_host.to_owned(),
        });
        let key_bytes = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &secret)
            .context("encrypting the shared secret")?;
        let encrypted_challenge = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &request.challenge.0)
            .context("encrypting the challenge")?;
        self.send(&Key {
            key_bytes: ByteArray(key_bytes),
            encrypted_challenge: ByteArray(encrypted_challenge),
        })
        .await?;
        Ok(secret)
    }

    /// Installs CFB8 after a successful `key` exchange.
    ///
    /// Nothing may be buffered here: a correct server sends no plaintext after accepting the
    /// key, and a rejected key is kicked in the clear (which the bad-challenge path reads
    /// without ever installing the cipher).
    fn enable_encryption(&mut self, secret: &[u8; 16]) -> Result<()> {
        if self.decoder.buffered() != 0 {
            bail!(
                "the server sent {} plaintext bytes after the encryption request",
                self.decoder.buffered()
            );
        }
        self.cipher = Some(Cfb8::new(secret));
        Ok(())
    }

    /// Answers a server that rejects the challenge, exactly like the spike negative: the key
    /// packet carries the real secret and a deliberately wrong challenge, the client does
    /// **not** install CFB8, and the plaintext `login_disconnect` is returned as a [`Kicked`].
    pub async fn bad_challenge_login(addr: SocketAddr, name: &str) -> Result<Kicked> {
        let mut client = Self::connect(addr).await?;
        let login = LoginOptions::for_addr(addr);
        client.handshake_with(Intent::Login, &login).await?;
        client
            .send(&Hello {
                name: BoundedString(name.to_owned()),
                profile_id: Uuid::nil(),
            })
            .await?;
        let (id, body) = client.read().await?;
        let request: EncryptionRequest = match id {
            ids::login::clientbound::HELLO => decode_exact(&body)?,
            ids::login::clientbound::LOGIN_DISCONNECT => {
                let reason: login::LoginDisconnect = decode_exact(&body)?;
                bail!(
                    "the server rejected the login before the encryption request: {}",
                    reason.reason.0.to_plain_string()
                );
            }
            other => bail!("expected an encryption request, got login packet {other:#04x}"),
        };
        // The secret is real; only the challenge is wrong, which is what the server validates.
        let public = RsaPublicKey::from_public_key_der(&request.public_key.0)
            .context("parsing the server's X.509 public key")?;
        let secret = random_bytes::<16>().context("generating the shared secret")?;
        let key_bytes = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &secret)
            .context("encrypting the shared secret")?;
        let encrypted_challenge = public
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &[0, 1, 2, 3])
            .context("encrypting the wrong challenge")?;
        client
            .send(&Key {
                key_bytes: ByteArray(key_bytes),
                encrypted_challenge: ByteArray(encrypted_challenge),
            })
            .await?;
        // No `enable_encryption`: the kick for a bad challenge is plaintext.
        let (id, body) = client.read().await?;
        if id != ids::login::clientbound::LOGIN_DISCONNECT {
            bail!("the server accepted the wrong challenge (login packet {id:#04x})");
        }
        login_kick(&body)
    }

    async fn configure(&mut self, trace: &mut JoinTrace, known_packs: KnownPacks) -> Result<()> {
        let client = self;
        client.state = State::Configuration;
        client
            .send(&ClientInformationPacket(ClientInformation {
                language: BoundedString("en_us".into()),
                view_distance: 10,
                chat_visibility: VarInt(0),
                chat_colors: true,
                skin_parts: 0x7F,
                main_hand: VarInt(1),
                text_filtering: false,
                allows_listing: true,
                particle_status: VarInt(0),
            }))
            .await?;
        loop {
            let (id, body) = client.read().await?;
            trace.packets.push(Captured {
                state: State::Configuration,
                id,
                body: body.clone(),
                version: client.version,
            });
            match reader_name(State::Configuration, id) {
                Some("minecraft:select_known_packs") => {
                    let offered: SelectKnownPacksRequest = decode_exact(&body)?;
                    let packs = match known_packs {
                        KnownPacks::Echo => offered.packs,
                        KnownPacks::None => Vec::new(),
                    };
                    client.send(&SelectKnownPacksResponse { packs }).await?;
                }
                Some("minecraft:resource_pack_push") => {
                    let push: ResourcePackPush = decode_exact(&body)?;
                    client
                        .send(&ResourcePackResponse {
                            id: push.id,
                            action: VarInt(client.resource_pack_action),
                        })
                        .await?;
                }
                Some("minecraft:keep_alive") => {
                    let id: i64 = decode_exact(&body)?;
                    client.send(&KeepAliveResponse { id }).await?;
                }
                Some("minecraft:finish_configuration") => {
                    client.send(&FinishConfigurationAck).await?;
                    client.state = State::Play;
                    return Ok(());
                }
                Some("minecraft:disconnect") => {
                    return Err(Kicked::from_body(State::Configuration, &body).into());
                }
                _ => {}
            }
        }
    }

    async fn play(
        &mut self,
        trace: &mut JoinTrace,
        chunks: usize,
        idle_until: Option<tokio::time::Instant>,
    ) -> Result<()> {
        self.play_keeping(trace, chunks, idle_until, false).await
    }

    /// [`TestClient::play`]; with `keep_packets` an idling client keeps every packet in the
    /// trace (the memory measurements of the load bots drop them).
    async fn play_keeping(
        &mut self,
        trace: &mut JoinTrace,
        chunks: usize,
        idle_until: Option<tokio::time::Instant>,
        keep_packets: bool,
    ) -> Result<()> {
        self.state = State::Play;
        let mut responder = Responder::default();
        let keep_going = |trace: &JoinTrace| {
            trace.chunks < chunks || idle_until.is_some_and(|t| tokio::time::Instant::now() < t)
        };
        while keep_going(trace) {
            let (id, body) = self.read().await?;
            if idle_until.is_some() && !keep_packets {
                // Idling bots only count packets; keeping them all would skew memory numbers.
                trace.packets.clear();
            }
            responder.answer(self, trace, id, body).await?;
        }
        Ok(())
    }

    /// Half-closes the connection (TCP FIN), like a vanilla client closing its socket on
    /// quit, then reads until the server closes its side or `timeout` elapses. Packets that
    /// still arrive are recorded in `trace` but not answered.
    ///
    /// Waiting for the server's close makes the quit observable: once this returns, the
    /// server's network layer has seen the disconnect (its game thread may still be
    /// processing it).
    async fn close(&mut self, trace: &mut JoinTrace, timeout: Duration) -> Result<()> {
        // A failed shutdown means the connection is already gone, which is the goal anyway.
        let _ = self.stream.shutdown().await;
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            match tokio::time::timeout(deadline - now, self.read()).await {
                // An EOF, a reset or the client's own read timeout: the server let go.
                Ok(Err(_)) => return Ok(()),
                Ok(Ok((id, body))) => trace.packets.push(Captured {
                    state: State::Play,
                    id,
                    body,
                    version: self.version,
                }),
                Err(_) => break,
            }
        }
        bail!("the server kept the connection open {timeout:?} after the client quit")
    }
}

/// Answers play packets like a vanilla client: keep-alives, teleports (after a short delay),
/// chunk batches and `player_loaded`. Shared by [`TestClient::join`] and [`Session`] so both
/// behave identically towards the server.
#[derive(Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the client"
)]
struct Responder {
    confirmed_teleport: bool,
    load_start_seen: bool,
    player_loaded: bool,
    /// Where the client stands: the last teleport received or the last move sent.
    position: Option<[f64; 3]>,
    /// Where the client looks: the yaw and pitch of the last teleport received, with its
    /// relative rotation flags applied (moves sent by a test bypass this, as before).
    yaw: f32,
    pitch: f32,
    /// Stay on the death screen instead of asking to respawn at once
    /// ([`Session::stay_dead`]).
    stay_dead: bool,
}

impl Responder {
    /// Records one play packet in `trace` and answers it.
    ///
    /// A `disconnect` is recorded and returned as an error carrying a [`Kicked`].
    async fn answer(
        &mut self,
        client: &mut TestClient,
        trace: &mut JoinTrace,
        id: i32,
        body: Vec<u8>,
    ) -> Result<()> {
        match reader_name(State::Play, id) {
            Some("minecraft:keep_alive") => {
                let keep_alive: i64 = decode_exact(&body)?;
                client
                    .send(&play::KeepAliveResponse { id: keep_alive })
                    .await?;
            }
            Some("minecraft:player_position") => {
                let p: play::PlayerPosition = decode_exact(&body)?;
                // A real client applies the packet's relative flags to where it stands and
                // confirms that absolute position and view; echoing the packet's fields
                // verbatim would confirm the offsets instead.
                let at = teleported(self.position, &p);
                self.position = Some(at);
                self.yaw = if p.relative & play::relative::Y_ROT != 0 {
                    wrap_degrees(self.yaw + p.yaw)
                } else {
                    wrap_degrees(p.yaw)
                };
                self.pitch = if p.relative & play::relative::X_ROT != 0 {
                    (self.pitch + p.pitch).clamp(-90.0, 90.0)
                } else {
                    p.pitch.clamp(-90.0, 90.0)
                };
                tokio::time::sleep(TELEPORT_CONFIRM_DELAY).await;
                client
                    .send(&AcceptTeleportation {
                        teleport_id: p.teleport_id,
                        x: at[0],
                        y: at[1],
                        z: at[2],
                        yaw: self.yaw,
                        pitch: self.pitch,
                    })
                    .await?;
                self.confirmed_teleport = true;
            }
            Some("minecraft:level_chunk_with_light") => trace.chunks += 1,
            Some("minecraft:set_health") => {
                // A player saved dead joins on the death screen; Paper sends no chunks until
                // the client asks to respawn (`client_command` 0, "perform respawn"), as the
                // vanilla client's respawn button does.
                let dead = body
                    .get(0..4)
                    .and_then(|b| b.try_into().ok())
                    .is_some_and(|b| f32::from_be_bytes(b) <= 0.0);
                if dead && !self.stay_dead {
                    client.send_named("minecraft:client_command", &[0]).await?;
                }
            }
            Some("minecraft:respawn") => {
                // A new level (or a respawn): loaded again once it has started, as the
                // real client answers with `player_loaded` again.
                self.player_loaded = false;
                self.load_start_seen = false;
            }
            Some("minecraft:chunk_batch_finished") => {
                client
                    .send(&ChunkBatchReceived {
                        desired_chunks_per_tick: 64.0,
                    })
                    .await?;
            }
            Some("minecraft:game_event") => {
                if body.first() == Some(&play::game_event::LEVEL_CHUNKS_LOAD_START) {
                    self.load_start_seen = true;
                }
            }
            Some("minecraft:disconnect") => {
                let kicked = Kicked::from_body(State::Play, &body);
                trace.packets.push(Captured {
                    state: State::Play,
                    id,
                    body,
                    version: client.version,
                });
                return Err(kicked.into());
            }
            _ => {}
        }
        trace.packets.push(Captured {
            state: State::Play,
            id,
            body,
            version: client.version,
        });
        // Like a vanilla client: "loaded" once the level started loading and the position is
        // known, whichever of the two packets came first; only once per connection.
        if self.load_start_seen && self.confirmed_teleport && !self.player_loaded {
            client.send(&PlayerLoaded).await?;
            self.player_loaded = true;
        }
        Ok(())
    }
}

/// The server closed the connection with a `disconnect` packet (a kick).
///
/// Returned inside the `anyhow::Error` of [`Session`] and [`TestClient::join`], so tests can
/// check the exact reason with `error.downcast_ref::<Kicked>()`, for example the literal
/// "unavailable" kick of a player whose file cannot be read (M3 design §6, data flow 3).
#[derive(Debug, Clone, PartialEq)]
pub struct Kicked {
    /// Connection state the packet arrived in.
    pub state: State,
    /// Plain text of the reason (see [`plain_text`]).
    pub reason: String,
    /// The reason component as sent (network NBT), when it could be decoded. For a
    /// `login_disconnect` it is converted from the JSON text ([`plank_nbt::from_json`]).
    pub component: Option<plank_nbt::Tag>,
    /// The reason as sent in the login state (JSON text); `None` in configuration and play.
    pub json: Option<String>,
}

impl Kicked {
    /// Reads a `disconnect` body (a network NBT text component, in configuration and play).
    pub fn from_body(state: State, body: &[u8]) -> Self {
        let component = plank_nbt::from_network_bytes(body)
            .ok()
            .and_then(|(tag, _)| tag);
        let reason = component
            .as_ref()
            .map_or_else(|| "<undecodable reason>".to_owned(), plain_text);
        Self {
            state,
            reason,
            component,
            json: None,
        }
    }

    /// Reads a `login_disconnect` body (a JSON text component in a string).
    pub fn from_login_body(body: &[u8]) -> Self {
        let json = decode_exact::<String>(body).ok();
        let component = json
            .as_deref()
            .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
            .and_then(|value| plank_nbt::from_json(&value));
        let reason = component
            .as_ref()
            .map_or_else(|| "<undecodable reason>".to_owned(), plain_text);
        Self {
            state: State::Login,
            reason,
            component,
            json,
        }
    }
}

/// A login-state reject: the reason is JSON text, so no network-NBT component is available.
///
/// The reason is rendered like [`plain_text`]: a translation key keeps its `with` arguments in
/// brackets, so a test can pin `disconnect.genericReason[Internal Exception: ...]` exactly.
fn login_kick(body: &[u8]) -> Result<Kicked> {
    // The protocol's `JsonText` decoder keeps only literal text, so the raw JSON is read here.
    let raw: BoundedString<262_144> = decode_exact(body)?;
    let json: serde_json::Value =
        serde_json::from_str(&raw.0).context("login disconnect reason is not JSON")?;
    let mut text = String::new();
    write_plain_json(&json, &mut text);
    Ok(Kicked {
        state: State::Login,
        reason: text,
        component: None,
        json: Some(raw.0),
    })
}

/// [`plain_text`] for a JSON text component (login reasons).
fn write_plain_json(component: &serde_json::Value, out: &mut String) {
    use serde_json::Value;
    match component {
        Value::String(text) => out.push_str(text),
        Value::Array(parts) => parts.iter().for_each(|part| write_plain_json(part, out)),
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get("text") {
                out.push_str(text);
            } else if let Some(Value::String(key)) = map.get("translate") {
                out.push_str(key);
                if let Some(Value::Array(args)) = map.get("with") {
                    out.push('[');
                    for (i, arg) in args.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        write_plain_json(arg, out);
                    }
                    out.push(']');
                }
            }
            if let Some(Value::Array(extra)) = map.get("extra") {
                for part in extra {
                    write_plain_json(part, out);
                }
            }
        }
        _ => {}
    }
}

impl std::fmt::Display for Kicked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.state == State::Login {
            // Login refusals print like the M5 suites expect: the reason without the
            // translation arguments (the full text stays in `reason`).
            let reason = self.reason.split('[').next().unwrap_or(&self.reason);
            return write!(f, "login refused: {reason}");
        }
        write!(f, "kicked during {:?}: {}", self.state, self.reason)
    }
}

impl std::error::Error for Kicked {}

/// The plain text of an NBT text component: a bare string is literal text; a compound
/// contributes its `text`, or its `translate` key followed by its `with` arguments in
/// brackets, then its `extra` children in order. Styles are ignored.
///
/// Translation keys are kept instead of being resolved, so tests compare kick reasons
/// without a language file.
pub fn plain_text(component: &plank_nbt::Tag) -> String {
    let mut out = String::new();
    write_plain(component, &mut out);
    out
}

fn write_plain(component: &plank_nbt::Tag, out: &mut String) {
    use plank_nbt::Tag;
    match component {
        Tag::String(text) => out.push_str(text),
        Tag::List(parts) => parts.iter().for_each(|part| write_plain(part, out)),
        Tag::Compound(compound) => {
            if let Some(Tag::String(text)) = compound.get("text") {
                out.push_str(text);
            } else if let Some(Tag::String(key)) = compound.get("translate") {
                out.push_str(key);
                if let Some(Tag::List(args)) = compound.get("with") {
                    out.push('[');
                    for (i, arg) in args.iter().enumerate() {
                        if i > 0 {
                            out.push_str(", ");
                        }
                        write_plain(arg, out);
                    }
                    out.push(']');
                }
            }
            if let Some(Tag::List(extra)) = compound.get("extra") {
                for part in extra {
                    write_plain(part, out);
                }
            }
        }
        _ => {}
    }
}

/// How long [`Session::join`] waits for the play `login` packet after configuration.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(30);

/// How long [`Session::move_to`] waits for the first teleport to be confirmed and
/// `player_loaded` to be sent.
const TELEPORT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long [`Session::join_op`] waits for the permission level after the client is ready.
const OP_TIMEOUT: Duration = Duration::from_secs(30);

/// An `ops.json` listing `names` as operators at `level` (0-4) with their offline UUIDs, for a
/// throwaway Paper (`ThrowawayExtras::file`) or Plank's server folder.
pub fn operators_json(names: &[&str], level: u8) -> String {
    let entries: Vec<serde_json::Value> = names
        .iter()
        .map(|name| {
            serde_json::json!({
                "uuid": plank_types::offline_uuid(name).to_string(),
                "name": name,
                "level": level,
                "bypassesPlayerLimit": false,
            })
        })
        .collect();
    let mut text = serde_json::to_string_pretty(&entries).unwrap_or_else(|_| "[]".to_owned());
    text.push('\n');
    text
}

/// The longest step [`Session::walk_to`] takes per client tick. Servers correct a move of more
/// than 10 blocks from where the player stood at the start of the server tick ("moved too
/// quickly"); 8 leaves room for two steps landing in one server tick.
pub const WALK_STEP: f64 = 8.0;

/// How long [`Session::walk_to`] reads between steps: a little more than one server tick.
pub const WALK_PACE: Duration = Duration::from_millis(60);

/// How long [`Session::walk_to`] reads after reaching the target, in case a correction is on
/// its way.
const WALK_SETTLE: Duration = Duration::from_millis(200);

/// Steps after which [`Session::walk_to`] gives up (about 80 000 blocks without corrections).
const MAX_WALK_STEPS: usize = 10_000;

/// The next point of a walk from `from` to `to`: `to` itself when it is at most
/// [`WALK_STEP`] away, else the point [`WALK_STEP`] blocks along the straight line.
pub fn walk_step(from: [f64; 3], to: [f64; 3]) -> [f64; 3] {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let length = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if length <= WALK_STEP {
        return to;
    }
    let f = WALK_STEP / length;
    [from[0] + d[0] * f, from[1] + d[1] * f, from[2] + d[2] * f]
}

/// The position a `player_position` puts the client at, applying its relative flags to
/// `current` (unknown counts as the origin).
pub fn teleported(current: Option<[f64; 3]>, packet: &play::PlayerPosition) -> [f64; 3] {
    let base = current.unwrap_or_default();
    let axis = |flag: i32, value: f64, index: usize| {
        if packet.relative & flag != 0 {
            base[index] + value
        } else {
            value
        }
    };
    [
        axis(play::relative::X, packet.x, 0),
        axis(play::relative::Y, packet.y, 1),
        axis(play::relative::Z, packet.z, 2),
    ]
}

/// `Mth.wrapDegrees` for `f32`: into [-180, 180).
fn wrap_degrees(value: f32) -> f32 {
    let wrapped = value % 360.0;
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else if wrapped < -180.0 {
        wrapped + 360.0
    } else {
        wrapped
    }
}

/// How long [`Session::disconnect`] waits for the server to close the connection.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// An online player for the persistence and differential tests: it joins, stays connected
/// while answering the server like a vanilla client, records every packet, can walk to a
/// position and quits cleanly so the server saves the player (M3 design §5, W2-E).
///
/// Nothing is read in the background: packets are only read while a method runs, so tests
/// decide when time passes. Servers send a keep-alive every 15 s and kick after 30 s without
/// an answer, so a test that holds a session idle must pump it at least that often.
pub struct Session {
    client: TestClient,
    trace: JoinTrace,
    responder: Responder,
    next_suggestion_id: i32,
    /// The last block-prediction sequence number sent (M7 actions, see
    /// [`crate::interaction`]).
    pub(crate) sequence: i32,
    /// When each packet of the trace was received (filled while pumping; packets recorded
    /// before the session existed get the session's start time).
    arrivals: Vec<std::time::Instant>,
    /// The last packet that kept a settle busy (`pump_until_signal_quiet` timeouts), for
    /// the settle failure message.
    pub last_settle_signal: Option<(i32, String)>,
}

/// How long [`Session::run_command`] waits for the server to go quiet after a command.
pub const COMMAND_QUIET: Duration = Duration::from_millis(500);

/// The longest [`Session::drain_available`] spends answering packets already waiting
/// before a command goes out.
const COMMAND_DRAIN_MAX: Duration = Duration::from_secs(10);

/// The longest [`Session::run_command`] reads after a command, even if packets keep coming.
const COMMAND_MAX_WAIT: Duration = Duration::from_secs(10);

impl Session {
    /// Logs in offline as `name`, completes configuration (echoing the offered known packs)
    /// and reads until the play `login` packet arrived.
    ///
    /// A kick before that (for example a player file the server refuses) is an error
    /// carrying a [`Kicked`].
    pub async fn join(addr: SocketAddr, name: &str) -> Result<Self> {
        Self::join_with(addr, name, KnownPacks::Echo).await
    }

    /// From now on a death leaves the client on the death screen: the test sends
    /// `client_command` `PERFORM_RESPAWN` itself.
    pub fn stay_dead(&mut self) {
        self.responder.stay_dead = true;
    }

    /// Like [`Session::join`], choosing how to answer the known-packs request.
    pub async fn join_with(addr: SocketAddr, name: &str, known_packs: KnownPacks) -> Result<Self> {
        let login = LoginOptions::for_addr(addr);
        Self::join_with_login(addr, name, known_packs, &login).await
    }

    /// Joins with explicit [`LoginOptions`] (online-mode encryption, Velocity/`BungeeCord`
    /// forwarding) and a known-packs choice. The session's reads and writes go through the
    /// same encrypted [`TestClient`] paths.
    pub async fn join_with_login(
        addr: SocketAddr,
        name: &str,
        known_packs: KnownPacks,
        login: &LoginOptions,
    ) -> Result<Self> {
        Self::join_with_login_observed(addr, name, known_packs, login, |_| {}).await
    }

    /// Like [`Session::join_with_login`], reporting the encrypted [`LoginObservation`] before
    /// the `key` packet is sent (see [`TestClient::join_with_login_observed`]).
    pub async fn join_with_login_observed(
        addr: SocketAddr,
        name: &str,
        known_packs: KnownPacks,
        login: &LoginOptions,
        mut observer: impl FnMut(&LoginObservation) + Send,
    ) -> Result<Self> {
        let mut trace = JoinTrace::default();
        let client = TestClient::login_and_configure_with_observer(
            addr,
            name,
            &mut trace,
            known_packs,
            login,
            &mut observer,
        )
        .await?;
        let arrivals = vec![std::time::Instant::now(); trace.packets.len()];
        let mut session = Self {
            client,
            trace,
            responder: Responder::default(),
            next_suggestion_id: 1,
            sequence: 0,
            arrivals,
            last_settle_signal: None,
        };
        let play_login = ids::play::clientbound::LOGIN;
        let logged_in = session
            .pump_until(LOGIN_TIMEOUT, &mut |t| {
                t.first(State::Play, play_login).is_some()
            })
            .await?;
        if !logged_in {
            bail!("no play login packet within {LOGIN_TIMEOUT:?}");
        }
        Ok(session)
    }

    /// Like [`Session::join_with_login`], echoing the offered known packs.
    pub async fn join_login(addr: SocketAddr, name: &str, login: &LoginOptions) -> Result<Self> {
        Self::join_with_login(addr, name, KnownPacks::Echo, login).await
    }

    /// Joins like [`Session::join`] as a player the server lists as an operator (an `ops.json`
    /// from [`operators_json`] in the server folder), then reads until the client may act
    /// ([`Session::wait_ready`]) and the server announced permission level `level` for the
    /// player's own entity (entity event 24 + level). Fails when either does not happen within
    /// 30 s.
    pub async fn join_op(addr: SocketAddr, name: &str, level: u8) -> Result<Self> {
        let login = LoginOptions::for_version(addr, plank_data::GameVersion::default());
        Self::join_op_login(addr, name, level, &login).await
    }

    /// [`Session::join_op`] speaking the login's version.
    pub async fn join_op_login(
        addr: SocketAddr,
        name: &str,
        level: u8,
        login: &LoginOptions,
    ) -> Result<Self> {
        let mut session = Self::join_login(addr, name, login).await?;
        session.wait_ready().await?;
        let mut granted = None;
        session
            .pump_until(OP_TIMEOUT, &mut |t| {
                granted = t.permission_level().ok().flatten();
                granted == Some(level)
            })
            .await?;
        if granted != Some(level) {
            bail!("{name} joined with permission level {granted:?}, not {level}");
        }
        Ok(session)
    }

    /// Sends `debug_subscription_request` with these `minecraft:debug_subscription` registry
    /// ids (see `plank_protocol::packets::play::debug_subscription`); an empty slice cancels
    /// every subscription. Servers serve the subscriptions only while the player is an
    /// operator, from the end of the third tick after the request on (spike S1).
    pub async fn request_debug_subscriptions(&mut self, ids: &[i32]) -> Result<()> {
        self.send(&DebugSubscriptionRequest::new(ids)).await
    }

    /// Reads and answers packets until at least `chunks` chunk packets were received in
    /// total since the join. Fails with the count reached when `timeout` elapses first.
    pub async fn wait_chunks(&mut self, chunks: usize, timeout: Duration) -> Result<()> {
        let reached = self
            .pump_until(timeout, &mut |t| t.chunks >= chunks)
            .await?;
        if !reached {
            bail!(
                "only {} of {chunks} chunks arrived within {timeout:?}",
                self.trace.chunks
            );
        }
        Ok(())
    }

    /// Reads and answers packets until `done(trace)` holds (checked before the first read and
    /// after every packet) or `timeout` elapses. Returns whether `done` was reached.
    ///
    /// A quiet connection is not an error: the client's own 20 s read timeout only counts as
    /// "no packet yet" and the overall deadline decides. A kick is an error carrying a
    /// [`Kicked`]; a connection closed without one is an error too.
    pub async fn pump_until(
        &mut self,
        timeout: Duration,
        done: &mut dyn FnMut(&JoinTrace) -> bool,
    ) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + timeout;
        if done(&self.trace) {
            return Ok(true);
        }
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Ok(done(&self.trace));
            }
            let read = tokio::time::timeout(deadline - now, self.client.read()).await;
            let (id, body) = match read {
                Err(_) => return Ok(done(&self.trace)),
                Ok(Err(e)) if is_read_timeout(&e) => continue,
                Ok(Err(e)) => return Err(e),
                Ok(Ok(packet)) => packet,
            };
            let answered = self
                .responder
                .answer(&mut self.client, &mut self.trace, id, body)
                .await;
            self.stamp();
            answered?;
            if done(&self.trace) {
                return Ok(true);
            }
        }
    }

    /// Reads and answers packets for `duration`.
    pub async fn pump_for(&mut self, duration: Duration) -> Result<()> {
        self.pump_until(duration, &mut |_| false).await?;
        Ok(())
    }

    /// Reads and answers packets until none arrived for `quiet`, or `max` elapsed ("drain until
    /// quiet"). Returns whether the connection went quiet before `max`.
    pub async fn pump_until_quiet(&mut self, quiet: Duration, max: Duration) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + max;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            let wait = quiet.min(deadline - now);
            let (id, body) = match tokio::time::timeout(wait, self.client.read()).await {
                Err(_) => return Ok(wait == quiet),
                Ok(Err(e)) if is_read_timeout(&e) => continue,
                Ok(Err(e)) => return Err(e),
                Ok(Ok(packet)) => packet,
            };
            let answered = self
                .responder
                .answer(&mut self.client, &mut self.trace, id, body)
                .await;
            self.stamp();
            answered?;
        }
    }

    /// Like [`Session::pump_until_quiet`], but only packets for which `signal` holds break the
    /// quiet: reads until no such packet arrived for `quiet`, or `max` elapsed. Every other
    /// packet (keep-alives, time updates, latency updates, entity motion, chunks) is still
    /// read, answered and recorded, it just does not keep the drain going. Returns whether the
    /// connection went quiet before `max`.
    ///
    /// Servers send periodic packets, so an unfiltered drain on a busy server often runs to
    /// `max`; with a filter it ends `quiet` after the last packet that matters.
    pub async fn pump_until_signal_quiet(
        &mut self,
        quiet: Duration,
        max: Duration,
        signal: &mut dyn FnMut(&Captured) -> bool,
    ) -> Result<bool> {
        let deadline = tokio::time::Instant::now() + max;
        let mut last_signal: Option<(i32, String)> = None;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                self.last_settle_signal = last_signal;
                return Ok(false);
            }
            let window = quiet.min(deadline - now);
            // Only the packets added since the last check are looked at.
            let mut checked = self.mark();
            let version = self.trace.version;
            let busy = self
                .pump_until(window, &mut |t| {
                    let new = t.packets.get(checked..).unwrap_or_default();
                    checked = t.packets.len();
                    let hit = new.iter().find(|p| signal(p));
                    if let Some(p) = hit {
                        last_signal = Some((p.id, p.name_for(version).to_owned()));
                    }
                    hit.is_some()
                })
                .await?;
            if !busy {
                if window < quiet {
                    self.last_settle_signal = last_signal;
                    return Ok(false);
                }
                return Ok(true);
            }
        }
    }

    /// Records the arrival time of every packet appended to the trace since the last call.
    fn stamp(&mut self) {
        let now = std::time::Instant::now();
        self.arrivals.resize(self.trace.packets.len(), now);
    }

    /// When packet `index` of the trace (see [`Session::mark`]) was received, if it was
    /// received by this session.
    pub fn arrival(&self, index: usize) -> Option<std::time::Instant> {
        self.arrivals.get(index).copied()
    }

    /// The current length of the trace: pass it to the `*_since` readers of [`JoinTrace`] to
    /// see only what arrives after this point.
    pub fn mark(&self) -> usize {
        self.trace.packets.len()
    }

    /// Reads and answers every packet that is already waiting, until none arrives at once
    /// (bounded by [`COMMAND_DRAIN_MAX`]): a real client's network thread answers a queued
    /// teleport confirmation before any later command goes out, while a pumped session can
    /// leave it behind a backlog of chunk and entity packets until after the next command
    /// was sent. Only packets already in flight are read; nothing waits for future ones.
    async fn drain_available(&mut self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + COMMAND_DRAIN_MAX;
        loop {
            if tokio::time::Instant::now() >= deadline {
                return Ok(());
            }
            let read = tokio::time::timeout(Duration::from_millis(1), self.client.read()).await;
            let (id, body) = match read {
                Err(_) => return Ok(()),
                Ok(Err(error)) if is_read_timeout(&error) => return Ok(()),
                Ok(Err(error)) => return Err(error),
                Ok(Ok(packet)) => packet,
            };
            let answered = self
                .responder
                .answer(&mut self.client, &mut self.trace, id, body)
                .await;
            self.stamp();
            answered?;
        }
    }

    /// Sends `chat_command` (unsigned). A leading `/` is removed, as the vanilla client does.
    /// Packets already waiting are answered first (`Session::drain_available`), as a real
    /// client would have answered them before the command was typed.
    pub async fn send_command(&mut self, command: &str) -> Result<()> {
        self.drain_available().await?;
        let command = command.strip_prefix('/').unwrap_or(command);
        self.client
            .send(&ChatCommand {
                command: BoundedString(command.to_owned()),
            })
            .await
    }

    /// Sends `chat_command_signed` with no argument signatures, salt 0, the current time and an
    /// empty last-seen update (what a client without a chat session would send for a command
    /// with `message` arguments). A leading `/` is removed.
    pub async fn send_signed_command(&mut self, command: &str) -> Result<()> {
        self.drain_available().await?;
        let command = command.strip_prefix('/').unwrap_or(command);
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        self.client
            .send(&ChatCommandSigned {
                command: BoundedString(command.to_owned()),
                timestamp,
                salt: 0,
                argument_signatures: ArgumentSignatures::default(),
                last_seen: LastSeenUpdate {
                    offset: VarInt(0),
                    acknowledged: plank_protocol::types::FixedBitSet::default(),
                    checksum: 0,
                },
            })
            .await
    }

    /// Sends `chat_command`, reads until a `system_chat` answered it and the server is then
    /// quiet for [`COMMAND_QUIET`] (each at most 10 s), and returns the `system_chat` messages
    /// that arrived meanwhile. Any `system_chat` after the command counts as its answer: the
    /// protocol does not tie one to the other.
    ///
    /// # Errors
    /// Fails when no `system_chat` arrives. A server that then keeps sending past the limit
    /// is reported on standard error: the answer has shown that the command was read. A
    /// command that may answer nothing (`/me`, a game
    /// mode the player already has, feedback switched off) goes through
    /// [`Session::run_unanswered_command`].
    pub async fn run_command(&mut self, command: &str) -> Result<Vec<SystemMessage>> {
        let mark = self.mark();
        self.send_command(command).await?;
        // Sending answers what was already waiting; an answer to this command comes later.
        let mut checked = self.mark();
        let version = self.trace.version;
        let answered = self
            .pump_until(COMMAND_MAX_WAIT, &mut |t| {
                let new = t.packets.get(checked..).unwrap_or_default();
                checked = t.packets.len();
                new.iter()
                    .any(|p| p.name_for(version) == "minecraft:system_chat")
            })
            .await?;
        if !answered {
            bail!("no system_chat within {COMMAND_MAX_WAIT:?} after `/{command}`");
        }
        if !self
            .pump_until_quiet(COMMAND_QUIET, COMMAND_MAX_WAIT)
            .await?
        {
            eprintln!("still receiving {COMMAND_MAX_WAIT:?} after the answer to `/{command}`");
        }
        self.trace.system_chats_since(mark)
    }

    /// [`Session::run_command`] for a command that may answer nothing: reads until the server
    /// is quiet for [`COMMAND_QUIET`] (at most 10 s). Nothing shows that the server has read
    /// the command when this returns.
    pub async fn run_unanswered_command(&mut self, command: &str) -> Result<Vec<SystemMessage>> {
        let mark = self.mark();
        self.send_command(command).await?;
        self.pump_until_quiet(COMMAND_QUIET, COMMAND_MAX_WAIT)
            .await?;
        self.trace.system_chats_since(mark)
    }

    /// Presses the death screen's respawn button (`client_command` `PERFORM_RESPAWN`, for a
    /// session that called [`Session::stay_dead`] before it died) and reads until the
    /// `respawn` packet arrived.
    ///
    /// # Errors
    /// Fails when none arrives within `timeout`.
    pub async fn press_respawn(&mut self, timeout: Duration) -> Result<()> {
        let mark = self.mark();
        self.client
            .send(&ClientCommand {
                action: ClientCommandAction::PerformRespawn,
            })
            .await?;
        let version = self.trace.version;
        let back = self
            .pump_until(timeout, &mut |t| {
                t.packets
                    .get(mark..)
                    .unwrap_or_default()
                    .iter()
                    .any(|p| p.name_for(version) == "minecraft:respawn")
            })
            .await?;
        if !back {
            bail!("no respawn packet within {timeout:?}");
        }
        Ok(())
    }

    /// Sends a `command_suggestion` request for `text` (typed in chat, so usually starting with
    /// `/`) and returns its id, without waiting.
    pub async fn request_suggestions(&mut self, text: &str) -> Result<i32> {
        let id = self.next_suggestion_id;
        self.next_suggestion_id += 1;
        self.client
            .send(&CommandSuggestion {
                id: VarInt(id),
                command: BoundedString(text.to_owned()),
            })
            .await?;
        Ok(id)
    }

    /// Requests suggestions for `text` and waits up to `timeout` for the answer with the same
    /// id. `None` means no answer arrived (Paper sends none when there is nothing to suggest).
    pub async fn suggest(
        &mut self,
        text: &str,
        timeout: Duration,
    ) -> Result<Option<CommandSuggestions>> {
        let mark = self.mark();
        let id = self.request_suggestions(text).await?;
        let answer = ids::play::clientbound::COMMAND_SUGGESTIONS;
        let mut found = None;
        self.pump_until(timeout, &mut |t| {
            found = t
                .play_since(mark, answer)
                .find(|p| first_varint(&p.body) == Some(id))
                .cloned();
            found.is_some()
        })
        .await?;
        found
            .map(|p| decode(&p).context("decoding command_suggestions"))
            .transpose()
    }

    /// Moves to `(x, y, z)` in one client tick: one `move_player_pos` (on ground) and
    /// `client_tick_end`.
    ///
    /// Servers ignore movement until the client is loaded and while a teleport is
    /// unconfirmed, so this first reads until the spawn teleport was confirmed and
    /// `player_loaded` was sent. Servers correct a move of more than 10 blocks in one tick
    /// ("moved too quickly"); [`Session::walk_to`] goes farther.
    pub async fn move_to(&mut self, x: f64, y: f64, z: f64) -> Result<()> {
        self.wait_ready().await?;
        self.move_tick(x, y, z).await
    }

    /// Walks to `(x, y, z)` on the ground in steps of at most [`WALK_STEP`] blocks, one per
    /// client tick and [`WALK_PACE`] apart, so no step is "moved too quickly". When the
    /// server corrects a step anyway (a stalled tick can bunch steps together), the walk
    /// continues from the corrected position once the correction is confirmed. Standing at
    /// the target already returns at once, reading nothing.
    pub async fn walk_to(&mut self, x: f64, y: f64, z: f64) -> Result<()> {
        if self.responder.position == Some([x, y, z]) {
            return Ok(());
        }
        self.wait_ready().await?;
        let target = [x, y, z];
        for _ in 0..MAX_WALK_STEPS {
            let from = self.responder.position.unwrap_or(target);
            #[allow(clippy::float_cmp, reason = "the target is copied, not computed")]
            if from == target {
                self.pump_for(WALK_SETTLE).await?;
                if self.responder.position == Some(target) {
                    return Ok(());
                }
                continue;
            }
            let [sx, sy, sz] = walk_step(from, target);
            self.move_tick(sx, sy, sz).await?;
            self.pump_for(WALK_PACE).await?;
        }
        bail!("did not reach ({x}, {y}, {z}) within {MAX_WALK_STEPS} steps")
    }

    /// Sends one client tick of movement: `move_player_pos` (on ground) and
    /// `client_tick_end`, without waiting for anything.
    pub async fn move_tick(&mut self, x: f64, y: f64, z: f64) -> Result<()> {
        self.client
            .send(&play::MovePlayerPos {
                x,
                y,
                z,
                flags: play::move_flags::ON_GROUND,
            })
            .await?;
        self.client.send(&play::ClientTickEnd).await?;
        self.responder.position = Some([x, y, z]);
        Ok(())
    }

    /// Reads until a teleport was confirmed and `player_loaded` was sent, the earliest a
    /// server accepts movement.
    pub async fn wait_ready(&mut self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + TELEPORT_TIMEOUT;
        while !(self.responder.confirmed_teleport && self.responder.player_loaded) {
            if tokio::time::Instant::now() >= deadline {
                bail!("no confirmed teleport and player_loaded within {TELEPORT_TIMEOUT:?}");
            }
            self.pump_for(Duration::from_millis(20)).await?;
        }
        Ok(())
    }

    /// Sends any serverbound play packet as is (for tests of invalid or unusual input).
    pub async fn send<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
        self.client.send(packet).await
    }

    /// Sends serverbound play packets in one socket write, so the server nearly always handles
    /// them in the same tick (for bursts such as a drop limit).
    pub async fn send_batch<P: Packet + Encode>(&mut self, packets: &[P]) -> Result<()> {
        self.client.send_batch(packets).await
    }

    /// Sends two serverbound play packets of different kinds in one socket write.
    pub(crate) async fn send_two<A: Packet + Encode, B: Packet + Encode>(
        &mut self,
        first: &A,
        second: &B,
    ) -> Result<()> {
        self.client.send_two(first, second).await
    }

    /// Where the client stands: the last teleport received or the last move sent.
    pub fn position(&self) -> Option<[f64; 3]> {
        self.responder.position
    }

    /// Quits: half-closes the connection like a vanilla client and waits until the server
    /// closed its side, so the server has seen the quit (and will save the player). Returns
    /// everything received.
    pub async fn disconnect(mut self) -> Result<JoinTrace> {
        self.client.close(&mut self.trace, CLOSE_TIMEOUT).await?;
        Ok(self.trace)
    }

    /// Sends a play packet given as its id and body bytes (for packets `plank-protocol` does
    /// not model yet, such as `chat` or `client_tick_end`).
    pub async fn send_raw(&mut self, id: i32, body: &[u8]) -> Result<()> {
        self.client.send_raw(id, body).await
    }

    /// Everything received so far (login and configuration included).
    pub fn trace(&self) -> &JoinTrace {
        &self.trace
    }

    /// Whether the client confirmed at least one server teleport (`player_position`).
    pub fn teleport_confirmed(&self) -> bool {
        self.responder.confirmed_teleport
    }

    /// The chunk positions received so far.
    pub fn chunk_positions(&self) -> BTreeSet<(i32, i32)> {
        chunk_positions(&self.trace)
    }
}

/// The positions of every `level_chunk_with_light` in `trace`, read from the first eight
/// body bytes without decoding the rest.
pub fn chunk_positions(trace: &JoinTrace) -> BTreeSet<(i32, i32)> {
    trace
        .in_state(State::Play)
        .filter(|p| p.name_for(trace.version) == "minecraft:level_chunk_with_light")
        .filter_map(|p| {
            let x = p.body.get(0..4)?.try_into().ok()?;
            let z = p.body.get(4..8)?.try_into().ok()?;
            Some((i32::from_be_bytes(x), i32::from_be_bytes(z)))
        })
        .collect()
}

/// The leading `VarInt` of a body (the request id of `command_suggestions`).
fn first_varint(body: &[u8]) -> Option<i32> {
    let mut input = body;
    VarInt::decode(&mut input).ok().map(|v| v.0)
}

/// Whether an error is the client's own read timeout (no packet for 20 s).
fn is_read_timeout(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(<dyn std::error::Error>::is::<tokio::time::error::Elapsed>)
}

/// Decodes a captured body as `T`, requiring every byte to be consumed.
pub fn decode<T: Decode>(packet: &Captured) -> Result<T> {
    Ok(decode_exact(&packet.body)?)
}

/// Decodes a captured packet as `version` encodes it, for packets whose wire form differs by
/// version (the play `login` and `respawn` spawn info, which lost two fields in 26.4).
pub fn decode_in<T: Decode>(version: plank_data::GameVersion, packet: &Captured) -> Result<T> {
    plank_protocol::types::with_stack_decode_version(Some(version), || decode(packet))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use plank_nbt::{Compound, Tag};
    use plank_protocol::crypto::{Cfb8, PlayerKey, ServerKey, verify_sha1};
    use plank_protocol::packets::login::{
        CustomQuery, CustomQueryAnswer, EncryptionRequest, Key, LoginCompression, LoginFinished,
    };
    use plank_protocol::packets::play::{
        ChatTypeBound, FilterMask, PackedSignature, PlayerChat, SignedMessageBody,
    };
    use plank_protocol::text::JsonText;
    use plank_protocol::types::{BoundedRawBytes, ByteArray, FixedBitSet, VarInt};
    use plank_types::text::TextComponent;
    use plank_types::{GameProfile, Identifier, ProfileProperty};
    use tokio::net::TcpListener;

    use super::*;
    use crate::harness::start_plank;
    use plank_protocol::encode_packet;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn compound(entries: Vec<(&str, Tag)>) -> Tag {
        let mut c = Compound::new();
        for (key, value) in entries {
            c.insert(key.to_owned(), value);
        }
        Tag::Compound(c)
    }

    #[test]
    fn plain_text_of_components() {
        assert_eq!(plain_text(&Tag::String("bye".into())), "bye");
        let nested = compound(vec![
            ("text", Tag::String("a".into())),
            ("color", Tag::String("red".into())),
            (
                "extra",
                Tag::List(vec![
                    Tag::String("b".into()),
                    compound(vec![(
                        "translate",
                        Tag::String("multiplayer.disconnect.duplicate_login".into()),
                    )]),
                ]),
            ),
        ]);
        assert_eq!(
            plain_text(&nested),
            "abmultiplayer.disconnect.duplicate_login"
        );
        let with_args = compound(vec![
            ("translate", Tag::String("k".into())),
            (
                "with",
                Tag::List(vec![Tag::String("x".into()), Tag::String("y".into())]),
            ),
        ]);
        assert_eq!(plain_text(&with_args), "k[x, y]");
    }

    #[test]
    fn kicked_reads_a_disconnect_body() {
        let mut body = Vec::new();
        plank_nbt::write_network(&Tag::String("Unavailable".into()), &mut body).unwrap();
        let kicked = Kicked::from_body(State::Play, &body);
        assert_eq!(kicked.reason, "Unavailable");
        assert_eq!(kicked.component, Some(Tag::String("Unavailable".into())));
        assert_eq!(kicked.to_string(), "kicked during Play: Unavailable");
        let error = anyhow::Error::from(kicked.clone());
        assert_eq!(error.downcast_ref::<Kicked>(), Some(&kicked));

        let garbage = Kicked::from_body(State::Configuration, &[0xFF, 0x01]);
        assert_eq!(garbage.reason, "<undecodable reason>");
        assert_eq!(garbage.component, None);
    }

    #[test]
    fn chunk_positions_read_the_body_prefix() {
        let mut body = (-3i32).to_be_bytes().to_vec();
        body.extend_from_slice(&20i32.to_be_bytes());
        body.push(7);
        let chunk = ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT;
        let trace = JoinTrace {
            packets: vec![
                Captured {
                    state: State::Play,
                    id: chunk,
                    body,
                    version: plank_data::GameVersion::V26_3,
                },
                Captured {
                    state: State::Play,
                    id: chunk,
                    body: vec![0; 7],
                    version: plank_data::GameVersion::V26_3,
                },
                Captured {
                    state: State::Configuration,
                    id: chunk,
                    body: vec![0; 8],
                    version: plank_data::GameVersion::V26_3,
                },
            ],
            version: plank_data::GameVersion::V26_3,
            uuid: None,
            chunks: 2,
        };
        assert_eq!(chunk_positions(&trace), BTreeSet::from([(-3, 20)]));
    }

    fn play(id: i32, body: Vec<u8>) -> Captured {
        Captured {
            state: State::Play,
            id,
            body,
            version: plank_data::GameVersion::V26_3,
        }
    }

    #[test]
    fn command_readers_decode_the_trace() {
        use ids::play::clientbound as cb;
        let mut login = 7i32.to_be_bytes().to_vec();
        login.push(0);
        let mut chat = Vec::new();
        plank_nbt::write_network(&Tag::String("hi".into()), &mut chat).unwrap();
        chat.push(1);
        let trace = JoinTrace {
            packets: vec![
                play(cb::LOGIN, login),
                play(cb::ENTITY_EVENT, vec![0, 0, 0, 7, 24]),
                play(cb::ENTITY_EVENT, vec![0, 0, 0, 9, 28]),
                play(cb::SYSTEM_CHAT, chat),
                play(cb::ENTITY_EVENT, vec![0, 0, 0, 7, 26]),
                play(
                    cb::TICKING_STATE,
                    [20f32.to_be_bytes().to_vec(), vec![1]].concat(),
                ),
                play(cb::TICKING_STEP, vec![5]),
                play(cb::COMMAND_SUGGESTIONS, vec![3, 1, 0, 0]),
            ],
            version: plank_data::GameVersion::V26_3,
            uuid: None,
            chunks: 0,
        };
        assert_eq!(trace.own_entity_id(), Some(7));
        assert_eq!(trace.permission_level().unwrap(), Some(2));
        assert_eq!(trace.entity_events().unwrap().len(), 3);
        let chats = trace.system_chats_since(2).unwrap();
        assert_eq!(chats.len(), 1);
        assert!(chats[0].overlay);
        assert_eq!(chats[0].plain(), "hi");
        assert!(trace.system_chats_since(4).unwrap().is_empty());
        assert_eq!(
            trace.ticking_states().unwrap(),
            [TickingState {
                tick_rate: 20.0,
                frozen: true
            }]
        );
        assert_eq!(trace.ticking_steps().unwrap()[0].steps, VarInt(5));
        assert_eq!(trace.suggestions_for(3).unwrap().unwrap().start, VarInt(1));
        assert!(trace.suggestions_for(4).unwrap().is_none());
        assert!(trace.last_commands().unwrap().is_none());
        assert!(trace.disconnect().is_none());
        assert_eq!(first_varint(&[0x80, 0x01]), Some(128));
    }

    #[test]
    fn system_messages_and_login_refusals() {
        let mut body = Vec::new();
        let component = compound(vec![("translate", Tag::String("k".into()))]);
        plank_nbt::write_network(&component, &mut body).unwrap();
        body.push(0);
        let message = SystemMessage::from_body(&body).unwrap();
        assert_eq!(message.translate_key(), Some("k"));
        assert!(!message.overlay);
        body.push(0);
        assert!(SystemMessage::from_body(&body).is_err());

        let mut login = Vec::new();
        plank_protocol::types::write_string(
            r#"{"text":"You are not whitelisted on this server!"}"#,
            32767,
            &mut login,
        )
        .unwrap();
        let kicked = Kicked::from_login_body(&login);
        assert_eq!(kicked.state, State::Login);
        assert_eq!(kicked.reason, "You are not whitelisted on this server!");
        assert!(kicked.json.unwrap().contains("whitelisted"));
    }

    #[test]
    fn chat_signing_payload_has_the_documented_order() {
        let sender = Uuid::from_u128(0x0011_2233_4455_6677_8899_aabb_ccdd_eeff);
        let session = Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
        let last_seen = [MessageSignature(Box::new([7u8; 256]))];
        let payload =
            chat_signing_payload(sender, session, 3, -7, 1_700_000_000_999, "hi", &last_seen);

        let mut expected = Vec::new();
        expected.extend_from_slice(&1i32.to_be_bytes());
        expected.extend_from_slice(sender.as_bytes());
        expected.extend_from_slice(session.as_bytes());
        expected.extend_from_slice(&3i32.to_be_bytes());
        expected.extend_from_slice(&(-7i64).to_be_bytes());
        expected.extend_from_slice(&1_700_000_000i64.to_be_bytes());
        expected.extend_from_slice(&2i32.to_be_bytes());
        expected.extend_from_slice(b"hi");
        expected.extend_from_slice(&1i32.to_be_bytes());
        expected.extend_from_slice(&[7u8; 256]);
        assert_eq!(payload, expected);
    }

    #[test]
    fn signed_chat_verifies_with_the_player_key() {
        let signer = ChatSigner::fixture();
        assert_eq!(signer.public_der().len(), 294);
        let sender = Uuid::from_u128(0xC0DE_0001);
        let session = Uuid::from_u128(0xC0DE_0002);
        let chat = signer
            .signed_chat(sender, session, 0, "hello", 1_700_000_000_999, 42)
            .expect("sign chat");
        let signature = chat
            .signature
            .as_ref()
            .expect("signed chat has a signature");
        let payload = chat_signing_payload(sender, session, 0, 42, 1_700_000_000_999, "hello", &[]);
        let key = PlayerKey::parse(signer.public_der()).expect("player public key");
        assert!(key.verify_sha256(&payload, signature.0.as_slice()));
        assert!(!key.verify_sha256(b"tampered", signature.0.as_slice()));
        assert_eq!(chat.message.0, "hello");
        assert_eq!(chat.timestamp, 1_700_000_000_999);
        let packet = encode_packet(&chat).expect("encode chat");
        let (id, body) = split_packet_id(&packet).expect("split chat");
        assert_eq!(id, ids::play::serverbound::CHAT);
        let decoded: Chat = decode_exact(body).expect("decode chat");
        assert_eq!(decoded, chat);
    }

    #[test]
    fn signed_chat_with_last_seen_encodes_a_coherent_update() {
        let signer = ChatSigner::fixture();
        let sender = Uuid::from_u128(0xC0DE_0010);
        let session = Uuid::from_u128(0xC0DE_0011);
        let acknowledged = MessageSignature(Box::new([0x5A; 256]));
        let update = LastSeenUpdate {
            offset: VarInt(0),
            acknowledged: FixedBitSet([0b0000_0001, 0, 0]),
            checksum: last_seen_checksum(std::slice::from_ref(&acknowledged)),
        };
        let chat = signer
            .signed_chat_with_last_seen(
                sender,
                session,
                1,
                "second",
                1_700_000_001_000,
                9,
                std::slice::from_ref(&acknowledged),
                update,
            )
            .expect("sign second chat");
        assert_eq!(chat.last_seen, update);
        let payload = chat_signing_payload(
            sender,
            session,
            1,
            9,
            1_700_000_001_000,
            "second",
            std::slice::from_ref(&acknowledged),
        );
        let signature = chat.signature.as_ref().expect("signed chat");
        let key = PlayerKey::parse(signer.public_der()).expect("player key");
        assert!(key.verify_sha256(&payload, signature.0.as_slice()));

        let packet = encode_packet(&chat).expect("encode chat");
        let (id, body) = split_packet_id(&packet).expect("split chat");
        assert_eq!(id, ids::play::serverbound::CHAT);
        let decoded: Chat = decode_exact(body).expect("decode chat");
        assert_eq!(
            decoded.last_seen, update,
            "the wire keeps the acknowledgement"
        );
        assert_eq!(decoded.signature, chat.signature);
    }

    /// Two messages: the second signs the first signature and acknowledges it with the matching
    /// offset/bit/checksum; the clientbound packet can carry that signature as full or packed.
    #[test]
    fn multi_message_last_seen_covers_full_and_packed_forms() {
        let signer = ChatSigner::fixture();
        let sender = Uuid::from_u128(0xC0DE_0020);
        let session = Uuid::from_u128(0xC0DE_0021);
        let first = signer
            .signed_chat(sender, session, 0, "first", 1_700_000_000_000, 1)
            .expect("sign first chat");
        let first_signature = first.signature.clone().expect("first signature");
        let update = LastSeenUpdate {
            offset: VarInt(0),
            acknowledged: FixedBitSet([0b0000_0001, 0, 0]),
            checksum: last_seen_checksum(std::slice::from_ref(&first_signature)),
        };
        let second = signer
            .signed_chat_with_last_seen(
                sender,
                session,
                1,
                "second",
                1_700_000_001_000,
                2,
                std::slice::from_ref(&first_signature),
                update,
            )
            .expect("sign second chat");
        let payload = chat_signing_payload(
            sender,
            session,
            1,
            2,
            1_700_000_001_000,
            "second",
            std::slice::from_ref(&first_signature),
        );
        let key = PlayerKey::parse(signer.public_der()).expect("player key");
        assert!(key.verify_sha256(
            &payload,
            second.signature.as_ref().expect("second sig").0.as_slice()
        ));

        let body = |last_seen| SignedMessageBody {
            content: "first".to_owned(),
            timestamp: 1_700_000_000_000,
            salt: 1,
            last_seen,
        };
        let chat_type = ChatTypeBound {
            chat_type: 0,
            name: TextComponent::text("Bot"),
            target_name: None,
        };
        for (last_seen, expected) in [
            (
                vec![PackedSignature::Full(first_signature.clone())],
                PackedSignature::Full(first_signature.clone()),
            ),
            (vec![PackedSignature::Id(0)], PackedSignature::Id(0)),
        ] {
            let packet = PlayerChat {
                global_index: VarInt(0),
                sender,
                index: VarInt(0),
                signature: Some(first_signature.clone()),
                body: body(last_seen),
                unsigned_content: None,
                filter_mask: FilterMask::PassThrough,
                chat_type: chat_type.clone(),
            };
            let encoded = encode_packet(&packet).expect("encode player_chat");
            let (id, encoded_body) = split_packet_id(&encoded).expect("split player_chat");
            assert_eq!(id, plank_protocol::ids::play::clientbound::PLAYER_CHAT);
            let decoded: PlayerChat = decode_exact(encoded_body).expect("decode player_chat");
            assert_eq!(decoded.body.last_seen, [expected]);
        }
    }

    fn last_seen_checksum(signatures: &[MessageSignature]) -> i8 {
        let mut checksum = 1i32;
        for signature in signatures {
            let mut hash = 1i32;
            for byte in signature.0.as_slice() {
                hash = hash
                    .wrapping_mul(31)
                    .wrapping_add(i32::from(i8::from_ne_bytes([*byte])));
            }
            checksum = checksum.wrapping_mul(31).wrapping_add(hash);
        }
        let low = u8::try_from(checksum & 0xFF).expect("low byte");
        i8::from_ne_bytes([if low == 0 { 1 } else { low }])
    }

    #[test]
    fn login_observation_debug_redacts_the_bungee_suffix() {
        let observation = LoginObservation {
            server_hash: "hash".to_owned(),
            server_id: "id".to_owned(),
            public_key_len: 162,
            handshake_host: "example.test\0marker-ip\0marker-uuid\0marker-props".to_owned(),
        };
        let rendered = format!("{observation:?}");
        assert!(rendered.contains("example.test"));
        assert!(!rendered.contains("marker"));
        assert_eq!(
            observation.handshake_host, "example.test\0marker-ip\0marker-uuid\0marker-props",
            "the callback keeps access to the full host"
        );
    }

    #[test]
    fn chat_session_update_carries_the_player_and_services_signature() {
        let signer = ChatSigner::fixture();
        let player = Uuid::from_u128(0xC0DE_0003);
        let session = Uuid::from_u128(0xC0DE_0004);
        let expires = 1_700_000_000_000i64;
        let services = crate::auth_server::FakeServices::profile_key_signature(
            player,
            expires,
            signer.public_der(),
        )
        .expect("sign the profile key");
        let update = signer.session_update(session, expires, &services);
        assert_eq!(update.0.session_id, session);
        assert_eq!(update.0.public_key.expires_at, expires);
        assert_eq!(update.0.public_key.key.0, signer.public_der());
        assert_eq!(update.0.public_key.key_signature.0, services);
        assert_eq!(services.len(), 512);
        let payload = crate::auth_server::FakeServices::profile_key_payload(
            player,
            expires,
            signer.public_der(),
        );
        assert!(verify_sha1(
            &crate::auth_server::FakeServices::services_key_der(),
            &payload,
            &services
        ));
        let packet = encode_packet(&update).expect("encode session update");
        let (id, body) = split_packet_id(&packet).expect("split session update");
        assert_eq!(id, ids::play::serverbound::CHAT_SESSION_UPDATE);
        let decoded: ChatSessionUpdate = decode_exact(body).expect("decode session update");
        assert_eq!(decoded, update);
    }

    /// `Session` against Plank in-process: join, wait for the spawn chunks, walk so new chunks
    /// arrive, then quit; the server must see the quit (status drops back to 0 players).
    #[test]
    fn session_joins_moves_and_disconnects() {
        let server = start_plank(Some(256)).unwrap();
        let addr = server.local_addr();
        let result = runtime().block_on(async {
            let mut session = Session::join(addr, "SessionE").await?;
            let login = ids::play::clientbound::LOGIN;
            anyhow::ensure!(session.trace().first(State::Play, login).is_some());
            session.wait_chunks(49, Duration::from_secs(60)).await?;
            anyhow::ensure!(session.trace().chunks >= 49);
            anyhow::ensure!(!session.chunk_positions().contains(&(20, 0)));

            session.walk_to(320.5, -60.0, 0.5).await?;
            anyhow::ensure!(session.teleport_confirmed());
            let moved = session
                .pump_until(Duration::from_secs(60), &mut |t| {
                    chunk_positions(t).contains(&(20, 0))
                })
                .await?;
            anyhow::ensure!(moved, "chunk (20, 0) never arrived after moving");

            let status = TestClient::status(addr).await?;
            anyhow::ensure!(status.json["players"]["online"] == 1, "{}", status.json);

            let trace = session.disconnect().await?;
            // The quit reaches the game thread shortly after the connection closed.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            loop {
                let status = TestClient::status(addr).await?;
                if status.json["players"]["online"] == 0 {
                    break;
                }
                anyhow::ensure!(
                    tokio::time::Instant::now() < deadline,
                    "player still online after disconnect"
                );
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(trace)
        });
        server.shutdown();
        let trace = result.unwrap();
        assert!(trace.chunks > 49);
        assert_eq!(trace.uuid, Some(plank_types::offline_uuid("SessionE")));
    }

    /// A `TestClient::join` still behaves as before the shared responder: it reaches the
    /// requested chunk count.
    #[test]
    fn one_shot_join_still_works() {
        let server = start_plank(None).unwrap();
        let trace = runtime()
            .block_on(TestClient::join(server.local_addr(), "OneShotE", 49))
            .unwrap();
        server.shutdown();
        assert!(trace.chunks >= 49);
    }

    /// What a client of `version` in `state` reads when a server sends `packets` as they go
    /// on that version's wire.
    async fn read_as(
        version: plank_data::GameVersion,
        state: State,
        packets: Vec<Vec<u8>>,
    ) -> Result<Vec<(i32, Vec<u8>)>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let mut client = TestClient::connect(listener.local_addr()?).await?;
        client.version = version;
        client.adapter = VersionAdapter::new(version);
        client.state = state;
        let (mut server, _) = listener.accept().await?;
        let mut frames = Vec::new();
        let encoder = FrameEncoder::new();
        for packet in &packets {
            encoder.encode(packet, &mut frames)?;
        }
        server.write_all(&frames).await?;
        let mut read = Vec::new();
        for _ in &packets {
            read.push(client.read().await?);
        }
        Ok(read)
    }

    const VERSIONS: [plank_data::GameVersion; 2] = plank_data::game_version::ALL;

    #[test]
    fn every_clientbound_packet_keeps_its_name_in_the_trace() {
        let canonical = version_ids::table("26.3", "play", "clientbound").unwrap();
        assert!(canonical.id_of("minecraft:explode").is_some());
        for version in VERSIONS {
            for state in [State::Login, State::Configuration, State::Play] {
                let state_name = plank_protocol::version::state_name(state);
                let wire = version_ids::table(version.family(), state_name, "clientbound").unwrap();
                let old = version_ids::table("26.3", state_name, "clientbound").unwrap();
                let packets = wire
                    .packets
                    .iter()
                    .map(|(_, id)| {
                        let mut packet = Vec::new();
                        VarInt(*id).encode(&mut packet).unwrap();
                        packet
                    })
                    .collect();
                let read = runtime()
                    .block_on(read_as(version, state, packets))
                    .unwrap();
                for ((name, _), (id, body)) in wire.packets.iter().zip(read) {
                    let captured = Captured {
                        state,
                        id,
                        body,
                        version,
                    };
                    assert_eq!(captured.name(), *name, "{version} {state_name}");
                    // The number the trace readers match on: 26.3's, for every packet 26.3 has.
                    if let Some(old) = old.id_of(name) {
                        assert_eq!(id, old, "{version} {state_name} {name}");
                    }
                }
            }
        }
    }

    /// The canonical entity packets as a `version` session reads them.
    fn entity_packets(version: plank_data::GameVersion) -> Vec<Captured> {
        use plank_protocol::packets::play::entity::{EquipmentEntry, SetEquipment};
        use plank_protocol::packets::play::{
            AddEntityMotion, Explode, RemoveEntities, SetEntityMotion, SetPassengers,
        };
        use plank_protocol::types::{EncodedStack, LpVec3};
        use plank_types::Vec3;

        plank_app::install_protocol_hooks();
        crate::stacks::install();
        let explode = Explode {
            center: Vec3::new(1.0, -60.0, 2.0),
            radius: 4.0,
            block_count: 7,
            player_knockback: None,
            explosion_particle: Some(plank_protocol::packets::play::ParticleOptions::EXPLOSION),
            explosion_sound: Some(plank_protocol::packets::play::SoundEventRef::Registry(1)),
            block_particles: Explode::default_block_particles().to_vec(),
            play_sound: true,
        };
        let mut packets = vec![
            encode_packet(&SetPassengers {
                vehicle: VarInt(7),
                passengers: vec![VarInt(8)],
            })
            .unwrap(),
            encode_packet(&SetEntityMotion {
                entity_id: VarInt(7),
                velocity: LpVec3(Vec3::new(1.0, 0.0, 0.0)),
            })
            .unwrap(),
            encode_packet(&SetEquipment {
                entity_id: VarInt(7),
                entries: vec![EquipmentEntry {
                    slot: 0,
                    stack: EncodedStack::EMPTY,
                }],
            })
            .unwrap(),
            encode_packet(&RemoveEntities {
                entity_ids: vec![VarInt(7), VarInt(8)],
            })
            .unwrap(),
            encode_packet(&explode).unwrap(),
        ];
        if version == plank_data::GameVersion::V26_4 {
            packets.push(
                encode_packet(&AddEntityMotion {
                    entity_id: VarInt(7),
                    impulse: LpVec3(Vec3::new(0.0, 1.0, 0.0)),
                })
                .unwrap(),
            );
        }
        let adapter = VersionAdapter::new(version);
        let wire = packets
            .iter()
            .map(|packet| adapter.clientbound(State::Play, packet).unwrap())
            .collect();
        runtime()
            .block_on(async {
                let mut trace = JoinTrace {
                    version,
                    ..JoinTrace::default()
                };
                let read = read_as(version, State::Play, wire).await?;
                let listener = TcpListener::bind("127.0.0.1:0").await?;
                let mut client = TestClient::connect(listener.local_addr()?).await?;
                client.version = version;
                client.state = State::Play;
                let mut responder = Responder::default();
                for (id, body) in read {
                    responder.answer(&mut client, &mut trace, id, body).await?;
                }
                anyhow::Ok(trace.packets)
            })
            .unwrap()
    }

    #[test]
    fn combat_trace_renders_entity_packets_of_both_versions() {
        use crate::combat_cases::{Names, render_packet_with};
        use plank_protocol::ids_26_3::play::clientbound as cb;

        for version in VERSIONS {
            let lines: Vec<String> = entity_packets(version)
                .iter()
                .filter_map(|p| {
                    render_packet_with(p, &Names::default(), &[cb::SET_PASSENGERS, cb::EXPLODE])
                })
                .collect();
            let mut expected = vec![
                "minecraft:set_passengers (3 bytes)",
                "motion #7 (",
                "equipment #7",
                "remove",
                "explode at (1, -60, 2) r 4 blocks 7 knockback - sound ",
            ];
            if version == plank_data::GameVersion::V26_4 {
                expected.push("add_entity_motion #7 (");
            }
            assert_lines(&lines, &expected, version);
        }
    }

    #[test]
    fn tick_trace_renders_entity_packets_of_both_versions() {
        use crate::tick_cases::{
            EntityLabels, EntityRender, RenderExtras, RenderOptions, render_full,
        };

        for version in VERSIONS {
            let lines = render_full(
                &entity_packets(version),
                RenderOptions::default(),
                RenderExtras::default(),
                EntityRender {
                    entities: true,
                    motion: true,
                    projectiles: true,
                    ..EntityRender::default()
                },
                &mut EntityLabels::default(),
            );
            // `set_passengers` is not a tick trace line; the suites that compare it read it.
            let mut expected = vec![
                "motion ",
                "equipment ",
                "remove [",
                "explode at (1, -60, 2) r 4 blocks 7 knockback - ",
            ];
            if version == plank_data::GameVersion::V26_4 {
                expected.push("add_entity_motion ");
            }
            assert_lines(&lines, &expected, version);
        }
    }

    /// Each line starts as expected and none is a body the reader could not decode.
    fn assert_lines(lines: &[String], expected: &[&str], version: plank_data::GameVersion) {
        assert_eq!(lines.len(), expected.len(), "{version}: {lines:#?}");
        for (line, start) in lines.iter().zip(expected) {
            assert!(line.starts_with(start), "{version}: {line} / {lines:#?}");
            assert!(!line.contains("undecodable"), "{version}: {line}");
        }
    }

    /// The server half of the loopback mock tests: the same framing and CFB8 primitives, but
    /// with its own (deliberately simple) read/write loop instead of [`TestClient`].
    struct MockConn {
        stream: TcpStream,
        decoder: FrameDecoder,
        encoder: FrameEncoder,
        cipher: Option<Cfb8>,
        buf: Vec<u8>,
    }

    impl MockConn {
        fn new(stream: TcpStream) -> Self {
            Self {
                stream,
                decoder: FrameDecoder::new(),
                encoder: FrameEncoder::new(),
                cipher: None,
                buf: vec![0; 16 * 1024],
            }
        }

        fn frame<P: Packet + Encode>(&self, packet: &P) -> Result<Vec<u8>> {
            let mut frame = Vec::new();
            self.encoder.encode(&encode_packet(packet)?, &mut frame)?;
            Ok(frame)
        }

        fn encrypt(&mut self, frame: &mut [u8]) {
            if let Some(cipher) = &mut self.cipher {
                cipher.encrypt(frame);
            }
        }

        fn enable(&mut self, secret: &[u8; 16]) {
            self.cipher = Some(Cfb8::new(secret));
        }

        async fn send<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
            let mut frame = self.frame(packet)?;
            self.encrypt(&mut frame);
            self.stream.write_all(&frame).await?;
            Ok(())
        }

        /// Sends one frame in writes of at most `chunk` bytes, splitting the length prefix,
        /// the body and (once installed) the ciphertext at arbitrary boundaries.
        async fn send_split<P: Packet + Encode>(&mut self, packet: &P, chunk: usize) -> Result<()> {
            let mut frame = self.frame(packet)?;
            self.encrypt(&mut frame);
            for part in frame.chunks(chunk.max(1)) {
                self.stream.write_all(part).await?;
            }
            Ok(())
        }

        async fn read(&mut self) -> Result<(i32, Vec<u8>)> {
            loop {
                if let Some(packet) = self.decoder.next_packet()? {
                    let (id, body) = split_packet_id(&packet)?;
                    return Ok((id, body.to_vec()));
                }
                let n = self.stream.read(&mut self.buf).await?;
                if n == 0 {
                    bail!("client closed the connection");
                }
                let (head, _) = self.buf.split_at_mut(n);
                if let Some(cipher) = &mut self.cipher {
                    cipher.decrypt(head);
                }
                self.decoder.queue(head);
            }
        }
    }

    async fn read_login_start(conn: &mut MockConn) -> Result<Intention> {
        let (id, body) = conn.read().await?;
        anyhow::ensure!(
            id == ids::handshake::serverbound::INTENTION,
            "expected intention, got {id:#04x}"
        );
        let intention: Intention = decode_exact(&body)?;
        let (id, body) = conn.read().await?;
        anyhow::ensure!(
            id == ids::login::serverbound::HELLO,
            "expected hello, got {id:#04x}"
        );
        let _hello: Hello = decode_exact(&body)?;
        Ok(intention)
    }

    fn mock_profile(id: u128, name: &str) -> GameProfile {
        GameProfile {
            id: Uuid::from_u128(id),
            name: name.to_owned(),
            properties: vec![ProfileProperty {
                name: "textures".into(),
                value: "dGVzdA==".into(),
                signature: Some("c2ln".into()),
            }],
        }
    }

    async fn mock_listener() -> (TcpListener, SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        (listener, addr)
    }

    /// An online-mode login against a loopback server: the response to `key` is encrypted and
    /// the server splits the compression frame and coalesces its tail with `login_finished`.
    #[test]
    fn encrypted_login_survives_split_and_coalesced_reads() {
        runtime()
            .block_on(async {
                let (listener, addr) = mock_listener().await;
                let port = addr.port();
                let server_profile =
                    mock_profile(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef, "Encrypted");
                let profile = server_profile.clone();
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await?;
                    stream.set_nodelay(true)?;
                    let mut conn = MockConn::new(stream);
                    let intention = read_login_start(&mut conn).await?;
                    anyhow::ensure!(intention.host.0 == "127.0.0.1");
                    anyhow::ensure!(intention.port == port);
                    anyhow::ensure!(intention.intent == Intent::Login);

                    let challenge = vec![0x11, 0x22, 0x33, 0x44];
                    let key = ServerKey::generate()?;
                    conn.send_split(
                        &EncryptionRequest {
                            server_id: BoundedString(String::new()),
                            public_key: ByteArray(key.public_der()),
                            challenge: ByteArray(challenge.clone()),
                            should_authenticate: true,
                        },
                        3,
                    )
                    .await?;

                    let (id, body) = conn.read().await?;
                    anyhow::ensure!(id == ids::login::serverbound::KEY);
                    let answer: Key = decode_exact(&body)?;
                    let secret = key.decrypt(&answer.key_bytes.0)?;
                    anyhow::ensure!(secret.len() == 16, "the secret is not 16 bytes");
                    anyhow::ensure!(key.decrypt(&answer.encrypted_challenge.0)? == challenge);
                    let secret: [u8; 16] = secret.as_slice().try_into()?;
                    conn.enable(&secret);

                    let mut compression = conn.frame(&LoginCompression {
                        threshold: VarInt(64),
                    })?;
                    conn.encrypt(&mut compression);
                    conn.encoder.set_compression(Some(64));
                    conn.decoder.set_compression(Some(64));
                    let mut finished = conn.frame(&LoginFinished {
                        profile: server_profile,
                        session_id: Uuid::from_u128(7),
                    })?;
                    conn.encrypt(&mut finished);

                    // The first two encrypted bytes arrive alone, so the client must keep CFB8
                    // state across reads; the rest and the finished frame share one write.
                    conn.stream.write_all(&compression[..2]).await?;
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    let mut rest = compression[2..].to_vec();
                    rest.extend_from_slice(&finished);
                    conn.stream.write_all(&rest).await?;

                    let (id, _) = conn.read().await?;
                    anyhow::ensure!(id == ids::login::serverbound::LOGIN_ACKNOWLEDGED);
                    Ok::<(), anyhow::Error>(())
                });

                let options = LoginOptions::encrypted("127.0.0.1");
                let mut client = TestClient::connect(addr).await?;
                client.handshake_with(Intent::Login, &options).await?;
                client
                    .send(&Hello {
                        name: BoundedString("Encrypted".into()),
                        profile_id: Uuid::nil(),
                    })
                    .await?;
                let mut trace = JoinTrace::default();
                client.login_with(&mut trace, &options).await?;
                anyhow::ensure!(trace.uuid == Some(profile.id));
                anyhow::ensure!(
                    trace
                        .first(State::Login, ids::login::clientbound::HELLO)
                        .is_some()
                );
                anyhow::ensure!(
                    trace
                        .first(State::Login, ids::login::clientbound::LOGIN_COMPRESSION)
                        .is_some()
                );
                anyhow::ensure!(
                    trace
                        .first(State::Login, ids::login::clientbound::LOGIN_FINISHED)
                        .is_some()
                );
                client.send(&LoginAcknowledged).await?;
                server.await??;
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    /// The encrypted-login observer must report the exact signed server hash before `key`, so a
    /// strict fake session server can register it before the server calls `hasJoined`.
    #[test]
    fn encrypted_login_observes_the_signed_server_hash_before_key() {
        runtime()
            .block_on(async {
                let (listener, addr) = mock_listener().await;
                let expected = std::sync::Arc::new(std::sync::Mutex::new(None));
                let server_expected = std::sync::Arc::clone(&expected);
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await?;
                    let mut conn = MockConn::new(stream);
                    read_login_start(&mut conn).await?;

                    let challenge = vec![0x0A, 0x0B, 0x0C, 0x0D];
                    let key = ServerKey::generate()?;
                    let public_der = key.public_der();
                    conn.send(&EncryptionRequest {
                        server_id: BoundedString("plank".into()),
                        public_key: ByteArray(public_der.clone()),
                        challenge: ByteArray(challenge.clone()),
                        should_authenticate: true,
                    })
                    .await?;

                    let (id, body) = conn.read().await?;
                    anyhow::ensure!(id == ids::login::serverbound::KEY);
                    let answer: Key = decode_exact(&body)?;
                    let secret = key.decrypt(&answer.key_bytes.0)?;
                    anyhow::ensure!(secret.len() == 16);
                    anyhow::ensure!(key.decrypt(&answer.encrypted_challenge.0)? == challenge);
                    *server_expected.lock().expect("expected hash lock") =
                        Some(server_hash("plank", &secret, &public_der));

                    let secret: [u8; 16] = secret.as_slice().try_into()?;
                    conn.enable(&secret);
                    let mut compression = conn.frame(&LoginCompression {
                        threshold: VarInt(64),
                    })?;
                    conn.encrypt(&mut compression);
                    conn.encoder.set_compression(Some(64));
                    conn.decoder.set_compression(Some(64));
                    let mut finished = conn.frame(&LoginFinished {
                        profile: mock_profile(0x0BAD_CAFE, "Observed"),
                        session_id: Uuid::from_u128(8),
                    })?;
                    conn.encrypt(&mut finished);
                    conn.stream.write_all(&compression).await?;
                    conn.stream.write_all(&finished).await?;
                    let (id, _) = conn.read().await?;
                    anyhow::ensure!(id == ids::login::serverbound::LOGIN_ACKNOWLEDGED);
                    Ok::<(), anyhow::Error>(())
                });

                let observed = std::sync::Arc::new(std::sync::Mutex::new(None));
                let client_observed = std::sync::Arc::clone(&observed);
                let options = LoginOptions::encrypted("127.0.0.1");
                let mut client = TestClient::connect(addr).await?;
                client.handshake_with(Intent::Login, &options).await?;
                client
                    .send(&Hello {
                        name: BoundedString("Observed".into()),
                        profile_id: Uuid::nil(),
                    })
                    .await?;
                let mut trace = JoinTrace::default();
                client
                    .login_with_observer(&mut trace, &options, &mut |observation| {
                        *client_observed.lock().expect("observation lock") =
                            Some(observation.clone());
                    })
                    .await?;
                server.await??;

                let observation = observed
                    .lock()
                    .expect("observation lock")
                    .clone()
                    .expect("the observer ran");
                assert_eq!(observation.server_id, "plank");
                assert_eq!(observation.public_key_len, 162);
                assert_eq!(observation.handshake_host, "127.0.0.1");
                assert_eq!(
                    Some(observation.server_hash),
                    expected.lock().expect("expected hash lock").clone()
                );
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    /// The observer registers the hash before `key`, and a mock server's `hasJoined` request
    /// with the independently computed hash is accepted by the strict fake. This is the client
    /// half of the F4/M1 hash check without W1-A.
    #[test]
    fn strict_fake_accepts_the_hash_observed_before_key() {
        fn has_joined_status(
            fake: &crate::auth_server::FakeServices,
            username: &str,
            server_id: &str,
        ) -> Option<u16> {
            use std::io::{Read, Write};
            let address = fake.address();
            let mut stream =
                std::net::TcpStream::connect_timeout(&address, Duration::from_secs(1)).ok()?;
            stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
            let request = format!(
                "GET /session/minecraft/hasJoined?username={username}&serverId={server_id} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).ok()?;
            let mut response = String::new();
            stream.read_to_string(&mut response).ok()?;
            response
                .lines()
                .next()?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        }

        runtime()
            .block_on(async {
                let fake = std::sync::Arc::new(
                    crate::auth_server::FakeServices::start(
                        "127.0.0.1:0".parse().expect("loopback address"),
                        crate::auth_server::FakeMode::Online,
                    )
                    .expect("start fake services"),
                );
                let fake_for_server = std::sync::Arc::clone(&fake);
                let fake_for_client = std::sync::Arc::clone(&fake);
                let (listener, addr) = mock_listener().await;
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await?;
                    let mut conn = MockConn::new(stream);
                    read_login_start(&mut conn).await?;

                    let challenge = vec![1, 2, 3, 4];
                    let key = ServerKey::generate()?;
                    let public_der = key.public_der();
                    conn.send(&EncryptionRequest {
                        server_id: BoundedString("plank".into()),
                        public_key: ByteArray(public_der.clone()),
                        challenge: ByteArray(challenge.clone()),
                        should_authenticate: true,
                    })
                    .await?;

                    let (id, body) = conn.read().await?;
                    anyhow::ensure!(id == ids::login::serverbound::KEY);
                    let answer: Key = decode_exact(&body)?;
                    let secret = key.decrypt(&answer.key_bytes.0)?;
                    anyhow::ensure!(secret.len() == 16);
                    anyhow::ensure!(key.decrypt(&answer.encrypted_challenge.0)? == challenge);
                    let hash = server_hash("plank", &secret, &public_der);
                    anyhow::ensure!(
                        has_joined_status(&fake_for_server, "StrictUser", &hash) == Some(200),
                        "the strict fake rejected the observed server hash"
                    );

                    let secret: [u8; 16] = secret.as_slice().try_into()?;
                    conn.enable(&secret);
                    let mut compression = conn.frame(&LoginCompression {
                        threshold: VarInt(64),
                    })?;
                    conn.encrypt(&mut compression);
                    conn.encoder.set_compression(Some(64));
                    conn.decoder.set_compression(Some(64));
                    let mut finished = conn.frame(&LoginFinished {
                        profile: mock_profile(0x57_7C, "StrictUser"),
                        session_id: Uuid::from_u128(9),
                    })?;
                    conn.encrypt(&mut finished);
                    conn.stream.write_all(&compression).await?;
                    conn.stream.write_all(&finished).await?;
                    let (id, _) = conn.read().await?;
                    anyhow::ensure!(id == ids::login::serverbound::LOGIN_ACKNOWLEDGED);
                    Ok::<(), anyhow::Error>(())
                });

                let options = LoginOptions::encrypted("127.0.0.1");
                let mut client = TestClient::connect(addr).await?;
                client.handshake_with(Intent::Login, &options).await?;
                client
                    .send(&Hello {
                        name: BoundedString("StrictUser".into()),
                        profile_id: Uuid::nil(),
                    })
                    .await?;
                let mut trace = JoinTrace::default();
                client
                    .login_with_observer(&mut trace, &options, &mut |observation| {
                        fake_for_client.expect_server_hash(&observation.server_hash);
                    })
                    .await?;
                server.await??;
                anyhow::ensure!(fake.requests_for("/session/minecraft/hasJoined") == 1);
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    /// A server that rejects the challenge kicks in the clear; the bad-challenge client must
    /// not install its cipher, so the plaintext `login_disconnect` stays readable.
    #[test]
    fn bad_challenge_kick_is_plaintext_and_never_installs_the_cipher() {
        runtime()
            .block_on(async {
                let (listener, addr) = mock_listener().await;
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await?;
                    let mut conn = MockConn::new(stream);
                    read_login_start(&mut conn).await?;

                    let challenge = vec![0xDE, 0xAD, 0xBE, 0xEF];
                    let key = ServerKey::generate()?;
                    conn.send(&EncryptionRequest {
                        server_id: BoundedString(String::new()),
                        public_key: ByteArray(key.public_der()),
                        challenge: ByteArray(challenge.clone()),
                        should_authenticate: true,
                    })
                    .await?;

                    let (id, body) = conn.read().await?;
                    anyhow::ensure!(id == ids::login::serverbound::KEY);
                    let answer: Key = decode_exact(&body)?;
                    anyhow::ensure!(key.decrypt(&answer.key_bytes.0)?.len() == 16);
                    anyhow::ensure!(
                        key.decrypt(&answer.encrypted_challenge.0)? != challenge,
                        "the bad-challenge client sent the real challenge"
                    );
                    // No cipher is installed on this side either: the kick is plaintext.
                    conn.send(&login::LoginDisconnect {
                        reason: JsonText(TextComponent::text("Internal Exception: Protocol error")),
                    })
                    .await?;
                    Ok::<(), anyhow::Error>(())
                });

                let kicked = TestClient::bad_challenge_login(addr, "BadChallenge").await?;
                server.await??;
                assert_eq!(kicked.state, State::Login);
                assert!(
                    kicked.reason.contains("Protocol error"),
                    "{}",
                    kicked.reason
                );
                assert_eq!(kicked.component, None);
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    /// D0 F1: a kick before any encryption request is not proof of the bad-challenge path.
    /// [`TestClient::bad_challenge_login`] must return an error, not a `Kicked` success.
    #[test]
    fn bad_challenge_login_errors_when_the_server_kicks_before_the_encryption_request() {
        runtime()
            .block_on(async {
                let (listener, addr) = mock_listener().await;
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await?;
                    let mut conn = MockConn::new(stream);
                    read_login_start(&mut conn).await?;
                    conn.send(&login::LoginDisconnect {
                        reason: JsonText(TextComponent::text("proxy required")),
                    })
                    .await?;
                    Ok::<(), anyhow::Error>(())
                });

                let error = TestClient::bad_challenge_login(addr, "EarlyKick")
                    .await
                    .expect_err("a pre-key kick must not look like a bad-challenge kick");
                assert!(
                    error.to_string().contains("before the encryption request"),
                    "{error}"
                );
                server.await??;
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn encryption_request_without_encryption_enabled_is_an_error() {
        runtime()
            .block_on(async {
                let (listener, addr) = mock_listener().await;
                let server = tokio::spawn(async move {
                    let (stream, _) = listener.accept().await?;
                    let mut conn = MockConn::new(stream);
                    read_login_start(&mut conn).await?;
                    let key = ServerKey::generate()?;
                    conn.send(&EncryptionRequest {
                        server_id: BoundedString(String::new()),
                        public_key: ByteArray(key.public_der()),
                        challenge: ByteArray(vec![1, 2, 3, 4]),
                        should_authenticate: true,
                    })
                    .await?;
                    Ok::<(), anyhow::Error>(())
                });

                let options = LoginOptions::offline("127.0.0.1");
                let mut client = TestClient::connect(addr).await?;
                client.handshake_with(Intent::Login, &options).await?;
                client
                    .send(&Hello {
                        name: BoundedString("NoEncryption".into()),
                        profile_id: Uuid::nil(),
                    })
                    .await?;
                let mut trace = JoinTrace::default();
                let error = client.login_with(&mut trace, &options).await.unwrap_err();
                assert!(error.to_string().contains("encryption"), "{error}");
                server.await??;
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    enum VelocityMode {
        Answer,
        Silent,
    }

    /// Runs a login against a mock Velocity-aware server and returns the answer the server
    /// observed (`None` when the client was supposed to stay silent).
    async fn velocity_exchange(
        answer: VelocityAnswer,
        channel: &str,
        mode: VelocityMode,
    ) -> Result<Option<CustomQueryAnswer>> {
        let (listener, addr) = mock_listener().await;
        let profile = mock_profile(0x5678, "Velocity");
        let profile_id = profile.id;
        let channel = channel.to_owned();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut conn = MockConn::new(stream);
            read_login_start(&mut conn).await?;
            conn.send(&CustomQuery {
                transaction_id: VarInt(42),
                channel: Identifier::parse(&channel)?,
                payload: BoundedRawBytes(vec![0x04]),
            })
            .await?;
            let observed = match mode {
                VelocityMode::Answer => {
                    let (id, body) = conn.read().await?;
                    anyhow::ensure!(
                        id == ids::login::serverbound::CUSTOM_QUERY_ANSWER,
                        "expected custom_query_answer, got {id:#04x}"
                    );
                    Some(decode_exact::<CustomQueryAnswer>(&body)?)
                }
                VelocityMode::Silent => {
                    match tokio::time::timeout(Duration::from_millis(200), conn.read()).await {
                        Err(_) => None,
                        Ok(result) => bail!("a silent client answered: {result:?}"),
                    }
                }
            };
            conn.send(&LoginFinished {
                profile,
                session_id: Uuid::from_u128(9),
            })
            .await?;
            Ok::<_, anyhow::Error>(observed)
        });

        let options = LoginOptions {
            host: "127.0.0.1".into(),
            velocity: Some(answer),
            ..LoginOptions::default()
        };
        let mut client = TestClient::connect(addr).await?;
        client.handshake_with(Intent::Login, &options).await?;
        client
            .send(&Hello {
                name: BoundedString("Velocity".into()),
                profile_id: Uuid::nil(),
            })
            .await?;
        let mut trace = JoinTrace::default();
        client.login_with(&mut trace, &options).await?;
        anyhow::ensure!(trace.uuid == Some(profile_id));
        server.await?
    }

    #[test]
    fn velocity_payload_echoes_the_request_transaction_id() {
        runtime()
            .block_on(async {
                let observed = velocity_exchange(
                    VelocityAnswer::Payload(vec![0xAA, 0xBB]),
                    "velocity:player_info",
                    VelocityMode::Answer,
                )
                .await?;
                let answer = observed.expect("the client must answer the query");
                anyhow::ensure!(answer.transaction_id == VarInt(42));
                anyhow::ensure!(answer.payload == Some(BoundedRawBytes(vec![0xAA, 0xBB])));
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn velocity_no_payload_sends_a_null_answer() {
        runtime()
            .block_on(async {
                let observed = velocity_exchange(
                    VelocityAnswer::NoPayload,
                    "velocity:player_info",
                    VelocityMode::Answer,
                )
                .await?;
                let answer = observed.expect("the client must answer the query");
                anyhow::ensure!(answer.transaction_id == VarInt(42));
                anyhow::ensure!(answer.payload.is_none());
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn velocity_wrong_transaction_echoes_a_different_id() {
        runtime()
            .block_on(async {
                let observed = velocity_exchange(
                    VelocityAnswer::WrongTransaction {
                        payload: Some(vec![1, 2, 3]),
                    },
                    "velocity:player_info",
                    VelocityMode::Answer,
                )
                .await?;
                let answer = observed.expect("the client must answer the query");
                anyhow::ensure!(answer.transaction_id == VarInt(43));
                anyhow::ensure!(answer.payload == Some(BoundedRawBytes(vec![1, 2, 3])));
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn velocity_silent_sends_no_answer() {
        runtime()
            .block_on(async {
                let observed = velocity_exchange(
                    VelocityAnswer::Silent,
                    "velocity:player_info",
                    VelocityMode::Silent,
                )
                .await?;
                anyhow::ensure!(observed.is_none());
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    #[test]
    fn non_velocity_queries_are_answered_with_a_null_payload() {
        runtime()
            .block_on(async {
                let observed = velocity_exchange(
                    VelocityAnswer::Payload(vec![0xAA]),
                    "plank:other",
                    VelocityMode::Answer,
                )
                .await?;
                let answer = observed.expect("unknown queries must still be answered");
                anyhow::ensure!(answer.transaction_id == VarInt(42));
                anyhow::ensure!(answer.payload.is_none());
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }

    async fn handshake_host(options: LoginOptions) -> Result<String> {
        let (listener, addr) = mock_listener().await;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await?;
            let mut conn = MockConn::new(stream);
            let intention = read_login_start(&mut conn).await?;
            conn.send(&LoginFinished {
                profile: mock_profile(0x9012, "Host"),
                session_id: Uuid::from_u128(10),
            })
            .await?;
            Ok::<_, anyhow::Error>(intention.host.0)
        });
        let mut client = TestClient::connect(addr).await?;
        client.handshake_with(Intent::Login, &options).await?;
        client
            .send(&Hello {
                name: BoundedString("Host".into()),
                profile_id: Uuid::nil(),
            })
            .await?;
        let mut trace = JoinTrace::default();
        client.login_with(&mut trace, &options).await?;
        server.await?
    }

    #[test]
    fn bungee_forwarding_is_appended_after_the_configured_host() {
        runtime()
            .block_on(async {
                let plain = handshake_host(LoginOptions {
                    host: "example.test".into(),
                    ..LoginOptions::default()
                })
                .await?;
                anyhow::ensure!(plain == "example.test");

                let suffix = "203.0.113.7\u{0}123e4567-e89b-12d3-a456-426614174000\u{0}[]";
                let forwarded = handshake_host(LoginOptions {
                    host: "example.test".into(),
                    bungee: Some(suffix.into()),
                    ..LoginOptions::default()
                })
                .await?;
                anyhow::ensure!(forwarded == format!("example.test\0{suffix}"));
                Ok::<(), anyhow::Error>(())
            })
            .unwrap();
    }
}
