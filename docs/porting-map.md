# Porting map

Which vanilla/Paper code each Plank module reimplements. "Behaviour" means reimplemented from
observed behaviour and reading, never copied.

| Vanilla / Paper | Plank | Notes |
|---|---|---|
| `network.VarInt`, `VarLong`, `Utf8String`, `FriendlyByteBuf`, `codec.ByteBufCodecs` | `plank-protocol::types`, `codec` | |
| `network.Varint21FrameDecoder`, `Varint21LengthFieldPrepender`, `CompressionDecoder/Encoder` | `plank-protocol::frame` | Sans-IO |
| `network.protocol.*` packets (handshake, status, login, configuration, subset of game) | `plank-protocol::packets` | Ids generated from `packets.json` |
| `nbt.NbtIo`, `NbtAccounter`, `Tag` types | `plank-nbt` | Depth limit 512; length checks instead of byte accounting |
| `network.chat.ComponentSerialization` (subset) | `plank-types::text`, `plank-protocol::text` | Plain text collapses to a bare string |
| `core.BlockPos`, `world.level.ChunkPos`, `core.SectionPos` | `plank-types::pos` | |
| `core.UUIDUtil.createOfflineProfile` | `plank-types::offline_uuid` | Checked against Java |
| `util.SimpleBitStorage` | `plank-world::BitStorage` | |
| `world.level.chunk.PalettedContainer`, `Strategy`, palettes | `plank-world::PalettedContainer` | |
| `world.level.chunk.LevelChunkSection` | `plank-world::Section` | Non-air and fluid counts |
| `world.level.chunk.DataLayer` | `plank-world::LightLayer` | Uniform layers stored compactly |
| `world.level.levelgen.Heightmap` (client types) | `plank-world::Chunk::heightmap` | "Non-air" until material data exists |
| `world.level.levelgen.FlatLevelSource` (default preset) | `plank-worldgen::FlatGenerator` | |
| `network.protocol.game.ClientboundLevelChunkPacketData`, `ClientboundLightUpdatePacketData` | `plank-app::game::chunk_packet` | Light range matches Starlight/Moonrise |
| `server.network.ServerHandshakePacketListenerImpl` | `plank-net::connection::handle` | |
| `server.network.ServerStatusPacketListenerImpl`, `network.protocol.status.ServerStatus` | `plank-net::connection::status_phase`, `ServerStatus::to_json` | |
| `server.network.ServerLoginPacketListenerImpl` (offline path) | `plank-net::connection::login_phase` + `plank-app::Frontend` (`LoginGate`) | |
| `server.network.ServerConfigurationPacketListenerImpl`, `config.SynchronizeRegistriesTask`, `core.RegistrySynchronization`, `tags.TagNetworkSerialization` | `plank-net::connection::configuration_phase`, `plank-app::configuration` | |
| `server.network.ServerCommonPacketListenerImpl.keepConnectionAlive` | `plank-app::game::player::keep_alive`, `plank-net` (configuration) | |
| `server.players.PlayerList.placeNewPlayer`, `sendLevelInfo` (subset) | `plank-app::game::player::send_join_sequence` | |
| `server.network.PlayerChunkSender`, `server.level.ChunkTrackingView` | `plank-app::game::chunk_view` | Vanilla pacing, not Moonrise's |
| `server.MinecraftServer` tick loop | `plank-app::game::GameLoop` | 20 TPS, "Can't keep up!" |
| `server.dedicated.DedicatedServerProperties` (subset) | `plank-config` | Same keys and defaults |
