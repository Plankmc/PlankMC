# Architecture

Plank is a Cargo workspace organised as a **hexagonal** (ports and adapters) architecture.
The goal is that game rules can be ported from vanilla/Paper and later run in parallel
(Folia-style regions) without rewriting them, and that infrastructure (network, storage,
authentication, plugins) can change without touching game rules.

```
                ┌──────────────────────── plank-server (composition root) ───────────────────────┐
                │                                                                                 │
   TCP ───▶ plank-net ──┐                                                     ┌── plank-worldgen  │
 (adapter, tokio)       │  driving ports                         driven ports │   (adapter)        │
                        ▼                                                     ├── plank-anvil      │
                 ┌─────────────┐      ┌──────────────────────────────┐  ┌─────┴───────┐ (adapter,  │
                 │ plank-ports │◀────▶│ plank-app (use cases, tick   │─▶│ plank-ports │  disk, IO  │
                 └─────────────┘      │ loop, view sync; no tokio)   │  └─────────────┘  threads)  │
                        ▲             └──────────────┬───────────────┘                             │
                        └── IoCompletionSink ◀───────┼─────────── completions from plank-anvil     │
                                                     │ uses                                        │
                              ┌──────────────────────┼────────────────────────┐                    │
                              ▼                      ▼                        ▼                    │
                        plank-game             plank-protocol           plank-data / -types / -nbt │
                        plank-items            (contract)               (foundation)               │
                        plank-world                                                                │
                        (domain)                                                                   │
                └─────────────────────────────────────────────────────────────────────────────────┘
```

## Layers and crates

| Layer | Crate | Responsibility |
|---|---|---|
| Foundation | `plank-types` | Identifiers, coordinates, vectors, game modes, profiles, text components |
| | `plank-nbt` | NBT model and codecs (network and file forms, modified UTF-8, allocation limits), SNBT |
| | `plank-data` | Generated vanilla tables: version, blocks/states, registries, synced registries, tags, dimension types, game rules; from the data probe ([ADR 0013](adr/0013-data-probe.md)) block physics, shapes, light properties, item facts, sound types, and since M10 attributes, entity types and synched-data layouts, mob effects and potions |
| | `plank-macros` | `#[derive(Encode, Decode, Packet)]` |
| | `plank-brigadier` | Port of Mojang's Brigadier: command graph, parsing, suggestions ([ADR 0012](adr/0012-commands.md)) |
| Contract | `plank-protocol` | Wire types, packets per state, generated packet ids, framing + compression, connection crypto (sans-IO); item stacks travel as pre-encoded bytes ([ADR 0014](adr/0014-items-and-game-domain.md)) |
| Domain | `plank-world` | Bit storage, paletted containers, sections, chunks (copy-on-write sections), heightmaps, light storage and the light engine (a port of Starlight, [ADR 0016](adr/0016-light-engine.md)), block entities, vanilla's per-chunk scheduled tick containers and per-section random-tick lists ([ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md)), carried data |
| | `plank-items` | Item stacks, data components with their NBT, JSON, network and hash codecs, inventory slots, creative validation ([ADR 0014](adr/0014-items-and-game-domain.md)) |
| | `plank-game` | The block mutation seam and update queue, block behaviour, digging and placement rules, block loot, menus and player inventories, container blocks, recipes, item entities ([ADR 0015](adr/0015-block-interaction.md)); the level tick (scheduled ticks, block events, random ticks, block-entity tickers), fluids and buckets, redstone, pistons and the live block-entity store ([ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md), [ADR 0018](adr/0018-fluids-redstone-and-live-block-entities.md)); growth, fire and ticking block entities ([ADR 0019](adr/0019-growth-fire-and-ticking-block-entities.md)); the entity store and index, entity physics, explosions, attributes, enchantment effects, living state, damage, effects, food, experience and melee combat ([ADR 0020](adr/0020-entities-living-and-damage.md)) |
| Ports | `plank-ports` | Traits and DTOs between the application and adapters |
| Application | `plank-app` | Server state, configuration plan, game loop, players, chunk lifecycle (load, generate, light, unload, autosave), level state, player data rules, chunk encoding, pregeneration, commands; the game-loop side of block interaction, inventories, containers, recipes, light and item entities; chunk ticking levels, the level-tick phases and debug subscriptions; the entity phase, trackers and entity saving, the player's living tick, death and respawn, combat handlers and movement physics |
| Adapters | `plank-net` | TCP, framing, handshake/status/login/configuration, play reader/writer tasks, RCON |
| | `plank-config` | `server.properties` (vanilla-compatible) and `plank.toml` (Plank-only settings) |
| | `plank-auth` | Mojang session service, services keys, proxy forwarding, user cache ([ADR 0011](adr/0011-auth-crypto-and-proxies.md)) |
| | `plank-userfiles` | Operator, whitelist and ban lists |
| | `plank-mojang` | The official server jar at runtime: download, SHA-1 verification and cache, and the English translations and structure templates read from it (not redistributed) |
| | `plank-worldgen` | Chunk generators: superflat (with structures, features and lakes), the noise generator for the overworld, the nether and the end and every level type, and an empty stand-in for settings it does not know |
| | `plank-anvil` | Anvil worlds: region files, chunk NBT codec, entity chunks, POI invalidation, `level.dat` and SavedData, player files, `session.lock`, the IO worker threads ([ADR 0008](adr/0008-storage-and-io-threads.md), [ADR 0009](adr/0009-persistence-safety.md), [ADR 0010](adr/0010-entities-and-poi.md)) |
| Root | `plank-server` | Wiring, logging, runtime, game thread; the `plank` binary |
| Tooling | `plank-testkit`, `plank-worldlab`, `xtask` | Test client, Paper harness, differential tests; the world comparison lab; data extraction (generator and data probe), codegen, fixtures and the architecture lint |

## Dependency rules

Enforced by `cargo xtask check-arch` (and by cargo-deny for tokio):

- Foundation crates depend on nothing internal.
- `plank-protocol` depends on foundation crates only.
- Domain crates depend on foundation crates and on other domain crates (`plank-game` uses
  `plank-world` and `plank-items`), use `#![forbid(unsafe_code)]`, and have no tokio,
  filesystem, network or wall clock.
- `plank-ports` depends on foundation, contract and domain crates.
- `plank-app` depends on foundation, contract, domain and ports, and **never** on tokio.
- Adapters depend on ports (plus contract/domain/foundation as needed), **never** on
  `plank-app` and never on each other.
- `plank-server` wires everything together; tooling may depend on anything.

## Ports

| Port | Direction | Implemented by | Used by |
|---|---|---|---|
| `StatusProvider` | driving | `plank-app::Frontend` | `plank-net` (server list ping) |
| `LoginGate` | driving | `plank-app::Frontend` | `plank-net` (login decisions) |
| `ConfigurationSource` | driving | `plank-app::Frontend` | `plank-net` (configuration packets) |
| `GameGateway` | driving | `plank-app::Frontend` | `plank-net` (join / packets / leave) |
| `ClientSink` | driven | `plank-net` (bounded queue) | `plank-app` (outbound packets) |
| `ChunkGenerator` | driven | `plank-worldgen` | `plank-app` (world, pregeneration); `persistent()` says whether its chunks may be saved |
| `WorldStorage` | driven | `plank-anvil::AnvilStorage` (`NullStorage`, `MemoryStorage` for tests) | `plank-app` (chunks, entity chunks, POI invalidation, players, level), pregeneration |
| `PluginHost` | driven | a plugin host adapter (WASM later; implements `plank_game::hooks::GameHooks` too) | `plank-app` (plugin channel routing; the game rules call the hooks, [ADR 0022](adr/0022-plugin-hooks-and-events.md)) |
| `IoCompletionSink` | driving | `plank-app` (`GameInbox::io_sink`) | `plank-anvil` workers (load results, save failures, flushes) |

## Concurrency model

- **Network**: a tokio multi-thread runtime in `plank-net`. Each connection runs handshake,
  status, login and configuration in one task. In play it is split into a reader task
  (decode → `GameGateway::packet`) and a writer task (drain the player's queue, frame,
  compress, write on `Flush`).
- **Game**: one dedicated OS thread (`"Server thread"`) runs `GameLoop` at 20 TPS. Inbound
  messages arrive through one `flume` channel and are handled between ticks, in order, like
  vanilla's main-thread task queue. Outbound packets are encoded on the game thread and pushed
  to each player's bounded queue; a full queue disconnects the player instead of blocking.
- **Storage**: `plank-anvil` runs its own std threads (below); completions enter the same
  inbox as `Inbound::Io`.
- **No global mutable state**. `static` data is read-only (generated tables). The only state
  shared across threads is `SharedState` (online player list for status pings and the
  `stopping` flag), behind a mutex and an atomic. The single exception is the session-lock
  registry in `plank-anvil` (a process-wide set of locked world folders that emulates the JDK's
  file-lock table; see [ADR 0009](adr/0009-persistence-safety.md)).

This is the `SingleThreadDriver` of [ADR 0004](adr/0004-tick-drivers-and-regions.md). The
design keeps the door open for a `RegionizedDriver` (Folia semantics): game state is owned by
the loop, never referenced from adapters, and players/chunks are addressed by ids.

## Levels

Since M12 `ServerState` holds several levels (`plank-app::game::levels`): one `World` per stem the
world stores, in vanilla's order (overworld, nether, end), ticked one after the other on the game
thread. The game works on one level at a time: that level's `World`, block changes and entity
bookkeeping are the state's `world`, `block_changes` and `entities`, and the other loaded levels wait
in `Levels` until `ServerState::enter_level` swaps them in. The level data (time, weather, game
rules, difficulty, spawn) is shared, as vanilla's `DerivedLevelData`. Players stay in one map with
their level, and a change of level is the respawn-and-teleport sequence of vanilla's
`teleport(TeleportTransition)`. Portal journeys (`game/portal`) never block the tick: the source half
is taken at once and the destination chunks arrive through tickets. A world with only the overworld
never swaps anything. Storage keeps one set of region files and saved data per level, in Paper's
layout.

Plugin hooks (ADR 0022, [catalogue](plugin-hooks.md)) are a trait in the domain
(`plank_game::hooks::GameHooks`) that the rules call at the points where Paper fires an event; the
adapter side is the `PluginHost` port in `plank-ports` (plugin channels), installed by the
composition root. Without a host nothing is ever cancelled.

## Game rules: blocks, items, light and ticks

Since M7 and M8 the game rules live in three domain crates, below the application and beside
`plank-protocol` in the hexagon:

- **`plank-items`** ([ADR 0014](adr/0014-items-and-game-domain.md)): stacks and the 122 data
  component types, each with one schema that drives the NBT, JSON, network and hash codecs.
- **`plank-game`** ([ADR 0015](adr/0015-block-interaction.md)): `set_block` and the update
  queue, block behaviour families, digging and placement, block loot, menus and inventories,
  container blocks, recipes and item entities. It depends on `plank-items` and `plank-world`.
- **`plank-world`**: chunks and the light engine, a port of Paper's Starlight
  ([ADR 0016](adr/0016-light-engine.md)).

Since M9 `plank-game` also runs the level tick ([ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md)):
the scheduled block and fluid ticks with vanilla's runner (`world::ticks`), block events
(`world::block_events`), block-entity tickers (`world::be_tickers`) and Paper's per-section
random ticks (`world::random_ticks`), each a phase function of `world::level` over any
`BlockWorld`; and the blocks those phases drive ([ADR 0018](adr/0018-fluids-redstone-and-live-block-entities.md)):
the fluid engine and liquid blocks (`fluids`), buckets and the ray clip (`interaction::{bucket,
clip}`), redstone (`redstone`), pistons (`piston`), and the live block-entity store
(`block_entity`). `blocks::reactor` routes every block that reacts to ticks, power or fluids
to its module, beside the placement families. `MemoryWorld::step(n)` runs the four phases in
order, so every rule is tested tick by tick in process.

M9b fills those phases with the blocks that grow, decay and burn and the block entities that tick
([ADR 0019](adr/0019-growth-fire-and-ticking-block-entities.md)): the environment the rules read
(`environment`: attributes along the day timelines, biome climate and temperature noise, the
fuzzy biome zoom) and the light and weather reads (`world::{light, weather}`); plants, spread,
decay, ice, snow and precipitation (`growth`); fire, lava ignition, fire starters and nether
portals (`fire`); rails (`rail`) and the daylight detector (`redstone::daylight`); the
ticking block entities (`block_entity::{furnace, brewing, campfire, hopper, jukebox, lectern,
gateway, shulker}`) with their menus (`menu::{furnace, brewing, lectern}`) and recipes
(`recipe::{cooking, brewing}`); the faces hoppers and droppers use (`container::{faces,
insert}`); the change-over-time blocks and the composter (`blocks::{coral, amethyst,
weathering, dripstone, cauldron, composter, shelf}`); bone meal (`interaction::bone_meal`);
and the data pack's context providers (`providers`), which give fuel times, compost chances
and brewing fuel.

M10 brings entities and the living player into the domain
([ADR 0020](adr/0020-entities-living-and-damage.md)): the entity store, its spatial index,
codecs, types and synched data, Paper's activation range (`entity::{store, index, nbt, types,
data, activation}`); `Entity.move` with Moonrise's collisions, the block contact pass and fluid
pushing (`entity::physics`, `fluids::flow`, `blocks::contact`); the simulated kinds (`entity::
{item, orb, falling_block, tnt}`), static entities shown as stored (`entity::static_entity`) and
blocks that push entities up (`entity::push_up`); explosions (`world::explosion`); the attribute
system (`attribute`) and the data-driven enchantment-effect evaluator (`enchant`); living state,
the damage pipeline, knockback, the combat tracker and death messages, the living tick, all
status effects, food, experience and respawn rules (`living`); item use and cooldowns
(`inventory::{use_state, cooldowns}`, `interaction::consume`); melee combat (`combat`); entity
redstone and pistons moving entities (`redstone::{plate, tripwire, ore}`, `piston::entities`,
`blocks::dripleaf`); and the blocks that react to entities (`blocks::{falling, tnt, cake,
respawn_anchor, bed_spawn}`). Statistics and advancements are a no-op `AwardSink` port
(`award`) called at vanilla's call sites.

`plank-app` adapts them to the server: it owns the players, the chunk manager, entity ids and
packet encoding, and calls the rules from its packet handlers and its tick. For the level tick
it computes which chunks tick (`game/chunks/ticking.rs`), calls the phases at their steps
(`game/level_tick.rs`), drains each phase's outbox, and serves the `minecraft:neighbor_updates`
debug channel (`game/debug.rs`).

**One mutation seam.** Game rules read and change blocks only through
`plank_game::world::BlockWorld`. The application implements its storage half over the loaded
chunks (`game/block_world.rs`); the rules half (`set_block`, `destroy_block`, ...) is written
once in `plank-game`. Rules never send packets: their effects go to outboxes in the order
vanilla would send or perform them (`WorldEvents` for block changes: sounds, level events,
block events, crack stages, drops, item spawns, scheduled ticks, light work, POI sections, and
since M10 the entity outbox `EntityEvents`: spawns, removals, synched data, motion and position
syncs, pickups, entity events, entity sounds, transient blocks, explosions, teleports and the
player requests; `LivingEvents` for a living entity; `MenuOutput` for menus), and the
application drains and encodes them. A region (M13) will lend
its own chunks through the same seam.

**Stacks cross the protocol pre-encoded.** `plank-protocol` depends on foundation crates only,
so it cannot know the component types: clientbound stacks are `EncodedStack` bytes produced by
`plank-items`, `set_creative_mode_slot` is split into a `DelimitedStack` (each component value
is length-prefixed in that packet) that `plank-items` decodes and validates, and
`container_click` carries `HashedStack`s compared with `plank-items` hashes.

**Light.** The chunk manager lights each chunk once it is ready (at most `[light]
chunks-per-tick` per tick) and sends a chunk once it and its 8 neighbours are lit. Block
changes record light work in the outbox; one light pass per tick runs it, and the next
broadcast sends `light_update` to the players for whom the chunk is a border chunk.

### Tick order

`GameLoop` runs one tick as follows (the numbers are the step labels in `game/mod.rs`); M9 maps
vanilla's level tick onto it (design D7, [ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md))
and M10 adds the entity steps 6a″, the entity phase in 6b and 6b″
([ADR 0020](adr/0020-entities-living-and-damage.md)).
"Runs" means only while the tick rate manager runs normally: `/tick freeze` skips those steps,
and `/tick step` and sprints run whole ticks.

| Step | What | Gate |
|---|---|---|
| 1–4 | Tick rate; every 20 server ticks the game time to every player (frozen ticks too); game time + 1, clocks and weather; keep-alives and teleports; command throttles; disconnected players removed; expired joins | — |
| 4b | The rules' environment snapshot: weather levels, difficulty, sky darkening, sun angle, eyeblossom window, turtle hatch chance (M9b) | Always (frozen ticks too) |
| 5 | Chunks: unloads (their tick lists packed with the current game time), loads, generation, the lighting step, autosave | — |
| 5a | `handling_tick` set; scheduled block ticks, then scheduled fluid ticks | Runs |
| 5b | Ticking levels: the entity-ticking and block-ticking squares recomputed after joins, leaves, chunk changes and holder transitions; chunks registered with the tick runners when Ready, their saved ticks unpacked the first time they block tick, unregistered with their live block entities and tickers dropped at unload; tickers added for the block entities of new chunks | Always |
| 5c | Random ticks (growth, spread, decay, melting, fire from lava, copper, amethyst, dripstone since M9b) and precipitation (freezing, snow, cauldrons) over the entity-ticking chunks, in Paper's list order; then the entity outbox, so entities the block ticks spawned (falling blocks, primed TNT) pair before the broadcast sends the cells they left | Runs (the drain always) |
| 6a | Outbox drain 1, then the broadcast: the outbox's sounds, level events and crack stages from packets, 5a and 5c in push order; item spawns and block drops; per chunk holder its `light_update` (from the previous light pass), then `block_update` / `section_blocks_update` and `block_entity_data` | Always |
| 6a″ | The non-player entity trackers (M10): pairing, per-entity update slots counted from pairing, motion and position syncs, synched data, removals (vanilla's `ChunkMap.tick`) | Always (frozen ticks too, as Paper's trackers) |
| 6a′ | Block events (pistons, note blocks, bells, container lids; since M10 pistons push entities), then outbox drain 2: their sounds, then the `block_event` packets to players within 64 blocks; `handling_tick` cleared | Runs |
| 6b | Digging (wall-clock progress, delayed destroys); the entity phase (M10): every player's `commonTick` countdowns, then the store's lifecycle, activation and tick list, then drain 2b (spawns, removals, sounds, player requests in order); chunk batches; the player tracker; open menus' `broadcastChanges` and equipment; container validity; recipe unlocks; item entity removals | The store's tick runs only when the tick runs normally |
| 6b′ | Block-entity tickers (moving pistons, crafters; since M9b furnaces, smokers, blast furnaces, brewing stands, campfires, hoppers, daylight detectors, jukebox songs, end gateways and shulker lids), then outbox drain 3 and the entity outbox (hopper pulls); then Spigot's TNT-per-tick counter is reset | Runs (the reset always) |
| 6b″ | The player living ticks in connection order (M10): the living base tick, effects, item use, contact and fluid passes, the touch of items and orbs, attack strength, cooldowns, food, then `set_health` and `set_experience` when they changed | Always (players are never frozen) |
| — | Debug subscriptions advance, frozen or not | — |
| 6d | Light pass over this tick's light work (its packets go out at the next 6a) | — |
| 6c | Tab list latencies every 601 ticks | — |
| 7–8 | Rolling player saves; level autosave | — |
| 9a | One `block_changed_ack` per player, with the highest sequence seen | — |
| 9 | Flush | — |

The block changes a broadcast sends carry each block's state at broadcast time, as Paper's do,
so a write the same tick made later without sending (a cane's age) shows in that packet.
Packets are handled between ticks and flush their own outbox at once; block changes they make
are broadcast at the next 6a, like vanilla's chunk holder broadcast. Changes made in 6a′, 6b
and 6b′ are broadcast at the next tick's 6a, as in vanilla. Each drain sends only what its own
phase pushed.

### Live block-entity store

Since M9 the decoded state of block entities lives in the domain, in
`plank_game::block_entity::BlockEntityStore`, a field of `WorldContext` that lives as long as the
level ([ADR 0018](adr/0018-fluids-redstone-and-live-block-entities.md)). It is the one source of
truth for containers (chests of every kind, barrels, shulker boxes, dispensers, droppers),
ender chest openers, moving pistons and crafters, and since M9b
([ADR 0019](adr/0019-growth-fire-and-ticking-block-entities.md)) for furnaces, smokers and blast
furnaces, brewing stands, campfires, hoppers, jukeboxes and lecterns:

- **Layout.** Per chunk, per local position: the block entity kind, a generation and the live
  state, one `LiveState` variant per kind: `Container` (contents with their opener counter,
  shulker lid and change count), `EnderChest`, `MovingPiston`, `Crafter`, and since M9b
  `Furnace` and `Brewing` (contents plus timers), `Campfire` (four slots and their cooking
  times), `Hopper` (contents plus the transfer cooldown), `Jukebox` (the disc and the song's
  progress) and `Lectern` (the book and the page). Shelves keep their items in their NBT and
  write every change at once; end gateways and shulker boxes tick on their NBT and the live
  lid.
- **Life cycle.** An entry is decoded on first use from the block entity's NBT when its type is
  the one the block expects; nothing is decoded at load; a chunk's entries are dropped when it
  unloads (5b). The raw `BlockWorld` block-entity mutators drop the entry at their position, so
  `set_block`, `/setblock` NBT merges and placement components invalidate it; an invalidated
  entry stays readable by its generation until the menus that showed it are closed.
- **Write-through.** Every committed change re-encodes the keys the kind owns into the NBT at
  once (`Items` with M7's rules, the moving piston's and the crafter's keys, the timers and
  counters of the M9b kinds with the types Paper writes), so saves, drops, chunk packets and
  Paper always see current data without a flush. A commit then replays the comparator
  notification once per vanilla `setChanged` the change counted.
- **The dirty rule (M9b).** Vanilla marks a chunk unsaved only through `setChanged`, and a
  furnace's timers, a hopper's cooldown, a jukebox's song counter or an end gateway's age change
  on ticks that call none: Paper saves such a chunk again only when something else changes it
  (spike S2). Tickers run inside `block_entity::with_live_ticking`: a tick that counted a
  `setChanged` (in the slots, or through `BlockEntityStore::set_changed` for kinds without
  slots) commits as above; a tick that only changed the entry writes its keys through quietly,
  with `BlockWorld::block_entity_quiet_mut`, which neither drops the live entry nor marks the
  chunk unsaved. Brewing stands and working campfires call `setChanged` on every tick in
  vanilla, so they commit every tick. The furnace and the hopper replicate these steps where an
  update must read the live entry in the middle of the tick.
- **Kind-aware lending.** Whoever writes a furnace or brewing stand slot (a menu, a hopper, a
  dropper) borrows a kind-aware storage instead of raw contents, so the furnace's
  slot-0 rule (a different input resets the cooking timer and recomputes the total) and the
  brewing stand's slot rules apply to every writer.
- **Menus.** The application's `Containers` keeps only viewers (the target and the generations
  they opened); menus borrow the contents from the store and commit after each operation (a
  double chest's first half, then its second). A viewer whose generations no longer match is
  closed at the next 6b.
- **Readers.** Comparators (`container_fill`, and since M9b the live furnace, brewing stand,
  jukebox and lectern), hoppers, droppers and crafters (`container::insert` with the per-face
  slots of `container::faces`), dispensers, opener rechecks (scheduled block ticks) and the
  block-entity tickers all use the same entries.
- **Tickers.** `world::be_tickers` keeps one list in insertion order. `be_tickers::ticks(kind,
  state, environment)` decides whether a block entity ticks (daylight detectors only where the
  dimension has sky light, jukeboxes only while they hold a record), and a state change that keeps
  the block entity asks again, as vanilla's `updateBlockEntityTicker` does. Block entities of a
  loaded chunk join in the iteration order of Paper's chunk map, a fastutil open hash map filled
  in the saved list's order (spike S1b), rebuilt from the positions; placed ones append.

```
 menu click ──▶ Containers (viewers) ──lend──▶ BlockEntityStore ──commit──▶ block entity NBT
 comparator, dropper, crafter, dispenser, ticker ──▶     ▲                  (saves, packets, drops)
 raw block-entity write ──────────── invalidate ─────────┘
```

### Environment, light and weather reads

M9b's rules read the level through three services, all over the same `BlockWorld` seam:

- **Environment snapshot.** `WorldContext.environment` (`world::Environment`) holds the level's
  facts: the dimension's (sky light, the `infiniburn` tag, fast lava, water evaporation, sea
  level, the hashed seed of the biome zoom), refreshed with every view like the game rules, and
  the time and weather part (raining, thundering, the rain level and the thunder level times the
  rain level, the difficulty, the sky darkening, the sun angle, the eyeblossom window, the
  turtle hatch chance), computed once per tick at step 4b, after the clocks and the weather and
  before any phase, so every phase of a tick sees one value. The application evaluates the
  environment attributes in vanilla's layer order (the default, the dimension, the biome, the
  dimension's timelines at their clocks' ticks, then rain and thunder) with
  `plank_game::environment::attributes` (`game/environment.rs`); it refreshes on frozen ticks
  too, as vanilla recomputes the darkening then. `BlockWorld::players()` lists the players'
  feet and spectator flags for the fire gate.
- **Light reads.** `world::light` reads the light M8 stores per chunk the way Paper's engine
  answers it in every nibble state (sky light 15 above the top section and in chunks that are not
  loaded, 0 without sky light; block light 0 where nothing is stored): `brightness`,
  `raw_brightness` (sky minus darkening, or block light), `max_local_raw_brightness` and
  `effective_sky_brightness`. Light lags block changes by one light pass, so reads see the last
  pass (6d), and suites let one step pass after building.
- **Climate and weather.** `environment::climate` decodes each biome's temperature, downfall,
  precipitation and temperature modifier from the registry; temperature adds the frozen
  modifier and the height adjustment above sea level from simplex noise seeded as vanilla
  seeds it (`environment::noise`, reused by world generation later); the block's biome comes
  from the noise biome through vanilla's fuzzy zoom (`environment::biome_zoom`).
  `world::weather` answers where it rains or snows (raining, sky light 15, nothing
  motion-blocking above, the biome's precipitation), `should_freeze` and `should_snow`.

```
 clocks and weather (1–4) ──▶ 4b snapshot ────────────┐
 each view: rules, dimension facts, difficulty ───────┴──▶ Environment ──┐
 light pass (6d) ──▶ chunk light ──▶ world::light ───────────────────────┼──▶ 5a, 5c, 6b′ rules
 biome sections, hashed seed ──▶ climate, biome_zoom ──▶ world::weather ─┘
```

### Entity store and index

Since M10 the entities other than players live in the domain, in
`plank_game::entity::store::EntityStore`, a field of `WorldContext` beside the block-entity store
([ADR 0020](adr/0020-entities-living-and-damage.md)), so every phase that holds a `BlockWorld`
can query and change entities without a new seam:

- **Records.** `Entity { base: EntityBase, kind: EntityKind }`. `EntityBase` holds what every
  entity has (id, UUID, type, position and old position, motion, rotation, ground and collision
  flags, fall distance, fire, air and frozen ticks, invulnerability, gravity, silence, glowing,
  name, tags, tick count, removal reason, the sync flags, dirty synched values, the move state
  between `Entity.move` calls, the opaque passengers and unknown keys). `EntityKind` is `Item`,
  `ExperienceOrb`, `FallingBlock`, `PrimedTnt` or `Static` (frames, paintings, armor stands,
  vehicles, end crystals and leash knots, kept as their stored compound); `Projectile` (13 kinds: arrows, tridents, throwables, potions,
  fireballs, wind charges, fireworks) and `AreaEffectCloud` since M10b; `Mob` since M11a ([Mobs and AI](#mobs-and-ai)). Ids come from the application's allocator, shared with players, through a handle
  in the context. Per-type constants (size, eye height, tracking class, update interval, fire
  immunity, the synched-data layout per class) come from the data probe.
- **Spatial index.** `EntityIndex` keeps, per chunk and per section, insertion-ordered lists
  with order-preserving removal. A query walks candidate chunks by 32 × 32-chunk region (Z, then
  X), then chunk Z, then chunk X, sections from bottom to top and insertion order inside a
  section, then the exact box test: Moonrise's order, so every "first match" rule (merge
  partner, hopper pickup, orb merge, plate counting, explosion and sweep victims) sees entities in
  Paper's order. Players are meant to appear in the index as proxy entries
  (`IndexEntry::Player`) moved by their accepted moves; their state stays in the application and
  the rules read it as `PlayerFacts` (feet, box, eyes, game mode, alive, sneaking, flying,
  spectator, on ground).
- **Tick list and visibility.** The tick list is an ordered set: an entity is appended when it
  becomes ticking (spawned in, loaded with or moving into an entity-ticking chunk) and removed in
  place when it stops. Each entity's visibility (hidden, tracked, ticking) follows its chunk's
  level, which the chunk manager pushes to the store every tick. An entity that moves out of the
  entity-ticking area stops in the loaded ring with its motion kept, stays tracked and is saved
  in the chunk of its current position.
- **Activation range.** `entity::activation` ports Paper's: per player and activation type a box
  inflated by the type's range on the lateral axes (tested per axis), refreshed every tick; the
  200-tick first-tick immunity and the periodic wake-ups; an inactive item runs one full tick
  when `(tick_count + id) % 4 == 0` and only its timers otherwise; primed TNT and falling blocks
  are never throttled; pistons keep the entities they move active.
- **Persistence.** Each simulated kind is encoded with vanilla's keys in vanilla's order and
  keeps the unknown keys of a loaded entity (Paper's `Paper.*`, `Bukkit.*`, `Spigot.*`); static
  kinds and unknown types are written back byte for byte unless changed
  ([ADR 0010](adr/0010-entities-and-poi.md)'s slot life cycle, with "simulated" widened).
- **The phase.** `entity::tick_entities` is the domain part of step 6b: lifecycle, activation,
  then the tick list as it stood when the pass started, each kind's tick with its block effects
  (the contact pass calls each block's `entity_inside`, `step_on` and `fall_on` hooks, routed by
  the families like the other block hooks). Effects go to the entity outbox, which the
  application drains after the phase (drain 2b), after the scheduled and random ticks, and after
  the block-entity tickers. The application's trackers (step 6a″, `game/tracking/generic.rs`)
  pair, sync and unpair records with per-kind spawn data and Paper's per-entity update slots.

```
 5a/5c block ticks ──▶ falling blocks, TNT ─┐
 6a′ pistons ──▶ pushes ────────────────────┤
 6b entity phase: activation, tick list ────┼──▶ EntityStore + EntityIndex ──▶ EntityEvents ──▶ drains
 6b′ hoppers ──▶ pulls ─────────────────────┤        (records, order)          (spawns, removals,
 6b″ player touch ──▶ pickups, orbs ────────┘                                   sounds, requests)
 6a″ trackers ◀── records, sync flags                                   ──▶ packets, PlayerHurt…
```

### Living players and combat

- **Living state and the port.** `living::LivingState` holds what a living entity carries:
  health, absorption, the hurt cooldown, hurt and death time, the last damage source, kill
  credit, the combat tracker, attributes, effects, food, item use, cooldowns and experience. The
  rules are pure domain over a `LivingCtx` port (the entity id, the level for rules, difficulty,
  the entity random and block reads, equipment, abilities) and write a `LivingEvents` outbox; the
  application implements the port for players and owns their `LivingState` (`game/player/
  living.rs`), and mobs keep theirs in their store record (M11a). The player file's living keys (health,
  attributes, effects, food, experience, fire, air, fall distance, respawn data) are owned by the
  state's codecs.
- **Player requests.** A domain rule that hurts, pushes or ignites a player (an explosion, an
  anvil, a stalactite, a block's contact) pushes `PlayerHurt`, `PlayerPush` or `PlayerIgnite`
  into the entity outbox; the application runs the damage pipeline for it during the drain, in
  event order, so the packets sit where vanilla's do. `/damage`, `/kill`, the melee resolver and
  the player's own living tick call the same pipeline directly.
- **The player port (M10b).** Projectiles need the victim's answer inside their own tick, so
  `tick_entities` takes a `&mut dyn PlayerPort` (`living`, `hurt`, `apply`), implemented by
  `plank-app` (`game/entities/player_port.rs`). Its ordering rule: it drains the entity outbox
  before every hurt or change, so packets leave in Paper's order; a death inside it is the real
  event `PlayerDied`. Explosions and the M10 users keep the deferred requests
  ([ADR 0021](adr/0021-projectiles-and-the-player-port.md)).
- **Item-use kinds (M10b).** `interaction::item_use::UseKind` (consumable, bow, crossbow,
  trident, shield, spear, spyglass, goat horn) routes the use start and release to the shot
  logic (ammunition, power, Multishot, crossbow loading, throwers, Riptide, fireworks).
- **Explosion visuals and TRIGGER (M10b).** An explosion carries `ExplosionDamage` settings and
  `ExplosionVisuals` (the `explode` packet's particles, sound and block particles) per source;
  the `TriggerBlock` interaction lets a wind charge toggle doors, buttons, levers, bells and
  candles (`blocks::wind_trigger`).
- **The impulse context (M10b).** `living::impulse` holds the impact position and grace of a
  player hit by a wind charge or a mace attacker; the fall is capped at the impact while one is
  current, the larger grace wins, and the flag stays in memory.
- **The damage pipeline.** `living::damage::hurt` runs Paper's form: the tag-driven gates
  (invulnerability, fire and fall immunity, enchantment immunity, the damage-type game rules,
  the load window, `pvp`, difficulty scaling), the shield step (a side-effect-free blocked check, then durability and the axe's disable inside the hurt; M10b), the hurt cooldown, armor
  and toughness, resistance, enchantment protection, absorption, the combat record, the health
  change (which raises Paper's lone `max_health` snapshot), knockback and the hurt or death
  outcome. Death and respawn (`game/player/{death, respawn}.rs`) follow Paper's packet order.
- **The living tick (6b″).** Per player in connection order: the base tick (enchantment tick
  effects, burning, the void, suffocation, air), effects, item use, the combat recheck,
  regeneration and fall resets, the contact and fluid passes over the segments the accepted moves
  recorded, freezing, pushing, the touch of items and orbs, the attack-strength ticker,
  cooldowns, food, then `set_health` (with Paper's sentinels after join and respawn) and
  `set_experience` when they changed.
- **Attributes.** `attribute::AttributeMap` holds the instances of an entity type's default
  supplier with modifiers by id and vanilla's three operations and clamps; equipment
  (`attribute_modifiers` per slot group), enchantment `attributes` effects, sprinting, the
  creative ranges and effects add and remove modifiers. Dirty syncable attributes leave in
  `update_attributes` at the next tracker pass, in registry order (`game/tracking/attributes.rs`).
- **Enchantments.** `enchant` decodes every enchantment from the registry data into value
  effects with level-based values and requirements evaluated by the loot-condition engine, and
  offers entry points to the damage pipeline (damage, protection, immunity, knockback, armor
  effectiveness), the melee resolver (post-attack effects), durability (Unbreaking), experience
  (Mending), the attribute map and location-changed effects (Frost Walker, Soul Speed).
- **Combat.** Serverbound `attack` and `interact` are validated in Paper's order by the
  application (`game/combat/handlers.rs`); the pure resolver `combat::attack` turns an attacker
  and a target snapshot into ordered effects (strength scale, crit, sweep, knockback, sounds,
  particles, post-attack effects, weapon wear), which `game/combat/apply.rs` applies with
  Paper's sound fan-out and the victim's direct motion packet.
- **Movement.** The move handler (`game/player/movement.rs`) replays each accepted move with
  `Entity.move` over the pose's box, checks "moved wrongly" and new collisions, widens the speed
  check by the server-side velocity and runs the flying kick with real shapes; falls are counted
  from the moves (`game/player/fall.rs`).

### Mobs and AI

Since M11a ([ADR 0023](adr/0023-mobs-ai-and-pathfinding.md)) the six reference mobs (zombie,
husk, skeleton, cow, chicken, armadillo) are simulated records; every other mob type stays an
opaque stored compound until its kind lands.

- **The record.** `EntityKind::Mob(Box<Mob>)` holds `LivingState`, `MobState` (target,
  equipment and drop chances, persistence, `NoAI`, the body and its inputs, age and love,
  `noActionTime`, the last attackers), a `Species` enum of per-kind data, and an optional
  `Box<MobAi>` (goal and target selectors, brain, navigation, controls, sensing). Species code
  lives in `entity/mob/kinds/<species>.rs` behind the dispatch in `kinds/mod.rs`.
- **The detach pattern.** A mob's own tick takes its `MobAi` out of the record and runs it
  against a `MobCtx` (the world, the player port, the id); everything other rules touch stays in
  the record. Writes to a detached AI queue in `MobState::ai_inbox`; block updates for its
  navigation queue in `WorldContext::mob_tick` and flush after the mob's own block writes; a rule
  acting on another mob's AI uses `MobCtx::with_other_ai`. Stored mobs implement `LivingCtx`
  (`mob::living::StoredMobLiving`), so the damage pipeline, effects and attributes are M10's.
- **The tick.** In the entity phase's tick list: `checkDespawn`'s `noActionTime` reset near a
  player, then the living base tick, `aiStep` (selectors with the alternate-tick rule,
  navigation, the species step where brains tick, the controls, the jump, `living::travel`,
  pushing), `Mob.aiStep` (sunburn, pickup, the species step, breeding) and body rotation. Paper's
  activation range covers mobs with their own types, immunities, wake-up budgets and an inactive
  tick. Death follows Paper's order (drops captured, experience, sound, `entity.death`, orbs
  before items, event 3, removal 20 ticks later).
- **Goals and brains.** `entity::ai::goal`: insertion-ordered selectors with a `u8` flag bitset
  and an enum of goal structs. `entity::ai::brain`: memories in a fixed array by `MemoryId`,
  sensors with scan rates, behavior trees of timed leaves, one-shots and gates, activities in a
  fixed order. Goals and behaviors reach the navigation through the `Navigator` trait.
- **Pathfinding.** `entity::ai::path` (A* over a reusable node arena, the walk, swim, fly and
  amphibious evaluators, path types and maluses) and `entity::ai::navigation` (ground, water,
  fly, amphibious and wall-climber navigations). The per-level `PathTypeCache` sits in
  `WorldContext`; `world::set_block` with the clients flag invalidates it and asks every
  navigating mob (a set in the store) whether to recompute its path.
- **Randoms.** Each level has the entity random `E` (Paper's shared random: AI, constructors,
  entity UUIDs since M11a), the level random `L` (`finalizeSpawn`, behavior durations) and the
  brains' shuffle random `G`; entity loot rolls from per-table random sequences in
  `WorldContext::loot_sequences`.
- **The application.** `game/entities/mob_view.rs` pairs and updates mobs (data, attributes,
  equipment, `rotate_head`); `game/combat` lets players hit mobs (the resolver accepts stored
  living targets, sweeps reach mobs); the interact dispatch runs the `player.interact_entity`
  hook, then the species' interaction or the breeding core; `/summon` and spawn eggs create the
  six mobs (`game/entities/summon.rs`, `game/interaction/use_item_on.rs`); mobs obstruct block
  placement.

```
 6b entity phase ─▶ tick list ─▶ mob: detach MobAi ─▶ base tick ─▶ aiStep ─▶ Mob.aiStep ─▶ reattach
                                        │                │  selectors, brain, navigation, controls
                                        │                └─▶ living::travel (MobTravelBody)
                                        └─ ai_inbox, mob_tick.pending ◀── other rules, set_block
```


### Natural spawning and despawning

Since M11b ([ADR 0024](adr/0024-natural-spawning-and-despawning.md)) mobs spawn and despawn
like Paper's, and fifteen more kinds are simulated (creeper, spider, cave spider, enderman,
slime, witch, pig, sheep, squid, glow squid, cod, salmon, pufferfish, tropical fish, bat).

- **Application scheduling, domain rules.** `plank-app::game::spawning` holds the per-level
  `SpawnScheduler` (called in chunk phase 5, after the spawning-chunk collection and before
  random block ticks), the `NearbyPlayers` index (a sorted player list per chunk of the 17 by 17
  square around each non-spectator player, with per-player category counts and backoff, so a
  chunk's allowance is the minimum remaining capacity of its owners) and the chunk-generation
  creature pass. `plank-game::entity::mob::natural` holds `SpawnState` (one entity-store pass
  per cycle), `spawn_category_for_chunk` and the exact three-pack loop, and the spawn lists
  with their structure overrides. The domain sees players only through `NearbyPlayerAccess`.
- **Placement** (`entity::mob::placement`) is one service for natural spawning, the generation
  pass, spawners and reinforcements; every call passes the spawn reason and an explicit level
  random. Biome spawn lists, spawn costs and structure overrides come from
  `entity::mob::spawn_data`, decoded from the generated registries;
  `plank_world::structure_bounds` answers "inside a structure?" from the saved starts.
- **Despawn** (`entity::mob::despawn`) is Paper's `checkDespawn` at the mob tick's position:
  peaceful removal, persistence, the nearest affecting player, the hard and soft ranges of
  `WorldContext::despawn_ranges`, and the random soft removal after 600 idle ticks.
- **Chunks.** Each spawning chunk stores `InhabitedTime` (`Chunk::increment_inhabited_time`);
  a newly generated chunk gets the creature pass on first light with the generation random
  and the region random. World generation reads one `GenerationFacts` value (difficulty,
  clock, game time, moon brightness) that the application publishes each tick.
- **Spawners.** `block_entity::{spawner, trial_spawner}` are block-entity state machines
  ticked by `be_tickers`; both add mobs through the ordinary construct, finalize and add path
  with their own spawn reasons. Spawn eggs configure them.
- **Mounts.** `entity::mount` is a mob-on-mob relation only (chicken and spider jockeys):
  vehicle and passenger ids on `EntityBase`, positioning, recursive save and load, atomic
  add and remove. Vehicles for players and steering belong to M11d.

```
 level tick ─▶ chunk phase 5 ─▶ SpawnScheduler::tick
                                 ├─ spawning chunks (entity-ticking, near a player) ─▶ +InhabitedTime
                                 ├─ NearbyPlayers::rebuild ─▶ SpawnState::build (one store pass)
                                 └─ per chunk, per category: allowance > 0 ─▶ spawn_category_for_chunk
                                       3 packs ─▶ pre_spawn hook ─▶ placement ─▶ finalize ─▶ spawn hook ─▶ add
 6b entity phase ─▶ mob: check_despawn ─▶ (detached AI tick as above)
```
## Storage threads

The game thread never touches the disk while ticking ([ADR 0008](adr/0008-storage-and-io-threads.md)):

- **Startup.** `plank-server` calls `plank_anvil::open_world` before the game thread exists. It
  takes `session.lock`, reads `level.dat` and the overworld SavedData (or creates a new world)
  and returns the `WorldInfo` the game starts from. A world created by this start then runs the spawn
  search; with `plank-pregen-radius` above 0 (off by default, as vanilla prepares no spawn
  chunks) it is also pregenerated (`plank_app::pregen`) on generator threads, before the
  network binds, as FULL chunks with their creature pass run (R25; only a runtime chunk saved
  before its pass could run is stored at `light`, as vanilla does,
  [ADR 0009](adr/0009-persistence-safety.md)). Both run
  on a dedicated thread with an 8 MiB stack.
- **Chunk workers** (`Plank Chunk IO #i`, `clamp(cpus/2, 1, 4)` threads). A chunk is routed by
  its region, so each worker exclusively owns its region files. Workers coalesce saves per
  chunk, serve loads from pending and failed saves (read-your-writes), and decompress, decode
  and build domain chunks off the game thread. A worker also owns the `entities/` and `poi/`
  files of its regions ([ADR 0010](adr/0010-entities-and-poi.md)): it reads a chunk's entity
  slot in the same job as its terrain, coalesces entity saves like chunk saves, and rewrites the
  POI sections the game reports as edited with `Valid:0b`.
- **Meta worker** (`Plank Meta IO`). One FIFO thread for `level.dat`, SavedData and player files,
  so a player's rejoin always sees their quit save.
- **Completions** come back through `IoCompletionSink`, implemented by the app with a weak
  sender into the game loop's flume inbox, and are handled between ticks in arrival order.
  Chunks handed to a save are copy-on-write snapshots: unloading moves the chunk, autosave
  clones it (reference counts only).
- **Shutdown.** The accept loop stops first; then the game thread saves players, kicks
  everyone, saves dirty chunks and the level, and calls `WorldStorage::shutdown`, the only
  blocking storage call: it drains every write, retries failed ones once, pads and fsyncs the
  region files it wrote and releases the lock.

```
 game thread ──load_chunk/save_chunk──▶ route by region ──▶ Plank Chunk IO #0..n ──▶ region/*.mca
      ▲         load_player/save_player/save_level ──────▶ Plank Meta IO ─────────▶ level.dat, data/, players/
      │                                                          │
      └──────────── Inbound::Io (flume inbox, weak sender) ◀─────┘
```

## Code generation

`cargo xtask extract-data` runs the vanilla data generator and Plank's data probe
([ADR 0013](adr/0013-data-probe.md)) in Docker (Java 25) and writes compact, verified JSON to
`data/<version>/`. `cargo xtask codegen` turns it into committed Rust tables under
`crates/*/src/generated/` ([ADR 0005](adr/0005-committed-codegen.md)); structured data (item
component defaults) is copied as minified JSON next to the crate that decodes it
(`plank-items`) and decoded once with that crate's own codecs. Loot tables, like the other
game content, are read from the official server jar at startup
([mojang-assets.md](mojang-assets.md)). CI fails if the generated code is stale.
