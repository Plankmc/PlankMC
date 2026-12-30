//! # plank-ports
//!
//! **Layer:** application ports.
//!
//! The boundary of the hexagon. Adapters depend on this crate, never on `plank-app`:
//!
//! * **Driving ports** (adapters call the application): [`StatusProvider`], [`LoginGate`],
//!   [`ConfigurationSource`], [`GameGateway`], [`RconGateway`], [`IoCompletionSink`].
//! * **Network-side ports** (exchanged between adapters, never called by the application):
//!   [`Authenticator`], [`ProxyForwarding`].
//! * **Driven ports** (the application calls adapters): [`ClientSink`], [`ChunkGenerator`],
//!   [`WorldStorage`], [`ProfileKeyAuthority`], [`UserCache`], [`AdminListStore`],
//!   [`ProfileResolver`], [`ServerPropertiesStore`], [`PluginHost`] (plugin channels, ADR
//!   0022; the game hooks live in the domain).
//!
//! Authentication and proxy forwarding stay wire-neutral: [`Authenticator`] and
//! [`ProxyForwarding`] exchange plain DTOs, and [`ProfileKeyAuthority`] treats keys and
//! signatures as opaque bytes, so this crate's API exposes no crypto type.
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
mod auth;
mod entities;
mod packet_limiter;
mod player_data;
mod player_document;
mod plugins;
mod proxy;
mod storage;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod world_data;

pub use admin::{
    AdminListEntries, AdminListKind, AdminListStore, AdminLists, BanInfo, IpBanEntry, NameAndId,
    NullAdminListStore, NullServerPropertiesStore, OfflineProfileResolver, OpEntry, PlayerBanEntry,
    ProfileResolver, ServerPropertiesStore, WhitelistEntry,
};
pub use auth::{
    AuthOutcome, AuthenticatedProfile, Authenticator, NoNetworkProfileLookup, ProfileKeyAuthority,
    ProfileLookup, ResolvedProfile, SessionQuery, UserCache,
};
pub use entities::{EntityLoadResult, EntitySave, StoredEntities};
pub use packet_limiter::{ALL_PACKETS_INTERVAL, ALL_PACKETS_MAX_RATE, PacketLimiter};
pub use player_data::{
    PlayerData, PlayerFields, PlayerItems, PlayerLoadResult, PlayerSave, SideFiles,
    StoredAbilities, StoredPlayer,
};
pub use player_document::player_document;
pub use plugins::{ChannelHandler, ChannelMessage, NoPlugins, PluginHost};
pub use proxy::{ForwardedPlayer, ForwardingError, ProxyForwarding};
pub use storage::{
    ChunkKey, ChunkLoadResult, ChunkSave, IoCompletion, IoCompletionSink, LevelId, NullStorage,
    PendingUpgrade, PlayerLoadRequest, PoiInvalidation, PoiLoadResult, PoiRecordSave, PoiSave,
    PoiSectionSave, SaveIntent, ShutdownReport, StorageBacklog, StorageError, StorageErrorKind,
    WorldStorage,
};
pub use world_data::{
    BorderSettings, ClockSnapshot, DifficultySetting, DragonRespawnStage, EndFightState,
    FlatLayerSpec, FlatSettings, GameRuleSetting, LevelData, LevelSave, MapsSave, SpawnPoint,
    StoredBiomeSource, StoredGenerator, StoredPortalTicket, WeatherSnapshot, WorldInfo,
};

use std::net::SocketAddr;
use std::ops::Range;
use std::sync::Arc;

use bytes::Bytes;
use plank_data::dimension::DimensionType;
use plank_protocol::packets::configuration::{ClientInformation, KnownPack};
use plank_protocol::packets::play;
use plank_types::{BlockPos, ChunkPos, GameProfile, Identifier, TextComponent};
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

/// Decides who may log in (offline profiles, bans, whitelist, server full, ...).
pub trait LoginGate: Send + Sync {
    /// Whether players must authenticate with Mojang (online mode).
    fn online_mode(&self) -> bool;

    /// Whether the effective (proxy-aware) online mode applies: username validation and
    /// duplicate-name checks (D9).
    fn proxy_online_mode(&self) -> bool;

    /// Decides the login of one attempt once the network adapter has (or, offline, has not)
    /// authenticated it. The attempt carries the final profile name, the peer address and the
    /// Mojang profile in online mode.
    fn login(&self, attempt: LoginAttempt<'_>) -> LoginDecision;
}

/// One login attempt, after proxy forwarding has been resolved.
///
/// The name is borrowed and the profile is owned; the profile is cloned only when a caller
/// must keep it. This is the value `LoginGate::login` receives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginAttempt<'a> {
    /// The final profile name: after forwarding, not the raw hello name.
    pub name: &'a str,
    /// The client's address: the socket peer, or the address a proxy forwarded (IP bans are
    /// checked against it).
    pub address: SocketAddr,
    /// The authenticated Mojang profile in online mode; `None` when the login is offline.
    pub profile: Option<GameProfile>,
}

/// Pre-encoded packets (`VarInt id` + body) sent during the configuration phase.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigurationPlan {
    /// Sent as soon as configuration starts: brand, feature flags, known packs request. The
    /// last packet is the known packs request, for a client of the canonical release.
    pub initial: Vec<Bytes>,
    /// The packs offered in the known packs request; the client must answer with exactly
    /// these to receive registries without data.
    pub known_packs: Vec<KnownPack>,
    /// The known packs request of the other protocols the server accepts, whose clients know
    /// the core pack under their own release (a 26.4 client does not know the 26.4.1 pack).
    pub alternate_offers: Vec<PackOffer>,
    /// Registry data with entries *without* data (the client confirmed the known packs),
    /// followed by Update Tags.
    pub registries: Vec<Bytes>,
    /// Registry data with every entry's data, followed by Update Tags. Vanilla sends this when
    /// the client's known-packs answer differs from the offer (modded or non-vanilla clients).
    pub registries_with_data: Vec<Bytes>,
    /// The server resource pack push, sent after the registries when a pack is configured
    /// (`resource-pack`); configuration then waits for a terminal answer before the spawn
    /// preparation, as vanilla's resource pack task does.
    pub resource_pack_push: Option<Bytes>,
    /// Whether declining the configured pack disconnects the client
    /// (`require-resource-pack`); meaningless without a push.
    pub resource_pack_required: bool,
    /// Finish configuration.
    pub finish: Bytes,
}

/// The known packs request for the clients of one protocol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackOffer {
    /// The protocol of the clients this offer is for.
    pub protocol: i32,
    /// The packs offered; the client must answer with exactly these to receive registries
    /// without data.
    pub known_packs: Vec<KnownPack>,
    /// The encoded known packs request (`VarInt id` + body).
    pub request: Bytes,
}

impl ConfigurationPlan {
    /// The packets to send when configuration starts for a client of `protocol`, and the
    /// packs its answer must match: the offer of its own release when there is one, else the
    /// canonical one.
    pub fn opening(&self, protocol: i32) -> (Vec<&Bytes>, &[KnownPack]) {
        let alternate = self
            .alternate_offers
            .iter()
            .find(|offer| offer.protocol == protocol);
        match (alternate, self.initial.split_last()) {
            (Some(offer), Some((_, before))) => (
                before
                    .iter()
                    .chain(std::iter::once(&offer.request))
                    .collect(),
                &offer.known_packs,
            ),
            _ => (self.initial.iter().collect(), &self.known_packs),
        }
    }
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
    /// The latency measured by the configuration keep-alives, in milliseconds (vanilla's
    /// `CommonListenerCookie.latency`, carried into play).
    pub latency_ms: i32,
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

/// A client in the configuration phase whose spawn the game prepares before configuration
/// may finish (vanilla's `PrepareSpawnTask`): the game loads the player's data, then holds
/// the configuration until the chunks around the spawn are loaded or generated.
pub struct SpawnRequest {
    /// The connection.
    pub connection: ConnectionId,
    /// The player's profile.
    pub profile: GameProfile,
    /// The client's socket address; `None` for in-memory clients.
    pub address: Option<SocketAddr>,
    /// Receives the outcome once: [`SpawnGate::Ready`] when the spawn area exists, or
    /// [`SpawnGate::Refused`] when the join is refused. A dropped sender (the game stopped)
    /// means the join cannot go on.
    pub gate: flume::Sender<SpawnGate>,
}

impl std::fmt::Debug for SpawnRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpawnRequest")
            .field("connection", &self.connection)
            .field("profile", &self.profile.name)
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

/// The game's answer to a [`SpawnRequest`].
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant, reason = "sent once per join")]
pub enum SpawnGate {
    /// The spawn is prepared: configuration may finish, and the [`JoinRequest`] that follows
    /// places the player at once.
    Ready,
    /// The join is refused with this reason (sent as the configuration `disconnect`).
    Refused(TextComponent),
}

/// What the network adapter holds for one queued packet (its share of the inbound byte
/// budgets). The game drops it once it has taken the packet, which releases the share.
pub type PacketHold = Box<dyn std::any::Any + Send>;

/// The game, as seen from the network adapter. All calls are non-blocking hand-offs.
pub trait GameGateway: Send + Sync {
    /// A client in the configuration phase asks the game to prepare its spawn; configuration
    /// finishes once the gate says [`SpawnGate::Ready`]. The default answers at once, for
    /// games that prepare nothing. A connection that closes before its join calls
    /// [`GameGateway::leave`].
    fn prepare_spawn(&self, request: SpawnRequest) {
        let _ = request.gate.send(SpawnGate::Ready);
    }

    /// A player enters the game.
    fn join(&self, request: JoinRequest);
    /// A login of `profile` replaces the sessions already in the world (vanilla's
    /// `PlayerList.disconnectAllPlayersWithProfile`): the game disconnects them and answers
    /// on `gate` once they have left. The login waits for that answer before it finishes
    /// (`WAITING_FOR_DUPE_DISCONNECT`). The default answers at once, for games with no
    /// sessions to replace.
    fn disconnect_duplicates(&self, _profile: &GameProfile, gate: flume::Sender<()>) {
        let _ = gate.send(());
    }
    /// A play-state packet from a joined player. Queueing never blocks the caller: when
    /// the game's bounded network inbox is full the packet comes back in `Err` and an
    /// async caller waits and retries with it (the network forwarder does exactly
    /// that), so a full inbox pauses that connection's reader, not a runtime thread.
    fn packet(
        &self,
        connection: ConnectionId,
        packet: play::Serverbound,
    ) -> Result<(), play::Serverbound>;
    /// [`Self::packet`] with the packet's [`PacketHold`], which a game that queues the packet
    /// keeps until it takes it from its queue. On `Err` both come back. The default drops the
    /// hold as soon as the packet is accepted, for games that do not queue.
    #[allow(
        clippy::result_large_err,
        reason = "the packet comes back for the retry"
    )]
    fn packet_held(
        &self,
        connection: ConnectionId,
        packet: play::Serverbound,
        hold: PacketHold,
    ) -> Result<(), (play::Serverbound, PacketHold)> {
        match self.packet(connection, packet) {
            Ok(()) => {
                drop(hold);
                Ok(())
            }
            Err(packet) => Err((packet, hold)),
        }
    }
    /// Disconnects a player with `reason`: the network reader calls this when a connection
    /// must stop at once (its packet rate is over the limit, or it sent a packet the protocol
    /// has no id for), before it stops reading. The connection's own `leave` still follows.
    /// The default does nothing; a game that prepares nothing needs no kick handling.
    fn kick(&self, _connection: ConnectionId, _reason: TextComponent) {}
    /// The connection closed (for any reason).
    fn leave(&self, connection: ConnectionId);
    /// The connection failed (a time-out, a protocol error): [`Self::leave`] with the reason
    /// its "lost connection" line shows.
    fn lost(&self, connection: ConnectionId, _reason: String) {
        self.leave(connection);
    }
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

    /// Whether a slot packet of `packet_len` bytes would be queued now, asked before a
    /// large one is built. A sink that leaves none out need not answer.
    fn has_room(&self, packet_len: usize) -> bool {
        let _ = packet_len;
        true
    }
}

/// Produces new chunks for a dimension.
pub trait ChunkGenerator: Send + Sync {
    /// Generates the chunk at `pos`, including its initial light.
    fn generate(&self, pos: ChunkPos, dimension: &'static DimensionType) -> Chunk;

    /// Whether generating a chunk is slow enough that the server runs it on a worker thread
    /// and takes the result between ticks, like a chunk load (ADR 0004). Cheap generators
    /// (superflat, empty) keep generating on the tick thread.
    fn offload(&self) -> bool {
        false
    }

    /// The part of generating `pos` that may run on several threads at once (noise terrain);
    /// the server calls it on a worker, then [`ChunkGenerator::generate`] for the same
    /// position, one chunk at a time and in request order, so what `generate` shares between
    /// chunks (decoration) comes out as it does when everything runs on one thread. Chunks
    /// are the same whether or not `prepare` ran.
    fn prepare(&self, pos: ChunkPos, dimension: &'static DimensionType) {
        let _ = (pos, dimension);
    }

    /// Whether the client should render the world as superflat (sky line drawn at y=0).
    fn is_flat(&self) -> bool {
        false
    }

    /// The block states of a debug world, when this generator makes one: the world's levels
    /// then read as the debug world's fixed blocks, refuse every block write, and tick no
    /// blocks (vanilla's `Level.isDebug`). Generators of other worlds return `None`.
    fn debug_blocks(&self) -> Option<plank_world::DebugBlocks> {
        None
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

    /// The seed of the level random a new chunk's creature pass draws its spawn rules and
    /// `finalizeSpawn` from (vanilla `WorldGenRegion.getRandom`: the settings' random state's
    /// `minecraft:worldgen_region_random` factory at the chunk's corner), or `None` when this
    /// generator spawns no creatures in new chunks (vanilla `spawnOriginalMobs`: superflat,
    /// debug and empty worlds, noise settings with `disable_mob_generation`).
    fn creature_spawn_random(&self, chunk: ChunkPos) -> Option<RegionRandomSeed> {
        let _ = chunk;
        None
    }

    /// The level facts generation reads from now on (structure mobs' local difficulty, moon
    /// phase and game time). The server publishes them once per tick; a generator that spawns
    /// nothing ignores them.
    fn set_generation_facts(&self, facts: GenerationFacts) {
        let _ = facts;
    }

    /// `/locate structure`: the nearest valid start of one of `structures` (registry ids)
    /// within `radius` chunks of `origin`, as its reference position (the start chunk's
    /// corner at y 0) and the structure found. `chunk_in_bounds` answers whether a candidate
    /// chunk is inside the level's world border (Paper skips the others). The default knows
    /// no structures.
    fn locate_structure(
        &self,
        structures: &[Identifier],
        origin: BlockPos,
        radius: i32,
        chunk_in_bounds: &dyn Fn(ChunkPos) -> bool,
    ) -> Option<(BlockPos, Identifier)> {
        let _ = (structures, origin, radius, chunk_in_bounds);
        None
    }

    /// `StructureManager.getStructureWithPieceAt` (the structures location predicate):
    /// whether `pos` lies inside a piece of a start of one of `structures` (registry
    /// ids) that the chunk at `pos` references. `chunk_at` answers the level's loaded
    /// chunks, whose saved starts and references the manager reads. The default knows no
    /// structures.
    fn structure_has_piece_at<'a>(
        &self,
        pos: BlockPos,
        structures: &[Identifier],
        chunk_at: &dyn Fn(ChunkPos) -> Option<&'a Chunk>,
    ) -> bool {
        let _ = (pos, structures, chunk_at);
        false
    }

    /// `/locate biome`: the first position in vanilla's spiral around `origin` whose biome is
    /// one of `biomes` (registry ids), sampling every `horizontal` blocks in a column and
    /// every `vertical` blocks in Y, within `radius` blocks, and that biome. The default knows
    /// no biomes.
    fn locate_biome(
        &self,
        biomes: &[Identifier],
        origin: BlockPos,
        radius: i32,
        horizontal: i32,
        vertical: i32,
    ) -> Option<(BlockPos, Identifier)> {
        let _ = (biomes, origin, radius, horizontal, vertical);
        None
    }

    /// `ChunkGenerator.findNearestMapStructure` for an exploration map: the reference
    /// position (the start chunk's corner at y 0) of the nearest valid start of a structure
    /// in `structures` (registry ids) within `radius` chunks of `origin`. When
    /// `create_reference` the found start is claimed, as vanilla does: a start is referenced
    /// once, so a later map skips it. The default knows no structures.
    fn locate_map_structure(
        &self,
        structures: &[Identifier],
        origin: BlockPos,
        radius: i32,
        create_reference: bool,
    ) -> Option<BlockPos> {
        let _ = (structures, origin, radius, create_reference);
        None
    }

    /// The biome at `pos` (`Level.getBiome`), as its registry id, for a map's biome preview.
    /// The default knows no biomes.
    fn biome_at(&self, pos: BlockPos) -> Option<Identifier> {
        let _ = pos;
        None
    }

    /// 26.4's biomes step of a retrogen chunk (`ChunkStatusTasks.upscaleBiomes`): the 4096
    /// block biomes of every section of `sections` (lowest first), one id per block in the
    /// container's index order.
    ///
    /// `stored_noise` answers the stored noise cell of a neighbour that still has its noise
    /// biomes, at absolute quart coordinates; `finished` answers the chunk of a finished
    /// neighbour (already full), whose block at the cell's corner is read. Both return `None`
    /// when they do not have the neighbour, and the generator's own noise source answers
    /// instead. The height rules (clamp the cell, clamp the block) are the generator's.
    /// The default cannot run the step.
    fn upscale_retrogen_biomes<'a>(
        &self,
        pos: ChunkPos,
        dimension: &'static DimensionType,
        sections: Range<i32>,
        stored_noise: &dyn Fn(i32, i32, i32) -> Option<u32>,
        finished: &dyn Fn(i32, i32) -> Option<&'a Chunk>,
    ) -> Option<Vec<Vec<u32>>> {
        let _ = (pos, dimension, sections, stored_noise, finished);
        None
    }

    /// `/place structure`: generates `structure` (a `minecraft:worldgen/structure` id) at
    /// the chunk of `pos` and places its pieces into `level`. False when the structure is
    /// unknown or has no generator, or its start is invalid. The default knows no
    /// structures.
    fn place_structure(
        &self,
        structure: &str,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let _ = (structure, pos, level);
        PlaceOutcome::Failed
    }

    /// `/place jigsaw`: generates a jigsaw structure from `pool` toward `target` with at
    /// most `max_depth` expansions at `pos`. False when nothing was generated. The default
    /// knows no template pools.
    fn place_jigsaw(
        &self,
        pool: &str,
        target: &str,
        max_depth: i32,
        pos: BlockPos,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let _ = (pool, target, max_depth, pos, level);
        PlaceOutcome::Failed
    }

    /// A jigsaw block's generate button (`JigsawBlockEntity.generate`): generates from
    /// `pool` toward `target` at `pos` (the block in front of the jigsaw), drawing from
    /// the live level random handed over in `random` (and handed back advanced), with
    /// `keep_jigsaws` as the packet asked. False when nothing was generated (an unknown
    /// pool, an empty centre, or no anchor jigsaw). The default knows no template pools.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call of vanilla's JigsawBlockEntity.generate"
    )]
    fn generate_jigsaw_block(
        &self,
        pool: &str,
        target: &str,
        levels: i32,
        pos: BlockPos,
        keep_jigsaws: bool,
        random: &mut LevelRandomState,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let _ = (pool, target, levels, pos, keep_jigsaws, random, level);
        PlaceOutcome::Failed
    }

    /// `/place template`: places the structure template `template` at `pos`, with
    /// `rotation` (0 none, 1 clockwise 90, 2 180, 3 counterclockwise 90), `mirror` (0 none,
    /// 1 left-right, 2 front-back), `integrity`, `seed` and `strict` shape updates. False
    /// when the template is missing. The default knows no templates.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call of vanilla's placeTemplate"
    )]
    fn place_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        let _ = (
            template, pos, rotation, mirror, integrity, seed, strict, level,
        );
        PlaceOutcome::Failed
    }

    /// A structure block's load of one of the game's own templates (`placeStructure` on a
    /// jar template): like [`Self::place_template`] but with the block's entity switch.
    /// The default drops the switch (there is no jar-template placement beyond
    /// [`Self::place_template`]).
    #[allow(
        clippy::too_many_arguments,
        reason = "one call of vanilla's placeStructure"
    )]
    fn place_jar_template(
        &self,
        template: &str,
        pos: BlockPos,
        rotation: u8,
        mirror: u8,
        _ignore_entities: bool,
        integrity: f32,
        seed: i64,
        strict: bool,
        level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        self.place_template(
            template, pos, rotation, mirror, integrity, seed, strict, level,
        )
    }

    /// `/place template` of a template resolved from the world's generated folder or the
    /// manager's cache (its file NBT): the command's loaded-chunk check applies and its
    /// entities are placed. The default places nothing.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call of vanilla's placeTemplate"
    )]
    fn place_template_nbt(
        &self,
        _template_nbt: &plank_nbt::Compound,
        _pos: BlockPos,
        _rotation: u8,
        _mirror: u8,
        _integrity: f32,
        _seed: i64,
        _strict: bool,
        _level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        PlaceOutcome::Failed
    }

    /// A structure block's load: places the template decoded from its file NBT
    /// (`placeStructure`), with the codes of [`Self::place_template`] and the entity
    /// switch. The default places nothing.
    #[allow(
        clippy::too_many_arguments,
        reason = "one call of vanilla's placeStructure"
    )]
    fn place_structure_template(
        &self,
        _template_nbt: &plank_nbt::Compound,
        _pos: BlockPos,
        _rotation: u8,
        _mirror: u8,
        _ignore_entities: bool,
        _integrity: f32,
        _seed: i64,
        _strict: bool,
        _level: &mut dyn PlaceLevel,
    ) -> PlaceOutcome {
        PlaceOutcome::Failed
    }

    /// The size of the game's own template `id`, or `None` when the jar has no such
    /// template. The default knows none.
    fn jar_template_size(&self, _id: &str) -> Option<(i32, i32, i32)> {
        None
    }
}

/// What a `/place` world-generation action did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceOutcome {
    /// The structure, jigsaw or template was placed.
    Placed,
    /// It could not be generated (an invalid start, an unknown id, a missing template).
    Failed,
    /// The placement needs chunks that are not loaded (`argument.pos.unloaded`).
    NotLoaded,
}

/// A live level as a world-generation action (`/place`) reads and writes it: the server's
/// level adapter implements it over the loaded chunks of the level.
pub trait PlaceLevel {
    /// A copy of the loaded chunk at `pos`, or `None` when it is not loaded.
    fn chunk(&mut self, pos: ChunkPos) -> Option<Chunk>;
    /// Writes `state` at `pos` with the update `flags`; whether the level took the write.
    fn set_block(&mut self, pos: BlockPos, state: u16, flags: u32) -> bool;
    /// Replaces the block entity at `pos` with `nbt`.
    fn set_block_entity(&mut self, pos: BlockPos, nbt: plank_nbt::Compound);
    /// Spawns an entity from its saved NBT.
    fn add_entity(&mut self, nbt: plank_nbt::Compound);
    /// Schedules a block tick of `block` at `pos` after `delay` ticks.
    fn schedule_block_tick(&mut self, pos: BlockPos, block: u32, delay: i32);
    /// Schedules a fluid tick of `fluid` at `pos` after `delay` ticks.
    fn schedule_fluid_tick(&mut self, pos: BlockPos, fluid: u32, delay: i32);
    /// The level's bottom Y.
    fn min_y(&self) -> i32;
    /// The level's height.
    fn height(&self) -> i32;
    /// The level's sea level.
    fn sea_level(&self) -> i32;
    /// The level's biome zoom seed.
    fn biome_zoom_seed(&self) -> i64;
    /// The world seed.
    fn seed(&self) -> i64;
    /// The level random's next long (the decoration draws).
    fn next_random(&mut self) -> i64;
    /// The live level random's state, for a generation that draws from it as it stands
    /// (a jigsaw generation's placement, like vanilla's `generateJigsaw`).
    fn level_random_state(&mut self) -> LevelRandomState;
    /// Stores the level random back advanced (see [`PlaceLevel::level_random_state`]).
    fn set_level_random_state(&mut self, state: LevelRandomState);
}

/// The live level random's state (the legacy generator's 48-bit state and its
/// float-double switch), handed to a generation that draws from it as it stands and
/// taken back advanced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelRandomState {
    /// The generator's 48-bit state.
    pub state: u64,
    /// Whether `nextDouble` uses the float product.
    pub float_double: bool,
}

/// A seeded generation-region random: the algorithm the noise settings select and its state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionRandomSeed {
    /// `XoroshiroRandomSource` with this 128-bit state (low and high halves).
    Xoroshiro {
        /// Low half.
        lo: u64,
        /// High half.
        hi: u64,
    },
    /// `LegacyRandomSource` seeded with this value.
    Legacy(i64),
}

/// The level facts world generation reads while it decorates (vanilla's `WorldGenRegion`
/// delegates them to its live level): the difficulty, the overworld clock, the game time and
/// the moon brightness. A new world's facts are the default.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GenerationFacts {
    /// The difficulty id (0 peaceful to 3 hard).
    pub difficulty: i32,
    /// The overworld clock time (`getOverworldClockTime`, local difficulty's day count).
    pub day_time: i64,
    /// The level's game time (`getGameTime`).
    pub game_time: i64,
    /// The moon brightness (`getMoonBrightness`, 1.0 at full moon).
    pub moon_brightness: f32,
}

impl Default for GenerationFacts {
    /// A new world: easy, day 0 at time 0, full moon.
    fn default() -> Self {
        Self {
            difficulty: 1,
            day_time: 0,
            game_time: 0,
            moon_brightness: 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn address() -> SocketAddr {
        "127.0.0.1:25565".parse().unwrap()
    }

    #[test]
    fn login_attempt_carries_name_address_and_profile() {
        let profile = GameProfile::offline("Alex");
        let attempt = LoginAttempt {
            name: "Alex",
            address: address(),
            profile: Some(profile.clone()),
        };
        assert_eq!(attempt.name, "Alex");
        assert_eq!(attempt.address, address());
        assert_eq!(attempt.profile, Some(profile));
        assert_eq!(attempt.clone(), attempt);

        let unauthenticated = LoginAttempt {
            name: "Alex",
            address: address(),
            profile: None,
        };
        assert_eq!(unauthenticated.profile, None);
        assert_ne!(unauthenticated, attempt);
    }

    #[test]
    fn ports_are_send_sync() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}

        assert_send_sync::<Arc<dyn Authenticator>>();
        assert_send_sync::<Arc<dyn ProxyForwarding>>();
        assert_send_sync::<Arc<dyn ProfileKeyAuthority>>();
        assert_send_sync::<Arc<dyn UserCache>>();
    }
}
