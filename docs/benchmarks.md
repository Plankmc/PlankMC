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
