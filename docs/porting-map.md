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
| Starlight `SWMRNibbleArray` (Moonrise patch) | `plank-world::LightNibble`, `ChunkLight` (`light::storage`) | `Null`/`Uninit`/`Init`/`Hidden` states ported (GPLv3, [ADR 0016](adr/0016-light-engine.md)); one copy per nibble; trusted vs computed origin |
| `world.level.levelgen.Heightmap` | `plank-world::heightmap` (`Heightmaps`, `HeightmapKind`), `Chunk::prime_heightmaps`, `Chunk::set_block` | All six kinds; priming and `update` with the motion-blocking tags and fluids |
| `world.level.block.entity.BlockEntity` (saved form), `LevelChunk` pending block entities | `plank-world::BlockEntities` | Live and pending (`keepPacked`) entities, full saved compound |
| `world.level.levelgen.FlatLevelSource`, `FlatLevelGeneratorSettings` | `plank-worldgen::FlatGenerator` (`classic`, `from_settings`), `EmptyGenerator` | Layers and biome only; features, lakes and structures ignored with a warning |
| `network.protocol.game.ClientboundLevelChunkPacketData`, `ClientboundLightUpdatePacketData` | `plank-app::game::chunk_packet` | Light range matches Starlight/Moonrise; block entities in (y, z, x) order; past 750, block entities with an update packet are sent apart |
| `BlockEntity.getUpdateTag` / `saveCustomOnly` per type (Paper 26.3) | `plank-app::game::update_tags` | Table-driven, state-aware; `PublicBukkitValues` stripped |
| `server.network.ServerHandshakePacketListenerImpl` | `plank-net::connection::handle` | |
| `server.network.ServerStatusPacketListenerImpl`, `network.protocol.status.ServerStatus` | `plank-net::connection::status_phase`, `ServerStatus::to_json` | |
| `server.network.ServerLoginPacketListenerImpl` (offline path) | `plank-net::connection::login_phase` + `plank-app::Frontend` (`LoginGate`) | |
| `server.network.ServerConfigurationPacketListenerImpl`, `config.SynchronizeRegistriesTask`, `core.RegistrySynchronization`, `tags.TagNetworkSerialization` | `plank-net::connection::configuration_phase`, `plank-app::configuration` | |
| `server.network.ServerCommonPacketListenerImpl.keepConnectionAlive` | `plank-app::game::player::keep_alive`, `plank-net` (configuration) | |
| `server.players.PlayerList.placeNewPlayer`, `sendLevelInfo` (subset) | `plank-app::game::player::send_join_sequence` | |
| `server.players.PlayerList.placeNewPlayer` / `remove` (Paper order), `tick` latency | `plank-app::game::chat` (`announce_join`, `announce_quit`, `broadcast_latency`) | Paper's join/quit order and messages |
| `ServerGamePacketListenerImpl.handleChat`, `OutgoingChatMessage`, `PlayerChatMessage` (unsigned) | `plank-app::game::chat::handle_chat` | Offline-mode chat only (M5: signing) |
| `ChunkMap.TrackedEntity`, Moonrise entity tracker, `ServerEntity` (pairing, `sendChanges`) | `plank-app::game::tracking::{mod, player, generic, attributes, swing}` | Players and every store entity (step 6a″, per-entity update slots from pairing, per-kind spawn data); `update_attributes` in registry order; swings; Paper patch 0031 |
| `ServerWaypointManager`, `WaypointTransmitter` | `plank-app::game::tracking` (waypoints) | Locator bar for players |
| `ServerGamePacketListenerImpl.handleMovePlayer`, `handleAcceptTeleportPacket`, flying kick | `plank-app::game::player::movement` | Paper's speed formula widened by the server-side velocity; since M10 the server move, "moved wrongly", the clip check and the flying kick with real shapes |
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
| `commands.arguments.*` (selectors, coordinates, components, game profiles, resources, time, game mode, block states and predicates, item stacks and predicates) | `plank-app::game::commands::arguments` | Selectors over players and store entities (`type`, `distance`, `limit`, `sort` since M10); `item_predicate` supports the `count`, `damage` and `custom_data` sub-predicates |
| `nbt.TagParser` / SNBT grammar | `plank-nbt::snbt` | |
| `server.commands.*` (the M6 set; `GiveCommand`, `ClearInventoryCommands`, `SetBlockCommand`, `FillCommand`, `RecipeCommand` in M7; `SummonCommand`, `KillCommand`, `DamageCommand`, `EffectCommands`, `SetSpawnCommand`, `ExperienceCommand`, `AttributeCommand` and entity targets of `TeleportCommand` in M10) | `plank-app::game::commands::builtin` | One file per command |
| `server.players.{ServerOpList, UserWhiteList, UserBanList, IpBanList, StoredUserList}`, `PlayerList.canPlayerLogin` | `plank-userfiles`, `plank-app::admin` | Gson-style JSON, Paper's semantics |
| `server.rcon.thread.RconThread`, `RconClient` | `plank-net::rcon` | |
| `server.ServerTickRateManager`, `world.TickRateManager` | `plank-app::game::tick_rate` | |
| `world.level.gamerules.GameRules` | `plank-data::game_rules`, `plank-app::game::world_state` | Typed rules, stored in the `game_rules` saved data |
| `world.item.ItemStack` (persistent and optional stream codecs), `ItemStackTemplate` | `plank-items::{stack, wire}` | Count 1–99; patch normalised against the item's defaults ([ADR 0014](adr/0014-items-and-game-domain.md)) |
| `core.component.DataComponentPatch`, `PatchedDataComponentMap` | `plank-items::patch` | Persistent, stream and delimited (creative) forms |
| `core.component.DataComponents` and the `world.item.component` value types | `plank-items::components` | All 122 types, one schema each |
| DataFixerUpper `DynamicOps` and `Codec`, `NbtOps`, `JsonOps` | `plank-items::{ops, codec}` | An ops trait and the `record!` macro; behaviour only |
| `util.HashOps`, `network.HashedStack`, `HashedPatchMap` | `plank-items::hash` | CRC32C table in the crate |
| `network.chat.ComponentSerialization` (codec form, inside items) | `plank-items::components::text` | Every content type, style field and event; inline dialogs kept as NBT |
| `core.Holder`, `HolderSet` and their codecs | `plank-items::registry` | Network ids in registry order; tags not checked against registry tags |
| `world.ItemStackWithSlot`, `ContainerHelper` (saved item lists) | `plank-items::slot`, `plank-game::container::block_entity` | Undecodable entries kept as locked slots |
| `handleSetCreativeModeSlot` decoding, `ItemStack.validateStrict` | `plank-items::creative` | Paper's depth and size quotas |
| Block and state properties (destroy time, explosion resistance, tool requirement, `replaceable`, shapes, `isFaceSturdy`, light emission and dampening, face occlusion shapes), `SoundType`, `BlockItem`, clone items, crafting remainders | `plank-data::{physics, shapes, light, items, sound}` | Printed by Plank's data probe ([ADR 0013](adr/0013-data-probe.md)), not ported |
| `world.level.Level.setBlock`, `LevelChunk.setBlockState`, `Block.UPDATE_*` | `plank-game::world` (`BlockWorld`, `flags`), `plank-app::game::block_world` | One mutation seam ([ADR 0015](adr/0015-block-interaction.md)) |
| `world.level.redstone.CollectingNeighborUpdater` (+ Paper's `max-chained-neighbor-updates`) | `plank-game::world::updater` | Its listener reports each update as it starts, like the `minecraft:neighbor_updates` debug channel (M9) |
| `ChunkHolder.changedBlocksPerSection` (fastutil set order) | `plank-game::world::events` (`ChangedBlocks`) | |
| `world.ticks.LevelChunkTicks`, `ScheduledTick`, `SavedTick` | `plank-world::scheduled_ticks` (`TickList`, `ScheduledTicks`), `plank-anvil::codec::ticks` | Pending list, heap and key set; numeric tick types, names only in the codec ([ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md)) |
| `world.ticks.LevelTicks`, `Level.scheduleTick`, `hasScheduledTick`, `willTickThisTick` | `plank-game::world::ticks` (`level`: `LevelTicks`) | Ties between chunks broken by chunk key; caps from `plank.toml [ticks]` |
| `BlockBehaviour.updateShape`, `Block.updateOrDestroy`, `SupportType` and sturdy faces | `plank-game::blocks::{shape_update, support}` | |
| `world.level.block.*Block` placement and shape rules (`getStateForPlacement`, `canSurvive`, `canBeReplaced`, `updateShape`, `setPlacedBy`) | `plank-game::blocks::families` | One family per group of classes; the others listed in `DEFERRED` |
| `SignBlock`, `SignBlockEntity`, `SignApplicator` items (dyes, glow and ink sacs, honeycomb), `handleSignUpdate` | `plank-game::blocks::sign`, `plank-app::game::interaction::sign` | Paper's editor rules |
| Fresh block entity saved keys, `BlockItem.updateCustomBlockEntityTag`, `BlockEntity.applyComponentsFromItemStack` | `plank-game::blocks::families::block_entity` | |
| `ServerPlayerGameMode` (digging) with Paper's lag-compensated clock | `plank-game::interaction::dig`, `plank-app::game::interaction::dig` | Wall-clock timing |
| `BlockBehaviour.getDestroyProgress`, `Player.getDestroySpeed` | `plank-game::interaction::destroy_speed` | Haste, Mining Fatigue and Conduit Power not read yet |
| `Player.blockActionRestricted`, spawn protection, adventure `can_break` and `can_place_on` | `plank-game::interaction::rules` | |
| `UseOnContext`, `BlockPlaceContext`, `Direction.orderedByNearest` | `plank-game::interaction::place_context` | Vanilla's sine table |
| `BlockItem.place`, `ItemStack.useOn` with Paper's block capture | `plank-game::interaction::place` | Capture and replay; sound at the clicked block |
| `ServerPlayerGameMode.useItemOn`, `useItem`; `handleUseItemOn`, `handleUseItem` with Spigot's packet spam limiter | `plank-game::interaction::use_on`, `plank-app::game::interaction::{use_item_on, use_item, limits}` | |
| `world.level.storage.loot` (tables, pools, conditions, functions, number providers), `RandomSequences`, `XoroshiroRandomSource`, `LegacyRandomSource` | `plank-game::loot::{table, eval, random}` | Every type the block tables use |
| `Block.dropResources`, `popResource`, `Containers.dropContents`, `BlockEntity.collectComponents` | `plank-game::loot::{drops, components}` | |
| `AbstractContainerMenu`, `RemoteSlot`, `Slot` and its subclasses (with Paper's patches) | `plank-game::menu::{mod, slot, remote, click, quick_move}` | Click table, quick craft, 15-bit state ids |
| `InventoryMenu`, `ChestMenu`, `DispenserMenu`, `HopperMenu`, `ShulkerBoxMenu`, `CraftingMenu`, `ResultSlot`, `CrafterMenu` | `plank-game::menu::{inventory_menu, chest, generic_3x3, hopper, shulker, crafting, result_slot, crafter}` | The crafter's result preview is sent as its own slot update |
| `world.entity.player.Inventory`, `EntityEquipment`, `PlayerEnderChestContainer`, `ItemStack.hurtAndBreak` | `plank-game::inventory` | |
| `ChestBlock`, `BarrelBlock`, `EnderChestBlock`, `ShulkerBoxBlock` (use), `ContainerOpenersCounter` (+ Paper's delayed close), `LockCode` | `plank-game::container` (`openers`), `plank-app::game::containers` | Paper's open order; rechecks are scheduled block ticks, lids go through the block-event queue (M9) |
| `RecipeManager`, `RecipeMap`, the recipe types and `CustomRecipe`s, `Ingredient`, `CraftingInput`, `StackedContents`, `ServerPlaceRecipe`, `PlaceRecipeHelper`, `RecipeDisplay`, `SlotDisplay`, `ServerRecipeBook` | `plank-game::recipe` | Deterministic item choice where vanilla follows hash order |
| The hidden recipe advancements (`inventory_changed`, `enter_block`, `tick`) | `plank-game::recipe::unlock` | Narrow evaluator; no progress files |
| `PlayerList` recipe join packets, `handlePlaceRecipe` with Paper's packet limiter and recipe-spam throttler | `plank-app::game::recipes` | |
| `handleContainerClick`, `handleContainerClose`, `handleSetCreativeModeSlot`, `handleSetCarriedItem`, `handlePickItemFromBlock`, the hand swap; `LivingEntity.detectEquipmentUpdates` and Paper's sanitising of items shown to others | `plank-app::game::inventory` | |
| `world.entity.item.ItemEntity` | `plank-game::entity::item`, `plank-app::game::entities::item` | Full tick, merging with Paper's rules, damage, Paper's inactive tick (M10) |
| `ServerLevel.addFreshEntity`, `PersistentEntitySectionManager`, `Player.touch` / `ItemEntity.playerTouch` | `plank-app::game::entities` | Spawns pair at once; pickups in the player living tick (6b″) |
| `world.level.chunk.storage.EntityStorage`, `SimpleRegionStorage` (entity chunks) | `plank-anvil::entities`, `plank-anvil::io` | Opaque entities kept byte for byte ([ADR 0010](adr/0010-entities-and-poi.md)) |
| `world.entity.ai.village.poi.PoiManager`, `SectionStorage` (`Valid` flag) | `plank-anvil::poi` | Edited sections marked `Valid:0b` only |
| Starlight `StarLightEngine`, `BlockStarLightEngine`, `SkyStarLightEngine` (Moonrise patch) | `plank-world::light::{engine, block, sky, queue, empty, edges, relight}` | Ported (GPLv3, [ADR 0016](adr/0016-light-engine.md)) |
| `StarlightAbstractBlockState.isConditionallyFullOpaque`, `Shapes.faceShapeOccludes` | `plank-world::light::table` | Ported; the production table comes from the data probe |
| Paper's per-chunk light task set (`HashSet<BlockPos>` iteration order) | `plank-world::light::pending` | Java hash order emulated |
| Moonrise `ChunkLightTask`, `StarLightInterface` scheduling, `ChunkHolder.sectionLightChanged` and the light part of `broadcastChanges` | `plank-app::game::light` | Lighting step, one light pass per tick, `light_update` to border players |
| `ChunkHolder.broadcastChanges` (blocks), `ackBlockChangesUpTo` | `plank-app::game::broadcast` | |
| `ServerLevel.tick` (block ticks, fluid ticks, block events, chunk ticking, block entities), `ServerTickRateManager.runsNormally` gates | `plank-game::world::level` (phase driver), `plank-app::game::level_tick` | Steps 5a, 5c, 6a′ and 6b′ ([ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md)); `MemoryWorld::step` runs the same phases in process |
| `ChunkMap` / `DistanceManager` simulation distance, Moonrise's chunk holder manager and its entity-ticking chunk list | `plank-app::game::chunks::ticking` (`TickingAreas`) | Paper's squares (spike S5): entity ticking within `T`, block ticking within `T + 1`; Paper's list order |
| `ServerLevel.blockEvent`, `runBlockEvents`, `BlockEventData`, `doBlockEvent` | `plank-game::world::block_events`, `plank-app::game::level_tick` | Insertion-ordered set; records in chunks that do not tick are parked |
| `Level.tickBlockEntities`, `TickingBlockEntity`, `LevelChunk`'s rebindable ticker wrapper and `updateBlockEntityTicker`, `ChunkAccess.blockEntities` (fastutil map order) | `plank-game::world::be_tickers` | Moving pistons and crafters (M9) and the M9b kinds; tickers of a loaded chunk added in Paper's fastutil map order (spike S1b) ([ADR 0019](adr/0019-growth-fire-and-ticking-block-entities.md)) |
| `ServerLevel.tickChunk` with Moonrise's per-section random ticks, `LevelChunkSection` random-tick bookkeeping | `plank-game::world::random_ticks`, `plank-world::Section` (random-tick list, `RANDOM_TICKS` flag) | Paper's draw: `next_int() & 4095` per pick over the section's list |
| `ServerLevel.tickPrecipitation`, `Biome` precipitation hooks | `plank-game::world::precipitation`, `plank-game::growth::precipitation` | Paper's draws; freezing, snow piling to the rule's cap, cauldrons filling (M9b) |
| `LegacyRandomSource`, Moonrise's `SimpleThreadUnsafeRandom`, `Level.randValue` | `plank-game::world::random` (`LegacyRandom`, `SimpleRandom`, `PositionLcg`) | Seeded from the clock |
| Java `HashSet` / `HashMap` iteration order of `BlockPos` keys | `plank-game::util::java_hash` | Behaviour reproduced and checked against the JDK's output; tree bins detected, not reproduced |
| `BlockEntity` live objects of containers, ender chests, moving pistons and crafters, `setChanged` | `plank-game::block_entity` (`BlockEntityStore`) | One live store with write-through to the NBT ([ADR 0018](adr/0018-fluids-redstone-and-live-block-entities.md)) |
| `HopperBlockEntity.addItem`, `removeItem`, `getContainerAt`, `WorldlyContainer` faces (+ Paper's hopper changes) | `plank-game::container::{insert, faces}` | Hoppers, droppers and crafters; furnaces, brewing stands and the composter since M9b; Paper's merge rule |
| `FluidState`, `Fluid`, `FlowingFluid`, `WaterFluid`, `LavaFluid` | `plank-game::fluids::{state, flow, lava}` | Paper's reads of unloaded cells skipped; `water-over-lava-flow-speed` hard-wired to Paper's default |
| `FlowingFluid.canPassThroughWall`, `Shapes.mergedFaceOccludes` | `plank-game::fluids::wall` | Exact on collision box lists, memoised per shape pair and direction |
| `LiquidBlockContainer`, `BucketPickup`, `SimpleWaterloggedBlock` | `plank-game::fluids::hold` | |
| `LiquidBlock` | `plank-game::fluids::block` | Lava–water conversions, soul-soil basalt |
| `BubbleColumnBlock` | `plank-game::fluids::bubble` | Entity drag and lift in `blocks::contact` (M10) |
| `SpongeBlock`, `WetSpongeBlock` (+ Paper's two-phase absorption) | `plank-game::fluids::sponge` | Paper's single nested absorption (spike SP2) |
| `SeagrassBlock`, `TallSeagrassBlock`, `KelpBlock`, `KelpPlantBlock` | `plank-game::blocks::families::water_plants` | Kelp grows through `growth::growing` (M9b) |
| `BucketItem`, `SolidBucketItem`, `MobBucketItem`, `ItemUtils.createFilledResult` | `plank-game::interaction::bucket`, `plank-app::game::interaction::use_item` | Mob buckets do nothing until M11 |
| `BlockGetter.clip`, `ClipContext` (Moonrise's fast path) | `plank-game::interaction::clip` | Every fluid position traced with its own height |
| `SignalGetter`, `Level.updateNeighbourForOutputSignal`, `PoweredBlock` | `plank-game::redstone::signal` | Conductors from the data probe; shulker boxes from their live lid |
| `getAnalogOutputSignal` implementations, `AbstractContainerMenu.getRedstoneSignalFromContainer` | `plank-game::redstone::analog` | Containers through the live store |
| `RedStoneWireBlock`, `DefaultRedstoneWireEvaluator` | `plank-game::redstone::wire` | Vanilla's evaluator only; the update set in Java hash order |
| `RedstoneTorchBlock`, `RedstoneWallTorchBlock`, `LeverBlock`, `ButtonBlock`, `RedstoneLampBlock`, `CopperBulbBlock` | `plank-game::redstone::{torch, lever, button, lamp, bulb}` | |
| `NoteBlock`, `NoteBlockInstrument`, `BellBlock` (power) | `plank-game::redstone::{note, bell}` | Pitch computed in double precision, as Paper does |
| `DoorBlock`, `TrapDoorBlock` (+ Paper's early wire break), `FenceGateBlock` (power) | `plank-game::redstone::openable` | |
| `TrappedChestBlock` signal, `RedStoneOreBlock`, `HopperBlock` (`enabled`) | `plank-game::redstone::{trapped, ore, hopper}` | |
| `DiodeBlock`, `RepeaterBlock`, `ComparatorBlock`, `ComparatorBlockEntity`, `ObserverBlock` | `plank-game::redstone::{diode, repeater, comparator, observer}` | |
| `DispenserBlock`, `DropperBlock`, `DispenseItemBehavior` and its registered behaviours | `plank-game::redstone::dispenser` | TNT and flint and steel on TNT since M10; other behaviours that spawn entities are inert |
| `CrafterBlock`, `CrafterBlockEntity` | `plank-game::redstone::crafter`, `plank-game::menu::crafter` | |
| Block `useWithoutItem` and `attack` of redstone blocks | `plank-game::redstone::interact` | Dispatch only |
| `PistonBaseBlock` (+ Paper's changes), `PistonStructureResolver`, `MovingPistonBlock`, `PistonMovingBlockEntity`, `PistonHeadBlock` | `plank-game::piston::{base, resolver, moving, head}` | Paper's facing check, border check and old-position writes (spikes S3, S4) |
| `ServerboundDebugSubscriptionRequestPacket`, `ClientboundDebugEventPacket`, `DebugSubscriptions` | `plank-protocol::packets::play::debug` | `neighbor_updates` values only |
| `ServerDebugSubscribers`, `LevelDebugSynchronizers` (the `neighbor_updates` part) | `plank-app::game::debug` | Operators only; the three-tick delay of spike S1 |
| `world.attribute.EnvironmentAttributeSystem`, `WeatherAttributes`, the dimension timelines and their tracks | `plank-game::environment::{attributes, timeline}`, `plank-app::game::{environment, world_state::timelines}` | Only the attributes M9b reads; the per-tick snapshot after the weather step ([ADR 0019](adr/0019-growth-fire-and-ticking-block-entities.md)) |
| `Biome` climate (temperature with the frozen modifier and the height adjustment, `warmEnoughToRain`, `shouldFreeze`, `shouldSnow`) | `plank-game::environment::climate`, `plank-game::world::weather` | The per-biome temperature cache is omitted (no change of result) |
| `SimplexNoise`, `PerlinSimplexNoise`, `WorldgenRandom` and `LegacyRandomSource` seeding | `plank-game::environment::noise` | Checked against values the server jar printed (`xtask/probe/ClimateCases.java`) |
| `BiomeManager.getBiome`, `obfuscateSeed` | `plank-game::environment::biome_zoom` | The hashed seed moved from the application into the domain |
| `Level.getBrightness`, `getRawBrightness`, `getMaxLocalRawBrightness`, `Level.precipitationAt`, `isRainingAt` | `plank-game::world::{light, weather}` | Reads M8's light in every Starlight nibble state as Paper answers it |
| `context_int_provider`, `context_float_provider` and block `predicate` data pack entries | `plank-data::providers`, `plank-game::providers` | Extracted to `data/26.3/context_providers.json`; fuel times, compost chances, brewing fuel |
| `data/minecraft/worldgen/**` registries (noise settings, density functions, noises, multi-noise biome source parameters, surface rules and conditions, carvers, configured/placed features, structures, structure sets, template pools) | `plank-data::worldgen` | Extracted to `data/26.3/worldgen/*.json` (M12 layer 1); stored as data, interpreted by the later worldgen layers |
| `Xoroshiro128PlusPlus`, `XoroshiroRandomSource`, `RandomSupport` (seeding, `mixStafford13`, `seedFromHashOf`) | `plank-worldgen::random` (reusing `plank-game::loot::random::{Xoroshiro, Seed128, md5, mixStafford13}`) | `fork`/`forkPositional`/`setSeed`/`nextBoolean` added on the `Random` view; bit-exact against the 26.3 jar |
| `LegacyRandomSource`, `WorldgenRandom.Algorithm` | `plank-worldgen::random` (reusing `plank-game::loot::random::LegacyRandom`) | `string_hash` (Java `String.hashCode`) for the legacy `fromHashOf` |
| `PositionalRandomFactory` and its two implementations, `Mth.getSeed` | `plank-worldgen::random::{PositionalRandomFactory, positional_seed}` | `at` / `fromHashOf` / `fromSeed` for both algorithms |
| `GradientNoise` (the renamed `ImprovedNoise`), `PerlinNoise`, `SmearedPerlinNoise` | `plank-worldgen::noise::{PerlinNoise, SmearedPerlinNoise}` (private `GradientNoise` base) | `f32` lattice sampling in vanilla's operation order; the farlands `wrap` |
| `Noise`, `NoiseStack` | `plank-worldgen::noise::{Noise, NoiseStack}` | 3D sampling; the climate's 2D stack stays in `plank-game::environment::noise` |
| `NormalNoise` (parameters, octave building, normalization, `create`, `createParity`) | `plank-worldgen::noise::NormalNoise` | Constructor maps onto `data/26.3/worldgen/noise.json` (`base_amplitude`, `base_octave`, `octave_count`, `normalize`, `amplitude_modifiers`) |
| `BlendedNoise` (`createFbmSet`, `compileSampler`) | `plank-worldgen::noise::{BlendedNoise, FbmSet, BlendedSampler}` | The `old_blended_noise` density function's base 3D noise |
| `SimplexNoise` 3D sample | `plank-game::environment::noise::SimplexNoise::get3` (reused; the 2D sample already lived there) | |
| `DensityFunction`, `DensityFunctions` and the 26.3 generator/op density-function implementations | `plank-worldgen::density::{DensityCompiler, DensityPos, NoiseRouter}` | Decodes every extracted density node, resolves registry references and preserves vanilla `f32` operation order |
| `RandomState` noise binding and `NoiseRouter` scalar outputs | `plank-worldgen::density::{DensityCompiler, CompiledNoiseSettings, NoiseRouter}` | Exact positional noise identifiers; final density and preliminary surface are pinned to official-jar float bits |
| `NoiseChunk`, `InterpolatedFunction`, `FindTopSurfaceFunction` | `plank-worldgen::density::NoiseChunk` and private interpolated/top-surface nodes | Interpolation stays at the graph node so later non-linear operations remain outside it; corner values are cached |
| `Aquifer`, `Aquifer.Config`, `Aquifer.NoiseBasedAquifer` | private aquifer compiler/runtime in `plank-worldgen::density` | Keyed centers, preliminary-surface cache, pressure barriers and water/lava/air selection |
| `NoiseBasedChunkGenerator.fillFromNoise` / `doFill` | `plank-worldgen::density::NoiseGenerator` | Persistent pre-surface stone/water/lava/air chunks; compact hashes cover two seeds across plains, ocean, mountains and deep-dark regions |
| `Climate.Parameter`, `TargetPoint`, `ParameterPoint`, `ParameterList` and `RTree` | `plank-worldgen::climate` | Exact `f32` quantization, seven-axis interval fitness, stable 19-way tree construction and thread-local previous-leaf cache |
| `MultiNoiseBiomeSourceParameterList`, its built-in presets, and `OverworldBiomeBuilder` | `plank-worldgen::biome::{MultiNoiseBiomeSource, OverworldBuilder}` | The extracted registry selects `overworld` or `nether`; ordered bootstrap tuples remain typed code and resolve synchronized biome ids |
| `Climate.Sampler` and `MultiNoiseBiomeSource#getNoiseBiome` | `plank-worldgen::density::NoiseRouter::climate_target` and `plank-worldgen::biome::MultiNoiseBiomeSource::{biome_at,fill_chunk}` | Samples at `quart * 4` and fills every 4×4×4 biome cell across all chunk sections |
| `MaterialRule`, `MaterialCondition`, `MaterialSystem` and `OreVeinRule` | `plank-worldgen::material::{MaterialCompiler, SurfaceGenerator}` | Complete overworld material tree, bedrock/deepslate, ore veins, badlands bands and frozen-ocean extensions; exact post-surface chunk hashes |
| `WorldCarver`, `CaveWorldCarver`, `CanyonWorldCarver`, `CarvingMask` and `NoiseBasedChunkGenerator.applyCarvingMask` | `plank-worldgen::carver::CarverSet` | Configured 17×17 source traversal, legacy large-feature seeding, cave/canyon masks, aquifer application and exposed-surface reevaluation |
| `ConfiguredFeature`, `PlacedFeature`, the placement modifiers, `BlockPredicate`s, `BlockStateProvider`s (and the `worldgen/block_state_provider` registry), int/float/height providers | `plank-worldgen::feature::{FeatureCompiler, placement, predicate, provider}` | Compiled once from the extracted graphs; no JSON at placement time |
| `WorldGenRegion`, `ProtoChunk` writes during decoration, `ChunkGenerator.applyBiomeDecoration` (global step order, per-feature seeding) | `plank-worldgen::feature::{level::FeatureLevel, decorate}`, `plank-worldgen::pipeline::OverworldGenerator` | 3×3 write zone, heightmaps, block entities, post-processing marks, ticks; chunks carry no light while decorated |
| `OreFeature`, `ScatteredOreFeature`, `DiskFeature`, the selector/sequence features | `plank-worldgen::feature::{underground, composite}` | The ore test set grows like `BitSet` |
| `LakeFeature`, `SpringFeature`, `UnderwaterMagmaFeature`, `SpeleothemFeature` (pointed dripstone, sulfur spikes), `LargeDripstoneFeature`, `GeodeFeature`, `MonsterRoomFeature` | `plank-worldgen::feature::cave` | |
| `SnowAndFreezeFeature`, `SpikeFeature`, `IcebergFeature`, `BlueIceFeature`, `BlockBlobFeature`, `FossilFeature`, `TemplateFeature`, `StructureTemplate.placeInWorld` (rotation, block rot / rule / protected-blocks processors) | `plank-worldgen::feature::surface` (`template`) | Templates and processor lists extracted to `data/26.3/worldgen/{structure_template,processor_list}.json` (`cargo xtask extract-templates`) |
| `TreeFeature`, `FallenTreeFeature`, trunk/foliage/root placers, feature sizes, tree decorators | `plank-worldgen::feature::tree` | Leaf distances and edge shape updates as vanilla |
| `SimpleBlockFeature`, `BlockColumnFeature`, `BambooFeature`, `VegetationPatchFeature` (+ waterlogged), `MultifaceGrowthFeature`, `VinesFeature`, `RootSystemFeature`, huge mushrooms, `SculkPatchFeature` | `plank-worldgen::feature::vegetation` | |
| `java.util.HashSet<BlockPos>` iteration order (bins, resizes, tree bins) | `plank-worldgen::feature::hashset::JavaHashSet` | Vanilla output depends on it in trees and patches |
| `CropBlock`, `BeetrootBlock`, `TorchflowerCropBlock`, `PitcherCropBlock`, `StemBlock`, `AttachedStemBlock`, `NetherWartBlock`, `CocoaBlock`, `SweetBerryBushBlock`, `FarmBlock` (+ Paper's growth modifiers and farmland checks) | `plank-game::growth::{crops, berries, farmland}` | Paper's growth rolls with every modifier at 100 |
| `SugarCaneBlock`, `CactusBlock`, `BambooStalkBlock`, `BambooSaplingBlock` (+ Paper's `max-growth-height`) | `plank-game::growth::{stalks, bamboo}` | Paper's write order for bamboo |
| `GrowingPlantHeadBlock` and its kinds (kelp, twisting, weeping and cave vines), `CaveVines`, `VineBlock`, `ChorusFlowerBlock`, `MushroomBlock` | `plank-game::growth::{growing, vines, chorus, mushroom}` | Mushrooms never grow huge (M12) |
| `SaplingBlock`, `MangrovePropaguleBlock`, `TreeGrower` (the failure path) | `plank-game::growth::sapling` | Stage only until world-generation features exist (M12) |
| `TurtleEggBlock`, `SnifferEggBlock`, `FrogspawnBlock`, `DriedGhastBlock`, `EyeblossomBlock` (and its potted form) | `plank-game::growth::{eggs, eyeblossom}` | Hatching keeps the block (no mobs before M11) |
| `SpreadingSnowyDirtBlock`, `NyliumBlock` (+ Paper's dirt and snow spreading changes), `LeavesBlock` decay, `IceBlock`, `SnowLayerBlock` melting, `FrostedIceBlock` | `plank-game::growth::{spread, leaves, ice}` | Unloaded targets skipped, as in Paper |
| `BaseFireBlock`, `FireBlock`, `SoulFireBlock` (+ Paper's `fire-tick-delay`) | `plank-game::fire::{tick, place}` | Burn and ignite odds from the data probe; burning TNT is primed (M10) |
| `PortalShape`, `NetherPortalBlock` (frame and survival), `FlintAndSteelItem`, `FireChargeItem`, `LavaFluid.randomTick` | `plank-game::fire::{portal, starter}`, `plank-game::fluids::lava` | Flint and steel and fire charges prime TNT (M10); no portal travel |
| `BaseRailBlock`, `RailState`, `RailBlock`, `PoweredRailBlock` (+ Paper's rail fix) | `plank-game::rail::{mod, state, powered}` | Detector rails stay deferred (vehicles, M11 or later) |
| `DaylightDetectorBlock`, `DaylightDetectorBlockEntity` | `plank-game::redstone::daylight` | Vanilla's table cosine |
| `AbstractFurnaceBlockEntity` (furnace, smoker, blast furnace; + Paper's cook speed multiplier), `CampfireBlockEntity` (+ Paper's stop-cooking flags) | `plank-game::block_entity::{furnace, campfire}` | Furnaces pay `RecipesUsed` as orbs (M10) |
| `BrewingStandBlockEntity`, `PotionBrewing` | `plank-game::block_entity::brewing`, `plank-game::recipe::brewing` | Recipes keep their potion predicates |
| `HopperBlockEntity` (ticker; + Paper's `cooldown-when-full`, push and pull changes) | `plank-game::block_entity::hopper` | Item entities pulled actively and passively (M10); no container entities |
| `JukeboxBlockEntity`, `JukeboxSongPlayer`, `LecternBlockEntity`, `LecternBlock`, `TheEndGatewayBlockEntity` (age and beam), `ShulkerBoxBlockEntity` (lid animation) | `plank-game::block_entity::{jukebox, lectern, gateway, shulker}` | Gateways do not teleport; lids push entities (M10) |
| `AbstractFurnaceMenu`, `FurnaceFuelSlot`, `FurnaceResultSlot`, `BrewingStandMenu`, `LecternMenu` | `plank-game::menu::{furnace, brewing, lectern}`, `plank-app::game::containers` | Data slots refreshed before each click and broadcast |
| `AbstractCookingRecipe` and the cooking recipe types | `plank-game::recipe::cooking` | Lookup per recipe type |
| `ComposterBlock`, `CauldronBlock` and `LayeredCauldronBlock` (precipitation and drips) | `plank-game::blocks::{composter, cauldron}` | |
| `CoralBlock` and the coral plants and fans, `BuddingAmethystBlock`, `WeatheringCopper`, `ChangeOverTimeBlock`, `SpeleothemBlock`, `PointedDripstoneBlock`, `SulfurSpikeBlock` | `plank-game::blocks::{coral, amethyst, weathering, dripstone}`, `plank-game::blocks::families::{coral, dripstone}` | Weathering stages from the data probe; stalactites fall since M10 (`blocks::falling`) |
| `ShelfBlock`, `SideChainPartBlock`, `ShelfBlockEntity` | `plank-game::blocks::shelf` | |
| Placement and survival of bamboo, growing plants, pitcher crops, attached stems, propagules, small dripleaf, hanging moss, mossy carpet, shelf mushrooms | `plank-game::blocks::families::{growth_plants, plants, water_plants}` | |
| `BoneMealItem`, the `BonemealableBlock` implementations (+ Paper's tree capture), the dispenser's bone meal | `plank-game::interaction::bone_meal` | Feature-backed targets refused until M12 |
| `ClientboundLevelParticlesPacket` (the trail option), `ServerLevel.sendParticles` | `plank-protocol::packets::play::particles`, `plank-app::game::broadcast` | Only the eyeblossom's trail particle |
| `BlockBehaviour.isSolid` (legacy), `isRedstoneConductor`, `isSignalSource`, `hasAnalogOutputSignal`, `LiquidBlock`, dimension `fast_lava` / `water_evaporates` attributes, `FireBlock` ignite and burn odds, `ignitedByLava`, `WeatheringCopper` next stages | `plank-data::{physics, dimension}` | Printed by the data probe ([ADR 0013](adr/0013-data-probe.md)), not ported |
| `world.entity.Entity` (common state and saved keys), `EntityType`, `SynchedEntityData` | `plank-game::entity::{mod, nbt, types, data}` | Vanilla's key order; unknown keys of loaded entities kept; sizes, tracking classes and synched layouts from the data probe ([ADR 0020](adr/0020-entities-living-and-damage.md)) |
| Moonrise `EntityLookup`, `ChunkEntitySlices`, vanilla `EntityTickList`, entity visibility | `plank-game::entity::{store, index}` | Insertion-ordered sections, Moonrise's query order; an ordered tick list; chunk levels pushed by the application |
| Paper `ActivationRange` | `plank-game::entity::activation` | Per-axis boxes, immunities, the item's 4-tick rule, never-throttled types, the piston keep-alive |
| `Entity.move`, `collide`, Moonrise's collision search, `checkSupportingBlock`, `getOnPos`, `checkFallDamage` | `plank-game::entity::physics::{movement, collide, shapes, support}` | Collision contexts (powder snow, scaffolding, moving pistons); the world border; no entity colliders yet |
| `Entity.checkInsideBlocks`, `InsideBlockEffectApplier`, `updateFluidHeightAndDoFluidPushing`, `FlowingFluid.getFlow` | `plank-game::entity::physics::{inside, fluid}`, `plank-game::fluids::flow` | |
| Block `entityInside`, `stepOn`, `fallOn` (fire, soul fire, lava and water cauldrons, powder snow, cobweb, cactus, sweet berry bush, wither rose, campfire, magma, honey, bubble columns, slime, hay, beds, dripstone) | `plank-game::blocks::contact` | |
| `ExperienceOrb`, `Player.giveExperiencePoints` and the level ladder, block and furnace experience | `plank-game::entity::orb`, `plank-game::living::experience`, `plank-app::game::{entities::orb, player::experience}` | Paper's award ladder and merge groups |
| `FallingBlockEntity`, `FallingBlock`, `AnvilBlock`, the stalactite fall of `PointedDripstoneBlock`, `DragonEggBlock` | `plank-game::entity::falling_block`, `plank-game::blocks::falling`, `plank-app::game::entities::falling` | 26.3's string block state; Paper's game-master filter on landing |
| `PrimedTnt`, `TntBlock` (+ Spigot's `max-tnt-per-tick`, Paper's explode-then-discard) | `plank-game::entity::tnt`, `plank-game::blocks::tnt` | |
| `ServerExplosion`, `ExplosionDamageCalculator`, `ClientboundExplodePacket` (+ Paper's block list order and undestroyable filter) | `plank-game::world::explosion`, `plank-app::game::entities::explosion` | Ray positions in Java `HashSet` order |
| `ItemFrame`, `Painting`, `ArmorStand`, `AbstractMinecart`, `AbstractBoat`, `EndCrystal`, `LeashFenceKnotEntity` (saved form and pairing only) | `plank-game::entity::static_entity`, `plank-app::game::entities::static_view` | Never ticked; saved byte for byte |
| `Block.pushEntitiesUp` | `plank-game::entity::push_up` | Players' moves raised as requests |
| `PistonMovingBlockEntity.moveCollidedEntities`, `moveStuckEntities` | `plank-game::piston::entities` | Players' moves raised as requests |
| `BasePressurePlateBlock`, `PressurePlateBlock`, `WeightedPressurePlateBlock`, `TripWireBlock` and `TripWireHookBlock` (entity input), `RedStoneOreBlock.stepOn` | `plank-game::redstone::{plate, tripwire, ore}` | |
| `BigDripleafBlock`, `BigDripleafStemBlock` | `plank-game::blocks::dripleaf` | Tilt schedule |
| `ai.attributes` (`Attribute`, `AttributeMap`, `AttributeInstance`, `AttributeModifier`, `DefaultAttributes`), `LivingEntity.detectEquipmentUpdates` (+ Paper's detection at packet time) | `plank-game::attribute::{definitions, map, equipment, player}`, `plank-app::game::{tracking::attributes, inventory::equipment}` | Sync in registry order |
| `item.enchantment` (`Enchantment`, `EnchantmentHelper`, `LevelBasedValue`, the value and entity effect types) | `plank-game::enchant::{registry, value, effects, condition, location}` | Requirements through the loot-condition engine; projectile, crossbow, trident and mace effects apply since M10b |
| `LivingEntity` health and `hurtServer` / `actuallyHurt`, `CombatRules`, `knockback`, `CombatTracker`, `DamageSource` and the damage type tags (+ Paper's hurt form) | `plank-game::living::{state, damage, knockback, combat_tracker, death_message}` | Player hurts from domain rules arrive as outbox requests |
| `LivingEntity.baseTick` and `aiStep`, `Player.tick`, `ServerPlayer.doTick` | `plank-game::living::tick`, `plank-app::game::player::living` | Step 6b″; Paper's `set_health` sentinels and `max_health` snapshot |
| `MobEffectInstance`, `MobEffect` and its subclasses, `LivingEntity.tickEffects` (+ Paper's deferred changes and hidden-chain collapse) | `plank-game::living::effects::{instance, behaviour}` | Insertion order |
| `FoodData` (+ Paper's `set_health` on decrements) | `plank-game::living::food` | |
| `LivingEntity.startUsingItem` and `updatingUsingItem`, `ItemCooldowns`, `Consumable`, `ConsumeEffect` types | `plank-game::{inventory::{use_state, cooldowns}, interaction::consume}`, `plank-app::game::{player::using, interaction::use_item}` | |
| `CakeBlock`, `CandleCakeBlock` | `plank-game::blocks::cake` | |
| `ServerPlayer.die`, `PlayerList.respawn`, `ServerPlayer.findRespawnPositionAndUseSpawnBlock`, `BedBlock` (spawn), `RespawnAnchorBlock` | `plank-game::{living::respawn, blocks::{bed_spawn, respawn_anchor}}`, `plank-app::game::player::{death, respawn}` | Paper's death order; no sleeping |
| `LivingEntity.checkFallDamage`, `Player.causeFallDamage` | `plank-app::game::player::fall` | Falls counted from move packets |
| `Player.attack`, `getAttackStrengthScale`, `sweepAttack` | `plank-game::combat::{attack, strength, sweep}`, `plank-app::game::combat::apply` | Paper's sound fan-out |
| `ServerGamePacketListenerImpl.handleInteract` (+ Paper's checks), `handleClientCommand` | `plank-app::game::combat::handlers`, `plank-app::game::player::respawn` | |
| `AbstractArrow`, `Arrow`, `SpectralArrow`, `ThrownTrident` (+ Paper's life rules), `Projectile` and `ProjectileUtil` (flight, hit, deflection, shooting) | `plank-game::entity::projectile::{arrow, trident, motion, hit, deflect, shoot, nbt}` | Four movement families with float drags widened to double; trajectories replayed from Paper captures |
| `ThrowableProjectile`, `Snowball`, `ThrownEgg`, `ThrownExperienceBottle`, `ThrownEnderpearl`, `AbstractThrownPotion`, `ThrownSplashPotion`, `ThrownLingeringPotion`, `AreaEffectCloud` | `plank-game::entity::projectile::{throwable, pearl, potion}`, `plank-game::entity::cloud` | No endermite or chick rolls' results (no mobs) |
| `AbstractHurtingProjectile`, `SmallFireball`, `LargeFireball`, `WindCharge`, `AbstractWindCharge`, `FireworkRocketEntity` | `plank-game::entity::projectile::{hurting, wind_charge, firework}` | Small fireballs not redirectable |
| `BowItem`, `CrossbowItem`, `TridentItem`, `ProjectileWeaponItem`, the throwable items, `FireworkRocketItem`, `ItemStack.use` dispatch (`UseAnim`) | `plank-game::interaction::{item_use, shoot}`, `plank-app::game::{player::using, interaction::use_item}` | `UseKind` |
| `BlockBehaviour.onProjectileHit` and the block overrides (`TargetBlock`, `ButtonBlock`, `CampfireBlock`, `ChorusFlowerBlock`, `DecoratedPotBlock`, `PointedDripstoneBlock`, `BellBlock`, `BigDripleafBlock`, `TntBlock`, `AmethystBlock`), `DispenserBlock` projectile behaviours | `plank-game::blocks::projectile_hit` and the redstone and dispenser modules | Spawn protection and default game mode are parameters |
| `LivingEntity.isBlocking` / `hurtServer` blocking split, `BlocksAttacks` (+ Paper's shield patch) | `plank-game::combat::shield`, `plank-game::living::damage` | Side-effect-free check then item effects |
| `MaceItem`, `Item` kinetic weapon and `PiercingWeapon` (spears), Lunge | `plank-game::combat::{mace, spear}`, `plank-app::game::combat::stab` | Wind Burst fires at the attacker's next tick |
| `LivingEntity.updateFallFlying` and `Elytra` use, `Player.tryToStartFallFlying`, `ServerPlayer` glide travel | `plank-app::game::player::gliding` | Rocket boost and the gliding box not modelled |
| `ServerExplosion` damage and trigger interactions, `WindCharge` and `Breeze` explosion visuals, `Level.explode` impulse context (`LivingEntity.setIgnoreFallDamageFromCurrentImpulse`) | `plank-game::world::explosion`, `plank-game::blocks::wind_trigger`, `plank-game::living::impulse` | `BlockInteraction::TriggerBlock`, `ExplosionVisuals` |
| `ServerPlayer.hurtServer` called from an entity's tick (the player port), `ServerPlayer.teleportTo` for pearls, the player's pearl list | `plank-game::entity::players`, `plank-app::game::{entities::player_port, player::pearls}` | Drains the entity outbox before each hurt ([ADR 0021](adr/0021-projectiles-and-the-player-port.md)) |
| `Player.awardStat`, `CriteriaTriggers` call sites | `plank-game::award` | No-op `AwardSink` |
| The M10 packets (`set_health`, `damage_event`, `hurt_animation`, `entity_event`, the combat packets, `respawn`, effect updates, `set_experience`, `explode`, `add_transient_block`, `teleport_entity`, `cooldown`, `attack`, `interact`, `client_command`, ...) | `plank-protocol::packets::play::{living, combat, explosion, entity}` | Entity data serializers 16 and 17 (particles) |
| `java.util.Random` | `plank-game::util::java_random` | The level's shared entity random |
| Attributes, entity types and synched-data layouts, mob effects, potions, block friction, speed and jump factors, fall reduction and bounce, suffocation, block experience | `plank-data::{attributes, entities, effects, physics}` | Printed by the data probe ([ADR 0013](adr/0013-data-probe.md)), not ported |
