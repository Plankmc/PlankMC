//! One client connection, from handshake to play.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use plank_data::version;
use plank_ports::{ConnectionId, JoinRequest, LoginAttempt, LoginDecision, Outbound};
use plank_protocol::frame::{FrameDecoder, FrameEncoder, FrameError};
use plank_protocol::packets::configuration::{self as cfg, ClientInformation};
use plank_protocol::packets::handshake::{Intent, Intention};
use plank_protocol::packets::{login, play, status};
use plank_protocol::text::JsonText;
use plank_protocol::types::VarInt;
use plank_protocol::{DecodeError, Encode, EncodeError, Packet, decode_exact, encode_packet};
use plank_types::{GameProfile, TextComponent};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tracing::{debug, info, trace, warn};

use crate::Shared;
use crate::sink::{QUEUE_CAPACITY, QueueSink};

/// Vanilla's `ReadTimeoutHandler(30)`.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Keep-alive interval during configuration (play keep-alives are sent by the game).
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(15);
/// Flush the writer buffer early once it grows past this size.
const WRITE_BUFFER_SOFT_LIMIT: usize = 256 * 1024;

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
    /// No data for [`READ_TIMEOUT`].
    #[error("timed out")]
    Timeout,
    /// The peer closed the connection.
    #[error("closed by peer")]
    Closed,
    /// The server ended the connection on purpose.
    #[error("disconnected: {0}")]
    Disconnected(String),
}

type Result<T> = std::result::Result<T, ConnectionError>;

/// Socket halves plus framing state.
struct Conn {
    reader: OwnedReadHalf,
    writer: OwnedWriteHalf,
    decoder: FrameDecoder,
    encoder: FrameEncoder,
    read_buf: Vec<u8>,
}

impl Conn {
    fn new(stream: TcpStream) -> Self {
        let (reader, writer) = stream.into_split();
        Self {
            reader,
            writer,
            decoder: FrameDecoder::new(),
            encoder: FrameEncoder::new(),
            read_buf: vec![0; 16 * 1024],
        }
    }

    /// Reads the next whole packet (`VarInt id` + body).
    async fn read_packet(&mut self) -> Result<Vec<u8>> {
        loop {
            if let Some(packet) = self.decoder.next_packet()? {
                return Ok(packet);
            }
            self.fill().await?;
        }
    }

    /// Reads more bytes from the socket into the decoder. Cancel-safe.
    async fn fill(&mut self) -> Result<()> {
        let n = tokio::time::timeout(READ_TIMEOUT, self.reader.read(&mut self.read_buf))
            .await
            .map_err(|_| ConnectionError::Timeout)??;
        if n == 0 {
            return Err(ConnectionError::Closed);
        }
        self.decoder.queue(&self.read_buf[..n]);
        Ok(())
    }

    async fn send<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
        self.send_raw(&encode_packet(packet)?).await
    }

    async fn send_raw(&mut self, packet: &[u8]) -> Result<()> {
        let mut frame = Vec::with_capacity(packet.len() + 5);
        self.encoder.encode(packet, &mut frame)?;
        self.writer.write_all(&frame).await?;
        Ok(())
    }

    fn set_compression(&mut self, threshold: Option<usize>) {
        self.encoder.set_compression(threshold);
        self.decoder.set_compression(threshold);
    }
}

/// Runs a connection to completion.
pub(crate) async fn handle(
    id: ConnectionId,
    stream: TcpStream,
    peer: SocketAddr,
    shared: Arc<Shared>,
) -> Result<()> {
    stream.set_nodelay(true)?;
    let mut conn = Conn::new(stream);

    let packet = conn.read_packet().await?;
    let (packet_id, body) = plank_protocol::frame::split_packet_id(&packet)?;
    if packet_id != Intention::ID {
        return Err(ConnectionError::Disconnected(format!(
            "unexpected first packet {packet_id:#04x}"
        )));
    }
    let intention: Intention = decode_exact(body)?;
    trace!("connection {id} ({peer}): {intention:?}");

    match intention.intent {
        Intent::Status => status_phase(&mut conn, &shared).await,
        Intent::Login | Intent::Transfer => {
            if intention.protocol_version.0 != version::PROTOCOL {
                let key = if intention.protocol_version.0 < version::PROTOCOL {
                    "multiplayer.disconnect.outdated_client"
                } else {
                    "multiplayer.disconnect.incompatible"
                };
                let reason =
                    TextComponent::translatable(key, vec![TextComponent::text(version::NAME)]);
                return login_disconnect(&mut conn, reason).await;
            }
            if intention.intent == Intent::Transfer {
                let reason = TextComponent::translatable(
                    "multiplayer.disconnect.transfers_disabled",
                    vec![],
                );
                return login_disconnect(&mut conn, reason).await;
            }
            let profile = login_phase(&mut conn, &shared, peer).await?;
            let client_info = configuration_phase(&mut conn, &shared).await?;
            play_phase(id, conn, &shared, profile, client_info, peer).await
        }
    }
}

// =============================================================================================
// Status
// =============================================================================================

async fn status_phase(conn: &mut Conn, shared: &Shared) -> Result<()> {
    let mut answered = false;
    loop {
        let packet = conn.read_packet().await?;
        match status::Serverbound::decode_packet(&packet)? {
            status::Serverbound::StatusRequest(_) if !answered => {
                answered = true;
                let json = shared.ports.status.status().to_json();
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
    conn.send(&login::LoginDisconnect {
        reason: JsonText(reason),
    })
    .await?;
    let _ = conn.writer.shutdown().await;
    Err(ConnectionError::Disconnected(text))
}

async fn login_phase(conn: &mut Conn, shared: &Shared, peer: SocketAddr) -> Result<GameProfile> {
    let hello = loop {
        let packet = conn.read_packet().await?;
        match login::Serverbound::decode_packet(&packet)? {
            login::Serverbound::Hello(hello) => break hello,
            other => trace!("ignoring {other:?} before hello"),
        }
    };
    let name = hello.name.0;

    if shared.ports.login.online_mode() {
        // Encryption and Mojang authentication arrive in roadmap phase M5.
        warn!("{name} ({peer}) tried to join, but online mode is not implemented yet");
        let reason = TextComponent::text(
            "This Plank server has online-mode=true, which is not supported yet. \
             Set online-mode=false in server.properties.",
        );
        return login_disconnect(conn, reason).await;
    }

    // Offline staging: W1-A passes the authenticated profile once the encryption and session
    // check exist. The attempt already carries the name and the peer.
    let profile = match shared.ports.login.login(LoginAttempt {
        name: &name,
        address: peer,
        profile: None,
    }) {
        LoginDecision::Accept(profile) => profile,
        LoginDecision::Reject(reason) => {
            info!(
                "Disconnecting {name} ({peer}): {}",
                reason.to_plain_string()
            );
            return login_disconnect(conn, reason).await;
        }
    };
    info!("UUID of player {} is {}", profile.name, profile.id);

    if let Some(threshold) = shared.settings.compression_threshold {
        conn.send(&login::LoginCompression {
            threshold: VarInt(i32::try_from(threshold).unwrap_or(i32::MAX)),
        })
        .await?;
        conn.set_compression(Some(threshold));
    }
    conn.send(&login::LoginFinished {
        profile: profile.clone(),
        session_id: shared.session_id,
    })
    .await?;

    loop {
        let packet = conn.read_packet().await?;
        match login::Serverbound::decode_packet(&packet)? {
            login::Serverbound::LoginAcknowledged(_) => return Ok(profile),
            other => trace!("ignoring {other:?} while waiting for login_acknowledged"),
        }
    }
}

// =============================================================================================
// Configuration
// =============================================================================================

async fn configuration_phase(
    conn: &mut Conn,
    shared: &Shared,
) -> Result<Option<ClientInformation>> {
    let plan = shared.ports.configuration.plan();
    for packet in &plan.initial {
        conn.send_raw(packet).await?;
    }

    let mut client_info = None;
    let mut keep_alive_pending: Option<i64> = None;
    let mut keep_alive_sent = Instant::now();
    let started = Instant::now();
    let mut ticker = tokio::time::interval_at(
        tokio::time::Instant::now() + KEEP_ALIVE_INTERVAL,
        KEEP_ALIVE_INTERVAL,
    );

    loop {
        // Drain every complete packet before waiting for more bytes.
        while let Some(packet) = conn.decoder.next_packet()? {
            match cfg::Serverbound::decode_packet(&packet)? {
                cfg::Serverbound::ClientInformation(info) => client_info = Some(info.0),
                cfg::Serverbound::SelectKnownPacks(response) => {
                    // Like vanilla's `SynchronizeRegistriesTask`: only an exact echo of the
                    // offer lets us omit entry data; anything else gets full data.
                    let registries = if response.packs == plan.known_packs {
                        &plan.registries
                    } else {
                        let packs: Vec<String> = response
                            .packs
                            .iter()
                            .map(|p| format!("{}:{}:{}", p.namespace, p.id, p.version))
                            .collect();
                        info!(
                            "Client answered known packs {packs:?} instead of the core pack;                              sending full registry data"
                        );
                        &plan.registries_with_data
                    };
                    for packet in registries {
                        conn.send_raw(packet).await?;
                    }
                    conn.send_raw(&plan.finish).await?;
                }
                cfg::Serverbound::FinishConfiguration(_) => return Ok(client_info),
                cfg::Serverbound::KeepAlive(reply) => {
                    if keep_alive_pending == Some(reply.id) {
                        keep_alive_pending = None;
                        trace!(
                            "configuration keep-alive rtt {:?}",
                            keep_alive_sent.elapsed()
                        );
                    } else {
                        let reason = TextComponent::translatable("disconnect.timeout", vec![]);
                        return config_disconnect(conn, reason).await;
                    }
                }
                other => trace!("ignoring configuration packet {other:?}"),
            }
        }

        tokio::select! {
            filled = conn.fill() => filled?,
            _ = ticker.tick() => {
                if keep_alive_pending.is_some() {
                    let reason = TextComponent::translatable("disconnect.timeout", vec![]);
                    return config_disconnect(conn, reason).await;
                }
                let challenge = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
                keep_alive_pending = Some(challenge);
                keep_alive_sent = Instant::now();
                conn.send(&cfg::KeepAlive { id: challenge }).await?;
            }
        }
    }
}

async fn config_disconnect<T>(conn: &mut Conn, reason: TextComponent) -> Result<T> {
    let text = reason.to_plain_string();
    conn.send(&cfg::Disconnect { reason }).await?;
    let _ = conn.writer.shutdown().await;
    Err(ConnectionError::Disconnected(text))
}

// =============================================================================================
// Play
// =============================================================================================

async fn play_phase(
    id: ConnectionId,
    conn: Conn,
    shared: &Shared,
    profile: GameProfile,
    client_info: Option<ClientInformation>,
    peer: SocketAddr,
) -> Result<()> {
    let Conn {
        mut reader,
        writer,
        mut decoder,
        encoder,
        mut read_buf,
    } = conn;

    let (tx, rx) = flume::bounded(QUEUE_CAPACITY);
    let name = profile.name.clone();
    shared.ports.game.join(JoinRequest {
        connection: id,
        profile,
        client_info,
        address: Some(peer),
        sink: Box::new(QueueSink(tx)),
    });
    let writer_task = tokio::spawn(write_loop(writer, encoder, rx));

    let result = async {
        loop {
            while let Some(packet) = decoder.next_packet()? {
                let decoded = play::Serverbound::decode_packet(&packet)?;
                shared.ports.game.packet(id, decoded);
            }
            let n = tokio::time::timeout(READ_TIMEOUT, reader.read(&mut read_buf))
                .await
                .map_err(|_| ConnectionError::Timeout)??;
            if n == 0 {
                return Err::<(), _>(ConnectionError::Closed);
            }
            decoder.queue(&read_buf[..n]);
        }
    }
    .await;

    debug!("{name} ({id}) reader finished: {result:?}");
    shared.ports.game.leave(id);
    // The game drops the sink when it removes the player, which ends the writer.
    let _ = writer_task.await;
    result
}

async fn write_loop(
    mut writer: OwnedWriteHalf,
    encoder: FrameEncoder,
    rx: flume::Receiver<Outbound>,
) {
    let mut buffer = Vec::with_capacity(64 * 1024);
    while let Ok(message) = rx.recv_async().await {
        let is_flush = message == Outbound::Flush;
        let result = match message {
            Outbound::Packet(packet) => encode_into(&encoder, &packet, &mut buffer),
            Outbound::Flush => Ok(()),
            Outbound::Close => {
                let _ = writer.write_all(&buffer).await;
                let _ = writer.shutdown().await;
                return;
            }
        };
        if let Err(e) = &result {
            warn!("dropping a packet that could not be framed: {e}");
        }
        // Write on explicit flushes (once per tick) or when the buffer grows large.
        let flush_now = result.is_ok() && (is_flush || buffer.len() >= WRITE_BUFFER_SOFT_LIMIT);
        if flush_now && !buffer.is_empty() {
            if writer.write_all(&buffer).await.is_err() {
                return;
            }
            buffer.clear();
        }
    }
    let _ = writer.write_all(&buffer).await;
}

fn encode_into(
    encoder: &FrameEncoder,
    packet: &Bytes,
    buffer: &mut Vec<u8>,
) -> std::result::Result<(), FrameError> {
    encoder.encode(packet, buffer)
}
