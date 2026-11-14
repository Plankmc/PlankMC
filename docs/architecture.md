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
                        ▼                                                     ▼                    │
                 ┌─────────────┐      ┌──────────────────────────────┐  ┌─────────────┐            │
                 │ plank-ports │◀────▶│ plank-app (use cases, tick   │─▶│ plank-ports │            │
                 └─────────────┘      │ loop, view sync; no tokio)   │  └─────────────┘            │
                                      └──────────────┬───────────────┘                             │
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
| Domain | `plank-world` | Bit storage, paletted containers, sections, chunks, heightmaps, light layers |
| Ports | `plank-ports` | Traits and DTOs between the application and adapters |
| Application | `plank-app` | Server state, configuration plan, game loop, players, chunk tracking, chunk encoding |
| Adapters | `plank-net` | TCP, framing, handshake/status/login/configuration, play reader/writer tasks |
| | `plank-config` | `server.properties` (vanilla-compatible) |
| | `plank-worldgen` | Chunk generators (superflat today) |
| Root | `plank-server` | Wiring, logging, runtime, game thread; the `plank` binary |
| Tooling | `plank-testkit`, `xtask` | Test client, Paper harness, differential tests; data extraction and codegen |

Planned crates (see the roadmap): `plank-game` (entities, inventories, block behaviour),
`plank-brigadier` (commands), `plank-anvil` (region files), `plank-auth` (Mojang session,
proxies).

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
| `ChunkGenerator` | driven | `plank-worldgen` | `plank-app` (world) |

## Concurrency model

- **Network**: a tokio multi-thread runtime in `plank-net`. Each connection runs handshake,
  status, login and configuration in one task. In play it is split into a reader task
  (decode → `GameGateway::packet`) and a writer task (drain the player's queue, frame,
  compress, write on `Flush`).
- **Game**: one dedicated OS thread (`"Server thread"`) runs `GameLoop` at 20 TPS. Inbound
  messages arrive through one `flume` channel and are handled between ticks, in order, like
  vanilla's main-thread task queue. Outbound packets are encoded on the game thread and pushed
  to each player's bounded queue; a full queue disconnects the player instead of blocking.
- **No global mutable state**. `static` data is read-only (generated tables). The only state
  shared across threads is `SharedState` (online player list for status pings), behind a mutex.

This is the `SingleThreadDriver` of [ADR 0004](adr/0004-tick-drivers-and-regions.md). The
design keeps the door open for a `RegionizedDriver` (Folia semantics): game state is owned by
the loop, never referenced from adapters, and players/chunks are addressed by ids.

## Code generation

`cargo xtask extract-data` runs the vanilla data generator (in Docker, Java 25) and writes
compact, verified JSON to `data/<version>/`. `cargo xtask codegen` turns it into committed Rust
tables under `crates/*/src/generated/` ([ADR 0005](adr/0005-committed-codegen.md)). CI fails if
the generated code is stale.
