//! One client connection, from handshake to play.

use std::cell::RefCell;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use plank_ports::{
    AuthOutcome, AuthenticatedProfile, ConfigurationPlan, ConnectionId, ForwardedPlayer,
    GameGateway, JoinRequest, LoginAttempt, LoginDecision, Outbound, PacketHold, PacketLimiter,
    SessionQuery, SpawnGate, SpawnRequest,
};
use plank_protocol::crypto::{self, Cfb8};
use plank_protocol::frame::{
    FrameCompressor, FrameDecoder, FrameEncoder, FrameError, MAX_FRAME_LEN, MAX_UNCOMPRESSED_LEN,
    split_packet_id,
};
use plank_protocol::packets::configuration::{self as cfg, ClientInformation, KnownPack};
use plank_protocol::packets::handshake::{Intent, Intention};
use plank_protocol::packets::login::v26_4;
use plank_protocol::packets::{login, play, status};
use plank_protocol::session_crypto::{
    PublicPeerInfo, SessionCommonInfo, SessionKeyPair, SessionKeys, Side,
};
use plank_protocol::text::JsonText;
use plank_protocol::types::{BoundedByteArray, BoundedRawBytes, BoundedString, ByteArray, VarInt};
use plank_protocol::version::VersionAdapter;
use plank_protocol::{
    DecodeError, Encode, EncodeError, Packet, State, decode_exact, encode_packet, version_ids,
};
use plank_types::log_line;
use plank_types::text::{NamedColor, TextColor};
use plank_types::{GameProfile, Identifier, TextComponent, log_text};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{AcquireError, Semaphore};
use tokio::time::Instant as TokioInstant;
use tracing::{debug, info, trace, warn};

use crate::login as login_flow;
use crate::sink::{Batch, QUEUE_CAPACITY, QueueSink};
use crate::tap;
use crate::{ConnectionGuard, PREPLAY_FREE_BYTES, Shared};

/// Vanilla's `ReadTimeoutHandler(30)`.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Keep-alive interval during configuration (play keep-alives are sent by the game).
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Paper's `KEEPALIVE_LIMIT` (its `paper.playerconnection.keepalive` setting, 30 seconds by
/// default): how long a pending keep-alive reply may take.
const KEEP_ALIVE_TIMEOUT: Duration = Duration::from_secs(30);
/// Flush the writer buffer early once it grows past this size.
const WRITE_BUFFER_SOFT_LIMIT: usize = 256 * 1024;
/// Capacity the writer buffer keeps between bursts: its initial size. A join burst appends
/// hundreds of KiB before the soft limit flushes, so the buffer grows several times over;
/// once the traffic is small again the excess is given back instead of staying allocated
/// for the connection's life.
const WRITE_BUFFER_RETAINED_CAPACITY: usize = 64 * 1024;
/// The channel of Velocity's modern-forwarding login query.
const VELOCITY_CHANNEL: &str = "velocity:player_info";
// What one serverbound packet may measure in each state, as frame body and as declared
// uncompressed size. The protocol's own maximum applies only in play.

/// Handshake: the host of `BungeeCord` legacy forwarding is the largest content.
const HANDSHAKE_PACKET_LIMIT: usize = 102_400;
/// Status: a status request and a ping.
const STATUS_PACKET_LIMIT: usize = 64;
/// Login: hello, key and the acknowledgements.
const LOGIN_PACKET_LIMIT: usize = 8_192;
/// Login while the Velocity forwarding answer is awaited.
const VELOCITY_ANSWER_LIMIT: usize = 65_536;
/// Configuration: a plugin channel message is the largest content.
const CONFIGURATION_PACKET_LIMIT: usize = 131_072;
/// Play: the frame body.
const PLAY_FRAME_LIMIT: usize = MAX_FRAME_LEN;
/// Play: the declared uncompressed size.
const PLAY_UNCOMPRESSED_LIMIT: usize = MAX_UNCOMPRESSED_LEN;
/// The decoded packet bytes one connection may have queued for the game. Over it, or over the
/// server's total, the reader waits. It holds at least one packet of the largest size.
const INBOUND_BYTES_PER_CONNECTION: usize = 16 * 1024 * 1024;
/// How long the configuration phase may last (a large resource pack takes a while).
const CONFIGURATION_TIMEOUT: Duration = Duration::from_mins(10);
/// How long the client has to answer `finish_configuration`.
const FINISH_ACK_TIMEOUT: Duration = Duration::from_secs(60);
/// Packets one connection may have waiting between its reader and the game. When the queue
/// is full the reader waits instead of reading more from the socket (backpressure), so one
/// connection can never fill the game thread's inbox.
const INBOUND_QUEUE_CAPACITY: usize = 512;
/// How long the socket is still drained (and discarded) after the writer closed it: the
/// reader has already stopped forwarding, but dropping the read half at once would close
/// the socket while the client may still be writing its last replies, and the resulting
/// reset can destroy the disconnect packet it has not read yet.
const CLOSE_GRACE: Duration = Duration::from_secs(1);
/// How long the writer of a removed player has to write what is left, its disconnect
/// packet included, before it is ended and its queue freed.
const WRITER_GRACE: Duration = Duration::from_secs(5);
/// How long one write before play may take. Play has the keep-alive and [`WRITER_GRACE`].
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Tells a connection's reader that its writer closed (a kick reaches the writer as
/// `Close`): the reader stops at once instead of delivering packets until EOF or its read
/// timeout. The flag covers a reader that is not waiting; the notify wakes one that is.
#[derive(Debug, Default)]
struct ReaderStop {
    stopped: AtomicBool,
    notify: tokio::sync::Notify,
}

impl ReaderStop {
    fn new() -> Self {
        Self::default()
    }

    fn stop(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            // `notify_one` also stores a permit when nobody is waiting yet, so a reader
            // that reaches its wait next still wakes at once.
            self.notify.notify_one();
        }
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

/// The kick reason for a connection over its packet rate (Paper's `packet-limiter`
/// kick message).
fn packet_rate_reason() -> TextComponent {
    TextComponent::translatable("disconnect.exceeded_packet_rate", vec![])
        .color(TextColor::Named(NamedColor::Red))
}

/// The kick reason for a packet whose id the protocol has no entry for: vanilla closes
/// the connection on it, with this text inside `disconnect.genericReason`.
fn unknown_packet_reason(id: i32) -> TextComponent {
    TextComponent::translatable(
        "disconnect.genericReason",
        vec![TextComponent::text(format!(
            "Internal Exception: Received unknown packet id {id}"
        ))],
    )
}

/// Why a connection ended.
#[derive(Debug, thiserror::Error)]
pub enum ConnectionError {
    /// Socket error.
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// Framing or compression error.
    #[error("framing: {0}")]
    Frame(#[from] FrameError),
    /// A packet could not be decoded.
    #[error("decode: {0}")]
    Decode(#[from] DecodeError),
    /// A packet could not be encoded.
    #[error("encode: {0}")]
    Encode(#[from] EncodeError),
    /// A packet could not be translated for the client's game version.
    #[error("version translation: {0}")]
    Translate(#[from] plank_protocol::version::TranslateError),
    /// No data for [`READ_TIMEOUT`] or the login deadline expired.
    #[error("timed out")]
    Timeout,
    /// The peer closed the connection.
    #[error("closed by peer")]
    Closed,
    /// The PROXY protocol header was missing, truncated or invalid (the connection is closed).
    #[error(transparent)]
    Proxy(#[from] crate::proxy::Error),
    /// The server ended the connection on purpose.
    #[error("disconnected: {0}")]
    Disconnected(String),
}

type Result<T> = std::result::Result<T, ConnectionError>;

/// The two cipher streams of one connection. Reads and writes are independent, so they are
/// separate CFB8 states created from the same secret.
struct CipherPair {
    read: Cfb8,
    write: Cfb8,
}

impl CipherPair {
    fn new(secret: &[u8; 16]) -> Self {
        Self {
            read: Cfb8::new(secret),
            write: Cfb8::new(secret),
        }
    }

    /// The 26.4 directional halves from the derived session keys.
    fn from_keys(keys: &SessionKeys) -> Self {
        Self {
            read: keys.inbound_cipher(Side::Server),
            write: keys.outbound_cipher(Side::Server),
        }
    }
}

/// Socket halves plus framing and cipher state.
struct Conn {
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    decoder: FrameDecoder,
    encoder: FrameEncoder,
    read_buf: Vec<u8>,
    cipher: Option<CipherPair>,
    /// Absolute login deadline; no login read may wait past it.
    deadline: Option<TokioInstant>,
    /// The connection state, which selects the packet id tables and the packet tap's state.
    state: State,
    /// Translates the canonical packet ids and payload ids to the client's version.
    adapter: VersionAdapter,
    /// The protocol the client announced in its handshake. A mode can serve several (26.4 and
    /// 26.4.1 clients share one), so every computation that depends on the client's own
    /// protocol reads it from here and never from the server's version.
    client_protocol: i32,
    /// The client's address as log lines may show it (`log-ips`), forwarded ones included.
    address: String,
    /// The name of the login start, cleaned for the log; `None` before it.
    login_name: Option<String>,
    /// The English reason the server disconnected this client in configuration.
    reason: Option<String>,
    /// The slot among the connections not yet in play; released on entry to play.
    pending: Option<ConnectionGuard>,
    /// This connection's share of the shared pre-play budget; released on entry to play.
    preplay: Option<PreplayCharge>,
}

/// What one connection that has not reached play holds of the shared budget.
struct PreplayCharge {
    shared: Arc<Shared>,
    peer: SocketAddr,
    held: usize,
}

impl PreplayCharge {
    /// Accounts for a decoder holding `buffered` bytes; `false` when the budget is full.
    fn set(&mut self, buffered: usize) -> bool {
        let wanted = buffered.saturating_sub(PREPLAY_FREE_BYTES);
        if wanted > self.held {
            if !self.shared.preplay.take(wanted - self.held) {
                return false;
            }
        } else {
            self.shared.preplay.give_back(self.held - wanted);
        }
        self.held = wanted;
        true
    }
}

impl Drop for PreplayCharge {
    fn drop(&mut self) {
        self.shared.preplay.give_back(self.held);
    }
}

impl Conn {
    fn new(stream: TcpStream, adapter: VersionAdapter) -> Self {
        let (reader, writer) = stream.into_split();
        let client_protocol = adapter.session().protocol();
        let mut conn = Self {
            reader,
            writer,
            decoder: FrameDecoder::new(),
            encoder: FrameEncoder::new(),
            read_buf: vec![0; 16 * 1024],
            cipher: None,
            deadline: None,
            state: State::Handshake,
            adapter,
            client_protocol,
            address: String::new(),
            login_name: None,
            reason: None,
            pending: None,
            preplay: None,
        };
        conn.set_state(State::Handshake);
        conn
    }

    /// Every change of state goes through here: it selects the packet size limits, and play
    /// releases what was held for a connection not yet in play.
    fn set_state(&mut self, state: State) {
        self.state = state;
        self.apply_state_limits();
        if state == State::Play {
            self.pending = None;
            self.preplay = None;
        }
    }

    fn apply_state_limits(&mut self) {
        let (frame, uncompressed) = match self.state {
            State::Handshake => (HANDSHAKE_PACKET_LIMIT, HANDSHAKE_PACKET_LIMIT),
            State::Status => (STATUS_PACKET_LIMIT, STATUS_PACKET_LIMIT),
            State::Login => (LOGIN_PACKET_LIMIT, LOGIN_PACKET_LIMIT),
            State::Configuration => (CONFIGURATION_PACKET_LIMIT, CONFIGURATION_PACKET_LIMIT),
            State::Play => (PLAY_FRAME_LIMIT, PLAY_UNCOMPRESSED_LIMIT),
        };
        self.decoder.set_limits(frame, uncompressed);
    }

    /// The next complete packet already buffered.
    fn next_frame(&mut self) -> Result<Option<Vec<u8>>> {
        let packet = self.decoder.next_packet()?;
        if packet.is_some() {
            self.charge_buffered()?;
        }
        Ok(packet)
    }

    /// Charges what the decoder holds to the shared pre-play budget, and ends the connection
    /// when the budget is full.
    fn charge_buffered(&mut self) -> Result<()> {
        let buffered = self.decoder.buffered();
        let Some(charge) = &mut self.preplay else {
            return Ok(());
        };
        if charge.set(buffered) {
            return Ok(());
        }
        let reason = "too much data is held for connections that have not logged in";
        log_unnamed_refusal(&charge.shared, charge.peer, reason);
        Err(ConnectionError::Disconnected(reason.to_owned()))
    }

    fn set_deadline(&mut self, deadline: Option<TokioInstant>) {
        self.deadline = deadline;
    }

    /// Reads the next whole packet (`VarInt id` + body), decrypting it once a cipher is set.
    ///
    /// The absolute login deadline is checked **before** consuming buffered data and before
    /// waiting for more bytes: a client that keeps sending well-formed but ignored packets keeps
    /// the socket readable, so relying on `tokio::time::timeout` alone would never fire (tokio
    /// polls the I/O future before the timer).
    async fn read_packet(&mut self) -> Result<Vec<u8>> {
        loop {
            if self
                .deadline
                .is_some_and(|deadline| TokioInstant::now() >= deadline)
            {
                return Err(ConnectionError::Timeout);
            }
            if let Some(packet) = self.next_frame()? {
                return self.translate_serverbound(&packet);
            }
            self.fill().await?;
        }
    }

    /// Maps a packet the client sent into the canonical id space.
    fn translate_serverbound(&self, packet: &[u8]) -> Result<Vec<u8>> {
        Ok(self.adapter.serverbound(self.state, packet)?)
    }

    /// Reads more bytes from the socket into the decoder. Cancel-safe.
    async fn fill(&mut self) -> Result<()> {
        let now = TokioInstant::now();
        let wait = match self.deadline {
            Some(deadline) => READ_TIMEOUT.min(deadline.saturating_duration_since(now)),
            None => READ_TIMEOUT,
        };
        let n = tokio::time::timeout(wait, self.reader.read(&mut self.read_buf))
            .await
            .map_err(|_| ConnectionError::Timeout)??;
        if n == 0 {
            return Err(ConnectionError::Closed);
        }
        let chunk = &mut self.read_buf[..n];
        if let Some(cipher) = &mut self.cipher {
            cipher.read.decrypt(chunk);
        }
        self.decoder.queue(chunk);
        self.charge_buffered()
    }

    async fn send<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
        self.send_raw(&encode_packet(packet)?).await
    }

    async fn send_raw(&mut self, packet: &[u8]) -> Result<()> {
        let packet = self.adapter.clientbound(self.state, packet)?;
        tap::record(self.adapter.session(), self.state, &packet);
        self.write_packet(&packet).await
    }

    /// Sends a packet under an id the caller already chose for the session (the login flow
    /// whose packet names differ between versions).
    async fn send_untranslated<P: Encode>(&mut self, id: i32, body: &P) -> Result<()> {
        let mut packet = Vec::new();
        VarInt(id).encode(&mut packet)?;
        body.encode(&mut packet)?;
        tap::record(self.adapter.session(), self.state, &packet);
        self.write_packet(&packet).await
    }

    /// Frames and writes one packet (`VarInt id` + body), encrypting it when a cipher is set.
    async fn write_packet(&mut self, packet: &[u8]) -> Result<()> {
        let mut frame = Vec::with_capacity(packet.len() + 5);
        self.encoder.encode(packet, &mut frame)?;
        if let Some(cipher) = &mut self.cipher {
            cipher.write.encrypt(&mut frame);
        }
        tokio::time::timeout(WRITE_TIMEOUT, self.writer.write_all(&frame))
            .await
            .map_err(|_| ConnectionError::Timeout)??;
        Ok(())
    }

    fn set_compression(&mut self, threshold: Option<usize>) {
        self.encoder.set_compression(threshold);
        self.decoder.set_compression(threshold);
    }

    /// Installs the connection cipher after a valid `key`.
    ///
    /// Bytes the decoder buffered before the switch are decrypted exactly once; everything
    /// read afterwards is decrypted by [`Conn::fill`] before it enters the decoder.
    fn enable_cipher(&mut self, secret: &[u8; 16]) {
        self.install_cipher(CipherPair::new(secret));
    }

    /// Installs the 26.4 session cipher after `options_applied`.
    fn enable_session_cipher(&mut self, keys: &SessionKeys) {
        self.install_cipher(CipherPair::from_keys(keys));
    }

    fn install_cipher(&mut self, mut pair: CipherPair) {
        self.decoder.decrypt_buffered(&mut pair.read);
        self.cipher = Some(pair);
    }
}

/// The query of a handshake host (`ServerConnectionDetails.fromIntentPacket`,
/// `QueryProperties`): the `(key, value)` pairs after the first `?`, split at `&` and each at
/// its first `=` (a pair without one has an empty value), both sides URL-decoded. `None` when
/// a `%XX` is broken: the official code throws and the connection ends.
fn query_properties(host: &str) -> Option<Vec<(String, String)>> {
    let Some((_, query)) = host.split_once('?') else {
        return Some(Vec::new());
    };
    if query.is_empty() {
        return Some(Vec::new());
    }
    query
        .split('&')
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((url_decode(key)?, url_decode(value)?))
        })
        .collect()
}

/// `URLDecoder.decode`: `+` is a space and `%XX` one byte; `None` for a broken escape.
fn url_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' => {
                let hex = bytes.get(index + 1..index + 3)?;
                out.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
                index += 3;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

/// Whether a handshake host may connect; `None` when its query cannot be decoded (the
/// connection ends). `allowed` is the raw key: only an EMPTY text means everybody, and then
/// the query is not parsed at all (vanilla reads it lazily, `QueryProperties.asMap`, only
/// when the list has an entry); otherwise its comma list, trimmed with empty names dropped,
/// must contain the query's `_id` (`DedicatedServer.acceptsConnection`).
fn connection_allowed(host: &str, allowed: &str) -> Option<bool> {
    if allowed.is_empty() {
        return Some(true);
    }
    let properties = query_properties(host)?;
    let id = properties
        .iter()
        .rev()
        .find(|(key, _)| key == "_id")
        .map(|(_, value)| value.as_str());
    Some(id.is_some_and(|id| {
        allowed
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .any(|name| name == id)
    }))
}

/// Whether a login handshake from `peer` is inside the connection-throttle window.
fn login_throttled(shared: &Shared, peer: SocketAddr) -> bool {
    shared.throttle.check(peer.ip(), Instant::now())
}

/// The refusal reason for a login whose protocol version differs from the server's, or
/// `None` when it matches. Measured against Paper 26.3 and Paper 26.4 (build 67): a client
/// below the server is "outdated", every other mismatch "outdated server" (SPIGOT-7546).
/// Paper 26.3 reads both texts from its configuration as plain sentences; Paper 26.4 sends
/// the vanilla translation keys. Plank has no configuration keys yet, so 26.3 sends Paper's
/// defaults.
fn protocol_mismatch(
    protocol: i32,
    game_version: plank_data::GameVersion,
) -> Option<TextComponent> {
    if game_version.accepts_protocol(protocol) {
        return None;
    }
    let oldest = game_version
        .accepted_protocols()
        .first()
        .copied()
        .unwrap_or_else(|| game_version.protocol());
    let outdated = protocol < oldest;
    Some(match game_version {
        plank_data::GameVersion::V26_3 => TextComponent::text(if outdated {
            format!(
                "Outdated client! Please use {}",
                game_version.release_name()
            )
        } else {
            format!(
                "Outdated server! I'm still on {}",
                game_version.release_name()
            )
        }),
        plank_data::GameVersion::V26_4 => TextComponent::translatable(
            if outdated {
                "multiplayer.disconnect.outdated_client"
            } else {
                "multiplayer.disconnect.outdated_server"
            },
            vec![TextComponent::text(game_version.release_name())],
        ),
    })
}

/// The client's address: with `proxies.proxy-protocol` the one the header every connection
/// then starts with forwards, else the socket peer.
async fn proxied_peer(
    id: ConnectionId,
    conn: &mut Conn,
    shared: &Shared,
    peer: SocketAddr,
    deadline: TokioInstant,
) -> Result<SocketAddr> {
    if !shared.settings.proxy_protocol {
        return Ok(peer);
    }
    let (header, rest) = match crate::proxy::read(&mut conn.reader, deadline).await {
        Ok(read) => read,
        Err(error) => {
            // A check that connects and leaves, or sends nothing, is not a fault.
            if !matches!(
                error,
                crate::proxy::Error::Io(_)
                    | crate::proxy::Error::Timeout
                    | crate::proxy::Error::Closed
            ) {
                log_unnamed_refusal(shared, peer, &error.to_string());
            }
            return Err(error.into());
        }
    };
    if !rest.is_empty() {
        conn.decoder.queue(&rest);
    }
    Ok(match header {
        crate::proxy::Header::Forwarded(address) => {
            let shown = shared.settings.loggable_address(address);
            let socket = shared.settings.loggable_address(peer);
            debug!("connection {id}: PROXY protocol address {shown} (socket {socket})");
            address
        }
        crate::proxy::Header::Local => peer,
    })
}

/// Runs a connection to completion.
#[allow(
    clippy::too_many_lines,
    reason = "the handshake and its intents in order"
)]
pub(crate) async fn handle(
    id: ConnectionId,
    stream: TcpStream,
    peer: SocketAddr,
    shared: Arc<Shared>,
) -> Result<()> {
    stream.set_nodelay(true)?;
    let deadline = TokioInstant::now() + shared.settings.login_timeout;
    let adapter = VersionAdapter::new(shared.settings.game_version);
    let mut conn = Conn::new(stream, adapter);
    conn.set_deadline(Some(deadline));

    let peer = proxied_peer(id, &mut conn, &shared, peer, deadline).await?;
    conn.address = shared.settings.loggable_address(peer);
    // Behind proxy forwarding every player comes from the proxy's address.
    let per_address = !(peer.ip().to_canonical().is_loopback()
        || shared.ports.forwarding.velocity_request().is_some()
        || shared.ports.forwarding.bungee_forwarding());
    let Some(slot) = shared.pending.try_acquire_with(peer.ip(), per_address) else {
        log_unnamed_refusal(&shared, peer, "too many connections are waiting to log in");
        return Ok(());
    };
    conn.pending = Some(slot);
    conn.preplay = Some(PreplayCharge {
        shared: Arc::clone(&shared),
        peer,
        held: 0,
    });

    let packet = conn.read_packet().await?;
    let (packet_id, body) = split_packet_id(&packet)?;
    if packet_id != Intention::ID {
        return Err(ConnectionError::Disconnected(format!(
            "unexpected first packet {packet_id:#04x}"
        )));
    }
    let intention: Intention = decode_exact(body)?;
    conn.client_protocol = intention.protocol_version.0;
    // The adapter learns the client's own protocol too, for the packets whose wire form
    // differs between the protocols one mode accepts.
    conn.adapter = conn
        .adapter
        .clone()
        .with_client_protocol(conn.client_protocol);
    trace!(
        "connection {id} ({}): protocol={} intent={:?} host_len={}",
        shared.settings.loggable_address(peer),
        intention.protocol_version.0,
        intention.intent,
        intention.host.0.len()
    );

    if shared.settings.game_version == plank_data::GameVersion::V26_4 {
        match connection_allowed(&intention.host.0, &shared.settings.allowed_connection_ids) {
            Some(true) => {}
            allowed => {
                let reason = if allowed.is_none() {
                    "the connection query cannot be decoded"
                } else {
                    "the connection id is not in allowed-connection-ids"
                };
                log_unnamed_refusal(&shared, peer, reason);
                return Ok(());
            }
        }
    }

    match intention.intent {
        Intent::Status => status_intent(&mut conn, &shared).await,
        Intent::Login | Intent::Transfer => {
            conn.set_state(State::Login);
            // `ServerHandshakePacketListenerImpl.handleIntention`: a transfer intent on a
            // server that does not accept transfers is refused before `beginLogin`, so
            // this message wins over the throttle and version refusals.
            if intention.intent == Intent::Transfer && !shared.settings.accepts_transfers {
                let reason = login_flow::transfers_disabled();
                log_unnamed_refusal(&shared, peer, &login_flow::english(&reason));
                return login_disconnect(&mut conn, reason).await;
            }
            // Paper's connection throttle runs at the start of the login handshake, before
            // the version check: a repeat login from one address inside the window is
            // refused with the throttle message (its default text).
            if login_throttled(&shared, peer) {
                let reason =
                    TextComponent::text("Connection throttled! Please wait before reconnecting.");
                log_unnamed_refusal(&shared, peer, &login_flow::english(&reason));
                return login_disconnect(&mut conn, reason).await;
            }
            let game_version = shared.settings.game_version;
            if let Some(reason) = protocol_mismatch(intention.protocol_version.0, game_version) {
                let line = format!(
                    "{} (client protocol {})",
                    login_flow::english(&reason),
                    intention.protocol_version.0
                );
                log_unnamed_refusal(&shared, peer, &line);
                return login_disconnect(&mut conn, reason).await;
            }
            // The address is the forwarded one behind a proxy (design D13).
            let (profile, address) =
                match login_phase(&mut conn, &shared, peer, &intention.host.0, deadline).await {
                    Ok(joining) => joining,
                    Err(error) => {
                        // The server's own refusals are logged where they are made.
                        if let Some(name) = &conn.login_name
                            && let Some(reason) = lost_reason(&error)
                        {
                            info!("{name} ({}) lost connection: {reason}", conn.address);
                        }
                        return Err(error);
                    }
                };
            conn.set_deadline(None);
            let spawn = SpawnRequestFor {
                connection: id,
                profile: &profile,
                address,
            };
            conn.set_state(State::Configuration);
            let configured = configuration_phase(&mut conn, &shared, spawn).await?;
            conn.set_state(State::Play);
            play_phase(id, conn, &shared, profile, configured, address).await
        }
    }
}

// =============================================================================================
// Status
// =============================================================================================

/// The status handshake intent: dropped without an answer when `enable-status` is off
/// (vanilla ignores the request), answered through [`status_phase`] otherwise.
async fn status_intent(conn: &mut Conn, shared: &Shared) -> Result<()> {
    if !shared.settings.enable_status {
        return Ok(());
    }
    conn.set_state(State::Status);
    // The status exchange keeps the connection deadline from the accept: it is absolute,
    // so bytes trickled in slowly cannot hold the connection open past it (a normal ping
    // completes in milliseconds).
    status_phase(conn, shared).await
}

/// The protocol the status answer announces: a client whose protocol the mode accepts gets
/// its own number back, so its server list shows no mismatch; any other gets the canonical one.
fn status_protocol(game_version: plank_data::GameVersion, client: i32) -> i32 {
    if game_version.accepts_protocol(client) {
        client
    } else {
        game_version.protocol()
    }
}

async fn status_phase(conn: &mut Conn, shared: &Shared) -> Result<()> {
    let mut answered = false;
    loop {
        let packet = conn.read_packet().await?;
        match status::Serverbound::decode_packet(&packet)? {
            status::Serverbound::StatusRequest(_) if !answered => {
                answered = true;
                let mut status = shared.ports.status.status();
                status.protocol =
                    status_protocol(shared.settings.game_version, conn.client_protocol);
                let json = status.to_json();
                conn.send(&status::StatusResponse { json }).await?;
            }
            status::Serverbound::PingRequest(ping) => {
                conn.send(&status::PongResponse {
                    payload: ping.payload,
                })
                .await?;
                return Ok(());
            }
            other => {
                return Err(ConnectionError::Disconnected(format!(
                    "unexpected status packet {other:?}"
                )));
            }
        }
    }
}

// =============================================================================================
// Login
// =============================================================================================

async fn login_disconnect<T>(conn: &mut Conn, reason: TextComponent) -> Result<T> {
    let text = reason.to_plain_string();
    // Without a login start there is nothing to tell (status pings, port scanners); the
    // refusals worth a line there have their own, limited one.
    if let Some(name) = &conn.login_name {
        info!(
            "Disconnecting {name} ({}): {}",
            conn.address,
            log_line(&login_flow::english(&reason))
        );
    }
    conn.send(&login::LoginDisconnect {
        reason: JsonText(reason),
    })
    .await?;
    let _ = conn.writer.shutdown().await;
    Err(ConnectionError::Disconnected(text))
}

/// A refusal of a connection that has not named a player, at most once in a while for one
/// address.
fn log_unnamed_refusal(shared: &Shared, peer: SocketAddr, reason: &str) {
    let Some(held) = shared.unnamed.allow(peer.ip(), Instant::now()) else {
        return;
    };
    let address = shared.settings.loggable_address(peer);
    if held == 0 {
        info!("Disconnecting {address}: {}", log_line(reason));
    } else {
        info!(
            "Disconnecting {address}: {} ({held} more refused from this address since its last \
             line)",
            log_line(reason)
        );
    }
}

/// Why a connection ended, as its "lost connection" line says it; `None` for the server's own
/// disconnect, whose reason is told where it is made.
fn lost_reason(error: &ConnectionError) -> Option<String> {
    use std::io::ErrorKind;
    Some(match error {
        ConnectionError::Disconnected(_) => return None,
        ConnectionError::Timeout => "Timed out".to_owned(),
        ConnectionError::Closed => "Disconnected".to_owned(),
        ConnectionError::Io(error)
            if matches!(
                error.kind(),
                ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::BrokenPipe
                    | ErrorKind::UnexpectedEof
            ) =>
        {
            "Disconnected".to_owned()
        }
        other => log_line(&format!("Internal Exception: {other}")).into_owned(),
    })
}

/// Asks the game to disconnect the sessions this login replaces and waits for them to
/// leave, within the login deadline (`ServerLoginPacketListenerImpl`'s
/// `WAITING_FOR_DUPE_DISCONNECT`; the references do this after the admission checks and
/// before `login_finished`).
async fn wait_for_replaced_sessions(
    conn: &mut Conn,
    shared: &Shared,
    profile: &GameProfile,
    deadline: TokioInstant,
) -> Result<()> {
    let (gate, wait) = flume::bounded(1);
    shared.ports.game.disconnect_duplicates(profile, gate);
    let remaining = deadline.saturating_duration_since(TokioInstant::now());
    match tokio::time::timeout(remaining, wait.recv_async()).await {
        // A dropped game (shutdown) answers nothing: the join is refused later anyway.
        Ok(_) => Ok(()),
        Err(_) => login_disconnect(conn, login_flow::slow_login()).await,
    }
}

/// Reads one login packet, turning the total deadline and framing errors into kicks.
async fn read_login_packet(conn: &mut Conn) -> Result<Vec<u8>> {
    match conn.read_packet().await {
        Ok(packet) => Ok(packet),
        Err(ConnectionError::Timeout) => {
            debug!("login deadline expired while waiting for the client");
            login_disconnect(conn, login_flow::slow_login()).await
        }
        Err(ConnectionError::Frame(_)) => {
            login_disconnect(conn, login_flow::internal_exception("malformed packet")).await
        }
        Err(error) => Err(error),
    }
}

/// Ends the login for a packet the current step does not expect, as the official login
/// listener does: a query or cookie answer nobody asked for, or a packet out of turn.
/// `readable` is false for a packet that did not decode. Only the packet's name is used:
/// `Key` and `CustomQueryAnswer` carry ciphertext or proxy payloads.
async fn refuse_login_packet<T>(conn: &mut Conn, packet: &[u8], readable: bool) -> Result<T> {
    let name = split_packet_id(packet).ok().and_then(|(id, _)| {
        version_ids::table("26.4", "login", "serverbound").and_then(|table| table.name_of(id))
    });
    let reason = match name {
        // No cookie is ever asked for, so its answer is never decoded.
        Some("minecraft:cookie_response") => login_flow::unexpected_query_response(),
        Some("minecraft:custom_query_answer") if readable => {
            login_flow::unexpected_query_response()
        }
        Some("minecraft:hello") if readable => {
            login_flow::internal_exception("Unexpected hello packet")
        }
        Some("minecraft:key") if readable => {
            login_flow::internal_exception("Unexpected key packet")
        }
        Some("minecraft:login_acknowledged") if readable => {
            login_flow::internal_exception("Unexpected login acknowledgement packet")
        }
        Some("minecraft:options_applied") if readable => {
            login_flow::internal_exception("Unexpected options applied packet")
        }
        _ => login_flow::internal_exception("malformed packet"),
    };
    login_disconnect(conn, reason).await
}

/// Sends a clientbound login packet: through the adapter when canonical and session share the
/// table, else under the session's own packet name (26.4 renamed `hello` to `key` and
/// `login_compression` to `setup_compression`, so the name-keyed adapter cannot map them).
async fn send_login<P: Packet + Encode>(
    conn: &mut Conn,
    session_name: &str,
    packet: &P,
) -> Result<()> {
    let session = conn.adapter.session();
    if session == conn.adapter.canonical() {
        return conn.send(packet).await;
    }
    let id = version_ids::table(session.family(), "login", "clientbound")
        .and_then(|table| table.id_of(session_name))
        .ok_or_else(|| {
            ConnectionError::Disconnected(format!(
                "{} has no login packet {session_name}",
                session.family()
            ))
        })?;
    conn.send_untranslated(id, packet).await
}

/// Decides the identity of this login: encryption + `hasJoined` in online mode, the proxy
/// answer or an offline profile otherwise.
async fn login_phase(
    conn: &mut Conn,
    shared: &Shared,
    peer: SocketAddr,
    host: &str,
    deadline: TokioInstant,
) -> Result<(GameProfile, SocketAddr)> {
    let hello = {
        let packet = read_login_packet(conn).await?;
        match login::Serverbound::decode_packet(&packet) {
            Ok(login::Serverbound::Hello(hello)) => hello,
            Ok(_) => return refuse_login_packet(conn, &packet, true).await,
            Err(_) => return refuse_login_packet(conn, &packet, false).await,
        }
    };
    let hello_name = hello.name.0;
    conn.login_name = Some(log_text(&hello_name).into_owned());
    if shared.ports.login.proxy_online_mode() && !login_flow::is_reasonable_player_name(&hello_name)
    {
        debug!(
            "rejecting a login with an invalid name ({} characters)",
            hello_name.len()
        );
        return login_disconnect(conn, login_flow::internal_exception("Invalid player name")).await;
    }

    if conn.adapter.session() == plank_data::GameVersion::V26_4 {
        return login_phase_26_4(conn, shared, peer, host, &hello_name, deadline).await;
    }

    let online_mode = shared.ports.login.online_mode();
    let (profile, attempt_profile, address) = if online_mode {
        let authenticated = authenticate(conn, shared, peer, &hello_name, deadline).await?;
        let profile = profile_from_auth(authenticated, &hello_name);
        let attempt = Some(profile.clone());
        (profile, attempt, peer)
    } else {
        let forwarded = forwarded_identity(conn, shared, host).await?;
        match forwarded {
            Some(forwarded) => {
                let address = SocketAddr::new(forwarded.address, peer.port());
                let profile = profile_from_forward(forwarded, &hello_name);
                let attempt = Some(profile.clone());
                (profile, attempt, address)
            }
            None => (GameProfile::offline(&hello_name), None, peer),
        }
    };

    let attempt = LoginAttempt {
        name: &profile.name,
        address,
        profile: attempt_profile,
    };
    let profile = match shared.ports.login.login(attempt) {
        LoginDecision::Accept(profile) => profile,
        LoginDecision::Reject(reason) => {
            conn.login_name = Some(log_text(&profile.name).into_owned());
            conn.address = shared.settings.loggable_address(address);
            return login_disconnect(conn, reason).await;
        }
    };
    conn.login_name = Some(log_text(&profile.name).into_owned());
    conn.address = shared.settings.loggable_address(address);
    info!(
        "UUID of player {} is {}",
        log_text(&profile.name),
        profile.id
    );

    if let Some(threshold) = shared.settings.compression_threshold {
        send_login(
            conn,
            "minecraft:login_compression",
            &login::LoginCompression {
                threshold: VarInt(i32::try_from(threshold).unwrap_or(i32::MAX)),
            },
        )
        .await?;
        conn.set_compression(Some(threshold));
    }
    // After the admission checks and before the login finishes (`WAITING_FOR_DUPE_DISCONNECT`).
    wait_for_replaced_sessions(conn, shared, &profile, deadline).await?;
    send_login(
        conn,
        "minecraft:login_finished",
        &login::LoginFinished {
            profile: profile.clone(),
            session_id: shared.session_id,
        },
    )
    .await?;

    {
        let packet = read_login_packet(conn).await?;
        match login::Serverbound::decode_packet(&packet) {
            Ok(login::Serverbound::LoginAcknowledged(_)) => Ok((profile, address)),
            Ok(_) => refuse_login_packet(conn, &packet, true).await,
            Err(_) => refuse_login_packet(conn, &packet, false).await,
        }
    }
}

/// A serverbound 26.4 login packet the server models.
enum Login26_4 {
    Key(v26_4::KeyResponse),
    LoginAcknowledged,
    OptionsApplied,
    Other,
}

/// Decodes a serverbound 26.4 login packet by its 26.4 table name.
fn decode_login_26_4(packet: &[u8]) -> Result<Login26_4> {
    let (id, body) = split_packet_id(packet)?;
    let name = version_ids::table("26.4", "login", "serverbound")
        .and_then(|table| table.name_of(id))
        .unwrap_or("unknown");
    Ok(match name {
        "minecraft:hello" => {
            decode_exact::<login::Hello>(body)?;
            Login26_4::Other
        }
        "minecraft:key" => Login26_4::Key(decode_exact::<v26_4::KeyResponse>(body)?),
        "minecraft:custom_query_answer" => {
            decode_exact::<login::CustomQueryAnswer>(body)?;
            Login26_4::Other
        }
        "minecraft:login_acknowledged" => {
            decode_exact::<login::LoginAcknowledged>(body)?;
            Login26_4::LoginAcknowledged
        }
        "minecraft:options_applied" => {
            decode_exact::<v26_4::OptionsApplied>(body)?;
            Login26_4::OptionsApplied
        }
        _ => Login26_4::Other,
    })
}

/// Sends a clientbound login packet under its 26.4 name through the session's id table.
async fn send_login_named<P: Encode>(
    conn: &mut Conn,
    session_name: &str,
    packet: &P,
) -> Result<()> {
    let session = conn.adapter.session();
    let id = version_ids::table(session.family(), "login", "clientbound")
        .and_then(|table| table.id_of(session_name))
        .ok_or_else(|| {
            ConnectionError::Disconnected(format!(
                "{} has no login packet {session_name}",
                session.family()
            ))
        })?;
    conn.send_untranslated(id, packet).await
}

/// The 26.4 login sequence: X25519 key exchange and session check in online mode, then
/// `apply_options`/`options_applied`, optional compression setup, `login_finished` and the
/// acknowledgement before configuration.
#[allow(clippy::too_many_lines, reason = "the 26.4 login sequence in order")]
async fn login_phase_26_4(
    conn: &mut Conn,
    shared: &Shared,
    peer: SocketAddr,
    host: &str,
    hello_name: &str,
    deadline: TokioInstant,
) -> Result<(GameProfile, SocketAddr)> {
    let online_mode = shared.ports.login.online_mode();
    let (profile, attempt_profile, address, keys) = if online_mode {
        let (keys, authenticated) =
            authenticate_26_4(conn, shared, peer, hello_name, deadline).await?;
        let profile = profile_from_auth(authenticated, hello_name);
        let attempt = Some(profile.clone());
        (profile, attempt, peer, Some(keys))
    } else {
        let forwarded = forwarded_identity(conn, shared, host).await?;
        match forwarded {
            Some(forwarded) => {
                let address = SocketAddr::new(forwarded.address, peer.port());
                let profile = profile_from_forward(forwarded, hello_name);
                let attempt = Some(profile.clone());
                (profile, attempt, address, None)
            }
            None => (GameProfile::offline(hello_name), None, peer, None),
        }
    };

    let attempt = LoginAttempt {
        name: &profile.name,
        address,
        profile: attempt_profile,
    };

    if let Some(keys) = &keys {
        send_login_named(
            conn,
            "minecraft:apply_options",
            &v26_4::ApplyOptions {
                options: v26_4::Options(v26_4::Options::ENCRYPTION.0),
            },
        )
        .await?;
        {
            let packet = read_login_packet(conn).await?;
            match decode_login_26_4(&packet) {
                Ok(Login26_4::OptionsApplied) => {}
                Ok(_) => return refuse_login_packet(conn, &packet, true).await,
                Err(_) => return refuse_login_packet(conn, &packet, false).await,
            }
        }
        conn.enable_session_cipher(keys);
    }

    // 26.4 checks the admin lists and the player cap after the client confirmed the
    // connection options (`ServerLoginPacketListenerImpl.State.VERIFYING`, checked in its
    // tick), in online mode and offline mode alike.
    let profile = match shared.ports.login.login(attempt) {
        LoginDecision::Accept(profile) => profile,
        LoginDecision::Reject(reason) => {
            conn.login_name = Some(log_text(&profile.name).into_owned());
            conn.address = shared.settings.loggable_address(address);
            return login_disconnect(conn, reason).await;
        }
    };
    conn.login_name = Some(log_text(&profile.name).into_owned());
    conn.address = shared.settings.loggable_address(address);
    info!(
        "UUID of player {} is {}",
        log_text(&profile.name),
        profile.id
    );

    let threshold = shared.settings.compression_threshold;
    let options = if threshold.is_some() {
        v26_4::Options(v26_4::Options::COMPRESSION.0)
    } else {
        v26_4::Options(0)
    };
    if let Some(threshold) = threshold {
        send_login_named(
            conn,
            "minecraft:setup_compression",
            &v26_4::SetupCompression {
                threshold: VarInt(i32::try_from(threshold).unwrap_or(i32::MAX)),
            },
        )
        .await?;
    }
    // After the admission checks and before the login finishes (`WAITING_FOR_DUPE_DISCONNECT`).
    wait_for_replaced_sessions(conn, shared, &profile, deadline).await?;
    send_login_named(
        conn,
        "minecraft:login_finished",
        &v26_4::LoginFinished {
            profile: profile.clone(),
            session_id: shared.session_id,
            options,
        },
    )
    .await?;

    {
        let packet = read_login_packet(conn).await?;
        match decode_login_26_4(&packet) {
            Ok(Login26_4::LoginAcknowledged) => {
                if let Some(threshold) = threshold {
                    conn.set_compression(Some(threshold));
                }
                Ok((profile, address))
            }
            Ok(_) => refuse_login_packet(conn, &packet, true).await,
            Err(_) => refuse_login_packet(conn, &packet, false).await,
        }
    }
}

/// The 26.4 online-mode key exchange and session-service check, mapping failures to kicks.
async fn authenticate_26_4(
    conn: &mut Conn,
    shared: &Shared,
    peer: SocketAddr,
    name: &str,
    deadline: TokioInstant,
) -> Result<(SessionKeys, AuthenticatedProfile)> {
    let Ok(pair) = SessionKeyPair::generate() else {
        return login_disconnect(conn, login_flow::internal_exception("random source")).await;
    };
    let Ok(salt_bytes) = crypto::random_bytes::<8>() else {
        return login_disconnect(conn, login_flow::internal_exception("random source")).await;
    };
    let salt = i64::from_be_bytes(salt_bytes);
    send_login_named(
        conn,
        "minecraft:key",
        &v26_4::KeyRequest {
            salt,
            server_id: BoundedString::from("server"),
            public_key: BoundedByteArray(pair.public_key_der()),
            should_authenticate: true,
        },
    )
    .await?;

    let response = {
        let packet = read_login_packet(conn).await?;
        match decode_login_26_4(&packet) {
            Ok(Login26_4::Key(response)) => response,
            Ok(_) => return refuse_login_packet(conn, &packet, true).await,
            Err(_) => return refuse_login_packet(conn, &packet, false).await,
        }
    };
    let Ok(client) = PublicPeerInfo::from_der(name, &response.client_key.0) else {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    };
    let server = PublicPeerInfo {
        name: "server".to_owned(),
        public_key: pair.public_key(),
    };
    let shared_secret = pair.shared_secret(&client.public_key);
    let Ok(keys) = SessionKeys::derive(
        &shared_secret,
        SessionCommonInfo {
            protocol_version: conn.client_protocol,
            salt,
            authentication_requested: true,
        },
        server,
        client,
    ) else {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    };
    if !login_flow::key_signature_matches(&keys.integrity_digest(), &response.signature) {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    }

    let query = SessionQuery {
        username: name.to_owned(),
        server_hash: keys.authentication_digest(),
        ip: shared.settings.prevent_proxy_connections.then(|| peer.ip()),
    };
    match auth_call(conn, shared, query, deadline).await? {
        AuthOutcome::Profile(profile) => Ok((keys, profile)),
        AuthOutcome::Unverified => {
            info!(
                "Username '{}' tried to join with an invalid session",
                log_text(name)
            );
            login_disconnect(conn, login_flow::unverified_username()).await
        }
        AuthOutcome::Unavailable => {
            warn!("Couldn't verify username because servers are unavailable");
            login_disconnect(conn, login_flow::authservers_down()).await
        }
    }
}

fn profile_from_auth(authenticated: AuthenticatedProfile, name: &str) -> GameProfile {
    // Vanilla and Paper use the `GameProfile` the session server returns (both versions);
    // the client's `hello` name only stands in when the answer carried none.
    let returned = authenticated.name.filter(|returned| !returned.is_empty());
    GameProfile {
        id: authenticated.id,
        name: returned.unwrap_or_else(|| name.to_owned()),
        properties: authenticated.properties,
    }
}

fn profile_from_forward(forwarded: ForwardedPlayer, hello_name: &str) -> GameProfile {
    GameProfile {
        id: forwarded.uuid,
        // Velocity forwards the name; BungeeCord only sends a UUID, so `hello` is the name.
        name: forwarded.name.unwrap_or_else(|| hello_name.to_owned()),
        properties: forwarded.properties,
    }
}

/// Runs the encryption request and the `hasJoined` check, mapping every failure to a kick.
async fn authenticate(
    conn: &mut Conn,
    shared: &Shared,
    peer: SocketAddr,
    name: &str,
    deadline: TokioInstant,
) -> Result<AuthenticatedProfile> {
    let Ok(challenge) = crypto::random_bytes::<{ login_flow::CHALLENGE_LEN }>() else {
        return login_disconnect(conn, login_flow::internal_exception("random source")).await;
    };
    let public_key = shared.server_key().public_der();
    send_login(
        conn,
        "minecraft:hello",
        &login::EncryptionRequest {
            server_id: BoundedString::from(""),
            public_key: ByteArray(public_key.clone()),
            challenge: ByteArray(challenge.to_vec()),
            should_authenticate: true,
        },
    )
    .await?;

    let key = {
        let packet = read_login_packet(conn).await?;
        match login::Serverbound::decode_packet(&packet) {
            Ok(login::Serverbound::Key(key)) => key,
            Ok(_) => return refuse_login_packet(conn, &packet, true).await,
            Err(_) => return refuse_login_packet(conn, &packet, false).await,
        }
    };

    let server_key = shared.server_key();
    let Ok(secret) = server_key.decrypt(&key.key_bytes.0) else {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    };
    if secret.len() != login_flow::SECRET_LEN {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    }
    let Ok(decrypted_challenge) = server_key.decrypt(&key.encrypted_challenge.0) else {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    };
    if !login_flow::challenge_matches(&challenge, &decrypted_challenge) {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    }
    let Ok(secret): std::result::Result<[u8; 16], _> = secret.try_into() else {
        return login_disconnect(conn, login_flow::protocol_error()).await;
    };

    conn.enable_cipher(&secret);
    let hash = crypto::server_hash("", &secret, &public_key);
    let query = SessionQuery {
        username: name.to_owned(),
        server_hash: hash,
        ip: shared.settings.prevent_proxy_connections.then(|| peer.ip()),
    };
    match auth_call(conn, shared, query, deadline).await? {
        AuthOutcome::Profile(profile) => Ok(profile),
        AuthOutcome::Unverified => {
            info!(
                "Username '{}' tried to join with an invalid session",
                log_text(name)
            );
            login_disconnect(conn, login_flow::unverified_username()).await
        }
        AuthOutcome::Unavailable => {
            warn!("Couldn't verify username because servers are unavailable");
            login_disconnect(conn, login_flow::authservers_down()).await
        }
    }
}

/// Calls the blocking authenticator with one of the 32 permits held **inside** the blocking
/// closure: a login that hits the deadline is kicked but keeps its slot until the HTTP call
/// returns.
async fn auth_call(
    conn: &mut Conn,
    shared: &Shared,
    query: SessionQuery,
    deadline: TokioInstant,
) -> Result<AuthOutcome> {
    // The deadline may already have passed while a stream of ignored packets kept the read path
    // busy; never schedule an HTTP call (or wait for a permit) after expiry.
    if TokioInstant::now() >= deadline {
        debug!("login deadline expired before scheduling the session check");
        return login_disconnect(conn, login_flow::slow_login()).await;
    }
    let permit: tokio::sync::OwnedSemaphorePermit =
        match tokio::time::timeout_at(deadline, Arc::clone(&shared.auth_slots).acquire_owned())
            .await
        {
            Ok(Ok(permit)) => permit,
            Ok(Err(_)) => {
                return login_disconnect(conn, login_flow::internal_exception("auth unavailable"))
                    .await;
            }
            Err(_) => {
                debug!("login deadline expired while waiting for an auth slot");
                return login_disconnect(conn, login_flow::slow_login()).await;
            }
        };
    if TokioInstant::now() >= deadline {
        drop(permit);
        debug!("login deadline expired before the session check was spawned");
        return login_disconnect(conn, login_flow::slow_login()).await;
    }
    let authenticator = Arc::clone(&shared.ports.authenticator);
    let task = tokio::task::spawn_blocking(move || {
        let _permit: tokio::sync::OwnedSemaphorePermit = permit;
        authenticator.has_joined(&query)
    });
    match tokio::time::timeout_at(deadline, task).await {
        Ok(Ok(outcome)) => Ok(outcome),
        Ok(Err(_)) => Ok(AuthOutcome::Unavailable),
        Err(_) => {
            debug!("login deadline expired while the session server was being asked");
            login_disconnect(conn, login_flow::slow_login()).await
        }
    }
}

/// Resolves the proxy identity in offline mode: `BungeeCord` parses the handshake host first,
/// then Velocity's answer (when requested) overwrites address and profile (design D13).
async fn forwarded_identity(
    conn: &mut Conn,
    shared: &Shared,
    host: &str,
) -> Result<Option<ForwardedPlayer>> {
    let mut forwarded = match shared.ports.forwarding.bungee_host(host) {
        Ok(forwarded) => forwarded,
        Err(error) => return login_disconnect(conn, login_flow::bungee_error(&error)).await,
    };
    if let Some(protocol) = shared.ports.forwarding.velocity_request() {
        let payload = velocity_query(conn, protocol).await?;
        match shared.ports.forwarding.velocity_answer(payload.as_deref()) {
            Ok(player) => forwarded = Some(player),
            Err(error) => return login_disconnect(conn, login_flow::velocity_error(&error)).await,
        }
    }
    Ok(forwarded)
}

/// Sends the Velocity login query and waits for the answer with the right transaction id.
async fn velocity_query(conn: &mut Conn, protocol: u8) -> Result<Option<Vec<u8>>> {
    let Ok(channel) = Identifier::parse(VELOCITY_CHANNEL) else {
        return login_disconnect(
            conn,
            login_flow::internal_exception("invalid query channel"),
        )
        .await;
    };
    let Ok(bytes) = crypto::random_bytes::<4>() else {
        return login_disconnect(conn, login_flow::internal_exception("random source")).await;
    };
    let transaction_id = i32::from_le_bytes(bytes);
    conn.send(&login::CustomQuery {
        transaction_id: VarInt(transaction_id),
        channel,
        payload: BoundedRawBytes(vec![protocol]),
    })
    .await?;

    {
        // The forwarding answer is the one large packet of the login.
        conn.decoder
            .set_limits(VELOCITY_ANSWER_LIMIT, VELOCITY_ANSWER_LIMIT);
        let packet = read_login_packet(conn).await?;
        conn.apply_state_limits();
        match login::Serverbound::decode_packet(&packet) {
            Ok(login::Serverbound::CustomQueryAnswer(answer)) => {
                if answer.transaction_id.0 != transaction_id {
                    return login_disconnect(conn, login_flow::unexpected_query_response()).await;
                }
                Ok(answer.payload.map(|payload| payload.0))
            }
            Ok(_) => refuse_login_packet(conn, &packet, true).await,
            Err(_) => refuse_login_packet(conn, &packet, false).await,
        }
    }
}

// =============================================================================================
// Configuration
// =============================================================================================

/// Who the configuration phase prepares a spawn for.
struct SpawnRequestFor<'a> {
    connection: ConnectionId,
    profile: &'a GameProfile,
    address: SocketAddr,
}

/// The configuration phase (vanilla's configuration tasks): the initial packets, the known
/// packs exchange and the registries, then the spawn preparation (`PrepareSpawnTask`): the
/// game loads the player's data and the chunks around their spawn while this loop keeps the
/// connection alive, and `finish_configuration` goes out once the game opens the gate.
///
/// A connection that fails after the game was asked to prepare tells the game it left, so the
/// preparation is dropped.
async fn configuration_phase(
    conn: &mut Conn,
    shared: &Shared,
    spawn: SpawnRequestFor<'_>,
) -> Result<ConfiguredClient> {
    let mut asked = false;
    let result = configuration_loop(conn, shared, &spawn, &mut asked).await;
    if let Err(error) = &result {
        let reason = conn
            .reason
            .take()
            .or_else(|| lost_reason(error))
            .unwrap_or_else(|| "Disconnected".to_owned());
        info!(
            "{} ({}) lost connection: {}",
            log_text(&spawn.profile.name),
            spawn.profile.id,
            log_line(&reason)
        );
        if asked {
            shared.ports.game.leave(spawn.connection);
        }
    }
    result
}

/// One resource pack answer in configuration: declining a required pack disconnects (the
/// common listener's rule); a terminal answer finishes the pack task, a non-terminal one
/// (`ACCEPTED`, `DOWNLOADED`) leaves it running. Returns whether the task is done.
async fn handle_pack_answer(
    conn: &mut Conn,
    plan: &ConfigurationPlan,
    spawn: &SpawnRequestFor<'_>,
    response: &cfg::ResourcePackResponse,
) -> Result<bool> {
    let action = response.action.0;
    if action == cfg::resource_pack_action::DECLINED && plan.resource_pack_required {
        info!(
            "Disconnecting {} due to resource pack {} rejection",
            log_text(&spawn.profile.name),
            response.id
        );
        return config_disconnect(
            conn,
            TextComponent::translatable("multiplayer.requiredTexturePrompt.disconnect", vec![]),
        )
        .await;
    }
    Ok(cfg::resource_pack_action::is_terminal(action))
}

/// Sends the registry packets for a known-packs answer: data-free when the client echoed
/// the offer exactly, full data otherwise (vanilla's `SynchronizeRegistriesTask`).
async fn send_registries(
    conn: &mut Conn,
    plan: &ConfigurationPlan,
    offered: &[KnownPack],
    response: &cfg::SelectKnownPacksResponse,
) -> Result<()> {
    let registries = if response.packs == offered {
        &plan.registries
    } else {
        info!(
            "Client answered {} known packs instead of the core pack; sending full registry data",
            response.packs.len()
        );
        &plan.registries_with_data
    };
    for packet in registries {
        conn.send_raw(packet).await?;
    }
    Ok(())
}

/// Asks the game to prepare the spawn (`PrepareSpawnTask`) and stores the answer gate.
fn ask_prepare_spawn(
    shared: &Shared,
    spawn: &SpawnRequestFor<'_>,
    gate: &mut Option<flume::Receiver<SpawnGate>>,
) {
    let (tx, rx) = flume::bounded(1);
    shared.ports.game.prepare_spawn(SpawnRequest {
        connection: spawn.connection,
        profile: spawn.profile.clone(),
        address: Some(spawn.address),
        gate: tx,
    });
    *gate = Some(rx);
}

/// What the configuration phase hands to play: the client's settings and the keep-alive
/// latency measured there (vanilla's `CommonListenerCookie` fields).
struct ConfiguredClient {
    /// Client settings, if the client sent them during configuration.
    client_info: Option<ClientInformation>,
    /// The smoothed keep-alive round trip, in milliseconds.
    latency_ms: i32,
}

#[allow(clippy::too_many_lines, reason = "one arm per configuration packet")]
async fn configuration_loop(
    conn: &mut Conn,
    shared: &Shared,
    spawn: &SpawnRequestFor<'_>,
    asked: &mut bool,
) -> Result<ConfiguredClient> {
    let plan = shared.ports.configuration.plan();
    conn.set_state(State::Configuration);
    // The known packs request names the core pack of the client's own release.
    let (opening, offered_packs) = plan.opening(conn.client_protocol);
    for packet in opening {
        conn.send_raw(packet).await?;
    }

    let mut client_info = None;
    let mut keep_alive_pending: Option<i64> = None;
    let mut keep_alive_sent = Instant::now();
    let mut latency_ms: i32 = 0;
    let started = Instant::now();
    let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + KEEP_ALIVE_INTERVAL,
        KEEP_ALIVE_INTERVAL,
    );
    // The spawn preparation's answer, while the game prepares it.
    let mut gate: Option<flume::Receiver<SpawnGate>> = None;
    // The same packet rate limit as in play, applied to every configuration packet before
    // it is decoded, and the known-packs answer is accepted once (vanilla's registries
    // task finishes on the first answer).
    let mut limiter = PacketLimiter::all_packets();
    let mut packs_answered = false;
    // The resource pack task (vanilla's `ServerResourcePackConfigurationTask`): after the
    // registries the pack is pushed, and the spawn preparation waits for a terminal answer.
    let mut registries_sent = false;
    let mut pack_sent = false;
    // Set once `finish_configuration` went out: only then may the client answer it.
    let mut finish_sent = false;
    let mut pack_done = plan.resource_pack_push.is_none();
    // The whole phase, shortened once `finish_configuration` is out.
    let mut deadline = TokioInstant::now() + CONFIGURATION_TIMEOUT;

    loop {
        if TokioInstant::now() >= deadline {
            let reason = TextComponent::translatable("disconnect.timeout", vec![]);
            return config_disconnect(conn, reason).await;
        }
        // Drain every complete packet before waiting for more bytes.
        while let Some(packet) = conn.next_frame()? {
            if !limiter.allow(Instant::now()) {
                return config_disconnect(conn, packet_rate_reason()).await;
            }
            let packet = conn.translate_serverbound(&packet)?;
            match cfg::Serverbound::decode_packet(&packet)? {
                cfg::Serverbound::ClientInformation(info) => client_info = Some(info.0),
                cfg::Serverbound::SelectKnownPacks(_) if packs_answered => {
                    trace!("ignoring a second select_known_packs answer");
                }
                cfg::Serverbound::SelectKnownPacks(response) => {
                    packs_answered = true;
                    send_registries(conn, &plan, offered_packs, &response).await?;
                    registries_sent = true;
                    if let Some(push) = &plan.resource_pack_push
                        && !pack_sent
                    {
                        conn.send_raw(push).await?;
                        pack_sent = true;
                    }
                }
                cfg::Serverbound::ResourcePack(response) => {
                    if handle_pack_answer(conn, &plan, spawn, &response).await? {
                        pack_done = true;
                    }
                }
                cfg::Serverbound::FinishConfiguration(_) if !finish_sent => {
                    // `finishCurrentTask` throws for a task that is not the current one.
                    let reason =
                        login_flow::internal_exception("Unexpected request for task finish");
                    return config_disconnect(conn, reason).await;
                }
                cfg::Serverbound::FinishConfiguration(_) => {
                    return Ok(ConfiguredClient {
                        client_info,
                        latency_ms,
                    });
                }
                cfg::Serverbound::KeepAlive(reply) => {
                    if keep_alive_pending == Some(reply.id) {
                        keep_alive_pending = None;
                        let rtt = i32::try_from(keep_alive_sent.elapsed().as_millis())
                            .unwrap_or(i32::MAX);
                        // `ServerCommonPacketListenerImpl.handleKeepAlive`: a smoothed
                        // average, carried into play by the listener cookie.
                        latency_ms = latency_ms.wrapping_mul(3).wrapping_add(rtt) / 4;
                        trace!("configuration keep-alive rtt {rtt} ms (latency {latency_ms} ms)");
                    } else {
                        let reason = TextComponent::translatable("disconnect.timeout", vec![]);
                        return config_disconnect(conn, reason).await;
                    }
                }
                other => trace!("ignoring configuration packet {other:?}"),
            }
            // `PrepareSpawnTask` starts once the registries are sent and the resource pack
            // task is done (immediately when no pack is configured).
            if registries_sent && pack_done && !*asked {
                ask_prepare_spawn(shared, spawn, &mut gate);
                *asked = true;
            }
        }

        let waiting = gate.clone();
        tokio::select! {
            filled = conn.fill() => filled?,
            // The top of the loop disconnects.
            () = tokio::time::sleep_until(deadline) => {}
            _ = ticker.tick() => {
                let elapsed = keep_alive_sent.elapsed();
                if keep_alive_pending.is_some() {
                    // Paper - a pending reply gets 30 seconds, not one interval.
                    if elapsed >= KEEP_ALIVE_TIMEOUT {
                        let reason = TextComponent::translatable("disconnect.timeout", vec![]);
                        return config_disconnect(conn, reason).await;
                    }
                } else {
                    let challenge = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
                    keep_alive_pending = Some(challenge);
                    keep_alive_sent = Instant::now();
                    conn.send(&cfg::KeepAlive { id: challenge }).await?;
                }
            }
            outcome = async {
                match &waiting {
                    Some(rx) => rx.recv_async().await,
                    None => std::future::pending().await,
                }
            }, if waiting.is_some() => {
                gate = None;
                match outcome {
                    Ok(SpawnGate::Ready) => {
                        conn.send_raw(&plan.finish).await?;
                        finish_sent = true;
                        deadline = deadline.min(TokioInstant::now() + FINISH_ACK_TIMEOUT);
                    }
                    Ok(SpawnGate::Refused(reason)) => return config_disconnect(conn, reason).await,
                    Err(_) => {
                        // The game stopped before the spawn was ready.
                        let reason = TextComponent::translatable(
                            "multiplayer.disconnect.server_shutdown",
                            vec![],
                        );
                        return config_disconnect(conn, reason).await;
                    }
                }
            }
        }
    }
}

async fn config_disconnect<T>(conn: &mut Conn, reason: TextComponent) -> Result<T> {
    let text = reason.to_plain_string();
    conn.reason = Some(login_flow::english(&reason));
    conn.send(&cfg::Disconnect { reason }).await?;
    let _ = conn.writer.shutdown().await;
    Err(ConnectionError::Disconnected(text))
}

// =============================================================================================
// Play
// =============================================================================================

/// Tells the game a connection is gone on every exit, including a panic in the reader task:
/// the game then runs the quit path, which saves the player. Without it a panicking task would
/// leave the player in the level forever (its sink is only dropped when the game removes it).
struct LeaveOnDrop {
    game: Arc<dyn GameGateway>,
    connection: ConnectionId,
    /// Why the connection ended, when the reader knows better than "Disconnected".
    reason: Option<String>,
}

impl Drop for LeaveOnDrop {
    fn drop(&mut self) {
        match self.reason.take() {
            Some(reason) => self.game.lost(self.connection, reason),
            None => self.game.leave(self.connection),
        }
    }
}

/// Takes a packet's size from the connection's byte budget and then from the server's,
/// waiting until both have room. Dropping the result releases it.
async fn hold_bytes(
    connection: &Arc<Semaphore>,
    total: &Arc<Semaphore>,
    len: usize,
) -> std::result::Result<PacketHold, AcquireError> {
    let bytes = u32::try_from(len.min(INBOUND_BYTES_PER_CONNECTION)).unwrap_or(u32::MAX);
    let own = Arc::clone(connection).acquire_many_owned(bytes).await?;
    let shared = Arc::clone(total).acquire_many_owned(bytes).await?;
    Ok(Box::new((own, shared)))
}

#[allow(
    clippy::too_many_lines,
    reason = "join, reader and writer in one sequence"
)]
async fn play_phase(
    id: ConnectionId,
    conn: Conn,
    shared: &Shared,
    profile: GameProfile,
    configured: ConfiguredClient,
    peer: SocketAddr,
) -> Result<()> {
    let Conn {
        mut reader,
        writer,
        mut decoder,
        encoder,
        mut read_buf,
        cipher,
        state,
        adapter,
        client_protocol: _,
        deadline: _,
        address: _,
        login_name: _,
        reason: _,
        pending: _,
        preplay: _,
    } = conn;
    let (read_cipher, write_cipher) = match cipher {
        Some(pair) => (Some(pair.read), Some(pair.write)),
        None => (None, None),
    };
    let writer_adapter = adapter.clone();

    let (tx, rx) = flume::bounded(QUEUE_CAPACITY);
    // The queue's bounds are on messages and packet bytes: the sink counts what is
    // unflushed or queued, the writer subtracts each batch it takes and the bytes it writes.
    let pending = Arc::new(AtomicUsize::new(0));
    let pending_bytes = Arc::new(AtomicUsize::new(0));
    let held_bytes = Arc::new(AtomicUsize::new(0));
    let name = profile.name.clone();
    // Also on a panic: the quit path must run to save the player.
    let mut leave = LeaveOnDrop {
        game: Arc::clone(&shared.ports.game),
        connection: id,
        reason: None,
    };
    let mut sink = QueueSink::new(
        tx,
        Arc::clone(&pending),
        Arc::clone(&pending_bytes),
        Arc::clone(&held_bytes),
    );
    let removed = sink.removed();
    shared.ports.game.join(JoinRequest {
        connection: id,
        profile,
        client_info: configured.client_info,
        latency_ms: configured.latency_ms,
        address: Some(peer),
        sink: Box::new(sink),
    });
    let dropped = Arc::clone(&shared.dropped_packets);
    // The writer tells the reader when the game closed the connection (a kick reaches the
    // writer as `Close`): the reader then stops instead of reading on until EOF.
    let stop = Arc::new(ReaderStop::new());
    let write = write_loop(
        writer,
        encoder,
        rx,
        write_cipher,
        writer_adapter,
        pending,
        pending_bytes,
        held_bytes,
        dropped,
        Arc::clone(&stop),
    );
    let writer_task = tokio::spawn(run_writer(write, removed, Arc::clone(&stop)));

    // Decoded packets wait in this connection's own bounded queue; the forwarder hands
    // them to the game. When the queue is full the reader waits in `send_async` below
    // (backpressure), and after a stop it only drains and discards.
    let (inbound_tx, inbound_rx) = flume::bounded(INBOUND_QUEUE_CAPACITY);
    let forwarder_stop = Arc::clone(&stop);
    let forwarder_game = Arc::clone(&shared.ports.game);
    let forwarder = tokio::spawn(async move {
        while let Ok((mut packet, mut hold)) = inbound_rx.recv_async().await {
            // Queueing never blocks this task: when the game's network credits are all
            // in use the packet comes back and the forwarder waits (asynchronously)
            // for the loop to receive one and hand a credit back. The reader pauses
            // behind its bounded queue meanwhile, not a runtime thread.
            while !forwarder_stop.is_stopped() {
                match forwarder_game.packet_held(id, packet, hold) {
                    Ok(()) => break,
                    Err((returned, kept)) => {
                        packet = returned;
                        hold = kept;
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }
            }
        }
    });

    let connection_bytes = Arc::new(Semaphore::new(INBOUND_BYTES_PER_CONNECTION));
    let total_bytes = Arc::clone(&shared.inbound_bytes);
    let session = adapter.session();
    let serverbound_ids = version_ids::table(session.family(), "play", "serverbound");
    let mut limiter = PacketLimiter::all_packets();
    let mut read_cipher = read_cipher;
    let result = async {
        loop {
            if stop.is_stopped() {
                return Err::<(), _>(ConnectionError::Disconnected(
                    "the connection was closed".to_owned(),
                ));
            }
            while let Some(packet) = decoder.next_packet()? {
                if stop.is_stopped() {
                    return Err::<(), _>(ConnectionError::Disconnected(
                        "the connection was closed".to_owned(),
                    ));
                }
                // An id the protocol has no entry for closes the connection (vanilla
                // refuses it in the codec): kick through the game, then stop reading.
                let (raw_id, _) = split_packet_id(&packet)?;
                let known = serverbound_ids.is_some_and(|table| table.name_of(raw_id).is_some());
                if !known {
                    let reason = unknown_packet_reason(raw_id);
                    let text = reason.to_plain_string();
                    shared.ports.game.kick(id, reason);
                    stop.stop();
                    return Err::<(), _>(ConnectionError::Disconnected(text));
                }
                // The packet rate limit runs here, before the packet is queued to the
                // game: over the rate there is nothing left to forward.
                if !limiter.allow(Instant::now()) {
                    let reason = packet_rate_reason();
                    let text = reason.to_plain_string();
                    shared.ports.game.kick(id, reason);
                    stop.stop();
                    return Err::<(), _>(ConnectionError::Disconnected(text));
                }
                let packet = adapter.serverbound(state, &packet)?;
                let decoded = play::Serverbound::decode_packet(&packet)?;
                if let play::Serverbound::Unknown(unknown) = &decoded {
                    // A real packet this server does not model yet: counted above, then
                    // ignored here instead of forwarded as an opaque body.
                    trace!(
                        "ignoring unmodelled play packet {:#04x} ({} bytes)",
                        unknown.id,
                        unknown.body.len()
                    );
                    continue;
                }
                // Wait for room in the byte budgets before queueing: the reader stops
                // reading meanwhile.
                let hold = tokio::select! {
                    hold = hold_bytes(&connection_bytes, &total_bytes, packet.len()) => hold.ok(),
                    () = stop.notify.notified() => None,
                };
                let Some(hold) = hold else {
                    return Err::<(), _>(ConnectionError::Disconnected(
                        "the connection was closed".to_owned(),
                    ));
                };
                if inbound_tx.send_async((decoded, hold)).await.is_err() {
                    return Err::<(), _>(ConnectionError::Disconnected(
                        "the connection was closed".to_owned(),
                    ));
                }
            }
            let read = tokio::select! {
                read = tokio::time::timeout(READ_TIMEOUT, reader.read(&mut read_buf)) => {
                    Some(read.map_err(|_| ConnectionError::Timeout)??)
                }
                () = stop.notify.notified() => None,
            };
            let Some(n) = read else {
                return Err::<(), _>(ConnectionError::Disconnected(
                    "the connection was closed".to_owned(),
                ));
            };
            if n == 0 {
                return Err::<(), _>(ConnectionError::Closed);
            }
            let chunk = &mut read_buf[..n];
            if let Some(cipher) = &mut read_cipher {
                cipher.decrypt(chunk);
            }
            decoder.queue(chunk);
        }
    }
    .await;

    debug!("{} ({id}) reader finished: {result:?}", log_text(&name));
    // The forwarder ends when the queue's sender is gone; it has handed every queued
    // packet to the game (or discarded them after a stop) before the leave below, so the
    // game sees this connection's packets in order and its leave last.
    drop(inbound_tx);
    let _ = forwarder.await;
    // After a stop the game closed the connection and knows why.
    if !stop.is_stopped()
        && let Err(error) = &result
    {
        leave.reason = lost_reason(error).filter(|reason| reason != "Disconnected");
    }
    // Tell the game now: it drops the sink when it removes the player, which ends the writer
    // waited for below, after [`WRITER_GRACE`] at the latest. On a panic the guard still runs
    // while unwinding.
    drop(leave);
    let _ = writer_task.await;
    if stop.is_stopped() {
        // Forwarding has stopped; drain the socket briefly (see `CLOSE_GRACE`) instead of
        // dropping the read half onto whatever the client still sends.
        let deadline = Instant::now() + CLOSE_GRACE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, reader.read(&mut read_buf)).await {
                Ok(Ok(0) | Err(_)) | Err(_) => break,
                Ok(Ok(_)) => {}
            }
        }
    }
    result
}

#[allow(
    clippy::too_many_arguments,
    reason = "one per writer input: halves, cipher, adapter, the queue counters, stop"
)]
async fn write_loop<W: AsyncWrite + Unpin>(
    mut writer: W,
    encoder: FrameEncoder,
    rx: flume::Receiver<Batch>,
    mut cipher: Option<Cfb8>,
    adapter: VersionAdapter,
    pending: Arc<AtomicUsize>,
    pending_bytes: Arc<AtomicUsize>,
    held_bytes: Arc<AtomicUsize>,
    dropped: Arc<AtomicU64>,
    stop: Arc<ReaderStop>,
) {
    let mut buffer = Vec::with_capacity(64 * 1024);
    // The packet bytes of the messages in `buffer`: held until it is written.
    let mut buffered = 0;
    'batches: while let Ok(batch) = rx.recv_async().await {
        // The batch left the queue: its messages and packet bytes no longer count against
        // the sink's bounds.
        pending.fetch_sub(batch.len(), Ordering::Relaxed);
        let bytes: usize = batch
            .iter()
            .map(|message| match message {
                Outbound::Packet(packet) => packet.len(),
                Outbound::Flush | Outbound::Close => 0,
            })
            .sum();
        pending_bytes.fetch_sub(bytes, Ordering::Relaxed);
        for message in batch {
            // A kick reaches this writer as `Close`: stop the reader before the tail is
            // even written, so nothing more it sends can be forwarded.
            if matches!(message, Outbound::Close) {
                stop.stop();
            }
            if let Outbound::Packet(packet) = &message {
                buffered += packet.len();
            }
            if !write_message(
                message,
                &mut writer,
                &encoder,
                &mut buffer,
                &mut cipher,
                &adapter,
                &dropped,
            )
            .await
            {
                stop.stop();
                break 'batches;
            }
            // An empty buffer: everything so far was written (or dropped).
            if buffer.is_empty() && buffered > 0 {
                held_bytes.fetch_sub(buffered, Ordering::Relaxed);
                buffered = 0;
            }
        }
    }
    // The sink is gone (the game removed the player): the reader has nothing to feed.
    stop.stop();
    if flush_writer(&mut writer, &mut buffer, &mut cipher)
        .await
        .is_ok()
    {
        held_bytes.fetch_sub(buffered, Ordering::Relaxed);
    }
}

/// Runs a connection's writer to its end. Once the game has removed the player (`removed`)
/// the writer has [`WRITER_GRACE`] to finish: a client that does not read must not keep its
/// queue. Dropping the writer frees the queue and closes its half of the socket.
async fn run_writer(
    writer: impl Future<Output = ()>,
    removed: tokio::sync::oneshot::Receiver<()>,
    stop: Arc<ReaderStop>,
) {
    tokio::pin!(writer);
    tokio::select! {
        () = &mut writer => return,
        _ = removed => {}
    }
    if tokio::time::timeout(WRITER_GRACE, writer).await.is_err() {
        debug!("a removed player's connection did not take what was left: closing it");
        stop.stop();
    }
}

/// The log line of a clientbound packet the version adapter could not translate: the fixed
/// prefix the tests and the packet check tool match, then the packet's id, its name and the
/// error.
pub const DROPPED_PACKET_LOG: &str = "dropping a play packet";

/// The exact line logged for an untranslatable packet.
pub fn dropped_packet_line(id: i32, name: &str, error: impl std::fmt::Display) -> String {
    format!("{DROPPED_PACKET_LOG} {id} ({name}): {error}")
}

/// Writes one queued message, flushing on an explicit flush or a large buffer; `false` when
/// the writer is done (the connection closed or a write failed).
async fn write_message<W: AsyncWrite + Unpin>(
    message: Outbound,
    writer: &mut W,
    encoder: &FrameEncoder,
    buffer: &mut Vec<u8>,
    cipher: &mut Option<Cfb8>,
    adapter: &VersionAdapter,
    dropped: &AtomicU64,
) -> bool {
    // Every clientbound packet of the session passes through the adapter, which maps the
    // packet id and the ids inside the payload to the client's game version. A rejected
    // packet is dropped, without ending the batch.
    let is_flush = message == Outbound::Flush;
    let result = match message {
        Outbound::Packet(packet) => match adapter.clientbound_cow(State::Play, &packet) {
            Ok(packet) => {
                tap::record(adapter.session(), State::Play, &packet);
                encode_into(encoder, &packet, buffer)
            }
            Err(error) => {
                let (id, name) = plank_protocol::frame::split_packet_id(&packet).map_or(
                    (-1, "unknown"),
                    |(id, _)| {
                        let name = plank_protocol::version_ids::table(
                            adapter.canonical().family(),
                            "play",
                            "clientbound",
                        )
                        .and_then(|table| table.name_of(id))
                        .unwrap_or("unknown");
                        (id, name)
                    },
                );
                warn!("{}", dropped_packet_line(id, name, error));
                dropped.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        },
        Outbound::Flush => Ok(()),
        Outbound::Close => {
            let _ = flush_writer(writer, buffer, cipher).await;
            let _ = writer.shutdown().await;
            return false;
        }
    };
    if let Err(e) = &result {
        warn!("dropping a packet that could not be framed: {e}");
    }
    // Write on explicit flushes (once per tick) or when the buffer grows large.
    let flush_now = result.is_ok() && (is_flush || buffer.len() >= WRITE_BUFFER_SOFT_LIMIT);
    if !flush_now || buffer.is_empty() {
        return true;
    }
    flush_writer(writer, buffer, cipher).await.is_ok()
}

/// Encrypts and writes everything buffered, including the play writer's `Close` and tail paths.
async fn flush_writer<W: AsyncWrite + Unpin>(
    writer: &mut W,
    buffer: &mut Vec<u8>,
    cipher: &mut Option<Cfb8>,
) -> std::io::Result<()> {
    if buffer.is_empty() {
        return Ok(());
    }
    if let Some(cipher) = cipher {
        cipher.encrypt(buffer);
    }
    writer.write_all(buffer).await?;
    let flushed = buffer.len();
    buffer.clear();
    // Capacity is kept while it is being used: a burst flushes large buffers, and
    // shrinking after those would only realloc and copy the same space back on the next
    // packets. A flush that fits the retained capacity means the burst is over, so the
    // excess (the join-burst growth) is returned here.
    if flushed <= WRITE_BUFFER_RETAINED_CAPACITY {
        buffer.shrink_to(WRITE_BUFFER_RETAINED_CAPACITY);
    }
    Ok(())
}

thread_local! {
    /// The compressor of this thread. libdeflate's state is about a megabyte and a writer task
    /// is CPU-bound while it compresses, so one per runtime worker thread (no lock, no
    /// contention) is the natural granularity; a std mutex held across the whole deflate call
    /// would also block tokio workers.
    static FRAME_COMPRESSOR: RefCell<FrameCompressor> = RefCell::new(FrameCompressor::new());
}

fn encode_into(
    encoder: &FrameEncoder,
    packet: &[u8],
    buffer: &mut Vec<u8>,
) -> std::result::Result<(), FrameError> {
    FRAME_COMPRESSOR.with(|compressor| {
        let mut compressor = compressor.borrow_mut();
        encoder.encode_with(&mut compressor, packet, buffer)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plank_data::game_version::GameVersion;
    use tokio::net::TcpListener;

    /// An authenticated profile takes the name the session server returned; the `hello`
    /// name is only the fallback when the answer carried none.
    #[test]
    fn an_authenticated_profile_uses_the_returned_name() {
        let returned = AuthenticatedProfile {
            id: uuid::Uuid::from_u128(7),
            name: Some("Notch".to_owned()),
            properties: Vec::new(),
        };
        assert_eq!(profile_from_auth(returned, "notch").name, "Notch");

        let unnamed = AuthenticatedProfile {
            id: uuid::Uuid::from_u128(7),
            name: None,
            properties: Vec::new(),
        };
        assert_eq!(profile_from_auth(unnamed, "Alex").name, "Alex");
    }

    #[test]
    fn connection_ids_filter_the_handshake_host() {
        // (host, allowed-connection-ids, verdict): None ends the connection.
        let cases: &[(&str, &str, Option<bool>)] = &[
            ("localhost", "", Some(true)),
            ("localhost?_id=abc", "", Some(true)),
            ("localhost", ",", Some(false)),
            ("localhost?_id=abc", ",", Some(false)),
            ("localhost", " ", Some(false)),
            ("localhost", "abc,def", Some(false)),
            ("localhost?_id=xyz", "abc,def", Some(false)),
            ("localhost?_id=abc", "abc,def", Some(true)),
            ("localhost?_id=def", "abc, def", Some(true)),
            ("localhost?_id=abc&_o=1.2.3.4:5", "abc", Some(true)),
            // The last duplicate _id wins.
            ("localhost?_id=old&_id=abc", "abc", Some(true)),
            ("localhost?_id=abc&_id=old", "abc", Some(false)),
            // Key and value are URL-decoded; + is a space.
            ("localhost?_%69d=abc", "abc", Some(true)),
            ("localhost?_id=a%62c", "abc", Some(true)),
            ("localhost?_id=a+b", "a b", Some(true)),
            // An entry without = has an empty value.
            ("localhost?_id", "abc", Some(false)),
            ("localhost?_id=", "abc", Some(false)),
            // A broken %XX throws in the official code when the query is parsed, which an
            // empty list never does: accepted with no list, the connection ends with one.
            ("localhost?_id=abc%", "", Some(true)),
            ("localhost?_%ZZ=1", "", Some(true)),
            ("localhost?_id=abc%", "abc", None),
            ("localhost?_id=abc%2", "abc", None),
            ("localhost?_%ZZ=1", "abc", None),
        ];
        for (host, allowed, expected) in cases {
            assert_eq!(
                connection_allowed(host, allowed),
                *expected,
                "{host} {allowed:?}"
            );
        }
    }

    async fn loopback_conn() -> (Conn, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let address = listener.local_addr().expect("address");
        let peer = TcpStream::connect(address).await.expect("connect");
        let accepted = listener.accept().await.expect("accept").0;
        (
            Conn::new(accepted, VersionAdapter::new(GameVersion::V26_3)),
            peer,
        )
    }

    fn ignored_packet_frame() -> Vec<u8> {
        let mut frame = Vec::new();
        FrameEncoder::new()
            .encode(&[0x00, 0x00], &mut frame)
            .expect("frame");
        frame
    }

    /// The dropped packet line is an interface (the packet check tool matches it): its exact
    /// text is fixed here.
    #[test]
    fn a_dropped_packet_line_names_the_packet() {
        assert_eq!(
            dropped_packet_line(17, "minecraft:commands", "no such packet"),
            "dropping a play packet 17 (minecraft:commands): no such packet"
        );
        assert!(dropped_packet_line(1, "unknown", "x").starts_with(DROPPED_PACKET_LOG));
    }

    #[test]
    fn reader_stop_wakes_a_late_waiter() {
        let stop = ReaderStop::new();
        stop.stop();
        stop.stop();
        assert!(stop.is_stopped());
    }

    /// A packet the adapter rejects is dropped, and the rest of its batch still goes out.
    #[tokio::test]
    async fn an_untranslatable_packet_does_not_end_the_batch() {
        use plank_protocol::Encode as _;
        use plank_protocol::types::VarInt;

        let (mut writer, _reader) = tokio::io::duplex(64);
        let mut buffer = Vec::new();
        let mut cipher = None;
        let adapter = VersionAdapter::new(GameVersion::V26_3);
        let mut bad = Vec::new();
        VarInt(9999).encode(&mut bad).unwrap();
        let dropped = AtomicU64::new(0);
        let kept = write_message(
            Outbound::Packet(bad.into()),
            &mut writer,
            &FrameEncoder::new(),
            &mut buffer,
            &mut cipher,
            &adapter,
            &dropped,
        )
        .await;
        assert!(kept, "the batch goes on");
        assert!(
            buffer.is_empty(),
            "nothing was written for the dropped packet"
        );
        assert_eq!(dropped.load(Ordering::Relaxed), 1, "the drop was counted");
    }

    /// A packet under the raw limit that is still too large for a frame once compressed is
    /// left out alone: nothing of it is written and the connection goes on.
    #[tokio::test]
    async fn a_packet_too_large_for_a_frame_does_not_end_the_connection() {
        let (mut writer, _reader) = tokio::io::duplex(64);
        let mut buffer = Vec::new();
        let mut cipher = None;
        let adapter = VersionAdapter::new(GameVersion::V26_4);
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(Some(256));
        // Bytes that do not compress.
        let mut x = 0x9E37_79B9_7F4A_7C15_u64;
        let mut packet = vec![0_u8];
        packet.extend((0..3 * 1024 * 1024).map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[3]
        }));
        let dropped = AtomicU64::new(0);
        let kept = write_message(
            Outbound::Packet(packet.into()),
            &mut writer,
            &encoder,
            &mut buffer,
            &mut cipher,
            &adapter,
            &dropped,
        )
        .await;
        assert!(kept, "the connection goes on");
        assert!(buffer.is_empty(), "nothing of the packet is written");
    }

    /// Records the connections the game is told to leave.
    #[derive(Default)]
    struct LeaveRecorder(std::sync::Mutex<Vec<ConnectionId>>);

    impl GameGateway for LeaveRecorder {
        fn join(&self, _request: JoinRequest) {}
        fn packet(
            &self,
            _connection: ConnectionId,
            _packet: play::Serverbound,
        ) -> std::result::Result<(), play::Serverbound> {
            Ok(())
        }
        fn leave(&self, connection: ConnectionId) {
            self.0.lock().unwrap().push(connection);
        }
    }

    #[test]
    fn the_leave_guard_reports_the_connection_while_unwinding() {
        let recorder = std::sync::Arc::new(LeaveRecorder::default());
        let game: std::sync::Arc<dyn GameGateway> = recorder.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _leave = LeaveOnDrop {
                game,
                connection: 7,
                reason: None,
            };
            panic!("reader panic");
        }));
        assert!(result.is_err());
        assert_eq!(*recorder.0.lock().unwrap(), vec![7]);
    }

    #[tokio::test]
    async fn buffered_packets_do_not_bypass_the_login_deadline() {
        let (mut conn, _peer) = loopback_conn().await;
        // Two complete packets are already in the decoder: the exact state a client that keeps
        // streaming ignored packets produces.
        conn.decoder.queue(&ignored_packet_frame());
        conn.decoder.queue(&ignored_packet_frame());
        conn.set_deadline(Some(TokioInstant::now() - Duration::from_millis(1)));

        let result = conn.read_packet().await;
        assert!(
            matches!(result, Err(ConnectionError::Timeout)),
            "a buffered packet evaded the login deadline: {result:?}"
        );
    }

    #[tokio::test]
    async fn a_ready_socket_read_does_not_bypass_the_login_deadline() {
        let (mut conn, mut peer) = loopback_conn().await;
        conn.set_deadline(Some(TokioInstant::now() - Duration::from_millis(1)));
        // The peer keeps the socket readable; a read would succeed immediately if the deadline
        // were only enforced through `tokio::time::timeout`.
        peer.write_all(&ignored_packet_frame())
            .await
            .expect("write");

        let result = conn.read_packet().await;
        assert!(
            matches!(result, Err(ConnectionError::Timeout)),
            "a read-ready socket evaded the login deadline: {result:?}"
        );
    }

    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use bytes::Bytes;
    use plank_ports::ClientSink;
    use tokio::io::{AsyncReadExt, DuplexStream, duplex};

    use crate::sink::{BATCH_MESSAGES, QUEUE_BYTES_CEILING};

    fn packet() -> Outbound {
        Outbound::Packet(Bytes::from_static(b"packet"))
    }

    /// The memory test's pipe and frame sizes.
    const PIPE_BYTES: usize = 8 * 1024;
    /// `"packet"` (6 bytes) plus its one-byte frame length.
    const FRAME_BYTES: usize = 7;

    #[tokio::test]
    async fn a_client_that_stops_reading_is_bounded_then_released() {
        let (tx, rx) = flume::bounded(QUEUE_CAPACITY);
        let pending = Arc::new(AtomicUsize::new(0));
        let pending_bytes = Arc::new(AtomicUsize::new(0));
        let held_bytes = Arc::new(AtomicUsize::new(0));
        let sink = QueueSink::new(
            tx,
            Arc::clone(&pending),
            Arc::clone(&pending_bytes),
            Arc::clone(&held_bytes),
        );
        // A tiny pipe nobody reads: the writer blocks in its first flush once it is full.
        let (writer, mut reader): (DuplexStream, DuplexStream) = duplex(8 * 1024);
        let task = tokio::spawn(write_loop(
            writer,
            FrameEncoder::new(),
            rx,
            None,
            VersionAdapter::new(plank_data::GameVersion::V26_3),
            Arc::clone(&pending),
            Arc::clone(&pending_bytes),
            Arc::clone(&held_bytes),
            Arc::new(AtomicU64::new(0)),
            Arc::new(ReaderStop::new()),
        ));
        // Ticks of one batch of packets, each ending with the game's flush. Yielding lets
        // the writer run (and block) between sends, as it does on its own thread in play.
        let mut sent = 0;
        'ticks: loop {
            for _ in 0..BATCH_MESSAGES {
                if sink.send(packet()).is_err() {
                    break 'ticks;
                }
                sent += 1;
                if sent % 256 == 0 {
                    tokio::task::yield_now().await;
                }
            }
            if sink.send(Outbound::Flush).is_err() {
                break;
            }
        }
        // The bound counts unflushed and queued messages (the old per-message bound). What
        // the writer holds on top is bounded too: the batch in progress (at most
        // BATCH_MESSAGES plus its boundary), the frames already written to the pipe, and the
        // buffer of the flush it blocks in.
        let tick_bytes = BATCH_MESSAGES * FRAME_BYTES;
        // A tick's flush is a whole buffer at a time: at most this many complete flushes fit
        // the pipe (the next one blocks part-way).
        let written_flushes = PIPE_BYTES / tick_bytes + 1;
        // Packets that fit the pipe, then the tick held in the blocked flush's buffer.
        let pipe_packets = PIPE_BYTES / FRAME_BYTES;
        let bound =
            QUEUE_CAPACITY + BATCH_MESSAGES + 1 + pipe_packets + BATCH_MESSAGES + written_flushes;
        let held = pending.load(Ordering::Relaxed);
        assert!(held <= QUEUE_CAPACITY, "held {held}, sent {sent}");
        assert!(
            sent > QUEUE_CAPACITY && sent <= bound,
            "sent {sent}, bound {bound}"
        );
        // Dropping the player hands its unflushed tail over...
        drop(sink);
        // ...and a reader that comes back releases everything: the writer drains every
        // batch and its count falls to zero.
        let drain = tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            while reader.read(&mut buf).await.unwrap_or(0) != 0 {}
        });
        task.await.unwrap();
        drain.await.unwrap();
        assert_eq!(pending.load(Ordering::Relaxed), 0);
        assert_eq!(held_bytes.load(Ordering::Relaxed), 0);
    }

    /// An adapter and an id the canonical play table does not know: the writer frames the
    /// packet like any opaque one.
    fn opaque_adapter() -> VersionAdapter {
        let version = GameVersion::parse(plank_data::version::NAME).expect("version");
        VersionAdapter::explicit(version, version)
    }

    /// A packet the size of a shulker box full of written books, which compresses to about
    /// a quarter: under the frame limit, far over what a pipe holds.
    fn shulker_packet() -> Bytes {
        let mut bytes = Vec::with_capacity(5_090_047);
        VarInt(9999).encode(&mut bytes).expect("id");
        let mut state = 0x2545_f491_u32;
        while bytes.len() < 5_090_047 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            bytes.push(u8::try_from(state & 3).expect("two bits"));
        }
        Bytes::from(bytes)
    }

    struct Writing {
        sink: QueueSink,
        task: tokio::task::JoinHandle<()>,
        client: DuplexStream,
        stop: Arc<ReaderStop>,
    }

    /// A sink and its writer task over a pipe the test reads (or does not).
    fn writing(encoder: FrameEncoder) -> Writing {
        let (tx, rx) = flume::bounded(QUEUE_CAPACITY);
        let pending = Arc::new(AtomicUsize::new(0));
        let pending_bytes = Arc::new(AtomicUsize::new(0));
        let held_bytes = Arc::new(AtomicUsize::new(0));
        let mut sink = QueueSink::new(
            tx,
            Arc::clone(&pending),
            Arc::clone(&pending_bytes),
            Arc::clone(&held_bytes),
        );
        let removed = sink.removed();
        let (writer, client) = duplex(PIPE_BYTES);
        let stop = Arc::new(ReaderStop::new());
        let write = write_loop(
            writer,
            encoder,
            rx,
            None,
            opaque_adapter(),
            pending,
            pending_bytes,
            held_bytes,
            Arc::new(AtomicU64::new(0)),
            Arc::clone(&stop),
        );
        let task = tokio::spawn(run_writer(write, removed, Arc::clone(&stop)));
        Writing {
            sink,
            task,
            client,
            stop,
        }
    }

    fn compressing() -> FrameEncoder {
        let mut encoder = FrameEncoder::new();
        encoder.set_compression(Some(256));
        encoder
    }

    /// A hundred resends of a box of books in each of two ticks to a reader that has
    /// stopped: what the connection holds stays under the ceiling.
    #[tokio::test]
    async fn what_a_stopped_reader_is_sent_stays_under_the_ceiling_across_ticks() {
        let writing = writing(compressing());
        let shulker = shulker_packet();
        let mut held = 0;
        for _ in 0..2 {
            for _ in 0..100 {
                if writing
                    .sink
                    .send(Outbound::Packet(shulker.clone()))
                    .is_err()
                {
                    break;
                }
                held += shulker.len();
            }
            let _ = writing.sink.send(Outbound::Flush);
            // The writer takes the tick and blocks.
            for _ in 0..16 {
                tokio::task::yield_now().await;
            }
        }
        assert!(held <= QUEUE_BYTES_CEILING, "held {held}");
    }

    /// Once the game has removed the player, a writer whose reader does not read ends and
    /// frees what was queued, and the reader task is told to stop.
    #[tokio::test(start_paused = true)]
    async fn a_removed_players_writer_ends_and_frees_its_queue() {
        let Writing {
            sink,
            task,
            client: _client,
            stop,
        } = writing(compressing());
        let shulker = shulker_packet();
        for _ in 0..20 {
            sink.send(Outbound::Packet(shulker.clone())).unwrap();
        }
        sink.send(Outbound::Flush).unwrap();
        tokio::time::sleep(Duration::from_secs(1)).await;
        sink.send(Outbound::Packet(shulker.clone())).unwrap();
        sink.send(Outbound::Flush).unwrap();
        drop(sink);
        tokio::time::timeout(Duration::from_secs(60), task)
            .await
            .expect("the writer ends")
            .unwrap();
        assert!(shulker.is_unique(), "the queue is still held");
        assert!(stop.is_stopped());
    }

    /// A kicked client that is reading, only late, still gets everything up to the kick.
    #[tokio::test(start_paused = true)]
    async fn a_reader_that_comes_back_in_time_still_gets_the_kick() {
        let Writing {
            sink,
            task,
            mut client,
            stop: _stop,
        } = writing(FrameEncoder::new());
        let mut expected = Vec::new();
        for text in ["backlog", "kick"] {
            let mut packet = Vec::new();
            VarInt(9999).encode(&mut packet).expect("id");
            packet.extend(text.repeat(4096).into_bytes());
            FrameEncoder::new()
                .encode(&packet, &mut expected)
                .expect("frame");
            sink.send(Outbound::Packet(Bytes::from(packet))).unwrap();
        }
        sink.send(Outbound::Close).unwrap();
        drop(sink);
        tokio::time::sleep(Duration::from_secs(2)).await;
        let mut written = Vec::new();
        client.read_to_end(&mut written).await.expect("read");
        assert_eq!(written, expected);
        task.await.unwrap();
    }

    /// Before play nothing else watches a write: a client that does not read does not keep
    /// its connection.
    #[tokio::test(start_paused = true)]
    async fn a_write_before_play_to_a_client_that_does_not_read_gives_up() {
        let (mut conn, _client) = loopback_conn().await;
        let packet = vec![0; 1024 * 1024];
        let writes = async {
            for _ in 0..256 {
                conn.write_packet(&packet).await?;
            }
            Ok::<_, ConnectionError>(())
        };
        let result = tokio::time::timeout(Duration::from_secs(600), writes)
            .await
            .expect("the write gives up");
        assert!(
            matches!(result, Err(ConnectionError::Timeout)),
            "{result:?}"
        );
    }

    /// A join-sized burst keeps every byte and its order through the writer, and the capacity
    /// it grew to is given back once the traffic is small again.
    #[tokio::test]
    async fn a_join_burst_keeps_its_bytes_but_not_its_capacity() {
        use plank_protocol::Encode as _;
        use plank_protocol::types::VarInt;

        let version = plank_data::GameVersion::parse(plank_data::version::NAME).expect("version");
        let adapter = VersionAdapter::explicit(version, version);
        let encoder = FrameEncoder::new();
        let (mut writer, mut reader) = duplex(16 * 1024 * 1024);
        let mut buffer = Vec::with_capacity(WRITE_BUFFER_RETAINED_CAPACITY);
        let mut cipher = None;
        let dropped = AtomicU64::new(0);

        // An id the canonical play table does not know: the identity adapter forwards it
        // untouched, so the writer frames it like any opaque packet.
        let packet = |size: usize| {
            let mut bytes = Vec::with_capacity(size + 2);
            VarInt(9999).encode(&mut bytes).expect("id");
            bytes.extend((0..size).map(|i| u8::try_from(i % 251).expect("mod 251 fits u8")));
            Outbound::Packet(Bytes::from(bytes))
        };
        let mut expected = Vec::new();
        // Six 100 KiB packets: the buffer passes the soft limit twice and grows to 512 KiB,
        // the size a 473-chunk join leaves behind.
        for _ in 0..6 {
            let message = packet(100 * 1024);
            if let Outbound::Packet(bytes) = &message {
                encoder.encode(bytes, &mut expected).expect("frame");
            }
            assert!(
                write_message(
                    message,
                    &mut writer,
                    &encoder,
                    &mut buffer,
                    &mut cipher,
                    &adapter,
                    &dropped,
                )
                .await
            );
        }
        assert!(
            buffer.capacity() > WRITE_BUFFER_RETAINED_CAPACITY,
            "the burst grew the buffer past the retained capacity: {}",
            buffer.capacity()
        );
        // The traffic after the burst is small again: one keep-alive-sized packet, flushed.
        let message = packet(64);
        if let Outbound::Packet(bytes) = &message {
            encoder.encode(bytes, &mut expected).expect("frame");
        }
        assert!(
            write_message(
                message,
                &mut writer,
                &encoder,
                &mut buffer,
                &mut cipher,
                &adapter,
                &dropped,
            )
            .await
        );
        assert!(
            write_message(
                Outbound::Flush,
                &mut writer,
                &encoder,
                &mut buffer,
                &mut cipher,
                &adapter,
                &dropped,
            )
            .await
        );
        assert!(
            buffer.capacity() <= WRITE_BUFFER_RETAINED_CAPACITY,
            "the burst's capacity outlived the burst: {}",
            buffer.capacity()
        );
        let mut written = vec![0u8; expected.len()];
        reader.read_exact(&mut written).await.expect("read");
        assert_eq!(
            written, expected,
            "packet bytes and their order are unchanged"
        );
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use plank_data::GameVersion;

    /// The text of a refusal, flattened.
    fn refusal(protocol: i32, version: GameVersion) -> Option<String> {
        protocol_mismatch(protocol, version).map(|reason| format!("{reason:?}"))
    }

    #[test]
    fn the_26_4_mode_accepts_both_releases_and_refuses_their_neighbours() {
        for protocol in [778, 779] {
            assert_eq!(refusal(protocol, GameVersion::V26_4), None, "{protocol}");
        }
        // Older clients are outdated, newer ones outdated servers: 777 is 26.3, 780 is next.
        let older = refusal(777, GameVersion::V26_4).unwrap();
        let newer = refusal(780, GameVersion::V26_4).unwrap();
        assert!(older.contains("outdated_client"), "{older}");
        assert!(newer.contains("outdated_server"), "{newer}");
        assert!(older.contains("26.4.1"), "{older}");
        // The 26.3 mode still takes its one protocol and refuses 26.4 clients.
        assert_eq!(refusal(777, GameVersion::V26_3), None);
        assert!(
            refusal(778, GameVersion::V26_3)
                .unwrap()
                .contains("still on")
        );
        assert!(
            refusal(776, GameVersion::V26_3)
                .unwrap()
                .contains("Outdated client")
        );
    }

    #[test]
    fn the_status_answers_an_accepted_client_with_its_own_protocol() {
        assert_eq!(status_protocol(GameVersion::V26_4, 778), 778);
        assert_eq!(status_protocol(GameVersion::V26_4, 779), 779);
        // Everyone else sees the canonical protocol, so their list shows the mismatch.
        for client in [777, 780, 0, -1] {
            assert_eq!(status_protocol(GameVersion::V26_4, client), 779, "{client}");
        }
        assert_eq!(status_protocol(GameVersion::V26_3, 777), 777);
        assert_eq!(status_protocol(GameVersion::V26_3, 778), 777);
    }
}
