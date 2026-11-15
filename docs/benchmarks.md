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
