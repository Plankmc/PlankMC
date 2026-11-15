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
                        plank-world            plank-protocol           plank-data / -types / -nbt │
                        (domain)               (contract)               (foundation)               │
                └─────────────────────────────────────────────────────────────────────────────────┘
```

## Layers and crates

| Layer | Crate | Responsibility |
|---|---|---|
| Foundation | `plank-types` | Identifiers, coordinates, vectors, game modes, profiles, text components |
| | `plank-nbt` | NBT model and codecs (network and file forms, modified UTF-8, allocation limits) |
| | `plank-data` | Generated vanilla tables: version, blocks/states, registries, synced registries, tags, dimension types |
| | `plank-macros` | `#[derive(Encode, Decode, Packet)]` |
| Contract | `plank-protocol` | Wire types, packets per state, generated packet ids, framing + compression (sans-IO) |
| Domain | `plank-world` | Bit storage, paletted containers, sections, chunks (copy-on-write sections), heightmaps, light states, block entities, carried data |
| Ports | `plank-ports` | Traits and DTOs between the application and adapters |
| Application | `plank-app` | Server state, configuration plan, game loop, players, chunk lifecycle (load, generate, unload, autosave), level state, player data rules, chunk encoding, pregeneration |
| Adapters | `plank-net` | TCP, framing, handshake/status/login/configuration, play reader/writer tasks |
| | `plank-config` | `server.properties` (vanilla-compatible) |
| | `plank-worldgen` | Chunk generators (superflat today, plus an empty stand-in for worlds it cannot generate) |
| | `plank-anvil` | Anvil worlds: region files, chunk NBT codec, `level.dat` and SavedData, player files, `session.lock`, the IO worker threads ([ADR 0008](adr/0008-storage-and-io-threads.md), [ADR 0009](adr/0009-persistence-safety.md)) |
| Root | `plank-server` | Wiring, logging, runtime, game thread; the `plank` binary |
| Tooling | `plank-testkit`, `xtask` | Test client, Paper harness, differential tests; data extraction and codegen |

Planned crates (see the roadmap): `plank-game` (entities, inventories, block behaviour),
`plank-brigadier` (commands), `plank-auth` (Mojang session, proxies).

## Dependency rules

Enforced by `cargo xtask check-arch` (and by cargo-deny for tokio):

- Foundation crates depend on nothing internal.
- `plank-protocol` depends on foundation crates only.
- Domain crates depend on foundation crates only, use `#![forbid(unsafe_code)]`, and have no
  tokio, filesystem, network or wall clock.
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
| `WorldStorage` | driven | `plank-anvil::AnvilStorage` (`NullStorage`, `MemoryStorage` for tests) | `plank-app` (chunks, players, level), pregeneration |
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
  and build domain chunks off the game thread.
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

`cargo xtask extract-data` runs the vanilla data generator (in Docker, Java 25) and writes
compact, verified JSON to `data/<version>/`. `cargo xtask codegen` turns it into committed Rust
tables under `crates/*/src/generated/` ([ADR 0005](adr/0005-committed-codegen.md)). CI fails if
the generated code is stale.
