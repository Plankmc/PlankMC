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
| Domain | `plank-world` | Bit storage, paletted containers, sections, chunks (copy-on-write sections), heightmaps, light storage and the light engine (a port of Starlight, [ADR 0016](adr/0016-light-engine.md)), block entities, scheduled ticks, carried data |
| | `plank-items` | Item stacks, data components with their NBT, JSON, network and hash codecs, inventory slots, creative validation ([ADR 0014](adr/0014-items-and-game-domain.md)) |
| | `plank-game` | The block mutation seam and update queue, block behaviour, digging and placement rules, block loot, menus and player inventories, container blocks, recipes, item entities ([ADR 0015](adr/0015-block-interaction.md)) |
| Ports | `plank-ports` | Traits and DTOs between the application and adapters |
| Application | `plank-app` | Server state, configuration plan, game loop, players, chunk lifecycle (load, generate, light, unload, autosave), level state, player data rules, chunk encoding, pregeneration, commands; the game-loop side of block interaction, inventories, containers, recipes, light and item entities |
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

## Game rules: blocks, items and light

Since M7 and M8 the game rules live in three domain crates, below the application and beside
`plank-protocol` in the hexagon:

- **`plank-items`** ([ADR 0014](adr/0014-items-and-game-domain.md)): stacks and the 122 data
  component types, each with one schema that drives the NBT, JSON, network and hash codecs.
- **`plank-game`** ([ADR 0015](adr/0015-block-interaction.md)): `set_block` and the update
  queue, block behaviour families, digging and placement, block loot, menus and inventories,
  container blocks, recipes and item entities. It depends on `plank-items` and `plank-world`.
- **`plank-world`**: chunks and the light engine, a port of Paper's Starlight
  ([ADR 0016](adr/0016-light-engine.md)).

`plank-app` adapts them to the server: it owns the players, the chunk manager, entity ids and
packet encoding, and calls the rules from its packet handlers and its tick.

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

`GameLoop` runs one tick as follows (the numbers are the step labels in `game/mod.rs`):

| Step | What |
|---|---|
| 1–4 | Time, clocks and weather; keep-alives and teleports; command throttles; disconnected players removed; expired joins |
| 5 | Chunks: unloads, loads, generation, the lighting step, autosave |
| 6a | Broadcast of the changes since the last broadcast: the outbox's sounds, level events, block events and crack stages; item spawns and block drops; per chunk holder its `light_update` (from the previous light pass), then `block_update` / `section_blocks_update` and `block_entity_data` |
| 6b | Digging (wall-clock progress, delayed destroys); item entities (physics, despawn, pickup); chunk batches; entity tracking; open menus' `broadcastChanges` and equipment; container validity, lids and opener rechecks; recipe unlocks |
| 6c | Item entity removals and trackers |
| 6d | Light pass over this tick's light work (its packets go out at the next 6a) |
| 7–8 | Rolling player saves; level autosave |
| 9a | One `block_changed_ack` per player, with the highest sequence seen |
| 9 | Flush |

Packets are handled between ticks; block changes they make are broadcast at the next 6a, like
vanilla's chunk holder broadcast, and changes made in 6b are broadcast one tick later.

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
