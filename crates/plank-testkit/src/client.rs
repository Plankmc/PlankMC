//! A scripted headless client.

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use plank_protocol::frame::{FrameDecoder, FrameEncoder, split_packet_id};
use plank_protocol::ids;
use plank_protocol::packets::configuration::{
    ClientInformation, ClientInformationPacket, FinishConfigurationAck, KeepAliveResponse,
    SelectKnownPacksRequest, SelectKnownPacksResponse,
};
use plank_protocol::packets::handshake::{Intent, Intention};
use plank_protocol::packets::login::{self, Hello, LoginAcknowledged};
use plank_protocol::packets::play::{self, AcceptTeleportation, ChunkBatchReceived, PlayerLoaded};
use plank_protocol::packets::status::{PingRequest, StatusRequest};
use plank_protocol::types::{BoundedString, VarInt};
use plank_protocol::{Decode, Encode, Packet, State, decode_exact, encode_packet};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use uuid::Uuid;

/// A packet received from the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Captured {
    /// Connection state when it was received.
    pub state: State,
    /// Packet id.
    pub id: i32,
    /// Packet body (after the id).
    pub body: Vec<u8>,
}

impl Captured {
    /// The vanilla packet name, for readable diffs.
    pub fn name(&self) -> &'static str {
        let names: &[&str] = match self.state {
            State::Status => ids::status::clientbound::NAMES,
            State::Login => ids::login::clientbound::NAMES,
            State::Configuration => ids::configuration::clientbound::NAMES,
            State::Play => ids::play::clientbound::NAMES,
            State::Handshake => &[],
        };
        usize::try_from(self.id)
            .ok()
            .and_then(|i| names.get(i).copied())
            .unwrap_or("unknown")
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
}

/// A connected client.
pub struct TestClient {
    stream: TcpStream,
    decoder: FrameDecoder,
    encoder: FrameEncoder,
    addr: SocketAddr,
    buf: Vec<u8>,
}

const TIMEOUT: Duration = Duration::from_secs(20);

impl TestClient {
    /// Connects to `addr`.
    pub async fn connect(addr: SocketAddr) -> Result<Self> {
        let stream = tokio::time::timeout(TIMEOUT, TcpStream::connect(addr))
            .await
            .context("connect timed out")??;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            decoder: FrameDecoder::new(),
            encoder: FrameEncoder::new(),
            addr,
            buf: vec![0; 16 * 1024],
        })
    }

    pub(crate) async fn send<P: Packet + Encode>(&mut self, packet: &P) -> Result<()> {
        let mut frame = Vec::new();
        self.encoder.encode(&encode_packet(packet)?, &mut frame)?;
        self.stream.write_all(&frame).await?;
        Ok(())
    }

    /// Reads the next packet as `(id, body)`.
    pub(crate) async fn read(&mut self) -> Result<(i32, Vec<u8>)> {
        loop {
            if let Some(packet) = self.decoder.next_packet()? {
                let (id, body) = split_packet_id(&packet)?;
                return Ok((id, body.to_vec()));
            }
            let n = tokio::time::timeout(TIMEOUT, self.stream.read(&mut self.buf))
                .await
                .context("read timed out")??;
            if n == 0 {
                bail!("server closed the connection");
            }
            self.decoder.queue(&self.buf[..n]);
        }
    }

    async fn handshake(&mut self, intent: Intent) -> Result<()> {
        let host = self.addr.ip().to_string();
        self.send(&Intention {
            protocol_version: VarInt(plank_data::version::PROTOCOL),
            host: BoundedString(host),
            port: self.addr.port(),
            intent,
        })
        .await
    }

    /// Performs a server list ping.
    pub async fn status(addr: SocketAddr) -> Result<StatusResult> {
        let mut client = Self::connect(addr).await?;
        client.handshake(Intent::Status).await?;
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
        let mut trace = JoinTrace::default();
        let mut client = Self::login_and_configure(addr, name, &mut trace, known_packs).await?;
        client.play(&mut trace, chunks, None).await?;
        Ok(trace)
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
        let mut client =
            Self::login_and_configure(addr, name, &mut trace, KnownPacks::Echo).await?;
        let until = tokio::time::Instant::now() + idle;
        client.play(&mut trace, chunks, Some(until)).await?;
        Ok(trace.chunks)
    }

    pub(crate) async fn login_and_configure(
        addr: SocketAddr,
        name: &str,
        trace: &mut JoinTrace,
        known_packs: KnownPacks,
    ) -> Result<Self> {
        let mut client = Self::connect(addr).await?;
        client.handshake(Intent::Login).await?;
        client
            .send(&Hello {
                name: BoundedString(name.to_owned()),
                profile_id: Uuid::nil(),
            })
            .await?;
        client.login(trace).await?;
        client.configure(trace, known_packs).await?;
        Ok(client)
    }

    async fn login(&mut self, trace: &mut JoinTrace) -> Result<()> {
        let client = self;
        loop {
            let (id, body) = client.read().await?;
            trace.packets.push(Captured {
                state: State::Login,
                id,
                body: body.clone(),
            });
            match id {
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
                    return Ok(());
                }
                ids::login::clientbound::LOGIN_DISCONNECT => {
                    let reason: login::LoginDisconnect = decode_exact(&body)?;
                    bail!("login refused: {}", reason.reason.0.to_plain_string());
                }
                other => bail!("unexpected login packet {other:#04x}"),
            }
        }
    }

    async fn configure(&mut self, trace: &mut JoinTrace, known_packs: KnownPacks) -> Result<()> {
        let client = self;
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
            });
            match id {
                ids::configuration::clientbound::SELECT_KNOWN_PACKS => {
                    let offered: SelectKnownPacksRequest = decode_exact(&body)?;
                    let packs = match known_packs {
                        KnownPacks::Echo => offered.packs,
                        KnownPacks::None => Vec::new(),
                    };
                    client.send(&SelectKnownPacksResponse { packs }).await?;
                }
                ids::configuration::clientbound::KEEP_ALIVE => {
                    let id: i64 = decode_exact(&body)?;
                    client.send(&KeepAliveResponse { id }).await?;
                }
                ids::configuration::clientbound::FINISH_CONFIGURATION => {
                    client.send(&FinishConfigurationAck).await?;
                    return Ok(());
                }
                ids::configuration::clientbound::DISCONNECT => {
                    bail!("disconnected during configuration: {}", nbt_text(&body));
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
        let client = self;
        let mut confirmed_teleport = false;
        let keep_going = |trace: &JoinTrace| {
            trace.chunks < chunks || idle_until.is_some_and(|t| tokio::time::Instant::now() < t)
        };
        while keep_going(trace) {
            let (id, body) = client.read().await?;
            if idle_until.is_some() {
                // Idling bots only count packets; keeping them all would skew memory numbers.
                trace.packets.clear();
            }
            trace.packets.push(Captured {
                state: State::Play,
                id,
                body: body.clone(),
            });
            match id {
                ids::play::clientbound::KEEP_ALIVE => {
                    let id: i64 = decode_exact(&body)?;
                    client.send(&play::KeepAliveResponse { id }).await?;
                }
                ids::play::clientbound::PLAYER_POSITION => {
                    let p: play::PlayerPosition = decode_exact(&body)?;
                    // A real client needs at least a frame to apply the teleport. Answering
                    // before the server's next tick trips vanilla's movement checks, and two
                    // position packets in one tick are rejected (26.x), so only accept here.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    client
                        .send(&AcceptTeleportation {
                            teleport_id: p.teleport_id,
                            x: p.x,
                            y: p.y,
                            z: p.z,
                            yaw: p.yaw,
                            pitch: p.pitch,
                        })
                        .await?;
                    confirmed_teleport = true;
                }
                ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT => trace.chunks += 1,
                ids::play::clientbound::CHUNK_BATCH_FINISHED => {
                    client
                        .send(&ChunkBatchReceived {
                            desired_chunks_per_tick: 64.0,
                        })
                        .await?;
                }
                ids::play::clientbound::GAME_EVENT => {
                    if body.first() == Some(&play::game_event::LEVEL_CHUNKS_LOAD_START)
                        && confirmed_teleport
                    {
                        client.send(&PlayerLoaded).await?;
                    }
                }
                ids::play::clientbound::DISCONNECT => {
                    bail!("disconnected during play: {}", nbt_text(&body));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Renders an NBT text component body for error messages.
fn nbt_text(body: &[u8]) -> String {
    match plank_nbt::from_network_bytes(body) {
        Ok((Some(tag), _)) => format!("{tag:?}"),
        Ok((None, _)) => "<empty>".to_owned(),
        Err(e) => format!("<undecodable: {e}>"),
    }
}

/// Decodes a captured body as `T`, requiring every byte to be consumed.
pub fn decode<T: Decode>(packet: &Captured) -> Result<T> {
    Ok(decode_exact(&packet.body)?)
}
