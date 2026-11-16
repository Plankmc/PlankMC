//! # plank-ports
//!
//! **Layer:** application ports.
//!
//! The boundary of the hexagon. Adapters depend on this crate, never on `plank-app`:
//!
//! * **Driving ports** (adapters call the application): [`StatusProvider`], [`LoginGate`],
//!   [`ConfigurationSource`], [`GameGateway`], [`RconGateway`], [`IoCompletionSink`].
//! * **Driven ports** (the application calls adapters): [`ClientSink`], [`ChunkGenerator`],
//!   [`WorldStorage`], [`AdminListStore`], [`ProfileResolver`],
//!   [`ServerPropertiesStore`].
//!
//! Everything here is synchronous and runtime-agnostic. The composition root (`plank-server`)
//! wires concrete implementations together.
//!
//! World storage is asynchronous without an async runtime: [`WorldStorage`] calls hand work to
//! the storage adapter's own threads and return at once, and results come back through
//! [`IoCompletionSink`] as [`IoCompletion`]s that the game loop handles between ticks. The DTOs
//! carry only what the application owns ([`WorldInfo`], [`LevelSave`], [`PlayerData`],
//! [`PlayerSave`]); the raw documents stay with the adapter, which preserves everything else.
//! [`NullStorage`] stores nothing; the `testing` feature adds in-memory doubles
//! (`testing::MemoryStorage`, `testing::MemoryAdminLists`).
//!
//! The admin lists (operators, whitelist, bans) follow the same pattern: [`AdminListStore`]
//! loads them once at startup and saves changed lists off-thread, reporting failures as
//! [`IoCompletion::AdminListSaveFailed`].

#![forbid(unsafe_code)]

mod admin;
mod player_data;
mod storage;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod world_data;

pub use admin::{
    AdminListEntries, AdminListKind, AdminListStore, AdminLists, BanInfo, IpBanEntry, NameAndId,
    NullAdminListStore, NullServerPropertiesStore, OfflineProfileResolver, OpEntry, PlayerBanEntry,
    ProfileResolver, ServerPropertiesStore, WhitelistEntry,
};
pub use player_data::{
    PlayerData, PlayerFields, PlayerLoadResult, PlayerSave, StoredAbilities, StoredPlayer,
};
pub use storage::{
    ChunkKey, ChunkLoadResult, ChunkSave, IoCompletion, IoCompletionSink, LevelId, NullStorage,
    PlayerLoadRequest, SaveIntent, ShutdownReport, StorageBacklog, StorageError, StorageErrorKind,
    WorldStorage,
};
pub use world_data::{
    ClockSnapshot, DifficultySetting, FlatLayerSpec, FlatSettings, GameRuleSetting, LevelSave,
    SpawnPoint, StoredGenerator, WeatherSnapshot, WorldInfo,
};

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use bytes::Bytes;
use plank_data::dimension::DimensionType;
use plank_protocol::packets::configuration::{ClientInformation, KnownPack};
use plank_protocol::packets::play;
use plank_types::{ChunkPos, GameProfile, TextComponent};
use plank_world::Chunk;

pub use plank_protocol::packets::status::ServerStatus;

/// Identifies one client connection for its whole lifetime (assigned by the network adapter).
pub type ConnectionId = u64;

// =============================================================================================
// Driving ports
// =============================================================================================

/// Answers server list pings.
pub trait StatusProvider: Send + Sync {
    /// The current status (MOTD, player counts, ...).
    fn status(&self) -> ServerStatus;
}

/// The outcome of a login attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginDecision {
    /// The player may join with this profile.
    Accept(GameProfile),
    /// The player is refused with this reason.
    Reject(TextComponent),
}

/// A player asking to log in, as the network adapter sees it after authentication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginAttempt {
    /// The name the client sent in its hello.
    pub name: String,
    /// The authenticated profile (online mode, or forwarded by a proxy); `None` for an
    /// offline login, where the application assigns the offline profile.
    pub profile: Option<GameProfile>,
    /// The player's address: the socket's peer address, or the address a proxy forwarded.
    /// IP bans are checked against it.
    pub address: IpAddr,
}

/// Decides who may log in (offline profiles, bans, whitelist, server full, ...).
pub trait LoginGate: Send + Sync {
    /// Whether players must authenticate with Mojang (online mode).
    fn online_mode(&self) -> bool;

    /// Decides a login once the network adapter has (or, offline, has not) authenticated the
    /// player.
    fn login(&self, attempt: &LoginAttempt) -> LoginDecision;
}

/// Pre-encoded packets (`VarInt id` + body) sent during the configuration phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigurationPlan {
    /// Sent as soon as configuration starts: brand, feature flags, known packs request.
    pub initial: Vec<Bytes>,
    /// The packs offered in the known packs request; the client must answer with exactly
    /// these to receive registries without data.
    pub known_packs: Vec<KnownPack>,
    /// Registry data with entries *without* data (the client confirmed the known packs),
    /// followed by Update Tags.
    pub registries: Vec<Bytes>,
    /// Registry data with every entry's data, followed by Update Tags. Vanilla sends this when
    /// the client's known-packs answer differs from the offer (modded or non-vanilla clients).
    pub registries_with_data: Vec<Bytes>,
    /// Finish configuration.
    pub finish: Bytes,
}

/// Provides the configuration-phase content.
pub trait ConfigurationSource: Send + Sync {
    /// The packets to send; cheap to call (shared).
    fn plan(&self) -> Arc<ConfigurationPlan>;
}

/// A client that finished configuration and enters the game.
pub struct JoinRequest {
    /// The connection.
    pub connection: ConnectionId,
    /// The player's profile.
    pub profile: GameProfile,
    /// Client settings, if the client sent them during configuration.
    pub client_info: Option<ClientInformation>,
    /// The client's socket address, for the spawn log line; `None` for in-memory clients.
    pub address: Option<SocketAddr>,
    /// Where the game sends this player's packets.
    pub sink: Box<dyn ClientSink>,
}

impl std::fmt::Debug for JoinRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JoinRequest")
            .field("connection", &self.connection)
            .field("profile", &self.profile.name)
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

/// The game, as seen from the network adapter. All calls are non-blocking hand-offs.
pub trait GameGateway: Send + Sync {
    /// A player enters the game.
    fn join(&self, request: JoinRequest);
    /// A play-state packet from a joined player.
    fn packet(&self, connection: ConnectionId, packet: play::Serverbound);
    /// The connection closed (for any reason).
    fn leave(&self, connection: ConnectionId);
}

/// Commands from a remote console (RCON), as seen from the RCON adapter.
pub trait RconGateway: Send + Sync {
    /// Runs `command` as the RCON command source (level 4, named `Rcon`) between ticks. The
    /// command's output text is sent once on `reply`; if the server stops first, `reply` is
    /// dropped unanswered. `id` identifies the request (unique per server session).
    fn command(&self, id: u64, command: String, reply: flume::Sender<String>);
}

// =============================================================================================
// Driven ports
// =============================================================================================

/// A message from the game to one client connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outbound {
    /// An encoded packet (`VarInt id` + body). Shared buffers make broadcasts cheap.
    Packet(Bytes),
    /// Write everything queued so far to the socket (sent once per tick).
    Flush,
    /// Flush, then close the connection.
    Close,
}

/// The connection is gone or cannot keep up; the player must be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkClosed;

/// Sends messages to one client connection without blocking the game.
pub trait ClientSink: Send {
    /// Queues a message.
    fn send(&self, message: Outbound) -> Result<(), SinkClosed>;
}

/// Produces new chunks for a dimension.
pub trait ChunkGenerator: Send + Sync {
    /// Generates the chunk at `pos`, including its initial light.
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk;

    /// Whether the client should render the world as superflat (sky line drawn at y=0).
    fn is_flat(&self) -> bool {
        false
    }

    /// Sea level of generated terrain (vanilla flat worlds use -63).
    fn sea_level(&self) -> i32 {
        63
    }

    /// The Y the player's feet are at when standing on the terrain at the world spawn.
    fn spawn_height(&self, dimension: &'static DimensionType) -> i32;

    /// Whether generated chunks may be saved.
    ///
    /// A generator that cannot reproduce the world's stored generator (for example the empty
    /// stand-in Plank uses for noise worlds it cannot generate yet) returns `false`: its chunks
    /// are served but never written, so the world on disk is never filled with terrain its
    /// own generator would not have made (D10).
    fn persistent(&self) -> bool {
        true
    }
}
