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

use std::collections::BTreeSet;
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
use plank_protocol::packets::play::{
    self, AcceptTeleportation, ArgumentSignatures, ChatCommand, ChatCommandSigned,
    ChunkBatchReceived, CommandSuggestion, CommandSuggestions, Commands, EntityEvent,
    LastSeenUpdate, PlayerLoaded, TickingState, TickingStep,
};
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

    /// Play packets with the given id received at or after index `from` of
    /// [`JoinTrace::packets`] (use `packets.len()` before an action as the mark).
    pub fn play_since(&self, from: usize, id: i32) -> impl Iterator<Item = &Captured> {
        self.packets
            .iter()
            .skip(from)
            .filter(move |p| p.state == State::Play && p.id == id)
    }

    /// The player's own entity id, from the play `login` packet (its first field).
    pub fn own_entity_id(&self) -> Option<i32> {
        let login = self.first(State::Play, ids::play::clientbound::LOGIN)?;
        Some(i32::from_be_bytes(login.body.get(0..4)?.try_into().ok()?))
    }

    /// Every `system_chat` received at or after index `from`, in order.
    pub fn system_chats_since(&self, from: usize) -> Result<Vec<SystemMessage>> {
        self.play_since(from, ids::play::clientbound::SYSTEM_CHAT)
            .map(|p| SystemMessage::from_body(&p.body))
            .collect()
    }

    /// Every `system_chat` received in play.
    pub fn system_chats(&self) -> Result<Vec<SystemMessage>> {
        self.system_chats_since(0)
    }

    /// Every `commands` tree received, in order (one per join, op change, respawn...).
    pub fn commands_trees(&self) -> Result<Vec<Commands>> {
        self.decode_all(ids::play::clientbound::COMMANDS)
    }

    /// The last `commands` tree received, if any.
    pub fn last_commands(&self) -> Result<Option<Commands>> {
        Ok(self.commands_trees()?.pop())
    }

    /// Every `entity_event` received (any entity), in order.
    pub fn entity_events(&self) -> Result<Vec<EntityEvent>> {
        self.decode_all(ids::play::clientbound::ENTITY_EVENT)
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
        self.decode_all(ids::play::clientbound::TICKING_STATE)
    }

    /// Every `ticking_step` received, in order.
    pub fn ticking_steps(&self) -> Result<Vec<TickingStep>> {
        self.decode_all(ids::play::clientbound::TICKING_STEP)
    }

    /// Every `command_suggestions` answer received, in order.
    pub fn suggestions(&self) -> Result<Vec<CommandSuggestions>> {
        self.decode_all(ids::play::clientbound::COMMAND_SUGGESTIONS)
    }

    /// The answer to suggestion request `id`, if it arrived.
    pub fn suggestions_for(&self, id: i32) -> Result<Option<CommandSuggestions>> {
        Ok(self.suggestions()?.into_iter().find(|s| s.id.0 == id))
    }

    /// The play `disconnect` received, if any (a kick).
    pub fn disconnect(&self) -> Option<Kicked> {
        self.first(State::Play, ids::play::clientbound::DISCONNECT)
            .map(|p| Kicked::from_body(State::Play, &p.body))
    }

    fn decode_all<T: Decode>(&self, id: i32) -> Result<Vec<T>> {
        self.play_since(0, id)
            .map(|p| decode_exact(&p.body).with_context(|| format!("decoding {}", p.name())))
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

/// A connected client.
pub struct TestClient {
    stream: TcpStream,
    decoder: FrameDecoder,
    encoder: FrameEncoder,
    addr: SocketAddr,
    buf: Vec<u8>,
}

const TIMEOUT: Duration = Duration::from_secs(20);

/// How long a real client needs to apply a teleport before confirming it: answering before
/// the server's next tick trips vanilla's movement checks, and two position packets in one
/// tick are rejected (26.x).
const TELEPORT_CONFIRM_DELAY: Duration = Duration::from_millis(100);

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
        self.stream.write_all(&frame).await?;
        Ok(())
    }

    /// Reads the next packet as `(id, body)`.
    ///
    /// Cancel safe: it only awaits the socket read, which loses no data when dropped, and
    /// queues the bytes synchronously afterwards.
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
                    return Err(Kicked::from_login_body(&body).into());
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
        let mut responder = Responder::default();
        let keep_going = |trace: &JoinTrace| {
            trace.chunks < chunks || idle_until.is_some_and(|t| tokio::time::Instant::now() < t)
        };
        while keep_going(trace) {
            let (id, body) = self.read().await?;
            if idle_until.is_some() {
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
struct Responder {
    confirmed_teleport: bool,
    load_start_seen: bool,
    player_loaded: bool,
    /// Where the client stands: the last teleport received or the last move sent.
    position: Option<[f64; 3]>,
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
        use ids::play::clientbound as cb;
        match id {
            cb::KEEP_ALIVE => {
                let keep_alive: i64 = decode_exact(&body)?;
                client
                    .send(&play::KeepAliveResponse { id: keep_alive })
                    .await?;
            }
            cb::PLAYER_POSITION => {
                let p: play::PlayerPosition = decode_exact(&body)?;
                self.position = Some(teleported(self.position, &p));
                tokio::time::sleep(TELEPORT_CONFIRM_DELAY).await;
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
                self.confirmed_teleport = true;
            }
            cb::LEVEL_CHUNK_WITH_LIGHT => trace.chunks += 1,
            cb::SET_HEALTH => {
                // A player saved dead joins on the death screen; Paper sends no chunks until
                // the client asks to respawn (`client_command` 0, "perform respawn"), as the
                // vanilla client's respawn button does.
                let dead = body
                    .get(0..4)
                    .and_then(|b| b.try_into().ok())
                    .is_some_and(|b| f32::from_be_bytes(b) <= 0.0);
                if dead {
                    client
                        .send_raw(ids::play::serverbound::CLIENT_COMMAND, &[0])
                        .await?;
                }
            }
            cb::CHUNK_BATCH_FINISHED => {
                client
                    .send(&ChunkBatchReceived {
                        desired_chunks_per_tick: 64.0,
                    })
                    .await?;
            }
            cb::GAME_EVENT => {
                if body.first() == Some(&play::game_event::LEVEL_CHUNKS_LOAD_START) {
                    self.load_start_seen = true;
                }
            }
            cb::DISCONNECT => {
                let kicked = Kicked::from_body(State::Play, &body);
                trace.packets.push(Captured {
                    state: State::Play,
                    id,
                    body,
                });
                return Err(kicked.into());
            }
            _ => {}
        }
        trace.packets.push(Captured {
            state: State::Play,
            id,
            body,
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

impl std::fmt::Display for Kicked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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
}

/// How long [`Session::run_command`] waits for the server to go quiet after a command.
pub const COMMAND_QUIET: Duration = Duration::from_millis(500);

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

    /// Like [`Session::join`], choosing how to answer the known-packs request.
    pub async fn join_with(addr: SocketAddr, name: &str, known_packs: KnownPacks) -> Result<Self> {
        let mut trace = JoinTrace::default();
        let client = TestClient::login_and_configure(addr, name, &mut trace, known_packs).await?;
        let mut session = Self {
            client,
            trace,
            responder: Responder::default(),
            next_suggestion_id: 1,
        };
        let login = ids::play::clientbound::LOGIN;
        let logged_in = session
            .pump_until(LOGIN_TIMEOUT, &mut |t| {
                t.first(State::Play, login).is_some()
            })
            .await?;
        if !logged_in {
            bail!("no play login packet within {LOGIN_TIMEOUT:?}");
        }
        Ok(session)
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
            self.responder
                .answer(&mut self.client, &mut self.trace, id, body)
                .await?;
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
            self.responder
                .answer(&mut self.client, &mut self.trace, id, body)
                .await?;
        }
    }

    /// The current length of the trace: pass it to the `*_since` readers of [`JoinTrace`] to
    /// see only what arrives after this point.
    pub fn mark(&self) -> usize {
        self.trace.packets.len()
    }

    /// Sends `chat_command` (unsigned). A leading `/` is removed, as the vanilla client does.
    pub async fn send_command(&mut self, command: &str) -> Result<()> {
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

    /// Sends `chat_command`, reads until the server is quiet for [`COMMAND_QUIET`] (at most
    /// 10 s) and returns the `system_chat` messages that arrived meanwhile.
    pub async fn run_command(&mut self, command: &str) -> Result<Vec<SystemMessage>> {
        let mark = self.mark();
        self.send_command(command).await?;
        self.pump_until_quiet(COMMAND_QUIET, COMMAND_MAX_WAIT)
            .await?;
        self.trace.system_chats_since(mark)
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
        .filter(|p| p.id == ids::play::clientbound::LEVEL_CHUNK_WITH_LIGHT)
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use plank_nbt::{Compound, Tag};

    use super::*;
    use crate::harness::start_plank;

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
                },
                Captured {
                    state: State::Play,
                    id: chunk,
                    body: vec![0; 7],
                },
                Captured {
                    state: State::Configuration,
                    id: chunk,
                    body: vec![0; 8],
                },
            ],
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
}
