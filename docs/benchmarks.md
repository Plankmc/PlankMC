# Benchmarks

Measurements are only comparable on the same machine with the same settings. Record new rows,
never edit old ones.

## 2026-11-14 — M2 baseline

- Machine: Windows 11, development laptop; Docker Desktop (WSL2) for Paper.
- Plank: release build (`lto = "thin"`), offline, superflat, view distance 10.
- Paper: `26.3-251-main@da964e3` in `itzg/minecraft-server:java25`, `MEMORY=2G`, offline,
  superflat, view distance 10.
- Load: `examples/bots.rs`, 5 bots joining 4.2 s apart, each staying 45 s.

| Server | Idle memory | With 5 bots | Startup | Chunks sent per bot |
|---|---|---|---|---|
| Plank | 13.4 MB working set (5.9 MB private) | 18.4 MB working set (11.5 MB private); 3.1 s total CPU | 0.011 s | 385 |
| Paper | 2.78 GiB container | 2.80–2.82 GiB container | 20.7 s | 473 |

**Read this carefully.** This is a *baseline*, not a verdict:

- Plank implements a tiny fraction of Paper (no entities, inventories, persistence, plugins,
  commands, lighting engine...). Memory will grow as features land; the point of this table is
  to track that growth.
- The JVM commits its configured heap up front (`-Xms2G -Xmx2G` in the image), so Paper's number
  reflects configuration as much as need. A fair comparison needs equal feature sets and a tuned
  JVM heap.
- Tick time (MSPT) is not compared yet: with no game logic, Plank's ticks are near zero.
- Plank's 385 chunks per bot came from a one-chunk view buffer, a bug fixed in M3: Plank now
  sends vanilla's 473 chunks at view distance 10, like Paper. The row is kept as measured; M3
  benchmarks are the first comparable ones for chunk counts.

## 2026-11-15 — M3 (Anvil worlds)

- Machine: the same Windows 11 laptop; Docker Desktop (WSL2) for Paper.
- Plank: release build, offline, superflat, view distance 10, a **new** world with the default
  pregeneration (`plank-pregen-radius` 32: 65×65 = 4225 chunks written before `Done`).
- Paper: `26.3-251-main@da964e3` in `itzg/minecraft-server:java25` (`plank-paper-reference`,
  `MEMORY=2G`), offline, superflat, view distance 10, its existing world.
- Load: `examples/bots.rs`, 5 bots joining 4.2 s apart (fresh names on Paper: `Calm00`..`Calm04`),
  each staying 45 s. Nothing else ran on the host during each measurement.

| Server | Startup | Idle memory | With 5 bots | CPU during the bot run | MSPT |
|---|---|---|---|---|---|
| Plank | 0.35 s, including pregeneration of 4225 chunks in 177 ms (16.6 MB of region files) | 19.1 MB working set (13.6 MB private) | 34.4 MB working set (28.8 MB private) | 0.25 s | 0.02 average over 1441 ticks |
| Paper | 8.7 s (world already generated) | 1.86 GiB container | 2.13–2.53 GiB container | 4–100 % of one core while bots join | 0.5 (5 s); 1.8 average, 219.9 max (1 min) |

Notes:

- Every bot received exactly 473 chunks from both servers.
- The first Paper attempts were invalid: the long-lived reference world had persistent zombies
  and creepers near spawn (Minecraft 26.x turned `spawn-monsters` into the `spawn_monsters`
  game rule, so the compose setting had no effect). Bots died and respawned (up to 2770 chunk
  packets per bot) and creepers cratered chunk (0, 0). The mobs were removed, the flat layers
  around spawn restored, and the harness now sets `spawn_monsters`, `spawn_mobs` and
  `mob_griefing` to false whenever it starts the reference container.
- The same caveats as the M2 baseline apply: Plank still implements a small fraction of Paper,
  and the JVM commits its configured heap up front.

## 2026-11-18 — M8 light engine (`plank-world/benches/light.rs`)

- Machine: the Linux QA host (AMD Ryzen 5 5500U, 6 cores / 12 threads, 7 GB RAM, Linux 6.6),
  nothing else running (the QA lock held); rustc 1.100.0.
- Command: `cargo bench -p plank-world --bench light` (bench profile: release, `lto = "thin"`).
  A `harness = false` binary timed with `std::time::Instant`: warm-up iterations, then N
  timed ones; median and 90th percentile. Only the light work is timed (gather, engine call,
  scatter, as the game's light pass does it), never the block edits or the world set-up. One
  thread: the engine runs on the game thread.
- Worlds: classic flat chunks, and synthetic terrain standing in for noise terrain (rolling
  hills y 50–90, water up to y 62, caves with lava pockets, oak trees with leaves), because the
  noise fixtures are compressed region records `plank-world` cannot decode without new
  dependencies. Light table: `VanillaLightTable` (the data probe's real block facts).

| Case | Median | p90 | N | What |
|---|---|---|---|---|
| `light_chunk/flat` | 223.8 µs | 227.4 µs | 200 | one chunk lit from scratch, its 8 neighbours lit |
| `light_chunk/terrain` | 632.2 µs | 636.3 µs | 200 | the same on synthetic terrain |
| `square_33/flat` | 223.5 ms | 227.3 ms | 7 | 1089 chunks lit in load order (rings from the centre): 205 µs per chunk |
| `square_33/terrain` | 558.9 ms | 562.4 ms | 7 | the same on terrain: 513 µs per chunk |
| `torch/place` | 99.7 µs | 100.0 µs | 200 | a torch on the surface, one light pass |
| `torch/remove` | 107.8 µs | 108.1 µs | 200 | the torch removed |
| `glowstone_cave/remove` | 17.4 µs | 17.5 µs | 200 | glowstone removed in a cave |
| `roof_16/place` | 356.6 µs | 359.7 µs | 50 | a 16 × 16 stone roof above the terrain (256 blocks, sky decrease) |
| `roof_16/remove` | 281.4 µs | 284.8 µs | 50 | the roof removed (sky increase) |
| `fill_air_64` | 19.8 ms | 19.8 ms | 9 | a 64 × 64 × 8 fill of air over the terrain (32768 blocks, 16 chunks) |

| Memory after the 33 × 33 square | Materialised 2048-byte arrays | Light per chunk |
|---|---|---|
| flat | 1.0 | 3.2 KiB |
| terrain | 4.1 | 9.4 KiB |

("Light per chunk" counts the 2 × 26 nibble states and every non-uniform array; uniform
layers, such as all-15 sky above the terrain, stay one byte.)

**Per-tick light budget.** Lighting a chunk costs about 0.2 ms (flat) to 0.5–0.6 ms
(terrain-like). The default `[light] chunks-per-tick = 32` (D34) is therefore at most about
7 ms of a 50 ms tick on flat worlds and about 16–20 ms on terrain, reached only while a join
or a teleport bursts new chunks in; the queue drains in a few ticks. That is affordable, so
the default stays at 32; servers that want join bursts to stay under a 10 ms light share per
tick can lower it to 16 (about 8–10 ms on terrain). Incremental light is small next to the
tick: a torch or a 16 × 16 roof costs 0.1–0.4 ms per light pass, and only very large edits
(the 64 × 64 × 8 fill: 20 ms, two fifths of a tick) are worth spreading over ticks, which the
game does not do yet (one light pass per tick, D35).
