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
| | `plank-data` | Generated vanilla tables: version, blocks/states, registries, synced registries, tags, dimension types, game rules; from the data probe ([ADR 0013](adr/0013-data-probe.md)) block physics, shapes, light properties, item facts and sound types |
| | `plank-macros` | `#[derive(Encode, Decode, Packet)]` |
| | `plank-brigadier` | Port of Mojang's Brigadier: command graph, parsing, suggestions ([ADR 0012](adr/0012-commands.md)) |
| Contract | `plank-protocol` | Wire types, packets per state, generated packet ids, framing + compression, connection crypto (sans-IO); item stacks travel as pre-encoded bytes ([ADR 0014](adr/0014-items-and-game-domain.md)) |
| Domain | `plank-world` | Bit storage, paletted containers, sections, chunks (copy-on-write sections), heightmaps, light storage and the light engine (a port of Starlight, [ADR 0016](adr/0016-light-engine.md)), block entities, vanilla's per-chunk scheduled tick containers and per-section random-tick lists ([ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md)), carried data |
| | `plank-items` | Item stacks, data components with their NBT, JSON, network and hash codecs, inventory slots, creative validation ([ADR 0014](adr/0014-items-and-game-domain.md)) |
| | `plank-game` | The block mutation seam and update queue, block behaviour, digging and placement rules, block loot, menus and player inventories, container blocks, recipes, item entities ([ADR 0015](adr/0015-block-interaction.md)); the level tick (scheduled ticks, block events, random ticks, block-entity tickers), fluids and buckets, redstone, pistons and the live block-entity store ([ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md), [ADR 0018](adr/0018-fluids-redstone-and-live-block-entities.md)) |
| Ports | `plank-ports` | Traits and DTOs between the application and adapters |
| Application | `plank-app` | Server state, configuration plan, game loop, players, chunk lifecycle (load, generate, light, unload, autosave), level state, player data rules, chunk encoding, pregeneration, commands; the game-loop side of block interaction, inventories, containers, recipes, light and item entities; chunk ticking levels, the level-tick phases and debug subscriptions |
| Adapters | `plank-net` | TCP, framing, handshake/status/login/configuration, play reader/writer tasks, RCON |
| | `plank-config` | `server.properties` (vanilla-compatible) and `plank.toml` (Plank-only settings) |
| | `plank-auth` | Mojang session service, services keys, proxy forwarding, user cache ([ADR 0011](adr/0011-auth-crypto-and-proxies.md)) |
| | `plank-userfiles` | Operator, whitelist and ban lists |
| | `plank-worldgen` | Chunk generators (superflat today, plus an empty stand-in for worlds it cannot generate) |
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
block events, crack stages, drops, item spawns, scheduled ticks, light work, POI sections;
`MenuOutput` for menus), and the application drains and encodes them. A region (M13) will lend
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
vanilla's level tick onto it (design D7, [ADR 0017](adr/0017-scheduled-ticks-and-tick-phases.md)).
"Runs" means only while the tick rate manager runs normally: `/tick freeze` skips those steps,
and `/tick step` and sprints run whole ticks.

| Step | What | Gate |
|---|---|---|
| 1–4 | Tick rate, game time + 1, clocks and weather; keep-alives and teleports; command throttles; disconnected players removed; expired joins | — |
| 4b | The rules' environment snapshot: weather levels, difficulty, sky darkening, sun angle, eyeblossom window, turtle hatch chance (M9b) | Always (frozen ticks too) |
| 5 | Chunks: unloads (their tick lists packed with the current game time), loads, generation, the lighting step, autosave | — |
| 5a | `handling_tick` set; scheduled block ticks, then scheduled fluid ticks | Runs |
| 5b | Ticking levels: the entity-ticking and block-ticking squares recomputed after joins, leaves, chunk changes and holder transitions; chunks registered with the tick runners when Ready, their saved ticks unpacked the first time they block tick, unregistered with their live block entities and tickers dropped at unload; tickers added for the block entities of new chunks | Always |
| 5c | Random ticks (growth, spread, decay, melting, fire from lava, copper, amethyst, dripstone since M9b) and precipitation (freezing, snow, cauldrons) over the entity-ticking chunks, in Paper's list order | Runs |
| 6a | Outbox drain 1, then the broadcast: the outbox's sounds, level events and crack stages from packets, 5a and 5c in push order; item spawns and block drops; per chunk holder its `light_update` (from the previous light pass), then `block_update` / `section_blocks_update` and `block_entity_data` | Always |
| 6a′ | Block events (pistons, note blocks, bells, container lids), then outbox drain 2: their sounds, then the `block_event` packets to players within 64 blocks; `handling_tick` cleared | Runs |
| 6b | Digging (wall-clock progress, delayed destroys); item entities in entity-ticking chunks (physics, despawn, pickup); chunk batches; entity tracking; open menus' `broadcastChanges` and equipment; container validity; recipe unlocks; item entity removals and trackers | — |
| 6b′ | Block-entity tickers (moving pistons, crafters; since M9b furnaces, smokers, blast furnaces, brewing stands, campfires, hoppers, daylight detectors, jukebox songs, end gateways and shulker lids), then outbox drain 3 | Runs |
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

## Storage threads

The game thread never touches the disk while ticking ([ADR 0008](adr/0008-storage-and-io-threads.md)):

- **Startup.** `plank-server` calls `plank_anvil::open_world` before the game thread exists. It
  takes `session.lock`, reads `level.dat` and the overworld SavedData (or creates a new world)
  and returns the `WorldInfo` the game starts from. A world created by this start is then
  pregenerated (`plank_app::pregen`) on generator threads, before the network binds. Both run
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
component defaults, recipes, recipe unlocks, block loot tables) is copied as minified JSON next
to the crate that decodes it (`plank-items`, `plank-game`) and decoded once with that crate's
own codecs. CI fails if the generated code is stale.
