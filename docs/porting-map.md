# Porting map

Which vanilla/Paper code each Plank module reimplements. "Behaviour" means reimplemented from
observed behaviour and reading, never copied.

| Vanilla / Paper | Plank | Notes |
|---|---|---|
| `network.VarInt`, `VarLong`, `Utf8String`, `FriendlyByteBuf`, `codec.ByteBufCodecs` | `plank-protocol::types`, `codec` | |
| `network.Varint21FrameDecoder`, `Varint21LengthFieldPrepender`, `CompressionDecoder/Encoder` | `plank-protocol::frame` | Sans-IO |
| `network.protocol.*` packets (handshake, status, login, configuration, subset of game) | `plank-protocol::packets` | Ids generated from `packets.json` |
| `nbt.NbtIo`, `NbtAccounter`, `Tag` types | `plank-nbt` | Depth limit 512; decoded memory charged against a 1 GiB quota like `NbtAccounter`; iterative decode and encode; Java `NumericTag` getters |
| `network.chat.ComponentSerialization` (subset) | `plank-types::text`, `plank-protocol::text` | Plain text collapses to a bare string |
| `core.BlockPos`, `world.level.ChunkPos`, `core.SectionPos` | `plank-types::pos` | |
| `core.UUIDUtil.createOfflineProfile` | `plank-types::offline_uuid` | Checked against Java |
| `util.SimpleBitStorage` | `plank-world::BitStorage` | |
| `world.level.chunk.PalettedContainer`, `Strategy`, palettes | `plank-world::PalettedContainer` | |
| `world.level.chunk.LevelChunkSection` | `plank-world::Section` | Non-air and fluid counts |
| `world.level.chunk.DataLayer` | `plank-world::LightLayer` | Uniform layers stored compactly |
| Starlight `SWMRNibbleArray` (Moonrise patch) | `plank-world::LightNibble`, `ChunkLight` | `Null`/`Uninit`/`Init`/`Hidden` states; trusted vs computed origin |
| `world.level.levelgen.Heightmap` | `plank-world::heightmap` (`Heightmaps`, `HeightmapKind`), `Chunk::prime_heightmaps`, `Chunk::set_block` | All six kinds; priming and `update` with the motion-blocking tags and fluids |
| `world.level.block.entity.BlockEntity` (saved form), `LevelChunk` pending block entities | `plank-world::BlockEntities` | Live and pending (`keepPacked`) entities, full saved compound |
| `world.level.levelgen.FlatLevelSource`, `FlatLevelGeneratorSettings` | `plank-worldgen::FlatGenerator` (`classic`, `from_settings`), `EmptyGenerator` | Layers and biome only; features, lakes and structures ignored with a warning |
| `network.protocol.game.ClientboundLevelChunkPacketData`, `ClientboundLightUpdatePacketData` | `plank-app::game::chunk_packet` | Light range matches Starlight/Moonrise; block entities in (y, z, x) order |
| `BlockEntity.getUpdateTag` / `saveCustomOnly` per type (Paper 26.3) | `plank-app::game::update_tags` | Table-driven, state-aware; `PublicBukkitValues` stripped |
| `server.network.ServerHandshakePacketListenerImpl` | `plank-net::connection::handle` | |
| `server.network.ServerStatusPacketListenerImpl`, `network.protocol.status.ServerStatus` | `plank-net::connection::status_phase`, `ServerStatus::to_json` | |
| `server.network.ServerLoginPacketListenerImpl` (offline path) | `plank-net::connection::login_phase` + `plank-app::Frontend` (`LoginGate`) | |
| `server.network.ServerConfigurationPacketListenerImpl`, `config.SynchronizeRegistriesTask`, `core.RegistrySynchronization`, `tags.TagNetworkSerialization` | `plank-net::connection::configuration_phase`, `plank-app::configuration` | |
| `server.network.ServerCommonPacketListenerImpl.keepConnectionAlive` | `plank-app::game::player::keep_alive`, `plank-net` (configuration) | |
| `server.players.PlayerList.placeNewPlayer`, `sendLevelInfo` (subset) | `plank-app::game::player::send_join_sequence` | |
| `server.players.PlayerList.placeNewPlayer` / `remove` (Paper order), `tick` latency | `plank-app::game::chat` (`announce_join`, `announce_quit`, `broadcast_latency`) | Paper's join/quit order and messages |
| `ServerGamePacketListenerImpl.handleChat`, `OutgoingChatMessage`, `PlayerChatMessage` (unsigned) | `plank-app::game::chat::handle_chat` | Offline-mode chat only (M5: signing) |
| `ChunkMap.TrackedEntity`, Moonrise entity tracker, `ServerEntity` (pairing, `sendChanges`) | `plank-app::game::tracking` | Players only; Paper patch 0031 |
| `ServerWaypointManager`, `WaypointTransmitter` | `plank-app::game::tracking` (waypoints) | Locator bar for players |
| `ServerGamePacketListenerImpl.handleMovePlayer`, `handleAcceptTeleportPacket`, flying kick | `plank-app::game::player::movement` | Arithmetic checks with Paper's speed formula; no collision yet |
| `server.network.PlayerChunkSender`, `server.level.ChunkTrackingView` | `plank-app::game::chunk_view` | Vanilla pacing, not Moonrise's; two-chunk buffer (473 chunks at view distance 10) |
| `server.MinecraftServer` tick loop | `plank-app::game::GameLoop` | 20 TPS, "Can't keep up!" |
| `server.dedicated.DedicatedServerProperties` (subset) | `plank-config` | Same keys and defaults |
| `world.level.chunk.storage.RegionFile`, `RegionBitmap`, `RegionFileVersion` (+ Paper's `count==255` fix) | `plank-anvil::region`, `compression` | No Moonrise header recalculation; zero-count and overlapping entries protected; external `.mcc` committed before the header |
| lz4-java `LZ4BlockOutputStream`/`LZ4BlockInputStream` framing | `plank-anvil::lz4block` | Behaviour from the format; checksum `xxh32(seed 0x9747B28C) & 0x0FFFFFFF` |
| `world.level.chunk.storage.SerializableChunkData`, Moonrise chunk serialisation (Starlight light, palette reuse) | `plank-anvil::codec` | Carry-through of every key Plank does not own; proto carry |
| `world.level.chunk.storage.IOWorker`, Moonrise `MoonriseRegionFileIO` | `plank-anvil::io` | Region-keyed std workers, coalescing, read-your-writes ([ADR 0008](adr/0008-storage-and-io-threads.md)) |
| `util.DirectoryLock` | `plank-anvil::session_lock` | Plus a process-wide registry emulating the JDK file-lock table |
| `world.level.storage.LevelStorageSource`, `PrimaryLevelData`, `SavedDataStorage`, Paper `VanillaWorldMigration` | `plank-anvil::level` | Gate, `level.dat` `_old` restore, Paper layout, create-new import |
| `util.Util.safeReplaceFile`, `NbtIo.writeCompressed` | `plank-anvil::nbt_file` | Temp file + rename, rename retries with backoff, fixed gzip header |
| `world.level.storage.PlayerDataStorage` (+ Paper's offline-UUID fallback) | `plank-anvil::player` | Corrupt backups, `.dat_old`, owned-key merge |
| `server.level.ChunkMap`, `DistanceManager`, Moonrise chunk loader | `plank-app::game::chunks` | Square of view distance + 2, Paper's load caps and unload pacing, Moonrise autosave cap |
| `world.clock.ServerClockManager` | `plank-app::game::level` | Clock ticking in IEEE `f32`, `set_time` rate rule |
| `server.network.config.PrepareSpawnTask`, `Entity.load`/`snapTo`, `Inventory` slot checks | `plank-app::game::player_data` | Sanitising, world selection, no spawn finder |
| Paper/vanilla spawn preparation logs (`Preparing spawn area: N%`) | `plank-app::pregen` | Pregeneration of new worlds (D18), region-major, cancellable |
| `util.Crypt` (RSA key pair, server hash, CFB8 cipher) | `plank-protocol::crypto` | Signed hex SHA-1 like `BigInteger.toString(16)` |
| `server.network.ServerLoginPacketListenerImpl` (online mode) | `plank-net::login`, `connection` | Encryption request, key, `hasJoined`, login deadline |
| authlib `YggdrasilMinecraftSessionService`, services key set, endpoint discovery | `plank-auth::{session, discovery, keys}` | One shared HTTP client (reqwest + rustls/ring) |
| Paper `VelocityProxy`, Spigot BungeeCord handshake | `plank-auth::proxy` | Velocity modern forwarding v1-v4 (HMAC-SHA256), BungeeCord `\0`-split host |
| `network.chat.SignedMessageChain`, `LastSeenMessagesValidator`, `MessageSignatureCache`, `RemoteChatSession` | `plank-app::game::secure_chat` | |
| `server.players.GameProfileCache` (`usercache.json`) | `plank-auth::usercache` | Renamed join message |
| Brigadier 1.3.11 (`CommandDispatcher`, `StringReader`, tree, suggestions, built-in arguments) | `plank-brigadier` | MIT port with the upstream tests; UTF-16 positions |
| `commands.Commands` (registration, `sendCommands`), `CommandSourceStack` | `plank-app::game::commands::{mod, source, tree, dispatch, feedback}` | One encoded tree per op level; feedback as data |
| `commands.arguments.*` (selectors, coordinates, components, game profiles, resources, time, game mode) | `plank-app::game::commands::arguments` | Players-only selectors |
| `nbt.TagParser` / SNBT grammar | `plank-nbt::snbt` | |
| `server.commands.*` (the M6 set) | `plank-app::game::commands::builtin` | One file per command |
| `server.players.{ServerOpList, UserWhiteList, UserBanList, IpBanList, StoredUserList}`, `PlayerList.canPlayerLogin` | `plank-userfiles`, `plank-app::admin` | Gson-style JSON, Paper's semantics |
| `server.rcon.thread.RconThread`, `RconClient` | `plank-net::rcon` | |
| `server.ServerTickRateManager`, `world.TickRateManager` | `plank-app::game::tick_rate` | |
| `world.level.gamerules.GameRules` | `plank-data::game_rules`, `plank-app::game::world_state` | Typed rules, stored in the `game_rules` saved data |

